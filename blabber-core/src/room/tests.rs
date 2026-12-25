use super::*;
use crate::events::ArchiveStatus;
use crate::{Identity, Node};
use std::os::unix::fs::PermissionsExt;
use std::time::Duration;
use tempfile::TempDir;

#[test]
fn a_lock_marks_the_session_and_restarts_the_live_count() {
    let mut session = ArchiveSession::default();
    session.live.insert(Uuid::new_v4(), "other".into());
    session.live.insert(Uuid::new_v4(), "another".into());
    session.live.insert(Uuid::new_v4(), "me".into());
    assert_eq!(session.count(Some("me")), 2, "own messages don't count");
    assert_eq!(session.count(None), 3);
    session.relock(&None, true);
    assert!(session.locked, "a ready archive without an open log is locked");
    assert_eq!(session.count(Some("me")), 0, "a lock restarts the live count");
    session.relock(&None, false);
    assert!(!session.locked, "an archive still setting up has nothing to lock");
}

#[test]
fn a_removed_archive_stays_locked() {
    let mut session = ArchiveSession::default();
    session.live.insert(Uuid::new_v4(), "other".into());
    session.relock(&Some(RoomStore::Removed), false);
    assert!(session.locked, "a removed archive is locked whatever its keys say");
    assert_eq!(session.count(None), 0);
}

const WAIT: Duration = Duration::from_secs(60);

async fn local_node(name: &str) -> Result<(Node, TempDir)> {
    let dir = tempfile::tempdir()?;
    let mut node = Node::new(Identity::new(name));
    node.open_storage(dir.path())?;
    node.create_endpoint().await?;
    node.create_blobs().await?;
    node.create_gossip().await?;
    node.create_docs_engine().await?;
    Ok((node, dir))
}

async fn eventually<F, Fut>(mut check: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + WAIT;
    loop {
        if check().await {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn docs(node: &Node) -> &Docs {
    node.docs.as_ref().unwrap()
}

fn blobs(node: &Node) -> FsStore {
    node.blobs.clone().unwrap()
}

async fn keyed_room(node: &Node) -> Result<Room> {
    Room::new(docs(node), blobs(node), "general", Some(Arc::new(Zeroizing::new([3u8; 32])))).await
}

fn text_message(author: &str, text: &str) -> MessageView {
    MessageView { id: Uuid::new_v4(), message: Message { author: author.into(), content: MessageContent::Text { text: text.into() }, sent_at: 1 } }
}

fn text_of(message: &MessageView) -> Option<&str> {
    match &message.message.content {
        MessageContent::Text { text } => Some(text),
        _ => None,
    }
}

fn announced(events: &mut broadcast::Receiver<AppEvent>, room: Uuid) -> usize {
    let mut count = 0;
    while let Ok(event) = events.try_recv() {
        if matches!(event, AppEvent::NewMessage { room_id, .. } if room_id == room) {
            count += 1;
        }
    }
    count
}

fn store_root(dir: &TempDir) -> MessageStoreRoot {
    MessageStoreRoot::new(dir.path().join("rooms"), Zeroizing::new([5u8; 32]))
}

async fn put_message(room: &Room, author: AuthorId, key: String, message: &Message) -> Result<()> {
    room.sealed()?.messages.put(author, key, &postcard::to_allocvec(message)?).await
}

#[tokio::test]
async fn a_room_without_a_store_delivers_each_message_once() -> Result<()> {
    let (node, _dir) = local_node("deliver").await?;
    let room = keyed_room(&node).await?;
    let mut events = node.events.subscribe();
    let message = text_message("someone", "hello");
    room.deliver(message.clone(), &node.events, Uuid::nil()).await;
    room.deliver(message.clone(), &node.events, Uuid::nil()).await;
    let cached = room.list_messages().await?;
    assert_eq!(cached.len(), 1, "a known id is delivered once");
    assert_eq!(cached[0].id, message.id);
    assert_eq!(announced(&mut events, room.id), 1, "a known id is announced once");
    node.shutdown().await
}

#[tokio::test]
async fn the_message_store_dedupes_and_refills_the_history_after_a_restart() -> Result<()> {
    let (node, dir) = local_node("store").await?;
    let room = keyed_room(&node).await?;
    let root = store_root(&dir);
    room.watch(node.events.clone(), "store", Uuid::nil(), Some(root.clone())).await?;
    let message = text_message("someone", "kept");
    room.deliver(message.clone(), &node.events, Uuid::nil()).await;
    room.deliver(message.clone(), &node.events, Uuid::nil()).await;
    assert_eq!(room.list_messages().await?.len(), 1);

    let reopened = Room::assemble(room.id, room.name.clone(), room.messages.clone(), room.media.clone(), blobs(&node), Some(Arc::new(Zeroizing::new([3u8; 32]))));
    let mut events = node.events.subscribe();
    reopened.watch(node.events.clone(), "store", Uuid::nil(), Some(root)).await?;
    let history = reopened.list_messages().await?;
    assert_eq!(history.iter().map(|m| m.id).collect::<Vec<_>>(), vec![message.id], "the stored message comes back once");
    assert_eq!(announced(&mut events, room.id), 1, "the refill announces the stored message");
    reopened.deliver(message, &node.events, Uuid::nil()).await;
    assert_eq!(reopened.list_messages().await?.len(), 1, "a stored id is not delivered again after a restart");
    node.shutdown().await
}

#[tokio::test]
async fn a_failed_append_still_shows_the_message() -> Result<()> {
    let (node, dir) = local_node("readonly").await?;
    let room = keyed_room(&node).await?;
    let root = store_root(&dir);
    room.watch(node.events.clone(), "readonly", Uuid::nil(), Some(root.clone())).await?;
    let room_dir = root.room_file(room.id, "x").parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&room_dir)?;
    std::fs::set_permissions(&room_dir, std::fs::Permissions::from_mode(0o500))?;
    if std::fs::write(room_dir.join("probe"), b"").is_ok() {
        std::fs::set_permissions(&room_dir, std::fs::Permissions::from_mode(0o700))?;
        return node.shutdown().await;
    }
    let mut events = node.events.subscribe();
    room.deliver(text_message("someone", "unsaved"), &node.events, Uuid::nil()).await;
    std::fs::set_permissions(&room_dir, std::fs::Permissions::from_mode(0o700))?;
    assert!(!root.room_file(room.id, "messages.log").exists(), "the append really failed");
    assert_eq!(room.list_messages().await?.iter().filter_map(text_of).collect::<Vec<_>>(), ["unsaved"]);
    assert_eq!(announced(&mut events, room.id), 1, "a message whose append failed is still announced");
    node.shutdown().await
}

#[tokio::test]
async fn the_watcher_delivers_only_messages_signed_by_their_author() -> Result<()> {
    let (node, _dir) = local_node("watcher").await?;
    let room = keyed_room(&node).await?;
    let author = docs(&node).author_create().await?;
    let other = docs(&node).author_create().await?;
    let honest = Message { author: author.to_string(), content: MessageContent::Text { text: "honest".into() }, sent_at: 1 };
    let forged = Message { author: other.to_string(), content: MessageContent::Text { text: "forged".into() }, sent_at: 2 };
    let unnamed = Message { author: author.to_string(), content: MessageContent::Text { text: "unnamed".into() }, sent_at: 3 };
    let honest_id = Uuid::new_v4();
    let forged_key = format!("{MSG_PREFIX}{}", Uuid::new_v4());
    put_message(&room, author, format!("{MSG_PREFIX}{honest_id}"), &honest).await?;
    put_message(&room, author, forged_key.clone(), &forged).await?;
    put_message(&room, author, format!("{MSG_PREFIX}not-a-uuid"), &unnamed).await?;

    room.watch(node.events.clone(), "watcher", Uuid::nil(), None).await?;
    let history = room.list_messages().await?;
    assert_eq!(history.iter().map(|m| (m.id, text_of(m))).collect::<Vec<_>>(), vec![(honest_id, Some("honest"))]);
    assert!(room.get_exact_message(&format!("{MSG_PREFIX}{honest_id}")).await?.is_some_and(|m| m.id == honest_id));
    assert!(room.get_exact_message(&forged_key).await?.is_none(), "a message naming another author is refused");

    room.send_message(author, "sent").await?;
    assert!(
        eventually(|| async { room.list_messages().await.unwrap().iter().any(|m| text_of(m) == Some("sent") && m.message.author == author.to_string()) }).await,
        "a sent message reaches the history through the watcher"
    );
    node.shutdown().await
}

#[tokio::test]
async fn media_keys_open_only_their_own_file() -> Result<()> {
    let (node, _dir) = local_node("media").await?;
    let room = keyed_room(&node).await?;
    let author = docs(&node).author_create().await?;
    let media_key = room.store_media(author, b"body").await?;
    assert!(!media_key.contains(MEDIA_KEY_SEPARATOR), "a legacy room keeps the room key");
    assert_eq!(room.get_media(&media_key).await?, Some(b"body".to_vec()));
    assert_eq!(room.get_media("media/unknown").await?, None);
    let malformed = format!("{media_key}{MEDIA_KEY_SEPARATOR}zz");
    assert!(room.get_media(&malformed).await.unwrap_err().to_string().contains("malformed media key"));
    let wrong_key = format!("{media_key}{MEDIA_KEY_SEPARATOR}{}", "00".repeat(32));
    assert_eq!(room.get_media(&wrong_key).await?, None, "another file key opens nothing");

    assert!(media_file_key(&"ab".repeat(32)).is_some());
    assert!(media_file_key(&"ab".repeat(31)).is_none(), "a short key is refused");
    assert!(media_file_key(&"ab".repeat(33)).is_none(), "a long key is refused");
    assert!(media_file_key(&"AB".repeat(32)).is_none(), "only lowercase hex");

    assert!(room.send_image(author, "x.png", "image/png", b"not an image".to_vec()).await.is_err());
    let thumbnail = Room::generate_thumbnail(&tiny_png()?)?;
    let jpeg = base64_engine.decode(thumbnail)?;
    assert_eq!(image::guess_format(&jpeg)?, image::ImageFormat::Jpeg);
    node.shutdown().await
}

fn tiny_png() -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    image::RgbImage::new(4, 4).write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)?;
    Ok(bytes)
}

#[tokio::test]
async fn a_blind_relay_room_reads_and_writes_nothing() -> Result<()> {
    let (node, _dir) = local_node("relay").await?;
    let room = Room::new(docs(&node), blobs(&node), "relay", None).await?;
    let author = docs(&node).author_create().await?;
    assert!(room.send_message(author, "hi").await.unwrap_err().to_string().contains("No room key"));
    assert!(room.store_media(author, b"x").await.is_err());
    assert_eq!(room.get_media("media/x").await?, None);
    assert!(room.get_exact_message("msg/x").await?.is_none());
    room.deliver(text_message("someone", "hidden"), &node.events, Uuid::nil()).await;
    assert!(room.list_messages().await?.is_empty(), "a relay lists no messages");
    assert!(room.lock_archive().await.is_err(), "an ordinary room has no archive to lock");
    node.shutdown().await
}

async fn status(node: &Node, space: Uuid, room: Uuid) -> Option<ArchiveStatus> {
    node.snapshot().await.spaces.into_iter().find(|s| s.id == space)?.archives.remove(&room).map(|view| view.status)
}

#[tokio::test]
async fn a_v2_room_reads_nothing_from_its_messages_doc() -> Result<()> {
    let (mut node, _dir) = local_node("v2doc").await?;
    node.start_read_tracking().await?;
    let space = node.create_space_v2("space").await?;
    let device = space.writable_author()?;
    let room = space.create_room(&node, device, "general").await?;
    let planted = Message { author: device.to_string(), content: MessageContent::Text { text: "planted".into() }, sent_at: 1 };
    put_message(&room, device, format!("{MSG_PREFIX}{}", Uuid::new_v4()), &planted).await?;
    room.watch(node.events.clone(), "v2doc", space.id(), None).await?;
    assert!(room.list_messages().await?.is_empty(), "a v2 room never reads msg/ entries");
    assert!(room.get_media("media/x").await.unwrap_err().to_string().contains("without its file key"));
    node.shutdown().await
}

#[tokio::test]
async fn a_removed_archive_room_takes_nothing_through_an_old_clone() -> Result<()> {
    let (mut node, _dir) = local_node("removed").await?;
    node.start_read_tracking().await?;
    let space = node.create_space_v2("space").await?;
    let device = space.writable_author()?;
    let room_id = space.create_archive_room(&node, device, "vault", 1, vec![device]).await?.context("listed")?.id;
    assert!(eventually(|| async { status(&node, space.id(), room_id).await == Some(ArchiveStatus::Unlocked) }).await);
    node.send_message(space.id(), room_id, "sealed").await?;
    let room = space.room(room_id).await?;
    assert!(eventually(|| async { room.list_messages().await.unwrap().iter().any(|m| text_of(m) == Some("sealed")) }).await);
    node.lock_archive(space.id(), room_id).await?;
    let generation = room.unlock_headers().await.context("a locked room with history has headers to unlock")?.1;
    assert!(room.deliver(text_message("someone", "hidden"), &node.events, space.id()).await, "a locked room seals a delivery and signals it");
    node.remove_archive_room(space.id(), room_id).await?;

    let mut events = node.events.subscribe();
    assert!(!room.deliver(text_message("someone", "late"), &node.events, space.id()).await, "a removed room signals nothing");
    assert!(room.list_messages().await?.is_empty());
    assert_eq!(announced(&mut events, room_id), 0);
    assert!(room.unlock_headers().await.is_none(), "a removed room has nothing to unlock");
    assert!(!room.fill_unlock(Vec::new(), generation).await?, "a removed room takes no unlocked history");
    assert!(room.archive_locked());
    let refused = room.send_message(device, "late").await.unwrap_err().to_string();
    assert!(refused.contains("the room's keys are not ready yet"), "{refused}");
    node.shutdown().await
}

#[tokio::test]
async fn a_ready_archive_without_its_log_fails_closed() -> Result<()> {
    let (mut node, _dir) = local_node("closed").await?;
    node.start_read_tracking().await?;
    let space = node.create_space_v2("space").await?;
    let device = space.writable_author()?;
    let room_id = space.create_archive_room(&node, device, "vault", 1, vec![device]).await?.context("listed")?.id;
    assert!(eventually(|| async { status(&node, space.id(), room_id).await == Some(ArchiveStatus::Unlocked) }).await);
    let listed = space.room(room_id).await?;
    let detached = Room::assemble(room_id, "vault".into(), listed.messages.clone(), listed.media.clone(), blobs(&node), Some(Arc::new(Zeroizing::new([3u8; 32]))))
        .with_group(listed.group.clone())
        .with_archive(true);
    let mut events = node.events.subscribe();
    assert!(detached.deliver(text_message("someone", "dropped"), &node.events, space.id()).await, "a dropped message still signals the read task");
    assert!(detached.list_messages().await?.is_empty(), "a message that can't be sealed is not shown");
    assert_eq!(announced(&mut events, room_id), 0);
    assert!(detached.archive_locked());
    assert!(detached.send_message(device, "x").await.unwrap_err().to_string().contains(LOCKED));
    assert!(detached.store_media(device, b"x").await.unwrap_err().to_string().contains(LOCKED));
    node.shutdown().await
}
