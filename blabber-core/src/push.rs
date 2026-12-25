//! Wire format of `blabber/push/1`, shared by the relay (blabber-root, which
//! serves it) and the apps (which register their device tokens with it).
//!
//! A device registers or unregisters its push token for one space. One request
//! per bidirectional stream, postcard-encoded both ways.
//!
//! The relay can't read the member list, so membership is proven with
//! `proof = keyed_blake3(push_key, space_id ‖ len(token) ‖ token ‖ dialer id)`.
//! Only members can derive `push_key` from the space key; binding the
//! dialing endpoint id stops a captured request from being replayed by
//! another endpoint.

use anyhow::{Context, Result};
use iroh::{Endpoint, EndpointAddr, EndpointId};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::space::Space;

pub const PUSH_ALPN: &[u8] = b"blabber/push/1";

/// Largest request or reply accepted, in bytes. APNs tokens are 64 hex chars.
pub const MAX_REQUEST: usize = 1024;
pub const MAX_TOKEN_LEN: usize = 256;

/// Where a device token is delivered. Android is a later addition.
/// Part of the wire format and of the relay's token store: append only.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Platform {
    Ios,
}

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

/// Client side: sends one request to a relay and returns its reply.
pub async fn send_request(endpoint: &Endpoint, root: impl Into<EndpointAddr>, request: &Request) -> Result<Reply> {
    let connection = endpoint.connect(root, PUSH_ALPN).await.context("connecting to root node")?;
    let (mut send, mut recv) = connection.open_bi().await?;
    send.write_all(&postcard::to_allocvec(request)?).await?;
    send.finish()?;
    let bytes = recv.read_to_end(MAX_REQUEST).await?;
    connection.close(0u32.into(), b"done");
    Ok(postcard::from_bytes(&bytes)?)
}

/// What a member sends a relay of `space` to (un)register `device_token`.
/// `None` if this node can't prove membership: a blind relay itself, or a
/// space without a push key.
pub fn member_request(
    space: &Space,
    endpoint: &Endpoint,
    device_token: &str,
    platform: Platform,
    register: bool,
) -> Option<Request> {
    space.key()?; // only members hold the space key
    let push_key = space.push_key()?;
    let author = space.author()?;
    let space_id = space.id();
    let proof = proof(&push_key, space_id, device_token, endpoint.id());
    Some(if register {
        Request::Register {
            space_id,
            author_id: author.to_string(),
            platform,
            device_token: device_token.to_string(),
            proof,
        }
    } else {
        Request::Unregister { space_id, device_token: device_token.to_string(), proof }
    })
}

#[cfg(test)]
#[path = "unit_tests/push.rs"]
mod tests;
