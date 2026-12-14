#![cfg(feature = "lua")]
//! KP-073 (#167), KHZ 30: REQ-WEB-005 (SPEC §4 Phase 9), D10 (vendored Lua
//! with the KHZ patches on every target), R11 (parsers survive random bytes).
//!
//! Hexadecimal numerals (`tonumber` and source literals) are read by
//! `khz_strx2number`, correctly rounded (to nearest, ties to even) on every
//! target, and `string.format('%a')` / `%A` (and `%q` of floats) come from
//! `khz_number2strx`, which prints subnormals as `0x0.<hex>p-1022`.

use mlua::{Function, Lua, LuaOptions, StdLib, Value};
use proptest::prelude::*;

/// A plain state over the same patched Lua library the sandbox uses. The
/// patched Lua calls the `khz_*` math symbols that `pin_script` exports, so
/// this binary must link `pin_script` (rustc keeps its exported symbols).
fn lua() -> Lua {
    std::hint::black_box(&pin_script::lua::libm_abi::KHZ_MATH_ABI);
    Lua::new_with(StdLib::MATH | StdLib::STRING, LuaOptions::new()).expect("lua state")
}

/// `tonumber(s)` (it never raises).
fn tonumber_value(lua: &Lua, f: &Function, s: &[u8]) -> Value {
    let s = lua.create_string(s).unwrap();
    f.call::<Value>(s).expect("tonumber never raises")
}

/// `tonumber(s)`: `Some(bits)` for a float, `None` for nil. Integers panic.
fn tonumber_bits(lua: &Lua, f: &Function, s: &[u8]) -> Option<u64> {
    match tonumber_value(lua, f, s) {
        Value::Nil => None,
        Value::Number(x) => Some(x.to_bits()),
        other => panic!("unexpected {other:?}"),
    }
}

fn tonumber_fn(lua: &Lua) -> Function {
    lua.globals().get("tonumber").unwrap()
}

/// Exact `2^e` scaling of `f`, in steps that never under- or overflow before
/// the final result does.
fn scale(mut f: f64, mut e: i64) -> f64 {
    while e > 0 {
        let k = e.min(512);
        f *= f64::from_bits(((1023 + k) as u64) << 52);
        e -= k;
    }
    while e < 0 {
        let k = (-e).min(512);
        f *= f64::from_bits(((1023 - k) as u64) << 52);
        e += k;
    }
    f
}

/// The correctly rounded (ties to even) double nearest `m * 2^e`.
fn reference(m: u128, e: i64) -> f64 {
    if m == 0 {
        return 0.0;
    }
    let nb = 128 - i64::from(m.leading_zeros());
    let top = e + nb - 1;
    if top >= -1022 {
        // `as f64` rounds to 53 bits (ties to even); the scaling is exact for
        // a normal result and gives inf on overflow.
        return scale(m as f64, e);
    }
    // Subnormal: an integer count of 2^-1074 units, rounded once.
    let s = -1074 - e;
    let q: u128 = if s <= 0 {
        m << (-s)
    } else if s > 128 {
        0
    } else if s == 128 {
        u128::from(m > 1 << 127)
    } else {
        let q = m >> s;
        let rem = m & ((1u128 << s) - 1);
        let half = 1u128 << (s - 1);
        q + u128::from(rem > half || (rem == half && q & 1 == 1))
    };
    f64::from_bits(q as u64)
}

/// A hex numeral of `digits` (most significant first) with the point before
/// digit `dot` (none if `dot >= len`) and binary exponent `p`, and its exact
/// value as `(mantissa, exponent)`.
fn numeral(neg: bool, digits: &[u8], dot: usize, p: i64, upper: bool) -> (String, u128, i64) {
    let mut s = String::new();
    if neg {
        s.push('-');
    }
    s.push_str(if upper { "0X" } else { "0x" });
    let mut m: u128 = 0;
    let mut frac = 0i64;
    for (i, d) in digits.iter().enumerate() {
        if i == dot {
            s.push('.');
        }
        let c = char::from_digit(u32::from(*d), 16).unwrap();
        s.push(if upper { c.to_ascii_uppercase() } else { c });
        m = m * 16 + u128::from(*d);
        if i >= dot {
            frac += 1;
        }
    }
    s.push_str(&format!("{}{p}", if upper { 'P' } else { 'p' }));
    (s, m, p - 4 * frac)
}

fn signed(neg: bool, x: f64) -> u64 {
    if neg { (-x).to_bits() } else { x.to_bits() }
}

/// REQ-WEB-005 (KHZ 30): hand-picked numerals: long mantissas (where
/// wasi-libc's strtod was one ulp off), ties, subnormals, the four
/// subnormal vectors glibc 2.39 rounds wrongly (expected bits from Python's
/// `float.fromhex`), overflow to inf, and malformed numerals (nil).
#[test]
fn req_web_005_hex_numerals_are_correctly_rounded() {
    let lua = lua();
    let f = tonumber_fn(&lua);
    let cases: &[(&str, Option<u64>)] = &[
        ("0x1p-1074", Some(1)),
        ("0x1p-1075", Some(0)),
        ("0x1.8p-1075", Some(1)),
        ("0x1.0000000000001p-1075", Some(1)),
        ("0x3p-1076", Some(1)),
        ("0x1.8p-1074", Some(2)),
        ("0x2.8p-1074", Some(2)),
        ("0x1.fffffffffffff8p1023", Some(f64::INFINITY.to_bits())),
        ("0x1.fffffffffffff7ffp1023", Some(f64::MAX.to_bits())),
        ("0x1p1024", Some(f64::INFINITY.to_bits())),
        ("-0x1p1024", Some(f64::NEG_INFINITY.to_bits())),
        ("0x1p99999999", Some(f64::INFINITY.to_bits())),
        ("0x1p-99999999", Some(0)),
        ("-0x1p-99999999", Some((-0.0f64).to_bits())),
        ("0x1.00000000000008p0", Some(1.0f64.to_bits())),
        ("0x1.00000000000018p0", Some(0x3ff0_0000_0000_0002)),
        (
            "0x1.000000000000080000000001p0",
            Some(0x3ff0_0000_0000_0001),
        ),
        ("0x123456789abcdef0123456789p0", Some(0x45f2_3456_789a_bcdf)),
        (
            "0x.123456789abcdef0123456789p0",
            Some(0x3fb2_3456_789a_bcdf),
        ),
        ("0x1.8p1", Some(3.0f64.to_bits())),
        ("0X1.8P1", Some(3.0f64.to_bits())),
        ("0xA.8p0", Some(10.5f64.to_bits())),
        ("0x.8p1", Some(1.0f64.to_bits())),
        ("0x1.", Some(1.0f64.to_bits())),
        ("  0x1.8  ", Some(1.5f64.to_bits())),
        ("-0x0p0", Some((-0.0f64).to_bits())),
        // Python float.fromhex; glibc 2.39's strtod is one ulp low on these.
        ("0X.7fda644d5dd216p-1021", Some(0x000f_fb4c_89ab_ba43)),
        ("0X.2e2f848fc87215p-1021", Some(0x0005_c5f0_91f9_0e43)),
        ("-0x0f030e6.d5803a14p-1047", Some(0x8007_8187_36ac_01d1)),
        ("0xf.0c0b793fa4444p-1029", Some(0x0001_e181_6f27_f489)),
        // Not numerals.
        ("0x", None),
        ("0x.", None),
        ("0x.p1", None),
        ("0xp1", None),
        ("0x1p", None),
        ("0x1p+", None),
        ("0x1.8.1", None),
        ("0x1g", None),
        ("0x1p1.5", None),
        ("0xinf", None),
        ("0xnan", None),
    ];
    for (s, want) in cases {
        assert_eq!(
            tonumber_bits(&lua, &f, s.as_bytes()),
            *want,
            "tonumber({s:?})"
        );
    }
    // The same numerals as source literals (the lexer's path).
    for (s, want) in cases
        .iter()
        .filter(|(s, w)| w.is_some() && !s.starts_with(' '))
    {
        let x: f64 = lua.load(format!("return {s}")).eval().unwrap();
        assert_eq!(Some(x.to_bits()), *want, "literal {s}");
    }
    // The reference agrees with the fromhex vectors (guards the oracle).
    assert_eq!(
        reference(0x007f_da64_4d5d_d216, -1021 - 56).to_bits(),
        0x000f_fb4c_89ab_ba43
    );
}

/// REQ-WEB-005 (KHZ 30): `%a %A %.3a %.0a` with flags and width give glibc's
/// text on every target; subnormals print as `0x0.<hex>p-1022`. Expected
/// strings are glibc 2.39's `snprintf` output.
#[test]
fn req_web_005_format_a_matches_glibc_text() {
    let lua = lua();
    let fmt: Function = lua.load("return string.format").eval().unwrap();
    let cases: &[(&str, u64, &str)] = &[
        ("%a", 0x0000000000000001, "0x0.0000000000001p-1022"),
        ("%A", 0x0000000000000001, "0X0.0000000000001P-1022"),
        ("%.3a", 0x0000000000000001, "0x0.000p-1022"),
        ("%.0a", 0x0000000000000001, "0x0p-1022"),
        ("%a", 0x8000000000000001, "-0x0.0000000000001p-1022"),
        ("%a", 0x0008000000000000, "0x0.8p-1022"),
        ("%.0a", 0x0008000000000000, "0x0p-1022"),
        ("%.0a", 0x0008000000000001, "0x1p-1022"),
        ("%.1a", 0x0001800000000000, "0x0.2p-1022"),
        ("%.1a", 0x0002800000000000, "0x0.2p-1022"),
        ("%.1a", 0x000f800000000000, "0x1.0p-1022"),
        ("%a", 0x000fffffffffffff, "0x0.fffffffffffffp-1022"),
        ("%.12a", 0x000fffffffffffff, "0x1.000000000000p-1022"),
        (
            "%.20a",
            0x0000000000000001,
            "0x0.00000000000010000000p-1022",
        ),
        ("%+a", 0x0000000000000003, "+0x0.0000000000003p-1022"),
        ("% a", 0x0000000000000003, " 0x0.0000000000003p-1022"),
        ("%#.0a", 0x0008000000000000, "0x0.p-1022"),
        ("%30a", 0x0000000000000001, "       0x0.0000000000001p-1022"),
        (
            "%-30a",
            0x0000000000000001,
            "0x0.0000000000001p-1022       ",
        ),
        (
            "%030a",
            0x0000000000000001,
            "0x00000000.0000000000001p-1022",
        ),
        (
            "%-030a",
            0x0000000000000001,
            "0x0.0000000000001p-1022       ",
        ),
        (
            "%+030.2A",
            0x8001234567890abc,
            "-0X000000000000000000.12P-1022",
        ),
        ("%a", 0x3ff8000000000000, "0x1.8p+0"),
        ("%A", 0x3ff8000000000000, "0X1.8P+0"),
        ("%.3a", 0x3ff0000000000000, "0x1.000p+0"),
        ("%.0a", 0x3ff8000000000000, "0x2p+0"),
        ("%+a", 0x3fe0000000000000, "+0x1p-1"),
        ("%#.0a", 0x3ff0000000000000, "0x1.p+0"),
        ("%20a", 0x3ff8000000000000, "            0x1.8p+0"),
        ("%-20a", 0x3ff8000000000000, "0x1.8p+0            "),
        ("%020a", 0xbff8000000000000, "-0x000000000001.8p+0"),
        ("%a", 0x0010000000000000, "0x1p-1022"),
        ("%a", 0x7fefffffffffffff, "0x1.fffffffffffffp+1023"),
        ("%a", 0x0000000000000000, "0x0p+0"),
        ("%a", 0x8000000000000000, "-0x0p+0"),
        ("%a", 0x7ff0000000000000, "inf"),
        ("%A", 0xfff0000000000000, "-INF"),
        (
            "%99.99a",
            0x0000000000000001,
            "0x0.000000000000100000000000000000000000000000000000000000000000000000000000000000000000000000000000000p-1022",
        ),
    ];
    for (f, bits, want) in cases {
        let got: String = fmt.call((*f, f64::from_bits(*bits))).unwrap();
        assert_eq!(got, *want, "string.format({f:?}, {bits:#018x})");
    }
    // `%q` of a float uses the same formatter (5e-324 reads back exactly).
    let q: String = fmt.call(("%q", f64::from_bits(1))).unwrap();
    assert_eq!(q, "0x0.0000000000001p-1022");
}

/// R11 (KHZ 30): an over-long precision or width is rejected by Lua before
/// it reaches the formatter.
#[test]
fn req_web_005_format_a_rejects_three_digit_fields() {
    let lua = lua();
    for f in ["%100a", "%.100a", "%999.999A"] {
        let r: mlua::Result<String> = lua
            .load(format!("return string.format('{f}', 5e-324)"))
            .eval();
        assert!(r.is_err(), "{f} must be an error");
    }
}

/// Hex digits, a point position, an exponent and a sign for a numeral.
fn numeral_parts() -> impl Strategy<Value = (bool, Vec<u8>, usize, i64, bool)> {
    (
        any::<bool>(),
        prop::collection::vec(0u8..16, 1..=32),
        0usize..34,
        -1250i64..1100,
        any::<bool>(),
    )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2000))]

    /// REQ-WEB-005 (KHZ 30): random hex numerals of up to 32 digits (128-bit
    /// mantissas, so every long-mantissa rounding case), every point
    /// position and exponents over the whole range (subnormals, overflow)
    /// parse to the correctly rounded double, through `tonumber` and as a
    /// source literal.
    #[test]
    fn req_web_005_random_hex_numerals_round_correctly(parts in numeral_parts()) {
        let (neg, digits, dot, p, upper) = parts;
        let (s, m, e) = numeral(neg, &digits, dot, p, upper);
        let want = signed(neg, reference(m, e));
        let lua = lua();
        let f = tonumber_fn(&lua);
        prop_assert_eq!(tonumber_bits(&lua, &f, s.as_bytes()), Some(want), "{}", s);
        let lit: f64 = lua.load(format!("return {s}")).eval().unwrap();
        prop_assert_eq!(lit.to_bits(), want, "literal {}", s);
    }

    /// REQ-WEB-005 (KHZ 30): every finite double (random bits: subnormals,
    /// normals, both signs) formatted with `%a` and read back with
    /// `tonumber` gives the same bits; `%A` reads back too.
    #[test]
    fn req_web_005_format_a_round_trips(bits in any::<u64>()) {
        let x = f64::from_bits(bits);
        prop_assume!(x.is_finite());
        let lua = lua();
        let r: (u64, u64) = lua
            .load(
                "local x = ... \
                 local a, b = tonumber(string.format('%a', x)), tonumber(string.format('%A', x)) \
                 return string.format('%a', a) == string.format('%a', x) and 1 or 0, \
                        (a == x and b == x and 1 / a == 1 / x) and 1 or 0",
            )
            .call(x)
            .unwrap();
        prop_assert_eq!(r, (1, 1), "{:#018x}", bits);
        let back = tonumber_bits(
            &lua,
            &tonumber_fn(&lua),
            lua.load("return string.format('%a', ...)").call::<String>(x).unwrap().as_bytes(),
        );
        prop_assert_eq!(back, Some(bits));
    }

    /// R11 (KHZ 30): random bytes through `tonumber`, as a source chunk, and
    /// random Lua-shaped `%a` formats never panic or abort the process, and
    /// any hex numeral that parses to a finite value round-trips through `%a`.
    #[test]
    fn r11_random_bytes_through_hex_reader_and_format(
        bytes in prop::collection::vec(any::<u8>(), 0..64),
        prefix in any::<bool>(),
        flags in prop::collection::vec(prop::sample::select(vec!['-', '+', ' ', '#', '0']), 0..4),
        width in prop::option::of(0u32..100),
        prec in prop::option::of(0u32..100),
        upper in any::<bool>(),
        bits in any::<u64>(),
    ) {
        let lua = lua();
        let f = tonumber_fn(&lua);
        let mut s = if prefix { b"0x".to_vec() } else { Vec::new() };
        s.extend_from_slice(&bytes);
        if let Value::Number(x) = tonumber_value(&lua, &f, &s) {
            let b = x.to_bits();
            if x.is_finite() && s.iter().any(|c| *c == b'x' || *c == b'X') {
                let text: String = lua.load("return string.format('%a', ...)").call(x).unwrap();
                prop_assert_eq!(tonumber_bits(&lua, &f, text.as_bytes()), Some(b));
            }
        }
        // As source: compile errors are fine, crashes are not.
        let mut src = b"return ".to_vec();
        src.extend_from_slice(&s);
        let _ = lua.load(&src[..]).set_mode(mlua::chunk::ChunkMode::Text).eval::<Value>();
        // A random well-formed '%a' format of a random value.
        let mut fs = String::from("%");
        fs.extend(flags);
        if let Some(w) = width { fs.push_str(&w.to_string()); }
        if let Some(p) = prec { fs.push_str(&format!(".{p}")); }
        fs.push(if upper { 'A' } else { 'a' });
        let x = f64::from_bits(bits);
        let out: String = lua.load("return string.format(...)").call((fs.as_str(), x)).unwrap();
        prop_assert!(out.len() < 200, "{} -> {}", fs, out);
        if let Some(w) = width {
            prop_assert!(out.len() >= w as usize, "{} -> {:?}", fs, out);
        }
    }
}
