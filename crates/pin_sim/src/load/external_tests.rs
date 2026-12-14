//! #165 KP-071 (D43, REQ-WEB-001): the host-supplied rules backend
//! ([`ExternalScript`], [`Simulation::load_from_vfs_with_script`]) and the
//! `native-backends` feature.
//!
//! The counting allocator is this test binary's global allocator so the
//! allocation-guard checks below measure real allocations.

use super::*;
use crate::alloc_guard::{CountingAlloc, count_allocs_split, is_installed};
use pin_core::{SwitchEdge, TableScriptBackend};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

/// The replay-hash fixture bundle.
pub(crate) fn fixture() -> std::path::PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/replay_table")
}

/// The fixture opened as a [`Vfs`].
pub(crate) fn fixture_vfs() -> Vfs {
    Vfs::open(&fixture()).expect("open fixture")
}

/// Runs `f` on a thread with the stack a simulation needs.
pub(crate) fn on_sim_thread<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(f)
        .expect("spawn sim thread")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
}

/// Allocation-free call counters shared between a [`Stub`] and its test.
#[derive(Default)]
pub(crate) struct Calls {
    /// `on_init` calls.
    pub init: AtomicU64,
    /// `HostView::tick` at the (last) `on_init` call.
    pub init_tick: AtomicU64,
    /// `on_tick` calls.
    pub ticks: AtomicU64,
    /// `on_switch_edge` calls.
    pub edges: AtomicU64,
    /// Closed edges of the `start` cabinet switch.
    pub start_closed: AtomicU64,
}

/// A deterministic, allocation-free rules backend: launches a ball from the
/// trough at `on_init` (unless `init_ball` is off) and on every `start` or
/// `trough` close, reports a score of
/// `1000 + edges` each tick and lights `blink_lamp`. Overrides the
/// [`ExternalScript`] defaults with the given values.
pub(crate) struct Stub {
    pub calls: Arc<Calls>,
    pub dispenser: DispenserId,
    pub profile: ProfileId,
    pub start: SwitchId,
    pub trough: SwitchId,
    pub init_ball: bool,
    pub lamp: LampId,
    pub edges: i64,
    /// Allocate once per `on_tick` (to probe the exempt scope).
    pub allocate: bool,
    pub exempt: bool,
    pub overflows: u32,
    pub faulted: bool,
    pub faults: u32,
    pub error: Option<ScriptError>,
}

fn id_of<T: Copy>(list: &[(String, T)], name: &str) -> T {
    list.iter()
        .find(|(n, _)| n == name)
        .map(|&(_, id)| id)
        .unwrap_or_else(|| panic!("fixture lacks {name}"))
}

impl Stub {
    /// A default stub for the fixture's name tables.
    pub(crate) fn new(names: &NameTables, calls: Arc<Calls>) -> Stub {
        Stub {
            calls,
            dispenser: id_of(&names.dispensers, "trough_exit"),
            profile: id_of(&names.profiles, "standard_steel"),
            start: id_of(&names.switches, "start"),
            trough: id_of(&names.switches, "trough"),
            init_ball: true,
            lamp: id_of(&names.lamps, "blink_lamp"),
            edges: 0,
            allocate: false,
            exempt: false,
            overflows: 0,
            faulted: false,
            faults: 0,
            error: None,
        }
    }
}

impl TableScriptBackend for Stub {
    fn on_init(&mut self, ctx: &mut HostCtx) {
        self.calls.init.fetch_add(1, Ordering::Relaxed);
        self.calls.init_tick.store(ctx.view.tick, Ordering::Relaxed);
        if self.init_ball {
            ctx.cmd.spawn_ball(self.dispenser, self.profile).unwrap();
        }
        ctx.cmd.set_score(0, 1000).unwrap();
    }

    fn on_tick(&mut self, ctx: &mut HostCtx) {
        self.calls.ticks.fetch_add(1, Ordering::Relaxed);
        if self.allocate {
            std::hint::black_box(Box::new(0u64));
        }
        ctx.cmd.set_lamp(self.lamp, 1.0).unwrap();
        ctx.cmd.set_score(0, 1000 + self.edges).unwrap();
    }

    fn on_switch_edge(&mut self, switch: SwitchId, edge: SwitchEdge, ctx: &mut HostCtx) {
        self.calls.edges.fetch_add(1, Ordering::Relaxed);
        self.edges += 1;
        if edge == SwitchEdge::Closed && (switch == self.start || switch == self.trough) {
            if switch == self.start {
                self.calls.start_closed.fetch_add(1, Ordering::Relaxed);
            }
            ctx.cmd.spawn_ball(self.dispenser, self.profile).unwrap();
        }
    }

    fn apply_reload(&mut self, _source: &[u8]) -> Result<(), ScriptError> {
        Ok(())
    }
}

impl ExternalScript for Stub {
    fn overflow_count(&self) -> u32 {
        self.overflows
    }
    fn is_faulted(&self) -> bool {
        self.faulted
    }
    fn fault_count(&self) -> u32 {
        self.faults
    }
    fn last_error(&self) -> Option<&ScriptError> {
        self.error.as_ref()
    }
    fn alloc_exempt(&self) -> bool {
        self.exempt
    }
}

/// A backend that keeps every [`ExternalScript`] default.
struct Plain;

impl TableScriptBackend for Plain {
    fn on_init(&mut self, _ctx: &mut HostCtx) {}
    fn on_tick(&mut self, _ctx: &mut HostCtx) {}
    fn on_switch_edge(&mut self, _s: SwitchId, _e: SwitchEdge, _ctx: &mut HostCtx) {}
    fn apply_reload(&mut self, _source: &[u8]) -> Result<(), ScriptError> {
        Ok(())
    }
}

impl ExternalScript for Plain {}

/// Loads the fixture with a [`Stub`] built by `tweak`.
pub(crate) fn load_stub(cfg: SimConfig, tweak: impl Fn(&mut Stub)) -> (Simulation, Arc<Calls>) {
    let calls = Arc::new(Calls::default());
    let c = Arc::clone(&calls);
    let mut factory = move |_: &str, _: &[u8], names: &NameTables| {
        let mut s = Stub::new(names, Arc::clone(&c));
        tweak(&mut s);
        Ok(Box::new(s) as Box<dyn ExternalScript>)
    };
    let sim = Simulation::load_from_vfs_with_script(&fixture_vfs(), cfg, &mut factory)
        .expect("load with stub");
    (sim, calls)
}

/// REQ-WEB-001 / D43, deliverable 4 (test a): the factory receives
/// `meta.script_entry`, its bytes and the table's name tables; `on_init`
/// runs once at tick 0 and its commands apply from tick 1; a stepped sim
/// sees the stub's per-tick commands.
#[test]
fn factory_gets_entry_bytes_and_names_and_on_init_runs_once_req_web_001() {
    on_sim_thread(|| {
        let vfs = fixture_vfs();
        let table = load_table(&vfs).unwrap();
        let expected_names = name_tables(&table.ids);
        let entry = table.manifest.meta.script_entry.clone();
        let bytes = vfs.read(&entry).unwrap();
        let calls = Arc::new(Calls::default());
        let c = Arc::clone(&calls);
        let mut seen: Option<(String, Vec<u8>, NameTables)> = None;
        let mut factory = |e: &str, src: &[u8], names: &NameTables| {
            seen = Some((e.to_owned(), src.to_vec(), names.clone()));
            Ok(Box::new(Stub::new(names, Arc::clone(&c))) as Box<dyn ExternalScript>)
        };
        let mut sim =
            Simulation::load_from_vfs_with_script(&vfs, SimConfig::default(), &mut factory)
                .unwrap();
        let (e, src, names) = seen.expect("factory called");
        assert_eq!(e, entry);
        assert_eq!(e, "rules.lua");
        assert_eq!(src, bytes);
        assert_eq!(names, expected_names);
        assert!(!names.switches.is_empty());

        assert_eq!(calls.init.load(Ordering::Relaxed), 1);
        assert_eq!(calls.init_tick.load(Ordering::Relaxed), 0);
        assert_eq!(calls.ticks.load(Ordering::Relaxed), 0);
        assert_eq!(sim.tick(), 0);
        // on_init's commands were applied at load: its ball and its score.
        assert_eq!(sim.balls_in_play(), 1);
        assert_eq!(sim.score(0), Some(1000));
        // Same table hash as the built-in path computes.
        assert_eq!(sim.table_hash(), bundle_hash(&vfs).unwrap());

        sim.advance(50);
        assert_eq!(calls.init.load(Ordering::Relaxed), 1);
        assert_eq!(calls.ticks.load(Ordering::Relaxed), 50);
        let blink = id_of(&names.lamps, "blink_lamp");
        assert_eq!(sim.last_commands().lamps.as_slice(), &[(blink, 1.0)]);
        let edges = i64::try_from(calls.edges.load(Ordering::Relaxed)).unwrap();
        assert_eq!(sim.score(0), Some(1000 + edges));

        // A forced cabinet start close is an edge the stub sees next tick.
        sim.set_switch("start", true).unwrap();
        sim.advance(1);
        assert_eq!(calls.start_closed.load(Ordering::Relaxed), 1);
        assert_eq!(sim.last_commands().ball_spawns.len(), 1);
        sim.advance(1);
        assert_eq!(sim.balls_in_play(), 2);
    });
}

/// REQ-WEB-001 / D43, deliverable 2 (test b): the [`ExternalScript`]
/// defaults are 0 / false / 0 / None / not exempt, and the `script_*`
/// accessors read them for an external backend.
#[test]
fn external_script_defaults_req_web_001() {
    let p = Plain;
    assert_eq!(p.overflow_count(), 0);
    assert!(!p.is_faulted());
    assert_eq!(p.fault_count(), 0);
    assert_eq!(p.last_error(), None);
    assert!(!p.alloc_exempt());

    on_sim_thread(|| {
        let mut factory =
            |_: &str, _: &[u8], _: &NameTables| Ok(Box::new(Plain) as Box<dyn ExternalScript>);
        let mut sim = Simulation::load_from_vfs_with_script(
            &fixture_vfs(),
            SimConfig::default(),
            &mut factory,
        )
        .unwrap();
        assert!(!sim.script.alloc_exempt());
        sim.advance(10);
        assert_eq!(sim.script_queue_overflows(), 0);
        assert!(!sim.script_faulted());
        assert_eq!(sim.script_fault_count(), 0);
        assert_eq!(sim.script_error(), None);
        assert_eq!(sim.balls_in_play(), 0);
    });
}

/// REQ-WEB-001 / D43, deliverables 2-3 (test b): a backend overriding the
/// [`ExternalScript`] methods is what `script_queue_overflows`,
/// `script_faulted`, `script_fault_count` and `script_error` report.
#[test]
fn external_script_overrides_reach_the_accessors_req_web_001() {
    on_sim_thread(|| {
        let (sim, _) = load_stub(SimConfig::default(), |s| {
            s.overflows = 7;
            s.faulted = true;
            s.faults = 3;
            s.error = Some(ScriptError::Runtime("stub fault".into()));
            s.exempt = true;
        });
        assert_eq!(sim.script_queue_overflows(), 7);
        assert!(sim.script_faulted());
        assert_eq!(sim.script_fault_count(), 3);
        assert_eq!(
            sim.script_error(),
            Some(&ScriptError::Runtime("stub fault".into()))
        );
        assert!(sim.script.alloc_exempt());
    });
}

/// Steps `sim` `n` ticks under the allocation guard and returns
/// (guarded allocations, exempt allocations).
fn guarded_steps(sim: &mut Simulation, n: u64) -> (u64, u64) {
    let mut out = FrameStateSnapshot::default();
    let mut total = (0, 0);
    for _ in 0..n {
        let t = sim.tick() + 1;
        let ((), a, e) =
            count_allocs_split(|| pin_core::sim::SimStep::step_1ms(sim, t, &[], &mut out));
        total.0 += a;
        total.1 += e;
    }
    total
}

/// REQ-WEB-001 / D43, deliverable 3 (test b, R4): `alloc_exempt` selects the
/// allocation guard's exempt scope for the script calls: an allocating
/// backend is counted as exempt when it says so and as a guard failure when
/// it does not, and the default (non-exempt) stub that does not allocate
/// passes the guard.
#[test]
fn alloc_exempt_selects_the_exempt_scope_req_web_001() {
    on_sim_thread(|| {
        assert!(is_installed(), "counting allocator not installed");
        const WARM: u64 = 2_000;
        const GUARDED: u64 = 3_000;

        // Default stub: not exempt, no allocation in step_1ms.
        let (mut sim, calls) = load_stub(SimConfig::default(), |_| {});
        sim.advance(WARM);
        let (a, e) = guarded_steps(&mut sim, GUARDED);
        assert_eq!((a, e), (0, 0), "default external backend tick allocated");
        assert_eq!(calls.ticks.load(Ordering::Relaxed), WARM + GUARDED);

        // Allocating and exempt: every allocation is in the exempt scope.
        let (mut sim, _) = load_stub(SimConfig::default(), |s| {
            s.allocate = true;
            s.exempt = true;
        });
        sim.advance(WARM);
        let (a, e) = guarded_steps(&mut sim, 10);
        assert_eq!(a, 0);
        assert!(e >= 10, "exempt allocations {e}");

        // Allocating and not exempt: the guard sees them.
        let (mut sim, _) = load_stub(SimConfig::default(), |s| s.allocate = true);
        sim.advance(WARM);
        let (a, e) = guarded_steps(&mut sim, 10);
        assert!(a >= 10, "guarded allocations {a}");
        assert_eq!(e, 0);
    });
}

/// REQ-WEB-001 / D43, deliverable 4 (test c): a factory error aborts the
/// load as [`SimError::Script`] carrying the factory's error.
#[test]
fn factory_error_is_sim_error_script_req_web_001() {
    let mut factory = |entry: &str, _: &[u8], _: &NameTables| {
        Err::<Box<dyn ExternalScript>, _>(ScriptError::UnsupportedBackend(format!(
            "{entry}: refused by host"
        )))
    };
    let r =
        Simulation::load_from_vfs_with_script(&fixture_vfs(), SimConfig::default(), &mut factory);
    match r {
        Err(SimError::Script(ScriptError::UnsupportedBackend(m))) => {
            assert_eq!(m, "rules.lua: refused by host");
        }
        Err(e) => panic!("wrong error {e:?}"),
        Ok(_) => panic!("loaded despite factory error"),
    }
    let mut factory = |_: &str, _: &[u8], _: &NameTables| {
        Err::<Box<dyn ExternalScript>, _>(ScriptError::MemoryLimit)
    };
    assert!(matches!(
        Simulation::load_from_vfs_with_script(&fixture_vfs(), SimConfig::default(), &mut factory),
        Err(SimError::Script(ScriptError::MemoryLimit))
    ));
}

/// REQ-WEB-001 / D43, deliverable 4: the external path is deterministic (two
/// loads with the same stub and seed give the same state hash every tick).
#[test]
fn external_backend_runs_are_deterministic_req_web_001() {
    on_sim_thread(|| {
        let (mut a, _) = load_stub(SimConfig::default(), |_| {});
        let (mut b, _) = load_stub(SimConfig::default(), |_| {});
        assert_eq!(a.state_hash(), b.state_hash());
        for _ in 0..20 {
            a.advance(100);
            b.advance(100);
            assert_eq!(a.state_hash(), b.state_hash());
        }
    });
}

/// REQ-WEB-001 / D43, deliverables 1 and 4 (test f): without the built-in
/// backends, `load_from_vfs` refuses the fixture's `.lua` entry as
/// `UnsupportedBackend` naming the entry, while the factory path loads it.
#[cfg(not(feature = "native-backends"))]
#[test]
fn without_native_backends_lua_entry_is_unsupported_req_web_001() {
    match Simulation::load_from_vfs(&fixture_vfs(), SimConfig::default()) {
        Err(SimError::Script(ScriptError::UnsupportedBackend(m))) => {
            assert!(m.contains("rules.lua"), "{m}");
        }
        Err(e) => panic!("wrong error {e:?}"),
        Ok(_) => panic!("a .lua entry loaded without native-backends"),
    }
    for entry in ["rules.lua", "rules.wasm", "rules.LUA", "rules.py", "rules"] {
        // Malformed source catches accidental VM construction when
        // pin_script features have been enabled by a different consumer.
        match build_script(
            entry,
            b"invalid source!",
            &NameTables::default(),
            &SimConfig::default(),
        ) {
            Err(ScriptError::UnsupportedBackend(m)) => assert!(m.contains(entry), "{m}"),
            Err(e) => panic!("{entry}: wrong error {e:?}"),
            Ok(_) => panic!("{entry}: built without native-backends"),
        }
    }
    on_sim_thread(|| {
        let (mut sim, calls) = load_stub(SimConfig::default(), |_| {});
        sim.advance(10);
        assert_eq!(calls.ticks.load(Ordering::Relaxed), 10);
    });
}

/// Wraps a backend from `pin_script::load_backend_with` as an
/// [`ExternalScript`] (exempt like the built-in Lua variant).
#[cfg(feature = "native-backends")]
struct Wrapped {
    inner: Box<dyn TableScriptBackend>,
    exempt: bool,
}

#[cfg(feature = "native-backends")]
impl TableScriptBackend for Wrapped {
    fn on_init(&mut self, ctx: &mut HostCtx) {
        self.inner.on_init(ctx);
    }
    fn on_tick(&mut self, ctx: &mut HostCtx) {
        self.inner.on_tick(ctx);
    }
    fn on_switch_edge(&mut self, switch: SwitchId, edge: SwitchEdge, ctx: &mut HostCtx) {
        self.inner.on_switch_edge(switch, edge, ctx);
    }
    fn apply_reload(&mut self, source: &[u8]) -> Result<(), ScriptError> {
        self.inner.apply_reload(source)
    }
}

#[cfg(feature = "native-backends")]
impl ExternalScript for Wrapped {
    fn alloc_exempt(&self) -> bool {
        self.exempt
    }
}

/// Loads the fixture through the factory path with the built-in backend
/// `pin_script::load_backend_with` builds, wrapped.
#[cfg(feature = "native-backends")]
fn load_wrapped(vfs: &Vfs, cfg: SimConfig) -> Simulation {
    let lua = cfg.lua;
    let wasm = cfg.wasm;
    let mut factory = |entry: &str, src: &[u8], names: &NameTables| {
        let inner = pin_script::load_backend_with(entry, src, names, lua, wasm)?;
        Ok(Box::new(Wrapped {
            inner,
            exempt: entry.ends_with(".lua"),
        }) as Box<dyn ExternalScript>)
    };
    Simulation::load_from_vfs_with_script(vfs, cfg, &mut factory).expect("load wrapped")
}

/// REQ-WEB-001 / D43, deliverable 4 (test d): with the same rules backend,
/// `load_from_vfs` and `load_from_vfs_with_script` build the same
/// simulation: equal table hash and equal `state_hash` at load and over a
/// fixed tick count with the cabinet pattern inputs.
#[cfg(feature = "native-backends")]
#[test]
fn factory_path_matches_built_in_path_req_web_001() {
    on_sim_thread(|| {
        let vfs = fixture_vfs();
        let cfg = SimConfig {
            seed: 0x1234_5678,
            ..SimConfig::default()
        };
        let mut a = Simulation::load_from_vfs(&vfs, cfg).unwrap();
        let mut b = load_wrapped(&vfs, cfg);
        assert!(matches!(a.script, Script::Lua(_)));
        assert!(matches!(b.script, Script::External(_)));
        assert!(a.script.alloc_exempt() && b.script.alloc_exempt());
        assert_eq!(a.table_hash(), b.table_hash());
        assert_eq!(a.state_hash(), b.state_hash());
        let mut out = FrameStateSnapshot::default();
        let mut buf = Vec::new();
        for _ in 0..6_000 {
            let t = a.tick() + 1;
            buf.clear();
            crate::cli::pattern_events(t, &mut buf);
            pin_core::sim::SimStep::step_1ms(&mut a, t, &buf, &mut out);
            pin_core::sim::SimStep::step_1ms(&mut b, t, &buf, &mut out);
            assert_eq!(a.state_hash(), b.state_hash(), "tick {t}");
        }
        assert_eq!(a.score(0), b.score(0));
        assert!(a.score(0).is_some_and(|s| s > 0));
        // Only the concrete Lua variant exposes the underlying VM fault.
        assert!(!a.script_faulted());
        assert!(!b.script_faulted());
    });
}

/// REQ-WEB-001 / D43, deliverable 3: the built-in variants keep their
/// exemption (Lua exempt, Wasm not) and their accessors.
#[cfg(feature = "native-backends")]
#[test]
fn built_in_backends_keep_their_exemption_req_web_001() {
    let names = NameTables::default();
    let cfg = SimConfig::default();
    let mut lua = build_script("rules.lua", b"function on_tick() end", &names, &cfg).unwrap();
    assert!(matches!(lua, Script::Lua(_)));
    assert!(lua.alloc_exempt());
    lua.backend()
        .apply_reload(b"function on_tick() end")
        .unwrap();
    let wat = r#"(module
  (memory (export "memory") 1)
  (func (export "on_init"))
  (func (export "on_tick"))
  (func (export "on_switch_edge") (param i32 i32)))"#;
    let mut wasm = build_script("rules.wasm", wat.as_bytes(), &names, &cfg).unwrap();
    assert!(matches!(wasm, Script::Wasm(_)));
    assert!(!wasm.alloc_exempt());
    let _ = wasm.backend();
    assert!(matches!(
        build_script("rules.py", b"", &names, &cfg),
        Err(ScriptError::UnsupportedBackend(m)) if m.contains("rules.py")
    ));
}
