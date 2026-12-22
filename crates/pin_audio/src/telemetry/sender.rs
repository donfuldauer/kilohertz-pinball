//! Datagram ring (sim thread → telemetry thread) and the UDP sender.

use super::{Datagram, DatagramBatch, MAX_DATAGRAMS_PER_TICK};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use core::time::Duration;
use pin_core::spsc::{SpscConsumer, SpscProducer, channel};
use std::io::{self, Write as _};
use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::sync::Arc;
use std::thread::JoinHandle;

/// Default ring capacity in datagrams (≈ 93 KB; more than ten full-state
/// ticks, or 64 ms of single-datagram ticks).
pub const DEFAULT_TELEMETRY_RING_CAPACITY: usize = 64;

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
    (
        TelemetryTx {
            tx,
            dropped: Arc::clone(&dropped),
        },
        TelemetryReceiver { rx, dropped },
    )
}

/// Sim-thread end of the datagram ring. Wait-free and allocation-free.
pub struct TelemetryTx {
    tx: SpscProducer<Datagram>,
    dropped: Arc<AtomicU64>,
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

    /// Datagrams dropped because the ring was full.
    pub fn dropped(&self) -> u64 {
        self.dropped.load(Ordering::Relaxed)
    }
}

/// Consumer end of the datagram ring.
pub struct TelemetryReceiver {
    rx: SpscConsumer<Datagram>,
    dropped: Arc<AtomicU64>,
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
            match self.socket.send_to(d.as_bytes(), self.dest) {
                Ok(_) => self.sent += 1,
                Err(_) => self.errors += 1,
            }
            n += 1;
        }
        n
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
    /// ring and parks for up to `poll` whenever it is empty. On stop it does
    /// one final bounded [`pump`](Self::pump), so a producer that keeps
    /// pushing cannot delay shutdown. A datagram can
    /// therefore leave up to `poll` after the sim pushed it: use
    /// `poll ≤ 1 ms` (one tick) in the app.
    pub fn spawn(self, poll: Duration) -> io::Result<TelemetrySenderHandle> {
        self.spawn_pumping(poll, |sender, _| sender.pump())
    }

    /// Like [`Self::spawn`], also observe each datagram on the sender thread
    /// before its UDP send attempt, regardless of network success. An empty
    /// pass reports `None`. Each observation includes the cumulative number
    /// dropped by the producer, so even loss followed by silence is visible.
    ///
    /// The tap must be nonblocking. Hand off work to a bounded queue and
    /// keep device I/O and joins elsewhere. The sender drops the tap before
    /// its final UDP-only drain.
    pub fn spawn_with_tap(
        self,
        poll: Duration,
        mut tap: impl FnMut(Option<&Datagram>, u64) + Send + 'static,
    ) -> io::Result<TelemetrySenderHandle> {
        self.spawn_pumping(poll, move |sender, stop| {
            let count = sender.pump_with(|packet, rx| {
                if !stop.load(Ordering::Acquire) {
                    tap(Some(packet), rx.dropped());
                }
            });
            if count == 0 && !stop.load(Ordering::Acquire) {
                tap(None, sender.dropped());
            }
            count
        })
    }

    fn spawn_pumping(
        mut self,
        poll: Duration,
        mut pump: impl FnMut(&mut Self, &AtomicBool) -> usize + Send + 'static,
    ) -> io::Result<TelemetrySenderHandle> {
        let stop = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&stop);
        let thread = std::thread::Builder::new()
            .name("pin-telemetry".into())
            .spawn(move || {
                while !flag.load(Ordering::Acquire) {
                    if pump(&mut self, &flag) == 0 {
                        std::thread::park_timeout(poll);
                    }
                }
                drop(pump);
                self.pump();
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
    /// Stops the thread after a final pump and returns the sender (`None` if
    /// the thread panicked).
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
            (1, 0, 0)
        );
        let mut buf = [0; 2048];
        let n = listener.recv(&mut buf).unwrap();
        assert_eq!(&buf[..n], batch.datagrams()[0].as_bytes());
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
            (0, 1, 4)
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
        assert_eq!(s.sent(), 2);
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
