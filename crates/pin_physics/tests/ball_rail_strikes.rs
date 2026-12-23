//! A ball struck by another ball while it lies on or near a wireform.
#[path = "ball_util.rs"]
mod util;

use std::sync::{Arc, Mutex};

use glam::Vec3;
use pin_core::BallProfile;
use pin_core::fmath::max_f32;
use pin_physics::ball::{Ball, BallEvents, BallHandle, ExternalForce, Geometry, Magnet};
use pin_physics::world::{CubicSpline, Wireform};
use util::*;

/// Sums the durations the solver integrates each ball's forces over.
struct Clock(Arc<Mutex<[f32; 2]>>);

impl ExternalForce for Clock {
    fn force(&mut self, h: BallHandle, _: &Ball, _: &BallProfile, dt: f32) -> Vec3 {
        assert!(dt > 0.0);
        self.0.lock().unwrap()[usize::from(h.0)] += dt;
        Vec3::ZERO
    }
}

/// Rails along x, a ball resting on them and the velocity `dir · speed`
/// given to it either by an identical ball or directly. Returns the deepest
/// penetration into a rail and the final height.
fn on_rails(gauge: f32, dir: Vec3, speed: f32, struck: bool) -> (f32, f32) {
    let r = radius(STEEL);
    let world = empty_world();
    let line = CubicSpline::interpolate(&[Vec3::ZERO, v(0.5, 0.0, 0.0), v(1.0, 0.0, 0.0)]).unwrap();
    let wires = [Wireform::new(line, &[0.0; 3], gauge, Vec3::Z).unwrap()];
    let g = Geometry {
        world: &world,
        guides: &[],
        wireforms: &wires,
    };
    let rails = wires[0].closest_on_rails(v(0.5, 0.0, 0.03), None);
    let half = (rails[0].point.y - rails[1].point.y).abs() * 0.5;
    let z = rails[0].point.z + (r * r - half * half).sqrt();
    let mut s = solver();
    let a = s
        .add_ball(ball_at(STEEL, v(0.5, 0.0, z), Vec3::ZERO))
        .unwrap();
    let mut ev = BallEvents::new();
    for _ in 0..50 {
        s.step(&g, DT, &mut ev);
    }
    let p = s.ball(a).unwrap().position;
    if struck {
        let from = p - dir * (2.0 * r + 0.0003);
        s.add_ball(ball_at(STEEL, from, dir * speed)).unwrap();
    } else {
        s.ball_mut(a).unwrap().velocity = dir * speed;
    }
    let mut depth = 0.0f32;
    for _ in 0..30 {
        s.step(&g, DT, &mut ev);
        let q = s.ball(a).unwrap().position;
        for c in wires[0].closest_on_rails(q, None) {
            depth = max_f32(depth, r - c.distance);
        }
    }
    (depth, s.ball(a).unwrap().position.z)
}

#[test]
fn a_ball_struck_on_a_wireform_stays_on_its_rails() {
    let slant = v(1.0, 0.0, -0.25).normalize();
    for gauge in [0.013f32, 0.02, 0.022] {
        for dir in [Vec3::X, slant, -Vec3::Z] {
            for speed in [1.0f32, 3.0, 6.0, 8.0, 10.0, 14.0] {
                let (_, own) = on_rails(gauge, dir, speed, false);
                let (depth, z) = on_rails(gauge, dir, speed, true);
                let label = format!("gauge {gauge}, {dir:?}, {speed} m/s");
                // A ball may travel r/16 between checks of its rails.
                let limit = radius(STEEL) / 16.0;
                assert!(depth < limit, "{label}: {depth} m into a rail");
                assert!(
                    (z - own).abs() < 1.0e-3,
                    "{label}: ends at z {z}, not {own}"
                );
            }
        }
    }
}

/// The finer grid of a struck ball does not change what gravity and the
/// magnets add in the tick.
#[test]
fn forces_act_for_exactly_one_tick_when_a_ball_is_struck_near_rails() {
    let world = empty_world();
    let line = CubicSpline::interpolate(&[Vec3::ZERO, v(0.5, 0.0, 0.0), v(1.0, 0.0, 0.0)]).unwrap();
    let wires = [Wireform::new(line, &[0.0; 3], 0.02, Vec3::Z).unwrap()];
    let g = Geometry {
        world: &world,
        guides: &[],
        wireforms: &wires,
    };
    for hit_us in [50.0f32, 330.0, 700.0] {
        let mut s = solver();
        let time = Arc::new(Mutex::new([0.0; 2]));
        s.add_external_force(Box::new(Clock(time.clone())));
        let m = s.add_magnet(Magnet {
            position: v(0.5, 0.0, 0.5),
            k_coil: 1.0e-4,
            d_min: 0.01,
            range: 1.0,
            layer_mask: 0xff,
        });
        s.set_magnet_power(m, 1.0);
        // Both above the rails (within two radii), not touching them.
        let r = radius(STEEL);
        let z = 0.03;
        let gap = 10.0 * hit_us * 1.0e-6;
        for (x, u) in [(0.5, 0.0), (0.5 - 2.0 * r - gap, 10.0)] {
            s.add_ball(ball_at(STEEL, v(x, 0.0, z), v(u, 0.0, 0.0)))
                .unwrap();
        }
        let mut ev = BallEvents::new();
        s.step(&g, DT, &mut ev);
        assert!(s.ball(BallHandle(0)).unwrap().velocity.x > 5.0);
        for (i, t) in time.lock().unwrap().iter().enumerate() {
            let share = t / DT;
            assert!(
                (share - 1.0).abs() < 1.0e-3,
                "{hit_us} us, ball {i}: {share} of dt"
            );
        }
    }
}
