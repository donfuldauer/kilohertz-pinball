//! Regression for #12. Reorder real full-state packets from the encoder.
use pin_audio::telemetry::{
    DatagramBatch, TelemetryEncoder, TelemetryKind, TelemetryState, decode_datagram,
};

fn lamp_packet(encoder: &mut TelemetryEncoder, tick: u64, on: bool) -> Vec<u8> {
    let mut batch = DatagramBatch::new();
    let mut state = TelemetryState::new();
    state.lamps[0] = if on { 1.0 } else { 0.0 };
    encoder.encode_tick(tick, &state, &[], &mut batch);
    // Lamps start after 256 switches and 256 coils.
    batch.get(512 / 180).unwrap().to_vec()
}

#[test]
fn delayed_v1_full_state_is_identical_to_a_real_restart() {
    let mut sender = TelemetryEncoder::new();
    let delayed = lamp_packet(&mut sender, 0, false);
    let current = lamp_packet(&mut sender, 1000, true);
    let restarted = lamp_packet(&mut TelemetryEncoder::new(), 0, false);
    assert_eq!(restarted, delayed);
    // Protocol v1 §6 accepts lower full ticks as a restart. A listener
    // following that rule rolls the lamp back even though it is still on.
    let mut values = Vec::new();
    for packet in [current, delayed] {
        let (header, entries) = decode_datagram(&packet).unwrap();
        assert!(header.is_full_state());
        let lamp = entries
            .into_iter()
            .find(|e| e.kind == TelemetryKind::Lamp && e.id == 0)
            .unwrap();
        values.push((header.tick, lamp.value));
    }
    assert_eq!(values, [(1000, 1.0), (0, 0.0)]);
}

#[test]
fn v2_identifies_every_chunk_and_separates_rewinds_from_resends() {
    use pin_audio::telemetry::{MAX_DATAGRAM_LEN_V2, decode_datagram_v2};
    let mut enc = TelemetryEncoder::with_session_id(u64::MAX);
    let mut batch = DatagramBatch::new();
    let mut state = TelemetryState::new();
    for (tick, id) in [(0, u64::MAX), (1000, u64::MAX), (1001, u64::MAX), (0, 0)] {
        if tick == 1001 {
            enc.force_full_state();
        }
        enc.encode_tick(tick, &state, &[], &mut batch);
        assert_eq!(batch.len(), 5);
        assert_eq!(batch.get(0).unwrap().len(), MAX_DATAGRAM_LEN_V2);
        for packet in &batch {
            let (h, entries) = decode_datagram_v2(packet).unwrap();
            assert_eq!((h.session_id, h.header.tick), (id, tick));
            assert!(h.header.is_full_state());
            assert_eq!(entries.len(), usize::from(h.header.entry_count));
            assert!(decode_datagram(packet).is_err());
        }
    }
    state.lamps[0] = 1.0;
    enc.encode_tick(1, &state, &[], &mut batch);
    let (h, entries) = decode_datagram_v2(batch.get(0).unwrap()).unwrap();
    assert_eq!(h.session_id, 0);
    assert!(!h.header.is_full_state());
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].value, 1.0);
}
