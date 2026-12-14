#![cfg(feature = "lua")]
//! KP-073 (#167) black-box spec test, REQ-WEB-005, D9 / SPEC §2.4, D10 KHZ 30,
//! 32 and 36: the S2 format, parse and libm dumps of the vendored Lua equal the
//! committed x86_64-linux native golden
//! (`spec_fixtures/kp073/dump_digests.txt`), on every target.
//!
//! The three dumps are built from the spike S2 generators (`floats.rs` of the
//! S2 tooling patch: the same seeds, the same `pin_core::Pcg32` draws, the
//! same Lua scripts), except that results are read back through mlua as exact
//! numbers (`f64::to_bits`) instead of `string.pack`:
//!
//! - `format`: 10 000 floats (edge list, random bit patterns, 1 396 random
//!   subnormals, short decimals, integers, halves, scaled mantissas), each
//!   through `tostring`, the 23 `string.format` conversions, `%q`, and the
//!   two `tonumber` round trips (of `tostring(x)` and of `%.17g`), one line
//!   per float;
//! - `parse`: 10 000 `tonumber` strings (decimal up to 200 characters,
//!   near-halfway 25-digit decimals, hexadecimal floats, edge strings), one
//!   line each: `nil`, `i<integer>` or the 16 hex digits of the float's bits;
//! - `libm`: 100 000 inputs each through `math.sin cos tan asin acos`,
//!   `math.atan` (1 and 2 arguments), `math.exp`, `math.log` (1 argument,
//!   base 2, base 10, other base) and `^`, one line of result bits each
//!   (a NaN is written `nan`, so a NaN's sign or payload cannot differ by
//!   target).
//!
//! The Lua state is a plain `mlua::Lua` over the same vendored, patched Lua
//! (base, string, table and math libraries; no engine sandbox), as in the
//! spike: these dumps test the number code of the Lua C library, which the
//! sandbox does not change.
//!
//! Each dump is hashed with FNV-1a 64 over its bytes (lines joined with
//! `\n`, a final `\n`) and printed as `<name> lines=<n> fnv1a64=<hex>`; the
//! libm dump is also printed per function (`libm_<f>`). `run_parity.sh`
//! (third_party/lua-src/khz-wasm/spec/kp073) compares those lines between the
//! native and the wasm32-wasip1 run. Set `KHZ_KP073_DUMP_DIR` to also write
//! the dumps and their inputs there (for `validate_dumps.sh`, which checks
//! the native dumps against Python, glibc and the libm crate).

use mlua::{Lua, LuaOptions, StdLib, Table, Value};
use pin_core::{Pcg32, Rng, SeedableRng};
use std::fmt::Write as _;

const GOLDEN: &str = include_str!("spec_fixtures/kp073/dump_digests.txt");

fn lua() -> Lua {
    // Links pin_script (it provides the Rust libm ABI, `khz_sin` ..., that
    // the patched lmathlib.c calls).
    let _ = pin_script::lua::LuaConfig::engine();
    Lua::new_with(
        StdLib::STRING | StdLib::TABLE | StdLib::MATH,
        LuaOptions::new(),
    )
    .expect("a plain Lua state")
}

/// FNV-1a 64 of `bytes`.
fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// `10^e` for `0 <= e < 12`, exact (the spike used `10f64.powi(e)`, which is
/// exact in this range; the table keeps the inputs free of `powi`).
const POW10: [f64; 12] = [
    1.0, 10.0, 100.0, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11,
];

/// `2^k` for `-1022 <= k <= 1023`, exact.
fn pow2(k: i32) -> f64 {
    f64::from_bits(((k + 1023) as u64) << 52)
}

/// The spike's `sample_floats(n, seed)`: an edge list, then random values of
/// seven kinds (NaNs dropped).
fn sample_floats(n: usize, seed: u64) -> Vec<f64> {
    let mut v = vec![
        0.0,
        -0.0,
        0.1,
        0.5,
        1.5,
        2.5,
        1e23,
        5e-324,
        2.225_073_858_507_201e-308,
        2.225_073_858_507_201_4e-308,
        f64::MAX,
        f64::MIN_POSITIVE,
        f64::EPSILON,
        1e15,
        1e16,
        123_456_789_012_345.67,
        9_007_199_254_740_993.0,
        0.300_000_000_000_000_04,
        f64::INFINITY,
        f64::NEG_INFINITY,
        1.0 / 3.0,
        9_223_372_036_854_775_808.0,
        -9_223_372_036_854_775_808.0,
        4.35,
        0.125,
        1e-5,
        1e-4,
        123_456.5,
        0.000_123_45,
    ];
    let mut r = Pcg32::seed_from_u64(seed);
    while v.len() < n {
        let x = match r.next_u32() % 7 {
            6 => {
                let b =
                    (r.next_u64() & 0x000f_ffff_ffff_ffff) | (u64::from(r.next_u32() & 1) << 63);
                f64::from_bits(b)
            }
            0 | 1 => f64::from_bits(r.next_u64()),
            2 => {
                let m = f64::from(r.next_u32() % 2_000_000) - 1_000_000.0;
                let e = r.next_u32() % 12;
                m / POW10[e as usize]
            }
            3 => {
                let raw = r.next_u64();
                let m = (raw >> (r.next_u32() % 64)) as f64;
                if r.next_u32() & 1 == 0 { m } else { -m }
            }
            4 => f64::from(r.next_u32() % 100_000) + 0.5,
            _ => {
                let m =
                    f64::from_bits((r.next_u64() & 0x000f_ffff_ffff_ffff) | 0x3ff0_0000_0000_0000);
                m * pow2((r.next_u32() % 200) as i32 - 100)
            }
        };
        if !x.is_nan() {
            v.push(x);
        }
    }
    v
}

/// The spike's FORMAT_SCRIPT, with the round-trip values returned as numbers.
const FORMAT_SCRIPT: &str = r#"
local xs = ...
local out, back, b17 = {}, {}, {}
local fmts = {'%.14g','%.17g','%a','%.3a','%.0a','%A','%e','%.3e','%.0e','%f','%.3f','%.0f','%g','%.3g','%.0g','%#g','%10.4f','%-24.10e','%+.5g','% .2e','%.20g','%.40e','%.60f'}
for i = 1, #xs do
  local x = xs[i]
  local parts = { tostring(x) }
  for _, f in ipairs(fmts) do parts[#parts + 1] = string.format(f, x) end
  if math.type(x) == 'float' and x == x then parts[#parts + 1] = string.format('%q', x) end
  out[i] = table.concat(parts, ' ')
  back[i] = tonumber(tostring(x)) or false
  b17[i] = tonumber(string.format('%.17g', x)) or false
end
return out, back, b17
"#;

/// A Lua number read back without loss: `nil` / `false`, `i<n>` for an
/// integer, else the float's bits.
fn num_text(v: &Value) -> String {
    match v {
        Value::Integer(i) => format!("i{i}"),
        Value::Number(f) if f.is_nan() => "nan".to_owned(),
        Value::Number(f) => format!("{:016x}", f.to_bits()),
        _ => "nil".to_owned(),
    }
}

/// The bits of a round-trip value as the spike printed them
/// (`string.pack('<d', v)` turns an integer into a float first).
fn as_float_bits(v: &Value) -> String {
    match v {
        Value::Integer(i) => format!("{:016x}", (*i as f64).to_bits()),
        Value::Number(f) => format!("{:016x}", f.to_bits()),
        _ => "nil".to_owned(),
    }
}

fn format_dump(xs: &[f64]) -> Vec<String> {
    let lua = lua();
    let t: Table = lua.create_sequence_from(xs.iter().copied()).expect("table");
    let (out, back, b17): (Vec<String>, Vec<Value>, Vec<Value>) = lua
        .load(FORMAT_SCRIPT)
        .call(t)
        .expect("the format script runs");
    assert_eq!(out.len(), xs.len());
    out.iter()
        .zip(back.iter().zip(&b17))
        .map(|(l, (a, b))| format!("{l} {} {}", as_float_bits(a), as_float_bits(b)))
        .collect()
}

/// The spike's `sample_strings(n, seed)`.
fn sample_strings(n: usize, seed: u64) -> Vec<String> {
    let mut v: Vec<String> = [
        "0x1p-1074",
        "0x1p-1075",
        "0x1.8p-1074",
        "2.2250738585072011e-308",
        "2.2250738585072012e-308",
        "9007199254740993",
        "9007199254740992.5",
        "9007199254740993.0000000001",
        "1e400",
        "-1e400",
        "1e-400",
        "4.9406564584124654e-324",
        "2.4703282292062327e-324",
        "2.4703282292062328e-324",
        "0x1.fffffffffffff8p1023",
        "0x1.fffffffffffff7p1023",
        "1.7976931348623158e308",
        "1.7976931348623157e308",
        "0x.8p1",
        ".5",
        "5.",
        "0x10",
        "0xA.8p0",
        "  42  ",
        "1e",
        "0x",
        "0x1p",
        "1e+",
        "+.e1",
        "0.1e-0",
        "1E5",
        "0X1P4",
        "00000000000000000000000000001",
        "-0",
        "-0x0p0",
        "123456789012345678901234567890",
        "0.000000000000000000000000000000000001",
    ]
    .iter()
    .map(|s| (*s).to_string())
    .collect();
    let mut r = Pcg32::seed_from_u64(seed);
    while v.len() < n {
        let mut s = String::new();
        match r.next_u32() % 5 {
            0 | 1 => {
                if r.next_u32() % 4 == 0 {
                    s.push('-');
                }
                let digits = 1 + r.next_u32() % 40;
                for i in 0..digits {
                    s.push(char::from(b'0' + (r.next_u32() % 10) as u8));
                    if i == r.next_u32() % 20 {
                        s.push('.');
                    }
                }
                if r.next_u32() % 2 == 0 {
                    let _ = write!(s, "e{}", (r.next_u32() % 700) as i32 - 350);
                }
            }
            2 => {
                let x = f64::from_bits(r.next_u64() & 0x7fef_ffff_ffff_ffff);
                let y = f64::from_bits(x.to_bits() + 1);
                let _ = write!(s, "{:.25e}", (x / 2.0) + (y / 2.0));
            }
            3 => {
                let a = r.next_u32() % 0x1f;
                let b = r.next_u64();
                let e = (r.next_u32() % 2200) as i32 - 1100;
                let _ = write!(s, "0x{a:x}.{b:x}p{e}");
            }
            _ => {
                let len = 50 + r.next_u32() % 150;
                s.push_str("0.");
                for _ in 0..len {
                    s.push(char::from(b'0' + (r.next_u32() % 10) as u8));
                }
            }
        }
        if s.len() <= 200 {
            v.push(s);
        }
    }
    v
}

fn parse_dump(ss: &[String]) -> Vec<String> {
    let lua = lua();
    let t: Table = lua
        .create_sequence_from(ss.iter().map(String::as_str))
        .expect("table");
    let out: Vec<Value> = lua
        .load("local ss = ... local out = {} for i = 1, #ss do out[i] = tonumber(ss[i]) or false end return out")
        .call(t)
        .expect("the parse script runs");
    assert_eq!(out.len(), ss.len());
    out.iter().map(num_text).collect()
}

/// The libm dump's functions: name, Lua expression of `x` and `y`.
const LIBM_FUNCS: [(&str, &str); 13] = [
    ("sin", "math.sin(x)"),
    ("cos", "math.cos(x)"),
    ("tan", "math.tan(x)"),
    ("asin", "math.asin(x)"),
    ("acos", "math.acos(x)"),
    ("atan", "math.atan(x)"),
    ("atan2", "math.atan(x, y)"),
    ("exp", "math.exp(x)"),
    ("log", "math.log(x)"),
    ("log2", "math.log(x, 2)"),
    ("log10", "math.log(x, 10)"),
    ("logb", "math.log(x, y)"),
    ("pow", "x ^ y"),
];

/// The spike's `libm_inputs(name, n)`.
fn libm_inputs(name: &str, n: usize) -> (Vec<f64>, Vec<f64>) {
    let mut r = Pcg32::seed_from_u64(
        0x5eed_11b0 ^ name.len() as u64 ^ (u64::from(name.as_bytes()[0]) << 8),
    );
    let mut uni =
        |lo: f64, hi: f64| lo + (hi - lo) * ((r.next_u64() >> 11) as f64 / (1u64 << 53) as f64);
    let mut xs = Vec::with_capacity(n);
    let mut ys = Vec::with_capacity(n);
    for i in 0..n {
        let (x, y) = match name {
            "asin" | "acos" => (uni(-1.0, 1.0), 0.0),
            "exp" => (uni(-700.0, 700.0), 0.0),
            "log" | "log2" | "log10" => {
                if i % 2 == 0 {
                    (uni(0.0, 10.0), 0.0)
                } else {
                    (uni(0.0, 1e300), 0.0)
                }
            }
            "logb" => {
                let x = uni(0.0, 1e6);
                (x, uni(0.01, 100.0))
            }
            "pow" => {
                let x = uni(0.0, 100.0);
                (x, uni(-30.0, 30.0))
            }
            "atan2" => {
                let x = uni(-1e3, 1e3);
                (x, uni(-1e3, 1e3))
            }
            _ => {
                if i % 3 == 0 {
                    (uni(-10.0, 10.0), 0.0)
                } else if i % 3 == 1 {
                    (uni(-1e6, 1e6), 0.0)
                } else {
                    (uni(-1e18, 1e18), 0.0)
                }
            }
        };
        xs.push(x);
        ys.push(y);
    }
    (xs, ys)
}

/// The independent oracle: the Rust `libm` crate (D9, SPEC §2.4, KHZ 32),
/// with Lua's own rules (`math.atan(x)` is `atan2(x, 1)`, `x ^ 2` is `x * x`,
/// `math.log(x, b)` for another base is `log(x) / log(b)`).
fn libm_reference(name: &str, x: f64, y: f64) -> f64 {
    match name {
        "sin" => libm::sin(x),
        "cos" => libm::cos(x),
        "tan" => libm::tan(x),
        "asin" => libm::asin(x),
        "acos" => libm::acos(x),
        "atan" => libm::atan2(x, 1.0),
        "atan2" => libm::atan2(x, y),
        "exp" => libm::exp(x),
        "log" => libm::log(x),
        "log2" => libm::log2(x),
        "log10" => libm::log10(x),
        "logb" => {
            if y == 2.0 {
                libm::log2(x)
            } else if y == 10.0 {
                libm::log10(x)
            } else {
                libm::log(x) / libm::log(y)
            }
        }
        "pow" => {
            if y == 2.0 {
                x * x
            } else {
                libm::pow(x, y)
            }
        }
        _ => unreachable!("unknown function {name}"),
    }
}

const LIBM_N: usize = 100_000;

/// The libm dump of one function: the result lines, plus the number of
/// results that differ from the libm crate (with the first such line).
fn libm_dump(name: &str, expr: &str) -> (Vec<String>, usize, Option<String>) {
    let lua = lua();
    let (xs, ys) = libm_inputs(name, LIBM_N);
    let tx: Table = lua.create_sequence_from(xs.iter().copied()).expect("table");
    let ty: Table = lua.create_sequence_from(ys.iter().copied()).expect("table");
    let src = format!(
        "local xs, ys = ... local out = {{}} for i = 1, #xs do local x, y = xs[i], ys[i] out[i] = {expr} end return out"
    );
    let rs: Vec<Value> = lua.load(src).call((tx, ty)).expect("the libm script runs");
    assert_eq!(rs.len(), LIBM_N, "{name}");
    let mut bad = 0;
    let mut first = None;
    let lines = rs
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let text = num_text(v);
            let want = libm_reference(name, xs[i], ys[i]);
            let ok = match v {
                Value::Number(f) => (f.is_nan() && want.is_nan()) || f.to_bits() == want.to_bits(),
                _ => false,
            };
            if !ok {
                bad += 1;
                first.get_or_insert_with(|| {
                    format!(
                        "{name}({:016x}, {:016x}): lua {text}, libm {:016x}",
                        xs[i].to_bits(),
                        ys[i].to_bits(),
                        want.to_bits()
                    )
                });
            }
            text
        })
        .collect();
    (lines, bad, first)
}

fn bytes_of(lines: &[String]) -> Vec<u8> {
    let mut s = String::with_capacity(lines.iter().map(|l| l.len() + 1).sum());
    for l in lines {
        s.push_str(l);
        s.push('\n');
    }
    s.into_bytes()
}

fn digest_line(name: &str, lines: &[String]) -> String {
    format!(
        "{name} lines={} fnv1a64={:016x}",
        lines.len(),
        fnv1a64(&bytes_of(lines))
    )
}

/// Writes `name` to `$KHZ_KP073_DUMP_DIR` when that is set (validation runs).
fn export(name: &str, lines: &[String]) {
    if let Some(dir) = std::env::var_os("KHZ_KP073_DUMP_DIR") {
        let p = std::path::Path::new(&dir).join(name);
        std::fs::write(&p, bytes_of(lines))
            .unwrap_or_else(|e| panic!("write {}: {e}", p.display()));
    }
}

/// The golden digest line for `name`.
fn golden(name: &str) -> Option<&'static str> {
    GOLDEN
        .lines()
        .filter(|l| !l.starts_with('#'))
        .find(|l| l.split_whitespace().next() == Some(name))
}

fn check_golden(lines: &[(String, String)]) {
    let mut bad = Vec::new();
    for (name, got) in lines {
        println!("{got}");
        match golden(name) {
            Some(want) if want.trim() == got => {}
            Some(want) => bad.push(format!("{name}: got `{got}`, golden `{}`", want.trim())),
            None => bad.push(format!("{name}: no golden line (got `{got}`)")),
        }
    }
    assert!(bad.is_empty(), "dumps differ from the golden: {bad:#?}");
}

/// REQ-WEB-005, D9, SPEC §2.4, KHZ 30 and 36: the format dump (10 000 floats
/// × `tostring`, 23 conversions, `%q`, 2 round trips) equals the golden. Also
/// checks the input set is the spike's (1 396 subnormals) and that every
/// round trip gives the input's bits back.
#[test]
fn req_web_005_format_dump_equals_native_golden() {
    let xs = sample_floats(10_000, 0x5eed_f10a);
    let subnormals = xs
        .iter()
        .filter(|x| **x != 0.0 && x.abs() < f64::MIN_POSITIVE)
        .count();
    assert_eq!(
        subnormals, 1_396,
        "the spike's input set has 1 396 subnormals"
    );
    let lines = format_dump(&xs);
    export(
        "format_inputs.txt",
        &xs.iter()
            .map(|x| format!("{:016x}", x.to_bits()))
            .collect::<Vec<_>>(),
    );
    export("format.txt", &lines);
    let mut bad_rt = Vec::new();
    for (x, l) in xs.iter().zip(&lines) {
        let w: Vec<&str> = l.rsplitn(3, ' ').collect();
        let want = format!("{:016x}", x.to_bits());
        // %.17g always round-trips a finite float (tostring, %.14g, only when
        // 14 digits suffice; "-0" reads back as the integer 0, and "inf" is
        // not a Lua numeral).
        if x.is_finite() && w[0] != want && !(*x == 0.0 && w[0] == "0000000000000000") {
            bad_rt.push(format!("%.17g round trip of {want}: {}", w[0]));
        }
    }
    assert!(bad_rt.is_empty(), "{bad_rt:#?}");
    let fields: usize = lines
        .iter()
        .map(|l| l.split(' ').filter(|f| !f.is_empty()).count())
        .sum();
    println!("format fields(space-separated)={fields}");
    check_golden(&[("format".to_owned(), digest_line("format", &lines))]);
}

/// REQ-WEB-005, D9, KHZ 30: the parse dump (10 000 `tonumber` strings) equals
/// the golden.
#[test]
fn req_web_005_parse_dump_equals_native_golden() {
    let ss = sample_strings(10_000, 0x5eed_57d0);
    let lines = parse_dump(&ss);
    export("parse_inputs.txt", &ss);
    export("parse.txt", &lines);
    check_golden(&[("parse".to_owned(), digest_line("parse", &lines))]);
}

/// REQ-WEB-005, D9, SPEC §2.4 / §3.4, KHZ 32: the libm dump (13 functions ×
/// 100 000 inputs) equals the libm crate bit for bit and the golden.
#[test]
fn req_web_005_libm_dump_equals_libm_crate_and_native_golden() {
    let mut all = Vec::new();
    let mut digests = Vec::new();
    let mut bad = Vec::new();
    for (name, expr) in LIBM_FUNCS {
        let (lines, nbad, first) = libm_dump(name, expr);
        if nbad != 0 {
            bad.push(format!(
                "{name}: {nbad} of {LIBM_N} differ from libm; first {first:?}"
            ));
        }
        digests.push((
            format!("libm_{name}"),
            digest_line(&format!("libm_{name}"), &lines),
        ));
        all.extend(lines.into_iter().map(|l| format!("{name} {l}")));
    }
    export("libm.txt", &all);
    digests.insert(0, ("libm".to_owned(), digest_line("libm", &all)));
    assert!(
        bad.is_empty(),
        "LIBM_MISMATCH: Lua math differs from the libm crate: {bad:#?}"
    );
    check_golden(&digests);
}

/// The FNV-1a 64 implementation matches its published test vectors.
#[test]
fn fnv1a64_matches_reference_vectors() {
    assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
    assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
    assert_eq!(fnv1a64(b"foobar"), 0x8594_4171_f739_67e8);
}
