//! Per-function rewriting: replays Cranelift's fuel accounting over the
//! original operators and emits the instrumented body.
//!
//! The emitted code mirrors wasmtime's generated code one to one:
//!
//! * a function-local `i64` (`fuel_var`) holds the fuel left while the
//!   function runs; it is loaded from the fuel global on entry and after
//!   every call, and stored back to the global exactly where wasmtime
//!   stores its own variable (before a call, `return`, `unreachable`, an
//!   unconditionally trapping memory access, on the out-of-fuel path and
//!   at the function's exit), so the global holds wasmtime's store-level
//!   value at every point the host can observe, including after a trap;
//! * buffered operator costs are subtracted from `fuel_var` at the flush
//!   points, and a check (`fuel_var <= 0` traps after setting `why`) sits at
//!   the function entry, at every reachable loop header and after every
//!   deferred bulk charge;
//! * the body is wrapped in one `block` with the function's results, so
//!   every branch to the function's label reaches the exit store.
//!
//! Unreachable code (as Cranelift sees it) is copied unchanged and never
//! charged.
//!
//! Alongside, the rewrite replays the Cranelift blocks, edges, seals and
//! variable uses the Wasm translator and wasmtime's environment produce for
//! each operator (`code_translator.rs`, `func_environ.rs`) into
//! [`Ssa`], which answers "is this size operand an `iconst`?" exactly as
//! `pre_translate_bulk_op` would.

use super::consts::{Block, Inst, Ssa, Tag};
use super::fuel::{self, Before, Bulk, Charge};
use super::{Stats, WHY_FUEL};
use wasm_encoder::{BlockType as EBlockType, Function, Instruction as I, ValType as EVal};
use wasmparser::{
    AbstractHeapType, BlockType, FuncToValidate, FunctionBody, HeapType, Operator, RefType,
    ValidatorResources,
};

/// What the rewriter needs to know about the whole module.
#[derive(Debug, Default)]
pub(super) struct ModuleInfo {
    /// The type section (function types only).
    pub(super) types: Vec<wasmparser::FuncType>,
    /// Constant value of each global for `global.get` (`Some` only for an
    /// immutable, module-defined global initialised by one integer
    /// constant).
    pub(super) global_consts: Vec<Option<u64>>,
    /// Largest byte size of each memory (wasmtime's `maximum_byte_size`).
    pub(super) memory_max_bytes: Vec<u64>,
    /// Result-only block types `[] -> results` for multi-result
    /// functions: `(results, type index)`.
    pub(super) result_types: Vec<(Vec<EVal>, u32)>,
    /// Index of the fuel global.
    pub(super) g_fuel: u32,
    /// Index of the why global.
    pub(super) g_why: u32,
}

impl ModuleInfo {
    fn func_type(&self, idx: u32) -> Result<&wasmparser::FuncType, String> {
        self.types
            .get(idx as usize)
            .ok_or_else(|| format!("type index {idx} out of range"))
    }

    /// (params, results) of a block type, and whether Cranelift may omit
    /// the `else` block (every parameter type equals its result type).
    fn block_arity(&self, b: BlockType) -> Result<(usize, usize, bool), String> {
        Ok(match b {
            BlockType::Empty => (0, 0, true),
            BlockType::Type(t) => {
                reject_extern(t)?;
                (0, 1, false)
            }
            BlockType::FuncType(t) => {
                let t = self.func_type(t)?;
                (
                    t.params().len(),
                    t.results().len(),
                    t.params() == t.results(),
                )
            }
        })
    }
}

/// Converts a core value type (`funcref` is the only reference type
/// taken, see [`reject_extern`]).
pub(super) fn val_type(v: wasmparser::ValType) -> Result<EVal, String> {
    reject_extern(v)?;
    Ok(match v {
        wasmparser::ValType::I32 => EVal::I32,
        wasmparser::ValType::I64 => EVal::I64,
        wasmparser::ValType::F32 => EVal::F32,
        wasmparser::ValType::F64 => EVal::F64,
        wasmparser::ValType::V128 => EVal::V128,
        wasmparser::ValType::Ref(_) => EVal::FUNCREF,
    })
}

/// `Err` for `externref` (or any reference type but `funcref`): wasmtime
/// translates its uses with garbage-collector barriers whose control flow
/// the constant model does not replay, so such modules are not taken.
pub(super) fn reject_extern(v: wasmparser::ValType) -> Result<(), String> {
    match v {
        wasmparser::ValType::Ref(r) if r != RefType::FUNCREF => {
            Err("externref is not supported by the instrumentation".into())
        }
        _ => Ok(()),
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Kind {
    Func,
    Block,
    Loop,
    If,
}

/// Cranelift's `ElseData`.
#[derive(Copy, Clone, Debug)]
enum ElseData {
    NoElse { branch: Inst, placeholder: Block },
    WithElse { else_block: Block },
}

/// One open control frame (Cranelift's `ControlStackFrame`).
#[derive(Debug)]
struct Frame {
    kind: Kind,
    /// Operand-stack height below the frame's parameters.
    base: usize,
    params: usize,
    results: usize,
    head_reachable: bool,
    consequent_ends_reachable: Option<bool>,
    exit_branched: bool,
    /// The block after the construct (`None` for a frame opened in
    /// unreachable code, which Cranelift gives reserved blocks).
    following: Option<Block>,
    /// Loop: the header (`loop_body`).
    header: Option<Block>,
    else_data: Option<ElseData>,
    /// If: the parameters at the head (the `else` arm starts with them).
    head_params: Vec<Tag>,
}

impl Frame {
    fn new(kind: Kind, base: usize, params: usize, results: usize, reachable: bool) -> Self {
        Self {
            kind,
            base,
            params,
            results,
            head_reachable: reachable,
            consequent_ends_reachable: None,
            exit_branched: false,
            following: None,
            header: None,
            else_data: None,
            head_params: Vec::new(),
        }
    }

    /// Where a branch to this frame goes.
    fn br_destination(&self) -> Option<Block> {
        match self.kind {
            Kind::Loop => self.header,
            _ => self.following,
        }
    }

    /// Values a branch to this frame carries.
    fn branch_arity(&self) -> usize {
        match self.kind {
            Kind::Loop => self.params,
            _ => self.results,
        }
    }
}

/// Function-local state of the rewrite.
struct Body<'m> {
    m: &'m ModuleInfo,
    /// The encoding of the operator being rewritten.
    raw: &'m [u8],
    out: Function,
    /// Fuel buffered since the last flush (Cranelift's `fuel_consumed`).
    pending: i64,
    reachable: bool,
    stack: Vec<Tag>,
    frames: Vec<Frame>,
    ssa: Ssa,
    l_fuel: u32,
    l_len: u32,
    l_res: u32,
    stats: Stats,
}

impl Body<'_> {
    fn emit(&mut self, i: &I<'_>) {
        self.out.instruction(i);
    }

    /// Copies the original operator's encoding unchanged (function,
    /// type, table and other indices keep their meaning: nothing is
    /// inserted before them).
    fn copy(&mut self, _op: &Operator<'_>) -> Result<(), String> {
        self.out.raw(self.raw.iter().copied());
        Ok(())
    }

    /// Cranelift `fuel_increment_var`: `fuel_var -= pending`.
    fn flush(&mut self) {
        let p = std::mem::take(&mut self.pending);
        if p != 0 {
            self.emit(&I::LocalGet(self.l_fuel));
            self.emit(&I::I64Const(p));
            self.emit(&I::I64Sub);
            self.emit(&I::LocalSet(self.l_fuel));
            self.stats.flushes = self.stats.flushes.saturating_add(1);
        }
    }

    /// Cranelift `fuel_save_from_var`.
    fn save(&mut self) {
        self.emit(&I::LocalGet(self.l_fuel));
        self.emit(&I::GlobalSet(self.m.g_fuel));
    }

    /// Cranelift `fuel_load_into_var`.
    fn load(&mut self) {
        self.emit(&I::GlobalGet(self.m.g_fuel));
        self.emit(&I::LocalSet(self.l_fuel));
    }

    /// Cranelift `fuel_check`: flush, then trap when the fuel left is
    /// `<= 0` (storing the variable and `why` first). Replays its two
    /// blocks (`out_of_gas`, `continuation`).
    fn check(&mut self) {
        self.flush();
        self.emit(&I::LocalGet(self.l_fuel));
        self.emit(&I::I64Const(0));
        self.emit(&I::I64LeS);
        self.emit(&I::If(EBlockType::Empty));
        self.save();
        self.emit(&I::I32Const(WHY_FUEL));
        self.emit(&I::GlobalSet(self.m.g_why));
        self.emit(&I::Unreachable);
        self.emit(&I::End);
        self.stats.checks = self.stats.checks.saturating_add(1);
        let oog = self.ssa.create_block();
        let cont = self.ssa.create_block();
        self.ssa.brif(oog, cont);
        self.ssa.seal(oog);
        self.ssa.switch_to(oog);
        self.ssa.jump(cont);
        self.ssa.seal(cont);
        self.ssa.switch_to(cont);
    }

    /// `fuel_var -= zero_extend(local)`: a deferred run-time 32-bit size.
    fn charge_local(&mut self, local: u32) {
        self.emit(&I::LocalGet(self.l_fuel));
        self.emit(&I::LocalGet(local));
        self.emit(&I::I64ExtendI32U);
        self.emit(&I::I64Sub);
        self.emit(&I::LocalSet(self.l_fuel));
    }

    fn add_pending(&mut self, n: i64) {
        self.pending = self.pending.saturating_add(n);
    }

    fn pop(&mut self) -> Tag {
        match self.stack.pop() {
            Some(t) => t,
            None => self.ssa.unknown(),
        }
    }

    fn push_unknown(&mut self, n: usize) {
        for _ in 0..n {
            let t = self.ssa.unknown();
            self.stack.push(t);
        }
    }

    /// The frame `depth` levels out.
    fn frame_mut(&mut self, depth: u32) -> Option<&mut Frame> {
        let idx = self
            .frames
            .len()
            .checked_sub(1)?
            .checked_sub(depth as usize)?;
        self.frames.get_mut(idx)
    }

    /// `table_get_funcref` with lazy initialisation: a null check diamond.
    fn lazy_table_get(&mut self) {
        let null = self.ssa.create_block();
        let cont = self.ssa.create_block();
        self.ssa.brif(cont, null);
        self.ssa.seal(null);
        self.ssa.switch_to(null);
        self.ssa.jump(cont);
        self.ssa.seal(cont);
        self.ssa.switch_to(cont);
    }

    /// `emit_raw_array_or_table_fill`: the element loop.
    fn fill_loop(&mut self) {
        let lp = self.ssa.create_block();
        let cont = self.ssa.create_block();
        self.ssa.brif(cont, lp);
        self.ssa.switch_to(lp);
        self.ssa.brif(cont, lp);
        self.ssa.switch_to(cont);
        self.ssa.seal(lp);
        self.ssa.seal(cont);
    }

    /// `translate_per_element_copy`: forward and backward element loops;
    /// a table source reads through the lazy-initialisation diamond.
    fn copy_loops(&mut self, table_source: bool) {
        let nonempty = self.ssa.create_block();
        let forward = self.ssa.create_block();
        let backwards = self.ssa.create_block();
        let done = self.ssa.create_block();
        self.ssa.brif(nonempty, done);
        self.ssa.switch_to(nonempty);
        self.ssa.brif(forward, backwards);
        self.ssa.switch_to(forward);
        if table_source {
            self.lazy_table_get();
        }
        self.ssa.brif(done, forward);
        self.ssa.switch_to(backwards);
        if table_source {
            self.lazy_table_get();
        }
        self.ssa.brif(done, backwards);
        self.ssa.switch_to(done);
        self.ssa.seal(nonempty);
        self.ssa.seal(forward);
        self.ssa.seal(backwards);
        self.ssa.seal(done);
    }

    /// Makes the modelled operand stack as high as the validator's (it is
    /// equal for valid code; this only guards the model).
    fn sync_height(&mut self, height: usize) {
        if self.stack.len() > height {
            self.stack.truncate(height);
        }
        let missing = height.saturating_sub(self.stack.len());
        self.push_unknown(missing);
    }
}

/// Rewrites one function body. `fty` is its type.
pub(super) fn rewrite_body<'m>(
    m: &'m ModuleInfo,
    bin: &'m [u8],
    func: FuncToValidate<ValidatorResources>,
    body: &FunctionBody<'_>,
    fty: &wasmparser::FuncType,
    stats: &mut Stats,
) -> Result<Function, String> {
    let mut fv = func.into_validator(Default::default());
    let n_params = u32::try_from(fty.params().len()).map_err(|_| "too many parameters")?;
    let mut decl: Vec<(u32, EVal)> = Vec::new();
    let mut groups: Vec<(u32, wasmparser::ValType)> = Vec::new();
    let mut n_locals = n_params;
    for l in body.get_locals_reader().map_err(|e| e.to_string())? {
        let (n, t) = l.map_err(|e| e.to_string())?;
        reject_extern(t)?;
        decl.push((n, val_type(t)?));
        groups.push((n, t));
        n_locals = n_locals.checked_add(n).ok_or("too many locals")?;
    }
    let l_fuel = n_locals;
    let l_len = n_locals.checked_add(1).ok_or("too many locals")?;
    let l_res = n_locals.checked_add(2).ok_or("too many locals")?;
    decl.push((1, EVal::I64));
    decl.push((2, EVal::I32));
    fv.read_locals(&mut body.get_binary_reader())
        .map_err(|e| e.to_string())?;

    let results: Vec<EVal> = fty
        .results()
        .iter()
        .map(|v| val_type(*v))
        .collect::<Result<_, _>>()?;
    let mut b = Body {
        m,
        raw: &[],
        out: Function::new(decl),
        pending: 0,
        reachable: true,
        stack: Vec::new(),
        frames: Vec::new(),
        ssa: Ssa::default(),
        l_fuel,
        l_len,
        l_res,
        stats: Stats::default(),
    };
    // `translate_body`: the sealed entry block defines the parameters
    // (block parameters) and each declaration group of locals (one zero
    // constant per group, `declare_locals`).
    let entry = b.ssa.create_block();
    b.ssa.switch_to(entry);
    b.ssa.seal(entry);
    for i in 0..n_params {
        let t = b.ssa.unknown();
        b.ssa.def_var(i, t);
    }
    let exit = b.ssa.create_block();
    let mut next_local = n_params;
    for (n, t) in groups {
        let zero = match t {
            wasmparser::ValType::I32 | wasmparser::ValType::I64 => b.ssa.fresh(Some(0)),
            _ => b.ssa.unknown(),
        };
        for _ in 0..n {
            b.ssa.def_var(next_local, zero);
            next_local = next_local.saturating_add(1);
        }
    }
    let mut func_frame = Frame::new(Kind::Func, 0, 0, results.len(), true);
    func_frame.following = Some(exit);
    b.frames.push(func_frame);

    // Entry (`fuel_function_entry`): load, charge 1, check.
    b.load();
    b.add_pending(1);
    b.check();
    let wrapper = match results.as_slice() {
        [] => EBlockType::Empty,
        [one] => EBlockType::Result(*one),
        many => EBlockType::FunctionType(
            m.result_types
                .iter()
                .find(|(r, _)| r.as_slice() == many)
                .map(|(_, i)| *i)
                .ok_or("missing result type")?,
        ),
    };
    b.emit(&I::Block(wrapper));

    let mut reader = body.get_operators_reader().map_err(|e| e.to_string())?;
    while !reader.eof() {
        let offset = reader.original_position();
        let op = reader.read().map_err(|e| e.to_string())?;
        let span = usize::try_from(offset)
            .ok()
            .zip(usize::try_from(reader.original_position()).ok());
        b.raw = span
            .and_then(|(start, end)| bin.get(start..end))
            .ok_or("operator outside the module")?;
        let arity = op.operator_arity(&fv);
        fv.op(offset, &op).map_err(|e| e.to_string())?;
        let height = fv.operand_stack_height() as usize;
        operator(&mut b, &op, arity, height)?;
    }
    reader.finish().map_err(|e| e.to_string())?;
    if !b.frames.is_empty() {
        return Err("unterminated function body".into());
    }
    stats.checks = stats.checks.saturating_add(b.stats.checks);
    stats.flushes = stats.flushes.saturating_add(b.stats.flushes);
    Ok(b.out)
}

/// Rewrites one (validated) operator.
fn operator(
    b: &mut Body<'_>,
    op: &Operator<'_>,
    arity: Option<(u32, u32)>,
    height: usize,
) -> Result<(), String> {
    match op {
        Operator::RefNull { hty }
            if *hty
                != HeapType::Abstract {
                    shared: false,
                    ty: AbstractHeapType::Func,
                } =>
        {
            return Err("externref is not supported by the instrumentation".into());
        }
        Operator::TypedSelect { ty } => reject_extern(*ty)?,
        _ => {}
    }
    let reachable = b.reachable;
    if reachable {
        b.add_pending(fuel::operator_cost(op));
    }
    match op {
        Operator::Block { blockty } | Operator::Loop { blockty } | Operator::If { blockty } => {
            open(b, op, *blockty, reachable)
        }
        Operator::Else => {
            else_(b, reachable);
            Ok(())
        }
        Operator::End => {
            end(b, reachable);
            Ok(())
        }
        _ if !reachable => b.copy(op),
        _ => reachable_operator(b, op, arity, height),
    }
}

fn open(
    b: &mut Body<'_>,
    op: &Operator<'_>,
    blockty: BlockType,
    reachable: bool,
) -> Result<(), String> {
    let (p, r, else_optional) = b.m.block_arity(blockty)?;
    let kind = match op {
        Operator::Block { .. } => Kind::Block,
        Operator::Loop { .. } => Kind::Loop,
        _ => Kind::If,
    };
    if reachable && kind == Kind::If {
        b.pop();
    }
    let base = b.stack.len().saturating_sub(p);
    let mut fr = Frame::new(kind, base, p, r, reachable);
    if reachable {
        if fuel::before(op) == Before::Flush {
            b.flush();
        }
        match kind {
            Kind::Block => fr.following = Some(b.ssa.create_block()),
            Kind::Loop => {
                let header = b.ssa.create_block();
                let next = b.ssa.create_block();
                b.ssa.jump(header);
                fr.header = Some(header);
                fr.following = Some(next);
                b.ssa.switch_to(header);
                // The loop's parameters become header parameters.
                b.stack.truncate(base);
                b.push_unknown(p);
            }
            Kind::If => {
                fr.head_params = b.stack.get(base..).unwrap_or_default().to_vec();
                let next = b.ssa.create_block();
                let destination = b.ssa.create_block();
                if else_optional {
                    let branch = b.ssa.brif(next, destination);
                    fr.else_data = Some(ElseData::NoElse {
                        branch,
                        placeholder: destination,
                    });
                } else {
                    let else_block = b.ssa.create_block();
                    b.ssa.brif(next, else_block);
                    b.ssa.seal(else_block);
                    fr.else_data = Some(ElseData::WithElse { else_block });
                }
                fr.following = Some(destination);
                b.ssa.seal(next);
                b.ssa.switch_to(next);
            }
            Kind::Func => {}
        }
    }
    b.frames.push(fr);
    b.copy(op)?;
    if reachable && kind == Kind::Loop {
        // `translate_loop_header`.
        b.check();
    }
    Ok(())
}

fn else_(b: &mut Body<'_>, reachable: bool) {
    if reachable {
        b.flush();
    }
    b.emit(&I::Else);
    let Some(fr) = b.frames.last_mut() else {
        return;
    };
    fr.consequent_ends_reachable = Some(reachable);
    if !fr.head_reachable {
        b.reachable = false;
        return;
    }
    let (base, params, destination, else_data) =
        (fr.base, fr.head_params.clone(), fr.following, fr.else_data);
    let else_block = match else_data {
        Some(ElseData::NoElse {
            branch,
            placeholder,
        }) => {
            let else_block = b.ssa.create_block();
            if reachable && let Some(d) = destination {
                b.ssa.jump(d);
            }
            b.ssa
                .change_jump_destination(branch, placeholder, else_block);
            b.ssa.seal(else_block);
            Some(else_block)
        }
        Some(ElseData::WithElse { else_block }) => {
            if reachable && let Some(d) = destination {
                b.ssa.jump(d);
            }
            Some(else_block)
        }
        None => None,
    };
    if let Some(e) = else_block {
        b.ssa.switch_to(e);
    }
    b.reachable = true;
    b.stack.truncate(base);
    b.stack.extend(params);
}

fn end(b: &mut Body<'_>, reachable: bool) {
    if reachable {
        b.flush();
    }
    let Some(fr) = b.frames.pop() else {
        b.emit(&I::End);
        return;
    };
    if fr.kind == Kind::Func {
        // Close the wrapper; every path to the function's exit stores the
        // fuel variable (`fuel_function_exit`).
        b.emit(&I::End);
        b.save();
        b.emit(&I::End);
        return;
    }
    let reachable_after = if reachable {
        if let Some(next) = fr.following {
            b.ssa.jump(next);
            b.ssa.switch_to(next);
            b.ssa.seal(next);
        }
        if let Some(h) = fr.header {
            b.ssa.seal(h);
        }
        true
    } else {
        if let Some(h) = fr.header {
            b.ssa.seal(h);
        }
        let anyway = match (fr.kind, fr.consequent_ends_reachable) {
            (Kind::If, None) => fr.head_reachable,
            (Kind::If, Some(c)) => fr.head_reachable && c,
            _ => false,
        };
        let after = fr.exit_branched || anyway;
        if after && let Some(next) = fr.following {
            b.ssa.switch_to(next);
            b.ssa.seal(next);
        }
        after
    };
    b.stack.truncate(fr.base);
    if reachable_after {
        b.push_unknown(fr.results);
    }
    b.reachable = reachable_after;
    b.emit(&I::End);
}

/// A branch to the frame `depth` levels out: marks its exit as branched to
/// and returns where the edge goes.
fn branch_target(b: &mut Body<'_>, depth: u32) -> Option<Block> {
    let fr = b.frame_mut(depth)?;
    if fr.kind != Kind::Loop {
        fr.exit_branched = true;
    }
    fr.br_destination()
}

#[allow(clippy::too_many_lines)]
fn reachable_operator(
    b: &mut Body<'_>,
    op: &Operator<'_>,
    arity: Option<(u32, u32)>,
    height: usize,
) -> Result<(), String> {
    match fuel::before(op) {
        Before::FlushAndSave => {
            b.flush();
            b.save();
        }
        Before::Flush => b.flush(),
        Before::Buffer => {}
    }
    match op {
        Operator::Unreachable | Operator::Return => {
            b.copy(op)?;
            b.reachable = false;
        }
        Operator::Call { .. } => {
            b.copy(op)?;
            // `fuel_after_op`: the callee may have changed the fuel.
            b.load();
            apply_arity(b, arity, height);
        }
        Operator::CallIndirect { .. } => {
            b.lazy_table_get();
            b.copy(op)?;
            b.load();
            apply_arity(b, arity, height);
        }
        Operator::Br { relative_depth } => {
            if let Some(dest) = branch_target(b, *relative_depth) {
                b.ssa.jump(dest);
            }
            b.copy(op)?;
            b.reachable = false;
        }
        Operator::BrIf { relative_depth } => {
            b.pop();
            let dest = branch_target(b, *relative_depth);
            let next = b.ssa.create_block();
            if let Some(dest) = dest {
                b.ssa.brif(dest, next);
            }
            b.ssa.seal(next);
            b.ssa.switch_to(next);
            b.copy(op)?;
        }
        Operator::BrTable { targets } => {
            b.pop();
            br_table(b, targets)?;
            b.copy(op)?;
            b.reachable = false;
        }
        Operator::I32Const { value } => {
            // Cranelift masks the immediate to the type's width.
            let t = b.ssa.fresh(Some(u64::from(value.cast_unsigned())));
            b.stack.push(t);
            b.copy(op)?;
        }
        Operator::I64Const { value } => {
            let t = b.ssa.fresh(Some(value.cast_unsigned()));
            b.stack.push(t);
            b.copy(op)?;
        }
        Operator::GlobalGet { global_index } => {
            let k =
                b.m.global_consts
                    .get(*global_index as usize)
                    .copied()
                    .flatten();
            let t = b.ssa.fresh(k);
            b.stack.push(t);
            b.copy(op)?;
        }
        Operator::LocalGet { local_index } => {
            let t = b.ssa.use_var(*local_index);
            b.stack.push(t);
            b.copy(op)?;
        }
        Operator::LocalSet { local_index } => {
            let t = b.pop();
            b.ssa.def_var(*local_index, t);
            b.copy(op)?;
        }
        Operator::LocalTee { local_index } => {
            let t = match b.stack.last() {
                Some(t) => *t,
                None => b.ssa.unknown(),
            };
            b.ssa.def_var(*local_index, t);
            b.copy(op)?;
        }
        Operator::TableGet { .. } => {
            b.lazy_table_get();
            b.copy(op)?;
            apply_arity(b, arity, height);
        }
        _ => {
            if let Some(kind) = fuel::bulk(op) {
                bulk_operator(b, op, kind)?;
            } else if let Some((memarg, size)) = fuel::memory_access(op)
                && fuel::statically_out_of_bounds(
                    &memarg,
                    size,
                    b.m.memory_max_bytes
                        .get(memarg.memory as usize)
                        .copied()
                        .unwrap_or(u64::MAX),
                )
            {
                // `before_unconditionally_trapping_memory_access`: the
                // access always traps; what follows is unreachable.
                b.flush();
                b.save();
                b.copy(op)?;
                b.reachable = false;
                return Ok(());
            } else {
                b.copy(op)?;
            }
            apply_arity(b, arity, height);
        }
    }
    if b.reachable {
        b.sync_height(height);
    }
    Ok(())
}

/// `br_table`: without branch arguments the table targets the blocks
/// directly; with them, one intermediate block per distinct depth (targets
/// first, then the default) jumps on.
fn br_table(b: &mut Body<'_>, targets: &wasmparser::BrTable<'_>) -> Result<(), String> {
    let mut depths = Vec::new();
    for t in targets.targets() {
        depths.push(t.map_err(|e| e.to_string())?);
    }
    let default = targets.default();
    let min_depth = depths.iter().copied().fold(default, u32::min);
    let args = b.frame_mut(min_depth).map_or(0, |f| f.branch_arity());
    if args == 0 {
        let mut all = Vec::with_capacity(depths.len() + 1);
        for d in std::iter::once(default).chain(depths.iter().copied()) {
            if let Some(dest) = branch_target(b, d) {
                all.push(dest);
            }
        }
        b.ssa.br_table(&all);
    } else {
        let mut sequence: Vec<(u32, Block)> = Vec::new();
        let mut table = Vec::with_capacity(depths.len() + 1);
        let mut intermediate = |b: &mut Body<'_>, d: u32, table: &mut Vec<Block>| {
            let blk = match sequence.iter().find(|(x, _)| *x == d) {
                Some((_, blk)) => *blk,
                None => {
                    let blk = b.ssa.create_block();
                    sequence.push((d, blk));
                    blk
                }
            };
            table.push(blk);
        };
        for &d in &depths {
            intermediate(b, d, &mut table);
        }
        let mut all = Vec::with_capacity(table.len() + 1);
        let mut dflt = Vec::new();
        intermediate(b, default, &mut dflt);
        all.extend(dflt);
        all.extend(table);
        b.ssa.br_table(&all);
        for (d, blk) in sequence {
            b.ssa.switch_to(blk);
            b.ssa.seal(blk);
            if let Some(dest) = branch_target(b, d) {
                b.ssa.jump(dest);
            }
        }
    }
    Ok(())
}

/// `pre_translate_bulk_op` / the operation / `post_translate_bulk_op`.
fn bulk_operator(b: &mut Body<'_>, op: &Operator<'_>, kind: Bulk) -> Result<(), String> {
    let units = b.stack.last().and_then(|t| b.ssa.konst(*t));
    let charge = fuel::charge(units);
    let l_len = b.l_len;
    let l_res = b.l_res;
    match (kind, charge) {
        (Bulk::Plain | Bulk::MemoryGrow, Charge::Upfront(n)) => {
            b.add_pending(n);
            b.copy(op)?;
            plain_blocks(b, op);
        }
        (Bulk::TableGrow, Charge::Upfront(n)) => {
            b.add_pending(n);
            b.copy(op)?;
            // The flat cost is committed before the success test.
            b.flush();
            upfront_table_grow_blocks(b);
        }
        (Bulk::Plain, Charge::DeferredConst(n)) => {
            b.copy(op)?;
            plain_blocks(b, op);
            b.add_pending(n);
            b.check();
        }
        (Bulk::Plain, Charge::DeferredRuntime) => {
            b.emit(&I::LocalTee(l_len));
            b.copy(op)?;
            plain_blocks(b, op);
            b.flush();
            b.charge_local(l_len);
            b.check();
        }
        (Bulk::MemoryGrow | Bulk::TableGrow, deferred_charge) => {
            if deferred_charge == Charge::DeferredRuntime {
                b.emit(&I::LocalTee(l_len));
            }
            b.copy(op)?;
            b.flush();
            b.emit(&I::LocalTee(l_res));
            b.emit(&I::I32Const(-1));
            b.emit(&I::I32Ne);
            b.emit(&I::If(EBlockType::Empty));
            // The success path: (table: fill the new slots), charge, check.
            let (success, done) = (b.ssa.create_block(), b.ssa.create_block());
            b.ssa.brif(done, success);
            b.ssa.switch_to(success);
            if kind == Bulk::TableGrow {
                b.fill_loop();
            }
            match deferred_charge {
                Charge::DeferredConst(n) => b.add_pending(n),
                _ => b.charge_local(l_len),
            }
            b.check();
            b.ssa.jump(done);
            b.ssa.switch_to(done);
            b.ssa.seal(success);
            b.ssa.seal(done);
            b.emit(&I::End);
            b.emit(&I::LocalGet(l_res));
        }
    }
    Ok(())
}

/// The blocks wasmtime's translation of a plain bulk operation creates.
fn plain_blocks(b: &mut Body<'_>, op: &Operator<'_>) {
    match op {
        Operator::TableFill { .. } => b.fill_loop(),
        Operator::TableCopy { .. } => b.copy_loops(true),
        Operator::TableInit { .. } => b.copy_loops(false),
        _ => {}
    }
}

/// `translate_table_grow` with an up-front charge: the fill path without a
/// check.
fn upfront_table_grow_blocks(b: &mut Body<'_>) {
    let fill = b.ssa.create_block();
    let done = b.ssa.create_block();
    b.ssa.brif(done, fill);
    b.ssa.switch_to(fill);
    b.fill_loop();
    b.ssa.jump(done);
    b.ssa.switch_to(done);
    b.ssa.seal(fill);
    b.ssa.seal(done);
}

/// Pops the operator's inputs and pushes unknown results.
fn apply_arity(b: &mut Body<'_>, arity: Option<(u32, u32)>, height: usize) {
    match arity {
        Some((p, r)) => {
            for _ in 0..p {
                b.stack.pop();
            }
            b.push_unknown(r as usize);
        }
        None => b.sync_height(height),
    }
}
