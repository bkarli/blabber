mod dgm;
mod keys;
mod orderer;
mod transport;
mod types;
#[cfg(test)]
#[path = "../unit_tests/fs_group.rs"]
mod tests;
#[cfg(test)]
#[path = "../unit_tests/fs_group/transport_tests.rs"]
mod transport_tests;

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail};
use p2panda_encryption::Rng;
use p2panda_encryption::crypto::x25519::SecretKey;
use p2panda_encryption::key_bundle::{Lifetime, LongTermKeyBundle};
use p2panda_encryption::key_manager::KeyManager;
use p2panda_encryption::key_registry::{KeyRegistry, KeyRegistryState};
use p2panda_encryption::message_scheme::dcgka::DcgkaError;
use p2panda_encryption::message_scheme::group::GroupConfig;
use p2panda_encryption::message_scheme::{ControlMessage, GroupError, GroupEvent, GroupOutput, GroupState, MessageGroup};
use p2panda_encryption::traits::{KeyBundle, PreKeyManager};
use serde::{Deserialize, Serialize};
use zeroize::Zeroizing;

use dgm::{Dgm, DgmState};
use keys::{Keys, Kmg, Pki, PkiHandle, SharedRegistry, lock};
use orderer::{Orderer, OrdererHandle, OrdererState, SharedOrderer};
pub(crate) use types::{FsContent, FsMessage, MemberId, MessageId};
pub(crate) use transport::{Delivery, FsSetup, FsTransport, seed};

type State = GroupState<MemberId, MessageId, Pki, Dgm, Kmg, Orderer>;
type Group = MessageGroup<MemberId, MessageId, Pki, Dgm, Kmg, Orderer>;
type Output = GroupOutput<MemberId, MessageId, Dgm, Orderer>;
type Error = GroupError<MemberId, MessageId, Pki, Dgm, Kmg, Orderer>;
type RegistryState = KeyRegistryState<MemberId>;

pub(crate) enum FsEvent {
    Message { id: MessageId, sender: MemberId, plaintext: Zeroizing<Vec<u8>>, by_admin: bool },
    AdminChanged { admin: MemberId },
    MembersChanged { added: Vec<MemberId>, removed: Vec<MemberId> },
    RemovedOurselves,
    Dropped { id: MessageId, reason: String },
    BundleRefused { member: MemberId, reason: String },
}

impl fmt::Debug for FsEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Message { id, sender, plaintext, by_admin } => f
                .debug_struct("Message")
                .field("id", id)
                .field("sender", sender)
                .field("plaintext", &format_args!("{} bytes", plaintext.len()))
                .field("by_admin", by_admin)
                .finish(),
            Self::AdminChanged { admin } => f.debug_struct("AdminChanged").field("admin", admin).finish(),
            Self::MembersChanged { added, removed } => {
                f.debug_struct("MembersChanged").field("added", added).field("removed", removed).finish()
            }
            Self::RemovedOurselves => f.write_str("RemovedOurselves"),
            Self::Dropped { id, reason } => f.debug_struct("Dropped").field("id", id).field("reason", reason).finish(),
            Self::BundleRefused { member, reason } => {
                f.debug_struct("BundleRefused").field("member", member).field("reason", reason).finish()
            }
        }
    }
}

#[derive(Debug, Default)]
pub(crate) struct Received {
    pub(crate) events: Vec<FsEvent>,
    pub(crate) outgoing: Vec<FsMessage>,
    pub(crate) refeed: bool,
}

#[derive(Serialize)]
struct SnapshotRef<'a> {
    my_id: MemberId,
    admin: MemberId,
    admins: &'a [MemberId],
    ever: &'a BTreeSet<MemberId>,
    bundle: &'a LongTermKeyBundle,
    removed: bool,
    registry: &'a RegistryState,
    orderer: &'a OrdererState,
    group: &'a State,
}

#[derive(Deserialize)]
struct Snapshot {
    my_id: MemberId,
    admin: MemberId,
    admins: Vec<MemberId>,
    ever: BTreeSet<MemberId>,
    bundle: LongTermKeyBundle,
    removed: bool,
    registry: RegistryState,
    orderer: OrdererState,
    group: State,
}

pub(crate) struct FsGroup {
    my_id: MemberId,
    admin: MemberId,
    admins: Vec<MemberId>,
    ever: BTreeSet<MemberId>,
    bundle: LongTermKeyBundle,
    state: Option<State>,
    registry: SharedRegistry,
    orderer: SharedOrderer,
    removed: bool,
    rng: Rng,
}

#[cfg(test)]
thread_local! {
    pub(crate) static TEST_LIFETIME: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

fn bundle_lifetime() -> Lifetime {
    #[cfg(test)]
    if let Some(seconds) = TEST_LIFETIME.with(std::cell::Cell::get) {
        return Lifetime::new(seconds);
    }
    Lifetime::default()
}

fn is_retryable(error: &Error) -> bool {
    matches!(
        error,
        GroupError::Dcgka(
            DcgkaError::MissingPreKeys(_)
                | DcgkaError::MissingIdentityKey(_)
                | DcgkaError::PreKeyRegistry(_)
                | DcgkaError::IdentityRegistry(_)
        )
    )
}

impl FsGroup {
    pub(crate) fn new(my_id: MemberId, admin: MemberId) -> Result<Self> {
        let rng = Rng::default();
        let secret = SecretKey::from_rng(&rng).map_err(|e| anyhow!("identity key: {e}"))?;
        let keys = KeyManager::init(&secret).map_err(|e| anyhow!("key manager: {e}"))?;
        let keys = KeyManager::rotate_prekey(keys, bundle_lifetime(), &rng).map_err(|e| anyhow!("prekey: {e}"))?;
        let bundle = KeyManager::prekey_bundle(&keys).map_err(|e| anyhow!("prekey bundle: {e}"))?;
        let registry: SharedRegistry = Arc::new(Mutex::new(KeyRegistry::init()));
        keys::register_bundle(&registry, my_id, bundle.clone()).map_err(|e| anyhow!("{e}"))?;
        let orderer: SharedOrderer = Arc::new(Mutex::new(OrdererState::new(my_id, admin)));
        let state = Group::init(
            my_id,
            Keys::new(keys),
            PkiHandle(registry.clone()),
            DgmState::new(my_id),
            OrdererHandle(orderer.clone()),
            GroupConfig::default(),
        );
        Ok(Self {
            my_id,
            admin,
            admins: vec![admin],
            ever: BTreeSet::from([my_id, admin]),
            bundle,
            state: Some(state),
            registry,
            orderer,
            removed: false,
            rng,
        })
    }

    pub(crate) fn my_id(&self) -> MemberId {
        self.my_id
    }

    pub(crate) fn bundle(&self) -> &LongTermKeyBundle {
        &self.bundle
    }

    pub(crate) fn is_welcomed(&self) -> bool {
        lock(&self.orderer).is_welcomed()
    }

    pub(crate) fn bundle_expires_within(&self, seconds: u64) -> bool {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|elapsed| elapsed.as_secs()).unwrap_or(u64::MAX);
        self.bundle.lifetime().not_after() <= now.saturating_add(seconds)
    }

    pub(crate) fn renew_bundle(&mut self) -> Result<()> {
        let before = self.to_bytes()?;
        let renewed: Rc<RefCell<Option<LongTermKeyBundle>>> = Rc::default();
        let slot = renewed.clone();
        let next = bundle_lifetime();
        let current = *self.bundle.lifetime();
        let lifetime = if next.not_after() > current.not_after() {
            next
        } else {
            Lifetime::from_range(next.not_before(), current.not_after().saturating_add(1))
        };
        Keys::patching(
            move |state| {
                let rng = Rng::default();
                let state = KeyManager::rotate_prekey(state, lifetime, &rng).map_err(|e| e.to_string())?;
                *slot.borrow_mut() = Some(KeyManager::prekey_bundle(&state).map_err(|e| e.to_string())?);
                Ok(state)
            },
            || self.restore(&before),
        )?;
        let Some(bundle) = renewed.take().filter(|bundle| *bundle != self.bundle) else {
            self.restore(&before)?;
            bail!("the key state was not renewed");
        };
        if let Err(e) = keys::register_bundle(&self.registry, self.my_id, bundle.clone()) {
            self.restore(&before)?;
            bail!("{e}");
        }
        self.bundle = bundle;
        Ok(())
    }

    pub(crate) fn latest_bundle(&self, member: MemberId) -> Option<LongTermKeyBundle> {
        keys::latest_bundle(&self.registry, &member)
    }

    pub(crate) fn delivered(&self) -> BTreeMap<MemberId, u64> {
        lock(&self.orderer).delivered_counts(self.my_id)
    }

    pub(crate) fn skip_delivered(&mut self, sender: MemberId, seq: u64) -> Option<bool> {
        let mut orderer = lock(&self.orderer);
        (sender != self.my_id && orderer.is_welcomed() && seq < orderer.delivered_count(sender)).then(|| orderer.take_refeed())
    }

    pub(crate) fn next_seq(&self) -> u64 {
        lock(&self.orderer).next_seq()
    }

    pub(crate) fn register_bundle(&mut self, member: MemberId, bundle: LongTermKeyBundle) -> Result<Received> {
        self.atomically(|group, received| {
            keys::register_bundle(&group.registry, member, bundle).map_err(|e| anyhow!("{e}"))?;
            if !group.is_welcomed() && lock(&group.orderer).take_awaiting_key() {
                received.refeed = true;
            }
            group.drain(received)
        })
    }

    pub(crate) fn members(&self) -> Result<Vec<MemberId>> {
        let state = self.state.as_ref().context("group state missing")?;
        let mut members: Vec<MemberId> = Group::members(state).map_err(|e| anyhow!("{e}"))?.into_iter().collect();
        members.sort();
        Ok(members)
    }

    pub(crate) fn admin(&self) -> MemberId {
        self.admin
    }

    pub(crate) fn admin_confirmed(&self) -> bool {
        self.admin == self.my_id || lock(&self.orderer).successor_confirmed(self.my_id)
    }

    pub(crate) fn admins(&self) -> &[MemberId] {
        &self.admins
    }

    pub(crate) fn handover(&mut self, to: MemberId) -> Result<FsMessage> {
        self.check_handover(to)?;
        let message = lock(&self.orderer).next_message(FsContent::Handover { to });
        self.switch_admin(to, message.seq + 1, &mut Received::default());
        Ok(message)
    }

    pub(crate) fn check_handover(&self, to: MemberId) -> Result<()> {
        self.require_admin("hands over the admin role")?;
        if self.removed {
            bail!("we were removed from this group");
        }
        if to == self.my_id {
            bail!("{to} cannot become the admin");
        }
        if !self.members()?.contains(&to) {
            bail!("{to} is not a member");
        }
        Ok(())
    }

    fn switch_admin(&mut self, to: MemberId, since: u64, received: &mut Received) {
        lock(&self.orderer).hand_over(to, since);
        self.admin = to;
        self.admins.push(to);
        if to == self.my_id {
            let known: Vec<MemberId> = lock(&self.orderer).known().iter().copied().collect();
            self.ever.extend(known);
            self.ever.extend(self.members().unwrap_or_default());
        }
        received.events.push(FsEvent::AdminChanged { admin: to });
    }

    fn by_admin(&self, message: &FsMessage) -> bool {
        lock(&self.orderer).by_admin(message)
    }

    pub(crate) fn was_added(&self, member: MemberId) -> bool {
        self.ever.contains(&member)
    }

    fn require_admin(&self, what: &str) -> Result<()> {
        if self.my_id != self.admin {
            bail!("only the admin {what}");
        }
        Ok(())
    }

    pub(crate) fn create(&mut self) -> Result<FsMessage> {
        self.require_admin("creates the group")?;
        let me = self.my_id;
        self.local(|state, rng| Group::create(state, vec![me], rng))
    }

    pub(crate) fn add(&mut self, member: MemberId) -> Result<FsMessage> {
        self.require_admin("changes the membership")?;
        if self.ever.contains(&member) {
            bail!("{member} was a member before and cannot be added again");
        }
        let attached = self.attached(Some(member));
        let mut message = self.local(|state, rng| Group::add(state, member, rng))?;
        if let FsContent::Control { bundles, .. } = &mut message.content {
            *bundles = attached;
        }
        self.ever.insert(member);
        lock(&self.orderer).learn([member]);
        Ok(message)
    }

    pub(crate) fn remove(&mut self, member: MemberId) -> Result<FsMessage> {
        self.require_admin("changes the membership")?;
        if member == self.admin {
            bail!("the admin cannot remove itself");
        }
        self.local(|state, rng| Group::remove(state, member, rng))
    }

    pub(crate) fn update(&mut self) -> Result<FsMessage> {
        self.require_admin("rotates keys")?;
        let attached = self.attached(None);
        let mut message = self.local(Group::update)?;
        if let FsContent::Control { bundles, .. } = &mut message.content {
            *bundles = attached;
        }
        Ok(message)
    }

    fn attached(&self, newcomer: Option<MemberId>) -> Vec<(MemberId, LongTermKeyBundle)> {
        self.ever
            .iter()
            .chain(newcomer.as_ref())
            .filter_map(|id| keys::latest_bundle(&self.registry, id).map(|bundle| (*id, bundle)))
            .collect()
    }

    pub(crate) fn send(&mut self, plaintext: &[u8]) -> Result<FsMessage> {
        self.local(|state, _| Group::send(state, plaintext))
    }

    pub(crate) fn receive(&mut self, message: &FsMessage) -> Result<Received> {
        if message.sender == self.my_id {
            return Ok(Received::default());
        }
        let mut notices = Vec::new();
        let mut received = if self.is_welcomed() {
            if !lock(&self.orderer).is_new(message) {
                return Ok(Received { refeed: lock(&self.orderer).take_refeed(), ..Received::default() });
            }
            let registered = !lock(&self.orderer).has_pending_handover(message.sender) && self.vouch(message, &mut notices);
            if lock(&self.orderer).queue(message) || registered {
                self.atomically(|group, received| group.drain(received))?
            } else {
                Received { refeed: lock(&self.orderer).take_refeed(), ..Received::default() }
            }
        } else {
            let grew = lock(&self.orderer).hear(message);
            let hops = if self.welcomes_us(message) { lock(&self.orderer).welcome_hops(message) } else { None };
            let Some(hops) = hops else {
                return Ok(Received { refeed: grew, ..Received::default() });
            };
            self.atomically(|group, received| {
                for (to, since) in hops {
                    group.switch_admin(to, since, received);
                }
                group.vouch(message, &mut received.events);
                group.join(message, received)?;
                group.drain(received)
            })?
        };
        notices.append(&mut received.events);
        received.events = notices;
        Ok(received)
    }

    fn vouch(&mut self, message: &FsMessage, notices: &mut Vec<FsEvent>) -> bool {
        if !self.by_admin(message) {
            return false;
        }
        let FsContent::Control { bundles, .. } = &message.content else { return false };
        let mut registered = false;
        for (member, bundle) in bundles {
            if *member == self.my_id {
                continue;
            }
            let before = keys::latest_bundle(&self.registry, member);
            match keys::register_bundle(&self.registry, *member, bundle.clone()) {
                Ok(()) => registered |= keys::latest_bundle(&self.registry, member) != before,
                Err(e) => notices.push(FsEvent::BundleRefused { member: *member, reason: e.to_string() }),
            }
        }
        lock(&self.orderer).learn(bundles.iter().map(|(member, _)| *member));
        registered
    }

    pub(crate) fn to_bytes(&self) -> Result<Zeroizing<Vec<u8>>> {
        let state = self.state.as_ref().context("group state missing")?;
        let registry = lock(&self.registry);
        let orderer = lock(&self.orderer);
        let snapshot = SnapshotRef {
            my_id: self.my_id,
            admin: self.admin,
            admins: &self.admins,
            ever: &self.ever,
            bundle: &self.bundle,
            removed: self.removed,
            registry: &registry,
            orderer: &orderer,
            group: state,
        };
        let size = postcard::serialize_with_flavor(&snapshot, postcard::ser_flavors::Size::default())?;
        let mut bytes = Zeroizing::new(vec![0u8; size]);
        let used = postcard::to_slice(&snapshot, &mut bytes)?.len();
        bytes.truncate(used);
        Ok(bytes)
    }

    pub(crate) fn from_bytes(my_id: MemberId, bytes: &[u8]) -> Result<Self> {
        let registry: SharedRegistry = Arc::new(Mutex::new(KeyRegistry::init()));
        let orderer: SharedOrderer = Arc::new(Mutex::new(OrdererState::new(my_id, my_id)));
        let snapshot = Self::decode(bytes, &registry, &orderer)?;
        if snapshot.my_id != my_id {
            bail!("stored group state belongs to {}, not {my_id}", snapshot.my_id);
        }
        *lock(&registry) = snapshot.registry;
        *lock(&orderer) = snapshot.orderer;
        Ok(Self {
            my_id,
            admin: snapshot.admin,
            admins: snapshot.admins,
            ever: snapshot.ever,
            bundle: snapshot.bundle,
            state: Some(snapshot.group),
            registry,
            orderer,
            removed: snapshot.removed,
            rng: Rng::default(),
        })
    }

    fn decode(bytes: &[u8], registry: &SharedRegistry, orderer: &SharedOrderer) -> Result<Snapshot> {
        PkiHandle::restoring(registry.clone(), || {
            OrdererHandle::restoring(orderer.clone(), || postcard::from_bytes::<Snapshot>(bytes))
        })
        .context("decoding group state")
    }

    fn restore(&mut self, bytes: &[u8]) -> Result<()> {
        let snapshot = Self::decode(bytes, &self.registry, &self.orderer)?;
        *lock(&self.registry) = snapshot.registry;
        *lock(&self.orderer) = snapshot.orderer;
        self.admin = snapshot.admin;
        self.admins = snapshot.admins;
        self.ever = snapshot.ever;
        self.bundle = snapshot.bundle;
        self.state = Some(snapshot.group);
        self.removed = snapshot.removed;
        Ok(())
    }

    pub(crate) fn backup(&self) -> Result<Zeroizing<Vec<u8>>> {
        let pending = lock(&self.orderer).take_pending();
        let bytes = self.to_bytes();
        lock(&self.orderer).put_pending(pending);
        bytes
    }

    fn rollback(&mut self, backup: &[u8]) -> Result<()> {
        let pending = lock(&self.orderer).take_pending();
        let result = self.restore(backup);
        lock(&self.orderer).put_pending(pending);
        result
    }

    fn atomically(&mut self, f: impl FnOnce(&mut Self, &mut Received) -> Result<()>) -> Result<Received> {
        let backup = self.backup()?;
        let mut received = Received::default();
        let was_welcomed = self.is_welcomed();
        let progress = lock(&self.orderer).progress();
        match f(self, &mut received) {
            Ok(()) => {
                if !was_welcomed && self.is_welcomed() {
                    received.refeed = true;
                }
                if lock(&self.orderer).take_refeed() {
                    received.refeed = true;
                }
                Ok(received)
            }
            Err(e) => {
                let advanced = lock(&self.orderer).progress() != progress;
                self.rollback(&backup)?;
                if advanced {
                    lock(&self.orderer).request_refeed();
                }
                Err(e)
            }
        }
    }

    fn welcomes_us(&self, message: &FsMessage) -> bool {
        match &message.content {
            FsContent::Control { control: ControlMessage::Create { initial_members }, .. } => {
                initial_members.contains(&self.my_id)
            }
            FsContent::Control { control: ControlMessage::Add { added }, .. } => *added == self.my_id,
            _ => false,
        }
    }

    fn join(&mut self, message: &FsMessage, received: &mut Received) -> Result<()> {
        let backup = self.backup()?;
        let state = self.state.take().context("group state missing")?;
        let rng = &self.rng;
        match catch_unwind(AssertUnwindSafe(|| Group::receive(state, message, rng))) {
            Ok(Ok((state, output))) => {
                self.state = Some(state);
                self.collect(output, received, true)?;
                let members = self.members()?;
                lock(&self.orderer).learn(members);
                Ok(())
            }
            Ok(Err(e)) => {
                self.rollback(&backup)?;
                if is_retryable(&e) {
                    lock(&self.orderer).await_key();
                }
                received.events.push(FsEvent::Dropped { id: message.id(), reason: e.to_string() });
                Ok(())
            }
            Err(_) => {
                self.rollback(&backup)?;
                received.events.push(FsEvent::Dropped { id: message.id(), reason: "welcome panicked".into() });
                Ok(())
            }
        }
    }

    fn rejection(&self, message: &FsMessage) -> Result<Option<&'static str>> {
        Ok(match &message.content {
            FsContent::Control { control: ControlMessage::Create { .. }, .. } => Some("create after the group exists"),
            FsContent::Control { control: ControlMessage::Add { added }, .. } if *added == self.my_id => {
                Some("we are already in the group")
            }
            FsContent::Control { control: ControlMessage::Add { .. } | ControlMessage::Remove { .. }, .. }
                if !self.by_admin(message) =>
            {
                Some("only the admin changes the membership")
            }
            FsContent::Control { control: ControlMessage::Update, .. } if !self.by_admin(message) => {
                Some("only the admin rotates keys")
            }
            _ if !self.by_admin(message) && message.clock.len() > 2 => Some("a member's clock names more than two members"),
            FsContent::Handover { .. } if !self.by_admin(message) => Some("only the admin hands over the admin role"),
            FsContent::Handover { to } if *to == message.sender || !self.members()?.contains(to) => {
                Some("the admin role can't go to that member")
            }
            FsContent::Application { .. } if !lock(&self.orderer).is_after_welcome(message) => {
                Some("sent before we joined")
            }
            FsContent::Application { .. } if !self.members()?.contains(&message.sender) => {
                Some("sender is not a member")
            }
            _ => None,
        })
    }

    fn drain(&mut self, received: &mut Received) -> Result<()> {
        let mut waiting: BTreeSet<MessageId> = BTreeSet::new();
        loop {
            let Some(message) = lock(&self.orderer).next_ready(&waiting) else {
                return Ok(());
            };
            let id = message.id();
            if let Some(reason) = self.rejection(&message)? {
                lock(&self.orderer).discard(id);
                received.events.push(FsEvent::Dropped { id, reason: reason.into() });
                continue;
            }
            if let FsContent::Handover { to } = message.content {
                lock(&self.orderer).discard(id);
                self.switch_admin(to, message.seq + 1, received);
                continue;
            }
            let by_admin = self.by_admin(&message);
            if by_admin {
                let mut notices = Vec::new();
                self.vouch(&message, &mut notices);
                received.events.append(&mut notices);
            }
            let backup = self.backup()?;
            lock(&self.orderer).focus(id);
            let state = self.state.take().context("group state missing")?;
            let rng = &self.rng;
            match catch_unwind(AssertUnwindSafe(|| Group::receive(state, &message, rng))) {
                Ok(Ok((state, output))) => {
                    self.state = Some(state);
                    self.collect(output, received, by_admin)?;
                    lock(&self.orderer).discard(id);
                }
                Ok(Err(e)) if is_retryable(&e) => {
                    self.rollback(&backup)?;
                    lock(&self.orderer).put_back(&message);
                    waiting.insert(id);
                }
                Ok(Err(e)) => {
                    self.rollback(&backup)?;
                    lock(&self.orderer).put_back(&message);
                    lock(&self.orderer).discard(id);
                    received.events.push(FsEvent::Dropped { id, reason: e.to_string() });
                }
                Err(_) => {
                    self.rollback(&backup)?;
                    lock(&self.orderer).put_back(&message);
                    lock(&self.orderer).discard(id);
                    received.events.push(FsEvent::Dropped { id, reason: "processing panicked".into() });
                }
            }
        }
    }

    fn collect(&mut self, output: Option<Output>, received: &mut Received, by_admin: bool) -> Result<()> {
        let Some(output) = output else { return Ok(()) };
        for event in output.events {
            match event {
                GroupEvent::Control(message) => received.outgoing.push(message),
                GroupEvent::Application { plaintext, message_id } => received.events.push(FsEvent::Message {
                    id: message_id,
                    sender: message_id.sender,
                    plaintext: Zeroizing::new(plaintext),
                    by_admin,
                }),
                GroupEvent::RemovedOurselves => {
                    if !self.removed {
                        self.removed = true;
                        received.events.push(FsEvent::RemovedOurselves);
                    }
                }
            }
        }
        if !output.added_members.is_empty() || !output.removed_members.is_empty() {
            lock(&self.orderer).learn(output.added_members.iter().copied());
            self.ever.extend(output.added_members.iter().copied());
            let mut added: Vec<MemberId> = output.added_members.into_iter().collect();
            let mut removed: Vec<MemberId> = output.removed_members.into_iter().collect();
            added.sort();
            removed.sort();
            received.events.push(FsEvent::MembersChanged { added, removed });
        }
        Ok(())
    }

    fn local(&mut self, f: impl FnOnce(State, &Rng) -> Result<(State, FsMessage), Error>) -> Result<FsMessage> {
        if self.removed {
            bail!("we were removed from this group");
        }
        let backup = self.backup()?;
        let state = self.state.take().context("group state missing")?;
        let rng = &self.rng;
        match catch_unwind(AssertUnwindSafe(|| f(state, rng))) {
            Ok(Ok((state, message))) => {
                self.state = Some(state);
                Ok(message)
            }
            Ok(Err(e)) => {
                self.rollback(&backup)?;
                Err(anyhow!(e.to_string()))
            }
            Err(_) => {
                self.rollback(&backup)?;
                Err(anyhow!("group operation panicked"))
            }
        }
    }

    #[cfg(test)]
    fn orderer_bytes(&self) -> Result<usize> {
        Ok(postcard::to_allocvec(&*lock(&self.orderer))?.len())
    }

    #[cfg(test)]
    fn has_pending(&self) -> Result<bool> {
        Ok(lock(&self.orderer).has_pending())
    }

    #[cfg(test)]
    fn with_orderer<T>(&self, f: impl FnOnce(&mut OrdererState) -> T) -> Result<T> {
        Ok(f(&mut lock(&self.orderer)))
    }
}
