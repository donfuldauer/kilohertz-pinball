//! KP-007 (#87) independent spec tests, REQ-FEEL-001 (SPEC §7.4a,
//! Appendix C): the shipped defaults sit inside the Appendix C feel
//! windows. A cradled full shot at 35, 50, 70 and 85 % of the bat leaves
//! within the 3–7 m/s window (not the 5.0 ± 0.5 m/s target, which is
//! #277 / KP-128's); the unloaded stroke takes 20–35 ms; every tunable
//! default lies inside its bounds; the `feel_windows` equal Appendix C.
//!
//! Black-box: written from the #87 brief and the public rustdoc only. Run
//! with `--nocapture` to see every measured value.

#[path = "spec_2_3_common.rs"]
mod common;
#[path = "spec_kp007_support/mod.rs"]
mod support;

use pin_core::PhysicsDefaults;
use pin_core::schema::physics::Tunable;
use pin_physics::flipper::FlipperTuning;
use support::{CONTACT_FRACTIONS, cradled_exit_speed, left_cfg, right_cfg, unloaded_stroke};

/// Appendix C feel windows (SPEC, verbatim data).
const STROKE_MS: (f32, f32) = (20.0, 35.0);
const FLIPPER_EXIT_M_S: (f32, f32) = (3.0, 7.0);
const BUMPER_EXIT_M_S: (f32, f32) = (1.0, 2.25);
const SLING_EXIT_M_S: (f32, f32) = (1.15, 2.75);

/// REQ-FEEL-001: cradled full shots on the shipped defaults, left flipper
/// and mirrored right flipper, at 35, 50, 70 and 85 % of the 76 mm bat:
/// exit speed (maximum ball speed in the 80 ticks after energising) inside
/// `feel_windows.flipper_exit_speed_m_s` (3–7 m/s).
#[test]
fn req_feel_001_cradled_shot_inside_exit_speed_window() {
    let w = PhysicsDefaults::builtin()
        .feel_windows
        .flipper_exit_speed_m_s;
    let mut out = Vec::new();
    for (side, cfg) in [
        ("left", left_cfg([-80.0, -300.0, 0.0])),
        ("right", right_cfg([80.0, -300.0, 0.0])),
    ] {
        for f in CONTACT_FRACTIONS {
            let v = cradled_exit_speed(&cfg, f);
            println!("REQ-FEEL-001 cradled shot {side} f = {f:.2}: exit {v:.3} m/s");
            if !w.contains(v) {
                out.push(format!("{side} f = {f}: {v:.3} m/s"));
            }
        }
    }
    assert!(out.is_empty(), "outside {}–{} m/s: {out:?}", w.min, w.max);
}

/// REQ-FEEL-001: the unloaded stroke (rest → EOS open, button closed before
/// tick 1, no ball) of the shipped defaults lies in
/// `feel_windows.flipper_stroke_time_ms` (20–35 ms), left and right in
/// step (same tick count, mirrored angles).
#[test]
fn req_feel_001_unloaded_stroke_inside_window_left_right_in_step() {
    let w = PhysicsDefaults::builtin()
        .feel_windows
        .flipper_stroke_time_ms;
    let tuning = FlipperTuning::default();
    let l = unloaded_stroke(&[left_cfg([-80.0, 0.0, 0.0])], tuning);
    let r = unloaded_stroke(&[right_cfg([80.0, 0.0, 0.0])], tuning);
    let tl = l.ticks.expect("left reaches EOS");
    let tr = r.ticks.expect("right reaches EOS");
    println!("REQ-FEEL-001 unloaded stroke: left {tl} ms, right {tr} ms");
    assert!(w.contains(tl as f32), "left stroke {tl} ms outside {w:?}");
    assert!(w.contains(tr as f32), "right stroke {tr} ms outside {w:?}");
    assert_eq!(tl, tr, "left and right in step");
    // Mirror: relative angles agree tick by tick (left −30 + θ, right
    // 210 − θ), angular velocities opposite.
    for (k, (a, b)) in l.trace.iter().zip(&r.trace).enumerate() {
        let (la, lw) = (f32::from_bits(a.0), f32::from_bits(a.1));
        let (ra, rw) = (f32::from_bits(b.0), f32::from_bits(b.1));
        let (rel_l, rel_r) = (la + 30.0, 210.0 - ra);
        assert!(
            (rel_l - rel_r).abs() <= 1.0e-3,
            "tick {k}: left {rel_l}° vs right {rel_r}°"
        );
        assert!(
            (lw + rw).abs() <= 1.0e-3 * pin_core::fmath::max_f32(lw.abs(), 1.0),
            "tick {k}: ω left {lw} vs right {rw}"
        );
    }
}

/// REQ-FEEL-001: every tunable default lies inside its bounds, and the
/// `feel_windows` equal the Appendix C windows.
#[test]
fn req_feel_001_tunable_defaults_in_bounds_and_windows_match_appendix_c() {
    let d = PhysicsDefaults::builtin();
    let t = d.tunables;
    let all: [(&str, Tunable); 11] = [
        ("flipper_inertia", t.flipper_inertia),
        ("flipper_power_torque", t.flipper_power_torque),
        ("flipper_hold_torque", t.flipper_hold_torque),
        (
            "flipper_return_spring_torque",
            t.flipper_return_spring_torque,
        ),
        ("flipper_stop_restitution", t.flipper_stop_restitution),
        ("flipper_rubber_damping", t.flipper_rubber_damping),
        ("rolling_resistance", t.rolling_resistance),
        ("globall_magnus_coeff", t.globall_magnus_coeff),
        ("magnet_remanence_tau_ms", t.magnet_remanence_tau_ms),
        ("flipper_coil_rise_ms", t.flipper_coil_rise_ms),
        ("flipper_coil_fall_ms", t.flipper_coil_fall_ms),
    ];
    for (name, x) in all {
        println!("{name}: {} in [{}, {}]", x.default, x.min, x.max);
        assert!(
            x.min.is_finite() && x.default.is_finite() && x.max.is_finite(),
            "{name} finite"
        );
        assert!(
            x.min <= x.default && x.default <= x.max,
            "{name}: {} not in [{}, {}]",
            x.default,
            x.min,
            x.max
        );
    }
    let w = d.feel_windows;
    for (name, got, want) in [
        (
            "flipper_stroke_time_ms",
            w.flipper_stroke_time_ms,
            STROKE_MS,
        ),
        (
            "flipper_exit_speed_m_s",
            w.flipper_exit_speed_m_s,
            FLIPPER_EXIT_M_S,
        ),
        (
            "bumper_exit_speed_m_s",
            w.bumper_exit_speed_m_s,
            BUMPER_EXIT_M_S,
        ),
        (
            "sling_exit_speed_m_s",
            w.sling_exit_speed_m_s,
            SLING_EXIT_M_S,
        ),
    ] {
        assert_eq!((got.min, got.max), want, "{name}");
    }
}
