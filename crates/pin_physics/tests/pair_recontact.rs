//! Collision histories for two balls, with and without a real release.
//! The wall turns the struck ball around inside the same 1 ms tick.

use glam::{Quat, Vec3};
use pin_core::{Material, PhysicsDefaults, ProfileId};
use pin_physics::ball::{
    Ball, BallEvent, BallEvents, BallSolver, BallSolverConfig, Geometry, ImpactTarget,
};
use pin_physics::world::{StaticShape, StaticWorldBuilder, layers};

const DT: f32 = 0.001;
const R: f32 = 0.0135;

fn rig(other: &str) -> BallSolver {
    let mut cfg = BallSolverConfig::from_defaults(&PhysicsDefaults::builtin());
    cfg.gravity = Vec3::ZERO;
    cfg.rolling_resistance = 0.0;
    // These collision histories (wall distance, return trip, a reported
    // third impact) were laid out for the restitution of the material-pair
    // table; with no ball-on-ball table the solver falls back to it. The
    // ball-on-ball values themselves are covered by `ball_contact_fidelity`.
    cfg.ball_pairs.clear();
    let balls =
        ["standard_steel", other].map(|id| pin_core::profiles::builtin_profile(id).unwrap());
    BallSolver::new(cfg, &balls)
}

fn against_wall(name: &str, speed: f32, side: f32) {
    let mut solver = rig(name);
    let m = solver.profiles()[0].mass_kg;
    let q = solver.profiles()[1].mass_kg;
    let e = PhysicsDefaults::builtin()
        .material_pair(Material::Steel, solver.profiles()[1].material)
        .unwrap()
        .restitution;

    // Work in coordinates pointing away from the wall. The incident ball
    // (mass q) transfers J = (1+e) m q v / (m+q) to a stationary steel
    // ball. An elastic end wall reverses the steel ball's velocity.
    let bounce = (1.0 + e) * q / (m + q) * speed;
    let incoming = -speed + bounce * m / q;
    let closure = bounce - incoming;
    let change = (1.0 + e) * closure * q / (m + q);
    let expected = [bounce - change, incoming + change * m / q];

    // During time t to the wall the gap opens by e v t. The return
    // takes e v t / closure, so set the wall for a 320 µs round trip.
    let trip = 0.00032;
    let gap = trip * bounce / (1.0 + e * speed / closure);
    let axis = side * Vec3::X;
    let mut builder = StaticWorldBuilder::new();
    let wall = builder.add_collider(
        StaticShape::Cuboid {
            center: -axis * (0.01 + R + gap),
            half_extents: Vec3::new(0.01, 0.1, 0.1),
            rotation: Quat::IDENTITY,
        },
        layers::ALL,
        true,
    );
    let world = builder.build();
    let geo = Geometry::new(&world);
    solver.set_collider_material(wall, Material::Steel);
    assert!(solver.set_surface_response(ImpactTarget::Collider(wall), None, Some(1.0)));

    for swap in [false, true] {
        // Recontact in the same tick, on either side of a tick boundary,
        // and a few µm short of contact at the boundary.
        for t in [
            0.0001, 0.00035, 0.000543, 0.00065, 0.000671, 0.000683, 0.00069, 0.00074, 0.000895,
        ] {
            let a = Ball::new(ProfileId(0), Vec3::ZERO);
            let mut b = Ball::new(ProfileId(1), axis * (2.0 * R + speed * t));
            b.velocity = -axis * speed;
            let mut balls = [a, b];
            if swap {
                balls.reverse();
            }
            let mut ids = balls.map(|b| solver.add_ball(b).unwrap());
            if swap {
                ids.reverse();
            }
            let mut ev = BallEvents::new();
            solver.step(&geo, DT, &mut ev);
            if t + trip < DT {
                assert_eq!(ev.as_slice().len(), 3, "{name} {speed} m/s t={t}");
            }
            solver.step(&geo, DT, &mut ev);
            let [a, b] = ids.map(|h| solver.remove_ball(h).unwrap());
            let [out, other] = [a, b].map(|ball| ball.velocity.dot(axis));
            assert_eq!(ev.dropped(), 0);
            let [
                BallEvent::Impact {
                    other: ImpactTarget::Ball(_),
                    normal_speed: first,
                    ..
                },
                BallEvent::Impact {
                    other: ImpactTarget::Collider(_),
                    normal_speed: turn,
                    ..
                },
                BallEvent::Impact {
                    other: ImpactTarget::Ball(_),
                    normal_speed: last,
                    ..
                },
            ] = ev.as_slice()
            else {
                panic!(
                    "unexpected impacts for {name} {speed} m/s t={t}: {:?}",
                    ev.as_slice()
                )
            };
            for (actual, target) in [
                (*first, speed),
                (*turn, bounce),
                (*last, closure),
                (out, expected[0]),
                (other, expected[1]),
            ] {
                assert!(
                    (actual - target).abs() < 1.0e-5,
                    "{actual} != {target} for {name}, {speed} m/s t={t}"
                );
            }
            // Include the wall impulse in the momentum balance.
            assert!((m * out + q * other + q * speed - 2.0 * m * bounce).abs() < 1.0e-6);
            assert!(m * out * out + q * other * other <= q * speed * speed);
            // The solver accepts pairs within its 20 µm boundary skin.
            // Position rounding at a second impact adds a few µm.
            let contact = -gap + bounce * (trip - gap / bounce);
            let time = 2.0 * DT - t - trip;
            assert!((a.position.dot(axis) - contact - out * time).abs() < 25.0e-6);
            assert!((b.position.dot(axis) - contact - 2.0 * R - other * time).abs() < 25.0e-6);
        }
    }
}

#[test]
fn a_return_after_separation_has_its_own_restitution_and_event() {
    for name in ["standard_steel", "uv_globall"] {
        for speed in [0.8, 1.5, 2.0, 3.0, 4.0, 7.0, 10.0] {
            for side in [-1.0, 1.0] {
                against_wall(name, speed, side);
            }
        }
    }
}

#[test]
fn a_continuing_pair_is_inelastic_but_a_reused_slot_is_fresh() {
    let world = StaticWorldBuilder::new().build();
    let geo = Geometry::new(&world);
    for replace in [false, true] {
        let mut solver = rig("standard_steel");
        let a = solver
            .add_ball(Ball::new(ProfileId(0), Vec3::ZERO))
            .unwrap();
        let mut b = Ball::new(ProfileId(1), Vec3::X * (2.0 * R + 0.00198));
        b.velocity = -Vec3::X * 2.0;
        let h = solver.add_ball(b).unwrap();
        let mut ev = BallEvents::new();
        solver.step(&geo, DT, &mut ev);
        assert_eq!(ev.as_slice().len(), 1);
        let a0 = *solver.ball(a).unwrap();
        let b0 = *solver.ball(h).unwrap();
        let gap = (b0.position - a0.position).length() - 2.0 * R;
        assert!((0.0..20.0e-6).contains(&gap));
        if replace {
            solver.remove_ball(h).unwrap();
            assert_eq!(solver.add_ball(b0), Some(h));
        }
        // Both balls are still in the contact skin when an external
        // pulse closes them at 2 m/s. Only a new ball can hit afresh.
        solver.ball_mut(h).unwrap().velocity = a0.velocity - Vec3::X * 2.0;
        ev.clear();
        solver.step(&geo, DT, &mut ev);
        assert_eq!(ev.as_slice().len(), usize::from(replace));
        let separation = solver.ball(h).unwrap().velocity.x - solver.ball(a).unwrap().velocity.x;
        // Continuing pairs close just the remaining gap over this tick
        // before settling to a common velocity.
        let target = if replace { 1.2 } else { -gap / DT };
        assert!(
            (separation - target).abs() < 1.0e-5,
            "{replace} {separation}"
        );
        if !replace {
            solver.step(&geo, DT, &mut ev);
            assert!(ev.as_slice().is_empty());
            assert!(
                solver
                    .ball(a)
                    .unwrap()
                    .velocity
                    .distance(solver.ball(h).unwrap().velocity)
                    < 1.0e-5
            );
        }
    }
}
