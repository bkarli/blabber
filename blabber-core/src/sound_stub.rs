use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::Result;

/// One entry in the device list returned to the UI.
#[derive(Debug, Clone, serde::Serialize)]
pub struct AudioDeviceInfo {
    pub name: String,
    pub is_default: bool,
}

/// A single contributor to the output mix.
pub trait MixSource: Send {
    fn mix_into(&mut self, out: &mut [f32]);
    fn is_finished(&self) -> bool {
        false
    }
}

pub(crate) type CaptureListener = Box<dyn FnMut(&[f32]) + Send + 'static>;

/// No mix exists without the `audio` feature, so there is nothing to hold
/// onto or remove on drop.
pub struct VoiceHandle;

/// Receives the name of every sound effect core cues (e.g. "call-join"), so a
/// native app can play it with its own audio stack.
pub type SoundEffectHook = Arc<dyn Fn(&str) + Send + Sync>;

/// Audio-free stand-in: never opens a device, always succeeds as a no-op.
/// It still keeps the call's mute flag, so `CallState` reports it truthfully,
/// and forwards sound effects to an optional hook (the iOS app plays them).
pub struct SoundHandler {
    muted: AtomicBool,
    effect_hook: Mutex<Option<SoundEffectHook>>,
}

impl SoundHandler {
    pub fn new() -> Self {
        Self { muted: AtomicBool::new(false), effect_hook: Mutex::new(None) }
    }

    /// Sets (or clears) the hook that receives cued sound effect names.
    pub fn set_effect_hook(&self, hook: Option<SoundEffectHook>) {
        *self.effect_hook.lock().unwrap() = hook;
    }

    pub fn list_input_devices(&self) -> Result<Vec<AudioDeviceInfo>> {
        Ok(Vec::new())
    }

    pub fn list_output_devices(&self) -> Result<Vec<AudioDeviceInfo>> {
        Ok(Vec::new())
    }

    pub fn input_device(&self) -> Option<String> {
        None
    }

    pub fn output_device(&self) -> Option<String> {
        None
    }

    pub fn set_input_device(&self, _name: Option<String>) -> Result<()> {
        Ok(())
    }

    pub fn set_output_device(&self, _name: Option<String>) -> Result<()> {
        Ok(())
    }

    pub fn set_muted(&self, muted: bool) {
        self.muted.store(muted, Ordering::Relaxed);
    }

    pub fn is_muted(&self) -> bool {
        self.muted.load(Ordering::Relaxed)
    }

    pub(crate) fn start_capture(&self, _listener: CaptureListener) -> Result<u64> {
        Ok(0)
    }

    pub(crate) fn stop_capture(&self, _id: u64) {}

    pub fn register_call_voice(&self, _source: impl MixSource + 'static) -> Result<VoiceHandle> {
        Ok(VoiceHandle)
    }

    pub fn play_sound_effect(&self, name: &str, _load_bytes: impl FnOnce() -> Result<Vec<u8>>) -> Result<()> {
        let hook = self.effect_hook.lock().unwrap().clone();
        if let Some(hook) = hook {
            hook(name);
        }
        Ok(())
    }
}

impl Default for SoundHandler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "unit_tests/sound_stub.rs"]
mod tests;
