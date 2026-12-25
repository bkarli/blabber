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
    assert_eq!(*primes.last().unwrap(), 4_800);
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

    fn reference(packets: &[(u32, Vec<u8>)], steps: &[Step]) -> Vec<Vec<f32>> {
        let mut decoder = VoiceDecoder::new().unwrap();
        steps
            .iter()
            .map(|step| match step {
                Step::Decode(i) => decoder.decode(&packets[*i].1).unwrap(),
                Step::Fec(i) => decoder.decode_fec(&packets[*i].1).unwrap(),
                Step::Conceal => decoder.conceal().unwrap(),
            })
            .collect()
    }

    enum Step {
        Decode(usize),
        Fec(usize),
        Conceal,
    }

    #[test]
    fn a_lost_frame_is_rebuilt_from_its_successor_or_concealed_when_that_is_missing_too() {
        let p = packets(5);
        let mut rx = receiver();
        let mut frames = rx.receive(p[0].0, &p[0].1);
        frames.extend(rx.receive(p[3].0, &p[3].1));
        frames.extend(rx.receive(p[4].0, &p[4].1));
        let expected = reference(&p, &[Step::Decode(0), Step::Conceal, Step::Fec(3), Step::Decode(3), Step::Decode(4)]);
        assert_eq!(frames.len(), expected.len());
        assert!(frames == expected, "the frames are not decode, conceal, fec, decode, decode");
    }

    #[test]
    fn a_missing_frame_is_given_up_once_a_packet_two_ahead_arrives() {
        let p = packets(4);
        let mut rx = receiver();
        rx.receive(p[0].0, &p[0].1);
        assert_eq!(rx.receive(p[3].0, &p[3].1).len(), 1, "frame 1 must be concealed, frame 2 still awaited");
        assert_eq!(rx.next_seq, Some(2));
        assert_eq!(rx.receive(p[2].0, &p[2].1).len(), 2);
        assert_eq!(rx.next_seq, Some(4));
    }

    #[test]
    fn a_duplicate_of_a_held_or_played_packet_adds_no_frame() {
        let p = packets(3);
        let mut rx = receiver();
        rx.receive(p[0].0, &p[0].1);
        assert!(rx.receive(p[0].0, &p[0].1).is_empty());
        assert!(rx.receive(p[2].0, &p[2].1).is_empty());
        assert!(rx.receive(p[2].0, &p[2].1).is_empty());
        assert_eq!(rx.receive(p[1].0, &p[1].1).len(), 2);
        assert!(rx.receive(p[2].0, &p[2].1).is_empty());
    }

    #[test]
    fn a_jump_of_fifty_is_concealed_and_skipped_while_fifty_one_resyncs() {
        let p = packets(2);
        let mut rx = receiver();
        rx.receive(10, &p[0].1);
        assert_eq!(rx.receive(61, &p[1].1).len(), 6);
        assert_eq!(rx.next_seq, Some(62));
        let mut rx = receiver();
        rx.receive(10, &p[0].1);
        assert_eq!(rx.receive(62, &p[1].1).len(), 1);
        assert_eq!(rx.next_seq, Some(63));
    }

    #[test]
    fn the_stream_stays_in_order_across_the_sequence_wrap() {
        let p = packets(4);
        let seqs = [u32::MAX - 1, u32::MAX, 0, 1];
        let mut rx = receiver();
        assert_eq!(rx.receive(seqs[0], &p[0].1).len(), 1);
        assert!(rx.receive(seqs[2], &p[2].1).is_empty(), "0 must wait for u32::MAX");
        assert_eq!(rx.receive(seqs[1], &p[1].1).len(), 2);
        assert_eq!(rx.receive(seqs[3], &p[3].1).len(), 1);
        assert_eq!(rx.next_seq, Some(2));
        assert!(rx.receive(u32::MAX, &p[1].1).is_empty(), "a packet from before the wrap is late");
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

#[test]
fn seq_diff_is_signed_and_survives_the_wrap() {
    assert_eq!(seq_diff(5, 3), 2);
    assert_eq!(seq_diff(3, 5), -2);
    assert_eq!(seq_diff(0, u32::MAX), 1);
    assert_eq!(seq_diff(u32::MAX, 0), -1);
    assert_eq!(seq_diff(1, u32::MAX - 1), 3);
}

#[test]
fn parse_packet_reads_the_sequence_little_endian() {
    assert_eq!(parse_packet(&[0x01, 0x02, 0x03, 0x04, 7, 8]), Some((0x0403_0201, &[7u8, 8][..])));
    assert!(parse_packet(&[]).is_none());
}

#[test]
fn peer_buffer_fade_in_lasts_exactly_the_fade_length() {
    let mut buf = primed_buffer(1.0);
    let mut out = vec![0.0; 480];
    buf.mix_into(&mut out);
    assert!(out[PEER_FADE_SAMPLES - 1] < 1.0);
    assert_eq!(out[PEER_FADE_SAMPLES], 1.0);
}

#[test]
fn a_call_voice_mixes_every_peer_buffer_of_its_channel() {
    let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
    let (events, _) = broadcast::channel(4);
    let sfx = Arc::new(SoundEffects::new(Arc::new(SoundHandler::new())));
    let channel = MeshVoiceChannel::new(runtime.handle().clone(), Uuid::new_v4(), RoomSpaceMap::default(), events, sfx);
    channel.peer_buffers.lock().unwrap().insert("a".into(), primed_buffer(0.25));
    channel.peer_buffers.lock().unwrap().insert("b".into(), primed_buffer(0.5));
    let mut out = vec![0.0; 480];
    CallVoiceSource(channel.clone()).mix_into(&mut out);
    assert_eq!(out[479], 0.75);
    assert_eq!(channel.buffered_sample_count("a"), Some(PEER_BUFFER_PRIME - 480));
    assert_eq!(channel.buffered_sample_count("c"), None);
}

mod mesh {
    use super::*;
    use crate::events::AppEvent;
    use crate::invite::{Invite, RelayInvite};
    use iroh::endpoint::presets;
    use iroh::protocol::Router;
    use iroh_docs::protocol::Docs;
    use iroh_gossip::Gossip;

    const WAIT: Duration = Duration::from_secs(20);

    pub(super) struct Local {
        _dir: tempfile::TempDir,
        pub(super) blobs: FsStore,
        pub(super) docs: Docs,
    }

    pub(super) async fn local() -> Result<Local> {
        let dir = tempfile::tempdir()?;
        let endpoint = Endpoint::builder(presets::Minimal).bind().await?;
        let gossip = Gossip::builder().spawn(endpoint.clone());
        let blobs = FsStore::load(dir.path().join("blobs")).await?;
        let docs = Docs::memory().spawn(endpoint, blobs.clone().into(), gossip).await?;
        Ok(Local { _dir: dir, blobs, docs })
    }

    pub(super) async fn space_of(local: &Local, members: &[String]) -> Result<Space> {
        let author = local.docs.author_create().await?;
        let space = Space::new(&local.docs, local.blobs.clone(), Uuid::new_v4(), author, members[0].clone(), "first".into(), "call").await?;
        for member in &members[1..] {
            add_member(local, &space, member).await?;
        }
        Ok(space)
    }

    pub(super) async fn add_member(local: &Local, space: &Space, endpoint_id: &str) -> Result<()> {
        let author = local.docs.author_create().await?;
        Space::from_invite(&local.docs, local.blobs.clone(), Invite::from_space(space).await?, author, endpoint_id.to_string(), "other").await?;
        Ok(())
    }

    pub(super) fn silent_sfx() -> Arc<SoundEffects> {
        let sound = SoundHandler::new();
        let _ = sound.set_output_device(Some("blabber-test-no-such-device".into()));
        Arc::new(SoundEffects::new(Arc::new(sound)))
    }

    pub(super) async fn endpoint() -> Result<Endpoint> {
        Ok(Endpoint::builder(presets::Minimal).bind().await?)
    }

    pub(super) struct Callee {
        pub(super) endpoint: Endpoint,
        _router: Router,
        pub(super) channel: MeshVoiceChannel,
        pub(super) events: broadcast::Receiver<AppEvent>,
        pub(super) space_id: Uuid,
        pub(super) room_id: Uuid,
        active_rooms: ActiveCallRooms,
        room_spaces: RoomSpaceMap,
        events_tx: broadcast::Sender<AppEvent>,
        sfx: Arc<SoundEffects>,
    }

    pub(super) async fn callee(space: Space, active: bool, sfx: Arc<SoundEffects>) -> Result<Callee> {
        callee_in(space, Uuid::new_v4(), active, sfx).await
    }

    pub(super) async fn callee_in(space: Space, room_id: Uuid, active: bool, sfx: Arc<SoundEffects>) -> Result<Callee> {
        callee_on(endpoint().await?, space, room_id, active, sfx)
    }

    pub(super) fn callee_on(endpoint: Endpoint, space: Space, room_id: Uuid, active: bool, sfx: Arc<SoundEffects>) -> Result<Callee> {
        let space_id = space.id();
        let registry = SpaceRegistry::default();
        registry.insert(space);
        let room_spaces: RoomSpaceMap = Arc::new(StdMutex::new(HashMap::from([(room_id, space_id)])));
        let (events_tx, events) = broadcast::channel(64);
        let channel = MeshVoiceChannel::new(tokio::runtime::Handle::current(), room_id, room_spaces.clone(), events_tx.clone(), sfx.clone());
        let active_rooms: ActiveCallRooms = Arc::default();
        let listed = if active { room_id } else { Uuid::new_v4() };
        active_rooms.lock().unwrap().insert(listed, channel.clone());
        let router = Router::builder(endpoint.clone())
            .accept(CALL_ROOM_ALPN, CallRoomProtocol::new(active_rooms.clone(), room_spaces.clone(), registry))
            .spawn();
        Ok(Callee { endpoint, _router: router, channel, events, space_id, room_id, active_rooms, room_spaces, events_tx, sfx })
    }

    impl Callee {
        pub(super) async fn dial(&self, from: &Endpoint) -> Result<Connection> {
            tokio::time::timeout(WAIT, dial_call_peer(from, self.room_id, self.endpoint.addr())).await?
        }

        pub(super) fn activate(&self) {
            self.active_rooms.lock().unwrap().insert(self.room_id, self.channel.clone());
        }

        pub(super) fn start_fresh_call(&mut self) {
            self.channel = MeshVoiceChannel::new(tokio::runtime::Handle::current(), self.room_id, self.room_spaces.clone(), self.events_tx.clone(), self.sfx.clone());
            self.activate();
        }

        pub(super) fn drain(&mut self) -> Vec<AppEvent> {
            std::iter::from_fn(|| self.events.try_recv().ok()).collect()
        }
    }

    pub(super) async fn until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + WAIT;
        while !done() {
            assert!(Instant::now() < deadline, "timed out waiting until {what}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    fn joined(events: &[AppEvent], peer: &str) -> usize {
        events.iter().filter(|e| matches!(e, AppEvent::NewCallParticipant { endpoint_id, .. } if endpoint_id == peer)).count()
    }

    fn left(events: &[AppEvent], peer: &str) -> usize {
        events.iter().filter(|e| matches!(e, AppEvent::CallParticipantLeft { endpoint_id, .. } if endpoint_id == peer)).count()
    }

    #[tokio::test]
    async fn a_member_is_accepted_once_and_a_redial_replaces_its_connection_quietly() -> Result<()> {
        let node = local().await?;
        let dialer = endpoint().await?;
        let me = dialer.id().to_string();
        let mut callee = callee(space_of(&node, &[me.clone()]).await?, true, silent_sfx()).await?;

        let first = callee.dial(&dialer).await?;
        assert_eq!(callee.channel.peer_ids(), [me.clone()]);
        let events = callee.drain();
        assert_eq!(joined(&events, &me), 1, "the first connection must be reported once: {events:?}");
        assert!(events.iter().any(|e| matches!(e, AppEvent::NewCallParticipant { space_id, room_id, .. } if *space_id == callee.space_id && *room_id == callee.room_id)));

        let second = callee.dial(&dialer).await?;
        until("the superseded connection is closed", || first.close_reason().is_some()).await;
        tokio::time::sleep(Duration::from_millis(500)).await;
        assert_eq!(callee.channel.connection_count(), 1, "the old connection's end removed the new one");
        assert_eq!(callee.channel.buffered_sample_count(&me), Some(0));
        assert!(second.close_reason().is_none());
        let events = callee.drain();
        assert_eq!(joined(&events, &me), 0, "a replaced connection is no new participant: {events:?}");
        assert_eq!(left(&events, &me), 0, "a replaced connection is no leave: {events:?}");

        second.close(0u32.into(), b"bye");
        until("the peer is gone", || callee.channel.connection_count() == 0).await;
        assert_eq!(callee.channel.buffered_sample_count(&me), None);
        let mut events = Vec::new();
        until("the leave is reported", || {
            events.extend(callee.drain());
            left(&events, &me) == 1
        }).await;
        Ok(())
    }

    #[tokio::test]
    async fn a_dial_into_an_ended_call_is_declined_and_leaves_nothing_behind() -> Result<()> {
        let node = local().await?;
        let dialer = endpoint().await?;
        let me = dialer.id().to_string();
        let mut callee = callee(space_of(&node, &[me.clone()]).await?, true, silent_sfx()).await?;
        callee.channel.close_all();
        assert!(callee.channel.is_closed());
        assert!(callee.dial(&dialer).await.is_err());
        assert_eq!(callee.channel.connection_count(), 0);
        assert_eq!(callee.channel.buffered_sample_count(&me), None);
        assert_eq!(joined(&callee.drain(), &me), 0);
        let ended = callee.channel.clone();
        callee.start_fresh_call();
        callee.dial(&dialer).await?;
        assert_eq!(callee.channel.peer_ids(), [me.clone()]);
        assert_eq!(ended.connection_count(), 0);
        Ok(())
    }

    #[tokio::test]
    async fn a_dial_for_a_room_that_is_not_active_is_declined_even_while_another_call_runs() -> Result<()> {
        let node = local().await?;
        let dialer = endpoint().await?;
        let callee = callee(space_of(&node, &[dialer.id().to_string()]).await?, false, silent_sfx()).await?;
        assert!(callee.dial(&dialer).await.is_err(), "an inactive room accepted a dial");
        assert_eq!(callee.channel.connection_count(), 0);
        callee.activate();
        callee.dial(&dialer).await?;
        assert_eq!(callee.channel.peer_ids(), [dialer.id().to_string()]);
        Ok(())
    }

    #[tokio::test]
    async fn a_dial_from_an_endpoint_that_is_no_member_or_only_a_relay_is_declined() -> Result<()> {
        let node = local().await?;
        let dialer = endpoint().await?;
        let someone = endpoint().await?.id().to_string();
        let space = space_of(&node, &[someone]).await?;
        let author = node.docs.author_create().await?;
        Space::from_relay_invite(&node.docs, node.blobs.clone(), RelayInvite::from_space(&space).await?, author, dialer.id().to_string(), "root").await?;
        assert!(space.list_members().await?.iter().any(|m| m.is_relay && m.endpoint_id == dialer.id().to_string()));
        let callee = callee(space.clone(), true, silent_sfx()).await?;
        assert!(callee.dial(&dialer).await.is_err(), "a non-member was let into the call");
        assert_eq!(callee.channel.connection_count(), 0);
        add_member(&node, &space, &dialer.id().to_string()).await?;
        callee.dial(&dialer).await?;
        assert_eq!(callee.channel.peer_ids(), [dialer.id().to_string()]);
        Ok(())
    }

    #[tokio::test]
    async fn a_member_whose_record_shows_up_during_the_grace_period_is_accepted() -> Result<()> {
        let node = local().await?;
        let dialer = endpoint().await?;
        let me = dialer.id().to_string();
        let someone = endpoint().await?.id().to_string();
        let space = space_of(&node, &[someone]).await?;
        let callee = callee(space.clone(), true, silent_sfx()).await?;
        let dial = callee.dial(&dialer);
        let late = async {
            tokio::time::sleep(Duration::from_secs(1)).await;
            add_member(&node, &space, &me).await
        };
        let (dialed, added) = tokio::join!(dial, late);
        added?;
        dialed?;
        assert_eq!(callee.channel.peer_ids(), [me]);
        Ok(())
    }

    #[tokio::test]
    async fn packets_go_out_to_every_peer_and_come_back_into_the_peer_buffer() -> Result<()> {
        let node = local().await?;
        let dialer = endpoint().await?;
        let me = dialer.id().to_string();
        let callee = callee(space_of(&node, &[me.clone()]).await?, true, silent_sfx()).await?;
        let connection = callee.dial(&dialer).await?;

        callee.channel.broadcast_packet(&[9, 8, 7, 6, 5]);
        let got = tokio::time::timeout(WAIT, connection.read_datagram()).await??;
        assert_eq!(&got[..], &[9, 8, 7, 6, 5]);

        #[cfg(feature = "audio")]
        {
            let mut encoder = VoiceEncoder::new()?;
            let packets = encoder.push(&vec![0.2; 4 * FRAME_SAMPLES]);
            connection.send_datagram(vec![1, 2, 3].into())?;
            for packet in packets {
                connection.send_datagram(packet.into())?;
            }
            until("the frames are in the peer buffer", || callee.channel.buffered_sample_count(&me) == Some(4 * FRAME_SAMPLES)).await;
        }
        Ok(())
    }

    #[tokio::test]
    async fn dropping_an_active_call_ends_its_channel() -> Result<()> {
        let (events, _) = broadcast::channel(4);
        let channel = MeshVoiceChannel::new(tokio::runtime::Handle::current(), Uuid::new_v4(), RoomSpaceMap::default(), events, silent_sfx());
        let sound = SoundHandler::new();
        let _ = sound.set_input_device(Some("blabber-test-no-such-device".into()));
        let _ = sound.set_output_device(Some("blabber-test-no-such-device".into()));
        let call = MeshActiveCall::start(channel.clone(), Arc::new(sound));
        assert!(!channel.is_closed());
        call.hang_up();
        assert!(channel.is_closed());
        Ok(())
    }

    #[test]
    fn a_connected_peer_is_reported_only_for_a_room_with_a_space() {
        let runtime = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let (room, space) = (Uuid::new_v4(), Uuid::new_v4());
        let (events, mut rx) = broadcast::channel(4);
        let unmapped = MeshVoiceChannel::new(runtime.handle().clone(), room, RoomSpaceMap::default(), events.clone(), silent_sfx());
        unmapped.peer_connected("peer".into());
        assert!(rx.try_recv().is_err());
        let rooms: RoomSpaceMap = Arc::new(StdMutex::new(HashMap::from([(room, space)])));
        let mapped = MeshVoiceChannel::new(runtime.handle().clone(), room, rooms, events, silent_sfx());
        mapped.peer_connected("peer".into());
        match rx.try_recv() {
            Ok(AppEvent::NewCallParticipant { space_id, room_id, endpoint_id }) => {
                assert_eq!((space_id, room_id, endpoint_id.as_str()), (space, room, "peer"));
            }
            other => panic!("expected a new participant, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_reconciler_dials_active_members_drops_non_members_and_stops_with_the_call() -> Result<()> {
        let node = local().await?;
        let lookup = iroh::address_lookup::memory::MemoryLookup::new();
        let mut pair = [
            Endpoint::builder(presets::Minimal).address_lookup(lookup.clone()).bind().await?,
            Endpoint::builder(presets::Minimal).address_lookup(lookup.clone()).bind().await?,
        ];
        pair.sort_by_key(|e| e.id().to_string());
        let [small, big] = pair;
        lookup.add_endpoint_info(big.addr());
        let (small_id, big_id) = (small.id().to_string(), big.id().to_string());
        let space = space_of(&node, &[small_id.clone(), big_id.clone()]).await?;
        let room = CallRoom::new(&node.docs, "call", Some(Arc::new(zeroize::Zeroizing::new([3; 32])))).await?;
        room.set_membership(node.docs.author_create().await?, big_id.clone(), true).await?;
        let big_side = callee_on(big, space.clone(), room.id, true, silent_sfx())?;

        let rooms: RoomSpaceMap = Arc::new(StdMutex::new(HashMap::from([(room.id, space.id())])));
        let (events, mut rx) = broadcast::channel(64);
        let channel = MeshVoiceChannel::new(tokio::runtime::Handle::current(), room.id, rooms, events, silent_sfx());
        let task = spawn_mesh_reconciler(small.clone(), node.blobs.clone(), space.clone(), room.clone(), channel.clone());
        let big_id = big_side.endpoint.id().to_string();
        until("the reconciler connects to the active member", || channel.connection_for(&big_id).is_some()).await;
        let mut seen = Vec::new();
        until("the new participant is reported", || {
            seen.extend(std::iter::from_fn(|| rx.try_recv().ok()));
            joined(&seen, &big_id) == 1
        }).await;

        let elsewhere = callee(space_of(&node, &[small_id.clone()]).await?, true, silent_sfx()).await?;
        let stranger_id = elsewhere.endpoint.id().to_string();
        let connection = elsewhere.dial(&small).await?;
        assert_eq!(channel.add_peer(stranger_id.clone(), connection), AddPeer::New);
        until("the reconciler drops the non-member", || channel.connection_for(&stranger_id).is_none()).await;
        assert!(channel.connection_for(&big_id).is_some());

        channel.close_all();
        tokio::time::timeout(WAIT, task).await.expect("the reconciler kept running after the call ended")?;
        Ok(())
    }

    #[cfg(feature = "ios-voice")]
    #[tokio::test]
    async fn a_native_call_renders_every_peer_and_sends_nothing_while_muted() -> Result<()> {
        let node = local().await?;
        let dialer = endpoint().await?;
        let callee = callee(space_of(&node, &[dialer.id().to_string()]).await?, true, silent_sfx()).await?;
        let connection = callee.dial(&dialer).await?;
        let sound = Arc::new(SoundHandler::new());
        let call = IosActiveCall::start(callee.channel.clone(), sound.clone())?;
        assert_eq!(call.room_id(), callee.room_id);

        sound.set_muted(true);
        call.push_capture(&vec![0.2; FRAME_SAMPLES]);
        callee.channel.broadcast_packet(&[0xff; 5]);
        let first = tokio::time::timeout(WAIT, connection.read_datagram()).await??;
        assert_eq!(&first[..], &[0xff; 5], "a muted call sent audio");
        sound.set_muted(false);
        call.push_capture(&vec![0.2; FRAME_SAMPLES / 2]);
        call.push_capture(&vec![0.2; FRAME_SAMPLES / 2]);
        let voice = tokio::time::timeout(WAIT, connection.read_datagram()).await??;
        assert_eq!(parse_packet(&voice).map(|(seq, _)| seq), Some(0));

        callee.channel.peer_buffers.lock().unwrap().insert("a".into(), primed_buffer(0.25));
        callee.channel.peer_buffers.lock().unwrap().insert("b".into(), primed_buffer(0.5));
        let mut out = vec![9.0; 480];
        call.render_playback(&mut out);
        assert_eq!(out[0], 0.0);
        assert_eq!(out[479], 0.75);

        call.hang_up();
        assert!(callee.channel.is_closed());
        until("the peer sees the hang-up", || connection.close_reason().is_some()).await;
        Ok(())
    }

    #[cfg(not(feature = "audio"))]
    mod sounds {
        use super::*;

        fn recording() -> (Arc<SoundEffects>, Arc<StdMutex<Vec<String>>>) {
            let played = Arc::new(StdMutex::new(Vec::new()));
            let sound = SoundHandler::new();
            let log = played.clone();
            sound.set_effect_hook(Some(Arc::new(move |name: &str| log.lock().unwrap().push(name.to_string()))));
            (Arc::new(SoundEffects::new(Arc::new(sound))), played)
        }

        fn count(played: &StdMutex<Vec<String>>, name: &str) -> usize {
            played.lock().unwrap().iter().filter(|p| *p == name).count()
        }

        #[tokio::test]
        async fn joins_and_real_leaves_play_their_sound_while_a_redial_and_an_own_hang_up_stay_silent() -> Result<()> {
            let node = local().await?;
            let dialer = endpoint().await?;
            let (sfx, played) = recording();
            let callee = callee(space_of(&node, &[dialer.id().to_string()]).await?, true, sfx).await?;

            let first = callee.dial(&dialer).await?;
            assert_eq!(count(&played, "call-join"), 1);
            let second = callee.dial(&dialer).await?;
            until("the superseded connection is closed", || first.close_reason().is_some()).await;
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert_eq!(count(&played, "call-join"), 1, "a redial played the join sound");
            assert_eq!(count(&played, "call-leave"), 0, "a redial played the leave sound");

            second.close(0u32.into(), b"bye");
            until("the leave sound plays", || count(&played, "call-leave") == 1).await;

            let third = callee.dial(&dialer).await?;
            assert_eq!(count(&played, "call-join"), 2);
            callee.channel.close_all();
            until("the hung-up connection is closed", || third.close_reason().is_some()).await;
            tokio::time::sleep(Duration::from_millis(500)).await;
            assert_eq!(count(&played, "call-leave"), 1, "our own hang-up played the leave sound");
            Ok(())
        }
    }
}
