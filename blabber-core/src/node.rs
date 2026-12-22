use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};

use anyhow::{bail, Context, Result};
use iroh::{protocol::Router, Endpoint, SecretKey, Watcher, endpoint::{presets, RelayStatus}};
use iroh_blobs::store::fs::FsStore;
use iroh_blobs::{ALPN as BLOBS_ALPN, BlobsProtocol};
use iroh_docs::{protocol::Docs, AuthorId, ALPN as DOCS_ALPN};
use iroh_gossip::{Gossip, ALPN as GOSSIP_ALPN};
use tokio::sync::broadcast;
use tokio::task::JoinHandle;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::call_rooms::CallState;
use crate::channel::MeshActiveCall;
use crate::events::AppEvent;
use crate::group_space::{device_author, withdraw_join_request, GroupParams};
use crate::invite::{Invite, RelayInvite, SpaceInvite, StoredSpace};
use crate::presence::{classify_connection, MemberView, Presence};
use crate::read_state::ReadState;
use crate::message_store::MessageStoreRoot;
use crate::registry::SpaceRegistry;
use crate::room::Room;
use crate::sound_effects::{SoundEffect, SoundEffects};
use crate::space::{JoinRequestView, Space, SpaceSnapshot};
use crate::storage::NodeStorage;
use crate::Identity;

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
pub struct Snapshot {
    pub spaces: Vec<SpaceSnapshot>,
    pub call: Option<CallState>,
    pub unread: Vec<Uuid>,
    pub online: bool,
    pub broken: Vec<BrokenSpaceView>,
}

#[derive(serde::Serialize, serde::Deserialize, Debug, Clone)]
pub struct BrokenSpaceView {
    pub id: Uuid,
    pub name: String,
    pub error: String,
    pub admin: bool,
}

struct BrokenSpace {
    view: BrokenSpaceView,
    invite: SpaceInvite,
    device: Zeroizing<[u8; 32]>,
}

pub struct Node {
    identity: Identity,
    /// this identity's on-disk layout, set by `open_storage`
    storage: Option<NodeStorage>,
    pub endpoint: Option<Endpoint>,
    pub gossip: Option<Gossip>,
    pub router: Option<Router>,
    pub blobs: Option<FsStore>,
    pub docs: Option<Docs>,

    // Node can produce App Events and GUI can subscribe to these events
    pub events: broadcast::Sender<AppEvent>,
    spaces: SpaceRegistry,
    /// mesh call rooms this node is currently participating in, keyed by room id
    pub active_call_rooms: crate::channel::ActiveCallRooms,
    /// maps a call room id back to the space it belongs to, so an inbound
    /// mesh connection can be attributed to the right space
    pub room_spaces: crate::channel::RoomSpaceMap,
    /// shared audio engine: owns device selection and mixes call audio and
    /// sound effects into one output stream
    pub sound: Arc<crate::sound::SoundHandler>,
    sfx: Arc<SoundEffects>,
    current_call: StdMutex<Option<CurrentCall>>,
    broken: StdMutex<Vec<BrokenSpace>>,
    presence: Presence,
    presence_task: Option<JoinHandle<()>>,
    read: Arc<tokio::sync::Mutex<ReadState>>,
    read_task: Option<JoinHandle<()>>,
    /// protocols added by the embedding binary, mounted by `create_router`
    extra_protocols: Vec<(Vec<u8>, Box<dyn iroh::protocol::DynProtocolHandler>)>,
}

struct CurrentCall {
    space_id: Uuid,
    room_id: Uuid,
    call: MeshActiveCall,
    /// redials missing peers during a call, see spawn_mesh_reconciler
    reconciler: JoinHandle<()>,
}

impl Node {
    pub fn new(identity: Identity) -> Self {
        let (events, _) = broadcast::channel(256);
        let local = SecretKey::from_bytes(identity.secret.as_bytes()).public();
        let sound = Arc::new(crate::sound::SoundHandler::new());
        Self {
            identity,
            storage: None,
            endpoint: None,
            gossip: None,
            router: None,
            blobs: None,
            docs: None,
            events,
            spaces: SpaceRegistry::default(),
            active_call_rooms: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            room_spaces: std::sync::Arc::new(std::sync::Mutex::new(std::collections::HashMap::new())),
            sfx: Arc::new(SoundEffects::new(sound.clone())),
            sound,
            current_call: StdMutex::new(None),
            broken: StdMutex::new(Vec::new()),
            presence: Presence::new(local),
            presence_task: None,
            read: Arc::default(),
            read_task: None,
            extra_protocols: Vec::new(),
        }
    }

    pub fn presence(&self) -> &Presence {
        &self.presence
    }

    pub fn sound_effects(&self) -> &SoundEffects {
        &self.sfx
    }

    pub async fn members(&self, space_id: Uuid) -> Result<Vec<MemberView>> {
        Ok(self.space(space_id)?.members(&self.presence).await)
    }

    pub async fn snapshot(&self) -> Snapshot {
        let mut spaces = Vec::new();
        for space in self.spaces() {
            spaces.push(space.snapshot(&self.presence).await);
        }
        Snapshot {
            spaces,
            call: self.current_call(),
            unread: self.read.lock().await.unread(),
            online: self.presence.online(),
            broken: self.broken.lock().unwrap().iter().map(|broken| broken.view.clone()).collect(),
        }
    }

    pub async fn set_active_room(&self, target: Option<(Uuid, Uuid)>) {
        self.read.lock().await.set_active(target, &self.spaces, &self.events).await;
    }

    pub async fn start_read_tracking(&mut self) -> Result<()> {
        if self.read_task.is_some() {
            return Ok(());
        }
        let path = self.storage()?.read_state_path();
        *self.read.lock().await = ReadState::load(path, self.local_storage_key()).await;
        let mut rx = self.events.subscribe();
        let read = self.read.clone();
        let spaces = self.spaces.clone();
        let events = self.events.clone();
        let sfx = self.sfx.clone();
        self.read_task = Some(tokio::spawn(async move {
            loop {
                let mut touched = HashSet::new();
                let mut lagged = false;
                match rx.recv().await {
                    Ok(event) => collect_message_room(event, &mut touched),
                    Err(broadcast::error::RecvError::Lagged(_)) => lagged = true,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
                loop {
                    match rx.try_recv() {
                        Ok(event) => collect_message_room(event, &mut touched),
                        Err(broadcast::error::TryRecvError::Lagged(_)) => lagged = true,
                        Err(_) => break,
                    }
                }
                if lagged {
                    for space in spaces.list() {
                        for room in space.rooms.lock().await.iter() {
                            touched.insert((space.id(), room.id));
                        }
                    }
                }
                if !touched.is_empty() && read.lock().await.reconcile_rooms(touched, &spaces, &events).await {
                    sfx.cue(SoundEffect::MessageReceive);
                }
            }
        }));
        Ok(())
    }

    pub fn start_presence(&mut self) -> Result<()> {
        if self.presence_task.is_some() {
            return Ok(());
        }
        let endpoint = self.require_endpoint()?.clone();
        let spaces = self.spaces.clone();
        let presence = self.presence.clone();
        let events = self.events.clone();
        self.presence_task = Some(tokio::spawn(async move {
            let mut ticker = tokio::time::interval(PRESENCE_POLL_INTERVAL);
            let mut redial = tokio::time::interval_at(tokio::time::Instant::now() + REDIAL_INTERVAL, REDIAL_INTERVAL);
            // after a suspension, one redial is enough, not one per missed tick
            redial.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let mut relay = endpoint.home_relay_status();
            let mut redialing: Option<n0_future::task::AbortOnDropHandle<()>> = None;
            loop {
                tokio::select! {
                    _ = ticker.tick() => {
                        let online = relay.get().iter().any(RelayStatus::is_connected);
                        if presence.set_online(online) {
                            let _ = events.send(AppEvent::OnlineChanged { online });
                        }
                        refresh_connections(&endpoint, &spaces, &presence, &events).await;
                    }
                    _ = redial.tick() => {
                        if redialing.as_ref().is_some_and(|pass| !pass.is_finished()) {
                            continue;
                        }
                        let spaces = spaces.clone();
                        redialing = Some(n0_future::task::AbortOnDropHandle::new(tokio::spawn(async move {
                            for space in spaces.list() {
                                if spaces.find(space.id()).is_some() {
                                    space.redial_offline().await;
                                }
                            }
                        })));
                    }
                }
            }
        }));
        Ok(())
    }

    /// Points this node at its state under `data_dir`. Has to run
    /// before the blob store and docs engine are created.
    pub fn open_storage(&mut self, data_dir: impl AsRef<Path>) -> Result<()> {
        let storage = NodeStorage::new(data_dir, &self.identity.display_name)?;
        self.sfx = Arc::new(SoundEffects::load(self.sound.clone(), storage.sound_effects_path()));
        self.storage = Some(storage);
        Ok(())
    }
    
    pub fn storage(&self) -> Result<&NodeStorage> {
        self.storage.as_ref().context("storage not opened yet")
    }

    /// space by id
    pub fn space(&self, space_id: Uuid) -> Result<Space> {
        self.spaces.get(space_id)
    }

    /// Snapshot of all joined space.
    pub fn spaces(&self) -> Vec<Space> {
        self.spaces.list()
    }

    /// To add a space into the registry, every addition is added
    fn add_space(&self, space: &Space) {
        self.spaces.insert(space.clone());
        let _ = self.events.send(AppEvent::SpaceAdded {
            space_id: space.id(),
            space_name: space.name().to_string(),
            admin: space.group_admin().map(|admin| admin.to_string()),
            device: space.group_admin().and(space.author()).map(|device| device.to_string()),
        });
    }

    /// produces key used to encrypt persisted invite.txt files
    pub fn local_storage_key(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(blake3::derive_key("blabber-app invite local storage v1", self.identity.secret.as_bytes()))
    }

    /// Helpers for option typed fields, has to account for the possibility to option isnt ready yet.
    fn require_endpoint(&self) -> Result<&Endpoint> {
        self.endpoint.as_ref().context("endpoint not created yet")
    }

    fn require_gossip(&self) -> Result<&Gossip> {
        self.gossip.as_ref().context("gossip not created yet")
    }

    fn require_blobs(&self) -> Result<&FsStore> {
        self.blobs.as_ref().context("blobs not created yet")
    }

    fn require_docs(&self) -> Result<&Docs> {
        self.docs.as_ref().context("docs engine not created yet")
    }

    /// turns secret into an addressable iroh node. Store iroh node in option field.
    pub async fn create_endpoint(&mut self) -> Result<()> {
        let secret_key = SecretKey::from_bytes(self.identity.secret.as_bytes());
        let ep = Endpoint::builder(presets::N0)
            .secret_key(secret_key)
            .alpns(vec![])
            .bind()
            .await?;

        self.endpoint = Some(ep);
        Ok(())
    }

    /// initializes the blob sotre (is on disk).
    pub async fn create_blobs(&mut self) -> Result<()> {
        let blobs = FsStore::load(self.storage()?.blobs_dir()).await?;
        self.blobs = Some(blobs);
        Ok(())
    }

    /// starts pub sub iroh gossip protocol. Makes iroh-docs actually live sync.
    pub async fn create_gossip(&mut self) -> Result<()> {
        let endpoint = self.require_endpoint()?.clone();
        let gossip = Gossip::builder().spawn(endpoint);
        self.gossip = Some(gossip);
        Ok(())
    }

    pub async fn create_docs_engine(&mut self) -> Result<()> {
        let endpoint = self.require_endpoint()?.clone();
        let gossip = self.require_gossip()?.clone();
        let blobs = self.require_blobs()?.clone();

        let docs = Docs::persistent(self.storage()?.blobs_dir().to_path_buf())
            .spawn(endpoint, blobs.into(), gossip)
            .await?;

        self.docs = Some(docs);
        Ok(())
    }

    pub async fn create_router(&mut self) -> Result<()> {
        let endpoint = self.require_endpoint()?.clone();
        let gossip = self.require_gossip()?.clone();
        let blobs = self.require_blobs()?.clone();
        let docs = self.require_docs()?.clone();

        let call_room_protocol = crate::channel::CallRoomProtocol::new(
            self.active_call_rooms.clone(),
            self.room_spaces.clone(),
            self.spaces.clone(),
        );

        let mut builder = Router::builder(endpoint)
            .accept(GOSSIP_ALPN, gossip)
            .accept(BLOBS_ALPN, BlobsProtocol::new(&blobs, None))
            .accept(DOCS_ALPN, docs)
            .accept(crate::channel::CALL_ROOM_ALPN, call_room_protocol);
        for (alpn, handler) in std::mem::take(&mut self.extra_protocols) {
            builder = builder.accept(alpn, handler);
        }

        self.router = Some(builder.spawn());
        Ok(())
    }

    /// Mounts an extra protocol on this node's router, for binaries that
    /// embed the node (e.g. blabber-root's push registration). Must be called
    /// before `create_router` / `run`; the core ALPNs can't be replaced.
    pub fn add_protocol(
        &mut self,
        alpn: impl AsRef<[u8]>,
        handler: impl Into<Box<dyn iroh::protocol::DynProtocolHandler>>,
    ) -> Result<()> {
        if self.router.is_some() {
            bail!("add_protocol must be called before the router is created");
        }
        let alpn = alpn.as_ref().to_vec();
        let reserved: [&[u8]; 4] = [GOSSIP_ALPN, BLOBS_ALPN, DOCS_ALPN, crate::channel::CALL_ROOM_ALPN];
        if reserved.contains(&alpn.as_slice()) {
            bail!("ALPN {:?} is reserved by blabber-core", String::from_utf8_lossy(&alpn));
        }
        self.extra_protocols.push((alpn, handler.into()));
        Ok(())
    }

    /// Derives this identity's signing author for a specific space from the
    /// identity secret and the space id, then registers it with the docs
    /// engine so it can sign entries.
    pub async fn space_author(&self, space_id: Uuid) -> Result<AuthorId> {
        let docs = self.require_docs()?;
        // holds a full copy of the identity secret until the hash is done.
        let key_material = Zeroizing::new(
            [self.identity.secret.as_bytes().as_slice(), space_id.as_bytes()].concat(),
        );
        let seed = Zeroizing::new(blake3::derive_key("blabber space author v1", &key_material));
        let author = iroh_docs::Author::from_bytes(&seed);
        let author_id = author.id();
        docs.author_import(author).await?;
        Ok(author_id)
    }

    /// Starts every live watcher of a space (members, presence, rooms, call
    /// rooms). Each one first delivers what's already in its doc, so there's
    /// no separate catch-up step.
    async fn watch_space(&self, space: &Space) -> Result<()> {
        let key = Zeroizing::new(blake3::derive_key("blabber message store v1", self.identity.secret.as_bytes()));
        space.set_message_store(MessageStoreRoot::new(self.storage()?.rooms_dir(space.id()), key));
        space.watch(self.events.clone(), self.presence.clone()).await?;
        space.seed_group_entries(self.require_endpoint()?);
        Ok(())
    }

    /// start of the create new space flow. Generates space id and per space author.
    pub async fn create_space(&self, name: impl Into<String>) -> Result<Space> {
        let docs = self.require_docs()?;
        let blobs = self.require_blobs()?.clone();
        let endpoint_id = self.require_endpoint()?.id().to_string();

        let space_id = Uuid::new_v4();
        let author = self.space_author(space_id).await?;

        let space = Space::new(docs, blobs, space_id, author, endpoint_id, self.identity.display_name.clone(), name).await?;

        // announce the space before watching it: the watchers emit NewRoom /
        // MemberChanged right away, and the UI should already know the space then
        self.add_space(&space);
        self.watch_space(&space).await?;
        Ok(space)
    }

    /// same as create space but for loading one from an invite.
    pub async fn join_space(&self, invite: Invite) -> Result<Space> {
        if let Some(existing) = self.spaces.find(invite.space_id) {
            return Ok(existing);
        }
        if self.broken.lock().unwrap().iter().any(|broken| broken.view.id == invite.space_id) {
            bail!("space {} is listed as broken on this device; remove it first", invite.space_id);
        }
        let docs = self.require_docs()?;
        let blobs = self.require_blobs()?.clone();
        let endpoint_id = self.require_endpoint()?.id().to_string();
        let author = self.space_author(invite.space_id).await?;

        let space = Space::from_invite(docs, blobs, invite, author, endpoint_id, self.identity.display_name.clone()).await?;
        self.add_space(&space);
        self.watch_space(&space).await?;
        Ok(space)
    }

    pub async fn create_space_v2(&self, name: impl Into<String>) -> Result<Space> {
        let docs = self.require_docs()?;
        let blobs = self.require_blobs()?.clone();
        let space_id = Uuid::new_v4();
        let device = Zeroizing::new(rand::random::<[u8; 32]>());
        let space = Space::new_group(docs, blobs, space_id, name, self.group_params(space_id, device, None)?).await?;
        self.add_space(&space);
        self.watch_space(&space).await?;
        Ok(space)
    }

    pub async fn join_space_v2(&self, invite: SpaceInvite) -> Result<Space> {
        if let Some(existing) = self.spaces.find(invite.space_id) {
            if existing.is_legacy() {
                bail!("space {} is already joined here as an unencrypted space", invite.space_id);
            }
            return Ok(existing);
        }
        if self.broken.lock().unwrap().iter().any(|broken| broken.view.id == invite.space_id) {
            bail!("space {} is listed as broken on this device; rejoin or remove it there", invite.space_id);
        }
        let docs = self.require_docs()?;
        let blobs = self.require_blobs()?.clone();
        let space_id = invite.space_id;
        let storage = self.storage()?.clone();
        if tokio::fs::try_exists(storage.invite_path(space_id)).await? {
            bail!("space {space_id} is stored on this device but could not be loaded; remove it from the broken spaces before joining again");
        }
        storage.remove_space(space_id).await?;
        let device = Zeroizing::new(rand::random::<[u8; 32]>());
        let stored = StoredSpace { invite: invite.clone(), device: *device };
        storage.save_invite(space_id, stored.serialize_encrypted(&self.local_storage_key())?).await?;
        let admin = AuthorId::from(&invite.admin);
        let joined = async {
            let params = self.group_params(space_id, device.clone(), Some(admin))?;
            Space::from_space_invite(docs, blobs, &invite, params).await
        }
        .await;
        let space = match joined {
            Ok(space) => space,
            Err(e) => {
                if let Err(cleanup) = storage.remove_space(space_id).await {
                    eprintln!("failed to clean up the failed join of space {space_id}: {cleanup:#}");
                } else if let Ok(ticket) = invite.member_ticket.parse::<iroh_docs::DocTicket>()
                    && let Err(withdraw) = withdraw_join_request(docs, ticket.capability.id(), &device).await
                {
                    eprintln!("failed to withdraw the join request of space {space_id}: {withdraw:#}");
                }
                return Err(e);
            }
        };
        self.add_space(&space);
        self.watch_space(&space).await?;
        Ok(space)
    }

    pub async fn remove_broken_space(&self, space_id: Uuid) -> Result<()> {
        self.drop_broken(space_id).await?;
        let _ = self.events.send(AppEvent::SpaceRemoved { space_id });
        Ok(())
    }

    pub async fn rejoin_broken_space(&self, space_id: Uuid) -> Result<Space> {
        if self.broken.lock().unwrap().iter().any(|broken| broken.view.id == space_id && broken.view.admin) {
            bail!("this device was the admin of space {space_id}; a new device can't be admitted without it");
        }
        let broken = self.drop_broken(space_id).await?;
        match self.join_space_v2(broken.invite.clone()).await {
            Ok(space) => Ok(space),
            Err(e) => {
                if self.spaces.find(space_id).is_none() {
                    self.broken.lock().unwrap().push(broken);
                }
                Err(e)
            }
        }
    }

    async fn drop_broken(&self, space_id: Uuid) -> Result<BrokenSpace> {
        let docs = self.require_docs()?;
        let storage = self.storage()?;
        if self.spaces.find(space_id).is_some() {
            bail!("space {space_id} is loaded on this device, it is not broken");
        }
        let broken = {
            let mut list = self.broken.lock().unwrap();
            let index = list.iter().position(|broken| broken.view.id == space_id).with_context(|| format!("no broken space {space_id}"))?;
            list.remove(index)
        };
        self.read.lock().await.remove_space(space_id).await;
        if let Err(e) = storage.remove_space(space_id).await {
            self.broken.lock().unwrap().push(broken);
            return Err(e);
        }
        if !broken.view.admin
            && let Ok(ticket) = broken.invite.member_ticket.parse::<iroh_docs::DocTicket>()
            && let Err(e) = withdraw_join_request(docs, ticket.capability.id(), &broken.device).await
        {
            eprintln!("failed to withdraw the join request of space {space_id}: {e:#}");
        }
        Ok(broken)
    }

    pub async fn join_requests(&self, space_id: Uuid) -> Result<Vec<JoinRequestView>> {
        self.space(space_id)?.join_requests().await
    }

    pub async fn admit(&self, space_id: Uuid, device: AuthorId, identity: iroh::EndpointId) -> Result<()> {
        self.space(space_id)?.admit(device, identity).await
    }

    pub async fn make_admin(&self, space_id: Uuid, device: AuthorId, wait: bool) -> Result<()> {
        self.space(space_id)?.make_admin(device, wait).await
    }

    pub async fn remove_device(&self, space_id: Uuid, device: AuthorId) -> Result<()> {
        self.space(space_id)?.remove_device(device).await
    }

    pub async fn remove_member(&self, space_id: Uuid, identity: iroh::EndpointId) -> Result<usize> {
        self.space(space_id)?.remove_member(identity).await
    }

    pub async fn approve_relay(&self, space_id: Uuid, endpoint: iroh::EndpointId, name: String) -> Result<()> {
        self.space(space_id)?.approve_relay(endpoint, name).await
    }

    pub async fn remove_relay(&self, space_id: Uuid, endpoint: iroh::EndpointId) -> Result<()> {
        self.space(space_id)?.remove_relay(endpoint).await
    }

    fn group_params(&self, space_id: Uuid, device: Zeroizing<[u8; 32]>, admin: Option<AuthorId>) -> Result<GroupParams> {
        let admin = admin.filter(|admin| *admin != device_author(&device));
        Ok(GroupParams {
            endpoint: self.require_endpoint()?.clone(),
            device,
            admin,
            dir: self.storage()?.space_dir(space_id).join("fs"),
            storage_key: self.local_storage_key(),
            display_name: self.identity.display_name.clone(),
            invite_path: self.storage()?.invite_path(space_id),
        })
    }

    /// Join a space as a blind relay: no decryption key, but it does
    /// publish its own cleartext presence in the members doc so it shows
    /// up - clearly marked as a relay, never as a human - in the member list.
    pub async fn join_space_relay(&self, invite: RelayInvite) -> Result<Space> {
        if let Some(existing) = self.spaces.find(invite.space_id) {
            return Ok(existing);
        }
        if self.broken.lock().unwrap().iter().any(|broken| broken.view.id == invite.space_id) {
            bail!("space {} is listed as broken on this device; remove it first", invite.space_id);
        }
        let docs = self.require_docs()?;
        let blobs = self.require_blobs()?.clone();
        let endpoint_id = self.require_endpoint()?.id().to_string();
        let author = self.space_author(invite.space_id).await?;

        let space = Space::from_relay_invite(docs, blobs, invite, author, endpoint_id, self.identity.display_name.clone()).await?;
        self.add_space(&space);
        self.watch_space(&space).await?;
        Ok(space)
    }

    /// Leave a space. remove identity from the space member
    /// list, stop syncing it, drop the local
    /// document replicas, and delete the invite/meta directory so
    /// `load_spaces` won't load it on next launch.
    pub async fn leave_space(&self, space_id: Uuid) -> Result<()> {
        if self.space(space_id)?.must_hand_over().await {
            bail!("this device is or just was the space's admin: hand over to another member and wait until that device confirms");
        }
        if self.current_call().is_some_and(|call| call.space_id == space_id) {
            self.leave_call().await;
        }

        let space = self
            .spaces
            .remove(space_id)
            .with_context(|| format!("space {space_id} not found"))?;
        self.read.lock().await.remove_space(space_id).await;
        space.stop_watching().await;
        let _ = self.events.send(AppEvent::SpaceRemoved { space_id });

        space.leave(space.writable_author()?).await?;

        self.storage()?.remove_space(space_id).await
    }

    pub async fn persist_space(&self, space: &Space) -> Result<()> {
        let encrypted = space.encrypted_invite(&self.local_storage_key()).await?;
        self.storage()?.save_invite(space.id(), encrypted).await
    }

    /// Rebuilds every stored space on startup and starts its watchers.
    /// Call once: `from_invite` rewrites our member record, and a second
    /// call would start a second set of watchers.
    pub async fn load_spaces(&self) -> Result<Vec<Space>> {
        let docs = self.require_docs()?;
        let blobs = self.require_blobs()?;
        let endpoint_id = self.require_endpoint()?.id().to_string();
        let display_name = self.identity.display_name.clone();
        let storage_key = self.local_storage_key();

        let mut spaces = Vec::new();
        let mut registered;

        // decode each stored invite as a member invite first, then as a relay invite
        for stored in self.storage()?.load_invites().await? {
            let space_id = stored.space_id;
            let encrypted = stored.encrypted;
            registered = false;

            let space = if let Ok(invite) = Invite::deserialize_invite_encrypted(&encrypted, &storage_key) {
                let author = match self.space_author(invite.space_id).await {
                    Ok(author) => author,
                    Err(e) => {
                        eprintln!("skipping space {space_id}: failed to derive author: {e:#}");
                        continue;
                    }
                };
                Space::from_invite(docs, blobs.clone(), invite, author, endpoint_id.clone(), display_name.clone()).await?
            } else if let Ok(stored) = StoredSpace::deserialize_encrypted(&encrypted, &storage_key) {
                let device = Zeroizing::new(stored.device);
                let admin = AuthorId::from(&stored.invite.admin);
                let params = self.group_params(stored.invite.space_id, device.clone(), Some(admin))?;
                let loaded = match Space::from_space_invite(docs, blobs.clone(), &stored.invite, params).await {
                    Ok(space) => {
                        self.add_space(&space);
                        match self.watch_space(&space).await {
                            Ok(()) => Ok(space),
                            Err(e) => {
                                self.spaces.remove(space_id);
                                self.read.lock().await.remove_space(space_id).await;
                                space.stop_watching().await;
                                let _ = self.events.send(AppEvent::SpaceRemoved { space_id });
                                Err(e)
                            }
                        }
                    }
                    Err(e) => Err(e),
                };
                match loaded {
                    Ok(space) => {
                        registered = true;
                        space
                    }
                    Err(e) => {
                        eprintln!("space {space_id} could not be loaded: {e:#}");
                        let view = BrokenSpaceView {
                            id: space_id,
                            name: stored.invite.space_name.clone(),
                            error: format!("{e:#}"),
                            admin: device_author(&device) == admin,
                        };
                        self.broken.lock().unwrap().push(BrokenSpace { view, invite: stored.invite.clone(), device });
                        continue;
                    }
                }
            } else {
                match RelayInvite::deserialize_invite_encrypted(&encrypted, &storage_key) {
                    Ok(invite) => {
                        let author = match self.space_author(invite.space_id).await {
                            Ok(author) => author,
                            Err(e) => {
                                eprintln!("skipping relay space {space_id}: failed to derive author: {e:#}");
                                continue;
                            }
                        };
                        Space::from_relay_invite(docs, blobs.clone(), invite, author, endpoint_id.clone(), display_name.clone()).await?
                    }
                    Err(e) => {
                        eprintln!("skipping unreadable space {space_id}: {e}");
                        continue;
                    }
                }
            };

            if !registered {
                self.add_space(&space);
                self.watch_space(&space)
                    .await
                    .with_context(|| format!("failed to watch space {space_id}"))?;
            }

            // Nobody is in a call right after loading, so any membership still
            // marked active is a leftover from a killed session. Clear it, or
            // peers keep showing a ghost participant and every joiner dials it.
            if let Some(author) = space.author() {
                for room in space.call_rooms.lock().await.clone() {
                    if let Err(e) = room.clear_stale_membership(author, blobs).await {
                        eprintln!("failed to clear stale call presence in room {}: {e:#}", room.id);
                    }
                }
            }

            spaces.push(space);
        }

        Ok(spaces)
    }

    pub async fn shutdown(self) -> Result<()> {
        for task in [&self.presence_task, &self.read_task].into_iter().flatten() {
            task.abort();
        }
        self.end_call().await;
        for space in self.spaces.list() {
            space.stop_watching().await;
        }
        if let Some(router) = self.router {
            router
                .shutdown()
                .await
                .context("failed to shut down router")?;
        }

        Ok(())
    }

    /// Boots every subsystem in order: endpoint, gossip, blob store, docs engine, router.
    pub async fn run(&mut self, data_dir: impl AsRef<Path>) -> Result<()> {
        self.open_storage(data_dir)?;
        self.create_endpoint().await?;
        // tests need a connected endpoint before proceeding; production doesn't wait
        #[cfg(test)]
        {
            self.wait_online().await?;
        }
        self.create_gossip().await?;
        self.create_blobs().await?;
        self.create_docs_engine().await?;
        self.create_router().await?;
        self.start_presence()?;
        self.start_read_tracking().await?;
        Ok(())
    }

    
    /// test function to keep the node online
    pub async fn wait_online(&self) -> Result<()> {
        use tokio::time::{timeout, Duration};

        let endpoint = self.require_endpoint()?;

        timeout(Duration::from_secs(5), endpoint.online())
            .await
            .context("timed out waiting for endpoint to come online")?;

        Ok(())
    }

    /// Reconnects after the network may have changed under us: app back in
    /// the foreground, a background refresh, a network switch. Tells the
    /// endpoint to re-check its network, then dials every known peer again on
    /// every doc of every space.
    pub async fn resync(&self) {
        if let Some(endpoint) = self.endpoint.as_ref() {
            endpoint.network_change().await;
        }
        for space in self.spaces.list() {
            space.resync().await;
        }
    }

    pub fn subscribe_events(&self) -> broadcast::Receiver<AppEvent> {
        self.events.subscribe()
    }

    /// Dial every known peer in a call room and start the local mesh audio pipeline.
    pub async fn join_mesh(
        &self,
        room_id: Uuid,
        my_id: String,
        peers: Vec<(String, iroh::EndpointAddr)>,
    ) -> Result<(crate::channel::MeshActiveCall, crate::channel::MeshVoiceChannel)> {
        let endpoint = self.require_endpoint()?.clone();
        let handle = tokio::runtime::Handle::current();
        let mesh_channel = crate::channel::MeshVoiceChannel::new(
            handle.clone(),
            room_id,
            self.room_spaces.clone(),
            self.events.clone(),
            self.sfx.clone(),
        );
        self.active_call_rooms
            .lock()
            .unwrap()
            .insert(room_id, mesh_channel.clone());
        // Dial every peer at once, each with a timeout: dialing one after the
        // other let a single unreachable peer (e.g. a ghost left by a killed
        // app) stall the whole join, and with it the node lock.
        let mut dials = tokio::task::JoinSet::new();
        for (peer_id_str, peer_addr) in peers {
            if peer_id_str == my_id {
                continue;
            }
            let endpoint = endpoint.clone();
            dials.spawn(async move {
                let result = crate::channel::dial_call_peer(&endpoint, room_id, peer_addr).await;
                (peer_id_str, result)
            });
        }
        while let Some(joined) = dials.join_next().await {
            let Ok((peer_id_str, result)) = joined else { continue };
            match result {
                Ok(connection) => {
                    mesh_channel.add_peer(peer_id_str, connection);
                }
                Err(e) => eprintln!("failed to connect to {peer_id_str} for call room {room_id}: {e:#}"),
            }
        }
        let channel_for_inspection = mesh_channel.clone();
        let call = crate::channel::MeshActiveCall::start(mesh_channel, self.sound.clone());
        Ok((call, channel_for_inspection))
    }

    /// Join a call room: dial its current participants over the mesh, then
    /// publish our own join so future joiners can discover and dial us.
    pub async fn join_call_room(
        &self,
        space_id: Uuid,
        room: &crate::call_rooms::CallRoom,
    ) -> Result<(crate::channel::MeshActiveCall, crate::channel::MeshVoiceChannel)> {
        let endpoint = self.require_endpoint()?.clone();
        let my_id = endpoint.id().to_string();
        let space = self.space(space_id)?;
        let author = space.writable_author()?;
        let blobs = self.require_blobs()?.clone();

        // let CallRoomProtocol::accept find our space when someone else dials into us later
        self.room_spaces.lock().unwrap().insert(room.id, space_id);

        let members = space.call_peers().await?;
        let known_participants: Vec<String> = room
            .list_active_members(blobs)
            .await?
            .into_iter()
            .filter(|id| id != &my_id && members.contains(id))
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();

        let mut peers = Vec::new();
        for peer_id_str in known_participants {
            if let Ok(peer_id) = peer_id_str.parse::<iroh::EndpointId>() {
                peers.push((peer_id_str, peer_id.into()));
            }
        }

        let result = self.join_mesh(room.id, my_id.clone(), peers).await?;

        // publish our own join, so peers who join after us can discover and dial us
        room.set_membership(author, my_id.clone(), true).await?;

        let _ = self.events.send(crate::events::AppEvent::NewCallParticipant {
            space_id,
            room_id: room.id,
            endpoint_id: my_id,
        });

        Ok(result)
    }

    /// Leave a call room: stop accepting mesh dials for it, hang up the local
    /// call, and publish our departure so other members' rosters update.
    pub async fn leave_call_room(&self, room_id: Uuid, call: crate::channel::MeshActiveCall) -> Result<()> {
        self.active_call_rooms.lock().unwrap().remove(&room_id);
        let space_id = self.room_spaces.lock().unwrap().remove(&room_id);
        call.hang_up();
        self.sound.set_muted(false);

        let Some(space_id) = space_id else {
            return Ok(());
        };
        let my_id = self.require_endpoint()?.id().to_string();
        let _ = self.events.send(crate::events::AppEvent::CallParticipantLeft {
            space_id,
            room_id,
            endpoint_id: my_id.clone(),
        });

        // the space may already be gone (left meanwhile)
        let Some(space) = self.spaces.find(space_id) else {
            return Ok(());
        };
        if let (Ok(room), Some(author)) = (space.call_room(room_id).await, space.author()) {
            room.set_membership(author, my_id, false).await?;
        }
        Ok(())
    }

    pub fn current_call(&self) -> Option<CallState> {
        self.current_call.lock().unwrap().as_ref().map(|current| CallState {
            space_id: current.space_id,
            room_id: current.room_id,
            muted: self.sound.is_muted(),
        })
    }

    pub async fn join_call(&self, space_id: Uuid, room_id: Uuid) -> Result<CallState> {
        if let Some(call) = self.current_call().filter(|call| call.room_id == room_id) {
            return Ok(call);
        }

        let space = self.space(space_id)?;
        let room = space.call_room(room_id).await?;
        let endpoint = self.require_endpoint()?.clone();
        let blobs = self.require_blobs()?.clone();
        self.end_call().await;

        let (call, channel) = self.join_call_room(space_id, &room).await?;
        let reconciler = crate::channel::spawn_mesh_reconciler(endpoint, blobs, space, room, channel);
        *self.current_call.lock().unwrap() = Some(CurrentCall { space_id, room_id, call, reconciler });
        self.emit_call_state();
        self.sfx.cue(SoundEffect::CallJoin);
        Ok(CallState { space_id, room_id, muted: self.sound.is_muted() })
    }

    pub async fn leave_call(&self) {
        if self.end_call().await {
            self.sfx.cue(SoundEffect::CallLeave);
        }
    }

    async fn end_call(&self) -> bool {
        let Some(current) = self.current_call.lock().unwrap().take() else {
            return false;
        };
        current.reconciler.abort();
        if let Err(e) = self.leave_call_room(current.room_id, current.call).await {
            eprintln!("failed to publish call departure for room {}: {e:#}", current.room_id);
        }
        self.emit_call_state();
        true
    }

    pub fn set_muted(&self, muted: bool) -> Option<CallState> {
        self.sound.set_muted(muted);
        let call = self.current_call();
        if call.is_some() {
            self.emit_call_state();
            self.sfx.cue(if muted { SoundEffect::Mute } else { SoundEffect::Unmute });
        }
        call
    }

    pub async fn send_message(&self, space_id: Uuid, room_id: Uuid, content: &str) -> Result<()> {
        let content = content.trim();
        if content.is_empty() {
            bail!("Message cannot be empty");
        }
        let (room, author) = self.writable_room(space_id, room_id).await?;
        room.send_message(author, content).await?;
        self.sfx.cue(SoundEffect::MessageSend);
        Ok(())
    }

    pub async fn send_image(
        &self,
        space_id: Uuid,
        room_id: Uuid,
        filename: String,
        mime: String,
        data: Vec<u8>,
    ) -> Result<()> {
        let (room, author) = self.writable_room(space_id, room_id).await?;
        room.send_image(author, filename, mime, data).await?;
        self.sfx.cue(SoundEffect::MessageSend);
        Ok(())
    }

    pub async fn send_file(
        &self,
        space_id: Uuid,
        room_id: Uuid,
        filename: String,
        mime: String,
        data: Vec<u8>,
    ) -> Result<()> {
        let (room, author) = self.writable_room(space_id, room_id).await?;
        room.send_file(author, filename, mime, data).await?;
        self.sfx.cue(SoundEffect::MessageSend);
        Ok(())
    }

    async fn writable_room(&self, space_id: Uuid, room_id: Uuid) -> Result<(Room, AuthorId)> {
        let space = self.space(space_id)?;
        let author = space.writable_author()?;
        Ok((space.room(room_id).await?, author))
    }

    fn emit_call_state(&self) {
        let _ = self.events.send(AppEvent::CallStateChanged { call: self.current_call() });
    }
}

const PRESENCE_POLL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(5);
/// How often known peers without a live link are dialled again.
const REDIAL_INTERVAL: std::time::Duration = std::time::Duration::from_secs(60);

fn collect_message_room(event: AppEvent, touched: &mut HashSet<(Uuid, Uuid)>) {
    if let AppEvent::NewMessage { space_id, room_id, .. } = event {
        touched.insert((space_id, room_id));
    }
}

async fn refresh_connections(
    endpoint: &Endpoint,
    spaces: &SpaceRegistry,
    presence: &Presence,
    events: &broadcast::Sender<AppEvent>,
) {
    let list = spaces.list();
    let endpoints: std::collections::HashSet<_> = list.iter().flat_map(|s| s.online_endpoints()).collect();
    for id in endpoints {
        let kind = classify_connection(endpoint, id).await;
        if !presence.connections.set(id, kind) {
            continue;
        }
        for space in &list {
            let Some(member) = space.member_by_endpoint(id, presence).await else { continue };
            if spaces.find(space.id()).is_some() {
                let _ = events.send(AppEvent::MemberChanged { space_id: space.id(), member });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    use tempfile::tempdir;

    #[tokio::test]
    async fn watch_members_emits_member_changed_event_for_new_entry() -> Result<()> {
        let identity = crate::identity::Identity::new("Alice");
        let mut node = Node::new(identity);
        let dir = tempdir().context("failed to create tempdir")?;
        node.run(dir.path().to_path_buf()).await?;

        let mut events = node.subscribe_events();

        let space = node.create_space("Test Space").await?;

        let docs = node.docs.as_ref().context("docs not created")?;
        let bob_author = docs.author_create().await?;
        let bob = crate::space::Member {
            author_id: bob_author.to_string(),
            endpoint_id: "bob-endpoint".to_string(),
            display_name: "Bob".to_string(),
            joined_at: 0,
            is_relay: false,
        };
        space.put_member(bob_author, &bob).await?;

        let found = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match events.recv().await {
                    Ok(AppEvent::MemberChanged { member, .. }) if member.member.display_name == "Bob" => {
                        return true;
                    }
                    Ok(_) => continue,
                    Err(_) => return false,
                }
            }
        })
        .await
        .unwrap_or(false);

        assert!(found, "expected a MemberChanged event with display_name \"Bob\"");
        Ok(())
    }

    #[tokio::test]
    async fn create_call_room_emits_new_call_room_for_creator() -> Result<()> {
        let identity = crate::identity::Identity::new("Alice");
        let mut node = Node::new(identity);
        let dir = tempdir().context("failed to create tempdir")?;
        node.run(dir.path().to_path_buf()).await?;

        let mut events = node.subscribe_events();
        let space = node.create_space("Test Space").await?;
        let author = space.author().context("author not created")?;
        let room = space.create_call_room(&node, author, "voice").await?;

        let found = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match events.recv().await {
                    Ok(AppEvent::NewCallRoom { room_id, room_name, .. }) if room_id == room.id => {
                        return room_name == "voice";
                    }
                    Ok(_) => continue,
                    Err(_) => return false,
                }
            }
        })
        .await
        .unwrap_or(false);

        assert!(found, "expected a NewCallRoom event for the creator");
        Ok(())
    }

    #[tokio::test]
    async fn leaving_space_tombstones_member_and_emits_member_left_event() -> Result<()> {
        let identity = crate::identity::Identity::new("Alice");
        let mut node = Node::new(identity);
        let dir = tempdir().context("failed to create tempdir")?;
        node.run(dir.path().to_path_buf()).await?;

        let mut events = node.subscribe_events();
        let space = node.create_space("Test Space").await?;
        let author = space.author().context("author not created")?;

        space.leave(author).await?;

        let found = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match events.recv().await {
                    Ok(AppEvent::MemberLeft { author_id, .. }) if author_id == author.to_string() => {
                        return true;
                    }
                    Ok(_) => continue,
                    Err(_) => return false,
                }
            }
        })
        .await
        .unwrap_or(false);

        assert!(found, "expected a MemberLeft event for the departing author");

        let members = space.member_cache.lock().await;
        assert!(members.iter().all(|m| m.author_id != author.to_string()));

        Ok(())
    }

    #[tokio::test]
    async fn node_leave_space_removes_it_from_spaces_list() -> Result<()> {
        let identity = crate::identity::Identity::new("Alice");
        let mut node = Node::new(identity);
        let dir = tempdir().context("failed to create tempdir")?;
        node.run(dir.path().to_path_buf()).await?;

        let space = node.create_space("Test Space").await?;
        let space_id = space.id();

        node.leave_space(space_id).await?;

        assert!(node.spaces().iter().all(|s| s.id() != space_id));
        assert!(node.space(space_id).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn joining_a_known_space_is_idempotent_and_space_events_track_the_registry() -> Result<()> {
        let identity = crate::identity::Identity::new("Alice");
        let mut node = Node::new(identity);
        let dir = tempdir().context("failed to create tempdir")?;
        node.run(dir.path().to_path_buf()).await?;

        let mut events = node.subscribe_events();
        let space = node.create_space("Test Space").await?;
        let space_id = space.id();

        // joining the same space again hands back the registered one, no duplicate
        let again = node.join_space(space.create_invite().await?).await?;
        assert_eq!(again.id(), space_id);
        assert_eq!(node.spaces().len(), 1);

        node.leave_space(space_id).await?;

        let mut added = 0;
        let mut removed = 0;
        while let Ok(event) = events.try_recv() {
            match event {
                AppEvent::SpaceAdded { space_id: id, ref space_name, .. } if id == space_id => {
                    assert_eq!(space_name, "Test Space");
                    added += 1;
                }
                AppEvent::SpaceRemoved { space_id: id } if id == space_id => removed += 1,
                _ => {}
            }
        }
        assert_eq!(added, 1, "create announces the space once; the idempotent join does not");
        assert_eq!(removed, 1);
        Ok(())
    }
}
