use super::*;
use std::sync::mpsc;
use std::time::Duration;

const MISSING: &str = "blabber-test-no-such-device";

fn fake_engine() -> (InputEngine, mpsc::Receiver<String>) {
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (seen_tx, seen) = mpsc::channel();
    let join = std::thread::spawn(move || {
        while let Ok(command) = cmd_rx.recv() {
            let label = match command {
                InputCommand::SetDevice(name) => format!("device {name:?}"),
                InputCommand::SetListener(listener) => format!("listener {}", listener.is_some()),
                InputCommand::Shutdown => "shutdown".to_string(),
            };
            let stop = label == "shutdown";
            let _ = seen_tx.send(label);
            if stop {
                break;
            }
        }
    });
    (InputEngine { cmd_tx, join: Some(join) }, seen)
}

fn next(seen: &mpsc::Receiver<String>) -> String {
    seen.recv_timeout(Duration::from_secs(5)).expect("the engine got no command")
}

fn listener() -> CaptureListener {
    Box::new(|_: &[f32]| {})
}

#[test]
fn mute_and_noise_suppression_are_plain_switches() {
    let input = Input::new();
    assert!(!input.is_muted());
    assert!(input.noise_suppression());
    input.set_muted(true);
    input.set_noise_suppression(false);
    assert!(input.is_muted());
    assert!(!input.noise_suppression());
    input.set_muted(false);
    assert!(!input.is_muted());
}

#[test]
fn a_device_chosen_before_any_capture_is_only_remembered() {
    let input = Input::new();
    assert_eq!(input.device(), None);
    input.set_device(Some("mic".into())).unwrap();
    assert_eq!(input.device(), Some("mic".into()));
    assert!(input.state.lock().unwrap().engine.is_none());
}

#[test]
fn a_running_capture_gets_device_and_listener_and_only_its_owner_stops_it() {
    let input = Input::new();
    let (engine, seen) = fake_engine();
    input.state.lock().unwrap().engine = Some(engine);

    input.set_device(Some("mic".into())).unwrap();
    assert_eq!(next(&seen), "device Some(\"mic\")");
    let first = input.start_capture(listener()).unwrap();
    assert_eq!(next(&seen), "listener true");
    let second = input.start_capture(listener()).unwrap();
    assert_eq!(next(&seen), "listener true");
    assert_ne!(first, second);

    input.stop_capture(first);
    assert!(input.state.lock().unwrap().engine.is_some(), "a capture that lost the mic stopped the newer one");
    assert!(seen.try_recv().is_err());
    input.stop_capture(second);
    assert!(input.state.lock().unwrap().engine.is_none());
    assert_eq!(seen.try_recv().as_deref(), Ok("shutdown"), "dropping the engine must shut its thread down");
}

#[test]
fn an_engine_whose_thread_is_gone_reports_it_and_the_device_is_still_remembered() {
    let (cmd_tx, cmd_rx) = mpsc::channel();
    drop(cmd_rx);
    let engine = InputEngine { cmd_tx, join: None };
    assert!(engine.set_device(None).is_err());
    assert!(engine.set_listener(None).is_err());

    let input = Input::new();
    input.state.lock().unwrap().engine = Some(engine);
    assert!(input.set_device(Some("mic".into())).is_err());
    assert_eq!(input.device(), Some("mic".into()));
    assert!(input.start_capture(listener()).is_err());
    assert_eq!(input.state.lock().unwrap().owner, None);
}

#[test]
fn a_capture_on_a_missing_device_fails_and_leaves_no_engine() {
    let input = Input::new();
    input.set_device(Some(MISSING.into())).unwrap();
    assert!(input.start_capture(listener()).is_err());
    let state = input.state.lock().unwrap();
    assert!(state.engine.is_none());
    assert_eq!(state.owner, None);
    assert_eq!(state.next_id, 0);
}

#[test]
fn the_input_thread_reports_a_missing_device_and_still_obeys_its_commands() {
    let (cmd_tx, cmd_rx) = mpsc::channel();
    let (ready_tx, ready_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    std::thread::spawn(move || {
        input_thread_main(Arc::default(), Arc::default(), Some(MISSING.into()), cmd_rx, ready_tx);
        let _ = done_tx.send(());
    });
    assert!(ready_rx.recv_timeout(Duration::from_secs(30)).unwrap().is_err());
    cmd_tx.send(InputCommand::SetDevice(Some(MISSING.into()))).unwrap();
    cmd_tx.send(InputCommand::SetListener(Some(listener()))).unwrap();
    assert!(done_rx.recv_timeout(Duration::from_millis(200)).is_err(), "the thread stopped before it was told to");
    cmd_tx.send(InputCommand::Shutdown).unwrap();
    assert!(done_rx.recv_timeout(Duration::from_secs(30)).is_ok(), "the thread ignored its shutdown");
    drop(cmd_tx);
}
