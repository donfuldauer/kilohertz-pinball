//! #177 KP-083 implementer tests: the corpus helpers the module exports
//! (REQ-WEB-005, REQ-WEB-006) give, natively, `pin_script`'s own reference
//! lines: the S2 79-case corpus, the S8 audit probes (run transcripts and
//! the heap trace), the KP-072 budget edge and the 82-line Wasm corpus.
//! The copied case data equals `pin_script`'s byte for byte.

mod impl_support;

use impl_support::on_big_stack;
use pin_web::headless::corpus::{self, PROBES};
use pin_web::headless::wasm_corpus;
use std::path::PathBuf;

fn script_fixture(rel: &str) -> Vec<u8> {
    let p = pin_web::fixtures::repo_root()
        .join("crates/pin_script/tests")
        .join(rel);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

fn ours(rel: &str) -> Vec<u8> {
    let p: PathBuf = pin_web::fixtures::fixtures_dir().join("corpus").join(rel);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Provenance: the corpus copies are `pin_script`'s files, unchanged.
#[test]
fn corpus_copies_equal_pin_script_sources() {
    let mut pairs = vec![
        (
            "lua_cases.rs",
            "spec_fixtures/lua_corpus/cases.rs".to_owned(),
        ),
        (
            "lua_outcomes.txt",
            "spec_fixtures/lua_corpus/outcomes.txt".to_owned(),
        ),
        (
            "wasm_cases.rs",
            "spec_web_sandbox_support/corpus.rs".to_owned(),
        ),
        (
            "wasm_golden.txt",
            "spec_fixtures/web_sandbox/golden.txt".to_owned(),
        ),
        (
            "probes/_lib.lua",
            "spec_fixtures/lua_platform/probes/_lib.lua".to_owned(),
        ),
    ];
    for (name, ..) in PROBES {
        pairs.push((
            Box::leak(format!("probes/{name}.lua").into_boxed_str()),
            format!("spec_fixtures/lua_platform/probes/{name}.lua"),
        ));
        pairs.push((
            Box::leak(format!("golden/{name}.run").into_boxed_str()),
            format!("spec_fixtures/lua_platform/golden/{name}.run"),
        ));
    }
    for (mine, theirs) in pairs {
        assert!(
            ours(mine) == script_fixture(&theirs),
            "{mine} differs from {theirs}"
        );
    }
}

/// REQ-WEB-005: the 79 S2 corpus lines equal `pin_script`'s reference.
#[test]
fn lua_corpus_equals_reference_79_lines_req_web_005() {
    on_big_stack(|| {
        let got = corpus::lua_corpus();
        let want = String::from_utf8(ours("lua_outcomes.txt")).unwrap();
        assert_eq!(corpus::lua_corpus_len(), 79);
        assert_eq!(got.lines().count(), 79);
        for (i, (g, w)) in got.lines().zip(want.lines()).enumerate() {
            assert_eq!(g, w, "line {}", i + 1);
        }
        assert_eq!(got, want);
    });
}

/// The D45 per-tick budget caps five probes' single `on_tick` (as
/// `pin_script`'s `spec_lua_platform::CAPPED`).
const CAPPED: [&str; 5] = ["a_unpack_engine", "d_format", "h_sort", "i_misc", "j_api"];

/// REQ-WEB-005, KHZ 33: every audit probe's line equals its reference
/// transcript (`golden/<probe>.run`, heap trace included); for the five
/// probes D45 caps, the run ends as `pin_script`'s suite requires (`ok`,
/// `ok`, then the budget fault, one fault, three empty queues' digest).
#[test]
fn audit_probes_equal_reference_transcripts_req_web_005() {
    on_big_stack(|| {
        let got = corpus::audit_probes();
        let lines: Vec<&str> = got.lines().collect();
        assert_eq!(lines.len(), PROBES.len());
        assert_eq!(PROBES.len(), 14);
        let mut diffs = Vec::new();
        for ((name, ..), line) in PROBES.iter().zip(&lines) {
            let golden = String::from_utf8(ours(&format!("golden/{name}.run"))).unwrap();
            if CAPPED.contains(name) {
                let want = format!("{name} | EVENTS ok*2,B\\nCMD dea42f0fcda4784f faults=1 rng=");
                if !line.starts_with(&want) {
                    diffs.push(format!("{name}: {line}"));
                }
                continue;
            }
            let want = corpus::audit_line(name, &golden);
            if *line != want {
                diffs.push(format!("{name}:\n got  {line}\n want {want}"));
            }
        }
        assert!(diffs.is_empty(), "{}", diffs.join("\n"));
        let trace = lines
            .iter()
            .find(|l| l.starts_with("b_memstep_engine"))
            .unwrap();
        assert!(trace.contains("| memtrace lines=801 fnv="), "{trace}");
    });
}

/// REQ-WEB-005: the budget edge equals the native reference (KP-072).
#[test]
fn budget_edge_equals_reference_req_web_005() {
    on_big_stack(|| {
        assert_eq!(
            corpus::budget_edge(),
            "budget_edge concat_700=2091 format_700=1092 format_400=1436 gsub_600=47 \
             rep_900=1483 concat_op=4997 arith=33664 tables=16832\n"
        );
        assert_eq!(corpus::n_max("error('x')"), 0);
        assert_eq!(corpus::n_max("local y = N"), 1 << 24);
    });
}

/// `pin_script`'s native backend (wasmtime running the instrumented
/// module) as a corpus backend.
struct Native(pin_script::wasm::WasmScriptBackend);

impl pin_core::TableScriptBackend for Native {
    fn on_init(&mut self, ctx: &mut pin_core::HostCtx) {
        self.0.on_init(ctx);
    }
    fn on_tick(&mut self, ctx: &mut pin_core::HostCtx) {
        self.0.on_tick(ctx);
    }
    fn on_switch_edge(
        &mut self,
        s: pin_core::SwitchId,
        e: pin_core::SwitchEdge,
        ctx: &mut pin_core::HostCtx,
    ) {
        self.0.on_switch_edge(s, e, ctx);
    }
    fn apply_reload(&mut self, src: &[u8]) -> Result<(), pin_core::ScriptError> {
        self.0.apply_reload(src)
    }
}

impl wasm_corpus::CorpusBackend for Native {
    fn is_faulted(&self) -> bool {
        self.0.is_faulted()
    }
    fn fault_count(&self) -> u32 {
        self.0.fault_count()
    }
    fn last_error(&self) -> Option<&pin_core::ScriptError> {
        self.0.last_error()
    }
    fn memory_size(&self) -> usize {
        self.0.memory_size()
    }
}

fn native_loader(
    bin: &[u8],
    names: &pin_script::NameTables,
    cfg: pin_script::wasm::WasmConfig,
) -> Result<Box<dyn wasm_corpus::CorpusBackend>, pin_core::ScriptError> {
    Ok(Box::new(Native(pin_script::wasm::WasmScriptBackend::new(
        bin, names, cfg,
    )?)))
}

/// REQ-WEB-006, D10: the 82-line Wasm corpus (79 modules + 3 fuel
/// boundaries) on wasmi equals the same lines on native wasmtime running
/// the same instrumented module, line for line (load class, outcome per
/// call, exact fuel per call, queue digest, host RNG, memory, scores).
#[test]
fn wasm_corpus_equals_native_82_lines_req_web_006() {
    on_big_stack(|| {
        let got = wasm_corpus::wasm_corpus();
        let native = wasm_corpus::wasm_corpus_on(&native_loader);
        assert_eq!(wasm_corpus::wasm_corpus_len(), 82);
        let g: Vec<&str> = got.lines().collect();
        let n: Vec<&str> = native.lines().collect();
        assert_eq!(g.len(), 82);
        assert_eq!(n.len(), 82);
        let diffs: Vec<String> = g
            .iter()
            .zip(&n)
            .filter(|(a, b)| a != b)
            .map(|(a, b)| format!("wasmi  {a}\nnative {b}"))
            .collect();
        assert!(diffs.is_empty(), "{}", diffs.join("\n"));
        // The documented externref refusal (DECISIONS #171 / #173).
        let ext = g
            .iter()
            .find(|l| l.starts_with("feat_reference_types "))
            .unwrap();
        assert!(
            ext.contains("load=load:") && ext.contains("externref"),
            "{ext}"
        );
    });
}
