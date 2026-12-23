//! Pause (KP-223): the shared pause state, the sim thread's pause gate, the
//! input reconciliation at resume and the main thread's `pin_app: pause:`
//! log lines.
//!
//! * [`PauseState`]: lock-free (atomics only) and shared by the main, sim,
//!   audio and render threads. The main thread is its only writer of the
//!   pause reasons ([`PauseReason`]: Manual, Menu, Focus) and of the resume
//!   countdown; the sim thread reads [`PauseState::is_held`] once per wake,
//!   the audio thread once per block, the render thread once per frame.
//!   Paused means any reason is set; *held* means paused or a resume
//!   countdown is running: the simulation runs no tick while held.
//! * [`PauseGate`]: the sim thread's view of the held flag, turning it into
//!   run / hold / resume decisions. On resume the sim thread rebases its
//!   clock ([`SimClock::rebase`](super::SimClock::rebase)) and the loop's
//!   epoch ([`SimLoop::rebase_epoch_to`](super::SimLoop::rebase_epoch_to)),
//!   so the paused interval is neither simulated, nor caught up, nor counted
//!   as dropped ticks. The tick numbers continue without a gap, so a
//!   recording of a paused session is the same tick record as the same
//!   inputs without the pause.
//! * [`SimInputs`] and [`reconcile`]: what the simulation was last given
//!   against the current input state; at resume the differing presses,
//!   releases and axis values are sent, stamped at the resume time (a
//!   flipper held through the pause stays up, one released during it drops).
//! * [`PauseLog`]: the stderr lines the windowed pause harness
//!   (`scripts/windowed/kp223_pause.sh`) reads.
//!
//! Cabinet outputs: while held the telemetry sender turns every coil and
//! magnet off ([`TelemetryHold`](pin_audio::telemetry::TelemetryHold)); the
//! first tick after the resume sends the full state.
//!
//! Timers: pause is a wall-clock phenomenon outside the simulation. The
//! sim thread's [`SimClock`](super::SimClock) is the only wall-clock user on
//! the sim path and it is rebased on resume; every game timer counts
//! simulation ticks and therefore stops while paused.

use pin_core::input::{CabinetAxis, CabinetInput, InputEvent, InputEventKind};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};

/// Longest resume countdown, whole seconds (`[game] resume_countdown_s`).
pub const MAX_RESUME_COUNTDOWN_S: u8 = 3;

/// How long the sim thread waits between two looks at the held flag while
/// held (0.5 ms): the resume wake-up latency stays under one tick.
pub const PAUSE_POLL_NS: u64 = 500_000;

/// Nanoseconds per second.
const NS_PER_S: u64 = 1_000_000_000;

/// Why the game is paused. Several reasons can hold at once; the game is
/// paused while any is set.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum PauseReason {
    /// The Pause input (keyboard `P` or `Pause`, gamepad Back) toggled it.
    Manual,
    /// The menu is open (`[game] pause_on_menu`).
    Menu,
    /// The playfield window lost focus or was minimised
    /// (`[game] pause_on_focus_loss`).
    Focus,
}

impl PauseReason {
    /// Every reason, in bit order.
    pub const ALL: [PauseReason; 3] = [PauseReason::Manual, PauseReason::Menu, PauseReason::Focus];

    /// The reason's bit in [`PauseState::reasons`].
    #[must_use]
    pub const fn bit(self) -> u8 {
        match self {
            PauseReason::Manual => 1,
            PauseReason::Menu => 2,
            PauseReason::Focus => 4,
        }
    }

    /// Lower-case name used on stderr.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            PauseReason::Manual => "manual",
            PauseReason::Menu => "menu",
            PauseReason::Focus => "focus",
        }
    }
}

/// Bits of every [`PauseReason`].
const REASON_MASK: u8 = 0b0111;
/// A resume countdown is running (the reasons are clear, the sim stays held).
const COUNTDOWN: u8 = 0b1000;

/// The reasons of a reason bit set as `+`-joined names ("manual+menu"),
/// "none" when empty. Static strings, no allocation.
#[must_use]
pub const fn reasons_text(bits: u8) -> &'static str {
    match bits & REASON_MASK {
        0 => "none",
        1 => "manual",
        2 => "menu",
        3 => "manual+menu",
        4 => "focus",
        5 => "manual+focus",
        6 => "menu+focus",
        _ => "manual+menu+focus",
    }
}

/// The pause state shared by the main, sim, audio and render threads
/// (atomics only: no mutex, allocation or I/O on any access).
///
/// The main thread writes the reasons ([`set_reason`](Self::set_reason),
/// [`toggle`](Self::toggle)), the countdown setting
/// ([`set_resume_countdown_s`](Self::set_resume_countdown_s)) and drives the
/// countdown ([`advance_countdown`](Self::advance_countdown)); the sim thread
/// acknowledges ([`set_sim_held`](Self::set_sim_held)); the audio thread
/// records its output peak while paused
/// ([`record_audio_peak`](Self::record_audio_peak)).
#[derive(Debug, Default)]
pub struct PauseState {
    bits: AtomicU8,
    countdown_ns: AtomicU64,
    /// End of the running countdown on the input clock; 0 = not started.
    deadline_ns: AtomicU64,
    remaining_s: AtomicU8,
    sim_held: AtomicBool,
    sim_tick: AtomicU64,
    hold_wakes: AtomicU64,
    audio_peak: AtomicU32,
}

impl PauseState {
    /// Not paused, no countdown (resume countdown 0 s).
    #[must_use]
    pub fn new() -> PauseState {
        PauseState::default()
    }

    /// Sets (`on`) or clears one reason. Setting any reason cancels a running
    /// resume countdown. Clearing the last reason starts the countdown when
    /// one is configured ([`set_resume_countdown_s`](Self::set_resume_countdown_s)
    /// not 0): the game stays held until
    /// [`advance_countdown`](Self::advance_countdown) ends it. Returns
    /// whether the reason changed.
    pub fn set_reason(&self, reason: PauseReason, on: bool) -> bool {
        let bit = reason.bit();
        let before = self.bits.load(Ordering::Acquire);
        if on {
            if before & bit != 0 && before & COUNTDOWN == 0 {
                return false;
            }
            self.deadline_ns.store(0, Ordering::Relaxed);
            self.remaining_s.store(0, Ordering::Relaxed);
            self.bits
                .store((before | bit) & !COUNTDOWN, Ordering::Release);
            return before & bit == 0;
        }
        if before & bit == 0 {
            return false;
        }
        let mut after = before & !bit;
        if after & REASON_MASK == 0 && self.countdown_ns.load(Ordering::Relaxed) > 0 {
            self.deadline_ns.store(0, Ordering::Relaxed);
            self.remaining_s
                .store(self.resume_countdown_s(), Ordering::Relaxed);
            after |= COUNTDOWN;
        }
        self.bits.store(after, Ordering::Release);
        true
    }

    /// Flips one reason (the Pause input toggles [`PauseReason::Manual`]).
    /// Returns whether it is set afterwards.
    pub fn toggle(&self, reason: PauseReason) -> bool {
        let on = !self.has_reason(reason);
        self.set_reason(reason, on);
        on
    }

    /// The set reason bits ([`PauseReason::bit`]).
    #[must_use]
    pub fn reasons(&self) -> u8 {
        self.bits.load(Ordering::Acquire) & REASON_MASK
    }

    /// Whether `reason` is set.
    #[must_use]
    pub fn has_reason(&self, reason: PauseReason) -> bool {
        self.reasons() & reason.bit() != 0
    }

    /// Paused: any reason is set (the PAUSED banner shows).
    #[must_use]
    pub fn is_paused(&self) -> bool {
        self.reasons() != 0
    }

    /// Held: paused or counting down to resume. The simulation runs no tick
    /// and the audio output is silent while held.
    #[must_use]
    pub fn is_held(&self) -> bool {
        self.bits.load(Ordering::Acquire) != 0
    }

    /// Whether a resume countdown is running.
    #[must_use]
    pub fn in_countdown(&self) -> bool {
        self.bits.load(Ordering::Acquire) & COUNTDOWN != 0
    }

    /// Sets the resume countdown (`[game] resume_countdown_s`), whole
    /// seconds, clamped to [`MAX_RESUME_COUNTDOWN_S`]. Applies from the next
    /// resume; 0 resumes at once.
    pub fn set_resume_countdown_s(&self, seconds: u8) {
        let s = seconds.min(MAX_RESUME_COUNTDOWN_S);
        self.countdown_ns
            .store(u64::from(s) * NS_PER_S, Ordering::Relaxed);
    }

    /// The configured resume countdown, whole seconds.
    #[must_use]
    pub fn resume_countdown_s(&self) -> u8 {
        (self.countdown_ns.load(Ordering::Relaxed) / NS_PER_S) as u8
    }

    /// Drives a running countdown on the main thread at `now_ns` (the input
    /// timestamp clock): its first call starts it (the deadline becomes
    /// `now_ns` + the countdown); once `now_ns` reaches the deadline the
    /// countdown ends and the game resumes. Returns `true` only in the call
    /// that ended it. Countdown time is wall time, never simulated time.
    pub fn advance_countdown(&self, now_ns: u64) -> bool {
        if !self.in_countdown() {
            return false;
        }
        let mut deadline = self.deadline_ns.load(Ordering::Relaxed);
        if deadline == 0 {
            // Started now; a countdown of 0 (set meanwhile) ends at once.
            deadline = now_ns.saturating_add(self.countdown_ns.load(Ordering::Relaxed));
            self.deadline_ns.store(deadline.max(1), Ordering::Relaxed);
        }
        if now_ns >= deadline {
            self.deadline_ns.store(0, Ordering::Relaxed);
            self.remaining_s.store(0, Ordering::Relaxed);
            self.bits.fetch_and(!COUNTDOWN, Ordering::Release);
            return true;
        }
        let left = (deadline - now_ns).div_ceil(NS_PER_S);
        self.remaining_s
            .store(left.min(u64::from(u8::MAX)) as u8, Ordering::Relaxed);
        false
    }

    /// Whole seconds left of a running countdown (rounded up, as shown in
    /// the overlay), `None` without one.
    #[must_use]
    pub fn countdown_remaining_s(&self) -> Option<u8> {
        self.in_countdown()
            .then(|| self.remaining_s.load(Ordering::Relaxed))
    }

    /// The sim thread acknowledges that it holds (`true`, no tick runs) or
    /// runs again (`false`, before its first tick after the hold); `tick` is
    /// its last executed tick at that moment ([`SimLoop::tick`](super::SimLoop::tick)).
    pub fn set_sim_held(&self, held: bool, tick: u64) {
        self.sim_tick.store(tick, Ordering::Relaxed);
        self.sim_held.store(held, Ordering::Release);
    }

    /// The sim thread's last executed tick at its latest acknowledgement
    /// ([`set_sim_held`](Self::set_sim_held)).
    #[must_use]
    pub fn sim_tick(&self) -> u64 {
        self.sim_tick.load(Ordering::Acquire)
    }

    /// Whether the sim thread has acknowledged the hold.
    #[must_use]
    pub fn sim_held(&self) -> bool {
        self.sim_held.load(Ordering::Acquire)
    }

    /// The sim thread woke once while held (ran no tick).
    pub fn count_hold_wake(&self) {
        self.hold_wakes.fetch_add(1, Ordering::Relaxed);
    }

    /// Times the sim thread woke while held so far.
    #[must_use]
    pub fn hold_wakes(&self) -> u64 {
        self.hold_wakes.load(Ordering::Relaxed)
    }

    /// The audio thread produced a block whose largest absolute sample is
    /// `peak` while held: kept as the maximum since the last
    /// [`take_audio_peak`](Self::take_audio_peak) (a NaN counts as 1.0).
    pub fn record_audio_peak(&self, peak: f32) {
        let p = if peak.is_nan() { 1.0 } else { peak.abs() };
        // Non-negative floats order like their bit patterns.
        self.audio_peak.fetch_max(p.to_bits(), Ordering::Relaxed);
    }

    /// The largest absolute sample recorded since the last call, and resets
    /// it to 0.
    pub fn take_audio_peak(&self) -> f32 {
        f32::from_bits(self.audio_peak.swap(0, Ordering::Relaxed))
    }
}

/// The largest absolute value of `block` (0.0 for an empty block; a NaN
/// sample counts as 1.0). Allocation-free.
#[must_use]
pub fn block_peak(block: &[f32]) -> f32 {
    block.iter().fold(0.0f32, |m, s| {
        let a = if s.is_nan() { 1.0 } else { s.abs() };
        m.max(a)
    })
}

/// What the sim thread does at one wake ([`PauseGate::observe`]).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GateStep {
    /// Not held: advance the clock and run the due ticks.
    Run,
    /// Held: run no tick, do not advance the clock, wait at most
    /// [`PAUSE_POLL_NS`].
    Hold,
    /// The hold just ended: rebase the clock and the loop's epoch to now,
    /// then run as usual.
    Resume,
}

/// The sim thread's pause gate: remembers whether it was holding.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PauseGate {
    holding: bool,
}

impl PauseGate {
    /// Not holding.
    #[must_use]
    pub const fn new() -> PauseGate {
        PauseGate { holding: false }
    }

    /// The step for a wake that read the held flag as `held`.
    pub fn observe(&mut self, held: bool) -> GateStep {
        match (held, self.holding) {
            (true, _) => {
                self.holding = true;
                GateStep::Hold
            }
            (false, true) => {
                self.holding = false;
                GateStep::Resume
            }
            (false, false) => GateStep::Run,
        }
    }

    /// Whether the gate is holding.
    #[must_use]
    pub const fn is_holding(&self) -> bool {
        self.holding
    }
}

/// Number of cabinet axes.
pub const AXIS_COUNT: usize = CabinetAxis::ALL.len();

/// The position of `axis` in [`CabinetAxis::ALL`].
#[must_use]
pub fn axis_index(axis: CabinetAxis) -> usize {
    CabinetAxis::ALL
        .iter()
        .position(|a| *a == axis)
        .unwrap_or(0)
}

/// A cabinet input state: which buttons are pressed and each axis value.
/// What the simulation was last given, or what the inputs are now.
#[derive(Copy, Clone, Debug, Default, PartialEq)]
pub struct SimInputs {
    /// Pressed buttons, bit [`CabinetInput::index`].
    pub buttons: u8,
    /// Axis values, in [`CabinetAxis::ALL`] order.
    pub axes: [f32; AXIS_COUNT],
}

impl SimInputs {
    /// Nothing pressed, every axis at 0.0.
    pub const NEUTRAL: SimInputs = SimInputs {
        buttons: 0,
        axes: [0.0; AXIS_COUNT],
    };

    /// Applies one event (a button edge or an axis value).
    pub fn apply(&mut self, ev: &InputEvent) {
        match ev.kind {
            InputEventKind::Button { input, pressed } => {
                let bit = 1u8 << input.index();
                if pressed {
                    self.buttons |= bit;
                } else {
                    self.buttons &= !bit;
                }
            }
            InputEventKind::Axis { axis, value } => self.axes[axis_index(axis)] = value,
        }
    }

    /// Whether `input` is pressed.
    #[must_use]
    pub fn is_pressed(&self, input: CabinetInput) -> bool {
        self.buttons & (1 << input.index()) != 0
    }
}

/// Input reconciliation at resume: for every button whose state differs
/// between `given` (what the simulation was last given) and `current` (the
/// input state now), a press or release to `current`'s state, in
/// [`CabinetInput::ALL`] order; then for every axis whose value differs, its
/// `current` value, in [`CabinetAxis::ALL`] order. Every event is stamped
/// `ts_ns` (the resume time). Nothing for unchanged inputs: a flipper held
/// through the pause stays up without a new press, one released during the
/// pause gets its release, one pressed during it its press. Pure.
pub fn reconcile(
    given: &SimInputs,
    current: &SimInputs,
    ts_ns: u64,
    out: &mut impl FnMut(InputEvent),
) {
    for input in CabinetInput::ALL {
        let now = current.is_pressed(input);
        if given.is_pressed(input) != now {
            out(InputEvent::button(ts_ns, input, now));
        }
    }
    for (k, axis) in CabinetAxis::ALL.into_iter().enumerate() {
        let (was, now) = (given.axes[k], current.axes[k]);
        // `!=` keeps 0.0 == -0.0; a NaN is resent (it never equals).
        if was != now {
            out(InputEvent::axis(ts_ns, axis, now));
        }
    }
}

/// One observation of the main thread's [`PauseLog`].
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PauseObservation {
    /// The input clock now, ns.
    pub now_ns: u64,
    /// [`PauseState::is_held`].
    pub held: bool,
    /// [`PauseState::sim_held`]: the sim thread acknowledged the hold.
    pub sim_held: bool,
    /// [`PauseState::reasons`].
    pub reasons: u8,
    /// [`PauseState::sim_tick`]: the sim thread's tick at its latest hold or
    /// resume acknowledgement.
    pub sim_tick: u64,
}

impl PauseObservation {
    /// The observation of `pause` at `now_ns`.
    #[must_use]
    pub fn of(pause: &PauseState, now_ns: u64) -> PauseObservation {
        PauseObservation {
            now_ns,
            held: pause.is_held(),
            sim_held: pause.sim_held(),
            reasons: pause.reasons(),
            sim_tick: pause.sim_tick(),
        }
    }
}

/// The main thread's pause log: turns per-iteration observations into the
/// two `pin_app: pause:` stderr lines the windowed harness reads.
///
/// * `pin_app: pause: paused tick=<N> reasons=<list>`: once per pause,
///   when the sim thread has acknowledged the hold (`N` is its last
///   executed tick then), or at the resume when it never did.
/// * `pin_app: pause: resumed tick=<M> paused_ms=<T>
///   ticks_during_pause=<M-N> audio_peak_during_pause=<P>`: once the hold
///   has ended (after any countdown) and the sim thread has acknowledged
///   the resume; `M` is its last executed tick at the resume, before it
///   ran any tick again (so `M == N` when no tick ran while paused), `T`
///   the wall time from the first held observation, `P` the largest
///   absolute sample the audio thread produced while held.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PauseLog {
    /// `(start ns, tick at the paused line)` of the current pause.
    current: Option<(u64, Option<u64>)>,
    /// Reasons seen during the current pause before its paused line.
    reasons: u8,
    pauses: u64,
}

impl PauseLog {
    /// Nothing observed yet.
    #[must_use]
    pub fn new() -> PauseLog {
        PauseLog::default()
    }

    /// Pauses ended so far.
    #[must_use]
    pub fn pauses(&self) -> u64 {
        self.pauses
    }

    /// One observation; `peak` is called once at a resume (the audio peak
    /// since the pause began, [`PauseState::take_audio_peak`]). Returns the
    /// lines to print, in order (at most two).
    pub fn observe(&mut self, o: PauseObservation, peak: impl FnOnce() -> f32) -> Vec<String> {
        let mut lines = Vec::new();
        if o.held {
            let (_, tick) = self.current.get_or_insert((o.now_ns, None));
            if tick.is_none() && o.sim_held {
                *tick = Some(o.sim_tick);
                self.reasons = o.reasons;
                lines.push(format!(
                    "pin_app: pause: paused tick={} reasons={}",
                    o.sim_tick,
                    reasons_text(o.reasons)
                ));
            }
            if tick.is_none() {
                self.reasons |= o.reasons;
            }
            return lines;
        }
        let Some((start, tick)) = self.current else {
            return lines;
        };
        if tick.is_some() && o.sim_held {
            // The sim thread has not acknowledged the resume yet.
            return lines;
        }
        self.current = None;
        let n = match tick {
            Some(n) => n,
            None => {
                lines.push(format!(
                    "pin_app: pause: paused tick={} reasons={}",
                    o.sim_tick,
                    reasons_text(self.reasons)
                ));
                o.sim_tick
            }
        };
        self.reasons = 0;
        self.pauses += 1;
        let paused_ms = o.now_ns.saturating_sub(start) / 1_000_000;
        lines.push(format!(
            "pin_app: pause: resumed tick={} paused_ms={paused_ms} ticks_during_pause={} \
             audio_peak_during_pause={:?}",
            o.sim_tick,
            o.sim_tick.saturating_sub(n),
            peak()
        ));
        lines
    }

    /// Whether a pause is in progress (between its first held observation
    /// and its resume).
    #[must_use]
    pub fn in_pause(&self) -> bool {
        self.current.is_some()
    }

    /// Forgets the tick of the pause in progress (the engine was replaced
    /// by a table swap: its tick count restarted).
    pub fn reset_ticks(&mut self) {
        if let Some((_, tick)) = self.current.as_mut() {
            *tick = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Requirement 1: reason bits union and clear; paused while any is set.
    #[test]
    fn reasons_union_and_clear() {
        let p = PauseState::new();
        assert!(!p.is_paused() && !p.is_held());
        assert!(p.set_reason(PauseReason::Menu, true));
        assert!(!p.set_reason(PauseReason::Menu, true));
        assert!(p.set_reason(PauseReason::Focus, true));
        assert_eq!(p.reasons(), 6);
        assert_eq!(reasons_text(p.reasons()), "menu+focus");
        assert!(p.set_reason(PauseReason::Menu, false));
        assert!(p.is_paused() && p.has_reason(PauseReason::Focus));
        assert!(!p.set_reason(PauseReason::Menu, false));
        assert!(p.set_reason(PauseReason::Focus, false));
        assert!(!p.is_paused() && !p.is_held());
    }

    /// Requirement 1 (a): the Pause input toggles the manual reason.
    #[test]
    fn toggle_flips_manual() {
        let p = PauseState::new();
        assert!(p.toggle(PauseReason::Manual));
        assert!(p.is_held() && p.has_reason(PauseReason::Manual));
        assert!(!p.toggle(PauseReason::Manual));
        assert!(!p.is_held());
    }

    /// Requirement 6: clearing the last reason with a countdown keeps the
    /// game held until the countdown ends; whole seconds are shown rounded
    /// up; a re-pause cancels it.
    #[test]
    fn countdown_holds_then_resumes_and_repause_cancels() {
        let p = PauseState::new();
        p.set_resume_countdown_s(9);
        assert_eq!(p.resume_countdown_s(), MAX_RESUME_COUNTDOWN_S);
        p.set_resume_countdown_s(2);
        p.set_reason(PauseReason::Manual, true);
        assert!(!p.advance_countdown(10));
        assert_eq!(p.countdown_remaining_s(), None);
        p.set_reason(PauseReason::Manual, false);
        assert!(!p.is_paused() && p.is_held() && p.in_countdown());
        assert_eq!(p.countdown_remaining_s(), Some(2));
        // Started at 1 s.
        assert!(!p.advance_countdown(NS_PER_S));
        assert!(!p.advance_countdown(NS_PER_S + NS_PER_S / 2));
        assert_eq!(p.countdown_remaining_s(), Some(2));
        assert!(!p.advance_countdown(2 * NS_PER_S + 1));
        assert_eq!(p.countdown_remaining_s(), Some(1));
        assert!(p.advance_countdown(3 * NS_PER_S));
        assert!(!p.is_held() && p.countdown_remaining_s().is_none());
        // Re-pause during a countdown cancels it.
        p.set_reason(PauseReason::Menu, true);
        p.set_reason(PauseReason::Menu, false);
        assert!(p.in_countdown());
        p.advance_countdown(5 * NS_PER_S);
        assert!(p.set_reason(PauseReason::Manual, true));
        assert!(!p.in_countdown() && p.is_paused());
        // Re-pausing with the same reason after a countdown started counts
        // as a change.
        p.set_reason(PauseReason::Manual, false);
        assert!(p.in_countdown());
        assert!(p.set_reason(PauseReason::Manual, true));
        p.set_reason(PauseReason::Manual, false);
        // A countdown of 0 set meanwhile ends it at the next advance.
        p.set_resume_countdown_s(0);
        assert!(p.advance_countdown(0));
        assert!(!p.is_held());
        // Countdown 0: resume at once.
        p.set_reason(PauseReason::Focus, true);
        p.set_reason(PauseReason::Focus, false);
        assert!(!p.is_held());
    }

    #[test]
    fn sim_ack_hold_wakes_and_audio_peak() {
        let p = PauseState::new();
        p.set_sim_held(true, 42);
        assert!(p.sim_held());
        assert_eq!(p.sim_tick(), 42);
        let o = PauseObservation::of(&p, 9);
        assert!(o.sim_held && !o.held && o.sim_tick == 42 && o.now_ns == 9);
        p.count_hold_wake();
        p.count_hold_wake();
        assert_eq!(p.hold_wakes(), 2);
        p.record_audio_peak(-0.25);
        p.record_audio_peak(0.125);
        assert_eq!(p.take_audio_peak(), 0.25);
        assert_eq!(p.take_audio_peak(), 0.0);
        p.record_audio_peak(f32::NAN);
        assert_eq!(p.take_audio_peak(), 1.0);
        assert_eq!(block_peak(&[0.0, -0.5, 0.25, f32::NAN]), 1.0);
        assert_eq!(block_peak(&[0.0, -0.5, 0.25]), 0.5);
        assert_eq!(block_peak(&[]), 0.0);
    }

    #[test]
    fn reason_names_cover_every_combination() {
        let all: Vec<&str> = (0u8..8).map(reasons_text).collect();
        assert_eq!(
            all,
            [
                "none",
                "manual",
                "menu",
                "manual+menu",
                "focus",
                "manual+focus",
                "menu+focus",
                "manual+menu+focus"
            ]
        );
        for r in PauseReason::ALL {
            assert_eq!(reasons_text(r.bit()), r.name());
        }
    }

    /// Requirement 2: run, hold, resume once, run.
    #[test]
    fn gate_resumes_once() {
        let mut g = PauseGate::new();
        assert_eq!(g.observe(false), GateStep::Run);
        assert_eq!(g.observe(true), GateStep::Hold);
        assert!(g.is_holding());
        assert_eq!(g.observe(true), GateStep::Hold);
        assert_eq!(g.observe(false), GateStep::Resume);
        assert_eq!(g.observe(false), GateStep::Run);
    }

    fn events(given: &SimInputs, current: &SimInputs) -> Vec<InputEvent> {
        let mut v = Vec::new();
        reconcile(given, current, 77, &mut |e| v.push(e));
        v
    }

    /// Requirement 5: held through the pause -> nothing; released during
    /// it -> a release at the resume time; pressed during it -> a press;
    /// axes resume at their current value.
    #[test]
    fn reconcile_sends_only_the_differences() {
        let mut given = SimInputs::NEUTRAL;
        given.apply(&InputEvent::button(1, CabinetInput::LeftFlipper, true));
        given.apply(&InputEvent::button(1, CabinetInput::RightFlipper, true));
        let mut current = given;
        assert!(events(&given, &current).is_empty());
        current.apply(&InputEvent::button(5, CabinetInput::RightFlipper, false));
        current.apply(&InputEvent::button(5, CabinetInput::Launch, true));
        current.apply(&InputEvent::axis(5, CabinetAxis::Plunger, 0.5));
        let got = events(&given, &current);
        assert_eq!(
            got,
            [
                InputEvent::button(77, CabinetInput::RightFlipper, false),
                InputEvent::button(77, CabinetInput::Launch, true),
                InputEvent::axis(77, CabinetAxis::Plunger, 0.5),
            ]
        );
        assert!(current.is_pressed(CabinetInput::LeftFlipper));
        // -0.0 equals 0.0: no event.
        current.axes[axis_index(CabinetAxis::NudgeX)] = -0.0;
        assert_eq!(events(&given, &current).len(), 3);
        assert_eq!(axis_index(CabinetAxis::RightFlipper), 4);
    }

    /// Requirement 10: the paused line waits for the sim's acknowledgement;
    /// the resumed line reports the ticks, the paused time and the peak.
    #[test]
    fn log_lines() {
        let mut log = PauseLog::new();
        let obs = |now_ns, held, sim_held, sim_tick| PauseObservation {
            now_ns,
            held,
            sim_held,
            reasons: 2,
            sim_tick,
        };
        assert!(log.observe(obs(0, false, false, 10), || 0.0).is_empty());
        assert!(
            log.observe(obs(1_000_000, true, false, 10), || 0.0)
                .is_empty()
        );
        assert!(log.in_pause());
        assert_eq!(
            log.observe(obs(2_000_000, true, true, 11), || 0.0),
            ["pin_app: pause: paused tick=11 reasons=menu"]
        );
        assert!(
            log.observe(obs(3_000_000, true, true, 11), || 0.0)
                .is_empty()
        );
        // Released, but the sim has not acknowledged the resume yet.
        assert!(
            log.observe(obs(2_500_000_000, false, true, 11), || 0.0)
                .is_empty()
        );
        assert_eq!(
            log.observe(obs(2_501_000_000, false, false, 11), || 0.0),
            [
                "pin_app: pause: resumed tick=11 paused_ms=2500 ticks_during_pause=0 \
              audio_peak_during_pause=0.0"
            ]
        );
        assert_eq!(log.pauses(), 1);
        // A pause the sim never acknowledged prints both lines at resume.
        log.observe(obs(3_000_000_000, true, false, 20), || 0.0);
        log.reset_ticks();
        let lines = log.observe(obs(3_000_500_000, false, false, 20), || 0.5);
        assert_eq!(lines.len(), 2);
        assert!(lines[1].ends_with("ticks_during_pause=0 audio_peak_during_pause=0.5"));
    }
}
