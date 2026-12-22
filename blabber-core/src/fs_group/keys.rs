use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use p2panda_encryption::Rng;
use p2panda_encryption::crypto::x25519::{PublicKey, SecretKey};
use p2panda_encryption::key_bundle::{Lifetime, LongTermKeyBundle, OneTimeKeyBundle, OneTimePreKeyId, PreKeyId, latest_key_bundle};
use p2panda_encryption::key_manager::{KeyManager, KeyManagerState};
use p2panda_encryption::key_registry::{KeyRegistry, KeyRegistryState};
use p2panda_encryption::traits::{IdentityManager, IdentityRegistry, KeyBundle, PreKeyManager, PreKeyRegistry};
use serde::{Deserialize, Deserializer, Serialize, Serializer};

use super::types::MemberId;

pub(crate) type SharedRegistry = Arc<Mutex<KeyRegistryState<MemberId>>>;

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

type KeysPatch = Box<dyn FnOnce(KeyManagerState) -> Result<KeyManagerState, String>>;

thread_local! {
    static RESTORING: RefCell<Option<SharedRegistry>> = const { RefCell::new(None) };
    static PATCHING: RefCell<Option<KeysPatch>> = const { RefCell::new(None) };
}

struct Unpatch(Option<KeysPatch>);

impl Drop for Unpatch {
    fn drop(&mut self) {
        let previous = self.0.take();
        PATCHING.with(|slot| *slot.borrow_mut() = previous);
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Keys(KeyManagerState);

impl Keys {
    pub(crate) fn new(state: KeyManagerState) -> Self {
        Self(state)
    }

    pub(crate) fn patching<T>(
        patch: impl FnOnce(KeyManagerState) -> Result<KeyManagerState, String> + 'static,
        f: impl FnOnce() -> T,
    ) -> T {
        let previous = PATCHING.with(|slot| slot.borrow_mut().replace(Box::new(patch)));
        let _unpatch = Unpatch(previous);
        f()
    }
}

impl Serialize for Keys {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for Keys {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let state = KeyManagerState::deserialize(deserializer)?;
        match PATCHING.with(|slot| slot.borrow_mut().take()) {
            Some(patch) => patch(state).map(Keys).map_err(serde::de::Error::custom),
            None => Ok(Keys(state)),
        }
    }
}

struct Restore(Option<SharedRegistry>);

impl Drop for Restore {
    fn drop(&mut self) {
        let previous = self.0.take();
        RESTORING.with(|slot| *slot.borrow_mut() = previous);
    }
}

#[derive(Clone)]
pub(crate) struct PkiHandle(pub(crate) SharedRegistry);

impl PkiHandle {
    pub(crate) fn restoring<T>(shared: SharedRegistry, f: impl FnOnce() -> T) -> T {
        let previous = RESTORING.with(|slot| slot.borrow_mut().replace(shared));
        let _restore = Restore(previous);
        f()
    }
}

impl fmt::Debug for PkiHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PkiHandle")
    }
}

impl Serialize for PkiHandle {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_unit()
    }
}

impl<'de> Deserialize<'de> for PkiHandle {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        <()>::deserialize(deserializer)?;
        RESTORING
            .with(|slot| slot.borrow().clone())
            .map(PkiHandle)
            .ok_or_else(|| serde::de::Error::custom("no key registry to restore into"))
    }
}

#[derive(Debug)]
pub(crate) struct PkiError(String);

impl fmt::Display for PkiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "key registry: {}", self.0)
    }
}

impl std::error::Error for PkiError {}

type Registry = KeyRegistry<MemberId>;
type RegistryState = KeyRegistryState<MemberId>;

fn identity_of(registry: &RegistryState, member: &MemberId) -> Option<PublicKey> {
    <Registry as IdentityRegistry<MemberId, RegistryState>>::identity_key(registry, member).ok().flatten()
}

fn latest_of(registry: &RegistryState, member: &MemberId) -> Result<Option<LongTermKeyBundle>, PkiError> {
    <Registry as PreKeyRegistry<MemberId, LongTermKeyBundle>>::key_bundle(registry.clone(), member)
        .map(|(_, bundle)| bundle)
        .map_err(|e| PkiError(e.to_string()))
}

pub(crate) fn register_bundle(registry: &SharedRegistry, member: MemberId, bundle: LongTermKeyBundle) -> Result<(), PkiError> {
    bundle.verify().map_err(|e| PkiError(e.to_string()))?;
    let mut registry = lock(registry);
    if identity_of(&registry, &member).is_some_and(|known| &known != bundle.identity_key()) {
        return Err(PkiError(format!("{member} already has a different identity key")));
    }
    if latest_of(&registry, &member).ok().flatten().is_some_and(|latest| latest == bundle) {
        return Ok(());
    }
    let next = Registry::add_longterm_bundle(registry.clone(), member, bundle).map_err(|e| PkiError(e.to_string()))?;
    *registry = keep_latest(next, &member)?;
    Ok(())
}

#[derive(Serialize, Deserialize)]
struct RegistryParts {
    identities: HashMap<MemberId, PublicKey>,
    onetime_bundles: HashMap<MemberId, Vec<OneTimeKeyBundle>>,
    longterm_bundles: HashMap<MemberId, Vec<LongTermKeyBundle>>,
}

fn keep_latest(registry: RegistryState, member: &MemberId) -> Result<RegistryState, PkiError> {
    let bytes = postcard::to_allocvec(&registry).map_err(|e| PkiError(e.to_string()))?;
    let mut parts: RegistryParts = postcard::from_bytes(&bytes).map_err(|e| PkiError(e.to_string()))?;
    if let Some(bundles) = parts.longterm_bundles.get_mut(member)
        && let Some(latest) = latest_key_bundle(bundles).cloned()
    {
        *bundles = vec![latest];
    }
    let bytes = postcard::to_allocvec(&parts).map_err(|e| PkiError(e.to_string()))?;
    postcard::from_bytes(&bytes).map_err(|e| PkiError(e.to_string()))
}

#[cfg(test)]
pub(crate) fn bundle_count(registry: &SharedRegistry, member: &MemberId) -> usize {
    let bytes = postcard::to_allocvec(&*lock(registry)).unwrap_or_default();
    postcard::from_bytes::<RegistryParts>(&bytes)
        .ok()
        .and_then(|parts| parts.longterm_bundles.get(member).map(Vec::len))
        .unwrap_or(0)
}

pub(crate) fn latest_bundle(registry: &SharedRegistry, member: &MemberId) -> Option<LongTermKeyBundle> {
    latest_of(&lock(registry), member).ok().flatten()
}

pub(crate) fn fallback_bundle(bundle: &LongTermKeyBundle) -> Result<OneTimeKeyBundle, PkiError> {
    let mut bytes = postcard::to_allocvec(bundle).map_err(|e| PkiError(e.to_string()))?;
    bytes.push(0);
    postcard::from_bytes(&bytes).map_err(|e| PkiError(e.to_string()))
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Pki;

impl IdentityRegistry<MemberId, PkiHandle> for Pki {
    type Error = PkiError;

    fn identity_key(y: &PkiHandle, id: &MemberId) -> Result<Option<PublicKey>, Self::Error> {
        Ok(identity_of(&lock(&y.0), id))
    }
}

impl PreKeyRegistry<MemberId, OneTimeKeyBundle> for Pki {
    type State = PkiHandle;
    type Error = PkiError;

    fn key_bundle(y: Self::State, id: &MemberId) -> Result<(Self::State, Option<OneTimeKeyBundle>), Self::Error> {
        let latest = latest_of(&lock(&y.0), id)?;
        let bundle = latest.as_ref().map(fallback_bundle).transpose()?;
        Ok((y, bundle))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Kmg;

impl IdentityManager<Keys> for Kmg {
    fn identity_secret(y: &Keys) -> &SecretKey {
        <KeyManager as IdentityManager<KeyManagerState>>::identity_secret(&y.0)
    }
}

impl PreKeyManager for Kmg {
    type State = Keys;
    type Error = <KeyManager as PreKeyManager>::Error;

    fn prekey_secret<'a>(y: &'a Self::State, id: &'a PreKeyId) -> Result<&'a SecretKey, Self::Error> {
        KeyManager::prekey_secret(&y.0, id)
    }

    fn rotate_prekey(y: Self::State, lifetime: Lifetime, rng: &Rng) -> Result<Self::State, Self::Error> {
        KeyManager::rotate_prekey(y.0, lifetime, rng).map(Keys)
    }

    fn prekey_bundle(y: &Self::State) -> Result<LongTermKeyBundle, Self::Error> {
        KeyManager::prekey_bundle(&y.0)
    }

    fn generate_onetime_bundle(y: Self::State, rng: &Rng) -> Result<(Self::State, OneTimeKeyBundle), Self::Error> {
        KeyManager::generate_onetime_bundle(y.0, rng).map(|(state, bundle)| (Keys(state), bundle))
    }

    fn use_onetime_secret(y: Self::State, id: OneTimePreKeyId) -> Result<(Self::State, Option<SecretKey>), Self::Error> {
        KeyManager::use_onetime_secret(y.0, id).map(|(state, secret)| (Keys(state), secret))
    }
}
