#![cfg(feature = "lua")]
//! KP-073 (#167) black-box spec tests, SPEC §3.4 (Lua and Wasm sandbox, D25),
//! REQ-WEB-005: `collectgarbage` is removed from the engine's Lua state on
//! every target, a script cannot get it back (also not across a hot reload),
//! and the rest of the sandbox surface is unchanged.
//!
//! Every check runs inside a `LuaScriptBackend` built with
//! `LuaConfig::engine()`. A probe script raises (`error`) when a check fails,
//! which faults the backend; the test then prints `last_error()`.

use pin_core::{
    HostCommandQueue, HostCtx, HostView, Pcg32, ScriptError, SeedableRng, TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};

fn backend(src: &str) -> LuaScriptBackend {
    LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), LuaConfig::engine())
        .unwrap_or_else(|e| panic!("the probe script must load: {e}"))
}

/// One `on_tick` with a fresh host (generator seeded with `seed`); returns
/// the command queue.
fn tick_seed(b: &mut LuaScriptBackend, seed: u64) -> HostCommandQueue {
    let view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(seed);
    let mut cmd = HostCommandQueue::default();
    b.on_tick(&mut HostCtx {
        view: &view,
        rng: &mut rng,
        cmd: &mut cmd,
    });
    cmd
}

fn tick(b: &mut LuaScriptBackend) {
    let _ = tick_seed(b, 1);
}

/// Checks that `collectgarbage` is gone in every spelling, and that no table
/// reachable from the globals (or the string metatable) holds it.
const ABSENT: &str = r#"
local function check(c, what) if not c then error('check failed: ' .. what, 2) end end
function on_tick()
  check(collectgarbage == nil, 'collectgarbage == nil')
  check(rawget(_G, 'collectgarbage') == nil, 'rawget(_G, "collectgarbage") == nil')
  check(_G.collectgarbage == nil, '_G.collectgarbage == nil')
  check(_ENV.collectgarbage == nil, '_ENV.collectgarbage == nil')
  check(type(collectgarbage) == 'nil', 'type(collectgarbage) == "nil"')
  local ok, msg = pcall(collectgarbage)
  check(ok == false, 'pcall(collectgarbage) fails')
  check(type(msg) == 'string' and msg:find('nil value', 1, true) ~= nil,
        'pcall(collectgarbage) message names a nil value: ' .. tostring(msg))
  ok, msg = pcall(function() return collectgarbage('count') end)
  check(ok == false, 'collectgarbage("count") fails')
  -- No way back: metatables and every reachable table.
  local mt = getmetatable(_G)
  if type(mt) == 'table' then
    check(rawget(mt, 'collectgarbage') == nil, 'metatable of _G')
    local idx = rawget(mt, '__index')
    check(type(idx) ~= 'function', '_G has no __index function')
    if type(idx) == 'table' then check(rawget(idx, 'collectgarbage') == nil, '__index of _G') end
  end
  local seen, found = {}, nil
  local function walk(t, path, depth)
    if seen[t] or depth > 6 then return end
    seen[t] = true
    for k, v in next, t do
      if k == 'collectgarbage' then found = path .. '.' .. tostring(k) end
      if type(v) == 'table' then walk(v, path .. '.' .. tostring(k), depth + 1) end
    end
    local m = getmetatable(t)
    if type(m) == 'table' then walk(m, path .. '<mt>', depth + 1) end
  end
  walk(_G, '_G', 0)
  local smt = getmetatable('')
  if type(smt) == 'table' then walk(smt, '<string mt>', 0) end
  check(found == nil, 'collectgarbage reachable at ' .. tostring(found))
  check(_G._G == _G, '_G is the globals table')
end
"#;

/// A callback that calls `collectgarbage("count")`.
const CALLS: &str = r#"
function on_tick()
  local kb = collectgarbage("count")
end
"#;

fn assert_clean(b: &LuaScriptBackend, what: &str) {
    assert!(
        !b.is_faulted(),
        "{what}: the probe faulted: {:?}",
        b.last_error()
    );
}

fn assert_runtime_fault(b: &LuaScriptBackend, what: &str) {
    assert!(b.is_faulted(), "{what}: calling collectgarbage must fault");
    match b.last_error() {
        Some(ScriptError::Runtime(m)) => assert!(
            m.contains("collectgarbage") || m.contains("nil value"),
            "{what}: unexpected message {m}"
        ),
        other => panic!("{what}: expected a runtime error, got {other:?}"),
    }
}

/// SPEC §3.4, REQ-WEB-005: `collectgarbage` is nil (`collectgarbage`,
/// `rawget(_G, ...)`, `_G.`, `_ENV.`, `type`), `pcall(collectgarbage)` fails
/// with a "nil value" message, and no reachable table holds it.
#[test]
fn req_web_005_spec_3_4_collectgarbage_is_nil() {
    let mut b = backend(ABSENT);
    tick(&mut b);
    assert_clean(&b, "engine state");
}

/// SPEC §3.4, REQ-WEB-005: a callback that calls `collectgarbage("count")`
/// faults with a runtime error (not a hang, not BudgetExceeded), and the
/// backend reports it.
#[test]
fn req_web_005_spec_3_4_calling_collectgarbage_faults_with_runtime_error() {
    let mut b = backend(CALLS);
    tick(&mut b);
    assert_runtime_fault(&b, "engine state");
    assert_ne!(b.last_error(), Some(&ScriptError::BudgetExceeded));
    // Faulted backends stay faulted and do not run the callback again.
    tick(&mut b);
    assert!(b.is_faulted());
}

/// SPEC §3.4, REQ-WEB-005: a call made at load time (top level of the chunk)
/// fails the load.
#[test]
fn req_web_005_spec_3_4_collectgarbage_at_load_time_fails_the_load() {
    let r = LuaScriptBackend::new(
        b"local x = collectgarbage('count')",
        &NameTables::default(),
        LuaConfig::engine(),
    );
    assert!(
        r.is_err(),
        "loading a chunk that calls collectgarbage must fail"
    );
}

/// SPEC §3.4, REQ-WEB-005: hot reload with the same source does not bring
/// `collectgarbage` back; a reloaded script that calls it faults again.
#[cfg(feature = "wasmtime")]
#[test]
fn req_web_005_spec_3_4_collectgarbage_stays_nil_after_reload() {
    let mut b = backend(ABSENT);
    tick(&mut b);
    assert_clean(&b, "before reload");
    b.apply_reload(ABSENT.as_bytes())
        .expect("the same source reloads");
    tick(&mut b);
    assert_clean(&b, "after reload");

    let mut c = backend(CALLS);
    tick(&mut c);
    assert_runtime_fault(&c, "before reload");
    c.apply_reload(CALLS.as_bytes())
        .expect("the same source reloads");
    assert!(!c.is_faulted(), "a good reload clears the fault");
    tick(&mut c);
    assert_runtime_fault(&c, "after reload");

    // Reload from the probe into the caller and back.
    b.apply_reload(CALLS.as_bytes()).expect("reloads");
    tick(&mut b);
    assert_runtime_fault(&b, "probe -> caller");
    b.apply_reload(ABSENT.as_bytes()).expect("reloads");
    tick(&mut b);
    assert_clean(&b, "caller -> probe");
}

/// SPEC §3.4 (D25), REQ-WEB-005: the rest of the sandbox surface is
/// unchanged: no io, os, debug, package, coroutine; no load, dofile,
/// loadfile, require, loadstring; no string.dump; base, string, table, math
/// and utf8 are usable; `print` is a no-op; `math.randomseed` is a no-op.
#[test]
fn req_web_005_spec_3_4_sandbox_surface_is_unchanged() {
    let src = r#"
local function check(c, what) if not c then error('check failed: ' .. what, 2) end end
function on_tick()
  for _, name in ipairs({'io', 'os', 'debug', 'package', 'coroutine', 'load', 'dofile',
                         'loadfile', 'require', 'loadstring', 'collectgarbage', 'module'}) do
    check(rawget(_G, name) == nil, name .. ' is nil')
  end
  check(string.dump == nil, 'string.dump is nil')
  check(type(string.format) == 'function' and type(table.concat) == 'function'
        and type(math.floor) == 'function' and type(utf8.char) == 'function'
        and type(pairs) == 'function' and type(pcall) == 'function', 'allowed libraries present')
  check(select('#', print('x')) == 0, 'print returns nothing')
  check(select('#', math.randomseed(42)) == 0, 'math.randomseed returns nothing')
  check(utf8.char(72, 105) == 'Hi', 'utf8 works')
end
"#;
    let mut b = backend(src);
    tick(&mut b);
    assert_clean(&b, "surface");
}

/// SPEC §3.4, REQ-WEB-005: `math.randomseed` does not change `math.random`,
/// which draws from the host generator: with the same host seed, a script
/// that reseeds draws the same values as one that does not.
#[test]
fn req_web_005_spec_3_4_randomseed_is_a_no_op() {
    let body = "pinball.set_score(1, math.random(1, 1000000000)) \
                pinball.set_score(2, math.random(1, 1000000000)) \
                pinball.set_score(3, math.floor(math.random() * 1000000000))";
    let plain = format!("function on_tick() {body} end");
    let reseed = format!("function on_tick() math.randomseed(12345) {body} end");
    for seed in [1u64, 7, 99] {
        let mut a = backend(&plain);
        let mut b = backend(&reseed);
        let ca = tick_seed(&mut a, seed);
        let cb = tick_seed(&mut b, seed);
        assert_clean(&a, "plain");
        assert_clean(&b, "reseed");
        assert_eq!(ca.scores.len(), 3, "three scores");
        assert_eq!(ca.scores, cb.scores, "host seed {seed}");
    }
    // Different host seeds give different draws (the host generator is used).
    let mut a = backend(&plain);
    let mut b = backend(&plain);
    assert_ne!(tick_seed(&mut a, 1).scores, tick_seed(&mut b, 2).scores);
}
