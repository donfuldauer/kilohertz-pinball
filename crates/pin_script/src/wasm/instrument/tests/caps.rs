//! Memory and table caps (#172 KP-078; SPEC §3.4 sandbox memory cap, spike
//! S4-2): the rewritten maxima, the refusals, `grow` past the cap returning
//! -1 exactly like wasmtime's `StoreLimits`, and the fuel analysis keeping
//! the declared maximum.

use super::super::{Config, MEMORY_CAP_PAGES, TABLE_CAP_ELEMENTS, instrument};
use super::harness::{Pair, instantiate, native_engine, plain_engine, wat};
use wasmparser::{Parser, Payload};
use wasmtime::{Linker, Store, StoreLimits, StoreLimitsBuilder, Val};

/// (initial, maximum) of each memory or table.
type Sizes = Vec<(u64, Option<u64>)>;

/// (memory (initial, maximum), table (initial, maximum)) of the output.
fn limits(bytes: &[u8]) -> (Sizes, Sizes) {
    let (mut mems, mut tabs) = (Vec::new(), Vec::new());
    for p in Parser::new(0).parse_all(bytes) {
        match p.expect("parse") {
            Payload::MemorySection(r) => {
                for m in r {
                    let m = m.expect("memory");
                    mems.push((m.initial, m.maximum));
                }
            }
            Payload::TableSection(r) => {
                for t in r {
                    let t = t.expect("table");
                    tabs.push((t.ty.initial, t.ty.maximum));
                }
            }
            _ => {}
        }
    }
    (mems, tabs)
}

fn caps_of(memory: &str, tables: &str) -> Result<(Sizes, Sizes), String> {
    let bin = wat(&format!("(module {memory} {tables})"));
    instrument(&bin, &Config::engine(100)).map(|o| limits(&o.bytes))
}

/// S4-2: maxima become `min(declared, cap)`; no declared maximum counts as
/// unbounded; minima are kept.
#[test]
fn maxima_capped_req_web_006() {
    assert_eq!(MEMORY_CAP_PAGES, 32);
    assert_eq!(TABLE_CAP_ELEMENTS, 65_536);
    let cases = [
        ("(memory 1)", Some((1, Some(32)))),
        ("(memory 0 3)", Some((0, Some(3)))),
        ("(memory 2 32)", Some((2, Some(32)))),
        ("(memory 2 64)", Some((2, Some(32)))),
        ("(memory 32 65536)", Some((32, Some(32)))),
        ("", None),
    ];
    for (mem, want) in cases {
        let (mems, _) = caps_of(mem, "").expect(mem);
        assert_eq!(mems.first().copied(), want, "{mem}");
    }
    let (_, tabs) = caps_of(
        "",
        "(table 1 funcref) (table 2 10 funcref) (table 3 65536 funcref) (table 0 100000 funcref)",
    )
    .expect("tables");
    assert_eq!(
        tabs,
        vec![
            (1, Some(65_536)),
            (2, Some(10)),
            (3, Some(65_536)),
            (0, Some(65_536))
        ]
    );
}

/// S4-2: a declared initial size above the cap is refused.
#[test]
fn initial_above_cap_refused_req_web_006() {
    let e = caps_of("(memory 33)", "").expect_err("memory");
    assert!(e.contains("memory"), "{e}");
    let e = caps_of("(memory 40 50)", "").expect_err("memory");
    assert!(e.contains("cap"), "{e}");
    let e = caps_of("", "(table 65537 funcref)").expect_err("table");
    assert!(e.contains("table"), "{e}");
    assert!(caps_of("(memory 32)", "(table 65536 funcref)").is_ok());
}

/// The original module on native wasmtime under the engine's
/// `StoreLimits` (2 MiB memory, 65 536 table elements, no trap on failed
/// growth): the `grow` results of `run`.
fn native_grows(bin: &[u8]) -> Vec<i32> {
    let module = wasmtime::Module::new(native_engine(), bin).expect("compile");
    let limits = StoreLimitsBuilder::new()
        .memory_size(2 << 20)
        .table_elements(65_536)
        .trap_on_grow_failure(false)
        .build();
    let mut store: Store<StoreLimits> = Store::new(native_engine(), limits);
    store.limiter(|s| s);
    store.set_fuel(u64::MAX / 4).expect("fuel");
    let instance = Linker::new(native_engine())
        .instantiate(&mut store, &module)
        .expect("instantiate");
    let run = instance
        .get_typed_func::<(), (i32, i32, i32, i32, i32, i32)>(&mut store, "run")
        .expect("run");
    let r = run.call(&mut store, ()).expect("run");
    vec![r.0, r.1, r.2, r.3, r.4, r.5]
}

/// The instrumented module without any store limits.
fn instrumented_grows(bin: &[u8]) -> Vec<i32> {
    let inst = instrument(bin, &Config::engine(100_000_000)).expect("instrument");
    let (mut store, instance) = instantiate(&inst, plain_engine());
    instance
        .get_typed_func::<f64, ()>(&mut store, &inst.names.begin)
        .expect("begin")
        .call(&mut store, 1e8)
        .expect("begin");
    let run = instance
        .get_typed_func::<(), (i32, i32, i32, i32, i32, i32)>(&mut store, "run")
        .expect("run");
    let r = run.call(&mut store, ()).expect("run");
    vec![r.0, r.1, r.2, r.3, r.4, r.5]
}

/// S4-2: `memory.grow` / `table.grow` past the cap return -1 instrumented
/// (on an engine without store limits) exactly as natively under
/// `StoreLimits`, for unbounded and over-cap declared maxima.
#[test]
fn grow_past_cap_returns_minus_one_req_web_006() {
    for (mem, tab) in [
        ("(memory 1)", "(table 1 funcref)"),
        ("(memory 1 100)", "(table 1 70000 funcref)"),
        ("(memory 1 40)", "(table 1 65536 funcref)"),
    ] {
        let bin = wat(&format!(
            r#"(module {mem} {tab}
              (func (export "run") (result i32 i32 i32 i32 i32 i32)
                (memory.grow (i32.const 30))
                (memory.grow (i32.const 2))
                (memory.grow (i32.const 1))
                (table.grow (ref.null func) (i32.const 65534))
                (table.grow (ref.null func) (i32.const 2))
                (table.grow (ref.null func) (i32.const 1))))"#
        ));
        let native = native_grows(&bin);
        assert_eq!(native, vec![1, -1, 31, 1, -1, 65_535], "{mem} {tab}");
        assert_eq!(instrumented_grows(&bin), native, "{mem} {tab}");
    }
}

/// S4-2 / REQ-WEB-006: the fuel analysis keeps the declared maximum. With
/// `(memory 1 64)` an access at 3 MiB is not statically out of bounds for
/// Cranelift (it traps at run time), although the capped maximum (2 MiB)
/// would make it so; the fuel left after the trap equals native wasmtime's.
#[test]
fn fuel_analysis_uses_declared_maximum_req_web_006() {
    for (mem, offset) in [
        ("(memory 1 64)", 3 << 20),
        ("(memory 1)", 3 << 20),
        ("(memory 1 64)", 5 << 20),
        ("(memory 1 2)", 3 << 20),
    ] {
        let bin = wat(&format!(
            r#"(module
              (import "pinball" "random" (func $random (result i32)))
              {mem}
              (func (export "run") (param i32) (result i32)
                call $random drop
                i32.const 1 i32.const 2 i32.add drop
                local.get 0
                i32.load offset={offset}))"#
        ));
        let pair = Pair::new(&bin);
        let o = pair.assert_parity("run", &[Val::I32(0)], 1000, mem);
        assert!(
            matches!(o.kind, super::harness::Kind::Trap(_)),
            "{mem} {offset}: {o:?}"
        );
    }
}
