//! The rules-module ABI (D10, SPEC §3.4) and the load-time checks against
//! it, engine-neutral: the `pinball` imports ([`IMPORTS`]), the exports the
//! host calls ([`EXPORTS`]), the `memory` export and the declared resources
//! ([`Resources`]), all read with `wasmparser` directly (no engine types), so
//! every Wasm engine rejects exactly the same modules with exactly the same
//! [`ScriptError`] (#170 KP-076, REQ-WEB-006).
//!
//! [`check_module`] runs after the pre-compile scan
//! ([`super::prescan`]) in the order the native backend has always used:
//! every import, then every export in [`EXPORTS`] order, then `memory`,
//! then the `externref` refusal (the instrumentation does not model it).
//! [`check_resources`] then compares the declared sizes with a
//! [`WasmConfig`]; it runs again when a prepared module is instantiated,
//! because the backend's configuration may differ from the one it was
//! prepared with.
//!
//! The checker never panics, whatever the bytes (R11): a module that does
//! not parse is a [`ScriptError::Load`].

use super::{MAX_TABLE_ELEMENTS, MAX_TABLES, load};
use crate::config::WasmConfig;
use pin_core::ScriptError;
use wasmparser::{
    AbstractHeapType, BlockType, ConstExpr, ExternalKind, FuncType, FunctionBody, HeapType,
    Operator, Parser, Payload, TableInit, TypeRef, ValType,
};

/// The fixed load error for a module that uses `externref` (D10, REQ-WEB-006).
pub(crate) const EXTERNREF_UNSUPPORTED: &str = "module uses externref (not supported)";

/// Import module name.
pub(crate) const MODULE: &str = "pinball";

/// Bytes per Wasm page.
pub(crate) const PAGE: u64 = 65_536;

/// Value types used by the ABI.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum V {
    /// `i32`.
    I32,
    /// `i64`.
    I64,
    /// `f32`.
    F32,
}

use V::{F32, I32, I64};

/// The complete import ABI: `(name, params, results)`, the 18 host
/// functions of the `pinball` module (see [`super::host_core`]).
pub(crate) const IMPORTS: &[(&str, &[V], &[V])] = &[
    ("pulse_coil", &[I32, I32], &[]),
    ("hold_coil", &[I32, I32], &[]),
    ("set_magnet", &[I32, F32], &[]),
    ("set_zipper", &[I32, I32], &[]),
    ("set_diverter", &[I32, I32], &[]),
    ("spawn_ball", &[I32, I32], &[]),
    ("set_lamp", &[I32, F32], &[]),
    ("set_gi_tint", &[F32, F32, F32, F32], &[]),
    ("set_score", &[I32, I64], &[]),
    ("show_scene", &[I32], &[]),
    ("play_sound", &[I32, F32], &[]),
    ("persist_set", &[I32, I64], &[]),
    ("persist_get", &[I32], &[I64]),
    ("switch", &[I32], &[I32]),
    ("tick", &[], &[I64]),
    ("balls_in_play", &[], &[I32]),
    ("random", &[I64, I64], &[I64]),
    ("id_of", &[I32, I32, I32], &[I32]),
];

/// Names of the exported functions the host calls (entry points, then the
/// optional state hooks), in [`EXPORTS`] order. The pre-compile scan
/// refuses re-exported host functions under these names.
pub(crate) const EXPORT_NAMES: [&str; 6] = [
    "on_init",
    "on_tick",
    "on_switch_edge",
    "save_state",
    "restore_state",
    "alloc_state",
];

/// Exported functions: `(name, required, params, results)`.
pub(crate) const EXPORTS: &[(&str, bool, &[V], &[V])] = &[
    (EXPORT_NAMES[0], true, &[], &[]),
    (EXPORT_NAMES[1], true, &[], &[]),
    (EXPORT_NAMES[2], true, &[I32, I32], &[]),
    (EXPORT_NAMES[3], false, &[], &[I64]),
    (EXPORT_NAMES[4], false, &[I32, I32], &[]),
    (EXPORT_NAMES[5], false, &[I32], &[I32]),
];

/// The sizes a module declares for what it defines itself (imported
/// memories and tables are never accepted), as the engine reserves them.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Resources {
    /// Largest initial size of a defined memory, pages (`None`: no memory).
    pub(crate) max_initial_memory_pages: Option<u64>,
    /// Number of defined tables.
    pub(crate) tables: u64,
    /// Largest initial size of a defined table, elements (`None`: no table).
    pub(crate) max_initial_table_elements: Option<u64>,
}

fn val(v: &ValType) -> Option<V> {
    match v {
        ValType::I32 => Some(I32),
        ValType::I64 => Some(I64),
        ValType::F32 => Some(F32),
        _ => None,
    }
}

/// True if `ty` is exactly `params -> results`.
fn sig_is(ty: &FuncType, params: &[V], results: &[V]) -> bool {
    ty.params()
        .iter()
        .map(val)
        .eq(params.iter().copied().map(Some))
        && ty
            .results()
            .iter()
            .map(val)
            .eq(results.iter().copied().map(Some))
}

/// What an export names, as far as the ABI cares.
#[derive(Copy, Clone)]
enum Item {
    /// A function (imported or defined) by index.
    Func(u32),
    /// A memory.
    Memory,
    /// Anything else (table, global, tag).
    Other,
}

/// Checks the imports, the required and optional exports and the `memory`
/// export of the binary module `bin` against the ABI, and returns the
/// resources it declares (see the module docs for the order).
///
/// Errors (texts the native backend has always used):
/// `unsupported import <module>::<name> (only the pinball API is available)`,
/// `missing export <name>`, `export <name> has the wrong type`,
/// `export memory is not a memory`, `missing export memory`, and the
/// parser's message for bytes that do not parse.
///
/// After all of those, a module that uses `externref` anywhere (a value type
/// of a function type, local or global; a block type; a defined table's or an
/// element segment's type; `ref.null extern`; a typed `select`) is refused
/// with the one fixed error `module uses externref (not supported)`
/// ([`EXTERNREF_UNSUPPORTED`]), so the native backend accepts exactly the
/// modules the load-time instrumentation accepts (D10, REQ-WEB-006). A module
/// without `externref` is unaffected. Malformed bodies are not an error here
/// (validation reports them later).
pub(crate) fn check_module(bin: &[u8]) -> Result<Resources, ScriptError> {
    let mut types: Vec<FuncType> = Vec::new();
    // Type index of every function: imported first, then defined.
    let mut funcs: Vec<u32> = Vec::new();
    let mut imports = Vec::new();
    let mut exports: Vec<(&str, Item)> = Vec::new();
    let mut res = Resources::default();
    let mut externref = false;
    for payload in Parser::new(0).parse_all(bin) {
        match payload.map_err(load)? {
            Payload::TypeSection(r) => {
                for t in r.into_iter_err_on_gc_types() {
                    let t = t.map_err(load)?;
                    externref |= t.params().iter().chain(t.results()).any(is_externref);
                    types.push(t);
                }
            }
            Payload::ImportSection(r) => {
                for imp in r.into_imports() {
                    let imp = imp.map_err(load)?;
                    if let TypeRef::Func(t) | TypeRef::FuncExact(t) = imp.ty {
                        funcs.push(t);
                    }
                    imports.push(imp);
                }
            }
            Payload::FunctionSection(r) => {
                for t in r {
                    funcs.push(t.map_err(load)?);
                }
            }
            Payload::MemorySection(r) => {
                for m in r {
                    let m = m.map_err(load)?;
                    res.max_initial_memory_pages =
                        Some(res.max_initial_memory_pages.unwrap_or(0).max(m.initial));
                }
            }
            Payload::TableSection(r) => {
                for t in r {
                    let t = t.map_err(load)?;
                    externref |= t.ty.element_type.is_extern_ref()
                        || matches!(&t.init, TableInit::Expr(e) if expr_externref(e));
                    let t = t.ty;
                    res.tables += 1;
                    res.max_initial_table_elements =
                        Some(res.max_initial_table_elements.unwrap_or(0).max(t.initial));
                }
            }
            Payload::ExportSection(r) => {
                for e in r {
                    let e = e.map_err(load)?;
                    let item = match e.kind {
                        ExternalKind::Func | ExternalKind::FuncExact => Item::Func(e.index),
                        ExternalKind::Memory => Item::Memory,
                        _ => Item::Other,
                    };
                    exports.push((e.name, item));
                }
            }
            Payload::GlobalSection(r) => {
                for g in r.into_iter().flatten() {
                    externref |= is_externref(&g.ty.content_type) || expr_externref(&g.init_expr);
                }
            }
            Payload::ElementSection(r) => {
                for e in r.into_iter().flatten() {
                    externref |= match e.items {
                        wasmparser::ElementItems::Functions(_) => false,
                        wasmparser::ElementItems::Expressions(ty, items) => {
                            ty.is_extern_ref()
                                || items.into_iter().flatten().any(|x| expr_externref(&x))
                        }
                    };
                }
            }
            Payload::CodeSectionEntry(body) => externref |= body_externref(&body),
            _ => {}
        }
    }
    let func_type = |f: u32| funcs.get(f as usize).and_then(|t| types.get(*t as usize));
    for imp in &imports {
        let ok = match imp.ty {
            TypeRef::Func(t) | TypeRef::FuncExact(t) if imp.module == MODULE => {
                types.get(t as usize).is_some_and(|ty| {
                    IMPORTS
                        .iter()
                        .any(|(n, p, r)| *n == imp.name && sig_is(ty, p, r))
                })
            }
            _ => false,
        };
        if !ok {
            return Err(load(format_args!(
                "unsupported import {}::{} (only the pinball API is available)",
                imp.module, imp.name
            )));
        }
    }
    let export = |name: &str| exports.iter().find(|(n, _)| *n == name).map(|e| e.1);
    for (name, required, params, results) in EXPORTS {
        match export(name) {
            None if *required => return Err(load(format_args!("missing export {name}"))),
            None => {}
            Some(Item::Func(f)) if func_type(f).is_some_and(|t| sig_is(t, params, results)) => {}
            Some(_) => return Err(load(format_args!("export {name} has the wrong type"))),
        }
    }
    match export("memory") {
        Some(Item::Memory) => {}
        Some(_) => return Err(load("export memory is not a memory")),
        None => return Err(load("missing export memory")),
    }
    if externref {
        return Err(load(EXTERNREF_UNSUPPORTED));
    }
    Ok(res)
}

/// True for `externref`.
fn is_externref(v: &ValType) -> bool {
    matches!(v, ValType::Ref(r) if r.is_extern_ref())
}

/// True for the `extern` heap types (`ref.null extern`).
fn is_extern_heap(h: &HeapType) -> bool {
    matches!(
        h,
        HeapType::Abstract {
            ty: AbstractHeapType::Extern | AbstractHeapType::NoExtern,
            ..
        }
    )
}

/// True if operator `op` mentions `externref`.
fn op_externref(op: &Operator) -> bool {
    match op {
        Operator::RefNull { hty } => is_extern_heap(hty),
        Operator::TypedSelect { ty } => is_externref(ty),
        Operator::TypedSelectMulti { tys } => tys.iter().any(is_externref),
        Operator::Block { blockty } | Operator::Loop { blockty } | Operator::If { blockty } => {
            matches!(blockty, BlockType::Type(t) if is_externref(t))
        }
        _ => false,
    }
}

/// True if a constant expression mentions `externref`.
fn expr_externref(e: &ConstExpr) -> bool {
    e.get_operators_reader()
        .into_iter()
        .map_while(Result::ok)
        .any(|op| op_externref(&op))
}

/// True if a function body's locals or operators mention `externref`. A body
/// that does not parse is scanned as far as it goes.
fn body_externref(body: &FunctionBody) -> bool {
    if let Ok(locals) = body.get_locals_reader()
        && locals
            .into_iter()
            .map_while(Result::ok)
            .any(|(_, t)| is_externref(&t))
    {
        return true;
    }
    body.get_operators_reader().is_ok_and(|ops| {
        ops.into_iter()
            .map_while(Result::ok)
            .any(|op| op_externref(&op))
    })
}

/// Static checks of the declared resources against `cfg`: the initial
/// memory within [`WasmConfig::memory_limit_bytes`]
/// ([`ScriptError::MemoryLimit`]), at most [`MAX_TABLES`] tables, none
/// starting above [`MAX_TABLE_ELEMENTS`] elements.
pub(crate) fn check_resources(r: &Resources, cfg: &WasmConfig) -> Result<(), ScriptError> {
    if let Some(pages) = r.max_initial_memory_pages {
        let bytes = pages.saturating_mul(PAGE);
        if bytes > cfg.memory_limit_bytes as u64 {
            return Err(ScriptError::MemoryLimit);
        }
    }
    if r.tables > MAX_TABLES as u64 {
        return Err(load(format_args!(
            "module defines {} tables (at most {MAX_TABLES})",
            r.tables
        )));
    }
    if r.max_initial_table_elements.unwrap_or(0) > MAX_TABLE_ELEMENTS as u64 {
        return Err(load(format_args!(
            "a table starts with more than {MAX_TABLE_ELEMENTS} elements"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;
    use wasm_encoder::{
        CodeSection, EntityType, ExportKind, ExportSection, Function, FunctionSection,
        ImportSection, Instruction, MemorySection, MemoryType, Module, RefType, TableSection,
        TableType, TypeSection, ValType as EV,
    };

    /// A module description the tests turn into a binary.
    #[derive(Clone)]
    struct Spec {
        /// Function types; index = type index.
        types: Vec<(Vec<EV>, Vec<EV>)>,
        /// `(module, name, entity)`.
        imports: Vec<(&'static str, &'static str, EntityType)>,
        /// Type index of every defined function.
        funcs: Vec<u32>,
        /// Initial pages of the defined memories.
        memories: Vec<u64>,
        /// Initial elements of the defined tables.
        tables: Vec<u64>,
        /// `(name, kind, index)`.
        exports: Vec<(&'static str, ExportKind, u32)>,
        /// Defined tables of element type `externref` (appended).
        ext_tables: u64,
        /// Defined globals (with a zero-ish initialiser).
        globals: Vec<EV>,
        /// Extra locals of the first defined function.
        locals: Vec<EV>,
        /// Extra instructions at the start of the first defined function.
        body: Vec<Instruction<'static>>,
        /// Add a passive element segment of this reference type.
        elem: Option<RefType>,
    }

    impl Spec {
        fn bytes(&self) -> Vec<u8> {
            let mut m = Module::new();
            let mut types = TypeSection::new();
            for (p, r) in &self.types {
                types.ty().function(p.iter().copied(), r.iter().copied());
            }
            m.section(&types);
            let mut imports = ImportSection::new();
            for (module, name, ty) in &self.imports {
                imports.import(module, name, *ty);
            }
            m.section(&imports);
            let mut funcs = FunctionSection::new();
            for t in &self.funcs {
                funcs.function(*t);
            }
            m.section(&funcs);
            let mut tables = TableSection::new();
            for n in &self.tables {
                tables.table(TableType {
                    element_type: RefType::FUNCREF,
                    table64: false,
                    minimum: *n,
                    maximum: None,
                    shared: false,
                });
            }
            for n in 0..self.ext_tables {
                tables.table(TableType {
                    element_type: RefType::EXTERNREF,
                    table64: false,
                    minimum: n,
                    maximum: None,
                    shared: false,
                });
            }
            m.section(&tables);
            let mut mems = MemorySection::new();
            for p in &self.memories {
                mems.memory(MemoryType {
                    minimum: *p,
                    maximum: None,
                    memory64: false,
                    shared: false,
                    page_size_log2: None,
                });
            }
            m.section(&mems);
            let mut globals = wasm_encoder::GlobalSection::new();
            for g in &self.globals {
                let init = match g {
                    EV::I32 => wasm_encoder::ConstExpr::i32_const(0),
                    _ => wasm_encoder::ConstExpr::ref_null(wasm_encoder::HeapType::EXTERN),
                };
                globals.global(
                    wasm_encoder::GlobalType {
                        val_type: *g,
                        mutable: false,
                        shared: false,
                    },
                    &init,
                );
            }
            m.section(&globals);
            let mut exports = ExportSection::new();
            for (name, kind, i) in &self.exports {
                exports.export(name, *kind, *i);
            }
            m.section(&exports);
            if let Some(rt) = self.elem {
                let mut e = wasm_encoder::ElementSection::new();
                e.segment(wasm_encoder::ElementSegment {
                    mode: wasm_encoder::ElementMode::Passive,
                    elements: wasm_encoder::Elements::Expressions(
                        rt,
                        std::borrow::Cow::Owned(vec![wasm_encoder::ConstExpr::ref_null(
                            rt.heap_type,
                        )]),
                    ),
                });
                m.section(&e);
            }
            let mut code = CodeSection::new();
            for (n, t) in self.funcs.iter().enumerate() {
                let mut f = Function::new(if n == 0 {
                    self.locals.iter().map(|v| (1, *v)).collect::<Vec<_>>()
                } else {
                    Vec::new()
                });
                if n == 0 {
                    for i in &self.body {
                        f.instruction(i);
                    }
                }
                // Return zeros for every result so the body validates.
                for r in &self.types[*t as usize].1 {
                    f.instruction(&match r {
                        EV::I32 => Instruction::I32Const(0),
                        EV::I64 => Instruction::I64Const(0),
                        EV::F32 => Instruction::F32Const(0.0f32.into()),
                        EV::F64 => Instruction::F64Const(0.0f64.into()),
                        _ => Instruction::Unreachable,
                    });
                }
                f.instruction(&Instruction::End);
                code.function(&f);
            }
            m.section(&code);
            m.finish()
        }
    }

    /// The shape of a production rules module: every one of the 18 imports
    /// with its ABI signature, the three entry points and the three state
    /// hooks, one memory and one table.
    fn production() -> Spec {
        let conv = |v: &[V]| -> Vec<EV> {
            v.iter()
                .map(|v| match v {
                    V::I32 => EV::I32,
                    V::I64 => EV::I64,
                    V::F32 => EV::F32,
                })
                .collect()
        };
        let mut types: Vec<(Vec<EV>, Vec<EV>)> =
            IMPORTS.iter().map(|(_, p, r)| (conv(p), conv(r))).collect();
        let mut imports = Vec::new();
        for (i, (name, ..)) in IMPORTS.iter().enumerate() {
            imports.push((MODULE, *name, EntityType::Function(i as u32)));
        }
        let mut funcs = Vec::new();
        let mut exports = vec![("memory", ExportKind::Memory, 0)];
        for (i, (name, _, p, r)) in EXPORTS.iter().enumerate() {
            types.push((conv(p), conv(r)));
            funcs.push((IMPORTS.len() + i) as u32);
            exports.push((*name, ExportKind::Func, (IMPORTS.len() + i) as u32));
        }
        Spec {
            types,
            imports,
            funcs,
            memories: vec![17],
            tables: vec![1],
            exports,
            ext_tables: 0,
            globals: Vec::new(),
            locals: Vec::new(),
            body: Vec::new(),
            elem: None,
        }
    }

    fn err(s: &Spec) -> String {
        match check_module(&s.bytes()) {
            Err(ScriptError::Load(m)) => m,
            other => panic!("expected a load error, got {other:?}"),
        }
    }

    /// D10: a production-shaped module passes and reports its resources.
    #[test]
    fn production_module_is_accepted_d10() {
        let s = production();
        let r = check_module(&s.bytes()).unwrap();
        assert_eq!(
            r,
            Resources {
                max_initial_memory_pages: Some(17),
                tables: 1,
                max_initial_table_elements: Some(1),
            }
        );
        check_resources(&r, &WasmConfig::default()).unwrap();
        // Optional hooks may be absent.
        let mut s = production();
        s.exports.retain(|(n, ..)| !n.ends_with("_state"));
        check_module(&s.bytes()).unwrap();
    }

    /// D10: every required export, `memory` included, must be present.
    #[test]
    fn missing_exports_are_rejected_d10() {
        for name in ["on_init", "on_tick", "on_switch_edge", "memory"] {
            let mut s = production();
            s.exports.retain(|(n, ..)| *n != name);
            assert_eq!(err(&s), format!("missing export {name}"));
        }
    }

    /// D10: an export of the wrong kind or signature is rejected, also for
    /// the optional hooks; `memory` must be a memory.
    #[test]
    fn wrong_export_kind_or_signature_is_rejected_d10() {
        for name in EXPORT_NAMES {
            // A function of the wrong signature (the imported `id_of`,
            // whose type no export has).
            let mut s = production();
            for e in &mut s.exports {
                if e.0 == name {
                    e.2 = 17;
                }
            }
            assert_eq!(err(&s), format!("export {name} has the wrong type"));
            // Not a function at all.
            let mut s = production();
            for e in &mut s.exports {
                if e.0 == name {
                    *e = (name, ExportKind::Memory, 0);
                }
            }
            assert_eq!(err(&s), format!("export {name} has the wrong type"));
        }
        let mut s = production();
        s.exports.retain(|(n, ..)| *n != "memory");
        s.exports.push(("memory", ExportKind::Table, 0));
        assert_eq!(err(&s), "export memory is not a memory");
    }

    /// D10: only `pinball` functions of the ABI with their exact signature
    /// may be imported.
    #[test]
    fn unknown_or_mistyped_imports_are_rejected_d10() {
        let msg = |m: &str, n: &str| {
            format!("unsupported import {m}::{n} (only the pinball API is available)")
        };
        // Unknown name.
        let mut s = production();
        s.imports[3].1 = "fire_everything";
        assert_eq!(err(&s), msg("pinball", "fire_everything"));
        // Other module.
        let mut s = production();
        s.imports[0].0 = "wasi_snapshot_preview1";
        assert_eq!(err(&s), msg("wasi_snapshot_preview1", "pulse_coil"));
        // Wrong signature: `tick` with `pulse_coil`'s type.
        let mut s = production();
        s.imports[14].2 = EntityType::Function(0);
        assert_eq!(err(&s), msg("pinball", "tick"));
        // A float parameter widened to f64.
        let mut s = production();
        s.types[2].0[1] = EV::F64;
        assert_eq!(err(&s), msg("pinball", "set_magnet"));
        // Imported memory, table and global.
        for ty in [
            EntityType::Memory(MemoryType {
                minimum: 1,
                maximum: None,
                memory64: false,
                shared: false,
                page_size_log2: None,
            }),
            EntityType::Table(TableType {
                element_type: RefType::FUNCREF,
                table64: false,
                minimum: 1,
                maximum: None,
                shared: false,
            }),
            EntityType::Global(wasm_encoder::GlobalType {
                val_type: EV::I32,
                mutable: false,
                shared: false,
            }),
        ] {
            let mut s = production();
            s.imports.push(("pinball", "tick", ty));
            assert_eq!(err(&s), msg("pinball", "tick"));
        }
    }

    /// D10: imports are checked before exports, exports in `EXPORTS` order,
    /// `memory` last (the order the native backend reports).
    #[test]
    fn checks_run_in_the_native_order_d10() {
        let mut s = production();
        s.imports[0].1 = "nope";
        s.exports.clear();
        assert!(err(&s).starts_with("unsupported import pinball::nope"));
        let mut s = production();
        s.exports.clear();
        assert_eq!(err(&s), "missing export on_init");
        let mut s = production();
        s.exports
            .retain(|(n, ..)| *n != "on_tick" && *n != "memory");
        assert_eq!(err(&s), "missing export on_tick");
    }

    /// D25, SPEC §3.4: declared memory above the cap is `MemoryLimit`;
    /// too many tables or too large a table is a load error.
    #[test]
    fn over_limit_memory_and_tables_are_rejected_d10() {
        let cfg = WasmConfig {
            memory_limit_bytes: 4 * 65_536,
            fuel_per_callback: 1,
        };
        let mut s = production();
        s.memories = vec![4];
        check_resources(&check_module(&s.bytes()).unwrap(), &cfg).unwrap();
        s.memories = vec![5];
        assert_eq!(
            check_resources(&check_module(&s.bytes()).unwrap(), &cfg),
            Err(ScriptError::MemoryLimit)
        );
        let tables = |n: Vec<u64>| {
            let mut s = production();
            s.memories = vec![1];
            s.tables = n;
            check_resources(&check_module(&s.bytes()).unwrap(), &cfg)
        };
        tables(vec![1; MAX_TABLES]).unwrap();
        assert_eq!(
            tables(vec![1; MAX_TABLES + 1]),
            Err(ScriptError::Load(format!(
                "module defines {} tables (at most {MAX_TABLES})",
                MAX_TABLES + 1
            )))
        );
        tables(vec![MAX_TABLE_ELEMENTS as u64]).unwrap();
        assert_eq!(
            tables(vec![2, MAX_TABLE_ELEMENTS as u64 + 1]),
            Err(ScriptError::Load(format!(
                "a table starts with more than {MAX_TABLE_ELEMENTS} elements"
            )))
        );
        // No memory and no table: nothing to check.
        check_resources(&Resources::default(), &cfg).unwrap();
        let huge = Resources {
            max_initial_memory_pages: Some(u64::MAX),
            ..Resources::default()
        };
        assert_eq!(check_resources(&huge, &cfg), Err(ScriptError::MemoryLimit));
    }

    const EXT: &str = "module uses externref (not supported)";

    /// D10, REQ-WEB-006: `externref` anywhere is the one fixed load error.
    #[test]
    fn externref_is_rejected_with_the_fixed_text_d10_web006() {
        assert_eq!(EXTERNREF_UNSUPPORTED, EXT);
        // (a) a function-type result of a non-imported helper function.
        let mut s = production();
        s.types.push((vec![], vec![EV::Ref(RefType::EXTERNREF)]));
        s.funcs.push(s.types.len() as u32 - 1);
        assert_eq!(err(&s), EXT);
        // (a') a parameter of a helper type.
        let mut s = production();
        s.types.push((vec![EV::Ref(RefType::EXTERNREF)], vec![]));
        assert_eq!(err(&s), EXT);
        // (b) a defined table.
        let mut s = production();
        s.ext_tables = 1;
        assert_eq!(err(&s), EXT);
        // (c) a global.
        let mut s = production();
        s.globals = vec![EV::Ref(RefType::EXTERNREF)];
        assert_eq!(err(&s), EXT);
        // (d) a local.
        let mut s = production();
        s.locals = vec![EV::Ref(RefType::EXTERNREF)];
        assert_eq!(err(&s), EXT);
        // (e) `ref.null extern` in a body.
        let mut s = production();
        s.body = vec![
            Instruction::RefNull(wasm_encoder::HeapType::EXTERN),
            Instruction::Drop,
        ];
        assert_eq!(err(&s), EXT);
        // (f) a typed select, a block type and an element segment.
        let mut s = production();
        s.body = vec![
            Instruction::I32Const(0),
            Instruction::I32Const(0),
            Instruction::I32Const(0),
            Instruction::TypedSelect(EV::Ref(RefType::EXTERNREF)),
            Instruction::Drop,
        ];
        assert_eq!(err(&s), EXT);
        let mut s = production();
        s.body = vec![
            Instruction::Block(wasm_encoder::BlockType::Result(EV::Ref(RefType::EXTERNREF))),
            Instruction::Unreachable,
            Instruction::End,
            Instruction::Drop,
        ];
        assert_eq!(err(&s), EXT);
        let mut s = production();
        s.elem = Some(RefType::EXTERNREF);
        assert_eq!(err(&s), EXT);
    }

    /// D10, REQ-WEB-006: funcref stays accepted, and the existing import and
    /// export errors win over the externref error.
    #[test]
    fn funcref_accepted_and_older_errors_first_d10_web006() {
        let mut s = production();
        s.elem = Some(RefType::FUNCREF);
        s.body = vec![
            Instruction::RefNull(wasm_encoder::HeapType::FUNC),
            Instruction::Drop,
        ];
        check_module(&s.bytes()).unwrap();
        let mut s = production();
        s.ext_tables = 1;
        s.exports.retain(|(n, ..)| *n != "on_tick");
        assert_eq!(err(&s), "missing export on_tick");
        let mut s = production();
        s.ext_tables = 1;
        s.imports[0].1 = "nope";
        assert!(err(&s).starts_with("unsupported import"));
        // An imported function with an externref signature keeps its error.
        let mut s = production();
        s.types.push((vec![EV::Ref(RefType::EXTERNREF)], vec![]));
        s.imports[0].2 = EntityType::Function(s.types.len() as u32 - 1);
        assert_eq!(
            err(&s),
            "unsupported import pinball::pulse_coil (only the pinball API is available)"
        );
    }

    /// D10: bytes that do not parse are a load error.
    #[test]
    fn malformed_bytes_are_load_errors_d10() {
        for b in [&b""[..], b"\0asm", b"\0asm\x01\0\0\0\x01\xff", b"garbage"] {
            assert!(
                matches!(check_module(b), Err(ScriptError::Load(_))),
                "{b:?}"
            );
        }
        // An empty but well-formed module lacks the entry points.
        assert_eq!(
            check_module(b"\0asm\x01\0\0\0"),
            Err(ScriptError::Load("missing export on_init".into()))
        );
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(512))]

        /// R11, D10: the ABI checker never panics on arbitrary bytes, nor
        /// on a production module with random bytes overwritten.
        #[test]
        fn abi_check_never_panics_r11(
            raw in proptest::collection::vec(any::<u8>(), 0..256),
            edits in proptest::collection::vec((any::<usize>(), any::<u8>()), 1..8),
        ) {
            let _ = check_module(&raw);
            let mut with_header = b"\0asm\x01\0\0\0".to_vec();
            with_header.extend_from_slice(&raw);
            let _ = check_module(&with_header);
            let mut m = production().bytes();
            let n = m.len();
            let edits_first = edits[0].0;
            for (i, b) in edits {
                m[i % n] = b;
            }
            let mut x = production();
            x.ext_tables = 1;
            x.locals = vec![EV::Ref(RefType::EXTERNREF)];
            let mut xb = x.bytes();
            let xn = xb.len();
            xb[edits_first % xn] ^= 0x55;
            let _ = check_module(&xb);
            if let Ok(r) = check_module(&m) {
                let _ = check_resources(&r, &WasmConfig::default());
            }
        }
    }
}
