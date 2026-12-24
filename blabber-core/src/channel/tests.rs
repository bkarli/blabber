use super::*;

#[test]
fn push_samples_keeps_buffer_below_max() {
    let mut buf = VecDeque::new();
    for _ in 0..100 {
        push_samples(&mut buf, vec![0.0; 292]);
        assert!(buf.len() <= PEER_BUFFER_MAX);
    }
}

#[test]
fn push_samples_trims_to_target_and_keeps_newest() {
    let mut buf: VecDeque<f32> = (0..PEER_BUFFER_MAX).map(|i| i as f32).collect();
    // one more packet pushes it over the max
    let newest: Vec<f32> = (0..292).map(|i| (PEER_BUFFER_MAX + i) as f32).collect();
    push_samples(&mut buf, newest);

    assert_eq!(buf.len(), PEER_BUFFER_TARGET);
    assert_eq!(*buf.back().unwrap(), (PEER_BUFFER_MAX + 291) as f32);
    assert_eq!(*buf.front().unwrap(), (PEER_BUFFER_MAX + 292 - PEER_BUFFER_TARGET) as f32);
}

#[test]
fn push_samples_below_max_keeps_everything() {
    let mut buf = VecDeque::new();
    push_samples(&mut buf, vec![1.0; PEER_BUFFER_MAX]);
    assert_eq!(buf.len(), PEER_BUFFER_MAX);
}

fn primed_buffer(value: f32) -> PeerBuffer {
    let mut buf = PeerBuffer::default();
    buf.push(vec![value; PEER_BUFFER_PRIME]);
    buf
}

#[test]
fn peer_buffer_waits_until_primed() {
    let mut buf = PeerBuffer::default();
    buf.push(vec![1.0; PEER_BUFFER_PRIME - 1]);
    let mut out = vec![0.0; 480];
    buf.mix_into(&mut out);
    assert!(out.iter().all(|&s| s == 0.0));
    assert_eq!(buf.samples.len(), PEER_BUFFER_PRIME - 1);
}

#[test]
fn peer_buffer_fades_in_then_plays_at_full_level() {
    let mut buf = primed_buffer(1.0);
    let mut out = vec![0.0; 480];
    buf.mix_into(&mut out);
    assert_eq!(out[0], 0.0);
    assert!(out.windows(2).take(PEER_FADE_SAMPLES).all(|w| w[1] >= w[0]));
    assert_eq!(out[479], 1.0);
}

#[test]
fn peer_buffer_fades_out_and_reprimes_when_running_dry() {
    let mut buf = primed_buffer(1.0);
    let mut out = vec![0.0; PEER_BUFFER_PRIME];
    buf.mix_into(&mut out);
    assert_eq!(*out.last().unwrap(), 0.0);
    assert!(out[PEER_BUFFER_PRIME / 2] == 1.0);
    assert!(!buf.playing);

    // a trickle of audio is not played until primed again
    buf.push(vec![1.0; 480]);
    let mut out = vec![0.0; 480];
    buf.mix_into(&mut out);
    assert!(out.iter().all(|&s| s == 0.0));
}

#[test]
fn peer_buffer_deepens_prime_each_time_it_runs_dry() {
    let mut buf = PeerBuffer::default();
    let mut primes = Vec::new();
    for _ in 0..10 {
        primes.push(buf.prime);
        buf.push(vec![1.0; buf.prime]);
        let mut out = vec![0.0; buf.prime];
        buf.mix_into(&mut out);
        assert!(!buf.playing);
    }
    assert_eq!(primes[0], PEER_BUFFER_PRIME);
    assert_eq!(primes[1], PEER_BUFFER_PRIME + PEER_PRIME_STEP);
    assert_eq!(*primes.last().unwrap(), PEER_PRIME_MAX);
    assert!(PEER_PRIME_MAX + 3 * 960 < PEER_BUFFER_MAX, "a full prime plus a burst must not trim");
}

/// Plays `seconds` of steady audio: one 10 ms frame in, one 10 ms tick out.
fn play_steadily(buf: &mut PeerBuffer, value: f32, seconds: usize) {
    for _ in 0..seconds * 100 {
        buf.push(vec![value; 480]);
        let mut out = vec![0.0; 480];
        buf.mix_into(&mut out);
    }
}

fn run_dry_until_max_prime(buf: &mut PeerBuffer) {
    while buf.prime < PEER_PRIME_MAX {
        buf.push(vec![1.0; buf.prime]);
        let mut out = vec![0.0; buf.prime];
        buf.mix_into(&mut out);
    }
}

#[test]
fn peer_buffer_prime_decays_after_clean_playback() {
    let mut buf = PeerBuffer::default();
    run_dry_until_max_prime(&mut buf);
    buf.push(vec![1.0; buf.prime]);
    let steps = (PEER_PRIME_MAX - PEER_BUFFER_PRIME) / PEER_PRIME_STEP;
    let decay_seconds = PEER_PRIME_DECAY_AFTER / 48_000;
    play_steadily(&mut buf, 1.0, decay_seconds * steps + 1);
    assert_eq!(buf.prime, PEER_BUFFER_PRIME);
    assert!(buf.playing);
}

#[test]
fn peer_buffer_running_dry_restarts_the_decay_clock() {
    let mut buf = PeerBuffer::default();
    run_dry_until_max_prime(&mut buf);
    buf.push(vec![1.0; buf.prime]);
    play_steadily(&mut buf, 1.0, PEER_PRIME_DECAY_AFTER / 48_000 - 1);
    assert_eq!(buf.prime, PEER_PRIME_MAX, "decayed before a full clean interval");
}

#[test]
fn peer_buffer_skips_excess_silence_down_to_prime() {
    let mut buf = PeerBuffer::default();
    buf.push(vec![0.0; PEER_PRIME_MAX]);
    let mut out = vec![0.0; 480];
    buf.mix_into(&mut out);
    assert_eq!(buf.len(), PEER_BUFFER_PRIME);
}

#[test]
fn peer_buffer_never_skips_speech() {
    let mut buf = PeerBuffer::default();
    buf.push(vec![0.0; 960]);
    buf.push(vec![0.5; PEER_PRIME_MAX]);
    let mut out = vec![0.0; 480];
    buf.mix_into(&mut out);
    // only the leading silence went: this tick played speech, the rest is kept
    assert!(out.iter().skip(PEER_FADE_SAMPLES).all(|&s| s == 0.5));
    assert_eq!(buf.len(), PEER_PRIME_MAX - 480);
}

#[test]
fn peer_buffer_delay_recovers_in_a_speech_pause() {
    let mut buf = PeerBuffer::default();
    run_dry_until_max_prime(&mut buf);
    buf.push(vec![0.5; buf.prime]);
    let steps = (PEER_PRIME_MAX - PEER_BUFFER_PRIME) / PEER_PRIME_STEP;
    play_steadily(&mut buf, 0.5, PEER_PRIME_DECAY_AFTER / 48_000 * steps + 1);
    // still talking: the delay is untouched
    assert!(buf.len() >= PEER_PRIME_MAX);
    // the speaker pauses briefly, the excess drains away as silence
    play_steadily(&mut buf, 0.0, 1);
    assert!(buf.len() <= PEER_BUFFER_PRIME + 480, "delay stayed at {}", buf.len());
}

#[test]
fn peer_buffer_adds_onto_existing_mix() {
    let mut a = primed_buffer(0.25);
    let mut b = primed_buffer(0.5);
    let mut out = vec![0.0; 480];
    a.mix_into(&mut out);
    b.mix_into(&mut out);
    assert_eq!(out[479], 0.75);
}

#[test]
fn parse_packet_rejects_runts() {
    assert!(parse_packet(&[1, 0, 0, 0]).is_none());
    assert_eq!(parse_packet(&[2, 0, 0, 0, 9]), Some((2, &[9u8][..])));
}

#[cfg(feature = "audio")]
mod receiver {
    use super::*;

    /// `count` encoded packets of a 440 Hz tone, split into (seq, payload).
    fn packets(count: usize) -> Vec<(u32, Vec<u8>)> {
        let mut encoder = VoiceEncoder::new().unwrap();
        let tone: Vec<f32> = (0..count * FRAME_SAMPLES)
            .map(|i| 0.3 * (i as f32 * 2.0 * std::f32::consts::PI * 440.0 / 48_000.0).sin())
            .collect();
        encoder.push(&tone)
            .iter()
            .map(|p| {
                let (seq, payload) = parse_packet(p).unwrap();
                (seq, payload.to_vec())
            })
            .collect()
    }

    fn receiver() -> PeerReceiver {
        PeerReceiver::new(VoiceDecoder::new().unwrap())
    }

    #[test]
    fn in_order_packets_decode_immediately() {
        let mut rx = receiver();
        for (seq, payload) in packets(5) {
            let frames = rx.receive(seq, &payload);
            assert_eq!(frames.len(), 1);
            assert_eq!(frames[0].len(), FRAME_SAMPLES);
        }
    }

    #[test]
    fn swapped_packets_are_reordered() {
        let p = packets(3);
        let mut rx = receiver();
        assert_eq!(rx.receive(p[0].0, &p[0].1).len(), 1);
        assert_eq!(rx.receive(p[2].0, &p[2].1).len(), 0, "should wait for the missing packet");
        assert_eq!(rx.receive(p[1].0, &p[1].1).len(), 2);
        assert_eq!(rx.next_seq, Some(3));
    }

    #[test]
    fn lost_packet_is_filled_after_reorder_window() {
        let p = packets(4);
        let mut rx = receiver();
        rx.receive(p[0].0, &p[0].1);
        // packet 1 never arrives
        assert_eq!(rx.receive(p[2].0, &p[2].1).len(), 0);
        let frames = rx.receive(p[3].0, &p[3].1);
        // FEC/concealed frame for 1, then 2 and 3
        assert_eq!(frames.len(), 3);
        assert!(frames.iter().all(|f| f.len() == FRAME_SAMPLES));
    }

    #[test]
    fn late_packet_is_dropped() {
        let p = packets(4);
        let mut rx = receiver();
        rx.receive(p[0].0, &p[0].1);
        rx.receive(p[2].0, &p[2].1);
        rx.receive(p[3].0, &p[3].1);
        assert_eq!(rx.receive(p[1].0, &p[1].1).len(), 0);
    }

    #[test]
    fn long_gap_is_skipped_not_concealed() {
        let p = packets(20);
        let mut rx = receiver();
        rx.receive(p[0].0, &p[0].1);
        let mut produced = 0;
        for (seq, payload) in &p[15..] {
            produced += rx.receive(*seq, payload).len();
        }
        // 5 concealed frames for the gap, then 15..20 decoded
        assert_eq!(produced, MAX_CONCEALED_FRAMES as usize + 5);
        assert_eq!(rx.next_seq, Some(20));
    }

    #[test]
    fn sender_restart_resyncs() {
        let mut rx = receiver();
        let p = packets(2);
        rx.receive(p[0].0, &p[0].1);
        let far = 1_000_000;
        assert_eq!(rx.receive(far, &p[1].1).len(), 1);
        assert_eq!(rx.next_seq, Some(far + 1));
    }

    #[test]
    fn encoder_buffers_partial_frames() {
        let mut encoder = VoiceEncoder::new().unwrap();
        assert!(encoder.push(&[0.0; FRAME_SAMPLES - 1]).is_empty());
        let packets = encoder.push(&[0.0; FRAME_SAMPLES + 1]);
        assert_eq!(packets.len(), 2);
        assert_eq!(parse_packet(&packets[0]).unwrap().0, 0);
        assert_eq!(parse_packet(&packets[1]).unwrap().0, 1);
        assert!(packets.iter().all(|p| p.len() < 400), "voice packets should be small");
    }
}
