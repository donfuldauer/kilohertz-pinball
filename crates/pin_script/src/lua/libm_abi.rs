//! KHZ 32 (D9, SPEC §2.4, §3.4, REQ-WEB-005): the transcendental functions
//! the patched Lua calls (`third_party/lua-src`: `KHZ_MATHOP` in `luaconf.h`).
//!
//! `math.sin cos tan asin acos atan exp log`, the compat functions
//! `cosh sinh tanh pow log10` and the `^` operator call `khz_<name>`, defined
//! here as C-ABI functions over the engine's Rust `libm` crate, so a script
//! gets the same bits on every target (x86_64, aarch64, wasm32 in the browser)
//! instead of whatever the platform C library (and, with glibc, the CPU's FMA
//! support) gives. The exact functions (`floor ceil fabs fmod frexp ldexp
//! sqrt`) stay in the C library.
//!
//! The symbols must be present in every link that contains the vendored Lua
//! (a missing one is a link error). `#[unsafe(no_mangle)]` functions are
//! exported symbols that rustc always keeps, so no extra reference is needed
//! (checked with rust-lld and GNU ld, DECISIONS.md "#167 KP-073 — khz_* link
//! without a forcing reference").

macro_rules! khz1 {
    ($($name:ident => $f:path),* $(,)?) => {$(
        #[doc = concat!(
            "`", stringify!($name), "` for the patched Lua: `", stringify!($f),
            "` (Rust libm, KHZ 32)."
        )]
        #[unsafe(no_mangle)]
        pub extern "C" fn $name(x: f64) -> f64 {
            $f(x)
        }
    )*};
}

khz1! {
    khz_sin => libm::sin, khz_cos => libm::cos, khz_tan => libm::tan,
    khz_asin => libm::asin, khz_acos => libm::acos, khz_exp => libm::exp,
    khz_log => libm::log, khz_log2 => libm::log2, khz_log10 => libm::log10,
    khz_sinh => libm::sinh, khz_cosh => libm::cosh, khz_tanh => libm::tanh,
}

/// `khz_atan2` for the patched Lua: `libm::atan2` (Rust libm, KHZ 32).
#[unsafe(no_mangle)]
pub extern "C" fn khz_atan2(y: f64, x: f64) -> f64 {
    libm::atan2(y, x)
}

/// `khz_pow` for the patched Lua: `libm::pow` (Rust libm, KHZ 32).
#[unsafe(no_mangle)]
pub extern "C" fn khz_pow(x: f64, y: f64) -> f64 {
    libm::pow(x, y)
}

/// The one-argument `khz_*` functions, by C name.
pub type KhzUnary = (&'static str, extern "C" fn(f64) -> f64);

/// The two-argument `khz_*` functions, by C name.
pub type KhzBinary = (&'static str, extern "C" fn(f64, f64) -> f64);

/// Every `khz_*` function the patched Lua calls (12 unary, 2 binary), by C
/// name, for callers that check them all (the parity tests).
pub static KHZ_MATH_ABI: ([KhzUnary; 12], [KhzBinary; 2]) = (
    [
        ("khz_sin", khz_sin),
        ("khz_cos", khz_cos),
        ("khz_tan", khz_tan),
        ("khz_asin", khz_asin),
        ("khz_acos", khz_acos),
        ("khz_exp", khz_exp),
        ("khz_log", khz_log),
        ("khz_log2", khz_log2),
        ("khz_log10", khz_log10),
        ("khz_sinh", khz_sinh),
        ("khz_cosh", khz_cosh),
        ("khz_tanh", khz_tanh),
    ],
    [("khz_atan2", khz_atan2), ("khz_pow", khz_pow)],
);

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// The libm reference for each one-argument function, in `KHZ_MATH_ABI` order.
    const UNARY_REF: [fn(f64) -> f64; 12] = [
        libm::sin,
        libm::cos,
        libm::tan,
        libm::asin,
        libm::acos,
        libm::exp,
        libm::log,
        libm::log2,
        libm::log10,
        libm::sinh,
        libm::cosh,
        libm::tanh,
    ];

    /// The libm reference for each two-argument function.
    const BINARY_REF: [fn(f64, f64) -> f64; 2] = [libm::atan2, libm::pow];

    /// Edge inputs: zeros, subnormals, the normal boundary, infinities, NaNs of
    /// both signs, values near the domain edges and large/small magnitudes.
    fn sweep() -> Vec<f64> {
        let mut v = vec![
            0.0,
            -0.0,
            f64::from_bits(1),
            -f64::from_bits(1),
            f64::from_bits(0x000f_ffff_ffff_ffff),
            f64::MIN_POSITIVE,
            -f64::MIN_POSITIVE,
            f64::EPSILON,
            0.5,
            -0.5,
            1.0,
            -1.0,
            1.0 + f64::EPSILON,
            -1.0 - f64::EPSILON,
            2.0,
            3.0,
            10.0,
            0.1,
            core::f64::consts::PI,
            core::f64::consts::FRAC_PI_2,
            -core::f64::consts::FRAC_PI_4,
            709.78,
            710.0,
            -745.2,
            1e-300,
            1e22,
            1e300,
            -1e300,
            f64::MAX,
            f64::MIN,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NAN,
            -f64::NAN,
        ];
        // Every 64th exponent with a fixed mantissa, both signs.
        for e in (0u64..2047).step_by(64) {
            let b = (e << 52) | 0x0008_1234_5678_9abc;
            v.push(f64::from_bits(b));
            v.push(f64::from_bits(b | (1 << 63)));
        }
        v
    }

    /// REQ-WEB-005, D9 (KHZ 32): every one-argument `khz_*` equals the same
    /// `libm::` function bit for bit on the edge sweep (raw bits, NaNs too).
    #[test]
    fn req_web_005_unary_khz_equals_libm_bit_for_bit() {
        let (unary, _) = &KHZ_MATH_ABI;
        for ((name, f), r) in unary.iter().zip(UNARY_REF) {
            for &x in &sweep() {
                assert_eq!(f(x).to_bits(), r(x).to_bits(), "{name}({x:e})");
            }
        }
    }

    /// REQ-WEB-005, D9 (KHZ 32): `khz_atan2` and `khz_pow` equal libm on the
    /// cross product of the edge sweep.
    #[test]
    fn req_web_005_binary_khz_equals_libm_bit_for_bit() {
        let (_, binary) = &KHZ_MATH_ABI;
        let s = sweep();
        for ((name, f), r) in binary.iter().zip(BINARY_REF) {
            for &a in &s {
                for &b in &s {
                    assert_eq!(f(a, b).to_bits(), r(a, b).to_bits(), "{name}({a:e}, {b:e})");
                }
            }
        }
    }

    /// REQ-WEB-005: the table names the 14 C symbols of `luaconf.h`, each once.
    #[test]
    fn req_web_005_abi_table_names_every_symbol_once() {
        let (unary, binary) = &KHZ_MATH_ABI;
        let mut names: Vec<&str> = unary.iter().map(|(n, _)| *n).collect();
        names.extend(binary.iter().map(|(n, _)| *n));
        let mut sorted = names.clone();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), 14);
        for n in [
            "khz_sin",
            "khz_cos",
            "khz_tan",
            "khz_asin",
            "khz_acos",
            "khz_atan2",
            "khz_exp",
            "khz_log",
            "khz_log2",
            "khz_log10",
            "khz_pow",
            "khz_sinh",
            "khz_cosh",
            "khz_tanh",
        ] {
            assert!(names.contains(&n), "{n} missing");
        }
    }

    proptest! {
        /// REQ-WEB-005, D9: on random bit patterns (every exponent, subnormals,
        /// infinities, NaNs) each `khz_*` equals libm bit for bit.
        #[test]
        fn req_web_005_khz_equals_libm_on_random_bits(a in any::<u64>(), b in any::<u64>()) {
            let (x, y) = (f64::from_bits(a), f64::from_bits(b));
            let (unary, binary) = &KHZ_MATH_ABI;
            for ((name, f), r) in unary.iter().zip(UNARY_REF) {
                prop_assert_eq!(f(x).to_bits(), r(x).to_bits(), "{}({:e})", name, x);
            }
            for ((name, f), r) in binary.iter().zip(BINARY_REF) {
                prop_assert_eq!(f(x, y).to_bits(), r(x, y).to_bits(), "{}({:e}, {:e})", name, x, y);
            }
        }
    }
}
