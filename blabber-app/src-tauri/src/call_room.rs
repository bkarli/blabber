use tauri::State;
use blabber_core::call_rooms::CallState;
use blabber_core::space::RoomInfo;
use uuid::Uuid;
use crate::{require_node, AppState};
use crate::result_ext::ResultExt;

/// Creates a new call room in a space and publishes it for other members to discover.
#[tauri::command]
pub async fn create_call_room(
    state: State<'_, AppState>,
    space_id: Uuid,
    name: String,
) -> Result<RoomInfo, String> {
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
    Ok(RoomInfo::from(&room))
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
pub async fn set_muted(state: State<'_, AppState>, muted: bool) -> Result<Option<CallState>, String> {
    let node_guard = state.node.lock().await;
    Ok(require_node(&node_guard)?.set_muted(muted))
}
