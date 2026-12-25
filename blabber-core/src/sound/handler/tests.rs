use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

const MISSING: &str = "blabber-test-no-such-device";
const JOIN: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/assets/sounds/call-join.mp3"));

fn silent() -> SoundHandler {
    let handler = SoundHandler::new();
    assert!(handler.set_output_device(Some(MISSING.into())).is_err());
    handler
}

#[test]
fn a_sound_effect_fades_in_and_out_adds_onto_the_mix_and_then_finishes() {
    let mut voice = SfxVoice { samples: Arc::new(vec![1.0; 1000]), cursor: 0 };
    let mut out = vec![0.5; 600];
    voice.mix_into(&mut out);
    assert_eq!(out[0], 0.5 + 1.0 / SFX_FADE_SAMPLES as f32);
    assert!(out[..SFX_FADE_SAMPLES].windows(2).all(|w| w[1] > w[0]));
    assert_eq!(out[SFX_FADE_SAMPLES - 1], 1.5);
    assert_eq!(out[599], 1.5);
    assert!(!voice.is_finished());

    let mut out = vec![0.5; 600];
    voice.mix_into(&mut out);
    assert_eq!(out[399], 0.5 + 1.0 / SFX_FADE_SAMPLES as f32);
    assert!(out[400..].iter().all(|&s| s == 0.5));
    assert!(voice.is_finished());
}

#[test]
fn a_very_short_sound_effect_still_plays_every_sample() {
    let mut voice = SfxVoice { samples: Arc::new(vec![1.0; 3]), cursor: 0 };
    let mut out = vec![0.0; 8];
    voice.mix_into(&mut out);
    assert_eq!(out, [1.0, 1.0, 1.0, 0.0, 0.0, 0.0, 0.0, 0.0]);
    assert!(voice.is_finished());
}

#[test]
fn an_embedded_effect_decodes_to_about_a_second_of_mono_audio_and_junk_does_not() {
    let decoded = decode_mp3_to_wire_rate(JOIN).unwrap();
    assert!((40_000..60_000).contains(&decoded.samples.len()), "{} samples", decoded.samples.len());
    assert!(decoded.samples.iter().all(|s| s.is_finite() && s.abs() <= 1.0));
    assert!(decoded.samples.iter().any(|s| s.abs() > 0.01));
    assert!(decode_mp3_to_wire_rate(&[0x42; 512]).is_err());
    assert!(decode_mp3_to_wire_rate(&[]).is_err());
}

#[test]
fn a_sound_effect_is_decoded_once_per_name_even_when_playback_fails() {
    let handler = silent();
    let loads = AtomicUsize::new(0);
    let load = || {
        loads.fetch_add(1, Ordering::Relaxed);
        Ok(JOIN.to_vec())
    };
    assert!(handler.play_sound_effect("join", load).is_err());
    assert!(handler.play_sound_effect("join", load).is_err());
    assert_eq!(loads.load(Ordering::Relaxed), 1);
    assert!(handler.play_sound_effect("other", load).is_err());
    assert_eq!(loads.load(Ordering::Relaxed), 2);
}

#[test]
fn a_failed_load_or_decode_is_not_cached() {
    let handler = silent();
    let loads = AtomicUsize::new(0);
    assert!(handler.play_sound_effect("bad", || Err(anyhow!("gone"))).is_err());
    for _ in 0..2 {
        assert!(handler.play_sound_effect("bad", || {
            loads.fetch_add(1, Ordering::Relaxed);
            Ok(vec![0x42; 512])
        }).is_err());
    }
    assert_eq!(loads.load(Ordering::Relaxed), 2);
}

#[test]
fn the_facade_forwards_mute_and_remembers_devices_even_when_a_switch_fails() {
    let handler = silent();
    assert_eq!(handler.output_device(), Some(MISSING.into()));
    assert!(!handler.is_muted());
    handler.set_muted(true);
    assert!(handler.is_muted());
    handler.set_muted(false);
    assert!(!handler.is_muted());
    handler.set_input_device(Some("mic".into())).unwrap();
    assert_eq!(handler.input_device(), Some("mic".into()));

    struct Silence;
    impl MixSource for Silence {
        fn mix_into(&mut self, _: &mut [f32]) {}
    }
    assert!(handler.register_call_voice(Silence).is_err());
}
