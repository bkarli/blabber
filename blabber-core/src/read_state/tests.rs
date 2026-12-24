use super::*;

fn ids() -> (Uuid, Uuid) {
    (Uuid::new_v4(), Uuid::new_v4())
}

#[test]
fn new_messages_flip_an_inactive_room_once() {
    let mut state = ReadState::default();
    let (space, room) = ids();
    assert_eq!(state.apply(space, room, 0), (false, None));
    assert_eq!(state.apply(space, room, 1), (true, Some(true)));
    assert_eq!(state.apply(space, room, 2), (false, None));
    assert_eq!(state.unread(), vec![room]);
}

#[test]
fn active_room_stays_read_and_never_lowers_its_count() {
    let mut state = ReadState::default();
    let (space, room) = ids();
    state.apply(space, room, 3);
    state.active = Some((space, room));
    assert_eq!(state.apply(space, room, 3), (true, Some(false)));
    assert_eq!(state.apply(space, room, 0), (false, None));
    state.active = None;
    assert_eq!(state.apply(space, room, 3), (false, None));
    assert_eq!(state.apply(space, room, 4), (true, Some(true)));
}

#[test]
fn a_refilling_cache_does_not_clear_unread() {
    let mut state = ReadState::default();
    let (space, room) = ids();
    state.apply(space, room, 2);
    assert_eq!(state.apply(space, room, 1), (false, None));
    assert!(state.unread().contains(&room));
}

#[tokio::test]
async fn saved_state_loads_back_and_remove_space_forgets_it() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("spaces").join("read.bin");
    let key = Zeroizing::new([7; 32]);
    let (space, room) = ids();

    let mut state = ReadState::load(path.clone(), key.clone()).await;
    state.apply(space, room, 1);
    state.save().await;

    let mut loaded = ReadState::load(path.clone(), key.clone()).await;
    assert_eq!(loaded.unread(), vec![room]);
    loaded.remove_space(space).await;
    assert!(ReadState::load(path.clone(), key).await.unread().is_empty());

    let wrong_key = ReadState::load(path, Zeroizing::new([8; 32])).await;
    assert!(wrong_key.unread().is_empty());
    Ok(())
}

#[tokio::test]
async fn archive_rooms_stay_out_of_the_saved_state() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("read.bin");
    let mut state = ReadState::load(path.clone(), Zeroizing::new([3; 32])).await;
    let (space, room) = ids();
    let (_, archive) = ids();
    state.apply(space, room, 1);
    state.apply(space, archive, 4);
    assert_eq!(state.apply_archive(space, archive, 2), (true, Some(true)), "an old entry of an archive room is dropped from the saved state");
    assert!(state.unread().contains(&archive));
    state.save().await;
    let reloaded = ReadState::load(path, Zeroizing::new([3; 32])).await;
    assert!(reloaded.rooms[&space].contains_key(&room));
    assert!(!reloaded.rooms[&space].contains_key(&archive), "an archive room is never saved");
    assert!(reloaded.archives.is_empty());
    state.active = Some((space, archive));
    state.apply_archive(space, archive, 2);
    state.active = None;
    assert!(!state.unread().contains(&archive));
    assert_eq!(state.apply_archive(space, archive, 2), (false, None), "two messages were read");
    state.apply_archive(space, archive, 3);
    let (tx, mut rx) = broadcast::channel(4);
    state.reset_archive(space, archive, &tx);
    assert!(matches!(rx.try_recv(), Ok(AppEvent::RoomUnreadChanged { unread: false, .. })));
    assert!(!state.unread().contains(&archive));
    assert_eq!(state.apply_archive(space, archive, 1), (false, Some(true)), "after a lock one new message turns the room unread again, so the read count restarted at 0");
    state.remove_space(space).await;
    assert!(!state.unread().contains(&archive) && state.archives.is_empty(), "leaving the space drops its archive rooms");
    Ok(())
}

