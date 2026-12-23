use super::*;
use crate::dof::{DofMapEntry, DofSourceKind};
use crate::feedback::HARDWARE_STATUS;
use crate::feedback::app::expect_off;
use crate::orchestrator::{TelemetryLink, TelemetryReport, open_telemetry};
use pin_audio::telemetry::{
    DatagramBatch, TelemetryEncoder, TelemetrySender, TelemetryState, telemetry_channel_unclamped,
};
use pin_core::schema::table::DofElementType::{self, G, L, S};
use proptest::prelude::*;
use std::net::UdpSocket;
use std::sync::atomic::AtomicU64;
use std::thread::ThreadId;

// Deadlock guards only. Pulse timing comes exclusively from the injected clock.
const GUARD: Duration = Duration::from_secs(10);
const CHANNELS: [u8; 3] = [4, 2, 3];

fn bindings() -> [Binding; 3] {
    [(S, 4), (L, 2), (G, 3)].map(|(element_type, channel)| Binding {
        element_type,
        number: 7,
        channel,
    })
}

fn map() -> ResolvedDofMap {
    let entry = |source, id, element_type: DofElementType, number| DofMapEntry {
        source,
        id,
        element_type,
        number,
        name: String::new(),
    };
    ResolvedDofMap {
        rom_name: String::new(),
        table_name: String::new(),
        entries: vec![
            entry(DofSourceKind::Switch, 0, S, 7),
            entry(DofSourceKind::Switch, 0, L, 7),
            entry(DofSourceKind::Gi, 31, G, 7),
            entry(DofSourceKind::Lamp, 5, S, 8), // Unbound.
        ],
    }
}

fn state() -> TelemetryState {
    let mut state = TelemetryState::new();
    state.switches[0] = true;
    state.gi[31] = 1.0;
    state.lamps[5] = 0.75;
    state
}

fn encode(encoder: &mut TelemetryEncoder, tick: u64, state: &TelemetryState) -> DatagramBatch {
    let mut batch = DatagramBatch::new();
    encoder.encode_tick(tick, state, &[], &mut batch);
    batch
}

fn report(on: bool, channel: u8) -> [u8; 9] {
    [0, if on { 0xff } else { 0xfd }, channel, 0, 0, 0, 0, 0, 0]
}

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Open,
    Write([u8; 9]),
    Close,
}

struct Mock {
    events: mpsc::Sender<(ThreadId, Event)>,
    stall: Option<mpsc::Receiver<()>>,
    fail: Option<[u8; 9]>,
}

impl Transport for Mock {
    fn write(&mut self, report: &[u8; 9]) -> io::Result<()> {
        let _ = self
            .events
            .send((thread::current().id(), Event::Write(*report)));
        if report[1] == 0xff
            && let Some(wait) = self.stall.take()
        {
            wait.recv_timeout(GUARD).map_err(io::Error::other)?;
        }
        if Some(*report) == self.fail {
            return Err(io::Error::new(io::ErrorKind::WriteZero, "short mock write"));
        }
        Ok(())
    }
}

impl Drop for Mock {
    fn drop(&mut self) {
        let _ = self.events.send((thread::current().id(), Event::Close));
    }
}

struct Rig {
    // Drop before joining even during unwinding, so the mock always unblocks.
    release: Option<mpsc::Sender<()>>,
    worker: Option<FeedbackWorker>,
    input: Option<FeedbackInput>,
    events: mpsc::Receiver<(ThreadId, Event)>,
    owner: ThreadId,
    ms: Arc<AtomicU64>,
}

impl Rig {
    fn new(stall: bool, fail: Option<[u8; 9]>) -> Self {
        let (release, wait) = mpsc::channel();
        let (tx, events) = mpsc::channel();
        let ms = Arc::new(AtomicU64::new(0));
        let clock = Arc::clone(&ms);
        let (worker, input) = FeedbackWorker::start_with(
            &map(),
            move || {
                tx.send((thread::current().id(), Event::Open)).unwrap();
                let device = Mock {
                    events: tx,
                    stall: stall.then_some(wait),
                    fail,
                };
                RelayBank::new(device, 4, &bindings()).map(Some)
            },
            move || Duration::from_millis(clock.load(Ordering::SeqCst)),
        )
        .unwrap()
        .unwrap();
        let (owner, event) = events.recv_timeout(GUARD).unwrap();
        assert_eq!(event, Event::Open);
        assert_ne!(owner, thread::current().id());
        let rig = Self {
            release: stall.then_some(release),
            worker: Some(worker),
            input: Some(input),
            events,
            owner,
            ms,
        };
        rig.writes(false, &CHANNELS);
        rig
    }

    fn at(&self, ms: u64) {
        self.ms.store(ms, Ordering::SeqCst);
    }

    fn input(&mut self) -> &mut FeedbackInput {
        self.input.as_mut().unwrap()
    }

    fn send(&mut self, batch: &DatagramBatch) {
        for d in batch.datagrams() {
            assert!(self.input().observe(Some(d), 0));
        }
    }

    fn writes(&self, on: bool, channels: &[u8]) {
        for &channel in channels {
            assert_eq!(
                self.events.recv_timeout(GUARD).unwrap(),
                (self.owner, Event::Write(report(on, channel)))
            );
        }
    }

    fn closed(&self) {
        self.writes(false, &CHANNELS);
        assert_eq!(
            self.events.recv_timeout(GUARD).unwrap(),
            (self.owner, Event::Close)
        );
    }

    fn stop(&mut self) -> io::Result<()> {
        self.worker.take().unwrap().stop()
    }

    fn fault(&mut self) {
        self.closed(); // Observe autonomous refusal before requesting stop.
        let retry = encode(&mut TelemetryEncoder::new(), 0, &state());
        assert!(!self.input().observe(Some(&retry.datagrams()[0]), 0));
        assert!(!self.input().observe(None, 0));
        assert!(self.stop().is_err());
    }
}

fn listener() -> UdpSocket {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(GUARD)).unwrap();
    socket
}

fn receive(socket: &UdpSocket, expected: &Datagram) {
    let mut buf = [0; 2048];
    let n = socket.recv(&mut buf).unwrap();
    assert_eq!(&buf[..n], expected.as_bytes());
}

/// #542 W1/W2. One real encoder stream, exact UDP and tap bytes. Full-state
/// fan-out uses the first and last chunks, then a delta releases all channels.
#[test]
fn tapped_link_preserves_udp_and_owns_devices_on_a_separate_thread() {
    for (mut encoder, session) in [
        (TelemetryEncoder::new(), None),
        (TelemetryEncoder::with_session_id(91), Some(91)),
    ] {
        let full = encode(&mut encoder, 1, &state());
        let delta = encode(&mut encoder, 71, &TelemetryState::new());
        assert_eq!((full.len(), delta.len()), (5, 1));
        let socket = listener();
        let address = socket.local_addr().unwrap();
        let endpoint = address.to_string();
        let mut rig = Rig::new(false, None);
        let mut input = rig.input.take().unwrap();
        let (observed, events) = mpsc::channel();
        let (mut tx, link) = TelemetryLink::open_with_tap(&endpoint, move |packet, lost| {
            assert!(input.observe(packet, lost));
            if let Some(d) = packet {
                observed
                    .send((thread::current().id(), d.as_bytes().to_vec(), lost))
                    .unwrap();
            }
        })
        .unwrap();
        assert_eq!(link.destination(), address);
        for (batch, on) in [(&full, true), (&delta, false)] {
            assert!(tx.push_batch(batch));
            for d in batch.datagrams() {
                receive(&socket, d);
                let (sender, bytes, lost) = events.recv_timeout(GUARD).unwrap();
                assert_ne!(sender, thread::current().id());
                assert_ne!(sender, rig.owner);
                assert_eq!(bytes, d.as_bytes());
                assert_eq!(lost, 0);
            }
            rig.writes(on, &CHANNELS);
        }
        let measured = link.stop();
        assert_eq!(
            measured,
            TelemetryReport {
                sent: 8,
                send_errors: 0,
                ring_dropped: 0
            }
        );
        expect_off(&socket, 71, session);
        assert_eq!(events.try_recv(), Err(mpsc::TryRecvError::Disconnected));
        rig.closed();
        rig.stop().unwrap();

        let (mut tx, link) = open_telemetry(&endpoint).unwrap();
        for batch in [&full, &delta] {
            assert!(tx.push_batch(batch));
            for d in batch.datagrams() {
                receive(&socket, d);
            }
        }
        assert_eq!(measured, link.stop());
        expect_off(&socket, 71, session);
    }
}

/// #542 W1/W4. Local write failure disarms multiple active channels while
/// the sender continues delivering all UDP traffic, even after local closure.
#[test]
fn failed_write_does_not_interrupt_udp() {
    let socket = listener();
    let mut rig = Rig::new(false, Some(report(true, 3)));
    let mut input = rig.input.take().unwrap();
    let (mut tx, link) = TelemetryLink::open_with_tap(
        &socket.local_addr().unwrap().to_string(),
        move |packet, lost| {
            let _ = input.observe(packet, lost);
        },
    )
    .unwrap();
    let mut encoder = TelemetryEncoder::new();
    let batch = encode(&mut encoder, 0, &state());
    assert!(tx.push_batch(&batch));
    rig.writes(true, &CHANNELS);
    rig.closed();
    for d in batch.datagrams() {
        receive(&socket, d);
    }
    encoder.force_full_state();
    let batch = encode(&mut encoder, 2, &state());
    assert!(tx.push_batch(&batch));
    for d in batch.datagrams() {
        receive(&socket, d);
    }
    assert!(rig.stop().is_err());
    assert_eq!(
        link.stop(),
        TelemetryReport {
            sent: 12,
            send_errors: 0,
            ring_dropped: 0
        }
    );
    expect_off(&socket, 2, None);
}

/// #542 W1/W2. A failed endpoint or dropped link releases its inlet, and
/// even an input retained after an operator stop or worker Drop is terminal.
#[test]
fn link_and_worker_close_on_every_exit() {
    let mut rig = Rig::new(false, None);
    let mut input = rig.input.take().unwrap();
    let error = TelemetryLink::open_with_tap("bad endpoint", move |p, lost| {
        let _ = input.observe(p, lost);
    })
    .err()
    .unwrap();
    assert_eq!(error, open_telemetry("bad endpoint").err().unwrap());
    rig.closed();
    rig.stop().unwrap();

    let mut rig = Rig::new(false, None);
    let mut input = rig.input.take().unwrap();
    let (_, link) = TelemetryLink::open_with_tap("127.0.0.1:9", move |p, lost| {
        let _ = input.observe(p, lost);
    })
    .unwrap();
    drop(link);
    rig.closed();
    rig.stop().unwrap();

    for explicit in [true, false] {
        let mut rig = Rig::new(false, None);
        rig.send(&encode(&mut TelemetryEncoder::new(), 0, &state()));
        rig.writes(true, &CHANNELS);
        if explicit {
            rig.stop().unwrap();
        } else {
            drop(rig.worker.take());
        }
        assert!(!rig.input().observe(None, 0));
        rig.closed();
    }
}

/// #542 W2. All native cases are unarmed. Missing or failing mock factories
/// return a completed startup result, including short writes on startup OFF.
#[test]
fn inert_native_start_and_injected_startup_failures() {
    assert_eq!(HARDWARE_STATUS, "unverified on hardware");
    assert!(
        FeedbackWorker::start(false, Some(&map()), &bindings())
            .unwrap()
            .is_none()
    );
    assert!(
        FeedbackWorker::start(true, None, &bindings())
            .unwrap()
            .is_none()
    );
    assert!(
        FeedbackWorker::start(true, Some(&map()), &[])
            .unwrap()
            .is_none()
    );
    assert!(
        FeedbackWorker::start_with::<Mock>(&map(), || Ok(None), || Duration::ZERO)
            .unwrap()
            .is_none()
    );
    assert!(
        FeedbackWorker::start_with::<Mock>(
            &map(),
            || Err(io::Error::other("ambiguous")),
            || Duration::ZERO
        )
        .is_err()
    );
    let mut invalid = map();
    invalid.entries[0].id = 256;
    assert!(
        FeedbackWorker::start_with::<Mock>(
            &invalid,
            || panic!("invalid map must fail before open"),
            || Duration::ZERO
        )
        .is_err()
    );

    let (events, rx) = mpsc::channel();
    let failed = FeedbackWorker::start_with(
        &map(),
        move || {
            let mock = Mock {
                events,
                fail: Some(report(false, 4)),
                stall: None,
            };
            RelayBank::new(mock, 4, &bindings()).map(Some)
        },
        || Duration::ZERO,
    );
    assert_eq!(failed.err().unwrap().kind(), io::ErrorKind::WriteZero);
    for channel in CHANNELS {
        assert_eq!(
            rx.recv_timeout(GUARD).unwrap().1,
            Event::Write(report(false, channel))
        );
    }
    assert_eq!(rx.recv_timeout(GUARD).unwrap().1, Event::Close);
}

/// #542 W3. The first packet is already in the real sender ring when the
/// remaining four overflow it. Loss cancels local output, never UDP.
#[test]
fn producer_loss_reaches_tap_before_any_activation() {
    let socket = listener();
    let (mut tx, rx) = telemetry_channel_unclamped(1);
    let batch = encode(&mut TelemetryEncoder::new(), 0, &state());
    assert!(!tx.push_batch(&batch));
    assert_eq!(tx.dropped(), 4);
    let mut rig = Rig::new(false, None);
    let mut input = rig.input.take().unwrap();
    let sender = TelemetrySender::new(rx, socket.local_addr().unwrap())
        .unwrap()
        .spawn_with_tap(POLL, move |p, lost| {
            assert_eq!(lost, 4);
            assert!(!input.observe(p, lost));
        })
        .unwrap();
    receive(&socket, &batch.datagrams()[0]);
    rig.closed();
    assert!(tx.push(&batch.datagrams()[1]));
    receive(&socket, &batch.datagrams()[1]);
    let sender = sender.stop().unwrap();
    assert_eq!(
        (sender.sent(), sender.send_errors(), sender.dropped()),
        (4, 0, 4)
    );
    expect_off(&socket, 0, None);
    assert!(rig.stop().is_err());
}

/// #542 W3/W4. The first ON is in flight. Even with 64 pending packets the
/// sender can cancel before the second mapped ON or any queued GI update.
#[test]
fn full_queue_cancellation_does_not_wait_for_a_blocked_writer() {
    enum End {
        Overflow,
        PacketLoss,
        IdleLoss,
        Disconnect,
    }
    for end in [
        End::Overflow,
        End::PacketLoss,
        End::IdleLoss,
        End::Disconnect,
    ] {
        let mut rig = Rig::new(true, None);
        let batch = encode(&mut TelemetryEncoder::new(), 9, &state());
        let packets = batch.datagrams();
        assert!(rig.input().observe(Some(&packets[0]), 0));
        rig.writes(true, &[4]);
        for _ in 0..64 {
            assert!(rig.input().observe(None, 0));
            assert!(rig.input().observe(Some(&packets[4]), 0));
        }
        match end {
            End::Overflow => assert!(!rig.input().observe(Some(&packets[1]), 0)),
            End::PacketLoss => assert!(!rig.input().observe(Some(&packets[1]), 1)),
            End::IdleLoss => assert!(!rig.input().observe(None, 1)),
            End::Disconnect => drop(rig.input.take()),
        }
        if let Some(input) = &mut rig.input {
            assert!(!input.observe(None, 0));
            assert!(!input.observe(Some(&packets[4]), 0));
        }
        rig.release.take().unwrap().send(()).unwrap();
        if matches!(end, End::Disconnect) {
            rig.closed();
            rig.stop().unwrap();
        } else {
            rig.fault();
        }
    }
}

/// #542 W3. Loss is terminal even on an empty inlet and an immediate
/// concurrent operator stop cannot turn that known failure into success.
#[test]
fn loss_needs_no_queued_packets_or_subsequent_traffic() {
    let batch = encode(&mut TelemetryEncoder::new(), 0, &state());
    for packet in [None, Some(&batch.datagrams()[0])] {
        let mut rig = Rig::new(false, None);
        assert!(!rig.input().observe(packet, 1));
        assert!(!rig.input().observe(None, 0));
        assert!(rig.stop().is_err());
        rig.closed();
    }
}

/// #542 W4. The clock advances exactly one pulse window while the first
/// write is stalled. A waiting full-state chunk may not activate at expiry.
#[test]
fn queued_packet_expires_at_one_hundred_milliseconds() {
    let mut rig = Rig::new(true, None);
    let batch = encode(&mut TelemetryEncoder::new(), 5, &state());
    let packets = batch.datagrams();
    assert!(rig.input().observe(Some(&packets[4]), 0));
    rig.writes(true, &[3]);
    assert!(rig.input().observe(Some(&packets[0]), 0));
    rig.at(100);
    rig.release.take().unwrap().send(()).unwrap();
    rig.writes(false, &[3]); // Expired pulse. No second ON.
    rig.fault();
}

/// #542 W4. Idle timer polls expire a held level without traffic. A changed
/// nonzero value cannot extend it, and cooldown needs a fresh falling edge.
#[test]
fn silent_timer_and_fresh_edge_after_cooldown() {
    let mut rig = Rig::new(false, None);
    let mut encoder = TelemetryEncoder::new();
    let mut st = TelemetryState::new();
    st.gi[31] = 0.25;
    rig.send(&encode(&mut encoder, 0, &st));
    rig.writes(true, &[3]);

    rig.at(50);
    st.gi[31] = 0.5;
    rig.send(&encode(&mut encoder, 1, &st));
    st.switches[0] = true;
    rig.send(&encode(&mut encoder, 2, &st));
    rig.writes(true, &[4, 2]); // Prior level change now acknowledged.

    rig.at(100);
    rig.writes(false, &[3]); // No packet or manual polling.
    rig.at(150);
    rig.writes(false, &[4, 2]);

    rig.at(250);
    st.gi[31] = 1.0;
    st.switches[0] = false;
    rig.send(&encode(&mut encoder, 3, &st));
    st.switches[0] = true;
    rig.send(&encode(&mut encoder, 4, &st));
    rig.writes(true, &[4, 2]); // No retrigger for the held GI.
    st.gi[31] = 0.0;
    rig.send(&encode(&mut encoder, 5, &st));
    st.gi[31] = 1.0;
    rig.send(&encode(&mut encoder, 6, &st));
    rig.writes(true, &[3]);
    rig.stop().unwrap();
    rig.closed();
}

/// #542 W4. A backwards worker clock disarms during silence.
#[test]
fn backwards_clock_is_terminal() {
    let mut rig = Rig::new(false, None);
    rig.at(10);
    rig.send(&encode(&mut TelemetryEncoder::new(), 5, &state()));
    rig.writes(true, &CHANNELS);
    rig.at(9);
    rig.fault();
}

/// #542 W4. A live session cannot recover at a lower tick, even on a full
/// v1 restart. It cannot switch versions or begin on an untrusted delta.
#[test]
fn rejects_initial_delta_tick_regressions_and_version_changes() {
    let mut encoder = TelemetryEncoder::new();
    let _ = encode(&mut encoder, 0, &TelemetryState::new());
    let delta = encode(&mut encoder, 9, &state());
    let mut rig = Rig::new(false, None);
    let _ = rig.input().observe(Some(&delta.datagrams()[0]), 0);
    rig.fault();

    let v1 = encode(&mut TelemetryEncoder::new(), 10, &state());
    let v2 = encode(&mut TelemetryEncoder::with_session_id(8), 10, &state());
    let restart = encode(&mut TelemetryEncoder::new(), 1, &state());
    for (first, rejected) in [(&v1, &delta), (&v1, &restart), (&v1, &v2), (&v2, &v1)] {
        let mut rig = Rig::new(false, None);
        rig.send(first);
        rig.writes(true, &CHANNELS);
        let _ = rig.input().observe(Some(&rejected.datagrams()[0]), 0);
        rig.fault();
    }
}

/// #542 W4. A late delta can be newer than the last full state and even
/// target an unrelated, unchanged source. Local output must still disarm.
#[test]
fn rejects_late_delta_above_the_full_state_tick() {
    let mut rig = Rig::new(false, None);
    let mut encoder = TelemetryEncoder::new();
    let mut st = TelemetryState::new();
    rig.send(&encode(&mut encoder, 0, &st));
    st.gi[31] = 1.0;
    let late = encode(&mut encoder, 1, &st);
    st.switches[0] = true;
    rig.send(&encode(&mut encoder, 2, &st));
    rig.writes(true, &[4, 2]);
    let _ = rig.input().observe(Some(&late.datagrams()[0]), 0);
    rig.fault();
}

/// #542 W4. A panicking worker still closes its inlet and attempts all
/// bound OFF writes before the joining owner observes the error.
#[test]
fn worker_panic_closes_inlet_and_propagates_through_stop() {
    struct PanicOnRise(Mock);
    impl Transport for PanicOnRise {
        fn write(&mut self, report: &[u8; 9]) -> io::Result<()> {
            assert_ne!(report[1], 0xff, "injected worker panic");
            self.0.write(report)
        }
    }
    let (events, rx) = mpsc::channel();
    let (worker, mut input) = FeedbackWorker::start_with(
        &map(),
        move || {
            let device = PanicOnRise(Mock {
                events,
                stall: None,
                fail: None,
            });
            RelayBank::new(device, 4, &bindings()).map(Some)
        },
        || Duration::ZERO,
    )
    .unwrap()
    .unwrap();
    let batch = encode(&mut TelemetryEncoder::new(), 0, &state());
    let _ = input.observe(Some(&batch.datagrams()[0]), 0);
    for channel in CHANNELS.into_iter().chain(CHANNELS) {
        assert_eq!(
            rx.recv_timeout(GUARD).unwrap().1,
            Event::Write(report(false, channel))
        );
    }
    assert_eq!(rx.recv_timeout(GUARD).unwrap().1, Event::Close);
    assert!(!input.observe(None, 0));
    assert!(worker.stop().is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    /// #542 W4/W5. All equal-tick full chunks are legal. Any other v2
    /// generation is terminal, including newer and wrapping generations.
    #[test]
    fn refuses_foreign_session(id in any::<u64>(), offset in 1..=u64::MAX) {
        let mut rig = Rig::new(false, None);
        let full = encode(&mut TelemetryEncoder::with_session_id(id), 0, &state());
        rig.send(&full);
        rig.writes(true, &CHANNELS);
        let foreign = encode(&mut TelemetryEncoder::with_session_id(id.wrapping_add(offset)), 1, &state());
        let _ = rig.input().observe(Some(&foreign.datagrams()[0]), 0);
        rig.fault();
    }

    /// #542 W4/W5. Exercise the live admission check on arbitrary bounded
    /// inputs. An invalid packet cannot advance a session.
    #[test]
    fn malformed_stream_is_safe(bytes in prop::collection::vec(any::<u8>(), 0..=1500)) {
        let mut stream = Stream::default();
        if stream.admit(&bytes).is_err() {
            prop_assert!(stream.last.is_none());
        }
    }
}
