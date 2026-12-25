use super::*;

fn handler() -> Arc<SoundHandler> {
    Arc::new(SoundHandler::new())
}

fn enabled(effects: &SoundEffects, effect: SoundEffect) -> bool {
    effects.list().iter().any(|s| s.effect == effect && s.enabled)
}

#[test]
fn settings_survive_a_reload() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("spaces").join("sound_effects.bin");
    let effects = SoundEffects::load(handler(), path.clone());
    assert!(effects.list().iter().all(|s| s.enabled));

    effects.set(SoundEffect::Click, false)?;
    effects.set(SoundEffect::Mute, false)?;
    effects.set(SoundEffect::Mute, true)?;

    let reloaded = SoundEffects::load(handler(), path);
    assert!(!enabled(&reloaded, SoundEffect::Click));
    assert!(enabled(&reloaded, SoundEffect::Mute));
    Ok(())
}

#[test]
fn unknown_names_and_corrupt_files_mean_all_on() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let unknown = dir.path().join("unknown.bin");
    std::fs::write(&unknown, postcard::to_allocvec(&vec!["gone", "test", "click"])?)?;
    let effects = SoundEffects::load(handler(), unknown);
    let off: Vec<_> = effects.list().into_iter().filter(|s| !s.enabled).map(|s| s.effect).collect();
    assert_eq!(off, vec![SoundEffect::Click]);

    let corrupt = dir.path().join("corrupt.bin");
    std::fs::write(&corrupt, [0xff, 0xff, 0xff])?;
    assert!(SoundEffects::load(handler(), corrupt).list().iter().all(|s| s.enabled));
    Ok(())
}

#[test]
fn test_sound_cannot_be_switched_off_and_list_keeps_order() {
    let effects = SoundEffects::new(handler());
    assert!(effects.set(SoundEffect::Test, false).is_err());
    let order: Vec<_> = effects.list().into_iter().map(|s| s.effect).collect();
    assert_eq!(order, SoundEffect::TOGGLEABLE.to_vec());
}

#[test]
fn every_effect_is_named_after_its_sound_file() {
    let all = [
        (SoundEffect::MessageSend, "message-send"),
        (SoundEffect::MessageReceive, "message-receive"),
        (SoundEffect::CallJoin, "call-join"),
        (SoundEffect::CallLeave, "call-leave"),
        (SoundEffect::Mute, "mute"),
        (SoundEffect::Unmute, "unmute"),
        (SoundEffect::Click, "click"),
        (SoundEffect::Test, "test"),
    ];
    for (effect, name) in all {
        assert_eq!(effect.name(), name);
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets/sounds").join(format!("{name}.mp3"));
        let file = std::fs::read(&path).unwrap();
        if cfg!(feature = "audio") {
            assert_eq!(effect.bytes(), &file[..], "{name}");
        } else {
            assert!(effect.bytes().is_empty());
        }
    }
}

#[test]
fn only_toggleable_effects_are_found_by_name() {
    for effect in SoundEffect::TOGGLEABLE {
        assert_eq!(SoundEffect::toggleable_from_name(effect.name()), Some(effect));
    }
    assert_eq!(SoundEffect::toggleable_from_name("test"), None);
    assert_eq!(SoundEffect::toggleable_from_name("Click"), None);
    assert!(!SoundEffect::TOGGLEABLE.contains(&SoundEffect::Test));
}

#[test]
fn the_file_lists_the_disabled_names_in_display_order() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("a").join("b").join("sound_effects.bin");
    let effects = SoundEffects::load(handler(), path.clone());
    effects.set(SoundEffect::Click, false)?;
    let after = effects.set(SoundEffect::MessageSend, false)?;
    assert_eq!(after, effects.list());
    assert_eq!(after.iter().filter(|s| !s.enabled).map(|s| s.effect).collect::<Vec<_>>(), [SoundEffect::MessageSend, SoundEffect::Click]);
    let stored: Vec<String> = postcard::from_bytes(&std::fs::read(&path)?)?;
    assert_eq!(stored, ["message-send", "click"]);
    effects.set(SoundEffect::MessageSend, true)?;
    effects.set(SoundEffect::Click, true)?;
    assert!(postcard::from_bytes::<Vec<String>>(&std::fs::read(&path)?)?.is_empty());
    Ok(())
}

#[test]
fn without_a_file_switches_live_in_memory_only() -> Result<()> {
    let effects = SoundEffects::new(handler());
    effects.set(SoundEffect::Unmute, false)?;
    assert!(!enabled(&effects, SoundEffect::Unmute));
    assert!(enabled(&effects, SoundEffect::Mute));
    Ok(())
}

#[test]
fn a_switch_that_cannot_be_saved_changes_nothing() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let blocker = dir.path().join("blocker");
    std::fs::write(&blocker, b"")?;
    let effects = SoundEffects::load(handler(), blocker.join("sound_effects.bin"));
    assert!(effects.set(SoundEffect::Click, false).is_err());
    assert!(enabled(&effects, SoundEffect::Click));
    Ok(())
}

#[test]
fn an_unreadable_settings_path_means_all_on() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let effects = SoundEffects::load(handler(), dir.path().to_path_buf());
    assert!(effects.list().iter().all(|s| s.enabled));
    Ok(())
}

#[cfg(not(feature = "audio"))]
#[test]
fn only_enabled_effects_reach_the_sound_engine() -> Result<()> {
    let sound = handler();
    let heard = Arc::new(Mutex::new(Vec::new()));
    let sink = heard.clone();
    sound.set_effect_hook(Some(Arc::new(move |name: &str| sink.lock().unwrap().push(name.to_string()))));
    let effects = SoundEffects::new(sound);
    effects.set(SoundEffect::Mute, false)?;
    effects.play(SoundEffect::Mute)?;
    effects.cue(SoundEffect::Mute);
    effects.play(SoundEffect::Unmute)?;
    effects.cue(SoundEffect::CallJoin);
    effects.play(SoundEffect::Test)?;
    assert_eq!(*heard.lock().unwrap(), ["unmute", "call-join", "test"]);
    Ok(())
}
