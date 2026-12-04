//! Runs a module natively (wasmtime fuel) and instrumented (the rewrite's
//! fuel on wasmtime without engine fuel, and on wasmi with the `wasmi`
//! feature), and compares what the host can observe.

use super::super::{Config, Instrumented, instrument};
use std::sync::OnceLock;
use wasmtime::{Caller, Engine, Instance, Linker, Module, Store, Trap, Val};

/// What one call did, as the host sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Outcome {
    /// `Done(result bits)`, `OutOfFuel`, or `Trap(code)`.
    pub kind: Kind,
    /// Fuel used: the budget minus the fuel left (clamped at 0 like
    /// wasmtime's `get_fuel`).
    pub used: u64,
    /// Host calls made (the kill point of a run that never completes).
    pub host_calls: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Done(Vec<u64>),
    OutOfFuel,
    Trap(String),
}

/// Host state: calls made and the deterministic `random` sequence.
#[derive(Default)]
pub(super) struct Host {
    calls: u32,
    /// Export name of the instrumented fuel global (`None` natively).
    fuel_global: Option<String>,
}

fn random(h: &mut Host) -> i32 {
    h.calls += 1;
    i32::try_from((h.calls.wrapping_mul(2_654_435_761) >> 20) & 0xff).unwrap_or(0)
}

/// The engine config of `pin_script::wasm` (`engine()`), with or without
/// fuel.
fn config(fuel: bool) -> wasmtime::Config {
    let mut c = wasmtime::Config::new();
    c.consume_fuel(fuel)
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
        .memory_init_cow(false)
        .max_wasm_stack(super::super::super::MAX_WASM_STACK_BYTES)
        .wasm_simd(false)
        .wasm_tail_call(false)
        .wasm_extended_const(false);
    c
}

pub(super) fn native_engine() -> &'static Engine {
    static E: OnceLock<Engine> = OnceLock::new();
    E.get_or_init(|| Engine::new(&config(true)).expect("native engine"))
}

pub(super) fn plain_engine() -> &'static Engine {
    static E: OnceLock<Engine> = OnceLock::new();
    E.get_or_init(|| Engine::new(&config(false)).expect("plain engine"))
}

/// The test imports, module `pinball`: `random() -> i32` (counts host
/// calls) and `charge(n: i32)` (takes `n` fuel through the store natively,
/// through the exported fuel global when instrumented, clamped at 0 like
/// `Store::set_fuel`).
pub(super) fn linker(engine: &Engine) -> Linker<Host> {
    let mut l = Linker::new(engine);
    l.func_wrap("pinball", "random", |mut c: Caller<'_, Host>| {
        random(c.data_mut())
    })
    .expect("random");
    l.func_wrap(
        "pinball",
        "charge",
        |mut c: Caller<'_, Host>, n: i32| -> wasmtime::Result<()> {
            c.data_mut().calls += 1;
            let n = u64::from(n.cast_unsigned());
            match c.data().fuel_global.clone() {
                None => {
                    let f = c.get_fuel()?;
                    c.set_fuel(f.saturating_sub(n))?;
                }
                Some(name) => {
                    let g = c
                        .get_export(&name)
                        .and_then(|e| e.into_global())
                        .ok_or_else(|| wasmtime::format_err!("no fuel global"))?;
                    let left = g.get(&mut c).i64().unwrap_or(0);
                    let new = left.saturating_sub(i64::try_from(n).unwrap_or(i64::MAX));
                    g.set(&mut c, Val::I64(new.max(0)))?;
                }
            }
            Ok(())
        },
    )
    .expect("charge");
    l
}

fn bits(v: &Val) -> u64 {
    match v {
        Val::I32(x) => u64::from(x.cast_unsigned()),
        Val::I64(x) => x.cast_unsigned(),
        Val::F32(x) => u64::from(*x),
        Val::F64(x) => *x,
        _ => 0,
    }
}

fn trap_name(e: &wasmtime::Error) -> String {
    match e.downcast_ref::<Trap>() {
        Some(t) => format!("{t:?}"),
        None => "host".into(),
    }
}

/// A module compiled for both sides.
pub(super) struct Pair {
    pub native: Module,
    pub instr: Module,
    pub inst: Instrumented,
    #[cfg(feature = "wasmi")]
    pub wasmi: wasmi::Module,
}

impl Pair {
    pub(super) fn new(bin: &[u8]) -> Self {
        let inst = instrument(bin, &Config::engine(1_000_000)).expect("instrument");
        wasmparser::Validator::new_with_features(super::super::FEATURES)
            .validate_all(&inst.bytes)
            .expect("instrumented module validates");
        Self {
            native: Module::new(native_engine(), bin).expect("native compile"),
            instr: Module::new(plain_engine(), &inst.bytes).expect("instrumented compile"),
            #[cfg(feature = "wasmi")]
            wasmi: wasmi::Module::new(&wasmi_engine(), &inst.bytes).expect("wasmi compile"),
            inst,
        }
    }

    /// The original on native wasmtime with `budget` fuel.
    pub(super) fn native(&self, export: &str, args: &[Val], budget: u64) -> Outcome {
        let mut store = Store::new(native_engine(), Host::default());
        store.set_fuel(u64::MAX / 4).expect("fuel");
        let instance = linker(native_engine())
            .instantiate(&mut store, &self.native)
            .expect("instantiate native");
        let f = instance.get_func(&mut store, export).expect("export");
        let mut results = vec![Val::I32(0); f.ty(&store).results().len()];
        store.data_mut().calls = 0;
        store.set_fuel(budget).expect("fuel");
        let r = f.call(&mut store, args, &mut results);
        let used = budget - store.get_fuel().expect("fuel");
        let kind = match r {
            Ok(()) => Kind::Done(results.iter().map(bits).collect()),
            Err(e) if matches!(e.downcast_ref::<Trap>(), Some(Trap::OutOfFuel)) => Kind::OutOfFuel,
            Err(e) => Kind::Trap(trap_name(&e)),
        };
        Outcome {
            kind,
            used,
            host_calls: store.data().calls,
        }
    }

    /// The instrumented module on wasmtime without engine fuel.
    pub(super) fn instrumented(&self, export: &str, args: &[Val], budget: u64) -> Outcome {
        let names = &self.inst.names;
        let mut store = Store::new(plain_engine(), Host::default());
        let instance = linker(plain_engine())
            .instantiate(&mut store, &self.instr)
            .expect("instantiate instrumented");
        store.data_mut().fuel_global = Some(names.fuel.clone());
        if let Some(start) = &names.start {
            // The exported start function runs right after instantiation.
            instance
                .get_typed_func::<(), ()>(&mut store, start)
                .expect("start export")
                .call(&mut store, ())
                .expect("start");
        }
        let begin = instance
            .get_typed_func::<f64, ()>(&mut store, &names.begin)
            .expect("begin");
        let get_fuel = instance
            .get_typed_func::<(), f64>(&mut store, &names.get_fuel)
            .expect("get_fuel");
        let get_why = instance
            .get_typed_func::<(), i32>(&mut store, &names.get_why)
            .expect("get_why");
        let f = instance.get_func(&mut store, export).expect("export");
        let mut results = vec![Val::I32(0); f.ty(&store).results().len()];
        store.data_mut().calls = 0;
        begin.call(&mut store, budget as f64).expect("begin");
        let r = f.call(&mut store, args, &mut results);
        let left = get_fuel.call(&mut store, ()).expect("get_fuel");
        let why = get_why.call(&mut store, ()).expect("get_why");
        let used = budget - if left > 0.0 { left as u64 } else { 0 };
        let kind = match r {
            Ok(()) => Kind::Done(results.iter().map(bits).collect()),
            Err(_) if why == super::super::WHY_FUEL => Kind::OutOfFuel,
            Err(e) => Kind::Trap(trap_name(&e)),
        };
        Outcome {
            kind,
            used,
            host_calls: store.data().calls,
        }
    }

    /// Smallest budget in `1..=max` with which the native run does not run
    /// out of fuel (`None` if even `max` runs out).
    pub(super) fn native_min_budget(&self, export: &str, args: &[Val], max: u64) -> Option<u64> {
        let ok = |b| self.native(export, args, b).kind != Kind::OutOfFuel;
        if !ok(max) {
            return None;
        }
        let (mut lo, mut hi) = (0u64, max);
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if ok(mid) {
                hi = mid;
            } else {
                lo = mid;
            }
        }
        Some(hi)
    }

    /// The instrumented module agrees with native wasmtime at `budget`
    /// (and on wasmi, with the `wasmi` feature).
    pub(super) fn assert_at(&self, export: &str, args: &[Val], budget: u64, what: &str) {
        let n = self.native(export, args, budget);
        let i = self.instrumented(export, args, budget);
        assert_eq!(i, n, "{what}: instrumented vs native at budget {budget}");
        #[cfg(feature = "wasmi")]
        {
            let w = self.wasmi(export, args, budget);
            assert_eq!(w, coarse(&n), "{what}: wasmi vs native at budget {budget}");
        }
    }

    /// Full parity: equal outcome at a large budget, the same kill point
    /// (smallest completing budget `m`; checked at `m - 1`, `m`, `m + 1`),
    /// and equal outcomes at a few small budgets.
    pub(super) fn assert_parity(
        &self,
        export: &str,
        args: &[Val],
        max: u64,
        what: &str,
    ) -> Outcome {
        let big = self.native(export, args, max);
        self.assert_at(export, args, max, what);
        if let Some(m) = self.native_min_budget(export, args, max) {
            for b in [m.saturating_sub(1).max(1), m, m + 1] {
                self.assert_at(export, args, b, what);
            }
        }
        for b in [1, 2, 3, 5, 8, 13, 50] {
            if b < max {
                self.assert_at(export, args, b, what);
            }
        }
        big
    }
}

/// Instantiates an instrumented module on `engine` with the test imports
/// (nothing runs: the start function is an export).
pub(super) fn instantiate(inst: &Instrumented, engine: &Engine) -> (Store<Host>, Instance) {
    let module = Module::new(engine, &inst.bytes).expect("compile instrumented");
    let mut store = Store::new(engine, Host::default());
    let instance = linker(engine)
        .instantiate(&mut store, &module)
        .expect("instantiate instrumented");
    store.data_mut().fuel_global = Some(inst.names.fuel.clone());
    (store, instance)
}

/// The `i32` value of the exported global `name`.
pub(super) fn global_i32(store: &mut Store<Host>, instance: &Instance, name: &str) -> i32 {
    instance
        .get_global(&mut *store, name)
        .and_then(|g| g.get(&mut *store).i32())
        .expect("i32 global")
}

/// Parses WAT (test inputs only).
pub(super) fn wat(text: &str) -> Vec<u8> {
    wat::parse_str(text).unwrap_or_else(|e| panic!("bad test WAT: {e}\n{text}"))
}

#[cfg(feature = "wasmi")]
fn wasmi_engine() -> wasmi::Engine {
    static E: OnceLock<wasmi::Engine> = OnceLock::new();
    E.get_or_init(wasmi::Engine::default).clone()
}

/// Trap codes differ between engines: wasmi outcomes compare as "trap".
#[cfg(feature = "wasmi")]
fn coarse(o: &Outcome) -> Outcome {
    let mut o = o.clone();
    if let Kind::Trap(_) = o.kind {
        o.kind = Kind::Trap("trap".into());
    }
    o
}

#[cfg(feature = "wasmi")]
impl Pair {
    /// The instrumented module on wasmi 2.0.2.
    pub(super) fn wasmi(&self, export: &str, args: &[Val], budget: u64) -> Outcome {
        use wasmi::{Caller as WCaller, Linker as WLinker, Store as WStore, Val as WVal};
        let engine = wasmi_engine();
        let mut store = WStore::new(&engine, Host::default());
        let mut l = WLinker::<Host>::new(&engine);
        l.func_wrap("pinball", "random", |mut c: WCaller<'_, Host>| {
            random(c.data_mut())
        })
        .expect("random");
        l.func_wrap(
            "pinball",
            "charge",
            |mut c: WCaller<'_, Host>, n: i32| -> Result<(), wasmi::Error> {
                c.data_mut().calls += 1;
                let name = c.data().fuel_global.clone().unwrap_or_default();
                let g = c
                    .get_export(&name)
                    .and_then(|e| e.into_global())
                    .ok_or_else(|| wasmi::Error::new("no fuel global"))?;
                let left = match g.get(&c) {
                    WVal::I64(v) => v,
                    _ => 0,
                };
                let new = left.saturating_sub(i64::from(n.cast_unsigned()));
                g.set(&mut c, WVal::I64(new.max(0)))
                    .map_err(|e| wasmi::Error::new(e.to_string()))?;
                Ok(())
            },
        )
        .expect("charge");
        let instance = l
            .instantiate_and_start(&mut store, &self.wasmi)
            .expect("instantiate wasmi");
        let names = &self.inst.names;
        store.data_mut().fuel_global = Some(names.fuel.clone());
        if let Some(start) = &names.start {
            instance
                .get_typed_func::<(), ()>(&store, start)
                .expect("start export")
                .call(&mut store, ())
                .expect("start");
        }
        let begin = instance
            .get_typed_func::<f64, ()>(&store, &names.begin)
            .expect("begin");
        let get_fuel = instance
            .get_typed_func::<(), f64>(&store, &names.get_fuel)
            .expect("get_fuel");
        let get_why = instance
            .get_typed_func::<(), i32>(&store, &names.get_why)
            .expect("get_why");
        let f = instance.get_func(&store, export).expect("export");
        let args: Vec<WVal> = args
            .iter()
            .map(|a| match a {
                Val::I32(x) => WVal::I32(*x),
                Val::I64(x) => WVal::I64(*x),
                _ => WVal::I32(0),
            })
            .collect();
        let n_results = f.ty(&store).results().len();
        let mut results = vec![WVal::I32(0); n_results];
        store.data_mut().calls = 0;
        begin.call(&mut store, budget as f64).expect("begin");
        let r = f.call(&mut store, &args, &mut results);
        let left = get_fuel.call(&mut store, ()).expect("get_fuel");
        let why = get_why.call(&mut store, ()).expect("get_why");
        let used = budget - if left > 0.0 { left as u64 } else { 0 };
        let kind = match r {
            Ok(()) => Kind::Done(
                results
                    .iter()
                    .map(|v| match v {
                        WVal::I32(x) => u64::from(x.cast_unsigned()),
                        WVal::I64(x) => x.cast_unsigned(),
                        WVal::F32(x) => u64::from(x.to_bits()),
                        WVal::F64(x) => x.to_bits(),
                        _ => 0,
                    })
                    .collect(),
            ),
            Err(_) if why == super::super::WHY_FUEL => Kind::OutOfFuel,
            Err(_) => Kind::Trap("trap".into()),
        };
        Outcome {
            kind,
            used,
            host_calls: store.data().calls,
        }
    }
}
