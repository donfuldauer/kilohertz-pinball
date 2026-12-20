//! #535 KP-238 (Frame pacing): Independent Tester spec tests for the FPS and
//! frame-time counter (brief requirement 3, INTERFACE 2), written from the
//! brief alone: `FpsCounter::new(window_ns)` keeps a fixed-capacity ring of
//! 1024 present times; `stats()` is `None` with fewer than two frames in the
//! window ending at the newest frame, else over those frames: `frames` their
//! count, `fps = (frames - 1) / span_s`, `frame_ms_avg` the mean interval,
//! `frame_ms_max` the largest interval (ms); a time not after the last one
//! is ignored. `fps_text` formats `"{:.0} FPS  {:.1} ms (max {:.1})"`.
//!
//! Injected times only: no sleeping, no wall clock (R6).

use pin_app::orchestrator::{FpsCounter, FpsStats, fps_text};
use proptest::prelude::*;
use proptest::test_runner::RngSeed;

const S: u64 = 1_000_000_000;

/// The oracle over a list of strictly increasing times: the stats of the
/// frames within `window` of the newest one (boundaries avoided by callers).
fn oracle(times: &[u64], window: u64) -> Option<(u32, f64, f64, f64)> {
    let newest = *times.last()?;
    let inside: Vec<u64> = times
        .iter()
        .copied()
        .filter(|t| newest - t <= window)
        .collect();
    let inside = &inside[inside.len().saturating_sub(1024)..];
    if inside.len() < 2 {
        return None;
    }
    let span = (inside[inside.len() - 1] - inside[0]) as f64;
    let n = inside.len() as f64 - 1.0;
    let max = inside.windows(2).map(|w| w[1] - w[0]).max().unwrap() as f64 / 1e6;
    Some((inside.len() as u32, n / (span / 1e9), span / 1e6 / n, max))
}

fn close(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

/// Requirement 3: no stats before two frames.
#[test]
fn no_stats_before_two_frames() {
    let mut c = FpsCounter::new(S);
    assert!(c.stats().is_none());
    c.record_frame(5 * S);
    assert!(c.stats().is_none());
    c.record_frame(5 * S + 16_000_000);
    let s = c.stats().expect("two frames");
    assert_eq!(s.frames, 2);
    assert!(close(s.frame_ms_avg, 16.0, 1e-9), "{s:?}");
    assert!(close(s.frame_ms_max, 16.0, 1e-9), "{s:?}");
    assert!(close(s.fps, 62.5, 1e-9), "{s:?}");
    // Two frames further apart than the window: one frame in it, no stats.
    let mut c = FpsCounter::new(S);
    c.record_frame(S);
    c.record_frame(3 * S);
    assert!(c.stats().is_none());
}

/// Requirement 3: exact 60 Hz (16 666 667 ns steps) gives 60 FPS within
/// 0.01 and 16.7 ms average and max.
#[test]
fn exact_sixty_hertz() {
    let mut c = FpsCounter::new(S);
    let mut t = 10 * S;
    for _ in 0..300 {
        c.record_frame(t);
        t += 16_666_667;
    }
    let s = c.stats().unwrap();
    assert!(close(s.fps, 60.0, 0.01), "{s:?}");
    assert!(close(s.frame_ms_avg, 16.666_667, 1e-6), "{s:?}");
    assert!(close(s.frame_ms_max, 16.666_667, 1e-6), "{s:?}");
    // 1 s window over 16.666667 ms steps: 60 frames (59 intervals).
    assert_eq!(s.frames, 60, "{s:?}");
    assert_eq!(format!("{:.1}", s.frame_ms_avg), "16.7");
    assert_eq!(format!("{:.1}", s.frame_ms_max), "16.7");
    assert_eq!(fps_text(&s), "60 FPS  16.7 ms (max 16.7)");
}

/// Requirement 3: a single 50 ms hitch gives max 50.0 and the average of the
/// formula.
#[test]
fn single_hitch() {
    let mut c = FpsCounter::new(S);
    let mut times = Vec::new();
    let mut t = 20 * S;
    for i in 0..40 {
        times.push(t);
        t += if i == 20 { 50_000_000 } else { 16_666_667 };
    }
    for &t in &times {
        c.record_frame(t);
    }
    let s = c.stats().unwrap();
    let (frames, fps, avg, max) = oracle(&times, S).unwrap();
    assert_eq!(s.frames, frames);
    assert!(close(s.frame_ms_max, 50.0, 1e-9), "{s:?}");
    assert_eq!(format!("{:.1}", s.frame_ms_max), "50.0");
    assert!(close(s.frame_ms_avg, avg, 1e-9), "{s:?} vs {avg}");
    assert!(close(s.fps, fps, 1e-9), "{s:?} vs {fps}");
    assert!(close(max, 50.0, 1e-9));
    // The formula by hand: 39 intervals, 38 of 16.666667 ms and one of 50.
    let span_ms = (38.0 * 16_666_667.0 + 50_000_000.0) / 1e6;
    assert!(close(s.frame_ms_avg, span_ms / 39.0, 1e-9), "{s:?}");
}

/// Requirement 3: frames older than the window do not count (eviction).
#[test]
fn window_eviction() {
    let window = 1_050_000_000;
    let mut c = FpsCounter::new(window);
    let mut times = Vec::new();
    for k in 0..=30 {
        times.push(S + k * 100_000_000);
    }
    // One slow start interval far outside the window.
    times.insert(0, 100_000);
    for &t in &times {
        c.record_frame(t);
    }
    let s = c.stats().unwrap();
    // Newest 4 s; window from 2.95 s: frames 3.0 ..= 4.0 s, eleven.
    assert_eq!(s.frames, 11, "{s:?}");
    assert!(close(s.fps, 10.0, 1e-9), "{s:?}");
    assert!(close(s.frame_ms_avg, 100.0, 1e-9), "{s:?}");
    assert!(close(s.frame_ms_max, 100.0, 1e-9), "{s:?}");
    // A hitch that left the window no longer sets the max.
    let mut c = FpsCounter::new(window);
    c.record_frame(S);
    c.record_frame(S + 500_000_000);
    for k in 1..=30 {
        c.record_frame(S + 500_000_000 + k * 100_000_000);
    }
    let s = c.stats().unwrap();
    assert!(close(s.frame_ms_max, 100.0, 1e-9), "{s:?}");
}

/// Requirement 3: a time not after the last one is ignored (no change in
/// `frames` nor in the statistics).
#[test]
fn non_increasing_times_are_ignored() {
    let mut c = FpsCounter::new(S);
    for k in 0..10 {
        c.record_frame(S + k * 10_000_000);
    }
    let before = c.stats().unwrap();
    assert_eq!(before.frames, 10);
    c.record_frame(S + 9 * 10_000_000); // equal
    c.record_frame(S + 5 * 10_000_000); // earlier
    c.record_frame(0);
    let after = c.stats().unwrap();
    assert_eq!(after.frames, before.frames);
    assert_eq!(after.fps.to_bits(), before.fps.to_bits());
    assert_eq!(after.frame_ms_avg.to_bits(), before.frame_ms_avg.to_bits());
    assert_eq!(after.frame_ms_max.to_bits(), before.frame_ms_max.to_bits());
}

/// Requirement 3: fixed capacity: 5000 frames at 1 kHz with a 10 s window
/// keep at most 1024 frames, finite stats at 1000 FPS, no panic.
#[test]
fn capacity_is_fixed() {
    let mut c = FpsCounter::new(10 * S);
    let mut times = Vec::new();
    for k in 0..5000u64 {
        let t = S + k * 1_000_000;
        times.push(t);
        c.record_frame(t);
        if let Some(s) = c.stats() {
            assert!(s.frames <= 1024, "{s:?}");
            assert!(s.fps.is_finite() && s.frame_ms_avg.is_finite() && s.frame_ms_max.is_finite());
        }
    }
    let s = c.stats().unwrap();
    assert!(s.frames <= 1024 && s.frames >= 2, "{s:?}");
    assert!(close(s.fps, 1000.0, 1e-6), "{s:?}");
    assert!(close(s.frame_ms_avg, 1.0, 1e-9), "{s:?}");
    assert!(close(s.frame_ms_max, 1.0, 1e-9), "{s:?}");
    // Extreme times do not panic.
    let mut c = FpsCounter::new(u64::MAX);
    c.record_frame(0);
    c.record_frame(u64::MAX);
    let s = c.stats().unwrap();
    assert!(s.fps.is_finite() && s.frame_ms_avg.is_finite());
    let mut c = FpsCounter::new(0);
    c.record_frame(1);
    c.record_frame(2);
    let _ = c.stats();
}

/// Requirement 3: `fps_text` is exactly the `format!` the brief states.
#[test]
fn fps_text_format() {
    let s = FpsStats {
        fps: 60.0,
        frame_ms_avg: 16.7,
        frame_ms_max: 18.2,
        frames: 60,
    };
    assert_eq!(fps_text(&s), "60 FPS  16.7 ms (max 18.2)");
    for (fps, avg, max) in [
        (59.5, 16.75, 16.85),
        (60.5, 0.05, 0.25),
        (143.999, 6.944_444, 33.333),
        (0.4, 2500.0, 2500.04),
        (1000.0, 1.0, 1.0),
    ] {
        let s = FpsStats {
            fps,
            frame_ms_avg: avg,
            frame_ms_max: max,
            frames: 2,
        };
        assert_eq!(
            fps_text(&s),
            format!("{fps:.0} FPS  {avg:.1} ms (max {max:.1})")
        );
    }
}

fn increasing_times() -> impl Strategy<Value = (u64, Vec<u64>)> {
    (
        1u64..20 * S,
        proptest::collection::vec(1u64..200_000_000, 1..1500),
    )
        .prop_map(|(start, gaps)| {
            let mut t = start;
            let times = gaps
                .into_iter()
                .map(|g| {
                    t += g;
                    t
                })
                .collect();
            (S, times)
        })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 512,
        rng_seed: RngSeed::Fixed(0x0005_35C0_47E2),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Requirement 3: for random monotone times, avg <= max, fps > 0,
    /// frames >= 2 and fps * avg / 1000 = 1 within 1e-9 relative; the stats
    /// match the oracle whenever no frame sits on the window edge.
    #[test]
    fn stats_invariants((window, times) in increasing_times()) {
        let mut c = FpsCounter::new(window);
        for &t in &times {
            c.record_frame(t);
        }
        let got = c.stats();
        let newest = *times.last().unwrap();
        let on_edge = times.iter().any(|t| (newest - t).abs_diff(window) <= 1);
        if let Some(s) = got {
            prop_assert!(s.frames >= 2 && s.frames <= 1024, "{:?}", s);
            prop_assert!(s.fps > 0.0 && s.fps.is_finite(), "{:?}", s);
            prop_assert!(s.frame_ms_avg <= s.frame_ms_max, "{:?}", s);
            let r = s.fps * s.frame_ms_avg / 1000.0;
            prop_assert!((r - 1.0).abs() <= 1e-9, "fps * avg / 1000 = {}", r);
        }
        if !on_edge {
            let want = oracle(&times, window);
            prop_assert_eq!(got.is_some(), want.is_some());
            if let (Some(s), Some((frames, fps, avg, max))) = (got, want) {
                prop_assert_eq!(s.frames, frames);
                prop_assert!((s.fps - fps).abs() <= 1e-9 * fps.max(1.0), "{} vs {}", s.fps, fps);
                prop_assert!((s.frame_ms_avg - avg).abs() <= 1e-9 * avg.max(1.0));
                prop_assert!((s.frame_ms_max - max).abs() <= 1e-9 * max.max(1.0));
            }
        }
    }
}
