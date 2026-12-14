#![cfg(all(feature = "lua", feature = "wasmtime"))]
//! #168 KP-074 black-box spec test, REQ-WEB-005 (D25 amended, SPEC §3.4
//! "At most 100 nested C calls", KHZ 33 and KHZ 38): the S2 79-case
//! adversarial sandbox corpus gives the reference outcome lines, and nested
//! C calls stop at the KHZ 38 limit with a normal `Runtime` fault.
//!
//! Golden provenance (independent of the implementation under test):
//!
//! * `spec_fixtures/lua_corpus/cases.rs` is lines 20-210 of
//!   `crates/s2_harness/src/sandbox.rs` from the spike S2 tooling patch
//!   (`docs/spikes/web/S2/patches/0003-s2-spike-tooling.patch` at commit
//!   58acdfb), byte for byte: the 79 cases, their sources and plans.
//! * `outcomes.txt` is the output of `s2 sandbox` from the spike's native
//!   reference build with `LUAI_MAXCCALLS=100` (KHZ 38), with the trailing
//!   ` | mem=<bytes>` field removed (that field is mlua's real allocator
//!   count in the spike, not an observable of this contract). The reference
//!   tree is `git archive 1223e32` plus the S1 patches 0001-0004, S2 patches
//!   0001-0003 and S8 patches 0001-0003 (`patch -p1`, S8 with `-p2`), built
//!   with the spike's v2 build switches all on (Rust libm math, S8 fixes,
//!   logical memory, key order), `--features pin_script/web-parity` and
//!   `CFLAGS=-DLUAI_MAXCCALLS=100` (S10 `build_ccalls_variant.sh`, for
//!   native), with main's KHZ 37 string cache (64-byte prefix hash, KP-068)
//!   in place of the spike's whole-string hash (no corpus line changes).
//! * `outcomes_maxccalls200.txt` is the same command from the same tree
//!   built without the `CFLAGS` (Lua's default limit of 200). Exactly six
//!   lines differ, all `cstack_*` (KHZ 38 changes their error texts);
//!   `req_web_005_khz38_changes_exactly_six_cstack_texts` pins that.
//! * `inject.txt`: the four S2 fault-injection snippets
//!   (`docs/spikes/web/S2/cases/inject/*.lua`, copied byte for byte to
//!   `inject/`) appended to a minimal script and run by this file's harness
//!   inside the reference tree (the spike ran them on a production table in
//!   the simulation, which this crate cannot load).
//! * `cstack_depths.txt` (and `cstack_depths_maxccalls200.txt`): the
//!   deepest nesting that succeeds for each recursion kind and the fault of
//!   one level more, produced by this file's harness inside the reference
//!   tree (the KHZ 38 build and the 200 build respectively).
//!
//! Each case line is `<name> | events=<per-callback outcomes> |
//! cmd=<FNV-1a 64 of every command queue> | faults=<n> faulted=<bool>
//! rng=<next u64 of the host generator> | first_msg=<first error message>`,
//! exactly the spike harness's format (`R:`/`L:` carry the FNV-1a 64 of
//! the full error message, traceback included).
//!
//! Set `KHZ168_DUMP_DIR` to also write the observed transcripts there.

mod spec_support;

use pin_core::{
    HostCommandQueue, HostCtx, HostView, Pcg32, Rng, ScriptError, SeedableRng, SwitchEdge,
    SwitchId, TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};
use spec_support::{compress_events, encode_queue, fnv1a64, fnv1a64_extend};
use std::fmt::Write as _;

/// The spike's case table, verbatim.
#[allow(dead_code, clippy::all, clippy::pedantic)]
mod cases {
    include!("spec_fixtures/lua_corpus/cases.rs");
}

use cases::{CASES, Case, Step};

const OUTCOMES: &str = include_str!("spec_fixtures/lua_corpus/outcomes.txt");
const OUTCOMES_200: &str = include_str!("spec_fixtures/lua_corpus/outcomes_maxccalls200.txt");
const INJECT_GOLDEN: &str = include_str!("spec_fixtures/lua_corpus/inject.txt");
const CSTACK_GOLDEN: &str = include_str!("spec_fixtures/lua_corpus/cstack_depths.txt");
const CSTACK_GOLDEN_200: &str =
    include_str!("spec_fixtures/lua_corpus/cstack_depths_maxccalls200.txt");

const INJECT: [(&str, &str); 4] = [
    (
        "budget_tick",
        include_str!("spec_fixtures/lua_corpus/inject/budget_tick.lua"),
    ),
    (
        "memory_tick",
        include_str!("spec_fixtures/lua_corpus/inject/memory_tick.lua"),
    ),
    (
        "runtime_switch",
        include_str!("spec_fixtures/lua_corpus/inject/runtime_switch.lua"),
    ),
    (
        "runtime_tick",
        include_str!("spec_fixtures/lua_corpus/inject/runtime_tick.lua"),
    ),
];

/// Writes `text` to `$KHZ168_DUMP_DIR/<name>` when the variable is set.
fn dump(name: &str, text: &str) {
    if let Some(dir) = std::env::var_os("KHZ168_DUMP_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("dump dir");
        std::fs::write(dir.join(name), text).expect("dump write");
    }
}

/// The spike's outcome class of an error (`R:`/`L:` hashed).
fn class(e: &ScriptError) -> String {
    match e {
        ScriptError::BudgetExceeded => "B".into(),
        ScriptError::MemoryLimit => "M".into(),
        ScriptError::Runtime(m) => format!("R:{:016x}", fnv1a64(m.as_bytes())),
        ScriptError::Load(m) => format!("L:{:016x}", fnv1a64(m.as_bytes())),
        other => format!("X:{other:?}"),
    }
}

/// The spike's `first_msg` text of an error.
fn msg(e: &ScriptError) -> String {
    match e {
        ScriptError::Runtime(m) | ScriptError::Load(m) => m.clone(),
        other => format!("{other:?}"),
    }
}

/// One plan step of the harness (the spike's `Step` plus a switch edge every
/// `every` ticks, used by the injection cases).
#[derive(Clone, Copy)]
enum Plan<'a> {
    Spike(&'a [Step]),
    /// `on_init`, then `ticks` × `on_tick`, with a closing edge on switch 1
    /// before every `every`-th tick.
    Inject {
        ticks: u32,
        every: u32,
    },
}

fn edge(closed: bool) -> SwitchEdge {
    if closed {
        SwitchEdge::Closed
    } else {
        SwitchEdge::Opened
    }
}

/// Runs one case and returns its outcome line (the spike's `run_case`
/// without the `mem=` field).
fn run_case(name: &str, src: &[u8], plan: Plan<'_>, cfg: LuaConfig) -> String {
    let names = NameTables::default();
    let mut out = format!("{name} |");
    let mut b = match LuaScriptBackend::new(src, &names, cfg) {
        Ok(b) => b,
        Err(e) => {
            let _ = write!(out, " new={} | first_msg={:?}", class(&e), msg(&e));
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
            class(&e)
        } else if b.is_faulted() {
            "f".into()
        } else {
            "ok".into()
        }
    };
    match plan {
        Plan::Spike(steps) => {
            for step in steps {
                match *step {
                    Step::Init => {
                        events.push(run_one(&mut b, &view, &mut rng, &mut |b, ctx| {
                            b.on_init(ctx)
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
                        let e = edge(closed);
                        events.push(run_one(&mut b, &view, &mut rng, &mut |b, ctx| {
                            b.on_switch_edge(SwitchId(id), e, ctx);
                        }));
                    }
                    Step::Reload(src) => {
                        let r = b.apply_reload(src.as_bytes());
                        events.push(format!(
                            "reload:{}",
                            r.as_ref().map_or_else(class, |()| "ok".into())
                        ));
                    }
                }
            }
        }
        Plan::Inject { ticks, every } => {
            events.push(run_one(&mut b, &view, &mut rng, &mut |b, ctx| {
                b.on_init(ctx)
            }));
            for t in 1..=ticks {
                view.tick += 1;
                if t % every == 0 {
                    events.push(run_one(&mut b, &view, &mut rng, &mut |b, ctx| {
                        b.on_switch_edge(SwitchId(1), SwitchEdge::Closed, ctx);
                    }));
                }
                events.push(run_one(&mut b, &view, &mut rng, &mut |b, ctx| {
                    b.on_tick(ctx);
                }));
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

fn spike_case(c: &Case) -> String {
    run_case(
        c.name,
        c.src.as_bytes(),
        Plan::Spike(c.plan),
        LuaConfig::engine(),
    )
}

/// Line-by-line comparison; returns a readable report of every difference.
fn diff_lines(got: &str, want: &str) -> Vec<String> {
    let g: Vec<&str> = got.lines().collect();
    let w: Vec<&str> = want.lines().collect();
    let mut d = Vec::new();
    if g.len() != w.len() {
        d.push(format!("line count {} != golden {}", g.len(), w.len()));
    }
    for (i, (a, b)) in g.iter().zip(w.iter()).enumerate() {
        if a != b {
            d.push(format!("line {}:\n  got:    {a}\n  golden: {b}", i + 1));
        }
    }
    d
}

/// REQ-WEB-005, SPEC §3.4 sandbox, KHZ 38: every one of the 79 S2 corpus
/// cases gives the reference build's outcome line (brief item 2).
#[test]
fn req_web_005_sandbox_corpus_79_cases_equal_reference_lines() {
    assert_eq!(CASES.len(), 79, "the S2 corpus has 79 cases");
    assert_eq!(OUTCOMES.lines().count(), 79, "79 golden lines");
    let mut got = String::new();
    for c in CASES {
        let _ = writeln!(got, "{}", spike_case(c));
    }
    dump("outcomes.txt", &got);
    let d = diff_lines(&got, OUTCOMES);
    assert!(
        d.is_empty(),
        "{} corpus line(s) differ from the reference:\n{}",
        d.len(),
        d.join("\n")
    );
}

/// REQ-WEB-005, KHZ 38: the two reference builds (limit 100 and Lua's
/// default 200) differ in exactly the six `cstack_*` lines whose error texts
/// change; the other 73 lines (including `cstack_pcall_nest` and
/// `cstack_pcall_nest_err`) are the same under both limits.
#[test]
fn req_web_005_khz38_changes_exactly_six_cstack_texts() {
    let a: Vec<&str> = OUTCOMES.lines().collect();
    let b: Vec<&str> = OUTCOMES_200.lines().collect();
    assert_eq!(a.len(), 79);
    assert_eq!(b.len(), 79);
    let changed: Vec<&str> = a
        .iter()
        .zip(&b)
        .filter(|(x, y)| x != y)
        .map(|(x, _)| x.split(" |").next().unwrap_or(""))
        .collect();
    assert_eq!(
        changed,
        [
            "cstack_index",
            "cstack_tostring",
            "cstack_gsub",
            "cstack_sort",
            "cstack_lt_meta",
            "cstack_concat_meta"
        ]
    );
    // And the implementation gives the limit-100 texts, not the 200 ones.
    for c in CASES.iter().filter(|c| c.name.starts_with("cstack_")) {
        let line = spike_case(c);
        let want = a
            .iter()
            .find(|l| l.split(" |").next() == Some(c.name))
            .expect("golden line");
        assert_eq!(&line, want, "{}: KHZ 38 reference line", c.name);
    }
}

/// REQ-WEB-005, KHZ 33 (brief item 4a): with `LuaConfig::engine()` the
/// memory cap of `mem_gradual_keep` (1 KB kept per tick) is reached at the
/// same callback on every target: 1969 successful callbacks, then
/// `MemoryLimit`, then a faulted (tilted) script for the remaining ticks.
#[test]
fn req_web_005_khz33_mem_gradual_keep_fault_point_is_ok1969_m() {
    let c = CASES
        .iter()
        .find(|c| c.name == "mem_gradual_keep")
        .expect("case");
    let line = spike_case(c);
    let events = line
        .split(" | ")
        .find_map(|f| f.strip_prefix("events="))
        .expect("events field");
    assert!(
        events.starts_with("ok*1969,M"),
        "fault point: {events} (reference ok*1969,M)"
    );
    assert_eq!(events, "ok*1969,M,f*631");
    assert!(line.contains("first_msg=\"MemoryLimit\""), "{line}");
}

/// REQ-WEB-005, D25: the S2 fault-injection snippets (runtime error, budget
/// kill and memory bomb at tick 20 000, runtime error in the 50th switch
/// callback) fault exactly as in the reference build and leave a tilted,
/// non-stalling script.
#[test]
fn req_web_005_fault_injection_snippets_equal_reference_lines() {
    let base = "function on_tick() end function on_switch(id, closed) end\n";
    let mut got = String::new();
    for (name, snippet) in INJECT {
        let src = format!("{base}{snippet}");
        let line = run_case(
            name,
            src.as_bytes(),
            Plan::Inject {
                ticks: 20_100,
                every: 100,
            },
            LuaConfig::engine(),
        );
        let _ = writeln!(got, "{line}");
    }
    dump("inject.txt", &got);
    let d = diff_lines(&got, INJECT_GOLDEN);
    assert!(d.is_empty(), "injection lines differ:\n{}", d.join("\n"));
}

// ---------------------------------------------------------------------------
// KHZ 38: at most 100 nested C calls (brief item 5)
// ---------------------------------------------------------------------------

/// Recursion kinds that nest one C call (or more) per level. `D` is the
/// requested depth: `D` nested `pcall`s, or `D` nested calls of the
/// metamethod / callback / comparator (each kind counts down and stops at 0).
const KINDS: [(&str, &str); 7] = [
    (
        "pcall",
        "local function f(k) if k <= 0 then return true end local ok, e = pcall(f, k - 1) if not ok then error(e, 0) end return e end f(D)",
    ),
    (
        "index",
        "local n = D local mt = {} mt.__index = function(t, k) n = n - 1 if n <= 0 then return 1 end return t[k] end local x = setmetatable({}, mt).x",
    ),
    (
        "tostring",
        "local n = D local mt = {} mt.__tostring = function(s) n = n - 1 if n <= 0 then return 'x' end return tostring(s) end local x = tostring(setmetatable({}, mt))",
    ),
    (
        "gsub",
        "local n = D local function g(s) n = n - 1 if n <= 0 then return 'x' end return (string.gsub(s, '.', g)) end local x = g('a')",
    ),
    (
        "sort",
        "local n = D local function c(a, b) n = n - 1 if n > 0 then table.sort({2, 1}, c) end return a < b end table.sort({2, 1}, c)",
    ),
    (
        "lt",
        "local n = D local mt = {} mt.__lt = function(a, b) n = n - 1 if n <= 0 then return true end return a < b end local a, b = setmetatable({}, mt), setmetatable({}, mt) local x = a < b",
    ),
    (
        "concat",
        "local n = D local mt = {} mt.__concat = function(a, b) n = n - 1 if n <= 0 then return 'x' end return a .. b end local x = setmetatable({}, mt) .. 'x'",
    ),
];

/// A large budget so only the C-call limit can stop the recursion.
fn cstack_cfg() -> LuaConfig {
    LuaConfig {
        memory_limit_bytes: 16 << 20,
        instruction_budget: 50_000_000,
    }
}

/// Runs `body` with depth `d` in one `on_tick`; `None` when it succeeds,
/// else the fault. Afterwards three more ticks must run without a new fault
/// (a faulted script stays tilted; the tick never stalls).
fn nest(body: &str, d: u32) -> Option<ScriptError> {
    let src = format!(
        "function on_tick() {} end",
        body.replace('D', &d.to_string())
    );
    let mut b = LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), cstack_cfg())
        .expect("the recursion script must load");
    let view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(1);
    let mut cmd = HostCommandQueue::default();
    b.on_tick(&mut HostCtx {
        view: &view,
        rng: &mut rng,
        cmd: &mut cmd,
    });
    let err = b.last_error().cloned();
    let faults = b.fault_count();
    for _ in 0..3 {
        let mut cmd = HostCommandQueue::default();
        b.on_tick(&mut HostCtx {
            view: &view,
            rng: &mut rng,
            cmd: &mut cmd,
        });
        assert_eq!(
            cmd,
            HostCommandQueue::default(),
            "a tilted script is silent"
        );
    }
    if err.is_some() {
        assert!(b.is_faulted(), "a fault tilts the script");
        assert_eq!(b.fault_count(), faults, "a tilted script does not run");
    }
    err
}

/// Largest depth in `1..=limit` that succeeds (doubling, then bisection).
fn max_ok_depth(body: &str, limit: u32) -> u32 {
    assert!(nest(body, 1).is_none(), "depth 1 must succeed");
    let (mut ok, mut bad) = (1, 0);
    while ok < limit {
        let next = (ok * 2).min(limit);
        if nest(body, next).is_some() {
            bad = next;
            break;
        }
        ok = next;
    }
    if bad == 0 {
        return ok;
    }
    while bad - ok > 1 {
        let mid = ok + (bad - ok) / 2;
        if nest(body, mid).is_none() {
            ok = mid;
        } else {
            bad = mid;
        }
    }
    ok
}

fn describe(e: &ScriptError) -> String {
    match e {
        ScriptError::Runtime(m) => format!("Runtime {m:?}"),
        other => format!("{other:?}"),
    }
}

/// REQ-WEB-005, SPEC §3.4 "At most 100 nested C calls" (KHZ 38): for nested
/// `pcall`, `__index` functions, `__tostring`, `gsub` callbacks, `table.sort`
/// comparators, `__lt` and `__concat`, the deepest nesting that succeeds and
/// the fault of one level more equal the reference build with
/// `LUAI_MAXCCALLS=100`. One more level is a normal `Runtime` fault carrying
/// Lua's C-stack-overflow error; the tick does not stall and nothing panics.
#[test]
fn req_web_005_khz38_nested_c_calls_stop_at_reference_depths() {
    let mut got = String::new();
    let mut seen = Vec::new();
    for (kind, body) in KINDS {
        let d = max_ok_depth(body, 1024);
        let e = nest(body, d + 1).expect("one level more faults");
        let _ = writeln!(got, "{kind} max_ok={d} fail={}", describe(&e));
        seen.push((kind, d, e));
    }
    dump("cstack_depths.txt", &got);
    for (kind, d, e) in seen {
        assert!(
            matches!(&e, ScriptError::Runtime(m) if m.contains("C stack overflow")),
            "{kind}: depth {} must be a Runtime C-stack-overflow fault, got {e:?}",
            d + 1
        );
        assert!(
            d < 100,
            "{kind}: {d} nested levels exceed the 100 C-call limit"
        );
    }
    let d = diff_lines(&got, CSTACK_GOLDEN);
    assert!(
        d.is_empty(),
        "nesting depths differ from the KHZ 38 reference:\n{}",
        d.join("\n")
    );
}

/// REQ-WEB-005, KHZ 38: the limit is the lowered one. Every kind stops
/// earlier than under Lua's default limit of 200 (reference
/// `cstack_depths_maxccalls200.txt`), and nested `pcall` succeeds to a depth
/// in the nineties but not past 100.
#[test]
fn req_web_005_khz38_limit_is_lower_than_lua_default() {
    let parse = |text: &str| -> Vec<(String, u32)> {
        text.lines()
            .map(|l| {
                let mut it = l.split(' ');
                let kind = it.next().expect("kind").to_owned();
                let d = it
                    .next()
                    .and_then(|f| f.strip_prefix("max_ok="))
                    .and_then(|v| v.parse().ok())
                    .expect("max_ok");
                (kind, d)
            })
            .collect()
    };
    let lo = parse(CSTACK_GOLDEN);
    let hi = parse(CSTACK_GOLDEN_200);
    assert_eq!(lo.len(), KINDS.len());
    assert_eq!(hi.len(), KINDS.len());
    for ((k, a), (k2, b)) in lo.iter().zip(&hi) {
        assert_eq!(k, k2);
        assert!(
            a < b,
            "{k}: limit-100 depth {a} must be below the 200 one {b}"
        );
    }
    let pcall = max_ok_depth(KINDS[0].1, 1024);
    assert!(
        (90..100).contains(&pcall),
        "nested pcall depth {pcall}: SPEC §3.4 at most 100 nested C calls"
    );
    assert!(
        nest(KINDS[0].1, 101).is_some(),
        "101 nested pcalls must fault"
    );
}
