use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex as StdMutex};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use iroh::{Endpoint, EndpointId};
use iroh_blobs::Hash;
use iroh_blobs::api::downloader::Downloader;
use iroh_blobs::api::proto::BlobStatus;
use iroh_blobs::protocol::{ChunkRanges, ChunkRangesExt, GetRequest};
use iroh_blobs::store::fs::FsStore;
use iroh_docs::api::Doc;
use iroh_docs::store::Query;
use iroh_docs::{AuthorId, Entry};
use n0_future::StreamExt;
use p2panda_encryption::key_bundle::LongTermKeyBundle;
use p2panda_encryption::traits::KeyBundle;
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, OwnedMutexGuard, mpsc};
use tokio::task::JoinHandle;
use zeroize::{Zeroize, Zeroizing};

use super::keys::lock;
use super::{FsEvent, FsGroup, FsMessage, MemberId, MessageId, Received};
use crate::crypto;
use crate::sealed_doc::{Scan, scan_prefix, signed_by_key_owner, watch_available_with};
use crate::storage::atomic_write;

const BUNDLE_PREFIX: &str = "fsb/";
const MESSAGE_PREFIX: &str = "fsm/";
const MAX_MESSAGE_BYTES: u64 = 1 << 20;
const MAX_BUNDLE_BYTES: u64 = 16 << 10;
const MAX_PLAINTEXT_BYTES: usize = 512 << 10;
const MAX_REFEED_ROUNDS: usize = 16;
const FETCH_INTERVAL: Duration = Duration::from_secs(5);
const BUNDLE_WAIT: Duration = Duration::from_secs(15);
const FETCH_TIMEOUT: Duration = Duration::from_secs(20);
const FETCH_BATCH: usize = 8;
const FETCH_MAX_BACKOFF: Duration = Duration::from_secs(300);
const PUBLISHED_WINDOW: usize = 256;
const LEASE_TIMEOUT: Duration = Duration::from_secs(10);
const RENEW_BEFORE: Duration = Duration::from_secs(60 * 60 * 24 * 28);
const STATE_AAD: &[u8] = b"blabber fs group state v1";

static LEASES: LazyLock<StdMutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = LazyLock::new(Default::default);

pub(super) fn member_of(author: AuthorId) -> MemberId {
    MemberId(*author.as_bytes())
}

pub(super) fn message_key(author: AuthorId, seq: u64) -> String {
    format!("{MESSAGE_PREFIX}{author}/{seq:020}")
}

pub(super) fn bundle_key(author: AuthorId) -> String {
    format!("{BUNDLE_PREFIX}{author}")
}

pub(crate) struct FsSetup {
    pub(crate) doc: Doc,
    pub(crate) blobs: FsStore,
    pub(crate) endpoint: Endpoint,
    pub(crate) author: AuthorId,
    pub(crate) admin: AuthorId,
    pub(crate) path: PathBuf,
    pub(crate) key: Zeroizing<[u8; 32]>,
}

pub(crate) struct Delivery {
    pub(crate) tag: u64,
    pub(crate) event: FsEvent,
}

#[derive(Serialize, Deserialize)]
enum StoredEvent {
    Message { id: MessageId, sender: MemberId, plaintext: Vec<u8>, by_admin: bool },
    MembersChanged { added: Vec<MemberId>, removed: Vec<MemberId> },
    RemovedOurselves,
    Dropped { id: MessageId, reason: String },
    BundleRefused { member: MemberId, reason: String },
    AdminChanged { admin: MemberId },
}

impl Drop for StoredEvent {
    fn drop(&mut self) {
        if let Self::Message { plaintext, .. } = self {
            plaintext.zeroize();
        }
    }
}

impl StoredEvent {
    fn keep(event: FsEvent) -> Self {
        match event {
            FsEvent::Message { id, sender, plaintext, by_admin } => Self::Message { id, sender, plaintext: plaintext.to_vec(), by_admin },
            FsEvent::AdminChanged { admin } => Self::AdminChanged { admin },
            FsEvent::MembersChanged { added, removed } => Self::MembersChanged { added, removed },
            FsEvent::RemovedOurselves => Self::RemovedOurselves,
            FsEvent::Dropped { id, reason } => Self::Dropped { id, reason },
            FsEvent::BundleRefused { member, reason } => Self::BundleRefused { member, reason },
        }
    }

    fn event(&self) -> FsEvent {
        match self {
            Self::Message { id, sender, plaintext, by_admin } => {
                FsEvent::Message { id: *id, sender: *sender, plaintext: Zeroizing::new(plaintext.clone()), by_admin: *by_admin }
            }
            Self::AdminChanged { admin } => FsEvent::AdminChanged { admin: *admin },
            Self::MembersChanged { added, removed } => {
                FsEvent::MembersChanged { added: added.clone(), removed: removed.clone() }
            }
            Self::RemovedOurselves => FsEvent::RemovedOurselves,
            Self::Dropped { id, reason } => FsEvent::Dropped { id: *id, reason: reason.clone() },
            Self::BundleRefused { member, reason } => FsEvent::BundleRefused { member: *member, reason: reason.clone() },
        }
    }
}

#[derive(Serialize)]
struct StoredRef<'a> {
    group: &'a [u8],
    outbox: &'a [(u64, Vec<u8>)],
    inbox: &'a [(u64, StoredEvent)],
    next_tag: u64,
    published: &'a BTreeMap<u64, Hash>,
}

#[derive(Deserialize)]
struct Stored {
    group: Vec<u8>,
    outbox: Vec<(u64, Vec<u8>)>,
    inbox: Vec<(u64, StoredEvent)>,
    next_tag: u64,
    published: BTreeMap<u64, Hash>,
}

struct Engine {
    group: FsGroup,
    outbox: Vec<(u64, Vec<u8>)>,
    inbox: Vec<(u64, StoredEvent)>,
    next_tag: u64,
    published: BTreeMap<u64, Hash>,
    emitted: u64,
    owed_refeed: bool,
    halted: Option<String>,
    generation: u64,
    unsaved: bool,
}

impl Engine {
    fn fresh(me: MemberId, admin: MemberId) -> Result<Self> {
        Ok(Self::from_parts(FsGroup::new(me, admin)?, Vec::new(), Vec::new(), 0, BTreeMap::new()))
    }

    fn from_parts(
        group: FsGroup,
        outbox: Vec<(u64, Vec<u8>)>,
        inbox: Vec<(u64, StoredEvent)>,
        next_tag: u64,
        published: BTreeMap<u64, Hash>,
    ) -> Self {
        Self { group, outbox, inbox, next_tag, published, emitted: 0, owed_refeed: false, halted: None, generation: 0, unsaved: false }
    }

    fn check(&self) -> Result<()> {
        match &self.halted {
            Some(reason) => bail!("the group transport stopped: {reason}"),
            None => Ok(()),
        }
    }
}

struct Lease {
    _guard: OwnedMutexGuard<()>,
    written: StdMutex<u64>,
}

async fn lease(path: &Path) -> Result<(Arc<Lease>, PathBuf)> {
    let name = path.file_name().with_context(|| format!("{} has no file name", path.display()))?;
    let dir = path.parent().filter(|dir| !dir.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let dir = tokio::fs::canonicalize(dir).await.with_context(|| format!("resolving {}", dir.display()))?;
    let resolved = tokio::fs::canonicalize(path).await.unwrap_or_else(|_| dir.join(name));
    let slot = lock(&LEASES).entry(resolved.clone()).or_default().clone();
    let guard = tokio::time::timeout(LEASE_TIMEOUT, slot.lock_owned())
        .await
        .with_context(|| format!("{} is in use by another group transport", path.display()))?;
    Ok((Arc::new(Lease { _guard: guard, written: StdMutex::new(0) }), resolved))
}

enum Input {
    Message(Entry),
    Bundle(Entry),
    Tick,
}

struct Shared {
    doc: Doc,
    blobs: FsStore,
    author: AuthorId,
    path: PathBuf,
    key: Zeroizing<[u8; 32]>,
    aad: Vec<u8>,
    lease: Arc<Lease>,
    engine: Mutex<Engine>,
    events: mpsc::UnboundedSender<Delivery>,
    peers: StdMutex<Vec<EndpointId>>,
    #[cfg(test)]
    reads: std::sync::atomic::AtomicU64,
}

pub(crate) struct FsTransport {
    shared: Arc<Shared>,
    tasks: Vec<JoinHandle<()>>,
}

impl FsTransport {
    pub(crate) async fn open(setup: FsSetup, events: mpsc::UnboundedSender<Delivery>) -> Result<Self> {
        let FsSetup { doc, blobs, endpoint, author, admin, path, key } = setup;
        let (lease, path) = lease(&path).await?;
        let aad = [STATE_AAD, doc.id().as_bytes().as_slice()].concat();
        let me = member_of(author);
        let stored = load(&path, &key, &aad, me).await?;
        let (own_max, own_bundle) = own_entries(&doc, author).await?;
        let engine = match stored {
            Some(engine) => {
                if let Some(seq) = own_max.filter(|seq| *seq >= engine.group.next_seq()) {
                    bail!("the doc holds message {seq} of this member, which this saved state never sent: the state is stale or a copy");
                }
                engine
            }
            None if own_max.is_some() || own_bundle.is_some() => {
                bail!("no saved group state, but the doc already holds entries of this member: the state was lost")
            }
            None => Engine::fresh(me, member_of(admin))?,
        };
        if !engine.group.admins().contains(&member_of(admin)) {
            bail!("stored group state has another admin");
        }
        let bundle_hash = bundle_hash(engine.group.bundle())?;
        if own_bundle.is_some_and(|hash| hash != bundle_hash) && !stale_own_bundle(&doc, &blobs, author, engine.group.bundle()).await? {
            bail!("the doc holds another key bundle of this member");
        }
        let shared = Arc::new(Shared {
            doc,
            blobs,
            author,
            path,
            key,
            aad,
            lease,
            engine: Mutex::new(engine),
            events,
            peers: StdMutex::new(Vec::new()),
            #[cfg(test)]
            reads: std::sync::atomic::AtomicU64::new(0),
        });
        let mut transport = Self { shared: shared.clone(), tasks: Vec::new() };
        {
            let mut engine = shared.engine.lock().await;
            shared.save(&mut engine).await?;
            shared.emit(&mut engine);
            shared.flush(&mut engine).await?;
            shared.publish_bundle(&engine).await?;
        }
        let (input, queue) = mpsc::unbounded_channel();
        transport.tasks.push(tokio::spawn(work(shared.clone(), queue)));
        let bundles = input.clone();
        transport.tasks.push(
            watch_available_with(shared.doc.clone(), shared.blobs.clone(), "fs bundles", BUNDLE_PREFIX, Scan::OwnKeys, move |entry| {
                let _ = bundles.send(Input::Bundle(entry));
                async {}
            })
            .await?,
        );
        let messages = input.clone();
        transport.tasks.push(
            watch_available_with(shared.doc.clone(), shared.blobs.clone(), "fs messages", MESSAGE_PREFIX, Scan::All, move |entry| {
                let _ = messages.send(Input::Message(entry));
                async {}
            })
            .await?,
        );
        let ticks = input.clone();
        transport.tasks.push(tokio::spawn(async move {
            loop {
                tokio::time::sleep(FETCH_INTERVAL).await;
                if ticks.send(Input::Tick).is_err() {
                    return;
                }
            }
        }));
        let downloader = shared.blobs.downloader(&endpoint);
        transport.tasks.push(tokio::spawn(fetch(shared, downloader, input)));
        Ok(transport)
    }

    pub(crate) async fn create(&self) -> Result<()> {
        let mut engine = self.shared.engine.lock().await;
        engine.check()?;
        if engine.group.is_welcomed() {
            return Ok(());
        }
        self.shared.local(&mut engine, FsGroup::create).await.map(|_| ())
    }

    pub(crate) async fn wait_for_bundle(&self, member: AuthorId) -> Result<()> {
        let deadline = tokio::time::Instant::now() + BUNDLE_WAIT;
        loop {
            match self.member_bundle(member).await {
                Ok(_) => return Ok(()),
                Err(e) if tokio::time::Instant::now() >= deadline => return Err(e),
                Err(_) => tokio::time::sleep(Duration::from_millis(500)).await,
            }
        }
    }

    async fn member_bundle(&self, member: AuthorId) -> Result<(MemberId, LongTermKeyBundle)> {
        let entry = self
            .shared
            .doc
            .get_exact(member, bundle_key(member), false)
            .await?
            .context("no key bundle of that member in the doc yet")?;
        read_bundle(&self.shared.blobs, &entry).await.context("the member's key bundle is not readable yet")
    }

    pub(crate) async fn add(&self, member: AuthorId) -> Result<()> {
        let (id, bundle) = self.member_bundle(member).await?;
        let mut engine = self.shared.engine.lock().await;
        engine.check()?;
        let mut received = engine.group.register_bundle(id, bundle)?;
        engine.owed_refeed |= std::mem::take(&mut received.refeed);
        self.shared.settle(&mut engine, &mut received).await?;
        self.shared.local(&mut engine, |group| group.add(id)).await.map(|_| ())
    }

    pub(crate) async fn remove(&self, member: AuthorId) -> Result<()> {
        let mut engine = self.shared.engine.lock().await;
        self.shared.local(&mut engine, |group| group.remove(member_of(member))).await.map(|_| ())
    }

    pub(crate) async fn update(&self) -> Result<()> {
        let mut engine = self.shared.engine.lock().await;
        self.shared.local(&mut engine, FsGroup::update).await.map(|_| ())
    }

    pub(crate) async fn handover(&self, to: AuthorId) -> Result<()> {
        let to = member_of(to);
        let mut engine = self.shared.engine.lock().await;
        self.shared.local_echoed(&mut engine, |group| group.handover(to), |_, _| Some(FsEvent::AdminChanged { admin: to })).await.map(|_| ())
    }

    pub(crate) async fn check_handover(&self, to: AuthorId) -> Result<()> {
        self.shared.engine.lock().await.group.check_handover(member_of(to))
    }

    pub(crate) async fn admin_confirmed(&self) -> bool {
        self.shared.engine.lock().await.group.admin_confirmed()
    }

    pub(crate) async fn admin(&self) -> AuthorId {
        AuthorId::from(self.shared.engine.lock().await.group.admin().0)
    }

    pub(crate) async fn send(&self, plaintext: &[u8]) -> Result<MessageId> {
        if plaintext.len() > MAX_PLAINTEXT_BYTES {
            bail!("message too large: {} bytes, at most {MAX_PLAINTEXT_BYTES}", plaintext.len());
        }
        let mut engine = self.shared.engine.lock().await;
        let message = self
            .shared
            .local_echoed(&mut engine, |group| group.send(plaintext), |message, group| {
                Some(FsEvent::Message {
                    id: message.id(),
                    sender: message.sender,
                    plaintext: Zeroizing::new(plaintext.to_vec()),
                    by_admin: group.my_id() == group.admin(),
                })
            })
            .await?;
        Ok(message.id())
    }

    pub(crate) async fn ack(&self, tag: u64) -> Result<()> {
        let mut engine = self.shared.engine.lock().await;
        let before = engine.inbox.len();
        engine.inbox.retain(|(kept, _)| *kept > tag);
        if engine.inbox.len() == before {
            return Ok(());
        }
        self.shared.persist(&mut engine).await
    }

    pub(crate) fn set_peers(&self, peers: Vec<EndpointId>) {
        *lock(&self.shared.peers) = peers;
    }

    pub(crate) async fn members(&self) -> Result<Vec<MemberId>> {
        self.shared.engine.lock().await.group.members()
    }

    pub(crate) async fn is_welcomed(&self) -> bool {
        self.shared.engine.lock().await.group.is_welcomed()
    }

    pub(crate) async fn was_added(&self, member: AuthorId) -> bool {
        self.shared.engine.lock().await.group.was_added(member_of(member))
    }

    pub(crate) async fn close(mut self) {
        let tasks = std::mem::take(&mut self.tasks);
        for task in &tasks {
            task.abort();
        }
        for task in tasks {
            let _ = task.await;
        }
    }

    #[cfg(test)]
    pub(super) async fn stage_without_publishing(&self, plaintext: &[u8]) -> Result<MessageId> {
        let mut engine = self.shared.engine.lock().await;
        let message = engine.group.send(plaintext)?;
        engine.outbox.push(outgoing(&message)?);
        self.shared.save(&mut engine).await?;
        Ok(message.id())
    }

    #[cfg(test)]
    pub(super) async fn halted(&self) -> Option<String> {
        self.shared.engine.lock().await.halted.clone()
    }

    #[cfg(test)]
    pub(super) async fn saves(&self) -> u64 {
        self.shared.engine.lock().await.generation
    }

    #[cfg(test)]
    pub(super) fn reads(&self) -> u64 {
        self.shared.reads.load(std::sync::atomic::Ordering::Relaxed)
    }

    #[cfg(test)]
    pub(super) async fn renew_now(&self) -> Result<LongTermKeyBundle> {
        let mut engine = self.shared.engine.lock().await;
        engine.group.renew_bundle()?;
        self.shared.persist(&mut engine).await?;
        self.shared.publish_bundle(&engine).await?;
        Ok(engine.group.bundle().clone())
    }

    #[cfg(test)]
    pub(super) async fn renew_without_publishing(&self) -> Result<()> {
        let mut engine = self.shared.engine.lock().await;
        engine.group.renew_bundle()?;
        self.shared.persist(&mut engine).await
    }

    #[cfg(test)]
    pub(super) async fn registered_bundle(&self, member: AuthorId) -> Option<LongTermKeyBundle> {
        self.shared.engine.lock().await.group.latest_bundle(member_of(member))
    }
}

impl Drop for FsTransport {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

async fn load(path: &Path, key: &[u8; 32], aad: &[u8], me: MemberId) -> Result<Option<Engine>> {
    let sealed = match tokio::fs::read(path).await {
        Ok(sealed) => sealed,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let plaintext = crypto::decrypt(key, &sealed, aad).context("decrypting group state")?;
    let stored: Stored = postcard::from_bytes(&plaintext).context("decoding group state")?;
    let Stored { group, outbox, inbox, next_tag, published } = stored;
    let group = Zeroizing::new(group);
    let group = FsGroup::from_bytes(me, &group)?;
    Ok(Some(Engine::from_parts(group, outbox, inbox, next_tag, published)))
}

async fn own_entries(doc: &Doc, author: AuthorId) -> Result<(Option<u64>, Option<Hash>)> {
    let prefix = format!("{MESSAGE_PREFIX}{author}/");
    let entries = doc.get_many(Query::author(author).key_prefix(&prefix)).await?;
    let mut entries = std::pin::pin!(entries);
    let mut max = None;
    while let Some(entry) = entries.next().await {
        let entry = entry?;
        let seq = std::str::from_utf8(entry.key())
            .ok()
            .and_then(|key| key.strip_prefix(prefix.as_str()))
            .and_then(|seq| seq.parse::<u64>().ok());
        if let Some(seq) = seq {
            max = max.max(Some(seq));
        }
    }
    let bundle = doc.get_exact(author, bundle_key(author), false).await?.map(|entry| entry.content_hash());
    Ok((max, bundle))
}

async fn complete(blobs: &FsStore, entry: &Entry, cap: u64) -> bool {
    let len = entry.content_len();
    if len == 0 || len > cap {
        return false;
    }
    matches!(blobs.blobs().status(entry.content_hash()).await, Ok(BlobStatus::Complete { size }) if size == len)
}

fn message_seq(entry: &Entry) -> Option<u64> {
    let key = std::str::from_utf8(entry.key()).ok()?;
    let (author, seq) = key.strip_prefix(MESSAGE_PREFIX)?.split_once('/')?;
    let seq: u64 = seq.parse().ok()?;
    (author == entry.author().to_string() && key == message_key(entry.author(), seq)).then_some(seq)
}

pub(super) async fn read_message(blobs: &FsStore, entry: &Entry) -> Option<FsMessage> {
    let seq = message_seq(entry)?;
    if !complete(blobs, entry, MAX_MESSAGE_BYTES).await {
        return None;
    }
    let bytes = blobs.blobs().get_bytes(entry.content_hash()).await.ok()?;
    let message: FsMessage = postcard::from_bytes(&bytes).ok()?;
    (message.sender == member_of(entry.author()) && message.seq == seq).then_some(message)
}

fn bundle_hash(bundle: &LongTermKeyBundle) -> Result<Hash> {
    Ok(Hash::new(postcard::to_allocvec(bundle)?))
}

fn is_stale(found: &LongTermKeyBundle, current: &LongTermKeyBundle) -> bool {
    found.identity_key() == current.identity_key() && found.lifetime().not_after() < current.lifetime().not_after()
}

async fn stale_own_bundle(doc: &Doc, blobs: &FsStore, author: AuthorId, current: &LongTermKeyBundle) -> Result<bool> {
    let Some(entry) = doc.get_exact(author, bundle_key(author), false).await? else { return Ok(false) };
    Ok(read_bundle(blobs, &entry).await.is_some_and(|(_, found)| is_stale(&found, current)))
}

pub(super) async fn read_bundle(blobs: &FsStore, entry: &Entry) -> Option<(MemberId, LongTermKeyBundle)> {
    if !signed_by_key_owner(entry, BUNDLE_PREFIX) || !complete(blobs, entry, MAX_BUNDLE_BYTES).await {
        return None;
    }
    let bytes = blobs.blobs().get_bytes(entry.content_hash()).await.ok()?;
    let bundle: LongTermKeyBundle = postcard::from_bytes(&bytes).ok()?;
    Some((member_of(entry.author()), bundle))
}

async fn work(shared: Arc<Shared>, mut queue: mpsc::UnboundedReceiver<Input>) {
    while let Some(input) = queue.recv().await {
        let mut engine = shared.engine.lock().await;
        let result = match input {
            Input::Message(entry) => shared.on_message(&mut engine, &entry).await,
            Input::Bundle(entry) => shared.on_bundle(&mut engine, &entry).await,
            Input::Tick => shared.on_tick(&mut engine).await,
        };
        if let Err(e) = result {
            eprintln!("[fs group] {e:#}");
        }
    }
}

struct Retry {
    attempts: u32,
    next: Instant,
    first: Instant,
}

enum Fetched {
    Done,
    Failed,
    Refused,
}

async fn fetch(shared: Arc<Shared>, downloader: Downloader, input: mpsc::UnboundedSender<Input>) {
    let mut known = HashSet::new();
    let mut refused = HashSet::new();
    let mut retries = HashMap::new();
    loop {
        tokio::time::sleep(FETCH_INTERVAL).await;
        if input.is_closed() {
            return;
        }
        if let Err(e) = fetch_missing(&shared, &downloader, &mut known, &mut refused, &mut retries, &input).await {
            eprintln!("[fs group] fetching missing entries: {e:#}");
        }
    }
}

pub(crate) async fn seed(doc: Doc, blobs: FsStore, endpoint: Endpoint) {
    let downloader = blobs.downloader(&endpoint);
    let mut refused = HashSet::new();
    let mut retries = HashMap::new();
    loop {
        tokio::time::sleep(FETCH_INTERVAL).await;
        if let Err(e) = seed_missing(&doc, &blobs, &downloader, &mut refused, &mut retries).await {
            eprintln!("[relay] fetching missing group entries: {e:#}");
        }
    }
}

async fn seed_missing(
    doc: &Doc,
    blobs: &FsStore,
    downloader: &Downloader,
    refused: &mut HashSet<(Hash, u64)>,
    retries: &mut HashMap<(Hash, u64), Retry>,
) -> Result<()> {
    let now = Instant::now();
    let mut present = HashSet::new();
    let mut missing = Vec::new();
    for (prefix, scan, cap) in [(MESSAGE_PREFIX, Scan::All, MAX_MESSAGE_BYTES), (BUNDLE_PREFIX, Scan::OwnKeys, MAX_BUNDLE_BYTES)] {
        for entry in scan_prefix(doc, prefix, scan).await? {
            let key = (entry.content_hash(), entry.content_len());
            if key.1 == 0 || key.1 > cap || (prefix == MESSAGE_PREFIX && message_seq(&entry).is_none()) {
                continue;
            }
            present.insert(key);
            if refused.contains(&key) {
                continue;
            }
            if complete(blobs, &entry, cap).await {
                retries.remove(&key);
                continue;
            }
            let retry = retries.entry(key).or_insert(Retry { attempts: 0, next: now, first: now });
            if retry.next <= now {
                missing.push((retry.first, entry));
            }
        }
    }
    refused.retain(|key| present.contains(key));
    retries.retain(|key, _| present.contains(key));
    if missing.is_empty() {
        return Ok(());
    }
    let peers: Vec<EndpointId> = doc
        .get_sync_peers()
        .await?
        .unwrap_or_default()
        .iter()
        .filter_map(|peer| EndpointId::from_bytes(peer).ok())
        .collect();
    if peers.is_empty() {
        return Ok(());
    }
    missing.sort_by_key(|(first, _)| *first);
    let mut turns: HashMap<AuthorId, usize> = HashMap::new();
    let mut ranked: Vec<_> = missing
        .into_iter()
        .map(|(first, entry)| {
            let turn = turns.entry(entry.author()).or_default();
            *turn += 1;
            ((*turn, first), entry)
        })
        .collect();
    ranked.sort_by_key(|(order, _)| *order);
    ranked.truncate(FETCH_BATCH);
    let downloads = ranked.into_iter().map(|(_, entry)| {
        let (blobs, downloader, peers) = (blobs.clone(), downloader.clone(), peers.clone());
        async move {
            let fetched = fetch_one(blobs, downloader, peers, &entry).await;
            ((entry.content_hash(), entry.content_len()), fetched)
        }
    });
    for (key, fetched) in n0_future::join_all(downloads).await {
        match fetched {
            Fetched::Done => {}
            Fetched::Refused => {
                refused.insert(key);
                retries.remove(&key);
            }
            Fetched::Failed => {
                if let Some(retry) = retries.get_mut(&key) {
                    retry.attempts = retry.attempts.saturating_add(1);
                    retry.next = Instant::now() + FETCH_INTERVAL.saturating_mul(1 << retry.attempts.min(16)).min(FETCH_MAX_BACKOFF);
                }
            }
        }
    }
    Ok(())
}

async fn fetch_one(blobs: FsStore, downloader: Downloader, peers: Vec<EndpointId>, entry: &Entry) -> Fetched {
    let hash = entry.content_hash();
    let probe = GetRequest::blob_ranges(hash, ChunkRanges::last_chunk());
    if !matches!(tokio::time::timeout(FETCH_TIMEOUT, downloader.download(probe, peers.clone())).await, Ok(Ok(()))) {
        return Fetched::Failed;
    }
    let size = match blobs.blobs().status(hash).await {
        Ok(BlobStatus::Complete { size }) | Ok(BlobStatus::Partial { size: Some(size) }) => size,
        _ => return Fetched::Failed,
    };
    if size != entry.content_len() {
        return Fetched::Refused;
    }
    match tokio::time::timeout(FETCH_TIMEOUT, downloader.download(hash, peers)).await {
        Ok(Ok(())) => Fetched::Done,
        _ => Fetched::Failed,
    }
}

async fn fetch_missing(
    shared: &Shared,
    downloader: &Downloader,
    known: &mut HashSet<(AuthorId, Vec<u8>, Hash)>,
    refused: &mut HashSet<(Hash, u64)>,
    retries: &mut HashMap<(Hash, u64), Retry>,
    input: &mpsc::UnboundedSender<Input>,
) -> Result<()> {
    let now = Instant::now();
    let mut present = HashSet::new();
    let mut present_ids = HashSet::new();
    let mut missing = Vec::new();
    let delivered = shared.engine.lock().await.group.delivered();
    for (prefix, scan, cap) in [(MESSAGE_PREFIX, Scan::All, MAX_MESSAGE_BYTES), (BUNDLE_PREFIX, Scan::OwnKeys, MAX_BUNDLE_BYTES)] {
        for entry in scan_prefix(&shared.doc, prefix, scan).await? {
            let hash = entry.content_hash();
            let len = entry.content_len();
            if len == 0 || len > cap {
                continue;
            }
            if prefix == MESSAGE_PREFIX {
                let Some(seq) = message_seq(&entry) else { continue };
                if delivered.get(&member_of(entry.author())).is_some_and(|count| seq < *count) {
                    continue;
                }
            }
            present.insert((hash, len));
            let id = (entry.author(), entry.key().to_vec(), hash);
            if known.contains(&id) || refused.contains(&(hash, len)) {
                present_ids.insert(id);
                continue;
            }
            if complete(&shared.blobs, &entry, cap).await {
                retries.remove(&(hash, len));
                known.insert(id.clone());
                present_ids.insert(id);
                let item = if prefix == MESSAGE_PREFIX { Input::Message(entry) } else { Input::Bundle(entry) };
                if input.send(item).is_err() {
                    return Ok(());
                }
                continue;
            }
            present_ids.insert(id);
            let retry = retries.entry((hash, len)).or_insert(Retry { attempts: 0, next: now, first: now });
            if retry.next <= now {
                missing.push((prefix, retry.first, entry));
            }
        }
    }
    known.retain(|id| present_ids.contains(id));
    refused.retain(|key| present.contains(key));
    retries.retain(|key, _| present.contains(key));
    if missing.is_empty() {
        return Ok(());
    }
    let mut peers: Vec<EndpointId> = lock(&shared.peers).clone();
    for peer in shared.doc.get_sync_peers().await?.unwrap_or_default().iter() {
        if let Ok(peer) = EndpointId::from_bytes(peer)
            && !peers.contains(&peer)
        {
            peers.push(peer);
        }
    }
    if peers.is_empty() {
        return Ok(());
    }
    let (admin, members) = {
        let engine = shared.engine.lock().await;
        (engine.group.admin(), engine.group.members().unwrap_or_default())
    };
    missing.sort_by_key(|(_, first, _)| *first);
    let mut turns: HashMap<AuthorId, usize> = HashMap::new();
    let mut ranked: Vec<_> = missing
        .into_iter()
        .map(|(prefix, first, entry)| {
            let member = member_of(entry.author());
            let class = if member == admin {
                0
            } else if members.contains(&member) {
                1
            } else {
                2
            };
            let turn = turns.entry(entry.author()).or_default();
            *turn += 1;
            ((class, *turn, first), prefix, entry)
        })
        .collect();
    ranked.sort_by_key(|(order, _, _)| *order);
    ranked.truncate(FETCH_BATCH);
    let downloads = ranked.into_iter().map(|(_, prefix, entry)| {
        let blobs = shared.blobs.clone();
        let downloader = downloader.clone();
        let peers = peers.clone();
        async move {
            let fetched = fetch_one(blobs, downloader, peers, &entry).await;
            (prefix, entry, fetched)
        }
    });
    for (prefix, entry, fetched) in n0_future::join_all(downloads).await {
        let key = (entry.content_hash(), entry.content_len());
        match fetched {
            Fetched::Done => {
                let cap = if prefix == MESSAGE_PREFIX { MAX_MESSAGE_BYTES } else { MAX_BUNDLE_BYTES };
                if !complete(&shared.blobs, &entry, cap).await {
                    continue;
                }
            }
            Fetched::Refused => {
                refused.insert(key);
                retries.remove(&key);
                continue;
            }
            Fetched::Failed => {
                if let Some(retry) = retries.get_mut(&key) {
                    retry.attempts = retry.attempts.saturating_add(1);
                    retry.next = Instant::now() + FETCH_INTERVAL.saturating_mul(1 << retry.attempts.min(16)).min(FETCH_MAX_BACKOFF);
                }
                continue;
            }
        }
        known.insert((entry.author(), entry.key().to_vec(), key.0));
        retries.remove(&key);
        let item = if prefix == MESSAGE_PREFIX { Input::Message(entry) } else { Input::Bundle(entry) };
        if input.send(item).is_err() {
            return Ok(());
        }
    }
    Ok(())
}

fn outgoing(message: &FsMessage) -> Result<(u64, Vec<u8>)> {
    Ok((message.seq, postcard::to_allocvec(message)?))
}

impl Shared {
    async fn local(&self, engine: &mut Engine, op: impl FnOnce(&mut FsGroup) -> Result<FsMessage>) -> Result<FsMessage> {
        self.local_echoed(engine, op, |_, _| None).await
    }

    async fn local_echoed(
        &self,
        engine: &mut Engine,
        op: impl FnOnce(&mut FsGroup) -> Result<FsMessage>,
        echo: impl FnOnce(&FsMessage, &FsGroup) -> Option<FsEvent>,
    ) -> Result<FsMessage> {
        engine.check()?;
        let message = op(&mut engine.group)?;
        engine.outbox.push(outgoing(&message)?);
        if let Some(event) = echo(&message, &engine.group) {
            let tag = engine.next_tag;
            engine.next_tag += 1;
            engine.inbox.push((tag, StoredEvent::keep(event)));
        }
        self.persist(engine).await?;
        if let Err(e) = self.flush(engine).await {
            if engine.halted.is_some() {
                return Err(e);
            }
            eprintln!("[fs group] publishing later: {e:#}");
        }
        Ok(message)
    }

    async fn save(&self, engine: &mut Engine) -> Result<()> {
        let group = engine.group.backup()?;
        let stored = StoredRef {
            group: &group,
            outbox: &engine.outbox,
            inbox: &engine.inbox,
            next_tag: engine.next_tag,
            published: &engine.published,
        };
        let size = postcard::serialize_with_flavor(&stored, postcard::ser_flavors::Size::default())?;
        let mut plaintext = Zeroizing::new(vec![0u8; size]);
        let used = postcard::to_slice(&stored, &mut plaintext)?.len();
        let sealed = crypto::encrypt(&self.key, &plaintext[..used], &self.aad)?;
        engine.generation += 1;
        engine.unsaved = true;
        let generation = engine.generation;
        let lease = self.lease.clone();
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || {
            let mut written = lock(&lease.written);
            if generation > *written {
                *written = generation;
                atomic_write(&path, &sealed)?;
            }
            anyhow::Ok(())
        })
        .await??;
        engine.unsaved = false;
        Ok(())
    }

    async fn resave(&self, engine: &mut Engine) -> Result<()> {
        if engine.unsaved {
            self.persist(engine).await?;
        }
        Ok(())
    }

    async fn own_hash(&self, key: &str) -> Result<Option<Hash>> {
        let entries = self.doc.get_many(Query::author(self.author).key_exact(key)).await?;
        let mut entries = std::pin::pin!(entries);
        let mut found = None;
        while let Some(entry) = entries.next().await {
            found = Some(entry?.content_hash());
        }
        Ok(found)
    }

    async fn persist(&self, engine: &mut Engine) -> Result<()> {
        let Err(e) = self.save(engine).await else { return Ok(()) };
        match load(&self.path, &self.key, &self.aad, member_of(self.author)).await {
            Ok(Some(saved)) => {
                engine.group = saved.group;
                engine.outbox = saved.outbox;
                engine.inbox = saved.inbox;
                engine.next_tag = saved.next_tag;
                engine.published = saved.published;
                engine.owed_refeed = true;
                engine.unsaved = true;
            }
            Ok(None) => engine.halted = Some(format!("state not saved ({e:#}) and the saved state is gone")),
            Err(reload) => engine.halted = Some(format!("state not saved ({e:#}) and not reloaded ({reload:#})")),
        }
        Err(e)
    }

    fn emit(&self, engine: &mut Engine) {
        for (tag, stored) in &engine.inbox {
            if *tag >= engine.emitted {
                let _ = self.events.send(Delivery { tag: *tag, event: stored.event() });
            }
        }
        engine.emitted = engine.next_tag;
    }

    async fn flush(&self, engine: &mut Engine) -> Result<()> {
        self.resave(engine).await?;
        self.emit(engine);
        if engine.outbox.is_empty() || engine.halted.is_some() {
            return Ok(());
        }
        let mut published = Vec::new();
        for (seq, bytes) in &engine.outbox {
            let hash = Hash::new(bytes);
            engine.published.insert(*seq, hash);
            published.push((message_key(self.author, *seq), hash, bytes.clone()));
        }
        while engine.published.len() > PUBLISHED_WINDOW {
            engine.published.pop_first();
        }
        for (key, _, bytes) in &published {
            self.doc.set_bytes(self.author, key.clone(), bytes.clone()).await?;
        }
        for (key, hash, _) in published {
            match self.own_hash(&key).await? {
                Some(found) if found == hash => {}
                Some(_) => {
                    let reason = format!("another copy of this member's state published a different {key}");
                    engine.halted = Some(reason.clone());
                    bail!(reason);
                }
                None => bail!("{key} is not in the doc after publishing it"),
            }
        }
        self.blobs.sync_db().await?;
        engine.outbox.clear();
        self.persist(engine).await
    }

    async fn on_tick(&self, engine: &mut Engine) -> Result<()> {
        if let Err(e) = self.renew(engine).await {
            eprintln!("[fs group] key bundle not renewed yet: {e:#}");
        }
        if engine.owed_refeed {
            return self.absorb(engine, Received::default()).await;
        }
        self.flush(engine).await
    }

    async fn on_message(&self, engine: &mut Engine, entry: &Entry) -> Result<()> {
        if entry.author() == self.author {
            self.check_own_message(engine, entry);
            return Ok(());
        }
        let received = match message_seq(entry).and_then(|seq| engine.group.skip_delivered(member_of(entry.author()), seq)) {
            Some(refeed) => Received { refeed, ..Received::default() },
            None => {
                #[cfg(test)]
                self.reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(message) = read_message(&self.blobs, entry).await else { return Ok(()) };
                engine.group.receive(&message)?
            }
        };
        if received.events.is_empty() && received.outgoing.is_empty() && !received.refeed && !engine.owed_refeed {
            return Ok(());
        }
        self.absorb(engine, received).await
    }

    fn check_own_message(&self, engine: &mut Engine, entry: &Entry) {
        let Some(seq) = message_seq(entry) else { return };
        let foreign = seq >= engine.group.next_seq() || engine.published.get(&seq).is_some_and(|hash| *hash != entry.content_hash());
        if foreign && engine.halted.is_none() {
            engine.halted = Some(format!("another copy of this member's state published {}", String::from_utf8_lossy(entry.key())));
        }
    }

    async fn on_bundle(&self, engine: &mut Engine, entry: &Entry) -> Result<()> {
        if entry.author() != self.author && engine.group.my_id() != engine.group.admin() {
            return Ok(());
        }
        let found = read_bundle(&self.blobs, entry).await;
        if entry.author() == self.author {
            let current = engine.group.bundle();
            if entry.content_hash() != bundle_hash(current)?
                && !found.is_some_and(|(_, bundle)| is_stale(&bundle, current))
                && engine.halted.is_none()
            {
                engine.halted = Some("another copy of this member published a different key bundle".to_string());
            }
            return Ok(());
        }
        let Some((member, bundle)) = found else { return Ok(()) };
        if !engine.group.members()?.contains(&member) || engine.group.latest_bundle(member).as_ref() == Some(&bundle) {
            return Ok(());
        }
        let received = engine.group.register_bundle(member, bundle)?;
        if received.events.is_empty() && received.outgoing.is_empty() && !received.refeed && !engine.owed_refeed {
            return Ok(());
        }
        self.absorb(engine, received).await
    }

    async fn renew(&self, engine: &mut Engine) -> Result<()> {
        if engine.halted.is_some() || engine.unsaved {
            return Ok(());
        }
        if engine.group.bundle_expires_within(RENEW_BEFORE.as_secs()) {
            engine.group.renew_bundle()?;
            self.persist(engine).await?;
        }
        self.publish_bundle(engine).await
    }

    async fn publish_bundle(&self, engine: &Engine) -> Result<()> {
        let bundle = postcard::to_allocvec(engine.group.bundle())?;
        let hash = Hash::new(&bundle);
        let key = bundle_key(self.author);
        let stored = matches!(self.blobs.blobs().status(hash).await?, BlobStatus::Complete { .. });
        if stored && self.own_hash(&key).await? == Some(hash) {
            return Ok(());
        }
        if !stale_own_bundle(&self.doc, &self.blobs, self.author, engine.group.bundle()).await? && self.own_hash(&key).await?.is_some_and(|found| found != hash) {
            bail!("the doc holds another key bundle of this member");
        }
        self.doc.set_bytes(self.author, key.clone(), bundle).await?;
        if self.own_hash(&key).await? != Some(hash) {
            bail!("the key bundle of this member is not in the doc after publishing it");
        }
        self.blobs.sync_db().await?;
        Ok(())
    }

    async fn absorb(&self, engine: &mut Engine, mut received: Received) -> Result<()> {
        received.refeed |= std::mem::take(&mut engine.owed_refeed);
        for _ in 0..MAX_REFEED_ROUNDS {
            self.settle(engine, &mut received).await?;
            if !received.refeed {
                return Ok(());
            }
            received = Received::default();
            let entries = match scan_prefix(&self.doc, MESSAGE_PREFIX, Scan::All).await {
                Ok(entries) => entries,
                Err(e) => {
                    engine.owed_refeed = true;
                    return Err(e);
                }
            };
            for entry in entries {
                if entry.author() == self.author {
                    continue;
                }
                if let Some(refeed) = message_seq(&entry).and_then(|seq| engine.group.skip_delivered(member_of(entry.author()), seq)) {
                    received.refeed |= refeed;
                    continue;
                }
                #[cfg(test)]
                self.reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                let Some(message) = read_message(&self.blobs, &entry).await else { continue };
                match engine.group.receive(&message) {
                    Ok(mut more) => {
                        received.events.append(&mut more.events);
                        received.outgoing.append(&mut more.outgoing);
                        received.refeed |= more.refeed;
                    }
                    Err(e) => eprintln!("[fs group] {e:#}"),
                }
            }
        }
        engine.owed_refeed = received.refeed;
        self.settle(engine, &mut received).await
    }

    async fn settle(&self, engine: &mut Engine, received: &mut Received) -> Result<()> {
        for event in received.events.drain(..) {
            let tag = engine.next_tag;
            engine.next_tag += 1;
            engine.inbox.push((tag, StoredEvent::keep(event)));
        }
        for message in received.outgoing.drain(..) {
            engine.outbox.push(outgoing(&message)?);
        }
        self.persist(engine).await?;
        self.emit(engine);
        if let Err(e) = self.flush(engine).await {
            eprintln!("[fs group] publishing later: {e:#}");
        }
        Ok(())
    }
}
