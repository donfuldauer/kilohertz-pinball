//! The wasmtime glue of the `pinball` import module: [`define`] registers
//! the 18 imports of [`super::abi::IMPORTS`] in a wasmtime `Linker`, and
//! [`HostState`] is the data of one wasmtime `Store`.
//!
//! The host functions themselves (argument validation, queue writes, ids,
//! the host PCG, the callback context) are the engine-neutral
//! [`super::host_core`]; each closure here only passes the guest's
//! arguments to the matching [`HostCore`] method and turns a [`HostTrap`]
//! into a wasmtime error carrying [`HostTrap::text`]. `id_of` reads guest
//! memory through the `Caller` and charges its fuel to the instrumented
//! module's fuel global ([`charge`], #173 KP-079); a charge that exhausts
//! the fuel is wasmtime's out-of-fuel trap, so it classifies as
//! `BudgetExceeded`.
//!
//! The success paths never allocate: errors (which fault the script) do.

use super::abi::MODULE;
use super::host_core::{self, GuestMemory, HostCore, HostTrap, IdTables};
use pin_core::HostCtx;
use std::sync::Arc;
use wasmtime::{Caller, Extern, Global, Linker, Memory, StoreLimits, Trap, Val};

/// The data of one wasmtime `Store`.
pub(crate) struct HostState {
    /// The engine-neutral host state (context, bookkeeping, names).
    pub(crate) core: HostCore,
    /// The store's resource limits.
    pub(crate) limits: StoreLimits,
    /// The instance's exported memory, once instantiation finished.
    pub(crate) memory: Option<Memory>,
    /// The instrumented module's fuel global (`i64`, the fuel left), set
    /// right after instantiation, before the start function runs.
    pub(crate) fuel: Option<Global>,
}

impl HostState {
    /// Fresh state for a store with `limits`.
    pub(crate) fn new(names: Arc<IdTables>, limits: StoreLimits) -> Self {
        Self {
            core: HostCore::new(names),
            limits,
            memory: None,
            fuel: None,
        }
    }

    /// Makes `ctx` visible to the imports until [`Self::leave`] (see
    /// [`HostCore::enter`]).
    pub(crate) fn enter(&mut self, ctx: &mut HostCtx<'_>) {
        self.core.enter(ctx);
    }

    /// Hides the context again.
    pub(crate) fn leave(&mut self) {
        self.core.leave();
    }
}

/// The wasmtime error for a host trap: its fixed text.
fn trap(t: HostTrap) -> wasmtime::Error {
    wasmtime::Error::msg(t.text())
}

/// Charges `cost` fuel units for host work done on the guest's behalf,
/// to the instrumented module's fuel global (read clamped at 0, like
/// wasmtime's `get_fuel`). When `cost` exceeds what is left the fuel
/// becomes 0 and the call traps with `Trap::OutOfFuel`. Allocation-free.
fn charge(c: &mut Caller<'_, HostState>, cost: u64) -> wasmtime::Result<()> {
    // Set by `Live::new` before any guest code runs; without it nothing
    // is left to charge.
    let Some(g) = c.data().fuel else {
        return Err(Trap::OutOfFuel.into());
    };
    let left = u64::try_from(g.get(&mut *c).i64().unwrap_or(0)).unwrap_or(0);
    match left.checked_sub(cost) {
        // `rest <= left <= i64::MAX`.
        Some(rest) => g.set(&mut *c, Val::I64(rest.cast_signed())),
        None => {
            g.set(&mut *c, Val::I64(0))?;
            Err(Trap::OutOfFuel.into())
        }
    }
}

/// Guest memory and fuel of one `id_of` call.
struct CallerMemory<'a, 'b> {
    caller: &'a mut Caller<'b, HostState>,
    /// The memory, once looked up.
    memory: Option<Memory>,
}

impl GuestMemory for CallerMemory<'_, '_> {
    type Error = wasmtime::Error;

    fn trap(t: HostTrap) -> wasmtime::Error {
        trap(t)
    }

    fn size(&mut self) -> Option<usize> {
        // During the start function the memory is not recorded yet.
        let mem = match self.caller.data().memory {
            Some(m) => m,
            None => match self.caller.get_export("memory") {
                Some(Extern::Memory(m)) => m,
                _ => return None,
            },
        };
        self.memory = Some(mem);
        Some(mem.data_size(&*self.caller))
    }

    fn charge(&mut self, units: u64) -> wasmtime::Result<()> {
        charge(self.caller, units)
    }

    fn with_name<R>(
        &mut self,
        start: usize,
        len: usize,
        f: impl FnOnce(&[u8], &IdTables) -> R,
    ) -> R {
        let mem = self
            .memory
            .expect("host_core::id_of calls size() before with_name()");
        let (data, st) = mem.data_and_store_mut(&mut *self.caller);
        f(&data[start..start + len], &st.core.names)
    }
}

/// `id_of(kind, name_ptr, name_len)`.
fn id_of(mut c: Caller<'_, HostState>, kind: i32, ptr: i32, len: i32) -> wasmtime::Result<i32> {
    let mut m = CallerMemory {
        caller: &mut c,
        memory: None,
    };
    host_core::id_of(&mut m, kind, ptr, len)
}

/// Registers every `pinball` import in `linker`.
pub(crate) fn define(l: &mut Linker<HostState>) -> wasmtime::Result<()> {
    type C<'a> = Caller<'a, HostState>;
    type R<T = ()> = wasmtime::Result<T>;
    l.func_wrap(MODULE, "pulse_coil", |mut c: C, coil: i32, ms: i32| -> R {
        c.data_mut().core.pulse_coil(coil, ms).map_err(trap)
    })?;
    l.func_wrap(MODULE, "hold_coil", |mut c: C, coil: i32, on: i32| -> R {
        c.data_mut().core.hold_coil(coil, on).map_err(trap)
    })?;
    l.func_wrap(MODULE, "set_magnet", |mut c: C, m: i32, p: f32| -> R {
        c.data_mut().core.set_magnet(m, p).map_err(trap)
    })?;
    l.func_wrap(MODULE, "set_zipper", |mut c: C, f: i32, on: i32| -> R {
        c.data_mut().core.set_zipper(f, on).map_err(trap)
    })?;
    l.func_wrap(MODULE, "set_diverter", |mut c: C, d: i32, on: i32| -> R {
        c.data_mut().core.set_diverter(d, on).map_err(trap)
    })?;
    l.func_wrap(MODULE, "spawn_ball", |mut c: C, d: i32, p: i32| -> R {
        c.data_mut().core.spawn_ball(d, p).map_err(trap)
    })?;
    l.func_wrap(MODULE, "set_lamp", |mut c: C, lamp: i32, i: f32| -> R {
        c.data_mut().core.set_lamp(lamp, i).map_err(trap)
    })?;
    l.func_wrap(
        MODULE,
        "set_gi_tint",
        |mut c: C, r: f32, g: f32, b: f32, a: f32| -> R {
            c.data_mut().core.set_gi_tint(r, g, b, a).map_err(trap)
        },
    )?;
    l.func_wrap(MODULE, "set_score", |mut c: C, p: i32, s: i64| -> R {
        c.data_mut().core.set_score(p, s).map_err(trap)
    })?;
    l.func_wrap(MODULE, "show_scene", |mut c: C, s: i32| -> R {
        c.data_mut().core.show_scene(s).map_err(trap)
    })?;
    l.func_wrap(MODULE, "play_sound", |mut c: C, s: i32, g: f32| -> R {
        c.data_mut().core.play_sound(s, g).map_err(trap)
    })?;
    l.func_wrap(MODULE, "persist_set", |mut c: C, k: i32, v: i64| -> R {
        c.data_mut().core.persist_set(k, v).map_err(trap)
    })?;
    l.func_wrap(MODULE, "persist_get", |mut c: C, k: i32| -> R<i64> {
        c.data_mut().core.persist_get(k).map_err(trap)
    })?;
    l.func_wrap(MODULE, "switch", |mut c: C, s: i32| -> R<i32> {
        c.data_mut().core.switch(s).map_err(trap)
    })?;
    l.func_wrap(MODULE, "tick", |mut c: C| -> R<i64> {
        c.data_mut().core.tick().map_err(trap)
    })?;
    l.func_wrap(MODULE, "balls_in_play", |mut c: C| -> R<i32> {
        c.data_mut().core.balls_in_play().map_err(trap)
    })?;
    l.func_wrap(MODULE, "random", |mut c: C, m: i64, n: i64| -> R<i64> {
        c.data_mut().core.random(m, n).map_err(trap)
    })?;
    l.func_wrap(MODULE, "id_of", id_of)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::abi::IMPORTS;
    use super::super::{WasmConfig, WasmScriptBackend};
    use super::*;
    use crate::NameTables;
    use pin_core::{
        HostCommandQueue, HostView, Pcg32, ScriptError, SeedableRng, TableScriptBackend,
    };

    /// A module whose `on_tick` runs `body` with every import declared.
    fn module(body: &str, start: &str) -> String {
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
              {start}
              (func (export "on_init"))
              (func (export "on_tick") {body})
              (func (export "on_switch_edge") (param i32 i32)))"#
        )
    }

    fn names() -> NameTables {
        NameTables {
            coils: vec![("kick".into(), pin_core::CoilId(12))],
            ..NameTables::default()
        }
    }

    fn tick(b: &mut WasmScriptBackend) -> HostCommandQueue {
        let view = HostView::default();
        let mut rng = Pcg32::seed_from_u64(1);
        let mut cmd = HostCommandQueue::default();
        b.on_tick(&mut pin_core::HostCtx {
            view: &view,
            rng: &mut rng,
            cmd: &mut cmd,
        });
        cmd
    }

    /// REQ-WEB-006, D10: the glue registers exactly the 18 imports of the
    /// ABI, each one with its ABI signature (a module importing all of them
    /// loads and runs).
    #[test]
    fn glue_defines_all_18_imports_d10() {
        assert_eq!(IMPORTS.len(), 18);
        let mut b =
            WasmScriptBackend::new(module("", "").as_bytes(), &names(), WasmConfig::default())
                .unwrap();
        assert!(tick(&mut b).is_empty());
        assert!(!b.is_faulted());
    }

    /// REQ-WEB-006, SPEC §3.4: the error wasmtime reports for each trap
    /// kind is exactly `HostTrap::text` of the shared host.
    #[test]
    fn wasmtime_reports_the_shared_trap_text_req_web_006() {
        use HostTrap as T;
        let cases: &[(&str, HostTrap)] = &[
            (
                "(call $pulse_coil (i32.const -1) (i32.const 1))",
                T::IdOutOfRange {
                    func: "pulse_coil",
                    what: "coil",
                    value: -1,
                },
            ),
            (
                "(call $hold_coil (i32.const 1) (i32.const 2))",
                T::NotBoolean {
                    func: "hold_coil",
                    what: "on",
                    value: 2,
                },
            ),
            (
                "(call $play_sound (i32.const 1) (f32.const inf))",
                T::NotFinite {
                    func: "play_sound",
                    what: "gain",
                },
            ),
            (
                "(call $set_magnet (i32.const 1) (f32.const 1.5))",
                T::OutsideUnit {
                    func: "set_magnet",
                    what: "power",
                    value: 1.5,
                },
            ),
            (
                "(call $persist_set (i32.const 64) (i64.const 1))",
                T::PersistKeyOutOfRange {
                    func: "persist_set",
                    key: 64,
                },
            ),
            (
                "(call $pulse_coil (i32.const 1) (i32.const 65536))",
                T::DurationOutOfRange { ms: 65_536 },
            ),
            (
                "(call $set_score (i32.const 0) (i64.const 1))",
                T::PlayerOutOfRange { player: 0 },
            ),
            (
                "(call $play_sound (i32.const 1) (f32.const -2))",
                T::NegativeGain { gain: -2.0 },
            ),
            (
                "(drop (call $random (i64.const 5) (i64.const 4)))",
                T::EmptyInterval { m: 5, n: 4 },
            ),
            (
                "(drop (call $id_of (i32.const 11) (i32.const 0) (i32.const 1)))",
                T::IdOfKindOutOfRange { kind: 11 },
            ),
            (
                "(drop (call $id_of (i32.const 0) (i32.const 65535) (i32.const 2)))",
                T::IdOfOutOfBounds {
                    start: 65_535,
                    len: 2,
                },
            ),
        ];
        for (body, t) in cases {
            let mut b = WasmScriptBackend::new(
                module(body, "").as_bytes(),
                &names(),
                WasmConfig::default(),
            )
            .unwrap();
            tick(&mut b);
            assert_eq!(
                b.last_error(),
                Some(&ScriptError::Runtime(t.text().into_owned())),
                "{body}"
            );
        }
        // Outside a callback (the start function), a context import traps
        // and the module fails to load with the same text.
        let start = "(func $s (drop (call $tick))) (start $s)";
        assert_eq!(
            WasmScriptBackend::new(
                module("", start).as_bytes(),
                &names(),
                WasmConfig::default()
            )
            .unwrap_err(),
            ScriptError::Load(T::OutsideCallback.text().into_owned())
        );
    }

    /// D10 (#170 KP-076): the resources `abi::check_module` reads with
    /// wasmparser are exactly what wasmtime reserves for the same module,
    /// so checking them without the engine changes no verdict.
    #[test]
    fn abi_resources_match_wasmtime_d10() {
        let engine = wasmtime::Engine::default();
        let entry = r#"(memory (export "memory") MEM)
            (func (export "on_init")) (func (export "on_tick"))
            (func (export "on_switch_edge") (param i32 i32))"#;
        for (mem, tables) in [
            ("0", ""),
            (
                "300",
                "(table 0 funcref) (table 9 funcref) (table 3 funcref)",
            ),
            ("1 2", "(table 65537 funcref)"),
            ("17", "(table 4 8 funcref)"),
        ] {
            let wat = format!("(module {} {tables})", entry.replace("MEM", mem));
            let bin = wat::parse_str(&wat).unwrap();
            let ours = super::super::abi::check_module(&bin).unwrap();
            let theirs = wasmtime::Module::new(&engine, &bin)
                .unwrap()
                .resources_required();
            assert_eq!(
                ours.max_initial_memory_pages,
                theirs.max_initial_memory_size
            );
            assert_eq!(ours.tables, u64::from(theirs.num_tables));
            assert_eq!(
                ours.max_initial_table_elements,
                theirs.max_initial_table_size
            );
        }
        // REQ-WEB-006 / D10 (#316 KP-143): an externref table is refused
        // with the fixed error.
        let wat = format!("(module {} (table 3 externref))", entry.replace("MEM", "1"));
        let bin = wat::parse_str(&wat).unwrap();
        assert_eq!(
            super::super::abi::check_module(&bin).unwrap_err(),
            ScriptError::Load("module uses externref (not supported)".into())
        );
    }

    /// SPEC §3.4: `id_of` works in the start function (memory read through
    /// the caller's export) and charges `len + 1` fuel through the store:
    /// the exact budget succeeds, one unit less exhausts it.
    #[test]
    fn id_of_in_start_and_fuel_through_the_store_spec_3_4() {
        let start = r#"(global $g (export "g") (mut i32) (i32.const 0))
            (func $s (global.set $g (call $id_of (i32.const 1) (i32.const 16) (i32.const 4))))
            (start $s)"#;
        let b = WasmScriptBackend::new(
            module("", start).as_bytes(),
            &names(),
            WasmConfig::default(),
        );
        assert!(b.is_ok(), "{b:?}");
        // The start function: 3 constants, the call, global.set, end, plus
        // the 4 + 1 units of `id_of`. Find the smallest budget that loads.
        let load = |fuel| {
            WasmScriptBackend::new(
                module("", start).as_bytes(),
                &names(),
                WasmConfig {
                    memory_limit_bytes: 16 << 20,
                    fuel_per_callback: fuel,
                },
            )
            .map(drop)
        };
        let min = (1..100u64).find(|f| load(*f).is_ok()).unwrap();
        assert_eq!(load(min - 1), Err(ScriptError::BudgetExceeded));
        // Lengthening the name by n bytes costs exactly n more fuel.
        let longer = start.replace("(i32.const 4)", "(i32.const 9)");
        let load_longer = |fuel| {
            WasmScriptBackend::new(
                module("", &longer).as_bytes(),
                &names(),
                WasmConfig {
                    memory_limit_bytes: 16 << 20,
                    fuel_per_callback: fuel,
                },
            )
            .map(drop)
        };
        assert!(load_longer(min + 5).is_ok());
        assert_eq!(load_longer(min + 4), Err(ScriptError::BudgetExceeded));
    }
}
