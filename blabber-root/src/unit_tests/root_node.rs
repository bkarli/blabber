use super::*;

use std::path::PathBuf;

use blabber_core::invite::RelayInvite;
use crate::space_manager::SpaceManager;
use uuid::Uuid;

fn config(dir: &Path, display_name: &str, password: &str) -> Config {
    let password_file = dir.join("password");
    std::fs::write(&password_file, password).unwrap();
    Config {
        display_name: display_name.to_string(),
        data_dir: dir.join("data"),
        password_file,
        invites: Vec::new(),
        max_spaces: None,
        push: None,
    }
}

fn identity_path(config: &Config) -> PathBuf {
    config.data_dir.join("identity.bin")
}

fn unreachable_ticket(space_id: Uuid) -> String {
    RelayInvite {
        space_id,
        space_name: "pinned".to_string(),
        info_ticket: "garbage".to_string(),
        member_ticket: "garbage".to_string(),
        push_key: None,
    }
    .serialize_invite()
    .unwrap()
}

#[test]
fn the_password_file_loses_only_trailing_line_breaks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("password");

    std::fs::write(&path, " pass word \r\n\n").unwrap();
    assert_eq!(read_password_file(&path).unwrap().as_str(), " pass word ");

    std::fs::write(&path, "a\r\nb\n").unwrap();
    assert_eq!(read_password_file(&path).unwrap().as_str(), "a\r\nb");

    std::fs::write(&path, "\tsecret").unwrap();
    assert_eq!(read_password_file(&path).unwrap().as_str(), "\tsecret");
}

#[test]
fn a_missing_password_file_is_an_error_naming_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(dir.path(), "unit-root", "pw\n");
    config.password_file = dir.path().join("nowhere");
    let error = format!("{:#}", RootNode::prepare(&config).err().expect("a missing password file must fail"));
    assert!(error.contains("reading password file") && error.contains("nowhere"), "{error}");
    assert!(!identity_path(&config).exists(), "no identity may be written without a password");
}

#[test]
fn the_identity_is_created_once_and_reloaded_under_the_same_key() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), "unit-root", "pw\n");
    let first = RootNode::prepare(&config).unwrap().local_storage_key();
    assert!(identity_path(&config).exists());
    let stored = std::fs::read(identity_path(&config)).unwrap();

    let second = RootNode::prepare(&config).unwrap().local_storage_key();
    assert_eq!(*first, *second, "a restart must load the stored identity, not make a new one");
    assert_eq!(std::fs::read(identity_path(&config)).unwrap(), stored, "loading must not rewrite identity.bin");
}

#[test]
fn a_wrong_password_is_refused_and_the_identity_kept() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), "unit-root", "right\n");
    RootNode::prepare(&config).unwrap();
    let stored = std::fs::read(identity_path(&config)).unwrap();

    std::fs::write(&config.password_file, "wrong\n").unwrap();
    let error = format!("{:#}", RootNode::prepare(&config).err().expect("a wrong password must fail"));
    assert!(error.contains("wrong password"), "{error}");
    assert_eq!(std::fs::read(identity_path(&config)).unwrap(), stored, "a wrong password must not replace the identity");
}

#[test]
fn a_display_name_over_255_bytes_writes_no_identity() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), &"x".repeat(256), "pw\n");
    let error = format!("{:#}", RootNode::prepare(&config).err().expect("a 256-byte name must fail"));
    assert!(error.contains("failed to persist newly created identity"), "{error}");
    assert!(!identity_path(&config).exists());

    let dir = tempfile::tempdir().unwrap();
    let config = self::config(dir.path(), &"x".repeat(255), "pw\n");
    RootNode::prepare(&config).expect("255 bytes is the limit");
    assert!(identity_path(&config).exists());
}

#[test]
fn a_data_dir_that_cannot_be_created_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(dir.path(), "unit-root", "pw\n");
    let file = dir.path().join("file");
    std::fs::write(&file, b"").unwrap();
    config.data_dir = file.join("data");
    let error = format!("{:#}", RootNode::prepare(&config).err().expect("data_dir under a file must fail"));
    assert!(error.contains("creating data_dir"), "{error}");
}

#[tokio::test]
async fn a_reload_keeps_the_slot_limit_of_the_start() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(dir.path(), "unit-root", "pw\n");
    let root = RootNode {
        manager: NodeSpaceManager::new(Node::new(Identity::new("unit-root")), SlotPolicy::new(Some(0))),
    };
    config.invites = vec![unreachable_ticket(Uuid::new_v4())];
    config.max_spaces = Some(5);
    root.reload(&config).await;
    assert_eq!(root.manager.policy().max_spaces(), Some(0), "max_spaces only changes on restart");
    let error = format!("{:#}", root.manager.attach(&config.invites[0]).await.err().expect("still no free slot"));
    assert!(error.contains("slot limit reached: 0 of 0"), "{error}");
}

fn config_error(result: Result<Node>) -> String {
    let error = result.err().expect("must be refused");
    assert!(error.chain().any(|cause| cause.is::<ConfigError>()), "a configuration error: {error:#}");
    format!("{error:#}")
}

#[test]
fn a_display_name_without_a_usable_character_is_a_config_error_and_writes_no_identity() {
    for name in ["...", "", " !? "] {
        let dir = tempfile::tempdir().unwrap();
        let config = config(dir.path(), name, "pw\n");
        let error = config_error(RootNode::prepare(&config));
        assert!(error.contains("no identity was created") && error.contains(&format!("{name:?}")), "{error}");
        assert!(!identity_path(&config).exists(), "{name:?}");
    }
}

#[test]
fn a_stored_identity_with_an_unusable_name_is_refused_with_a_hint_to_delete_it() {
    let dir = tempfile::tempdir().unwrap();
    let config = config(dir.path(), "fixed", "pw\n");
    std::fs::create_dir_all(&config.data_dir).unwrap();
    Identity::new("...").store("pw", identity_path(&config)).unwrap();
    let stored = std::fs::read(identity_path(&config)).unwrap();
    let error = config_error(RootNode::prepare(&config));
    assert!(error.contains(&format!("delete {}", identity_path(&config).display())), "{error}");
    assert_eq!(std::fs::read(identity_path(&config)).unwrap(), stored, "the operator deletes it, not the daemon");
}

#[test]
fn a_stored_name_that_differs_from_the_config_still_loads() {
    let dir = tempfile::tempdir().unwrap();
    let mut config = config(dir.path(), "first", "pw\n");
    let key = RootNode::prepare(&config).unwrap().local_storage_key();
    config.display_name = "second".to_string();
    assert_eq!(*RootNode::prepare(&config).unwrap().local_storage_key(), *key);
}

fn recorder() -> (std::sync::Arc<std::sync::Mutex<Vec<(Level, String)>>>, impl FnMut(Level, String) + Send + 'static) {
    let lines = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let sink = lines.clone();
    (lines, move |level, line| sink.lock().unwrap().push((level, line)))
}

fn activity(space_id: Uuid) -> AppEvent {
    AppEvent::RelayActivity { space_id, room_id: Uuid::new_v4(), author_id: "author".to_string() }
}

#[tokio::test]
async fn the_event_log_survives_a_lag_and_counts_relay_activity_instead_of_logging_it() {
    let (sender, events) = broadcast::channel(4);
    let space = Uuid::new_v4();
    for _ in 0..6 {
        sender.send(AppEvent::SpaceRemoved { space_id: Uuid::new_v4() }).unwrap();
    }
    for _ in 0..3 {
        sender.send(activity(space)).unwrap();
    }
    let last = Uuid::new_v4();
    sender.send(AppEvent::SpaceRemoved { space_id: last }).unwrap();
    drop(sender);
    let (lines, sink) = recorder();
    tokio::time::timeout(Duration::from_secs(5), event_log(events, sink)).await.expect("a closed channel ends the log");

    let lines = lines.lock().unwrap().clone();
    assert_eq!(lines[0], (Level::Warn, "the event log fell behind and skipped 6 event(s)".to_string()));
    assert!(lines.iter().any(|(level, line)| *level == Level::Info && line.contains(&last.to_string())), "the log goes on after a lag: {lines:?}");
    assert!(!lines.iter().any(|(_, line)| line.contains("RelayActivity")), "relay activity is not logged per event: {lines:?}");
    assert_eq!(lines.last().unwrap(), &(Level::Info, format!("relay activity in space {space}: 3 new entries")));
}

#[tokio::test(start_paused = true)]
async fn relay_activity_is_reported_once_a_minute_per_space() {
    let (sender, events) = broadcast::channel(16);
    let (lines, sink) = recorder();
    let log = tokio::spawn(event_log(events, sink));
    let space = Uuid::new_v4();
    sender.send(activity(space)).unwrap();
    tokio::time::sleep(RELAY_ACTIVITY_INTERVAL - Duration::from_secs(1)).await;
    assert!(lines.lock().unwrap().is_empty(), "nothing is reported before the minute is over");
    tokio::time::sleep(Duration::from_secs(2)).await;
    assert_eq!(lines.lock().unwrap().as_slice(), [(Level::Info, format!("relay activity in space {space}: 1 new entry"))]);
    tokio::time::sleep(RELAY_ACTIVITY_INTERVAL).await;
    assert_eq!(lines.lock().unwrap().len(), 1, "a quiet minute reports nothing");
    drop(sender);
    log.await.unwrap();
}
