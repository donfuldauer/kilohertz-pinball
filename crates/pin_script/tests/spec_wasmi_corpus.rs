//! #174 KP-080 spec tests (Independent Tester): the wasmi backend runs the
//! load-time instrumented module exactly like native wasmtime
//! (REQ-WEB-006; SPEC §0 D10 amended: "Wasm rules run from a
//! load-time-instrumented module on every platform: wasmtime natively and
//! wasmi 2.0.2 in the browser; the rewrite's fuel ... and weighted
//! call-depth counter decide every kill point"; SPEC §3.4; D25; D45).
//!
//! Black-box: only `pin_script::wasm::wasmi::WasmiBackend`, the reference
//! `pin_script::wasm::WasmScriptBackend`, `NameTables`, the instrumentation
//! API and the `pin_core` scripting contract are used.
//!
//! * The 82-line adversarial corpus of KP-079 (79 modules + 3 bisected
//!   fuel boundaries) gives identical lines on both engines (82/82):
//!   load class, per-call outcome class, exact fuel per call, queue digest,
//!   host RNG, guest memory size and scores. Raw trap texts are compared
//!   too: host traps, the depth fault and fuel faults must be equal
//!   verbatim; engine-trap texts that differ (same class) are listed.
//! * Seeded game traffic on the three production modules is identical.
//! * Depth and fuel limits, the per-tick budget (D45), the start-function
//!   budget, `id_of` charges, the tilt state, the hot-reload refusal and
//!   the load errors equal native.
//! * Bounded random bytes never panic or hang `WasmiBackend::new` (R11),
//!   and a wasm-smith property compares both engines on small modules.

mod spec_wasmi_support;

use pin_core::{HostCommandQueue, ScriptError, TableScriptBackend};
use pin_core::{Pcg32, Rng, SeedableRng};
use pin_script::NameTables;
use pin_script::wasm::WasmConfig;
use pin_script::wasm::instrument::{Config as InstrConfig, DEPTH_LIMIT_BYTES, instrument};
use pin_script::wasm::wasmi::WasmiBackend;
use proptest::prelude::*;
use spec_wasmi_support::web::corpus::{self, Call, Case};
use spec_wasmi_support::web::{
    BOUNDARY_CASES, ENGINE_FUEL, FuelMode, MAX_BISECT, Run, SEED, Step, cfg, corpus_names, norm,
    one_per_tick, parse_fuels, queue_digest, read_golden, recursion_module, table_file, watchdog,
};
use spec_wasmi_support::{
    Engine, Host, boundary_line, case_line, fuel_of, load_class, production_script, run, step,
    table_names, tick_budget_text, variant,
};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Hang guard for the long tests (bisections replay many runs).
const LONG: u64 = 3_600;

/// The three production tables with a committed `rules.wasm`.
const TABLES: [&str; 3] = ["apex_circuit", "feature_lab", "sky_deck"];

/// The documented externref refusal line (DECISIONS #171 / #173).
const EXTERNREF_LINE: &str = "feat_reference_types";

/// The depth counter's fault (SPEC §3.4, DECISIONS #172 KP-078).
const DEPTH_FAULT: &str = "call stack exhausted (depth counter)";

/// Live i32 locals per frame → largest completing recursion depth
/// (DECISIONS #172 KP-078, asserted for native by KP-079).
const DEPTH_LIMITS: [(u32, u16); 5] = [(0, 2_338), (16, 711), (64, 229), (200, 78), (1_000, 15)];

/// The hot-reload refusal text (brief, DECISIONS "#174 KP-080 — no hot
/// reload on the web").
const NO_RELOAD: &str = "hot reload is not available on the web";

fn the_corpus() -> Vec<Case> {
    corpus::corpus(&table_file("apex_circuit", "rules.wasm"))
}

fn find<'a>(cases: &'a [Case], name: &str) -> &'a Case {
    cases
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no corpus case {name}"))
}

/// The KP-079 golden lines by key, used only as fuel hints (each value is
/// verified with F and F - 1 on the engine, else re-bisected).
fn golden_map() -> BTreeMap<String, String> {
    read_golden("golden.txt")
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let key = if let Some(rest) = l.strip_prefix("boundary ") {
                format!("boundary {}", rest.split(' ').next().unwrap_or(""))
            } else {
                l.split(' ').next().unwrap_or("").to_owned()
            };
            (key, l.to_owned())
        })
        .collect()
}

// Compile-time: the backend is `Send` (SPEC §3.4 `TableScriptBackend: Send`)
// and `Debug` (brief).
const _: fn() = || {
    fn send_debug<T: Send + std::fmt::Debug + TableScriptBackend>() {}
    send_debug::<WasmiBackend>();
};

// ---------------------------------------------------------------------------
// Raw error texts.

/// A pair of raw errors at one position that differ in text.
#[derive(Debug)]
struct TextPair {
    case: String,
    pos: usize,
    native: ScriptError,
    wasmi: ScriptError,
}

/// True for the classes whose text must be equal verbatim on both engines:
/// host traps (`pinball.`), the depth fault and fuel / memory faults, and
/// every load error.
fn must_match_verbatim(e: &ScriptError) -> bool {
    match e {
        ScriptError::Runtime(m) => m.contains("pinball.") || m == DEPTH_FAULT,
        _ => true,
    }
}

/// Compares the raw errors of two runs of one case. Returns the engine-trap
/// pairs that differ only in text (same class) and pushes every verbatim
/// violation to `strict`.
fn compare_texts(
    name: &str,
    a: &Run,
    b: &Run,
    pairs: &mut Vec<TextPair>,
    strict: &mut Vec<String>,
) {
    let mut errs: Vec<(usize, Option<ScriptError>, Option<ScriptError>)> =
        vec![(0, a.load.clone().err(), b.load.clone().err())];
    for (i, (x, y)) in a.recs.iter().zip(&b.recs).enumerate() {
        errs.push((i + 1, x.err.clone(), y.err.clone()));
    }
    for (pos, x, y) in errs {
        let (Some(x), Some(y)) = (x, y) else { continue };
        if x == y {
            continue;
        }
        if must_match_verbatim(&x) || must_match_verbatim(&y) || norm(&x) != norm(&y) {
            strict.push(format!("{name} @{pos}: native {x:?} / wasmi {y:?}"));
        } else {
            pairs.push(TextPair {
                case: name.to_owned(),
                pos,
                native: x,
                wasmi: y,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Deliverable 1: the corpus.

/// REQ-WEB-006, D10: the 82-line adversarial corpus (79 modules + 3
/// bisected fuel boundaries) is identical between native wasmtime running
/// the instrumented module and `WasmiBackend`: load class, outcome class
/// per call, exact fuel per call (verified with F and F - 1 on each
/// engine), queue digest, host RNG, memory size and scores. The
/// `feat_reference_types` line is the same `externref` load refusal on
/// both. Host-trap, depth-fault, fuel and load texts are equal verbatim;
/// engine-trap texts may differ only within their class and are printed.
#[test]
fn corpus_82_lines_identical_native_vs_wasmi_req_web_006_d10() {
    watchdog("corpus", LONG, corpus_identical);
}

fn corpus_identical() {
    let cases = the_corpus();
    assert_eq!(cases.len() + BOUNDARY_CASES.len(), 82, "82 corpus lines");
    let golden = golden_map();
    let mut same = 0usize;
    let mut differing: Vec<String> = Vec::new();
    let mut report = String::new();
    let mut pairs = Vec::new();
    let mut strict = Vec::new();
    for c in &cases {
        let hint = golden
            .get(c.name)
            .map(|g| parse_fuels(g))
            .unwrap_or_default();
        let (ln, rn) = case_line(Engine::Native, c, &FuelMode::Verify(&hint));
        let (lw, rw) = case_line(Engine::Wasmi, c, &FuelMode::Verify(&parse_fuels(&ln)));
        compare_texts(c.name, &rn, &rw, &mut pairs, &mut strict);
        if c.name == EXTERNREF_LINE {
            for (who, l) in [("native", &ln), ("wasmi", &lw)] {
                assert!(
                    l.contains("load=load:") && l.contains("externref"),
                    "DECISIONS #171/#173: {EXTERNREF_LINE} must be a load refusal naming \
                     externref on {who}: {l}"
                );
            }
        }
        if ln == lw {
            same += 1;
        } else {
            differing.push(c.name.to_owned());
            let _ = writeln!(report, "native: {ln}\nwasmi:  {lw}");
        }
    }
    for b in BOUNDARY_CASES {
        let key = format!("boundary {b}");
        let c = find(&cases, b);
        let ln = boundary_line(Engine::Native, c, golden.get(&key).map(String::as_str));
        let lw = boundary_line(Engine::Wasmi, c, Some(&ln));
        if ln == lw {
            same += 1;
        } else {
            differing.push(key);
            let _ = writeln!(report, "native: {ln}\nwasmi:  {lw}");
        }
    }
    eprintln!("corpus: {same}/82 identical");
    for p in &pairs {
        eprintln!(
            "engine-trap text differs (same class) {} @{}: native {:?} / wasmi {:?}",
            p.case, p.pos, p.native, p.wasmi
        );
    }
    assert!(
        strict.is_empty(),
        "REQ-WEB-006: host-trap / depth / fuel / load texts differ between engines:\n{}",
        strict.join("\n")
    );
    assert_eq!(
        same, 82,
        "REQ-WEB-006: {same}/82 corpus lines identical; differing: {differing:?}\n{report}"
    );
}

/// REQ-WEB-006, D10: seeded synthetic game traffic (`on_init`, then 20 000
/// ticks of 0-3 `on_switch_edge` calls plus `on_tick`; three seeds) on each
/// production `rules.wasm` gives the same per-callback outcome, queue
/// digest, scores, host RNG and memory size on both engines, with
/// `WasmConfig::engine()`.
#[test]
fn production_traffic_identical_native_vs_wasmi_req_web_006_d10() {
    watchdog("production", LONG, || {
        for table in TABLES {
            let bin = table_file(table, "rules.wasm");
            let names = table_names(table);
            for seed in [0x0174_0001u64, 0x0174_0002, 0x0174_0003] {
                let script = production_script(&names, seed, 20_000);
                let fuel = WasmConfig::engine().fuel_per_callback;
                let n = run(
                    Engine::Native,
                    &bin,
                    &names,
                    &script,
                    script.len(),
                    fuel,
                    seed,
                );
                let w = run(
                    Engine::Wasmi,
                    &bin,
                    &names,
                    &script,
                    script.len(),
                    fuel,
                    seed,
                );
                assert!(n.load.is_ok(), "{table}: native load {:?}", n.load);
                assert_eq!(n.load, w.load, "{table}: load");
                assert_eq!(n.recs.len(), w.recs.len());
                assert!(n.recs.len() > 20_000);
                for (i, (a, b)) in n.recs.iter().zip(&w.recs).enumerate() {
                    let what = format!("{table} seed {seed:#x} #{i} {:?}", script[i]);
                    assert_eq!(a.outcome, b.outcome, "{what}: outcome");
                    assert_eq!(a.err, b.err, "{what}: error");
                    assert_eq!(a.q, b.q, "{what}: queue digest");
                    assert_eq!(a.scores, b.scores, "{what}: scores");
                    assert_eq!(a.rng, b.rng, "{what}: host RNG");
                    assert_eq!(a.mem, b.mem, "{what}: memory size");
                }
                let faults = n.recs.last().map_or(0, |r| r.faults);
                assert_eq!(faults, 0, "{table}: the production run never faults");
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Deliverable 2: depth and fuel limits.

/// SPEC §3.4, D10, D25, REQ-WEB-006: on `WasmiBackend` the spike's
/// recursion module completes for exactly n ≤ 2 338 / 711 / 229 / 78 / 15
/// with 0 / 16 / 64 / 200 / 1 000 live locals per frame (the native
/// numbers), and n + 1 faults with exactly
/// `Runtime("call stack exhausted (depth counter)")` on both engines.
#[test]
fn recursion_limits_on_wasmi_are_the_depth_counter_d10_req_web_006() {
    watchdog("depth limits", LONG, || {
        let names = NameTables::default();
        for (locals, want) in DEPTH_LIMITS {
            let bin = recursion_module(locals);
            let w = instrument(&bin, &InstrConfig::engine(ENGINE_FUEL))
                .unwrap_or_else(|e| panic!("instrument: {e}"))
                .frame_weights;
            let fits = |n: u32| w[3] + w[0] * (n + 1) <= DEPTH_LIMIT_BYTES;
            assert!(fits(u32::from(want)) && !fits(u32::from(want) + 1));
            for engine in Engine::BOTH {
                let probe = |n: u16| -> Run {
                    run(
                        engine,
                        &bin,
                        &names,
                        &one_per_tick(&[Call::Switch(n, true)]),
                        1,
                        MAX_BISECT,
                        1,
                    )
                };
                let ok = |n: u16| -> bool {
                    match &probe(n).recs[0].err {
                        None => true,
                        Some(ScriptError::Runtime(m)) if m == DEPTH_FAULT => false,
                        Some(e) => panic!(
                            "{engine:?} L = {locals}, n = {n}: neither completed nor the depth \
                             fault: {e:?}"
                        ),
                    }
                };
                assert!(ok(0));
                assert!(!ok(u16::MAX));
                let (mut lo, mut hi) = (0u16, u16::MAX);
                while hi - lo > 1 {
                    let mid = lo + (hi - lo) / 2;
                    if ok(mid) {
                        lo = mid;
                    } else {
                        hi = mid;
                    }
                }
                assert_eq!(
                    lo, want,
                    "SPEC §3.4 {engine:?}: largest completing recursion depth with {locals} \
                     live locals"
                );
                let r = probe(want + 1);
                assert_eq!(
                    r.recs[0].err,
                    Some(ScriptError::Runtime(DEPTH_FAULT.into())),
                    "{engine:?}: the depth fault"
                );
                assert!(
                    r.recs[0].queue.is_empty(),
                    "a faulted callback queues nothing"
                );
            }
        }
    });
}

/// D25, D10: fuel exhaustion on `WasmiBackend` is `BudgetExceeded` and
/// tilts the backend, for back-edge loops, call loops and host-call loops,
/// with the engine budget and with small budgets (1, 10, 1 000); the fuel
/// of a counted loop is the same exact threshold as native.
#[test]
fn fuel_exhaustion_is_budget_exceeded_on_wasmi_d25_d10() {
    watchdog("fuel", 900, || {
        let cases = the_corpus();
        for name in [
            "inf_loop_backedge",
            "inf_loop_call",
            "inf_loop_hostcall_random",
            "inf_loop_hold_coil",
        ] {
            let c = find(&cases, name);
            for fuel in [1, 10, 1_000, ENGINE_FUEL] {
                let mut b = WasmiBackend::new(&c.bytes, &corpus_names(), cfg(fuel))
                    .unwrap_or_else(|e| panic!("{name}: {e}"));
                let mut h = Host::new();
                let q = h.tick(&mut b);
                assert!(b.is_faulted(), "{name} fuel {fuel}: tilted");
                assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded), "{name}");
                assert_eq!(b.fault_count(), 1);
                assert!(
                    q.coil_pulses.is_empty() && q.scores.is_empty(),
                    "{name}: dropped"
                );
            }
        }
        // Exact thresholds of a counted host-call loop equal native.
        let bin = spec_wasmi_support::burner(0, 0);
        for n in [0u16, 1, 7, 100, 4_000] {
            let s = [step(0, Call::Init), step(1, Call::Switch(n, true))];
            assert_eq!(
                fuel_of(Engine::Wasmi, &bin, &s, 1),
                fuel_of(Engine::Native, &bin, &s, 1),
                "D10: per-callback fuel of {n} iterations"
            );
        }
    });
}

/// D45, SPEC §3.4: on `WasmiBackend` the 200 000 per-tick allowance is
/// shared by the tick's `on_switch_edge` calls and `on_tick`, `on_init` is
/// not counted, a new tick has the full allowance, and the third callback
/// is killed with `BudgetExceeded` exactly where the allowance is gone:
/// every number equals native and the KP-079 golden.
#[test]
fn per_tick_budget_on_wasmi_equals_native_d45() {
    watchdog("tick budget", LONG, || {
        let native = tick_budget_text(Engine::Native);
        let wasmi = tick_budget_text(Engine::Wasmi);
        assert_eq!(wasmi, native, "D45: wasmi per-tick budget numbers");
        assert_eq!(
            wasmi,
            read_golden("tick_budget.txt"),
            "D45: the KP-079 numbers"
        );
    });
}

fn module(extra: &str, init: &str, tick: &str, switch: &str) -> Vec<u8> {
    corpus::wat(&corpus::m(extra, init, tick, switch))
}

fn start_module(pre: &str) -> Vec<u8> {
    module(
        &format!(
            "(global $g (mut i32) (i32.const 0))
             (func $s (local $i i32) {pre}
               (loop $l (local.set $i (i32.add (local.get $i) (i32.const 1)))
                 (br_if $l (i32.lt_u (local.get $i) (i32.const 3000))))
               (global.set $g (local.get $i)))
             (start $s)"
        ),
        "",
        "(call $set_score (i32.const 1) (i64.extend_i32_s (global.get $g)))",
        "",
    )
}

fn load_threshold(engine: Engine, bin: &[u8]) -> u64 {
    fuel_of(engine, bin, &[], 1)
}

/// D25, SPEC §3.4: the start function runs on the per-callback budget on
/// wasmi as natively (threshold S loads, S - 1 is `BudgetExceeded`, one
/// more fuel unit moves S by one; S equals native and the KP-079 golden),
/// and `id_of` costs one fuel unit per name byte plus one (the KP-079
/// numbers for L = 0, 10, 1 000, 60 000 on both engines).
#[test]
fn start_budget_and_id_of_charges_equal_native_d25() {
    watchdog("start/id_of", 1_800, || {
        let base = start_module("");
        let plus1 = start_module("(drop (i32.const 0))");
        let s = load_threshold(Engine::Wasmi, &base);
        assert_eq!(s, load_threshold(Engine::Native, &base));
        let err = |bin: &[u8], f: u64| WasmiBackend::new(bin, &corpus_names(), cfg(f)).err();
        assert_eq!(err(&base, s), None);
        assert_eq!(err(&base, s - 1), Some(ScriptError::BudgetExceeded));
        assert_eq!(err(&plus1, s), Some(ScriptError::BudgetExceeded));
        assert_eq!(err(&plus1, s + 1), None);
        assert_eq!(
            format!("start_threshold S={s}\n"),
            read_golden("start_fuel.txt")
        );
        let with = module(
            "",
            "",
            "",
            "(drop (call $id_of (i32.const 0) (i32.const 0) (local.get $id)))",
        );
        let mut text = String::new();
        for l in [0u16, 10, 1_000, 60_000] {
            let sc = [step(0, Call::Init), step(1, Call::Switch(l, true))];
            let fw = fuel_of(Engine::Wasmi, &with, &sc, 1);
            assert_eq!(fw, fuel_of(Engine::Native, &with, &sc, 1), "id_of L = {l}");
            let _ = writeln!(text, "id_of L={l} F={fw}");
        }
        assert_eq!(
            text,
            read_golden("id_of_fuel.txt"),
            "SPEC §3.4 id_of charges"
        );
    });
}

/// SPEC §3.4 faults ("tilt"), D25: after a trap `WasmiBackend` is faulted,
/// the trapping callback's commands are dropped, its held coils are
/// released exactly once, and every later callback queues nothing; the
/// same queues as native at every step.
#[test]
fn faulted_wasmi_backend_queues_nothing_and_releases_held_coils_d25() {
    watchdog("tilt", 600, || {
        let bad = module(
            "",
            "(call $hold (i32.const 4) (i32.const 1)) (call $hold (i32.const 7) (i32.const 1))",
            "(call $pulse (i32.const 1) (i32.const 20))
             (if (i64.gt_s (call $tick) (i64.const 2)) (then unreachable))",
            "(call $pulse (i32.const 2) (i32.const 20))",
        );
        let mut queues: Vec<Vec<HostCommandQueue>> = Vec::new();
        for engine in Engine::BOTH {
            let mut b = engine
                .load(&bad, &corpus_names(), cfg(ENGINE_FUEL))
                .expect("load");
            let mut h = Host::new();
            let mut qs = vec![h.init(b.as_mut())];
            assert_eq!(qs[0].coil_holds.len(), 2);
            qs.push(h.tick(b.as_mut()));
            assert_eq!(qs[1].coil_pulses.len(), 1);
            qs.push(h.tick(b.as_mut()));
            let q = h.tick(b.as_mut());
            assert!(b.faulted(), "{engine:?}: tilted");
            assert_eq!(b.faults(), 1);
            assert!(
                matches!(b.last(), Some(ScriptError::Runtime(m)) if m.contains("unreachable")),
                "{engine:?}: {:?}",
                b.last()
            );
            assert!(
                q.coil_pulses.is_empty(),
                "{engine:?}: trapping callback dropped"
            );
            let mut released: Vec<(u16, bool)> =
                q.coil_holds.iter().map(|(c, on)| (c.0, *on)).collect();
            released.sort_unstable();
            assert_eq!(
                released,
                [(4, false), (7, false)],
                "{engine:?}: released once"
            );
            qs.push(q);
            for _ in 0..3 {
                let t = h.tick(b.as_mut());
                assert_eq!(t, HostCommandQueue::default(), "{engine:?}: quiet");
                let e = h.edge(b.as_mut(), 3);
                assert_eq!(e, HostCommandQueue::default(), "{engine:?}: quiet");
                qs.push(t);
                qs.push(e);
            }
            assert_eq!(b.faults(), 1);
            queues.push(qs);
        }
        assert_eq!(queues[0], queues[1], "the same queues on both engines");
    });
}

/// REQ-WEB-006 (brief): `apply_reload` on `WasmiBackend` returns
/// `ScriptError::Load` containing "hot reload is not available on the
/// web", for a good module, garbage and the running module itself, and the
/// running module keeps running unchanged (not faulted, same scores).
#[test]
fn apply_reload_is_refused_on_the_web_req_web_006() {
    let good = module("", "", "(call $set_score (i32.const 1) (i64.const 42))", "");
    let other = module("", "", "(call $set_score (i32.const 1) (i64.const 7))", "");
    let mut b = WasmiBackend::new(&good, &corpus_names(), cfg(ENGINE_FUEL)).expect("load");
    let mut h = Host::new();
    h.init(&mut b);
    assert_eq!(h.tick(&mut b).scores.to_vec(), [(0, 42)]);
    for src in [other.as_slice(), b"not wasm", good.as_slice(), &[]] {
        match b.apply_reload(src) {
            Err(ScriptError::Load(m)) => assert!(m.contains(NO_RELOAD), "{m}"),
            other => panic!("apply_reload must be refused with Load, got {other:?}"),
        }
        assert!(!b.is_faulted());
        assert_eq!(
            h.tick(&mut b).scores.to_vec(),
            [(0, 42)],
            "unchanged module"
        );
    }
    assert_eq!(b.fault_count(), 0);
}

/// REQ-WEB-006, D25: `WasmiBackend::new` returns the same error class
/// (variant and normalised message) as native for bad input: non-Wasm
/// bytes, empty input, missing exports, a wrong import signature, an
/// unknown import, an oversize memory and table, a trapping start
/// function and a start function out of fuel. `config()` returns the
/// configuration it was built with.
#[test]
fn new_rejects_bad_input_like_native_req_web_006_d25() {
    let names = corpus_names();
    let plain = |body: &str| corpus::wat(&format!("(module {body})"));
    let exports = r#"(memory (export "memory") 1)
        (func (export "on_init")) (func (export "on_tick"))
        (func (export "on_switch_edge") (param i32 i32))"#;
    let bad: Vec<(&str, Vec<u8>)> = vec![
        ("non_wasm", b"hello, this is not a wasm module".to_vec()),
        ("empty", Vec::new()),
        ("header_only", b"\0asm\x01\0\0\0".to_vec()),
        (
            "missing_on_tick",
            plain(
                r#"(memory (export "memory") 1) (func (export "on_init"))
                   (func (export "on_switch_edge") (param i32 i32))"#,
            ),
        ),
        (
            "missing_memory",
            plain(
                r#"(func (export "on_init")) (func (export "on_tick"))
                   (func (export "on_switch_edge") (param i32 i32))"#,
            ),
        ),
        (
            "wrong_edge_signature",
            plain(
                r#"(memory (export "memory") 1) (func (export "on_init")) (func (export "on_tick"))
                   (func (export "on_switch_edge") (param i32))"#,
            ),
        ),
        (
            "wrong_import_signature",
            plain(&format!(
                r#"(import "pinball" "pulse_coil" (func (param i32))) {exports}"#
            )),
        ),
        (
            "wrong_import_result",
            plain(&format!(
                r#"(import "pinball" "tick" (func (result i32))) {exports}"#
            )),
        ),
        (
            "unknown_import",
            plain(&format!(
                r#"(import "pinball" "no_such_import" (func)) {exports}"#
            )),
        ),
        (
            "foreign_module_import",
            plain(&format!(
                r#"(import "env" "pulse_coil" (func (param i32 i32))) {exports}"#
            )),
        ),
        (
            "oversize_memory",
            plain(
                r#"(memory (export "memory") 33) (func (export "on_init")) (func (export "on_tick"))
                   (func (export "on_switch_edge") (param i32 i32))"#,
            ),
        ),
        (
            "oversize_table",
            plain(&format!("(table 70000 funcref) {exports}")),
        ),
        (
            "trapping_start",
            module("(func $s unreachable) (start $s)", "", "", ""),
        ),
        (
            "start_out_of_fuel",
            module("(func $s (loop $l (br $l))) (start $s)", "", "", ""),
        ),
        (
            "start_div_zero",
            module(
                "(func $s (drop (i32.div_u (i32.const 1) (i32.const 0)))) (start $s)",
                "",
                "",
                "",
            ),
        ),
    ];
    let mut report = Vec::new();
    for (name, bytes) in &bad {
        let n = Engine::Native
            .load(bytes, &names, WasmConfig::engine())
            .err();
        let w = Engine::Wasmi
            .load(bytes, &names, WasmConfig::engine())
            .err();
        let (Some(n), Some(w)) = (n.clone(), w.clone()) else {
            panic!(
                "{name}: both engines must refuse it (native refused: {}, wasmi refused: {})",
                n.is_some(),
                w.is_some()
            );
        };
        assert_eq!(
            variant(&w),
            variant(&n),
            "{name}: error variant ({n:?} / {w:?})"
        );
        assert_eq!(
            norm(&w),
            norm(&n),
            "{name}: normalised error ({n:?} / {w:?})"
        );
        if n != w {
            report.push(format!("{name}: native {n:?} / wasmi {w:?}"));
        }
    }
    let want = |name: &str| bad.iter().find(|(n, _)| *n == name).map(|x| &x.1).unwrap();
    let e = |name: &str| WasmiBackend::new(want(name), &names, WasmConfig::engine()).err();
    assert!(matches!(e("non_wasm"), Some(ScriptError::Load(_))));
    assert!(matches!(e("missing_on_tick"), Some(ScriptError::Load(_))));
    assert!(matches!(
        e("wrong_import_signature"),
        Some(ScriptError::Load(_))
    ));
    assert_eq!(e("oversize_memory"), Some(ScriptError::MemoryLimit));
    assert!(matches!(e("trapping_start"), Some(ScriptError::Load(_))));
    assert_eq!(e("start_out_of_fuel"), Some(ScriptError::BudgetExceeded));
    eprintln!("load error texts that differ (same class): {report:?}");
    let c = WasmConfig {
        memory_limit_bytes: 4 << 20,
        fuel_per_callback: 1_234,
    };
    let b = WasmiBackend::new(&module("", "", "", ""), &names, c).expect("load");
    assert_eq!(b.config(), c);
    assert_eq!(b.memory_size(), 65_536);
    assert_eq!(b.overflow_count(), 0);
    assert!(b.last_error().is_none());
    assert!(!format!("{b:?}").is_empty());
}

/// D25: the memory cap is `WasmConfig::memory_limit_bytes` on wasmi as
/// natively: for 2, 4 and 16 MiB a declared initial memory of exactly the
/// cap loads and one page more is `MemoryLimit`, and `memory.grow` one
/// page at a time returns -1 exactly at the cap.
#[test]
fn memory_cap_on_wasmi_follows_the_config_d25() {
    watchdog("caps", 600, || {
        for cap_pages in [32u32, 64, 256] {
            let c = WasmConfig {
                memory_limit_bytes: cap_pages as usize * 65_536,
                fuel_per_callback: ENGINE_FUEL,
            };
            let with_initial = |pages: u32| {
                corpus::wat(&corpus::m("", "", "", "").replace(
                    "(memory (export \"memory\") 1)",
                    &format!("(memory (export \"memory\") {pages})"),
                ))
            };
            let names = corpus_names();
            assert!(WasmiBackend::new(&with_initial(cap_pages), &names, c).is_ok());
            assert_eq!(
                WasmiBackend::new(&with_initial(cap_pages + 1), &names, c).err(),
                Some(ScriptError::MemoryLimit)
            );
            let grow = module(
                "",
                "",
                "(block $b (loop $l
                   (br_if $b (i32.eq (memory.grow (i32.const 1)) (i32.const -1)))
                   (br $l)))
                 (call $set_score (i32.const 1) (i64.extend_i32_u (memory.size)))",
                "",
            );
            let mut b = WasmiBackend::new(&grow, &names, c).expect("load");
            let q = Host::new().tick(&mut b);
            assert!(!b.is_faulted(), "{:?}", b.last_error());
            assert_eq!(q.scores.first().map(|s| s.1), Some(i64::from(cap_pages)));
            assert_eq!(b.memory_size(), cap_pages as usize * 65_536);
        }
    });
}

// ---------------------------------------------------------------------------
// R11: bounded random bytes.

/// Loads `m` on `engine`; if it loads, runs `on_init`, two edges and two
/// ticks. Returns the load class and a digest of the queues.
fn exercise(engine: Engine, m: &[u8], fuel: u64) -> (String, u64) {
    let mut b = match engine.load(m, &corpus_names(), cfg(fuel)) {
        Ok(b) => b,
        Err(e) => return (variant(&e).to_owned(), 0),
    };
    let mut h = Host::new();
    let mut d = 0u64;
    for q in [
        h.init(b.as_mut()),
        h.edge(b.as_mut(), 3),
        h.tick(b.as_mut()),
        h.edge(b.as_mut(), 20),
        h.tick(b.as_mut()),
    ] {
        d = d.rotate_left(7) ^ queue_digest(&q);
    }
    ("ok".to_owned(), d)
}

/// R11, D25, REQ-WEB-006: 2 112 bounded random inputs (bit flips, byte
/// overwrites, truncations and insertions of the three production
/// modules, plus pure random bytes with and without a Wasm header) never
/// panic or hang `WasmiBackend::new` (nor the callbacks of the modules that
/// load), with budgets 10, 1 000 and 100 000; each load result has the same
/// class as native, and a module that loads gives the same queues.
#[test]
fn random_bytes_never_panic_or_hang_on_wasmi_r11_req_web_006() {
    watchdog("random bytes", LONG, || {
        let mut rng = Pcg32::seed_from_u64(0x0174_b17e);
        let (mut tried, mut loaded) = (0u32, 0u32);
        let mut mismatches = Vec::new();
        let mut check = |m: &[u8], fuel: u64, what: String| {
            let w = exercise(Engine::Wasmi, m, fuel);
            let n = exercise(Engine::Native, m, fuel);
            tried += 1;
            if w.0 == "ok" {
                loaded += 1;
            }
            if w != n {
                mismatches.push(format!("{what}: native {n:?} / wasmi {w:?}"));
            }
        };
        for table in TABLES {
            let prod = table_file(table, "rules.wasm");
            for i in 0..600usize {
                let mut m = prod.clone();
                match i % 4 {
                    0 => {
                        for _ in 0..1 + rng.next_u32() % 4 {
                            let at = rng.next_u32() as usize % m.len();
                            m[at] ^= 1 << (rng.next_u32() % 8);
                        }
                    }
                    1 => {
                        let at = rng.next_u32() as usize % m.len();
                        m[at] = rng.next_u32() as u8;
                    }
                    2 => {
                        let at = 8 + rng.next_u32() as usize % (m.len() - 8);
                        m.truncate(at);
                    }
                    _ => {
                        let at = rng.next_u32() as usize % m.len();
                        for _ in 0..1 + rng.next_u32() as usize % 8 {
                            m.insert(at, rng.next_u32() as u8);
                        }
                    }
                }
                let fuel = [10, 1_000, ENGINE_FUEL][i % 3];
                check(&m, fuel, format!("{table} mutation {i}"));
            }
        }
        for i in 0..312usize {
            let n = rng.next_u32() as usize % 512;
            let mut m: Vec<u8> = (0..n).map(|_| rng.next_u32() as u8).collect();
            if i % 2 == 0 {
                let mut h = b"\0asm\x01\0\0\0".to_vec();
                h.extend_from_slice(&m);
                m = h;
            }
            check(&m, [10, ENGINE_FUEL][i % 2], format!("random {i}"));
        }
        eprintln!("random bytes: {tried} inputs, {loaded} loaded on wasmi");
        assert_eq!(tried, 2_112);
        assert!(loaded > 0, "some mutations must still load");
        assert!(
            mismatches.is_empty(),
            "REQ-WEB-006: random inputs behave differently ({}):\n{}",
            mismatches.len(),
            mismatches.join("\n")
        );
    });
}

// ---------------------------------------------------------------------------
// Property: wasm-smith modules on both engines.

/// wasm-smith configuration for small valid modules: no imports (the
/// wrapper below adds the rules ABI exports), MVP + bulk memory, multi
/// value, sign extension, saturating conversions, within the D25 limits.
fn smith_config() -> wasm_smith::Config {
    wasm_smith::Config {
        export_everything: false,
        allow_start_export: true,
        allow_floats: true,
        canonicalize_nans: false,
        disallow_traps: false,
        bulk_memory_enabled: true,
        multi_value_enabled: true,
        reference_types_enabled: false,
        saturating_float_to_int_enabled: true,
        sign_extension_ops_enabled: true,
        simd_enabled: false,
        relaxed_simd_enabled: false,
        threads_enabled: false,
        shared_everything_threads_enabled: false,
        tail_call_enabled: false,
        gc_enabled: false,
        exceptions_enabled: false,
        memory64_enabled: false,
        wide_arithmetic_enabled: false,
        extended_const_enabled: false,
        custom_page_sizes_enabled: false,
        custom_descriptors_enabled: false,
        compact_imports_enabled: false,
        generate_custom_sections: false,
        min_funcs: 1,
        max_funcs: 8,
        max_imports: 0,
        max_exports: 8,
        max_globals: 8,
        max_types: 12,
        max_instructions: 80,
        max_nesting_depth: 8,
        max_memories: 1,
        max_memory32_bytes: 2 << 20,
        max_tables: 1,
        max_table_elements: 64,
        max_data_segments: 3,
        max_element_segments: 3,
        max_elements: 16,
        max_values: 6,
        max_type_size: 32,
        ..wasm_smith::Config::default()
    }
}

fn uleb(mut v: u64, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        if v == 0 {
            out.push(b);
            return;
        }
        out.push(b | 0x80);
    }
}

fn sleb(mut v: i64, out: &mut Vec<u8>) {
    loop {
        let b = (v & 0x7f) as u8;
        v >>= 7;
        let done = (v == 0 && b & 0x40 == 0) || (v == -1 && b & 0x40 != 0);
        out.push(if done { b } else { b | 0x80 });
        if done {
            return;
        }
    }
}

/// Reads a LEB128 u32 at the start of `b`; returns it and its length.
fn read_uleb(b: &[u8]) -> (u64, usize) {
    let (mut v, mut shift) = (0u64, 0);
    for (i, &x) in b.iter().enumerate() {
        v |= u64::from(x & 0x7f) << shift;
        if x & 0x80 == 0 {
            return (v, i + 1);
        }
        shift += 7;
    }
    panic!("truncated LEB128");
}

/// `count + extra` followed by the old entries and `more`.
fn extend_vec_section(content: &[u8], extra: u64, more: &[u8]) -> Vec<u8> {
    let (n, len) = read_uleb(content);
    let mut out = Vec::new();
    uleb(n + extra, &mut out);
    out.extend_from_slice(&content[len..]);
    out.extend_from_slice(more);
    out
}

/// Turns a wasm-smith module (no imports) into a rules module: appends
/// `on_init` (calls every second function), `on_tick` (calls every
/// function) and `on_switch_edge(id, closed)` (calls every function, `id`
/// as the first i32 argument), each with seeded constant arguments and
/// dropped results; adds one page of memory when there is none; replaces
/// the exports with the four the ABI requires (adding the type, function
/// and code sections when the module has no functions). `None` when the
/// module has imports or a parameter type outside i32/i64/f32/f64.
fn rules_wrap(bin: &[u8], seed: u64) -> Option<Vec<u8>> {
    use wasmparser::{Parser, Payload, ValType};
    let mut sections: Vec<(u8, Vec<u8>)> = Vec::new();
    let mut types: Vec<(Vec<ValType>, usize)> = Vec::new();
    let mut func_types: Vec<u32> = Vec::new();
    let mut has_memory = false;
    for p in Parser::new(0).parse_all(bin) {
        let p = p.ok()?;
        match &p {
            Payload::ImportSection(r) if r.count() > 0 => return None,
            Payload::TypeSection(r) => {
                for t in r.clone().into_iter_err_on_gc_types() {
                    let t = t.ok()?;
                    types.push((t.params().to_vec(), t.results().len()));
                }
            }
            Payload::FunctionSection(r) => {
                for t in r.clone() {
                    func_types.push(t.ok()?);
                }
            }
            Payload::MemorySection(r) => has_memory = r.count() > 0,
            _ => {}
        }
        if let Some((id, range)) = p.as_section()
            && id != 0
        {
            let r = range.start as usize..range.end as usize;
            sections.push((id, bin[r].to_vec()));
        }
    }
    let n = func_types.len() as u32;
    let mut prng = Pcg32::seed_from_u64(seed);
    let mut calls = |filter: &dyn Fn(u32) -> bool, edge: bool| -> Option<Vec<u8>> {
        let mut code = Vec::new();
        for f in (0..n).filter(|&f| filter(f)) {
            let (params, results) = types.get(func_types[f as usize] as usize)?;
            for (k, p) in params.iter().enumerate() {
                match p {
                    ValType::I32 if edge && k == 0 => code.extend_from_slice(&[0x20, 0x00]),
                    ValType::I32 => {
                        code.push(0x41);
                        sleb(i64::from(prng.next_u32() as i32 % 300), &mut code);
                    }
                    ValType::I64 => {
                        code.push(0x42);
                        sleb(prng.next_u64() as i64 % 1_000, &mut code);
                    }
                    ValType::F32 => {
                        code.push(0x43);
                        code.extend_from_slice(&(prng.next_u32() as f32).to_le_bytes());
                    }
                    ValType::F64 => {
                        code.push(0x44);
                        code.extend_from_slice(&(f64::from(prng.next_u32())).to_le_bytes());
                    }
                    _ => return None,
                }
            }
            code.push(0x10);
            uleb(u64::from(f), &mut code);
            code.extend(std::iter::repeat_n(0x1a, *results));
        }
        let mut body = vec![0x00];
        body.extend_from_slice(&code);
        body.push(0x0b);
        let mut out = Vec::new();
        uleb(body.len() as u64, &mut out);
        out.extend_from_slice(&body);
        Some(out)
    };
    let init = calls(&|f| f % 2 == 0, false)?;
    let tick = calls(&|_| true, false)?;
    let edge = calls(&|_| true, true)?;
    let t0 = types.len() as u64;
    // Types: () -> () and (i32, i32) -> ().
    let new_types = [0x60, 0x00, 0x00, 0x60, 0x02, 0x7f, 0x7f, 0x00];
    let mut new_funcs = Vec::new();
    uleb(t0, &mut new_funcs);
    uleb(t0, &mut new_funcs);
    uleb(t0 + 1, &mut new_funcs);
    let mut new_code = init;
    new_code.extend_from_slice(&tick);
    new_code.extend_from_slice(&edge);
    let mut exports = vec![4u8];
    for (name, kind, idx) in [
        ("on_init", 0u8, u64::from(n)),
        ("on_tick", 0, u64::from(n) + 1),
        ("on_switch_edge", 0, u64::from(n) + 2),
        ("memory", 2, 0),
    ] {
        uleb(name.len() as u64, &mut exports);
        exports.extend_from_slice(name.as_bytes());
        exports.push(kind);
        uleb(idx, &mut exports);
    }
    for id in [1u8, 3, 10] {
        if !sections.iter().any(|(i, _)| *i == id) {
            sections.push((id, vec![0]));
        }
    }
    sections.retain(|(id, _)| *id != 7);
    sections.push((7, exports));
    if !has_memory {
        sections.retain(|(id, _)| *id != 5);
        sections.push((5, vec![0x01, 0x00, 0x01]));
    }
    for (id, content) in sections.iter_mut() {
        match *id {
            1 => *content = extend_vec_section(content, 2, &new_types),
            3 => *content = extend_vec_section(content, 3, &new_funcs),
            10 => *content = extend_vec_section(content, 3, &new_code),
            _ => {}
        }
    }
    let rank = |id: u8| -> u8 {
        match id {
            1 => 1,
            2 => 2,
            3 => 3,
            4 => 4,
            5 => 5,
            13 => 6,
            6 => 7,
            7 => 8,
            8 => 9,
            9 => 10,
            12 => 11,
            10 => 12,
            11 => 13,
            _ => 14,
        }
    };
    sections.sort_by_key(|(id, _)| rank(*id));
    let mut m = wasm_encoder::Module::new();
    for (id, data) in &sections {
        m.section(&wasm_encoder::RawSection { id: *id, data });
    }
    let out = m.finish();
    wasmparser::validate(&out).ok()?;
    Some(out)
}

/// One engine's view of a script: load class, then per call (outcome
/// class, queue digest, memory size, scores).
type Trace = (String, Vec<(String, u64, usize, Vec<(u8, i64)>)>);

fn trace(engine: Engine, bin: &[u8], script: &[Step], fuel: u64) -> Trace {
    let r = run(
        engine,
        bin,
        &corpus_names(),
        script,
        script.len(),
        fuel,
        SEED,
    );
    (
        load_class(&r.load),
        r.recs
            .iter()
            .map(|x| (x.outcome.clone(), x.q, x.mem, x.scores.clone()))
            .collect(),
    )
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: Some(Box::new(
            proptest::test_runner::FileFailurePersistence::WithSource("proptest-regressions"),
        )),
        ..ProptestConfig::default()
    })]

    /// REQ-WEB-006, D10 (property): small valid wasm-smith modules, wrapped
    /// into the rules ABI, run identically on `WasmiBackend` and native for
    /// three callbacks (`on_init`, `on_tick`, `on_switch_edge`): load class,
    /// outcome class, queue digest, memory size and scores, with the engine
    /// budget and with a per-callback fuel limit of 5 000.
    #[test]
    fn wasm_smith_modules_identical_on_both_backends_req_web_006(
        bytes in prop::collection::vec(any::<u8>(), 64..4_096),
        seed in any::<u64>(),
        id in 0u16..300,
    ) {
        let mut u = arbitrary::Unstructured::new(&bytes);
        let Ok(m) = wasm_smith::Module::new(smith_config(), &mut u) else {
            return Ok(());
        };
        let Some(bin) = rules_wrap(&m.to_bytes(), seed) else {
            return Ok(());
        };
        let script = [
            step(1, Call::Init),
            step(2, Call::Tick),
            step(3, Call::Switch(id, true)),
        ];
        for fuel in [ENGINE_FUEL, 5_000] {
            let n = trace(Engine::Native, &bin, &script, fuel);
            let w = trace(Engine::Wasmi, &bin, &script, fuel);
            prop_assert_eq!(&w, &n, "fuel {}", fuel);
        }
    }
}

/// The wrapper itself produces loadable rules modules (so the property
/// above compares runs, not only load refusals): over 200 fixed seeds at
/// least half of the wasm-smith modules load on both engines, and every
/// one of them gives the same trace on both.
#[test]
fn wasm_smith_wrapper_yields_loadable_modules_req_web_006() {
    let (mut wrapped, mut loaded) = (0u32, 0u32);
    let mut classes = BTreeMap::new();
    for seed in 0..200u64 {
        let mut r = Pcg32::seed_from_u64(seed ^ 0x5a17);
        let bytes: Vec<u8> = (0..512 + (seed as usize * 37) % 3_000)
            .map(|_| r.next_u32() as u8)
            .collect();
        let mut u = arbitrary::Unstructured::new(&bytes);
        let Ok(m) = wasm_smith::Module::new(smith_config(), &mut u) else {
            continue;
        };
        let Some(bin) = rules_wrap(&m.to_bytes(), seed) else {
            continue;
        };
        wrapped += 1;
        let script = [
            step(1, Call::Init),
            step(2, Call::Tick),
            step(3, Call::Switch((seed % 300) as u16, true)),
        ];
        for fuel in [ENGINE_FUEL, 5_000] {
            let n = trace(Engine::Native, &bin, &script, fuel);
            let w = trace(Engine::Wasmi, &bin, &script, fuel);
            assert_eq!(w, n, "seed {seed} fuel {fuel}");
            if fuel == ENGINE_FUEL && w.0 == "ok" {
                loaded += 1;
            }
            for c in &w.1 {
                *classes.entry(format!("{fuel}:{}", c.0)).or_insert(0u32) += 1;
            }
        }
    }
    eprintln!("wasm-smith wrapper: {wrapped} wrapped, {loaded} loaded, classes {classes:?}");
    assert!(wrapped >= 150, "{wrapped} wrapped");
    assert!(loaded * 2 >= wrapped, "{loaded} of {wrapped} loaded");
}
