//! Load-time rewriting of a rules module (D10, SPEC §3.4, REQ-WEB-006):
//! the rewritten module carries its own fuel counter, so any engine
//! (wasmtime natively, wasmi in the browser) kills a callback at exactly
//! the point native wasmtime would.
//!
//! **Fuel, wasmtime-exact.** A mutable `i64` global holds the fuel left.
//! The rewriter replays wasmtime 50.0.1's Cranelift fuel accounting
//! (`wasmtime-internal-cranelift-50.0.1/src/func_environ.rs`
//! `fuel_before_op`, `fuel_check`, `pre/post_translate_bulk_op`) over the
//! original operators: the same per-operator costs (`wasmtime-environ`
//! `default_operator_cost`: 0 for nop, drop, block, loop, unreachable,
//! return, else, end; 1 otherwise), the same flush points (call,
//! call_indirect, return, unreachable, loop, if, br*, end, else), the same
//! check points (function entry, loop headers, after a deferred bulk
//! operation) and the same check (trap when the fuel left is `<= 0`), the
//! same size-proportional bulk charges (1 per byte, element or page;
//! constants up to 128 charged up front, larger or run-time sizes charged
//! only after the operation succeeded, then checked), and the same notion
//! of reachability (Cranelift skips unreachable code). Whether a size
//! operand is a compile-time constant is decided like Cranelift's SSA
//! builder would (constants flow through locals; loop-header parameters are
//! unknown inside the loop body). See `fuel` (cost model), `consts`
//! (constant tracking) and `rewrite` (the emitted code).
//!
//! A fuel trap sets the `why` global to `WHY_FUEL` and executes
//! `unreachable`. The host calls `begin(budget)` before each callback and
//! reads `get_fuel()` after it; the fuel the callback used is the
//! difference. The fuel left can end below 0 (the last flush after the
//! last check overdraws, or a fuel trap); wasmtime's `Store::get_fuel`
//! saturates at 0 there, so a host that wants the native "fuel used" clamps
//! the value it reads at 0. Host functions that charge fuel do so through `get_fuel` /
//! `set_fuel`. The engine's own fuel is not used (it is a later backstop).
//!
//! **Call depth.** A mutable `i32` global holds the estimated frame bytes
//! of the active calls. Every defined function adds its weight
//! `16 * (params + locals + max operand stack) + 64` on entry and traps
//! (`why` = [`WHY_DEPTH`]) when the total exceeds the depth limit
//! ([`DEPTH_LIMIT_BYTES`], 256 KiB), and subtracts it on every exit: the
//! body sits in a wrapper block, `return` becomes a branch to it, so
//! fallthrough, `return` and branches to the function label all pass the
//! epilogue. A trap leaves the counter as it was; `begin` resets it. The
//! depth code is not charged and moves no flush or check.
//!
//! **Memory and table caps.** Each memory's maximum becomes
//! `min(declared, MEMORY_CAP_PAGES)` (2 MiB) and each table's
//! `min(declared, TABLE_CAP_ELEMENTS)`; a missing maximum counts as
//! unbounded. `memory.grow` / `table.grow` past the cap then return -1 on
//! every engine, exactly like wasmtime's `StoreLimits` with
//! `trap_on_grow_failure(false)`. The fuel analysis keeps the declared
//! (uncapped) maximum: native wasmtime compiles against the module's own
//! type and applies the cap only at run time.
//!
//! **NaN canonicalisation.** After the float operators Cranelift
//! canonicalises (`add`, `sub`, `mul`, `div`, `min`, `max`, `sqrt`, `ceil`,
//! `floor`, `trunc`, `nearest`, `f32.demote_f64`, `f64.promote_f32`) a NaN
//! result is replaced by the canonical NaN (`0x7fc00000`,
//! `0x7ff8000000000000`) through `x == x ? x : canonical` on a scratch
//! local, so the bits equal wasmtime with `cranelift_nan_canonicalization`
//! on any engine. Other operators (neg, abs, copysign, reinterpret, loads,
//! stores, constants, select) keep their bits, as natively. Uncharged.
//!
//! **Start function.** The start section is removed and the start function
//! exported ([`Names::start`]). The host instantiates (nothing runs), then
//! calls the export; the fuel global starts at [`Config::start_fuel`]
//! (budget - 1, wasmtime's start-up `call` charge), and a fuel or depth trap
//! in the start function leaves `why` readable.
//!
//! **Names.** Every global and function the rewrite exports is called
//! `__khz_<what>`, with `_<n>` appended when the module already exports
//! that name; the module's own exports are kept unchanged.
//!
//! The rewriter never panics and does bounded work on any input: it runs
//! the pre-compile scan (`prescan::check_limits`) first and returns `Err`
//! for anything the scan, the validator or the rewrite rejects.

mod consts;
mod fuel;
mod rewrite;

#[cfg(test)]
mod tests;

use super::prescan::FEATURES;
use rewrite::{ModuleInfo, val_type};
use std::collections::BTreeSet;
use std::ops::Range;
use wasm_encoder::{
    CodeSection, ConstExpr, DataCountSection, ExportKind, ExportSection, Function, FunctionSection,
    GlobalSection, GlobalType, Instruction as I, MemorySection, MemoryType, Module, RawSection,
    RefType, SectionId, TableSection, TableType, TypeSection, ValType as EVal,
};
use wasmparser::{
    FuncToValidate, FunctionBody, Operator, Parser, Payload, ValidPayload, Validator,
    ValidatorResources,
};

/// The `why` global value after a fuel trap.
pub const WHY_FUEL: i32 = 1;

/// The `why` global value after a call-depth trap.
pub const WHY_DEPTH: i32 = 2;

/// Default call-depth limit: 256 KiB of estimated frame bytes (SPEC §3.4).
pub const DEPTH_LIMIT_BYTES: u32 = 262_144;

/// Largest memory maximum after the rewrite, in 64 KiB pages (2 MiB, the
/// engine's memory cap).
pub const MEMORY_CAP_PAGES: u64 = 32;

/// Largest table maximum after the rewrite, in elements (the engine's
/// `MAX_TABLE_ELEMENTS`).
pub const TABLE_CAP_ELEMENTS: u64 = super::MAX_TABLE_ELEMENTS as u64;

/// What to insert.
#[derive(Clone, Debug)]
#[non_exhaustive]
pub struct Config {
    /// Initial value of the fuel global, i.e. the budget the module's start
    /// function (if any) runs with.
    pub start_fuel: i64,
    /// Call-depth limit in estimated frame bytes: a call that takes the
    /// total above it traps with `why` = [`WHY_DEPTH`]. Values above
    /// `i32::MAX` act as `i32::MAX`.
    pub depth_limit: u32,
}

impl Config {
    /// Fuel as the native engine config: `start_fuel = fuel_per_callback -
    /// 1` (wasmtime's start-up code charges 1 for its call of the start
    /// function). A budget above `i64::MAX` saturates.
    #[must_use]
    pub fn engine(fuel_per_callback: u64) -> Self {
        Self {
            start_fuel: i64::try_from(fuel_per_callback)
                .unwrap_or(i64::MAX)
                .saturating_sub(1),
            depth_limit: DEPTH_LIMIT_BYTES,
        }
    }

    /// The same config with a different call-depth limit (estimated frame
    /// bytes; [`DEPTH_LIMIT_BYTES`] by default).
    #[must_use]
    pub fn with_depth_limit(mut self, bytes: u32) -> Self {
        self.depth_limit = bytes;
        self
    }
}

/// Export names of the control globals and helpers (chosen not to collide
/// with the module's own exports: `__khz_<what>`, with `_<n>` appended when
/// that name is taken).
#[derive(Clone, Debug, Default)]
pub struct Names {
    /// Exported mutable `i64` global: the fuel left.
    pub fuel: String,
    /// Exported mutable `i32` global: 0, `WHY_FUEL` after a fuel trap or
    /// `WHY_DEPTH` after a call-depth trap.
    pub why: String,
    /// Exported mutable `i32` global: estimated frame bytes of the active
    /// calls (0 between callbacks; left as it was by a trap).
    pub depth: String,
    /// Exported function `(f64)`: sets the fuel left to the argument
    /// (truncated, saturating), clears `why` and resets the depth counter.
    pub begin: String,
    /// Exported function `() -> f64`: the fuel left (the fuel global; below
    /// 0 after an overdraw).
    pub get_fuel: String,
    /// Exported function `(f64)`: sets the fuel left (host charges go
    /// through `get_fuel` / `set_fuel`).
    pub set_fuel: String,
    /// Exported function `() -> i32`: the `why` global.
    pub get_why: String,
    /// The module's start function, exported instead of run at
    /// instantiation (`None` when the module has no start section). The
    /// host calls it right after instantiating; it runs with the fuel
    /// global's initial value ([`Config::start_fuel`]).
    pub start: Option<String>,
}

/// The rewritten module.
#[derive(Clone, Debug)]
pub struct Instrumented {
    /// Module bytes; they validate and instantiate with the original's
    /// imports.
    pub bytes: Vec<u8>,
    /// Export names of the control globals and helpers.
    pub names: Names,
    /// Fuel checks inserted (function entries, loop headers and after
    /// deferred bulk operations).
    pub checks: u32,
    /// Fuel flushes inserted.
    pub flushes: u32,
    /// Call-depth weight of each defined function (imports excluded), in
    /// function-index order: `16 * (params + locals + max operand stack) +
    /// 64` estimated bytes.
    pub frame_weights: Vec<u32>,
}

/// Counters of what was inserted.
#[derive(Copy, Clone, Debug, Default)]
struct Stats {
    checks: u32,
    flushes: u32,
}

/// Rewrites `bin` (a binary module that passed `abi::check_module` and the
/// pre-scan) so it meters its own fuel exactly like native wasmtime, counts
/// its call depth, caps its memory and tables, canonicalises NaNs and
/// exports its start function (see the module docs).
///
/// # Errors
/// A short message when `bin` is not a binary module, fails the pre-scan or
/// validation, imports anything but functions, declares a memory or table
/// whose initial size exceeds the cap, or cannot be re-encoded.
/// Never panics, whatever the input.
pub fn instrument(bin: &[u8], cfg: &Config) -> Result<Instrumented, String> {
    if !bin.starts_with(b"\0asm") {
        return Err("not a binary wasm module".into());
    }
    // Bounds every count the rewrite's work depends on (R11).
    super::check_limits(bin).map_err(|e| format!("pre-scan: {e}"))?;
    let parsed = parse(bin)?;
    encode(bin, parsed, cfg)
}

/// What [`parse`] reads from the original module. Sections the rewrite
/// does not change are kept as byte ranges and copied verbatim.
struct Parsed<'a> {
    types: Vec<wasmparser::FuncType>,
    import_funcs: u32,
    imports: Option<Range<u64>>,
    defined_types: Vec<u32>,
    /// (type, initialiser without its `end`, if any).
    tables: Vec<(wasmparser::TableType, Option<&'a [u8]>)>,
    memories: Vec<wasmparser::MemoryType>,
    memory_max_bytes: Vec<u64>,
    /// (type, initialiser without its `end`).
    globals: Vec<(GlobalType, &'a [u8])>,
    global_consts: Vec<Option<u64>>,
    exports: Vec<(String, wasmparser::ExternalKind, u32)>,
    start: Option<u32>,
    elements: Option<Range<u64>>,
    data: Option<Range<u64>>,
    data_count: Option<u32>,
    bodies: Vec<(FuncToValidate<ValidatorResources>, FunctionBody<'a>)>,
}

fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}

/// Validates `bin` (the engine's proposals) and collects its sections.
/// Custom sections are dropped.
fn parse(bin: &[u8]) -> Result<Parsed<'_>, String> {
    let mut validator = Validator::new_with_features(FEATURES);
    let mut p = Parsed {
        types: Vec::new(),
        import_funcs: 0,
        imports: None,
        defined_types: Vec::new(),
        tables: Vec::new(),
        memories: Vec::new(),
        memory_max_bytes: Vec::new(),
        globals: Vec::new(),
        global_consts: Vec::new(),
        exports: Vec::new(),
        start: None,
        elements: None,
        data: None,
        data_count: None,
        bodies: Vec::new(),
    };
    for payload in Parser::new(0).parse_all(bin) {
        let payload = payload.map_err(err)?;
        if let ValidPayload::Func(f, b) = validator.payload(&payload).map_err(err)? {
            p.bodies.push((f, b));
        }
        match payload {
            Payload::TypeSection(r) => {
                for t in r.into_iter_err_on_gc_types() {
                    let t = t.map_err(err)?;
                    for v in t.params().iter().chain(t.results()) {
                        rewrite::reject_extern(*v)?;
                    }
                    p.types.push(t);
                }
            }
            Payload::ImportSection(r) => {
                p.imports = Some(r.range());
                for imp in r.into_imports() {
                    match imp.map_err(err)?.ty {
                        wasmparser::TypeRef::Func(_) => {
                            p.import_funcs = p.import_funcs.saturating_add(1);
                        }
                        _ => return Err("only function imports are supported".into()),
                    }
                }
            }
            Payload::FunctionSection(r) => {
                for t in r {
                    p.defined_types.push(t.map_err(err)?);
                }
            }
            Payload::TableSection(r) => {
                for t in r {
                    let t = t.map_err(err)?;
                    rewrite::reject_extern(wasmparser::ValType::Ref(t.ty.element_type))?;
                    let init = match t.init {
                        wasmparser::TableInit::RefNull => None,
                        wasmparser::TableInit::Expr(e) => Some(without_end(&e)?),
                    };
                    p.tables.push((t.ty, init));
                }
            }
            Payload::MemorySection(r) => {
                for m in r {
                    let m = m.map_err(err)?;
                    // The declared maximum, not the cap: native wasmtime
                    // compiles against the module's own type.
                    p.memory_max_bytes
                        .push(fuel::memory_max_bytes(m.initial, m.maximum));
                    p.memories.push(m);
                }
            }
            Payload::GlobalSection(r) => {
                for g in r {
                    let g = g.map_err(err)?;
                    rewrite::reject_extern(g.ty.content_type)?;
                    p.global_consts.push(global_const(&g)?);
                    let expr = without_end(&g.init_expr)?;
                    let ty = GlobalType {
                        val_type: val_type(g.ty.content_type)?,
                        mutable: g.ty.mutable,
                        shared: false,
                    };
                    p.globals.push((ty, expr));
                }
            }
            Payload::ExportSection(r) => {
                for e in r {
                    let e = e.map_err(err)?;
                    p.exports.push((e.name.to_owned(), e.kind, e.index));
                }
            }
            Payload::StartSection { func, .. } => p.start = Some(func),
            Payload::ElementSection(r) => {
                p.elements = Some(r.range());
                for e in r {
                    if let wasmparser::ElementItems::Expressions(ty, _) = e.map_err(err)?.items {
                        rewrite::reject_extern(wasmparser::ValType::Ref(ty))?;
                    }
                }
            }
            Payload::DataSection(r) => p.data = Some(r.range()),
            Payload::DataCountSection { count, .. } => p.data_count = Some(count),
            _ => {}
        }
    }
    if p.bodies.len() != p.defined_types.len() {
        return Err("function and code sections disagree".into());
    }
    Ok(p)
}

/// The bytes of a constant expression without its final `end`.
fn without_end<'a>(e: &wasmparser::ConstExpr<'a>) -> Result<&'a [u8], String> {
    let mut r = e.get_binary_reader();
    let bytes = r.read_bytes(r.bytes_remaining()).map_err(err)?;
    match bytes.split_last() {
        Some((0x0b, expr)) => Ok(expr),
        _ => Err("constant expression without end".into()),
    }
}

/// The table section with every maximum capped at [`TABLE_CAP_ELEMENTS`].
fn capped_tables(
    tables: &[(wasmparser::TableType, Option<&[u8]>)],
) -> Result<TableSection, String> {
    let mut out = TableSection::new();
    for (t, init) in tables {
        let maximum = t
            .maximum
            .map_or(TABLE_CAP_ELEMENTS, |m| m.min(TABLE_CAP_ELEMENTS));
        if t.initial > maximum {
            return Err(format!(
                "table of {} elements exceeds the cap of {TABLE_CAP_ELEMENTS}",
                t.initial
            ));
        }
        let ty = TableType {
            element_type: RefType::FUNCREF,
            table64: t.table64,
            minimum: t.initial,
            maximum: Some(maximum),
            shared: t.shared,
        };
        match init {
            None => out.table(ty),
            Some(e) => out.table_with_init(ty, &ConstExpr::raw(e.iter().copied())),
        };
    }
    Ok(out)
}

/// The memory section with every maximum capped at [`MEMORY_CAP_PAGES`].
fn capped_memories(memories: &[wasmparser::MemoryType]) -> Result<MemorySection, String> {
    let mut out = MemorySection::new();
    for m in memories {
        let maximum = m
            .maximum
            .map_or(MEMORY_CAP_PAGES, |x| x.min(MEMORY_CAP_PAGES));
        if m.initial > maximum {
            return Err(format!(
                "memory of {} pages exceeds the cap of {MEMORY_CAP_PAGES} pages",
                m.initial
            ));
        }
        out.memory(MemoryType {
            minimum: m.initial,
            maximum: Some(maximum),
            memory64: m.memory64,
            shared: m.shared,
            page_size_log2: m.page_size_log2,
        });
    }
    Ok(out)
}

/// wasmtime's `ConstExpr::const_eval` for an immutable global: `Some` bits
/// when the initialiser is exactly one `i32.const` (zero-extended) or
/// `i64.const`; Cranelift then emits `global.get` as that constant.
fn global_const(g: &wasmparser::Global<'_>) -> Result<Option<u64>, String> {
    if g.ty.mutable {
        return Ok(None);
    }
    let mut r = g.init_expr.get_operators_reader();
    let first = r.read().map_err(err)?;
    let second = if r.eof() {
        None
    } else {
        Some(r.read().map_err(err)?)
    };
    Ok(match (first, second, r.eof()) {
        (Operator::I32Const { value }, Some(Operator::End), true) => {
            Some(u64::from(value.cast_unsigned()))
        }
        (Operator::I64Const { value }, Some(Operator::End), true) => Some(value.cast_unsigned()),
        _ => None,
    })
}

/// Picks `base`, or `base_<n>` for the smallest `n` that is free, and
/// marks it taken.
fn pick(taken: &mut BTreeSet<String>, base: &str) -> String {
    let mut name = base.to_owned();
    let mut k = 0u32;
    while taken.contains(&name) {
        k = k.saturating_add(1);
        name = format!("{base}_{k}");
    }
    taken.insert(name.clone());
    name
}

fn len_u32(n: usize, what: &str) -> Result<u32, String> {
    u32::try_from(n).map_err(|_| format!("too many {what}"))
}

/// A section copied verbatim.
fn raw<'a>(bin: &'a [u8], id: SectionId, range: Option<&Range<u64>>) -> Option<RawSection<'a>> {
    let r = range?;
    let data = bin.get(usize::try_from(r.start).ok()?..usize::try_from(r.end).ok()?)?;
    Some(RawSection { id: id as u8, data })
}

/// Emits the rewritten module: unchanged sections verbatim, the type,
/// function, global, export and code sections rebuilt with the additions.
#[allow(clippy::too_many_lines)]
fn encode(bin: &[u8], p: Parsed<'_>, cfg: &Config) -> Result<Instrumented, String> {
    let n_def = len_u32(p.defined_types.len(), "functions")?;
    let helper_base = p
        .import_funcs
        .checked_add(n_def)
        .filter(|b| b.checked_add(3).is_some())
        .ok_or("too many functions")?;
    let n_globals = len_u32(p.globals.len(), "globals")?;

    // Types: the originals, then the helpers' and the wrapper blocks'.
    let mut types_out: Vec<(Vec<EVal>, Vec<EVal>)> = Vec::new();
    for t in &p.types {
        let params = t
            .params()
            .iter()
            .map(|v| val_type(*v))
            .collect::<Result<Vec<_>, _>>()?;
        let results = t
            .results()
            .iter()
            .map(|v| val_type(*v))
            .collect::<Result<Vec<_>, _>>()?;
        types_out.push((params, results));
    }
    let add_ty =
        |types_out: &mut Vec<(Vec<EVal>, Vec<EVal>)>, params: &[EVal], results: &[EVal]| {
            types_out.push((params.to_vec(), results.to_vec()));
            len_u32(types_out.len().saturating_sub(1), "types")
        };
    let t_set = add_ty(&mut types_out, &[EVal::F64], &[])?;
    let t_get = add_ty(&mut types_out, &[], &[EVal::F64])?;
    let t_why = add_ty(&mut types_out, &[], &[EVal::I32])?;
    let mut result_types: Vec<(Vec<EVal>, u32)> = Vec::new();
    for &t in &p.defined_types {
        let ft = p
            .types
            .get(t as usize)
            .ok_or("function type out of range")?;
        if ft.results().len() > 1 {
            let res = ft
                .results()
                .iter()
                .map(|v| val_type(*v))
                .collect::<Result<Vec<_>, _>>()?;
            if !result_types.iter().any(|(r, _)| *r == res) {
                let idx = add_ty(&mut types_out, &[], &res)?;
                result_types.push((res, idx));
            }
        }
    }
    let mut ty = TypeSection::new();
    for (params, results) in &types_out {
        ty.ty()
            .function(params.iter().copied(), results.iter().copied());
    }

    let mut funcs = FunctionSection::new();
    for &t in &p.defined_types {
        funcs.function(t);
    }
    funcs.function(t_set); // begin
    funcs.function(t_get); // get_fuel
    funcs.function(t_set); // set_fuel
    funcs.function(t_why); // get_why

    let mut glob = GlobalSection::new();
    for (gt, expr) in &p.globals {
        glob.global(*gt, &ConstExpr::raw(expr.iter().copied()));
    }
    let g_fuel = n_globals;
    let g_why = n_globals.checked_add(1).ok_or("too many globals")?;
    let g_depth = n_globals.checked_add(2).ok_or("too many globals")?;
    let mutable = |val_type| GlobalType {
        val_type,
        mutable: true,
        shared: false,
    };
    glob.global(mutable(EVal::I64), &ConstExpr::i64_const(cfg.start_fuel));
    glob.global(mutable(EVal::I32), &ConstExpr::i32_const(0));
    glob.global(mutable(EVal::I32), &ConstExpr::i32_const(0));

    let mut exp = ExportSection::new();
    let mut taken: BTreeSet<String> = BTreeSet::new();
    for (n, k, i) in &p.exports {
        let kind = match k {
            wasmparser::ExternalKind::Func | wasmparser::ExternalKind::FuncExact => {
                ExportKind::Func
            }
            wasmparser::ExternalKind::Table => ExportKind::Table,
            wasmparser::ExternalKind::Memory => ExportKind::Memory,
            wasmparser::ExternalKind::Global => ExportKind::Global,
            wasmparser::ExternalKind::Tag => ExportKind::Tag,
        };
        exp.export(n, kind, *i);
        taken.insert(n.clone());
    }
    let names = Names {
        fuel: pick(&mut taken, "__khz_fuel"),
        why: pick(&mut taken, "__khz_why"),
        depth: pick(&mut taken, "__khz_depth"),
        begin: pick(&mut taken, "__khz_begin"),
        get_fuel: pick(&mut taken, "__khz_get_fuel"),
        set_fuel: pick(&mut taken, "__khz_set_fuel"),
        get_why: pick(&mut taken, "__khz_get_why"),
        start: p.start.map(|_| pick(&mut taken, "__khz_start")),
    };
    exp.export(&names.fuel, ExportKind::Global, g_fuel);
    exp.export(&names.why, ExportKind::Global, g_why);
    exp.export(&names.depth, ExportKind::Global, g_depth);
    exp.export(&names.begin, ExportKind::Func, helper_base);
    exp.export(&names.get_fuel, ExportKind::Func, helper_base + 1);
    exp.export(&names.set_fuel, ExportKind::Func, helper_base + 2);
    exp.export(&names.get_why, ExportKind::Func, helper_base + 3);
    if let (Some(s), Some(name)) = (p.start, &names.start) {
        exp.export(name, ExportKind::Func, s);
    }

    let info = ModuleInfo {
        types: p.types.clone(),
        global_consts: p.global_consts.clone(),
        memory_max_bytes: p.memory_max_bytes.clone(),
        result_types,
        g_fuel,
        g_why,
        g_depth,
        depth_limit: i32::try_from(cfg.depth_limit).unwrap_or(i32::MAX),
    };
    let mut code = CodeSection::new();
    let mut stats = Stats::default();
    let mut frame_weights = Vec::with_capacity(p.bodies.len());
    for ((f, body), &t) in p.bodies.into_iter().zip(&p.defined_types) {
        let fty = info
            .types
            .get(t as usize)
            .ok_or("function type out of range")?;
        let (func, weight) = rewrite::rewrite_body(&info, bin, f, &body, fty, &mut stats)?;
        code.function(&func);
        frame_weights.push(weight);
    }
    helpers(&mut code, g_fuel, g_why, g_depth);

    let mut module = Module::new();
    module.section(&ty);
    if let Some(s) = raw(bin, SectionId::Import, p.imports.as_ref()) {
        module.section(&s);
    }
    module.section(&funcs);
    if !p.tables.is_empty() {
        module.section(&capped_tables(&p.tables)?);
    }
    if !p.memories.is_empty() {
        module.section(&capped_memories(&p.memories)?);
    }
    module.section(&glob);
    module.section(&exp);
    // No start section: the start function is exported (`Names::start`).
    if let Some(s) = raw(bin, SectionId::Element, p.elements.as_ref()) {
        module.section(&s);
    }
    if let Some(count) = p.data_count {
        module.section(&DataCountSection { count });
    }
    module.section(&code);
    if let Some(s) = raw(bin, SectionId::Data, p.data.as_ref()) {
        module.section(&s);
    }
    Ok(Instrumented {
        bytes: module.finish(),
        names,
        checks: stats.checks,
        flushes: stats.flushes,
        frame_weights,
    })
}

/// The four helper bodies, in export order after the module's functions:
/// `begin`, `get_fuel`, `set_fuel`, `get_why`.
fn helpers(code: &mut CodeSection, g_fuel: u32, g_why: u32, g_depth: u32) {
    let mut f = Function::new([]);
    f.instruction(&I::LocalGet(0));
    f.instruction(&I::I64TruncSatF64S);
    f.instruction(&I::GlobalSet(g_fuel));
    f.instruction(&I::I32Const(0));
    f.instruction(&I::GlobalSet(g_why));
    f.instruction(&I::I32Const(0));
    f.instruction(&I::GlobalSet(g_depth));
    f.instruction(&I::End);
    code.function(&f);
    let mut f = Function::new([]);
    f.instruction(&I::GlobalGet(g_fuel));
    f.instruction(&I::F64ConvertI64S);
    f.instruction(&I::End);
    code.function(&f);
    let mut f = Function::new([]);
    f.instruction(&I::LocalGet(0));
    f.instruction(&I::I64TruncSatF64S);
    f.instruction(&I::GlobalSet(g_fuel));
    f.instruction(&I::End);
    code.function(&f);
    let mut f = Function::new([]);
    f.instruction(&I::GlobalGet(g_why));
    f.instruction(&I::End);
    code.function(&f);
}
