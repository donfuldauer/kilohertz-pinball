//! Helpers of the KP-007 (#87) independent spec tests (REQ-FEEL-001,
//! REQ-FEEL-002), included with `#[path]` next to `spec_2_3_common.rs`
//! (`mod common;` must be declared by the including test file).
//!
//! Written black-box from the #87 brief: only public API
//! (`PhysicsDefaults`, `FlipperSet`, `FlipperTuning`, `BallSolver`,
//! `MovingBodies::closest_point`). The rig is the brief's: left lower
//! flipper, 76 mm straight bat (base radius 11 mm, tip 6.5 mm), rest −30°,
//! sweep +50°, EOS at 0.92 of the sweep, shipped parameters, 6.5° pitch,
//! standard steel ball; the right flipper is the mirror (rest 210°, sweep
//! −50°).
#![allow(dead_code)]

use crate::common::{self, DT, L, R, Scene};
use glam::{Quat, Vec3};
use pin_core::ids::FlipperId;
use pin_core::schema::physics::{PhysicsOverrides, PhysicsParams};
use pin_core::{FlipperConfig, PhysicsDefaults};
use pin_physics::ball::MovingBodies;
use pin_physics::flipper::{FlipperSet, FlipperTuning};

/// Contact fractions of the Appendix C cradled-shot window check.
pub const CONTACT_FRACTIONS: [f32; 4] = [0.35, 0.50, 0.70, 0.85];
/// Ticks after energising over which the exit speed (maximum ball speed)
/// of a cradled shot is taken.
pub const SHOT_TICKS: u32 = 80;
/// Ticks an unloaded stroke may take before the rig gives up.
pub const STROKE_LIMIT: u32 = 400;

/// The shipped parameters (`physics_defaults.toml`, no overrides).
pub fn shipped() -> PhysicsParams {
    PhysicsDefaults::builtin().resolve(None)
}

/// The shipped parameters with the coil rise and/or fall overridden (ms).
pub fn with_coil(rise_ms: Option<f32>, fall_ms: Option<f32>) -> PhysicsParams {
    let o = PhysicsOverrides {
        flipper_coil_rise_ms: rise_ms,
        flipper_coil_fall_ms: fall_ms,
        ..Default::default()
    };
    PhysicsDefaults::builtin().resolve(Some(&o))
}

/// Left lower flipper of the rig at `base_mm`.
pub fn left_cfg(base_mm: [f32; 3]) -> FlipperConfig {
    common::config(0, base_mm, Vec3::Z, -30.0, 50.0)
}

/// Mirrored right lower flipper of the rig at `base_mm`.
pub fn right_cfg(base_mm: [f32; 3]) -> FlipperConfig {
    common::config(0, base_mm, Vec3::Z, 210.0, -50.0)
}

/// A flipper set of `cfgs` with `tuning`; panics on a rejection.
pub fn set_with(cfgs: &[FlipperConfig], tuning: FlipperTuning) -> FlipperSet {
    match FlipperSet::with_tuning(cfgs, tuning) {
        Ok(s) => s,
        Err(e) => panic!("FlipperSet::with_tuning rejected {tuning:?}: {e:?}"),
    }
}

/// Result of one unloaded stroke.
#[derive(Clone, Debug, PartialEq)]
pub struct Stroke {
    /// 1-based index of the first tick at whose end the EOS switch is
    /// open (ms at 1 kHz); `None` when it never opened within
    /// [`STROKE_LIMIT`] ticks.
    pub ticks: Option<u32>,
    /// Per tick: the exact bits of (angle °, ω rad/s) of every flipper.
    pub trace: Vec<(u32, u32)>,
}

/// Unloaded stroke time of flipper 0 of a set built from `cfgs` with
/// `tuning`: every flipper is energised before tick 1 (no ball), then the
/// set runs alone (`step_tick` + `advance(1 ms)`). The trace covers
/// `STROKE_LIMIT` ticks, so two runs compare bit for bit.
pub fn unloaded_stroke(cfgs: &[FlipperConfig], tuning: FlipperTuning) -> Stroke {
    let mut set = set_with(cfgs, tuning);
    let id = cfgs[0].id;
    assert!(set.eos_closed(id), "EOS switch closed at rest");
    for c in cfgs {
        set.set_energised(c.id, true);
    }
    let mut ticks = None;
    let mut trace = Vec::with_capacity(STROKE_LIMIT as usize * cfgs.len());
    for k in 1..=STROKE_LIMIT {
        set.step_tick(u64::from(k - 1));
        set.advance(DT);
        for c in cfgs {
            trace.push((
                set.angle_deg(c.id).to_bits(),
                set.angular_velocity(c.id).to_bits(),
            ));
        }
        if ticks.is_none() && !set.eos_closed(id) {
            ticks = Some(k);
        }
    }
    Stroke { ticks, trace }
}

/// Unloaded stroke time (ticks = ms) of the left rig flipper with `params`'
/// coil constants (`FlipperTuning::from_params`).
pub fn left_stroke_ms(params: &PhysicsParams) -> Option<u32> {
    unloaded_stroke(
        &[left_cfg([0.0, 0.0, 0.0])],
        FlipperTuning::from_params(params),
    )
    .ticks
}

/// Unit vector in the playfield plane on the side the bat sweeps toward
/// (the "upper", hitting side of a lowered bat).
pub fn sweep_side(set: &FlipperSet, cfg: &FlipperConfig) -> Vec3 {
    let e = set.bat_direction(cfg.id).expect("bat direction");
    let n = Vec3::from_array(cfg.surface_normal).normalize();
    n.cross(e).normalize() * cfg.sweep_angle_deg.signum()
}

/// Ball centre (z = R, on the playfield) whose projection on the bat axis
/// is `along_m` from the pivot, on side `side` of the bat, with its
/// surface `gap` away from the bat (bisection on
/// `MovingBodies::closest_point`).
pub fn touching_position(
    set: &FlipperSet,
    cfg: &FlipperConfig,
    along_m: f32,
    side: Vec3,
    gap: f32,
) -> Vec3 {
    let pivot = set.pivot_m(cfg.id).expect("pivot");
    let e = set.bat_direction(cfg.id).expect("bat direction");
    let mut a = pivot + e * along_m;
    a.z = R;
    let dist = |d: f32| {
        set.closest_point(0, 0.0, a + side * d)
            .map_or(f32::INFINITY, |p| p.distance)
            - R
    };
    let (mut lo, mut hi) = (0.0f32, 0.25f32);
    assert!(dist(hi) > gap, "far point is clear of the bat");
    for _ in 0..60 {
        let mid = 0.5 * (lo + hi);
        if dist(mid) > gap {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    a + side * hi
}

/// A scene with the 6.5° pitched playfield and the one flipper `cfg`,
/// after one empty tick (flipper at rest).
pub fn deck_scene(cfg: &FlipperConfig, tuning: FlipperTuning) -> Scene {
    let rot = Quat::IDENTITY;
    let mut s = Scene::new(
        common::table_world(rot),
        common::table_gravity(rot),
        std::slice::from_ref(cfg),
    );
    s.set = set_with(std::slice::from_ref(cfg), tuning);
    s.advance();
    s
}

/// Exit speed (m/s) of a cradled full shot at contact fraction `f`: the
/// ball at rest on the playfield touching the lowered bat's upper side,
/// centre `f·76 mm` from the pivot along the bat axis; the flipper
/// energised at tick 1 and held; the maximum ball speed over the
/// [`SHOT_TICKS`] ticks after energising.
pub fn cradled_exit_speed(cfg: &FlipperConfig, f: f32) -> f32 {
    let mut s = deck_scene(cfg, FlipperTuning::default());
    let side = sweep_side(&s.set, cfg);
    let p = touching_position(&s.set, cfg, f * L, side, 1.0e-5);
    let h = s
        .solver
        .add_ball(common::ball(p, Vec3::ZERO))
        .expect("ball added");
    s.set.set_energised(cfg.id, true);
    let mut vmax = 0.0f32;
    for _ in 0..SHOT_TICKS {
        s.advance();
        let b = s.ball(h);
        assert!(b.velocity.is_finite(), "ball velocity finite");
        vmax = pin_core::fmath::max_f32(vmax, b.velocity.length());
    }
    vmax
}

/// The flipper id of the rig's single flipper.
pub const FID: FlipperId = FlipperId(0);
