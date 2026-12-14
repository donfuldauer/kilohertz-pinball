//! KP-072 (#166) module audit, REQ-WEB-011 (SPEC §4 Phase 9): "The engine
//! module imports only from its wasm-bindgen glue (no env.*, no wasi_*), uses
//! legacy Wasm EH only, has no relaxed-SIMD opcode and validates with the
//! pinned feature list."
//!
//! Built by `audit_module.sh` as a scratch binary against wasmparser 0.261.0
//! (the workspace pin). Not part of the workspace. Usage:
//!
//! ```text
//! audit_wasm <module.wasm> [--allow-import <module>::<name>=<justification>]...
//! ```
//!
//! Every import is printed. An import from `env` or from any module whose name
//! starts with `wasi` is always a violation; any other import is a violation
//! unless it is named by an `--allow-import` with a justification, which is
//! printed next to it. The module must contain at least one legacy `try`
//! operator, no `try_table` and no `throw_ref` (exnref EH), no relaxed-SIMD
//! operator, and must validate with the pinned feature list below. The exit
//! status is 0 only when every check passes.

use std::process::ExitCode;

use wasmparser::{Operator, Parser, Payload, TypeRef, Validator, WasmFeatures};

/// The pinned feature list: what rustc 1.97 enables by default for
/// wasm32-unknown-unknown (mutable globals, saturating float-to-int, sign
/// extension, reference types with overlong call_indirect, multi-value, bulk
/// memory), plus `+simd128` (the pinned web target feature) and Wasm
/// exception handling. `EXCEPTIONS` is needed because wasmparser gates the
/// tag section and `throw` (shared by legacy EH and exnref) on it; the
/// exnref-only operators `try_table` and `throw_ref` are rejected by the
/// operator scan instead. Relaxed SIMD, threads, tail calls, memory64,
/// multi-memory, GC, extended-const, function references and every other
/// proposal are off.
fn pinned_features() -> WasmFeatures {
    WasmFeatures::MUTABLE_GLOBAL
        | WasmFeatures::SATURATING_FLOAT_TO_INT
        | WasmFeatures::SIGN_EXTENSION
        | WasmFeatures::REFERENCE_TYPES
        | WasmFeatures::MULTI_VALUE
        | WasmFeatures::BULK_MEMORY
        | WasmFeatures::SIMD
        | WasmFeatures::FLOATS
        | WasmFeatures::GC_TYPES
        | WasmFeatures::EXCEPTIONS
        | WasmFeatures::LEGACY_EXCEPTIONS
}

fn is_relaxed_simd(op: &Operator<'_>) -> bool {
    matches!(
        op,
        Operator::I8x16RelaxedSwizzle
            | Operator::I32x4RelaxedTruncF32x4S
            | Operator::I32x4RelaxedTruncF32x4U
            | Operator::I32x4RelaxedTruncF64x2SZero
            | Operator::I32x4RelaxedTruncF64x2UZero
            | Operator::F32x4RelaxedMadd
            | Operator::F32x4RelaxedNmadd
            | Operator::F64x2RelaxedMadd
            | Operator::F64x2RelaxedNmadd
            | Operator::I8x16RelaxedLaneselect
            | Operator::I16x8RelaxedLaneselect
            | Operator::I32x4RelaxedLaneselect
            | Operator::I64x2RelaxedLaneselect
            | Operator::F32x4RelaxedMin
            | Operator::F32x4RelaxedMax
            | Operator::F64x2RelaxedMin
            | Operator::F64x2RelaxedMax
            | Operator::I16x8RelaxedQ15mulrS
            | Operator::I16x8RelaxedDotI8x16I7x16S
            | Operator::I32x4RelaxedDotI8x16I7x16AddS
    )
}

#[derive(Default)]
struct Counts {
    functions: u64,
    operators: u64,
    legacy_try: u64,
    legacy_catch: u64,
    legacy_catch_all: u64,
    legacy_delegate: u64,
    legacy_rethrow: u64,
    throw: u64,
    try_table: u64,
    throw_ref: u64,
    relaxed_simd: u64,
    tags: u64,
}

fn run(bytes: &[u8], allow: &[(String, String)]) -> Result<Vec<String>, String> {
    let mut violations = Vec::new();
    let mut c = Counts::default();
    let mut imports = 0u64;
    for payload in Parser::new(0).parse_all(bytes) {
        match payload.map_err(|e| format!("parse error: {e}"))? {
            Payload::ImportSection(reader) => {
                for imp in reader.into_imports() {
                    let imp = imp.map_err(|e| format!("import parse error: {e}"))?;
                    imports += 1;
                    let kind = match imp.ty {
                        TypeRef::Func(_) | TypeRef::FuncExact(_) => "func",
                        TypeRef::Table(_) => "table",
                        TypeRef::Memory(_) => "memory",
                        TypeRef::Global(_) => "global",
                        TypeRef::Tag(_) => "tag",
                    };
                    let key = format!("{}::{}", imp.module, imp.name);
                    if imp.module == "env" {
                        println!("import {key} ({kind}) VIOLATION: env import");
                        violations.push(format!("env import {key}"));
                    } else if imp.module.starts_with("wasi") {
                        println!("import {key} ({kind}) VIOLATION: WASI import");
                        violations.push(format!("WASI import {key}"));
                    } else if let Some((_, why)) = allow.iter().find(|(k, _)| *k == key) {
                        println!("import {key} ({kind}) allowed: {why}");
                    } else {
                        println!("import {key} ({kind}) VIOLATION: not justified");
                        violations.push(format!("unjustified import {key}"));
                    }
                }
            }
            Payload::TagSection(reader) => c.tags += u64::from(reader.count()),
            Payload::CodeSectionEntry(body) => {
                c.functions += 1;
                let mut ops = body
                    .get_operators_reader()
                    .map_err(|e| format!("code parse error: {e}"))?;
                while !ops.eof() {
                    let op = ops
                        .read()
                        .map_err(|e| format!("operator parse error: {e}"))?;
                    c.operators += 1;
                    match op {
                        Operator::Try { .. } => c.legacy_try += 1,
                        Operator::Catch { .. } => c.legacy_catch += 1,
                        Operator::CatchAll => c.legacy_catch_all += 1,
                        Operator::Delegate { .. } => c.legacy_delegate += 1,
                        Operator::Rethrow { .. } => c.legacy_rethrow += 1,
                        Operator::Throw { .. } => c.throw += 1,
                        Operator::TryTable { .. } => c.try_table += 1,
                        Operator::ThrowRef => c.throw_ref += 1,
                        ref o if is_relaxed_simd(o) => c.relaxed_simd += 1,
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
    println!("imports: {imports}");
    println!("functions: {} operators: {}", c.functions, c.operators);
    println!(
        "legacy EH: try={} catch={} catch_all={} delegate={} rethrow={}; throw={} tags={}",
        c.legacy_try,
        c.legacy_catch,
        c.legacy_catch_all,
        c.legacy_delegate,
        c.legacy_rethrow,
        c.throw,
        c.tags
    );
    println!(
        "exnref EH: try_table={} throw_ref={}",
        c.try_table, c.throw_ref
    );
    println!("relaxed SIMD operators: {}", c.relaxed_simd);
    if c.legacy_try == 0 {
        violations.push("no legacy `try` operator (EH is not in the module)".into());
    }
    if c.try_table != 0 {
        violations.push(format!("{} try_table operator(s) (exnref EH)", c.try_table));
    }
    if c.throw_ref != 0 {
        violations.push(format!("{} throw_ref operator(s) (exnref EH)", c.throw_ref));
    }
    if c.relaxed_simd != 0 {
        violations.push(format!("{} relaxed-SIMD operator(s)", c.relaxed_simd));
    }
    match Validator::new_with_features(pinned_features()).validate_all(bytes) {
        Ok(_) => println!("validation with the pinned feature list: ok"),
        Err(e) => {
            println!("validation with the pinned feature list: FAILED: {e}");
            violations.push(format!("does not validate with the pinned features: {e}"));
        }
    }
    Ok(violations)
}

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: audit_wasm <module.wasm> [--allow-import <mod>::<name>=<why>]...");
        return ExitCode::from(2);
    };
    let mut allow = Vec::new();
    while let Some(a) = args.next() {
        if a != "--allow-import" {
            eprintln!("unknown argument {a}");
            return ExitCode::from(2);
        }
        let Some(spec) = args.next() else {
            eprintln!("--allow-import needs <mod>::<name>=<justification>");
            return ExitCode::from(2);
        };
        match spec.split_once('=') {
            Some((k, why)) if !why.trim().is_empty() => allow.push((k.to_owned(), why.to_owned())),
            _ => {
                eprintln!("--allow-import {spec}: a non-empty justification is required");
                return ExitCode::from(2);
            }
        }
    }
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("cannot read {path}: {e}");
            return ExitCode::from(2);
        }
    };
    match run(&bytes, &allow) {
        Ok(v) if v.is_empty() => {
            println!("AUDIT PASS: {path}");
            ExitCode::SUCCESS
        }
        Ok(v) => {
            for x in &v {
                println!("VIOLATION: {x}");
            }
            println!("AUDIT FAIL: {path} ({} violation(s))", v.len());
            ExitCode::FAILURE
        }
        Err(e) => {
            println!("VIOLATION: {e}");
            println!("AUDIT FAIL: {path}");
            ExitCode::FAILURE
        }
    }
}
