//! Lua 5.4 backend, sandbox and hot reload (§4 Subphase 4.2). Also owns [`crate::load_backend`].
//!
//! # Script interface
//!
//! The table script (`rules.lua`) defines any of these global functions:
//! `on_init()`, `on_tick()`, `on_switch(id, closed)`, `on_save_state() -> value`
//! and `on_restore_state(value)`. It acts through the read-only `pinball`
//! module (see [`api`](self) docs on `LuaScriptBackend`), which is only usable
//! inside `on_init`, `on_tick` and `on_switch` (the host context exists only
//! there); calling it at top level or from the reload hooks raises an error.
//!
//! # Budgets
//!
//! Every call into the script runs under an instruction budget counted by the
//! patched Lua (VM instructions plus KHZ charges, see
//! `third_party/lua-src/KHZ_PATCHES.md`). `on_init`, the reload hooks and the
//! host's fixed GC step after `on_tick` each get a fresh
//! [`LuaConfig::instruction_budget`]. The `on_switch` calls and the `on_tick`
//! of one sim tick (the same [`pin_core::HostView::tick`]) also share the
//! per-tick allowance of [`crate::budget::TICK_BUDGET_UNITS`] units: each runs with the smaller of
//! its own budget and what is left
//! this tick, and what it used, exactly (the instructions the count hook
//! charged, the KHZ charges and the instructions since the last hook call),
//! is subtracted. A callback that runs out, or that finds nothing left (it is
//! then not called), is a [`ScriptError::BudgetExceeded`] fault. The
//! allowance refills when `HostView::tick` changes and after a successful
//! reload.
//!
//! # Faults ("tilt")
//!
//! A runtime error, an exhausted instruction budget or per-tick allowance, or
//! the memory cap aborts the callback, and the commands it had queued are dropped (all-or-nothing).
//! A fault in the GC step drops the commands of the `on_tick` before it.
//! The backend then queues `(coil, false)` for every coil the
//! script holds (continuing on later callbacks if the queue is full, also
//! after a successful reload clears the fault), stops
//! calling the script and stays faulted until a successful
//! [`TableScriptBackend::apply_reload`].
//!
//! # Hot reload
//!
//! Built with the `wasmtime` feature as well as `lua` (the file watcher).
//! [`reload::ReloadWatcher`] (I/O worker) watches `rules.lua` and hands
//! syntax-checked source to the sim thread, which calls `apply_reload` at a
//! tick boundary. A reload builds a fresh sandboxed state; the old
//! `on_save_state` result is copied over as plain data and passed to the new
//! `on_restore_state`. `on_init` is not called again.
//!
//! `on_save_state` must only read the script's state, never change it: it runs
//! in the old script, and when the reload is then rejected (the new
//! `on_restore_state` fails) that script keeps running with whatever the hook
//! changed. Nothing is rolled back.
//!
//! # Allocation
//!
//! In steady state `on_tick`/`on_switch_edge` perform no heap allocation for a
//! script that does not itself allocate (verified by
//! `tests/lua_alloc.rs`): the host side uses only fixed-size cells, and the
//! Lua VM's own allocations (its capped arena) only happen when the script
//! creates objects. Faults, reloads and error messages may allocate.
//!
//! # Determinism
//!
//! Randomness comes only from the host `Pcg32` (`pinball.random`,
//! `math.random`), so identical seeds and inputs give identical command
//! queues, as long as rules do not depend on `pairs` order, for string
//! or integer keys (a hot reload may change it), or on `tostring` of tables
//! (Lua seeds its string hash per state).

// #168 KP-074: no `unwrap`, `expect` or `panic!` in the Lua backend (it runs
// untrusted tables on the sim thread; every failure is a `ScriptError`). The
// unit-test modules opt out below, only when built for tests.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

#[cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
pub(crate) mod api;
#[cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
mod bridge;
pub mod libm_abi;
// #164 KP-070: hot reload watches files with notify, which the `wasmtime`
// feature brings in; the web build has no file system to watch.
#[cfg(feature = "wasmtime")]
pub mod reload;
mod sandbox;
#[cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]
mod saved;

use crate::budget::TickBudget;
use bridge::Bridge;
use mlua::{Function, IntoLuaMulti, Value};
use pin_core::ids::SwitchId;
use pin_core::{HostCommandQueue, HostCtx, ScriptError, SwitchEdge, TableScriptBackend};
use sandbox::Vm;
use std::fmt;
use std::rc::Rc;

use crate::NameTables;

/// True when the calling thread holds no Lua state's budget ownership (KHZ
/// patches 28 and 40): the patched Lua's thread-local `luaS_khzowner` is
/// null. A pure read, for tests.
///
/// Every [`LuaScriptBackend`] method releases the ownership it claimed before
/// it returns, so after any call on a thread this is true on that thread;
/// that is what lets the backend be dropped on another thread without leaving
/// a dangling owner behind (#437 KP-186).
#[doc(hidden)]
pub fn budget_owner_is_released() -> bool {
    sandbox::owner_is_released()
}

/// The Lua backend's limits, defined in [`crate::config`] (built with every
/// feature set).
pub use crate::config::LuaConfig;

/// Instructions between two budget-hook calls; the budget's granularity.
pub const HOOK_INTERVAL: u32 = 1000;

/// Kilobytes of allocation-equivalent work in the fixed GC step run after
/// every `on_tick` (`LUA_GCSTEP`). The automatic incremental collector stays
/// on as well, so allocation-heavy scripts are still paced by allocation.
pub const GC_STEP_KBYTES: i32 = 16;

/// The Lua 5.4 [`TableScriptBackend`]. See the module docs.
///
/// The `pinball` module (all ids are integers):
/// `pulse_coil(coil, ms)`, `hold_coil(coil, on)`, `set_magnet(magnet, power)`,
/// `set_zipper(flipper, closed)`, `set_diverter(diverter, on)`,
/// `spawn_ball(dispenser, profile)`, `set_lamp(lamp, intensity)`,
/// `set_gi_tint(r, g, b, a)`, `set_score(player 1..4, score)`,
/// `show_scene(scene)`, `play_sound(sound, gain)`, `persist_set(key, value)`,
/// `persist_get(key)`, `switch(id)`, `tick()`, `balls_in_play()`,
/// `random(n)` / `random(m, n)`, plus the name tables `pinball.sw`,
/// `pinball.coil`, … (see [`NameTables`]).
///
/// `hold_coil(coil, false)` also ends a pulse of the coil. A tick's pulses
/// are applied before its holds and releases, so a release cancels a pulse of
/// the same coil queued in the same tick, whatever the order of the calls: to
/// pulse a coil just released, do so on the next tick.
pub struct LuaScriptBackend {
    // Field order: the state drops before the bridge it references.
    vm: Vm,
    bridge: Rc<Bridge>,
    names: NameTables,
    cfg: LuaConfig,
    /// The per-tick allowance shared by a tick's callbacks.
    tick_budget: TickBudget,
    faulted: bool,
    fault_count: u32,
    last_error: Option<ScriptError>,
}

// SAFETY: `LuaScriptBackend` is `!Send` only because of the `Rc`s inside it
// (the `Rc<Bridge>` and mlua's non-`send` handles, whose refcounts are plain
// cells). Every clone of those `Rc`s lives inside this struct or inside the Lua
// state it owns: no method returns or accepts an mlua handle or the bridge, and
// the raw `HostCtx` pointers are cleared before each callback returns. Moving
// the backend therefore moves the whole reference graph at once, and it is only
// ever used through `&mut self` from one thread at a time. mlua (lua54, not
// luau) keeps no thread-local state, but the patched Lua does: KHZ patch 28
// keeps a thread-local budget owner (`luaS_khzowner`, a pointer to the state
// that last entered the core on that thread). Every VM entry here holds a
// `sandbox::ReleaseOnExit` guard (KHZ patch 40, `lua_khzrelease`), so when any
// method (and `new`) returns, on any exit path, the calling thread owns no
// state; dropping the `Vm` releases and `lua_close` clears the dropping
// thread's owner. No thread therefore keeps a pointer to this state between
// calls, and the backend may be moved to and dropped on another thread
// (#437 KP-186).
unsafe impl Send for LuaScriptBackend {}

impl fmt::Debug for LuaScriptBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("LuaScriptBackend")
            .field("cfg", &self.cfg)
            .field("faulted", &self.faulted)
            .field("fault_count", &self.fault_count)
            .field("overflow_count", &self.overflow_count())
            .field("tick_budget_left", &self.tick_budget.left())
            .field("last_error", &self.last_error)
            .finish_non_exhaustive()
    }
}

/// Lengths of every command list at the start of a callback, so a faulting
/// callback's commands can be dropped (allocation-free).
struct QueueMark {
    lens: [usize; 11],
    gi_tint: Option<[f32; 4]>,
    overflow: u32,
}

impl QueueMark {
    fn new(q: &HostCommandQueue, bridge: &Bridge) -> Self {
        Self {
            lens: [
                q.coil_pulses.len(),
                q.coil_holds.len(),
                q.magnets.len(),
                q.zippers.len(),
                q.diverters.len(),
                q.ball_spawns.len(),
                q.lamps.len(),
                q.scores.len(),
                q.display_scenes.len(),
                q.sounds.len(),
                q.persist_writes.len(),
            ],
            gi_tint: q.gi_tint,
            overflow: bridge.overflow_count(),
        }
    }

    /// Drops what the callback queued. Every coil named by a dropped hold
    /// command is marked held, so the tilt release that follows emits
    /// `(coil, false)` for it: a dropped release must never strand a coil
    /// (an extra release of a coil that was off is harmless).
    fn rollback(&self, q: &mut HostCommandQueue, bridge: &Bridge) {
        let l = &self.lens;
        for &(coil, _) in &q.coil_holds[l[1].min(q.coil_holds.len())..] {
            bridge.set_held(coil, true);
        }
        bridge.set_overflow_count(self.overflow);
        q.coil_pulses.truncate(l[0]);
        q.coil_holds.truncate(l[1]);
        q.magnets.truncate(l[2]);
        q.zippers.truncate(l[3]);
        q.diverters.truncate(l[4]);
        q.ball_spawns.truncate(l[5]);
        q.lamps.truncate(l[6]);
        q.scores.truncate(l[7]);
        q.display_scenes.truncate(l[8]);
        q.sounds.truncate(l[9]);
        q.persist_writes.truncate(l[10]);
        q.gi_tint = self.gi_tint;
    }
}

/// Exact units one callback used: the budget the count hook and the
/// KHZ charges took (`budget - left`, at least 0) plus the instructions run
/// since the last hook call (`base - hook_left`, clamped to `0..=base`).
///
/// `budget` is what [`Vm::reset_budget`] set, `left` what is left of it
/// afterwards (negative once it ran out), `base` the hook interval the call
/// was armed with and `hook_left` the count hook's remaining countdown. When
/// the budget ran out (`left < 0`) or the hook raised the abort (`hit`), the
/// hook interval was lowered to every instruction and the charge already
/// covers what ran, so the partial interval is 0. Pure integer arithmetic,
/// the same on every target (R3).
fn exact_units(budget: u32, left: i64, base: u32, hook_left: i32, hit: bool) -> u64 {
    let charged = i64::from(budget).saturating_sub(left).max(0).unsigned_abs();
    let partial = if left < 0 || hit {
        0
    } else {
        let base = i64::from(base);
        (base - i64::from(hook_left)).clamp(0, base).unsigned_abs()
    };
    charged.saturating_add(partial)
}

/// Which script entry point to call.
#[derive(Copy, Clone)]
enum Entry {
    Init,
    Tick,
    Switch,
}

impl LuaScriptBackend {
    /// Compiles and runs the top level of `source` in a fresh sandbox.
    ///
    /// Errors: `Load` for syntax errors, binary chunks and top-level runtime
    /// errors; `BudgetExceeded` / `MemoryLimit` when the top level exceeds a
    /// limit.
    pub fn new(source: &[u8], names: &NameTables, cfg: LuaConfig) -> Result<Self, ScriptError> {
        let interval = cfg.instruction_budget.clamp(1, HOOK_INTERVAL);
        let bridge = Rc::new(Bridge::new(interval));
        let vm = Vm::build(source, names, &cfg, &bridge)?;
        Ok(Self {
            vm,
            bridge,
            names: names.clone(),
            cfg,
            tick_budget: TickBudget::new(),
            faulted: false,
            fault_count: 0,
            last_error: None,
        })
    }

    /// True while the script is in the tilt state (after a fault, until a
    /// successful reload).
    pub fn is_faulted(&self) -> bool {
        self.faulted
    }

    /// Number of faults since construction.
    pub fn fault_count(&self) -> u32 {
        self.fault_count
    }

    /// Commands dropped because their queue was full, since construction.
    pub fn overflow_count(&self) -> u32 {
        self.bridge.overflow_count()
    }

    /// The error behind the most recent fault, if any.
    pub fn last_error(&self) -> Option<&ScriptError> {
        self.last_error.as_ref()
    }

    /// The configuration this backend runs with.
    pub fn config(&self) -> LuaConfig {
        self.cfg
    }

    /// Bytes currently used by the Lua heap, in logical (LP64) sizes.
    ///
    /// This is the heap the memory cap ([`LuaConfig::memory_limit_bytes`])
    /// and the garbage collector's pacing count (KHZ 33): every Lua
    /// object is accounted at the size it has in an x86_64 build of Lua
    /// 5.4.9, so the number is identical on every target (x86_64, aarch64,
    /// wasm32) for the same script and inputs. On 64-bit targets it equals
    /// the real bytes Lua allocated, except that each full userdata's payload
    /// counts a constant 64 bytes and the engine's bookkeeping words are not
    /// counted (the 8-byte creation id of each table and thread, 24 bytes of
    /// the main state). It is not the real byte count of mlua's allocator
    /// (whose limit is a backstop at twice the cap). Always > 0 for a live
    /// state. Allocation-free.
    pub fn used_memory(&self) -> usize {
        // SAFETY: the guard is a local and drops before `self.vm` can.
        let _release = unsafe { self.vm.release_on_exit() };
        self.vm.used_memory()
    }

    fn fault(&mut self, err: ScriptError, ctx: &mut HostCtx) {
        self.faulted = true;
        self.fault_count = self.fault_count.saturating_add(1);
        self.last_error = Some(err);
        self.bridge.release_holds(ctx.cmd);
    }

    /// Calls `f(args)` with `ctx` visible to the API, under a fresh budget
    /// of `budget`. Returns the outcome and the exact units the call used
    /// (see [`exact_units`]).
    fn call_with_ctx(
        vm: &Vm,
        bridge: &Bridge,
        budget: u32,
        f: &Function,
        args: impl IntoLuaMulti,
        ctx: &mut HostCtx,
    ) -> (Result<(), ScriptError>, u64) {
        vm.reset_budget(bridge, budget);
        let r = {
            let _guard = bridge.enter(ctx);
            f.call::<()>(args)
        };
        let units = exact_units(
            budget,
            vm.budget_left(),
            bridge.hook_interval,
            vm.hook_left(),
            bridge.budget_hit(),
        );
        (vm.check(bridge, r).map_or(Ok(()), Err), units)
    }

    fn run(&mut self, entry: Entry, switch: SwitchId, closed: bool, ctx: &mut HostCtx) {
        // KHZ 40: release this thread's budget ownership on every exit path.
        // Declared first so it drops after every mlua handle made below.
        // SAFETY: a local; `self.vm` is not replaced or dropped in `run`.
        let _release = unsafe { self.vm.release_on_exit() };
        // Tilt releases still owed from a fault keep draining even after a
        // reload has cleared `faulted`; they go ahead of the callback's own
        // commands and outside its rollback mark.
        if self.bridge.releases_pending() {
            self.bridge.drain_releases(ctx.cmd);
        }
        if self.faulted {
            return;
        }
        let keys = &self.vm.keys;
        let key = match entry {
            Entry::Init => &keys.on_init,
            Entry::Tick => &keys.on_tick,
            Entry::Switch => &keys.on_switch,
        };
        let per_callback = self.cfg.instruction_budget;
        // `on_switch` and `on_tick` share the tick's allowance;
        // `on_init` is not counted.
        let counted = !matches!(entry, Entry::Init);
        let mut budget = per_callback;
        if counted {
            self.tick_budget.begin_tick(ctx.view.tick);
            if self.tick_budget.is_exhausted() {
                // Nothing left this tick: a budget fault without running the
                // callback (it queued nothing, so there is nothing to drop).
                self.fault(ScriptError::BudgetExceeded, ctx);
                return;
            }
            // `grant` is at most `per_callback`, so it fits a `u32`.
            let granted = self.tick_budget.grant(u64::from(per_callback));
            budget = u32::try_from(granted).unwrap_or(per_callback);
        }
        let mark = QueueMark::new(ctx.cmd, &self.bridge);
        let (vm, bridge) = (&self.vm, &*self.bridge);
        let (result, units) = match vm.entry(key) {
            Err(e) => (Err(ScriptError::Runtime(e.to_string())), 0),
            Ok(None) => (Ok(()), 0),
            Ok(Some(f)) => match entry {
                Entry::Switch => {
                    Self::call_with_ctx(vm, bridge, budget, &f, (i64::from(switch.0), closed), ctx)
                }
                Entry::Init | Entry::Tick => Self::call_with_ctx(vm, bridge, budget, &f, (), ctx),
            },
        };
        if counted {
            self.tick_budget.consume(units);
        }
        if let Err(e) = result {
            // An aborted callback is all-or-nothing: drop what it queued.
            mark.rollback(ctx.cmd, &self.bridge);
            self.fault(e, ctx);
            return;
        }
        if let Entry::Tick = entry {
            // Fixed GC step under a fresh per-callback budget, outside the
            // tick's allowance (scripts cannot register finalizers, so no
            // script code runs here).
            self.vm.reset_budget(&self.bridge, per_callback);
            let r = sandbox::gc_step(&self.vm.lua, GC_STEP_KBYTES);
            if let Some(err) = self.vm.check(&self.bridge, r) {
                // The faulting tick is all-or-nothing here too.
                mark.rollback(ctx.cmd, &self.bridge);
                self.fault(err, ctx);
            }
        }
    }

    /// Calls the old `on_save_state`, if present and not faulted. Any failure
    /// means "no state to carry" (a broken save hook must not block the fix).
    fn save_state(&self) -> Option<saved::Saved> {
        if self.faulted {
            return None;
        }
        // SAFETY: a local; `self.vm` outlives it (`&self`).
        let _release = unsafe { self.vm.release_on_exit() };
        let f = self.vm.entry(&self.vm.keys.on_save_state).ok()??;
        self.vm
            .reset_budget(&self.bridge, self.cfg.instruction_budget);
        let r = f.call::<Value>(());
        let aborted = self.vm.exhausted(&self.bridge) || self.bridge.memory_hit();
        let v = r.ok().filter(|_| !aborted)?;
        saved::save(&v, self.cfg.memory_limit_bytes).ok().flatten()
    }
}

impl LuaScriptBackend {
    /// Reload step: passes the old script's `on_save_state` result to the
    /// new script's `on_restore_state` (when both exist). The error of the
    /// restore call, if any, rejects the reload.
    fn carry_state(&self, new_vm: &Vm) -> Result<(), ScriptError> {
        // KHZ 40: both states are released on every exit path; declared
        // before every handle made below so they drop last.
        // SAFETY: locals; `self.vm` and `new_vm` outlive this call.
        let _release_old = unsafe { self.vm.release_on_exit() };
        // SAFETY: as above.
        let _release_new = unsafe { new_vm.release_on_exit() };
        let state = self.save_state();
        let restore = new_vm
            .entry(&new_vm.keys.on_restore_state)
            .map_err(|e| ScriptError::Runtime(e.to_string()))?;
        if let (Some(state), Some(restore)) = (state, restore) {
            new_vm.reset_budget(&self.bridge, self.cfg.instruction_budget);
            let r = saved::restore(&new_vm.lua, &state).and_then(|arg| restore.call::<()>(arg));
            if let Some(e) = new_vm.check(&self.bridge, r) {
                return Err(e);
            }
        }
        Ok(())
    }
}

impl TableScriptBackend for LuaScriptBackend {
    fn on_init(&mut self, ctx: &mut HostCtx) {
        self.run(Entry::Init, SwitchId(0), false, ctx);
    }

    fn on_tick(&mut self, ctx: &mut HostCtx) {
        self.run(Entry::Tick, SwitchId(0), false, ctx);
    }

    fn on_switch_edge(&mut self, switch: SwitchId, edge: SwitchEdge, ctx: &mut HostCtx) {
        self.run(Entry::Switch, switch, edge == SwitchEdge::Closed, ctx);
    }

    /// Builds the new script in a fresh sandbox; on any error (syntax, top
    /// level, or the new `on_restore_state` failing) the old script keeps
    /// running and the error is returned. On success the faulted state is
    /// cleared (held coils stay tracked: the new script inherits them; tilt
    /// releases still pending from a fault keep draining).
    fn apply_reload(&mut self, source: &[u8]) -> Result<(), ScriptError> {
        let new_vm = Vm::build(source, &self.names, &self.cfg, &self.bridge)?;
        self.carry_state(&new_vm)?;
        drop(std::mem::replace(&mut self.vm, new_vm));
        self.faulted = false;
        // The new script starts with a full allowance, also when the swap
        // happens inside a tick whose allowance the old one used up.
        self.tick_budget = TickBudget::new();
        Ok(())
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use pin_core::ids::CoilId;
    use pin_core::{HostCommandQueue, HostView, Pcg32, SeedableRng};

    fn backend(src: &str) -> LuaScriptBackend {
        LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), LuaConfig::default()).unwrap()
    }

    fn tick(b: &mut LuaScriptBackend) -> HostCommandQueue {
        let view = HostView::default();
        let mut rng = Pcg32::seed_from_u64(1);
        let mut cmd = HostCommandQueue::default();
        b.on_tick(&mut HostCtx {
            view: &view,
            rng: &mut rng,
            cmd: &mut cmd,
        });
        cmd
    }

    #[test]
    fn default_config() {
        let c = LuaConfig::default();
        assert_eq!(c.memory_limit_bytes, 16 << 20);
        assert_eq!(c.instruction_budget, 1_000_000);
        let b = backend("");
        assert_eq!(b.config(), c);
        assert!(b.used_memory() > 0);
        assert!(format!("{b:?}").contains("LuaScriptBackend"));
    }

    #[test]
    fn fault_releases_holds_and_stops_calls() {
        let mut b = backend(
            "n = 0 function on_tick() n = n + 1 pinball.hold_coil(3, true) \
             if n == 2 then error('boom') end end",
        );
        assert_eq!(tick(&mut b).coil_holds.as_slice(), &[(CoilId(3), true)]);
        let q = tick(&mut b);
        assert!(b.is_faulted());
        assert_eq!(
            q.coil_holds.as_slice(),
            &[(CoilId(3), false)],
            "the faulting tick's own commands are dropped; the earlier hold is released"
        );
        assert!(matches!(b.last_error(), Some(ScriptError::Runtime(m)) if m.contains("boom")));
        assert!(tick(&mut b).is_empty());
        assert_eq!(b.fault_count(), 1);
        b.apply_reload(b"function on_tick() pinball.pulse_coil(1, 2) end")
            .unwrap();
        assert!(!b.is_faulted());
        assert_eq!(tick(&mut b).coil_pulses.len(), 1);
    }

    /// The heap grows until the GC step after a completed `on_tick` runs out
    /// of its budget.
    #[test]
    fn gc_step_fault_drops_the_ticks_commands() {
        let cfg = LuaConfig {
            memory_limit_bytes: 16 << 20,
            instruction_budget: 5000,
        };
        let src = "t = {} i = 0 done = 0 function on_tick() i = i + 1 \
             if i <= 1500 then t[i] = string.rep('x', 8000) .. i end \
             pinball.pulse_coil(1, 10) pinball.hold_coil(3, true) done = i end";
        let mut b = LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), cfg).unwrap();
        for n in 1..=5000 {
            let mut q = HostCommandQueue::default();
            at(&mut b, n, &mut q, |b, ctx| b.on_tick(ctx));
            if !b.is_faulted() {
                assert_eq!(q.coil_pulses.len(), 1);
                continue;
            }
            assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
            assert_eq!(global(&b, "done"), n as i64, "on_tick itself completed");
            assert!(q.coil_pulses.is_empty(), "the faulting tick kept its pulse");
            assert_eq!(q.coil_holds.as_slice(), &[(CoilId(3), false)]);
            return;
        }
        panic!("the GC step never faulted");
    }

    /// A budget hit lowers the hook interval to every instruction; the next
    /// callback on the same state must get its normal interval back. Reached
    /// here through a save hook that runs out of budget (the state is kept
    /// when a reload fails after the save), driven directly because
    /// `apply_reload` only fails after the save when a state was carried.
    #[test]
    fn budget_hit_does_not_shrink_later_budgets() {
        let mut b = backend(
            "function on_save_state() while true do end end \
             function on_tick() local x = 0 for i = 1, 50000 do x = x + i end \
             pinball.set_score(1, x) end",
        );
        assert!(b.save_state().is_none());
        assert!(b.bridge.budget_hit());
        let q = tick(&mut b);
        assert!(!b.is_faulted(), "{:?}", b.last_error());
        assert_eq!(q.scores.len(), 1);
    }

    // ---- per-tick budget (#169 KP-075) ----

    use crate::budget::TICK_BUDGET_UNITS;
    use pin_core::ids::SwitchId;
    use proptest::prelude::*;

    /// `on_switch(id)` runs an empty loop of `id` iterations (one FORLOOP
    /// instruction each, no KHZ charge); `on_switch(0, true)` holds coil 3;
    /// `on_tick` counts its calls into `t`; `on_init` loops `init` times.
    const COST: &str = "n = 0 t = 0 init = 0 \
        function on_init() for i = 1, init do end end \
        function on_switch(id, closed) n = n + 1 \
          if closed then pinball.hold_coil(3, true) end \
          for i = 1, id do end end \
        function on_tick() t = t + 1 pinball.pulse_coil(1, 2) end";

    fn cost_backend(cfg: LuaConfig) -> LuaScriptBackend {
        LuaScriptBackend::new(COST.as_bytes(), &NameTables::default(), cfg).unwrap()
    }

    /// Reads global `name` (under a fresh budget: the last callback may
    /// have left none, and mlua's read is a charged C call).
    fn global(b: &LuaScriptBackend, name: &str) -> i64 {
        b.vm.reset_budget(&b.bridge, 1_000_000);
        b.vm.globals.raw_get(name).unwrap()
    }

    /// Runs `f` with a context at sim tick `tick`, appending to `cmd`.
    fn at(
        b: &mut LuaScriptBackend,
        tick: u64,
        cmd: &mut HostCommandQueue,
        f: impl FnOnce(&mut LuaScriptBackend, &mut HostCtx),
    ) {
        let view = HostView {
            tick,
            ..HostView::default()
        };
        let mut rng = Pcg32::seed_from_u64(1);
        f(
            b,
            &mut HostCtx {
                view: &view,
                rng: &mut rng,
                cmd,
            },
        );
    }

    fn edge(b: &mut LuaScriptBackend, tick: u64, id: u16, closed: bool) -> HostCommandQueue {
        let mut cmd = HostCommandQueue::default();
        let e = if closed {
            SwitchEdge::Closed
        } else {
            SwitchEdge::Opened
        };
        at(b, tick, &mut cmd, |b, ctx| {
            b.on_switch_edge(SwitchId(id), e, ctx)
        });
        cmd
    }

    fn tick_at(b: &mut LuaScriptBackend, tick: u64) -> HostCommandQueue {
        let mut cmd = HostCommandQueue::default();
        at(b, tick, &mut cmd, |b, ctx| b.on_tick(ctx));
        cmd
    }

    /// Exact units of `on_switch(id, false)`, measured alone in a fresh tick.
    fn units_of(b: &mut LuaScriptBackend, tick: u64, id: u16) -> u64 {
        edge(b, tick, id, false);
        assert!(!b.is_faulted(), "{:?}", b.last_error());
        TICK_BUDGET_UNITS - b.tick_budget.left()
    }

    /// The exact-units arithmetic, including the final partial hook
    /// interval and the cases where the budget ran out.
    #[test]
    fn d45_exact_units_arithmetic() {
        // Fresh countdown, nothing charged: nothing used.
        assert_eq!(exact_units(5000, 5000, 1000, 1000, false), 0);
        // 2 hook calls charged 2000, 337 instructions since the last one.
        assert_eq!(exact_units(5000, 3000, 1000, 663, false), 2337);
        // KHZ charges count as well.
        assert_eq!(exact_units(5000, 2968, 1000, 1000, false), 2032);
        // Ran out: the charge covers everything, no partial interval.
        assert_eq!(exact_units(5000, -700, 1000, 1, false), 5700);
        assert_eq!(exact_units(5000, 0, 1000, 1, true), 5000);
        // Out-of-range countdowns are clamped to 0..=base.
        assert_eq!(exact_units(10, 10, 1000, -5, false), 1000);
        assert_eq!(exact_units(10, 10, 1000, 4000, false), 0);
        // Never negative, never overflowing.
        assert_eq!(exact_units(10, 20, 1000, 1000, false), 0);
        assert_eq!(
            exact_units(u32::MAX, i64::MIN, 1000, 0, false),
            i64::MAX.unsigned_abs()
        );
    }

    /// Units are exact instructions, including the final
    /// partial hook interval: one more loop iteration costs exactly one more
    /// unit, across hook boundaries, and the count does not depend on what
    /// earlier callbacks did.
    #[test]
    fn d45_units_are_exact_instructions() {
        let mut b = cost_backend(LuaConfig::engine());
        let base = units_of(&mut b, 1, 1);
        assert!(base > 1 && base < 100, "{base}");
        let mut t = 2;
        for id in [
            1u16, 2, 3, 500, 997, 998, 999, 1000, 1001, 1999, 2000, 2001, 54_321,
        ] {
            t += 1;
            assert_eq!(units_of(&mut b, t, id), base + u64::from(id) - 1, "id {id}");
        }
        // Same callback, different history: same units.
        edge(&mut b, 100, 777, false);
        let before = b.tick_budget.left();
        edge(&mut b, 100, 1234, false);
        assert_eq!(before - b.tick_budget.left(), base + 1233);
    }

    /// 512 cheap edges plus `on_tick` in one tick are
    /// not refused, and the allowance resets on the next tick.
    #[test]
    fn d45_cheap_tick_is_not_refused_and_resets() {
        let mut b = cost_backend(LuaConfig::engine());
        for tick in [10u64, 11, 12] {
            for i in 0..512u16 {
                edge(&mut b, tick, i % 8, false);
            }
            let q = tick_at(&mut b, tick);
            assert!(!b.is_faulted(), "{:?}", b.last_error());
            assert_eq!(q.coil_pulses.len(), 1, "on_tick ran");
            let used = TICK_BUDGET_UNITS - b.tick_budget.left();
            assert!(used > 512 && used < 40_000, "{used}");
        }
        assert_eq!(global(&b, "n"), 3 * 512);
        assert_eq!(global(&b, "t"), 3);
        // The first callback of a new tick sees a full allowance again.
        let one = units_of(&mut b, 13, 0);
        assert_eq!(b.tick_budget.left(), TICK_BUDGET_UNITS - one);
        assert_eq!(b.fault_count(), 0);
    }

    /// Callbacks whose total passes 200 000 fault on
    /// the first one that crosses it: its commands are rolled back, held
    /// coils are released, and the tick's later callbacks are ignored
    /// without touching the allowance.
    #[test]
    fn d45_crossing_callback_faults_with_rollback() {
        let mut b = cost_backend(LuaConfig::engine());
        let u = units_of(&mut b, 1, 60_000);
        assert!(u > 60_000 && u < 61_000);
        // The same edge closing also holds coil 3 (a charged C call).
        edge(&mut b, 2, 60_000, true);
        let u_closed = TICK_BUDGET_UNITS - b.tick_budget.left();
        assert!(u_closed > u);
        // Three fit (about 180 000), the fourth crosses.
        let q = edge(&mut b, 3, 60_000, true);
        assert_eq!(q.coil_holds.as_slice(), &[(CoilId(3), true)]);
        for _ in 0..2 {
            edge(&mut b, 3, 60_000, false);
        }
        assert!(!b.is_faulted());
        assert_eq!(b.tick_budget.left(), TICK_BUDGET_UNITS - 2 * u - u_closed);
        let q = edge(&mut b, 3, 60_000, true);
        assert!(b.is_faulted());
        assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
        assert_eq!(b.fault_count(), 1);
        assert_eq!(
            q.coil_holds.as_slice(),
            &[(CoilId(3), false)],
            "its own hold is dropped and the earlier hold is released"
        );
        assert_eq!(b.tick_budget.left(), 0);
        let n = global(&b, "n");
        // Later edges and on_tick of the tick are ignored ...
        for _ in 0..5 {
            assert!(edge(&mut b, 3, 1, true).is_empty());
        }
        assert!(tick_at(&mut b, 3).is_empty());
        // ... and so are the next tick's, until a reload: the allowance is
        // not touched while faulted.
        assert!(tick_at(&mut b, 4).is_empty());
        assert_eq!(global(&b, "n"), n);
        assert_eq!(global(&b, "t"), 0);
        assert_eq!(b.tick_budget.left(), 0);
        assert_eq!(b.fault_count(), 1);
    }

    /// `on_init` is not counted. An `on_init` above
    /// 200 000 units that fits the per-callback budget loads, and the same
    /// tick's `on_tick` and edges still get the full allowance.
    #[test]
    fn d45_on_init_is_not_counted() {
        let src = format!("{COST} init = 300000");
        let mut b =
            LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), LuaConfig::default())
                .unwrap();
        let mut cmd = HostCommandQueue::default();
        at(&mut b, 0, &mut cmd, |b, ctx| b.on_init(ctx));
        assert!(!b.is_faulted(), "{:?}", b.last_error());
        assert_eq!(b.tick_budget.left(), TICK_BUDGET_UNITS);
        // Same tick: three callbacks of about 60 000 each still fit.
        for _ in 0..3 {
            edge(&mut b, 0, 60_000, false);
        }
        tick_at(&mut b, 0);
        assert!(!b.is_faulted(), "{:?}", b.last_error());
        assert_eq!(global(&b, "t"), 1);
    }

    /// A callback that finds the allowance at exactly
    /// 0 faults without running.
    #[test]
    fn d45_zero_allowance_faults_without_running() {
        let mut b = cost_backend(LuaConfig::engine());
        let base = units_of(&mut b, 1, 1) - 1;
        // Four edges of exactly 50 000 units each use the whole allowance.
        let id = u16::try_from(50_000 - base).unwrap();
        assert_eq!(units_of(&mut b, 2, id), 50_000);
        let q = edge(&mut b, 3, 0, true);
        assert_eq!(q.coil_holds.as_slice(), &[(CoilId(3), true)]);
        for _ in 0..4 {
            edge(&mut b, 4, id, false);
        }
        assert!(!b.is_faulted(), "{:?}", b.last_error());
        assert_eq!(b.tick_budget.left(), 0);
        let n = global(&b, "n");
        let q = tick_at(&mut b, 4);
        assert!(b.is_faulted());
        assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
        assert_eq!(global(&b, "t"), 0, "on_tick did not run");
        assert_eq!(global(&b, "n"), n);
        assert!(q.coil_pulses.is_empty());
        assert_eq!(q.coil_holds.as_slice(), &[(CoilId(3), false)]);
        assert_eq!(b.fault_count(), 1);
    }

    /// A budget fault in tick N followed by a
    /// successful `apply_reload` restores service; the reload refills the
    /// allowance and the next tick has a full one.
    #[test]
    fn d45_reload_after_budget_fault_restores_service() {
        let mut b = cost_backend(LuaConfig::engine());
        for _ in 0..4 {
            edge(&mut b, 7, 60_000, false);
        }
        assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
        // A failed reload keeps the fault.
        assert!(b.apply_reload(b"function (").is_err());
        assert!(tick_at(&mut b, 7).is_empty());
        b.apply_reload(COST.as_bytes()).unwrap();
        assert!(!b.is_faulted());
        assert_eq!(b.tick_budget.left(), TICK_BUDGET_UNITS);
        // Still in tick 7: the new script runs.
        assert_eq!(tick_at(&mut b, 7).coil_pulses.len(), 1);
        // Tick 8: full allowance, three large callbacks fit again.
        let u = units_of(&mut b, 8, 60_000);
        for _ in 0..2 {
            edge(&mut b, 8, 60_000, false);
        }
        assert!(!b.is_faulted());
        assert_eq!(b.tick_budget.left(), TICK_BUDGET_UNITS - 3 * u);
        assert_eq!(b.fault_count(), 1);
    }

    /// The adversarial tick (callbacks of 99 % of the
    /// engine's per-callback budget) stops after the third callback, which
    /// runs with what is left and is killed; about 200 000 units ran.
    #[test]
    fn d45_adversarial_tick_stops_after_three_callbacks() {
        let mut b = cost_backend(LuaConfig::engine());
        let base = units_of(&mut b, 1, 1) - 1;
        let id = u16::try_from(99_000 - base - 40_000).unwrap();
        // A two-step loop: 40 000 more units on a second loop (ids are u16).
        let src = format!(
            "{COST} function on_switch(id, closed) n = n + 1 \
             for i = 1, id do end for i = 1, 39999 do end end"
        );
        b.apply_reload(src.as_bytes()).unwrap();
        let u = units_of(&mut b, 2, id);
        assert!((98_990..=99_010).contains(&u), "{u}");
        let n0 = global(&b, "n");
        let mut ran = 0;
        for _ in 0..512 {
            edge(&mut b, 3, id, false);
            if !b.is_faulted() {
                ran += 1;
            }
        }
        tick_at(&mut b, 3);
        assert_eq!(ran, 2, "two full callbacks, the third is killed");
        assert_eq!(global(&b, "n") - n0, 3, "three callbacks entered Lua");
        assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
        assert_eq!(b.fault_count(), 1);
    }

    /// Model of one counted callback of `cost` exact instructions (no KHZ
    /// charges) granted `grant` units with hook interval `HOOK_INTERVAL`:
    /// `None` when it is killed, else the units it uses.
    fn model(cost: u64, grant: u64) -> Option<u64> {
        let interval = u64::from(HOOK_INTERVAL);
        // The hook fires before every `interval`-th instruction and spends
        // `interval`; it kills once the budget went negative.
        if cost / interval * interval > grant {
            None
        } else {
            Some(cost)
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]

        /// Over random sequences of (callback cost, tick
        /// advance), each callback runs with min(per-callback budget, left),
        /// is killed exactly as the hook model says, the units the tick's
        /// callbacks ran never exceed 200 000 plus one hook interval, and a
        /// new tick restores the full allowance.
        #[test]
        fn d45_tick_allowance_model(
            ops in proptest::collection::vec((0u16..=60_000, proptest::bool::weighted(0.2)), 1..40)
        ) {
            let mut b = cost_backend(LuaConfig::engine());
            let base = units_of(&mut b, 0, 1) - 1;
            let mut tick = 1u64;
            let mut left = TICK_BUDGET_UNITS;
            let mut ran_this_tick = 0u64;
            for (id, advance) in ops {
                if advance {
                    tick += 1;
                    left = TICK_BUDGET_UNITS;
                    ran_this_tick = 0;
                }
                let cost = base + u64::from(id);
                let grant = left.min(u64::from(LuaConfig::engine().instruction_budget));
                edge(&mut b, tick, id, false);
                if left == 0 {
                    prop_assert!(b.is_faulted());
                } else {
                    match model(cost, grant) {
                        Some(units) => {
                            prop_assert!(!b.is_faulted(), "{:?}", b.last_error());
                            ran_this_tick += units;
                            left = left.saturating_sub(units);
                            prop_assert_eq!(b.tick_budget.left(), left);
                        }
                        None => {
                            prop_assert!(b.is_faulted());
                            prop_assert_eq!(b.tick_budget.left(), 0);
                        }
                    }
                }
                prop_assert!(ran_this_tick <= TICK_BUDGET_UNITS + u64::from(HOOK_INTERVAL));
                if b.is_faulted() {
                    prop_assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
                    b.apply_reload(COST.as_bytes()).unwrap();
                    // The reload refilled the allowance.
                    left = TICK_BUDGET_UNITS;
                    ran_this_tick = 0;
                }
            }
        }
    }

    #[test]
    fn finalizers_are_refused() {
        let mut b = backend(
            "function on_tick() setmetatable({}, {__gc = function() while true do end end}) end",
        );
        tick(&mut b);
        assert!(b.is_faulted());
        assert!(matches!(b.last_error(), Some(ScriptError::Runtime(m)) if m.contains("__gc")));
        // Adding __gc after the fact is ignored by Lua; the GC step stays bounded.
        let mut b = backend(
            "function on_tick() local mt = {} setmetatable({}, mt) \
             mt.__gc = function() while true do end end end",
        );
        for _ in 0..50 {
            tick(&mut b);
        }
        assert!(!b.is_faulted());
    }

    /// R11 / KP-186 (KHZ patch 40): `lua_khzrelease` gives up ownership only
    /// when the calling thread's owner is that state; releasing another state
    /// leaves the owner alone, and releasing does not itself claim.
    #[test]
    fn kp186_release_is_a_no_op_for_a_state_that_is_not_the_owner_r11() {
        let a = backend("x = 1");
        let b = backend("y = 2");
        assert!(budget_owner_is_released());
        // `lua_khzspend` claims ownership for `a`.
        a.vm.budget_left();
        assert!(!budget_owner_is_released());
        // SAFETY: the guard drops at the end of the statement; `b` lives on.
        drop(unsafe { b.vm.release_on_exit() });
        assert!(
            !budget_owner_is_released(),
            "releasing `b` dropped `a`'s ownership"
        );
        // Releasing the owner clears it, and a second release claims nothing.
        // SAFETY: as above.
        drop(unsafe { a.vm.release_on_exit() });
        assert!(budget_owner_is_released());
        // SAFETY: as above.
        drop(unsafe { a.vm.release_on_exit() });
        assert!(budget_owner_is_released());
    }

    /// R11 / KP-186 (KHZ patch 40): after every public entry into the VM
    /// returns (`new` Ok and Err, each callback kind, a faulted and a
    /// budget-exhausted callback, a successful and a failed reload with
    /// save/restore hooks, `used_memory`, drop), the thread owns no state.
    #[test]
    fn kp186_every_vm_entry_leaves_the_thread_without_a_budget_owner_r11() {
        let src = "n = 0 \
            function on_init() n = 1 end \
            function on_tick() n = n + 1 end \
            function on_switch(id, closed) if id == 7 then error('boom') end \
              if id == 8 then while true do end end n = n + id end \
            function on_save_state() return { n = n } end \
            function on_restore_state(s) n = s.n end";
        let released = |what: &str| assert!(budget_owner_is_released(), "owner kept after {what}");
        assert!(
            LuaScriptBackend::new(b"x = ", &NameTables::default(), LuaConfig::default()).is_err()
        );
        released("new (syntax error)");
        assert!(
            LuaScriptBackend::new(
                b"error('top')",
                &NameTables::default(),
                LuaConfig::default()
            )
            .is_err()
        );
        released("new (top-level error)");
        assert!(
            LuaScriptBackend::new(
                b"while true do end",
                &NameTables::default(),
                LuaConfig::default()
            )
            .is_err()
        );
        released("new (top-level budget)");
        let mut b = backend(src);
        released("new");
        at(&mut b, 1, &mut HostCommandQueue::default(), |b, ctx| {
            b.on_init(ctx)
        });
        released("on_init");
        tick_at(&mut b, 1);
        released("on_tick");
        edge(&mut b, 2, 3, true);
        released("on_switch_edge");
        assert!(b.used_memory() > 0);
        released("used_memory");
        edge(&mut b, 3, 7, true);
        assert!(matches!(b.last_error(), Some(ScriptError::Runtime(_))));
        released("a faulted callback");
        b.apply_reload(src.as_bytes()).unwrap();
        released("apply_reload");
        assert!(!b.is_faulted());
        edge(&mut b, 4, 8, true);
        assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
        released("a budget-exhausted callback");
        tick_at(&mut b, 5);
        released("a callback skipped while faulted");
        assert!(b.apply_reload(b"x = ").is_err());
        released("apply_reload (syntax error)");
        b.apply_reload(src.as_bytes()).unwrap();
        tick_at(&mut b, 6);
        b.apply_reload(src.as_bytes()).unwrap();
        released("apply_reload (save and restore)");
        let failing_restore = "function on_restore_state(s) error('no') end";
        assert!(b.apply_reload(failing_restore.as_bytes()).is_err());
        released("apply_reload (restore error)");
        // The test helper reads through a handle and claims ownership; the
        // drop must still leave the thread without an owner.
        assert_eq!(global(&b, "n"), 1, "the state was carried over");
        drop(b);
        released("drop");
    }

    /// R11 / KP-186 (#437): a backend run on thread A and dropped on thread
    /// B must not leave A's budget owner pointing into the freed state. A
    /// then builds and runs new backends (churning the heap so the freed
    /// block is reused): before KHZ patch 40 A's next claim wrote through the
    /// dangling owner (use-after-free, a Windows access violation in CI).
    #[test]
    fn kp186_backend_dropped_on_another_thread_leaves_no_dangling_owner_r11() {
        let src = "n = 0 s = '' \
            function on_tick() n = n + 1 s = string.rep('k', 200) .. n end";
        std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    for round in 0..10u64 {
                        let mut b = backend(src);
                        tick_at(&mut b, round);
                        assert!(budget_owner_is_released());
                        // Hand the backend to another thread and drop it there.
                        let handle = std::thread::spawn(move || {
                            tick_at(&mut b, round + 1);
                            drop(b);
                            budget_owner_is_released()
                        });
                        assert!(handle.join().unwrap(), "dropping thread kept an owner");
                        // Churn: new states reuse the freed blocks.
                        let mut c = backend(src);
                        for t in 0..20 {
                            tick_at(&mut c, t);
                        }
                        assert!(!c.is_faulted(), "{:?}", c.last_error());
                        assert!(budget_owner_is_released());
                        // `global` claims ownership through a handle; the
                        // drop below must release it.
                        assert_eq!(global(&c, "n"), 20);
                        drop(c);
                        assert!(budget_owner_is_released());
                    }
                })
                .join()
                .unwrap();
        });
    }
}
