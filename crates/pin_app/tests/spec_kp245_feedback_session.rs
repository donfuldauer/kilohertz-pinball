//! #542 — Live Cabinet changes on the existing telemetry feed. All outputs are mocks.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::io;
use std::net::UdpSocket;
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
    mpsc::{self, Receiver, Sender},
};
use std::time::Duration;

use pin_app::{
    dof::{DofMapEntry, DofSourceKind, ResolvedDofMap},
    feedback::{Binding, FeedbackSessions, HARDWARE_STATUS, RelayBank, Transport},
    orchestrator::TelemetryLink,
};
use pin_audio::telemetry::{Datagram, DatagramBatch, TelemetryEncoder, TelemetryState};
use pin_core::schema::table::DofElementType;
use proptest::prelude::*;

// Only a deadlock guard. Silence is checked through an acknowledged later write or close.
const GUARD: Duration = Duration::from_secs(15);
const MARKER: u8 = 8;
const ON: u8 = 0xff;
const OFF: u8 = 0xfd;

// Same element number, different types. The switch (chunk 1) acknowledges preceding
// packets independently of the lamp (chunk 5). Binding order reverses packet order.
fn map() -> ResolvedDofMap {
    ResolvedDofMap {
        rom_name: "test".into(),
        table_name: "Session test".into(),
        entries: vec![
            DofMapEntry {
                source: DofSourceKind::Lamp,
                id: 250,
                name: "insert".into(),
                element_type: DofElementType::L,
                number: 22,
            },
            DofMapEntry {
                source: DofSourceKind::Switch,
                id: 3,
                name: "target".into(),
                element_type: DofElementType::W,
                number: 22,
            },
        ],
    }
}

fn bindings(channel: u8) -> [Binding; 2] {
    [
        Binding {
            element_type: DofElementType::L,
            number: 22,
            channel,
        },
        Binding {
            element_type: DofElementType::W,
            number: 22,
            channel: MARKER,
        },
    ]
}

struct Stream {
    encoder: TelemetryEncoder,
    tick: u64,
}

impl Stream {
    fn new(encoder: TelemetryEncoder) -> Self {
        Self { encoder, tick: 0 }
    }

    fn encode(&mut self, lamp: f32, switch: bool) -> DatagramBatch {
        let mut state = TelemetryState::new();
        state.lamps[250] = lamp;
        state.switches[3] = switch;
        let mut batch = DatagramBatch::new();
        self.encoder.encode_tick(self.tick, &state, &[], &mut batch);
        self.tick += 1;
        batch
    }

    fn full(&mut self, lamp: f32, switch: bool) -> DatagramBatch {
        if self.tick != 0 {
            self.encoder.force_full_state();
        }
        let batch = self.encode(lamp, switch);
        assert_eq!(batch.len(), 5);
        batch
    }

    fn delta(&mut self, lamp: f32, switch: bool) -> DatagramBatch {
        let batch = self.encode(lamp, switch);
        assert_eq!(batch.len(), 1);
        batch
    }
}

fn feed(tap: &mut impl FnMut(Option<&Datagram>, u64), batch: &[Datagram]) {
    for packet in batch {
        tap(Some(packet), 0);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Open(char),
    Write(char, [u8; 9]),
    Close(char),
}

struct Device {
    name: char,
    events: Sender<Event>,
    fail_on: bool,
}

impl Transport for Device {
    fn write(&mut self, report: &[u8; 9]) -> io::Result<()> {
        let _ = self.events.send(Event::Write(self.name, *report));
        if self.fail_on && report[1] == ON {
            return Err(io::Error::other("mock activation failed"));
        }
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.events.send(Event::Close(self.name));
    }
}

struct Trace {
    tx: Sender<Event>,
    events: Receiver<Event>,
    millis: Arc<AtomicU64>,
}

impl Trace {
    fn new() -> Self {
        let (tx, events) = mpsc::channel();
        Self {
            tx,
            events,
            millis: Arc::new(AtomicU64::new(0)),
        }
    }

    fn sessions(&self) -> FeedbackSessions {
        let now = self.millis.clone();
        FeedbackSessions::with_clock(move || Duration::from_millis(now.load(Ordering::SeqCst)))
    }

    fn at(&self, millis: u64) {
        self.millis.store(millis, Ordering::SeqCst);
    }

    fn factory(
        &self,
        name: char,
        channel: u8,
        fail_on: bool,
    ) -> impl FnOnce() -> io::Result<Option<RelayBank<Device>>> + Send + 'static + use<> {
        let events = self.tx.clone();
        move || {
            let _ = events.send(Event::Open(name));
            let device = Device {
                name,
                events,
                fail_on,
            };
            RelayBank::new(device, 8, &bindings(channel)).map(Some)
        }
    }

    fn arm(&self, owner: &mut FeedbackSessions, name: char, channel: u8) {
        assert!(
            owner
                .arm_with(&map(), self.factory(name, channel, false))
                .unwrap()
        );
    }

    fn expect(&self, expected: Event) {
        assert_eq!(self.events.recv_timeout(GUARD).unwrap(), expected);
    }

    fn report(&self, name: char, command: u8, channel: u8) {
        self.expect(Event::Write(name, [0, command, channel, 0, 0, 0, 0, 0, 0]));
    }

    fn opened(&self, name: char, channel: u8) {
        self.expect(Event::Open(name));
        self.report(name, OFF, channel);
        self.report(name, OFF, MARKER);
    }

    fn closed(&self, name: char, channel: u8) {
        self.report(name, OFF, channel);
        self.report(name, OFF, MARKER);
        self.expect(Event::Close(name));
    }

    fn done(&self) {
        assert_eq!(self.events.try_recv(), Err(mpsc::TryRecvError::Empty));
    }

    fn latched(&self, owner: &mut FeedbackSessions) {
        assert!(owner.check().is_err());
        assert!(owner.stop().is_err());
        assert!(owner.arm(false, Some(&map()), &bindings(1)).is_err());
        assert!(owner.arm_with(&map(), self.factory('!', 1, false)).is_err());
        self.done();
    }
}

/// #542 — One UDP link across opt-in, pause, disabled updates and live reconfiguration.
#[test]
fn same_sender_preserves_every_packet_while_banks_change() {
    let trace = Trace::new();
    let mut owner = trace.sessions();
    let mut tap = owner.tap().unwrap();
    let (idle, pass) = mpsc::sync_channel(0);
    let seen = Arc::new(AtomicU64::new(0));
    let tapped = seen.clone();
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(GUARD)).unwrap();
    let endpoint = socket.local_addr().unwrap();
    let (mut tx, link) =
        TelemetryLink::open_with_tap(&endpoint.to_string(), move |packet, drops| {
            tap(packet, drops);
            if packet.is_none() {
                let _ = idle.try_send(());
            } else {
                tapped.fetch_add(1, Ordering::Relaxed);
            }
        })
        .unwrap();
    assert_eq!(link.destination(), endpoint);
    let mut sent = 0;
    let mut transmit = |batch: DatagramBatch| {
        assert!(tx.push_batch(&batch));
        for packet in batch.datagrams() {
            let mut buf = [0; 2048];
            let len = socket.recv(&mut buf).unwrap();
            assert_eq!(&buf[..len], packet.as_bytes());
            sent += 1;
        }
    };
    let mut stream = Stream::new(TelemetryEncoder::with_session_id(47));
    pass.recv_timeout(GUARD).unwrap(); // Pre-tick idle cannot consume the startup state.
    trace.arm(&mut owner, 'A', 2);
    trace.opened('A', 2);
    transmit(stream.full(1.0, true));
    trace.report('A', ON, MARKER);
    trace.report('A', ON, 2);
    owner.check().unwrap();
    owner.stop().unwrap();
    trace.closed('A', 2);

    assert!(!owner.arm(false, Some(&map()), &bindings(2)).unwrap());
    transmit(stream.delta(0.0, false));
    transmit(stream.delta(1.0, false));
    trace.at(100);
    trace.arm(&mut owner, 'B', 6);
    trace.opened('B', 6);
    // A rendezvous may catch one callback completing a pre-install observation.
    // The next two must both have started after installation.
    for _ in 0..3 {
        pass.recv_timeout(GUARD).unwrap();
    }
    transmit(stream.full(1.0, false));
    transmit(stream.delta(0.0, true));
    trace.report('B', ON, MARKER);
    transmit(stream.delta(1.0, true));
    trace.report('B', ON, 6);
    owner.stop().unwrap();
    trace.closed('B', 6);
    let report = link.stop();
    assert_eq!(sent, 14);
    assert_eq!(seen.load(Ordering::Relaxed), sent);
    assert_eq!(report.sent, sent + 2);
    // #542 D. The final tick was 5 in v2 session 47. Only UDP receives
    // these last 256 coil and 32 magnet entries, all at positive zero.
    for (base, count) in [(0, 180), (180, 108)] {
        let mut bytes = [0; 2048];
        let len = socket.recv(&mut bytes).unwrap();
        assert_eq!(len, 24 + 8 * count);
        assert_eq!(&bytes[..6], b"PNTL\x02\x00");
        assert_eq!(u16::from_le_bytes([bytes[6], bytes[7]]) as usize, count);
        assert_eq!(&bytes[8..16], &5_u64.to_le_bytes());
        assert_eq!(&bytes[16..24], &47_u64.to_le_bytes());
        for (i, entry) in bytes[24..len].chunks_exact(8).enumerate() {
            let index = base + i;
            let (kind, id) = if index < 256 {
                (1, index)
            } else {
                (4, index - 256)
            };
            assert_eq!(entry, [kind, 0, id as u8, 0, 0, 0, 0, 0]);
        }
    }
    socket.set_nonblocking(true).unwrap();
    assert_eq!(
        socket.recv(&mut [0; 2048]).unwrap_err().kind(),
        io::ErrorKind::WouldBlock
    );
    assert_eq!(
        (report.send_errors, report.ring_dropped, tx.dropped()),
        (0, 0, 0)
    );
    owner.check().unwrap();
    trace.done();
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 24,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// #542 — A pre-install empty observation, stale full state, partial tail and held
    /// levels must all stay muted. V1 and v2 both require a new edge after synchronization.
    #[test]
    fn live_enable_discards_old_batches_and_split_tails(split in 1usize..5, channel in 1u8..8) {
        for encoder in [TelemetryEncoder::new(), TelemetryEncoder::with_session_id(91)] {
            let trace = Trace::new();
            let mut owner = trace.sessions();
            let mut tap = owner.tap().unwrap();
            assert!(!owner.arm(false, Some(&map()), &bindings(channel)).unwrap());
            trace.arm(&mut owner, 'A', channel);
            trace.opened('A', channel);
            let mut stream = Stream::new(encoder);
            tap(None, 0); // Empty poll already in flight.
            feed(&mut tap, stream.full(0.0, false).datagrams());
            feed(&mut tap, stream.delta(1.0, false).datagrams());
            let partial = stream.full(1.0, false);
            feed(&mut tap, &partial.datagrams()[..split]);
            tap(None, 0); // Actual drain bisects the full tick.
            feed(&mut tap, &partial.datagrams()[split..]);
            feed(&mut tap, stream.delta(0.0, false).datagrams());
            feed(&mut tap, stream.delta(1.0, false).datagrams());
            owner.check().unwrap();
            feed(&mut tap, stream.full(1.0, false).datagrams());
            feed(&mut tap, stream.delta(0.5, false).datagrams());
            feed(&mut tap, stream.delta(0.5, true).datagrams());
            trace.report('A', ON, MARKER);
            feed(&mut tap, stream.delta(0.0, true).datagrams());
            feed(&mut tap, stream.delta(1.0, true).datagrams());
            trace.report('A', ON, channel);
            owner.stop().unwrap();
            trace.closed('A', channel);
            trace.done();
        }
    }
}

/// #542 — A skipped chunk or a change of generation mid-baseline fails closed.
#[test]
fn a_broken_baseline_cannot_enable_or_restart_the_bank() {
    for change_generation in [false, true] {
        let trace = Trace::new();
        let mut owner = trace.sessions();
        let mut tap = owner.tap().unwrap();
        owner.stop().unwrap(); // Consumes the first-arm opportunity on this link.
        trace.arm(&mut owner, 'A', 4);
        trace.opened('A', 4);
        tap(None, 0);
        tap(None, 0);
        let mut stream = Stream::new(TelemetryEncoder::with_session_id(45));
        let baseline = stream.full(1.0, true);
        feed(&mut tap, &baseline.datagrams()[..2]);
        if change_generation {
            let other = Stream::new(TelemetryEncoder::with_session_id(46)).full(1.0, true);
            tap(Some(&other.datagrams()[2]), 0);
        }
        feed(&mut tap, &baseline.datagrams()[3..]);
        feed(&mut tap, stream.delta(0.0, false).datagrams());
        feed(&mut tap, stream.delta(1.0, true).datagrams());
        trace.closed('A', 4);
        trace.latched(&mut owner);
    }
}

/// #542 — Across table links a held level and a 99 ms rise are suppressed. Neither
/// can fire on expiry. A release and fresh rise at exactly 100 ms are eligible.
#[test]
fn cooldown_begins_at_join_and_the_new_table_starts_muted_without_an_idle_pass() {
    let trace = Trace::new();
    let mut owner = trace.sessions();
    let mut first = owner.tap().unwrap();
    trace.arm(&mut owner, 'A', 2);
    trace.opened('A', 2);
    let mut old = Stream::new(TelemetryEncoder::new());
    feed(&mut first, old.full(1.0, false).datagrams());
    trace.report('A', ON, 2);
    trace.at(40);
    owner.stop().unwrap();
    trace.closed('A', 2);
    drop(first);
    trace.at(90);
    owner.stop().unwrap();

    let mut second = owner.tap().unwrap();
    trace.arm(&mut owner, 'B', 2);
    trace.opened('B', 2);
    let mut stream = Stream::new(TelemetryEncoder::with_session_id(11));
    trace.at(135);
    feed(&mut second, stream.full(1.0, false).datagrams());
    feed(&mut second, stream.delta(0.25, false).datagrams());
    feed(&mut second, stream.delta(0.0, false).datagrams());
    trace.at(139);
    feed(&mut second, stream.delta(1.0, false).datagrams());
    trace.at(140);
    feed(&mut second, stream.delta(0.5, false).datagrams());
    feed(&mut second, stream.delta(0.5, true).datagrams());
    trace.report('B', ON, MARKER);
    feed(&mut second, stream.delta(0.0, true).datagrams());
    feed(&mut second, stream.delta(1.0, true).datagrams());
    trace.report('B', ON, 2);
    owner.stop().unwrap();
    trace.closed('B', 2);
    owner.stop().unwrap();
    trace.done();
}

/// #542 — Inert requests do no discovery. A missing link or duplicate tap is a caller
/// error, while a missing device is a healthy absence.
#[test]
fn disabled_missing_or_absent_device_has_no_effect() {
    assert_eq!(HARDWARE_STATUS, "unverified on hardware");
    let trace = Trace::new();
    let check_inert = |owner: &mut FeedbackSessions| {
        assert!(!owner.arm(false, Some(&map()), &bindings(4)).unwrap());
        assert!(!owner.arm(true, None, &bindings(4)).unwrap());
        assert!(!owner.arm(true, Some(&map()), &[]).unwrap());
        assert!(
            owner
                .arm_with(&map(), trace.factory('!', 4, false))
                .is_err()
        );
        owner.check().unwrap();
        drop(owner.tap().unwrap()); // Unused callback after a cancelled link open.
        owner.check().unwrap();
        trace.done();
    };
    check_inert(&mut FeedbackSessions::default());
    // Keep packet age independent of host scheduling for every live bank.
    let mut owner = trace.sessions();
    check_inert(&mut owner);
    let mut tap = owner.tap().unwrap();
    assert!(owner.tap().is_err());
    let events = trace.tx.clone();
    let present = owner
        .arm_with::<Device>(&map(), move || {
            events.send(Event::Open('A')).unwrap();
            Ok(None)
        })
        .unwrap();
    assert!(!present);
    trace.expect(Event::Open('A'));
    owner.check().unwrap();
    trace.arm(&mut owner, 'B', 4);
    trace.opened('B', 4);
    tap(None, 0);
    tap(None, 0);
    let mut stream = Stream::new(TelemetryEncoder::new());
    feed(&mut tap, stream.full(1.0, false).datagrams());
    feed(&mut tap, stream.delta(1.0, true).datagrams());
    trace.report('B', ON, MARKER);
    owner.stop().unwrap();
    trace.closed('B', 4);
    owner.stop().unwrap();
    trace.done();
}

/// #542 — Replace active and pending banks, then disable and rearm before the next
/// observation. Every handle must be destroyed before the next factory opens.
#[test]
fn changes_between_observations_cancel_every_retired_inlet() {
    let trace = Trace::new();
    let mut owner = trace.sessions();
    let mut tap = owner.tap().unwrap();
    let mut stream = Stream::new(TelemetryEncoder::new());
    trace.arm(&mut owner, 'A', 1);
    trace.opened('A', 1);
    feed(&mut tap, stream.full(1.0, false).datagrams());
    trace.report('A', ON, 1);

    trace.arm(&mut owner, 'B', 2);
    trace.closed('A', 1);
    trace.opened('B', 2);
    trace.arm(&mut owner, 'C', 3);
    trace.closed('B', 2);
    trace.opened('C', 3);
    assert!(!owner.arm(false, Some(&map()), &bindings(3)).unwrap());
    trace.closed('C', 3);
    trace.at(100);
    trace.arm(&mut owner, 'D', 4);
    trace.opened('D', 4);
    owner.check().unwrap();

    // The first post-install observation is a packet. Even a complete old full
    // state and edge in the queue behind it cannot reach the new bank.
    feed(&mut tap, stream.delta(0.0, false).datagrams());
    feed(&mut tap, stream.full(0.0, false).datagrams());
    feed(&mut tap, stream.delta(1.0, false).datagrams());
    tap(None, 0);
    feed(&mut tap, stream.full(0.0, false).datagrams());
    feed(&mut tap, stream.delta(1.0, true).datagrams());
    trace.report('D', ON, MARKER);
    trace.report('D', ON, 4);
    owner.stop().unwrap();
    trace.closed('D', 4);
    trace.done();
}

/// #542 — Losing a tap cancels a waiting worker without owner service.
#[test]
fn tap_drop_closes_pending_device_before_owner_check() {
    let trace = Trace::new();
    let mut owner = trace.sessions();
    let tap = owner.tap().unwrap();
    assert!(!owner.arm(false, None, &[]).unwrap());
    trace.arm(&mut owner, 'A', 1);
    trace.opened('A', 1);
    drop(tap);
    trace.closed('A', 1);
    trace.latched(&mut owner);
}

/// #542 — An active pulse is cut off and joined even if a callback survives the owner.
#[test]
fn owner_drop_leaves_a_retained_tap_inert() {
    let trace = Trace::new();
    let mut owner = trace.sessions();
    let mut tap = owner.tap().unwrap();
    trace.arm(&mut owner, 'A', 1);
    trace.opened('A', 1);
    let mut stream = Stream::new(TelemetryEncoder::new());
    feed(&mut tap, stream.full(1.0, false).datagrams());
    trace.report('A', ON, 1);
    drop(owner);
    trace.closed('A', 1);
    tap(None, 0);
    feed(&mut tap, stream.full(0.0, false).datagrams());
    feed(&mut tap, stream.delta(1.0, true).datagrams());
    drop(tap);
    trace.done();
}

/// #542 — Loss is terminal on an idle observation and on a discarded packet.
#[test]
fn cumulative_loss_during_transition_shuts_down_and_prevents_reopen() {
    for idle in [true, false] {
        let trace = Trace::new();
        let mut owner = trace.sessions();
        let mut tap = owner.tap().unwrap();
        let mut stream = Stream::new(TelemetryEncoder::new());
        feed(&mut tap, stream.full(0.0, false).datagrams()); // Link already running.
        trace.arm(&mut owner, 'A', 5);
        trace.opened('A', 5);
        if idle {
            tap(None, 0);
            tap(None, 1);
        } else {
            tap(Some(&stream.delta(1.0, false).datagrams()[0]), 1);
        }
        trace.closed('A', 5);
        trace.latched(&mut owner);
    }
}

/// #542 — Loss while disabled must remain observable without any device or inlet.
#[test]
fn loss_with_no_worker_blocks_the_very_first_factory() {
    let trace = Trace::new();
    let mut owner = trace.sessions();
    let mut tap = owner.tap().unwrap();
    assert!(!owner.arm(false, None, &[]).unwrap());
    tap(None, 3);
    assert!(
        owner
            .arm_with(&map(), trace.factory('!', 4, false))
            .is_err()
    );
    trace.latched(&mut owner);
}

/// #542 — Genuine pre-tick startup requires full state. A delta is a terminal fault.
#[test]
fn first_delta_does_not_become_a_muted_live_resync() {
    let trace = Trace::new();
    let mut owner = trace.sessions();
    let mut tap = owner.tap().unwrap();
    tap(None, 0);
    trace.arm(&mut owner, 'A', 2);
    trace.opened('A', 2);
    let mut stream = Stream::new(TelemetryEncoder::new());
    let _initial = stream.full(0.0, false);
    feed(&mut tap, stream.delta(1.0, true).datagrams());
    trace.closed('A', 2);
    trace.latched(&mut owner);
}

/// #542 — A failed activation is surfaced even on disable, with no new factory.
#[test]
fn failed_write_shuts_down_all_bindings_and_latches_the_error() {
    let trace = Trace::new();
    let mut owner = trace.sessions();
    let mut tap = owner.tap().unwrap();
    assert!(owner.arm_with(&map(), trace.factory('A', 2, true)).unwrap());
    trace.opened('A', 2);
    let mut stream = Stream::new(TelemetryEncoder::new());
    feed(&mut tap, stream.full(1.0, false).datagrams());
    trace.report('A', ON, 2);
    trace.closed('A', 2);
    assert!(owner.arm(false, None, &[]).is_err());
    trace.latched(&mut owner);
}

/// #542 — A failed setup must stay terminal even with a healthy sender.
#[test]
fn setup_error_survives_another_arm_request() {
    let trace = Trace::new();
    let mut owner = trace.sessions();
    let mut tap = owner.tap().unwrap();
    let events = trace.tx.clone();
    assert!(
        owner
            .arm_with::<Device>(&map(), move || {
                events.send(Event::Open('A')).unwrap();
                Err(io::Error::other("mock startup failed"))
            })
            .is_err()
    );
    trace.expect(Event::Open('A'));
    tap(None, 0);
    assert!(
        owner
            .arm_with(&map(), trace.factory('B', 3, false))
            .is_err()
    );
    trace.latched(&mut owner);
}
