use super::*;
use crate::room::MessageContent;

fn root(dir: &std::path::Path, key: u8) -> MessageStoreRoot {
    MessageStoreRoot::new(dir.to_path_buf(), Zeroizing::new([key; 32]))
}

fn text(text: &str, sent_at: u64) -> MessageView {
    MessageView {
        id: Uuid::new_v4(),
        message: Message {
            author: "author".into(),
            content: MessageContent::Text { text: text.into() },
            sent_at,
        },
    }
}

fn texts(messages: &[MessageView]) -> Vec<String> {
    messages
        .iter()
        .map(|m| match &m.message.content {
            MessageContent::Text { text } => text.clone(),
            _ => String::new(),
        })
        .collect()
}

fn log_path(dir: &std::path::Path, room_id: Uuid) -> PathBuf {
    dir.join(room_id.to_string()).join(LOG_FILE)
}

#[tokio::test]
async fn stored_messages_load_back_in_order_and_once() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let room_id = Uuid::new_v4();
    let (mut store, loaded) = MessageStore::open(&root(dir.path(), 1), room_id).await?;
    assert!(loaded.is_empty());

    let messages = [text("one", 1), text("two", 2), text("three", 3)];
    for message in &messages {
        assert!(store.append(message).await?);
    }
    assert!(!store.append(&messages[1]).await?);

    let (_, loaded) = MessageStore::open(&root(dir.path(), 1), room_id).await?;
    assert_eq!(texts(&loaded), ["one", "two", "three"]);
    assert_eq!(loaded.iter().map(|m| m.id).collect::<Vec<_>>(), messages.iter().map(|m| m.id).collect::<Vec<_>>());
    Ok(())
}

#[tokio::test]
async fn a_wrong_key_or_another_room_cannot_load_the_log() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let room_id = Uuid::new_v4();
    let (mut store, _) = MessageStore::open(&root(dir.path(), 1), room_id).await?;
    store.append(&text("secret", 1)).await?;

    assert!(MessageStore::open(&root(dir.path(), 2), room_id).await.is_err());

    let other_room = Uuid::new_v4();
    std::fs::create_dir_all(log_path(dir.path(), other_room).parent().unwrap())?;
    std::fs::copy(log_path(dir.path(), room_id), log_path(dir.path(), other_room))?;
    assert!(MessageStore::open(&root(dir.path(), 1), other_room).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_truncated_last_record_is_dropped_and_appending_continues() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let room_id = Uuid::new_v4();
    let (mut store, _) = MessageStore::open(&root(dir.path(), 1), room_id).await?;
    store.append(&text("kept", 1)).await?;
    store.append(&text("cut", 2)).await?;

    let path = log_path(dir.path(), room_id);
    let full = std::fs::metadata(&path)?.len();
    OpenOptions::new().write(true).open(&path)?.set_len(full - 5)?;

    let (mut store, loaded) = MessageStore::open(&root(dir.path(), 1), room_id).await?;
    assert_eq!(texts(&loaded), ["kept"]);
    store.append(&text("after", 3)).await?;

    let (_, loaded) = MessageStore::open(&root(dir.path(), 1), room_id).await?;
    assert_eq!(texts(&loaded), ["kept", "after"]);
    Ok(())
}

#[tokio::test]
async fn the_log_holds_no_plaintext() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let room_id = Uuid::new_v4();
    let (mut store, _) = MessageStore::open(&root(dir.path(), 1), room_id).await?;
    let message = text("plainly visible words", 1);
    store.append(&message).await?;

    let bytes = std::fs::read(log_path(dir.path(), room_id))?;
    let needle = b"plainly visible words";
    assert!(!bytes.windows(needle.len()).any(|w| w == needle));
    let id = message.id.as_bytes();
    assert!(!bytes.windows(id.len()).any(|w| w == id));
    Ok(())
}

#[tokio::test]
async fn a_reopened_store_skips_ids_it_already_holds() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let room_id = Uuid::new_v4();
    let message = text("once", 1);
    let (mut store, _) = MessageStore::open(&root(dir.path(), 1), room_id).await?;
    store.append(&message).await?;
    let (mut reopened, _) = MessageStore::open(&root(dir.path(), 1), room_id).await?;
    assert!(!reopened.append(&message).await?);
    let (_, loaded) = MessageStore::open(&root(dir.path(), 1), room_id).await?;
    assert_eq!(texts(&loaded), ["once"]);
    Ok(())
}

#[tokio::test]
async fn a_record_stored_twice_loads_once() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let room_id = Uuid::new_v4();
    let (mut store, _) = MessageStore::open(&root(dir.path(), 1), room_id).await?;
    store.append(&text("twice", 1)).await?;
    let path = log_path(dir.path(), room_id);
    let record = std::fs::read(&path)?;
    append_record(&path, &record)?;
    store.append(&text("after", 2)).await?;
    let (_, loaded) = MessageStore::open(&root(dir.path(), 1), room_id).await?;
    assert_eq!(texts(&loaded), ["twice", "after"]);
    Ok(())
}

#[test]
fn frames_round_trip_with_and_without_a_kind_and_stop_at_a_cut_one() -> Result<()> {
    let kinded = [frame(Some(3), b"abc")?, frame(Some(0), b"")?, frame(Some(9), b"xyz")?].concat();
    let cut = &kinded[..kinded.len() - 1];
    let (frames, good) = read_frames(cut, true);
    let read: Vec<(Option<u8>, &[u8], usize)> = frames.iter().map(|f| (f.kind, f.bytes, f.offset)).collect();
    assert_eq!(read, [(Some(3), b"abc".as_slice(), 0), (Some(0), b"".as_slice(), 8)]);
    assert_eq!(good, 13);

    let plain = [frame(None, b"one")?, frame(None, b"two")?].concat();
    let (frames, good) = read_frames(&plain, false);
    assert_eq!(frames.iter().map(|f| (f.kind, f.bytes)).collect::<Vec<_>>(), [(None, b"one".as_slice()), (None, b"two".as_slice())]);
    assert_eq!((frames[1].offset, good), (7, plain.len()));
    assert_eq!(read_frames(&plain[..3], false).1, 0, "a cut length prefix is not a frame");
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn the_log_is_readable_only_by_its_owner() -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir()?;
    let room_id = Uuid::new_v4();
    let (mut store, _) = MessageStore::open(&root(dir.path(), 1), room_id).await?;
    store.append(&text("private", 1)).await?;
    let mode = std::fs::metadata(log_path(dir.path(), room_id))?.permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    Ok(())
}

#[tokio::test]
async fn a_log_that_cannot_be_read_fails_to_open() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let room_id = Uuid::new_v4();
    std::fs::create_dir_all(log_path(dir.path(), room_id))?;
    assert!(MessageStore::open(&root(dir.path(), 1), room_id).await.is_err());
    Ok(())
}
