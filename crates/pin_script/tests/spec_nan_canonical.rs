//! #172 KP-078 spec tests: NaN canonicalisation in the instrumented module
//! (REQ-WEB-006, SPEC §3.4 sandbox "NaN canonicalisation on", SPEC §2.4
//! parity exceptions, spike A12, D10).
//!
//! Reference: native wasmtime with `cranelift_nan_canonicalization(true)`
//! (pin_script's production engine setting) running the ORIGINAL module.
//! Instrumented side: wasmtime with Cranelift NaN canonicalisation OFF (as
//! the browser engine would be) running `instrument(..)`'s output, so any
//! canonical NaN it returns comes from the rewrite. Values reach the host
//! through `set_score(slot, bits)` and are compared bit for bit.
//!
//! * the spike's 9 NaN cases: equal to native; arithmetic cases give the
//!   canonical patterns (f32 0x7fc00000, f64 0x7ff8000000000000); `neg` and
//!   the store/load round trip keep the payload;
//! * a sweep over add, sub, mul, div, min, max, sqrt, ceil, floor, trunc,
//!   nearest (f32 and f64), demote and promote, plus copysign, abs, neg and
//!   reinterpret, with NaN payload, signed zero, infinite, subnormal and
//!   ordinary operands from reinterpreted constants and from memory loads:
//!   every result is bit-identical to native, and every NaN an arithmetic
//!   operator returns is canonical.

mod spec_instr172_support;

use pin_script::wasm::instrument::{Config, instrument};
use spec_instr172_support::{BUDGET, IMPORTS, Outcome, Runner, scores, validate, wat};
use std::fmt::Write as _;

const CANON32: u32 = 0x7fc0_0000;
const CANON64: u64 = 0x7ff8_0000_0000_0000;

/// A module whose `on_init` runs `init` and `on_tick` runs `tick` (memory
/// 1 page with `data` at offset 0).
fn module(data: &[u8], init: &str, tick: &str) -> Vec<u8> {
    let mut d = String::new();
    for b in data {
        let _ = write!(d, "\\{b:02x}");
    }
    wat(&format!(
        r#"(module {IMPORTS}
  (memory (export "memory") 1)
  (data (i32.const 0) "{d}")
  (func (export "on_init") (local $i i32) (local $j i32) {init})
  (func (export "on_tick") (local $i i32) (local $j i32) {tick})
  (func (export "on_switch_edge") (param i32 i32)))"#
    ))
}

/// Scores of `export` on native wasmtime (canonicalisation `canon`) running
/// the original.
fn native_scores(bin: &[u8], export: &str, canon: bool) -> Vec<i64> {
    let mut r = Runner::native_with(bin, 1, canon, BUDGET).expect("native");
    let o = r.call(export, &[], BUDGET);
    assert!(matches!(o, Outcome::Ok(_)), "native {export}: {o:?}");
    scores(&r.take_log())
}

/// Scores of `export` on canonicalisation-OFF wasmtime running the
/// instrumented module (which must validate under the engine features).
fn instrumented_scores(bin: &[u8], export: &str) -> Vec<i64> {
    let out = instrument(bin, &Config::engine(BUDGET)).expect("instrument");
    validate(&out.bytes).unwrap_or_else(|e| panic!("instrumented module invalid: {e}"));
    let mut r = Runner::from_instrumented(&out, 1, false).expect("instantiate");
    let o = r.call(export, &[], BUDGET);
    assert!(matches!(o, Outcome::Ok(_)), "instrumented {export}: {o:?}");
    scores(&r.take_log())
}

fn f32_case(expr: &str) -> Vec<u8> {
    module(
        &[],
        &format!("(call $set_score (i32.const 1) (i64.extend_i32_u (i32.reinterpret_f32 {expr})))"),
        "",
    )
}

fn f64_case(expr: &str) -> Vec<u8> {
    module(
        &[],
        &format!("(call $set_score (i32.const 1) (i64.reinterpret_f64 {expr}))"),
        "",
    )
}

/// The spike's 9 NaN cases: (name, module, expected bits).
fn spike_cases() -> Vec<(&'static str, Vec<u8>, i64)> {
    let p32 = "(f32.reinterpret_i32 (i32.const 0x7fa00001))";
    vec![
        (
            "f32.div 0/0",
            f32_case("(f32.div (f32.const 0) (f32.const 0))"),
            CANON32.into(),
        ),
        (
            "f32.sqrt -1",
            f32_case("(f32.sqrt (f32.const -1))"),
            CANON32.into(),
        ),
        (
            "f32.add payload",
            f32_case(&format!("(f32.add {p32} (f32.const 1))")),
            CANON32.into(),
        ),
        (
            "f32.neg payload",
            f32_case(&format!("(f32.neg {p32})")),
            0xffa0_0001,
        ),
        (
            "f32.min payload",
            f32_case(&format!("(f32.min {p32} (f32.const 1))")),
            CANON32.into(),
        ),
        (
            "f32.demote_f64 payload",
            f32_case("(f32.demote_f64 (f64.reinterpret_i64 (i64.const 0x7ff4000000000001)))"),
            CANON32.into(),
        ),
        (
            "f64.promote_f32 payload",
            f64_case(&format!("(f64.promote_f32 {p32})")),
            CANON64 as i64,
        ),
        (
            "f64.div 0/0",
            f64_case("(f64.div (f64.const 0) (f64.const 0))"),
            CANON64 as i64,
        ),
        (
            "f32 store/load payload",
            f32_case(&format!(
                "(block (result f32) (f32.store (i32.const 8) {p32}) (f32.load (i32.const 8)))"
            )),
            0x7fa0_0001,
        ),
    ]
}

/// SPEC §3.4, §2.4, A12 (issue #172 acceptance "all 9 NaN cases return
/// canonical bits"): the instrumented module on a non-canonicalising engine
/// returns exactly native wasmtime's bits for the spike's 9 cases, which
/// are canonical for every arithmetic case and payload-preserving for `neg`
/// and the store/load round trip.
#[test]
fn spike_nan_cases_equal_native_canonical_bits_spec_3_4() {
    let mut raw_differs = 0;
    for (name, bin, want) in spike_cases() {
        let nat = native_scores(&bin, "on_init", true);
        let ins = instrumented_scores(&bin, "on_init");
        assert_eq!(nat, vec![want], "{name}: native reference bits");
        assert_eq!(
            ins, nat,
            "SPEC §3.4 {name}: instrumented {:#x?} != native {:#x?}",
            ins, nat
        );
        if native_scores(&bin, "on_init", false) != nat {
            raw_differs += 1;
        }
    }
    // The test discriminates: without canonicalisation this engine returns
    // other bits for some case, so the instrumented module's canonical
    // results come from the rewrite.
    assert!(
        raw_differs > 0,
        "no case differs without canonicalisation: the sweep would be vacuous"
    );
}

/// f32 operands: NaN payloads (quiet, signalling, both signs), signed
/// zeros, infinities, subnormals, extremes and ordinary values.
const F32S: [u32; 22] = [
    0x7fa0_0001,
    0xffa0_0001,
    0x7fc0_0000,
    0xffc0_0000,
    0x7fff_ffff,
    0x7f80_0001,
    0xff81_2345,
    0x7fc1_2345,
    0x0000_0000,
    0x8000_0000,
    0x7f80_0000,
    0xff80_0000,
    0x0000_0001,
    0x807f_ffff,
    0x3f80_0000,
    0xbfc0_0000,
    0x7f7f_ffff,
    0x4b00_0001,
    0x3f00_0000,
    0x3fc0_0000,
    0x4020_0000,
    0xc0b0_0000,
];

/// f64 operands, as [`F32S`].
const F64S: [u64; 22] = [
    0x7ff4_0000_0000_0001,
    0xfff4_0000_0000_0001,
    0x7ff8_0000_0000_0000,
    0xfff8_0000_0000_0000,
    0x7fff_ffff_ffff_ffff,
    0x7ff0_0000_0000_0001,
    0xfff1_2345_6789_abcd,
    0x7ff8_1234_5678_9abc,
    0x0000_0000_0000_0000,
    0x8000_0000_0000_0000,
    0x7ff0_0000_0000_0000,
    0xfff0_0000_0000_0000,
    0x0000_0000_0000_0001,
    0x800f_ffff_ffff_ffff,
    0x3ff0_0000_0000_0000,
    0xbff8_0000_0000_0000,
    0x7fef_ffff_ffff_ffff,
    0x4330_0000_0000_0001,
    0x3fe0_0000_0000_0000,
    0x3ff8_0000_0000_0000,
    0x4004_0000_0000_0000,
    0xc016_0000_0000_0000,
];

/// Operand type of a sweep operator.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Ty {
    F32,
    F64,
}

impl Ty {
    fn name(self) -> &'static str {
        match self {
            Ty::F32 => "f32",
            Ty::F64 => "f64",
        }
    }

    fn size(self) -> u32 {
        match self {
            Ty::F32 => 4,
            Ty::F64 => 8,
        }
    }

    fn inputs(self) -> Vec<u64> {
        match self {
            Ty::F32 => F32S.iter().map(|&b| u64::from(b)).collect(),
            Ty::F64 => F64S.to_vec(),
        }
    }

    fn data(self) -> Vec<u8> {
        match self {
            Ty::F32 => F32S.iter().flat_map(|b| b.to_le_bytes()).collect(),
            Ty::F64 => F64S.iter().flat_map(|b| b.to_le_bytes()).collect(),
        }
    }

    /// WAT: a constant of this type with `bits`, through reinterpret.
    fn konst(self, bits: u64) -> String {
        match self {
            Ty::F32 => format!("(f32.reinterpret_i32 (i32.const {}))", bits as u32 as i32),
            Ty::F64 => format!("(f64.reinterpret_i64 (i64.const {}))", bits as i64),
        }
    }

    /// WAT: the `k`-th operand loaded from memory (`k` an i32 expression).
    fn load(self, k: &str) -> String {
        format!(
            "({}.load (i32.mul {k} (i32.const {})))",
            self.name(),
            self.size()
        )
    }

    /// WAT: `expr` (of this type) as i64 bits for `set_score`.
    fn bits(self, expr: &str) -> String {
        match self {
            Ty::F32 => format!("(i64.extend_i32_u (i32.reinterpret_f32 {expr}))"),
            Ty::F64 => format!("(i64.reinterpret_f64 {expr})"),
        }
    }

    fn is_nan(self, bits: i64) -> bool {
        match self {
            Ty::F32 => f32::from_bits(bits as u32).is_nan(),
            Ty::F64 => f64::from_bits(bits as u64).is_nan(),
        }
    }

    fn canon(self) -> i64 {
        match self {
            Ty::F32 => CANON32.into(),
            Ty::F64 => CANON64 as i64,
        }
    }
}

/// One sweep operator: name, operand type, result type, arity, whether it
/// is arithmetic (a NaN result must be canonical).
struct Op {
    wat: String,
    input: Ty,
    output: Ty,
    arity: u8,
    arith: bool,
}

fn ops() -> Vec<Op> {
    let mut v = Vec::new();
    for ty in [Ty::F32, Ty::F64] {
        for (name, arity, arith) in [
            ("add", 2, true),
            ("sub", 2, true),
            ("mul", 2, true),
            ("div", 2, true),
            ("min", 2, true),
            ("max", 2, true),
            ("sqrt", 1, true),
            ("ceil", 1, true),
            ("floor", 1, true),
            ("trunc", 1, true),
            ("nearest", 1, true),
            ("copysign", 2, false),
            ("abs", 1, false),
            ("neg", 1, false),
        ] {
            v.push(Op {
                wat: format!("{}.{name}", ty.name()),
                input: ty,
                output: ty,
                arity,
                arith,
            });
        }
    }
    v.push(Op {
        wat: "f32.demote_f64".into(),
        input: Ty::F64,
        output: Ty::F32,
        arity: 1,
        arith: true,
    });
    v.push(Op {
        wat: "f64.promote_f32".into(),
        input: Ty::F32,
        output: Ty::F64,
        arity: 1,
        arith: true,
    });
    // reinterpret: the identity through a reinterpret pair.
    v.push(Op {
        wat: "reinterpret32".into(),
        input: Ty::F32,
        output: Ty::F32,
        arity: 1,
        arith: false,
    });
    v.push(Op {
        wat: "reinterpret64".into(),
        input: Ty::F64,
        output: Ty::F64,
        arity: 1,
        arith: false,
    });
    v
}

/// WAT applying `op` to `args`.
fn apply(op: &Op, args: &[String]) -> String {
    match op.wat.as_str() {
        "reinterpret32" => format!("(f32.reinterpret_i32 (i32.reinterpret_f32 {}))", args[0]),
        "reinterpret64" => format!("(f64.reinterpret_i64 (i64.reinterpret_f64 {}))", args[0]),
        w => format!("({w} {})", args.join(" ")),
    }
}

/// The sweep module for `op`: `on_init` applies it to every operand (pair)
/// written as reinterpreted constants, `on_tick` to every operand (pair)
/// loaded from memory; both report `set_score(index, result bits)`.
fn sweep_module(op: &Op) -> Vec<u8> {
    let ins = op.input.inputs();
    let n = ins.len() as u32;
    let mut init = String::new();
    let mut k = 0u32;
    if op.arity == 1 {
        for &a in &ins {
            let e = apply(op, &[op.input.konst(a)]);
            let _ = write!(
                init,
                "(call $set_score (i32.const {k}) {})",
                op.output.bits(&e)
            );
            k += 1;
        }
    } else {
        for &a in &ins {
            for &b in &ins {
                let e = apply(op, &[op.input.konst(a), op.input.konst(b)]);
                let _ = write!(
                    init,
                    "(call $set_score (i32.const {k}) {})",
                    op.output.bits(&e)
                );
                k += 1;
            }
        }
    }
    let tick = if op.arity == 1 {
        let e = apply(op, &[op.input.load("(local.get $i)")]);
        format!(
            "(loop $li
               (call $set_score (local.get $i) {})
               (local.set $i (i32.add (local.get $i) (i32.const 1)))
               (br_if $li (i32.lt_u (local.get $i) (i32.const {n}))))",
            op.output.bits(&e)
        )
    } else {
        let e = apply(
            op,
            &[
                op.input.load("(local.get $i)"),
                op.input.load("(local.get $j)"),
            ],
        );
        format!(
            "(loop $li
               (local.set $j (i32.const 0))
               (loop $lj
                 (call $set_score
                   (i32.add (i32.mul (local.get $i) (i32.const {n})) (local.get $j))
                   {})
                 (local.set $j (i32.add (local.get $j) (i32.const 1)))
                 (br_if $lj (i32.lt_u (local.get $j) (i32.const {n}))))
               (local.set $i (i32.add (local.get $i) (i32.const 1)))
               (br_if $li (i32.lt_u (local.get $i) (i32.const {n}))))",
            op.output.bits(&e)
        )
    };
    module(&op.input.data(), &init, &tick)
}

/// SPEC §3.4, §2.4 (NaN canonicalisation sweep): for every listed operator
/// and every operand (pair), from constants and from memory loads, the
/// instrumented module on a non-canonicalising engine returns native
/// wasmtime's bits exactly (NaN, signed zero, infinite and subnormal
/// results alike); every NaN an arithmetic operator returns is canonical;
/// copysign, abs, neg and reinterpret keep payloads as native does.
#[test]
fn operator_sweep_equals_native_bits_spec_3_4() {
    let mut totals = (0usize, 0usize, 0usize); // results, NaN results, special non-NaN
    for op in ops() {
        let bin = sweep_module(&op);
        for export in ["on_init", "on_tick"] {
            let nat = native_scores(&bin, export, true);
            let ins = instrumented_scores(&bin, export);
            let want = if op.arity == 1 {
                op.input.inputs().len()
            } else {
                op.input.inputs().len().pow(2)
            };
            assert_eq!(nat.len(), want, "{} {export}: result count", op.wat);
            for (k, (a, b)) in nat.iter().zip(&ins).enumerate() {
                assert_eq!(
                    b, a,
                    "SPEC §3.4 {} {export} case {k}: instrumented {b:#x} != native {a:#x}",
                    op.wat
                );
                totals.0 += 1;
                if op.output.is_nan(*a) {
                    totals.1 += 1;
                    if op.arith {
                        assert_eq!(
                            *a,
                            op.output.canon(),
                            "SPEC §3.4 {} {export} case {k}: arithmetic NaN not canonical",
                            op.wat
                        );
                    }
                } else if matches!(
                    *a as u64,
                    0x8000_0000 | 0x7f80_0000 | 0xff80_0000 | 0x8000_0000_0000_0000
                ) || (op.output == Ty::F32 && (*a as u32) & 0x7f80_0000 == 0 && *a != 0)
                    || (op.output == Ty::F64 && (*a as u64) & 0x7ff0_0000_0000_0000 == 0 && *a != 0)
                {
                    totals.2 += 1;
                }
            }
            assert_eq!(ins.len(), nat.len(), "{} {export}: result count", op.wat);
        }
        // Payload-preserving operators really preserve the payload.
        if !op.arith && op.arity == 1 {
            let nat = native_scores(&bin, "on_init", true);
            for (k, &a) in op.input.inputs().iter().enumerate() {
                let sign = match op.input {
                    Ty::F32 => 0x8000_0000u64,
                    Ty::F64 => 0x8000_0000_0000_0000,
                };
                let want = match op.wat.as_str() {
                    w if w.ends_with("abs") => a & !sign,
                    w if w.ends_with("neg") => a ^ sign,
                    _ => a,
                };
                assert_eq!(nat[k] as u64, want, "{} case {k}", op.wat);
            }
        }
    }
    eprintln!(
        "NaN sweep: {} results compared, {} NaN, {} signed-zero/infinite/subnormal",
        totals.0, totals.1, totals.2
    );
    assert!(totals.1 > 1_000 && totals.2 > 100, "{totals:?}");
}

/// SPEC §3.4: NaN bits written to memory and globals by arithmetic are
/// canonical in the instrumented module (state, not only the host
/// arguments), equal to native.
#[test]
fn nan_results_stored_in_memory_equal_native_spec_3_4() {
    let bin = module(
        &[],
        "(f32.store (i32.const 64) (f32.div (f32.const 0) (f32.const 0)))
         (f64.store (i32.const 72) (f64.sqrt (f64.const -2)))
         (f32.store (i32.const 80)
           (f32.mul (f32.reinterpret_i32 (i32.const 0xffa00001)) (f32.const 2)))",
        "",
    );
    let mut nat = Runner::native(&bin, 1).expect("native");
    let out = instrument(&bin, &Config::engine(BUDGET)).expect("instrument");
    let mut ins = Runner::from_instrumented(&out, 1, false).expect("instrumented");
    assert!(matches!(nat.call("on_init", &[], BUDGET), Outcome::Ok(_)));
    assert!(matches!(ins.call("on_init", &[], BUDGET), Outcome::Ok(_)));
    assert_eq!(
        ins.memory_digest(),
        nat.memory_digest(),
        "memory bits differ"
    );
    // And the canonical value is in memory.
    let mem = nat
        .inst
        .expect("instance")
        .get_memory(&mut nat.store, "memory")
        .expect("memory");
    let d = mem.data(&nat.store);
    assert_eq!(u32::from_le_bytes(d[64..68].try_into().unwrap()), CANON32);
    assert_eq!(u64::from_le_bytes(d[72..80].try_into().unwrap()), CANON64);
    assert_eq!(u32::from_le_bytes(d[80..84].try_into().unwrap()), CANON32);
}
