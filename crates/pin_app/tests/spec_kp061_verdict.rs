//! KP-061 (#147), REQ-LAT-004 (SPEC §7): the windowed verdict's check a
//! fails a flipper press applied after its first eligible executed tick,
//! passes a genuine late arrival, and tolerates a press the per-tick input
//! buffer (256 events) deferred by one to three ticks. Black-box tests of the
//! verdict module (`windowed/verdict.rs`, included read-only) and of its
//! trace parser (19 columns at #147; 20 since `coil_tick`, #148).

#[path = "windowed/verdict.rs"]
#[allow(dead_code)]
mod verdict;

use proptest::prelude::*;
use verdict::{Params, Row, Shutdown, Trace, Verdict, evaluate, evaluate_text, parse_trace};

const MS: u64 = 1_000_000;
/// The sim epoch on the SDL clock: tick `k` ends at `E0 + k * MS`.
const E0: u64 = 10_000_000_000;

fn end(tick: u64) -> u64 {
    E0 + tick * MS
}

/// Event-table header with the three KP-061 columns and #148's `coil_tick`
/// (written here, not taken from the verdict module, so a stale constant
/// cannot hide a mismatch).
const HEADER20: &str = "event_seq,input,down,sdl_ts_ns,apply_tick,apply_tick_end_sdl_ns,\
prev_tick_end_sdl_ns,drain_sdl_ns,prev_drain_sdl_ns,dropped_ticks_at_apply,stall,move_tick,\
frame,frame_snap_tick,present_ns,frames_to_photon,received_sdl_ns,first_eligible_tick,\
buffer_deferred,coil_tick";

/// A left-flipper press stamped exactly at the end of tick `first`, received
/// 100 us before that, first eligible in `first` and applied in `apply`; the
/// coil is energised (#148) and the bat moves in the applying tick.
fn press(first: u64, apply: u64, deferred: bool) -> Row {
    let ts = end(first);
    Row {
        seq: 0,
        input: "left_flipper".into(),
        down: true,
        sdl_ts_ns: ts,
        apply_tick: apply,
        apply_tick_end_sdl_ns: end(apply),
        prev_tick_end_sdl_ns: end(apply - 1),
        drain_sdl_ns: end(apply) - MS / 4,
        prev_drain_sdl_ns: end(apply - 1) - MS / 4,
        dropped_ticks_at_apply: 0,
        stall: false,
        move_tick: Some(apply),
        received_sdl_ns: ts - MS / 10,
        first_eligible_tick: first,
        buffer_deferred: deferred,
        coil_tick: Some(apply),
        ..Row::default()
    }
}

/// Params with the lateness bound widened to 10 ms so a multi-tick deferral
/// is judged by the first-eligible rule alone.
fn wide() -> Params {
    Params {
        min_presses: 1,
        tolerance_ns: 10 * MS,
        ..Params::default()
    }
}

fn narrow() -> Params {
    Params {
        min_presses: 1,
        ..Params::default()
    }
}

fn eval(row: Row, p: &Params) -> Verdict {
    let trace = Trace {
        run_end_ns: row.sdl_ts_ns + 100 * MS,
        rows: vec![row],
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

fn mentions_first_eligible(v: &Verdict) -> bool {
    v.a.failures
        .iter()
        .any(|f| f.contains("first eligible tick"))
}

/// REQ-LAT-004: a press first eligible in N but applied in N+1 (not
/// buffer-deferred) fails check a with the rule named; b, c, d unchanged.
#[test]
fn req_lat_004_skipped_eligible_tick_fails_check_a() {
    let base = eval(press(100, 100, false), &narrow());
    assert!(base.a.passed(), "baseline: {:?}", base.a.failures);
    let v = eval(press(100, 101, false), &narrow());
    assert!(!v.a.passed());
    assert!(mentions_first_eligible(&v), "{:?}", v.a.failures);
    assert_eq!(v.b, base.b);
    assert_eq!(v.c, base.c);
    assert_eq!(v.d, base.d);
}

/// REQ-LAT-004: a late arrival (received after the drain of every earlier
/// tick) applied in its first eligible tick passes, lateness within the
/// existing bound.
#[test]
fn req_lat_004_late_arrival_in_first_eligible_tick_passes() {
    let mut r = press(100, 100, false);
    // Stamped 0.4 ms before the end of tick 100, received after tick 99's
    // drain (and after tick 100's own start): applied in 100 = first.
    r.sdl_ts_ns = end(100) - 400_000;
    r.received_sdl_ns = end(99) + 300_000;
    r.prev_tick_end_sdl_ns = end(99);
    r.prev_drain_sdl_ns = end(99) - MS / 4;
    let v = eval(r, &narrow());
    assert!(v.a.passed(), "{:?}", v.a.failures);
    assert_eq!(v.summary.late_arrivals, 0);
    assert_eq!(v.summary.buffer_deferred_presses, 0);
}

/// REQ-LAT-004: a buffer-deferred press one tick after its first eligible
/// tick passes, is counted and named in the info text.
#[test]
fn req_lat_004_buffer_deferred_one_tick_passes_and_is_counted() {
    let v = eval(press(100, 101, true), &narrow());
    assert!(v.a.passed(), "{:?}", v.a.failures);
    assert_eq!(v.summary.buffer_deferred_presses, 1);
    assert!(v.a.info.contains("buffer-deferred"), "{}", v.a.info);
    let none = eval(press(100, 100, false), &narrow());
    assert_eq!(none.summary.buffer_deferred_presses, 0);
}

/// REQ-LAT-004: buffer deferral of two and three ticks passes (counted); four
/// ticks fails.
#[test]
fn req_lat_004_buffer_deferred_multi_tick_bounds() {
    for d in [2u64, 3] {
        let v = eval(press(100, 100 + d, true), &wide());
        assert!(v.a.passed(), "d={d}: {:?}", v.a.failures);
        assert_eq!(v.summary.buffer_deferred_presses, 1, "d={d}");
        assert!(v.a.info.contains("buffer-deferred"), "d={d}: {}", v.a.info);
    }
    let v = eval(press(100, 104, true), &wide());
    assert!(!v.a.passed(), "4 ticks of deferral must fail");
}

/// REQ-LAT-004: inconsistent flags fail: deferred with apply == first;
/// first > apply with and without the flag.
#[test]
fn req_lat_004_inconsistent_flags_fail() {
    let v = eval(press(100, 100, true), &wide());
    assert!(
        !v.a.passed(),
        "deferred but applied in the first eligible tick"
    );
    for flag in [false, true] {
        let mut r = press(100, 100, flag);
        r.first_eligible_tick = 101;
        let v = eval(r, &wide());
        assert!(!v.a.passed(), "first > apply, flag {flag}");
    }
}

/// REQ-LAT-004: a stalled press follows the same rule; skip fails, equal
/// passes (existing stall allowance still applies).
#[test]
fn req_lat_004_stalled_press_follows_first_eligible_rule() {
    // Stall window [E0+100 ms, E0+120 ms); press stamped 104.5 ms.
    let stalled = |first: u64, apply: u64| {
        let mut r = press(first, apply, false);
        r.sdl_ts_ns = E0 + 104_500_000;
        r.received_sdl_ns = E0 + 104_000_000;
        r.stall = true;
        r.prev_drain_sdl_ns = E0 + 100 * MS;
        r.drain_sdl_ns = E0 + 120 * MS;
        r
    };
    let ok = eval(stalled(105, 105), &narrow());
    assert!(ok.a.passed(), "{:?}", ok.a.failures);
    assert_eq!(ok.summary.stalled_presses, 1);
    let skip = eval(stalled(105, 106), &narrow());
    assert!(!skip.a.passed());
    assert!(mentions_first_eligible(&skip), "{:?}", skip.a.failures);
}

fn csv_row(f: &[String]) -> String {
    f.join(",")
}

/// A valid 20-field event row (seq 0, a press in tick 100, first eligible 100,
/// coil energised in tick 100).
fn fields() -> Vec<String> {
    let ts = end(100) - 200_000;
    [
        0,
        0, // input name replaced below
        1,
        ts,
        100,
        end(100),
        end(99),
        end(100) - 250_000,
        end(99) - 250_000,
        0,
        0,
        100,
        0,
        0,
        0,
        0,
        ts - 50_000,
        100,
        0,
        100,
    ]
    .iter()
    .enumerate()
    .map(|(i, v)| match i {
        1 => "left_flipper".to_owned(),
        12..=15 => String::new(),
        _ => v.to_string(),
    })
    .collect()
}

fn text_with(row: &str) -> String {
    format!(
        "{HEADER20}\n{row}\n\nframe,snap_tick,present_ns\n\
         # overflows: input=0 move=0 frame=0 pending=0\n# run_end_ns={}\n",
        end(100) + 100 * MS
    )
}

/// REQ-LAT-004 / REQ-LAT-003: the parser accepts 20 columns (#148) and
/// exposes the three values; rejects 16, 18 and 19 fields and a non-integer
/// received stamp.
#[test]
fn req_lat_004_parse_20_columns() {
    let f = fields();
    assert_eq!(f.len(), 20);
    let t = parse_trace(&text_with(&csv_row(&f))).expect("20 columns parse");
    assert_eq!(t.rows.len(), 1);
    let r = &t.rows[0];
    assert_eq!(r.received_sdl_ns, end(100) - 250_000);
    assert_eq!(r.first_eligible_tick, 100);
    assert!(!r.buffer_deferred);

    let mut g = fields();
    g[18] = "1".into();
    g[17] = "98".into();
    let t = parse_trace(&text_with(&csv_row(&g))).unwrap();
    assert_eq!(t.rows[0].first_eligible_tick, 98);
    assert!(t.rows[0].buffer_deferred);

    assert!(
        parse_trace(&text_with(&csv_row(&f[..16]))).is_err(),
        "16 fields"
    );
    assert!(
        parse_trace(&text_with(&csv_row(&f[..18]))).is_err(),
        "18 fields"
    );
    assert!(
        parse_trace(&text_with(&csv_row(&f[..19]))).is_err(),
        "19 fields"
    );
    let mut h = fields();
    h.push("0".into());
    assert!(parse_trace(&text_with(&csv_row(&h))).is_err(), "21 fields");
    let mut b = fields();
    b[16] = "12x".into();
    assert!(
        parse_trace(&text_with(&csv_row(&b))).is_err(),
        "bad received"
    );
    let mut b = fields();
    b[16] = String::new();
    assert!(
        parse_trace(&text_with(&csv_row(&b))).is_err(),
        "empty received"
    );
}

/// REQ-LAT-004: the text path carries the rule: a skipped press in CSV fails
/// check a, an equal one passes.
#[test]
fn req_lat_004_text_path_applies_the_rule() {
    let stderr =
        "pin_app: 60000 sim ticks (0 dropped), 0 frames, input dropped 0, 0 haptic events\n";
    let p = narrow();
    let mut ok = fields();
    ok[11] = "100".into();
    let v = evaluate_text(&text_with(&csv_row(&ok)), stderr, &p).unwrap();
    assert!(v.a.passed(), "{:?}", v.a.failures);
    let mut skip = fields();
    skip[4] = "101".into();
    skip[5] = end(101).to_string();
    skip[6] = end(100).to_string();
    skip[11] = "101".into();
    skip[19] = "101".into();
    let v = evaluate_text(&text_with(&csv_row(&skip)), stderr, &p).unwrap();
    assert!(mentions_first_eligible(&v), "{:?}", v.a.failures);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// R11: the parser never panics on arbitrary text, nor on a valid trace
    /// with one field replaced by arbitrary text.
    #[test]
    fn req_lat_004_parse_survives_random_input(
        s in ".{0,200}",
        idx in 0usize..20,
        junk in ".{0,24}",
    ) {
        let _ = parse_trace(&s);
        let _ = parse_trace(&format!("{HEADER20}\n{s}"));
        let mut f = fields();
        f[idx] = junk.replace(['\n', '\r'], "");
        let _ = parse_trace(&text_with(&csv_row(&f)));
    }

    /// REQ-LAT-004: with `first <= apply <= first + 3` and the flag set iff
    /// `apply > first`, check a passes; with `apply > first` and no flag it
    /// fails naming the rule.
    #[test]
    fn req_lat_004_first_eligible_rule_property(
        first in 1u64..50_000,
        d in 0u64..=3,
        early in 0u64..500_000,
    ) {
        let apply = first + d;
        let mut ok = press(first, apply, d > 0);
        ok.sdl_ts_ns = end(first) - early;
        ok.received_sdl_ns = ok.sdl_ts_ns.saturating_sub(MS / 10);
        let v = eval(ok, &wide());
        prop_assert!(v.a.passed(), "first {first} apply {apply}: {:?}", v.a.failures);
        prop_assert_eq!(v.summary.buffer_deferred_presses, usize::from(d > 0));
        if d > 0 {
            let mut bad = press(first, apply, false);
            bad.sdl_ts_ns = end(first) - early;
            bad.received_sdl_ns = bad.sdl_ts_ns.saturating_sub(MS / 10);
            let v = eval(bad, &wide());
            prop_assert!(!v.a.passed());
            prop_assert!(mentions_first_eligible(&v), "{:?}", v.a.failures);
        }
    }
}
