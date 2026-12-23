use super::*;
use crate::dof::{DofMapEntry, DofSourceKind as Source, ResolvedDofMap};
use pin_core::schema::table::DofElementType::{self, G, L, S, W};
use pin_core::telemetry::{
    FLAG_FULL_STATE, MAX_DATAGRAM_LEN_V2, TelemetryEntry, TelemetryKind as Kind, encode_datagram,
    encode_datagram_v2,
};
use proptest::prelude::*;
use std::{cell::RefCell, io, rc::Rc, time::Duration};

pub(super) fn map(entries: &[(Source, u16, DofElementType, u16)]) -> ResolvedDofMap {
    ResolvedDofMap {
        table_name: String::new(),
        rom_name: String::new(),
        entries: entries
            .iter()
            .map(|&(source, id, element_type, number)| DofMapEntry {
                source,
                id,
                element_type,
                number,
                name: String::new(),
            })
            .collect(),
    }
}

fn packet(session: Option<u64>, tick: u64, full: bool, entries: &[(Kind, u16, f32)]) -> Vec<u8> {
    let mut bytes = vec![0; MAX_DATAGRAM_LEN_V2];
    let flags = if full { FLAG_FULL_STATE } else { 0 };
    let entries: Vec<_> = entries
        .iter()
        .map(|&(kind, id, value)| TelemetryEntry { kind, id, value })
        .collect();
    let size = match session {
        Some(id) => encode_datagram_v2(id, tick, flags, &entries, &mut bytes),
        None => encode_datagram(tick, flags, &entries, &mut bytes),
    }
    .unwrap();
    bytes.truncate(size);
    bytes
}

fn apply(mapper: &mut Mapper, bytes: &[u8]) -> Vec<Update> {
    let mut updates = Vec::new();
    assert_eq!(mapper.process(bytes, |u| updates.push(u)), Outcome::Applied);
    updates
}

fn update(element_type: DofElementType, number: u16, value: u8) -> Update {
    Update {
        element_type,
        number,
        value,
    }
}

#[test]
fn mapping_uses_entry_then_map_order_and_converts_by_source() {
    let mut mapper = Mapper::new(&map(&[
        (Source::Lamp, 255, S, 9),
        (Source::Coil, 255, S, 7),
        (Source::Switch, 255, W, 7),
        (Source::Lamp, 255, L, u16::MAX),
        (Source::Gi, 31, G, 0),
    ]))
    .unwrap();
    let bytes = packet(
        None,
        5,
        false,
        &[
            (Kind::Switch, 255, 0.499),
            (Kind::Gi, 31, f32::NAN),
            (Kind::Lamp, 255, 0.5),
            (Kind::Coil, 255, 0.5),
            (Kind::Magnet, 0, 1.0),
            (Kind::HapticImpulse, 255, 1.0),
            (Kind::Lamp, 255, 0.5001),
            (Kind::Gi, 31, f32::INFINITY),
        ],
    );
    assert_eq!(
        apply(&mut mapper, &bytes),
        [
            update(W, 7, 0),
            update(G, 0, 0),
            update(S, 9, 128),
            update(L, u16::MAX, 128),
            update(S, 7, 1),
            update(G, 0, 255),
        ]
    );
    assert!(apply(&mut Mapper::new(&map(&[])).unwrap(), &bytes).is_empty());
}

#[test]
fn invalid_ids_do_not_alias_other_sources_and_bad_packets_are_atomic() {
    for (source, bad) in [
        (Source::Switch, 256),
        (Source::Coil, 256),
        (Source::Lamp, 256),
        (Source::Gi, 32),
    ] {
        assert!(Mapper::new(&map(&[(source, bad, S, 1)])).is_err());
    }
    let mut mapper = Mapper::new(&map(&[(Source::Coil, 0, S, 2)])).unwrap();
    let out_of_range = packet(
        None,
        20,
        false,
        &[(Kind::Switch, 256, 1.0), (Kind::Coil, u16::MAX, 1.0)],
    );
    assert!(apply(&mut mapper, &out_of_range).is_empty());
    for session in [None, Some(9)] {
        let mut bad = packet(
            session,
            100,
            true,
            &[(Kind::Coil, 0, 1.0), (Kind::Lamp, 1, 0.0)],
        );
        let last_entry = bad.len() - 8;
        bad[last_entry] = 6;
        assert_eq!(
            mapper.process(&bad, |_| panic!("partial emission")),
            Outcome::Rejected
        );
    }
    assert_eq!(
        apply(
            &mut mapper,
            &packet(None, 1, false, &[(Kind::Coil, 0, 1.0)])
        ),
        [update(S, 2, 1)]
    );
}

#[test]
fn v1_full_chunks_force_once_then_respect_reordering_and_restart_gap() {
    let mut mapper =
        Mapper::new(&map(&[(Source::Coil, 2, S, 1), (Source::Coil, 3, S, 2)])).unwrap();
    let coil = |tick, full, id, value| packet(None, tick, full, &[(Kind::Coil, id, value)]);
    assert_eq!(
        apply(&mut mapper, &coil(200, false, 2, 0.0)),
        [update(S, 1, 0)]
    );
    for id in [2, 3] {
        let chunk = coil(100, true, id, 0.0);
        assert_eq!(apply(&mut mapper, &chunk), [update(S, id - 1, 0)]);
        assert!(apply(&mut mapper, &chunk).is_empty());
    }
    assert_eq!(
        apply(&mut mapper, &coil(200, false, 2, 1.0)),
        [update(S, 1, 1)]
    );
    assert!(apply(&mut mapper, &coil(101, true, 2, 0.0)).is_empty());
    assert_eq!(
        mapper.process(&coil(100, false, 3, 1.0), |_| panic!()),
        Outcome::Stale
    );
    assert_eq!(
        apply(&mut mapper, &coil(101, false, 3, 1.0)),
        [update(S, 2, 1)]
    );
    assert!(apply(&mut mapper, &coil(201, false, 2, 1.0)).is_empty());
    assert_eq!(
        apply(&mut mapper, &coil(101, true, 2, 1.0)),
        [update(S, 1, 1)]
    );
    assert!(apply(&mut mapper, &coil(102, true, 2, 1.0)).is_empty());
    assert_eq!(
        apply(&mut mapper, &coil(101, true, 2, 1.0)),
        [update(S, 1, 1)]
    );
}

#[test]
fn v2_requires_ordered_full_sessions_and_never_downgrades() {
    let mut mapper = Mapper::new(&map(&[(Source::Switch, 1, W, 1)])).unwrap();
    let message = |session, tick, full| packet(session, tick, full, &[(Kind::Switch, 1, 1.0)]);
    let stale = |mapper: &mut Mapper, bytes: Vec<u8>| {
        assert_eq!(mapper.process(&bytes, |_| panic!()), Outcome::Stale);
    };
    let last = Some(u64::MAX);
    stale(&mut mapper, message(last, 200, false));
    assert_eq!(
        apply(&mut mapper, &message(None, 10, false)),
        [update(W, 1, 1)]
    );
    assert_eq!(
        apply(&mut mapper, &message(last, 1, true)),
        [update(W, 1, 1)]
    );
    assert!(apply(&mut mapper, &message(last, 300, false)).is_empty());
    assert!(apply(&mut mapper, &message(last, 10, true)).is_empty());
    stale(&mut mapper, message(last, 9, true));
    stale(&mut mapper, message(last, 9, false));
    stale(&mut mapper, message(Some(0), 900, false));
    stale(&mut mapper, message(None, 900, true));
    assert_eq!(
        apply(&mut mapper, &message(Some(0), 0, true)),
        [update(W, 1, 1)]
    );
    stale(&mut mapper, message(last, 30, true));
    stale(&mut mapper, message(Some(1 << 63), 30, true));
    assert!(apply(&mut mapper, &message(Some(0), 0, true)).is_empty());
    assert_eq!(
        apply(&mut mapper, &message(Some(i64::MAX as u64), 0, true)),
        [update(W, 1, 1)]
    );
}

proptest! {
    #[test]
    fn conversion_and_fanout_follow_wire_order(raw in any::<u32>(), id in any::<u8>()) {
        let id = u16::from(id);
        let value = f32::from_bits(raw);
        let mut mapper = Mapper::new(&map(&[
            (Source::Lamp, id, L, 42), (Source::Switch, id, W, 42), (Source::Lamp, id, S, 0),
        ])).unwrap();
        let bytes = packet(None, 0, true, &[(Kind::Switch, id, value), (Kind::Lamp, id, value)]);
        let expected = if value.is_nan() || value <= 0.0 { 0 } else if value >= 1.0 { 255 }
            else { (f64::from(value) * 255.0 + 0.5) as u8 };
        prop_assert_eq!(apply(&mut mapper, &bytes), [
            update(W, 42, u8::from(value >= 0.5)), update(L, 42, expected), update(S, 0, expected),
        ]);
        prop_assert!(apply(&mut mapper, &bytes).is_empty());
    }

    #[test]
    fn per_source_tick_never_regresses(sequence in prop::collection::vec((any::<u64>(), any::<bool>()), 1..48)) {
        let mut mapper = Mapper::new(&map(&[(Source::Switch, 0, W, 0)])).unwrap();
        let mut last = None;
        for (tick, state) in sequence {
            let expected = match last {
                Some((previous, _)) if previous > tick => None,
                prior => {
                    last = Some((tick, state));
                    (prior.map(|(_, old)| old) != Some(state))
                        .then_some(update(W, 0, u8::from(state)))
                }
            };
            let bytes = packet(None, tick, false, &[(Kind::Switch, 0, f32::from(u8::from(state)))]);
            prop_assert_eq!(apply(&mut mapper, &bytes), expected.into_iter().collect::<Vec<_>>());
        }
    }

    #[test]
    fn arbitrary_bounded_datagrams_never_panic_or_partially_emit(bytes in prop::collection::vec(any::<u8>(), 0..=1600)) {
        let mut mapper = Mapper::new(&map(&[(Source::Lamp, 0, L, 1)])).unwrap();
        let mut emitted = false;
        let outcome = mapper.process(&bytes, |_| emitted = true);
        prop_assert!(outcome == Outcome::Applied || !emitted);
    }
}

const BINDINGS: [Binding; 2] = [
    Binding {
        element_type: S,
        number: 7,
        channel: 4,
    },
    Binding {
        element_type: L,
        number: 7,
        channel: 1,
    },
];

type Log = Rc<RefCell<Vec<[u8; 9]>>>;
struct Mock {
    log: Log,
    fail: &'static [usize],
}

impl Transport for Mock {
    fn write(&mut self, report: &[u8; 9]) -> io::Result<()> {
        let mut log = self.log.borrow_mut();
        log.push(*report);
        if self.fail.contains(&log.len()) {
            return Err(io::Error::other(format!("write {}", log.len())));
        }
        Ok(())
    }
}

fn device(fail: &'static [usize]) -> (Log, Mock) {
    let log = Log::default();
    (log.clone(), Mock { log, fail })
}

fn ms(value: u64) -> Duration {
    Duration::from_millis(value)
}

const OFF4: [u8; 9] = [0, 0xfd, 4, 0, 0, 0, 0, 0, 0];
const OFF1: [u8; 9] = [0, 0xfd, 1, 0, 0, 0, 0, 0, 0];
const ON4: [u8; 9] = [0, 0xff, 4, 0, 0, 0, 0, 0, 0];
const ON1: [u8; 9] = [0, 0xff, 1, 0, 0, 0, 0, 0, 0];

#[test]
fn invalid_bindings_never_touch_transport() {
    let bad = |channels, bindings: &[Binding]| {
        let (log, dev) = device(&[]);
        assert!(RelayBank::new(dev, channels, bindings).is_err());
        assert!(log.borrow().is_empty());
    };
    for capacity in [0, 3, 5, 9, u8::MAX] {
        bad(capacity, &BINDINGS[1..]);
    }
    bad(8, &[]);
    bad(2, &BINDINGS);
    bad(
        8,
        &[Binding {
            channel: 0,
            ..BINDINGS[0]
        }],
    );
    bad(
        8,
        &[
            BINDINGS[0],
            Binding {
                channel: 4,
                ..BINDINGS[1]
            },
        ],
    );
    bad(
        8,
        &[
            BINDINGS[0],
            Binding {
                channel: 1,
                ..BINDINGS[0]
            },
        ],
    );
}

#[test]
fn bound_outputs_only_startup_dedup_and_terminal_shutdown() {
    let (log, dev) = device(&[]);
    let mut bank = RelayBank::new(dev, 8, &BINDINGS).unwrap();
    for (element, number, level) in [
        (W, 7, 1),
        (S, 8, 1),
        (S, 7, 0),
        (L, 7, 1),
        (L, 7, 255),
        (S, 7, 1),
    ] {
        bank.apply(update(element, number, level), ms(0)).unwrap();
    }
    bank.shutdown().unwrap();
    bank.shutdown().unwrap();
    assert!(bank.apply(update(L, 7, 1), ms(500)).is_err());
    drop(bank);
    assert_eq!(*log.borrow(), [OFF4, OFF1, ON1, ON4, OFF4, OFF1]);
}

#[test]
fn worker_poll_expires_each_pulse_without_traffic_and_drop_forces_off() {
    let (log, dev) = device(&[]);
    let mut bank = RelayBank::new(dev, 4, &BINDINGS).unwrap();
    bank.apply(update(L, 7, 1), ms(0)).unwrap();
    bank.apply(update(S, 7, 1), ms(5)).unwrap();
    bank.apply(update(L, 7, 200), ms(99)).unwrap();
    assert_eq!(*log.borrow(), [OFF4, OFF1, ON1, ON4]);
    bank.poll(ms(100)).unwrap();
    assert_eq!(*log.borrow(), [OFF4, OFF1, ON1, ON4, OFF1]);
    bank.apply(update(W, 99, 1), ms(105)).unwrap();
    bank.apply(update(L, 7, 1), ms(300)).unwrap();
    assert_eq!(*log.borrow(), [OFF4, OFF1, ON1, ON4, OFF1, OFF4]);
    bank.apply(update(L, 7, 0), ms(301)).unwrap();
    bank.apply(update(L, 7, 1), ms(301)).unwrap();
    drop(bank);
    assert_eq!(
        *log.borrow(),
        [OFF4, OFF1, ON1, ON4, OFF1, OFF4, ON1, OFF4, OFF1]
    );
}

#[test]
fn early_off_and_late_poll_require_cooldown_and_a_fresh_edge() {
    let (log, dev) = device(&[]);
    let mut bank = RelayBank::new(dev, 1, &BINDINGS[1..]).unwrap();
    for (at, level) in [(0, 255), (1, 0), (100, 1), (101, 2), (200, 0), (200, 255)] {
        bank.apply(update(L, 7, level), ms(at)).unwrap();
    }
    assert_eq!(*log.borrow(), [OFF1, ON1, OFF1, ON1]);
    bank.poll(ms(900)).unwrap();
    for (at, level) in [(900, 0), (999, 1), (999, 0), (1000, 2)] {
        bank.apply(update(L, 7, level), ms(at)).unwrap();
    }
    assert_eq!(*log.borrow(), [OFF1, ON1, OFF1, ON1, OFF1, ON1]);
}

#[test]
fn failed_writes_attempt_all_bound_off_and_never_rearm() {
    let (log, dev) = device(&[1]);
    assert!(RelayBank::new(dev, 4, &BINDINGS).is_err());
    assert_eq!(*log.borrow(), [OFF4, OFF1]);

    let (log, dev) = device(&[4, 5]);
    let mut bank = RelayBank::new(dev, 4, &BINDINGS).unwrap();
    bank.apply(update(L, 7, 1), ms(1)).unwrap();
    assert_eq!(
        bank.apply(update(S, 7, 1), ms(2)).unwrap_err().to_string(),
        "write 4"
    );
    assert!(bank.apply(update(S, 7, 1), ms(500)).is_err());
    drop(bank);
    assert_eq!(*log.borrow(), [OFF4, OFF1, ON1, ON4, OFF4, OFF1]);

    let (log, dev) = device(&[4]);
    let mut bank = RelayBank::new(dev, 4, &BINDINGS).unwrap();
    bank.apply(update(S, 7, 1), ms(0)).unwrap();
    assert!(bank.poll(ms(100)).is_err());
    assert!(bank.poll(ms(200)).is_err());
    assert_eq!(*log.borrow(), [OFF4, OFF1, ON4, OFF4, OFF4, OFF1]);
}

#[test]
fn backwards_time_and_shutdown_errors_are_terminal() {
    for fail in [&[][..], &[4][..]] {
        let (log, dev) = device(fail);
        let mut bank = RelayBank::new(dev, 4, &BINDINGS).unwrap();
        bank.apply(update(L, 7, 10), ms(10)).unwrap();
        if fail.is_empty() {
            assert!(bank.apply(update(S, 7, 1), ms(9)).is_err());
        } else {
            assert!(bank.shutdown().is_err());
        }
        assert!(bank.apply(update(S, 7, 1), ms(900)).is_err());
        bank.shutdown().unwrap();
        assert_eq!(*log.borrow(), [OFF4, OFF1, ON1, OFF4, OFF1]);
    }
}

proptest! {
    #[test]
    fn rising_edges_cannot_shorten_the_off_interval(
        requests in prop::collection::vec((0u64..150, any::<bool>()), 1..100)
    ) {
        let (log, dev) = device(&[]);
        let mut bank = RelayBank::new(dev, 1, &BINDINGS[1..]).unwrap();
        let mut now = 0;
        let mut on = false;
        let mut last_off = None;
        for (advance, high) in requests {
            let before = log.borrow().len();
            now += advance;
            bank.apply(update(L, 7, u8::from(high)), ms(now)).unwrap();
            for report in &log.borrow()[before..] {
                if *report == ON1 {
                    prop_assert!(!on && high);
                    prop_assert!(last_off.is_none_or(|at: u64| now - at >= 100));
                    on = true;
                } else {
                    prop_assert_eq!(*report, OFF1);
                    prop_assert!(on);
                    on = false;
                    last_off = Some(now);
                }
            }
        }
    }
}
