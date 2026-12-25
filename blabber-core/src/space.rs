use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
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

use crate::archive::ArchiveSpec;
use crate::call_rooms::CallRoom;
use crate::events::{ArchiveStatus, ArchiveView};
use crate::fs_group::FsEvent;
use crate::group_space::{CallRoomGrant, Grants, GroupParams, GroupSpace, Incoming, Unlocked, JOIN_PREFIX, RoomGrant};
use crate::read_state::{ReadChange, ReadSignal};
use crate::invite::{Invite, RelayInvite, SpaceInvite, StoredSpace};
use crate::message_store::MessageStoreRoot;
use crate::presence::{MemberView, Presence};
use crate::room::{Message, MessageView, Room};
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
const GROUP_SWEEP_INTERVAL: std::time::Duration = std::time::Duration::from_secs(30);
const CATCH_UP_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(10);
const NO_GROUP: &str = "archive rooms need an encrypted space";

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

#[derive(Serialize, Debug, Clone, PartialEq, Eq)]
pub struct UnlockRequestView {
    pub request: Uuid,
    pub room_id: Uuid,
    pub device: String,
    pub display_name: String,
    pub received_at: u64,
}

#[derive(Serialize, Debug, Clone)]
pub struct JoinRequestView {
    pub device: String,
    pub display_name: String,
    pub endpoint_id: String,
    pub known_identity: bool,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct SpaceSnapshot {
    pub id: Uuid,
    pub name: String,
    pub rooms: Vec<RoomInfo>,
    pub call_rooms: Vec<RoomInfo>,
    pub members: Vec<MemberView>,
    pub participants: HashMap<Uuid, Vec<String>>,
    pub admin: Option<String>,
    pub device: Option<String>,
    pub archives: HashMap<Uuid, ArchiveView>,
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
    message_store: Arc<OnceLock<MessageStoreRoot>>,
    read_signal: Arc<OnceLock<tokio::sync::mpsc::UnboundedSender<ReadSignal>>>,
    group: Option<Arc<GroupSpace>>,
    archive_views: Arc<StdMutex<HashMap<Uuid, ArchiveView>>>,
    archive_updates: Arc<Mutex<()>>,
    applying: Arc<Mutex<()>>,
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
            message_store: Default::default(),
            read_signal: Default::default(),
            group: None,
            archive_views: Default::default(),
            archive_updates: Default::default(),
            applying: Default::default(),
        }
    }

    pub(crate) async fn new_group(docs: &Docs, blobs: FsStore, id: Uuid, name: impl Into<String>, params: GroupParams) -> Result<Self> {
        let info = docs.create().await?;
        let members = docs.create().await?;
        let group = GroupSpace::open(docs, &members, &blobs, id, params).await?;
        if let Err(e) = group.ensure_join_request(&members, &blobs).await {
            group.close().await;
            return Err(e);
        }
        let mut space = Self::assemble(docs, blobs, id, name.into(), info, members, None, Some(group.device()));
        space.group = Some(Arc::new(group));
        Ok(space)
    }

    pub(crate) async fn from_space_invite(
        docs: &Docs,
        blobs: FsStore,
        invite: &SpaceInvite,
        params: GroupParams,
    ) -> Result<Self> {
        let info = docs.import(invite.info_ticket.parse::<DocTicket>()?).await?;
        let ticket = invite.member_ticket.parse::<DocTicket>()?;
        let members = docs.import_namespace(ticket.capability).await?;
        let group = GroupSpace::open(docs, &members, &blobs, invite.space_id, params).await?;
        let started = async {
            group.ensure_join_request(&members, &blobs).await?;
            members.start_sync(ticket.nodes).await
        }
        .await;
        if let Err(e) = started {
            group.close().await;
            return Err(e);
        }
        let mut space = Self::assemble(
            docs,
            blobs,
            invite.space_id,
            invite.space_name.clone(),
            info,
            members,
            None,
            Some(group.device()),
        );
        space.group = Some(Arc::new(group));
        Ok(space)
    }

    fn is_relay(&self) -> bool {
        self.sealed.is_none() && self.group.is_none()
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
        let prefix = if self.sealed.is_some() {
            MEMBER_PREFIX
        } else if self.group.is_some() {
            JOIN_PREFIX
        } else {
            RELAY_PREFIX
        };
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

    pub(crate) async fn call_peers(&self) -> Result<HashSet<String>> {
        Ok(self
            .list_members()
            .await?
            .into_iter()
            .filter(|member| !member.is_relay)
            .map(|member| member.endpoint_id)
            .collect())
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
        if let Some(group) = &self.group {
            members.extend(group.members(&self.members, &self.blobs).await?);
            return Ok(members);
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
            admin: self.group_admin().map(|admin| admin.to_string()),
            device: self.group.as_ref().map(|group| group.device().to_string()),
            archives: self.archive_views.lock().unwrap().clone(),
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

    async fn refresh_members(&self, group: &GroupSpace, events: &broadcast::Sender<AppEvent>, presence: &Presence) {
        let members = match group.members(&self.members, &self.blobs).await {
            Ok(members) => members,
            Err(e) => {
                eprintln!("[{}] failed to read the members: {e:#}", self.name);
                return;
            }
        };
        let online = self.online.lock().unwrap().clone();
        let mut peers: Vec<(bool, EndpointId)> =
            members.iter().filter_map(|member| self.peer(member).map(|peer| (member.is_relay, peer.id))).collect();
        peers.sort_by_key(|(relay, peer)| (*relay, !online.contains(peer)));
        group.set_peers(peers.into_iter().map(|(_, peer)| peer).collect()).await;
        let cached: Vec<Member> = self.member_cache.lock().await.clone();
        for old in &cached {
            if !members.iter().any(|m| m.author_id == old.author_id) {
                self.member_left(old.author_id.clone(), events).await;
            }
        }
        for member in members {
            let known = cached.iter().any(|old| {
                old.author_id == member.author_id
                    && old.endpoint_id == member.endpoint_id
                    && old.display_name == member.display_name
            });
            if !known {
                self.member_joined(member, events, presence).await;
            }
        }
    }

    // ------------------------------------------------------------------ rooms

    pub async fn create_room(&self, node: &Node, author: AuthorId, name: impl Into<String>) -> Result<Room> {
        if let Some(group) = &self.group {
            return self.create_group_room(group, node, author, name.into(), None).await?.context("the room was not created");
        }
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
        if let Some(group) = &self.group {
            return self.create_group_call_room(group, node, author, name.into()).await;
        }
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

    pub async fn create_archive_room(
        &self,
        node: &Node,
        author: AuthorId,
        name: impl Into<String>,
        k: u8,
        shareholders: Vec<AuthorId>,
    ) -> Result<Option<RoomInfo>> {
        let group = self.group.as_ref().context(NO_GROUP)?;
        group.require_admin("creates rooms")?;
        let spec = ArchiveSpec::new(k, shareholders.iter().map(|device| *device.as_bytes()).collect())?;
        let members = group.members(&self.members, &self.blobs).await?;
        for device in &shareholders {
            let id = device.to_string();
            match members.iter().find(|member| member.author_id == id) {
                Some(member) if !member.is_relay => {}
                Some(_) => anyhow::bail!("{id} is a root node, not a shareholder device"),
                None => anyhow::bail!("{id} is not a current member of the space"),
            }
        }
        let room = self.create_group_room(group, node, author, name.into(), Some(spec)).await?;
        Ok(room.as_ref().map(RoomInfo::from))
    }

    async fn create_group_room(
        &self,
        group: &GroupSpace,
        node: &Node,
        author: AuthorId,
        name: String,
        archive: Option<ArchiveSpec>,
    ) -> Result<Option<Room>> {
        group.require_admin("creates rooms")?;
        let listed = archive.as_ref().is_none_or(|spec| spec.lists(group.device().as_bytes()));
        let key = Arc::new(Zeroizing::new(rand::rng().random::<[u8; 32]>()));
        let room = Room::new(&self.docs, self.blobs.clone(), name.clone(), Some(key.clone()))
            .await?
            .with_group(self.group.clone())
            .with_archive(archive.is_some());

        let messages_ticket = room.messages.share(ShareMode::Write, AddrInfoOptions::RelayAndAddresses).await?;
        let media_ticket = room.media.share(ShareMode::Write, AddrInfoOptions::RelayAndAddresses).await?;
        let relay_record = RoomRelayRecord {
            id: room.id,
            messages_ticket: room.messages.share(ShareMode::Read, AddrInfoOptions::RelayAndAddresses).await?.to_string(),
            media_ticket: room.media.share(ShareMode::Read, AddrInfoOptions::RelayAndAddresses).await?.to_string(),
        };

        let relay_key = format!("{ROOM_RELAY_PREFIX}{}", room.id);
        self.info
            .set_bytes(author, relay_key.into_bytes(), postcard::to_allocvec(&relay_record)?)
            .await?;
        if listed {
            self.rooms.lock().await.push(room.clone());
            if let Err(e) = self.watch_room(&room, &node.events).await {
                self.rooms.lock().await.retain(|known| known.id != room.id);
                return Err(e);
            }
        }
        let is_archive = archive.is_some();
        let granted = group
            .grant(|grants| {
                grants.rooms.push(RoomGrant {
                    id: room.id,
                    name,
                    messages_ticket: messages_ticket.to_string(),
                    media_ticket: media_ticket.to_string(),
                    key: **key,
                    archive,
                    removed: false,
                })
            })
            .await;
        if let Err(e) = granted {
            self.rooms.lock().await.retain(|known| known.id != room.id);
            return Err(e);
        }
        if is_archive {
            let _ = node.events.send(AppEvent::ArchiveRoomsChanged { space_id: self.id });
        }
        if !listed {
            return Ok(None);
        }
        if is_archive {
            self.announce_archive(group, room.id, &node.events).await;
        }
        let _ = node.events.send(AppEvent::NewRoom {
            space_id: self.id,
            room_id: room.id,
            room_name: room.name.clone(),
        });
        if is_archive {
            group.start_archives().await;
        }
        Ok(Some(room))
    }

    async fn create_group_call_room(&self, group: &GroupSpace, node: &Node, author: AuthorId, name: String) -> Result<CallRoom> {
        group.require_admin("creates call rooms")?;
        let key = Arc::new(Zeroizing::new(rand::rng().random::<[u8; 32]>()));
        let room = CallRoom::new(&self.docs, name.clone(), Some(key.clone())).await?;

        let ticket = room.call_log.share(ShareMode::Write, AddrInfoOptions::RelayAndAddresses).await?;
        let relay_record = CallRoomRelayRecord {
            id: room.id,
            ticket: room.call_log.share(ShareMode::Read, AddrInfoOptions::RelayAndAddresses).await?.to_string(),
        };

        let relay_key = format!("{CALLROOM_RELAY_PREFIX}{}", room.id);
        self.info
            .set_bytes(author, relay_key.into_bytes(), postcard::to_allocvec(&relay_record)?)
            .await?;
        self.call_rooms.lock().await.push(room.clone());
        let granted = group
            .grant(|grants| {
                grants.call_rooms.push(CallRoomGrant {
                    id: room.id,
                    name,
                    ticket: ticket.to_string(),
                    key: **key,
                })
            })
            .await;
        if let Err(e) = granted {
            self.call_rooms.lock().await.retain(|known| known.id != room.id);
            return Err(e);
        }

        self.watch_call_room(&room, &node.events).await?;
        let _ = node.events.send(AppEvent::NewCallRoom {
            space_id: self.id,
            room_id: room.id,
            room_name: room.name.clone(),
        });
        Ok(room)
    }

    async fn add_saved_grants(&self, group: &GroupSpace, events: &broadcast::Sender<AppEvent>) {
        let _applying = self.applying.lock().await;
        self.apply_grants(&group.grants().await, events).await;
    }

    async fn apply_grants(&self, grants: &Grants, events: &broadcast::Sender<AppEvent>) {
        let device = self.author.map(|author| *author.as_bytes()).unwrap_or_default();
        for room in &grants.rooms {
            if room.archive.as_ref().is_some_and(|spec| !spec.lists(&device)) {
                continue;
            }
            if room.removed && room.archive.is_some() {
                if let Some(group) = &self.group {
                    self.remove_archive(group, room.id, events).await;
                }
                continue;
            }
            let key = Some(Arc::new(Zeroizing::new(room.key)));
            let archive = room.archive.is_some();
            if let Err(e) = self
                .add_room(room.id, room.name.clone(), &room.messages_ticket, &room.media_ticket, key, archive, events)
                .await
            {
                eprintln!("[{}] failed to add room {}: {e:#}", self.name, room.id);
            }
        }
        for room in &grants.call_rooms {
            let key = Some(Arc::new(Zeroizing::new(room.key)));
            if let Err(e) = self.add_call_room(room.id, room.name.clone(), &room.ticket, key, events).await {
                eprintln!("[{}] failed to add call room {}: {e:#}", self.name, room.id);
            }
        }
        if let Some(group) = &self.group {
            group.start_archives().await;
        }
    }

    async fn remove_archive(&self, group: &GroupSpace, room_id: Uuid, events: &broadcast::Sender<AppEvent>) {
        let took = {
            let _updating = self.archive_updates.lock().await;
            let taken = {
                let mut rooms = self.rooms.lock().await;
                rooms.iter().position(|room| room.id == room_id).map(|at| rooms.remove(at))
            };
            if let Some(room) = &taken {
                room.remove_archive().await;
                self.archive_views.lock().unwrap().remove(&room_id);
                let _ = events.send(AppEvent::RoomRemoved { space_id: self.id, room_id });
            }
            taken.is_some()
        };
        if group.remove_archive_state(room_id).await {
            let _ = events.send(AppEvent::UnlockRequestsChanged { space_id: self.id });
        }
        if let Some(root) = self.message_store.get()
            && let Err(e) = crate::archive_store::remove_room_files(root, room_id).await
        {
            eprintln!("[{}] failed to delete the history of removed room {room_id}, retried later: {e:#}", self.name);
        }
        if took {
            self.signal_read(room_id, ReadChange::Removed);
        }
    }

    pub(crate) async fn remove_archive_room(&self, room_id: Uuid, events: &broadcast::Sender<AppEvent>) -> Result<()> {
        let group = self.group.as_ref().context(NO_GROUP)?;
        let _applying = self.applying.lock().await;
        group.remove_archive_room(room_id).await?;
        let _ = events.send(AppEvent::ArchiveRoomsChanged { space_id: self.id });
        self.remove_archive(group, room_id, events).await;
        Ok(())
    }

    pub(crate) async fn archive_rooms(&self) -> Vec<RoomInfo> {
        let Some(group) = &self.group else { return Vec::new() };
        group.archive_rooms().await.into_iter().map(|(id, name)| RoomInfo { id, name }).collect()
    }

    async fn archive_view_of(&self, group: &GroupSpace, room_id: Uuid) -> Option<ArchiveView> {
        let mut archive = group.archive_view(room_id).await?;
        if archive.status == ArchiveStatus::Unlocked
            && let Ok(room) = self.room(room_id).await
        {
            if let Some(root) = self.message_store.get() {
                room.open_archive_log(root).await;
            }
            if room.archive_locked() {
                archive.status = match group.unlock_progress(room_id).await {
                    Some((approvals, needed)) => ArchiveStatus::Unlocking { approvals, needed },
                    None => ArchiveStatus::Locked,
                };
            }
        }
        Some(archive)
    }

    fn signal_read(&self, room_id: Uuid, change: ReadChange) {
        if let Some(signal) = self.read_signal.get() {
            let _ = signal.send(ReadSignal { space_id: self.id, room_id, change });
        }
    }

    fn spawn_combine(&self, room: Room, pending: crate::archive::Pending, events: broadcast::Sender<AppEvent>) {
        let Some(group) = self.group.clone() else { return };
        let space = self.clone();
        self.keep(tokio::spawn(async move {
            match group.combine_unlock(room.id, pending).await {
                Some(unlocked) => space.finish_unlock(&group, &room, unlocked, &events).await,
                None => space.refresh_archives(&group, &events).await,
            }
        }));
    }

    async fn finish_unlock(&self, group: &GroupSpace, room: &Room, unlocked: Unlocked, events: &broadcast::Sender<AppEvent>) {
        let request = unlocked.request;
        match room.fill_unlock(unlocked.keys, unlocked.generation).await {
            Ok(true) => self.signal_read(room.id, ReadChange::Restarted),
            Ok(false) => eprintln!("[{}] an unlock of room {} finished after a lock or restart and was dropped", self.name, room.id),
            Err(e) => eprintln!("[{}] failed to reopen the history of room {}: {e:#}", self.name, room.id),
        }
        self.refresh_archives(group, events).await;
        group.close_unlock(room.id, Some(request)).await;
        if !room.archive_locked() {
            group.close_unlock(room.id, None).await;
        }
        self.refresh_archives(group, events).await;
    }

    pub(crate) async fn request_unlock(&self, room_id: Uuid, events: &broadcast::Sender<AppEvent>) -> Result<ArchiveStatus> {
        let group = self.group.as_ref().context(NO_GROUP)?;
        let room = self.room(room_id).await?;
        if !room.is_archive() {
            anyhow::bail!("room {room_id} is not an archive room");
        }
        if let Some((headers, generation)) = room.unlock_headers().await
            && let Some(pending) = group.start_unlock(room_id, headers, generation).await?
        {
            self.spawn_combine(room.clone(), pending, events.clone());
        }
        self.refresh_archives(group, events).await;
        Ok(self.archive_views.lock().unwrap().get(&room_id).map(|view| view.status.clone()).unwrap_or(ArchiveStatus::SettingUp))
    }

    pub(crate) async fn cancel_unlock(&self, room_id: Uuid) {
        if let Some(group) = &self.group {
            group.close_unlock(room_id, None).await;
        }
    }

    pub(crate) async fn unlock_requests(&self) -> Vec<UnlockRequestView> {
        let Some(group) = &self.group else { return Vec::new() };
        let rooms: Vec<Uuid> = self.archive_views.lock().unwrap().keys().copied().collect();
        let members = self.member_cache.lock().await.clone();
        let mut views = Vec::new();
        for room_id in rooms {
            for (request, device, received_at) in group.unlock_requests(room_id).await {
                let device = AuthorId::from(&device).to_string();
                let display_name = members.iter().find(|member| member.author_id == device).map(|member| member.display_name.clone()).unwrap_or_default();
                views.push(UnlockRequestView { request, room_id, device, display_name, received_at });
            }
        }
        views
    }

    pub(crate) async fn share_unlock(&self, requests: Vec<Uuid>, events: &broadcast::Sender<AppEvent>) -> Vec<Uuid> {
        let Some(group) = &self.group else { return Vec::new() };
        let rooms: Vec<Uuid> = self.archive_views.lock().unwrap().keys().copied().collect();
        let mut answered = Vec::new();
        for room_id in rooms {
            answered.extend(group.share_unlock(room_id, requests.clone()).await);
        }
        if !answered.is_empty() {
            let _ = events.send(AppEvent::UnlockRequestsChanged { space_id: self.id });
        }
        answered
    }

    pub(crate) async fn archive_status_changed(&self, events: &broadcast::Sender<AppEvent>) {
        if let Some(group) = &self.group {
            self.refresh_archives(group, events).await;
        }
    }

    async fn announce_archive(&self, group: &GroupSpace, room_id: Uuid, events: &broadcast::Sender<AppEvent>) {
        let _updating = self.archive_updates.lock().await;
        let Some(archive) = self.archive_view_of(group, room_id).await else { return };
        self.archive_views.lock().unwrap().insert(room_id, archive.clone());
        let _ = events.send(AppEvent::ArchiveChanged { space_id: self.id, room_id, archive });
    }

    async fn refresh_archives(&self, group: &GroupSpace, events: &broadcast::Sender<AppEvent>) {
        let _updating = self.archive_updates.lock().await;
        let rooms: Vec<Uuid> = self.archive_views.lock().unwrap().keys().copied().collect();
        for room_id in rooms {
            let Some(archive) = self.archive_view_of(group, room_id).await else { continue };
            let changed = self.archive_views.lock().unwrap().insert(room_id, archive.clone()).as_ref() != Some(&archive);
            if changed {
                let _ = events.send(AppEvent::ArchiveChanged { space_id: self.id, room_id, archive });
            }
        }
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
    #[allow(clippy::too_many_arguments)]
    async fn add_room(
        &self,
        id: Uuid,
        name: String,
        messages_ticket: &str,
        media_ticket: &str,
        key: Option<Arc<Zeroizing<[u8; 32]>>>,
        archive: bool,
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
            key,
        )
        .await?
        .with_group(self.group.clone())
        .with_archive(archive);

        self.rooms.lock().await.push(room.clone());
        self.watch_room(&room, events).await?;
        let peers = self.member_cache.lock().await.iter().filter_map(|m| self.peer(m)).collect();
        self.sync_with(vec![room.messages.clone(), room.media.clone()], peers).await;

        if !self.is_relay() {
            if let Some(group) = self.group.as_ref().filter(|_| archive) {
                self.announce_archive(group, room.id, events).await;
            }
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
        key: Option<Arc<Zeroizing<[u8; 32]>>>,
        events: &broadcast::Sender<AppEvent>,
    ) -> Result<()> {
        if self.is_known_call_room(id).await {
            return Ok(());
        }

        let room = CallRoom::from_ticket(&self.docs, id, name, ticket.parse::<DocTicket>()?, key).await?;

        self.call_rooms.lock().await.push(room.clone());
        self.watch_call_room(&room, events).await?;
        let peers = self.member_cache.lock().await.iter().filter_map(|m| self.peer(m)).collect();
        self.sync_with(vec![room.call_log.clone()], peers).await;

        if !self.is_relay() {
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
        let store = self.message_store.get().cloned();
        if let Some(handle) = room.watch(events.clone(), label, self.id, store).await? {
            self.keep(handle);
        }
        Ok(())
    }

    async fn watch_call_room(&self, room: &CallRoom, events: &broadcast::Sender<AppEvent>) -> Result<()> {
        let label = format!("{}/call/{}", self.name, room.name);
        self.keep(room.watch(events.clone(), self.blobs.clone(), label, self.id).await?);
        Ok(())
    }

    pub(crate) fn set_read_signal(&self, signal: tokio::sync::mpsc::UnboundedSender<ReadSignal>) {
        let _ = self.read_signal.set(signal);
    }

    pub(crate) fn set_message_store(&self, root: MessageStoreRoot) {
        let _ = self.message_store.set(root);
    }

    pub(crate) fn seed_group_entries(&self, endpoint: &iroh::Endpoint) {
        if self.is_relay() {
            self.keep(tokio::spawn(crate::fs_group::seed(self.members.clone(), self.blobs.clone(), endpoint.clone())));
        }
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
        if let Some(group) = &self.group {
            group.close().await;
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

        match (&self.sealed, &self.group) {
            (Some(sealed), _) => {
                self.keep(self.watch_relay_members(events.clone(), presence.clone()).await?);
                self.keep(self.watch_members(sealed, events.clone(), presence).await?);
                self.keep(self.watch_rooms(sealed, events.clone()).await?);
                self.keep(self.watch_call_rooms(sealed, events).await?);
            }
            (None, Some(group)) => {
                self.add_saved_grants(group, &events).await;
                let (signal, signals) = tokio::sync::mpsc::unbounded_channel();
                self.keep(self.watch_joins(signal).await?);
                if let Some(handle) = self.watch_group(group.clone(), signals, events, presence) {
                    self.keep(handle);
                }
            }
            (None, None) => {
                self.keep(self.watch_relay_members(events.clone(), presence).await?);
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

    async fn watch_joins(&self, signal: tokio::sync::mpsc::UnboundedSender<()>) -> Result<JoinHandle<()>> {
        let label = format!("{}/joins", self.name);
        sealed_doc::watch_available_with(self.members.clone(), self.blobs.clone(), label, JOIN_PREFIX, Scan::OwnKeys, move |_entry| {
            let _ = signal.send(());
            async {}
        })
        .await
    }

    fn watch_group(
        &self,
        group: Arc<GroupSpace>,
        mut signals: tokio::sync::mpsc::UnboundedReceiver<()>,
        events: broadcast::Sender<AppEvent>,
        presence: Presence,
    ) -> Option<JoinHandle<()>> {
        let mut deliveries = group.take_deliveries()?;
        let space = self.clone();
        Some(tokio::spawn(async move {
            let mut tick = tokio::time::interval(GROUP_SWEEP_INTERVAL);
            let mut signalling = true;
            loop {
                tokio::select! {
                    delivery = deliveries.recv() => {
                        let Some(delivery) = delivery else { return };
                        space.on_delivery(&group, &delivery.event, &events).await;
                        if let Err(e) = group.ack(delivery.tag).await {
                            eprintln!("[{}] failed to acknowledge group event {}: {e:#}", space.name, delivery.tag);
                        }
                    }
                    signal = signals.recv(), if signalling => {
                        if signal.is_none() {
                            signalling = false;
                            continue;
                        }
                        while signals.try_recv().is_ok() {}
                        if group.is_admin() {
                            let _ = events.send(AppEvent::JoinRequestsChanged { space_id: space.id });
                        }
                    }
                    _ = group.changed.notified() => {
                        let _ = events.send(AppEvent::JoinRequestsChanged { space_id: space.id });
                        if !space.archive_views.lock().unwrap().is_empty() {
                            let _ = events.send(AppEvent::UnlockRequestsChanged { space_id: space.id });
                        }
                    }
                    _ = tick.tick() => {
                        group.take_over_info(&space.docs).await;
                        if group.invite_stale() {
                            group.rewrite_stored_invite(space.encrypted_invite(group.invite_key()).await);
                        }
                        space.add_saved_grants(&group, &events).await;
                        group.rotate_if_due().await;
                        if group.expire_unlocks().await {
                            let _ = events.send(AppEvent::UnlockRequestsChanged { space_id: space.id });
                        }
                    }
                }
                group.sweep_departed(&space.members).await;
                space.refresh_members(&group, &events, &presence).await;
                space.refresh_archives(&group, &events).await;
            }
        }))
    }

    async fn on_delivery(&self, group: &GroupSpace, event: &FsEvent, events: &broadcast::Sender<AppEvent>) {
        match event {
            FsEvent::Message { id, sender, plaintext, by_admin } => {
                group.confirm(*sender, *by_admin);
                match group.read(*by_admin, id, plaintext) {
                    None => {}
                    Some(Incoming::Chat(room_id, message)) => match self.room(room_id).await {
                        Ok(room) if room.is_archive() => eprintln!("[{}] dropping plain message {} for archive room {room_id}", self.name, message.id),
                        Ok(room) => {
                            room.deliver(message, events, self.id).await;
                        }
                        Err(e) => eprintln!("[{}] dropping message {}: {e:#}", self.name, message.id),
                    },
                    Some(Incoming::Grants(grants)) => {
                        let _applying = self.applying.lock().await;
                        let new = loop {
                            match group.merge(&grants).await {
                                Ok(new) => break new,
                                Err(e) => {
                                    eprintln!("[{}] failed to store room grants, retrying: {e:#}", self.name);
                                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                                }
                            }
                        };
                        self.apply_grants(&new, events).await;
                    }
                    Some(Incoming::Archive { room, id: message_id, body }) => {
                        let target = self.room(room).await.ok();
                        let received = {
                            let _applying = self.applying.lock().await;
                            group.archive_receive(room, *sender, body, target.is_some()).await
                        };
                        let Some(received) = received else { return };
                        if received.listed {
                            let _ = events.send(AppEvent::UnlockRequestsChanged { space_id: self.id });
                        }
                        let Some(archive) = target else { return };
                        if let Some(pending) = received.combine {
                            self.spawn_combine(archive.clone(), pending, events.clone());
                        }
                        let Some((content, sent_at)) = received.opened else { return };
                        let message = MessageView { id: message_id, message: Message { author: AuthorId::from(&sender.0).to_string(), content, sent_at } };
                        if archive.deliver(message, events, self.id).await {
                            self.signal_read(room, ReadChange::Delivered);
                        }
                    }
                }
            }
            FsEvent::AdminChanged { admin } => {
                let admin = AuthorId::from(admin.0);
                group.admin_changed(&self.docs, admin).await;
                group.rewrite_stored_invite(self.encrypted_invite(group.invite_key()).await);
                let _ = events.send(AppEvent::SpaceAdded {
                    space_id: self.id,
                    space_name: self.name.clone(),
                    admin: Some(admin.to_string()),
                    device: Some(group.device().to_string()),
                });
                let _ = events.send(AppEvent::ArchiveRoomsChanged { space_id: self.id });
                group.changed.notify_one();
            }
            FsEvent::MembersChanged { .. } => {
                if !self.archive_views.lock().unwrap().is_empty() {
                    let _ = events.send(AppEvent::UnlockRequestsChanged { space_id: self.id });
                }
            }
            FsEvent::RemovedOurselves => {}
            FsEvent::Dropped { id, reason } => eprintln!("[{}] group message {id} dropped: {reason}", self.name),
            FsEvent::BundleRefused { member, reason } => eprintln!("[{}] key bundle of {member:?} refused: {reason}", self.name),
        }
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
        let (reconnected, mut peers) = tokio::sync::mpsc::unbounded_channel::<EndpointId>();
        let catch_up = self.clone();
        self.keep(tokio::spawn(async move {
            let mut caught_up: HashMap<EndpointId, tokio::time::Instant> = HashMap::new();
            let mut waiting: HashSet<EndpointId> = HashSet::new();
            loop {
                let next = waiting.iter().filter_map(|peer| caught_up.get(peer)).min().map(|at| *at + CATCH_UP_COOLDOWN);
                tokio::select! {
                    peer = peers.recv() => match peer {
                        Some(peer) => {
                            waiting.insert(peer);
                        }
                        None => return,
                    },
                    _ = tokio::time::sleep_until(next.unwrap_or_else(tokio::time::Instant::now)), if next.is_some() => {}
                }
                while let Ok(peer) = peers.try_recv() {
                    waiting.insert(peer);
                }
                let now = tokio::time::Instant::now();
                caught_up.retain(|_, at| now.duration_since(*at) < CATCH_UP_COOLDOWN);
                let mut batch: HashSet<EndpointId> = waiting.iter().filter(|peer| !caught_up.contains_key(*peer)).copied().collect();
                waiting.retain(|peer| caught_up.contains_key(peer));
                if catch_up.group.is_some() {
                    let members: HashSet<String> =
                        catch_up.member_cache.lock().await.iter().map(|m| m.endpoint_id.clone()).collect();
                    batch.retain(|peer| members.contains(&peer.to_string()));
                }
                if batch.is_empty() {
                    continue;
                }
                let docs = catch_up.all_docs().await;
                for peer in batch {
                    caught_up.insert(peer, now);
                    catch_up.sync_with(docs.clone(), vec![EndpointAddr::new(peer)]).await;
                }
            }
        }));
        let space = self.clone();
        let label = format!("{}/presence", self.name);
        sealed_doc::watch_doc(self.members.clone(), label, move |event| {
            let space = space.clone();
            let events = events.clone();
            let presence = presence.clone();
            let reconnected = reconnected.clone();
            async move {
                let (peer, online) = match event {
                    LiveEvent::NeighborUp(peer) => (peer, true),
                    LiveEvent::NeighborDown(peer) => (peer, false),
                    _ => return,
                };
                space.set_online(peer, online, &events, &presence).await;
                if online {
                    let _ = reconnected.send(peer);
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
                        .add_room(id, record.name, &record.messages_ticket, &record.media_ticket, space.key.clone(), false, &events)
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
                    if let Err(e) = space.add_call_room(id, record.name, &record.ticket, space.key.clone(), &events).await {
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
                    .add_room(id, id.to_string(), &record.messages_ticket, &record.media_ticket, None, false, &events)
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
                if let Err(e) = space.add_call_room(id, id.to_string(), &record.ticket, None, &events).await {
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
        if let Some(group) = &self.group {
            let stored = StoredSpace { invite: SpaceInvite::from_space(self).await?, device: *group.device_secret() };
            return stored.serialize_encrypted(storage_key);
        }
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

    pub fn is_legacy(&self) -> bool {
        self.group.is_none()
    }

    pub fn group_admin(&self) -> Option<AuthorId> {
        self.group.as_ref().map(|group| group.admin())
    }

    pub async fn create_space_invite(&self) -> Result<SpaceInvite> {
        SpaceInvite::from_space(self).await
    }

    pub(crate) async fn join_requests(&self) -> Result<Vec<JoinRequestView>> {
        self.group()?.requests(&self.members, &self.blobs).await
    }

    pub(crate) async fn must_hand_over(&self) -> bool {
        match &self.group {
            Some(group) => group.must_hand_over().await,
            None => false,
        }
    }

    pub(crate) async fn make_admin(&self, device: AuthorId, wait: bool) -> Result<()> {
        self.group()?.make_admin(&self.info, device, wait).await
    }

    pub(crate) async fn admit(&self, device: AuthorId, identity: EndpointId) -> Result<()> {
        self.group()?.admit(&self.members, &self.blobs, device, identity).await
    }

    pub(crate) async fn remove_device(&self, device: AuthorId) -> Result<()> {
        self.group()?.remove(device).await
    }

    pub(crate) async fn remove_member(&self, identity: EndpointId) -> Result<usize> {
        self.group()?.remove_identity(identity).await
    }

    pub(crate) async fn approve_relay(&self, endpoint: EndpointId, name: String) -> Result<()> {
        self.group()?.approve_relay(endpoint, name).await
    }

    pub(crate) async fn remove_relay(&self, endpoint: EndpointId) -> Result<()> {
        self.group()?.remove_relay(endpoint).await
    }

    fn group(&self) -> Result<&GroupSpace> {
        self.group.as_deref().context("this space has no group (legacy space or relay)")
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
    if prefix == RELAY_PREFIX && !member.is_relay {
        return None;
    }
    (member.author_id == author).then_some(member)
}

#[cfg(test)]
#[path = "unit_tests/space.rs"]
mod tests;
