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
//! * Instrumented module (D10, SPEC §3.4, #173 KP-079). Every module is
//!   rewritten at load time by [`instrument::instrument`] after the ABI
//!   checks, and wasmtime compiles and runs the rewritten module: its own
//!   fuel counter (wasmtime's cost model, a global) and its weighted
//!   call-depth counter decide every kill point, exactly as they do in the
//!   browser. Before every guest call the host sets the fuel global to the
//!   call's budget and clears `why` and the depth counter; afterwards the
//!   fuel used is the budget minus the fuel global (clamped at 0) and a
//!   failed call is classified by `why` first. wasmtime's own fuel stays on
//!   only as a backstop ([`BACKSTOP_FUEL_MULTIPLE`] × the budget +
//!   [`BACKSTOP_FUEL_EXTRA`]), sized so that it never runs out first; if it
//!   ever did, the fault would still be [`ScriptError::BudgetExceeded`]. A
//!   module using `externref` is refused first by `abi::check_module` with
//!   `module uses externref (not supported)`; any other module the rewrite
//!   refuses is `Load("instrumentation: ...")`.
//! * No WASI and no other host access than the imports above.
//! * Memory cap ([`WasmConfig::memory_limit_bytes`]): a module whose declared
//!   initial memory exceeds the cap is rejected at load
//!   ([`ScriptError::MemoryLimit`]). At run time `memory.grow` past the cap
//!   **returns −1 to the guest** (it does not trap); the memory never exceeds
//!   the cap. Tables are limited to [`MAX_TABLES`] tables of at most
//!   [`MAX_TABLE_ELEMENTS`] elements; one memory, one instance per store.
//! * Fuel metering (the instrumented module's fuel, which equals what
//!   wasmtime's own metering charged the original module) is the
//!   per-callback budget
//!   ([`WasmConfig::fuel_per_callback`]): about one unit per Wasm operator,
//!   and bulk operations are charged by size on top of that, one unit per
//!   byte (`memory.fill`, `memory.copy`, `memory.init`), per element
//!   (`table.fill`, `table.copy`, `table.init`, `table.grow`) or per page
//!   (`memory.grow`). A bulk operation's size-proportional fuel is charged
//!   when it completes, so one operation can overshoot the budget by at most
//!   its own size (bounded by the memory cap and the table limits) before
//!   the callback traps. `on_init` and every state hook start with a fresh
//!   budget; the start function (exported by the rewrite and called by the
//!   host right after instantiation) starts with the budget minus 1, the
//!   unit wasmtime's start-up code charges for calling it. The `on_switch_edge` calls and the
//!   `on_tick` of one sim tick (the same [`pin_core::HostView::tick`]) also
//!   share the per-tick allowance of [`crate::budget::TICK_BUDGET_UNITS`]
//!   fuel (D45, SPEC §3.4): each runs with the smaller of its own budget and
//!   what is left this tick, and the fuel it used (host-side charges such as
//!   `id_of` included; a callback that runs out uses all it was given) is
//!   subtracted. The allowance refills when `HostView::tick` changes and
//!   after a successful swap. Exhausting the budget traps, and a callback
//!   that finds nothing left this tick is not called; both are
//!   [`ScriptError::BudgetExceeded`]. Instantiation runs no guest code
//!   and is platform-independent (D9): data and element segments are
//!   always copied by wasmtime's metered start-up code (copy-on-write memory
//!   images, which only some hosts support, are off), charged only to the
//!   engine's backstop fuel, which gets exactly that cost
//!   ([`Usage::init_fuel`]) on top, so segments never decide whether a
//!   module loads.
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
//! * Stack: the instrumented module's weighted call-depth counter limits
//!   recursion: each defined function weighs `16 × (params + locals + max
//!   operand stack) + 64` estimated bytes, and a call that takes the total
//!   above [`instrument::DEPTH_LIMIT_BYTES`] (256 KiB) traps with
//!   [`DEPTH_FAULT`] (a `Runtime` fault, like any other trap). wasmtime's
//!   own limit of [`MAX_WASM_STACK_BYTES`] of the calling thread's stack is
//!   a backstop that the counter always beats. The thread that calls the
//!   backend (the sim thread) must have at least [`MIN_HOST_STACK_BYTES`] of
//!   stack.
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
//! 1. The new module is prepared (instrumented) and instantiated (its start
//!    function runs under a fresh budget; it cannot use the context
//!    imports).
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
//!    the module's own exported mutable globals, not the instrumentation's
//!    fuel, `why` and depth globals) and restores that copy when step 3 fails;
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
//! and the pre-compile scan (`prescan.rs`: [`check_limits`], [`op_cost`],
//! [`Usage`]) are engine-neutral and built with every feature set (#164
//! KP-070, REQ-WEB-001); without `wasmtime` the scan accepts binary modules
//! only (WAT text needs the `wat` crate, part of that feature).
//!
//! The rest of the engine-independent backend is shared too (#170 KP-076):
//! `abi.rs` holds the guest ABI above and the load-time checks against it
//! (imports, exports, `memory`, declared memory and tables; wasmparser
//! only), and `host_core.rs` the 18 host functions (validation, queue
//! writes, held-coil bookkeeping, rollback mark, ids, the host PCG) with one
//! fixed message per trap kind. `host.rs` is the thin wasmtime glue over
//! them, so a later engine reports the same load errors and trap texts.

// #170 KP-076: the engine-neutral ABI checks and host functions are built
// with every feature set; without an engine feature nothing uses them.
#[cfg_attr(not(any(feature = "wasmtime", feature = "wasmi")), allow(dead_code))]
mod abi;
#[cfg(feature = "wasmtime")]
mod host;
#[cfg_attr(not(any(feature = "wasmtime", feature = "wasmi")), allow(dead_code))]
mod host_core;
/// #171 KP-077: load-time fuel instrumentation of rules modules (D10).
pub mod instrument;
mod prescan;
// #174 KP-080: the web Wasm rules backend, `WasmiBackend`: the same
// instrumented module as the native `WasmScriptBackend`, run by wasmi 2.0.3
// (D10, REQ-WEB-006). Built with the `wasmi` feature; its rustdoc is the
// module's own (inner docs resolve links inside the module).
#[cfg(feature = "wasmi")]
pub mod wasmi;

/// The Wasm backend's limits, defined in [`crate::config`] (built with
/// every feature set).
pub use crate::config::WasmConfig;
pub use prescan::*;

#[cfg(test)]
use abi::EXPORT_NAMES;
#[cfg(all(test, feature = "wasmtime"))]
use abi::EXPORTS;

use pin_core::ScriptError;
use std::fmt;
#[cfg(feature = "wasmtime")]
use {
    crate::NameTables,
    crate::budget::TickBudget,
    abi::Resources,
    host::HostState,
    host_core::{IdTables, QueueMark},
    instrument::{Names, WHY_DEPTH, WHY_FUEL},
    pin_core::ids::SwitchId,
    pin_core::{HostCtx, SwitchEdge, TableScriptBackend},
    std::sync::{Arc, OnceLock},
    wasmtime::{
        Config, Engine, Global, Linker, Memory, Module, Mutability, Store, StoreLimitsBuilder,
        Trap, TypedFunc, Val,
    },
};

/// Largest blob `save_state` may hand over, bytes.
pub const MAX_STATE_BYTES: usize = 64 * 1024;

/// Most tables a module may define.
pub const MAX_TABLES: usize = 4;

/// Most elements of one table (initial size and growth).
pub const MAX_TABLE_ELEMENTS: usize = 65_536;

/// Host stack wasmtime lets Wasm code use before it traps, bytes. A
/// backstop only (#173 KP-079): the instrumented module's weighted
/// call-depth counter ([`instrument::DEPTH_LIMIT_BYTES`] of estimated frame
/// bytes) always traps first, so this limit protects the host thread and
/// never decides a kill point.
pub const MAX_WASM_STACK_BYTES: usize = 256 * 1024;

/// wasmtime's own fuel before a guest call is `BACKSTOP_FUEL_MULTIPLE ×`
/// the call's budget `+` [`BACKSTOP_FUEL_EXTRA`] (#173 KP-079, D10). The
/// instrumented module's own fuel counter decides every kill point; the
/// engine's fuel is a backstop sized so that it can never run out first
/// (the worst measured ratio of engine fuel to the rewrite's fuel, with at
/// least a 2× margin; DECISIONS "#173 KP-079 — engine fuel backstop").
pub const BACKSTOP_FUEL_MULTIPLE: u64 = 16_384;

/// Constant part of the engine fuel backstop (see
/// [`BACKSTOP_FUEL_MULTIPLE`]); covers the fixed engine cost of a call
/// whose budget is tiny.
pub const BACKSTOP_FUEL_EXTRA: u64 = 4 << 20;

/// The engine fuel set before a guest call whose own budget is `budget`.
#[cfg(feature = "wasmtime")]
fn backstop(budget: u64) -> u64 {
    budget
        .saturating_mul(BACKSTOP_FUEL_MULTIPLE)
        .saturating_add(BACKSTOP_FUEL_EXTRA)
}

/// The fault message of a call-depth trap of the instrumented module.
pub const DEPTH_FAULT: &str = "call stack exhausted (depth counter)";

/// Smallest stack the thread calling a [`WasmScriptBackend`] must have,
/// bytes (Wasm frames up to [`MAX_WASM_STACK_BYTES`] plus the host frames of
/// the sim loop, the backend and wasmtime's trap handling).
pub const MIN_HOST_STACK_BYTES: usize = 2 * 1024 * 1024;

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
                // Proposals rules code does not need (see `prescan::FEATURES`).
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

/// The memory section around the rewrite (#173 KP-079 workaround): the
/// rewrite caps every memory at [`instrument::MEMORY_CAP_PAGES`] and refuses
/// a larger initial size, while the native backend's cap is
/// [`WasmConfig::memory_limit_bytes`] (enforced by wasmtime's
/// `StoreLimits`). The rewrite's fuel analysis reads only the declared
/// maximum, so clamping the initial size it sees and putting the original
/// memory section back afterwards changes no fuel and keeps the native
/// memory behaviour exactly as it was.
#[cfg(any(feature = "wasmtime", feature = "wasmi"))]
mod memory {
    use super::instrument::MEMORY_CAP_PAGES;
    use std::ops::Range;
    use wasm_encoder::{MemorySection, MemoryType, RawSection, Section};
    use wasmparser::{Parser, Payload};

    /// `(id, content range)` of every section of `bin`, in order.
    fn sections(bin: &[u8]) -> Result<Vec<(u8, Range<usize>)>, String> {
        let mut out = Vec::new();
        for p in Parser::new(0).parse_all(bin) {
            let p = p.map_err(|e| e.to_string())?;
            if let Some((id, range)) = p.as_section() {
                let start = usize::try_from(range.start).map_err(|e| e.to_string())?;
                let end = usize::try_from(range.end).map_err(|e| e.to_string())?;
                out.push((id, start..end));
            }
        }
        Ok(out)
    }

    /// `bin` with its memory section (id 5) replaced by `memory`.
    fn replace(bin: &[u8], memory: &impl Section) -> Result<Vec<u8>, String> {
        let mut m = wasm_encoder::Module::new();
        for (id, range) in sections(bin)? {
            if id == 5 {
                m.section(memory);
            } else {
                let data = bin.get(range).ok_or("section out of range")?;
                m.section(&RawSection { id, data });
            }
        }
        Ok(m.finish())
    }

    /// The content of `bin`'s memory section, if it has one.
    fn memory_section(bin: &[u8]) -> Result<Option<Vec<u8>>, String> {
        Ok(sections(bin)?
            .into_iter()
            .find(|(id, _)| *id == 5)
            .and_then(|(_, r)| bin.get(r))
            .map(<[u8]>::to_vec))
    }

    /// `bin` with every memory's initial size clamped to
    /// `MEMORY_CAP_PAGES` (unchanged when none is larger).
    pub(super) fn clamp_initial(bin: &[u8]) -> Result<std::borrow::Cow<'_, [u8]>, String> {
        let mut types = Vec::new();
        for p in Parser::new(0).parse_all(bin) {
            if let Payload::MemorySection(r) = p.map_err(|e| e.to_string())? {
                for m in r {
                    types.push(m.map_err(|e| e.to_string())?);
                }
            }
        }
        if types.iter().all(|m| m.initial <= MEMORY_CAP_PAGES) {
            return Ok(std::borrow::Cow::Borrowed(bin));
        }
        let mut sec = MemorySection::new();
        for m in types {
            sec.memory(MemoryType {
                minimum: m.initial.min(MEMORY_CAP_PAGES),
                maximum: m.maximum,
                memory64: m.memory64,
                shared: m.shared,
                page_size_log2: m.page_size_log2,
            });
        }
        replace(bin, &sec).map(std::borrow::Cow::Owned)
    }

    /// The instrumented module `out` with `original`'s memory section.
    pub(super) fn restore_section(out: &[u8], original: &[u8]) -> Result<Vec<u8>, String> {
        let mem = memory_section(original)?;
        match mem {
            Some(data) => replace(out, &RawSection { id: 5, data: &data }),
            None => Ok(out.to_vec()),
        }
    }

    #[cfg(all(test, feature = "wasmtime"))]
    mod tests {
        use super::*;

        /// The helpers keep every other section byte for byte and never
        /// panic on random bytes (R11).
        #[test]
        fn memory_section_round_trip() {
            let bin = wat::parse_str(
                r#"(module (memory 40 50) (func (export "f")) (data (i32.const 0) "x"))"#,
            )
            .unwrap();
            let clamped = clamp_initial(&bin).unwrap();
            let p = Parser::new(0)
                .parse_all(&clamped)
                .find_map(|p| match p.unwrap() {
                    Payload::MemorySection(r) => r.into_iter().next().map(Result::unwrap),
                    _ => None,
                });
            let m = p.unwrap();
            assert_eq!((m.initial, m.maximum), (MEMORY_CAP_PAGES, Some(50)));
            assert_eq!(restore_section(&clamped, &bin).unwrap(), bin);
            let small = wat::parse_str("(module (memory 1))").unwrap();
            assert!(matches!(
                clamp_initial(&small).unwrap(),
                std::borrow::Cow::Borrowed(_)
            ));
            let none = wat::parse_str("(module)").unwrap();
            assert_eq!(restore_section(&none, &none).unwrap(), none);
        }

        proptest::proptest! {
            /// R11: the section helpers return `Ok` or `Err` on bounded
            /// random bytes after a valid header, never panic.
            #[test]
            fn memory_helpers_survive_random_bytes_r11(
                junk in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..256)
            ) {
                let mut b = b"\0asm\x01\0\0\0".to_vec();
                b.extend_from_slice(&junk);
                let _ = clamp_initial(&b);
                let _ = restore_section(&b, &b);
                let _ = restore_section(&b, &junk);
            }
        }
    }
}

/// A module compiled and validated by [`WasmScriptBackend::prepare`], ready
/// to be instantiated by [`WasmScriptBackend::apply_prepared`]. `Send`, so it
/// can travel from the I/O worker to the sim thread.
#[cfg(feature = "wasmtime")]
#[derive(Clone)]
pub struct PreparedModule {
    module: Module,
    /// Fuel wasmtime's instance initialisation charges before the start
    /// function (see [`prescan::Usage::init_fuel`]).
    init_fuel: u64,
    /// What the module declares (checked against the backend's config
    /// again when it is instantiated).
    resources: Resources,
    /// Export names of the instrumentation's globals and start function.
    names: Names,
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
    /// The module's own exported mutable globals, captured with memory by
    /// [`Live::snapshot`] (the instrumentation's globals are not).
    globals: Vec<Global>,
    /// The instrumentation's fuel global (`i64`, the fuel left).
    fuel: Global,
    /// The instrumentation's `why` global (`i32`: 0, [`WHY_FUEL`] or
    /// [`WHY_DEPTH`]).
    why: Global,
    /// The instrumentation's call-depth global (`i32`, estimated bytes).
    depth: Global,
}

/// The parts of an instance the host can put back after a failed swap.
#[cfg(feature = "wasmtime")]
struct Snapshot {
    memory: Vec<u8>,
    globals: Vec<Val>,
}

/// Maps a guest-call error to the fault it causes. `why` is the
/// instrumentation's `why` global read right after the failed call: it
/// decides first ([`WHY_FUEL`]: the rewrite's fuel ran out; [`WHY_DEPTH`]:
/// its call-depth counter tripped); otherwise the wasmtime trap does
/// (engine fuel, the backstop, or a host-charged fuel exhaustion:
/// `BudgetExceeded`; any other trap: `Runtime` with its text).
#[cfg(feature = "wasmtime")]
fn classify(e: &wasmtime::Error, why: i32) -> ScriptError {
    match why {
        WHY_FUEL => return ScriptError::BudgetExceeded,
        WHY_DEPTH => return ScriptError::Runtime(DEPTH_FAULT.to_owned()),
        _ => {}
    }
    match e.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel) => ScriptError::BudgetExceeded,
        Some(t) => ScriptError::Runtime(t.to_string()),
        None => ScriptError::Runtime(e.root_cause().to_string()),
    }
}

/// A trap while loading (instantiation or the start function): a `Runtime`
/// fault is a load error, anything else (a budget fault) stays as it is.
#[cfg(feature = "wasmtime")]
fn load_fault(e: ScriptError) -> ScriptError {
    match e {
        ScriptError::Runtime(msg) => ScriptError::Load(msg),
        other => other,
    }
}

#[cfg(feature = "wasmtime")]
impl Live {
    /// Instantiates `m` (nothing runs: data and element segments are
    /// copied under the engine fuel backstop only), then calls the module's
    /// exported start function, if any, with the fuel global at
    /// `fuel_per_callback - 1` (wasmtime's start-up call charge), as the
    /// native start function would run.
    fn new(
        m: &PreparedModule,
        names: &Arc<IdTables>,
        cfg: &WasmConfig,
    ) -> Result<Self, ScriptError> {
        abi::check_resources(&m.resources, cfg)?;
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
        // Segment initialisation runs as metered engine code; it is paid
        // for on top of the backstop, so loading never depends on it.
        store
            .set_fuel(backstop(cfg.fuel_per_callback).saturating_add(m.init_fuel))
            .map_err(load)?;
        let instance = linker()?
            .instantiate(&mut store, &m.module)
            .map_err(|e| load_fault(classify(&e, 0)))?;
        let memory = instance
            .get_memory(&mut store, "memory")
            .ok_or_else(|| load("module exports no memory named \"memory\""))?;
        store.data_mut().memory = Some(memory);
        let mut control = |name: &str| {
            instance
                .get_global(&mut store, name)
                .ok_or_else(|| load(format_args!("instrumentation: missing global {name}")))
        };
        let (fuel, why, depth) = (
            control(&m.names.fuel)?,
            control(&m.names.why)?,
            control(&m.names.depth)?,
        );
        // Host-side charges (`id_of`) go through the fuel global, also in
        // the start function.
        store.data_mut().fuel = Some(fuel);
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
        let start = match &m.names.start {
            Some(name) => Some(
                instance
                    .get_typed_func::<(), ()>(&mut store, name)
                    .map_err(typed)?,
            ),
            None => None,
        };
        let save_state = instance.get_typed_func(&mut store, "save_state").ok();
        let restore_state = instance.get_typed_func(&mut store, "restore_state").ok();
        let alloc_state = instance.get_typed_func(&mut store, "alloc_state").ok();
        // The instrumentation's own globals are not module state; a module
        // global whose name the rewrite had to avoid is.
        let own = |name: &str| name != m.names.fuel && name != m.names.why && name != m.names.depth;
        let exported: Vec<(bool, Global)> = instance
            .exports(&mut store)
            .filter_map(|e| {
                let mine = own(e.name());
                e.into_global().map(|g| (mine, g))
            })
            .collect();
        let globals = exported
            .into_iter()
            .filter(|(mine, g)| *mine && g.ty(&store).mutability() == Mutability::Var)
            .map(|(_, g)| g)
            .collect();
        let mut live = Self {
            store,
            memory,
            on_init,
            on_tick,
            on_switch,
            save_state,
            restore_state,
            alloc_state,
            globals,
            fuel,
            why,
            depth,
        };
        if let Some(start) = start {
            // `Config::engine` already initialises the fuel global to
            // `fuel_per_callback - 1`; set it explicitly anyway.
            let budget = cfg.fuel_per_callback.saturating_sub(1);
            let r = live
                .begin(budget)
                .and_then(|()| start.call(&mut live.store, ()));
            if let Err(e) = r {
                return Err(load_fault(live.classify(&e)));
            }
        }
        Ok(live)
    }

    /// Prepares one guest call with `budget` fuel (the instrumentation's
    /// `begin`, as direct global writes): the fuel global is set to
    /// `budget`, `why` and the depth counter to 0, and wasmtime's own fuel
    /// to the backstop. Allocation-free.
    fn begin(&mut self, budget: u64) -> wasmtime::Result<()> {
        let fuel = i64::try_from(budget).unwrap_or(i64::MAX);
        self.fuel.set(&mut self.store, Val::I64(fuel))?;
        self.why.set(&mut self.store, Val::I32(0))?;
        self.depth.set(&mut self.store, Val::I32(0))?;
        self.store.set_fuel(backstop(budget))
    }

    /// The fuel global, clamped at 0 (wasmtime's `get_fuel` saturates).
    fn fuel_left(&mut self) -> u64 {
        let v = self.fuel.get(&mut self.store).i64().unwrap_or(0);
        u64::try_from(v).unwrap_or(0)
    }

    /// The `why` global.
    fn why(&mut self) -> i32 {
        self.why.get(&mut self.store).i32().unwrap_or(0)
    }

    /// [`classify`] with the `why` global read now.
    fn classify(&mut self, e: &wasmtime::Error) -> ScriptError {
        let why = self.why();
        classify(e, why)
    }

    /// Copies linear memory and the module's exported mutable globals.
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
        self.begin(fuel).ok()?;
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
        self.store.data_mut().leave();
        // `blob.len()` ≤ MAX_STATE_BYTES, so it fits an i32.
        let len = blob.len() as i32;
        let ptr = if blob.is_empty() {
            0
        } else {
            let Some(alloc) = self.alloc_state.clone() else {
                return Ok(());
            };
            self.begin(fuel).map_err(load)?;
            let p = match alloc.call(&mut self.store, len) {
                Ok(p) => p,
                Err(e) => return Err(self.classify(&e)),
            };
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
        self.begin(fuel).map_err(load)?;
        match restore.call(&mut self.store, (ptr, len)) {
            Ok(()) => Ok(()),
            Err(e) => Err(self.classify(&e)),
        }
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
    ///
    /// Every module is instrumented (#173 KP-079, D10): after the ABI
    /// checks on the original binary, [`instrument::instrument`] rewrites it
    /// with its own fuel counter and weighted call-depth counter, and the
    /// rewritten module is what wasmtime compiles and runs. A module using
    /// `externref` is refused first by `abi::check_module` with
    /// `module uses externref (not supported)`; any other module the rewrite
    /// refuses is `Load("instrumentation: ...")`.
    pub fn prepare(bytes: &[u8], cfg: WasmConfig) -> Result<PreparedModule, ScriptError> {
        let engine = engine()?;
        let (bin, usage) = precheck(bytes)?;
        // #170 KP-076: the ABI checks are engine-neutral (wasmparser).
        let resources = abi::check_module(&bin)?;
        abi::check_resources(&resources, &cfg)?;
        // The rewrite caps memories at its own 2 MiB; the cap here is
        // `cfg.memory_limit_bytes` (StoreLimits), as before (#173 KP-079):
        // the rewrite sees initial sizes clamped to its cap and the output
        // gets the original memory section back.
        let rewrite_input = memory::clamp_initial(&bin).map_err(load)?;
        let out = instrument::instrument(
            &rewrite_input,
            &instrument::Config::engine(cfg.fuel_per_callback),
        )
        .map_err(|e| load(format_args!("instrumentation: {e}")))?;
        let bytes = memory::restore_section(&out.bytes, &bin).map_err(load)?;
        let module =
            Module::from_binary(engine, &bytes).map_err(|e| load(format_args!("{e:#}")))?;
        Ok(PreparedModule {
            module,
            init_fuel: usage.init_fuel,
            resources,
            names: out.names,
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
        new.store.data_mut().core.book = self.live.store.data().core.book.clone();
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
        self.live.store.data().core.book.overflow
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
        let book = &mut live.store.data_mut().core.book;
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
                live.store.data_mut().core.book.release_holds(ctx.cmd);
                self.faulted = true;
                self.fault_count = self.fault_count.saturating_add(1);
                self.last_error = Some(ScriptError::BudgetExceeded);
                return;
            }
            fuel = self.tick_budget.grant(fuel);
        }
        let mark = QueueMark::new(ctx.cmd, live.store.data().core.book.overflow);
        let mut used = 0;
        let mut why = 0;
        let r = live.begin(fuel).and_then(|()| {
            live.store.data_mut().enter(ctx);
            let r = match entry {
                Entry::Init => live.on_init.call(&mut live.store, ()),
                Entry::Tick => live.on_tick.call(&mut live.store, ()),
                Entry::Switch(id, closed) => live.on_switch.call(&mut live.store, (id, closed)),
            };
            // The exact fuel the call used, from the instrumentation's fuel
            // global read before the store is touched again (host-side
            // charges are already deducted from it; it is clamped at 0, so
            // a call that ran out used its whole grant).
            used = fuel.saturating_sub(live.fuel_left());
            why = live.why();
            live.store.data_mut().leave();
            r
        });
        if counted {
            self.tick_budget.consume(used);
        }
        if let Err(e) = r {
            let book = &mut live.store.data_mut().core.book;
            mark.rollback(ctx.cmd, book);
            book.release_holds(ctx.cmd);
            self.faulted = true;
            self.fault_count = self.fault_count.saturating_add(1);
            self.last_error = Some(classify(&e, why));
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
    use pin_core::{HostCommandQueue, HostView, Pcg32, Rng, SeedableRng};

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

    /// Fuel left after instantiating `wat` with `fuel`, as native wasmtime
    /// counts it: the instrumentation's fuel global after the start
    /// function (which starts at `fuel - 1`, wasmtime's charge for calling
    /// it), or the whole `fuel` when there is no start function (#173
    /// KP-079: the same numbers the store's fuel gave before). Without a
    /// start function it also checks that instantiation took exactly
    /// `init_fuel` from the engine's fuel (the backstop).
    fn start_budget(wat: &str, fuel: u64) -> Result<u64, ScriptError> {
        let cfg = WasmConfig {
            memory_limit_bytes: 16 << 20,
            fuel_per_callback: fuel,
        };
        let m = WasmScriptBackend::prepare(wat.as_bytes(), cfg)?;
        let names = Arc::new(IdTables::new(&NameTables::default()));
        let mut live = Live::new(&m, &names, &cfg)?;
        let left = live.fuel_left();
        if m.names.start.is_some() {
            return Ok(left);
        }
        assert_eq!(left, fuel - 1, "the fuel global starts at budget - 1");
        assert_eq!(live.store.get_fuel().unwrap(), backstop(fuel), "{wat:.80}");
        Ok(left + 1)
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
        // #173 KP-079: `externref` modules are refused by the
        // instrumentation (DECISIONS "#171 KP-077 — Exact SSA emulation for
        // bulk-size constants; externref rejected"); they were measured here
        // before every module was instrumented.
        let externref = [
            "(table $e 8 externref) (elem (i32.const 0) func $f) \
             (elem (table $e) (i32.const 0) externref (ref.null extern)) (elem (i32.const 4) func $f)",
            "(global externref (ref.null extern))",
            "(global (mut externref) (ref.null extern)) (global funcref (ref.func $f))",
        ];
        for segs in externref {
            match start_budget(&module(segs), 5000) {
                Err(ScriptError::Load(m)) => assert_eq!(m, abi::EXTERNREF_UNSUPPORTED, "{segs}"),
                other => panic!("{segs}: {other:?}"),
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
            fuel.set(b.live.fuel_left());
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

    // ---- production fuel per callback (#173 KP-079, acceptance 2) ----

    /// The name tables of `tables/<table>/table.toml`, by a line scan:
    /// every `[[kind]]` entry's `id` with its `number` (its 1-based position
    /// when it has none), the `[balls] profiles` and `[persist] keys` lists
    /// in order.
    fn production_names(table: &str) -> NameTables {
        let path = format!(
            "{}/../../tables/{table}/table.toml",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let mut entries: Vec<(String, String, Option<u16>)> = Vec::new();
        let mut lists: Vec<(String, Vec<String>)> = Vec::new();
        let mut section = String::new();
        for line in text.lines() {
            let line = line.trim();
            if let Some(s) = line.strip_prefix("[[") {
                section = s.trim_end_matches("]]").to_owned();
                entries.push((section.clone(), String::new(), None));
                continue;
            }
            if let Some(s) = line.strip_prefix('[') {
                section = s.trim_end_matches(']').to_owned();
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            match (section.as_str(), k) {
                ("balls", "profiles") | ("persist", "keys") => {
                    let items = v.split('"').skip(1).step_by(2).map(str::to_owned);
                    lists.push((section.clone(), items.collect()));
                }
                (_, "id") => {
                    if let Some(e) = entries.last_mut() {
                        e.1 = v.trim_matches('"').to_owned();
                    }
                }
                (_, "number") => {
                    if let Some(e) = entries.last_mut() {
                        e.2 = v.parse().ok();
                    }
                }
                _ => {}
            }
        }
        let kind = |k: &str| -> Vec<(String, u16)> {
            let mut pos = 0u16;
            entries
                .iter()
                .filter(|e| e.0 == k)
                .map(|e| {
                    pos += 1;
                    (e.1.clone(), e.2.unwrap_or(pos))
                })
                .collect()
        };
        let list = |k: &str| -> Vec<(String, u16)> {
            lists
                .iter()
                .filter(|l| l.0 == k)
                .flat_map(|l| l.1.iter().cloned().zip(0u16..))
                .collect()
        };
        use pin_core::ids as id;
        fn conv<T>(v: Vec<(String, u16)>, f: impl Fn(u16) -> T) -> Vec<(String, T)> {
            v.into_iter().map(|(n, i)| (n, f(i))).collect()
        }
        NameTables {
            switches: conv(kind("switches"), id::SwitchId),
            coils: conv(kind("coils"), id::CoilId),
            lamps: conv(kind("lamps"), id::LampId),
            magnets: conv(kind("magnets"), id::MagnetId),
            diverters: conv(kind("diverters"), id::DiverterId),
            flippers: conv(kind("flippers"), id::FlipperId),
            dispensers: conv(kind("dispensers"), id::DispenserId),
            profiles: conv(list("balls"), id::ProfileId),
            sounds: conv(kind("sounds"), id::SoundId),
            scenes: conv(kind("scenes"), id::SceneId),
            persist: conv(list("persist"), id::PersistKey),
        }
    }

    /// Fuel left in the live instance after its last guest call.
    fn fuel_left(b: &mut WasmScriptBackend) -> u64 {
        b.live.fuel_left()
    }

    /// The scripted run of acceptance 2: `on_init`, then 200 ticks, each
    /// with 0..=3 switch edges (seeded: table switches and cabinet inputs
    /// 1..=8) then `on_tick`, at [`WasmConfig::engine`]. Returns the fuel
    /// every callback used, in call order (`u64::MAX` marks a fault).
    fn production_run(table: &str) -> Vec<u64> {
        let path = format!(
            "{}/../../tables/{table}/rules.wasm",
            env!("CARGO_MANIFEST_DIR")
        );
        let bin = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let names = production_names(table);
        let cfg = WasmConfig::engine();
        let mut b = WasmScriptBackend::new(&bin, &names, cfg).unwrap();
        let mut numbers: Vec<u16> = names.switches.iter().map(|s| s.1.0).collect();
        numbers.extend(1..=8);
        let mut pick = Pcg32::seed_from_u64(0x0173_0173);
        let mut view = HostView::default();
        let mut rng = Pcg32::seed_from_u64(7);
        let mut out = Vec::new();
        let mut cmd = HostCommandQueue::default();
        b.on_init(&mut HostCtx {
            view: &view,
            rng: &mut rng,
            cmd: &mut cmd,
        });
        out.push(cfg.fuel_per_callback - fuel_left(&mut b));
        for tick in 1..=200u64 {
            view.tick = tick;
            view.balls_in_play = u8::from(tick > 20);
            let edges = pick.next_u32() % 4;
            let mut cbs: Vec<Option<(u16, bool)>> = Vec::new();
            for _ in 0..edges {
                let x = pick.next_u32();
                let sw = numbers[(x as usize >> 1) % numbers.len()];
                let (w, bit) = (usize::from(sw / 64), sw % 64);
                view.switches[w] ^= 1 << bit;
                cbs.push(Some((sw, view.switches[w] & (1 << bit) != 0)));
            }
            cbs.push(None);
            for cb in cbs {
                let mut cmd = HostCommandQueue::default();
                let mut ctx = HostCtx {
                    view: &view,
                    rng: &mut rng,
                    cmd: &mut cmd,
                };
                b.tick_budget.begin_tick(tick);
                let before = b.tick_budget.left();
                let grant = b.tick_budget.grant(cfg.fuel_per_callback);
                match cb {
                    Some((sw, closed)) => {
                        let e = if closed {
                            SwitchEdge::Closed
                        } else {
                            SwitchEdge::Opened
                        };
                        b.on_switch_edge(SwitchId(sw), e, &mut ctx);
                    }
                    None => b.on_tick(&mut ctx),
                }
                // D10 item 2: the engine's fuel stays far from its
                // backstop (at most half of it used).
                let engine = backstop(grant) - b.live.store.get_fuel().unwrap();
                assert!(
                    engine.saturating_mul(2) <= backstop(grant),
                    "{table}: {engine}"
                );
                out.push(if b.is_faulted() {
                    u64::MAX
                } else {
                    before - b.tick_budget.left()
                });
            }
        }
        out
    }

    /// FNV-1a-style digest of a fuel list.
    fn fuel_digest(v: &[u64]) -> u64 {
        v.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, x| {
            (h ^ x).wrapping_mul(0x0000_0100_0000_01b3)
        })
    }

    /// #173 KP-079 acceptance 2, REQ-WEB-006: production fuel per callback
    /// is unchanged by running the instrumented module. The constants were
    /// recorded with this same scripted run on the backend before it
    /// instrumented modules (base 0c254b6, store fuel): callbacks, total
    /// fuel and a digest of every callback's fuel in call order.
    #[test]
    fn production_fuel_per_callback_is_unchanged_req_web_006() {
        for (table, n, sum, digest) in [
            // #119 KP-038: Apex Circuit v2 game, audio and light show.
            ("apex_circuit", 533, 2_790_065, 0xb8de_9028_f9df_f772),
            // #472: the guest now drives the action-ready lamp. All 533
            // charges match the uninstrumented 0c254b6 Store on this guest.
            ("sky_deck", 533, 1_838_282, 0x5c39_84be_0307_921b),
        ] {
            let v = production_run(table);
            assert!(!v.contains(&u64::MAX), "{table}: a callback faulted");
            assert_eq!(
                (v.len(), v.iter().sum::<u64>(), fuel_digest(&v)),
                (n, sum, digest),
                "{table}: {v:?}"
            );
        }
    }

    /// Engine fuel and rewrite fuel one `on_tick` used: (`engine`,
    /// `rewrite`, faulted).
    fn engine_vs_rewrite(b: &mut WasmScriptBackend, tick: u64) -> (u64, u64, bool) {
        let fuel = b.cfg.fuel_per_callback.min(TICK_BUDGET_UNITS);
        tick_at(b, tick);
        let engine = backstop(fuel) - b.live.store.get_fuel().unwrap();
        (engine, fuel - b.live.fuel_left(), b.is_faulted())
    }

    /// Modules for the backstop measurement: `on_tick` runs `body` with
    /// helpers `$e` (empty), `$p` (8 params) and an `id_of` import.
    fn ratio_wat(body: &str) -> String {
        format!(
            r#"(module
              (import "pinball" "id_of" (func $id_of (param i32 i32 i32) (result i32)))
              (import "pinball" "tick" (func $tick (result i64)))
              (memory (export "memory") 1)
              (table $t 65536 funcref)
              (type $v (func))
              (func $e)
              (func $p (param i32 i32 i32 i32 i32 i32 i32 i32))
              (elem (i32.const 0) func $e)
              (func (export "on_init"))
              (func (export "on_tick") (local $i i32) {body})
              (func (export "on_switch_edge") (param i32 i32)))"#
        )
    }

    /// On-tick bodies for the backstop test: spins, calls, host calls,
    /// bulk operations and the shapes with the most uncharged
    /// instrumentation per fuel unit (empty loop headers, each carrying a
    /// fuel check; 1 446 sequential loops is the most the pre-scan's
    /// branch-work limit admits in one function).
    fn backstop_bodies() -> Vec<String> {
        let mut v: Vec<String> = [
            "(loop $l (br $l))",
            "(loop $l (local.set $i (i32.add (local.get $i) (i32.const 1))) (br_if $l (i32.const 1)))",
            "(loop $l (call $e) (br $l))",
            "(loop $l (call $p (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0) \
             (i32.const 0) (i32.const 0) (i32.const 0) (i32.const 0)) (br $l))",
            "(loop $l (call_indirect (type $v) (i32.const 0)) (br $l))",
            "(loop $l (drop (call $tick)) (br $l))",
            "(loop $l (drop (call $id_of (i32.const 0) (i32.const 0) (i32.const 0))) (br $l))",
            "(loop $l (if (local.get $i) (then)) (br $l))",
            "(loop $l (block (block (block (br 2)))) (br $l))",
            "(loop $l (memory.fill (i32.const 0) (i32.const 1) (i32.const 65536)) (br $l))",
            "(loop $l (memory.copy (i32.const 0) (i32.const 300) (local.get $i)) \
             (local.set $i (i32.const 200)) (br $l))",
            "(loop $l (table.fill $t (i32.const 0) (ref.null func) (i32.const 65536)) (br $l))",
            "(loop $l (drop (memory.grow (i32.const 0))) (br $l))",
        ]
        .map(str::to_owned)
        .to_vec();
        v.push(format!("(loop $l {} (br $l))", "(loop)".repeat(1446)));
        v.push(format!(
            "(loop $l {}{} (br $l))",
            "(loop ".repeat(31),
            ")".repeat(31)
        ));
        v
    }

    /// D10, #173 KP-079 item 2: wasmtime's own fuel is only a backstop.
    /// For every shape above and budgets from 1 to the engine's, the
    /// rewrite's fuel kills the callback (`why == WHY_FUEL`, the whole
    /// grant used) while the engine used at most half its backstop (the
    /// 2x margin), so the backstop never fires first.
    #[test]
    fn engine_fuel_backstop_never_fires_first_d10() {
        let mut worst = 0u64;
        for budget in [1u64, 1000, 100_000] {
            for body in backstop_bodies() {
                let cfg = WasmConfig {
                    memory_limit_bytes: 2 << 20,
                    fuel_per_callback: budget,
                };
                let mut b = WasmScriptBackend::new(
                    ratio_wat(&body).as_bytes(),
                    &NameTables::default(),
                    cfg,
                )
                .unwrap_or_else(|e| panic!("{body:.60}: {e:?}"));
                let (engine, rewrite, faulted) = engine_vs_rewrite(&mut b, 1);
                assert!(faulted, "{body:.60}");
                assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
                // The rewrite's fuel ran out (its own check, or a host
                // charge that emptied it), not the engine's.
                assert_eq!(b.live.fuel_left(), 0, "the rewrite killed {body:.60}");
                assert_eq!(rewrite, budget, "{body:.60}");
                assert!(
                    engine.saturating_mul(2) <= backstop(budget),
                    "{body:.60} at {budget}: engine fuel {engine}"
                );
                worst = worst.max(engine / budget);
            }
        }
        assert!(worst * 2 <= BACKSTOP_FUEL_MULTIPLE, "worst ratio {worst}");
    }

    /// D10: a backstop trap (wasmtime's own fuel running out first, with
    /// `why` still 0) still classifies as `BudgetExceeded`.
    #[test]
    fn backstop_trap_is_a_budget_fault_d10() {
        let mut b = WasmScriptBackend::new(
            ratio_wat("(loop $l (br $l))").as_bytes(),
            &NameTables::default(),
            WasmConfig::engine(),
        )
        .unwrap();
        let live = &mut b.live;
        live.begin(100_000).unwrap();
        live.store.set_fuel(50).unwrap();
        let e = live.on_tick.call(&mut live.store, ()).unwrap_err();
        assert_eq!(live.why(), 0);
        assert!(live.fuel_left() > 0, "the rewrite's fuel was not used up");
        assert_eq!(live.classify(&e), ScriptError::BudgetExceeded);
    }

    // ---- the instrumented module (#173 KP-079, D10, REQ-WEB-006) ----

    /// Entry points every test module below needs.
    const ENTRY: &str = r#"(memory (export "memory") 1)
        (func (export "on_init")) (func (export "on_tick"))
        (func (export "on_switch_edge") (param i32 i32))"#;

    fn edge_ok(b: &mut WasmScriptBackend, tick: u64, id: u16) -> bool {
        edge(b, tick, id, true);
        !b.is_faulted()
    }

    /// D10, REQ-WEB-006: every module is instrumented before it is
    /// compiled (the compiled module exports the instrumentation's
    /// globals and helpers); a module using `externref` is refused
    /// first by `abi::check_module` with `module uses externref (not
    /// supported)`; any other module the rewrite refuses is
    /// `Load("instrumentation: ...")`; invalid bytes stay a load error.
    #[test]
    fn every_module_is_instrumented_d10() {
        let m = WasmScriptBackend::prepare(BASE.as_bytes(), WasmConfig::engine()).unwrap();
        assert_eq!(m.names.fuel, "__khz_fuel");
        assert_eq!(m.names.start, None);
        let exports: Vec<&str> = m.module.exports().map(|e| e.name()).collect();
        for name in [&m.names.fuel, &m.names.why, &m.names.depth, &m.names.begin] {
            assert!(exports.contains(&name.as_str()), "{name}: {exports:?}");
        }
        assert!(matches!(
            WasmScriptBackend::prepare(b"\0asm\x01\0\0\0garbage", WasmConfig::engine()),
            Err(ScriptError::Load(_))
        ));
        assert!(matches!(
            WasmScriptBackend::prepare(b"(module", WasmConfig::engine()),
            Err(ScriptError::Load(_))
        ));
        let externref = format!("(module (global externref (ref.null extern)) {ENTRY})");
        match WasmScriptBackend::prepare(externref.as_bytes(), WasmConfig::engine()) {
            Err(ScriptError::Load(msg)) => assert_eq!(msg, "module uses externref (not supported)"),
            other => panic!("{other:?}"),
        }
        // Hot reload goes through the same path.
        let mut b = cost_backend(WasmConfig::engine());
        assert!(matches!(
            b.apply_reload(externref.as_bytes()),
            Err(ScriptError::Load(msg)) if msg == "module uses externref (not supported)"
        ));
        b.apply_reload(BASE.as_bytes()).unwrap();
        assert!(b.live.fuel.get(&mut b.live.store).i64().is_some());
        tick_at(&mut b, 1);
        assert!(b.live.fuel_left() < WasmConfig::engine().fuel_per_callback);
    }

    /// The recursion module of the depth-counter spec (#172):
    /// `on_switch_edge(n, _)` calls `$r(n)`, which keeps `locals` loaded
    /// i32 locals live across its self-call `$r(n - 1)`.
    fn recursion_wat(locals: u32) -> String {
        use std::fmt::Write as _;
        let mut body = String::new();
        for i in 1..=locals {
            let _ = write!(
                body,
                "(local.set {i} (i32.load offset={} (i32.const 0)))",
                (i % 8000) * 4
            );
        }
        body.push_str("(if (local.get 0) (then (call $r (i32.sub (local.get 0) (i32.const 1)))))");
        let mut sum = "(local.get 0)".to_owned();
        for i in 1..=locals {
            sum = format!("(i32.add {sum} (local.get {i}))");
        }
        let _ = write!(body, "(global.set $g {sum})");
        let decl = if locals > 0 {
            format!("(local {})", "i32 ".repeat(locals as usize))
        } else {
            String::new()
        };
        format!(
            r#"(module
              (memory (export "memory") 1)
              (global $g (mut i32) (i32.const 0))
              (func $r (param i32) {decl} {body})
              (func (export "on_init"))
              (func (export "on_tick"))
              (func (export "on_switch_edge") (param i32 i32) (call $r (local.get 0))))"#
        )
    }

    /// SPEC §3.4, REQ-WEB-006 (acceptance 4): through the backend, the
    /// recursion completes for exactly n ≤ 2 338 / 711 / 229 / 78 / 15
    /// frames with 0 / 16 / 64 / 200 / 1 000 live locals; one more frame,
    /// and unbounded recursion, fault with the depth counter's error
    /// (never wasmtime's own stack-overflow trap), on a thread with only
    /// `MIN_HOST_STACK_BYTES` of stack.
    #[test]
    fn depth_counter_decides_the_stack_kill_point_spec_3_4() {
        std::thread::Builder::new()
            .stack_size(MIN_HOST_STACK_BYTES)
            .spawn(|| {
                for (locals, max) in [
                    (0u32, 2_338u16),
                    (16, 711),
                    (64, 229),
                    (200, 78),
                    (1_000, 15),
                ] {
                    let wat = recursion_wat(locals);
                    let new = || {
                        WasmScriptBackend::new(
                            wat.as_bytes(),
                            &NameTables::default(),
                            WasmConfig::default(),
                        )
                        .unwrap()
                    };
                    let mut b = new();
                    assert!(edge_ok(&mut b, 1, max), "L = {locals}: n = {max}");
                    assert!(edge_ok(&mut b, 2, max), "L = {locals}: n = {max} again");
                    for n in [max + 1, u16::MAX] {
                        let mut b = new();
                        assert!(!edge_ok(&mut b, 1, n), "L = {locals}: n = {n}");
                        assert_eq!(
                            b.last_error(),
                            Some(&ScriptError::Runtime(DEPTH_FAULT.into())),
                            "L = {locals}: n = {n}"
                        );
                        assert_eq!(b.live.why(), WHY_DEPTH);
                    }
                }
            })
            .unwrap()
            .join()
            .expect("no host stack overflow");
    }

    /// #173 KP-079 item 3: the `why` global classifies faults through the
    /// backend: the rewrite's fuel (`BudgetExceeded`), its depth counter
    /// (the depth message) and plain traps (the trap text, `why` 0).
    #[test]
    fn faults_are_classified_by_why_req_web_006() {
        let run = |tick_body: &str| {
            let wat = format!(
                r#"(module (memory (export "memory") 1)
                  (func $f (call $f))
                  (func (export "on_init")) (func (export "on_switch_edge") (param i32 i32))
                  (func (export "on_tick") {tick_body}))"#
            );
            let mut b = WasmScriptBackend::new(
                wat.as_bytes(),
                &NameTables::default(),
                WasmConfig::engine(),
            )
            .unwrap();
            tick_at(&mut b, 1);
            let why = b.live.why();
            (b.last_error().cloned(), why)
        };
        assert_eq!(
            run("(loop $l (br $l))"),
            (Some(ScriptError::BudgetExceeded), WHY_FUEL)
        );
        assert_eq!(
            run("(call $f)"),
            (Some(ScriptError::Runtime(DEPTH_FAULT.into())), WHY_DEPTH)
        );
        match run("unreachable") {
            (Some(ScriptError::Runtime(m)), 0) => assert!(m.contains("unreachable"), "{m}"),
            other => panic!("{other:?}"),
        }
        match run("(drop (i32.div_s (i32.const 1) (i32.const 0)))") {
            (Some(ScriptError::Runtime(m)), 0) => assert!(m.contains("divide by zero"), "{m}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(run(""), (None, 0));
    }

    /// S4-4, #173 KP-079 item 5: the exported start function runs right
    /// after instantiation with the fuel global at `fuel_per_callback - 1`
    /// and no callback charged; a fuel trap there is `BudgetExceeded`, a
    /// depth trap or any other trap a load error.
    #[test]
    fn start_function_runs_with_budget_minus_one_s4_4() {
        let module = |start: &str| {
            format!(
                r#"(module {ENTRY}
                  (global $s (export "s") (mut i32) (i32.const 0))
                  (func $f (call $f))
                  (func $start {start} (global.set $s (i32.const 7)))
                  (start $start))"#
            )
        };
        let cfg = WasmConfig::engine();
        let mut b =
            WasmScriptBackend::new(module("").as_bytes(), &NameTables::default(), cfg).unwrap();
        assert_eq!(global(&mut b, 0), 7, "the start function ran");
        // After the start-up call's 1: `i32.const`, `global.set` and the
        // function's own unit (as natively: see
        // `segment_initialisation_does_not_spend_the_start_budget`).
        assert_eq!(b.live.fuel_left(), cfg.fuel_per_callback - 1 - 3);
        assert_eq!(b.tick_budget.left(), TICK_BUDGET_UNITS);
        assert_eq!(b.live.depth.get(&mut b.live.store).i32(), Some(0));
        let load = |s: &str| {
            WasmScriptBackend::new(module(s).as_bytes(), &NameTables::default(), cfg).map(drop)
        };
        assert_eq!(load("(loop $l (br $l))"), Err(ScriptError::BudgetExceeded));
        assert_eq!(
            load("(call $f)"),
            Err(ScriptError::Load(DEPTH_FAULT.into()))
        );
        assert!(
            matches!(load("unreachable"), Err(ScriptError::Load(m)) if m.contains("unreachable"))
        );
    }

    /// SPEC §3.4, #173 KP-079 item 6: `id_of` charges exactly `len + 1`
    /// through the instrumentation's fuel global inside a callback, and a
    /// charge above what is left empties it and is a budget fault.
    #[test]
    fn id_of_charges_the_fuel_global_spec_3_4() {
        let module = |len: u32| {
            format!(
                r#"(module
                  (import "pinball" "id_of" (func $id_of (param i32 i32 i32) (result i32)))
                  (memory (export "memory") 1)
                  (data (i32.const 16) "kick_left")
                  (func (export "on_init")) (func (export "on_switch_edge") (param i32 i32))
                  (func (export "on_tick")
                    (drop (call $id_of (i32.const 1) (i32.const 16) (i32.const {len})))))"#
            )
        };
        let names = NameTables {
            coils: vec![("kick".into(), CoilId(12))],
            ..NameTables::default()
        };
        let cost = |len: u32, fuel: u64| {
            let cfg = WasmConfig {
                memory_limit_bytes: 2 << 20,
                fuel_per_callback: fuel,
            };
            let mut b = WasmScriptBackend::new(module(len).as_bytes(), &names, cfg).unwrap();
            tick_at(&mut b, 1);
            let left = b.live.fuel_left();
            (
                b.last_error().cloned(),
                TICK_BUDGET_UNITS - b.tick_budget.left(),
                left,
            )
        };
        let (e4, used4, left4) = cost(4, 100_000);
        let (e9, used9, _) = cost(9, 100_000);
        assert_eq!((e4, e9), (None, None));
        assert_eq!(used9 - used4, 5, "one unit per name byte");
        assert_eq!(left4, 100_000 - used4, "charged to the fuel global");
        // Smallest budget that completes; one less is a budget fault with
        // the fuel global emptied by the host.
        let min = (1..200u64).find(|f| cost(4, *f).0.is_none()).unwrap();
        assert_eq!(min, used4);
        assert_eq!(
            cost(4, min - 1),
            (Some(ScriptError::BudgetExceeded), min - 1, 0)
        );
    }

    /// #173 KP-079 item 7: `snapshot` / `roll_back` cover the module's own
    /// exported mutable globals (also one named like the
    /// instrumentation's, which the rewrite then renames) and never the
    /// instrumentation's fuel, why and depth globals.
    #[test]
    fn snapshot_skips_instrumentation_globals() {
        let wat = format!(
            r#"(module {ENTRY}
              (global (export "__khz_fuel") (mut i64) (i64.const 5))
              (global (export "g") (mut i32) (i32.const 6))
              (global (export "k") i32 (i32.const 1)))"#
        );
        let m = WasmScriptBackend::prepare(wat.as_bytes(), WasmConfig::engine()).unwrap();
        assert_eq!(m.names.fuel, "__khz_fuel_1");
        let ids = Arc::new(IdTables::new(&NameTables::default()));
        let mut live = Live::new(&m, &ids, &WasmConfig::engine()).unwrap();
        assert_eq!(live.globals.len(), 2, "the module's two mutable globals");
        let snap = live.snapshot();
        assert_eq!(snap.globals.len(), 2);
        for g in live.globals.clone() {
            let v = match g.get(&mut live.store) {
                Val::I64(_) => Val::I64(-1),
                _ => Val::I32(-1),
            };
            g.set(&mut live.store, v).unwrap();
        }
        live.begin(1234).unwrap();
        live.why.set(&mut live.store, Val::I32(WHY_DEPTH)).unwrap();
        live.roll_back(snap);
        let own: Vec<Option<i64>> = live
            .globals
            .clone()
            .into_iter()
            .map(|g| match g.get(&mut live.store) {
                Val::I64(v) => Some(v),
                Val::I32(v) => Some(i64::from(v)),
                _ => None,
            })
            .collect();
        assert_eq!(own, [Some(5), Some(6)]);
        assert_eq!(live.fuel_left(), 1234, "fuel global untouched");
        assert_eq!(live.why(), WHY_DEPTH, "why global untouched");
    }

    /// D10, SPEC §3.4: hot reload of instrumented modules carries state
    /// through `save_state` / `alloc_state` / `restore_state`, each run
    /// through the fuel global; a `restore_state` that runs out of fuel
    /// fails the swap with `BudgetExceeded` and the old instance's module
    /// globals are rolled back.
    #[test]
    fn hot_reload_carries_state_through_instrumented_hooks() {
        let module = |restore: &str| {
            format!(
                r#"(module
                  (memory (export "memory") 1)
                  (global $n (export "n") (mut i32) (i32.const 0))
                  (func (export "on_init"))
                  (func (export "on_tick") (global.set $n (i32.add (global.get $n) (i32.const 1))))
                  (func (export "on_switch_edge") (param i32 i32))
                  (func (export "save_state") (result i64)
                    (i32.store (i32.const 100) (global.get $n))
                    (global.set $n (i32.const 99))
                    (i64.or (i64.shl (i64.const 100) (i64.const 32)) (i64.const 4)))
                  (func (export "alloc_state") (param i32) (result i32) (i32.const 200))
                  (func (export "restore_state") (param i32 i32)
                    {restore}
                    (global.set $n (i32.load (local.get 0)))))"#
            )
        };
        let cfg = WasmConfig::engine();
        let mut b =
            WasmScriptBackend::new(module("").as_bytes(), &NameTables::default(), cfg).unwrap();
        for t in 1..=3 {
            tick_at(&mut b, t);
        }
        assert_eq!(global(&mut b, 0), 3);
        assert_eq!(
            b.apply_reload(module("(loop $l (br $l))").as_bytes()),
            Err(ScriptError::BudgetExceeded)
        );
        assert_eq!(global(&mut b, 0), 3, "save_state's change rolled back");
        b.apply_reload(module("").as_bytes()).unwrap();
        assert_eq!(global(&mut b, 0), 3, "state carried");
        tick_at(&mut b, 4);
        assert_eq!(global(&mut b, 0), 4);
        assert!(!b.is_faulted());
    }

    proptest! {
        /// D10 item 2: the backstop is at least `BACKSTOP_FUEL_MULTIPLE`
        /// times the budget plus the extra, monotonic, and saturates.
        #[test]
        fn backstop_is_a_saturating_multiple_d10(a in any::<u64>(), b in any::<u64>()) {
            let (lo, hi) = (a.min(b), a.max(b));
            prop_assert!(backstop(lo) <= backstop(hi));
            prop_assert_eq!(
                backstop(a),
                a.saturating_mul(BACKSTOP_FUEL_MULTIPLE).saturating_add(BACKSTOP_FUEL_EXTRA)
            );
            prop_assert!(backstop(a) >= BACKSTOP_FUEL_EXTRA);
        }
    }

    /// #173 KP-079: the `why` global decides first; otherwise the trap.
    #[test]
    fn classify_errors() {
        let unreachable = || wasmtime::Error::from(Trap::UnreachableCodeReached);
        assert_eq!(
            classify(&Trap::OutOfFuel.into(), 0),
            ScriptError::BudgetExceeded
        );
        assert!(
            matches!(classify(&wasmtime::Error::msg("x"), 0), ScriptError::Runtime(m) if m == "x")
        );
        assert_eq!(
            classify(&unreachable(), WHY_FUEL),
            ScriptError::BudgetExceeded
        );
        assert_eq!(
            classify(&unreachable(), WHY_DEPTH),
            ScriptError::Runtime(DEPTH_FAULT.into())
        );
        assert!(DEPTH_FAULT.contains("stack"));
        assert!(
            matches!(classify(&unreachable(), 0), ScriptError::Runtime(m) if m.contains("unreachable"))
        );
        assert_eq!(
            classify(&wasmtime::Error::msg("x"), 7),
            ScriptError::Runtime("x".into())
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
