use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result};
use iroh::{EndpointAddr, EndpointId};
use iroh_blobs::store::fs::FsStore;
use iroh_docs::api::protocol::{AddrInfoOptions, ShareMode};
use iroh_docs::api::Doc;
use iroh_docs::protocol::Docs;
use iroh_docs::{AuthorId, DocTicket, Entry, engine::LiveEvent};
use rand::prelude::*;
use serde::{Deserialize, Serialize};
use tokio::sync::{broadcast, Mutex};
use tokio::task::JoinHandle;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::call_rooms::CallRoom;
use crate::invite::{Invite, RelayInvite};
use crate::presence::{MemberView, Presence};
use crate::room::Room;
use crate::sealed_doc::{self, Change, Scan, SealedDoc};
use crate::{AppEvent, Node};

// Doc key prefixes. `member/`, `room/` and `callroom/` are sealed.
// `relay/`, `room-relay/` and `callroom-relay/` are cleartext, so a keyless
// blind relay can still read them.
// Note: none of these may be a prefix of another ("room/" vs "room-relay/" is fine).
const MEMBER_PREFIX: &str = "member/";
const RELAY_PREFIX: &str = "relay/";
const ROOM_PREFIX: &str = "room/";
const ROOM_RELAY_PREFIX: &str = "room-relay/";
const CALLROOM_PREFIX: &str = "callroom/";
const CALLROOM_RELAY_PREFIX: &str = "callroom-relay/";

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Member {
    pub author_id: String,
    pub endpoint_id: String,
    pub display_name: String,
    pub joined_at: u64,
    /// True for a blind relay's own presence entry.
    #[serde(default)]
    pub is_relay: bool,
}

#[derive(Serialize, Deserialize)]
pub struct RoomRecord {
    id: Uuid,
    name: String,
    messages_ticket: String,
    media_ticket: String,
}

/// Cleartext discovery pointer for a room: no name, and both tickets are
/// read-only, so a blind relay can sync/seed both the messages and media docs
/// without being able to write to them or decrypt their content.
#[derive(Serialize, Deserialize)]
pub struct RoomRelayRecord {
    id: Uuid,
    messages_ticket: String,
    media_ticket: String,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
struct CallRoomRecord {
    id: Uuid,
    name: String,
    ticket: String,
}

/// Cleartext discovery pointer for a call room: read-only ticket, no name.
#[derive(Serialize, Deserialize, Debug, Clone)]
struct CallRoomRelayRecord {
    id: Uuid,
    ticket: String,
}

/// The encrypted views of the space's docs. Only exists if we hold the space key.
#[derive(Clone)]
struct Sealed {
    info: SealedDoc,
    members: SealedDoc,
}

/// A shared space: an `info` doc and a `members` doc, synced peer-to-peer
/// through iroh-docs. Every entry is sealed with the space key except the
/// blind-relay entries (`relay/`, `room-relay/`, `callroom-relay/`), which
/// are cleartext so a keyless relay can still find and distribute them.
/// A blind relay has no key and no `Sealed`: it can sync and seed every doc,
/// but never decrypt or write real content.
#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct RoomInfo {
    pub id: Uuid,
    pub name: String,
}

impl From<&Room> for RoomInfo {
    fn from(room: &Room) -> Self {
        Self { id: room.id, name: room.name.clone() }
    }
}

impl From<&CallRoom> for RoomInfo {
    fn from(room: &CallRoom) -> Self {
        Self { id: room.id, name: room.name.clone() }
    }
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct SpaceSnapshot {
    pub id: Uuid,
    pub name: String,
    pub rooms: Vec<RoomInfo>,
    pub call_rooms: Vec<RoomInfo>,
    pub members: Vec<MemberView>,
    pub participants: HashMap<Uuid, Vec<String>>,
}

#[derive(Clone)]
pub struct Space {
    id: Uuid,
    name: String,

    /// Raw docs, for tickets, syncing and the cleartext relay entries.
    pub info: Doc,
    pub members: Doc,
    /// `None` for a blind relay. Kept for invites and for the rooms' own sealed docs.
    key: Option<Arc<Zeroizing<[u8; 32]>>>,
    /// `None` for a blind relay.
    sealed: Option<Sealed>,
    /// Push registration key: derived from `key` for members, carried by the
    /// relay invite for relays (`None` for relays joined with a pre-push ticket).
    push_key: Option<[u8; 32]>,
    /// A relay has an author too, used only to sign its cleartext presence entry.
    author: Option<AuthorId>,
    blobs: FsStore,

    pub docs: Docs,
    pub rooms: Arc<Mutex<Vec<Room>>>,
    pub call_rooms: Arc<Mutex<Vec<CallRoom>>>,
    pub member_cache: Arc<Mutex<Vec<Member>>>,
    online: Arc<StdMutex<HashSet<EndpointId>>>,

    /// Every background watcher of this space and its rooms.
    watch_handles: Arc<StdMutex<Option<Vec<JoinHandle<()>>>>>,
}

impl Space {
    /// Creates a new space with a freshly generated key. `id` comes from the
    /// caller, since `Node::create_space` needs it up front to derive `author`.
    pub async fn new(
        docs: &Docs,
        blobs: FsStore,
        id: Uuid,
        author: AuthorId,
        endpoint_id: String,
        display_name: String,
        name: impl Into<String>,
    ) -> Result<Self> {
        let info = docs.create().await?;
        let members = docs.create().await?;
        let key = Arc::new(Zeroizing::new(rand::rng().random::<[u8; 32]>()));

        let space = Self::assemble(docs, blobs, id, name.into(), info, members, Some(key), Some(author));
        space.insert_self_as_member(author, endpoint_id, display_name).await?;
        Ok(space)
    }

    pub async fn from_invite(
        docs: &Docs,
        blobs: FsStore,
        invite: Invite,
        author: AuthorId,
        endpoint_id: String,
        display_name: impl Into<String>,
    ) -> Result<Self> {
        let info = docs.import(invite.info_ticket.parse::<DocTicket>()?).await?;
        let members = docs.import(invite.member_ticket.parse::<DocTicket>()?).await?;
        let key = Arc::new(Zeroizing::new(invite.space_key));

        let space = Self::assemble(
            docs,
            blobs,
            invite.space_id,
            invite.space_name.clone(),
            info,
            members,
            Some(key),
            Some(author),
        );
        space.insert_self_as_member(author, endpoint_id, display_name.into()).await?;
        Ok(space)
    }

    /// Create a space from a `RelayInvite`: a keyless blind relay. It can
    /// sync/seed the space's docs but never decrypt or write real content.
    pub async fn from_relay_invite(
        docs: &Docs,
        blobs: FsStore,
        invite: RelayInvite,
        author: AuthorId,
        endpoint_id: String,
        display_name: impl Into<String>,
    ) -> Result<Self> {
        let info = docs.import(invite.info_ticket.parse::<DocTicket>()?).await?;
        let members = docs.import(invite.member_ticket.parse::<DocTicket>()?).await?;

        let mut space = Self::assemble(
            docs,
            blobs,
            invite.space_id,
            invite.space_name.clone(),
            info,
            members,
            None,
            Some(author),
        );
        space.push_key = invite.push_key;
        space.insert_self_as_relay(author, endpoint_id, display_name.into()).await?;
        Ok(space)
    }

    #[allow(clippy::too_many_arguments)]
    fn assemble(
        docs: &Docs,
        blobs: FsStore,
        id: Uuid,
        name: String,
        info: Doc,
        members: Doc,
        key: Option<Arc<Zeroizing<[u8; 32]>>>,
        author: Option<AuthorId>,
    ) -> Self {
        // both docs share the space id as context; the key prefixes keep them apart in the AAD
        let sealed = key.clone().map(|key| Sealed {
            info: SealedDoc::new(info.clone(), key.clone(), blobs.clone(), id),
            members: SealedDoc::new(members.clone(), key, blobs.clone(), id),
        });
        let push_key = key.as_ref().map(|key| crate::crypto::derive_push_key(key));

        Self {
            id,
            name,
            info,
            members,
            key,
            sealed,
            push_key,
            author,
            blobs,
            docs: docs.clone(),
            rooms: Default::default(),
            call_rooms: Default::default(),
            member_cache: Default::default(),
            online: Default::default(),
            watch_handles: Arc::new(StdMutex::new(Some(Vec::new()))),
        }
    }

    fn sealed(&self) -> Result<&Sealed> {
        self.sealed.as_ref().context("no space key (blind relay?)")
    }

    // ---------------------------------------------------------------- members

    /// Write (or overwrite) `author`'s sealed member record.
    pub(crate) async fn put_member(&self, author: AuthorId, member: &Member) -> Result<()> {
        let plaintext = Zeroizing::new(postcard::to_allocvec(member)?);
        self.sealed()?
            .members
            .put(author, format!("{MEMBER_PREFIX}{author}"), &plaintext)
            .await
    }

    /// Once invited or the space is created, insert yourself as a member.
    async fn insert_self_as_member(
        &self,
        author: AuthorId,
        endpoint_id: String,
        display_name: String,
    ) -> Result<()> {
        let member = Member {
            author_id: author.to_string(),
            endpoint_id,
            display_name,
            joined_at: now_secs(),
            is_relay: false,
        };
        self.put_member(author, &member).await
    }

    /// Announce this relay's own presence in the members doc, in cleartext,
    /// so real members' member lists show "there's a relay attached".
    async fn insert_self_as_relay(
        &self,
        author: AuthorId,
        endpoint_id: String,
        display_name: String,
    ) -> Result<()> {
        let member = Member {
            author_id: author.to_string(),
            endpoint_id,
            display_name,
            joined_at: now_secs(),
            is_relay: true,
        };

        let key = format!("{RELAY_PREFIX}{author}");
        let plaintext = postcard::to_allocvec(&member)?;
        self.members.set_bytes(author, key.into_bytes(), plaintext).await?;
        Ok(())
    }

    /// Remove yourself from the members doc. This writes a tombstone (an
    /// empty value under the same key) rather than deleting anything
    /// locally-only, so the departure reaches every peer syncing `members`.
    /// A keyless relay announced itself under `relay/`, a member under `member/`.
    async fn remove_self_as_member(&self, author: AuthorId) -> Result<()> {
        let prefix = if self.sealed.is_some() { MEMBER_PREFIX } else { RELAY_PREFIX };
        let key = format!("{prefix}{author}");
        self.members.del(author, key.into_bytes()).await?;
        Ok(())
    }

    /// Leave this space for good: announce the departure by writing a
    /// tombstone and drop the local doc replicas.
    ///
    /// The tombstone is only queued for replication when this returns, not
    /// confirmed by every peer. We give it a short window to go out over
    /// already-connected gossip/sync sessions before tearing the docs down.
    /// Peers we weren't connected to may not see the departure until they
    /// next sync with someone who did.
    pub(crate) async fn leave(&self, author: AuthorId) -> Result<()> {
        self.remove_self_as_member(author).await?;

        tokio::time::sleep(std::time::Duration::from_millis(500)).await;

        self.docs.drop_doc(self.members.id()).await.ok();
        self.docs.drop_doc(self.info.id()).await.ok();

        Ok(())
    }

    /// Current members: the sealed member records (only if we hold the key)
    /// plus every relay's cleartext presence entry.
    pub async fn list_members(&self) -> Result<Vec<Member>> {
        let mut members = Vec::new();

        if let Some(sealed) = &self.sealed {
            for (entry, plaintext) in sealed.members.get_all_with(MEMBER_PREFIX, Scan::OwnKeys).await? {
                if let Some(member) = decode_member(&entry, MEMBER_PREFIX, &plaintext) {
                    members.push(member);
                }
            }
        }

        // cleartext relay presence, readable by anyone syncing this doc
        for entry in sealed_doc::scan_prefix(&self.members, RELAY_PREFIX, Scan::OwnKeys).await? {
            if entry.content_len() == 0 {
                continue; // tombstone: the relay stopped announcing itself
            }
            let Ok(bytes) = self.blobs.blobs().get_bytes(entry.content_hash()).await else {
                continue; // not synced yet
            };
            if let Some(member) = decode_member(&entry, RELAY_PREFIX, &bytes) {
                members.push(member);
            }
        }

        Ok(members)
    }

    async fn member_joined(&self, member: Member, events: &broadcast::Sender<AppEvent>, presence: &Presence) {
        {
            let mut cache = self.member_cache.lock().await;
            match cache.iter_mut().find(|m| m.author_id == member.author_id) {
                Some(existing) => *existing = member.clone(),
                None => cache.push(member.clone()),
            }
        }
        let peer = self.peer(&member);
        let member = self.member_view(member, presence);
        let _ = events.send(AppEvent::MemberChanged { space_id: self.id, member });
        if let Some(peer) = peer {
            self.sync_with(self.all_docs().await, vec![peer]).await;
        }
    }

    /// Every doc of this space: info, members and each room's docs.
    async fn all_docs(&self) -> Vec<Doc> {
        let mut docs = vec![self.info.clone(), self.members.clone()];
        for room in self.rooms.lock().await.iter() {
            docs.push(room.messages.clone());
            docs.push(room.media.clone());
        }
        for room in self.call_rooms.lock().await.iter() {
            docs.push(room.call_log.clone());
        }
        docs
    }

    /// Every peer we could sync with: members and relays from the member
    /// list, plus the peers iroh-docs remembers for the members doc (the only
    /// ones a keyless relay knows, since it can't read the member list).
    async fn known_peers(&self) -> Vec<EndpointId> {
        let mut ids: HashSet<EndpointId> =
            self.member_cache.lock().await.iter().filter_map(|m| self.peer(m)).map(|p| p.id).collect();
        if let Ok(Some(remembered)) = self.members.get_sync_peers().await {
            ids.extend(remembered.iter().filter_map(|bytes| EndpointId::from_bytes(bytes).ok()));
        }
        ids.into_iter().collect()
    }

    /// Dials every known peer again on every doc. A dropped connection
    /// (app suspended, network switch, peer restarted) is never re-dialled by
    /// iroh itself, and a failed sync is never retried, so after one of
    /// those nothing syncs until somebody calls this.
    pub(crate) async fn resync(&self) {
        let peers: Vec<EndpointAddr> = self.known_peers().await.into_iter().map(EndpointAddr::new).collect();
        for doc in self.all_docs().await {
            // with no peers iroh-docs still dials the ones it remembers for this doc
            if let Err(e) = doc.start_sync(peers.clone()).await {
                eprintln!("[{}] failed to resync: {e:#}", self.name);
            }
        }
    }

    /// The cheap periodic version of `resync`: dials, on the members doc
    /// only, the known peers we have no live link to. Once one answers, its
    /// `NeighborUp` makes `watch_presence` sync every other doc with it.
    pub(crate) async fn redial_offline(&self) {
        let online = self.online.lock().unwrap().clone();
        let offline: Vec<EndpointAddr> = self
            .known_peers()
            .await
            .into_iter()
            .filter(|id| !online.contains(id))
            .map(EndpointAddr::new)
            .collect();
        if offline.is_empty() {
            return;
        }
        if let Err(e) = self.members.start_sync(offline).await {
            eprintln!("[{}] failed to redial offline peers: {e:#}", self.name);
        }
    }

    fn peer(&self, member: &Member) -> Option<EndpointAddr> {
        if self.author.is_some_and(|a| a.to_string() == member.author_id) {
            return None;
        }
        member.endpoint_id.parse::<EndpointId>().ok().map(EndpointAddr::new)
    }

    async fn sync_with(&self, docs: Vec<Doc>, peers: Vec<EndpointAddr>) {
        if peers.is_empty() {
            return;
        }
        for doc in docs {
            if let Err(e) = doc.start_sync(peers.clone()).await {
                eprintln!("[{}] failed to sync with members: {e:#}", self.name);
            }
        }
    }

    pub async fn members(&self, presence: &Presence) -> Vec<MemberView> {
        let cache = self.member_cache.lock().await.clone();
        cache.into_iter().map(|m| self.member_view(m, presence)).collect()
    }

    pub async fn snapshot(&self, presence: &Presence) -> SpaceSnapshot {
        let rooms = self.rooms.lock().await.iter().map(RoomInfo::from).collect();
        let call_rooms = self.call_rooms.lock().await.clone();
        let mut participants = HashMap::new();
        for room in &call_rooms {
            let active = room.list_active_members(self.blobs.clone()).await.unwrap_or_default();
            participants.insert(room.id, active);
        }
        SpaceSnapshot {
            id: self.id,
            name: self.name.clone(),
            rooms,
            call_rooms: call_rooms.iter().map(RoomInfo::from).collect(),
            members: self.members(presence).await,
            participants,
        }
    }

    pub(crate) fn online_endpoints(&self) -> Vec<EndpointId> {
        self.online.lock().unwrap().iter().copied().collect()
    }

    pub(crate) async fn member_by_endpoint(&self, endpoint: EndpointId, presence: &Presence) -> Option<MemberView> {
        let endpoint = endpoint.to_string();
        let member = self.member_cache.lock().await.iter().find(|m| m.endpoint_id == endpoint).cloned()?;
        Some(self.member_view(member, presence))
    }

    fn member_view(&self, member: Member, presence: &Presence) -> MemberView {
        let online = member
            .endpoint_id
            .parse::<EndpointId>()
            .is_ok_and(|id| self.online.lock().unwrap().contains(&id));
        presence.view(member, online)
    }

    async fn set_online(
        &self,
        endpoint: EndpointId,
        online: bool,
        events: &broadcast::Sender<AppEvent>,
        presence: &Presence,
    ) {
        let changed = {
            let mut set = self.online.lock().unwrap();
            if online { set.insert(endpoint) } else { set.remove(&endpoint) }
        };
        if !changed {
            return;
        }
        if let Some(member) = self.member_by_endpoint(endpoint, presence).await {
            let _ = events.send(AppEvent::MemberChanged { space_id: self.id, member });
        }
    }

    async fn member_left(&self, author_id: String, events: &broadcast::Sender<AppEvent>) {
        self.member_cache.lock().await.retain(|m| m.author_id != author_id);
        let _ = events.send(AppEvent::MemberLeft { space_id: self.id, author_id });
    }

    // ------------------------------------------------------------------ rooms

    pub async fn create_room(&self, node: &Node, author: AuthorId, name: impl Into<String>) -> Result<Room> {
        let sealed = self.sealed().context("cannot create a room")?;
        let name = name.into();
        let room = Room::new(&self.docs, self.blobs.clone(), name.clone(), self.key.clone()).await?;

        let messages_ticket = room.messages.share(ShareMode::Write, AddrInfoOptions::RelayAndAddresses).await?;
        let media_ticket = room.media.share(ShareMode::Write, AddrInfoOptions::RelayAndAddresses).await?;
        let messages_read_ticket = room.messages.share(ShareMode::Read, AddrInfoOptions::RelayAndAddresses).await?;
        let media_read_ticket = room.media.share(ShareMode::Read, AddrInfoOptions::RelayAndAddresses).await?;

        let record = RoomRecord {
            id: room.id,
            name,
            messages_ticket: messages_ticket.to_string(),
            media_ticket: media_ticket.to_string(),
        };
        let relay_record = RoomRelayRecord {
            id: room.id,
            messages_ticket: messages_read_ticket.to_string(),
            media_ticket: media_read_ticket.to_string(),
        };

        // Register the room *before* publishing it, so our own info watcher
        // sees it as known instead of importing it a second time.
        self.rooms.lock().await.push(room.clone());

        let plaintext = Zeroizing::new(postcard::to_allocvec(&record)?);
        sealed.info.put(author, format!("{ROOM_PREFIX}{}", room.id), &plaintext).await?;

        // cleartext pointer, readable without the space key
        let relay_key = format!("{ROOM_RELAY_PREFIX}{}", room.id);
        self.info
            .set_bytes(author, relay_key.into_bytes(), postcard::to_allocvec(&relay_record)?)
            .await?;

        self.watch_room(&room, &node.events).await?;

        let _ = node.events.send(AppEvent::NewRoom {
            space_id: self.id,
            room_id: room.id,
            room_name: room.name.clone(),
        });

        Ok(room)
    }

    pub async fn create_call_room(&self, node: &Node, author: AuthorId, name: impl Into<String>) -> Result<CallRoom> {
        let sealed = self.sealed().context("cannot create a call room")?;
        let name = name.into();
        let room = CallRoom::new(&self.docs, name.clone(), self.key.clone()).await?;

        let write_ticket = room.call_log.share(ShareMode::Write, AddrInfoOptions::RelayAndAddresses).await?;
        let read_ticket = room.call_log.share(ShareMode::Read, AddrInfoOptions::RelayAndAddresses).await?;

        let record = CallRoomRecord {
            id: room.id,
            name,
            ticket: write_ticket.to_string(),
        };
        let relay_record = CallRoomRelayRecord {
            id: room.id,
            ticket: read_ticket.to_string(),
        };

        // register before publishing, see `create_room`
        self.call_rooms.lock().await.push(room.clone());

        let plaintext = Zeroizing::new(postcard::to_allocvec(&record)?);
        sealed.info.put(author, format!("{CALLROOM_PREFIX}{}", room.id), &plaintext).await?;

        let relay_key = format!("{CALLROOM_RELAY_PREFIX}{}", room.id);
        self.info
            .set_bytes(author, relay_key.into_bytes(), postcard::to_allocvec(&relay_record)?)
            .await?;

        self.watch_call_room(&room, &node.events).await?;

        let _ = node.events.send(AppEvent::NewCallRoom {
            space_id: self.id,
            room_id: room.id,
            room_name: room.name.clone(),
        });

        Ok(room)
    }

    /// A text room of this space by id.
    pub async fn room(&self, room_id: Uuid) -> Result<Room> {
        self.rooms
            .lock()
            .await
            .iter()
            .find(|room| room.id == room_id)
            .cloned()
            .with_context(|| format!("room {room_id} not found in space {}", self.id))
    }

    /// A call room of this space by id.
    pub async fn call_room(&self, room_id: Uuid) -> Result<CallRoom> {
        self.call_rooms
            .lock()
            .await
            .iter()
            .find(|room| room.id == room_id)
            .cloned()
            .with_context(|| format!("call room {room_id} not found in space {}", self.id))
    }

    async fn is_known_room(&self, id: Uuid) -> bool {
        self.rooms.lock().await.iter().any(|r| r.id == id)
    }

    async fn is_known_call_room(&self, id: Uuid) -> bool {
        self.call_rooms.lock().await.iter().any(|r| r.id == id)
    }

    /// Import a room discovered in the info doc and start watching it.
    /// No-op if we already know it. Relays get no name and no `NewRoom` event.
    async fn add_room(
        &self,
        id: Uuid,
        name: String,
        messages_ticket: &str,
        media_ticket: &str,
        events: &broadcast::Sender<AppEvent>,
    ) -> Result<()> {
        if self.is_known_room(id).await {
            return Ok(());
        }

        let room = Room::from_ticket(
            &self.docs,
            self.blobs.clone(),
            id,
            name,
            messages_ticket.parse::<DocTicket>()?,
            media_ticket.parse::<DocTicket>()?,
            self.key.clone(),
        )
        .await?;

        self.rooms.lock().await.push(room.clone());
        self.watch_room(&room, events).await?;
        let peers = self.member_cache.lock().await.iter().filter_map(|m| self.peer(m)).collect();
        self.sync_with(vec![room.messages.clone(), room.media.clone()], peers).await;

        if self.sealed.is_some() {
            let _ = events.send(AppEvent::NewRoom {
                space_id: self.id,
                room_id: room.id,
                room_name: room.name.clone(),
            });
        }
        Ok(())
    }

    /// Same as `add_room`, for call rooms.
    async fn add_call_room(
        &self,
        id: Uuid,
        name: String,
        ticket: &str,
        events: &broadcast::Sender<AppEvent>,
    ) -> Result<()> {
        if self.is_known_call_room(id).await {
            return Ok(());
        }

        let room = CallRoom::from_ticket(&self.docs, id, name, ticket.parse::<DocTicket>()?, self.key.clone()).await?;

        self.call_rooms.lock().await.push(room.clone());
        self.watch_call_room(&room, events).await?;
        let peers = self.member_cache.lock().await.iter().filter_map(|m| self.peer(m)).collect();
        self.sync_with(vec![room.call_log.clone()], peers).await;

        if self.sealed.is_some() {
            let _ = events.send(AppEvent::NewCallRoom {
                space_id: self.id,
                room_id: room.id,
                room_name: room.name.clone(),
            });
        }
        Ok(())
    }

    async fn watch_room(&self, room: &Room, events: &broadcast::Sender<AppEvent>) -> Result<()> {
        let label = format!("{}/{}", self.name, room.name);
        if let Some(handle) = room.watch(events.clone(), label, self.id).await? {
            self.keep(handle);
        }
        Ok(())
    }

    async fn watch_call_room(&self, room: &CallRoom, events: &broadcast::Sender<AppEvent>) -> Result<()> {
        let label = format!("{}/call/{}", self.name, room.name);
        self.keep(room.watch(events.clone(), self.blobs.clone(), label, self.id).await?);
        Ok(())
    }

    fn keep(&self, handle: JoinHandle<()>) {
        match self.watch_handles.lock().unwrap().as_mut() {
            Some(handles) => handles.push(handle),
            None => handle.abort(),
        }
    }

    pub(crate) async fn stop_watching(&self) {
        loop {
            let handles = {
                let mut guard = self.watch_handles.lock().unwrap();
                let handles = guard.as_mut().map(std::mem::take).unwrap_or_default();
                if handles.is_empty() {
                    *guard = None;
                }
                handles
            };
            if handles.is_empty() {
                break;
            }
            for handle in &handles {
                handle.abort();
            }
            for handle in handles {
                let _ = handle.await;
            }
        }
    }

    // --------------------------------------------------------------- watching

    /// Starts every live watcher of this space: members, relay presence,
    /// online/offline, rooms and call rooms. Each one first delivers what's
    /// already in its doc and then live changes, so there's no separate
    /// catch-up step: this replaces `sync_rooms`, `sync_call_rooms`,
    /// `watch_members` and `watch_info`.
    pub async fn watch(&self, events: broadcast::Sender<AppEvent>, presence: Presence) -> Result<()> {
        self.member_cache.lock().await.clear();

        self.keep(self.watch_presence(events.clone(), presence.clone()).await?);
        self.keep(self.watch_relay_members(events.clone(), presence.clone()).await?);

        match &self.sealed {
            Some(sealed) => {
                self.keep(self.watch_members(sealed, events.clone(), presence).await?);
                self.keep(self.watch_rooms(sealed, events.clone()).await?);
                self.keep(self.watch_call_rooms(sealed, events).await?);
            }
            None => {
                self.keep(self.watch_relay_rooms(events.clone()).await?);
                self.keep(self.watch_relay_call_rooms(events).await?);
            }
        }
        Ok(())
    }

    /// Sealed member records: joins, updates and tombstones.
    async fn watch_members(
        &self,
        sealed: &Sealed,
        events: broadcast::Sender<AppEvent>,
        presence: Presence,
    ) -> Result<JoinHandle<()>> {
        let space = self.clone();
        sealed
            .members
            .watch_with(format!("{}/members", self.name), MEMBER_PREFIX, Scan::OwnKeys, move |entry, change| {
                let space = space.clone();
                let events = events.clone();
                let presence = presence.clone();
                async move {
                    match change {
                        Change::Deleted => {
                            if let Some(author) = own_key_author(&entry, MEMBER_PREFIX) {
                                space.member_left(author, &events).await;
                            }
                        }
                        Change::Put(plaintext) => {
                            if let Some(member) = decode_member(&entry, MEMBER_PREFIX, &plaintext) {
                                space.member_joined(member, &events, &presence).await;
                            }
                        }
                    }
                }
            })
            .await
    }

    /// Relays' cleartext presence entries. Watched by everyone, relays included.
    async fn watch_relay_members(&self, events: broadcast::Sender<AppEvent>, presence: Presence) -> Result<JoinHandle<()>> {
        let space = self.clone();
        let label = format!("{}/relays", self.name);
        sealed_doc::watch_available_with(self.members.clone(), self.blobs.clone(), label, RELAY_PREFIX, Scan::OwnKeys, move |entry| {
            let space = space.clone();
            let events = events.clone();
            let presence = presence.clone();
            async move {
                if entry.content_len() == 0 {
                    if let Some(author) = own_key_author(&entry, RELAY_PREFIX) {
                        space.member_left(author, &events).await;
                    }
                    return;
                }
                let Ok(bytes) = space.blobs.blobs().get_bytes(entry.content_hash()).await else { return };
                if let Some(member) = decode_member(&entry, RELAY_PREFIX, &bytes) {
                    space.member_joined(member, &events, &presence).await;
                }
            }
        })
        .await
    }

    /// Online/offline: gossip neighbours of the members doc. These aren't
    /// entries, so this is the one place that needs the raw event stream.
    async fn watch_presence(&self, events: broadcast::Sender<AppEvent>, presence: Presence) -> Result<JoinHandle<()>> {
        let space = self.clone();
        let label = format!("{}/presence", self.name);
        sealed_doc::watch_doc(self.members.clone(), label, move |event| {
            let space = space.clone();
            let events = events.clone();
            let presence = presence.clone();
            async move {
                let (peer, online) = match event {
                    LiveEvent::NeighborUp(peer) => (peer, true),
                    LiveEvent::NeighborDown(peer) => (peer, false),
                    _ => return,
                };
                space.set_online(peer, online, &events, &presence).await;
                if online {
                    // A (re)connected peer: catch up on every other doc too,
                    // whose own links may have dropped with the old connection.
                    space.sync_with(space.all_docs().await, vec![EndpointAddr::new(peer)]).await;
                }
            }
        })
        .await
    }

    /// Sealed room records in the info doc.
    async fn watch_rooms(&self, sealed: &Sealed, events: broadcast::Sender<AppEvent>) -> Result<JoinHandle<()>> {
        let space = self.clone();
        sealed
            .info
            .watch(format!("{}/rooms", self.name), ROOM_PREFIX, move |_entry, change| {
                let space = space.clone();
                let events = events.clone();
                async move {
                    let Change::Put(plaintext) = change else { return };
                    let Ok(record) = postcard::from_bytes::<RoomRecord>(&plaintext) else { return };
                    let id = record.id;
                    if let Err(e) = space
                        .add_room(id, record.name, &record.messages_ticket, &record.media_ticket, &events)
                        .await
                    {
                        eprintln!("[{}] failed to add room {id}: {e:#}", space.name);
                    }
                }
            })
            .await
    }

    /// Sealed call room records in the info doc.
    async fn watch_call_rooms(&self, sealed: &Sealed, events: broadcast::Sender<AppEvent>) -> Result<JoinHandle<()>> {
        let space = self.clone();
        sealed
            .info
            .watch(format!("{}/callrooms", self.name), CALLROOM_PREFIX, move |_entry, change| {
                let space = space.clone();
                let events = events.clone();
                async move {
                    let Change::Put(plaintext) = change else { return };
                    let Ok(record) = postcard::from_bytes::<CallRoomRecord>(&plaintext) else { return };
                    let id = record.id;
                    if let Err(e) = space.add_call_room(id, record.name, &record.ticket, &events).await {
                        eprintln!("[{}] failed to add call room {id}: {e:#}", space.name);
                    }
                }
            })
            .await
    }

    /// Blind relay: discover rooms through the cleartext read-only pointers.
    async fn watch_relay_rooms(&self, events: broadcast::Sender<AppEvent>) -> Result<JoinHandle<()>> {
        let space = self.clone();
        let label = format!("{}/relay-rooms", self.name);
        sealed_doc::watch_available(self.info.clone(), self.blobs.clone(), label, ROOM_RELAY_PREFIX, move |entry| {
            let space = space.clone();
            let events = events.clone();
            async move {
                if entry.content_len() == 0 {
                    return;
                }
                let Ok(bytes) = space.blobs.blobs().get_bytes(entry.content_hash()).await else { return };
                let Ok(record) = postcard::from_bytes::<RoomRelayRecord>(&bytes) else { return };
                let id = record.id;
                // the relay never learns the real name; the id stands in
                if let Err(e) = space
                    .add_room(id, id.to_string(), &record.messages_ticket, &record.media_ticket, &events)
                    .await
                {
                    eprintln!("[{}] failed to add relay room {id}: {e:#}", space.name);
                }
            }
        })
        .await
    }

    /// Blind relay: discover call rooms through the cleartext read-only pointers.
    async fn watch_relay_call_rooms(&self, events: broadcast::Sender<AppEvent>) -> Result<JoinHandle<()>> {
        let space = self.clone();
        let label = format!("{}/relay-callrooms", self.name);
        sealed_doc::watch_available(self.info.clone(), self.blobs.clone(), label, CALLROOM_RELAY_PREFIX, move |entry| {
            let space = space.clone();
            let events = events.clone();
            async move {
                if entry.content_len() == 0 {
                    return;
                }
                let Ok(bytes) = space.blobs.blobs().get_bytes(entry.content_hash()).await else { return };
                let Ok(record) = postcard::from_bytes::<CallRoomRelayRecord>(&bytes) else { return };
                let id = record.id;
                if let Err(e) = space.add_call_room(id, id.to_string(), &record.ticket, &events).await {
                    eprintln!("[{}] failed to add relay call room {id}: {e:#}", space.name);
                }
            }
        })
        .await
    }

    // ---------------------------------------------------------------- invites

    pub async fn create_invite(&self) -> Result<Invite> {
        Invite::from_space(self).await
    }

    pub async fn create_relay_invite(&self) -> Result<RelayInvite> {
        RelayInvite::from_space(self).await
    }

    /// This space's invite, encrypted for local storage. Picks a real `Invite`
    /// or a keyless `RelayInvite` depending on whether this space has a key.
    pub async fn encrypted_invite(&self, storage_key: &[u8; 32]) -> Result<Vec<u8>> {
        if self.key.is_some() {
            self.create_invite().await?.serialize_invite_encrypted(storage_key)
        } else {
            self.create_relay_invite().await?.serialize_invite_encrypted(storage_key)
        }
    }


    pub fn id(&self) -> Uuid {
        self.id
    }

    pub fn key(&self) -> Option<Arc<Zeroizing<[u8; 32]>>> {
        self.key.clone()
    }

    /// The key push registrations for this space are authenticated with.
    pub fn push_key(&self) -> Option<[u8; 32]> {
        self.push_key
    }

    pub fn author(&self) -> Option<AuthorId> {
        self.author
    }

    /// The author this node writes to the space with.
    pub fn writable_author(&self) -> Result<AuthorId> {
        self.author.context("this space has no writable author")
    }

    pub fn name(&self) -> &str {
        &self.name
    }
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

/// For an entry under `prefix` whose key names an author (`member/<author>`,
/// `relay/<author>`): that author, but only if it's the entry's own signer.
/// Nobody can write, update or tombstone someone else's record.
fn own_key_author(entry: &Entry, prefix: &str) -> Option<String> {
    let key = std::str::from_utf8(entry.key()).ok()?;
    let claimed = key.strip_prefix(prefix)?;
    let signer = entry.author().to_string();
    (claimed == signer).then_some(signer)
}

/// Decode a member record. Accepted only if both the doc key and the
/// payload's `author_id` name the entry's signer.
fn decode_member(entry: &Entry, prefix: &str, bytes: &[u8]) -> Option<Member> {
    let author = own_key_author(entry, prefix)?;
    let member: Member = postcard::from_bytes(bytes).ok()?;
    (member.author_id == author).then_some(member)
}
