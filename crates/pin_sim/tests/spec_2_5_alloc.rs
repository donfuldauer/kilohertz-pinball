//! Subphase 2.5 spec tests (Independent Tester): the allocation guard
//! (verification criterion 2, RULES 4) and the allocation bound of
//! `Recording::from_bytes`.
//!
//! A counting global allocator with thread-local counters: every heap
//! allocation made on the measuring thread inside `step_1ms` is counted and
//! classified by its call stack:
//!
//! * **engine** — no Lua VM allocator frame on the stack. RULES 4 allow
//!   none, from the very first tick.
//! * **Lua VM** — requested by the Lua VM through its capped allocator
//!   (`luaM_*` frames). RULES 4 exempts these; the fixture script creates no
//!   Lua objects in its callbacks, so after a warm-up (the VM sizes its stack
//!   on first use) the count is expected to be zero as well.
//!
//! Unsymbolised builds (issue #259, KP-121): a Windows release
//! test binary has no symbols at all (rustc links it with `/DEBUG:NONE`), so
//! no frame of this binary resolves and the `luaM_` text can never appear.
//! When the trace resolves no frame of this test binary or of `pin_sim`, an
//! allocation is classified **Lua VM** only when the engine counted it
//! inside the `ExemptScope` around a Lua call (`pin_sim::alloc_guard`'s
//! symbol-independent split) *and* it has the alignment the Lua VM's
//! allocator (mlua's `lua_Alloc`) requests; everything else stays
//! **engine**. A symbolised trace is classified by the `luaM_` text alone,
//! exactly as before.
//!
//! Diagnostics (#259; never part of any assertion): the classification
//! inputs of every allocation inside a guarded tick and the per-tick split
//! are printed as `[alloc-diag]` lines before the assertions.

#[path = "fixtures/spec_2_5/support.rs"]
mod support;

use pin_core::input::InputEvent;
use pin_core::sim::SimStep;
use pin_core::snapshot::FrameStateSnapshot;
use pin_sim::Simulation;
use pin_sim::alloc_guard::{CountingAlloc, count_allocs_split};
use pin_sim::hash::fnv1a64;
use pin_sim::replay::{EVENT_BYTES, HEADER_BYTES, Recording, TRAILER_BYTES};
use std::alloc::{GlobalAlloc, Layout, System};
use std::backtrace::Backtrace;
use std::cell::{Cell, RefCell};
use std::path::Path;
use support::*;

struct Counting;

thread_local! {
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
    static BYTES: Cell<u64> = const { Cell::new(0) };
    /// True while the measuring thread is inside a guarded `step_1ms`.
    static ARMED: Cell<bool> = const { Cell::new(false) };
    static ENGINE: Cell<u64> = const { Cell::new(0) };
    static LUA_VM: Cell<u64> = const { Cell::new(0) };
    static FIRST_ENGINE_TRACE: RefCell<Option<String>> = const { RefCell::new(None) };
    /// True while `classify` runs: the allocations it makes itself then
    /// bypass `CountingAlloc` so that they never reach the engine's split.
    static DIAG_BUSY: Cell<bool> = const { Cell::new(false) };
    /// Diagnostics only: the tick `guarded_run` is stepping.
    static DIAG_TICK: Cell<u64> = const { Cell::new(0) };
    /// Diagnostics only: one record per allocation inside a guarded tick
    /// (bounded, see `DIAG_MAX_RECORDS`).
    static DIAG_RECORDS: RefCell<Vec<DiagAlloc>> = const { RefCell::new(Vec::new()) };
    /// Diagnostics only: (tick, non-exempt, exempt) from the engine's
    /// `count_allocs_split` for every guarded tick that allocated (bounded).
    static DIAG_TICKS: RefCell<Vec<(u64, u64, u64)>> = const { RefCell::new(Vec::new()) };
}

/// Diagnostics only: at most this many allocation records, full traces and
/// per-tick split entries are kept per thread.
const DIAG_MAX_RECORDS: usize = 64;
const DIAG_MAX_TRACES: usize = 4;

/// Diagnostics only: what one allocation inside a guarded tick looked like.
#[derive(Debug)]
struct DiagAlloc {
    tick: u64,
    op: &'static str,
    size: usize,
    /// The engine's own split: inside an `ExemptScope` (a Lua call).
    exempt: bool,
    /// Alignment of the request.
    align: usize,
    /// Whether the trace resolved a frame of this binary.
    symbolised: bool,
    /// The trace contains `luaM_`.
    lua_m_frame: bool,
    /// The classification the assertions use.
    lua_vm: bool,
    /// Frames in the trace, and how many of them printed `<unknown>`.
    frames: usize,
    unknown_frames: usize,
    /// Full trace text (only for the first `DIAG_MAX_TRACES` records).
    trace: Option<String>,
}

/// Diagnostics only: (frame lines, `<unknown>` frame lines) of a printed
/// backtrace.
fn frame_counts(trace: &str) -> (usize, usize) {
    let mut frames = 0;
    let mut unknown = 0;
    for line in trace.lines() {
        let t = line.trim_start();
        let Some((idx, rest)) = t.split_once(": ") else {
            continue;
        };
        if idx.is_empty() || !idx.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        frames += 1;
        if rest.trim() == "<unknown>" {
            unknown += 1;
        }
    }
    (frames, unknown)
}

/// Alignment of every request the Lua VM's allocator (mlua's `lua_Alloc`)
/// makes: the platform's minimum `malloc` alignment, two words (mlua's
/// `SYS_MIN_ALIGN`: 16 on 64-bit targets, 8 on 32-bit ones).
const LUA_ALLOC_ALIGN: usize = 2 * std::mem::size_of::<usize>();

/// Whether a printed backtrace resolved any frame of this test binary's own
/// code (this test crate or `pin_sim`, always on the stack inside a guarded
/// tick). Frames of system libraries resolved from their export tables do
/// not count: a Windows release binary without a PDB resolves only those.
fn symbolised(trace: &str) -> bool {
    trace.contains("spec_2_5_alloc::") || trace.contains("pin_sim::")
}

/// The classification: `true` for a Lua VM allocation, `false` for engine.
/// A symbolised trace decides by its `luaM_` frames (unchanged); an
/// unsymbolised one by the engine's symbol-independent split (inside the
/// Lua call's `ExemptScope`) and the Lua allocator's alignment.
fn is_lua_vm(trace: &str, exempt: bool, align: usize) -> bool {
    if symbolised(trace) {
        trace.contains("luaM_")
    } else {
        exempt && align == LUA_ALLOC_ALIGN
    }
}

/// Makes the allocation through the engine's counting
/// allocator (`counting`), except while `classify` is running (its own
/// allocations go straight to `System`, `system`, so that the engine's split
/// counts never see them). Returns the pointer and whether the engine
/// counted it as exempt.
fn forward(
    counting: impl FnOnce() -> *mut u8,
    system: impl FnOnce() -> *mut u8,
) -> (*mut u8, bool) {
    if DIAG_BUSY.try_with(Cell::get).unwrap_or(true) {
        return (system(), false);
    }
    let (p, _, exempt) = count_allocs_split(counting);
    (p, exempt > 0)
}

fn bump(size: usize) {
    let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
    let _ = BYTES.try_with(|c| c.set(c.get() + size as u64));
}

/// Classifies an allocation made inside a guarded tick (after it was made,
/// so the engine's split for it is known). Disarmed while the backtrace is
/// captured (capturing allocates).
fn classify(op: &'static str, size: usize, align: usize, exempt: bool) {
    if ARMED.try_with(|c| c.replace(false)).unwrap_or(false) {
        let busy = DIAG_BUSY.with(|b| b.replace(true));
        let trace = Backtrace::force_capture().to_string();
        let lua_vm = is_lua_vm(&trace, exempt, align);
        if lua_vm {
            LUA_VM.with(|c| c.set(c.get() + 1));
        } else {
            ENGINE.with(|c| c.set(c.get() + 1));
            FIRST_ENGINE_TRACE.with(|t| {
                let mut t = t.borrow_mut();
                if t.is_none() {
                    *t = Some(format!("{size} bytes\n{trace}"));
                }
            });
        }
        let _ = DIAG_RECORDS.try_with(|r| {
            let mut r = r.borrow_mut();
            if r.len() < DIAG_MAX_RECORDS {
                let (frames, unknown_frames) = frame_counts(&trace);
                let keep = r.len() < DIAG_MAX_TRACES || !lua_vm;
                let traced = r.iter().filter(|d| d.trace.is_some()).count();
                r.push(DiagAlloc {
                    tick: DIAG_TICK.with(Cell::get),
                    op,
                    size,
                    exempt,
                    align,
                    symbolised: symbolised(&trace),
                    lua_m_frame: trace.contains("luaM_"),
                    lua_vm,
                    frames,
                    unknown_frames,
                    trace: (keep && traced < DIAG_MAX_TRACES).then_some(trace),
                });
            }
        });
        DIAG_BUSY.with(|b| b.set(busy));
        ARMED.with(|c| c.set(true));
    }
}

/// Diagnostics only: prints every `[alloc-diag]` line gathered on this
/// thread since the last call, then forgets them.
fn print_diag(what: &str, g: &Guarded) {
    let records = DIAG_RECORDS.with(|r| std::mem::take(&mut *r.borrow_mut()));
    let ticks = DIAG_TICKS.with(|t| std::mem::take(&mut *t.borrow_mut()));
    let (split_non_exempt, split_exempt) = ticks
        .iter()
        .fold((0, 0), |(a, b), &(_, n, e)| (a + n, b + e));
    println!(
        "[alloc-diag] {what}: by trace engine={} lua_vm={} first_tick={:?}; \
         engine split (count_allocs_split, first {DIAG_MAX_RECORDS} allocating ticks) \
         non_exempt={split_non_exempt} exempt={split_exempt}; records={}",
        g.engine,
        g.lua_vm,
        g.first_tick,
        records.len()
    );
    for (tick, n, e) in &ticks {
        println!("[alloc-diag] {what}: tick {tick}: split non_exempt={n} exempt={e}");
    }
    for (i, d) in records.iter().enumerate() {
        let resolved = d.frames - d.unknown_frames;
        println!(
            "[alloc-diag] {what}: alloc #{i} tick={} op={} size={} align={} split={} \
             symbolised={} luaM_frame={} class={} frames={} unknown_frames={} \
             resolved_frames={} any_resolved={}",
            d.tick,
            d.op,
            d.size,
            d.align,
            if d.exempt { "exempt" } else { "non_exempt" },
            d.symbolised,
            d.lua_m_frame,
            if d.lua_vm { "lua_vm" } else { "engine" },
            d.frames,
            d.unknown_frames,
            resolved,
            resolved > 0
        );
        if let Some(t) = &d.trace {
            for line in t.lines() {
                println!("[alloc-diag] {what}: alloc #{i} trace | {line}");
            }
        }
    }
}

// SAFETY: forwards to the system allocator, only adding thread-local counters
// (through `CountingAlloc`, itself a plain forwarder to `System` plus
// thread-local counters, to read the engine's split).
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        bump(layout.size());
        let (p, exempt) = forward(
            || unsafe { CountingAlloc.alloc(layout) },
            || unsafe { System.alloc(layout) },
        );
        classify("alloc", layout.size(), layout.align(), exempt);
        p
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        bump(layout.size());
        let (p, exempt) = forward(
            || unsafe { CountingAlloc.alloc_zeroed(layout) },
            || unsafe { System.alloc_zeroed(layout) },
        );
        classify("alloc_zeroed", layout.size(), layout.align(), exempt);
        p
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        bump(new_size);
        let (p, exempt) = forward(
            || unsafe { CountingAlloc.realloc(ptr, layout, new_size) },
            || unsafe { System.realloc(ptr, layout, new_size) },
        );
        classify("realloc", new_size, layout.align(), exempt);
        p
    }
    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

fn allocs() -> u64 {
    ALLOCS.with(Cell::get)
}

fn bytes() -> u64 {
    BYTES.with(Cell::get)
}

#[test]
fn counter_detects_allocation() {
    let (a, b) = (allocs(), bytes());
    let v = std::hint::black_box(vec![1u8; 64]);
    assert!(allocs() > a);
    assert!(bytes() >= b + 64);
    drop(v);
    // The classifier: a plain Rust allocation inside an armed region is an
    // engine allocation.
    std::thread::spawn(|| {
        ARMED.with(|c| c.set(true));
        let v = std::hint::black_box(vec![2u8; 32]);
        ARMED.with(|c| c.set(false));
        drop(v);
        assert_eq!((ENGINE.with(Cell::get), LUA_VM.with(Cell::get)), (1, 0));
        assert!(FIRST_ENGINE_TRACE.with(|t| t.borrow().is_some()));
    })
    .join()
    .unwrap();
}

/// Issue #259 (KP-121): the classification without symbols. An
/// unsymbolised trace (a Windows release binary prints only `<unknown>` and
/// system-library frames) is Lua VM only inside the Lua call's exempt scope
/// and at the Lua allocator's alignment; a symbolised trace is decided by its
/// `luaM_` frames alone, whatever the split says.
#[test]
fn classification_without_symbols_uses_the_engine_split() {
    let blind =
        "   0: <unknown>\n   1: <unknown>\n   2: BaseThreadInitThunk\n   3: RtlUserThreadStart\n";
    assert!(!symbolised(blind));
    assert!(is_lua_vm(blind, true, LUA_ALLOC_ALIGN));
    assert!(
        !is_lua_vm(blind, false, LUA_ALLOC_ALIGN),
        "outside the Lua scope"
    );
    assert!(
        !is_lua_vm(blind, true, 1),
        "not the Lua allocator's alignment"
    );
    assert!(!is_lua_vm(blind, true, 8 * LUA_ALLOC_ALIGN));
    let engine = "   0: spec_2_5_alloc::classify\n   1: <pin_sim::sim::Simulation>::step_tick\n";
    let lua = "   0: spec_2_5_alloc::classify\n   1: luaM_malloc_\n   2: pin_sim::x\n";
    assert!(symbolised(engine) && symbolised(lua));
    for exempt in [false, true] {
        assert!(!is_lua_vm(engine, exempt, LUA_ALLOC_ALIGN));
        assert!(is_lua_vm(lua, exempt, LUA_ALLOC_ALIGN));
    }
}

/// What a guarded run saw inside `step_1ms`.
#[derive(Debug, Default)]
struct Guarded {
    /// Allocations not made by the Lua VM (must be zero).
    engine: u64,
    /// Allocations made by the Lua VM allocator.
    lua_vm: u64,
    /// First tick with any allocation.
    first_tick: Option<u64>,
}

/// Steps `ticks` ticks with the scripted inputs.
/// Balls are re-injected through the test API between ticks (outside the
/// guarded region) so that there is always something to simulate.
fn guarded_run(
    sim: &mut Simulation,
    events: &[(u64, InputEvent)],
    ticks: u64,
    inject: bool,
) -> Guarded {
    let mut out = Box::new(FrameStateSnapshot::default());
    let mut buf: [InputEvent; 8] = [button(1, pin_core::input::CabinetInput::Tilt, false); 8];
    let first_tick = sim.tick() + 1;
    let mut i = events.partition_point(|e| e.0 < first_tick);
    let mut g = Guarded::default();
    let (e0, l0) = (ENGINE.with(Cell::get), LUA_VM.with(Cell::get));
    for tick in first_tick..first_tick + ticks {
        let mut n = 0;
        while i < events.len() && events[i].0 == tick {
            buf[n] = events[i].1;
            n += 1;
            i += 1;
        }
        if inject && tick % 2000 == 1 && sim.balls_in_play() < 3 {
            let k = (tick / 2000) as f32;
            let x = 0.08 + 0.35 * (k * 0.618).fract();
            sim.spawn_ball(
                "standard_steel",
                [x, 0.98, R],
                [0.3 - 0.6 * (k * 0.37).fract(), -0.8, 0.0],
            )
            .expect("inject ball");
        }
        let before = allocs();
        DIAG_TICK.with(|c| c.set(tick));
        ARMED.with(|c| c.set(true));
        let ((), split_n, split_e) = count_allocs_split(|| sim.step_1ms(tick, &buf[..n], &mut out));
        ARMED.with(|c| c.set(false));
        if allocs() != before {
            g.first_tick.get_or_insert(tick);
        }
        if split_n + split_e > 0 {
            DIAG_TICKS.with(|t| {
                let mut t = t.borrow_mut();
                if t.len() < DIAG_MAX_RECORDS {
                    t.push((tick, split_n, split_e));
                }
            });
        }
    }
    g.engine = ENGINE.with(Cell::get) - e0;
    g.lua_vm = LUA_VM.with(Cell::get) - l0;
    g
}

fn engine_trace() -> String {
    FIRST_ENGINE_TRACE.with(|t| t.borrow().clone().unwrap_or_default())
}

fn guard_bundle(bundle: &Path, what: &str, warm_up: u64) {
    const TICKS: u64 = 60_000;
    let events = input_script(warm_up + TICKS, 11);
    let mut sim = load_at(bundle, DEFAULT_SEED);
    let warm = guarded_run(&mut sim, &events, warm_up, true);
    println!("{what}: step_1ms during the {warm_up}-tick warm-up: {warm:?}");
    print_diag(&format!("{what} warm-up"), &warm);
    assert!(
        !sim.script_faulted(),
        "{what}: the script faulted during the warm-up"
    );
    assert_eq!(
        warm.engine,
        0,
        "{what}: {} engine (non-Lua-VM) heap allocations inside step_1ms during the first \
         {warm_up} ticks, first allocating tick {:?}; first one: {}",
        warm.engine,
        warm.first_tick,
        engine_trace()
    );
    let run = guarded_run(&mut sim, &events, TICKS, true);
    println!("{what}: step_1ms over the next {TICKS} ticks: {run:?}");
    print_diag(&format!("{what} run"), &run);
    assert!(
        !sim.script_faulted(),
        "{what}: the script faulted during the guarded run"
    );
    assert_eq!(sim.tick(), warm_up + TICKS);
    // The run did real work.
    assert!(sim.switch_hits("left_flipper").unwrap() > 100);
    assert!(sim.switch_hits("start").unwrap() >= 40);
    assert_eq!(
        run.engine,
        0,
        "{what}: {} engine heap allocations inside step_1ms over {TICKS} ticks, first \
         allocating tick {:?}; first one: {}",
        run.engine,
        run.first_tick,
        engine_trace()
    );
    assert_eq!(
        run.lua_vm, 0,
        "{what}: the Lua VM allocated {} times over {TICKS} steady-state ticks although the \
         script creates no objects (first allocating tick {:?})",
        run.lua_vm, run.first_tick
    );
}

/// Verification criterion 2 (Lua): no engine allocation in `step_1ms` from
/// tick 1, and no allocation at all over 60,000 ticks after a 3,000-tick
/// warm-up, with the scoring script loaded, balls in play, flippers firing
/// and script-spawned balls.
#[test]
fn allocation_guard_60000_ticks_with_lua_script() {
    on_sim_thread(|| {
        guard_bundle(&bundle(), "lua", 3000);
        // The fixture script really ran and scored during such a run.
        let events = input_script(4000, 11);
        let sim = drive(&bundle(), DEFAULT_SEED, 4000, &events);
        assert!(sim.score(P_SCORE).unwrap() > 0);
    });
}

/// Rust engine code may not allocate at all in `step_1ms`: with a rules
/// file that defines no callbacks the engine count is zero from the very
/// first tick (no warm-up), with balls and flippers in play. (The Lua VM's
/// own collector may still resize its stack once; that is the exemption.)
#[test]
fn allocation_guard_from_tick_one_without_script_callbacks() {
    on_sim_thread(|| {
        let dir = bundle_with_script("nocallbacks", "-- no callbacks\n");
        let events = input_script(8000, 5);
        let mut sim = load_at(&dir, DEFAULT_SEED);
        sim.spawn_ball("standard_steel", [0.259, 0.9, R], [0.0, -0.5, 0.0])
            .unwrap();
        sim.spawn_ball("ceramic_powerball", [0.20, 0.25, R], [0.4, 0.0, 0.0])
            .unwrap();
        let g = guarded_run(&mut sim, &events, 8000, true);
        print_diag("nocallbacks", &g);
        assert_eq!(
            g.engine,
            0,
            "{} engine heap allocations inside step_1ms with no script callbacks, first \
             allocating tick {:?}; first one: {}",
            g.engine,
            g.first_tick,
            engine_trace()
        );
        assert!(g.lua_vm <= 4, "an idle Lua VM kept allocating: {g:?}");
        assert!(sim.switch_hits("left_flipper").unwrap() > 5);
    });
}

const WASM_RULES: &str = r#"
;; Spec 2.5 Wasm rules: counts ticks and closed edges, spawns a ball on `start`.
(module
  (import "pinball" "set_score" (func $set_score (param i32 i64)))
  (import "pinball" "spawn_ball" (func $spawn_ball (param i32 i32)))
  (import "pinball" "pulse_coil" (func $pulse_coil (param i32 i32)))
  (import "pinball" "random" (func $random (param i64 i64) (result i64)))
  (import "pinball" "id_of" (func $id_of (param i32 i32 i32) (result i32)))
  (memory (export "memory") 1)
  (data (i32.const 16) "start")           ;; 5
  (data (i32.const 32) "feed")            ;; 4
  (data (i32.const 48) "standard_steel")  ;; 14
  (data (i32.const 64) "bumper_1_ring")   ;; 13
  (data (i32.const 80) "bumper_1_coil")   ;; 13
  (global $sw_start (mut i32) (i32.const -1))
  (global $sw_ring (mut i32) (i32.const -1))
  (global $coil (mut i32) (i32.const -1))
  (global $disp (mut i32) (i32.const -1))
  (global $prof (mut i32) (i32.const -1))
  (global $ticks (mut i64) (i64.const 0))
  (global $edges (mut i64) (i64.const 0))
  (global $rng (mut i64) (i64.const 0))
  (func (export "on_init")
    (global.set $sw_start (call $id_of (i32.const 0) (i32.const 16) (i32.const 5)))
    (global.set $sw_ring (call $id_of (i32.const 0) (i32.const 64) (i32.const 13)))
    (global.set $coil (call $id_of (i32.const 1) (i32.const 80) (i32.const 13)))
    (global.set $disp (call $id_of (i32.const 6) (i32.const 32) (i32.const 4)))
    (global.set $prof (call $id_of (i32.const 7) (i32.const 48) (i32.const 14))))
  (func (export "on_tick")
    (global.set $ticks (i64.add (global.get $ticks) (i64.const 1)))
    (call $set_score (i32.const 1) (global.get $ticks))
    (call $set_score (i32.const 2) (global.get $edges))
    (call $set_score (i32.const 3) (global.get $rng)))
  (func (export "on_switch_edge") (param $id i32) (param $closed i32)
    (if (i32.eqz (local.get $closed)) (then (return)))
    (global.set $edges (i64.add (global.get $edges) (i64.const 1)))
    (if (i32.eq (local.get $id) (global.get $sw_start))
      (then
        (call $spawn_ball (global.get $disp) (global.get $prof))
        (global.set $rng (i64.add (global.get $rng) (call $random (i64.const 1) (i64.const 1000000))))))
    (if (i32.eq (local.get $id) (global.get $sw_ring))
      (then (call $pulse_coil (global.get $coil) (i32.const 20)))))
)
"#;

/// Verification criterion 2 (Wasm): the same guard with a Wasm rules module.
/// Also checks that a `.wasm` script_entry runs at all (same host API).
#[test]
fn allocation_guard_60000_ticks_with_wasm_script() {
    on_sim_thread(|| {
        let dir = bundle_with_wasm("wasm_guard", WASM_RULES);
        // The Wasm rules run: tick counter, edges, RNG, script-spawned ball.
        let mut sim = load_at(&dir, DEFAULT_SEED);
        sim.advance(10);
        assert_eq!(sim.score(0), Some(10), "on_tick ran once per tick");
        let edges = sim.score(1).unwrap();
        sim.set_switch("start", true).unwrap();
        sim.advance(2);
        assert_eq!(
            sim.score(1),
            Some(edges + 1),
            "one more closed edge delivered"
        );
        assert!(sim.score(2).unwrap() >= 1);
        assert_eq!(sim.balls_in_play(), 1, "the Wasm rules spawned a ball");
        drop(sim);
        guard_bundle(&dir, "wasm", 3000);
    });
}

/// Lua and Wasm rules with the same logic drive the same simulation
/// (replay hash stability holds for both backends).
#[test]
fn wasm_run_is_deterministic() {
    on_sim_thread(|| {
        let dir = bundle_with_wasm("wasm_det", WASM_RULES);
        let events = input_script(3000, 2);
        let a = drive(&dir, 42, 3000, &events);
        let b = drive(&dir, 42, 3000, &events);
        assert_eq!(a.state_hash(), b.state_hash());
        assert_eq!(a.score(0), Some(3000));
        let rec = recording(a.table_hash(), 42, 3000, &events);
        assert_eq!(pin_sim::replay::replay(&dir, &rec).unwrap(), a.state_hash());
    });
}

/// Recomputes the checksum trailer after editing the body (as in
/// `replay_format.rs`).
fn reseal(bytes: &mut [u8]) {
    if bytes.len() < TRAILER_BYTES {
        return;
    }
    let body = bytes.len() - TRAILER_BYTES;
    let sum = fnv1a64(&bytes[..body]);
    bytes[body..].copy_from_slice(&sum.to_le_bytes());
}

/// `from_bytes` must bound its allocation by the input length: a header that
/// claims 2^64 events in a 200-byte file must not reserve for them.
#[test]
fn from_bytes_allocation_is_bounded_by_the_input_length() {
    let events = input_script(600, 1);
    let good = Recording {
        session: Default::default(),
        seed: 1,
        table_hash: 2,
        ticks: 600,
        events: events.into_iter().take(12).collect(),
    }
    .to_bytes();
    assert!(
        good.len() < 4096,
        "sample recording is {} bytes",
        good.len()
    );
    let limit = |len: usize| 64 * len as u64 + 4096;
    let mut worst = 0u64;
    let mut check = |data: &[u8], what: &str| {
        let before = bytes();
        let r = Recording::from_bytes(data);
        let used = bytes() - before;
        drop(r);
        worst = worst.max(used);
        assert!(
            used <= limit(data.len()),
            "from_bytes allocated {used} bytes for a {}-byte input ({what})",
            data.len()
        );
    };
    check(&good, "valid file");
    for width in [1usize, 2, 4, 8] {
        for fill in [0xFFu8, 0x7F, 0x80, 0x10] {
            for i in 0..good.len() {
                let mut bad = good.clone();
                for b in bad.iter_mut().skip(i).take(width) {
                    *b = fill;
                }
                check(&bad, "overwritten field");
                // ... and the same cut right after the overwritten field.
                let cut = (i + width).min(bad.len());
                check(&bad[..cut], "overwritten field, truncated");
                // ... and resealed, so the edit gets past the checksum.
                reseal(&mut bad);
                check(&bad, "overwritten field, resealed");
            }
        }
    }
    // Declared event count overwritten, the body resized to match it and the
    // checksum recomputed: these pass the length and checksum checks and
    // reach event validation, which runs after the event vector is reserved.
    let n = (good.len() - HEADER_BYTES - TRAILER_BYTES) / EVENT_BYTES;
    for count in [0usize, 1, n - 1, n + 1, 2 * n, 64, 1000] {
        for pad in [0x00u8, 0xFF, 0x01] {
            let mut bad = good[..HEADER_BYTES].to_vec();
            bad[36..44].copy_from_slice(&(count as u64).to_le_bytes());
            let keep = count.min(n) * EVENT_BYTES;
            bad.extend_from_slice(&good[HEADER_BYTES..HEADER_BYTES + keep]);
            bad.resize(HEADER_BYTES + count * EVENT_BYTES, pad);
            bad.extend_from_slice(&[0; TRAILER_BYTES]);
            reseal(&mut bad);
            check(&bad, "event count overwritten, resized and resealed");
        }
        // Count overwritten and resealed without resizing the body.
        let mut bad = good.clone();
        bad[36..44].copy_from_slice(&(count as u64).to_le_bytes());
        reseal(&mut bad);
        check(&bad, "event count overwritten, resealed");
    }
    for count in [u64::MAX, u64::MAX / EVENT_BYTES as u64, 1 << 40] {
        let mut bad = good.clone();
        bad[36..44].copy_from_slice(&count.to_le_bytes());
        reseal(&mut bad);
        check(&bad, "huge event count, resealed");
    }
    println!(
        "from_bytes: worst case {worst} bytes allocated for a {}-byte input",
        good.len()
    );
}

/// KP-214 D1–D2. TripleBuffer may allocate at setup. Normalising options,
/// publishing a populated frame and copying it back must all stay inline.
#[test]
fn session_validation_and_snapshot_publication_do_not_allocate() {
    use pin_core::session::{GameMode, PowerUp, SessionOptions};
    use pin_core::{SessionSettings, SessionState, TripleBuffer};

    let initial = FrameStateSnapshot::default();
    let (mut writer, mut reader) = TripleBuffer::new(initial);
    let before = allocs();
    for tick in 1..=128 {
        let (settings, changed) = SessionSettings::new(SessionOptions {
            players: std::hint::black_box(5),
            mode: GameMode::Arcade,
            ..SessionOptions::default()
        });
        assert!(changed);
        let frame = FrameStateSnapshot {
            tick,
            session: SessionState {
                settings,
                game_active: true,
                scores: [1, 20, 300, 4000],
                player_count: 4,
                player_up: 3,
                charges: PowerUp::ALL.map(Some),
                ..SessionState::default()
            },
            ..initial
        };
        writer.publish(frame);
        assert_eq!(*reader.read(), frame);
    }
    assert_eq!(allocs(), before);
}

/// KP-214 D4. Both readers reserve at most one payload vector. Neither an
/// empty recording nor an untrusted count may allocate storage for entries.
#[test]
fn both_versions_and_record_kinds_bound_allocations_before_reserving() {
    use pin_sim::replay::{GameOp, GameRecording};

    let mut inputs = Recording::new(1, 2);
    inputs.ticks = 1;
    let mut game = GameRecording::new(1, 2);
    game.ticks = 1;
    for count in [0, 1, 256] {
        inputs
            .events
            .resize(count, (1, button(1, pin_core::CabinetInput::Start, true)));
        game.ops.resize(
            count,
            (
                1,
                GameOp::Nudge {
                    dv: [0.125, -0.25, 0.0],
                },
            ),
        );
        for (is_game, v2) in [(false, inputs.to_bytes()), (true, game.to_bytes())] {
            let mut v1 = v2.clone();
            v1[8..12].copy_from_slice(&1u32.to_le_bytes());
            v1.drain(44..84);
            reseal(&mut v1);
            for mut data in [v1, v2] {
                let read = |data: &[u8]| {
                    let before = allocs();
                    let result = if is_game {
                        GameRecording::from_bytes(data).map(|g| g.ops.len())
                    } else {
                        Recording::from_bytes(data).map(|r| r.events.len())
                    };
                    (result, allocs() - before)
                };
                let (decoded, used) = read(&data);
                assert_eq!(decoded.unwrap(), count);
                assert!(used <= u64::from(count != 0), "allocated {used} times");
                for bad_count in [1u64 << 32, 1 << 61, u64::MAX] {
                    data[36..44].copy_from_slice(&bad_count.to_le_bytes());
                    reseal(&mut data);
                    let (result, used) = read(&data);
                    assert!(result.is_err());
                    assert_eq!(used, 0, "count {bad_count} allocated before length check");
                }
            }
        }
    }
}
