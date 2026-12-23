//! Datagram ring (sim thread → telemetry thread) and the UDP sender.

use super::{
    COIL_COUNT, Datagram, DatagramBatch, MAGNET_COUNT, MAX_DATAGRAMS_PER_TICK,
    MAX_ENTRIES_PER_DATAGRAM, TelemetryEntry, TelemetryKind,
};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use core::time::Duration;
use pin_core::spsc::{SpscConsumer, SpscProducer, channel};
use pin_core::telemetry::{HEADER_LEN, HEADER_LEN_V2, VERSION_V2};
use std::io::{self, Write as _};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Instant;

/// Default ring capacity in datagrams (≈ 93 KB; more than ten full-state
/// ticks, or 64 ms of single-datagram ticks).
pub const DEFAULT_TELEMETRY_RING_CAPACITY: usize = 64;

/// How often the sender repeats the off state while the simulation is held
/// (wall time), so a lost datagram is made good as by the periodic full
/// state of a running simulation.
pub const HOLD_REPEAT: Duration = Duration::from_secs(1);

/// Whether the simulation is held (paused), shared by the sim thread, which
/// writes it (a sim thread that panics leaves it set), and the sender
/// thread, which turns the driven outputs off while it is set. One atomic:
/// no allocation, lock or I/O.
#[derive(Clone, Debug, Default)]
pub struct TelemetryHold {
    /// Changes of the held state so far: odd while held.
    epoch: Arc<AtomicU64>,
}

impl TelemetryHold {
    /// Sets the held state. Sim thread only, `true` after the last push
    /// before the hold and `false` before the first one after it.
    pub fn set(&self, held: bool) {
        let epoch = self.epoch.load(Ordering::Relaxed);
        if is_held(epoch) != held {
            self.epoch.store(epoch.wrapping_add(1), Ordering::Release);
        }
    }

    /// The number of changes of the held state so far. A producer that
    /// finds it changed must send a full state with its next tick: the
    /// listeners' coils and magnets are off.
    pub fn epoch(&self) -> u64 {
        self.epoch.load(Ordering::Acquire)
    }
}

/// Whether `epoch` ([`TelemetryHold::epoch`]) is one of a hold.
fn is_held(epoch: u64) -> bool {
    epoch % 2 == 1
}

/// Creates the datagram ring. This is the ring's only allocation.
///
/// The capacity is clamped to at least
/// [`MAX_DATAGRAMS_PER_TICK`](super::MAX_DATAGRAMS_PER_TICK) (5): a full
/// state takes that many datagrams, so a smaller ring could never carry one
/// whole. With the clamp a full state fits in an *empty* ring; a ring still
/// holding earlier datagrams can truncate a batch, so the minimum makes the
/// [`force_full_state`](super::TelemetryEncoder::force_full_state) recovery of [`TelemetryTx::push_batch`] possible but does not guarantee
/// delivery on the next tick. When the requested value is raised, one
/// best-effort warning stating the requested and the effective capacity is
/// written to stderr (a failed write is ignored; construction time only). The
/// default, [`DEFAULT_TELEMETRY_RING_CAPACITY`], is 64.
pub fn telemetry_channel(capacity: usize) -> (TelemetryTx, TelemetryReceiver) {
    let effective = capacity.max(MAX_DATAGRAMS_PER_TICK);
    if capacity < MAX_DATAGRAMS_PER_TICK {
        // Best-effort: a failed stderr write must not prevent construction.
        let _ = writeln!(
            io::stderr(),
            "warning: telemetry ring capacity {capacity} is below the minimum \
             {MAX_DATAGRAMS_PER_TICK} datagrams per tick; using {effective}"
        );
    }
    telemetry_channel_unclamped(effective)
}

/// Creates the datagram ring with exactly `capacity` slots (0 is treated as
/// 1) and no warning.
///
/// For tests and for pinning the spec's truncating, non-blocking behaviour
/// when a full state does not fit. Production code must use
/// [`telemetry_channel`].
#[doc(hidden)]
pub fn telemetry_channel_unclamped(capacity: usize) -> (TelemetryTx, TelemetryReceiver) {
    let (tx, rx) = channel(capacity.max(1));
    let dropped = Arc::new(AtomicU64::new(0));
    let hold = TelemetryHold::default();
    (
        TelemetryTx {
            tx,
            dropped: Arc::clone(&dropped),
            hold: hold.clone(),
        },
        TelemetryReceiver { rx, dropped, hold },
    )
}

/// Sim-thread end of the datagram ring. Wait-free and allocation-free.
pub struct TelemetryTx {
    tx: SpscProducer<Datagram>,
    dropped: Arc<AtomicU64>,
    hold: TelemetryHold,
}

impl TelemetryTx {
    /// Queues one datagram; `false` (and a counted drop) when the ring is full.
    pub fn push(&mut self, d: &Datagram) -> bool {
        if self.tx.push(*d).is_ok() {
            true
        } else {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            false
        }
    }

    /// Queues every datagram of `batch` in order; returns `true` when all
    /// fit. On `false` a listener may have missed a change, and the caller
    /// **must** call
    /// [`TelemetryEncoder::force_full_state`](super::TelemetryEncoder::force_full_state)
    /// so the next tick resynchronises it (the ring cannot do this itself):
    ///
    /// ```ignore
    /// encoder.encode_tick(tick, &state, &impulses, &mut batch);
    /// if !tx.push_batch(&batch) {
    ///     encoder.force_full_state();
    /// }
    /// ```
    ///
    /// A batch that does not fit is truncated (its first datagrams are
    /// queued, the rest dropped), so the ring needs room for a whole batch
    /// for the recovery to succeed: see [`telemetry_channel`].
    pub fn push_batch(&mut self, batch: &DatagramBatch) -> bool {
        let mut all = true;
        for d in batch.datagrams() {
            all &= self.push(d);
        }
        all
    }

    /// The held state the receiving [`TelemetrySender`] follows.
    pub fn hold(&self) -> &TelemetryHold {
        &self.hold
    }

    /// Datagrams dropped because the ring was full.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// Consumer end of the datagram ring.
pub struct TelemetryReceiver {
    rx: SpscConsumer<Datagram>,
    dropped: Arc<AtomicU64>,
    hold: TelemetryHold,
}

impl TelemetryReceiver {
    /// The oldest queued datagram.
    pub fn pop(&mut self) -> Option<Datagram> {
        self.rx.pop()
    }

    /// Datagrams the producer dropped.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// Owns the UDP socket and sends queued datagrams; runs on a non-sim thread
/// ([`spawn`](Self::spawn)) or is pumped by its owner.
pub struct TelemetrySender {
    rx: TelemetryReceiver,
    socket: UdpSocket,
    dest: SocketAddr,
    sent: u64,
    errors: u64,
    /// `(session, tick)` of the newest datagram taken from the ring.
    last: Option<(Option<u64>, u64)>,
    /// The hold the off state was last sent for, and when.
    off_sent: Option<(u64, Instant)>,
}

/// `(session, tick)` of an encoded datagram (`None` if it has no header).
fn stamp(d: &Datagram) -> Option<(Option<u64>, u64)> {
    let b = d.as_bytes();
    let word = |r: core::ops::Range<usize>| Some(u64::from_le_bytes(b.get(r)?.try_into().ok()?));
    let session = if *b.get(4)? == VERSION_V2 {
        Some(word(HEADER_LEN..HEADER_LEN_V2)?)
    } else {
        None
    };
    Some((session, word(8..HEADER_LEN)?))
}

impl TelemetrySender {
    /// Binds an ephemeral UDP socket of `dest`'s address family and sends to
    /// `dest` (default [`DEFAULT_DESTINATION`](super::DEFAULT_DESTINATION)).
    pub fn new(rx: TelemetryReceiver, dest: impl ToSocketAddrs) -> io::Result<Self> {
        let dest = dest
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no address"))?;
        let bind: SocketAddr = if dest.is_ipv4() {
            (Ipv4Addr::UNSPECIFIED, 0).into()
        } else {
            (Ipv6Addr::UNSPECIFIED, 0).into()
        };
        Ok(Self::with_socket(rx, UdpSocket::bind(bind)?, dest))
    }

    /// Uses an existing socket.
    pub fn with_socket(rx: TelemetryReceiver, socket: UdpSocket, dest: SocketAddr) -> Self {
        Self {
            rx,
            socket,
            dest,
            sent: 0,
            errors: 0,
            last: None,
            off_sent: None,
        }
    }

    /// Sends the queued datagrams, at most the ring's capacity per call (so
    /// a producer refilling the ring concurrently cannot keep one call
    /// running forever); returns how many were taken from the ring. A
    /// failed send (e.g. no listener on loopback) is counted in
    /// [`send_errors`](Self::send_errors) and skipped.
    pub fn pump(&mut self) -> usize {
        self.pump_with(|_, _| {})
    }

    fn pump_with(&mut self, mut before_send: impl FnMut(&Datagram, &TelemetryReceiver)) -> usize {
        let limit = self.rx.rx.capacity();
        let mut n = 0;
        while n < limit
            && let Some(d) = self.rx.pop()
        {
            before_send(&d, &self.rx);
            self.last = stamp(&d).or(self.last);
            self.send(&d);
            n += 1;
        }
        n
    }

    fn send(&mut self, d: &Datagram) {
        match self.socket.send_to(d.as_bytes(), self.dest) {
            Ok(_) => self.sent += 1,
            Err(_) => self.errors += 1,
        }
    }

    /// [`pump`](Self::pump); then, if the simulation is held and the ring
    /// was empty, every coil and magnet as off, once per hold and again
    /// every [`HOLD_REPEAT`]. Nothing drives them while no tick runs, and a
    /// coil left energised for a whole pause overheats. The entries are
    /// ordinary changes stamped with the last tick sent, so a listener
    /// applies them over that tick's and takes the next tick over them.
    /// Before the first tick there is nothing to turn off.
    fn pump_or_hold(&mut self, now: Instant) -> usize {
        self.pump_or_hold_with(now, Self::pump)
    }

    fn pump_or_hold_with(&mut self, now: Instant, pump: impl FnOnce(&mut Self) -> usize) -> usize {
        // Read before the pump: an empty ring then holds nothing pushed
        // before the hold, and an unchanged epoch after it means nothing
        // was pushed since.
        let epoch = self.rx.hold.epoch();
        let n = pump(self);
        if n > 0 || !is_held(epoch) || self.rx.hold.epoch() != epoch {
            return n;
        }
        let due = self
            .off_sent
            .is_none_or(|(e, at)| e != epoch || now.saturating_duration_since(at) >= HOLD_REPEAT);
        if due && self.send_off() {
            self.off_sent = Some((epoch, now));
        }
        0
    }

    /// Sends every coil and magnet as off, stamped with the last tick sent;
    /// `false` before the first tick (there is nothing to turn off).
    fn send_off(&mut self) -> bool {
        let Some((session, tick)) = self.last else {
            return false;
        };
        let off = |kind, count: usize| {
            (0..count as u16).map(move |id| TelemetryEntry {
                kind,
                id,
                value: 0.0,
            })
        };
        let entries: Vec<_> = off(TelemetryKind::Coil, COIL_COUNT)
            .chain(off(TelemetryKind::Magnet, MAGNET_COUNT))
            .collect();
        let mut batch = DatagramBatch::new();
        for chunk in entries.chunks(MAX_ENTRIES_PER_DATAGRAM) {
            batch.push_encoded(session, tick, 0, chunk);
        }
        for d in batch.datagrams() {
            self.send(d);
        }
        true
    }

    /// Datagrams sent.
    pub fn sent(&self) -> u64 {
        self.sent
    }

    /// Sends that failed.
    pub fn send_errors(&self) -> u64 {
        self.errors
    }

    /// Datagrams the sim thread dropped on a full ring.
    pub fn dropped(&self) -> u64 {
        self.rx.dropped()
    }

    /// The destination.
    pub fn destination(&self) -> SocketAddr {
        self.dest
    }

    /// The local socket address.
    pub fn local_addr(&self) -> io::Result<SocketAddr> {
        self.socket.local_addr()
    }

    /// Moves the sender to its own thread ("pin-telemetry"), which pumps the
    /// ring and parks for up to `poll` whenever it is empty. While the
    /// simulation is held ([`TelemetryHold`]) it sends every coil and magnet
    /// as off, at once and every [`HOLD_REPEAT`]. On stop it does
    /// one final bounded [`pump`](Self::pump), so a producer that keeps
    /// pushing cannot delay shutdown, and then sends every coil and magnet
    /// as off (unless no tick was ever sent): no later tick would release
    /// what the last one drove. A datagram can
    /// therefore leave up to `poll` after the sim pushed it: use
    /// `poll ≤ 1 ms` (one tick) in the app.
    pub fn spawn(self, poll: Duration) -> io::Result<TelemetrySenderHandle> {
        self.spawn_pumping(poll, |sender| sender.pump_or_hold(Instant::now()))
    }

    /// Like [`Self::spawn`], also observe each ring datagram on the sender thread
    /// before its UDP send attempt, regardless of network success. An empty
    /// pass reports `None`. Each observation includes the cumulative number
    /// dropped by the producer, so even loss followed by silence is visible.
    ///
    /// The tap must be nonblocking. Hand off work to a bounded queue and
    /// keep device I/O and joins elsewhere. The sender drops the tap before
    /// its final UDP-only drain. Synthesized OFFs are UDP only.
    pub fn spawn_with_tap(
        self,
        poll: Duration,
        mut tap: impl FnMut(Option<&Datagram>, u64) + Send + 'static,
    ) -> io::Result<TelemetrySenderHandle> {
        self.spawn_pumping(poll, move |sender| {
            sender.pump_tapped(Instant::now(), &mut tap)
        })
    }

    fn pump_tapped(&mut self, now: Instant, tap: &mut impl FnMut(Option<&Datagram>, u64)) -> usize {
        self.pump_or_hold_with(now, |sender| {
            let count = sender.pump_with(|packet, rx| tap(Some(packet), rx.dropped()));
            if count == 0 {
                tap(None, sender.dropped());
            }
            count
        })
    }

    fn spawn_pumping(
        mut self,
        poll: Duration,
        mut pump: impl FnMut(&mut Self) -> usize + Send + 'static,
    ) -> io::Result<TelemetrySenderHandle> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("pin-telemetry".into())
            .spawn(move || {
                while !flag.load(Ordering::Acquire) {
                    if pump(&mut self) == 0 {
                        std::thread::park_timeout(poll);
                    }
                }
                drop(pump);
                self.pump();
                self.send_off();
                self
            })?;
        Ok(TelemetrySenderHandle {
            stop,
            thread: Some(thread),
        })
    }
}

/// Handle of a spawned [`TelemetrySender`]; stops it on drop.
pub struct TelemetrySenderHandle {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<TelemetrySender>>,
}

impl TelemetrySenderHandle {
    /// Stops the thread after a final pump and the off state of every coil
    /// and magnet ([`TelemetrySender::spawn`]), and returns the sender
    /// (`None` if the thread panicked).
    pub fn stop(mut self) -> Option<TelemetrySender> {
        self.shutdown()
    }

    fn shutdown(&mut self) -> Option<TelemetrySender> {
        self.stop.store(true, Ordering::Release);
        let t = self.thread.take()?;
        t.thread().unpark();
        t.join().ok()
    }
}

impl Drop for TelemetrySenderHandle {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::super::{TelemetryEncoder, TelemetryState, decode_datagram};
    use super::*;

    // #542 D. Check the exact two synthetic packets independently of the
    // production encoder and consume them before reusing a listener.
    fn expect_off(socket: &UdpSocket, tick: u64, session: Option<u64>) {
        use pin_core::telemetry::{TelemetryKind, decode_datagram, decode_datagram_v2};
        for (offset, count) in [(0, 180), (180, 108)] {
            let mut buf = [0; 2048];
            let len = socket.recv(&mut buf).unwrap();
            let (header, entries) = match session {
                None => decode_datagram(&buf[..len]).unwrap(),
                Some(id) => {
                    let (stamp, entries) = decode_datagram_v2(&buf[..len]).unwrap();
                    assert_eq!(stamp.session_id, id);
                    (stamp.header, entries)
                }
            };
            assert_eq!((header.tick, header.flags, entries.len()), (tick, 0, count));
            for (i, entry) in entries.iter().enumerate() {
                let n = (offset + i) as u16;
                let element = if n < 256 {
                    (TelemetryKind::Coil, n)
                } else {
                    (TelemetryKind::Magnet, n - 256)
                };
                assert_eq!((entry.kind, entry.id), element);
                assert_eq!(entry.value.to_bits(), 0);
            }
        }
    }

    /// #542 W1. The tap releases its captures *before* the bounded UDP-only
    /// drain. Only that drain can send a packet queued by the tap's Drop.
    #[test]
    fn tap_closes_before_final_udp_drain() {
        struct OnClose(TelemetryTx, Datagram);
        impl Drop for OnClose {
            fn drop(&mut self) {
                assert!(self.0.push(&self.1));
            }
        }

        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (tx, rx) = telemetry_channel_unclamped(1);
        let mut batch = DatagramBatch::new();
        TelemetryEncoder::new().encode_tick(1, &TelemetryState::new(), &[], &mut batch);
        let close = OnClose(tx, batch.datagrams()[0]);
        let sender = TelemetrySender::new(rx, listener.local_addr().unwrap()).unwrap();
        let handle = sender
            .spawn_with_tap(Duration::from_millis(1), move |packet, lost| {
                assert!(packet.is_none(), "observed the final UDP drain");
                assert_eq!(lost, close.0.dropped());
            })
            .unwrap();
        let sender = handle.stop().unwrap();
        assert_eq!(
            (sender.sent(), sender.send_errors(), sender.dropped()),
            (3, 0, 0)
        );
        let mut buf = [0; 2048];
        let n = listener.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], batch.datagrams()[0].as_bytes());
        expect_off(&listener, 1, None);
    }

    /// #542 W1. An incompatible address family fails each UDP send.
    /// The tap still sees both the dequeued packet and subsequent idle loss.
    #[test]
    fn tap_observes_loss_on_failed_send_and_idle() {
        let (mut tx, rx) = telemetry_channel_unclamped(1);
        let mut batch = DatagramBatch::new();
        TelemetryEncoder::new().encode_tick(1, &TelemetryState::new(), &[], &mut batch);
        assert!(!tx.push_batch(&batch));
        let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
        let sender = TelemetrySender::with_socket(rx, socket, "[::1]:9".parse().unwrap());
        let (events, seen) = std::sync::mpsc::channel();
        let handle = sender
            .spawn_with_tap(Duration::from_millis(1), move |packet, lost| {
                events.send((packet.is_some(), lost)).unwrap();
            })
            .unwrap();
        let guard = Duration::from_secs(5);
        assert_eq!(seen.recv_timeout(guard).unwrap(), (true, 4));
        assert_eq!(seen.recv_timeout(guard).unwrap(), (false, 4));
        let sender = handle.stop().unwrap();
        assert_eq!(
            (sender.sent(), sender.send_errors(), sender.dropped()),
            (0, 3, 4)
        );
    }

    /// #542 D. Every idle pass, including a held one, observes the actual
    /// ring. Synthetic hold, repeat and final shutdown never enter the tap.
    #[test]
    fn tapped_hold_requires_a_stable_drain_and_stops_independently() {
        for session in [None, Some(83)] {
            let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let (mut tx, rx) = telemetry_channel(5);
            let hold = tx.hold().clone();
            let mut sender = TelemetrySender::new(rx, socket.local_addr().unwrap()).unwrap();
            let mut encoder =
                session.map_or_else(TelemetryEncoder::new, TelemetryEncoder::with_session_id);
            let t = Instant::now();
            hold.set(true);
            let mut idle = |packet: Option<&Datagram>, dropped| {
                assert!(packet.is_none());
                assert_eq!(dropped, 0);
            };
            assert_eq!(sender.pump_tapped(t, &mut idle), 0);
            assert_eq!(sender.sent(), 0);
            hold.set(false);
            for tick in [9, 10] {
                encoder.force_full_state();
                let mut batch = DatagramBatch::new();
                encoder.encode_tick(tick, &TelemetryState::new(), &[], &mut batch);
                assert!(tx.push_batch(&batch));
                hold.set(true);
                let mut index = 0;
                let mut tap = |d: Option<&Datagram>, loss| {
                    assert_eq!(d.unwrap().as_bytes(), batch.datagrams()[index].as_bytes());
                    assert_eq!(loss, 0);
                    index += 1;
                };
                let before = sender.sent();
                assert_eq!(sender.pump_tapped(t, &mut tap), 5);
                assert_eq!((index, sender.sent()), (5, before + 5));
                for d in batch.datagrams() {
                    let mut buf = [0; 2048];
                    let n = socket.recv(&mut buf).unwrap();
                    assert_eq!(&buf[..n], d.as_bytes());
                }
                let mut observed = false;
                assert_eq!(
                    sender.pump_tapped(t, &mut |d, loss| {
                        idle(d, loss);
                        observed = true;
                        hold.set(false);
                        hold.set(true);
                    }),
                    0
                );
                assert!(observed);
                assert_eq!(sender.sent(), before + 5, "epoch changed during drain");
                assert_eq!(sender.pump_tapped(t, &mut idle), 0);
                assert_eq!(sender.sent(), before + 7);
                expect_off(&socket, tick, session);
                assert_eq!(
                    sender.pump_tapped(t + Duration::from_millis(999), &mut idle),
                    0
                );
                assert_eq!(sender.sent(), before + 7);
                assert_eq!(sender.pump_tapped(t + Duration::from_secs(1), &mut idle), 0);
                assert_eq!(sender.sent(), before + 9);
                expect_off(&socket, tick, session);
                if tick == 9 {
                    hold.set(false);
                    assert_eq!(sender.pump_tapped(t + Duration::from_secs(2), &mut idle), 0);
                    assert_eq!(sender.sent(), before + 9);
                }
            }
            let handle = sender
                .spawn_pumping(Duration::from_millis(1), move |s| {
                    s.pump_tapped(t + Duration::from_secs(1), &mut idle)
                })
                .unwrap();
            let final_sender = handle.stop().unwrap();
            assert_eq!(
                (
                    final_sender.sent(),
                    final_sender.send_errors(),
                    final_sender.dropped()
                ),
                (20, 0, 0)
            );
            expect_off(&socket, 10, session);
        }

        let (_tx, rx) = telemetry_channel(5);
        let sender = TelemetrySender::new(rx, "127.0.0.1:9").unwrap();
        let sender = sender
            .spawn_with_tap(Duration::from_millis(1), |packet, loss| {
                assert!(packet.is_none());
                assert_eq!(loss, 0);
            })
            .unwrap()
            .stop()
            .unwrap();
        assert_eq!(
            (sender.sent(), sender.send_errors(), sender.dropped()),
            (0, 0, 0)
        );
    }

    #[test]
    fn ring_drops_and_sender_sends() {
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (mut tx, rx) = telemetry_channel_unclamped(0);
        let mut enc = TelemetryEncoder::new();
        let mut batch = DatagramBatch::new();
        enc.encode_tick(7, &TelemetryState::new(), &[], &mut batch);
        assert!(!tx.push_batch(&batch));
        assert_eq!(tx.dropped(), batch.len() as u64 - 1);
        let mut s = TelemetrySender::new(rx, listener.local_addr().unwrap()).unwrap();
        assert_eq!(s.destination(), listener.local_addr().unwrap());
        assert!(s.local_addr().is_ok());
        assert_eq!(s.dropped(), tx.dropped());
        assert_eq!(s.pump(), 1);
        assert_eq!((s.sent(), s.send_errors()), (1, 0));
        let mut buf = [0u8; 2048];
        let n = listener.recv(&mut buf).unwrap();
        assert_eq!(decode_datagram(&buf[..n]).unwrap().0.tick, 7);

        let h = s.spawn(Duration::from_millis(1)).unwrap();
        assert!(tx.push(&batch.datagrams()[1]));
        let n = listener.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], batch.get(1).unwrap());
        let s = h.stop().unwrap();
        // The queued datagram, then the off state of the stop.
        assert_eq!(s.sent(), 2 + 2);
        // IPv6 may be unavailable in CI containers; only the error path is certain.
        let _ = TelemetrySender::new(s.rx, "[::1]:9");
        let (_, rx3) = telemetry_channel_unclamped(1);
        assert!(TelemetrySender::new(rx3, &[][..] as &[SocketAddr]).is_err());
        let (_, rx2) = telemetry_channel_unclamped(1);
        let h = TelemetrySender::new(rx2, "127.0.0.1:9")
            .unwrap()
            .spawn(Duration::from_millis(1))
            .unwrap();
        drop(h);
    }

    /// With the documented minimum capacity, a full state that overflowed a
    /// busy ring is delivered whole by the forced full state of the next
    /// tick when the consumer pumps between ticks.
    #[test]
    fn forced_full_state_recovers_at_minimum_capacity() {
        let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
        listener
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let (mut tx, rx) = telemetry_channel(MAX_DATAGRAMS_PER_TICK);
        let mut s = TelemetrySender::new(rx, listener.local_addr().unwrap()).unwrap();
        let mut enc = TelemetryEncoder::new();
        let st = TelemetryState::new();
        let mut batch = DatagramBatch::new();
        // Tick 0's full state fills the ring, so tick 1's overflows.
        enc.encode_tick(0, &st, &[], &mut batch);
        assert!(tx.push_batch(&batch));
        enc.force_full_state();
        enc.encode_tick(1, &st, &[], &mut batch);
        assert_eq!(batch.len(), MAX_DATAGRAMS_PER_TICK);
        let mut tick = 1;
        let mut ok = tx.push_batch(&batch);
        assert!(!ok, "the first full state must overflow");
        while !ok {
            enc.force_full_state();
            s.pump();
            tick += 1;
            enc.encode_tick(tick, &st, &[], &mut batch);
            ok = tx.push_batch(&batch);
            assert!(tick < 10, "recovery never completed");
        }
        assert_eq!(s.pump(), MAX_DATAGRAMS_PER_TICK);
        let mut buf = [0u8; 2048];
        let mut got = 0;
        loop {
            let n = listener.recv(&mut buf).unwrap();
            let (h, _) = decode_datagram(&buf[..n]).unwrap();
            if h.tick == tick {
                got += 1;
                if got == MAX_DATAGRAMS_PER_TICK {
                    break;
                }
            }
        }
    }

    /// A producer that keeps refilling the ring cannot keep `pump` (or the
    /// spawned thread's shutdown) running forever.
    #[test]
    fn pump_and_stop_are_bounded_under_continuous_production() {
        let dead = UdpSocket::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        let (mut tx, rx) = telemetry_channel_unclamped(4);
        let d = {
            let mut enc = TelemetryEncoder::new();
            let mut batch = DatagramBatch::new();
            enc.encode_tick(0, &TelemetryState::new(), &[], &mut batch);
            batch.datagrams()[0]
        };
        let run = Arc::new(AtomicBool::new(true));
        let producer = {
            let run = Arc::clone(&run);
            std::thread::spawn(move || {
                while run.load(Ordering::Relaxed) {
                    tx.push(&d);
                }
            })
        };
        let mut s = TelemetrySender::new(rx, dead).unwrap();
        for _ in 0..100 {
            assert!(s.pump() <= 4);
        }
        let h = s.spawn(Duration::from_millis(1)).unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert!(h.stop().is_some());
        run.store(false, Ordering::Relaxed);
        producer.join().unwrap();
    }

    /// Each hold turns every coil and magnet off after the last tick's
    /// datagrams, with that tick (and v2 session), once and again every
    /// [`HOLD_REPEAT`]; also a second hold without a tick in between.
    #[test]
    fn a_hold_sends_coils_and_magnets_off_once_per_repeat() {
        use super::super::decode_datagram_v2;
        for session in [None, Some(7)] {
            let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
            listener
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let (mut tx, rx) = telemetry_channel(64);
            let hold = tx.hold().clone();
            let mut s = TelemetrySender::new(rx, listener.local_addr().unwrap()).unwrap();
            let t0 = Instant::now();
            // Held before the first tick: nothing to turn off yet.
            hold.set(true);
            assert_eq!((s.pump_or_hold(t0), s.sent()), (0, 0));
            hold.set(false);

            let mut enc = session.map_or_else(TelemetryEncoder::new, |id| {
                TelemetryEncoder::with_session_id(id)
            });
            let mut batch = DatagramBatch::new();
            let mut st = TelemetryState::new();
            st.coils[3] = true;
            st.magnets[1] = 0.5;
            enc.encode_tick(9, &st, &[], &mut batch);
            assert!(tx.push_batch(&batch));
            hold.set(true);
            // The last tick leaves first.
            assert_eq!(s.pump_or_hold(t0), batch.len());
            assert_eq!(s.sent(), 5);
            let mut buf = [0u8; 2048];
            for _ in 0..5 {
                listener.recv(&mut buf).unwrap();
            }
            let mut off = |s: &mut TelemetrySender, now: Instant| {
                let before = s.sent();
                assert_eq!(s.pump_or_hold(now), 0);
                let mut got = Vec::new();
                for _ in before..s.sent() {
                    let n = listener.recv(&mut buf).unwrap();
                    let (h, e) = match session {
                        None => decode_datagram(&buf[..n]).unwrap(),
                        Some(id) => {
                            let (h, e) = decode_datagram_v2(&buf[..n]).unwrap();
                            assert_eq!(h.session_id, id);
                            (h.header, e.to_vec())
                        }
                    };
                    assert_eq!((h.tick, h.is_full_state()), (9, false));
                    assert!(e.iter().all(|e| e.value == 0.0));
                    got.extend(e.iter().map(|e| (e.kind, usize::from(e.id))));
                }
                got
            };
            let all: Vec<_> = (0..COIL_COUNT)
                .map(|i| (TelemetryKind::Coil, i))
                .chain((0..MAGNET_COUNT).map(|i| (TelemetryKind::Magnet, i)))
                .collect();
            assert_eq!(off(&mut s, t0), all);
            assert!(off(&mut s, t0 + HOLD_REPEAT / 2).is_empty());
            assert_eq!(off(&mut s, t0 + HOLD_REPEAT), all);
            hold.set(false);
            assert!(off(&mut s, t0 + 3 * HOLD_REPEAT).is_empty());
            hold.set(true);
            assert_eq!(off(&mut s, t0 + HOLD_REPEAT), all);
        }
    }

    /// A stop leaves no coil or magnet driven at a listener: after the last
    /// queued datagram every one is sent as off, with that tick (and v2
    /// session). Without a tick there is nothing to turn off.
    #[test]
    fn stopping_turns_coils_and_magnets_off_after_the_last_tick() {
        use super::super::decode_datagram_v2;
        for session in [None, Some(7)] {
            let listener = UdpSocket::bind("127.0.0.1:0").unwrap();
            listener
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let (mut tx, rx) = telemetry_channel(64);
            let s = TelemetrySender::new(rx, listener.local_addr().unwrap()).unwrap();
            let h = s.spawn(Duration::from_millis(1)).unwrap();
            let mut enc = session.map_or_else(TelemetryEncoder::new, |id| {
                TelemetryEncoder::with_session_id(id)
            });
            let mut batch = DatagramBatch::new();
            let mut st = TelemetryState::new();
            st.coils[3] = true;
            st.magnets[1] = 0.5;
            enc.encode_tick(9, &st, &[], &mut batch);
            assert!(tx.push_batch(&batch));
            let s = h.stop().unwrap();
            let mut driven = std::collections::BTreeSet::new();
            let mut off = Vec::new();
            let mut buf = [0u8; 2048];
            for i in 0..s.sent() {
                let n = listener.recv(&mut buf).unwrap();
                let (h, e) = match session {
                    None => decode_datagram(&buf[..n]).unwrap(),
                    Some(id) => {
                        let (h, e) = decode_datagram_v2(&buf[..n]).unwrap();
                        assert_eq!(h.session_id, id);
                        (h.header, e.to_vec())
                    }
                };
                assert_eq!(h.tick, 9);
                assert_eq!(h.is_full_state(), i < batch.len() as u64);
                for e in e {
                    let output = (e.kind as u8, e.id);
                    if !matches!(e.kind, TelemetryKind::Coil | TelemetryKind::Magnet) {
                        assert!(h.is_full_state(), "only outputs are turned off");
                        continue;
                    }
                    if e.value > 0.0 {
                        driven.insert(output);
                    } else {
                        driven.remove(&output);
                    }
                    if !h.is_full_state() {
                        off.push(output);
                    }
                }
            }
            assert!(driven.is_empty(), "left driven: {driven:?}");
            assert_eq!(off.len(), COIL_COUNT + MAGNET_COUNT);
        }
        let (_tx, rx) = telemetry_channel(64);
        let s = TelemetrySender::new(rx, "127.0.0.1:9").unwrap();
        let s = s.spawn(Duration::from_millis(1)).unwrap().stop().unwrap();
        assert_eq!((s.sent(), s.send_errors()), (0, 0));
    }

    #[test]
    fn public_constructor_clamps_to_minimum() {
        for (req, want) in [(0, 5), (2, 5), (4, 5), (5, 5), (6, 6), (64, 64)] {
            let (_tx, rx) = telemetry_channel(req);
            assert_eq!(rx.rx.capacity(), want, "requested {req}");
        }
    }

    #[test]
    fn full_state_fits_when_two_requested() {
        let (mut tx, _rx) = telemetry_channel(2);
        let mut enc = TelemetryEncoder::new();
        let mut batch = DatagramBatch::new();
        enc.encode_tick(0, &TelemetryState::new(), &[], &mut batch);
        assert_eq!(batch.len(), MAX_DATAGRAMS_PER_TICK);
        assert!(tx.push_batch(&batch));
        assert_eq!(tx.dropped(), 0);
    }

    #[test]
    fn unclamped_constructor_keeps_truncating_behaviour() {
        let (mut tx, rx) = telemetry_channel_unclamped(2);
        assert_eq!(rx.rx.capacity(), 2);
        let mut enc = TelemetryEncoder::new();
        let mut batch = DatagramBatch::new();
        enc.encode_tick(0, &TelemetryState::new(), &[], &mut batch);
        assert!(!tx.push_batch(&batch));
        assert_eq!(tx.dropped(), MAX_DATAGRAMS_PER_TICK as u64 - 2);
    }
}
