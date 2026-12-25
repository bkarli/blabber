const LEVELER_TARGET_RMS: f32 = 0.15;
/// Block RMS above which the mic counts as speaking.
const LEVELER_NOISE_GATE_RMS: f32 = 0.004;
const LEVELER_MAX_GAIN: f32 = 8.0;
/// AGC smoothing: gain comes down fast on loud input, rises slowly.
const LEVELER_ATTACK_MS: f32 = 15.0;
const LEVELER_RELEASE_MS: f32 = 300.0;
/// Gate envelope: opens fast so word onsets aren't cut, stays open through
/// short pauses
const GATE_OPEN_MS: f32 = 5.0;
const GATE_HOLD_MS: f32 = 200.0;
const GATE_CLOSE_MS: f32 = 50.0;
/// Output level up to which the limiter is fully linear.
const LIMITER_KNEE: f32 = 0.8;
 
pub(super) fn downmix_to_mono(data: &[f32], channels: u16) -> Vec<f32> {
    if channels <= 1 {
        return data.to_vec();
    }
    let channels = channels as usize;
    data.chunks(channels)
        .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32)
        .collect()
}
 
pub(super) fn upmix_from_mono(data: &[f32], channels: u16) -> Vec<f32> {
    if channels <= 1 {
        return data.to_vec();
    }
    let channels = channels as usize;
    let mut out = Vec::with_capacity(data.len() * channels);
    for &sample in data {
        for _ in 0..channels {
            out.push(sample);
        }
    }
    out
}
 
/// Per-sample smoothing coefficient for a one-pole filter with time constant `ms`.
fn one_pole_coeff(ms: f32, sample_rate: u32) -> f32 {
    1.0 - (-1.0 / (ms / 1000.0 * sample_rate as f32)).exp()
}
 
/// Linear below LIMITER_KNEE, then rounds off towards 1.0.
pub(super) fn soft_limit(x: f32) -> f32 {
    let magnitude = x.abs();
    if magnitude <= LIMITER_KNEE {
        return x;
    }
    let headroom = 1.0 - LIMITER_KNEE;
    let limited = LIMITER_KNEE + headroom * ((magnitude - LIMITER_KNEE) / headroom).tanh();
    limited.copysign(x)
}
 
pub(super) struct RmsLeveler {
    agc_gain: f32,
    gate: f32,
    hold_left: usize,
}
 
impl RmsLeveler {
    pub(super) fn new() -> Self {
        Self { agc_gain: 1.0, gate: 0.0, hold_left: 0 }
    }
 
    pub(super) fn process(&mut self, input: &[f32], sample_rate: u32) -> Vec<f32> {
        if input.is_empty() {
            return Vec::new();
        }
 
        let sum_sq: f32 = input.iter().map(|&s| s * s).sum();
        let rms = (sum_sq / input.len() as f32).sqrt();
        let speaking = rms >= LEVELER_NOISE_GATE_RMS;
 
        let start_gain = self.agc_gain;
        if speaking {
            self.hold_left = (GATE_HOLD_MS / 1000.0 * sample_rate as f32) as usize;
            let desired = (LEVELER_TARGET_RMS / rms).min(LEVELER_MAX_GAIN);
            let time_constant_ms = if desired < self.agc_gain { LEVELER_ATTACK_MS } else { LEVELER_RELEASE_MS };
            let block_s = input.len() as f32 / sample_rate as f32;
            let coeff = 1.0 - (-block_s / (time_constant_ms / 1000.0)).exp();
            self.agc_gain += (desired - self.agc_gain) * coeff;
        } else {
            self.hold_left = self.hold_left.saturating_sub(input.len());
        }
        let gate_target = if speaking || self.hold_left > 0 { 1.0 } else { 0.0 };
        let gate_coeff = if gate_target > self.gate {
            one_pole_coeff(GATE_OPEN_MS, sample_rate)
        } else {
            one_pole_coeff(GATE_CLOSE_MS, sample_rate)
        };
 
        let len = input.len() as f32;
        input.iter()
            .enumerate()
            .map(|(i, &sample)| {
                let gain = start_gain + (self.agc_gain - start_gain) * (i + 1) as f32 / len;
                self.gate += (gate_target - self.gate) * gate_coeff;
                soft_limit(sample * gain * self.gate)
            })
            .collect()
    }
}
 
/// Linear-interpolating resampler for a continuous stream fed in chunks.
pub(super) struct LinearResampler {
    step: f64,
    passthrough: bool,
    pos: f64,
    prev: Option<f32>,
}
 
impl LinearResampler {
    pub(super) fn new(from_rate: u32, to_rate: u32) -> Self {
        Self {
            step: from_rate as f64 / to_rate.max(1) as f64,
            passthrough: from_rate == to_rate,
            // start on the first real sample, `prev` is only a placeholder then
            pos: 1.0,
            prev: None,
        }
    }
 
    pub(super) fn process(&mut self, input: &[f32]) -> Vec<f32> {
        if self.passthrough || input.is_empty() {
            return input.to_vec();
        }
        let prev = *self.prev.get_or_insert(input[0]);
        let at = |i: usize| if i == 0 { prev } else { input[i - 1] };
 
        let len = input.len();
        let mut output = Vec::with_capacity((len as f64 / self.step) as usize + 1);
        while self.pos < len as f64 {
            let idx = self.pos.floor() as usize;
            let frac = (self.pos - idx as f64) as f32;
            let s0 = at(idx);
            output.push(s0 + (at(idx + 1) - s0) * frac);
            self.pos += self.step;
        }
        self.pos -= len as f64;
        self.prev = Some(input[len - 1]);
        output
    }
}

#[cfg(test)]
#[path = "../unit_tests/sound/dsp.rs"]
mod tests;
