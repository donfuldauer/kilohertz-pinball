//! A ball moved from outside forgets the surfaces that supported it.
#[path = "mech_util.rs"]
mod util;

use glam::Vec3;
use pin_physics::ball::BallEvent;
use pin_physics::debug::{ball_state, set_ball_state};
use util::*;

/// A ball put down moving at the floor bounces and reports its impact
/// whether it was just added or had rested elsewhere before.
#[test]
fn a_teleported_ball_bounces_like_a_new_one() {
    let run = |gap: f32, rest_first: bool| {
        let mut t = Table::new(&[], world(&[]), 0.0);
        let h = t.ball(0.0, 0.0, Vec3::ZERO);
        if rest_first {
            for _ in 0..100 {
                t.tick();
            }
        }
        let mut s = ball_state(&t.solver, h).unwrap();
        s.position_m = [0.2, 0.1, radius(STEEL) + gap];
        s.velocity_m_s = [0.0, 0.0, -1.0];
        s.angular_velocity_rad_s = [0.0; 3];
        s.orientation = [0.0, 0.0, 0.0, 1.0];
        assert!(set_ball_state(&mut t.solver, h, &s));
        let mut impacts = 0;
        for _ in 0..5 {
            t.tick();
            let is_impact = |e: &&BallEvent| matches!(e, BallEvent::Impact { .. });
            impacts += t.events.as_slice().iter().filter(is_impact).count();
        }
        (t.get(h).velocity.z, impacts)
    };
    for gap in [0.0f32, 1.0e-6, 1.0e-5, 1.0e-4, 1.0e-3, 3.0e-3] {
        let (new, moved) = (run(gap, false), run(gap, true));
        assert!(new.0 > 0.1 || gap > 2.0e-3, "gap {gap}: no bounce, {new:?}");
        assert_eq!(new, moved, "gap {gap}");
    }
}
