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
