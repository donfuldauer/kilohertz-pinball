#![cfg(feature = "lua")]
//! KP-073 (#167) black-box spec tests, REQ-WEB-005, D9 / SPEC §2.4, SPEC §3.4
//! (KHZ 32): Lua's transcendental math gives the bits of the Rust `libm`
//! crate (0.2.16) on every target, independent of the C library and the CPU;
//! `x ^ 2` is `x * x`; the exact functions (`sqrt floor ceil abs fmod`, `%`,
//! `//`) keep the C library's exact results.
//!
//! Method: a plain `mlua::Lua` (base, string and math libraries) over the
//! same vendored, patched Lua; inputs go in as a Lua table of floats and the
//! results come back as Lua numbers, compared with `f64::to_bits` (two NaNs
//! compare equal whatever their sign or payload). Each function gets at least
//! 20 000 inputs from a fixed-seed `Pcg32`: specials (zeros, subnormals, ±1,
//! the neighbours of ±pi/2, ±pi, huge, ±inf, NaN), uniform random bit
//! patterns, values uniform over the exponent range, and values over the
//! function's own domain.

use mlua::{Lua, LuaOptions, StdLib, Table, Value};
use pin_core::{Pcg32, Rng, SeedableRng};

fn lua() -> Lua {
    // Links pin_script (it provides the Rust libm ABI that lmathlib.c calls).
    let _ = pin_script::lua::LuaConfig::engine();
    Lua::new_with(StdLib::STRING | StdLib::MATH, LuaOptions::new()).expect("a plain Lua state")
}

fn up(x: f64) -> f64 {
    if x.is_nan() || x == f64::INFINITY {
        x
    } else if x == 0.0 {
        f64::from_bits(1)
    } else if x > 0.0 {
        f64::from_bits(x.to_bits() + 1)
    } else {
        f64::from_bits(x.to_bits() - 1)
    }
}

fn down(x: f64) -> f64 {
    -up(-x)
}

/// The special inputs every function gets.
fn specials() -> Vec<f64> {
    let half_pi = std::f64::consts::FRAC_PI_2;
    let pi = std::f64::consts::PI;
    let mut v = vec![
        0.0,
        -0.0,
        f64::from_bits(1),
        -f64::from_bits(1),
        f64::from_bits(0x000f_ffff_ffff_ffff),
        f64::from_bits(0x0008_0000_0000_0000),
        f64::MIN_POSITIVE,
        -f64::MIN_POSITIVE,
        1.0,
        -1.0,
        up(1.0),
        down(1.0),
        up(-1.0),
        down(-1.0),
        0.5,
        -0.5,
        2.0,
        10.0,
        f64::MAX,
        -f64::MAX,
        1e300,
        -1e300,
        1e-300,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NAN,
        -f64::NAN,
        709.782_712_893_384,
        709.79,
        -745.133_219_101_941_1,
        -745.2,
        1e22,
        4_503_599_627_370_496.0,
        9_007_199_254_740_992.0,
        std::f64::consts::E,
    ];
    for c in [half_pi, -half_pi, pi, -pi, pi / 4.0, -pi / 4.0, 2.0 * pi] {
        v.extend([down(down(c)), down(c), c, up(c), up(up(c))]);
    }
    v
}

/// At least `n` inputs: the specials, then random bit patterns, values
/// uniform over the exponent range, and `domain` values, in rotation.
fn inputs(seed: u64, n: usize, domain: &mut dyn FnMut(&mut Pcg32) -> f64) -> Vec<f64> {
    let mut r = Pcg32::seed_from_u64(seed);
    let mut v = specials();
    while v.len() < n {
        let x = match v.len() % 4 {
            0 => f64::from_bits(r.next_u64()),
            1 => {
                let sign = u64::from(r.next_u32() & 1) << 63;
                let exp = u64::from(r.next_u32() % 2047);
                f64::from_bits(sign | (exp << 52) | (r.next_u64() & 0x000f_ffff_ffff_ffff))
            }
            _ => domain(&mut r),
        };
        v.push(x);
    }
    v
}

/// Uniform in `[lo, hi)`.
fn uni(r: &mut Pcg32, lo: f64, hi: f64) -> f64 {
    lo + (hi - lo) * ((r.next_u64() >> 11) as f64 / (1u64 << 53) as f64)
}

fn same(a: f64, b: f64) -> bool {
    (a.is_nan() && b.is_nan()) || a.to_bits() == b.to_bits()
}

/// Runs the Lua expression `expr` (of `x`, `y`) over the inputs and returns
/// the results as Lua values.
fn run(l: &Lua, expr: &str, xs: &[f64], ys: &[f64]) -> Vec<Value> {
    let tx: Table = l.create_sequence_from(xs.iter().copied()).unwrap();
    let ty: Table = l.create_sequence_from(ys.iter().copied()).unwrap();
    let src = format!(
        "local xs, ys = ... local out = {{}} for i = 1, #xs do local x, y = xs[i], ys[i] out[i] = {expr} end return out"
    );
    let out: Vec<Value> = l.load(src).call((tx, ty)).unwrap();
    assert_eq!(out.len(), xs.len(), "{expr}");
    out
}

/// Compares the float results of `expr` with `want(x, y)`; returns
/// `(compared, mismatches)` and fills `bad` with the first few.
fn compare(
    l: &Lua,
    expr: &str,
    xs: &[f64],
    ys: &[f64],
    want: &dyn Fn(f64, f64) -> f64,
    bad: &mut Vec<String>,
) -> usize {
    let out = run(l, expr, xs, ys);
    let mut n = 0;
    for (i, v) in out.iter().enumerate() {
        let w = want(xs[i], ys[i]);
        let ok = matches!(v, Value::Number(g) if same(*g, w));
        if !ok {
            n += 1;
            if bad.len() < 10 {
                bad.push(format!(
                    "{expr} x={:016x} y={:016x}: lua {v:?}, want {:016x} ({w:e})",
                    xs[i].to_bits(),
                    ys[i].to_bits(),
                    w.to_bits()
                ));
            }
        }
    }
    n
}

const N: usize = 20_000;

/// REQ-WEB-005, D9, KHZ 32: the one-argument functions equal the libm crate.
#[test]
fn req_web_005_one_argument_math_equals_libm_crate() {
    let l = lua();
    type F = fn(f64) -> f64;
    let cases: [(&str, F, u64, f64, f64); 9] = [
        ("math.sin(x)", libm::sin, 1, -10.0, 10.0),
        ("math.cos(x)", libm::cos, 2, -10.0, 10.0),
        ("math.tan(x)", libm::tan, 3, -10.0, 10.0),
        ("math.asin(x)", libm::asin, 4, -1.0, 1.0),
        ("math.acos(x)", libm::acos, 5, -1.0, 1.0),
        ("math.exp(x)", libm::exp, 6, -750.0, 750.0),
        ("math.log(x)", libm::log, 7, 0.0, 1e6),
        ("math.log(x, 2)", libm::log2, 8, 0.0, 1e6),
        ("math.log(x, 10)", libm::log10, 9, 0.0, 1e6),
    ];
    let mut bad = Vec::new();
    let mut total = 0;
    for (expr, f, seed, lo, hi) in cases {
        let xs = inputs(seed, N, &mut |r| {
            if r.next_u32() % 2 == 0 {
                uni(r, lo, hi)
            } else {
                uni(r, -1e6, 1e6)
            }
        });
        let ys = vec![0.0; xs.len()];
        let n = compare(&l, expr, &xs, &ys, &|x, _| f(x), &mut bad);
        println!("{expr}: {} inputs, {n} differ from libm", xs.len());
        total += n;
    }
    // math.atan with one argument is atan2(x, 1) (Lua 5.4).
    let xs = inputs(10, N, &mut |r| uni(r, -100.0, 100.0));
    let ys = vec![0.0; xs.len()];
    let n = compare(
        &l,
        "math.atan(x)",
        &xs,
        &ys,
        &|x, _| libm::atan2(x, 1.0),
        &mut bad,
    );
    println!("math.atan(x): {} inputs, {n} differ from libm", xs.len());
    total += n;
    assert_eq!(total, 0, "Lua math differs from the libm crate: {bad:#?}");
}

/// Pairs: the cross product of the specials, then random pairs (half from
/// `domain`, half from the generic generators).
fn pairs(
    seed: u64,
    n: usize,
    domain: &mut dyn FnMut(&mut Pcg32) -> (f64, f64),
) -> (Vec<f64>, Vec<f64>) {
    let sp = specials();
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    for &a in &sp {
        for &b in &sp {
            xs.push(a);
            ys.push(b);
        }
    }
    let gx = inputs(seed, n, &mut |r| uni(r, -1e3, 1e3));
    let gy = inputs(seed ^ 0xffff, n, &mut |r| uni(r, -1e3, 1e3));
    let mut r = Pcg32::seed_from_u64(seed ^ 0x5555);
    let mut i = 0;
    while xs.len() < n + sp.len() * sp.len() {
        if i % 2 == 0 {
            let (a, b) = domain(&mut r);
            xs.push(a);
            ys.push(b);
        } else {
            xs.push(gx[i % gx.len()]);
            ys.push(gy[(i * 7) % gy.len()]);
        }
        i += 1;
    }
    (xs, ys)
}

/// REQ-WEB-005, D9, KHZ 32: `math.atan(y, x)` is libm `atan2(y, x)`;
/// `math.log(x, b)` for another base is `log(x) / log(b)`; `x ^ y` is libm
/// `pow(x, y)`, except `x ^ 2`, which is `x * x` exactly.
#[test]
fn req_web_005_two_argument_math_equals_libm_crate() {
    let l = lua();
    let mut bad = Vec::new();
    let mut total = 0;

    let (xs, ys) = pairs(21, N, &mut |r| (uni(r, -1e3, 1e3), uni(r, -1e3, 1e3)));
    let n = compare(
        &l,
        "math.atan(x, y)",
        &xs,
        &ys,
        &|y, x| libm::atan2(y, x),
        &mut bad,
    );
    println!("math.atan(y, x): {} inputs, {n} differ", xs.len());
    total += n;

    let (xs, ys) = pairs(22, N, &mut |r| (uni(r, 0.0, 1e6), uni(r, 0.01, 100.0)));
    let logb = |x: f64, b: f64| {
        if b == 2.0 {
            libm::log2(x)
        } else if b == 10.0 {
            libm::log10(x)
        } else {
            libm::log(x) / libm::log(b)
        }
    };
    let n = compare(&l, "math.log(x, y)", &xs, &ys, &logb, &mut bad);
    println!("math.log(x, b): {} inputs, {n} differ", xs.len());
    total += n;

    let (xs, ys) = pairs(23, N, &mut |r| match r.next_u32() % 3 {
        0 => (uni(r, 0.0, 100.0), uni(r, -30.0, 30.0)),
        1 => (uni(r, -100.0, 100.0), f64::from(r.next_u32() % 41) - 20.0),
        _ => (uni(r, -1e3, 1e3), 2.0),
    });
    let pow = |x: f64, y: f64| if y == 2.0 { x * x } else { libm::pow(x, y) };
    let n = compare(&l, "x ^ y", &xs, &ys, &pow, &mut bad);
    println!("x ^ y: {} inputs, {n} differ", xs.len());
    total += n;
    let squares = xs.len();
    let n = compare(&l, "x ^ 2", &xs, &ys, &|x, _| x * x, &mut bad);
    println!("x ^ 2: {squares} inputs, {n} differ from x * x");
    total += n;
    assert_eq!(total, 0, "Lua math differs from the libm crate: {bad:#?}");
}

/// REQ-WEB-005, KHZ 32: the compatibility functions (`math.sinh cosh tanh pow
/// ldexp frexp`) exist only in a compat build; where present, the
/// transcendental ones equal libm. The test reports which are present.
#[test]
fn req_web_005_compat_math_functions_equal_libm_where_present() {
    let l = lua();
    let present: Vec<String> = ["sinh", "cosh", "tanh", "pow", "ldexp", "frexp", "log10"]
        .iter()
        .filter(|f| {
            l.load(format!("return math.{f} ~= nil"))
                .eval::<bool>()
                .unwrap()
        })
        .map(|f| (*f).to_owned())
        .collect();
    println!("compat math functions present: {present:?}");
    let mut bad = Vec::new();
    let mut total = 0;
    type F = fn(f64) -> f64;
    for (name, f) in [
        ("sinh", libm::sinh as F),
        ("cosh", libm::cosh),
        ("tanh", libm::tanh),
    ] {
        if present.iter().any(|p| p == name) {
            let xs = inputs(30, N, &mut |r| uni(r, -720.0, 720.0));
            let ys = vec![0.0; xs.len()];
            total += compare(
                &l,
                &format!("math.{name}(x)"),
                &xs,
                &ys,
                &|x, _| f(x),
                &mut bad,
            );
        }
    }
    if present.iter().any(|p| p == "pow") {
        let (xs, ys) = pairs(31, N, &mut |r| (uni(r, 0.0, 100.0), uni(r, -30.0, 30.0)));
        total += compare(
            &l,
            "math.pow(x, y)",
            &xs,
            &ys,
            &|x, y| libm::pow(x, y),
            &mut bad,
        );
    }
    if present.iter().any(|p| p == "log10") {
        let xs = inputs(32, N, &mut |r| uni(r, 0.0, 1e6));
        let ys = vec![0.0; xs.len()];
        total += compare(
            &l,
            "math.log10(x)",
            &xs,
            &ys,
            &|x, _| libm::log10(x),
            &mut bad,
        );
    }
    assert_eq!(total, 0, "{bad:#?}");
}

/// REQ-WEB-005, KHZ 32: the exact functions keep the C library's (exact)
/// results: `math.sqrt`, `math.floor`, `math.ceil`, `math.abs`, `math.fmod`,
/// `%` and `//` on floats equal the plain Rust std results; `math.ldexp` and
/// `math.frexp` (compat build) equal the libm crate's exact results.
#[test]
fn req_web_005_exact_math_functions_equal_rust_std() {
    let l = lua();
    let mut bad = Vec::new();
    let mut total = 0;
    let xs = inputs(40, N, &mut |r| uni(r, -1e6, 1e6));
    let ys = vec![0.0; xs.len()];
    total += compare(&l, "math.sqrt(x)", &xs, &ys, &|x, _| x.sqrt(), &mut bad);
    total += compare(&l, "math.abs(x)", &xs, &ys, &|x, _| x.abs(), &mut bad);
    // floor / ceil return an integer when the result fits: compare values,
    // and bits when Lua returns a float.
    for (expr, f) in [
        ("math.floor(x)", f64::floor as fn(f64) -> f64),
        ("math.ceil(x)", f64::ceil),
    ] {
        for (i, v) in run(&l, expr, &xs, &ys).iter().enumerate() {
            let w = f(xs[i]);
            let ok = match v {
                Value::Integer(n) => {
                    w == *n as f64
                        && (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&w)
                }
                Value::Number(g) => same(*g, w),
                _ => false,
            };
            if !ok {
                total += 1;
                if bad.len() < 10 {
                    bad.push(format!(
                        "{expr} x={:016x}: {v:?} want {w:e}",
                        xs[i].to_bits()
                    ));
                }
            }
        }
    }
    let (xs, ys) = pairs(41, N, &mut |r| (uni(r, -1e6, 1e6), uni(r, -1e3, 1e3)));
    total += compare(&l, "math.fmod(x, y)", &xs, &ys, &|x, y| x % y, &mut bad);
    // Lua 5.4's float modulo: m = fmod(a, b), then m += b when m and b have
    // opposite signs (the result takes the divisor's sign).
    let lmod = |a: f64, b: f64| {
        let m = a % b;
        if (m > 0.0 && b < 0.0) || (m < 0.0 && b > 0.0) {
            m + b
        } else {
            m
        }
    };
    total += compare(&l, "x % y", &xs, &ys, &lmod, &mut bad);
    total += compare(&l, "x // y", &xs, &ys, &|x, y| (x / y).floor(), &mut bad);
    // ldexp / frexp (compat build only): exact, so the libm crate's exact
    // results are the oracle.
    let has = |f: &str| {
        l.load(format!("return math.{f} ~= nil"))
            .eval::<bool>()
            .unwrap()
    };
    if has("ldexp") {
        let es: Vec<f64> = (0..xs.len())
            .map(|i| ((i * 37) % 2300) as f64 - 1150.0)
            .collect();
        total += compare(
            &l,
            "math.ldexp(x, math.tointeger(y))",
            &xs,
            &es,
            &|x, e| libm::ldexp(x, e as i32),
            &mut bad,
        );
    }
    if has("frexp") {
        let (m, e): (Vec<Value>, Vec<Value>) = l
            .load("local xs = ... local m, e = {}, {} for i = 1, #xs do m[i], e[i] = math.frexp(xs[i]) end return m, e")
            .call(l.create_sequence_from(xs.iter().copied()).unwrap())
            .unwrap();
        for (i, x) in xs.iter().enumerate() {
            let (wm, we) = libm::frexp(*x);
            let ok = matches!(m[i], Value::Number(g) if same(g, wm))
                && (!x.is_finite() || matches!(e[i], Value::Integer(n) if n == i64::from(we)));
            if !ok {
                total += 1;
                if bad.len() < 10 {
                    bad.push(format!(
                        "math.frexp({:016x}) = {:?}, {:?}; want {wm:e}, {we}",
                        x.to_bits(),
                        m[i],
                        e[i]
                    ));
                }
            }
        }
    }
    assert_eq!(total, 0, "{bad:#?}");
}
