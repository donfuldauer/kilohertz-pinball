//! The exported start function (#172 KP-078; spike S4-4, SPEC §3.4): no
//! start section, nothing runs at instantiation, the export runs with
//! `start_fuel` (budget - 1, wasmtime's start-up charge), and fuel and depth
//! traps in it leave `why` readable.

use super::super::{Config, WHY_DEPTH, WHY_FUEL, instrument};
use super::harness::{global_i32, instantiate, native_engine, plain_engine, wat};
use wasmtime::{Instance, Module, Store};

/// A start function that counts to `n` in a loop and stores the count.
fn counting(n: u32) -> Vec<u8> {
    wat(&format!(
        r#"(module
          (global $g (export "g") (mut i32) (i32.const 0))
          (func $s (local i32)
            loop local.get 0 i32.const 1 i32.add local.tee 0 i32.const {n} i32.lt_u br_if 0 end
            local.get 0 global.set $g)
          (start $s)
          (func (export "run") (result i32) global.get $g))"#
    ))
}

/// The smallest budget with which native wasmtime instantiates the module
/// (runs its start function).
fn native_min_start_budget(bin: &[u8]) -> u64 {
    let module = Module::new(native_engine(), bin).expect("compile");
    let ok = |budget: u64| {
        let mut store = Store::new(native_engine(), ());
        store.set_fuel(budget).expect("fuel");
        Instance::new(&mut store, &module, &[]).is_ok()
    };
    let (mut lo, mut hi) = (0u64, 1_000_000u64);
    assert!(ok(hi));
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if ok(mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    hi
}

/// Instantiates the instrumented module for `budget` and calls its start
/// export: `Ok(g)` or `Err(why)`; nothing runs before the call.
fn instrumented_start(bin: &[u8], budget: u64) -> Result<i32, i32> {
    let inst = instrument(bin, &Config::engine(budget)).expect("instrument");
    let (mut store, instance) = instantiate(&inst, plain_engine());
    assert_eq!(global_i32(&mut store, &instance, "g"), 0, "nothing ran yet");
    let start = inst.names.start.as_deref().expect("start export");
    let f = instance
        .get_typed_func::<(), ()>(&mut store, start)
        .expect("start");
    match f.call(&mut store, ()) {
        Ok(()) => Ok(global_i32(&mut store, &instance, "g")),
        Err(_) => Err(global_i32(&mut store, &instance, &inst.names.why)),
    }
}

/// S4-4: with `start_fuel = budget - 1` the start export has the kill
/// point of the native start function under `pin_script`'s loader, which
/// gives the store `budget + init_fuel` (the start-up code's own charges,
/// `prescan::Usage::init_fuel`): it completes at exactly the smallest such
/// budget and runs out of fuel (why = 1, readable) one below.
#[test]
fn start_export_kill_point_matches_native_req_web_006() {
    for n in [1, 10, 300] {
        let bin = counting(n);
        let init_fuel = super::super::super::check_limits(&bin)
            .expect("pre-scan")
            .init_fuel;
        assert_eq!(init_fuel, 1, "start-up exit charge");
        // Smallest store fuel natively, less what the loader adds back.
        let m = native_min_start_budget(&bin) - init_fuel;
        let g = i32::try_from(n).expect("small");
        assert_eq!(instrumented_start(&bin, m), Ok(g), "n {n}");
        assert_eq!(instrumented_start(&bin, m - 1), Err(WHY_FUEL), "n {n}");
        assert_eq!(instrumented_start(&bin, m + 5), Ok(g), "n {n}");
    }
}

/// S4-4: a depth trap in the start function leaves why = 2 readable.
#[test]
fn start_depth_trap_leaves_why_req_web_006() {
    let bin = wat(r#"(module
      (global $g (export "g") (mut i32) (i32.const 0))
      (func $r (global.set $g (i32.add (global.get $g) (i32.const 1))) (call $r))
      (func $s (call $r))
      (start $s))"#);
    let inst = instrument(&bin, &Config::engine(1_000_000_000)).expect("instrument");
    let (mut store, instance) = instantiate(&inst, plain_engine());
    let start = inst.names.start.as_deref().expect("start");
    let f = instance
        .get_typed_func::<(), ()>(&mut store, start)
        .expect("start");
    assert!(f.call(&mut store, ()).is_err());
    assert_eq!(
        global_i32(&mut store, &instance, &inst.names.why),
        WHY_DEPTH
    );
    // $r weighs 16 * 2 + 64 = 96; $s 16 * 0 + 64 = 64 (empty stack after
    // its call): the calls that completed their prologue.
    let calls = global_i32(&mut store, &instance, "g");
    assert_eq!(inst.frame_weights, vec![96, 64]);
    assert_eq!(calls, (262_144 - 64) / 96);
}

/// No start section: `Names::start` is `None` and nothing extra is
/// exported.
#[test]
fn no_start_section_no_export() {
    let bin = wat(r#"(module (func (export "run")))"#);
    let inst = instrument(&bin, &Config::engine(10)).expect("instrument");
    assert_eq!(inst.names.start, None);
    let exports: Vec<String> = wasmparser::Parser::new(0)
        .parse_all(&inst.bytes)
        .filter_map(|p| match p.expect("parse") {
            wasmparser::Payload::ExportSection(r) => Some(
                r.into_iter()
                    .map(|e| e.expect("e").name.to_owned())
                    .collect::<Vec<_>>(),
            ),
            _ => None,
        })
        .flatten()
        .collect();
    assert!(!exports.iter().any(|e| e.contains("start")), "{exports:?}");
}
