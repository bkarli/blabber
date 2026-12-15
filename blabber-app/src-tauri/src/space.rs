use tauri::State;
use serde::Serialize;
use crate::{require_node, AppState};
use crate::result_ext::ResultExt;
use blabber_core::invite::Invite;
use blabber_core::presence::MemberView;
use blabber_core::space::Space;
use uuid::Uuid;
use zeroize::Zeroizing;

#[derive(Serialize, Clone)]
pub struct SpaceInfo {
    pub id: String,
    pub name: String,
}

impl From<&Space> for SpaceInfo {
    fn from(space: &Space) -> Self {
        Self {
            id: space.id().to_string(),
            name: space.name().to_string(),
        }
    }
}

#[tauri::command]
pub async fn create_server(
    state: State<'_, AppState>,
    name: String,
) -> Result<SpaceInfo, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Server name cannot be empty".to_string());
    }

    let node_guard = state.node.lock().await;
    let node = require_node(&node_guard)?;

    let space = node.create_space(name).await.stringify_err()?;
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
pub async fn list_servers(state: State<'_, AppState>) -> Result<Vec<SpaceInfo>, String> {
    let node_guard = state.node.lock().await;
    Ok(require_node(&node_guard)?
        .spaces()
        .iter()
        .map(SpaceInfo::from)
        .collect())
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
    let invite = Invite::deserialize_invite(ticket.to_string()).stringify_err()?;

    let node_guard = state.node.lock().await;
    let node = require_node(&node_guard)?;

    // returns the existing space if this node already joined it
    let space = node.join_space(invite).await.stringify_err()?;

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
pub async fn list_members(state: State<'_, AppState>, space_id: Uuid) -> Result<Vec<MemberView>, String> {
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.members(space_id).await.stringify_err()
}
