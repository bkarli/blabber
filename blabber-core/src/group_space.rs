use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex as StdMutex;
use std::sync::atomic::{AtomicBool, Ordering};

use anyhow::{bail, Context, Result};
use iroh::{Endpoint, EndpointId, PublicKey, Signature};
use iroh_blobs::store::fs::FsStore;
use iroh_docs::api::Doc;
use iroh_docs::api::protocol::{AddrInfoOptions, ShareMode};
use iroh_docs::protocol::Docs;
use iroh_docs::store::{DownloadPolicy, FilterKind, Query};
use iroh_docs::{Author, AuthorId, DocTicket, Entry};
use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, Mutex, Notify, RwLock};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::archive::{self, ArchiveSpec, ArchiveStore, Pending};
use crate::threshold::{Blind, Header};
use crate::crypto;
use crate::events::ArchiveView;
use crate::fs_group::{Delivery, FsSetup, FsTransport, MemberId, MessageId};
use crate::room::{Message, MessageContent, MessageView};
use crate::sealed_doc::{self, Scan};
use crate::space::{JoinRequestView, Member};
use crate::storage::atomic_write;

pub(crate) const JOIN_PREFIX: &str = "join/";
const JOIN_LABEL: &[u8] = b"blabber join request v1";
const MAX_JOIN_BYTES: u64 = 1024;
const MAX_NAME_BYTES: usize = 255;
const STATE_KEY_CONTEXT: &str = "blabber fs group state key v1";
const GRANTS_KEY_CONTEXT: &str = "blabber space grants key v1";
const GRANTS_AAD: &[u8] = b"blabber space grants v1";
const CHAT_ID_CONTEXT: &str = "blabber room message id v1";
const ROTATION_INTERVAL_SECS: u64 = 60 * 60 * 24;
const HANDOVER_WAIT: std::time::Duration = std::time::Duration::from_secs(60);
const SEAL_WAIT: std::time::Duration = std::time::Duration::from_secs(10);

#[derive(Serialize, Deserialize)]
struct JoinRecord {
    display_name: String,
    identity: [u8; 32],
    signature: Vec<u8>,
}

struct JoinRequest {
    device: AuthorId,
    display_name: String,
    identity: EndpointId,
    joined_at: u64,
}

fn join_message(space_id: Uuid, device: AuthorId, identity: &[u8; 32], display_name: &str) -> Vec<u8> {
    [JOIN_LABEL, space_id.as_bytes().as_slice(), device.as_bytes().as_slice(), identity.as_slice(), display_name.as_bytes()].concat()
}

fn decode_join(space_id: Uuid, entry: &Entry, bytes: &[u8]) -> Option<JoinRequest> {
    let key = std::str::from_utf8(entry.key()).ok()?;
    let device = key.strip_prefix(JOIN_PREFIX)?;
    if device != entry.author().to_string() {
        return None;
    }
    let record: JoinRecord = postcard::from_bytes(bytes).ok()?;
    if record.display_name.len() > MAX_NAME_BYTES {
        return None;
    }
    let signature: [u8; 64] = record.signature.as_slice().try_into().ok()?;
    let identity = PublicKey::from_bytes(&record.identity).ok()?;
    let message = join_message(space_id, entry.author(), &record.identity, &record.display_name);
    identity.verify(&message, &Signature::from_bytes(&signature)).ok()?;
    Some(JoinRequest {
        device: entry.author(),
        display_name: record.display_name,
        identity,
        joined_at: entry.timestamp() / 1_000_000,
    })
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct RoomGrant {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) messages_ticket: String,
    pub(crate) media_ticket: String,
    pub(crate) key: [u8; 32],
    pub(crate) archive: Option<ArchiveSpec>,
    pub(crate) removed: bool,
}

impl Drop for RoomGrant {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct CallRoomGrant {
    pub(crate) id: Uuid,
    pub(crate) name: String,
    pub(crate) ticket: String,
    pub(crate) key: [u8; 32],
}

impl Drop for CallRoomGrant {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
pub(crate) struct DeviceGrant {
    pub(crate) device: [u8; 32],
    pub(crate) identity: [u8; 32],
}

#[derive(Serialize, Deserialize, Clone)]
pub(crate) struct RelayGrant {
    pub(crate) endpoint: [u8; 32],
    pub(crate) name: String,
    pub(crate) removed: bool,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub(crate) struct Grants {
    pub(crate) rooms: Vec<RoomGrant>,
    pub(crate) call_rooms: Vec<CallRoomGrant>,
    pub(crate) devices: Vec<DeviceGrant>,
    pub(crate) relays: Vec<RelayGrant>,
    pub(crate) info: Option<String>,
}

impl Grants {
    fn remove_archive(&mut self, room: Uuid) -> Result<()> {
        let grant = self.rooms.iter_mut().find(|grant| grant.id == room).with_context(|| format!("no room {room} in this space"))?;
        if grant.archive.is_none() {
            bail!("room {room} is not an archive room");
        }
        if grant.removed {
            bail!("archive room {room} was already removed");
        }
        grant.removed = true;
        Ok(())
    }

    fn archive_rooms(&self) -> Vec<(Uuid, String)> {
        self.rooms.iter().filter(|grant| grant.archive.is_some() && !grant.removed).map(|grant| (grant.id, grant.name.clone())).collect()
    }

    fn removed_rooms(&self) -> HashSet<Uuid> {
        self.rooms.iter().filter(|grant| grant.removed).map(|grant| grant.id).collect()
    }

    fn merged(&self, incoming: &Grants) -> Option<(Grants, Grants)> {
        let mut new = Grants::default();
        let mut removed_rooms = Vec::new();
        for room in &incoming.rooms {
            match self.rooms.iter().find(|known| known.id == room.id) {
                None => new.rooms.push(room.clone()),
                Some(known) if room.removed && !known.removed => removed_rooms.push(room.id),
                Some(_) => {}
            }
        }
        for room in &incoming.call_rooms {
            if !self.call_rooms.iter().any(|known| known.id == room.id) {
                new.call_rooms.push(room.clone());
            }
        }
        for grant in &incoming.devices {
            let known = self.devices.iter().chain(new.devices.iter()).any(|known| known.device == grant.device);
            if !known {
                new.devices.push(grant.clone());
            }
        }
        let mut removed = Vec::new();
        for relay in &incoming.relays {
            match self.relays.iter().chain(new.relays.iter()).find(|known| known.endpoint == relay.endpoint) {
                None => new.relays.push(relay.clone()),
                Some(known) if relay.removed && !known.removed => removed.push(relay.endpoint),
                Some(_) => {}
            }
        }
        let info = if self.info.is_none() { incoming.info.clone() } else { None };
        if new.rooms.is_empty()
            && removed_rooms.is_empty()
            && new.call_rooms.is_empty()
            && new.devices.is_empty()
            && new.relays.is_empty()
            && removed.is_empty()
            && info.is_none()
        {
            return None;
        }
        let mut next = self.clone();
        if info.is_some() {
            next.info = info;
        }
        next.rooms.extend(new.rooms.iter().cloned());
        next.call_rooms.extend(new.call_rooms.iter().cloned());
        next.devices.extend(new.devices.iter().cloned());
        next.relays.extend(new.relays.iter().cloned());
        for room in next.rooms.iter_mut().filter(|room| removed_rooms.contains(&room.id)) {
            room.removed = true;
            new.rooms.push(room.clone());
        }
        for relay in next.relays.iter_mut().filter(|relay| removed.contains(&relay.endpoint)) {
            relay.removed = true;
        }
        Some((next, new))
    }

    fn identity_of(&self, device: AuthorId) -> Option<[u8; 32]> {
        self.devices.iter().find(|grant| grant.device == *device.as_bytes()).map(|grant| grant.identity)
    }
}

#[derive(Serialize, Deserialize, Default)]
struct GrantsFile {
    grants: Grants,
    owed: bool,
}

#[derive(Serialize, Deserialize, Clone, Copy)]
struct Rotation {
    at: u64,
    owed: bool,
}

#[derive(Serialize, Deserialize)]
enum SpaceMessage {
    Grants(Grants),
    Chat { room: Uuid, content: MessageContent, sent_at: u64 },
    Archive { room: Uuid, body: Vec<u8> },
}

pub(crate) struct Unlocked {
    pub(crate) keys: Vec<(Uuid, Zeroizing<[u8; 32]>)>,
    pub(crate) generation: u64,
    pub(crate) request: Uuid,
}

pub(crate) struct Received {
    pub(crate) opened: Option<(MessageContent, u64)>,
    pub(crate) listed: bool,
    pub(crate) combine: Option<Pending>,
}

pub(crate) enum Incoming {
    Grants(Grants),
    Chat(Uuid, MessageView),
    Archive { room: Uuid, id: Uuid, body: Vec<u8> },
}

pub(crate) struct GroupParams {
    pub(crate) endpoint: Endpoint,
    pub(crate) device: Zeroizing<[u8; 32]>,
    pub(crate) admin: Option<AuthorId>,
    pub(crate) dir: PathBuf,
    pub(crate) storage_key: Zeroizing<[u8; 32]>,
    pub(crate) display_name: String,
    pub(crate) invite_path: PathBuf,
}

pub(crate) struct GroupSpace {
    space_id: Uuid,
    device: AuthorId,
    device_secret: Zeroizing<[u8; 32]>,
    admin: StdMutex<AuthorId>,
    endpoint: Endpoint,
    display_name: String,
    transport: RwLock<Option<FsTransport>>,
    deliveries: StdMutex<Option<mpsc::UnboundedReceiver<Delivery>>>,
    grants: Mutex<GrantsFile>,
    grants_path: PathBuf,
    invite_path: PathBuf,
    invite_key: Zeroizing<[u8; 32]>,
    invite_stale: AtomicBool,
    grants_key: Zeroizing<[u8; 32]>,
    rotation: Mutex<Rotation>,
    rotation_path: PathBuf,
    pub(crate) changed: Notify,
    confirmed: Notify,
    info_imported: AtomicBool,
    archives: ArchiveStore,
}

fn derive_key(context: &str, storage_key: &[u8; 32], space_id: Uuid) -> Zeroizing<[u8; 32]> {
    let material = Zeroizing::new([storage_key.as_slice(), space_id.as_bytes().as_slice()].concat());
    Zeroizing::new(blake3::derive_key(context, &material))
}

fn member(author: AuthorId) -> MemberId {
    MemberId(*author.as_bytes())
}

pub(crate) fn device_author(secret: &[u8; 32]) -> AuthorId {
    Author::from_bytes(secret).id()
}

pub(crate) async fn withdraw_join_request(docs: &Docs, members: iroh_docs::NamespaceId, device: &[u8; 32]) -> Result<()> {
    let doc = docs.open(members).await?.context("members doc not imported")?;
    let device = device_author(device);
    doc.del(device, format!("{JOIN_PREFIX}{device}")).await?;
    Ok(())
}

impl GroupSpace {
    pub(crate) async fn open(docs: &Docs, doc: &Doc, blobs: &FsStore, space_id: Uuid, params: GroupParams) -> Result<Self> {
        let author = Author::from_bytes(&params.device);
        let device = author.id();
        docs.author_import(author).await?;
        let admin = params.admin.unwrap_or(device);
        doc.set_download_policy(DownloadPolicy::NothingExcept(vec![FilterKind::Prefix(
            JOIN_PREFIX.as_bytes().to_vec().into(),
        )]))
        .await?;
        tokio::fs::create_dir_all(&params.dir)
            .await
            .with_context(|| format!("creating {}", params.dir.display()))?;
        let grants_key = derive_key(GRANTS_KEY_CONTEXT, &params.storage_key, space_id);
        let grants_path = params.dir.join("grants.bin");
        let grants = load_grants(&grants_path, &grants_key, space_id).await?;
        let archives = ArchiveStore::open(params.dir.join("archive.bin"), derive_key(archive::STATE_KEY_CONTEXT, &params.storage_key, space_id), space_id).await?;
        let rotation_path = params.dir.join("rotation.bin");
        let (events, deliveries) = mpsc::unbounded_channel();
        let transport = FsTransport::open(
            FsSetup {
                doc: doc.clone(),
                blobs: blobs.clone(),
                endpoint: params.endpoint.clone(),
                author: device,
                admin,
                path: params.dir.join("group.bin"),
                key: derive_key(STATE_KEY_CONTEXT, &params.storage_key, space_id),
            },
            events,
        )
        .await?;
        if admin == device
            && let Err(e) = transport.create().await
        {
            transport.close().await;
            return Err(e);
        }
        let current = transport.admin().await;
        let rotation = if current == device {
            match load_rotation(&rotation_path).await {
                Ok(rotation) => rotation,
                Err(e) => {
                    transport.close().await;
                    return Err(e);
                }
            }
        } else {
            Some(Rotation { at: 0, owed: false })
        };
        let group = Self {
            space_id,
            device,
            device_secret: params.device,
            admin: StdMutex::new(current),
            endpoint: params.endpoint,
            display_name: params.display_name,
            transport: RwLock::new(Some(transport)),
            deliveries: StdMutex::new(Some(deliveries)),
            grants: Mutex::new(grants),
            grants_path,
            grants_key,
            rotation: Mutex::new(rotation.unwrap_or(Rotation { at: now_secs(), owed: false })),
            rotation_path,
            changed: Notify::new(),
            confirmed: Notify::new(),
            info_imported: AtomicBool::new(false),
            invite_path: params.invite_path.clone(),
            invite_key: params.storage_key.clone(),
            invite_stale: AtomicBool::new(true),
            archives,
        };
        if rotation.is_none() {
            let first = *group.rotation.lock().await;
            if let Err(e) = group.save_rotation(first).await {
                group.close().await;
                return Err(e);
            }
        }
        if group.is_admin() {
            let mut file = group.grants.lock().await;
            if file.grants.identity_of(device).is_none() {
                let mut candidate = GrantsFile { grants: file.grants.clone(), owed: true };
                candidate.grants.devices.push(DeviceGrant { device: *device.as_bytes(), identity: *group.endpoint.id().as_bytes() });
                if let Err(e) = group.save(&candidate).await {
                    drop(file);
                    group.close().await;
                    return Err(e);
                }
                *file = candidate;
            }
            if file.owed
                && let Err(e) = group.publish(&mut file).await
            {
                eprintln!("[group {space_id}] failed to resend the room grants: {e:#}");
            }
        }
        Ok(group)
    }

    pub(crate) fn device(&self) -> AuthorId {
        self.device
    }

    pub(crate) fn device_secret(&self) -> Zeroizing<[u8; 32]> {
        self.device_secret.clone()
    }

    pub(crate) fn admin(&self) -> AuthorId {
        *self.admin.lock().unwrap()
    }

    pub(crate) fn is_admin(&self) -> bool {
        self.device == self.admin()
    }

    pub(crate) async fn make_admin(&self, info: &Doc, device: AuthorId, wait: bool) -> Result<()> {
        self.require_admin("hands over the admin role")?;
        if device == self.device {
            bail!("this device is already the admin");
        }
        if self.grants.lock().await.grants.identity_of(device).is_none() {
            bail!("that device was never admitted");
        }
        {
            let guard = self.transport.read().await;
            guard.as_ref().context("group closed")?.check_handover(device).await?;
        }
        let ticket = info.share(ShareMode::Write, AddrInfoOptions::RelayAndAddresses).await?.to_string();
        self.grant(|grants| grants.info = Some(ticket)).await?;
        if self.grants.lock().await.owed {
            bail!("the grants for the new admin could not be sent yet; try again");
        }
        let confirmed = self.confirmed.notified();
        tokio::pin!(confirmed);
        confirmed.as_mut().enable();
        {
            let guard = self.transport.read().await;
            guard.as_ref().context("group closed")?.handover(device).await?;
        }
        *self.admin.lock().unwrap() = device;
        self.changed.notify_one();
        if wait && tokio::time::timeout(HANDOVER_WAIT, confirmed).await.is_err() {
            bail!("the new admin has not confirmed yet; its device has to be online");
        }
        Ok(())
    }

    pub(crate) async fn admin_changed(&self, docs: &Docs, admin: AuthorId) {
        let current = match self.transport.read().await.as_ref() {
            Some(transport) => transport.admin().await,
            None => return,
        };
        *self.admin.lock().unwrap() = current;
        if current != self.device || admin != self.device {
            return;
        }
        self.take_over_info(docs).await;
        let owed = Rotation { at: now_secs(), owed: true };
        if let Err(e) = self.save_rotation(owed).await {
            eprintln!("[group {}] failed to save the key rotation state: {e:#}", self.space_id);
        }
        *self.rotation.lock().await = owed;
        if let Err(e) = self.grant(|_| {}).await {
            eprintln!("[group {}] failed to send the grants as the new admin: {e:#}", self.space_id);
        }
        self.rotate_if_due().await;
    }

    pub(crate) fn confirm(&self, sender: MemberId, by_admin: bool) {
        if by_admin && sender != member(self.device) {
            self.confirmed.notify_waiters();
        }
    }

    pub(crate) fn rewrite_stored_invite(&self, encrypted: Result<Vec<u8>>) {
        let written = encrypted.and_then(|encrypted| if self.invite_path.exists() { atomic_write(&self.invite_path, &encrypted) } else { Ok(()) });
        self.invite_stale.store(written.is_err(), Ordering::Relaxed);
        if let Err(e) = written {
            eprintln!("[group {}] failed to rewrite the stored invite, retried later: {e:#}", self.space_id);
        }
    }

    pub(crate) fn invite_stale(&self) -> bool {
        self.invite_stale.load(Ordering::Relaxed)
    }

    pub(crate) fn invite_key(&self) -> &[u8; 32] {
        &self.invite_key
    }

    pub(crate) async fn take_over_info(&self, docs: &Docs) {
        if !self.is_admin() || self.info_imported.load(Ordering::Relaxed) {
            return;
        }
        let Some(ticket) = self.grants.lock().await.grants.info.clone() else { return };
        match ticket.parse::<DocTicket>() {
            Ok(ticket) => match docs.import(ticket).await {
                Ok(_) => self.info_imported.store(true, Ordering::Relaxed),
                Err(e) => eprintln!("[group {}] failed to take over the info doc, retried later: {e:#}", self.space_id),
            },
            Err(e) => eprintln!("[group {}] unreadable info ticket: {e:#}", self.space_id),
        }
    }

    pub(crate) async fn must_hand_over(&self) -> bool {
        let guard = self.transport.read().await;
        let Some(transport) = guard.as_ref() else { return true };
        if !transport.admin_confirmed().await {
            return true;
        }
        self.is_admin() && transport.members().await.map(|members| members.len() > 1).unwrap_or(true)
    }

    pub(crate) fn require_admin(&self, what: &str) -> Result<()> {
        if !self.is_admin() {
            bail!("only the space's admin {what}");
        }
        Ok(())
    }

    pub(crate) fn take_deliveries(&self) -> Option<mpsc::UnboundedReceiver<Delivery>> {
        self.deliveries.lock().unwrap().take()
    }

    pub(crate) async fn ensure_join_request(&self, doc: &Doc, blobs: &FsStore) -> Result<()> {
        let key = format!("{JOIN_PREFIX}{}", self.device);
        if let Some(entry) = doc.get_exact(self.device, key.clone(), true).await? {
            if entry.content_len() == 0 {
                return Ok(());
            }
            if matches!(blobs.blobs().status(entry.content_hash()).await?, iroh_blobs::api::proto::BlobStatus::Complete { .. }) {
                return Ok(());
            }
        }
        self.write_join_request(doc).await?;
        let entries = doc.get_many(Query::author(self.device).key_exact(&key)).await?;
        let mut entries = std::pin::pin!(entries);
        while let Some(entry) = n0_future::StreamExt::next(&mut entries).await {
            entry?;
        }
        blobs.sync_db().await?;
        Ok(())
    }

    async fn write_join_request(&self, doc: &Doc) -> Result<()> {
        let identity = *self.endpoint.id().as_bytes();
        let signature = self
            .endpoint
            .secret_key()
            .sign(&join_message(self.space_id, self.device, &identity, &self.display_name));
        let record = JoinRecord {
            display_name: self.display_name.clone(),
            identity,
            signature: signature.to_bytes().to_vec(),
        };
        doc.set_bytes(self.device, format!("{JOIN_PREFIX}{}", self.device), postcard::to_allocvec(&record)?)
            .await?;
        Ok(())
    }

    pub(crate) async fn grants(&self) -> Grants {
        self.grants.lock().await.grants.clone()
    }

    pub(crate) async fn grant(&self, change: impl FnOnce(&mut Grants)) -> Result<()> {
        self.require_admin("creates rooms")?;
        let mut file = self.grants.lock().await;
        let mut candidate = GrantsFile { grants: file.grants.clone(), owed: true };
        change(&mut candidate.grants);
        self.save(&candidate).await?;
        *file = candidate;
        if let Err(e) = self.publish(&mut file).await {
            eprintln!("[group {}] failed to send the room grants, retried later: {e:#}", self.space_id);
        }
        Ok(())
    }

    pub(crate) async fn merge(&self, incoming: &Grants) -> Result<Grants> {
        let mut file = self.grants.lock().await;
        let Some((next, new)) = file.grants.merged(incoming) else { return Ok(Grants::default()) };
        let candidate = GrantsFile { grants: next, owed: file.owed };
        self.save(&candidate).await?;
        *file = candidate;
        Ok(new)
    }

    pub(crate) fn read(&self, by_admin: bool, id: &MessageId, plaintext: &[u8]) -> Option<Incoming> {
        read_message(self.space_id, by_admin, id, plaintext)
    }

    pub(crate) async fn set_peers(&self, peers: Vec<EndpointId>) {
        if let Some(transport) = self.transport.read().await.as_ref() {
            transport.set_peers(peers);
        }
    }

    pub(crate) async fn send_chat(&self, room: Uuid, content: MessageContent, sent_at: u64) -> Result<()> {
        if self.grants.lock().await.grants.rooms.iter().any(|grant| grant.id == room && grant.archive.is_some()) {
            bail!("an archive room never sends plain messages");
        }
        let bytes = Zeroizing::new(postcard::to_allocvec(&SpaceMessage::Chat { room, content, sent_at })?);
        let guard = self.transport.read().await;
        guard.as_ref().context("the space's group is closed")?.send(&bytes).await?;
        Ok(())
    }

    async fn publish(&self, file: &mut GrantsFile) -> Result<()> {
        let bytes = Zeroizing::new(postcard::to_allocvec(&SpaceMessage::Grants(file.grants.clone()))?);
        {
            let guard = self.transport.read().await;
            guard.as_ref().context("the space's group is closed")?.send(&bytes).await?;
        }
        file.owed = false;
        self.save(file).await
    }

    async fn save(&self, file: &GrantsFile) -> Result<()> {
        let plaintext = Zeroizing::new(postcard::to_allocvec(file)?);
        let aad = [GRANTS_AAD, self.space_id.as_bytes().as_slice()].concat();
        let sealed = crypto::encrypt(&self.grants_key, &plaintext, &aad)?;
        let path = self.grants_path.clone();
        tokio::task::spawn_blocking(move || atomic_write(&path, &sealed)).await?
    }

    async fn save_rotation(&self, rotation: Rotation) -> Result<()> {
        let bytes = postcard::to_allocvec(&rotation)?;
        let path = self.rotation_path.clone();
        tokio::task::spawn_blocking(move || atomic_write(&path, &bytes)).await?
    }

    pub(crate) async fn rotate_if_due(&self) {
        if !self.is_admin() {
            return;
        }
        let mut rotation = self.rotation.lock().await;
        let now = now_secs();
        if !rotation.owed && rotation.at <= now && now < rotation.at.saturating_add(ROTATION_INTERVAL_SECS) {
            return;
        }
        let updated = {
            let guard = self.transport.read().await;
            match guard.as_ref() {
                Some(transport) => transport.update().await,
                None => return,
            }
        };
        if let Err(e) = updated {
            eprintln!("[group {}] key update failed, retried later: {e:#}", self.space_id);
            return;
        }
        let next = Rotation { at: now_secs(), owed: false };
        match self.save_rotation(next).await {
            Ok(()) => *rotation = next,
            Err(e) => eprintln!("[group {}] failed to record the key update: {e:#}", self.space_id),
        }
    }

    pub(crate) async fn ack(&self, tag: u64) -> Result<()> {
        let guard = self.transport.read().await;
        guard.as_ref().context("the space's group is closed")?.ack(tag).await
    }

    pub(crate) async fn admit(&self, doc: &Doc, blobs: &FsStore, device: AuthorId, identity: EndpointId) -> Result<()> {
        self.require_admin("admits devices")?;
        let request = self
            .join_records(doc, blobs)
            .await?
            .into_iter()
            .find(|request| request.device == device)
            .context("no join request of that device")?;
        if request.identity != identity {
            bail!("the join request of that device names another identity now");
        }
        {
            let guard = self.transport.read().await;
            guard.as_ref().context("the space's group is closed")?.wait_for_bundle(device).await?;
        }
        let mut file = self.grants.lock().await;
        if file.grants.identity_of(device).is_some_and(|approved| approved != *identity.as_bytes()) {
            bail!("that device was approved for another identity");
        }
        let mut candidate = GrantsFile { grants: file.grants.clone(), owed: true };
        if candidate.grants.identity_of(device).is_none() {
            candidate.grants.devices.push(DeviceGrant { device: *device.as_bytes(), identity: *identity.as_bytes() });
        }
        self.save(&candidate).await?;
        *file = candidate;
        {
            let mut rotation = self.rotation.lock().await;
            let owed = Rotation { owed: true, ..*rotation };
            self.save_rotation(owed).await?;
            *rotation = owed;
        }
        {
            let guard = self.transport.read().await;
            guard.as_ref().context("the space's group is closed")?.add(device).await?;
        }
        self.changed.notify_one();
        if let Err(e) = self.publish(&mut file).await {
            eprintln!("[group {}] failed to send the room grants, retried later: {e:#}", self.space_id);
        }
        drop(file);
        self.rotate_if_due().await;
        Ok(())
    }

    pub(crate) async fn approve_relay(&self, endpoint: EndpointId, name: String) -> Result<()> {
        self.require_admin("approves relays")?;
        let name = name.trim().to_string();
        if name.is_empty() || name.len() > 255 {
            bail!("a root node name must have 1 to 255 bytes");
        }
        let mut file = self.grants.lock().await;
        if file.grants.relays.iter().any(|relay| relay.endpoint == *endpoint.as_bytes()) {
            bail!("that root node was approved before; a removed root node can't be approved again");
        }
        if file.grants.devices.iter().any(|device| device.identity == *endpoint.as_bytes() || device.device == *endpoint.as_bytes()) {
            bail!("that endpoint belongs to a member or a former member");
        }
        let mut candidate = GrantsFile { grants: file.grants.clone(), owed: true };
        candidate.grants.relays.push(RelayGrant { endpoint: *endpoint.as_bytes(), name, removed: false });
        self.save(&candidate).await?;
        *file = candidate;
        self.changed.notify_one();
        if let Err(e) = self.publish(&mut file).await {
            eprintln!("[group {}] failed to send the room grants, retried later: {e:#}", self.space_id);
        }
        Ok(())
    }

    pub(crate) async fn remove_relay(&self, endpoint: EndpointId) -> Result<()> {
        self.require_admin("removes relays")?;
        let mut file = self.grants.lock().await;
        let mut candidate = GrantsFile { grants: file.grants.clone(), owed: true };
        let relay = candidate
            .grants
            .relays
            .iter_mut()
            .find(|relay| relay.endpoint == *endpoint.as_bytes() && !relay.removed)
            .context("no approved root node with that endpoint")?;
        relay.removed = true;
        self.save(&candidate).await?;
        *file = candidate;
        self.changed.notify_one();
        if let Err(e) = self.publish(&mut file).await {
            eprintln!("[group {}] failed to send the room grants, retried later: {e:#}", self.space_id);
        }
        Ok(())
    }

    pub(crate) async fn remove_archive_room(&self, room: Uuid) -> Result<()> {
        self.require_admin("removes archive rooms")?;
        let mut file = self.grants.lock().await;
        let mut candidate = GrantsFile { grants: file.grants.clone(), owed: true };
        candidate.grants.remove_archive(room)?;
        self.save(&candidate).await?;
        *file = candidate;
        self.changed.notify_one();
        if let Err(e) = self.publish(&mut file).await {
            eprintln!("[group {}] failed to send the room grants, retried later: {e:#}", self.space_id);
        }
        Ok(())
    }

    pub(crate) async fn archive_rooms(&self) -> Vec<(Uuid, String)> {
        if !self.is_admin() {
            return Vec::new();
        }
        self.grants.lock().await.grants.archive_rooms()
    }

    pub(crate) async fn remove_archive_state(&self, room: Uuid) -> bool {
        let busy_or_known = self.archives.file.try_lock().map_or(true, |file| file.has(room));
        let listed = busy_or_known && self.archives.run(move |file| file.remove(room)).await.unwrap_or(false);
        if let Err(e) = self.archives.remove_points(room).await {
            eprintln!("[group {}] failed to delete the unlock requests of removed room {room}, retried later: {e:#}", self.space_id);
        }
        listed
    }

    pub(crate) async fn remove(&self, device: AuthorId) -> Result<()> {
        self.require_admin("removes devices")?;
        {
            let guard = self.transport.read().await;
            guard.as_ref().context("the space's group is closed")?.remove(device).await?;
        }
        self.changed.notify_one();
        Ok(())
    }

    pub(crate) async fn remove_identity(&self, identity: EndpointId) -> Result<usize> {
        self.require_admin("removes members")?;
        let current = self.current_members().await?;
        let devices: Vec<AuthorId> = self
            .grants()
            .await
            .devices
            .iter()
            .filter(|grant| grant.identity == *identity.as_bytes() && grant.device != *self.device.as_bytes())
            .map(|grant| AuthorId::from(&grant.device))
            .filter(|device| current.contains(&member(*device)))
            .collect();
        for device in &devices {
            self.remove(*device).await?;
        }
        Ok(devices.len())
    }

    pub(crate) async fn sweep_departed(&self, doc: &Doc) {
        if !self.is_admin() {
            return;
        }
        let current = match self.current_members().await {
            Ok(current) => current,
            Err(e) => {
                eprintln!("[group {}] failed to read the members: {e:#}", self.space_id);
                return;
            }
        };
        for id in current {
            let device = AuthorId::from(&id.0);
            if device == self.device {
                continue;
            }
            let left = match doc.get_exact(device, format!("{JOIN_PREFIX}{device}"), true).await {
                Ok(entry) => entry.is_some_and(|entry| entry.content_len() == 0),
                Err(e) => {
                    eprintln!("[group {}] failed to read the join record of {device}: {e:#}", self.space_id);
                    continue;
                }
            };
            if left
                && let Err(e) = self.remove(device).await
            {
                eprintln!("[group {}] failed to remove the device {device} that left: {e:#}", self.space_id);
            }
        }
    }

    async fn current_members(&self) -> Result<HashSet<MemberId>> {
        let guard = self.transport.read().await;
        let transport = guard.as_ref().context("the space's group is closed")?;
        if !transport.is_welcomed().await {
            return Ok(HashSet::new());
        }
        Ok(transport.members().await?.into_iter().collect())
    }

    async fn join_records(&self, doc: &Doc, blobs: &FsStore) -> Result<Vec<JoinRequest>> {
        let mut requests = Vec::new();
        for entry in sealed_doc::scan_prefix(doc, JOIN_PREFIX, Scan::OwnKeys).await? {
            if entry.content_len() == 0 || entry.content_len() > MAX_JOIN_BYTES {
                continue;
            }
            match blobs.blobs().status(entry.content_hash()).await {
                Ok(iroh_blobs::api::proto::BlobStatus::Complete { size }) if size == entry.content_len() => {}
                _ => continue,
            }
            let Ok(bytes) = blobs.blobs().get_bytes(entry.content_hash()).await else {
                continue;
            };
            if let Some(request) = decode_join(self.space_id, &entry, &bytes) {
                requests.push(request);
            }
        }
        Ok(requests)
    }

    pub(crate) async fn members(&self, doc: &Doc, blobs: &FsStore) -> Result<Vec<Member>> {
        let current = self.current_members().await?;
        if !current.contains(&member(self.device)) {
            return Ok(Vec::new());
        }
        let grants = self.grants().await;
        let mut members: Vec<Member> = self
            .join_records(doc, blobs)
            .await?
            .into_iter()
            .filter(|request| current.contains(&member(request.device)))
            .filter(|request| grants.identity_of(request.device) == Some(*request.identity.as_bytes()))
            .map(|request| Member {
                author_id: request.device.to_string(),
                endpoint_id: request.identity.to_string(),
                display_name: request.display_name,
                joined_at: request.joined_at,
                is_relay: false,
            })
            .collect();
        let relays: Vec<Member> = grants
            .relays
            .iter()
            .filter(|relay| !relay.removed)
            .filter_map(|relay| {
                let endpoint = EndpointId::from_bytes(&relay.endpoint).ok()?.to_string();
                let taken = members.iter().any(|member| member.author_id == endpoint || member.endpoint_id == endpoint);
                (!taken).then(|| Member {
                    author_id: endpoint.clone(),
                    endpoint_id: endpoint,
                    display_name: relay.name.clone(),
                    joined_at: 0,
                    is_relay: true,
                })
            })
            .collect();
        members.extend(relays);
        Ok(members)
    }

    pub(crate) async fn requests(&self, doc: &Doc, blobs: &FsStore) -> Result<Vec<JoinRequestView>> {
        self.require_admin("sees join requests")?;
        let current = self.current_members().await?;
        let records = self.join_records(doc, blobs).await?;
        let identities: HashSet<[u8; 32]> = self
            .grants()
            .await
            .devices
            .iter()
            .filter(|grant| current.contains(&MemberId(grant.device)))
            .map(|grant| grant.identity)
            .collect();
        let guard = self.transport.read().await;
        let transport = guard.as_ref().context("the space's group is closed")?;
        let mut pending = Vec::new();
        for request in records {
            if transport.was_added(request.device).await {
                continue;
            }
            pending.push(JoinRequestView {
                device: request.device.to_string(),
                display_name: request.display_name,
                endpoint_id: request.identity.to_string(),
                known_identity: identities.contains(request.identity.as_bytes()),
            });
        }
        Ok(pending)
    }

    pub(crate) async fn archive_spec(&self, room: Uuid) -> Option<ArchiveSpec> {
        let file = self.grants.lock().await;
        let spec = file.grants.rooms.iter().find(|grant| grant.id == room && !grant.removed)?.archive.clone()?;
        spec.lists(self.device.as_bytes()).then_some(spec)
    }

    async fn own_archive_specs(&self) -> Vec<(Uuid, ArchiveSpec)> {
        let me = *self.device.as_bytes();
        let file = self.grants.lock().await;
        file.grants
            .rooms
            .iter()
            .filter(|grant| !grant.removed)
            .filter_map(|grant| grant.archive.clone().filter(|spec| spec.lists(&me)).map(|spec| (grant.id, spec)))
            .collect()
    }

    pub(crate) async fn start_archives(&self) {
        self.initialize_archives().await;
        self.flush_archives().await;
    }

    async fn initialize_archives(&self) {
        let specs = self.own_archive_specs().await;
        if self.archives.file.try_lock().is_ok_and(|file| specs.iter().all(|(room, _)| file.has(*room))) {
            return;
        }
        let (space, me) = (self.space_id, *self.device.as_bytes());
        self.archives.run(move |file| (file.initialize(space, &specs, &me), ())).await;
    }

    pub(crate) async fn archive_receive(&self, room: Uuid, sender: MemberId, body: Vec<u8>, deliverable: bool) -> Option<Received> {
        let spec = self.archive_spec(room).await?;
        self.initialize_archives().await;
        let space = self.space_id;
        let now = now_millis();
        let current: HashSet<[u8; 32]> = self.current_members().await.unwrap_or_default().into_iter().map(|id| id.0).collect();
        let outcome = self
            .archives
            .run(move |file| {
                let outcome = file.receive(space, Some(&spec), room, &sender.0, &body, now, &current, deliverable);
                (outcome.changed, outcome)
            })
            .await?;
        if !outcome.send.is_empty() {
            self.flush_archives().await;
        }
        Some(Received { opened: outcome.opened, listed: outcome.listed, combine: outcome.combine })
    }

    pub(crate) async fn start_unlock(&self, room: Uuid, headers: Vec<Header>, generation: u64) -> Result<Option<Pending>> {
        let (params, _, _) = self.archive_sealing(room).await.context("the room's keys are not ready yet")?;
        let (blind, points) = tokio::task::spawn_blocking(move || Blind::request(&params, &headers)).await??;
        let (space, now) = (self.space_id, now_millis());
        let started = self
            .archives
            .run(move |file| {
                let started = file.start_unlock(space, room, blind, points, generation, now);
                (started.is_ok(), started)
            })
            .await
            .context("starting the unlock failed")??;
        self.flush_archives().await;
        Ok(started)
    }

    pub(crate) async fn combine_unlock(&self, room: Uuid, pending: Pending) -> Option<Unlocked> {
        let request = pending.request();
        let combined = match self.archive_sealing(room).await {
            Some((_, public, dev)) => tokio::task::spawn_blocking(move || pending.combine(&public, &dev).map(|keys| (keys, pending.generation())))
                .await
                .map_err(anyhow::Error::from)
                .and_then(|combined| combined),
            None => Err(anyhow::anyhow!("the room's keys are gone")),
        };
        match combined {
            Ok((keys, generation)) => Some(Unlocked { keys, generation, request }),
            Err(e) => {
                eprintln!("[group {}] the unlock of room {room} failed and is closed: {e:#}", self.space_id);
                self.close_unlock(room, Some(request)).await;
                None
            }
        }
    }

    pub(crate) async fn close_unlock(&self, room: Uuid, request: Option<Uuid>) {
        let (space, now) = (self.space_id, now_millis());
        if self.archives.run(move |file| {
            let closed = file.close_unlock(space, room, request, now);
            (closed, closed)
        })
        .await
        .unwrap_or(false)
        {
            self.flush_archives().await;
        }
    }

    pub(crate) async fn share_unlock(&self, room: Uuid, requests: Vec<Uuid>) -> Vec<Uuid> {
        let (space, now) = (self.space_id, now_millis());
        let current: HashSet<[u8; 32]> = self.current_members().await.unwrap_or_default().into_iter().map(|id| id.0).collect();
        let answered = self
            .archives
            .run(move |file| {
                let answered = file.share(space, room, &requests, now, &current);
                (!answered.is_empty(), answered)
            })
            .await
            .unwrap_or_default();
        if !answered.is_empty() {
            self.flush_archives().await;
        }
        answered
    }

    pub(crate) async fn unlock_requests(&self, room: Uuid) -> Vec<(Uuid, [u8; 32], u64)> {
        let current: HashSet<[u8; 32]> = self.current_members().await.unwrap_or_default().into_iter().map(|id| id.0).collect();
        self.archives.file.lock().await.unlock_requests(room, now_millis(), &current)
    }

    pub(crate) async fn expire_unlocks(&self) -> bool {
        let current: HashSet<[u8; 32]> = self.current_members().await.unwrap_or_default().into_iter().map(|id| id.0).collect();
        let now = now_millis();
        self.archives
            .run(move |file| file.expire_unlocks(now, &current))
            .await
            .unwrap_or(false)
    }

    pub(crate) async fn unlock_progress(&self, room: Uuid) -> Option<(u32, u32)> {
        self.archives.file.lock().await.unlock_progress(room)
    }

    pub(crate) async fn archive_sealing(&self, room: Uuid) -> Option<(crate::threshold::Params, crate::threshold::PublicKey, Zeroizing<[u8; 32]>)> {
        let (params, public) = self.archives.file.lock().await.sealing(self.space_id, room)?;
        Some((params, public, crate::archive_store::device_key(&self.invite_key, self.space_id, room)))
    }

    pub(crate) fn archive_ready(&self, room: Uuid) -> Result<()> {
        self.archives.is_ready(room)
    }

    pub(crate) async fn send_archive_chat(&self, room: Uuid, content: MessageContent, sent_at: u64) -> Result<()> {
        self.archive_ready(room)?;
        let (space, me, today) = (self.space_id, *self.device.as_bytes(), archive::day_of(now_millis()));
        let sealing = self.archives.run(move |file| (false, file.seal(space, room, &me, &content, sent_at, today)));
        let sealed = tokio::time::timeout(SEAL_WAIT, sealing).await.map_err(|_| anyhow::anyhow!("the archive is busy saving its state; try again"))?;
        let body = sealed.context("sealing the message failed")??;
        self.send_archive(room, body).await
    }

    async fn flush_archives(&self) {
        let mut grants = self.grants.lock().await;
        let mut file = self.archives.file.lock().await;
        let removed = grants.grants.removed_rooms();
        let owed: Vec<(Uuid, Vec<u8>)> = file.owed().into_iter().filter(|(room, _)| !removed.contains(room)).collect();
        if owed.is_empty() {
            return;
        }
        if self.is_admin()
            && grants.owed
            && let Err(e) = self.publish(&mut grants).await
        {
            eprintln!("[group {}] archive messages wait until the room grants are sent: {e:#}", self.space_id);
            return;
        }
        let mut sent = false;
        for (room, body) in owed {
            if let Err(e) = self.send_archive(room, body.clone()).await {
                eprintln!("[group {}] failed to send an archive message, retried later: {e:#}", self.space_id);
                break;
            }
            file.sent(room, &body);
            sent = true;
        }
        if sent
            && let Err(e) = self.archives.save(&file).await
        {
            eprintln!("[group {}] failed to record sent archive messages; they are sent again later: {e:#}", self.space_id);
        }
    }

    async fn send_archive(&self, room: Uuid, body: Vec<u8>) -> Result<()> {
        let bytes = Zeroizing::new(postcard::to_allocvec(&SpaceMessage::Archive { room, body })?);
        let guard = self.transport.read().await;
        guard.as_ref().context("the space's group is closed")?.send(&bytes).await?;
        Ok(())
    }

    pub(crate) async fn archive_view(&self, room: Uuid) -> Option<ArchiveView> {
        let spec = self.archive_spec(room).await?;
        let current: HashSet<[u8; 32]> = self.current_members().await.unwrap_or_default().into_iter().map(|id| id.0).collect();
        Some(self.archives.file.lock().await.view(room, &spec, &current))
    }

    pub(crate) async fn close(&self) {
        let transport = self.transport.write().await.take();
        if let Some(transport) = transport {
            transport.close().await;
        }
    }
}

fn read_message(space_id: Uuid, by_admin: bool, id: &MessageId, plaintext: &[u8]) -> Option<Incoming> {
    match postcard::from_bytes::<SpaceMessage>(plaintext).ok()? {
        SpaceMessage::Grants(grants) => by_admin.then_some(Incoming::Grants(grants)),
        SpaceMessage::Chat { room, content, sent_at } => {
            let message = Message { author: AuthorId::from(&id.sender.0).to_string(), content, sent_at };
            Some(Incoming::Chat(room, MessageView { id: chat_id(space_id, id), message }))
        }
        SpaceMessage::Archive { room, body } => Some(Incoming::Archive { room, id: chat_id(space_id, id), body }),
    }
}

fn chat_id(space_id: Uuid, id: &MessageId) -> Uuid {
    let derived = blake3::derive_key(CHAT_ID_CONTEXT, &[space_id.as_bytes().as_slice(), &id.sender.0, &id.seq.to_be_bytes()].concat());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&derived[..16]);
    Uuid::from_bytes(bytes)
}

fn now_millis() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|elapsed| elapsed.as_millis() as u64).unwrap_or(0)
}

fn now_secs() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|elapsed| elapsed.as_secs()).unwrap_or(0)
}

async fn load_rotation(path: &Path) -> Result<Option<Rotation>> {
    match tokio::fs::read(path).await {
        Ok(bytes) => Ok(Some(postcard::from_bytes(&bytes).unwrap_or(Rotation { at: 0, owed: true }))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
    }
}

async fn load_grants(path: &Path, key: &[u8; 32], space_id: Uuid) -> Result<GrantsFile> {
    let sealed = match tokio::fs::read(path).await {
        Ok(sealed) => sealed,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(GrantsFile::default()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let aad = [GRANTS_AAD, space_id.as_bytes().as_slice()].concat();
    let plaintext = crypto::decrypt(key, &sealed, &aad).with_context(|| format!("decrypting {}", path.display()))?;
    postcard::from_bytes(&plaintext).with_context(|| format!("decoding {}", path.display()))
}

#[cfg(test)]
#[path = "unit_tests/group_space.rs"]
mod tests;
