use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use crate::sound::SoundHandler;
use crate::storage::atomic_write;

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum SoundEffect {
    MessageSend,
    MessageReceive,
    CallJoin,
    CallLeave,
    Mute,
    Unmute,
    Click,
    Test,
}

impl SoundEffect {
    pub const TOGGLEABLE: [SoundEffect; 7] = [
        SoundEffect::MessageSend,
        SoundEffect::MessageReceive,
        SoundEffect::CallJoin,
        SoundEffect::CallLeave,
        SoundEffect::Mute,
        SoundEffect::Unmute,
        SoundEffect::Click,
    ];

    pub fn name(self) -> &'static str {
        match self {
            SoundEffect::MessageSend => "message-send",
            SoundEffect::MessageReceive => "message-receive",
            SoundEffect::CallJoin => "call-join",
            SoundEffect::CallLeave => "call-leave",
            SoundEffect::Mute => "mute",
            SoundEffect::Unmute => "unmute",
            SoundEffect::Click => "click",
            SoundEffect::Test => "test",
        }
    }

    fn toggleable_from_name(name: &str) -> Option<Self> {
        Self::TOGGLEABLE.into_iter().find(|effect| effect.name() == name)
    }

    #[cfg(feature = "audio")]
    fn bytes(self) -> &'static [u8] {
        macro_rules! sound {
            ($file:literal) => {
                include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/sounds/", $file, ".mp3"))
            };
        }
        match self {
            SoundEffect::MessageSend => sound!("message-send"),
            SoundEffect::MessageReceive => sound!("message-receive"),
            SoundEffect::CallJoin => sound!("call-join"),
            SoundEffect::CallLeave => sound!("call-leave"),
            SoundEffect::Mute => sound!("mute"),
            SoundEffect::Unmute => sound!("unmute"),
            SoundEffect::Click => sound!("click"),
            SoundEffect::Test => sound!("test"),
        }
    }

    #[cfg(not(feature = "audio"))]
    fn bytes(self) -> &'static [u8] {
        &[]
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct SoundEffectSetting {
    pub effect: SoundEffect,
    pub enabled: bool,
}

pub struct SoundEffects {
    sound: Arc<SoundHandler>,
    path: Option<PathBuf>,
    disabled: Mutex<HashSet<SoundEffect>>,
}

impl SoundEffects {
    pub(crate) fn new(sound: Arc<SoundHandler>) -> Self {
        Self { sound, path: None, disabled: Mutex::default() }
    }

    pub(crate) fn load(sound: Arc<SoundHandler>, path: PathBuf) -> Self {
        let disabled = match std::fs::read(&path) {
            Ok(bytes) => match postcard::from_bytes::<Vec<String>>(&bytes) {
                Ok(names) => names.iter().filter_map(|name| SoundEffect::toggleable_from_name(name)).collect(),
                Err(e) => {
                    eprintln!("ignoring unreadable sound effect settings {}: {e}", path.display());
                    HashSet::new()
                }
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => HashSet::new(),
            Err(e) => {
                eprintln!("ignoring unreadable sound effect settings {}: {e}", path.display());
                HashSet::new()
            }
        };
        Self { sound, path: Some(path), disabled: Mutex::new(disabled) }
    }

    pub fn play(&self, effect: SoundEffect) -> Result<()> {
        if self.disabled.lock().unwrap().contains(&effect) {
            return Ok(());
        }
        self.sound.play_sound_effect(effect.name(), || Ok(effect.bytes().to_vec()))
    }

    pub(crate) fn cue(&self, effect: SoundEffect) {
        if let Err(e) = self.play(effect) {
            eprintln!("failed to play sound effect {}: {e:#}", effect.name());
        }
    }

    pub fn list(&self) -> Vec<SoundEffectSetting> {
        settings(&self.disabled.lock().unwrap())
    }

    pub fn set(&self, effect: SoundEffect, enabled: bool) -> Result<Vec<SoundEffectSetting>> {
        if !SoundEffect::TOGGLEABLE.contains(&effect) {
            bail!("sound effect {} can't be switched off", effect.name());
        }
        let mut disabled = self.disabled.lock().unwrap();
        let mut next = disabled.clone();
        if enabled {
            next.remove(&effect);
        } else {
            next.insert(effect);
        }
        if let Some(path) = &self.path {
            let names: Vec<&str> = SoundEffect::TOGGLEABLE
                .into_iter()
                .filter(|effect| next.contains(effect))
                .map(SoundEffect::name)
                .collect();
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent)?;
            }
            atomic_write(path, &postcard::to_allocvec(&names)?)?;
        }
        *disabled = next;
        Ok(settings(&disabled))
    }
}

fn settings(disabled: &HashSet<SoundEffect>) -> Vec<SoundEffectSetting> {
    SoundEffect::TOGGLEABLE
        .into_iter()
        .map(|effect| SoundEffectSetting { effect, enabled: !disabled.contains(&effect) })
        .collect()
}

#[cfg(test)]
mod tests {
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
}
