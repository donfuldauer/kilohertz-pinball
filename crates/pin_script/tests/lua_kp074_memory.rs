#![cfg(feature = "lua")]
//! #168 KP-074, KHZ 33: D25 (logical LP64 heap accounting with a real-byte
//! backstop at 2x the cap), SPEC §3.4 ("The heap cap is counted in logical
//! (LP64) sizes"), REQ-WEB-005 (SPEC §4 Phase 9). Black-box through
//! `LuaScriptBackend`:
//!
//! * `used_memory()` is the logical heap: creating one object moves it by
//!   that object's Lua 5.4.9 LP64 size (a table 56 bytes: the KHZ 34 id word
//!   that makes it 64 bytes real is not charged; a long string 24 + length +
//!   1; a Lua closure 32; a `gmatch` iterator 176: a C closure with three
//!   upvalues, 32 + 3 x 16, plus a full userdata, header 32 + the constant
//!   payload charge 64);
//! * the cap trips at the logical size, as `MemoryLimit` (a `pcall` cannot
//!   catch it), and the heap never goes past the cap;
//! * the collector's schedule is a function of logical bytes only, so a
//!   mixed workload gives the same heap trace every run.

use pin_core::{
    HostCommandQueue, HostCtx, HostView, Pcg32, ScriptError, SeedableRng, TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};

fn tick(b: &mut LuaScriptBackend) -> HostCommandQueue {
    tick_at(b, 0)
}

/// One `on_tick` at sim tick `t` (`HostView::tick`): each tick has its own
/// D45 allowance only when its `t` differs from the previous callback's.
fn tick_at(b: &mut LuaScriptBackend, t: u64) -> HostCommandQueue {
    let view = HostView {
        tick: t,
        ..HostView::default()
    };
    let mut rng = Pcg32::seed_from_u64(7);
    let mut cmd = HostCommandQueue::default();
    b.on_tick(&mut HostCtx {
        view: &view,
        rng: &mut rng,
        cmd: &mut cmd,
    });
    cmd
}

fn backend(src: &str, cfg: LuaConfig) -> LuaScriptBackend {
    LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), cfg)
        .unwrap_or_else(|e| panic!("{src}: {e}"))
}

/// `used_memory()` after each of `ticks` ticks.
fn trace(b: &mut LuaScriptBackend, ticks: usize) -> Vec<usize> {
    (0..ticks)
        .map(|_| {
            tick(b);
            b.used_memory()
        })
        .collect()
}

/// Heap growth per tick of a script that, after `WARM` idle ticks (the
/// collector has nothing left to free), stores one new `make` object per
/// tick into a pre-sized array (no table resize, no garbage).
fn growth_per_tick(make: &str) -> Vec<i64> {
    const WARM: usize = 200;
    let src = format!(
        "K = {{}} for j = 1, 64 do K[j] = false end I = 0 \
         function on_tick() I = I + 1 if I > {WARM} then K[I - {WARM}] = {make} end end"
    );
    let mut b = backend(&src, LuaConfig::engine());
    let t = trace(&mut b, WARM + 16);
    t.windows(2)
        .skip(WARM - 1)
        .map(|w| w[1] as i64 - w[0] as i64)
        .collect()
}

/// KHZ 33 (D25, REQ-WEB-005): `used_memory()` counts the LP64 size of each
/// object, whatever the target's real layout, and is the same every run.
#[test]
fn khz33_req_web_005_used_memory_counts_lp64_object_sizes() {
    for (make, size) in [
        ("{}", 56),
        ("string.rep('x', 100)", 24 + 100 + 1),
        ("function() end", 32),
        ("string.gmatch('a', 'a')", (32 + 3 * 16) + (32 + 64)),
        ("nil", 0),
    ] {
        let g = growth_per_tick(make);
        assert_eq!(g, vec![size; g.len()], "{make}");
        assert_eq!(g, growth_per_tick(make), "{make}: second run");
    }
    // After load: > 0 and identical for two states of the same script.
    let a = backend("x = {1, 2, 3}", LuaConfig::engine()).used_memory();
    let b = backend("x = {1, 2, 3}", LuaConfig::engine()).used_memory();
    assert!(a > 0);
    assert_eq!(a, b);
}

/// KHZ 33 (D25, SPEC §3.4): a script that keeps allocating hits the engine's
/// 2 MiB cap as `MemoryLimit`, the logical heap never exceeds the cap (the
/// allocation that would cross it is refused), and the fault comes at the
/// same tick and heap every run. A `pcall` around the allocation does not
/// change that (the sandbox re-raises memory errors). Each tick is its own
/// `view.tick` (#169 KP-075): D45 (SPEC §3.4) shares one 200 000-unit
/// allowance among callbacks with the same tick, and about 500 ticks of
/// about 330 units each at one tick value faulted `BudgetExceeded` at tick
/// 482, before the cap.
#[test]
fn khz33_cap_trips_at_the_logical_size_as_memory_limit() {
    let cap = LuaConfig::engine().memory_limit_bytes;
    for body in [
        "N = N + 1 K[N] = string.rep('x', 4000) .. N",
        "N = N + 1 local ok = pcall(function() K[N] = string.rep('x', 4000) .. N end)",
    ] {
        let run = || {
            let mut b = backend(
                &format!("K = {{}} N = 0 function on_tick() {body} end"),
                LuaConfig::engine(),
            );
            let mut heap = vec![b.used_memory()];
            let mut ticks = 0;
            while !b.is_faulted() {
                ticks += 1;
                tick_at(&mut b, ticks);
                heap.push(b.used_memory());
                assert!(ticks < 10_000, "{body}: never reached the cap");
            }
            assert_eq!(b.last_error(), Some(&ScriptError::MemoryLimit), "{body}");
            (ticks, heap)
        };
        let (ticks, heap) = run();
        let max = heap.iter().copied().max().unwrap_or(0);
        assert!(max <= cap, "{body}: heap {max} over the cap {cap}");
        // Each kept string is ~4 KiB: the fault comes within one string of
        // the cap, not at the 4 MiB backstop.
        assert!(max > cap - 3 * 4096, "{body}: faulted early at {max}");
        assert!(ticks > 400, "{body}: {ticks}");
        assert_eq!((ticks, heap), run(), "{body}: second run");
    }
}

/// KHZ 33 (D25, REQ-WEB-005): the collector paces itself by logical bytes:
/// a mixed workload with garbage (tables, strings, closures, iterators,
/// table growth) gives the identical heap trace on every run, and the
/// collector does free memory during it.
#[test]
fn khz33_gc_schedule_is_reproducible() {
    let src = "T = {} I = 0 \
        function on_tick() I = I + 1 \
          local t = {} for j = 1, I % 37 do t[j] = j .. 'x' end \
          local s = string.rep('ab', I % 300) \
          local f = function() return s end \
          for w in string.gmatch('a b c', '%a') do t[#t + 1] = w end \
          T[I % 50 + 1] = {t, f, s} \
        end";
    let run = |cfg: LuaConfig| trace(&mut backend(src, cfg), 3000);
    for cfg in [LuaConfig::engine(), LuaConfig::default()] {
        let a = run(cfg);
        assert!(
            a.windows(2).any(|w| w[1] < w[0]),
            "the collector never freed anything"
        );
        assert_eq!(a, run(cfg));
    }
}

/// D25: a source whose compiled form does not fit the logical cap is a
/// `MemoryLimit` at load, never a reason to raise the cap.
#[test]
fn khz33_load_past_the_cap_is_memory_limit() {
    let cfg = LuaConfig {
        memory_limit_bytes: 64 << 10,
        ..LuaConfig::engine()
    };
    let src: String = (0..4000).map(|i| format!("v{i} = 'k{i}'\n")).collect();
    let e = LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), cfg).unwrap_err();
    assert_eq!(e, ScriptError::MemoryLimit);
}
