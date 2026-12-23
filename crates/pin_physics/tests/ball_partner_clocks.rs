//! A mid-sub-step solve brings every ball it can change to its own time.
#[path = "ball_util.rs"]
mod util;

use glam::{Quat, Vec3};
use pin_core::Material;
use pin_physics::ball::{BallEvents, BodyPoint, Geometry, MovingBodies};
use pin_physics::world::{StaticShape, StaticWorldBuilder, layers};
use util::*;

/// Half thickness of the slab.
const T: f32 = 0.005;
const SLAB_MASS: f32 = 0.05;

/// A body free to slide along y: the slab |y − q| ≤ T, unbounded in x, z.
struct Slab {
    q: f32,
    w: f32,
    t: f32,
    first_hit: Option<f32>,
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
        self.first_hit = None;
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
        let y = p.y - self.at(t);
        let side = if y >= 0.0 { 1.0 } else { -1.0 };
        Some(BodyPoint {
            point: v(p.x, self.at(t) + side * T, p.z),
            normal: Vec3::Y * side,
            distance: y.abs() - T,
        })
    }
    fn velocity_at(&self, _: usize, _: f32, _: Vec3) -> Vec3 {
        Vec3::Y * self.w
    }
    fn inverse_mass_at(&self, _: usize, _: f32, _: Vec3, d: Vec3) -> f32 {
        d.y * d.y / SLAB_MASS
    }
    fn apply_impulse(&mut self, _: usize, t: f32, _: Vec3, j: Vec3) {
        if j.y == 0.0 {
            return;
        }
        self.q = self.at(t);
        self.t = t;
        self.w += j.y / SLAB_MASS;
        self.first_hit.get_or_insert(t);
    }
}

/// A ball slides down a shelf onto the slab; `j` touches the slab's other
/// side and `k` touches only `j`. From the hit on, `k` moves at the speed
/// the hit gave it, never for longer than the rest of the tick.
#[test]
fn a_ball_touching_only_a_partner_moves_from_the_hit_on() {
    let r = radius(STEEL);
    let ang = 18.0f32.to_radians();
    let n = v(libm::sinf(ang), libm::cosf(ang), 0.0);
    let along = v(n.y, -n.x, 0.0);
    let hit_centre = v(0.0, T + r, 0.0);
    let mut b = StaticWorldBuilder::new();
    b.add_collider(
        StaticShape::Cuboid {
            center: hit_centre - n * (r + 0.02),
            half_extents: v(0.2, 0.02, 0.05),
            rotation: Quat::from_rotation_z(-ang),
        },
        layers::ALL,
        true,
    );
    let world = b.build();
    let g = Geometry::new(&world);
    for step in 0..12u8 {
        let mut s = solver_no_gravity();
        let back = 0.02 + 0.0005 * f32::from(step);
        s.add_ball(ball_at(STEEL, hit_centre - along * back, along * 6.0))
            .unwrap();
        s.add_ball(ball_at(STEEL, v(-1.0, -(T + r), 0.0), Vec3::ZERO))
            .unwrap();
        let k = s
            .add_ball(ball_at(STEEL, v(-1.0, -(T + 3.0 * r), 0.0), Vec3::ZERO))
            .unwrap();
        let mut slab = Slab {
            q: 0.0,
            w: 0.0,
            t: 0.0,
            first_hit: None,
        };
        let mut ev = BallEvents::new();
        let mut hit = false;
        for _ in 0..20 {
            let before = s.ball(k).unwrap().position;
            s.step_with_bodies(&g, &mut [&mut slab], DT, &mut ev);
            if let Some(at) = slab.first_hit {
                let after = *s.ball(k).unwrap();
                let moved = after.position.distance(before);
                let possible = after.velocity.length() * (DT - at);
                assert!(after.velocity.length() > 0.1, "k was not pushed");
                assert!(
                    moved < possible + 2.0e-5,
                    "start {step}: moved {moved} m, at most {possible} m possible"
                );
                hit = true;
                break;
            }
        }
        assert!(hit, "start {step}: the ball never reached the slab");
    }
}
