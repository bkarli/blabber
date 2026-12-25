//! Turns `RelayActivity` into pushes: skip the sender's own devices,
//! coalesce bursts, forget tokens APNs reports dead.

use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Duration;

use blabber_core::AppEvent;
use tokio::sync::broadcast;
use tokio::time::Instant;
use uuid::Uuid;

use super::store::TokenStore;
use super::{PushPayload, PushSender, SendOutcome};

/// At most one push per (device, room) in this window; later activity in it
/// is dropped, not queued.
pub const COALESCE_WINDOW: Duration = Duration::from_secs(30);

pub struct Dispatcher<S> {
    sender: S,
    store: Arc<TokenStore>,
    window: Duration,
    last_sent: StdMutex<HashMap<(String, Uuid), Instant>>,
}

impl<S: PushSender> Dispatcher<S> {
    pub fn new(sender: S, store: Arc<TokenStore>) -> Self {
        Self::with_window(sender, store, COALESCE_WINDOW)
    }

    pub fn with_window(sender: S, store: Arc<TokenStore>, window: Duration) -> Self {
        Self { sender, store, window, last_sent: StdMutex::new(HashMap::new()) }
    }

    pub fn spawn(self, mut events: broadcast::Receiver<AppEvent>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(event) => self.handle(&event).await,
                    Err(broadcast::error::RecvError::Lagged(n)) => {
                        eprintln!("push: dispatcher lagged, skipped {n} event(s)");
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        })
    }

    pub async fn handle(&self, event: &AppEvent) {
        let AppEvent::RelayActivity { space_id, room_id, author_id } = event else { return };
        let payload = PushPayload { space_id: *space_id, room_id: *room_id };

        for registration in self.store.for_space(*space_id) {
            if &registration.author_id == author_id {
                continue; // don't notify the sender
            }
            if !self.claim_slot(&registration.device_token, *room_id) {
                continue;
            }
            match self.sender.send(registration.platform, &registration.device_token, payload).await {
                SendOutcome::Delivered => {}
                SendOutcome::Unregistered => {
                    let store = self.store.clone();
                    let token = registration.device_token.clone();
                    match tokio::task::spawn_blocking(move || store.remove_token(&token)).await {
                        Ok(Ok(())) => {}
                        Ok(Err(e)) => eprintln!("push: failed to forget a dead token: {e:#}"),
                        Err(e) => eprintln!("push: failed to forget a dead token: {e}"),
                    }
                }
                SendOutcome::Failed(reason) => eprintln!("push: send failed: {reason}"),
            }
        }
    }

    /// True if this (device, room) may be pushed now, and records it.
    fn claim_slot(&self, device_token: &str, room_id: Uuid) -> bool {
        let now = Instant::now();
        let mut last = self.last_sent.lock().unwrap();
        let key = (device_token.to_string(), room_id);
        if last.get(&key).is_some_and(|at| now.duration_since(*at) < self.window) {
            return false;
        }
        last.insert(key, now);
        last.retain(|_, at| now.duration_since(*at) < self.window);
        true
    }
}

#[cfg(test)]
#[path = "../unit_tests/push/dispatch.rs"]
mod tests;
