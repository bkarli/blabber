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

const MISSING: &str = "blabber-test-no-such-device";

struct Constant {
    level: f32,
    chunks_left: Option<usize>,
}

impl MixSource for Constant {
    fn mix_into(&mut self, out: &mut [f32]) {
        for sample in out.iter_mut() {
            *sample += self.level;
        }
        if let Some(left) = self.chunks_left.as_mut() {
            *left = left.saturating_sub(1);
        }
    }

    fn is_finished(&self) -> bool {
        self.chunks_left == Some(0)
    }
}

fn voices_of(sources: Vec<Constant>) -> VoiceList {
    Arc::new(Mutex::new(sources.into_iter().enumerate().map(|(i, s)| (i as u64, Box::new(s) as Box<dyn MixSource>)).collect()))
}

#[test]
fn mix_tick_sums_and_limits_the_voices_and_drops_the_finished_ones() {
    let voices = voices_of(vec![
        Constant { level: 0.5, chunks_left: Some(1) },
        Constant { level: 0.5, chunks_left: None },
    ]);
    let (queued, max_request) = (AtomicUsize::new(0), AtomicUsize::new(0));
    let mut chunks = Vec::new();
    mix_tick(&voices, &queued, &max_request, |c| chunks.push(c));
    assert_eq!(chunks.len(), OUTPUT_QUEUE_MIN_TARGET / MIX_CHUNK_SAMPLES);
    assert!(chunks[0].iter().all(|&s| s > 0.8 && s < 1.0), "two voices at 0.5 must be summed and limited: {}", chunks[0][0]);
    assert!(chunks[1..].iter().flatten().all(|&s| s == 0.5));
    let left: Vec<u64> = voices.lock().unwrap().iter().map(|(id, _)| *id).collect();
    assert_eq!(left, [1]);
}

#[test]
fn dropping_a_voice_handle_removes_only_its_own_voice() {
    let voices = voices_of(vec![
        Constant { level: 0.1, chunks_left: None },
        Constant { level: 0.2, chunks_left: None },
    ]);
    drop(VoiceHandle { id: 0, voices: voices.clone() });
    let left: Vec<u64> = voices.lock().unwrap().iter().map(|(id, _)| *id).collect();
    assert_eq!(left, [1]);
}

#[test]
fn a_missing_output_device_refuses_new_voices_and_is_remembered() {
    let output = Output::new();
    assert!(output.set_device(Some(MISSING.into())).is_err());
    assert_eq!(output.device(), Some(MISSING.into()));
    assert!(output.register_voice(Constant { level: 0.1, chunks_left: None }).is_err());
    assert!(output.play_once(Constant { level: 0.1, chunks_left: Some(1) }).is_err());
    assert!(output.voices.lock().unwrap().is_empty());
    assert!(output.state.lock().unwrap().engine.is_none());
}

fn deviceless_thread(voices: VoiceList) -> (std::sync::mpsc::Sender<OutputCommand>, std::sync::mpsc::Receiver<()>) {
    let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
    let (ready_tx, ready_rx) = std::sync::mpsc::channel();
    let (done_tx, done_rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        output_thread_main(voices, Some(MISSING.into()), cmd_rx, ready_tx);
        let _ = done_tx.send(());
    });
    assert!(ready_rx.recv_timeout(std::time::Duration::from_secs(30)).unwrap().is_err());
    (cmd_tx, done_rx)
}

#[test]
fn the_output_thread_reports_a_missing_device_and_still_obeys_its_commands() {
    let (cmd_tx, done) = deviceless_thread(no_voices());
    cmd_tx.send(OutputCommand::SetDevice(Some(MISSING.into()))).unwrap();
    assert!(done.recv_timeout(std::time::Duration::from_millis(200)).is_err(), "the thread stopped before it was told to");
    cmd_tx.send(OutputCommand::Shutdown).unwrap();
    assert!(done.recv_timeout(std::time::Duration::from_secs(30)).is_ok(), "the thread ignored its shutdown");
}

#[test]
#[ignore]
fn a_one_shot_voice_finishes_while_no_output_stream_is_open() {
    let voices = no_voices();
    let (cmd_tx, _done) = deviceless_thread(voices.clone());
    voices.lock().unwrap().push((0, Box::new(Constant { level: 0.1, chunks_left: Some(1) })));
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !voices.lock().unwrap().is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let left = voices.lock().unwrap().len();
    cmd_tx.send(OutputCommand::Shutdown).unwrap();
    assert_eq!(left, 0, "without an output stream the mixer never runs, so the voice list only grows");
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
