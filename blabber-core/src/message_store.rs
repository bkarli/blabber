use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::PathBuf;
use std::sync::Arc;

use anyhow::{Context, Result};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::crypto;
use crate::room::{Message, MessageView};

const AAD: &[u8] = b"blabber message store v1";
const LOG_FILE: &str = "messages.log";
const LEN_BYTES: usize = 4;

#[derive(Clone)]
pub(crate) struct MessageStoreRoot {
    dir: PathBuf,
    key: Arc<Zeroizing<[u8; 32]>>,
}

impl MessageStoreRoot {
    pub(crate) fn new(dir: PathBuf, key: Zeroizing<[u8; 32]>) -> Self {
        Self { dir, key: Arc::new(key) }
    }
}

pub(crate) struct MessageStore {
    path: PathBuf,
    key: Arc<Zeroizing<[u8; 32]>>,
    aad: Vec<u8>,
    ids: HashSet<Uuid>,
}

impl MessageStore {
    pub(crate) async fn open(root: &MessageStoreRoot, room_id: Uuid) -> Result<(Self, Vec<MessageView>)> {
        let path = root.dir.join(room_id.to_string()).join(LOG_FILE);
        let key = root.key.clone();
        tokio::task::spawn_blocking(move || Self::open_blocking(path, key, room_id)).await?
    }

    fn open_blocking(path: PathBuf, key: Arc<Zeroizing<[u8; 32]>>, room_id: Uuid) -> Result<(Self, Vec<MessageView>)> {
        let aad = [AAD, room_id.as_bytes().as_slice()].concat();
        let bytes = match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };

        let mut messages = Vec::new();
        let mut ids = HashSet::new();
        let mut offset = 0;
        while bytes.len() - offset >= LEN_BYTES {
            let len_bytes: [u8; LEN_BYTES] = bytes[offset..offset + LEN_BYTES].try_into()?;
            let len = u32::from_le_bytes(len_bytes) as usize;
            let start = offset + LEN_BYTES;
            if bytes.len() - start < len {
                break;
            }
            let plaintext = crypto::decrypt(&key, &bytes[start..start + len], &aad)
                .with_context(|| format!("decrypting {} at byte {offset}", path.display()))?;
            let (id, message): (Uuid, Message) = postcard::from_bytes(&plaintext)
                .with_context(|| format!("decoding {} at byte {offset}", path.display()))?;
            if ids.insert(id) {
                messages.push(MessageView { id, message });
            }
            offset = start + len;
        }

        if offset < bytes.len() {
            eprintln!("dropping {} truncated bytes at the end of {}", bytes.len() - offset, path.display());
            let file = OpenOptions::new()
                .write(true)
                .open(&path)
                .with_context(|| format!("opening {}", path.display()))?;
            file.set_len(offset as u64)
                .and_then(|()| file.sync_all())
                .with_context(|| format!("truncating {}", path.display()))?;
        }

        Ok((Self { path, key, aad, ids }, messages))
    }

    pub(crate) async fn append(&mut self, message: &MessageView) -> Result<bool> {
        if self.ids.contains(&message.id) {
            return Ok(false);
        }
        let plaintext = Zeroizing::new(postcard::to_allocvec(&(message.id, &message.message))?);
        let ciphertext = crypto::encrypt(&self.key, &plaintext, &self.aad)?;
        let len = u32::try_from(ciphertext.len()).context("message too large to store")?;
        let mut record = Vec::with_capacity(LEN_BYTES + ciphertext.len());
        record.extend_from_slice(&len.to_le_bytes());
        record.extend_from_slice(&ciphertext);

        let path = self.path.clone();
        tokio::task::spawn_blocking(move || append_record(&path, &record)).await??;
        self.ids.insert(message.id);
        Ok(true)
    }
}

fn append_record(path: &PathBuf, record: &[u8]) -> Result<()> {
    let parent = path.parent().context("message log has no parent directory")?;
    std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
    let mut options = OpenOptions::new();
    options.append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path).with_context(|| format!("opening {}", path.display()))?;
    file.write_all(record)
        .and_then(|()| file.sync_data())
        .with_context(|| format!("appending to {}", path.display()))
}

#[cfg(test)]
mod tests {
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
}
