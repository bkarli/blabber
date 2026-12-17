//! Optional push notifications (cargo feature `push`).
//!
//! A blind relay can't read messages, but it sees ciphertext arrive
//! (`AppEvent::RelayActivity`). Members' phones register a device token
//! over [`protocol::PUSH_ALPN`], proving membership with the space's push
//! key; the [`dispatch::Dispatcher`] then sends a content-free "activity in
//! room R of space S" push through a [`PushSender`], and the app fetches and
//! decrypts the message itself.
//!
//! The code is open; only the operator holding the Apple signing key
//! (`[push.apns]`) or the Firebase service account (`[push.fcm]`) can
//! deliver to the official apps.

pub mod apns;
pub mod dispatch;
pub mod fcm;
pub mod protocol;
pub mod store;

use std::collections::HashMap;
use std::future::Future;
use std::path::Path;
use std::sync::{Arc, Mutex as StdMutex};

use anyhow::Result;
use blabber_core::node::Node;
use uuid::Uuid;

use crate::space_manager::NodeSpaceManager;

/// Where a device token is delivered (shared with the apps' wire format).
pub use blabber_core::push::Platform;

/// What a push says: only ids, never content, names or senders.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PushPayload {
    pub space_id: Uuid,
    pub room_id: Uuid,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendOutcome {
    Delivered,
    /// The token is dead for good (APNs 410): forget it.
    Unregistered,
    Failed(String),
}

/// A push service (APNs now; FCM could implement this later).
pub trait PushSender: Send + Sync + 'static {
    fn send(
        &self,
        platform: Platform,
        device_token: &str,
        payload: PushPayload,
    ) -> impl Future<Output = SendOutcome> + Send;
}

/// Delivers each push through the service of its platform: APNs for iOS,
/// FCM for Android. Either may be missing; its devices then get nothing.
#[derive(Default)]
pub struct Senders {
    pub apns: Option<apns::ApnsSender>,
    pub fcm: Option<fcm::FcmSender>,
}

impl Senders {
    /// The senders configured under `[push]`; `None` if there are none.
    pub fn from_config(config: &crate::config::PushConfig) -> Result<Option<Self>> {
        let apns = config.apns.as_ref().map(apns::ApnsSender::new).transpose()?;
        let fcm = config.fcm.as_ref().map(fcm::FcmSender::new).transpose()?;
        if apns.is_none() && fcm.is_none() {
            return Ok(None);
        }
        Ok(Some(Self { apns, fcm }))
    }
}

impl PushSender for Senders {
    async fn send(&self, platform: Platform, device_token: &str, payload: PushPayload) -> SendOutcome {
        match platform {
            Platform::Ios => match &self.apns {
                Some(apns) => apns.send(platform, device_token, payload).await,
                None => SendOutcome::Failed("no [push.apns] configured for iOS devices".to_string()),
            },
            Platform::Android => match &self.fcm {
                Some(fcm) => fcm.send(platform, device_token, payload).await,
                None => SendOutcome::Failed("no [push.fcm] configured for Android devices".to_string()),
            },
        }
    }
}

/// Push keys of the spaces this node relays, kept in step with the node.
#[derive(Debug, Default)]
pub struct PushKeys {
    keys: StdMutex<HashMap<Uuid, [u8; 32]>>,
}

impl PushKeys {
    pub fn refresh(&self, node: &Node) {
        let keys = node
            .spaces()
            .iter()
            .filter_map(|space| space.push_key().map(|key| (space.id(), key)))
            .collect();
        *self.keys.lock().unwrap() = keys;
    }

    pub fn get(&self, space_id: Uuid) -> Option<[u8; 32]> {
        self.keys.lock().unwrap().get(&space_id).copied()
    }
}

/// The parts mounted on a node before it starts.
pub struct Push {
    keys: Arc<PushKeys>,
    store: Arc<store::TokenStore>,
}

impl Push {
    /// Loads the token store under `data_dir/push/` and mounts the
    /// registration protocol on `node`. Call before the node runs.
    pub fn mount(node: &mut Node, data_dir: &Path) -> Result<Self> {
        let store = Arc::new(store::TokenStore::open(&data_dir.join("push").join("tokens.bin"))?);
        let keys = Arc::new(PushKeys::default());
        node.add_protocol(
            protocol::PUSH_ALPN,
            protocol::PushProtocol::new(keys.clone(), store.clone()),
        )?;
        Ok(Self { keys, store })
    }

    /// Keeps the push keys in step with attach/detach and starts sending.
    pub fn start<S: PushSender>(self, manager: &mut NodeSpaceManager, sender: S) {
        let keys = self.keys.clone();
        manager.on_spaces_changed(move |node| keys.refresh(node));
        self.keys.refresh(manager.node());

        let dispatcher = dispatch::Dispatcher::new(sender, self.store.clone());
        dispatcher.spawn(manager.node().subscribe_events());
    }
}
