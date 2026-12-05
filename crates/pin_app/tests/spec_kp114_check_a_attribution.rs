//! KP-114 (#243), REQ-LAT-004 (SPEC section 7.5): the windowed verdict's check a
//! bounds the main-thread forwarding delay (`received - timestamp`) separately
//! from the engine part (`applying tick end - max(timestamp, received)`).
//! Black-box tests of `windowed/verdict.rs` (included read-only).

#[path = "windowed/verdict.rs"]
#[allow(dead_code)]
mod verdict;

use proptest::prelude::*;
use verdict::{Params, Row, Shutdown, Trace, Verdict, evaluate};

const MS: u64 = 1_000_000;
const US: u64 = 1_000;
const TS0: u64 = 10_000_000_000;
const TICK_N: u64 = 100;

/// A flipper press with timestamp `ts`, received `rcv`, applied in the tick
/// ending at `end`; first eligible == apply, not deferred, coil and move in
/// the applying tick, no stall.
fn row(ts: u64, rcv: u64, end: u64) -> Row {
    Row {
        seq: 0,
        input: "left_flipper".into(),
        down: true,
        sdl_ts_ns: ts,
        apply_tick: TICK_N,
        apply_tick_end_sdl_ns: end,
        prev_tick_end_sdl_ns: end.saturating_sub(MS),
        drain_sdl_ns: end.saturating_sub(MS / 4),
        prev_drain_sdl_ns: end.saturating_sub(MS + MS / 4),
        dropped_ticks_at_apply: 0,
        stall: false,
        move_tick: Some(TICK_N),
        received_sdl_ns: rcv,
        first_eligible_tick: TICK_N,
        buffer_deferred: false,
        coil_tick: Some(TICK_N),
        ..Row::default()
    }
}

fn params(cap: u64) -> Params {
    Params {
        min_presses: 1,
        forwarding_bound_ns: cap,
        ..Params::default()
    }
}

fn eval(r: Row, p: &Params) -> Verdict {
    let trace = Trace {
        run_end_ns: r.sdl_ts_ns.max(r.apply_tick_end_sdl_ns) + 100 * MS,
        rows: vec![r],
        frames: vec![],
        overflows: 0,
    };
    let sd = Shutdown {
        ticks: 60_000,
        dropped: 0,
        frames: 0,
        input_dropped: 0,
    };
    evaluate(&trace, &sd, p)
}

fn has(v: &Verdict, words: &str) -> bool {
    v.a.failures.iter().any(|f| f.contains(words))
}

const FWD: &str = "forwarding delay";
const ENG: &str = "after receipt";

/// REQ-LAT-004: late arrival, prompt engine (total 3.1 ms) passes.
#[test]
fn req_lat_004_late_arrival_prompt_engine_passes() {
    let ts = TS0;
    let rcv = ts + 2_500 * US;
    let v = eval(row(ts, rcv, rcv + 600 * US), &params(10 * MS));
    assert!(v.a.passed(), "{:?}", v.a.failures);
}

/// REQ-LAT-004: engine boundary is 3 ms after max(ts, rcv), with and without
/// a forwarding delay in front.
#[test]
fn req_lat_004_engine_boundary() {
    for fwd in [0, 4 * MS] {
        let ts = TS0;
        let rcv = ts + fwd;
        let ok = eval(row(ts, rcv, rcv + 3 * MS), &params(10 * MS));
        assert!(ok.a.passed(), "fwd {fwd}: {:?}", ok.a.failures);
        let bad = eval(row(ts, rcv, rcv + 3 * MS + 1), &params(10 * MS));
        assert!(!bad.a.passed(), "fwd {fwd}");
        assert!(has(&bad, ENG), "fwd {fwd}: {:?}", bad.a.failures);
        assert!(!has(&bad, FWD), "fwd {fwd}: {:?}", bad.a.failures);
    }
}

/// REQ-LAT-004: forwarding boundary: equal to the cap passes, one ns more
/// fails; the field is honoured for several caps.
#[test]
fn req_lat_004_forwarding_boundary() {
    for cap in [5 * MS, 10 * MS, 20 * MS] {
        let ts = TS0;
        let ok_rcv = ts + cap;
        let ok = eval(row(ts, ok_rcv, ok_rcv + MS / 2), &params(cap));
        assert!(ok.a.passed(), "cap {cap}: {:?}", ok.a.failures);
        let bad_rcv = ts + cap + 1;
        let bad = eval(row(ts, bad_rcv, bad_rcv + MS / 2), &params(cap));
        assert!(!bad.a.passed(), "cap {cap}");
        assert!(has(&bad, FWD), "cap {cap}: {:?}", bad.a.failures);
        assert!(!has(&bad, ENG), "cap {cap}: {:?}", bad.a.failures);
    }
    // The same 7 ms delay passes under a 10 ms cap and fails under 5 ms.
    let r = || row(TS0, TS0 + 7 * MS, TS0 + 7 * MS + MS / 2);
    assert!(eval(r(), &params(10 * MS)).a.passed());
    assert!(has(&eval(r(), &params(5 * MS)), FWD));
}

/// REQ-LAT-004: a starved main thread (25 ms forwarding) fails under default
/// params although the engine part is 0.5 ms.
#[test]
fn req_lat_004_starved_main_thread_fails() {
    let p = Params {
        min_presses: 1,
        ..Params::default()
    };
    let rcv = TS0 + 25 * MS;
    let v = eval(row(TS0, rcv, rcv + MS / 2), &p);
    assert!(!v.a.passed());
    assert!(has(&v, FWD), "{:?}", v.a.failures);
    assert!(!has(&v, ENG), "{:?}", v.a.failures);
}

/// REQ-LAT-004: a sim-side overrun fails with `after receipt`, whether the
/// stamp is before the timestamp, equal to it, or the overrun is pre-#81 size.
#[test]
fn req_lat_004_sim_side_overrun_fails() {
    let ts = TS0;
    for (rcv, end) in [
        (ts - 100 * US, ts + 4_500 * US),
        (ts, ts + 4_500 * US),
        (ts, ts + 400 * MS),
    ] {
        let v = eval(row(ts, rcv, end), &params(10 * MS));
        assert!(!v.a.passed(), "rcv {rcv} end {end}");
        assert!(has(&v, ENG), "{:?}", v.a.failures);
    }
}

/// REQ-LAT-004: an unstamped row (rcv == ts) follows the old 3 ms rule.
#[test]
fn req_lat_004_unstamped_row_old_rule() {
    let ts = TS0;
    assert!(eval(row(ts, ts, ts + 3 * MS), &params(10 * MS)).a.passed());
    let v = eval(row(ts, ts, ts + 3 * MS + 1), &params(10 * MS));
    assert!(!v.a.passed());
    assert!(has(&v, ENG), "{:?}", v.a.failures);
}

/// REQ-LAT-004: stall allowance applies only to a press whose timestamp lies
/// in the observed stall window.
#[test]
fn req_lat_004_stall_allowance() {
    let ts = TS0 + 5 * MS;
    let build = |end: u64, prev_drain: u64, drain: u64| {
        let mut r = row(ts, ts, end);
        r.stall = true;
        r.prev_drain_sdl_ns = prev_drain;
        r.drain_sdl_ns = drain;
        r
    };
    let prev_drain = TS0;
    let drain = TS0 + 20 * MS;
    let p = params(10 * MS);
    let edge = ts + 3 * MS + 20 * MS;
    let ok = eval(build(edge, prev_drain, drain), &p);
    assert!(ok.a.passed(), "{:?}", ok.a.failures);
    let bad = eval(build(edge + 1, prev_drain, drain), &p);
    assert!(!bad.a.passed());
    assert!(has(&bad, ENG), "{:?}", bad.a.failures);
    // ts outside the window: no allowance, so 4 ms after receipt fails.
    let outside = eval(build(ts + 4 * MS, ts + MS, ts + 21 * MS), &p);
    assert!(!outside.a.passed());
}

/// REQ-LAT-004: `end < ts` still fails check a whatever rcv is.
#[test]
fn req_lat_004_end_before_ts_fails() {
    let ts = TS0 + 10 * MS;
    for rcv in [ts - MS, ts, ts + MS, ts + 5 * MS] {
        let v = eval(row(ts, rcv, ts - 1), &params(10 * MS));
        assert!(!v.a.passed(), "rcv {rcv}");
    }
}

/// REQ-LAT-004: `rcv > end` does not panic, is deterministic, and does not
/// wrongly pass a press that fails on forwarding delay.
#[test]
fn req_lat_004_receipt_after_end_is_safe() {
    let ts = TS0;
    let p = params(10 * MS);
    // Within the cap: no panic, deterministic.
    let a = eval(row(ts, ts + 2 * MS, ts + MS), &p);
    let b = eval(row(ts, ts + 2 * MS, ts + MS), &p);
    assert_eq!(a.a, b.a);
    // Beyond the cap: still fails on forwarding delay.
    let v = eval(row(ts, ts + 30 * MS, ts + 31 * MS - MS / 2), &p);
    let w = eval(row(ts, ts + 30 * MS, ts + 31 * MS - MS / 2), &p);
    assert_eq!(v.a, w.a);
    assert!(!v.a.passed());
    assert!(has(&v, FWD), "{:?}", v.a.failures);
    let v = eval(row(ts, ts + 30 * MS, ts + 10 * MS), &p);
    assert!(!v.a.passed());
    assert!(has(&v, FWD), "{:?}", v.a.failures);
}

/// REQ-LAT-004: the default forwarding cap is 5..=16 ms and a 3.6 ms
/// forwarding delay with a 1 ms engine part passes under default params.
#[test]
fn req_lat_004_default_params() {
    let d = Params::default().forwarding_bound_ns;
    assert!((5 * MS..=16 * MS).contains(&d), "default cap {d}");
    let rcv = TS0 + 3_600 * US;
    let p = Params {
        min_presses: 1,
        ..Params::default()
    };
    let v = eval(row(TS0, rcv, rcv + MS), &p);
    assert!(v.a.passed(), "{:?}", v.a.failures);
}

/// REQ-LAT-004: check a's info reports the forwarding and engine
/// distributions with their maxima.
#[test]
fn req_lat_004_info_reports_distributions() {
    let rcv = TS0 + 3_600_000;
    let v = eval(row(TS0, rcv, rcv + 1_700_000), &params(10 * MS));
    assert!(v.a.passed(), "{:?}", v.a.failures);
    let info = &v.a.info;
    assert!(info.contains("forwarding"), "{info}");
    assert!(info.contains("engine"), "{info}");
    assert!(
        info.contains("3.6") || info.contains("3600000"),
        "max forwarding value missing: {info}"
    );
    assert!(
        info.contains("1.7") || info.contains("1700000"),
        "max engine value missing: {info}"
    );
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// REQ-LAT-004: with no stall, check a passes iff fwd <= cap and the engine
    /// part <= 3 ms; failure messages name exactly the violated parts.
    #[test]
    fn req_lat_004_attribution_property(
        ts in 1_000_000_000u64..2_000_000_000_000,
        fwd in 0u64..30 * MS,
        engine in 0u64..6 * MS,
        cap_idx in 0usize..3,
    ) {
        let cap = [5 * MS, 10 * MS, 20 * MS][cap_idx];
        let rcv = ts + fwd;
        let v = eval(row(ts, rcv, rcv + engine), &params(cap));
        let fwd_bad = fwd > cap;
        let eng_bad = engine > 3 * MS;
        prop_assert_eq!(v.a.passed(), !fwd_bad && !eng_bad, "{:?}", v.a.failures);
        prop_assert_eq!(has(&v, FWD), fwd_bad, "{:?}", v.a.failures);
        prop_assert_eq!(has(&v, ENG), eng_bad, "{:?}", v.a.failures);
    }
}
