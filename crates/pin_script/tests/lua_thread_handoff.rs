//! Independent Tester regression guard for #437 KP-186 (R4 / SPEC §4
//! Subphase 2.5 verification criterion 2; R11, the vendored Lua patches are
//! part of the untrusted-table boundary).
//!
//! The patched Lua keeps a per-thread pointer to the state that owns the
//! thread's pending-cost accumulator. A `LuaScriptBackend` is `Send` (SPEC
//! §3.4: built on the loader thread, run on the sim thread), so a backend that
//! last ran on thread A may be dropped on thread B. These tests check, through
//! the public API and the `pin_script::lua::budget_owner_is_released` test
//! hook, that no thread's budget owner outlives a public call (so nothing can
//! dangle once a backend moves and is dropped elsewhere), and that parking a
//! state's pending cost inside that state leaves budget results unchanged.
//!
//! R6: no sleeps and no wall-clock assertions; ordering comes from channels
//! and joins. Set `KP186_LIGHT=1` to cut cycle and tick counts (for valgrind).

use pin_core::ids::SwitchId;
use pin_core::{
    HostCommandQueue, HostCtx, HostView, Pcg32, ScriptError, SeedableRng, SwitchEdge,
    TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend, budget_owner_is_released};
use std::sync::mpsc;
use std::thread;

const MIB: usize = 1024 * 1024;

/// True when `KP186_LIGHT=1`: the same file then runs fast under valgrind.
fn light() -> bool {
    std::env::var("KP186_LIGHT").is_ok_and(|v| v == "1")
}

/// Cycle count for the cross-thread tests: at least 50, or 5 when light.
fn cycles() -> usize {
    if light() { 5 } else { 50 }
}

/// Tick count per cycle: at least 200, or 20 when light.
fn ticks() -> usize {
    if light() { 20 } else { 200 }
}

fn names() -> NameTables {
    NameTables {
        switches: vec![("probe".into(), SwitchId(4))],
        ..NameTables::default()
    }
}

fn build(src: &str, cfg: LuaConfig) -> LuaScriptBackend {
    let b = LuaScriptBackend::new(src.as_bytes(), &names(), cfg)
        .unwrap_or_else(|e| panic!("script must load: {e}"));
    assert_released("after new");
    b
}

fn cfg(mem: usize, budget: u32) -> LuaConfig {
    LuaConfig {
        memory_limit_bytes: mem,
        instruction_budget: budget,
    }
}

#[track_caller]
fn assert_released(after: &str) {
    assert!(
        budget_owner_is_released(),
        "KP-186: the calling thread's Lua budget owner is still set {after}"
    );
}

/// Simulated host for one backend (copied call pattern from `lua_backend.rs`).
struct Host {
    view: HostView,
    rng: Pcg32,
    cmd: HostCommandQueue,
}

impl Host {
    fn new(seed: u64) -> Self {
        Self {
            view: HostView::default(),
            rng: Pcg32::seed_from_u64(seed),
            cmd: HostCommandQueue::default(),
        }
    }
    fn ctx(&mut self) -> HostCtx<'_> {
        HostCtx {
            view: &self.view,
            rng: &mut self.rng,
            cmd: &mut self.cmd,
        }
    }
    fn init(&mut self, b: &mut dyn TableScriptBackend) -> HostCommandQueue {
        self.cmd.clear();
        b.on_init(&mut self.ctx());
        self.cmd.clone()
    }
    fn tick(&mut self, b: &mut dyn TableScriptBackend) -> HostCommandQueue {
        self.cmd.clear();
        b.on_tick(&mut self.ctx());
        self.view.tick += 1;
        self.cmd.clone()
    }
    fn edge(&mut self, b: &mut dyn TableScriptBackend, sw: u16, closed: bool) -> HostCommandQueue {
        self.cmd.clear();
        self.view.set_switch(SwitchId(sw), closed);
        let e = if closed {
            SwitchEdge::Closed
        } else {
            SwitchEdge::Opened
        };
        b.on_switch_edge(SwitchId(sw), e, &mut self.ctx());
        self.cmd.clone()
    }
}

/// A long-lived second thread that runs jobs in order. It keeps its
/// thread-local state between jobs, so an owner pointer left behind by one job
/// is still there for the next.
struct Worker {
    tx: Option<mpsc::Sender<Box<dyn FnOnce() + Send>>>,
    handle: Option<thread::JoinHandle<()>>,
}

impl Worker {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel::<Box<dyn FnOnce() + Send>>();
        let handle = thread::spawn(move || {
            for job in rx {
                job();
            }
        });
        Self {
            tx: Some(tx),
            handle: Some(handle),
        }
    }

    /// Runs `f` on the worker thread and waits for its result.
    fn run<R: Send + 'static>(&self, f: impl FnOnce() -> R + Send + 'static) -> R {
        let (rtx, rrx) = mpsc::sync_channel(1);
        self.tx
            .as_ref()
            .expect("worker sender")
            .send(Box::new(move || {
                let _ = rtx.send(f());
            }))
            .expect("worker thread is alive");
        rrx.recv()
            .expect("worker job panicked (see its message above)")
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(h) = self.handle.take() {
            let r = h.join();
            if !thread::panicking() {
                r.expect("worker thread panicked");
            }
        }
    }
}

/// Allocates and frees blocks of varied sizes on the calling thread, so a
/// block freed by a dropped Lua state is likely to be reused (and overwritten)
/// before the next Lua call on this thread.
fn churn(seed: usize) {
    let mut keep: Vec<Vec<u8>> = Vec::new();
    let mut strings: Vec<String> = Vec::new();
    for i in 0..96 {
        let n = 16 + ((i * 97 + seed * 31) % 4096);
        let mut v = vec![0xA5u8; n];
        v[n / 2] = i as u8;
        keep.push(v);
        strings.push("z".repeat(8 + (i * 13 + seed) % 1500));
    }
    // Free every other block, then fill the holes with fresh allocations.
    let mut j = 0;
    keep.retain(|_| {
        j += 1;
        j % 2 == 0
    });
    strings.truncate(strings.len() / 3);
    for i in 0..48 {
        keep.push(vec![0x5Au8; 24 + (i * 211 + seed) % 2048]);
    }
    assert!(keep.iter().all(|v| !v.is_empty()) && !strings.is_empty());
}

/// Callbacks that do real work which accrues pending cost: long-string
/// equality and ordering compares (300-byte strings, compared byte by byte),
/// lookups of an absent key in a table whose integer keys all collide into
/// one hash chain, and string concatenation.
const WORK: &str = r#"
local a = string.rep('x', 299) .. 'a'
local c = string.rep('x', 299) .. 'a'
local b = string.rep('x', 299) .. 'b'
local coll = {}
for i = 1, 512 do coll[i * 511] = i end
local calls = 0
local function work(k)
  local n = 0
  for i = 1, 60 do
    if a == c then n = n + 1 end
    if a < b then n = n + 1 end
  end
  for i = 1, 8 do if coll[0] == nil then n = n + 1 end end
  local s = ''
  for i = 1, 12 do s = s .. i .. k end
  calls = calls + 1
  return n + #s
end
function on_init() pinball.set_score(1, work(1)) end
function on_tick() pinball.set_score(1, work(2) + calls) end
function on_switch(id, closed) pinball.set_score(2, work(closed and 3 or 4)) end
function on_save_state() return { calls = calls } end
function on_restore_state(s) calls = s.calls end
"#;

/// KP-186 / R11: after `new`, every callback, `used_memory()`, `is_faulted()`
/// and `apply_reload(...)`, the calling thread owns no Lua budget accumulator.
#[test]
fn owner_is_released_after_new_and_every_callback() {
    assert_released("before any Lua call");
    let mut b = build(WORK, LuaConfig::default());
    let mut h = Host::new(1);
    let q = h.init(&mut b);
    assert_released("after on_init");
    assert_eq!(q.scores.len(), 1, "{:?}", b.last_error());
    for t in 0..ticks() {
        let q = h.tick(&mut b);
        assert_released("after on_tick");
        assert_eq!(q.scores.len(), 1, "tick {t}: {:?}", b.last_error());
        if t % 16 == 0 {
            let q = h.edge(&mut b, 4, true);
            assert_released("after on_switch_edge(Closed)");
            assert_eq!(q.scores.len(), 1);
            let q = h.edge(&mut b, 4, false);
            assert_released("after on_switch_edge(Opened)");
            assert_eq!(q.scores.len(), 1);
        }
    }
    assert!(b.used_memory() > 0);
    assert_released("after used_memory");
    assert!(!b.is_faulted(), "{:?}", b.last_error());
    assert_released("after is_faulted");
    let _ = b.fault_count();
    assert_released("after fault_count");
    let _ = b.last_error();
    assert_released("after last_error");

    b.apply_reload(WORK.as_bytes())
        .expect("reload of the same rules");
    assert_released("after apply_reload (Ok)");
    assert!(b.apply_reload(b"function (").is_err());
    assert_released("after apply_reload (syntax error)");
    assert!(
        b.apply_reload(b"error('top-level failure on reload')")
            .is_err()
    );
    assert_released("after apply_reload (top-level error)");
    for _ in 0..4 {
        let q = h.tick(&mut b);
        assert_released("after on_tick following reload");
        assert_eq!(q.scores.len(), 1, "{:?}", b.last_error());
    }
    assert!(!b.is_faulted(), "{:?}", b.last_error());
    drop(b);
    assert_released("after drop");
}

/// Builds `src`, runs one tick, and checks that the tick faulted with
/// `expected` and left the owner released; then ticks the faulted backend
/// again (a faulted backend stays usable and droppable) and drops it.
fn faulting_tick(src: &str, cfg: LuaConfig, expected: &ScriptError) {
    let mut b = build(src, cfg);
    let mut h = Host::new(2);
    h.init(&mut b);
    assert_released("after on_init");
    h.tick(&mut b);
    assert_released("after a faulted on_tick");
    assert!(b.is_faulted(), "{src}");
    assert_eq!(b.last_error(), Some(expected), "{src}");
    assert!(b.fault_count() >= 1);
    assert_released("after querying the fault");
    h.tick(&mut b);
    h.edge(&mut b, 4, true);
    assert_released("after callbacks on a faulted backend");
    let _ = b.used_memory();
    assert_released("after used_memory on a faulted backend");
    drop(b);
    assert_released("after dropping a faulted backend");
}

/// KP-186 / R11: runtime errors, instruction-budget exhaustion, memory-cap
/// exhaustion and a failed `new` all leave the calling thread's budget owner
/// released.
#[test]
fn owner_is_released_after_faulted_and_exhausted_callbacks() {
    // A callback that raises an error (after accruing pending cost).
    let raising = format!(
        "{WORK}\nfunction on_tick() local n = 0 for i = 1, 50 do if ('q'):rep(300) == ('q'):rep(300) then n = n + 1 end end error('boom ' .. n) end"
    );
    let mut b = build(&raising, LuaConfig::default());
    let mut h = Host::new(3);
    h.tick(&mut b);
    assert_released("after an erroring on_tick");
    assert!(b.is_faulted());
    assert!(
        matches!(b.last_error(), Some(ScriptError::Runtime(_))),
        "{:?}",
        b.last_error()
    );
    drop(b);
    assert_released("after dropping the erroring backend");

    // An erroring switch handler.
    let mut b = build(
        "function on_switch(id, closed) error('switch boom') end",
        LuaConfig::default(),
    );
    h.edge(&mut b, 4, true);
    assert_released("after an erroring on_switch_edge");
    assert!(b.is_faulted());
    drop(b);

    // An erroring on_init.
    let mut b = build(
        "function on_init() error('init boom') end",
        LuaConfig::default(),
    );
    h.init(&mut b);
    assert_released("after an erroring on_init");
    assert!(b.is_faulted());
    drop(b);

    // Instruction budget: an infinite loop, also with long-string compares
    // (pending cost) inside it.
    faulting_tick(
        "function on_tick() while true do end end",
        cfg(MIB, 50_000),
        &ScriptError::BudgetExceeded,
    );
    faulting_tick(
        "local a, c = ('x'):rep(300), ('x'):rep(299) .. 'x'
         function on_tick() while true do local e = (a == c) end end",
        cfg(MIB, 50_000),
        &ScriptError::BudgetExceeded,
    );
    // Memory cap: allocate in a loop (pattern from `lua_backend.rs`).
    faulting_tick(
        "function on_tick() local s = string.rep('x', 60000) local t = {} for i = 1, 1e8 do t[i] = s .. i end end",
        cfg(2 * MIB, 100_000_000),
        &ScriptError::MemoryLimit,
    );

    // A failed `new`: the top-level chunk raises an error, loops forever, or
    // does not compile.
    for (src, what) in [
        (
            "local a = ('x'):rep(300) local c = ('x'):rep(300) for i = 1, 100 do local e = a == c end error('top level')",
            "top-level error",
        ),
        ("while true do end", "top-level budget exhaustion"),
        ("function (", "syntax error"),
    ] {
        let r = LuaScriptBackend::new(src.as_bytes(), &names(), cfg(MIB, 50_000));
        assert!(r.is_err(), "{what} must fail `new`");
        assert_released(&format!("after a failed new ({what})"));
    }
}

/// The per-cycle tick body for the cross-thread tests: real work each tick.
fn run_ticks(b: &mut LuaScriptBackend, h: &mut Host, n: usize) {
    for t in 0..n {
        let q = h.tick(b);
        assert_eq!(q.scores.len(), 1, "tick {t}: {:?}", b.last_error());
    }
    assert!(!b.is_faulted(), "{:?}", b.last_error());
}

/// KP-186 / R11 (SPEC §3.4 `TableScriptBackend: Send`): a backend run on one
/// thread and dropped on another leaves no dangling owner behind; the first
/// thread then builds and runs a fresh backend after allocation churn
/// without crashing or faulting. Both orders, at least 50 cycles each.
#[test]
fn drop_on_other_thread_does_not_leave_dangling_owner() {
    let worker = Worker::new();
    let n_ticks = ticks();
    for cycle in 0..cycles() {
        // Order 1: create and run on A (this thread), drop on B.
        let mut s = build(WORK, LuaConfig::default());
        let mut h = Host::new(cycle as u64);
        h.init(&mut s);
        run_ticks(&mut s, &mut h, n_ticks);
        assert_released("on A after running S");
        worker.run(move || {
            drop(s);
            assert_released("on B after dropping S");
        });
        assert_released("on A after S was dropped on B");
        churn(cycle);
        let mut t = build(WORK, LuaConfig::default());
        let mut h = Host::new(cycle as u64 + 1000);
        h.init(&mut t);
        run_ticks(&mut t, &mut h, n_ticks);
        assert_released("on A after running T");
        drop(t);

        // Order 2: create on B, run on A, drop on A; then B (the creating
        // thread) builds and runs a fresh backend.
        let mut s = worker.run(|| build(WORK, LuaConfig::default()));
        let mut h = Host::new(cycle as u64 + 2000);
        h.init(&mut s);
        run_ticks(&mut s, &mut h, n_ticks);
        drop(s);
        assert_released("on A after dropping S");
        worker.run(move || {
            assert_released("on B after S (created on B) was dropped on A");
            churn(cycle + 7);
            let mut t = build(WORK, LuaConfig::default());
            let mut h = Host::new(cycle as u64 + 3000);
            h.init(&mut t);
            run_ticks(&mut t, &mut h, n_ticks);
            drop(t);
            assert_released("on B after running and dropping T");
        });
        assert_released("on A at the end of the cycle");
    }
}

/// X: a fixed amount of pending-cost work per tick (long-string compares and
/// colliding-chain lookups), larger than its top-level chunk and `on_init`,
/// so the instruction budget at which it first passes is a sharp boundary
/// inside `on_tick`.
const X_SRC: &str = r#"
local a = string.rep('m', 299) .. 'a'
local c = string.rep('m', 299) .. 'a'
local coll = {}
for i = 1, 64 do coll[i * 63] = i end
local n = 0
local function work(k)
  local h = 0
  for i = 1, k do if a == c then h = h + 1 end end
  for i = 1, k // 10 do if coll[0] == nil then h = h + 1 end end
  return h
end
function on_init() n = work(40) end
function on_tick() n = n + work(400) pinball.set_score(1, n) end
"#;

/// Y: heavy pending-cost work on its own state, run between X's calls.
const Y_SRC: &str = r#"
local a = string.rep('w', 299) .. 'a'
local c = string.rep('w', 299) .. 'a'
local b = string.rep('w', 299) .. 'b'
local coll = {}
for i = 1, 512 do coll[i * 511] = i end
local function work()
  local h = 0
  for i = 1, 150 do
    if a == c then h = h + 1 end
    if a < b then h = h + 1 end
  end
  for i = 1, 16 do if coll[0] == nil then h = h + 1 end end
  local s = '' for i = 1, 10 do s = s .. i end
  return h + #s
end
function on_init() work() end
function on_tick() pinball.set_score(1, work()) end
function on_switch(id, closed) pinball.set_score(2, work()) end
"#;

/// X's ticks per run in the boundary test.
const X_TICKS: usize = 3;

/// Everything X shows through the public API for one run.
#[derive(Debug, PartialEq)]
struct Trace {
    loaded: bool,
    /// Per call (init, then each tick): faulted, last error, `used_memory`,
    /// scores queued.
    calls: Vec<CallOutcome>,
}

/// One call's outcome: faulted, last error, `used_memory`, scores queued.
type CallOutcome = (bool, Option<ScriptError>, usize, Vec<(u8, i64)>);

/// Y with its host, driven between X's calls.
struct Other {
    b: LuaScriptBackend,
    h: Host,
}

impl Other {
    fn new() -> Self {
        let mut o = Self {
            b: build(Y_SRC, LuaConfig::default()),
            h: Host::new(77),
        };
        o.h.init(&mut o.b);
        o
    }
    fn poke(&mut self) {
        let q = self.h.tick(&mut self.b);
        assert_eq!(q.scores.len(), 1, "Y: {:?}", self.b.last_error());
        let q = self.h.edge(&mut self.b, 4, true);
        assert_eq!(q.scores.len(), 1, "Y: {:?}", self.b.last_error());
        assert!(!self.b.is_faulted(), "Y: {:?}", self.b.last_error());
    }
}

/// Runs X under `budget` for `X_TICKS` ticks, driving `y` (if any) before X's
/// `new` and between every pair of X's calls.
fn run_x(budget: u32, mut y: Option<&mut Other>) -> Trace {
    if let Some(y) = y.as_deref_mut() {
        y.poke();
    }
    let Ok(mut x) = LuaScriptBackend::new(X_SRC.as_bytes(), &names(), cfg(4 * MIB, budget)) else {
        assert_released("after a failed new of X");
        return Trace {
            loaded: false,
            calls: Vec::new(),
        };
    };
    let mut calls = Vec::new();
    let mut h = Host::new(5);
    for i in 0..=X_TICKS {
        if let Some(y) = y.as_deref_mut() {
            y.poke();
        }
        let q = if i == 0 {
            h.init(&mut x)
        } else {
            h.tick(&mut x)
        };
        assert_released("after a call of X");
        calls.push((
            x.is_faulted(),
            x.last_error().cloned(),
            x.used_memory(),
            q.scores.to_vec(),
        ));
    }
    Trace {
        loaded: true,
        calls,
    }
}

fn passes(t: &Trace) -> bool {
    t.loaded && t.calls.iter().all(|c| !c.0)
}

/// KP-186 / R11 (KHZ patch 28: one state's pending cost is never charged to
/// another): X's budget results at the exact pass/fault boundary, and its
/// `used_memory` and queued commands, are identical whether X runs alone or
/// with Y's calls interleaved, on the creating thread or on another thread.
#[test]
fn interleaved_backends_keep_independent_budgets() {
    // Smallest per-callback budget at which X (alone) loads and runs every
    // call without faulting: X's cost is deterministic, so a bisection finds
    // the boundary.
    let hi_start = 200_000u32;
    assert!(
        passes(&run_x(hi_start, None)),
        "X must pass at {hi_start}: {:?}",
        run_x(hi_start, None)
    );
    let (mut lo, mut hi) = (1u32, hi_start);
    assert!(!passes(&run_x(lo, None)), "X must fault at budget 1");
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if passes(&run_x(mid, None)) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    let (fail_at, pass_at) = (lo, hi);
    assert!(
        pass_at > 1_000,
        "X does real work: boundary at {pass_at} units"
    );
    let solo_pass = run_x(pass_at, None);
    let solo_fail = run_x(fail_at, None);
    assert!(passes(&solo_pass));
    assert!(!passes(&solo_fail));
    // The boundary is in X's callbacks (where pending cost accrues), not in
    // its top-level chunk: at `fail_at` X loads and a callback faults on the
    // budget.
    assert!(
        solo_fail.loaded
            && solo_fail
                .calls
                .iter()
                .any(|c| c.0 && c.1 == Some(ScriptError::BudgetExceeded)),
        "boundary {fail_at}/{pass_at}: {solo_fail:?}"
    );
    // Determinism of the solo run itself.
    assert_eq!(run_x(pass_at, None), solo_pass);
    assert_eq!(run_x(fail_at, None), solo_fail);

    // Interleaved on this thread: Y's pending cost must not leak into X (X
    // would fault at `pass_at`), and X's own parked cost must not be lost (X
    // would pass at `fail_at`).
    let mut y = Other::new();
    let rounds = if light() { 2 } else { 8 };
    for _ in 0..rounds {
        assert_eq!(run_x(pass_at, Some(&mut y)), solo_pass, "budget {pass_at}");
        assert_eq!(run_x(fail_at, Some(&mut y)), solo_fail, "budget {fail_at}");
    }
    assert_released("after the interleaved runs");

    // On a thread that did not create Y: move Y to a worker and repeat there,
    // and also build and run X there; and X alone on the worker.
    let worker = Worker::new();
    let (wp, wf, ip, i_f) = worker.run(move || {
        let wp = run_x(pass_at, None);
        let wf = run_x(fail_at, None);
        let ip = run_x(pass_at, Some(&mut y));
        let i_f = run_x(fail_at, Some(&mut y));
        drop(y);
        assert_released("on the worker after dropping Y");
        (wp, wf, ip, i_f)
    });
    assert_eq!(wp, solo_pass);
    assert_eq!(wf, solo_fail);
    assert_eq!(ip, solo_pass);
    assert_eq!(i_f, solo_fail);

    // X created on this thread and run (interleaved with a Y also created
    // here) entirely on the worker.
    let mut x = build(X_SRC, cfg(4 * MIB, pass_at));
    let mut y2 = Other::new();
    let moved = worker.run(move || {
        let mut h = Host::new(5);
        let mut calls = Vec::new();
        for i in 0..=X_TICKS {
            y2.poke();
            let q = if i == 0 {
                h.init(&mut x)
            } else {
                h.tick(&mut x)
            };
            calls.push((
                x.is_faulted(),
                x.last_error().cloned(),
                x.used_memory(),
                q.scores.to_vec(),
            ));
        }
        assert_released("on the worker after running moved X and Y");
        // Drop X here; Y goes back to the creating thread.
        drop(x);
        (
            Trace {
                loaded: true,
                calls,
            },
            y2,
        )
    });
    let (trace, y2) = moved;
    assert_eq!(trace, solo_pass, "X built here and run on another thread");
    drop(y2);
    assert_released("after dropping Y back on the creating thread");
}

/// KP-186 / R11: a Rust panic that unwinds while a backend is live (it is
/// dropped during unwinding) leaves the thread's budget owner released, on
/// the creating thread and on a thread the backend was moved to, and the
/// thread then builds and runs a fresh backend normally.
///
/// The public API offers no way to raise a Rust panic from inside a Lua
/// callback (`HostCtx` holds plain data and the command queue reports
/// overflow as an error), so the panic is raised in host code between
/// callbacks, with callbacks having just accrued pending cost.
#[test]
fn owner_is_released_on_panic_unwind() {
    let n_ticks = ticks();
    let r = std::panic::catch_unwind(|| {
        let mut b = build(WORK, LuaConfig::default());
        let mut h = Host::new(9);
        h.init(&mut b);
        run_ticks(&mut b, &mut h, n_ticks);
        h.edge(&mut b, 4, true);
        std::panic::panic_any("KP-186 deliberate host panic with a live backend");
    });
    assert!(r.is_err());
    assert_released("after a panic unwound with a live backend");
    churn(1);
    let mut t = build(WORK, LuaConfig::default());
    let mut h = Host::new(10);
    h.init(&mut t);
    run_ticks(&mut t, &mut h, n_ticks);
    drop(t);
    assert_released("after the backend built after the panic");

    // Moved to a worker, which panics with it live; the worker survives.
    let worker = Worker::new();
    let mut b = build(WORK, LuaConfig::default());
    let mut h = Host::new(11);
    h.init(&mut b);
    run_ticks(&mut b, &mut h, n_ticks);
    let ok = worker.run(move || {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let mut h = Host::new(12);
            run_ticks(&mut b, &mut h, 4);
            std::panic::panic_any("KP-186 deliberate host panic on the worker");
        }));
        assert!(r.is_err());
        assert_released("on the worker after the panic");
        churn(2);
        let mut t = build(WORK, LuaConfig::default());
        let mut h = Host::new(13);
        h.init(&mut t);
        run_ticks(&mut t, &mut h, 20);
        drop(t);
        budget_owner_is_released()
    });
    assert!(ok);
    assert_released("on A after the worker's panic");
}
