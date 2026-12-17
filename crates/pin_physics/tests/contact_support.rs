//! A ball rolling along a powered bat should be carried smoothly through
//! the stroke. Compare the 1 kHz simulation to a time-refined trajectory,
//! including the same rubber, gravity, pull curve and switch position.

#[path = "flipper_util.rs"]
mod util;

use glam::Vec3;
use pin_core::PhysicsDefaults;
use pin_physics::ball::{
    Ball, BallSolver, BallSolverConfig, Geometry, MAX_BODY_SOLVES_PER_BALL, MovingBodies,
};
use util::{
    BALL_R, BAT_LEN, DT, LEFT, Rig, STEEL, bat_dir, left_config, pitched_gravity, profiles,
};

#[derive(Debug)]
struct Shot {
    x_mm: f32,
    speed: f32,
    degrees: f32,
    solves: u32,
}

/// A steel sphere initially rolling without slip against both the playfield
/// and a tapered rubber face. The tangential spin rolls on the playfield,
/// the vertical component rolls along the bat.
fn rolling(frac: f32) -> Ball {
    let taper = 0.0045 / BAT_LEN;
    let d = bat_dir(-30.0);
    let n = d * taper + Vec3::Z.cross(d) * libm::sqrtf(1.0 - taper * taper);
    let p = d * (BAT_LEN * frac) + n * (0.011 - 0.0045 * frac + BALL_R);
    let mut b = Ball::new(STEEL, p + Vec3::Z * BALL_R);
    b.velocity = n.cross(Vec3::Z) * 0.16;
    b.angular_velocity = (Vec3::Z.cross(b.velocity) - 0.16 * Vec3::Z) / BALL_R;
    b
}

fn launch(frac: f32, rate: u32) -> Shot {
    let mut rig = Rig::new(&[left_config(0, [0.0; 3])]);
    let g = pitched_gravity(6.5);
    if rate > 1 {
        // Force the reference to use ordinary uniform time steps. It
        // cannot use the solver's supported-body refinement.
        let mut cfg = BallSolverConfig::from_defaults(&PhysicsDefaults::builtin());
        cfg.gravity = g;
        cfg.max_substeps = 1;
        rig.solver = BallSolver::new(cfg, &profiles());
    }
    let initial = rolling(frac);
    let h = rig.solver.add_ball(initial).unwrap();
    rig.flippers.set_energised(LEFT, true);
    let geo = Geometry::new(&rig.world);
    let mut solves = 0;
    let energy = |b: Ball| {
        0.08 * (0.5 * b.velocity.length_squared()
            + 0.2 * BALL_R * BALL_R * b.angular_velocity.length_squared()
            - b.position.dot(g))
    };
    for _ in 0..(120 * rate) {
        let before = rig.ball(h).position;
        rig.events.clear();
        rig.solver.step_with_bodies(
            &geo,
            &mut [&mut rig.flippers],
            DT / rate as f32,
            &mut rig.events,
        );
        solves = solves.max(rig.solver.body_solves_last_step()[0]);
        let b = rig.ball(h);
        let gain = f64::from(energy(b) - energy(initial)) + rig.flippers.kinetic_energy_j(LEFT)
            - rig.flippers.drive_work_j(LEFT);
        assert!(gain < 1.0e-5, "unpowered gain {gain} J");
        // Interpolate the crossing. Comparing the first position above
        // the line would leave up to a whole tick's lateral travel error.
        if b.position.y >= 0.25 {
            let t = (0.25 - before.y) / (b.position.y - before.y);
            let x = before.x + (b.position.x - before.x) * t;
            return Shot {
                x_mm: x * 1000.0,
                speed: b.velocity.length(),
                degrees: libm::atan2f(b.velocity.y, b.velocity.x).to_degrees(),
                solves,
            };
        }
    }
    panic!("no arrival at contact fraction {frac} and rate {rate}")
}

#[test]
fn rolling_launch_converges_without_reversing_aim() {
    let mut last = f32::NEG_INFINITY;
    let mut worst = 0.0;
    let mut sum = 0.0;
    let mut max_solves = 0;
    for i in 0..49 {
        // Move the starting position by 0.266 mm along the bat.
        let f = 0.61 + i as f32 * 0.0035;
        let shot = launch(f, 1);
        let fine = launch(f, 32);
        let reference = launch(f, 64);
        // Check the reference itself to a fifth of a millimetre, then
        // demand sub-mm steering over the first 250 mm of travel, within
        // 0.2 degrees and 0.5% of the reference speed.
        assert!((fine.x_mm - reference.x_mm).abs() < 0.2);
        assert!(shot.x_mm > last, "aim reversed at {f}: {last} → {shot:?}");
        let err = (shot.x_mm - reference.x_mm).abs();
        worst = pin_core::fmath::max_f32(worst, err);
        sum += err;
        max_solves = max_solves.max(shot.solves);
        assert!((shot.degrees - reference.degrees).abs() < 0.2);
        assert!((shot.speed - reference.speed).abs() < 0.005 * reference.speed);
        last = shot.x_mm;
    }
    println!(
        "49 launches, lateral error {:.4} mm mean, {worst:.4} mm worst, peak {max_solves} body solves/tick",
        sum / 49.0
    );
    assert!(worst < 0.75 && sum / 49.0 < 0.3);
    assert!(max_solves < MAX_BODY_SOLVES_PER_BALL / 2);
}

#[test]
fn a_rebounding_ball_is_free_to_strike_the_returning_bat_again() {
    // Drop a rolling feed onto a releasing bat. On the second approach
    // the returning bat reaches its lower stop close to the ball. Counting
    // a fresh hit as a sustained support can eject it on the next tick.
    for release in 29..=32 {
        let mut rig = Rig::new(&[left_config(0, [151.0, 150.0, 0.0])]);
        rig.flippers.set_energised(LEFT, true);
        for _ in 0..101 {
            rig.flippers.advance(DT);
        }
        let mut b = Ball::new(STEEL, Vec3::new(193.0e-3, 240.0e-3, BALL_R));
        b.velocity = -1.2 * Vec3::Y;
        b.angular_velocity = Vec3::X * (1.2 / BALL_R);
        let h = rig.solver.add_ball(b).unwrap();
        let mut hits = 0;
        let mut airborne = false;
        for t in 1..=180 {
            if t == release {
                rig.flippers.set_energised(LEFT, false);
            }
            rig.step();
            let ball = rig.ball(h);
            let face = rig.flippers.closest_point(0, 0.0, ball.position).unwrap();
            let gap = face.distance - BALL_R;
            hits += rig.hits.len();
            airborne |= hits == 1 && gap > 0.005;
            if t >= 150 {
                assert!(gap.abs() < 0.0015, "release {release}, gap {gap} m");
                assert!(ball.velocity.length() < 0.3);
            }
        }
        assert!(airborne && hits >= 2, "release {release}, {hits} impacts");
    }
}
