//! Device tokens per space, persisted under `data_dir/push/` with mode 0600
//! (via `blabber_core::storage::atomic_write`).

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex as StdMutex;

use anyhow::{Context, Result};
use blabber_core::storage::atomic_write;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::Platform;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    pub author_id: String,
    pub platform: Platform,
    pub device_token: String,
}

#[derive(Debug)]
pub struct TokenStore {
    path: PathBuf,
    by_space: StdMutex<HashMap<Uuid, Vec<Registration>>>,
}

impl TokenStore {
    pub fn open(path: &Path) -> Result<Self> {
        let by_space = if path.exists() {
            let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
            postcard::from_bytes(&bytes).with_context(|| format!("parsing {}", path.display()))?
        } else {
            HashMap::new()
        };
        Ok(Self { path: path.to_path_buf(), by_space: StdMutex::new(by_space) })
    }

    /// Adds or replaces the registration of this token in this space.
    pub fn register(&self, space_id: Uuid, registration: Registration) -> Result<()> {
        let mut map = self.by_space.lock().unwrap();
        let list = map.entry(space_id).or_default();
        list.retain(|r| r.device_token != registration.device_token);
        list.push(registration);
        self.save(&map)
    }

    pub fn unregister(&self, space_id: Uuid, device_token: &str) -> Result<()> {
        let mut map = self.by_space.lock().unwrap();
        if let Some(list) = map.get_mut(&space_id) {
            list.retain(|r| r.device_token != device_token);
        }
        map.retain(|_, list| !list.is_empty());
        self.save(&map)
    }

    /// Drops a dead token from every space.
    pub fn remove_token(&self, device_token: &str) -> Result<()> {
        let mut map = self.by_space.lock().unwrap();
        for list in map.values_mut() {
            list.retain(|r| r.device_token != device_token);
        }
        map.retain(|_, list| !list.is_empty());
        self.save(&map)
    }

    pub fn for_space(&self, space_id: Uuid) -> Vec<Registration> {
        self.by_space.lock().unwrap().get(&space_id).cloned().unwrap_or_default()
    }

    fn save(&self, map: &HashMap<Uuid, Vec<Registration>>) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).with_context(|| format!("creating {}", parent.display()))?;
        }
        atomic_write(&self.path, &postcard::to_allocvec(map)?)
    }
}

#[cfg(test)]
#[path = "../unit_tests/push/store.rs"]
mod tests;
