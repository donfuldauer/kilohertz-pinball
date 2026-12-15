//! The rubber can hit a ball several times within a stroke. Its leaf
//! switch should register one trigger and rearm on the physical return.

use super::{SLING_COIL, SLING_SW, util::*};
use glam::Vec3;
use pin_core::{SwitchEdge, SwitchId, schema::table::MechKind};
use pin_physics::mech::MechSpec;

fn rig(force: Option<f32>) -> Table {
    let mut spec = MechSpec::new(MechKind::Sling, Vec3::ZERO)
        .with_switch(SwitchId(SLING_SW))
        .with_coil(SLING_COIL);
    spec.params.angle_deg = Some(0.);
    spec.params.force_n = force;
    Table::new(&[spec], world(&[]), 0.)
}

#[test]
fn two_separate_strikes_each_close_once_despite_multiple_impulses() {
    for force in [None, Some(60.)] {
        let mut t = rig(force);
        for side in [1., -1.] {
            // Approach just past the front corner and move onto the
            // face during its stroke, as in Grey Box's left inlane.
            let h = t.ball(0.018893, side * 0.051409, v(-0.3914, -side * 0.4876, 0.));
            let mut edges = 0;
            let mut accelerations = 0;
            let mut travel = 0f32;
            for _ in 0..70 {
                let before = t.get(h).velocity.x;
                t.tick();
                if t.mechs
                    .edges()
                    .contains(&(SwitchId(SLING_SW), SwitchEdge::Closed))
                {
                    t.mechs.fire_coil(SLING_COIL, 25);
                    edges += 1;
                }
                if t.get(h).velocity.x > before + 0.05 {
                    accelerations += 1;
                }
                travel = pin_core::fmath::max_f32(travel, t.mechs.slider_state(0).unwrap().0);
            }
            assert_eq!(edges, 1);
            assert!(accelerations > 1, "retain repeated physical rubber impacts");
            assert!((travel - 0.012).abs() < 1e-6);
            assert_eq!(t.mechs.slider_state(0), Some((0., 0.)));
            assert!(!t.closed(SLING_SW));
            t.solver.remove_ball(h);
        }
    }
}

#[test]
fn rear_and_end_contacts_rebound_without_scoring() {
    for (x, y, dir) in [
        (-0.019, 0., Vec3::X),
        (0., 0.064, -Vec3::Y),
        (0., -0.064, Vec3::Y),
        (-0.015, -0.060, (Vec3::X + Vec3::Y).normalize()),
    ] {
        let mut t = rig(None);
        let h = t.ball(x, y, dir);
        for _ in 0..30 {
            t.tick();
            assert!(!t.closed(SLING_SW), "false trigger at ({x}, {y})");
        }
        assert!(t.get(h).velocity.dot(dir) < 0., "the support remains solid");
    }
}

fn flight(normal: f32, tangent: f32, gap: f32, force: Option<f32>, pulse: u16) -> f32 {
    let mut t = rig(force);
    let h = t.ball(
        0.005 + radius(STEEL) + gap,
        -tangent * gap / normal,
        v(-normal, tangent, 0.),
    );
    for _ in 0..100 {
        t.tick();
        if t.closed(SLING_SW) {
            break;
        }
    }
    assert!(t.closed(SLING_SW));
    t.mechs.fire_coil(SLING_COIL, pulse);
    for _ in 0..33 {
        t.tick();
    }
    let start = t.get(h).position;
    for _ in 33..100 {
        t.tick();
    }
    (t.get(h).position - start).truncate().length() / 0.067
}

#[test]
fn observed_reversals_over_two_frame_intervals() {
    // Measured entries and exit sensitivity intervals in DECISIONS #499.
    // Median over arrival phases. Flat table, standard steel, no side
    // spin. Compare flight over the frames following the reversal.
    for (speed, degrees, low, high) in [
        (0.54, 82.8_f32, 1.31, 2.45),
        (1.78, 5.6, 1.17, 2.14),
        (0.16, 5.7, 1.13, 2.13),
    ] {
        let normal = speed * libm::cosf(degrees.to_radians());
        let tangent = speed * libm::sinf(degrees.to_radians());
        let median = |force, pulse| {
            let mut exits = [0.000101, 0.0004, 0.0008, 0.001, 0.0015, 0.002]
                .map(|gap| flight(normal, tangent, gap, force, pulse));
            exits.sort_by(f32::total_cmp);
            (exits[2] + exits[3]) * 0.5
        };
        let stock = median(None, 25);
        let custom = median(Some(60.), 25);
        println!("approach {speed} at {degrees}°, stock {stock:.3}, custom {custom:.3} m/s");
        assert!((low..=high).contains(&stock));
        assert!(custom > high);
        assert_eq!(stock, median(None, 15), "both pulses complete one stroke");
    }
}
