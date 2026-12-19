//! Spinner flap: a thin uniform plate hanging from a horizontal pivot at its
//! top edge, a 1-DOF rotor with gravity restoring torque and viscous
//! spin-down.
//!
//! Model: `dω/dt = −d·ω + γ(φ) − c·sign(ω)` (`c`: pivot friction, which
//! also holds the flap still in its lower half where `|γ| ≤ c`, i.e. within `asin(c·2L/(3g))`
//! of hanging: 6.5° with the defaults), with the gravity term of a uniform plate
//! of length `L` hinged at one edge, `γ(φ) = (3/(2L))·((along(φ) × g)·a)`
//! (`= −(3g/(2L))·sin φ` for vertical gravity; independent of the plate's
//! inertia, which only sets how hard a ball can spin it). Per tick the
//! gravity term is applied to `ω` at the start (semi-implicit Euler), then
//! the friction, then the damping is integrated exactly over the segment: the per-tick advance
//! is `ω·(1 − e^{−d·dt})/d`. Without gravity the flap turns exactly `ω₀/d`
//! in total (geometric series); with gravity, a fast spin turns `≈ ω₀/d`
//! (the gravity torque averages out over a revolution: `ω₀/d` is the
//! high-speed limit) until it can no longer go over the top
//! (`ω² < 4·3g/(2L)` at the bottom, ≈ 46 rad/s for 28 mm; friction lowers
//! the total by a term that grows only like `ln ω₀`), then it swings and
//! settles hanging (`φ ≡ 0 mod 2π`), ready for the next ball. Within a
//! tick the flap moves at the constant mean rate of the segment (the pose
//! is linear in `t`, as the seam asks); an impulse at `t` changes the
//! instantaneous `ω` by `((p − c) × J)·a / I` and re-predicts the rest of the
//! tick. A switch pulse is counted every time the flap passes a horizontal
//! position (`φ = π/2 + kπ`): one pulse per 180° of rotation.
//!
//! Rest: an angular speed below `REST_OMEGA` is snapped to exactly zero only
//! where the flap can rest, i.e. in its lower half (`cos φ > 0`, where
//! gravity restores it or stiction holds it) or where gravity exerts no
//! torque at all (no gravity, or an exact equilibrium). In the upper half
//! the tiny speed is kept: near the top the per-tick gravity kick
//! `|γ(φ)|·dt` is itself smaller than `REST_OMEGA`, so snapping there would
//! freeze the flap upside down; kept, the speed grows until the flap falls
//! over and settles hanging.
//!
//! # Prediction for a ball (paper, checked in `tests/mech_spinner_fidelity.rs`)
//!
//! With the defaults (pivot 42 mm, flap 28 mm, `I` 8e-7 kg·m²) a steel ball
//! (`M` 80 g, centre 13.5 mm up) meets the hanging flap at its free edge,
//! `ρ` = 28 mm from the pivot, where the flap's effective mass is
//! `m_e = I/ρ²` = 1.02 g. A one-shot steel-on-steel impact (`e` 0.60)
//! leaves the ball `(M − e·m_e)/(M + m_e)` = 0.980 of its speed (measured
//! 0.9799) and spins the flap at `(1 + e)·M/(M + m_e)·v/ρ` = 56.4·`v`
//! rad/s (measured 55.9·`v`: friction and damping act over the rest of the
//! impact tick). The ball loses the flap's `½·I·ω²` plus the contact's
//! `½·μ_r·(1 − e²)·v²` (`μ_r` the reduced mass; within 6 %), and the
//! angular momentum about the axis balances to 1.5e-5. Without gravity
//! the spin-down is `ω(t) = (ω₀ + c/d)·e^{−d·t} − c/d` until
//! `t* = ln(1 + d·ω₀/c)/d`; the per-tick scheme stays within `c·dt` of it
//! (rotation within 0.3 %). The spin count then follows from the impact
//! `ω₀`: 6, 12, 18, 34 and 50 pulses for a ball at 1, 1.5, 2, 3 and 4 m/s
//! on a 6.5° table (the later pushes of the passing ball add 0–2 to the
//! first impact's spin-down).
//!
//! For comparison, the air drag of a 40 × 28 mm plate spinning about its
//! edge is quadratic, `τ = ρ_air·C_d·w·L⁴·ω²/8` = 4.4e-9·`ω²` N·m
//! (`C_d` ≈ 1.2): 55 rad/s² at 100 rad/s and 220 at 200 rad/s for this
//! `I`, against the model's `d·ω + c` = 140 and 220 rad/s². The model's
//! linear law is of the same size over the speeds a ball gives the flap
//! (1–4 m/s: 55–225 rad/s); a different `I` or bearing would need a
//! measured flap (mass and spin-down), which this model does not have.

use glam::Vec3;

use super::geom::OBox;
use crate::ball::BodyPoint;

/// Below this angular speed (rad/s) the flap is at rest, provided it is at
/// a valid rest point (see [`Spinner::rests`]): its lower half, or an angle
/// with no gravity torque. The upper half is excluded because the gravity
/// kick per tick near the top (`|γ|·dt`, below `REST_OMEGA` for
/// `|sin φ| ≲ 1.9e-4` with the defaults) is smaller than this threshold, so
/// a snap there would park the flap upside down.
const REST_OMEGA: f32 = 1.0e-4;

#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Spinner {
    /// Pivot (centre of the axis).
    pub pivot: Vec3,
    /// Direction balls pass through (flap normal at rest, horizontal).
    pub dir: Vec3,
    /// Rotation axis `a = −(z × dir)`: positive `ω` swings the free edge
    /// toward `dir`.
    pub axis: Vec3,
    pub width: f32,
    pub flap: f32,
    pub thickness: f32,
    pub inertia: f32,
    pub damping: f32,
    /// Pivot friction (rad/s², Coulomb, with stiction).
    pub friction: f32,
    /// Gravity (m/s², solver frame) for the restoring torque.
    pub gravity: Vec3,
    /// Committed angle (unwrapped, rad) and angular velocity.
    pub angle: f32,
    pub omega: f32,
    /// Pulses counted so far.
    pub pulses: u64,
    /// A pulse happened in the last committed tick.
    pub pulsed: bool,
    /// Horizontal crossings of the segments completed so far this tick.
    tick_crossings: u64,
    // Segment: start time, angle and instantaneous ω at the start, mean rate.
    seg_t: f32,
    seg_angle: f32,
    seg_omega: f32,
    seg_rate: f32,
    /// d(mean rate)/d(ω at the segment start) for the rest of the tick.
    seg_gain: f32,
    dt: f32,
}

/// `(1 − e^{−d·τ}) / (d·τ)` and `e^{−d·τ}`.
fn decay(d: f32, tau: f32) -> (f32, f32) {
    if tau.is_nan() || tau <= 0.0 {
        return (1.0, 1.0);
    }
    let x = d * tau;
    let e = libm::expf(-x);
    let gain = if x > 1.0e-4 {
        (1.0 - e) / x
    } else {
        1.0 - 0.5 * x
    };
    (gain, e)
}

impl Spinner {
    pub fn new(pivot: Vec3, dir: Vec3) -> Self {
        Self {
            pivot,
            dir,
            axis: -Vec3::Z.cross(dir),
            width: 0.04,
            flap: 0.028,
            thickness: 0.002,
            inertia: 1.0e-6,
            damping: 1.0,
            friction: 0.0,
            gravity: Vec3::new(0.0, 0.0, -9.81),
            angle: 0.0,
            omega: 0.0,
            pulses: 0,
            pulsed: false,
            tick_crossings: 0,
            seg_t: 0.0,
            seg_angle: 0.0,
            seg_omega: 0.0,
            seg_rate: 0.0,
            seg_gain: 1.0,
            dt: 0.0,
        }
    }

    /// Whether a flap at angle `phi` may be snapped to rest: in its lower
    /// half (`cos φ > 0`: gravity restores it, so a zero `ω` is at worst a
    /// one-tick pause before the next kick, or stiction holds it), or where
    /// gravity exerts no torque at all.
    fn rests(&self, phi: f32) -> bool {
        libm::cosf(phi) > 0.0 || self.gravity_alpha(phi) == 0.0
    }

    /// `ω` after the rest snap at angle `phi`: non-finite becomes 0; below
    /// `REST_OMEGA` becomes 0 only where the flap [`rests`](Self::rests).
    fn snap(&self, phi: f32, omega: f32) -> f32 {
        if !omega.is_finite() || (omega.abs() < REST_OMEGA && self.rests(phi)) {
            0.0
        } else {
            omega
        }
    }

    fn start_segment(&mut self, t: f32, angle: f32, omega: f32) {
        let omega = self.snap(angle, omega);
        let (gain, _) = decay(self.damping, self.dt - t);
        self.seg_t = t;
        self.seg_angle = angle;
        self.seg_omega = omega;
        self.seg_gain = gain;
        self.seg_rate = omega * gain;
    }

    /// Angular acceleration (rad/s²) from gravity at angle `phi`.
    pub fn gravity_alpha(&self, phi: f32) -> f32 {
        1.5 / self.flap * self.along(phi).cross(self.gravity).dot(self.axis)
    }

    /// Horizontal crossings (`φ = π/2 + kπ`) between two angles.
    fn crossings(from: f32, to: f32) -> u64 {
        let k = |a: f32| libm::floorf((a - core::f32::consts::FRAC_PI_2) / core::f32::consts::PI);
        let n = (k(to) - k(from)).abs();
        if n.is_finite() { n as u64 } else { 0 }
    }

    pub fn begin_tick(&mut self, dt: f32) {
        self.dt = dt;
        self.tick_crossings = 0;
        let mut omega = self.omega + self.gravity_alpha(self.angle) * dt;
        // Pivot friction: decelerates by `friction·dt`, and holds a flap
        // whose gravity torque it can balance (stiction).
        let f = self.friction * dt;
        omega = if omega > f {
            omega - f
        } else if omega < -f {
            omega + f
        } else if libm::cosf(self.angle) > 0.0 {
            // Stiction holds a flap in its lower half only; near the
            // (unstable) upright position gravity takes it over.
            0.0
        } else {
            omega
        };
        self.start_segment(0.0, self.angle, omega);
    }

    pub fn end_tick(&mut self, dt: f32) {
        let after = self.angle_at(dt);
        let (_, e) = decay(self.damping, dt - self.seg_t);
        self.angle = after;
        self.omega = self.snap(after, self.seg_omega * e);
        // Horizontal crossings (φ = π/2 + kπ ⇔ floor((φ − π/2)/π) changes),
        // per motion segment: an impulse can reverse the flap within the
        // tick, so the endpoints alone could miss crossings.
        let n = self
            .tick_crossings
            .saturating_add(Self::crossings(self.seg_angle, after));
        self.tick_crossings = 0;
        self.pulsed = n > 0;
        self.pulses = self.pulses.saturating_add(n);
        self.dt = dt;
        self.start_segment(dt, self.angle, self.omega);
        self.seg_t = 0.0;
    }

    pub fn angle_at(&self, t: f32) -> f32 {
        self.seg_angle + self.seg_rate * (t - self.seg_t)
    }

    /// Unit vector from the pivot along the flap at angle `phi`.
    fn along(&self, phi: f32) -> Vec3 {
        self.dir * libm::sinf(phi) - Vec3::Z * libm::cosf(phi)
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

    pub fn velocity(&self, point: Vec3) -> Vec3 {
        self.axis.cross(point - self.pivot) * self.seg_rate
    }

    pub fn reach(&self) -> f32 {
        let h = 0.5 * self.width;
        libm::sqrtf(self.flap * self.flap + h * h) + self.thickness
    }

    pub fn swept_bounds(&self) -> (Vec3, Vec3) {
        let r = Vec3::splat(self.reach());
        (self.pivot - r, self.pivot + r)
    }

    pub fn max_surface_speed(&self) -> f32 {
        self.seg_rate.abs() * self.reach()
    }

    pub fn inverse_mass(&self, point: Vec3, direction: Vec3) -> f32 {
        let arm = (point - self.pivot).cross(direction).dot(self.axis);
        arm * arm / self.inertia * self.seg_gain
    }

    pub fn apply_impulse(&mut self, t: f32, point: Vec3, impulse: Vec3) {
        let l = (point - self.pivot).cross(impulse).dot(self.axis);
        let (_, e) = decay(self.damping, t - self.seg_t);
        let omega = self.seg_omega * e + l / self.inertia;
        let angle = self.angle_at(t);
        // The segment so far is complete: count its crossings.
        self.tick_crossings = self
            .tick_crossings
            .saturating_add(Self::crossings(self.seg_angle, angle));
        self.start_segment(t, angle, omega);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pin_core::fmath::min_f32;

    fn flap() -> Spinner {
        let mut s = Spinner::new(Vec3::new(0.0, 0.0, 0.042), Vec3::Y);
        s.damping = 0.8;
        s.inertia = 8e-7;
        s
    }

    #[test]
    fn exponential_spin_down_total_angle() {
        for (w0, d) in [(30.0f32, 0.8f32), (100.0, 2.0), (5.0, 0.3)] {
            let mut s = flap();
            s.damping = d;
            s.gravity = Vec3::ZERO;
            s.omega = w0;
            for _ in 0..200_000 {
                s.begin_tick(1e-3);
                s.end_tick(1e-3);
                if s.omega == 0.0 {
                    break;
                }
            }
            let total = s.angle;
            let analytic = w0 / d;
            assert!(
                (total - analytic).abs() / analytic < 1e-3,
                "{total} vs {analytic}"
            );
            let expected = (total / core::f32::consts::PI).floor() as i64;
            assert!((s.pulses as i64 - expected).abs() <= 1);
        }
    }

    #[test]
    fn reversal_within_a_tick_counts_both_crossings() {
        let mut s = flap();
        s.gravity = Vec3::ZERO;
        s.damping = 0.0;
        s.friction = 0.0;
        s.angle = core::f32::consts::FRAC_PI_2 - 0.01;
        s.omega = 40.0;
        s.begin_tick(1e-3);
        // Halfway through the flap is 0.01 rad past horizontal; reverse it.
        let t = 5e-4;
        let r = s.along(s.angle_at(t)) * s.flap;
        let impulse = s.axis.cross(r) * (-80.0 * s.inertia / r.length_squared());
        s.apply_impulse(t, s.pivot + r, impulse);
        assert!((s.seg_rate + 40.0).abs() < 1e-2, "{}", s.seg_rate);
        s.end_tick(1e-3);
        assert!((s.angle - (core::f32::consts::FRAC_PI_2 - 0.01)).abs() < 1e-4);
        assert_eq!(s.pulses, 2);
        assert!(s.pulsed);
    }

    #[test]
    fn geometry_and_impulse() {
        let mut s = flap();
        s.begin_tick(1e-3);
        // Hanging: bottom edge below the pivot.
        let b = s.body_box(0.0);
        assert!((b.center - Vec3::new(0.0, 0.0, 0.028)).length() < 1e-6);
        // A push along +dir at the bottom spins it positive.
        let p = Vec3::new(0.0, -0.001, 0.02);
        s.apply_impulse(5e-4, p, Vec3::Y * 1e-4);
        assert!(s.seg_rate > 0.0);
        assert!(s.velocity(p).y > 0.0);
        assert!(s.inverse_mass(p, Vec3::Y) > 0.0);
        assert!(s.max_surface_speed() > 0.0);
        s.end_tick(1e-3);
        assert!(s.omega > 0.0 && s.angle > 0.0);
        let (lo, hi) = s.swept_bounds();
        assert!(lo.z < 0.015 && hi.z > 0.07);
        // A quarter turn later the flap is horizontal: its normal is vertical.
        s.angle = core::f32::consts::FRAC_PI_2;
        s.omega = 0.0;
        s.begin_tick(1e-3);
        let b = s.body_box(0.0);
        assert!(b.axes[2].z.abs() > 0.999);
        assert_eq!(decay(1.0, 0.0), (1.0, 1.0));
        assert!((decay(1e-9, 1e-3).0 - 1.0).abs() < 1e-6);
    }

    /// Distance (rad) from hanging, `φ` taken mod 2π.
    fn from_hanging(phi: f32) -> f32 {
        let a = phi.rem_euclid(core::f32::consts::TAU);
        min_f32(a, core::f32::consts::TAU - a)
    }

    #[test]
    fn upper_half_rest_falls_to_hanging() {
        use core::f32::consts::PI;
        let hold = libm::asinf(60.0 * 2.0 * 0.028 / (3.0 * 9.81)) + 0.02;
        for phi0 in [PI - 1e-4, PI + 1e-4, 3.0 * PI - 2e-5] {
            let mut s = flap();
            s.friction = 60.0;
            s.damping = 0.8;
            s.angle = phi0;
            s.omega = 0.0;
            let mut settled = None;
            for i in 0..8000 {
                s.begin_tick(1e-3);
                s.end_tick(1e-3);
                if settled.is_none() && s.omega == 0.0 && from_hanging(s.angle) <= hold {
                    settled = Some(i + 1);
                }
                if s.omega != 0.0 {
                    settled = None;
                }
            }
            assert_eq!(s.omega, 0.0, "φ0 {phi0}: still moving at {} rad", s.angle);
            assert!(
                from_hanging(s.angle) <= hold,
                "φ0 {phi0}: parked {} rad from hanging (ticks to settle {settled:?})",
                from_hanging(s.angle)
            );
            println!(
                "φ0 {phi0}: settled after {settled:?} ticks at {} rad from hanging",
                from_hanging(s.angle)
            );
        }
    }

    #[test]
    fn free_flap_still_rests_anywhere() {
        let mut s = flap();
        s.gravity = Vec3::ZERO;
        s.friction = 0.0;
        s.angle = core::f32::consts::PI;
        s.omega = 5e-5;
        s.begin_tick(1e-3);
        s.end_tick(1e-3);
        assert_eq!(s.omega, 0.0);
        assert!(
            (s.angle - core::f32::consts::PI).abs() <= 1e-6,
            "{}",
            s.angle
        );
    }
}
