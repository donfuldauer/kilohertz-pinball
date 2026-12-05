//! Black-box harness for the #174 KP-080 wasmi spec tests (REQ-WEB-006,
//! SPEC §0 D10, SPEC §3.4, D25, D45).
//!
//! The KP-079 harness (`spec_web_sandbox_support`, included read-only as
//! [`web`]) is typed against the native `WasmScriptBackend`. This module
//! abstracts over the two engines that run the instrumented module:
//! [`Engine::Native`] (wasmtime, the reference) and [`Engine::Wasmi`]
//! (`pin_script::wasm::wasmi::WasmiBackend`), and re-implements the
//! backend-dependent parts of that harness (`run`, `drive`, the fuel
//! bisection, the corpus and boundary lines) on top of a [`Be`] trait
//! object. Everything else (the corpus, `norm`, `queue_digest`, `line`,
//! the name tables, `watchdog`) is the KP-079 code itself, so both engines
//! are measured by exactly the same rules.
#![allow(dead_code)]

#[path = "../spec_web_sandbox_support/mod.rs"]
pub mod web;

pub mod names;

use pin_core::{
    HostCommandQueue, HostCtx, HostView, Pcg32, Rng, ScriptError, SeedableRng, SwitchEdge,
    SwitchId, TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::wasm::wasmi::WasmiBackend;
use pin_script::wasm::{WasmConfig, WasmScriptBackend};
use std::fmt::Write as _;
use web::corpus::{Call, Case};
use web::{
    ENGINE_FUEL, Fuel, FuelMode, MAX_BISECT, Rec, Run, SEED, Step, TICK_BUDGET, cfg, corpus_names,
    draws_until, norm, one_per_tick, parse_fuels, queue_digest,
};

/// The accessors both backends expose, over the scripting contract.
pub trait Be: TableScriptBackend {
    /// `is_faulted()`.
    fn faulted(&self) -> bool;
    /// `fault_count()`.
    fn faults(&self) -> u32;
    /// `last_error()`.
    fn last(&self) -> Option<&ScriptError>;
    /// `memory_size()`.
    fn mem(&self) -> usize;
    /// `overflow_count()`.
    fn overflows(&self) -> u32;
}

impl Be for WasmScriptBackend {
    fn faulted(&self) -> bool {
        self.is_faulted()
    }
    fn faults(&self) -> u32 {
        self.fault_count()
    }
    fn last(&self) -> Option<&ScriptError> {
        self.last_error()
    }
    fn mem(&self) -> usize {
        self.memory_size()
    }
    fn overflows(&self) -> u32 {
        self.overflow_count()
    }
}

impl Be for WasmiBackend {
    fn faulted(&self) -> bool {
        self.is_faulted()
    }
    fn faults(&self) -> u32 {
        self.fault_count()
    }
    fn last(&self) -> Option<&ScriptError> {
        self.last_error()
    }
    fn mem(&self) -> usize {
        self.memory_size()
    }
    fn overflows(&self) -> u32 {
        self.overflow_count()
    }
}

/// The engine that runs the instrumented module.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Engine {
    /// Native wasmtime (`WasmScriptBackend`), the reference.
    Native,
    /// wasmi (`WasmiBackend`), the web engine under test.
    Wasmi,
}

impl Engine {
    /// Both engines, reference first.
    pub const BOTH: [Engine; 2] = [Engine::Native, Engine::Wasmi];

    /// `new(bytes, names, cfg)` on this engine.
    pub fn load(
        self,
        bytes: &[u8],
        names: &NameTables,
        cfg: WasmConfig,
    ) -> Result<Box<dyn Be>, ScriptError> {
        match self {
            Engine::Native => WasmScriptBackend::new(bytes, names, cfg).map(|b| Box::new(b) as _),
            Engine::Wasmi => WasmiBackend::new(bytes, names, cfg).map(|b| Box::new(b) as _),
        }
    }
}

/// [`web::run`] on `engine`.
pub fn run(
    engine: Engine,
    bytes: &[u8],
    names: &NameTables,
    script: &[Step],
    upto: usize,
    fuel: u64,
    seed: u64,
) -> Run {
    match engine.load(bytes, names, cfg(fuel)) {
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

/// [`web::drive`] over a [`Be`].
pub fn drive(b: &mut dyn Be, script: &[Step], seed: u64) -> Vec<Rec> {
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
        let was = b.faulted();
        let before = b.faults();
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
        let faulted_now = b.faults() > before;
        let err = if faulted_now {
            Some(
                b.last()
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
            mem: b.mem(),
            scores: cmd.scores.to_vec(),
            queue: cmd.clone(),
            faults: b.faults(),
        });
    }
    recs
}

/// [`web::Subject`] with an engine.
pub struct Subject<'a> {
    /// The engine.
    pub engine: Engine,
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
        run(
            self.engine,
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

/// [`web::threshold`] on the subject's engine (galloping from `hint`, then
/// bisection on `WasmConfig::fuel_per_callback`).
pub fn threshold(s: &Subject<'_>, p: usize, hint: u64) -> Fuel {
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

/// [`web::verify_fuel`] on the subject's engine: `Exact(F)` holds when
/// position `p` completes with F and with F - 1 the first fault is
/// `BudgetExceeded` at a position `<= p`.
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

/// [`web::fuel_fields`] on the subject's engine. In `Verify` mode a value
/// is kept only when it verifies (F completes, F - 1 runs out of budget)
/// on this engine; otherwise it is re-measured by bisection, so the field
/// is always this engine's exact threshold.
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

/// One corpus line on `engine` ([`web::case_line`]); the run with the
/// engine budget is returned too.
pub fn case_line(engine: Engine, c: &Case, mode: &FuelMode<'_>) -> (String, Run) {
    let names = corpus_names();
    let script = one_per_tick(&c.calls);
    let s = Subject {
        engine,
        bytes: &c.bytes,
        names: &names,
        script: &script,
        seed: SEED,
    };
    let run = s.run_to(script.len(), ENGINE_FUEL);
    let fuel = fuel_fields(&s, &run, mode);
    (web::line(c.name, &script, &run, &fuel), run)
}

/// One boundary line on `engine` ([`web::boundary_line`]): the largest loop
/// count `n` that completes (a hint from `golden` is checked with two runs
/// on this engine, else bisected), with the fuel and RNG of `n` and
/// `n + 1`.
pub fn boundary_line(engine: Engine, c: &Case, golden: Option<&str>) -> String {
    let names = corpus_names();
    let one = |n: u16| one_per_tick(&[Call::Switch(n, true)]);
    let ok = |n: u16| run(engine, &c.bytes, &names, &one(n), 1, ENGINE_FUEL, 1).completed(1);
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
            engine,
            bytes: &c.bytes,
            names: &names,
            script: &script,
            seed: 1,
        };
        let r = s.run_to(1, ENGINE_FUEL);
        let fuel = match &golden_fuels {
            None => fuel_fields(&s, &r, &FuelMode::Bisect),
            Some(g) => {
                let want = vec![Fuel::Na, g.get(k + 1).copied().unwrap_or(Fuel::Na)];
                fuel_fields(&s, &r, &FuelMode::Verify(&want))
            }
        };
        let rec = &r.recs[0];
        let _ = write!(
            out,
            " | n={m}={} F={} rng={:016x} scores={:?}",
            rec.outcome, fuel[1], rec.rng, rec.scores
        );
    }
    out
}

/// Smallest fuel with which the last position of `script` completes on
/// `engine` (corpus names, [`SEED`]).
pub fn fuel_of(engine: Engine, bin: &[u8], script: &[Step], hint: u64) -> u64 {
    let names = corpus_names();
    let s = Subject {
        engine,
        bytes: bin,
        names: &names,
        script,
        seed: SEED,
    };
    match threshold(&s, script.len(), hint) {
        Fuel::Exact(n) => n,
        f => panic!("{engine:?}: no fuel threshold: {f:?}"),
    }
}

/// `Step { tick, call }`.
pub fn step(tick: u64, call: Call) -> Step {
    Step { tick, call }
}

/// The KP-079 burner: callbacks draw `random(0, 1023)` in a counted loop
/// (`on_switch_edge(n, _)` n times, `on_init` `init_n`, `on_tick` `tick_n`).
pub fn burner(init_n: u32, tick_n: u32) -> Vec<u8> {
    web::corpus::wat(&format!(
        r#"(module {imports}
  (memory (export "memory") 1)
  (func $burn (param $n i32) (local $i i32)
    (block $done (loop $l
      (br_if $done (i32.ge_u (local.get $i) (local.get $n)))
      (drop (call $random (i64.const 0) (i64.const 1023)))
      (local.set $i (i32.add (local.get $i) (i32.const 1)))
      (br $l))))
  (func (export "on_init") (call $burn (i32.const {init_n})))
  (func (export "on_tick") (call $burn (i32.const {tick_n})))
  (func (export "on_switch_edge") (param $id i32) (param $closed i32) (call $burn (local.get $id))))"#,
        imports = web::corpus::IMPORTS
    ))
}

fn draws_in(r: &Run, idx: usize, before: usize) -> usize {
    draws_until(SEED, r.recs[idx].rng, 0, 1023, 300_000).expect("draw count") - before
}

/// The KP-079 per-tick budget measurement (D45), on `engine`: the same text
/// format as `tests/spec_fixtures/web_sandbox/tick_budget.txt`, with every
/// assertion of the KP-079 test applied on this engine.
pub fn tick_budget_text(engine: Engine) -> String {
    let names = corpus_names();
    let probe = burner(0, 0);
    let f_edge = |bin: &[u8], n: u16| {
        fuel_of(
            engine,
            bin,
            &[step(0, Call::Init), step(1, Call::Switch(n, true))],
            1,
        )
    };
    let (f0, f1, f2) = (f_edge(&probe, 0), f_edge(&probe, 1), f_edge(&probe, 2));
    let d = f1 - f0;
    assert_eq!(f2 - f1, d, "{engine:?}: per-iteration fuel is constant");
    let a = f0;
    let k = ((70_000 - a) / d) as u16;
    let fk = f_edge(&probe, k);
    assert_eq!(fk, a + d * u64::from(k));
    let f_n = |n: u16| a + d * u64::from(n);
    let rest = TICK_BUDGET - 2 * fk;
    assert!(
        rest < fk && fk < ENGINE_FUEL,
        "two callbacks fit, a third does not"
    );
    let init_n = ((90_000 - a) / d) as u32;
    let bin = burner(init_n, u32::from(k));
    let f_tick = fuel_of(engine, &bin, &[step(0, Call::Init), step(1, Call::Tick)], 1);
    let f_init = fuel_of(engine, &bin, &[step(0, Call::Init)], 1);
    assert!(f_init < ENGINE_FUEL && f_init > rest);

    let mut out = format!(
        "tick_budget a={a} d={d} K={k} F(K)={fk} init_n={init_n} F(init)={f_init} F(tick)={f_tick}\n"
    );
    let kk = Call::Switch(k, true);
    let scenarios: Vec<(&str, &[u8], Vec<Step>, usize)> = vec![
        (
            "same_tick",
            &probe,
            vec![step(0, Call::Init), step(1, kk), step(1, kk)],
            2 * usize::from(k),
        ),
        (
            "init_in_tick_not_counted",
            &bin,
            vec![step(1, Call::Init), step(1, kk), step(1, kk)],
            init_n as usize + 2 * usize::from(k),
        ),
        (
            "next_tick_full_allowance",
            &probe,
            vec![
                step(0, Call::Init),
                step(1, kk),
                step(1, kk),
                step(2, kk),
                step(2, kk),
            ],
            4 * usize::from(k),
        ),
    ];
    let mut seen = None;
    for (name, module, prefix, before) in scenarios {
        let third = |n: u16| {
            let mut s = prefix.clone();
            s.push(step(
                prefix.last().map_or(1, |p| p.tick),
                Call::Switch(n, true),
            ));
            let r = run(engine, module, &names, &s, s.len(), ENGINE_FUEL, SEED);
            assert!(r.load.is_ok());
            for (i, rec) in r.recs[..prefix.len()].iter().enumerate() {
                assert_eq!(
                    rec.outcome, "ok",
                    "D45 {engine:?} {name}: callback {i} completes"
                );
            }
            r
        };
        let done = |n: u16| third(n).recs.last().is_some_and(|r| r.outcome == "ok");
        assert!(done(0) && !done(k));
        let (mut lo, mut hi) = (0u16, k);
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if done(mid) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let nstar = lo;
        assert!(
            2 * fk + f_n(nstar) <= TICK_BUDGET,
            "D45 {engine:?} {name}: a tick's callbacks never use more than 200 000"
        );
        assert!(
            2 * fk + f_n(nstar + 1) + 2 * d > TICK_BUDGET,
            "D45 {engine:?} {name}: the third callback is stopped only when the allowance is gone"
        );
        let killed = third(nstar + 1);
        let last = killed.recs.len() - 1;
        assert_eq!(
            killed.recs[last].err,
            Some(ScriptError::BudgetExceeded),
            "D45 {engine:?} {name}: the third callback is killed with BudgetExceeded"
        );
        let c = draws_in(&killed, last, before);
        let _ = writeln!(out, "tick_budget {name} nstar={nstar} kill_draws={c}");
        for b in [f_n(nstar), f_n(nstar + 1) - 1] {
            let alone = run(
                engine,
                &probe,
                &names,
                &[step(0, Call::Init), step(1, Call::Switch(nstar + 1, true))],
                2,
                b,
                SEED,
            );
            assert_eq!(alone.recs[1].err, Some(ScriptError::BudgetExceeded));
            assert_eq!(
                draws_in(&alone, 1, 0),
                c,
                "D45 {engine:?} {name}: killed where a per-callback budget of {b} kills"
            );
        }
        assert_eq!(
            *seen.get_or_insert(nstar),
            nstar,
            "D45 {engine:?} {name}: same n*"
        );
    }
    let r = run(
        engine,
        &bin,
        &names,
        &[
            step(0, Call::Init),
            step(1, kk),
            step(1, kk),
            step(1, Call::Tick),
        ],
        4,
        ENGINE_FUEL,
        SEED,
    );
    assert_eq!(r.recs[1].outcome, "ok");
    assert_eq!(r.recs[2].outcome, "ok");
    assert_eq!(
        r.recs[3].err,
        Some(ScriptError::BudgetExceeded),
        "D45 {engine:?}: on_tick shares the tick's allowance with the edges"
    );
    let c = draws_in(&r, 3, init_n as usize + 2 * usize::from(k));
    let _ = writeln!(out, "tick_budget on_tick_third kill_draws={c}");
    out
}

/// Seeded game-like traffic (the KP-079 production script): `on_init`
/// (tick 0), then each tick 0-3 switch edges (half on the table's switch
/// numbers) and an `on_tick`.
pub fn production_script(names: &NameTables, seed: u64, ticks: u64) -> Vec<Step> {
    let numbers: Vec<u16> = names.switches.iter().map(|(_, s)| s.0).collect();
    let mut t = Pcg32::seed_from_u64(seed);
    let mut closed = [false; 256];
    let mut out = vec![step(0, Call::Init)];
    for tick in 1..=ticks {
        for _ in 0..t.next_u32() % 4 {
            let x = t.next_u32();
            let id = if x & 1 == 0 && !numbers.is_empty() {
                numbers[(x >> 1) as usize % numbers.len()]
            } else {
                ((x >> 1) & 0xff) as u16
            };
            let slot = usize::from(id & 0xff);
            if (x >> 9) & 7 != 0 {
                closed[slot] = !closed[slot];
            }
            out.push(step(tick, Call::Switch(id, closed[slot])));
        }
        out.push(step(tick, Call::Tick));
    }
    out
}

/// The name tables of production table `table` ([`names::names_from_toml`]:
/// multi-line persist keys and the ball profiles resolve too).
pub fn table_names(table: &str) -> NameTables {
    let text = String::from_utf8(web::table_file(table, "table.toml")).expect("utf-8");
    names::names_from_toml(&text)
}

/// A tiny host for direct backend calls (queue cleared before each call).
pub struct Host {
    /// The view.
    pub view: HostView,
    /// The host RNG.
    pub rng: Pcg32,
    /// The queue.
    pub cmd: HostCommandQueue,
}

impl Host {
    /// A fresh host seeded with [`SEED`].
    pub fn new() -> Self {
        Self {
            view: HostView::default(),
            rng: Pcg32::seed_from_u64(SEED),
            cmd: HostCommandQueue::default(),
        }
    }
    fn ctx(&mut self) -> HostCtx<'_> {
        HostCtx {
            view: &self.view,
            rng: &mut self.rng,
            cmd: &mut self.cmd,
        }
    }
    /// `on_init`; returns the queue.
    pub fn init(&mut self, b: &mut dyn Be) -> HostCommandQueue {
        self.cmd.clear();
        b.on_init(&mut self.ctx());
        self.cmd.clone()
    }
    /// Next tick, `on_tick`; returns the queue.
    pub fn tick(&mut self, b: &mut dyn Be) -> HostCommandQueue {
        self.cmd.clear();
        self.view.tick += 1;
        b.on_tick(&mut self.ctx());
        self.cmd.clone()
    }
    /// Next tick, `on_switch_edge(id, Closed)`; returns the queue.
    pub fn edge(&mut self, b: &mut dyn Be, id: u16) -> HostCommandQueue {
        self.cmd.clear();
        self.view.tick += 1;
        b.on_switch_edge(SwitchId(id), SwitchEdge::Closed, &mut self.ctx());
        self.cmd.clone()
    }
}

impl Default for Host {
    fn default() -> Self {
        Self::new()
    }
}

/// The class of a load result: `ok` or [`norm`] of the error.
pub fn load_class(r: &Result<(), ScriptError>) -> String {
    match r {
        Ok(()) => "ok".to_owned(),
        Err(e) => norm(e),
    }
}

/// The `ScriptError` variant name (class without the message).
pub fn variant(e: &ScriptError) -> &'static str {
    match e {
        ScriptError::Load(_) => "Load",
        ScriptError::Runtime(_) => "Runtime",
        ScriptError::BudgetExceeded => "BudgetExceeded",
        ScriptError::MemoryLimit => "MemoryLimit",
        ScriptError::UnsupportedBackend(_) => "UnsupportedBackend",
    }
}
