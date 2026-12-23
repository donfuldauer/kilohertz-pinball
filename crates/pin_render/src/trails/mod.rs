//! Ball trails (#534 KP-237): a presentation-only ribbon behind each live
//! ball, built from the render side's own history of snapshot positions.
//!
//! * [`TrailHistory`] keeps a fixed ring of [`TRAIL_CAPACITY`] past
//!   positions per ball slot ([`MAX_BALLS`] slots), allocated once in
//!   [`TrailHistory::new`]; [`record`](TrailHistory::record) and
//!   [`collect`](TrailHistory::collect) never allocate.
//! * A hidden or absent ball (`None` sample) clears its slot at once; a
//!   teleport (a jump faster than [`TELEPORT_SPEED_M_S`] over more than
//!   [`TELEPORT_MIN_DISTANCE_M`], or a gap of more than [`MAX_GAP_TICKS`])
//!   starts a new strip, so a lock re-serve never draws a streak across the
//!   table. A change of layer alone keeps the strip (ramp transitions).
//! * [`TrailParams`] are the five player settings (on/off, length, opacity,
//!   colour, fade); [`TrailParams::sanitized`] makes any value safe.
//! * [`TrailRenderer`] draws the ribbons over a colour target, depth-tested
//!   (compare `Less`, no depth write) against the main pass's depth, from a
//!   preallocated vertex buffer; [`render_offscreen`] renders a test image.
//!
//! Nothing here reads or writes simulation state: trails change no
//! simulation output and no replay.

mod renderer;

#[cfg(not(target_arch = "wasm32"))]
pub use renderer::render_offscreen;
pub use renderer::{
    MAX_TRAIL_VERTICES, TrailOccluder, TrailRenderer, TrailVertex, VERTICES_PER_SEGMENT,
    build_vertices,
};

pub use pin_core::snapshot::MAX_BALLS;

/// Shortest trail length the settings allow, ms of history.
pub const MIN_LENGTH_MS: u32 = 50;
/// Longest trail length the settings allow, ms of history.
pub const MAX_LENGTH_MS: u32 = 1000;
/// Default trail length, ms of history.
pub const DEFAULT_LENGTH_MS: u32 = 250;
/// Stored points per ball slot (the ring size).
pub const TRAIL_CAPACITY: usize = 256;
/// Minimum spacing of stored points, ticks (1 tick = 1 ms). A sample closer
/// than this to the slot's newest point replaces that point instead of
/// adding one.
pub const SAMPLE_INTERVAL_TICKS: u64 = 4;
/// A step shorter than this (m) is never a teleport.
pub const TELEPORT_MIN_DISTANCE_M: f32 = 0.05;
/// A step longer than [`TELEPORT_MIN_DISTANCE_M`] implying a speed above
/// this (m/s) is a teleport: the strip breaks.
pub const TELEPORT_SPEED_M_S: f32 = 30.0;
/// A gap between samples of more than this many ticks starts a new strip.
pub const MAX_GAP_TICKS: u64 = 1000;

/// Default [`TrailParams::opacity`].
pub const DEFAULT_OPACITY: f32 = 0.6;
/// Default [`TrailParams::fade`].
pub const DEFAULT_FADE: f32 = 1.0;

/// The colour of a trail.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum TrailColor {
    /// Each point's own [`TrailPoint::tint`] (the ball's tint).
    BallTint,
    /// One fixed linear RGB colour, components `0..=1`.
    Fixed([f32; 3]),
}

/// The player's trail settings.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct TrailParams {
    /// Whether trails are drawn at all (default off).
    pub enabled: bool,
    /// History shown, ms ([`MIN_LENGTH_MS`]`..=`[`MAX_LENGTH_MS`]).
    pub length_ms: u32,
    /// Alpha at the ball, `0..=1`.
    pub opacity: f32,
    /// The trail colour.
    pub color: TrailColor,
    /// How much the alpha (fully) and the width (by half) drop from the
    /// ball to the oldest point, `0..=1`.
    pub fade: f32,
}

impl Default for TrailParams {
    fn default() -> Self {
        TrailParams {
            enabled: false,
            length_ms: DEFAULT_LENGTH_MS,
            opacity: DEFAULT_OPACITY,
            color: TrailColor::BallTint,
            fade: DEFAULT_FADE,
        }
    }
}

/// `v` clamped to `0..=1`, or `default` when not finite.
fn unit_or(v: f32, default: f32) -> f32 {
    if v.is_finite() {
        v.clamp(0.0, 1.0)
    } else {
        default
    }
}

impl TrailParams {
    /// The settings made safe: `length_ms` clamped to
    /// [`MIN_LENGTH_MS`]`..=`[`MAX_LENGTH_MS`], `opacity` and `fade` clamped
    /// to `0..=1`, [`TrailColor::Fixed`] components clamped to `0..=1`. A
    /// NaN or infinite value gives that field's default (for a fixed colour
    /// with any non-finite component: [`TrailColor::BallTint`]).
    #[must_use]
    pub fn sanitized(self) -> TrailParams {
        let color = match self.color {
            TrailColor::BallTint => TrailColor::BallTint,
            TrailColor::Fixed(c) if c.iter().all(|v| v.is_finite()) => {
                TrailColor::Fixed(c.map(|v| v.clamp(0.0, 1.0)))
            }
            TrailColor::Fixed(_) => TrailColor::BallTint,
        };
        TrailParams {
            enabled: self.enabled,
            length_ms: clamp_length(self.length_ms),
            opacity: unit_or(self.opacity, DEFAULT_OPACITY),
            color,
            fade: unit_or(self.fade, DEFAULT_FADE),
        }
    }

    /// Alpha of a point `age_ms` old: `opacity · (1 − fade · f)` with
    /// `f = age_ms / length_ms` clamped to `0..=1` (sanitized values).
    #[must_use]
    pub fn alpha_at(&self, age_ms: u64) -> f32 {
        let p = self.sanitized();
        p.opacity * (1.0 - p.fade * age_fraction(age_ms, p.length_ms))
    }

    /// Ribbon half-width (m) of a point of `radius` `age_ms` old:
    /// `radius · (1 − 0.5 · fade · f)` (sanitized values).
    #[must_use]
    pub fn half_width_at(&self, radius: f32, age_ms: u64) -> f32 {
        let p = self.sanitized();
        radius * (1.0 - 0.5 * p.fade * age_fraction(age_ms, p.length_ms))
    }
}

/// `length_ms` clamped to [`MIN_LENGTH_MS`]`..=`[`MAX_LENGTH_MS`].
#[must_use]
pub fn clamp_length(length_ms: u32) -> u32 {
    length_ms.clamp(MIN_LENGTH_MS, MAX_LENGTH_MS)
}

/// `age_ms / length_ms` clamped to `0..=1` (`length_ms` clamped first).
#[must_use]
pub fn age_fraction(age_ms: u64, length_ms: u32) -> f32 {
    let len = clamp_length(length_ms);
    (age_ms.min(u64::from(len)) as f32 / len as f32).clamp(0.0, 1.0)
}

/// Where one ball is drawn this frame.
#[derive(Copy, Clone, Debug, PartialEq, Default)]
pub struct TrailSample {
    /// Drawn centre (the renderer's world frame, m).
    pub position: [f32; 3],
    /// Ball radius (m).
    pub radius: f32,
    /// Linear RGB tint of the ball (`0..=1`).
    pub tint: [f32; 3],
    /// Layer the ball is on (playfield, ramp, ...).
    pub layer: u8,
}

/// One stored point of a trail.
#[derive(Copy, Clone, Debug, PartialEq, Default)]
pub struct TrailPoint {
    /// Drawn centre (m).
    pub position: [f32; 3],
    /// Ball radius (m).
    pub radius: f32,
    /// Linear RGB tint.
    pub tint: [f32; 3],
    /// Layer of the ball at this point.
    pub layer: u8,
    /// Simulation tick of the sample (1 tick = 1 ms).
    pub tick: u64,
}

/// One slot's ring of points (oldest at `start`).
#[derive(Copy, Clone)]
struct Ring {
    points: [TrailPoint; TRAIL_CAPACITY],
    start: usize,
    len: usize,
}

impl Ring {
    const EMPTY: Ring = Ring {
        points: [TrailPoint {
            position: [0.0; 3],
            radius: 0.0,
            tint: [0.0; 3],
            layer: 0,
            tick: 0,
        }; TRAIL_CAPACITY],
        start: 0,
        len: 0,
    };

    fn get(&self, i: usize) -> &TrailPoint {
        &self.points[(self.start + i) % TRAIL_CAPACITY]
    }

    fn newest_mut(&mut self) -> Option<&mut TrailPoint> {
        let i = self.len.checked_sub(1)?;
        Some(&mut self.points[(self.start + i) % TRAIL_CAPACITY])
    }

    fn clear(&mut self) {
        self.start = 0;
        self.len = 0;
    }

    fn push(&mut self, p: TrailPoint) {
        if self.len == TRAIL_CAPACITY {
            self.points[self.start] = p;
            self.start = (self.start + 1) % TRAIL_CAPACITY;
        } else {
            self.points[(self.start + self.len) % TRAIL_CAPACITY] = p;
            self.len += 1;
        }
    }
}

/// Whether the step from `from` to `to` over `dt` ticks breaks the strip
/// (see the module docs).
#[must_use]
pub fn is_teleport(from: [f32; 3], to: [f32; 3], dt_ticks: u64) -> bool {
    if dt_ticks > MAX_GAP_TICKS {
        return true;
    }
    let d = [to[0] - from[0], to[1] - from[1], to[2] - from[2]];
    let dist = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    if !dist.is_finite() {
        return true;
    }
    if dist <= TELEPORT_MIN_DISTANCE_M {
        return false;
    }
    // dt == 0: an infinite speed.
    dt_ticks == 0 || dist / (dt_ticks as f32 * 1e-3) > TELEPORT_SPEED_M_S
}

/// Past drawn positions of every ball slot: [`MAX_BALLS`] rings of
/// [`TRAIL_CAPACITY`] points, allocated once in [`new`](Self::new).
pub struct TrailHistory {
    rings: Box<[Ring]>,
    /// Newest tick recorded (`None`: nothing yet).
    last_tick: Option<u64>,
}

impl Default for TrailHistory {
    fn default() -> Self {
        TrailHistory::new()
    }
}

impl std::fmt::Debug for TrailHistory {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let lens: [usize; MAX_BALLS] = std::array::from_fn(|i| self.rings[i].len);
        f.debug_struct("TrailHistory")
            .field("last_tick", &self.last_tick)
            .field("lens", &lens)
            .finish()
    }
}

impl TrailHistory {
    /// An empty history (the only allocation of its lifetime).
    #[must_use]
    pub fn new() -> TrailHistory {
        TrailHistory {
            rings: vec![Ring::EMPTY; MAX_BALLS].into_boxed_slice(),
            last_tick: None,
        }
    }

    /// Forgets every slot (and the newest tick).
    pub fn clear(&mut self) {
        for r in self.rings.iter_mut() {
            r.clear();
        }
        self.last_tick = None;
    }

    /// Forgets `slot`'s points (an unknown slot is ignored). For a caller
    /// that gives the slot to another ball. Never allocates.
    pub fn clear_slot(&mut self, slot: usize) {
        if let Some(r) = self.rings.get_mut(slot) {
            r.clear();
        }
    }

    /// The newest tick recorded, if any.
    #[must_use]
    pub fn last_tick(&self) -> Option<u64> {
        self.last_tick
    }

    /// Number of points stored for `slot` (0 for an unknown slot).
    #[must_use]
    pub fn len(&self, slot: usize) -> usize {
        self.rings.get(slot).map_or(0, |r| r.len)
    }

    /// Whether no slot holds a point.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rings.iter().all(|r| r.len == 0)
    }

    /// Records one frame: `samples[i]` is ball slot `i`'s drawn position at
    /// `tick`; `None` (or a missing entry, or a non-finite position) means
    /// the ball is absent or hidden, which clears that slot at once. Slots at
    /// or beyond [`MAX_BALLS`] are ignored. A `tick` lower than the last one
    /// recorded (replay restart, reload) clears every slot first. A sample
    /// less than [`SAMPLE_INTERVAL_TICKS`] after the slot's newest point
    /// replaces that point; a teleport ([`is_teleport`]) discards the older
    /// points. A slot must stay with one ball: when it passes to another
    /// one, call [`clear_slot`](Self::clear_slot) first. Never allocates.
    pub fn record(&mut self, tick: u64, samples: &[Option<TrailSample>]) {
        if self.last_tick.is_some_and(|last| tick < last) {
            self.clear();
        }
        self.last_tick = Some(tick);
        for (i, ring) in self.rings.iter_mut().enumerate() {
            let sample = samples
                .get(i)
                .copied()
                .flatten()
                .filter(|s| s.position.iter().all(|v| v.is_finite()));
            let Some(s) = sample else {
                ring.clear();
                continue;
            };
            let point = TrailPoint {
                position: s.position,
                radius: s.radius,
                tint: s.tint,
                layer: s.layer,
                tick,
            };
            let Some(newest) = ring.newest_mut() else {
                ring.push(point);
                continue;
            };
            let dt = tick.saturating_sub(newest.tick);
            if is_teleport(newest.position, point.position, dt) {
                ring.clear();
                ring.push(point);
            } else if dt < SAMPLE_INTERVAL_TICKS {
                *newest = point;
            } else {
                ring.push(point);
            }
        }
    }

    /// Copies `slot`'s current strip, oldest first and newest last,
    /// restricted to the points at most `length_ms` (clamped to
    /// [`MIN_LENGTH_MS`]`..=`[`MAX_LENGTH_MS`]) older than the newest tick
    /// recorded, into `out`, always including the slot's newest point.
    /// Returns the count (`<= out.len()`; when `out` is too short the newest
    /// points are kept). An unknown or empty slot gives 0. Never allocates.
    pub fn collect(&self, slot: usize, length_ms: u32, out: &mut [TrailPoint]) -> usize {
        let (Some(ring), Some(newest)) = (self.rings.get(slot), self.last_tick) else {
            return 0;
        };
        if ring.len == 0 || out.is_empty() {
            return 0;
        }
        let len = u64::from(clamp_length(length_ms));
        // First point young enough (points are in tick order); the newest
        // point always counts.
        let mut first = ring.len - 1;
        while first > 0 && newest.saturating_sub(ring.get(first - 1).tick) <= len {
            first -= 1;
        }
        let count = (ring.len - first).min(out.len());
        let skip = ring.len - first - count;
        for (k, o) in out[..count].iter_mut().enumerate() {
            *o = *ring.get(first + skip + k);
        }
        count
    }
}

#[cfg(test)]
mod tests;
