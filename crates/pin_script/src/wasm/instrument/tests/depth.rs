//! The weighted call-depth counter (#172 KP-078; SPEC §3.4 instrumented-
//! module rule, REQ-WEB-006, spike S4-3): weights, the limit on the spike's
//! recursion shape, the counter back to 0 on every exit path, the reset in
//! `begin`, and that the counter costs no fuel.

use super::super::{Config, DEPTH_LIMIT_BYTES, Instrumented, WHY_DEPTH, WHY_FUEL, instrument};
use super::harness::{Pair, global_i32, instantiate, plain_engine, wat};
use std::fmt::Write as _;
use wasmtime::{Caller, Linker, Store, Val};

/// The spike's recursion shape: `on_switch_edge(n, _)` recurses `n` deep
/// through `$r (param i32) (local i32 x L)`; each frame keeps `L` loaded
/// locals live across the call.
pub(super) fn recursion_module(locals: u32) -> Vec<u8> {
    let mut body = String::new();
    for i in 1..=locals {
        let _ = write!(
            body,
            "(local.set {i} (i32.load offset={} (i32.const 0)))",
            (i % 8000) * 4
        );
    }
    body.push_str("(if (local.get 0) (then (call $r (i32.sub (local.get 0) (i32.const 1)))))");
    let mut sum = "(local.get 0)".to_owned();
    for i in 1..=locals {
        sum = format!("(i32.add {sum} (local.get {i}))");
    }
    let _ = write!(body, "(global.set $g {sum})");
    let decl = if locals > 0 {
        format!("(local {})", "i32 ".repeat(locals as usize))
    } else {
        String::new()
    };
    wat(&format!(
        r#"(module (memory (export "memory") 1) (global $g (mut i32) (i32.const 0))
  (func $r (param i32) {decl} {body})
  (func (export "on_init")) (func (export "on_tick"))
  (func (export "on_switch_edge") (param i32 i32) (call $r (local.get 0))))"#
    ))
}

/// Runs `on_switch_edge(n, 0)` after `begin(10^8)`: `Ok(())` or `Err(why)`.
fn recurse(inst: &Instrumented, n: i32) -> Result<(), i32> {
    let (mut store, instance) = instantiate(inst, plain_engine());
    let begin = instance
        .get_typed_func::<f64, ()>(&mut store, &inst.names.begin)
        .expect("begin");
    begin.call(&mut store, 1e8).expect("begin");
    let f = instance
        .get_typed_func::<(i32, i32), ()>(&mut store, "on_switch_edge")
        .expect("on_switch_edge");
    match f.call(&mut store, (n, 0)) {
        Ok(()) => {
            assert_eq!(global_i32(&mut store, &instance, &inst.names.depth), 0);
            Ok(())
        }
        Err(_) => Err(global_i32(&mut store, &instance, &inst.names.why)),
    }
}

/// Largest `n` that completes (bisection over `0..=u16::MAX`).
fn max_ok_depth(inst: &Instrumented) -> i32 {
    let (mut lo, mut hi) = (0i32, i32::from(u16::MAX));
    assert_eq!(recurse(inst, lo), Ok(()));
    if recurse(inst, hi).is_ok() {
        return hi;
    }
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if recurse(inst, mid).is_ok() {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    assert_eq!(recurse(inst, hi), Err(WHY_DEPTH), "the kill is the counter");
    lo
}

/// SPEC §3.4 / S4-3 acceptance numbers: the largest recursion depth that
/// completes is 2 338 / 711 / 229 / 78 / 15 for 0 / 16 / 64 / 200 / 1 000
/// live locals, on any engine (the counter decides, not the stack).
#[test]
fn recursion_limit_matches_spike_req_web_006() {
    for (locals, expected) in [(0, 2338), (16, 711), (64, 229), (200, 78), (1000, 15)] {
        let bin = recursion_module(locals);
        let inst = instrument(&bin, &Config::engine(100_000_000)).expect("instrument");
        assert_eq!(max_ok_depth(&inst), expected, "{locals} live locals");
    }
}

/// S4-3: weights are `16 * (params + locals + max operand stack) + 64`,
/// imports excluded, in function-index order.
#[test]
fn frame_weights_formula_req_web_006() {
    let inst = instrument(&recursion_module(16), &Config::engine(1000)).expect("instrument");
    // $r: 1 param + 16 locals, stack peak 2; two empty callbacks; the
    // callback: 2 params, peak 1.
    assert_eq!(
        inst.frame_weights,
        vec![16 * (17 + 2) + 64, 64, 64, 16 * 3 + 64]
    );
    let bin = wat(r#"(module
      (import "pinball" "random" (func $random (result i32)))
      (func (export "f") (param i64 f32) (result i32) (local i32 i32 f64)
        i32.const 1 i32.const 2 i32.const 3 i32.add i32.add))"#);
    let inst = instrument(&bin, &Config::engine(1000)).expect("instrument");
    assert_eq!(inst.frame_weights, vec![16 * (2 + 3 + 3) + 64]);
}

/// `with_depth_limit` moves the limit: the recursion fits exactly
/// `(limit - callback) / weight - 1` frames deep.
#[test]
fn depth_limit_is_configurable_req_web_006() {
    assert_eq!(Config::engine(1).depth_limit, DEPTH_LIMIT_BYTES);
    assert_eq!(DEPTH_LIMIT_BYTES, 256 * 1024);
    let bin = recursion_module(0);
    for limit in [112 * 2, 112 * 2 + 111, 112 * 10, 5000] {
        let cfg = Config::engine(100_000_000).with_depth_limit(limit);
        assert_eq!(cfg.depth_limit, limit);
        let inst = instrument(&bin, &cfg).expect("instrument");
        let fits = i32::try_from(limit / 112).expect("small") - 2;
        assert_eq!(max_ok_depth(&inst), fits, "limit {limit}");
    }
    // A limit below the callback's own weight kills the callback itself.
    let cfg = Config::engine(100_000_000).with_depth_limit(100);
    let inst = instrument(&bin, &cfg).expect("instrument");
    assert_eq!(recurse(&inst, 0), Err(WHY_DEPTH));
    // Limits beyond `i32::MAX` act as `i32::MAX` (no wrap-around).
    let cfg = Config::engine(100_000_000).with_depth_limit(u32::MAX);
    let inst = instrument(&bin, &cfg).expect("instrument");
    assert_eq!(recurse(&inst, 1000), Ok(()));
}

/// A module whose callee leaves through every exit form; `probe` reports
/// the depth global from the host.
const EXITS: &str = r#"(module
  (import "pinball" "probe" (func $probe))
  (func $callee (param $how i32) (result i32)
    call $probe
    block $out (result i32)
      loop $l
        local.get $how
        i32.const 1
        i32.eq
        if
          i32.const 11
          return
        end
        local.get $how
        i32.const 2
        i32.eq
        if
          i32.const 22
          br 3
        end
        local.get $how
        i32.const 3
        i32.eq
        if
          i32.const 33
          i32.const 1
          br_if 3
          drop
        end
        local.get $how
        i32.const 4
        i32.eq
        if
          i32.const 44
          local.get $how
          br_table 2 2 2 2 3 3
        end
        local.get $how
        i32.const 5
        i32.eq
        if
          i32.const 55
          br $out
        end
      end
      i32.const 66
    end)
  (func (export "run") (param $how i32) (result i32)
    call $probe
    local.get $how
    call $callee
    call $probe)
  (func (export "many") (param $how i32) (param $n i32)
    loop $l
      local.get $how
      call $callee
      drop
      local.get $n
      i32.const 1
      i32.sub
      local.tee $n
      br_if $l
    end))"#;

fn probe_linker(depth_name: String) -> Linker<Vec<i32>> {
    let mut l = Linker::new(plain_engine());
    l.func_wrap("pinball", "probe", move |mut c: Caller<'_, Vec<i32>>| {
        let v = c
            .get_export(&depth_name)
            .and_then(|e| e.into_global())
            .and_then(|g| g.get(&mut c).i32())
            .unwrap_or(-1);
        c.data_mut().push(v);
    })
    .expect("probe");
    l
}

/// SPEC §3.4: the counter goes back to its value before the call on every
/// exit path (fallthrough, `return`, `br` / `br_if` / `br_table` to the
/// function label from inside loops and ifs, `br` to an inner block).
#[test]
fn counter_restored_on_every_exit_path_req_web_006() {
    let inst = instrument(&wat(EXITS), &Config::engine(10_000_000)).expect("instrument");
    let (w_callee, w_run) = (inst.frame_weights[0], inst.frame_weights[1]);
    let w_callee = i32::try_from(w_callee).expect("small");
    let w_run = i32::try_from(w_run).expect("small");
    let module = wasmtime::Module::new(plain_engine(), &inst.bytes).expect("compile");
    for (how, result) in [(0, 66), (1, 11), (2, 22), (3, 33), (4, 44), (5, 55)] {
        let mut store = Store::new(plain_engine(), Vec::new());
        let instance = probe_linker(inst.names.depth.clone())
            .instantiate(&mut store, &module)
            .expect("instantiate");
        let begin = instance
            .get_typed_func::<f64, ()>(&mut store, &inst.names.begin)
            .expect("begin");
        begin.call(&mut store, 1e7).expect("begin");
        let run = instance
            .get_typed_func::<i32, i32>(&mut store, "run")
            .expect("run");
        assert_eq!(run.call(&mut store, how).expect("run"), result, "how {how}");
        assert_eq!(
            store.data().as_slice(),
            &[w_run, w_run + w_callee, w_run],
            "how {how}"
        );
        let depth = instance
            .get_global(&mut store, &inst.names.depth)
            .and_then(|g| g.get(&mut store).i32());
        assert_eq!(depth, Some(0), "how {how}");
        // 20 000 calls would trip the limit if any exit leaked its weight.
        let many = instance
            .get_typed_func::<(i32, i32), ()>(&mut store, "many")
            .expect("many");
        many.call(&mut store, (how, 20_000)).expect("many");
        let depth = instance
            .get_global(&mut store, &inst.names.depth)
            .and_then(|g| g.get(&mut store).i32());
        assert_eq!(depth, Some(0), "how {how}");
    }
    assert!(20_000 * i64::from(w_callee) > i64::from(DEPTH_LIMIT_BYTES));
}

/// A trap leaves the counter dirty; `begin` resets it and `why`.
#[test]
fn begin_resets_depth_and_why_req_web_006() {
    let bin = recursion_module(0);
    let inst = instrument(&bin, &Config::engine(100_000_000)).expect("instrument");
    let (mut store, instance) = instantiate(&inst, plain_engine());
    let begin = instance
        .get_typed_func::<f64, ()>(&mut store, &inst.names.begin)
        .expect("begin");
    let f = instance
        .get_typed_func::<(i32, i32), ()>(&mut store, "on_switch_edge")
        .expect("on_switch_edge");
    begin.call(&mut store, 1e8).expect("begin");
    assert!(f.call(&mut store, (100_000, 0)).is_err());
    assert_eq!(
        global_i32(&mut store, &instance, &inst.names.why),
        WHY_DEPTH
    );
    let dirty = global_i32(&mut store, &instance, &inst.names.depth);
    assert!(dirty > i32::try_from(DEPTH_LIMIT_BYTES).expect("fits"));
    begin.call(&mut store, 1e8).expect("begin");
    assert_eq!(global_i32(&mut store, &instance, &inst.names.depth), 0);
    assert_eq!(global_i32(&mut store, &instance, &inst.names.why), 0);
    f.call(&mut store, (10, 0)).expect("fits after the reset");
    // A fuel trap mid-recursion leaves `why` = fuel, then resets too.
    begin.call(&mut store, 50.0).expect("begin");
    assert!(f.call(&mut store, (1000, 0)).is_err());
    assert_eq!(global_i32(&mut store, &instance, &inst.names.why), WHY_FUEL);
    assert!(global_i32(&mut store, &instance, &inst.names.depth) > 0);
    begin.call(&mut store, 1e8).expect("begin");
    assert_eq!(global_i32(&mut store, &instance, &inst.names.depth), 0);
}

/// REQ-WEB-006: the depth code costs no fuel: deep (but legal) recursion
/// uses exactly native wasmtime's fuel and dies at the same fuel kill point.
#[test]
fn depth_code_is_uncharged_req_web_006() {
    for locals in [0, 3] {
        let pair = Pair::new(&recursion_module(locals));
        for n in [0, 1, 7, 200] {
            pair.assert_parity(
                "on_switch_edge",
                &[Val::I32(n), Val::I32(0)],
                100_000,
                "recursion",
            );
        }
    }
    let pair = Pair::new(&wat(&EXITS.replace(
        r#"(import "pinball" "probe" (func $probe))"#,
        r#"(import "pinball" "random" (func $r0 (result i32)))
           (func $probe (drop (call $r0)))"#,
    )));
    for how in 0..6 {
        pair.assert_parity("run", &[Val::I32(how)], 100_000, "exits");
    }
}
