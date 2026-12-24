use std::path::{Path, PathBuf};

use blabber_core::events::ArchiveStatus;
use blabber_core::room::MessageView;
use blabber_core::space::{RoomInfo, UnlockRequestView};
use tauri::State;
use tauri_plugin_dialog::{DialogExt, FileDialogBuilder};
use uuid::Uuid;
use base64::{engine::general_purpose::STANDARD as base64_engine, Engine as _};

use crate::{require_node, AppState};
use crate::result_ext::ResultExt;

#[tauri::command]
pub async fn create_room(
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

    let room = space.create_room(node, author, name).await.stringify_err()?;
    Ok(RoomInfo::from(&room))
}

#[tauri::command]
pub async fn create_archive_room(
    state: State<'_, AppState>,
    space_id: Uuid,
    name: String,
    k: u8,
    shareholders: Vec<String>,
) -> Result<Option<RoomInfo>, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Room name cannot be empty".to_string());
    }
    let shareholders = shareholders
        .into_iter()
        .map(|device| device.parse::<iroh_docs::AuthorId>().stringify_err())
        .collect::<Result<Vec<_>, _>>()?;

    let node_guard = state.node.lock().await;
    let node = require_node(&node_guard)?;
    let space = node.space(space_id).stringify_err()?;
    let author = space.writable_author().stringify_err()?;

    space.create_archive_room(node, author, name, k, shareholders).await.stringify_err()
}

#[tauri::command]
pub async fn lock_archive(state: State<'_, AppState>, space_id: Uuid, room_id: Uuid) -> Result<(), String> {
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.lock_archive(space_id, room_id).await.stringify_err()
}

#[tauri::command]
pub async fn request_unlock(
    state: State<'_, AppState>,
    space_id: Uuid,
    room_id: Uuid,
) -> Result<ArchiveStatus, String> {
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.request_unlock(space_id, room_id).await.stringify_err()
}

#[tauri::command]
pub async fn unlock_requests(state: State<'_, AppState>, space_id: Uuid) -> Result<Vec<UnlockRequestView>, String> {
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.unlock_requests(space_id).await.stringify_err()
}

#[tauri::command]
pub async fn share_unlock(
    state: State<'_, AppState>,
    space_id: Uuid,
    requests: Vec<Uuid>,
) -> Result<Vec<Uuid>, String> {
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.share_unlock(space_id, requests).await.stringify_err()
}

#[tauri::command]
pub async fn remove_archive_room(state: State<'_, AppState>, space_id: Uuid, room_id: Uuid) -> Result<(), String> {
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.remove_archive_room(space_id, room_id).await.stringify_err()
}

#[tauri::command]
pub async fn archive_rooms(state: State<'_, AppState>, space_id: Uuid) -> Result<Vec<RoomInfo>, String> {
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.archive_rooms(space_id).await.stringify_err()
}

#[tauri::command]
pub async fn send_message(
    state: State<'_, AppState>,
    space_id: Uuid,
    room_id: Uuid,
    content: String,
) -> Result<(), String> {
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.send_message(space_id, room_id, &content).await.stringify_err()
}

const IMAGE_EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "gif", "webp"];

fn file_dialog(window: &tauri::Window) -> FileDialogBuilder<tauri::Wry> {
    let builder = window.dialog().file();
    #[cfg(desktop)]
    let builder = builder.set_parent(window);
    builder
}

async fn pick_upload(builder: FileDialogBuilder<tauri::Wry>) -> Result<Option<PathBuf>, String> {
    let (tx, rx) = tokio::sync::oneshot::channel();
    builder.pick_file(move |path| {
        let _ = tx.send(path);
    });
    rx.await.stringify_err()?.map(|p| p.into_path().stringify_err()).transpose()
}

/// File name and mime type of a file picked.
fn file_meta(path: &Path, fallback_name: &str) -> (String, String) {
    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(fallback_name)
        .to_string();
    let mime = mime_guess::from_path(path).first_or_octet_stream().to_string();
    (filename, mime)
}

#[tauri::command]
pub async fn send_image(
    window: tauri::Window,
    state: State<'_, AppState>,
    space_id: Uuid,
    room_id: Uuid,
) -> Result<bool, String> {
    let dialog = file_dialog(&window).add_filter("Images", IMAGE_EXTENSIONS);
    let Some(path) = pick_upload(dialog).await? else { return Ok(false) };
    let data = tokio::fs::read(&path).await.stringify_err()?;
    let (filename, mime) = file_meta(&path, "image");

    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.send_image(space_id, room_id, filename, mime, data).await.stringify_err()?;
    Ok(true)
}

#[tauri::command]
pub async fn send_file(
    window: tauri::Window,
    state: State<'_, AppState>,
    space_id: Uuid,
    room_id: Uuid,
) -> Result<bool, String> {
    let Some(path) = pick_upload(file_dialog(&window)).await? else { return Ok(false) };
    let data = tokio::fs::read(&path).await.stringify_err()?;
    let (filename, mime) = file_meta(&path, "file");

    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.send_file(space_id, room_id, filename, mime, data).await.stringify_err()?;
    Ok(true)
}

/// Returns the media as base64, or `None` if it isn't in the store (not
/// yet synced, or this room has no key).
#[tauri::command]
pub async fn get_media(
    state: State<'_, AppState>,
    space_id: Uuid,
    room_id: Uuid,
    media_key: String,
) -> Result<Option<String>, String> {
    Ok(media_bytes(&state, space_id, room_id, &media_key).await?.map(|b| base64_engine.encode(b)))
}

#[tauri::command]
pub async fn save_media(
    window: tauri::Window,
    state: State<'_, AppState>,
    space_id: Uuid,
    room_id: Uuid,
    media_key: String,
    filename: String,
) -> Result<(), String> {
    let bytes = media_bytes(&state, space_id, room_id, &media_key)
        .await?
        .ok_or("File not synced yet")?;
    let name = Path::new(&filename).file_name().and_then(|n| n.to_str()).unwrap_or("file");

    let (tx, rx) = tokio::sync::oneshot::channel();
    file_dialog(&window).set_file_name(name).save_file(move |path| {
        let _ = tx.send(path);
    });
    let Some(path) = rx.await.stringify_err()? else { return Ok(()) };
    tokio::fs::write(path.into_path().stringify_err()?, bytes).await.stringify_err()
}

async fn media_bytes(
    state: &AppState,
    space_id: Uuid,
    room_id: Uuid,
    media_key: &str,
) -> Result<Option<Vec<u8>>, String> {
    let node_guard = state.node.lock().await;
    let node = require_node(&node_guard)?;
    let room = node.space(space_id).stringify_err()?.room(room_id).await.stringify_err()?;
    room.get_media(media_key).await.stringify_err()
}

#[tauri::command]
pub async fn list_messages(
    state: State<'_, AppState>,
    space_id: Uuid,
    room_id: Uuid,
) -> Result<Vec<MessageView>, String> {
    let node_guard = state.node.lock().await;
    let node = require_node(&node_guard)?;
    let room = node.space(space_id).stringify_err()?.room(room_id).await.stringify_err()?;

    room.list_messages().await.stringify_err()
}

#[tauri::command]
pub async fn my_endpoint_id(state: State<'_, AppState>) -> Result<String, String> {
    let node_guard = state.node.lock().await;
    let endpoint = require_node(&node_guard)?
        .endpoint
        .as_ref()
        .ok_or("Endpoint not created yet")?;

    Ok(endpoint.id().to_string())
}

#[tauri::command]
pub async fn set_active_room(
    state: State<'_, AppState>,
    space_id: Option<Uuid>,
    room_id: Option<Uuid>,
) -> Result<(), String> {
    let node_guard = state.node.lock().await;
    require_node(&node_guard)?.set_active_room(space_id.zip(room_id)).await;
    Ok(())
}
