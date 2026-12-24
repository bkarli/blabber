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
