use super::*;

fn reg(author: &str, token: &str) -> Registration {
    Registration { author_id: author.into(), platform: Platform::Ios, device_token: token.into() }
}

#[test]
fn survives_reopen_and_replaces_same_token() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("push/tokens.bin");
    let space = Uuid::new_v4();

    let store = TokenStore::open(&path)?;
    store.register(space, reg("a", "t1"))?;
    store.register(space, reg("b", "t1"))?; // same device, new owner
    store.register(space, reg("a", "t2"))?;

    let reopened = TokenStore::open(&path)?;
    assert_eq!(reopened.for_space(space), vec![reg("b", "t1"), reg("a", "t2")]);

    reopened.remove_token("t1")?;
    assert_eq!(TokenStore::open(&path)?.for_space(space), vec![reg("a", "t2")]);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(std::fs::metadata(&path)?.permissions().mode() & 0o777, 0o600);
    }
    Ok(())
}

#[test]
fn a_missing_file_opens_empty_and_nothing_is_written_until_a_change() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("push/tokens.bin");
    let store = TokenStore::open(&path)?;
    assert!(store.for_space(Uuid::new_v4()).is_empty());
    assert!(!path.exists());
    Ok(())
}

#[test]
fn unregister_drops_the_token_only_in_its_space_and_forgets_empty_spaces() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("push/tokens.bin");
    let (one, two) = (Uuid::new_v4(), Uuid::new_v4());
    let store = TokenStore::open(&path)?;
    store.register(one, reg("a", "t1"))?;
    store.register(two, reg("a", "t1"))?;
    store.register(two, reg("b", "t2"))?;

    store.unregister(one, "t1")?;
    store.unregister(Uuid::new_v4(), "t2")?;
    let reopened = TokenStore::open(&path)?;
    assert!(reopened.for_space(one).is_empty());
    assert_eq!(reopened.for_space(two), vec![reg("a", "t1"), reg("b", "t2")]);
    assert!(!reopened.by_space.lock().unwrap().contains_key(&one));

    reopened.unregister(two, "t1")?;
    reopened.unregister(two, "t2")?;
    assert!(TokenStore::open(&path)?.by_space.lock().unwrap().is_empty());
    Ok(())
}

#[test]
fn a_dead_token_is_removed_from_every_space_and_empty_spaces_are_forgotten() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("push/tokens.bin");
    let (one, two) = (Uuid::new_v4(), Uuid::new_v4());
    let store = TokenStore::open(&path)?;
    store.register(one, reg("a", "dead"))?;
    store.register(two, reg("b", "dead"))?;
    store.register(two, reg("b", "live"))?;

    store.remove_token("dead")?;
    let reopened = TokenStore::open(&path)?;
    assert!(!reopened.by_space.lock().unwrap().contains_key(&one));
    assert_eq!(reopened.for_space(two), vec![reg("b", "live")]);
    Ok(())
}

#[test]
fn an_unreadable_or_corrupt_file_and_an_unwritable_folder_are_errors() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let corrupt = dir.path().join("corrupt.bin");
    std::fs::write(&corrupt, [0xff, 0xff, 0xff])?;
    assert!(format!("{:#}", TokenStore::open(&corrupt).unwrap_err()).contains("parsing"));
    assert!(format!("{:#}", TokenStore::open(dir.path()).unwrap_err()).contains("reading"));

    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, b"")?;
    let store = TokenStore::open(&blocker.join("tokens.bin"))?;
    assert!(store.register(Uuid::new_v4(), reg("a", "t")).is_err());
    Ok(())
}
