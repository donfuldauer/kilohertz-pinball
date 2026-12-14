//! Shared harness for the #171 KP-077 spec tests (REQ-WEB-006, SPEC 3.4,
//! D10): one deterministic host stub for the `pinball` imports, run twice on
//! wasmtime 50.0.1 —
//!
//! * **native**: the original module with `consume_fuel(true)`,
//!   `set_fuel(budget)` before each callback, fuel used =
//!   `budget - get_fuel()`, exhaustion = `Trap::OutOfFuel`;
//! * **instrumented**: `instrument(bytes, &Config::engine(BUDGET))` with
//!   engine fuel metering off, `begin(budget)` before each callback, fuel
//!   used = `budget - get_fuel()`, exhaustion = a trap with `why ==
//!   WHY_FUEL`.
//!
//! `id_of` charges `len + 1` fuel after its kind and bounds checks (as
//! `host_core::id_of` does): through the store's fuel natively, through the
//! module's exported `get_fuel`/`set_fuel` helpers when instrumented. Every
//! host call is logged as `(function, argument bits, result bits)`, so two
//! runs with equal logs took the same path through the rules.
//!
//! Black-box: only the public `pin_script::wasm::instrument` API is used.
#![allow(dead_code)]

use pin_core::{Pcg32, Rng, SeedableRng};
use pin_script::wasm::instrument::{Config as InstrConfig, Names, WHY_FUEL, instrument};
use std::fmt;
use wasmtime::{
    Caller, Config, Engine, Error, Extern, Instance, Linker, Module, Store, Trap, TypedFunc, Val,
};

/// Per-callback fuel of `WasmConfig::engine()` (D45).
pub const BUDGET: u64 = 100_000;

/// Number of `id_of` kinds (`0..KINDS`; 0 is switches).
pub const KINDS: i32 = 11;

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

/// Which engine accounting a harness uses.
#[derive(Clone, Debug)]
pub enum Mode {
    /// Original module, wasmtime fuel.
    Native,
    /// Instrumented module, its own fuel (exported names).
    Instrumented(Names),
}

/// The host stub's state: a seeded generator, a tick counter, the call log
/// and the switch-name map read from the table.
pub struct Host {
    rng: Pcg32,
    /// Current tick (what `tick()` returns).
    pub tick: i64,
    /// Every host call since the last [`Harness::take_log`].
    pub log: Vec<HostCall>,
    mode: Mode,
    /// `(name, number)` of the table's switches (sorted by name).
    switch_names: Vec<(Vec<u8>, i32)>,
    /// Ids `id_of(0, ..)` returned (sorted, deduplicated).
    pub switch_ids: Vec<i32>,
    /// Production native limits (2 MiB memory, 65 536 table elements); native mode only.
    limits: wasmtime::StoreLimits,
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

fn export_func(caller: &mut Caller<'_, Host>, name: &str) -> wasmtime::Func {
    match caller.get_export(name) {
        Some(Extern::Func(f)) => f,
        _ => panic!("instrumented module does not export function {name:?}"),
    }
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

/// The linker with all 18 `pinball` imports.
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
        // Drained, one ball and multiball phases in turn.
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
            if kind == 0
                && let Err(i) = host.switch_ids.binary_search(&id)
            {
                host.switch_ids.insert(i, id);
            }
            host.note("id_of", &[kind.into(), ptr.into(), len.into()], id.into());
            Ok(id)
        },
    )
    .expect("id_of");
    l
}

/// A callback.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Cb {
    /// `on_init`.
    Init,
    /// `on_tick`.
    Tick,
    /// `on_switch_edge(id, closed)`.
    Edge(i32, i32),
}

/// What a callback did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// Returned normally, having used this much fuel.
    Ok(u64),
    /// Stopped by fuel exhaustion.
    Exhausted,
    /// Any other trap (message).
    Trap(String),
}

/// The instrumented module's `begin`, `get_fuel` and `get_why`.
type Helpers = (TypedFunc<f64, ()>, TypedFunc<(), f64>, TypedFunc<(), i32>);

/// One module instance on one engine accounting.
pub struct Harness {
    store: Store<Host>,
    inst: Instance,
    init: TypedFunc<(), ()>,
    tick: TypedFunc<(), ()>,
    edge: TypedFunc<(i32, i32), ()>,
    /// Instrumented helpers: `begin`, `get_fuel`, `get_why`.
    helpers: Option<Helpers>,
}

fn engine(fuel: bool) -> Engine {
    let mut c = Config::new();
    c.consume_fuel(fuel);
    Engine::new(&c).expect("engine")
}

impl Harness {
    /// The original module on wasmtime fuel.
    pub fn native(bin: &[u8], seed: u64) -> Self {
        Self::build(bin, Mode::Native, seed, &[])
    }

    /// `instrument(bin, &Config::engine(BUDGET))`, unmetered.
    pub fn instrumented(bin: &[u8], seed: u64) -> Self {
        let out = instrument(bin, &InstrConfig::engine(BUDGET))
            .unwrap_or_else(|e| panic!("instrument failed: {e}"));
        Self::build(&out.bytes, Mode::Instrumented(out.names), seed, &[])
    }

    /// Both harnesses for `bin`, with the table's switch names.
    pub fn pair(bin: &[u8], seed: u64, switches: &[(Vec<u8>, i32)]) -> (Self, Self) {
        let out = instrument(bin, &InstrConfig::engine(BUDGET))
            .unwrap_or_else(|e| panic!("instrument failed: {e}"));
        (
            Self::build(bin, Mode::Native, seed, switches),
            Self::build(&out.bytes, Mode::Instrumented(out.names), seed, switches),
        )
    }

    fn build(bin: &[u8], mode: Mode, seed: u64, switches: &[(Vec<u8>, i32)]) -> Self {
        let native = matches!(mode, Mode::Native);
        let engine = engine(native);
        let module = Module::new(&engine, bin).unwrap_or_else(|e| panic!("compile: {e:?}"));
        let mut names = switches.to_vec();
        names.sort();
        let mut store = Store::new(
            &engine,
            Host {
                rng: Pcg32::seed_from_u64(seed),
                tick: 0,
                log: Vec::new(),
                mode: mode.clone(),
                switch_names: names,
                switch_ids: Vec::new(),
                limits: if native {
                    wasmtime::StoreLimitsBuilder::new()
                        .memory_size(2 << 20)
                        .table_elements(65_536)
                        .trap_on_grow_failure(false)
                        .build()
                } else {
                    wasmtime::StoreLimits::default()
                },
            },
        );
        if native {
            store.limiter(|h| &mut h.limits);
            store.set_fuel(BUDGET).expect("fuel");
        }
        let inst = linker(&engine)
            .instantiate(&mut store, &module)
            .unwrap_or_else(|e| panic!("instantiate: {e:?}"));
        let f = |s: &mut Store<Host>, n: &str| {
            inst.get_func(&mut *s, n)
                .unwrap_or_else(|| panic!("missing export {n:?}"))
        };
        let init = f(&mut store, "on_init").typed(&store).expect("on_init");
        let tick = f(&mut store, "on_tick").typed(&store).expect("on_tick");
        let edge = f(&mut store, "on_switch_edge")
            .typed(&store)
            .expect("on_switch_edge");
        let helpers = match &mode {
            Mode::Native => None,
            Mode::Instrumented(n) => Some((
                f(&mut store, &n.begin).typed(&store).expect("begin (f64)"),
                f(&mut store, &n.get_fuel)
                    .typed(&store)
                    .expect("get_fuel () -> f64"),
                f(&mut store, &n.get_why)
                    .typed(&store)
                    .expect("get_why () -> i32"),
            )),
        };
        Self {
            store,
            inst,
            init,
            tick,
            edge,
            helpers,
        }
    }

    /// True for the instrumented harness.
    pub fn is_instrumented(&self) -> bool {
        self.helpers.is_some()
    }

    /// Restarts the host stub's generator from `seed` (so a callback can
    /// be repeated on the same path).
    pub fn reseed(&mut self, seed: u64) {
        self.store.data_mut().rng = Pcg32::seed_from_u64(seed);
    }

    /// Sets what `tick()` returns.
    pub fn set_tick(&mut self, t: i64) {
        self.store.data_mut().tick = t;
    }

    /// Runs `cb` with [`BUDGET`].
    pub fn call(&mut self, cb: Cb) -> Outcome {
        self.call_with(cb, BUDGET)
    }

    /// Runs `cb` with `budget` fuel.
    pub fn call_with(&mut self, cb: Cb, budget: u64) -> Outcome {
        match self.helpers.clone() {
            None => self.store.set_fuel(budget).expect("set_fuel"),
            Some((begin, _, _)) => begin
                .call(&mut self.store, budget as f64)
                .expect("begin traps"),
        }
        let r = match cb {
            Cb::Init => self.init.call(&mut self.store, ()),
            Cb::Tick => self.tick.call(&mut self.store, ()),
            Cb::Edge(id, closed) => self.edge.call(&mut self.store, (id, closed)),
        };
        match r {
            // A callback may return with its fuel overdrawn (no check point
            // after the last charge); fuel left reads as 0 then, as
            // wasmtime's `get_fuel` saturates.
            Ok(()) => Outcome::Ok(budget - (self.fuel_left().max(0) as u64).min(budget)),
            Err(e) => {
                let host_fuel = e.is::<HostOutOfFuel>();
                match self.helpers.clone() {
                    None => {
                        if host_fuel || e.downcast_ref::<Trap>() == Some(&Trap::OutOfFuel) {
                            Outcome::Exhausted
                        } else {
                            Outcome::Trap(format!("{e} ({:?})", e.downcast_ref::<Trap>()))
                        }
                    }
                    Some(_) => {
                        if self.why() == WHY_FUEL {
                            Outcome::Exhausted
                        } else {
                            Outcome::Trap(format!(
                                "{e} ({:?}, host fuel refusal: {host_fuel})",
                                e.downcast_ref::<Trap>()
                            ))
                        }
                    }
                }
            }
        }
    }

    /// Fuel left now (instrumented: `get_fuel()` as an integer).
    pub fn fuel_left(&mut self) -> i64 {
        match self.helpers.clone() {
            None => self.store.get_fuel().expect("get_fuel") as i64,
            Some((_, get, _)) => {
                let f = get.call(&mut self.store, ()).expect("get_fuel traps");
                assert_eq!(f, f.trunc(), "get_fuel returned a fraction: {f}");
                f as i64
            }
        }
    }

    /// The instrumented module's `get_why()` (0 natively).
    pub fn why(&mut self) -> i32 {
        match self.helpers.clone() {
            None => 0,
            Some((_, _, w)) => w.call(&mut self.store, ()).expect("get_why traps"),
        }
    }

    /// The instrumented module's exported fuel global, as an `i64`.
    pub fn fuel_global(&mut self, name: &str) -> i64 {
        match self.inst.get_global(&mut self.store, name) {
            Some(g) => match g.get(&mut self.store) {
                Val::I64(v) => v,
                v => panic!("fuel global {name:?} is {v:?}, not i64"),
            },
            None => panic!("no exported global {name:?}"),
        }
    }

    /// The instrumented module's exported `why` global.
    pub fn why_global(&mut self, name: &str) -> i32 {
        match self.inst.get_global(&mut self.store, name) {
            Some(g) => match g.get(&mut self.store) {
                Val::I32(v) => v,
                v => panic!("why global {name:?} is {v:?}, not i32"),
            },
            None => panic!("no exported global {name:?}"),
        }
    }

    /// The host calls since the last call to this.
    pub fn take_log(&mut self) -> Vec<HostCall> {
        std::mem::take(&mut self.store.data_mut().log)
    }

    /// Switch ids `id_of(0, ..)` has returned.
    pub fn switch_ids(&self) -> Vec<i32> {
        self.store.data().switch_ids.clone()
    }

    /// FNV-1a of the exported memory's bytes.
    pub fn memory_digest(&mut self) -> u64 {
        let mem = self
            .inst
            .get_memory(&mut self.store, "memory")
            .expect("memory export");
        fnv(0, mem.data(&self.store))
    }
}

/// The `adversarial.rs` imports of the spike's boundary cases.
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
