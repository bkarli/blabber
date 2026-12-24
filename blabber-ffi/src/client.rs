//! `BlabberClient` is the single UniFFI object the Swift app talks to. It owns
//! the tokio runtime and the `blabber_core::Node`, mirroring the Tauri
//! `AppState` + command layer in `blabber-app/src-tauri`.
//!
//! Exported methods are synchronous from Swift's perspective and drive the
//! async core via `block_on`; Swift calls them off the main thread. Events are
//! delivered through a foreign `EventListener` (the equivalent of the Tauri
//! event bridge forwarding `AppEvent`s to the webview).

use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use blabber_core::identity::Identity;
use blabber_core::invite::{Invite, SpaceInvite};
use blabber_core::node::Node;
use blabber_core::storage::{sanitize_path_component, NodeStorage};
use blabber_core::AppEvent;
use tokio::runtime::Runtime;
use tokio::sync::broadcast;
use tokio::sync::Mutex as TokioMutex;
use tokio::task::JoinHandle;
use tokio::time::Instant;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::dto::*;
use crate::error::{BlabberError, FfiResult};
use crate::push::{self, NodeSlot, PushState};

/// Foreign (Swift) implementation receives every `AppEvent` from the active
/// node. Mirrors the Tauri `app-event` emitter.
#[uniffi::export(with_foreign)]
pub trait EventListener: Send + Sync {
    fn on_event(&self, event: AppEventFfi);
}

#[derive(uniffi::Object)]
pub struct BlabberClient {
    rt: Runtime,
    /// Root directory for all per-identity data (passed in from Swift; the iOS
    /// app's Application Support directory).
    data_dir: PathBuf,
    /// Shared with background tasks (push registration) that outlive a call.
    node: NodeSlot,
    /// This device's push token and which relays already have it.
    push: Arc<PushState>,
    /// Forwards the running node's events to the foreign listener. Aborted when
    /// the session ends.
    event_bridge: StdMutex<Option<JoinHandle<()>>>,
    listener: StdMutex<Option<Arc<dyn EventListener>>>,
    /// The live native-mobile voice call (iOS only): owns the Opus encoder and
    /// drives blabber-core's cpal-free PCM bridge. `None` when not in a call.
    /// Accessed directly (not via the tokio runtime) so the audio engine's
    /// capture and render callbacks stay on the real-time path.
    ///
    /// Kept in step with the node's current call by `sync_ios_call`. Held as an
    /// `Arc` so the audio callbacks clone it out under a short lock and do the
    /// encoding/mixing outside it, never blocking each other.
    #[cfg(ios_voice)]
    ios_call: StdMutex<Option<Arc<blabber_core::channel::IosActiveCall>>>,
}

impl BlabberClient {
    /// Runs an async block on the owned runtime. Spawned iroh tasks keep running
    /// on the runtime's worker threads after this returns.
    fn block_on<F: std::future::Future>(&self, fut: F) -> F::Output {
        self.rt.block_on(fut)
    }

    fn identities_dir(&self) -> FfiResult<PathBuf> {
        let dir = self.data_dir.join("identities");
        std::fs::create_dir_all(&dir).map_err(|e| BlabberError::Message(e.to_string()))?;
        Ok(dir)
    }

    /// Makes the native voice bridge match the node's current call: keeps it
    /// for the same room (so a repeated join doesn't restart the encoder at
    /// sequence 0, which peers would drop as old packets), replaces it for a
    /// new room, and clears it when there is no call (left, failed join, left
    /// the space, logged out).
    #[cfg(ios_voice)]
    fn sync_ios_call(&self, node: Option<&Node>) {
        let room_id = node.and_then(|n| n.current_call()).map(|c| c.room_id);
        let mut slot = self.ios_call.lock().unwrap();
        if slot.as_ref().map(|c| c.room_id()) == room_id {
            return;
        }
        *slot = None;
        let (Some(room_id), Some(node)) = (room_id, node) else { return };
        let channel = node.active_call_rooms.lock().unwrap().get(&room_id).cloned();
        if let Some(channel) = channel {
            match blabber_core::channel::IosActiveCall::start(channel, node.sound.clone()) {
                Ok(call) => *slot = Some(Arc::new(call)),
                Err(e) => eprintln!("[ios voice] failed to start call audio: {e:#}"),
            }
        }
    }

    #[cfg(not(ios_voice))]
    fn sync_ios_call(&self, _node: Option<&Node>) {}

    /// The live voice bridge, cloned out so the caller works without the lock.
    #[cfg(ios_voice)]
    fn current_ios_call(&self) -> Option<Arc<blabber_core::channel::IosActiveCall>> {
        self.ios_call.lock().unwrap().clone()
    }

    fn identity_path(&self, display_name: &str) -> FfiResult<PathBuf> {
        let dir = self.identities_dir()?;
        let safe = sanitize_path_component(display_name).ok_or("Invalid display name")?;
        Ok(dir.join(format!("{safe}.bin")))
    }
}

#[uniffi::export]
impl BlabberClient {
    /// `data_dir`: absolute path to a writable directory for this app (on iOS,
    /// the Application Support directory).
    #[uniffi::constructor]
    pub fn new(data_dir: String) -> FfiResult<Arc<Self>> {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .map_err(|e| BlabberError::Message(format!("failed to start runtime: {e}")))?;
        let data_dir = PathBuf::from(data_dir);
        std::fs::create_dir_all(&data_dir).map_err(|e| BlabberError::Message(e.to_string()))?;
        Ok(Arc::new(Self {
            rt,
            data_dir,
            node: Arc::new(TokioMutex::new(None)),
            push: Arc::default(),
            event_bridge: StdMutex::new(None),
            listener: StdMutex::new(None),
            #[cfg(ios_voice)]
            ios_call: StdMutex::new(None),
        }))
    }

    /// Registers (or replaces) the listener that receives `AppEvent`s. Call this
    /// before logging in so no early events are missed.
    pub fn set_event_listener(&self, listener: Arc<dyn EventListener>) {
        *self.listener.lock().unwrap() = Some(listener);
    }

    // -- identities --------------------------------------------------------

    pub fn list_identities(&self) -> FfiResult<Vec<String>> {
        let dir = self.identities_dir()?;
        let mut names = Vec::new();
        for entry in std::fs::read_dir(dir).map_err(|e| BlabberError::Message(e.to_string()))? {
            let entry = entry.map_err(|e| BlabberError::Message(e.to_string()))?;
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("bin") {
                continue;
            }
            if let Some(name) = path.file_stem().and_then(|n| n.to_str()) {
                names.push(name.to_string());
            }
        }
        names.sort();
        Ok(names)
    }

    pub fn create_identity(&self, display_name: String, password: String) -> FfiResult<String> {
        let password = Zeroizing::new(password);
        let display_name = display_name.trim();
        if display_name.is_empty() {
            return Err("Display name cannot be empty".into());
        }
        if password.is_empty() {
            return Err("Password cannot be empty".into());
        }
        let path = self.identity_path(display_name)?;
        if path.exists() {
            return Err("An identity with this name already exists".into());
        }
        let identity = Identity::new(display_name);
        identity.store(&password, &path)?;
        let name = identity.display_name.clone();
        self.block_on(self.start_node_for_identity(identity))?;
        Ok(name)
    }

    pub fn login(&self, display_name: String, password: String) -> FfiResult<String> {
        let password = Zeroizing::new(password);
        let path = self.identity_path(display_name.trim())?;
        if !path.exists() {
            return Err("Identity does not exist".into());
        }
        let identity = Identity::load_from_disk(&path, &password)?;
        let name = identity.display_name.clone();
        self.block_on(self.start_node_for_identity(identity))?;
        Ok(name)
    }

    /// Whether `password` unlocks the identity, without starting a session.
    pub fn verify_password(&self, display_name: String, password: String) -> bool {
        let password = Zeroizing::new(password);
        let Ok(path) = self.identity_path(display_name.trim()) else { return false };
        Identity::load_from_disk(&path, &password).is_ok()
    }

    /// Logging out on purpose also stops push notifications for this identity.
    pub fn logout(&self) -> FfiResult<()> {
        let node = self.block_on(async { self.node.lock().await.take() });
        self.block_on(self.forget_push(node.as_ref()));
        self.block_on(self.end_session(node))
    }

    pub fn delete_identity(&self, display_name: String) -> FfiResult<()> {
        let node = self.block_on(async { self.node.lock().await.take() });
        self.block_on(self.forget_push(node.as_ref()));
        self.block_on(self.end_session(node))?;

        let display_name = display_name.trim();
        let path = self.identity_path(display_name)?;
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| BlabberError::Message(e.to_string()))?;
        }
        self.block_on(async {
            NodeStorage::new(&self.data_dir, display_name)?.remove_all().await
        })?;
        Ok(())
    }

    // -- spaces ------------------------------------------------------------

    pub fn create_server(&self, name: String, encrypted: bool) -> FfiResult<SpaceInfoFfi> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Server name cannot be empty".into());
        }
        self.block_on(async {
            let guard = self.node.lock().await;
            let node = require_node(&guard)?;
            let space = if encrypted { node.create_space_v2(name).await? } else { node.create_space(name).await? };
            node.persist_space(&space).await?;
            Ok(SpaceInfoFfi::from(&space))
        })
    }

    pub fn join_space(&self, ticket: String) -> FfiResult<SpaceInfoFfi> {
        let ticket = Zeroizing::new(ticket);
        let ticket = ticket.trim();
        if ticket.is_empty() {
            return Err("Invite ticket cannot be empty".into());
        }
        let v2 = SpaceInvite::deserialize_invite(ticket.to_string()).ok();
        let legacy = match v2 {
            Some(_) => None,
            None => Some(Invite::deserialize_invite(ticket.to_string())?),
        };
        self.block_on(async {
            let guard = self.node.lock().await;
            let node = require_node(&guard)?;
            let space = match (v2, legacy) {
                (Some(invite), _) => node.join_space_v2(invite).await?,
                (None, Some(invite)) => node.join_space(invite).await?,
                (None, None) => return Err("invalid invite".into()),
            };
            node.persist_space(&space).await?;
            Ok(SpaceInfoFfi::from(&space))
        })
    }

    pub fn leave_space(&self, space_id: String) -> FfiResult<()> {
        let space_id = parse_uuid(&space_id)?;
        self.block_on(async {
            // while we are still a member: the proof needs the space's push key
            if let Some(token) = self.push.token() {
                push::unregister_session(&self.node, Some(space_id), &token).await;
            }
            self.push.forget(Some(space_id));
            let guard = self.node.lock().await;
            let result = require_node(&guard)?.leave_space(space_id).await;
            // leaving the space may have ended our call in it
            self.sync_ios_call(guard.as_ref());
            result?;
            Ok(())
        })
    }

    pub fn get_invite(&self, space_id: String) -> FfiResult<String> {
        let space_id = parse_uuid(&space_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            let space = require_node(&guard)?.space(space_id)?;
            if !space.is_legacy() {
                return Ok(space.create_space_invite().await?.serialize_invite()?);
            }
            Ok(space.create_invite().await?.serialize_invite()?)
        })
    }

    pub fn get_relay_invite(&self, space_id: String) -> FfiResult<String> {
        let space_id = parse_uuid(&space_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            let space = require_node(&guard)?.space(space_id)?;
            Ok(space.create_relay_invite().await?.serialize_invite()?)
        })
    }

    pub fn join_requests(&self, space_id: String) -> FfiResult<Vec<JoinRequestFfi>> {
        let space_id = parse_uuid(&space_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            Ok(require_node(&guard)?.join_requests(space_id).await?.into_iter().map(Into::into).collect())
        })
    }

    pub fn admit(&self, space_id: String, device: String, identity: String) -> FfiResult<()> {
        let space_id = parse_uuid(&space_id)?;
        let device = device.parse::<iroh_docs::AuthorId>()?;
        let identity = identity.parse::<iroh::EndpointId>().map_err(anyhow::Error::from)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            Ok(require_node(&guard)?.admit(space_id, device, identity).await?)
        })
    }

    pub fn make_admin(&self, space_id: String, device: String, wait: bool) -> FfiResult<()> {
        let space_id = parse_uuid(&space_id)?;
        let device = device.parse::<iroh_docs::AuthorId>()?;
        self.block_on(async {
            let guard = self.node.lock().await;
            Ok(require_node(&guard)?.make_admin(space_id, device, wait).await?)
        })
    }

    pub fn remove_device(&self, space_id: String, device: String) -> FfiResult<()> {
        let space_id = parse_uuid(&space_id)?;
        let device = device.parse::<iroh_docs::AuthorId>()?;
        self.block_on(async {
            let guard = self.node.lock().await;
            Ok(require_node(&guard)?.remove_device(space_id, device).await?)
        })
    }

    pub fn remove_member(&self, space_id: String, identity: String) -> FfiResult<u32> {
        let space_id = parse_uuid(&space_id)?;
        let identity = identity.parse::<iroh::EndpointId>().map_err(anyhow::Error::from)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            let removed = require_node(&guard)?.remove_member(space_id, identity).await?;
            Ok(u32::try_from(removed).unwrap_or(u32::MAX))
        })
    }

    pub fn approve_relay(&self, space_id: String, endpoint: String, name: String) -> FfiResult<()> {
        let space_id = parse_uuid(&space_id)?;
        let endpoint = endpoint.trim().parse::<iroh::EndpointId>().map_err(anyhow::Error::from)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            require_node(&guard)?.approve_relay(space_id, endpoint, name).await?;
            Ok(())
        })
    }

    pub fn remove_relay(&self, space_id: String, endpoint: String) -> FfiResult<()> {
        let space_id = parse_uuid(&space_id)?;
        let endpoint = endpoint.trim().parse::<iroh::EndpointId>().map_err(anyhow::Error::from)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            require_node(&guard)?.remove_relay(space_id, endpoint).await?;
            Ok(())
        })
    }

    pub fn remove_broken_space(&self, space_id: String) -> FfiResult<()> {
        let space_id = parse_uuid(&space_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            Ok(require_node(&guard)?.remove_broken_space(space_id).await?)
        })
    }

    pub fn rejoin_broken_space(&self, space_id: String) -> FfiResult<SpaceInfoFfi> {
        let space_id = parse_uuid(&space_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            let node = require_node(&guard)?;
            let space = node.rejoin_broken_space(space_id).await?;
            node.persist_space(&space).await?;
            Ok(SpaceInfoFfi::from(&space))
        })
    }

    pub fn snapshot(&self) -> FfiResult<SnapshotFfi> {
        self.block_on(async {
            let guard = self.node.lock().await;
            Ok(require_node(&guard)?.snapshot().await.into())
        })
    }

    // -- rooms -------------------------------------------------------------

    pub fn create_room(&self, space_id: String, name: String) -> FfiResult<RoomInfoFfi> {
        let space_id = parse_uuid(&space_id)?;
        let name = name.trim();
        if name.is_empty() {
            return Err("Room name cannot be empty".into());
        }
        self.block_on(async {
            let guard = self.node.lock().await;
            let node = require_node(&guard)?;
            let space = node.space(space_id)?;
            let author = space.writable_author()?;
            let room = space.create_room(node, author, name).await?;
            Ok(RoomInfoFfi { id: room.id.to_string(), name: room.name })
        })
    }

    pub fn create_archive_room(
        &self,
        space_id: String,
        name: String,
        k: u8,
        shareholders: Vec<String>,
    ) -> FfiResult<Option<RoomInfoFfi>> {
        let space_id = parse_uuid(&space_id)?;
        let name = name.trim();
        if name.is_empty() {
            return Err("Room name cannot be empty".into());
        }
        let shareholders = shareholders
            .into_iter()
            .map(|device| device.parse::<iroh_docs::AuthorId>())
            .collect::<Result<Vec<_>, _>>()?;
        self.block_on(async {
            let guard = self.node.lock().await;
            let node = require_node(&guard)?;
            let space = node.space(space_id)?;
            let author = space.writable_author()?;
            let room = space.create_archive_room(node, author, name, k, shareholders).await?;
            Ok(room.map(Into::into))
        })
    }

    pub fn lock_archive(&self, space_id: String, room_id: String) -> FfiResult<()> {
        let space_id = parse_uuid(&space_id)?;
        let room_id = parse_uuid(&room_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            Ok(require_node(&guard)?.lock_archive(space_id, room_id).await?)
        })
    }

    pub fn request_unlock(&self, space_id: String, room_id: String) -> FfiResult<ArchiveStatusFfi> {
        let space_id = parse_uuid(&space_id)?;
        let room_id = parse_uuid(&room_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            Ok(require_node(&guard)?.request_unlock(space_id, room_id).await?.into())
        })
    }

    pub fn unlock_requests(&self, space_id: String) -> FfiResult<Vec<UnlockRequestFfi>> {
        let space_id = parse_uuid(&space_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            Ok(require_node(&guard)?.unlock_requests(space_id).await?.into_iter().map(Into::into).collect())
        })
    }

    pub fn share_unlock(&self, space_id: String, requests: Vec<String>) -> FfiResult<Vec<String>> {
        let space_id = parse_uuid(&space_id)?;
        let requests = requests.iter().map(|request| parse_uuid(request)).collect::<FfiResult<Vec<_>>>()?;
        self.block_on(async {
            let guard = self.node.lock().await;
            let answered = require_node(&guard)?.share_unlock(space_id, requests).await?;
            Ok(answered.into_iter().map(|request| request.to_string()).collect())
        })
    }

    pub fn remove_archive_room(&self, space_id: String, room_id: String) -> FfiResult<()> {
        let space_id = parse_uuid(&space_id)?;
        let room_id = parse_uuid(&room_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            Ok(require_node(&guard)?.remove_archive_room(space_id, room_id).await?)
        })
    }

    pub fn archive_rooms(&self, space_id: String) -> FfiResult<Vec<RoomInfoFfi>> {
        let space_id = parse_uuid(&space_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            Ok(require_node(&guard)?.archive_rooms(space_id).await?.into_iter().map(Into::into).collect())
        })
    }

    pub fn create_call_room(&self, space_id: String, name: String) -> FfiResult<RoomInfoFfi> {
        let space_id = parse_uuid(&space_id)?;
        let name = name.trim();
        if name.is_empty() {
            return Err("Room name cannot be empty".into());
        }
        self.block_on(async {
            let guard = self.node.lock().await;
            let node = require_node(&guard)?;
            let space = node.space(space_id)?;
            let author = space.writable_author()?;
            let room = space.create_call_room(node, author, name).await?;
            Ok(RoomInfoFfi { id: room.id.to_string(), name: room.name })
        })
    }

    pub fn send_message(&self, space_id: String, room_id: String, content: String) -> FfiResult<()> {
        let space_id = parse_uuid(&space_id)?;
        let room_id = parse_uuid(&room_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            require_node(&guard)?.send_message(space_id, room_id, &content).await?;
            Ok(())
        })
    }

    pub fn list_messages(&self, space_id: String, room_id: String) -> FfiResult<Vec<MessageViewFfi>> {
        let space_id = parse_uuid(&space_id)?;
        let room_id = parse_uuid(&room_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            let node = require_node(&guard)?;
            let room = node.space(space_id)?.room(room_id).await?;
            Ok(room.list_messages().await?.into_iter().map(Into::into).collect())
        })
    }

    pub fn set_active_room(&self, space_id: Option<String>, room_id: Option<String>) -> FfiResult<()> {
        let target = match (space_id, room_id) {
            (Some(s), Some(r)) => Some((parse_uuid(&s)?, parse_uuid(&r)?)),
            _ => None,
        };
        self.block_on(async {
            let guard = self.node.lock().await;
            require_node(&guard)?.set_active_room(target).await;
            Ok(())
        })
    }

    /// For a short background run (iOS app refresh): wakes the network after a
    /// suspension, waits until the relay is reachable and incoming sync has gone
    /// quiet, at most `max_seconds`, and returns the ids of the unread rooms.
    pub fn refresh_unread(&self, max_seconds: u32) -> FfiResult<Vec<String>> {
        self.block_on(async {
            let guard = self.node.lock().await;
            let node = require_node(&guard)?;
            let mut events = node.subscribe_events();
            // after a suspension the old connections are dead and iroh never
            // re-dials them by itself
            node.resync().await;
            let deadline = Instant::now() + Duration::from_secs(max_seconds.into());
            let mut online_since = node.snapshot().await.online.then(Instant::now);
            let mut last_activity = Instant::now();
            loop {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                let settled = online_since.is_some_and(|since| {
                    now - since >= REFRESH_MIN_ONLINE && now - last_activity >= REFRESH_QUIET
                });
                if settled {
                    break;
                }
                match tokio::time::timeout(Duration::from_millis(250), events.recv()).await {
                    Ok(Ok(AppEvent::OnlineChanged { online })) => online_since = online.then(Instant::now),
                    Ok(Ok(
                        AppEvent::NewMessage { .. }
                        | AppEvent::NewRoom { .. }
                        | AppEvent::RoomUnreadChanged { .. }
                        | AppEvent::SpaceAdded { .. },
                    ))
                    | Ok(Err(broadcast::error::RecvError::Lagged(_))) => last_activity = Instant::now(),
                    Ok(Err(broadcast::error::RecvError::Closed)) => break,
                    Ok(Ok(_)) | Err(_) => {}
                }
            }
            Ok(node.snapshot().await.unread.into_iter().map(|id| id.to_string()).collect())
        })
    }

    /// Reconnects to every known peer. Call when the app comes back to the
    /// foreground: connections die while it's suspended, and nothing else
    /// re-dials them. Returns quickly; the syncs run in the background.
    pub fn resync(&self) -> FfiResult<()> {
        self.block_on(async {
            let guard = self.node.lock().await;
            require_node(&guard)?.resync().await;
            Ok(())
        })
    }

    pub fn my_endpoint_id(&self) -> FfiResult<String> {
        self.block_on(async {
            let guard = self.node.lock().await;
            let node = require_node(&guard)?;
            let endpoint = node.endpoint.as_ref().ok_or("Endpoint not created yet")?;
            Ok(endpoint.id().to_string())
        })
    }

    // -- push notifications --------------------------------------------------

    /// Sets this device's APNs token (hex), or `None` to turn push off. The
    /// token is registered with the push-enabled relays of every space, now
    /// and whenever a space or relay is added; a previous token is
    /// unregistered. Returns at once: the relays are contacted in the
    /// background. Survives logins, but `logout` clears it.
    pub fn set_push_token(&self, token: Option<String>) {
        let token = push::normalize_token(token);
        let old = self.push.replace_token(token.clone());
        let node = self.node.clone();
        let push = self.push.clone();
        self.rt.spawn(async move {
            if let Some(old) = old.filter(|old| Some(old) != token.as_ref()) {
                push::unregister_session(&node, None, &old).await;
            }
            push::register(&node, &push, None).await;
        });
    }

    // -- media (bytes in/out; iOS supplies bytes from PHPicker/UIDocumentPicker) --

    pub fn send_image(
        &self,
        space_id: String,
        room_id: String,
        filename: String,
        mime: String,
        data: Vec<u8>,
    ) -> FfiResult<()> {
        let space_id = parse_uuid(&space_id)?;
        let room_id = parse_uuid(&room_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            require_node(&guard)?.send_image(space_id, room_id, filename, mime, data).await?;
            Ok(())
        })
    }

    pub fn send_file(
        &self,
        space_id: String,
        room_id: String,
        filename: String,
        mime: String,
        data: Vec<u8>,
    ) -> FfiResult<()> {
        let space_id = parse_uuid(&space_id)?;
        let room_id = parse_uuid(&room_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            require_node(&guard)?.send_file(space_id, room_id, filename, mime, data).await?;
            Ok(())
        })
    }

    /// Returns the raw media bytes, or `None` if not yet synced / no key.
    pub fn get_media(&self, space_id: String, room_id: String, media_key: String) -> FfiResult<Option<Vec<u8>>> {
        let space_id = parse_uuid(&space_id)?;
        let room_id = parse_uuid(&room_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            let node = require_node(&guard)?;
            let room = node.space(space_id)?.room(room_id).await?;
            Ok(room.get_media(&media_key).await?)
        })
    }

    // -- calls --------------------------------------------------------------

    pub fn join_call_room(&self, space_id: String, room_id: String) -> FfiResult<CallStateFfi> {
        let space_id = parse_uuid(&space_id)?;
        let room_id = parse_uuid(&room_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            let node = require_node(&guard)?;
            let result = node.join_call(space_id, room_id).await;
            // Hand the joined call's shared channel to the native voice bridge
            // (the AVAudioEngine backend pumps PCM through it). Also runs on
            // failure: a failed join may already have ended the previous call.
            self.sync_ios_call(Some(node));
            Ok(result?.into())
        })
    }

    pub fn leave_call_room(&self) -> FfiResult<()> {
        // Stop sending and playing audio right away, even if the node lock is
        // busy for a moment.
        #[cfg(ios_voice)]
        if let Some(call) = self.ios_call.lock().unwrap().take() {
            call.hang_up();
        }
        self.block_on(async {
            let guard = self.node.lock().await;
            if let Some(node) = guard.as_ref() {
                node.leave_call().await;
            }
            self.sync_ios_call(guard.as_ref());
            Ok(())
        })
    }

    pub fn set_muted(&self, muted: bool) -> FfiResult<Option<CallStateFfi>> {
        // The node's sound handler holds the one mute flag: the voice bridge
        // reads it, and the returned state and CallStateChanged event report it.
        self.block_on(async {
            let guard = self.node.lock().await;
            Ok(require_node(&guard)?.set_muted(muted).map(Into::into))
        })
    }

    /// Native voice capture (iOS). Feed one chunk of microphone PCM — mono f32
    /// at the 48 kHz wire rate — from the audio engine's input tap. Encodes
    /// whole frames and broadcasts them to peers; a no-op when not in a call or
    /// muted. A no-op on non-iOS targets. Real-time safe (no runtime, no block).
    pub fn push_voice_frames(&self, samples: Vec<f32>) {
        #[cfg(ios_voice)]
        if let Some(call) = self.current_ios_call() {
            call.push_capture(&samples);
        }
        #[cfg(not(ios_voice))]
        let _ = samples;
    }

    /// Native voice playback (iOS). Returns `count` mixed peer samples — mono
    /// f32 at the 48 kHz wire rate — for the audio engine's render callback.
    /// Returns silence when not in a call, or on non-iOS targets. Real-time safe.
    pub fn render_voice_frames(&self, count: u32) -> Vec<f32> {
        #[allow(unused_mut)]
        let mut out = vec![0.0f32; count as usize];
        #[cfg(ios_voice)]
        if let Some(call) = self.current_ios_call() {
            call.render_playback(&mut out);
        }
        out
    }
}

// Internal async helpers (not exported).
impl BlabberClient {
    /// Starts a node for `identity`, wiring up the event bridge before loading
    /// spaces so their `SpaceAdded` events reach the listener. Replicates
    /// `start_node_for_identity` in the Tauri layer.
    async fn start_node_for_identity(&self, identity: Identity) -> FfiResult<()> {
        let mut node_slot = self.node.lock().await;
        if let Err(e) = self.end_session(node_slot.take()).await {
            eprintln!("failed to cleanly end previous session: {e:?}");
        }

        let mut node = Node::new(identity);
        // Core has no audio output on iOS; forward its sound effects (with its
        // rules, e.g. one receive sound per batch of messages) to the app.
        // Only with `ios_voice`: there the FFI links core's audio-free stub (a
        // workspace build for the desktop unifies in the real SoundHandler).
        #[cfg(ios_voice)]
        if let Some(listener) = self.listener.lock().unwrap().clone() {
            node.sound.set_effect_hook(Some(Arc::new(move |name: &str| {
                listener.on_event(AppEventFfi::SoundEffect { name: name.to_string() });
            })));
        }
        node.run(&self.data_dir).await?;

        let bridge = self.spawn_event_bridge(&node);
        if let Err(e) = node.load_spaces().await {
            bridge.abort();
            if let Err(se) = node.shutdown().await {
                eprintln!("failed to shut down node after failed login: {se:#}");
            }
            return Err(e.into());
        }
        *self.event_bridge.lock().unwrap() = Some(bridge);
        *node_slot = Some(node);
        Ok(())
    }

    async fn end_session(&self, node: Option<Node>) -> FfiResult<()> {
        if let Some(bridge) = self.event_bridge.lock().unwrap().take() {
            bridge.abort();
        }
        self.sync_ios_call(None);
        self.push.forget(None);
        if let Some(node) = node {
            node.shutdown().await?;
        }
        Ok(())
    }

    /// Unregisters this device from every relay of `node` and clears the
    /// token, so the next identity to log in starts without push.
    async fn forget_push(&self, node: Option<&Node>) {
        if let (Some(token), Some(node)) = (self.push.replace_token(None), node) {
            push::unregister_node(node, &token).await;
        }
    }

    /// Forwards this node's `AppEvent`s to the registered foreign listener,
    /// and registers for push with spaces and relays as they appear.
    fn spawn_event_bridge(&self, node: &Node) -> JoinHandle<()> {
        let mut rx = node.subscribe_events();
        let listener = self.listener.lock().unwrap().clone();
        let node = self.node.clone();
        let push = self.push.clone();
        self.rt.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        match &event {
                            AppEvent::SpaceAdded { space_id, .. } => {
                                spawn_push_register(&node, &push, *space_id)
                            }
                            AppEvent::MemberChanged { space_id, member } if member.member.is_relay => {
                                spawn_push_register(&node, &push, *space_id)
                            }
                            AppEvent::SpaceRemoved { space_id } => push.forget(Some(*space_id)),
                            _ => {}
                        }
                        if let (Some(l), Some(event)) = (&listener, AppEventFfi::from_core(event)) {
                            l.on_event(event);
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        eprintln!("event bridge lagged, skipped {n} events");
                        continue;
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }
}

/// A background refresh returns no earlier than this after the relay is reachable,
/// so the docs had a chance to start syncing...
const REFRESH_MIN_ONLINE: Duration = Duration::from_secs(5);
/// ...and only once no new message or room arrived for this long.
const REFRESH_QUIET: Duration = Duration::from_secs(3);

/// Registers the push token (if any) with the relays of one space, off the
/// event loop: it waits for the node lock and the network.
fn spawn_push_register(node: &NodeSlot, push: &Arc<PushState>, space_id: Uuid) {
    if push.token().is_none() {
        return;
    }
    let node = node.clone();
    let push = push.clone();
    tokio::spawn(async move { push::register(&node, &push, Some(space_id)).await });
}

fn require_node(slot: &Option<Node>) -> FfiResult<&Node> {
    slot.as_ref()
        .ok_or_else(|| BlabberError::Message("Node not started yet... please log in first".into()))
}

fn parse_uuid(s: &str) -> FfiResult<Uuid> {
    Uuid::parse_str(s).map_err(|e| BlabberError::Message(format!("invalid uuid '{s}': {e}")))
}
