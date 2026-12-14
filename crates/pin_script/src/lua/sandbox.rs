//! Building one sandboxed Lua 5.4 state (§3.4, D25).
//!
//! * Libraries: `base`, `string`, `table`, `math`, `utf8` only (no `io`, `os`,
//!   `debug`, `package`, `coroutine`).
//! * Removed from `base`: `dofile`, `loadfile`, `load`, `require`, `warn`
//!   and `collectgarbage` (SPEC §3.4: scripts get neither a heap gauge nor
//!   control of the collector, which only the host drives); `print` is a
//!   no-op.
//!   `string.dump` is removed and source is loaded in text mode only, so no
//!   bytecode can ever be loaded. `math.randomseed` is a no-op and
//!   `math.random` draws from the host PCG.
//! * The string metatable and every `pinball` table are protected
//!   (`__metatable`), `pinball` tables are read-only proxies (also against
//!   `rawset`).
//! * `setmetatable` refuses metatables with `__gc` (Lua runs finalizers with
//!   hooks disabled) or `__mode` (ephemeron convergence is quadratic inside the
//!   GC's atomic step); neither could be bounded by the budget.
//! * Lua itself is patched (third_party/lua-src/KHZ_PATCHES.md): fixed hash
//!   seed and sort pivot, 64 KiB string cap, pattern step limit, no `<close>`,
//!   no addresses in `tostring`/`%p`, and library loops charged against the same
//!   budget as the instruction hook (`lua_khzspend`/`lua_khzcharge`).
//! * `pcall`/`xpcall` re-raise memory errors, and once the instruction budget
//!   is exhausted the hook fires on every instruction, so neither limit can be
//!   swallowed by a protected call.
//! * The heap cap counts logical (LP64) bytes inside the patched Lua (KHZ 33,
//!   `lua_khzsetmemcap`), the same on every target, with mlua's real-byte
//!   limit as a backstop at [`MEMORY_BACKSTOP_FACTOR`] times the cap (D25).
//!   A state that does not run on mlua's counting allocator (mlua's
//!   `luaL_newstate` fallback) is never used: it is a load error.

use super::LuaConfig;
use super::api;
use super::bridge::Bridge;
use crate::NameTables;
use mlua::chunk::ChunkMode;
use mlua::{Function, HookTriggers, Lua, LuaOptions, StdLib, Table, Value, VmState};
use pin_core::ScriptError;
use std::rc::Rc;

/// Error message raised when the instruction budget runs out.
pub(crate) const BUDGET_MSG: &str = "instruction budget exceeded";

/// Chunk name used in error messages.
const CHUNK_NAME: &str = "=rules.lua";

/// Trusted prelude, run once per state before the table script. Arguments:
/// the private API table, the private name tables, the memory-abort function.
const PRELUDE: &str = r##"
local api, names, memabort, hostrandom = ...
local G = _G
local error, rawset, rawget, setmetatable, next, getmetatable, type, select =
  error, rawset, rawget, setmetatable, next, getmetatable, type, select
local _pcall = pcall
local protected = setmetatable({}, { __mode = "k" })
local function readonly(t, what)
  local proxy = {}
  -- Iterate the hidden table without handing it out (next(t) would).
  local function iter(_, k) return next(t, k) end
  setmetatable(proxy, {
    __index = t,
    __newindex = function() error(what .. " is read-only", 2) end,
    __pairs = function() return iter, proxy, nil end,
    __len = function() return #t end,
    __metatable = "locked",
  })
  protected[proxy] = true
  return proxy
end
for k, v in next, names do api[k] = readonly(v, "pinball." .. k) end
G.pinball = readonly(api, "pinball")
G.rawset = function(t, k, v)
  if protected[t] then error("cannot rawset a read-only pinball table", 2) end
  return rawset(t, k, v)
end
-- Finalizers run with hooks disabled (no instruction budget), so scripts may
-- not register any. A __gc added to a metatable later is ignored by Lua 5.4.
G.setmetatable = function(t, mt)
  if type(mt) == "table" then
    if rawget(mt, "__gc") ~= nil then
      error("__gc metamethods are not allowed in table scripts", 2)
    end
    -- Weak tables: ephemeron convergence is quadratic in the GC's atomic
    -- step, outside the budget.
    if rawget(mt, "__mode") ~= nil then
      error("weak tables (__mode) are not allowed in table scripts", 2)
    end
  end
  return setmetatable(t, mt)
end
local MEM = "not enough memory"
local function chk(ok, ...)
  if not ok and (...) == MEM then memabort() end
  return ok, ...
end
G.pcall = function(...) return chk(_pcall(...)) end
-- A real xpcall runs the message handler at the error point, where an error
-- raised by the budget hook leaves hooks disabled: a looping handler would
-- escape the budget. Run the handler after unwinding instead, as plain code.
local function xret(h, ok, ...)
  if ok then return true, ... end
  local e = ...
  if e == MEM then memabort() end
  return false, select(2, chk(_pcall(h, e)))
end
G.xpcall = function(f, h, ...)
  if type(h) ~= "function" then error("bad argument #2 to 'xpcall' (function expected)", 2) end
  return xret(h, _pcall(f, ...))
end
G.math.random = hostrandom
getmetatable("").__metatable = "locked"
"##;

/// Entry-point names, interned once per state.
pub(crate) struct Keys {
    pub(crate) on_init: mlua::LuaString,
    pub(crate) on_tick: mlua::LuaString,
    pub(crate) on_switch: mlua::LuaString,
    pub(crate) on_save_state: mlua::LuaString,
    pub(crate) on_restore_state: mlua::LuaString,
}

/// One sandboxed Lua state with the table script loaded.
pub(crate) struct Vm {
    // Field order matters for drop: handles before the state.
    pub(crate) globals: Table,
    pub(crate) keys: Keys,
    /// The main `lua_State` (valid while `lua` lives), for the KHZ budget.
    raw: *mut mlua::ffi::lua_State,
    pub(crate) lua: Lua,
}

impl Drop for Vm {
    /// Releases this thread's budget ownership of the state before the
    /// handles and the state drop (KHZ patch 40). The handle drops below may
    /// claim it again on this thread; `lua_close` (run when `lua` drops, this
    /// `Vm` holding the only `Lua`) then clears this thread's owner, so the
    /// dropping thread owns no state afterwards.
    fn drop(&mut self) {
        // SAFETY: `raw` is the live main state of `self.lua`, which has not
        // been dropped yet.
        unsafe { lua_khzrelease(self.raw) }
    }
}

fn load_err(e: &mlua::Error) -> ScriptError {
    ScriptError::Load(e.to_string())
}

/// True if `e` (or its cause chain) is a Lua memory error.
pub(crate) fn is_memory_error(e: &mlua::Error) -> bool {
    match e {
        mlua::Error::MemoryError(_) => true,
        mlua::Error::CallbackError { cause, .. } => is_memory_error(cause),
        mlua::Error::WithContext { cause, .. } => is_memory_error(cause),
        _ => false,
    }
}

// KHZ cost budget and logical heap of the patched Lua
// (third_party/lua-src/KHZ_PATCHES.md, patches 3 and 33).
unsafe extern "C-unwind" {
    fn lua_khzsetbudget(state: *mut mlua::ffi::lua_State, n: i64);
    fn lua_khzspend(state: *mut mlua::ffi::lua_State, n: i64) -> i64;
    fn lua_khzsetmemcap(state: *mut mlua::ffi::lua_State, cap: usize) -> usize;
    fn lua_khzmemused(state: *mut mlua::ffi::lua_State) -> usize;
    // KHZ 39: the count hook's remaining countdown (`L->hookcount`).
    fn lua_khzhookleft(state: *mut mlua::ffi::lua_State) -> std::os::raw::c_int;
    // KHZ 40: give up this thread's budget ownership of `state`, if it has it.
    fn lua_khzrelease(state: *mut mlua::ffi::lua_State);
    // KHZ 40: nonzero when this thread owns no state's pending cost.
    fn lua_khzownerisnull() -> std::os::raw::c_int;
}

/// True when the calling thread holds no Lua state's budget ownership
/// (KHZ patches 28 and 40). A pure read of one thread-local.
pub(crate) fn owner_is_released() -> bool {
    // SAFETY: reads one thread-local pointer of the patched Lua; no state is
    // touched.
    unsafe { lua_khzownerisnull() != 0 }
}

/// Releases the calling thread's budget ownership of one state when dropped
/// (KHZ patch 40, #437 KP-186).
///
/// Patch 28 keeps the state whose pending cost the thread-local accumulator
/// holds in a thread-local pointer (`luaS_khzowner`). `lua_close` clears it
/// only on the closing thread, so a state that ran on thread A and is then
/// moved to and dropped on thread B (the backend is `Send`) would leave A's
/// pointer dangling, and A's next entry into any state would write through
/// it. Every VM entry in this module holds one of these guards, created
/// before the entry and before any mlua handle it makes, so it drops last on
/// every exit path (`?` returns and unwinding included): when a backend
/// method returns, the thread owns no state. The pending cost is parked in
/// the state (`khzpending`) and charged at its next spend, exactly as when
/// another state claims ownership, so budgets are unchanged.
///
/// Dropping it is one thread-local compare (plus a few stores when this
/// thread owned the state): no allocation, no lock, no I/O (R4).
pub(crate) struct ReleaseOnExit(*mut mlua::ffi::lua_State);

impl Drop for ReleaseOnExit {
    fn drop(&mut self) {
        // SAFETY: per the contract of `Vm::release_on_exit`, the state is
        // still alive; `lua_khzrelease` reads `G(L)` and takes no lock.
        unsafe { lua_khzrelease(self.0) }
    }
}

/// Real-byte backstop of the heap cap (KHZ 33, D25): mlua's counting
/// allocator refuses allocations past this many times the logical cap.
///
/// The logical (LP64) cap inside the patched Lua trips first on every target
/// (on LP64 real sizes equal the logical ones, on 32-bit targets they are
/// smaller); the backstop only bounds what the logical accounting cannot
/// see: full-userdata payloads larger than their constant logical charge
/// (`KHZL_UDPAYLOAD`, 64 bytes) and allocator overhead.
pub(crate) const MEMORY_BACKSTOP_FACTOR: usize = 2;

/// Load-error text for a state that is not on mlua's counting allocator.
pub(crate) const UNCAPPED_STATE_MSG: &str =
    "the Lua state could not be created on the capped allocator";

/// Fails unless `lua` runs on mlua's counting allocator.
///
/// mlua 0.12.2's `Lua::new_with` creates the state with `lua_newstate` and
/// its counting allocator, and when that returns null (the first allocation,
/// the main block, failed) it silently falls back to `luaL_newstate`: plain C
/// `realloc`/`free`, outside the memory cap, outside the backstop and
/// outside the D5 allocation guard (which only sees Rust's allocator). A
/// table script must never run there. mlua's own test for "this state is on
/// my allocator" is the one behind `set_memory_limit`: it compares
/// `lua_getallocf` with its allocator and answers
/// `Error::MemoryControlNotAvailable` when they differ, so that is the probe
/// (the limit is read and written back unchanged).
pub(crate) fn ensure_counting_allocator(lua: &Lua) -> Result<(), ScriptError> {
    match lua.set_memory_limit(0) {
        Ok(prev) => {
            // Cannot fail: the probe just succeeded on the same state.
            let _ = lua.set_memory_limit(prev);
            Ok(())
        }
        Err(_) => Err(ScriptError::Load(UNCAPPED_STATE_MSG.into())),
    }
}

/// A fresh Lua state on mlua's counting allocator, with `libs` opened.
///
/// The state is created with no library but `base` (mlua always opens it)
/// and checked by [`ensure_counting_allocator`] before `libs` are opened
/// and before any table code runs on it; a fallback state is dropped and
/// reported as a [`ScriptError::Load`]. Opening `libs` afterwards performs
/// the same allocations in the same order as `Lua::new_with(libs, ..)`.
fn new_state(libs: StdLib) -> Result<Lua, ScriptError> {
    let lua = Lua::new_with(StdLib::NONE, LuaOptions::new()).map_err(|e| load_err(&e))?;
    ensure_counting_allocator(&lua)?;
    lua.load_std_libs(libs).map_err(|e| load_err(&e))?;
    Ok(lua)
}

/// Applies the heap cap `cap` (bytes) to `lua` (KHZ 33, D25): the logical
/// (LP64) cap inside the patched Lua, which an allocation that would exceed
/// it fails with Lua's ordinary "not enough memory" error, and mlua's
/// real-byte limit at [`MEMORY_BACKSTOP_FACTOR`] times the cap.
pub(crate) fn apply_memory_cap(lua: &Lua, cap: usize) -> mlua::Result<()> {
    lua.set_memory_limit(cap.saturating_mul(MEMORY_BACKSTOP_FACTOR))?;
    // SAFETY: a plain setter on the live state mlua hands us (the cap lives
    // in the global state shared by all its threads); it cannot fail.
    unsafe {
        lua.exec_raw::<()>((), |state| {
            lua_khzsetmemcap(state, cap);
        })
    }
}

/// Maps an mlua error raised while the budget/memory flags were live.
fn classify(bridge: &Bridge, exhausted: bool, e: &mlua::Error) -> ScriptError {
    if bridge.budget_hit() || exhausted {
        ScriptError::BudgetExceeded
    } else if bridge.memory_hit() || is_memory_error(e) {
        ScriptError::MemoryLimit
    } else {
        ScriptError::Runtime(e.to_string())
    }
}

/// Changes the instruction-hook interval of the main thread, keeping mlua's
/// hook function. Allocation-free on the Rust side.
fn set_hook_count(lua: &Lua, count: u32) -> mlua::Result<()> {
    let count = i32::try_from(count).unwrap_or(i32::MAX);
    // SAFETY: only reads and re-sets the hook of the state mlua hands us; the
    // hook function pointer and mask are kept, so mlua's bookkeeping holds.
    unsafe {
        lua.exec_raw::<()>((), |state| {
            let hook = mlua::ffi::lua_gethook(state);
            let mask = mlua::ffi::lua_gethookmask(state);
            mlua::ffi::lua_sethook(state, hook, mask, count);
        })
    }
}

/// Sets the count-hook interval of `state` to `count` and restarts its
/// countdown, keeping the hook function and mask (mlua's bookkeeping).
///
/// This is the per-callback re-arm of [`Vm::reset_budget`], called directly
/// through the C API instead of [`set_hook_count`]'s `exec_raw` (a protected
/// call: stack checks, a pushed C closure and a `lua_pcall` on every
/// callback). Why it runs on every reset rather than only after a budget hit
/// (DECISIONS.md "#128 — Lua hook re-arm: direct C call on every reset"):
///
/// * `lua_sethook` is the only API that restarts the countdown
///   (`resethookcount`). Skipping it on a healthy state would start the next
///   call with whatever countdown the previous call left, so the first hook
///   (which spends a full `hook_interval`) would fire early and
///   `BudgetExceeded` would move by up to `hook_interval - 1` instructions.
/// * The interval is lowered in three places, two of them inside the patched
///   Lua (`lua_khzcharge`, `luaE_khzdefer`) where no Rust marker can be set,
///   and the `Bridge`'s `budget_hit` flag is shared across reloads and is not
///   set on those C paths. The state's own `basehookcount` is the only exact
///   record, and re-arming unconditionally needs no record at all.
///
/// The call only writes four fields of the state and marks the active call
/// frames for tracing (`settraps`): no allocation, no error, no lock.
///
/// # Safety
///
/// `state` must be a live Lua state that is not running Lua code.
unsafe fn rearm_hook(state: *mut mlua::ffi::lua_State, count: u32) {
    let count = i32::try_from(count).unwrap_or(i32::MAX);
    // SAFETY: per the contract above; the hook function and mask are kept.
    unsafe {
        let hook = mlua::ffi::lua_gethook(state);
        let mask = mlua::ffi::lua_gethookmask(state);
        mlua::ffi::lua_sethook(state, hook, mask, count);
    }
}

/// Performs one fixed-budget incremental GC step (`LUA_GCSTEP`, `kbytes`).
pub(crate) fn gc_step(lua: &Lua, kbytes: i32) -> mlua::Result<()> {
    // SAFETY: `lua_gc(LUA_GCSTEP, n)` is a plain API call on the running state.
    unsafe {
        lua.exec_raw::<()>((), |state| {
            mlua::ffi::lua_gc(state, mlua::ffi::LUA_GCSTEP, kbytes);
        })
    }
}

/// Compile-only check of `source` in text mode (no state is kept).
///
/// Compilation runs under the engine's heap cap
/// ([`LuaConfig::engine`]`.memory_limit_bytes`), so the parser's allocations
/// are bounded no matter how large the file is; a source whose compiled form
/// does not fit is a [`ScriptError::MemoryLimit`].
#[cfg(feature = "wasmtime")]
pub(crate) fn syntax_check(source: &[u8]) -> Result<(), ScriptError> {
    let lua = new_state(StdLib::NONE)?;
    apply_memory_cap(&lua, LuaConfig::engine().memory_limit_bytes).map_err(|e| load_err(&e))?;
    lua.load(source)
        .set_name(CHUNK_NAME)
        .set_mode(ChunkMode::Text)
        .into_function()
        .map(drop)
        .map_err(|e| {
            if is_memory_error(&e) {
                ScriptError::MemoryLimit
            } else {
                load_err(&e)
            }
        })
}

impl Vm {
    /// Builds a fresh sandboxed state, installs the API and runs the top-level
    /// chunk of `source` under the budget. `bridge` is shared across reloads.
    pub(crate) fn build(
        source: &[u8],
        names: &NameTables,
        cfg: &LuaConfig,
        bridge: &Rc<Bridge>,
    ) -> Result<Vm, ScriptError> {
        let libs = StdLib::STRING | StdLib::TABLE | StdLib::MATH | StdLib::UTF8;
        let lua = new_state(libs)?;
        let vm = Self::install(lua, names, bridge).map_err(|e| load_err(&e))?;
        // KHZ 40: whatever happens below, this thread owns no state when
        // `build` returns. Declared after `vm` and before every handle made
        // below, so on any exit the handles drop first, then the guard, then
        // (on an error) `vm`, whose `Drop` releases and closes the state.
        // Before `vm` exists an error drops the fresh state, and `lua_close`
        // clears this thread's owner.
        // SAFETY: the guard is a local of this function and `vm` (moved out
        // only on return) outlives it.
        let _release = unsafe { vm.release_on_exit() };

        // The cap applies from compilation on: the compiled chunk's constants
        // live in the heap too, so a source whose compiled form does not fit
        // is a `MemoryLimit`, never a reason to raise the cap.
        apply_memory_cap(&vm.lua, cfg.memory_limit_bytes).map_err(|e| load_err(&e))?;
        let chunk = vm
            .lua
            .load(source)
            .set_name(CHUNK_NAME)
            .set_mode(ChunkMode::Text)
            .into_function()
            .map_err(|e| {
                if is_memory_error(&e) {
                    ScriptError::MemoryLimit
                } else {
                    load_err(&e)
                }
            })?;

        let hook_bridge = Rc::clone(bridge);
        let raw = vm.raw as usize;
        let interval = i64::from(bridge.hook_interval);
        vm.lua
            .set_hook(
                HookTriggers::new().every_nth_instruction(bridge.hook_interval),
                move |lua, _| {
                    // SAFETY: `raw` is this state's main thread; the hook only
                    // runs while the state is alive.
                    let left = unsafe { lua_khzspend(raw as *mut mlua::ffi::lua_State, interval) };
                    if left < 0 || hook_bridge.budget_hit() {
                        hook_bridge.mark_budget_hit();
                        // From now on fail on every instruction so no `pcall`
                        // can keep the script running.
                        let _ = set_hook_count(lua, 1);
                        Err(mlua::Error::runtime(BUDGET_MSG))
                    } else {
                        Ok(VmState::Continue)
                    }
                },
            )
            .map_err(|e| load_err(&e))?;

        vm.reset_budget(bridge, cfg.instruction_budget);
        let r = chunk.call::<()>(());
        if let Some(e) = vm.check(bridge, r) {
            return Err(match e {
                ScriptError::Runtime(m) => ScriptError::Load(m),
                other => other,
            });
        }
        Ok(vm)
    }

    /// A guard that releases this thread's budget ownership of the state
    /// when dropped (KHZ patch 40, see [`ReleaseOnExit`]).
    ///
    /// # Safety
    ///
    /// The guard must be dropped before `self` (it keeps the raw state
    /// pointer without a borrow, so the caller can still use `&mut` access
    /// to the struct that owns this `Vm`).
    pub(crate) unsafe fn release_on_exit(&self) -> ReleaseOnExit {
        ReleaseOnExit(self.raw)
    }

    /// Starts a fresh budget of `instructions` for the next call into Lua.
    ///
    /// Also re-arms the count hook: its interval goes back to
    /// `bridge.hook_interval` if a budget hit lowered it to every instruction
    /// (the hook in [`Vm::build`], or the patched Lua's `lua_khzcharge` /
    /// `luaE_khzdefer`), so a state kept after a hit (e.g. the old state after
    /// a failed reload whose save hook ran out of budget) does not keep paying
    /// `hook_interval` per instruction; and its countdown restarts, so every
    /// call starts `hook_interval` instructions away from the first hook,
    /// whatever the previous call left over.
    pub(crate) fn reset_budget(&self, bridge: &Bridge, instructions: u32) {
        // SAFETY: `raw` is the live main state of `self.lua`, on which mlua
        // installed the count hook and on which every call into the script
        // runs; no Lua code is running on it here.
        unsafe { rearm_hook(self.raw, bridge.hook_interval) };
        bridge.reset_flags();
        // SAFETY: `raw` is the live main state of `self.lua`.
        unsafe { lua_khzsetbudget(self.raw, i64::from(instructions)) };
    }

    /// The accounted heap in logical (LP64) bytes (KHZ 33): what the cap, the
    /// GC debt and its pacing count, identical on every target. Reads one
    /// field of the state; allocation-free.
    pub(crate) fn used_memory(&self) -> usize {
        // SAFETY: `raw` is the live main state of `self.lua`.
        unsafe { lua_khzmemused(self.raw) }
    }

    /// What is left of the budget set by the last [`Vm::reset_budget`]
    /// (negative once it ran out). Takes the pending KHZ cost (patch 4)
    /// first, like the count hook does; allocation-free.
    pub(crate) fn budget_left(&self) -> i64 {
        // SAFETY: `raw` is the live main state of `self.lua`; spending 0
        // only drains the pending cost into the counter and reads it.
        unsafe { lua_khzspend(self.raw, 0) }
    }

    /// Instructions the count hook still counts down before it fires next
    /// (KHZ 39, `L->hookcount` of the main state). Right after
    /// [`Vm::reset_budget`] it is `bridge.hook_interval`; the instructions run
    /// since the last hook call are the interval minus this. Reads one field;
    /// allocation-free (D45).
    pub(crate) fn hook_left(&self) -> i32 {
        // SAFETY: `raw` is the live main state of `self.lua`; the accessor
        // reads one field and takes no lock.
        unsafe { lua_khzhookleft(self.raw) }
    }

    /// True once the budget of the current call is used up.
    pub(crate) fn exhausted(&self, bridge: &Bridge) -> bool {
        // SAFETY: as above; spending 0 only reads the counter.
        bridge.budget_hit() || unsafe { lua_khzspend(self.raw, 0) } < 0
    }

    /// The fault behind `r`, if any: an error, or a budget or memory abort
    /// recorded even though the call returned (an abort swallowed at the very
    /// end, or a `memabort` error caught by an outer `pcall`).
    pub(crate) fn check<T>(&self, bridge: &Bridge, r: mlua::Result<T>) -> Option<ScriptError> {
        let exhausted = self.exhausted(bridge);
        match r {
            Err(e) => Some(classify(bridge, exhausted, &e)),
            Ok(_) if exhausted => Some(ScriptError::BudgetExceeded),
            Ok(_) if bridge.memory_hit() => Some(ScriptError::MemoryLimit),
            Ok(_) => None,
        }
    }

    fn install(lua: Lua, names: &NameTables, bridge: &Rc<Bridge>) -> mlua::Result<Vm> {
        // SAFETY: only reads the state pointer mlua runs on (the main thread
        // outside callbacks); it stays valid for the life of `lua`.
        let raw = unsafe {
            let mut p: *mut mlua::ffi::lua_State = std::ptr::null_mut();
            lua.exec_raw::<()>((), |state| p = state)?;
            p
        };
        let g = lua.globals();
        for k in [
            "dofile",
            "loadfile",
            "load",
            "loadstring",
            "require",
            "warn",
            "module",
            "collectgarbage",
        ] {
            g.raw_set(k, Value::Nil)?;
        }
        for k in ["io", "os", "debug", "package", "coroutine", "jit", "ffi"] {
            g.raw_set(k, Value::Nil)?;
        }
        g.raw_set(
            "print",
            lua.create_function(|_, _: mlua::MultiValue| Ok(()))?,
        )?;
        let string: Table = g.raw_get("string")?;
        // No bytecode; no binary packing (its per-option loops are not
        // charged, and rules have no use for it).
        for k in ["dump", "pack", "unpack", "packsize"] {
            string.raw_set(k, Value::Nil)?;
        }
        let math: Table = g.raw_get("math")?;
        math.raw_set(
            "randomseed",
            lua.create_function(|_, _: mlua::MultiValue| Ok(()))?,
        )?;

        let api_table = api::build(&lua, bridge)?;
        let name_tables = lua.create_table()?;
        for (field, entries) in names.lua_tables() {
            let t = lua.create_table_with_capacity(0, entries.len())?;
            for (name, id) in entries {
                t.raw_set(name, i64::from(id))?;
            }
            name_tables.raw_set(field, t)?;
        }
        let mem_bridge = Rc::clone(bridge);
        let memabort = lua.create_function(move |_, ()| -> mlua::Result<()> {
            mem_bridge.mark_memory_hit();
            Err(mlua::Error::MemoryError("not enough memory".into()))
        })?;
        lua.load(PRELUDE)
            .set_name("=prelude")
            .set_mode(ChunkMode::Text)
            .call::<()>((
                api_table,
                name_tables,
                memabort,
                api::math_random_fn(&lua, bridge)?,
            ))?;

        let key = |s: &str| lua.create_string(s);
        let keys = Keys {
            on_init: key("on_init")?,
            on_tick: key("on_tick")?,
            on_switch: key("on_switch")?,
            on_save_state: key("on_save_state")?,
            on_restore_state: key("on_restore_state")?,
        };
        Ok(Vm {
            globals: g,
            keys,
            raw,
            lua,
        })
    }

    /// The global function named by `key`, if the script defines one
    /// (`Ok(None)` for nil or a non-function value).
    pub(crate) fn entry(&self, key: &mlua::LuaString) -> mlua::Result<Option<Function>> {
        match self.globals.raw_get::<Value>(key)? {
            Value::Function(f) => Ok(Some(f)),
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;
    use crate::lua::HOOK_INTERVAL;

    const SCRIPT: &str = "n = 0 \
        function spin() n = 0 while true do n = n + 1 end end \
        function pre(k) for i = 1, k do end end \
        function rep() return string.rep('x', 60000) end";

    fn new_vm() -> (Vm, Rc<Bridge>) {
        let bridge = Rc::new(Bridge::new(HOOK_INTERVAL));
        let vm = Vm::build(
            SCRIPT.as_bytes(),
            &NameTables::default(),
            &LuaConfig::default(),
            &bridge,
        )
        .unwrap();
        (vm, bridge)
    }

    /// Calls global `name(arg)` under a fresh `budget`, like a callback.
    fn call(vm: &Vm, bridge: &Bridge, name: &str, arg: i64, budget: u32) -> Option<ScriptError> {
        // Looked up first: mlua's lookup is itself a charged C call.
        let f: Function = vm.globals.get(name).unwrap();
        vm.reset_budget(bridge, budget);
        let r = f.call::<()>(arg);
        vm.check(bridge, r)
    }

    /// Loop iterations `spin` completes under `budget` before the abort.
    fn spins(vm: &Vm, bridge: &Bridge, budget: u32) -> i64 {
        let e = call(vm, bridge, "spin", 0, budget);
        assert_eq!(e, Some(ScriptError::BudgetExceeded));
        vm.globals.get("n").unwrap()
    }

    fn hook_count(vm: &Vm) -> i32 {
        // SAFETY: reads one field of the live main state.
        unsafe { mlua::ffi::lua_gethookcount(vm.raw) }
    }

    /// D25, S9-Q2 (#168 KP-074): a state that is not on mlua's counting
    /// allocator (what mlua's `luaL_newstate` fallback creates when
    /// `lua_newstate` fails) is rejected as a load error before any table
    /// code could run on it.
    #[test]
    fn kp074_state_outside_the_counting_allocator_is_a_load_error() {
        // SAFETY: a fresh state on Lua's own C allocator, as in mlua's
        // fallback; mlua registers itself in it without owning it, and the
        // state is closed below, after the last use of `lua`.
        let raw = unsafe { mlua::ffi::luaL_newstate() };
        assert!(!raw.is_null());
        {
            let lua = unsafe { Lua::get_or_init_from_ptr(raw) };
            assert_eq!(
                ensure_counting_allocator(lua),
                Err(ScriptError::Load(UNCAPPED_STATE_MSG.into()))
            );
            // Nothing could cap it: mlua refuses a limit on it.
            assert!(matches!(
                lua.set_memory_limit(1 << 20),
                Err(mlua::Error::MemoryControlNotAvailable)
            ));
        }
        // SAFETY: `raw` is not used by anything else any more.
        unsafe { mlua::ffi::lua_close(raw) };

        // The normal path passes the same guard and builds a working state.
        let lua = new_state(StdLib::STRING).unwrap();
        assert_eq!(ensure_counting_allocator(&lua), Ok(()));
        assert_eq!(
            lua.load("return string.rep('a', 3)")
                .eval::<String>()
                .unwrap(),
            "aaa"
        );
        let (vm, bridge) = new_vm();
        assert_eq!(call(&vm, &bridge, "pre", 10, 1_000_000), None);
    }

    /// D25, SPEC §3.4 (#168 KP-074, KHZ 33): the cap is the logical one in
    /// the patched Lua and mlua's real-byte limit is the backstop at twice
    /// the cap, for the engine and the default configuration and in the
    /// compile-only syntax check.
    #[test]
    fn kp074_logical_cap_and_real_backstop_at_twice_the_cap() {
        fn limits(lua: &Lua) -> (usize, usize) {
            // Read by writing the same value back (the setters return the
            // previous one).
            let backstop = lua.set_memory_limit(0).unwrap();
            lua.set_memory_limit(backstop).unwrap();
            let mut cap = 0;
            // SAFETY: plain getter/setter pair on the live state.
            unsafe {
                lua.exec_raw::<()>((), |state| {
                    cap = lua_khzsetmemcap(state, 0);
                    lua_khzsetmemcap(state, cap);
                })
                .unwrap();
            }
            (cap, backstop)
        }
        for cfg in [LuaConfig::engine(), LuaConfig::default()] {
            let bridge = Rc::new(Bridge::new(HOOK_INTERVAL));
            let vm = Vm::build(b"x = 1", &NameTables::default(), &cfg, &bridge).unwrap();
            assert_eq!(
                limits(&vm.lua),
                (
                    cfg.memory_limit_bytes,
                    MEMORY_BACKSTOP_FACTOR * cfg.memory_limit_bytes
                )
            );
            assert_eq!(MEMORY_BACKSTOP_FACTOR, 2);
        }
        let lua = new_state(StdLib::NONE).unwrap();
        apply_memory_cap(&lua, LuaConfig::engine().memory_limit_bytes).unwrap();
        assert_eq!(limits(&lua), (2 << 20, 4 << 20));
        // A cap of `usize::MAX` saturates the backstop instead of wrapping.
        apply_memory_cap(&lua, usize::MAX).unwrap();
        assert_eq!(limits(&lua).0, usize::MAX);
    }

    /// SPEC §3.4 (#168 KP-074, KHZ 33): `Vm::used_memory` is the heap the
    /// collector accounts (`LUA_GCCOUNT`/`LUA_GCCOUNTB`, logical bytes), not
    /// mlua's real byte count.
    #[test]
    fn kp074_used_memory_is_the_collectors_logical_count() {
        let (vm, _bridge) = new_vm();
        let mut gc = 0usize;
        // SAFETY: `LUA_GCCOUNT`/`LUA_GCCOUNTB` only read the counters.
        unsafe {
            vm.lua
                .exec_raw::<()>((), |state| {
                    let k = mlua::ffi::lua_gc(state, mlua::ffi::LUA_GCCOUNT, 0);
                    let b = mlua::ffi::lua_gc(state, mlua::ffi::LUA_GCCOUNTB, 0);
                    gc = usize::try_from(k).unwrap() * 1024 + usize::try_from(b).unwrap();
                })
                .unwrap();
        }
        assert_eq!(vm.used_memory(), gc);
        assert!(vm.used_memory() > 0);
    }

    /// D9/D25 (KP-047, SPEC 4.2): the budget a callback gets does not depend
    /// on what earlier callbacks did. Whatever count-hook countdown the
    /// previous call left behind, `spin` gets exactly as far as on a fresh
    /// state, so `reset_budget` must restart the countdown on every call,
    /// not only after a budget hit.
    #[test]
    fn kp047_budget_is_independent_of_the_previous_call() {
        let (fresh, fb) = new_vm();
        let want = spins(&fresh, &fb, 20_000);
        assert!(want > 0);
        for k in [1, 37, 333, 999, 1000, 1001, 12_345] {
            let (vm, bridge) = new_vm();
            assert_eq!(call(&vm, &bridge, "pre", k, 1_000_000), None);
            assert_eq!(hook_count(&vm), HOOK_INTERVAL as i32);
            assert_eq!(spins(&vm, &bridge, 20_000), want, "after pre({k})");
            assert_eq!(call(&vm, &bridge, "pre", k, 1_000_000), None);
            assert_eq!(spins(&vm, &bridge, 20_000), want, "again after pre({k})");
        }
    }

    /// D45 (#169 KP-075, KHZ 39): `hook_left` is the count hook's remaining
    /// countdown and `budget_left` the counter; together they give the
    /// instructions a call ran, including the final partial interval.
    #[test]
    fn d45_hook_left_and_budget_left_count_every_instruction() {
        let (vm, bridge) = new_vm();
        vm.reset_budget(&bridge, 50_000);
        assert_eq!(vm.hook_left(), HOOK_INTERVAL as i32);
        assert_eq!(vm.budget_left(), 50_000);
        let ran = |k: i64| {
            assert_eq!(call(&vm, &bridge, "pre", k, 50_000), None);
            let charged = 50_000 - vm.budget_left();
            assert_eq!(
                charged % i64::from(HOOK_INTERVAL),
                0,
                "only hook calls charged"
            );
            charged + i64::from(HOOK_INTERVAL) - i64::from(vm.hook_left())
        };
        let one = ran(1);
        for k in [2, 998, 999, 1000, 1001, 2500, 40_000] {
            assert_eq!(ran(k), one + k - 1, "pre({k})");
        }
    }

    /// D25 (KP-047): a budget hit lowers the hook interval to every
    /// instruction, through the Rust hook or inside the patched Lua
    /// (`lua_khzcharge` on a C-function call, with no hook call and no
    /// `budget_hit` flag); the next `reset_budget` restores it either way
    /// and the kept state gets its full budget back.
    #[test]
    fn kp047_reset_budget_restores_a_lowered_hook() {
        let (fresh, fb) = new_vm();
        let want = spins(&fresh, &fb, 20_000);

        let (vm, bridge) = new_vm();
        spins(&vm, &bridge, 5_000);
        assert!(bridge.budget_hit(), "the Rust hook raised the abort");
        assert_eq!(hook_count(&vm), 1);
        assert_eq!(spins(&vm, &bridge, 20_000), want);

        let (vm, bridge) = new_vm();
        // Too small for the flat cost of calling string.rep (a C function).
        assert_eq!(
            call(&vm, &bridge, "rep", 0, 10),
            Some(ScriptError::BudgetExceeded)
        );
        assert!(!bridge.budget_hit(), "aborted inside Lua, not by the hook");
        assert_eq!(hook_count(&vm), 1);
        vm.reset_budget(&bridge, 20_000);
        assert_eq!(hook_count(&vm), HOOK_INTERVAL as i32);
        assert_eq!(spins(&vm, &bridge, 20_000), want);
    }
}
