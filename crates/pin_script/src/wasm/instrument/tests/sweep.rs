//! Per-operator cost sweep (SPEC §3.4, REQ-WEB-006): for every operator of
//! the proposals the engine enables (wasmparser's `for_each_operator!`, not
//! a hand-written list), a one-function module running it once must use
//! exactly native wasmtime's fuel and die at the same budget.

use super::harness::{Pair, wat};

#[derive(Clone, Debug)]
struct OpInfo {
    proposal: &'static str,
    visit: &'static str,
    args: &'static [&'static str],
    arity: &'static str,
}

macro_rules! collect_ops {
    ($( @$proposal:ident $op:ident $({ $($arg:ident: $argty:ty),* })? => $visit:ident ($($ann:tt)*) )*) => {
        vec![$(
            OpInfo {
                proposal: stringify!($proposal),
                visit: stringify!($visit),
                args: &[$($(stringify!($arg)),*)?],
                arity: stringify!($($ann)*),
            }
        ),*]
    };
}

fn all_ops() -> Vec<OpInfo> {
    wasmparser::for_each_operator!(collect_ops)
}

/// The proposals of `prescan::FEATURES` that add operators.
const ENABLED: &[&str] = &[
    "mvp",
    "sign_extension",
    "saturating_float_to_int",
    "bulk_memory",
    "reference_types",
];

fn template(unit: &str) -> String {
    format!(
        r#"(module
  (type $ty (func))
  (memory (export "memory") 1 2)
  (table $t 4 8 funcref)
  (global $g (mut i32) (i32.const 0))
  (data $d "abcd")
  (elem $e func $f0)
  (func $f0)
  (func (export "run") (local i32 i64 f32 f64 funcref)
{unit}
  ))"#
    )
}

/// Operand values: non-zero so integer division does not trap.
/// (`externref` is rejected by the rewriter; see `neutral`.)
const TYPES: [(&str, &str); 5] = [
    ("i32", "i32.const 1"),
    ("i64", "i64.const 1"),
    ("f32", "f32.const 1"),
    ("f64", "f64.const 1"),
    ("funcref", "ref.null func"),
];

fn mnemonic(visit: &str) -> String {
    let s = visit.strip_prefix("visit_").unwrap_or(visit);
    if s == "typed_select" {
        return "select".into();
    }
    for p in [
        "i32", "i64", "f32", "f64", "local", "global", "memory", "table", "ref", "data", "elem",
    ] {
        if let Some(rest) = s.strip_prefix(p).and_then(|r| r.strip_prefix('_')) {
            return format!("{p}.{rest}");
        }
    }
    s.to_string()
}

fn immediates(op: &OpInfo, result_ty: &str) -> Option<String> {
    match op.visit {
        "visit_table_copy" => return Some(" $t $t".into()),
        "visit_table_init" => return Some(" $t $e".into()),
        _ => {}
    }
    let mut s = String::new();
    for a in op.args {
        let imm = match *a {
            "memarg" | "mem" | "dst_mem" | "src_mem" => "",
            "local_index" => "0",
            "global_index" => "$g",
            "value" => "1",
            "data_index" => "$d",
            "elem_index" => "$e",
            "table" | "dst_table" | "src_table" | "table_index" => "$t",
            "function_index" => "$f0",
            "hty" => "func",
            "ty" => {
                s.push_str(&format!(" (result {result_ty})"));
                continue;
            }
            _ => return None,
        };
        if !imm.is_empty() {
            s.push(' ');
            s.push_str(imm);
        }
    }
    Some(s)
}

/// Units for structured control and calls (taken and not-taken forms).
fn custom_units(op: &OpInfo) -> Option<Vec<&'static str>> {
    Some(match op.visit {
        "visit_unreachable" => vec!["i32.const 0 if unreachable end", "unreachable"],
        "visit_block" | "visit_end" => vec!["block end", "block nop end"],
        "visit_loop" => vec!["loop end", "loop nop end"],
        "visit_if" => vec!["i32.const 0 if end", "i32.const 1 if nop end"],
        "visit_else" => vec!["i32.const 0 if else end", "i32.const 1 if nop else nop end"],
        "visit_br" => vec!["block br 0 end", "br 0"],
        "visit_br_if" => vec![
            "block i32.const 0 br_if 0 end",
            "block i32.const 1 br_if 0 end",
        ],
        "visit_br_table" => vec![
            "block i32.const 0 br_table 0 0 end",
            "block block i32.const 1 br_table 0 1 end end",
        ],
        "visit_return" => vec!["i32.const 0 if return end", "return"],
        "visit_call" => vec!["call $f0"],
        // The table slots are null: the call traps.
        "visit_call_indirect" => vec!["i32.const 0 call_indirect $t (type $ty)"],
        "visit_typed_select_multi" => vec![
            "i32.const 0 i64.const 0 i32.const 0 i64.const 0 i32.const 0 \
             select (result i32 i64) drop drop",
        ],
        "visit_nop" => vec!["nop"],
        "visit_drop" => vec!["i32.const 1 drop"],
        _ => return None,
    })
}

fn validates(text: &str) -> Option<Vec<u8>> {
    let bin = wat::parse_str(text).ok()?;
    wasmparser::Validator::new_with_features(super::super::FEATURES)
        .validate_all(&bin)
        .ok()?;
    Some(bin)
}

fn parse_arity(a: &str) -> Option<(usize, usize)> {
    let mut it = a.split_whitespace();
    (it.next()? == "arity").then_some(())?;
    let p = it.next()?.parse().ok()?;
    (it.next()? == "->").then_some(())?;
    Some((p, it.next()?.parse().ok()?))
}

/// A validating unit for `op`, by searching operand types.
fn unit_for(op: &OpInfo) -> Option<Vec<u8>> {
    let (params, results) = parse_arity(op.arity)?;
    let m = mnemonic(op.visit);
    let n = TYPES.len();
    let mut combos: Vec<Vec<usize>> = (0..n).map(|t| vec![t; params]).collect();
    for mut k in 0..n.pow(u32::try_from(params).ok()?) {
        let mut c = Vec::with_capacity(params);
        for _ in 0..params {
            c.push(k % n);
            k /= n;
        }
        combos.push(c);
    }
    for combo in combos {
        for (rty, _) in TYPES {
            let imm = immediates(op, rty)?;
            let mut u = String::new();
            for &t in &combo {
                u.push_str(TYPES[t].1);
                u.push(' ');
            }
            u.push_str(&m);
            u.push_str(&imm);
            for _ in 0..results {
                u.push_str(" drop");
            }
            if let Some(bin) = validates(&template(&u)) {
                return Some(bin);
            }
            if !op.args.contains(&"ty") {
                break;
            }
        }
    }
    None
}

/// REQ-WEB-006: instrumented fuel == wasmtime fuel for each single
/// operator (cost 0 and cost 1 classes alike), at a large budget and at the
/// kill point.
#[test]
fn operator_sweep_req_web_006() {
    let mut missing = Vec::new();
    let mut tested = 0;
    for op in all_ops() {
        if !ENABLED.contains(&op.proposal) {
            continue;
        }
        let bins: Vec<Vec<u8>> = match custom_units(&op) {
            // Multi-result `select` needs a proposal the engine disables,
            // whatever wasmparser files it under: the module is rejected.
            Some(units) if op.visit == "visit_typed_select_multi" => {
                for u in units {
                    assert!(validates(&template(u)).is_none(), "{u} validates");
                }
                continue;
            }
            Some(units) => units.iter().map(|u| wat(&template(u))).collect(),
            None => match unit_for(&op) {
                Some(b) => vec![b],
                None => {
                    missing.push(op.visit);
                    continue;
                }
            },
        };
        for bin in bins {
            let pair = Pair::new(&bin);
            pair.assert_parity("run", &[], 1_000, op.visit);
            tested += 1;
        }
    }
    assert!(missing.is_empty(), "no unit for {missing:?}");
    assert!(tested > 200, "only {tested} units");
}
