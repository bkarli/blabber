//! Push registration with the blind relays (blabber-root) of each space.
//!
//! A relay built with push sends (APNs for iOS, FCM for Android) a content-free "activity in room R of space
//! S" notification to every device registered for S. The app registers its
//! device token with every relay member of every space it is in, proving
//! membership with the space's push key (see `blabber_core::push`).
//!
//! Registration is best effort and idempotent on the relay side: it runs when
//! the token is set, when a space is added and when a relay shows up in a
//! space's member list. Within one session each (space, relay) pair is
//! contacted once per token, unless the attempt failed on the network.

use std::collections::HashSet;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use blabber_core::node::Node;
use blabber_core::push::{member_request, send_request, Platform, Reply};
use blabber_core::space::Space;
use iroh::{Endpoint, EndpointId};
use tokio::sync::Mutex as TokioMutex;
use uuid::Uuid;

/// How long one request to one relay may take (connect + reply).
const REGISTER_TIMEOUT: Duration = Duration::from_secs(20);
/// Unregistering happens while the user waits (leave space, log out): shorter.
const UNREGISTER_TIMEOUT: Duration = Duration::from_secs(5);

pub(crate) type NodeSlot = Arc<TokioMutex<Option<Node>>>;

#[derive(Default)]
pub(crate) struct PushState {
    /// This device's push token (APNs or FCM), or `None` when push is off.
    token: StdMutex<Option<String>>,
    /// (space, relay) pairs the current token reached in this session.
    registered: StdMutex<HashSet<(Uuid, EndpointId)>>,
}

impl PushState {
    pub(crate) fn token(&self) -> Option<String> {
        self.token.lock().unwrap().clone()
    }

    /// Sets the token and returns the previous one. A new token starts over.
    pub(crate) fn replace_token(&self, token: Option<String>) -> Option<String> {
        let old = std::mem::replace(&mut *self.token.lock().unwrap(), token.clone());
        if old != token {
            self.registered.lock().unwrap().clear();
        }
        old
    }

    /// Forgets what was registered (session ended, or the space was left).
    pub(crate) fn forget(&self, space_id: Option<Uuid>) {
        let mut registered = self.registered.lock().unwrap();
        match space_id {
            Some(id) => registered.retain(|(space, _)| *space != id),
            None => registered.clear(),
        }
    }

    /// Claims a (space, relay) pair for `token`; false if already done or if
    /// the token changed meanwhile.
    fn claim(&self, token: &str, space_id: Uuid, relay: EndpointId) -> bool {
        if self.token.lock().unwrap().as_deref() != Some(token) {
            return false;
        }
        self.registered.lock().unwrap().insert((space_id, relay))
    }

    fn release(&self, space_id: Uuid, relay: EndpointId) {
        self.registered.lock().unwrap().remove(&(space_id, relay));
    }
}

/// Which push service this build's tokens belong to.
#[cfg(target_os = "android")]
const PLATFORM: Platform = Platform::Android;
#[cfg(not(target_os = "android"))]
const PLATFORM: Platform = Platform::Ios;

/// Normalizes a token from the app. APNs tokens are hex, so they get one
/// canonical (lowercase) spelling; FCM tokens are case-sensitive and kept as is.
pub(crate) fn normalize_token(token: Option<String>) -> Option<String> {
    token
        .map(|t| t.trim().to_string())
        .map(|t| if t.chars().all(|c| c.is_ascii_hexdigit()) { t.to_ascii_lowercase() } else { t })
        .filter(|t| !t.is_empty() && t.len() <= blabber_core::push::MAX_TOKEN_LEN)
}

/// The endpoint and the spaces (all, or just `only`) of the running node.
async fn session(node: &NodeSlot, only: Option<Uuid>) -> Option<(Endpoint, Vec<Space>)> {
    let guard = node.lock().await;
    let node = guard.as_ref()?;
    let endpoint = node.endpoint.clone()?;
    let spaces = match only {
        Some(id) => node.space(id).ok().into_iter().collect(),
        None => node.spaces(),
    };
    Some((endpoint, spaces))
}

/// The endpoint ids of the relays announced in `space`'s member list.
async fn relays_of(space: &Space) -> Vec<EndpointId> {
    match space.list_members().await {
        Ok(members) => members
            .into_iter()
            .filter(|m| m.is_relay)
            .filter_map(|m| m.endpoint_id.parse().ok())
            .collect(),
        Err(e) => {
            eprintln!("[push] could not read the members of {}: {e:#}", space.id());
            Vec::new()
        }
    }
}

/// Registers the current token with the relays of every space (or of `only`).
pub(crate) async fn register(node: &NodeSlot, push: &PushState, only: Option<Uuid>) {
    let Some(token) = push.token() else { return };
    let Some((endpoint, spaces)) = session(node, only).await else { return };
    for space in spaces {
        register_space(push, &endpoint, &space, &token).await;
    }
}

async fn register_space(push: &PushState, endpoint: &Endpoint, space: &Space, token: &str) {
    // `None`: no push key for this space, nothing to prove membership with
    let Some(request) = member_request(space, endpoint, token, PLATFORM, true) else { return };
    for relay in relays_of(space).await {
        if !push.claim(token, space.id(), relay) {
            continue;
        }
        match tokio::time::timeout(REGISTER_TIMEOUT, send_request(endpoint, relay, &request)).await {
            Ok(Ok(Reply::Ok)) => eprintln!("[push] registered with relay {} for {}", relay.fmt_short(), space.id()),
            // e.g. a relay without push, or one attached with a pre-push
            // ticket: asking again this session won't change the answer
            Ok(Ok(Reply::Rejected(reason))) => {
                eprintln!("[push] relay {} declined {}: {reason}", relay.fmt_short(), space.id())
            }
            Ok(Err(e)) => {
                eprintln!("[push] relay {} unreachable: {e:#}", relay.fmt_short());
                push.release(space.id(), relay);
            }
            Err(_) => {
                eprintln!("[push] relay {} timed out", relay.fmt_short());
                push.release(space.id(), relay);
            }
        }
    }
}

/// Asks the relays of `spaces` to stop pushing `token`. Best effort, bounded.
pub(crate) async fn unregister(endpoint: &Endpoint, spaces: &[Space], token: &str) {
    let mut requests = tokio::task::JoinSet::new();
    for space in spaces {
        let Some(request) = member_request(space, endpoint, token, PLATFORM, false) else { continue };
        for relay in relays_of(space).await {
            let endpoint = endpoint.clone();
            let request = request.clone();
            requests.spawn(async move {
                match tokio::time::timeout(UNREGISTER_TIMEOUT, send_request(&endpoint, relay, &request)).await {
                    Ok(Ok(Reply::Ok)) => {}
                    Ok(Ok(Reply::Rejected(reason))) => eprintln!("[push] unregister declined: {reason}"),
                    Ok(Err(e)) => eprintln!("[push] unregister failed: {e:#}"),
                    Err(_) => eprintln!("[push] unregister timed out"),
                }
            });
        }
    }
    requests.join_all().await;
}

/// `unregister` for the spaces of the running node.
pub(crate) async fn unregister_session(node: &NodeSlot, only: Option<Uuid>, token: &str) {
    if let Some((endpoint, spaces)) = session(node, only).await {
        unregister(&endpoint, &spaces, token).await;
    }
}

/// `unregister` for every space of a node that was already taken out of its slot.
pub(crate) async fn unregister_node(node: &Node, token: &str) {
    if let Some(endpoint) = node.endpoint.clone() {
        unregister(&endpoint, &node.spaces(), token).await;
    }
}
