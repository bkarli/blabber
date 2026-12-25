use super::*;

const RATE: u32 = 48_000;

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

fn sine(len: usize, amplitude: f32) -> Vec<f32> {
    (0..len).map(|i| amplitude * (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / RATE as f32).sin()).collect()
}

fn block(leveler: &mut RmsLeveler, amplitude: f32) -> Vec<f32> {
    leveler.process(&sine(480, amplitude), RATE)
}

#[test]
fn downmixing_averages_each_frame_and_mono_passes_through() {
    assert_eq!(downmix_to_mono(&[0.2, 0.4, -1.0, 1.0], 2), [0.3f32, 0.0]);
    assert_eq!(downmix_to_mono(&[0.3, 0.3, 0.6], 3), [0.4f32]);
    assert_eq!(downmix_to_mono(&[0.1, 0.2], 1), [0.1f32, 0.2]);
    assert_eq!(downmix_to_mono(&[0.1, 0.2], 0), [0.1f32, 0.2]);
}

#[test]
fn upmixing_copies_each_sample_to_every_channel() {
    assert_eq!(upmix_from_mono(&[0.1, -0.2], 2), [0.1f32, 0.1, -0.2, -0.2]);
    assert_eq!(upmix_from_mono(&[0.5], 3), [0.5f32, 0.5, 0.5]);
    assert_eq!(upmix_from_mono(&[0.1, 0.2], 1), [0.1f32, 0.2]);
}

#[test]
fn the_limiter_is_linear_up_to_the_knee_then_stays_below_one() {
    for x in [0.0, 0.3, -0.5, LIMITER_KNEE, -LIMITER_KNEE] {
        assert_eq!(soft_limit(x), x);
    }
    let mut previous = LIMITER_KNEE;
    for x in [0.85, 0.9, 1.0, 1.2, 1.5] {
        let y = soft_limit(x);
        assert!(y > previous && y < 1.0, "{x} -> {y}");
        assert_eq!(soft_limit(-x), -y);
        previous = y;
    }
    for x in [3.0, 100.0] {
        let y = soft_limit(x);
        assert!(y >= previous && y <= 1.0, "{x} -> {y}");
        assert_eq!(soft_limit(-x), -y);
    }
    assert!((soft_limit(0.81) - 0.81).abs() < 1e-3);
}

#[test]
fn silence_and_noise_below_the_gate_stay_silent() {
    let mut leveler = RmsLeveler::new();
    assert!(leveler.process(&[], RATE).is_empty());
    for _ in 0..20 {
        let out = block(&mut leveler, 0.003);
        assert_eq!(out.len(), 480);
        assert!(rms(&out) < 1e-6);
    }
}

#[test]
fn speech_opens_the_gate_and_is_levelled_towards_the_target() {
    let mut leveler = RmsLeveler::new();
    let first = block(&mut leveler, 0.05);
    assert!(rms(&first) > 0.0);
    let mut last = Vec::new();
    for _ in 0..400 {
        last = block(&mut leveler, 0.05);
    }
    let level = rms(&last);
    assert!((level - LEVELER_TARGET_RMS).abs() < 0.02, "settled at {level}");
}

#[test]
fn quiet_speech_gets_at_most_the_maximum_gain() {
    let mut leveler = RmsLeveler::new();
    let mut last = Vec::new();
    for _ in 0..400 {
        last = block(&mut leveler, 0.006);
    }
    let input = rms(&sine(480, 0.006));
    assert!((rms(&last) / input - LEVELER_MAX_GAIN).abs() < 0.2, "gain {}", rms(&last) / input);
}

#[test]
fn loud_input_brings_the_gain_down_fast_and_it_recovers_slowly() {
    let mut leveler = RmsLeveler::new();
    for _ in 0..400 {
        block(&mut leveler, 0.02);
    }
    let boosted = leveler.agc_gain;
    assert!(boosted > 6.0, "boosted to {boosted}");
    for _ in 0..10 {
        block(&mut leveler, 0.6);
    }
    let attacked = leveler.agc_gain;
    assert!(attacked < 0.5, "after 100 ms of loud input the gain is {attacked}");
    for _ in 0..10 {
        block(&mut leveler, 0.02);
    }
    assert!(leveler.agc_gain < boosted / 2.0, "after 100 ms of quiet input the gain is {}", leveler.agc_gain);
    assert!(leveler.agc_gain > attacked);
}

#[test]
fn the_gate_holds_through_short_pauses_and_closes_after_them() {
    let mut leveler = RmsLeveler::new();
    for _ in 0..50 {
        block(&mut leveler, 0.1);
    }
    let gain = leveler.agc_gain;
    let mut pause = Vec::new();
    for _ in 0..10 {
        pause = block(&mut leveler, 0.003);
    }
    let expected = rms(&sine(480, 0.003)) * gain;
    assert!(rms(&pause) > expected * 0.9, "pause level after 100 ms {} of {expected}", rms(&pause));
    for _ in 0..10 {
        block(&mut leveler, 0.003);
    }
    let mut closed = Vec::new();
    for _ in 0..20 {
        closed = block(&mut leveler, 0.003);
    }
    assert!(rms(&closed) < expected * 0.05, "closed level {} of {expected}", rms(&closed));
}

#[test]
fn equal_rates_pass_through_unchanged() {
    let mut resampler = LinearResampler::new(48_000, 48_000);
    let input = sine(100, 0.5);
    assert_eq!(resampler.process(&input), input);
    assert!(resampler.process(&[]).is_empty());
}

#[test]
fn downsampling_keeps_every_other_sample_of_a_ramp() {
    let mut resampler = LinearResampler::new(48_000, 24_000);
    let ramp: Vec<f32> = (0..8).map(|i| i as f32).collect();
    assert_eq!(resampler.process(&ramp), [0.0f32, 2.0, 4.0, 6.0]);
    let next: Vec<f32> = (8..12).map(|i| i as f32).collect();
    assert_eq!(resampler.process(&next), [8.0f32, 10.0]);
}

#[test]
fn upsampling_interpolates_between_samples_across_chunks() {
    let mut resampler = LinearResampler::new(24_000, 48_000);
    assert_eq!(resampler.process(&[0.0, 2.0]), [0.0f32, 1.0]);
    assert_eq!(resampler.process(&[4.0, 6.0]), [2.0f32, 3.0, 4.0, 5.0]);
}

#[test]
fn chunked_and_whole_streams_resample_the_same() {
    let input = sine(1000, 0.7);
    let whole = LinearResampler::new(44_100, 48_000).process(&input);
    let mut chunked_resampler = LinearResampler::new(44_100, 48_000);
    let chunked: Vec<f32> = input.chunks(37).flat_map(|chunk| chunked_resampler.process(chunk)).collect();
    assert_eq!(whole.len(), chunked.len());
    for (a, b) in whole.iter().zip(&chunked) {
        assert!((a - b).abs() < 1e-5);
    }
    assert!((whole.len() as f64 - 1000.0 * 48_000.0 / 44_100.0).abs() <= 1.0);
}

#[test]
fn the_gate_starts_closing_when_the_hold_ends_and_fades_over_tens_of_milliseconds() {
    let mut leveler = RmsLeveler::new();
    for _ in 0..50 {
        block(&mut leveler, 0.1);
    }
    let expected = rms(&sine(480, 0.003)) * leveler.agc_gain;
    let pauses: Vec<f32> = (0..40).map(|_| rms(&block(&mut leveler, 0.003))).collect();
    assert!(pauses[18] > expected * 0.99, "last held block {} of {expected}", pauses[18]);
    assert!(pauses[19] < expected * 0.95, "the block that ends the hold {} of {expected}", pauses[19]);
    assert!(pauses[19] > expected * 0.5, "one block after the hold {} of {expected}", pauses[19]);
    assert!(pauses[21] > expected * 0.4, "30 ms after the hold {} of {expected}", pauses[21]);
    assert!(pauses[39] < expected * 0.05, "200 ms after the hold {} of {expected}", pauses[39]);
}

#[test]
fn the_gain_ramps_across_each_block_without_a_step() {
    let mut leveler = RmsLeveler::new();
    let input = vec![0.02f32; 480];
    for _ in 0..30 {
        leveler.process(&input, RATE);
    }
    for _ in 0..10 {
        let before = leveler.agc_gain;
        let out = leveler.process(&input, RATE);
        let after = leveler.agc_gain;
        assert!(after > before);
        let first = soft_limit(0.02 * (before + (after - before) / 480.0));
        let last = soft_limit(0.02 * after);
        assert!((out[0] - first).abs() < 1e-6, "first {} expected {first}", out[0]);
        assert!((out[479] - last).abs() < 1e-6, "last {} expected {last}", out[479]);
    }
}
