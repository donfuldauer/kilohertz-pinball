//! WebAssembly (wasmtime) backend for table rules (PLAN.md §4 Subphase 4.5,
//! D10, D25). It mirrors the Lua backend ([`crate::lua`]): the same host
//! API, the same validation, the same fault ("tilt") and rollback semantics,
//! and bit-identical command streams for integer-only rules.
//!
//! # Guest ABI
//!
//! A rules module is a core WebAssembly module (binary or WAT text). It may
//! import only functions from the module `"pinball"`, with exactly these
//! signatures (`i32` ids; booleans are `i32` 0/1 and any other value traps):
//!
//! | import | signature |
//! |---|---|
//! | `pulse_coil(coil, ms)` | `(i32, i32)` — `ms` in `0..=65535` |
//! | `hold_coil(coil, on)` | `(i32, i32)` |
//! | `set_magnet(magnet, power)` | `(i32, f32)` — power in `[0, 1]` |
//! | `set_zipper(flipper, closed)` | `(i32, i32)` |
//! | `set_diverter(diverter, on)` | `(i32, i32)` |
//! | `spawn_ball(dispenser, profile)` | `(i32, i32)` |
//! | `set_lamp(lamp, intensity)` | `(i32, f32)` — intensity in `[0, 1]` |
//! | `set_gi_tint(r, g, b, a)` | `(f32, f32, f32, f32)` — each in `[0, 1]` |
//! | `set_score(player, score)` | `(i32, i64)` — player `1..=4` |
//! | `show_scene(scene)` | `(i32)` |
//! | `play_sound(sound, gain)` | `(i32, f32)` — gain finite and `>= 0` |
//! | `persist_set(key, value)` | `(i32, i64)` — key `< 64` |
//! | `persist_get(key) -> i64` | `(i32) -> i64` |
//! | `switch(id) -> i32` | `(i32) -> i32` (0/1) |
//! | `tick() -> i64` | `() -> i64` |
//! | `balls_in_play() -> i32` | `() -> i32` |
//! | `random(m, n) -> i64` | `(i64, i64) -> i64` — uniform in `[m, n]`, `m > n` traps |
//! | `id_of(kind, ptr, len) -> i32` | `(i32, i32, i32) -> i32` |
//!
//! `random` is Lua's `pinball.random(m, n)`: the same host PCG and the same
//! draw sequence. `id_of` looks up the UTF-8 name at `[ptr, ptr + len)` in
//! guest memory in table `kind` (0 sw, 1 coil, 2 lamp, 3 magnet, 4 diverter,
//! 5 flipper, 6 dispenser, 7 profile, 8 sound, 9 scene, 10 persist_key) and
//! returns its id or −1; a kind outside `0..=10` or an out-of-bounds name
//! traps. `id_of` costs one fuel unit per name byte plus one, never
//! allocates, and is the only import usable outside the three callbacks.
//!
//! Required exports: `on_init: () -> ()`, `on_tick: () -> ()`,
//! `on_switch_edge: (id: i32, closed: i32) -> ()` and `memory`. The entry
//! points must be functions the module defines: re-exporting an imported
//! host function under one of these names is rejected. Optional
//! exports (hot-swap state, see below): `save_state: () -> i64`,
//! `restore_state: (ptr: i32, len: i32) -> ()`, `alloc_state: (len: i32) -> i32`.
//! A missing required export, an export of the wrong type, or any other
//! import (WASI, unknown names, memories, tables, globals, wrong signatures)
//! is rejected with [`ScriptError::Load`] when the module is loaded.
//!
//! # Sandbox
//!
//! * No WASI and no other host access than the imports above.
//! * Memory cap ([`WasmConfig::memory_limit_bytes`]): a module whose declared
//!   initial memory exceeds the cap is rejected at load
//!   ([`ScriptError::MemoryLimit`]). At run time `memory.grow` past the cap
//!   **returns −1 to the guest** (it does not trap); the memory never exceeds
//!   the cap. Tables are limited to [`MAX_TABLES`] tables of at most
//!   [`MAX_TABLE_ELEMENTS`] elements; one memory, one instance per store.
//! * Fuel metering is the per-callback budget
//!   ([`WasmConfig::fuel_per_callback`]): about one unit per Wasm operator,
//!   and bulk operations are charged by size on top of that, one unit per
//!   byte (`memory.fill`, `memory.copy`, `memory.init`), per element
//!   (`table.fill`, `table.copy`, `table.init`, `table.grow`) or per page
//!   (`memory.grow`). A bulk operation's size-proportional fuel is charged
//!   when it completes, so one operation can overshoot the budget by at most
//!   its own size (bounded by the memory cap and the table limits) before
//!   the callback traps. The start function, `on_init` and every state
//!   hook start with a fresh budget. The `on_switch_edge` calls and the
//!   `on_tick` of one sim tick (the same [`pin_core::HostView::tick`]) also
//!   share the per-tick allowance of [`crate::budget::TICK_BUDGET_UNITS`]
//!   fuel (D45, SPEC §3.4): each runs with the smaller of its own budget and
//!   what is left this tick, and the fuel it used (host-side charges such as
//!   `id_of` included; a callback that runs out uses all it was given) is
//!   subtracted. The allowance refills when `HostView::tick` changes and
//!   after a successful swap. Exhausting the budget traps, and a callback
//!   that finds nothing left this tick is not called; both are
//!   [`ScriptError::BudgetExceeded`]. Instantiation is platform-independent
//!   (D9): data and element segments are always copied by wasmtime's
//!   metered start-up code (copy-on-write memory images, which only some
//!   hosts support, are off), and exactly that cost
//!   ([`Usage::init_fuel`]) is added on top of the start function's budget,
//!   so segments never decide whether a module loads.
//! * Compile cost (D25). Before anything is compiled, the module is
//!   validated by wasmparser under exactly the enabled proposals and checked
//!   against limits chosen so that **any module that passes compiles in
//!   under 1 s and 256 MB** (release; the worst accepted modules take
//!   ≈ 0.4 s, see `tests/wasm_compile_cost.rs` and the per-operator sweep
//!   `tests/wasm_operator_sweep.rs`). Size: [`MAX_MODULE_BYTES`] of binary
//!   ([`MAX_WAT_BYTES`] of WAT text). Counts: [`MAX_FUNCTIONS`] functions,
//!   [`MAX_FUNCTION_BODY_BYTES`] per body, [`MAX_TYPES`] types of at most
//!   [`MAX_PARAMS`] params and [`MAX_RESULTS`] results, [`MAX_IMPORTS`]
//!   imports, [`MAX_EXPORTS`] exports, [`MAX_GLOBALS`] globals,
//!   [`MAX_TOTAL_TABLE_ELEMENTS`] initial table elements, [`MAX_SEGMENTS`]
//!   data and element segments, [`MAX_ELEMENT_ITEMS`] element items. Per
//!   function: [`MAX_LOCALS_PER_FUNCTION`] locals ([`MAX_TOTAL_LOCALS`] in
//!   all), [`MAX_OPERATORS_PER_FUNCTION`] operators ([`MAX_OPERATORS`] in
//!   all), [`MAX_NESTING`] nested blocks of which [`MAX_LOOP_NESTING`]
//!   loops ([`MAX_BLOCKS`] blocks/loops/ifs in all),
//!   [`MAX_BR_TABLE_TARGETS`] targets per `br_table` and
//!   [`MAX_BR_TABLE_TARGETS_PER_FUNCTION`] per function. Every operator has
//!   a cost class ([`op_cost`]: a weight and the blocks Cranelift expands it
//!   into; an unlisted operator is [`MOST_EXPENSIVE`]); Cranelift's cost is
//!   not linear, so five module-wide budgets bound what drives it:
//!   [`MAX_OPERATOR_COST`] (Σ weights), [`MAX_MERGE_WORK`] (live values ×
//!   edges), [`MAX_BRANCH_WORK`] (edges² per function),
//!   [`MAX_PRESSURE_WORK`] (live values × weights) and [`MAX_LOOP_WORK`]
//!   (weights inside loops² per function), where live values are params,
//!   locals and the deepest operand stack. Anything above a limit is
//!   [`ScriptError::Load`] naming the limit.
//! * Stack: Wasm code may use at most [`MAX_WASM_STACK_BYTES`] of the
//!   calling thread's stack; deeper recursion traps (a fault, like any other
//!   trap). The thread that calls the backend (the sim thread) must have at
//!   least [`MIN_HOST_STACK_BYTES`] of stack.
//! * Proposals: Wasm 1.0 plus mutable globals, sign extension, saturating
//!   float-to-int, multi-value, bulk memory and reference types (what rustc's
//!   `wasm32` target emits). SIMD, relaxed SIMD, tail calls, extended
//!   constant expressions, threads/shared memory, memory64, multi-memory,
//!   GC, exceptions, stack switching, wide arithmetic, custom page sizes and
//!   the component model are off.
//! * Determinism: NaN canonicalisation on (and relaxed SIMD deterministic if
//!   it were on). All Wasm
//!   execution is therefore a pure function of the module, the host inputs
//!   and the host PCG.
//!
//! # Faults ("tilt")
//!
//! A trap (including fuel exhaustion and argument validation failures in the
//! imports) aborts the callback, and the commands it queued are dropped
//! (all-or-nothing; holds it dropped count as held so they get released).
//! The backend then queues `(coil, false)` for every coil the script holds
//! (continuing on later callbacks if the queue is full, also after a
//! successful reload clears the fault), stops calling the
//! guest and stays faulted until a successful reload — exactly like the Lua
//! backend.
//!
//! # Hot swap
//!
//! [`WasmScriptBackend::prepare`] compiles and validates a module on any
//! thread (the I/O worker); [`WasmScriptBackend::apply_prepared`]
//! instantiates it at a tick boundary on the sim thread:
//!
//! 1. The new module is instantiated (its start function runs under a fresh
//!    budget; it cannot use the context imports).
//! 2. If the old instance is not faulted and exports `save_state`, it is
//!    called; its `i64` result packs `(ptr << 32) | len` of a byte blob in the
//!    old guest memory. A blob longer than [`MAX_STATE_BYTES`], out of
//!    bounds, or a trapping `save_state` means "no state to carry".
//! 3. If there is a blob and the new module exports `restore_state`: an
//!    empty blob calls `restore_state(0, 0)`; otherwise the host calls the new
//!    `alloc_state(len) -> ptr`, copies the blob to `[ptr, ptr + len)` of the
//!    new memory and calls `restore_state(ptr, len)`. Without `alloc_state` a
//!    non-empty blob is not delivered (and `restore_state` is not called). A
//!    trap in `alloc_state`/`restore_state` or an out-of-bounds `ptr` fails
//!    the swap.
//! 4. On any error the old instance keeps running and the error is
//!    returned. Because `save_state` runs on the old instance and may change
//!    it, the host first copies what it can put back (linear memory and
//!    exported mutable globals) and restores that copy when step 3 fails;
//!    memory grown by `save_state` stays allocated (zeroed), and
//!    non-exported globals and tables are not covered; on success the faulted state is cleared (fault count, last
//!    error, overflow count and held-coil tracking carry over). `on_init` is
//!    not called again.
//!
//! # Allocation
//!
//! The callback paths (`on_tick`, `on_switch_edge`, `on_init`) do not
//! allocate on the host side: entry points are pre-resolved `TypedFunc`s,
//! the context is passed through raw pointers in the store data, name
//! lookups are binary searches over guest memory, and only error paths
//! (which fault the script) format messages. Verified by `tests/wasm_alloc.rs`.
//!
//! # Features
//!
//! The backend itself ([`WasmScriptBackend`], [`PreparedModule`]) is built
//! with the `wasmtime` feature (default). [`WasmConfig`], the limits above
//! and the pre-compile scan ([`check_limits`], [`op_cost`], [`Usage`]) are
//! engine-neutral and built with every feature set (#164 KP-070,
//! REQ-WEB-001); without `wasmtime` the scan accepts binary modules only
//! (WAT text needs the `wat` crate, part of that feature).

#[cfg(feature = "wasmtime")]
mod host;
mod limits;

/// The Wasm backend's limits, defined in [`crate::config`] (built with
/// every feature set).
pub use crate::config::WasmConfig;
pub use limits::*;

use pin_core::ScriptError;
use std::fmt;
#[cfg(feature = "wasmtime")]
use {
    crate::NameTables,
    crate::budget::TickBudget,
    host::{HostState, IdTables, V},
    pin_core::ids::SwitchId,
    pin_core::{HostCommandQueue, HostCtx, SwitchEdge, TableScriptBackend},
    std::sync::{Arc, OnceLock},
    wasmtime::{
        Config, Engine, ExternType, Global, Linker, Memory, Module, Mutability, Store,
        StoreLimitsBuilder, Trap, TypedFunc, Val, ValType,
    },
};

/// Largest blob `save_state` may hand over, bytes.
pub const MAX_STATE_BYTES: usize = 64 * 1024;

/// Most tables a module may define.
pub const MAX_TABLES: usize = 4;

/// Most elements of one table (initial size and growth).
pub const MAX_TABLE_ELEMENTS: usize = 65_536;

/// Stack Wasm code may use before it traps, bytes.
pub const MAX_WASM_STACK_BYTES: usize = 256 * 1024;

/// Smallest stack the thread calling a [`WasmScriptBackend`] must have,
/// bytes (Wasm frames up to [`MAX_WASM_STACK_BYTES`] plus the host frames of
/// the sim loop, the backend and wasmtime's trap handling).
pub const MIN_HOST_STACK_BYTES: usize = 2 * 1024 * 1024;

/// Bytes per Wasm page.
#[cfg(feature = "wasmtime")]
const PAGE: u64 = 65_536;

/// The process-wide engine (one `Config` for every backend, so modules
/// compiled on any thread can be instantiated by any backend).
#[cfg(feature = "wasmtime")]
fn engine() -> Result<&'static Engine, ScriptError> {
    static ENGINE: OnceLock<Result<Engine, String>> = OnceLock::new();
    ENGINE
        .get_or_init(|| {
            let mut c = Config::new();
            c.consume_fuel(true)
                .cranelift_nan_canonicalization(true)
                .wasm_threads(false)
                .shared_memory(false)
                .wasm_relaxed_simd(false)
                .relaxed_simd_deterministic(true)
                .wasm_multi_memory(false)
                .wasm_memory64(false)
                .wasm_gc(false)
                .wasm_function_references(false)
                .wasm_exceptions(false)
                .wasm_stack_switching(false)
                .wasm_component_model(false)
                .wasm_custom_page_sizes(false)
                .wasm_wide_arithmetic(false)
                .parallel_compilation(false)
                // Copy-on-write memory images exist only on some hosts
                // (Linux memfd); elsewhere wasmtime copies data segments in
                // its start-up code, which charges fuel. Off everywhere, so
                // instantiation does the same metered work on every
                // platform (D9; see `Usage::init_fuel`).
                .memory_init_cow(false)
                .max_wasm_stack(MAX_WASM_STACK_BYTES)
                // Proposals rules code does not need (see `limits::FEATURES`).
                .wasm_simd(false)
                .wasm_tail_call(false)
                .wasm_extended_const(false);
            Engine::new(&c).map_err(|e| format!("{e:#}"))
        })
        .as_ref()
        .map_err(|e| ScriptError::Load(format!("wasm engine unavailable: {e}")))
}

/// The process-wide linker holding the `pinball` imports.
#[cfg(feature = "wasmtime")]
fn linker() -> Result<&'static Linker<HostState>, ScriptError> {
    static LINKER: OnceLock<Result<Linker<HostState>, String>> = OnceLock::new();
    let engine = engine()?;
    LINKER
        .get_or_init(|| {
            let mut l = Linker::new(engine);
            host::define(&mut l)
                .map(|()| l)
                .map_err(|e| format!("{e:#}"))
        })
        .as_ref()
        .map_err(|e| ScriptError::Load(format!("wasm linker: {e}")))
}

fn load(msg: impl fmt::Display) -> ScriptError {
    ScriptError::Load(msg.to_string())
}

#[cfg(feature = "wasmtime")]
fn val(v: &ValType) -> Option<V> {
    match v {
        ValType::I32 => Some(V::I32),
        ValType::I64 => Some(V::I64),
        ValType::F32 => Some(V::F32),
        _ => None,
    }
}

/// True if the extern is a function with exactly `params -> results`.
#[cfg(feature = "wasmtime")]
fn func_is(ty: &ExternType, params: &[V], results: &[V]) -> bool {
    let ExternType::Func(f) = ty else {
        return false;
    };
    f.params()
        .map(|p| val(&p))
        .eq(params.iter().copied().map(Some))
        && f.results()
            .map(|r| val(&r))
            .eq(results.iter().copied().map(Some))
}

/// Names of the exported functions the host calls (entry points, then the
/// optional state hooks), in [`EXPORTS`] order. Engine-neutral: the
/// pre-compile scan refuses re-exported host functions under these names.
const EXPORT_NAMES: [&str; 6] = [
    "on_init",
    "on_tick",
    "on_switch_edge",
    "save_state",
    "restore_state",
    "alloc_state",
];

/// Exported functions: `(name, required, params, results)`.
#[cfg(feature = "wasmtime")]
const EXPORTS: &[(&str, bool, &[V], &[V])] = &[
    (EXPORT_NAMES[0], true, &[], &[]),
    (EXPORT_NAMES[1], true, &[], &[]),
    (EXPORT_NAMES[2], true, &[V::I32, V::I32], &[]),
    (EXPORT_NAMES[3], false, &[], &[V::I64]),
    (EXPORT_NAMES[4], false, &[V::I32, V::I32], &[]),
    (EXPORT_NAMES[5], false, &[V::I32], &[V::I32]),
];

/// Static checks against `cfg`: declared memory and table sizes.
#[cfg(feature = "wasmtime")]
fn check_resources(module: &Module, cfg: &WasmConfig) -> Result<(), ScriptError> {
    let r = module.resources_required();
    if let Some(pages) = r.max_initial_memory_size {
        let bytes = pages.saturating_mul(PAGE);
        if bytes > cfg.memory_limit_bytes as u64 {
            return Err(ScriptError::MemoryLimit);
        }
    }
    if r.num_tables as usize > MAX_TABLES {
        return Err(load(format_args!(
            "module defines {} tables (at most {MAX_TABLES})",
            r.num_tables
        )));
    }
    if r.max_initial_table_size.unwrap_or(0) > MAX_TABLE_ELEMENTS as u64 {
        return Err(load(format_args!(
            "a table starts with more than {MAX_TABLE_ELEMENTS} elements"
        )));
    }
    Ok(())
}

/// A module compiled and validated by [`WasmScriptBackend::prepare`], ready
/// to be instantiated by [`WasmScriptBackend::apply_prepared`]. `Send`, so it
/// can travel from the I/O worker to the sim thread.
#[cfg(feature = "wasmtime")]
#[derive(Clone)]
pub struct PreparedModule {
    module: Module,
    /// Fuel wasmtime's instance initialisation charges before the start
    /// function (see [`limits::Usage::init_fuel`]).
    init_fuel: u64,
}

#[cfg(feature = "wasmtime")]
impl fmt::Debug for PreparedModule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PreparedModule").finish_non_exhaustive()
    }
}

/// One live instance and its pre-resolved entry points.
#[cfg(feature = "wasmtime")]
struct Live {
    store: Store<HostState>,
    memory: Memory,
    on_init: TypedFunc<(), ()>,
    on_tick: TypedFunc<(), ()>,
    on_switch: TypedFunc<(i32, i32), ()>,
    save_state: Option<TypedFunc<(), i64>>,
    restore_state: Option<TypedFunc<(i32, i32), ()>>,
    alloc_state: Option<TypedFunc<i32, i32>>,
    /// Exported mutable globals, captured with memory by [`Live::snapshot`].
    globals: Vec<Global>,
}

/// The parts of an instance the host can put back after a failed swap.
#[cfg(feature = "wasmtime")]
struct Snapshot {
    memory: Vec<u8>,
    globals: Vec<Val>,
}

/// Maps a guest-call error to the fault it causes.
#[cfg(feature = "wasmtime")]
fn classify(e: &wasmtime::Error) -> ScriptError {
    match e.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel) => ScriptError::BudgetExceeded,
        Some(t) => ScriptError::Runtime(t.to_string()),
        None => ScriptError::Runtime(e.root_cause().to_string()),
    }
}

#[cfg(feature = "wasmtime")]
impl Live {
    /// Instantiates `m` (running its start function under a fresh budget).
    fn new(
        m: &PreparedModule,
        names: &Arc<IdTables>,
        cfg: &WasmConfig,
    ) -> Result<Self, ScriptError> {
        check_resources(&m.module, cfg)?;
        let limits = StoreLimitsBuilder::new()
            .memory_size(cfg.memory_limit_bytes)
            .table_elements(MAX_TABLE_ELEMENTS)
            .tables(MAX_TABLES)
            .memories(1)
            .instances(1)
            .trap_on_grow_failure(false)
            .build();
        let mut store = Store::new(engine()?, HostState::new(Arc::clone(names), limits));
        store.limiter(|s| &mut s.limits);
        // Data and element segment initialisation runs as metered code
        // before the start function; it is paid for on top of the start
        // function's budget so loading never depends on it.
        store
            .set_fuel(cfg.fuel_per_callback.saturating_add(m.init_fuel))
            .map_err(load)?;
        let instance =
            linker()?
                .instantiate(&mut store, &m.module)
                .map_err(|e| match classify(&e) {
                    ScriptError::Runtime(msg) => ScriptError::Load(msg),
                    other => other,
                })?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or_else(|| load("module exports no memory named \"memory\""))?;
        store.data_mut().memory = Some(memory);
        let mut req = |name: &str| {
            instance
                .get_func(&mut store, name)
                .ok_or_else(|| load(format_args!("missing export {name}")))
        };
        let (init, tick, switch) = (req("on_init")?, req("on_tick")?, req("on_switch_edge")?);
        let typed = |e: wasmtime::Error| load(format_args!("{e:#}"));
        let on_init = init.typed(&store).map_err(typed)?;
        let on_tick = tick.typed(&store).map_err(typed)?;
        let on_switch = switch.typed(&store).map_err(typed)?;
        let save_state = instance.get_typed_func(&mut store, "save_state").ok();
        let restore_state = instance.get_typed_func(&mut store, "restore_state").ok();
        let alloc_state = instance.get_typed_func(&mut store, "alloc_state").ok();
        let exported: Vec<Global> = instance
            .exports(&mut store)
            .filter_map(wasmtime::Export::into_global)
            .collect();
        let globals = exported
            .into_iter()
            .filter(|g| g.ty(&store).mutability() == Mutability::Var)
            .collect();
        Ok(Self {
            store,
            memory,
            on_init,
            on_tick,
            on_switch,
            save_state,
            restore_state,
            alloc_state,
            globals,
        })
    }

    /// Copies linear memory and the exported mutable globals.
    fn snapshot(&mut self) -> Snapshot {
        Snapshot {
            memory: self.memory.data(&self.store).to_vec(),
            globals: self
                .globals
                .iter()
                .map(|g| g.get(&mut self.store))
                .collect(),
        }
    }

    /// Puts `s` back. Memory cannot shrink: bytes grown since are zeroed,
    /// as they were when the memory grew.
    fn roll_back(&mut self, s: Snapshot) {
        let data = self.memory.data_mut(&mut self.store);
        let (head, tail) = data.split_at_mut(s.memory.len());
        head.copy_from_slice(&s.memory);
        tail.fill(0);
        for (g, v) in self.globals.iter().zip(s.globals) {
            // Same global and type as captured, so this cannot fail.
            let _ = g.set(&mut self.store, v);
        }
    }

    /// Calls the `save_state` hook and copies its blob out (see module docs).
    fn save(&mut self, fuel: u64) -> Option<Vec<u8>> {
        let f = self.save_state.clone()?;
        self.store.data_mut().leave();
        self.store.set_fuel(fuel).ok()?;
        let packed = f.call(&mut self.store, ()).ok()? as u64;
        let (ptr, len) = ((packed >> 32) as usize, (packed & 0xFFFF_FFFF) as usize);
        if len > MAX_STATE_BYTES {
            return None;
        }
        let data = self.memory.data(&self.store);
        data.get(ptr..ptr.checked_add(len)?).map(<[u8]>::to_vec)
    }

    /// Hands `blob` to the `restore_state` hook (see module docs).
    fn restore(&mut self, blob: &[u8], fuel: u64) -> Result<(), ScriptError> {
        let Some(restore) = self.restore_state.clone() else {
            return Ok(());
        };
        let fail = |e: wasmtime::Error| classify(&e);
        self.store.data_mut().leave();
        // `blob.len()` ≤ MAX_STATE_BYTES, so it fits an i32.
        let len = blob.len() as i32;
        let ptr = if blob.is_empty() {
            0
        } else {
            let Some(alloc) = self.alloc_state.clone() else {
                return Ok(());
            };
            self.store.set_fuel(fuel).map_err(load)?;
            let p = alloc.call(&mut self.store, len).map_err(fail)?;
            let start = p as u32 as usize;
            let data = self.memory.data_mut(&mut self.store);
            let dst = start
                .checked_add(blob.len())
                .and_then(|end| data.get_mut(start..end))
                .ok_or_else(|| {
                    ScriptError::Runtime(format!(
                        "alloc_state({len}) returned {start}, outside guest memory"
                    ))
                })?;
            dst.copy_from_slice(blob);
            p
        };
        self.store.set_fuel(fuel).map_err(load)?;
        restore.call(&mut self.store, (ptr, len)).map_err(fail)
    }
}

/// Lengths of every command list at the start of a callback, so a faulting
/// callback's commands can be dropped (allocation-free).
#[cfg(feature = "wasmtime")]
struct QueueMark {
    lens: [usize; 11],
    gi_tint: Option<[f32; 4]>,
    overflow: u32,
}

#[cfg(feature = "wasmtime")]
impl QueueMark {
    fn new(q: &HostCommandQueue, overflow: u32) -> Self {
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
            overflow,
        }
    }

    /// Drops what the callback queued. Every coil named by a dropped hold
    /// command is marked held, so the tilt release that follows emits
    /// `(coil, false)` for it (as in the Lua backend).
    fn rollback(&self, q: &mut HostCommandQueue, book: &mut host::Book) {
        let l = &self.lens;
        for &(coil, _) in &q.coil_holds[l[1].min(q.coil_holds.len())..] {
            book.set_held(coil, true);
        }
        book.overflow = self.overflow;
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

/// Which guest entry point to call.
#[cfg(feature = "wasmtime")]
#[derive(Copy, Clone)]
enum Entry {
    Init,
    Tick,
    Switch(i32, i32),
}

/// The WebAssembly [`TableScriptBackend`]. See the module docs.
#[cfg(feature = "wasmtime")]
pub struct WasmScriptBackend {
    live: Live,
    names: Arc<IdTables>,
    cfg: WasmConfig,
    /// The per-tick fuel allowance shared by a tick's callbacks (D45).
    tick_budget: TickBudget,
    faulted: bool,
    fault_count: u32,
    last_error: Option<ScriptError>,
}

#[cfg(feature = "wasmtime")]
impl fmt::Debug for WasmScriptBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WasmScriptBackend")
            .field("cfg", &self.cfg)
            .field("faulted", &self.faulted)
            .field("fault_count", &self.fault_count)
            .field("overflow_count", &self.overflow_count())
            .field("tick_budget_left", &self.tick_budget.left())
            .field("last_error", &self.last_error)
            .finish_non_exhaustive()
    }
}

#[cfg(feature = "wasmtime")]
impl WasmScriptBackend {
    /// Compiles, validates and instantiates `module` (binary Wasm or WAT
    /// text). The start function, if any, runs under a fresh fuel budget; no
    /// callback is called yet.
    ///
    /// Errors: `Load` for invalid bytes, a module above the size limits,
    /// unknown or mistyped imports,
    /// missing or mistyped exports, too many/too large tables and a trapping
    /// start function; `MemoryLimit` for a declared initial memory above the
    /// cap; `BudgetExceeded` when the start function runs out of fuel.
    pub fn new(module: &[u8], names: &NameTables, cfg: WasmConfig) -> Result<Self, ScriptError> {
        let prepared = Self::prepare(module, cfg)?;
        let names = Arc::new(IdTables::new(names));
        let live = Live::new(&prepared, &names, &cfg)?;
        Ok(Self {
            live,
            names,
            cfg,
            tick_budget: TickBudget::new(),
            faulted: false,
            fault_count: 0,
            last_error: None,
        })
    }

    /// Checks the size limits, then compiles and validates `bytes`
    /// (imports, exports, declared sizes against `cfg`) without
    /// instantiating it. May run on any thread.
    pub fn prepare(bytes: &[u8], cfg: WasmConfig) -> Result<PreparedModule, ScriptError> {
        let engine = engine()?;
        let (bin, usage) = precheck(bytes)?;
        let module = Module::from_binary(engine, &bin).map_err(|e| load(format_args!("{e:#}")))?;
        for imp in module.imports() {
            let ok = imp.module() == host::MODULE
                && host::IMPORTS
                    .iter()
                    .any(|(n, p, r)| *n == imp.name() && func_is(&imp.ty(), p, r));
            if !ok {
                return Err(load(format_args!(
                    "unsupported import {}::{} (only the pinball API is available)",
                    imp.module(),
                    imp.name()
                )));
            }
        }
        for (name, required, params, results) in EXPORTS {
            match module.get_export(name) {
                None if *required => return Err(load(format_args!("missing export {name}"))),
                None => {}
                Some(ty) if func_is(&ty, params, results) => {}
                Some(_) => return Err(load(format_args!("export {name} has the wrong type"))),
            }
        }
        match module.get_export("memory") {
            Some(ExternType::Memory(_)) => {}
            Some(_) => return Err(load("export memory is not a memory")),
            None => return Err(load("missing export memory")),
        }
        check_resources(&module, &cfg)?;
        Ok(PreparedModule {
            module,
            init_fuel: usage.init_fuel,
        })
    }

    /// Swaps in a prepared module at a tick boundary, carrying state through
    /// `save_state` / `restore_state` (see the module docs). On error the
    /// running instance keeps running, with what `save_state` may have
    /// changed in its memory and exported globals put back.
    pub fn apply_prepared(&mut self, m: PreparedModule) -> Result<(), ScriptError> {
        let mut new = Live::new(&m, &self.names, &self.cfg)?;
        let fuel = self.cfg.fuel_per_callback;
        let mut snapshot = None;
        let state = if self.faulted {
            None
        } else {
            // Only a `restore_state` on the new side can fail the swap after
            // the old `save_state` has run.
            if self.live.save_state.is_some() && new.restore_state.is_some() {
                snapshot = Some(self.live.snapshot());
            }
            self.live.save(fuel)
        };
        if let Some(blob) = state
            && let Err(e) = new.restore(&blob, fuel)
        {
            if let Some(s) = snapshot {
                self.live.roll_back(s);
            }
            return Err(e);
        }
        new.store.data_mut().book = self.live.store.data().book.clone();
        self.live = new;
        self.faulted = false;
        // The new instance starts with a full allowance, also when the swap
        // happens inside a tick whose allowance the old one used up (D45).
        self.tick_budget = TickBudget::new();
        Ok(())
    }

    /// True while the script is in the tilt state.
    pub fn is_faulted(&self) -> bool {
        self.faulted
    }

    /// Number of faults since construction.
    pub fn fault_count(&self) -> u32 {
        self.fault_count
    }

    /// Commands dropped because their queue was full, since construction.
    pub fn overflow_count(&self) -> u32 {
        self.live.store.data().book.overflow
    }

    /// The error behind the most recent fault, if any.
    pub fn last_error(&self) -> Option<&ScriptError> {
        self.last_error.as_ref()
    }

    /// The configuration this backend runs with.
    pub fn config(&self) -> WasmConfig {
        self.cfg
    }

    /// Bytes of guest linear memory currently allocated.
    pub fn memory_size(&self) -> usize {
        self.live.memory.data_size(&self.live.store)
    }

    fn run(&mut self, entry: Entry, ctx: &mut HostCtx) {
        let live = &mut self.live;
        // Tilt releases still owed from a fault keep draining even after a
        // reload has cleared `faulted`; they go ahead of the callback's own
        // commands and outside its rollback mark.
        let book = &mut live.store.data_mut().book;
        if book.releases_pending() {
            book.drain_releases(ctx.cmd);
        }
        if self.faulted {
            return;
        }
        // D45: `on_switch_edge` and `on_tick` share the tick's allowance;
        // `on_init` is not counted.
        let counted = !matches!(entry, Entry::Init);
        let mut fuel = self.cfg.fuel_per_callback;
        if counted {
            self.tick_budget.begin_tick(ctx.view.tick);
            if self.tick_budget.is_exhausted() {
                // Nothing left this tick: a budget fault without calling the
                // guest (it queued nothing, so there is nothing to drop).
                live.store.data_mut().book.release_holds(ctx.cmd);
                self.faulted = true;
                self.fault_count = self.fault_count.saturating_add(1);
                self.last_error = Some(ScriptError::BudgetExceeded);
                return;
            }
            fuel = self.tick_budget.grant(fuel);
        }
        let mark = QueueMark::new(ctx.cmd, live.store.data().book.overflow);
        let mut used = 0;
        let r = live.store.set_fuel(fuel).and_then(|()| {
            live.store.data_mut().enter(ctx);
            let r = match entry {
                Entry::Init => live.on_init.call(&mut live.store, ()),
                Entry::Tick => live.on_tick.call(&mut live.store, ()),
                Entry::Switch(id, closed) => live.on_switch.call(&mut live.store, (id, closed)),
            };
            // The exact fuel the call used, read before the store is touched
            // again (host-side charges are already deducted from it; a call
            // that ran out used its whole grant).
            used = fuel.saturating_sub(live.store.get_fuel().unwrap_or(0));
            live.store.data_mut().leave();
            r
        });
        if counted {
            self.tick_budget.consume(used);
        }
        if let Err(e) = r {
            let book = &mut live.store.data_mut().book;
            mark.rollback(ctx.cmd, book);
            book.release_holds(ctx.cmd);
            self.faulted = true;
            self.fault_count = self.fault_count.saturating_add(1);
            self.last_error = Some(classify(&e));
        }
    }
}

#[cfg(feature = "wasmtime")]
impl TableScriptBackend for WasmScriptBackend {
    fn on_init(&mut self, ctx: &mut HostCtx) {
        self.run(Entry::Init, ctx);
    }

    fn on_tick(&mut self, ctx: &mut HostCtx) {
        self.run(Entry::Tick, ctx);
    }

    fn on_switch_edge(&mut self, switch: SwitchId, edge: SwitchEdge, ctx: &mut HostCtx) {
        let closed = i32::from(edge == SwitchEdge::Closed);
        self.run(Entry::Switch(i32::from(switch.0), closed), ctx);
    }

    /// `prepare` + `apply_prepared` inline (developer-only path; may
    /// allocate and overrun the tick, PLAN.md §2.3 rule 4).
    fn apply_reload(&mut self, source: &[u8]) -> Result<(), ScriptError> {
        let m = Self::prepare(source, self.cfg)?;
        self.apply_prepared(m)
    }
}

#[cfg(all(test, feature = "wasmtime"))]
mod tests {
    use super::*;
    use pin_core::{HostView, Pcg32, SeedableRng};

    const BASE: &str = r#"(module
      (import "pinball" "hold_coil" (func $hold (param i32 i32)))
      (import "pinball" "pulse_coil" (func $pulse (param i32 i32)))
      (memory (export "memory") 1)
      (global $n (mut i32) (i32.const 0))
      (func (export "on_init"))
      (func (export "on_tick")
        (global.set $n (i32.add (global.get $n) (i32.const 1)))
        (call $hold (i32.const 3) (i32.const 1))
        (if (i32.eq (global.get $n) (i32.const 2)) (then unreachable)))
      (func (export "on_switch_edge") (param i32 i32)
        (call $pulse (local.get 0) (local.get 1))))"#;

    fn tick(b: &mut WasmScriptBackend) -> HostCommandQueue {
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
    fn configs() {
        let d = WasmConfig::default();
        assert_eq!(d.memory_limit_bytes, 16 << 20);
        assert_eq!(d.fuel_per_callback, 1_000_000);
        let e = WasmConfig::engine();
        assert_eq!(e.memory_limit_bytes, 2 << 20);
        assert_eq!(e.fuel_per_callback, 100_000);
    }

    #[test]
    fn fault_releases_holds_and_stops_calls() {
        let mut b = WasmScriptBackend::new(
            BASE.as_bytes(),
            &NameTables::default(),
            WasmConfig::default(),
        )
        .unwrap();
        assert_eq!(b.memory_size(), 65_536);
        assert!(format!("{b:?}").contains("WasmScriptBackend"));
        assert_eq!(
            tick(&mut b).coil_holds.as_slice(),
            &[(pin_core::CoilId(3), true)]
        );
        let q = tick(&mut b);
        assert!(b.is_faulted());
        assert_eq!(q.coil_holds.as_slice(), &[(pin_core::CoilId(3), false)]);
        assert!(
            matches!(b.last_error(), Some(ScriptError::Runtime(m)) if m.contains("unreachable"))
        );
        assert!(tick(&mut b).is_empty());
        assert_eq!(b.fault_count(), 1);
        b.apply_reload(BASE.as_bytes()).unwrap();
        assert!(!b.is_faulted());
        assert_eq!(tick(&mut b).coil_holds.len(), 1);
        assert!(
            format!(
                "{:?}",
                WasmScriptBackend::prepare(BASE.as_bytes(), b.config()).unwrap()
            )
            .contains("PreparedModule")
        );
    }

    /// Fuel left after instantiating `wat` with `fuel`: what wasmtime's
    /// start-up code left for the start function.
    fn start_budget(wat: &str, fuel: u64) -> Result<u64, ScriptError> {
        let cfg = WasmConfig {
            memory_limit_bytes: 16 << 20,
            fuel_per_callback: fuel,
        };
        let m = WasmScriptBackend::prepare(wat.as_bytes(), cfg)?;
        let names = Arc::new(IdTables::new(&NameTables::default()));
        let live = Live::new(&m, &names, &cfg)?;
        live.store.get_fuel().map_err(load)
    }

    /// D9 (macOS CI regression): segment initialisation is metered code on
    /// every host (no copy-on-write images) and is paid for on top of the
    /// budget, exactly, so the start function always gets
    /// `fuel_per_callback` and loading never depends on the platform. With
    /// copy-on-write images on, Linux skips the metered copy (this test then
    /// sees a surplus); macOS/Windows ran it out of the start budget and a
    /// module with data at both ends of a page failed to load with a small
    /// budget ("script instruction budget exceeded").
    #[test]
    fn segment_initialisation_does_not_spend_the_start_budget() {
        let module = |segs: &str| {
            format!(
                r#"(module
                  (memory (export "memory") 4)
                  (table 65536 funcref)
                  (func $f) (elem declare func $f)
                  {segs}
                  (func (export "on_init")) (func (export "on_tick"))
                  (func (export "on_switch_edge") (param i32 i32)))"#
            )
        };
        let big = "ab".repeat(70_000);
        let ref_funcs = "(ref.func $f) ".repeat(300);
        let exact = [
            String::new(),
            r#"(data (i32.const 1024) "x")"#.to_owned(),
            r#"(data (i32.const 1024) "left_sling") (data (i32.const 65531) "start")"#.to_owned(),
            format!(r#"(data (i32.const 7) "{big}") (data "passive")"#),
            r#"(data (i32.const 0) "\01") (data (i32.const 200000) "\02")"#.to_owned(),
            r#"(data (i32.const 9) "")"#.to_owned(),
            format!("(elem (i32.const 5) funcref {ref_funcs})"),
            "(elem (table 0) (i32.const 0) funcref (ref.null func))".to_owned(),
            "(elem funcref (ref.func $f) (ref.null func))".to_owned(),
            "(elem func $f $f)".to_owned(),
            // Precomputed by wasmtime (no run-time cost) ...
            "(elem (i32.const 0) func $f $f $f) (elem (i32.const 9) func $f)".to_owned(),
            "(elem (i32.const 65535) func $f)".to_owned(),
            // ... up to the first segment that is not.
            "(elem (i32.const 0) func $f) (elem (i32.const 1) funcref (ref.func $f)) \
             (elem (i32.const 2) func $f $f)"
                .to_owned(),
            "(table $e 8 externref) (elem (i32.const 0) func $f) \
             (elem (table $e) (i32.const 0) externref (ref.null extern)) (elem (i32.const 4) func $f)"
                .to_owned(),
            // KP-047 (SPEC 4.5): an expression-form segment is never
            // precomputed, even with no items: it costs its offset
            // expression and ends the precomputed run.
            "(elem (i32.const 0) funcref)".to_owned(),
            "(elem (i32.const 0) func $f) (elem (i32.const 0) funcref) \
             (elem (i32.const 1) func $f)"
                .to_owned(),
            "(elem (i32.const 0) funcref) (elem (i32.const 1) funcref)".to_owned(),
            // ... while an empty function-index segment still is.
            "(elem (i32.const 0) func) (elem (i32.const 1) func $f)".to_owned(),
            // KP-047 (SPEC 4.5): reference-typed global initialisers are
            // evaluated by the start-up code; numeric constants are free.
            "(global funcref (ref.func $f))".to_owned(),
            "(global funcref (ref.null func))".to_owned(),
            "(global (mut funcref) (ref.null func))".to_owned(),
            "(global externref (ref.null extern))".to_owned(),
            "(global (mut externref) (ref.null extern)) (global funcref (ref.func $f))".to_owned(),
            "(global i32 (i32.const 7))".to_owned(),
            "(global (mut i64) (i64.const 7)) (global f32 (f32.const 1)) \
             (global f64 (f64.const 1))"
                .to_owned(),
            "(global i32 (i32.const 7)) (global funcref (ref.null func)) \
             (elem (i32.const 0) func $f) (data (i32.const 0) \"x\")"
                .to_owned(),
        ];
        for segs in &exact {
            for fuel in [1, 5000, 100_000] {
                assert_eq!(start_budget(&module(segs), fuel), Ok(fuel), "{:.80}", segs);
            }
        }
        // The start function itself is charged to the budget as before.
        let start =
            module(r#"(func $s (drop (i32.const 1))) (start $s) (data (i32.const 9) "zz")"#);
        assert_eq!(start_budget(&start, 1000), Ok(997));
        assert_eq!(start_budget(&start, 2), Err(ScriptError::BudgetExceeded));
    }

    // ---- D45 per-tick budget (#169 KP-075, REQ-WEB-006) ----

    use crate::budget::TICK_BUDGET_UNITS;
    use pin_core::CoilId;
    use proptest::prelude::*;

    /// `on_switch_edge(id, closed)` counts its calls in the exported global
    /// `n`, holds coil 3 when `closed`, then spins `id` loop iterations;
    /// `on_tick` counts into `t` and pulses coil 1; `on_init` spins `INIT`.
    fn cost_wat(init: u32) -> String {
        format!(
            r#"(module
              (import "pinball" "hold_coil" (func $hold (param i32 i32)))
              (import "pinball" "pulse_coil" (func $pulse (param i32 i32)))
              (memory (export "memory") 1)
              (global $n (export "n") (mut i32) (i32.const 0))
              (global $t (export "t") (mut i32) (i32.const 0))
              (func $spin (param $k i32)
                (block $done (loop $l
                  (br_if $done (i32.eqz (local.get $k)))
                  (local.set $k (i32.sub (local.get $k) (i32.const 1)))
                  (br $l))))
              (func (export "on_init") (call $spin (i32.const {init})))
              (func (export "on_tick")
                (global.set $t (i32.add (global.get $t) (i32.const 1)))
                (call $pulse (i32.const 1) (i32.const 2)))
              (func (export "on_switch_edge") (param i32 i32)
                (global.set $n (i32.add (global.get $n) (i32.const 1)))
                (if (local.get 1) (then (call $hold (i32.const 3) (i32.const 1))))
                (call $spin (local.get 0))))"#
        )
    }

    fn cost_backend(cfg: WasmConfig) -> WasmScriptBackend {
        WasmScriptBackend::new(cost_wat(0).as_bytes(), &NameTables::default(), cfg).unwrap()
    }

    /// Exported global `i` (0: `n`, 1: `t`).
    fn global(b: &mut WasmScriptBackend, i: usize) -> i32 {
        let g = b.live.globals[i];
        g.get(&mut b.live.store).i32().unwrap()
    }

    fn at(
        b: &mut WasmScriptBackend,
        tick: u64,
        f: impl FnOnce(&mut WasmScriptBackend, &mut HostCtx),
    ) -> HostCommandQueue {
        let view = HostView {
            tick,
            ..HostView::default()
        };
        let mut rng = Pcg32::seed_from_u64(1);
        let mut cmd = HostCommandQueue::default();
        f(
            b,
            &mut HostCtx {
                view: &view,
                rng: &mut rng,
                cmd: &mut cmd,
            },
        );
        cmd
    }

    fn edge(b: &mut WasmScriptBackend, tick: u64, id: u16, closed: bool) -> HostCommandQueue {
        let e = if closed {
            SwitchEdge::Closed
        } else {
            SwitchEdge::Opened
        };
        at(b, tick, |b, ctx| b.on_switch_edge(SwitchId(id), e, ctx))
    }

    fn tick_at(b: &mut WasmScriptBackend, tick: u64) -> HostCommandQueue {
        at(b, tick, |b, ctx| b.on_tick(ctx))
    }

    /// Fuel `on_switch_edge(id, 0)` uses, measured alone in a fresh tick.
    fn units_of(b: &mut WasmScriptBackend, tick: u64, id: u16) -> u64 {
        edge(b, tick, id, false);
        assert!(!b.is_faulted(), "{:?}", b.last_error());
        TICK_BUDGET_UNITS - b.tick_budget.left()
    }

    /// D45, REQ-WEB-006: a callback is charged exactly the fuel it used,
    /// whatever earlier callbacks of the tick did.
    #[test]
    fn d45_units_are_exact_fuel_req_web_006() {
        let mut b = cost_backend(WasmConfig::engine());
        let a = units_of(&mut b, 1, 0);
        let per = units_of(&mut b, 2, 1) - a;
        assert!(a > 0 && per > 0);
        for (t, id) in [(3u64, 2u16), (4, 999), (5, 12_345)] {
            assert_eq!(units_of(&mut b, t, id), a + per * u64::from(id));
        }
        edge(&mut b, 9, 77, false);
        let before = b.tick_budget.left();
        edge(&mut b, 9, 100, false);
        assert_eq!(before - b.tick_budget.left(), a + per * 100);
    }

    /// D45 (a), REQ-WEB-006: 512 cheap edges plus `on_tick` in one tick are
    /// not refused, and the allowance resets on the next tick.
    #[test]
    fn d45_cheap_tick_is_not_refused_and_resets_req_web_006() {
        let mut b = cost_backend(WasmConfig::engine());
        for tick in [10u64, 11, 12] {
            for i in 0..512u16 {
                edge(&mut b, tick, i % 8, false);
            }
            let q = tick_at(&mut b, tick);
            assert!(!b.is_faulted(), "{:?}", b.last_error());
            assert_eq!(q.coil_pulses.len(), 1, "on_tick ran");
            let used = TICK_BUDGET_UNITS - b.tick_budget.left();
            assert!(used > 512 && used < 100_000, "{used}");
        }
        assert_eq!(global(&mut b, 0), 3 * 512);
        assert_eq!(global(&mut b, 1), 3);
        let one = units_of(&mut b, 13, 0);
        assert_eq!(b.tick_budget.left(), TICK_BUDGET_UNITS - one);
        assert_eq!(b.fault_count(), 0);
    }

    /// D45 (b), REQ-WEB-006: callbacks whose total passes 200 000 fault on
    /// the first one that crosses it, which uses exactly what was left; its
    /// commands are rolled back, held coils released, and the tick's later
    /// callbacks are ignored without touching the allowance.
    #[test]
    fn d45_crossing_callback_faults_with_rollback_req_web_006() {
        let mut b = cost_backend(WasmConfig::engine());
        let a = units_of(&mut b, 1, 0);
        let per = units_of(&mut b, 2, 1) - a;
        // About 60 000 fuel per callback: three fit, the fourth crosses.
        let id = u16::try_from((60_000 - a) / per).unwrap();
        let u = units_of(&mut b, 3, id);
        // The same edge closing also holds coil 3.
        edge(&mut b, 9, id, true);
        let u_closed = TICK_BUDGET_UNITS - b.tick_budget.left();
        assert!(u_closed > u);
        let q = edge(&mut b, 4, id, true);
        assert_eq!(q.coil_holds.as_slice(), &[(CoilId(3), true)]);
        edge(&mut b, 4, id, false);
        edge(&mut b, 4, id, false);
        assert!(!b.is_faulted());
        assert_eq!(b.tick_budget.left(), TICK_BUDGET_UNITS - 2 * u - u_closed);
        let q = edge(&mut b, 4, id, true);
        assert!(b.is_faulted());
        assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
        assert_eq!(b.fault_count(), 1);
        assert_eq!(q.coil_holds.as_slice(), &[(CoilId(3), false)]);
        assert_eq!(
            b.tick_budget.left(),
            0,
            "the fourth used exactly what was left"
        );
        let n = global(&mut b, 0);
        for _ in 0..5 {
            assert!(edge(&mut b, 4, 1, true).is_empty());
        }
        assert!(tick_at(&mut b, 4).is_empty());
        assert!(tick_at(&mut b, 5).is_empty());
        assert_eq!(global(&mut b, 0), n);
        assert_eq!(global(&mut b, 1), 0);
        assert_eq!(b.tick_budget.left(), 0);
        assert_eq!(b.fault_count(), 1);
    }

    /// D45 (c), REQ-WEB-006: `on_init` is not counted. An `on_init` above
    /// 200 000 fuel that fits `fuel_per_callback` runs, and the same tick's
    /// callbacks still get the full allowance.
    #[test]
    fn d45_on_init_is_not_counted_req_web_006() {
        let mut b = WasmScriptBackend::new(
            cost_wat(60_000).as_bytes(),
            &NameTables::default(),
            WasmConfig::default(),
        )
        .unwrap();
        let fuel = std::cell::Cell::new(0);
        at(&mut b, 0, |b, ctx| {
            b.on_init(ctx);
            fuel.set(b.live.store.get_fuel().unwrap());
        });
        assert!(!b.is_faulted(), "{:?}", b.last_error());
        let init_cost = WasmConfig::default().fuel_per_callback - fuel.get();
        assert!(init_cost > TICK_BUDGET_UNITS, "{init_cost}");
        assert_eq!(b.tick_budget.left(), TICK_BUDGET_UNITS);
        let u = units_of(&mut b, 0, 1000);
        assert_eq!(b.tick_budget.left(), TICK_BUDGET_UNITS - u);
        tick_at(&mut b, 0);
        assert!(!b.is_faulted());
        assert_eq!(global(&mut b, 1), 1);
    }

    /// D45 (d), REQ-WEB-006: a callback that finds the allowance at exactly
    /// 0 faults without running.
    #[test]
    fn d45_zero_allowance_faults_without_running_req_web_006() {
        let mut b = cost_backend(WasmConfig::engine());
        let u = units_of(&mut b, 1, 5000);
        edge(&mut b, 2, 0, true);
        // Tick 3: everything but the next callback's exact cost is used.
        b.tick_budget.begin_tick(3);
        b.tick_budget.consume(TICK_BUDGET_UNITS - u);
        edge(&mut b, 3, 5000, false);
        assert!(!b.is_faulted(), "{:?}", b.last_error());
        assert_eq!(b.tick_budget.left(), 0);
        let q = tick_at(&mut b, 3);
        assert!(b.is_faulted());
        assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
        assert_eq!(global(&mut b, 1), 0, "on_tick did not run");
        assert!(q.coil_pulses.is_empty());
        assert_eq!(q.coil_holds.as_slice(), &[(CoilId(3), false)]);
        assert_eq!(b.fault_count(), 1);
    }

    /// D45 (e), REQ-WEB-006: a budget fault in tick N followed by a
    /// successful reload restores service; the reload refills the allowance
    /// and the next tick has a full one.
    #[test]
    fn d45_reload_after_budget_fault_restores_service_req_web_006() {
        let mut b = cost_backend(WasmConfig::engine());
        let a = units_of(&mut b, 1, 0);
        let per = units_of(&mut b, 2, 1) - a;
        let id = u16::try_from((60_000 - a) / per).unwrap();
        for _ in 0..4 {
            edge(&mut b, 7, id, false);
        }
        assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
        assert!(b.apply_reload(b"(module").is_err());
        assert!(tick_at(&mut b, 7).is_empty());
        b.apply_reload(cost_wat(0).as_bytes()).unwrap();
        assert!(!b.is_faulted());
        assert_eq!(b.tick_budget.left(), TICK_BUDGET_UNITS);
        assert_eq!(tick_at(&mut b, 7).coil_pulses.len(), 1);
        let u = units_of(&mut b, 8, 1000);
        assert_eq!(b.tick_budget.left(), TICK_BUDGET_UNITS - u);
        assert_eq!(b.fault_count(), 1);
    }

    /// D45, REQ-WEB-006: the adversarial tick (callbacks of 99 % of the
    /// engine's per-callback fuel): two run, the third is killed when the
    /// allowance runs out, and exactly 200 000 fuel was used.
    #[test]
    fn d45_adversarial_tick_uses_exactly_the_allowance_req_web_006() {
        let mut b = cost_backend(WasmConfig::engine());
        let a = units_of(&mut b, 1, 0);
        let per = units_of(&mut b, 2, 1) - a;
        let id = u16::try_from((99_000 - a) / per).unwrap();
        let u = units_of(&mut b, 3, id);
        assert!((98_000..=99_000).contains(&u), "{u}");
        let mut ran = 0;
        for _ in 0..512 {
            edge(&mut b, 4, id, false);
            if !b.is_faulted() {
                ran += 1;
            }
        }
        tick_at(&mut b, 4);
        assert_eq!(ran, 2);
        assert_eq!(b.tick_budget.left(), 0);
        assert_eq!(b.fault_count(), 1);
        assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
        assert_eq!(global(&mut b, 1), 0);
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(24))]

        /// D45, REQ-WEB-006: over random sequences of (callback cost, tick
        /// advance), a callback that fits what is left uses exactly its
        /// fuel, one that does not is killed after using exactly what was
        /// left, a tick's callbacks never use more than 200 000 fuel, and a
        /// new tick restores the full allowance.
        #[test]
        fn d45_tick_allowance_model_req_web_006(
            ops in proptest::collection::vec((0u16..=12_000, proptest::bool::weighted(0.2)), 1..40)
        ) {
            let mut b = cost_backend(WasmConfig::engine());
            let a = units_of(&mut b, 0, 0);
            let per = units_of(&mut b, 0, 1) - a - a;
            let mut tick = 1u64;
            let mut left = TICK_BUDGET_UNITS;
            for (id, advance) in ops {
                if advance {
                    tick += 1;
                    left = TICK_BUDGET_UNITS;
                }
                let cost = a + per * u64::from(id);
                let grant = left.min(WasmConfig::engine().fuel_per_callback);
                edge(&mut b, tick, id, false);
                if left == 0 {
                    prop_assert!(b.is_faulted());
                } else if cost <= grant {
                    prop_assert!(!b.is_faulted(), "{:?}", b.last_error());
                    left -= cost;
                } else {
                    prop_assert!(b.is_faulted());
                    left = 0;
                }
                prop_assert_eq!(b.tick_budget.left(), left);
                if b.is_faulted() {
                    prop_assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
                    b.apply_reload(cost_wat(0).as_bytes()).unwrap();
                    left = TICK_BUDGET_UNITS;
                }
            }
        }
    }

    #[test]
    fn classify_errors() {
        assert_eq!(
            classify(&Trap::OutOfFuel.into()),
            ScriptError::BudgetExceeded
        );
        assert!(
            matches!(classify(&wasmtime::Error::msg("x")), ScriptError::Runtime(m) if m == "x")
        );
    }
}

/// The engine-neutral pre-scan, under every feature set (#164 KP-070).
#[cfg(test)]
mod neutral_tests {
    use super::*;
    use wasm_encoder::{
        CodeSection, EntityType, ExportKind, ExportSection, Function, FunctionSection,
        ImportSection, Instruction, Module, TypeSection,
    };

    /// A module importing `pinball.tick: () -> ()` (function 0) and defining
    /// one function (index 1); `export` names `(export name, function)`.
    fn module(export: &[(&str, u32)]) -> Vec<u8> {
        let mut types = TypeSection::new();
        types.ty().function([], []);
        let mut imports = ImportSection::new();
        imports.import("pinball", "tick", EntityType::Function(0));
        let mut funcs = FunctionSection::new();
        funcs.function(0);
        let mut exports = ExportSection::new();
        for &(name, f) in export {
            exports.export(name, ExportKind::Func, f);
        }
        let mut body = Function::new([]);
        body.instruction(&Instruction::Call(0))
            .instruction(&Instruction::End);
        let mut code = CodeSection::new();
        code.function(&body);
        let mut m = Module::new();
        m.section(&types)
            .section(&imports)
            .section(&funcs)
            .section(&exports)
            .section(&code);
        m.finish()
    }

    /// REQ-WEB-001: `check_limits` builds and scans binary modules without
    /// any backend feature.
    #[test]
    fn prescan_counts_binary_modules_req_web_001() {
        let u = check_limits(&module(&[("on_tick", 1), ("extra", 0)])).unwrap();
        assert_eq!((u.types, u.imports, u.functions, u.exports), (1, 1, 1, 2));
        assert_eq!(u.operators, 2);
        let empty = check_limits(b"\0asm\x01\0\0\0").unwrap();
        assert_eq!(empty.functions, 0);
        assert!(matches!(
            check_limits(b"\0asm\x02\0\0\0"),
            Err(ScriptError::Load(_))
        ));
    }

    /// Every entry point and state hook name refuses a re-exported import;
    /// other names may re-export it.
    #[test]
    fn prescan_refuses_reexported_entry_points() {
        for name in EXPORT_NAMES {
            match check_limits(&module(&[(name, 0)])) {
                Err(ScriptError::Load(m)) => {
                    assert!(m.contains("re-exports an imported host function"), "{m}");
                    assert!(m.contains(name), "{m}");
                }
                other => panic!("{name}: {other:?}"),
            }
            check_limits(&module(&[(name, 1)])).unwrap();
        }
    }

    /// `EXPORTS` takes its names from `EXPORT_NAMES`, in order.
    #[cfg(feature = "wasmtime")]
    #[test]
    fn export_names_match_exports() {
        let names: Vec<&str> = EXPORTS.iter().map(|(n, ..)| *n).collect();
        assert_eq!(names, EXPORT_NAMES);
    }

    /// Without `wasmtime` (no WAT parser) text input is a load error.
    #[cfg(not(feature = "wasmtime"))]
    #[test]
    fn wat_text_needs_wasmtime_req_web_001() {
        match check_limits(b"(module)") {
            Err(ScriptError::Load(m)) => assert!(m.contains("WAT text needs"), "{m}"),
            other => panic!("{other:?}"),
        }
        let big = vec![b' '; MAX_WAT_BYTES + 1];
        assert!(matches!(check_limits(&big), Err(ScriptError::Load(m)) if m.contains("WAT text")));
    }

    /// With `wasmtime`, WAT text is still accepted.
    #[cfg(feature = "wasmtime")]
    #[test]
    fn wat_text_with_wasmtime() {
        assert_eq!(check_limits(b"(module)").unwrap().functions, 0);
    }
}
