#![cfg(feature = "lua")]
//! #168 KP-074, KHZ 35: SPEC §3.4 (Lua sandbox), D25, REQ-WEB-005 (SPEC §4
//! Phase 9). String positions of 2^32 and above saturate where `size_t` is
//! 32-bit (wasm32), so `string.sub`, `string.byte`, `string.find` and the
//! `utf8` functions give the 64-bit build's results for every position: on
//! wasm32 the stock cast wrapped 2^32 + k to k, and `string.sub("hello",
//! 2^32)` read the byte before the string.
//!
//! Each property runs the sandboxed backend and compares with a model of
//! the 64-bit semantics (Lua 5.4.9 `posrelatI`, `getendpos`, `u_posrelat`),
//! over positions around 2^31, 2^32, 2^33 and the integer limits, of both
//! signs. Natively this pins the reference results; the same test run on
//! the wasm32 build is what fails without KHZ 35.

use pin_core::{
    HostCommandQueue, HostCtx, HostView, Pcg32, ScriptError, SeedableRng, TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};
use proptest::prelude::*;

const S: &str = "hello";
const LEN: i128 = 5;

fn tick(b: &mut LuaScriptBackend) -> HostCommandQueue {
    let view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(7);
    let mut cmd = HostCommandQueue::default();
    b.on_tick(&mut HostCtx {
        view: &view,
        rng: &mut rng,
        cmd: &mut cmd,
    });
    cmd
}

/// Lua source text for the integer `p`.
fn lit(p: i64) -> String {
    if p == i64::MIN {
        "math.mininteger".into()
    } else {
        format!("({p})")
    }
}

/// Lua helper: `E(ok, ...)` encodes a pcall result as text: the returned
/// values joined by `,` (`nil` for nil), or `E` for an "out of bounds"
/// argument error (any other error text is kept).
const ENC: &str = "local function E(ok, ...) \
    if not ok then local m = ... \
      if string.find(m, 'out of bounds', 1, true) then return 'E' end return 'X:' .. m end \
    local n, r = select('#', ...), {} \
    for i = 1, n do local v = select(i, ...) r[i] = v == nil and 'nil' or tostring(v) end \
    return table.concat(r, ',') end ";

/// Runs `expr` (a pcall'd call, encoded by `E`) in a fresh backend and
/// returns the encoding.
fn lua_eval(expr: &str) -> String {
    let src = format!("{ENC} function on_tick() error('=' .. E(pcall({expr})), 0) end");
    let mut b = LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), LuaConfig::engine())
        .unwrap_or_else(|e| panic!("{expr}: {e}"));
    tick(&mut b);
    match b.last_error() {
        Some(ScriptError::Runtime(m)) => m
            .lines()
            .next()
            .and_then(|l| l.split_once('=').map(|(_, r)| r.to_owned()))
            .unwrap_or_else(|| panic!("{expr}: {m}")),
        other => panic!("{expr}: {other:?}"),
    }
}

// --- 64-bit model (Lua 5.4.9 lstrlib.c / lutf8lib.c) ---

fn posrelat_i(p: i128) -> i128 {
    if p > 0 {
        p
    } else if p == 0 || p < -LEN {
        1
    } else {
        LEN + p + 1
    }
}

fn endpos(p: i128) -> i128 {
    if p > LEN {
        LEN
    } else if p >= 0 {
        p
    } else if p < -LEN {
        0
    } else {
        LEN + p + 1
    }
}

fn u_posrelat(p: i128) -> i128 {
    if p >= 0 {
        p
    } else if -p > LEN {
        0
    } else {
        LEN + p + 1
    }
}

fn sub(i: i128, j: i128) -> String {
    let (a, b) = (posrelat_i(i), endpos(j));
    if a <= b {
        S[(a - 1) as usize..b as usize].into()
    } else {
        String::new()
    }
}

fn byte(i: i128) -> String {
    let (a, b) = (posrelat_i(i), endpos(i));
    (a..=b)
        .map(|k| S.as_bytes()[(k - 1) as usize].to_string())
        .collect::<Vec<_>>()
        .join(",")
}

fn find(i: i128) -> String {
    let init = posrelat_i(i) - 1;
    if init > LEN {
        return "nil".into();
    }
    match S[init as usize..].find('l') {
        Some(k) => {
            let at = init + k as i128 + 1;
            format!("{at},{at}")
        }
        None => "nil".into(),
    }
}

fn codepoint(i: i128) -> String {
    let a = u_posrelat(i);
    if !(1..=LEN).contains(&a) {
        "E".into()
    } else {
        S.as_bytes()[(a - 1) as usize].to_string()
    }
}

fn offset(i: i128) -> String {
    let a = u_posrelat(i);
    if 1 <= a && a - 1 <= LEN {
        a.to_string()
    } else {
        "E".into()
    }
}

fn utf8_len(i: i128) -> String {
    let a = u_posrelat(i);
    if 1 <= a && a - 1 <= LEN {
        (LEN - (a - 1)).max(0).to_string()
    } else {
        "E".into()
    }
}

/// Every probed call of position `p`, with the 64-bit result.
fn cases(p: i64) -> Vec<(String, String)> {
    let q = i128::from(p);
    let l = lit(p);
    vec![
        (format!("string.sub, '{S}', {l}"), sub(q, -1)),
        (format!("string.sub, '{S}', 1, {l}"), sub(1, q)),
        (format!("string.sub, '{S}', {l}, {l}"), sub(q, q)),
        (format!("string.byte, '{S}', {l}"), byte(q)),
        (format!("string.find, '{S}', 'l', {l}, true"), find(q)),
        (format!("string.find, '{S}', 'l+', {l}"), find_pattern(q)),
        (format!("utf8.codepoint, '{S}', {l}"), codepoint(q)),
        (format!("utf8.offset, '{S}', 1, {l}"), offset(q)),
        (format!("utf8.len, '{S}', {l}"), utf8_len(q)),
    ]
}

/// `string.find(S, 'l+', i)`: the run "ll" at 3..4, or from 4 on "l" at 4.
fn find_pattern(i: i128) -> String {
    let init = posrelat_i(i) - 1;
    match init {
        x if x > LEN => "nil".into(),
        x if x <= 2 => "3,4".into(),
        3 => "4,4".into(),
        _ => "nil".into(),
    }
}

fn check(p: i64) {
    for (expr, want) in cases(p) {
        assert_eq!(lua_eval(&expr), want, "{expr}");
    }
}

/// KHZ 35 (REQ-WEB-005): the acceptance example and the integer limits.
#[test]
fn khz35_req_web_005_sub_at_2_pow_32_is_empty() {
    assert_eq!(lua_eval("string.sub, 'hello', 2^32"), "");
    assert_eq!(lua_eval("string.sub, 'hello', -2^32"), "hello");
    assert_eq!(lua_eval("string.byte, 'hello', 2^32"), "");
    assert_eq!(lua_eval("string.find, 'hello', 'l', 2^32"), "nil");
    assert_eq!(lua_eval("utf8.codepoint, 'hello', 2^32"), "E");
    assert_eq!(lua_eval("utf8.offset, 'hello', 1, 2^32"), "E");
    assert_eq!(lua_eval("utf8.codepoint, 'hello', math.maxinteger"), "E");
    assert_eq!(lua_eval("string.sub, 'hello', math.maxinteger"), "");
    assert_eq!(lua_eval("string.sub, 'hello', math.mininteger"), "hello");
    for p in [
        i64::MAX,
        i64::MIN,
        i64::MIN + 1,
        1 << 31,
        1 << 32,
        (1 << 32) + 1,
        (1 << 32) + 2,
        (1 << 32) + 5,
        (1 << 32) + 6,
        1 << 33,
        -(1 << 32),
        -(1 << 32) + 3,
        -(1 << 32) - 3,
        u32::MAX.into(),
    ] {
        check(p);
    }
}

/// Positions around 2^31, 2^32, 2^33 and the integer limits, both signs.
fn positions() -> impl Strategy<Value = i64> {
    let near = |c: i64| (c - 1100)..=(c + 1100);
    prop_oneof![
        near(1 << 31),
        near(1 << 32),
        near(1 << 33),
        near(-(1 << 31)),
        near(-(1 << 32)),
        near(-(1 << 33)),
        (i64::MAX - 1100)..=i64::MAX,
        i64::MIN..=(i64::MIN + 1100),
        -8i64..=8,
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, ..ProptestConfig::default() })]

    /// KHZ 35 (SPEC §3.4, REQ-WEB-005): every probed string/utf8 position
    /// function gives the 64-bit result (no wrap, no read outside the
    /// string, no error where the 64-bit build has none).
    #[test]
    fn khz35_positions_match_the_64_bit_semantics(p in positions()) {
        for (expr, want) in cases(p) {
            prop_assert_eq!(lua_eval(&expr), want, "{}", expr);
        }
    }
}
