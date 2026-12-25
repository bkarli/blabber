use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Context, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{Sample, SampleFormat, StreamConfig};

use super::device::{devices_with_default, find_output_device, AudioDeviceInfo};
use super::dsp::{soft_limit, upmix_from_mono, LinearResampler};
use super::WIRE_SAMPLE_RATE;

const MIX_CHUNK_MS: u64 = 10;
const MIX_CHUNK_SAMPLES: usize = WIRE_SAMPLE_RATE as usize * MIX_CHUNK_MS as usize / 1000;
const OUTPUT_QUEUE_MIN_TARGET: usize = WIRE_SAMPLE_RATE as usize * 30 / 1000;

pub trait MixSource: Send {
    fn mix_into(&mut self, out: &mut [f32]);
    fn is_finished(&self) -> bool {
        false
    }
}

type VoiceEntry = (u64, Box<dyn MixSource>);
type VoiceList = Arc<Mutex<Vec<VoiceEntry>>>;

pub struct VoiceHandle {
    id: u64,
    voices: VoiceList,
}

impl Drop for VoiceHandle {
    fn drop(&mut self) {
        self.voices.lock().unwrap().retain(|(id, _)| *id != self.id);
    }
}

/// The speakers. Owns device selection, every voice in the mix and the
/// playback stream, which opens on first use and then stays open.
pub(super) struct Output {
    voices: VoiceList,
    next_voice_id: AtomicU64,
    /// The mixer thread must never take this lock: dropping the engine joins
    /// that thread.
    state: Mutex<OutputState>,
}

#[derive(Default)]
struct OutputState {
    device: Option<String>,
    engine: Option<OutputEngine>,
}

impl Output {
    pub(super) fn new() -> Self {
        Self {
            voices: Arc::new(Mutex::new(Vec::new())),
            next_voice_id: AtomicU64::new(0),
            state: Mutex::new(OutputState::default()),
        }
    }

    pub(super) fn list_devices() -> Result<Vec<AudioDeviceInfo>> {
        let host = cpal::default_host();
        let default = host.default_output_device().and_then(|d| d.name().ok());
        Ok(devices_with_default(host.output_devices()?, default))
    }

    pub(super) fn device(&self) -> Option<String> {
        self.state.lock().unwrap().device.clone()
    }

    /// Switches to the device, starting playback on it if nothing is open yet.
    pub(super) fn set_device(&self, name: Option<String>) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        state.device = name.clone();
        match &state.engine {
            Some(engine) => engine.set_device(name),
            None => self.ensure_started(&mut state),
        }
    }

    /// Adds a voice that stays in the mix until the returned handle is dropped.
    pub(super) fn register_voice(&self, source: impl MixSource + 'static) -> Result<VoiceHandle> {
        let id = self.add_voice(source)?;
        Ok(VoiceHandle { id, voices: self.voices.clone() })
    }

    /// Adds a voice that the mixer removes by itself once it's finished.
    pub(super) fn play_once(&self, source: impl MixSource + 'static) -> Result<()> {
        self.add_voice(source)?;
        Ok(())
    }

    fn add_voice(&self, source: impl MixSource + 'static) -> Result<u64> {
        self.ensure_started(&mut self.state.lock().unwrap())?;
        let id = self.next_voice_id.fetch_add(1, Ordering::Relaxed);
        self.voices.lock().unwrap().push((id, Box::new(source)));
        Ok(id)
    }

    fn ensure_started(&self, state: &mut OutputState) -> Result<()> {
        if state.engine.is_none() {
            state.engine = Some(OutputEngine::start(self.voices.clone(), state.device.clone())?);
        }
        Ok(())
    }
}

enum OutputCommand {
    SetDevice(Option<String>),
    Shutdown,
}

struct OutputEngine {
    cmd_tx: std::sync::mpsc::Sender<OutputCommand>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl OutputEngine {
    fn start(voices: VoiceList, initial_device: Option<String>) -> Result<Self> {
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();

        let join = std::thread::spawn(move || {
            output_thread_main(voices, initial_device, cmd_rx, ready_tx);
        });

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self { cmd_tx, join: Some(join) }),
            Ok(Err(e)) => Err(e),
            Err(_) => Err(anyhow!("output audio thread exited before starting")),
        }
    }

    fn set_device(&self, name: Option<String>) -> Result<()> {
        self.cmd_tx
            .send(OutputCommand::SetDevice(name))
            .map_err(|_| anyhow!("output audio thread is not running"))
    }
}

impl Drop for OutputEngine {
    fn drop(&mut self) {
        let _ = self.cmd_tx.send(OutputCommand::Shutdown);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

fn output_thread_main(
    voices: VoiceList,
    initial_device: Option<String>,
    cmd_rx: std::sync::mpsc::Receiver<OutputCommand>,
    ready_tx: std::sync::mpsc::Sender<Result<()>>,
) {
    let mut device = initial_device;
    let mut state = match build_output_stream_for(&device) {
        Ok(s) => {
            let _ = ready_tx.send(Ok(()));
            Some(s)
        }
        Err(e) => {
            let _ = ready_tx.send(Err(anyhow!("{e:#}")));
            None
        }
    };

    loop {
        match cmd_rx.recv_timeout(std::time::Duration::from_millis(MIX_CHUNK_MS)) {
            Ok(OutputCommand::SetDevice(name)) => {
                device = name;
                state = match build_output_stream_for(&device) {
                    Ok(s) => Some(s),
                    Err(e) => {
                        eprintln!("failed to switch output device: {e:#}");
                        None
                    }
                };
            }
            Ok(OutputCommand::Shutdown) => break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if let Some(s) = state.as_ref() {
                    mix_tick(&voices, &s.queued, &s.max_request, |chunk| {
                        let _ = s.mixed_tx.send(chunk);
                    });
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
        }
    }
    drop(state);
}

struct OutputStreamState {
    // kept alive so the audio callback keeps firing. never read directly
    #[allow(dead_code)]
    stream: cpal::Stream,
    mixed_tx: std::sync::mpsc::Sender<Vec<f32>>,
    /// wire samples sent into mixed_tx but not yet taken
    queued: Arc<AtomicUsize>,
    /// largest callback request seen, in wire samples
    max_request: Arc<AtomicUsize>,
}

fn samples_to_mix(queued: usize, max_request: usize) -> usize {
    let target = OUTPUT_QUEUE_MIN_TARGET.max(max_request + 2 * MIX_CHUNK_SAMPLES);
    target.saturating_sub(queued)
}

fn mix_tick(voices: &VoiceList, queued: &AtomicUsize, max_request: &AtomicUsize, mut send: impl FnMut(Vec<f32>)) {
    while samples_to_mix(queued.load(Ordering::Relaxed), max_request.load(Ordering::Relaxed)) >= MIX_CHUNK_SAMPLES {
        let mut acc = vec![0.0f32; MIX_CHUNK_SAMPLES];
        voices.lock().unwrap().retain_mut(|(_, voice)| {
            voice.mix_into(&mut acc);
            !voice.is_finished()
        });
        for sample in acc.iter_mut() {
            // voices are summed, not averaged, so several loud ones can
            // exceed unity: round that off gently while leaving normal levels untouched
            *sample = soft_limit(*sample);
        }
        // counted before sending, so the callback's subtraction doesn't underflow
        queued.fetch_add(acc.len(), Ordering::Relaxed);
        send(acc);
    }
}

struct OutputFeed {
    native_rate: u32,
    channels: u16,
    resampler: LinearResampler,
    pending: Vec<f32>,
    queued: Arc<AtomicUsize>,
    max_request: Arc<AtomicUsize>,
    seen_first_request: bool,
}

impl OutputFeed {
    fn new(native_rate: u32, channels: u16, queued: Arc<AtomicUsize>, max_request: Arc<AtomicUsize>) -> Self {
        Self {
            native_rate,
            channels,
            resampler: LinearResampler::new(WIRE_SAMPLE_RATE, native_rate),
            pending: Vec::new(),
            queued,
            max_request,
            seen_first_request: false,
        }
    }

    /// Fills `output` (interleaved device samples), with silence where the mixer fell behind.
    fn fill(&mut self, output: &mut [f32], mixed_rx: &std::sync::mpsc::Receiver<Vec<f32>>) {
        let frames = output.len() / self.channels.max(1) as usize;
        let wire_request = frames * WIRE_SAMPLE_RATE as usize / self.native_rate.max(1) as usize;
        if self.seen_first_request {
            self.max_request.fetch_max(wire_request, Ordering::Relaxed);
        }
        self.seen_first_request = true;
        while self.pending.len() < output.len() {
            match mixed_rx.try_recv() {
                Ok(mono_chunk) => {
                    self.queued.fetch_sub(mono_chunk.len(), Ordering::Relaxed);
                    let resampled = self.resampler.process(&mono_chunk);
                    self.pending.extend(upmix_from_mono(&resampled, self.channels));
                }
                Err(_) => break,
            }
        }
        let n = output.len().min(self.pending.len());
        output[..n].copy_from_slice(&self.pending[..n]);
        for sample in &mut output[n..] {
            *sample = 0.0;
        }
        self.pending.drain(..n);
    }
}

fn build_output_stream_for(device_name: &Option<String>) -> Result<OutputStreamState> {
    let host = cpal::default_host();
    let device = find_output_device(&host, device_name)?;
    let config = device.default_output_config().context("no default output config")?;
    let native_rate = config.sample_rate().0;
    let channels = config.channels();

    let (mixed_tx, mixed_rx) = std::sync::mpsc::channel::<Vec<f32>>();
    let queued = Arc::new(AtomicUsize::new(0));
    let max_request = Arc::new(AtomicUsize::new(0));
    let mut feed = OutputFeed::new(native_rate, channels, queued.clone(), max_request.clone());

    let stream = open_output_stream(
        &device,
        config,
        move |output: &mut [f32]| feed.fill(output, &mixed_rx),
        |err| eprintln!("audio playback error: {err}"),
    )?;
    stream.play().context("failed to start playback stream")?;

    Ok(OutputStreamState { stream, mixed_tx, queued, max_request })
}

fn open_output_stream(
    device: &cpal::Device,
    config: cpal::SupportedStreamConfig,
    mut supply: impl FnMut(&mut [f32]) + Send + 'static,
    err_fn: impl FnMut(cpal::StreamError) + Send + 'static,
) -> Result<cpal::Stream> {
    let format = config.sample_format();
    let stream_config: StreamConfig = config.into();

    macro_rules! build {
        ($sample_ty:ty) => {{
            let mut scratch: Vec<f32> = Vec::new();
            device.build_output_stream(
                &stream_config,
                move |data: &mut [$sample_ty], _: &cpal::OutputCallbackInfo| {
                    scratch.resize(data.len(), 0.0);
                    supply(&mut scratch);
                    for (out, &s) in data.iter_mut().zip(scratch.iter()) {
                        *out = s.to_sample::<$sample_ty>();
                    }
                },
                err_fn,
                None,
            )
        }};
    }

    let stream = match format {
        SampleFormat::F32 => build!(f32),
        SampleFormat::F64 => build!(f64),
        SampleFormat::I8 => build!(i8),
        SampleFormat::I16 => build!(i16),
        SampleFormat::I32 => build!(i32),
        SampleFormat::U8 => build!(u8),
        SampleFormat::U16 => build!(u16),
        SampleFormat::U32 => build!(u32),
        other => return Err(anyhow!("unsupported output sample format: {other}")),
    }
    .context("failed to build output stream")?;

    Ok(stream)
}

#[cfg(test)]
#[path = "../unit_tests/sound/output.rs"]
mod tests;
