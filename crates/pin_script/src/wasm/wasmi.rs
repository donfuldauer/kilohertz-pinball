//! The web Wasm rules backend (#174 KP-080, D10 amended, SPEC §3.4,
//! REQ-WEB-003, REQ-WEB-006): [`WasmiBackend`] runs the same load-time
//! instrumented rules module as the native `WasmScriptBackend`,
//! in wasmi 2.0.3 instead of wasmtime.
//!
//! # What decides a kill point
//!
//! The module is rewritten at load time by [`super::instrument`] exactly as
//! natively (same pre-scan, ABI checks, memory-section workaround and
//! rewrite), so its own fuel global (wasmtime's cost model) and its
//! weighted call-depth counter decide every kill point, and the `why`
//! global says which one fired. wasmi's own limits are backstops only:
//!
//! * wasmi's fuel is set before every guest call to
//!   `BACKSTOP_FUEL_MULTIPLE × budget + BACKSTOP_FUEL_EXTRA` of its own units,
//!   sized from the measured worst ratio of wasmi fuel to the rewrite's
//!   fuel (DECISIONS "#174 KP-080 — wasmi fuel backstop"), so it never runs
//!   out first;
//! * wasmi's recursion and value-stack limits (`MAX_RECURSION_DEPTH`,
//!   `MAX_STACK_HEIGHT_BYTES`) sit far above anything the depth counter
//!   admits ([`super::instrument::DEPTH_LIMIT_BYTES`] of estimated frame
//!   bytes, at least 64 bytes per frame: at most 4 096 frames).
//!
//! # Same behaviour as native
//!
//! Load errors have the native classes and texts (the load pipeline is the
//! same code). Per callback the backend does what
//! `WasmScriptBackend` does: pending tilt releases first, nothing
//! while faulted, the D45 per-tick allowance ([`crate::budget::TickBudget`])
//! shared by `on_switch_edge` and `on_tick` (`on_init` is not counted), the
//! command-queue rollback and held-coil release on a fault, and the fault
//! classification: a host-function trap (its `HostTrap::text`, or
//! `BudgetExceeded` when `id_of`'s fuel charge empties the fuel), then the
//! `why` global (`BudgetExceeded`; `Runtime(DEPTH_FAULT)`), then the wasmi
//! trap (`OutOfFuel` → `BudgetExceeded`; any other trap → `Runtime` with
//! wasmtime's text for the same trap, `"wasm trap: <message>"`).
//!
//! The 18 `pinball` imports are thin wrappers over the engine-neutral
//! `host_core` module (no rule logic here). There is no hot reload on the
//! web: [`TableScriptBackend::apply_reload`] always fails.
//!
//! # Allocation (R4, REQ-WEB-003)
//!
//! Everything a callback touches is created in [`WasmiBackend::new`]: the
//! engine (one per backend, so its stack cache is never shared), the
//! linker, the store, the typed entry points and the control globals.
//! The store reserves backing capacity for each guest memory and table at
//! instantiation (R4, #492). The declared minimum remains the visible size.
//! wasmi's value stack is pre-sized (`MIN_STACK_HEIGHT_BYTES`) and its
//! call-frame stack is grown once at load to more frames than the depth
//! counter admits, then cached by the engine, so a callback that succeeds
//! allocates nothing. Fault paths (errors, trap texts) may allocate.
//!
//! The `auto-dispatch` wasmi feature (pinned at the workspace root) must
//! stay on: without it a wasm32 build dispatches through real calls and a
//! long-running callback overflows the browser's stack (S4 §6.4).

use super::abi::{self, MODULE};
use super::host_core::{self, GuestMemory, HostCore, HostTrap, IdTables, QueueMark};
use super::instrument::{self, Names, WHY_DEPTH, WHY_FUEL};
use super::prescan::precheck;
use super::{DEPTH_FAULT, MAX_TABLE_ELEMENTS, MAX_TABLES, WasmConfig, load, memory};
use crate::NameTables;
use crate::budget::TickBudget;
use ::wasmi::errors::LimiterError;
use ::wasmi::{
    Caller, CompilationMode, Config, Engine, Error, Global, Linker, Memory, Module, Mutability,
    ResourceLimiter, Store, StoreLimits, StoreLimitsBuilder, TrapCode, TypedFunc, Val, ValType,
};
use pin_core::ids::SwitchId;
use pin_core::{HostCtx, ScriptError, SwitchEdge, TableScriptBackend};
use std::fmt;
use std::sync::Arc;

/// wasmi's own fuel before a guest call is `BACKSTOP_FUEL_MULTIPLE ×` the
/// call's budget `+` [`BACKSTOP_FUEL_EXTRA`] (D10: a backstop only). The
/// worst measured ratio of wasmi fuel to the rewrite's fuel is 7 239 (a
/// loop of 1 446 empty loops); this keeps a 2× margin over it (DECISIONS
/// "#174 KP-080 — wasmi fuel backstop").
const BACKSTOP_FUEL_MULTIPLE: u64 = 16_384;

/// Constant part of the wasmi fuel backstop: covers the fixed cost of a
/// call whose budget is tiny.
const BACKSTOP_FUEL_EXTRA: u64 = 4 << 20;

/// wasmi's call-depth limit, frames: a backstop far above the at most
/// 4 096 frames the instrumentation's depth counter admits.
const MAX_RECURSION_DEPTH: usize = 100_000;

/// wasmi's value-stack limit, bytes: a backstop far above what the frames
/// the depth counter admits can use (its weight counts 16 bytes per value
/// slot, wasmi uses 8).
const MAX_STACK_HEIGHT_BYTES: usize = 64 << 20;

/// wasmi's initial value-stack size, bytes, allocated once at load so no
/// callback grows it: more than the depth counter's
/// [`super::instrument::DEPTH_LIMIT_BYTES`] of estimated frame bytes need.
const MIN_STACK_HEIGHT_BYTES: usize = 256 * 1024;

/// Frames the load-time warm-up call nests (see [`warm_up`]): more than the
/// depth counter admits (`DEPTH_LIMIT_BYTES / 64 = 4 096`).
const WARM_UP_FRAMES: i32 = 4_200;

/// The wasmi fuel set before a guest call whose own budget is `budget`.
fn backstop(budget: u64) -> u64 {
    budget
        .saturating_mul(BACKSTOP_FUEL_MULTIPLE)
        .saturating_add(BACKSTOP_FUEL_EXTRA)
}

/// The wasmi engine configuration (see the module docs): wasmi's fuel on
/// (backstop), eager compilation (nothing is translated, and no fuel is
/// charged for translation, during a callback), the pre-sized value stack,
/// the backstop stack limits, and the proposals the native engine refuses
/// switched off (wasmi 2.0.3 without its `simd` feature has no SIMD).
fn config() -> Config {
    let mut c = Config::default();
    c.consume_fuel(true)
        .compilation_mode(CompilationMode::Eager)
        .wasm_tail_call(false)
        .wasm_extended_const(false)
        .wasm_multi_memory(false)
        .wasm_custom_page_sizes(false)
        .wasm_wide_arithmetic(false)
        .set_max_recursion_depth(MAX_RECURSION_DEPTH)
        // Raise the maximum before the minimum (wasmi checks min <= max).
        .set_max_stack_height(MAX_STACK_HEIGHT_BYTES)
        .set_min_stack_height(MIN_STACK_HEIGHT_BYTES);
    c
}

/// The store limits of one instance, exactly as natively (D25).
fn limits(cfg: &WasmConfig) -> ReservedLimits {
    let limits = StoreLimitsBuilder::new()
        .memory_size(cfg.memory_limit_bytes)
        .table_elements(MAX_TABLE_ELEMENTS)
        .tables(MAX_TABLES)
        .memories(1)
        .instances(1)
        .trap_on_grow_failure(false)
        .build();
    ReservedLimits {
        limits,
        // Guest memory grows only in whole 64 KiB pages (custom pages off).
        bytes: cfg.memory_limit_bytes / 65_536 * 65_536,
    }
}

/// The patched wasmi_core clips these load-time reservations to each
/// declared maximum. StoreLimits still decides every size change, including
/// denied growth returning -1 (no trap and no failure hook side effects).
#[derive(Debug)]
struct ReservedLimits {
    limits: StoreLimits,
    bytes: usize,
}

impl ResourceLimiter for ReservedLimits {
    fn memory_reservation(&self) -> usize {
        self.bytes
    }

    fn table_reservation(&self) -> usize {
        MAX_TABLE_ELEMENTS
    }

    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> Result<bool, LimiterError> {
        self.limits.memory_growing(current, desired, maximum)
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> Result<bool, LimiterError> {
        self.limits.table_growing(current, desired, maximum)
    }

    fn instances(&self) -> usize {
        self.limits.instances()
    }

    fn memories(&self) -> usize {
        self.limits.memories()
    }

    fn tables(&self) -> usize {
        self.limits.tables()
    }
}

/// What a host function recorded when it failed the guest call.
#[derive(Copy, Clone, Debug, PartialEq)]
enum Recorded {
    /// A host-function trap (argument validation, `id_of` checks, a context
    /// import outside a callback).
    Trap(HostTrap),
    /// `id_of`'s fuel charge emptied the instrumentation's fuel global.
    OutOfFuel,
}

/// The data of the backend's store.
struct Data {
    /// The engine-neutral host state (context, bookkeeping, names).
    core: HostCore,
    /// The store's resource limits.
    limits: ReservedLimits,
    /// The instance's exported memory, set before any guest code runs.
    memory: Option<Memory>,
    /// The instrumentation's fuel global, set before any guest code runs.
    fuel: Option<Global>,
    /// What a host function recorded in the current guest call.
    recorded: Option<Recorded>,
}

impl Data {
    /// Records `r` for [`WasmiBackend::classify`] and returns the wasmi
    /// error that unwinds the guest (allocates: fault path only).
    fn fail(&mut self, r: Recorded) -> Error {
        self.recorded = Some(r);
        match r {
            Recorded::Trap(t) => Error::new(t.text()),
            Recorded::OutOfFuel => Error::from(TrapCode::OutOfFuel),
        }
    }
}

/// Guest memory and fuel of one `id_of` call.
struct CallerMemory<'a, 'b> {
    caller: &'a mut Caller<'b, Data>,
}

impl GuestMemory for CallerMemory<'_, '_> {
    type Error = Recorded;

    fn trap(t: HostTrap) -> Recorded {
        Recorded::Trap(t)
    }

    fn size(&mut self) -> Option<usize> {
        let mem = self.caller.data().memory?;
        Some(mem.data_size(&*self.caller))
    }

    /// Charges the instrumentation's fuel global (read clamped at 0, as
    /// natively); a charge above what is left sets it to 0 and fails.
    fn charge(&mut self, units: u64) -> Result<(), Recorded> {
        let Some(g) = self.caller.data().fuel else {
            return Err(Recorded::OutOfFuel);
        };
        let left = match g.get(&*self.caller) {
            Val::I64(v) => u64::try_from(v).unwrap_or(0),
            _ => 0,
        };
        let (rest, r) = match left.checked_sub(units) {
            Some(rest) => (rest, Ok(())),
            None => (0, Err(Recorded::OutOfFuel)),
        };
        // The global's type was checked at load (`i64`, mutable), and
        // `rest <= left <= i64::MAX`.
        let _ = g.set(&mut *self.caller, Val::I64(rest.cast_signed()));
        r
    }

    fn with_name<R>(
        &mut self,
        start: usize,
        len: usize,
        f: impl FnOnce(&[u8], &IdTables) -> R,
    ) -> R {
        let mem = self
            .caller
            .data()
            .memory
            .expect("host_core::id_of calls size() before with_name()");
        let (data, st) = mem.data_and_store_mut(&mut *self.caller);
        f(&data[start..start + len], &st.core.names)
    }
}

/// `id_of(kind, name_ptr, name_len)`.
fn id_of(mut c: Caller<'_, Data>, kind: i32, ptr: i32, len: i32) -> Result<i32, Error> {
    let r = host_core::id_of(&mut CallerMemory { caller: &mut c }, kind, ptr, len);
    r.map_err(|r| c.data_mut().fail(r))
}

/// Registers every `pinball` import in `l` (the 17 plain imports are
/// [`HostCore`] methods; a [`HostTrap`] is recorded and unwinds the guest).
fn define(l: &mut Linker<Data>) -> Result<(), Error> {
    type C<'a> = Caller<'a, Data>;
    type R<T = ()> = Result<T, Error>;
    fn host<T>(c: &mut C<'_>, f: impl FnOnce(&mut HostCore) -> Result<T, HostTrap>) -> R<T> {
        let d = c.data_mut();
        f(&mut d.core).map_err(|t| d.fail(Recorded::Trap(t)))
    }
    l.func_wrap(MODULE, "pulse_coil", |mut c: C, coil: i32, ms: i32| -> R {
        host(&mut c, |h| h.pulse_coil(coil, ms))
    })?;
    l.func_wrap(MODULE, "hold_coil", |mut c: C, coil: i32, on: i32| -> R {
        host(&mut c, |h| h.hold_coil(coil, on))
    })?;
    l.func_wrap(MODULE, "set_magnet", |mut c: C, m: i32, p: f32| -> R {
        host(&mut c, |h| h.set_magnet(m, p))
    })?;
    l.func_wrap(MODULE, "set_zipper", |mut c: C, f: i32, on: i32| -> R {
        host(&mut c, |h| h.set_zipper(f, on))
    })?;
    l.func_wrap(MODULE, "set_diverter", |mut c: C, d: i32, on: i32| -> R {
        host(&mut c, |h| h.set_diverter(d, on))
    })?;
    l.func_wrap(MODULE, "spawn_ball", |mut c: C, d: i32, p: i32| -> R {
        host(&mut c, |h| h.spawn_ball(d, p))
    })?;
    l.func_wrap(MODULE, "set_lamp", |mut c: C, lamp: i32, i: f32| -> R {
        host(&mut c, |h| h.set_lamp(lamp, i))
    })?;
    l.func_wrap(
        MODULE,
        "set_gi_tint",
        |mut c: C, r: f32, g: f32, b: f32, a: f32| -> R {
            host(&mut c, |h| h.set_gi_tint(r, g, b, a))
        },
    )?;
    l.func_wrap(MODULE, "set_score", |mut c: C, p: i32, s: i64| -> R {
        host(&mut c, |h| h.set_score(p, s))
    })?;
    l.func_wrap(MODULE, "show_scene", |mut c: C, s: i32| -> R {
        host(&mut c, |h| h.show_scene(s))
    })?;
    l.func_wrap(MODULE, "play_sound", |mut c: C, s: i32, g: f32| -> R {
        host(&mut c, |h| h.play_sound(s, g))
    })?;
    l.func_wrap(MODULE, "persist_set", |mut c: C, k: i32, v: i64| -> R {
        host(&mut c, |h| h.persist_set(k, v))
    })?;
    l.func_wrap(MODULE, "persist_get", |mut c: C, k: i32| -> R<i64> {
        host(&mut c, |h| h.persist_get(k))
    })?;
    l.func_wrap(MODULE, "switch", |mut c: C, s: i32| -> R<i32> {
        host(&mut c, |h| h.switch(s))
    })?;
    l.func_wrap(MODULE, "tick", |mut c: C| -> R<i64> {
        host(&mut c, HostCore::tick)
    })?;
    l.func_wrap(MODULE, "balls_in_play", |mut c: C| -> R<i32> {
        host(&mut c, HostCore::balls_in_play)
    })?;
    l.func_wrap(MODULE, "random", |mut c: C, m: i64, n: i64| -> R<i64> {
        host(&mut c, |h| h.random(m, n))
    })?;
    l.func_wrap(MODULE, "id_of", id_of)?;
    Ok(())
}

/// A binary module exporting `w(n)`, which recurses `n` frames deep.
fn warm_up_module() -> Vec<u8> {
    use wasm_encoder::{
        BlockType, CodeSection, ExportKind, ExportSection, Function, FunctionSection,
        Instruction as I, TypeSection, ValType as V,
    };
    let mut types = TypeSection::new();
    types.ty().function([V::I32], []);
    let mut funcs = FunctionSection::new();
    funcs.function(0);
    let mut exports = ExportSection::new();
    exports.export("w", ExportKind::Func, 0);
    let mut body = Function::new([]);
    body.instruction(&I::LocalGet(0))
        .instruction(&I::If(BlockType::Empty))
        .instruction(&I::LocalGet(0))
        .instruction(&I::I32Const(1))
        .instruction(&I::I32Sub)
        .instruction(&I::Call(0))
        .instruction(&I::End)
        .instruction(&I::End);
    let mut code = CodeSection::new();
    code.function(&body);
    let mut m = wasm_encoder::Module::new();
    m.section(&types)
        .section(&funcs)
        .section(&exports)
        .section(&code);
    m.finish()
}

/// Grows `engine`'s cached execution stack once, at load: a call nesting
/// [`WARM_UP_FRAMES`] frames leaves a call-frame stack with room for more
/// frames than the depth counter admits, which the engine then reuses for
/// every guest call (R4: no callback grows it).
fn warm_up(engine: &Engine) -> Result<(), Error> {
    let module = Module::new(engine, &warm_up_module()[..])?;
    let mut store = Store::new(engine, ());
    store.set_fuel(u64::MAX)?;
    let instance = Linker::new(engine).instantiate_and_start(&mut store, &module)?;
    instance
        .get_typed_func::<i32, ()>(&store, "w")?
        .call(&mut store, WARM_UP_FRAMES)
}

/// wasmtime's message for the same trap (`wasm trap: <message>`), so the
/// fault texts equal native ones.
fn trap_text(t: TrapCode) -> String {
    let msg = match t {
        // wasmi 2.0.3 appends " 2" to this one.
        TrapCode::IndirectCallToNull => "uninitialized element",
        other => other.trap_message(),
    };
    format!("wasm trap: {msg}")
}

/// A trap while loading (the start function): a `Runtime` fault is a load
/// error, anything else (a budget fault) stays as it is.
fn load_fault(e: ScriptError) -> ScriptError {
    match e {
        ScriptError::Runtime(msg) => ScriptError::Load(msg),
        other => other,
    }
}

/// Which guest entry point to call.
#[derive(Copy, Clone)]
enum Entry {
    Init,
    Tick,
    Switch(i32, i32),
}

/// The wasmi rules backend (the web's Wasm [`TableScriptBackend`]). See the
/// module docs.
pub struct WasmiBackend {
    store: Store<Data>,
    memory: Memory,
    on_init: TypedFunc<(), ()>,
    on_tick: TypedFunc<(), ()>,
    on_switch: TypedFunc<(i32, i32), ()>,
    /// The instrumentation's fuel global (`i64`, the fuel left).
    fuel: Global,
    /// The instrumentation's `why` global (`i32`: 0, [`WHY_FUEL`] or
    /// [`WHY_DEPTH`]).
    why: Global,
    /// The instrumentation's call-depth global (`i32`, estimated bytes).
    depth: Global,
    cfg: WasmConfig,
    /// The per-tick fuel allowance shared by a tick's callbacks (D45).
    tick_budget: TickBudget,
    faulted: bool,
    fault_count: u32,
    last_error: Option<ScriptError>,
}

impl fmt::Debug for WasmiBackend {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WasmiBackend")
            .field("cfg", &self.cfg)
            .field("faulted", &self.faulted)
            .field("fault_count", &self.fault_count)
            .field("overflow_count", &self.overflow_count())
            .field("tick_budget_left", &self.tick_budget.left())
            .field("last_error", &self.last_error)
            .finish_non_exhaustive()
    }
}

/// Looks up the instrumentation's control global `name` and checks it is a
/// mutable global of type `ty`.
fn control(
    instance: &::wasmi::Instance,
    store: &Store<Data>,
    name: &str,
    ty: ValType,
) -> Result<Global, ScriptError> {
    instance
        .get_global(store, name)
        .filter(|g| {
            let t = g.ty(store);
            t.content() == ty && t.mutability() == Mutability::Var
        })
        .ok_or_else(|| load(format_args!("instrumentation: missing global {name}")))
}

impl WasmiBackend {
    /// Checks, instruments, compiles and instantiates `module` (binary
    /// Wasm; WAT text too when the `wasmtime` feature is on), then runs the
    /// module's start function, if any, under a fresh budget; no callback
    /// is called yet. The same pipeline as
    /// `WasmScriptBackend::prepare` and `new`.
    ///
    /// # Errors
    /// Exactly the native classes and texts: `Load` for invalid bytes, a
    /// module above the size limits, unknown or mistyped imports, missing
    /// or mistyped exports, too many/too large tables, a module using
    /// `externref` (refused first by `abi::check_module` with `module uses
    /// externref (not supported)`), any other module the rewrite refuses
    /// (`"instrumentation: ..."`) and a trapping start function;
    /// `MemoryLimit` for a declared initial memory above the cap;
    /// `BudgetExceeded` when the start function runs out of fuel.
    pub fn new(module: &[u8], names: &NameTables, cfg: WasmConfig) -> Result<Self, ScriptError> {
        let (bin, _usage) = precheck(module)?;
        let resources = abi::check_module(&bin)?;
        abi::check_resources(&resources, &cfg)?;
        // The same memory-section workaround as natively (#173 KP-079): the
        // rewrite sees initial sizes clamped to its cap, the compiled module
        // gets the original memory section back, and the cap is
        // `cfg.memory_limit_bytes` (StoreLimits).
        let rewrite_input = memory::clamp_initial(&bin).map_err(load)?;
        let out = instrument::instrument(
            &rewrite_input,
            &instrument::Config::engine(cfg.fuel_per_callback),
        )
        .map_err(|e| load(format_args!("instrumentation: {e}")))?;
        let bytes = memory::restore_section(&out.bytes, &bin).map_err(load)?;
        let engine = Engine::new(&config());
        let module = Module::new(&engine, &bytes[..]).map_err(load)?;
        warm_up(&engine).map_err(|e| load(format_args!("wasmi warm-up: {e}")))?;
        let names = Arc::new(IdTables::new(names));
        Self::instantiate(&engine, &module, &out.names, names, cfg)
    }

    /// Instantiates the instrumented `module` (nothing runs), resolves the
    /// entry points and control globals, then runs the exported start
    /// function, if any, with the fuel global at `fuel_per_callback - 1`
    /// (as natively).
    fn instantiate(
        engine: &Engine,
        module: &Module,
        names: &Names,
        ids: Arc<IdTables>,
        cfg: WasmConfig,
    ) -> Result<Self, ScriptError> {
        let data = Data {
            core: HostCore::new(ids),
            limits: limits(&cfg),
            memory: None,
            fuel: None,
            recorded: None,
        };
        let mut store = Store::new(engine, data);
        store.limiter(|d| &mut d.limits);
        let mut linker = Linker::new(engine);
        define(&mut linker).map_err(load)?;
        store
            .set_fuel(backstop(cfg.fuel_per_callback))
            .map_err(load)?;
        // The instrumented module has no start section: nothing runs here.
        let instance = match linker.instantiate_and_start(&mut store, module) {
            Ok(i) => i,
            Err(e) => {
                let mut fault = None;
                return Err(load_fault(classify(&e, &mut fault, 0)));
            }
        };
        let memory = instance
            .get_memory(&store, "memory")
            .ok_or_else(|| load("module exports no memory named \"memory\""))?;
        let fuel = control(&instance, &store, &names.fuel, ValType::I64)?;
        let why = control(&instance, &store, &names.why, ValType::I32)?;
        let depth = control(&instance, &store, &names.depth, ValType::I32)?;
        // `id_of` reads memory and charges the fuel global, also in the
        // start function.
        store.data_mut().memory = Some(memory);
        store.data_mut().fuel = Some(fuel);
        let typed = |e: Error| load(format_args!("{e}"));
        let on_init = instance
            .get_typed_func::<(), ()>(&store, "on_init")
            .map_err(typed)?;
        let on_tick = instance
            .get_typed_func::<(), ()>(&store, "on_tick")
            .map_err(typed)?;
        let on_switch = instance
            .get_typed_func::<(i32, i32), ()>(&store, "on_switch_edge")
            .map_err(typed)?;
        let start = match &names.start {
            Some(name) => Some(
                instance
                    .get_typed_func::<(), ()>(&store, name)
                    .map_err(typed)?,
            ),
            None => None,
        };
        let mut b = Self {
            store,
            memory,
            on_init,
            on_tick,
            on_switch,
            fuel,
            why,
            depth,
            cfg,
            tick_budget: TickBudget::new(),
            faulted: false,
            fault_count: 0,
            last_error: None,
        };
        if let Some(start) = start {
            // The rewrite already initialises the fuel global to
            // `fuel_per_callback - 1`; set it explicitly anyway.
            b.begin(cfg.fuel_per_callback.saturating_sub(1));
            if let Err(e) = start.call(&mut b.store, ()) {
                let why = b.why();
                return Err(load_fault(b.classify(&e, why)));
            }
        }
        Ok(b)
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
        self.store.data().core.book.overflow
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
        self.memory.data_size(&self.store)
    }

    /// Prepares one guest call with `budget` fuel (the instrumentation's
    /// `begin`, as direct global writes): fuel global = `budget`, `why` and
    /// the depth counter = 0, nothing recorded, wasmi's fuel = the
    /// backstop. Allocation-free; the globals' types were checked at load,
    /// and fuel metering is on, so none of the writes can fail.
    fn begin(&mut self, budget: u64) {
        let fuel = i64::try_from(budget).unwrap_or(i64::MAX);
        let _ = self.fuel.set(&mut self.store, Val::I64(fuel));
        let _ = self.why.set(&mut self.store, Val::I32(0));
        let _ = self.depth.set(&mut self.store, Val::I32(0));
        self.store.data_mut().recorded = None;
        let _ = self.store.set_fuel(backstop(budget));
    }

    /// The fuel global, clamped at 0 (as natively).
    fn fuel_left(&self) -> u64 {
        match self.fuel.get(&self.store) {
            Val::I64(v) => u64::try_from(v).unwrap_or(0),
            _ => 0,
        }
    }

    /// The `why` global.
    fn why(&self) -> i32 {
        match self.why.get(&self.store) {
            Val::I32(v) => v,
            _ => 0,
        }
    }

    /// [`classify`] with what the host functions recorded in this call.
    fn classify(&mut self, e: &Error, why: i32) -> ScriptError {
        classify(e, &mut self.store.data_mut().recorded, why)
    }

    fn run(&mut self, entry: Entry, ctx: &mut HostCtx) {
        // Tilt releases still owed from a fault go ahead of the callback's
        // own commands and outside its rollback mark.
        let book = &mut self.store.data_mut().core.book;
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
                self.store.data_mut().core.book.release_holds(ctx.cmd);
                self.fault(ScriptError::BudgetExceeded);
                return;
            }
            fuel = self.tick_budget.grant(fuel);
        }
        let mark = QueueMark::new(ctx.cmd, self.store.data().core.book.overflow);
        self.begin(fuel);
        self.store.data_mut().core.enter(ctx);
        let r = match entry {
            Entry::Init => self.on_init.call(&mut self.store, ()),
            Entry::Tick => self.on_tick.call(&mut self.store, ()),
            Entry::Switch(id, closed) => self.on_switch.call(&mut self.store, (id, closed)),
        };
        // The exact fuel the call used, from the fuel global (host-side
        // charges are already deducted; clamped at 0, so a call that ran
        // out used its whole grant).
        let used = fuel.saturating_sub(self.fuel_left());
        let why = self.why();
        self.store.data_mut().core.leave();
        if counted {
            self.tick_budget.consume(used);
        }
        if let Err(e) = r {
            let err = self.classify(&e, why);
            let book = &mut self.store.data_mut().core.book;
            mark.rollback(ctx.cmd, book);
            book.release_holds(ctx.cmd);
            self.fault(err);
        }
    }

    /// Enters the tilt state with `e`.
    fn fault(&mut self, e: ScriptError) {
        self.faulted = true;
        self.fault_count = self.fault_count.saturating_add(1);
        self.last_error = Some(e);
    }
}

/// Maps a failed guest call to its fault, in this order: what a host
/// function recorded (taken: `OutOfFuel` → `BudgetExceeded`, a trap →
/// `Runtime` with its fixed text); then the instrumentation's `why`
/// ([`WHY_FUEL`] → `BudgetExceeded`, [`WHY_DEPTH`] → `Runtime(DEPTH_FAULT)`);
/// then the wasmi trap (`OutOfFuel`, the backstop → `BudgetExceeded`; any
/// other → `Runtime` with wasmtime's text for it; a non-trap error →
/// `Runtime` with its message).
fn classify(e: &Error, recorded: &mut Option<Recorded>, why: i32) -> ScriptError {
    match recorded.take() {
        Some(Recorded::OutOfFuel) => return ScriptError::BudgetExceeded,
        Some(Recorded::Trap(t)) => return ScriptError::Runtime(t.text().into_owned()),
        None => {}
    }
    match why {
        WHY_FUEL => return ScriptError::BudgetExceeded,
        WHY_DEPTH => return ScriptError::Runtime(DEPTH_FAULT.to_owned()),
        _ => {}
    }
    match e.as_trap_code() {
        Some(TrapCode::OutOfFuel) => ScriptError::BudgetExceeded,
        Some(t) => ScriptError::Runtime(trap_text(t)),
        None => ScriptError::Runtime(e.to_string()),
    }
}

impl TableScriptBackend for WasmiBackend {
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

    /// There is no hot reload on the web: always
    /// `Err(Load("hot reload is not available on the web"))`, and the
    /// running module keeps running.
    fn apply_reload(&mut self, _source: &[u8]) -> Result<(), ScriptError> {
        Err(ScriptError::Load(
            "hot reload is not available on the web".to_owned(),
        ))
    }
}

#[cfg(all(test, feature = "wasmtime"))]
mod tests {
    use super::*;
    use crate::budget::TICK_BUDGET_UNITS;
    use crate::wasm::{MIN_HOST_STACK_BYTES, WasmScriptBackend};
    use pin_core::{CoilId, HostCommandQueue, HostView, Pcg32, Rng, SeedableRng};
    use proptest::prelude::*;

    /// Every `pinball` import, then `extra`, the memory (with "kick" at
    /// 16) and the three callbacks; `on_tick` runs `tick`, `on_switch_edge`
    /// runs `edge`.
    fn module(tick: &str, edge: &str, extra: &str) -> String {
        format!(
            r#"(module
              (import "pinball" "pulse_coil" (func $pulse_coil (param i32 i32)))
              (import "pinball" "hold_coil" (func $hold_coil (param i32 i32)))
              (import "pinball" "set_magnet" (func $set_magnet (param i32 f32)))
              (import "pinball" "set_zipper" (func $set_zipper (param i32 i32)))
              (import "pinball" "set_diverter" (func $set_diverter (param i32 i32)))
              (import "pinball" "spawn_ball" (func $spawn_ball (param i32 i32)))
              (import "pinball" "set_lamp" (func $set_lamp (param i32 f32)))
              (import "pinball" "set_gi_tint" (func $set_gi_tint (param f32 f32 f32 f32)))
              (import "pinball" "set_score" (func $set_score (param i32 i64)))
              (import "pinball" "show_scene" (func $show_scene (param i32)))
              (import "pinball" "play_sound" (func $play_sound (param i32 f32)))
              (import "pinball" "persist_set" (func $persist_set (param i32 i64)))
              (import "pinball" "persist_get" (func $persist_get (param i32) (result i64)))
              (import "pinball" "switch" (func $switch (param i32) (result i32)))
              (import "pinball" "tick" (func $tick (result i64)))
              (import "pinball" "balls_in_play" (func $balls_in_play (result i32)))
              (import "pinball" "random" (func $random (param i64 i64) (result i64)))
              (import "pinball" "id_of" (func $id_of (param i32 i32 i32) (result i32)))
              (memory (export "memory") 1)
              (data (i32.const 16) "kick")
              (global $n (export "n") (mut i32) (i32.const 0))
              (func $e)
              (func $f (call $f))
              {extra}
              (func (export "on_init"))
              (func (export "on_tick") (local $i i32) {tick})
              (func (export "on_switch_edge") (param i32 i32) (local $i i32) {edge}))"#
        )
    }

    fn names() -> NameTables {
        NameTables {
            coils: vec![("kick".into(), CoilId(12))],
            ..NameTables::default()
        }
    }

    fn cfg(fuel: u64) -> WasmConfig {
        WasmConfig {
            memory_limit_bytes: 2 << 20,
            fuel_per_callback: fuel,
        }
    }

    fn wasmi(wat: &str, c: WasmConfig) -> WasmiBackend {
        WasmiBackend::new(wat.as_bytes(), &names(), c).unwrap_or_else(|e| panic!("{e:?}"))
    }

    /// One callback of a script.
    #[derive(Copy, Clone, Debug)]
    enum Cb {
        Init,
        Tick,
        Edge(u16, bool),
    }

    /// Runs `cb` in sim tick `tick` with a host PCG seeded from `tick`;
    /// returns the queue and the PCG's next draw.
    fn call(b: &mut dyn TableScriptBackend, tick: u64, cb: Cb) -> (HostCommandQueue, u32) {
        let view = HostView {
            tick,
            ..HostView::default()
        };
        let mut rng = Pcg32::seed_from_u64(tick);
        let mut cmd = HostCommandQueue::default();
        let mut ctx = HostCtx {
            view: &view,
            rng: &mut rng,
            cmd: &mut cmd,
        };
        match cb {
            Cb::Init => b.on_init(&mut ctx),
            Cb::Tick => b.on_tick(&mut ctx),
            Cb::Edge(id, closed) => {
                let e = if closed {
                    SwitchEdge::Closed
                } else {
                    SwitchEdge::Opened
                };
                b.on_switch_edge(SwitchId(id), e, &mut ctx);
            }
        }
        let next = rng.next_u32();
        (cmd, next)
    }

    fn tick(b: &mut WasmiBackend, t: u64) -> HostCommandQueue {
        call(b, t, Cb::Tick).0
    }

    /// Runs `script` on both backends and returns the two transcripts
    /// (queue, host RNG, faulted, fault and overflow counts, last error,
    /// memory size after every call).
    fn transcripts(wat: &str, c: WasmConfig, script: &[(u64, Cb)]) -> (Vec<String>, Vec<String>) {
        let n = WasmScriptBackend::new(wat.as_bytes(), &names(), c);
        let w = WasmiBackend::new(wat.as_bytes(), &names(), c);
        let (mut n, mut w) = match (n, w) {
            (Ok(n), Ok(w)) => (n, w),
            (n, w) => {
                return (
                    vec![format!("{:?}", n.map(drop))],
                    vec![format!("{:?}", w.map(drop))],
                );
            }
        };
        let mut tn = Vec::new();
        let mut tw = Vec::new();
        for &(t, cb) in script {
            let (q, r) = call(&mut n, t, cb);
            let s = (
                n.is_faulted(),
                n.fault_count(),
                n.overflow_count(),
                n.last_error().cloned(),
                n.memory_size(),
            );
            tn.push(format!("{q:?} rng={r} {s:?}"));
            let (q, r) = call(&mut w, t, cb);
            let s = (
                w.is_faulted(),
                w.fault_count(),
                w.overflow_count(),
                w.last_error().cloned(),
                w.memory_size(),
            );
            tw.push(format!("{q:?} rng={r} {s:?}"));
        }
        (tn, tw)
    }

    /// The default script: init, two ticks, an edge, two edges and a tick
    /// in one sim tick, a tick.
    const SCRIPT: &[(u64, Cb)] = &[
        (0, Cb::Init),
        (1, Cb::Tick),
        (2, Cb::Tick),
        (3, Cb::Edge(3, true)),
        (4, Cb::Edge(5, false)),
        (4, Cb::Edge(6, true)),
        (4, Cb::Tick),
        (5, Cb::Tick),
    ];

    fn assert_parity(wat: &str, c: WasmConfig, script: &[(u64, Cb)]) {
        let (n, w) = transcripts(wat, c, script);
        assert_eq!(n, w, "{wat:.200}");
    }

    // ---- the public API (D10) ----

    /// D10: the public API of a fresh backend; `Debug` hides the store.
    #[test]
    fn public_api_d10() {
        fn send<T: Send>() {}
        send::<WasmiBackend>();
        let c = cfg(5_000);
        let b = wasmi(&module("", "", ""), c);
        assert!(!b.is_faulted());
        assert_eq!(b.fault_count(), 0);
        assert_eq!(b.overflow_count(), 0);
        assert_eq!(b.last_error(), None);
        assert_eq!(b.config(), c);
        assert_eq!(b.memory_size(), 65_536);
        let d = format!("{b:?}");
        assert!(
            d.starts_with("WasmiBackend {") && d.ends_with(".. }"),
            "{d}"
        );
        assert!(d.contains("tick_budget_left: 200000"), "{d}");
    }

    /// D10: no hot reload on the web; the module keeps running.
    #[test]
    fn apply_reload_is_refused_d10() {
        let mut b = wasmi(&module("(global.set $n (i32.const 1))", "", ""), cfg(5_000));
        assert_eq!(
            b.apply_reload(module("", "", "").as_bytes()),
            Err(ScriptError::Load(
                "hot reload is not available on the web".into()
            ))
        );
        tick(&mut b, 1);
        assert!(!b.is_faulted());
    }

    /// D10, REQ-WEB-006: load errors have the native classes and texts
    /// (the same pipeline): invalid bytes, WAT text, ABI errors, memory
    /// above the cap, a module using `externref` (the fixed `abi::check_module`
    /// error), start-function faults.
    #[test]
    fn load_errors_equal_native_req_web_006() {
        let entry = r#"(memory (export "memory") 1)
            (func (export "on_init")) (func (export "on_tick"))
            (func (export "on_switch_edge") (param i32 i32))"#;
        let cases: Vec<Vec<u8>> = vec![
            b"".to_vec(),
            b"\0asm\x01\0\0\0garbage".to_vec(),
            b"(module".to_vec(),
            format!("(module {entry} (import \"pinball\" \"launch\" (func)))").into_bytes(),
            br#"(module (memory (export "memory") 1) (func (export "on_init")))"#.to_vec(),
            br#"(module (memory (export "memory") 300)
                (func (export "on_init")) (func (export "on_tick"))
                (func (export "on_switch_edge") (param i32 i32)))"#
                .to_vec(),
            format!("(module (global externref (ref.null extern)) {entry})").into_bytes(),
            format!("(module {entry} (table 5 funcref) (table 1 funcref) (table 1 funcref) (table 1 funcref) (table 1 funcref))").into_bytes(),
            format!("(module {entry} (func $s (loop $l (br $l))) (start $s))").into_bytes(),
            format!("(module {entry} (func $f (call $f)) (start $f))").into_bytes(),
            format!("(module {entry} (func $s unreachable) (start $s))").into_bytes(),
            format!(
                "(module (import \"pinball\" \"tick\" (func $t (result i64))) {entry} \
                 (func $s (drop (call $t))) (start $s))"
            )
            .into_bytes(),
            format!("(module {entry} (data (i32.const 65535) \"ab\"))").into_bytes(),
            format!("(module {entry} (global (export \"__khz_fuel\") (mut i64) (i64.const 1)))")
                .into_bytes(),
            wat::parse_str(format!("(module {entry})")).unwrap(),
        ];
        for m in &cases {
            let n = WasmScriptBackend::new(m, &names(), cfg(10_000)).map(drop);
            let w = WasmiBackend::new(m, &names(), cfg(10_000)).map(drop);
            assert_eq!(n, w, "{}", String::from_utf8_lossy(m));
        }
        // Spot checks of the classes.
        let load = |m: &[u8]| WasmiBackend::new(m, &names(), cfg(10_000)).map(drop);
        assert!(
            matches!(load(&cases[6]), Err(ScriptError::Load(m)) if m == "module uses externref (not supported)")
        );
        assert_eq!(load(&cases[5]), Err(ScriptError::MemoryLimit));
        assert_eq!(load(&cases[8]), Err(ScriptError::BudgetExceeded));
        assert_eq!(load(&cases[9]), Err(ScriptError::Load(DEPTH_FAULT.into())));
        assert_eq!(
            load(&cases[10]),
            Err(ScriptError::Load(
                "wasm trap: wasm `unreachable` instruction executed".into()
            ))
        );
        assert_eq!(
            load(&cases[11]),
            Err(ScriptError::Load(
                HostTrap::OutsideCallback.text().into_owned()
            ))
        );
        assert!(load(&cases[13]).is_ok());
    }

    proptest! {
        /// R11: `new` returns `Err`, never panics, on bounded random bytes
        /// (raw, and after a valid header).
        #[test]
        fn new_survives_random_bytes_r11(
            junk in proptest::collection::vec(any::<u8>(), 0..512)
        ) {
            prop_assert!(WasmiBackend::new(&junk, &names(), cfg(1_000)).is_err());
            let mut b = b"\0asm\x01\0\0\0".to_vec();
            b.extend_from_slice(&junk);
            // A random section stream is never a module with the three
            // callbacks and a memory.
            prop_assert!(WasmiBackend::new(&b, &names(), cfg(1_000)).is_err());
        }

        /// D10 item 4: the backstop is `16 384 × budget + 4 Mi`, monotonic and
        /// saturating.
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

    // ---- engine configuration and limits (D10, D25) ----

    /// D10 item 2: the wasmi config: fuel on, eager compilation, the
    /// pre-sized value stack and the backstop stack limits.
    #[test]
    fn config_values_d10() {
        let d = format!("{:?}", config());
        for want in [
            "max_recursion_depth: 100000",
            "min_stack_height: 262144",
            "max_stack_height: 67108864",
            "consume_fuel: true",
            "compilation_mode: Eager",
        ] {
            assert!(d.contains(want), "{want}: {d}");
        }
        // The depth counter admits at most DEPTH_LIMIT_BYTES / 64 frames.
        const FRAMES: usize = (instrument::DEPTH_LIMIT_BYTES / 64) as usize;
        const {
            assert!(MAX_RECURSION_DEPTH >= 16 * FRAMES);
            assert!(WARM_UP_FRAMES as usize > FRAMES);
            assert!(MIN_STACK_HEIGHT_BYTES >= instrument::DEPTH_LIMIT_BYTES as usize);
            assert!(MAX_STACK_HEIGHT_BYTES >= 64 * MIN_STACK_HEIGHT_BYTES);
        }
    }

    /// D10 item 2: the proposals native refuses are off in the wasmi
    /// engine too (wasmi alone refuses them, before any pre-scan).
    #[test]
    fn proposals_off_d10() {
        let engine = Engine::new(&config());
        for wat in [
            "(module (func (return_call 0)))",
            "(module (global i32 (i32.add (i32.const 1) (i32.const 2))))",
            "(module (memory 1) (memory 1))",
            "(module (memory 1 (pagesize 1)))",
            "(module (func (param i64 i64 i64 i64) (result i64 i64) \
             (i64.add128 (local.get 0) (local.get 1) (local.get 2) (local.get 3))))",
            "(module (func (drop (v128.const i64x2 0 0))))",
        ] {
            let bin = wat::parse_str(wat).unwrap_or_else(|e| panic!("{wat}: {e}"));
            assert!(Module::new(&engine, &bin[..]).is_err(), "{wat}");
        }
        let ok = wat::parse_str("(module (func (result i32) (i32.const 1)))").unwrap();
        assert!(Module::new(&engine, &ok[..]).is_ok());
    }

    /// D25 item 3: the store limits are native's: `memory.grow` past
    /// `memory_limit_bytes` and `table.grow` past `MAX_TABLE_ELEMENTS`
    /// return -1 without trapping, exactly as natively.
    #[test]
    fn store_limits_equal_native_d25() {
        let extra = r#"(table $t 1 funcref)
            (func $grow (param i32 i32)
              (global.set $n (memory.grow (local.get 0)))
              (if (i32.ne (global.get $n) (local.get 1)) (then unreachable)))"#;
        let tick_body = r#"
            (call $grow (i32.const 1) (i32.const 1))
            (call $grow (i32.const 1) (i32.const -1))
            (if (i32.ne (table.grow $t (ref.null func) (i32.const 65536)) (i32.const -1))
              (then unreachable))
            (if (i32.ne (table.grow $t (ref.null func) (i32.const 65535)) (i32.const 1))
              (then unreachable))"#;
        let c = WasmConfig {
            memory_limit_bytes: 2 * 65_536,
            fuel_per_callback: 1_000_000,
        };
        let wat = module(tick_body, "", extra);
        let mut b = wasmi(&wat, c);
        tick(&mut b, 1);
        assert_eq!(b.last_error(), None);
        assert_eq!(b.memory_size(), 2 * 65_536);
        assert_parity(&wat, c, &[(1, Cb::Tick)]);
        let l = limits(&c);
        let d = format!("{l:?}");
        for want in [
            "size: Some(131072)",
            "table_elements: Some(65536)",
            "instances: 1",
            "tables: 4",
            "memories: 1",
            "trap_on_grow_failure: false",
        ] {
            assert!(d.contains(want), "{want}: {d}");
        }
    }

    // ---- fault classification (D10, REQ-WEB-006) ----

    /// REQ-WEB-006: every classify branch through the backend: the host
    /// trap's text, `why` = fuel, `why` = depth, a plain trap with
    /// wasmtime's text, and success; each equal to native.
    #[test]
    fn faults_are_classified_like_native_req_web_006() {
        let cases: &[(&str, Option<ScriptError>, i32)] = &[
            (
                "(call $pulse_coil (i32.const -1) (i32.const 1))",
                Some(ScriptError::Runtime(
                    "pinball.pulse_coil: coil id -1 out of range 0..=65535".into(),
                )),
                0,
            ),
            (
                "(loop $l (br $l))",
                Some(ScriptError::BudgetExceeded),
                WHY_FUEL,
            ),
            (
                "(call $f)",
                Some(ScriptError::Runtime(DEPTH_FAULT.into())),
                WHY_DEPTH,
            ),
            (
                "unreachable",
                Some(ScriptError::Runtime(
                    "wasm trap: wasm `unreachable` instruction executed".into(),
                )),
                0,
            ),
            (
                "(drop (i32.div_s (i32.const 1) (i32.const 0)))",
                Some(ScriptError::Runtime(
                    "wasm trap: integer divide by zero".into(),
                )),
                0,
            ),
            ("", None, 0),
        ];
        for (body, want, why) in cases {
            let wat = module(body, "", "");
            let mut b = wasmi(&wat, WasmConfig::engine());
            tick(&mut b, 1);
            assert_eq!(b.last_error(), want.as_ref(), "{body}");
            assert_eq!(b.why(), *why, "{body}");
            assert_eq!(b.is_faulted(), want.is_some());
            assert_parity(&wat, WasmConfig::engine(), &[(1, Cb::Tick)]);
        }
    }

    /// REQ-WEB-006: wasmi's trap texts are wasmtime's for every trap a
    /// rules module can raise (call_indirect null / mismatch / out of
    /// bounds, memory, conversions, overflow).
    #[test]
    fn trap_texts_equal_native_req_web_006() {
        let extra = r#"(type $v (func)) (type $i (func (param i32)))
            (table $t 2 funcref) (elem (i32.const 0) func $e)"#;
        for body in [
            "(call_indirect (type $v) (i32.const 1))",
            "(call_indirect (type $i) (i32.const 0) (i32.const 0))",
            "(call_indirect (type $v) (i32.const 5))",
            "(drop (i32.load (i32.const 65535)))",
            "(drop (i32.trunc_f32_s (f32.const nan)))",
            "(drop (i32.trunc_f32_s (f32.const 1e10)))",
            "(drop (i32.div_s (i32.const 0x80000000) (i32.const -1)))",
            "(drop (i64.rem_u (i64.const 1) (i64.const 0)))",
        ] {
            let wat = module(body, "", extra);
            let mut b = wasmi(&wat, WasmConfig::engine());
            tick(&mut b, 1);
            assert!(
                matches!(b.last_error(), Some(ScriptError::Runtime(m)) if m.starts_with("wasm trap: ")),
                "{body}: {:?}",
                b.last_error()
            );
            assert_parity(&wat, WasmConfig::engine(), &[(1, Cb::Tick)]);
        }
        assert_eq!(
            trap_text(TrapCode::IndirectCallToNull),
            "wasm trap: uninitialized element"
        );
        assert_eq!(
            trap_text(TrapCode::StackOverflow),
            "wasm trap: call stack exhausted"
        );
    }

    /// D10 item 5: the classify order, unit by unit: a recorded host
    /// trap first, then `why`, then the wasmi trap code, then the error's
    /// message.
    #[test]
    fn classify_order_d10() {
        let unreachable = || Error::from(TrapCode::UnreachableCodeReached);
        let t = HostTrap::OutsideCallback;
        let mut r = Some(Recorded::Trap(t));
        assert_eq!(
            classify(&unreachable(), &mut r, WHY_FUEL),
            ScriptError::Runtime(t.text().into_owned())
        );
        assert_eq!(r, None, "taken");
        let mut r = Some(Recorded::OutOfFuel);
        assert_eq!(
            classify(&unreachable(), &mut r, WHY_DEPTH),
            ScriptError::BudgetExceeded
        );
        let mut r = None;
        assert_eq!(
            classify(&unreachable(), &mut r, WHY_FUEL),
            ScriptError::BudgetExceeded
        );
        assert_eq!(
            classify(&unreachable(), &mut r, WHY_DEPTH),
            ScriptError::Runtime(DEPTH_FAULT.into())
        );
        assert_eq!(
            classify(&Error::from(TrapCode::OutOfFuel), &mut r, 0),
            ScriptError::BudgetExceeded
        );
        assert_eq!(
            classify(&unreachable(), &mut r, 7),
            ScriptError::Runtime("wasm trap: wasm `unreachable` instruction executed".into())
        );
        assert_eq!(
            classify(&Error::new("x"), &mut r, 0),
            ScriptError::Runtime("x".into())
        );
        assert_eq!(
            load_fault(ScriptError::Runtime("y".into())),
            ScriptError::Load("y".into())
        );
        assert_eq!(
            load_fault(ScriptError::BudgetExceeded),
            ScriptError::BudgetExceeded
        );
    }

    /// D10 item 4: wasmi's own fuel running out first (the backstop, with
    /// `why` still 0 and the rewrite's fuel left) is a budget fault.
    #[test]
    fn engine_out_of_fuel_backstop_is_a_budget_fault_d10() {
        let mut b = wasmi(&module("(loop $l (br $l))", "", ""), WasmConfig::engine());
        b.begin(100_000);
        b.store.set_fuel(50).unwrap();
        let e = b.on_tick.call(&mut b.store, ()).unwrap_err();
        assert_eq!(e.as_trap_code(), Some(TrapCode::OutOfFuel));
        assert_eq!(b.why(), 0);
        assert!(b.fuel_left() > 0, "the rewrite's fuel was not used up");
        assert_eq!(b.classify(&e, 0), ScriptError::BudgetExceeded);
    }

    // ---- host functions (D10 item 6) ----

    /// REQ-WEB-006, SPEC §3.4: the error of each host trap kind is exactly
    /// `HostTrap::text`, as natively.
    #[test]
    fn host_traps_carry_the_shared_text_req_web_006() {
        for body in [
            "(call $pulse_coil (i32.const -1) (i32.const 1))",
            "(call $hold_coil (i32.const 1) (i32.const 2))",
            "(call $set_magnet (i32.const 1) (f32.const 1.5))",
            "(call $set_zipper (i32.const 70000) (i32.const 1))",
            "(call $set_diverter (i32.const 1) (i32.const 3))",
            "(call $spawn_ball (i32.const -5) (i32.const 0))",
            "(call $set_lamp (i32.const 1) (f32.const nan))",
            "(call $set_gi_tint (f32.const 0) (f32.const 2) (f32.const 0) (f32.const 0))",
            "(call $set_score (i32.const 0) (i64.const 1))",
            "(call $show_scene (i32.const -1))",
            "(call $play_sound (i32.const 1) (f32.const -2))",
            "(call $persist_set (i32.const 64) (i64.const 1))",
            "(drop (call $persist_get (i32.const -1)))",
            "(drop (call $switch (i32.const 65536)))",
            "(drop (call $random (i64.const 5) (i64.const 4)))",
            "(drop (call $id_of (i32.const 11) (i32.const 0) (i32.const 1)))",
            "(drop (call $id_of (i32.const 0) (i32.const 65535) (i32.const 2)))",
        ] {
            let wat = module(body, "", "");
            let mut b = wasmi(&wat, WasmConfig::engine());
            tick(&mut b, 1);
            assert!(
                matches!(b.last_error(), Some(ScriptError::Runtime(m)) if m.starts_with("pinball.")),
                "{body}: {:?}",
                b.last_error()
            );
            assert_parity(&wat, WasmConfig::engine(), &[(1, Cb::Tick)]);
        }
    }

    /// D10 item 6: every import works on its success path, with the
    /// command stream bit-identical to native (SPEC §3.4 parity rule).
    #[test]
    fn imports_succeed_like_native_d10() {
        let body = r#"
            (call $pulse_coil (i32.const 1) (i32.const 30))
            (call $hold_coil (i32.const 2) (i32.const 1))
            (call $set_magnet (i32.const 3) (f32.const 0.5))
            (call $set_zipper (i32.const 4) (i32.const 1))
            (call $set_diverter (i32.const 5) (i32.const 0))
            (call $spawn_ball (i32.const 6) (i32.const 7))
            (call $set_lamp (i32.const 8) (f32.const 0.25))
            (call $set_gi_tint (f32.const 0.1) (f32.const 0.2) (f32.const 0.3) (f32.const 0.4))
            (call $set_score (i32.const 1) (call $tick))
            (call $show_scene (i32.const 9))
            (call $play_sound (i32.const 10) (f32.const 1.5))
            (call $persist_set (i32.const 2) (call $random (i64.const 1) (i64.const 100)))
            (call $set_score (i32.const 2) (call $persist_get (i32.const 2)))
            (call $set_score (i32.const 3) (i64.extend_i32_s (call $switch (i32.const 3))))
            (call $set_score (i32.const 4) (i64.extend_i32_s (call $balls_in_play)))
            (call $pulse_coil (call $id_of (i32.const 1) (i32.const 16) (i32.const 4)) (i32.const 5))"#;
        let wat = module(body, body, "");
        let mut b = wasmi(&wat, WasmConfig::engine());
        let q = tick(&mut b, 1);
        assert_eq!(b.last_error(), None);
        assert!(q.coil_pulses.contains(&(CoilId(12), 5)), "{q:?}");
        assert_parity(&wat, WasmConfig::engine(), SCRIPT);
    }

    /// SPEC §3.4, D10 item 6: `id_of` in a callback: the kind and bounds
    /// checks, a lookup miss (-1), and its charge of `len + 1` units to the
    /// fuel global; a charge above what is left is a budget fault with the
    /// fuel global emptied by the host.
    #[test]
    fn id_of_paths_spec_3_4() {
        let call = |len: u32| {
            format!(
                "(call $set_score (i32.const 1) (i64.extend_i32_s \
                 (call $id_of (i32.const 1) (i32.const 16) (i32.const {len}))))"
            )
        };
        let run = |len: u32, fuel: u64| {
            let mut b = wasmi(&module(&call(len), "", ""), cfg(fuel));
            let q = tick(&mut b, 1);
            let used = TICK_BUDGET_UNITS - b.tick_budget.left();
            (b.last_error().cloned(), used, b.fuel_left(), q.scores)
        };
        let (e4, used4, left4, s4) = run(4, 100_000);
        let (e3, used3, _, s3) = run(3, 100_000);
        assert_eq!((e4, e3), (None, None));
        assert_eq!(&s4[..], [(0, 12)], "found (player 1 is index 0)");
        assert_eq!(&s3[..], [(0, -1)], "\"kic\" is no coil");
        assert_eq!(used4 - used3, 1, "one unit per name byte");
        assert_eq!(left4, 100_000 - used4, "charged to the fuel global");
        // The charge's own threshold: `id_of` is the callback's last work.
        let last = |len: u32| {
            format!("(drop (call $id_of (i32.const 1) (i32.const 16) (i32.const {len})))")
        };
        let charge = |len: u32, fuel: u64| {
            let mut b = wasmi(&module(&last(len), "", ""), cfg(fuel));
            tick(&mut b, 1);
            let used = TICK_BUDGET_UNITS - b.tick_budget.left();
            (b.last_error().cloned(), used, b.fuel_left(), b.why())
        };
        let (_, used, _, _) = charge(4, 100_000);
        let min = (1..200u64).find(|f| charge(4, *f).0.is_none()).unwrap();
        assert_eq!(min, used);
        // One unit short: the host's charge empties the fuel global (`why`
        // stays 0: not the rewrite's own check).
        assert_eq!(
            charge(4, min - 1),
            (Some(ScriptError::BudgetExceeded), min - 1, 0, 0)
        );
        for len in [3, 4] {
            for fuel in [min - 2, min - 1, min, min + 1] {
                assert_parity(&module(&call(len), "", ""), cfg(fuel), &[(1, Cb::Tick)]);
                assert_parity(&module(&last(len), "", ""), cfg(fuel), &[(1, Cb::Tick)]);
            }
        }
        // No fuel global to charge (cannot happen after `new`): out of fuel.
        let mut b = wasmi(&module("", "", ""), cfg(1_000));
        b.store.data_mut().fuel = None;
        let mut caller = Caller::from(&mut b.store);
        let mut m = CallerMemory {
            caller: &mut caller,
        };
        assert_eq!(m.charge(1), Err(Recorded::OutOfFuel));
        b.store.data_mut().memory = None;
        let mut caller = Caller::from(&mut b.store);
        let mut m = CallerMemory {
            caller: &mut caller,
        };
        assert_eq!(m.size(), None);
    }

    /// SPEC §3.4: `id_of` works in the start function and charges the
    /// fuel global there too: the smallest budget that loads, one less is
    /// `BudgetExceeded`, and each extra name byte costs one unit; the
    /// thresholds equal native.
    #[test]
    fn id_of_in_start_spec_3_4() {
        let extra = |len: u32| {
            format!(
                "(func $s (global.set $n (call $id_of (i32.const 1) (i32.const 16) \
                 (i32.const {len})))) (start $s)"
            )
        };
        let load = |len: u32, fuel: u64| {
            WasmiBackend::new(module("", "", &extra(len)).as_bytes(), &names(), cfg(fuel)).map(drop)
        };
        let native_load = |len: u32, fuel: u64| {
            WasmScriptBackend::new(module("", "", &extra(len)).as_bytes(), &names(), cfg(fuel))
                .map(drop)
        };
        let min = (1..100u64).find(|f| load(4, *f).is_ok()).unwrap();
        assert_eq!(load(4, min - 1), Err(ScriptError::BudgetExceeded));
        assert!(load(9, min + 5).is_ok());
        assert_eq!(load(9, min + 4), Err(ScriptError::BudgetExceeded));
        for (len, f) in [(4, min - 1), (4, min), (9, min + 4), (9, min + 5)] {
            assert_eq!(load(len, f), native_load(len, f), "{len} {f}");
        }
        let b = wasmi(&module("", "", &extra(4)), cfg(1_000));
        assert!(b.fuel_left() < 1_000);
        // The start function ran with fuel_per_callback - 1 (as natively).
        let s = "(func $s (global.set $n (i32.const 7))) (start $s)";
        let b = wasmi(&module("", "", s), cfg(1_000));
        assert_eq!(b.fuel_left(), 1_000 - 1 - 3);
        assert_eq!(b.tick_budget.left(), TICK_BUDGET_UNITS);
    }

    // ---- per-callback behaviour (D45, D10 item 5) ----

    /// A body that burns about `n` fuel units then sets the score.
    fn burn(n: u32) -> String {
        format!(
            "(local.set $i (i32.const {n})) \
             (loop $l (local.set $i (i32.sub (local.get $i) (i32.const 1))) \
               (br_if $l (local.get $i))) \
             (call $hold_coil (i32.const 3) (i32.const 1)) \
             (call $set_score (i32.const 1) (i64.const 1))"
        )
    }

    /// D45: `on_switch_edge` and `on_tick` share the tick's 200 000-unit
    /// allowance (a callback crossing it faults with its commands rolled
    /// back and its holds released), `on_init` is not counted, an
    /// exhausted allowance faults without calling the guest, the next
    /// tick refills it; all equal to native.
    #[test]
    fn tick_budget_shared_like_native_d45() {
        let body = burn(12_000);
        let wat = module(&body, &body, "");
        let c = cfg(1_000_000);
        // Two of these callbacks fit in one tick, a third crosses the
        // allowance (checked below).
        let script = [
            (0, Cb::Init),
            (0, Cb::Init),
            (0, Cb::Init),
            (1, Cb::Edge(1, true)),
            (1, Cb::Edge(2, true)),
            (2, Cb::Tick),
            (3, Cb::Edge(1, true)),
            (3, Cb::Edge(1, false)),
            (3, Cb::Tick),
            (4, Cb::Tick),
        ];
        let (n, w) = transcripts(&wat, c, &script);
        assert_eq!(n, w);
        let mut b = wasmi(&wat, c);
        for _ in 0..3 {
            call(&mut b, 0, Cb::Init);
        }
        assert!(!b.is_faulted(), "on_init is not counted");
        call(&mut b, 1, Cb::Edge(1, true));
        let one = TICK_BUDGET_UNITS - b.tick_budget.left();
        assert!(
            2 * one <= TICK_BUDGET_UNITS && 3 * one > TICK_BUDGET_UNITS,
            "{one}"
        );
        call(&mut b, 1, Cb::Edge(2, true));
        assert!(!b.is_faulted());
        assert_eq!(b.tick_budget.left(), TICK_BUDGET_UNITS - 2 * one);
        let (q, _) = call(&mut b, 1, Cb::Tick);
        assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
        assert!(q.scores.is_empty(), "rolled back: {q:?}");
        assert_eq!(&q.coil_holds[..], [(CoilId(3), false)], "holds released");
        // An allowance used up exactly: the next counted callback faults
        // without running.
        let mut b = wasmi(&module("(loop $l (br $l))", "", ""), cfg(TICK_BUDGET_UNITS));
        tick(&mut b, 1);
        assert_eq!(b.tick_budget.left(), 0);
        assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
        b.faulted = false;
        let q = tick(&mut b, 1);
        assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
        assert_eq!(b.fault_count(), 2);
        assert!(q.is_empty());
    }

    /// D10 item 5: a fault rolls back the callback's commands, releases
    /// held coils, stops further calls, and the owed releases still drain
    /// (also after the state is cleared); equal to native.
    #[test]
    fn fault_rolls_back_and_releases_holds_d10() {
        let tick_body = r#"
            (global.set $n (i32.add (global.get $n) (i32.const 1)))
            (call $hold_coil (i32.const 3) (i32.const 1))
            (if (i32.eq (global.get $n) (i32.const 2)) (then
              (call $pulse_coil (i32.const 1) (i32.const 1))
              unreachable))"#;
        let wat = module(
            tick_body,
            "(call $pulse_coil (local.get 0) (local.get 1))",
            "",
        );
        assert_parity(&wat, WasmConfig::engine(), SCRIPT);
        let mut b = wasmi(&wat, WasmConfig::engine());
        let q = tick(&mut b, 1);
        assert_eq!(&q.coil_holds[..], [(CoilId(3), true)]);
        let q = tick(&mut b, 2);
        assert!(b.is_faulted());
        assert!(q.coil_pulses.is_empty(), "rolled back");
        assert_eq!(&q.coil_holds[..], [(CoilId(3), false)], "released");
        let q = call(&mut b, 3, Cb::Edge(4, true)).0;
        assert!(q.is_empty(), "no calls while faulted");
        assert_eq!(b.fault_count(), 1);
    }

    /// D10 item 5: tilt releases that did not fit the queue at the fault
    /// drain at the start of the next callbacks, even while faulted.
    #[test]
    fn owed_releases_drain_while_faulted_d10() {
        // Hold more coils than the hold queue takes, then trap.
        // 32 new coils held per tick (the hold queue's capacity); the third
        // tick traps, owing 64 releases to a queue that takes 32 a tick.
        let tick_body = r#"
            (local.set $i (i32.const 0))
            (loop $l
              (call $hold_coil
                (i32.add (i32.mul (global.get $n) (i32.const 32)) (local.get $i))
                (i32.const 1))
              (local.set $i (i32.add (local.get $i) (i32.const 1)))
              (br_if $l (i32.lt_u (local.get $i) (i32.const 32))))
            (global.set $n (i32.add (global.get $n) (i32.const 1)))
            (if (i32.eq (global.get $n) (i32.const 3)) (then unreachable))"#;
        let wat = module(tick_body, "", "");
        let script: Vec<(u64, Cb)> = (1..=6).map(|t| (t, Cb::Tick)).collect();
        assert_parity(&wat, WasmConfig::engine(), &script);
        let mut b = wasmi(&wat, WasmConfig::engine());
        tick(&mut b, 1);
        tick(&mut b, 2);
        let q = tick(&mut b, 3);
        assert!(b.is_faulted());
        assert!(q.coil_holds.iter().all(|h| !h.1), "{q:?}");
        let mut released = q.coil_holds.len();
        for t in 4..=8 {
            let q = tick(&mut b, t);
            assert!(q.coil_holds.iter().all(|h| !h.1));
            released += q.coil_holds.len();
        }
        assert!(
            released >= 64,
            "owed releases drained while faulted: {released}"
        );
    }

    // ---- kill points: depth counter and backstops (D10 items 2, 4) ----

    /// The recursion module of the depth-counter spec: `on_switch_edge(n)`
    /// calls `$r(n)`, which keeps `locals` i32 locals live across its
    /// self-call.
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

    /// SPEC §3.4, D10 item 2: the depth counter, not wasmi's own limits,
    /// decides the stack kill point: recursion completes for exactly
    /// n ≤ 2 338 / 711 / 229 / 78 / 15 frames with 0 / 16 / 64 / 200 /
    /// 1 000 live locals (native's limits), one more frame and unbounded
    /// recursion fault with the counter's error, on a thread with only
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
                        WasmiBackend::new(wat.as_bytes(), &names(), WasmConfig::default()).unwrap()
                    };
                    let mut b = new();
                    call(&mut b, 1, Cb::Edge(max, true));
                    assert!(!b.is_faulted(), "L = {locals}: n = {max}");
                    for n in [max + 1, u16::MAX] {
                        let mut b = new();
                        call(&mut b, 1, Cb::Edge(n, true));
                        assert_eq!(
                            b.last_error(),
                            Some(&ScriptError::Runtime(DEPTH_FAULT.into())),
                            "L = {locals}: n = {n}"
                        );
                        assert_eq!(b.why(), WHY_DEPTH);
                    }
                }
            })
            .unwrap()
            .join()
            .expect("no host stack overflow");
    }

    /// Modules for the backstop measurement (native's shapes): `on_tick`
    /// runs `body` with helpers `$e`, `$p` (8 params) and `id_of`.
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

    /// Spins, calls, host calls, bulk operations and the shapes with the
    /// most uncharged instrumentation per fuel unit.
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

    /// wasmi fuel one guest call used (the backstop minus what is left).
    fn wasmi_used(b: &WasmiBackend, grant: u64) -> u64 {
        backstop(grant) - b.store.get_fuel().unwrap()
    }

    /// D10 item 4: wasmi's own fuel is only a backstop. For every shape
    /// above and budgets from 1 to 1 000 000, the rewrite's fuel kills the
    /// callback (`why == WHY_FUEL` or the host's charge, the whole grant
    /// used) while wasmi used at most half its backstop.
    #[test]
    fn wasmi_fuel_backstop_never_fires_first_d10() {
        let mut worst = 0u64;
        for budget in [1u64, 1000, 100_000, 1_000_000] {
            for body in backstop_bodies() {
                let mut b = WasmiBackend::new(ratio_wat(&body).as_bytes(), &names(), cfg(budget))
                    .unwrap_or_else(|e| panic!("{body:.60}: {e:?}"));
                tick(&mut b, 1);
                let grant = budget.min(TICK_BUDGET_UNITS);
                let used = wasmi_used(&b, grant);
                assert_eq!(b.last_error(), Some(&ScriptError::BudgetExceeded));
                assert_eq!(b.fuel_left(), 0, "the rewrite killed {body:.60}");
                assert!(
                    used.saturating_mul(2) <= backstop(grant),
                    "{body:.60} at {budget}: wasmi fuel {used}"
                );
                worst = worst.max(used / grant);
            }
        }
        // The measured worst ratio (7 239, the 1 446 empty loops) with the
        // 2x margin (DECISIONS "#174 KP-080 — wasmi fuel backstop").
        assert!(worst * 2 <= BACKSTOP_FUEL_MULTIPLE, "worst ratio {worst}");
    }

    // ---- production modules (REQ-WEB-006, REQ-WEB-003, D10 item 4) ----

    /// Name tables of `tables/<table>/table.toml` by a line scan: switches
    /// by `number`, the other kinds numbered in file order, the `[balls]
    /// profiles` and `[persist] keys` lists in order.
    fn production_names(table: &str) -> NameTables {
        use pin_core::ids as id;
        let path = format!(
            "{}/../../tables/{table}/table.toml",
            env!("CARGO_MANIFEST_DIR")
        );
        let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let mut n = NameTables::default();
        let mut section = String::new();
        let mut list: Option<String> = None;
        let mut pending: Option<String> = None;
        let quoted = |l: &str| -> Vec<String> {
            l.split('"').skip(1).step_by(2).map(str::to_owned).collect()
        };
        let push_list = |n: &mut NameTables, which: &str, items: Vec<String>| {
            for it in items {
                if which == "balls" {
                    let i = n.profiles.len() as u16;
                    n.profiles.push((it, id::ProfileId(i)));
                } else {
                    let i = n.persist.len() as u16;
                    n.persist.push((it, id::PersistKey(i)));
                }
            }
        };
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if let Some(which) = list.clone() {
                push_list(&mut n, &which, quoted(line));
                if line.contains(']') {
                    list = None;
                }
                continue;
            }
            if line.starts_with('[') {
                section = line.trim_matches(|c| c == '[' || c == ']').to_owned();
                pending = None;
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            match (section.as_str(), k) {
                ("balls", "profiles") | ("persist", "keys") => {
                    push_list(&mut n, &section, quoted(v));
                    if !v.contains(']') {
                        list = Some(section.clone());
                    }
                }
                ("switches", "id") => pending = Some(v.trim_matches('"').to_owned()),
                ("switches", "number") => {
                    if let (Some(name), Ok(num)) = (pending.take(), v.parse()) {
                        n.switches.push((name, id::SwitchId(num)));
                    }
                }
                (kind, "id") => {
                    let name = v.trim_matches('"').to_owned();
                    macro_rules! add {
                        ($f:ident, $t:path) => {{
                            let i = n.$f.len() as u16;
                            n.$f.push((name, $t(i)));
                        }};
                    }
                    match kind {
                        "coils" => add!(coils, id::CoilId),
                        "lamps" => add!(lamps, id::LampId),
                        "magnets" => add!(magnets, id::MagnetId),
                        "diverters" => add!(diverters, id::DiverterId),
                        "flippers" => add!(flippers, id::FlipperId),
                        "dispensers" => add!(dispensers, id::DispenserId),
                        "sounds" => add!(sounds, id::SoundId),
                        "scenes" => add!(scenes, id::SceneId),
                        _ => {}
                    }
                }
                _ => {}
            }
        }
        n
    }

    /// Drives `on_init` then `ticks` ticks (each with 0..=3 seeded switch
    /// edges, then `on_tick`) through the native and the wasmi backend at
    /// [`WasmConfig::engine`]; asserts after every callback that both give
    /// the same queue, host RNG state, fault state and fuel used, and that
    /// wasmi used at most half its fuel backstop. Returns the worst ratio
    /// of wasmi fuel to the rewrite's fuel and the callback count.
    fn production_parity(table: &str, ticks: u64) -> (u64, usize) {
        let path = format!(
            "{}/../../tables/{table}/rules.wasm",
            env!("CARGO_MANIFEST_DIR")
        );
        let bin = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let names = production_names(table);
        let c = WasmConfig::engine();
        let mut nb = WasmScriptBackend::new(&bin, &names, c).unwrap();
        let mut wb = WasmiBackend::new(&bin, &names, c).unwrap();
        let mut numbers: Vec<u16> = names.switches.iter().map(|s| s.1.0).collect();
        numbers.extend(1..=8);
        let mut pick = Pcg32::seed_from_u64(0x0174_0174);
        let mut view = HostView::default();
        let (mut rn, mut rw) = (Pcg32::seed_from_u64(7), Pcg32::seed_from_u64(7));
        let mut worst = 0u64;
        let mut calls = 0usize;
        for t in 0..=ticks {
            view.tick = t;
            view.balls_in_play = u8::from(t > 20);
            let mut cbs = Vec::new();
            if t == 0 {
                cbs.push(Cb::Init);
            } else {
                for _ in 0..pick.next_u32() % 4 {
                    let x = pick.next_u32();
                    let sw = numbers[(x as usize >> 1) % numbers.len()];
                    let (w, bit) = (usize::from(sw / 64), sw % 64);
                    view.switches[w] ^= 1 << bit;
                    cbs.push(Cb::Edge(sw, view.switches[w] & (1 << bit) != 0));
                }
                cbs.push(Cb::Tick);
            }
            for cb in cbs {
                let grant = wb.tick_budget.grant(c.fuel_per_callback);
                let run = |b: &mut dyn TableScriptBackend, rng: &mut Pcg32| {
                    let mut cmd = HostCommandQueue::default();
                    let mut ctx = HostCtx {
                        view: &view,
                        rng,
                        cmd: &mut cmd,
                    };
                    match cb {
                        Cb::Init => b.on_init(&mut ctx),
                        Cb::Tick => b.on_tick(&mut ctx),
                        Cb::Edge(id, closed) => {
                            let e = if closed {
                                SwitchEdge::Closed
                            } else {
                                SwitchEdge::Opened
                            };
                            b.on_switch_edge(SwitchId(id), e, &mut ctx);
                        }
                    }
                    format!("{cmd:?}")
                };
                let qn = run(&mut nb, &mut rn);
                let qw = run(&mut wb, &mut rw);
                calls += 1;
                assert_eq!(qn, qw, "{table} tick {t} {cb:?}");
                assert_eq!(rn.clone().next_u64(), rw.clone().next_u64(), "{table} rng");
                assert_eq!(
                    (nb.is_faulted(), nb.last_error()),
                    (wb.is_faulted(), wb.last_error()),
                    "{table} tick {t}"
                );
                let rewrite = grant - wb.fuel_left();
                let used = wasmi_used(&wb, grant);
                assert!(used.saturating_mul(2) <= backstop(grant), "{table}: {used}");
                worst = worst.max(used / rewrite.max(1));
            }
            assert_eq!(
                (nb.overflow_count(), nb.memory_size()),
                (wb.overflow_count(), wb.memory_size())
            );
        }
        assert!(!wb.is_faulted(), "{table}: {:?}", wb.last_error());
        (worst, calls)
    }

    /// REQ-WEB-006, D10 item 4: the three production rules modules run
    /// in wasmi exactly as natively (queues, host RNG, faults, memory) over
    /// a seeded 400-tick game, and wasmi's fuel stays far below its
    /// backstop (at most half; the worst per-callback ratio is below the
    /// corpus shapes' worst).
    #[test]
    fn production_modules_equal_native_req_web_006() {
        for table in ["apex_circuit", "feature_lab", "sky_deck"] {
            let (worst, calls) = production_parity(table, 400);
            assert!(calls > 400, "{table}: {calls}");
            assert!(worst * 2 <= BACKSTOP_FUEL_MULTIPLE, "{table}: {worst}");
        }
    }
}
