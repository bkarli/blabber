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
#[path = "../unit_tests/sound/denoise.rs"]
mod tests;
