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

use blabber_core::identity::Identity;
use blabber_core::invite::Invite;
use blabber_core::node::Node;
use blabber_core::storage::{sanitize_path_component, NodeStorage};
use tokio::runtime::Runtime;
use tokio::sync::broadcast;
use tokio::sync::Mutex as TokioMutex;
use tokio::task::JoinHandle;
use uuid::Uuid;
use zeroize::Zeroizing;

use crate::dto::*;
use crate::error::{BlabberError, FfiResult};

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
    node: TokioMutex<Option<Node>>,
    /// Forwards the running node's events to the foreign listener. Aborted when
    /// the session ends.
    event_bridge: StdMutex<Option<JoinHandle<()>>>,
    listener: StdMutex<Option<Arc<dyn EventListener>>>,
    /// The live native-mobile voice call (iOS only): owns the Opus encoder and
    /// drives blabber-core's cpal-free PCM bridge. `None` when not in a call.
    /// Accessed directly (not via the tokio runtime) so the audio engine's
    /// capture and render callbacks stay on the real-time path.
    #[cfg(target_os = "ios")]
    ios_call: StdMutex<Option<blabber_core::channel::IosActiveCall>>,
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
            node: TokioMutex::new(None),
            event_bridge: StdMutex::new(None),
            listener: StdMutex::new(None),
            #[cfg(target_os = "ios")]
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

    pub fn logout(&self) -> FfiResult<()> {
        let node = self.block_on(async { self.node.lock().await.take() });
        self.block_on(self.end_session(node))
    }

    pub fn delete_identity(&self, display_name: String) -> FfiResult<()> {
        let node = self.block_on(async { self.node.lock().await.take() });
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

    pub fn create_server(&self, name: String) -> FfiResult<SpaceInfoFfi> {
        let name = name.trim();
        if name.is_empty() {
            return Err("Server name cannot be empty".into());
        }
        self.block_on(async {
            let guard = self.node.lock().await;
            let node = require_node(&guard)?;
            let space = node.create_space(name).await?;
            node.persist_space(&space).await?;
            Ok(SpaceInfoFfi { id: space.id().to_string(), name: space.name().to_string() })
        })
    }

    pub fn join_space(&self, ticket: String) -> FfiResult<SpaceInfoFfi> {
        let ticket = Zeroizing::new(ticket);
        let ticket = ticket.trim();
        if ticket.is_empty() {
            return Err("Invite ticket cannot be empty".into());
        }
        let invite = Invite::deserialize_invite(ticket.to_string())?;
        self.block_on(async {
            let guard = self.node.lock().await;
            let node = require_node(&guard)?;
            let space = node.join_space(invite).await?;
            node.persist_space(&space).await?;
            Ok(SpaceInfoFfi { id: space.id().to_string(), name: space.name().to_string() })
        })
    }

    pub fn leave_space(&self, space_id: String) -> FfiResult<()> {
        let space_id = parse_uuid(&space_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            require_node(&guard)?.leave_space(space_id).await?;
            Ok(())
        })
    }

    pub fn get_invite(&self, space_id: String) -> FfiResult<String> {
        let space_id = parse_uuid(&space_id)?;
        self.block_on(async {
            let guard = self.node.lock().await;
            let space = require_node(&guard)?.space(space_id)?;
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

    pub fn my_endpoint_id(&self) -> FfiResult<String> {
        self.block_on(async {
            let guard = self.node.lock().await;
            let node = require_node(&guard)?;
            let endpoint = node.endpoint.as_ref().ok_or("Endpoint not created yet")?;
            Ok(endpoint.id().to_string())
        })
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
            let state: CallStateFfi = node.join_call(space_id, room_id).await?.into();
            // Hand the just-joined call's shared channel to the native voice
            // bridge; the AVAudioEngine backend then pumps PCM through it.
            #[cfg(target_os = "ios")]
            {
                let channel = node.active_call_rooms.lock().unwrap().get(&room_id).cloned();
                if let Some(channel) = channel {
                    match blabber_core::channel::IosActiveCall::start(channel) {
                        Ok(call) => *self.ios_call.lock().unwrap() = Some(call),
                        Err(e) => eprintln!("[ios voice] failed to start call audio: {e:#}"),
                    }
                }
            }
            Ok(state)
        })
    }

    pub fn leave_call_room(&self) -> FfiResult<()> {
        #[cfg(target_os = "ios")]
        if let Some(call) = self.ios_call.lock().unwrap().take() {
            call.hang_up();
        }
        self.block_on(async {
            let guard = self.node.lock().await;
            if let Some(node) = guard.as_ref() {
                node.leave_call().await;
            }
            Ok(())
        })
    }

    pub fn set_muted(&self, muted: bool) -> FfiResult<Option<CallStateFfi>> {
        #[cfg(target_os = "ios")]
        if let Some(call) = self.ios_call.lock().unwrap().as_ref() {
            call.set_muted(muted);
        }
        self.block_on(async {
            let guard = self.node.lock().await;
            // The stub SoundHandler on iOS always reports unmuted, so reflect the
            // caller's requested state in the returned snapshot.
            Ok(require_node(&guard)?.set_muted(muted).map(|state| {
                let mut state: CallStateFfi = state.into();
                state.muted = muted;
                state
            }))
        })
    }

    /// Native voice capture (iOS). Feed one chunk of microphone PCM — mono f32
    /// at the 48 kHz wire rate — from the audio engine's input tap. Encodes
    /// whole frames and broadcasts them to peers; a no-op when not in a call or
    /// muted. A no-op on non-iOS targets. Real-time safe (no runtime, no block).
    pub fn push_voice_frames(&self, samples: Vec<f32>) {
        #[cfg(target_os = "ios")]
        if let Ok(guard) = self.ios_call.try_lock() {
            if let Some(call) = guard.as_ref() {
                call.push_capture(&samples);
            }
        }
        #[cfg(not(target_os = "ios"))]
        let _ = samples;
    }

    /// Native voice playback (iOS). Returns `count` mixed peer samples — mono
    /// f32 at the 48 kHz wire rate — for the audio engine's render callback.
    /// Returns silence when not in a call, or on non-iOS targets. Real-time safe.
    pub fn render_voice_frames(&self, count: u32) -> Vec<f32> {
        let mut out = vec![0.0f32; count as usize];
        #[cfg(target_os = "ios")]
        if let Ok(guard) = self.ios_call.try_lock() {
            if let Some(call) = guard.as_ref() {
                call.render_playback(&mut out);
            }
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
        if let Some(node) = node {
            node.shutdown().await?;
        }
        Ok(())
    }

    /// Forwards this node's `AppEvent`s to the registered foreign listener.
    fn spawn_event_bridge(&self, node: &Node) -> JoinHandle<()> {
        let mut rx = node.subscribe_events();
        let listener = self.listener.lock().unwrap().clone();
        self.rt.spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(event) => {
                        if let Some(l) = &listener {
                            l.on_event(event.into());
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

fn require_node(slot: &Option<Node>) -> FfiResult<&Node> {
    slot.as_ref()
        .ok_or_else(|| BlabberError::Message("Node not started yet... please log in first".into()))
}

fn parse_uuid(s: &str) -> FfiResult<Uuid> {
    Uuid::parse_str(s).map_err(|e| BlabberError::Message(format!("invalid uuid '{s}': {e}")))
}
