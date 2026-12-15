use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::events::AppEvent;
use crate::registry::SpaceRegistry;
use crate::storage::atomic_write;
use crate::crypto;

const AAD: &[u8] = b"blabber read state v1";

#[derive(Serialize, Deserialize, Default, Clone, Copy, Debug, PartialEq, Eq)]
struct RoomRead {
    read: u64,
    unread: bool,
}

type Rooms = HashMap<Uuid, HashMap<Uuid, RoomRead>>;

pub(crate) struct ReadState {
    path: Option<PathBuf>,
    key: Zeroizing<[u8; 32]>,
    active: Option<(Uuid, Uuid)>,
    rooms: Rooms,
}

impl Default for ReadState {
    fn default() -> Self {
        Self { path: None, key: Zeroizing::new([0; 32]), active: None, rooms: HashMap::new() }
    }
}

impl ReadState {
    pub(crate) async fn load(path: PathBuf, key: Zeroizing<[u8; 32]>) -> Self {
        let rooms = match tokio::fs::read(&path).await {
            Ok(bytes) => crypto::decrypt(&key, &bytes, AAD)
                .and_then(|plaintext| Ok(postcard::from_bytes::<Rooms>(&plaintext)?))
                .unwrap_or_else(|e| {
                    eprintln!("ignoring unreadable read state {}: {e:#}", path.display());
                    HashMap::new()
                }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashMap::new(),
            Err(e) => {
                eprintln!("ignoring unreadable read state {}: {e}", path.display());
                HashMap::new()
            }
        };
        Self { path: Some(path), key, active: None, rooms }
    }

    async fn save(&self) {
        let Some(path) = self.path.clone() else { return };
        let bytes = postcard::to_allocvec(&self.rooms)
            .map_err(anyhow::Error::from)
            .and_then(|plaintext| crypto::encrypt(&self.key, &Zeroizing::new(plaintext), AAD));
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(e) => {
                eprintln!("failed to encode read state: {e:#}");
                return;
            }
        };
        let written = tokio::task::spawn_blocking(move || {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            atomic_write(&path, &bytes)
        })
        .await;
        match written {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("failed to save read state: {e:#}"),
            Err(e) => eprintln!("failed to save read state: {e}"),
        }
    }

    fn apply(&mut self, space_id: Uuid, room_id: Uuid, count: u64) -> (bool, Option<bool>) {
        let active = self.active == Some((space_id, room_id));
        let entry = self.rooms.entry(space_id).or_default().entry(room_id).or_default();
        let before = *entry;
        if active {
            entry.read = entry.read.max(count);
            entry.unread = false;
        } else if count > entry.read {
            entry.unread = true;
        }
        let flip = (entry.unread != before.unread).then_some(entry.unread);
        (*entry != before, flip)
    }

    pub(crate) fn unread(&self) -> Vec<Uuid> {
        self.rooms
            .values()
            .flat_map(|rooms| rooms.iter().filter(|(_, read)| read.unread).map(|(id, _)| *id))
            .collect()
    }

    pub(crate) async fn remove_space(&mut self, space_id: Uuid) {
        if self.active.is_some_and(|(space, _)| space == space_id) {
            self.active = None;
        }
        if self.rooms.remove(&space_id).is_some() {
            self.save().await;
        }
    }

    async fn reconcile(
        &mut self,
        spaces: &SpaceRegistry,
        space_id: Uuid,
        room_id: Uuid,
        events: &broadcast::Sender<AppEvent>,
    ) -> (bool, bool) {
        let Some(space) = spaces.find(space_id) else { return (false, false) };
        let Ok(room) = space.room(room_id).await else { return (false, false) };
        let me = space.author().map(|author| author.to_string());
        let count = room
            .cache
            .lock()
            .await
            .iter()
            .filter(|m| me.as_ref() != Some(&m.message.author))
            .map(|m| m.id)
            .collect::<HashSet<_>>()
            .len() as u64;
        let (changed, flip) = self.apply(space_id, room_id, count);
        if let Some(unread) = flip {
            let _ = events.send(AppEvent::RoomUnreadChanged { space_id, room_id, unread });
        }
        (changed, flip == Some(true))
    }

    pub(crate) async fn reconcile_rooms(
        &mut self,
        rooms: impl IntoIterator<Item = (Uuid, Uuid)>,
        spaces: &SpaceRegistry,
        events: &broadcast::Sender<AppEvent>,
    ) -> bool {
        let mut changed = false;
        let mut turned_unread = false;
        for (space_id, room_id) in rooms {
            let (room_changed, room_unread) = self.reconcile(spaces, space_id, room_id, events).await;
            changed |= room_changed;
            turned_unread |= room_unread;
        }
        if changed {
            self.save().await;
        }
        turned_unread
    }

    pub(crate) async fn set_active(
        &mut self,
        target: Option<(Uuid, Uuid)>,
        spaces: &SpaceRegistry,
        events: &broadcast::Sender<AppEvent>,
    ) {
        let mut changed = false;
        if let Some((space_id, room_id)) = self.active {
            changed |= self.reconcile(spaces, space_id, room_id, events).await.0;
        }
        self.active = target;
        if let Some((space_id, room_id)) = target {
            changed |= self.reconcile(spaces, space_id, room_id, events).await.0;
        }
        if changed {
            self.save().await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids() -> (Uuid, Uuid) {
        (Uuid::new_v4(), Uuid::new_v4())
    }

    #[test]
    fn new_messages_flip_an_inactive_room_once() {
        let mut state = ReadState::default();
        let (space, room) = ids();
        assert_eq!(state.apply(space, room, 0), (false, None));
        assert_eq!(state.apply(space, room, 1), (true, Some(true)));
        assert_eq!(state.apply(space, room, 2), (false, None));
        assert_eq!(state.unread(), vec![room]);
    }

    #[test]
    fn active_room_stays_read_and_never_lowers_its_count() {
        let mut state = ReadState::default();
        let (space, room) = ids();
        state.apply(space, room, 3);
        state.active = Some((space, room));
        assert_eq!(state.apply(space, room, 3), (true, Some(false)));
        assert_eq!(state.apply(space, room, 0), (false, None));
        state.active = None;
        assert_eq!(state.apply(space, room, 3), (false, None));
        assert_eq!(state.apply(space, room, 4), (true, Some(true)));
    }

    #[test]
    fn a_refilling_cache_does_not_clear_unread() {
        let mut state = ReadState::default();
        let (space, room) = ids();
        state.apply(space, room, 2);
        assert_eq!(state.apply(space, room, 1), (false, None));
        assert!(state.unread().contains(&room));
    }

    #[tokio::test]
    async fn saved_state_loads_back_and_remove_space_forgets_it() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("spaces").join("read.bin");
        let key = Zeroizing::new([7; 32]);
        let (space, room) = ids();

        let mut state = ReadState::load(path.clone(), key.clone()).await;
        state.apply(space, room, 1);
        state.save().await;

        let mut loaded = ReadState::load(path.clone(), key.clone()).await;
        assert_eq!(loaded.unread(), vec![room]);
        loaded.remove_space(space).await;
        assert!(ReadState::load(path.clone(), key).await.unread().is_empty());

        let wrong_key = ReadState::load(path, Zeroizing::new([8; 32])).await;
        assert!(wrong_key.unread().is_empty());
        Ok(())
    }
}
