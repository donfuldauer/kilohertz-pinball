//! KP-062 (#148), REQ-LAT-005, REQ-LAT-004 and REQ-LAT-001 (SPEC §7.5): the
//! windowed verdict's check a bounds a flipper press's apply-to-coil
//! (`coil_tick - apply_tick <= coil_energise_ticks`) and coil-to-move
//! (`move_tick - coil_tick <= coil_to_move_ticks`) legs separately, in ticks,
//! with no stall allowance; a missing `coil_tick` (or a coil with no move)
//! passes only in the run's end tail. Check b keeps `move_tick`. Black-box
//! tests of the verdict module (`windowed/verdict.rs`, included read-only)
//! and of its 20-column parser. Cases are built from `Params::default()`.

#[path = "windowed/verdict.rs"]
#[allow(dead_code)]
mod verdict;

use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use verdict::{Frame, Params, Row, Shutdown, Trace, Verdict, evaluate, parse_trace};

const MS: u64 = 1_000_000;
/// The sim epoch on the SDL clock: tick `k` ends at `E0 + k * MS`.
const E0: u64 = 10_000_000_000;
/// The press's applying tick in the hand-built rows.
const APPLY: u64 = 100;

fn end(tick: u64) -> u64 {
    E0 + tick * MS
}

/// The 20-column event header, written out here (not taken from the
/// verdict module).
const HEADER20: &str = "event_seq,input,down,sdl_ts_ns,apply_tick,apply_tick_end_sdl_ns,\
prev_tick_end_sdl_ns,drain_sdl_ns,prev_drain_sdl_ns,dropped_ticks_at_apply,stall,move_tick,\
frame,frame_snap_tick,present_ns,frames_to_photon,received_sdl_ns,first_eligible_tick,\
buffer_deferred,coil_tick";

/// The 19-column header before #148.
const HEADER19: &str = "event_seq,input,down,sdl_ts_ns,apply_tick,apply_tick_end_sdl_ns,\
prev_tick_end_sdl_ns,drain_sdl_ns,prev_drain_sdl_ns,dropped_ticks_at_apply,stall,move_tick,\
frame,frame_snap_tick,present_ns,frames_to_photon,received_sdl_ns,first_eligible_tick,\
buffer_deferred";

fn params() -> Params {
    Params {
        min_presses: 1,
        ..Params::default()
    }
}

/// A clean left-flipper press stamped 200 us before the end of tick `APPLY`,
/// applied in it (its first eligible tick, on time), with the given coil and
/// move ticks.
fn press(coil: Option<u64>, mv: Option<u64>) -> Row {
    let ts = end(APPLY) - 200_000;
    Row {
        seq: 0,
        input: "left_flipper".into(),
        down: true,
        sdl_ts_ns: ts,
        apply_tick: APPLY,
        apply_tick_end_sdl_ns: end(APPLY),
        prev_tick_end_sdl_ns: end(APPLY - 1),
        drain_sdl_ns: end(APPLY) - MS / 4,
        prev_drain_sdl_ns: end(APPLY - 1) - MS / 4,
        dropped_ticks_at_apply: 0,
        stall: false,
        move_tick: mv,
        received_sdl_ns: ts - MS / 10,
        first_eligible_tick: APPLY,
        buffer_deferred: false,
        coil_tick: coil,
        ..Row::default()
    }
}

fn press_cm(c: u64, m: u64) -> Row {
    press(Some(APPLY + c), Some(APPLY + c + m))
}

fn shutdown() -> Shutdown {
    Shutdown {
        ticks: 60_000,
        dropped: 0,
        frames: 0,
        input_dropped: 0,
    }
}

fn eval_rows(rows: Vec<Row>, run_end_ns: u64, frames: Vec<Frame>, p: &Params) -> Verdict {
    let trace = Trace {
        run_end_ns,
        rows,
        frames,
        overflows: 0,
    };
    evaluate(&trace, &shutdown(), p)
}

/// One row, the run ending 2 s after the press (far outside every tail).
fn eval(row: Row, p: &Params) -> Verdict {
    let run_end = row.sdl_ts_ns + 2_000 * MS;
    eval_rows(vec![row], run_end, vec![], p)
}

fn names_coil(v: &Verdict) -> bool {
    v.a.failures.iter().any(|f| f.contains("coil_tick"))
}

/// REQ-LAT-005: the head-shaped row (coil in the applying tick, the bat at
/// 1 degree 6 ticks later) passes check a.
#[test]
fn req_lat_005_head_shaped_row_passes_check_a() {
    let p = params();
    assert!(
        p.coil_to_move_ticks >= 6,
        "default coil-to-move bound {p:?}"
    );
    let v = eval(press_cm(0, 6), &p);
    assert!(v.a.passed(), "{:?}", v.a.failures);
    // The summary carries the two new maxima.
    let _ = (
        v.summary.max_apply_to_coil_ticks,
        v.summary.max_coil_to_move_ticks,
    );
}

/// REQ-LAT-005 / REQ-LAT-001 ACCEPTANCE: a coil energised late (more than
/// `coil_energise_ticks` after the applying tick) with the bat still at
/// 1 degree within the old total bound (apply + 8 ticks) fails check a, and
/// the failure names `coil_tick`.
#[test]
fn req_lat_005_acceptance_late_coil_within_old_total_bound_fails() {
    let p = params();
    // Documented expectation: the two default legs sum to at most the old
    // single bound of 8 ticks.
    assert!(
        p.coil_energise_ticks + p.coil_to_move_ticks <= 8,
        "defaults {p:?}"
    );
    let late = p.coil_energise_ticks + 3;
    let mv = (APPLY + 8).max(APPLY + late);
    let row = press(Some(APPLY + late), Some(mv));
    assert!(mv - (APPLY + late) <= p.coil_to_move_ticks);
    let v = eval(row, &p);
    assert!(!v.a.passed(), "a late coil must fail check a");
    assert!(names_coil(&v), "{:?}", v.a.failures);
    // The same row with the coil in time passes: only the coil leg failed.
    let ok = eval(press(Some(APPLY + p.coil_energise_ticks), Some(mv)), &p);
    assert!(ok.a.passed(), "{:?}", ok.a.failures);
}

/// REQ-LAT-005: the apply-to-coil bound is inclusive: `coil_energise_ticks`
/// passes, one more fails.
#[test]
fn req_lat_005_apply_to_coil_bound_is_inclusive() {
    let p = params();
    let ce = p.coil_energise_ticks;
    assert!(eval(press_cm(ce, 0), &p).a.passed());
    let v = eval(press_cm(ce + 1, 0), &p);
    assert!(!v.a.passed());
    assert!(names_coil(&v), "{:?}", v.a.failures);
}

/// REQ-LAT-005: coil at the applying tick and `move - coil ==
/// coil_to_move_ticks` passes; one more fails.
#[test]
fn req_lat_005_coil_to_move_bound_is_inclusive() {
    let p = params();
    let cm = p.coil_to_move_ticks;
    let v = eval(press_cm(0, cm), &p);
    assert!(v.a.passed(), "{:?}", v.a.failures);
    let v = eval(press_cm(0, cm + 1), &p);
    assert!(!v.a.passed());
    assert!(names_coil(&v), "{:?}", v.a.failures);
}

/// REQ-LAT-005: a move before the coil fails (with the default legs and with
/// a widened apply-to-coil leg, where the move still follows the applying
/// tick).
#[test]
fn req_lat_005_move_before_coil_fails() {
    let p = params();
    let ce = p.coil_energise_ticks;
    let v = eval(press(Some(APPLY + ce), Some(APPLY + ce - 1)), &p);
    assert!(!v.a.passed(), "{:?}", v.a.failures);
    let wide = Params {
        coil_energise_ticks: ce + 2,
        ..p
    };
    let ok = eval(press(Some(APPLY + ce + 2), Some(APPLY + ce + 2)), &wide);
    assert!(ok.a.passed(), "{:?}", ok.a.failures);
    let v = eval(press(Some(APPLY + ce + 2), Some(APPLY + ce + 1)), &wide);
    assert!(!v.a.passed(), "move_tick < coil_tick");
    assert!(names_coil(&v), "{:?}", v.a.failures);
}

/// REQ-LAT-005: a coil before the applying tick fails.
#[test]
fn req_lat_005_coil_before_apply_fails() {
    let v = eval(press(Some(APPLY - 1), Some(APPLY)), &params());
    assert!(!v.a.passed());
    assert!(names_coil(&v), "{:?}", v.a.failures);
}

/// REQ-LAT-005: a press with a move but no `coil_tick` fails (outside the
/// end tail) and the failure names `coil_tick`.
#[test]
fn req_lat_005_missing_coil_with_move_fails() {
    let v = eval(press(None, Some(APPLY + 1)), &params());
    assert!(!v.a.passed());
    assert!(names_coil(&v), "{:?}", v.a.failures);
}

/// The end tail in ticks: `coil_energise_ticks + coil_to_move_ticks + 2`.
fn tail_ticks(p: &Params) -> u64 {
    p.coil_energise_ticks + p.coil_to_move_ticks + 2
}

fn eval_with_end(row: Row, run_end: u64, p: &Params) -> Verdict {
    eval_rows(vec![row], run_end, vec![], p)
}

/// REQ-LAT-005: a press with no `coil_tick` (and no move) passes only when
/// its applying tick ended within the tail of `run_end_ns` and it was
/// stamped at or before `run_end_ns`.
#[test]
fn req_lat_005_missing_coil_passes_only_in_end_tail() {
    let p = params();
    let tail = tail_ticks(&p);
    let row = press(None, None);
    let v = eval_with_end(row.clone(), end(APPLY) + (tail - 1) * MS, &p);
    assert!(v.a.passed(), "inside the tail: {:?}", v.a.failures);
    let v = eval_with_end(row.clone(), end(APPLY) + (tail + 1) * MS, &p);
    assert!(!v.a.passed(), "outside the tail");
    assert!(names_coil(&v), "{:?}", v.a.failures);
    let v = eval_with_end(row.clone(), end(APPLY) + 500 * MS, &p);
    assert!(!v.a.passed(), "far outside the tail");
    // Stamped after the run's end (the run ended 1 ns before the stamp).
    let v = eval_with_end(row.clone(), row.sdl_ts_ns - 1, &p);
    assert!(!v.a.passed(), "stamped after run_end_ns");
}

/// REQ-LAT-005: a press with a coil but no move follows the same tail rule.
#[test]
fn req_lat_005_coil_without_move_follows_the_tail_rule() {
    let p = params();
    let tail = tail_ticks(&p);
    let row = press(Some(APPLY), None);
    let v = eval_with_end(row.clone(), end(APPLY) + (tail - 1) * MS, &p);
    assert!(v.a.passed(), "inside the tail: {:?}", v.a.failures);
    let v = eval_with_end(row.clone(), end(APPLY) + (tail + 1) * MS, &p);
    assert!(!v.a.passed(), "outside the tail");
    let v = eval_with_end(row.clone(), row.sdl_ts_ns - 1, &p);
    assert!(!v.a.passed(), "stamped after run_end_ns");
}

/// A stalled press: stamped at 104.5 ms inside a 20 ms stall window
/// ([100 ms, 120 ms]) and applied in tick 105 (its first eligible tick), so
/// the lateness sub-check passes; coil and move ticks relative to 105.
fn stalled(c: u64, m: u64) -> Row {
    Row {
        sdl_ts_ns: E0 + 104_500_000,
        received_sdl_ns: E0 + 104_000_000,
        apply_tick: 105,
        apply_tick_end_sdl_ns: end(105),
        prev_tick_end_sdl_ns: end(104),
        first_eligible_tick: 105,
        stall: true,
        prev_drain_sdl_ns: E0 + 100 * MS,
        drain_sdl_ns: E0 + 120 * MS,
        coil_tick: Some(105 + c),
        move_tick: Some(105 + c + m),
        ..press(None, None)
    }
}

/// REQ-LAT-004 / REQ-LAT-005: a stall adds no allowance to either tick leg.
#[test]
fn req_lat_005_stall_adds_no_allowance_to_the_tick_legs() {
    let p = params();
    let (ce, cm) = (p.coil_energise_ticks, p.coil_to_move_ticks);
    let ok = eval(stalled(ce, cm), &p);
    assert!(ok.a.passed(), "{:?}", ok.a.failures);
    assert_eq!(ok.summary.stalled_presses, 1);
    let late_coil = eval(stalled(ce + 3, 0), &p);
    assert!(!late_coil.a.passed(), "late coil with a stall");
    assert!(names_coil(&late_coil), "{:?}", late_coil.a.failures);
    let late_move = eval(stalled(0, cm + 1), &p);
    assert!(!late_move.a.passed(), "late move with a stall");
}

/// Frames for a press applied in `APPLY` whose bat moves in `move_tick`: a
/// frame presented before the press, then one per tick from the move on,
/// each drawing the tick it follows.
fn frames_after(move_tick: u64) -> Vec<Frame> {
    let mut f = vec![Frame {
        frame: 0,
        snap_tick: APPLY - 5,
        present_ns: end(APPLY - 4),
    }];
    for k in 0..40u64 {
        f.push(Frame {
            frame: k + 1,
            snap_tick: move_tick + k,
            present_ns: end(move_tick + k) + MS / 2,
        });
    }
    f
}

/// REQ-LAT-001: a late coil does not fail check b when the frame data are
/// fine (check b keeps `move_tick`): check b is the same as for the in-time
/// row with the same move.
#[test]
fn req_lat_001_late_coil_does_not_fail_check_b() {
    let p = params();
    let mv = APPLY + 8;
    let frame = |mut r: Row| {
        r.frame = Some(1);
        r.frame_snap_tick = Some(mv);
        r.present_ns = Some(end(mv) + MS / 2);
        r.frames_to_photon = Some(1);
        r
    };
    let run = |r: Row| {
        let end_ns = r.sdl_ts_ns + 2_000 * MS;
        eval_rows(vec![frame(r)], end_ns, frames_after(mv), &p)
    };
    let ok = run(press(Some(APPLY), Some(mv)));
    assert!(ok.b.passed(), "baseline check b: {:?}", ok.b.failures);
    let late = run(press(Some(APPLY + p.coil_energise_ticks + 3), Some(mv)));
    assert!(!late.a.passed(), "the late coil fails a");
    assert!(late.b.passed(), "{:?}", late.b.failures);
    assert_eq!(late.b, ok.b);
}

/// REQ-LAT-005: releases and non-flipper presses are ignored by the coil
/// rules (no `coil_tick`, or one far out of bounds).
#[test]
fn req_lat_005_release_and_non_flipper_rows_are_ignored() {
    let p = params();
    let press_row = press_cm(0, 1);
    let release = Row {
        seq: 1,
        down: false,
        sdl_ts_ns: end(120) - 200_000,
        received_sdl_ns: end(120) - 300_000,
        apply_tick: 120,
        apply_tick_end_sdl_ns: end(120),
        prev_tick_end_sdl_ns: end(119),
        drain_sdl_ns: end(120) - MS / 4,
        prev_drain_sdl_ns: end(119) - MS / 4,
        first_eligible_tick: 120,
        coil_tick: None,
        move_tick: None,
        ..press_row.clone()
    };
    let start = |seq: u64, coil: Option<u64>| Row {
        seq,
        input: "start".into(),
        coil_tick: coil,
        move_tick: None,
        ..release.clone()
    };
    let non_flipper = Row {
        down: true,
        ..start(2, None)
    };
    let non_flipper_odd = Row {
        down: true,
        sdl_ts_ns: end(130) - 200_000,
        received_sdl_ns: end(130) - 300_000,
        apply_tick: 130,
        apply_tick_end_sdl_ns: end(130),
        prev_tick_end_sdl_ns: end(129),
        drain_sdl_ns: end(130) - MS / 4,
        prev_drain_sdl_ns: end(129) - MS / 4,
        first_eligible_tick: 130,
        ..start(3, Some(10))
    };
    let release_odd = Row {
        seq: 4,
        coil_tick: Some(1),
        sdl_ts_ns: end(140) - 200_000,
        received_sdl_ns: end(140) - 300_000,
        apply_tick: 140,
        apply_tick_end_sdl_ns: end(140),
        prev_tick_end_sdl_ns: end(139),
        drain_sdl_ns: end(140) - MS / 4,
        prev_drain_sdl_ns: end(139) - MS / 4,
        first_eligible_tick: 140,
        ..release.clone()
    };
    let rows = vec![
        press_row,
        release,
        non_flipper,
        non_flipper_odd,
        release_odd,
    ];
    let v = eval_rows(rows, end(140) + 2_000 * MS, vec![], &p);
    assert!(v.a.passed(), "{:?}", v.a.failures);
    assert_eq!(v.summary.presses, 1);
}

// ----------------------------------------------------------------- parser

/// A valid 20-field event row (a left-flipper press applied in tick 100,
/// coil and move in tick 100).
fn fields() -> Vec<String> {
    let ts = end(100) - 200_000;
    let v: [u64; 20] = [
        0,
        0,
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
    ];
    v.iter()
        .enumerate()
        .map(|(i, v)| match i {
            1 => "left_flipper".to_owned(),
            12..=15 => String::new(),
            _ => v.to_string(),
        })
        .collect()
}

fn text(header: &str, row: &str) -> String {
    format!(
        "{header}\n{row}\n\nframe,snap_tick,present_ns\n\
         # overflows: input=0 move=0 frame=0 pending=0\n# run_end_ns={}\n",
        end(100) + 100 * MS
    )
}

/// REQ-LAT-005: the parser accepts 20 columns (`coil_tick` parsed, empty
/// accepted as `None`), and rejects a 19-column trace, a non-integer
/// `coil_tick` and a 21-field row.
#[test]
fn req_lat_005_parser_width_and_coil_field() {
    let f = fields();
    let t = parse_trace(&text(HEADER20, &f.join(","))).expect("20 columns");
    assert_eq!(t.rows.len(), 1);
    assert_eq!(t.rows[0].coil_tick, Some(100));
    assert_eq!(t.rows[0].move_tick, Some(100));

    let mut g = fields();
    g[19] = "103".into();
    assert_eq!(
        parse_trace(&text(HEADER20, &g.join(","))).unwrap().rows[0].coil_tick,
        Some(103)
    );
    g[19] = String::new();
    assert_eq!(
        parse_trace(&text(HEADER20, &g.join(","))).unwrap().rows[0].coil_tick,
        None,
        "empty coil_tick"
    );

    assert!(
        parse_trace(&text(HEADER19, &f[..19].join(","))).is_err(),
        "a 19-column trace"
    );
    assert!(
        parse_trace(&text(HEADER20, &f[..19].join(","))).is_err(),
        "a 19-field row under the 20-column header"
    );
    for bad in ["1x", "-3", "1.5", "abc"] {
        let mut b = fields();
        b[19] = bad.into();
        assert!(
            parse_trace(&text(HEADER20, &b.join(","))).is_err(),
            "coil_tick {bad:?}"
        );
    }
    let mut h = fields();
    h.push("0".into());
    assert!(
        parse_trace(&text(HEADER20, &h.join(","))).is_err(),
        "21 fields"
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 256,
        rng_seed: RngSeed::Fixed(0x062_0004),
        ..ProptestConfig::default()
    })]

    /// R11: `parse_trace` never panics on arbitrary bytes, nor on a valid
    /// trace with a field replaced or with a truncation.
    #[test]
    fn req_lat_005_parse_trace_survives_random_bytes(
        bytes in proptest::collection::vec(any::<u8>(), 0..300),
        idx in 0usize..20,
        junk in ".{0,24}",
        cut in 0usize..600,
    ) {
        let s = String::from_utf8_lossy(&bytes);
        let _ = parse_trace(&s);
        let _ = parse_trace(&format!("{HEADER20}\n{s}"));
        let mut f = fields();
        f[idx] = junk.replace(['\n', '\r'], "");
        let _ = parse_trace(&text(HEADER20, &f.join(",")));
        let full = text(HEADER20, &fields().join(","));
        let at = cut.min(full.len());
        let _ = parse_trace(&full[..at]);
    }

    /// REQ-LAT-005 (R7, property): a clean press with `coil = apply + c` and
    /// `move = coil + m` passes check a iff `c <= coil_energise_ticks` and
    /// `m <= coil_to_move_ticks`.
    #[test]
    fn req_lat_005_check_a_iff_both_legs_in_bound(c in 0u64..12, m in 0u64..14) {
        let p = params();
        let v = eval(press_cm(c, m), &p);
        let want = c <= p.coil_energise_ticks && m <= p.coil_to_move_ticks;
        prop_assert_eq!(v.a.passed(), want, "c {} m {}: {:?}", c, m, &v.a.failures);
    }
}
