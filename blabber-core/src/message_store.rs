use std::collections::HashSet;
use std::fs::OpenOptions;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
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

    pub(crate) fn room_file(&self, room_id: Uuid, name: &str) -> PathBuf {
        self.dir.join(room_id.to_string()).join(name)
    }
}

pub(crate) struct Frame<'a> {
    pub(crate) kind: Option<u8>,
    pub(crate) bytes: &'a [u8],
    pub(crate) offset: usize,
}

pub(crate) fn frame(kind: Option<u8>, bytes: &[u8]) -> Result<Vec<u8>> {
    let len = u32::try_from(bytes.len()).context("record too large to store")?;
    let mut framed = Vec::with_capacity(1 + LEN_BYTES + bytes.len());
    framed.extend(kind);
    framed.extend_from_slice(&len.to_le_bytes());
    framed.extend_from_slice(bytes);
    Ok(framed)
}

pub(crate) fn read_frames(bytes: &[u8], kinded: bool) -> (Vec<Frame<'_>>, usize) {
    let head = usize::from(kinded) + LEN_BYTES;
    let mut frames = Vec::new();
    let mut offset = 0;
    while bytes.len() - offset >= head {
        let kind = kinded.then(|| bytes[offset]);
        let len_at = offset + usize::from(kinded);
        let len = u32::from_le_bytes([bytes[len_at], bytes[len_at + 1], bytes[len_at + 2], bytes[len_at + 3]]) as usize;
        let start = offset + head;
        if bytes.len() - start < len {
            break;
        }
        frames.push(Frame { kind, bytes: &bytes[start..start + len], offset });
        offset = start + len;
    }
    (frames, offset)
}

pub(crate) fn read_log(path: &Path) -> Result<Vec<u8>> {
    match std::fs::read(path) {
        Ok(bytes) => Ok(bytes),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

pub(crate) fn truncate_log(path: &Path, total: usize, good: usize) -> Result<()> {
    if good >= total {
        return Ok(());
    }
    eprintln!("dropping {} truncated bytes at the end of {}", total - good, path.display());
    let file = OpenOptions::new()
        .write(true)
        .open(path)
        .with_context(|| format!("opening {}", path.display()))?;
    file.set_len(good as u64)
        .and_then(|()| file.sync_all())
        .with_context(|| format!("truncating {}", path.display()))
}

pub(crate) struct MessageStore {
    path: PathBuf,
    key: Arc<Zeroizing<[u8; 32]>>,
    aad: Vec<u8>,
    ids: HashSet<Uuid>,
}

impl MessageStore {
    pub(crate) async fn open(root: &MessageStoreRoot, room_id: Uuid) -> Result<(Self, Vec<MessageView>)> {
        let path = root.room_file(room_id, LOG_FILE);
        let key = root.key.clone();
        tokio::task::spawn_blocking(move || Self::open_blocking(path, key, room_id)).await?
    }

    fn open_blocking(path: PathBuf, key: Arc<Zeroizing<[u8; 32]>>, room_id: Uuid) -> Result<(Self, Vec<MessageView>)> {
        let aad = [AAD, room_id.as_bytes().as_slice()].concat();
        let bytes = read_log(&path)?;
        let (frames, good) = read_frames(&bytes, false);
        let mut messages = Vec::new();
        let mut ids = HashSet::new();
        for frame in frames {
            let offset = frame.offset;
            let plaintext = crypto::decrypt(&key, frame.bytes, &aad)
                .with_context(|| format!("decrypting {} at byte {offset}", path.display()))?;
            let (id, message): (Uuid, Message) = postcard::from_bytes(&plaintext)
                .with_context(|| format!("decoding {} at byte {offset}", path.display()))?;
            if ids.insert(id) {
                messages.push(MessageView { id, message });
            }
        }
        truncate_log(&path, bytes.len(), good)?;
        Ok((Self { path, key, aad, ids }, messages))
    }

    pub(crate) async fn append(&mut self, message: &MessageView) -> Result<bool> {
        if self.ids.contains(&message.id) {
            return Ok(false);
        }
        let plaintext = Zeroizing::new(postcard::to_allocvec(&(message.id, &message.message))?);
        let ciphertext = crypto::encrypt(&self.key, &plaintext, &self.aad)?;
        let record = frame(None, &ciphertext)?;

        let path = self.path.clone();
        tokio::task::spawn_blocking(move || append_record(&path, &record)).await??;
        self.ids.insert(message.id);
        Ok(true)
    }
}

pub(crate) fn append_record(path: &Path, record: &[u8]) -> Result<()> {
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
#[path = "unit_tests/message_store.rs"]
mod tests;
