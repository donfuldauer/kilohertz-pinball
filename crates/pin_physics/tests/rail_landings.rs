//! Closed-form impact checks for a solid steel sphere landing on a wireform.
//! All lengths in metres. A rail is a curve as in the physical model.

use glam::Vec3;
use pin_core::{Material, PhysicsDefaults, ProfileId, SwitchId};
use pin_physics::ball::{
    Ball, BallEvent, BallEvents, BallSolver, BallSolverConfig, Geometry, ImpactTarget,
};
use pin_physics::world::{CubicSpline, StaticWorldBuilder, Wireform};

const DT: f32 = 0.001;
const R: f32 = 0.0135;

fn solver(restitution: Option<f32>) -> BallSolver {
    let mut cfg = BallSolverConfig::from_defaults(&PhysicsDefaults::builtin());
    cfg.gravity = Vec3::ZERO;
    cfg.rolling_resistance = 0.0;
    let profile = pin_core::profiles::builtin_profile("standard_steel").unwrap();
    assert_eq!(profile.diameter_m, 2.0 * R);
    let mut solver = BallSolver::new(cfg, &[profile]);
    solver.set_wireform_layers(0, 1);
    assert!(solver.set_surface_response(ImpactTarget::Wireform(0), Some(SwitchId(8)), restitution));
    solver
}

fn straight(gauge: f32, dir: f32) -> Wireform {
    let a = Vec3::Y * (0.3 * dir);
    let rail = CubicSpline::interpolate(&[-a, a]).unwrap();
    Wireform::new(rail, &[0.0, 0.0], gauge, Vec3::Z).unwrap()
}

fn run(s: &mut BallSolver, geo: &Geometry<'_>, b: Ball, approach: f32) -> Ball {
    let h = s.add_ball(b).unwrap();
    let mut ev = BallEvents::new();
    s.step(geo, DT, &mut ev);
    let out = s.remove_ball(h).unwrap();
    if b.layer == 0 {
        let [
            BallEvent::Impact {
                ball,
                other: ImpactTarget::Wireform(0),
                normal_speed,
            },
        ] = ev.as_slice()
        else {
            panic!(
                "expected one landing in the first tick for {b:?}, got {:?}",
                ev.as_slice()
            )
        };
        assert_eq!(*ball, h);
        assert!(
            (*normal_speed - approach).abs() < 0.0004,
            "{b:?} {normal_speed} != {approach}"
        );
        assert_eq!(s.impact_switches(), [1 << 8, 0, 0, 0]);
    } else {
        assert!(ev.as_slice().is_empty());
        assert_eq!(s.impact_switches(), [0; 4]);
    }
    let energy =
        |b: Ball| b.velocity.length_squared() + 0.4 * R * R * b.angular_velocity.length_squared();
    assert!(energy(out) <= energy(b) * 1.000_01);
    out
}

#[test]
fn paired_landing_preserves_symmetry_and_transfers_longitudinal_spin() {
    let defaults = PhysicsDefaults::builtin();
    let pair = defaults
        .material_pair(Material::Steel, Material::Steel)
        .unwrap();
    let e = pair.restitution;
    let world = StaticWorldBuilder::new().build();
    let mut solver = solver(None);
    // The rails are ±d from centre. Both contact points lie h below the
    // centre. Equal friction impulses therefore conserve angular momentum
    // around the line joining the contacts, with rolling radius h.
    for gauge in [0.008, 0.013, 0.020, 0.026] {
        let h = libm::sqrtf(R * R - 0.25 * gauge * gauge);
        for dir in [-1.0, 1.0] {
            let wire = straight(gauge, dir);
            let mut geo = Geometry::new(&world);
            geo.wireforms = std::slice::from_ref(&wire);
            for drop in [0.5, 3.0, 12.0] {
                let limit = pair.friction * (1.0 + e) * drop * R / h;
                for (speed, spin) in [(0.0, 0.0), (0.2, 0.0), (1.0, -130.0), (9.0, 80.0)] {
                    let slip = speed + h * spin;
                    let dv = (-slip / (1.0 + 2.5 * h * h / (R * R))).clamp(-limit, limit);
                    let expected = Vec3::new(0.0, speed + dv, drop * e);
                    let omega = Vec3::X * (spin + 2.5 * h * dv / (R * R));
                    for t in [0.0, 0.00033, 0.00075, 0.00099] {
                        let mut b = Ball::new(ProfileId(0), Vec3::Z * h);
                        b.velocity = Vec3::new(0.0, speed, -drop);
                        b.angular_velocity = Vec3::X * spin;
                        b.position -= b.velocity * t;
                        let out = run(&mut solver, &geo, b, drop * h / R);
                        // 0.2 mm/s in contact speed and 3 µm in height allow
                        // for a rounded foot on the widest, shallowest groove.
                        assert!(
                            out.velocity.distance(expected) < 0.0002,
                            "{b:?} -> {out:?} {expected}"
                        );
                        assert!(out.angular_velocity.distance(omega) * R < 0.0002);
                        assert!(out.position.distance(Vec3::Z * h + expected * (DT - t)) < 3.0e-6);
                    }
                }
            }
        }
    }
}

#[test]
fn a_glancing_strike_inside_the_last_micrometre_is_one_fresh_impact() {
    let world = StaticWorldBuilder::new().build();
    let mut solver = solver(Some(1.0));
    let d = 0.010;
    let h = libm::sqrtf(R * R - d * d);
    // At 9 m/s along the rail the ball passes several boundaries inside
    // the touch band. One foot enters the 1 µm skin just before impact.
    let t = 0.000461;
    let drop = 0.5;
    for dir in [-1.0, 1.0] {
        let wire = straight(2.0 * d, dir);
        let mut geo = Geometry::new(&world);
        geo.wireforms = std::slice::from_ref(&wire);
        for side in [-1.0, 1.0] {
            let across = side * 0.7 * drop * h / d;
            let mut b = Ball::new(ProfileId(0), Vec3::Z * h);
            b.velocity = Vec3::new(across, 9.0, -drop);
            b.angular_velocity = Vec3::new(-130.0, 80.0, -200.0);
            b.position -= b.velocity * t;
            let out = run(&mut solver, &geo, b, (drop * h + across.abs() * d) / R);
            assert!((out.velocity.z - drop).abs() < 0.0001);
            assert!((out.velocity.x + across).abs() < 0.0001);
        }
    }
}

#[test]
fn a_banked_bend_rebounds_in_its_own_frame() {
    let world = StaticWorldBuilder::new().build();
    let mut solver = solver(Some(0.75));
    let gauge = 0.013;
    let h = libm::sqrtf(R * R - gauge * gauge * 0.25);
    let points = [0.0, 0.34, 0.68, 1.02, 1.36, 1.70].map(|a| {
        Vec3::new(
            0.1 + 0.075 * libm::cosf(a),
            0.25 + 0.075 * libm::sinf(a),
            0.083,
        )
    });
    let arc = CubicSpline::interpolate(&points).unwrap();
    for bank in [-25.0, 25.0] {
        let wire = Wireform::new(arc.clone(), &[bank; 6], gauge, Vec3::Z).unwrap();
        let mut geo = Geometry::new(&world);
        geo.wireforms = std::slice::from_ref(&wire);
        for u in [0.76, 1.0, 2.55, 4.05] {
            // On a planar centreline with constant bank, both offset
            // rails have the centreline tangent at the contact section.
            let frame = wire.frame_at(u);
            let p = wire.centerline().point(u) + h * frame.normal;
            let mut b = Ball::new(ProfileId(0), p);
            b.velocity = 5.0 * frame.tangent - 3.0 * frame.normal;
            b.position -= b.velocity * 0.00075;
            let out = run(&mut solver, &geo, b, 3.0 * h / R);
            assert!((out.velocity.dot(frame.normal) - 2.25).abs() < 0.0002);
            assert!(out.velocity.dot(frame.binormal).abs() < 0.0002);
        }
    }
}

#[test]
fn a_single_rail_strikes_in_time_and_respects_the_collision_layer() {
    let world = StaticWorldBuilder::new().build();
    let wire = straight(0.013, 1.0);
    let mut geo = Geometry::new(&world);
    geo.wireforms = std::slice::from_ref(&wire);
    let mut s = solver(Some(0.8));
    for side in [-1.0, 1.0] {
        let mut b = Ball::new(ProfileId(0), Vec3::new(side * 0.0065, 0.0, R + 0.00075));
        b.velocity = -Vec3::Z;
        let out = run(&mut s, &geo, b, 1.0);
        assert!(out.velocity.distance(Vec3::Z * 0.8) < 1.0e-5);
        assert!((out.position.z - R - 0.0002).abs() < 1.0e-6);
        b.layer = 1;
        let clear = run(&mut s, &geo, b, 0.0);
        assert_eq!(clear.velocity, b.velocity);
        assert!(clear.position.distance(b.position + b.velocity * DT) < 1.0e-7);
    }
}
