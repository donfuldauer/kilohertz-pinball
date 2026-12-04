#![cfg(all(feature = "lua", feature = "wasmtime"))]
//! #169 KP-075 independent spec tests: the per-tick script budget (D45, SPEC
//! §0 and §3.4; REQ-WEB-005 for Lua, REQ-WEB-006 for Wasm).
//!
//! D45: 200 000 units per tick (Lua: exact instructions plus KHZ charges;
//! Wasm: wasmtime fuel) are shared by the `on_switch_edge` calls and the
//! `on_tick` of one sim tick (one `HostView::tick`). Each callback runs with
//! `min(per-callback budget, units left this tick)` and what it used is
//! subtracted exactly; the callback that runs out, or the first one that finds
//! nothing left, is a `BudgetExceeded` fault exactly like a per-callback kill.
//! `on_init` (and a Wasm start function) do not count.
//!
//! Black-box: nothing here reads the implementation. Unit costs are derived by
//! calibration through the public API:
//!
//! * Wasm: what a callback needs is the minimal `fuel_per_callback` under
//!   which it succeeds alone (bisection, as `spec_kp047_wasm_fuel.rs` does for
//!   the start function); what it uses (what the pool loses) is measured
//!   through the pool and is its need plus a constant tail (see `WasmCal`).
//!   The guest's work function is built so that its need is `base + n` fuel
//!   for a work amount `n` (checked, not assumed). DECISIONS "#169 KP-075 —
//!   Wasm "exactly 200 000 fuel" in the spec tests".
//! * Lua: a callback's units are `base + k` for a `for i = 1, k do end` loop
//!   (one `FORLOOP` per iteration). A lone callback under a per-callback budget
//!   `G` does not stop exactly at `G` units: the kill lands on the count-hook
//!   granularity of the vendored Lua (the S8 overshoot). So the observable rule
//!   is: a callback granted `G` units passes iff its units are at most `K(G)`,
//!   where `K(G) >= G` is measured on a lone callback with
//!   `instruction_budget = G`. D45 then says a callback that finds `left` units
//!   in the pool behaves exactly like a lone callback with
//!   `instruction_budget = left` when `left` is at least one hook interval
//!   (`pin_script::lua::HOOK_INTERVAL`); a smaller grant keeps the backend's
//!   interval, so it behaves like a lone callback with `instruction_budget` =
//!   one interval whose first hook kills (`lua_pool_allowed`); the per-kind `base` is recovered from the
//!   step of `K` (see `lua_base`). DECISIONS "#169 KP-075 — Lua per-tick
//!   boundary in the spec tests" records this reading of the brief.

mod spec_support;

use pin_core::{
    CoilId, HostCommandQueue, HostCtx, HostView, Pcg32, ScriptError, SeedableRng, SoundId,
    SwitchEdge, SwitchId, TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::lua::{HOOK_INTERVAL, LuaConfig, LuaScriptBackend};
use pin_script::wasm::{WasmConfig, WasmScriptBackend};
use proptest::prelude::*;
use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::sync::{Mutex, OnceLock};

/// D45: the per-tick allowance in units.
const POOL: u64 = 200_000;
/// A per-callback budget high enough that only the pool binds.
const BIG: u32 = 1_000_000;
/// The smallest grant for which the Lua model predicts a kill: the guest chunk
/// itself runs under the per-callback budget when it loads, so tiny budgets
/// cannot be measured on a lone callback, and below it a KHZ charge can kill
/// at once. A pooled grant below one hook interval (`HOOK_INTERVAL`, 1 000
/// instructions) but at least this behaves like a lone callback whose hook
/// interval is the whole interval (see `lua_pool_allowed`).
const LUA_MIN_GRANT: u64 = 64;
/// The bound on how far past its grant a Lua callback may run before the
/// count hook kills it (S8: at most 2 018 units over 200 000; the brief allows
/// 202 100).
const LUA_OVERSHOOT: u64 = 2_100;

// ---------------------------------------------------------------------------
// Shared harness.

/// One callback of a simulated sim tick. `work` is the loop count (Lua) or the
/// work amount (Wasm) of the callback.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Call {
    /// `on_switch_edge`; a closed edge pulses and holds its marker coil.
    Edge { closed: bool, work: u64 },
    /// `on_tick`; it shows scene 1 as its marker.
    Tick { work: u64 },
}

impl Call {
    fn open(work: u64) -> Self {
        Call::Edge {
            closed: false,
            work,
        }
    }
    fn closed(work: u64) -> Self {
        Call::Edge { closed: true, work }
    }
    fn work(self) -> u64 {
        match self {
            Call::Edge { work, .. } | Call::Tick { work } => work,
        }
    }
    /// The same kind with another work amount.
    fn with(self, work: u64) -> Self {
        match self {
            Call::Edge { closed, .. } => Call::Edge { closed, work },
            Call::Tick { .. } => Call::Tick { work },
        }
    }
}

/// The host side of one backend: view, generator and command queue.
struct World {
    view: HostView,
    rng: Pcg32,
    cmd: HostCommandQueue,
    /// Edges delivered so far (the marker of the next edge is `edges + 1`).
    edges: u64,
}

impl World {
    fn new() -> Self {
        Self {
            view: HostView::default(),
            rng: Pcg32::seed_from_u64(7),
            cmd: HostCommandQueue::default(),
            edges: 0,
        }
    }

    fn ctx(&mut self) -> HostCtx<'_> {
        HostCtx {
            view: &self.view,
            rng: &mut self.rng,
            cmd: &mut self.cmd,
        }
    }

    /// Delivers one call with the current `view.tick`. The Wasm guest reads
    /// its work amount from `persist[2]` (edges) or `persist[0]` (`on_tick`)
    /// and uses the switch id as its marker coil; the Lua guest takes its
    /// work from its own queue and counts edges itself.
    fn call(&mut self, b: &mut dyn TableScriptBackend, c: Call) {
        match c {
            Call::Edge { closed, work } => {
                self.edges += 1;
                self.view.persist[2] = i64::try_from(work).expect("work fits i64");
                let marker = u16::try_from(self.edges).expect("marker fits u16");
                let edge = if closed {
                    SwitchEdge::Closed
                } else {
                    SwitchEdge::Opened
                };
                b.on_switch_edge(SwitchId(marker), edge, &mut self.ctx());
            }
            Call::Tick { work } => {
                self.view.persist[0] = i64::try_from(work).expect("work fits i64");
                b.on_tick(&mut self.ctx());
            }
        }
    }

    /// One simulated sim tick: clears the queue (as the sim does), sets
    /// `view.tick` once, delivers every call with that same tick and returns
    /// the tick's queue.
    fn sim_tick(
        &mut self,
        b: &mut dyn TableScriptBackend,
        tick: u64,
        calls: &[Call],
    ) -> HostCommandQueue {
        self.cmd.clear();
        self.view.tick = tick;
        for &c in calls {
            self.call(b, c);
        }
        self.cmd.clone()
    }
}

/// Fault state common to both backends.
trait Faults: TableScriptBackend {
    fn faulted(&self) -> bool;
    fn faults(&self) -> u32;
    fn error(&self) -> Option<ScriptError>;
}

impl Faults for LuaScriptBackend {
    fn faulted(&self) -> bool {
        self.is_faulted()
    }
    fn faults(&self) -> u32 {
        self.fault_count()
    }
    fn error(&self) -> Option<ScriptError> {
        self.last_error().cloned()
    }
}

impl Faults for WasmScriptBackend {
    fn faulted(&self) -> bool {
        self.is_faulted()
    }
    fn faults(&self) -> u32 {
        self.fault_count()
    }
    fn error(&self) -> Option<ScriptError> {
        self.last_error().cloned()
    }
}

/// Asserts the D45 fault state: one `BudgetExceeded` fault.
fn assert_budget_fault(b: &dyn Faults, what: &str) {
    assert!(b.faulted(), "{what}: must fault");
    assert_eq!(b.faults(), 1, "{what}: exactly one fault");
    assert_eq!(
        b.error(),
        Some(ScriptError::BudgetExceeded),
        "{what}: the fault is BudgetExceeded"
    );
}

/// Largest `x` in `0..hi` with `pass(x)`, or `None` when `pass(0)` fails;
/// `pass` must be monotone (true then false) and `pass(hi)` false.
fn max_pass(hi: u64, mut pass: impl FnMut(u64) -> bool) -> Option<u64> {
    if !pass(0) {
        return None;
    }
    assert!(!pass(hi), "search bound {hi} still passes");
    let (mut ok, mut bad) = (0, hi);
    while bad - ok > 1 {
        let mid = ok + (bad - ok) / 2;
        if pass(mid) {
            ok = mid;
        } else {
            bad = mid;
        }
    }
    Some(ok)
}

/// Smallest `x` in `lo..=hi` with `pass(x)`; `pass` monotone false then true,
/// `pass(hi)` true.
fn min_pass(lo: u64, hi: u64, mut pass: impl FnMut(u64) -> bool) -> u64 {
    assert!(pass(hi), "search bound {hi} does not pass");
    if pass(lo) {
        return lo;
    }
    let (mut bad, mut ok) = (lo, hi);
    while ok - bad > 1 {
        let mid = bad + (ok - bad) / 2;
        if pass(mid) {
            ok = mid;
        } else {
            bad = mid;
        }
    }
    ok
}

fn budget_u32(units: u64) -> u32 {
    u32::try_from(units).expect("budget fits u32")
}

// ---------------------------------------------------------------------------
// Expected outcome model and queue check (both backends).

/// Where the D45 model says a run faults: `(tick index, call index)`.
type FaultAt = Option<(usize, usize)>;

/// D45 reference model over several sim ticks (per-callback budget above the
/// pool). `units(c)` is the exact cost of a call; `allowed(c, left)` is the
/// largest unit count a call granted `left` units completes with (`>= left`).
/// A call that completes above its grant leaves 0 (the subtraction
/// saturates), so the next call of that tick finds nothing left.
fn model(
    ticks: &[Vec<Call>],
    units: impl Fn(Call) -> u64,
    mut allowed: impl FnMut(Call, u64) -> u64,
) -> FaultAt {
    for (t, calls) in ticks.iter().enumerate() {
        let mut left = POOL;
        for (i, &c) in calls.iter().enumerate() {
            if left == 0 {
                return Some((t, i));
            }
            let u = units(c);
            if u <= left {
                left -= u;
            } else if u <= allowed(c, left) {
                left = 0;
            } else {
                return Some((t, i));
            }
        }
    }
    None
}

/// Checks the queues of a run against the model's fault position: completed
/// callbacks keep their commands (closed edges: pulse and hold of the marker,
/// `on_tick`: scene 1); the faulting callback's commands are rolled back;
/// every coil held so far is released in the fault tick (and nothing else
/// except possibly the faulting edge's own coil); later callbacks and ticks
/// add nothing.
fn check_queues(
    ticks: &[Vec<Call>],
    fault: FaultAt,
    queues: &[HostCommandQueue],
) -> Result<(), String> {
    let mut marker = 0u16;
    let mut held: BTreeSet<u16> = BTreeSet::new();
    for (t, calls) in ticks.iter().enumerate() {
        let q = &queues[t];
        if matches!(fault, Some((ft, _)) if t > ft) {
            if !q.is_empty() {
                return Err(format!("tick {t} after the fault has commands: {q:?}"));
            }
            continue;
        }
        let (mut pulses, mut holds, mut scenes) = (Vec::new(), Vec::new(), 0usize);
        let mut faulting_coil = None;
        let mut faulted_here = false;
        for (i, &c) in calls.iter().enumerate() {
            if let Call::Edge { .. } = c {
                marker += 1;
            }
            if fault == Some((t, i)) {
                faulted_here = true;
                if let Call::Edge { closed: true, .. } = c {
                    faulting_coil = Some(marker);
                }
                break;
            }
            match c {
                Call::Edge { closed: true, .. } => {
                    pulses.push((CoilId(marker), 1u16));
                    holds.push((CoilId(marker), true));
                    held.insert(marker);
                }
                Call::Edge { closed: false, .. } => {}
                Call::Tick { .. } => scenes += 1,
            }
        }
        if q.coil_pulses.as_slice() != pulses.as_slice() {
            return Err(format!(
                "tick {t}: pulses {:?}, want {pulses:?}",
                q.coil_pulses
            ));
        }
        if q.display_scenes.len() != scenes || q.display_scenes.iter().any(|s| s.0 != 1) {
            return Err(format!(
                "tick {t}: scenes {:?}, want {scenes} x scene 1",
                q.display_scenes
            ));
        }
        if q.coil_holds.len() < holds.len() || q.coil_holds[..holds.len()] != holds[..] {
            return Err(format!(
                "tick {t}: holds {:?}, want prefix {holds:?}",
                q.coil_holds
            ));
        }
        let rest = &q.coil_holds[holds.len()..];
        if faulted_here {
            if rest.iter().any(|&(_, on)| on) {
                return Err(format!("tick {t}: a hold after the fault: {rest:?}"));
            }
            let released: BTreeSet<u16> = rest.iter().map(|(c, _)| c.0).collect();
            let mut may: BTreeSet<u16> = held.clone();
            may.extend(faulting_coil);
            if !held.is_subset(&released) || !released.is_subset(&may) {
                return Err(format!(
                    "tick {t}: released {released:?}, want every held coil {held:?} \
                     (plus at most {faulting_coil:?})"
                ));
            }
        } else if !rest.is_empty() {
            return Err(format!("tick {t}: unexpected releases {rest:?}"));
        }
        let mut other = q.clone();
        other.coil_pulses.clear();
        other.coil_holds.clear();
        other.display_scenes.clear();
        if !other.is_empty() {
            return Err(format!("tick {t}: unexpected commands {other:?}"));
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Lua guest.

fn lua_cfg(instruction_budget: u32) -> LuaConfig {
    LuaConfig {
        memory_limit_bytes: 16 << 20,
        instruction_budget,
    }
}

fn lua_list(out: &mut String, items: impl Iterator<Item = u64>) {
    out.push('{');
    for (i, v) in items.enumerate() {
        if i > 0 {
            out.push(',');
        }
        let _ = write!(out, "{v}");
    }
    out.push('}');
}

/// The Lua guest for `ticks`: every edge and every `on_tick` takes its loop
/// count from a queue in call order, so the cost of each callback is
/// `base(kind) + loop count` units. A closed edge pulses and holds coil `j`
/// (its 1-based edge number), `on_tick` shows scene 1, `on_init` loops `init`
/// times.
fn lua_src(ticks: &[Vec<Call>], init: u64) -> String {
    let calls = || ticks.iter().flatten().copied();
    let mut s = String::from("local K = ");
    lua_list(
        &mut s,
        calls()
            .filter(|c| matches!(c, Call::Edge { .. }))
            .map(Call::work),
    );
    s.push_str("\nlocal T = ");
    lua_list(
        &mut s,
        calls()
            .filter(|c| matches!(c, Call::Tick { .. }))
            .map(Call::work),
    );
    let _ = write!(
        s,
        "
local j, tj = 0, 0
function on_init()
  for i = 1, {init} do end
end
function on_switch(id, closed)
  j = j + 1
  if closed then
    pinball.pulse_coil(j, 1)
    pinball.hold_coil(j, true)
  end
  for i = 1, K[j] do end
end
function on_tick()
  tj = tj + 1
  pinball.show_scene(1)
  for i = 1, T[tj] do end
end
"
    );
    s
}

fn lua_backend(ticks: &[Vec<Call>], init: u64, cfg: LuaConfig) -> LuaScriptBackend {
    LuaScriptBackend::new(lua_src(ticks, init).as_bytes(), &NameTables::default(), cfg)
        .unwrap_or_else(|e| panic!("the Lua guest must load: {e}"))
}

/// Runs `ticks` (view.tick = 1, 2, ...) on a fresh Lua guest; returns the
/// backend and each tick's queue.
fn lua_run(ticks: &[Vec<Call>], cfg: LuaConfig) -> (LuaScriptBackend, Vec<HostCommandQueue>) {
    let mut b = lua_backend(ticks, 0, cfg);
    let mut w = World::new();
    let queues = ticks
        .iter()
        .zip(1u64..)
        .map(|(calls, t)| w.sim_tick(&mut b, t, calls))
        .collect();
    (b, queues)
}

/// Whether one sim tick of `calls` completes without a fault.
fn lua_pass(calls: &[Call], budget: u32) -> bool {
    !lua_run(&[calls.to_vec()], lua_cfg(budget)).0.is_faulted()
}

/// Largest loop count a lone callback shaped like `c` completes with under a
/// per-callback budget of `g` units (`None`: not even 0).
fn lua_lone_max(c: Call, g: u64) -> Option<u64> {
    let budget = budget_u32(g);
    max_pass(g + 20_000, |k| lua_pass(&[c.with(k)], budget))
}

/// Calibrated per-kind fixed costs of the Lua guest (units).
#[derive(Debug, Clone, Copy)]
struct LuaCal {
    open: u64,
    closed: u64,
    tick: u64,
}

impl LuaCal {
    fn base(&self, c: Call) -> u64 {
        match c {
            Call::Edge { closed: false, .. } => self.open,
            Call::Edge { closed: true, .. } => self.closed,
            Call::Tick { .. } => self.tick,
        }
    }
    fn units(&self, c: Call) -> u64 {
        self.base(c) + c.work()
    }
}

/// `K(left)` for a call shaped like `c`: the largest unit count a lone
/// callback with `instruction_budget = left` completes with (memoised). For
/// `left >= HOOK_INTERVAL` a pooled callback granted `left` behaves the same;
/// below one interval the pooled callback keeps the interval of the backend
/// (1 000), not `left`, so use `lua_pool_allowed` there.
fn lua_allowed(cal: &LuaCal, c: Call, left: u64) -> u64 {
    static MEMO: OnceLock<Mutex<HashMap<(u8, u64), u64>>> = OnceLock::new();
    let kind = match c {
        Call::Edge { closed: false, .. } => 0u8,
        Call::Edge { closed: true, .. } => 1,
        Call::Tick { .. } => 2,
    };
    let memo = MEMO.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(&k) = memo.lock().expect("memo").get(&(kind, left)) {
        return k;
    }
    assert!(
        left >= LUA_MIN_GRANT,
        "K({left}) is not measurable: the guest needs a budget to load"
    );
    let k = match lua_lone_max(c, left) {
        Some(max) => cal.base(c) + max,
        None => cal.base(c).saturating_sub(1),
    };
    memo.lock().expect("memo").insert((kind, left), k);
    k
}

/// The largest unit count a pooled callback shaped like `c` completes with when
/// the pool grants it `left` units: `K(left)` from `HOOK_INTERVAL` up. Below
/// one interval the callback keeps the backend's hook interval (1 000), so it
/// is killed only at its first hook, whatever the grant: it behaves like a
/// lone callback with `instruction_budget` = one interval whose first hook
/// kills, and its boundary is the same for every grant in
/// `LUA_MIN_GRANT..HOOK_INTERVAL` (DECISIONS "#169 KP-075 — pool-model
/// yardstick for a grant below one hook interval"). That boundary is measured
/// through the pool with 500 units left (memoised per kind).
fn lua_pool_allowed(cal: &LuaCal, c: Call, left: u64) -> u64 {
    if left >= u64::from(HOOK_INTERVAL) {
        return lua_allowed(cal, c, left);
    }
    assert!(
        left >= LUA_MIN_GRANT,
        "below {LUA_MIN_GRANT} a KHZ charge may kill at once"
    );
    static FIRST_HOOK: [OnceLock<u64>; 3] = [OnceLock::new(), OnceLock::new(), OnceLock::new()];
    let slot = match c {
        Call::Edge { closed: false, .. } => 0,
        Call::Edge { closed: true, .. } => 1,
        Call::Tick { .. } => 2,
    };
    *FIRST_HOOK[slot].get_or_init(|| lua_pool_bound(cal, c, 500))
}

/// The largest unit count a callback shaped like `c` completes with in a tick
/// where a prefix `on_switch_edge` leaves exactly `left` units.
fn lua_pool_bound(cal: &LuaCal, c: Call, left: u64) -> u64 {
    let open = Call::open(0);
    let prefix = open.with(POOL - left - cal.base(open));
    assert_eq!(cal.units(prefix), POOL - left);
    let w = max_pass(left + 5_000, |w| lua_pass(&[prefix, c.with(w)], BIG))
        .expect("an empty callback fits a grant of at least LUA_MIN_GRANT");
    cal.base(c) + w
}

/// The fixed cost of a first callback of `first`'s kind, recovered from the
/// pool: with that callback at `k` iterations followed by an `on_tick` of `v`
/// iterations in the same tick, the `on_tick` passes iff the pool left,
/// `POOL - base - k`, is at least the smallest per-callback budget under which
/// a lone `on_tick` of `v` passes. Bisecting `k` at that step gives `base`
/// exactly, using lone `on_tick`s only as the yardstick.
fn lua_base(first: Call) -> u64 {
    let v = max_pass(400_000, |n| {
        lua_pass(&[first.with(0), Call::Tick { work: n }], BIG)
    })
    .expect("an empty tick passes");
    let g_lo = min_pass(v / 2, POOL, |g| {
        lua_pass(&[Call::Tick { work: v }], budget_u32(g))
    });
    let k_max = max_pass(POOL, |k| {
        lua_pass(&[first.with(k), Call::Tick { work: v }], BIG)
    })
    .expect("k = 0 passes by construction");
    POOL - k_max - g_lo
}

/// Calibrates the Lua guest once (D45 black-box calibration).
fn lua_cal() -> LuaCal {
    static CAL: OnceLock<LuaCal> = OnceLock::new();
    *CAL.get_or_init(|| {
        let cal = LuaCal {
            open: lua_base(Call::open(0)),
            closed: lua_base(Call::closed(0)),
            tick: lua_base(Call::Tick { work: 0 }),
        };
        assert!(
            (1..=500).contains(&cal.open)
                && (cal.open..=cal.open + 500).contains(&cal.closed)
                && (1..=500).contains(&cal.tick),
            "implausible Lua calibration {cal:?}"
        );
        cal
    })
}

/// The largest `on_tick` loop count that passes when the tick is granted `g`
/// units (a lone `on_tick` with `instruction_budget = g`).
fn lua_tick_max(g: u64) -> u64 {
    lua_lone_max(Call::Tick { work: 0 }, g).expect("an empty on_tick fits")
}

// ---------------------------------------------------------------------------
// Wasm guest.

const WASM_IMPORTS: &str = r#"
  (import "pinball" "pulse_coil" (func $pulse (param i32 i32)))
  (import "pinball" "hold_coil" (func $hold (param i32 i32)))
  (import "pinball" "show_scene" (func $scene (param i32)))
  (import "pinball" "persist_get" (func $pget (param i32) (result i64)))
  (memory (export "memory") 1)"#;

/// `$work(n)` costs `n` fuel plus a constant: `n & 7` single-fuel pads
/// (`i32.const` + `drop`) through a `br_table`, then `n >> 3` iterations of an
/// eight-operator loop. The tests check the cost is `base + n`, they do not
/// assume it.
const WASM_WORK: &str = r#"
  (func $pad (param $n i32)
    (block $b7 (block $b6 (block $b5 (block $b4 (block $b3 (block $b2 (block $b1 (block $b0
      (br_table $b7 $b6 $b5 $b4 $b3 $b2 $b1 $b0 $b0 (i32.and (local.get $n) (i32.const 7))))
      (drop (i32.const 0)))
      (drop (i32.const 0)))
      (drop (i32.const 0)))
      (drop (i32.const 0)))
      (drop (i32.const 0)))
      (drop (i32.const 0)))
      (drop (i32.const 0))))
  (func $work (param $n i32) (local $i i32)
    (call $pad (local.get $n))
    (local.set $i (i32.shr_u (local.get $n) (i32.const 3)))
    (block $done (loop $l
      (br_if $done (i32.eqz (local.get $i)))
      (local.set $i (i32.sub (local.get $i) (i32.const 1)))
      (br $l))))
  (func $spin (param $n i32)
    (block $done (loop $l
      (br_if $done (i32.eqz (local.get $n)))
      (local.set $n (i32.sub (local.get $n) (i32.const 1)))
      (br $l))))"#;

/// The Wasm guest. Edges work `persist[2]` and, when closed, pulse and hold
/// the coil named by the switch id; `on_tick` shows scene 1 and works
/// `persist[0]`; `on_init` works `persist[1]`; with `start = Some(n)` a start
/// function spins `n` loop iterations.
fn wasm_src(start: Option<u32>) -> String {
    let (start_fn, start_decl) = match start {
        Some(n) => (
            format!("(func $start (call $spin (i32.const {n})))"),
            "(start $start)",
        ),
        None => (String::new(), ""),
    };
    format!(
        r#"(module {WASM_IMPORTS} {WASM_WORK}
  {start_fn}
  (func (export "on_init") (call $work (i32.wrap_i64 (call $pget (i32.const 1)))))
  (func (export "on_tick")
    (call $scene (i32.const 1))
    (call $work (i32.wrap_i64 (call $pget (i32.const 0)))))
  (func (export "on_switch_edge") (param $id i32) (param $closed i32)
    (if (local.get $closed) (then
      (call $pulse (local.get $id) (i32.const 1))
      (call $hold (local.get $id) (i32.const 1))))
    (call $work (i32.wrap_i64 (call $pget (i32.const 2)))))
  {start_decl})"#
    )
}

fn wasm_cfg(fuel_per_callback: u64) -> WasmConfig {
    WasmConfig {
        memory_limit_bytes: 16 << 20,
        fuel_per_callback,
    }
}

fn wasm_backend(cfg: WasmConfig) -> WasmScriptBackend {
    WasmScriptBackend::new(wasm_src(None).as_bytes(), &NameTables::default(), cfg)
        .unwrap_or_else(|e| panic!("the Wasm guest must load: {e}"))
}

/// Runs `ticks` (view.tick = 1, 2, ...) on a fresh Wasm guest.
fn wasm_run(ticks: &[Vec<Call>], cfg: WasmConfig) -> (WasmScriptBackend, Vec<HostCommandQueue>) {
    let mut b = wasm_backend(cfg);
    let mut w = World::new();
    let queues = ticks
        .iter()
        .zip(1u64..)
        .map(|(calls, t)| w.sim_tick(&mut b, t, calls))
        .collect();
    (b, queues)
}

/// The minimal `fuel_per_callback` under which `c` succeeds alone.
fn wasm_min_fuel(c: Call) -> u64 {
    min_pass(1, 1 << 21, |fuel| {
        !wasm_run(&[vec![c]], wasm_cfg(fuel)).0.is_faulted()
    })
}

/// Calibrated fuel of the Wasm guest, per call kind: `need` is the minimal
/// `fuel_per_callback` under which a call of work 0 succeeds alone; `tail` is
/// the fuel a successful call uses beyond what it needs (wasmtime checks fuel
/// at function entries and loop headers, so the last few operators run after
/// the last check). A call of work `n` needs `need + n` and uses
/// `need + tail + n`; the pool subtracts what it used.
#[derive(Debug, Clone, Copy)]
struct WasmCal {
    need: [u64; 3],
    tail: [u64; 3],
}

fn kind(c: Call) -> usize {
    match c {
        Call::Edge { closed: false, .. } => 0,
        Call::Edge { closed: true, .. } => 1,
        Call::Tick { .. } => 2,
    }
}

impl WasmCal {
    /// The smallest grant under which `c` completes.
    fn need(&self, c: Call) -> u64 {
        self.need[kind(c)] + c.work()
    }
    /// The fuel `c` uses (what the pool loses).
    fn units(&self, c: Call) -> u64 {
        self.need(c) + self.tail[kind(c)]
    }
    /// The largest use of a call of `c`'s kind that completes with `left`.
    fn allowed(&self, c: Call, left: u64) -> u64 {
        left + self.tail[kind(c)]
    }
    /// The call of `c`'s kind that uses exactly `units` fuel.
    fn costing(&self, c: Call, units: u64) -> Call {
        c.with(units - self.units(c.with(0)))
    }
    /// The call of `c`'s kind that needs exactly `need` fuel.
    fn needing(&self, c: Call, need: u64) -> Call {
        c.with(need - self.need(c.with(0)))
    }
}

/// The fuel `first` uses, measured through the pool: after it, an open edge
/// passes iff it needs at most what is left.
fn wasm_used(cal_need: &[u64; 3], first: Call) -> u64 {
    let k = max_pass(POOL, |k| {
        !wasm_run(&[vec![first, Call::open(k)]], wasm_cfg(1_000_000))
            .0
            .is_faulted()
    })
    .expect("a cheap second edge passes");
    POOL - (cal_need[0] + k)
}

/// Calibrates the Wasm guest once (REQ-WEB-006 calibration) and checks that
/// the need is `base + n` fuel and the use `need + tail` for every kind and
/// work amount sampled (exact accounting: what a call uses does not depend on
/// its position or on how much fuel it was granted).
fn wasm_cal() -> WasmCal {
    static CAL: OnceLock<WasmCal> = OnceLock::new();
    *CAL.get_or_init(|| {
        let kinds = [Call::open(0), Call::closed(0), Call::Tick { work: 0 }];
        let need = kinds.map(wasm_min_fuel);
        let tail = kinds.map(|c| wasm_used(&need, c) - need[kind(c)]);
        let cal = WasmCal { need, tail };
        for n in [1u64, 2, 3, 6, 7, 8, 9, 15, 16, 17, 1_000, 65_537, 99_001] {
            for c in kinds.map(|c| c.with(n)) {
                assert_eq!(
                    wasm_min_fuel(c),
                    cal.need(c),
                    "{c:?}: the guest must need base + n ({cal:?})"
                );
            }
        }
        for n in [5u64, 1_000, 99_001] {
            for c in kinds.map(|c| c.with(n)) {
                assert_eq!(
                    wasm_used(&need, c),
                    cal.units(c),
                    "{c:?}: the pool must lose need + tail ({cal:?})"
                );
            }
        }
        assert!(need[0] >= 1 && need[1] > need[0], "{cal:?}");
        assert!(tail.iter().all(|&t| t <= 16), "{cal:?}");
        cal
    })
}

// ---------------------------------------------------------------------------
// 1. Lua: exact sharing (D45, REQ-WEB-005).

/// D45, REQ-WEB-005: one `on_tick` alone is bounded by the pool exactly as by
/// a per-callback budget of 200 000 units: with `instruction_budget`
/// 1 000 000 its largest loop count is that of a lone callback with
/// `instruction_budget = 200 000`, and one more iteration faults with
/// `BudgetExceeded`. The pool never kills inside 200 000 units, and the
/// overshoot is below 2 100 units (S8).
#[test]
fn d45_req_web_005_lua_single_on_tick_boundary_is_the_pool() {
    let cal = lua_cal();
    let n1 = max_pass(400_000, |n| lua_pass(&[Call::Tick { work: n }], BIG))
        .expect("an empty tick passes");
    assert_eq!(n1, lua_tick_max(POOL), "the pool acts as a 200 000 budget");
    let allowed = cal.tick + n1;
    assert!(
        (POOL..POOL + LUA_OVERSHOOT).contains(&allowed),
        "a lone on_tick may use {allowed} units (want 200 000 ..= 202 099)"
    );
    let (b, q) = lua_run(&[vec![Call::Tick { work: n1 + 1 }]], lua_cfg(BIG));
    assert_budget_fault(&b, "one iteration past the pool");
    assert!(q[0].is_empty(), "the faulting on_tick is rolled back");
}

/// D45, REQ-WEB-005: additivity with exact accounting and linear cost. After
/// one edge of `k` iterations (`base + k` units), the next `on_tick` behaves
/// exactly like a lone `on_tick` with `instruction_budget = 200 000 - base -
/// k`, for `k` across many hook intervals and both edge kinds: the pool
/// subtracts the edge's exact units, one unit per loop iteration.
#[test]
fn d45_req_web_005_lua_pool_subtracts_exact_units() {
    let cal = lua_cal();
    for k in [
        0u64, 1, 2, 3, 499, 998, 999, 1_000, 1_001, 1_007, 12_345, 99_999, 150_000, 198_000,
    ] {
        for closed in [false, true] {
            let edge = Call::Edge { closed, work: k };
            let left = POOL - cal.units(edge);
            let p = max_pass(400_000, |n| lua_pass(&[edge, Call::Tick { work: n }], BIG));
            assert_eq!(
                p,
                lua_lone_max(Call::Tick { work: 0 }, left),
                "edge {edge:?}: the tick must get exactly {left} units"
            );
        }
    }
}

/// Deterministic, uneven split of `total` into `parts` non-negative parts.
fn split(total: u64, parts: usize, seed: u64) -> Vec<u64> {
    let mut x = seed | 1;
    let mut w: Vec<u64> = (0..parts)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x % 1_000
        })
        .collect();
    let sum: u64 = w.iter().sum::<u64>().max(1);
    for v in &mut w {
        *v = *v * total / sum;
    }
    let short = total - w.iter().sum::<u64>();
    w[0] += short;
    w
}

/// D45, REQ-WEB-005: 512 edges plus `on_tick` share one pool. With the 512
/// edges using exactly 100 000 units, the `on_tick` boundary equals a lone
/// callback's under a 100 000 budget, and the total work at the boundary is
/// the same as a single `on_tick`'s (one pool, not one per callback). One more
/// iteration in `on_tick` faults (its scene marker is rolled back); one unit
/// more or less in an edge gives the `on_tick` exactly one unit less or more.
/// 513 callbacks using exactly 200 000 units pass and leave nothing: a 514th
/// callback in the same tick faults, while it passes when its own units are
/// left.
#[test]
fn d45_req_web_005_lua_513_callbacks_share_one_pool() {
    let cal = lua_cal();
    let n1 = max_pass(400_000, |n| lua_pass(&[Call::Tick { work: n }], BIG)).expect("passes");
    let ks = split(100_000 - 512 * cal.open, 512, 0x0169);
    let calls = |ks: &[u64], n: u64| {
        let mut v: Vec<Call> = ks.iter().map(|&k| Call::open(k)).collect();
        v.push(Call::Tick { work: n });
        v
    };
    let used: u64 = ks.iter().map(|&k| cal.units(Call::open(k))).sum();
    assert_eq!(used, 100_000);
    let n513 = max_pass(400_000, |n| lua_pass(&calls(&ks, n), BIG)).expect("passes");
    assert_eq!(
        n513,
        lua_tick_max(100_000),
        "on_tick gets exactly what is left"
    );
    assert_eq!(
        n1 - n513,
        100_000,
        "the boundary total of 513 callbacks equals that of one callback"
    );

    let (b, q) = lua_run(&[calls(&ks, n513)], lua_cfg(BIG));
    assert!(!b.is_faulted(), "{:?}", b.last_error());
    assert_eq!(q[0].display_scenes.len(), 1, "on_tick completed");
    let (b, q) = lua_run(&[calls(&ks, n513 + 1)], lua_cfg(BIG));
    assert_budget_fault(&b, "one more on_tick iteration");
    assert!(q[0].display_scenes.is_empty(), "on_tick is rolled back");
    // One unit more or less in any edge moves the tick's grant by one unit:
    // the on_tick then passes iff a lone on_tick passes under that grant.
    for at in [0usize, 255, 511] {
        for (delta, grant) in [(1i64, 99_999u64), (-1, 100_001)] {
            let mut ks2 = ks.clone();
            ks2[at] = ks2[at].saturating_add_signed(delta);
            let want = n513 <= lua_tick_max(grant);
            let (b, q) = lua_run(&[calls(&ks2, n513)], lua_cfg(BIG));
            assert_eq!(!b.is_faulted(), want, "edge {at} {delta:+}");
            assert_eq!(q[0].display_scenes.len(), usize::from(want));
            if !want {
                assert_budget_fault(&b, &format!("edge {at} {delta:+}"));
            }
        }
    }
    assert!(
        lua_pass(&calls(&ks, n513), BIG) && n513 <= lua_tick_max(100_001),
        "one unit less never hurts"
    );

    // Exactly 200 000 units: the 513 callbacks pass, and a 514th callback in
    // the same tick finds nothing left and faults; with its own units left it
    // passes.
    let mut exact = calls(&ks, 100_000 - cal.tick);
    assert_eq!(exact.iter().map(|&c| cal.units(c)).sum::<u64>(), POOL);
    let (b, q) = lua_run(&[exact.clone()], lua_cfg(BIG));
    assert!(!b.is_faulted(), "{:?}", b.last_error());
    assert_eq!(q[0].display_scenes.len(), 1);
    exact.push(Call::closed(0));
    let (b, q) = lua_run(&[exact.clone()], lua_cfg(BIG));
    assert_budget_fault(&b, "a 514th callback after exactly 200 000 units");
    assert!(
        q[0].coil_pulses.is_empty(),
        "the 514th callback did not run"
    );
    assert_eq!(q[0].display_scenes.len(), 1, "the 513 callbacks are kept");
    let last = exact.len() - 2;
    exact[last] = Call::Tick {
        work: 100_000 - cal.tick - cal.units(Call::closed(0)),
    };
    let (b, q) = lua_run(&[exact], lua_cfg(BIG));
    assert!(!b.is_faulted(), "{:?}", b.last_error());
    assert_eq!(q[0].coil_pulses.len(), 1, "the 514th callback ran");
}

// ---------------------------------------------------------------------------
// 2. Lua adversarial tick (D45, S8).

/// D45 (S8 adversarial tick): 512 closed edges plus `on_tick`, each 99 % of
/// the engine's 100 000 per-callback budget, under `LuaConfig::engine()`.
/// Two callbacks complete (their pulses and holds are kept), the third is
/// killed when the pool runs out (its commands are rolled back, both held
/// coils are released), the fault is `BudgetExceeded`, and the allowance the
/// tick actually got is 200 000 ..= 202 099 units. The remaining edges and
/// `on_tick` are delivered and ignored.
#[test]
fn d45_lua_adversarial_tick_faults_on_the_third_callback() {
    let cal = lua_cal();
    let big = Call::closed(99_000 - cal.closed);
    let u = cal.units(big);
    assert_eq!(u, 99_000, "99 % of the per-callback budget");
    let mut calls: Vec<Call> = vec![big; 512];
    calls.push(Call::Tick {
        work: 99_000 - cal.tick,
    });
    let engine = LuaConfig::engine();
    assert_eq!(engine.instruction_budget, 100_000);

    let mut b = lua_backend(&[calls.clone()], 0, engine);
    let mut w = World::new();
    w.view.tick = 1;
    for &c in &calls[..3] {
        w.call(&mut b, c);
    }
    assert_budget_fault(&b, "third adversarial callback");
    assert_eq!(
        w.cmd.coil_pulses.as_slice(),
        &[(CoilId(1), 1), (CoilId(2), 1)],
        "callbacks 1 and 2 kept their pulses, callback 3's are rolled back"
    );
    assert_eq!(
        &w.cmd.coil_holds[..2],
        &[(CoilId(1), true), (CoilId(2), true)]
    );
    let released: BTreeSet<u16> = w.cmd.coil_holds[2..]
        .iter()
        .map(|&(c, on)| {
            assert!(!on, "no hold after the fault");
            c.0
        })
        .collect();
    assert!(
        released.contains(&1)
            && released.contains(&2)
            && released.is_subset(&BTreeSet::from([1, 2, 3])),
        "held coils are released: {released:?}"
    );
    let after = w.cmd.clone();
    for &c in &calls[3..] {
        w.call(&mut b, c);
    }
    assert_eq!(w.cmd, after, "edges after the fault are ignored");
    assert_budget_fault(&b, "after the rest of the tick");

    // The allowance: callbacks 1 and 2 use exactly 2u; the third may use up
    // to K(200 000 - 2u) (measured on a lone callback, D45 grant rule).
    let left = POOL - 2 * u;
    let k3 = max_pass(99_000, |k3| {
        lua_pass(&[big, big, Call::closed(k3)], engine.instruction_budget)
    })
    .expect("an empty third callback fits");
    assert_eq!(
        Some(k3),
        lua_lone_max(Call::closed(0), left),
        "the third callback is granted exactly what is left"
    );
    let total = 2 * u + cal.units(Call::closed(k3));
    assert!(
        (POOL..POOL + LUA_OVERSHOOT).contains(&total),
        "units before the kill {total} (S8: 200 024 ..= 202 018)"
    );
}

// ---------------------------------------------------------------------------
// 3. Wasm: exact fuel sharing (D45, REQ-WEB-006).

/// D45, REQ-WEB-006: with `fuel_per_callback` 1 000 000, callbacks that each
/// use `c` fuel pass while the fuel the next one needs is left, i.e. `k`
/// callbacks pass for the largest `k` with `(k - 1) * c + need <= 200 000`;
/// the next one faults with `BudgetExceeded` (it needs more than is left, or
/// finds nothing left), its commands are rolled back and the coils held by the
/// earlier ones are released.
#[test]
fn d45_req_web_006_wasm_callbacks_pass_until_the_pool_is_crossed() {
    let cal = wasm_cal();
    for c in [13_400u64, 20_000, 40_000, 50_000, 66_667, 100_000, 200_000] {
        let edge = cal.costing(Call::closed(0), c);
        let need = cal.need(edge);
        let calls = vec![vec![edge; 16]];
        let fit = (1..16u64)
            .take_while(|k| (k - 1) * c + need <= POOL)
            .count();
        let (b, q) = wasm_run(&calls, wasm_cfg(1_000_000));
        assert_budget_fault(&b, &format!("use {c}"));
        assert_eq!(q[0].coil_pulses.len(), fit, "use {c}: {fit} complete");
        let fault = model(&calls, |c| cal.units(c), |c, l| cal.allowed(c, l));
        assert_eq!(fault, Some((0, fit)));
        check_queues(&calls, fault, &q).unwrap_or_else(|e| panic!("use {c}: {e}"));
    }
}

/// D45, REQ-WEB-006 ("513 callbacks use exactly 200 000 fuel, then fault"):
/// 512 edges plus `on_tick` using exactly 200 000 fuel in total pass, and a
/// 514th callback in the same tick finds nothing left and faults. At the
/// boundary (the 512 edges' use plus what `on_tick` needs is exactly
/// 200 000) all 513 pass; one more fuel unit in any edge or in `on_tick` makes
/// `on_tick` (the last one) fault with its scene rolled back.
#[test]
fn d45_req_web_006_wasm_513_callbacks_use_exactly_the_pool() {
    let cal = wasm_cal();
    let tick = Call::Tick { work: 0 };
    let tick_use = 3_333;
    let ns = split(
        POOL - tick_use - 512 * cal.units(Call::open(0)),
        512,
        0x5eed_0169,
    );
    let edges = |ns: &[u64]| -> Vec<Call> { ns.iter().map(|&n| Call::open(n)).collect() };

    let mut exact = edges(&ns);
    exact.push(cal.costing(tick, tick_use));
    assert_eq!(exact.iter().map(|&c| cal.units(c)).sum::<u64>(), POOL);
    let (b, q) = wasm_run(&[exact.clone()], wasm_cfg(1_000_000));
    assert!(!b.is_faulted(), "{:?}", b.last_error());
    assert_eq!(q[0].display_scenes.len(), 1, "on_tick completed");
    exact.push(Call::open(0));
    let (b, q) = wasm_run(&[exact], wasm_cfg(1_000_000));
    assert_budget_fault(&b, "a 514th callback after exactly 200 000 fuel");
    assert_eq!(q[0].display_scenes.len(), 1, "the 513 callbacks are kept");

    // The boundary: the tick needs exactly what the edges leave.
    let left = POOL - edges(&ns).iter().map(|&c| cal.units(c)).sum::<u64>();
    let build = |ns: &[u64], need: u64| {
        let mut v = edges(ns);
        v.push(cal.needing(tick, need));
        v
    };
    let (b, q) = wasm_run(&[build(&ns, left)], wasm_cfg(1_000_000));
    assert!(!b.is_faulted(), "{:?}", b.last_error());
    assert_eq!(q[0].display_scenes.len(), 1, "on_tick completed");
    let (b, q) = wasm_run(&[build(&ns, left + 1)], wasm_cfg(1_000_000));
    assert_budget_fault(&b, "one more fuel unit in on_tick");
    assert!(q[0].display_scenes.is_empty(), "on_tick is rolled back");
    for at in [0usize, 1, 256, 511] {
        let mut more = ns.clone();
        more[at] += 1;
        let (b, q) = wasm_run(&[build(&more, left)], wasm_cfg(1_000_000));
        assert_budget_fault(&b, &format!("one more fuel unit in edge {at}"));
        assert!(q[0].display_scenes.is_empty(), "the last callback faulted");
    }
}

/// D45, REQ-WEB-006 (S8 Wasm tick): under `WasmConfig::engine()` (100 000
/// fuel per callback), 512 closed edges and an `on_tick` using 99 000 fuel
/// each: two complete, the third faults with its commands rolled back and the
/// held coils released. The third is granted exactly the 2 000 left (a third
/// callback needing 2 000 passes there, one needing 2 001 faults), so the
/// tick's allowance is exactly 200 000 fuel.
#[test]
fn d45_req_web_006_wasm_adversarial_tick_uses_exactly_the_pool() {
    let cal = wasm_cal();
    let engine = WasmConfig::engine();
    assert_eq!(engine.fuel_per_callback, 100_000);
    let big = cal.costing(Call::closed(0), 99_000);
    let mut calls = vec![big; 512];
    calls.push(cal.costing(Call::Tick { work: 0 }, 99_000));
    let (b, q) = wasm_run(&[calls.clone()], engine);
    assert_budget_fault(&b, "third adversarial callback");
    let fault = model(&[calls.clone()], |c| cal.units(c), |c, l| cal.allowed(c, l));
    assert_eq!(fault, Some((0, 2)));
    check_queues(&[calls], fault, &q).unwrap_or_else(|e| panic!("{e}"));

    for (third, ok) in [(2_000u64, true), (2_001, false)] {
        let t = cal.needing(Call::closed(0), third);
        let (b, _) = wasm_run(&[vec![big, big, t]], engine);
        assert_eq!(!b.is_faulted(), ok, "third callback needing {third} fuel");
    }
}

// ---------------------------------------------------------------------------
// 4. Cheap edges (D45).

/// 100 sim ticks of 512 cheap open edges plus `on_tick`.
fn cheap_ticks() -> Vec<Vec<Call>> {
    let mut one = vec![Call::open(0); 512];
    one.push(Call::Tick { work: 0 });
    vec![one; 100]
}

/// Runs the cheap load: one `view.tick` per group (`same_tick` false) or one
/// `view.tick` for all 100 groups; the queue is cleared between groups.
/// Returns how many `on_tick`s completed.
fn run_cheap(b: &mut dyn TableScriptBackend, same_tick: bool) -> usize {
    let mut w = World::new();
    let mut done = 0;
    for (calls, g) in cheap_ticks().iter().zip(1u64..) {
        let t = if same_tick { 1 } else { g };
        done += w.sim_tick(b, t, calls).display_scenes.len();
    }
    done
}

/// D45, REQ-WEB-005: 512 cheap edges plus `on_tick` per tick are not refused
/// and not faulted, for 100 consecutive ticks (the allowance resets every
/// tick); the same load in a single tick exceeds the pool and faults with
/// `BudgetExceeded`, in the group the D45 model predicts.
#[test]
fn d45_req_web_005_lua_cheap_edges_reset_every_tick() {
    let cal = lua_cal();
    let ticks = cheap_ticks();
    let mut b = lua_backend(&ticks, 0, lua_cfg(BIG));
    assert_eq!(run_cheap(&mut b, false), 100, "every on_tick ran");
    assert!(!b.is_faulted(), "{:?}", b.last_error());

    // Groups whose cumulative units stay within the pool must complete; those
    // ending more than the S8 overshoot bound above it must not.
    let mut cum = 0;
    let (mut lower, mut upper) = (0, 0);
    for group in &ticks {
        cum += group.iter().map(|&c| cal.units(c)).sum::<u64>();
        lower += usize::from(cum <= POOL);
        upper += usize::from(cum < POOL + LUA_OVERSHOOT);
    }
    assert!(lower < 100, "the single-tick load exceeds the pool");
    let mut b = lua_backend(&ticks, 0, lua_cfg(BIG));
    let done = run_cheap(&mut b, true);
    assert!(
        (lower..=upper).contains(&done),
        "{done} on_ticks completed before the fault, want {lower}..={upper}"
    );
    assert_budget_fault(&b, "100 ticks of cheap edges in one tick");
}

/// D45, REQ-WEB-006: the Wasm twin of the cheap-edge test, under
/// `WasmConfig::engine()`.
#[test]
fn d45_req_web_006_wasm_cheap_edges_reset_every_tick() {
    let cal = wasm_cal();
    let mut b = wasm_backend(WasmConfig::engine());
    assert_eq!(run_cheap(&mut b, false), 100, "every on_tick ran");
    assert!(!b.is_faulted(), "{:?}", b.last_error());

    let flat: Vec<Call> = cheap_ticks().concat();
    let fault = model(&[flat], |c| cal.units(c), |c, l| cal.allowed(c, l));
    let (_, at) = fault.expect("the single-tick load exceeds the pool");
    let mut b = wasm_backend(WasmConfig::engine());
    assert_eq!(
        run_cheap(&mut b, true),
        at / 513,
        "on_ticks before the fault"
    );
    assert_budget_fault(&b, "100 ticks of cheap edges in one tick");
}

// ---------------------------------------------------------------------------
// 5. Reset key (D45).

/// The reset-key scenarios: `(view.tick of each call, call)` and whether the
/// sequence faults. Each call costs 150 000 units, so two can share a pool
/// only if they do not share a tick.
fn reset_cases(edge: Call, tick: Call) -> Vec<(Vec<(u64, Call)>, bool)> {
    vec![
        (vec![(5, tick), (5, tick)], true),
        (vec![(5, tick), (6, tick)], false),
        (vec![(5, tick), (3, tick)], false),
        (vec![(7, edge), (7, tick)], true),
        (vec![(7, edge), (8, tick)], false),
        (vec![(7, edge), (7, edge)], true),
        (vec![(9, tick), (10, edge), (10, tick)], true),
        (vec![(9, tick), (10, edge), (11, tick), (12, edge)], false),
    ]
}

fn run_reset(b: &mut dyn Faults, seq: &[(u64, Call)]) {
    let mut w = World::new();
    for &(t, c) in seq {
        w.view.tick = t;
        w.cmd.clear();
        w.call(b, c);
    }
}

/// D45, REQ-WEB-005: the Lua allowance is keyed on `view.tick`: callbacks
/// with the same tick share it (whatever their number or kind), a different
/// tick (later or earlier) refills it.
#[test]
fn d45_req_web_005_lua_allowance_resets_when_view_tick_changes() {
    let cal = lua_cal();
    let edge = Call::open(150_000 - cal.open);
    let tick = Call::Tick {
        work: 150_000 - cal.tick,
    };
    for (seq, faults) in reset_cases(edge, tick) {
        let calls: Vec<Call> = seq.iter().map(|&(_, c)| c).collect();
        let mut b = lua_backend(&[calls], 0, lua_cfg(BIG));
        run_reset(&mut b, &seq);
        if faults {
            assert_budget_fault(&b, &format!("{seq:?}"));
        } else {
            assert!(!b.is_faulted(), "{seq:?}: {:?}", b.last_error());
        }
    }
}

/// D45, REQ-WEB-006: the Wasm allowance is keyed on `view.tick` the same way.
#[test]
fn d45_req_web_006_wasm_allowance_resets_when_view_tick_changes() {
    let cal = wasm_cal();
    let edge = cal.costing(Call::open(0), 150_000);
    let tick = cal.costing(Call::Tick { work: 0 }, 150_000);
    for (seq, faults) in reset_cases(edge, tick) {
        let mut b = wasm_backend(wasm_cfg(BIG.into()));
        run_reset(&mut b, &seq);
        if faults {
            assert_budget_fault(&b, &format!("{seq:?}"));
        } else {
            assert!(!b.is_faulted(), "{seq:?}: {:?}", b.last_error());
        }
    }
}

// ---------------------------------------------------------------------------
// 6. on_init is uncounted (D45).

/// D45, REQ-WEB-005: a Lua `on_init` of 300 000 iterations runs without a
/// fault (it is not bounded by the pool), and the first tick, with the same
/// `view.tick`, still has the full allowance: the single-`on_tick` boundary
/// passes and one more iteration faults.
#[test]
fn d45_req_web_005_lua_on_init_is_uncounted() {
    let n1 = lua_tick_max(POOL);
    for (n, faults) in [(n1, false), (n1 + 1, true)] {
        let ticks = vec![vec![Call::Tick { work: n }]];
        let mut b = lua_backend(&ticks, 300_000, lua_cfg(BIG));
        let mut w = World::new();
        w.view.tick = 1;
        b.on_init(&mut w.ctx());
        assert!(!b.is_faulted(), "on_init: {:?}", b.last_error());
        w.sim_tick(&mut b, 1, &ticks[0]);
        assert_eq!(b.is_faulted(), faults, "first tick with {n} iterations");
    }
    // The on_init really is above the pool: under a 200 000 per-callback
    // budget it faults.
    let mut b = lua_backend(&[], 300_000, lua_cfg(budget_u32(POOL)));
    b.on_init(&mut World::new().ctx());
    assert_budget_fault(&b, "on_init of 300 000 under a 200 000 budget");
}

/// D45, REQ-WEB-006: a Wasm start function and an `on_init` of more than
/// 200 000 fuel each run without a fault, and the first tick (same
/// `view.tick`) still has exactly 200 000 fuel: an `on_tick` of 200 000 passes,
/// of 200 001 faults.
#[test]
fn d45_req_web_006_wasm_start_and_on_init_are_uncounted() {
    let cal = wasm_cal();
    for (units, faults) in [(POOL, false), (POOL + 1, true)] {
        let mut b = WasmScriptBackend::new(
            wasm_src(Some(60_000)).as_bytes(),
            &NameTables::default(),
            wasm_cfg(BIG.into()),
        )
        .expect("a start function of about 300 000 fuel fits 1 000 000");
        let mut w = World::new();
        w.view.tick = 1;
        w.view.persist[1] = 250_000;
        b.on_init(&mut w.ctx());
        assert!(!b.is_faulted(), "on_init: {:?}", b.last_error());
        let tick = cal.needing(Call::Tick { work: 0 }, units);
        w.sim_tick(&mut b, 1, &[tick]);
        assert_eq!(b.is_faulted(), faults, "first tick with {units} fuel");
    }
    // The start function really is above the pool: it fails at 200 000.
    assert!(matches!(
        WasmScriptBackend::new(
            wasm_src(Some(60_000)).as_bytes(),
            &NameTables::default(),
            wasm_cfg(POOL),
        ),
        Err(ScriptError::BudgetExceeded)
    ));
    // And so is on_init: under a per-callback budget of 200 000 it faults.
    let mut b = wasm_backend(wasm_cfg(POOL));
    let mut w = World::new();
    w.view.persist[1] = 250_000;
    b.on_init(&mut w.ctx());
    assert_budget_fault(&b, "on_init of 250 000 under a 200 000 budget");
}

// ---------------------------------------------------------------------------
// 7. Fault semantics (D45, SPEC §3.4).

/// Tick 1 holds coil 1, tick 2 runs a 250 000-iteration `on_tick`, tick 3
/// would hold coil 2 and show a scene.
fn fault_ticks() -> Vec<Vec<Call>> {
    vec![
        vec![Call::closed(0)],
        vec![Call::Tick { work: 250_000 }],
        vec![Call::closed(0), Call::Tick { work: 0 }],
    ]
}

/// D45, SPEC §3.4, REQ-WEB-005: a pool fault is indistinguishable from a
/// per-callback kill. The same Lua guest runs `fault_ticks` under a 1 000 000
/// budget (the pool kills tick 2's `on_tick`) and under a 100 000 budget (the
/// per-callback budget kills it): same queues (scene rolled back, coil 1
/// released, tick 3 ignored), same error and count. After `apply_reload` with
/// a valid source a new tick has the full allowance again.
#[test]
fn d45_req_web_005_lua_pool_fault_is_a_budget_kill_and_reload_restores_service() {
    let ticks = fault_ticks();
    let mut seen = Vec::new();
    for budget in [BIG, 100_000] {
        let (b, q) = lua_run(&ticks, lua_cfg(budget));
        assert_budget_fault(&b, &format!("budget {budget}"));
        check_queues(&ticks, Some((1, 0)), &q).unwrap_or_else(|e| panic!("budget {budget}: {e}"));
        assert_eq!(q[1].coil_holds.as_slice(), &[(CoilId(1), false)]);
        seen.push((q, b.fault_count(), b.last_error().cloned()));
    }
    assert_eq!(seen[0], seen[1], "pool fault == per-callback kill");

    let n1 = lua_tick_max(POOL);
    let mut b = lua_backend(&ticks, 0, lua_cfg(BIG));
    let mut w = World::new();
    for (calls, t) in ticks.iter().zip(1u64..) {
        w.sim_tick(&mut b, t, calls);
    }
    assert_budget_fault(&b, "before the reload");
    let fresh = vec![vec![Call::Tick { work: n1 }]];
    b.apply_reload(lua_src(&fresh, 0).as_bytes())
        .expect("a valid source reloads");
    assert!(!b.is_faulted(), "service resumes after apply_reload");
    let q = w.sim_tick(&mut b, 4, &fresh[0]);
    assert!(
        !b.is_faulted(),
        "a full allowance after the reload: {:?}",
        b.last_error()
    );
    assert_eq!(q.display_scenes.len(), 1);
}

/// D45, SPEC §3.4, REQ-WEB-006: the Wasm twin: a pool fault (`on_tick` above
/// 200 000 fuel with 1 000 000 per callback) and a per-callback kill (100 000
/// per callback) give the same queues, error and count; after `apply_reload`
/// an `on_tick` of exactly 200 000 fuel passes.
#[test]
fn d45_req_web_006_wasm_pool_fault_is_a_budget_kill_and_reload_restores_service() {
    let cal = wasm_cal();
    let ticks = fault_ticks();
    let mut seen = Vec::new();
    for fuel in [1_000_000u64, 100_000] {
        let (b, q) = wasm_run(&ticks, wasm_cfg(fuel));
        assert_budget_fault(&b, &format!("fuel {fuel}"));
        check_queues(&ticks, Some((1, 0)), &q).unwrap_or_else(|e| panic!("fuel {fuel}: {e}"));
        assert_eq!(q[1].coil_holds.as_slice(), &[(CoilId(1), false)]);
        seen.push((q, b.fault_count(), b.last_error().cloned()));
    }
    assert_eq!(seen[0], seen[1], "pool fault == per-callback kill");

    let mut b = wasm_backend(wasm_cfg(1_000_000));
    let mut w = World::new();
    for (calls, t) in ticks.iter().zip(1u64..) {
        w.sim_tick(&mut b, t, calls);
    }
    assert_budget_fault(&b, "before the reload");
    b.apply_reload(wasm_src(None).as_bytes())
        .expect("a valid module reloads");
    assert!(!b.is_faulted(), "service resumes after apply_reload");
    let full = cal.needing(Call::Tick { work: 0 }, POOL);
    let q = w.sim_tick(&mut b, 4, &[full]);
    assert!(
        !b.is_faulted(),
        "a full allowance after the reload: {:?}",
        b.last_error()
    );
    assert_eq!(q.display_scenes.len(), 1);
}

// ---------------------------------------------------------------------------
// 8. Production-shaped no-op (D45).

const SPEC_RULES_LUA: &[u8] = include_bytes!("fixtures/spec_rules.lua");
const PARITY_RULES_LUA: &[u8] = include_bytes!("fixtures/wasm/rules.lua");
const PARITY_RULES_WASM: &[u8] = include_bytes!("fixtures/wasm/rules.wasm");
const PARITY_SWITCHES: &[u16] = &[0, 1, 3, 4, 5, 7, 9, 11];

fn parity_names() -> NameTables {
    NameTables {
        sounds: vec![("jackpot".into(), SoundId(9))],
        ..NameTables::default()
    }
}

/// Drives a rules backend for 1 000 ticks: one edge every 7 ticks and a burst
/// of 512 edges every 100 ticks over `switches`, then `on_tick`, with the
/// sim's ordering (edges and `on_tick` share `view.tick`). Asserts no fault
/// and returns the FNV-1a digest of every tick's queue.
fn production_digest(b: &mut dyn Faults, switches: &[u16]) -> u64 {
    let mut w = World::new();
    b.on_init(&mut w.ctx());
    let mut h = spec_support::fnv1a64(b"kp075");
    let mut bytes = Vec::new();
    let mut next = 0usize;
    for t in 1..=1_000u64 {
        w.cmd.clear();
        w.view.tick = t;
        let edges = if t % 100 == 0 {
            512
        } else {
            usize::from(t % 7 == 0)
        };
        for _ in 0..edges {
            let sw = SwitchId(switches[next % switches.len()]);
            next += 1;
            let closed = !w.view.switch_closed(sw);
            w.view.set_switch(sw, closed);
            let e = if closed {
                SwitchEdge::Closed
            } else {
                SwitchEdge::Opened
            };
            b.on_switch_edge(sw, e, &mut w.ctx());
        }
        b.on_tick(&mut w.ctx());
        for &(k, v) in &w.cmd.persist_writes {
            w.view.persist[k.index()] = v;
        }
        bytes.clear();
        spec_support::encode_queue(&w.cmd, &mut bytes);
        h = spec_support::fnv1a64_extend(h, &bytes);
        assert!(!b.faulted(), "tick {t}: {:?}", b.error());
    }
    h
}

/// D45, REQ-WEB-005: realistic Lua rules (both Lua rules fixtures) run 1 000
/// ticks, with 512-edge bursts, under `LuaConfig::engine()` without a fault,
/// and the command stream equals the run with a per-callback budget of
/// 1 000 000.
#[test]
fn d45_req_web_005_lua_production_rules_never_fault_and_are_unchanged() {
    let fixtures: [(&[u8], NameTables, &[u16]); 2] = [
        (
            SPEC_RULES_LUA,
            spec_support::names(),
            &[0, 7, 8, 20, 63, 7, 63],
        ),
        (PARITY_RULES_LUA, parity_names(), PARITY_SWITCHES),
    ];
    for (src, names, switches) in fixtures {
        let engine = LuaConfig::engine();
        let off = LuaConfig {
            instruction_budget: BIG,
            ..engine
        };
        let digest = |cfg| {
            let mut b = LuaScriptBackend::new(src, &names, cfg).expect("fixture loads");
            production_digest(&mut b, switches)
        };
        assert_eq!(digest(engine), digest(off), "budget on == budget off");
    }
}

/// D45, REQ-WEB-006: the Wasm rules fixture runs 1 000 ticks with 512-edge
/// bursts under `WasmConfig::engine()` without a fault, and its command stream
/// equals the run with `fuel_per_callback` 1 000 000.
#[test]
fn d45_req_web_006_wasm_production_rules_never_fault_and_are_unchanged() {
    let engine = WasmConfig::engine();
    let off = WasmConfig {
        fuel_per_callback: 1_000_000,
        ..engine
    };
    let digest = |cfg| {
        let mut b =
            WasmScriptBackend::new(PARITY_RULES_WASM, &parity_names(), cfg).expect("fixture loads");
        production_digest(&mut b, PARITY_SWITCHES)
    };
    assert_eq!(digest(engine), digest(off), "budget on == budget off");
}

// ---------------------------------------------------------------------------
// 9. Property tests (D45, R10, R11).

/// Random sim ticks: up to 600 edges (at most four closed per tick) and an
/// `on_tick`, with per-callback work drawn so tick totals straddle the pool.
fn ticks_strategy(max_work: u64) -> impl Strategy<Value = Vec<Vec<Call>>> {
    let tick = (0usize..=600, 0..=max_work, any::<u64>()).prop_map(|(n, top, seed)| {
        let mut x = seed | 1;
        let mut rnd = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        let mut calls: Vec<Call> = Vec::with_capacity(n + 1);
        let mut closed = 0;
        for _ in 0..n {
            let work = rnd() % (top + 1);
            if closed < 4 && rnd() % 64 == 0 {
                closed += 1;
                calls.push(Call::closed(work));
            } else {
                calls.push(Call::open(work));
            }
        }
        calls.push(Call::Tick {
            work: rnd() % (top * 4 + 1),
        });
        calls
    });
    proptest::collection::vec(tick, 1..=3)
}

/// D45, REQ-WEB-005, R10: a pooled callback granted fewer units than one hook
/// interval keeps the backend's interval, so its pass boundary is the same for
/// every grant from `LUA_MIN_GRANT` to one interval below `HOOK_INTERVAL`, never
/// more than one interval above the lone `K(1 000)` and never below it by more
/// than one interval, and the first callback over it faults exactly where the
/// model says (the shape of the pinned seed: edges, then a last `on_tick`
/// crossing a grant of 64..1 000 units).
#[test]
fn d45_req_web_005_lua_grant_below_one_hook_interval_has_one_boundary() {
    let cal = lua_cal();
    let hook = u64::from(HOOK_INTERVAL);
    for c in [Call::open(0), Call::closed(0), Call::Tick { work: 0 }] {
        let k_lone = lua_allowed(&cal, c, hook);
        let bound = lua_pool_allowed(&cal, c, hook - 1);
        assert!(
            (k_lone.saturating_sub(hook)..=k_lone).contains(&bound),
            "{c:?}: pooled boundary {bound} vs lone K({hook}) = {k_lone}"
        );
        for l in [LUA_MIN_GRANT, 163, 500, hook - 1] {
            assert_eq!(
                lua_pool_bound(&cal, c, l),
                bound,
                "{c:?} with {l} units left"
            );
            // Fault position of the seed's shape: edges leave `l`, a last
            // call of exactly the boundary passes, one unit more faults.
            let open = Call::open(0);
            let prefix = open.with(POOL - l - cal.base(open));
            for (work, faults) in [
                (bound - cal.base(c), false),
                (bound - cal.base(c) + 1, true),
            ] {
                let ticks = vec![vec![prefix, c.with(work)]];
                let fault = model(
                    &ticks,
                    |x| cal.units(x),
                    |x, g| lua_pool_allowed(&cal, x, g),
                );
                assert_eq!(fault.is_some(), faults, "{c:?} l={l} work={work}");
                let (b, q) = lua_run(&ticks, lua_cfg(BIG));
                assert_eq!(
                    b.fault_count(),
                    u32::from(faults),
                    "{c:?} l={l} work={work}"
                );
                if let Err(e) = check_queues(&ticks, fault, &q) {
                    panic!("{c:?} l={l} work={work}: {e}");
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(24))]

    /// D45, REQ-WEB-005, R10: for random ticks, the Lua guest faults exactly
    /// where the D45 model says: a tick whose callbacks total at most 200 000
    /// units never faults; otherwise the first callback that overruns its
    /// grant (the units left, judged by the lone-callback rule `K(left)`, or
    /// for a grant below one hook interval by the first-hook rule, see
    /// `lua_pool_allowed`) or
    /// finds nothing left faults with `BudgetExceeded`, its commands are
    /// rolled back, held coils are released, and no later callback (in that
    /// tick or later ones) changes the queue.
    #[test]
    fn d45_req_web_005_lua_random_ticks_follow_the_pool_model(
        ticks in ticks_strategy(800),
    ) {
        let cal = lua_cal();
        let mut tiny = false;
        let fault = model(&ticks, |c| cal.units(c), |c, l| {
            if l < LUA_MIN_GRANT {
                tiny = true;
                return l;
            }
            lua_pool_allowed(&cal, c, l)
        });
        // A crossing with fewer than LUA_MIN_GRANT units left cannot be
        // judged by a lone callback (the guest does not load under it).
        prop_assume!(!tiny);
        for (t, calls) in ticks.iter().enumerate() {
            let sum: u64 = calls.iter().map(|&c| cal.units(c)).sum();
            let here = matches!(fault, Some((ft, _)) if ft == t);
            if sum <= POOL {
                prop_assert!(!here, "tick {} of {} units must not fault", t, sum);
            }
            if sum >= POOL + LUA_OVERSHOOT {
                prop_assert!(here, "tick {} of {} units must fault", t, sum);
            }
            if fault.is_some_and(|(ft, _)| ft <= t) {
                break;
            }
        }
        let (b, q) = lua_run(&ticks, lua_cfg(BIG));
        if fault.is_some() {
            prop_assert_eq!(b.fault_count(), 1);
            prop_assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
        } else {
            prop_assert!(!b.is_faulted(), "{:?}", b.last_error());
        }
        if let Err(e) = check_queues(&ticks, fault, &q) {
            prop_assert!(false, "{}", e);
        }
    }

    /// D45, REQ-WEB-006, R10: for random ticks, the Wasm guest faults exactly
    /// where the exact-fuel D45 model says: no fault while a tick uses at most
    /// 200 000 fuel; the first callback that needs more than is left (or finds
    /// nothing left) faults with `BudgetExceeded`, its commands are rolled
    /// back, held coils are released, and nothing after it changes the queue.
    #[test]
    fn d45_req_web_006_wasm_random_ticks_follow_the_pool_model(
        ticks in ticks_strategy(800),
    ) {
        let cal = wasm_cal();
        let fault = model(&ticks, |c| cal.units(c), |c, l| cal.allowed(c, l));
        let tail = cal.tail.iter().copied().max().unwrap_or(0);
        for (t, calls) in ticks.iter().enumerate() {
            let sum: u64 = calls.iter().map(|&c| cal.units(c)).sum();
            let here = matches!(fault, Some((ft, _)) if ft == t);
            if sum <= POOL {
                prop_assert!(!here, "tick {} using {} fuel must not fault", t, sum);
            }
            if sum > POOL + tail {
                prop_assert!(here, "tick {} using {} fuel must fault", t, sum);
            }
            if fault.is_some_and(|(ft, _)| ft <= t) {
                break;
            }
        }
        let (b, q) = wasm_run(&ticks, wasm_cfg(1_000_000));
        if fault.is_some() {
            prop_assert_eq!(b.fault_count(), 1);
            prop_assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
        } else {
            prop_assert!(!b.is_faulted(), "{:?}", b.last_error());
        }
        if let Err(e) = check_queues(&ticks, fault, &q) {
            prop_assert!(false, "{}", e);
        }
    }
}
