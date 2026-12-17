//! `blabber/push/1`: a device registers or unregisters its push token for a
//! space. One request per bidirectional stream, postcard-encoded both ways.
//!
//! The relay can't read the member list, so membership is proven with
//! `proof = keyed_blake3(push_key, space_id ‖ len(token) ‖ token ‖ dialer id)`.
//! Only members can derive `push_key` from the space key; binding the
//! dialing endpoint id stops a captured request from being replayed by
//! another endpoint.

use std::sync::Arc;

use anyhow::{bail, Context, Result};
use iroh::endpoint::Connection;
use iroh::protocol::{AcceptError, ProtocolHandler};
use iroh::{Endpoint, EndpointAddr, EndpointId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::store::{Registration, TokenStore};
use super::{Platform, PushKeys};

pub const PUSH_ALPN: &[u8] = b"blabber/push/1";

/// Largest request accepted, in bytes. APNs tokens are 64 hex chars.
const MAX_REQUEST: usize = 1024;
const MAX_TOKEN_LEN: usize = 256;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Request {
    Register {
        space_id: Uuid,
        /// The device owner's author id in this space, so their own
        /// messages don't notify them.
        author_id: String,
        platform: Platform,
        device_token: String,
        proof: [u8; 32],
    },
    Unregister {
        space_id: Uuid,
        device_token: String,
        proof: [u8; 32],
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Reply {
    Ok,
    Rejected(String),
}

/// The membership proof for one (space, token) from one dialing endpoint.
pub fn proof(push_key: &[u8; 32], space_id: Uuid, device_token: &str, dialer: EndpointId) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_keyed(push_key);
    hasher.update(space_id.as_bytes());
    hasher.update(&(device_token.len() as u64).to_le_bytes());
    hasher.update(device_token.as_bytes());
    hasher.update(dialer.as_bytes());
    *hasher.finalize().as_bytes()
}

/// Client side, for apps and tests: sends one request and returns the reply.
pub async fn send_request(endpoint: &Endpoint, root: impl Into<EndpointAddr>, request: &Request) -> Result<Reply> {
    let connection = endpoint.connect(root, PUSH_ALPN).await.context("connecting to root node")?;
    let (mut send, mut recv) = connection.open_bi().await?;
    send.write_all(&postcard::to_allocvec(request)?).await?;
    send.finish()?;
    let bytes = recv.read_to_end(MAX_REQUEST).await?;
    connection.close(0u32.into(), b"done");
    Ok(postcard::from_bytes(&bytes)?)
}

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
        let expected = blake3::Hash::from_bytes(super::protocol::proof(&key, space_id, device_token, dialer));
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
