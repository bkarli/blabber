use std::collections::HashSet;
use std::path::PathBuf;

use anyhow::{Context, Result};
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::crypto;
use crate::message_store::{append_record, frame, read_frames, read_log, truncate_log, Frame, MessageStoreRoot};
use crate::storage::atomic_write;
use crate::archive::secret_bytes;
use crate::room::{Message, MessageView};
use crate::threshold::{self, Header, Params, PublicKey};

const LOG_FILE: &str = "archive.log";
const HEADER: u8 = 0;
const RECORD: u8 = 1;
const RECORD_AAD: &[u8] = b"blabber archive record v1";
const DEVICE_KEY_CONTEXT: &str = "blabber archive device v1";
pub(crate) const SEGMENT_RECORDS: u32 = 1024;

pub(crate) fn device_key(storage_key: &[u8; 32], space: Uuid, room: Uuid) -> Zeroizing<[u8; 32]> {
    let material = Zeroizing::new([storage_key.as_slice(), space.as_bytes(), room.as_bytes()].concat());
    Zeroizing::new(blake3::derive_key(DEVICE_KEY_CONTEXT, &material))
}

#[derive(Clone)]
struct Segment {
    header: Header,
    key: Zeroizing<[u8; 32]>,
    next: u32,
    written: bool,
}

pub(crate) struct ArchiveLog {
    path: PathBuf,
    params: Params,
    public: PublicKey,
    dev: Zeroizing<[u8; 32]>,
    headers: Vec<Header>,
    session: Vec<Segment>,
    ids: HashSet<Uuid>,
    generation: u64,
}

fn record_aad(ctx: &[u8; 32], segment: Uuid, seq: u32) -> Vec<u8> {
    [RECORD_AAD, ctx.as_slice(), segment.as_bytes(), &seq.to_le_bytes()].concat()
}

impl ArchiveLog {
    pub(crate) async fn open(root: &MessageStoreRoot, room: Uuid, params: Params, public: PublicKey, dev: Zeroizing<[u8; 32]>) -> Result<Self> {
        let path = root.room_file(room, LOG_FILE);
        let read = path.clone();
        let headers = tokio::task::spawn_blocking(move || read_headers(&read)).await??;
        Ok(Self { path, params, public, dev, headers, session: Vec::new(), ids: HashSet::new(), generation: 0 })
    }

    pub(crate) fn locked(&self) -> bool {
        self.headers.len() > self.session.iter().filter(|segment| segment.written).count()
    }

    #[cfg(test)]
    pub(crate) fn headers(&self) -> &[Header] {
        &self.headers
    }

    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    fn session_segments(&self) -> HashSet<Uuid> {
        self.session.iter().filter(|segment| segment.written).map(|segment| segment.header.segment).collect()
    }

    pub(crate) fn locked_headers(&self, max: usize) -> Vec<Header> {
        let session = self.session_segments();
        let locked: Vec<Header> = self.headers.iter().filter(|header| !session.contains(&header.segment)).cloned().collect();
        locked[locked.len().saturating_sub(max)..].to_vec()
    }

    pub(crate) async fn reseal(&mut self, opened: Vec<(Uuid, Zeroizing<[u8; 32]>)>) -> Result<Vec<MessageView>> {
        let session = self.session_segments();
        let mut keys = opened;
        keys.extend(self.session.iter().filter(|segment| segment.written).map(|segment| (segment.header.segment, segment.key.clone())));
        let (path, params, public, dev) = (self.path.clone(), self.params.clone(), self.public.clone(), self.dev.clone());
        let resealed = tokio::task::spawn_blocking(move || {
            let bytes = read_log(&path)?;
            let resealed = reseal_bytes(&bytes, &params, &public, &dev, &keys, &session)?;
            atomic_write(&path, &resealed.bytes)?;
            Ok::<_, anyhow::Error>(resealed)
        })
        .await
        .map_err(anyhow::Error::from)
        .and_then(|resealed| resealed);
        let resealed = match resealed {
            Ok(resealed) => resealed,
            Err(e) => {
                self.session.clear();
                self.ids.clear();
                let path = self.path.clone();
                self.headers = tokio::task::spawn_blocking(move || read_headers(&path)).await??;
                return Err(e);
            }
        };
        self.headers = resealed.headers;
        self.session = resealed.session;
        self.ids = resealed.messages.iter().map(|message| message.id).collect();
        Ok(resealed.messages)
    }

    pub(crate) fn lock(&mut self) {
        self.session.clear();
        self.ids.clear();
        self.generation += 1;
    }

    pub(crate) async fn append(&mut self, message: &MessageView) -> Result<bool> {
        if self.ids.contains(&message.id) {
            return Ok(false);
        }
        if self.session.last().is_none_or(|segment| segment.next >= SEGMENT_RECORDS) {
            let (header, key) = threshold::seal(&self.public, &self.params, Uuid::new_v4(), &self.dev)?;
            self.session.push(Segment { header, key, next: 0, written: false });
        }
        let ctx = *self.params.ctx();
        let segment = self.session.last_mut().context("no open segment")?;
        let plaintext = secret_bytes(&(message.id, &message.message))?;
        let sealed = crypto::encrypt(&segment.key, &plaintext, &record_aad(&ctx, segment.header.segment, segment.next))?;
        let record = frame(Some(RECORD), &sealed)?;
        let bytes = if segment.written {
            record
        } else {
            [frame(Some(HEADER), &postcard::to_allocvec(&segment.header)?)?, record].concat()
        };
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || append_record(&path, &bytes)).await??;
        if !segment.written {
            segment.written = true;
            self.headers.push(segment.header.clone());
        }
        segment.next += 1;
        self.ids.insert(message.id);
        Ok(true)
    }

    #[cfg(test)]
    pub(crate) async fn open_session(&self) -> Result<Vec<MessageView>> {
        let keys: Vec<(Uuid, Zeroizing<[u8; 32]>)> = self.session.iter().map(|segment| (segment.header.segment, segment.key.clone())).collect();
        let (path, ctx) = (self.path.clone(), *self.params.ctx());
        tokio::task::spawn_blocking(move || {
            let bytes = read_log(&path)?;
            let mut current: Option<(Uuid, u32)> = None;
            let mut messages = Vec::new();
            for frame in read_frames(&bytes, true).0 {
                match frame.kind {
                    Some(HEADER) => current = Some((postcard::from_bytes::<Header>(frame.bytes)?.segment, 0)),
                    Some(RECORD) => {
                        let Some((segment, seq)) = current.as_mut() else { continue };
                        if let Some((_, key)) = keys.iter().find(|(id, _)| id == segment) {
                            let plaintext = Zeroizing::new(crypto::decrypt(key, frame.bytes, &record_aad(&ctx, *segment, *seq))?);
                            let (id, message): (Uuid, Message) = postcard::from_bytes(&plaintext)?;
                            messages.push(MessageView { id, message });
                        }
                        *seq += 1;
                    }
                    _ => {}
                }
            }
            Ok(messages)
        })
        .await?
    }
}

struct Resealed {
    bytes: Vec<u8>,
    headers: Vec<Header>,
    session: Vec<Segment>,
    messages: Vec<MessageView>,
}

struct Group {
    header: Header,
    raw: Vec<u8>,
    records: Vec<Vec<u8>>,
}

fn raw_frame<'a>(bytes: &'a [u8], frame: &Frame<'_>) -> &'a [u8] {
    &bytes[frame.offset..frame.offset + 5 + frame.bytes.len()]
}

fn open_records(group: &Group, key: &[u8; 32], ctx: &[u8; 32]) -> Result<Vec<MessageView>> {
    group
        .records
        .iter()
        .enumerate()
        .map(|(seq, record)| {
            let plaintext = Zeroizing::new(crypto::decrypt(key, record, &record_aad(ctx, group.header.segment, seq as u32))?);
            let (id, message): (Uuid, Message) = postcard::from_bytes(&plaintext)?;
            Ok(MessageView { id, message })
        })
        .collect()
}

fn seal_segments(out: &mut Vec<u8>, messages: &[MessageView], params: &Params, public: &PublicKey, dev: &[u8; 32]) -> Result<Vec<Segment>> {
    let mut segments = Vec::new();
    for chunk in messages.chunks(SEGMENT_RECORDS as usize) {
        let (header, key) = threshold::seal(public, params, Uuid::new_v4(), dev)?;
        out.extend(frame(Some(HEADER), &postcard::to_allocvec(&header)?)?);
        for (seq, message) in chunk.iter().enumerate() {
            let plaintext = secret_bytes(&(message.id, &message.message))?;
            out.extend(frame(Some(RECORD), &crypto::encrypt(&key, &plaintext, &record_aad(params.ctx(), header.segment, seq as u32))?)?);
        }
        segments.push(Segment { header, key, next: chunk.len() as u32, written: true });
    }
    Ok(segments)
}

fn sorted(mut messages: Vec<MessageView>, known: &mut HashSet<Uuid>) -> Vec<MessageView> {
    messages.retain(|message| known.insert(message.id));
    messages.sort_by_key(|message| (message.message.sent_at, message.id));
    messages
}

fn reseal_bytes(
    bytes: &[u8],
    params: &Params,
    public: &PublicKey,
    dev: &[u8; 32],
    keys: &[(Uuid, Zeroizing<[u8; 32]>)],
    session: &HashSet<Uuid>,
) -> Result<Resealed> {
    let mut groups: Vec<Group> = Vec::new();
    for frame in read_frames(bytes, true).0 {
        match frame.kind {
            Some(HEADER) => groups.push(Group { header: postcard::from_bytes(frame.bytes)?, raw: raw_frame(bytes, &frame).to_vec(), records: Vec::new() }),
            Some(RECORD) => {
                if let Some(group) = groups.last_mut() {
                    group.raw.extend_from_slice(raw_frame(bytes, &frame));
                    group.records.push(frame.bytes.to_vec());
                }
            }
            _ => anyhow::bail!("unknown record kind in an archive log at byte {}", frame.offset),
        }
    }
    let (mut out, mut headers, mut history, mut current) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for group in &groups {
        match keys.iter().find(|(segment, _)| *segment == group.header.segment) {
            Some((_, key)) if session.contains(&group.header.segment) => current.extend(open_records(group, key, params.ctx())?),
            Some((_, key)) => history.extend(open_records(group, key, params.ctx())?),
            None => {
                out.extend_from_slice(&group.raw);
                headers.push(group.header.clone());
            }
        }
    }
    let mut known = HashSet::new();
    let history = sorted(history, &mut known);
    let current = sorted(current, &mut known);
    let mut segments = seal_segments(&mut out, &history, params, public, dev)?;
    segments.extend(seal_segments(&mut out, &current, params, public, dev)?);
    headers.extend(segments.iter().map(|segment| segment.header.clone()));
    let mut known = HashSet::new();
    let messages = sorted(history.into_iter().chain(current).collect(), &mut known);
    Ok(Resealed { bytes: out, headers, session: segments, messages })
}

fn read_headers(path: &std::path::Path) -> Result<Vec<Header>> {
    let bytes = read_log(path)?;
    let (frames, good) = read_frames(&bytes, true);
    let mut headers = Vec::new();
    for frame in frames {
        match frame.kind {
            Some(HEADER) => headers.push(
                postcard::from_bytes(frame.bytes).with_context(|| format!("decoding a segment header of {} at byte {}", path.display(), frame.offset))?,
            ),
            Some(RECORD) => {}
            _ => anyhow::bail!("unknown record kind in {} at byte {}", path.display(), frame.offset),
        }
    }
    truncate_log(path, bytes.len(), good)?;
    Ok(headers)
}

pub(crate) enum Delivered {
    Shown,
    Hidden,
    Known,
}

pub(crate) async fn remove_room_files(root: &MessageStoreRoot, room: Uuid) -> Result<()> {
    let dir = root.room_file(room, LOG_FILE).parent().map(PathBuf::from).context("an archive log has no room folder")?;
    if tokio::fs::try_exists(&dir).await? {
        tokio::fs::remove_dir_all(&dir).await?;
    }
    Ok(())
}

pub(crate) async fn deliver(log: &mut ArchiveLog, cache: &mut Vec<MessageView>, message: &MessageView) -> Delivered {
    match log.append(message).await {
        Ok(false) => return Delivered::Known,
        Ok(true) => {}
        Err(e) => eprintln!("failed to seal message {} into the archive: {e:#}", message.id),
    }
    if log.locked() {
        return Delivered::Hidden;
    }
    if cache.iter().any(|known| known.id == message.id) {
        return Delivered::Known;
    }
    cache.push(message.clone());
    Delivered::Shown
}

pub(crate) fn lock(log: &mut ArchiveLog, cache: &mut Vec<MessageView>) -> bool {
    cache.clear();
    log.lock();
    log.locked()
}

#[cfg(test)]
#[path = "unit_tests/archive_store.rs"]
mod tests;
