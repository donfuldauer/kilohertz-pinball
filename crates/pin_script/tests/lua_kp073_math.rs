#![cfg(feature = "lua")]
//! KP-073 (#167), KHZ 32: REQ-WEB-005 (SPEC §4 Phase 9), D9 / SPEC §2.4
//! ("`libm` for transcendental functions ... and in Lua, KHZ 32") and SPEC
//! §3.4 ("Transcendental math goes through the Rust libm"). Through a real
//! state of the vendored, patched Lua, `math.sin cos tan asin acos atan exp
//! log` (plain, base 2, base 10, any other base), the compat functions `sinh
//! cosh tanh log10 pow` and `x ^ y` return exactly the bits of the Rust
//! `libm` crate, and `x ^ 2` is `x * x`.

use mlua::{Function, Lua, LuaOptions, StdLib};
use pin_core::{HostCommandQueue, HostCtx, HostView, Pcg32, SeedableRng, TableScriptBackend};
use pin_script::NameTables;
use pin_script::lua::libm_abi::KHZ_MATH_ABI;
use pin_script::lua::{LuaConfig, LuaScriptBackend};
use proptest::prelude::*;

/// A plain state over the same patched Lua library the sandbox uses.
fn lua() -> Lua {
    Lua::new_with(StdLib::MATH | StdLib::STRING, LuaOptions::new()).expect("lua state")
}

/// Lua expressions over `x` (and `y`), with their libm reference.
type Case = (&'static str, fn(f64, f64) -> f64);

const CASES: [Case; 20] = [
    ("math.sin(x)", |x, _| libm::sin(x)),
    ("math.cos(x)", |x, _| libm::cos(x)),
    ("math.tan(x)", |x, _| libm::tan(x)),
    ("math.asin(x)", |x, _| libm::asin(x)),
    ("math.acos(x)", |x, _| libm::acos(x)),
    ("math.atan(x)", |x, _| libm::atan2(x, 1.0)),
    ("math.atan(x, y)", |x, y| libm::atan2(x, y)),
    ("math.exp(x)", |x, _| libm::exp(x)),
    ("math.log(x)", |x, _| libm::log(x)),
    ("math.log(x, 2)", |x, _| libm::log2(x)),
    ("math.log(x, 10)", |x, _| libm::log10(x)),
    ("math.log(x, y)", |x, y| {
        if y == 2.0 {
            libm::log2(x)
        } else if y == 10.0 {
            libm::log10(x)
        } else {
            libm::log(x) / libm::log(y)
        }
    }),
    (
        "x ^ y",
        |x, y| if y == 2.0 { x * x } else { libm::pow(x, y) },
    ),
    ("x ^ 0.5", |x, _| libm::pow(x, 0.5)),
    ("x ^ 2", |x, _| x * x),
    // LUA_COMPAT_MATHLIB functions (lua-src builds Lua 5.4 with
    // LUA_COMPAT_5_3, so the sandbox's math table has them).
    ("math.sinh(x)", |x, _| libm::sinh(x)),
    ("math.cosh(x)", |x, _| libm::cosh(x)),
    ("math.tanh(x)", |x, _| libm::tanh(x)),
    ("math.log10(x)", |x, _| libm::log10(x)),
    ("math.pow(x, y)", |x, y| libm::pow(x, y)),
];

/// A compiled case: its expression, `function(x, y) return <expr> end`, and
/// the libm reference.
type Compiled = (&'static str, Function, fn(f64, f64) -> f64);

/// The compiled cases.
fn compiled(lua: &Lua) -> Vec<Compiled> {
    CASES
        .iter()
        .map(|(expr, r)| {
            let f = lua
                .load(format!("return function(x, y) return {expr} end"))
                .eval::<Function>()
                .expect("case compiles");
            (*expr, f, *r)
        })
        .collect()
}

/// Edge inputs: zeros, subnormals, the normal boundary, the domain edges of
/// asin/acos/log, large and small magnitudes, infinities and NaN.
fn edge_inputs() -> Vec<f64> {
    let mut v = vec![
        0.0,
        -0.0,
        f64::from_bits(1),
        -f64::from_bits(1),
        f64::from_bits(0x000f_ffff_ffff_ffff),
        f64::MIN_POSITIVE,
        f64::EPSILON,
        0.5,
        -0.5,
        1.0,
        -1.0,
        1.0 - f64::EPSILON / 2.0,
        2.0,
        10.0,
        0.1,
        3.0,
        -3.0,
        core::f64::consts::PI,
        core::f64::consts::FRAC_PI_2,
        709.78,
        -745.2,
        1e-300,
        1e15,
        1e22,
        1e300,
        f64::MAX,
        f64::MIN,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
    ];
    let mut rng = Pcg32::seed_from_u64(0x006b_7030_3733);
    for i in 0..200u32 {
        let bits = pin_core::Rng::next_u64(&mut rng);
        let x = match i % 4 {
            0 => f64::from_bits(bits),
            1 => (bits >> 11) as f64 / (1u64 << 53) as f64 * 20.0 - 10.0,
            2 => (bits >> 11) as f64 / (1u64 << 53) as f64 * 2.0 - 1.0,
            _ => f64::from_bits(bits & 0x800f_ffff_ffff_ffff),
        };
        v.push(x);
    }
    v
}

/// Same bits, or both NaN (Lua arithmetic may hand back any NaN; only "is
/// NaN" is portable and KHZ 36 hides the sign in text).
fn same(a: f64, b: f64) -> bool {
    a.to_bits() == b.to_bits() || (a.is_nan() && b.is_nan())
}

fn check_all(cases: &[Compiled], x: f64, y: f64) {
    for (expr, f, r) in cases {
        let got: f64 = f.call((x, y)).expect("case runs");
        let want = r(x, y);
        assert!(
            same(got, want),
            "{expr} with x={x:e} y={y:e}: Lua {:#018x}, libm {:#018x}",
            got.to_bits(),
            want.to_bits()
        );
    }
}

/// REQ-WEB-005, D9 (KHZ 32): every case equals libm bit for bit on the edge
/// sweep crossed with itself (x and y).
#[test]
fn req_web_005_lua_math_equals_libm_on_edge_sweep() {
    let lua = lua();
    let cases = compiled(&lua);
    let xs = edge_inputs();
    for &x in &xs {
        for &y in xs.iter().step_by(7) {
            check_all(&cases, x, y);
        }
    }
}

/// REQ-WEB-005 (KHZ 32): `x ^ 2` keeps Lua's `b == 2` fast path (`x * x`),
/// including where `pow` and the product could differ in principle.
#[test]
fn req_web_005_pow_two_is_the_square() {
    let lua = lua();
    let sq: Function = lua
        .load("return function(x) return x ^ 2 end")
        .eval()
        .unwrap();
    for x in edge_inputs() {
        let got: f64 = sq.call(x).unwrap();
        assert!(same(got, x * x), "{x:e} ^ 2");
    }
}

/// REQ-WEB-005, D9 (KHZ 32): constant folding at compile time (`lcode.c`
/// through `luai_numpow`) uses libm too, so a folded `1.1 ^ 0.3` and a
/// computed one agree with `libm::pow`.
#[test]
fn req_web_005_constant_folded_pow_uses_libm() {
    let lua = lua();
    let folded: f64 = lua.load("return 1.1 ^ 0.3").eval().unwrap();
    let computed: f64 = lua
        .load("local a, b = ... return a ^ b")
        .call((1.1f64, 0.3f64))
        .unwrap();
    assert_eq!(folded.to_bits(), libm::pow(1.1, 0.3).to_bits());
    assert_eq!(computed.to_bits(), libm::pow(1.1, 0.3).to_bits());
}

/// REQ-WEB-005 (KHZ 32): the exported `khz_*` table and the Lua functions
/// agree (the C side calls exactly these symbols).
#[test]
fn req_web_005_khz_symbols_back_the_lua_functions() {
    let lua = lua();
    let (unary, binary) = &KHZ_MATH_ABI;
    let lua_name = |n: &str| match n {
        "khz_log2" => "function(x) return math.log(x, 2) end".to_string(),
        "khz_log10" => "function(x) return math.log(x, 10) end".to_string(),
        n => format!("math.{}", &n[4..]),
    };
    for (name, f) in unary {
        let lf: Function = lua
            .load(format!("return {}", lua_name(name)))
            .eval()
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        for x in edge_inputs() {
            let got: f64 = lf.call(x).unwrap();
            assert!(same(got, f(x)), "{name}({x:e})");
        }
    }
    let atan: Function = lua.load("return math.atan").eval().unwrap();
    let pow: Function = lua
        .load("return function(x, y) return x ^ y end")
        .eval()
        .unwrap();
    for x in edge_inputs().into_iter().step_by(3) {
        for y in [0.5, -1.5, 3.0, 1e10, -0.0, f64::NAN] {
            let a: f64 = atan.call((x, y)).unwrap();
            assert!(same(a, (binary[0].1)(x, y)), "atan({x:e}, {y:e})");
            let p: f64 = pow.call((x, y)).unwrap();
            assert!(same(p, (binary[1].1)(x, y)), "{x:e} ^ {y:e}");
        }
    }
}

/// REQ-WEB-005, SPEC §3.4: inside the sandboxed backend the same functions
/// give the libm bits. The script compares its results with exact hex
/// literals of the libm values computed here and reports the count of
/// mismatches as the score.
#[test]
fn req_web_005_sandboxed_backend_math_equals_libm() {
    let inputs = [0.5f64, -0.75, 1.25, 3.0, 1e-3, 123.456, 600.0];
    let mut src = String::from("function on_tick() local bad = 0\n");
    for &x in &inputs {
        let checks = [
            (format!("math.sin({})", hex(x)), libm::sin(x)),
            (format!("math.cos({})", hex(x)), libm::cos(x)),
            (format!("math.tan({})", hex(x)), libm::tan(x)),
            (format!("math.atan({}, 0.3)", hex(x)), libm::atan2(x, 0.3)),
            (format!("math.exp({})", hex(x)), libm::exp(x)),
            (
                format!("math.log({}, 7)", hex(x.abs())),
                libm::log(x.abs()) / libm::log(7.0),
            ),
            (
                format!("math.log({}, 2)", hex(x.abs())),
                libm::log2(x.abs()),
            ),
            (
                format!("math.log({}, 10)", hex(x.abs())),
                libm::log10(x.abs()),
            ),
            (format!("({}) ^ 1.7", hex(x.abs())), libm::pow(x.abs(), 1.7)),
        ];
        for (expr, want) in checks {
            src.push_str(&format!(
                "if {expr} ~= {} then bad = bad + 1 end\n",
                hex(want)
            ));
        }
    }
    src.push_str("pinball.set_score(1, bad) end");
    let mut b = LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), LuaConfig::default())
        .expect("script loads");
    let view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(1);
    let mut cmd = HostCommandQueue::default();
    b.on_tick(&mut HostCtx {
        view: &view,
        rng: &mut rng,
        cmd: &mut cmd,
    });
    assert!(!b.is_faulted(), "{:?}", b.last_error());
    assert_eq!(cmd.scores.as_slice(), &[(0, 0)], "mismatches");
}

/// An exact Lua hex literal for a finite `x` (`0x<integer mantissa>p<exp>`).
fn hex(x: f64) -> String {
    assert!(x.is_finite());
    let b = x.to_bits();
    let sign = if b >> 63 == 1 { "-" } else { "" };
    let e = ((b >> 52) & 0x7ff) as i64;
    let f = b & 0x000f_ffff_ffff_ffff;
    let (m, p) = if e == 0 {
        (f, -1074)
    } else {
        (f | 1 << 52, e - 1075)
    };
    format!("({sign}0x{m:x}p{p})")
}

proptest! {
    /// REQ-WEB-005, D9 (KHZ 32): on random bit patterns every case equals
    /// libm bit for bit.
    #[test]
    fn req_web_005_lua_math_equals_libm_on_random_bits(a in any::<u64>(), b in any::<u64>()) {
        let lua = lua();
        let cases = compiled(&lua);
        check_all(&cases, f64::from_bits(a), f64::from_bits(b));
    }
}
