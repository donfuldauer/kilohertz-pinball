//! Cranelift-equivalent constant detection for bulk-operation sizes.
//!
//! wasmtime decides "constant size" with `value_as_const_int`: the size's
//! SSA value, at the moment the operator is translated, must be defined by
//! an `iconst` (aliases resolved). Which SSA value a Wasm operand is depends
//! on Cranelift's SSA builder (`cranelift-frontend` 0.137 `ssa.rs`, Braun et
//! al.), including its known incompleteness: a block parameter whose
//! predecessors include a still-pending lookup through a cycle is kept,
//! even when it later turns out trivial. So this module is a faithful
//! emulation of that builder, value numbering only:
//!
//! * the same blocks, predecessor lists (in declaration order, with the
//!   same de-duplication and `swap_remove` on a changed jump), sealing
//!   points and single-predecessor shortcuts;
//! * the same `use_var` / `def_var` sequence, driven by
//!   [`super::rewrite`], which replays the block structure the Wasm
//!   translator and wasmtime's environment create (control flow, fuel
//!   checks, lazy-table diamonds, bulk-operation loops);
//! * the same explicit-stack state machine for predecessor lookups (so the
//!   same lookups are pending when a cycle is closed), alias resolution and
//!   the zero constant for a variable used before any definition.
//!
//! Values carry the zero-extended bits when they are integer constants
//! (`iconst`, which Cranelift masks to the type's width).

use std::collections::{BTreeMap, BTreeSet};

/// An SSA value (a Wasm operand or local value).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct Tag(u32);

/// A Cranelift block.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Block(u32);

/// A branch instruction (a predecessor edge source).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(super) struct Inst(u32);

#[derive(Copy, Clone, Debug)]
enum Value {
    Const(u64),
    Opaque,
    Alias(Tag),
}

#[derive(Debug, Default)]
struct BlockData {
    /// (branch, block containing it), in declaration order.
    preds: Vec<(Inst, Block)>,
    sealed: bool,
    /// Unsealed: variables looked up here, with their parameter.
    undef: Vec<(u32, Tag)>,
    single_pred: Option<Block>,
}

enum Call {
    UseVar(Block),
    Finish(Tag, Block),
}

/// The SSA builder of one function.
#[derive(Default)]
pub(super) struct Ssa {
    values: Vec<Value>,
    blocks: Vec<BlockData>,
    defs: BTreeMap<(u32, Block), Tag>,
    insts: u32,
    cur: Block,
    calls: Vec<Call>,
    results: Vec<Tag>,
}

impl Ssa {
    fn value(&mut self, v: Value) -> Tag {
        let t = Tag(u32::try_from(self.values.len()).unwrap_or(u32::MAX));
        self.values.push(v);
        t
    }

    /// A new value; `Some` bits for an integer constant.
    pub(super) fn fresh(&mut self, konst: Option<u64>) -> Tag {
        self.value(konst.map_or(Value::Opaque, Value::Const))
    }

    /// A new non-constant value (an operator result, a block parameter).
    pub(super) fn unknown(&mut self) -> Tag {
        self.value(Value::Opaque)
    }

    /// `t` with aliases resolved (Cranelift's `resolve_aliases`; aliases
    /// always point to older values, the walk is capped anyway).
    #[must_use]
    pub(super) fn resolve(&self, mut t: Tag) -> Tag {
        for _ in 0..=self.values.len() {
            match self.values.get(t.0 as usize) {
                Some(Value::Alias(a)) => t = *a,
                _ => return t,
            }
        }
        t
    }

    /// The constant bits of `t` now, if it is (an alias of) an `iconst`.
    #[must_use]
    pub(super) fn konst(&self, t: Tag) -> Option<u64> {
        match self.values.get(self.resolve(t).0 as usize) {
            Some(Value::Const(k)) => Some(*k),
            _ => None,
        }
    }

    fn block(&mut self, b: Block) -> &mut BlockData {
        let i = b.0 as usize;
        if self.blocks.len() <= i {
            self.blocks.resize_with(i + 1, BlockData::default);
        }
        &mut self.blocks[i]
    }

    fn data(&self, b: Block) -> Option<&BlockData> {
        self.blocks.get(b.0 as usize)
    }

    /// `create_block`.
    pub(super) fn create_block(&mut self) -> Block {
        let b = Block(u32::try_from(self.blocks.len()).unwrap_or(u32::MAX));
        self.blocks.push(BlockData::default());
        b
    }

    /// `switch_to_block`.
    pub(super) fn switch_to(&mut self, b: Block) {
        self.cur = b;
    }

    fn new_inst(&mut self) -> Inst {
        self.insts = self.insts.saturating_add(1);
        Inst(self.insts)
    }

    fn declare_pred(&mut self, dest: Block, inst: Inst) {
        let from = self.cur;
        self.block(dest).preds.push((inst, from));
    }

    /// `jump dest` from the current block.
    pub(super) fn jump(&mut self, dest: Block) -> Inst {
        let i = self.new_inst();
        self.declare_pred(dest, i);
        i
    }

    /// `brif c, then, else` from the current block.
    pub(super) fn brif(&mut self, then: Block, els: Block) -> Inst {
        let i = self.new_inst();
        self.declare_pred(then, i);
        if then != els {
            self.declare_pred(els, i);
        }
        i
    }

    /// `br_table` with `all` = default first, then the targets; each
    /// distinct block gets one predecessor edge.
    pub(super) fn br_table(&mut self, all: &[Block]) -> Inst {
        let i = self.new_inst();
        let mut seen = BTreeSet::new();
        for &b in all {
            if seen.insert(b) {
                self.declare_pred(b, i);
            }
        }
        i
    }

    /// `change_jump_destination(inst, old, new)`: the edge leaves `old`
    /// (`swap_remove`, as Cranelift) and is appended to `new`.
    pub(super) fn change_jump_destination(&mut self, inst: Inst, old: Block, new: Block) {
        let data = self.block(old);
        if let Some(pos) = data.preds.iter().position(|(i, _)| *i == inst) {
            let (_, from) = data.preds.swap_remove(pos);
            self.block(new).preds.push((inst, from));
        }
    }

    /// `def_var` in the current block.
    pub(super) fn def_var(&mut self, var: u32, val: Tag) {
        self.defs.insert((var, self.cur), val);
    }

    /// `use_var` in the current block.
    pub(super) fn use_var(&mut self, var: u32) -> Tag {
        self.calls.clear();
        self.results.clear();
        let cur = self.cur;
        self.use_var_nonlocal(var, cur);
        self.run_var(var)
    }

    /// `seal_block`.
    pub(super) fn seal(&mut self, b: Block) {
        let data = self.block(b);
        if data.sealed {
            return;
        }
        data.sealed = true;
        let undef = std::mem::take(&mut data.undef);
        if let [(_, from)] = data.preds[..] {
            data.single_pred = Some(from);
        }
        for (var, sentinel) in undef {
            self.calls.clear();
            self.results.clear();
            self.begin_lookup(sentinel, b);
            let _ = self.run_var(var);
        }
    }

    fn use_var_nonlocal(&mut self, var: u32, mut block: Block) {
        if let Some(v) = self.defs.get(&(var, block)).copied() {
            self.results.push(v);
            return;
        }
        let (val, from) = self.find_var(var, block);
        // Copy the definition to the intervening single-predecessor blocks.
        let mut steps = 0usize;
        while block != from && steps <= self.blocks.len() {
            self.defs.insert((var, block), val);
            match self.data(block).and_then(|d| d.single_pred) {
                Some(p) => block = p,
                None => break,
            }
            steps += 1;
        }
    }

    fn find_var(&mut self, var: u32, mut block: Block) -> (Tag, Block) {
        let mut visited = BTreeSet::new();
        while let Some(pred) = self.data(block).and_then(|d| d.single_pred) {
            if !visited.insert(block) {
                break;
            }
            block = pred;
            if let Some(v) = self.defs.get(&(var, block)).copied() {
                self.results.push(v);
                return (v, block);
            }
        }
        let param = self.unknown();
        self.defs.insert((var, block), param);
        if self.block(block).sealed {
            self.begin_lookup(param, block);
        } else {
            self.block(block).undef.push((var, param));
            self.results.push(param);
        }
        (param, block)
    }

    fn begin_lookup(&mut self, sentinel: Tag, dest: Block) {
        self.calls.push(Call::Finish(sentinel, dest));
        let preds: Vec<Block> = self
            .data(dest)
            .map(|d| d.preds.iter().rev().map(|(_, b)| *b).collect())
            .unwrap_or_default();
        self.calls.extend(preds.into_iter().map(Call::UseVar));
    }

    fn finish_lookup(&mut self, sentinel: Tag, dest: Block) -> Tag {
        let n = self.data(dest).map_or(0, |d| d.preds.len());
        let start = self.results.len().saturating_sub(n);
        let results: Vec<Tag> = self.results.drain(start..).collect();
        let mut distinct = results
            .iter()
            .map(|t| self.resolve(*t))
            .filter(|t| *t != sentinel);
        let pred_val = match distinct.next() {
            Some(first) => distinct.all(|t| t == first).then_some(first),
            // Used before any definition: Cranelift emits a zero constant.
            None => Some(self.fresh(Some(0))),
        };
        match pred_val {
            Some(v) => {
                if let Some(slot) = self.values.get_mut(sentinel.0 as usize) {
                    *slot = Value::Alias(v);
                }
                v
            }
            None => sentinel,
        }
    }

    /// `run_state_machine` for `var`.
    fn run_var(&mut self, var: u32) -> Tag {
        while let Some(call) = self.calls.pop() {
            match call {
                Call::UseVar(b) => self.use_var_nonlocal(var, b),
                Call::Finish(sentinel, dest) => {
                    let v = self.finish_lookup(sentinel, dest);
                    self.results.push(v);
                }
            }
        }
        match self.results.pop() {
            Some(t) => t,
            None => self.unknown(),
        }
    }
}
