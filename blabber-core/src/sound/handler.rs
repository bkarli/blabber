use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Context, Result};

use super::device::AudioDeviceInfo;
use super::dsp::{downmix_to_mono, LinearResampler};
use super::input::{CaptureListener, Input};
use super::output::{MixSource, Output, VoiceHandle};
use super::WIRE_SAMPLE_RATE;

/// A decoded sound effect, mono and already resampled to the engine
/// rate so playback needs no more processing.
#[derive(Clone)]
pub struct DecodedSound {
    pub samples: Arc<Vec<f32>>,
}

/// Decodes an MP3 file fully as mono f32 samples at the engine's
/// sample rate.
pub fn decode_mp3_to_wire_rate(bytes: &[u8]) -> Result<DecodedSound> {
    use symphonia::core::audio::SampleBuffer;
    use symphonia::core::codecs::DecoderOptions;
    use symphonia::core::formats::FormatOptions;
    use symphonia::core::io::MediaSourceStream;
    use symphonia::core::meta::MetadataOptions;
    use symphonia::core::probe::Hint;

    let cursor = std::io::Cursor::new(bytes.to_vec());
    let mss = MediaSourceStream::new(Box::new(cursor), Default::default());
    let mut hint = Hint::new();
    hint.with_extension("mp3");

    let probed = symphonia::default::get_probe()
        .format(&hint, mss, &FormatOptions::default(), &MetadataOptions::default())
        .context("failed to probe mp3 data")?;
    let mut format = probed.format;

    let track = format.default_track().context("no default track in mp3 data")?;
    let track_id = track.id;
    let mut decoder = symphonia::default::get_codecs()
        .make(&track.codec_params, &DecoderOptions::default())
        .context("failed to create mp3 decoder")?;

    let mut interleaved: Vec<f32> = Vec::new();
    let mut source_rate = WIRE_SAMPLE_RATE;
    let mut source_channels: u16 = 1;
    let mut sample_buf: Option<SampleBuffer<f32>> = None;

    loop {
        let packet = match format.next_packet() {
            Ok(p) => p,
            Err(symphonia::core::errors::Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(anyhow!("failed reading mp3 packet: {e}")),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
            Err(e) => return Err(anyhow!("failed decoding mp3 packet: {e}")),
        };
        if sample_buf.is_none() {
            let spec = *decoded.spec();
            source_rate = spec.rate;
            source_channels = spec.channels.count() as u16;
            sample_buf = Some(SampleBuffer::<f32>::new(decoded.capacity() as u64, spec));
        }
        if let Some(buf) = sample_buf.as_mut() {
            buf.copy_interleaved_ref(decoded);
            interleaved.extend_from_slice(buf.samples());
        }
    }

    if interleaved.is_empty() {
        return Err(anyhow!("mp3 data decoded to zero samples"));
    }

    let mono = downmix_to_mono(&interleaved, source_channels);
    let resampled = LinearResampler::new(source_rate, WIRE_SAMPLE_RATE).process(&mono);
    Ok(DecodedSound { samples: Arc::new(resampled) })
}


const SFX_FADE_MS: usize = 5;
const SFX_FADE_SAMPLES: usize = (WIRE_SAMPLE_RATE as usize) / 1000 * SFX_FADE_MS;

struct SfxVoice {
    samples: Arc<Vec<f32>>,
    cursor: usize,
}

impl MixSource for SfxVoice {
    fn mix_into(&mut self, out: &mut [f32]) {
        let total = self.samples.len();
        let fade = SFX_FADE_SAMPLES.min(total / 2).max(1);
        let remaining = total.saturating_sub(self.cursor);
        let n = remaining.min(out.len());
        for i in 0..n {
            let idx = self.cursor + i;
            let fade_in = ((idx + 1) as f32 / fade as f32).min(1.0);
            let fade_out = ((total - idx) as f32 / fade as f32).min(1.0);
            out[i] += self.samples[idx] * fade_in.min(fade_out);
        }
        self.cursor += n;
    }

    fn is_finished(&self) -> bool {
        self.cursor >= self.samples.len()
    }
}

pub struct SoundHandler {
    input: Input,
    output: Output,
    sound_cache: Mutex<HashMap<String, Arc<DecodedSound>>>,
}

impl SoundHandler {
    pub fn new() -> Self {
        Self {
            input: Input::new(),
            output: Output::new(),
            sound_cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn list_input_devices(&self) -> Result<Vec<AudioDeviceInfo>> {
        Input::list_devices()
    }

    pub fn list_output_devices(&self) -> Result<Vec<AudioDeviceInfo>> {
        Output::list_devices()
    }

    pub fn input_device(&self) -> Option<String> {
        self.input.device()
    }

    pub fn output_device(&self) -> Option<String> {
        self.output.device()
    }

    pub fn set_input_device(&self, name: Option<String>) -> Result<()> {
        self.input.set_device(name)
    }

    pub fn set_output_device(&self, name: Option<String>) -> Result<()> {
        self.output.set_device(name)
    }

    pub fn set_muted(&self, muted: bool) {
        self.input.set_muted(muted);
    }

    pub fn is_muted(&self) -> bool {
        self.input.is_muted()
    }


    pub(crate) fn start_capture(&self, listener: CaptureListener) -> Result<u64> {
        self.input.start_capture(listener)
    }


    pub(crate) fn stop_capture(&self, id: u64) {
        self.input.stop_capture(id);
    }


    pub fn register_call_voice(&self, source: impl MixSource + 'static) -> Result<VoiceHandle> {
        self.output.register_voice(source)
    }


    pub fn play_sound_effect(&self, name: &str, load_bytes: impl FnOnce() -> Result<Vec<u8>>) -> Result<()> {
        let decoded = {
            let mut cache = self.sound_cache.lock().unwrap();
            if let Some(d) = cache.get(name) {
                d.clone()
            } else {
                let bytes = load_bytes()?;
                let decoded = Arc::new(decode_mp3_to_wire_rate(&bytes)?);
                cache.insert(name.to_string(), decoded.clone());
                decoded
            }
        };
        self.output.play_once(SfxVoice { samples: decoded.samples.clone(), cursor: 0 })
    }
}

impl Default for SoundHandler {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
#[path = "../unit_tests/sound/handler.rs"]
mod tests;
