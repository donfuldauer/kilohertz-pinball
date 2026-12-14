#![cfg(feature = "lua")]
//! #168 KP-074: R11 bounded random-bytes runs over the parsers and string
//! routines this unit touched (D25, SPEC §3.4, REQ-WEB-005): the Lua parser
//! (its vectors are now accounted in logical sizes, KHZ 33, and its nesting
//! shares the 100-level C limit, KHZ 38) and the auxiliary-library buffers
//! (now allocated through the core, KHZ 33) behind `string.rep` and
//! `string.format`. Every input either loads/runs or faults; the backend
//! never panics, and the heap stays within the cap.

use pin_core::{HostCommandQueue, HostCtx, HostView, Pcg32, SeedableRng, TableScriptBackend};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};
use proptest::prelude::*;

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

/// `bytes` as a Lua string literal (every byte a decimal escape).
fn lua_bytes(bytes: &[u8]) -> String {
    let mut s = String::from("\"");
    for b in bytes {
        s.push_str(&format!("\\{b}"));
    }
    s.push('"');
    s
}

fn run_ticks(b: &mut LuaScriptBackend, n: usize) {
    let cap = b.config().memory_limit_bytes;
    for _ in 0..n {
        tick(b);
        assert!(b.used_memory() <= cap);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 128, ..ProptestConfig::default() })]

    /// R11: random bytes as a table script load or fail with a `ScriptError`.
    #[test]
    fn kp074_random_source_never_panics(src in proptest::collection::vec(any::<u8>(), 0..512)) {
        if let Ok(mut b) = LuaScriptBackend::new(&src, &NameTables::default(), LuaConfig::engine()) {
            run_ticks(&mut b, 2);
        }
    }

    /// R11: random bytes as random-looking Lua source tokens (more likely to
    /// parse, deep nesting included).
    #[test]
    fn kp074_random_token_soup_never_panics(
        toks in proptest::collection::vec(
            prop::sample::select(vec![
                "(", ")", "{", "}", "[", "]", "function", "end", "local", "x", "=",
                "..", "1", "'s'", ",", "if", "then", "return", "on_tick", "string.rep",
                "pcall", "#", "<", "-", "do", "while", "true", "for", "in", "pairs",
            ]),
            0..300,
        ),
    ) {
        let src = toks.join(" ");
        if let Ok(mut b) = LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), LuaConfig::engine()) {
            run_ticks(&mut b, 2);
        }
    }

    /// R11: random bytes as `string.rep` pieces/separators/counts and as
    /// `string.format` formats and arguments.
    #[test]
    fn kp074_random_rep_and_format_arguments_never_panic(
        piece in proptest::collection::vec(any::<u8>(), 0..64),
        sep in proptest::collection::vec(any::<u8>(), 0..16),
        fmt in proptest::collection::vec(any::<u8>(), 0..48),
        n in prop_oneof![-4i64..=4, 0i64..=70_000, Just(i64::MAX), Just(i64::MIN), Just(1i64 << 32)],
        x in any::<i64>(),
        f in any::<f64>(),
    ) {
        let (p, s, ft) = (lua_bytes(&piece), lua_bytes(&sep), lua_bytes(&fmt));
        let fl = if f.is_finite() { format!("{f:e}") } else { "0/0".into() };
        let n_lit = if n == i64::MIN { "math.mininteger".to_owned() } else { format!("({n})") };
        let src = format!(
            "K = {{}} function on_tick() \
               K[1] = select(2, pcall(string.rep, {p}, {n_lit}, {s})) \
               K[2] = select(2, pcall(string.rep, {p}, {n_lit})) \
               K[3] = select(2, pcall(string.format, {ft}, {x}, {fl}, {p}, {n_lit})) \
               K[4] = select(2, pcall(string.format, '%q', {p})) \
             end"
        );
        let mut b = LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), LuaConfig::engine())
            .map_err(|e| TestCaseError::fail(format!("{src}: {e}")))?;
        run_ticks(&mut b, 3);
    }
}
