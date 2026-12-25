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

pub(crate) struct ReadSignal {
    pub(crate) space_id: Uuid,
    pub(crate) room_id: Uuid,
    pub(crate) change: ReadChange,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum ReadChange {
    Delivered,
    Restarted,
    Removed,
}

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
    archives: Rooms,
}

impl Default for ReadState {
    fn default() -> Self {
        Self { path: None, key: Zeroizing::new([0; 32]), active: None, rooms: HashMap::new(), archives: HashMap::new() }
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
        Self { path: Some(path), key, active: None, rooms, archives: HashMap::new() }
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
        apply_to(self.rooms.entry(space_id).or_default().entry(room_id).or_default(), active, count)
    }

    fn apply_archive(&mut self, space_id: Uuid, room_id: Uuid, count: u64) -> (bool, Option<bool>) {
        let active = self.active == Some((space_id, room_id));
        let stale = self.rooms.get_mut(&space_id).is_some_and(|rooms| rooms.remove(&room_id).is_some());
        let (_, flip) = apply_to(self.archives.entry(space_id).or_default().entry(room_id).or_default(), active, count);
        (stale, flip)
    }

    pub(crate) fn reset_archive(&mut self, space_id: Uuid, room_id: Uuid, events: &broadcast::Sender<AppEvent>) {
        let Some(entry) = self.archives.get_mut(&space_id).and_then(|rooms| rooms.get_mut(&room_id)) else { return };
        let was_unread = entry.unread;
        *entry = RoomRead::default();
        if was_unread {
            let _ = events.send(AppEvent::RoomUnreadChanged { space_id, room_id, unread: false });
        }
    }

    pub(crate) fn restart_archive(&mut self, space_id: Uuid, room_id: Uuid) {
        if let Some(entry) = self.archives.get_mut(&space_id).and_then(|rooms| rooms.get_mut(&room_id)) {
            entry.read = 0;
        }
    }

    pub(crate) fn remove_archive(&mut self, space_id: Uuid, room_id: Uuid) {
        if let Some(rooms) = self.archives.get_mut(&space_id) {
            rooms.remove(&room_id);
        }
        if self.active == Some((space_id, room_id)) {
            self.active = None;
        }
    }

    pub(crate) fn unread(&self) -> Vec<Uuid> {
        self.rooms
            .values()
            .chain(self.archives.values())
            .flat_map(|rooms| rooms.iter().filter(|(_, read)| read.unread).map(|(id, _)| *id))
            .collect()
    }

    pub(crate) async fn remove_space(&mut self, space_id: Uuid) {
        if self.active.is_some_and(|(space, _)| space == space_id) {
            self.active = None;
        }
        self.archives.remove(&space_id);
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
        let (changed, flip, audible) = if room.is_archive() {
            let (changed, flip) = self.apply_archive(space_id, room_id, room.archive_live_count(me.as_deref()));
            (changed, flip, !room.archive_locked())
        } else {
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
            (changed, flip, true)
        };
        if let Some(unread) = flip {
            let _ = events.send(AppEvent::RoomUnreadChanged { space_id, room_id, unread });
        }
        (changed, flip == Some(true) && audible)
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

fn apply_to(entry: &mut RoomRead, active: bool, count: u64) -> (bool, Option<bool>) {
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

#[cfg(test)]
#[path = "unit_tests/read_state.rs"]
mod tests;
