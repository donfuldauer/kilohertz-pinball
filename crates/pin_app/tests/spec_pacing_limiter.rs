//! #535 KP-238 (Frame pacing): Independent Tester spec tests for the frame
//! limiter (brief requirement 2, INTERFACE 2), written from the brief alone.
//!
//! `FrameLimiter::next_wait(now_ns)` is called once per frame with the time
//! the frame's work finished. Off, or the first call after `new` /
//! `set_limit_hz`: the default wait (and, when on, the schedule is anchored
//! so deadline 1 = now + one period). Afterwards deadline n = anchor +
//! n * 1e9 / limit (exact integer schedule, no drift). Early: total =
//! deadline - now, `spin = min(total, MAX_SPIN_NS)`, `sleep = total - spin`.
//! Late: zero wait; at least one full period late re-anchors so the next
//! deadline is now + one period (no catch-up burst).
//!
//! Injected times only: no sleeping, no wall clock (R6).

use pin_app::orchestrator::{FrameLimiter, FrameWait, MAX_SPIN_NS};
use pin_app::ui::config::{FRAME_LIMIT_PRESETS_HZ, MAX_FRAME_LIMIT_HZ, MIN_FRAME_LIMIT_HZ};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;

const NS: u64 = 1_000_000_000;

/// round(1e9 / hz).
fn round_period(hz: u32) -> u64 {
    let hz = u64::from(hz);
    (NS + hz / 2) / hz
}

/// The exact rational deadline `anchor + n * 1e9 / hz` as an accepted
/// range: its floor minus 1 ns to its ceiling plus 1 ns. The brief anchors
/// deadline 1 at `now + period_ns` (rounded) and puts deadline n at
/// `anchor + n * 1e9 / hz`, and bounds the schedule "to within 1 ns", so a
/// constant offset of at most 1 ns from the exact rational schedule is
/// accepted; any drift growing with n is not.
fn exact_deadline(anchor: u64, n: u64, hz: u32) -> (u64, u64) {
    let num = u128::from(n) * u128::from(NS);
    let hz = u128::from(hz);
    let fl = (num / hz) as u64;
    let ce = num.div_ceil(hz) as u64;
    ((anchor + fl).saturating_sub(1), anchor + ce + 1)
}

fn total(w: FrameWait) -> u64 {
    w.sleep_ns + w.spin_ns
}

/// Requirement 2: the split rule of one early wait (spin at most 1 ms, the
/// rest asleep).
fn assert_split(w: FrameWait, ctx: &str) {
    assert!(w.spin_ns <= MAX_SPIN_NS, "{ctx}: {w:?}");
    assert_eq!(w.spin_ns, total(w).min(MAX_SPIN_NS), "{ctx}: {w:?}");
}

/// Requirement 2: the interface constants (1 ms spin cap, limit range,
/// presets).
#[test]
fn constants() {
    assert_eq!(MAX_SPIN_NS, 1_000_000);
    assert_eq!(MIN_FRAME_LIMIT_HZ, 30);
    assert_eq!(MAX_FRAME_LIMIT_HZ, 500);
    assert_eq!(FRAME_LIMIT_PRESETS_HZ, [30, 60, 90, 120, 144, 165, 240]);
    assert_eq!(
        FrameWait::default(),
        FrameWait {
            sleep_ns: 0,
            spin_ns: 0
        }
    );
}

/// Requirement 2: limit off means no wait, ever (new(0) and set_limit_hz(0)).
#[test]
fn off_never_waits() {
    let mut l = FrameLimiter::new(0);
    assert_eq!(l.limit_hz(), 0);
    assert_eq!(l.period_ns(), 0);
    for t in [0, 1, 5, 16_000_000, 1_000_000_000, u64::MAX / 2, u64::MAX] {
        assert_eq!(l.next_wait(t), FrameWait::default(), "{t}");
    }
    let mut l = FrameLimiter::new(60);
    let _ = l.next_wait(1_000);
    let _ = l.next_wait(2_000);
    l.set_limit_hz(0);
    assert_eq!(l.limit_hz(), 0);
    assert_eq!(l.period_ns(), 0);
    let mut t = 3_000;
    for _ in 0..1000 {
        assert_eq!(l.next_wait(t), FrameWait::default());
        t += 1_234;
    }
}

/// Requirement 2: clamping (1..=29 to 30, above 500 to 500), every value in
/// 30..=500 kept, and `period_ns` = round(1e9 / hz).
#[test]
fn clamping_and_period() {
    for (asked, want) in [
        (1, 30),
        (29, 30),
        (30, 30),
        (500, 500),
        (501, 500),
        (100_000, 500),
        (u32::MAX, 500),
    ] {
        let l = FrameLimiter::new(asked);
        assert_eq!(l.limit_hz(), want, "new({asked})");
        assert_eq!(l.period_ns(), round_period(want), "new({asked})");
        let mut s = FrameLimiter::new(0);
        s.set_limit_hz(asked);
        assert_eq!(s.limit_hz(), want, "set({asked})");
        assert_eq!(s.period_ns(), round_period(want), "set({asked})");
    }
    for hz in FRAME_LIMIT_PRESETS_HZ.into_iter().chain(30..=500) {
        let l = FrameLimiter::new(hz);
        assert_eq!(l.limit_hz(), hz);
        assert_eq!(l.period_ns(), round_period(hz), "{hz}");
    }
    // Spot values: 60 Hz is 16 666 667 ns (rounded up), 90 Hz 11 111 111.
    assert_eq!(FrameLimiter::new(60).period_ns(), 16_666_667);
    assert_eq!(FrameLimiter::new(90).period_ns(), 11_111_111);
    assert_eq!(FrameLimiter::new(144).period_ns(), 6_944_444);
}

/// Requirement 2: the first call after `new` / `set_limit_hz` returns the
/// default wait; the second, at anchor + k, the exact figure.
#[test]
fn first_call_anchors_then_exact_wait() {
    for hz in [30, 60, 90, 120, 144, 165, 240, 500, 37, 499] {
        for k in [
            0,
            1,
            999_999,
            1_000_000,
            1_000_001,
            3_000_000,
            round_period(hz) - 1,
        ] {
            let anchor = 7_000_000_000 + u64::from(hz);
            let mut l = FrameLimiter::new(hz);
            assert_eq!(l.next_wait(anchor), FrameWait::default(), "{hz}");
            let now = anchor + k;
            let w = l.next_wait(now);
            let (lo, hi) = exact_deadline(anchor, 1, hz);
            let ctx = format!("{hz} Hz, k {k}: {w:?}");
            if now > hi {
                // Late (k past deadline 1): no wait.
                assert_eq!(w, FrameWait::default(), "{ctx}");
                continue;
            }
            assert!(
                now + total(w) >= lo && now + total(w) <= hi,
                "{ctx}: ends at {} not in [{lo}, {hi}]",
                now + total(w)
            );
            assert_split(w, &ctx);
            // Re-anchoring after set_limit_hz.
            l.set_limit_hz(hz);
            assert_eq!(l.next_wait(now + 5), FrameWait::default(), "{ctx}");
            let w2 = l.next_wait(now + 5 + k);
            let (lo, hi) = exact_deadline(now + 5, 1, hz);
            let end = now + 5 + k + total(w2);
            assert!(end >= lo && end <= hi, "{ctx}: re-anchored end {end}");
            assert_split(w2, &ctx);
        }
    }
    // A concrete figure: 60 Hz, 4 ms after the anchor.
    let mut l = FrameLimiter::new(60);
    let _ = l.next_wait(1_000_000_000);
    let w = l.next_wait(1_004_000_000);
    assert!((12_666_666..=12_666_667).contains(&total(w)), "{w:?}");
    assert_eq!(w.spin_ns, 1_000_000);
    assert_eq!(w.sleep_ns, total(w) - 1_000_000);
    // A short wait is all spin.
    let mut l = FrameLimiter::new(60);
    let _ = l.next_wait(0);
    let w = l.next_wait(16_266_667);
    assert!((399_999..=400_000).contains(&w.spin_ns), "{w:?}");
    assert_eq!(w.sleep_ns, 0);
}

/// Requirement 2: no drift over 10 000 frames (frame cost in [0, 0.9
/// period], each wait waited out exactly): every frame ends on the exact
/// integer schedule, the last one at anchor + 10 000 * 1e9 / hz within 1 ns.
fn no_drift(hz: u32, costs: &[u64]) {
    let mut l = FrameLimiter::new(hz);
    let anchor = 3_000_000_000;
    assert_eq!(l.next_wait(anchor), FrameWait::default());
    let mut t = anchor;
    for (i, c) in costs.iter().enumerate() {
        let n = i as u64 + 1;
        t += c;
        let w = l.next_wait(t);
        assert_split(w, &format!("{hz} Hz frame {n}"));
        t += total(w);
        let (lo, hi) = exact_deadline(anchor, n, hz);
        assert!(
            t >= lo && t <= hi,
            "{hz} Hz frame {n}: ended at {t}, schedule [{lo}, {hi}] (drift)"
        );
    }
    let (lo, hi) = exact_deadline(anchor, costs.len() as u64, hz);
    assert!(
        t + 1 >= lo && t <= hi + 1,
        "{hz} Hz: final {t} vs [{lo}, {hi}]"
    );
}

/// Requirement 2: deterministic no-drift runs at every preset and at limits
/// whose period does not divide a second.
#[test]
fn no_drift_at_presets() {
    for hz in FRAME_LIMIT_PRESETS_HZ
        .into_iter()
        .chain([31, 47, 77, 333, 499, 500])
    {
        let p = round_period(hz);
        // A seeded LCG for the frame costs (R3: no ambient randomness).
        let mut s: u64 = 0x0535_0000 + u64::from(hz);
        let costs: Vec<u64> = (0..10_000)
            .map(|_| {
                s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                (s >> 33) % (p * 9 / 10 + 1)
            })
            .collect();
        no_drift(hz, &costs);
    }
}

/// Requirement 2: late frames (1.5 and 3 periods late) get a zero wait, no
/// later wait is longer than one period (no catch-up burst), and the
/// long-run average period after the stall is the limit period.
#[test]
fn late_frames_no_catch_up_burst() {
    for hz in [30, 60, 144, 240] {
        for late_periods_x2 in [3u64, 6] {
            let p = round_period(hz);
            let mut l = FrameLimiter::new(hz);
            let mut t = 2_000_000_000;
            let _ = l.next_wait(t);
            // Ten paced frames.
            for _ in 0..10 {
                t += p / 4;
                t += total(l.next_wait(t));
            }
            let deadline = t + p; // the next deadline (within 1 ns)
            t = deadline + late_periods_x2 * p / 2;
            assert_eq!(l.next_wait(t), FrameWait::default(), "{hz} Hz late");
            let after_stall = t;
            for i in 0..1000 {
                let w = l.next_wait(t);
                assert!(
                    total(w) <= p + 1,
                    "{hz} Hz, {i} frames after the stall: wait {w:?} longer than one period {p}"
                );
                assert_split(w, "after stall");
                t += total(w);
            }
            // 1000 frames of zero cost after the stall take 1000 periods,
            // within one period (the stall frame's re-anchor).
            let span = t - after_stall;
            assert!(
                span + p >= 1000 * p - 1000 && span <= 1000 * p + 1000,
                "{hz} Hz: 1000 frames after the stall took {span} ns, period {p}"
            );
            // And the next 1000 frames take exactly 1000 periods (the
            // schedule is regular again).
            let start = t;
            for _ in 0..1000 {
                t += total(l.next_wait(t));
            }
            let mean = (t - start) as f64 / 1000.0;
            assert!(
                (mean - NS as f64 / f64::from(hz)).abs() <= 1.0,
                "{hz} Hz: mean period {mean} after the stall"
            );
        }
    }
}

/// Requirement 2: a frame less than one period late keeps the schedule (zero
/// wait, then the next deadline of the original schedule).
#[test]
fn slightly_late_frame_keeps_the_schedule() {
    let hz = 60;
    let anchor = 1_000_000_000;
    let mut l = FrameLimiter::new(hz);
    let _ = l.next_wait(anchor);
    let (d1, _) = exact_deadline(anchor, 1, hz);
    let late = d1 + 5_000_000; // 5 ms late, under one period
    assert_eq!(l.next_wait(late), FrameWait::default());
    let w = l.next_wait(late + 1_000_000);
    let end = late + 1_000_000 + total(w);
    let (lo, hi) = exact_deadline(anchor, 2, hz);
    assert!(end >= lo && end <= hi, "end {end}, schedule [{lo}, {hi}]");
}

/// Requirement 2: never panics (0, u64::MAX, going backwards, repeated equal
/// times); a backwards time gives a zero wait; `set_limit_hz` in the middle
/// re-anchors (the next call is the default wait).
#[test]
fn never_panics_on_edge_times() {
    for hz in [0, 30, 60, 500] {
        let mut l = FrameLimiter::new(hz);
        for t in [0, 0, 1, u64::MAX, u64::MAX, 0, u64::MAX - 1, 5, 5, 5] {
            let w = l.next_wait(t);
            assert!(w.spin_ns <= MAX_SPIN_NS, "{hz} {t}: {w:?}");
        }
        let mut l = FrameLimiter::new(hz);
        let _ = l.next_wait(u64::MAX);
        let _ = l.next_wait(u64::MAX);
        let w = l.next_wait(u64::MAX - 10);
        assert_eq!(w, FrameWait::default(), "{hz}: backwards from MAX");
        let mut l = FrameLimiter::new(hz);
        let _ = l.next_wait(u64::MAX - 3);
        let w = l.next_wait(u64::MAX - 2);
        assert!(w.spin_ns <= MAX_SPIN_NS);
    }
    // Going backwards: zero wait.
    let mut l = FrameLimiter::new(60);
    let _ = l.next_wait(10_000_000_000);
    let _ = l.next_wait(10_004_000_000);
    assert_eq!(l.next_wait(9_000_000_000), FrameWait::default());
    assert_eq!(l.next_wait(0), FrameWait::default());
    // Later calls stay bounded by the schedule.
    let w = l.next_wait(10_020_000_000);
    assert!(total(w) <= round_period(60) * 3, "{w:?}");
    // set_limit_hz in the middle re-anchors.
    let mut l = FrameLimiter::new(60);
    let _ = l.next_wait(1_000);
    let _ = l.next_wait(2_000);
    l.set_limit_hz(120);
    assert_eq!(l.limit_hz(), 120);
    assert_eq!(l.next_wait(3_000), FrameWait::default());
    let w = l.next_wait(3_000);
    let (lo, hi) = exact_deadline(3_000, 1, 120);
    assert!((lo - 3_000..=hi - 3_000).contains(&total(w)), "{w:?}");
    l.set_limit_hz(5);
    assert_eq!(l.limit_hz(), 30);
    assert_eq!(l.next_wait(4_000), FrameWait::default());
}

/// Requirement 2: the spin summed over any run of 1000 frames never exceeds
/// 1000 * MAX_SPIN_NS (no busy-wait longer than 1 ms per frame).
#[test]
fn spin_sum_bound_over_1000_frames() {
    for hz in [30, 60, 120, 500] {
        let mut l = FrameLimiter::new(hz);
        let mut t = 0;
        let mut spin = 0;
        let mut s: u64 = 99;
        for _ in 0..1000 {
            s = s
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1442695040888963407);
            t += (s >> 40) % (2 * round_period(hz));
            let w = l.next_wait(t);
            spin += w.spin_ns;
            t += total(w);
        }
        assert!(spin <= 1000 * MAX_SPIN_NS, "{hz}: {spin}");
    }
}

/// A model of the schedule (brief INTERFACE 2) for monotone frame ends.
/// Returns `None` once a time falls within 1 ns of a boundary (where the
/// floor and the ceiling of the exact schedule may disagree): the model
/// stops checking there.
struct Model {
    hz: u32,
    p: u64,
    anchor: Option<u64>,
    n: u64,
}

impl Model {
    fn step(&mut self, now: u64) -> Option<(u64, u64)> {
        let Some(a) = self.anchor else {
            self.anchor = Some(now);
            self.n = 1;
            return Some((0, 0));
        };
        let (lo, hi) = exact_deadline(a, self.n, self.hz);
        if now + 1 >= lo && now <= hi + 1 {
            return None; // on the edge
        }
        if now < lo {
            self.n += 1;
            return Some((lo - now, hi - now));
        }
        let past = now - hi;
        if past + 2 >= self.p && past <= self.p + 2 {
            return None; // on the re-anchor edge
        }
        if past >= self.p {
            self.anchor = Some(now);
            self.n = 1;
        } else {
            self.n += 1;
        }
        Some((0, 0))
    }
}

fn frame_ends() -> impl Strategy<Value = (u32, u64, Vec<u64>)> {
    (30u32..=500, 0u64..1_000_000_000_000).prop_flat_map(|(hz, start)| {
        let p = round_period(hz);
        (
            Just(hz),
            Just(start),
            proptest::collection::vec(0..3 * p, 1..400),
        )
    })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 512,
        rng_seed: RngSeed::Fixed(0x0005_3511_A17E),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Requirement 2: for random limits (30..=500) and random monotone frame
    /// ends, the spin never exceeds MAX_SPIN_NS; an early frame waits exactly
    /// up to the integer deadline (spin = min(total, 1 ms), sleep = the
    /// rest); a late one waits zero.
    #[test]
    fn waits_follow_the_schedule((hz, start, gaps) in frame_ends()) {
        let mut l = FrameLimiter::new(hz);
        let mut m = Model { hz, p: round_period(hz), anchor: None, n: 0 };
        let mut t = start;
        let mut checking = true;
        let mut spin_sum = 0;
        for (i, g) in gaps.iter().enumerate() {
            t += g;
            let w = l.next_wait(t);
            prop_assert!(w.spin_ns <= MAX_SPIN_NS, "frame {}: {:?}", i, w);
            prop_assert_eq!(w.spin_ns, total(w).min(MAX_SPIN_NS));
            spin_sum += w.spin_ns;
            if checking {
                match m.step(t) {
                    Some((lo, hi)) => prop_assert!(
                        total(w) >= lo && total(w) <= hi,
                        "frame {}: wait {} not in [{}, {}]", i, total(w), lo, hi
                    ),
                    None => checking = false,
                }
            }
        }
        prop_assert!(spin_sum <= gaps.len() as u64 * MAX_SPIN_NS);
    }

    /// Requirement 2: the no-drift run with random limits and costs in
    /// [0, 0.9 period].
    #[test]
    fn no_drift_random(hz in 30u32..=500, seed in any::<u64>()) {
        let p = round_period(hz);
        let mut s = seed | 1;
        let costs: Vec<u64> = (0..10_000)
            .map(|_| {
                s ^= s << 13;
                s ^= s >> 7;
                s ^= s << 17;
                s % (p * 9 / 10 + 1)
            })
            .collect();
        no_drift(hz, &costs);
    }
}
