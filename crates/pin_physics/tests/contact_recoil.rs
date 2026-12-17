//! Relative velocity at the actual point and time of a ball–flipper impact.
//! A centre-speed check can miss a rebound entirely cancelled by bat recoil.

#[path = "flipper_util.rs"]
mod util;

use glam::Vec3;
use pin_core::{Material, PhysicsDefaults};
use pin_physics::ball::{
    BODY_SKIN, Ball, BallEvent, BallEvents, BallSolver, BallSolverConfig, Geometry,
};
use pin_physics::flipper::{FlipperSet, FlipperTuning};
use pin_physics::world::StaticWorldBuilder;
use util::{BAT_LEN, DT, LEFT, STEEL, left_config, right_config};

const BASE: f32 = 0.011;
const TIP: f32 = 0.0065;
const TAPER: f32 = (BASE - TIP) / BAT_LEN;
// Reconstructing the impact time from a few mm of travel in f32 loses
// precision. Allow 0.05 mm/s in contact speed and 0.05 µm in distance.
const TOL: f32 = 5.0e-5;

fn turn(d: Vec3, angle: f32) -> Vec3 {
    d * libm::cosf(angle) + Vec3::Z.cross(d) * libm::sinf(angle)
}

fn face(d: Vec3, side: f32) -> Vec3 {
    d * TAPER + side * Vec3::Z.cross(d) * libm::sqrtf(1.0 - TAPER * TAPER)
}

/// Independent of the body's closest-point and cast queries. Infer the
/// break in the straight flight, then intersect the taper or rounded end.
fn impact(before: Ball, after: Ball, d0: Vec3, w: f32, r: f32, tip: bool) -> (Vec3, Vec3, f32) {
    let dv = after.velocity - before.velocity;
    let t = (before.position + after.velocity * DT - after.position).dot(dv) / dv.length_squared();
    let d = turn(d0, w * t);
    let centre = before.position + before.velocity * t;
    let (n, gap) = if tip {
        let offset = centre - Vec3::Z * centre.z - d * BAT_LEN;
        (offset.normalize(), offset.length() - TIP - r)
    } else {
        let n = face(d, w.signum());
        (n, centre.dot(n) - BASE - r)
    };
    assert!(gap.abs() <= BODY_SKIN + 5.0e-8, "gap {gap} m");
    (centre - n * (r + gap), n, t)
}

#[test]
fn moving_taper_and_tip_respect_restitution_recoil_spin_and_skid() {
    let defaults = PhysicsDefaults::builtin();
    let mu = defaults
        .material_pair(Material::Steel, Material::Rubber)
        .unwrap()
        .friction;
    let loss_speed = FlipperTuning::default().rubber_loss_speed_m_s;
    let mut cfg = BallSolverConfig::from_defaults(&defaults);
    // Isolate impulses. In particular, there is no external spin torque.
    cfg.gravity = Vec3::ZERO;
    cfg.rolling_resistance = 0.0;
    let world = StaticWorldBuilder::new().build();
    let geo = Geometry::new(&world);
    let mut stuck = 0;
    let mut sliding = 0;
    let mut limited = 0;
    let mut sum = 0.0;
    let mut worst = 0.0;
    let mut events = BallEvents::new();
    for c in [left_config(0, [0.0; 3]), right_config(0, [0.0; 3])] {
        let mut start = FlipperSet::new(std::slice::from_ref(&c)).unwrap();
        start.set_energised(LEFT, true);
        for _ in 0..17 {
            start.advance(DT);
        }
        // The same stroke without a ball includes this tick's drive work.
        let mut free = start.clone();
        free.advance(DT);
        let d0 = start.bat_direction(LEFT).unwrap();
        let w0 = free.angular_velocity(LEFT);
        for (m, r) in [(0.0165, 0.00794), (0.080, 0.0135), (0.145, 0.0165)] {
            let mut profile = pin_core::profiles::builtin_profile("standard_steel").unwrap();
            profile.mass_kg = m;
            profile.diameter_m = 2.0 * r;
            let mut solver = BallSolver::new(cfg.clone(), &[profile]);
            let energy = |b: Ball, w: f32| {
                0.5 * m
                    * (b.velocity.length_squared()
                        + 0.4 * r * r * b.angular_velocity.length_squared())
                    + 0.5 * c.inertia_kg_m2 * w * w
            };
            for desired in [0.0, 0.38 * DT, 0.86 * DT] {
                let d = turn(d0, w0 * desired);
                let side = w0.signum();
                // Contact fraction on the taper, then polar angles about
                // the tip centre. Use the same physical aim on both bats.
                for (frac, angle) in [
                    (0.25, 0.0f32),
                    (0.65, 0.0),
                    (1.0, 10.0),
                    (1.0, 30.0),
                    (1.0, 45.0),
                    (1.0, 60.0),
                    (1.0, 75.0),
                ] {
                    let tip = frac == 1.0;
                    let n = if tip {
                        turn(d, side * angle.to_radians())
                    } else {
                        face(d, side)
                    };
                    let tangent = Vec3::Z.cross(n);
                    let p =
                        d * (BAT_LEN * frac) + n * (BASE - (BASE - TIP) * frac) + Vec3::Z * 0.015;
                    for speed in [0.35, 1.25, 3.5, 8.0] {
                        for (skid, lift) in [
                            (-3.0, 0.0),
                            (-1.0, 1.0),
                            (0.0, 0.0),
                            (1.0, -0.7),
                            (3.0, 2.0),
                        ] {
                            let mut before = Ball::new(STEEL, p + r * n);
                            before.velocity = w0 * Vec3::Z.cross(p) - n * speed + tangent * 0.5;
                            before.position -= before.velocity * desired;
                            before.angular_velocity =
                                Vec3::Z * ((0.5 - skid) / r) + tangent * (lift / r) + n * 30.0;
                            let h = solver.add_ball(before).unwrap();
                            let mut bat = start.clone();
                            events.clear();
                            solver.step_with_bodies(&geo, &mut [&mut bat], DT, &mut events);
                            let after = solver.remove_ball(h).unwrap();
                            let [BallEvent::Impact { normal_speed, .. }] = events.as_slice() else {
                                panic!("expected one hit, got {:?}", events.as_slice());
                            };
                            let (point, normal, time) = impact(before, after, d0, w0, r, tip);
                            assert!((time - desired).abs() <= 1.1 * BODY_SKIN / speed);
                            let w = bat.angular_velocity(LEFT);
                            let relative = |b: Ball, rate: f32| {
                                b.velocity
                                    - b.angular_velocity.cross(normal * r)
                                    - rate * Vec3::Z.cross(point)
                            };
                            let u = -relative(before, w0).dot(normal);
                            assert!((u - normal_speed).abs() < TOL);
                            let out = relative(after, w);
                            let e =
                                c.rubber_restitution / (1.0 + c.rubber_damping * u / loss_speed);
                            let error = (out.dot(normal) - e * u).abs();
                            worst = pin_core::fmath::max_f32(worst, error);
                            sum += error;
                            // Reaction about the pivot and the ball's spin
                            // independently check both impulse components.
                            let dv = after.velocity - before.velocity;
                            assert!(
                                (m * point.cross(dv).z + c.inertia_kg_m2 * (w - w0)).abs() < 5.0e-8
                            );
                            let spin = 0.4 * r * (after.angular_velocity - before.angular_velocity);
                            assert!((spin + normal.cross(dv)).length() < TOL);
                            let gain = energy(after, w) - energy(before, w0);
                            assert!(gain <= 1.0e-6, "passive gain {gain} J");

                            let jn = dv.dot(normal);
                            let jt = dv - jn * normal;
                            let cone = mu * jn - jt.length();
                            assert!(jn > 0.0 && cone >= -TOL);
                            assert!(jn <= (1.0 + e) * u + TOL);
                            let slip = out - out.dot(normal) * normal;
                            // Away from the passive-work or fixed-surface
                            // impulse cap, either stick or slide at the
                            // Coulomb limit opposing the outgoing slip.
                            if jn + TOL >= (1.0 + e) * u || gain >= -1.0e-6 {
                                limited += 1;
                            } else if cone > TOL {
                                stuck += 1;
                                assert!(slip.length() < TOL);
                            } else {
                                sliding += 1;
                                assert!((slip + jt.normalize() * slip.length()).length() < TOL);
                            }
                        }
                    }
                }
            }
        }
    }
    let total = stuck + sliding + limited;
    println!(
        "{total} hits, {stuck} stick, {sliding} slide, {limited} capped. Normal error mean {} m/s, max {worst} m/s",
        sum / total as f32
    );
    assert!(worst < TOL);
    assert!(stuck > 0 && sliding > 0 && limited > 0);
}
