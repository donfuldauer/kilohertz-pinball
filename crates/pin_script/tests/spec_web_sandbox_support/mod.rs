//! Black-box harness for the #173 KP-079 spec tests (REQ-WEB-006, SPEC §3.4,
//! D10, D25, D45). Everything goes through the public API only:
//! `pin_script::wasm::{WasmConfig, WasmScriptBackend}`, `NameTables` and the
//! `pin_core` scripting contract, so the same file compiles on the pre-change
//! tree (where the golden files are blessed) and on the final tree.
//!
//! * [`run`] drives a module through a script of callbacks with a given
//!   `fuel_per_callback` and records, per call, the outcome class, a digest
//!   of the command queue, the host RNG's next value, the guest memory size
//!   and the scores.
//! * The fuel a call needs is not exposed by the API: [`threshold`] finds it
//!   by bisection on `WasmConfig::fuel_per_callback` (the smallest budget
//!   with which the script up to and including that call completes; the
//!   prefix is replayed on a fresh backend each time), and [`verify_fuel`]
//!   checks a recorded value with two runs (F completes, F - 1 faults with
//!   `BudgetExceeded` no later than that call).
//! * Golden files live in `tests/spec_fixtures/web_sandbox/`; with
//!   `KP173_BLESS=1` the tests write them instead of comparing (run only on
//!   the base commit, DECISIONS "#173 KP-079 (tester) — golden from the
//!   base commit").
#![allow(dead_code)]

pub mod corpus;

use corpus::{Call, Case};
use pin_core::{
    CoilId, DispenserId, DiverterId, FlipperId, HostCommandQueue, HostCtx, HostView, LampId,
    MagnetId, Pcg32, PersistKey, ProfileId, Rng, SceneId, ScriptError, SeedableRng, SoundId,
    SwitchEdge, SwitchId, TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::wasm::{WasmConfig, WasmScriptBackend};
use std::fmt::Write as _;
use std::path::PathBuf;
use std::sync::mpsc;
use std::time::Duration;

/// Host RNG seed of every corpus line (the spike's).
pub const SEED: u64 = 0x5eed;
/// `WasmConfig::engine().fuel_per_callback`.
pub const ENGINE_FUEL: u64 = 100_000;
/// The Wasm memory cap of `WasmConfig::engine()` (D25): 2 MiB.
pub const MEMORY_CAP: usize = 2 << 20;
/// Upper bound of every fuel bisection (brief item 3).
pub const MAX_BISECT: u64 = 1_000_000;
/// The per-tick budget (D45, SPEC §3.4).
pub const TICK_BUDGET: u64 = 200_000;
/// The env var that turns comparisons into golden writes.
pub const BLESS: &str = "KP173_BLESS";

/// True when the tests write the golden files (`KP173_BLESS=1`).
pub fn blessing() -> bool {
    std::env::var(BLESS).is_ok_and(|v| v == "1")
}

/// `WasmConfig::engine()` with `fuel` as the per-callback budget.
pub fn cfg(fuel: u64) -> WasmConfig {
    WasmConfig {
        memory_limit_bytes: MEMORY_CAP,
        fuel_per_callback: fuel,
    }
}

/// The golden directory.
pub fn golden_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/spec_fixtures/web_sandbox")
}

/// Reads golden file `name` (panics with a hint when missing).
pub fn read_golden(name: &str) -> String {
    let p = golden_dir().join(name);
    std::fs::read_to_string(&p).unwrap_or_else(|e| {
        panic!(
            "golden {} missing ({e}); bless it on the base commit with {BLESS}=1",
            p.display()
        )
    })
}

/// Writes golden file `name`.
pub fn write_golden(name: &str, text: &str) {
    let d = golden_dir();
    std::fs::create_dir_all(&d).expect("golden dir");
    std::fs::write(d.join(name), text).expect("write golden");
}

/// A production table's committed file.
pub fn table_file(table: &str, file: &str) -> Vec<u8> {
    let p = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../tables")
        .join(table)
        .join(file);
    std::fs::read(&p).unwrap_or_else(|e| panic!("{}: {e}", p.display()))
}

/// Runs `f` on a helper thread with an 8 MiB stack (the backend needs at
/// least `MIN_HOST_STACK_BYTES`) and fails if it does not come back within
/// `secs`. A hang guard, not a timing assertion (R6).
pub fn watchdog<T: Send + 'static>(
    what: &str,
    secs: u64,
    f: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (tx, rx) = mpsc::channel();
    let handle = std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(move || {
            let _ = tx.send(f());
        })
        .expect("spawn");
    match rx.recv_timeout(Duration::from_secs(secs)) {
        Ok(v) => v,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            panic!("{what}: not bounded (no result after {secs} s)")
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => match handle.join() {
            Err(p) => std::panic::resume_unwind(p),
            Ok(()) => unreachable!("worker ended without sending"),
        },
    }
}

/// FNV-1a 64 over `bytes`, continuing from `h` (start with [`FNV0`]).
pub fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// FNV-1a 64 offset basis.
pub const FNV0: u64 = 0xcbf2_9ce4_8422_2325;

/// A fixed binary encoding of every queue field (floats as bits), hashed.
pub fn queue_digest(q: &HostCommandQueue) -> u64 {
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

/// The names the corpus's `id_of` finds (the spike's).
pub fn corpus_names() -> NameTables {
    NameTables {
        switches: vec![("left_sling".into(), SwitchId(5))],
        ..NameTables::default()
    }
}

/// Name tables of a production table from its `table.toml` (a line scan):
/// switches by their `number`, every other kind numbered in file order,
/// persist keys in `keys` order. Only for deterministic, valid ids in the
/// scripted production runs (both trees see the same tables).
pub fn table_names(table: &str) -> NameTables {
    let text = String::from_utf8(table_file(table, "table.toml")).expect("utf-8");
    let mut n = NameTables::default();
    let mut section = String::new();
    let mut id: Option<String> = None;
    let mut number: Option<u16> = None;
    let mut counts = [0u16; 16];
    let mut flush =
        |n: &mut NameTables, section: &str, id: &mut Option<String>, num: &mut Option<u16>| {
            let Some(name) = id.take() else {
                *num = None;
                return;
            };
            let idx = |k: usize, counts: &mut [u16; 16]| {
                let v = counts[k];
                counts[k] += 1;
                v
            };
            match section {
                "[[switches]]" => {
                    if let Some(k) = num.take() {
                        n.switches.push((name, SwitchId(k)));
                    }
                }
                "[[coils]]" => n.coils.push((name, CoilId(idx(1, &mut counts)))),
                "[[lamps]]" => n.lamps.push((name, LampId(idx(2, &mut counts)))),
                "[[magnets]]" => n.magnets.push((name, MagnetId(idx(3, &mut counts)))),
                "[[diverters]]" => n.diverters.push((name, DiverterId(idx(4, &mut counts)))),
                "[[flippers]]" => n.flippers.push((name, FlipperId(idx(5, &mut counts)))),
                "[[dispensers]]" => n.dispensers.push((name, DispenserId(idx(6, &mut counts)))),
                "[[profiles]]" => n.profiles.push((name, ProfileId(idx(7, &mut counts)))),
                "[[sounds]]" => n.sounds.push((name, SoundId(idx(8, &mut counts)))),
                "[[scenes]]" => n.scenes.push((name, SceneId(idx(9, &mut counts)))),
                _ => {}
            }
            *num = None;
        };
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            flush(&mut n, &section, &mut id, &mut number);
            section = line.to_owned();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let (k, v) = (k.trim(), v.trim());
        match k {
            "id" => id = Some(v.trim_matches('"').to_owned()),
            "number" => number = v.parse().ok(),
            "keys" if section == "[persist]" => {
                let inner = v.trim_start_matches('[').trim_end_matches(']');
                for (i, key) in inner.split(',').enumerate() {
                    let key = key.trim().trim_matches('"');
                    if !key.is_empty() {
                        n.persist.push((key.to_owned(), PersistKey(i as u16)));
                    }
                }
            }
            _ => {}
        }
    }
    flush(&mut n, &section, &mut id, &mut number);
    n
}

/// Canonical fault classification (the spike's `norm`): trap texts are
/// reduced to their kind; host (`pinball.`) and load-check texts are kept.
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
        } else if l.contains("call stack")
            || l.contains("stack overflow")
            || l.contains("maximum call stack")
            || l.contains("stack exhausted")
            || l.contains("stack")
        {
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

/// At most `n` chars of `s` (with `…` when cut).
pub fn truncated(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_owned()
    } else {
        let mut t: String = s.chars().take(n).collect();
        t.push('…');
        t
    }
}

/// One callback of a script, with the sim tick it runs in.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Step {
    /// `HostView::tick` during the call (calls of one tick share the D45
    /// allowance; the queue is cleared when the tick changes).
    pub tick: u64,
    /// The callback.
    pub call: Call,
}

/// The corpus's script: call `i` runs in tick `i + 1` (one call per tick).
pub fn one_per_tick(calls: &[Call]) -> Vec<Step> {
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
pub struct Rec {
    /// `ok` / `budget` / `runtime:<kind>` / `skipped` (already faulted).
    pub outcome: String,
    /// The fault this call raised (None when ok or skipped).
    pub err: Option<ScriptError>,
    /// [`queue_digest`] after the call.
    pub q: u64,
    /// The host RNG's next `u64` after the call.
    pub rng: u64,
    /// `memory_size()` after the call.
    pub mem: usize,
    /// The queue's scores after the call.
    pub scores: Vec<(u8, i64)>,
    /// The queue after the call.
    pub queue: HostCommandQueue,
    /// `fault_count()` after the call.
    pub faults: u32,
}

/// A script run.
#[derive(Debug)]
pub struct Run {
    /// The load result.
    pub load: Result<(), ScriptError>,
    /// One record per executed call.
    pub recs: Vec<Rec>,
}

impl Run {
    /// Position `p` completed: 0 = the load, `p >= 1` = call `p - 1`.
    pub fn completed(&self, p: usize) -> bool {
        match p {
            0 => self.load.is_ok(),
            _ => self.recs.get(p - 1).is_some_and(|r| r.outcome == "ok"),
        }
    }

    /// The first failing position and its error.
    pub fn first_fault(&self) -> Option<(usize, ScriptError)> {
        if let Err(e) = &self.load {
            return Some((0, e.clone()));
        }
        self.recs
            .iter()
            .enumerate()
            .find_map(|(i, r)| r.err.clone().map(|e| (i + 1, e)))
    }
}

/// Loads `bytes` with `fuel` per callback and runs the first `upto` steps
/// of `script` (host RNG seeded with `seed`).
pub fn run(
    bytes: &[u8],
    names: &NameTables,
    script: &[Step],
    upto: usize,
    fuel: u64,
    seed: u64,
) -> Run {
    match WasmScriptBackend::new(bytes, names, cfg(fuel)) {
        Ok(mut b) => {
            let recs = drive(&mut b, &script[..upto.min(script.len())], seed);
            Run { load: Ok(()), recs }
        }
        Err(e) => Run {
            load: Err(e),
            recs: Vec::new(),
        },
    }
}

/// Runs `script` on a loaded backend.
pub fn drive(b: &mut WasmScriptBackend, script: &[Step], seed: u64) -> Vec<Rec> {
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
        let err = if faulted_now {
            Some(
                b.last_error()
                    .cloned()
                    .unwrap_or(ScriptError::Runtime("fault without last_error".into())),
            )
        } else {
            None
        };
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
            queue: cmd.clone(),
            faults: b.fault_count(),
        });
    }
    recs
}

/// A recorded fuel value.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Fuel {
    /// Not applicable (the call trapped otherwise, or was skipped).
    Na,
    /// The smallest `fuel_per_callback` with which this position completes.
    Exact(u64),
    /// Does not complete even with [`MAX_BISECT`].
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
    /// Parses [`Fuel`]'s `Display`.
    pub fn parse(s: &str) -> Option<Fuel> {
        if s == "-" {
            Some(Fuel::Na)
        } else if s == format!(">{MAX_BISECT}") {
            Some(Fuel::Above)
        } else {
            s.parse().ok().map(Fuel::Exact)
        }
    }
}

/// A module and its script, the unit the fuel helpers work on.
pub struct Subject<'a> {
    /// Module bytes.
    pub bytes: &'a [u8],
    /// Name tables.
    pub names: &'a NameTables,
    /// The script.
    pub script: &'a [Step],
    /// Host RNG seed.
    pub seed: u64,
}

impl Subject<'_> {
    /// Runs positions `0..=p` with `fuel`.
    pub fn run_to(&self, p: usize, fuel: u64) -> Run {
        run(self.bytes, self.names, self.script, p, fuel, self.seed)
    }

    fn ok(&self, p: usize, fuel: u64) -> bool {
        self.run_to(p, fuel).completed(p)
    }
}

/// The smallest `fuel_per_callback` in `1..=MAX_BISECT` with which positions
/// `0..=p` all complete; `hint` is the answer for `p - 1` (a lower bound).
/// Galloping from the hint, then bisection; completion is monotone in the
/// budget.
pub fn threshold(s: &Subject<'_>, p: usize, hint: u64) -> Fuel {
    let start = hint.max(1);
    if s.ok(p, start) {
        return Fuel::Exact(start);
    }
    let mut lo = start; // fails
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

/// Checks a recorded fuel value with fresh runs: `Exact(F)`: position `p`
/// completes with F, and with F - 1 the first fault is `BudgetExceeded` at a
/// position `<= p` (so `p` does not complete); `Above`: with
/// [`MAX_BISECT`] the first fault is `BudgetExceeded` at a position `<= p`.
/// `Err` explains the mismatch.
pub fn verify_fuel(s: &Subject<'_>, p: usize, f: Fuel) -> Result<(), String> {
    let budget_fault_by = |r: &Run, what: &str| -> Result<(), String> {
        match r.first_fault() {
            Some((q, ScriptError::BudgetExceeded)) if q <= p => Ok(()),
            other => Err(format!(
                "{what}: expected BudgetExceeded at a position <= {p}, got {other:?}"
            )),
        }
    };
    match f {
        Fuel::Na => Ok(()),
        Fuel::Exact(n) => {
            let r = s.run_to(p, n);
            if !r.completed(p) {
                return Err(format!(
                    "fuel {n}: position {p} did not complete ({:?})",
                    r.first_fault()
                ));
            }
            if n > 1 {
                let r = s.run_to(p, n - 1);
                if r.completed(p) {
                    return Err(format!("fuel {}: position {p} still completes", n - 1));
                }
                budget_fault_by(&r, &format!("fuel {}", n - 1))?;
            }
            Ok(())
        }
        Fuel::Above => {
            let r = s.run_to(p, MAX_BISECT);
            budget_fault_by(&r, &format!("fuel {MAX_BISECT}"))
        }
    }
}

/// How the fuel fields of a line are obtained.
pub enum FuelMode<'a> {
    /// By bisection (bless).
    Bisect,
    /// Taken from a golden line and verified with [`verify_fuel`]; a value
    /// that does not verify is re-measured by bisection (so the line shows
    /// the new value).
    Verify(&'a [Fuel]),
}

/// The fuel field of every position of an engine run: needed for the load
/// and for each call that completed or ran out of budget.
pub fn fuel_fields(s: &Subject<'_>, engine: &Run, mode: &FuelMode<'_>) -> Vec<Fuel> {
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
        let f = match mode {
            FuelMode::Bisect => threshold(s, p, hint),
            FuelMode::Verify(g) => {
                let want = g.get(p).copied().unwrap_or(Fuel::Na);
                if want != Fuel::Na && verify_fuel(s, p, want).is_ok() {
                    want
                } else {
                    threshold(s, p, hint)
                }
            }
        };
        if let Fuel::Exact(n) = f {
            hint = n;
        }
        out.push(f);
    }
    out
}

/// One golden line: `name | load=… F=… | Call=outcome F=… q=… rng=… mem=…
/// scores=[…] | …`.
pub fn line(name: &str, script: &[Step], engine: &Run, fuel: &[Fuel]) -> String {
    let mut out = name.to_owned();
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

/// The fuel fields of a golden line, by position.
pub fn parse_fuels(line: &str) -> Vec<Fuel> {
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

/// The classification of a line: its load and per-call outcomes.
pub fn classes(line: &str) -> Vec<String> {
    line.split(" | ")
        .map(|seg| seg.split(" F=").next().unwrap_or(seg).to_owned())
        .collect()
}

/// Runs one corpus case with the engine budget and the given fuel mode.
pub fn case_line(c: &Case, mode: &FuelMode<'_>) -> (String, Run) {
    let names = corpus_names();
    let script = one_per_tick(&c.calls);
    let s = Subject {
        bytes: &c.bytes,
        names: &names,
        script: &script,
        seed: SEED,
    };
    let engine = s.run_to(script.len(), ENGINE_FUEL);
    let fuel = fuel_fields(&s, &engine, mode);
    (line(c.name, &script, &engine, &fuel), engine)
}

/// The spike's fuel-boundary cases (switch id = loop count).
pub const BOUNDARY_CASES: [&str; 3] = [
    "fuel_boundary_random_loop",
    "memory_fill_small_const_loop",
    "memory_fill_const_via_local",
];

/// A boundary line: the largest loop count `n` (switch id, one
/// `on_switch_edge(n, closed)` call on a fresh backend with the engine
/// budget, RNG seed 1, no `on_init`, as the spike) that completes, with the
/// fuel and RNG of `n` and `n + 1`. In verify mode `golden` is the golden
/// line: its `n` is checked with two runs and its fuel fields verified.
pub fn boundary_line(c: &Case, golden: Option<&str>) -> String {
    let names = corpus_names();
    let one = |n: u16| one_per_tick(&[Call::Switch(n, true)]);
    let ok = |n: u16| run(&c.bytes, &names, &one(n), 1, ENGINE_FUEL, 1).completed(1);
    let golden_n = golden.and_then(|g| {
        g.split(' ')
            .find_map(|t| t.strip_prefix("last_ok="))
            .and_then(|v| v.parse::<u16>().ok())
    });
    let n = match golden_n {
        Some(n) if n < u16::MAX && ok(n) && !ok(n + 1) => n,
        _ => {
            if ok(u16::MAX) {
                return format!("boundary {} last_ok>=65535", c.name);
            }
            if !ok(1) {
                return format!("boundary {} last_ok<1", c.name);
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
    let golden_fuels = golden.map(parse_fuels);
    let mut out = format!("boundary {} last_ok={n}", c.name);
    for (k, m) in [n, n + 1].into_iter().enumerate() {
        let script = one(m);
        let s = Subject {
            bytes: &c.bytes,
            names: &names,
            script: &script,
            seed: 1,
        };
        let engine = s.run_to(1, ENGINE_FUEL);
        let fuel = match &golden_fuels {
            None => fuel_fields(&s, &engine, &FuelMode::Bisect),
            Some(g) => {
                // Segment k + 1 of the golden line holds call m's fuel.
                let want = vec![Fuel::Na, g.get(k + 1).copied().unwrap_or(Fuel::Na)];
                fuel_fields(&s, &engine, &FuelMode::Verify(&want))
            }
        };
        let r = &engine.recs[0];
        let _ = write!(
            out,
            " | n={m}={} F={} rng={:016x} scores={:?}",
            r.outcome, fuel[1], r.rng, r.scores
        );
    }
    out
}

/// The spike's recursion module: `on_switch_edge(n, _)` recurses `n` deep,
/// each frame keeping `locals` loaded i32 locals live across the call.
pub fn recursion_module(locals: u32) -> Vec<u8> {
    let mut body = String::new();
    for i in 1..=locals {
        let _ = write!(
            body,
            "(local.set {i} (i32.load offset={} (i32.const 0)))",
            (i % 8000) * 4
        );
    }
    body.push_str("(if (local.get 0) (then (call $r (i32.sub (local.get 0) (i32.const 1)))))");
    let mut sum = "(local.get 0)".to_owned();
    for i in 1..=locals {
        sum = format!("(i32.add {sum} (local.get {i}))");
    }
    let _ = write!(body, "(global.set $g {sum})");
    let decl = if locals > 0 {
        format!("(local {})", "i32 ".repeat(locals as usize))
    } else {
        String::new()
    };
    corpus::wat(&format!(
        r#"(module (memory (export "memory") 1) (global $g (mut i32) (i32.const 0))
  (func $r (param i32) {decl} {body})
  (func (export "on_init")) (func (export "on_tick"))
  (func (export "on_switch_edge") (param i32 i32) (call $r (local.get 0))))"#
    ))
}

/// Lua 5.4 `math.random(lo, hi)` over the host PCG (`project` in
/// lmathlib.c), the backend's `pinball.random`; the test's own oracle.
pub fn lua_random(lo: i64, hi: i64, rng: &mut Pcg32) -> i64 {
    let mut ran = rng.next_u64();
    let n = (hi as u64).wrapping_sub(lo as u64);
    if n & n.wrapping_add(1) == 0 {
        ran &= n;
    } else {
        let mut lim = n;
        lim |= lim >> 1;
        lim |= lim >> 2;
        lim |= lim >> 4;
        lim |= lim >> 8;
        lim |= lim >> 16;
        lim |= lim >> 32;
        loop {
            ran &= lim;
            if ran <= n {
                break;
            }
            ran = rng.next_u64();
        }
    }
    (lo as u64).wrapping_add(ran) as i64
}

/// The host RNG's next value after `k` `random(lo, hi)` draws from `seed`.
pub fn rng_after_draws(seed: u64, k: usize, lo: i64, hi: i64) -> u64 {
    let mut r = Pcg32::seed_from_u64(seed);
    for _ in 0..k {
        lua_random(lo, hi, &mut r);
    }
    r.next_u64()
}

/// How many `random(lo, hi)` draws from `seed` give `next` as the RNG's next
/// value (searching up to `max` draws).
pub fn draws_until(seed: u64, next: u64, lo: i64, hi: i64, max: usize) -> Option<usize> {
    let mut r = Pcg32::seed_from_u64(seed);
    for k in 0..=max {
        if r.clone().next_u64() == next {
            return Some(k);
        }
        lua_random(lo, hi, &mut r);
    }
    None
}

/// The step function of [`threshold`] over a whole script: every position
/// whose fuel exceeds that of all earlier positions ("records"), with its
/// exact threshold. A run with the current record's budget faults with
/// `BudgetExceeded` at exactly the next record; each record is then
/// bisected. Positions that fault otherwise end the search (recorded with
/// [`Fuel::Na`]).
pub fn records(s: &Subject<'_>) -> Vec<(usize, Fuel)> {
    let last = s.script.len();
    let mut out = Vec::new();
    let mut p = 0;
    let mut f = threshold(s, 0, 1);
    loop {
        out.push((p, f));
        let Fuel::Exact(b) = f else { break };
        let r = s.run_to(last, b);
        match r.first_fault() {
            None => break,
            Some((q, ScriptError::BudgetExceeded)) => {
                p = q;
                f = threshold(s, q, b);
            }
            Some((q, _)) => {
                out.push((q, Fuel::Na));
                break;
            }
        }
    }
    out
}
