//! Shared harness for the #172 KP-078 spec tests (REQ-WEB-006, SPEC §3.4,
//! D10): one deterministic host stub for the 18 `pinball` imports and a
//! generic runner that drives any module on wasmtime 50.0.1 in one of two
//! ways —
//!
//! * **native**: the original module, `consume_fuel(true)`, Cranelift NaN
//!   canonicalisation ON (pin_script's production engine setting),
//!   `max_wasm_stack` 256 KiB, `memory_init_cow(false)`; fuel used =
//!   `budget - get_fuel()`; exhaustion = `Trap::OutOfFuel`; the stack kill
//!   point is `Trap::StackOverflow`;
//! * **instrumented**: `instrument(bytes, cfg)`, engine fuel OFF, NaN
//!   canonicalisation OFF (as the browser engine would be), the same stack
//!   and store limits; `begin(budget)` before each callback; fuel used =
//!   `budget - get_fuel()`; exhaustion = a trap with `why == WHY_FUEL`; the
//!   stack kill point is a trap with `why == WHY_DEPTH`.
//!
//! Both sides get the same `StoreLimits` (memory 2 MiB, 65 536 table
//! elements, `trap_on_grow_failure(false)`). Every host call is logged as
//! `(function, argument bits, result bits)`; `id_of` charges `len + 1` fuel
//! after its checks (as `host_core::id_of` does).
//!
//! Black-box: only the public `pin_script::wasm::instrument` API is used.
//! Adapted from `spec_instr_support` (#171), which stays unchanged.
#![allow(dead_code)]

use pin_core::{Pcg32, Rng, SeedableRng};
use pin_script::wasm::instrument::{
    Config as InstrConfig, Instrumented, Names, WHY_DEPTH, WHY_FUEL, instrument,
};
use std::fmt;
use std::sync::OnceLock;
use wasmparser::{ExternalKind, Parser, Payload, TypeRef, Validator, WasmFeatures};
use wasmtime::{
    Caller, Config, Engine, Error, Extern, Func, Instance, Linker, Module, Store, StoreLimits,
    StoreLimitsBuilder, Trap, Val, ValType,
};

/// Per-callback fuel of `WasmConfig::engine()` (D45).
pub const BUDGET: u64 = 100_000;

/// Number of `id_of` kinds (`0..KINDS`; 0 is switches).
pub const KINDS: i32 = 11;

/// pin_script's `MAX_WASM_STACK_BYTES` (wasmtime's native stack limit).
pub const STACK_BYTES: usize = 256 * 1024;

/// The Wasm memory cap (D25), bytes: 32 pages.
pub const MEMORY_CAP: usize = 2 << 20;

/// The table cap (S4-2), elements.
pub const TABLE_CAP: usize = 65_536;

/// The proposals the engine enables (pin_script's pre-scan feature set).
pub const FEATURES: WasmFeatures = WasmFeatures::WASM1
    .union(WasmFeatures::SATURATING_FLOAT_TO_INT)
    .union(WasmFeatures::SIGN_EXTENSION)
    .union(WasmFeatures::MULTI_VALUE)
    .union(WasmFeatures::BULK_MEMORY)
    .union(WasmFeatures::REFERENCE_TYPES);

/// The host refused an `id_of` charge: not enough fuel left.
#[derive(Debug)]
pub struct HostOutOfFuel;

impl fmt::Display for HostOutOfFuel {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("host fuel charge exceeds the fuel left")
    }
}

impl std::error::Error for HostOutOfFuel {}

/// One logged host call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostCall {
    /// Import name.
    pub func: &'static str,
    /// Argument bits (f32 as `to_bits`, i32 sign-extended).
    pub args: Vec<i64>,
    /// Result bits (0 for none).
    pub ret: i64,
}

/// Which engine accounting a runner uses.
#[derive(Clone, Debug)]
pub enum Mode {
    /// Original module, wasmtime fuel.
    Native,
    /// Instrumented module, its own fuel (exported names).
    Instrumented(Names),
}

/// The host stub's state.
pub struct Host {
    rng: Pcg32,
    /// Current tick (what `tick()` returns).
    pub tick: i64,
    /// Every host call since the last [`Runner::take_log`].
    pub log: Vec<HostCall>,
    mode: Mode,
    limits: StoreLimits,
    /// `(name, number)` of the table's switches (sorted by name).
    switch_names: Vec<(Vec<u8>, i32)>,
}

impl Host {
    fn note(&mut self, func: &'static str, args: &[i64], ret: i64) {
        self.log.push(HostCall {
            func,
            args: args.to_vec(),
            ret,
        });
    }
}

/// FNV-1a 64 over `bytes`.
pub fn fnv(seed: u64, bytes: &[u8]) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325u64 ^ seed;
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn export_func(caller: &mut Caller<'_, Host>, name: &str) -> Func {
    match caller.get_export(name) {
        Some(Extern::Func(f)) => f,
        _ => panic!("instrumented module does not export function {name:?}"),
    }
}

/// Charges `n` fuel to the running callback, or fails with
/// [`HostOutOfFuel`] (fuel left then 0).
fn charge(caller: &mut Caller<'_, Host>, n: u64) -> Result<(), Error> {
    match caller.data().mode.clone() {
        Mode::Native => {
            let left = caller.get_fuel()?;
            if left < n {
                caller.set_fuel(0)?;
                return Err(Error::new(HostOutOfFuel));
            }
            caller.set_fuel(left - n)?;
        }
        Mode::Instrumented(names) => {
            let get = export_func(caller, &names.get_fuel)
                .typed::<(), f64>(&*caller)
                .expect("get_fuel is () -> f64");
            let set = export_func(caller, &names.set_fuel)
                .typed::<f64, ()>(&*caller)
                .expect("set_fuel is (f64) -> ()");
            let left = get.call(&mut *caller, ())?;
            if left < n as f64 {
                set.call(&mut *caller, 0.0)?;
                if let Some(Extern::Global(g)) = caller.get_export(&names.why) {
                    g.set(&mut *caller, Val::I32(WHY_FUEL))?;
                }
                return Err(Error::new(HostOutOfFuel));
            }
            set.call(&mut *caller, left - n as f64)?;
        }
    }
    Ok(())
}

macro_rules! setter {
    ($l:ident, $name:literal, ($($a:ident: $t:ty => $conv:expr),*)) => {
        $l.func_wrap("pinball", $name, |mut c: Caller<'_, Host>, $($a: $t),*| {
            let args = [$($conv),*];
            c.data_mut().note($name, &args, 0);
        })
        .expect($name);
    };
}

/// The 18 `pinball` imports as a WAT import list (for wasm-smith's
/// `available_imports` and for hand-written modules).
pub const ALL_IMPORTS: &str = r#"
  (import "pinball" "pulse_coil" (func (param i32 i32)))
  (import "pinball" "hold_coil" (func (param i32 i32)))
  (import "pinball" "set_magnet" (func (param i32 f32)))
  (import "pinball" "set_zipper" (func (param i32 i32)))
  (import "pinball" "set_diverter" (func (param i32 i32)))
  (import "pinball" "spawn_ball" (func (param i32 i32)))
  (import "pinball" "set_lamp" (func (param i32 f32)))
  (import "pinball" "set_gi_tint" (func (param f32 f32 f32 f32)))
  (import "pinball" "set_score" (func (param i32 i64)))
  (import "pinball" "show_scene" (func (param i32)))
  (import "pinball" "play_sound" (func (param i32 f32)))
  (import "pinball" "persist_set" (func (param i32 i64)))
  (import "pinball" "persist_get" (func (param i32) (result i64)))
  (import "pinball" "switch" (func (param i32) (result i32)))
  (import "pinball" "tick" (func (result i64)))
  (import "pinball" "balls_in_play" (func (result i32)))
  (import "pinball" "random" (func (param i64 i64) (result i64)))
  (import "pinball" "id_of" (func (param i32 i32 i32) (result i32)))
"#;

fn linker(engine: &Engine) -> Linker<Host> {
    let mut l = Linker::new(engine);
    setter!(l, "pulse_coil", (a: i32 => a.into(), b: i32 => b.into()));
    setter!(l, "hold_coil", (a: i32 => a.into(), b: i32 => b.into()));
    setter!(l, "set_magnet", (a: i32 => a.into(), b: f32 => b.to_bits().into()));
    setter!(l, "set_zipper", (a: i32 => a.into(), b: i32 => b.into()));
    setter!(l, "set_diverter", (a: i32 => a.into(), b: i32 => b.into()));
    setter!(l, "spawn_ball", (a: i32 => a.into(), b: i32 => b.into()));
    setter!(l, "set_lamp", (a: i32 => a.into(), b: f32 => b.to_bits().into()));
    setter!(l, "set_gi_tint", (
        r: f32 => r.to_bits().into(),
        g: f32 => g.to_bits().into(),
        b: f32 => b.to_bits().into(),
        a: f32 => a.to_bits().into()
    ));
    setter!(l, "set_score", (a: i32 => a.into(), b: i64 => b));
    setter!(l, "show_scene", (a: i32 => a.into()));
    setter!(l, "play_sound", (a: i32 => a.into(), b: f32 => b.to_bits().into()));
    setter!(l, "persist_set", (a: i32 => a.into(), b: i64 => b));
    l.func_wrap(
        "pinball",
        "persist_get",
        |mut c: Caller<'_, Host>, k: i32| {
            let v = i64::from(c.data_mut().rng.next_u32() & 0xffff);
            c.data_mut().note("persist_get", &[k.into()], v);
            v
        },
    )
    .expect("persist_get");
    l.func_wrap("pinball", "switch", |mut c: Caller<'_, Host>, s: i32| {
        let v = (c.data_mut().rng.next_u32() & 1) as i32;
        c.data_mut().note("switch", &[s.into()], v.into());
        v
    })
    .expect("switch");
    l.func_wrap("pinball", "tick", |mut c: Caller<'_, Host>| {
        let v = c.data().tick;
        c.data_mut().note("tick", &[], v);
        v
    })
    .expect("tick");
    l.func_wrap("pinball", "balls_in_play", |mut c: Caller<'_, Host>| {
        let v = ((c.data().tick / 997) % 3) as i32;
        c.data_mut().note("balls_in_play", &[], v.into());
        v
    })
    .expect("balls_in_play");
    l.func_wrap(
        "pinball",
        "random",
        |mut c: Caller<'_, Host>, m: i64, n: i64| {
            let v = if m > n {
                m
            } else {
                let span = (i128::from(n) - i128::from(m) + 1) as u128;
                let r = u128::from(c.data_mut().rng.next_u64());
                (i128::from(m) + (r % span) as i128) as i64
            };
            c.data_mut().note("random", &[m, n], v);
            v
        },
    )
    .expect("random");
    l.func_wrap(
        "pinball",
        "id_of",
        |mut c: Caller<'_, Host>, kind: i32, ptr: i32, len: i32| -> Result<i32, Error> {
            if !(0..KINDS).contains(&kind) {
                return Err(Error::msg(format!(
                    "pinball.id_of: kind {kind} out of range"
                )));
            }
            let Some(Extern::Memory(mem)) = c.get_export("memory") else {
                return Err(Error::msg("pinball.id_of: no memory"));
            };
            let (start, n) = (ptr as u32 as usize, len as u32 as usize);
            let size = mem.data_size(&c);
            if start.checked_add(n).is_none_or(|end| end > size) {
                return Err(Error::msg("pinball.id_of: name out of bounds"));
            }
            charge(&mut c, n as u64 + 1)?;
            let name = mem.data(&c)[start..start + n].to_vec();
            let host = c.data_mut();
            let known = if kind == 0 {
                host.switch_names
                    .binary_search_by(|(k, _)| k.as_slice().cmp(&name))
                    .ok()
                    .map(|i| host.switch_names[i].1)
            } else {
                None
            };
            // 0..64: every kind's ids stay valid (persist keys are < 64).
            let id = known.unwrap_or((fnv(kind as u64, &name) % 64) as i32);
            host.note("id_of", &[kind.into(), ptr.into(), len.into()], id.into());
            Ok(id)
        },
    )
    .expect("id_of");
    l
}

/// The `pinball` linker plus a logging stub for every other function
/// import of `module` (wasm-smith modules import arbitrary names): the stub
/// logs `("import", [fnv(module/name), argument bits..])` and returns
/// values drawn from the host generator.
fn link(engine: &Engine, module: &Module) -> Linker<Host> {
    let mut l = linker(engine);
    for imp in module.imports() {
        let (m, n) = (imp.module().to_owned(), imp.name().to_owned());
        let Some(ty) = imp.ty().func().cloned() else {
            continue;
        };
        if m == "pinball" {
            continue;
        }
        let key = fnv(0, format!("{m}/{n}").as_bytes()) as i64;
        let rtys: Vec<ValType> = ty.results().collect();
        let _ = l.func_new(&m, &n, ty, move |mut c, params, results| {
            let mut args = vec![key];
            args.extend(params.iter().map(val_bits));
            let mut ret = 0i64;
            for (r, t) in results.iter_mut().zip(&rtys) {
                let x = c.data_mut().rng.next_u32();
                *r = match t {
                    ValType::I32 => Val::I32((x % 100) as i32),
                    ValType::I64 => Val::I64(i64::from(x % 1000)),
                    ValType::F32 => Val::F32(x),
                    ValType::F64 => Val::F64((u64::from(x) << 32) | 0x7ff4_0000),
                    other => Val::default_for_ty(other).unwrap_or(Val::I32(0)),
                };
                ret = ret.wrapping_mul(31).wrapping_add(val_bits(r));
            }
            c.data_mut().note("import", &args, ret);
            Ok(())
        });
    }
    l
}

/// A value's bits as an i64 (references: whether non-null).
fn val_bits(v: &Val) -> i64 {
    match v {
        Val::I32(x) => i64::from(*x),
        Val::I64(x) => *x,
        Val::F32(x) => i64::from(*x),
        Val::F64(x) => *x as i64,
        Val::FuncRef(f) => i64::from(f.is_some()),
        Val::ExternRef(r) => i64::from(r.is_some()),
        _ => -7,
    }
}

/// The engine for one side: `native` = wasmtime fuel on, `nan_canon` =
/// Cranelift NaN canonicalisation.
pub fn engine(native: bool, nan_canon: bool) -> &'static Engine {
    static E: [OnceLock<Engine>; 4] = [
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
        OnceLock::new(),
    ];
    E[usize::from(native) * 2 + usize::from(nan_canon)].get_or_init(|| {
        let mut c = Config::new();
        c.consume_fuel(native)
            .cranelift_nan_canonicalization(nan_canon)
            .max_wasm_stack(STACK_BYTES)
            .memory_init_cow(false)
            .wasm_simd(false)
            .wasm_relaxed_simd(false)
            .wasm_threads(false)
            .wasm_tail_call(false)
            .wasm_extended_const(false)
            .wasm_multi_memory(false)
            .wasm_memory64(false)
            .wasm_gc(false)
            .wasm_function_references(false)
            .wasm_exceptions(false)
            .wasm_wide_arithmetic(false)
            .parallel_compilation(false);
        Engine::new(&c).expect("engine")
    })
}

/// A stack kill point (the documented exclusion).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kill {
    /// Native `Trap::StackOverflow`.
    NativeStack,
    /// Instrumented trap with `why == WHY_DEPTH`.
    Depth,
}

/// What a callback (or the start function) did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Returned normally, having used this much fuel.
    Ok(u64),
    /// Stopped by fuel exhaustion.
    Exhausted,
    /// Any other trap (its class: the wasm trap code or the host message).
    Trap(String),
    /// The stack kill point.
    Stack(Kill),
}

impl Outcome {
    /// Outcome class only (`Ok` without the fuel).
    pub fn class(&self) -> String {
        match self {
            Outcome::Ok(_) => "ok".into(),
            Outcome::Exhausted => "exhausted".into(),
            Outcome::Trap(t) => format!("trap {t}"),
            Outcome::Stack(k) => format!("stack {k:?}"),
        }
    }
}

/// Instrumented helpers: `begin`, `get_fuel`, `get_why`.
#[derive(Clone)]
struct Helpers {
    begin: Func,
    get_fuel: Func,
    get_why: Func,
}

/// One module instance on one engine accounting.
pub struct Runner {
    /// The store (host stub state inside).
    pub store: Store<Host>,
    /// The instance (`None` when instantiation failed).
    pub inst: Option<Instance>,
    helpers: Option<Helpers>,
    names: Option<Names>,
    memories: Vec<String>,
    globals: Vec<String>,
    /// What the start function did (`None`: the module has none).
    pub start: Option<Outcome>,
    /// Instrumented: the fuel left before the start export ran.
    pub start_fuel: Option<i64>,
}

/// The original module's exported memories and mutable globals (names), and
/// whether it has a start section.
pub fn shape(bin: &[u8]) -> (Vec<String>, Vec<String>, bool) {
    let (mut mems, mut globs, mut start) = (Vec::new(), Vec::new(), false);
    let mut mutable = Vec::new();
    for p in Parser::new(0).parse_all(bin) {
        match p {
            Ok(Payload::ImportSection(r)) => {
                for imp in r.into_imports().flatten() {
                    if let TypeRef::Global(g) = imp.ty {
                        mutable.push(g.mutable);
                    }
                }
            }
            Ok(Payload::GlobalSection(r)) => {
                for g in r.into_iter().flatten() {
                    mutable.push(g.ty.mutable);
                }
            }
            Ok(Payload::ExportSection(r)) => {
                for e in r.into_iter().flatten() {
                    match e.kind {
                        ExternalKind::Memory => mems.push(e.name.to_owned()),
                        ExternalKind::Global
                            if mutable.get(e.index as usize).copied().unwrap_or(false) =>
                        {
                            globs.push(e.name.to_owned())
                        }
                        _ => {}
                    }
                }
            }
            Ok(Payload::StartSection { .. }) => start = true,
            _ => {}
        }
    }
    (mems, globs, start)
}

/// True when `bin` has a start section.
pub fn has_start(bin: &[u8]) -> bool {
    Parser::new(0)
        .parse_all(bin)
        .any(|p| matches!(p, Ok(Payload::StartSection { .. })))
}

/// Validates `bin` under the engine feature set.
pub fn validate(bin: &[u8]) -> Result<(), String> {
    Validator::new_with_features(FEATURES)
        .validate_all(bin)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

fn host(seed: u64, mode: Mode) -> Host {
    Host {
        rng: Pcg32::seed_from_u64(seed),
        tick: 0,
        log: Vec::new(),
        mode,
        limits: StoreLimitsBuilder::new()
            .memory_size(MEMORY_CAP)
            .table_elements(TABLE_CAP)
            .trap_on_grow_failure(false)
            .build(),
        switch_names: Vec::new(),
    }
}

/// Classifies an error from a call on the native side.
fn classify_native(e: &Error) -> Outcome {
    if e.is::<HostOutOfFuel>() {
        return Outcome::Exhausted;
    }
    match e.downcast_ref::<Trap>() {
        Some(Trap::OutOfFuel) => Outcome::Exhausted,
        Some(Trap::StackOverflow) => Outcome::Stack(Kill::NativeStack),
        Some(t) => Outcome::Trap(format!("{t:?}")),
        None => Outcome::Trap(format!("{}", e.root_cause())),
    }
}

impl Runner {
    /// The original module on wasmtime fuel (NaN canonicalisation ON), with
    /// `budget` fuel for instantiation (the start function).
    pub fn native(bin: &[u8], seed: u64) -> Result<Self, String> {
        Self::native_with(bin, seed, true, BUDGET)
    }

    /// The original module on wasmtime fuel, `nan_canon` as given. As
    /// pin_script does (D9), instantiation gets `budget` plus the start-up
    /// code's charge (`check_limits(..).init_fuel`, 0 when the scan rejects
    /// the module), so the start function itself runs on `budget`; its fuel
    /// used excludes the start-up charge.
    pub fn native_with(
        bin: &[u8],
        seed: u64,
        nan_canon: bool,
        budget: u64,
    ) -> Result<Self, String> {
        let engine = engine(true, nan_canon);
        let module = Module::new(engine, bin).map_err(|e| format!("compile: {e:?}"))?;
        let (memories, globals, start) = shape(bin);
        let init = pin_script::wasm::check_limits(bin).map_or(0, |u| u.init_fuel);
        let mut store = Store::new(engine, host(seed, Mode::Native));
        store.limiter(|h| &mut h.limits);
        store.set_fuel(budget + init).expect("fuel");
        let (inst, start_out) = match link(engine, &module).instantiate(&mut store, &module) {
            Ok(i) => {
                let left = store.get_fuel().expect("get_fuel");
                let used = (budget + init).saturating_sub(left).saturating_sub(init);
                (Some(i), start.then_some(Outcome::Ok(used)))
            }
            Err(e) => {
                // A failing instantiation is either the start function
                // trapping, or a resource limit (reported as a trap class).
                (None, Some(classify_native(&e)))
            }
        };
        Ok(Self {
            store,
            inst,
            helpers: None,
            names: None,
            memories,
            globals,
            start: start_out,
            start_fuel: None,
        })
    }

    /// `instrument(bin, cfg)` on wasmtime without engine fuel and with NaN
    /// canonicalisation OFF; the start export (if any) runs right after
    /// instantiation with the fuel the module starts with
    /// (`Config::start_fuel`).
    pub fn instrumented(bin: &[u8], seed: u64, cfg: &InstrConfig) -> Result<Self, String> {
        let out = instrument(bin, cfg).map_err(|e| format!("instrument: {e}"))?;
        Self::from_instrumented(&out, seed, false)
    }

    /// Runs an already instrumented module (`nan_canon` for the engine)
    /// with the store limits.
    pub fn from_instrumented(
        out: &Instrumented,
        seed: u64,
        nan_canon: bool,
    ) -> Result<Self, String> {
        Self::from_instrumented_opts(out, seed, nan_canon, true)
    }

    /// Runs an already instrumented module; `limits` = install the
    /// `StoreLimits` (off: only the module's own declared maxima apply, as
    /// on an engine without a host limiter). A failing instantiation (a
    /// segment out of bounds) is reported as the start outcome with no
    /// instance.
    pub fn from_instrumented_opts(
        out: &Instrumented,
        seed: u64,
        nan_canon: bool,
        limits: bool,
    ) -> Result<Self, String> {
        let engine = engine(false, nan_canon);
        let module = Module::new(engine, &out.bytes).map_err(|e| format!("compile: {e:?}"))?;
        let names = out.names.clone();
        let mut store = Store::new(engine, host(seed, Mode::Instrumented(names.clone())));
        if limits {
            store.limiter(|h| &mut h.limits);
        }
        let inst = match link(engine, &module).instantiate(&mut store, &module) {
            Ok(i) => i,
            Err(e) => {
                return Ok(Self {
                    store,
                    inst: None,
                    helpers: None,
                    names: Some(names),
                    memories: Vec::new(),
                    globals: Vec::new(),
                    start: Some(classify_native(&e)),
                    start_fuel: None,
                });
            }
        };
        let f = |s: &mut Store<Host>, n: &str| {
            inst.get_func(&mut *s, n)
                .unwrap_or_else(|| panic!("instrumented module lacks export {n:?}"))
        };
        let helpers = Helpers {
            begin: f(&mut store, &names.begin),
            get_fuel: f(&mut store, &names.get_fuel),
            get_why: f(&mut store, &names.get_why),
        };
        let mut r = Self {
            store,
            inst: Some(inst),
            helpers: Some(helpers),
            names: Some(names.clone()),
            memories: Vec::new(),
            globals: Vec::new(),
            start: None,
            start_fuel: None,
        };
        if let Some(s) = names.start.clone() {
            let start = f(&mut r.store, &s);
            // The start runs with the module's initial fuel
            // (`Config::start_fuel` = budget - 1); used = (budget - 1) -
            // left + 1 (wasmtime's start-up call charge).
            let initial = r.fuel_left();
            r.start_fuel = Some(initial);
            let res = start.call(&mut r.store, &[], &mut []);
            r.start = Some(r.finish(res, (initial + 1).max(0) as u64));
        }
        Ok(r)
    }

    /// Sets which exported memories and mutable globals the state digest
    /// covers (take them from the original module with [`shape`]).
    pub fn digest_items(&mut self, memories: Vec<String>, globals: Vec<String>) {
        self.memories = memories;
        self.globals = globals;
    }

    /// The exported names the digest covers.
    pub fn digest_names(&self) -> (Vec<String>, Vec<String>) {
        (self.memories.clone(), self.globals.clone())
    }

    /// True for an instrumented runner.
    pub fn is_instrumented(&self) -> bool {
        self.helpers.is_some()
    }

    /// The instrumentation names (instrumented runners).
    pub fn names(&self) -> Option<&Names> {
        self.names.as_ref()
    }

    /// Sets the table's switch names `id_of(0, ..)` resolves.
    pub fn set_switch_names(&mut self, names: &[(Vec<u8>, i32)]) {
        let mut v = names.to_vec();
        v.sort();
        self.store.data_mut().switch_names = v;
    }

    /// Calls the instrumented module's `begin(budget)` (sets the fuel left,
    /// clears `why`, resets the depth counter).
    pub fn begin(&mut self, budget: u64) {
        let h = self.helpers.clone().expect("instrumented");
        h.begin
            .call(
                &mut self.store,
                &[Val::F64((budget as f64).to_bits())],
                &mut [],
            )
            .expect("begin traps");
    }

    /// Sets what `tick()` returns.
    pub fn set_tick(&mut self, t: i64) {
        self.store.data_mut().tick = t;
    }

    /// An exported function of the instance.
    pub fn func(&mut self, name: &str) -> Option<Func> {
        let inst = self.inst?;
        inst.get_func(&mut self.store, name)
    }

    /// Calls export `name` with `args` and `budget` fuel.
    pub fn call(&mut self, name: &str, args: &[Val], budget: u64) -> Outcome {
        let f = self
            .func(name)
            .unwrap_or_else(|| panic!("missing export {name:?}"));
        self.call_func(f, args, budget)
    }

    /// Calls `f` with `args` and `budget` fuel.
    pub fn call_func(&mut self, f: Func, args: &[Val], budget: u64) -> Outcome {
        match self.helpers.clone() {
            None => self.store.set_fuel(budget).expect("set_fuel"),
            Some(h) => h
                .begin
                .call(
                    &mut self.store,
                    &[Val::F64((budget as f64).to_bits())],
                    &mut [],
                )
                .expect("begin traps"),
        }
        let ty = f.ty(&self.store);
        let mut results: Vec<Val> = ty
            .results()
            .map(|t| Val::default_for_ty(&t).unwrap_or(Val::I32(0)))
            .collect();
        let res = f.call(&mut self.store, args, &mut results);
        self.finish(res, budget)
    }

    fn finish(&mut self, res: Result<(), Error>, budget: u64) -> Outcome {
        match res {
            Ok(()) => Outcome::Ok(budget - (self.fuel_left().max(0) as u64).min(budget)),
            Err(e) => match self.helpers.clone() {
                None => classify_native(&e),
                Some(_) => {
                    let why = self.why();
                    if why == WHY_FUEL {
                        Outcome::Exhausted
                    } else if why == WHY_DEPTH {
                        Outcome::Stack(Kill::Depth)
                    } else {
                        match e.downcast_ref::<Trap>() {
                            Some(Trap::StackOverflow) => {
                                Outcome::Trap("instrumented StackOverflow (not WHY_DEPTH)".into())
                            }
                            Some(t) => Outcome::Trap(format!("{t:?}")),
                            None => Outcome::Trap(format!("{}", e.root_cause())),
                        }
                    }
                }
            },
        }
    }

    /// Fuel left now (instrumented: `get_fuel()` as an integer).
    pub fn fuel_left(&mut self) -> i64 {
        match self.helpers.clone() {
            None => self.store.get_fuel().expect("get_fuel") as i64,
            Some(h) => {
                let mut out = [Val::F64(0)];
                h.get_fuel
                    .call(&mut self.store, &[], &mut out)
                    .expect("get_fuel traps");
                let f = out[0].unwrap_f64();
                assert_eq!(f, f.trunc(), "get_fuel returned a fraction: {f}");
                f as i64
            }
        }
    }

    /// The instrumented module's `get_why()` (0 natively).
    pub fn why(&mut self) -> i32 {
        match self.helpers.clone() {
            None => 0,
            Some(h) => {
                let mut out = [Val::I32(0)];
                h.get_why
                    .call(&mut self.store, &[], &mut out)
                    .expect("get_why traps");
                out[0].unwrap_i32()
            }
        }
    }

    /// An exported i32 or i64 global's value (as i64).
    pub fn global_i64(&mut self, name: &str) -> i64 {
        let inst = self.inst.expect("instance");
        match inst.get_global(&mut self.store, name) {
            Some(g) => match g.get(&mut self.store) {
                Val::I32(v) => v.into(),
                Val::I64(v) => v,
                v => panic!("global {name:?} is {v:?}"),
            },
            None => panic!("no exported global {name:?}"),
        }
    }

    /// The instrumented module's depth global (estimated frame bytes in
    /// use).
    pub fn depth_global(&mut self) -> i64 {
        let n = self.names.clone().expect("instrumented").depth;
        self.global_i64(&n)
    }

    /// The host calls since the last call to this.
    pub fn take_log(&mut self) -> Vec<HostCall> {
        std::mem::take(&mut self.store.data_mut().log)
    }

    /// The next value the host generator would draw (the RNG state digest).
    pub fn rng_digest(&self) -> u64 {
        self.store.data().rng.clone().next_u64()
    }

    /// FNV-1a over the digest memories' bytes and mutable globals' bits.
    pub fn state_digest(&mut self) -> u64 {
        let Some(inst) = self.inst else { return 0 };
        let mut h = fnv(0, b"state");
        for m in self.memories.clone() {
            if let Some(mem) = inst.get_memory(&mut self.store, &m) {
                h = fnv(h, mem.data(&self.store));
                h = fnv(h, &(mem.data_size(&self.store) as u64).to_le_bytes());
            }
        }
        for g in self.globals.clone() {
            if let Some(gl) = inst.get_global(&mut self.store, &g) {
                let bits: u128 = match gl.get(&mut self.store) {
                    Val::I32(v) => v as u32 as u128,
                    Val::I64(v) => v as u64 as u128,
                    Val::F32(v) => v as u128,
                    Val::F64(v) => v as u128,
                    Val::V128(v) => v.as_u128(),
                    Val::FuncRef(f) => u128::from(f.is_some()),
                    Val::ExternRef(r) => u128::from(r.is_some()),
                    _ => 7,
                };
                h = fnv(h, &bits.to_le_bytes());
            }
        }
        h
    }

    /// FNV-1a of the exported memory "memory" (0 when absent).
    pub fn memory_digest(&mut self) -> u64 {
        let Some(inst) = self.inst else { return 0 };
        match inst.get_memory(&mut self.store, "memory") {
            Some(m) => fnv(0, m.data(&self.store)),
            None => 0,
        }
    }
}

/// Seeded argument values for a parameter list (null references for
/// reference types).
pub fn seeded_args(params: impl Iterator<Item = ValType>, rng: &mut Pcg32) -> Vec<Val> {
    params
        .map(|t| match t {
            ValType::I32 => Val::I32(small_i64(rng) as i32),
            ValType::I64 => Val::I64(small_i64(rng)),
            ValType::F32 => Val::F32(f32_bits(rng)),
            ValType::F64 => Val::F64(f64_bits(rng)),
            other => Val::default_for_ty(&other).unwrap_or(Val::I32(0)),
        })
        .collect()
}

/// Mostly small integers, sometimes extremes.
fn small_i64(rng: &mut Pcg32) -> i64 {
    match rng.next_u32() % 8 {
        0 => 0,
        1 => -1,
        2 => i64::from(i32::MAX),
        3 => i64::from(i32::MIN),
        4 => rng.next_u64() as i64,
        _ => i64::from(rng.next_u32() % 300),
    }
}

/// f32 bits including NaN payloads, zeros, infinities and subnormals.
fn f32_bits(rng: &mut Pcg32) -> u32 {
    const S: [u32; 8] = [
        0x7fa0_0001,
        0xffc0_0000,
        0x8000_0000,
        0x7f80_0000,
        0x0000_0001,
        0x3fc0_0000,
        0xc020_0000,
        0x7fc0_0000,
    ];
    let r = rng.next_u32();
    if r.is_multiple_of(3) {
        rng.next_u32()
    } else {
        S[(r as usize >> 2) % S.len()]
    }
}

/// f64 bits including NaN payloads, zeros, infinities and subnormals.
fn f64_bits(rng: &mut Pcg32) -> u64 {
    const S: [u64; 8] = [
        0x7ff4_0000_0000_0001,
        0xfff8_0000_0000_0000,
        0x8000_0000_0000_0000,
        0x7ff0_0000_0000_0000,
        0x0000_0000_0000_0001,
        0x3ff8_0000_0000_0000,
        0xc004_0000_0000_0000,
        0x7ff8_0000_0000_0000,
    ];
    let r = rng.next_u32();
    if r.is_multiple_of(3) {
        rng.next_u64()
    } else {
        S[(r as usize >> 2) % S.len()]
    }
}

/// The spike's adversarial imports (a subset of [`ALL_IMPORTS`], named).
pub const IMPORTS: &str = r#"
  (import "pinball" "set_score" (func $set_score (param i32 i64)))
  (import "pinball" "random" (func $random (param i64 i64) (result i64)))
  (import "pinball" "tick" (func $tick (result i64)))
  (import "pinball" "pulse_coil" (func $pulse (param i32 i32)))
  (import "pinball" "hold_coil" (func $hold (param i32 i32)))
  (import "pinball" "set_lamp" (func $lamp (param i32 f32)))
  (import "pinball" "id_of" (func $id_of (param i32 i32 i32) (result i32)))
"#;

/// The spike's `m(extra, init, tick, switch)` module wrapper.
pub fn m(extra: &str, init: &str, tick: &str, switch: &str) -> String {
    format!(
        r#"(module {IMPORTS}
  (memory (export "memory") 1)
  {extra}
  (func (export "on_init") {init})
  (func (export "on_tick") {tick})
  (func (export "on_switch_edge") (param $id i32) (param $closed i32) {switch}))"#
    )
}

/// WAT text to binary.
pub fn wat(s: &str) -> Vec<u8> {
    wat::parse_str(s).unwrap_or_else(|e| panic!("bad WAT: {e}\n{s}"))
}

/// The scores (`set_score(slot, value)` values) in a host-call log.
pub fn scores(log: &[HostCall]) -> Vec<i64> {
    log.iter()
        .filter(|c| c.func == "set_score")
        .map(|c| c.args[1])
        .collect()
}

/// The production tables with a committed `rules.wasm`.
pub const TABLES: [&str; 3] = ["apex_circuit", "sky_deck", "feature_lab"];

/// A table's directory under `tables/`.
pub fn table_dir(table: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tables")
        .join(table)
}

/// A production table's committed `rules.wasm`.
pub fn production(table: &str) -> Vec<u8> {
    std::fs::read(table_dir(table).join("rules.wasm")).expect("rules.wasm")
}

/// `(name, number)` of every `[[switches]]` entry of the table's
/// `table.toml` (a line scan, as `spec_instr_fuel_exact` does).
pub fn switch_list(table: &str) -> Vec<(Vec<u8>, i32)> {
    let text = std::fs::read_to_string(table_dir(table).join("table.toml")).expect("table.toml");
    let mut out = Vec::new();
    let (mut in_switch, mut name, mut number) = (false, None::<String>, None::<i32>);
    let mut flush = |name: &mut Option<String>, number: &mut Option<i32>| {
        if let (Some(n), Some(k)) = (name.take(), number.take()) {
            out.push((n.into_bytes(), k));
        }
    };
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            flush(&mut name, &mut number);
            in_switch = line == "[[switches]]";
            continue;
        }
        if !in_switch {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "id" => name = Some(v.trim().trim_matches('"').to_owned()),
            "number" => number = v.trim().parse().ok(),
            _ => {}
        }
    }
    flush(&mut name, &mut number);
    out
}

/// A production callback.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Cb {
    /// `on_init`.
    Init,
    /// `on_tick`.
    Tick,
    /// `on_switch_edge(id, closed)`.
    Edge(i32, i32),
}

impl Runner {
    /// Runs a production callback with `budget` fuel.
    pub fn cb(&mut self, cb: Cb, budget: u64) -> Outcome {
        match cb {
            Cb::Init => self.call("on_init", &[], budget),
            Cb::Tick => self.call("on_tick", &[], budget),
            Cb::Edge(id, c) => self.call("on_switch_edge", &[Val::I32(id), Val::I32(c)], budget),
        }
    }
}

/// Seeded game-like traffic (as `spec_instr_fuel_exact`): `on_init`, then
/// every tick 0-3 `on_switch_edge` calls (half on the table's switch
/// numbers) and an `on_tick`. `each` sees every callback and its outcome
/// and returns false to stop.
pub fn traffic(
    r: &mut Runner,
    numbers: &[i32],
    seed: u64,
    ticks: i64,
    mut each: impl FnMut(&mut Runner, Cb, Outcome) -> bool,
) {
    let o = r.cb(Cb::Init, BUDGET);
    if !each(r, Cb::Init, o) {
        return;
    }
    let mut t = Pcg32::seed_from_u64(seed ^ 0x0172_0172_0172_0172);
    let mut closed = [false; 256];
    for tick in 1..=ticks {
        r.set_tick(tick);
        for _ in 0..t.next_u32() % 4 {
            let x = t.next_u32();
            let id = if x & 1 == 0 {
                numbers[(x >> 1) as usize % numbers.len()]
            } else {
                ((x >> 1) & 0xff) as i32
            };
            let slot = (id & 0xff) as usize;
            if (x >> 9) & 7 != 0 {
                closed[slot] = !closed[slot];
            }
            let cb = Cb::Edge(id, i32::from(closed[slot]));
            let o = r.cb(cb, BUDGET);
            if !each(r, cb, o) {
                return;
            }
        }
        let o = r.cb(Cb::Tick, BUDGET);
        if !each(r, Cb::Tick, o) {
            return;
        }
    }
}
