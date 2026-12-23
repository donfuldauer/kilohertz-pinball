//! #542 KP-245. Exercise the local telemetry handoff without opening any hardware.
#![cfg(any(target_os = "linux", target_os = "macos"))]

use std::io;
use std::net::UdpSocket;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, ThreadId};
use std::time::Duration;

use pin_app::dof::{DofMapEntry, DofSourceKind, ResolvedDofMap};
use pin_app::feedback::{
    Binding, FeedbackInput, FeedbackWorker, HARDWARE_STATUS, RelayBank, Transport,
};
use pin_app::orchestrator::{TelemetryLink, open_telemetry};
use pin_audio::telemetry::{
    Datagram, DatagramBatch, TelemetryEncoder, TelemetrySender, TelemetryState,
    telemetry_channel_unclamped,
};
use pin_core::schema::table::DofElementType;
use proptest::prelude::*;

// Only a deadlock guard for synchronous evidence. All pulse times come from the manual clock.
const GUARD: Duration = Duration::from_secs(10);

fn receive<T>(rx: &mpsc::Receiver<T>) -> T {
    rx.recv_timeout(GUARD).expect("missing test event")
}

// In wire order the five chunks hit [6, 2], [8], [1], [5], [4]. The first switch fans out.
// Match type AND number, even when the source id or logical number recurs under another type.
fn map() -> ResolvedDofMap {
    use DofElementType::{G, L, S, W};
    use DofSourceKind::{Coil, Gi, Lamp, Switch};

    let entry = |source, id, element_type, number| DofMapEntry {
        source,
        id,
        name: format!("{source:?}_{id}"),
        element_type,
        number,
    };
    ResolvedDofMap {
        rom_name: "worker".into(),
        table_name: "Worker test".into(),
        entries: vec![
            entry(Gi, 31, G, 7),
            entry(Switch, 1, W, 7),
            entry(Lamp, 73, L, 7),
            entry(Coil, 127, S, 7),
            entry(Switch, 255, W, 8),
            entry(Switch, 1, S, 8),
        ],
    }
}

fn bindings() -> [Binding; 6] {
    use DofElementType::{G, L, S, W};
    [
        (S, 7, 1),
        (W, 7, 6),
        (G, 7, 4),
        (S, 8, 2),
        (L, 7, 5),
        (W, 8, 8),
    ]
    .map(|(element_type, number, channel)| Binding {
        element_type,
        number,
        channel,
    })
}

type Report = [u8; 9];

const fn on(channel: u8) -> Report {
    [0, 0xff, channel, 0, 0, 0, 0, 0, 0]
}

const fn off(channel: u8) -> Report {
    [0, 0xfd, channel, 0, 0, 0, 0, 0, 0]
}

const ALL_OFF: [Report; 6] = [off(1), off(6), off(4), off(2), off(5), off(8)];
const WIRE_ORDER: [u8; 6] = [6, 2, 8, 1, 5, 4];

fn lit() -> TelemetryState {
    let mut state = TelemetryState::new();
    state.switches[1] = true;
    state.switches[255] = true;
    state.coils[127] = true;
    state.lamps[73] = 0.25;
    state.gi[31] = 0.5;
    state.magnets[31] = 1.0;
    state
}

fn encode(encoder: &mut TelemetryEncoder, tick: u64, state: &TelemetryState) -> DatagramBatch {
    let mut batch = DatagramBatch::new();
    encoder.encode_tick(tick, state, &[], &mut batch);
    batch
}

fn first() -> Datagram {
    encode(&mut TelemetryEncoder::new(), 1, &lit()).datagrams()[0]
}

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Open,
    Write(Report),
    Closed,
}

struct Device {
    events: mpsc::Sender<(ThreadId, Event)>,
    pause: Option<mpsc::Receiver<()>>,
    fail: Option<Report>,
}

impl Device {
    fn emit(&self, event: Event) {
        // The observing test can already be unwinding.
        let _ = self.events.send((thread::current().id(), event));
    }
}

impl Transport for Device {
    fn write(&mut self, report: &Report) -> io::Result<()> {
        self.emit(Event::Write(*report));
        if report[1] == 0xff
            && let Some(resume) = self.pause.take()
        {
            resume.recv_timeout(GUARD).map_err(io::Error::other)?;
        }
        if self.fail == Some(*report) {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.emit(Event::Closed);
    }
}

struct Trace {
    events: mpsc::Receiver<(ThreadId, Event)>,
    owner: ThreadId,
    millis: Arc<AtomicU64>,
}

impl Trace {
    fn set_ms(&self, value: u64) {
        self.millis.store(value, Ordering::SeqCst);
    }

    fn expect(&self, event: Event) {
        assert_eq!(receive(&self.events), (self.owner, event));
    }

    fn reports(&self, reports: &[Report]) {
        for report in reports {
            self.expect(Event::Write(*report));
        }
    }

    fn shutdown(&self) {
        self.reports(&ALL_OFF);
        self.expect(Event::Closed);
    }

    // A timer or the bank's own failure handling may also have requested OFF.
    // Every subsequent attempt must be bound, OFF, and end with the full shutdown pass.
    fn fail_closed(&self) {
        let mut attempts = Vec::new();
        loop {
            let (thread, event) = receive(&self.events);
            assert_eq!(thread, self.owner);
            match event {
                Event::Write(report) => {
                    assert!(ALL_OFF.contains(&report), "unexpected report: {report:?}");
                    attempts.push(report);
                }
                Event::Closed => break,
                Event::Open => panic!("reconnected after a fault"),
            }
        }
        assert!(
            attempts.ends_with(&ALL_OFF),
            "incomplete OFF pass: {attempts:?}"
        );
    }
}

type Startup = io::Result<Option<(FeedbackWorker, FeedbackInput)>>;

fn launch(pause: Option<mpsc::Receiver<()>>, fail: Option<Report>) -> (Startup, Trace) {
    let millis = Arc::new(AtomicU64::new(0));
    let clock = Arc::clone(&millis);
    let (events, rx) = mpsc::channel();
    let result = FeedbackWorker::start_with(
        &map(),
        move || {
            let device = Device {
                events,
                pause,
                fail,
            };
            device.emit(Event::Open);
            RelayBank::new(device, 8, &bindings()).map(Some)
        },
        move || Duration::from_millis(clock.load(Ordering::SeqCst)),
    );
    let (owner, event) = rx.try_recv().expect("open must precede return from start");
    assert_ne!(owner, thread::current().id());
    assert_eq!(event, Event::Open);
    (
        result,
        Trace {
            events: rx,
            owner,
            millis,
        },
    )
}

struct Rig {
    // Release a stalled write on unwind before the worker's joining destructor runs.
    resume: Option<mpsc::Sender<()>>,
    worker: FeedbackWorker,
    input: FeedbackInput,
    trace: Trace,
}

impl Rig {
    fn new() -> Self {
        Self::with_device(false, None)
    }

    fn with_device(stall: bool, failure: Option<Report>) -> Self {
        let (tx, rx) = mpsc::channel();
        let (result, trace) = launch(stall.then_some(rx), failure);
        let (worker, input) = result.unwrap().expect("mock device is present");
        for report in ALL_OFF {
            let actual = trace.events.try_recv().expect("startup OFF before handoff");
            assert_eq!(actual, (trace.owner, Event::Write(report)));
        }
        Self {
            resume: stall.then_some(tx),
            worker,
            input,
            trace,
        }
    }

    fn offer(&mut self, batch: &DatagramBatch) {
        for d in batch.datagrams() {
            assert!(self.input.observe(Some(d), 0));
        }
    }

    fn unblock(&mut self) {
        self.resume.take().unwrap().send(()).unwrap();
    }

    fn stop(mut self) {
        self.worker.stop().unwrap();
        self.trace.shutdown();
        assert!(!self.input.observe(Some(&first()), 0));
    }

    fn fault(mut self) {
        self.trace.fail_closed();
        assert!(!self.input.observe(None, 0));
        assert!(!self.input.observe(Some(&first()), 0));
        assert!(self.worker.stop().is_err());
    }
}

/// #542 W2. These are the only native calls. Each is inert before device discovery.
#[test]
fn disabled_missing_map_empty_bindings_and_status() {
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
}

/// #542 W2. The startup handshake distinguishes absence, open failure and a short startup OFF.
#[test]
fn no_device_or_failed_start_never_hands_out_an_input() {
    for fail in [false, true] {
        let (tx, rx) = mpsc::channel();
        let result = FeedbackWorker::start_with::<Device>(
            &map(),
            move || {
                tx.send(thread::current().id()).unwrap();
                if fail {
                    Err(io::Error::other("open failed"))
                } else {
                    Ok(None)
                }
            },
            || Duration::ZERO,
        );
        assert_ne!(rx.try_recv().unwrap(), thread::current().id());
        if fail {
            assert!(result.is_err());
        } else {
            assert!(result.unwrap().is_none());
        }
    }
    let (result, trace) = launch(None, Some(off(6)));
    assert!(result.is_err());
    trace.fail_closed();
}

fn listener() -> UdpSocket {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(GUARD)).unwrap();
    socket
}

fn expect_udp(socket: &UdpSocket, packet: &Datagram) {
    let mut bytes = [0; 2048];
    let len = socket.recv(&mut bytes).unwrap();
    assert_eq!(&bytes[..len], packet.as_bytes());
}

// #542 D, protocol §§8–9. These two records belong only to UDP. Check
// their complete wire contents and empty the socket before a second link.
fn terminal_off(socket: &UdpSocket, tick: u64, session: Option<u64>) {
    let header = if session.is_some() { 24 } else { 16 };
    for (base, count) in [(0, 180), (180, 108)] {
        let mut bytes = [0; 2048];
        let len = socket.recv(&mut bytes).unwrap();
        assert_eq!(len, header + 8 * count);
        assert_eq!(&bytes[..4], b"PNTL");
        assert_eq!(bytes[4], if session.is_some() { 2 } else { 1 });
        assert_eq!(bytes[5], 0);
        assert_eq!(u16::from_le_bytes([bytes[6], bytes[7]]) as usize, count);
        assert_eq!(&bytes[8..16], &tick.to_le_bytes());
        if let Some(id) = session {
            assert_eq!(&bytes[16..24], &id.to_le_bytes());
        }
        for (i, entry) in bytes[header..len].chunks_exact(8).enumerate() {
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
    socket.set_nonblocking(false).unwrap();
}

struct Taps {
    idle: mpsc::Receiver<(ThreadId, u64, bool)>,
    packets: mpsc::Receiver<(ThreadId, Vec<u8>, u64, bool)>,
}

fn tap(mut input: FeedbackInput) -> (impl FnMut(Option<&Datagram>, u64) + Send + 'static, Taps) {
    let (tx, packets) = mpsc::channel();
    let (idle_tx, idle) = mpsc::channel();
    let mut first_idle = Some(idle_tx);
    let callback = move |packet: Option<&Datagram>, dropped| {
        let accepted = input.observe(packet, dropped);
        let id = thread::current().id();
        if let Some(packet) = packet {
            let _ = tx.send((id, packet.as_bytes().to_vec(), dropped, accepted));
        } else if let Some(idle_tx) = first_idle.take() {
            let _ = idle_tx.send((id, dropped, accepted));
        }
    };
    (callback, Taps { idle, packets })
}

/// #542 W1/W2. Compare the plain link and the tapped link with identical v1 and v2 bytes.
#[test]
fn loopback_full_chunks_delta_fanout_and_bound_reports_are_ordered() {
    for (mut encoder, session) in [
        (TelemetryEncoder::new(), None),
        (TelemetryEncoder::with_session_id(90), Some(90)),
    ] {
        let full = encode(&mut encoder, 10, &lit());
        let delta = encode(&mut encoder, 900, &TelemetryState::new());
        assert_eq!((full.len(), delta.len()), (5, 1));
        let udp = listener();
        let addr = udp.local_addr().unwrap();
        let endpoint = addr.to_string();

        let (mut plain_tx, plain) = open_telemetry(&endpoint).unwrap();
        assert_eq!(plain.destination(), addr);
        for batch in [&full, &delta] {
            assert!(plain_tx.push_batch(batch));
            for d in batch.datagrams() {
                expect_udp(&udp, d);
            }
        }
        let baseline = plain.stop();
        terminal_off(&udp, 900, session);
        assert_eq!(
            (baseline.sent, baseline.send_errors, baseline.ring_dropped),
            (8, 0, 0)
        );

        let Rig {
            worker,
            input,
            trace,
            ..
        } = Rig::new();
        let (callback, taps) = tap(input);
        let (mut tx, link) = TelemetryLink::open_with_tap(&endpoint, callback).unwrap();
        assert_eq!(link.destination(), addr);
        let (sender, drops, accepted) = receive(&taps.idle);
        assert_eq!((drops, accepted), (0, true));
        assert_ne!(sender, thread::current().id());
        assert_ne!(sender, trace.owner);
        for (batch, expected) in [(&full, WIRE_ORDER.map(on)), (&delta, WIRE_ORDER.map(off))] {
            assert!(tx.push_batch(batch));
            for packet in batch.datagrams() {
                expect_udp(&udp, packet);
                // The tap must already have run when the UDP packet arrives.
                let observed = taps.packets.try_recv().unwrap();
                assert_eq!(observed, (sender, packet.as_bytes().to_vec(), 0, true));
            }
            trace.reports(&expected);
        }
        let report = link.stop();
        terminal_off(&udp, 900, session);
        assert_eq!(report.sent, baseline.sent);
        assert_eq!(report.send_errors, baseline.send_errors);
        assert_eq!(report.ring_dropped, baseline.ring_dropped);
        assert_eq!(tx.dropped(), 0);
        assert_eq!(
            taps.packets.try_recv(),
            Err(mpsc::TryRecvError::Disconnected)
        );
        trace.shutdown();
        worker.stop().unwrap();
    }
}

/// #542 W1. A bad endpoint preserves the ordinary error. Dropping a running link closes its inlet.
#[test]
fn link_error_and_drop_both_release_the_callback() {
    let bad = "127.0.0.1:invalid";
    let ordinary = open_telemetry(bad).err().expect("invalid port");
    let Rig {
        worker,
        input,
        trace,
        ..
    } = Rig::new();
    let result = TelemetryLink::open_with_tap(bad, tap(input).0);
    assert_eq!(result.err().unwrap(), ordinary);
    trace.shutdown();
    worker.stop().unwrap();

    let Rig {
        worker,
        input,
        trace,
        ..
    } = Rig::new();
    let udp = listener();
    let (mut tx, link) =
        TelemetryLink::open_with_tap(&udp.local_addr().unwrap().to_string(), tap(input).0).unwrap();
    assert!(tx.push(&first()));
    expect_udp(&udp, &first());
    trace.reports(&[on(6), on(2)]);
    drop(link);
    trace.shutdown();
    worker.stop().unwrap();
}

/// #542 W1/W4. A local write error is terminal for actuation only. UDP keeps sending.
#[test]
fn local_failure_cannot_stop_udp_or_reconnect() {
    let Rig {
        worker,
        input,
        trace,
        resume,
    } = Rig::with_device(true, Some(on(2)));
    let udp = listener();
    let (callback, taps) = tap(input);
    let (mut tx, link) =
        TelemetryLink::open_with_tap(&udp.local_addr().unwrap().to_string(), callback).unwrap();
    let full = encode(&mut TelemetryEncoder::new(), 1, &lit());
    let packets = full.datagrams();
    assert!(tx.push(&packets[0]));
    expect_udp(&udp, &packets[0]);
    let (sender, bytes, drops, accepted) = receive(&taps.packets);
    assert_eq!(bytes, packets[0].as_bytes());
    assert_eq!((drops, accepted), (0, true));
    trace.reports(&[on(6)]);
    resume.unwrap().send(()).unwrap();
    trace.reports(&[on(2)]);
    trace.fail_closed();
    assert!(worker.stop().is_err());

    for d in &packets[1..] {
        assert!(tx.push(d));
        expect_udp(&udp, d);
        assert_eq!(
            receive(&taps.packets),
            (sender, d.as_bytes().to_vec(), 0, false)
        );
    }
    let report = link.stop();
    terminal_off(&udp, 1, None);
    assert_eq!(
        taps.packets.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    );
    assert_eq!(
        (report.sent, report.send_errors, report.ring_dropped),
        (7, 0, 0)
    );
}

/// #542 W1/W3. Loss predating sender startup must veto even the first pending ON.
#[test]
fn producer_loss_reaches_packet_and_idle_taps_without_affecting_udp() {
    let Rig {
        worker,
        input,
        trace,
        ..
    } = Rig::new();
    let (mut tx, rx) = telemetry_channel_unclamped(1);
    let packet = first();
    assert!(tx.push(&packet));
    assert!(!tx.push(&packet));
    assert_eq!(tx.dropped(), 1);

    let udp = listener();
    let (callback, taps) = tap(input);
    let handle = TelemetrySender::new(rx, udp.local_addr().unwrap())
        .unwrap()
        .spawn_with_tap(Duration::from_millis(1), callback)
        .unwrap();
    expect_udp(&udp, &packet);
    let (sender, dropped, accepted) = receive(&taps.idle);
    assert_eq!((dropped, accepted), (1, false));
    let refused = (sender, packet.as_bytes().to_vec(), 1, false);
    assert_eq!(receive(&taps.packets), refused);
    trace.fail_closed();
    assert!(worker.stop().is_err());

    assert!(tx.push(&packet));
    expect_udp(&udp, &packet);
    assert_eq!(receive(&taps.packets), refused);
    let stopped = handle.stop().unwrap();
    terminal_off(&udp, 1, None);
    assert_eq!(
        taps.packets.try_recv(),
        Err(mpsc::TryRecvError::Disconnected)
    );
    assert_eq!(
        (stopped.sent(), stopped.send_errors(), stopped.dropped()),
        (4, 0, 1)
    );
}

fn stalled_with_backlog() -> Rig {
    let mut rig = Rig::with_device(true, None);
    let full = encode(&mut TelemetryEncoder::new(), 1, &lit());
    let chunks = full.datagrams();
    assert!(rig.input.observe(Some(&chunks[0]), 0));
    rig.trace.reports(&[on(6)]); // Already in flight. Channel 2 in this same chunk must not start.
    for _ in 0..65 {
        assert!(rig.input.observe(None, 0));
    }
    for _ in 0..64 {
        assert!(rig.input.observe(Some(&chunks[1]), 0));
    }
    rig
}

/// #542 W3/W4. Exactly 64 pending packets fit. Overflow is terminal even after the queue clears.
#[test]
fn overflow_cancels_pending_fanout_and_queued_channels_without_waiting_for_usb() {
    let mut rig = stalled_with_backlog();
    assert!(!rig.input.observe(Some(&first()), 0));
    assert!(!rig.input.observe(None, 0));
    assert!(!rig.input.observe(Some(&first()), 0));
    rig.unblock();
    rig.fault();
}

/// #542 W3/W4. Clean producer loss cancels pending updates even with no room for a stop message.
#[test]
fn disconnect_with_full_queue_does_not_drain_actuation() {
    let rig = stalled_with_backlog();
    drop(rig.input);
    rig.resume.unwrap().send(()).unwrap();
    rig.trace.shutdown();
    rig.worker.stop().unwrap();
}

/// #542 W3. A nonzero upstream count is terminal with or without a packet.
#[test]
fn upstream_loss_on_packet_or_idle_cannot_be_reset() {
    for packet in [Some(first()), None] {
        let mut rig = Rig::new();
        let mut state = TelemetryState::new();
        state.coils[127] = true;
        rig.offer(&encode(&mut TelemetryEncoder::new(), 1, &state));
        rig.trace.reports(&[on(1)]);
        assert!(!rig.input.observe(packet.as_ref(), 1));
        assert!(!rig.input.observe(Some(&first()), 0));
        rig.fault();
    }
}

/// #542 W4. stop and Drop join with the inlet still alive. Neither leaves a live output.
#[test]
fn operator_stop_and_drop_with_live_input_are_terminal() {
    for explicit in [false, true] {
        let mut rig = Rig::new();
        assert!(rig.input.observe(Some(&first()), 0));
        rig.trace.reports(&[on(6), on(2)]);
        if explicit {
            rig.stop();
        } else {
            drop(rig.worker);
            rig.trace.shutdown();
            assert!(!rig.input.observe(None, 0));
            assert!(!rig.input.observe(Some(&first()), 0));
        }
    }
}

/// #542 W4. Losing a report with four channels already active must disarm before the next update.
#[test]
fn failed_write_turns_every_binding_off_and_cancels_the_rest_of_the_packet() {
    let mut rig = Rig::with_device(true, Some(on(5)));
    let mut encoder = TelemetryEncoder::new();
    let mut state = lit();
    state.lamps[73] = 0.0;
    state.gi[31] = 0.0;
    rig.offer(&encode(&mut encoder, 10, &state));
    rig.trace.reports(&[on(6)]);
    let delta = encode(&mut encoder, 11, &lit());
    assert_eq!(delta.len(), 1);
    rig.offer(&delta);
    rig.unblock();
    rig.trace.reports(&[on(2), on(8), on(1), on(5)]);
    rig.fault();
}

/// #542 W4. No packet, stop or explicit poll drives the 100 ms cutoff. A rise at 99 ms
/// after actual OFF is suppressed and holding it through cooldown cannot create a new edge.
#[test]
fn silence_expires_a_pulse_and_cooldown_requires_a_fresh_rise() {
    let mut rig = Rig::new();
    let mut encoder = TelemetryEncoder::new();
    let mut state = TelemetryState::new();
    // A lamp ON in chunk four wouldn't acknowledge the queued fifth chunk before
    // advancing by a full expiry window. A one-packet delta leaves no pending work.
    rig.offer(&encode(&mut encoder, 1, &state));
    state.lamps[73] = 0.25;
    rig.offer(&encode(&mut encoder, 10, &state));
    rig.trace.reports(&[on(5)]);
    rig.trace.set_ms(100);
    rig.trace.reports(&[off(5)]);

    rig.trace.set_ms(199);
    state.lamps[73] = 0.0;
    rig.offer(&encode(&mut encoder, 20, &state));
    state.lamps[73] = 0.5;
    state.gi[31] = 1.0;
    rig.offer(&encode(&mut encoder, 21, &state));
    // GI follows the lamp in the wire stream and acknowledges its processing.
    rig.trace.reports(&[on(4)]);

    rig.trace.set_ms(200);
    state.lamps[73] = 0.75;
    state.gi[31] = 0.0;
    rig.offer(&encode(&mut encoder, 22, &state));
    rig.trace.reports(&[off(4)]);
    state.lamps[73] = 0.0;
    rig.offer(&encode(&mut encoder, 23, &state));
    state.lamps[73] = 1.0;
    rig.offer(&encode(&mut encoder, 24, &state));
    rig.trace.reports(&[on(5)]);
    rig.stop();
}

/// #542 W4. A second nonzero at 99 ms cannot extend or restart the original pulse.
#[test]
fn changing_brightness_does_not_extend_an_active_pulse() {
    let mut rig = Rig::new();
    let mut encoder = TelemetryEncoder::new();
    let mut state = TelemetryState::new();
    state.lamps[73] = 0.1;
    rig.offer(&encode(&mut encoder, 10, &state));
    rig.trace.reports(&[on(5)]);
    rig.trace.set_ms(99);
    state.lamps[73] = 0.9;
    state.gi[31] = 1.0;
    rig.offer(&encode(&mut encoder, 11, &state));
    rig.trace.reports(&[on(4)]);
    rig.trace.set_ms(100);
    rig.trace.reports(&[off(5)]);
    rig.stop();
}

fn stalled_at_age(ms: u64) -> Rig {
    let mut rig = Rig::with_device(true, None);
    let mut state = lit();
    state.switches[1] = false;
    let batch = encode(&mut TelemetryEncoder::new(), 10, &state);
    let chunks = batch.datagrams();
    assert!(rig.input.observe(Some(&chunks[0]), 0));
    assert!(rig.input.observe(Some(&chunks[1]), 0));
    rig.trace.reports(&[on(8)]);
    assert!(rig.input.observe(Some(&chunks[2]), 0));
    rig.trace.set_ms(ms);
    rig.unblock();
    rig
}

/// #542 W4. An ON queued for exactly 100 ms has expired, even on the same full-state tick.
#[test]
fn queued_at_deadline_fails_closed() {
    stalled_at_age(100).fault();
}

/// #542 W4. A 99 ms wait is valid. The new pulse gets 100 ms from actual service.
#[test]
fn queued_just_before_deadline_uses_live_service_time() {
    let mut rig = stalled_at_age(99);
    rig.trace.reports(&[on(1)]);
    rig.trace.set_ms(100);
    rig.trace.reports(&[off(8)]);
    let full = encode(&mut TelemetryEncoder::new(), 10, &lit());
    assert!(rig.input.observe(Some(&full.datagrams()[3]), 0));
    rig.trace.reports(&[on(5)]);
    rig.trace.set_ms(199);
    rig.trace.reports(&[off(1)]);
    rig.stop();
}

/// #542 W4. A backward safety clock must disarm even during an otherwise quiet session.
#[test]
fn clock_reversal_during_silence_is_terminal() {
    let mut rig = Rig::new();
    rig.trace.set_ms(10);
    assert!(rig.input.observe(Some(&first()), 0));
    rig.trace.reports(&[on(6), on(2)]);
    rig.trace.set_ms(9);
    rig.fault();
}

/// #542 W4. Deltas cannot arm an uninitialized bank in either version.
#[test]
fn initial_delta_is_terminal() {
    for mut encoder in [
        TelemetryEncoder::new(),
        TelemetryEncoder::with_session_id(7),
    ] {
        let mut rig = Rig::new();
        let full = encode(&mut encoder, 20, &TelemetryState::new());
        let delta = encode(&mut encoder, 21, &lit());
        assert_eq!(delta.len(), 1);
        // The worker may have rejected this initial delta before observe returns.
        // In that case refusal must already be permanent, even before the final OFFs.
        if !rig.input.observe(Some(&delta.datagrams()[0]), 0) {
            assert!(!rig.input.observe(None, 0));
            assert!(!rig.input.observe(Some(&full.datagrams()[0]), 0));
        }
        rig.fault();
    }
}

/// #542 W4. An older delta must end the live session even if newer than the last full
/// and it changes a different source from the most recent accepted packet.
#[test]
fn older_tick_after_a_gap_is_terminal() {
    for mut encoder in [
        TelemetryEncoder::new(),
        TelemetryEncoder::with_session_id(7),
    ] {
        let mut rig = Rig::with_device(true, None);
        let mut state = TelemetryState::new();
        rig.offer(&encode(&mut encoder, 20, &state));
        state.switches[1] = true;
        let old = encode(&mut encoder, 21, &state);
        state.coils[127] = true;
        rig.offer(&encode(&mut encoder, 40, &state));
        rig.trace.reports(&[on(1)]);
        rig.offer(&old);
        rig.unblock();
        rig.fault();
    }
}

fn reject_transition(mut initial: TelemetryEncoder, mut next: TelemetryEncoder, tick: u64) {
    let mut rig = Rig::with_device(true, None);
    let mut state = TelemetryState::new();
    state.gi[31] = 1.0;
    let full = encode(&mut initial, 20, &state);
    assert_eq!(full.len(), 5);
    rig.offer(&full);
    rig.trace.reports(&[on(4)]); // Fifth chunk acknowledged before offering the new full state.
    let changed = encode(&mut next, tick, &lit());
    assert!(rig.input.observe(Some(&changed.datagrams()[0]), 0));
    rig.unblock();
    rig.fault();
}

/// #542 W4. A backward full-state tick, version change or newer session cannot re-arm.
#[test]
fn live_session_rejects_restart_downgrade_upgrade_and_newer_generation() {
    let v1 = TelemetryEncoder::new;
    let v2 = TelemetryEncoder::with_session_id;
    reject_transition(v1(), v1(), 19);
    reject_transition(v2(7), v2(7), 19);
    reject_transition(v2(7), v1(), 21);
    reject_transition(v1(), v2(7), 21);
    reject_transition(v2(7), v2(8), 21);
    reject_transition(v2(u64::MAX), v2(0), 21);
    reject_transition(v2(0), v2(1 << 63), 21);
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 16,
        max_shrink_iters: 32,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// #542 W5. Whatever the generation and nonzero wrapping distance, accept all five
    /// equal-tick full chunks from the owner and refuse a foreign session before its first ON.
    #[test]
    fn different_v2_generations_never_share_a_live_bank(
        initial in any::<u64>(), distance in 1..=u64::MAX,
    ) {
        reject_transition(
            TelemetryEncoder::with_session_id(initial),
            TelemetryEncoder::with_session_id(initial.wrapping_add(distance)),
            21,
        );
    }
}
