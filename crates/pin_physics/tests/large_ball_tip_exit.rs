//! Black-box flipper-strike tests for balls of any size (SPEC §4 Subphase 2.8,
//! large balls; Subphase 2.3, no tunnelling), written from the brief alone.
//!
//! Invariant: the ball is never inside the bat (tick-end overlap within 5 % of
//! the radius), never crosses the bat from the struck side while it is within
//! the bat's length, and after a strike it either is still on the struck side
//! or has left past the tip heading toward the struck side. Past the tip the
//! sign of the side coordinate against the bat's infinite line is not a valid
//! check.

#[path = "flipper_util.rs"]
mod flip;
#[path = "ball_util.rs"]
mod util;

use glam::Vec3;
use pin_core::ids::ProfileId;
use pin_physics::ball::{Ball, BallSolver, MovingBodies};
use pin_physics::flipper::FlipperSet;
use pin_physics::world::StaticWorldBuilder;

// Include the late impulse on the 2 kg scaled steel ball under the
// weakest drive. Check overlap and crossing on every tick throughout.
const TICKS: u32 = 120;

struct Outcome {
    speed: f32,
    along: f32,
    side: f32,
    side_velocity: f32,
}

fn run_case(d: f32, torque: f32, fraction: f32, gap: f32) -> Result<Outcome, String> {
    let label = format!("(d={d}, torque={torque}, fraction={fraction}, gap={gap})");
    let mut profile = pin_core::profiles::builtin_profile("standard_steel")
        .expect("standard_steel profile")
        .clone();
    profile.diameter_m = d;
    profile.mass_kg = 0.080 * (d / 0.027).powi(3);
    let mut cfg = util::config();
    cfg.gravity = Vec3::ZERO;
    let solver = BallSolver::new(cfg, &[profile]);

    let mut c = flip::left_config(0, [0.0; 3]);
    c.power_torque_nm = torque;
    c.inertia_kg_m2 = 0.5e-4;
    let mut rig =
        flip::Rig::with_world(&[c.clone()], StaticWorldBuilder::new().build(), Vec3::ZERO);
    rig.solver = solver;
    rig.flippers = FlipperSet::new(&[c]).unwrap();

    let r = d / 2.0;
    let dir = flip::bat_dir(-30.0);
    let n = Vec3::Z.cross(dir);
    let bat_r = 0.011 + (0.0065 - 0.011) * fraction;
    let start = dir * (flip::BAT_LEN * fraction) + n * (bat_r + r + gap) + Vec3::new(0.0, 0.0, r);
    let h = rig
        .solver
        .add_ball(Ball::new(ProfileId(0), start))
        .expect("room for a ball");
    rig.flippers.set_energised(flip::LEFT, true);

    let pivot = rig.flippers.pivot_m(flip::LEFT).expect("pivot");
    let mut last = Outcome {
        speed: 0.0,
        along: 0.0,
        side: 0.0,
        side_velocity: 0.0,
    };
    for tick in 0..TICKS {
        rig.step();
        let b = rig.ball(h);
        let p = b.position - pivot;
        let bat = rig
            .flippers
            .bat_direction(flip::LEFT)
            .expect("bat direction");
        let perp = Vec3::Z.cross(bat);
        let (along, side) = (p.dot(bat), p.dot(perp));
        let cp = rig
            .flippers
            .closest_point(0, 0.0, b.position)
            .expect("closest point");
        if !(along.is_finite() && side.is_finite() && b.velocity.is_finite()) {
            return Err(format!("{label} tick {tick}: non-finite state"));
        }
        if cp.distance <= 0.95 * r {
            return Err(format!(
                "{label} tick {tick}: overlap, distance {} <= 0.95 r {} (along {along}, side {side}, v {:?})",
                cp.distance,
                0.95 * r,
                b.velocity
            ));
        }
        if along > 0.0 && along <= flip::BAT_LEN && side <= 0.0 {
            return Err(format!(
                "{label} tick {tick}: ball on the wrong side within the bat (along {along}, side {side}, dist {}, v {:?})",
                cp.distance, b.velocity
            ));
        }
        last = Outcome {
            speed: b.velocity.length(),
            along,
            side,
            side_velocity: b.velocity.dot(perp),
        };
    }
    Ok(last)
}

/// End-state check: struck, and on the struck side or leaving past the tip
/// toward it.
fn check_end(label: &str, o: &Outcome, require_struck: bool) -> Result<(), String> {
    if require_struck && o.speed <= 0.1 {
        return Err(format!("{label}: not struck, speed {}", o.speed));
    }
    let ok = if o.along <= flip::BAT_LEN {
        o.side > 0.0
    } else {
        o.side_velocity > 0.0
    };
    if ok {
        Ok(())
    } else {
        Err(format!(
            "{label}: bad end state along {} side {} side_velocity {}",
            o.along, o.side, o.side_velocity
        ))
    }
}

/// SPEC §4 2.8: the CI case. A weak flip on a 78 mm ball near the tip leaves
/// past the tip, toward the struck side.
#[test]
fn tip_exit_fixed_case() {
    let o = run_case(0.078_297_57, 2.507_387_9, 0.934_346_6, 0.0005).unwrap();
    assert!(o.speed.is_finite() && o.along.is_finite() && o.side.is_finite());
    assert!(o.speed > 0.1, "not struck: speed {}", o.speed);
    assert!(
        o.along > flip::BAT_LEN,
        "expected exit past the tip, along {}",
        o.along
    );
    assert!(
        o.side_velocity > 0.0,
        "not moving toward the struck side: {}",
        o.side_velocity
    );
}

/// SPEC §4 2.8, 2.3: deterministic sweep over sizes, torques, strike points
/// and gaps (375 cases).
#[test]
fn tip_exit_grid_any_size() {
    let mut failures = Vec::new();
    for d_mm in [15.88_f32, 27.0, 50.0, 70.0, 79.4] {
        for torque in [1.0_f32, 2.5, 5.0, 10.0, 15.0] {
            for fraction in [0.3_f32, 0.5, 0.7, 0.9, 0.95] {
                for gap in [0.0005_f32, 0.005, 0.01] {
                    let label =
                        format!("(d={d_mm} mm, torque={torque}, fraction={fraction}, gap={gap})");
                    let res = run_case(d_mm * 1.0e-3, torque, fraction, gap)
                        .and_then(|o| check_end(&label, &o, true));
                    if let Err(e) = res {
                        failures.push(e);
                    }
                }
            }
        }
    }
    assert!(
        failures.is_empty(),
        "{} failures:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// SPEC §4 2.3: a strong flip on mid-bat strikes keeps the ball on the struck
/// side (or leaving toward it) and never lets it cross the bat.
#[test]
fn strong_flip_stays_on_the_struck_side() {
    for d_mm in [15.88_f32, 27.0, 79.4] {
        for fraction in [0.3_f32, 0.6] {
            let label = format!("(d={d_mm} mm, torque=15, fraction={fraction}, gap=0.0005)");
            let o = run_case(d_mm * 1.0e-3, 15.0, fraction, 0.0005).unwrap();
            check_end(&label, &o, false).unwrap();
        }
    }
}
