use tauri::State;
use serde::Serialize;
use blabber_core::call_rooms::CallState;
use uuid::Uuid;
use crate::{require_node, AppState};
use crate::result_ext::ResultExt;

#[derive(Serialize, Clone)]
pub struct CallRoomInfo {
    pub id: String,
    pub name: String,
}

/// Creates a new call room in a space and publishes it for other members to discover.
#[tauri::command]
pub async fn create_call_room(
    state: State<'_, AppState>,
    space_id: Uuid,
    name: String,
) -> Result<CallRoomInfo, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Room name cannot be empty".to_string());
    }
    let node_guard = state.node.lock().await;
    let node = require_node(&node_guard)?;
    let space = node.space(space_id).stringify_err()?;
    let author = space.writable_author().stringify_err()?;
    let room = space
        .create_call_room(node, author, name)
        .await
        .stringify_err()?;
    Ok(CallRoomInfo {
        id: room.id.to_string(),
        name: room.name.clone(),
    })
}

/// Lists the call rooms known to a space.
#[tauri::command]
pub async fn list_call_rooms(
    state: State<'_, AppState>,
    space_id: Uuid,
) -> Result<Vec<CallRoomInfo>, String> {
    let node_guard = state.node.lock().await;
    let space = require_node(&node_guard)?.space(space_id).stringify_err()?;
    let call_rooms = space.call_rooms.lock().await;
    Ok(call_rooms
        .iter()
        .map(|r| CallRoomInfo {
            id: r.id.to_string(),
            name: r.name.clone(),
        })
        .collect())
}

/// Lists the endpoint ids currently marked active in a call room's roster.
#[tauri::command]
pub async fn list_call_participants(
    state: State<'_, AppState>,
    space_id: Uuid,
    room_id: Uuid,
) -> Result<Vec<String>, String> {
    let node_guard = state.node.lock().await;
    let node = require_node(&node_guard)?;
    let blobs = node.blobs.clone().ok_or("blobs not created yet")?;
    let room = node.space(space_id).stringify_err()?.call_room(room_id).await.stringify_err()?;
    room.list_active_members(blobs).await.stringify_err()
}

#[tauri::command]
pub async fn join_call_room(
    state: State<'_, AppState>,
    space_id: Uuid,
    room_id: Uuid,
) -> Result<CallState, String> {
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?
        .join_call(space_id, room_id)
        .await
        .stringify_err()
}

#[tauri::command]
pub async fn leave_call_room(state: State<'_, AppState>) -> Result<(), String> {
    let node_guard = state.node.lock().await;
    if let Some(node) = node_guard.as_ref() {
        node.leave_call().await;
    }
    Ok(())
}

#[tauri::command]
pub async fn current_call(state: State<'_, AppState>) -> Result<Option<CallState>, String> {
    let node_guard = state.node.lock().await;
    Ok(node_guard.as_ref().and_then(|node| node.current_call()))
}

#[tauri::command]
pub async fn set_muted(state: State<'_, AppState>, muted: bool) -> Result<Option<CallState>, String> {
    let node_guard = state.node.lock().await;
    Ok(require_node(&node_guard)?.set_muted(muted))
}
