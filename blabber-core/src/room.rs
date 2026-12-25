use std::{collections::HashMap, sync::{Arc, Mutex as StdMutex, OnceLock}, time::{SystemTime, UNIX_EPOCH}};
use crate::sealed_doc::Change;
use base64::{engine::general_purpose::STANDARD as base64_engine, Engine as _};
use image::imageops::FilterType;

use anyhow::{Context, Result};
use iroh_blobs::store::fs::FsStore;
use iroh_docs::{AuthorId, DocTicket, Entry, api::Doc, protocol::Docs};
use tokio::{sync::{Mutex, broadcast}, task::JoinHandle};
use uuid::Uuid;
use serde::{Serialize, Deserialize};
use zeroize::Zeroizing;

use crate::{events::AppEvent, sealed_doc::SealedDoc};
use crate::message_store::{MessageStore, MessageStoreRoot};
use crate::archive_store::{self, ArchiveLog, Delivered};
use crate::threshold::Header;
use crate::group_space::GroupSpace;
use data_encoding::HEXLOWER;

const MSG_PREFIX: &str = "msg/";
const MEDIA_PREFIX: &str = "media/";
const MEDIA_KEY_SEPARATOR: char = '#';
const LOCKED: &str = "the archive is locked; unlock it first";

enum RoomStore {
    Plain(MessageStore),
    Archive(Box<ArchiveLog>),
    Removed,
}

#[derive(Default)]
struct ArchiveSession {
    locked: bool,
    failed: bool,
    live: HashMap<Uuid, String>,
}

impl ArchiveSession {
    fn sync(&mut self, store: &Option<RoomStore>, ready: bool) {
        self.locked = match store {
            Some(RoomStore::Archive(log)) => log.locked(),
            Some(RoomStore::Removed) => true,
            _ => ready,
        };
    }

    fn relock(&mut self, store: &Option<RoomStore>, ready: bool) {
        self.sync(store, ready);
        self.live.clear();
    }

    fn count(&self, me: Option<&str>) -> u64 {
        self.live.values().filter(|author| me != Some(author.as_str())).count() as u64
    }
}

fn media_file_key(hex: &str) -> Option<Zeroizing<[u8; 32]>> {
    let bytes = Zeroizing::new(HEXLOWER.decode(hex.as_bytes()).ok()?);
    let mut key = Zeroizing::new([0u8; 32]);
    if bytes.len() != key.len() {
        return None;
    }
    key.copy_from_slice(&bytes);
    Some(key)
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Message {
    pub author: String,
    pub content: MessageContent,
    pub sent_at: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct MessageView {
    pub id: Uuid,
    #[serde(flatten)]
    pub message: Message,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub enum MessageContent {
    Text { text: String },
    Image {
        filename: String,
        mime: String,
        thumbnail_base64: String,
        media_key: String,
    },
    File {
        filename: String,
        mime: String,
        size: u64,
        media_key: String
    },
}

#[derive(Clone)]
struct Sealed {
    messages: SealedDoc,
    media: SealedDoc,
}

#[derive(Clone)]
pub struct Room {
    pub id: Uuid,
    pub name: String,

    pub messages: Doc,
    pub media: Doc,
    pub cache: Arc<Mutex<Vec<MessageView>>>,
    
    // None for blind relay
    sealed: Option<Sealed>,
    group: Option<Arc<GroupSpace>>,
    store: Arc<Mutex<Option<RoomStore>>>,
    archive: bool,
    session: Arc<StdMutex<ArchiveSession>>,
    archive_root: Arc<OnceLock<MessageStoreRoot>>,
}

impl Room {
    pub async fn new(
        docs: &Docs,
        blobs: FsStore,
        name: impl Into<String>,
        key: Option<Arc<Zeroizing<[u8; 32]>>>
    )-> Result<Self> {
        let messages = docs.create().await?;
        let media = docs.create().await?;

        Ok(Self::assemble(Uuid::new_v4(), name.into(), messages, media, blobs, key))
    }

    /// Attach to a room another peer already created, via its shared doc tickets.
    pub async fn from_ticket(
        docs: &Docs,
        blobs: FsStore,
        id: Uuid,
        name: impl Into<String>,
        ticket: DocTicket,
        media_ticket: DocTicket,
        key: Option<Arc<Zeroizing<[u8; 32]>>>
    ) -> Result<Self> {
        let messages = docs.import(ticket).await?;
        let media = docs.import(media_ticket).await?;
        Ok(Self::assemble(id, name.into(), messages, media, blobs, key))
    }

    /// Create a sealed component only if there is a key provided 
    fn assemble(id: Uuid,
        name: String,
        messages: Doc,
        media: Doc,
        blobs: FsStore,
        key: Option<Arc<Zeroizing<[u8; 32]>>>,
    ) -> Self {
        let sealed = key.map(|key| Sealed{
            messages: SealedDoc::new(messages.clone(), key.clone(), blobs.clone(), id),
            media: SealedDoc::new(media.clone(), key, blobs, id)
        });

        Self {
            id,
            name,
            messages,
            media,
            cache: Default::default(),
            sealed,
            group: None,
            store: Default::default(),
            archive: false,
            session: Default::default(),
            archive_root: Default::default(),
        }
    }

    pub(crate) fn with_group(mut self, group: Option<Arc<GroupSpace>>) -> Self {
        self.group = group;
        self
    }

    pub(crate) fn with_archive(mut self, archive: bool) -> Self {
        self.archive = archive;
        self
    }

    pub(crate) fn is_archive(&self) -> bool {
        self.archive
    }

    pub(crate) fn archive_locked(&self) -> bool {
        self.session.lock().unwrap().locked
    }

    pub(crate) fn archive_live_count(&self, me: Option<&str>) -> u64 {
        self.session.lock().unwrap().count(me)
    }

    fn archive_keys_ready(&self) -> bool {
        self.group.as_ref().is_some_and(|group| group.archive_ready(self.id).is_ok())
    }

    fn writable(&self) -> Result<&Sealed> {
        if self.archive {
            self.group.as_ref().context("an archive room needs its space's group")?.archive_ready(self.id)?;
            if self.archive_locked() {
                anyhow::bail!(LOCKED);
            }
        }
        self.sealed()
    }

    async fn ensure_archive_log(&self, store: &mut Option<RoomStore>) {
        let ready = self.archive_keys_ready();
        let root = self.archive_root.get();
        let failed = self.session.lock().unwrap().failed;
        if store.is_none()
            && ready
            && !failed
            && let (Some(group), Some(root)) = (self.group.as_ref(), root)
            && let Some((params, public, dev)) = group.archive_sealing(self.id).await
        {
            match ArchiveLog::open(root, self.id, params, public, dev).await {
                Ok(log) => *store = Some(RoomStore::Archive(Box::new(log))),
                Err(e) => {
                    eprintln!("archive of room {} unavailable, it stays locked: {e:#}", self.id);
                    self.session.lock().unwrap().failed = true;
                }
            }
        }
        self.session.lock().unwrap().sync(store, ready);
    }

    pub(crate) async fn open_archive_log(&self, root: &MessageStoreRoot) {
        if !self.archive {
            return;
        }
        let _ = self.archive_root.set(root.clone());
        let Ok(mut store) = self.store.try_lock() else { return };
        self.ensure_archive_log(&mut store).await;
    }

    pub(crate) async fn lock_archive(&self) -> Result<()> {
        if !self.archive {
            anyhow::bail!("room {} is not an archive room", self.id);
        }
        let mut store = self.store.lock().await;
        let mut cache = self.cache.lock().await;
        match store.as_mut() {
            Some(RoomStore::Archive(log)) => {
                archive_store::lock(log, &mut cache);
            }
            _ => cache.clear(),
        }
        let ready = self.archive_keys_ready();
        self.session.lock().unwrap().relock(&store, ready);
        Ok(())
    }

    pub(crate) async fn remove_archive(&self) {
        let mut store = self.store.lock().await;
        *store = Some(RoomStore::Removed);
        self.cache.lock().await.clear();
        self.session.lock().unwrap().relock(&store, true);
    }

    pub(crate) async fn unlock_headers(&self) -> Option<(Vec<Header>, u64)> {
        let mut store = self.store.lock().await;
        self.ensure_archive_log(&mut store).await;
        match store.as_ref() {
            Some(RoomStore::Archive(log)) if log.locked() => Some((log.locked_headers(crate::archive::UNLOCK_SEGMENTS), log.generation())),
            _ => None,
        }
    }

    pub(crate) async fn fill_unlock(&self, keys: Vec<(Uuid, Zeroizing<[u8; 32]>)>, generation: u64) -> Result<bool> {
        let mut store = self.store.lock().await;
        let Some(RoomStore::Archive(log)) = store.as_mut() else { return Ok(false) };
        if log.generation() != generation || !log.locked() {
            return Ok(false);
        }
        let history = log.reseal(keys).await?;
        let mut cache = self.cache.lock().await;
        let mut merged: Vec<MessageView> = history;
        let known: std::collections::HashSet<Uuid> = merged.iter().map(|message| message.id).collect();
        merged.extend(cache.drain(..).filter(|message| !known.contains(&message.id)));
        merged.sort_by_key(|message| (message.message.sent_at, message.id));
        *cache = merged;
        let ready = self.archive_keys_ready();
        self.session.lock().unwrap().relock(&store, ready);
        Ok(true)
    }

    async fn deliver_archive(&self, message: MessageView, events: &broadcast::Sender<AppEvent>, space_id: Uuid) -> bool {
        let mut store = self.store.lock().await;
        if matches!(*store, Some(RoomStore::Removed)) {
            return false;
        }
        self.session.lock().unwrap().live.insert(message.id, message.message.author.clone());
        self.ensure_archive_log(&mut store).await;
        let mut cache = self.cache.lock().await;
        let shown = match store.as_mut() {
            Some(RoomStore::Archive(log)) => match archive_store::deliver(log, &mut cache, &message).await {
                Delivered::Shown => true,
                Delivered::Hidden => return true,
                Delivered::Known => return false,
            },
            _ if self.archive_locked() => {
                eprintln!("dropping message {} of a locked archive without an open log", message.id);
                return true;
            }
            _ if cache.iter().any(|known| known.id == message.id) => false,
            _ => {
                cache.push(message.clone());
                true
            }
        };
        if shown {
            let _ = events.send(AppEvent::NewMessage { space_id, room_id: self.id, message });
        }
        false
    }

    /// return the sealed component if there is None
    /// then youre a blind relay
    fn sealed(&self) -> Result<&Sealed> {
        self.sealed.as_ref().context("No room key (blind relay)")
    }

    /// the write path for all message sent in the room. Adds the metadata to the message.
    pub async fn send_content(
        &self,
        author: AuthorId,
        content: MessageContent
    ) -> Result<()> {
        if self.archive {
            self.ensure_archive_log(&mut *self.store.lock().await).await;
        }
        let sealed = self.writable()?;

        let sent_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;

        if let Some(group) = &self.group {
            if self.archive {
                return group.send_archive_chat(self.id, content, sent_at).await;
            }
            return group.send_chat(self.id, content, sent_at).await;
        }

        let message = Message {
            author: author.to_string(),
            content,
            sent_at
        };

        // opaque doc key: timestamp/author only live inside the encrypted payload
        let doc_key = format!("{MSG_PREFIX}{}", Uuid::new_v4());
        let plaintext = Zeroizing::new(postcard::to_allocvec(&message)?);
        sealed.messages.put(author, doc_key, &plaintext).await
    }

    /// wrapper to give plaintext messages better signature.
    pub async fn send_message(&self, author: AuthorId, content: impl Into<String>) -> Result<()> {
        self.send_content(author, MessageContent::Text { text: content.into() }).await
    }

    /// generates the preview of an image without having to get the full sized file.
    fn generate_thumbnail(data: &[u8]) -> Result<String> {
        let img = image::load_from_memory(data)?;
        let thumb = img.resize(240, 240, FilterType::Triangle);

        let mut buf = Vec::new();
        thumb.write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Jpeg)?;
        Ok(base64_engine.encode(&buf))
    }

    /// downloads the before sent media from separate media doc
    pub async fn store_media(
        &self,
        author: AuthorId,
        data: &[u8],
    ) -> Result<String> {
        if self.archive {
            self.ensure_archive_log(&mut *self.store.lock().await).await;
        }
        let sealed = self.writable()?;

        let media_key = format!("{MEDIA_PREFIX}{}", Uuid::new_v4());
        if self.group.is_some() {
            let key = Arc::new(Zeroizing::new(rand::random::<[u8; 32]>()));
            let hex = Zeroizing::new(HEXLOWER.encode(key.as_slice()));
            sealed.media.rekeyed(key).put(author, media_key.clone(), data).await?;
            return Ok(format!("{media_key}{MEDIA_KEY_SEPARATOR}{}", hex.as_str()));
        }
        sealed.media.put(author, media_key.clone(), data).await?;

        Ok(media_key)
    }

    /// used for sending images of any format and generating the preview.
    pub async fn send_image(
        &self,
        author: AuthorId,
        filename: impl Into<String>,
        mime: impl Into<String>,
        data: Vec<u8>,
    ) -> Result<()> {
        let thumbnail_base64 = Room::generate_thumbnail(&data)?;
        let media_key = self.store_media(author, &data).await?;

        self.send_content(author, MessageContent::Image {
            filename: filename.into(),
            mime: mime.into(),
            thumbnail_base64,
            media_key,
        }).await
    }

    /// same as send image but for arbitrary file content.
    pub async fn send_file(
        &self,
        author: AuthorId,
        filename: impl Into<String>,
        mime: impl Into<String>,
        data: Vec<u8>,
    ) -> Result<()> {
        let size = data.len() as u64;
        let media_key = self.store_media(author, &data).await?;

        self.send_content(author, MessageContent::File {
            filename: filename.into(),
            mime: mime.into(),
            size,
            media_key,
        }).await
    }

    /// `None` if the media isn't in the store yet (not synced) or this room has no key.
    /// counterpart to store_media. Given a media key, fetches decrypts and returns raw file.
    pub async fn get_media(
        &self,
        media_key: &str,
    ) -> Result<Option<Vec<u8>>> {
        let Some(sealed) = &self.sealed else { return Ok(None)};
        if let Some((doc_key, hex)) = media_key.split_once(MEDIA_KEY_SEPARATOR) {
            let key = media_file_key(hex).context("malformed media key")?;
            let media = sealed.media.rekeyed(Arc::new(key)).get_exact(doc_key).await?;
            return Ok(media.map(|(_, plaintext)| plaintext.to_vec()));
        }
        if self.group.is_some() {
            anyhow::bail!("media key without its file key");
        }
        let media = sealed.media.get_exact(media_key).await?;
        Ok(media.map(|(_,plaintext)| plaintext.to_vec()))
    }

    /// decode message and return it with the id from its doc key if the author matches
    fn decode_verified(entry: &Entry, plaintext: &[u8]) -> Option<MessageView> {
        let id = std::str::from_utf8(entry.key()).ok()?.strip_prefix(MSG_PREFIX)?.parse().ok()?;
        let message: Message = postcard::from_bytes(plaintext).ok()?;
        (message.author == entry.author().to_string()).then_some(MessageView { id, message })
    }


    /// returns all the messages in a specific room in no defined order.
    pub async fn list_messages(&self) -> Result<Vec<MessageView>> {
        if self.sealed.is_none() {
            return Ok(Vec::new());
        }
        Ok(self.cache.lock().await.clone())
    }

    /// fetches a specific doc entry
    pub async fn get_exact_message(
        &self,
        doc_key: &str, 
    ) -> Result<Option<MessageView>> {
        let Some(sealed) =  &self.sealed else { return Ok(None) };
        let found = sealed.messages.get_exact(doc_key).await?;
        Ok(found.and_then(|(entry,plaintext)| Self::decode_verified(&entry, &plaintext)))
    }


    /// clears self.cache and refills it from the messages doc: first every existing message, then live ones.
    pub(crate) async fn watch(
        &self,
        events: broadcast::Sender<AppEvent>,
        label: impl Into<String>,
        space_id: Uuid,
        store: Option<MessageStoreRoot>,
    ) -> Result<Option<JoinHandle<()>>> {
        let Some(sealed) = &self.sealed else {
            return self.watch_relay_activity(events, label, space_id).await.map(Some);
        };
        if self.archive {
            if let Some(root) = store {
                self.open_archive_log(&root).await;
            }
            return Ok(None);
        }

        self.cache.lock().await.clear();

        let room_id = self.id;

        if let Some(root) = store {
            match MessageStore::open(&root, room_id).await {
                Ok((store, stored)) => {
                    self.cache.lock().await.extend(stored.iter().cloned());
                    for message in stored {
                        let _ = events.send(AppEvent::NewMessage { space_id, room_id, message });
                    }
                    *self.store.lock().await = Some(RoomStore::Plain(store));
                }
                Err(e) => eprintln!("message store of room {room_id} unavailable: {e:#}"),
            }
        }

        if self.group.is_some() {
            return Ok(None);
        }

        let room = self.clone();
        let handle = sealed
            .messages
            .watch(label, MSG_PREFIX, move |entry, change| {
                let room = room.clone();
                let events = events.clone();
                async move {
                    // messages are never deleted, so a tombstone means nothing here
                    let Change::Put(plaintext) = change else { return };
                    let Some(message) = Room::decode_verified(&entry, &plaintext) else { return };
                    room.deliver(message, &events, space_id).await;
                }
            })
            .await?;

        Ok(Some(handle))
    }

    pub(crate) async fn deliver(&self, message: MessageView, events: &broadcast::Sender<AppEvent>, space_id: Uuid) -> bool {
        if self.archive {
            return self.deliver_archive(message, events, space_id).await;
        }
        {
            let mut store = self.store.lock().await;
            match store.as_mut() {
                Some(RoomStore::Plain(store)) => match store.append(&message).await {
                    Ok(false) => return false,
                    Ok(true) => {}
                    Err(e) => eprintln!("failed to store message {}: {e:#}", message.id),
                },
                Some(RoomStore::Removed) => return false,
                Some(RoomStore::Archive(_)) | None => {
                    if self.cache.lock().await.iter().any(|known| known.id == message.id) {
                        return false;
                    }
                }
            }
        }
        self.cache.lock().await.push(message.clone());
        let _ = events.send(AppEvent::NewMessage { space_id, room_id: self.id, message });
        false
    }

    /// Blind relay: emits `RelayActivity` for each new message entry another
    /// peer syncs to us. Live inserts only, so existing history never fires;
    /// the content stays encrypted and unread.
    async fn watch_relay_activity(
        &self,
        events: broadcast::Sender<AppEvent>,
        label: impl Into<String>,
        space_id: Uuid,
    ) -> Result<JoinHandle<()>> {
        let room_id = self.id;
        crate::sealed_doc::watch_doc(self.messages.clone(), label, move |event| {
            let events = events.clone();
            async move {
                if let iroh_docs::engine::LiveEvent::InsertRemote { entry, .. } = event
                    && entry.key().starts_with(MSG_PREFIX.as_bytes())
                    && entry.content_len() > 0
                {
                    let author_id = entry.author().to_string();
                    let _ = events.send(AppEvent::RelayActivity { space_id, room_id, author_id });
                }
            }
        })
        .await
    }
}

#[cfg(test)]
#[path = "unit_tests/room.rs"]
mod tests;
