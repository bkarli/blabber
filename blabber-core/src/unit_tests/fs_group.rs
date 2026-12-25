use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result};
use p2panda_encryption::message_scheme::ControlMessage;
use p2panda_encryption::traits::KeyBundle;
use zeroize::Zeroizing;

use super::keys::{fallback_bundle, latest_bundle};
use super::{FsContent, FsEvent, FsGroup, FsMessage, MemberId, MessageId, Received};

fn id(n: u8) -> MemberId {
    MemberId([n; 32])
}

struct Net {
    groups: BTreeMap<u8, FsGroup>,
    inbox: BTreeMap<u8, Vec<FsMessage>>,
    log: Vec<(u8, FsMessage)>,
    texts: BTreeMap<u8, Vec<String>>,
    dropped: BTreeMap<u8, Vec<String>>,
    removed: BTreeSet<u8>,
    roundtrip: bool,
    seed: u64,
}

impl Net {
    fn new(count: u8) -> Result<Self> {
        Self::new_without(count, |holder, _| holder != 0)
    }

    fn new_without(count: u8, missing: impl Fn(u8, u8) -> bool) -> Result<Self> {
        let mut net = Self {
            groups: BTreeMap::new(),
            inbox: BTreeMap::new(),
            log: Vec::new(),
            texts: BTreeMap::new(),
            dropped: BTreeMap::new(),
            removed: BTreeSet::new(),
            roundtrip: false,
            seed: 7,
        };
        for n in 0..count {
            net.groups.insert(n, FsGroup::new(id(n), id(0))?);
            net.inbox.insert(n, Vec::new());
            net.texts.insert(n, Vec::new());
            net.dropped.insert(n, Vec::new());
        }
        for holder in 0..count {
            for of in 0..count {
                if holder != of && !missing(holder, of) {
                    net.register(holder, of)?;
                }
            }
        }
        Ok(net)
    }

    fn register(&mut self, holder: u8, of: u8) -> Result<()> {
        let bundle = self.groups[&of].bundle().clone();
        let received = self.group(holder).register_bundle(id(of), bundle)?;
        self.absorb(holder, received);
        Ok(())
    }

    fn group(&mut self, n: u8) -> &mut FsGroup {
        if self.roundtrip {
            let bytes = self.groups[&n].to_bytes().expect("state encodes");
            let restored = FsGroup::from_bytes(id(n), &bytes).expect("state decodes");
            self.groups.insert(n, restored);
        }
        self.groups.get_mut(&n).expect("member exists")
    }

    fn broadcast(&mut self, from: u8, message: FsMessage) {
        self.log.push((from, message.clone()));
        for (n, inbox) in self.inbox.iter_mut() {
            if *n != from {
                inbox.push(message.clone());
            }
        }
    }

    fn start(&mut self, members: &[u8]) -> Result<()> {
        let message = self.group(0).create()?;
        self.broadcast(0, message);
        for member in members {
            self.add(0, *member)?;
        }
        Ok(())
    }

    fn add(&mut self, by: u8, who: u8) -> Result<()> {
        let message = self.group(by).add(id(who))?;
        self.broadcast(by, message);
        Ok(())
    }

    fn remove(&mut self, by: u8, who: u8) -> Result<()> {
        let message = self.group(by).remove(id(who))?;
        self.broadcast(by, message);
        Ok(())
    }

    fn rotate(&mut self, by: u8) -> Result<FsMessage> {
        let message = self.group(by).local(super::Group::update)?;
        self.broadcast(by, message.clone());
        Ok(message)
    }

    fn handover(&mut self, by: u8, to: u8) -> Result<FsMessage> {
        let message = self.group(by).handover(id(to))?;
        self.broadcast(by, message.clone());
        Ok(message)
    }

    fn send(&mut self, by: u8, text: &str) -> Result<FsMessage> {
        let message = self.group(by).send(text.as_bytes())?;
        self.broadcast(by, message.clone());
        Ok(message)
    }

    fn pending(&self, n: u8) -> Vec<String> {
        self.groups[&n]
            .with_orderer(|orderer| orderer.pending_ids().iter().map(|id| id.to_string()).collect())
            .unwrap_or_default()
    }

    fn shuffle(&mut self, batch: &mut [FsMessage]) {
        for i in (1..batch.len()).rev() {
            self.seed = self.seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            let j = (self.seed >> 33) as usize % (i + 1);
            batch.swap(i, j);
        }
    }

    fn absorb(&mut self, n: u8, received: Received) {
        for event in received.events {
            match event {
                FsEvent::Message { plaintext, .. } => self
                    .texts
                    .get_mut(&n)
                    .expect("log exists")
                    .push(String::from_utf8_lossy(&plaintext).to_string()),
                FsEvent::Dropped { id, reason } => {
                    self.dropped.get_mut(&n).expect("drop log exists").push(format!("{id}: {reason}"))
                }
                FsEvent::RemovedOurselves => {
                    self.removed.insert(n);
                }
                FsEvent::MembersChanged { .. } | FsEvent::BundleRefused { .. } | FsEvent::AdminChanged { .. } => {}
            }
        }
        for outgoing in received.outgoing {
            self.broadcast(n, outgoing);
        }
        if received.refeed {
            let history: Vec<FsMessage> =
                self.log.iter().filter(|(from, _)| *from != n).map(|(_, message)| message.clone()).collect();
            self.inbox.get_mut(&n).expect("inbox exists").extend(history);
        }
    }

    fn deliver_one(&mut self, n: u8, message: &FsMessage) -> Result<()> {
        let received = self.group(n).receive(message)?;
        self.absorb(n, received);
        Ok(())
    }

    fn deliver_only(&mut self, members: &[u8], shuffled: bool) -> Result<()> {
        loop {
            let mut any = false;
            for n in members {
                let mut batch = std::mem::take(self.inbox.get_mut(n).expect("inbox exists"));
                if shuffled {
                    self.shuffle(&mut batch);
                }
                for message in batch {
                    any = true;
                    self.deliver_one(*n, &message)?;
                }
            }
            if !any {
                return Ok(());
            }
        }
    }

    fn deliver(&mut self, shuffled: bool) -> Result<()> {
        let all: Vec<u8> = self.groups.keys().copied().collect();
        self.deliver_only(&all, shuffled)
    }

    fn clear(&mut self, n: u8) {
        self.inbox.get_mut(&n).expect("inbox exists").clear();
    }

    fn got(&self, n: u8, text: &str) -> bool {
        self.texts[&n].iter().any(|t| t == text)
    }

    fn members(&self, n: u8) -> Result<Vec<MemberId>> {
        self.groups[&n].members()
    }

    fn assert_idle(&self, members: &[u8]) -> Result<()> {
        for n in members {
            assert!(!self.groups[n].has_pending()?, "member {n} is stuck with pending messages {:?}", self.pending(*n));
        }
        Ok(())
    }

    fn force(&mut self, n: u8, message: &FsMessage) -> Result<()> {
        self.groups[&n].with_orderer(|orderer| {
            orderer.learn(std::iter::once(message.sender).chain(message.clock.iter().map(|(member, _)| *member)));
            for (member, count) in &message.clock {
                orderer.rewind(*member, *count);
            }
            orderer.rewind(message.sender, message.seq);
        })?;
        self.deliver_one(n, message)
    }
}

fn exchange(roundtrip: bool) -> Result<()> {
    let mut net = Net::new(3)?;
    net.roundtrip = roundtrip;
    net.start(&[1, 2])?;
    net.deliver(true)?;
    for round in 0..10 {
        for n in 0..3u8 {
            net.send(n, &format!("{n}-{round}"))?;
        }
    }
    net.deliver(true)?;
    for n in 0..3u8 {
        for other in (0..3u8).filter(|o| *o != n) {
            for round in 0..10 {
                assert!(net.got(n, &format!("{other}-{round}")), "member {n} missed {other}-{round}");
            }
        }
        assert_eq!(net.texts[&n].len(), 20, "member {n} decrypted something twice or extra");
    }
    net.assert_idle(&[0, 1, 2])
}

#[test]
fn members_exchange_messages_in_shuffled_order() -> Result<()> {
    exchange(false)
}

#[test]
fn members_exchange_messages_with_state_reloaded_before_every_step() -> Result<()> {
    exchange(true)
}

fn removal_leak(concurrent: bool, shuffled: bool, roundtrip: bool) -> Result<()> {
    let mut net = Net::new(4)?;
    net.roundtrip = roundtrip;
    net.start(&[1, 2])?;
    net.deliver(shuffled)?;
    net.send(0, "before")?;
    net.deliver(shuffled)?;
    net.remove(0, 2)?;
    if concurrent {
        net.rotate(2)?;
        net.send(2, "concurrent-from-2")?;
        net.send(1, "concurrent-from-1")?;
    } else {
        net.deliver(shuffled)?;
    }
    net.add(0, 3)?;
    net.deliver(shuffled)?;
    assert!(!net.members(3)?.contains(&id(2)), "member 3 should not see 2 as a member");
    net.send(3, "d1")?;
    net.send(1, "d2")?;
    net.send(0, "d3")?;
    net.deliver(shuffled)?;
    for text in ["d1", "d2", "d3"] {
        assert!(!net.got(2, text), "removed member decrypted {text} (concurrent: {concurrent})");
    }
    assert!(net.got(0, "d1") && net.got(1, "d1"), "remaining members should read the new member");
    assert!(net.got(0, "d2") && net.got(3, "d2") && net.got(3, "d3"), "the new member should read the others");
    assert!(!net.got(3, "before"), "the new member read history");
    net.assert_idle(&[0, 1, 3])
}

#[test]
fn a_removed_member_cannot_read_messages_sent_after_its_removal_with_concurrent_traffic() -> Result<()> {
    removal_leak(true, false, false)?;
    removal_leak(true, true, false)?;
    removal_leak(true, true, true)
}

#[test]
fn a_removed_member_cannot_read_messages_sent_after_its_removal() -> Result<()> {
    removal_leak(false, false, false)?;
    removal_leak(false, true, false)?;
    removal_leak(false, true, true)
}

#[test]
fn a_removed_member_that_ignores_its_removal_reads_nothing_and_stalls_nobody() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    let stale = net.groups[&2].to_bytes()?;
    net.remove(0, 2)?;
    net.deliver(false)?;
    assert!(net.removed.contains(&2), "member 2 should learn it was removed");
    net.send(0, "after0")?;
    net.send(1, "after1")?;
    net.deliver_only(&[0, 1], false)?;

    net.groups.insert(2, FsGroup::from_bytes(id(2), &stale)?);
    net.clear(2);
    net.send(2, "ghost-a")?;
    net.rotate(2)?;
    net.send(2, "ghost-b")?;
    net.deliver_only(&[0, 1], false)?;
    for i in 0..5 {
        net.send(0, &format!("a{i}"))?;
        net.send(1, &format!("b{i}"))?;
    }
    net.deliver_only(&[0, 1], false)?;
    for i in 0..5 {
        assert!(net.got(1, &format!("a{i}")), "1 missed a{i}");
        assert!(net.got(0, &format!("b{i}")), "0 missed b{i}");
    }
    for n in [0u8, 1] {
        assert!(!net.got(n, "ghost-a") && !net.got(n, "ghost-b"), "member {n} accepted a removed member's message");
    }
    net.assert_idle(&[0, 1])?;

    let history: Vec<FsMessage> = net.log.iter().filter(|(from, _)| *from != 2).map(|(_, m)| m.clone()).collect();
    for message in &history {
        let _ = net.force(2, message);
    }
    for text in ["after0", "after1", "a0", "a4", "b0", "b4"] {
        assert!(!net.got(2, text), "the removed member decrypted {text}");
    }
    Ok(())
}

#[test]
fn a_new_member_reads_no_history_even_when_it_is_replayed() -> Result<()> {
    let mut net = Net::new(4)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    for i in 0..5 {
        net.send(1, &format!("old{i}"))?;
    }
    net.deliver(false)?;
    net.add(0, 3)?;
    net.send(1, "concurrent-with-add")?;
    net.deliver(false)?;
    for i in 0..3 {
        net.send(1, &format!("new{i}"))?;
    }
    net.deliver(false)?;
    let history: Vec<FsMessage> = net.log.iter().map(|(_, m)| m.clone()).collect();
    for message in &history {
        net.deliver_one(3, message)?;
    }
    for i in 0..5 {
        assert!(!net.got(3, &format!("old{i}")), "newcomer read old{i}");
    }
    assert!(!net.got(3, "concurrent-with-add"), "newcomer read a message sent concurrently with its welcome");
    assert!(
        net.dropped[&3].iter().any(|d| d.contains("sent before we joined")),
        "the concurrent message should be filtered by the orderer, not fail in the ratchet: {:?}",
        net.dropped[&3]
    );
    for i in 0..3 {
        assert!(net.got(3, &format!("new{i}")), "newcomer missed new{i}");
    }
    assert!(net.got(0, "concurrent-with-add") && net.got(2, "concurrent-with-add"));
    net.assert_idle(&[0, 1, 2, 3])
}

#[test]
fn state_survives_a_restore_with_messages_pending() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    net.send(1, "one")?;
    net.deliver(false)?;
    net.remove(0, 2)?;
    net.deliver(false)?;
    net.send(0, "two")?;
    net.send(1, "three")?;
    let last = net.send(1, "four")?;
    let mut inbox = std::mem::take(net.inbox.get_mut(&0).expect("inbox exists"));
    inbox.retain(|m| m.id() != last.id());
    net.deliver_one(0, &last)?;
    assert!(net.groups[&0].has_pending()?, "four should wait for three");
    let bytes = net.groups[&0].to_bytes()?;
    net.groups.insert(0, FsGroup::from_bytes(id(0), &bytes)?);
    for message in &inbox {
        net.deliver_one(0, message)?;
    }
    assert!(net.got(0, "three") && net.got(0, "four"), "restored group lost its pending message");
    net.deliver(false)?;
    assert!(net.got(1, "two"));
    net.assert_idle(&[0, 1])
}

#[test]
fn from_bytes_rejects_another_members_state() -> Result<()> {
    let group = FsGroup::new(id(1), id(0))?;
    let bytes = group.to_bytes()?;
    assert!(FsGroup::from_bytes(id(2), &bytes).is_err());
    Ok(())
}

#[test]
fn orderer_state_stays_bounded() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    let mut at_100 = 0;
    for i in 0..1000 {
        net.send((i % 3) as u8, &format!("m{i}"))?;
        if i % 10 == 9 {
            net.deliver(true)?;
        }
        if i == 99 {
            at_100 = net.groups[&1].orderer_bytes()?;
        }
    }
    net.deliver(true)?;
    let at_1000 = net.groups[&1].orderer_bytes()?;
    let state_1000 = net.groups[&1].to_bytes()?.len();
    eprintln!("orderer bytes after 100: {at_100}, after 1000: {at_1000}; full state after 1000: {state_1000}");
    assert!(at_1000 <= at_100 * 2, "orderer grew from {at_100} to {at_1000}");
    assert_eq!(net.texts[&1].len(), 1000 - 333);
    Ok(())
}

#[test]
fn a_restored_state_cannot_decrypt_a_message_it_already_read() -> Result<()> {
    let mut net = Net::new(2)?;
    net.start(&[1])?;
    net.deliver(false)?;
    let message = net.send(0, "secret")?;
    net.deliver(false)?;
    assert!(net.got(1, "secret"));

    let bytes = net.groups[&1].to_bytes()?;
    let mut copy = FsGroup::from_bytes(id(1), &bytes)?;
    let again = copy.receive(&message)?;
    assert!(
        !again.events.iter().any(|e| matches!(e, FsEvent::Message { .. })),
        "duplicate delivery produced plaintext"
    );

    let mut rewound = FsGroup::from_bytes(id(1), &bytes)?;
    rewound.with_orderer(|orderer| orderer.rewind(message.sender, message.seq))?;
    let replay = rewound.receive(&message)?;
    assert!(
        !replay.events.iter().any(|e| matches!(e, FsEvent::Message { .. })),
        "the ratchet still held the key for an already decrypted message"
    );
    let reason = replay
        .events
        .iter()
        .find_map(|e| match e {
            FsEvent::Dropped { reason, .. } => Some(reason.clone()),
            _ => None,
        })
        .context("the replayed message should reach the ratchet and be rejected there")?;
    eprintln!("replay rejected: {reason}");
    Ok(())
}

fn forged(net: &mut Net, by: u8, control: ControlMessage<MemberId, super::MessageId>) -> Result<FsMessage> {
    let mut message = net.group(by).local(super::Group::update)?;
    if let FsContent::Control { control: slot, .. } = &mut message.content {
        *slot = control;
    }
    Ok(message)
}

#[test]
fn a_late_create_from_a_removed_member_changes_nothing() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    net.remove(0, 2)?;
    net.deliver_only(&[0, 1], false)?;
    net.clear(2);
    let create = forged(&mut net, 2, ControlMessage::Create { initial_members: vec![id(2), id(0)] })?;
    net.broadcast(2, create);
    net.deliver_only(&[0, 1], false)?;
    assert_eq!(net.members(0)?, vec![id(0), id(1)], "a removed member rewrote the membership with a create");
    assert!(net.dropped[&0].iter().any(|d| d.contains("create after the group exists")));
    net.send(0, "still-fine")?;
    net.deliver_only(&[1], false)?;
    assert!(net.got(1, "still-fine"));
    net.assert_idle(&[0, 1])
}

#[test]
fn only_the_admin_changes_the_membership() -> Result<()> {
    let mut net = Net::new(4)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    assert!(net.group(1).add(id(3)).is_err(), "a member that is not the admin added someone locally");
    assert!(net.group(1).remove(id(2)).is_err(), "a member that is not the admin removed someone locally");
    let add = forged(&mut net, 1, ControlMessage::Add { added: id(3) })?;
    net.broadcast(1, add);
    let remove = forged(&mut net, 2, ControlMessage::Remove { removed: id(1) })?;
    net.broadcast(2, remove);
    net.deliver(false)?;
    for n in [0u8, 1, 2] {
        assert_eq!(net.members(n)?, vec![id(0), id(1), id(2)], "member {n} accepted a membership change from a non-admin");
    }
    assert!(!net.groups[&3].is_welcomed(), "a welcome from a non-admin was accepted");
    assert!(net.dropped[&0].iter().any(|d| d.contains("only the admin")));
    net.send(0, "after")?;
    net.deliver(false)?;
    assert!(net.got(1, "after") && net.got(2, "after") && !net.got(3, "after"));
    net.assert_idle(&[0, 1, 2])
}

#[test]
fn a_second_welcome_does_not_readmit_a_removed_member() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    net.remove(0, 2)?;
    net.deliver(false)?;
    let welcome = forged(&mut net, 0, ControlMessage::Add { added: id(1) })?;
    net.deliver_one(1, &welcome)?;
    assert_eq!(net.members(1)?, net.members(0)?, "a second welcome changed member 1's view");
    assert!(net.dropped[&1].iter().any(|d| d.contains("already in the group")));
    assert!(net.group(0).add(id(2)).is_err(), "a removed member was added again");
    Ok(())
}

#[test]
fn a_removed_member_that_keeps_posting_is_ignored() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    net.remove(0, 2)?;
    net.send(0, "x")?;
    net.deliver_only(&[0, 1], false)?;
    net.clear(2);
    for i in 0..3 {
        net.send(2, &format!("ghost{i}"))?;
    }
    net.deliver_only(&[0, 1], false)?;
    for i in 0..3 {
        assert!(!net.got(0, &format!("ghost{i}")) && !net.got(1, &format!("ghost{i}")));
    }
    assert!(net.dropped[&0].iter().any(|d| d.contains("not a member")));
    net.assert_idle(&[0, 1])
}

#[test]
fn messages_from_unknown_senders_are_not_queued() -> Result<()> {
    let mut net = Net::new(2)?;
    net.start(&[1])?;
    net.deliver(false)?;
    let template = net.send(0, "real")?;
    net.deliver(false)?;
    for fake in 10..20u8 {
        for seq in 1..200 {
            let mut junk = template.clone();
            junk.sender = id(fake);
            junk.seq = seq;
            net.deliver_one(1, &junk)?;
        }
    }
    assert!(!net.groups[&1].has_pending()?, "junk from unknown senders was queued: {}", net.pending(1).len());
    net.send(0, "after-junk")?;
    net.deliver(false)?;
    assert!(net.got(1, "after-junk"));
    Ok(())
}

#[test]
fn a_message_waits_for_a_missing_bundle_instead_of_being_dropped() -> Result<()> {
    let mut net = Net::new_without(4, |holder, of| of == 3 && holder != 0 && holder != 3)?;
    net.register(3, 0)?;
    net.register(3, 1)?;
    net.register(3, 2)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    let mut add = net.group(0).add(id(3))?;
    if let FsContent::Control { bundles, .. } = &mut add.content {
        bundles.clear();
    }
    net.broadcast(0, add);
    net.send(0, "a")?;
    net.deliver_only(&[1, 2], false)?;
    assert!(!net.got(1, "a"), "1 cannot have processed the add yet");
    assert!(net.groups[&1].has_pending()?, "the add should wait for the bundle");
    assert!(net.dropped[&1].is_empty(), "nothing should be dropped while a bundle is missing: {:?}", net.dropped[&1]);
    net.register(1, 3)?;
    net.register(2, 3)?;
    net.deliver(false)?;
    net.send(0, "b")?;
    net.send(3, "c")?;
    net.deliver(false)?;
    for n in [1u8, 2] {
        assert!(net.got(n, "a") && net.got(n, "b") && net.got(n, "c"), "member {n} did not recover: {:?}", net.texts[&n]);
    }
    assert!(net.got(3, "b"));
    net.assert_idle(&[0, 1, 2, 3])
}

#[test]
fn the_add_carries_the_bundles_a_newcomer_needs() -> Result<()> {
    let mut net = Net::new(4)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    net.add(0, 3)?;
    net.deliver(false)?;
    net.send(1, "from-1")?;
    net.send(3, "from-3")?;
    net.deliver(false)?;
    assert!(net.got(3, "from-1") && net.got(2, "from-3"), "bundles did not travel with the add");
    net.assert_idle(&[0, 1, 2, 3])
}

#[test]
fn a_conflicting_bundle_is_refused_without_breaking_the_group() -> Result<()> {
    let mut net = Net::new(2)?;
    let imposter = FsGroup::new(id(1), id(0))?;
    let result = net.group(0).register_bundle(id(1), imposter.bundle().clone());
    assert!(result.is_err(), "a second identity key for member 1 was accepted");
    net.start(&[1])?;
    net.deliver(false)?;
    net.send(0, "still-works")?;
    net.deliver(false)?;
    assert!(net.got(1, "still-works"));
    Ok(())
}

#[test]
fn the_fallback_bundle_keeps_the_long_term_keys() -> Result<()> {
    let group = FsGroup::new(id(1), id(0))?;
    let longterm = group.bundle();
    let fallback = fallback_bundle(longterm).map_err(|e| anyhow::anyhow!("{e}"))?;
    assert_eq!(fallback.identity_key(), longterm.identity_key());
    assert_eq!(fallback.signed_prekey(), longterm.signed_prekey());
    assert!(fallback.onetime_prekey().is_none());
    fallback.verify()?;
    Ok(())
}

struct Lcg(u64);

impl Lcg {
    fn next(&mut self, bound: usize) -> usize {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        ((self.0 >> 33) as usize) % bound.max(1)
    }
}

fn random_run(seed: u64, pool: u8, steps: usize) -> Result<()> {
    let mut net = Net::new(pool)?;
    net.seed = seed;
    let mut rng = Lcg(seed);
    net.start(&[])?;
    let mut fresh: Vec<u8> = (1..pool).collect();
    let mut active: BTreeSet<u8> = BTreeSet::from([0]);
    let mut stale: Vec<(u8, Vec<u8>, usize)> = Vec::new();
    let mut rotated: BTreeSet<u8> = BTreeSet::new();
    for step in 0..steps {
        match rng.next(10) {
            0 if !fresh.is_empty() => {
                let who = fresh.remove(rng.next(fresh.len()));
                net.add(0, who)?;
                active.insert(who);
            }
            1 if active.len() > 1 && rng.next(3) == 0 => {
                let candidates: Vec<u8> = active.iter().copied().filter(|n| *n != 0).collect();
                let who = candidates[rng.next(candidates.len())];
                stale.push((who, net.groups[&who].to_bytes()?.to_vec(), net.log.len()));
                net.remove(0, who)?;
                active.remove(&who);
            }
            2 => {
                let members: Vec<u8> = active.iter().copied().collect();
                let who = members[rng.next(members.len())];
                if who == 0 {
                    let message = net.group(0).update()?;
                    net.broadcast(0, message);
                } else if net.groups[&who].is_welcomed() {
                    net.rotate(who)?;
                    rotated.insert(who);
                }
            }
            3..=5 => {
                let members: Vec<u8> = active.iter().copied().collect();
                let who = members[rng.next(members.len())];
                if net.groups[&who].is_welcomed() {
                    net.send(who, &format!("s{seed}-{step}-{who}"))?;
                }
            }
            6 if !net.log.is_empty() => {
                let (_, message) = net.log[rng.next(net.log.len())].clone();
                let to = rng.next(pool as usize) as u8;
                if message.sender != id(to) {
                    net.deliver_one(to, &message)?;
                }
            }
            _ => {
                let who = rng.next(pool as usize) as u8;
                net.deliver_only(&[who], true)?;
            }
        }
    }
    net.deliver(true)?;
    let finals: Vec<u8> = active.iter().copied().collect();
    for n in &finals {
        net.send(*n, &format!("final-{n}"))?;
    }
    net.deliver(true)?;
    let expected: Vec<MemberId> = active.iter().map(|n| id(*n)).collect();
    for n in &finals {
        assert_eq!(net.members(*n)?, expected, "seed {seed}: member {n} disagrees on the membership");
        for other in &finals {
            if other != n && !rotated.contains(other) {
                assert!(net.got(*n, &format!("final-{other}")), "seed {seed}: {n} missed final-{other}");
            }
        }
        let mut seen = BTreeSet::new();
        for text in &net.texts[n] {
            assert!(seen.insert(text.clone()), "seed {seed}: {n} decrypted {text} twice");
        }
    }
    net.assert_idle(&finals)?;
    for n in 0..pool {
        if !active.contains(&n) {
            for other in &finals {
                assert!(!net.got(n, &format!("final-{other}")), "seed {seed}: non-member {n} read final-{other}");
            }
        }
    }
    for (who, bytes, mark) in stale {
        net.groups.insert(who, FsGroup::from_bytes(id(who), &bytes)?);
        net.texts.insert(who, Vec::new());
        let later: Vec<FsMessage> = net.log[mark..].iter().filter(|(from, _)| *from != who).map(|(_, m)| m.clone()).collect();
        for message in &later {
            let _ = net.force(who, message);
        }
        for other in &finals {
            assert!(!net.got(who, &format!("final-{other}")), "seed {seed}: stale removed {who} read final-{other}");
        }
    }
    Ok(())
}

#[test]
fn random_histories_converge_and_never_leak() -> Result<()> {
    let seeds: u64 = std::env::var("FS_SEEDS").ok().and_then(|v| v.parse().ok()).unwrap_or(10);
    for seed in 0..seeds {
        random_run(seed, 6, 120)?;
    }
    Ok(())
}

#[test]
fn a_genuine_welcome_from_a_non_admin_is_refused() -> Result<()> {
    let mut net = Net::new_without(4, |_, _| false)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    let welcome = net.group(1).local(|state, rng| super::Group::add(state, id(3), rng))?;
    net.broadcast(1, welcome);
    net.deliver(false)?;
    assert!(!net.groups[&3].is_welcomed(), "a welcome built by a non-admin was accepted");
    for n in [0u8, 2] {
        assert_eq!(net.members(n)?, vec![id(0), id(1), id(2)], "member {n} accepted an add from a non-admin");
    }
    net.send(0, "admin-only")?;
    net.deliver(false)?;
    assert!(!net.got(3, "admin-only"));
    assert!(net.got(2, "admin-only"));
    Ok(())
}

fn strip_direct_for(message: &mut FsMessage, victim: u8) {
    if let FsContent::Control { direct, .. } = &mut message.content {
        direct.retain(|d| d.recipient != id(victim));
    }
}

#[test]
fn a_key_update_from_a_member_is_refused_by_everyone_alike() -> Result<()> {
    let mut net = Net::new(4)?;
    net.start(&[1, 2, 3])?;
    net.deliver(false)?;
    assert!(net.group(1).update().is_err(), "a member that is not the admin rotated keys locally");
    let mut rotation = net.group(2).local(super::Group::update)?;
    strip_direct_for(&mut rotation, 1);
    net.broadcast(2, rotation);
    net.deliver(false)?;
    net.send(3, "x")?;
    net.send(0, "y")?;
    net.send(2, "z")?;
    net.deliver(false)?;
    for n in [0u8, 1, 3] {
        assert!(
            net.dropped[&n].iter().any(|d| d.contains("only the admin rotates keys")),
            "member {n} did not refuse the update: {:?}",
            net.dropped[&n]
        );
    }
    assert!(net.got(1, "x") && net.got(1, "y"), "member 1 was cut off: {:?}", net.dropped[&1]);
    assert!(net.got(2, "x") && net.got(2, "y"), "the member that sent the refused update still reads the others");
    for n in [0u8, 1, 3] {
        assert!(!net.got(n, "z"), "the refused update took effect at member {n}");
    }
    net.assert_idle(&[0, 1, 2, 3])
}

#[test]
fn a_stale_removed_member_cannot_cut_anyone_off_with_a_key_update() -> Result<()> {
    let mut net = Net::new(4)?;
    net.start(&[1, 2, 3])?;
    net.deliver(false)?;
    let stale = net.groups[&2].to_bytes()?;
    net.remove(0, 2)?;
    net.deliver_only(&[0, 1, 3], false)?;
    net.send(3, "before")?;
    net.deliver_only(&[0, 1, 3], false)?;
    net.groups.insert(2, FsGroup::from_bytes(id(2), &stale)?);
    net.clear(2);
    let mut rotation = net.group(2).local(super::Group::update)?;
    strip_direct_for(&mut rotation, 1);
    net.broadcast(2, rotation);
    net.deliver_only(&[0, 1, 3], false)?;
    for i in 0..3 {
        net.send(3, &format!("x{i}"))?;
        net.send(0, &format!("y{i}"))?;
        net.send(1, &format!("q{i}"))?;
    }
    net.deliver_only(&[0, 1, 3], false)?;
    let rotation = net.group(0).update()?;
    net.broadcast(0, rotation);
    net.send(3, "after")?;
    net.deliver_only(&[0, 1, 3], false)?;
    for text in ["x0", "x2", "y0", "y2", "after"] {
        assert!(net.got(1, text), "member 1 missed {text}: {:?}", net.dropped[&1]);
    }
    assert!(net.got(0, "q2") && net.got(3, "q2"));
    net.assert_idle(&[0, 1, 3])
}

#[test]
fn removed_members_cannot_queue_messages_that_name_unknown_ids() -> Result<()> {
    let mut net = Net::new(6)?;
    net.start(&[1, 2, 3, 4, 5])?;
    net.deliver(false)?;
    let mut templates = Vec::new();
    for r in 2..6u8 {
        templates.push(net.send(r, "t")?);
    }
    net.deliver(false)?;
    for r in 2..6u8 {
        net.remove(0, r)?;
    }
    net.deliver_only(&[0, 1], false)?;
    let size = net.groups[&1].to_bytes()?.len();
    let fakes: Vec<MemberId> = (100..104u8).map(id).collect();
    for template in &templates {
        let mut teacher = template.clone();
        teacher.seq += 1;
        teacher.clock.extend(fakes.iter().map(|fake| (*fake, 1_000_000)));
        net.deliver_one(1, &teacher)?;
        for k in 1..1100u64 {
            let mut junk = template.clone();
            junk.seq = template.seq + k;
            junk.clock.push((id(99), 1));
            net.deliver_one(1, &junk)?;
        }
        for fake in &fakes {
            for seq in 0..50u64 {
                let mut junk = template.clone();
                junk.sender = *fake;
                junk.seq = seq;
                junk.clock = vec![(id(99), u64::MAX)];
                net.deliver_one(1, &junk)?;
            }
        }
    }
    assert!(net.pending(1).is_empty(), "junk was queued: {}", net.pending(1).len());
    let grown = net.groups[&1].to_bytes()?.len();
    assert!(grown <= size + 256, "junk grew the state from {size} to {grown} bytes");
    net.send(0, "after-junk")?;
    net.deliver_only(&[0, 1], false)?;
    assert!(net.got(1, "after-junk"));
    net.assert_idle(&[0, 1])
}

#[test]
fn junk_that_never_becomes_ready_is_bounded_per_sender_and_blocks_nobody() -> Result<()> {
    let mut net = Net::new(4)?;
    net.start(&[1, 2, 3])?;
    net.deliver(false)?;
    let mut templates = Vec::new();
    for r in 2..4u8 {
        templates.push(net.send(r, "t")?);
    }
    net.deliver(false)?;
    for r in 2..4u8 {
        net.remove(0, r)?;
    }
    net.deliver_only(&[0, 1], false)?;
    for template in &templates {
        for k in 2..1500u64 {
            let mut junk = template.clone();
            junk.seq = template.seq + k;
            junk.clock = vec![(id(0), u64::MAX)];
            net.deliver_one(1, &junk)?;
        }
    }
    let pending = net.pending(1).len();
    assert!(pending <= 2 * 1024, "{pending} junk messages are pending");
    net.send(0, "after-junk")?;
    net.deliver_only(&[0, 1], false)?;
    assert!(net.got(1, "after-junk"), "an honest message was blocked by junk");
    Ok(())
}

#[test]
fn a_large_honest_backlog_in_an_unlucky_order_is_still_delivered() -> Result<()> {
    let mut net = Net::new(6)?;
    net.start(&[1, 2, 3, 4, 5])?;
    net.deliver(false)?;
    let first = net.send(0, "m0")?;
    net.deliver_only(&[0, 1, 2, 3, 4], false)?;
    for s in 1..5u8 {
        for i in 0..1030 {
            net.send(s, &format!("{s}-{i}"))?;
        }
    }
    let inbox = net.inbox.get_mut(&5).context("inbox")?;
    inbox.retain(|m| m.id() != first.id());
    inbox.push(first);
    let mut rounds = 0;
    while !net.inbox[&5].is_empty() {
        rounds += 1;
        assert!(rounds <= 5, "member 5 keeps asking for the log again");
        let batch = std::mem::take(net.inbox.get_mut(&5).context("inbox")?);
        for message in batch {
            net.deliver_one(5, &message)?;
        }
    }
    assert_eq!(net.texts[&5].len(), 1 + 4 * 1030, "member 5 did not read the whole backlog");
    net.assert_idle(&[5])
}

#[test]
fn a_sender_too_far_ahead_is_asked_for_again_once_it_fits() -> Result<()> {
    let mut net = Net::new(2)?;
    net.start(&[1])?;
    net.deliver(false)?;
    let mut messages = Vec::new();
    for i in 0..1100 {
        messages.push(net.send(0, &format!("w{i}"))?);
    }
    net.clear(1);
    let far = net.groups.get_mut(&1).context("member")?.receive(&messages[1050])?;
    assert!(!far.refeed, "nothing can fit yet, so a refeed would be wasted");
    assert!(net.pending(1).is_empty(), "a message past the window was queued");
    let mut refeeds = 0;
    for message in &messages[..1050] {
        if net.groups.get_mut(&1).context("member")?.receive(message)?.refeed {
            refeeds += 1;
        }
    }
    assert_eq!(refeeds, 1, "the skipped message should be asked for exactly once");
    let again = net.groups.get_mut(&1).context("member")?.receive(&messages[1050])?;
    assert!(again.events.iter().any(|e| matches!(e, FsEvent::Message { .. })));
    Ok(())
}

#[test]
fn an_add_does_not_make_members_read_the_whole_log_again() -> Result<()> {
    let mut net = Net::new(4)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    let add = net.group(0).add(id(3))?;
    let received = net.groups.get_mut(&1).context("member")?.receive(&add)?;
    assert!(!received.refeed);
    Ok(())
}

#[test]
fn a_failed_local_operation_leaves_the_group_usable() -> Result<()> {
    let mut net = Net::new_without(3, |holder, of| holder != 0 || of == 2)?;
    net.start(&[1])?;
    net.deliver(false)?;
    assert!(net.group(0).add(id(2)).is_err());
    net.send(0, "after-failed-add")?;
    net.deliver(false)?;
    assert!(net.got(1, "after-failed-add"));
    net.assert_idle(&[0, 1])
}

#[test]
fn bundles_from_a_member_that_is_not_the_admin_are_ignored() -> Result<()> {
    let mut net = Net::new(4)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    let imposter = FsGroup::new(id(9), id(0))?;
    let mut message = net.group(1).local(super::Group::update)?;
    if let FsContent::Control { bundles, .. } = &mut message.content {
        bundles.push((id(3), imposter.bundle().clone()));
    }
    net.broadcast(1, message);
    net.deliver(false)?;
    assert!(latest_bundle(&net.groups[&2].registry, &id(3)).is_none(), "a member injected a key bundle");
    net.add(0, 3)?;
    net.deliver(false)?;
    net.send(3, "hi")?;
    net.deliver(false)?;
    assert!(net.got(2, "hi"));
    Ok(())
}

#[test]
fn a_message_that_arrives_before_the_welcome_is_read_after_it() -> Result<()> {
    let mut net = Net::new(2)?;
    net.start(&[])?;
    net.add(0, 1)?;
    net.send(0, "early")?;
    let log: Vec<FsMessage> = net.log.iter().map(|(_, m)| m.clone()).collect();
    net.clear(1);
    net.deliver_one(1, &log[2])?;
    net.deliver_one(1, &log[1])?;
    net.deliver_only(&[1], false)?;
    assert!(net.got(1, "early"));
    Ok(())
}

#[test]
fn a_broken_welcome_leaves_the_newcomer_able_to_join() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1])?;
    net.deliver(false)?;
    let welcome = net.group(0).add(id(2))?;
    net.broadcast(0, welcome.clone());
    let mut broken = welcome;
    if let FsContent::Control { direct, .. } = &mut broken.content {
        direct.clear();
    }
    net.deliver_one(2, &broken)?;
    assert!(!net.groups[&2].is_welcomed() && !net.dropped[&2].is_empty());
    net.deliver(false)?;
    net.send(1, "hello")?;
    net.deliver(false)?;
    assert!(net.got(2, "hello"));
    net.assert_idle(&[0, 1, 2])
}

#[test]
fn a_removed_member_can_no_longer_send() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    net.remove(0, 2)?;
    net.deliver(false)?;
    assert!(net.removed.contains(&2));
    assert!(net.group(2).send(b"x").is_err());
    Ok(())
}

#[test]
fn debug_output_does_not_show_the_plaintext() {
    let event = FsEvent::Message {
        id: MessageId { sender: id(1), seq: 0 },
        sender: id(1),
        plaintext: Zeroizing::new(b"top secret".to_vec()),
        by_admin: false,
    };
    let shown = format!("{event:?}");
    assert!(!shown.contains("top secret") && !shown.contains("116, 111, 112"), "{shown}");
}

#[test]
fn a_clock_that_repeats_an_id_is_not_queued() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    let template = net.send(2, "t")?;
    net.deliver(false)?;
    let mut junk = template.clone();
    junk.seq += 1;
    junk.clock = vec![(id(0), u64::MAX); 5000];
    net.deliver_one(1, &junk)?;
    assert!(net.pending(1).is_empty(), "a clock with repeated ids was queued");
    net.send(2, "after")?;
    net.deliver(false)?;
    assert!(net.got(1, "after"));
    Ok(())
}

#[test]
fn an_equivocating_removed_member_stalls_nobody() -> Result<()> {
    let mut net = Net::new(5)?;
    net.start(&[1, 2, 3])?;
    net.deliver(false)?;
    let stale = net.groups[&2].to_bytes()?;
    net.remove(0, 2)?;
    net.deliver_only(&[0, 1, 3], false)?;
    net.clear(2);
    let mut ghost = FsGroup::from_bytes(id(2), &stale)?;
    let real = ghost.send(b"ghost")?;
    let mut twin = real.clone();
    twin.clock = vec![(id(0), 1_000_000)];
    for n in [1u8, 3] {
        net.groups.get_mut(&n).context("member")?.receive(&twin)?;
    }
    net.deliver_one(0, &real)?;
    net.log.push((2, real));
    net.send(0, "admin-after")?;
    net.add(0, 4)?;
    net.remove(0, 3)?;
    let rotation = net.group(0).update()?;
    net.broadcast(0, rotation);
    net.send(0, "admin-after-update")?;
    net.deliver_only(&[0, 1, 3, 4], false)?;
    assert!(net.got(1, "admin-after") && net.got(1, "admin-after-update"), "member 1 is cut off from the admin");
    assert!(net.got(4, "admin-after-update") && net.removed.contains(&3));
    net.send(1, "from-1")?;
    net.send(4, "from-4")?;
    net.deliver_only(&[0, 1, 4], false)?;
    assert!(net.got(4, "from-1") && net.got(1, "from-4") && net.got(0, "from-1") && net.got(0, "from-4"));
    Ok(())
}

#[test]
fn an_equivocating_member_only_stalls_its_own_messages() -> Result<()> {
    let mut net = Net::new(4)?;
    net.start(&[1, 2, 3])?;
    net.deliver(false)?;
    let real = net.group(1).send(b"real")?;
    let mut twin = real.clone();
    twin.clock = vec![(id(0), 1_000_000)];
    net.deliver_one(0, &real)?;
    net.deliver_one(3, &real)?;
    net.deliver_one(2, &twin)?;
    net.log.push((1, real));
    net.send(0, "admin")?;
    net.send(3, "three")?;
    net.remove(0, 1)?;
    net.deliver_only(&[0, 2, 3], false)?;
    assert!(net.got(2, "admin") && net.got(2, "three") && net.got(3, "admin"));
    assert_eq!(net.members(2)?, vec![id(0), id(2), id(3)]);
    Ok(())
}

#[test]
fn planted_window_junk_cannot_force_a_refeed_per_message() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    let mut refeeds = 0;
    for i in 0..20 {
        let real = net.group(2).send(format!("m{i}").as_bytes())?;
        let mut junk = real.clone();
        junk.seq += 1024;
        let member = net.groups.get_mut(&1).context("member")?;
        refeeds += usize::from(member.receive(&junk)?.refeed);
        refeeds += usize::from(member.receive(&real)?.refeed);
    }
    assert!(refeeds <= 1, "{refeeds} refeeds for 20 messages");
    Ok(())
}

#[test]
fn the_admin_cannot_remove_itself() -> Result<()> {
    let mut net = Net::new(2)?;
    net.start(&[1])?;
    assert!(net.group(0).remove(id(0)).is_err());
    Ok(())
}

#[test]
fn a_maximal_sequence_number_is_harmless() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    let mut message = net.send(2, "x")?;
    net.deliver(false)?;
    message.seq = u64::MAX;
    net.groups.get_mut(&1).context("member")?.receive(&message)?;
    net.send(2, "y")?;
    net.deliver(false)?;
    assert!(net.got(1, "y"));
    Ok(())
}

#[test]
fn a_conflicting_bundle_in_the_admins_add_is_reported() -> Result<()> {
    let mut net = Net::new(4)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    let imposter = FsGroup::new(id(1), id(0))?;
    let mut add = net.group(0).add(id(3))?;
    if let FsContent::Control { bundles, .. } = &mut add.content {
        for (member, bundle) in bundles.iter_mut() {
            if *member == id(1) {
                *bundle = imposter.bundle().clone();
            }
        }
    }
    let received = net.groups.get_mut(&2).context("member")?.receive(&add)?;
    assert!(received.events.iter().any(|e| matches!(e, FsEvent::BundleRefused { member, .. } if *member == id(1))));
    Ok(())
}

#[test]
fn a_bundle_on_an_admin_message_that_is_not_queued_still_unblocks_waiting_messages() -> Result<()> {
    let mut net = Net::new_without(4, |holder, of| of == 3 && holder != 0 && holder != 3)?;
    net.register(3, 0)?;
    net.register(3, 1)?;
    net.register(3, 2)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    let mut add = net.group(0).add(id(3))?;
    if let FsContent::Control { bundles, .. } = &mut add.content {
        bundles.clear();
    }
    net.broadcast(0, add.clone());
    net.deliver_only(&[1], false)?;
    assert!(!net.members(1)?.contains(&id(3)), "the add cannot be processed without the bundle");
    let mut carrier = add;
    carrier.seq += 5000;
    if let FsContent::Control { bundles, .. } = &mut carrier.content {
        bundles.push((id(3), net.groups[&3].bundle().clone()));
    }
    net.deliver_one(1, &carrier)?;
    assert!(net.members(1)?.contains(&id(3)), "the waiting add was not retried after the bundle arrived");
    Ok(())
}

#[test]
fn a_welcome_that_fails_for_a_missing_key_is_asked_for_again_once_the_key_arrives() -> Result<()> {
    let mut net = Net::new_without(3, |holder, _| holder != 0)?;
    net.start(&[1])?;
    net.deliver(false)?;
    let mut welcome = net.group(0).add(id(2))?;
    if let FsContent::Control { bundles, .. } = &mut welcome.content {
        bundles.clear();
    }
    net.broadcast(0, welcome);
    net.deliver_only(&[2], false)?;
    assert!(!net.groups[&2].is_welcomed());
    let bundle = net.groups[&0].bundle().clone();
    let received = net.group(2).register_bundle(id(0), bundle)?;
    assert!(received.refeed, "nothing asks for the welcome again");
    net.absorb(2, received);
    net.deliver(false)?;
    assert!(net.groups[&2].is_welcomed());
    Ok(())
}

#[test]
fn our_own_bundle_cannot_be_replaced() -> Result<()> {
    let mut group = FsGroup::new(id(1), id(0))?;
    let other = FsGroup::new(id(2), id(0))?;
    assert!(group.register_bundle(id(1), other.bundle().clone()).is_err());
    Ok(())
}

#[test]
fn a_removed_member_hears_about_its_removal_once() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    net.remove(0, 2)?;
    for i in 0..3 {
        let rotation = net.group(0).update()?;
        net.broadcast(0, rotation);
        net.send(0, &format!("a{i}"))?;
    }
    let mut count = 0;
    for message in std::mem::take(net.inbox.get_mut(&2).context("inbox")?) {
        let received = net.groups.get_mut(&2).context("member")?.receive(&message)?;
        count += received.events.iter().filter(|e| matches!(e, FsEvent::RemovedOurselves)).count();
    }
    assert_eq!(count, 1);
    Ok(())
}

#[test]
fn the_sender_window_boundary_and_the_earliest_wanted_seq() -> Result<()> {
    let mut net = Net::new(2)?;
    net.start(&[1])?;
    net.deliver(false)?;
    let mut messages = Vec::new();
    for i in 0..1100 {
        messages.push(net.send(0, &format!("w{i}"))?);
    }
    net.clear(1);
    let member = net.groups.get_mut(&1).context("member")?;
    let delivered = messages[0].seq;
    member.receive(&messages[1080])?;
    member.receive(&messages[1030])?;
    member.receive(&messages[1024])?;
    assert!(net.pending(1).is_empty(), "seq {} past the window was queued", delivered + 1024);
    let member = net.groups.get_mut(&1).context("member")?;
    member.receive(&messages[1023])?;
    assert_eq!(net.pending(1).len(), 1, "seq {} inside the window was not queued", delivered + 1023);
    let mut fired_at = None;
    for (i, message) in messages[..1023].iter().enumerate() {
        if net.groups.get_mut(&1).context("member")?.receive(message)?.refeed && fired_at.is_none() {
            fired_at = Some(i);
        }
    }
    assert_eq!(fired_at, Some(0), "the refeed should fire once the earliest skipped message fits");
    Ok(())
}

#[test]
fn the_earliest_skipped_seq_wins_when_skips_arrive_in_ascending_order() -> Result<()> {
    let mut net = Net::new(2)?;
    net.start(&[1])?;
    net.deliver(false)?;
    let mut messages = Vec::new();
    for i in 0..1100 {
        messages.push(net.send(0, &format!("w{i}"))?);
    }
    net.clear(1);
    let member = net.groups.get_mut(&1).context("member")?;
    member.receive(&messages[1024])?;
    member.receive(&messages[1080])?;
    let mut fired_at = None;
    for (i, message) in messages[..1024].iter().enumerate() {
        if net.groups.get_mut(&1).context("member")?.receive(message)?.refeed && fired_at.is_none() {
            fired_at = Some(i);
        }
    }
    assert_eq!(fired_at, Some(0));
    Ok(())
}

#[test]
fn a_newcomer_starts_each_stream_where_the_welcome_says() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1])?;
    net.deliver(false)?;
    for i in 0..5 {
        net.send(1, &format!("old{i}"))?;
    }
    net.deliver(false)?;
    net.add(0, 2)?;
    net.deliver(false)?;
    net.send(1, "new")?;
    net.deliver(false)?;
    assert!(net.got(2, "new"));
    assert!(net.dropped[&2].is_empty(), "the newcomer processed history it should skip: {:?}", net.dropped[&2]);
    Ok(())
}

#[test]
fn unknown_senders_with_a_well_formed_clock_are_not_queued() -> Result<()> {
    let mut net = Net::new(2)?;
    net.start(&[1])?;
    net.deliver(false)?;
    let template = net.send(0, "real")?;
    net.deliver(false)?;
    for fake in 10..20u8 {
        for seq in 0..200 {
            let mut junk = template.clone();
            junk.sender = id(fake);
            junk.seq = seq;
            junk.clock = Vec::new();
            net.deliver_one(1, &junk)?;
        }
    }
    assert!(net.pending(1).is_empty(), "junk from unknown senders was queued: {}", net.pending(1).len());
    Ok(())
}

fn with_short_bundles<T>(seconds: u64, f: impl FnOnce() -> T) -> T {
    super::TEST_LIFETIME.with(|lifetime| lifetime.set(Some(seconds)));
    let result = f();
    super::TEST_LIFETIME.with(|lifetime| lifetime.set(None));
    result
}

fn newcomer_after_expiry(renew: bool) -> Result<bool> {
    let mut net = with_short_bundles(2, || Net::new_without(3, |holder, of| holder != 0 || of == 2))?;
    net.start(&[1])?;
    net.deliver(false)?;
    net.send(1, "early")?;
    net.deliver(false)?;
    assert!(net.got(0, "early"));
    std::thread::sleep(std::time::Duration::from_secs(3));
    net.groups.insert(2, FsGroup::new(id(2), id(0))?);
    net.register(0, 2)?;
    if renew {
        net.group(0).renew_bundle()?;
        net.group(1).renew_bundle()?;
        net.register(0, 1)?;
    }
    net.add(0, 2)?;
    net.deliver(false)?;
    net.send(1, "late")?;
    net.deliver(false)?;
    Ok(net.got(2, "late") && net.got(0, "late"))
}

#[test]
fn a_newcomer_reads_an_older_member_after_every_bundle_expired_only_once_they_were_renewed() -> Result<()> {
    assert!(newcomer_after_expiry(true)?, "renewed bundles must let the newcomer read the older member");
    assert!(!newcomer_after_expiry(false)?, "without renewal the newcomer can't read the older member");
    Ok(())
}

#[test]
fn a_device_that_renewed_its_bundle_still_accepts_a_welcome_made_for_its_old_one() -> Result<()> {
    let mut net = Net::new(3)?;
    net.roundtrip = true;
    net.start(&[1])?;
    net.deliver(false)?;
    let old = net.groups[&2].bundle().clone();
    net.group(2).renew_bundle()?;
    let renewed = net.groups[&2].bundle().clone();
    assert_ne!(old, renewed, "renewing must change the bundle");
    assert_eq!(old.identity_key(), renewed.identity_key(), "renewing keeps the identity key");
    let restored = FsGroup::from_bytes(id(2), &net.groups[&2].to_bytes()?)?;
    assert_eq!(restored.bundle(), &renewed, "the renewed bundle survives a restore");
    assert_eq!(latest_bundle(&net.groups[&0].registry, &id(2)), Some(old), "the admin still holds the old bundle");
    net.add(0, 2)?;
    net.deliver(false)?;
    net.send(0, "welcome made for the old prekey")?;
    net.send(2, "from the renewed device")?;
    net.deliver(false)?;
    assert!(net.got(2, "welcome made for the old prekey"));
    assert!(net.got(1, "from the renewed device"));
    Ok(())
}

#[test]
fn a_key_update_carries_every_valid_bundle_and_skipping_follows_delivery() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    net.group(1).renew_bundle()?;
    net.register(0, 1)?;
    let update = net.group(0).update()?;
    let FsContent::Control { bundles, .. } = &update.content else { panic!("an update is a control message") };
    let renewed = net.groups[&1].bundle().clone();
    assert!(bundles.iter().any(|(member, bundle)| *member == id(1) && *bundle == renewed), "the update carries the renewed bundle");
    net.broadcast(0, update.clone());
    net.deliver(false)?;
    assert_eq!(latest_bundle(&net.groups[&2].registry, &id(1)), Some(renewed), "members take the renewed bundle from the update");
    assert!(net.group(2).skip_delivered(id(0), update.seq).is_some(), "a delivered message is skipped");
    assert!(net.group(2).skip_delivered(id(0), update.seq + 1).is_none(), "the next message is not skipped");
    assert!(net.group(2).skip_delivered(id(2), 0).is_none(), "own messages are never skipped here");
    net.send(1, "after the update")?;
    net.deliver(false)?;
    assert!(net.got(2, "after the update"));
    Ok(())
}

#[test]
fn bundles_that_differ_only_in_their_unsigned_lifetime_do_not_grow_the_registry() -> Result<()> {
    use p2panda_encryption::key_bundle::{Lifetime, LongTermKeyBundle, PreKey};
    let mut admin = FsGroup::new(id(0), id(0))?;
    let member = FsGroup::new(id(1), id(0))?;
    let bundle = member.bundle().clone();
    let start = bundle.lifetime().not_before();
    let end = bundle.lifetime().not_after();
    for extra in 1..=50u64 {
        let prekey = PreKey::new(*bundle.signed_prekey(), Lifetime::from_range(start, end + extra));
        let forged = LongTermKeyBundle::new(*bundle.identity_key(), prekey, *bundle.prekey_signature());
        forged.verify()?;
        admin.register_bundle(id(1), forged)?;
    }
    assert_eq!(super::keys::bundle_count(&admin.registry, &id(1)), 1);
    assert_eq!(latest_bundle(&admin.registry, &id(1)).map(|b| b.lifetime().not_after()), Some(end + 50));
    let restored = FsGroup::from_bytes(id(0), &admin.to_bytes()?)?;
    assert_eq!(super::keys::bundle_count(&restored.registry, &id(1)), 1);
    Ok(())
}

#[test]
fn a_welcome_made_for_a_bundle_that_expired_before_the_newcomer_renewed_still_opens() -> Result<()> {
    let mut net = Net::new_without(2, |holder, of| holder != 0 || of == 1)?;
    net.groups.insert(1, with_short_bundles(2, || FsGroup::new(id(1), id(0)))?);
    net.register(0, 1)?;
    net.start(&[])?;
    net.deliver(false)?;
    net.add(0, 1)?;
    std::thread::sleep(std::time::Duration::from_secs(3));
    net.group(1).renew_bundle()?;
    net.deliver(false)?;
    net.send(0, "after the late renewal")?;
    net.deliver(false)?;
    assert!(net.got(1, "after the late renewal"), "the welcome made for the expired bundle did not open after renewing: {:?}", net.dropped);
    Ok(())
}

#[test]
fn after_a_handover_only_the_new_admin_changes_the_membership_and_everyone_keeps_reading() -> Result<()> {
    let mut net = Net::new(4)?;
    net.roundtrip = true;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    net.handover(0, 1)?;
    net.deliver(false)?;
    for n in 0..3 {
        assert_eq!(net.groups[&n].admin(), id(1), "member {n} did not switch to the new admin");
    }
    assert!(net.group(0).add(id(3)).is_err(), "the old admin still adds members");
    assert!(net.group(0).handover(id(2)).is_err(), "the old admin still hands over");
    net.register(1, 3)?;
    net.add(1, 3)?;
    net.deliver(false)?;
    net.send(3, "from the newcomer")?;
    net.send(0, "from the old admin")?;
    net.send(1, "from the new admin")?;
    net.deliver(false)?;
    for n in 0..4 {
        for text in ["from the newcomer", "from the old admin", "from the new admin"] {
            let own = (n == 3 && text == "from the newcomer") || (n == 0 && text == "from the old admin") || (n == 1 && text == "from the new admin");
            assert!(own || net.got(n, text), "member {n} missed {text:?}: {:?}", net.dropped[&n]);
        }
    }
    net.rotate(1)?;
    net.deliver(false)?;
    net.send(2, "after the new admin's update")?;
    net.deliver(false)?;
    assert!(net.got(0, "after the new admin's update") && net.got(3, "after the new admin's update"));
    let stale = forged(&mut net, 0, ControlMessage::Update)?;
    net.broadcast(0, stale);
    net.deliver(false)?;
    assert!(net.dropped[&2].iter().any(|d| d.contains("only the admin rotates keys")), "{:?}", net.dropped[&2]);
    net.assert_idle(&[1, 2, 3])
}

#[test]
fn messages_in_flight_at_a_handover_are_neither_dropped_nor_applied_early() -> Result<()> {
    for seed in 1..=20u64 {
        let mut net = Net::new(4)?;
        net.seed = seed;
        net.start(&[1, 2])?;
        net.deliver(false)?;
        net.send(2, "sent before the handover")?;
        net.handover(0, 1)?;
        net.send(0, "the old admin right after")?;
        net.deliver_only(&[1], true)?;
        net.register(1, 3)?;
        net.add(1, 3)?;
        net.send(1, "the new admin's first words")?;
        net.deliver(true)?;
        for (n, text) in [(0, "sent before the handover"), (1, "sent before the handover"), (2, "the old admin right after"), (2, "the new admin's first words"), (3, "the new admin's first words")] {
            assert!(net.got(n, text), "seed {seed}: member {n} missed {text:?}: {:?}", net.dropped[&n]);
        }
        assert_eq!(net.members(2)?, vec![id(0), id(1), id(2), id(3)], "seed {seed}");
        assert!(net.dropped.values().all(|d| d.is_empty()), "seed {seed}: {:?}", net.dropped);
        net.assert_idle(&[0, 1, 2, 3])?;
    }
    Ok(())
}

#[test]
fn a_device_whose_invite_names_the_old_admin_is_welcomed_by_the_new_one() -> Result<()> {
    let mut net = Net::new(4)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    net.handover(0, 1)?;
    net.deliver_only(&[0, 1, 2], false)?;
    net.register(1, 3)?;
    net.add(1, 3)?;
    net.deliver(true)?;
    assert_eq!(net.groups[&3].admin(), id(1));
    net.send(2, "hello newcomer")?;
    net.deliver(false)?;
    assert!(net.got(3, "hello newcomer"), "{:?}", net.dropped[&3]);
    net.send(3, "hello everyone")?;
    net.deliver(false)?;
    for n in 0..3 {
        assert!(net.got(n, "hello everyone"), "member {n}: {:?} pending {:?}", net.dropped[&n], net.pending(n));
    }
    net.assert_idle(&[0, 1, 2, 3])
}

#[test]
fn a_device_whose_invite_names_the_new_admin_reads_and_is_read() -> Result<()> {
    let mut net = Net::new_without(4, |holder, of| holder != 0 || of == 3 || holder == 3)?;
    net.groups.insert(3, FsGroup::new(id(3), id(1))?);
    for of in 0..3 {
        net.register(3, of)?;
    }
    net.start(&[1, 2])?;
    net.deliver_only(&[0, 1, 2], false)?;
    net.handover(0, 1)?;
    net.send(0, "old admin before the newcomer")?;
    net.deliver_only(&[0, 1, 2], false)?;
    net.register(1, 3)?;
    net.add(1, 3)?;
    net.deliver(true)?;
    net.send(2, "hello newcomer")?;
    net.send(0, "old admin to newcomer")?;
    net.send(3, "hello everyone")?;
    net.deliver(true)?;
    assert!(net.got(3, "hello newcomer") && net.got(3, "old admin to newcomer"), "newcomer: {:?} pending {:?}", net.dropped[&3], net.pending(3));
    for n in 0..3 {
        assert!(net.got(n, "hello everyone"), "member {n}: {:?} pending {:?}", net.dropped[&n], net.pending(n));
    }
    net.assert_idle(&[0, 1, 2, 3])
}

#[test]
fn the_admin_role_goes_only_to_another_current_member() -> Result<()> {
    let mut net = Net::new(4)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    assert!(net.group(0).handover(id(0)).is_err(), "handed over to itself");
    assert!(net.group(0).handover(id(3)).is_err(), "handed over to a non-member");
    net.remove(0, 2)?;
    net.deliver_only(&[0, 1], false)?;
    assert!(net.group(0).handover(id(2)).is_err(), "handed over to a removed member");
    net.handover(0, 1)?;
    net.deliver_only(&[0, 1], false)?;
    let to_removed = net.group(1).with_orderer(|orderer| orderer.next_message(FsContent::Handover { to: id(2) }))?;
    net.broadcast(1, to_removed);
    net.deliver_only(&[0], false)?;
    assert_eq!(net.groups[&0].admin(), id(1), "a handover to a removed member was applied");
    assert!(net.dropped[&0].iter().any(|d| d.contains("can't go to that member")), "{:?}", net.dropped[&0]);
    Ok(())
}

#[test]
fn the_role_can_go_back_to_a_former_admin_and_every_device_agrees_even_one_that_never_knew_it() -> Result<()> {
    let mut net = Net::new_without(4, |holder, of| holder != 0 || of == 3 || holder == 3)?;
    net.groups.insert(3, FsGroup::new(id(3), id(1))?);
    for of in 0..3 {
        net.register(3, of)?;
    }
    net.start(&[1, 2])?;
    net.deliver_only(&[0, 1, 2], false)?;
    net.handover(0, 1)?;
    net.deliver_only(&[0, 1, 2], false)?;
    net.register(1, 3)?;
    net.add(1, 3)?;
    net.deliver(false)?;
    net.handover(1, 3)?;
    net.deliver(false)?;
    net.handover(3, 0)?;
    net.deliver(false)?;
    for n in 0..4 {
        assert_eq!(net.groups[&n].admin(), id(0), "device {n} disagrees about the admin: {:?}", net.dropped[&n]);
    }
    net.send(0, "the admin again")?;
    net.send(3, "the newcomer")?;
    net.deliver(false)?;
    assert!(net.got(3, "the admin again") && net.got(1, "the newcomer") && net.got(2, "the newcomer"));
    assert!(net.groups[&3].admin_confirmed() && net.groups[&1].admin_confirmed());
    net.assert_idle(&[0, 1, 2, 3])
}

#[test]
fn a_member_message_with_a_long_clock_is_discarded_everywhere() -> Result<()> {
    let mut net = Net::new(4)?;
    net.start(&[1, 2, 3])?;
    net.deliver(false)?;
    net.send(1, "one")?;
    net.send(3, "three")?;
    net.deliver(false)?;
    let mut junk = net.send(2, "junk clock")?;
    net.log.pop();
    for inbox in net.inbox.values_mut() {
        inbox.pop();
    }
    junk.clock = vec![(id(0), 2), (id(1), 1), (id(3), 1)];
    junk.clock.sort();
    net.broadcast(2, junk);
    net.deliver(true)?;
    for n in [0, 1, 3] {
        assert!(!net.got(n, "junk clock"), "member {n} read a message with a long clock");
        assert!(net.dropped[&n].iter().any(|d| d.contains("more than two members")), "member {n}: {:?}", net.dropped[&n]);
    }
    net.send(2, "after the junk")?;
    net.deliver(false)?;
    assert!(net.got(0, "after the junk"));
    net.assert_idle(&[0, 1, 2, 3])
}

#[test]
fn what_the_successor_sent_before_the_handover_reached_it_is_not_an_admin_message() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    let early = forged(&mut net, 1, ControlMessage::Update)?;
    net.handover(0, 1)?;
    net.broadcast(1, early);
    net.deliver(false)?;
    assert_eq!(net.groups[&2].admin(), id(1));
    assert!(net.dropped[&2].iter().any(|d| d.contains("only the admin rotates keys")), "{:?}", net.dropped[&2]);
    net.send(0, "the old admin")?;
    net.deliver(false)?;
    assert!(net.got(2, "the old admin"), "{:?}", net.dropped[&2]);
    net.assert_idle(&[0, 2])
}

#[test]
fn a_device_that_gets_the_handover_before_the_old_admins_welcome_still_joins() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1, 2])?;
    net.deliver_only(&[0, 1], false)?;
    let handover = net.handover(0, 1)?;
    net.deliver_only(&[0, 1], false)?;
    net.deliver_one(2, &handover)?;
    net.deliver(false)?;
    assert!(net.groups[&2].is_welcomed(), "never welcomed: {:?}", net.dropped[&2]);
    assert_eq!(net.groups[&2].admin(), id(1));
    net.send(1, "from the new admin")?;
    net.send(0, "from the old admin")?;
    net.deliver(false)?;
    assert!(net.got(2, "from the new admin") && net.got(2, "from the old admin"), "{:?}", net.dropped[&2]);
    net.assert_idle(&[0, 1, 2])
}

#[test]
fn a_later_handover_planted_by_a_former_admin_does_not_redirect_a_newcomer() -> Result<()> {
    let mut net = Net::new(4)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    net.handover(0, 1)?;
    net.deliver(false)?;
    let planted = net.group(0).with_orderer(|orderer| orderer.next_message(FsContent::Handover { to: id(2) }))?;
    net.register(1, 3)?;
    net.add(1, 3)?;
    let rest = std::mem::take(net.inbox.get_mut(&3).expect("inbox exists"));
    net.deliver_one(3, &planted)?;
    for message in rest.iter().rev() {
        net.deliver_one(3, message)?;
    }
    net.deliver(false)?;
    assert!(net.groups[&3].is_welcomed(), "never welcomed: {:?}", net.dropped[&3]);
    assert_eq!(net.groups[&3].admin(), id(1), "the planted handover redirected the newcomer");
    net.send(2, "hello")?;
    net.deliver(false)?;
    assert!(net.got(3, "hello"), "{:?}", net.dropped[&3]);
    Ok(())
}

#[test]
fn a_new_admin_cannot_readd_a_device_removed_before_it_joined() -> Result<()> {
    let mut net = Net::new(4)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    net.remove(0, 2)?;
    net.deliver_only(&[0, 1], false)?;
    net.clear(2);
    net.add(0, 3)?;
    net.deliver_only(&[0, 1, 3], false)?;
    net.handover(0, 3)?;
    net.deliver_only(&[0, 1, 3], false)?;
    assert_eq!(net.groups[&3].admin(), id(3));
    assert!(net.group(3).add(id(2)).is_err(), "the new admin re-added a removed device");
    Ok(())
}

#[test]
fn a_former_admin_cannot_vouch_bundles_past_its_own_queued_handover() -> Result<()> {
    let mut net = Net::new_without(4, |holder, of| of == 3 && holder != 3)?;
    net.register(3, 0)?;
    net.register(3, 1)?;
    net.register(3, 2)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    net.send(0, "held back")?;
    let held = net.inbox.get_mut(&2).expect("inbox exists").pop().expect("a message for 2");
    let handover = net.handover(0, 1)?;
    net.deliver_only(&[0, 1], false)?;
    net.clear(2);
    net.deliver_one(2, &handover)?;
    let mut late = net.group(0).with_orderer(|orderer| orderer.next_message(FsContent::Handover { to: id(1) }))?;
    let foreign = FsGroup::new(id(3), id(0))?.bundle().clone();
    late.content = FsContent::Control {
        control: ControlMessage::Update,
        bundles: vec![(id(3), foreign)],
        direct: Vec::new(),
    };
    net.deliver_one(2, &late)?;
    assert!(latest_bundle(&net.groups[&2].registry, &id(3)).is_none(), "a former admin vouched a bundle after its handover");
    net.deliver_one(2, &held)?;
    assert_eq!(net.groups[&2].admin(), id(1));
    Ok(())
}

#[test]
fn a_newcomer_follows_the_admin_chain_term_by_term() {
    use super::orderer::OrdererState;
    let (admin, successor, planted, newcomer, third) = (id(0), id(1), id(2), id(3), id(4));
    let message = |sender: MemberId, seq: u64, clock: Vec<(MemberId, u64)>, content: FsContent| FsMessage { sender, seq, clock, content };
    let text = || FsContent::Application { generation: Default::default(), ciphertext: Vec::new() };
    let handover = |to: MemberId| FsContent::Handover { to };
    let welcome = |sender: MemberId, seq: u64, clock: Vec<(MemberId, u64)>| message(sender, seq, clock, text());
    let mut orderer = OrdererState::new(newcomer, admin);
    assert!(!orderer.hear(&message(admin, 1, Vec::new(), text())), "only handovers are recorded");
    assert!(!orderer.hear(&message(successor, 0, vec![(admin, 4)], handover(third))), "a handover from an admin that is not on the chain");
    assert!(orderer.hear(&message(admin, 5, Vec::new(), handover(planted))));
    assert_eq!(orderer.chain(), vec![(admin, 5, planted)]);
    assert!(orderer.hear(&message(admin, 3, Vec::new(), handover(successor))), "an earlier handover takes over and asks for a refeed");
    assert!(!orderer.hear(&message(admin, 7, Vec::new(), handover(planted))), "a later handover changes nothing");
    assert_eq!(orderer.chain(), vec![(admin, 3, successor)]);
    assert_eq!(orderer.welcome_hops(&welcome(admin, 2, Vec::new())), Some(Vec::new()), "a welcome from before the handover");
    assert_eq!(orderer.welcome_hops(&welcome(admin, 4, Vec::new())), None, "a welcome the old admin made after handing over");
    assert_eq!(orderer.welcome_hops(&welcome(successor, 0, vec![(admin, 3)])), None, "a successor message that never saw the handover");
    assert_eq!(orderer.welcome_hops(&welcome(successor, 0, vec![(admin, 4)])), Some(vec![(successor, 4)]));
    assert_eq!(orderer.welcome_hops(&welcome(planted, 0, vec![(admin, 8)])), None, "a welcome from the planted admin");
    assert!(orderer.hear(&message(successor, 2, vec![(admin, 4)], handover(admin))), "the role goes back to the invite's admin");
    assert_eq!(orderer.chain(), vec![(admin, 3, successor), (successor, 2, admin)], "handovers of the admin's first term don't count in its second");
    assert_eq!(orderer.welcome_hops(&welcome(admin, 8, vec![(successor, 3)])), Some(vec![(successor, 4), (admin, 3)]), "a welcome from the admin's second term");
    assert_eq!(orderer.welcome_hops(&welcome(admin, 8, vec![(successor, 2)])), None, "a welcome from the admin that never saw the hand-back");
    assert_eq!(orderer.welcome_hops(&welcome(successor, 1, vec![(admin, 4)])), Some(vec![(successor, 4)]));
    assert_eq!(orderer.welcome_hops(&welcome(successor, 3, vec![(admin, 4)])), None, "a welcome the successor made after handing back");
    let mut retried = orderer.clone();
    for (to, since) in orderer.welcome_hops(&welcome(admin, 8, vec![(successor, 3)])).expect("hops") {
        retried.hand_over(to, since);
    }
    assert_eq!(retried.welcome_hops(&welcome(admin, 8, vec![(successor, 3)])), Some(Vec::new()), "a retried welcome applied its hops again");

    let mut orderer = OrdererState::new(newcomer, admin);
    orderer.hear(&message(admin, 3, Vec::new(), handover(admin)));
    orderer.hear(&message(admin, 4, Vec::new(), handover(successor)));
    assert_eq!(orderer.chain(), vec![(admin, 4, successor)], "a handover to the sender itself made a term");

    let mut orderer = OrdererState::new(newcomer, admin);
    orderer.hear(&message(admin, 3, Vec::new(), handover(successor)));
    orderer.hear(&message(successor, 1, vec![(admin, 3)], handover(planted)));
    assert_eq!(orderer.chain(), vec![(admin, 3, successor)], "a handover the successor sent before it saw its own handover was followed");
    let mut orderer = OrdererState::new(newcomer, admin);
    orderer.hear(&message(admin, 3, Vec::new(), handover(successor)));
    orderer.hear(&message(successor, 1, vec![(admin, 4)], handover(third)));
    orderer.hear(&message(third, 0, vec![(admin, 4), (successor, 2)], handover(successor)));
    assert_eq!(
        orderer.chain(),
        vec![(admin, 3, successor), (successor, 1, third), (third, 0, successor)],
        "a returning admin's next handover must come after its last one on the chain"
    );
    let mut orderer = OrdererState::new(newcomer, admin);
    orderer.hear(&message(admin, 3, Vec::new(), handover(successor)));
    orderer.hear(&message(successor, 1, vec![(admin, 1000)], handover(admin)));
    orderer.hear(&message(admin, 5, vec![(successor, 1000)], handover(successor)));
    assert_eq!(
        orderer.chain(),
        vec![(admin, 3, successor), (successor, 1, admin), (admin, 5, successor)],
        "handovers with clocks claiming far ahead must not make the chain loop"
    );
    let mut orderer = OrdererState::new(newcomer, admin);
    for seq in (10..90).rev() {
        orderer.hear(&message(admin, seq, Vec::new(), handover(planted)));
    }
    assert!(!orderer.hear(&message(admin, 95, Vec::new(), handover(successor))), "a handover past a full cap was kept");
    assert!(orderer.hear(&message(admin, 3, Vec::new(), handover(successor))), "an earlier handover did not evict the highest");
    assert_eq!(orderer.chain(), vec![(admin, 3, successor)]);
}

#[test]
fn a_former_admin_waits_only_for_its_own_successor_to_confirm() -> Result<()> {
    let mut net = Net::new(3)?;
    net.start(&[1, 2])?;
    net.deliver(false)?;
    assert!(net.groups[&0].admin_confirmed());
    net.handover(0, 1)?;
    net.deliver(false)?;
    assert!(!net.groups[&0].admin_confirmed(), "confirmed before the successor sent anything as admin");
    net.send(1, "the new admin")?;
    net.deliver(false)?;
    assert!(net.groups[&0].admin_confirmed());
    net.handover(1, 2)?;
    net.deliver_only(&[0, 1], false)?;
    assert!(net.groups[&0].admin_confirmed(), "a later handover took back a confirmed handover");
    assert!(!net.groups[&1].admin_confirmed());
    Ok(())
}

#[test]
fn a_device_admitted_after_the_role_came_back_joins_with_a_fresh_invite() -> Result<()> {
    let mut net = Net::new_without(3, |holder, of| holder != 0 || of == 2)?;
    net.start(&[1])?;
    net.deliver(false)?;
    net.handover(0, 1)?;
    net.deliver(false)?;
    net.send(1, "the second admin")?;
    net.handover(1, 0)?;
    net.deliver(false)?;
    assert_eq!(net.groups[&0].admin(), id(0));
    net.register(0, 2)?;
    net.add(0, 2)?;
    net.clear(2);
    let log: Vec<FsMessage> = net.log.iter().filter(|(from, _)| *from != 2).map(|(_, message)| message.clone()).collect();
    for message in &log {
        net.deliver_one(2, message)?;
    }
    net.deliver(false)?;
    assert!(net.groups[&2].is_welcomed(), "a device admitted in the admin's second term never joined: {:?}", net.dropped[&2]);
    assert_eq!(net.groups[&2].admin(), id(0));
    net.send(1, "hello newcomer")?;
    net.send(0, "from the admin")?;
    net.deliver(false)?;
    assert!(net.got(2, "hello newcomer") && net.got(2, "from the admin"), "{:?}", net.dropped[&2]);
    net.assert_idle(&[0, 1, 2])
}
