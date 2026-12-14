//! Flush and check placement over control flow, calls, host charges,
//! traps and unreachable code (SPEC §3.4, REQ-WEB-006): every case must
//! match native wasmtime's fuel and kill point exactly.

use super::harness::{Kind, Pair, wat};
use wasmtime::Val;

const BIG: u64 = 1_000_000;

fn module(body: &str) -> Vec<u8> {
    wat(&format!(
        r#"(module
  (import "pinball" "random" (func $random (result i32)))
  (import "pinball" "charge" (func $charge (param i32)))
  (type $t1 (func (param i32) (result i32)))
  (memory (export "memory") 1 2)
  (table $tab 4 funcref)
  (global $g (mut i32) (i32.const 0))
  (elem (table $tab) (i32.const 0) func $leaf $leaf2)
  (func $leaf (param i32) (result i32) local.get 0 i32.const 1 i32.add)
  (func $leaf2 (param i32) (result i32) local.get 0 if (result i32) i32.const 2 else i32.const 3 end)
  (func $multi (param i32) (result i32 i64)
    local.get 0
    i64.const 9
    local.get 0
    br_if 0
    drop drop
    i32.const 1
    i64.const 2)
  {body}
)"#
    ))
}

fn parity(name: &str, body: &str, args: &[Val]) {
    let pair = Pair::new(&module(body));
    pair.assert_parity("run", args, BIG, name);
}

/// REQ-WEB-006: straight-line code, function entry and exit.
#[test]
fn straight_line_req_web_006() {
    parity(
        "straight",
        r#"(func (export "run") (result i32)
             i32.const 1 i32.const 2 i32.add i32.const 3 i32.mul nop drop
             i32.const 4)"#,
        &[],
    );
    parity("empty", r#"(func (export "run"))"#, &[]);
}

/// REQ-WEB-006: if/else with both arms, an if without else, nested.
#[test]
fn if_else_req_web_006() {
    for arg in [0, 1] {
        parity(
            "if-else",
            r#"(func (export "run") (param i32) (result i32)
                 local.get 0
                 if (result i32) i32.const 1 i32.const 2 i32.add
                 else i32.const 5 end
                 local.get 0 if i32.const 7 global.set $g end
                 local.get 0 i32.eqz if (result i32)
                   local.get 0 if (result i32) i32.const 1 else i32.const 2 end
                 else i32.const 9 end
                 i32.add)"#,
            &[Val::I32(arg)],
        );
    }
}

/// REQ-WEB-006: nested block/loop with br, br_if and br_table, counted
/// loops calling the host.
#[test]
fn branches_and_loops_req_web_006() {
    parity(
        "loop-br_if",
        r#"(func (export "run") (param i32) (result i32) (local i32)
             loop $l
               call $random drop
               local.get 1 i32.const 1 i32.add local.tee 1
               local.get 0 i32.lt_u br_if $l
             end
             local.get 1)"#,
        &[Val::I32(37)],
    );
    parity(
        "nested",
        r#"(func (export "run") (param i32) (result i32) (local i32 i32)
             block $out
               loop $outer
                 block $skip
                   local.get 1 i32.const 3 i32.rem_u
                   br_table $skip $skip $out $skip
                 end
                 block $b
                   loop $inner
                     local.get 2 i32.const 1 i32.add local.tee 2
                     i32.const 4 i32.rem_u i32.eqz br_if $b
                     br $inner
                   end
                 end
                 local.get 1 i32.const 1 i32.add local.tee 1
                 local.get 0 i32.lt_u br_if $outer
               end
             end
             local.get 2)"#,
        &[Val::I32(10)],
    );
    parity(
        "br-to-function-label",
        r#"(func (export "run") (param i32) (result i32)
             i32.const 5
             local.get 0
             br_if 0
             drop
             i32.const 6)"#,
        &[Val::I32(1)],
    );
    parity(
        "br_table-function-label",
        r#"(func (export "run") (param i32) (result i32)
             block (result i32)
               i32.const 11
               local.get 0
               br_table 0 1 0
             end
             i32.const 1 i32.add)"#,
        &[Val::I32(1)],
    );
}

/// REQ-WEB-006: direct, indirect, multi-value and host calls (the host
/// charge goes through the exported fuel global).
#[test]
fn calls_req_web_006() {
    for (i, arg) in [0, 1, 5].into_iter().enumerate() {
        parity(
            &format!("calls {i}"),
            r#"(func (export "run") (param i32) (result i32)
                 local.get 0 call $leaf
                 local.get 0
                 local.get 0 i32.const 1 i32.and call_indirect $tab (type $t1)
                 i32.add
                 local.get 0 call $multi drop i32.add
                 local.get 0 call $charge
                 call $random i32.add)"#,
            &[Val::I32(arg)],
        );
    }
    // A host charge that overdraws: the next check kills the callback.
    parity(
        "overdraw",
        r#"(func (export "run")
             i32.const 50 call $charge
             i32.const 1000000 call $charge
             call $random drop)"#,
        &[],
    );
    // call_indirect traps (bad signature, out of range, null).
    for i in [1, 2, 3, 9] {
        parity(
            &format!("indirect trap {i}"),
            &format!(
                r#"(func (export "run") (result i32)
                     i32.const 4 call $random drop
                     i32.const {i} call_indirect $tab (type $t1))"#
            ),
            &[],
        );
    }
}

/// REQ-WEB-006: multi-value function results through the wrapper block,
/// with early return.
#[test]
fn multi_value_and_return_req_web_006() {
    parity(
        "multi",
        r#"(func (export "run") (param i32) (result i32 i64)
             local.get 0 call $multi)"#,
        &[Val::I32(0)],
    );
    parity(
        "multi-early",
        r#"(func (export "run") (param i32) (result i32 i64)
             local.get 0 call $multi)"#,
        &[Val::I32(1)],
    );
    parity(
        "return",
        r#"(func (export "run") (param i32) (result i32)
             local.get 0 if i32.const 3 return end
             call $random drop
             i32.const 4 return
             i32.const 1 drop)"#,
        &[Val::I32(1)],
    );
}

/// SPEC §3.4: code after `br`, `return` and `unreachable` is not charged
/// (and the block end after it is reachable only through branches).
#[test]
fn unreachable_code_not_charged_req_web_006() {
    parity(
        "after-br",
        r#"(func (export "run") (result i32)
             block
               br 0
               i32.const 1 i32.const 2 i32.add drop
               loop br 0 end
             end
             i32.const 7)"#,
        &[],
    );
    parity(
        "after-unreachable",
        r#"(func (export "run") (param i32) (result i32)
             local.get 0
             if
               unreachable
               i32.const 1 drop
             end
             i32.const 8)"#,
        &[Val::I32(0)],
    );
    parity(
        "unreachable-trap",
        r#"(func (export "run") (param i32) (result i32)
             local.get 0
             if
               call $random drop
               unreachable
             end
             i32.const 8)"#,
        &[Val::I32(1)],
    );
    parity(
        "dead-else",
        r#"(func (export "run") (param i32) (result i32)
             local.get 0
             if (result i32) i32.const 9 return
             else i32.const 2 end)"#,
        &[Val::I32(1)],
    );
    // A statically out-of-bounds access (offset above the 2-page maximum)
    // traps unconditionally: the rest of the block is unreachable.
    parity(
        "static-oob",
        r#"(func (export "run") (param i32) (result i32)
             local.get 0
             if
               call $random drop
               i32.const 0 i32.load offset=200000 drop
               i32.const 5 global.set $g
             end
             i32.const 3)"#,
        &[Val::I32(1)],
    );
}

/// The kill point of an endless loop calling the host: the number of host
/// calls before the fuel trap is identical.
#[test]
fn endless_loop_kill_point_req_web_006() {
    let pair = Pair::new(&module(
        r#"(func (export "run")
             loop call $random drop br 0 end)"#,
    ));
    for b in [1, 2, 10, 11, 12, 100, 1_000, 100_000] {
        pair.assert_at("run", &[], b, "endless");
        assert_eq!(pair.native("run", &[], b).kind, Kind::OutOfFuel);
    }
    // Two fuel per iteration (call, br) after the entry charge of 1: the
    // call of iteration 50 000 still runs (no check before a call), its
    // `br` overdraws and the next header check kills it.
    let o = pair.instrumented("run", &[], 100_000);
    assert_eq!(o.kind, Kind::OutOfFuel);
    assert_eq!(o.host_calls, 50_000);
}

/// Dynamic traps (division by zero, out-of-bounds memory) leave the fuel
/// global at wasmtime's last stored value.
#[test]
fn dynamic_traps_req_web_006() {
    parity(
        "div0",
        r#"(func (export "run") (param i32) (result i32)
             call $random drop
             i32.const 1 i32.const 2 i32.add drop
             i32.const 1 local.get 0 i32.div_u)"#,
        &[Val::I32(0)],
    );
    parity(
        "oob",
        r#"(func (export "run") (param i32) (result i32)
             loop i32.const 1 drop end
             local.get 0 i32.load)"#,
        &[Val::I32(200_000)],
    );
}

/// The start function runs instrumented from `start_fuel` (S4-4: exported,
/// called by the host after instantiation).
#[test]
fn start_function_req_web_006() {
    let bin = wat(r#"(module
             (global $g (export "g") (mut i32) (i32.const 0))
             (func $s (local i32)
               loop local.get 0 i32.const 1 i32.add local.tee 0 i32.const 10 i32.lt_u br_if 0 end
               local.get 0 global.set $g)
             (start $s)
             (func (export "run") (result i32) global.get $g))"#);
    let pair = Pair::new(&bin);
    pair.assert_parity("run", &[], BIG, "start");
    // Out of fuel during start: instantiation runs nothing; the start
    // export traps and leaves why = 1 readable.
    let tiny =
        super::super::instrument(&bin, &super::super::Config::engine(5)).expect("instrument");
    let engine = super::harness::plain_engine();
    let module = wasmtime::Module::new(engine, &tiny.bytes).expect("compile");
    let mut store = wasmtime::Store::new(engine, ());
    let instance = wasmtime::Instance::new(&mut store, &module, &[]).expect("instantiate");
    let start = tiny.names.start.as_deref().expect("start export");
    let f = instance
        .get_typed_func::<(), ()>(&mut store, start)
        .expect("start");
    assert!(f.call(&mut store, ()).is_err());
    let why = instance
        .get_global(&mut store, &tiny.names.why)
        .expect("why")
        .get(&mut store)
        .i32();
    assert_eq!(why, Some(super::super::WHY_FUEL));
}
