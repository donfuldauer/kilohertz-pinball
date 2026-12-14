//! Stand-up target mech (#282, KP-131; CR-017): a static plastic box the
//! ball bounces off, whose switch closes while a ball touches it
//! (SPEC §7.4 REQ-VIS-001: the mechanism has a collider; REQ-VIS-006: the
//! ball never passes through its face).

#[path = "mech_util.rs"]
mod util;

use glam::Vec3;
use pin_core::fmath::{max_f32, min_f32};
use pin_core::ids::{CoilId, SwitchId};
use pin_core::schema::table::MechKind;
use pin_core::{PhysicsDefaults, SwitchEdge};
use pin_physics::ball::MovingBodies;
use pin_physics::mech::{MechError, MechSet, MechSpec};
use pin_physics::world::layers;
use proptest::prelude::*;
use util::*;

const SW: u16 = 70;

/// Defaults of `[mechs.drop_target]` (m): length, height, thickness.
const DEFAULT_SIZE: [f32; 3] = [0.025, 0.032, 0.005];

fn standup(pos: Vec3, angle_deg: f32) -> MechSpec {
    let mut s = MechSpec::new(MechKind::StandupTarget, pos).with_switch(SwitchId(SW));
    s.params.angle_deg = Some(angle_deg);
    s
}

fn dir(angle_deg: f32) -> Vec3 {
    let a = angle_deg.to_radians();
    v(libm::cosf(a), libm::sinf(a), 0.0)
}

/// Signed distance (m) from `p` to the box of a stand-up target at `pos`
/// with face normal angle `angle_deg` and size `[length, height, thickness]`.
fn box_distance(pos: Vec3, angle_deg: f32, size: [f32; 3], p: Vec3) -> f32 {
    let u = dir(angle_deg);
    let side = Vec3::Z.cross(u);
    let c = pos + Vec3::Z * (0.5 * size[1]);
    let d = p - c;
    let half = [0.5 * size[2], 0.5 * size[0], 0.5 * size[1]];
    let l = [d.dot(u), d.dot(side), d.z];
    let out: Vec<f32> = (0..3).map(|k| max_f32(l[k].abs() - half[k], 0.0)).collect();
    let o = libm::sqrtf(out.iter().map(|x| x * x).sum());
    if o > 0.0 {
        o
    } else {
        -(0..3)
            .map(|k| half[k] - l[k].abs())
            .fold(f32::INFINITY, min_f32)
    }
}

struct Run {
    closed_ticks: u32,
    closed_edge: bool,
    opened_edge: bool,
    min_gap: f32,
    end: pin_physics::ball::Ball,
    end_closed: bool,
}

/// Rolls a ball at `speed` toward the face of a target at the origin with
/// normal `angle_deg`, approaching `approach_deg` off the normal, aimed at
/// the face centre; runs `ticks`.
fn strike(angle_deg: f32, approach_deg: f32, speed: f32, ticks: u32) -> Run {
    let mut t = Table::new(&[standup(Vec3::ZERO, angle_deg)], world(&[]), 0.0);
    let incoming = -dir(angle_deg + approach_deg);
    let start = -incoming * 0.08;
    let h = t.ball(start.x, start.y, incoming * speed);
    let r = radius(STEEL);
    let mut run = Run {
        closed_ticks: 0,
        closed_edge: false,
        opened_edge: false,
        min_gap: f32::INFINITY,
        end: t.get(h),
        end_closed: false,
    };
    for _ in 0..ticks {
        t.tick();
        let b = t.get(h);
        run.min_gap = min_f32(
            run.min_gap,
            box_distance(Vec3::ZERO, angle_deg, DEFAULT_SIZE, b.position) - r,
        );
        if t.closed(SW) {
            run.closed_ticks += 1;
        }
        for &(s, e) in t.mechs.edges() {
            if s == SwitchId(SW) {
                match e {
                    SwitchEdge::Closed => run.closed_edge = true,
                    SwitchEdge::Opened => run.opened_edge = true,
                }
            }
        }
    }
    run.end = t.get(h);
    run.end_closed = t.closed(SW);
    run
}

/// REQ-VIS-001, REQ-VIS-006: a strike at several speeds, approach angles
/// and target orientations closes the switch (with a `Closed` edge),
/// rebounds the ball off the face (it never passes through) and the switch
/// opens again once the ball has left.
#[test]
fn req_vis_001_strike_closes_switch_and_rebounds() {
    for angle in [0.0f32, 45.0, 90.0, 200.0, 315.0] {
        for approach in [0.0f32, 25.0, -40.0] {
            for speed in [0.3f32, 0.8, 1.5, 3.0] {
                let run = strike(angle, approach, speed, 600);
                let tag = format!("angle {angle} approach {approach} speed {speed}");
                assert!(run.closed_ticks > 0, "{tag}: switch never closed");
                assert!(run.closed_edge, "{tag}: no Closed edge");
                assert!(run.opened_edge, "{tag}: no Opened edge");
                assert!(!run.end_closed, "{tag}: still closed after the ball left");
                assert!(run.min_gap > -5.0e-4, "{tag}: penetration {}", run.min_gap);
                let u = dir(angle);
                assert!(
                    run.end.position.dot(u) > 0.0,
                    "{tag}: ball ended behind the face"
                );
                assert!(run.end.velocity.dot(u) > 0.0, "{tag}: no rebound");
            }
        }
    }
}

/// REQ-VIS-001: a ball rolling past the face without touching it leaves
/// the switch open (no edge at all).
#[test]
fn req_vis_001_ball_rolling_past_leaves_switch_open() {
    for angle in [0.0f32, 90.0, 135.0] {
        let mut t = Table::new(&[standup(Vec3::ZERO, angle)], world(&[]), 0.0);
        let u = dir(angle);
        let side = Vec3::Z.cross(u);
        let start = u * (0.0025 + radius(STEEL) + 0.003) - side * 0.12;
        t.ball(start.x, start.y, side * 1.0);
        for _ in 0..300 {
            t.tick();
            assert!(!t.closed(SW), "angle {angle}: closed without contact");
            assert!(t.mechs.edges().is_empty());
        }
    }
}

/// REQ-VIS-002 (the face never moves): no drop, no slider, no spinner
/// state; a hard hit and the coil leave the collider exactly where it was.
#[test]
fn req_vis_002_face_never_moves() {
    let mut s = standup(v(0.01, 0.02, 0.0), 30.0).with_coil(CoilId(4));
    s.params.kick_speed_m_s = Some(5.0);
    s.params.threshold_speed_m_s = Some(0.1);
    let mut t = Table::new(&[s], world(&[]), 0.0);
    assert_eq!(t.mechs.kind(0), Some(MechKind::StandupTarget));
    assert_eq!(t.mechs.drop_target_down(0), None);
    assert_eq!(t.mechs.drop_target_offset_m(0), None);
    assert_eq!(t.mechs.slider_state(0), None);
    assert_eq!(t.mechs.spinner_state(0), None);
    assert_eq!(t.mechs.spinner_pulses(0), 0);
    let probes = [v(0.1, 0.0, 0.01), v(0.01, 0.02, 0.1), v(-0.05, 0.05, 0.016)];
    let before: Vec<_> = probes
        .iter()
        .map(|&p| t.mechs.closest_point(0, 0.0, p).unwrap())
        .collect();
    let bounds = t.mechs.swept_bounds(0);
    let start = v(0.01, 0.02, 0.0) + dir(30.0) * 0.08;
    t.ball(start.x, start.y, -dir(30.0) * 4.0);
    t.mechs.fire_coil(CoilId(4), 50);
    for _ in 0..200 {
        t.tick();
        assert_eq!(t.mechs.max_surface_speed(0), 0.0);
        assert_eq!(t.mechs.swept_bounds(0), bounds);
        assert_eq!(t.mechs.drop_target_down(0), None);
    }
    for (p, b) in probes.iter().zip(&before) {
        assert_eq!(t.mechs.closest_point(0, 0.0, *p).unwrap(), *b);
    }
    assert_eq!(t.mechs.velocity_at(0, 0.0, probes[0]), Vec3::ZERO);
    assert_eq!(t.mechs.inverse_mass_at(0, 0.0, probes[0], Vec3::X), 0.0);
    assert_eq!(t.mechs.material(0), pin_core::Material::Plastic);
}

/// REQ-VIS-001: the collider is the drop target's raised box with the
/// `[mechs.drop_target]` defaults and the per-mech size overrides, for a
/// sweep of angles, sizes and positions.
#[test]
fn req_vis_001_collider_box_matches_parameters() {
    let d = PhysicsDefaults::builtin();
    assert_eq!(
        [
            d.mechs.drop_target.length,
            d.mechs.drop_target.height,
            d.mechs.drop_target.thickness
        ],
        DEFAULT_SIZE
    );
    for angle in [0.0f32, 30.0, 90.0, 180.0, 271.0] {
        for (size, over) in [
            (DEFAULT_SIZE, false),
            ([0.04, 0.02, 0.008], true),
            ([0.012, 0.05, 0.003], true),
        ] {
            for pos in [Vec3::ZERO, v(0.1, -0.2, 0.0), v(-0.15, 0.3, 0.01)] {
                let mut s = standup(pos, angle);
                if over {
                    s.params.length = Some(size[0] * 1.0e3);
                    s.params.height = Some(size[1] * 1.0e3);
                    s.params.thickness = Some(size[2] * 1.0e3);
                }
                let set = MechSet::new(&[s], &d).unwrap();
                let u = dir(angle);
                let side = Vec3::Z.cross(u);
                let mid = pos + Vec3::Z * (0.5 * size[1]);
                // Face, back, ends and top at their analytic distances.
                for (p, want) in [
                    (mid + u * 0.1, 0.1 - 0.5 * size[2]),
                    (mid - u * 0.1, 0.1 - 0.5 * size[2]),
                    (mid + side * 0.1, 0.1 - 0.5 * size[0]),
                    (mid + Vec3::Z * 0.1, 0.1 - 0.5 * size[1]),
                ] {
                    let c = set.closest_point(0, 0.0, p).unwrap();
                    assert!(
                        (c.distance - want).abs() < 2.0e-6,
                        "angle {angle} size {size:?}: {} vs {want}",
                        c.distance
                    );
                    let analytic = box_distance(pos, angle, size, p);
                    assert!((c.distance - analytic).abs() < 2.0e-6);
                }
                let (lo, hi) = set.swept_bounds(0);
                assert!((lo.z - pos.z).abs() < 1.0e-6 && (hi.z - pos.z - size[1]).abs() < 1.0e-6);
            }
        }
    }
}

/// REQ-VIS-001: with equal parameters, a stand-up target's box is the
/// raised drop target's box (same collider geometry, same material).
#[test]
fn req_vis_001_same_box_as_a_raised_drop_target() {
    let d = PhysicsDefaults::builtin();
    let mut drop = MechSpec::new(MechKind::DropTarget, v(0.05, 0.1, 0.0));
    drop.params.angle_deg = Some(63.0);
    let mut up = drop;
    up.kind = MechKind::StandupTarget;
    let set = MechSet::new(&[drop, up], &d).unwrap();
    for p in [v(0.2, 0.1, 0.01), v(0.05, 0.3, 0.02), v(0.0, 0.0, 0.1)] {
        assert_eq!(set.closest_point(0, 0.0, p), set.closest_point(1, 0.0, p));
    }
    assert_eq!(set.material(0), set.material(1));
    assert_eq!(set.layer_mask(0), set.layer_mask(1));
}

/// REQ-VIS-001: `layer` selects the collision layer; a ball on another
/// layer passes through without closing the switch, one on the target's
/// layer is stopped and closes it.
#[test]
fn req_vis_001_layer_selects_the_colliding_balls() {
    let floor1 = (v(0.0, 0.0, -0.05), v(0.5, 0.5, 0.05), layers::UPPER_DECK);
    for (target_layer, ball_layer) in [(0u8, 0u8), (1, 0), (0, 1), (1, 1)] {
        let mut s = standup(Vec3::ZERO, 0.0);
        s.params.layer = Some(target_layer);
        let mut t = Table::new(&[s], world(&[floor1]), 0.0);
        assert_eq!(t.mechs.layer_mask(0), layers::layer_bit(target_layer));
        let h = t.ball(0.08, 0.0, v(-1.0, 0.0, 0.0));
        t.solver.ball_mut(h).unwrap().layer = ball_layer;
        let mut ever = false;
        for _ in 0..300 {
            t.tick();
            ever |= t.closed(SW);
        }
        let x = t.get(h).position.x;
        if target_layer == ball_layer {
            assert!(ever, "same layer {target_layer}: switch never closed");
            assert!(x > 0.0, "same layer: bounced back");
        } else {
            assert!(!ever, "layers {target_layer}/{ball_layer}: closed");
            assert!(x < -0.05, "other layer: passes through ({x})");
        }
    }
}

/// R11: hostile size parameters (NaN, inf, 0, negative, 10 m) are
/// `MechError::BadParameter` naming the field; a bad layer or position is
/// refused; nothing panics.
#[test]
fn req_vis_001_bad_parameters_are_errors() {
    let d = PhysicsDefaults::builtin();
    for bad in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.0,
        -1.0,
        10_000.0,
    ] {
        for name in ["length", "height", "thickness"] {
            let mut s = standup(Vec3::ZERO, 90.0);
            match name {
                "length" => s.params.length = Some(bad),
                "height" => s.params.height = Some(bad),
                _ => s.params.thickness = Some(bad),
            }
            let ok = standup(v(0.1, 0.0, 0.0), 0.0);
            let e = MechSet::new(&[ok, s], &d).err();
            assert_eq!(
                e,
                Some(MechError::BadParameter { mech: 1, name }),
                "{name} = {bad}"
            );
        }
    }
    let mut s = standup(Vec3::ZERO, f32::NAN);
    assert_eq!(
        MechSet::new(&[s], &d).err(),
        Some(MechError::BadParameter {
            mech: 0,
            name: "angle_deg"
        })
    );
    s.params.angle_deg = None;
    s.params.layer = Some(8);
    assert_eq!(
        MechSet::new(&[s], &d).err(),
        Some(MechError::BadParameter {
            mech: 0,
            name: "layer"
        })
    );
    let p = standup(v(f32::NAN, 0.0, 0.0), 0.0);
    assert_eq!(
        MechSet::new(&[p], &d).err(),
        Some(MechError::BadPosition { mech: 0 })
    );
    // 0.5 m (the solver's largest size) is still accepted.
    let mut big = standup(Vec3::ZERO, 0.0);
    big.params.length = Some(500.0);
    assert!(MechSet::new(&[big], &d).is_ok());
    // Speeds and the coil are ignored, whatever their value.
    let mut ignored = standup(Vec3::ZERO, 0.0).with_coil(CoilId(1));
    ignored.params.kick_speed_m_s = Some(f32::NAN);
    ignored.params.threshold_speed_m_s = Some(-3.0);
    assert!(MechSet::new(&[ignored], &d).is_ok());
}

/// REQ-VIS-001: the switch bit and its edges go through the generic path
/// and are shared with other mechs in switch order; a mech without a
/// switch reports nothing.
#[test]
fn req_vis_001_switch_bitset_and_edges() {
    let a = standup(Vec3::ZERO, 0.0);
    let mut b = MechSpec::new(MechKind::StandupTarget, v(0.0, 0.2, 0.0));
    b.params.angle_deg = Some(0.0);
    let mut t = Table::new(&[a, b], world(&[]), 0.0);
    t.ball(0.06, 0.0, v(-1.0, 0.0, 0.0));
    let h2 = t.ball(0.06, 0.2, v(-1.0, 0.0, 0.0));
    let mut closed_tick = None;
    for i in 0..200 {
        t.tick();
        if t.mechs
            .edges()
            .contains(&(SwitchId(SW), SwitchEdge::Closed))
        {
            closed_tick.get_or_insert(i);
            assert!(t.mechs.mech_switch_closed(0));
        }
        let mut bits = [0u64; 4];
        t.mechs.switch_states(&mut bits);
        assert_eq!(
            bits[1] & (1 << (SW - 64)) != 0,
            t.mechs.mech_switch_closed(0)
        );
        assert!(t.mechs.edges().iter().all(|(s, _)| *s == SwitchId(SW)));
    }
    assert!(closed_tick.is_some());
    assert!(
        t.get(h2).position.x > 0.0,
        "the switchless target still collides"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(48))]

    /// REQ-VIS-006 (R7): random sizes, orientations and ball states never
    /// panic and never leave the ball inside the box.
    #[test]
    fn req_vis_006_ball_never_inside_the_box(
        length in 5.0f32..80.0,
        height in 28.0f32..60.0,
        thickness in 2.0f32..20.0,
        angle in 0.0f32..360.0,
        approach in -70.0f32..70.0,
        offset in -0.03f32..0.03,
        speed in 0.05f32..5.0,
        spin in -50.0f32..50.0,
    ) {
        let mut s = standup(Vec3::ZERO, angle);
        s.params.length = Some(length);
        s.params.height = Some(height);
        s.params.thickness = Some(thickness);
        let size = [length * 1.0e-3, height * 1.0e-3, thickness * 1.0e-3];
        let mut t = Table::new(&[s], world(&[]), 6.5);
        let incoming = -dir(angle + approach);
        let side = Vec3::Z.cross(incoming);
        let start = -incoming * 0.12 + side * offset;
        prop_assume!(box_distance(Vec3::ZERO, angle, size, v(start.x, start.y, radius(STEEL)))
            > radius(STEEL) + 1.0e-3);
        let h = t.ball(start.x, start.y, incoming * speed);
        t.solver.ball_mut(h).unwrap().angular_velocity = v(0.0, 0.0, spin);
        let r = radius(STEEL);
        for _ in 0..400 {
            t.tick();
            let Some(b) = t.solver.ball(h) else { break };
            let gap = box_distance(Vec3::ZERO, angle, size, b.position) - r;
            prop_assert!(gap > -5.0e-4, "ball inside the box: gap {gap}");
            prop_assert!(b.position.is_finite());
        }
    }
}
