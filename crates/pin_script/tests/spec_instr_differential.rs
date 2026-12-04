//! #172 KP-078 spec tests: wasmtime on the original module vs wasmtime on the
//! instrumented one are indistinguishable (REQ-WEB-006, SPEC §3.4
//! instrumented-module rule, D10), except at the documented stack kill
//! point.
//!
//! Each module runs twice against the same deterministic host stub
//! (`spec_instr172_support`): the original with wasmtime fuel, Cranelift NaN
//! canonicalisation ON and `StoreLimits` (2 MiB memory, 65 536 table
//! elements, `trap_on_grow_failure(false)`); the instrumented module with
//! engine fuel OFF, canonicalisation OFF and the same limits, `begin(budget)`
//! before every callback. Per callback: outcome class (ok / fuel exhaustion /
//! trap class), fuel used, host-call log, RNG state digest and a state digest
//! (exported memories and mutable globals). Start functions: the native
//! instantiation under budget fuel vs the instrumented start export with
//! `budget - 1` (used = `(budget - 1) - left + 1`).
//!
//! The one permitted difference is the stack kill point: a callback where
//! native wasmtime overflows its stack or the instrumented module traps with
//! `why == WHY_DEPTH` is excluded, and both sides then restart from fresh
//! instances (guest state may differ after it); exclusions must stay ≤ 5 %
//! of callbacks and every depth trap must come from recursion deeper than
//! the weighted limit (structured programs: the requested recursion depth
//! times `$rec`'s frame weight exceeds 256 KiB even before the other
//! frames; wasm-smith modules: the module has a call cycle).
//!
//! Generators: (a) proptest-driven structured programs over the production
//! host ABI at the production budget (100 000 fuel); (b) wasm-smith 0.261.0
//! modules within the D25 limits and the engine feature set (fixed seeds and
//! proptest; `check_limits` and `instrument` filter them; every exported
//! function is called with seeded arguments, three rounds, at
//! [`SMITH_BUDGET`]). Plus the memory/table caps (S4-2), the exported
//! start function (S4-4), renaming of colliding export names, validation of
//! every instrumented module under the engine feature set, and robustness
//! of `instrument` on random and mutated bytes (R11).
//!
//! Wrapping and filtering of wasm-smith modules and the exclusion rule:
//! DECISIONS "#172 KP-078 (tester) — differential harness".

mod spec_instr172_support;

use pin_core::{Pcg32, Rng, SeedableRng};
use pin_script::wasm::instrument::{Config, DEPTH_LIMIT_BYTES, Instrumented, WHY_FUEL, instrument};
use proptest::prelude::*;
use spec_instr172_support::{
    BUDGET, IMPORTS, Kill, Outcome, Runner, TABLES, has_start, m, production, scores, seeded_args,
    shape, validate, wat,
};
use std::collections::BTreeSet;
use std::fmt::Write as _;
use wasmparser::{
    BlockType, ElementItems, ExternalKind, HeapType, Operator, Parser, Payload, RefType, TypeRef,
    ValType as PValType,
};
use wasmtime::Val;

// ---------------------------------------------------------------------------
// Comparison core.

/// Totals over a run of modules.
#[derive(Debug, Default, Clone)]
struct Stats {
    /// Modules generated.
    generated: u64,
    /// Modules instrumented and run.
    accepted: u64,
    /// Modules `instrument` rejected.
    rejected: u64,
    /// Callbacks (start functions included) compared.
    compared: u64,
    /// Callbacks excluded at the stack kill point (and after it).
    excluded: u64,
    /// Depth traps (`WHY_DEPTH`).
    depth_traps: u64,
    /// Native stack overflows.
    native_overflows: u64,
    /// Outcome classes seen (for non-vacuity).
    classes: BTreeSet<String>,
    /// Modules with a start function compared.
    starts: u64,
}

impl Stats {
    fn merge(&mut self, o: &Stats) {
        self.generated += o.generated;
        self.accepted += o.accepted;
        self.rejected += o.rejected;
        self.compared += o.compared;
        self.excluded += o.excluded;
        self.depth_traps += o.depth_traps;
        self.native_overflows += o.native_overflows;
        self.classes.extend(o.classes.iter().cloned());
        self.starts += o.starts;
    }
}

/// A callback to run: export name and arguments.
type Call = (String, Vec<Val>);

/// Instruments `bin` (or returns the error) and checks the instrumented
/// module validates under the engine feature set (SPEC §3.4).
fn instrumented(bin: &[u8]) -> Result<Instrumented, String> {
    instrumented_with(bin, BUDGET)
}

/// [`instrumented`] with a per-callback `budget`.
fn instrumented_with(bin: &[u8], budget: u64) -> Result<Instrumented, String> {
    let out = instrument(bin, &Config::engine(budget))?;
    validate(&out.bytes).unwrap_or_else(|e| {
        panic!("SPEC §3.4: instrumented module fails validation under the engine features: {e}")
    });
    Ok(out)
}

/// Compares a start-function / instantiation outcome.
fn same(a: &Outcome, b: &Outcome) -> bool {
    match (a, b) {
        (Outcome::Ok(x), Outcome::Ok(y)) => x == y,
        _ => a.class() == b.class(),
    }
}

/// Runs `calls` on both sides and compares them; `depth_ok(call index)`
/// says whether a depth trap is legitimate there (recursion deeper than the
/// weighted limit). Returns the statistics; panics on any difference.
fn differential(
    bin: &[u8],
    seed: u64,
    budget: u64,
    calls: &dyn Fn(&mut Runner) -> Vec<Call>,
    depth_ok: &dyn Fn(&Instrumented, usize) -> bool,
    what: &str,
) -> Stats {
    let mut st = Stats {
        generated: 1,
        ..Stats::default()
    };
    // D25 filter: the pre-compile scan, then `instrument` itself.
    if pin_script::wasm::check_limits(bin).is_err() {
        st.rejected = 1;
        return st;
    }
    let out = match instrumented_with(bin, budget) {
        Ok(o) => o,
        Err(_) => {
            st.rejected = 1;
            return st;
        }
    };
    st.accepted = 1;
    let mut nat = Runner::native_with(bin, seed, true, budget)
        .unwrap_or_else(|e| panic!("{what}: native: {e}"));
    let mut ins = Runner::from_instrumented(&out, seed, false)
        .unwrap_or_else(|e| panic!("{what}: instrumented: {e}"));
    let (mems, globs, start) = shape(bin);
    nat.digest_items(mems.clone(), globs.clone());
    ins.digest_items(mems, globs);
    // S4-4: the start section is gone and exported instead.
    assert!(
        !has_start(&out.bytes),
        "{what}: instrumented module keeps a start section"
    );
    assert_eq!(
        out.names.start.is_some(),
        start,
        "{what}: Names.start must be Some exactly when the original has a start function"
    );
    // Instantiation / start function.
    let calls = calls(&mut nat);
    let total = calls.len() as u64 + u64::from(start);
    match (nat.start.clone(), ins.start.clone()) {
        (None, None) => {}
        (Some(a), Some(b)) => {
            if matches!(a, Outcome::Stack(_)) || matches!(b, Outcome::Stack(_)) {
                note_kill(&mut st, &a, &b);
                assert!(
                    !matches!(b, Outcome::Stack(Kill::Depth)) || depth_ok(&out, usize::MAX),
                    "{what}: depth trap in the start function without deep recursion"
                );
                // No instance to run the callbacks on: the start and every
                // callback are excluded.
                st.excluded += total;
                return st;
            }
            st.compared += 1;
            st.starts += u64::from(start);
            st.classes.insert(format!("start {}", a.class()));
            assert!(
                same(&a, &b),
                "REQ-WEB-006 {what}: start/instantiation native {a:?} vs instrumented {b:?}"
            );
            if ins.inst.is_some() && start {
                assert_eq!(
                    ins.start_fuel,
                    Some(budget as i64 - 1),
                    "{what}: start fuel"
                );
            }
            if matches!(b, Outcome::Exhausted) {
                assert_eq!(
                    ins.why(),
                    WHY_FUEL,
                    "{what}: why after a fuel-exhausted start"
                );
            }
            assert_eq!(nat.take_log(), ins.take_log(), "{what}: start host calls");
            assert_eq!(nat.rng_digest(), ins.rng_digest(), "{what}: start RNG");
            if !matches!(a, Outcome::Ok(_)) {
                // Instantiation failed on both sides: nothing more to run.
                return st;
            }
            assert_eq!(
                nat.state_digest(),
                ins.state_digest(),
                "{what}: start state"
            );
        }
        (a, b) => panic!("REQ-WEB-006 {what}: start native {a:?} vs instrumented {b:?}"),
    }
    if nat.inst.is_none() || ins.inst.is_none() {
        panic!("{what}: instantiation differs without a start outcome");
    }
    for (k, (name, args)) in calls.iter().enumerate() {
        let a = nat.call(name, args, budget);
        let b = ins.call(name, args, budget);
        if matches!(a, Outcome::Stack(_)) || matches!(b, Outcome::Stack(_)) {
            note_kill(&mut st, &a, &b);
            assert!(
                !matches!(b, Outcome::Stack(Kill::Depth)) || depth_ok(&out, k),
                "{what}: depth trap at call {k} ({name}) without recursion deeper than the limit"
            );
            // Only this callback is excluded. Guest state may differ from
            // here on, so both sides restart from fresh instances (their
            // start functions were compared above) and the run goes on.
            st.excluded += 1;
            nat = Runner::native_with(bin, seed ^ k as u64, true, budget).expect("native again");
            ins = Runner::from_instrumented(&out, seed ^ k as u64, false).expect("again");
            let (mems, globs, _) = shape(bin);
            nat.digest_items(mems.clone(), globs.clone());
            ins.digest_items(mems, globs);
            assert_eq!(nat.take_log(), ins.take_log(), "{what}: restart host calls");
            continue;
        }
        st.compared += 1;
        st.classes.insert(a.class());
        assert_eq!(
            a.class(),
            b.class(),
            "REQ-WEB-006 {what}: call {k} {name}{args:?}: outcome native {a:?} vs instrumented {b:?}"
        );
        if let (Outcome::Ok(x), Outcome::Ok(y)) = (&a, &b) {
            assert_eq!(
                y, x,
                "REQ-WEB-006 {what}: call {k} {name}: fuel used instrumented {y} != native {x}"
            );
        }
        assert_eq!(
            nat.take_log(),
            ins.take_log(),
            "REQ-WEB-006 {what}: call {k} {name}: host-call queue differs"
        );
        assert_eq!(
            nat.rng_digest(),
            ins.rng_digest(),
            "REQ-WEB-006 {what}: call {k} {name}: RNG state differs"
        );
        assert_eq!(
            nat.state_digest(),
            ins.state_digest(),
            "REQ-WEB-006 {what}: call {k} {name} ({a:?}): memory/global digest differs"
        );
    }
    st
}

fn note_kill(st: &mut Stats, a: &Outcome, b: &Outcome) {
    if matches!(b, Outcome::Stack(Kill::Depth)) {
        st.depth_traps += 1;
    }
    if matches!(a, Outcome::Stack(Kill::NativeStack)) {
        st.native_overflows += 1;
    }
}

fn check_rates(st: &Stats, min_accept: f64, what: &str) {
    eprintln!("{what}: {st:?}");
    assert!(st.generated > 0);
    let acc = st.accepted as f64 / st.generated as f64;
    assert!(
        acc >= min_accept,
        "{what}: only {:.1} % of generated modules were accepted and run (need {:.0} %): {st:?}",
        acc * 100.0,
        min_accept * 100.0
    );
    let all = st.compared + st.excluded;
    assert!(all > 0, "{what}: nothing ran");
    assert!(
        st.excluded * 20 <= all,
        "{what}: stack kill exclusions {} of {all} callbacks exceed 5 %",
        st.excluded
    );
}

// ---------------------------------------------------------------------------
// (a) Structured programs over the production host ABI.

/// One generated statement: (kind, a, b, c).
type Stmt = (u8, u32, u32, u32);

const KINDS: u8 = 24;

/// Recursion depths for the recursion statement (deep ones rare).
fn depth_of(a: u32) -> u32 {
    match a % 64 {
        0 => 6_000,
        1 => 1_400,
        2 => 1_200,
        3 => 300,
        x => x % 20,
    }
    .min(if a % 96 < 4 { u32::MAX } else { 19 })
}

const F32C: [u32; 8] = [
    0x7fa0_0001,
    0xffc0_0000,
    0x8000_0000,
    0x7f80_0000,
    0x0000_0001,
    0x3fc0_0000,
    0xc020_0000,
    0x4f00_0000,
];
const F64C: [u64; 6] = [
    0x7ff4_0000_0000_0001,
    0xfff8_0000_0000_0000,
    0x8000_0000_0000_0000,
    0x0000_0000_0000_0001,
    0x3ff8_0000_0000_0000,
    0x41e0_0000_0000_0000,
];

/// Renders one statement; `top` = loops and recursion allowed.
fn stmt(s: &Stmt, top: bool, out: &mut String) -> std::fmt::Result {
    let (k, a, b, c) = *s;
    let ci = c as i32;
    let f32c = F32C[(b % 8) as usize] as i32;
    let f64c = F64C[(b % 6) as usize] as i64;
    let mask = [0xff, 0xfff, 0xffff, 0x1f_ffff, -1][(a % 5) as usize];
    let off = [0, 4, 65_532, 2_097_148][(b % 4) as usize] * u32::from(a % 7 == 0);
    match k % KINDS {
        0 => {
            let op = ["add", "sub", "mul", "xor", "rotl", "div_s", "rem_u", "shr_s"][(a % 8) as usize];
            let rhs = if a % 8 >= 5 { ci % 4 } else { ci };
            write!(out, "(local.set $a (i32.{op} (local.get $a) (i32.const {rhs})))")
        }
        1 => {
            let op = ["add", "mul", "xor", "div_u", "shl", "extend32_s"][(a % 6) as usize];
            if op == "extend32_s" {
                write!(out, "(local.set $b (i64.extend32_s (local.get $b)))")
            } else {
                write!(
                    out,
                    "(local.set $b (i64.{op} (local.get $b) (i64.extend_i32_s (local.get $a))))"
                )
            }
        }
        2 => {
            let op = ["add", "sub", "mul", "div", "min", "max", "copysign"][(a % 7) as usize];
            write!(
                out,
                "(local.set $x (f32.{op} (local.get $x) (f32.reinterpret_i32 (i32.const {f32c}))))"
            )
        }
        3 => {
            let op = ["sqrt", "ceil", "floor", "trunc", "nearest", "abs", "neg"][(a % 7) as usize];
            write!(out, "(local.set $x (f32.{op} (local.get $x)))")?;
            write!(out, "(local.set $y (f64.{op} (local.get $y)))")
        }
        4 => {
            let op = ["add", "div", "min", "max", "mul"][(a % 5) as usize];
            write!(
                out,
                "(local.set $y (f64.{op} (local.get $y) (f64.reinterpret_i64 (i64.const {f64c}))))"
            )
        }
        5 => match a % 6 {
            0 => write!(out, "(local.set $y (f64.promote_f32 (local.get $x)))"),
            1 => write!(out, "(local.set $x (f32.demote_f64 (local.get $y)))"),
            2 => write!(out, "(local.set $a (i32.trunc_sat_f32_s (local.get $x)))"),
            3 => write!(out, "(local.set $b (i64.trunc_sat_f64_u (local.get $y)))"),
            4 => write!(out, "(local.set $a (i32.trunc_f32_s (local.get $x)))"),
            _ => write!(out, "(local.set $x (f32.convert_i64_s (local.get $b)))"),
        },
        6 => {
            let addr = format!("(i32.and (local.get $a) (i32.const {mask}))");
            match b % 5 {
                0 => write!(out, "(i32.store offset={off} {addr} (local.get $a))"),
                1 => write!(out, "(i64.store8 offset={off} {addr} (local.get $b))"),
                2 => write!(out, "(f32.store offset={off} {addr} (local.get $x))"),
                3 => write!(out, "(f64.store offset={off} {addr} (local.get $y))"),
                _ => write!(out, "(i32.store16 offset={off} {addr} (local.get $a))"),
            }
        }
        7 => {
            let addr = format!("(i32.and (local.get $a) (i32.const {mask}))");
            match b % 5 {
                0 => write!(out, "(local.set $a (i32.load offset={off} {addr}))"),
                1 => write!(out, "(local.set $b (i64.load32_s offset={off} {addr}))"),
                2 => write!(out, "(local.set $x (f32.load offset={off} {addr}))"),
                3 => write!(out, "(local.set $y (f64.load offset={off} {addr}))"),
                _ => write!(out, "(local.set $a (i32.load8_u offset={off} {addr}))"),
            }
        }
        8 => {
            let d = [0, 1, 3, 31, 32, 100, 65_536, -1][(a % 8) as usize];
            if b % 2 == 0 {
                write!(out, "(local.set $a (memory.grow (i32.const {d})))")?;
            } else {
                write!(
                    out,
                    "(local.set $a (memory.grow (i32.and (local.get $a) (i32.const 63))))"
                )?;
            }
            write!(
                out,
                "(call $set_score (i32.const 7) (i64.extend_i32_s (local.get $a)))
                 (call $set_score (i32.const 8) (i64.extend_i32_u (memory.size)))"
            )
        }
        9 => {
            let d = [0, 1, 1_000, 65_528, 65_536, 70_000][(a % 6) as usize];
            write!(
                out,
                "(local.set $a (table.grow $t (ref.null func) (i32.const {d})))
                 (call $set_score (i32.const 9) (i64.extend_i32_s (local.get $a)))
                 (call $set_score (i32.const 10) (i64.extend_i32_u (table.size $t)))"
            )
        }
        10 => match a % 6 {
            0 => write!(out, "(call $set_score (i32.const {}) (local.get $b))", c % 16),
            1 => write!(out, "(call $pulse (local.get $a) (i32.const {}))", c % 300),
            2 => write!(out, "(call $lamp (i32.const {}) (local.get $x))", c % 64),
            3 => write!(
                out,
                "(local.set $b (call $random (i64.const {}) (i64.const {})))",
                i64::from(ci % 100),
                i64::from(b % 1000)
            ),
            4 => write!(out, "(local.set $b (i64.add (local.get $b) (call $tick)))"),
            _ => write!(out, "(call $hold (i32.and (local.get $a) (i32.const 63)) (i32.const 1))"),
        },
        11 => {
            let kind = if a % 9 == 0 { 11 } else { (a % 11) as i32 };
            let (ptr, len) = match b % 4 {
                0 => (0, 8),
                1 => (100, c % 600),
                2 => (65_530, 10),
                _ => (16, 60_000),
            };
            write!(
                out,
                "(local.set $a (call $id_of (i32.const {kind}) (i32.const {ptr}) (i32.const {len})))"
            )
        }
        12 if top => {
            // A bounded loop around the next simple statement.
            let count = match a % 16 {
                0 => 200_000,
                1 => 5_000,
                x => x * 3,
            };
            write!(out, "(local.set $i (i32.const 0)) (loop $l")?;
            stmt(&(b as u8, c, a, b), false, out)?;
            write!(
                out,
                "(local.set $i (i32.add (local.get $i) (i32.const 1)))
                 (br_if $l (i32.lt_u (local.get $i) (i32.const {count}))))"
            )
        }
        13 => write!(
            out,
            "(local.set $a (call $h{} (local.get $a) (local.get $b)))",
            a % 3
        ),
        14 => write!(
            out,
            "(local.set $a (call_indirect $t (type $hty) (local.get $a) (local.get $b)
               (i32.and (local.get $a) (i32.const {}))))",
            [3, 7, 15][(b % 3) as usize]
        ),
        15 if top => write!(
            out,
            "(drop (call $rec (i32.const {}) (local.get $a)))",
            depth_of(a)
        ),
        16 => write!(
            out,
            "(if (i32.and (local.get $a) (i32.const 1))
               (then (local.set $b (i64.mul (local.get $b) (i64.const {})))
                     (global.set $g64 (i64.add (global.get $g64) (local.get $b))))
               (else (global.set $gf (f32.add (global.get $gf) (local.get $x)))))",
            i64::from(ci)
        ),
        17 => {
            let n = [0, 7, 128, 129, 70_000][(a % 5) as usize];
            let dst = [0, 1_000, 65_500, 2_097_000][(b % 4) as usize];
            if c % 2 == 0 {
                write!(
                    out,
                    "(memory.fill (i32.const {dst}) (local.get $a) (i32.const {n}))"
                )
            } else {
                write!(
                    out,
                    "(memory.copy (i32.const {dst}) (i32.and (local.get $a) (i32.const 0xffff)) (i32.const {n}))"
                )
            }
        }
        18 => write!(
            out,
            "(local.set $a (i32.extend8_s (i32.add (local.get $a) (i32.const {ci}))))"
        ),
        19 => write!(
            out,
            "(local.set $a (i32.add (local.get $a) (call $switch (local.get $a))))
             (local.set $b (i64.add (local.get $b) (call $persist_get (i32.const {}))))",
            c % 64
        ),
        20 => write!(
            out,
            "(block $out (br_table $out $out $out (i32.and (local.get $a) (i32.const 3)))
               (local.set $a (i32.const {ci})))"
        ),
        21 if a % 40 == 0 => write!(out, "(if (i32.eq (local.get $a) (i32.const {ci})) (then unreachable))"),
        22 => write!(
            out,
            "(call $set_score (i32.const 11) (i64.extend_i32_u (i32.reinterpret_f32 (local.get $x))))
             (call $set_score (i32.const 12) (i64.reinterpret_f64 (local.get $y)))"
        ),
        _ => write!(
            out,
            "(local.set $a (i32.add (local.get $a) (i32.wrap_i64 (local.get $b))))"
        ),
    }
}

fn body(v: &[Stmt], top: bool) -> String {
    let mut s = String::new();
    for x in v {
        let _ = stmt(x, top, &mut s);
    }
    s
}

/// A generated structured program.
#[derive(Clone, Debug)]
struct Program {
    init: Vec<Stmt>,
    tick: Vec<Stmt>,
    edge: Vec<Stmt>,
    helpers: [Vec<Stmt>; 3],
    start: Option<Vec<Stmt>>,
    memory: u8,
    table: u8,
    data: bool,
    edges: Vec<(u16, bool)>,
}

const LOCALS: &str = "(local $a i32) (local $b i64) (local $x f32) (local $y f64) (local $i i32)";

impl Program {
    fn wat(&self) -> String {
        let mem = ["1", "1 100", "2 32", "1 4"][(self.memory % 4) as usize];
        let table = ["8 funcref", "8 70000 funcref", "16 16 funcref"][(self.table % 3) as usize];
        // Helpers call only lower helpers (no recursion through them).
        let mut helpers = String::new();
        for (k, h) in self.helpers.iter().enumerate() {
            let calls = if k > 0 {
                format!(
                    "(local.set $a (i32.add (local.get $a) (call $h{} (local.get $a) (local.get $b))))",
                    k - 1
                )
            } else {
                String::new()
            };
            let mut inner = String::new();
            for s in h {
                // Helpers: no loops, recursion or calls (calls only via `calls`).
                if matches!(s.0 % KINDS, 13 | 14) {
                    continue;
                }
                let _ = stmt(s, false, &mut inner);
            }
            let _ = write!(
                helpers,
                "(func $h{k} (type $hty) (param $a i32) (param $b i64) (result i32)
                   (local $x f32) (local $y f64) (local $i i32)
                   {inner} {calls} (local.get $a))"
            );
        }
        let start = match &self.start {
            Some(s) => format!("(func $st {LOCALS} {}) (start $st)", body(s, true)),
            None => String::new(),
        };
        let data = if self.data {
            r#"(data (i32.const 0) "lamp_1\00\01switch") (data (i32.const 40000) "\ff\00\7f")"#
        } else {
            ""
        };
        format!(
            r#"(module {IMPORTS}
  (import "pinball" "switch" (func $switch (param i32) (result i32)))
  (import "pinball" "persist_get" (func $persist_get (param i32) (result i64)))
  (type $hty (func (param $a i32) (param $b i64) (result i32)))
  (memory (export "memory") {mem})
  (table $t {table})
  (global $g64 (export "g64") (mut i64) (i64.const 5))
  (global $gf (export "gf") (mut f32) (f32.const 1.5))
  {data}
  (func $rec (param $n i32) (param $v i32) (result i32) (local $p i32) (local $q i32)
    (local.set $p (i32.load (i32.const 4)))
    (local.set $q (i32.mul (local.get $v) (i32.const 3)))
    (if (result i32) (local.get $n)
      (then (i32.add (local.get $p)
        (call $rec (i32.sub (local.get $n) (i32.const 1)) (i32.add (local.get $q) (local.get $p)))))
      (else (local.get $q))))
  {helpers}
  (elem (table $t) (i32.const 0) func $h0 $h1 $h2)
  {start}
  (func (export "on_init") {LOCALS} {})
  (func (export "on_tick") {LOCALS} {})
  (func (export "on_switch_edge") (param $id i32) (param $closed i32) {LOCALS}
    (local.set $a (local.get $id)) {}))"#,
            body(&self.init, true),
            body(&self.tick, true),
            body(&self.edge, true),
        )
    }

    fn calls(&self) -> Vec<Call> {
        let mut v = vec![("on_init".to_owned(), vec![])];
        for (k, (id, closed)) in self.edges.iter().enumerate() {
            v.push(("on_tick".into(), vec![]));
            v.push((
                "on_switch_edge".into(),
                vec![
                    Val::I32(i32::from(*id) + k as i32),
                    Val::I32(i32::from(*closed)),
                ],
            ));
        }
        v
    }

    /// Statement lists a call index runs (0 = init; odd = tick; even =
    /// edge; `usize::MAX` = start).
    fn stmts_of(&self, k: usize) -> &[Stmt] {
        match k {
            usize::MAX => self.start.as_deref().unwrap_or(&[]),
            0 => &self.init,
            k if k % 2 == 1 => &self.tick,
            _ => &self.edge,
        }
    }

    /// Deepest recursion a call can request.
    fn max_depth(&self, k: usize) -> Option<u32> {
        self.stmts_of(k)
            .iter()
            .filter(|s| s.0 % KINDS == 15)
            .map(|s| depth_of(s.1))
            .max()
    }
}

fn stmt_strategy() -> impl Strategy<Value = Stmt> {
    (0u8..KINDS, any::<u32>(), any::<u32>(), any::<u32>())
}

fn program_strategy() -> impl Strategy<Value = Program> {
    (
        prop::collection::vec(stmt_strategy(), 0..12),
        prop::collection::vec(stmt_strategy(), 0..12),
        prop::collection::vec(stmt_strategy(), 0..12),
        [
            prop::collection::vec(stmt_strategy(), 0..5),
            prop::collection::vec(stmt_strategy(), 0..5),
            prop::collection::vec(stmt_strategy(), 0..5),
        ],
        prop::option::weighted(0.3, prop::collection::vec(stmt_strategy(), 0..6)),
        (any::<u8>(), any::<u8>(), any::<bool>()),
        prop::collection::vec((0u16..300, any::<bool>()), 3..6),
    )
        .prop_map(
            |(init, tick, edge, helpers, start, (memory, table, data), edges)| Program {
                init,
                tick,
                edge,
                helpers,
                start,
                memory,
                table,
                data,
                edges,
            },
        )
}

/// Index of `$rec` among the defined functions.
const REC: usize = 0;

fn run_program(p: &Program, seed: u64) -> Stats {
    let bin = wat(&p.wat());
    let depth_ok = |out: &Instrumented, k: usize| {
        // Legitimate only if the call recurses so deep that `$rec` frames
        // alone exceed the limit, given every other function a frame.
        let w = &out.frame_weights;
        let others: u32 = w
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != REC)
            .map(|(_, x)| x)
            .sum();
        p.max_depth(k).is_some_and(|d| {
            u64::from(d + 1) * u64::from(w[REC]) + u64::from(others) > u64::from(DEPTH_LIMIT_BYTES)
        })
    };
    differential(
        &bin,
        seed,
        BUDGET,
        &|_| p.calls(),
        &depth_ok,
        "structured program",
    )
}

/// Fixed-seed structured programs (shared by the proptest and the totals
/// test).
fn fixed_programs(n: u64) -> Vec<Program> {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::{RngAlgorithm, TestRng, TestRunner};
    let mut runner = TestRunner::new_with_rng(
        proptest::test_runner::Config::default(),
        TestRng::from_seed(RngAlgorithm::ChaCha, &[0x72; 32]),
    );
    let s = program_strategy();
    (0..n)
        .map(|_| s.new_tree(&mut runner).expect("tree").current())
        .collect()
}

/// REQ-WEB-006, SPEC §3.4, D10 (issue #172 acceptance): over fixed-seed
/// structured programs, every callback's outcome class, fuel, host-call
/// queue, RNG and memory digests are equal between wasmtime on the original
/// and on the instrumented module, except at the stack kill point
/// (≤ 5 % of callbacks); ≥ 80 % of programs are accepted and run, and the
/// run covers completion, fuel exhaustion and traps.
#[test]
fn structured_programs_equal_native_req_web_006() {
    let mut st = Stats::default();
    for (i, p) in fixed_programs(400).iter().enumerate() {
        let s = run_program(p, 0x172 + i as u64);
        st.merge(&s);
    }
    check_rates(&st, 0.8, "structured programs (fixed seeds)");
    for class in ["ok", "exhausted"] {
        assert!(
            st.classes.contains(class),
            "no {class} outcome: {:?}",
            st.classes
        );
    }
    assert!(
        st.classes.iter().any(|c| c.starts_with("trap")),
        "no trap outcome: {:?}",
        st.classes
    );
    assert!(st.starts > 10, "too few start functions compared: {st:?}");
}

/// REQ-WEB-006, SPEC §3.4 (the documented stack kill point): recursion
/// whose weighted frames exceed 256 KiB but fit native wasmtime's stack
/// completes natively and traps with `WHY_DEPTH` instrumented; recursion
/// beyond the native stack is killed on both; those callbacks are the only
/// exclusions and everything around them compares equal.
#[test]
fn stack_kill_point_is_the_only_exclusion_req_web_006() {
    let bin = wat(&m(
        "(func $rec (param $n i32) (param $v i32) (result i32) (local $p i32) (local $q i32)
           (local.set $p (i32.load (i32.const 4)))
           (local.set $q (i32.mul (local.get $v) (i32.const 3)))
           (if (result i32) (local.get $n)
             (then (i32.add (local.get $p)
               (call $rec (i32.sub (local.get $n) (i32.const 1))
                          (i32.add (local.get $q) (local.get $p)))))
             (else (local.get $q))))",
        "(i32.store (i32.const 4) (i32.const 1))",
        "(call $set_score (i32.const 2) (call $tick))",
        "(call $set_score (i32.const 1)
           (i64.extend_i32_s (call $rec (local.get $id) (local.get $closed))))",
    ));
    let out = instrumented(&bin).expect("instrument");
    // $rec is the first defined function.
    let w = u64::from(out.frame_weights[0]);
    let limit = u64::from(DEPTH_LIMIT_BYTES);
    let over = (limit / w + 2) as i32; // first depth over the weighted limit
    let edge = |n: i32| ("on_switch_edge".to_owned(), vec![Val::I32(n), Val::I32(1)]);
    let calls = vec![
        ("on_init".to_owned(), vec![]),
        edge(10),
        edge(over),
        ("on_tick".into(), vec![]),
        edge(over - 40),
        edge(60_000),
        ("on_tick".into(), vec![]),
    ];
    // Native: `over` fits the real stack; 60 000 does not.
    let mut nat = Runner::native(&bin, 3).expect("native");
    assert!(matches!(
        nat.call("on_switch_edge", &[Val::I32(over), Val::I32(1)], BUDGET),
        Outcome::Ok(_)
    ));
    let st = differential(
        &bin,
        3,
        BUDGET,
        &|_| calls.clone(),
        &|o: &Instrumented, k: usize| {
            let d = [0, 10, over, 0, over - 40, 60_000, 0][k] as u64;
            (d + 1) * u64::from(o.frame_weights[0]) > limit - 4 * 1024
        },
        "recursion kill point",
    );
    assert_eq!(
        (
            st.compared,
            st.excluded,
            st.depth_traps,
            st.native_overflows
        ),
        (5, 2, 2, 1),
        "{st:?}"
    );
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 192,
        failure_persistence: Some(Box::new(
            proptest::test_runner::FileFailurePersistence::WithSource("proptest-regressions"),
        )),
        ..ProptestConfig::default()
    })]

    /// REQ-WEB-006 (property): any structured program behaves identically
    /// on both sides except at the stack kill point.
    #[test]
    fn structured_program_property_req_web_006(p in program_strategy(), seed in any::<u64>()) {
        let st = run_program(&p, seed);
        prop_assert_eq!(st.accepted, 1, "instrument rejected a structured program:\n{}", p.wat());
    }
}

// ---------------------------------------------------------------------------
// (b) wasm-smith modules within the D25 limits.

/// wasm-smith configuration within the D25 limits and the engine feature
/// set. Its `available_imports` / `exports` options need wasm-smith's
/// `wasmparser` feature, which the workspace does not enable, so imports
/// are arbitrary (function imports get a logging host stub; modules with
/// other imports are filtered) and every item is exported (the harness
/// calls the exported functions).
fn smith_config(imports: bool, reference_types: bool) -> wasm_smith::Config {
    wasm_smith::Config {
        export_everything: true,
        allow_start_export: true,
        allow_floats: true,
        canonicalize_nans: false,
        disallow_traps: false,
        // Engine feature set: WASM1 + saturating float-to-int + sign
        // extension + multi-value + bulk memory + reference types.
        bulk_memory_enabled: true,
        multi_value_enabled: true,
        reference_types_enabled: reference_types,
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
        // D25 limits (module ≤ 1 MiB, ≤ 2 048 functions, ≤ 1 000 globals,
        // ≤ 256 types, ≤ 64 imports, ≤ 256 exports, nesting ≤ 512, ...),
        // kept small for a bounded run.
        min_funcs: 3,
        max_funcs: 12,
        max_imports: if imports { 6 } else { 0 },
        max_exports: 40,
        max_globals: 12,
        max_types: 24,
        max_instructions: 120,
        max_nesting_depth: 12,
        max_memories: 1,
        max_memory32_bytes: 2 << 20,
        max_tables: 2,
        max_table_elements: 200,
        max_data_segments: 4,
        max_element_segments: 4,
        max_elements: 24,
        max_values: 8,
        max_type_size: 64,
        ..wasm_smith::Config::default()
    }
}

/// True when `bin` uses `externref` anywhere or imports anything but
/// functions (both outside the brief's module set).
fn uses_externref(bin: &[u8]) -> bool {
    let ext = |r: RefType| {
        matches!(
            r.heap_type(),
            HeapType::Abstract {
                ty: wasmparser::AbstractHeapType::Extern,
                ..
            }
        )
    };
    let vt = |t: PValType| matches!(t, PValType::Ref(r) if ext(r));
    for p in Parser::new(0).parse_all(bin) {
        let Ok(p) = p else { return true };
        match p {
            Payload::TypeSection(r) => {
                for t in r.into_iter_err_on_gc_types().flatten() {
                    if t.params().iter().chain(t.results()).any(|&t| vt(t)) {
                        return true;
                    }
                }
            }
            Payload::ImportSection(r) => {
                for i in r.into_imports().flatten() {
                    if !matches!(i.ty, TypeRef::Func(_)) {
                        return true;
                    }
                }
            }
            Payload::TableSection(r) => {
                if r.into_iter().flatten().any(|t| ext(t.ty.element_type)) {
                    return true;
                }
            }
            Payload::GlobalSection(r) => {
                if r.into_iter().flatten().any(|g| vt(g.ty.content_type)) {
                    return true;
                }
            }
            Payload::ElementSection(r) => {
                for e in r.into_iter().flatten() {
                    if let ElementItems::Expressions(t, _) = e.items
                        && ext(t)
                    {
                        return true;
                    }
                }
            }
            Payload::CodeSectionEntry(b) => {
                if let Ok(l) = b.get_locals_reader()
                    && l.into_iter().flatten().any(|(_, t)| vt(t))
                {
                    return true;
                }
                let Ok(ops) = b.get_operators_reader() else {
                    return true;
                };
                for op in ops.into_iter() {
                    let Ok(op) = op else { return true };
                    let bad = match op {
                        Operator::RefNull { hty } => {
                            matches!(
                                hty,
                                HeapType::Abstract {
                                    ty: wasmparser::AbstractHeapType::Extern,
                                    ..
                                }
                            )
                        }
                        Operator::TypedSelect { ty } => vt(ty),
                        Operator::Block { blockty }
                        | Operator::Loop { blockty }
                        | Operator::If { blockty } => {
                            matches!(blockty, BlockType::Type(t) if vt(t))
                        }
                        _ => false,
                    };
                    if bad {
                        return true;
                    }
                }
            }
            _ => {}
        }
    }
    false
}

/// Function-call cycles: true when some defined function can reach itself
/// through direct calls, `call_indirect` (to any function placed in a table
/// or referenced by `ref.func`) or the start function.
fn has_call_cycle(bin: &[u8]) -> bool {
    let mut imported = 0u32;
    let mut bodies: Vec<(Vec<u32>, bool)> = Vec::new();
    let mut indirect_targets = BTreeSet::new();
    for p in Parser::new(0).parse_all(bin).flatten() {
        match p {
            Payload::ImportSection(r) => {
                imported += r
                    .into_imports()
                    .flatten()
                    .filter(|i| matches!(i.ty, TypeRef::Func(_)))
                    .count() as u32;
            }
            Payload::ElementSection(r) => {
                for e in r.into_iter().flatten() {
                    if let ElementItems::Functions(f) = e.items {
                        indirect_targets.extend(f.into_iter().flatten());
                    } else {
                        // Expressions may hold ref.func: be conservative.
                        return true;
                    }
                }
            }
            Payload::CodeSectionEntry(b) => {
                let mut callees = Vec::new();
                let mut indirect = false;
                if let Ok(ops) = b.get_operators_reader() {
                    for op in ops.into_iter().flatten() {
                        match op {
                            Operator::Call { function_index } => callees.push(function_index),
                            Operator::CallIndirect { .. } | Operator::CallRef { .. } => {
                                indirect = true
                            }
                            Operator::RefFunc { function_index } => {
                                indirect_targets.insert(function_index);
                            }
                            _ => {}
                        }
                    }
                }
                bodies.push((callees, indirect));
            }
            _ => {}
        }
    }
    let n = bodies.len();
    let edges = |f: usize| -> Vec<usize> {
        let (direct, ind) = &bodies[f];
        let mut v: Vec<usize> = direct
            .iter()
            .filter(|&&c| c >= imported)
            .map(|&c| (c - imported) as usize)
            .collect();
        if *ind {
            v.extend(
                indirect_targets
                    .iter()
                    .filter(|&&c| c >= imported)
                    .map(|&c| (c - imported) as usize),
            );
        }
        v.retain(|&x| x < n);
        v
    };
    // Reachability from each node back to itself.
    (0..n).any(|s| {
        let mut seen = vec![false; n];
        let mut stack = edges(s);
        while let Some(x) = stack.pop() {
            if x == s {
                return true;
            }
            if !seen[x] {
                seen[x] = true;
                stack.extend(edges(x));
            }
        }
        false
    })
}

/// The callbacks for a wasm-smith module, from the native instance: the
/// production ABI three rounds over when it has those exports (seeded
/// switch ids), else every exported function (in export order) with seeded
/// arguments, three rounds.
fn smith_calls(r: &mut Runner, rng: &mut Pcg32) -> Vec<Call> {
    let Some(inst) = r.inst else {
        return Vec::new();
    };
    let funcs: Vec<(String, wasmtime::FuncType)> = inst
        .exports(&mut r.store)
        .map(|e| (e.name().to_owned(), e.into_extern()))
        .collect::<Vec<_>>()
        .into_iter()
        .filter_map(|(n, e)| e.into_func().map(|f| (n, f)))
        .map(|(n, f)| (n, f.ty(&r.store)))
        .collect();
    let mut v = Vec::new();
    for _ in 0..3 {
        for (name, ty) in &funcs {
            if name == "on_switch_edge" {
                v.push((
                    name.clone(),
                    vec![
                        Val::I32((rng.next_u32() % 300) as i32),
                        Val::I32((rng.next_u32() & 1) as i32),
                    ],
                ));
            } else {
                v.push((name.clone(), seeded_args(ty.params(), rng)));
            }
        }
    }
    v
}

/// Generates and runs one wasm-smith module from `bytes`; `None` when
/// wasm-smith cannot build a module from the input.
fn run_smith(bytes: &[u8], seed: u64) -> Option<Stats> {
    let bin = smith_module(bytes)?;
    if uses_externref(&bin) {
        // Generated, but outside the brief's feature set: counts against
        // the acceptance rate.
        return Some(Stats {
            generated: 1,
            rejected: 1,
            ..Stats::default()
        });
    }
    let cyclic = has_call_cycle(&bin);
    let what = format!("wasm-smith module (seed {seed:#x}, {} bytes)", bin.len());
    let calls = |r: &mut Runner| smith_calls(r, &mut Pcg32::seed_from_u64(seed));
    Some(differential(
        &bin,
        seed,
        SMITH_BUDGET,
        &calls,
        &|_, _| cyclic,
        &what,
    ))
}

/// The wasm-smith module for `bytes`: the first configuration in the chain
/// (imports + reference types, then without imports, then without
/// reference types) whose module stays inside the brief's set (function
/// imports only, no externref); the last candidate otherwise.
fn smith_module(bytes: &[u8]) -> Option<Vec<u8>> {
    let mut last = None;
    for (imports, refs) in [(true, true), (false, true), (true, false), (false, false)] {
        let mut u = arbitrary::Unstructured::new(bytes);
        let Ok(m) = wasm_smith::Module::new(smith_config(imports, refs), &mut u) else {
            continue;
        };
        let bin = m.to_bytes();
        validate(&bin).unwrap_or_else(|e| panic!("wasm-smith produced an invalid module: {e}"));
        if !uses_externref(&bin) {
            return Some(bin);
        }
        last = Some(bin);
    }
    last
}

/// Per-callback fuel for wasm-smith modules. Random modules recurse without
/// bound in about one callback in eight; with the production budget
/// (100 000) the weighted depth counter (or the native stack) ends those
/// first, so the stack kill point would hide 10-13 % of all callbacks. With
/// 2 000 fuel most of them end by fuel exhaustion, which is compared
/// exactly (DECISIONS "#172 KP-078 (tester) — differential harness").
const SMITH_BUDGET: u64 = 2_000;

fn seeded_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut r = Pcg32::seed_from_u64(seed);
    (0..len).map(|_| r.next_u32() as u8).collect()
}

/// REQ-WEB-006, SPEC §3.4, D10 (issue #172 acceptance): fixed-seed
/// wasm-smith modules within the D25 limits behave identically on wasmtime
/// original vs instrumented (outcome class, fuel, queue, RNG and memory
/// digests), except at the stack kill point; ≥ 50 % of generated modules are
/// accepted and run.
#[test]
fn wasm_smith_modules_equal_native_req_web_006() {
    let mut st = Stats::default();
    let mut filtered = 0u64;
    for seed in 0..600u64 {
        let len = 2_048 + (seed as usize * 397) % 12_000;
        match run_smith(&seeded_bytes(seed ^ 0x5a17, len), seed) {
            Some(s) => st.merge(&s),
            None => filtered += 1,
        }
    }
    eprintln!("wasm-smith: {filtered} inputs wasm-smith could not build a module from");
    check_rates(&st, 0.5, "wasm-smith modules (fixed seeds)");
    assert!(st.accepted >= 300, "too few wasm-smith modules ran: {st:?}");
    assert!(
        st.compared >= 2_500,
        "too few wasm-smith callbacks compared: {st:?}"
    );
    assert!(st.classes.contains("ok"), "{:?}", st.classes);
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        failure_persistence: Some(Box::new(
            proptest::test_runner::FileFailurePersistence::WithSource("proptest-regressions"),
        )),
        ..ProptestConfig::default()
    })]

    /// REQ-WEB-006 (property): wasm-smith modules from arbitrary input
    /// bytes behave identically on both sides except at the stack kill
    /// point.
    #[test]
    fn wasm_smith_property_req_web_006(
        bytes in prop::collection::vec(any::<u8>(), 1_024..12_000),
        seed in any::<u64>(),
    ) {
        let _ = run_smith(&bytes, seed);
    }
}

// ---------------------------------------------------------------------------
// Memory and table caps (S4-2).

/// `on_init` grows memory one page at a time until `memory.grow` fails,
/// reporting every result, then a large run-time delta, then uses the last
/// bytes of the first 2 MiB.
fn memory_grow_module(decl: &str) -> Vec<u8> {
    wat(&format!(
        r#"(module {IMPORTS}
  (memory (export "memory") {decl})
  (func (export "on_init") (local $r i32) (local $n i32)
    (loop $l
      (local.set $r (memory.grow (i32.const 1)))
      (call $set_score (i32.const 1) (i64.extend_i32_s (local.get $r)))
      (local.set $n (i32.add (local.get $n) (i32.const 1)))
      (br_if $l (i32.and (i32.ne (local.get $r) (i32.const -1)) (i32.lt_u (local.get $n) (i32.const 200)))))
    (local.set $n (i32.const 40))
    (call $set_score (i32.const 2) (i64.extend_i32_s (memory.grow (local.get $n))))
    (call $set_score (i32.const 3) (i64.extend_i32_s (memory.grow (i32.const 0))))
    (call $set_score (i32.const 4) (i64.extend_i32_u (memory.size)))
    (i64.store (i32.const 2097144) (i64.const 0x0102030405060708))
    (call $set_score (i32.const 5) (i64.load (i32.const 2097144))))
  (func (export "on_tick") (drop (i32.load (i32.const 2097152))))
  (func (export "on_switch_edge") (param i32 i32)))"#
    ))
}

/// S4-2, SPEC §3.4 (memory cap): `memory.grow` returns -1 beyond 32 pages
/// on both the original with `StoreLimits` and the instrumented module
/// (with and without a host limiter), the first 2 MiB are usable, and an
/// access past them traps alike.
#[test]
fn memory_grow_stops_at_32_pages_s4_2() {
    for decl in ["1", "1 100", "1 65536", "3 40"] {
        let bin = memory_grow_module(decl);
        let mut nat = Runner::native(&bin, 1).expect("native");
        let out = instrumented(&bin).expect("instrument");
        let mut want = Vec::new();
        let start: i64 = decl.split(' ').next().unwrap().parse().unwrap();
        for p in start..32 {
            want.push(p);
        }
        want.extend([-1, -1, 32, 32, 0x0102_0304_0506_0708]);
        assert!(matches!(nat.call("on_init", &[], BUDGET), Outcome::Ok(_)));
        let nat_log = scores(&nat.take_log());
        assert_eq!(nat_log, want, "native reference, (memory {decl})");
        for limits in [true, false] {
            let mut ins = Runner::from_instrumented_opts(&out, 1, false, limits).expect("ins");
            let o = ins.call("on_init", &[], BUDGET);
            assert!(
                matches!(o, Outcome::Ok(_)),
                "(memory {decl}) limits {limits}: {o:?}"
            );
            assert_eq!(
                scores(&ins.take_log()),
                want,
                "S4-2 (memory {decl}), host limiter {limits}: memory.grow results"
            );
            let o = ins.call("on_tick", &[], BUDGET);
            assert_eq!(
                o,
                Outcome::Trap("MemoryOutOfBounds".into()),
                "(memory {decl}) limits {limits}"
            );
        }
        assert_eq!(
            nat.call("on_tick", &[], BUDGET),
            Outcome::Trap("MemoryOutOfBounds".into())
        );
    }
}

/// S4-2, D25: a module whose declared initial memory exceeds 32 pages is
/// rejected by `instrument`.
#[test]
fn initial_memory_over_cap_is_rejected_s4_2() {
    for decl in ["33", "33 40", "64"] {
        let bin = wat(&m_with_memory(decl));
        assert!(
            instrument(&bin, &Config::engine(BUDGET)).is_err(),
            "S4-2: (memory {decl}) must be rejected"
        );
    }
    // 32 pages exactly is accepted.
    let bin = wat(&m_with_memory("32"));
    assert!(instrument(&bin, &Config::engine(BUDGET)).is_ok());
}

fn m_with_memory(decl: &str) -> String {
    format!(
        r#"(module {IMPORTS} (memory (export "memory") {decl})
  (func (export "on_init")) (func (export "on_tick"))
  (func (export "on_switch_edge") (param i32 i32)))"#
    )
}

/// S4-2 (table cap): `table.grow` returns -1 past 65 536 elements, equal to
/// native with `StoreLimits`, and also without a host limiter.
#[test]
fn table_grow_stops_at_65536_elements_s4_2() {
    for decl in [
        "1 funcref",
        "1 100000 funcref",
        "1 65536 funcref",
        "10 70000 funcref",
    ] {
        let bin = wat(&format!(
            r#"(module {IMPORTS}
  (memory (export "memory") 1)
  (table $t {decl})
  (func (export "on_init")
    (call $set_score (i32.const 1) (i64.extend_i32_s (table.grow $t (ref.null func) (i32.const 70000))))
    (call $set_score (i32.const 2) (i64.extend_i32_s
      (table.grow $t (ref.null func) (i32.sub (i32.const 65536) (table.size $t)))))
    (call $set_score (i32.const 3) (i64.extend_i32_u (table.size $t)))
    (call $set_score (i32.const 4) (i64.extend_i32_s (table.grow $t (ref.null func) (i32.const 1))))
    (call $set_score (i32.const 5) (i64.extend_i32_s (table.grow $t (ref.null func) (i32.const 0)))))
  (func (export "on_tick"))
  (func (export "on_switch_edge") (param i32 i32)))"#
        ));
        let initial: i64 = decl.split(' ').next().unwrap().parse().unwrap();
        let want = vec![-1, initial, 65_536, -1, 65_536];
        let mut nat = Runner::native(&bin, 1).expect("native");
        assert!(matches!(nat.call("on_init", &[], BUDGET), Outcome::Ok(_)));
        assert_eq!(scores(&nat.take_log()), want, "native (table {decl})");
        let out = instrumented(&bin).expect("instrument");
        for limits in [true, false] {
            let mut ins = Runner::from_instrumented_opts(&out, 1, false, limits).expect("ins");
            let o = ins.call("on_init", &[], BUDGET);
            assert!(matches!(o, Outcome::Ok(_)), "{o:?}");
            assert_eq!(
                scores(&ins.take_log()),
                want,
                "S4-2 (table {decl}), host limiter {limits}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Start function (S4-4).

fn start_module(start_body: &str) -> Vec<u8> {
    wat(&format!(
        r#"(module {IMPORTS}
  (memory (export "memory") 1)
  (data (i32.const 0) "lamp_1")
  (global $g (export "g") (mut i32) (i32.const 0))
  (func $st (local $i i32) {start_body})
  (start $st)
  (func (export "on_init") (call $set_score (i32.const 1) (i64.extend_i32_s (global.get $g))))
  (func (export "on_tick"))
  (func (export "on_switch_edge") (param i32 i32)))"#
    ))
}

/// S4-4, REQ-WEB-006: the start section is removed and the start function
/// exported (`Names.start`); run after instantiation with `budget - 1` fuel
/// it has the same outcome and fuel use as native instantiation with the
/// budget; a start that exhausts fuel leaves `why == WHY_FUEL`; a module
/// without a start gives `Names.start == None`.
#[test]
fn start_function_is_exported_and_metered_like_native_s4_4() {
    let cases = [
        ("quick", "(global.set $g (i32.const 7))".to_owned(), "ok"),
        (
            "counted loop",
            "(loop $l (local.set $i (i32.add (local.get $i) (i32.const 1)))
               (br_if $l (i32.lt_u (local.get $i) (i32.const 500))))
             (global.set $g (local.get $i))"
                .to_owned(),
            "ok",
        ),
        (
            "id_of",
            "(global.set $g (call $id_of (i32.const 1) (i32.const 0) (i32.const 6)))".to_owned(),
            "ok",
        ),
        ("infinite loop", "(loop $l (br $l))".to_owned(), "exhausted"),
        (
            "id_of loop",
            "(loop $l (drop (call $id_of (i32.const 0) (i32.const 0) (i32.const 60000))) (br $l))"
                .to_owned(),
            "exhausted",
        ),
        (
            "trap",
            "unreachable".to_owned(),
            "trap UnreachableCodeReached",
        ),
    ];
    for (name, body, class) in cases {
        let bin = start_module(&body);
        let out = instrumented(&bin).expect("instrument");
        assert!(!has_start(&out.bytes), "{name}: start section kept");
        let export = out.names.start.clone().expect("Names.start");
        let exported_funcs: Vec<String> = Parser::new(0)
            .parse_all(&out.bytes)
            .flatten()
            .filter_map(|p| match p {
                Payload::ExportSection(r) => Some(r),
                _ => None,
            })
            .flat_map(|r| {
                r.into_iter()
                    .flatten()
                    .filter(|e| e.kind == ExternalKind::Func)
                    .map(|e| e.name.to_owned())
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(
            exported_funcs.contains(&export),
            "{name}: {export} not exported"
        );
        let nat = Runner::native(&bin, 1).expect("native");
        let mut ins = Runner::from_instrumented(&out, 1, false).expect("instrumented");
        let (a, b) = (nat.start.clone().unwrap(), ins.start.clone().unwrap());
        assert_eq!(a.class(), class, "{name}: native start outcome {a:?}");
        assert!(
            same(&a, &b),
            "S4-4 {name}: native {a:?} vs instrumented {b:?}"
        );
        assert_eq!(
            ins.start_fuel,
            Some(BUDGET as i64 - 1),
            "S4-4 {name}: start fuel"
        );
        if class == "exhausted" {
            assert_eq!(
                ins.why(),
                WHY_FUEL,
                "S4-4 {name}: why after an exhausted start"
            );
        }
        if class == "ok" {
            let mut nat = nat;
            assert_eq!(nat.call("on_init", &[], BUDGET).class(), "ok");
            assert_eq!(ins.call("on_init", &[], BUDGET).class(), "ok");
            assert_eq!(nat.take_log(), ins.take_log(), "{name}: state after start");
        }
    }
    // No start function: None.
    let bin = wat(&m_with_memory("1"));
    assert_eq!(instrumented(&bin).expect("instrument").names.start, None);
}

/// S4-4: with a smaller budget (`Config::engine(1000)`), the start export
/// starts with 999 fuel, and fuel used matches native wasmtime instantiation
/// under 1 000.
#[test]
fn start_fuel_is_budget_minus_one_s4_4() {
    let bin = start_module(
        "(loop $l (local.set $i (i32.add (local.get $i) (i32.const 1)))
           (br_if $l (i32.lt_u (local.get $i) (i32.const 40))))",
    );
    let out = instrument(&bin, &Config::engine(1_000)).expect("instrument");
    let mut ins = Runner::from_instrumented(&out, 1, false).expect("instrumented");
    assert_eq!(ins.start_fuel, Some(999));
    let nat = Runner::native_with(&bin, 1, true, 1_000).expect("native");
    let (a, b) = (nat.start.clone().unwrap(), ins.start.clone().unwrap());
    assert!(matches!(a, Outcome::Ok(_)), "{a:?}");
    assert_eq!(b, a, "S4-4: start fuel used");
    assert_eq!(ins.why(), 0, "S4-4: why after a completed start");
}

// ---------------------------------------------------------------------------
// Renaming.

/// Renaming: original exports that take every instrumentation-like name
/// (and `_1` variants) still instrument; the instrumentation's names are
/// distinct and collide with no original export; the original exports keep
/// their kinds and still work, equal to native.
#[test]
fn instrumentation_names_avoid_original_exports() {
    let base = [
        "__khz_fuel",
        "__khz_why",
        "__khz_depth",
        "__khz_begin",
        "__khz_get_fuel",
        "__khz_set_fuel",
        "__khz_get_why",
        "__khz_start",
    ];
    for variant in 0..3 {
        let mut names: Vec<String> = base.iter().map(|s| s.to_string()).collect();
        if variant >= 1 {
            names.extend(base.iter().map(|s| format!("{s}_1")));
        }
        if variant == 2 {
            names.extend(base.iter().map(|s| format!("{s}_2")));
            names.extend(["fuel", "why", "depth", "begin", "start"].map(String::from));
        }
        // Alternate kinds: function, global, memory, table.
        let mut items = String::new();
        let mut expect = Vec::new();
        for (i, n) in names.iter().enumerate() {
            let kind = match i % 4 {
                0 => {
                    let _ = write!(
                        items,
                        r#"(export "{n}" (func $f{i})) (func $f{i} (result i32) (i32.const {i}))"#
                    );
                    ExternalKind::Func
                }
                1 => {
                    let _ = write!(
                        items,
                        r#"(global $g{i} (export "{n}") (mut i64) (i64.const {i}))"#
                    );
                    ExternalKind::Global
                }
                2 => {
                    let _ = write!(items, r#"(export "{n}" (memory 0))"#);
                    ExternalKind::Memory
                }
                _ => {
                    let _ = write!(items, r#"(export "{n}" (table 0))"#);
                    ExternalKind::Table
                }
            };
            expect.push((n.clone(), kind));
        }
        let bin = wat(&format!(
            r#"(module {IMPORTS}
  (memory (export "memory") 1)
  (table 4 funcref)
  (global $c (mut i32) (i32.const 0))
  {items}
  (func $st (global.set $c (i32.const 9)))
  (start $st)
  (func (export "on_init") (call $set_score (i32.const 1) (i64.extend_i32_s (global.get $c))))
  (func (export "on_tick") (loop $l (br $l)))
  (func (export "on_switch_edge") (param i32 i32)))"#
        ));
        let out = instrumented(&bin).unwrap_or_else(|e| panic!("variant {variant}: {e}"));
        let n = &out.names;
        let inst_names = [
            n.fuel.clone(),
            n.why.clone(),
            n.depth.clone(),
            n.begin.clone(),
            n.get_fuel.clone(),
            n.set_fuel.clone(),
            n.get_why.clone(),
            n.start.clone().expect("start"),
        ];
        let distinct: BTreeSet<&String> = inst_names.iter().collect();
        assert_eq!(
            distinct.len(),
            inst_names.len(),
            "names not distinct: {inst_names:?}"
        );
        let originals: BTreeSet<String> = expect
            .iter()
            .map(|e| e.0.clone())
            .chain(["memory", "on_init", "on_tick", "on_switch_edge"].map(String::from))
            .collect();
        for x in &inst_names {
            assert!(
                !originals.contains(x),
                "variant {variant}: instrumentation name {x:?} collides"
            );
        }
        // Every original export kept with its kind.
        let mut kinds = Vec::new();
        for p in Parser::new(0).parse_all(&out.bytes).flatten() {
            if let Payload::ExportSection(r) = p {
                for e in r.into_iter().flatten() {
                    kinds.push((e.name.to_owned(), e.kind));
                }
            }
        }
        for (name, kind) in &expect {
            assert!(
                kinds.contains(&(name.clone(), *kind)),
                "variant {variant}: export {name:?} lost or changed kind"
            );
        }
        // They still work, equal to native.
        let mut nat = Runner::native(&bin, 1).expect("native");
        let mut ins = Runner::from_instrumented(&out, 1, false).expect("instrumented");
        for (name, kind) in &expect {
            match kind {
                ExternalKind::Func => {
                    let a = nat.call(name, &[], BUDGET);
                    let b = ins.call(name, &[], BUDGET);
                    assert_eq!(b, a, "{name}");
                    let f = ins.func(name).expect("func");
                    let mut r = [Val::I32(0)];
                    f.call(&mut ins.store, &[], &mut r).expect("call");
                    let i = expect.iter().position(|e| &e.0 == name).unwrap() as i32;
                    assert_eq!(r[0].unwrap_i32(), i, "{name} result");
                }
                ExternalKind::Global => {
                    assert_eq!(ins.global_i64(name), nat.global_i64(name), "{name}");
                }
                _ => {}
            }
        }
        assert_eq!(
            nat.call("on_init", &[], BUDGET),
            ins.call("on_init", &[], BUDGET)
        );
        assert_eq!(scores(&nat.take_log()), vec![9]);
        assert_eq!(scores(&ins.take_log()), vec![9]);
        assert_eq!(nat.call("on_tick", &[], BUDGET), Outcome::Exhausted);
        assert_eq!(ins.call("on_tick", &[], BUDGET), Outcome::Exhausted);
        assert_eq!(ins.why(), WHY_FUEL);
    }
}

// ---------------------------------------------------------------------------
// Validation and robustness.

/// SPEC §3.4 (issue #172 acceptance "every instrumented module validates
/// under the engine feature set"): the three production modules'
/// instrumented forms validate and instantiate in wasmtime, and run
/// `on_init` like the original.
#[test]
fn production_modules_validate_and_instantiate_spec_3_4() {
    for t in TABLES {
        let bin = production(t);
        let st = differential(
            &bin,
            1,
            BUDGET,
            &|_| vec![("on_init".into(), vec![]), ("on_tick".into(), vec![])],
            &|_, _| false,
            t,
        );
        assert_eq!((st.accepted, st.excluded), (1, 0), "{t}: {st:?}");
    }
}

/// Byte mutations of `base` driven by `ops`.
fn mutate(base: &[u8], ops: &[(u8, u32, u8)]) -> Vec<u8> {
    let mut v = base.to_vec();
    for &(k, at, b) in ops {
        if v.is_empty() {
            v.push(b);
            continue;
        }
        let i = at as usize % v.len();
        match k % 4 {
            0 => v[i] = b,
            1 => v[i] ^= 1 << (b % 8),
            2 => v.truncate(i.max(8)),
            _ => v.insert(i, b),
        }
    }
    v
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 256,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// R11, D25: `instrument` returns Ok or Err (never panics) on random
    /// bytes, on random bytes behind a valid header, and on mutated
    /// production and generated modules; whatever it accepts validates
    /// under the engine feature set.
    #[test]
    fn instrument_survives_random_and_mutated_bytes_r11(
        raw in prop::collection::vec(any::<u8>(), 0..2_048),
        ops in prop::collection::vec((any::<u8>(), any::<u32>(), any::<u8>()), 1..8),
        which in 0usize..5,
    ) {
        let mut header = b"\0asm\x01\0\0\0".to_vec();
        header.extend_from_slice(&raw);
        let input = match which {
            0 => raw.clone(),
            1 => header,
            2..=4 => mutate(&production(TABLES[which - 2]), &ops),
            _ => unreachable!(),
        };
        if let Ok(out) = instrument(&input, &Config::engine(BUDGET)) {
            prop_assert!(validate(&out.bytes).is_ok(), "accepted input instrumented to an invalid module");
        }
        let generated = mutate(&wat(&m_with_memory("1 4")), &ops);
        if let Ok(out) = instrument(&generated, &Config::engine(BUDGET)) {
            prop_assert!(validate(&out.bytes).is_ok());
        }
    }
}
