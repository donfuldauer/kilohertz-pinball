//! Analog plunger filter.
//!
//! # Model
//!
//! * **Position** is measured from the tracked rest: `(raw − rest − dz) /
//!   (1 − rest − dz)` clamped to `0..=1`, 0 within the deadzone or below rest.
//! * **Pull.** A pull starts when `raw − rest > deadzone`. It can end in a
//!   release only if it *qualifies*: the filter was *armed*, the pull reached
//!   `max(PULL_QUALIFY_DEADZONES · deadzone, MIN_PULL_DEPTH)`, and it spent
//!   at least [`MIN_PULL_TICKS`] updates at that depth. The release is
//!   reported on the tick the plunger is back within the deadzone (overshoot
//!   past rest counts), with the peak forward speed of the return stroke
//!   within the last `release_window_ms`, if that peak is at least
//!   `release_min_speed`. After a release no pull starts for
//!   [`RELEASE_HOLDOFF_MS`].
//! * **Release speed.** With noise-free readings it is exactly the largest
//!   1 ms forward difference in the window up to the release tick (what
//!   happens inside the deadzone after that tick is not seen). The baseline
//!   of the differences grows only as far as the measured sensor noise
//!   requires, and a stroke that is straight within that noise reports its
//!   least-squares slope; see [`MAX_SPEED_BASELINE`].
//! * **Arming.** The filter arms once the plunger has been at rest (within
//!   ±deadzone) for [`ARM_REST_MS`] continuously, and stays armed through
//!   pulls that end without a release, so deadzone-edge chatter and hesitant
//!   starts do not cost a launch. It disarms only on the events arming exists
//!   for: a release (spring bounce), a reading more than a deadzone below
//!   rest (pushed in, or overshoot — the spring-back must settle), and a rest
//!   re-acquisition. It starts disarmed.
//! * **Rest** (only while `rest_tracking_per_s > 0`; with 0 the rest is fixed
//!   at 0):
//!   - tracking: while not pulled and within ±deadzone, rest follows the
//!     reading at `rest_tracking_per_s`; when a pull qualifies, the tracking
//!     of the [`REST_LOOKBACK_TICKS`] updates before it started is undone;
//!   - re-acquisition: a reading that stays within a band one deadzone wide
//!     for [`STABLE_MS`] becomes the rest when it lies more than a deadzone
//!     *above* rest and is either a small offset (less than the qualifying
//!     depth), or a *known-good* rest, or at most [`MAX_REST_OFFSET`] during
//!     the power-on window ([`ACQUIRE_WINDOW_MS`] after the first update,
//!     before the first release); or when it lies more than a deadzone
//!     *below* rest and is known-good. Known-good rests: nominal 0, the
//!     first rest acquired in the power-on window (kept for good: the rest
//!     of an offset device), the last rest a release returned to or that was
//!     acquired upward, and the rest the last downward re-acquisition moved
//!     away from (tolerance `max(2·deadzone, 0.01)`). Any other level below rest is the knob held
//!     pushed in: it reads 0 and becomes the rest only after
//!     [`PUSH_IN_REACQUIRE_MS`]; the previous rest is remembered and restored
//!     after [`STABLE_MS`] back there. Levels beyond
//!     `±MAX_REST_OFFSET` never become the rest. Within the power-on window a
//!     level below rest is acquired after [`STABLE_MS`] too (a device resting
//!     below nominal). Re-acquisition cancels a pull in progress without a
//!     release. A release while a pushed-in rest is in force does not make
//!     that rest known-good. Re-acquisition needs the reading's noise to stay
//!     below one deadzone peak-to-peak; noisier sensors keep tracking only;
//!   - rest always stays within `±MAX_REST_OFFSET`.
//!
//! A rest that is too *high* never blocks a launch (the return still comes
//! back within the deadzone); a rest that is too low would, which is why
//! lowering it needs a long push-in and raising it back to a known-good rest
//! needs only [`STABLE_MS`].

use pin_core::fmath::{max_f32, min_f32};
/// Longest supported release window; larger configured windows are clamped.
pub const MAX_RELEASE_WINDOW_MS: u32 = 1024;

/// Readings kept for the release window: the window is inclusive at both
/// ends, so `MAX_RELEASE_WINDOW_MS` of 1 ms differences span one more reading.
const RING: usize = MAX_RELEASE_WINDOW_MS as usize + 1;

/// When a pull qualifies, rest tracking of the last this-many updates before
/// it started is undone.
pub const REST_LOOKBACK_TICKS: usize = 128;

/// Qualifying depth factor; see the module docs.
pub const PULL_QUALIFY_DEADZONES: f32 = 2.5;

/// Minimum qualifying depth (full-scale); see the module docs.
pub const MIN_PULL_DEPTH: f32 = 0.05;

/// A qualified pull must have spent this many updates at qualifying depth
/// before its return is a release: one- and two-sample spikes are noise (also
/// on top of a shallow pull), a 2 ms / 2 ms tap is the fastest real pull.
pub const MIN_PULL_TICKS: u32 = 3;

/// The filter arms after this long (ms) continuously at rest; see the module
/// docs.
pub const ARM_REST_MS: u64 = 50;

/// After a release no new pull starts for this long (ms): the spring bounce.
pub const RELEASE_HOLDOFF_MS: u64 = 200;

/// The rest position stays within `±MAX_REST_OFFSET` of nominal 0.
pub const MAX_REST_OFFSET: f32 = 0.25;

/// A stable level this far beyond `±MAX_REST_OFFSET` still counts as at the
/// limit.
const REST_LIMIT_SLACK: f32 = 1.0e-3;

/// A reading held within ±deadzone of one level this long (ms) is stable.
pub const STABLE_MS: u64 = 1000;

/// A stable reading below rest that is not a known-good rest (the knob held
/// pushed in) becomes the rest only after this long (ms).
pub const PUSH_IN_REACQUIRE_MS: u64 = 5000;

/// Power-on acquisition window (ms after the first update, before the first
/// release).
pub const ACQUIRE_WINDOW_MS: u64 = 3000;

/// Longest baseline (updates) of the finite differences whose peak is the
/// release speed. The baseline is 1 update — the exact largest 1 ms
/// difference within the window — unless the sensor noise would then be a
/// visible part of the result: it grows, up to a quarter of the return
/// stroke and this many updates, until the noise of one difference is at
/// most `NOISE_SHARE` of the peak (random noise, measured at rest) and
/// `QUANTUM_SHARE` of it (quantisation step, detected in the stroke). When
/// the return stroke (the last 90 % of travel from the furthest position in
/// the window) is straight within that noise, its least-squares slope is
/// reported instead: the same speed with far less noise. Measured bias of a
/// longer baseline on curved strokes: see `tests/calibration_shapes.rs`.
pub const MAX_SPEED_BASELINE: usize = 8;

/// Random noise counts as this many standard deviations of a difference of
/// two readings (4·√2).
const NOISE_SIGMAS: f32 = 4.0 * core::f32::consts::SQRT_2;

/// Largest accepted share of random noise in the peak; see
/// [`MAX_SPEED_BASELINE`].
pub const NOISE_SHARE: f32 = 0.03;

/// Largest accepted share of one quantisation step per baseline in the peak;
/// see [`MAX_SPEED_BASELINE`].
pub const QUANTUM_SHARE: f32 = 0.1;

/// Readings count as quantised when every 1-update change in the window is a
/// whole multiple of their common step, within this tolerance (in steps) ...
const QUANTUM_TOLERANCE: f32 = 0.02;

/// ... that common step is at least this large (full-scale) ...
const MIN_QUANTUM: f32 = 1.0e-5;

/// ... and the window holds at least this many changes (fewer prove nothing).
const MIN_QUANTUM_CHANGES: usize = 8;

/// The noise estimate skips this many updates after the plunger comes to
/// rest (spring bounce) ...
const NOISE_SETTLE_TICKS: u32 = 20;

/// ... and averages over this many updates at rest.
const NOISE_AVERAGE_TICKS: u32 = 256;

/// Time constant (s) of the level average used by re-acquisition.
const LEVEL_TAU_S: f32 = 0.05;

/// Raw readings are clamped to `±RAW_LIMIT` full-scale.
pub const RAW_LIMIT: f32 = 16.0;

/// Plunger calibration settings. Positions are in full-scale units (the
/// normalised `CabinetAxis::Plunger` value, 0 = nominal rest, 1 = full pull).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PlungerConfig {
    /// Displacement from the tracked rest position treated as "at rest".
    pub deadzone: f32,
    /// Rest tracking rate (1/s). 0 disables all rest adaptation.
    pub rest_tracking_per_s: f32,
    /// Minimum peak forward speed (full-scale/s) of the return stroke that
    /// counts as a release; slower returns report nothing.
    pub release_min_speed: f32,
    /// How far back (ms) from the tick the plunger re-enters the deadzone the
    /// peak forward speed is taken. Clamped to [`MAX_RELEASE_WINDOW_MS`].
    pub release_window_ms: u32,
}

impl Default for PlungerConfig {
    fn default() -> Self {
        Self {
            deadzone: 0.02,
            rest_tracking_per_s: 1.0,
            release_min_speed: 3.0,
            release_window_ms: 100,
        }
    }
}

/// One filtered plunger sample.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct PlungerOutput {
    /// Pull, 0 at rest .. 1 full pull, with the deadzone removed.
    pub position: f32,
    /// On the single tick a qualified pull ends with a fast return: the peak
    /// forward speed of the return stroke (full-scale/s).
    pub release: Option<f32>,
}

/// Analog plunger conditioning (see the module docs). Call
/// [`PlungerFilter::update`] once per 1 ms sim tick.
#[derive(Clone, Debug)]
pub struct PlungerFilter {
    cfg: PlungerConfig,
    rest: f32,
    last_raw: f32,
    last_tick: Option<u64>,
    first_tick: Option<u64>,
    released_once: bool,
    // Pull state.
    pulled: bool,
    armed: bool,
    qualified: bool,
    pull_ticks: u32,
    undo_rest: f32,
    holdoff_until: u64,
    /// Tick since which the plunger has been continuously at rest.
    rest_since: Option<u64>,
    // Known-good rests.
    anchor: f32,
    before_push_in: Option<f32>,
    /// The first rest acquired in the power-on window: known-good for good.
    home: Option<f32>,
    // Stable-signal detector.
    band_ready: bool,
    band_min: f32,
    band_max: f32,
    band_start: u64,
    /// Short exponential average of the reading (the stable level).
    level: f32,
    // Readings of the current pull: `(tick, raw)` ring.
    pos: [(u64, f32); RING],
    head: usize,
    len: usize,
    // Rest before each of the last updates.
    rest_hist: [f32; REST_LOOKBACK_TICKS],
    rest_head: usize,
    rest_len: usize,
    // Sensor-noise estimate (see `feed_noise`).
    /// The two readings before the current one, newest first.
    prev: [f32; 2],
    /// Consecutive updates at rest.
    rest_run: u32,
    noise_var: f32,
    noise_n: u32,
}

impl PlungerFilter {
    /// A filter with the rest position at 0.
    pub fn new(cfg: PlungerConfig) -> Self {
        Self {
            cfg,
            rest: 0.0,
            last_raw: 0.0,
            last_tick: None,
            first_tick: None,
            released_once: false,
            pulled: false,
            armed: false,
            qualified: false,
            pull_ticks: 0,
            undo_rest: 0.0,
            holdoff_until: 0,
            rest_since: None,
            anchor: 0.0,
            before_push_in: None,
            home: None,
            band_ready: false,
            band_min: 0.0,
            band_max: 0.0,
            band_start: 0,
            level: 0.0,
            pos: [(0, 0.0); RING],
            head: 0,
            len: 0,
            rest_hist: [0.0; REST_LOOKBACK_TICKS],
            rest_head: 0,
            rest_len: 0,
            prev: [0.0; 2],
            rest_run: 0,
            noise_var: 0.0,
            noise_n: 0,
        }
    }

    /// The configuration.
    pub fn config(&self) -> &PlungerConfig {
        &self.cfg
    }

    /// Changes the configuration from the next [`update`](Self::update) on;
    /// the learned rest position is kept.
    pub fn set_config(&mut self, cfg: PlungerConfig) {
        self.cfg = cfg;
    }

    /// The rest position (raw units); see the module docs for how it moves.
    pub fn rest(&self) -> f32 {
        self.rest
    }

    /// `true` while a pull is in progress.
    pub fn is_pulled(&self) -> bool {
        self.pulled
    }

    /// Feeds one raw reading (normalised plunger axis) at sim tick `tick_ms`.
    /// A non-finite reading repeats the previous one.
    pub fn update(&mut self, raw: f32, tick_ms: u64) -> PlungerOutput {
        let raw = if raw.is_finite() {
            raw.clamp(-RAW_LIMIT, RAW_LIMIT)
        } else {
            self.last_raw
        };
        let deadzone = max_f32(finite_or(self.cfg.deadzone, 0.0), 0.0);
        let rate = max_f32(finite_or(self.cfg.rest_tracking_per_s, 0.0), 0.0);
        let qualify_depth = max_f32(PULL_QUALIFY_DEADZONES * deadzone, MIN_PULL_DEPTH);
        // At least the last step (1 ms) is always part of the stroke.
        let window = u64::from(self.cfg.release_window_ms.clamp(1, MAX_RELEASE_WINDOW_MS));
        let dt_ms = match self.last_tick {
            Some(t) if tick_ms > t => tick_ms - t,
            _ => 1,
        };
        let dt_s = dt_ms as f32 / 1000.0;
        self.last_raw = raw;
        self.last_tick = Some(tick_ms);
        let first_tick = *self.first_tick.get_or_insert(tick_ms);

        self.rest_hist[self.rest_head] = self.rest;
        self.rest_head = (self.rest_head + 1) % REST_LOOKBACK_TICKS;
        self.rest_len = (self.rest_len + 1).min(REST_LOOKBACK_TICKS);

        if rate > 0.0 {
            let (level, held_ms) = self.stable_level(raw, tick_ms, dt_s, deadzone);
            let power_on =
                !self.released_once && tick_ms.saturating_sub(first_tick) <= ACQUIRE_WINDOW_MS;
            self.reacquire(level, held_ms, tick_ms, deadzone, qualify_depth, power_on);
        }

        let mut rel = raw - self.rest;
        let mut release = None;
        if !self.pulled && rel > deadzone && tick_ms >= self.holdoff_until {
            self.pulled = true;
            self.qualified = false;
            self.pull_ticks = 0;
            self.len = 0;
            if self
                .rest_since
                .is_some_and(|since| tick_ms.saturating_sub(since) >= ARM_REST_MS)
            {
                self.armed = true;
            }
            self.rest_since = None;
            let oldest =
                (self.rest_head + REST_LOOKBACK_TICKS - self.rest_len) % REST_LOOKBACK_TICKS;
            self.undo_rest = self.rest_hist[oldest];
        }
        if self.pulled {
            self.push_pos(tick_ms, raw);
            if !self.qualified && self.armed && rel >= qualify_depth {
                // A real pull: undo the tracking that followed its start.
                self.qualified = true;
                self.rest = self.undo_rest;
                self.rest_len = 0;
                rel = raw - self.rest;
            }
            if rel <= deadzone {
                self.pulled = false;
                let peak = self.stroke_peak(tick_ms.saturating_sub(window));
                self.len = 0;
                if self.qualified
                    && self.pull_ticks >= MIN_PULL_TICKS
                    && peak >= self.cfg.release_min_speed
                {
                    release = Some(peak);
                    self.released_once = true;
                    self.armed = false;
                    if self.before_push_in.is_none() {
                        // Launched from a rest that is not a held push-in.
                        self.anchor = self.rest;
                    }
                    self.holdoff_until = tick_ms.saturating_add(RELEASE_HOLDOFF_MS);
                }
                self.qualified = false;
            } else if rel >= qualify_depth {
                self.pull_ticks = self.pull_ticks.saturating_add(1);
            }
        }
        if !self.pulled {
            if rel.abs() <= deadzone {
                let since = *self.rest_since.get_or_insert(tick_ms);
                if tick_ms.saturating_sub(since) >= ARM_REST_MS {
                    self.armed = true;
                }
                self.feed_noise(raw);
                let k = (rate * dt_s).clamp(0.0, 1.0);
                self.rest =
                    (self.rest + (raw - self.rest) * k).clamp(-MAX_REST_OFFSET, MAX_REST_OFFSET);
            } else {
                self.rest_since = None;
                self.rest_run = 0;
                if rel < -deadzone {
                    // Pushed in (or overshooting past rest): the spring-back
                    // that follows must settle before a pull can launch.
                    self.armed = false;
                }
            }
        }

        if self.pulled {
            self.rest_run = 0;
        }
        self.prev = [raw, self.prev[0]];

        let position = if rel > deadzone {
            let span = max_f32(1.0 - self.rest - deadzone, 1.0e-3);
            ((rel - deadzone) / span).clamp(0.0, 1.0)
        } else {
            0.0
        };
        PlungerOutput { position, release }
    }

    /// Moves the rest to a stable `level` when the rules in the module docs
    /// allow it.
    fn reacquire(
        &mut self,
        level: f32,
        held_ms: u64,
        tick: u64,
        deadzone: f32,
        qualify_depth: f32,
        power_on: bool,
    ) {
        // The level average only approaches a level held at the limit.
        if held_ms < STABLE_MS || level.abs() > MAX_REST_OFFSET + REST_LIMIT_SLACK {
            return;
        }
        let level = level.clamp(-MAX_REST_OFFSET, MAX_REST_OFFSET);
        let above = level > self.rest + deadzone;
        let below = level < self.rest - deadzone;
        if !above && !below {
            return;
        }
        let tol = max_f32(2.0 * deadzone, 0.01);
        let known_good = |x: f32| {
            x.abs() <= tol
                || (x - self.anchor).abs() <= tol
                || self.before_push_in.is_some_and(|r| (x - r).abs() <= tol)
                || self.home.is_some_and(|r| (x - r).abs() <= tol)
        };
        let level_good = known_good(level);
        let down = below && (level_good || held_ms >= PUSH_IN_REACQUIRE_MS);
        let up = above && (level_good || level - self.rest < qualify_depth || power_on);
        if below && power_on && !level_good {
            // Power-on acquisition below nominal (a device resting low).
            self.anchor = level;
            self.before_push_in = None;
        } else if down {
            // Remember the rest it moved down from, so it can be restored.
            self.before_push_in = Some(self.rest);
        } else if up {
            self.anchor = level;
            self.before_push_in = None;
        } else {
            return;
        }
        if power_on && self.home.is_none() {
            self.home = Some(level);
        }
        self.rest = level;
        self.rest_len = 0;
        self.pulled = false;
        self.qualified = false;
        self.len = 0;
        self.armed = false;
        self.rest_since = Some(tick);
    }

    /// Feeds the stable-signal detector: the current level (a 50 ms
    /// exponential average) and how long (ms) every reading has stayed within
    /// a band one deadzone wide.
    fn stable_level(&mut self, raw: f32, tick: u64, dt_s: f32, deadzone: f32) -> (f32, u64) {
        if !self.band_ready {
            self.band_ready = true;
            self.level = raw;
            self.band_min = raw;
            self.band_max = raw;
            self.band_start = tick;
        }
        self.level += (raw - self.level) * min_f32(dt_s / LEVEL_TAU_S, 1.0);
        let lo = min_f32(self.band_min, raw);
        let hi = max_f32(self.band_max, raw);
        if hi - lo > deadzone {
            self.band_min = raw;
            self.band_max = raw;
            self.band_start = tick;
        } else {
            self.band_min = lo;
            self.band_max = hi;
        }
        (self.level, tick.saturating_sub(self.band_start))
    }

    fn push_pos(&mut self, tick: u64, raw: f32) {
        self.pos[self.head] = (tick, raw);
        self.head = (self.head + 1) % RING;
        self.len = (self.len + 1).min(RING);
    }

    /// Feeds the sensor-noise estimate with a reading taken at rest: the
    /// running mean of squared second differences (white noise of std σ gives
    /// second differences of variance 6·σ²). Only readings after
    /// [`NOISE_SETTLE_TICKS`] consecutive updates at rest count, so the
    /// spring bounce after a release is left out.
    fn feed_noise(&mut self, raw: f32) {
        self.rest_run = self.rest_run.saturating_add(1);
        if self.rest_run >= NOISE_SETTLE_TICKS {
            let d2 = raw - 2.0 * self.prev[0] + self.prev[1];
            self.noise_n = (self.noise_n + 1).min(NOISE_AVERAGE_TICKS);
            self.noise_var += (d2 * d2 / 6.0 - self.noise_var) / self.noise_n as f32;
        }
    }

    /// Peak forward speed (full-scale/s) of the return stroke ending at the
    /// newest reading, considering readings at or after `since`; see
    /// [`MAX_SPEED_BASELINE`]. Runs once per release, at most
    /// `(MAX_SPEED_BASELINE + 3) · RING` steps.
    fn stroke_peak(&self, since: u64) -> f32 {
        let n = self.len;
        let at = |i: usize| self.pos[(self.head + RING - n + i) % RING];
        if n < 2 {
            return 0.0;
        }
        let last = n - 1;
        let mut first = last;
        while first > 0 && at(first - 1).0 >= since {
            first -= 1;
        }
        let (t_now, x_now) = at(last);
        let p_max = (first..=last).map(|i| at(i).1).fold(x_now, max_f32);
        let travel = p_max - x_now;
        if travel <= 0.0 {
            return 0.0;
        }
        // Peak of the finite differences over a baseline of `k` updates.
        let peak_over = |k: usize| {
            let k = k.min(last - first);
            let mut peak = 0.0f32;
            for i in (first + k)..=last {
                let j = i - k;
                let (ti, xi) = at(i);
                let (tj, xj) = at(j);
                let ms = ti.saturating_sub(tj).max((i - j) as u64);
                peak = max_f32(peak, (xj - xi) / (ms as f32 / 1000.0));
            }
            peak
        };
        // The noise of one reading: random (measured at rest) and quantisation.
        let sigma = max_f32(self.noise_var, 0.0).sqrt();
        let quantum = {
            let step = |i: usize| (at(i).1 - at(i - 1).1).abs();
            let q = ((first + 1)..=last).map(step).fold(0.0, common_step);
            let on_grid = |d: f32| ((d / q) - (d / q).round()).abs() <= QUANTUM_TOLERANCE;
            let changes = ((first + 1)..=last).filter(|&i| step(i) > 0.0).count();
            if q >= MIN_QUANTUM
                && changes >= MIN_QUANTUM_CHANGES
                && ((first + 1)..=last).all(|i| on_grid(step(i)))
            {
                q
            } else {
                0.0
            }
        };
        // Worst error (full-scale/s) of a 1-update difference, and the peak a
        // 1-update difference must reach for that error to be negligible.
        let margin = max_f32(NOISE_SIGMAS * sigma, quantum) * 1000.0;
        let needed = max_f32(NOISE_SIGMAS * sigma / NOISE_SHARE, quantum / QUANTUM_SHARE) * 1000.0;
        // The return stroke proper: the last 90 % of travel.
        let threshold = x_now + 0.9 * travel;
        let start = (first..=last)
            .rev()
            .find(|&i| at(i).1 >= threshold)
            .unwrap_or(first);
        let stroke_ms = t_now.saturating_sub(at(start).0);
        let k_max = ((stroke_ms as f32 / 4.0).round() as usize).clamp(1, MAX_SPEED_BASELINE);
        // The shortest baseline whose noise is negligible against its peak.
        let mut k = 1;
        let mut peak = peak_over(1);
        while k < k_max && peak * (k as f32) < needed {
            k += 1;
            peak = peak_over(k);
        }
        // When the stroke is straight within the noise, its least-squares
        // slope is a far less noisy estimate of the same speed.
        let m = last - start + 1;
        if m < 4 || margin <= 0.0 {
            return peak;
        }
        let t0 = at(start).0;
        let (mut st, mut sx) = (0.0f64, 0.0f64);
        for i in start..=last {
            let (t, x) = at(i);
            st += t.saturating_sub(t0) as f64;
            sx += f64::from(x);
        }
        let (t_mean, x_mean) = (st / m as f64, sx / m as f64);
        let (mut stt, mut stx) = (0.0f64, 0.0f64);
        for i in start..=last {
            let (t, x) = at(i);
            let dt = t.saturating_sub(t0) as f64 - t_mean;
            stt += dt * dt;
            stx += dt * (f64::from(x) - x_mean);
        }
        if stt <= 0.0 {
            return peak;
        }
        let v_fit = (-stx / stt * 1000.0) as f32;
        if v_fit > 0.0 && v_fit.is_finite() && peak <= v_fit + margin / k as f32 {
            v_fit
        } else {
            peak
        }
    }
}

/// Largest step both `a` and `b` (≥ 0) are whole multiples of, by Euclid's
/// algorithm; remainders below half of [`MIN_QUANTUM`] count as 0.
fn common_step(mut a: f32, mut b: f32) -> f32 {
    while b > 0.5 * MIN_QUANTUM {
        let r = (a - b * (a / b).round()).abs();
        a = b;
        b = r;
    }
    a
}

fn finite_or(v: f32, d: f32) -> f32 {
    if v.is_finite() { v } else { d }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(f: &mut PlungerFilter, trace: &[f32], t0: u64) -> (Vec<PlungerOutput>, u64) {
        let mut out = Vec::new();
        let mut t = t0;
        for &x in trace {
            out.push(f.update(x, t));
            t += 1;
        }
        (out, t)
    }

    #[test]
    fn linear_snap_reports_exact_speed() {
        let mut f = PlungerFilter::new(PlungerConfig::default());
        let mut trace = vec![0.0; 50];
        trace.extend((0..=500).map(|i| i as f32 / 500.0)); // slow pull, 0.5 s
        trace.extend(vec![1.0; 50]);
        trace.extend((0..=20).rev().map(|i| i as f32 / 20.0)); // 20 ms snap: 50/s
        trace.extend(vec![0.0; 200]);
        let (out, _) = run(&mut f, &trace, 0);
        let rel: Vec<f32> = out.iter().filter_map(|o| o.release).collect();
        assert_eq!(rel.len(), 1);
        assert!((rel[0] - 50.0).abs() < 0.5, "{}", rel[0]);
        assert!(out.iter().any(|o| o.position == 1.0));
        assert_eq!(out.last().unwrap().position, 0.0);
    }

    #[test]
    fn common_step_of_changes() {
        assert_eq!(common_step(0.0, 0.0), 0.0);
        assert_eq!(common_step(0.0, 0.25), 0.25);
        assert!((common_step(8.0 / 255.0, 9.0 / 255.0) - 1.0 / 255.0).abs() < 1e-6);
        assert!((common_step(0.75, 0.5) - 0.25).abs() < 1e-6);
        // No common step above the limit.
        assert!(common_step(0.123_456, 0.077_777) < MIN_QUANTUM * 10.0);
    }

    #[test]
    fn noise_estimate_follows_rest_noise_only() {
        let mut f = PlungerFilter::new(PlungerConfig::default());
        for t in 0..1000u64 {
            f.update(if t % 2 == 0 { 0.003 } else { -0.003 }, t);
        }
        // Second differences are ±0.012: σ estimate 0.012/√6.
        let sigma = f.noise_var.sqrt();
        assert!((sigma - 0.012 / 6.0f32.sqrt()).abs() < 1e-4, "{sigma}");
        // A pull does not feed it.
        for t in 1000..1200u64 {
            f.update(if t % 2 == 0 { 0.5 } else { 0.7 }, t);
        }
        assert_eq!(f.noise_var.sqrt(), sigma);
    }

    #[test]
    fn slow_return_no_release() {
        let mut f = PlungerFilter::new(PlungerConfig::default());
        let mut trace: Vec<f32> = (0..=500).map(|i| i as f32 / 500.0).collect();
        trace.extend((0..=1000).rev().map(|i| i as f32 / 1000.0)); // 1/s
        let (out, _) = run(&mut f, &trace, 0);
        assert!(out.iter().all(|o| o.release.is_none()));
        assert!(!f.is_pulled());
    }

    #[test]
    fn nan_and_time_gaps() {
        let mut f = PlungerFilter::new(PlungerConfig::default());
        let o = f.update(f32::NAN, 0);
        assert_eq!(o.position, 0.0);
        let o = f.update(0.5, 0); // repeated tick: dt treated as 1 ms
        assert!(o.position > 0.4 && o.position.is_finite());
        let o = f.update(f32::INFINITY, 5);
        assert!(o.position.is_finite());
        let o = f.update(0.0, 3); // backwards tick: dt counts as 1 ms
        assert!(o.position == 0.0 && o.release.is_none_or(f32::is_finite));
        let mut bad = PlungerFilter::new(PlungerConfig {
            deadzone: f32::NAN,
            rest_tracking_per_s: f32::NAN,
            release_min_speed: 1.0,
            release_window_ms: u32::MAX,
        });
        for t in 0..10 {
            let o = bad.update(0.0, t);
            assert_eq!(o.position, 0.0);
        }
        assert_eq!(bad.rest(), 0.0);
        assert_eq!(bad.config().release_min_speed, 1.0);
    }

    #[test]
    fn bounce_after_release_is_held_off() {
        let mut f = PlungerFilter::new(PlungerConfig::default());
        let mut trace = vec![0.0; 50];
        trace.extend(vec![1.0; 20]);
        trace.extend([0.6, 0.2, -0.05, 0.05, 0.1, 0.0, -0.02, 0.0]);
        let (out, _) = run(&mut f, &trace, 0);
        assert_eq!(out.iter().filter(|o| o.release.is_some()).count(), 1);
    }

    #[test]
    fn ring_wraps_and_window_limits_peak() {
        let cfg = PlungerConfig {
            release_window_ms: 10,
            ..PlungerConfig::default()
        };
        let mut f = PlungerFilter::new(cfg);
        // Fast pull-out early (backward), long hold, then a 100 ms return
        // whose speed (10/s) is all that the 10 ms window sees.
        let mut trace = vec![0.0; 50];
        trace.extend([0.5, 1.0]);
        trace.extend(vec![1.0; 2000]);
        trace.extend((0..=100).rev().map(|i| i as f32 / 100.0));
        let (out, _) = run(&mut f, &trace, 0);
        let rel: Vec<f32> = out.iter().filter_map(|o| o.release).collect();
        assert_eq!(rel.len(), 1);
        assert!((rel[0] - 10.0).abs() < 0.1, "{}", rel[0]);
    }

    #[test]
    fn max_window_keeps_its_oldest_difference() {
        // With the largest window, the 1 ms difference that starts exactly
        // `MAX_RELEASE_WINDOW_MS` before the release tick is still eligible.
        let mut f = PlungerFilter::new(PlungerConfig {
            rest_tracking_per_s: 0.0,
            release_min_speed: 100.0,
            release_window_ms: MAX_RELEASE_WINDOW_MS,
            ..PlungerConfig::default()
        });
        for t in 0..=50 {
            f.update(0.0, t);
        }
        for t in 51..=53 {
            f.update(1.0, t);
        }
        // Still pulled (above the deadzone), but too slow to launch on its own.
        for t in 54..=1076 {
            assert_eq!(f.update(0.03, t).release, None);
        }
        let release_tick = 1077;
        assert_eq!(release_tick - 53, u64::from(MAX_RELEASE_WINDOW_MS));
        let r = f.update(0.0, release_tick).release.expect("release");
        assert!((r - 970.0).abs() < 0.5, "{r}");
    }

    #[test]
    fn pull_start_undoes_recent_tracking_and_huge_raw_is_clamped() {
        let mut f = PlungerFilter::new(PlungerConfig {
            rest_tracking_per_s: 50.0,
            ..PlungerConfig::default()
        });
        for t in 0..1000 {
            f.update(0.0, t);
        }
        // Creep through the deadzone over 40 ms: fast tracking follows it ...
        for k in 0..40u64 {
            f.update(0.0005 * k as f32, 1000 + k);
        }
        assert!(f.rest() > 0.005);
        // ... and is undone when the pull starts.
        let o = f.update(0.5, 1040);
        assert_eq!(f.rest(), 0.0);
        assert!((o.position - 0.48 / 0.98).abs() < 1e-6);
        let o = f.update(f32::MAX, 1041);
        assert_eq!(o.position, 1.0);
        f.update(f32::MAX, 1042);
        let o = f.update(0.0, 1043);
        let r = o.release.unwrap();
        assert!((r - RAW_LIMIT * 1000.0).abs() < 0.01, "{r}");
    }
}
