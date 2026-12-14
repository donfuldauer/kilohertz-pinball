//! KP-128, REQ-FEEL-001. Use the KP-007 cradle and stroke measurements
//! from `feel_util.rs` and sample the full restated contact range.
#[path = "feel_util.rs"]
mod feel;

use feel::*;
use pin_core::PhysicsDefaults;

/// Cradled full shot at 35, 50, 70 and 85 % of the bat, left and right:
/// inside the Appendix C exit-speed window, the mirror flipper within
/// 0.01 m/s of the left one.
#[test]
fn cradled_full_shot_is_inside_the_exit_window_left_and_right() {
    let w = PhysicsDefaults::builtin()
        .feel_windows
        .flipper_exit_speed_m_s;
    let c = Candidate::shipped();
    let left = cradle_speeds(&c, Side::Left);
    let right = cradle_speeds(&c, Side::Right);
    for ((f, l), r) in FRACTIONS.iter().zip(left).zip(right) {
        println!("cradled shot at {f}: left {l:.3} m/s, right {r:.3} m/s");
        assert!(w.contains(l), "{f}: {l} m/s outside {}–{}", w.min, w.max);
        assert!(w.contains(r), "{f}: {r} m/s outside {}–{}", w.min, w.max);
        assert!((l - r).abs() <= 0.01, "{f}: mirror differs, {l} vs {r}");
    }
    // A shot further out on the bat (up to 70 %) leaves faster.
    assert!(left[0] < left[1] && left[1] < left[2], "{left:?}");
}

/// Unloaded stroke rest → EOS strictly inside 20–35 ms on the 1 ms grid
/// (the EOS still closed at the end of the 20th tick), left and right in
/// step.
#[test]
fn stroke_time_is_inside_the_window_left_and_right_in_step() {
    let w = PhysicsDefaults::builtin()
        .feel_windows
        .flipper_stroke_time_ms;
    let c = Candidate::shipped();
    let left = stroke_ms(&c, Side::Left);
    let right = stroke_ms(&c, Side::Right);
    println!("stroke rest → EOS: left {left} ms, right {right} ms");
    assert_eq!(left, right, "mirror flippers are in step");
    assert!((left - 1) as f32 >= w.min, "stroke {left} ms");
    assert!((left as f32) <= w.max, "stroke {left} ms");
}

/// The rig measures what the table loader builds: the candidate's tuning is
/// `FlipperTuning::from_params` of the shipped parameters, which is the
/// default tuning, so `FlipperSet::new` rigs see the same flipper.
#[test]
fn the_rig_builds_the_loader_flipper() {
    let c = Candidate::shipped();
    assert_eq!(
        c.tuning(),
        pin_physics::flipper::FlipperTuning::default(),
        "the default tuning is the shipped file's"
    );
    let rig = candidate_rig(&c, Side::Left);
    assert_eq!(rig.flippers.tuning(), &c.tuning());
    // A stronger coil (shorter rise) gives a faster shot and a shorter
    // stroke: the rig responds to the tuning it is given.
    let quick = Candidate {
        rise_ms: c.rise_ms * 0.5,
        ..c
    };
    assert!(stroke_ms(&quick, Side::Left) < stroke_ms(&c, Side::Left));
    assert!(cradle_shot(&quick, Side::Left, 0.5) > cradle_shot(&c, Side::Left, 0.5));
}

/// Sweep both bats at one-percent intervals, including the endpoints
/// of the wide power range and of the narrower target range.
#[test]
fn cradled_full_shot_meets_the_restated_feel_window() {
    let c = Candidate::shipped();
    for pct in 35..=85 {
        let contact = pct as f32 / 100.0;
        let left = cradle_shot(&c, Side::Left, contact);
        let right = cradle_shot(&c, Side::Right, contact);
        assert!((left - right).abs() <= 0.01, "{pct}%: {left} vs {right}");
        for speed in [left, right] {
            assert!((4.0..=7.0).contains(&speed), "{pct}%: {speed}");
            if (50..=70).contains(&pct) {
                assert!((4.5..=5.5).contains(&speed), "{pct}%: {speed}");
            }
        }
    }
}
