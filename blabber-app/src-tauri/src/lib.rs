use blabber_core::node::Node;
use std::sync::Mutex;
use tokio::sync::Mutex as TokioMutex;

mod login;
mod space;
mod room;
mod call_room;
mod audio;
mod event_bridge;
mod result_ext;

use login::{create_identity, list_identities, login, logout, delete_identity};
use room::{create_room, create_archive_room, lock_archive, request_unlock, unlock_requests, share_unlock, remove_archive_room, archive_rooms, send_message, list_messages, send_image, my_endpoint_id, send_file, get_media, save_media, set_active_room};
use space::{create_server, snapshot, get_invite, get_relay_invite, join_space, leave_space, join_requests, admit, make_admin, remove_device, remove_member, approve_relay, remove_relay, remove_broken_space, rejoin_broken_space};
use call_room::{create_call_room, join_call_room, leave_call_room, set_muted};
use audio::{list_audio_devices, set_input_device, set_output_device, play_sound_effect, sound_effects, set_sound_effect_enabled};

#[derive(Default)]
pub struct AppState {
    pub node: TokioMutex<Option<Node>>,
    /// task forwarding the current node's AppEvents to the webview
    pub event_bridge: Mutex<Option<tauri::async_runtime::JoinHandle<()>>>,
}

pub(crate) fn require_node(slot: &Option<Node>) -> Result<&Node, String> {
    slot.as_ref().ok_or_else(|| "Node not started yet... please log in first".to_string())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(tauri_plugin_dialog::init())
        .manage(AppState::default())
        .invoke_handler(tauri::generate_handler![
            create_identity,
            login,
            list_identities,
            logout,
            delete_identity,
            create_server,
            snapshot,
            join_space,
            leave_space,
            join_requests,
            admit,
            make_admin,
            remove_device,
            remove_member,
            approve_relay,
            remove_relay,
            remove_broken_space,
            rejoin_broken_space,
            get_invite,
            get_relay_invite,
            create_room,
            create_archive_room,
            lock_archive,
            request_unlock,
            unlock_requests,
            share_unlock,
            remove_archive_room,
            archive_rooms,
            send_message,
            send_image,
            send_file,
            get_media,
            save_media,
            list_messages,
            set_active_room,
            my_endpoint_id,
            create_call_room,
            join_call_room,
            leave_call_room,
            set_muted,
            list_audio_devices,
            set_input_device,
            set_output_device,
            play_sound_effect,
            sound_effects,
            set_sound_effect_enabled,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
