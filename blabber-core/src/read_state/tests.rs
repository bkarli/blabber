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

#[test]
fn restarting_an_archive_zeroes_its_read_count_and_keeps_its_flag() {
    let mut state = ReadState::default();
    let (space, room) = ids();
    state.active = Some((space, room));
    state.apply_archive(space, room, 3);
    state.active = None;
    state.restart_archive(space, room);
    assert_eq!(state.apply_archive(space, room, 1), (false, Some(true)), "after a restart one message is more than the read count");
    state.restart_archive(space, room);
    assert!(state.unread().contains(&room), "a restart keeps the unread flag");
    state.restart_archive(Uuid::new_v4(), room);
    assert!(state.archives.len() == 1, "restarting an unknown room adds nothing");
}

#[test]
fn removing_an_archive_room_drops_its_entry_and_the_active_room() {
    let mut state = ReadState::default();
    let (space, room) = ids();
    let (_, other) = ids();
    state.apply_archive(space, room, 2);
    state.apply_archive(space, other, 2);
    state.active = Some((space, room));
    state.remove_archive(space, room);
    assert_eq!(state.active, None);
    assert_eq!(state.unread(), vec![other]);
    state.active = Some((space, other));
    state.remove_archive(space, room);
    assert_eq!(state.active, Some((space, other)), "removing another room keeps the active one");
}

#[test]
fn resetting_a_read_archive_sends_nothing() {
    let mut state = ReadState::default();
    let (space, room) = ids();
    let (tx, mut rx) = broadcast::channel(4);
    state.reset_archive(space, room, &tx);
    state.active = Some((space, room));
    state.apply_archive(space, room, 2);
    state.active = None;
    state.reset_archive(space, room, &tx);
    assert!(rx.try_recv().is_err());
    assert_eq!(state.apply_archive(space, room, 1), (false, Some(true)), "the reset zeroed the read count");
}

#[tokio::test]
async fn leaving_the_active_space_clears_the_active_room() -> anyhow::Result<()> {
    let mut state = ReadState::default();
    let (space, room) = ids();
    state.active = Some((space, room));
    state.remove_space(Uuid::new_v4()).await;
    assert_eq!(state.active, Some((space, room)));
    state.remove_space(space).await;
    assert_eq!(state.active, None);
    assert_eq!(state.apply(space, room, 1), (true, Some(true)), "the room counts as inactive after its space was left");
    Ok(())
}

struct Local {
    dir: tempfile::TempDir,
    space: crate::space::Space,
    room: crate::room::Room,
    spaces: SpaceRegistry,
    me: String,
}

async fn local() -> anyhow::Result<Local> {
    use iroh::{Endpoint, endpoint::presets};
    let dir = tempfile::tempdir()?;
    let endpoint = Endpoint::builder(presets::Minimal).bind().await?;
    let gossip = iroh_gossip::Gossip::builder().spawn(endpoint.clone());
    let blobs = iroh_blobs::store::fs::FsStore::load(dir.path().join("blobs")).await?;
    let docs = iroh_docs::protocol::Docs::memory().spawn(endpoint, blobs.clone().into(), gossip).await?;
    let author = docs.author_create().await?;
    let space = crate::space::Space::new(&docs, blobs.clone(), Uuid::new_v4(), author, "endpoint".into(), "me".into(), "space").await?;
    let room = crate::room::Room::new(&docs, blobs, "room", space.key()).await?;
    space.rooms.lock().await.push(room.clone());
    let spaces = SpaceRegistry::default();
    spaces.insert(space.clone());
    Ok(Local { dir, space, room, spaces, me: author.to_string() })
}

async fn receive(local: &Local, author: &str) {
    use crate::room::{Message, MessageContent, MessageView};
    let message = Message { author: author.into(), content: MessageContent::Text { text: "hi".into() }, sent_at: 1 };
    local.room.cache.lock().await.push(MessageView { id: Uuid::new_v4(), message });
}

fn flips(rx: &mut broadcast::Receiver<AppEvent>) -> Vec<bool> {
    let mut flips = Vec::new();
    while let Ok(event) = rx.try_recv() {
        if let AppEvent::RoomUnreadChanged { unread, .. } = event {
            flips.push(unread);
        }
    }
    flips
}

#[tokio::test]
async fn reconciling_counts_messages_from_others_and_saves_each_flip() -> anyhow::Result<()> {
    let local = local().await?;
    let path = local.dir.path().join("spaces").join("read.bin");
    let key = Zeroizing::new([5; 32]);
    let (events, mut rx) = broadcast::channel(16);
    let mut state = ReadState::load(path.clone(), key.clone()).await;
    let target = (local.space.id(), local.room.id);

    receive(&local, &local.me).await;
    assert!(!state.reconcile_rooms([target], &local.spaces, &events).await, "an own message turned the room unread");
    assert!(flips(&mut rx).is_empty());

    receive(&local, "someone else").await;
    assert!(state.reconcile_rooms([target], &local.spaces, &events).await);
    assert_eq!(flips(&mut rx), [true]);
    assert_eq!(ReadState::load(path.clone(), key.clone()).await.unread(), vec![local.room.id], "the flip was saved");

    assert!(!state.reconcile_rooms([(local.space.id(), Uuid::new_v4()), (Uuid::new_v4(), local.room.id)], &local.spaces, &events).await);
    assert!(flips(&mut rx).is_empty(), "unknown rooms and spaces are skipped");

    state.active = Some(target);
    assert!(!state.reconcile_rooms([target], &local.spaces, &events).await, "a room turning read is not reported as turning unread");
    assert_eq!(flips(&mut rx), [false]);
    state.active = None;
    receive(&local, "someone else").await;
    assert!(state.reconcile_rooms([target], &local.spaces, &events).await);
    assert_eq!(flips(&mut rx), [true]);

    state.set_active(Some(target), &local.spaces, &events).await;
    assert_eq!(flips(&mut rx), [false]);
    assert!(ReadState::load(path.clone(), key.clone()).await.unread().is_empty(), "opening the room was saved");

    receive(&local, "someone else").await;
    state.set_active(None, &local.spaces, &events).await;
    assert!(!state.reconcile_rooms([target], &local.spaces, &events).await, "a message that came while the room was open counts as read");
    assert!(flips(&mut rx).is_empty());
    assert!(state.unread().is_empty());
    Ok(())
}
