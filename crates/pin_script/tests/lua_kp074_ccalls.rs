#![cfg(feature = "lua")]
//! #168 KP-074, KHZ 38: SPEC §3.4 ("At most 100 nested C calls"), D25,
//! REQ-WEB-005 (SPEC §4 Phase 9). `LUAI_MAXCCALLS` is 100 on every target
//! (stock Lua: 200), so a script that nests C calls fails at the same depth
//! natively and in the browser.
//!
//! Lua raises "C stack overflow" when the C-call count reaches
//! `LUAI_MAXCCALLS`. The host's own `lua_pcall` into a callback is the first
//! level, so inside `on_tick` a script can nest 98 C-call levels (pcall, a
//! metamethod, a library callback) and the 99th (the 100th C level) fails.
//! Each shape below is checked at 98 (runs), 99 and 101 (fault), with the
//! exact first line of the error, and the tick after the fault returns
//! normally (the faulted backend is skipped, nothing stalls).

use pin_core::{
    HostCommandQueue, HostCtx, HostView, Pcg32, ScriptError, SeedableRng, TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};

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

/// Deepest nesting that still runs inside a callback (KHZ 38).
const MAX_NESTED: u32 = 98;

/// `(name, definition of local f(n), first line of the overflow error)`.
/// Every `f(n)` nests `n` C-call levels and then sets score 1.
const SHAPES: [(&str, &str, &str); 7] = [
    (
        "pcall",
        "local function f(n) if n == 0 then return 'ok' end \
         local ok, r = pcall(f, n - 1) if not ok then error(r, 0) end return r end",
        "runtime error: C stack overflow",
    ),
    (
        "__index function",
        "local function f(n) if n == 0 then return 'ok' end \
         return setmetatable({}, {__index = function() return f(n - 1) end}).x end",
        "runtime error: rules.lua:1: C stack overflow",
    ),
    (
        "__tostring",
        "local function f(n) if n == 0 then return 'ok' end \
         return tostring(setmetatable({}, {__tostring = function() return f(n - 1) end})) end",
        "runtime error: C stack overflow",
    ),
    (
        "gsub callback",
        "local function f(n) if n == 0 then return 'ok' end \
         return (string.gsub('a', 'a', function() return f(n - 1) end)) end",
        "runtime error: C stack overflow",
    ),
    (
        "table.sort comparator",
        "local function f(n) if n == 0 then return 'ok' end local r \
         table.sort({1, 2}, function(a, b) r = f(n - 1) return a < b end) return r end",
        "runtime error: C stack overflow",
    ),
    (
        "__lt",
        "local function f(n) if n == 0 then return 'ok' end \
         local mt = {__lt = function() f(n - 1) return true end} \
         local a, b = setmetatable({}, mt), setmetatable({}, mt) local _ = a < b return 'ok' end",
        "runtime error: rules.lua:1: C stack overflow",
    ),
    (
        "__concat",
        "local function f(n) if n == 0 then return 'ok' end \
         return setmetatable({}, {__concat = function() return f(n - 1) end}) .. 'x' end",
        "runtime error: rules.lua:1: C stack overflow",
    ),
];

fn run(def: &str, n: u32) -> (LuaScriptBackend, HostCommandQueue) {
    let src = format!("{def} F = f function on_tick() F({n}) pinball.set_score(1, {n}) end");
    // The default budget: unwinding 98 levels re-raises the error at every
    // level (KHZ 12 charges each), which the engine budget would not cover.
    let mut b = LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), LuaConfig::default())
        .unwrap_or_else(|e| panic!("{def}: {e}"));
    let q = tick(&mut b);
    (b, q)
}

fn first_line(e: &ScriptError) -> String {
    match e {
        ScriptError::Runtime(m) => m.lines().next().unwrap_or_default().to_owned(),
        other => format!("{other:?}"),
    }
}

/// KHZ 38 (SPEC §3.4, REQ-WEB-005): 98 nested levels run in every shape.
#[test]
fn khz38_req_web_005_nesting_below_the_limit_runs() {
    for (name, def, _) in SHAPES {
        let (b, q) = run(def, MAX_NESTED);
        assert!(!b.is_faulted(), "{name}: {:?}", b.last_error());
        assert_eq!(q.scores.as_slice(), &[(0, i64::from(MAX_NESTED))], "{name}");
    }
}

/// KHZ 38 (SPEC §3.4, REQ-WEB-005): the 99th level (the 100th C call) and
/// anything deeper raise "C stack overflow", which faults the callback (its
/// score is dropped) with exactly this text, and the next tick returns.
#[test]
fn khz38_req_web_005_nesting_past_the_limit_faults_with_c_stack_overflow() {
    for (name, def, text) in SHAPES {
        for n in [MAX_NESTED + 1, MAX_NESTED + 3, 150] {
            let (mut b, q) = run(def, n);
            assert!(b.is_faulted(), "{name} {n}");
            let e = b
                .last_error()
                .cloned()
                .unwrap_or_else(|| panic!("{name} {n}"));
            assert_eq!(first_line(&e), text, "{name} {n}: {e:?}");
            assert!(
                q.scores.is_empty(),
                "{name} {n}: aborted callback's commands dropped"
            );
            assert_eq!(b.fault_count(), 1);
            let q = tick(&mut b);
            assert!(q.scores.is_empty() && b.fault_count() == 1, "{name} {n}");
        }
    }
}

/// KHZ 38: the limit is the same for a script compiled at load time: a
/// chunk nesting syntactic levels past the C-level limit is refused with
/// Lua's ordinary load error, below it loads.
#[test]
fn khz38_parser_nesting_shares_the_limit() {
    let nest = |k: usize| format!("x = {}1{}", "(".repeat(k), ")".repeat(k));
    assert!(
        LuaScriptBackend::new(
            nest(90).as_bytes(),
            &NameTables::default(),
            LuaConfig::engine()
        )
        .is_ok()
    );
    let e = LuaScriptBackend::new(
        nest(100).as_bytes(),
        &NameTables::default(),
        LuaConfig::engine(),
    )
    .unwrap_err();
    match e {
        ScriptError::Load(m) => assert!(m.contains("C stack overflow"), "{m}"),
        other => panic!("{other:?}"),
    }
}
