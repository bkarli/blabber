//! `blabber/push/1`, relay side: verifies membership proofs and keeps the
//! token store. The wire format (and the client call) lives in
//! `blabber_core::push`, shared with the apps; it is re-exported here.

use std::sync::Arc;

use anyhow::{bail, Result};
use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler};
use iroh::EndpointId;
use uuid::Uuid;

pub use blabber_core::push::{proof, send_request, Reply, Request, PUSH_ALPN};
use blabber_core::push::{MAX_REQUEST, MAX_TOKEN_LEN};

use super::store::{Registration, TokenStore};
use super::PushKeys;

#[derive(Debug)]
pub struct PushProtocol {
    keys: Arc<PushKeys>,
    store: Arc<TokenStore>,
}

impl PushProtocol {
    pub fn new(keys: Arc<PushKeys>, store: Arc<TokenStore>) -> Self {
        Self { keys, store }
    }

    fn verify(&self, space_id: Uuid, device_token: &str, dialer: EndpointId, proof: &[u8; 32]) -> Result<()> {
        if device_token.is_empty() || device_token.len() > MAX_TOKEN_LEN {
            bail!("bad device token length");
        }
        let Some(key) = self.keys.get(space_id) else {
            bail!("this node doesn't relay that space, or has no push key for it");
        };
        let expected = blake3::Hash::from_bytes(blabber_core::push::proof(&key, space_id, device_token, dialer));
        // blake3::Hash compares in constant time
        if expected != blake3::Hash::from_bytes(*proof) {
            bail!("invalid membership proof");
        }
        Ok(())
    }

    fn handle(&self, request: Request, dialer: EndpointId) -> Result<()> {
        match request {
            Request::Register { space_id, author_id, platform, device_token, proof } => {
                self.verify(space_id, &device_token, dialer, &proof)?;
                self.store.register(space_id, Registration { author_id, platform, device_token })
            }
            Request::Unregister { space_id, device_token, proof } => {
                self.verify(space_id, &device_token, dialer, &proof)?;
                self.store.unregister(space_id, &device_token)
            }
        }
    }
}

impl ProtocolHandler for PushProtocol {
    async fn accept(&self, connection: Connection) -> Result<(), AcceptError> {
        let dialer = connection.remote_id();
        let (mut send, mut recv) = connection.accept_bi().await.map_err(std::io::Error::other)?;
        let bytes = recv.read_to_end(MAX_REQUEST).await.map_err(std::io::Error::other)?;

        let reply = match postcard::from_bytes::<Request>(&bytes) {
            Ok(request) => {
                // the token store writes and fsyncs a file: keep it off the async workers
                let this = Self { keys: self.keys.clone(), store: self.store.clone() };
                let handled = tokio::task::spawn_blocking(move || this.handle(request, dialer))
                    .await
                    .map_err(std::io::Error::other)?;
                match handled {
                    Ok(()) => Reply::Ok,
                    Err(e) => {
                        eprintln!("push: rejected request from {dialer}: {e:#}");
                        Reply::Rejected(format!("{e:#}"))
                    }
                }
            }
            Err(_) => Reply::Rejected("malformed request".to_string()),
        };

        let encoded = postcard::to_allocvec(&reply).map_err(std::io::Error::other)?;
        send.write_all(&encoded).await.map_err(std::io::Error::other)?;
        send.finish().map_err(std::io::Error::other)?;
        // keep the connection open until the client has read the reply
        connection.closed().await;
        Ok(())
    }
}

#[cfg(test)]
#[path = "../unit_tests/push/protocol.rs"]
mod tests;
