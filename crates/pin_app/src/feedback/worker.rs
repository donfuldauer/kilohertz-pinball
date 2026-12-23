//! One locally encoded stream, one device owner. The producer never waits
//! for discovery, HID writes, room in the ring or the worker's termination.

use super::session::{Admission, Reentry};
use super::{Binding, Mapper, Outcome, RelayBank, Transport, Update, connect};
use crate::dof::ResolvedDofMap;
use pin_audio::telemetry::Datagram;
use pin_core::spsc::{SpscConsumer, SpscProducer, channel};
use pin_core::telemetry::{VERSION_V2, decode_datagram, decode_datagram_v2};
use std::io;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, mpsc};
use std::thread::{self, JoinHandle, Thread};
use std::time::{Duration, Instant};

const CAPACITY: usize = 64;
const POLL: Duration = Duration::from_millis(1);
const MAX_AGE: Duration = Duration::from_millis(100);
type Packet = (Duration, Datagram);

// Cancellation must reach a full queue. Both reasons latch, so an operator
// stop can never overwrite a failure reported by the sender.
const STOP: u8 = 1;
const LOSS: u8 = 2;

struct Control {
    terminal: AtomicU8,
    worker: Thread,
    now: Box<dyn Fn() -> Duration + Send + Sync>,
}

impl Control {
    fn running(&self) -> bool {
        self.terminal.load(Ordering::Acquire) == 0
    }

    fn cancel(&self, reason: u8) {
        self.terminal.fetch_or(reason, Ordering::AcqRel);
        self.worker.unpark();
    }
}

/// Single producer for one armed table. Move it into the local telemetry
/// sender's tap. Dropping it cancels the worker, even with a full queue.
pub struct FeedbackInput {
    tx: SpscProducer<Packet>,
    control: Arc<Control>,
    last_arrival: Duration,
}

impl FeedbackInput {
    pub(super) fn last_arrival(&self) -> Duration {
        self.last_arrival
    }

    /// Offer a timestamped copy without waiting. Call on every observation,
    /// including idle passes (`None`), with the producer's cumulative loss.
    /// `true` means queued or healthy idle, with no promise of actuation.
    /// `false` is terminal. Any upstream loss or a full 64-packet queue
    /// cancels output independently of UDP delivery.
    pub fn observe(&mut self, packet: Option<&Datagram>, dropped: u64) -> bool {
        if dropped != 0 {
            self.control.cancel(LOSS);
            return false;
        }
        if !self.control.running() {
            return false;
        }
        let Some(packet) = packet else {
            return true;
        };
        let now = (self.control.now)();
        if now < self.last_arrival || self.tx.push((now, *packet)).is_err() {
            self.control.cancel(LOSS);
            return false;
        }
        self.last_arrival = now;
        self.control.worker.unpark();
        self.control.running()
    }
}

impl Drop for FeedbackInput {
    fn drop(&mut self) {
        self.control.cancel(STOP);
    }
}

/// Joins one device-owning thread on stop or drop. Each table needs a new
/// session starting at a full-state packet. No automatic recovery or replay
/// after a fault. Software cannot guarantee a timely cutoff on a stalled
/// driver, unplug, scheduling delay or process failure. Independent hardware
/// protection and a watchdog are required.
pub struct FeedbackWorker {
    thread: Option<JoinHandle<io::Result<()>>>,
    control: Arc<Control>,
}

impl FeedbackWorker {
    /// After SDL startup, open the vetted native profile on its owner thread.
    /// Only trusted local settings may supply the opt-in and bindings.
    /// Disabled, unconfigured or absent returns `Ok(None)`. On success the
    /// worker has completed the startup OFF writes. Stop before SDL teardown.
    pub fn start(
        enabled: bool,
        map: Option<&ResolvedDofMap>,
        bindings: &[Binding],
    ) -> io::Result<Option<(Self, FeedbackInput)>> {
        let Some(map) = map.filter(|_| enabled && !bindings.is_empty()) else {
            return Ok(None);
        };
        let origin = Instant::now();
        Self::launch_native(map, bindings, move || origin.elapsed(), None)
    }

    pub(super) fn launch_native(
        map: &ResolvedDofMap,
        bindings: &[Binding],
        now: impl Fn() -> Duration + Send + Sync + 'static,
        reentry: Option<Reentry>,
    ) -> io::Result<Option<(Self, FeedbackInput)>> {
        let owned = map.clone();
        let bindings = bindings.to_vec();
        Self::launch(
            map,
            move || connect(true, Some(&owned), &bindings),
            now,
            reentry,
        )
    }

    /// Trusted host injection for a checked transport. Native callers use
    /// [`Self::start`]. The factory runs once on the same worker that owns all
    /// writes and destruction. `Ok(None)` means absent. The nonblocking clock
    /// supplies elapsed monotonic time on both the inlet and worker threads.
    /// It may stand still. The worker requests timer service at least every
    /// millisecond while idle and refuses queued work aged 100 ms or more.
    pub fn start_with<T: Transport + Send + 'static>(
        map: &ResolvedDofMap,
        open: impl FnOnce() -> io::Result<Option<RelayBank<T>>> + Send + 'static,
        now: impl Fn() -> Duration + Send + Sync + 'static,
    ) -> io::Result<Option<(Self, FeedbackInput)>> {
        Self::launch(map, open, now, None)
    }

    // Only the factory crosses threads. The native bank itself is !Send.
    pub(super) fn launch<T: Transport>(
        map: &ResolvedDofMap,
        open: impl FnOnce() -> io::Result<Option<RelayBank<T>>> + Send + 'static,
        now: impl Fn() -> Duration + Send + Sync + 'static,
        reentry: Option<Reentry>,
    ) -> io::Result<Option<(Self, FeedbackInput)>> {
        let mapper = Mapper::new(map).map_err(io::Error::other)?;
        let (tx, rx) = channel(CAPACITY);
        let (ready, startup) = mpsc::sync_channel(1);
        let thread = thread::Builder::new()
            .name("pin-feedback".into())
            .spawn(move || {
                let Some(mut bank) = open()? else {
                    return Ok(());
                };
                let start = now();
                if let Some(sync) = &reentry {
                    sync.ready(start)?;
                }
                bank.poll(start)?;
                let mut service = Service {
                    bank,
                    control: Arc::new(Control {
                        terminal: AtomicU8::new(0),
                        worker: thread::current(),
                        now: Box::new(now),
                    }),
                };
                if ready.send((Arc::clone(&service.control), start)).is_err() {
                    return service.bank.shutdown();
                }
                let result = service.run(
                    rx,
                    mapper,
                    Stream {
                        last: None,
                        reentry,
                    },
                );
                service.control.cancel(STOP);
                result.and(service.bank.shutdown())
            })?;
        // No bank or an error closes the startup channel. Join in both cases
        // to propagate the actual factory result, including a worker panic.
        let Ok((control, last_arrival)) = startup.recv() else {
            join(thread)?;
            return Ok(None);
        };
        let input = FeedbackInput {
            tx,
            control: Arc::clone(&control),
            last_arrival,
        };
        Ok(Some((
            Self {
                thread: Some(thread),
                control,
            },
            input,
        )))
    }

    /// Cancel pending output, attempt OFF on all bound channels and join
    /// even if the inlet is still live. A write already started can finish.
    /// Returns an error for session, data, worker or transport failure.
    pub fn stop(mut self) -> io::Result<()> {
        self.shutdown()
    }

    pub(super) fn running(&self) -> bool {
        self.control.running()
    }

    pub(super) fn cancel(&self) {
        self.control.cancel(STOP);
    }

    fn shutdown(&mut self) -> io::Result<()> {
        if let Some(thread) = self.thread.take() {
            self.cancel();
            join(thread)?;
            if self.control.terminal.load(Ordering::Acquire) & LOSS != 0 {
                return Err(io::Error::other(
                    "feedback inlet lost telemetry or clock order",
                ));
            }
        }
        Ok(())
    }
}

impl Drop for FeedbackWorker {
    fn drop(&mut self) {
        let _ = self.shutdown();
    }
}

fn join(thread: JoinHandle<io::Result<()>>) -> io::Result<()> {
    thread
        .join()
        .map_err(|_| io::Error::other("feedback worker panicked"))?
}

// Logical replay can recover across discontinuities. Live output must
// instead stay on one ordered local stream, including all same-tick chunks.
#[derive(Default)]
struct Stream {
    last: Option<(Option<u64>, u64)>,
    reentry: Option<Reentry>,
}

impl Stream {
    fn admit(&mut self, bytes: &[u8]) -> io::Result<Admission> {
        let (session, header, entries) = if bytes.get(4) == Some(&VERSION_V2) {
            decode_datagram_v2(bytes).map(|(s, entries)| (Some(s.session_id), s.header, entries))
        } else {
            decode_datagram(bytes).map(|(h, entries)| (None, h, entries))
        }
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        let admission = match &mut self.reentry {
            Some(sync) => sync.admit(header, &entries)?,
            None => Admission::Live,
        };
        if matches!(admission, Admission::Ignore) {
            return Ok(admission);
        }
        let valid = match self.last {
            None => header.is_full_state(),
            Some((id, tick)) => id == session && tick <= header.tick,
        };
        if !valid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "discontinuous feedback stream",
            ));
        }
        self.last = Some((session, header.tick));
        Ok(admission)
    }
}

struct Service<T: Transport> {
    bank: RelayBank<T>,
    control: Arc<Control>,
}

impl<T: Transport> Service<T> {
    fn run(
        &mut self,
        mut rx: SpscConsumer<Packet>,
        mut mapper: Mapper,
        mut stream: Stream,
    ) -> io::Result<()> {
        while self.control.running() {
            self.bank.poll((self.control.now)())?;
            if !self.control.running() {
                break;
            }
            let Some((arrival, packet)) = rx.pop() else {
                thread::park_timeout(POLL);
                continue;
            };
            self.service_time(arrival)?;
            let bytes = packet.as_bytes();
            let allow_rise = match stream.admit(bytes)? {
                Admission::Ignore => continue,
                Admission::Muted => false,
                Admission::Live => match &stream.reentry {
                    Some(sync) => sync.ready(arrival)?,
                    None => true,
                },
            };
            let mut result = Ok(());
            let outcome = mapper.process(bytes, |update| {
                if result.is_ok() && self.control.running() {
                    result = self.apply(update, arrival, allow_rise);
                }
            });
            result?;
            if outcome != Outcome::Applied {
                return Err(io::Error::other("feedback mapping rejected a packet"));
            }
        }
        Ok(())
    }

    fn service_time(&self, arrival: Duration) -> io::Result<Duration> {
        let now = (self.control.now)();
        if now.checked_sub(arrival).is_none_or(|age| age >= MAX_AGE) {
            return Err(io::Error::other(
                "expired feedback packet or backward clock",
            ));
        }
        Ok(now)
    }

    fn apply(&mut self, update: Update, arrival: Duration, allow_rise: bool) -> io::Result<()> {
        // Poll separately at the same timestamp used by apply. An overdue
        // OFF can block, so recheck cancellation and age before any new ON.
        let now = self.service_time(arrival)?;
        self.bank.poll(now)?;
        if self.control.running() {
            if self.service_time(arrival)? < now {
                return Err(io::Error::other("feedback clock moved backwards"));
            }
            self.bank.apply_level(update, now, allow_rise)?;
        }
        Ok(())
    }
}

impl<T: Transport> Drop for Service<T> {
    fn drop(&mut self) {
        // Also close the inlet on unwinding, before dropping the bank.
        self.control.cancel(STOP);
    }
}

#[cfg(test)]
mod tests;
