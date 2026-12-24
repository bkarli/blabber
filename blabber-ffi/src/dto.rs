//! Plain data types crossing the FFI boundary, mirroring the structs the Vue
//! frontend receives today (see `blabber-app/src-tauri`). UUIDs are passed as
//! strings, matching the JSON the webview consumes.

use std::collections::HashMap;

use blabber_core::call_rooms::CallState;
use blabber_core::events::{AppEvent, ArchiveStatus, ArchiveView};
use blabber_core::node::{BrokenSpaceView, Snapshot};
use blabber_core::presence::{ConnectionKind, MemberView};
use blabber_core::room::{MessageContent, MessageView};
use blabber_core::space::{JoinRequestView, Member, RoomInfo, Space, SpaceSnapshot, UnlockRequestView};

// ---------------------------------------------------------------------------
// Rooms & messages
// ---------------------------------------------------------------------------

#[derive(uniffi::Record, Clone)]
pub struct RoomInfoFfi {
    pub id: String,
    pub name: String,
}

impl From<RoomInfo> for RoomInfoFfi {
    fn from(r: RoomInfo) -> Self {
        Self { id: r.id.to_string(), name: r.name }
    }
}

#[derive(uniffi::Enum, Clone, PartialEq, Eq, Debug)]
pub enum ArchiveStatusFfi {
    SettingUp,
    Failed,
    Locked,
    Unlocking { approvals: u32, needed: u32 },
    Unlocked,
}

impl From<ArchiveStatus> for ArchiveStatusFfi {
    fn from(s: ArchiveStatus) -> Self {
        match s {
            ArchiveStatus::SettingUp => Self::SettingUp,
            ArchiveStatus::Failed => Self::Failed,
            ArchiveStatus::Locked => Self::Locked,
            ArchiveStatus::Unlocking { approvals, needed } => Self::Unlocking { approvals, needed },
            ArchiveStatus::Unlocked => Self::Unlocked,
        }
    }
}

#[derive(uniffi::Record, Clone)]
pub struct ArchiveViewFfi {
    pub status: ArchiveStatusFfi,
    pub k: u8,
    pub shareholders: Vec<String>,
    pub available: u32,
    pub reopenable: bool,
    pub fingerprint: Option<String>,
}

impl From<ArchiveView> for ArchiveViewFfi {
    fn from(v: ArchiveView) -> Self {
        Self {
            status: v.status.into(),
            k: v.k,
            shareholders: v.shareholders,
            available: v.available as u32,
            reopenable: v.reopenable,
            fingerprint: v.fingerprint,
        }
    }
}

#[derive(uniffi::Record, Clone)]
pub struct UnlockRequestFfi {
    pub request: String,
    pub room_id: String,
    pub device: String,
    pub display_name: String,
    pub received_at: u64,
}

impl From<UnlockRequestView> for UnlockRequestFfi {
    fn from(r: UnlockRequestView) -> Self {
        Self {
            request: r.request.to_string(),
            room_id: r.room_id.to_string(),
            device: r.device,
            display_name: r.display_name,
            received_at: r.received_at,
        }
    }
}

#[derive(uniffi::Enum, Clone)]
pub enum MessageContentFfi {
    Text {
        text: String,
    },
    Image {
        filename: String,
        mime: String,
        thumbnail_base64: String,
        media_key: String,
    },
    File {
        filename: String,
        mime: String,
        size: u64,
        media_key: String,
    },
}

impl From<MessageContent> for MessageContentFfi {
    fn from(c: MessageContent) -> Self {
        match c {
            MessageContent::Text { text } => Self::Text { text },
            MessageContent::Image { filename, mime, thumbnail_base64, media_key } => {
                Self::Image { filename, mime, thumbnail_base64, media_key }
            }
            MessageContent::File { filename, mime, size, media_key } => {
                Self::File { filename, mime, size, media_key }
            }
        }
    }
}

#[derive(uniffi::Record, Clone)]
pub struct MessageViewFfi {
    pub id: String,
    pub author: String,
    pub sent_at: u64,
    pub content: MessageContentFfi,
}

impl From<MessageView> for MessageViewFfi {
    fn from(m: MessageView) -> Self {
        Self {
            id: m.id.to_string(),
            author: m.message.author,
            sent_at: m.message.sent_at,
            content: m.message.content.into(),
        }
    }
}

// ---------------------------------------------------------------------------
// Members & presence
// ---------------------------------------------------------------------------

#[derive(uniffi::Enum, Clone, Copy)]
pub enum ConnectionKindFfi {
    Direct,
    Relayed,
    Unknown,
}

impl From<ConnectionKind> for ConnectionKindFfi {
    fn from(c: ConnectionKind) -> Self {
        match c {
            ConnectionKind::Direct => Self::Direct,
            ConnectionKind::Relayed => Self::Relayed,
            ConnectionKind::Unknown => Self::Unknown,
        }
    }
}

#[derive(uniffi::Record, Clone)]
pub struct MemberViewFfi {
    pub author_id: String,
    pub endpoint_id: String,
    pub display_name: String,
    pub joined_at: u64,
    pub is_relay: bool,
    pub is_me: bool,
    pub online: bool,
    pub connection: ConnectionKindFfi,
}

impl From<MemberView> for MemberViewFfi {
    fn from(v: MemberView) -> Self {
        let Member { author_id, endpoint_id, display_name, joined_at, is_relay } = v.member;
        Self {
            author_id,
            endpoint_id,
            display_name,
            joined_at,
            is_relay,
            is_me: v.is_me,
            online: v.online,
            connection: v.connection.into(),
        }
    }
}

// ---------------------------------------------------------------------------
// Calls
// ---------------------------------------------------------------------------

#[derive(uniffi::Record, Clone)]
pub struct CallStateFfi {
    pub space_id: String,
    pub room_id: String,
    pub muted: bool,
}

impl From<CallState> for CallStateFfi {
    fn from(c: CallState) -> Self {
        Self {
            space_id: c.space_id.to_string(),
            room_id: c.room_id.to_string(),
            muted: c.muted,
        }
    }
}

// ---------------------------------------------------------------------------
// Spaces & snapshot
// ---------------------------------------------------------------------------

#[derive(uniffi::Record, Clone)]
pub struct SpaceInfoFfi {
    pub id: String,
    pub name: String,
    pub admin: Option<String>,
    pub device: Option<String>,
}

impl From<&Space> for SpaceInfoFfi {
    fn from(space: &Space) -> Self {
        let admin = space.group_admin();
        Self {
            id: space.id().to_string(),
            name: space.name().to_string(),
            admin: admin.map(|admin| admin.to_string()),
            device: admin.and(space.author()).map(|device| device.to_string()),
        }
    }
}

#[derive(uniffi::Record, Clone)]
pub struct JoinRequestFfi {
    pub device: String,
    pub display_name: String,
    pub endpoint_id: String,
    pub known_identity: bool,
}

impl From<JoinRequestView> for JoinRequestFfi {
    fn from(r: JoinRequestView) -> Self {
        Self { device: r.device, display_name: r.display_name, endpoint_id: r.endpoint_id, known_identity: r.known_identity }
    }
}

#[derive(uniffi::Record, Clone)]
pub struct BrokenSpaceFfi {
    pub id: String,
    pub name: String,
    pub error: String,
    pub admin: bool,
}

impl From<BrokenSpaceView> for BrokenSpaceFfi {
    fn from(b: BrokenSpaceView) -> Self {
        Self { id: b.id.to_string(), name: b.name, error: b.error, admin: b.admin }
    }
}

#[derive(uniffi::Record, Clone)]
pub struct SpaceSnapshotFfi {
    pub id: String,
    pub name: String,
    pub rooms: Vec<RoomInfoFfi>,
    pub call_rooms: Vec<RoomInfoFfi>,
    pub members: Vec<MemberViewFfi>,
    /// room_id (string) -> endpoint ids currently in that call room.
    pub participants: HashMap<String, Vec<String>>,
    pub admin: Option<String>,
    pub device: Option<String>,
    pub archives: HashMap<String, ArchiveViewFfi>,
}

impl From<SpaceSnapshot> for SpaceSnapshotFfi {
    fn from(s: SpaceSnapshot) -> Self {
        Self {
            id: s.id.to_string(),
            name: s.name,
            rooms: s.rooms.into_iter().map(Into::into).collect(),
            call_rooms: s.call_rooms.into_iter().map(Into::into).collect(),
            members: s.members.into_iter().map(Into::into).collect(),
            participants: s
                .participants
                .into_iter()
                .map(|(room_id, members)| (room_id.to_string(), members))
                .collect(),
            admin: s.admin,
            device: s.device,
            archives: s.archives.into_iter().map(|(room_id, view)| (room_id.to_string(), view.into())).collect(),
        }
    }
}

#[derive(uniffi::Record, Clone)]
pub struct SnapshotFfi {
    pub spaces: Vec<SpaceSnapshotFfi>,
    pub call: Option<CallStateFfi>,
    /// room ids (strings) with unread messages.
    pub unread: Vec<String>,
    pub online: bool,
    pub broken: Vec<BrokenSpaceFfi>,
}

impl From<Snapshot> for SnapshotFfi {
    fn from(s: Snapshot) -> Self {
        Self {
            spaces: s.spaces.into_iter().map(Into::into).collect(),
            call: s.call.map(Into::into),
            unread: s.unread.into_iter().map(|u| u.to_string()).collect(),
            online: s.online,
            broken: s.broken.into_iter().map(Into::into).collect(),
        }
    }
}

// ---------------------------------------------------------------------------
// Events (mirrors blabber_core::events::AppEvent)
// ---------------------------------------------------------------------------

#[derive(uniffi::Enum, Clone)]
pub enum AppEventFfi {
    NewMessage { space_id: String, room_id: String, message: MessageViewFfi },
    RoomUnreadChanged { space_id: String, room_id: String, unread: bool },
    OnlineChanged { online: bool },
    MemberChanged { space_id: String, member: MemberViewFfi },
    MemberLeft { space_id: String, author_id: String },
    NewRoom { space_id: String, room_id: String, room_name: String },
    NewCallRoom { space_id: String, room_id: String, room_name: String },
    NewCallParticipant { space_id: String, room_id: String, endpoint_id: String },
    CallParticipantLeft { space_id: String, room_id: String, endpoint_id: String },
    SpaceAdded { space_id: String, space_name: String, admin: Option<String>, device: Option<String> },
    JoinRequestsChanged { space_id: String },
    SpaceRemoved { space_id: String },
    CallStateChanged { call: Option<CallStateFfi> },
    ArchiveChanged { space_id: String, room_id: String, archive: ArchiveViewFfi },
    UnlockRequestsChanged { space_id: String },
    RoomRemoved { space_id: String, room_id: String },
    ArchiveRoomsChanged { space_id: String },
    /// Core cued a sound effect (e.g. "call-join"); the app plays it natively.
    /// FFI-only: core has no audio output on iOS.
    SoundEffect { name: String },
}

impl AppEventFfi {
    /// The app-facing form of a core event; `None` for events that only
    /// concern a blind relay (`RelayActivity`), which a member never emits.
    pub(crate) fn from_core(e: AppEvent) -> Option<Self> {
        Some(match e {
            AppEvent::NewMessage { space_id, room_id, message } => Self::NewMessage {
                space_id: space_id.to_string(),
                room_id: room_id.to_string(),
                message: message.into(),
            },
            AppEvent::RoomUnreadChanged { space_id, room_id, unread } => Self::RoomUnreadChanged {
                space_id: space_id.to_string(),
                room_id: room_id.to_string(),
                unread,
            },
            AppEvent::OnlineChanged { online } => Self::OnlineChanged { online },
            AppEvent::MemberChanged { space_id, member } => Self::MemberChanged {
                space_id: space_id.to_string(),
                member: member.into(),
            },
            AppEvent::MemberLeft { space_id, author_id } => Self::MemberLeft {
                space_id: space_id.to_string(),
                author_id,
            },
            AppEvent::NewRoom { space_id, room_id, room_name } => Self::NewRoom {
                space_id: space_id.to_string(),
                room_id: room_id.to_string(),
                room_name,
            },
            AppEvent::NewCallRoom { space_id, room_id, room_name } => Self::NewCallRoom {
                space_id: space_id.to_string(),
                room_id: room_id.to_string(),
                room_name,
            },
            AppEvent::NewCallParticipant { space_id, room_id, endpoint_id } => {
                Self::NewCallParticipant {
                    space_id: space_id.to_string(),
                    room_id: room_id.to_string(),
                    endpoint_id,
                }
            }
            AppEvent::CallParticipantLeft { space_id, room_id, endpoint_id } => {
                Self::CallParticipantLeft {
                    space_id: space_id.to_string(),
                    room_id: room_id.to_string(),
                    endpoint_id,
                }
            }
            AppEvent::SpaceAdded { space_id, space_name, admin, device } => Self::SpaceAdded {
                space_id: space_id.to_string(),
                space_name,
                admin,
                device,
            },
            AppEvent::JoinRequestsChanged { space_id } => Self::JoinRequestsChanged {
                space_id: space_id.to_string(),
            },
            AppEvent::SpaceRemoved { space_id } => Self::SpaceRemoved {
                space_id: space_id.to_string(),
            },
            AppEvent::CallStateChanged { call } => Self::CallStateChanged {
                call: call.map(Into::into),
            },
            AppEvent::RelayActivity { .. } => return None,
            AppEvent::ArchiveChanged { space_id, room_id, archive } => Self::ArchiveChanged {
                space_id: space_id.to_string(),
                room_id: room_id.to_string(),
                archive: archive.into(),
            },
            AppEvent::UnlockRequestsChanged { space_id } => Self::UnlockRequestsChanged {
                space_id: space_id.to_string(),
            },
            AppEvent::RoomRemoved { space_id, room_id } => Self::RoomRemoved {
                space_id: space_id.to_string(),
                room_id: room_id.to_string(),
            },
            AppEvent::ArchiveRoomsChanged { space_id } => Self::ArchiveRoomsChanged {
                space_id: space_id.to_string(),
            },
        })
    }
}
