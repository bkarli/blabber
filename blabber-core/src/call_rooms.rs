use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use anyhow::{Context, Result};
use iroh_blobs::store::fs::FsStore;
use iroh_docs::{AuthorId, DocTicket, Entry, api::Doc, protocol::Docs, store::Query};
use n0_future::StreamExt;
use tokio::{sync::broadcast, task::JoinHandle};
use uuid::Uuid;
use serde::{Serialize, Deserialize};
use zeroize::Zeroizing;

use crate::{crypto, events::AppEvent};

const MEMBER_PREFIX: &str = "member/";

/// Members state (in or out of call) as shared in the room doc.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct CallMembership {
    pub endpoint_id: String,
    pub active: bool,
    pub updated_at: u64,
}

#[derive(Serialize, Deserialize, Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallState {
    pub space_id: Uuid,
    pub room_id: Uuid,
    pub muted: bool,
}

/// Mesh voice call room. Has synced doc that tracks whos in the call such that peers ccan dial
/// each other.
#[derive(Clone)]
pub struct CallRoom {
    pub id: Uuid,
    pub name: String,
    pub call_log: Doc,
    /// `None` for a blind relay
    key: Option<Arc<Zeroizing<[u8; 32]>>>,
}

impl CallRoom {
    /// Create a call room with a fresh doc.
    pub async fn new(docs: &Docs, name: impl Into<String>, key: Option<Arc<Zeroizing<[u8; 32]>>>) -> Result<Self> {
        let call_log = docs.create().await?;

        Ok(Self {
            id: Uuid::new_v4(),
            name: name.into(),
            call_log,
            key,
        })
    }

    /// reconstructs a CallRoom handle for a call room that another peer created.
    pub async fn from_ticket(docs: &Docs, id: Uuid, name: impl Into<String>, ticket: DocTicket, key: Option<Arc<Zeroizing<[u8; 32]>>>) -> Result<Self> {
        let call_log = docs.import(ticket).await?;
        Ok(Self {
            id,
            name: name.into(),
            call_log,
            key,
        })
    }

    /// Publish this author's current call state in the doc for others to see.
    pub async fn set_membership(&self, author: AuthorId, endpoint_id: String, active: bool) -> Result<()> {
        let key = self
            .key
            .as_ref()
            .context("cannot publish call presence: no key (blind relay?)")?;

        let updated_at = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis() as u64;
        let membership = CallMembership { endpoint_id, active, updated_at };
        let doc_key = format!("{MEMBER_PREFIX}{author}");
        let plaintext = Zeroizing::new(postcard::to_allocvec(&membership)?);
        let value = crypto::encrypt(key, &plaintext, self.id.as_bytes())?;
        self.call_log.set_bytes(author, doc_key.into_bytes(), value).await?;
        Ok(())
    }

    /// Marks `author` as out of the call if an earlier session left it listed as
    /// active (the app was killed or crashed mid-call, so `leave_call` never
    /// ran). Returns whether anything changed. A no-op on a blind relay.
    pub async fn clear_stale_membership(&self, author: AuthorId, blobs: &FsStore) -> Result<bool> {
        let Some(key) = self.key.as_ref() else {
            return Ok(false);
        };
        let doc_key = format!("{MEMBER_PREFIX}{author}");
        let Some(entry) = self.call_log.get_exact(author, doc_key.as_bytes(), false).await? else {
            return Ok(false);
        };
        let Some(membership) = read_membership(&entry, blobs, key, self.id).await else {
            return Ok(false);
        };
        if !membership.active {
            return Ok(false);
        }
        self.set_membership(author, membership.endpoint_id, false).await?;
        Ok(true)
    }

    /// List the endpoint ids of members currently marked active in this room.
    pub async fn list_active_members(&self, blobs: FsStore) -> Result<Vec<String>> {
        // a blind relay has no key, so it never learns who's in a call
        let Some(key) = self.key.as_ref() else {
            return Ok(Vec::new());
        };

        let entries = self.call_log.get_many(Query::single_latest_per_key().key_prefix(MEMBER_PREFIX)).await?;
        let mut entries = std::pin::pin!(entries);
        let mut active_members = Vec::new();

        while let Some(entry) = entries.next().await {
            let Some(membership) = read_membership(&entry?, &blobs, key, self.id).await else {
                continue;
            };
            if membership.active {
                active_members.push(membership.endpoint_id);
            }
        }
        Ok(active_members)
    }

    /// Watches this room's call_log doc, first every existing entry and then live ones,
    /// emitting NewCallParticipant/CallParticipantLeft for each membership.
    pub async fn watch(
        &self,
        events: broadcast::Sender<AppEvent>,
        blobs: FsStore,
        label: impl Into<String>,
        space_id: Uuid,
    ) -> Result<JoinHandle<()>> {
        let room_id = self.id;
        let key = self.key.clone();
        let reader = blobs.clone();

        crate::sealed_doc::watch_available(self.call_log.clone(), blobs, label, MEMBER_PREFIX, move |entry| {
            let blobs = reader.clone();
            let events = events.clone();
            let key = key.clone();
            async move {
                let Some(key) = key else { return };
                let Some(membership) = read_membership(&entry, &blobs, &key, room_id).await else { return };
                let app_event = if membership.active {
                    AppEvent::NewCallParticipant { space_id, room_id, endpoint_id: membership.endpoint_id }
                } else {
                    AppEvent::CallParticipantLeft { space_id, room_id, endpoint_id: membership.endpoint_id }
                };
                let _ = events.send(app_event);
            }
        })
        .await
    }
}

async fn read_membership(entry: &Entry, blobs: &FsStore, key: &[u8; 32], room_id: Uuid) -> Option<CallMembership> {
    let claimed = std::str::from_utf8(entry.key()).ok()?.strip_prefix(MEMBER_PREFIX)?;
    if claimed != entry.author().to_string() {
        return None;
    }
    let bytes = blobs.blobs().get_bytes(entry.content_hash()).await.ok()?;
    let plaintext = crypto::decrypt(key, &bytes, room_id.as_bytes()).ok()?;
    postcard::from_bytes(&plaintext).ok()
}

#[cfg(test)]
#[path = "unit_tests/call_rooms.rs"]
mod tests;
