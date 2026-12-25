use super::*;

fn recording() -> (SoundHandler, Arc<Mutex<Vec<String>>>) {
    let handler = SoundHandler::new();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let sink = heard.clone();
    handler.set_effect_hook(Some(Arc::new(move |name: &str| sink.lock().unwrap().push(name.to_string()))));
    (handler, heard)
}

#[test]
fn the_mute_flag_is_kept() {
    let handler = SoundHandler::default();
    assert!(!handler.is_muted());
    handler.set_muted(true);
    assert!(handler.is_muted());
    handler.set_muted(false);
    assert!(!handler.is_muted());
}

#[test]
fn cued_effects_reach_the_hook_without_loading_any_bytes() {
    let (handler, heard) = recording();
    handler.play_sound_effect("call-join", || panic!("the stub never loads sound bytes")).unwrap();
    handler.play_sound_effect("mute", || panic!("the stub never loads sound bytes")).unwrap();
    assert_eq!(*heard.lock().unwrap(), ["call-join", "mute"]);
}

#[test]
fn without_a_hook_effects_are_a_silent_success() {
    let (handler, heard) = recording();
    handler.set_effect_hook(None);
    handler.play_sound_effect("click", || Ok(Vec::new())).unwrap();
    assert!(heard.lock().unwrap().is_empty());
    assert!(SoundHandler::new().play_sound_effect("click", || Ok(Vec::new())).is_ok());
}

#[test]
fn a_new_hook_replaces_the_old_one() {
    let (handler, first) = recording();
    let second = Arc::new(Mutex::new(Vec::new()));
    let sink = second.clone();
    handler.set_effect_hook(Some(Arc::new(move |name: &str| sink.lock().unwrap().push(name.to_string()))));
    handler.play_sound_effect("test", || Ok(Vec::new())).unwrap();
    assert!(first.lock().unwrap().is_empty());
    assert_eq!(*second.lock().unwrap(), ["test"]);
}

#[test]
fn devices_capture_and_voice_are_no_ops() {
    let handler = SoundHandler::new();
    assert!(handler.list_input_devices().unwrap().is_empty());
    assert!(handler.list_output_devices().unwrap().is_empty());
    handler.set_input_device(Some("mic".into())).unwrap();
    handler.set_output_device(Some("speaker".into())).unwrap();
    assert_eq!(handler.input_device(), None);
    assert_eq!(handler.output_device(), None);
    let id = handler.start_capture(Box::new(|_| panic!("the stub never captures"))).unwrap();
    handler.stop_capture(id);
    struct Silent;
    impl MixSource for Silent {
        fn mix_into(&mut self, _: &mut [f32]) {
            panic!("the stub never mixes")
        }
    }
    assert!(!Silent.is_finished());
    handler.register_call_voice(Silent).unwrap();
}
