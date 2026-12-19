//! One-way gate: a steel wire flap hanging from a horizontal hinge pin,
//! which a ball travelling along `u` lifts and passes under, and which a
//! ball travelling against `u` meets as a rigid bar (the flap rests on a
//! hinge stop at hanging and cannot swing the other way). A gate with a
//! coil is the same flap; the energised coil lifts it to its open stop and
//! holds it there, so a ball passes either way while the coil is on.
//!
//! # Model
//!
//! A 1-DOF rotor about the hinge axis `a = −(z × u)`, angle `φ` from
//! hanging (`φ > 0`: the free edge swings toward `u`), limited to
//! `0 ≤ φ ≤ φ_open` by two stops ([`GATE_OPEN_STOP`] = 100°):
//!
//! `dω/dt = κ·((along(φ) × g)·a) − c·sign ω − d·ω`
//!
//! * **Gravity.** The flap is a rectangular wire frame: two side wires of
//!   length `L` (pivot to free edge) and a bottom wire of width `w`, of one
//!   linear density `λ = ρ·π·t²/4` (steel, wire diameter `t`). Its centre
//!   of mass is `r_cm = L·(L + w)/(2L + w)` from the pin and its moment of
//!   inertia about the pin is `I = λ·(2L³/3 + w·L²)`, so the gravity term
//!   is `κ = r_cm·m/I = (L + w)/(L·(2L/3 + w))` (1/m). It depends on the
//!   shape only (like the spinner's `3/(2L)` for a plate); a table that
//!   gives `inertia_kg_m2` sets how hard a ball can swing the flap, not how
//!   fast it falls back. With the defaults (`L` 30 mm, `w` 40 mm, `t`
//!   1.6 mm): `λ` = 15.8 g/m, `m` = 1.58 g, `I` = 8.5e-7 kg·m², `κ` =
//!   38.9 /m, so the small-swing period is `2π/√(κ·g)` = 0.32 s.
//! * **Hinge friction.** A pin of radius `r_p` carrying the flap's weight
//!   with friction coefficient `μ` gives a torque `μ·m·g·r_p`, a
//!   deceleration `c = μ·m·g·r_p/I` ≈ 0.3 · 1.58 g · 9.81 · 1 mm / 8.5e-7
//!   ≈ 5.5 rad/s² ([`GATE_FRICTION`] 6 rad/s², stiction where `|γ| ≤ c`, in
//!   the lower half). Air on the thin wire is a small viscous term
//!   ([`GATE_DAMPING`] 0.5 /s).
//! * **Stops.** Reaching a stop, the flap stops there for the rest of the
//!   tick (velocity 0, the seam's owner obligation 2). From the open stop
//!   it leaves at the next tick with `−e_s·ω` ([`GATE_STOP_RESTITUTION`]
//!   0.3, wire on its bracket); the closed stop catches it (a padded stop,
//!   no bounce). At the closed stop with nothing driving it open the flap
//!   is *engaged*: its inverse mass (the seam's `inverse_mass_at`) is 0 for
//!   every push that would close it further, so a ball from the blocked
//!   side meets a static steel bar (and the gravity of a pitched table,
//!   which leans a flap facing up the table onto its stop, cannot push it
//!   through).
//! * **Pinning.** A flap within [`GATE_PIN_ANGLE`] of its closed stop,
//!   opening slower than [`GATE_PIN_OMEGA`] (and no coil lifting it), is
//!   pinned there by a ball pushing it shut:
//!   such a push meets the engaged flap, and the flap is set on its stop.
//!   The flap is some 30 to 50 times lighter than the ball; pushed from
//!   just off its stop it reaches the stop at once and the ball meets the
//!   stop through it. Answering the push as a free 3 g flap instead lets a
//!   one-shot impact give the ball almost nothing back, and the ball, then
//!   still touching the flap now on its stop, is resolved as a resting
//!   contact without restitution: it would stop dead on the flap instead of
//!   bouncing. The same goes for a flap that the closed stop does not hold,
//!   e.g. one whose free side faces down a pitched table and which hangs a
//!   little open: pushed shut from 0.15 rad it reaches the stop and is
//!   caught there, and the ball then meets it pinned.
//! * **Integration.** Per tick, from the committed `(φ₀, ω₀)`: gravity and
//!   friction are applied to `ω` at the start (semi-implicit Euler), the
//!   viscous term as the exact factor `e^{−d·dt}`, then the stop limit of
//!   owner obligation 3 (the drive increment cannot carry the flap past a
//!   stop; momentum already held can). The pose is then linear in `t`
//!   (clamped at the stops) as the seam asks. An impulse `J` at `p`
//!   changes `ω` by `((p − c) × J)·a / I` and re-predicts the rest of the
//!   tick. The scheme is first order: the free swing converges to the exact
//!   pendulum as `dt` is halved (checked in `tests/mech_gate.rs`).
//! * **Coil.** An energised coil adds a constant opening acceleration
//!   [`GATE_COIL_ALPHA`] `= 2·φ_open/T²`, which lifts a hanging flap to its
//!   open stop in [`GATE_PULL_IN`] `T` = 20 ms (the default frame's
//!   gravity costs less than a tick), the pull-in time of a small solenoid
//!   working a gate through a short link. The armature holds the flap on
//!   the open stop without a bounce while the coil stays on; released, the
//!   flap falls back under gravity (its switch opens about 90 ms later for
//!   the default frame) and bounces on its closed stop like any other
//!   swing.
//!
//! # Prediction for a ball (paper)
//!
//! A steel ball (`M` 80 g, `r` 13.5 mm) rolling along `u` meets the
//! hanging flap at its own centre height, `h_p − r` below the pin
//! (`h_p` = pivot height, default `L` + 6 mm = 36 mm: arm `ρ` = 22.5 mm).
//! The flap's effective mass there is `m_e = I/ρ²` = 1.68 g. A one-shot
//! impact with the steel-on-steel restitution `e` = 0.60 leaves the ball
//! with `(M − e·m_e)/(M + m_e)` = 0.967 of its normal speed (it loses
//! 6.5 % of its energy: 5.2 % goes into the flap, 1.3 % into the contact)
//! and swings the flap at `ω = (1 + e)·M/(M + m_e)·v/ρ` = 69.6·`v` rad/s.
//! The ball then passes under the pin once the flap has risen past
//! `asin(r/(h_p − r))` = 36.9°; the flap needs `m·g·r_cm·(1 − cos φ)` =
//! 6.5e-5 J for that, so in the lossless limit any ball faster than
//! 0.04 m/s gets through. A ball against `u` rebounds from the engaged
//! flap as from a fixed steel bar (normal speed ratio 0.60) and the flap
//! does not move. Energy never rises: gravity is conservative, friction,
//! damping, the stops and the contacts only remove energy.

use glam::Vec3;
use pin_core::fmath::{max_f32, min_f32};

use super::geom::OBox;
use crate::ball::BodyPoint;

/// Open stop (rad from hanging): 100°.
pub const GATE_OPEN_STOP: f32 = 100.0 * core::f32::consts::PI / 180.0;

/// Default flap width (m) across the lane (`length`).
pub const GATE_WIDTH: f32 = 0.040;

/// Default gap (m) between the hanging flap's free edge and the playfield:
/// the default pivot height (`height`) is the flap length plus this.
pub const GATE_CLEARANCE: f32 = 0.006;

/// Default wire diameter (m) (`thickness`).
pub const GATE_WIRE: f32 = 0.0016;

/// Density of the steel wire (kg/m³) for the default moment of inertia.
pub const GATE_STEEL_DENSITY: f32 = 7850.0;

/// Default viscous damping (1/s) (`damping_per_s`).
pub const GATE_DAMPING: f32 = 0.5;

/// Default hinge friction (rad/s²) (`friction_rad_s2`).
pub const GATE_FRICTION: f32 = 6.0;

/// Restitution of the flap on its open stop (the bounce `ω' = −e_s·ω`);
/// the closed stop catches it.
pub const GATE_STOP_RESTITUTION: f32 = 0.3;

/// The gate switch is closed while the flap is open at least this far
/// (rad, 15°).
pub const GATE_SWITCH_ANGLE: f32 = 15.0 * core::f32::consts::PI / 180.0;

/// A flap within this angle (rad) of its closed stop, and opening slower
/// than [`GATE_PIN_OMEGA`], is pinned there by a ball pushing it shut
/// (about 1 mm at the ball's centre height).
pub const GATE_PIN_ANGLE: f32 = 0.02;

/// Fastest opening (rad/s) of a flap that a ball pushing it shut pins on
/// its stop. A ball that swings the flap open gives it far more (70 rad/s
/// per m/s with the default frame), so the solver's corrections to that
/// impulse never pin it.
pub const GATE_PIN_OMEGA: f32 = 2.0;

/// Time (s) an energised coil takes to lift a hanging flap to its open
/// stop, gravity aside.
pub const GATE_PULL_IN: f32 = 0.020;

/// Opening acceleration (rad/s²) of an energised gate coil:
/// `2·GATE_OPEN_STOP / GATE_PULL_IN²`.
pub const GATE_COIL_ALPHA: f32 = 2.0 * GATE_OPEN_STOP / (GATE_PULL_IN * GATE_PULL_IN);

/// Below this angular speed (rad/s) a flap in its lower half is at rest.
const REST_OMEGA: f32 = 1.0e-4;

/// Moment of inertia (kg·m²) about the pin of a wire frame of side length
/// `flap`, width `width` and wire diameter `wire` (steel).
#[must_use]
pub fn frame_inertia(flap: f32, width: f32, wire: f32) -> f32 {
    let lambda = GATE_STEEL_DENSITY * core::f32::consts::PI * 0.25 * wire * wire;
    lambda * (2.0 / 3.0 * flap * flap * flap + width * flap * flap)
}

/// Gravity coefficient `κ = r_cm·m/I` (1/m) of the wire frame.
#[must_use]
pub fn frame_gravity_coeff(flap: f32, width: f32) -> f32 {
    (flap + width) / (flap * (2.0 / 3.0 * flap + width))
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Gate {
    /// Pivot (centre of the hinge pin).
    pub pivot: Vec3,
    /// Direction a ball passes freely (flap normal at rest, horizontal).
    pub dir: Vec3,
    /// Hinge axis `a = −(z × dir)`: positive `ω` opens the flap.
    pub axis: Vec3,
    pub width: f32,
    pub flap: f32,
    pub thickness: f32,
    pub inertia: f32,
    pub damping: f32,
    /// Hinge friction (rad/s², Coulomb, with stiction).
    pub friction: f32,
    /// Gravity coefficient `κ` (1/m).
    pub kappa: f32,
    /// Gravity (m/s², solver frame).
    pub gravity: Vec3,
    /// Whether the coil is energised this tick (a coil gate only).
    pub coil_on: bool,
    /// Committed angle (rad, `0..=GATE_OPEN_STOP`) and angular velocity.
    pub angle: f32,
    pub omega: f32,
    // Segment: start time, angle and angular velocity (constant).
    seg_t: f32,
    seg_angle: f32,
    seg_omega: f32,
    dt: f32,
}

impl Gate {
    pub fn new(pivot: Vec3, dir: Vec3, flap: f32, width: f32) -> Self {
        Self {
            pivot,
            dir,
            axis: -Vec3::Z.cross(dir),
            width,
            flap,
            thickness: GATE_WIRE,
            inertia: frame_inertia(flap, width, GATE_WIRE),
            damping: GATE_DAMPING,
            friction: GATE_FRICTION,
            kappa: frame_gravity_coeff(flap, width),
            gravity: Vec3::new(0.0, 0.0, -9.81),
            coil_on: false,
            angle: 0.0,
            omega: 0.0,
            seg_t: 0.0,
            seg_angle: 0.0,
            seg_omega: 0.0,
            dt: 0.0,
        }
    }

    /// Unit vector from the pivot along the flap at angle `phi`.
    fn along(&self, phi: f32) -> Vec3 {
        self.dir * libm::sinf(phi) - Vec3::Z * libm::cosf(phi)
    }

    /// Angular acceleration (rad/s²) from gravity at angle `phi`.
    pub fn gravity_alpha(&self, phi: f32) -> f32 {
        self.kappa * self.along(phi).cross(self.gravity).dot(self.axis)
    }

    /// Gravitational potential energy of the flap at `phi` per unit of
    /// `I` (`I·` this is in joules, zero at the pin's height):
    /// `−κ·(along(φ)·g)`, whose `−d/dφ` is [`gravity_alpha`](Self::gravity_alpha).
    pub fn potential_per_inertia(&self, phi: f32) -> f32 {
        -self.kappa * self.along(phi).dot(self.gravity)
    }

    /// `w` limited so that `remaining` seconds of travel from `x` end at a
    /// stop at the latest, keeping momentum `prior` already held toward it
    /// (the seam's owner obligation 3).
    fn stop_limited(x: f32, w: f32, prior: f32, remaining: f32) -> f32 {
        if remaining.is_nan() || remaining <= 0.0 {
            return w;
        }
        if w > 0.0 {
            let limited = min_f32(w, max_f32(GATE_OPEN_STOP - x, 0.0) / remaining);
            max_f32(limited, min_f32(max_f32(prior, 0.0), w))
        } else if w < 0.0 {
            let limited = max_f32(w, min_f32(-x, 0.0) / remaining);
            min_f32(limited, max_f32(min_f32(prior, 0.0), w))
        } else {
            w
        }
    }

    pub fn begin_tick(&mut self, dt: f32) {
        self.dt = dt;
        let w0 = self.omega;
        let drive = if self.coil_on { GATE_COIL_ALPHA } else { 0.0 };
        let mut w = w0 + (self.gravity_alpha(self.angle) + drive) * dt;
        let f = self.friction * dt;
        w = if w > f {
            w - f
        } else if w < -f {
            w + f
        } else if libm::cosf(self.angle) > 0.0 {
            // Stiction holds a flap whose gravity torque it balances.
            0.0
        } else {
            w
        };
        w *= libm::expf(-self.damping * dt);
        w = Self::stop_limited(self.angle, w, w0, dt);
        if !w.is_finite() {
            w = 0.0;
        }
        self.seg_t = 0.0;
        self.seg_angle = self.angle;
        self.seg_omega = w;
    }

    pub fn end_tick(&mut self, dt: f32) {
        let after = self.angle_at(dt);
        let w = self.seg_omega;
        let on_stop = (after <= 0.0 && w < 0.0) || (after >= GATE_OPEN_STOP && w > 0.0);
        let held_open = self.coil_on && after >= GATE_OPEN_STOP && w >= 0.0;
        let mut omega = if held_open {
            0.0
        } else if on_stop && w > 0.0 {
            -GATE_STOP_RESTITUTION * w
        } else if on_stop {
            // The closed stop catches the flap.
            0.0
        } else {
            w
        };
        if !omega.is_finite() || (omega.abs() < REST_OMEGA && libm::cosf(after) > 0.0) {
            omega = 0.0;
        }
        self.angle = after;
        self.omega = omega;
        self.dt = dt;
        self.seg_t = 0.0;
        self.seg_angle = after;
        self.seg_omega = 0.0;
    }

    /// Angle at `t` (clamped at the stops).
    pub fn angle_at(&self, t: f32) -> f32 {
        let a = self.seg_angle + self.seg_omega * (t - self.seg_t);
        min_f32(max_f32(a, 0.0), GATE_OPEN_STOP)
    }

    /// Angular velocity at `t`: 0 on a stop the flap moves into.
    pub fn omega_at(&self, t: f32) -> f32 {
        let x = self.angle_at(t);
        let w = self.seg_omega;
        if (x <= 0.0 && w < 0.0) || (x >= GATE_OPEN_STOP && w > 0.0) {
            0.0
        } else {
            w
        }
    }

    pub fn body_box(&self, t: f32) -> OBox {
        let d = self.along(self.angle_at(t));
        let side = self.axis;
        let normal = d.cross(side);
        OBox {
            center: self.pivot + d * (0.5 * self.flap),
            axes: [d, side, normal],
            half: Vec3::new(0.5 * self.flap, 0.5 * self.width, 0.5 * self.thickness),
        }
    }

    pub fn closest(&self, t: f32, p: Vec3) -> BodyPoint {
        self.body_box(t).closest(p)
    }

    pub fn velocity(&self, t: f32, point: Vec3) -> Vec3 {
        self.axis.cross(point - self.pivot) * self.omega_at(t)
    }

    fn reach(&self) -> f32 {
        let h = 0.5 * self.width;
        libm::sqrtf(self.flap * self.flap + h * h) + self.thickness
    }

    pub fn swept_bounds(&self) -> (Vec3, Vec3) {
        let r = Vec3::splat(self.reach());
        (self.pivot - r, self.pivot + r)
    }

    pub fn max_surface_speed(&self) -> f32 {
        self.seg_omega.abs() * self.reach()
    }

    /// Whether a push that closes the flap pins it on its closed stop at
    /// `t` (see the module docs).
    fn pinned(&self, t: f32) -> bool {
        !self.coil_on && self.angle_at(t) <= GATE_PIN_ANGLE && self.omega_at(t) <= GATE_PIN_OMEGA
    }

    /// One-sided: 0 for a push that would drive an engaged flap further
    /// into its stop, or pin it there.
    pub fn inverse_mass(&self, t: f32, point: Vec3, direction: Vec3) -> f32 {
        let arm = (point - self.pivot).cross(direction).dot(self.axis);
        let x = self.angle_at(t);
        let w = self.omega_at(t);
        let closed = (x <= 0.0 && w <= 0.0) || self.pinned(t);
        let open = x >= GATE_OPEN_STOP && w >= 0.0;
        if (closed && arm < 0.0) || (open && arm > 0.0) {
            return 0.0;
        }
        let m = arm * arm / self.inertia;
        if m.is_finite() { m } else { 0.0 }
    }

    pub fn apply_impulse(&mut self, t: f32, point: Vec3, impulse: Vec3) {
        let l = (point - self.pivot).cross(impulse).dot(self.axis);
        if l < 0.0 && self.pinned(t) {
            // Pinned: the flap is set on its closed stop.
            self.seg_t = t;
            self.seg_angle = 0.0;
            self.seg_omega = 0.0;
            return;
        }
        let x = self.angle_at(t);
        let mut w = self.omega_at(t) + l / self.inertia;
        // A push into a stop the flap rests on is taken by the stop.
        if (x <= 0.0 && w < 0.0) || (x >= GATE_OPEN_STOP && w > 0.0) {
            w = 0.0;
        }
        self.seg_t = t;
        self.seg_angle = x;
        self.seg_omega = if w.is_finite() { w } else { 0.0 };
    }

    /// Kinetic plus potential energy (J) of the flap.
    pub fn energy(&self) -> f32 {
        let i = self.inertia;
        0.5 * i * self.omega * self.omega + i * self.potential_per_inertia(self.angle)
    }

    /// Whether the switch is closed (the flap is open far enough).
    pub fn switch_closed(&self) -> bool {
        self.angle >= GATE_SWITCH_ANGLE
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gate() -> Gate {
        Gate::new(Vec3::new(0.0, 0.0, 0.036), Vec3::Y, 0.030, 0.040)
    }

    #[test]
    fn default_frame_numbers_match_the_module_docs() {
        let g = gate();
        assert!((g.inertia - 8.52e-7).abs() < 0.02e-7, "{}", g.inertia);
        assert!((g.kappa - 38.9).abs() < 0.05, "{}", g.kappa);
    }

    #[test]
    fn hanging_flap_rests_and_blocks_closing_pushes() {
        let mut g = gate();
        g.begin_tick(1e-3);
        let p = Vec3::new(0.0, -0.001, 0.0135);
        // A ball against u pushes the flap toward −u: blocked.
        assert_eq!(g.inverse_mass(0.0, p, -Vec3::Y), 0.0);
        // A ball along u pushes it open: free.
        assert!(g.inverse_mass(0.0, p, Vec3::Y) > 0.0);
        g.apply_impulse(0.0, p, -Vec3::Y * 1e-3);
        assert_eq!(g.omega_at(0.0), 0.0);
        g.end_tick(1e-3);
        assert_eq!(g.angle, 0.0);
        assert_eq!(g.omega, 0.0);
    }

    #[test]
    fn opening_push_swings_it_and_it_returns_to_rest() {
        let mut g = gate();
        g.begin_tick(1e-3);
        g.apply_impulse(0.0, Vec3::new(0.0, 0.0, 0.0135), Vec3::Y * 2e-4);
        assert!(g.omega_at(0.0) > 0.0);
        g.end_tick(1e-3);
        let mut peak = 0.0f32;
        for _ in 0..5000 {
            g.begin_tick(1e-3);
            g.end_tick(1e-3);
            peak = max_f32(peak, g.angle);
            assert!((0.0..=GATE_OPEN_STOP).contains(&g.angle));
        }
        assert!(peak > 0.1);
        assert_eq!(g.omega, 0.0);
        assert!(g.angle < 0.02, "{}", g.angle);
    }
}
