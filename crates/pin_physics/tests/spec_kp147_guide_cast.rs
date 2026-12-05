//! Black-box spec tests for #330 / KP-147: SPEC §2.1 guide cast, sliding limit (N1).
//!
//! A sphere grazing a straight guide wall at a very shallow closing angle from inside the
//! 10 um skin must never end deeper than the fixed -10 um sliding limit, never report a contact
//! while separating, and must be deterministic.

#![allow(clippy::manual_range_contains)]

use glam::Vec3;
use pin_physics::world::{CubicSpline, GuideCast, GuideCurve, GuideHit};
use proptest::prelude::*;

const BALL: f32 = 0.0135;
const SKIN: f32 = 1.0e-5;
const TOL: f32 = 2.0e-6;

fn wall() -> GuideCurve {
    let pts: Vec<Vec3> = (0..=20)
        .map(|i| Vec3::new(0.05 * i as f32, 0.0, 0.0))
        .collect();
    GuideCurve::new(CubicSpline::interpolate(&pts).unwrap(), 0.03).unwrap()
}

#[derive(Debug)]
struct Resolved {
    hit: Option<GuideHit>,
    time: f32,
    casts: u32,
    steps: u32,
    max_time: f32,
    closing: f32,
}

#[allow(clippy::too_many_arguments)]
fn resolve(gap: f32, angle: f32, speed: f32, along: f32, travel: f32) -> Resolved {
    let curve = wall();
    let start = Vec3::new(along, BALL + gap, BALL);
    let vel = Vec3::new(libm::cosf(angle), libm::sinf(angle), 0.0) * speed;
    let closing = -vel.y;
    let max_time = travel / speed;
    let mut elapsed = 0.0f32;
    let mut casts;
    let mut steps = 0u32;
    for i in 0..1000u32 {
        let from = start + vel * elapsed;
        let remaining = max_time - elapsed;
        let r = curve.cast_sphere(from, BALL, vel, remaining, None);
        let (r2, n) = curve.cast_sphere_counted(from, BALL, vel, remaining, None);
        assert_eq!(r, r2, "counted variant must agree");
        assert!(n <= 32, "closest-point evaluations {n} > 32");
        casts = i + 1;
        steps += n;
        match r {
            None => {
                return Resolved {
                    hit: None,
                    time: max_time,
                    casts,
                    steps,
                    max_time,
                    closing,
                };
            }
            Some(GuideCast::Contact(h)) => {
                return Resolved {
                    hit: Some(h),
                    time: elapsed + h.time,
                    casts,
                    steps,
                    max_time,
                    closing,
                };
            }
            Some(GuideCast::Advance { time }) => {
                assert!(
                    time > 0.0 && time < remaining,
                    "bad advance {time} of {remaining}"
                );
                elapsed += time;
            }
        }
    }
    panic!("resolve did not terminate in 1000 casts");
}

/// Assertions shared by the regression pins and the graze proptest.
fn check_graze(gap: f32, angle: f32, speed: f32, along: f32, travel: f32) {
    let r = resolve(gap, angle, speed, along, travel);
    assert!(r.casts <= 2, "casts {} > 2: {r:?}", r.casts);
    assert!(r.steps <= 8, "steps {} > 8: {r:?}", r.steps);
    match r.hit {
        Some(h) => {
            assert!(r.closing > 0.0, "contact while not closing: {r:?}");
            let gap_at = gap - r.closing * r.time;
            assert!(
                gap_at >= -SKIN - TOL && gap_at <= SKIN + TOL,
                "gap_at {gap_at}: {r:?}"
            );
            assert!(
                (h.normal.length() - 1.0).abs() < 1e-5,
                "normal not unit: {r:?}"
            );
            assert!((h.normal - Vec3::Y).length() < 1e-3, "normal not +Y: {r:?}");
        }
        None => {
            let end = gap - r.closing * r.max_time;
            assert!(
                end >= -SKIN - TOL,
                "left deep inside wall, end gap {end}: {r:?}"
            );
        }
    }
}

/// SPEC §2.1 guide cast, N1 sliding limit: first known failing graze input.
#[test]
fn kp147_graze_ci_input() {
    check_graze(0.0, -0.00013115104, 0.05, 0.6875021, 0.16284361);
}

/// SPEC §2.1 guide cast, N1 sliding limit: a graze that returned free while sunk.
#[test]
fn kp147_graze_none_case_input() {
    check_graze(0.0, -9.900774e-5, 11.541877, 0.33750266, 0.12767525);
}

/// SPEC §2.1 guide cast, N1 sliding limit: third known graze input.
#[test]
fn kp147_graze_third_input() {
    check_graze(0.0, -8.8778674e-5, 30.65844, 0.66250265, 0.17684664);
}

/// SPEC §2.1 guide cast, determinism: identical casts give bit-identical results.
#[test]
fn kp147_graze_repeatable() {
    let cases = [
        (
            0.0f32,
            -0.00013115104f32,
            0.05f32,
            0.6875021f32,
            0.16284361f32,
        ),
        (0.0, -9.900774e-5, 11.541877, 0.33750266, 0.12767525),
        (0.0, -8.8778674e-5, 30.65844, 0.66250265, 0.17684664),
    ];
    let curve = wall();
    for (gap, angle, speed, along, travel) in cases {
        let start = Vec3::new(along, BALL + gap, BALL);
        let vel = Vec3::new(libm::cosf(angle), libm::sinf(angle), 0.0) * speed;
        let first = curve.cast_sphere(start, BALL, vel, travel / speed, None);
        for _ in 0..3 {
            assert_eq!(
                first,
                curve.cast_sphere(start, BALL, vel, travel / speed, None)
            );
        }
    }
}

/// 400 cases, or `PROPTEST_CASES` when set (an explicit `with_cases` would ignore the variable).
fn cfg() -> ProptestConfig {
    let cases = std::env::var("PROPTEST_CASES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(400);
    ProptestConfig {
        cases,
        max_global_rejects: 10_000_000,
        ..ProptestConfig::default()
    }
}

proptest! {
    #![proptest_config(cfg())]

    /// SPEC §2.1 guide cast, N1 sliding limit and lower-bound steps: inside-skin grazes.
    #[test]
    fn prop_kp147_inside_skin_graze(
        gap in prop_oneof![Just(0.0f32), 0.0f32..2.0e-5],
        angle in prop_oneof![-1.0e-3f32..-1.0e-5, -0.01f32..0.01],
        speed in 0.05f32..40.0,
        along in 0.3f32..0.7,
        travel in 0.001f32..0.2,
    ) {
        check_graze(gap, angle, speed, along, travel);
        let r = resolve(gap, angle, speed, along, travel);
        if r.hit.is_some() && r.closing > 2.0e-3 * speed {
            let gap_at = gap - r.closing * r.time;
            prop_assert!(gap_at >= -TOL, "clearly closing ball sank into skin: {gap_at}");
        }
    }

    /// SPEC §2.1 guide cast: a clearly closing ball is stopped at the wall.
    #[test]
    fn prop_kp147_clearly_closing_hits_at_the_wall(
        gap in 0.0f32..0.05,
        angle in -1.5f32..-0.05,
        speed in 0.1f32..20.0,
        along in 0.3f32..0.7,
    ) {
        // The contact point must lie on the wall (x in [0.05, 0.95]); a shallow ray that
        // reaches y = 0 only beyond the wall's end legitimately has no contact.
        let contact_x = along + gap / libm::tanf(-angle);
        prop_assume!((0.05..=0.95).contains(&contact_x));
        let travel = (gap + 0.01) / (-libm::sinf(angle));
        let r = resolve(gap, angle, speed, along, travel);
        prop_assert!(r.hit.is_some(), "no contact: {:?}", r);
        let gap_at = gap - r.closing * r.time;
        prop_assert!((-TOL..=SKIN + TOL).contains(&gap_at), "gap_at {gap_at}: {:?}", r);
        prop_assert!(r.time <= gap / r.closing + 1.0e-6 / r.closing, "late contact: {:?}", r);
    }

    /// SPEC §2.1 guide cast, N1: a separating sphere is always free.
    #[test]
    fn prop_kp147_separating_is_free(
        gap in 0.0f32..2.0e-5,
        angle in 0.001f32..1.5,
        speed in 0.05f32..40.0,
        along in 0.3f32..0.7,
        travel in 0.001f32..0.2,
    ) {
        let r = resolve(gap, angle, speed, along, travel);
        prop_assert!(r.hit.is_none(), "contact while separating: {:?}", r);
    }
}
