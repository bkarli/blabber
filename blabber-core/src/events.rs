// Events for the Frontend
use uuid::Uuid;
use crate::{call_rooms::CallState, presence::MemberView, room::MessageView};
use serde::{Serialize, Deserialize};

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "type")]
pub enum AppEvent {
    NewMessage { // whenever a new message is seen
        space_id: Uuid,
        room_id: Uuid,
        message: MessageView
    },
    RoomUnreadChanged {
        space_id: Uuid,
        room_id: Uuid,
        unread: bool,
    },
    OnlineChanged {
        online: bool,
    },
    MemberChanged {
        space_id: Uuid,
        member: MemberView,
    },
    MemberLeft { // emitted on tombstone entry
        space_id: Uuid,
        author_id: String,
    },
    NewRoom { // emitted on room creation (doing / receiving from others)
        space_id: Uuid,
        room_id: Uuid,
        room_name: String,
    },
    NewCallRoom { // same here
        space_id: Uuid,
        room_id: Uuid,
        room_name: String,
    },
    NewCallParticipant { // sent on joining (self or others)
        space_id: Uuid,
        room_id: Uuid,
        endpoint_id: String,
    },
    CallParticipantLeft { // sent on leaving (self or others) when connection actually is dropped.
        space_id: Uuid,
        room_id: Uuid,
        endpoint_id: String,
    },
    SpaceAdded { // a space created, joined or loaded into node
        space_id: Uuid,
        space_name: String,
        admin: Option<String>,
        device: Option<String>,
    },
    JoinRequestsChanged {
        space_id: Uuid,
    },
    SpaceRemoved { // node left a space
        space_id: Uuid,
    },
    RelayActivity { // blind relay only: new ciphertext arrived in a room it relays (never decrypted)
        space_id: Uuid,
        room_id: Uuid,
        author_id: String,
    },
    CallStateChanged {
        call: Option<CallState>,
    },
    ArchiveChanged {
        space_id: Uuid,
        room_id: Uuid,
        archive: ArchiveView,
    },
    UnlockRequestsChanged {
        space_id: Uuid,
    },
    RoomRemoved {
        space_id: Uuid,
        room_id: Uuid,
    },
    ArchiveRoomsChanged {
        space_id: Uuid,
    },
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum ArchiveStatus {
    SettingUp,
    Failed,
    Locked,
    Unlocking { approvals: u32, needed: u32 },
    Unlocked,
}

#[derive(Serialize, Deserialize, Debug, Clone, PartialEq, Eq)]
pub struct ArchiveView {
    pub status: ArchiveStatus,
    pub k: u8,
    pub shareholders: Vec<String>,
    pub available: usize,
    pub reopenable: bool,
    pub fingerprint: Option<String>,
}

#[cfg(test)]
#[path = "unit_tests/events.rs"]
mod tests;
