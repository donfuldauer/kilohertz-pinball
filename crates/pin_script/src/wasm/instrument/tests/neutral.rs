//! Engine-free tests: the public API, section preservation, validation,
//! determinism, name picking, and that arbitrary bytes never panic (R11).

use super::super::rewrite::{Width, frame_weight, nan_width};
use super::super::{Config, WHY_DEPTH, WHY_FUEL, global_const, instrument, pick};
use proptest::prelude::*;
use std::collections::BTreeSet;
use wasm_encoder::{
    CodeSection, ConstExpr, DataCountSection, DataSection, ElementSection, Elements, EntityType,
    ExportKind, ExportSection, Function, FunctionSection, GlobalSection, GlobalType, ImportSection,
    Instruction as I, MemArg, MemorySection, MemoryType, Module, RefType, StartSection,
    TableSection, TableType, TypeSection, ValType,
};
use wasmparser::{Parser, Payload, Validator};

fn validate(bytes: &[u8]) {
    Validator::new_with_features(super::super::FEATURES)
        .validate_all(bytes)
        .expect("output validates");
}

/// A module with every section the rewriter must keep: types, imports,
/// functions, a table with an active element segment, a memory, globals,
/// exports, a start function, a data count and active and passive data.
/// `body` is the code of the exported function `run` (type 1, `(i32) ->
/// i32`).
fn sample(body: &[I<'_>], extra_exports: &[&str]) -> Vec<u8> {
    let mut m = Module::new();
    let mut t = TypeSection::new();
    t.ty().function([], []);
    t.ty().function([ValType::I32], [ValType::I32]);
    t.ty().function([], [ValType::I32, ValType::I64]);
    m.section(&t);
    let mut imp = ImportSection::new();
    imp.import("pinball", "random", EntityType::Function(0));
    m.section(&imp);
    let mut f = FunctionSection::new();
    f.function(0); // start
    f.function(1); // run
    f.function(2); // multi
    m.section(&f);
    let mut tab = TableSection::new();
    tab.table(TableType {
        element_type: RefType::FUNCREF,
        minimum: 2,
        maximum: Some(4),
        table64: false,
        shared: false,
    });
    m.section(&tab);
    let mut mem = MemorySection::new();
    mem.memory(MemoryType {
        minimum: 1,
        maximum: Some(2),
        memory64: false,
        shared: false,
        page_size_log2: None,
    });
    m.section(&mem);
    let mut g = GlobalSection::new();
    g.global(
        GlobalType {
            val_type: ValType::I32,
            mutable: true,
            shared: false,
        },
        &ConstExpr::i32_const(3),
    );
    g.global(
        GlobalType {
            val_type: ValType::I32,
            mutable: false,
            shared: false,
        },
        &ConstExpr::i32_const(100),
    );
    m.section(&g);
    let mut e = ExportSection::new();
    e.export("run", ExportKind::Func, 2);
    e.export("multi", ExportKind::Func, 3);
    e.export("memory", ExportKind::Memory, 0);
    e.export("g", ExportKind::Global, 0);
    for (i, name) in extra_exports.iter().enumerate() {
        e.export(name, ExportKind::Global, u32::try_from(i % 2).unwrap_or(0));
    }
    m.section(&e);
    m.section(&StartSection { function_index: 1 });
    let mut el = ElementSection::new();
    el.active(
        Some(0),
        &ConstExpr::i32_const(0),
        Elements::Functions(std::borrow::Cow::Borrowed(&[2, 3])),
    );
    m.section(&el);
    m.section(&DataCountSection { count: 2 });
    let mut code = CodeSection::new();
    let mut start = Function::new([]);
    start.instruction(&I::I32Const(1));
    start.instruction(&I::GlobalSet(0));
    start.instruction(&I::End);
    code.function(&start);
    let mut run = Function::new([(2, ValType::I32)]);
    for i in body {
        run.instruction(i);
    }
    code.function(&run);
    let mut multi = Function::new([]);
    multi.instruction(&I::I32Const(1));
    multi.instruction(&I::I64Const(2));
    multi.instruction(&I::End);
    code.function(&multi);
    m.section(&code);
    let mut d = DataSection::new();
    d.active(0, &ConstExpr::i32_const(16), b"abc".iter().copied());
    d.passive(b"passive".iter().copied());
    m.section(&d);
    m.finish()
}

fn simple_body() -> Vec<I<'static>> {
    vec![
        I::LocalGet(0),
        I::If(wasm_encoder::BlockType::Empty),
        I::Call(0),
        I::End,
        I::Loop(wasm_encoder::BlockType::Empty),
        I::LocalGet(1),
        I::I32Const(1),
        I::I32Add,
        I::LocalTee(1),
        I::I32Const(5),
        I::I32LtU,
        I::BrIf(0),
        I::End,
        I::I32Const(0),
        I::I32Const(7),
        I::I32Const(200),
        I::MemoryFill(0),
        I::I32Const(0),
        I::I32Const(0),
        I::LocalGet(0),
        I::MemoryInit {
            mem: 0,
            data_index: 1,
        },
        I::GlobalGet(1),
        I::MemoryGrow(0),
        I::Drop,
        I::I32Const(0),
        I::I32Load(MemArg {
            offset: 0,
            align: 2,
            memory_index: 0,
        }),
        I::End,
    ]
}

/// SPEC §3.4 / D10: the engine config charges the start-up call (1).
#[test]
fn config_engine_req_web_006() {
    assert_eq!(Config::engine(100_000).start_fuel, 99_999);
    assert_eq!(Config::engine(1).start_fuel, 0);
    assert_eq!(Config::engine(0).start_fuel, -1);
    assert_eq!(Config::engine(u64::MAX).start_fuel, i64::MAX - 1);
    assert_eq!(WHY_FUEL, 1);
    assert_eq!(WHY_DEPTH, 2);
}

/// REQ-WEB-006: every section survives, the helpers and globals are added
/// under the documented names, and the output validates.
#[test]
fn sections_preserved_req_web_006() {
    let bin = sample(&simple_body(), &[]);
    validate(&bin);
    let out = instrument(&bin, &Config::engine(100_000)).expect("instrument");
    validate(&out.bytes);
    assert_eq!(out.names.fuel, "__khz_fuel");
    assert_eq!(out.names.why, "__khz_why");
    assert_eq!(out.names.begin, "__khz_begin");
    assert_eq!(out.names.get_fuel, "__khz_get_fuel");
    assert_eq!(out.names.set_fuel, "__khz_set_fuel");
    assert_eq!(out.names.get_why, "__khz_get_why");
    assert_eq!(out.names.depth, "__khz_depth");
    assert_eq!(out.names.start.as_deref(), Some("__khz_start"));
    // Entries of 3 functions, one loop header, one deferred fill (200)
    // and one deferred memory.init (run-time size); the grow by an
    // immutable constant global (100) is charged up front.
    assert_eq!(out.checks, 3 + 1 + 1 + 1);
    assert!(out.flushes > 0);

    let mut seen = BTreeSet::new();
    let mut exports = Vec::new();
    let mut funcs = 0;
    let mut globals = 0;
    let mut start = None;
    let mut data = 0;
    let mut elements = 0;
    let mut imports = Vec::new();
    let mut data_count = None;
    for p in Parser::new(0).parse_all(&out.bytes) {
        match p.expect("parse") {
            Payload::TypeSection(_) => {
                seen.insert("type");
            }
            Payload::ImportSection(r) => {
                for i in r.into_imports() {
                    let i = i.expect("import");
                    imports.push((i.module.to_owned(), i.name.to_owned()));
                }
            }
            Payload::FunctionSection(r) => funcs = r.count(),
            Payload::TableSection(_) => {
                seen.insert("table");
            }
            Payload::MemorySection(_) => {
                seen.insert("memory");
            }
            Payload::GlobalSection(r) => globals = r.count(),
            Payload::ExportSection(r) => {
                for e in r {
                    let e = e.expect("export");
                    exports.push((e.name.to_owned(), e.index));
                }
            }
            Payload::StartSection { func, .. } => start = Some(func),
            Payload::ElementSection(r) => elements = r.count(),
            Payload::DataCountSection { count, .. } => data_count = Some(count),
            Payload::DataSection(r) => data = r.count(),
            _ => {}
        }
    }
    assert_eq!(seen.len(), 3);
    assert_eq!(imports, vec![("pinball".to_owned(), "random".to_owned())]);
    assert_eq!(funcs, 3 + 4);
    assert_eq!(globals, 2 + 3);
    // S4-4: the start section is gone; the start function is exported.
    assert_eq!(start, None);
    assert_eq!(elements, 1);
    assert_eq!(data_count, Some(2));
    assert_eq!(data, 2);
    for (name, idx) in [("run", 2), ("multi", 3), ("memory", 0), ("g", 0)] {
        assert!(exports.contains(&(name.to_owned(), idx)), "{name}");
    }
    for (name, idx) in [
        ("__khz_fuel", 2),
        ("__khz_why", 3),
        ("__khz_begin", 4),
        ("__khz_get_fuel", 5),
        ("__khz_set_fuel", 6),
        ("__khz_get_why", 7),
        ("__khz_depth", 4),
        ("__khz_start", 1),
    ] {
        assert!(exports.contains(&(name.to_owned(), idx)), "{name}");
    }
}

/// R3: the same module and config always give the same bytes.
#[test]
fn deterministic_req_web_006() {
    let bin = sample(&simple_body(), &[]);
    let a = instrument(&bin, &Config::engine(100_000)).expect("a");
    let b = instrument(&bin, &Config::engine(100_000)).expect("b");
    assert_eq!(a.bytes, b.bytes);
    assert_eq!((a.checks, a.flushes), (b.checks, b.flushes));
    let c = instrument(&bin, &Config::engine(7)).expect("c");
    assert_ne!(a.bytes, c.bytes);
}

/// Export names never collide with the module's own.
#[test]
fn names_avoid_collisions() {
    let bin = sample(
        &simple_body(),
        &["__khz_fuel", "__khz_fuel_1", "__khz_begin", "__khz_get_why"],
    );
    let out = instrument(&bin, &Config::engine(100)).expect("instrument");
    validate(&out.bytes);
    assert_eq!(out.names.fuel, "__khz_fuel_2");
    assert_eq!(out.names.begin, "__khz_begin_1");
    assert_eq!(out.names.get_why, "__khz_get_why_1");
    assert_eq!(out.names.why, "__khz_why");
    let mut taken = BTreeSet::from(["x".to_owned(), "x_1".to_owned()]);
    assert_eq!(pick(&mut taken, "x"), "x_2");
    assert_eq!(pick(&mut taken, "x"), "x_3");
    assert_eq!(pick(&mut taken, "y"), "y");
}

/// Issue deliverable (renaming): every instrumentation export, the new
/// depth and start ones included, moves to `__khz_<what>_<n>` when the
/// module already uses the name; the module's own exports are all kept with
/// their kinds and indices, and every export name is unique.
#[test]
fn renaming_keeps_module_exports_req_web_006() {
    let own = [
        "__khz_depth",
        "__khz_depth_1",
        "__khz_start",
        "__khz_why",
        "__khz_set_fuel",
        "__khz_get_fuel_1",
        "__khz_get_fuel",
    ];
    let bin = sample(&simple_body(), &own);
    let before = exports_of(&bin);
    let out = instrument(&bin, &Config::engine(100)).expect("instrument");
    validate(&out.bytes);
    let n = &out.names;
    assert_eq!(n.depth, "__khz_depth_2");
    assert_eq!(n.start.as_deref(), Some("__khz_start_1"));
    assert_eq!(n.why, "__khz_why_1");
    assert_eq!(n.set_fuel, "__khz_set_fuel_1");
    assert_eq!(n.get_fuel, "__khz_get_fuel_2");
    assert_eq!(n.fuel, "__khz_fuel");
    let after = exports_of(&out.bytes);
    for e in &before {
        assert!(after.contains(e), "{e:?} kept");
    }
    let names: BTreeSet<&String> = after.iter().map(|(name, ..)| name).collect();
    assert_eq!(names.len(), after.len(), "unique export names");
    assert_eq!(after.len(), before.len() + 8);
}

/// (name, kind, index) of every export.
fn exports_of(bin: &[u8]) -> Vec<(String, u8, u32)> {
    let mut v = Vec::new();
    for p in Parser::new(0).parse_all(bin) {
        if let Payload::ExportSection(r) = p.expect("parse") {
            for e in r {
                let e = e.expect("export");
                v.push((e.name.to_owned(), e.kind as u8, e.index));
            }
        }
    }
    v
}

/// S4-3: the weight formula, saturating.
#[test]
fn frame_weight_formula() {
    assert_eq!(frame_weight(0, 0), 64);
    assert_eq!(frame_weight(1, 2), 112);
    assert_eq!(frame_weight(17, 2), 368);
    assert_eq!(frame_weight(u32::MAX, 1), u32::MAX);
}

/// The canonicalised operator set (Cranelift `is_fp_arith`) and nothing
/// else.
#[test]
fn nan_operator_set() {
    use wasmparser::Operator as O;
    let f32s = [
        O::F32Add,
        O::F32Sub,
        O::F32Mul,
        O::F32Div,
        O::F32Min,
        O::F32Max,
        O::F32Sqrt,
        O::F32Ceil,
        O::F32Floor,
        O::F32Trunc,
        O::F32Nearest,
        O::F32DemoteF64,
    ];
    let f64s = [
        O::F64Add,
        O::F64Sub,
        O::F64Mul,
        O::F64Div,
        O::F64Min,
        O::F64Max,
        O::F64Sqrt,
        O::F64Ceil,
        O::F64Floor,
        O::F64Trunc,
        O::F64Nearest,
        O::F64PromoteF32,
    ];
    for op in &f32s {
        assert_eq!(nan_width(op), Some(Width::F32), "{op:?}");
    }
    for op in &f64s {
        assert_eq!(nan_width(op), Some(Width::F64), "{op:?}");
    }
    for op in [
        O::F32Neg,
        O::F32Abs,
        O::F32Copysign,
        O::F64Neg,
        O::F64Abs,
        O::F64Copysign,
        O::F32ReinterpretI32,
        O::F64ReinterpretI64,
        O::F32ConvertI32S,
        O::F64ConvertI64U,
        O::Select,
        O::I32Add,
        O::F32Eq,
    ] {
        assert_eq!(nan_width(&op), None, "{op:?}");
    }
}

/// Errors, never panics, for inputs the rewriter does not take.
#[test]
fn rejects_bad_input() {
    assert!(instrument(b"", &Config::engine(1)).is_err());
    assert!(instrument(b"(module)", &Config::engine(1)).is_err());
    assert!(instrument(b"\0asm\x02\0\0\0", &Config::engine(1)).is_err());
    // A global import (outside the ABI).
    let mut m = Module::new();
    let mut imp = ImportSection::new();
    imp.import(
        "pinball",
        "g",
        EntityType::Global(GlobalType {
            val_type: ValType::I32,
            mutable: false,
            shared: false,
        }),
    );
    m.section(&imp);
    assert!(instrument(&m.finish(), &Config::engine(1)).is_err());
    // Invalid code (the validator's error is passed on).
    let mut m = Module::new();
    let mut t = TypeSection::new();
    t.ty().function([], []);
    m.section(&t);
    let mut f = FunctionSection::new();
    f.function(0);
    m.section(&f);
    let mut code = CodeSection::new();
    let mut body = Function::new([]);
    body.instruction(&I::I32Add);
    body.instruction(&I::End);
    code.function(&body);
    m.section(&code);
    assert!(instrument(&m.finish(), &Config::engine(1)).is_err());
    // Too large for the pre-scan.
    let mut big = b"\0asm\x01\0\0\0".to_vec();
    big.resize(2 * 1024 * 1024, 0);
    let e = instrument(&big, &Config::engine(1)).expect_err("too big");
    assert!(e.starts_with("pre-scan"), "{e}");
}

/// `externref` anywhere (types, tables, globals, locals, `ref.null
/// extern`, typed `select`) is rejected: wasmtime translates it with
/// garbage-collector barriers the constant model does not replay.
#[test]
fn rejects_externref() {
    let func_with = |locals: Vec<(u32, ValType)>, body: &[I<'_>], params: Vec<ValType>| {
        let mut m = Module::new();
        let mut t = TypeSection::new();
        t.ty().function(params, []);
        m.section(&t);
        let mut f = FunctionSection::new();
        f.function(0);
        m.section(&f);
        let mut code = CodeSection::new();
        let mut func = Function::new(locals);
        for i in body {
            func.instruction(i);
        }
        code.function(&func);
        m.section(&code);
        m.finish()
    };
    let ok = func_with(vec![(1, ValType::FUNCREF)], &[I::End], vec![]);
    assert!(instrument(&ok, &Config::engine(10)).is_ok());
    for bin in [
        func_with(vec![(1, ValType::EXTERNREF)], &[I::End], vec![]),
        func_with(vec![], &[I::End], vec![ValType::EXTERNREF]),
        func_with(
            vec![],
            &[I::RefNull(wasm_encoder::HeapType::EXTERN), I::Drop, I::End],
            vec![],
        ),
        func_with(
            vec![],
            &[
                I::RefNull(wasm_encoder::HeapType::FUNC),
                I::RefNull(wasm_encoder::HeapType::FUNC),
                I::I32Const(1),
                I::TypedSelect(ValType::FUNCREF),
                I::Drop,
                I::RefNull(wasm_encoder::HeapType::EXTERN),
                I::Drop,
                I::End,
            ],
            vec![],
        ),
    ] {
        let e = instrument(&bin, &Config::engine(10)).expect_err("externref");
        assert!(e.contains("externref"), "{e}");
    }
    let mut m = Module::new();
    let mut tab = TableSection::new();
    tab.table(TableType {
        element_type: RefType::EXTERNREF,
        minimum: 1,
        maximum: None,
        table64: false,
        shared: false,
    });
    m.section(&tab);
    assert!(instrument(&m.finish(), &Config::engine(10)).is_err());
    let mut m = Module::new();
    let mut g = GlobalSection::new();
    g.global(
        GlobalType {
            val_type: ValType::EXTERNREF,
            mutable: false,
            shared: false,
        },
        &ConstExpr::ref_null(wasm_encoder::HeapType::EXTERN),
    );
    m.section(&g);
    assert!(instrument(&m.finish(), &Config::engine(10)).is_err());
}

/// wasmtime's `const_eval`: only immutable globals with a single integer
/// constant are constants (`i32` zero-extended).
#[test]
fn global_constants() {
    let module = |mutable: bool, init: &ConstExpr, ty: ValType| {
        let mut m = Module::new();
        let mut g = GlobalSection::new();
        g.global(
            GlobalType {
                val_type: ty,
                mutable,
                shared: false,
            },
            init,
        );
        m.section(&g);
        m.finish()
    };
    let read = |bin: &[u8]| {
        for p in Parser::new(0).parse_all(bin) {
            if let Ok(Payload::GlobalSection(r)) = p {
                let g = r.into_iter().next().expect("one").expect("global");
                return global_const(&g).expect("const");
            }
        }
        panic!("no global");
    };
    assert_eq!(
        read(&module(false, &ConstExpr::i32_const(-1), ValType::I32)),
        Some(0xffff_ffff)
    );
    assert_eq!(
        read(&module(false, &ConstExpr::i64_const(-1), ValType::I64)),
        Some(u64::MAX)
    );
    assert_eq!(
        read(&module(true, &ConstExpr::i32_const(5), ValType::I32)),
        None
    );
    assert_eq!(
        read(&module(
            false,
            &ConstExpr::f32_const(1.0.into()),
            ValType::F32
        )),
        None
    );
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, failure_persistence: None, ..ProptestConfig::default() })]

    /// R11: arbitrary bytes, with or without a valid header, return Ok or
    /// Err and never panic.
    #[test]
    fn random_bytes_never_panic(
        header in any::<bool>(),
        bytes in proptest::collection::vec(any::<u8>(), 0..512),
    ) {
        let mut input = if header { b"\0asm\x01\0\0\0".to_vec() } else { Vec::new() };
        input.extend_from_slice(&bytes);
        if let Ok(out) = instrument(&input, &Config::engine(100_000)) {
            validate(&out.bytes);
        }
    }

    /// R11: mutations of a valid module never panic; whatever is accepted
    /// rewrites to a valid module.
    #[test]
    fn mutated_modules_never_panic(
        edits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..8),
        cut in any::<prop::sample::Index>(),
        truncate in any::<bool>(),
    ) {
        let mut bin = sample(&simple_body(), &[]);
        for (at, b) in edits {
            let i = at.index(bin.len());
            bin[i] = b;
        }
        if truncate {
            bin.truncate(cut.index(bin.len() + 1));
        }
        if let Ok(out) = instrument(&bin, &Config::engine(100_000)) {
            validate(&out.bytes);
        }
    }
}
