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
mod tests {
    use super::*;

    #[test]
    fn samples_to_mix_tops_up_to_target() {
        assert_eq!(samples_to_mix(0, 0), OUTPUT_QUEUE_MIN_TARGET);
        assert_eq!(samples_to_mix(100, 0), OUTPUT_QUEUE_MIN_TARGET - 100);
    }

    #[test]
    fn samples_to_mix_produces_nothing_when_card_stops_pulling() {
        assert_eq!(samples_to_mix(OUTPUT_QUEUE_MIN_TARGET, 0), 0);
        assert_eq!(samples_to_mix(10 * OUTPUT_QUEUE_MIN_TARGET, 0), 0);
    }

    #[test]
    fn samples_to_mix_target_grows_with_large_device_buffers() {
        let large_request = OUTPUT_QUEUE_MIN_TARGET;
        assert_eq!(samples_to_mix(0, large_request), large_request + 2 * MIX_CHUNK_SAMPLES);
    }

    fn no_voices() -> VoiceList {
        Arc::new(Mutex::new(Vec::new()))
    }

    #[test]
    fn mix_tick_tops_up_in_small_fixed_chunks() {
        // a 44.1 kHz card's first callback asks for 100 ms at once; that must
        // not turn into one huge chunk that drains every peer buffer in one go
        let queued = AtomicUsize::new(0);
        let max_request = AtomicUsize::new(4800);
        let mut chunks = Vec::new();
        mix_tick(&no_voices(), &queued, &max_request, |c| chunks.push(c));
        assert!(chunks.iter().all(|c| c.len() == MIX_CHUNK_SAMPLES));
        assert_eq!(chunks.len(), (4800 + 2 * MIX_CHUNK_SAMPLES) / MIX_CHUNK_SAMPLES);
        assert_eq!(queued.load(Ordering::Relaxed), chunks.len() * MIX_CHUNK_SAMPLES);
    }

    #[test]
    fn mix_tick_produces_nothing_while_queue_is_full() {
        let queued = AtomicUsize::new(samples_to_mix(0, 0));
        let max_request = AtomicUsize::new(0);
        let mut chunks = 0;
        mix_tick(&no_voices(), &queued, &max_request, |_| chunks += 1);
        assert_eq!(chunks, 0);
    }

    #[test]
    fn output_feed_upmixes_and_accounts_taken_chunks() {
        let queued = Arc::new(AtomicUsize::new(0));
        let max_request = Arc::new(AtomicUsize::new(0));
        let mut feed = OutputFeed::new(WIRE_SAMPLE_RATE, 2, queued.clone(), max_request.clone());
        let (tx, rx) = std::sync::mpsc::channel();
        queued.fetch_add(2 * MIX_CHUNK_SAMPLES, Ordering::Relaxed);
        tx.send(vec![0.5; MIX_CHUNK_SAMPLES]).unwrap();
        tx.send(vec![0.5; MIX_CHUNK_SAMPLES]).unwrap();

        let mut out = vec![0.0; 2 * 600];
        feed.fill(&mut out, &rx);
        assert!(out.iter().all(|&s| s == 0.5));
        assert_eq!(queued.load(Ordering::Relaxed), 0);
        // the first request may be a prefill, it doesn't set the queue target
        assert_eq!(max_request.load(Ordering::Relaxed), 0);
        // the leftover of the second chunk plays next, then silence
        let mut out = vec![1.0; 2 * 600];
        feed.fill(&mut out, &rx);
        assert!(out[..2 * 360].iter().all(|&s| s == 0.5));
        assert!(out[2 * 360..].iter().all(|&s| s == 0.0));
        assert_eq!(max_request.load(Ordering::Relaxed), 600);
    }

    /// End-to-end playout simulation, the guard for audible call quality. Runs
    /// the real mixer tick, output feed and peer jitter buffer on a simulated
    /// clock: a sender's mic delivers bursts, packets arrive with network
    /// jitter, the mixer thread wakes late, the sound card pulls in its own
    /// period (with a big first prefill request like real devices do). The
    /// signal is a constant, so every played frame below it after warm-up is
    /// an audible gap or fade.
    mod playout {
        use super::*;
        use crate::channel::{PeerBuffer, PEER_BUFFER_MAX, PEER_BUFFER_TARGET};
        use std::collections::VecDeque;

        const LEVEL: f32 = 0.5;
        const WARMUP_US: u64 = 1_000_000;
        const STEP_US: u64 = 250;
        const NETWORK_BASE_US: u64 = 5_000;

        struct SharedPeer(Arc<Mutex<PeerBuffer>>);

        impl MixSource for SharedPeer {
            fn mix_into(&mut self, out: &mut [f32]) {
                self.0.lock().unwrap().mix_into(out);
            }
        }

        /// deterministic xorshift, so failures are reproducible
        struct Rng(u64);

        impl Rng {
            fn below(&mut self, max: u64) -> u64 {
                if max == 0 {
                    return 0;
                }
                self.0 ^= self.0 << 13;
                self.0 ^= self.0 >> 7;
                self.0 ^= self.0 << 17;
                self.0 % max
            }
        }

        struct Scenario {
            card_rate: u32,
            card_channels: u16,
            first_request_frames: usize,
            request_frames: usize,
            mic_rate: u32,
            mic_chunk_frames: usize,
            network_jitter_us: u64,
            tick_lateness_us: u64,
        }

        #[derive(Debug)]
        struct Report {
            gap_frames: usize,
            trimmed_samples: usize,
            max_latency_ms: f64,
            played_frames: usize,
        }

        fn period_us(frames: usize, rate: u32) -> u64 {
            frames as u64 * 1_000_000 / rate as u64
        }

        fn run(sc: &Scenario, seconds: u64) -> Report {
            let peer = Arc::new(Mutex::new(PeerBuffer::default()));
            let voices: VoiceList = Arc::new(Mutex::new(vec![(0, Box::new(SharedPeer(peer.clone())) as Box<dyn MixSource>)]));
            let queued = Arc::new(AtomicUsize::new(0));
            let max_request = Arc::new(AtomicUsize::new(0));
            let mut feed = OutputFeed::new(sc.card_rate, sc.card_channels, queued.clone(), max_request.clone());
            let (tx, rx) = std::sync::mpsc::channel();

            let mut rng = Rng(0x9e37_79b9_7f4a_7c15);
            let mut mic_resampler = LinearResampler::new(sc.mic_rate, WIRE_SAMPLE_RATE);
            let mut unsent: Vec<f32> = Vec::new();
            let mut in_flight: VecDeque<(u64, Vec<f32>)> = VecDeque::new();
            let mut last_arrival = 0;

            let card_period = period_us(sc.request_frames, sc.card_rate);
            let mic_period = period_us(sc.mic_chunk_frames, sc.mic_rate);
            let (mut next_callback, mut next_tick, mut next_mic) = (0, 0, mic_period);
            let mut first_callback = true;
            let mut report = Report { gap_frames: 0, trimmed_samples: 0, max_latency_ms: 0.0, played_frames: 0 };

            let end = seconds * 1_000_000;
            let mut now = 0;
            while now < end {
                if now >= next_mic {
                    next_mic += mic_period;
                    unsent.extend(mic_resampler.process(&vec![LEVEL; sc.mic_chunk_frames]));
                    // the encoder sends whole 20 ms frames
                    while unsent.len() >= 960 {
                        let frame: Vec<f32> = unsent.drain(..960).collect();
                        let arrival = (now + NETWORK_BASE_US + rng.below(sc.network_jitter_us)).max(last_arrival);
                        last_arrival = arrival;
                        in_flight.push_back((arrival, frame));
                    }
                }
                while in_flight.front().is_some_and(|(at, _)| *at <= now) {
                    let (_, frame) = in_flight.pop_front().unwrap();
                    let mut buf = peer.lock().unwrap();
                    if buf.len() + frame.len() > PEER_BUFFER_MAX {
                        report.trimmed_samples += buf.len() + frame.len() - PEER_BUFFER_TARGET;
                    }
                    buf.push(frame);
                }
                if now >= next_tick {
                    next_tick += MIX_CHUNK_MS * 1000 + rng.below(sc.tick_lateness_us);
                    mix_tick(&voices, &queued, &max_request, |chunk| tx.send(chunk).unwrap());
                }
                if now >= next_callback {
                    let frames = if first_callback { sc.first_request_frames } else { sc.request_frames };
                    first_callback = false;
                    next_callback += card_period;
                    let mut out = vec![0.0; frames * sc.card_channels as usize];
                    feed.fill(&mut out, &rx);
                    if now >= WARMUP_US {
                        let ch = sc.card_channels as usize;
                        report.played_frames += frames;
                        report.gap_frames += out.chunks(ch).filter(|f| f[0] < LEVEL - 0.01).count();
                        let buffered_wire = peer.lock().unwrap().len()
                            + queued.load(Ordering::Relaxed)
                            + feed.pending.len() / ch * WIRE_SAMPLE_RATE as usize / sc.card_rate as usize;
                        let latency_ms = buffered_wire as f64 / 48.0;
                        report.max_latency_ms = report.max_latency_ms.max(latency_ms);
                    }
                }
                now += STEP_US;
            }
            report
        }

        fn assert_clean(name: &str, sc: Scenario) {
            let report = run(&sc, 10);
            eprintln!("{name}: {report:?}");
            assert!(report.played_frames > 0);
            assert_eq!(report.gap_frames, 0, "{name}: audible gaps/fades in steady state: {report:?}");
            assert_eq!(report.trimmed_samples, 0, "{name}: jitter buffer overflowed and dropped audio: {report:?}");
            assert!(report.max_latency_ms < 200.0, "{name}: playout latency too high: {report:?}");
        }

        #[test]
        fn pipewire_44k_card_with_large_prefill() {
            // measured on a PipeWire/ALSA laptop: first callback 4410 frames,
            // then 1411 every 32 ms; mic delivers 1882 frames every 42 ms
            assert_clean("pipewire 44.1k", Scenario {
                card_rate: 44_100, card_channels: 2, first_request_frames: 4410, request_frames: 1411,
                mic_rate: 44_100, mic_chunk_frames: 1882, network_jitter_us: 15_000, tick_lateness_us: 3_000,
            });
        }

        #[test]
        fn low_latency_48k_card() {
            assert_clean("low latency 48k", Scenario {
                card_rate: 48_000, card_channels: 2, first_request_frames: 480, request_frames: 480,
                mic_rate: 48_000, mic_chunk_frames: 480, network_jitter_us: 10_000, tick_lateness_us: 2_000,
            });
        }

        #[test]
        fn large_buffer_card_and_bursty_mic() {
            assert_clean("large buffers", Scenario {
                card_rate: 48_000, card_channels: 2, first_request_frames: 4096, request_frames: 2048,
                mic_rate: 48_000, mic_chunk_frames: 2048, network_jitter_us: 20_000, tick_lateness_us: 4_000,
            });
        }

        #[test]
        fn mismatched_card_and_mic_rates() {
            assert_clean("44.1k card / 48k mic", Scenario {
                card_rate: 44_100, card_channels: 1, first_request_frames: 1024, request_frames: 512,
                mic_rate: 48_000, mic_chunk_frames: 960, network_jitter_us: 15_000, tick_lateness_us: 3_000,
            });
        }
    }
}
