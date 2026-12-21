//! KP-245. Black-box replay, session ordering and fail-off tests. No real HID traffic.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::cell::RefCell;
use std::io;
use std::net::UdpSocket;
use std::rc::Rc;
use std::time::{Duration, Instant};

use arrayvec::ArrayVec;
use pin_app::dof::{DofSourceKind, ResolvedDofMap};
use pin_app::feedback::{
    Binding, HARDWARE_STATUS, Mapper, Outcome, RelayBank, Transport, Update, connect,
    relay_channels,
};
use pin_core::schema::table::{DofElementType, DofElementType::*, TableManifest};
use pin_core::telemetry::FLAG_FULL_STATE;
use proptest::prelude::*;

const TABLE: &str = include_str!("../../../tools/dof_bridge/tests/fixtures/table.toml");
const CLEAN: &[u8] = include_bytes!("../../../tools/dof_bridge/tests/fixtures/clean.datagrams.bin");
const FAULTY: &[u8] =
    include_bytes!("../../../tools/dof_bridge/tests/fixtures/faulty.datagrams.bin");

fn fixture() -> ResolvedDofMap {
    let table = TableManifest::from_toml_str(TABLE).unwrap();
    ResolvedDofMap::resolve(&table).unwrap().unwrap()
}

fn update(element_type: DofElementType, number: u16, value: u8) -> Update {
    Update {
        element_type,
        number,
        value,
    }
}

fn records(mut bytes: &[u8]) -> Vec<&[u8]> {
    let mut packets = Vec::new();
    while !bytes.is_empty() {
        let size = u32::from_le_bytes(bytes[..4].try_into().unwrap()) as usize;
        let (packet, tail) = bytes[4..].split_at(size);
        packets.push(packet);
        bytes = tail;
    }
    packets
}

type Row = (usize, Update);

fn expected(text: &str) -> Vec<Row> {
    let mut lines = text.lines();
    assert!(lines.next().unwrap().starts_with('#'));
    lines
        .map(|line| {
            let mut fields = line.split(' ');
            let index = fields.next().unwrap().parse().unwrap();
            let kind = match fields.next().unwrap() {
                "S" => S,
                "W" => W,
                "L" => L,
                "G" => G,
                "E" => E,
                other => panic!("unknown DOF element {other:?}"),
            };
            let number = fields.next().unwrap().parse().unwrap();
            let value = fields.next().unwrap().parse().unwrap();
            assert_eq!(line, format!("{index} {kind:?} {number} {value}"));
            (index, update(kind, number, value))
        })
        .collect()
}

fn loopback() -> (UdpSocket, UdpSocket) {
    let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
    let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
    tx.connect(rx.local_addr().unwrap()).unwrap();
    rx.connect(tx.local_addr().unwrap()).unwrap();
    (tx, rx)
}

fn replay(
    map: &ResolvedDofMap,
    packets: &[&[u8]],
    oracle: &[Row],
    faulty: bool,
    udp: Option<&(UdpSocket, UdpSocket)>,
) -> Duration {
    let mut mapper = Mapper::new(map).unwrap();
    let mut mock = ArrayVec::<Row, 570>::new();
    let mut buf = [0; 1465];
    let (mut rejected, mut stale) = (0, 0);
    let mut maximum = Duration::ZERO;
    for (index, &record) in packets.iter().enumerate() {
        let (packet, arrived) = if let Some((tx, rx)) = udp {
            assert_eq!(tx.send(record).unwrap(), record.len());
            let len = rx.recv(&mut buf).unwrap();
            let arrived = Instant::now();
            (&buf[..len], arrived)
        } else {
            (record, Instant::now())
        };
        let outcome = mapper.process(packet, |change| {
            let latency = arrived.elapsed();
            maximum = maximum.max(latency);
            mock.push((index, change));
        });
        assert_eq!(packet, record, "record {index}");
        match outcome {
            Outcome::Applied => {}
            Outcome::Rejected => rejected += 1,
            Outcome::Stale => stale += 1,
        }
    }
    assert_eq!(mock.as_slice(), oracle);
    assert_eq!(rejected, if faulty { 49 } else { 0 });
    assert_eq!(stale > 0, faulty);
    maximum
}

/// KP-245. Gate every row including record index. Report the best of five
/// complete p100s for the 2 ms release budget without a wall-clock assertion (R6).
#[test]
fn recorded_updates_are_exact_direct_and_over_loopback() {
    let map = fixture();
    let clean = include_str!("../../../tools/dof_bridge/tests/fixtures/clean.expected.txt");
    let faulty = include_str!("../../../tools/dof_bridge/tests/fixtures/faulty.expected.txt");
    for (stream, data, text, count, rows) in [
        ("clean", CLEAN, clean, 3217, 373),
        ("faulty", FAULTY, faulty, 2799, 570),
    ] {
        let packets = records(data);
        let oracle = expected(text);
        assert_eq!(packets.len(), count);
        assert_eq!(oracle.len(), rows);
        assert!(oracle.iter().any(|&(_, row)| row == update(S, 60, 178)));
        for (mode, udp) in [("direct", None), ("loopback", Some(loopback()))] {
            let run = || replay(&map, &packets, &oracle, stream == "faulty", udp.as_ref());
            run(); // warm caches, validating the entire replay too
            let samples: [u128; 5] = std::array::from_fn(|_| run().as_nanos());
            let best = samples.iter().min().unwrap();
            println!("KP-245 {stream} {mode}, p100 ns {samples:?}, best {best} ns");
        }
    }
}

// Construct bytes directly from the wire layout, including illegal kinds and
// arbitrary float bits that a conforming sender would never emit.
type Entry = (u8, u16, f32);

fn packet(session: Option<u64>, tick: u64, full: bool, entries: &[Entry]) -> Vec<u8> {
    let mut bytes = b"PNTL".to_vec();
    bytes.push(if session.is_some() { 2 } else { 1 });
    bytes.push(if full { FLAG_FULL_STATE } else { 0 });
    bytes.extend(u16::try_from(entries.len()).unwrap().to_le_bytes());
    bytes.extend(tick.to_le_bytes());
    if let Some(session) = session {
        bytes.extend(session.to_le_bytes());
    }
    for &(kind, id, value) in entries {
        bytes.extend([kind, 0]);
        bytes.extend(id.to_le_bytes());
        bytes.extend(value.to_le_bytes());
    }
    bytes
}

fn check(mapper: &mut Mapper, data: &[u8], outcome: Outcome, want: &[Update]) {
    let mut got = Vec::new();
    let actual = mapper.process(data, |change| got.push(change));
    assert_eq!((actual, got.as_slice()), (outcome, want));
}

fn applied(mapper: &mut Mapper, data: &[u8], want: &[Update]) {
    check(mapper, data, Outcome::Applied, want);
}

fn stale(mapper: &mut Mapper, data: &[u8]) {
    check(mapper, data, Outcome::Stale, &[]);
}

#[test]
fn first_full_chunks_force_once_even_after_deltas_and_keep_fanout_in_map_order() {
    let mut mapper = Mapper::new(&fixture()).unwrap();
    let coil = (1, 12, 0.0);
    let switch = (0, 21, 1.0);
    let fanout = [update(S, 10, 0), update(E, 200, 0)];
    let on = update(W, 21, 1);
    applied(
        &mut mapper,
        &packet(None, 50, false, &[switch, coil]),
        &[on, fanout[0], fanout[1]],
    );
    for (entry, want) in [(coil, fanout.as_slice()), (switch, &[on][..])] {
        let chunk = packet(None, 10, true, &[entry]);
        applied(&mut mapper, &chunk, want);
        applied(&mut mapper, &chunk, &[]);
    }
    applied(
        &mut mapper,
        &packet(None, 10, false, &[(1, 12, 1.0)]),
        &[update(S, 10, 1), update(E, 200, 1)],
    );
    stale(&mut mapper, &packet(None, 9, false, &[coil]));
    applied(&mut mapper, &packet(None, 11, true, &[switch]), &[]);
    stale(&mut mapper, &packet(None, 10, false, &[coil]));
}

#[test]
fn v1_restarts_below_last_full_or_at_least_100_ticks_behind_peak() {
    for (tick, restart) in [(301, false), (300, true)] {
        let mut mapper = Mapper::new(&fixture()).unwrap();
        let coil = (1, 1, 1.0);
        let on = update(S, 1, 1);
        applied(&mut mapper, &packet(None, 100, true, &[coil]), &[on]);
        applied(&mut mapper, &packet(None, 400, false, &[coil]), &[]);
        applied(
            &mut mapper,
            &packet(None, 250, false, &[(0, 21, 0.0)]),
            &[update(W, 21, 0)],
        );
        let want = [on];
        applied(
            &mut mapper,
            &packet(None, tick, true, &[coil]),
            if restart { &want } else { &[] },
        );
    }
    let mut mapper = Mapper::new(&fixture()).unwrap();
    let entry = (2, 40, 1.0);
    for tick in [100, 99] {
        applied(
            &mut mapper,
            &packet(None, tick, true, &[entry]),
            &[update(L, 40, 255)],
        );
    }
}

#[test]
fn v2_requires_full_orders_generations_modulo_u64_and_never_downgrades() {
    let mut mapper = Mapper::new(&fixture()).unwrap();
    let full = |session, value| packet(session, 10, true, &[(1, 1, value)]);
    let delta = |session| packet(session, 11, false, &[(1, 1, 0.0)]);
    let on = [update(S, 1, 1)];
    let last = u64::MAX;
    let half = 1_u64 << 63;
    stale(&mut mapper, &delta(Some(last)));
    applied(&mut mapper, &full(None, 1.0), &on);
    applied(&mut mapper, &full(Some(last), 1.0), &on);
    for session in [None, Some(last - 1), Some(last.wrapping_add(half))] {
        stale(&mut mapper, &full(session, 0.0));
        stale(&mut mapper, &delta(session));
    }
    stale(&mut mapper, &delta(Some(0)));
    applied(&mut mapper, &delta(Some(last)), &[update(S, 1, 0)]);
    applied(&mut mapper, &full(Some(0), 1.0), &on);
    stale(&mut mapper, &full(Some(last), 0.0));
    stale(&mut mapper, &full(Some(half), 0.0));
    applied(&mut mapper, &full(Some(half - 1), 1.0), &on);
    applied(&mut mapper, &full(Some(half - 1), 1.0), &[]);
}

#[test]
fn v2_resync_preserves_newer_sources_and_advances_the_full_tick() {
    let mut mapper = Mapper::new(&fixture()).unwrap();
    let data = |tick, full, entries: &[Entry]| packet(Some(7), tick, full, entries);
    let off = (0, 21, 0.0);
    let on = (0, 21, 1.0);
    let light = (2, 41, 0.5);
    applied(&mut mapper, &data(5, true, &[off]), &[update(W, 21, 0)]);
    applied(&mut mapper, &data(5, true, &[light]), &[update(L, 41, 128)]);
    applied(&mut mapper, &data(500, false, &[on]), &[update(W, 21, 1)]);
    applied(&mut mapper, &data(10, true, &[off, light]), &[]);
    for full in [true, false] {
        stale(&mut mapper, &data(9, full, &[(2, 40, 1.0)]));
    }
    applied(&mut mapper, &data(499, false, &[off]), &[]);
    applied(
        &mut mapper,
        &data(499, false, &[off, (2, 41, 0.0)]),
        &[update(L, 41, 0)],
    );
    applied(&mut mapper, &data(500, false, &[off]), &[update(W, 21, 0)]);
}

#[test]
fn malformed_tail_cannot_publish_a_prefix_or_advance_ticks_or_generation() {
    for session in [None, Some(7)] {
        let mut mapper = Mapper::new(&fixture()).unwrap();
        let coil = (1, 1, 1.0);
        applied(
            &mut mapper,
            &packet(session, 1, true, &[(1, 1, 0.0)]),
            &[update(S, 1, 0)],
        );
        let next = session.map(|id| id + 1);
        let valid = packet(next, 900, true, &[coil, (0, 21, 1.0)]);
        let mut bad_magic = valid.clone();
        bad_magic[0] = 0;
        let mut bad_version = valid.clone();
        bad_version[4] = 3;
        let mut extra = valid.clone();
        extra.push(0);
        for bad in [
            bad_magic,
            bad_version,
            extra,
            valid[..valid.len() - 1].to_vec(),
            packet(next, 900, true, &[coil, (6, 0, 0.0)]),
            packet(next, 900, true, &[coil; 181]),
        ] {
            check(&mut mapper, &bad, Outcome::Rejected, &[]);
        }
        applied(
            &mut mapper,
            &packet(session, 2, false, &[coil]),
            &[update(S, 1, 1)],
        );
    }
}

#[test]
fn validate_source_ids_not_target_numbers_and_ignore_unmapped_inputs() {
    let mut map = fixture();
    let mut entry = map.entries[0].clone();
    map.entries.clear();
    let data = packet(None, 0, false, &[(1, 1, 1.0)]);
    applied(&mut Mapper::new(&map).unwrap(), &data, &[]);
    entry.number = u16::MAX;
    for (source, max) in [
        (DofSourceKind::Switch, 255),
        (DofSourceKind::Coil, 255),
        (DofSourceKind::Lamp, 255),
        (DofSourceKind::Gi, 31),
    ] {
        entry.source = source;
        for bad in [max + 1, u16::MAX] {
            entry.id = bad;
            map.entries = vec![entry.clone()];
            assert!(Mapper::new(&map).is_err());
        }
        entry.id = max;
        map.entries = vec![entry.clone()];
        let mut mapper = Mapper::new(&map).unwrap();
        let kind = source.telemetry_kind();
        let data = packet(
            None,
            1,
            true,
            &[
                (4, max, 1.0),
                (5, max, 1.0),
                (kind, max - 1, 1.0),
                (kind, max + 1, 1.0),
                (kind, u16::MAX, 1.0),
                (kind, max, 1.0),
            ],
        );
        applied(
            &mut mapper,
            &data,
            &[update(S, u16::MAX, if kind < 2 { 1 } else { 255 })],
        );
    }
}

fn levels(value: f32, binary: u8, intensity: u8) {
    let data = packet(
        None,
        0,
        true,
        &[(2, 60, value), (3, 2, value), (1, 1, value), (0, 21, value)],
    );
    applied(
        &mut Mapper::new(&fixture()).unwrap(),
        &data,
        &[
            update(S, 60, intensity),
            update(G, 2, intensity),
            update(S, 1, binary),
            update(W, 21, binary),
        ],
    );
}

#[test]
fn source_kind_controls_threshold_clamp_and_rounding_even_for_lamp_to_s() {
    levels(0.5, 1, 128);
    levels(0.5_f32.next_down(), 0, 127);
    levels(0.7, 1, 178); // widening before scaling matters here
    levels(f32::NEG_INFINITY, 0, 0);
    levels(f32::INFINITY, 1, 255);
    levels(f32::NAN, 0, 0);
    levels(-0.0, 0, 0);
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        failure_persistence: None,
        rng_seed: proptest::test_runner::RngSeed::Fixed(542),
        ..ProptestConfig::default()
    })]

    #[test]
    fn conversion_for_arbitrary_f32_bits(bits in any::<u32>()) {
        let value = f32::from_bits(bits);
        // Saturating float-to-u8 casts give 0 for NaN and negatives.
        levels(value, u8::from(value >= 0.5), (f64::from(value) * 255.0 + 0.5) as u8);
    }

    #[test]
    fn bounded_random_packets_and_random_entry_bodies_never_panic(
        bytes in prop::collection::vec(any::<u8>(), 0..=1536),
        session in any::<Option<u64>>(),
    ) {
        let mut mapper = Mapper::new(&fixture()).unwrap();
        let mut framed = packet(session, 1, true, &[]);
        let count = bytes.len().min(1440) / 8;
        framed[6..8].copy_from_slice(&(count as u16).to_le_bytes());
        framed.extend_from_slice(&bytes[..8 * count]);
        for data in [bytes, framed] {
            let mut emitted = 0;
            let outcome = mapper.process(&data, |_| emitted += 1);
            if outcome != Outcome::Applied {
                prop_assert_eq!(emitted, 0);
            }
        }
    }
}

#[test]
fn shared_vid_pid_require_exact_descriptors_and_hardware_remains_unverified() {
    assert_eq!(HARDWARE_STATUS, "unverified on hardware");
    let (vendor, product) = (0x16c0, 0x05df);
    let manufacturer = "www.dcttech.com";
    for count in [1, 2, 4, 8] {
        let name = format!("USBRelay{count}");
        assert_eq!(
            relay_channels(vendor, product, manufacturer, &name),
            Some(count)
        );
    }
    for name in [
        "",
        "USBRelay",
        "usbrelay1",
        "USBRelay0",
        "USBRelay3",
        "USBRelay01",
        "USBRelay16",
        "USBRelay1 ",
        "USBRelay1\0x",
    ] {
        assert_eq!(relay_channels(vendor, product, manufacturer, name), None);
    }
    for maker in [
        "",
        "WWW.DCTTECH.COM",
        "www.dcttech.com ",
        "www.dcttech.com\0x",
    ] {
        assert_eq!(relay_channels(vendor, product, maker, "USBRelay1"), None);
    }
    assert_eq!(relay_channels(0, product, manufacturer, "USBRelay1"), None);
    assert_eq!(relay_channels(vendor, 0, manufacturer, "USBRelay1"), None);
}

const FLASHER: Binding = Binding {
    element_type: S,
    number: 60,
    channel: 4,
};
const GI: Binding = Binding {
    element_type: G,
    number: 1,
    channel: 2,
};

#[test]
fn missing_opt_in_map_or_bindings_never_create_a_device() {
    let map = fixture();
    assert!(connect(false, Some(&map), &[FLASHER]).unwrap().is_none());
    assert!(connect(true, None, &[FLASHER]).unwrap().is_none());
    assert!(connect(true, Some(&map), &[]).unwrap().is_none());
}

type Report = [u8; 9];

fn on(channel: u8) -> Report {
    [0, 0xff, channel, 0, 0, 0, 0, 0, 0]
}

fn off(channel: u8) -> Report {
    [0, 0xfd, channel, 0, 0, 0, 0, 0, 0]
}

#[derive(Default, Clone)]
struct Mock {
    writes: Rc<RefCell<Vec<Report>>>,
    fail_at: &'static [usize],
}

impl Transport for Mock {
    fn write(&mut self, report: &Report) -> io::Result<()> {
        let mut log = self.writes.borrow_mut();
        log.push(*report);
        if self.fail_at.contains(&log.len()) {
            return Err(io::Error::other("injected write failure"));
        }
        Ok(())
    }
}

impl Mock {
    fn expect(&self, want: &[Report]) {
        assert_eq!(self.writes.borrow().as_slice(), want);
    }
}

#[test]
fn invalid_capacity_channel_or_duplicate_binding_fails_before_any_io() {
    let device = Mock::default();
    for channels in [0, 3, 5, 6, 7, 9, 255] {
        assert!(RelayBank::new(device.clone(), channels, &[Binding { channel: 1, ..GI }]).is_err());
    }
    for bindings in [
        vec![],
        vec![Binding { channel: 0, ..GI }],
        vec![Binding { channel: 5, ..GI }],
        vec![FLASHER, Binding { channel: 4, ..GI }],
        vec![
            FLASHER,
            Binding {
                channel: 1,
                ..FLASHER
            },
        ],
    ] {
        assert!(RelayBank::new(device.clone(), 4, &bindings).is_err());
    }
    device.expect(&[]);
    for channels in [1, 2, 4, 8] {
        let device = Mock::default();
        drop(
            RelayBank::new(
                device.clone(),
                channels,
                &[Binding {
                    channel: channels,
                    ..GI
                }],
            )
            .unwrap(),
        );
        device.expect(&[off(channels), off(channels)]);
    }
}

const fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

#[test]
fn recorded_telemetry_reaches_only_locally_bound_type_number_pairs_as_exact_hid_bytes() {
    let device = Mock::default();
    let mut bank = RelayBank::new(device.clone(), 4, &[FLASHER, GI]).unwrap();
    let mut mapper = Mapper::new(&fixture()).unwrap();
    // First 106 records include S60 on/off, G1 on, G2 on and S1 on. G2
    // shares an element type and S1 shares a number with the bound G1.
    for packet in &records(CLEAN)[..106] {
        let tick = u64::from_le_bytes(packet[8..16].try_into().unwrap());
        assert_eq!(
            mapper.process(packet, |u| bank.apply(u, ms(tick)).unwrap()),
            Outcome::Applied
        );
        bank.poll(ms(tick)).unwrap();
    }
    device.expect(&[off(4), off(2), on(4), on(2), off(4), off(2)]);
    bank.shutdown().unwrap();
    bank.shutdown().unwrap();
    let _ = bank.apply(update(S, 60, 255), ms(500));
    drop(bank);
    device.expect(&[off(4), off(2), on(4), on(2), off(4), off(2), off(4), off(2)]);
}

#[test]
fn poll_expires_at_100ms_even_without_packets_and_held_levels_need_a_release() {
    let device = Mock::default();
    let mut bank = RelayBank::new(device.clone(), 4, &[FLASHER]).unwrap();
    let light = |value| update(S, 60, value);
    bank.apply(light(1), ms(0)).unwrap();
    bank.apply(light(255), ms(99)).unwrap();
    bank.poll(ms(99)).unwrap();
    device.expect(&[off(4), on(4)]);
    bank.poll(ms(100)).unwrap();
    device.expect(&[off(4), on(4), off(4)]);
    bank.apply(light(255), ms(250)).unwrap();
    bank.poll(ms(400)).unwrap();
    device.expect(&[off(4), on(4), off(4)]);
    bank.apply(light(0), ms(400)).unwrap();
    bank.apply(light(1), ms(401)).unwrap();
    device.expect(&[off(4), on(4), off(4), on(4)]);
    drop(bank);
    device.expect(&[off(4), on(4), off(4), on(4), off(4)]);
}

#[test]
fn apply_expires_other_channels_before_new_pulses() {
    let device = Mock::default();
    let mut bank = RelayBank::new(device.clone(), 4, &[FLASHER, GI]).unwrap();
    bank.apply(update(S, 60, 1), ms(0)).unwrap();
    bank.apply(update(G, 1, 1), ms(100)).unwrap();
    device.expect(&[off(4), off(2), on(4), off(4), on(2)]);
    bank.apply(update(G, 1, 2), ms(200)).unwrap();
    device.expect(&[off(4), off(2), on(4), off(4), on(2), off(2)]);
}

#[test]
fn early_off_enforces_100ms_rest_and_suppressed_edges_must_be_released() {
    let device = Mock::default();
    let mut bank = RelayBank::new(device.clone(), 4, &[FLASHER]).unwrap();
    for (at, value) in [(10, 1), (20, 0), (119, 1), (120, 1), (300, 255)] {
        bank.apply(update(S, 60, value), ms(at)).unwrap();
    }
    device.expect(&[off(4), on(4), off(4)]);
    for (at, value) in [(301, 0), (302, 1), (310, 0), (410, 1)] {
        bank.apply(update(S, 60, value), ms(at)).unwrap();
    }
    device.expect(&[off(4), on(4), off(4), on(4), off(4), on(4)]);
}

#[test]
fn backward_time_in_apply_or_poll_forces_all_off_and_is_terminal() {
    for poll in [true, false] {
        let device = Mock::default();
        let mut bank = RelayBank::new(device.clone(), 4, &[FLASHER, GI]).unwrap();
        bank.apply(update(G, 1, 1), ms(20)).unwrap();
        bank.poll(ms(25)).unwrap();
        let _ = if poll {
            bank.poll(ms(24))
        } else {
            bank.apply(update(S, 60, 1), ms(24))
        };
        device.expect(&[off(4), off(2), on(2), off(4), off(2)]);
        let _ = bank.apply(update(G, 1, 0), ms(500));
        let _ = bank.apply(update(G, 1, 1), ms(501));
        device.expect(&[off(4), off(2), on(2), off(4), off(2)]);
    }
}

#[test]
fn write_failure_latches_disarmed_and_attempts_every_off_despite_a_second_error() {
    let device = Mock {
        fail_at: &[3, 4],
        ..Mock::default()
    };
    let mut bank = RelayBank::new(device.clone(), 4, &[FLASHER, GI]).unwrap();
    assert!(bank.apply(update(S, 60, 100), ms(0)).is_err());
    device.expect(&[off(4), off(2), on(4), off(4), off(2)]);
    let _ = bank.poll(ms(200));
    let _ = bank.apply(update(S, 60, 0), ms(201));
    let _ = bank.apply(update(S, 60, 255), ms(202));
    let _ = bank.apply(update(G, 1, 255), ms(203));
    device.expect(&[off(4), off(2), on(4), off(4), off(2)]);
}

#[test]
fn startup_and_stop_write_errors_do_not_skip_remaining_bound_channels() {
    let device = Mock {
        fail_at: &[1],
        ..Mock::default()
    };
    assert!(RelayBank::new(device.clone(), 4, &[FLASHER, GI]).is_err());
    assert!(
        device
            .writes
            .borrow()
            .iter()
            .all(|&r| r == off(4) || r == off(2))
    );
    assert!(device.writes.borrow().contains(&off(2)));

    for shutdown in [false, true] {
        let device = Mock {
            fail_at: &[4],
            ..Mock::default()
        };
        let mut bank = RelayBank::new(device.clone(), 4, &[FLASHER, GI]).unwrap();
        bank.apply(update(S, 60, 1), ms(0)).unwrap();
        let result = if shutdown {
            bank.shutdown()
        } else {
            bank.poll(ms(100))
        };
        assert!(result.is_err());
        let attempts = device.writes.borrow().len();
        let _ = bank.apply(update(G, 1, 1), ms(300));
        let log = device.writes.borrow();
        assert_eq!(log.len(), attempts);
        assert_eq!(log[..4], [off(4), off(2), on(4), off(4)]);
        assert!(log.ends_with(&[off(4), off(2)]));
    }
}
