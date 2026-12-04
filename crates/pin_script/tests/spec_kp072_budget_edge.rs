#![cfg(feature = "lua")]
//! KP-072 (#166) black-box spec test, REQ-WEB-005 (SPEC §4 Phase 9, D10
//! amended): the per-callback budget edge of the vendored Lua must be the same
//! on every target. For eight operations the test finds the largest loop count
//! `N` whose single `on_tick` does not fault under `LuaConfig::engine()`, and
//! asserts the reference values measured natively. It prints one
//! `<name> n_max=<n>` line per operation so the wasm32-wasip1 run (under
//! node:wasi, `third_party/lua-src/khz-wasm/spec/run_wasip1_suites.sh`) can be
//! diffed against the native run line for line.

use pin_core::{HostCommandQueue, HostCtx, HostView, Pcg32, SeedableRng, TableScriptBackend};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};

/// Upper end of the doubling search (2^24).
const LIMIT: u64 = 1 << 24;

/// The eight operations: name, loop body (uses the local `N`), and the native
/// reference `n_max`.
const OPS: [(&str, &str, u64); 8] = [
    (
        "concat_700",
        "local s=string.rep('x',700) local t={s} for i=1,N do local r=table.concat(t) end",
        2091,
    ),
    (
        "format_700",
        "local s=string.rep('x',700) for i=1,N do local r=string.format('%s', s) end",
        1092,
    ),
    (
        "format_400",
        "local s=string.rep('x',400) for i=1,N do local r=string.format('%s', s) end",
        1436,
    ),
    (
        "gsub_600",
        "local s=string.rep('ab',300) for i=1,N do local r=string.gsub(s, 'a', 'c') end",
        47,
    ),
    (
        "rep_900",
        "for i=1,N do local r=string.rep('y', 900) end",
        1483,
    ),
    (
        "concat_op",
        "local a=string.rep('q',300) for i=1,N do local r=a..a..a end",
        4997,
    ),
    ("arith", "local x=0 for i=1,N do x=x+i*2 end", 33664),
    ("tables", "for i=1,N do local t={i,i,i} end", 16832),
];

/// Runs `function on_tick() local N=<n> <body> end` once on a fresh engine
/// backend; returns whether the callback faulted.
fn faults(body: &str, n: u64) -> bool {
    let src = format!("function on_tick() local N={n} {body} end");
    let mut b = LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), LuaConfig::engine())
        .expect("the probe script must load");
    let view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(1);
    let mut cmd = HostCommandQueue::default();
    b.on_tick(&mut HostCtx {
        view: &view,
        rng: &mut rng,
        cmd: &mut cmd,
    });
    b.is_faulted()
}

/// Largest `n` in `0..=LIMIT` for which `body` does not fault: doubling from 1,
/// then bisection between the last passing and the first faulting count.
fn n_max(body: &str) -> u64 {
    if faults(body, 1) {
        return 0;
    }
    let mut ok = 1;
    let mut bad = 0;
    while ok < LIMIT {
        let next = ok * 2;
        if faults(body, next) {
            bad = next;
            break;
        }
        ok = next;
    }
    if bad == 0 {
        return ok;
    }
    while bad - ok > 1 {
        let mid = ok + (bad - ok) / 2;
        if faults(body, mid) {
            bad = mid;
        } else {
            ok = mid;
        }
    }
    ok
}

/// REQ-WEB-005: the budget edge of each operation equals the native reference
/// (2091 / 1092 / 1436 / 47 / 1483 / 4997 / 33664 / 16832).
#[test]
fn req_web_005_budget_edge_equals_native_reference() {
    let mut mismatches = Vec::new();
    for (name, body, want) in OPS {
        let got = n_max(body);
        println!("{name} n_max={got}");
        if got != want {
            mismatches.push(format!("{name}: n_max={got}, reference {want}"));
        }
    }
    assert!(
        mismatches.is_empty(),
        "budget edge differs from the reference: {mismatches:?}"
    );
}

/// REQ-WEB-005: the edge is sharp: `n_max` passes and `n_max + 1` faults, for
/// every operation (guards the search itself against a non-monotonic budget).
#[test]
fn req_web_005_budget_edge_is_sharp() {
    for (name, body, want) in OPS {
        assert!(!faults(body, want), "{name}: N={want} must not fault");
        assert!(faults(body, want + 1), "{name}: N={} must fault", want + 1);
    }
}
