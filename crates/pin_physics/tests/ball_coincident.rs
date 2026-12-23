//! Balls added at exactly the same point part at once, along a surface
//! rather than into it.
#[path = "ball_seam_ref.rs"]
mod reference;
#[path = "ball_util.rs"]
mod util;

use glam::Vec3;
use pin_core::fmath::{max_f32, min_f32};
use pin_physics::ball::{BallEvents, BallHandle, BallSolver, Geometry, MovingBodies, NewtonChain};
use pin_physics::world::{
    CubicSpline, GuideCurve, StaticWorld, StaticWorldBuilder, Wireform, layers,
};
use reference::{Slab, SlabBody};
use util::*;

fn pitched_solver() -> BallSolver {
    let mut cfg = config();
    let p = 6.5f32.to_radians();
    cfg.gravity = v(0.0, -9.81 * libm::sinf(p), -9.81 * libm::cosf(p));
    BallSolver::new(cfg, &profiles())
}

/// Smallest distance between any two balls.
fn closest_pair(s: &BallSolver) -> f32 {
    let p: Vec<Vec3> = s.balls().map(|(_, b)| b.position).collect();
    let mut least = f32::INFINITY;
    for i in 0..p.len() {
        for j in i + 1..p.len() {
            least = min_f32(least, p[i].distance(p[j]));
        }
    }
    least
}

#[test]
fn coincident_balls_part_at_once_without_added_speed() {
    let floor = floor_world();
    let none = empty_world();
    let r = radius(STEEL);
    for (label, world, z, vel) in [
        ("resting", &floor, r, Vec3::ZERO),
        ("rolling", &floor, r, v(0.01, -0.6, 0.0)),
        (
            "1 mm above the floor",
            &floor,
            r + 1.0e-3,
            v(0.35, -0.4, 0.0),
        ),
        ("free fall", &none, 0.0, v(0.3, 0.0, 0.0)),
    ] {
        let g = Geometry::new(world);
        let mut s = pitched_solver();
        for _ in 0..2 {
            s.add_ball(ball_at(STEEL, v(0.0, 0.0, z), vel)).unwrap();
        }
        let mut ev = BallEvents::new();
        for tick in 1..=200 {
            s.step(&g, DT, &mut ev);
            let d = closest_pair(&s);
            assert!(d > 2.0 * r - 1.0e-5, "{label}: {d} m apart at tick {tick}");
            let b: Vec<_> = s.balls().map(|(_, b)| *b).collect();
            let dv = b[0].velocity.distance(b[1].velocity);
            assert!(dv < 0.05, "{label}: relative speed {dv} at tick {tick}");
            if std::ptr::eq(world, &floor) {
                let low = min_f32(b[0].position.z, b[1].position.z);
                assert!(low > r - 1.0e-5, "{label}: centre at z = {low}");
            }
        }
    }
}

#[test]
fn three_coincident_balls_of_mixed_size_part() {
    let floor = floor_world();
    let g = Geometry::new(&floor);
    let mut s = pitched_solver();
    for p in [STEEL, STEEL, JUMBO] {
        s.add_ball(ball_at(p, v(0.0, 0.0, radius(JUMBO)), Vec3::ZERO))
            .unwrap();
    }
    let mut ev = BallEvents::new();
    for _ in 0..50 {
        s.step(&g, DT, &mut ev);
    }
    assert!(closest_pair(&s) > 2.0 * radius(STEEL) - 1.0e-4);
    for (_, b) in s.balls() {
        let r = profiles()[b.profile.index()].radius_m();
        assert!(b.position.z > r - 1.0e-4, "{b:?}");
        assert!(b.velocity.length() < 0.3, "{b:?}");
    }
}

/// A lane 1 mm wider than a ball, bounded by walls thinner than the ball's
/// displacement: the balls part along the lane, not through a wall.
#[test]
fn coincident_balls_in_a_narrow_lane_part_along_it() {
    let r = radius(STEEL);
    let lane = |along_x: bool| -> StaticWorld {
        let mut b = StaticWorldBuilder::new();
        b.add_collider(
            cuboid(v(0.0, 0.0, -0.05), v(1.0, 1.0, 0.05)),
            layers::ALL,
            true,
        );
        let off = r + 0.0005 + 0.001;
        for side in [-off, off] {
            let (c, h) = if along_x {
                (v(0.0, side, 0.02), v(1.0, 0.001, 0.02))
            } else {
                (v(side, 0.0, 0.02), v(0.001, 1.0, 0.02))
            };
            b.add_collider(cuboid(c, h), layers::ALL, true);
        }
        b.build()
    };
    for along_x in [false, true] {
        let world = lane(along_x);
        let g = Geometry::new(&world);
        let mut s = pitched_solver();
        for _ in 0..2 {
            s.add_ball(ball_at(STEEL, v(0.0, 0.0, r), Vec3::ZERO))
                .unwrap();
        }
        let mut ev = BallEvents::new();
        for tick in 0..100 {
            s.step(&g, DT, &mut ev);
            assert!(closest_pair(&s) > 2.0 * r - 2.0e-5, "tick {tick}");
            for (_, b) in s.balls() {
                let across = if along_x { b.position.y } else { b.position.x };
                assert!(across.abs() < 0.00052, "along x {along_x}: {b:?}");
                assert!(b.position.z > r - 1.0e-5, "along x {along_x}: {b:?}");
            }
        }
    }
}

#[test]
fn coincident_balls_do_not_cross_a_guide_or_leave_their_rails() {
    let r = radius(STEEL);
    let floor = floor_world();
    let line = |a: Vec3, b: Vec3| CubicSpline::interpolate(&[a, (a + b) * 0.5, b]).unwrap();
    // A guide along x, just clear of the ball.
    let guides = [GuideCurve::new(
        line(v(-0.5, r + 0.0005, 0.0), v(0.5, r + 0.0005, 0.0)),
        0.04,
    )
    .unwrap()];
    let g = Geometry {
        world: &floor,
        guides: &guides,
        wireforms: &[],
    };
    let mut s = solver();
    for _ in 0..2 {
        s.add_ball(ball_at(STEEL, v(0.0, 0.0, r), Vec3::ZERO))
            .unwrap();
    }
    let mut ev = BallEvents::new();
    s.step(&g, DT, &mut ev);
    assert!(closest_pair(&s) > 2.0 * r - 1.0e-5);
    for (_, b) in s.balls() {
        assert!(b.position.y < 0.0006, "{b:?}");
    }

    // On rails along x and along y.
    let none = empty_world();
    for dir in [Vec3::X, Vec3::Y] {
        let wires = [Wireform::new(line(dir * -0.5, dir * 0.5), &[0.0; 3], 0.02, Vec3::Z).unwrap()];
        let g = Geometry {
            world: &none,
            guides: &[],
            wireforms: &wires,
        };
        let rails = wires[0].closest_on_rails(v(0.0, 0.0, 0.03), None);
        let half = rails[0].point.distance(rails[1].point) * 0.5;
        let p = v(0.0, 0.0, rails[0].point.z + (r * r - half * half).sqrt());
        let mut s = solver();
        for _ in 0..2 {
            s.add_ball(ball_at(STEEL, p, Vec3::ZERO)).unwrap();
        }
        for _ in 0..200 {
            s.step(&g, DT, &mut ev);
        }
        assert!(closest_pair(&s) > 2.0 * r - 2.0e-5);
        for (_, b) in s.balls() {
            assert!((b.position.z - p.z).abs() < 1.0e-4, "{dir:?}: {b:?}");
        }
    }
}

#[test]
fn parting_is_deterministic() {
    let run = || {
        let floor = floor_world();
        let g = Geometry::new(&floor);
        let mut s = pitched_solver();
        for _ in 0..3 {
            s.add_ball(ball_at(STEEL, v(0.1, 0.2, radius(STEEL)), v(0.2, 0.1, 0.0)))
                .unwrap();
        }
        let mut ev = BallEvents::new();
        for _ in 0..100 {
            s.step(&g, DT, &mut ev);
        }
        assert!(s.ball(BallHandle(2)).is_some());
        state_bits(&s)
    };
    assert_eq!(run(), run());
}

#[test]
fn a_ball_at_the_centre_of_a_captive_ball_is_parted_at_once() {
    let floor = floor_world();
    let g = Geometry::new(&floor);
    let r = radius(STEEL);
    for (label, mut s, up) in [
        ("level", solver(), 0.0),
        ("pitched", pitched_solver(), 0.0),
        ("pitched, 1 mm above the floor", pitched_solver(), 1.0e-3),
    ] {
        let at = v(0.0, 0.0, r + up);
        let path = CubicSpline::interpolate(&[at, at + Vec3::Y * 0.05]).unwrap();
        let c = s.add_newton_chain(NewtonChain::new(path, STEEL, &[0.0]).unwrap());
        let centre = s.newton_chain(c).ball_position(0);
        let h = s.add_ball(ball_at(STEEL, centre, Vec3::ZERO)).unwrap();
        let mut ev = BallEvents::new();
        for tick in 1..=1000 {
            s.step(&g, DT, &mut ev);
            let b = s.ball(h).unwrap();
            let d = b.position.distance(s.newton_chain(c).ball_position(0));
            assert!(d > 2.0 * r - 2.0e-5, "{label}: {d} m apart at tick {tick}");
            assert!(b.position.z > r - 1.0e-5, "{label}: {b:?} at tick {tick}");
            if tick == 1 {
                assert!(b.velocity.length() < 0.05, "{label}: {b:?}");
            }
        }
    }
}

#[derive(Copy, Clone, Debug, PartialEq)]
enum Obstacle {
    Body,
    Captive,
    Wire,
}

/// An obstacle `gap` up the table from two balls at one point: they part
/// across the table, neither into it nor past it.
#[test]
fn coincident_balls_do_not_part_into_a_body_a_captive_ball_or_a_wireform() {
    let floor = floor_world();
    let rc = radius(STEEL);
    for obstacle in [Obstacle::Body, Obstacle::Captive, Obstacle::Wire] {
        for pair in [
            [STEEL, STEEL],
            [MINI, JUMBO],
            [JUMBO, MINI],
            [POWERBALL, JUMBO],
        ] {
            for gap in [0.001f32, 0.003, 0.010] {
                let r = max_f32(radius(pair[0]), radius(pair[1]));
                let near = r + gap;
                let mut s = solver();
                let mut slab = Slab::default();
                let mut wires = vec![];
                match obstacle {
                    Obstacle::Body => slab.bodies.push(SlabBody::new(
                        v(0.0, near + 0.001, 0.05),
                        v(0.2, 0.001, 0.05),
                        Vec3::ZERO,
                    )),
                    Obstacle::Captive => {
                        let at = v(0.0, near + rc, r);
                        let path = CubicSpline::interpolate(&[at, at + Vec3::Y * 0.05]).unwrap();
                        s.add_newton_chain(NewtonChain::new(path, STEEL, &[0.0]).unwrap());
                    }
                    Obstacle::Wire => {
                        let at = v(0.0, near + 0.01, r);
                        let line =
                            CubicSpline::interpolate(&[at - Vec3::X * 0.5, at, at + Vec3::X * 0.5])
                                .unwrap();
                        wires.push(Wireform::new(line, &[0.0; 3], 0.02, Vec3::Z).unwrap());
                    }
                }
                let g = Geometry {
                    world: &floor,
                    guides: &[],
                    wireforms: &wires,
                };
                for p in pair {
                    s.add_ball(ball_at(p, v(0.0, 0.0, r), Vec3::ZERO)).unwrap();
                }
                let mut ev = BallEvents::new();
                for tick in 1..=100 {
                    let mut sets: [&mut dyn MovingBodies; 1] = [&mut slab];
                    s.step_with_bodies(&g, &mut sets, DT, &mut ev);
                    for (_, b) in s.balls() {
                        let away = match obstacle {
                            Obstacle::Body => slab.bodies[0].closest(0.0, b.position).distance,
                            Obstacle::Captive => {
                                b.position.distance(s.newton_chain(0).ball_position(0)) - rc
                            }
                            Obstacle::Wire => {
                                let [p, q] = wires[0].closest_on_rails(b.position, None);
                                min_f32(p.distance, q.distance)
                            }
                        };
                        let depth = radius(b.profile) - away;
                        let label = format!("{obstacle:?} {pair:?}, gap {gap}, tick {tick}");
                        assert!(depth < 1.0e-4, "{label}: {depth} m inside");
                        assert!(b.position.y < near, "{label}: past it, {b:?}");
                    }
                }
            }
        }
    }
}
