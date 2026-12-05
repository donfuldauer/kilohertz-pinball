//! #316 KP-143: independent evidence for the load-time rewriter
//! (REQ-WEB-006, SPEC §3.4, D10 amended).
//!
//! 1. A wasm-smith fuel differential: function bodies from random modules
//!    (engine feature set, D25 limits) are wrapped in the rules ABI, then
//!    every callback runs on native wasmtime (fuel metering) and on the
//!    instrumented module (own fuel) under a bounded budget, the production
//!    100 000 and a small 500 so non-terminating bodies exhaust. Per callback
//!    the outcome class, the fuel used (also at the exhaustion point) and the
//!    host-call log must agree. The one permitted difference is the stack
//!    kill point (DECISIONS "#172 KP-078 (tester) — differential harness").
//! 2. Fixed-seed smoke cases and an infinite loop on both engines.
//! 3. `externref` (value type or table) is refused at load by the native
//!    backend with the fixed text `module uses externref (not supported)`.
//!
//! Judgement calls: DECISIONS "#316 KP-143 (tester)".

mod spec_instr172_support;
mod spec_instr_support;

use arbitrary::Unstructured;
use pin_core::{Pcg32, Rng, ScriptError, SeedableRng};
use pin_script::NameTables;
use pin_script::wasm::instrument::{Config as InstrConfig, Instrumented, instrument};
use pin_script::wasm::{WasmConfig, WasmScriptBackend};
use proptest::prelude::*;
use proptest::test_runner::{Config as PConfig, RngAlgorithm, TestError, TestRng, TestRunner};
use spec_instr_support::{BUDGET, Cb, Harness, m, wat};
use spec_instr172_support::{Kill, Outcome, Runner};
use std::cell::RefCell;
use wasm_encoder::{Encode, Function, Instruction};
use wasmparser::{Parser, Payload, ValType as PValType};
use wasmtime::Val;

// ---------------------------------------------------------------------------
// Module generation and wrapping.

/// The wasm-smith configuration: engine feature set (WASM1 + saturating
/// float-to-int, sign extension, multi-value, bulk memory; funcref tables
/// only), D25 limits, no imports, at most 1 table and 1 memory of 32 pages.
fn smith_config() -> wasm_smith::Config {
    wasm_smith::Config {
        export_everything: false,
        allow_start_export: false,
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
        min_types: 3,
        min_funcs: 3,
        max_funcs: 12,
        max_imports: 0,
        max_exports: 0,
        max_globals: 12,
        max_types: 24,
        max_instructions: 120,
        max_nesting_depth: 12,
        max_memories: 1,
        max_memory32_bytes: 2 << 20,
        max_tables: 1,
        max_table_elements: 200,
        max_data_segments: 4,
        max_element_segments: 4,
        max_elements: 24,
        max_values: 8,
        max_type_size: 64,
        ..wasm_smith::Config::default()
    }
}

/// Splits a module into `(section id, content)`; `None` when malformed.
fn sections(bin: &[u8]) -> Option<Vec<(u8, &[u8])>> {
    let mut rest = bin.get(8..)?;
    let mut out = Vec::new();
    while let Some((&id, tail)) = rest.split_first() {
        let (size, n) = read_leb(tail)?;
        let body = tail.get(n..n.checked_add(size as usize)?)?;
        out.push((id, body));
        rest = &tail[n + size as usize..];
    }
    Some(out)
}

/// Decodes an unsigned LEB128 `u32`; returns the value and the bytes used.
fn read_leb(b: &[u8]) -> Option<(u32, usize)> {
    let mut v = 0u64;
    for (i, &x) in b.iter().enumerate().take(5) {
        v |= u64::from(x & 0x7f) << (7 * i);
        if x & 0x80 == 0 {
            return u32::try_from(v).ok().map(|v| (v, i + 1));
        }
    }
    None
}

fn leb(n: u32) -> Vec<u8> {
    let mut v = Vec::new();
    n.encode(&mut v);
    v
}

/// `(count, entries)` of a vector section (`(0, [])` when absent).
fn split_count(content: Option<&[u8]>) -> Option<(u32, &[u8])> {
    match content {
        None => Some((0, &[])),
        Some(c) => {
            let (n, used) = read_leb(c)?;
            Some((n, &c[used..]))
        }
    }
}

fn push_section(out: &mut Vec<u8>, id: u8, content: &[u8]) {
    out.push(id);
    out.extend(leb(content.len() as u32));
    out.extend_from_slice(content);
}

/// The body of a wrapper callback: calls defined function `target` with
/// zero arguments (the `on_switch_edge` arguments for `i32` parameters when
/// `edge`) and drops the results.
fn wrapper_body(target: u32, params: &[PValType], results: usize, edge: bool) -> Option<Vec<u8>> {
    let mut f = Function::new([]);
    for (j, p) in params.iter().enumerate() {
        match p {
            PValType::I32 if edge => f.instruction(&Instruction::LocalGet((j % 2) as u32)),
            PValType::I32 => f.instruction(&Instruction::I32Const(0)),
            PValType::I64 => f.instruction(&Instruction::I64Const(0)),
            PValType::F32 => f.instruction(&Instruction::F32Const(0.0f32.into())),
            PValType::F64 => f.instruction(&Instruction::F64Const(0.0f64.into())),
            _ => return None,
        };
    }
    f.instruction(&Instruction::Call(target));
    for _ in 0..results {
        f.instruction(&Instruction::Drop);
    }
    f.instruction(&Instruction::End);
    let mut v = Vec::new();
    f.encode(&mut v);
    Some(v)
}

/// Wraps the functions `pick` (indices modulo the function count) of a smith
/// module (no imports, no start) in the rules ABI: adds `on_init`,
/// `on_tick` and `on_switch_edge(i32, i32)` that call them, a memory when
/// the module has none, and the exports `memory`, `on_init`, `on_tick`,
/// `on_switch_edge`. `None` when the module is outside what the wrapper
/// handles (imports, a start function, no functions, other value types).
fn wrap(bin: &[u8], pick: [usize; 3]) -> Option<Vec<u8>> {
    let secs = sections(bin)?;
    // An empty import section is allowed; imports and a start function are not.
    if secs.iter().any(|(id, c)| match id {
        2 => split_count(Some(c)).is_none_or(|(n, _)| n != 0),
        8 => true,
        _ => false,
    }) {
        return None;
    }
    let get = |id: u8| secs.iter().find(|(i, _)| *i == id).map(|(_, c)| *c);
    // Function types, from wasmparser.
    let mut types: Vec<(Vec<PValType>, usize)> = Vec::new();
    let mut funcs: Vec<u32> = Vec::new();
    for p in Parser::new(0).parse_all(bin) {
        match p.ok()? {
            Payload::TypeSection(r) => {
                for t in r.into_iter_err_on_gc_types() {
                    let t = t.ok()?;
                    types.push((t.params().to_vec(), t.results().len()));
                }
            }
            Payload::FunctionSection(r) => {
                for f in r {
                    funcs.push(f.ok()?);
                }
            }
            _ => {}
        }
    }
    let nfuncs = u32::try_from(funcs.len()).ok()?;
    if nfuncs == 0 {
        return None;
    }
    let (ntypes, type_rest) = split_count(get(1))?;
    let (_, func_rest) = split_count(get(3))?;
    let (nexp, exp_rest) = split_count(get(7))?;
    let (ncode, code_rest) = split_count(get(10))?;
    if ncode != nfuncs {
        return None;
    }
    // New types: () -> () at `ntypes`, (i32, i32) -> () at `ntypes + 1`.
    let mut type_sec = leb(ntypes + 2);
    type_sec.extend_from_slice(type_rest);
    type_sec.extend_from_slice(&[0x60, 0, 0, 0x60, 2, 0x7f, 0x7f, 0]);
    // New functions at `nfuncs..nfuncs + 3`.
    let mut func_sec = leb(nfuncs + 3);
    func_sec.extend_from_slice(func_rest);
    func_sec.extend(leb(ntypes));
    func_sec.extend(leb(ntypes));
    func_sec.extend(leb(ntypes + 1));
    // Exports.
    let mut exp_sec = leb(nexp + 4);
    exp_sec.extend_from_slice(exp_rest);
    for (name, kind, idx) in [
        ("memory", 2u8, 0u32),
        ("on_init", 0, nfuncs),
        ("on_tick", 0, nfuncs + 1),
        ("on_switch_edge", 0, nfuncs + 2),
    ] {
        exp_sec.extend(leb(name.len() as u32));
        exp_sec.extend_from_slice(name.as_bytes());
        exp_sec.push(kind);
        exp_sec.extend(leb(idx));
    }
    // Code.
    let mut code_sec = leb(ncode + 3);
    code_sec.extend_from_slice(code_rest);
    for (k, edge) in [(0usize, false), (1, false), (2, true)] {
        let target = (pick[k] % funcs.len()) as u32;
        let (params, results) = types.get(funcs[target as usize] as usize)?;
        code_sec.extend(wrapper_body(target, params, *results, edge)?);
    }
    let mut out = bin[..8].to_vec();
    push_section(&mut out, 1, &type_sec);
    push_section(&mut out, 3, &func_sec);
    if let Some(t) = get(4) {
        push_section(&mut out, 4, t);
    }
    match get(5) {
        Some(mem) => push_section(&mut out, 5, mem),
        None => push_section(&mut out, 5, &[1, 0x00, 0x01]),
    }
    if let Some(g) = get(6) {
        push_section(&mut out, 6, g);
    }
    push_section(&mut out, 7, &exp_sec);
    if let Some(e) = get(9) {
        push_section(&mut out, 9, e);
    }
    if let Some(d) = get(12) {
        push_section(&mut out, 12, d);
    }
    push_section(&mut out, 10, &code_sec);
    if let Some(d) = get(11) {
        push_section(&mut out, 11, d);
    }
    Some(out)
}

/// True when some defined function of `bin` can reach itself through direct
/// calls, or through `call_indirect` / `ref.func` (conservatively: any
/// function). Every depth trap must come from such a module.
fn has_call_cycle(bin: &[u8]) -> bool {
    use wasmparser::Operator;
    let mut edges: Vec<Vec<usize>> = Vec::new();
    let mut indirect: Vec<bool> = Vec::new();
    for p in Parser::new(0).parse_all(bin).flatten() {
        if let Payload::CodeSectionEntry(b) = p {
            let mut callees = Vec::new();
            let mut ind = false;
            if let Ok(ops) = b.get_operators_reader() {
                for op in ops.into_iter().flatten() {
                    match op {
                        Operator::Call { function_index } => callees.push(function_index as usize),
                        Operator::CallIndirect { .. }
                        | Operator::CallRef { .. }
                        | Operator::RefFunc { .. } => ind = true,
                        _ => {}
                    }
                }
            }
            edges.push(callees);
            indirect.push(ind);
        }
    }
    let n = edges.len();
    let next = |f: usize| -> Vec<usize> {
        let mut v: Vec<usize> = edges[f].iter().copied().filter(|&c| c < n).collect();
        if indirect[f] {
            v.extend(0..n);
        }
        v
    };
    (0..n).any(|s| {
        let mut seen = vec![false; n];
        let mut stack = next(s);
        while let Some(x) = stack.pop() {
            if x == s {
                return true;
            }
            if !seen[x] {
                seen[x] = true;
                stack.extend(next(x));
            }
        }
        false
    })
}

// ---------------------------------------------------------------------------
// The differential.

/// Totals over a run.
#[derive(Debug, Default, Clone)]
struct Stats {
    /// Inputs tried.
    generated: u64,
    /// Inputs wasm-smith could not build a module from, or the wrapper could
    /// not wrap.
    no_module: u64,
    /// Modules `instrument` refused, native wasmtime could not compile or
    /// instantiate (counted as skipped).
    skipped: u64,
    /// Modules run.
    exercised: u64,
    /// Callbacks compared.
    compared: u64,
    /// Callbacks excluded at the stack kill point.
    excluded: u64,
    /// Compared callbacks that returned normally.
    ok: u64,
    /// Compared callbacks stopped by fuel exhaustion.
    exhausted: u64,
    /// Compared callbacks that trapped otherwise.
    trapped: u64,
}

impl Stats {
    fn add(&mut self, o: &Stats) {
        self.generated += o.generated;
        self.no_module += o.no_module;
        self.skipped += o.skipped;
        self.exercised += o.exercised;
        self.compared += o.compared;
        self.excluded += o.excluded;
        self.ok += o.ok;
        self.exhausted += o.exhausted;
        self.trapped += o.trapped;
    }
}

/// The callbacks of one case, each with its fuel budget: the production
/// budget twice and small budgets (500, 200) otherwise, so non-terminating
/// bodies exhaust. In recursive modules the production budget (and even
/// 2 000) is often ended first by the stack kill point, the one permitted
/// difference, so it is used sparingly to keep exclusions under 5 %
/// (DECISIONS "#316 KP-143 (tester) — wasm-smith differential design").
const SEQUENCE: [(&str, i32, i32, u64); 12] = [
    ("on_init", 0, 0, BUDGET),
    ("on_tick", 0, 0, 500),
    ("on_switch_edge", 3, 1, 500),
    ("on_init", 0, 0, 200),
    ("on_tick", 0, 0, 200),
    ("on_switch_edge", 7, 0, 500),
    ("on_tick", 0, 0, BUDGET),
    ("on_switch_edge", 1, 1, 200),
    ("on_init", 0, 0, 500),
    ("on_tick", 0, 0, 500),
    ("on_switch_edge", 2, 0, 200),
    ("on_init", 0, 0, 200),
];

fn args(name: &str, a: i32, b: i32) -> Vec<Val> {
    if name == "on_switch_edge" {
        vec![Val::I32(a), Val::I32(b)]
    } else {
        Vec::new()
    }
}

/// Builds the pair on fresh instances: the original on wasmtime fuel with
/// Cranelift NaN canonicalisation ON (as production), the instrumented
/// module with engine fuel and canonicalisation OFF. `None` when the
/// original cannot be compiled or instantiated.
fn build(bin: &[u8], out: &Instrumented, seed: u64) -> Option<(Runner, Runner)> {
    let nat = Runner::native_with(bin, seed, true, BUDGET).ok()?;
    nat.inst?;
    let ins = Runner::from_instrumented(out, seed, false).ok()?;
    ins.inst?;
    Some((nat, ins))
}

/// Runs the differential on a wrapped module; `Err` describes a mismatch.
fn differential(bin: &[u8], out: &Instrumented, seed: u64, what: &str) -> Result<Stats, String> {
    let mut st = Stats::default();
    let Some((mut nat, mut ins)) = build(bin, out, seed) else {
        st.skipped = 1;
        return Ok(st);
    };
    st.exercised = 1;
    let cyclic = has_call_cycle(bin);
    for (k, (name, x, y, budget)) in SEQUENCE.iter().enumerate() {
        let call_args = args(name, *x, *y);
        let a = nat.call(name, &call_args, *budget);
        let b = ins.call(name, &call_args, *budget);
        if matches!(a, Outcome::Stack(_)) || matches!(b, Outcome::Stack(_)) {
            if matches!(b, Outcome::Stack(Kill::Depth)) && !cyclic {
                return Err(format!(
                    "{what}: depth trap at callback {k} {name} in a module without a call cycle"
                ));
            }
            st.excluded += 1;
            (nat, ins) = build(bin, out, seed ^ k as u64)
                .ok_or_else(|| format!("{what}: instantiation failed on restart"))?;
            continue;
        }
        st.compared += 1;
        if a.class() != b.class() {
            return Err(format!(
                "REQ-WEB-006 {what}: callback {k} {name} budget {budget}: native {a:?} vs instrumented {b:?}"
            ));
        }
        match (&a, &b) {
            (Outcome::Ok(x), Outcome::Ok(y)) => {
                st.ok += 1;
                if x != y {
                    return Err(format!(
                        "REQ-WEB-006 {what}: callback {k} {name} budget {budget}: fuel used native {x} != instrumented {y}"
                    ));
                }
            }
            (Outcome::Exhausted, Outcome::Exhausted) => {
                st.exhausted += 1;
                let (l, r) = (nat.fuel_left().max(0), ins.fuel_left().max(0));
                if l != r {
                    return Err(format!(
                        "REQ-WEB-006 {what}: callback {k} {name} budget {budget}: fuel left at exhaustion native {l} != instrumented {r}"
                    ));
                }
            }
            _ => st.trapped += 1,
        }
        let (la, lb) = (nat.take_log(), ins.take_log());
        if la != lb {
            return Err(format!(
                "REQ-WEB-006 {what}: callback {k} {name}: host-call log native {la:?} vs instrumented {lb:?}"
            ));
        }
    }
    Ok(st)
}

/// One case from input bytes: generate, wrap, filter, compare.
fn run_case(bytes: &[u8], seed: u64) -> Result<Stats, String> {
    let mut st = Stats {
        generated: 1,
        ..Stats::default()
    };
    let mut u = Unstructured::new(bytes);
    let Ok(module) = wasm_smith::Module::new(smith_config(), &mut u) else {
        st.no_module = 1;
        return Ok(st);
    };
    let pick = [
        (seed & 0xff) as usize,
        ((seed >> 8) & 0xff) as usize,
        ((seed >> 16) & 0xff) as usize,
    ];
    let Some(bin) = wrap(&module.to_bytes(), pick) else {
        st.no_module = 1;
        return Ok(st);
    };
    let engine = {
        let mut c = wasmtime::Config::new();
        c.consume_fuel(true);
        wasmtime::Engine::new(&c).map_err(|e| e.to_string())?
    };
    let Ok(out) = instrument(&bin, &InstrConfig::engine(BUDGET)) else {
        st.skipped = 1;
        return Ok(st);
    };
    if wasmtime::Module::new(&engine, &bin).is_err() {
        st.skipped = 1;
        return Ok(st);
    }
    let what = format!("wasm-smith module (seed {seed:#x}, {} bytes)", bin.len());
    let r = differential(&bin, &out, seed, &what)?;
    st.add(&r);
    Ok(st)
}

fn seeded_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut r = Pcg32::seed_from_u64(seed);
    (0..len).map(|_| r.next_u32() as u8).collect()
}

fn check_rates(st: &Stats, what: &str) {
    eprintln!("{what}: {st:?}");
    assert!(st.generated > 0);
    assert!(
        st.exercised * 2 >= st.generated,
        "{what}: only {} of {} generated cases were exercised (need 50 %): {st:?}",
        st.exercised,
        st.generated
    );
    let all = st.compared + st.excluded;
    assert!(all > 0, "{what}: nothing ran");
    assert!(
        st.excluded * 20 <= all,
        "{what}: stack kill exclusions {} of {all} callbacks exceed 5 %",
        st.excluded
    );
}

/// REQ-WEB-006, SPEC §3.4, D10: over 256 random wasm-smith bodies wrapped in
/// the rules ABI, instrumented fuel used equals native wasmtime fuel used
/// (budgets 100 000 and 500), with equal outcome class and host-call log;
/// non-terminating bodies exhaust at the same point.
#[test]
fn wasm_smith_fuel_differential_web006() {
    let cases = 256;
    let total = RefCell::new(Stats::default());
    let mut runner = TestRunner::new_with_rng(
        PConfig {
            failure_persistence: None,
            ..PConfig::with_cases(cases)
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[0x31; 32]),
    );
    let strategy = (
        prop::collection::vec(any::<u8>(), 1_024..8_192),
        any::<u64>(),
    );
    let result = runner.run(&strategy, |(bytes, seed)| {
        let st = run_case(&bytes, seed).map_err(TestCaseError::fail)?;
        total.borrow_mut().add(&st);
        Ok(())
    });
    if let Err(e) = result {
        match e {
            TestError::Fail(reason, input) => panic!(
                "REQ-WEB-006 wasm-smith differential failed: {reason}\ninput seed {} bytes {}",
                input.1,
                input.0.len()
            ),
            TestError::Abort(reason) => panic!("aborted: {reason}"),
        }
    }
    let st = total.into_inner();
    assert_eq!(st.generated, u64::from(cases), "every case was counted");
    check_rates(&st, "wasm-smith fuel differential (proptest)");
    assert!(st.ok > 0 && st.exhausted > 0, "non-vacuity: {st:?}");
}

/// Hand-picked byte seeds, always exercised (the property holds even if
/// proptest's persisted failures or shrinking change).
const SMOKE_SEEDS: [u64; 12] = [1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233];

/// REQ-WEB-006, SPEC §3.4: fixed-seed wasm-smith bodies, same assertions as
/// the property, on every run.
#[test]
fn wasm_smith_fixed_seed_smoke_web006() {
    let mut total = Stats::default();
    for seed in SMOKE_SEEDS {
        let len = 2_048 + (seed as usize * 397) % 6_000;
        let st = run_case(
            &seeded_bytes(seed ^ 0x316, len),
            seed.wrapping_mul(0x9e37_79b9),
        )
        .unwrap_or_else(|e| panic!("{e}"));
        total.add(&st);
    }
    check_rates(&total, "wasm-smith fuel differential (fixed seeds)");
    assert_eq!(
        total.exercised,
        SMOKE_SEEDS.len() as u64,
        "every smoke seed is exercised: {total:?}"
    );
    assert!(total.compared > 0 && total.ok > 0, "{total:?}");
}

/// REQ-WEB-006, SPEC §3.4: a hand-written infinite loop wrapped in the ABI
/// exhausts the small budget on both engines with equal fuel used, and the
/// production budget too.
#[test]
fn infinite_loop_exhausts_equally_web006() {
    let bin = wat(&m(
        "",
        "(loop $l (br $l))",
        "(local $i i32) (loop $l (local.set $i (i32.add (local.get $i) (i32.const 1))) (br $l))",
        "(loop $l (br_if $l (local.get $id)) (br $l))",
    ));
    let mut nat = Harness::native(&bin, 1);
    let mut ins = Harness::instrumented(&bin, 1);
    for budget in [500, BUDGET, 1] {
        for cb in [Cb::Init, Cb::Tick, Cb::Edge(1, 1), Cb::Edge(0, 0)] {
            let a = nat.call_with(cb, budget);
            let b = ins.call_with(cb, budget);
            assert_eq!(
                a,
                spec_instr_support::Outcome::Exhausted,
                "native {cb:?} budget {budget}"
            );
            assert_eq!(
                b,
                spec_instr_support::Outcome::Exhausted,
                "instrumented {cb:?} budget {budget}"
            );
            assert_eq!(
                nat.fuel_left().max(0),
                0,
                "native fuel left {cb:?} {budget}"
            );
            assert_eq!(
                ins.fuel_left().max(0),
                0,
                "instrumented fuel left {cb:?} {budget}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// externref is refused at load (D10, REQ-WEB-006).

const EXTERNREF_REFUSAL: &str = "module uses externref (not supported)";

fn refused(bin: &[u8], what: &str) {
    let want = Err(ScriptError::Load(EXTERNREF_REFUSAL.to_string()));
    let got = WasmScriptBackend::prepare(bin, WasmConfig::default()).map(|_| ());
    assert_eq!(got, want, "{what}: prepare");
    let got =
        WasmScriptBackend::new(bin, &NameTables::default(), WasmConfig::default()).map(|_| ());
    assert_eq!(got, want, "{what}: new");
}

/// D10 / REQ-WEB-006: a defined `externref` table is refused.
#[test]
fn externref_table_is_refused_web006() {
    refused(
        &wat(&m("(table 1 externref)", "", "", "")),
        "externref table",
    );
}

/// D10 / REQ-WEB-006: an `externref` global is refused.
#[test]
fn externref_global_is_refused_web006() {
    refused(
        &wat(&m(
            "(global $g (mut externref) (ref.null extern))",
            "",
            "",
            "",
        )),
        "externref global",
    );
}

/// D10 / REQ-WEB-006: an `externref` local in a callback is refused.
#[test]
fn externref_local_is_refused_web006() {
    refused(
        &wat(&m("", "(local $e externref)", "", "")),
        "externref local",
    );
}

/// D10 / REQ-WEB-006: `ref.null extern` in a body is refused.
#[test]
fn ref_null_extern_is_refused_web006() {
    refused(
        &wat(&m("", "(drop (ref.null extern))", "", "")),
        "ref.null extern",
    );
}

/// Control: a module with a funcref table only is still accepted.
#[test]
fn funcref_table_is_accepted_web006() {
    let bin = wat(&m("(table 1 funcref)", "", "", ""));
    assert!(WasmScriptBackend::prepare(&bin, WasmConfig::default()).is_ok());
    assert!(WasmScriptBackend::new(&bin, &NameTables::default(), WasmConfig::default()).is_ok());
}
