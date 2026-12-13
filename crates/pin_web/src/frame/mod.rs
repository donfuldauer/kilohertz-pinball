//! The web loop (D44, SPEC §0, §2.2; REQ-WEB-017, REQ-WEB-018,
//! REQ-WEB-019, REQ-LAT-004 on the browser clock).
//!
//! The browser has no sim thread: the page's `requestAnimationFrame`
//! callback calls [`FrameLoop::frame`] once per animation frame, which runs
//! the 1 ms ticks that became due since the last frame, on the main thread,
//! and leaves the latest [`FrameStateSnapshot`] for the renderer. Every
//! timestamp is in milliseconds of the `performance.now()` timebase, which
//! `event.timeStamp` and the rAF timestamp share; inside, time is integer
//! nanoseconds ([`ms_to_ns`]).
//!
//! # Semantics
//!
//! * **Epoch.** Tick `k` ends at `epoch_ns + k · TICK_NS` on the browser
//!   clock. [`FrameLoop::new`] sets the epoch to the start time.
//! * **Due ticks and the 50-tick cap (REQ-WEB-017).** A frame at `raf_ms`
//!   has `floor((raf_ns − epoch_ns) / TICK_NS) − tick` due ticks (0 when
//!   the timestamp is at or before the last executed tick's end, also when
//!   time runs backwards). At most [`MAX_TICKS_PER_FRAME`] run; the rest are
//!   dropped and counted ([`FrameLoop::dropped_total`]) exactly as the
//!   native `SimLoop::skip_ticks`: the epoch moves forward by
//!   `dropped · TICK_NS`, the tick counter does not.
//! * **Hidden tab (REQ-WEB-017).** [`FrameLoop::set_visible`]`(false)`
//!   pauses simulated time; `true` takes a fresh epoch
//!   (`now_ns − tick · TICK_NS`), so the hidden time is neither caught up
//!   nor counted as dropped.
//! * **Frame guard (REQ-WEB-018).** The frame reads the injected clock once
//!   before its first tick (`t0`) and once after every tick. Once
//!   `clock − t0 ≥` [`FRAME_GUARD_MS`] and ticks of the frame remain, the
//!   frame stops: at most one tick runs past 8 ms of script time, and a
//!   frame with due ticks always runs at least one. The unrun ticks are
//!   *owed*, not dropped: they stay due and are recomputed (and capped)
//!   at the next frame.
//! * **Too slow (REQ-WEB-018).** A frame that the guard stopped or that
//!   dropped ticks is *throttled*. A run of consecutive throttled frames
//!   that spans [`THROTTLE_LIMIT_MS`] (rAF time from the run's first
//!   frame) sets [`FrameLoop::too_slow`], latched until a non-throttled
//!   frame (a frame with no due tick counts as non-throttled) or a
//!   hide/resume; the page then shows [`RULES_TOO_SLOW_MESSAGE`].
//! * **Inputs (REQ-WEB-019, REQ-LAT-004).** [`FrameLoop::push_input`]
//!   queues an event stamped with `event.timeStamp` in arrival order. Each
//!   executed tick `k` delivers, head first, the queued events whose raw
//!   stamp is `≤` the tick's end (at most [`MAX_INPUTS_PER_TICK`]; the rest
//!   stay queued), re-stamped onto the tick clock (`raw − epoch_ns`,
//!   saturating at 0) on which tick `k` ends at `k · TICK_NS`: the step
//!   applies an event in the tick its stamp falls in. An event that arrives
//!   after its tick has run, or that is stamped in dropped or hidden time,
//!   is applied by the next executed tick.
//! * **Tick API.** [`FrameLoop::run_ticks`] takes the tick count as `f64`
//!   (what JavaScript passes), validates it ([`validate_tick_count`]) and
//!   refuses more than [`MAX_TICKS_PER_CALL`].
//!
//! The guard and the cap only change how many ticks run in a frame and
//! which wall time is dropped, never what a tick computes: replay hashes
//! are unchanged. After [`FrameLoop::new`] nothing allocates (R4): the
//! input queue and the per-tick input buffer are fixed-capacity.
#![forbid(unsafe_code)]

use arrayvec::ArrayVec;
use core::fmt;
use pin_core::input::{CabinetInput, InputEvent, InputEventKind};
use pin_core::sim::{SimStep, TICK_NS, tick_end_ns};
use pin_core::snapshot::FrameStateSnapshot;

#[cfg(test)]
mod tests;

/// Most 1 ms ticks one animation frame runs (D44, REQ-WEB-017); the rest
/// are dropped and counted. The native 8-tick catch-up cap does not apply.
pub const MAX_TICKS_PER_FRAME: u32 = 50;

/// Most ticks one [`FrameLoop::run_ticks`] call accepts.
pub const MAX_TICKS_PER_CALL: u32 = 10_000;

/// Script time per frame after which stepping stops until the next frame
/// (REQ-WEB-018), milliseconds.
pub const FRAME_GUARD_MS: f64 = 8.0;

/// Consecutive throttled time after which the rules are reported too slow
/// (REQ-WEB-018), milliseconds.
pub const THROTTLE_LIMIT_MS: f64 = 2000.0;

/// Capacity of the input queue between the DOM listeners and the ticks.
pub const INPUT_QUEUE_CAPACITY: usize = 1024;

/// Most input events one tick delivers (the native per-tick buffer); the
/// excess stays queued for the next executed tick.
pub const MAX_INPUTS_PER_TICK: usize = 256;

/// The page's text when the rules are too slow (REQ-WEB-018).
pub const RULES_TOO_SLOW_MESSAGE: &str =
    "rules too slow: this table's rules cannot keep up on this device";

/// [`RULES_TOO_SLOW_MESSAGE`].
#[must_use]
pub fn rules_too_slow_message() -> &'static str {
    RULES_TOO_SLOW_MESSAGE
}

/// Why a frame-loop call was refused.
#[derive(Debug, Clone, PartialEq)]
pub enum FrameError {
    /// A timestamp is NaN, infinite or negative.
    BadTimestamp,
    /// A tick count is NaN, infinite, negative, not an integer or above
    /// [`MAX_TICKS_PER_CALL`].
    BadTickCount,
    /// The input queue holds [`INPUT_QUEUE_CAPACITY`] events.
    InputQueueFull,
}

impl fmt::Display for FrameError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FrameError::BadTimestamp => f.write_str("bad timestamp"),
            FrameError::BadTickCount => f.write_str("bad tick count"),
            FrameError::InputQueueFull => f.write_str("input queue full"),
        }
    }
}

impl std::error::Error for FrameError {}

/// Milliseconds of the browser clock to integer nanoseconds:
/// `(ms · 1e6).round()`, saturating at `u64::MAX`.
///
/// # Errors
/// [`FrameError::BadTimestamp`] for NaN, infinite or negative `ms`
/// (`-0.0` is 0).
pub fn ms_to_ns(ms: f64) -> Result<u64, FrameError> {
    if !ms.is_finite() || ms < 0.0 {
        return Err(FrameError::BadTimestamp);
    }
    // `as` saturates at u64::MAX (and never wraps).
    Ok((ms * 1e6).round() as u64)
}

/// Validates a tick count passed from JavaScript as a number (a negative
/// count once reached a `u32` parameter as `2^32 − k` and froze the page).
///
/// # Errors
/// [`FrameError::BadTickCount`] for NaN, ±infinity, a negative value, a
/// non-integer or more than [`MAX_TICKS_PER_CALL`]. `0` (and `-0.0`) is
/// `Ok(0)`.
pub fn validate_tick_count(n: f64) -> Result<u32, FrameError> {
    if !n.is_finite() || n < 0.0 || n.fract() != 0.0 || n > f64::from(MAX_TICKS_PER_CALL) {
        return Err(FrameError::BadTickCount);
    }
    Ok(n as u32)
}

/// The page-visible text of [`validate_tick_count`] (the
/// `frame_tick_count` export): `ok <N>` or `ERR bad tick count`.
#[must_use]
pub fn tick_count_text(n: f64) -> String {
    match validate_tick_count(n) {
        Ok(n) => format!("ok {n}"),
        Err(e) => format!("ERR {e}"),
    }
}

/// What one animation frame did.
#[derive(Debug, Clone, PartialEq)]
pub struct FrameReport {
    /// Ticks run in this frame.
    pub ticks_run: u32,
    /// Ticks dropped by the 50-tick cap in this frame.
    pub dropped: u64,
    /// The 8 ms guard stopped the frame with ticks left.
    pub guard_stopped: bool,
    /// Ticks still due at the end of the frame because of the guard.
    pub owed: u64,
    /// The rules are too slow (latched, REQ-WEB-018).
    pub too_slow: bool,
    /// The tab is hidden: nothing ran.
    pub paused: bool,
}

/// The fixed-capacity input queue (arrival order; raw browser-clock
/// stamps in `timestamp_ns`).
struct InputQueue {
    buf: Box<[InputEvent]>,
    head: usize,
    len: usize,
}

impl InputQueue {
    fn new() -> InputQueue {
        let blank = InputEvent::button(0, CabinetInput::LeftFlipper, false);
        InputQueue {
            buf: vec![blank; INPUT_QUEUE_CAPACITY].into_boxed_slice(),
            head: 0,
            len: 0,
        }
    }

    fn push(&mut self, ev: InputEvent) -> bool {
        if self.len == INPUT_QUEUE_CAPACITY {
            return false;
        }
        let at = (self.head + self.len) % INPUT_QUEUE_CAPACITY;
        self.buf[at] = ev;
        self.len += 1;
        true
    }

    fn peek(&self) -> Option<InputEvent> {
        (self.len > 0).then(|| self.buf[self.head])
    }

    fn pop(&mut self) {
        if self.len > 0 {
            self.head = (self.head + 1) % INPUT_QUEUE_CAPACITY;
            self.len -= 1;
        }
    }
}

/// The single-threaded web loop (D44): epoch, tick counter, input queue
/// and the latest snapshot. The simulation is passed to each call, so any
/// [`SimStep`] (the engine's `Simulation`, a test stub) can be driven.
/// See the module documentation for the semantics.
pub struct FrameLoop {
    epoch_ns: u64,
    tick: u64,
    visible: bool,
    queue: InputQueue,
    delivery_limit: usize,
    delivered: ArrayVec<InputEvent, MAX_INPUTS_PER_TICK>,
    snapshot: Box<FrameStateSnapshot>,
    dropped_total: u64,
    owed_total: u64,
    inputs_delivered: u64,
    inputs_refused: u64,
    /// rAF time of the current throttled run's first frame.
    throttle_start_ms: Option<f64>,
    too_slow: bool,
}

impl fmt::Debug for FrameLoop {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrameLoop")
            .field("epoch_ns", &self.epoch_ns)
            .field("tick", &self.tick)
            .field("visible", &self.visible)
            .field("queued_inputs", &self.queue.len)
            .field("dropped_total", &self.dropped_total)
            .field("owed_total", &self.owed_total)
            .field("too_slow", &self.too_slow)
            .finish_non_exhaustive()
    }
}

impl FrameLoop {
    // The page synthesizes up to two additional axis changes on each
    // simulation tick, even in the absence of any new button edges.
    // Defer overflow to the next tick instead of losing the release.
    #[cfg(any(
        test,
        all(target_arch = "wasm32", any(feature = "webgpu", feature = "webgl"))
    ))]
    pub(crate) fn live_cabinet(start_ms: f64) -> Result<Self, FrameError> {
        let mut timing = Self::new(start_ms)?;
        timing.delivery_limit = MAX_INPUTS_PER_TICK - 2;
        Ok(timing)
    }

    /// A visible loop at tick 0 whose epoch is `start_ms` (tick `k` ends at
    /// `start_ms + k` ms), with an empty input queue. All buffers are
    /// allocated here.
    ///
    /// # Errors
    /// [`FrameError::BadTimestamp`] for an invalid `start_ms`.
    pub fn new(start_ms: f64) -> Result<FrameLoop, FrameError> {
        Ok(FrameLoop {
            epoch_ns: ms_to_ns(start_ms)?,
            tick: 0,
            visible: true,
            queue: InputQueue::new(),
            delivery_limit: MAX_INPUTS_PER_TICK,
            delivered: ArrayVec::new(),
            snapshot: Box::default(),
            dropped_total: 0,
            owed_total: 0,
            inputs_delivered: 0,
            inputs_refused: 0,
            throttle_start_ms: None,
            too_slow: false,
        })
    }

    /// Queues an input event stamped `time_stamp_ms` (`event.timeStamp`),
    /// in arrival order (REQ-WEB-019). Allocation-free.
    ///
    /// # Errors
    /// [`FrameError::BadTimestamp`] for an invalid stamp (nothing is
    /// queued); [`FrameError::InputQueueFull`] when
    /// [`INPUT_QUEUE_CAPACITY`] events are queued (counted in
    /// [`inputs_refused`](Self::inputs_refused)).
    pub fn push_input(
        &mut self,
        time_stamp_ms: f64,
        kind: InputEventKind,
    ) -> Result<(), FrameError> {
        let timestamp_ns = ms_to_ns(time_stamp_ms)?;
        if self.queue.push(InputEvent { timestamp_ns, kind }) {
            Ok(())
        } else {
            self.inputs_refused += 1;
            Err(FrameError::InputQueueFull)
        }
    }

    /// One animation frame at rAF timestamp `raf_ms`; `clock` returns
    /// `performance.now()` in ms (injected so tests use simulated time).
    /// Runs the due ticks (at most [`MAX_TICKS_PER_FRAME`], dropping and
    /// counting the rest) under the [`FRAME_GUARD_MS`] guard; see the module
    /// documentation. `clock` is read once before the first tick and once
    /// after each tick, never when no tick is due or the tab is hidden.
    /// Allocation-free.
    ///
    /// # Errors
    /// [`FrameError::BadTimestamp`] for an invalid `raf_ms` (nothing
    /// changes).
    pub fn frame(
        &mut self,
        sim: &mut dyn SimStep,
        raf_ms: f64,
        clock: &mut dyn FnMut() -> f64,
    ) -> Result<FrameReport, FrameError> {
        let raf_ns = ms_to_ns(raf_ms)?;
        if !self.visible {
            self.end_throttle_run();
            return Ok(FrameReport {
                ticks_run: 0,
                dropped: 0,
                guard_stopped: false,
                owed: 0,
                too_slow: false,
                paused: true,
            });
        }
        let cap = u64::from(MAX_TICKS_PER_FRAME);
        let mut due = self.due_at(raf_ns);
        let mut dropped = 0;
        if due > cap {
            dropped = due - cap;
            self.skip_ticks(dropped);
            due = cap;
        }
        let mut ticks_run = 0u32;
        let mut guard_stopped = false;
        if due > 0 {
            let t0 = clock();
            loop {
                self.run_one(sim);
                ticks_run += 1;
                let now = clock();
                if u64::from(ticks_run) == due {
                    break;
                }
                // A NaN reading also stops the frame.
                let elapsed = now - t0;
                if elapsed.is_nan() || elapsed >= FRAME_GUARD_MS {
                    guard_stopped = true;
                    break;
                }
            }
        }
        let owed = due - u64::from(ticks_run);
        self.owed_total = self.owed_total.saturating_add(owed);
        if guard_stopped || dropped > 0 {
            let start = *self.throttle_start_ms.get_or_insert(raf_ms);
            if raf_ms - start >= THROTTLE_LIMIT_MS {
                self.too_slow = true;
            }
        } else {
            self.end_throttle_run();
        }
        Ok(FrameReport {
            ticks_run,
            dropped,
            guard_stopped,
            owed,
            too_slow: self.too_slow,
            paused: false,
        })
    }

    /// The tick API: validates `n` ([`validate_tick_count`]) and runs `n`
    /// ticks back to back with the per-tick input delivery of
    /// [`frame`](Self::frame), without clock, cap or guard. Returns the
    /// number of ticks run. Allocation-free.
    ///
    /// # Errors
    /// [`FrameError::BadTickCount`]: nothing runs and nothing changes.
    pub fn run_ticks(&mut self, sim: &mut dyn SimStep, n: f64) -> Result<u32, FrameError> {
        let n = validate_tick_count(n)?;
        for _ in 0..n {
            self.run_one(sim);
        }
        Ok(n)
    }

    /// Page visibility (`visibilitychange`). `false` pauses simulated time
    /// (state kept; repeated calls change nothing). `true` after hidden
    /// takes a fresh epoch, `ms_to_ns(now_ms) − tick · TICK_NS` (saturating
    /// at 0), so the first tick after resume is due 1 ms after `now_ms` and
    /// the hidden time is neither run nor counted; `true` while visible
    /// changes nothing. Hide and resume end the throttled run. An invalid
    /// `now_ms` is ignored. Queued inputs stay queued and are delivered by
    /// the first tick after resume.
    pub fn set_visible(&mut self, visible: bool, now_ms: f64) {
        let Ok(now_ns) = ms_to_ns(now_ms) else {
            return;
        };
        if visible == self.visible {
            return;
        }
        if visible {
            self.epoch_ns = now_ns.saturating_sub(self.tick.saturating_mul(TICK_NS));
        }
        self.visible = visible;
        self.end_throttle_run();
    }

    /// Ticks due at `raf_ns` before the cap.
    fn due_at(&self, raf_ns: u64) -> u64 {
        (raf_ns.saturating_sub(self.epoch_ns) / TICK_NS).saturating_sub(self.tick)
    }

    /// `SimLoop::skip_ticks`: the epoch absorbs `ticks` dropped ticks.
    fn skip_ticks(&mut self, ticks: u64) {
        self.epoch_ns = self.epoch_ns.saturating_add(ticks.saturating_mul(TICK_NS));
        self.dropped_total = self.dropped_total.saturating_add(ticks);
    }

    fn end_throttle_run(&mut self) {
        self.throttle_start_ms = None;
        self.too_slow = false;
    }

    /// One tick: deliver the due head of the queue (re-stamped onto the
    /// tick clock), then step.
    fn run_one(&mut self, sim: &mut dyn SimStep) {
        self.tick += 1;
        let end = tick_end_ns(self.epoch_ns, self.tick);
        self.delivered.clear();
        while self.delivered.len() < self.delivery_limit {
            match self.queue.peek() {
                Some(ev) if ev.timestamp_ns <= end => {
                    self.queue.pop();
                    self.delivered.push(InputEvent {
                        timestamp_ns: ev.timestamp_ns.saturating_sub(self.epoch_ns),
                        ..ev
                    });
                }
                _ => break,
            }
        }
        self.inputs_delivered += self.delivered.len() as u64;
        sim.step_1ms(self.tick, &self.delivered, &mut self.snapshot);
    }

    /// Last executed tick (0 before any).
    #[must_use]
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// The epoch: tick `k` ends at `epoch_ns + k · TICK_NS` on the browser
    /// clock.
    #[must_use]
    pub fn epoch_ns(&self) -> u64 {
        self.epoch_ns
    }

    /// Ticks dropped by the 50-tick cap so far.
    #[must_use]
    pub fn dropped_total(&self) -> u64 {
        self.dropped_total
    }

    /// Sum over frames of the ticks the guard left owed (informational:
    /// owed ticks stay due and are not lost).
    #[must_use]
    pub fn owed_total(&self) -> u64 {
        self.owed_total
    }

    /// Whether the tab is visible (not paused).
    #[must_use]
    pub fn visible(&self) -> bool {
        self.visible
    }

    /// Whether the rules are reported too slow (latched until a
    /// non-throttled frame or a hide/resume).
    #[must_use]
    pub fn too_slow(&self) -> bool {
        self.too_slow
    }

    /// Input events handed to the simulation so far.
    #[must_use]
    pub fn inputs_delivered(&self) -> u64 {
        self.inputs_delivered
    }

    /// Input events refused because the queue was full.
    #[must_use]
    pub fn inputs_refused(&self) -> u64 {
        self.inputs_refused
    }

    /// Input events waiting in the queue.
    #[must_use]
    pub fn queued_inputs(&self) -> usize {
        self.queue.len
    }

    /// The latest snapshot (what the renderer draws).
    #[must_use]
    pub fn snapshot(&self) -> &FrameStateSnapshot {
        &self.snapshot
    }
}
