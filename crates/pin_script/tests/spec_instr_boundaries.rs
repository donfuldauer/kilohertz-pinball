//! #171 KP-077 spec tests: the instrumented module exhausts its fuel at
//! exactly the point native wasmtime does (REQ-WEB-006, SPEC 3.4, D10, D45).
//!
//! Boundary cases (modules from the spike's adversarial `m(..)` wrapper,
//! 100 000 fuel per callback, switch id = loop count): the largest id that
//! completes is found by bisection on BOTH engines and must equal the
//! issue's number and each other, and the next id must exhaust on both.
//! Then black-box properties: random structured operator sequences, dead
//! code, constant bulk sizes, determinism, validity and robustness of
//! `instrument` on random and mutated bytes (R11).

mod spec_instr_support;

use pin_script::wasm::instrument::{Config, WHY_FUEL, instrument};
use proptest::prelude::*;
use spec_instr_support::{BUDGET, Cb, Harness, Outcome, m, wat};
use std::fmt::Write as _;
use wasmparser::{Validator, WasmFeatures};

/// The feature set the crate's pre-scan accepts.
const FEATURES: WasmFeatures = WasmFeatures::WASM1
    .union(WasmFeatures::SATURATING_FLOAT_TO_INT)
    .union(WasmFeatures::SIGN_EXTENSION)
    .union(WasmFeatures::MULTI_VALUE)
    .union(WasmFeatures::BULK_MEMORY)
    .union(WasmFeatures::REFERENCE_TYPES);

/// `(loop body)` running `$id` times, then the count to `set_score(1)`.
fn id_loop(locals: &str, pre: &str, body: &str) -> Vec<u8> {
    wat(&m(
        "",
        "",
        "",
        &format!(
            "{locals} (local $i i32) {pre}
             (loop $l {body}
               (local.set $i (i32.add (local.get $i) (i32.const 1)))
               (br_if $l (i32.lt_u (local.get $i) (local.get $id))))
             (call $set_score (i32.const 1) (i64.extend_i32_u (local.get $i)))"
        ),
    ))
}

fn random_loop() -> Vec<u8> {
    id_loop(
        "",
        "",
        "(drop (call $random (i64.const 0) (i64.const 1000)))",
    )
}

fn const_fill_loop() -> Vec<u8> {
    id_loop(
        "",
        "",
        "(memory.fill (i32.const 0) (i32.const 1) (i32.const 100))",
    )
}

fn const_via_local_loop() -> Vec<u8> {
    id_loop(
        "(local $n i32)",
        "(local.set $n (i32.const 100))",
        "(memory.fill (i32.const 0) (i32.const 1) (local.get $n))",
    )
}

fn id_of_loop() -> Vec<u8> {
    id_loop(
        "",
        "",
        "(drop (call $id_of (i32.const 0) (i32.const 0) (i32.const 60000)))",
    )
}

/// Largest switch id in 1..=65535 whose `on_switch_edge(id, 1)` completes
/// (1 must complete and 65535 must exhaust).
fn last_ok(h: &mut Harness) -> u32 {
    let mut ok = |n: u32| match h.call(Cb::Edge(n as i32, 1)) {
        Outcome::Ok(_) => true,
        Outcome::Exhausted => false,
        Outcome::Trap(t) => panic!("id {n}: unexpected trap {t}"),
    };
    assert!(ok(1), "one iteration must fit the budget");
    assert!(!ok(65_535), "65 535 iterations must exhaust the budget");
    let (mut lo, mut hi) = (1u32, 65_535u32);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if ok(mid) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    lo
}

/// Asserts the boundary `want` on both engines and that `want + 1`
/// exhausts both (the instrumented one with `why == WHY_FUEL`).
fn boundary(bin: &[u8], want: u32, case: &str) {
    let mut nat = Harness::native(bin, 7);
    let mut ins = Harness::instrumented(bin, 7);
    let n = last_ok(&mut nat);
    let i = last_ok(&mut ins);
    assert_eq!(
        n, want,
        "{case}: native wasmtime last ok {n}, the issue says {want}"
    );
    assert_eq!(
        i, n,
        "REQ-WEB-006 {case}: instrumented last ok {i} != wasmtime {n}"
    );
    let a = nat.call(Cb::Edge(want as i32, 1));
    let b = ins.call(Cb::Edge(want as i32, 1));
    assert!(
        matches!(a, Outcome::Ok(_)),
        "{case}: native at {want}: {a:?}"
    );
    assert_eq!(b, a, "REQ-WEB-006 {case}: fuel used at {want}");
    assert_eq!(nat.take_log(), ins.take_log(), "{case}: host calls");
    for h in [&mut nat, &mut ins] {
        assert_eq!(
            h.call(Cb::Edge(want as i32 + 1, 1)),
            Outcome::Exhausted,
            "{case}: {} must exhaust",
            want + 1
        );
    }
    assert_eq!(ins.why(), WHY_FUEL, "{case}: why after exhaustion");
    assert!(ins.fuel_left() <= 0, "{case}: fuel left after exhaustion");
}

/// REQ-WEB-006, SPEC 3.4: random loop: last ok 9 091, first exhausted 9 092.
#[test]
fn random_loop_boundary_9091_req_web_006() {
    boundary(&random_loop(), 9_091, "random loop");
}

/// REQ-WEB-006, SPEC 3.4: constant `memory.fill` of 100 bytes per
/// iteration: last ok 893, first exhausted 894.
#[test]
fn constant_fill_boundary_893_req_web_006() {
    boundary(&const_fill_loop(), 893, "constant fill");
}

/// REQ-WEB-006, SPEC 3.4: the same size held in a local (run-time size,
/// charged after the fill): last ok 892, first exhausted 893.
#[test]
fn constant_via_local_boundary_892_req_web_006() {
    boundary(&const_via_local_loop(), 892, "constant via a local");
}

/// REQ-WEB-006, SPEC 3.4: `id_of` with a 60 000-byte name charges
/// `len + 1`: one call uses 60 018 fuel in total on both engines, a
/// second call exhausts both.
#[test]
fn id_of_long_name_60018_then_exhausts_req_web_006() {
    let bin = id_of_loop();
    let mut nat = Harness::native(&bin, 3);
    let mut ins = Harness::instrumented(&bin, 3);
    assert_eq!(nat.call(Cb::Edge(1, 1)), Outcome::Ok(60_018), "native");
    assert_eq!(
        ins.call(Cb::Edge(1, 1)),
        Outcome::Ok(60_018),
        "instrumented"
    );
    assert_eq!(nat.take_log(), ins.take_log());
    assert_eq!(nat.call(Cb::Edge(2, 1)), Outcome::Exhausted, "native");
    assert_eq!(ins.call(Cb::Edge(2, 1)), Outcome::Exhausted, "instrumented");
    assert_eq!(ins.why(), WHY_FUEL);
    assert_eq!(last_ok(&mut nat), 1);
    assert_eq!(last_ok(&mut ins), 1);
}

/// REQ-WEB-006, SPEC 3.4, D45: a 2 MiB `memory.fill` (run-time-sized after
/// a grow to 32 pages) exhausts the 100 000 budget on both engines.
#[test]
fn deferred_2mib_fill_exhausts_req_web_006() {
    let bin = wat(&m(
        "",
        "",
        "(drop (memory.grow (i32.const 31))) (memory.fill (i32.const 0) (i32.const 7) (i32.const 2097152))",
        "",
    ));
    let mut nat = Harness::native(&bin, 1);
    let mut ins = Harness::instrumented(&bin, 1);
    assert_eq!(nat.call(Cb::Tick), Outcome::Exhausted, "native");
    assert_eq!(ins.call(Cb::Tick), Outcome::Exhausted, "instrumented");
    assert_eq!(ins.why(), WHY_FUEL, "why after the 2 MiB fill");
    assert!(ins.fuel_left() <= 0, "get_fuel after the 2 MiB fill");
    // The other callbacks still run.
    assert_eq!(nat.call(Cb::Init), ins.call(Cb::Init));
}

/// REQ-WEB-006: the exported fuel and why globals agree with the helper
/// functions, and `begin` clears `why`.
#[test]
fn globals_match_helpers_req_web_006() {
    let bin = random_loop();
    let out = instrument(&bin, &Config::engine(BUDGET)).expect("instrument");
    let names = out.names.clone();
    let mut ins = Harness::instrumented(&bin, 5);
    assert_eq!(ins.call(Cb::Edge(20_000, 1)), Outcome::Exhausted);
    assert_eq!(ins.why_global(&names.why), WHY_FUEL);
    assert_eq!(ins.fuel_global(&names.fuel), ins.fuel_left());
    let used = match ins.call(Cb::Edge(10, 1)) {
        Outcome::Ok(u) => u,
        o => panic!("{o:?}"),
    };
    assert_eq!(ins.why_global(&names.why), 0, "begin clears why");
    assert_eq!(ins.fuel_global(&names.fuel), (BUDGET - used) as i64);
}

// ---------------------------------------------------------------------------
// Properties.

/// A structured statement of the random operator programs.
#[derive(Clone, Debug)]
enum St {
    /// `$a := $a op operand` (i32).
    I32(u8, i32),
    /// `$x := $x op operand` (i64).
    I64(u8, i64),
    /// Moves between the i32 and i64 locals.
    Conv(u8),
    /// `(drop (local.get ..))`.
    Drop,
    /// `(nop)`.
    Nop,
    /// A host call that charges nothing.
    Random,
    /// A call to the internal helper.
    Call,
    /// `if $a & 1 then .. else ..`.
    If(Vec<St>, Vec<St>),
    /// `block .. (br_if out $b & 1) ..`.
    Block(Vec<St>, Vec<St>),
    /// `loop` with its own counter up to the constant.
    Loop(u8, Vec<St>),
    /// `block .. (br out) <dead code with unreachable>`.
    DeadBr(Vec<St>),
}

const I32_OPS: [&str; 9] = [
    "add", "sub", "mul", "and", "or", "xor", "shl", "shr_u", "rotl",
];
const I64_OPS: [&str; 6] = ["add", "sub", "mul", "and", "xor", "shr_s"];

fn st() -> impl Strategy<Value = St> {
    let leaf = prop_oneof![
        (0u8..9, any::<i32>()).prop_map(|(o, v)| St::I32(o, v)),
        (0u8..6, any::<i64>()).prop_map(|(o, v)| St::I64(o, v)),
        (0u8..3).prop_map(St::Conv),
        Just(St::Drop),
        Just(St::Nop),
        Just(St::Random),
        Just(St::Call),
    ];
    leaf.prop_recursive(3, 24, 4, |inner| {
        let v = || prop::collection::vec(inner.clone(), 0..4);
        prop_oneof![
            (v(), v()).prop_map(|(a, b)| St::If(a, b)),
            (v(), v()).prop_map(|(a, b)| St::Block(a, b)),
            (1u8..=6, v()).prop_map(|(k, b)| St::Loop(k, b)),
            v().prop_map(St::DeadBr),
        ]
    })
}

/// Renders statements as folded WAT; `n` numbers the labels and loop
/// counters (`$c1..`).
fn render(out: &mut String, sts: &[St], n: &mut u32) {
    for s in sts {
        match s {
            St::I32(o, v) => {
                let rhs = if v % 3 == 0 {
                    "(local.get $b)".to_owned()
                } else {
                    format!("(i32.const {v})")
                };
                let _ = write!(
                    out,
                    " (local.set $a (i32.{} (local.get $a) {rhs}))",
                    I32_OPS[*o as usize]
                );
            }
            St::I64(o, v) => {
                let _ = write!(
                    out,
                    " (local.set $x (i64.{} (local.get $x) (i64.const {v})))",
                    I64_OPS[*o as usize]
                );
            }
            St::Conv(0) => out.push_str(" (local.set $b (i32.wrap_i64 (local.get $x)))"),
            St::Conv(1) => out.push_str(" (local.set $x (i64.extend_i32_s (local.get $a)))"),
            St::Conv(_) => out.push_str(" (local.set $b (i32.eqz (local.get $a)))"),
            St::Drop => out.push_str(" (drop (local.get $a))"),
            St::Nop => out.push_str(" (nop)"),
            St::Random => out.push_str(
                " (local.set $x (i64.add (local.get $x) (call $random (i64.const 0) (i64.const 9))))",
            ),
            St::Call => out.push_str(" (local.set $a (call $h (local.get $a)))"),
            St::If(a, b) => {
                out.push_str(" (if (i32.and (local.get $a) (i32.const 1)) (then");
                render(out, a, n);
                out.push_str(") (else");
                render(out, b, n);
                out.push_str("))");
            }
            St::Block(a, b) => {
                *n += 1;
                let l = *n;
                let _ = write!(out, " (block $k{l}");
                render(out, a, n);
                let _ = write!(out, " (br_if $k{l} (i32.and (local.get $b) (i32.const 1)))");
                render(out, b, n);
                out.push(')');
            }
            St::Loop(k, b) => {
                *n += 1;
                let l = *n;
                let _ = write!(out, " (local.set $c{l} (i32.const 0)) (loop $k{l}");
                render(out, b, n);
                let _ = write!(
                    out,
                    " (local.set $c{l} (i32.add (local.get $c{l}) (i32.const 1))) (br_if $k{l} (i32.lt_u (local.get $c{l}) (i32.const {k}))))"
                );
            }
            St::DeadBr(b) => {
                *n += 1;
                let l = *n;
                let _ = write!(out, " (block $k{l}");
                render(out, b, n);
                let _ = write!(out, " (br $k{l}) (unreachable)");
                render(out, b, n);
                out.push(')');
            }
        }
    }
}

/// The random program as `on_switch_edge` (results to `set_score`), with
/// an internal helper `$h`.
fn program(sts: &[St], dead_tail: &str, extra_locals: &str) -> Vec<u8> {
    let mut body = String::new();
    let mut n = 0;
    render(&mut body, sts, &mut n);
    let mut locals = String::from("(local $a i32) (local $b i32) (local $x i64)");
    for c in 1..=n {
        let _ = write!(locals, " (local $c{c} i32)");
    }
    locals.push_str(extra_locals);
    let helper = "(func $h (param $p i32) (result i32)
        (if (i32.and (local.get $p) (i32.const 2)) (then (return (i32.add (local.get $p) (i32.const 3))) (drop (i32.const 9))))
        (i32.mul (local.get $p) (i32.const 5)))";
    wat(&m(
        helper,
        "",
        "",
        &format!(
            "{locals} (local.set $a (local.get $id)) (local.set $b (local.get $closed)) (local.set $x (i64.extend_i32_u (local.get $id)))
             {body}
             (call $set_score (i32.const 1) (i64.extend_i32_u (local.get $a)))
             (call $set_score (i32.const 2) (local.get $x))
             (call $set_score (i32.const 3) (i64.extend_i32_u (local.get $b)))
             {dead_tail}"
        ),
    ))
}

/// Native and instrumented outcome of `cb` with `budget`, asserted equal
/// (with equal host-call logs).
fn same(nat: &mut Harness, ins: &mut Harness, cb: Cb, budget: u64) -> Outcome {
    // Every repetition draws the same host random numbers.
    nat.reseed(23);
    ins.reseed(23);
    let a = nat.call_with(cb, budget);
    let b = ins.call_with(cb, budget);
    assert_eq!(b, a, "REQ-WEB-006 {cb:?} budget {budget}");
    if matches!(a, Outcome::Ok(_)) {
        assert_eq!(nat.take_log(), ins.take_log(), "{cb:?} budget {budget}");
    } else {
        nat.take_log();
        ins.take_log();
    }
    a
}

/// The fuel `cb` uses with the full budget on both engines (asserted equal).
fn used(nat: &mut Harness, ins: &mut Harness, cb: Cb) -> u64 {
    match same(nat, ins, cb, BUDGET) {
        Outcome::Ok(u) => u,
        o => panic!("{cb:?}: {o:?}"),
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 128, failure_persistence: None, ..ProptestConfig::default() })]

    /// REQ-WEB-006, SPEC 3.4: random structured operator programs use the
    /// same fuel instrumented as on wasmtime, and budgets just under, at
    /// and over that amount end the same way on both engines.
    #[test]
    fn random_programs_fuel_equal_req_web_006(
        sts in prop::collection::vec(st(), 1..10),
        id in 0i32..1_000,
        closed in 0i32..2,
    ) {
        let bin = program(&sts, "", "");
        let mut nat = Harness::native(&bin, 11);
        let mut ins = Harness::instrumented(&bin, 11);
        let cb = Cb::Edge(id, closed);
        let u = used(&mut nat, &mut ins, cb);
        prop_assert!(u > 0);
        prop_assert_eq!(same(&mut nat, &mut ins, cb, u), Outcome::Ok(u));
        prop_assert_eq!(same(&mut nat, &mut ins, cb, u + 1), Outcome::Ok(u));
        for b in [u - 1, u / 2, 1] {
            same(&mut nat, &mut ins, cb, b);
        }
        // The other callbacks (empty bodies) agree too.
        same(&mut nat, &mut ins, Cb::Tick, BUDGET);
        same(&mut nat, &mut ins, Cb::Init, 1);
    }

    /// REQ-WEB-006, SPEC 3.4: unreachable code costs nothing: the same
    /// function with a dead tail after `return` (or after `br`, or inside a
    /// never-taken `unreachable` branch) uses exactly the same fuel, on
    /// both engines.
    #[test]
    fn dead_code_is_free_req_web_006(
        sts in prop::collection::vec(st(), 1..6),
        dead in prop::collection::vec(st(), 1..6),
        id in 0i32..1_000,
    ) {
        let mut tail = String::new();
        let mut n = 100;
        render(&mut tail, &dead, &mut n);
        let mut dead_locals = String::new();
        for c in 101..=n {
            let _ = write!(dead_locals, " (local $c{c} i32)");
        }
        // (live terminator, the same terminator followed by dead code).
        let pairs = [
            ("(return)".to_owned(), format!("(return) {tail}")),
            (
                "(block $dead (br $dead))".to_owned(),
                format!("(block $dead (br $dead) {tail} (unreachable) {tail})"),
            ),
            (
                "(block $o (block $i (br $o)))".to_owned(),
                format!("(block $o (block $i (br $o) {tail}) {tail})"),
            ),
            (
                "(if (i32.eq (local.get $id) (i32.const -1)) (then (unreachable)))".to_owned(),
                format!("(if (i32.eq (local.get $id) (i32.const -1)) (then (unreachable) {tail}))"),
            ),
        ];
        for (live, dead) in &pairs {
            let mut fuel = [0u64; 2];
            for (slot, v) in fuel.iter_mut().zip([live, dead]) {
                let bin = program(&sts, v, &dead_locals);
                let mut nat = Harness::native(&bin, 13);
                let mut ins = Harness::instrumented(&bin, 13);
                *slot = used(&mut nat, &mut ins, Cb::Edge(id, 1));
            }
            prop_assert_eq!(fuel[1], fuel[0], "dead tail after {} changed the fuel: {}", live, dead);
        }
    }
}

/// REQ-WEB-006, SPEC 3.4: bulk operations with constant sizes 0, 1, 127,
/// 128 and 129 (and the same sizes at run time) use the same fuel on both
/// engines: `memory.fill`, `memory.copy`, `table.fill`, `memory.grow`.
#[test]
fn bulk_constant_sizes_equal_req_web_006() {
    let ops: [(&str, &str); 4] = [
        (
            "memory.fill",
            "(memory.fill (i32.const 0) (i32.const 5) SIZE)",
        ),
        (
            "memory.copy",
            "(memory.copy (i32.const 1000) (i32.const 0) SIZE)",
        ),
        (
            "table.fill",
            "(table.fill $t (i32.const 0) (ref.null func) SIZE)",
        ),
        ("memory.grow", "(drop (memory.grow SIZE))"),
    ];
    let mut seen = Vec::new();
    for (name, op) in ops {
        for k in [0u32, 1, 127, 128, 129] {
            for (how, size) in [
                ("const", format!("(i32.const {k})")),
                (
                    "run-time",
                    format!("(i32.add (local.get $id) (i32.const {k}))"),
                ),
            ] {
                let bin = wat(&m(
                    "(table $t 200 funcref)",
                    "",
                    "",
                    &op.replace("SIZE", &size),
                ));
                let mut nat = Harness::native(&bin, 17);
                let mut ins = Harness::instrumented(&bin, 17);
                let u = used(&mut nat, &mut ins, Cb::Edge(0, 1));
                // Budgets around the amount end the same way too.
                for b in [u - 1, u, u + 1] {
                    same(&mut nat, &mut ins, Cb::Edge(0, 1), b);
                }
                seen.push((name, how, k, u));
            }
        }
    }
    // Per-element charging: a size-129 fill uses more than a size-0 fill.
    let fuel = |n: &str, k: u32| {
        seen.iter()
            .find(|s| s.0 == n && s.1 == "const" && s.2 == k)
            .map(|s| s.3)
            .expect("case")
    };
    assert!(
        fuel("memory.fill", 129) >= fuel("memory.fill", 0) + 129,
        "{seen:?}"
    );
}

fn validate(bin: &[u8]) -> Result<(), String> {
    Validator::new_with_features(FEATURES)
        .validate_all(bin)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn production() -> Vec<(&'static str, Vec<u8>)> {
    ["apex_circuit", "sky_deck", "feature_lab"]
        .into_iter()
        .map(|t| {
            let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tables")
                .join(t)
                .join("rules.wasm");
            (t, std::fs::read(p).expect("rules.wasm"))
        })
        .collect()
}

/// REQ-WEB-006, R11: `instrument` is deterministic and its output is a
/// valid module under the feature set of the original (the pre-scan's),
/// for the production modules and the boundary modules.
#[test]
fn instrument_is_deterministic_and_valid_req_web_006() {
    let mut mods = production();
    mods.push(("random loop", random_loop()));
    mods.push(("constant fill", const_fill_loop()));
    mods.push(("via local", const_via_local_loop()));
    mods.push(("id_of", id_of_loop()));
    for (name, bin) in &mods {
        validate(bin).unwrap_or_else(|e| panic!("{name}: original invalid: {e}"));
        let a = instrument(bin, &Config::engine(BUDGET)).expect("instrument");
        let b = instrument(bin, &Config::engine(BUDGET)).expect("instrument");
        assert_eq!(a.bytes, b.bytes, "{name}: not deterministic");
        assert_eq!((a.checks, a.flushes), (b.checks, b.flushes), "{name}");
        assert!(a.checks > 0, "{name}: no check points");
        validate(&a.bytes).unwrap_or_else(|e| panic!("{name}: instrumented invalid: {e}"));
    }
}

/// REQ-WEB-006, R11: every single-byte mutation at a stride over each
/// production module gives `Ok` or `Err`, never a panic.
#[test]
fn instrument_survives_mutated_production_modules_req_web_006() {
    let mut rng = <pin_core::Pcg32 as pin_core::SeedableRng>::seed_from_u64(171);
    for (name, bin) in production() {
        for pos in (0..bin.len()).step_by(7) {
            let mut b = bin.clone();
            let x = (pin_core::Rng::next_u32(&mut rng) % 255 + 1) as u8;
            b[pos] ^= x;
            let r = std::panic::catch_unwind(|| instrument(&b, &Config::engine(BUDGET)));
            match r {
                Ok(_) => {}
                Err(_) => panic!("{name}: instrument panicked on byte {pos} ^ {x:#04x}"),
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 2_000, failure_persistence: None, ..ProptestConfig::default() })]

    /// REQ-WEB-006, R11: random bytes (up to 4 KiB, half behind a valid
    /// header) give `Ok` or `Err`, never a panic.
    #[test]
    fn instrument_survives_random_bytes_req_web_006(
        header in any::<bool>(),
        bytes in prop::collection::vec(any::<u8>(), 0..4_096),
    ) {
        let mut b = Vec::new();
        if header {
            b.extend_from_slice(b"\0asm\x01\0\0\0");
        }
        b.extend_from_slice(&bytes);
        let _ = instrument(&b, &Config::engine(BUDGET));
    }
}
