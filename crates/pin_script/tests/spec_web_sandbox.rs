//! #173 KP-079 spec tests (Independent Tester): the native
//! `WasmScriptBackend` runs the load-time instrumented module (REQ-WEB-006,
//! SPEC §0 D10 and D25 amended, SPEC §3.4 Lua and Wasm sandbox, D45).
//!
//! Black-box: only the public `pin_script::wasm` API, `NameTables` and the
//! `pin_core` scripting contract are used, so this file compiles on the
//! pre-change tree too. The golden files in
//! `tests/spec_fixtures/web_sandbox/` were written there, on base commit
//! 0c254b6 ("today's native results"), with `KP173_BLESS=1`; by default every
//! test compares.
//!
//! * The 82-line adversarial corpus (79 modules + 3 bisected fuel
//!   boundaries, recreated from the browser spike's S4 corpus) equals the
//!   golden except two documented differences: the stack kill point lines, which
//!   follow the depth counter (S4 §5), and `feat_reference_types`, a load
//!   refusal naming `externref` (DECISIONS #171/#173); E = 79, C = 1, D = 1
//!   stack + 1 refusal.
//! * The counter's recursion limits 2 338 / 711 / 229 / 78 / 15 are what the
//!   backend enforces.
//! * Production fuel per callback, queues, RNG and memory are unchanged.
//! * The per-tick budget (D45) and the per-callback budget are unchanged.
//! * Properties of the instrumented-module rule (SPEC §3.4, D25), a
//!   differential proptest against raw wasmtime on the original module, and
//!   bounded random-bytes runs (R11).

mod spec_web_sandbox_support;

#[path = "spec_instr172_support/mod.rs"]
mod spec_instr172_support;

use pin_core::{
    HostCommandQueue, HostCtx, HostView, Pcg32, Rng, ScriptError, SeedableRng, SwitchEdge,
    SwitchId, TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::wasm::instrument::{Config as InstrConfig, DEPTH_LIMIT_BYTES, instrument};
use pin_script::wasm::{WasmConfig, WasmScriptBackend};
use proptest::prelude::*;
use spec_web_sandbox_support::corpus::{self, Call, Case};
use spec_web_sandbox_support::{
    BOUNDARY_CASES, ENGINE_FUEL, Fuel, FuelMode, MAX_BISECT, Run, SEED, Step, Subject, TICK_BUDGET,
    blessing, boundary_line, case_line, cfg, classes, corpus_names, draws_until, one_per_tick,
    parse_fuels, queue_digest, read_golden, records, recursion_module, rng_after_draws, run,
    table_file, table_names, threshold, verify_fuel, watchdog, write_golden,
};
use std::collections::BTreeMap;
use std::fmt::Write as _;

/// Hang guard for the long tests (bisections replay many runs).
const LONG: u64 = 3_600;

/// The documented externref refusal line (DECISIONS "#171 KP-077" and
/// "#173 KP-079 — externref refusal is a documented corpus difference").
const EXTERNREF_LINE: &str = "feat_reference_types";

/// The refusal line must be a load refusal naming `externref`; only the
/// `load=load:` prefix and the word are matched (KP-143 changes the text).
fn is_externref_refusal(line: &str) -> bool {
    line.contains("load=load:") && line.contains("externref")
}

/// The stack kill point lines (S4 §5): exactly the recursion lines whose
/// outcome depends on the stack limit.
const STACK_LINES: [&str; 4] = [
    "deep_recursion",
    "deep_recursion_random_each_level",
    "deep_recursion_bigframe",
    "recursion_depth_n",
];

/// The depth counter's binding numbers (DECISIONS #172 KP-078): live i32
/// locals per frame → largest recursion depth n that completes.
const DEPTH_LIMITS: [(u32, u16); 5] = [(0, 2_338), (16, 711), (64, 229), (200, 78), (1_000, 15)];

fn apex() -> Vec<u8> {
    table_file("apex_circuit", "rules.wasm")
}

fn the_corpus() -> Vec<Case> {
    corpus::corpus(&apex())
}

fn find<'a>(cases: &'a [Case], name: &str) -> &'a Case {
    cases
        .iter()
        .find(|c| c.name == name)
        .unwrap_or_else(|| panic!("no corpus case {name}"))
}

/// The golden file's lines by key (the first token, or `boundary <name>`).
fn golden_map(text: &str) -> BTreeMap<String, String> {
    text.lines()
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

fn is_stack_runtime(e: Option<&ScriptError>) -> bool {
    matches!(e, Some(ScriptError::Runtime(m)) if m.to_ascii_lowercase().contains("stack"))
}

/// The weight of each defined function (`16 × (params + locals + max
/// operand stack) + 64`), from the public instrumentation API.
fn frame_weights(bin: &[u8]) -> Vec<u32> {
    instrument(bin, &InstrConfig::engine(ENGINE_FUEL))
        .unwrap_or_else(|e| panic!("instrument: {e}"))
        .frame_weights
}

// ---------------------------------------------------------------------------
// Item 1: the corpus.

/// REQ-WEB-006: the corpus has the spike's 79 modules (unique names) plus 3
/// bisected fuel boundaries = 82 lines, and every one of the brief's groups
/// is present.
#[test]
fn corpus_has_82_lines_req_web_006() {
    let cases = the_corpus();
    assert_eq!(cases.len(), 79, "REQ-WEB-006: 79 corpus modules");
    let mut names: Vec<&str> = cases.iter().map(|c| c.name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), 79, "corpus names are unique");
    for b in BOUNDARY_CASES {
        find(&cases, b);
    }
    assert_eq!(cases.len() + BOUNDARY_CASES.len(), 82);
    for s in STACK_LINES {
        find(&cases, s);
    }
    let nan = cases.iter().filter(|c| c.name.starts_with("nan_")).count();
    assert_eq!(nan, 9, "9 NaN-payload cases");
    let feats = cases.iter().filter(|c| c.name.starts_with("feat_")).count();
    assert_eq!(feats, 13, "4 accepted + 9 refused proposals");
}

// ---------------------------------------------------------------------------
// Items 2-4: the corpus against the base-commit golden.

/// The explicit expectation for a stack kill point line on the final tree
/// (SPEC §3.4: the depth counter decides every kill point). `golden` is
/// the base line. Panics with the reason when the line does not meet it.
fn check_stack_line(c: &Case, run: &Run, line: &str, golden: &str) {
    let recs = &run.recs;
    assert!(run.load.is_ok(), "{}: loads", c.name);
    let gsegs: Vec<&str> = golden.split(" | ").collect();
    let segs: Vec<&str> = line.split(" | ").collect();
    match c.name {
        "deep_recursion" | "deep_recursion_bigframe" | "deep_recursion_random_each_level" => {
            // Init completes as before; the first on_tick is killed by the
            // counter; the rest is skipped.
            assert_eq!(
                segs[..3],
                gsegs[..3],
                "{}: load and on_init unchanged",
                c.name
            );
            assert_eq!(recs[0].outcome, "ok");
            assert!(
                is_stack_runtime(recs[1].err.as_ref()),
                "SPEC §3.4: {} faults with a Runtime stack error, got {:?}",
                c.name,
                recs[1].err
            );
            assert_eq!(
                recs[1].queue,
                HostCommandQueue::default(),
                "{}: the killed callback's commands are rolled back",
                c.name
            );
            for r in &recs[2..] {
                assert_eq!(r.outcome, "skipped", "{}: quiet after the fault", c.name);
            }
            // Frames that fit under the limit: on_tick's own frame plus k
            // frames of $r (DECISIONS #172 KP-078 convention).
            let w = frame_weights(&c.bytes);
            let (w_r, w_tick) = (w[0], w[2]);
            let k = ((DEPTH_LIMIT_BYTES - w_tick) / w_r) as usize;
            let draws = if c.name == "deep_recursion_random_each_level" {
                assert_eq!((w_r, w_tick), (96, 64), "S4-3 frame weights");
                assert_eq!(k, 2_730);
                k
            } else {
                0
            };
            assert_eq!(
                recs[1].rng,
                rng_after_draws(SEED, draws, 0, 9),
                "SPEC §3.4: {} drew exactly {draws} random values before the kill at depth {k}",
                c.name
            );
        }
        "recursion_depth_n" => {
            // n = 100 and 1 000 complete; 5 000 crosses the counter's
            // limit (2 338) and faults; 20 000 and 60 000 are skipped.
            assert_eq!(
                segs[..5],
                gsegs[..5],
                "load, on_init, n = 100, 1 000 unchanged"
            );
            assert!(
                is_stack_runtime(recs[3].err.as_ref()),
                "SPEC §3.4: recursion n = 5 000 faults with a Runtime stack error, got {:?}",
                recs[3].err
            );
            assert_eq!(recs[3].queue, HostCommandQueue::default());
            assert_eq!(recs[3].rng, recs[2].rng, "no RNG effect");
            assert_eq!(recs[4].outcome, "skipped");
            assert_eq!(recs[5].outcome, "skipped");
        }
        other => panic!("{other} is not a stack line"),
    }
}

/// REQ-WEB-006, SPEC §3.4, D10, D25: every corpus line (load class,
/// per-call outcome, fuel per completed or budget-exhausted call verified
/// with F and F - 1, queue, RNG, memory size, scores) equals the base
/// commit's golden except the stack kill point lines, which meet the
/// counter's explicit expectation (S4 §5), and the `feat_reference_types`
/// line, a load refusal naming `externref` (DECISIONS #171 / #173: no
/// un-instrumented path). E = 79, C = 1, D = 1 stack + 1 refusal.
#[test]
fn adversarial_corpus_matches_base_golden_except_stack_lines_req_web_006() {
    watchdog("corpus", LONG, corpus_vs_golden);
}

fn corpus_vs_golden() {
    let cases = the_corpus();
    if blessing() {
        let mut out = String::from(
            "# #173 KP-079 adversarial corpus, blessed on base commit 0c254b6 (KP173_BLESS=1).\n",
        );
        for c in &cases {
            let (l, _) = case_line(c, &FuelMode::Bisect);
            out.push_str(&l);
            out.push('\n');
        }
        for b in BOUNDARY_CASES {
            out.push_str(&boundary_line(find(&cases, b), None));
            out.push('\n');
        }
        write_golden("golden.txt", &out);
        return;
    }
    let golden = golden_map(&read_golden("golden.txt"));
    assert_eq!(golden.len(), 82, "the golden has 82 lines");
    let (mut e, mut cls, mut d) = (Vec::new(), Vec::new(), Vec::new());
    let mut report = String::new();
    let mut stack_failures = Vec::new();
    let mut externref_failures = Vec::new();
    for c in &cases {
        let g = &golden[c.name];
        let fuels = parse_fuels(g);
        let (l, run) = case_line(c, &FuelMode::Verify(&fuels));
        if c.name == EXTERNREF_LINE {
            if !is_externref_refusal(&l) {
                externref_failures.push(l.clone());
            }
            if &l != g {
                let _ = writeln!(report, "golden: {g}\nnow:    {l}");
                d.push(c.name.to_owned());
            } else {
                e.push(c.name.to_owned());
            }
            continue;
        }
        if STACK_LINES.contains(&c.name) {
            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                check_stack_line(c, &run, &l, g)
            }));
            if r.is_err() {
                stack_failures.push(c.name);
            }
        }
        if &l == g {
            e.push(c.name.to_owned());
        } else {
            let _ = writeln!(report, "golden: {g}\nnow:    {l}");
            if classes(&l) == classes(g) {
                cls.push(c.name.to_owned());
            } else {
                d.push(c.name.to_owned());
            }
        }
    }
    for b in BOUNDARY_CASES {
        let key = format!("boundary {b}");
        let g = &golden[&key];
        let l = boundary_line(find(&cases, b), Some(g));
        if &l == g {
            e.push(key);
        } else {
            let _ = writeln!(report, "golden: {g}\nnow:    {l}");
            d.push(key);
        }
    }
    eprintln!(
        "E = {} C = {} D = {}\nC: {cls:?}\nD: {d:?}\n{report}",
        e.len(),
        cls.len(),
        d.len()
    );
    assert!(
        stack_failures.is_empty(),
        "SPEC §3.4: stack lines not killed by the depth counter: {stack_failures:?}"
    );
    assert!(
        externref_failures.is_empty(),
        "DECISIONS #171/#173: {EXTERNREF_LINE} must be a load refusal naming externref, got \
         {externref_failures:?}"
    );
    assert!(
        d.iter().any(|n| n == EXTERNREF_LINE),
        "{EXTERNREF_LINE} must differ from the golden (it loaded on the base commit)"
    );
    let beyond: Vec<&String> = cls
        .iter()
        .chain(&d)
        .filter(|n| !STACK_LINES.contains(&n.as_str()) && n.as_str() != EXTERNREF_LINE)
        .collect();
    assert!(
        beyond.is_empty(),
        "REQ-WEB-006: lines differ from today's native results beyond the two documented differences (stack kill points, S4 §5; externref \
         refusal, DECISIONS #171/#173): \
         {beyond:?}\n{report}"
    );
    assert_eq!(e.len() + cls.len() + d.len(), 82);
    assert_eq!(
        (e.len(), cls.len(), d.len()),
        (79, 1, 2),
        "REQ-WEB-006 / S4 §5: E = 79, C = 1, D = 1 stack + 1 externref refusal\n{report}"
    );
    assert_eq!(cls, ["deep_recursion_random_each_level"]);
    let mut d_sorted = d.clone();
    d_sorted.sort();
    assert_eq!(d_sorted, [EXTERNREF_LINE, "recursion_depth_n"]);
}

/// SPEC §3.4, REQ-WEB-006 (DECISIONS #172 KP-078): through the public
/// backend, the spike's recursion module completes for exactly n ≤ 2 338 /
/// 711 / 229 / 78 / 15 with 0 / 16 / 64 / 200 / 1 000 live locals per frame,
/// and n + 1 faults with a Runtime stack error (fuel never decides: 10^6
/// per callback, at most the 200 000 tick allowance).
#[test]
fn recursion_limits_are_the_depth_counter_spec_3_4() {
    if blessing() {
        eprintln!("bless mode: the depth-counter limits are a final-tree expectation");
        return;
    }
    watchdog("depth limits", LONG, || {
        let names = NameTables::default();
        for (locals, want) in DEPTH_LIMITS {
            let bin = recursion_module(locals);
            let w = frame_weights(&bin);
            // $r: 1 param, `locals` locals, operand stack 2; edge: 2 params, 1.
            assert_eq!(w[0], 16 * (1 + locals + 2) + 64);
            assert_eq!(w[3], 16 * (2 + 1) + 64);
            let probe = |n: u16| -> Run {
                run(
                    &bin,
                    &names,
                    &one_per_tick(&[Call::Switch(n, true)]),
                    1,
                    MAX_BISECT,
                    1,
                )
            };
            let ok = |n: u16| -> bool {
                let r = probe(n);
                match &r.recs[0].err {
                    None => true,
                    Some(e) if is_stack_runtime(Some(e)) => false,
                    Some(e) => {
                        panic!("L = {locals}, n = {n}: neither completed nor a stack fault: {e:?}")
                    }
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
                "SPEC §3.4: largest completing recursion depth with {locals} live locals"
            );
            // The published formula: n + 1 frames of $r plus the edge frame.
            let fits = |n: u32| w[3] + w[0] * (n + 1) <= DEPTH_LIMIT_BYTES;
            assert!(fits(u32::from(want)) && !fits(u32::from(want) + 1));
        }
    });
}

// ---------------------------------------------------------------------------
// Item 5: production fuel per callback.

/// Seeded game-like traffic: `on_init` (tick 0), then each tick 0-3 switch
/// edges (half on the table's switch numbers) and an `on_tick`.
fn production_script(names: &NameTables, seed: u64, ticks: u64) -> Vec<Step> {
    let numbers: Vec<u16> = names.switches.iter().map(|(_, s)| s.0).collect();
    let mut t = Pcg32::seed_from_u64(seed);
    let mut closed = [false; 256];
    let mut out = vec![Step {
        tick: 0,
        call: Call::Init,
    }];
    for tick in 1..=ticks {
        for _ in 0..t.next_u32() % 4 {
            let x = t.next_u32();
            let id = if x & 1 == 0 && !numbers.is_empty() {
                numbers[(x >> 1) as usize % numbers.len()]
            } else {
                ((x >> 1) & 0xff) as u16
            };
            let slot = usize::from(id & 0xff);
            if (x >> 9) & 7 != 0 {
                closed[slot] = !closed[slot];
            }
            out.push(Step {
                tick,
                call: Call::Switch(id, closed[slot]),
            });
        }
        out.push(Step {
            tick,
            call: Call::Tick,
        });
    }
    out
}

fn production_text(table: &str) -> String {
    let bin = table_file(table, "rules.wasm");
    let names = table_names(table);
    let script = production_script(&names, 0x0173_0173, 200);
    let s = Subject {
        bytes: &bin,
        names: &names,
        script: &script,
        seed: SEED,
    };
    let engine = s.run_to(script.len(), WasmConfig::engine().fuel_per_callback);
    let mut out = format!(
        "{table} load={:?} callbacks={} faults={}\n",
        engine.load.as_ref().map_err(spec_web_sandbox_support::norm),
        engine.recs.len(),
        engine.recs.last().map_or(0, |r| r.faults)
    );
    for (i, r) in engine.recs.iter().enumerate() {
        let _ = writeln!(
            out,
            "{table} #{i} t={} {:?}={} q={:016x} rng={:016x} mem={} scores={:?}",
            script[i].tick, script[i].call, r.outcome, r.q, r.rng, r.mem, r.scores
        );
    }
    // Per-callback fuel through the public API (DECISIONS "#173 KP-079
    // (tester) — per-callback fuel through the public API"): (1) the
    // records of the run (the step function of the threshold: on_init and
    // every callback needing more than all before it, which includes the
    // maximum), (2) the same for the run without on_init. Each value is
    // checked with F and F - 1.
    let check = |s: &Subject<'_>, p: usize, f: Fuel| {
        if let Err(e) = verify_fuel(s, p, f) {
            panic!("{table}: fuel {f} at position {p} does not verify: {e}");
        }
    };
    for (p, f) in records(&s) {
        check(&s, p, f);
        let _ = writeln!(out, "{table} record p={p} F={f}");
    }
    let no_init = &script[1..];
    let s2 = Subject {
        bytes: &bin,
        names: &names,
        script: no_init,
        seed: SEED,
    };
    for (p, f) in records(&s2) {
        check(&s2, p, f);
        let _ = writeln!(out, "{table} no_init record p={p} F={f}");
    }
    out
}

/// REQ-WEB-006 (acceptance 2): for the production modules of apex_circuit
/// and sky_deck, a 200-tick seeded run with `WasmConfig::engine()` gives the
/// base commit's per-callback fuel as far as the public API exposes it
/// (every fuel record of the run with and without `on_init`, including the
/// maximum, verified with F and F - 1), and identical outcomes,
/// queues, RNG and memory sizes for every callback.
#[test]
fn production_fuel_per_callback_unchanged_req_web_006() {
    watchdog("production", LONG, || {
        for table in ["apex_circuit", "sky_deck"] {
            let file = format!("production_{table}.txt");
            if blessing() {
                write_golden(&file, &production_text(table));
                continue;
            }
            let golden = read_golden(&file);
            let now = production_text(table);
            if now != golden {
                let diff: Vec<String> = golden
                    .lines()
                    .zip(now.lines())
                    .filter(|(a, b)| a != b)
                    .take(10)
                    .map(|(a, b)| format!("golden: {a}\nnow:    {b}"))
                    .collect();
                panic!(
                    "REQ-WEB-006: production run of {table} differs from the base commit:\n{}",
                    diff.join("\n")
                );
            }
            assert!(
                golden
                    .lines()
                    .next()
                    .is_some_and(|l| l.contains("faults=0")),
                "{table}: the production run never faults"
            );
        }
    });
}

// ---------------------------------------------------------------------------
// Item 6: the per-tick budget (D45).

/// A module whose callbacks burn fuel by drawing `random(0, 1023)` (one
/// host RNG value each) in a counted loop: `on_switch_edge(n, _)` n times,
/// `on_init` `init_n` times, `on_tick` `tick_n` times.
fn burner(init_n: u32, tick_n: u32) -> Vec<u8> {
    corpus::wat(&format!(
        r#"(module {imports}
  (memory (export "memory") 1)
  (func $burn (param $n i32) (local $i i32)
    (block $done (loop $l
      (br_if $done (i32.ge_u (local.get $i) (local.get $n)))
      (drop (call $random (i64.const 0) (i64.const 1023)))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br $l))))
  (func (export "on_init") (call $burn (i32.const {init_n})))
  (func (export "on_tick") (call $burn (i32.const {tick_n})))
  (func (export "on_switch_edge") (param $id i32) (param $closed i32) (call $burn (local.get $id))))"#,
        imports = corpus::IMPORTS
    ))
}

fn step(tick: u64, call: Call) -> Step {
    Step { tick, call }
}

/// Fuel threshold of the last position of `script`.
fn fuel_of(bin: &[u8], script: &[Step], hint: u64) -> u64 {
    let names = corpus_names();
    let s = Subject {
        bytes: bin,
        names: &names,
        script,
        seed: SEED,
    };
    match threshold(&s, script.len(), hint) {
        Fuel::Exact(n) => n,
        f => panic!("no fuel threshold: {f:?}"),
    }
}

/// The RNG draws the call at `idx` made (one u64 per `random(0, 1023)`),
/// given the draws before it.
fn draws_in(r: &Run, idx: usize, before: usize) -> usize {
    draws_until(SEED, r.recs[idx].rng, 0, 1023, 300_000).expect("draw count") - before
}

fn tick_budget_text() -> String {
    let names = corpus_names();
    let probe = burner(0, 0);
    // F(n) of one on_switch_edge(n) is affine: a + d·n.
    let f_edge = |bin: &[u8], n: u16| {
        fuel_of(
            bin,
            &[step(0, Call::Init), step(1, Call::Switch(n, true))],
            1,
        )
    };
    let (f0, f1, f2) = (f_edge(&probe, 0), f_edge(&probe, 1), f_edge(&probe, 2));
    let d = f1 - f0;
    assert_eq!(f2 - f1, d, "per-iteration fuel is constant");
    let a = f0;
    let k = ((70_000 - a) / d) as u16;
    let fk = f_edge(&probe, k);
    assert_eq!(fk, a + d * u64::from(k));
    let f_n = |n: u16| a + d * u64::from(n);
    // What the third callback can still use is at most 200 000 - 2·F(K).
    let rest = TICK_BUDGET - 2 * fk;
    assert!(
        rest < fk && fk < ENGINE_FUEL,
        "two callbacks fit, a third does not"
    );
    // on_init burning ~90 000 (not counted), on_tick burning k iterations.
    let init_n = ((90_000 - a) / d) as u32;
    let bin = burner(init_n, u32::from(k));
    let f_tick = fuel_of(&bin, &[step(0, Call::Init), step(1, Call::Tick)], 1);
    let f_init = fuel_of(&bin, &[step(0, Call::Init)], 1);
    assert!(f_init < ENGINE_FUEL && f_init > rest);

    let mut out = format!(
        "tick_budget a={a} d={d} K={k} F(K)={fk} init_n={init_n} F(init)={f_init} F(tick)={f_tick}\n"
    );
    // Scenarios: (name, module, the callbacks before the third one, the
    // RNG draws they make).
    let kk = Call::Switch(k, true);
    let scenarios: Vec<(&str, &[u8], Vec<Step>, usize)> = vec![
        (
            "same_tick",
            &probe,
            vec![step(0, Call::Init), step(1, kk), step(1, kk)],
            2 * usize::from(k),
        ),
        (
            "init_in_tick_not_counted",
            &bin,
            vec![step(1, Call::Init), step(1, kk), step(1, kk)],
            init_n as usize + 2 * usize::from(k),
        ),
        (
            "next_tick_full_allowance",
            &probe,
            vec![
                step(0, Call::Init),
                step(1, kk),
                step(1, kk),
                step(2, kk),
                step(2, kk),
            ],
            4 * usize::from(k),
        ),
    ];
    let mut seen = None;
    for (name, module, prefix, before) in scenarios {
        let third = |n: u16| {
            let mut s = prefix.clone();
            s.push(step(
                prefix.last().map_or(1, |p| p.tick),
                Call::Switch(n, true),
            ));
            let r = run(module, &names, &s, s.len(), ENGINE_FUEL, SEED);
            assert!(r.load.is_ok());
            for (i, rec) in r.recs[..prefix.len()].iter().enumerate() {
                assert_eq!(rec.outcome, "ok", "D45 {name}: callback {i} completes");
            }
            r
        };
        let done = |n: u16| third(n).recs.last().is_some_and(|r| r.outcome == "ok");
        // The largest loop count the third callback completes.
        assert!(done(0) && !done(k));
        let (mut lo, mut hi) = (0u16, k);
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if done(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let nstar = lo;
        assert!(
            2 * fk + f_n(nstar) <= TICK_BUDGET,
            "D45 {name}: a tick's callbacks never use more than 200 000"
        );
        assert!(
            2 * fk + f_n(nstar + 1) + 2 * d > TICK_BUDGET,
            "D45 {name}: the third callback is stopped only when the allowance is gone"
        );
        let killed = third(nstar + 1);
        let last = killed.recs.len() - 1;
        assert_eq!(
            killed.recs[last].err,
            Some(ScriptError::BudgetExceeded),
            "D45 {name}: the third callback is killed with BudgetExceeded"
        );
        let c = draws_in(&killed, last, before);
        let _ = writeln!(out, "tick_budget {name} nstar={nstar} kill_draws={c}");
        // The same kill point as a per-callback budget of what was left
        // (any budget in [F(n*), F(n* + 1)) completes n* and not n* + 1).
        for b in [f_n(nstar), f_n(nstar + 1) - 1] {
            let alone = run(
                &probe,
                &names,
                &[step(0, Call::Init), step(1, Call::Switch(nstar + 1, true))],
                2,
                b,
                SEED,
            );
            assert_eq!(alone.recs[1].err, Some(ScriptError::BudgetExceeded));
            assert_eq!(
                draws_in(&alone, 1, 0),
                c,
                "D45 {name}: killed where a per-callback budget of {b} kills"
            );
        }
        // on_init not counted, and a new tick has the full allowance: the
        // same n* in every scenario.
        assert_eq!(*seen.get_or_insert(nstar), nstar, "D45 {name}: same n*");
    }
    // on_tick shares the allowance: two edges then on_tick (k iterations).
    let r = run(
        &bin,
        &names,
        &[
            step(0, Call::Init),
            step(1, kk),
            step(1, kk),
            step(1, Call::Tick),
        ],
        4,
        ENGINE_FUEL,
        SEED,
    );
    assert_eq!(r.recs[1].outcome, "ok");
    assert_eq!(r.recs[2].outcome, "ok");
    assert_eq!(
        r.recs[3].err,
        Some(ScriptError::BudgetExceeded),
        "D45: on_tick shares the tick's allowance with the edges"
    );
    let c = draws_in(&r, 3, init_n as usize + 2 * usize::from(k));
    let _ = writeln!(out, "tick_budget on_tick_third kill_draws={c}");
    out
}

/// D45, SPEC §3.4: with `WasmConfig::engine()`, callbacks burning ~70 000
/// fuel each run two in a tick and the third is killed with
/// `BudgetExceeded` exactly where the 200 000 allowance is gone (the same
/// RNG draws as a per-callback budget of what was left); `on_init` is not
/// counted; the next tick starts with a full allowance; `on_tick` shares
/// the allowance. The numbers equal the base commit's.
#[test]
fn per_tick_budget_preserved_d45() {
    watchdog("tick budget", LONG, || {
        let now = tick_budget_text();
        if blessing() {
            write_golden("tick_budget.txt", &now);
            return;
        }
        assert_eq!(now, read_golden("tick_budget.txt"), "D45 numbers changed");
    });
}

// ---------------------------------------------------------------------------
// Item 7: properties of the instrumented-module rule.

fn backend(src: &[u8], fuel: u64) -> WasmScriptBackend {
    WasmScriptBackend::new(src, &corpus_names(), cfg(fuel))
        .unwrap_or_else(|e| panic!("load failed: {e}"))
}

/// A tiny host for direct backend calls.
struct Host {
    view: HostView,
    rng: Pcg32,
    cmd: HostCommandQueue,
}

impl Host {
    fn new() -> Self {
        Self {
            view: HostView::default(),
            rng: Pcg32::seed_from_u64(SEED),
            cmd: HostCommandQueue::default(),
        }
    }
    fn ctx(&mut self) -> HostCtx<'_> {
        HostCtx {
            view: &self.view,
            rng: &mut self.rng,
            cmd: &mut self.cmd,
        }
    }
    fn init(&mut self, b: &mut WasmScriptBackend) -> HostCommandQueue {
        self.cmd.clear();
        b.on_init(&mut self.ctx());
        self.cmd.clone()
    }
    fn tick(&mut self, b: &mut WasmScriptBackend) -> HostCommandQueue {
        self.cmd.clear();
        self.view.tick += 1;
        b.on_tick(&mut self.ctx());
        self.cmd.clone()
    }
    fn edge(&mut self, b: &mut WasmScriptBackend, id: u16) -> HostCommandQueue {
        self.cmd.clear();
        self.view.tick += 1;
        b.on_switch_edge(SwitchId(id), SwitchEdge::Closed, &mut self.ctx());
        self.cmd.clone()
    }
}

/// A module with the spike's imports; `extra` items, three callbacks.
fn module(extra: &str, init: &str, tick: &str, switch: &str) -> Vec<u8> {
    corpus::wat(&corpus::m(extra, init, tick, switch))
}

/// The state-carrying module of property (a)/(e): exports mutable globals
/// named like the instrumentation's; `on_tick` adds 1, 10, 100 to them and
/// reports them; `save_state` packs them at 64; `restore_state` reads them.
fn khz_globals_module(start: [i64; 3]) -> Vec<u8> {
    corpus::wat(&format!(
        r#"(module {imports}
  (memory (export "memory") 1)
  (global $f (export "__khz_fuel") (mut i64) (i64.const {f}))
  (global $w (export "__khz_why") (mut i32) (i32.const {w}))
  (global $d (export "__khz_depth") (mut i32) (i32.const {dd}))
  (func (export "on_init"))
  (func (export "on_tick")
    (global.set $f (i64.add (global.get $f) (i64.const 1)))
    (global.set $w (i32.add (global.get $w) (i32.const 10)))
    (global.set $d (i32.add (global.get $d) (i32.const 100)))
    (call $set_score (i32.const 1) (global.get $f))
    (call $set_score (i32.const 2) (i64.extend_i32_s (global.get $w)))
    (call $set_score (i32.const 3) (i64.extend_i32_s (global.get $d))))
  (func (export "on_switch_edge") (param $id i32) (param $closed i32)
    ;; Overwrite the guest's own "fuel" and "why" and spin: the real
    ;; budget still stops it.
    (global.set $f (i64.const 0x7fffffffffffffff))
    (global.set $w (i32.const 0))
    (global.set $d (i32.const 0))
    (loop $l (br $l)))
  (func (export "save_state") (result i64)
    (i64.store (i32.const 64) (global.get $f))
    (i32.store (i32.const 72) (global.get $w))
    (i32.store (i32.const 76) (global.get $d))
    (i64.or (i64.shl (i64.const 64) (i64.const 32)) (i64.const 16)))
  (func (export "alloc_state") (param i32) (result i32) (i32.const 1024))
  (func (export "restore_state") (param $p i32) (param $n i32)
    (global.set $f (i64.load (local.get $p)))
    (global.set $w (i32.load offset=8 (local.get $p)))
    (global.set $d (i32.load offset=12 (local.get $p)))))"#,
        imports = corpus::IMPORTS,
        f = start[0],
        w = start[1],
        dd = start[2]
    ))
}

fn scores_of(q: &HostCommandQueue) -> Vec<(u8, i64)> {
    q.scores.to_vec()
}

/// SPEC §3.4 instrumented-module rule, D25 (properties a, e): a module that
/// exports mutable globals named `__khz_fuel`, `__khz_why`, `__khz_depth`
/// loads and runs; its own globals keep their values across callbacks and
/// across `apply_reload` with `save_state`/`restore_state`; overwriting
/// them does not touch the real budget.
#[test]
fn guest_khz_globals_are_the_guests_own_spec_3_4() {
    watchdog("khz globals", 600, || {
        let mut b = backend(&khz_globals_module([5, 6, 7]), ENGINE_FUEL);
        let mut h = Host::new();
        h.init(&mut b);
        assert_eq!(scores_of(&h.tick(&mut b)), [(0, 6), (1, 16), (2, 107)]);
        assert_eq!(scores_of(&h.tick(&mut b)), [(0, 7), (1, 26), (2, 207)]);
        // Hot reload to a module with other initial values: the state blob
        // carries the old values over (property e).
        b.apply_reload(&khz_globals_module([-1, -1, -1]))
            .expect("SPEC §3.4: hot reload with save_state/restore_state");
        assert!(!b.is_faulted());
        assert_eq!(scores_of(&h.tick(&mut b)), [(0, 8), (1, 36), (2, 307)]);
        // The guest's "__khz_fuel" = i64::MAX and "__khz_why" = 0 do not
        // stop the budget from killing an endless loop.
        h.edge(&mut b, 1);
        assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
        assert!(b.is_faulted());
    });
}

fn start_module(extra: &str) -> Vec<u8> {
    start_module_with("", extra)
}

/// [`start_module`] with `pre` before the loop (fuel there is seen by the
/// loop's checks).
fn start_module_pre(pre: &str) -> Vec<u8> {
    start_module_with(pre, "")
}

fn start_module_with(pre: &str, extra: &str) -> Vec<u8> {
    module(
        &format!(
            "(global $g (mut i32) (i32.const 0))
             (func $s (local $i i32) {pre}
               (loop $l (local.set $i (i32.add (local.get $i) (i32.const 1)))
                 (br_if $l (i32.lt_u (local.get $i) (i32.const 3000))))
               (global.set $g (local.get $i)) {extra})
             (start $s)"
        ),
        "",
        "(call $set_score (i32.const 1) (i64.extend_i32_s (global.get $g)))",
        "",
    )
}

fn load_threshold(bin: &[u8]) -> u64 {
    let names = corpus_names();
    let s = Subject {
        bytes: bin,
        names: &names,
        script: &[],
        seed: SEED,
    };
    match threshold(&s, 0, 1) {
        Fuel::Exact(n) => n,
        f => panic!("start never completes: {f:?}"),
    }
}

fn load_err(bin: &[u8], fuel: u64) -> Option<ScriptError> {
    WasmScriptBackend::new(bin, &corpus_names(), cfg(fuel)).err()
}

/// SPEC §3.4, D25 (property b): the start function runs on the
/// per-callback budget: with its threshold S it loads, with S - 1 the load
/// fails with `BudgetExceeded`, and one more fuel unit in the start
/// function moves the threshold by exactly one; a trap in the start
/// function is a `Load` error; the threshold equals the base commit's.
#[test]
fn start_function_budget_is_exact_spec_3_4() {
    watchdog("start", 600, || {
        let base = start_module("");
        let plus1 = start_module_pre("(drop (i32.const 0))");
        let s = load_threshold(&base);
        assert_eq!(load_err(&base, s), None);
        assert_eq!(load_err(&base, s - 1), Some(ScriptError::BudgetExceeded));
        assert_eq!(load_err(&plus1, s), Some(ScriptError::BudgetExceeded));
        assert_eq!(load_err(&plus1, s + 1), None);
        assert_eq!(load_threshold(&plus1), s + 1);
        let trap = module("(func $s unreachable) (start $s)", "", "", "");
        assert!(
            matches!(load_err(&trap, ENGINE_FUEL), Some(ScriptError::Load(_))),
            "a trapping start function is a Load error"
        );
        let spin = module("(func $s (loop $l (br $l))) (start $s)", "", "", "");
        assert_eq!(
            load_err(&spin, ENGINE_FUEL),
            Some(ScriptError::BudgetExceeded)
        );
        let text = format!("start_threshold S={s}\n");
        if blessing() {
            write_golden("start_fuel.txt", &text);
        } else {
            assert_eq!(text, read_golden("start_fuel.txt"), "start fuel changed");
        }
    });
}

/// SPEC §3.4 (`id_of` costs one fuel unit per name byte plus one), D25
/// (property c): the fuel of `id_of(0, 0, L)` grows by exactly the length
/// difference (bisected for L = 0, 10, 1 000, 60 000), the thresholds equal
/// the base commit's, and the 60 000-byte
/// name loop is killed at the second call as in the golden.
#[test]
fn id_of_charges_length_plus_one_spec_3_4() {
    watchdog("id_of", 1200, || {
        let with = module(
            "",
            "",
            "",
            "(drop (call $id_of (i32.const 0) (i32.const 0) (local.get $id)))",
        );
        let f = |bin: &[u8], l: u16| {
            fuel_of(
                bin,
                &[step(0, Call::Init), step(1, Call::Switch(l, true))],
                1,
            )
        };
        let mut text = String::new();
        let lens = [0u16, 10, 1_000, 60_000];
        let fs: Vec<u64> = lens.iter().map(|&l| f(&with, l)).collect();
        for (i, &l) in lens.iter().enumerate() {
            assert_eq!(
                fs[i] - fs[0],
                u64::from(l),
                "SPEC §3.4: id_of fuel grows by exactly the name length (L = {l})"
            );
            let _ = writeln!(text, "id_of L={l} F={}", fs[i]);
        }
        let cases = the_corpus();
        let c = find(&cases, "id_of_long_name_fuel");
        let r = run(
            &c.bytes,
            &corpus_names(),
            &one_per_tick(&c.calls),
            c.calls.len(),
            ENGINE_FUEL,
            SEED,
        );
        assert_eq!(r.recs[1].outcome, "ok", "one 60 000-byte lookup fits");
        assert_eq!(r.recs[2].outcome, "budget", "the second lookup runs out");
        if blessing() {
            write_golden("id_of_fuel.txt", &text);
        } else {
            assert_eq!(text, read_golden("id_of_fuel.txt"), "id_of fuel changed");
        }
    });
}

/// SPEC §3.4 faults ("tilt"), D25 (property d): after a trap the backend
/// is faulted, the commands of the trapping callback are dropped, the
/// coils it holds are released exactly once, later callbacks are quiet,
/// and a successful `apply_reload` clears the fault.
#[test]
fn fault_drains_releases_once_and_reload_clears_spec_3_4() {
    watchdog("fault", 600, || {
        let bad = module(
            "",
            "(call $hold (i32.const 4) (i32.const 1)) (call $hold (i32.const 7) (i32.const 1))",
            "(call $pulse (i32.const 1) (i32.const 20))
             (if (i64.gt_s (call $tick) (i64.const 2)) (then unreachable))",
            "(call $pulse (i32.const 2) (i32.const 20))",
        );
        let good = module("", "", "(call $set_score (i32.const 1) (i64.const 42))", "");
        let mut b = backend(&bad, ENGINE_FUEL);
        let mut h = Host::new();
        let q = h.init(&mut b);
        assert_eq!(q.coil_holds.len(), 2);
        let q = h.tick(&mut b); // tick 1
        assert_eq!(q.coil_pulses.len(), 1);
        h.tick(&mut b); // tick 2
        let q = h.tick(&mut b); // tick 3: traps
        assert!(b.is_faulted());
        assert_eq!(b.fault_count(), 1);
        assert!(
            matches!(b.last_error(), Some(ScriptError::Runtime(m)) if m.contains("unreachable")),
            "{:?}",
            b.last_error()
        );
        assert!(
            q.coil_pulses.is_empty(),
            "the trapping callback's commands are dropped"
        );
        let mut released: Vec<(u16, bool)> =
            q.coil_holds.iter().map(|(c, on)| (c.0, *on)).collect();
        released.sort_unstable();
        assert_eq!(
            released,
            [(4, false), (7, false)],
            "held coils released once"
        );
        for _ in 0..3 {
            assert_eq!(
                h.tick(&mut b),
                HostCommandQueue::default(),
                "quiet after the fault"
            );
            assert_eq!(h.edge(&mut b, 3), HostCommandQueue::default());
        }
        assert_eq!(b.fault_count(), 1);
        b.apply_reload(&good).expect("reload of a good module");
        assert!(!b.is_faulted(), "a reload clears the fault");
        assert_eq!(scores_of(&h.tick(&mut b)), [(0, 42)]);
    });
}

/// D25 memory and table caps (property f): `memory.grow` past 2 MiB
/// returns -1 (no trap) for constant and run-time deltas, a declared
/// initial memory above the cap is `MemoryLimit`, and `table.grow` past
/// 65 536 elements returns -1.
#[test]
fn memory_and_table_caps_hold_d25() {
    watchdog("caps", 600, || {
        let cases = the_corpus();
        let names = corpus_names();
        let go = |name: &str| -> Run {
            let c = find(&cases, name);
            let s = one_per_tick(&c.calls);
            run(&c.bytes, &names, &s, s.len(), ENGINE_FUEL, SEED)
        };
        let r = go("memory_grow_beyond_cap");
        assert_eq!(r.recs[1].scores, [(0, 1), (1, 11), (2, -1), (3, 32)]);
        assert_eq!(r.recs[1].mem, 2 << 20);
        assert_eq!(r.recs[2].scores, [(0, -1), (1, -1), (2, -1), (3, 32)]);
        let r = go("memory_grow_runtime_delta");
        let grows: Vec<Vec<(u8, i64)>> = r.recs[1..].iter().map(|x| x.scores.clone()).collect();
        assert_eq!(
            grows,
            [
                vec![(0, 1), (1, 6)],
                vec![(0, -1), (1, 6)],
                vec![(0, 6), (1, 32)],
                vec![(0, -1), (1, 32)]
            ]
        );
        assert_eq!(
            go("huge_initial_memory").load,
            Err(ScriptError::MemoryLimit)
        );
        let r = go("table_grow");
        assert_eq!(r.recs[1].scores, [(0, 1), (1, -1), (2, 11)]);
        for x in &r.recs {
            assert_eq!(x.outcome, "ok");
        }
    });
}

/// D25, SPEC §3.4 (property f, other caps): the memory cap is
/// `WasmConfig::memory_limit_bytes`, not a fixed size: for 2, 4 and 16 MiB
/// a declared initial memory of exactly the cap loads and one page more is
/// `MemoryLimit`, and `memory.grow` one page at a time stops (returns -1)
/// exactly at the cap.
#[test]
fn memory_cap_follows_the_config_d25() {
    watchdog("config caps", 600, || {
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
            let at = WasmScriptBackend::new(&with_initial(cap_pages), &corpus_names(), c);
            assert!(
                at.is_ok(),
                "cap {cap_pages} pages: initial = cap loads: {:?}",
                at.err()
            );
            assert_eq!(
                WasmScriptBackend::new(&with_initial(cap_pages + 1), &corpus_names(), c).err(),
                Some(ScriptError::MemoryLimit),
                "cap {cap_pages} pages: initial above the cap"
            );
            // on_tick: grow by one page until it fails; report the size.
            let grow = module(
                "",
                "",
                "(block $b (loop $l
                   (br_if $b (i32.eq (memory.grow (i32.const 1)) (i32.const -1)))
                   (br $l)))
                 (call $set_score (i32.const 1) (i64.extend_i32_u (memory.size)))",
                "",
            );
            let mut b = WasmScriptBackend::new(&grow, &corpus_names(), c).expect("load");
            let q = Host::new().tick(&mut b);
            assert!(!b.is_faulted(), "{:?}", b.last_error());
            assert_eq!(
                q.scores.first().map(|s| s.1),
                Some(i64::from(cap_pages)),
                "D25: memory.grow stops at the configured cap"
            );
            assert_eq!(b.memory_size(), cap_pages as usize * 65_536);
        }
    });
}

/// SPEC §3.4 / D9 NaN canonicalisation (property g): the NaN result of
/// every canonicalised float operator (add, sub, mul, div, min, max, sqrt,
/// ceil, floor, trunc, nearest, demote, promote, both widths) is the
/// canonical bit pattern 0x7fc00000 / 0x7ff8000000000000, whatever the
/// input payload and sign; neg keeps the payload.
#[test]
fn nan_results_are_canonical_spec_3_4() {
    watchdog("nan", 900, || {
        let n32 = |bits: u32| format!("(f32.reinterpret_i32 (i32.const {}))", bits as i32);
        let n64 = |bits: u64| format!("(f64.reinterpret_i64 (i64.const {}))", bits as i64);
        let mut exprs: Vec<(String, bool)> = Vec::new();
        for (x, y) in [
            (n32(0x7fa0_0001), "(f32.const 1)".to_owned()),
            ("(f32.const 1)".to_owned(), n32(0xffa0_0001)),
        ] {
            for op in ["add", "sub", "mul", "div", "min", "max"] {
                exprs.push((format!("(f32.{op} {x} {y})"), false));
            }
        }
        for (x, y) in [
            (n64(0x7ff4_0000_0000_0001), "(f64.const 1)".to_owned()),
            ("(f64.const 1)".to_owned(), n64(0xfff4_0000_0000_0001)),
        ] {
            for op in ["add", "sub", "mul", "div", "min", "max"] {
                exprs.push((format!("(f64.{op} {x} {y})"), true));
            }
        }
        for op in ["sqrt", "ceil", "floor", "trunc", "nearest"] {
            exprs.push((format!("(f32.{op} {})", n32(0xffa0_0001)), false));
            exprs.push((format!("(f64.{op} {})", n64(0xfff4_0000_0000_0001)), true));
        }
        exprs.push((
            format!("(f32.demote_f64 {})", n64(0x7ff4_0000_0000_0001)),
            false,
        ));
        exprs.push((format!("(f64.promote_f32 {})", n32(0xffa0_0001)), true));
        exprs.push(("(f32.sqrt (f32.const -1))".to_owned(), false));
        exprs.push(("(f64.div (f64.const 0) (f64.const 0))".to_owned(), true));
        for (e, wide) in &exprs {
            let bits = if *wide {
                format!("(i64.reinterpret_f64 {e})")
            } else {
                format!("(i64.extend_i32_u (i32.reinterpret_f32 {e}))")
            };
            let bin = module(
                "",
                "",
                &format!(
                    "(call $set_score (i32.const 1) {bits})
                     (f32.store (i32.const 8) (f32.const 0))
                     (call $set_score (i32.const 2) (i64.const 0))"
                ),
                "",
            );
            let mut b = backend(&bin, ENGINE_FUEL);
            let mut h = Host::new();
            let q = h.tick(&mut b);
            let want = if *wide {
                0x7ff8_0000_0000_0000u64 as i64
            } else {
                0x7fc0_0000
            };
            assert_eq!(
                q.scores.first().map(|s| s.1),
                Some(want),
                "SPEC §3.4: {e} gives the canonical NaN"
            );
        }
        // neg is not canonicalised: the payload survives.
        let bin = module(
            "",
            "",
            &format!(
                "(call $set_score (i32.const 1) (i64.extend_i32_u (i32.reinterpret_f32 (f32.neg {}))))",
                n32(0x7fa0_0001)
            ),
            "",
        );
        let mut b = backend(&bin, ENGINE_FUEL);
        let q = Host::new().tick(&mut b);
        assert_eq!(q.scores.first().map(|s| s.1), Some(0xffa0_0001));
    });
}

// Property h: differential proptest against raw wasmtime on the original
// module (spec_instr172_support's native runner).

#[derive(Clone, Debug)]
enum Op {
    Arith(u8, i32),
    DivBy(i32),
    Store(u32),
    Load(u32),
    Random,
    Grow(u8),
    Fill(u32),
    Loop(u8, Vec<Op>),
}

fn op_strategy() -> impl Strategy<Value = Op> {
    let leaf = prop_oneof![
        4 => (0u8..9, any::<i32>()).prop_map(|(k, c)| Op::Arith(k, c)),
        1 => any::<i32>().prop_map(Op::DivBy),
        2 => (0u32..70_000).prop_map(Op::Store),
        2 => (0u32..70_000).prop_map(Op::Load),
        3 => Just(Op::Random),
        1 => (0u8..40).prop_map(Op::Grow),
        1 => (0u32..140_000).prop_map(Op::Fill),
    ];
    leaf.prop_recursive(2, 24, 6, |inner| {
        (0u8..6, prop::collection::vec(inner, 1..6)).prop_map(|(s, b)| Op::Loop(s, b))
    })
}

fn emit(ops: &[Op], depth: &mut u32, out: &mut String) {
    for op in ops {
        match op {
            Op::Arith(k, c) => {
                let f = [
                    "add", "sub", "mul", "xor", "and", "or", "shl", "shr_u", "rotl",
                ][usize::from(*k)];
                let _ = write!(
                    out,
                    "(local.set $a (i32.{f} (local.get $a) (i32.const {c})))"
                );
            }
            Op::DivBy(c) => {
                let _ = write!(
                    out,
                    "(local.set $a (i32.div_u (i32.const {c}) (local.get $a)))"
                );
            }
            Op::Store(o) => {
                let _ = write!(out, "(i32.store (i32.const {o}) (local.get $a))");
            }
            Op::Load(o) => {
                let _ = write!(
                    out,
                    "(local.set $a (i32.add (local.get $a) (i32.load (i32.const {o}))))"
                );
            }
            Op::Random => out.push_str(
                "(local.set $a (i32.add (local.get $a) \
                 (i32.wrap_i64 (call $random (i64.const 0) (i64.const 1023)))))",
            ),
            Op::Grow(n) => {
                let _ = write!(
                    out,
                    "(local.set $a (i32.add (local.get $a) (memory.grow (i32.const {n}))))"
                );
            }
            Op::Fill(n) => {
                let _ = write!(
                    out,
                    "(memory.fill (i32.const 0) (local.get $a) (i32.const {n}))"
                );
            }
            Op::Loop(shift, body) => {
                let i = *depth;
                *depth += 1;
                let _ = write!(
                    out,
                    "(local.set $i{i} (i32.const 0))
                     (block $b{i} (loop $l{i}
                       (br_if $b{i} (i32.ge_u (local.get $i{i})
                         (i32.shr_u (local.get $id) (i32.const {shift}))))"
                );
                emit(body, depth, out);
                let _ = write!(
                    out,
                    "(local.set $i{i} (i32.add (local.get $i{i}) (i32.const 1))) (br $l{i})))"
                );
            }
        }
    }
}

fn generated(ops: &[Op]) -> Vec<u8> {
    let mut body = String::new();
    let mut depth = 0;
    emit(ops, &mut depth, &mut body);
    let locals: String = (0..depth).map(|i| format!("(local $i{i} i32)")).collect();
    module(
        "",
        "",
        "",
        &format!(
            "(local $a i32) {locals} {body}
             (call $set_score (i32.const 1) (i64.extend_i32_u (local.get $a)))"
        ),
    )
}

/// The native reference: outcome class, RNG next value and score of each
/// `on_switch_edge(n)` after `on_init`, and the smallest per-call budget
/// that completes it (by bisection on fresh runners).
fn native_reference(bin: &[u8], ns: &[u16]) -> Vec<(String, u64, Vec<i64>, Option<u64>)> {
    use spec_instr172_support::{Outcome, Runner};
    use wasmtime::Val;
    let replay = |upto: usize, budget: u64| -> (Runner, Outcome) {
        let mut r = Runner::native(bin, SEED).expect("compile");
        let mut o = r.call("on_init", &[], ENGINE_FUEL);
        for (i, &n) in ns[..=upto].iter().enumerate() {
            let b = if i == upto { budget } else { ENGINE_FUEL };
            // The log holds only the last call's host calls.
            r.take_log();
            o = r.call("on_switch_edge", &[Val::I32(i32::from(n)), Val::I32(1)], b);
            if !matches!(o, Outcome::Ok(_)) {
                break;
            }
        }
        (r, o)
    };
    let mut out = Vec::new();
    for i in 0..ns.len() {
        let (mut r, o) = replay(i, ENGINE_FUEL);
        let class = match &o {
            Outcome::Ok(_) => "ok".to_owned(),
            Outcome::Exhausted => "budget".to_owned(),
            Outcome::Trap(_) => "trap".to_owned(),
            Outcome::Stack(_) => "stack".to_owned(),
        };
        let log = r.take_log();
        let scores = spec_instr172_support::scores(&log);
        let fuel = matches!(o, Outcome::Ok(_)).then(|| {
            let ok = |b: u64| matches!(replay(i, b).1, Outcome::Ok(_));
            let (mut lo, mut hi) = (0u64, ENGINE_FUEL);
            while hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                if ok(mid) {
                    hi = mid;
                } else {
                    lo = mid;
                }
            }
            hi
        });
        out.push((class, r.rng_digest(), scores, fuel));
        if !matches!(o, Outcome::Ok(_)) {
            break;
        }
    }
    out
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    /// SPEC §3.4 instrumented-module rule, D10, REQ-WEB-006 (property h):
    /// for random straight-line and loop modules (integer ops, loops
    /// counted by the switch id, memory ops, host random draws) the
    /// backend's outcome class, kill point (host RNG draws), scores and
    /// per-call fuel equal raw wasmtime fuel on the original module.
    #[test]
    fn backend_matches_raw_wasmtime_req_web_006(
        ops in prop::collection::vec(op_strategy(), 1..10),
        ns in prop::collection::vec(0u16..4_000, 1..3),
    ) {
        let bin = generated(&ops);
        let reference = native_reference(&bin, &ns);
        let names = corpus_names();
        let mut script = vec![step(1, Call::Init)];
        for (i, &n) in ns.iter().enumerate() {
            script.push(step(i as u64 + 2, Call::Switch(n, true)));
        }
        let s = Subject { bytes: &bin, names: &names, script: &script, seed: SEED };
        let engine = s.run_to(script.len(), ENGINE_FUEL);
        prop_assert!(engine.load.is_ok(), "{:?}", engine.load);
        let init_fuel = match threshold(&s, 1, 1) {
            Fuel::Exact(n) => n,
            f => panic!("on_init: {f:?}"),
        };
        let mut cumulative = init_fuel;
        for (i, (class, rng, scores, fuel)) in reference.iter().enumerate() {
            let rec = &engine.recs[i + 1];
            let got = if rec.outcome.starts_with("runtime:") { "trap" } else { rec.outcome.as_str() };
            prop_assert_eq!(got, class.as_str(), "call {} outcome", i);
            prop_assert_eq!(rec.rng, *rng, "call {} kill point (RNG draws)", i);
            if class == "ok" {
                let ours: Vec<i64> = rec.scores.iter().map(|x| x.1).collect();
                prop_assert_eq!(&ours, scores);
                cumulative = cumulative.max(fuel.expect("fuel"));
                prop_assert_eq!(
                    verify_fuel(&s, i + 2, Fuel::Exact(cumulative)),
                    Ok(()),
                    "call {} fuel threshold (native {:?})", i, fuel
                );
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Item 8: random bytes.

/// R11, D25: bounded random byte mutations of the production modules
/// (bit flips, byte overwrites, truncations, insertions) and random byte
/// strings never panic or hang in `WasmScriptBackend::new`, also with a
/// small `fuel_per_callback`; modules that load run a few callbacks.
#[test]
fn random_bytes_never_panic_or_hang_r11() {
    watchdog("random bytes", LONG, || {
        let mut rng = Pcg32::seed_from_u64(0x0173_b17e);
        let mut loaded = 0u32;
        let mut tried = 0u32;
        for table in ["apex_circuit", "sky_deck"] {
            let prod = table_file(table, "rules.wasm");
            for i in 0..96 {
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
                        let n = 1 + rng.next_u32() as usize % 8;
                        for _ in 0..n {
                            m.insert(at, rng.next_u32() as u8);
                        }
                    }
                }
                let fuel = [10, 1_000, ENGINE_FUEL][i % 3];
                tried += 1;
                if exercise(&m, fuel) {
                    loaded += 1;
                }
            }
        }
        for i in 0..64 {
            let n = rng.next_u32() as usize % 256;
            let mut m: Vec<u8> = (0..n).map(|_| rng.next_u32() as u8).collect();
            if i % 2 == 0 {
                let mut h = b"\0asm\x01\0\0\0".to_vec();
                h.extend_from_slice(&m);
                m = h;
            }
            tried += 1;
            if exercise(&m, [10, ENGINE_FUEL][i % 2]) {
                loaded += 1;
            }
        }
        eprintln!("random bytes: {tried} inputs, {loaded} loaded");
        assert_eq!(tried, 256);
    });
}

/// Loads `m`; if it loads, runs `on_init`, two edges and two ticks.
fn exercise(m: &[u8], fuel: u64) -> bool {
    let Ok(mut b) = WasmScriptBackend::new(m, &corpus_names(), cfg(fuel)) else {
        return false;
    };
    let mut h = Host::new();
    h.init(&mut b);
    h.edge(&mut b, 3);
    h.tick(&mut b);
    h.edge(&mut b, 20);
    h.tick(&mut b);
    let _ = queue_digest(&h.cmd);
    true
}
