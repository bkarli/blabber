use super::*;

fn tone(frames: usize, amplitude: impl Fn(usize) -> f32) -> Vec<f32> {
    (0..frames * FRAME_SAMPLES)
        .map(|i| amplitude(i / FRAME_SAMPLES) * (i as f32 * 2.0 * std::f32::consts::PI * 300.0 / SAMPLE_RATE as f32).sin())
        .collect()
}

fn rms(samples: &[f32]) -> f32 {
    (samples.iter().map(|s| s * s).sum::<f32>() / samples.len() as f32).sqrt()
}

fn seq(packet: &[u8]) -> u32 {
    u32::from_le_bytes(packet[..SEQ_HEADER_LEN].try_into().unwrap())
}

fn payload(packet: &[u8]) -> &[u8] {
    &packet[SEQ_HEADER_LEN..]
}

#[test]
fn samples_are_buffered_until_a_whole_frame_is_there() {
    let mut encoder = VoiceEncoder::new().unwrap();
    let samples = tone(4, |_| 0.3);
    assert!(encoder.push(&samples[..FRAME_SAMPLES - 1]).is_empty());
    assert_eq!(encoder.push(&samples[FRAME_SAMPLES - 1..FRAME_SAMPLES]).len(), 1);
    assert_eq!(encoder.push(&samples[FRAME_SAMPLES..3 * FRAME_SAMPLES + 10]).len(), 2);
    assert_eq!(encoder.push(&samples[3 * FRAME_SAMPLES + 10..4 * FRAME_SAMPLES - 1]).len(), 0);
    assert_eq!(encoder.push(&samples[4 * FRAME_SAMPLES - 1..]).len(), 1);
}

#[test]
fn every_packet_starts_with_its_little_endian_sequence_number() {
    let mut encoder = VoiceEncoder::new().unwrap();
    let samples = tone(5, |_| 0.3);
    let mut packets = encoder.push(&samples[..2 * FRAME_SAMPLES]);
    packets.extend(encoder.push(&samples[2 * FRAME_SAMPLES..]));
    assert_eq!(packets.iter().map(|p| seq(p)).collect::<Vec<_>>(), [0, 1, 2, 3, 4]);
    for packet in &packets {
        assert!(packet.len() > SEQ_HEADER_LEN);
        assert!(packet.len() <= SEQ_HEADER_LEN + MAX_PACKET_BYTES);
    }
    assert_eq!(packets[1][..SEQ_HEADER_LEN], [1, 0, 0, 0]);
}

#[test]
fn a_decoded_frame_has_the_frame_length_and_the_input_level() {
    let samples = tone(30, |_| 0.4);
    let packets = VoiceEncoder::new().unwrap().push(&samples);
    assert_eq!(packets.len(), 30);
    let mut decoder = VoiceDecoder::new().unwrap();
    let decoded: Vec<Vec<f32>> = packets.iter().map(|p| decoder.decode(payload(p)).unwrap()).collect();
    assert!(decoded.iter().all(|frame| frame.len() == FRAME_SAMPLES));
    let bytes: usize = packets[10..].iter().map(|p| payload(p).len()).sum();
    let bitrate = bytes as f32 * 8.0 / (20.0 * FRAME_SAMPLES as f32 / SAMPLE_RATE as f32);
    assert!((bitrate / BITRATE_BPS as f32 - 1.0).abs() < 0.25, "encoded at {bitrate} bit/s");
    let level = rms(&decoded[10..].concat());
    let input = rms(&samples[10 * FRAME_SAMPLES..]);
    assert!((level / input - 1.0).abs() < 0.2, "decoded {level}, input {input}");
}

#[test]
fn a_lost_frame_is_rebuilt_from_the_next_packet_and_otherwise_concealed() {
    let loud = 20;
    let samples = tone(30, |frame| if frame == loud { 0.5 } else { 0.02 });
    let packets = VoiceEncoder::new().unwrap().push(&samples);
    let mut decoder = VoiceDecoder::new().unwrap();
    for packet in &packets[..loud] {
        decoder.decode(payload(packet)).unwrap();
    }
    let rebuilt = decoder.decode_fec(payload(&packets[loud + 1])).unwrap();
    assert_eq!(rebuilt.len(), FRAME_SAMPLES);
    let original = rms(&samples[loud * FRAME_SAMPLES..(loud + 1) * FRAME_SAMPLES]);
    assert!(rms(&rebuilt) > original * 0.3, "rebuilt {} of {original}", rms(&rebuilt));

    let mut concealing = VoiceDecoder::new().unwrap();
    for packet in &packets[..loud] {
        concealing.decode(payload(packet)).unwrap();
    }
    let concealed = concealing.conceal().unwrap();
    assert_eq!(concealed.len(), FRAME_SAMPLES);
    assert!(rms(&concealed) < original * 0.3, "concealed {} of {original}", rms(&concealed));
}

#[test]
fn a_packet_is_the_sequence_followed_by_exactly_what_opus_encodes_for_the_frame() {
    let samples = tone(6, |frame| 0.1 + 0.05 * frame as f32);
    let packets = VoiceEncoder::new().unwrap().push(&samples);
    let mut raw = Encoder::new(SAMPLE_RATE, Channels::Mono, Application::Voip).unwrap();
    raw.set_bitrate(Bitrate::Bits(BITRATE_BPS)).unwrap();
    raw.set_inband_fec(true).unwrap();
    raw.set_packet_loss_perc(EXPECTED_LOSS_PERCENT).unwrap();
    assert_eq!(packets.len(), 6);
    for (i, (packet, frame)) in packets.iter().zip(samples.chunks(FRAME_SAMPLES)).enumerate() {
        let mut expected = (i as u32).to_le_bytes().to_vec();
        expected.extend(raw.encode_vec_float(frame, MAX_PACKET_BYTES).unwrap());
        assert_eq!(packet, &expected, "packet {i}");
    }
}

#[test]
fn the_sequence_number_wraps_around() {
    let mut encoder = VoiceEncoder::new().unwrap();
    encoder.seq = u32::MAX;
    let packets = encoder.push(&tone(2, |_| 0.3));
    assert_eq!(packets.iter().map(|p| seq(p)).collect::<Vec<_>>(), [u32::MAX, 0]);
}

#[test]
fn a_malformed_payload_is_an_error() {
    let mut decoder = VoiceDecoder::new().unwrap();
    assert!(decoder.decode(&[0xff]).is_err());
}
