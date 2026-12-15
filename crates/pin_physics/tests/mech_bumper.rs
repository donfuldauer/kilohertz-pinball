//! Verification 1 (bumper ring response) and 6 (sling exit speed) of
//! Subphase 2.4.

#[path = "mech_util.rs"]
mod util;

use glam::Vec3;
use pin_core::SwitchEdge;
use pin_core::fmath::{max_f32, min_f32};
use pin_core::ids::{CoilId, SwitchId};
use pin_core::schema::table::MechKind;
use pin_physics::mech::MechSpec;
use util::*;

const RING: u16 = 40;
const COIL: CoilId = CoilId(3);

/// A ball sent at the bumper from `angle` (rad) at `speed`; the coil fires
/// on the tick after the ring switch closes. Returns (ticks to contact,
/// exit speed, exit radial speed, max angle between exit velocity and the
/// radial direction).
fn bumper_shot(angle: f32, speed: f32) -> (u64, f32, f32) {
    let spec = MechSpec::new(MechKind::Bumper, Vec3::ZERO)
        .with_coil(COIL)
        .with_switch(SwitchId(RING));
    let mut t = Table::new(&[spec], world(&[]), 0.0);
    let dir = Vec3::new(libm::cosf(angle), libm::sinf(angle), 0.0);
    let start = dir * 0.1;
    let h = t.ball(start.x, start.y, -dir * speed);
    let mut contact = None;
    for i in 0..400 {
        t.tick();
        if t.closed(RING) {
            assert!(
                t.mechs
                    .edges()
                    .contains(&(SwitchId(RING), SwitchEdge::Closed)),
                "closing edge on the contact tick"
            );
            contact = Some(i);
            break;
        }
    }
    let contact = contact.expect("ring switch closed");
    // The ball touches the ring on the closing tick.
    let b = t.get(h);
    let gap = (b.position.truncate().length()) - 0.030 - radius(STEEL);
    assert!(
        gap < 0.004,
        "ball near the ring when the switch closes: {gap}"
    );
    t.mechs.fire_coil(COIL, 20);
    for _ in 0..30 {
        t.tick();
    }
    let b = t.get(h);
    let n = b.position.truncate().normalize().extend(0.0);
    let out = b.velocity.truncate().length();
    (contact, out, b.velocity.dot(n))
}

#[test]
fn bumper_kick_is_in_the_feel_window_and_symmetric() {
    let mut speeds = Vec::new();
    for k in 0..16 {
        let a = k as f32 * core::f32::consts::TAU / 16.0 + 0.1;
        let (_, out, radial) = bumper_shot(a, 1.0);
        assert!((1.0..=2.25).contains(&out), "exit {out} at angle {a}");
        assert!(radial > 0.97 * out, "leaves radially: {radial} of {out}");
        speeds.push(out);
    }
    let lo = speeds.iter().copied().fold(f32::INFINITY, min_f32);
    let hi = speeds.iter().copied().fold(0.0, max_f32);
    println!("bumper exit speed (1.0 m/s approach, 16 angles): {lo:.4}..{hi:.4} m/s");
    assert!((hi - lo) / lo < 0.05, "rotational symmetry: {lo}..{hi}");
}

#[test]
fn bumper_exit_speed_over_approach_speeds() {
    for speed in [0.3f32, 0.6, 1.0, 1.5, 2.0] {
        let (_, out, _) = bumper_shot(0.7, speed);
        println!("bumper: approach {speed} m/s -> exit {out:.3} m/s");
        assert!(
            (1.0..=2.25).contains(&out),
            "exit {out} at approach {speed}"
        );
    }
}

#[test]
fn ring_switch_opens_after_contact_and_no_kick_without_coil() {
    let spec = MechSpec::new(MechKind::Bumper, Vec3::ZERO)
        .with_coil(COIL)
        .with_switch(SwitchId(RING));
    let mut t = Table::new(&[spec], world(&[]), 0.0);
    let h = t.ball(0.1, 0.0, Vec3::new(-1.0, 0.0, 0.0));
    let mut closed_ticks = 0;
    let mut opened = false;
    for _ in 0..400 {
        t.tick();
        if t.closed(RING) {
            closed_ticks += 1;
        } else if closed_ticks > 0 {
            opened = true;
        }
    }
    assert!(closed_ticks >= 1 && opened);
    // Passive rebound only: slower than the approach (no energy added).
    assert!(t.get(h).velocity.length() < 1.0);
    // A coil pulse with no ball nearby does nothing.
    t.mechs.fire_coil(COIL, 10);
    let before = t.get(h).velocity;
    t.tick();
    let after = t.get(h).velocity;
    assert!((after - before).length() < 0.01);
}

const SLING_SW: u16 = 41;
const SLING_COIL: CoilId = CoilId(4);

/// A ball at `speed` hitting a sling (face toward +x at x = 0) at `incidence`
/// from the normal; the coil fires when the sling switch closes.
fn sling_shot(incidence: f32, speed: f32) -> f32 {
    let mut spec = MechSpec::new(MechKind::Sling, Vec3::ZERO)
        .with_coil(SLING_COIL)
        .with_switch(SwitchId(SLING_SW));
    spec.params.angle_deg = Some(0.0);
    let mut t = Table::new(&[spec], world(&[]), 0.0);
    let d = Vec3::new(-libm::cosf(incidence), libm::sinf(incidence), 0.0);
    let start = Vec3::new(0.005 + radius(STEEL), 0.0, 0.0) - d * 0.06;
    let h = t.ball(start.x, start.y, d * speed);
    let mut fired = false;
    for _ in 0..300 {
        t.tick();
        if !fired && t.closed(SLING_SW) {
            t.mechs.fire_coil(SLING_COIL, 30);
            fired = true;
        }
    }
    assert!(fired, "sling switch closed");
    t.get(h).velocity.truncate().length()
}

#[test]
fn sling_exit_speed_is_in_the_feel_window() {
    for speed in [0.3f32, 0.6, 1.0, 1.5] {
        for inc in [0.0f32, 0.4, 0.8] {
            let out = sling_shot(inc, speed);
            println!("sling: approach {speed} m/s at {inc} rad -> exit {out:.3} m/s");
            assert!(
                (1.15..=2.75).contains(&out),
                "exit {out} (approach {speed}, {inc} rad)"
            );
        }
    }
}

/// Head-on sling shot from `gap` (m) at `speed`, coil fired `delay` ticks
/// after the switch closes; exit speed 40 ms after the fire.
fn sling_phase(speed: f32, gap: f32, delay: u32) -> f32 {
    let mut spec = MechSpec::new(MechKind::Sling, Vec3::ZERO)
        .with_coil(SLING_COIL)
        .with_switch(SwitchId(SLING_SW));
    spec.params.angle_deg = Some(0.0);
    let mut t = Table::new(&[spec], world(&[]), 0.0);
    let h = t.ball(0.005 + radius(STEEL) + gap, 0.0, v(-speed, 0.0, 0.0));
    let mut fire_at = None;
    for i in 0..600u32 {
        t.tick();
        if fire_at.is_none() && t.closed(SLING_SW) {
            fire_at = Some(i + delay);
        }
        if fire_at == Some(i) {
            t.mechs.fire_coil(SLING_COIL, 30);
        }
        if fire_at.is_some_and(|f| i == f + 40) {
            break;
        }
    }
    assert!(fire_at.is_some());
    t.get(h).velocity.truncate().length()
}

#[test]
fn sling_window_over_approach_speed_phase_and_latency() {
    let (mut lo, mut hi) = (f32::INFINITY, 0.0f32);
    for k in 1..=15 {
        let speed = k as f32 * 0.2;
        for g in 0..6 {
            for delay in 0..2 {
                let out = sling_phase(speed, 0.002 + g as f32 * 0.00037, delay);
                assert!(
                    (1.15..=2.75).contains(&out),
                    "exit {out} (approach {speed}, gap {g}, delay {delay})"
                );
                lo = min_f32(lo, out);
                hi = max_f32(hi, out);
            }
        }
    }
    println!("sling exit over 0.2–3 m/s, 6 phases, coil 0–1 ticks late: {lo:.3}..{hi:.3} m/s");
}

fn pop() -> MechSpec {
    MechSpec::new(MechKind::Bumper, Vec3::ZERO)
        .with_coil(COIL)
        .with_switch(SwitchId(RING))
}

#[test]
fn a_single_stroke_reaches_both_balls_but_not_a_late_arrival() {
    let mut t = Table::new(&[pop()], world(&[]), 0.0);
    let d = 0.030 + radius(STEEL);
    let left = t.ball(-d, 0., Vec3::ZERO);
    let right = t.ball(d, 0., Vec3::ZERO);
    let late = t.ball(0., d + 0.012, -Vec3::Y);
    t.mechs.fire_coil(COIL, 20);
    t.tick();
    assert!(t.get(right).velocity.x > 1.0 && t.get(left).velocity.x < -1.0);
    let mut contact = false;
    for _ in 0..16 {
        t.tick();
        assert!(t.mechs.coil_on(COIL));
        contact |= t.closed(RING);
    }
    assert!(contact, "a late ball should reach the actual ring");
    assert!(
        (0.0..1.0).contains(&t.get(late).velocity.y),
        "passive rebound"
    );
}

#[test]
fn pulse_and_held_bumper_have_the_same_return_as_a_single_impulse() {
    // Four mm of free travel, as in a tight rebound against a post. A
    // stroke drives the ball out, the wall returns it during the pulse.
    let path = |ms, hold| {
        let wall = (v(0.066, 0., 0.), v(0.005, 0.1, 0.05), 1);
        let mut t = Table::new(&[pop()], world(&[wall]), 0.);
        let h = t.ball(0.030 + radius(STEEL), 0., Vec3::ZERO);
        t.mechs.fire_coil(COIL, ms);
        if hold {
            t.mechs.hold_coil(COIL, true);
        }
        let mut samples = Vec::new();
        for tick in 0..40 {
            if tick == 5 && ms > 1 {
                t.mechs.fire_coil(COIL, 20);
            }
            t.tick();
            samples.push((t.get(h).position, t.get(h).velocity, t.closed(RING)));
        }
        samples
    };
    let impulse = path(1, false);
    assert!(impulse[0].1.x > 1.0);
    // Steel on wood returns at e = 0.25, with minor rolling losses.
    assert!(
        impulse
            .iter()
            .any(|s| (s.1.x / impulse[0].1.x + 0.25).abs() < 0.01)
    );
    assert!(impulse[1..].iter().any(|s| s.2), "ball returns to ring");
    for hold in [false, true] {
        for (i, (sample, expected)) in path(20, hold).iter().zip(&impulse).enumerate() {
            assert_eq!(
                sample,
                expected,
                "powered again at tick {}, held={hold}",
                i + 1
            );
        }
    }
}

#[test]
fn held_empty_stroke_cannot_kick_until_released_and_rearmed() {
    let mut t = Table::new(&[pop()], world(&[]), 0.);
    t.mechs.hold_coil(COIL, true);
    t.tick();
    let h = t.ball(0.030 + radius(STEEL), 0., Vec3::ZERO);
    t.mechs.fire_coil(COIL, 20);
    t.tick();
    assert!(t.get(h).velocity.length() < 0.01);
    assert!(t.closed(RING));
    t.mechs.hold_coil(COIL, false);
    t.tick();
    t.mechs.fire_coil(COIL, 20);
    t.tick();
    assert!(t.get(h).velocity.x > 1.0);
}

#[test]
fn a_fast_glance_keeps_its_tangential_speed_and_can_outrun_the_ring() {
    let run = |pulse| {
        let mut t = Table::new(&[pop()], world(&[]), 0.);
        let h = t.ball(0.030 + radius(STEEL), 0., v(3., 5., 0.));
        t.mechs.fire_coil(COIL, pulse);
        t.tick();
        t.get(h).velocity
    };
    let fast = run(20);
    assert!(fast.y > 4.99);
    assert_eq!(
        fast,
        run(0),
        "no impulse or speed limiter beyond the stroke"
    );
}

#[test]
fn calibrated_strokes_match_slow_reversals_and_preserve_authored_power() {
    // Compare travel over the observed interval, rather than instantaneous
    // velocity at the point of contact. See #499 in DECISIONS for the
    // frame measurements, camera scale and endpoint uncertainty.
    let travel = |approach: f32, stroke: Option<f32>, ticks: u16| {
        let mut spec = pop();
        spec.params.kick_speed_m_s = stroke;
        let mut t = Table::new(&[spec], world(&[]), 0.);
        let h = t.ball(0.030 + radius(STEEL) + 0.0002, 0., -Vec3::X * approach);
        t.tick();
        assert!(t.closed(RING));
        let x = t.get(h).position.x;
        t.mechs.fire_coil(COIL, 20);
        for _ in 0..ticks {
            t.tick();
        }
        (t.get(h).position.x - x) / (DT * f32::from(ticks))
    };
    let standard = travel(0.7, None, 100);
    let electromechanical = travel(0.45, Some(0.85), 67);
    let aftermarket = travel(0.7, Some(1.7), 100);
    println!("mean outward m/s: default {standard}, EM {electromechanical}, custom {aftermarket}");
    assert!((0.96..=1.92).contains(&standard));
    assert!((0.56..=1.42).contains(&electromechanical));
    assert!(electromechanical < standard);
    assert!(aftermarket > 2.25, "no clipping of explicit ring speed");
    for i in 2..=30 {
        let exit = travel(i as f32 * 0.1, Some(0.85), 6);
        assert!((0.75..=2.25).contains(&exit), "EM exit {exit}");
    }
}

#[path = "mech_bumper/sling.rs"]
mod sling;
