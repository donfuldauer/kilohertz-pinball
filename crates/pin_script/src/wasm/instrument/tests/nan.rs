//! NaN canonicalisation (#172 KP-078; SPEC §3.4 sandbox "NaN
//! canonicalisation on", SPEC §2.4 parity exceptions, spike A12): the
//! instrumented module, run on an engine that does NOT canonicalise, gives
//! the bits native wasmtime (Cranelift NaN canonicalisation on) gives, for
//! every canonicalised operator and for the operators left alone.

use super::super::{Config, instrument};
use super::harness::{Pair, native_engine, wat};
use std::sync::OnceLock;
use wasmtime::{Engine, Instance, Module, Store, Val};

/// wasmtime without fuel and without NaN canonicalisation: whatever
/// canonicalises here is the rewrite.
fn raw_engine() -> &'static Engine {
    static E: OnceLock<Engine> = OnceLock::new();
    E.get_or_init(|| {
        let mut c = wasmtime::Config::new();
        c.cranelift_nan_canonicalization(false)
            .wasm_simd(false)
            .wasm_relaxed_simd(false);
        Engine::new(&c).expect("raw engine")
    })
}

const P32: &str = "(f32.reinterpret_i32 (i32.const 0x7fa00001))";
const N32: &str = "(f32.reinterpret_i32 (i32.const 0xffa00001))";
const P64: &str = "(f64.reinterpret_i64 (i64.const 0x7ff4000000000001))";
const N64: &str = "(f64.reinterpret_i64 (i64.const 0xfff4000000000001))";

/// `(case, f32 expression)`: canonicalised operators.
fn canon_f32() -> Vec<(&'static str, String)> {
    vec![
        ("div0", "(f32.div (f32.const 0) (f32.const 0))".into()),
        ("sqrt_neg", "(f32.sqrt (f32.const -1))".into()),
        ("add", format!("(f32.add {P32} (f32.const 1))")),
        ("sub", format!("(f32.sub (f32.const 1) {N32})")),
        ("mul", format!("(f32.mul {N32} (f32.const 2))")),
        ("div", format!("(f32.div {P32} (f32.const 2))")),
        ("min", format!("(f32.min {P32} (f32.const 1))")),
        ("max", format!("(f32.max (f32.const 1) {N32})")),
        ("sqrt", format!("(f32.sqrt {P32})")),
        ("ceil", format!("(f32.ceil {N32})")),
        ("floor", format!("(f32.floor {P32})")),
        ("trunc", format!("(f32.trunc {N32})")),
        ("nearest", format!("(f32.nearest {P32})")),
        ("demote", format!("(f32.demote_f64 {P64})")),
        ("demote_neg", format!("(f32.demote_f64 {N64})")),
    ]
}

fn canon_f64() -> Vec<(&'static str, String)> {
    vec![
        ("div0", "(f64.div (f64.const 0) (f64.const 0))".into()),
        ("sqrt_neg", "(f64.sqrt (f64.const -1))".into()),
        ("add", format!("(f64.add {P64} (f64.const 1))")),
        ("sub", format!("(f64.sub (f64.const 1) {N64})")),
        ("mul", format!("(f64.mul {N64} (f64.const 2))")),
        ("div", format!("(f64.div {P64} (f64.const 2))")),
        ("min", format!("(f64.min {P64} (f64.const 1))")),
        ("max", format!("(f64.max (f64.const 1) {N64})")),
        ("sqrt", format!("(f64.sqrt {P64})")),
        ("ceil", format!("(f64.ceil {N64})")),
        ("floor", format!("(f64.floor {P64})")),
        ("trunc", format!("(f64.trunc {N64})")),
        ("nearest", format!("(f64.nearest {P64})")),
        ("promote", format!("(f64.promote_f32 {P32})")),
        ("promote_neg", format!("(f64.promote_f32 {N32})")),
    ]
}

/// Operators Cranelift leaves alone: their NaN bits pass through.
fn untouched() -> Vec<(&'static str, String, u64)> {
    vec![
        (
            "neg32",
            format!("(i64.extend_i32_u (i32.reinterpret_f32 (f32.neg {P32})))"),
            0xffa0_0001,
        ),
        (
            "abs32",
            format!("(i64.extend_i32_u (i32.reinterpret_f32 (f32.abs {N32})))"),
            0x7fa0_0001,
        ),
        (
            "copysign32",
            format!("(i64.extend_i32_u (i32.reinterpret_f32 (f32.copysign {P32} (f32.const -1))))"),
            0xffa0_0001,
        ),
        (
            "reinterpret32",
            format!("(i64.extend_i32_u (i32.reinterpret_f32 {P32}))"),
            0x7fa0_0001,
        ),
        (
            "store_load32",
            format!(
                "(f32.store (i32.const 8) {P32}) (i64.extend_i32_u (i32.reinterpret_f32 (f32.load (i32.const 8))))"
            ),
            0x7fa0_0001,
        ),
        (
            "select32",
            format!(
                "(i64.extend_i32_u (i32.reinterpret_f32 (select {P32} (f32.const 1) (i32.const 1))))"
            ),
            0x7fa0_0001,
        ),
        (
            "neg64",
            format!("(i64.reinterpret_f64 (f64.neg {P64}))"),
            0xfff4_0000_0000_0001,
        ),
        (
            "abs64",
            format!("(i64.reinterpret_f64 (f64.abs {N64}))"),
            0x7ff4_0000_0000_0001,
        ),
        (
            "copysign64",
            format!("(i64.reinterpret_f64 (f64.copysign {N64} (f64.const 1)))"),
            0x7ff4_0000_0000_0001,
        ),
        (
            "local_global64",
            format!(
                "(local.set $x {P64}) (global.set $g (local.get $x)) (i64.reinterpret_f64 (global.get $g))"
            ),
            0x7ff4_0000_0000_0001,
        ),
        (
            "const64",
            "(i64.reinterpret_f64 (f64.const nan:0x4000000000001))".into(),
            0x7ff4_0000_0000_0001,
        ),
    ]
}

/// One `run (result i64)` module per expression.
fn module(body: &str) -> Vec<u8> {
    wat(&format!(
        r#"(module (memory 1) (global $g (mut f64) (f64.const 0))
          (func (export "run") (result i64) (local $x f64) {body}))"#
    ))
}

fn run_on(engine: &Engine, bytes: &[u8], fuel: bool) -> u64 {
    let module = Module::new(engine, bytes).expect("compile");
    let mut store = Store::new(engine, ());
    if fuel {
        store.set_fuel(1_000_000).expect("fuel");
    }
    let instance = Instance::new(&mut store, &module, &[]).expect("instantiate");
    let run = instance
        .get_typed_func::<(), i64>(&mut store, "run")
        .expect("run");
    run.call(&mut store, ()).expect("run").cast_unsigned()
}

/// Native wasmtime on the original module, and the instrumented module on
/// the non-canonicalising engine (`begin` is not needed: the fuel global
/// starts at the budget).
fn both(bin: &[u8]) -> (u64, u64) {
    let inst = instrument(bin, &Config::engine(1_000_000)).expect("instrument");
    (
        run_on(native_engine(), bin, true),
        run_on(raw_engine(), &inst.bytes, false),
    )
}

/// SPEC §3.4 / A12: every canonicalised operator gives the canonical NaN
/// (`0x7fc00000` / `0x7ff8000000000000`), equal to native wasmtime, on an
/// engine that does not canonicalise.
#[test]
fn canonicalised_operators_req_web_006() {
    for (name, e) in canon_f32() {
        let bin = module(&format!("(i64.extend_i32_u (i32.reinterpret_f32 {e}))"));
        let (native, instr) = both(&bin);
        assert_eq!(native, 0x7fc0_0000, "native {name}");
        assert_eq!(instr, native, "f32 {name}");
    }
    for (name, e) in canon_f64() {
        let bin = module(&format!("(i64.reinterpret_f64 {e})"));
        let (native, instr) = both(&bin);
        assert_eq!(native, 0x7ff8_0000_0000_0000, "native {name}");
        assert_eq!(instr, native, "f64 {name}");
    }
}

/// The rewrite is what canonicalises: the original module on the same
/// engine keeps a payload (so the tests above are not vacuous).
#[test]
fn raw_engine_keeps_payloads() {
    let bin = module(&format!(
        "(i64.extend_i32_u (i32.reinterpret_f32 (f32.add {P32} (f32.const 1))))"
    ));
    assert_ne!(run_on(raw_engine(), &bin, false), 0x7fc0_0000);
}

/// SPEC §2.4: operators Cranelift does not canonicalise (neg, abs,
/// copysign, reinterpret, load/store, select, local/global access,
/// constants) keep their NaN bits, equal to native wasmtime.
#[test]
fn untouched_operators_keep_bits_req_web_006() {
    for (name, body, want) in untouched() {
        let (native, instr) = both(&module(&body));
        assert_eq!(native, want, "native {name}");
        assert_eq!(instr, native, "{name}");
    }
}

/// Non-NaN results are unchanged (including signed zeros and infinities).
#[test]
fn non_nan_results_unchanged() {
    for (e, want) in [
        (
            "(f32.add (f32.const 1.5) (f32.const 2.25))",
            3.75f32.to_bits(),
        ),
        (
            "(f32.mul (f32.const -0) (f32.const 1))",
            (-0.0f32).to_bits(),
        ),
        (
            "(f32.div (f32.const 1) (f32.const 0))",
            f32::INFINITY.to_bits(),
        ),
        (
            "(f32.demote_f64 (f64.const 1e300))",
            f32::INFINITY.to_bits(),
        ),
    ] {
        let bin = module(&format!("(i64.extend_i32_u (i32.reinterpret_f32 {e}))"));
        let (native, instr) = both(&bin);
        assert_eq!(native, u64::from(want), "{e}");
        assert_eq!(instr, native, "{e}");
    }
    for (e, want) in [
        ("(f64.sqrt (f64.const 2))", 2f64.sqrt().to_bits()),
        ("(f64.nearest (f64.const -2.5))", (-2.0f64).to_bits()),
        ("(f64.promote_f32 (f32.const -0))", (-0.0f64).to_bits()),
    ] {
        let bin = module(&format!("(i64.reinterpret_f64 {e})"));
        let (native, instr) = both(&bin);
        assert_eq!(native, want, "{e}");
        assert_eq!(instr, native, "{e}");
    }
}

/// REQ-WEB-006: the canonicalisation is uncharged: fuel and kill point of a
/// float loop equal native wasmtime's.
#[test]
fn canonicalisation_uncharged_req_web_006() {
    let bin = wat(&format!(
        r#"(module
          (func (export "run") (param i32) (result i64) (local $f f32) (local $d f64)
            loop
              (local.set $f (f32.add (local.get $f) {P32}))
              (local.set $d (f64.mul (f64.promote_f32 (local.get $f)) (f64.sqrt (local.get $d))))
              (local.tee 0 (i32.sub (local.get 0) (i32.const 1)))
              br_if 0
            end
            (i64.add (i64.extend_i32_u (i32.reinterpret_f32 (local.get $f)))
                     (i64.reinterpret_f64 (local.get $d)))))"#
    ));
    let pair = Pair::new(&bin);
    for n in [1, 5, 100] {
        pair.assert_parity("run", &[Val::I32(n)], 100_000, "float loop");
    }
}
