//! Sub-step grids refined in the middle of a tick: the forces of the tick
//! are still applied exactly once.
#[path = "ball_util.rs"]
mod util;

use std::sync::{Arc, Mutex};

use glam::Vec3;
use pin_core::{BallProfile, Material};
use pin_physics::ball::{
    Ball, BallEvents, BallHandle, BodyPoint, ExternalForce, Geometry, MovingBodies,
};
use pin_physics::world::layers;
use util::*;

const SLAB_MASS: f32 = 0.05;

/// A body free to slide along y: the half space y ≤ q.
#[derive(Default)]
struct Slab {
    q: f32,
    w: f32,
    t: f32,
}

impl Slab {
    fn at(&self, t: f32) -> f32 {
        self.q + self.w * (t - self.t)
    }
}

impl MovingBodies for Slab {
    fn body_count(&self) -> usize {
        1
    }
    fn begin_tick(&mut self, _: f32) {
        self.t = 0.0;
    }
    fn end_tick(&mut self, dt: f32) {
        self.q = self.at(dt);
        self.t = 0.0;
    }
    fn layer_mask(&self, _: usize) -> u8 {
        layers::ALL
    }
    fn material(&self, _: usize) -> Material {
        Material::Steel
    }
    fn swept_bounds(&self, _: usize) -> (Vec3, Vec3) {
        (Vec3::splat(f32::NEG_INFINITY), Vec3::splat(f32::INFINITY))
    }
    fn max_surface_speed(&self, _: usize) -> f32 {
        self.w.abs()
    }
    fn closest_point(&self, _: usize, t: f32, p: Vec3) -> Option<BodyPoint> {
        Some(BodyPoint {
            point: v(p.x, self.at(t), p.z),
            normal: Vec3::Y,
            distance: p.y - self.at(t),
        })
    }
    fn velocity_at(&self, _: usize, _: f32, _: Vec3) -> Vec3 {
        Vec3::Y * self.w
    }
    fn inverse_mass_at(&self, _: usize, _: f32, _: Vec3, d: Vec3) -> f32 {
        d.y * d.y / SLAB_MASS
    }
    fn apply_impulse(&mut self, _: usize, t: f32, _: Vec3, j: Vec3) {
        self.q = self.at(t);
        self.t = t;
        self.w += j.y / SLAB_MASS;
    }
}

/// Sums the durations the solver integrates each ball's forces over.
struct Clock(Arc<Mutex<[f32; 2]>>);

impl ExternalForce for Clock {
    fn force(&mut self, h: BallHandle, _: &Ball, _: &BallProfile, dt: f32) -> Vec3 {
        assert!(dt > 0.0);
        self.0.lock().unwrap()[usize::from(h.0)] += dt;
        Vec3::ZERO
    }
}

/// A ball falls freely above a slab that a second ball knocks away; the
/// large one gets a finer grid at the knock.
#[test]
fn forces_act_for_exactly_one_tick_when_a_body_is_struck() {
    let world = empty_world();
    let g = Geometry::new(&world);
    let gravity = config().gravity.length();
    for profile in [STEEL, JUMBO] {
        for speed in [2.0f32, 5.0, 10.0, 20.0] {
            for hit_us in [20.0f32, 100.0, 300.0, 500.0, 900.0] {
                let mut s = solver();
                let time = Arc::new(Mutex::new([0.0; 2]));
                s.add_external_force(Box::new(Clock(time.clone())));
                let mut slab = Slab::default();
                let a = s
                    .add_ball(ball_at(
                        profile,
                        v(1.0, radius(profile) + 0.005, 0.0),
                        Vec3::ZERO,
                    ))
                    .unwrap();
                let gap = hit_us * 1.0e-6 * speed;
                s.add_ball(ball_at(
                    STEEL,
                    v(0.0, radius(STEEL) + gap, 0.0),
                    v(0.0, -speed, 0.0),
                ))
                .unwrap();
                let mut ev = BallEvents::new();
                s.step_with_bodies(&g, &mut [&mut slab], DT, &mut ev);
                assert!(slab.w < 0.0, "the slab was not struck");
                let label = format!("{profile:?}, {speed} m/s, {hit_us} us");
                let share = s.ball(a).unwrap().velocity.length() / (gravity * DT);
                assert!((share - 1.0).abs() < 1.0e-3, "{label}: {share} of g·dt");
                let hooks = time.lock().unwrap()[0] / DT;
                assert!((hooks - 1.0).abs() < 1.0e-3, "{label}: hooks {hooks} of dt");
            }
        }
    }
}
