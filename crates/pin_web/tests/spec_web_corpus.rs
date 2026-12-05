//! #177 KP-083 Independent Tester: REQ-WEB-005 and REQ-WEB-006 (SPEC §4
//! Phase 9, §3.4, D10, D25, D45). The corpus helpers of `pin_web`
//! (`headless::corpus::{lua_corpus, audit_probes, budget_edge}`,
//! `headless::wasm_corpus::wasm_corpus`) give, natively, exactly the lines
//! `pin_script`'s own public API gives for the same case data in
//! `crates/pin_script/tests/`:
//!
//! * the S2 79-case Lua sandbox corpus (`spec_fixtures/lua_corpus/cases.rs`,
//!   run here with the outcome harness of `spec_lua_corpus.rs`), also equal
//!   to pin_script's reference `outcomes.txt`;
//! * the S8 audit probes (`spec_fixtures/lua_platform/probes/`, run here with
//!   the transcript harness of `spec_lua_platform.rs`): one line per probe
//!   plus the per-callback heap trace of `b_memstep_engine` (14 probes, see
//!   DECISIONS "#177 KP-083 tests — 14 audit probes");
//! * the budget-edge probe (KP-072's eight operations and reference n_max);
//! * the 82-line adversarial Wasm corpus, produced here with pin_script's
//!   KP-080 harness (`spec_wasmi_support`) on native wasmtime running the
//!   instrumented module and on wasmi: 82/82 equal between the two engines
//!   and equal to `pin_web`'s lines.
//!
//! These native lines are what the Node check (`spec_web_node.rs`) compares
//! the module's output with.

#[path = "../../pin_script/tests/spec_support/mod.rs"]
mod spec_support;

#[path = "../../pin_script/tests/spec_wasmi_support/mod.rs"]
mod spec_wasmi_support;

/// The S2 case table (pin_script's copy of the spike's, verbatim).
#[allow(dead_code, clippy::all, clippy::pedantic)]
mod lua_cases {
    include!("../../pin_script/tests/spec_fixtures/lua_corpus/cases.rs");
}

use pin_core::{
    HostCommandQueue, HostCtx, HostView, Pcg32, Rng, ScriptError, SeedableRng, SwitchEdge,
    SwitchId, TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};
use spec_support::{compress_events, encode_queue, fnv1a64, fnv1a64_extend};
use std::collections::BTreeMap;
use std::fmt::Write as _;

const OUTCOMES: &str = include_str!("../../pin_script/tests/spec_fixtures/lua_corpus/outcomes.txt");

/// Line-by-line diff report (empty when equal).
fn diff(what: &str, got: &str, want: &str) -> Vec<String> {
    let g: Vec<&str> = got.lines().collect();
    let w: Vec<&str> = want.lines().collect();
    let mut d = Vec::new();
    if g.len() != w.len() {
        d.push(format!("{what}: {} lines vs {} native", g.len(), w.len()));
    }
    for (i, (a, b)) in g.iter().zip(&w).enumerate() {
        if a != b {
            d.push(format!(
                "{what} line {}:\n  pin_web: {a}\n  native:  {b}",
                i + 1
            ));
        }
    }
    d
}

// ---------------------------------------------------------------- Lua corpus

/// The spike's outcome class (`R:`/`L:` hashed), as spec_lua_corpus.rs.
fn class_hashed(e: &ScriptError) -> String {
    match e {
        ScriptError::BudgetExceeded => "B".into(),
        ScriptError::MemoryLimit => "M".into(),
        ScriptError::Runtime(m) => format!("R:{:016x}", fnv1a64(m.as_bytes())),
        ScriptError::Load(m) => format!("L:{:016x}", fnv1a64(m.as_bytes())),
        other => format!("X:{other:?}"),
    }
}

fn msg(e: &ScriptError) -> String {
    match e {
        ScriptError::Runtime(m) | ScriptError::Load(m) => m.clone(),
        other => format!("{other:?}"),
    }
}

/// One corpus case through `LuaScriptBackend` (spec_lua_corpus.rs
/// `run_case`, spike plans).
fn lua_case(c: &lua_cases::Case) -> String {
    use lua_cases::Step;
    let names = NameTables::default();
    let mut out = format!("{} |", c.name);
    let mut b = match LuaScriptBackend::new(c.src.as_bytes(), &names, LuaConfig::engine()) {
        Ok(b) => b,
        Err(e) => {
            let _ = write!(out, " new={} | first_msg={:?}", class_hashed(&e), msg(&e));
            return out;
        }
    };
    let mut view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(0x5eed_0002);
    let mut digest = 0xcbf2_9ce4_8422_2325_u64;
    let mut scratch = Vec::with_capacity(4096);
    let mut events: Vec<String> = Vec::new();
    let mut first_msg: Option<String> = None;
    let mut last_faults = 0;
    let mut run_one = |b: &mut LuaScriptBackend,
                       view: &HostView,
                       rng: &mut Pcg32,
                       f: &mut dyn FnMut(&mut LuaScriptBackend, &mut HostCtx)|
     -> String {
        let mut cmd = HostCommandQueue::default();
        f(
            b,
            &mut HostCtx {
                view,
                rng,
                cmd: &mut cmd,
            },
        );
        scratch.clear();
        encode_queue(&cmd, &mut scratch);
        digest = fnv1a64_extend(digest, &scratch);
        if b.fault_count() != last_faults {
            last_faults = b.fault_count();
            let e = b
                .last_error()
                .cloned()
                .unwrap_or(ScriptError::Runtime("?".into()));
            if first_msg.is_none() {
                first_msg = Some(msg(&e));
            }
            class_hashed(&e)
        } else if b.is_faulted() {
            "f".into()
        } else {
            "ok".into()
        }
    };
    for step in c.plan {
        match *step {
            Step::Init => {
                events.push(run_one(&mut b, &view, &mut rng, &mut |b, ctx| {
                    b.on_init(ctx);
                }));
            }
            Step::Tick(n) => {
                for _ in 0..n {
                    view.tick += 1;
                    events.push(run_one(&mut b, &view, &mut rng, &mut |b, ctx| {
                        b.on_tick(ctx);
                    }));
                }
            }
            Step::Sw(id, closed) => {
                let e = if closed {
                    SwitchEdge::Closed
                } else {
                    SwitchEdge::Opened
                };
                events.push(run_one(&mut b, &view, &mut rng, &mut |b, ctx| {
                    b.on_switch_edge(SwitchId(id), e, ctx);
                }));
            }
            Step::Reload(src) => {
                let r = b.apply_reload(src.as_bytes());
                events.push(format!(
                    "reload:{}",
                    r.as_ref().map_or_else(class_hashed, |()| "ok".into())
                ));
            }
        }
    }
    let _ = write!(
        out,
        " events={} | cmd={digest:016x} | faults={} faulted={} rng={:016x} | first_msg={:?}",
        compress_events(&events),
        b.fault_count(),
        b.is_faulted(),
        rng.clone().next_u64(),
        first_msg.unwrap_or_default()
    );
    out
}

/// The native 79 lines.
fn native_lua_corpus() -> String {
    let mut s = String::new();
    for c in lua_cases::CASES {
        let _ = writeln!(s, "{}", lua_case(c));
    }
    s
}

fn big<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
}

/// REQ-WEB-005: `lua_corpus` has 79 lines, equal to pin_script's API run of
/// the same 79 cases and to the reference outcomes.
#[test]
fn req_web_005_lua_corpus_79_lines_equal_native() {
    big(|| {
        let got = pin_web::headless::corpus::lua_corpus();
        assert_eq!(lua_cases::CASES.len(), 79);
        assert_eq!(got.lines().count(), 79, "REQ-WEB-005: 79 corpus lines");
        assert!(got.ends_with('\n'));
        let native = native_lua_corpus();
        let d = diff("lua_corpus", &got, &native);
        assert!(d.is_empty(), "{}", d.join("\n"));
        let d = diff("lua_corpus vs outcomes.txt", &got, OUTCOMES);
        assert!(d.is_empty(), "{}", d.join("\n"));
    });
}

// ---------------------------------------------------------------- audit probes

macro_rules! probe {
    ($name:literal, $cfg:literal, $ticks:literal) => {
        (
            $name,
            include_bytes!(concat!(
                "../../pin_script/tests/spec_fixtures/lua_platform/probes/",
                $name,
                ".lua"
            ))
            .as_slice(),
            $cfg,
            $ticks,
        )
    };
}

const LIB: &[u8] =
    include_bytes!("../../pin_script/tests/spec_fixtures/lua_platform/probes/_lib.lua");

/// The S8 probes with the spike's `run_audit.sh` configuration (as
/// spec_lua_platform.rs).
const PROBES: [(&str, &[u8], &str, u64); 14] = [
    probe!("a_limits", "big", 1),
    probe!("a_unpack_engine", "engine-bigbudget", 1),
    probe!("b_gc_engine", "engine", 3000),
    probe!("b_memstep_engine", "memtrace", 400),
    probe!("c_tostring", "big", 1),
    probe!("d_format", "big", 1),
    probe!("e_numbers", "big", 1),
    probe!("f_length", "big", 1),
    probe!("g_pairs", "big", 1),
    probe!("h_sort", "big", 1),
    probe!("i_misc", "big", 1),
    probe!("j_api", "big", 1),
    probe!("k_strcache", "big", 1),
    probe!("nan_sign", "big", 1),
];

fn probe_cfg(name: &str) -> LuaConfig {
    match name {
        "engine" | "memtrace" => LuaConfig::engine(),
        "engine-bigbudget" => LuaConfig {
            memory_limit_bytes: LuaConfig::engine().memory_limit_bytes,
            instruction_budget: 400_000_000,
        },
        _ => LuaConfig {
            memory_limit_bytes: 16 << 20,
            instruction_budget: 400_000_000,
        },
    }
}

fn class_plain(e: &ScriptError) -> String {
    match e {
        ScriptError::BudgetExceeded => "B".into(),
        ScriptError::MemoryLimit => "M".into(),
        ScriptError::Runtime(m) => format!("R:{m}"),
        ScriptError::Load(m) => format!("L:{m}"),
        other => format!("X:{other:?}"),
    }
}

/// The run transcript of a probe (spec_lua_platform.rs `run_transcript`):
/// `EVENTS`, `CMD`, `HEAP` lines, then the `mem` lines (memtrace only).
fn transcript(src: &[u8], cfg_name: &str, ticks: u64) -> (String, String) {
    let trace = cfg_name == "memtrace";
    let mut events = Vec::new();
    let mut digest = 0xcbf2_9ce4_8422_2325_u64;
    let mut scratch = Vec::with_capacity(4096);
    let mut mem = String::new();
    let mut b = match LuaScriptBackend::new(src, &NameTables::default(), probe_cfg(cfg_name)) {
        Ok(b) => b,
        Err(e) => return (format!("LOAD {}\n", class_plain(&e)), String::new()),
    };
    let mut view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(0x5eed_0008);
    let mut step = |b: &mut LuaScriptBackend, view: &HostView, rng: &mut Pcg32, k: u8| {
        let mut cmd = HostCommandQueue::default();
        let before = b.fault_count();
        {
            let mut ctx = HostCtx {
                view,
                rng,
                cmd: &mut cmd,
            };
            match k {
                0 => b.on_init(&mut ctx),
                1 => b.on_tick(&mut ctx),
                _ => b.on_switch_edge(SwitchId(1), SwitchEdge::Closed, &mut ctx),
            }
        }
        let ev = if b.fault_count() != before {
            b.last_error().map_or_else(|| "?".into(), class_plain)
        } else if b.is_faulted() {
            "f".into()
        } else {
            "ok".into()
        };
        scratch.clear();
        encode_queue(&cmd, &mut scratch);
        digest = fnv1a64_extend(digest, &scratch);
        events.push(ev);
        if trace {
            let _ = writeln!(mem, "mem tick={} accounted={}", view.tick, b.used_memory());
        }
    };
    step(&mut b, &view, &mut rng, 0);
    for _ in 0..ticks {
        view.tick += 1;
        if b.is_faulted() {
            break;
        }
        step(&mut b, &view, &mut rng, 2);
        step(&mut b, &view, &mut rng, 1);
    }
    let mut out = String::new();
    let _ = writeln!(out, "EVENTS {}", compress_events(&events));
    let _ = writeln!(
        out,
        "CMD {digest:016x} faults={} rng={:016x}",
        b.fault_count(),
        rng.clone().next_u64()
    );
    let _ = writeln!(out, "HEAP accounted={}", b.used_memory());
    (out, mem)
}

/// The one-line form: `<name> | <transcript, newlines as \n>` plus
/// ` | memtrace lines=<n> fnv=<FNV-1a 64 of the mem lines>` with a trace.
fn audit_line(name: &str, run: &str, mem: &str) -> String {
    let esc = run
        .trim_end_matches('\n')
        .replace('\\', "\\\\")
        .replace('\n', "\\n");
    let mut l = format!("{name} | {esc}");
    if !mem.is_empty() {
        let _ = write!(
            l,
            " | memtrace lines={} fnv={:016x}",
            mem.lines().count(),
            fnv1a64(mem.as_bytes())
        );
    }
    l
}

/// REQ-WEB-005: `audit_probes` gives one line per S8 probe, in probe order,
/// equal to pin_script's API run of the same probe sources (EVENTS, CMD,
/// HEAP), and for `b_memstep_engine` the length and FNV-1a 64 of the
/// accounted heap after every one of its 801 callbacks.
#[test]
fn req_web_005_audit_probes_equal_native_with_memstep_heap_trace() {
    big(|| {
        let got = pin_web::headless::corpus::audit_probes();
        let mut native = String::new();
        let mut memstep = None;
        for (name, probe, cfg, ticks) in PROBES {
            let mut src = LIB.to_vec();
            src.extend_from_slice(probe);
            let (run, mem) = transcript(&src, cfg, ticks);
            if name == "b_memstep_engine" {
                memstep = Some(mem.lines().count());
            }
            let _ = writeln!(native, "{}", audit_line(name, &run, &mem));
        }
        assert_eq!(memstep, Some(801), "b_memstep_engine traces 801 callbacks");
        assert_eq!(
            got.lines().count(),
            14,
            "REQ-WEB-005: one line per S8 probe (14)"
        );
        let d = diff("audit_probes", &got, &native);
        assert!(d.is_empty(), "{}", d.join("\n"));
        let mline = got
            .lines()
            .find(|l| l.starts_with("b_memstep_engine | "))
            .expect("memstep line");
        assert!(mline.contains(" | memtrace lines=801 fnv="), "{mline}");
    });
}

// ---------------------------------------------------------------- budget edge

/// KP-072's operations and native reference n_max
/// (spec_kp072_budget_edge.rs).
const OPS: [(&str, &str, u64); 8] = [
    (
        "concat_700",
        "local s=string.rep('x',700) local t={s} for i=1,N do local r=table.concat(t) end",
        2091,
    ),
    (
        "format_700",
        "local s=string.rep('x',700) for i=1,N do local r=string.format('%s', s) end",
        1092,
    ),
    (
        "format_400",
        "local s=string.rep('x',400) for i=1,N do local r=string.format('%s', s) end",
        1436,
    ),
    (
        "gsub_600",
        "local s=string.rep('ab',300) for i=1,N do local r=string.gsub(s, 'a', 'c') end",
        47,
    ),
    (
        "rep_900",
        "for i=1,N do local r=string.rep('y', 900) end",
        1483,
    ),
    (
        "concat_op",
        "local a=string.rep('q',300) for i=1,N do local r=a..a..a end",
        4997,
    ),
    ("arith", "local x=0 for i=1,N do x=x+i*2 end", 33664),
    ("tables", "for i=1,N do local t={i,i,i} end", 16832),
];

fn faults(body: &str, n: u64) -> bool {
    let src = format!("function on_tick() local N={n} {body} end");
    let mut b = LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), LuaConfig::engine())
        .expect("probe loads");
    let view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(1);
    let mut cmd = HostCommandQueue::default();
    b.on_tick(&mut HostCtx {
        view: &view,
        rng: &mut rng,
        cmd: &mut cmd,
    });
    b.is_faulted()
}

fn n_max(body: &str) -> u64 {
    if faults(body, 1) {
        return 0;
    }
    let (mut ok, mut bad) = (1u64, 0u64);
    while ok < 1 << 24 {
        if faults(body, ok * 2) {
            bad = ok * 2;
            break;
        }
        ok *= 2;
    }
    if bad == 0 {
        return ok;
    }
    while bad - ok > 1 {
        let mid = ok + (bad - ok) / 2;
        if faults(body, mid) {
            bad = mid;
        } else {
            ok = mid;
        }
    }
    ok
}

/// REQ-WEB-005, D45: `budget_edge` is one line
/// `budget_edge <name>=<n_max> …` over the eight operations, equal to the
/// native measurement and to KP-072's reference values.
#[test]
fn req_web_005_budget_edge_one_line_equals_native() {
    big(|| {
        let got = pin_web::headless::corpus::budget_edge();
        let mut want = String::from("budget_edge");
        for (name, body, reference) in OPS {
            let n = n_max(body);
            assert_eq!(n, reference, "{name}: native n_max vs KP-072 reference");
            let _ = write!(want, " {name}={n}");
        }
        want.push('\n');
        assert_eq!(got.lines().count(), 1);
        assert_eq!(got, want);
    });
}

// ---------------------------------------------------------------- Wasm corpus

/// pin_script's KP-079 golden lines by key, used only as fuel hints (each
/// value is verified with F and F - 1 on the engine, else re-bisected),
/// exactly as pin_script's own KP-080 test.
fn golden_hints() -> BTreeMap<String, String> {
    let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../pin_script/tests/spec_fixtures/web_sandbox/golden.txt");
    std::fs::read_to_string(&p)
        .unwrap_or_else(|e| panic!("{}: {e}", p.display()))
        .lines()
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .map(|l| {
            let key = if let Some(rest) = l.strip_prefix("boundary ") {
                format!("boundary {}", rest.split(' ').next().unwrap_or(""))
            } else {
                l.split(' ').next().unwrap_or("").to_owned()
            };
            (key, l.to_owned())
        })
        .collect()
}

/// REQ-WEB-006, D10: `wasm_corpus` is 82 lines (79 modules + 3 fuel
/// boundaries) equal line for line to pin_script's harness on native
/// wasmtime running the instrumented module, and those native lines equal
/// pin_script's wasmi lines (82/82).
#[test]
fn req_web_006_wasm_corpus_82_lines_equal_native_wasmtime_and_wasmi() {
    use spec_wasmi_support::web::corpus;
    use spec_wasmi_support::web::{BOUNDARY_CASES, FuelMode, parse_fuels, table_file};
    use spec_wasmi_support::{Engine, boundary_line, case_line};
    big(|| {
        let got = pin_web::headless::wasm_corpus::wasm_corpus();
        let cases = corpus::corpus(&table_file("apex_circuit", "rules.wasm"));
        assert_eq!(cases.len() + BOUNDARY_CASES.len(), 82);
        let hints = golden_hints();
        let (mut native, mut wasmi) = (String::new(), String::new());
        for c in &cases {
            let hint = hints
                .get(c.name)
                .map(|g| parse_fuels(g))
                .unwrap_or_default();
            let (ln, _) = case_line(Engine::Native, c, &FuelMode::Verify(&hint));
            let (lw, _) = case_line(Engine::Wasmi, c, &FuelMode::Verify(&parse_fuels(&ln)));
            let _ = writeln!(native, "{ln}");
            let _ = writeln!(wasmi, "{lw}");
        }
        for b in BOUNDARY_CASES {
            let c = cases.iter().find(|c| c.name == b).expect("boundary case");
            let key = format!("boundary {b}");
            let ln = boundary_line(Engine::Native, c, hints.get(&key).map(String::as_str));
            let lw = boundary_line(Engine::Wasmi, c, Some(&ln));
            let _ = writeln!(native, "{ln}");
            let _ = writeln!(wasmi, "{lw}");
        }
        assert_eq!(got.lines().count(), 82, "REQ-WEB-006: 82 corpus lines");
        let d = diff("wasmi (pin_script) vs native wasmtime", &wasmi, &native);
        assert!(d.is_empty(), "{}", d.join("\n"));
        let d = diff("pin_web wasm_corpus vs native wasmtime", &got, &native);
        let same = got
            .lines()
            .zip(native.lines())
            .filter(|(a, b)| a == b)
            .count();
        eprintln!("wasm corpus: {same}/82 pin_web lines equal native wasmtime");
        assert!(d.is_empty(), "{}", d.join("\n"));
    });
}
