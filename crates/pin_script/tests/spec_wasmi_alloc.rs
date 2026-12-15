//! #174 KP-080 spec tests (Independent Tester), REQ-WEB-003: "step_1ms
//! makes 0 heap allocations in the web module over 60 000 ticks per
//! included table, with the Lua and the wasmi backend" (R4).
//!
//! A counting global allocator (thread-local counter) observes everything
//! on the calling thread, wasmi included. For each production table's
//! `rules.wasm` and for a guest that calls every import from both `on_tick`
//! and `on_switch_edge`, a `WasmiBackend` is warmed up (`on_init`, a few
//! hundred ticks), then 60 000 ticks of `on_tick` plus seeded
//! `on_switch_edge` traffic run in the counted region. The `HostCtx`
//! parts (view, RNG, queue) are created outside it, and the queue is
//! cleared between ticks with the non-allocating `clear`.

#[path = "spec_fixtures/wasm/support.rs"]
mod support;

#[path = "spec_wasmi_support/names.rs"]
mod names;

use pin_core::{
    CoilId, HostCommandQueue, HostCtx, HostView, Pcg32, Rng, SeedableRng, SwitchEdge, SwitchId,
    TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::wasm::WasmConfig;
use pin_script::wasm::wasmi::WasmiBackend;
use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::path::PathBuf;

struct Counting;

thread_local! {
    static ALLOCS: Cell<u64> = const { Cell::new(0) };
}

fn bump() {
    let _ = ALLOCS.try_with(|c| c.set(c.get() + 1));
}

// SAFETY: forwards to the system allocator, only adding a thread-local counter.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        bump();
        unsafe { System.alloc(layout) }
    }
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        bump();
        unsafe { System.alloc_zeroed(layout) }
    }
    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        bump();
        unsafe { System.realloc(ptr, layout, new_size) }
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

/// Ticks in the counted region (REQ-WEB-003).
const TICKS: u64 = 60_000;
/// Warm-up ticks before the counted region.
const WARMUP: u64 = 300;

/// The allocation counter sees a heap allocation on this thread (so a 0
/// below is evidence, not a dead counter).
#[test]
fn counter_detects_allocation_req_web_003() {
    let before = allocs();
    let v = std::hint::black_box(vec![1u8; 64]);
    assert!(allocs() > before);
    drop(v);
}

fn table_file(table: &str, file: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tables")
        .join(table)
        .join(file);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Name tables of a production table ([`names::names_from_toml`]).
fn table_names(table: &str) -> NameTables {
    let text = String::from_utf8(table_file(table, "table.toml")).expect("utf-8");
    names::names_from_toml(&text)
}

/// The world a backend sees, created outside the counted region, plus a
/// seeded traffic generator and pre-sized switch list.
struct World {
    view: HostView,
    rng: Pcg32,
    cmd: HostCommandQueue,
    traffic: Pcg32,
    switches: Vec<u16>,
    closed: [bool; 256],
}

fn world(names: &NameTables, seed: u64) -> World {
    let mut switches: Vec<u16> = names.switches.iter().map(|(_, s)| s.0).collect();
    switches.push(3);
    World {
        view: HostView::default(),
        rng: Pcg32::seed_from_u64(seed),
        cmd: HostCommandQueue::default(),
        traffic: Pcg32::seed_from_u64(seed ^ 0x0174),
        switches,
        closed: [false; 256],
    }
}

/// `ticks` sim ticks: each clears the queue, then delivers 0-3 seeded
/// switch edges (half on the table's switch numbers) and `on_tick`.
/// Returns the number of callbacks made.
fn run(b: &mut WasmiBackend, w: &mut World, ticks: u64) -> u64 {
    let mut calls = 0;
    for _ in 0..ticks {
        w.view.tick += 1;
        w.view.balls_in_play = (w.view.tick % 4) as u8;
        w.cmd.clear();
        for _ in 0..w.traffic.next_u32() % 4 {
            let x = w.traffic.next_u32();
            let id = if x & 1 == 0 {
                w.switches[(x >> 1) as usize % w.switches.len()]
            } else {
                ((x >> 1) & 0xff) as u16
            };
            let slot = usize::from(id & 0xff);
            w.closed[slot] = !w.closed[slot];
            let closed = w.closed[slot];
            w.view.set_switch(SwitchId(id), closed);
            let edge = if closed {
                SwitchEdge::Closed
            } else {
                SwitchEdge::Opened
            };
            let mut ctx = HostCtx {
                view: &w.view,
                rng: &mut w.rng,
                cmd: &mut w.cmd,
            };
            b.on_switch_edge(SwitchId(id), edge, &mut ctx);
            calls += 1;
        }
        let mut ctx = HostCtx {
            view: &w.view,
            rng: &mut w.rng,
            cmd: &mut w.cmd,
        };
        b.on_tick(&mut ctx);
        calls += 1;
    }
    calls
}

/// Loads, warms up and counts; returns (allocations, callbacks).
fn count(bin: &[u8], names: &NameTables, cfg: WasmConfig, seed: u64) -> (u64, u64, WasmiBackend) {
    let mut b = WasmiBackend::new(bin, names, cfg).unwrap_or_else(|e| panic!("load: {e}"));
    let mut w = world(names, seed);
    b.on_init(&mut HostCtx {
        view: &w.view,
        rng: &mut w.rng,
        cmd: &mut w.cmd,
    });
    run(&mut b, &mut w, WARMUP);
    assert!(!b.is_faulted(), "warm-up faulted: {:?}", b.last_error());
    let before = allocs();
    let calls = run(&mut b, &mut w, TICKS);
    let n = allocs() - before;
    assert!(
        !b.is_faulted(),
        "faulted in the counted region: {:?}",
        b.last_error()
    );
    (n, calls, b)
}

/// REQ-WEB-003, R4: each production table's `rules.wasm` on
/// `WasmiBackend` with `WasmConfig::engine()`: 0 heap allocations over
/// 60 000 ticks of `on_tick` plus seeded `on_switch_edge` traffic, after
/// warm-up, with no fault.
#[test]
fn production_tables_make_0_allocations_over_60000_ticks_req_web_003() {
    for table in ["apex_circuit", "feature_lab", "sky_deck"] {
        let bin = table_file(table, "rules.wasm");
        let names = table_names(table);
        let (n, calls, b) = count(&bin, &names, WasmConfig::engine(), 0x0174_0003);
        eprintln!("REQ-WEB-003 {table}: {n} allocations in {TICKS} ticks ({calls} callbacks)");
        assert!(calls > TICKS, "{table}: edges were delivered");
        assert_eq!(
            n, 0,
            "REQ-WEB-003: {table}: {n} heap allocations in {TICKS} ticks on wasmi"
        );
        assert_eq!(b.fault_count(), 0);
    }
}

/// Calls every import with valid arguments; `$all` is used by `on_init`,
/// `on_tick` and `on_switch_edge`.
fn every_import_guest() -> Vec<u8> {
    let src = support::module(
        r#"(memory (export "memory") 1)
           (data (i32.const 64) "trough_eject")
           (data (i32.const 96) "no_such_name")
           (global $n (mut i64) (i64.const 0))
           (func $all (param $x i32) (local $r i64) (local $id i32)
             (global.set $n (i64.add (global.get $n) (i64.const 1)))
             (local.set $id (call $id_of (i32.const 1) (i32.const 64) (i32.const 12)))
             (drop (call $id_of (i32.const 2) (i32.const 96) (i32.const 12)))
             (call $pulse_coil (local.get $id) (i32.const 20))
             (call $hold_coil (i32.const 2) (i32.wrap_i64 (i64.rem_u (global.get $n) (i64.const 2))))
             (call $set_magnet (i32.const 4) (f32.const 0.5))
             (call $set_zipper (i32.const 6) (i32.and (local.get $x) (i32.const 1)))
             (call $set_diverter (i32.const 5) (i32.const 1))
             (call $spawn_ball (i32.const 9) (i32.const 11))
             (call $set_lamp (i32.wrap_i64 (i64.rem_u (global.get $n) (i64.const 8))) (f32.const 1))
             (call $set_gi_tint (f32.const 1) (f32.const 0.5) (f32.const 0.25) (f32.const 1))
             (local.set $r (call $random (i64.const 1) (i64.const 6)))
             (local.set $r (i64.add (local.get $r) (call $random (i64.const -1000) (i64.const 1000))))
             (call $set_score (i32.const 1) (i64.add (global.get $n) (local.get $r)))
             (call $show_scene (i32.const 14))
             (call $play_sound (i32.const 12) (f32.const 0.75))
             (call $persist_set (i32.const 16)
               (i64.add (call $persist_get (i32.const 16))
                 (i64.add (call $tick) (i64.extend_i32_u (call $balls_in_play)))))
             (if (call $switch (i32.const 3)) (then (call $pulse_coil (i32.const 31) (i32.const 5))))
             (i64.store (i32.const 1024) (global.get $n)))
           (func (export "on_init") (call $all (i32.const 0)))
           (func (export "on_tick") (call $all (i32.const 1)))
           (func (export "on_switch_edge") (param $id i32) (param $closed i32)
             (call $all (i32.add (local.get $id) (local.get $closed))))"#,
    );
    wat::parse_str(&src).expect("all-imports guest")
}

/// REQ-WEB-003, R4: a guest calling every one of the 18 imports from both
/// `on_tick` and `on_switch_edge` makes 0 heap allocations over 60 000
/// ticks on `WasmiBackend` (with `WasmConfig::engine()` and
/// `WasmConfig::default()`), and really runs every import each tick.
#[test]
fn every_import_guest_makes_0_allocations_over_60000_ticks_req_web_003() {
    let bin = every_import_guest();
    let names = support::names();
    for cfg in [WasmConfig::engine(), WasmConfig::default()] {
        let (n, calls, b) = count(&bin, &names, cfg, 7);
        eprintln!("REQ-WEB-003 all-imports ({cfg:?}): {n} allocations, {calls} callbacks");
        assert_eq!(
            n, 0,
            "REQ-WEB-003: {n} heap allocations in {TICKS} ticks ({cfg:?})"
        );
        assert_eq!(b.overflow_count(), 0);
        // The guest does something every callback: run one more tick and
        // look at its queue (outside the counted region).
        let mut b = b;
        let mut w = world(&names, 9);
        w.view.tick = 1;
        b.on_tick(&mut HostCtx {
            view: &w.view,
            rng: &mut w.rng,
            cmd: &mut w.cmd,
        });
        assert_eq!(
            w.cmd.coil_pulses[0].0,
            CoilId(1),
            "id_of resolved trough_eject"
        );
        assert_eq!(w.cmd.scores.len(), 1);
        assert_eq!(w.cmd.sounds.len(), 1);
        assert_eq!(w.cmd.persist_writes.len(), 1);
        assert_eq!(w.cmd.display_scenes.len(), 1);
        assert!(w.cmd.gi_tint.is_some());
    }
}

/// #492: no warm-up can pre-grow a guest's *logical* memory or table.
/// Grow them in distinct callbacks so each allocation counter is independent.
/// The guest checks every previous-size return, untouched zero pages, retained
/// writes, initialized funcrefs and rejection past the cap on both engines.
#[test]
fn callback_growth_is_allocation_free_req_web_003() {
    let wat = br#"(module
        (memory (export "memory") 1)
        (table $t 0 funcref)
        (table $small 0 1 funcref)
        (func $f (result i32) i32.const 17)
        (elem declare func $f)
        (global $i (mut i32) (i32.const 0))
        (func (export "on_init")
          (if (i32.ne (memory.size) (i32.const 1)) (then unreachable))
          (if (table.size $t) (then unreachable))
          (if (table.grow $small (ref.null func) (i32.const 1)) (then unreachable))
          (if (i32.ne (table.grow $small (ref.null func) (i32.const 1)) (i32.const -1))
            (then unreachable))
          (i32.store (i32.const 0) (i32.const 42)))
        (func (export "on_switch_edge") (param i32 i32) (local $n i32)
          (local.set $n (i32.mul (global.get $i) (i32.const 2048)))
          (if (i32.eq (global.get $i) (i32.const 32))
            (then
              (if (i32.ne (table.grow $t (ref.null func) (i32.const 1)) (i32.const -1))
                (then unreachable))
              (if (i32.ne (table.size $t) (local.get $n)) (then unreachable))
              return))
          (if (i32.ne (table.grow $t (ref.func $f) (i32.const 2048)) (local.get $n))
            (then unreachable))
          (if (i32.ne (call_indirect $t (result i32) (i32.add (local.get $n) (i32.const 2047)))
                      (i32.const 17)) (then unreachable)))
        (func (export "on_tick") (local $n i32)
          (local.set $n (i32.add (global.get $i) (i32.const 1)))
          (if (i32.le_u (local.get $n) (i32.const 31))
            (then
              (if (i32.ne (memory.grow (i32.const 1)) (local.get $n)) (then unreachable))
              (if (i32.load (i32.shl (local.get $n) (i32.const 16))) (then unreachable)))
            (else
              (if (i32.ne (memory.grow (i32.const 1)) (i32.const -1)) (then unreachable))
              (if (i32.ne (memory.size) (i32.const 32)) (then unreachable))))
          (if (i32.ne (i32.load (i32.const 0)) (i32.const 42)) (then unreachable))
          (global.set $i (local.get $n))))"#;
    let names = NameTables::default();
    let cfg = WasmConfig::engine();
    let mut web = WasmiBackend::new(wat, &names, cfg).unwrap();
    let mut native = pin_script::wasm::WasmScriptBackend::new(wat, &names, cfg).unwrap();
    let mut growth = [0; 3];
    for (index, b) in [&mut web as &mut dyn TableScriptBackend, &mut native]
        .into_iter()
        .enumerate()
    {
        let mut w = world(&names, 492);
        for tick in 0..=33 {
            w.view.tick = tick;
            let mut ctx = HostCtx {
                view: &w.view,
                rng: &mut w.rng,
                cmd: &mut w.cmd,
            };
            let before = allocs();
            if tick == 0 {
                b.on_init(&mut ctx);
                if index == 0 {
                    growth[0] = allocs() - before;
                }
            } else {
                b.on_switch_edge(SwitchId(1), SwitchEdge::Closed, &mut ctx);
                let between = allocs();
                b.on_tick(&mut ctx);
                if index == 0 {
                    growth[1] += between - before;
                    growth[2] += allocs() - between;
                }
            }
        }
    }
    assert_eq!(web.last_error(), None);
    assert_eq!(native.last_error(), None);
    assert_eq!(native.memory_size(), cfg.memory_limit_bytes);
    assert_eq!(web.memory_size(), cfg.memory_limit_bytes);
    assert_eq!(growth, [0; 3], "init, table.grow, memory.grow allocations");
}
