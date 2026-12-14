//! The 82-line adversarial Wasm corpus (REQ-WEB-006, SPEC §3.4, D10, D25,
//! D45) on `WasmiBackend`, by the same code natively and in the module.
//!
//! The 79 modules are `tests/fixtures/corpus/wasm_cases.rs`, a byte-for-byte
//! copy of `pin_script`'s `spec_web_sandbox_support/corpus.rs` (KP-079's
//! recreation of the S4 corpus), built from WAT with the `wat` crate and
//! byte mutations of the committed `tables/apex_circuit/rules.wasm`. Each
//! line is `pin_script`'s format (`spec_web_sandbox_support::line` and
//! `boundary_line`): load class, per call outcome class, the exact fuel
//! per call `F` (the smallest per-callback budget with which the script up
//! to that call completes), the queue digest, the host RNG, guest memory
//! size and scores; then the three fuel-boundary lines. Fuel values are
//! taken from `pin_script`'s committed golden as hints and verified on the
//! engine with two runs each (F completes, F - 1 runs out of budget); a
//! value that does not verify is measured again by bisection, so a line
//! always shows what this engine does.
#![forbid(unsafe_code)]

use pin_core::{
    HostCommandQueue, HostCtx, HostView, Pcg32, Rng, ScriptError, SeedableRng, SwitchEdge,
    SwitchId, TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::wasm::WasmConfig;
use pin_script::wasm::wasmi::WasmiBackend;
use std::fmt::Write as _;

/// The KP-079 case table, verbatim.
#[allow(dead_code, missing_docs, clippy::all, clippy::pedantic)]
#[rustfmt::skip]
#[path = "../../tests/fixtures/corpus/wasm_cases.rs"]
mod cases;

use cases::{Call, Case};

/// The production module the byte mutations start from.
const PROD: &[u8] = include_bytes!("../../../../tables/apex_circuit/rules.wasm");

/// The native golden lines, used only as fuel hints (each verified).
const GOLDEN: &str = include_str!("../../tests/fixtures/corpus/wasm_golden.txt");

/// Host RNG seed of every corpus line.
pub const SEED: u64 = 0x5eed;
/// `WasmConfig::engine().fuel_per_callback`.
pub const ENGINE_FUEL: u64 = 100_000;
/// The Wasm memory cap of `WasmConfig::engine()` (2 MiB).
pub const MEMORY_CAP: usize = 2 << 20;
/// Upper bound of every fuel bisection.
pub const MAX_BISECT: u64 = 1_000_000;
/// The fuel-boundary cases (switch id = loop count).
pub const BOUNDARY_CASES: [&str; 3] = [
    "fuel_boundary_random_loop",
    "memory_fill_small_const_loop",
    "memory_fill_const_via_local",
];

const FNV0: u64 = 0xcbf2_9ce4_8422_2325;

fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn cfg(fuel: u64) -> WasmConfig {
    WasmConfig {
        memory_limit_bytes: MEMORY_CAP,
        fuel_per_callback: fuel,
    }
}

/// The corpus's queue digest: a tagged binary encoding of every field.
fn queue_digest(q: &HostCommandQueue) -> u64 {
    let mut b: Vec<u8> = Vec::new();
    let tag = |b: &mut Vec<u8>, t: u8, n: usize| {
        b.push(t);
        b.extend_from_slice(&(n as u32).to_le_bytes());
    };
    tag(&mut b, 1, q.coil_pulses.len());
    for (c, ms) in &q.coil_pulses {
        b.extend_from_slice(&c.0.to_le_bytes());
        b.extend_from_slice(&ms.to_le_bytes());
    }
    tag(&mut b, 2, q.coil_holds.len());
    for (c, on) in &q.coil_holds {
        b.extend_from_slice(&c.0.to_le_bytes());
        b.push(u8::from(*on));
    }
    tag(&mut b, 3, q.magnets.len());
    for (m, p) in &q.magnets {
        b.extend_from_slice(&m.0.to_le_bytes());
        b.extend_from_slice(&p.to_bits().to_le_bytes());
    }
    tag(&mut b, 4, q.zippers.len());
    for (f, c) in &q.zippers {
        b.extend_from_slice(&f.0.to_le_bytes());
        b.push(u8::from(*c));
    }
    tag(&mut b, 5, q.diverters.len());
    for (d, on) in &q.diverters {
        b.extend_from_slice(&d.0.to_le_bytes());
        b.push(u8::from(*on));
    }
    tag(&mut b, 6, q.ball_spawns.len());
    for (d, p) in &q.ball_spawns {
        b.extend_from_slice(&d.0.to_le_bytes());
        b.extend_from_slice(&p.0.to_le_bytes());
    }
    tag(&mut b, 7, q.lamps.len());
    for (l, i) in &q.lamps {
        b.extend_from_slice(&l.0.to_le_bytes());
        b.extend_from_slice(&i.to_bits().to_le_bytes());
    }
    tag(&mut b, 8, usize::from(q.gi_tint.is_some()));
    if let Some(t) = q.gi_tint {
        for c in t {
            b.extend_from_slice(&c.to_bits().to_le_bytes());
        }
    }
    tag(&mut b, 9, q.scores.len());
    for (p, s) in &q.scores {
        b.push(*p);
        b.extend_from_slice(&s.to_le_bytes());
    }
    tag(&mut b, 10, q.display_scenes.len());
    for s in &q.display_scenes {
        b.extend_from_slice(&s.0.to_le_bytes());
    }
    tag(&mut b, 11, q.sounds.len());
    for (s, g) in &q.sounds {
        b.extend_from_slice(&s.0.to_le_bytes());
        b.extend_from_slice(&g.to_bits().to_le_bytes());
    }
    tag(&mut b, 12, q.persist_writes.len());
    for (k, v) in &q.persist_writes {
        b.extend_from_slice(&k.0.to_le_bytes());
        b.extend_from_slice(&v.to_le_bytes());
    }
    fnv(FNV0, &b)
}

/// The names the corpus's `id_of` finds.
fn corpus_names() -> NameTables {
    NameTables {
        switches: vec![("left_sling".into(), SwitchId(5))],
        ..NameTables::default()
    }
}

/// At most `n` chars of `s` (with `…` when cut).
fn truncated(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_owned()
    } else {
        let mut t: String = s.chars().take(n).collect();
        t.push('…');
        t
    }
}

/// The corpus's fault classification: trap texts reduced to their kind;
/// host (`pinball.`) and load-check texts kept.
#[must_use]
pub fn norm(e: &ScriptError) -> String {
    let kind = |m: &str| -> String {
        let l = m.to_ascii_lowercase();
        let k = if l.contains("pinball.") {
            return format!("host:{}", truncated(m, 160));
        } else if l.contains("unreachable") {
            "unreachable"
        } else if l.contains("divide by zero")
            || l.contains("division by zero")
            || l.contains("divided by zero")
        {
            "div0"
        } else if l.contains("integer overflow") || l.contains("divide result unrepresentable") {
            "int-overflow"
        } else if l.contains("invalid conversion")
            || l.contains("float unrepresentable")
            || l.contains("conversion to integer")
        {
            "bad-conversion"
        } else if l.contains("stack") {
            "stack"
        } else if l.contains("indirect call type mismatch") || l.contains("signature") {
            "sig-mismatch"
        } else if l.contains("uninitialized element") || l.contains("null") {
            "null-ref"
        } else if l.contains("table") || l.contains("element") {
            "oob-table"
        } else if l.contains("memory") || l.contains("out of bounds") {
            "oob-memory"
        } else {
            return format!("other:{}", truncated(m, 160));
        };
        k.to_owned()
    };
    match e {
        ScriptError::BudgetExceeded => "budget".into(),
        ScriptError::MemoryLimit => "memlimit".into(),
        ScriptError::Runtime(m) => format!("runtime:{}", kind(m)),
        ScriptError::Load(m) => {
            let l = m.to_ascii_lowercase();
            let trap = [
                "unreachable",
                "out of bounds",
                "divide",
                "overflow",
                "call stack",
                "pinball.",
                "stack",
            ]
            .iter()
            .any(|k| l.contains(k))
                && !l.starts_with("module ")
                && !l.starts_with("unsupported import")
                && !l.starts_with("export ")
                && !l.starts_with("missing export");
            if trap {
                format!("load-trap:{}", kind(m))
            } else {
                format!("load:{}", truncated(&m.replace('\n', " "), 120))
            }
        }
        other => format!("{other:?}"),
    }
}

/// One callback of a script with the tick it runs in.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct Step {
    tick: u64,
    call: Call,
}

fn one_per_tick(calls: &[Call]) -> Vec<Step> {
    calls
        .iter()
        .enumerate()
        .map(|(i, &call)| Step {
            tick: i as u64 + 1,
            call,
        })
        .collect()
}

/// What one call did.
#[derive(Clone, Debug, PartialEq)]
struct Rec {
    outcome: String,
    err: Option<ScriptError>,
    q: u64,
    rng: u64,
    mem: usize,
    scores: Vec<(u8, i64)>,
}

/// A script run.
#[derive(Debug)]
struct Run {
    load: Result<(), ScriptError>,
    recs: Vec<Rec>,
}

impl Run {
    fn completed(&self, p: usize) -> bool {
        match p {
            0 => self.load.is_ok(),
            _ => self.recs.get(p - 1).is_some_and(|r| r.outcome == "ok"),
        }
    }

    fn first_fault(&self) -> Option<(usize, ScriptError)> {
        if let Err(e) = &self.load {
            return Some((0, e.clone()));
        }
        self.recs
            .iter()
            .enumerate()
            .find_map(|(i, r)| r.err.clone().map(|e| (i + 1, e)))
    }
}

/// A rules backend the corpus can drive: the callbacks plus the fault
/// state and the guest memory size. Implemented for `WasmiBackend`; a
/// native test wraps `pin_script`'s wasmtime backend in it to produce the
/// reference lines.
pub trait CorpusBackend: TableScriptBackend {
    /// Whether the backend is in its tilt state.
    fn is_faulted(&self) -> bool;
    /// Faults since load.
    fn fault_count(&self) -> u32;
    /// The last fault's error.
    fn last_error(&self) -> Option<&ScriptError>;
    /// Guest memory size, bytes.
    fn memory_size(&self) -> usize;
}

impl CorpusBackend for WasmiBackend {
    fn is_faulted(&self) -> bool {
        WasmiBackend::is_faulted(self)
    }
    fn fault_count(&self) -> u32 {
        WasmiBackend::fault_count(self)
    }
    fn last_error(&self) -> Option<&ScriptError> {
        WasmiBackend::last_error(self)
    }
    fn memory_size(&self) -> usize {
        WasmiBackend::memory_size(self)
    }
}

/// Builds a corpus backend from module binary, name tables and limits.
pub type Loader =
    dyn Fn(&[u8], &NameTables, WasmConfig) -> Result<Box<dyn CorpusBackend>, ScriptError>;

/// The web engine's loader: `WasmiBackend::new`.
///
/// # Errors
/// The backend's load error.
pub fn wasmi_loader(
    bin: &[u8],
    names: &NameTables,
    cfg: WasmConfig,
) -> Result<Box<dyn CorpusBackend>, ScriptError> {
    Ok(Box::new(WasmiBackend::new(bin, names, cfg)?))
}

/// Loads `bytes` with `fuel` per callback and runs the first `upto` steps.
fn run(
    load: &Loader,
    bytes: &[u8],
    names: &NameTables,
    script: &[Step],
    upto: usize,
    fuel: u64,
    seed: u64,
) -> Run {
    let b = crate::engine::wasm_binary(bytes).and_then(|bin| load(&bin, names, cfg(fuel)));
    match b {
        Ok(mut b) => {
            let recs = drive(b.as_mut(), &script[..upto.min(script.len())], seed);
            Run { load: Ok(()), recs }
        }
        Err(e) => Run {
            load: Err(e),
            recs: Vec::new(),
        },
    }
}

fn drive(b: &mut dyn CorpusBackend, script: &[Step], seed: u64) -> Vec<Rec> {
    let mut view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(seed);
    let mut cmd = HostCommandQueue::default();
    let mut recs = Vec::with_capacity(script.len());
    let mut last_tick = None;
    for s in script {
        if last_tick != Some(s.tick) {
            cmd.clear();
            last_tick = Some(s.tick);
        }
        view.tick = s.tick;
        if let Call::Switch(id, closed) = s.call {
            view.set_switch(SwitchId(id), closed);
        }
        let was = b.is_faulted();
        let before = b.fault_count();
        {
            let mut ctx = HostCtx {
                view: &view,
                rng: &mut rng,
                cmd: &mut cmd,
            };
            match s.call {
                Call::Init => b.on_init(&mut ctx),
                Call::Tick => b.on_tick(&mut ctx),
                Call::Switch(id, closed) => b.on_switch_edge(
                    SwitchId(id),
                    if closed {
                        SwitchEdge::Closed
                    } else {
                        SwitchEdge::Opened
                    },
                    &mut ctx,
                ),
            }
        }
        let faulted_now = b.fault_count() > before;
        let err = faulted_now.then(|| {
            b.last_error()
                .cloned()
                .unwrap_or(ScriptError::Runtime("fault without last_error".into()))
        });
        let outcome = if was && !faulted_now {
            "skipped".to_owned()
        } else if let Some(e) = &err {
            norm(e)
        } else {
            "ok".to_owned()
        };
        recs.push(Rec {
            outcome,
            err,
            q: queue_digest(&cmd),
            rng: rng.clone().next_u64(),
            mem: b.memory_size(),
            scores: cmd.scores.to_vec(),
        });
    }
    recs
}

/// A recorded fuel value.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Fuel {
    Na,
    Exact(u64),
    Above,
}

impl std::fmt::Display for Fuel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Fuel::Na => f.write_str("-"),
            Fuel::Exact(n) => write!(f, "{n}"),
            Fuel::Above => write!(f, ">{MAX_BISECT}"),
        }
    }
}

impl Fuel {
    fn parse(s: &str) -> Option<Fuel> {
        if s == "-" {
            Some(Fuel::Na)
        } else if s == format!(">{MAX_BISECT}") {
            Some(Fuel::Above)
        } else {
            s.parse().ok().map(Fuel::Exact)
        }
    }
}

struct Subject<'a> {
    load: &'a Loader,
    bytes: &'a [u8],
    names: &'a NameTables,
    script: &'a [Step],
    seed: u64,
}

impl Subject<'_> {
    fn run_to(&self, p: usize, fuel: u64) -> Run {
        run(
            self.load,
            self.bytes,
            self.names,
            self.script,
            p,
            fuel,
            self.seed,
        )
    }

    fn ok(&self, p: usize, fuel: u64) -> bool {
        self.run_to(p, fuel).completed(p)
    }
}

/// The smallest budget in `1..=MAX_BISECT` with which positions `0..=p`
/// complete (galloping from `hint`, then bisection).
fn threshold(s: &Subject<'_>, p: usize, hint: u64) -> Fuel {
    let start = hint.max(1);
    if s.ok(p, start) {
        return Fuel::Exact(start);
    }
    let mut lo = start;
    let mut step = start.max(16);
    let mut hi;
    loop {
        hi = (lo + step).min(MAX_BISECT);
        if s.ok(p, hi) {
            break;
        }
        if hi == MAX_BISECT {
            return Fuel::Above;
        }
        lo = hi;
        step = step.saturating_mul(2);
    }
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if s.ok(p, mid) {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    Fuel::Exact(hi)
}

/// Checks a fuel value with fresh runs (F completes, F - 1 faults with
/// `BudgetExceeded` no later than `p`).
fn verify_fuel(s: &Subject<'_>, p: usize, f: Fuel) -> bool {
    let budget_fault_by =
        |r: &Run| matches!(r.first_fault(), Some((q, ScriptError::BudgetExceeded)) if q <= p);
    match f {
        Fuel::Na => true,
        Fuel::Exact(n) => {
            if !s.run_to(p, n).completed(p) {
                return false;
            }
            if n > 1 {
                let r = s.run_to(p, n - 1);
                if r.completed(p) || !budget_fault_by(&r) {
                    return false;
                }
            }
            true
        }
        Fuel::Above => budget_fault_by(&s.run_to(p, MAX_BISECT)),
    }
}

/// The fuel field of every position of a run, from verified hints.
fn fuel_fields(s: &Subject<'_>, engine: &Run, hints: &[Fuel]) -> Vec<Fuel> {
    let mut out = Vec::new();
    let needs = |p: usize| -> bool {
        if p == 0 {
            matches!(engine.load, Ok(()) | Err(ScriptError::BudgetExceeded))
        } else {
            let o = &engine.recs[p - 1].outcome;
            o == "ok" || o == "budget"
        }
    };
    let mut hint = 1u64;
    for p in 0..=engine.recs.len() {
        if !needs(p) {
            out.push(Fuel::Na);
            continue;
        }
        let want = hints.get(p).copied().unwrap_or(Fuel::Na);
        let f = if want != Fuel::Na && verify_fuel(s, p, want) {
            want
        } else {
            threshold(s, p, hint)
        };
        if let Fuel::Exact(n) = f {
            hint = n;
        }
        out.push(f);
    }
    out
}

fn parse_fuels(line: &str) -> Vec<Fuel> {
    line.split(" | ")
        .skip(1)
        .map(|seg| {
            seg.split(' ')
                .find_map(|t| t.strip_prefix("F="))
                .and_then(Fuel::parse)
                .unwrap_or(Fuel::Na)
        })
        .collect()
}

/// The golden line of `key` (a case name or `boundary <name>`).
fn golden(key: &str) -> Option<&'static str> {
    GOLDEN
        .lines()
        .find(|l| !l.starts_with('#') && (l.strip_prefix(key).is_some_and(|r| r.starts_with(' '))))
}

fn case_line(load: &Loader, c: &Case) -> String {
    let names = corpus_names();
    let script = one_per_tick(&c.calls);
    let s = Subject {
        load,
        bytes: &c.bytes,
        names: &names,
        script: &script,
        seed: SEED,
    };
    let engine = s.run_to(script.len(), ENGINE_FUEL);
    let hints = golden(c.name).map(parse_fuels).unwrap_or_default();
    let fuel = fuel_fields(&s, &engine, &hints);
    let mut out = c.name.to_owned();
    match &engine.load {
        Ok(()) => {
            let _ = write!(out, " | load=ok F={}", fuel[0]);
        }
        Err(e) => {
            let _ = write!(out, " | load={} F={}", norm(e), fuel[0]);
        }
    }
    for (i, r) in engine.recs.iter().enumerate() {
        let scores: Vec<String> = r
            .scores
            .iter()
            .map(|(p, s)| format!("{p}:{s:#x}"))
            .collect();
        let _ = write!(
            out,
            " | {:?}={} F={} q={:016x} rng={:016x} mem={} scores=[{}]",
            script[i].call,
            r.outcome,
            fuel[i + 1],
            r.q,
            r.rng,
            r.mem,
            scores.join(",")
        );
    }
    out
}

fn boundary_line(load: &Loader, c: &Case) -> String {
    let names = corpus_names();
    let one = |n: u16| one_per_tick(&[Call::Switch(n, true)]);
    let ok = |n: u16| run(load, &c.bytes, &names, &one(n), 1, ENGINE_FUEL, 1).completed(1);
    let key = format!("boundary {}", c.name);
    let g = golden(&key);
    let golden_n = g.and_then(|g| {
        g.split(' ')
            .find_map(|t| t.strip_prefix("last_ok="))
            .and_then(|v| v.parse::<u16>().ok())
    });
    let n = match golden_n {
        Some(n) if n < u16::MAX && ok(n) && !ok(n + 1) => n,
        _ => {
            if ok(u16::MAX) {
                return format!("{key} last_ok>=65535");
            }
            if !ok(1) {
                return format!("{key} last_ok<1");
            }
            let (mut lo, mut hi) = (1u16, u16::MAX);
            while hi - lo > 1 {
                let mid = lo + (hi - lo) / 2;
                if ok(mid) {
                    lo = mid;
                } else {
                    hi = mid;
                }
            }
            lo
        }
    };
    let golden_fuels = g.map(parse_fuels).unwrap_or_default();
    let mut out = format!("{key} last_ok={n}");
    for (k, m) in [n, n + 1].into_iter().enumerate() {
        let script = one(m);
        let s = Subject {
            load,
            bytes: &c.bytes,
            names: &names,
            script: &script,
            seed: 1,
        };
        let engine = s.run_to(1, ENGINE_FUEL);
        let want = vec![
            Fuel::Na,
            golden_fuels.get(k + 1).copied().unwrap_or(Fuel::Na),
        ];
        let fuel = fuel_fields(&s, &engine, &want);
        let r = &engine.recs[0];
        let _ = write!(
            out,
            " | n={m}={} F={} rng={:016x} scores={:?}",
            r.outcome, fuel[1], r.rng, r.scores
        );
    }
    out
}

/// The 82-line corpus on `WasmiBackend` ([`wasm_corpus_on`] with
/// [`wasmi_loader`]).
#[must_use]
pub fn wasm_corpus() -> String {
    wasm_corpus_on(&wasmi_loader)
}

/// The 82-line corpus on the backend `load` builds: 79 case lines then
/// the three boundary lines, each `\n`-terminated. WAT cases are converted
/// by [`crate::engine::wasm_binary`] first, for every backend alike.
#[must_use]
pub fn wasm_corpus_on(load: &Loader) -> String {
    let cases = cases::corpus(PROD);
    let mut s = String::new();
    for c in &cases {
        let _ = writeln!(s, "{}", case_line(load, c));
    }
    for b in BOUNDARY_CASES {
        if let Some(c) = cases.iter().find(|c| c.name == b) {
            let _ = writeln!(s, "{}", boundary_line(load, c));
        }
    }
    s
}

/// Lines of [`wasm_corpus`] (79 modules + 3 boundaries).
#[must_use]
pub fn wasm_corpus_len() -> usize {
    cases::corpus(PROD).len() + BOUNDARY_CASES.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn norm_classes() {
        assert_eq!(norm(&ScriptError::BudgetExceeded), "budget");
        assert_eq!(norm(&ScriptError::MemoryLimit), "memlimit");
        assert_eq!(
            norm(&ScriptError::Runtime("wasm trap: unreachable".into())),
            "runtime:unreachable"
        );
        assert_eq!(
            norm(&ScriptError::Runtime("integer divide by zero".into())),
            "runtime:div0"
        );
        assert_eq!(
            norm(&ScriptError::Runtime("integer overflow".into())),
            "runtime:int-overflow"
        );
        assert_eq!(
            norm(&ScriptError::Runtime(
                "invalid conversion to integer".into()
            )),
            "runtime:bad-conversion"
        );
        assert_eq!(
            norm(&ScriptError::Runtime("call stack exhausted".into())),
            "runtime:stack"
        );
        assert_eq!(
            norm(&ScriptError::Runtime("indirect call type mismatch".into())),
            "runtime:sig-mismatch"
        );
        assert_eq!(
            norm(&ScriptError::Runtime("uninitialized element".into())),
            "runtime:null-ref"
        );
        assert_eq!(
            norm(&ScriptError::Runtime("undefined table index".into())),
            "runtime:oob-table"
        );
        assert_eq!(
            norm(&ScriptError::Runtime("out of bounds memory access".into())),
            "runtime:oob-memory"
        );
        assert!(norm(&ScriptError::Runtime("weird".into())).starts_with("runtime:other:"));
        assert!(norm(&ScriptError::Runtime("pinball.x: bad".into())).starts_with("runtime:host:"));
        assert_eq!(
            norm(&ScriptError::Load("start: unreachable".into())),
            "load-trap:unreachable"
        );
        assert_eq!(
            norm(&ScriptError::Load("missing export memory".into())),
            "load:missing export memory"
        );
        assert!(
            norm(&ScriptError::UnsupportedBackend("x".into())).starts_with("UnsupportedBackend")
        );
        assert_eq!(truncated("abc", 2), "ab…");
        assert_eq!(Fuel::parse(">1000000"), Some(Fuel::Above));
        assert_eq!(Fuel::parse("-"), Some(Fuel::Na));
        assert_eq!(Fuel::parse("x"), None);
        assert_eq!(Fuel::Above.to_string(), ">1000000");
    }
}
