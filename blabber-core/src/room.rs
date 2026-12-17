use std::{sync::Arc, time::{SystemTime, UNIX_EPOCH}};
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

const MSG_PREFIX: &str = "msg/";
const MEDIA_PREFIX: &str = "media/";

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
            messages: SealedDoc::new(messages.clone(), key.clone(), blobs.clone(), id.clone()),
            media: SealedDoc::new(media.clone(), key, blobs, id)
        });

        Self {
            id,
            name,
            messages,
            media,
            cache: Default::default(),
            sealed,

        }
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
        let sealed = self.sealed()?;

        let sent_at = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64;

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
        let sealed = self.sealed()?;

        let media_key = format!("{MEDIA_PREFIX}{}", Uuid::new_v4());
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
        let Some(sealed) = &self.sealed else { return Ok(Vec::new()) };
        let entries = sealed.messages.get_all(MSG_PREFIX).await?;
        Ok(entries
            .iter()
            .filter_map(|(entry, plaintext)| Self::decode_verified(entry, plaintext))
            .collect()
        )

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
    pub async fn watch(
        &self,
        events: broadcast::Sender<AppEvent>,
        label: impl Into<String>,
        space_id: Uuid,
    ) -> Result<Option<JoinHandle<()>>> {
        let Some(sealed) = &self.sealed else {
            return self.watch_relay_activity(events, label, space_id).await.map(Some);
        };

        self.cache.lock().await.clear();

        let cache = self.cache.clone();
        let room_id = self.id;

        let handle = sealed
            .messages
            .watch(label, MSG_PREFIX, move |entry, change| {
                let cache = cache.clone();
                let events = events.clone();
                async move {
                    // messages are never deleted, so a tombstone means nothing here
                    let Change::Put(plaintext) = change else { return };
                    let Some(message) = Room::decode_verified(&entry, &plaintext) else { return };
                    cache.lock().await.push(message.clone());
                    let _ = events.send(AppEvent::NewMessage { space_id, room_id, message });
                }
            })
            .await?;

        Ok(Some(handle))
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
