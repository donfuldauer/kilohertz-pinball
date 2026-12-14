//! #172 KP-078 spec tests: the instrumented module's weighted call-depth
//! counter (REQ-WEB-006, SPEC §3.4 instrumented-module rule, D10).
//!
//! SPEC §3.4: every Wasm rules module is rewritten at load time with fuel and
//! a weighted call-depth counter (limit: 256 KiB of estimated frame bytes;
//! frame weight `16 × (params + locals + max operand stack) + 64`, spike
//! decision S4-3). Checked black-box:
//!
//! * the spike's recursion module (`on_switch_edge(n, _)` recurses `n` deep,
//!   each frame keeping `L` loaded i32 locals live) completes for exactly
//!   n ≤ 2 338 / 711 / 229 / 78 / 15 with L = 0 / 16 / 64 / 200 / 1 000
//!   (the spike's `max_ok_depth`, the issue's binding numbers), and the
//!   next n traps with `why == WHY_DEPTH`; the next `begin` clears `why`
//!   and the depth global;
//! * depth instrumentation leaves the fuel used equal to native wasmtime;
//! * the three production rules modules stay within 4 calls (≤ 2 048
//!   estimated bytes) over seeded game-like traffic;
//! * properties: a deeper n never succeeds where a shallower failed, and
//!   the bisected limit follows the published frame weights for any limit.
//!
//! Counting convention found (DECISIONS "#172 KP-078 (tester) — depth
//! counting convention"): n is the recursion argument (the switch id); a
//! completing call holds n + 1 frames of `$r` plus the `on_switch_edge`
//! frame, and the call traps when the frames in use would exceed the limit.

mod spec_instr172_support;

use pin_script::wasm::instrument::{Config, DEPTH_LIMIT_BYTES, WHY_DEPTH, instrument};
use proptest::prelude::*;
use spec_instr172_support::{
    BUDGET, IMPORTS, Kill, Outcome, Runner, TABLES, production, switch_list, traffic, validate, wat,
};
use std::fmt::Write as _;
use wasmtime::Val;

/// Fuel for the recursion probes: large enough that only depth decides.
const BIG: u64 = 100_000_000;

/// The issue's binding numbers: (live locals L, largest completing n).
const EXPECTED: [(u32, u32); 5] = [(0, 2_338), (16, 711), (64, 229), (200, 78), (1_000, 15)];

/// The spike's recursion module with the standard host import stub:
/// `on_switch_edge(n, _)` calls `$r(n)`, which keeps `locals` loaded i32
/// locals live across its self-call `$r(n - 1)`.
fn recursion_module(locals: u32) -> Vec<u8> {
    let mut body = String::new();
    for i in 1..=locals {
        // Loaded values cannot be rematerialised after the call.
        let _ = write!(
            body,
            "(local.set {i} (i32.load offset={} (i32.const 0)))",
            (i % 8000) * 4
        );
    }
    body.push_str("(if (local.get 0) (then (call $r (i32.sub (local.get 0) (i32.const 1)))))");
    let mut sum = "(local.get 0)".to_owned();
    for i in 1..=locals {
        sum = format!("(i32.add {sum} (local.get {i}))");
    }
    let _ = write!(body, "(global.set $g {sum})");
    let decl = if locals > 0 {
        format!("(local {})", "i32 ".repeat(locals as usize))
    } else {
        String::new()
    };
    wat(&format!(
        r#"(module {IMPORTS}
  (memory (export "memory") 1)
  (global $g (mut i32) (i32.const 0))
  (func $r (param i32) {decl} {body})
  (func (export "on_init"))
  (func (export "on_tick"))
  (func (export "on_switch_edge") (param i32 i32) (call $r (local.get 0))))"#
    ))
}

/// Index of `$r`, `on_init`, `on_tick`, `on_switch_edge` among the defined
/// functions (imports excluded).
const R: usize = 0;
const EDGE: usize = 3;

/// The recursion module instrumented with `limit` (default when `None`).
fn probe(locals: u32, limit: Option<u32>) -> (Runner, Vec<u32>) {
    let bin = recursion_module(locals);
    let mut cfg = Config::engine(BIG);
    if let Some(b) = limit {
        cfg = cfg.with_depth_limit(b);
    }
    let out = instrument(&bin, &cfg).unwrap_or_else(|e| panic!("instrument: {e}"));
    validate(&out.bytes).unwrap_or_else(|e| panic!("instrumented module invalid: {e}"));
    let r = Runner::from_instrumented(&out, 1, false).expect("instantiate");
    (r, out.frame_weights)
}

fn run(r: &mut Runner, n: u32) -> Outcome {
    r.call("on_switch_edge", &[Val::I32(n as i32), Val::I32(1)], BIG)
}

fn ok(r: &mut Runner, n: u32) -> bool {
    match run(r, n) {
        Outcome::Ok(_) => true,
        Outcome::Stack(Kill::Depth) => false,
        o => panic!("SPEC §3.4: recursion n={n} neither completed nor hit the depth limit: {o:?}"),
    }
}

/// Largest n in 0..=65 535 that completes (`None`: even n = 0 traps;
/// 65 535 completing returns 65 535).
fn max_ok(r: &mut Runner) -> Option<u32> {
    if !ok(r, 0) {
        return None;
    }
    if ok(r, 65_535) {
        return Some(65_535);
    }
    let (mut lo, mut hi) = (0u32, 65_535u32);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if ok(r, mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Some(lo)
}

/// SPEC §3.4, REQ-WEB-006, S4-3: the default limit is 256 KiB of estimated
/// frame bytes.
#[test]
fn default_depth_limit_is_256_kib_spec_3_4() {
    assert_eq!(DEPTH_LIMIT_BYTES, 262_144);
    assert_eq!(WHY_DEPTH, 2);
}

/// SPEC §3.4, S4-3: `frame_weights` lists every defined function's weight,
/// `16 × (params + locals + max operand stack) + 64`, imports excluded.
#[test]
fn frame_weights_follow_the_published_formula_spec_3_4() {
    for (l, _) in EXPECTED {
        let out = instrument(&recursion_module(l), &Config::engine(BIG)).expect("instrument");
        // $r: 1 param, l locals, operand stack 2; on_init and on_tick: empty;
        // on_switch_edge: 2 params, operand stack 1.
        assert_eq!(
            out.frame_weights,
            vec![16 * (1 + l + 2) + 64, 64, 64, 16 * (2 + 1) + 64],
            "SPEC §3.4 frame weights for L = {l}"
        );
    }
}

/// SPEC §3.4, REQ-WEB-006 (issue #172 acceptance): the recursion module
/// completes for exactly n ≤ 2 338 / 711 / 229 / 78 / 15 with L = 0 / 16 /
/// 64 / 200 / 1 000; the next n traps with `why == WHY_DEPTH`; the next
/// `begin` clears `why` and the depth global, and a small n completes.
#[test]
fn recursion_limit_matches_the_spike_frame_counts_req_web_006() {
    let mut seen = Vec::new();
    for (l, want) in EXPECTED {
        let (mut r, _) = probe(l, None);
        let got = max_ok(&mut r);
        seen.push((l, got));
        assert_eq!(
            got,
            Some(want),
            "SPEC §3.4 / REQ-WEB-006: largest completing depth for L = {l} (all so far: {seen:?})"
        );
        // The kill point.
        let o = run(&mut r, want + 1);
        assert_eq!(o, Outcome::Stack(Kill::Depth), "L = {l}, n = {}", want + 1);
        assert_eq!(r.why(), WHY_DEPTH, "why after the depth trap, L = {l}");
        // `begin` resets.
        r.begin(BIG);
        assert_eq!(r.why(), 0, "why after begin, L = {l}");
        assert_eq!(r.depth_global(), 0, "depth global after begin, L = {l}");
        assert!(matches!(run(&mut r, 3), Outcome::Ok(_)), "L = {l}: n = 3");
        assert_eq!(r.why(), 0);
        assert_eq!(r.depth_global(), 0, "depth global after a completed call");
        // At the limit itself the call still completes, repeatedly.
        assert!(ok(&mut r, want) && ok(&mut r, want), "L = {l}: n = {want}");
    }
    eprintln!("observed max_ok_depth per L: {seen:?}");
}

/// REQ-WEB-006 (fuel unchanged by depth instrumentation): completing
/// recursions use exactly the fuel native wasmtime charges the original.
#[test]
fn depth_counter_leaves_fuel_equal_to_wasmtime_req_web_006() {
    for (l, _) in EXPECTED {
        let bin = recursion_module(l);
        let mut nat = Runner::native(&bin, 1).expect("native");
        let (mut ins, _) = probe(l, None);
        for n in [0u32, 1, 2, 5, 10, 15] {
            let a = run(&mut nat, n);
            let b = run(&mut ins, n);
            assert!(matches!(a, Outcome::Ok(_)), "native L={l} n={n}: {a:?}");
            assert_eq!(b, a, "REQ-WEB-006 fuel used, L = {l}, n = {n}");
        }
    }
}

/// SPEC §3.4 (production modules stay within 4 calls): each committed
/// production `rules.wasm`, instrumented with the default limit, runs
/// `on_init` and seeded game-like traffic with every callback completing
/// and `why` 0; the peak weighted depth (the smallest limit with no depth
/// trap over the same traffic) is ≤ 4 × the largest frame weight and
/// ≤ 2 048 bytes.
#[test]
fn production_modules_stay_within_four_calls_spec_3_4() {
    const SEEDS: [u64; 3] = [1, 0x5eed_0172, 0xdead_beef_cafe];
    const TICKS: i64 = 3_000;
    for table in TABLES {
        let bin = production(table);
        let switches = switch_list(table);
        let numbers: Vec<i32> = switches.iter().map(|s| s.1).collect();
        assert!(!numbers.is_empty(), "{table}: no switches");
        let out = instrument(&bin, &Config::engine(BUDGET)).expect("instrument");
        validate(&out.bytes).unwrap_or_else(|e| panic!("{table}: invalid instrumented: {e}"));
        let max_w = *out.frame_weights.iter().max().expect("functions");
        // Default limit: everything completes, why stays 0, depth returns to 0.
        let mut calls = 0u64;
        for seed in SEEDS {
            let mut r = Runner::from_instrumented(&out, seed, false).expect("instantiate");
            r.set_switch_names(&switches);
            traffic(&mut r, &numbers, seed, TICKS, |r, cb, o| {
                calls += 1;
                assert!(
                    matches!(o, Outcome::Ok(_)),
                    "{table} seed {seed:#x} {cb:?}: {o:?}"
                );
                assert_eq!(r.why(), 0, "{table} {cb:?}: why");
                assert_eq!(r.depth_global(), 0, "{table} {cb:?}: depth global");
                true
            });
        }
        assert!(calls > TICKS as u64);
        // Peak: smallest limit with no depth trap over the same traffic.
        let clean = |b: u32| {
            let cfg = Config::engine(BUDGET).with_depth_limit(b);
            let o = instrument(&bin, &cfg).expect("instrument");
            let mut good = true;
            for seed in SEEDS {
                let mut r = Runner::from_instrumented(&o, seed, false).expect("instantiate");
                r.set_switch_names(&switches);
                traffic(&mut r, &numbers, seed, TICKS, |_, _, o| {
                    if o == Outcome::Stack(Kill::Depth) {
                        good = false;
                    }
                    good
                });
                if !good {
                    break;
                }
            }
            good
        };
        assert!(!clean(0), "{table}: a zero limit must trap");
        assert!(clean(DEPTH_LIMIT_BYTES));
        let (mut lo, mut hi) = (0u32, DEPTH_LIMIT_BYTES);
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if clean(mid) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        let peak = hi;
        eprintln!(
            "{table}: peak weighted depth {peak} bytes, max frame weight {max_w}, {} functions",
            out.frame_weights.len()
        );
        assert!(
            peak <= 4 * max_w,
            "SPEC §3.4: {table} peak {peak} > 4 calls of {max_w}"
        );
        assert!(
            peak <= 2_048,
            "SPEC §3.4: {table} peak {peak} > 2 048 bytes"
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 24,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// SPEC §3.4 (depth monotonicity): for the recursion shape, a deeper n
    /// never completes where a shallower one hit the depth limit.
    #[test]
    fn deeper_never_succeeds_where_shallower_failed(
        l in 0u32..=300,
        a in 0u32..4_000,
        d in 1u32..4_000,
        limit in prop_oneof![Just(DEPTH_LIMIT_BYTES), 512u32..=DEPTH_LIMIT_BYTES],
    ) {
        let (mut r, _) = probe(l, Some(limit));
        let b = a + d;
        let ok_b = ok(&mut r, b);
        let ok_a = ok(&mut r, a);
        prop_assert!(!(ok_b && !ok_a), "L={l} limit={limit}: n={b} ok but n={a} failed");
    }

    /// SPEC §3.4, S4-3: for any limit, the largest completing n is the
    /// largest n whose frames (`on_switch_edge` + (n + 1) × `$r`, weights
    /// from `frame_weights`) fit within the limit.
    #[test]
    fn bisected_limit_follows_frame_weights(
        l in 0u32..=200,
        limit in 0u32..=DEPTH_LIMIT_BYTES,
    ) {
        let (mut r, w) = probe(l, Some(limit));
        let (we, wr) = (w[EDGE], w[R]);
        let want = if limit < we + wr { None } else { Some((limit - we) / wr - 1) };
        prop_assert_eq!(max_ok(&mut r), want, "L={} limit={} weights {:?}", l, limit, w);
        // Exactly at the limit still completes; one byte less does not.
        if let Some(n) = want {
            let exact = we + wr * (n + 1);
            let (mut r2, _) = probe(l, Some(exact));
            prop_assert!(ok(&mut r2, n));
            let (mut r3, _) = probe(l, Some(exact - 1));
            prop_assert!(!ok(&mut r3, n));
        }
    }
}
