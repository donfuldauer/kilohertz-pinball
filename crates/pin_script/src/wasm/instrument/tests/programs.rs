//! Property test over random structured programs (SPEC §3.4,
//! REQ-WEB-006): nested blocks, loops, ifs, every branch form, calls, host
//! charges, every bulk operator with sizes from constants, locals (set
//! before, inside and around loops), globals and loads, early returns,
//! static and dynamic traps, and unreachable code after branches. For each,
//! the instrumented module's outcome, fuel and kill point equal native
//! wasmtime's under a bounded budget (non-terminating programs exhaust at
//! the same point).
//!
//! wasm-smith needs an `arbitrary::Unstructured`, and `arbitrary` is not a
//! dev-dependency of this crate (see DECISIONS "#171 KP-077 — Random
//! modules for the differential property test"), so the programs come from
//! this generator, driven by proptest bytes.

use super::harness::{Pair, wat};
use proptest::prelude::*;
use wasmtime::Val;

/// Reads choices from the proptest bytes (zeros once they run out).
struct Src<'a> {
    bytes: &'a [u8],
    pos: usize,
    /// Statements left (bounds the program size).
    budget: u32,
}

impl Src<'_> {
    fn next(&mut self) -> u8 {
        let b = self.bytes.get(self.pos).copied().unwrap_or(0);
        self.pos += 1;
        b
    }

    fn pick<'s>(&mut self, items: &[&'s str]) -> &'s str {
        items[usize::from(self.next()) % items.len()]
    }
}

const CONSTS: &[&str] = &[
    "0", "1", "2", "5", "31", "100", "127", "128", "129", "200", "1000", "70000", "-1",
];
const LOCALS: &[&str] = &["$a", "$b", "$c", "$d", "$p"];

fn expr(s: &mut Src<'_>, depth: u32, out: &mut String) {
    let choice = if depth > 3 {
        s.next() % 3
    } else {
        s.next() % 12
    };
    match choice {
        0 => {
            let k = s.pick(CONSTS);
            out.push_str(&format!(" i32.const {k}"));
        }
        1 => {
            let l = s.pick(LOCALS);
            out.push_str(&format!(" local.get {l}"));
        }
        2 => {
            let g = s.pick(&["$gm", "$gc", "$gbig"]);
            out.push_str(&format!(" global.get {g}"));
        }
        3 => {
            expr(s, depth + 1, out);
            expr(s, depth + 1, out);
            let op = s.pick(&["i32.add", "i32.sub", "i32.and", "i32.rem_u"]);
            out.push_str(&format!(" {op}"));
        }
        4 => {
            expr(s, depth + 1, out);
            out.push_str(" i32.const 255 i32.and i32.load");
        }
        5 => out.push_str(" memory.size"),
        6 => out.push_str(" call $random"),
        7 => {
            expr(s, depth + 1, out);
            expr(s, depth + 1, out);
            expr(s, depth + 1, out);
            out.push_str(" select");
        }
        8 => {
            expr(s, depth + 1, out);
            let l = s.pick(LOCALS);
            out.push_str(&format!(" local.tee {l}"));
        }
        9 => {
            expr(s, depth + 1, out);
            out.push_str(" call $leaf");
        }
        10 => {
            expr(s, depth + 1, out);
            out.push_str(" i32.const 127 i32.and table.get $big ref.is_null");
        }
        _ => {
            expr(s, depth + 1, out);
            out.push_str(" call $random i32.const 1 i32.and call_indirect $tab (type $t1)");
        }
    }
}

/// A bulk size: a constant, a local, or any expression.
fn size(s: &mut Src<'_>, out: &mut String) {
    match s.next() % 3 {
        0 => {
            let k = s.pick(CONSTS);
            out.push_str(&format!(" i32.const {k}"));
        }
        1 => {
            let l = s.pick(LOCALS);
            out.push_str(&format!(" local.get {l}"));
        }
        _ => expr(s, 2, out),
    }
}

fn stmts(s: &mut Src<'_>, nest: u32, out: &mut String) {
    let n = s.next() % 5;
    for _ in 0..n {
        stmt(s, nest, out);
    }
}

fn bulk_stmt(s: &mut Src<'_>, which: u8, out: &mut String) {
    let (pre, post) = match which {
        0 => ("", " memory.fill"),
        1 => (" i32.const 10 i32.const 300", " memory.copy"),
        2 => (" i32.const 0 i32.const 1", " memory.init $data"),
        3 => (" i32.const 0 ref.null func", " table.fill $big"),
        4 => (" i32.const 0 i32.const 2", " table.copy $big $big"),
        5 => (" i32.const 0 i32.const 0", " table.init $big $elems"),
        6 => ("", " memory.grow drop"),
        _ => (" ref.null func", " table.grow $big drop"),
    };
    if which == 0 {
        expr(s, 2, out);
        out.push_str(" i32.const 255 i32.and i32.const 9");
    } else {
        out.push_str(pre);
    }
    size(s, out);
    out.push_str(post);
    out.push('\n');
}

fn stmt(s: &mut Src<'_>, nest: u32, out: &mut String) {
    if s.budget == 0 {
        return;
    }
    s.budget -= 1;
    let kind = if nest > 4 {
        s.next() % 12
    } else {
        s.next() % 25
    };
    match kind {
        0 | 1 => {
            expr(s, 0, out);
            let l = s.pick(LOCALS);
            out.push_str(&format!(" local.set {l}\n"));
        }
        2..=9 => bulk_stmt(s, kind - 2, out),
        10 => {
            expr(s, 0, out);
            out.push_str(" global.set $gm\n");
        }
        11 => {
            out.push_str(" i32.const 0");
            expr(s, 0, out);
            out.push_str(" i32.store offset=4\n");
        }
        12 | 13 => {
            out.push_str(" block\n");
            stmts(s, nest + 1, out);
            out.push_str(" end\n");
        }
        14 | 15 => {
            out.push_str(" loop\n");
            stmts(s, nest + 1, out);
            if s.next().is_multiple_of(2) {
                // Counted: modifies $c inside the loop.
                out.push_str(
                    " local.get $c i32.const 1 i32.add local.tee $c i32.const 7 i32.and br_if 0\n",
                );
            } else {
                expr(s, 1, out);
                out.push_str(" i32.const 3 i32.and br_if 0\n");
            }
            out.push_str(" end\n");
        }
        16 | 17 => {
            expr(s, 0, out);
            out.push_str(" if\n");
            stmts(s, nest + 1, out);
            if s.next().is_multiple_of(2) {
                out.push_str(" else\n");
                stmts(s, nest + 1, out);
            }
            out.push_str(" end\n");
        }
        18 => {
            expr(s, 0, out);
            let d = u32::from(s.next()) % (nest + 1);
            out.push_str(&format!(" br_if {d}\n"));
        }
        19 => {
            let d = u32::from(s.next()) % (nest + 1);
            out.push_str(&format!(" br {d}\n"));
        }
        20 => {
            expr(s, 0, out);
            let a = u32::from(s.next()) % (nest + 1);
            let b = u32::from(s.next()) % (nest + 1);
            out.push_str(&format!(" br_table {a} {b} {a}\n"));
        }
        21 => {
            out.push_str(match s.next() % 4 {
                0 => " return\n",
                1 => " unreachable\n",
                2 => " i32.const 0 i32.load offset=300000 drop\n",
                _ => " i32.const 5 call $charge\n",
            });
        }
        22 => out.push_str(" call $random drop\n"),
        23 => {
            out.push_str(" i32.const 3 ref.func $leaf2 table.set $big\n");
        }
        _ => out.push_str(" nop\n"),
    }
}

/// A module with one exported `run (param $p i32)` built from `bytes`, as
/// WAT.
fn program(bytes: &[u8]) -> String {
    let mut s = Src {
        bytes,
        pos: 0,
        budget: 60,
    };
    let mut body = String::new();
    while s.pos < bytes.len() && s.budget > 0 {
        stmt(&mut s, 0, &mut body);
    }
    format!(
        r#"(module
  (import "pinball" "random" (func $random (result i32)))
  (import "pinball" "charge" (func $charge (param i32)))
  (type $t1 (func (param i32) (result i32)))
  (memory (export "memory") 1 3)
  (table $tab 2 funcref)
  (table $big 150 400 funcref)
  (global $gm (export "gm") (mut i32) (i32.const 5))
  (global $gc i32 (i32.const 100))
  (global $gbig i32 (i32.const 300))
  (data $data "hello, world: some bytes to copy")
  (elem $elems func $leaf $leaf $leaf $leaf)
  (elem (table $tab) (i32.const 0) func $leaf $leaf2)
  (func $leaf (param i32) (result i32) local.get 0 i32.const 1 i32.add)
  (func $leaf2 (param i32) (result i32) local.get 0 i32.const 3 i32.and)
  (func (export "run") (param $p i32)
    (local $a i32) (local $b i32) (local $c i32) (local $x i64) (local $d i32)
{body}
  )
)"#
    )
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, failure_persistence: None, ..ProptestConfig::default() })]

    /// REQ-WEB-006: random programs use the same fuel and die at the same
    /// point instrumented as natively (budget 20 000, so loops that do not
    /// terminate exhaust it).
    #[test]
    fn random_programs_match_native_req_web_006(
        bytes in proptest::collection::vec(any::<u8>(), 0..300),
        arg in prop_oneof![Just(0), Just(1), Just(128), Just(129), any::<i32>()],
    ) {
        let text = program(&bytes);
        let pair = Pair::new(&wat(&text));
        pair.assert_parity("run", &[Val::I32(arg)], 20_000, &text);
    }
}
