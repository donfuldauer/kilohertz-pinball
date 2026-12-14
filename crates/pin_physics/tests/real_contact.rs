//! REQ-FEEL-001: independent mechanical checks on one steel sphere, SI units.
//! No recorded trajectories or seeds. Every run starts with one specified
//! velocity and spin. No controls or impulses are injected after release.
#[path = "ball_util.rs"]
mod util;

use glam::Vec3;
use pin_core::Material;
use pin_physics::ball::{Ball, BallEvents, BallSolver, Geometry};
use pin_physics::world::{StaticWorldBuilder, layers};
use util::{DT, STEEL, ball_at, config, cuboid, floor_world, profiles, v};

fn slip(b: &Ball, r: f32) -> Vec3 {
    let u = b.velocity + b.angular_velocity.cross(-r * Vec3::Z);
    v(u.x, u.y, 0.)
}

// Specific kinetic energy. The solid sphere's inertia is 2mr²/5.
fn energy(b: &Ball, r: f32) -> f32 {
    0.5 * b.velocity.length_squared() + 0.2 * r * r * b.angular_velocity.length_squared()
}

#[test]
fn glancing_rebound_obeys_coulomb_work_and_angular_momentum() {
    let balls = profiles();
    let r = balls[STEEL.index()].diameter_m / 2.;
    let mut builder = StaticWorldBuilder::new();
    let wall = builder.add_collider(cuboid(v(0., 0., -0.05), v(1., 1., 0.05)), layers::ALL, true);
    let world = builder.build();
    let geo = Geometry::new(&world);
    let mut regimes = [0; 2];
    // The cushion is in the XY plane. Isolate the collision from gravity
    // and rolling drag. Opposite spin changes which way the rubber throws
    // the ball, even when its centre approaches at exactly the same angle.
    for mat in [Material::Rubber, Material::Wood] {
        for vn in [0.4, 1.2, 3.0] {
            for wy in [-150., 0., 150.] {
                let mut cfg = config();
                cfg.gravity = Vec3::ZERO;
                cfg.rolling_resistance = 0.;
                let pair = *cfg
                    .pairs
                    .iter()
                    .find(|p| p.matches(Material::Steel, mat))
                    .unwrap();
                let mut s = BallSolver::new(cfg, &balls);
                s.set_collider_material(wall, mat);
                let mut before = ball_at(STEEL, v(0., 0., r + vn * DT * 0.5), v(1.1, 0.6, -vn));
                before.angular_velocity = v(-24., wy, 32.);
                let h = s.add_ball(before).unwrap();
                s.step(&geo, DT, &mut BallEvents::new());
                let after = s.ball(h).unwrap();
                let initial = slip(&before, r);
                let u = initial.normalize();
                let remaining = slip(after, r);
                let dv = after.velocity - before.velocity;
                let delta_t = v(dv.x, dv.y, 0.);
                let q = -delta_t.dot(u);
                let limit = pair.friction * (1. + pair.restitution) * vn;
                let label =
                    format!("{mat:?} approach={vn} m/s spin={wy} rad/s q={q} slip={remaining:?}");
                // Contact supplies no torque about the point of impact. Test the
                // full vector, including the unchanged axial spin. Allow 0.1 mm/s
                // in velocity or equivalent rim speed for f32 contact arithmetic.
                let angular = 0.4 * r * (after.angular_velocity - before.angular_velocity)
                    + Vec3::Z.cross(dv);
                assert!(
                    angular.length() < 1e-4,
                    "{label} angular residual={angular:?}"
                );
                assert!(
                    (after.velocity.z - vn * pair.restitution).abs() < 1e-4,
                    "{label}"
                );
                assert!(
                    (delta_t + q * u).length() < 1e-4 && q > 0. && q <= limit + 1e-4,
                    "{label}"
                );
                // A sliding contact exhausts the friction cone. A sticking one
                // exhausts slip instead. Neither may reverse the contact velocity.
                let slides = initial.length() > 3.5 * limit;
                regimes[usize::from(slides)] += 1;
                if slides {
                    assert!((q - limit).abs() < 1e-4 && remaining.dot(u) > 0., "{label}");
                } else {
                    assert!(remaining.length() < 1e-4, "{label}");
                }
                // Integrate slip speed over the measured impulse. Both normal
                // and tangential contact speeds vary linearly during their impulse.
                let work =
                    0.5 * (vn - after.velocity.z) * dv.z + 0.5 * q * (initial + remaining).dot(u);
                let loss = energy(&before, r) - energy(after, r);
                assert!(
                    loss > 0. && (loss - work).abs() < 1e-4,
                    "{label} loss={loss} work={work} J/kg"
                );
            }
        }
    }
    assert!(regimes.iter().all(|&n| n > 0), "{regimes:?}");
    println!("sticking/sliding cases {regimes:?}");
}

#[test]
fn off_axis_skid_enters_rolling_without_erasing_spin() {
    let balls = profiles();
    let r = balls[STEEL.index()].diameter_m / 2.;
    let world = floor_world();
    let geo = Geometry::new(&world);
    for wy in [-90., 130.] {
        let mut cfg = config();
        cfg.rolling_resistance = 0.;
        let mu = cfg
            .pairs
            .iter()
            .find(|p| p.matches(Material::Steel, Material::Wood))
            .unwrap()
            .friction;
        let mut s = BallSolver::new(cfg, &balls);
        let mut b = ball_at(STEEL, v(0., 0., r), v(0.8, 0.35, 0.));
        b.angular_velocity = v(25., wy, 42.);
        let initial = slip(&b, r);
        // Linear and rotational acceleration contribute 1 and 5/2 times
        // mu*g to the decay of slip. Only the former changes centre speed.
        let duration = initial.length() / (3.5 * mu * 9.81);
        let cruise = b.velocity - initial / 3.5;
        let h = s.add_ball(b).unwrap();
        let mut settled = None;
        for tick in 1..=600 {
            s.step(&geo, DT, &mut BallEvents::new());
            let a = s.ball(h).unwrap();
            let t = tick as f32 * DT;
            let expected = initial * pin_core::fmath::max_f32(1. - t / duration, 0.);
            let residual = slip(a, r);
            assert!(
                (residual - expected).length() < 0.001,
                "spin={wy} tick={tick} slip {residual:?} vs {expected:?}"
            );
            if residual.length() < 1e-4 {
                settled.get_or_insert(t);
            }
            if t > duration {
                assert!(
                    (a.velocity - cruise).length() < 0.001,
                    "spin={wy} tick={tick} expected {cruise:?} got {:?}",
                    a.velocity
                );
                assert!(
                    (a.angular_velocity.z - 42.).abs() < 0.01,
                    "axial spin changed at {tick}"
                );
            }
        }
        println!("spin={wy} rad/s rolling at {settled:?} s expected={duration} s v={cruise:?}");
        assert!((settled.unwrap() - duration).abs() <= DT + 1e-5);
    }
}

#[test]
fn uphill_turn_and_downhill_recovery_account_for_rolling_work() {
    let balls = profiles();
    let r = balls[STEEL.index()].diameter_m / 2.;
    let world = floor_world();
    let geo = Geometry::new(&world);
    for degrees in [4.0_f32, 6.5, 9.] {
        let sin = libm::sinf(degrees.to_radians());
        let cos = libm::cosf(degrees.to_radians());
        for drag in [0., config().rolling_resistance] {
            let mut cfg = config();
            cfg.gravity = -9.81 * v(sin, 0., cos);
            cfg.rolling_resistance = drag;
            let mut s = BallSolver::new(cfg, &balls);
            let speed = 0.65;
            let mut b = ball_at(STEEL, v(0., 0., r), v(speed, 0., 0.));
            b.angular_velocity.y = speed / r;
            let h = s.add_ball(b).unwrap();
            // At the summit K/m = 7v²/10 has gone into potential plus the
            // resisting torque's work. Coming back, drag again consumes work.
            let summit = 0.7 * speed * speed / (9.81 * (sin + drag * cos));
            let back = speed * libm::sqrtf((sin - drag * cos) / (sin + drag * cos));
            let mut peak = 0.0_f32;
            let mut returned = None;
            for tick in 1..=3200 {
                s.step(&geo, DT, &mut BallEvents::new());
                let a = s.ball(h).unwrap();
                peak = pin_core::fmath::max_f32(peak, a.position.x);
                assert!(
                    slip(a, r).length() < 0.001,
                    "pitch={degrees} c={drag} tick={tick} spin mismatch"
                );
                if a.position.x <= 0. {
                    returned = Some((tick, -a.velocity.x));
                    break;
                }
            }
            let (tick, actual) = returned.expect("failed to roll back across launch line");
            println!(
                "pitch={degrees} c={drag} summit={peak}/{summit} m return tick={tick} speed={actual}/{back} m/s"
            );
            // Discrete turn and return can each differ by one 1 ms sample.
            assert!(
                (peak - summit).abs() < 2. * speed * DT,
                "pitch={degrees} c={drag} peak={peak} expected={summit}"
            );
            assert!(
                (actual - back).abs() < 2. * 9.81 * sin * DT,
                "pitch={degrees} c={drag} speed={actual} expected={back}"
            );
        }
    }
}
