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
