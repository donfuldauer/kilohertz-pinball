//! wasmtime 50.0.1's fuel cost model, replayed over the original operators
//! (`wasmtime-environ` `default_operator_cost` and
//! `wasmtime-internal-cranelift` `func_environ.rs` `fuel_before_op`,
//! `pre_translate_bulk_op`, `post_translate_bulk_op`, and the static
//! out-of-bounds rule of `bounds_checks.rs`).
//!
//! Everything here is a pure function of one operator (and, for memory
//! accesses, the memory's declared maximum); the rewriter in
//! [`super::rewrite`] decides when to apply it.

use wasmparser::{MemArg, Operator};

/// wasmtime's `SMALL_BULK_OP_COST`: a bulk operation whose size operand is
/// a compile-time constant whose cost is at most this is charged up front
/// (with the normal buffer); anything else is charged after it succeeded,
/// then checked.
pub(super) const SMALL_BULK_OP_COST: u64 = 128;

/// Largest byte size of a 32-bit memory without a declared maximum
/// (wasmtime-environ `WASM32_MAX_SIZE`).
pub(super) const WASM32_MAX_SIZE: u64 = 1 << 32;

/// Bytes per Wasm page.
pub(super) const PAGE_BYTES: u64 = 65_536;

/// Fuel of one operator: wasmtime-environ `default_operator_cost` (0 for
/// `nop`, `drop`, `block`, `loop`, `unreachable`, `return`, `else`, `end`;
/// 1 for every other operator, including `if`).
#[must_use]
pub(super) fn operator_cost(op: &Operator<'_>) -> i64 {
    match op {
        Operator::Nop
        | Operator::Drop
        | Operator::Block { .. }
        | Operator::Loop { .. }
        | Operator::Unreachable
        | Operator::Return
        | Operator::Else
        | Operator::End => 0,
        _ => 1,
    }
}

/// What Cranelift's `fuel_before_op` does with the buffered fuel before the
/// operator is translated.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Before {
    /// Keep buffering.
    Buffer,
    /// Flush the buffer into the function's fuel variable (`loop`, `if`,
    /// `br`, `br_if`, `br_table`, `end`, `else`).
    Flush,
    /// Flush, then store the fuel variable where the host can read it
    /// (`unreachable`, `return`, `call`, `call_indirect`): control leaves
    /// the function.
    FlushAndSave,
}

/// [`Before`] for `op` (only proposals the pre-scan accepts can occur; the
/// tail-call, typed-reference and exception operators the native list also
/// names are rejected by validation before this is reached).
#[must_use]
pub(super) fn before(op: &Operator<'_>) -> Before {
    match op {
        Operator::Unreachable
        | Operator::Return
        | Operator::Call { .. }
        | Operator::CallIndirect { .. } => Before::FlushAndSave,
        Operator::Loop { .. }
        | Operator::If { .. }
        | Operator::Br { .. }
        | Operator::BrIf { .. }
        | Operator::BrTable { .. }
        | Operator::End
        | Operator::Else => Before::Flush,
        _ => Before::Buffer,
    }
}

/// A size-proportional ("bulk") operator: 1 fuel per byte, element or page
/// on top of its flat cost (wasmtime-environ `VariableOperatorCost`
/// defaults). The size operand is on top of the operand stack for every one
/// of them.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Bulk {
    /// `memory.fill`, `memory.copy`, `memory.init`, `table.fill`,
    /// `table.copy`, `table.init`: a deferred charge is applied after the
    /// operation, then checked.
    Plain,
    /// `memory.grow`: a deferred charge is applied only when the growth
    /// succeeded (the result is not -1); the buffer is flushed before that
    /// test.
    MemoryGrow,
    /// `table.grow`: like [`Bulk::MemoryGrow`], but the buffer is flushed
    /// after the growth whatever the size.
    TableGrow,
}

/// The bulk class of `op`, if it has a size operand.
#[must_use]
pub(super) fn bulk(op: &Operator<'_>) -> Option<Bulk> {
    Some(match op {
        Operator::MemoryFill { .. }
        | Operator::MemoryCopy { .. }
        | Operator::MemoryInit { .. }
        | Operator::TableFill { .. }
        | Operator::TableCopy { .. }
        | Operator::TableInit { .. } => Bulk::Plain,
        Operator::MemoryGrow { .. } => Bulk::MemoryGrow,
        Operator::TableGrow { .. } => Bulk::TableGrow,
        _ => return None,
    })
}

/// How a bulk operation with a size operand of `units` (a Cranelift
/// constant, or `None` for a run-time size) is charged.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) enum Charge {
    /// Charged up front with the normal buffer (`pre_translate_bulk_op`
    /// returns `None`).
    Upfront(i64),
    /// A constant charged after the operation succeeded, then checked.
    DeferredConst(i64),
    /// The run-time size, charged after the operation succeeded, then
    /// checked.
    DeferredRuntime,
}

/// `pre_translate_bulk_op` with a per-unit cost of 1: the constant bits are
/// read as a signed 64-bit count (a value above `i64::MAX` saturates), and a
/// count in `0..=128` is small.
#[must_use]
pub(super) fn charge(units: Option<u64>) -> Charge {
    match units {
        None => Charge::DeferredRuntime,
        Some(u) => {
            let n = i64::try_from(u).unwrap_or(i64::MAX);
            // Cost per unit is 1, so `units * cost` cannot overflow.
            if u64::try_from(n).is_ok_and(|c| c <= SMALL_BULK_OP_COST) {
                Charge::Upfront(n)
            } else {
                Charge::DeferredConst(n)
            }
        }
    }
}

/// The memory argument and access size of a load or store (the operators
/// Cranelift bounds-checks with `bounds_check_field_access`).
#[must_use]
pub(super) fn memory_access(op: &Operator<'_>) -> Option<(MemArg, u8)> {
    use Operator as O;
    Some(match *op {
        O::I32Load8S { memarg }
        | O::I32Load8U { memarg }
        | O::I64Load8S { memarg }
        | O::I64Load8U { memarg }
        | O::I32Store8 { memarg }
        | O::I64Store8 { memarg } => (memarg, 1),
        O::I32Load16S { memarg }
        | O::I32Load16U { memarg }
        | O::I64Load16S { memarg }
        | O::I64Load16U { memarg }
        | O::I32Store16 { memarg }
        | O::I64Store16 { memarg } => (memarg, 2),
        O::I32Load { memarg }
        | O::F32Load { memarg }
        | O::I64Load32S { memarg }
        | O::I64Load32U { memarg }
        | O::I32Store { memarg }
        | O::F32Store { memarg }
        | O::I64Store32 { memarg } => (memarg, 4),
        O::I64Load { memarg }
        | O::F64Load { memarg }
        | O::I64Store { memarg }
        | O::F64Store { memarg } => (memarg, 8),
        _ => return None,
    })
}

/// Cranelift's unconditional-trap rule for a memory access: `offset +
/// access_size` above the memory's largest possible size (`max_bytes`)
/// traps whatever the address, and the code after it is unreachable.
/// Offsets that do not fit 32 bits only occur with 64-bit memories, which
/// the pre-scan rejects; they are never treated as a static trap here.
#[must_use]
pub(super) fn statically_out_of_bounds(memarg: &MemArg, size: u8, max_bytes: u64) -> bool {
    u32::try_from(memarg.offset).is_ok_and(|o| u64::from(o) + u64::from(size) > max_bytes)
}

/// wasmtime-environ `Memory::maximum_byte_size` for a 32-bit memory with
/// 64 KiB pages: the declared maximum in bytes (`u64::MAX` when that
/// overflows, as `bounds_checks.rs` reads it), else the larger of the
/// initial size and 4 GiB.
#[must_use]
pub(super) fn memory_max_bytes(initial_pages: u64, maximum_pages: Option<u64>) -> u64 {
    match maximum_pages {
        Some(max) => max.saturating_mul(PAGE_BYTES),
        None => initial_pages
            .saturating_mul(PAGE_BYTES)
            .max(WASM32_MAX_SIZE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    /// SPEC §3.4 / REQ-WEB-006: the zero-cost operators are exactly
    /// wasmtime's list; `if` costs 1.
    #[test]
    fn operator_cost_classes_req_web_006() {
        let zero = [
            Operator::Nop,
            Operator::Drop,
            Operator::Block {
                blockty: wasmparser::BlockType::Empty,
            },
            Operator::Loop {
                blockty: wasmparser::BlockType::Empty,
            },
            Operator::Unreachable,
            Operator::Return,
            Operator::Else,
            Operator::End,
        ];
        for op in &zero {
            assert_eq!(operator_cost(op), 0, "{op:?}");
        }
        let one = [
            Operator::If {
                blockty: wasmparser::BlockType::Empty,
            },
            Operator::Br { relative_depth: 0 },
            Operator::Call { function_index: 0 },
            Operator::I32Const { value: 7 },
            Operator::LocalGet { local_index: 0 },
            Operator::MemoryGrow { mem: 0 },
            Operator::Select,
        ];
        for op in &one {
            assert_eq!(operator_cost(op), 1, "{op:?}");
        }
    }

    /// SPEC §3.4: flush and save points are `fuel_before_op`'s.
    #[test]
    fn flush_points_req_web_006() {
        assert_eq!(before(&Operator::Unreachable), Before::FlushAndSave);
        assert_eq!(before(&Operator::Return), Before::FlushAndSave);
        assert_eq!(
            before(&Operator::Call { function_index: 3 }),
            Before::FlushAndSave
        );
        assert_eq!(
            before(&Operator::CallIndirect {
                type_index: 0,
                table_index: 0
            }),
            Before::FlushAndSave
        );
        for op in [
            Operator::Loop {
                blockty: wasmparser::BlockType::Empty,
            },
            Operator::If {
                blockty: wasmparser::BlockType::Empty,
            },
            Operator::Br { relative_depth: 1 },
            Operator::BrIf { relative_depth: 0 },
            Operator::End,
            Operator::Else,
        ] {
            assert_eq!(before(&op), Before::Flush, "{op:?}");
        }
        assert_eq!(
            before(&Operator::Block {
                blockty: wasmparser::BlockType::Empty
            }),
            Before::Buffer
        );
        assert_eq!(before(&Operator::I32Add), Before::Buffer);
    }

    /// SPEC §3.4: constants up to 128 are charged up front, larger and
    /// run-time sizes are deferred; values above `i64::MAX` saturate.
    #[test]
    fn bulk_charge_threshold_req_web_006() {
        assert_eq!(charge(Some(0)), Charge::Upfront(0));
        assert_eq!(charge(Some(1)), Charge::Upfront(1));
        assert_eq!(charge(Some(127)), Charge::Upfront(127));
        assert_eq!(charge(Some(128)), Charge::Upfront(128));
        assert_eq!(charge(Some(129)), Charge::DeferredConst(129));
        assert_eq!(
            charge(Some(u64::from(u32::MAX))),
            Charge::DeferredConst(i64::from(u32::MAX))
        );
        assert_eq!(charge(Some(u64::MAX)), Charge::DeferredConst(i64::MAX));
        assert_eq!(charge(None), Charge::DeferredRuntime);
        assert_eq!(
            bulk(&Operator::MemoryGrow { mem: 0 }),
            Some(Bulk::MemoryGrow)
        );
        assert_eq!(
            bulk(&Operator::TableGrow { table: 0 }),
            Some(Bulk::TableGrow)
        );
        assert_eq!(bulk(&Operator::MemoryFill { mem: 0 }), Some(Bulk::Plain));
        assert_eq!(bulk(&Operator::I32Add), None);
    }

    #[test]
    fn memory_bounds_rule() {
        assert_eq!(memory_max_bytes(1, Some(2)), 131_072);
        assert_eq!(memory_max_bytes(1, None), WASM32_MAX_SIZE);
        assert_eq!(memory_max_bytes(u64::MAX, None), u64::MAX);
        assert_eq!(memory_max_bytes(0, Some(u64::MAX)), u64::MAX);
        let m = |offset| MemArg {
            align: 0,
            max_align: 0,
            offset,
            memory: 0,
        };
        assert!(!statically_out_of_bounds(&m(65_532), 4, 65_536));
        assert!(statically_out_of_bounds(&m(65_533), 4, 65_536));
        assert!(statically_out_of_bounds(
            &m(u64::from(u32::MAX)),
            8,
            WASM32_MAX_SIZE
        ));
        assert!(!statically_out_of_bounds(&m(1 << 40), 1, 0));
        assert_eq!(
            memory_access(&Operator::I64Store16 { memarg: m(0) }).map(|(_, s)| s),
            Some(2)
        );
        assert_eq!(memory_access(&Operator::MemorySize { mem: 0 }), None);
    }

    proptest! {
        /// The charge class is a pure threshold on the constant.
        #[test]
        fn charge_is_threshold(u in any::<u64>()) {
            match charge(Some(u)) {
                Charge::Upfront(n) => prop_assert!(u <= SMALL_BULK_OP_COST && n == u as i64),
                Charge::DeferredConst(n) => {
                    prop_assert!(u > SMALL_BULK_OP_COST);
                    prop_assert_eq!(n, i64::try_from(u).unwrap_or(i64::MAX));
                }
                Charge::DeferredRuntime => prop_assert!(false),
            }
        }

        /// The static trap rule never fires for an access that fits.
        #[test]
        fn static_oob_matches_arithmetic(off in any::<u32>(), size in 1u8..=8, max in any::<u64>()) {
            let m = MemArg { align: 0, max_align: 0, offset: u64::from(off), memory: 0 };
            prop_assert_eq!(
                statically_out_of_bounds(&m, size, max),
                u64::from(off) + u64::from(size) > max
            );
        }
    }
}
