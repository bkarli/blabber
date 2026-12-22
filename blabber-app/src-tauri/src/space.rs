use tauri::State;
use serde::Serialize;
use crate::{require_node, AppState};
use crate::result_ext::ResultExt;
use blabber_core::invite::{Invite, SpaceInvite};
use blabber_core::node::Snapshot;
use blabber_core::space::{JoinRequestView, Space};
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Serialize, Clone)]
pub struct SpaceInfo {
    pub id: String,
    pub name: String,
    pub admin: Option<String>,
    pub device: Option<String>,
}

impl From<&Space> for SpaceInfo {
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

#[tauri::command]
pub async fn create_server(
    state: State<'_, AppState>,
    name: String,
    encrypted: bool,
) -> Result<SpaceInfo, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Server name cannot be empty".to_string());
    }

    let node_guard = state.node.lock().await;
    let node = require_node(&node_guard)?;

    let space = if encrypted {
        node.create_space_v2(name).await.stringify_err()?
    } else {
        node.create_space(name).await.stringify_err()?
    };
    node.persist_space(&space).await.stringify_err()?;

    Ok(SpaceInfo::from(&space))
}

#[tauri::command]
pub async fn get_invite(
    state: State<'_, AppState>,
    space_id: Uuid,
) -> Result<String, String> {
    let node_guard = state.node.lock().await;
    let space = require_node(&node_guard)?.space(space_id).stringify_err()?;

    if !space.is_legacy() {
        return space.create_space_invite().await.stringify_err()?.serialize_invite().stringify_err();
    }
    space
        .create_invite()
        .await
        .stringify_err()?
        .serialize_invite()
        .stringify_err()
}

#[tauri::command]
pub async fn get_relay_invite(
    state: State<'_, AppState>,
    space_id: Uuid,
) -> Result<String, String> {
    let node_guard = state.node.lock().await;
    let space = require_node(&node_guard)?.space(space_id).stringify_err()?;

    space
        .create_relay_invite()
        .await
        .stringify_err()?
        .serialize_invite()
        .stringify_err()
}

#[tauri::command]
pub async fn join_space(
    state: State<'_, AppState>,
    ticket: String,
) -> Result<SpaceInfo, String> {
    let ticket = Zeroizing::new(ticket);
    let ticket = ticket.trim();
    if ticket.is_empty() {
        return Err("Invite ticket cannot be empty".to_string());
    }
    let node_guard = state.node.lock().await;
    let node = require_node(&node_guard)?;

    // returns the existing space if this node already joined it
    let space = match SpaceInvite::deserialize_invite(ticket.to_string()) {
        Ok(invite) => node.join_space_v2(invite).await.stringify_err()?,
        Err(_) => {
            let invite = Invite::deserialize_invite(ticket.to_string()).stringify_err()?;
            node.join_space(invite).await.stringify_err()?
        }
    };

    // rooms already published in the space's info doc are picked up by the
    // space's watchers, which `join_space` has started
    node.persist_space(&space).await.stringify_err()?;

    Ok(SpaceInfo::from(&space))
}

#[tauri::command]
pub async fn leave_space(
    state: State<'_, AppState>,
    space_id: Uuid,
) -> Result<(), String> {
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?
        .leave_space(space_id)
        .await
        .stringify_err()
}

#[tauri::command]
pub async fn snapshot(state: State<'_, AppState>) -> Result<Snapshot, String> {
    let node_guard = state.node.lock().await;
    Ok(require_node(&node_guard)?.snapshot().await)
}

#[tauri::command]
pub async fn join_requests(
    state: State<'_, AppState>,
    space_id: Uuid,
) -> Result<Vec<JoinRequestView>, String> {
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.join_requests(space_id).await.stringify_err()
}

#[tauri::command]
pub async fn admit(
    state: State<'_, AppState>,
    space_id: Uuid,
    device: String,
    identity: String,
) -> Result<(), String> {
    let device = device.parse::<iroh_docs::AuthorId>().stringify_err()?;
    let identity = identity.parse::<iroh::EndpointId>().stringify_err()?;
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.admit(space_id, device, identity).await.stringify_err()
}

#[tauri::command]
pub async fn make_admin(
    state: State<'_, AppState>,
    space_id: Uuid,
    device: String,
    wait: bool,
) -> Result<(), String> {
    let device = device.parse::<iroh_docs::AuthorId>().stringify_err()?;
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.make_admin(space_id, device, wait).await.stringify_err()
}

#[tauri::command]
pub async fn remove_device(
    state: State<'_, AppState>,
    space_id: Uuid,
    device: String,
) -> Result<(), String> {
    let device = device.parse::<iroh_docs::AuthorId>().stringify_err()?;
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.remove_device(space_id, device).await.stringify_err()
}

#[tauri::command]
pub async fn remove_member(
    state: State<'_, AppState>,
    space_id: Uuid,
    identity: String,
) -> Result<usize, String> {
    let identity = identity.parse::<iroh::EndpointId>().stringify_err()?;
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.remove_member(space_id, identity).await.stringify_err()
}

#[tauri::command]
pub async fn approve_relay(
    state: State<'_, AppState>,
    space_id: Uuid,
    endpoint: String,
    name: String,
) -> Result<(), String> {
    let endpoint = endpoint.trim().parse::<iroh::EndpointId>().stringify_err()?;
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.approve_relay(space_id, endpoint, name).await.stringify_err()
}

#[tauri::command]
pub async fn remove_relay(
    state: State<'_, AppState>,
    space_id: Uuid,
    endpoint: String,
) -> Result<(), String> {
    let endpoint = endpoint.trim().parse::<iroh::EndpointId>().stringify_err()?;
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.remove_relay(space_id, endpoint).await.stringify_err()
}

#[tauri::command]
pub async fn remove_broken_space(
    state: State<'_, AppState>,
    space_id: Uuid,
) -> Result<(), String> {
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.remove_broken_space(space_id).await.stringify_err()
}

#[tauri::command]
pub async fn rejoin_broken_space(
    state: State<'_, AppState>,
    space_id: Uuid,
) -> Result<SpaceInfo, String> {
    let node_guard = state.node.lock().await;
    let node = require_node(&node_guard)?;
    let space = node.rejoin_broken_space(space_id).await.stringify_err()?;
    node.persist_space(&space).await.stringify_err()?;
    Ok(SpaceInfo::from(&space))
}
