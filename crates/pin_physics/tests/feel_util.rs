//! Shared rig of the KP-007 feel tests (`feel_*.rs`, REQ-FEEL-001): the
//! cradled full shot and the unloaded stroke time, measured for any flipper
//! parameters. Included with `#[path]`; an empty test crate on its own.
//!
//! Measurement definitions (DECISIONS "#87 KP-007 — Measurement
//! definitions"):
//!
//! * Rig: the left lower flipper of `flipper_util.rs` (76 mm straight bat,
//!   base radius 11 mm, tip radius 6.5 mm, rest −30°, sweep +50°, EOS at
//!   0.92 of the sweep) on the 6.5° playfield, standard steel ball (27 mm).
//!   The right flipper is the mirror (rest 210°, sweep −50°).
//! * Cradled full shot at contact fraction `f`: the ball rests on the
//!   playfield touching the lowered bat's upper side, its centre at
//!   `f · 76 mm` from the pivot along the bat axis; the flipper is
//!   energised at tick 1 and held; the exit speed is the largest ball speed
//!   in the 80 ticks after energising.
//! * Stroke time: the button closes before tick 1; the stroke time is the
//!   1-based index of the first tick at whose end the EOS switch has
//!   opened, in ms (1 ms ticks), unloaded.
#![allow(dead_code)]

#[path = "flipper_util.rs"]
mod util;

pub use util::*;

use glam::Vec3;
use pin_core::FlipperConfig;
use pin_core::fmath::max_f32;
use pin_core::schema::PhysicsParams;
use pin_physics::flipper::{FlipperSet, FlipperTuning};

/// Contact fractions of the acceptance measure (REQ-FEEL-001).
pub const FRACTIONS: [f32; 4] = [0.35, 0.50, 0.70, 0.85];
/// Ticks after energising over which the exit speed is taken.
pub const SHOT_TICKS: u32 = 80;
/// Gap left between ball and bat at placement (metres): touching, without
/// an initial overlap.
pub const PLACE_GAP_M: f32 = 2.0e-5;

/// Which flipper of the mirror pair.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Side {
    /// Left lower flipper (rest −30°, sweep +50°).
    Left,
    /// Its mirror (rest 210°, sweep −50°).
    Right,
}

/// Flipper parameters of one candidate: everything the search may vary.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Candidate {
    /// `flipper_power_torque`, N·m.
    pub power_torque: f32,
    /// `flipper_inertia`, kg·m².
    pub inertia: f32,
    /// `flipper_coil_rise_ms`.
    pub rise_ms: f32,
    /// `flipper_coil_fall_ms`.
    pub fall_ms: f32,
    /// `flipper_rubber_restitution` (steel–rubber pair by default).
    pub rubber_restitution: f32,
    /// `flipper_rubber_damping`.
    pub rubber_damping: f32,
    /// `flipper_hold_torque`, N·m.
    pub hold_torque: f32,
    /// `flipper_return_spring_torque`, N·m.
    pub spring_torque: f32,
    /// `flipper_stop_restitution`.
    pub stop_restitution: f32,
}

impl Candidate {
    /// The candidate the resolved parameters describe.
    pub fn from_params(p: &PhysicsParams) -> Self {
        Self {
            power_torque: p.flipper_power_torque,
            inertia: p.flipper_inertia,
            rise_ms: p.flipper_coil_rise_ms,
            fall_ms: p.flipper_coil_fall_ms,
            rubber_restitution: p.flipper_rubber_restitution,
            rubber_damping: p.flipper_rubber_damping,
            hold_torque: p.flipper_hold_torque,
            spring_torque: p.flipper_return_spring_torque,
            stop_restitution: p.flipper_stop_restitution,
        }
    }

    /// The shipped defaults (`physics_defaults.toml`).
    pub fn shipped() -> Self {
        Self::from_params(&pin_core::PhysicsDefaults::builtin().resolve(None))
    }

    /// The resolved parameters with this candidate's flipper values.
    pub fn params(&self) -> PhysicsParams {
        let mut p = pin_core::PhysicsDefaults::builtin().resolve(None);
        p.flipper_power_torque = self.power_torque;
        p.flipper_inertia = self.inertia;
        p.flipper_coil_rise_ms = self.rise_ms;
        p.flipper_coil_fall_ms = self.fall_ms;
        p.flipper_rubber_restitution = self.rubber_restitution;
        p.flipper_rubber_damping = self.rubber_damping;
        p.flipper_hold_torque = self.hold_torque;
        p.flipper_return_spring_torque = self.spring_torque;
        p.flipper_stop_restitution = self.stop_restitution;
        p
    }

    /// The tuning the table loader builds from these parameters.
    pub fn tuning(&self) -> FlipperTuning {
        FlipperTuning::from_params(&self.params())
    }

    /// `config` with this candidate's per-flipper values.
    pub fn apply(&self, mut config: FlipperConfig) -> FlipperConfig {
        config.power_torque_nm = self.power_torque;
        config.inertia_kg_m2 = self.inertia;
        config.rubber_restitution = self.rubber_restitution;
        config.rubber_damping = self.rubber_damping;
        config.hold_torque_nm = self.hold_torque;
        config.return_spring_torque_nm = self.spring_torque;
        config.stop_restitution = self.stop_restitution;
        config
    }

    /// The flipper of `side` (pivot at the origin) with this candidate.
    pub fn config(&self, side: Side) -> FlipperConfig {
        self.apply(match side {
            Side::Left => left_config(0, [0.0; 3]),
            Side::Right => right_config(1, [0.0; 3]),
        })
    }
}

/// A rig with one flipper of `side` built the way the table loader builds
/// it (`FlipperSet::with_tuning` with the candidate's tuning).
pub fn candidate_rig(c: &Candidate, side: Side) -> Rig {
    let mut rig = Rig::new(&[c.config(side)]);
    rig.flippers = FlipperSet::with_tuning(&[c.config(side)], c.tuning()).expect("valid flipper");
    rig
}

/// Cradled full shot at contact fraction `fraction` (see the module
/// documentation): the exit speed, m/s.
pub fn cradle_shot(c: &Candidate, side: Side, fraction: f32) -> f32 {
    let mut rig = candidate_rig(c, side);
    let id = rig.flippers.id_of(0).expect("one flipper");
    let (rest, sign) = match side {
        Side::Left => (-30.0, 1.0),
        Side::Right => (210.0, -1.0),
    };
    let dir = bat_dir(rest);
    // Upper side of the bat: the left bat's normal turned toward +y; the
    // right one is its mirror image.
    let n = v(-dir.y, dir.x, 0.0) * sign;
    let radius = 0.011 + (0.0065 - 0.011) * fraction;
    let centre = dir * (BAT_LEN * fraction) + n * (radius + BALL_R + PLACE_GAP_M);
    let h = rig.add_ball(centre + v(0.0, 0.0, BALL_R), Vec3::ZERO);
    rig.flippers.set_energised(id, true);
    let mut exit = 0.0f32;
    for _ in 0..SHOT_TICKS {
        rig.step();
        exit = max_f32(exit, rig.ball(h).velocity.length());
    }
    exit
}

/// Unloaded stroke time (rest → EOS open), ms; 0 if the EOS never opens
/// within 200 ms.
pub fn stroke_ms(c: &Candidate, side: Side) -> u32 {
    let mut set = FlipperSet::with_tuning(&[c.config(side)], c.tuning()).expect("valid flipper");
    let id = set.id_of(0).expect("one flipper");
    set.set_energised(id, true);
    for t in 1..=200u32 {
        set.advance(DT);
        if !set.eos_closed(id) {
            return t;
        }
    }
    0
}

/// The four cradled-shot exit speeds at [`FRACTIONS`].
pub fn cradle_speeds(c: &Candidate, side: Side) -> [f32; 4] {
    FRACTIONS.map(|f| cradle_shot(c, side, f))
}
