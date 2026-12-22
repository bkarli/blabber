use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::{Arc, Mutex};

use p2panda_encryption::message_scheme::{ControlMessage, DirectMessage, Generation};
use p2panda_encryption::traits::ForwardSecureOrdering;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::dgm::Dgm;
use super::keys::lock;
use super::types::{FsContent, FsMessage, MemberId, MessageId};

const SENDER_WINDOW: u64 = 1024;

const MAX_HANDOVERS_PER_ADMIN: usize = 64;

fn sender_range(sender: MemberId, from: u64) -> std::ops::RangeInclusive<MessageId> {
    MessageId { sender, seq: from }..=MessageId { sender, seq: u64::MAX }
}

fn handover_to(message: &FsMessage) -> Option<MemberId> {
    match message.content {
        FsContent::Handover { to } => Some(to),
        _ => None,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct OrdererState {
    my_id: MemberId,
    admin: MemberId,
    previous: Option<(MemberId, u64)>,
    next_seq: u64,
    delivered: BTreeMap<MemberId, u64>,
    pending: BTreeMap<MessageId, FsMessage>,
    welcome: Option<FsMessage>,
    successors: Vec<(MemberId, u64)>,
    successor_spoke: bool,
    handovers: BTreeMap<MessageId, FsMessage>,
    focus: Option<MessageId>,
    known: BTreeSet<MemberId>,
    wanted: BTreeMap<MemberId, u64>,
    cooldown: BTreeMap<MemberId, u64>,
    ignored: bool,
    refeed: bool,
    awaiting_key: bool,
}

impl OrdererState {
    pub(crate) fn new(my_id: MemberId, admin: MemberId) -> Self {
        Self {
            my_id,
            admin,
            previous: None,
            next_seq: 0,
            delivered: BTreeMap::new(),
            pending: BTreeMap::new(),
            welcome: None,
            successors: Vec::new(),
            successor_spoke: false,
            handovers: BTreeMap::new(),
            focus: None,
            known: BTreeSet::from([my_id, admin]),
            wanted: BTreeMap::new(),
            cooldown: BTreeMap::new(),
            ignored: false,
            refeed: false,
            awaiting_key: false,
        }
    }

    fn delivered(&self, member: MemberId) -> u64 {
        self.delivered.get(&member).copied().unwrap_or(0)
    }

    fn is_ready(&self, message: &FsMessage) -> bool {
        self.delivered(message.sender) == message.seq
            && (self.by_admin(message) || message.clock.iter().all(|(member, count)| self.delivered(*member) >= *count))
    }

    pub(crate) fn by_admin(&self, message: &FsMessage) -> bool {
        message.sender == self.admin && self.previous.is_none_or(|(previous, since)| message.seen_of(previous) >= since)
    }

    pub(crate) fn hand_over(&mut self, to: MemberId, since: u64) {
        self.previous = Some((self.admin, since));
        self.admin = to;
        self.successor_spoke = false;
        if to == self.my_id && self.welcome.is_some() && !self.successors.iter().any(|(admin, _)| *admin == to) {
            self.successors.push((to, self.next_seq));
        }
    }

    pub(crate) fn has_pending_handover(&self, sender: MemberId) -> bool {
        self.pending.range(MessageId { sender, seq: 0 }..=MessageId { sender, seq: u64::MAX }).any(|(_, message)| handover_to(message).is_some())
    }

    pub(crate) fn successor_confirmed(&self, me: MemberId) -> bool {
        self.previous.is_none_or(|(previous, _)| previous != me) || self.successor_spoke
    }

    pub(crate) fn hear(&mut self, message: &FsMessage) -> bool {
        if handover_to(message).is_none() || self.handovers.contains_key(&message.id()) {
            return false;
        }
        let before = self.chain();
        if message.sender != self.admin && before.iter().all(|(_, _, to)| *to != message.sender) {
            return false;
        }
        let own: Vec<MessageId> = self.handovers.range(sender_range(message.sender, 0)).map(|(id, _)| *id).collect();
        if own.len() >= MAX_HANDOVERS_PER_ADMIN {
            let highest = *own.last().expect("not empty");
            if highest.seq < message.seq {
                return false;
            }
            self.handovers.remove(&highest);
        }
        self.handovers.insert(message.id(), message.clone());
        self.chain() != before
    }

    pub(crate) fn chain(&self) -> Vec<(MemberId, u64, MemberId)> {
        let mut chain: Vec<(MemberId, u64, MemberId)> = Vec::new();
        let mut used: BTreeMap<MemberId, u64> = BTreeMap::new();
        let mut current = self.admin;
        loop {
            let from = used.get(&current).map_or(0, |seq| seq + 1);
            let next = self.handovers.range(sender_range(current, from)).map(|(_, message)| message).find(|message| {
                handover_to(message).is_some_and(|to| to != current)
                    && chain.last().is_none_or(|(previous, seq, _)| message.seen_of(*previous) > *seq)
            });
            let Some(next) = next else { return chain };
            let to = handover_to(next).expect("filtered above");
            used.insert(current, next.seq);
            chain.push((current, next.seq, to));
            current = to;
        }
    }

    pub(crate) fn welcome_hops(&self, message: &FsMessage) -> Option<Vec<(MemberId, u64)>> {
        let chain = self.chain();
        let terms: Vec<MemberId> = std::iter::once(self.admin).chain(chain.iter().map(|(_, _, to)| *to)).collect();
        terms.iter().enumerate().find_map(|(at, admin)| {
            if *admin != message.sender {
                return None;
            }
            if at > 0 {
                let (previous, seq, _) = chain[at - 1];
                if message.seen_of(previous) <= seq {
                    return None;
                }
            }
            if chain.get(at).is_some_and(|(_, seq, _)| message.seq >= *seq) {
                return None;
            }
            if at > 0 && self.admin == *admin && self.previous == Some((chain[at - 1].0, chain[at - 1].1 + 1)) {
                return Some(Vec::new());
            }
            Some(chain[..at].iter().map(|(_, seq, to)| (*to, seq + 1)).collect())
        })
    }

    pub(crate) fn known(&self) -> &BTreeSet<MemberId> {
        &self.known
    }

    pub(crate) fn next_ready(&self, skip: &BTreeSet<MessageId>) -> Option<FsMessage> {
        self.welcome.as_ref()?;
        self.known.iter().find_map(|sender| {
            let id = MessageId { sender: *sender, seq: self.delivered(*sender) };
            self.pending.get(&id).filter(|message| !skip.contains(&id) && self.is_ready(message)).cloned()
        })
    }

    pub(crate) fn is_after_welcome(&self, message: &FsMessage) -> bool {
        self.welcome.as_ref().is_some_and(|welcome| {
            message.seen_of(welcome.sender) > welcome.seq
                || self.successors.iter().any(|(admin, first)| message.seen_of(*admin) > *first)
        })
    }

    pub(crate) fn focus(&mut self, id: MessageId) {
        self.focus = Some(id);
    }

    fn take(&mut self, id: MessageId) -> Option<FsMessage> {
        if !self.pending.get(&id).is_some_and(|message| self.is_ready(message)) {
            return None;
        }
        let message = self.pending.remove(&id)?;
        if self.by_admin(&message) {
            self.successor_spoke = true;
        }
        if self.by_admin(&message)
            && self.welcome.as_ref().is_some_and(|welcome| welcome.sender != message.sender)
            && !self.successors.iter().any(|(admin, _)| *admin == message.sender)
        {
            self.successors.push((message.sender, message.seq));
        }
        self.delivered.insert(message.sender, message.seq + 1);
        Some(message)
    }

    fn take_next(&mut self) -> Option<FsMessage> {
        let id = self.focus.take()?;
        self.take(id)
    }

    pub(crate) fn discard(&mut self, id: MessageId) {
        self.take(id);
    }

    pub(crate) fn learn(&mut self, members: impl IntoIterator<Item = MemberId>) {
        let mut learned = false;
        for member in members {
            learned |= self.known.insert(member);
        }
        if learned && std::mem::take(&mut self.ignored) {
            self.refeed = true;
        }
    }

    pub(crate) fn await_key(&mut self) {
        self.awaiting_key = true;
    }

    pub(crate) fn take_awaiting_key(&mut self) -> bool {
        std::mem::take(&mut self.awaiting_key)
    }

    pub(crate) fn request_refeed(&mut self) {
        self.refeed = true;
    }

    pub(crate) fn progress(&self) -> u64 {
        self.delivered.values().fold(0, |sum, count| sum.wrapping_add(*count))
    }

    pub(crate) fn take_pending(&mut self) -> BTreeMap<MessageId, FsMessage> {
        std::mem::take(&mut self.pending)
    }

    pub(crate) fn put_pending(&mut self, pending: BTreeMap<MessageId, FsMessage>) {
        self.pending = pending;
    }

    pub(crate) fn put_back(&mut self, message: &FsMessage) {
        self.pending.insert(message.id(), message.clone());
    }

    pub(crate) fn next_seq(&self) -> u64 {
        self.next_seq
    }

    pub(crate) fn is_welcomed(&self) -> bool {
        self.welcome.is_some()
    }

    pub(crate) fn delivered_count(&self, member: MemberId) -> u64 {
        self.delivered(member)
    }

    pub(crate) fn delivered_counts(&self, me: MemberId) -> BTreeMap<MemberId, u64> {
        if self.welcome.is_none() {
            return BTreeMap::new();
        }
        self.delivered.iter().filter(|(member, _)| **member != me).map(|(member, count)| (*member, *count)).collect()
    }

    pub(crate) fn take_refeed(&mut self) -> bool {
        let fired: Vec<MemberId> = self
            .wanted
            .iter()
            .filter(|(member, at)| self.delivered(**member) >= **at)
            .map(|(member, _)| *member)
            .collect();
        for member in &fired {
            self.wanted.remove(member);
            self.cooldown.insert(*member, self.delivered(*member).saturating_add(SENDER_WINDOW / 2));
        }
        std::mem::take(&mut self.refeed) || !fired.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn rewind(&mut self, sender: MemberId, seq: u64) {
        self.delivered.insert(sender, seq);
    }

    #[cfg(test)]
    pub(crate) fn pending_ids(&self) -> Vec<MessageId> {
        self.pending.keys().copied().collect()
    }

    #[cfg(test)]
    pub(crate) fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    pub(crate) fn next_message(&mut self, content: FsContent) -> FsMessage {
        let clock = if self.my_id == self.admin {
            self.delivered.iter().filter(|(member, count)| **member != self.my_id && **count > 0).map(|(member, count)| (*member, *count)).collect()
        } else {
            let mut clock: Vec<(MemberId, u64)> = self
                .previous
                .filter(|(previous, _)| *previous != self.my_id)
                .into_iter()
                .chain(Some((self.admin, self.delivered(self.admin))).filter(|(_, count)| *count > 0))
                .collect();
            clock.sort();
            clock
        };
        let message = FsMessage { sender: self.my_id, seq: self.next_seq, clock, content };
        self.next_seq += 1;
        self.delivered.insert(self.my_id, self.next_seq);
        message
    }

    pub(crate) fn is_new(&self, message: &FsMessage) -> bool {
        self.welcome.is_some()
            && message.sender != self.my_id
            && message.seq >= self.delivered(message.sender)
            && !self.pending.contains_key(&message.id())
    }

    fn is_well_formed(&self, message: &FsMessage) -> bool {
        message.clock.windows(2).all(|pair| pair[0].0 < pair[1].0) && message.clock.iter().all(|(member, _)| *member != message.sender)
    }

    pub(crate) fn queue(&mut self, message: &FsMessage) -> bool {
        if !self.is_new(message) {
            return false;
        }
        if !self.known.contains(&message.sender)
            || (!self.by_admin(message) && message.clock.iter().any(|(member, _)| !self.known.contains(member)))
        {
            self.ignored = true;
            return false;
        }
        if !self.is_well_formed(message) {
            return false;
        }
        let delivered = self.delivered(message.sender);
        if message.seq >= delivered.saturating_add(SENDER_WINDOW) {
            let cooldown = self.cooldown.get(&message.sender).copied().unwrap_or(0);
            let at = message.seq.saturating_add(1).saturating_sub(SENDER_WINDOW).max(cooldown);
            let wanted = self.wanted.entry(message.sender).or_insert(at);
            *wanted = (*wanted).min(at);
            return false;
        }
        self.pending.insert(message.id(), message.clone());
        true
    }

    fn set_welcome(&mut self, welcome: &FsMessage) {
        for (member, count) in &welcome.clock {
            let delivered = self.delivered.entry(*member).or_insert(0);
            *delivered = (*delivered).max(*count);
        }
        let delivered = self.delivered.entry(welcome.sender).or_insert(0);
        *delivered = (*delivered).max(welcome.seq.saturating_add(1));
        let delivered = self.delivered.clone();
        self.pending
            .retain(|id, _| id.seq >= delivered.get(&id.sender).copied().unwrap_or(0));
        self.welcome = Some(welcome.clone());
        self.handovers.clear();
        self.learn(std::iter::once(welcome.sender).chain(welcome.clock.iter().map(|(member, _)| *member)));
    }
}

thread_local! {
    static RESTORING: RefCell<Option<SharedOrderer>> = const { RefCell::new(None) };
}

pub(crate) type SharedOrderer = Arc<Mutex<OrdererState>>;

struct Restore(Option<SharedOrderer>);

impl Drop for Restore {
    fn drop(&mut self) {
        let previous = self.0.take();
        RESTORING.with(|slot| *slot.borrow_mut() = previous);
    }
}

#[derive(Clone)]
pub(crate) struct OrdererHandle(pub(crate) SharedOrderer);

impl OrdererHandle {
    pub(crate) fn restoring<T>(shared: SharedOrderer, f: impl FnOnce() -> T) -> T {
        let previous = RESTORING.with(|slot| slot.borrow_mut().replace(shared));
        let _restore = Restore(previous);
        f()
    }

    fn with<T>(&self, f: impl FnOnce(&mut OrdererState) -> T) -> Result<T, OrdererError> {
        Ok(f(&mut lock(&self.0)))
    }
}

impl fmt::Debug for OrdererHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("OrdererHandle")
    }
}

impl Serialize for OrdererHandle {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_unit()
    }
}

impl<'de> Deserialize<'de> for OrdererHandle {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        <()>::deserialize(deserializer)?;
        RESTORING
            .with(|slot| slot.borrow().clone())
            .map(OrdererHandle)
            .ok_or_else(|| serde::de::Error::custom("no orderer state to restore into"))
    }
}

#[derive(Debug)]
pub(crate) enum OrdererError {}

impl fmt::Display for OrdererError {
    fn fmt(&self, _: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {}
    }
}

impl std::error::Error for OrdererError {}

#[derive(Debug)]
pub(crate) struct Orderer;

impl ForwardSecureOrdering<MemberId, MessageId, Dgm> for Orderer {
    type State = OrdererHandle;
    type Error = OrdererError;
    type Message = FsMessage;

    fn next_control_message(
        y: Self::State,
        control_message: &ControlMessage<MemberId, MessageId>,
        direct_messages: &[DirectMessage<MemberId, MessageId, Dgm>],
    ) -> Result<(Self::State, Self::Message), Self::Error> {
        let content = FsContent::Control { control: control_message.clone(), direct: direct_messages.to_vec(), bundles: Vec::new() };
        let message = y.with(|state| state.next_message(content))?;
        Ok((y, message))
    }

    fn next_application_message(
        y: Self::State,
        generation: Generation,
        ciphertext: Vec<u8>,
    ) -> Result<(Self::State, Self::Message), Self::Error> {
        let message = y.with(|state| state.next_message(FsContent::Application { generation, ciphertext }))?;
        Ok((y, message))
    }

    fn queue(y: Self::State, message: &Self::Message) -> Result<Self::State, Self::Error> {
        y.with(|state| state.queue(message))?;
        Ok(y)
    }

    fn set_welcome(y: Self::State, message: &Self::Message) -> Result<Self::State, Self::Error> {
        y.with(|state| state.set_welcome(message))?;
        Ok(y)
    }

    fn next_ready_message(y: Self::State) -> Result<(Self::State, Option<Self::Message>), Self::Error> {
        let message = y.with(OrdererState::take_next)?;
        Ok((y, message))
    }
}
