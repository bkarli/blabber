use std::marker::PhantomData;
use std::ops::Deref;

use anyhow::{anyhow, ensure, Context, Result};
use curve25519_dalek::{
    ristretto::{CompressedRistretto, RistrettoPoint},
    scalar::Scalar,
    traits::{IsIdentity, VartimeMultiscalarMul},
};
use rand::prelude::*;
use serde::{de, Deserialize, Deserializer, Serialize, Serializer};
use uuid::Uuid;
use zeroize::{Zeroize, Zeroizing};

use crate::crypto;

pub(crate) const MAX_SHAREHOLDERS: usize = 16;
pub(crate) const MAX_SEGMENTS: usize = 4096;
pub(crate) const MAX_WINDOW: u32 = 4096;

const SHARE_CIPHERTEXT: usize = 12 + 64 + 16;
const WRAP_CIPHERTEXT: usize = 12 + 32 + 16;

const CTX: &str = "blabber archive ctx v1";
const POP: &str = "blabber archive pop v1";
const SHARE: &str = "blabber archive share v1";
const ROOM_KEY: &str = "blabber archive room key v1";
const CHECK: &str = "blabber archive check v1";
const TRANSCRIPT: &str = "blabber archive transcript v1";
const FINGERPRINT: &str = "blabber archive fingerprint v1";
const EPOCH: &str = "blabber archive room key epoch v1";
const CHAT_KEY: &str = "blabber archive chat key v1";
const UNLOCK_KEY: &str = "blabber archive unlock key v1";
const WRAP: &str = "blabber archive wrap v1";
const BATCH: &str = "blabber archive batch v1";
const RHO: &str = "blabber archive rho v1";
const DLEQ: &str = "blabber archive dleq v1";

enum Part<'a> {
    Bytes(&'a [u8]),
    List(&'a [[u8; 32]]),
    Blobs(&'a [Vec<u8>]),
}

fn frame(hasher: &mut blake3::Hasher, part: &Part) {
    let len = |n: usize| (n as u32).to_le_bytes();
    match part {
        Part::Bytes(bytes) => {
            hasher.update(&len(bytes.len()));
            hasher.update(bytes);
        }
        Part::List(items) => {
            hasher.update(&len(4 + items.len() * 36));
            hasher.update(&len(items.len()));
            for item in items.iter() {
                hasher.update(&len(32));
                hasher.update(item);
            }
        }
        Part::Blobs(items) => {
            hasher.update(&len(4 + items.iter().map(|item| 4 + item.len()).sum::<usize>()));
            hasher.update(&len(items.len()));
            for item in items.iter() {
                hasher.update(&len(item.len()));
                hasher.update(item);
            }
        }
    }
}

fn hasher(label: &str, parts: &[Part]) -> blake3::Hasher {
    let mut hasher = blake3::Hasher::new_derive_key(label);
    for part in parts {
        frame(&mut hasher, part);
    }
    hasher
}

fn hash(label: &str, parts: &[Part]) -> [u8; 32] {
    *hasher(label, parts).finalize().as_bytes()
}

fn wide_scalar(hasher: &blake3::Hasher) -> Scalar {
    let mut wide = [0u8; 64];
    hasher.finalize_xof().fill(&mut wide);
    Scalar::from_bytes_mod_order_wide(&wide)
}

fn hash_scalar(label: &str, parts: &[Part]) -> Scalar {
    wide_scalar(&hasher(label, parts))
}

fn random_scalar() -> Scalar {
    loop {
        let scalar = Scalar::random(&mut rand::rng());
        if scalar != Scalar::ZERO {
            return scalar;
        }
    }
}

fn secret_scalar(bytes: &[u8; 32]) -> Result<Zeroizing<Scalar>> {
    Scalar::from_canonical_bytes(*bytes)
        .into_option()
        .map(Zeroizing::new)
        .context("stored secret is not a canonical scalar")
}

fn index_bytes(index: u32) -> [u8; 4] {
    index.to_le_bytes()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Point {
    bytes: [u8; 32],
    point: RistrettoPoint,
}

impl Point {
    fn new(point: RistrettoPoint) -> Self {
        Point { bytes: point.compress().to_bytes(), point }
    }

    pub(crate) fn decode(bytes: &[u8; 32]) -> Option<Self> {
        let point = CompressedRistretto(*bytes).decompress()?;
        if point.is_identity() {
            return None;
        }
        Some(Point { bytes: *bytes, point })
    }

    pub(crate) fn to_bytes(self) -> [u8; 32] {
        self.bytes
    }
}

impl Serialize for Point {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.bytes.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Point {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let bytes = <[u8; 32]>::deserialize(deserializer)?;
        Point::decode(&bytes).ok_or_else(|| de::Error::custom("invalid or identity point"))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PublicScalar(Scalar);

impl Serialize for PublicScalar {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.to_bytes().serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for PublicScalar {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let bytes = <[u8; 32]>::deserialize(deserializer)?;
        Scalar::from_canonical_bytes(bytes)
            .into_option()
            .map(PublicScalar)
            .ok_or_else(|| de::Error::custom("non-canonical scalar"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Bounded<T, const MAX: usize>(Vec<T>);

impl<T, const MAX: usize> Bounded<T, MAX> {
    fn new(items: Vec<T>) -> Result<Self> {
        ensure!(items.len() <= MAX, "more than {MAX} items");
        Ok(Bounded(items))
    }
}

impl<T, const MAX: usize> Deref for Bounded<T, MAX> {
    type Target = [T];
    fn deref(&self) -> &[T] {
        &self.0
    }
}

impl<T: Serialize, const MAX: usize> Serialize for Bounded<T, MAX> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de, T: Deserialize<'de>, const MAX: usize> Deserialize<'de> for Bounded<T, MAX> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor<T, const MAX: usize>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>, const MAX: usize> de::Visitor<'de> for Visitor<T, MAX> {
            type Value = Bounded<T, MAX>;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                write!(f, "at most {MAX} items")
            }
            fn visit_seq<A: de::SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
                let hint = seq.size_hint().unwrap_or(0);
                if hint > MAX {
                    return Err(de::Error::invalid_length(hint, &self));
                }
                let mut items = Vec::with_capacity(hint);
                while let Some(item) = seq.next_element()? {
                    if items.len() == MAX {
                        return Err(de::Error::invalid_length(MAX + 1, &self));
                    }
                    items.push(item);
                }
                Ok(Bounded(items))
            }
        }
        deserializer.deserialize_seq(Visitor::<T, MAX>(PhantomData))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Params {
    k: u8,
    shareholders: Vec<[u8; 32]>,
    ctx: [u8; 32],
}

impl Params {
    pub(crate) fn new(space_id: Uuid, room_id: Uuid, k: u8, mut shareholders: Vec<[u8; 32]>) -> Result<Params> {
        let n = shareholders.len();
        ensure!(k >= 1 && usize::from(k) <= n && n <= MAX_SHAREHOLDERS, "an archive needs 1 <= k <= n <= {MAX_SHAREHOLDERS}");
        shareholders.sort_unstable();
        ensure!(shareholders.windows(2).all(|pair| pair[0] != pair[1]), "a shareholder is listed twice");
        let ctx = hash(CTX, &[
            Part::Bytes(space_id.as_bytes()),
            Part::Bytes(room_id.as_bytes()),
            Part::Bytes(&[k]),
            Part::List(&shareholders),
        ]);
        Ok(Params { k, shareholders, ctx })
    }

    pub(crate) fn k(&self) -> u8 {
        self.k
    }

    pub(crate) fn n(&self) -> u32 {
        self.shareholders.len() as u32
    }

    pub(crate) fn shareholders(&self) -> &[[u8; 32]] {
        &self.shareholders
    }

    pub(crate) fn ctx(&self) -> &[u8; 32] {
        &self.ctx
    }

    pub(crate) fn index_of(&self, device: &[u8; 32]) -> Option<u32> {
        self.shareholders.binary_search(device).ok().map(|position| position as u32 + 1)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Pop {
    w: Point,
    z: PublicScalar,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Commit {
    commitments: Bounded<Point, MAX_SHAREHOLDERS>,
    enc: Point,
    pop: Pop,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ShareEntry {
    to: u32,
    ciphertext: Bounded<u8, SHARE_CIPHERTEXT>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Shares {
    shares: Bounded<ShareEntry, MAX_SHAREHOLDERS>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Confirm {
    pub(crate) digest: [u8; 32],
    pub(crate) check: [u8; 32],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Complaint {
    pub(crate) against: u32,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Header {
    pub(crate) segment: Uuid,
    c1: Point,
    wrap: Bounded<u8, WRAP_CIPHERTEXT>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Proof {
    c: PublicScalar,
    z: PublicScalar,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Answer {
    pub(crate) request: Uuid,
    partials: Bounded<Point, MAX_SEGMENTS>,
    proof: Proof,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct PublicKey {
    y: Point,
    shares: Vec<Point>,
}

impl PublicKey {
    pub(crate) fn y(&self) -> [u8; 32] {
        self.y.bytes
    }

    fn share(&self, index: u32) -> Option<&Point> {
        self.shares.get(index.checked_sub(1)? as usize)
    }
}

fn pop_challenge(ctx: &[u8; 32], index: u32, commitments: &[[u8; 32]], enc: &Point, w: &Point) -> Scalar {
    hash_scalar(POP, &[
        Part::Bytes(ctx),
        Part::Bytes(&index_bytes(index)),
        Part::List(commitments),
        Part::Bytes(&enc.bytes),
        Part::Bytes(&w.bytes),
    ])
}

fn commitment_bytes(commit: &Commit) -> Vec<[u8; 32]> {
    commit.commitments.iter().map(|point| point.bytes).collect()
}

fn commit_valid(ctx: &[u8; 32], k: u8, index: u32, commit: &Commit) -> bool {
    if commit.commitments.len() != usize::from(k) {
        return false;
    }
    let c = pop_challenge(ctx, index, &commitment_bytes(commit), &commit.enc, &commit.pop.w);
    let w = RistrettoPoint::vartime_double_scalar_mul_basepoint(&-c, &commit.commitments[0].point, &commit.pop.z.0);
    w == commit.pop.w.point
}

pub(crate) fn verify_commit(params: &Params, index: u32, commit: &Commit) -> bool {
    commit_valid(&params.ctx, params.k, index, commit)
}

fn aggregate(k: u8, commits: &[Commit]) -> Vec<RistrettoPoint> {
    (0..usize::from(k))
        .map(|t| commits.iter().map(|commit| commit.commitments[t].point).sum())
        .collect()
}

fn powers(m: u32, count: usize) -> Vec<Scalar> {
    let base = Scalar::from(m);
    std::iter::successors(Some(Scalar::ONE), |power| Some(power * base)).take(count).collect()
}

pub(crate) fn public_key(params: &Params, commits: &[Commit]) -> Option<PublicKey> {
    if commits.len() != params.shareholders.len() || commits.iter().any(|commit| commit.commitments.len() != usize::from(params.k)) {
        return None;
    }
    let aggregated = aggregate(params.k, commits);
    if aggregated[0].is_identity() {
        return None;
    }
    let shares = (1..=params.n())
        .map(|m| RistrettoPoint::vartime_multiscalar_mul(powers(m, aggregated.len()), &aggregated))
        .map(|point| (!point.is_identity()).then(|| Point::new(point)))
        .collect::<Option<Vec<_>>>()?;
    Some(PublicKey { y: Point::new(aggregated[0]), shares })
}

fn digest_ctx(ctx: &[u8; 32], commits: &[Commit]) -> Result<[u8; 32]> {
    let encoded = commits.iter().map(postcard::to_allocvec).collect::<Result<Vec<_>, _>>()?;
    Ok(hash(TRANSCRIPT, &[Part::Bytes(ctx), Part::Blobs(&encoded)]))
}

pub(crate) fn digest(params: &Params, commits: &[Commit]) -> Result<[u8; 32]> {
    digest_ctx(&params.ctx, commits)
}

pub(crate) fn fingerprint(params: &Params, public: &PublicKey) -> [u8; 16] {
    let full = hash(FINGERPRINT, &[Part::Bytes(&params.ctx), Part::Bytes(&public.y.bytes)]);
    let mut short = [0u8; 16];
    short.copy_from_slice(&full[..16]);
    short
}

fn share_key(ctx: &[u8; 32], from: u32, to: u32, enc_from: &Point, enc_to: &Point, shared: &RistrettoPoint) -> Zeroizing<[u8; 32]> {
    let shared = Zeroizing::new(shared.compress().to_bytes());
    Zeroizing::new(hash(SHARE, &[
        Part::Bytes(ctx),
        Part::Bytes(&index_bytes(from)),
        Part::Bytes(&index_bytes(to)),
        Part::Bytes(&enc_from.bytes),
        Part::Bytes(&enc_to.bytes),
        Part::Bytes(&*shared),
    ]))
}

fn share_aad(ctx: &[u8; 32], from: u32, to: u32) -> Vec<u8> {
    [SHARE.as_bytes(), ctx, &index_bytes(from), &index_bytes(to)].concat()
}

#[derive(Serialize, Deserialize)]
pub(crate) struct Dkg {
    ctx: [u8; 32],
    k: u8,
    n: u32,
    index: u32,
    coefficients: Vec<[u8; 32]>,
    enc: [u8; 32],
    kappa: [u8; 32],
}

impl Drop for Dkg {
    fn drop(&mut self) {
        self.coefficients.zeroize();
        self.enc.zeroize();
        self.kappa.zeroize();
    }
}

impl Dkg {
    pub(crate) fn start(params: &Params, me: &[u8; 32]) -> Result<(Dkg, Commit)> {
        let index = params.index_of(me).context("this device is not a shareholder")?;
        let coefficients: Vec<Zeroizing<Scalar>> = (0..params.k).map(|_| Zeroizing::new(random_scalar())).collect();
        let enc = Zeroizing::new(random_scalar());
        let mut kappa = [0u8; 32];
        rand::rng().fill_bytes(&mut kappa);
        let commitments: Vec<Point> = coefficients.iter().map(|a| Point::new(RistrettoPoint::mul_base(a))).collect();
        let enc_point = Point::new(RistrettoPoint::mul_base(&enc));
        let w = Zeroizing::new(random_scalar());
        let w_point = Point::new(RistrettoPoint::mul_base(&w));
        let bytes: Vec<[u8; 32]> = commitments.iter().map(|point| point.bytes).collect();
        let c = pop_challenge(&params.ctx, index, &bytes, &enc_point, &w_point);
        let z = *w + c * *coefficients[0];
        let commit = Commit {
            commitments: Bounded::new(commitments)?,
            enc: enc_point,
            pop: Pop { w: w_point, z: PublicScalar(z) },
        };
        let dkg = Dkg {
            ctx: params.ctx,
            k: params.k,
            n: params.n(),
            index,
            coefficients: coefficients.iter().map(|a| a.to_bytes()).collect(),
            enc: enc.to_bytes(),
            kappa,
        };
        Ok((dkg, commit))
    }

    pub(crate) fn index(&self) -> u32 {
        self.index
    }

    fn evaluate(&self, at: u32) -> Result<Zeroizing<Scalar>> {
        let x = Scalar::from(at);
        let mut value = Zeroizing::new(Scalar::ZERO);
        for coefficient in self.coefficients.iter().rev() {
            *value = *value * x + *secret_scalar(coefficient)?;
        }
        Ok(value)
    }

    fn check_commits(&self, commits: &[Commit]) -> Result<(), Complaint> {
        if commits.len() != self.n as usize {
            return Err(Complaint { against: commits.len() as u32 + 1 });
        }
        for (position, commit) in commits.iter().enumerate() {
            let index = position as u32 + 1;
            if !commit_valid(&self.ctx, self.k, index, commit) {
                return Err(Complaint { against: index });
            }
        }
        Ok(())
    }

    pub(crate) fn shares(&self, commits: &[Commit]) -> Result<Shares> {
        self.check_commits(commits).map_err(|complaint| anyhow!("commit of shareholder {} is invalid", complaint.against))?;
        self.seal_shares(commits)
    }

    fn seal_shares(&self, commits: &[Commit]) -> Result<Shares> {
        let enc = secret_scalar(&self.enc)?;
        let own = &commits[self.index as usize - 1].enc;
        let mut entries = Vec::with_capacity(self.n as usize - 1);
        for to in (1..=self.n).filter(|&to| to != self.index) {
            let theirs = &commits[to as usize - 1].enc;
            let key = share_key(&self.ctx, self.index, to, own, theirs, &(theirs.point * *enc));
            let mut plaintext = Zeroizing::new([0u8; 64]);
            plaintext[..32].copy_from_slice(&self.evaluate(to)?.to_bytes());
            plaintext[32..].copy_from_slice(&self.kappa);
            let ciphertext = crypto::encrypt(&key, &*plaintext, &share_aad(&self.ctx, self.index, to))?;
            entries.push(ShareEntry { to, ciphertext: Bounded::new(ciphertext)? });
        }
        Ok(Shares { shares: Bounded::new(entries)? })
    }

    fn open_share(&self, from: u32, commits: &[Commit], shares: &Shares) -> Result<(Zeroizing<Scalar>, Zeroizing<[u8; 32]>), Complaint> {
        let complaint = Complaint { against: from };
        let mut targets: Vec<u32> = shares.shares.iter().map(|entry| entry.to).collect();
        targets.sort_unstable();
        if !targets.iter().copied().eq((1..=self.n).filter(|&to| to != from)) {
            return Err(complaint);
        }
        let entry = shares.shares.iter().find(|entry| entry.to == self.index).ok_or(complaint)?;
        let enc = secret_scalar(&self.enc).map_err(|_| complaint)?;
        let theirs = &commits[from as usize - 1].enc;
        let own = &commits[self.index as usize - 1].enc;
        let key = share_key(&self.ctx, from, self.index, theirs, own, &(theirs.point * *enc));
        let plaintext = crypto::decrypt(&key, &entry.ciphertext, &share_aad(&self.ctx, from, self.index)).map_err(|_| complaint)?;
        if plaintext.len() != 64 {
            return Err(complaint);
        }
        let mut s_bytes = Zeroizing::new([0u8; 32]);
        s_bytes.copy_from_slice(&plaintext[..32]);
        let s = secret_scalar(&s_bytes).map_err(|_| complaint)?;
        let mut kappa = Zeroizing::new([0u8; 32]);
        kappa.copy_from_slice(&plaintext[32..]);
        let expected = RistrettoPoint::vartime_multiscalar_mul(
            powers(self.index, usize::from(self.k)),
            commits[from as usize - 1].commitments.iter().map(|point| point.point),
        );
        if RistrettoPoint::mul_base(&s) != expected {
            return Err(complaint);
        }
        Ok((s, kappa))
    }

    fn own_commit_matches(&self, commit: &Commit) -> bool {
        let Ok(enc) = secret_scalar(&self.enc) else { return false };
        let commitments = self.coefficients.iter().map(secret_scalar).collect::<Result<Vec<_>>>();
        let Ok(commitments) = commitments else { return false };
        RistrettoPoint::mul_base(&enc) == commit.enc.point
            && commitments.len() == commit.commitments.len()
            && commitments.iter().zip(commit.commitments.iter()).all(|(a, point)| RistrettoPoint::mul_base(a) == point.point)
    }

    pub(crate) fn finish(&self, commits: &[Commit], shares: &[(u32, Shares)]) -> Result<(SecretShare, RoomRoot, Confirm), Complaint> {
        self.check_commits(commits)?;
        if !self.own_commit_matches(&commits[self.index as usize - 1]) {
            return Err(Complaint { against: self.index });
        }
        let mut x = Zeroizing::new(*self.evaluate(self.index).map_err(|_| Complaint { against: self.index })?);
        let mut kappas = Zeroizing::new(vec![[0u8; 32]; self.n as usize]);
        kappas[self.index as usize - 1] = self.kappa;
        for from in (1..=self.n).filter(|&from| from != self.index) {
            let mut found = shares.iter().filter(|(sender, _)| *sender == from);
            let (Some((_, message)), None) = (found.next(), found.next()) else {
                return Err(Complaint { against: from });
            };
            let (s, kappa) = self.open_share(from, commits, message)?;
            *x += *s;
            kappas[from as usize - 1] = *kappa;
        }
        let digest = digest_ctx(&self.ctx, commits).map_err(|_| Complaint { against: self.index })?;
        let root = RoomRoot { r: hash(ROOM_KEY, &[Part::Bytes(&self.ctx), Part::Bytes(&digest), Part::List(&kappas)]) };
        let check = hash(CHECK, &[Part::Bytes(&self.ctx), Part::Bytes(&root.r)]);
        let share = SecretShare { index: self.index, x: x.to_bytes() };
        x.zeroize();
        Ok((share, root, Confirm { digest, check }))
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SecretShare {
    index: u32,
    x: [u8; 32],
}

impl Drop for SecretShare {
    fn drop(&mut self) {
        self.x.zeroize();
    }
}

impl SecretShare {
    pub(crate) fn index(&self) -> u32 {
        self.index
    }
}

fn epoch_step(ctx: &[u8; 32], previous: &[u8; 32], e: u32) -> [u8; 32] {
    hash(EPOCH, &[Part::Bytes(ctx), Part::Bytes(previous), Part::Bytes(&e.to_le_bytes())])
}

#[derive(Serialize, Deserialize)]
pub(crate) struct RoomRoot {
    r: [u8; 32],
}

impl Drop for RoomRoot {
    fn drop(&mut self) {
        self.r.zeroize();
    }
}

impl RoomRoot {
    fn chain_to(&self, params: &Params, e: u32) -> Zeroizing<[u8; 32]> {
        let mut key = Zeroizing::new(self.r);
        for step in 1..=e {
            *key = epoch_step(&params.ctx, &key, step);
        }
        key
    }

    pub(crate) fn key(&self, params: &Params, e: u32) -> EpochKey {
        EpochKey { ctx: params.ctx, key: *self.chain_to(params, e) }
    }

    pub(crate) fn window(&self, params: &Params, low: u32) -> KeyWindow {
        KeyWindow { ctx: params.ctx, low, keys: vec![*self.chain_to(params, low)] }
    }
}

#[derive(Serialize, Deserialize)]
pub(crate) struct KeyWindow {
    ctx: [u8; 32],
    low: u32,
    keys: Vec<[u8; 32]>,
}

impl Drop for KeyWindow {
    fn drop(&mut self) {
        self.keys.zeroize();
    }
}

impl KeyWindow {
    pub(crate) fn low(&self) -> u32 {
        self.low
    }

    fn replace_keys(&mut self, keys: Vec<[u8; 32]>) {
        self.keys.zeroize();
        self.keys = keys;
    }

    fn extend_to(&mut self, e: u32) {
        let needed = (e - self.low) as usize + 1;
        if self.keys.len() >= needed {
            return;
        }
        let mut keys = Vec::with_capacity(needed);
        keys.extend_from_slice(&self.keys);
        while keys.len() < needed {
            let next = epoch_step(&self.ctx, &keys[keys.len() - 1], self.low + keys.len() as u32);
            keys.push(next);
        }
        self.replace_keys(keys);
    }

    pub(crate) fn key(&mut self, e: u32) -> Option<EpochKey> {
        if e < self.low || e - self.low >= MAX_WINDOW || self.keys.is_empty() {
            return None;
        }
        self.extend_to(e);
        Some(EpochKey { ctx: self.ctx, key: self.keys[(e - self.low) as usize] })
    }

    pub(crate) fn erase_below(&mut self, e: u32) {
        if e <= self.low || self.keys.is_empty() {
            return;
        }
        let rest = match self.keys.get((e - self.low) as usize..) {
            Some(rest) if !rest.is_empty() => rest.to_vec(),
            _ => {
                let mut key = Zeroizing::new(self.keys[self.keys.len() - 1]);
                for step in self.low + self.keys.len() as u32..=e {
                    *key = epoch_step(&self.ctx, &key, step);
                }
                vec![*key]
            }
        };
        self.replace_keys(rest);
        self.low = e;
    }
}

pub(crate) struct EpochKey {
    ctx: [u8; 32],
    key: [u8; 32],
}

impl Drop for EpochKey {
    fn drop(&mut self) {
        self.key.zeroize();
    }
}

impl EpochKey {
    pub(crate) fn chat(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(hash(CHAT_KEY, &[Part::Bytes(&self.ctx), Part::Bytes(&self.key)]))
    }

    pub(crate) fn unlock(&self) -> Zeroizing<[u8; 32]> {
        Zeroizing::new(hash(UNLOCK_KEY, &[Part::Bytes(&self.ctx), Part::Bytes(&self.key)]))
    }
}

fn wrap_key(ctx: &[u8; 32], c1: &Point, shared: &RistrettoPoint, dev: &[u8; 32]) -> Zeroizing<[u8; 32]> {
    let shared = Zeroizing::new(shared.compress().to_bytes());
    Zeroizing::new(hash(WRAP, &[Part::Bytes(ctx), Part::Bytes(&c1.bytes), Part::Bytes(&*shared), Part::Bytes(dev)]))
}

fn wrap_aad(ctx: &[u8; 32], segment: &Uuid) -> Vec<u8> {
    [WRAP.as_bytes(), ctx, segment.as_bytes()].concat()
}

pub(crate) fn seal(public: &PublicKey, params: &Params, segment: Uuid, dev: &[u8; 32]) -> Result<(Header, Zeroizing<[u8; 32]>)> {
    let mut key = Zeroizing::new([0u8; 32]);
    rand::rng().fill_bytes(&mut *key);
    let r = Zeroizing::new(random_scalar());
    let c1 = Point::new(RistrettoPoint::mul_base(&r));
    let kek = wrap_key(&params.ctx, &c1, &(public.y.point * *r), dev);
    let wrap = crypto::encrypt(&kek, &*key, &wrap_aad(&params.ctx, &segment))?;
    Ok((Header { segment, c1, wrap: Bounded::new(wrap)? }, key))
}

fn batch_scalars(ctx: &[u8; 32], request: &Uuid, index: u32, x: &Point, points: &[[u8; 32]], partials: &[[u8; 32]]) -> Vec<Scalar> {
    let t = hash(BATCH, &[
        Part::Bytes(ctx),
        Part::Bytes(request.as_bytes()),
        Part::Bytes(&index_bytes(index)),
        Part::Bytes(&x.bytes),
        Part::List(points),
        Part::List(partials),
    ]);
    let base = hasher(RHO, &[Part::Bytes(&t)]);
    (0..points.len() as u32)
        .map(|s| {
            let mut hasher = base.clone();
            frame(&mut hasher, &Part::Bytes(&index_bytes(s)));
            wide_scalar(&hasher)
        })
        .collect()
}

fn dleq_challenge(ctx: &[u8; 32], request: &Uuid, index: u32, x: &Point, [u, d, w_b, w_u]: [RistrettoPoint; 4]) -> Scalar {
    hash_scalar(DLEQ, &[
        Part::Bytes(ctx),
        Part::Bytes(request.as_bytes()),
        Part::Bytes(&index_bytes(index)),
        Part::Bytes(&x.bytes),
        Part::Bytes(u.compress().as_bytes()),
        Part::Bytes(d.compress().as_bytes()),
        Part::Bytes(w_b.compress().as_bytes()),
        Part::Bytes(w_u.compress().as_bytes()),
    ])
}

fn answer_points(share: &SecretShare, ctx: &[u8; 32], request: Uuid, points: &[Point]) -> Result<Answer> {
    ensure!(!points.is_empty() && points.len() <= MAX_SEGMENTS, "an unlock covers 1 to {MAX_SEGMENTS} segments");
    let x = secret_scalar(&share.x)?;
    let x_point = Point::new(RistrettoPoint::mul_base(&x));
    let partials: Vec<Point> = points.iter().map(|u| Point::new(u.point * *x)).collect();
    let point_bytes: Vec<[u8; 32]> = points.iter().map(|point| point.bytes).collect();
    let partial_bytes: Vec<[u8; 32]> = partials.iter().map(|point| point.bytes).collect();
    let rho = batch_scalars(ctx, &request, share.index, &x_point, &point_bytes, &partial_bytes);
    let u = RistrettoPoint::vartime_multiscalar_mul(&rho, points.iter().map(|point| point.point));
    let d = RistrettoPoint::vartime_multiscalar_mul(&rho, partials.iter().map(|point| point.point));
    let w = Zeroizing::new(random_scalar());
    let c = dleq_challenge(ctx, &request, share.index, &x_point, [u, d, RistrettoPoint::mul_base(&w), u * *w]);
    let z = *w + c * *x;
    Ok(Answer { request, partials: Bounded::new(partials)?, proof: Proof { c: PublicScalar(c), z: PublicScalar(z) } })
}

pub(crate) fn answer(share: &SecretShare, params: &Params, request: Uuid, points: &[[u8; 32]]) -> Result<Answer> {
    let points = points.iter().map(Point::decode).collect::<Option<Vec<_>>>().context("an unlock point is invalid")?;
    answer_points(share, &params.ctx, request, &points)
}

fn lagrange_at_zero(indices: &[u32]) -> Vec<Scalar> {
    indices
        .iter()
        .map(|&i| {
            let (numerator, denominator) = indices.iter().filter(|&&m| m != i).fold((Scalar::ONE, Scalar::ONE), |(num, den), &m| {
                (num * Scalar::from(m), den * (Scalar::from(m) - Scalar::from(i)))
            });
            numerator * denominator.invert()
        })
        .collect()
}

pub(crate) struct Blind {
    ctx: [u8; 32],
    k: u8,
    n: u32,
    request: Uuid,
    b: [u8; 32],
    headers: Vec<Header>,
    points: Vec<Point>,
    point_bytes: Vec<[u8; 32]>,
}

impl Drop for Blind {
    fn drop(&mut self) {
        self.b.zeroize();
    }
}

impl Blind {
    pub(crate) fn request(params: &Params, headers: &[Header]) -> Result<(Blind, Vec<[u8; 32]>)> {
        ensure!(!headers.is_empty() && headers.len() <= MAX_SEGMENTS, "an unlock covers 1 to {MAX_SEGMENTS} segments");
        let b = Zeroizing::new(random_scalar());
        let points: Vec<Point> = headers.iter().map(|header| Point::new(header.c1.point * *b)).collect();
        let point_bytes: Vec<[u8; 32]> = points.iter().map(|point| point.bytes).collect();
        let blind = Blind {
            ctx: params.ctx,
            k: params.k,
            n: params.n(),
            request: Uuid::new_v4(),
            b: b.to_bytes(),
            headers: headers.to_vec(),
            points,
            point_bytes: point_bytes.clone(),
        };
        Ok((blind, point_bytes))
    }

    pub(crate) fn request_id(&self) -> Uuid {
        self.request
    }

    pub(crate) fn segments(&self) -> Vec<Uuid> {
        self.headers.iter().map(|header| header.segment).collect()
    }

    pub(crate) fn verifies(&self, public: &PublicKey, index: u32, answer: &Answer) -> bool {
        self.verified(public, index, answer).is_some()
    }

    pub(crate) fn own_answer(&self, share: &SecretShare) -> Result<Answer> {
        answer_points(share, &self.ctx, self.request, &self.points)
    }

    fn verified<'a>(&self, public: &PublicKey, index: u32, answer: &'a Answer) -> Option<&'a [Point]> {
        let x = public.share(index)?;
        if answer.request != self.request || answer.partials.len() != self.points.len() {
            return None;
        }
        let partial_bytes: Vec<[u8; 32]> = answer.partials.iter().map(|point| point.bytes).collect();
        let rho = batch_scalars(&self.ctx, &self.request, index, x, &self.point_bytes, &partial_bytes);
        let u = RistrettoPoint::vartime_multiscalar_mul(&rho, self.points.iter().map(|point| point.point));
        let d = RistrettoPoint::vartime_multiscalar_mul(&rho, answer.partials.iter().map(|point| point.point));
        let (c, z) = (answer.proof.c.0, answer.proof.z.0);
        let w_b = RistrettoPoint::vartime_double_scalar_mul_basepoint(&-c, &x.point, &z);
        let w_u = RistrettoPoint::vartime_multiscalar_mul([z, -c], [u, d]);
        (dleq_challenge(&self.ctx, &self.request, index, x, [u, d, w_b, w_u]) == c).then_some(&answer.partials[..])
    }

    pub(crate) fn combine(&self, public: &PublicKey, answers: &[(u32, Answer)], dev: &[u8; 32]) -> Result<Vec<Zeroizing<[u8; 32]>>> {
        let k = usize::from(self.k);
        let mut indices = Vec::with_capacity(k);
        let mut partials: Vec<&[Point]> = Vec::with_capacity(k);
        for (index, answer) in answers {
            if indices.len() == k {
                break;
            }
            if *index == 0 || *index > self.n || indices.contains(index) {
                continue;
            }
            if let Some(verified) = self.verified(public, *index, answer) {
                indices.push(*index);
                partials.push(verified);
            }
        }
        ensure!(indices.len() == k, "{} valid answers, {k} needed", indices.len());
        let lambdas = lagrange_at_zero(&indices);
        let b_inverse = Zeroizing::new(secret_scalar(&self.b)?.invert());
        let mut keys = Vec::with_capacity(self.headers.len());
        let mut aad = wrap_aad(&self.ctx, &Uuid::nil());
        let segment_at = aad.len() - 16;
        for (s, header) in self.headers.iter().enumerate() {
            let v = RistrettoPoint::vartime_multiscalar_mul(&lambdas, partials.iter().map(|answer| answer[s].point));
            let kek = wrap_key(&self.ctx, &header.c1, &(v * *b_inverse), dev);
            aad[segment_at..].copy_from_slice(header.segment.as_bytes());
            let plaintext = crypto::decrypt(&kek, &header.wrap, &aad)
                .with_context(|| format!("segment {} does not open", header.segment))?;
            ensure!(plaintext.len() == 32, "segment {} has a malformed key", header.segment);
            let mut key = Zeroizing::new([0u8; 32]);
            key.copy_from_slice(&plaintext);
            keys.push(key);
        }
        Ok(keys)
    }
}

#[cfg(test)]
#[path = "unit_tests/threshold.rs"]
mod tests;
