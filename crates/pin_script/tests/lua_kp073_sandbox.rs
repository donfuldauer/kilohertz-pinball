#![cfg(feature = "lua")]
//! KP-073 (#167): SPEC §3.4 ("collectgarbage is removed"), D10, REQ-WEB-005
//! (SPEC §4 Phase 9), KHZ 36. Black-box through the sandboxed
//! `LuaScriptBackend`: `collectgarbage` is nil on every target, also after a
//! hot reload, and calling it is an ordinary, catchable runtime error; NaNs
//! are formatted without a sign ("nan") by `tostring`, `..` and
//! `string.format`, infinities keep theirs, and `%q` of a NaN stays `(0/0)`.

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

/// Loads a script whose `on_tick` evaluates `probe` (a Lua expression body
/// returning a boolean) and sets score 1 to 1 if it is true.
fn probe_source(probe: &str) -> String {
    format!(
        "function on_tick() local ok = (function() {probe} end)() \
         pinball.set_score(1, ok and 1 or 0) end"
    )
}

/// Runs `probe` in a fresh backend; panics with the probe on failure.
fn assert_probe(probe: &str) {
    let mut b = LuaScriptBackend::new(
        probe_source(probe).as_bytes(),
        &NameTables::default(),
        LuaConfig::default(),
    )
    .unwrap_or_else(|e| panic!("{probe}: {e}"));
    let q = tick(&mut b);
    assert!(!b.is_faulted(), "{probe}: {:?}", b.last_error());
    assert_eq!(q.scores.as_slice(), &[(0, 1)], "{probe}");
}

/// SPEC §3.4, REQ-WEB-005: `collectgarbage` does not exist in the sandbox,
/// neither as a global nor through `_G` / `_ENV`.
#[test]
fn spec_3_4_collectgarbage_is_nil() {
    assert_probe("return collectgarbage == nil");
    assert_probe("return _G.collectgarbage == nil and _ENV.collectgarbage == nil");
    assert_probe("return rawget(_G, 'collectgarbage') == nil");
    assert_probe(
        "for k in pairs(_G) do if k == 'collectgarbage' then return false end end return true",
    );
}

/// SPEC §3.4: calling it is a catchable runtime error ("attempt to call a nil
/// value"), not a fault of the host, for every option the old function had.
#[test]
fn spec_3_4_calling_collectgarbage_is_a_catchable_error() {
    for opt in [
        "",
        "'count'",
        "'collect'",
        "'step', 0",
        "'stop'",
        "'incremental'",
    ] {
        assert_probe(&format!(
            "local ok, e = pcall(function() return collectgarbage({opt}) end) \
             return not ok and string.find(e, 'attempt to call a nil value', 1, true) ~= nil"
        ));
    }
}

/// SPEC §3.4: an uncaught call faults the callback with an ordinary runtime
/// error (the tilt path), naming the nil call.
#[test]
fn spec_3_4_uncaught_collectgarbage_call_is_a_runtime_fault() {
    let mut b = LuaScriptBackend::new(
        b"function on_tick() collectgarbage('count') end",
        &NameTables::default(),
        LuaConfig::default(),
    )
    .unwrap();
    tick(&mut b);
    assert!(b.is_faulted());
    match b.last_error() {
        Some(ScriptError::Runtime(m)) => {
            assert!(m.contains("attempt to call a nil value"), "{m}");
        }
        other => panic!("expected a runtime error, got {other:?}"),
    }
}

/// SPEC §3.4, D11 (hot reload): a reloaded state is built by the same
/// sandbox, so `collectgarbage` is nil there too, and a reload whose top
/// level calls it is rejected while the old script keeps running.
#[test]
fn spec_3_4_collectgarbage_is_nil_after_a_reload() {
    let mut b = LuaScriptBackend::new(
        probe_source("return true").as_bytes(),
        &NameTables::default(),
        LuaConfig::default(),
    )
    .unwrap();
    assert_eq!(tick(&mut b).scores.as_slice(), &[(0, 1)]);
    let probe = "local ok, e = pcall(collectgarbage, 'count') \
                 return collectgarbage == nil and not ok \
                 and string.find(e, 'attempt to call a nil value', 1, true) ~= nil";
    b.apply_reload(probe_source(probe).as_bytes()).unwrap();
    let q = tick(&mut b);
    assert!(!b.is_faulted(), "{:?}", b.last_error());
    assert_eq!(q.scores.as_slice(), &[(0, 1)]);

    let r = b.apply_reload(b"collectgarbage('collect') function on_tick() end");
    assert!(
        matches!(r, Err(ScriptError::Load(ref m)) if m.contains("attempt to call a nil value")),
        "{r:?}"
    );
    assert_eq!(tick(&mut b).scores.as_slice(), &[(0, 1)], "old script kept");
}

/// SPEC §3.4 with the `wasmtime` feature (the native hot-reload path): the
/// source the I/O worker syntax-checks and hands over is built by the same
/// sandbox.
#[cfg(feature = "wasmtime")]
#[test]
fn spec_3_4_collectgarbage_is_nil_after_a_checked_hot_reload() {
    use pin_script::lua::reload::syntax_check;
    let mut b = LuaScriptBackend::new(
        probe_source("return false").as_bytes(),
        &NameTables::default(),
        LuaConfig::default(),
    )
    .unwrap();
    let src = probe_source("return collectgarbage == nil and not pcall(collectgarbage)");
    syntax_check(src.as_bytes()).unwrap();
    b.apply_reload(src.as_bytes()).unwrap();
    assert_eq!(tick(&mut b).scores.as_slice(), &[(0, 1)]);
}

/// REQ-WEB-005 (KHZ 36): NaN text has no sign, whatever the sign bit of the
/// NaN (x86 makes `0/0` negative); `-(0/0)` flips it, so both signs are
/// covered on every CPU.
#[test]
fn req_web_005_nan_text_has_no_sign() {
    for (expr, want) in [
        ("tostring(0/0)", "nan"),
        ("tostring(-(0/0))", "nan"),
        ("'' .. (0/0)", "nan"),
        ("'' .. -(0/0)", "nan"),
        ("(0/0) .. ''", "nan"),
        ("string.format('%f', 0/0)", "nan"),
        ("string.format('%f', -(0/0))", "nan"),
        ("string.format('%e', -(0/0))", "nan"),
        ("string.format('%g', 0/0)", "nan"),
        ("string.format('%a', 0/0)", "nan"),
        ("string.format('%a', -(0/0))", "nan"),
        ("string.format('%E', 0/0)", "NAN"),
        ("string.format('%G', -(0/0))", "NAN"),
        ("string.format('%A', 0/0)", "NAN"),
        ("string.format('%A', -(0/0))", "NAN"),
        ("string.format('%5.1f', 0/0)", "  nan"),
        ("string.format('%-6g|', -(0/0))", "nan   |"),
        ("string.format('%+f', 0/0)", "+nan"),
        ("string.format('%+f', -(0/0))", "+nan"),
        ("string.format('%s', 0/0)", "nan"),
        ("string.format('%q', 0/0)", "(0/0)"),
        ("string.format('%q', -(0/0))", "(0/0)"),
        ("tostring(math.huge)", "inf"),
        ("tostring(-math.huge)", "-inf"),
        ("string.format('%f', -math.huge)", "-inf"),
        ("string.format('%a', -math.huge)", "-inf"),
        ("string.format('%q', -math.huge)", "-1e9999"),
        ("tostring(math.sqrt(-1))", "nan"),
        ("tostring(math.log(-1))", "nan"),
        ("tostring(math.huge - math.huge)", "nan"),
    ] {
        assert_probe(&format!(
            "local s = {expr} if s ~= '{want}' then error('got ' .. s) end return true"
        ));
    }
}

/// REQ-WEB-005 (KHZ 36): only the text loses the sign; the value itself is
/// untouched (still NaN, still unequal to itself, sign bit as computed).
#[test]
fn req_web_005_nan_value_is_unchanged() {
    assert_probe(
        "local n = -(0/0) local s = tostring(n) \
         return n ~= n and s == 'nan' and math.type(n) == 'float'",
    );
}
