use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use data_encoding::HEXLOWER;
use iroh_docs::AuthorId;
use serde::{Deserialize, Serialize};
use std::sync::{Arc, Mutex as StdMutex};

use tokio::sync::Mutex;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::crypto;
use crate::events::{ArchiveStatus, ArchiveView};
use crate::room::MessageContent;
use crate::storage::atomic_write;
use crate::threshold::{self, Answer, Blind, Commit, Complaint, Confirm, Dkg, EpochKey, KeyWindow, Params, PublicKey, RoomRoot, SecretShare, Shares};

pub(crate) const STATE_KEY_CONTEXT: &str = "blabber archive state key v1";
const STATE_AAD: &[u8] = b"blabber archive state v1";
const CHAT_AAD: &[u8] = b"blabber archive chat v1";
const NOT_READY: &str = "the room's keys are not ready yet";
const CLOCK_OUTSIDE: &str = "this device's clock is outside the room's key window";
const DAY_MS: u64 = 86_400_000;
const KEEP_DAYS: u32 = 7;
const FLOOR_DAYS: u32 = 37;
const AHEAD_DAYS: u32 = 30;
const UNLOCK_AAD: &[u8] = b"blabber archive unlock v1";
const POINTS_AAD: &[u8] = b"blabber archive request v1";
const REQUEST_TTL_MS: u64 = DAY_MS;
pub(crate) const UNLOCK_SEGMENTS: usize = threshold::MAX_SEGMENTS;
const KIND_REQUEST: u8 = 1;
const KIND_ANSWER: u8 = 2;
const KIND_CLOSED: u8 = 3;

pub(crate) fn day_of(ms: u64) -> u32 {
    u32::try_from(ms / DAY_MS).unwrap_or(u32::MAX)
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct ArchiveSpec {
    pub(crate) k: u8,
    pub(crate) shareholders: Vec<[u8; 32]>,
}

impl ArchiveSpec {
    pub(crate) fn new(k: u8, shareholders: Vec<[u8; 32]>) -> Result<Self> {
        let params = Params::new(Uuid::nil(), Uuid::nil(), k, shareholders)?;
        Ok(Self { k, shareholders: params.shareholders().to_vec() })
    }

    pub(crate) fn lists(&self, device: &[u8; 32]) -> bool {
        self.shareholders.contains(device)
    }

    fn params(&self, space: Uuid, room: Uuid) -> Result<Params> {
        Params::new(space, room, self.k, self.shareholders.clone())
    }
}

#[derive(Serialize, Deserialize)]
enum ArchiveBody {
    Commit(Box<Commit>),
    Shares(Shares),
    Verdict(Verdict),
    Chat { e: u32, ciphertext: Vec<u8> },
    UnlockRequest { request: Uuid, e: u32, ciphertext: Vec<u8> },
    Answer { request: Uuid, e: u32, ciphertext: Vec<u8> },
    UnlockClosed { request: Uuid, e: u32, ciphertext: Vec<u8> },
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
struct Listed {
    received_at: u64,
    answered: bool,
}

type RequestKey = (u32, Uuid);

#[derive(Serialize, Deserialize, Default)]
struct Unlocks {
    own: Option<Uuid>,
    listed: BTreeMap<RequestKey, Listed>,
    closed: BTreeMap<RequestKey, u64>,
}

enum Unlock {
    Request { request: Uuid, from: u32, points: Vec<[u8; 32]> },
    Answer { request: Uuid, from: u32, answer: Box<Answer> },
    Closed { request: Uuid, from: u32 },
}

pub(crate) struct Pending {
    blind: Blind,
    answers: Vec<(u32, Answer)>,
    generation: u64,
}

impl Pending {
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn request(&self) -> Uuid {
        self.blind.request_id()
    }

    pub(crate) fn combine(&self, public: &PublicKey, dev: &[u8; 32]) -> Result<Vec<(Uuid, Zeroizing<[u8; 32]>)>> {
        let keys = self.blind.combine(public, &self.answers, dev)?;
        Ok(self.blind.segments().into_iter().zip(keys).collect())
    }
}

pub(crate) enum Effect {
    Write { room: Uuid, from: u32, request: Uuid, points: Vec<[u8; 32]> },
    Delete { room: Uuid, from: u32, request: Uuid },
}

fn unlock_aad(ctx: &[u8; 32], sender: &[u8; 32], kind: u8, request: Uuid, e: u32) -> Vec<u8> {
    [UNLOCK_AAD, ctx.as_slice(), sender.as_slice(), &[kind], request.as_bytes(), &e.to_le_bytes()].concat()
}

#[derive(Serialize, Deserialize, Clone, PartialEq, Eq)]
enum Verdict {
    Confirm(Confirm),
    Complaint(Complaint),
}

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
enum Stage {
    SettingUp,
    Ready,
    Failed,
}

#[derive(Serialize, Deserialize, Default)]
struct Secrets {
    dkg: Option<Box<Dkg>>,
    share: Option<Box<SecretShare>>,
    root: Option<Box<RoomRoot>>,
}

#[derive(Serialize, Deserialize, Default)]
struct Live {
    window: Option<Box<KeyWindow>>,
    newest: BTreeMap<u32, u32>,
    high: Option<u32>,
}

type Opened = (MessageContent, u64);

fn chat_aad(ctx: &[u8; 32], sender: &[u8; 32], e: u32) -> Vec<u8> {
    [CHAT_AAD, ctx.as_slice(), sender.as_slice(), &e.to_le_bytes()].concat()
}

fn seal_chat(key: &EpochKey, ctx: &[u8; 32], sender: &[u8; 32], e: u32, content: &MessageContent, sent_at: u64) -> Result<Vec<u8>> {
    let plaintext = secret_bytes(&(content, sent_at))?;
    crypto::encrypt(&key.chat(), &plaintext, &chat_aad(ctx, sender, e))
}

fn open_chat(key: &EpochKey, ctx: &[u8; 32], sender: &[u8; 32], e: u32, ciphertext: &[u8]) -> Option<Opened> {
    let plaintext = Zeroizing::new(crypto::decrypt(&key.chat(), ciphertext, &chat_aad(ctx, sender, e)).ok()?);
    postcard::from_bytes(&plaintext).ok()
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RoomArchive {
    spec: ArchiveSpec,
    index: u32,
    stage: Stage,
    commits: Vec<Option<Commit>>,
    shares: Vec<Option<Shares>>,
    verdicts: Vec<Option<Verdict>>,
    shares_owed: bool,
    confirm: Option<Confirm>,
    secrets: Secrets,
    public: Option<PublicKey>,
    fingerprint: Option<[u8; 16]>,
    owed: Vec<Vec<u8>>,
    live: Live,
    unlocks: Unlocks,
}

pub(crate) struct Outcome {
    pub(crate) changed: bool,
    pub(crate) send: Vec<Vec<u8>>,
    pub(crate) opened: Option<Opened>,
    pub(crate) listed: bool,
    pub(crate) combine: Option<Pending>,
}


fn encode(body: &ArchiveBody) -> Result<Vec<u8>> {
    Ok(postcard::to_allocvec(body)?)
}

impl RoomArchive {
    fn start(params: &Params, spec: &ArchiveSpec, me: &[u8; 32]) -> Result<Self> {
        let (dkg, commit) = Dkg::start(params, me)?;
        let n = params.n() as usize;
        Ok(Self {
            spec: spec.clone(),
            index: dkg.index(),
            stage: Stage::SettingUp,
            commits: vec![None; n],
            shares: vec![None; n],
            verdicts: vec![None; n],
            shares_owed: false,
            confirm: None,
            owed: vec![encode(&ArchiveBody::Commit(Box::new(commit)))?],
            secrets: Secrets { dkg: Some(Box::new(dkg)), share: None, root: None },
            public: None,
            fingerprint: None,
            live: Live::default(),
            unlocks: Unlocks::default(),
        })
    }

    fn status(&self) -> ArchiveStatus {
        match self.stage {
            Stage::SettingUp => ArchiveStatus::SettingUp,
            Stage::Failed => ArchiveStatus::Failed,
            Stage::Ready => ArchiveStatus::Unlocked,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn receive(&mut self, params: &Params, sender: &[u8; 32], body: &[u8], today: u32, current: &HashSet<[u8; 32]>, deliverable: bool) -> (bool, Option<Opened>, Option<Unlock>) {
        let Some(from) = params.index_of(sender) else { return (false, None, None) };
        let Ok(body) = postcard::from_bytes::<ArchiveBody>(body) else { return (false, None, None) };
        match body {
            ArchiveBody::Chat { .. } if !deliverable => (false, None, None),
            ArchiveBody::Chat { e, ciphertext } => {
                let (changed, opened) = self.open(params, from, sender, e, &ciphertext, today, current);
                (changed, opened, None)
            }
            ArchiveBody::UnlockRequest { request, e, ciphertext } if from != self.index => {
                let points = self
                    .open_unlock(params, sender, KIND_REQUEST, request, e, &ciphertext, today)
                    .and_then(|plaintext| postcard::from_bytes::<Vec<[u8; 32]>>(&plaintext).ok())
                    .filter(|points| !points.is_empty() && points.len() <= threshold::MAX_SEGMENTS);
                (false, None, points.map(|points| Unlock::Request { request, from, points }))
            }
            ArchiveBody::Answer { request, e, ciphertext } if self.unlocks.own == Some(request) && from != self.index => {
                let answer = self
                    .open_unlock(params, sender, KIND_ANSWER, request, e, &ciphertext, today)
                    .and_then(|plaintext| postcard::from_bytes::<Answer>(&plaintext).ok());
                (false, None, answer.map(|answer| Unlock::Answer { request, from, answer: Box::new(answer) }))
            }
            ArchiveBody::UnlockClosed { request, e, ciphertext } if self.unlocks.listed.contains_key(&(from, request)) => {
                let closed = self.open_unlock(params, sender, KIND_CLOSED, request, e, &ciphertext, today).is_some();
                (false, None, closed.then_some(Unlock::Closed { request, from }))
            }
            ArchiveBody::UnlockRequest { .. } | ArchiveBody::Answer { .. } | ArchiveBody::UnlockClosed { .. } => (false, None, None),
            body => (self.set_up(params, from, body), None, None),
        }
    }

    fn seal_unlock(&mut self, params: &Params, me: &[u8; 32], kind: u8, request: Uuid, today: u32, plaintext: &[u8]) -> Result<Vec<u8>> {
        let key = self.epoch_key(params, today).context(CLOCK_OUTSIDE)?;
        let ciphertext = crypto::encrypt(&key.unlock(), plaintext, &unlock_aad(params.ctx(), me, kind, request, today))?;
        let e = today;
        encode(&match kind {
            KIND_REQUEST => ArchiveBody::UnlockRequest { request, e, ciphertext },
            KIND_ANSWER => ArchiveBody::Answer { request, e, ciphertext },
            _ => ArchiveBody::UnlockClosed { request, e, ciphertext },
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn open_unlock(&mut self, params: &Params, sender: &[u8; 32], kind: u8, request: Uuid, e: u32, ciphertext: &[u8], today: u32) -> Option<Zeroizing<Vec<u8>>> {
        let below = self.live.window.as_ref().is_some_and(|window| e < window.low());
        if self.stage != Stage::Ready || below || e > today.saturating_add(AHEAD_DAYS) {
            return None;
        }
        let key = self.epoch_key(params, e)?;
        crypto::decrypt(&key.unlock(), ciphertext, &unlock_aad(params.ctx(), sender, kind, request, e)).ok()
    }

    fn owe_unlock(&mut self, params: &Params, kind: u8, request: Uuid, today: u32, plaintext: &[u8]) -> Result<()> {
        let me = params.shareholders()[self.index as usize - 1];
        let body = self.seal_unlock(params, &me, kind, request, today, plaintext)?;
        self.owed.push(body);
        Ok(())
    }

    fn close_own(&mut self, params: &Params, today: u32) -> bool {
        let Some(request) = self.unlocks.own.take() else { return false };
        if let Err(e) = self.owe_unlock(params, KIND_CLOSED, request, today, &[]) {
            eprintln!("[archive] cannot close the unlock request {request}: {e:#}");
        }
        true
    }

    fn set_up(&mut self, params: &Params, from: u32, body: ArchiveBody) -> bool {
        if self.stage != Stage::SettingUp {
            return false;
        }
        let slot = from as usize - 1;
        match body {
            ArchiveBody::Commit(commit) => {
                if self.commits[slot].is_some() {
                    return false;
                }
                if !threshold::verify_commit(params, from, &commit) {
                    self.fail();
                    return true;
                }
                self.commits[slot] = Some(*commit);
            }
            ArchiveBody::Shares(shares) => {
                if from == self.index || self.shares[slot].is_some() {
                    return false;
                }
                self.shares[slot] = Some(shares);
            }
            ArchiveBody::Verdict(verdict) => {
                if self.verdicts[slot].is_some() {
                    return false;
                }
                self.verdicts[slot] = Some(verdict);
            }
            ArchiveBody::Chat { .. } | ArchiveBody::UnlockRequest { .. } | ArchiveBody::Answer { .. } | ArchiveBody::UnlockClosed { .. } => return false,
        }
        if self.advance(params).is_err() {
            self.fail();
        }
        true
    }

    fn advance(&mut self, params: &Params) -> Result<(), ()> {
        self.check_verdicts()?;
        let Some(commits) = self.commits.iter().cloned().collect::<Option<Vec<Commit>>>() else { return Ok(()) };
        if !self.shares_owed {
            let shares = self.secrets.dkg.as_ref().ok_or(())?.shares(&commits).map_err(|_| ())?;
            self.owe(&ArchiveBody::Shares(shares))?;
            self.shares_owed = true;
        }
        if self.confirm.is_none() {
            let Some(received) = self.received_shares() else { return Ok(()) };
            let finished = self.secrets.dkg.as_ref().ok_or(())?.finish(&commits, &received);
            self.secrets.dkg = None;
            match finished {
                Ok((share, root, confirm)) => {
                    self.owe(&ArchiveBody::Verdict(Verdict::Confirm(confirm.clone())))?;
                    self.secrets.share = Some(Box::new(share));
                    self.secrets.root = Some(Box::new(root));
                    self.confirm = Some(confirm);
                }
                Err(complaint) => {
                    self.owe(&ArchiveBody::Verdict(Verdict::Complaint(complaint)))?;
                    return Err(());
                }
            }
            self.check_verdicts()?;
        }
        if self.verdicts.iter().all(Option::is_some) {
            let public = threshold::public_key(params, &commits).ok_or(())?;
            self.fingerprint = Some(threshold::fingerprint(params, &public));
            self.public = Some(public);
            self.stage = Stage::Ready;
            self.clear_transcript();
        }
        Ok(())
    }

    fn epoch_key(&mut self, params: &Params, e: u32) -> Option<EpochKey> {
        match (&mut self.live.window, &self.secrets.root) {
            (Some(window), _) => window.key(e),
            (None, Some(root)) => Some(root.key(params, e)),
            (None, None) => None,
        }
    }

    fn seal(&mut self, params: &Params, me: &[u8; 32], content: &MessageContent, sent_at: u64, today: u32) -> Result<Vec<u8>> {
        let e = day_of(sent_at);
        if e > today.saturating_add(AHEAD_DAYS) {
            bail!(CLOCK_OUTSIDE);
        }
        let key = self.epoch_key(params, e).context(CLOCK_OUTSIDE)?;
        let ciphertext = seal_chat(&key, params.ctx(), me, e, content, sent_at)?;
        encode(&ArchiveBody::Chat { e, ciphertext })
    }

    #[allow(clippy::too_many_arguments)]
    fn open(&mut self, params: &Params, from: u32, sender: &[u8; 32], e: u32, ciphertext: &[u8], today: u32, current: &HashSet<[u8; 32]>) -> (bool, Option<Opened>) {
        if self.stage == Stage::Failed {
            return (false, None);
        }
        let below = self.live.window.as_ref().is_some_and(|window| e < window.low());
        if below || e > today.saturating_add(AHEAD_DAYS) {
            eprintln!("[archive] dropping a message of day {e} outside the key window (today {today})");
            return (false, None);
        }
        let opened = self.epoch_key(params, e).and_then(|key| open_chat(&key, params.ctx(), sender, e, ciphertext));
        let Some((content, sent_at)) = opened.filter(|(_, sent_at)| day_of(*sent_at) == e) else {
            eprintln!("[archive] dropping a message of day {e} that does not open");
            return (false, None);
        };
        let changed = from != self.index && self.advance_window(params, from, e, today, current);
        (changed, Some((content, sent_at)))
    }

    fn advance_window(&mut self, params: &Params, from: u32, e: u32, today: u32, current: &HashSet<[u8; 32]>) -> bool {
        let mut changed = false;
        if self.live.newest.get(&from).is_none_or(|&newest| newest < e) {
            self.live.newest.insert(from, e);
            changed = true;
        }
        let others: Vec<u32> = (1..=params.n())
            .filter(|&index| index != self.index && current.contains(&params.shareholders()[index as usize - 1]))
            .collect();
        let lowest = others.iter().map(|index| self.live.newest.get(index).copied()).collect::<Option<Vec<u32>>>();
        if let Some(candidate) = lowest.filter(|seen| !seen.is_empty()).and_then(|seen| seen.into_iter().min()).map(|lowest| lowest.min(today))
            && self.live.high.is_none_or(|high| high < candidate)
        {
            self.live.high = Some(candidate);
            changed = true;
        }
        let floor = self.live.newest.values().max().map(|&newest| newest.min(today).saturating_sub(FLOOR_DAYS));
        let low = [self.live.high.map(|high| high.saturating_sub(KEEP_DAYS)), floor].into_iter().flatten().max().unwrap_or(0);
        if let Some(root) = self.secrets.root.take() {
            self.live.window = Some(Box::new(root.window(params, low)));
            changed = true;
        } else if let Some(window) = self.live.window.as_mut().filter(|window| window.low() < low) {
            window.erase_below(low);
            changed = true;
        }
        changed
    }

    fn check_verdicts(&self) -> Result<(), ()> {
        for verdict in self.verdicts.iter().flatten() {
            match (verdict, &self.confirm) {
                (Verdict::Complaint(_), _) => return Err(()),
                (Verdict::Confirm(theirs), Some(ours)) if theirs != ours => return Err(()),
                _ => {}
            }
        }
        Ok(())
    }

    fn received_shares(&self) -> Option<Vec<(u32, Shares)>> {
        (1..=self.commits.len() as u32)
            .filter(|&from| from != self.index)
            .map(|from| self.shares[from as usize - 1].clone().map(|shares| (from, shares)))
            .collect()
    }

    fn owe(&mut self, body: &ArchiveBody) -> Result<(), ()> {
        self.owed.push(encode(body).map_err(|_| ())?);
        Ok(())
    }

    fn fail(&mut self) {
        self.stage = Stage::Failed;
        self.secrets = Secrets::default();
        self.live = Live::default();
        self.confirm = None;
        self.clear_transcript();
    }

    fn clear_transcript(&mut self) {
        self.secrets.dkg = None;
        self.commits.clear();
        self.shares.clear();
        self.verdicts.clear();
    }
}

#[derive(Serialize, Deserialize, Default)]
pub(crate) struct ArchiveFile {
    rooms: BTreeMap<Uuid, RoomArchive>,
    #[serde(skip)]
    pending: HashMap<Uuid, Pending>,
    #[serde(skip)]
    points: HashMap<(Uuid, u32, Uuid), Vec<[u8; 32]>>,
    #[serde(skip)]
    combining: HashMap<Uuid, (u32, u32)>,
    #[serde(skip)]
    effects: Vec<Effect>,
}

impl ArchiveFile {
    pub(crate) fn has(&self, room: Uuid) -> bool {
        self.rooms.contains_key(&room)
    }

    pub(crate) fn remove(&mut self, room: Uuid) -> (bool, bool) {
        self.pending.remove(&room);
        self.combining.remove(&room);
        self.points.retain(|(listed, _, _), _| *listed != room);
        match self.rooms.remove(&room) {
            Some(archive) => (true, archive.unlocks.listed.values().any(|listed| !listed.answered)),
            None => (false, false),
        }
    }

    pub(crate) fn initialize(&mut self, space: Uuid, specs: &[(Uuid, ArchiveSpec)], me: &[u8; 32]) -> bool {
        let mut added = false;
        for (room, spec) in specs {
            if self.rooms.contains_key(room) || !spec.lists(me) {
                continue;
            }
            match spec.params(space, *room).and_then(|params| RoomArchive::start(&params, spec, me)) {
                Ok(archive) => {
                    self.rooms.insert(*room, archive);
                    added = true;
                }
                Err(e) => eprintln!("[archive {room}] cannot start the key generation: {e:#}"),
            }
        }
        added
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn receive(
        &mut self,
        space: Uuid,
        spec: Option<&ArchiveSpec>,
        room: Uuid,
        sender: &[u8; 32],
        body: &[u8],
        now: u64,
        current: &HashSet<[u8; 32]>,
        deliverable: bool,
    ) -> Outcome {
        let mut outcome = Outcome { changed: false, send: Vec::new(), opened: None, listed: false, combine: None };
        let Some(archive) = self.rooms.get_mut(&room) else { return outcome };
        if spec != Some(&archive.spec) {
            return outcome;
        }
        let Ok(params) = archive.spec.params(space, room) else { return outcome };
        let (changed, opened, unlock) = archive.receive(&params, sender, body, day_of(now), current, deliverable);
        outcome.changed = changed;
        outcome.opened = opened;
        if let Some(unlock) = unlock {
            self.apply_unlock(room, &params, unlock, now, current, &mut outcome);
        }
        if outcome.changed {
            outcome.send = self.rooms[&room].owed.clone();
        }
        outcome
    }

    fn request_known(&self, request: Uuid) -> bool {
        self.rooms.values().any(|archive| {
            archive.unlocks.listed.keys().chain(archive.unlocks.closed.keys()).any(|(_, known)| *known == request)
        })
    }

    fn apply_unlock(&mut self, room: Uuid, params: &Params, unlock: Unlock, now: u64, current: &HashSet<[u8; 32]>, outcome: &mut Outcome) {
        if matches!(&unlock, Unlock::Request { request, .. } if self.request_known(*request)) {
            return;
        }
        let Some(archive) = self.rooms.get_mut(&room) else { return };
        match unlock {
            Unlock::Request { request, from, points } => {
                let device = params.shareholders()[from as usize - 1];
                let key = (from, request);
                if !current.contains(&device) {
                    return;
                }
                let older: Vec<RequestKey> = archive.unlocks.listed.keys().filter(|(sender, _)| *sender == from).copied().collect();
                for old in older {
                    archive.unlocks.listed.remove(&old);
                    archive.unlocks.closed.insert(old, now);
                    self.points.remove(&(room, old.0, old.1));
                    self.effects.push(Effect::Delete { room, from: old.0, request: old.1 });
                }
                archive.unlocks.listed.insert(key, Listed { received_at: now, answered: false });
                self.points.insert((room, from, request), points.clone());
                self.effects.push(Effect::Write { room, from, request, points });
                outcome.changed = true;
                outcome.listed = true;
            }
            Unlock::Answer { request, from, answer } => {
                let Some(public) = archive.public.clone() else { return };
                let Some(pending) = self.pending.get_mut(&room).filter(|pending| pending.blind.request_id() == request) else { return };
                if pending.answers.iter().any(|(index, _)| *index == from) || !pending.blind.verifies(&public, from, &answer) {
                    return;
                }
                pending.answers.push((from, *answer));
                if pending.answers.len() >= usize::from(params.k()) {
                    let approvals = pending.answers.len() as u32;
                    self.combining.insert(room, (approvals, u32::from(params.k())));
                    outcome.combine = self.pending.remove(&room);
                }
            }
            Unlock::Closed { request, from } => {
                archive.unlocks.listed.remove(&(from, request));
                archive.unlocks.closed.insert((from, request), now);
                self.points.remove(&(room, from, request));
                self.effects.push(Effect::Delete { room, from, request });
                outcome.changed = true;
                outcome.listed = true;
            }
        }
    }

    pub(crate) fn start_unlock(&mut self, space: Uuid, room: Uuid, blind: Blind, points: Vec<[u8; 32]>, generation: u64, now: u64) -> Result<Option<Pending>> {
        self.ready(room)?;
        let archive = self.rooms.get_mut(&room).context(NOT_READY)?;
        let params = archive.spec.params(space, room)?;
        let today = day_of(now);
        archive.close_own(&params, today);
        self.combining.remove(&room);
        let share = archive.secrets.share.as_ref().context(NOT_READY)?;
        let own = blind.own_answer(share)?;
        let request = blind.request_id();
        archive.owe_unlock(&params, KIND_REQUEST, request, today, &postcard::to_allocvec(&points)?)?;
        archive.unlocks.own = Some(request);
        let pending = Pending { blind, answers: vec![(archive.index, own)], generation };
        if pending.answers.len() >= usize::from(params.k()) {
            self.combining.insert(room, (1, u32::from(params.k())));
            return Ok(Some(pending));
        }
        self.pending.insert(room, pending);
        Ok(None)
    }

    pub(crate) fn close_unlock(&mut self, space: Uuid, room: Uuid, request: Option<Uuid>, now: u64) -> bool {
        let Some(archive) = self.rooms.get_mut(&room) else { return false };
        if request.is_some_and(|request| archive.unlocks.own != Some(request)) {
            return false;
        }
        self.pending.remove(&room);
        self.combining.remove(&room);
        let Ok(params) = archive.spec.params(space, room) else { return false };
        archive.close_own(&params, day_of(now))
    }

    pub(crate) fn close_stale_unlocks(&mut self, space: Uuid, now: u64) -> bool {
        let rooms: Vec<Uuid> = self.rooms.iter().filter(|(_, archive)| archive.unlocks.own.is_some()).map(|(room, _)| *room).collect();
        let mut closed = false;
        for room in rooms {
            closed |= self.close_unlock(space, room, None, now);
        }
        closed
    }

    pub(crate) fn unlock_progress(&self, room: Uuid) -> Option<(u32, u32)> {
        if let Some(progress) = self.combining.get(&room) {
            return Some(*progress);
        }
        let pending = self.pending.get(&room)?;
        Some((pending.answers.len() as u32, u32::from(self.rooms.get(&room)?.spec.k)))
    }

    pub(crate) fn share(&mut self, space: Uuid, room: Uuid, requests: &[Uuid], now: u64, current: &HashSet<[u8; 32]>) -> Vec<Uuid> {
        let mut answered = Vec::new();
        let Some(archive) = self.rooms.get_mut(&room).filter(|archive| archive.stage == Stage::Ready) else { return answered };
        let Ok(params) = archive.spec.params(space, room) else { return answered };
        let open: Vec<RequestKey> = archive
            .unlocks
            .listed
            .iter()
            .filter(|((from, request), listed)| {
                requests.contains(request)
                    && !listed.answered
                    && listed.received_at + REQUEST_TTL_MS > now
                    && current.contains(&archive.spec.shareholders[*from as usize - 1])
            })
            .map(|(key, _)| *key)
            .collect();
        for (from, request) in open {
            let (Some(points), Some(share)) = (self.points.get(&(room, from, request)), archive.secrets.share.as_ref()) else { continue };
            let sealed = threshold::answer(share, &params, request, points)
                .and_then(|answer| Ok(postcard::to_allocvec(&answer)?))
                .and_then(|plaintext| archive.owe_unlock(&params, KIND_ANSWER, request, day_of(now), &plaintext));
            match sealed {
                Ok(()) => {
                    if let Some(listed) = archive.unlocks.listed.get_mut(&(from, request)) {
                        listed.answered = true;
                    }
                    answered.push(request);
                }
                Err(e) => eprintln!("[archive {room}] cannot answer the unlock request {request}: {e:#}"),
            }
        }
        answered
    }

    pub(crate) fn unlock_requests(&self, room: Uuid, now: u64, current: &HashSet<[u8; 32]>) -> Vec<(Uuid, [u8; 32], u64)> {
        let Some(archive) = self.rooms.get(&room) else { return Vec::new() };
        archive
            .unlocks
            .listed
            .iter()
            .filter(|(_, listed)| !listed.answered && listed.received_at + REQUEST_TTL_MS > now)
            .map(|((from, request), listed)| (*request, archive.spec.shareholders[*from as usize - 1], listed.received_at))
            .filter(|(_, device, _)| current.contains(device))
            .collect()
    }

    pub(crate) fn expire_unlocks(&mut self, now: u64, current: &HashSet<[u8; 32]>) -> (bool, bool) {
        let (mut changed, mut listed) = (false, false);
        for (room, archive) in self.rooms.iter_mut() {
            let shareholders = archive.spec.shareholders.clone();
            let gone: Vec<RequestKey> = archive
                .unlocks
                .listed
                .iter()
                .filter(|((from, _), entry)| entry.received_at + REQUEST_TTL_MS <= now || !current.contains(&shareholders[*from as usize - 1]))
                .map(|(key, _)| *key)
                .collect();
            for (from, request) in gone {
                archive.unlocks.listed.remove(&(from, request));
                archive.unlocks.closed.insert((from, request), now);
                self.points.remove(&(*room, from, request));
                self.effects.push(Effect::Delete { room: *room, from, request });
                changed = true;
                listed = true;
            }
            let before = archive.unlocks.closed.len();
            archive.unlocks.closed.retain(|_, at| *at + 2 * REQUEST_TTL_MS > now);
            changed |= archive.unlocks.closed.len() != before;
        }
        (changed, listed)
    }

    fn listed_requests(&self) -> Vec<(Uuid, u32, Uuid)> {
        self.rooms.iter().flat_map(|(room, archive)| archive.unlocks.listed.keys().map(|(from, request)| (*room, *from, *request))).collect()
    }

    pub(crate) fn ready(&self, room: Uuid) -> Result<()> {
        match self.rooms.get(&room) {
            Some(archive) if archive.stage == Stage::Ready => Ok(()),
            _ => bail!(NOT_READY),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) fn seal(&mut self, space: Uuid, room: Uuid, me: &[u8; 32], content: &MessageContent, sent_at: u64, today: u32) -> Result<Vec<u8>> {
        self.ready(room)?;
        let archive = self.rooms.get_mut(&room).context(NOT_READY)?;
        let params = archive.spec.params(space, room)?;
        archive.seal(&params, me, content, sent_at, today)
    }

    pub(crate) fn sealing(&self, space: Uuid, room: Uuid) -> Option<(Params, PublicKey)> {
        let archive = self.rooms.get(&room).filter(|archive| archive.stage == Stage::Ready)?;
        Some((archive.spec.params(space, room).ok()?, archive.public.clone()?))
    }

    fn ready_rooms(&self) -> HashSet<Uuid> {
        self.rooms.iter().filter(|(_, archive)| archive.stage == Stage::Ready).map(|(room, _)| *room).collect()
    }

    pub(crate) fn owed(&self) -> Vec<(Uuid, Vec<u8>)> {
        self.rooms.iter().flat_map(|(room, archive)| archive.owed.iter().map(|body| (*room, body.clone()))).collect()
    }

    pub(crate) fn sent(&mut self, room: Uuid, body: &[u8]) {
        if let Some(archive) = self.rooms.get_mut(&room)
            && archive.owed.first().is_some_and(|first| first == body)
        {
            archive.owed.remove(0);
        }
    }

    pub(crate) fn view(&self, room: Uuid, spec: &ArchiveSpec, current: &HashSet<[u8; 32]>) -> ArchiveView {
        let archive = self.rooms.get(&room);
        let available = spec.shareholders.iter().filter(|device| current.contains(*device)).count();
        ArchiveView {
            status: archive.map(RoomArchive::status).unwrap_or(ArchiveStatus::SettingUp),
            k: spec.k,
            shareholders: spec.shareholders.iter().map(|device| AuthorId::from(device).to_string()).collect(),
            available,
            reopenable: available >= usize::from(spec.k),
            fingerprint: archive.and_then(|archive| archive.fingerprint).map(|fingerprint| {
                let hex = HEXLOWER.encode(&fingerprint);
                format!("{} {}", &hex[..16], &hex[16..])
            }),
        }
    }
}

fn aad(space: Uuid) -> Vec<u8> {
    [STATE_AAD, space.as_bytes().as_slice()].concat()
}

fn points_dir(state: &Path, room: Uuid) -> PathBuf {
    state.with_file_name("archive").join(room.to_string())
}

fn points_file(state: &Path, room: Uuid, from: u32, request: Uuid) -> PathBuf {
    points_dir(state, room).join(format!("{from}-{request}.bin"))
}

fn points_aad(space: Uuid, room: Uuid, from: u32, request: Uuid) -> Vec<u8> {
    [POINTS_AAD, space.as_bytes(), room.as_bytes(), &from.to_le_bytes(), request.as_bytes()].concat()
}

fn apply_effect(state: &Path, key: &[u8; 32], space: Uuid, effect: &Effect) -> Result<()> {
    match effect {
        Effect::Write { room, from, request, points } => {
            let path = points_file(state, *room, *from, *request);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            let sealed = crypto::encrypt(key, &postcard::to_allocvec(points)?, &points_aad(space, *room, *from, *request))?;
            atomic_write(&path, &sealed)
        }
        Effect::Delete { room, from, request } => match std::fs::remove_file(points_file(state, *room, *from, *request)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
            _ => Ok(()),
        },
    }
}

async fn load_points(state: &Path, key: &[u8; 32], space: Uuid, file: &mut ArchiveFile) {
    for (room, from, request) in file.listed_requests() {
        let path = points_file(state, room, from, request);
        let read = tokio::fs::read(&path).await.map_err(anyhow::Error::from).and_then(|sealed| {
            let plaintext = crypto::decrypt(key, &sealed, &points_aad(space, room, from, request))?;
            Ok(postcard::from_bytes::<Vec<[u8; 32]>>(&plaintext)?)
        });
        match read {
            Ok(points) => {
                file.points.insert((room, from, request), points);
            }
            Err(e) => eprintln!("[archive {room}] unlock request {request} can't be answered, its points are unreadable: {e:#}"),
        }
    }
}

pub(crate) struct ArchiveStore {
    pub(crate) file: Arc<Mutex<ArchiveFile>>,
    ready: Arc<StdMutex<HashSet<Uuid>>>,
    path: PathBuf,
    key: Zeroizing<[u8; 32]>,
    space: Uuid,
}

impl ArchiveStore {
    pub(crate) async fn open(path: PathBuf, key: Zeroizing<[u8; 32]>, space: Uuid) -> Result<Self> {
        let mut file = load(&path, &key, space).await?;
        load_points(&path, &key, space, &mut file).await;
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|elapsed| elapsed.as_millis() as u64).unwrap_or(0);
        file.close_stale_unlocks(space, now);
        let ready = Arc::new(StdMutex::new(file.ready_rooms()));
        Ok(Self { file: Arc::new(Mutex::new(file)), ready, path, key, space })
    }

    pub(crate) fn is_ready(&self, room: Uuid) -> Result<()> {
        if !self.ready.lock().unwrap().contains(&room) {
            bail!(NOT_READY);
        }
        Ok(())
    }

    pub(crate) async fn run<T: Send + 'static>(&self, work: impl FnOnce(&mut ArchiveFile) -> (bool, T) + Send + 'static) -> Option<T> {
        let mut guard = self.file.clone().lock_owned().await;
        let (path, key, space, ready) = (self.path.clone(), self.key.clone(), self.space, self.ready.clone());
        let ran = tokio::task::spawn_blocking(move || {
            let (changed, output) = work(&mut guard);
            *ready.lock().unwrap() = guard.ready_rooms();
            for effect in std::mem::take(&mut guard.effects) {
                while let Err(e) = apply_effect(&path, &key, space, &effect) {
                    eprintln!("[archive {space}] failed to store an unlock request, retrying: {e:#}");
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
            if changed {
                while let Err(e) = save_now(&path, &key, space, &guard) {
                    eprintln!("[archive {space}] failed to save the archive state, retrying: {e:#}");
                    std::thread::sleep(std::time::Duration::from_secs(1));
                }
            }
            output
        })
        .await;
        match ran {
            Ok(output) => Some(output),
            Err(e) => {
                eprintln!("[archive {}] an archive task failed, reloading the saved state: {e:#}", self.space);
                let mut guard = self.file.lock().await;
                *guard = self.reload().await;
                load_points(&self.path, &self.key, self.space, &mut guard).await;
                *self.ready.lock().unwrap() = guard.ready_rooms();
                None
            }
        }
    }

    pub(crate) async fn remove_points(&self, room: Uuid) -> Result<()> {
        let dir = points_dir(&self.path, room);
        if tokio::fs::try_exists(&dir).await? {
            tokio::fs::remove_dir_all(&dir).await?;
        }
        Ok(())
    }

    pub(crate) async fn save(&self, file: &ArchiveFile) -> Result<()> {
        let sealed = seal(&self.key, self.space, file)?;
        let path = self.path.clone();
        tokio::task::spawn_blocking(move || atomic_write(&path, &sealed)).await?
    }

    async fn reload(&self) -> ArchiveFile {
        loop {
            match load(&self.path, &self.key, self.space).await {
                Ok(file) => return file,
                Err(e) => {
                    eprintln!("[archive {}] failed to reload the archive state, retrying: {e:#}", self.space);
                    tokio::time::sleep(std::time::Duration::from_secs(1)).await;
                }
            }
        }
    }
}

pub(crate) fn secret_bytes<T: Serialize + ?Sized>(value: &T) -> Result<Zeroizing<Vec<u8>>> {
    let mut buffer = Zeroizing::new(vec![0u8; 4096]);
    let used = loop {
        match postcard::to_slice(value, &mut buffer) {
            Ok(used) => break used.len(),
            Err(postcard::Error::SerializeBufferFull) => buffer = Zeroizing::new(vec![0u8; buffer.len() * 2]),
            Err(e) => return Err(e.into()),
        }
    };
    buffer.truncate(used);
    Ok(buffer)
}

fn seal(key: &[u8; 32], space: Uuid, file: &ArchiveFile) -> Result<Vec<u8>> {
    crypto::encrypt(key, &secret_bytes(file)?, &aad(space))
}

fn save_now(path: &Path, key: &[u8; 32], space: Uuid, file: &ArchiveFile) -> Result<()> {
    atomic_write(path, &seal(key, space, file)?)
}

async fn load(path: &Path, key: &[u8; 32], space: Uuid) -> Result<ArchiveFile> {
    let sealed = match tokio::fs::read(path).await {
        Ok(sealed) => sealed,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(ArchiveFile::default()),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    let plaintext = crypto::decrypt(key, &sealed, &aad(space)).with_context(|| format!("decrypting {}", path.display()))?;
    let plaintext = Zeroizing::new(plaintext);
    postcard::from_bytes(&plaintext).with_context(|| format!("decoding {}", path.display()))
}

#[cfg(test)]
#[path = "unit_tests/archive.rs"]
mod tests;
