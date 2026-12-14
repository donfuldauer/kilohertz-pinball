//! KP-121 (#259) regression tests (Independent Tester): `step_1ms` makes no
//! non-exempt heap allocation from tick 1 after a fresh load.
//!
//! Classification is by the allocation guard's own exempt bucket (the Lua VM
//! arena, marked by the simulation), never by backtrace or symbol text, so
//! the result is the same on every platform and profile (R4, SPEC §4
//! Subphase 2.5 verification criterion 2).

#[path = "fixtures/spec_2_5/support.rs"]
mod support;

use pin_core::input::{CabinetInput, InputEvent};
use pin_core::sim::SimStep;
use pin_core::snapshot::FrameStateSnapshot;
use pin_sim::Simulation;
use pin_sim::alloc_guard::{self, count_allocs, count_allocs_split};
use support::*;

#[global_allocator]
static GLOBAL: pin_sim::alloc_guard::CountingAlloc = pin_sim::alloc_guard::CountingAlloc;

/// Feeds the events of `tick` into `buf`, returning how many.
fn events_for(
    events: &[(u64, InputEvent)],
    i: &mut usize,
    tick: u64,
    buf: &mut [InputEvent; 8],
) -> usize {
    let mut n = 0;
    while *i < events.len() && events[*i].0 == tick {
        if n < buf.len() {
            buf[n] = events[*i].1;
            n += 1;
        }
        *i += 1;
    }
    n
}

fn spawn_two(sim: &mut Simulation) {
    sim.spawn_ball("standard_steel", [0.259, 0.9, R], [0.0, -0.5, 0.0])
        .unwrap();
    sim.spawn_ball("ceramic_powerball", [0.20, 0.25, R], [0.4, 0.0, 0.0])
        .unwrap();
}

/// Steps `ticks` ticks from tick 1, asserting zero non-exempt allocations on
/// each. Returns the total exempt count.
fn run_split(sim: &mut Simulation, load: usize, ticks: u64, salt: u64, inject: bool) -> u64 {
    let events = input_script(ticks, salt);
    let mut out = Box::new(FrameStateSnapshot::default());
    let mut buf: [InputEvent; 8] = [button(1, CabinetInput::Tilt, false); 8];
    let mut i = 0;
    let mut exempt_total = 0;
    for tick in 1..=ticks {
        let n = events_for(&events, &mut i, tick, &mut buf);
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
        let ((), non_exempt, exempt) =
            count_allocs_split(|| sim.step_1ms(tick, &buf[..n], &mut out));
        exempt_total += exempt;
        assert_eq!(
            non_exempt, 0,
            "load {load}, tick {tick}: {non_exempt} non-exempt allocations ({exempt} exempt)"
        );
    }
    exempt_total
}

/// R4 / SPEC §4 Subphase 2.5: a rules file with no callbacks gives zero
/// non-exempt allocations from tick 1 across many fresh loads.
#[test]
fn fresh_load_no_callbacks_zero_non_exempt_from_tick_one() {
    assert!(alloc_guard::is_installed());
    const LOADS: usize = 12;
    const TICKS: u64 = 2000;
    let max = on_sim_thread(|| {
        assert!(alloc_guard::is_installed());
        let dir = bundle_with_script("kp121_nocb", "-- no callbacks\n");
        let mut max = 0;
        for l in 0..LOADS {
            let mut sim = load_at(&dir, DEFAULT_SEED + l as u64);
            spawn_two(&mut sim);
            let exempt = run_split(&mut sim, l, TICKS, l as u64 + 1, false);
            assert!(exempt <= 4, "load {l}: {exempt} exempt allocations (> 4)");
            max = max.max(exempt);
        }
        max
    });
    println!("[kp121] no_callbacks: loads={LOADS} ticks={TICKS} max_exempt_per_load={max}");
}

/// R4 / SPEC §4 Subphase 2.5: the scoring Lua script, balls in play, flippers
/// firing: zero non-exempt allocations from tick 1.
#[test]
fn fresh_load_with_lua_script_zero_non_exempt_from_tick_one() {
    const LOADS: usize = 12;
    const TICKS: u64 = 3000;
    let max = on_sim_thread(|| {
        assert!(alloc_guard::is_installed());
        let dir = bundle();
        let mut max = 0;
        for l in 0..LOADS {
            let mut sim = load_at(&dir, DEFAULT_SEED + l as u64);
            spawn_two(&mut sim);
            let exempt = run_split(&mut sim, l, TICKS, l as u64 + 1, true);
            assert!(!sim.script_faulted(), "load {l}: script faulted");
            max = max.max(exempt);
        }
        max
    });
    println!("[kp121] lua_script: loads={LOADS} ticks={TICKS} max_exempt_per_load={max}");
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

/// R4 / SPEC §4 Subphase 2.5: Wasm backends are not exempt, so both the
/// exempt and non-exempt counts are zero on every tick from tick 1.
#[test]
fn fresh_load_with_wasm_rules_zero_allocations_from_tick_one() {
    const TICKS: u64 = 3000;
    on_sim_thread(|| {
        assert!(alloc_guard::is_installed());
        let dir = bundle_with_wasm("kp121_wasm", WASM_RULES);
        let mut sim = load_at(&dir, DEFAULT_SEED);
        spawn_two(&mut sim);
        let events = input_script(TICKS, 3);
        let mut out = Box::new(FrameStateSnapshot::default());
        let mut buf: [InputEvent; 8] = [button(1, CabinetInput::Tilt, false); 8];
        let mut i = 0;
        for tick in 1..=TICKS {
            let n = events_for(&events, &mut i, tick, &mut buf);
            let ((), allocs) = count_allocs(|| sim.step_1ms(tick, &buf[..n], &mut out));
            assert_eq!(allocs, 0, "wasm, tick {tick}: {allocs} allocations");
        }
        assert!(!sim.script_faulted());
    });
    println!("[kp121] wasm: loads=1 ticks={TICKS} max_exempt_per_load=0");
}

/// R4 / SPEC §4 Subphase 2.5: load on one thread, tick on a freshly spawned
/// thread each time (cold thread-local state): still zero non-exempt
/// allocations from tick 1.
#[test]
fn step_1ms_is_allocation_free_when_tick_changes_thread_state_cold() {
    const LOADS: usize = 8;
    const TICKS: u64 = 1500;
    let max = on_sim_thread(|| {
        let dir = bundle();
        let mut max = 0;
        for l in 0..LOADS {
            let mut sim = load_at(&dir, DEFAULT_SEED + l as u64);
            spawn_two(&mut sim);
            let exempt = on_sim_thread(move || {
                assert!(alloc_guard::is_installed());
                let e = run_split(&mut sim, l, TICKS, l as u64 + 1, true);
                assert!(!sim.script_faulted(), "load {l}: script faulted");
                e
            });
            max = max.max(exempt);
        }
        max
    });
    println!("[kp121] cold_thread: loads={LOADS} ticks={TICKS} max_exempt_per_load={max}");
}
