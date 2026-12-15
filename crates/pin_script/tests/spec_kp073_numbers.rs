#![cfg(feature = "lua")]
//! KP-073 (#167) black-box spec tests, REQ-WEB-005, SPEC D10 KHZ 30 and 36,
//! D9 / SPEC §2.4: Lua number text and parsing are the same on every target.
//!
//! - hexadecimal numerals (`tonumber` and source literals) are correctly
//!   rounded (round to nearest, ties to even; overflow to ±inf; underflow
//!   through the subnormals to ±0) and equal Python's `float.fromhex`, also on
//!   the 4 subnormal vectors where glibc's `strtod` is wrong;
//! - `string.format('%a')` and its flags, width and precision give glibc's
//!   text (`spec_fixtures/kp073/format_a_expected.txt`, generated from glibc
//!   `snprintf` by `third_party/lua-src/khz-wasm/spec/kp073/gen_format_fixture.sh`);
//! - NaN text never has a sign (KHZ 36), infinities keep theirs, and the rest
//!   of the number text is stock Lua 5.4;
//! - a float-to-string conversion still costs what patch 15 charges.
//!
//! Method: most tests run a plain `mlua::Lua` (base, string and math
//! libraries only) over the same vendored, patched Lua and read results back
//! as exact numbers (`f64::to_bits`) or strings. The NaN text and the
//! conversion cost are also checked inside a `LuaScriptBackend` with
//! `LuaConfig::engine()` (the sandboxed engine state).

use mlua::{Lua, LuaOptions, StdLib, Value};
use pin_core::{
    HostCommandQueue, HostCtx, HostView, Pcg32, Rng, ScriptError, SeedableRng, TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};
use proptest::prelude::*;
use std::ffi::{CString, c_char};

const VECTORS: &str = include_str!("spec_fixtures/kp073/glibc_wrong_subnormal_vectors.txt");
const FORMAT_A: &str = include_str!("spec_fixtures/kp073/format_a_expected.txt");

unsafe extern "C" {
    /// The product's hexadecimal numeral reader (lkhznum.c, KHZ 30).
    fn khz_strx2number(s: *const c_char, endptr: *mut *mut c_char) -> f64;
    /// The C library's `strtod` (glibc natively, wasi-libc on wasm32).
    fn strtod(s: *const c_char, endptr: *mut *mut c_char) -> f64;
}

fn lua() -> Lua {
    // Links pin_script (it provides the Rust libm ABI that lmathlib.c calls).
    let _ = LuaConfig::engine();
    Lua::new_with(StdLib::STRING | StdLib::MATH, LuaOptions::new()).expect("a plain Lua state")
}

/// `tonumber(s)` in `l`.
fn tonumber(l: &Lua, s: &str) -> Value {
    l.load("return tonumber((...))")
        .call::<Value>(s)
        .expect("tonumber runs")
}

/// Evaluates the Lua expression `expr` (a source literal) in `l`.
fn eval(l: &Lua, expr: &str) -> Value {
    l.load(format!("return {expr}"))
        .eval::<Value>()
        .unwrap_or_else(|e| panic!("`{expr}` must compile and run: {e}"))
}

/// The float bits of `v`; panics on anything but a float.
fn float_bits(v: &Value, what: &str) -> u64 {
    match v {
        Value::Number(f) => f.to_bits(),
        other => panic!("{what}: expected a float, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// An independent reference reader for hexadecimal numerals: exact big-integer
// arithmetic, round to nearest, ties to even (the IEEE 754 default, Python's
// float.fromhex). Grammar: [space][sign]0x<hex>[.<hex>][p[sign]<dec>][space].

fn ref_hex(s: &str) -> Option<f64> {
    let t = s.trim_matches(|c: char| " \t\n\u{b}\u{c}\r".contains(c));
    let (neg, t) = match t.as_bytes().first()? {
        b'-' => (true, &t[1..]),
        b'+' => (false, &t[1..]),
        _ => (false, t),
    };
    let t = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X"))?;
    let (mant, exp) = match t.find(['p', 'P']) {
        Some(i) => (&t[..i], Some(&t[i + 1..])),
        None => (t, None),
    };
    let (ip, fp) = match mant.find('.') {
        Some(i) => (&mant[..i], &mant[i + 1..]),
        None => (mant, ""),
    };
    if ip.is_empty() && fp.is_empty() {
        return None;
    }
    let mut nibbles = Vec::new();
    for c in ip.chars().chain(fp.chars()) {
        nibbles.push(c.to_digit(16)? as u8);
    }
    let mut e: i64 = match exp {
        None => 0,
        Some(x) => {
            let (en, digits) = match x.as_bytes().first()? {
                b'-' => (true, &x[1..]),
                b'+' => (false, &x[1..]),
                _ => (false, x),
            };
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let v = digits.parse::<i64>().unwrap_or(i64::MAX / 4).min(1 << 40);
            if en { -v } else { v }
        }
    };
    e -= 4 * fp.len() as i64;
    // Bits of the integer M (MSB first), value = M * 2^e.
    let bits: Vec<u8> = nibbles
        .iter()
        .flat_map(|n| (0..4).rev().map(move |k| (n >> k) & 1))
        .skip_while(|b| *b == 0)
        .collect();
    let sign = if neg { 1u64 << 63 } else { 0 };
    if bits.is_empty() {
        return Some(f64::from_bits(sign));
    }
    let len = bits.len() as i64;
    let msb = len - 1 + e; // exponent of the leading bit
    // Number of significant bits kept: 53 for normals, fewer for subnormals.
    let keep = if msb >= -1022 { 53 } else { msb + 1074 + 1 };
    let bit = |i: i64| -> u64 {
        // i-th bit from the MSB (0-based); zero beyond the end.
        if i < len {
            u64::from(bits[i as usize])
        } else {
            0
        }
    };
    let mut q: u64 = 0;
    for i in 0..keep.max(0) {
        q = (q << 1) | bit(i);
    }
    let (round, sticky) = if keep < 0 {
        (0, true)
    } else {
        (bit(keep), (keep + 1..len).any(|i| bit(i) == 1))
    };
    if round == 1 && (sticky || q & 1 == 1) {
        q += 1;
    }
    if msb >= -1022 {
        let mut m = msb;
        if q == 1 << 53 {
            q >>= 1;
            m += 1;
        }
        if m > 1023 {
            return Some(f64::from_bits(sign | 0x7ff0_0000_0000_0000));
        }
        Some(f64::from_bits(
            sign | (((m + 1023) as u64) << 52) | (q - (1 << 52)),
        ))
    } else {
        // Subnormal (q <= 2^52; q == 2^52 is the smallest normal's bits).
        Some(f64::from_bits(sign | q))
    }
}

/// The reference reader agrees with Python `float.fromhex` on hand-checked
/// values (bits computed with `python3 -I`).
#[test]
fn reference_reader_matches_python_vectors() {
    for (s, want) in [
        ("0x1.8p3", 0x4028_0000_0000_0000u64),
        ("0x1p-1075", 0),
        ("0x1.8p-1074", 2),
        ("0x1.00000000000018p0", 0x3ff0_0000_0000_0002),
        ("0x1.fffffffffffff7ffffp1023", 0x7fef_ffff_ffff_ffff),
        ("0x1.fffffffffffff8p1023", 0x7ff0_0000_0000_0000),
        (
            "0x123456789abcdef0123456789abcdef0p-100",
            0x4172_3456_789a_bcdf,
        ),
        ("0X.7fda644d5dd216p-1021", 0x000f_fb4c_89ab_ba43),
        ("-0x0f030e6.d5803a14p-1047", 0x8007_8187_36ac_01d1),
    ] {
        assert_eq!(ref_hex(s).map(f64::to_bits), Some(want), "{s}");
    }
}

// ---------------------------------------------------------------------------
// Requirement 2: the 4 glibc-wrong subnormal vectors.

fn vectors() -> Vec<(&'static str, u64, u64)> {
    let v: Vec<_> = VECTORS
        .lines()
        .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
        .map(|l| {
            let f: Vec<&str> = l.split_whitespace().collect();
            (
                f[0],
                u64::from_str_radix(f[1], 16).expect("bits"),
                u64::from_str_radix(f[2], 16).expect("bits"),
            )
        })
        .collect();
    assert_eq!(v.len(), 4, "the fixture holds the 4 vectors");
    v
}

/// REQ-WEB-005, KHZ 30 (req 2a): the C reader `khz_strx2number` returns
/// Python's bits for the 4 vectors, consumes the whole numeral, and each
/// result is subnormal.
#[test]
fn req_web_005_khz_strx2number_gives_python_bits_on_glibc_wrong_vectors() {
    for (s, want, _) in vectors() {
        let c = CString::new(s).unwrap();
        let mut end: *mut c_char = std::ptr::null_mut();
        // SAFETY: `c` is a valid NUL-terminated string; `end` is a valid out-pointer.
        let got = unsafe { khz_strx2number(c.as_ptr(), &mut end) };
        let used = end as usize - c.as_ptr() as usize;
        assert_eq!(got.to_bits(), want, "{s}: khz {:016x}", got.to_bits());
        assert_eq!(used, s.len(), "{s}: endptr");
        assert_eq!(want & 0x7ff0_0000_0000_0000, 0, "{s} is subnormal");
        assert_eq!(
            ref_hex(s).map(f64::to_bits),
            Some(want),
            "{s}: reference reader"
        );
    }
}

/// REQ-WEB-005, KHZ 30 (req 2b): the C library's `strtod` differs from
/// Python on each vector (glibc truncates). The host-library half is
/// informational only: glibc builds differ (the CI runner's `strtod` is
/// correct on all 4, the dev container's is wrong on all 4), so it is printed,
/// never asserted. The deterministic assertion is on the fixture data: the
/// recorded glibc bits differ from Python's on every vector.
#[test]
fn req_web_005_c_library_strtod_is_the_wrong_one_on_the_vectors() {
    let mut differ = 0;
    for (s, want, glibc) in vectors() {
        assert_ne!(glibc, want, "{s}: fixture glibc bits differ from Python's");
        let c = CString::new(s).unwrap();
        // SAFETY: `c` is a valid NUL-terminated string; a null endptr is allowed.
        let got = unsafe { strtod(c.as_ptr(), std::ptr::null_mut()) }.to_bits();
        if got == want {
            println!(
                "NOTE: this C library's strtod is right on {s}; skipping the glibc-differs half"
            );
        } else {
            println!("{s}: strtod {got:016x}, Python {want:016x} (fixture glibc {glibc:016x})");
            differ += 1;
        }
    }
    println!("host strtod differs from Python on {differ} of 4 vectors (informational)");
}

/// REQ-WEB-005, KHZ 30 (req 2c): in Lua, `tonumber(s)` and the source literal
/// give Python's bits; read back exactly (`f64::to_bits`), and also checked
/// in Lua against the neighbours with `string.format('%a')`, which detects a
/// one-ulp error.
#[test]
fn req_web_005_lua_tonumber_and_literal_give_python_bits_on_vectors() {
    let l = lua();
    for (s, want, _) in vectors() {
        assert_eq!(float_bits(&tonumber(&l, s), s), want, "tonumber('{s}')");
        assert_eq!(float_bits(&eval(&l, s), s), want, "literal {s}");
        let a: String = l
            .load(format!("return string.format('%a', {s})"))
            .eval()
            .unwrap();
        let expect = glibc_a(f64::from_bits(want));
        assert_eq!(a, expect, "%a of literal {s}");
    }
}

/// glibc's `%a` text of a finite `x` (normal or subnormal), built in Rust from
/// the bits: `0x1.<hex>p<e>` / `0x0.<hex>p-1022`, trailing zeros dropped.
fn glibc_a(x: f64) -> String {
    let b = x.to_bits();
    let sign = if b >> 63 == 1 { "-" } else { "" };
    let e = ((b >> 52) & 0x7ff) as i64;
    let m = b & 0x000f_ffff_ffff_ffff;
    let (lead, exp) = if e == 0 {
        (0, if m == 0 { 0 } else { -1022 })
    } else {
        (1, e - 1023)
    };
    let mut frac = format!("{m:013x}");
    while frac.ends_with('0') {
        frac.pop();
    }
    let dot = if frac.is_empty() {
        String::new()
    } else {
        format!(".{frac}")
    };
    format!("{sign}0x{lead}{dot}p{exp:+}")
}

// ---------------------------------------------------------------------------
// Requirement 3a: hexadecimal numerals.

/// Numerals with their Python-checked bits (`python3 -I`, `float.fromhex`).
const HEX_CASES: [(&str, u64); 34] = [
    ("0x1.8p3", 0x4028_0000_0000_0000),
    ("0x.8", 0x3fe0_0000_0000_0000),
    ("0x8.", 0x4020_0000_0000_0000),
    ("0x.8p1", 0x3ff0_0000_0000_0000),
    ("0x0000000000000000000000000001.8p0", 0x3ff8_0000_0000_0000),
    ("0x1p+3", 0x4020_0000_0000_0000),
    ("0x1p-1", 0x3fe0_0000_0000_0000),
    ("0x1p-1074", 0x0000_0000_0000_0001),
    ("0x1p-1075", 0x0000_0000_0000_0000),
    ("0x1.0000000000001p-1075", 0x0000_0000_0000_0001),
    ("0x1p1023", 0x7fe0_0000_0000_0000),
    ("0x1p1024", 0x7ff0_0000_0000_0000),
    ("-0x1p1024", 0xfff0_0000_0000_0000),
    ("0x0.0000000000001p-1022", 0x0000_0000_0000_0001),
    ("0x0.fffffffffffffp-1022", 0x000f_ffff_ffff_ffff),
    ("0x1p-1022", 0x0010_0000_0000_0000),
    ("0x1.fffffffffffffp1023", 0x7fef_ffff_ffff_ffff),
    ("0x1.fffffffffffff8p1023", 0x7ff0_0000_0000_0000),
    ("-0x1.8p3", 0xc028_0000_0000_0000),
    ("-0x0p0", 0x8000_0000_0000_0000),
    ("0x1p-1080", 0x0000_0000_0000_0000),
    ("-0x1p-1080", 0x8000_0000_0000_0000),
    // Long mantissas (20-40 hex digits).
    ("0x1.23456789abcdef0123456789p0", 0x3ff2_3456_789a_bcdf),
    (
        "0x123456789abcdef0123456789abcdef0p-100",
        0x4172_3456_789a_bcdf,
    ),
    (
        "0x1.fffffffffffff7ffffffffffffffffffffp0",
        0x3fff_ffff_ffff_ffff,
    ),
    (
        "0x1.fffffffffffff800000000000000000001p0",
        0x4000_0000_0000_0000,
    ),
    (
        "0xffffffffffffffffffffffffffffffffffffffffp-160",
        0x3ff0_0000_0000_0000,
    ),
    // Exactly halfway between two doubles: ties go to the even one.
    ("0x1.00000000000008p0", 0x3ff0_0000_0000_0000),
    ("0x1.00000000000018p0", 0x3ff0_0000_0000_0002),
    (
        "0x1.000000000000080000000000000000p0",
        0x3ff0_0000_0000_0000,
    ),
    (
        "0x1.0000000000000800000000000000001p0",
        0x3ff0_0000_0000_0001,
    ),
    ("0x1.8p-1074", 0x0000_0000_0000_0002),
    ("0x1.4p-1073", 0x0000_0000_0000_0002),
    ("0x1.cp-1073", 0x0000_0000_0000_0004),
];

/// REQ-WEB-005, KHZ 30: `tonumber` and source literals read hexadecimal
/// numerals correctly rounded (long mantissas, leading zeros, `0x.8`, `0x8.`,
/// exponents up to overflow, subnormals, halfway ties to even, signs).
#[test]
fn req_web_005_hex_numerals_are_correctly_rounded() {
    let l = lua();
    assert_eq!(
        float_bits(&tonumber(&l, "0x1.8p3"), "0x1.8p3"),
        12.0f64.to_bits()
    );
    let mut bad = Vec::new();
    for (s, want) in HEX_CASES {
        assert_eq!(
            ref_hex(s).map(f64::to_bits),
            Some(want),
            "reference reader on {s}"
        );
        let t = tonumber(&l, s);
        let lit = eval(&l, &format!("({s})"));
        for (how, v) in [("tonumber", &t), ("literal", &lit)] {
            match v {
                Value::Number(f) if f.to_bits() == want => {}
                other => bad.push(format!("{how} {s}: {other:?}, want {want:016x}")),
            }
        }
        // With whitespace around it, tonumber reads the same value.
        let ws = tonumber(&l, &format!(" \t{s}\n "));
        if !matches!(ws, Value::Number(f) if f.to_bits() == want) {
            bad.push(format!("tonumber with spaces {s}: {ws:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}

/// REQ-WEB-005, #493. Each hex place shifts the leading one by four
/// bits. Check both directions of cancellation on native and wasm32.
#[test]
fn req_web_005_hex_exponents_cancel_long_mantissas() {
    let l = lua();
    let check = |s: String, want: f64| {
        let label = &s[s.len().saturating_sub(20)..];
        // KHZ caps the runtime tonumber scan at 200 bytes. The source
        // lexer still uses the shared reader on the full numeral.
        let literal = eval(&l, &format!("({s})"));
        assert_eq!(float_bits(&literal, label), want.to_bits(), "...{label}");
        if s.len() <= 200 {
            assert_eq!(float_bits(&tonumber(&l, &s), label), want.to_bits());
        }
        l.gc_collect().unwrap();
    };
    let zeros = "0".repeat(25_000);
    let overflow = format!("0x0.{zeros}1p1000080");
    assert!(matches!(tonumber(&l, &overflow), Value::Nil));
    check(overflow, f64::INFINITY);
    check(format!("-0x1{zeros}0p-1000080"), -0.0);
    let digits = "9".repeat(195);
    check(format!("0x1p+{digits}"), f64::INFINITY);
    check(format!("0x1p-{digits}"), 0.0);
    assert!(matches!(
        tonumber(&l, &format!("0x1p{digits}x")),
        Value::Nil
    ));
    let huge = "9".repeat(2_000);
    check(format!("-0x0.{zeros}1p+{huge}"), f64::NEG_INFINITY);
    check(format!("0x1{zeros}0p-{huge}"), 0.0);
    check(format!("-0x0p{huge}"), -0.0);

    // Beyond the old six-digit prefix, preserve exact cancellation and
    // rounding at the normal, subnormal and overflow boundaries.
    let zeros = "0".repeat(250_000);
    for (power, want) in [
        (-1075, 0.0),
        (-1074, f64::from_bits(1)),
        (-1022, f64::MIN_POSITIVE),
        (0, 1.0),
        (1023, f64::from_bits(0x7fe0_0000_0000_0000)),
        (1024, f64::INFINITY),
    ] {
        check(format!("0x0.{zeros}1p+{}", 1_000_004 + power), want);
        check(format!("-0x1{zeros}0p-{}", 1_000_004 - power), -want);
    }
}

/// REQ-WEB-005, KHZ 30: invalid numerals give nil (Lua 5.4 rules); a hex
/// numeral without `.` or `p` is an integer (wrapping), as in stock Lua.
#[test]
fn req_web_005_invalid_hex_numerals_give_nil() {
    let l = lua();
    for s in [
        "0x", "0xp3", "0x1p", "0x1.2.3", "1e", "0x1p+", "0x.p1", "0x1q", "x1p3", "0x1p3 x", "0xg",
        "- 0x1p3", "0x1P-", "", " ", "0x1p3.5",
    ] {
        assert_eq!(tonumber(&l, s), Value::Nil, "tonumber({s:?})");
    }
    assert_eq!(tonumber(&l, "0x10"), Value::Integer(16));
    assert_eq!(tonumber(&l, "0xffffffffffffffff"), Value::Integer(-1));
    assert_eq!(tonumber(&l, "-0x10"), Value::Integer(-16));
    // Source literals: malformed numerals do not compile.
    for s in ["0x1p", "0xp3", "0x1.2.3", "0x"] {
        assert!(
            l.load(format!("return {s}")).eval::<Value>().is_err(),
            "literal {s} must not compile"
        );
    }
}

/// REQ-WEB-005, KHZ 30: random long hexadecimal numerals (20-40 digits,
/// random point and exponent, many near-halfway), through `tonumber` and as
/// literals, equal the exact reference reader.
#[test]
fn req_web_005_random_long_hex_numerals_match_reference() {
    let l = lua();
    let f = l
        .load("local s = ... return tonumber(s), load('return ' .. s)()")
        .into_function()
        .unwrap();
    // `load` is in the plain state's base library (not in the engine sandbox).
    let mut r = Pcg32::seed_from_u64(0x6b70_3037_3368_6578);
    let mut bad = Vec::new();
    for i in 0..20_000 {
        let nd = 20 + (r.next_u32() % 21) as usize;
        let dot = (r.next_u32() % (nd as u32 + 1)) as usize;
        let mut s = String::from(if r.next_u32() % 4 == 0 { "-0x" } else { "0x" });
        for d in 0..nd {
            if d == dot {
                s.push('.');
            }
            // Runs of 0 / f / 8 make halfway and carry cases frequent.
            let v = match r.next_u32() % 6 {
                0 => 0,
                1 => 15,
                2 => 8,
                _ => r.next_u32() % 16,
            };
            s.push(char::from_digit(v, 16).unwrap());
        }
        let e = match i % 4 {
            0 => (r.next_u32() % 200) as i32 - 100,
            1 => -(1000 + (r.next_u32() % 170) as i32), // subnormal region
            2 => 850 + (r.next_u32() % 200) as i32,     // overflow region
            _ => (r.next_u32() % 2300) as i32 - 1150,
        };
        s.push_str(&format!("p{e}"));
        let want = ref_hex(&s).expect("valid numeral").to_bits();
        let (t, lit): (Value, Value) = f.call(s.as_str()).unwrap();
        for (how, v) in [("tonumber", t), ("literal", lit)] {
            if !matches!(v, Value::Number(x) if x.to_bits() == want) {
                bad.push(format!("{how} {s}: {v:?}, want {want:016x}"));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "{} mismatches, first: {:#?}",
        bad.len(),
        &bad[..bad.len().min(5)]
    );
}

// ---------------------------------------------------------------------------
// Requirement 3b: '%a' formatting against glibc.

/// REQ-WEB-005, KHZ 30: `string.format` with `%a %A %.0a %.1a %.3a %.13a
/// %20a %-20a| %+a % a %#a %020a` of 0, -0, 1, 0.5, 1.5, 255.75, 5e-324,
/// the largest subnormal, the smallest normal, the largest finite, inf and
/// -inf gives glibc's text (subnormals in the `0x0.<hex>p-1022` form).
#[test]
fn req_web_005_percent_a_formats_equal_glibc() {
    let l = lua();
    let f = l.load("return string.format(...)").into_function().unwrap();
    let mut n = 0;
    let mut bad = Vec::new();
    for line in FORMAT_A.lines().filter(|l| !l.starts_with('#')) {
        let c: Vec<&str> = line.split('\t').collect();
        assert_eq!(c.len(), 3, "fixture line {line:?}");
        let x = f64::from_bits(u64::from_str_radix(c[1], 16).unwrap());
        let got: String = f.call((c[0], x)).unwrap();
        if got != c[2] {
            bad.push(format!(
                "format({:?}, {}) = {got:?}, glibc {:?}",
                c[0], c[1], c[2]
            ));
        }
        n += 1;
    }
    assert_eq!(n, 144);
    assert!(bad.is_empty(), "{bad:#?}");
    // The spelled-out cases of the brief (2.2250738585072009e-308 is the
    // largest subnormal, 2.2250738585072014e-308 the smallest normal).
    let s: String = f.call(("%a", 5e-324)).unwrap();
    assert_eq!(s, "0x0.0000000000001p-1022");
    let s: String = f
        .call(("%a", f64::from_bits(0x000f_ffff_ffff_ffff)))
        .unwrap();
    assert_eq!(s, "0x0.fffffffffffffp-1022");
    let s: String = f.call(("%a", f64::MIN_POSITIVE)).unwrap();
    assert_eq!(s, "0x1p-1022");
    let s: String = f
        .call(("%.0a", f64::from_bits(0x000f_ffff_ffff_ffff)))
        .unwrap();
    assert_eq!(
        s, "0x1p-1022",
        "precision rounding carries into the leading digit"
    );
}

// ---------------------------------------------------------------------------
// Requirement 3c: NaN text and the rest of the number text.

/// REQ-WEB-005, KHZ 36: every way of making a NaN prints as "nan" (no sign),
/// with either sign bit.
#[test]
fn req_web_005_nan_text_is_nan_without_sign() {
    let l = lua();
    // Both sign bits really occur.
    let (a, b): (f64, f64) = l.load("return 0/0, -(0/0)").eval().unwrap();
    assert!(a.is_nan() && b.is_nan());
    assert_ne!(
        a.to_bits() >> 63,
        b.to_bits() >> 63,
        "0/0 and -(0/0) have different sign bits"
    );
    for expr in [
        "tostring(0/0)",
        "tostring(-(0/0))",
        "tostring(math.huge - math.huge)",
        "tostring(-(math.huge - math.huge))",
        "tostring(math.sqrt(-1))",
        "tostring(math.acos(2))",
        "tostring(math.asin(-2))",
        "tostring(math.log(-1))",
        "tostring(math.fmod(1, 0.0))",
        "tostring(math.huge * 0)",
        "'' .. (0/0)",
        "'' .. -(0/0)",
        "string.format('%s', 0/0)",
        "string.format('%s', -(0/0))",
    ] {
        let s: String = l.load(format!("return {expr}")).eval().unwrap();
        assert_eq!(s, "nan", "{expr}");
    }
}

/// REQ-WEB-005, KHZ 36: `string.format` of a NaN of either sign has no `-`,
/// with width and the `-` flag applied; uppercase conversions (`%E %G %A`)
/// give "NAN"; `%+f` gives "+nan"; `%q` gives `(0/0)`; infinities keep their
/// sign. `%F` is not a Lua 5.4 conversion and stays an error (DECISIONS.md,
/// "#167 KP-073 — `%F` is not a Lua 5.4 conversion").
#[test]
fn req_web_005_nan_formats_have_no_sign_and_keep_padding() {
    let l = lua();
    let fmt8 = "string.format('%f %e %g %a %.3f %.0e %5.1f %-8g|', N, N, N, N, N, N, N, N)";
    for nan in [
        "(0/0)",
        "(-(0/0))",
        "(math.huge - math.huge)",
        "(-(math.huge - math.huge))",
    ] {
        let s: String = l
            .load(format!("local N = {nan} return {fmt8}"))
            .eval()
            .unwrap();
        assert_eq!(s, "nan nan nan nan nan nan   nan nan     |", "NaN {nan}");
        for (f, want) in [
            ("%E", "NAN"),
            ("%G", "NAN"),
            ("%A", "NAN"),
            ("%+f", "+nan"),
            ("%q", "(0/0)"),
            ("%10.3f", "       nan"),
            ("%-6e|", "nan   |"),
            ("%.14g", "nan"),
        ] {
            let s: String = l
                .load(format!("return string.format('{f}', {nan})"))
                .eval()
                .unwrap();
            assert_eq!(s, want, "string.format('{f}', {nan})");
        }
    }
    for nan in ["0/0", "-(0/0)"] {
        let e = l
            .load(format!("return string.format('%F', {nan})"))
            .eval::<String>()
            .expect_err("%F is not a Lua 5.4 conversion");
        assert!(e.to_string().contains("invalid conversion"), "{e}");
    }
    for (expr, want) in [
        ("tostring(1/0)", "inf"),
        ("tostring(-1/0)", "-inf"),
        ("tostring(math.huge)", "inf"),
        ("tostring(-math.huge)", "-inf"),
        ("string.format('%f', 1/0)", "inf"),
        ("string.format('%f', -1/0)", "-inf"),
        ("string.format('%e', -1/0)", "-inf"),
        ("string.format('%E', -1/0)", "-INF"),
        ("string.format('%G', 1/0)", "INF"),
        ("string.format('%a', -1/0)", "-inf"),
        ("string.format('%q', 1/0)", "1e9999"),
        ("string.format('%q', -1/0)", "-1e9999"),
        ("'' .. -math.huge", "-inf"),
    ] {
        let s: String = l.load(format!("return {expr}")).eval().unwrap();
        assert_eq!(s, want, "{expr}");
    }
}

/// REQ-WEB-005: the rest of the number text is stock Lua 5.4 (`%.14g`, a
/// `.0` on integral floats; values checked with Python's `'%.14g'`).
#[test]
fn req_web_005_number_text_is_unchanged_from_lua_5_4() {
    let l = lua();
    for (expr, want) in [
        ("tostring(1e15)", "1e+15"),
        ("tostring(2^53)", "9.007199254741e+15"),
        ("tostring(-0.0)", "-0.0"),
        ("tostring(0.0)", "0.0"),
        ("tostring(1e100)", "1e+100"),
        ("tostring(100.0)", "100.0"),
        ("tostring(1e14)", "1e+14"),
        ("tostring(123456789012.0)", "123456789012.0"),
        ("tostring(0.1)", "0.1"),
        ("tostring(1/3)", "0.33333333333333"),
        ("tostring(-1.5)", "-1.5"),
        ("tostring(2^63)", "9.2233720368548e+18"),
        ("tostring(5e-324)", "4.9406564584125e-324"),
        ("tostring(1.7976931348623157e308)", "1.7976931348623e+308"),
        ("tostring(12)", "12"),
        ("tostring(-7 // 2)", "-4"),
        ("tostring(7.0 // 2)", "3.0"),
        ("string.format('%.14g', 0.1)", "0.1"),
        ("string.format('%.14g', 2^53)", "9.007199254741e+15"),
        ("string.format('%.17g', 0.1)", "0.10000000000000001"),
        ("string.format('%5.2f', 3.14159)", " 3.14"),
        ("string.format('%g', 1e-5)", "1e-05"),
        ("string.format('%d', 3.0)", "3"),
        ("string.format('%q', 0.5)", "0x1p-1"),
        ("string.format('%q', 1)", "1"),
        ("1 .. ''", "1"),
        ("1.0 .. ''", "1.0"),
    ] {
        let s: String = l.load(format!("return {expr}")).eval().unwrap();
        assert_eq!(s, want, "{expr}");
    }
}

// ---------------------------------------------------------------------------
// Engine-level checks (the sandboxed state).

fn tick(b: &mut LuaScriptBackend) {
    let view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(1);
    let mut cmd = HostCommandQueue::default();
    b.on_tick(&mut HostCtx {
        view: &view,
        rng: &mut rng,
        cmd: &mut cmd,
    });
}

/// REQ-WEB-005, KHZ 36: inside the engine sandbox (`LuaConfig::engine()`),
/// NaN text is "nan" and hex numerals read the same bits (a failed check
/// raises, which faults the backend).
#[test]
fn req_web_005_engine_state_nan_text_and_hex_numerals() {
    let src = r#"
function on_tick()
  local function check(got, want, what)
    if got ~= want then error(what .. ': got ' .. tostring(got) .. ' want ' .. tostring(want)) end
  end
  check(tostring(0/0), 'nan', 'tostring(0/0)')
  check(tostring(-(0/0)), 'nan', 'tostring(-(0/0))')
  check('' .. (math.huge - math.huge), 'nan', 'concat')
  check(string.format('%5.1f|%-5g|%E', 0/0, -(0/0), 0/0), '  nan|nan  |NAN', 'format')
  check(string.format('%q', 0/0), '(0/0)', '%q')
  check(tonumber('0X.7fda644d5dd216p-1021'), 0x0.ffb4c89abba43p-1022, 'vector 1')
  check(string.format('%a', tonumber('0X.7fda644d5dd216p-1021')), '0x0.ffb4c89abba43p-1022', 'vector 1 %a')
  check(string.format('%a', 0x1.00000000000018p0), '0x1.0000000000002p+0', 'tie to even')
  check(string.format('%a', 5e-324), '0x0.0000000000001p-1022', 'smallest subnormal')
  check(tostring(-0.0), '-0.0', '-0.0')
end
"#;
    let mut b = LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), LuaConfig::engine())
        .expect("the script loads");
    tick(&mut b);
    assert!(!b.is_faulted(), "engine check failed: {:?}", b.last_error());
}

/// REQ-WEB-005, patch 15 unchanged: 40 × `tostring(1.5)` exceeds a 10 000-unit
/// budget (256 units per float conversion) and runs clean at 100 000.
#[test]
fn req_web_005_float_to_string_is_still_charged() {
    for body in [
        "local x = tostring(1.5)",
        "local x = '' .. 1.5",
        "local x = string.format('%a', 1.5)",
    ] {
        let src = format!("function on_tick() for i = 1, 40 do {body} end end");
        let mk = |budget| {
            LuaScriptBackend::new(
                src.as_bytes(),
                &NameTables::default(),
                LuaConfig {
                    instruction_budget: budget,
                    ..LuaConfig::engine()
                },
            )
            .expect("the script loads")
        };
        let mut small = mk(10_000);
        tick(&mut small);
        assert_eq!(
            small.last_error(),
            Some(&ScriptError::BudgetExceeded),
            "{body}"
        );
        let mut ok = mk(100_000);
        tick(&mut ok);
        assert!(!ok.is_faulted(), "{body}: {:?}", ok.last_error());
    }
}

// ---------------------------------------------------------------------------
// R11: bounded random bytes through the parsers.

/// R11, REQ-WEB-005: random byte strings to `tonumber`, random hexadecimal
/// source literals, and random format strings to `string.format` with
/// `%a %e %f %g` conversions: no panic, no crash (errors are fine).
#[test]
fn req_web_005_random_bytes_do_not_crash_number_parsers() {
    let l = lua();
    let to = l.load("return tonumber((...))").into_function().unwrap();
    let fmt = l
        .load("local f, x = ... return pcall(string.format, f, x, x, x)")
        .into_function()
        .unwrap();
    let mut r = Pcg32::seed_from_u64(0x0072_3131_6279_7465);
    let alphabet = b"0123456789abcdefABCDEFxXpP.+- \t\n%-#0aAeEfFgGqsdi*lLh$'";
    for i in 0..20_000u32 {
        let len = (r.next_u32() % 64) as usize;
        let bytes: Vec<u8> = (0..len)
            .map(|_| {
                if r.next_u32() % 2 == 0 {
                    alphabet[(r.next_u32() as usize) % alphabet.len()]
                } else {
                    r.next_u32() as u8
                }
            })
            .collect();
        let s = l.create_string(&bytes).unwrap();
        let _ = to
            .call::<Value>(&s)
            .expect("tonumber never raises on a string");
        // A hex-looking literal built from the same bytes.
        let mut lit = b"return 0x".to_vec();
        lit.extend(
            bytes
                .iter()
                .filter(|b| b.is_ascii_hexdigit() || b"pP.+-".contains(b)),
        );
        let _ = l.load(lit.as_slice()).eval::<Value>();
        // A format string: random bytes with a numeric conversion.
        let mut f = bytes.clone();
        f.push(b'%');
        f.extend((0..(r.next_u32() % 4)).map(|_| b"-+ #0"[(r.next_u32() % 5) as usize]));
        if r.next_u32() % 2 == 0 {
            f.extend(format!("{}", r.next_u32() % 120).bytes());
        }
        if r.next_u32() % 2 == 0 {
            f.extend(format!(".{}", r.next_u32() % 120).bytes());
        }
        f.push(b"aAeEfFgG"[(r.next_u32() % 8) as usize]);
        let x = match i % 4 {
            0 => f64::from_bits(r.next_u64()),
            1 => f64::from_bits(r.next_u64() & 0x800f_ffff_ffff_ffff),
            2 => f64::NAN,
            _ => f64::from(r.next_u32()) - 2e9,
        };
        let fs = l.create_string(&f).unwrap();
        let _ = fmt
            .call::<mlua::MultiValue>((fs, x))
            .expect("pcall never raises");
    }
}

// ---------------------------------------------------------------------------
// Property tests.

thread_local! {
    static PROP_LUA: (Lua, mlua::Function) = {
        let l = lua();
        let f = l
            .load("local x = ... return tonumber(string.format('%a', x)), tonumber(string.format('%.17g', x))")
            .into_function()
            .unwrap();
        (l, f)
    };
}

fn finite_f64() -> impl Strategy<Value = f64> {
    prop_oneof![
        any::<u64>().prop_map(f64::from_bits),
        (any::<u64>()).prop_map(|b| f64::from_bits(b & 0x800f_ffff_ffff_ffff)),
        any::<i32>().prop_map(f64::from),
    ]
    .prop_filter("finite", |x| x.is_finite())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 4000, failure_persistence: None, ..ProptestConfig::default() })]

    /// REQ-WEB-005, KHZ 30: for any finite float, `tonumber(string.format('%a', x))`
    /// gives the same bits, and `tonumber(string.format('%.17g', x))` the same value
    /// (bits for a float result; an integral `%.17g` text such as "-0" reads back
    /// as a Lua integer, compared by value).
    #[test]
    fn req_web_005_percent_a_and_17g_round_trip(x in finite_f64()) {
        let (a, g): (Value, Value) = PROP_LUA.with(|(_, f)| f.call(x)).unwrap();
        prop_assert!(matches!(a, Value::Number(y) if y.to_bits() == x.to_bits()), "%a of {:016x}: {:?}", x.to_bits(), a);
        match g {
            Value::Number(y) => prop_assert_eq!(y.to_bits(), x.to_bits()),
            Value::Integer(i) => prop_assert!(x.fract() == 0.0 && i as f64 == x, "%.17g of {}: {}", x, i),
            other => prop_assert!(false, "%.17g of {}: {:?}", x, other),
        }
    }

    /// REQ-WEB-005, KHZ 30: any hexadecimal numeral with up to 40 digits and
    /// any exponent reads as the exact reference value.
    #[test]
    fn req_web_005_any_hex_numeral_matches_reference(
        neg in any::<bool>(),
        ip in "[0-9a-f]{0,20}",
        fp in "[0-9a-f]{0,20}",
        e in -1200i32..1200,
    ) {
        prop_assume!(!(ip.is_empty() && fp.is_empty()));
        let s = format!("{}0x{ip}.{fp}p{e}", if neg { "-" } else { "" });
        let want = ref_hex(&s).unwrap().to_bits();
        let got = PROP_LUA.with(|(l, _)| tonumber(l, &s));
        prop_assert!(matches!(got, Value::Number(y) if y.to_bits() == want), "{}: {:?} want {:016x}", s, got, want);
    }
}
