use super::*;
use crate::dof::{DofMapEntry, DofSourceKind};
use crate::orchestrator::{TelemetryLink, TelemetryReport};
use pin_audio::telemetry::{DatagramBatch, TelemetryEncoder, TelemetryState};
use pin_core::schema::table::DofElementType::L;
use proptest::prelude::*;
use std::net::UdpSocket;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc;
use std::thread;

// Deadlock guard only. The worker and inlet use the same injected clock.
const GUARD: Duration = Duration::from_secs(15);

fn map(id: u16) -> ResolvedDofMap {
    ResolvedDofMap {
        rom_name: String::new(),
        table_name: String::new(),
        entries: vec![DofMapEntry {
            source: DofSourceKind::Lamp,
            id,
            name: String::new(),
            element_type: L,
            number: 7,
        }],
    }
}

fn binding(channel: u8) -> Binding {
    Binding {
        element_type: L,
        number: 7,
        channel,
    }
}

// An independent switch on channel 8 acknowledges preceding muted packets
// before we send a valid lamp rise. It cannot be mistaken for that rise.
fn marked_map(id: u16) -> ResolvedDofMap {
    let mut map = map(id);
    map.entries.push(DofMapEntry {
        source: DofSourceKind::Switch,
        id: 0,
        name: String::new(),
        element_type: L,
        number: 8,
    });
    map
}

fn packet(encoder: &mut TelemetryEncoder, tick: u64, id: u16, level: f32) -> DatagramBatch {
    encode(encoder, tick, id, level, false)
}

fn encode(
    encoder: &mut TelemetryEncoder,
    tick: u64,
    id: u16,
    level: f32,
    marker: bool,
) -> DatagramBatch {
    let mut state = TelemetryState::new();
    state.lamps[usize::from(id)] = level;
    state.switches[0] = marker;
    let mut batch = DatagramBatch::new();
    encoder.encode_tick(tick, &state, &[], &mut batch);
    batch
}

fn send(tap: &mut impl FnMut(Option<&Datagram>, u64), batch: &DatagramBatch) {
    for d in batch.datagrams() {
        tap(Some(d), 0);
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Event {
    Open(u8),
    Write([u8; 9]),
    Close(u8),
}

struct Device {
    channel: u8,
    events: mpsc::Sender<Event>,
    effect: Effect,
    initialized: bool,
}

enum Effect {
    None,
    Fail(bool),
    AdvanceOnClose(Arc<AtomicU64>, u64),
}

impl Transport for Device {
    fn write(&mut self, report: &[u8; 9]) -> io::Result<()> {
        let _ = self.events.send(Event::Write(*report));
        if self.initialized && matches!(self.effect, Effect::Fail(on) if on == (report[1] == 0xff))
        {
            return Err(io::Error::other("injected output failure"));
        }
        self.initialized = true;
        Ok(())
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        if let Effect::AdvanceOnClose(ref clock, value) = self.effect {
            clock.store(value, Ordering::SeqCst);
        }
        let _ = self.events.send(Event::Close(self.channel));
    }
}

struct Trace {
    tx: mpsc::Sender<Event>,
    rx: mpsc::Receiver<Event>,
}

impl Trace {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self { tx, rx }
    }

    fn factory(
        &self,
        channel: u8,
    ) -> impl FnOnce() -> io::Result<Option<RelayBank<Device>>> + use<> {
        self.open(channel, false, Effect::None)
    }

    fn open(
        &self,
        channel: u8,
        marker: bool,
        effect: Effect,
    ) -> impl FnOnce() -> io::Result<Option<RelayBank<Device>>> + use<> {
        let events = self.tx.clone();
        move || {
            events.send(Event::Open(channel)).unwrap();
            let bindings = [
                binding(channel),
                Binding {
                    number: 8,
                    ..binding(8)
                },
            ];
            let device = Device {
                channel,
                events,
                effect,
                initialized: false,
            };
            RelayBank::new(device, 8, &bindings[..if marker { 2 } else { 1 }]).map(Some)
        }
    }

    fn event(&self, expected: Event) {
        assert_eq!(self.rx.recv_timeout(GUARD).unwrap(), expected);
    }

    fn write(&self, channel: u8, on: bool) {
        self.event(Event::Write([
            0,
            if on { 0xff } else { 0xfd },
            channel,
            0,
            0,
            0,
            0,
            0,
            0,
        ]));
    }

    fn opened(&self, channel: u8) {
        self.event(Event::Open(channel));
        self.write(channel, false);
    }

    fn closed(&self, channel: u8) {
        self.write(channel, false);
        self.event(Event::Close(channel));
    }

    fn marked_close(&self, channel: u8) {
        self.write(channel, false);
        self.write(8, false);
        self.event(Event::Close(channel));
    }

    fn latched(&self, owner: &mut FeedbackSessions) {
        assert!(owner.check().is_err());
        assert!(owner.stop().is_err());
        assert!(owner.arm(false, None, &[]).is_err());
        assert!(owner.arm_with(&map(0), self.factory(1)).is_err());
        // Every attempted start has completed its handshake or joined.
        assert!(matches!(self.rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
    }
}

/// #542 S1. Caller errors are recoverable. Idle passes and a duplicate tap
/// cannot consume the first pre-tick full state, even its fifth chunk.
#[test]
fn pre_tick_activation_and_inert_settings() {
    let mut owner = FeedbackSessions::with_clock(|| Duration::ZERO);
    let trace = Trace::new();
    let map = map(255);
    assert!(owner.arm_with(&map, trace.factory(1)).is_err());
    drop(owner.tap().unwrap()); // An unused tap may be abandoned.
    let mut tap = owner.tap().unwrap();
    tap(None, 0);
    assert!(owner.tap().is_err());
    assert!(owner.arm_with(&map, trace.factory(5)).unwrap());
    trace.opened(5);
    send(&mut tap, &packet(&mut TelemetryEncoder::new(), 9, 255, 0.5));
    trace.write(5, true);
    owner.check().unwrap();
    assert!(!owner.arm(false, Some(&map), &[binding(5)]).unwrap());
    trace.closed(5);
    assert!(!owner.arm(true, None, &[binding(5)]).unwrap());
    assert!(!owner.arm(true, Some(&map), &[]).unwrap());
    assert!(!owner.arm_with::<Device>(&map, || Ok(None)).unwrap());
    owner.stop().unwrap();
    owner.stop().unwrap();
    drop(tap);
    owner.check().unwrap();
}

/// #542 S1/S2. One typed producer and one loopback sender survive a pause,
/// disabled changes and a different bank. All UDP datagrams stay identical.
#[test]
fn same_link_replacement_preserves_every_datagram_and_counter() {
    let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
    socket.set_read_timeout(Some(GUARD)).unwrap();
    let ms = Arc::new(AtomicU64::new(0));
    let now = ms.clone();
    let mut owner =
        FeedbackSessions::with_clock(move || Duration::from_millis(now.load(Ordering::SeqCst)));
    let trace = Trace::new();
    let mut tap = owner.tap().unwrap();
    let watch = Arc::new(AtomicBool::new(false));
    let watching = watch.clone();
    let mut idles = 0;
    let (notify, drained) = mpsc::sync_channel(1);
    let (mut tx, link) = TelemetryLink::open_with_tap(
        &socket.local_addr().unwrap().to_string(),
        move |packet, loss| {
            let after_install = watching.load(Ordering::Acquire);
            tap(packet, loss);
            if after_install && packet.is_none() && idles < 2 {
                idles += 1;
                if idles == 2 {
                    notify.try_send(()).unwrap();
                }
            }
        },
    )
    .unwrap();
    let mut transmit = |batch: DatagramBatch| {
        assert!(tx.push_batch(&batch));
        for d in batch.datagrams() {
            let mut buf = [0; 2048];
            let n = socket.recv(&mut buf).unwrap();
            assert_eq!(&buf[..n], d.as_bytes());
        }
    };
    let map = marked_map(255);
    let mut encoder = TelemetryEncoder::with_session_id(17);
    assert!(owner.arm_with(&map, trace.factory(3)).unwrap());
    trace.opened(3);
    transmit(packet(&mut encoder, 0, 255, 1.0));
    trace.write(3, true);
    owner.stop().unwrap();
    trace.closed(3);

    assert!(!owner.arm(false, Some(&map), &[binding(2)]).unwrap());
    transmit(packet(&mut encoder, 1, 255, 0.0));
    transmit(packet(&mut encoder, 2, 255, 0.25));
    ms.store(100, Ordering::SeqCst);
    assert!(
        owner
            .arm_with(&map, trace.open(2, true, Effect::None))
            .unwrap()
    );
    trace.opened(2);
    trace.write(8, false);
    watch.store(true, Ordering::Release);
    drained.recv_timeout(GUARD).unwrap();
    encoder.force_full_state();
    transmit(packet(&mut encoder, 3, 255, 0.5));
    transmit(encode(&mut encoder, 4, 255, 0.75, true));
    trace.write(8, true);
    transmit(packet(&mut encoder, 5, 255, 0.0));
    trace.write(8, false);
    transmit(packet(&mut encoder, 6, 255, 1.0));
    trace.write(2, true);
    owner.stop().unwrap();
    trace.marked_close(2);
    assert_eq!(tx.dropped(), 0);
    assert_eq!(
        link.stop(),
        TelemetryReport {
            sent: 17,
            send_errors: 0,
            ring_dropped: 0
        }
    );
    crate::feedback::app::expect_off(&socket, 6, Some(17));
    owner.check().unwrap();
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    /// #542 S2. An initially in-flight idle cannot establish a drain. Discard
    /// even a complete old batch and a split tail. Only a later fresh rise
    /// after the muted baseline can reach the selected output.
    #[test]
    fn live_rearm_rejects_stale_full_and_split_tail(
        id in 0u16..=255, channel in 1u8..=7, split in 1usize..5, initial in 0..4,
    ) {
        for mut encoder in [TelemetryEncoder::new(), TelemetryEncoder::with_session_id(3)] {
            let mut owner = FeedbackSessions::with_clock(|| Duration::ZERO);
            let mut tap = owner.tap().unwrap();
            let trace = Trace::new();
            let map = marked_map(id);
            let old = packet(&mut encoder, 0, id, 0.0);
            match initial {
                0 => owner.stop().unwrap(),
                1 => assert!(!owner.arm(false, Some(&map), &[binding(3)]).unwrap()),
                2 => assert!(!owner.arm_with::<Device>(&map, || Ok(None)).unwrap()),
                _ => tap(Some(&old.datagrams()[0]), 0),
            }
            assert!(owner.arm_with(&map, trace.open(channel, true, Effect::None)).unwrap());
            trace.opened(channel);
            trace.write(8, false);
            tap(None, 0);
            send(&mut tap, &old);
            send(&mut tap, &packet(&mut encoder, 1, id, 1.0));
            encoder.force_full_state();
            let split_batch = packet(&mut encoder, 2, id, 0.0);
            let (head, tail) = split_batch.datagrams().split_at(split);
            for d in head { tap(Some(d), 0); }
            tap(None, 0);
            for d in tail { tap(Some(d), 0); }
            send(&mut tap, &packet(&mut encoder, 3, id, 0.5));
            owner.check().unwrap();
            encoder.force_full_state();
            send(&mut tap, &packet(&mut encoder, 4, id, 0.0));
            send(&mut tap, &packet(&mut encoder, 4, id, 0.25)); // same tick
            send(&mut tap, &encode(&mut encoder, 5, id, 0.75, true));
            trace.write(8, true);
            send(&mut tap, &packet(&mut encoder, 6, id, 0.0));
            trace.write(8, false);
            send(&mut tap, &packet(&mut encoder, 7, id, 1.0));
            trace.write(channel, true);
            owner.stop().unwrap();
            trace.marked_close(channel);
        }
    }
}

/// #542 S2. Once a baseline begins, a missing chunk, a foreign generation,
/// a different version or a new tick is terminal, even if a later full fits.
#[test]
fn interrupted_baseline_never_activates_or_recovers() {
    for defect in 0..4 {
        let trace = Trace::new();
        let mut owner = FeedbackSessions::with_clock(|| Duration::ZERO);
        let mut tap = owner.tap().unwrap();
        owner.stop().unwrap();
        assert!(owner.arm_with(&map(0), trace.factory(3)).unwrap());
        trace.opened(3);
        let mut encoder = TelemetryEncoder::with_session_id(12);
        let full = packet(&mut encoder, 8, 0, 1.0);
        tap(Some(&full.datagrams()[0]), 0); // First observation may be Some.
        tap(None, 0);
        tap(Some(&full.datagrams()[0]), 0);
        tap(Some(&full.datagrams()[1]), 0);
        let bad = match defect {
            0 => full.datagrams()[3],
            1 => packet(&mut TelemetryEncoder::with_session_id(13), 8, 0, 1.0).datagrams()[2],
            2 => packet(&mut TelemetryEncoder::new(), 8, 0, 1.0).datagrams()[2],
            _ => packet(&mut TelemetryEncoder::with_session_id(12), 9, 0, 1.0).datagrams()[2],
        };
        tap(Some(&bad), 0);
        send(&mut tap, &full);
        trace.closed(3);
        trace.latched(&mut owner);
    }
}

/// #542 S3. The first bank's destruction advances the clock. A new link
/// starts without a drain. A +99 ms rise, serviced at +100 ms, is still
/// suppressed and a held baseline or intensity change never retriggers.
#[test]
fn cooldown_uses_join_completion_and_packet_arrival() {
    let trace = Trace::new();
    let ms = Arc::new(AtomicU64::new(0));
    let jump = Arc::new(AtomicBool::new(false));
    let advance = jump.clone();
    let now = ms.clone();
    let sender = thread::current().id();
    let mut owner = FeedbackSessions::with_clock(move || {
        // Advance the shared clock while sampling arrival, before enqueue.
        // The worker cannot service this packet until after the change.
        let t = if thread::current().id() == sender && advance.swap(false, Ordering::SeqCst) {
            now.fetch_add(1, Ordering::SeqCst)
        } else {
            now.load(Ordering::SeqCst)
        };
        Duration::from_millis(t)
    });
    let mut tap = owner.tap().unwrap();
    let map = marked_map(255);
    assert!(
        owner
            .arm_with(
                &map,
                trace.open(3, false, Effect::AdvanceOnClose(ms.clone(), 25))
            )
            .unwrap()
    );
    trace.opened(3);
    send(&mut tap, &packet(&mut TelemetryEncoder::new(), 0, 255, 1.0));
    trace.write(3, true);
    owner.stop().unwrap();
    trace.closed(3);
    drop(tap);

    ms.store(120, Ordering::SeqCst);
    owner.stop().unwrap();
    let mut tap = owner.tap().unwrap();
    assert!(
        owner
            .arm_with(&map, trace.open(5, true, Effect::None))
            .unwrap()
    );
    trace.opened(5);
    trace.write(8, false);
    let mut encoder = TelemetryEncoder::with_session_id(49);
    send(&mut tap, &packet(&mut encoder, 0, 255, 0.25));
    send(&mut tap, &packet(&mut encoder, 1, 255, 0.75));
    send(&mut tap, &packet(&mut encoder, 2, 255, 0.0));

    ms.store(124, Ordering::SeqCst);
    jump.store(true, Ordering::SeqCst);
    send(&mut tap, &packet(&mut encoder, 3, 255, 0.5));
    assert_eq!(ms.load(Ordering::SeqCst), 125);
    send(&mut tap, &encode(&mut encoder, 4, 255, 1.0, true));
    trace.write(8, true);
    send(&mut tap, &packet(&mut encoder, 5, 255, 0.0));
    trace.write(8, false);
    send(&mut tap, &packet(&mut encoder, 6, 255, 1.0));
    trace.write(5, true);
    owner.stop().unwrap();
    trace.marked_close(5);
}

/// #542 S4. Active write and shutdown errors stay observable without
/// another sender pass and prevent even a direct replacement.
#[test]
fn failure_during_writes_or_shutdown_latches() {
    for fail_on in [true, false] {
        let mut owner = FeedbackSessions::with_clock(|| Duration::ZERO);
        let trace = Trace::new();
        let mut tap = owner.tap().unwrap();
        let map = map(0);
        assert!(
            owner
                .arm_with(&map, trace.open(2, false, Effect::Fail(fail_on)))
                .unwrap()
        );
        trace.opened(2);
        send(&mut tap, &packet(&mut TelemetryEncoder::new(), 1, 0, 1.0));
        trace.write(2, true);
        if !fail_on {
            assert!(owner.arm_with(&map, trace.factory(6)).is_err());
        }
        trace.closed(2);
        trace.latched(&mut owner);
    }

    let mut owner = FeedbackSessions::default();
    let _tap = owner.tap().unwrap();
    assert!(
        owner
            .arm_with::<Device>(&map(0), || Err(io::Error::other("discovery failed")))
            .is_err()
    );
    Trace::new().latched(&mut owner);
}

/// #542 S1/S4. Multiple replacements remain safe without any callback
/// service. Dropping the tap cancels a waiting worker before owner service.
#[test]
fn replacement_and_disconnect_need_no_sender_pass() {
    let trace = Trace::new();
    let mut owner = FeedbackSessions::with_clock(|| Duration::ZERO);
    let tap = owner.tap().unwrap();
    let map = map(0);
    for channel in 1..=3 {
        assert!(owner.arm_with(&map, trace.factory(channel)).unwrap());
        if channel > 1 {
            trace.closed(channel - 1);
        }
        trace.opened(channel);
    }
    assert!(!owner.arm(false, Some(&map), &[binding(3)]).unwrap());
    trace.closed(3);
    assert!(owner.arm_with(&map, trace.factory(6)).unwrap());
    trace.opened(6);
    owner.check().unwrap();
    drop(tap);
    trace.closed(6);
    trace.latched(&mut owner);
    assert!(owner.tap().is_err());
}

/// #542 S4. The owner joins with an active tap. Retaining the callback
/// cannot keep the worker alive or forward a later rise after shutdown.
#[test]
fn owner_drop_joins_with_a_live_tap() {
    let trace = Trace::new();
    let mut owner = FeedbackSessions::with_clock(|| Duration::ZERO);
    let mut tap = owner.tap().unwrap();
    assert!(owner.arm_with(&map(0), trace.factory(4)).unwrap());
    trace.opened(4);
    let mut encoder = TelemetryEncoder::new();
    send(&mut tap, &packet(&mut encoder, 0, 0, 1.0));
    trace.write(4, true);
    drop(owner);
    trace.closed(4);
    send(&mut tap, &packet(&mut encoder, 1, 0, 0.0));
    send(&mut tap, &packet(&mut encoder, 2, 0, 1.0));
    assert!(matches!(
        trace.rx.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
}

/// #542 S4. The callback can disappear inside the startup handshake. A
/// successfully initialized bank still needs terminal OFF and destruction.
#[test]
fn tap_disappearing_during_startup_closes_the_initialized_bank() {
    let trace = Trace::new();
    let mut owner = FeedbackSessions::with_clock(|| Duration::ZERO);
    let tap = owner.tap().unwrap();
    let factory = trace.factory(2);
    let result = owner.arm_with(&map(0), move || {
        let bank = factory()?;
        drop(tap);
        Ok(bank)
    });
    assert!(result.is_err());
    trace.opened(2);
    trace.closed(2);
    trace.latched(&mut owner);
}

/// #542 S4. Even with no inlet to address, a contended callback returns
/// immediately and latches the lost observation before the next arm.
#[test]
fn sender_does_not_wait_on_a_contended_installation() {
    let trace = Trace::new();
    let mut owner = FeedbackSessions::with_clock(|| Duration::ZERO);
    let mut tap = owner.tap().unwrap();
    let link = owner.link.as_ref().unwrap().clone();
    let slot = link.inlet.lock().unwrap();
    let (sent, returned) = mpsc::channel();
    let sender = thread::spawn(move || {
        let batch = packet(&mut TelemetryEncoder::new(), 0, 0, 1.0);
        tap(None, 0);
        tap(Some(&batch.datagrams()[0]), 1);
        sent.send(()).unwrap();
        tap
    });
    let result = returned.recv_timeout(GUARD);
    drop(slot); // Release the mock contention even on a deadlock guard.
    let _tap = sender.join().unwrap();
    result.unwrap();
    assert!(owner.arm_with(&map(0), trace.factory(5)).is_err());
    trace.latched(&mut owner);
}

/// #542 S4. Cumulative loss at idle or in the first packet while waiting
/// for a drain is terminal. An initial delta on a fresh link is a fault.
#[test]
fn loss_and_bad_first_packet_stop_output_without_owner_polling() {
    for mode in 0..3 {
        let trace = Trace::new();
        let mut owner = FeedbackSessions::with_clock(|| Duration::ZERO);
        let mut tap = owner.tap().unwrap();
        if mode == 1 {
            owner.stop().unwrap();
        }
        assert!(owner.arm_with(&map(0), trace.factory(3)).unwrap());
        trace.opened(3);
        let mut encoder = TelemetryEncoder::new();
        let full = packet(&mut encoder, 0, 0, 1.0);
        match mode {
            0 => tap(None, 1),
            1 => tap(Some(&full.datagrams()[0]), 1),
            _ => send(&mut tap, &packet(&mut encoder, 1, 0, 0.0)),
        }
        trace.closed(3);
        assert!(owner.stop().is_err());
        trace.latched(&mut owner);
    }
}

/// #542 S4. A drop in the gap between retirement and installation must
/// prevent even a successful new startup from returning a live session.
#[test]
fn loss_during_replacement_is_terminal() {
    let trace = Trace::new();
    let mut owner = FeedbackSessions::with_clock(|| Duration::ZERO);
    let mut tap = owner.tap().unwrap();
    let map = map(0);
    assert!(owner.arm_with(&map, trace.factory(5)).unwrap());
    trace.opened(5);
    let (tx, rx) = mpsc::channel();
    let factory = trace.factory(6);
    let result = owner.arm_with(&map, move || {
        let bank = factory()?;
        tap(None, 1);
        tx.send(tap).unwrap();
        Ok(bank)
    });
    let _tap = rx.recv_timeout(GUARD).unwrap();
    assert!(result.is_err());
    trace.closed(5);
    trace.opened(6);
    trace.closed(6);
    trace.latched(&mut owner);
}

/// #542 S3/S4. A clock moving backwards during destruction or before the
/// next request must fault the owner before a replacement can open.
#[test]
fn clock_regression_cannot_shorten_cooldown() {
    for at_close in [true, false] {
        let trace = Trace::new();
        let ms = Arc::new(AtomicU64::new(31));
        let now = ms.clone();
        let mut owner =
            FeedbackSessions::with_clock(move || Duration::from_millis(now.load(Ordering::SeqCst)));
        let _tap = owner.tap().unwrap();
        let map = map(0);
        let effect = if at_close {
            Effect::AdvanceOnClose(ms.clone(), 30)
        } else {
            Effect::None
        };
        assert!(owner.arm_with(&map, trace.open(5, false, effect)).unwrap());
        trace.opened(5);
        if !at_close {
            owner.stop().unwrap();
            ms.store(30, Ordering::SeqCst);
        }
        assert!(owner.arm_with(&map, trace.factory(6)).is_err());
        trace.closed(5);
        trace.latched(&mut owner);
    }
}

/// #542 S2. A real five-chunk baseline including the maximum trailing
/// impulse count stays muted. A later eligible rise after zero is enough.
#[test]
fn baseline_accepts_fifth_chunk_with_maximum_impulses() {
    use pin_audio::telemetry::HapticsTelemetryEvent;
    let trace = Trace::new();
    let mut owner = FeedbackSessions::with_clock(|| Duration::ZERO);
    let mut tap = owner.tap().unwrap();
    owner.stop().unwrap();
    assert!(owner.arm_with(&map(255), trace.factory(3)).unwrap());
    trace.opened(3);
    tap(None, 0);
    tap(None, 0);
    let mut encoder = TelemetryEncoder::with_session_id(u64::MAX);
    let mut batch = DatagramBatch::new();
    let impulses = [HapticsTelemetryEvent {
        tick: 8,
        source: 4,
        strength: 1.0,
    }; MAX_IMPULSES_PER_TICK];
    encoder.encode_tick(8, &TelemetryState::new(), &impulses, &mut batch);
    assert_eq!(batch.len(), 5);
    send(&mut tap, &batch);
    send(&mut tap, &packet(&mut encoder, 9, 255, 1.0));
    trace.write(3, true);
    owner.stop().unwrap();
    trace.closed(3);
}
