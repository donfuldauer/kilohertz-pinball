//! Hand off the existing local sender's single inlet. Only the owner may
//! replace or remove it. The sender never waits for an owner or a device.

use super::relay::MIN_OFF;
use super::{Binding, FeedbackInput, FeedbackWorker, RelayBank, Transport};
use crate::dof::ResolvedDofMap;
use pin_audio::telemetry::{
    COIL_COUNT, Datagram, FULL_STATE_ENTRIES, GI_COUNT, LAMP_COUNT, MAGNET_COUNT,
    MAX_ENTRIES_PER_DATAGRAM, MAX_IMPULSES_PER_TICK, SWITCH_COUNT, TelemetryEntry, TelemetryHeader,
    TelemetryKind,
};
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type Clock = Arc<dyn Fn() -> Duration + Send + Sync>;

// The first observation can be in flight at installation, even an empty
// pass. Only a *later* empty pass proves the sender drained the old packets.
enum Drain {
    First,
    UntilEmpty,
    Forward,
}

struct Inlet {
    drain: Drain,
    input: FeedbackInput,
}

impl Inlet {
    fn observe(&mut self, packet: Option<&Datagram>, dropped: u64) {
        if dropped != 0 || matches!(self.drain, Drain::Forward) {
            self.input.observe(packet, dropped);
        } else if matches!(self.drain, Drain::First) {
            self.drain = Drain::UntilEmpty;
        } else if packet.is_none() {
            self.drain = Drain::Forward;
        }
    }
}

#[derive(Default)]
struct Link {
    inlet: Mutex<Option<Inlet>>,
    started: AtomicBool,
    lost: AtomicBool,
    closed: AtomicBool,
}

struct Tap(Arc<Link>);

impl Tap {
    fn observe(&self, packet: Option<&Datagram>, dropped: u64) {
        // Record loss independently of the slot, even while disabled or
        // during startup or shutdown. The owner checks again after a change.
        if dropped != 0 {
            self.0.lost.store(true, Ordering::Release);
        }
        if packet.is_some() {
            self.0.started.store(true, Ordering::Release);
        }
        // Only installation and retirement take this lock on the owner.
        // During either transition there is no live stream to preserve.
        if let Ok(mut slot) = self.0.inlet.try_lock()
            && let Some(inlet) = slot.as_mut()
        {
            // A transition may have hidden the original loss from this
            // inlet. Never deliver a packet to a known-tainted session.
            let lost = self.0.lost.load(Ordering::Acquire);
            inlet.observe(packet, dropped.max(u64::from(lost)));
        }
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        self.0.closed.store(true, Ordering::Release);
        if let Ok(mut slot) = self.0.inlet.try_lock() {
            // Input drop cancels even before the first observation. Only
            // the owner joins. A concurrent installer checks closed too.
            slot.take();
        }
    }
}

/// One cabinet's opt-in feedback across links, pauses and settings changes.
///
/// Keep this owner for the application lifetime. Obtain one [`Self::tap`] per
/// new local telemetry link, then make the first arming decision before the
/// simulation starts. [`Self::stop`] joins the output worker without stopping
/// UDP. Stop before pause, table or link teardown and SDL shutdown. On drop
/// the owner also cancels and joins. A setup, stream or worker fault latches
/// for the rest of this owner's lifetime.
///
/// **Unverified on hardware.** Use only independently protected outputs with
/// a watchdog and a safety cutoff. Software cannot guarantee timely shutdown
/// on process failure, scheduling delay, unplug or a stalled driver.
pub struct FeedbackSessions {
    now: Clock,
    link: Option<Arc<Link>>,
    worker: Option<FeedbackWorker>,
    joined: Option<Duration>,
    failed: bool,
}

impl Default for FeedbackSessions {
    /// Start disabled with one elapsed monotonic clock across all links.
    fn default() -> Self {
        let origin = Instant::now();
        Self::with_clock(move || origin.elapsed())
    }
}

impl FeedbackSessions {
    /// Inject a trusted, nonblocking clock for the owner, sender and workers.
    /// Supply elapsed time from one monotonic origin. Time may stand still.
    pub fn with_clock(now: impl Fn() -> Duration + Send + Sync + 'static) -> Self {
        Self {
            now: Arc::new(now),
            link: None,
            worker: None,
            joined: None,
            failed: false,
        }
    }

    /// Obtain the sole callback for a new, pre-tick local
    /// [`TelemetryLink`](crate::orchestrator::TelemetryLink::open_with_tap).
    /// Never feed it network data. A second simultaneous tap is refused.
    /// Dropping an unused callback is harmless. Losing it while armed cancels
    /// the worker and faults this owner. Stop before closing the old link.
    pub fn tap(
        &mut self,
    ) -> io::Result<impl FnMut(Option<&Datagram>, u64) + Send + 'static + use<>> {
        if self
            .link
            .as_ref()
            .is_some_and(|link| !link.closed.load(Ordering::Acquire))
        {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "feedback tap in use",
            ));
        }
        self.check()?;
        let link = Arc::new(Link::default());
        self.link = Some(Arc::clone(&link));
        let tap = Tap(link);
        Ok(move |packet: Option<&Datagram>, dropped| tap.observe(packet, dropped))
    }

    /// Stop and join any prior worker, then apply trusted local settings.
    /// Call after SDL startup. Disabled, missing map, empty bindings or an
    /// absent device returns `Ok(false)`. Only a requested start needs a tap.
    /// Setup and worker faults are terminal.
    ///
    /// `Ok(true)` confirms startup OFF and inlet installation. A live change
    /// waits for a sender drain and a complete muted full state. A new link
    /// following a joined worker also starts muted. A new edge must arrive at
    /// least 100 ms after the join to be eligible.
    pub fn arm(
        &mut self,
        enabled: bool,
        map: Option<&ResolvedDofMap>,
        bindings: &[Binding],
    ) -> io::Result<bool> {
        let Some(map) = map.filter(|_| enabled && !bindings.is_empty()) else {
            self.stop()?;
            return Ok(false);
        };
        self.replace(|now, sync| FeedbackWorker::launch_native(map, bindings, move || now(), sync))
    }

    /// Like [`Self::arm`], with a trusted factory for a checked mock bank.
    /// The factory, writes and destruction run on the output worker. Return
    /// `Ok(None)` for absence. Use [`Self::arm`] for the vetted native profile.
    pub fn arm_with<T: Transport + Send + 'static>(
        &mut self,
        map: &ResolvedDofMap,
        open: impl FnOnce() -> io::Result<Option<RelayBank<T>>> + Send + 'static,
    ) -> io::Result<bool> {
        self.replace(|now, sync| FeedbackWorker::launch(map, open, move || now(), sync))
    }

    fn replace(
        &mut self,
        launch: impl FnOnce(
            Clock,
            Option<Reentry>,
        ) -> io::Result<Option<(FeedbackWorker, FeedbackInput)>>,
    ) -> io::Result<bool> {
        let first = self.retire()?;
        let Some(link) = self
            .link
            .as_ref()
            .filter(|link| !link.closed.load(Ordering::Acquire))
        else {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "feedback needs a live tap",
            ));
        };
        let sync = (!first || self.joined.is_some()).then(|| Reentry::new(first, self.joined));
        let pair = launch(Arc::clone(&self.now), sync).inspect_err(|_| self.failed = true)?;
        if let Some((worker, input)) = pair {
            self.worker = Some(worker);
            let drain = if first { Drain::Forward } else { Drain::First };
            *link.inlet.lock().unwrap_or_else(|e| e.into_inner()) = Some(Inlet { drain, input });
        }
        // The sender may have stopped or reported loss while the factory
        // ran, including during installation. Never leave that bank armed.
        self.check()?;
        Ok(self.worker.is_some())
    }

    /// Poll for a terminal loss, disconnect or worker failure during normal
    /// app service. Healthy and synchronizing sessions need no I/O or locks.
    /// On failure, cancel, attempt OFF and join before returning the error.
    pub fn check(&mut self) -> io::Result<()> {
        if self.failed
            || self.link.as_ref().is_some_and(|link| {
                link.lost.load(Ordering::Acquire)
                    || (self.worker.is_some() && link.closed.load(Ordering::Acquire))
            })
            || self.worker.as_ref().is_some_and(|worker| !worker.running())
        {
            self.failed = true;
            return self.stop();
        }
        Ok(())
    }

    /// Cancel pending work, attempt OFF and join. An in-flight write can
    /// finish. A healthy stop is idempotent and leaves the sender usable.
    /// Any latched failure is returned even on a repeated stop or disable.
    pub fn stop(&mut self) -> io::Result<()> {
        self.retire().map(|_| ())
    }

    // Return whether this was the link's one pre-tick opportunity.
    fn retire(&mut self) -> io::Result<bool> {
        let Some(link) = &self.link else {
            return Ok(false);
        };
        let first = !link.started.swap(true, Ordering::AcqRel);
        if let Some(worker) = self.worker.take() {
            worker.cancel();
            let inlet = link.inlet.lock().unwrap_or_else(|e| e.into_inner()).take();
            self.failed |= link.closed.load(Ordering::Acquire);
            let stopping = (self.now)();
            self.failed |= inlet
                .as_ref()
                .is_some_and(|i| stopping < i.input.last_arrival());
            drop(inlet);
            let result = worker.stop();
            let joined = (self.now)();
            self.failed |= joined < stopping;
            self.joined = Some(joined);
            result.inspect_err(|_| self.failed = true)?;
        } else if let Some(joined) = self.joined {
            // Refuse a regressed clock before opening a replacement. A
            // repeated healthy stop must not move the off-time origin.
            self.failed |= (self.now)() < joined;
        }
        self.failed |= link.lost.load(Ordering::Acquire);
        if self.failed {
            return Err(io::Error::other("feedback session failed"));
        }
        Ok(first)
    }
}

impl Drop for FeedbackSessions {
    fn drop(&mut self) {
        let _ = self.stop();
    }
}

pub(super) enum Admission {
    Ignore,
    Muted,
    Live,
}

// Runs on the worker, sharing its existing decoder and ordered stream
// checks. The full flag alone also matches the tail of a pre-change batch.
pub(super) struct Reentry {
    first: bool,
    joined: Option<Duration>,
    tick: Option<u64>,
    offset: usize,
}

impl Reentry {
    fn new(first: bool, joined: Option<Duration>) -> Self {
        Self {
            first,
            joined,
            tick: None,
            offset: 0,
        }
    }

    pub(super) fn ready(&self, arrival: Duration) -> io::Result<bool> {
        let Some(joined) = self.joined else {
            return Ok(true);
        };
        let elapsed = arrival
            .checked_sub(joined)
            .ok_or_else(|| io::Error::other("feedback clock moved backwards across shutdown"))?;
        Ok(elapsed >= MIN_OFF)
    }

    pub(super) fn admit(
        &mut self,
        header: TelemetryHeader,
        entries: &[TelemetryEntry],
    ) -> io::Result<Admission> {
        if self.offset == FULL_STATE_ENTRIES {
            return Ok(if self.tick == Some(header.tick) {
                Admission::Muted
            } else {
                Admission::Live
            });
        }
        if self.tick.is_none() {
            let starts_full = header.is_full_state()
                && entries
                    .first()
                    .is_some_and(|e| e.kind == TelemetryKind::Switch && e.id == 0);
            if !starts_full && !self.first {
                return Ok(Admission::Ignore);
            }
            self.tick = Some(header.tick);
        }
        let count = (FULL_STATE_ENTRIES - self.offset).min(MAX_ENTRIES_PER_DATAGRAM);
        let last = self.offset + count == FULL_STATE_ENTRIES;
        let max = count + if last { MAX_IMPULSES_PER_TICK } else { 0 };
        if !header.is_full_state()
            || self.tick != Some(header.tick)
            || !(count..=max).contains(&entries.len())
            || !entries[..count]
                .iter()
                .enumerate()
                .all(|(i, e)| state_at(self.offset + i, e))
            || !entries[count..]
                .iter()
                .all(|e| e.kind == TelemetryKind::HapticImpulse)
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "inconsistent feedback baseline",
            ));
        }
        self.offset += count;
        Ok(Admission::Muted)
    }
}

// The local encoder emits all states in kind and ID order before impulses.
fn state_at(mut index: usize, entry: &TelemetryEntry) -> bool {
    for (kind, count) in [
        (TelemetryKind::Switch, SWITCH_COUNT),
        (TelemetryKind::Coil, COIL_COUNT),
        (TelemetryKind::Lamp, LAMP_COUNT),
        (TelemetryKind::Gi, GI_COUNT),
        (TelemetryKind::Magnet, MAGNET_COUNT),
    ] {
        if index < count {
            return entry.kind == kind && usize::from(entry.id) == index;
        }
        index -= count;
    }
    false
}

#[cfg(test)]
mod tests;
