//! Mic noise suppression with RNNoise (the `nnnoiseless` crate).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use nnnoiseless::DenoiseState;

/// Samples per model frame: 10 ms at the wire rate, half an Opus frame.
const FRAME: usize = DenoiseState::FRAME_SIZE;
/// RNNoise works on floats in i16 range, not on [-1, 1].
const MODEL_SCALE: f32 = 32768.0;

/// Removes background noise from mono wire-rate audio. Takes chunks of any
/// size, returns fixed 10 ms frames and delays the signal by one frame.
///
/// While switched off the delay stays the same and the model keeps running, so
/// it can be toggled mid-call without a jump or a click.
pub(super) struct Denoiser {
    model: Box<DenoiseState<'static>>,
    enabled: Arc<AtomicBool>,
    /// 1.0 = denoised, 0.0 = original; moves over one frame after a switch
    wet: f32,
    input: [f32; FRAME],
    filled: usize,
    /// the previous input frame, which lines up with the model's output
    delayed: [f32; FRAME],
    output: [f32; FRAME],
}

impl Denoiser {
    pub(super) fn new(enabled: Arc<AtomicBool>) -> Self {
        let wet = if enabled.load(Ordering::Relaxed) { 1.0 } else { 0.0 };
        Self {
            model: DenoiseState::new(),
            enabled,
            wet,
            input: [0.0; FRAME],
            filled: 0,
            delayed: [0.0; FRAME],
            output: [0.0; FRAME],
        }
    }

    /// Calls `sink` with every 10 ms frame that `samples` completes.
    pub(super) fn push(&mut self, samples: &[f32], mut sink: impl FnMut(&[f32])) {
        let mut rest = samples;
        while !rest.is_empty() {
            let n = rest.len().min(FRAME - self.filled);
            for (slot, &s) in self.input[self.filled..].iter_mut().zip(&rest[..n]) {
                *slot = s * MODEL_SCALE;
            }
            self.filled += n;
            rest = &rest[n..];
            if self.filled == FRAME {
                self.filled = 0;
                self.process_frame();
                sink(&self.output);
            }
        }
    }

    fn process_frame(&mut self) {
        self.model.process_frame(&mut self.output, &self.input);

        let start = self.wet;
        let target = if self.enabled.load(Ordering::Relaxed) { 1.0 } else { 0.0 };
        for (i, (out, &dry)) in self.output.iter_mut().zip(&self.delayed).enumerate() {
            let wet = start + (target - start) * (i + 1) as f32 / FRAME as f32;
            *out = (*out * wet + dry * (1.0 - wet)) / MODEL_SCALE;
        }
        self.wet = target;
        self.delayed = self.input;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn denoiser(enabled: bool) -> (Denoiser, Arc<AtomicBool>) {
        let flag = Arc::new(AtomicBool::new(enabled));
        (Denoiser::new(flag.clone()), flag)
    }

    fn run(denoiser: &mut Denoiser, samples: &[f32], chunk: usize) -> Vec<f32> {
        let mut out = Vec::new();
        for part in samples.chunks(chunk) {
            denoiser.push(part, |frame| {
                assert_eq!(frame.len(), FRAME);
                out.extend_from_slice(frame);
            });
        }
        out
    }

    fn rms(samples: &[f32]) -> f32 {
        (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
    }

    /// deterministic white noise
    fn noise(amplitude: f32, len: usize) -> Vec<f32> {
        let mut x: u32 = 0x9e37_79b9;
        (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                amplitude * (x as f32 / u32::MAX as f32 * 2.0 - 1.0)
            })
            .collect()
    }

    #[test]
    fn steady_noise_is_reduced() {
        let input = noise(0.05, 3 * 48_000);
        let out = run(&mut denoiser(true).0, &input, FRAME);
        // skip the first two seconds, then expect at least 12 dB less
        let reduction = rms(&out[96_000..]) / rms(&input[96_000..]);
        assert!(reduction < 0.25, "noise only reduced to {reduction}");
    }

    #[test]
    fn switched_off_only_delays_by_one_frame() {
        let input = noise(0.5, 10 * FRAME);
        let out = run(&mut denoiser(false).0, &input, FRAME);
        assert_eq!(out.len(), input.len());
        assert!(out[..FRAME].iter().all(|&s| s == 0.0));
        for (o, i) in out[FRAME..].iter().zip(&input) {
            assert!((o - i).abs() < 1e-6);
        }
    }

    #[test]
    fn chunk_size_does_not_matter() {
        let input = noise(0.1, 20 * FRAME);
        let whole = run(&mut denoiser(true).0, &input, FRAME);
        for chunk in [1, 441, 1882] {
            assert_eq!(run(&mut denoiser(true).0, &input, chunk), whole);
        }
    }

    #[test]
    fn switching_fades_instead_of_jumping() {
        // a slow sine that the model mostly removes, so a hard switch would jump
        let input: Vec<f32> = (0..200 * FRAME)
            .map(|i| 0.5 * (i as f32 * 2.0 * std::f32::consts::PI * 100.0 / 48_000.0).sin())
            .collect();
        let (mut denoiser, flag) = denoiser(true);
        let mut out = run(&mut denoiser, &input[..100 * FRAME], FRAME);
        flag.store(false, Ordering::Relaxed);
        out.extend(run(&mut denoiser, &input[100 * FRAME..], FRAME));
        let around_switch = &out[99 * FRAME..102 * FRAME];
        let max_step = around_switch.windows(2).map(|w| (w[1] - w[0]).abs()).fold(0.0, f32::max);
        // the sine itself moves by at most 0.0066 per sample
        assert!(max_step < 0.02, "jumped by {max_step}");
    }
}
