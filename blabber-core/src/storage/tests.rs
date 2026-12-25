use super::*;
use tempfile::tempdir;

/// everything left in a directory, for spotting leftover temp files.
fn file_names(directory: &Path) -> Result<Vec<OsString>> {
    std::fs::read_dir(directory)?
        .map(|entry| Ok(entry?.file_name()))
        .collect()
}

#[test]
fn new_rejects_a_name_with_no_path_safe_characters() {
    assert!(NodeStorage::new("data", "../!!").is_err());
}

#[test]
fn new_strips_path_separators_from_the_name() -> Result<()> {
    let storage = NodeStorage::new("data", "../../evil")?;
    assert_eq!(storage.blobs_dir(), Path::new("data/blobs/evil"));
    assert_eq!(storage.spaces_dir(), Path::new("data/spaces/evil"));
    Ok(())
}

#[test]
fn invite_path_matches_the_existing_on_disk_layout() -> Result<()> {
    let storage = NodeStorage::new("data", "alice")?;
    let space_id = Uuid::new_v4();
    let expected = format!("data/spaces/alice/{space_id}/meta/invite.txt");
    assert_eq!(storage.invite_path(space_id), PathBuf::from(expected));
    Ok(())
}

#[test]
fn different_identities_get_separate_directories() -> Result<()> {
    let alice = NodeStorage::new("data", "alice")?;
    let bob = NodeStorage::new("data", "bob")?;
    assert_ne!(alice.blobs_dir(), bob.blobs_dir());
    assert_ne!(alice.spaces_dir(), bob.spaces_dir());
    Ok(())
}

#[tokio::test]
async fn saved_invite_is_returned_by_load_invites() -> Result<()> {
    let dir = tempdir()?;
    let storage = NodeStorage::new(dir.path(), "alice")?;
    let space_id = Uuid::new_v4();

    storage.save_invite(space_id, b"first".to_vec()).await?;
    storage.save_invite(space_id, b"second".to_vec()).await?;

    let invites = storage.load_invites().await?;
    assert_eq!(invites.len(), 1);
    assert_eq!(invites[0].space_id, space_id);
    assert_eq!(invites[0].encrypted, b"second");
    Ok(())
}

#[tokio::test]
async fn load_invites_returns_nothing_when_spaces_dir_is_missing() -> Result<()> {
    let dir = tempdir()?;
    let storage = NodeStorage::new(dir.path(), "alice")?;
    assert!(storage.load_invites().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn load_invites_skips_entries_that_are_not_spaces() -> Result<()> {
    let dir = tempdir()?;
    let storage = NodeStorage::new(dir.path(), "alice")?;
    let space_id = Uuid::new_v4();
    storage.save_invite(space_id, b"valid".to_vec()).await?;

    std::fs::create_dir(storage.spaces_dir().join("not-a-uuid"))?;
    std::fs::create_dir(storage.space_dir(Uuid::new_v4()))?;
    std::fs::write(storage.space_dir(Uuid::new_v4()), b"a file, not a directory")?;

    let invites = storage.load_invites().await?;
    assert_eq!(invites.len(), 1);
    assert_eq!(invites[0].space_id, space_id);
    Ok(())
}

#[tokio::test]
async fn load_invites_keeps_other_spaces_when_one_invite_is_unreadable() -> Result<()> {
    let dir = tempdir()?;
    let storage = NodeStorage::new(dir.path(), "alice")?;
    let space_id = Uuid::new_v4();
    storage.save_invite(space_id, b"valid".to_vec()).await?;

    // a directory at the invite's path makes reading it fail on every platform.
    std::fs::create_dir_all(storage.invite_path(Uuid::new_v4()))?;

    let invites = storage.load_invites().await?;
    assert_eq!(invites.len(), 1);
    assert_eq!(invites[0].space_id, space_id);
    Ok(())
}

#[tokio::test]
async fn remove_space_only_removes_that_space_and_succeeds_when_already_gone() -> Result<()> {
    let dir = tempdir()?;
    let storage = NodeStorage::new(dir.path(), "alice")?;
    let removed = Uuid::new_v4();
    let kept = Uuid::new_v4();
    storage.save_invite(removed, b"removed".to_vec()).await?;
    storage.save_invite(kept, b"kept".to_vec()).await?;

    storage.remove_space(removed).await?;
    storage.remove_space(removed).await?;

    let invites = storage.load_invites().await?;
    assert_eq!(invites.len(), 1);
    assert_eq!(invites[0].space_id, kept);
    Ok(())
}

#[tokio::test]
async fn remove_all_keeps_other_identities_data() -> Result<()> {
    let dir = tempdir()?;
    let alice = NodeStorage::new(dir.path(), "alice")?;
    let bob = NodeStorage::new(dir.path(), "bob")?;
    for storage in [&alice, &bob] {
        std::fs::create_dir_all(storage.blobs_dir())?;
        storage.save_invite(Uuid::new_v4(), b"invite".to_vec()).await?;
    }

    alice.remove_all().await?;
    alice.remove_all().await?;

    assert!(!alice.blobs_dir().exists());
    assert!(!alice.spaces_dir().exists());
    assert!(bob.blobs_dir().exists());
    assert_eq!(bob.load_invites().await?.len(), 1);
    Ok(())
}

#[test]
fn atomic_write_replaces_existing_content_and_leaves_no_temp_file() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("file.bin");

    atomic_write(&path, b"old")?;
    atomic_write(&path, b"new")?;

    assert_eq!(std::fs::read(&path)?, b"new");
    assert_eq!(file_names(dir.path())?, [OsString::from("file.bin")]);
    Ok(())
}

#[test]
fn atomic_write_keeps_the_target_and_cleans_up_when_the_rename_fails() -> Result<()> {
    let dir = tempdir()?;
    // renaming a file over a non-empty directory fails.
    let path = dir.path().join("target");
    std::fs::create_dir(&path)?;
    std::fs::write(path.join("child"), b"kept")?;

    assert!(atomic_write(&path, b"new").is_err());

    assert_eq!(std::fs::read(path.join("child"))?, b"kept");
    assert_eq!(file_names(dir.path())?, [OsString::from("target")]);
    Ok(())
}

#[test]
fn atomic_write_fails_when_the_parent_directory_is_missing() -> Result<()> {
    let dir = tempdir()?;
    assert!(atomic_write(&dir.path().join("missing/file.bin"), b"data").is_err());
    Ok(())
}

#[cfg(unix)]
#[test]
fn atomic_write_sets_owner_only_permissions_on_unix() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempdir()?;
    let path = dir.path().join("file.bin");
    std::fs::write(&path, b"old")?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))?;

    atomic_write(&path, b"new")?;

    let mode = std::fs::metadata(&path)?.permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    Ok(())
}

#[test]
fn per_identity_files_and_room_folders_follow_the_on_disk_layout() -> Result<()> {
    let storage = NodeStorage::new("data", "alice")?;
    let space_id = Uuid::new_v4();
    assert_eq!(storage.read_state_path(), Path::new("data/spaces/alice/read.bin"));
    assert_eq!(storage.sound_effects_path(), Path::new("data/spaces/alice/sound_effects.bin"));
    assert_eq!(storage.rooms_dir(space_id), PathBuf::from(format!("data/spaces/alice/{space_id}/rooms")));
    Ok(())
}

#[test]
fn sanitizing_keeps_letters_digits_dashes_and_underscores() {
    assert_eq!(sanitize_path_component("Ä-b_9 /.c").as_deref(), Some("Ä-b_9c"));
    assert_eq!(sanitize_path_component(""), None);
}

#[tokio::test]
async fn load_invites_fails_when_the_spaces_path_is_not_a_directory() -> Result<()> {
    let dir = tempdir()?;
    let storage = NodeStorage::new(dir.path(), "alice")?;
    std::fs::create_dir_all(storage.spaces_dir().parent().context("no parent")?)?;
    std::fs::write(storage.spaces_dir(), b"a file")?;
    assert!(storage.load_invites().await.is_err());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn remove_space_reports_a_folder_it_cannot_delete() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempdir()?;
    let storage = NodeStorage::new(dir.path(), "alice")?;
    let space_id = Uuid::new_v4();
    storage.save_invite(space_id, b"invite".to_vec()).await?;
    let meta = storage.invite_path(space_id).parent().context("no parent")?.to_path_buf();
    std::fs::set_permissions(&meta, std::fs::Permissions::from_mode(0o500))?;
    if std::fs::write(meta.join("probe"), b"").is_ok() {
        std::fs::set_permissions(&meta, std::fs::Permissions::from_mode(0o700))?;
        return Ok(());
    }
    let removed = storage.remove_space(space_id).await;
    std::fs::set_permissions(&meta, std::fs::Permissions::from_mode(0o700))?;
    assert!(removed.is_err());
    assert_eq!(storage.load_invites().await?.len(), 1);
    Ok(())
}

#[test]
fn concurrent_atomic_writes_to_one_path_all_succeed() -> Result<()> {
    let dir = tempdir()?;
    let path = dir.path().join("shared.bin");
    let writers: Vec<_> = (0..2u8)
        .map(|writer| {
            let path = path.clone();
            std::thread::spawn(move || (0..300).try_for_each(|_| atomic_write(&path, &[writer; 64])))
        })
        .collect();
    for writer in writers {
        writer.join().expect("a writer panicked")?;
    }
    assert_eq!(std::fs::read(&path)?.len(), 64);
    assert_eq!(file_names(dir.path())?, [OsString::from("shared.bin")]);
    Ok(())
}
