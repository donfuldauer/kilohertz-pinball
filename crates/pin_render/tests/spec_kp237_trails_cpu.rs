//! Independent spec tests (KP-237, #534): the GPU-free part of `pin_render::trails`,
//! the parameters (`TrailParams`) and the per-ball position history (`TrailHistory`).
//!
//! Written from the brief's API contract alone. Time is the `tick` argument (1 tick =
//! 1 ms); nothing here sleeps or reads a clock (R6).
//!
//! Speeds: `distance / (dt ms)`; a teleport needs both `distance > TELEPORT_MIN_DISTANCE_M`
//! and `distance * 1000 / dt_ticks > TELEPORT_SPEED_M_S`.

use pin_core::snapshot::MAX_BALLS;
use pin_render::trails::{
    DEFAULT_LENGTH_MS, MAX_GAP_TICKS, MAX_LENGTH_MS, MIN_LENGTH_MS, SAMPLE_INTERVAL_TICKS,
    TELEPORT_MIN_DISTANCE_M, TELEPORT_SPEED_M_S, TRAIL_CAPACITY, TrailColor, TrailHistory,
    TrailParams, TrailPoint, TrailSample,
};
use proptest::prelude::*;

const R: f32 = 0.0135;

fn sample(x: f32, y: f32, layer: u8) -> Option<TrailSample> {
    Some(TrailSample {
        position: [x, y, 0.0],
        radius: R,
        tint: [0.5, 0.5, 0.5],
        layer,
    })
}

fn collect_vec(h: &TrailHistory, slot: usize, length_ms: u32) -> Vec<TrailPoint> {
    let mut out = vec![TrailPoint::default(); TRAIL_CAPACITY + 64];
    let n = h.collect(slot, length_ms, &mut out);
    assert!(n <= out.len());
    out.truncate(n);
    out
}

fn dist(a: &TrailPoint, b: &TrailPoint) -> f64 {
    let d = [
        f64::from(a.position[0]) - f64::from(b.position[0]),
        f64::from(a.position[1]) - f64::from(b.position[1]),
        f64::from(a.position[2]) - f64::from(b.position[2]),
    ];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

// ---- 1. defaults, constants, sanitized -------------------------------------

/// Test 1: the default parameters and the constants are exactly those of the contract.
#[test]
fn t1_defaults_and_constants() {
    let p = TrailParams::default();
    assert!(!p.enabled, "trails are off by default");
    assert_eq!(p.length_ms, 250);
    assert_eq!(p.opacity, 0.6);
    assert_eq!(p.color, TrailColor::BallTint);
    assert_eq!(p.fade, 1.0);
    assert_eq!(MIN_LENGTH_MS, 50);
    assert_eq!(MAX_LENGTH_MS, 1000);
    assert_eq!(DEFAULT_LENGTH_MS, 250);
    assert_eq!(TRAIL_CAPACITY, 256);
    assert_eq!(SAMPLE_INTERVAL_TICKS, 4);
    assert_eq!(TELEPORT_MIN_DISTANCE_M, 0.05);
    assert_eq!(TELEPORT_SPEED_M_S, 30.0);
    assert_eq!(MAX_GAP_TICKS, 1000);
}

/// Test 1: `sanitized` clamps each field.
#[test]
fn t1_sanitized_clamps_each_field() {
    let s = TrailParams {
        enabled: true,
        length_ms: 5,
        opacity: 1.5,
        color: TrailColor::Fixed([2.0, -1.0, 0.5]),
        fade: -0.25,
    }
    .sanitized();
    assert!(s.enabled);
    assert_eq!(s.length_ms, MIN_LENGTH_MS);
    assert_eq!(s.opacity, 1.0);
    assert_eq!(s.fade, 0.0);
    assert_eq!(s.color, TrailColor::Fixed([1.0, 0.0, 0.5]));
    let s = TrailParams {
        length_ms: 1_000_000,
        ..TrailParams::default()
    }
    .sanitized();
    assert_eq!(s.length_ms, MAX_LENGTH_MS);
    let ok = TrailParams {
        enabled: true,
        length_ms: 400,
        opacity: 0.3,
        color: TrailColor::Fixed([0.1, 0.2, 0.3]),
        fade: 0.7,
    };
    assert_eq!(ok.sanitized(), ok, "in-range values are untouched");
}

/// Test 1: NaN and infinity map to the field's default.
#[test]
fn t1_sanitized_maps_non_finite_to_defaults() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let s = TrailParams {
            opacity: bad,
            fade: bad,
            ..TrailParams::default()
        }
        .sanitized();
        assert_eq!(s.opacity, 0.6, "opacity {bad}");
        assert_eq!(s.fade, 1.0, "fade {bad}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(300))]

    /// Test 1: for any input (including NaN and infinities) `sanitized` lands in range and is
    /// idempotent.
    #[test]
    fn t1_sanitized_is_in_range_and_idempotent(
        enabled in any::<bool>(),
        length_ms in any::<u32>(),
        opacity in prop::num::f32::ANY,
        fade in prop::num::f32::ANY,
        fixed in any::<bool>(),
        c0 in prop::num::f32::ANY,
        c1 in prop::num::f32::ANY,
        c2 in prop::num::f32::ANY,
    ) {
        let p = TrailParams {
            enabled,
            length_ms,
            opacity,
            color: if fixed { TrailColor::Fixed([c0, c1, c2]) } else { TrailColor::BallTint },
            fade,
        };
        let s = p.sanitized();
        prop_assert_eq!(s.enabled, enabled);
        prop_assert!((MIN_LENGTH_MS..=MAX_LENGTH_MS).contains(&s.length_ms));
        prop_assert!(s.opacity.is_finite() && (0.0..=1.0).contains(&s.opacity));
        prop_assert!(s.fade.is_finite() && (0.0..=1.0).contains(&s.fade));
        if let TrailColor::Fixed(c) = s.color {
            for v in c {
                prop_assert!(v.is_finite() && (0.0..=1.0).contains(&v));
            }
        }
        if (MIN_LENGTH_MS..=MAX_LENGTH_MS).contains(&length_ms) {
            prop_assert_eq!(s.length_ms, length_ms);
        }
        prop_assert_eq!(s.sanitized(), s);
    }
}

// ---- 2. ring ----------------------------------------------------------------

/// Test 2: more than `TRAIL_CAPACITY` samples spaced `SAMPLE_INTERVAL_TICKS` apart never
/// give more than `TRAIL_CAPACITY` points, ordered oldest to newest by tick, and the
/// newest sample is kept.
#[test]
fn t2_ring_never_exceeds_capacity_and_is_ordered() {
    let mut h = TrailHistory::new();
    let n = TRAIL_CAPACITY * 3;
    for i in 0..n {
        let tick = 1 + i as u64 * SAMPLE_INTERVAL_TICKS;
        // 3 mm per 4 ms: 0.75 m/s, never a teleport.
        h.record(tick, &[sample(0.003 * i as f32, 0.2, 0)]);
        let pts = collect_vec(&h, 0, MAX_LENGTH_MS);
        assert!(pts.len() <= TRAIL_CAPACITY, "count {} at i={i}", pts.len());
        assert!(!pts.is_empty());
        for w in pts.windows(2) {
            assert!(w[0].tick < w[1].tick, "oldest first");
        }
        assert_eq!(pts.last().unwrap().tick, tick, "newest point is last");
    }
    let pts = collect_vec(&h, 0, MAX_LENGTH_MS);
    // 1000 ms of history at 4 ms spacing: 251 points (ages 0, 4, ... 1000).
    assert_eq!(pts.len(), 251, "all points inside 1000 ms are returned");
    assert!(pts.len() <= TRAIL_CAPACITY);
}

// ---- 3. length --------------------------------------------------------------

fn history_every_10ms_for_2s() -> (TrailHistory, u64) {
    let mut h = TrailHistory::new();
    let mut last = 0;
    for i in 1..=200u64 {
        last = i * 10;
        h.record(last, &[sample(0.001 * i as f32 * 10.0 * 0.1, 0.3, 0)]);
    }
    (h, last)
}

/// Test 3: `collect` keeps exactly the points inside `length_ms` of the newest tick, and
/// always the newest point; lengths outside 50..=1000 behave as the nearest bound.
#[test]
fn t3_collect_restricts_to_length() {
    let (h, newest) = history_every_10ms_for_2s();
    assert_eq!(newest, 2000);
    for len in [50u32, 100, 333, 1000] {
        let pts = collect_vec(&h, 0, len);
        assert!(!pts.is_empty());
        assert_eq!(
            pts.last().unwrap().tick,
            newest,
            "newest included, len {len}"
        );
        for p in &pts {
            assert!(
                newest - p.tick <= u64::from(len),
                "len {len}: age {}",
                newest - p.tick
            );
        }
        let expect = (len / 10 + 1) as usize;
        assert_eq!(
            pts.len(),
            expect,
            "len {len}: every sample inside the window"
        );
    }
    assert_eq!(collect_vec(&h, 0, 50).len(), 6);
    assert_eq!(collect_vec(&h, 0, 1000).len(), 101);
    for below in [0u32, 1, 10, 49] {
        assert_eq!(
            collect_vec(&h, 0, below),
            collect_vec(&h, 0, 50),
            "{below} acts as 50"
        );
    }
    for above in [1001u32, 5000, u32::MAX] {
        assert_eq!(
            collect_vec(&h, 0, above),
            collect_vec(&h, 0, 1000),
            "{above} acts as 1000"
        );
    }
}

/// Test 3: an `out` buffer shorter than the strip yields `out.len()` points, oldest first.
/// The brief prefers the newest points kept; keeping the oldest is reported, not failed.
#[test]
fn t3_short_out_buffer() {
    let (h, newest) = history_every_10ms_for_2s();
    let full = collect_vec(&h, 0, 1000);
    let mut out = [TrailPoint::default(); 10];
    let n = h.collect(0, 1000, &mut out);
    assert_eq!(n, 10);
    for w in out.windows(2) {
        assert!(w[0].tick < w[1].tick, "still oldest first");
    }
    assert!(
        out.iter().all(|p| full.contains(p)),
        "points are real strip points"
    );
    if out[9].tick != newest {
        println!("CONTRACT NOTE: short out buffer keeps the oldest points, not the newest");
    }
    let mut none: [TrailPoint; 0] = [];
    assert_eq!(h.collect(0, 1000, &mut none), 0);
}

// ---- 4. hidden clears -------------------------------------------------------

/// Test 4: a `None` clears the slot at once; a later `Some` starts a one-point strip; other
/// slots are unaffected.
#[test]
fn t4_hidden_clears_slot_only() {
    let mut h = TrailHistory::new();
    h.record(10, &[sample(0.1, 0.1, 0), sample(0.5, 0.5, 0)]);
    h.record(20, &[sample(0.11, 0.1, 0), sample(0.51, 0.5, 0)]);
    assert_eq!(collect_vec(&h, 0, 250).len(), 2);
    h.record(30, &[None, sample(0.52, 0.5, 0)]);
    assert_eq!(collect_vec(&h, 0, 250).len(), 0, "hidden ball: no trail");
    assert_eq!(collect_vec(&h, 1, 250).len(), 3, "slot 1 untouched");
    h.record(40, &[sample(0.11, 0.1, 0), sample(0.53, 0.5, 0)]);
    let pts = collect_vec(&h, 0, 250);
    assert_eq!(pts.len(), 1, "reappearance starts a new strip");
    assert_eq!(pts[0].position, [0.11, 0.1, 0.0]);
    assert_eq!(collect_vec(&h, 1, 250).len(), 4);
}

/// Test 4/7: `clear` empties every slot.
#[test]
fn t4_clear_empties_everything() {
    let mut h = TrailHistory::new();
    h.record(10, &[sample(0.1, 0.1, 0), sample(0.5, 0.5, 0)]);
    h.record(20, &[sample(0.11, 0.1, 0), sample(0.51, 0.5, 0)]);
    h.clear();
    for s in 0..MAX_BALLS {
        assert_eq!(collect_vec(&h, s, 1000).len(), 0);
    }
}

// ---- 5. teleport ------------------------------------------------------------

/// Test 5: 0.1 m per 10 ms (10 m/s) is one strip.
#[test]
fn t5_ordinary_motion_is_one_strip() {
    let mut h = TrailHistory::new();
    for i in 1..=30u64 {
        h.record(i * 10, &[sample(0.1 * i as f32, 0.0, 0)]);
    }
    let pts = collect_vec(&h, 0, 1000);
    assert_eq!(pts.len(), 30);
}

/// Test 5: a 0.8 m jump in 10 ms (80 m/s) leaves only the post-jump strip.
#[test]
fn t5_jump_discards_older_points() {
    let mut h = TrailHistory::new();
    for i in 1..=5u64 {
        h.record(i * 10, &[sample(0.1 * i as f32, 0.0, 0)]);
    }
    let landing = 1.3f32;
    h.record(60, &[sample(landing, 0.0, 0)]);
    let pts = collect_vec(&h, 0, 1000);
    assert_eq!(pts.len(), 1, "the new sample starts a new strip");
    assert_eq!(pts[0].position[0], landing);
    h.record(70, &[sample(1.4, 0.0, 0)]);
    h.record(80, &[sample(1.5, 0.0, 0)]);
    let pts = collect_vec(&h, 0, 1000);
    assert_eq!(pts.len(), 3);
    assert!(
        pts.iter().all(|p| p.position[0] >= landing),
        "no pre-jump point"
    );
}

/// Test 5: a jump below `TELEPORT_MIN_DISTANCE_M` is not a break even at a very high implied
/// speed (0.04 m in 1 ms = 40 m/s).
#[test]
fn t5_small_jump_is_not_a_break() {
    let mut h = TrailHistory::new();
    h.record(100, &[sample(0.0, 0.0, 0)]);
    h.record(110, &[sample(0.01, 0.0, 0)]);
    assert_eq!(collect_vec(&h, 0, 250).len(), 2);
    // 1 ms later: a sub-interval sample replaces the head (count unchanged) and is no break.
    h.record(111, &[sample(0.05, 0.0, 0)]);
    let pts = collect_vec(&h, 0, 250);
    assert_eq!(pts.len(), 2, "no break for a 0.04 m step");
    assert_eq!(pts[0].position[0], 0.0, "older point kept");
    assert_eq!(pts.last().unwrap().position[0], 0.05);
}

/// Test 5: above the minimum distance and the speed limit within 1 ms is a break.
#[test]
fn t5_fast_step_above_min_distance_breaks() {
    let mut h = TrailHistory::new();
    h.record(100, &[sample(0.0, 0.0, 0)]);
    h.record(110, &[sample(0.01, 0.0, 0)]);
    let landing = 0.21f32;
    h.record(111, &[sample(landing, 0.0, 0)]); // 200 m/s, 0.2 m
    let pts = collect_vec(&h, 0, 250);
    assert_eq!(pts.len(), 1);
    assert_eq!(pts[0].position[0], landing);
}

/// Test 5, sweep (R7): the break rule over distances and tick gaps, away from the
/// threshold itself. Break iff distance > 0.05 m and distance * 1000 / dt > 30 m/s.
#[test]
fn t5_teleport_rule_sweep() {
    for dt in [4u64, 5, 10, 20, 40, 100, 400] {
        for d in [
            0.0f32, 0.02, 0.04, 0.06, 0.1, 0.2, 0.5, 1.0, 3.0, 12.0, 20.0,
        ] {
            let speed = f64::from(d) * 1000.0 / dt as f64;
            if (speed - 30.0).abs() < 1.0 || (f64::from(d) - 0.05).abs() < 0.005 {
                continue; // threshold: float rounding decides, not the rule
            }
            let expect_break = f64::from(d) > 0.05 && speed > 30.0;
            let mut h = TrailHistory::new();
            h.record(1000, &[sample(0.0, 0.0, 0)]);
            h.record(1000 + dt, &[sample(d, 0.0, 0)]);
            let n = collect_vec(&h, 0, 1000).len();
            assert_eq!(
                n,
                if expect_break { 1 } else { 2 },
                "d={d} dt={dt} speed={speed}"
            );
        }
    }
}

/// Test 5: a tick gap above `MAX_GAP_TICKS` breaks even with a tiny step; exactly at the
/// limit does not.
#[test]
fn t5_gap_over_max_breaks() {
    let mut h = TrailHistory::new();
    h.record(10, &[sample(0.0, 0.0, 0)]);
    h.record(10 + MAX_GAP_TICKS + 1, &[sample(0.001, 0.0, 0)]);
    assert_eq!(
        collect_vec(&h, 0, 1000).len(),
        1,
        "gap above the limit breaks"
    );
    let mut h = TrailHistory::new();
    h.record(10, &[sample(0.0, 0.0, 0)]);
    h.record(10 + MAX_GAP_TICKS, &[sample(0.001, 0.0, 0)]);
    assert_eq!(
        collect_vec(&h, 0, 1000).len(),
        2,
        "gap at the limit does not break"
    );
    // Points before a gap above the limit are gone for good.
    let mut h = TrailHistory::new();
    h.record(10, &[sample(0.0, 0.0, 0)]);
    h.record(20, &[sample(0.0, 0.001, 0)]);
    h.record(20 + MAX_GAP_TICKS + 5, &[sample(0.0, 0.002, 0)]);
    h.record(20 + MAX_GAP_TICKS + 15, &[sample(0.0, 0.003, 0)]);
    let pts = collect_vec(&h, 0, 1000);
    assert_eq!(pts.len(), 2, "only the strip after the gap");
    assert!(pts.iter().all(|p| p.tick > 20 + MAX_GAP_TICKS));
}

/// Test 5: a change of layer alone is no break; each point carries its layer.
#[test]
fn t5_layer_change_is_not_a_break() {
    let mut h = TrailHistory::new();
    for i in 1..=10u64 {
        let layer = if i <= 5 { 0 } else { 2 };
        h.record(i * 10, &[sample(0.05 * i as f32, 0.0, layer)]);
    }
    let pts = collect_vec(&h, 0, 1000);
    assert_eq!(pts.len(), 10);
    for (i, p) in pts.iter().enumerate() {
        assert_eq!(p.layer, if i < 5 { 0 } else { 2 }, "point {i}");
    }
}

// ---- 6. backwards tick, replacement -----------------------------------------

/// Test 6: a tick lower than the last recorded one clears all slots, then records.
#[test]
fn t6_backwards_tick_clears_all_slots() {
    let mut h = TrailHistory::new();
    for i in 1..=5u64 {
        h.record(
            1000 + i * 10,
            &[
                sample(0.01 * i as f32, 0.1, 0),
                sample(0.5, 0.01 * i as f32, 0),
            ],
        );
    }
    assert_eq!(collect_vec(&h, 0, 1000).len(), 5);
    assert_eq!(collect_vec(&h, 1, 1000).len(), 5);
    h.record(20, &[sample(0.9, 0.9, 0), None]);
    let p = collect_vec(&h, 0, 1000);
    assert_eq!(p.len(), 1, "old points are gone, new one recorded");
    assert_eq!(p[0].position[0], 0.9);
    assert_eq!(collect_vec(&h, 1, 1000).len(), 0);
    // And recording continues normally afterwards.
    h.record(30, &[sample(0.91, 0.9, 0), sample(0.5, 0.5, 0)]);
    assert_eq!(collect_vec(&h, 0, 1000).len(), 2);
    assert_eq!(collect_vec(&h, 1, 1000).len(), 1);
}

/// Test 6: a same-tick or sub-interval sample replaces the head: count unchanged, newest
/// position equals the latest sample.
#[test]
fn t6_sub_interval_sample_replaces_head() {
    let mut h = TrailHistory::new();
    h.record(100, &[sample(0.0, 0.0, 0)]);
    h.record(110, &[sample(0.01, 0.0, 0)]);
    let before = collect_vec(&h, 0, 250);
    assert_eq!(before.len(), 2);
    for (dt, x) in [
        (0u64, 0.011f32),
        (1, 0.012),
        (2, 0.013),
        (SAMPLE_INTERVAL_TICKS - 1, 0.014),
    ] {
        h.record(110 + dt, &[sample(x, 0.0, 0)]);
        let pts = collect_vec(&h, 0, 250);
        assert_eq!(pts.len(), 2, "dt {dt}: head replaced, not appended");
        assert_eq!(
            pts.last().unwrap().position[0],
            x,
            "dt {dt}: head follows the ball"
        );
        assert_eq!(pts[0], before[0], "dt {dt}: older point untouched");
    }
    // A full interval after the newest stored point appends.
    h.record(110 + 3 + SAMPLE_INTERVAL_TICKS, &[sample(0.02, 0.0, 0)]);
    assert_eq!(collect_vec(&h, 0, 250).len(), 3);
}

// ---- 7. slots ---------------------------------------------------------------

/// Test 7: slots at or beyond `MAX_BALLS` are ignored; unlisted slots count as `None`.
#[test]
fn t7_slots_beyond_max_balls_are_ignored() {
    let mut h = TrailHistory::new();
    let many: Vec<Option<TrailSample>> = (0..MAX_BALLS + 8)
        .map(|i| sample(0.01 * i as f32, 0.2, 0))
        .collect();
    h.record(10, &many);
    h.record(20, &many);
    for s in 0..MAX_BALLS {
        assert_eq!(collect_vec(&h, s, 250).len(), 2, "slot {s}");
    }
    for s in [MAX_BALLS, MAX_BALLS + 1, 1000, usize::MAX] {
        assert_eq!(collect_vec(&h, s, 250).len(), 0, "slot {s} out of range");
    }
    // A shorter slice leaves the unlisted slots cleared.
    h.record(30, &many[..3]);
    for s in 0..3 {
        assert_eq!(collect_vec(&h, s, 250).len(), 3, "listed slot {s}");
    }
    for s in 3..MAX_BALLS {
        assert_eq!(
            collect_vec(&h, s, 250).len(),
            0,
            "unlisted slot {s} cleared"
        );
    }
    h.record(40, &[]);
    for s in 0..MAX_BALLS {
        assert_eq!(collect_vec(&h, s, 250).len(), 0);
    }
}

// ---- 8. property ------------------------------------------------------------

type Step = Option<[f32; 2]>;

fn step_strategy() -> impl Strategy<Value = Step> {
    prop_oneof![
        1 => Just(None),
        9 => (-0.4f32..0.4, -0.4f32..0.4).prop_map(|(a, b)| Some([a, b])),
        // mostly small steps so that long strips form
        9 => (-0.02f32..0.02, -0.02f32..0.02).prop_map(|(a, b)| Some([a, b])),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(200))]

    /// Test 8: for random record sequences every collected strip is oldest first, within
    /// `length_ms` of the newest recorded tick (the newest point excepted from the age
    /// rule), no longer than the capacity, and has no consecutive pair that meets the
    /// teleport criterion.
    #[test]
    fn t8_strip_invariants(
        ops in prop::collection::vec(
            (1u64..=40, prop::collection::vec(step_strategy(), 1..=4)),
            1..400,
        ),
        length_ms in 0u32..1500,
    ) {
        let mut h = TrailHistory::new();
        let mut tick = 100u64;
        let mut pos = [[0.0f32; 2]; 4];
        let mut visible = [false; 4];
        let mut buf = vec![TrailPoint::default(); TRAIL_CAPACITY + 32];
        for (dt, steps) in &ops {
            tick += dt;
            let mut samples = Vec::new();
            for (i, st) in steps.iter().enumerate() {
                match st {
                    None => { visible[i] = false; samples.push(None); }
                    Some(d) => {
                        if visible[i] { pos[i][0] += d[0]; pos[i][1] += d[1]; }
                        else { pos[i] = [0.5 + d[0], 0.5 + d[1]]; }
                        visible[i] = true;
                        samples.push(sample(pos[i][0], pos[i][1], (i % 3) as u8));
                    }
                }
            }
            h.record(tick, &samples);
            let eff = length_ms.clamp(MIN_LENGTH_MS, MAX_LENGTH_MS);
            for slot in 0..4 {
                let n = h.collect(slot, length_ms, &mut buf);
                prop_assert!(n <= TRAIL_CAPACITY && n <= buf.len());
                if slot >= steps.len() || steps[slot].is_none() {
                    prop_assert_eq!(n, 0, "hidden or unlisted slot {}", slot);
                    continue;
                }
                prop_assert!(n >= 1, "visible slot {} has its newest point", slot);
                let pts = &buf[..n];
                prop_assert_eq!(pts[n - 1].position, [pos[slot][0], pos[slot][1], 0.0]);
                for (k, p) in pts.iter().enumerate() {
                    if k + 1 < n {
                        prop_assert!(tick.saturating_sub(p.tick) <= u64::from(eff),
                            "age {} > {}", tick - p.tick, eff);
                    }
                }
                for w in pts.windows(2) {
                    prop_assert!(w[0].tick < w[1].tick, "oldest first");
                    let gap = w[1].tick - w[0].tick;
                    let d = dist(&w[0], &w[1]);
                    let speed = d * 1000.0 / gap as f64;
                    let teleport = d > f64::from(TELEPORT_MIN_DISTANCE_M)
                        && speed > f64::from(TELEPORT_SPEED_M_S);
                    prop_assert!(!teleport, "pair meets the teleport criterion: d={} gap={}", d, gap);
                    prop_assert!(gap <= MAX_GAP_TICKS);
                }
            }
        }
    }
}
