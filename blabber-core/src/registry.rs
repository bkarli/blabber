use std::sync::{Arc, PoisonError, RwLock};

use anyhow::{anyhow, Result};
use uuid::Uuid;

use crate::space::Space;

/// The spaces from a node. Every method locks shortly and gives back clone
#[derive(Clone, Default)]
pub struct SpaceRegistry {
    spaces: Arc<RwLock<Vec<Space>>>,
}

impl SpaceRegistry {
    pub fn get(&self, space_id: Uuid) -> Result<Space> {
        self.find(space_id)
            .ok_or_else(|| anyhow!("space {space_id} not found"))
    }

    pub fn find(&self, space_id: Uuid) -> Option<Space> {
        let spaces = self.spaces.read().unwrap_or_else(PoisonError::into_inner);
        spaces.iter().find(|space| space.id() == space_id).cloned()
    }

    /// Snapshot in order
    pub fn list(&self) -> Vec<Space> {
        self.spaces.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Adds a space, or replaces, the
    /// registry never holds duplicate.
    pub(crate) fn insert(&self, space: Space) {
        let mut spaces = self.spaces.write().unwrap_or_else(PoisonError::into_inner);
        match spaces.iter_mut().find(|existing| existing.id() == space.id()) {
            Some(existing) => *existing = space,
            None => spaces.push(space),
        }
    }

    pub(crate) fn remove(&self, space_id: Uuid) -> Option<Space> {
        let mut spaces = self.spaces.write().unwrap_or_else(PoisonError::into_inner);
        let index = spaces.iter().position(|space| space.id() == space_id)?;
        Some(spaces.remove(index))
    }
}

#[cfg(test)]
#[path = "unit_tests/registry.rs"]
mod tests;
