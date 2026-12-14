//! Size-proportional bulk charges (SPEC §3.4, REQ-WEB-006): every bulk
//! operator × every size source × sizes around the up-front threshold, in
//! straight-line code and in loops; instrumented fuel and kill point equal
//! native wasmtime's, including failing grows and trapping copies.

use super::harness::{Kind, Pair, wat};
use wasmtime::Val;

const BIG: u64 = 10_000_000;

/// (name, operands before the size, code after it).
const OPS: &[(&str, &str, &str)] = &[
    ("memory.fill", "i32.const 0 i32.const 7", "memory.fill"),
    ("memory.copy", "i32.const 0 i32.const 100", "memory.copy"),
    ("memory.init", "i32.const 0 i32.const 0", "memory.init $d"),
    ("table.fill", "i32.const 0 ref.null func", "table.fill $t"),
    ("table.copy", "i32.const 0 i32.const 1", "table.copy $t $t"),
    ("table.init", "i32.const 0 i32.const 0", "table.init $t $e"),
    ("memory.grow", "", "memory.grow drop"),
    ("table.grow", "ref.null func", "table.grow $t2 drop"),
];

fn module(size: u32, body: &str) -> Vec<u8> {
    let elems = "$f ".repeat(200);
    let data = "x".repeat(200);
    wat(&format!(
        r#"(module
  (memory (export "memory") 1 40)
  (table $t 300 300 funcref)
  (table $t2 1 1000 funcref)
  (global $gm (mut i32) (i32.const {size}))
  (global $gc i32 (i32.const {size}))
  (data $d "{data}")
  (elem $e func {elems})
  (func $f)
  (func (export "run") (param $p i32) (result i32) (local $l i32) (local $i i32)
    {body}
    i32.const 1)
)"#
    ))
}

/// Size sources: the code leaving the size on the stack, and code to run
/// first (outside any loop).
fn sources(n: u32) -> Vec<(&'static str, String, String)> {
    vec![
        ("const", String::new(), format!("i32.const {n}")),
        (
            "local",
            format!("i32.const {n} local.set $l"),
            "local.get $l".into(),
        ),
        ("tee", String::new(), format!("i32.const {n} local.tee $l")),
        ("param", String::new(), "local.get $p".into()),
        ("mut-global", String::new(), "global.get $gm".into()),
        ("const-global", String::new(), "global.get $gc".into()),
        (
            "load",
            format!("i32.const 1000 i32.const {n} i32.store"),
            "i32.const 1000 i32.load".into(),
        ),
        (
            "after-unchanged-loop",
            format!("i32.const {n} local.set $l loop end block end"),
            "local.get $l".into(),
        ),
        (
            "after-changing-loop",
            format!(
                "i32.const {n} local.set $l \
                 loop i32.const {n} local.set $l local.get $i i32.const 1 i32.add local.tee $i \
                 i32.const 2 i32.lt_u br_if 0 end i32.const 0 local.set $i"
            ),
            "local.get $l".into(),
        ),
        (
            // Cranelift keeps the header parameter of a local the loop never
            // reads when the lookup enters the cycle below the header (the
            // fuel check's join): unknown after the loop.
            "after-loop-with-if",
            format!(
                "i32.const {n} local.set $l \
                 loop local.get $p if nop end local.get $i i32.const 1 i32.add local.tee $i \
                 i32.const 2 i32.lt_u br_if 0 end i32.const 0 local.set $i"
            ),
            "local.get $l".into(),
        ),
        (
            // Read inside the loop: the header parameter is trivial at the
            // seal, so the constant is back after the loop.
            "read-in-loop",
            format!(
                "i32.const {n} local.set $l \
                 loop local.get $l drop local.get $p if nop end local.get $i i32.const 1 i32.add \
                 local.tee $i i32.const 2 i32.lt_u br_if 0 end i32.const 0 local.set $i"
            ),
            "local.get $l".into(),
        ),
        (
            // `table.copy` expands into element loops through lazy-table
            // diamonds: constants defined before it are lost.
            "after-table-copy",
            format!(
                "i32.const {n} local.set $l i32.const 0 i32.const 1 i32.const 2 table.copy $t $t"
            ),
            "local.get $l".into(),
        ),
        (
            "after-table-get",
            format!("i32.const {n} local.set $l i32.const 0 table.get $t drop"),
            "local.get $l".into(),
        ),
        (
            "if-merge-same",
            format!("i32.const {n} local.set $l local.get $p if nop else nop end"),
            "local.get $l".into(),
        ),
        (
            "if-merge-differs",
            format!("i32.const {n} local.set $l local.get $p if i32.const {n} local.set $l end"),
            "local.get $l".into(),
        ),
    ]
}

fn straight(op: &(&str, &str, &str), pre: &str, size: &str) -> String {
    format!("{pre}\n{} {size} {}", op.1, op.2)
}

/// The operation three times in a loop; the size is read inside the loop
/// body (a constant set before the loop is a header parameter there).
fn in_loop(op: &(&str, &str, &str), pre: &str, size: &str) -> String {
    format!(
        "{pre}\n i32.const 0 local.set $i\n loop $L\n {} {size} {}\n \
         local.get $i i32.const 1 i32.add local.tee $i i32.const 3 i32.lt_u br_if $L\n end",
        op.1, op.2
    )
}

fn check(op: &(&str, &str, &str), n: u32, src: &str, body: &str) {
    let what = format!("{} size {n} from {src}: {body}", op.0);
    let pair = Pair::new(&module(n, body));
    pair.assert_parity("run", &[Val::I32(n.cast_signed())], BIG, &what);
}

/// SPEC §3.4 / REQ-WEB-006: sizes 0, 1, 127, 128, 129 (and 31, 300) from
/// every source, straight-line.
#[test]
fn bulk_sizes_straight_req_web_006() {
    for op in OPS {
        for n in [0, 1, 31, 127, 128, 129, 300] {
            for (src, pre, size) in sources(n) {
                check(op, n, src, &straight(op, &pre, &size));
            }
        }
    }
}

/// SPEC §3.4 / REQ-WEB-006: the loop-header rule (a constant set before
/// the loop and read inside it is unknown there; one set inside the loop is
/// constant).
#[test]
fn bulk_sizes_in_loops_req_web_006() {
    for op in OPS {
        for n in [1, 128, 129] {
            for (src, pre, size) in sources(n) {
                check(op, n, src, &in_loop(op, &pre, &size));
            }
            let inner = format!("i32.const {n} local.set $l local.get $l");
            check(op, n, "set-in-loop", &in_loop(op, "", &inner));
        }
    }
}

/// A deferred 2 MiB fill after `memory.grow 31` exhausts the engine budget
/// on both sides.
#[test]
fn deferred_two_mib_fill_exhausts_req_web_006() {
    let body = "i32.const 31 memory.grow drop \
                i32.const 0 i32.const 0 i32.const 2097152 memory.fill";
    let pair = Pair::new(&module(0, body));
    pair.assert_at("run", &[Val::I32(0)], 100_000, "2 MiB fill");
    assert_eq!(
        pair.instrumented("run", &[Val::I32(0)], 100_000).kind,
        Kind::OutOfFuel
    );
    pair.assert_parity("run", &[Val::I32(0)], 4_000_000, "2 MiB fill");
}
