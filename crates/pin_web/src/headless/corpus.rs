//! The Lua sandbox corpora (REQ-WEB-005, D25, D45), run through
//! `pin_script`'s public API by the same code natively and in the module,
//! so the Node check can compare the lines with native.
//!
//! * [`lua_corpus`]: the S2 79-case adversarial sandbox corpus, one
//!   outcome line per case in `pin_script`'s format
//!   (`tests/spec_lua_corpus.rs`); the case table is
//!   `tests/fixtures/corpus/lua_cases.rs`, a byte-for-byte copy of
//!   `pin_script`'s `spec_fixtures/lua_corpus/cases.rs`.
//! * [`audit_probes`]: the S8 audit probes (`tests/fixtures/corpus/probes/`,
//!   byte for byte the spike's), one line per probe holding its run
//!   transcript (per-callback outcomes, command digest, faults, host RNG,
//!   accounted heap) and, for `b_memstep_engine`, the length and FNV-1a 64
//!   of its heap trace after every callback ([`audit_line`]). The probe
//!   directory has 14 probes (the spike's documents say 13; DECISIONS
//!   "#177 KP-083 — corpus line formats").
//! * [`budget_edge`]: one line with the per-callback budget edge `n_max`
//!   of the eight KP-072 operations.
#![forbid(unsafe_code)]

use pin_core::{
    HostCommandQueue, HostCtx, HostView, Pcg32, Rng, ScriptError, SeedableRng, SwitchEdge,
    SwitchId, TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};
use pin_sim::hash::fnv1a64;
use std::fmt::Write as _;

use super::encode_queue;

/// The S2 case table, verbatim.
#[allow(dead_code, missing_docs, clippy::all, clippy::pedantic)]
#[rustfmt::skip]
#[path = "../../tests/fixtures/corpus/lua_cases.rs"]
mod cases;

use cases::{CASES, Step};

/// Continues an FNV-1a 64 hash `h` over `bytes`.
fn fnv_extend(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// FNV-1a 64 offset basis.
const FNV0: u64 = 0xcbf2_9ce4_8422_2325;

/// Run-length compresses event tokens: `ok,ok,ok,M` → `ok*3,M`.
#[must_use]
pub fn compress_events<S: AsRef<str>>(events: &[S]) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < events.len() {
        let mut j = i;
        while j < events.len() && events[j].as_ref() == events[i].as_ref() {
            j += 1;
        }
        if !out.is_empty() {
            out.push(',');
        }
        out.push_str(events[i].as_ref());
        if j - i > 1 {
            let _ = write!(out, "*{}", j - i);
        }
        i = j;
    }
    out
}

// ---------------------------------------------------------------------------
// The S2 corpus.

/// The corpus's outcome class of an error (`R:`/`L:` hashed).
fn corpus_class(e: &ScriptError) -> String {
    match e {
        ScriptError::BudgetExceeded => "B".into(),
        ScriptError::MemoryLimit => "M".into(),
        ScriptError::Runtime(m) => format!("R:{:016x}", fnv1a64(m.as_bytes())),
        ScriptError::Load(m) => format!("L:{:016x}", fnv1a64(m.as_bytes())),
        other => format!("X:{other:?}"),
    }
}

/// The corpus's `first_msg` text of an error.
fn corpus_msg(e: &ScriptError) -> String {
    match e {
        ScriptError::Runtime(m) | ScriptError::Load(m) => m.clone(),
        other => format!("{other:?}"),
    }
}

/// Runs one S2 case and returns its outcome line.
fn run_case(name: &str, src: &[u8], steps: &[Step], cfg: LuaConfig) -> String {
    let names = NameTables::default();
    let mut out = format!("{name} |");
    let mut b = match LuaScriptBackend::new(src, &names, cfg) {
        Ok(b) => b,
        Err(e) => {
            let _ = write!(
                out,
                " new={} | first_msg={:?}",
                corpus_class(&e),
                corpus_msg(&e)
            );
            return out;
        }
    };
    let mut view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(0x5eed_0002);
    let mut digest = FNV0;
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
        digest = fnv_extend(digest, &scratch);
        if b.fault_count() != last_faults {
            last_faults = b.fault_count();
            let e = b
                .last_error()
                .cloned()
                .unwrap_or(ScriptError::Runtime("?".into()));
            if first_msg.is_none() {
                first_msg = Some(corpus_msg(&e));
            }
            corpus_class(&e)
        } else if b.is_faulted() {
            "f".into()
        } else {
            "ok".into()
        }
    };
    for step in steps {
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
                    r.as_ref().map_or_else(corpus_class, |()| "ok".into())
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

/// The S2 79-case sandbox corpus with `LuaConfig::engine()`: one outcome
/// line per case, `\n`-terminated, in case order: `<name> | events=<per
/// callback outcomes> | cmd=<FNV-1a 64 of every command queue> |
/// faults=<n> faulted=<bool> rng=<next u64 of the host generator> |
/// first_msg=<first error message>` (or `<name> | new=<class> |
/// first_msg=…` when the source does not load).
#[must_use]
pub fn lua_corpus() -> String {
    let mut s = String::new();
    for c in CASES {
        let _ = writeln!(
            s,
            "{}",
            run_case(c.name, c.src.as_bytes(), c.plan, LuaConfig::engine())
        );
    }
    s
}

/// Number of cases in [`lua_corpus`].
#[must_use]
pub fn lua_corpus_len() -> usize {
    CASES.len()
}

// ---------------------------------------------------------------------------
// The S8 audit probes.

const LIB: &[u8] = include_bytes!("../../tests/fixtures/corpus/probes/_lib.lua");

macro_rules! probe {
    ($name:literal, $cfg:literal, $ticks:literal) => {
        (
            $name,
            include_bytes!(concat!(
                "../../tests/fixtures/corpus/probes/",
                $name,
                ".lua"
            ))
            .as_slice(),
            $cfg,
            $ticks,
        )
    };
}

/// The probes: name, source, configuration, ticks (the spike's
/// `run_audit.sh`).
pub const PROBES: [(&str, &[u8], &str, u64); 14] = [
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

/// The spike's probe configurations.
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

fn probe_class(e: &ScriptError) -> String {
    match e {
        ScriptError::BudgetExceeded => "B".into(),
        ScriptError::MemoryLimit => "M".into(),
        ScriptError::Runtime(m) => format!("R:{m}"),
        ScriptError::Load(m) => format!("L:{m}"),
        other => format!("X:{other:?}"),
    }
}

/// The run transcript of a probe (`pin_script`'s
/// `spec_lua_platform::run_transcript`): `EVENTS`, `CMD`, `HEAP` lines and,
/// for the `memtrace` configuration, one `mem tick=<t> accounted=<bytes>`
/// line after every callback. The probe loop: `on_init`, then per tick
/// (stopping once faulted) a closing edge on switch 1 and `on_tick`, each
/// callback with a fresh queue; host generator `Pcg32::seed_from_u64(0x5eed_0008)`.
#[must_use]
pub fn probe_transcript(src: &[u8], cfg_name: &str, ticks: u64) -> String {
    let trace = cfg_name == "memtrace";
    let mut b = match LuaScriptBackend::new(src, &NameTables::default(), probe_cfg(cfg_name)) {
        Ok(b) => b,
        Err(e) => return format!("LOAD {}\n", probe_class(&e)),
    };
    let mut events: Vec<String> = Vec::new();
    let mut digest = FNV0;
    let mut scratch = Vec::with_capacity(4096);
    let mut mem = String::new();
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
            b.last_error().map_or_else(|| "?".into(), probe_class)
        } else if b.is_faulted() {
            "f".into()
        } else {
            "ok".into()
        };
        scratch.clear();
        encode_queue(&cmd, &mut scratch);
        digest = fnv_extend(digest, &scratch);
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
    out.push_str(&mem);
    out
}

/// Escapes `\`, newline and tab so a transcript fits on one line.
fn escape(s: &str) -> String {
    s.replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\t', "\\t")
}

/// The one-line form of a probe transcript: `<name> | <transcript without
/// its mem lines, escaped>`, plus ` | memtrace lines=<n> fnv=<FNV-1a 64 of
/// the mem lines>` when it has a heap trace.
#[must_use]
pub fn audit_line(name: &str, transcript: &str) -> String {
    let mut head = String::new();
    let mut mem = String::new();
    let mut n = 0usize;
    // Mem lines are whole lines that start with "mem tick=" after the HEAP
    // line (an EVENTS message may span lines, the trace always follows).
    let (pre, post) = match transcript.find("\nHEAP accounted=") {
        Some(i) => {
            let end = transcript[i + 1..]
                .find('\n')
                .map_or(transcript.len(), |j| i + 1 + j + 1);
            (&transcript[..end], &transcript[end..])
        }
        None => (transcript, ""),
    };
    head.push_str(pre);
    for l in post.split_inclusive('\n') {
        if l.starts_with("mem tick=") {
            mem.push_str(l);
            n += 1;
        } else {
            head.push_str(l);
        }
    }
    let mut line = format!("{name} | {}", escape(head.trim_end_matches('\n')));
    if n > 0 {
        let _ = write!(
            line,
            " | memtrace lines={n} fnv={:016x}",
            fnv1a64(mem.as_bytes())
        );
    }
    line
}

/// The S8 audit probes: one [`audit_line`] per probe, `\n`-terminated, in
/// [`PROBES`] order. Each probe runs as `_lib.lua` followed by the probe.
#[must_use]
pub fn audit_probes() -> String {
    let mut s = String::new();
    for (name, probe, cfg, ticks) in PROBES {
        let mut src = LIB.to_vec();
        src.extend_from_slice(probe);
        let t = probe_transcript(&src, cfg, ticks);
        let _ = writeln!(s, "{}", audit_line(name, &t));
    }
    s
}

// ---------------------------------------------------------------------------
// The KP-072 budget edge.

/// The eight operations (name, loop body over the local `N`).
pub const BUDGET_OPS: [(&str, &str); 8] = [
    (
        "concat_700",
        "local s=string.rep('x',700) local t={s} for i=1,N do local r=table.concat(t) end",
    ),
    (
        "format_700",
        "local s=string.rep('x',700) for i=1,N do local r=string.format('%s', s) end",
    ),
    (
        "format_400",
        "local s=string.rep('x',400) for i=1,N do local r=string.format('%s', s) end",
    ),
    (
        "gsub_600",
        "local s=string.rep('ab',300) for i=1,N do local r=string.gsub(s, 'a', 'c') end",
    ),
    ("rep_900", "for i=1,N do local r=string.rep('y', 900) end"),
    (
        "concat_op",
        "local a=string.rep('q',300) for i=1,N do local r=a..a..a end",
    ),
    ("arith", "local x=0 for i=1,N do x=x+i*2 end"),
    ("tables", "for i=1,N do local t={i,i,i} end"),
];

/// Upper end of the budget-edge search (2^24).
const EDGE_LIMIT: u64 = 1 << 24;

/// Whether `function on_tick() local N=<n> <body> end` faults in one
/// `on_tick` on a fresh `LuaConfig::engine()` backend.
fn edge_faults(body: &str, n: u64) -> bool {
    let src = format!("function on_tick() local N={n} {body} end");
    let Ok(mut b) =
        LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), LuaConfig::engine())
    else {
        return true;
    };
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

/// The largest `N` whose `on_tick` does not fault (doubling, then
/// bisection), as KP-072's spec test.
#[must_use]
pub fn n_max(body: &str) -> u64 {
    if edge_faults(body, 1) {
        return 0;
    }
    let (mut ok, mut bad) = (1u64, 0u64);
    while ok < EDGE_LIMIT {
        let next = ok * 2;
        if edge_faults(body, next) {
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
        if edge_faults(body, mid) {
            bad = mid;
        } else {
            ok = mid;
        }
    }
    ok
}

/// The budget-edge probe: one line `budget_edge <name>=<n_max> …` over
/// [`BUDGET_OPS`], `\n`-terminated.
#[must_use]
pub fn budget_edge() -> String {
    let mut s = String::from("budget_edge");
    for (name, body) in BUDGET_OPS {
        let _ = write!(s, " {name}={}", n_max(body));
    }
    s.push('\n');
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compress_events_runs() {
        assert_eq!(compress_events(&["ok", "ok", "ok", "M"]), "ok*3,M");
        assert_eq!(compress_events::<&str>(&[]), "");
        assert_eq!(compress_events(&["a", "b", "b"]), "a,b*2");
    }

    #[test]
    fn audit_line_splits_the_trace() {
        let t = "EVENTS ok*2,R:x\n\ty\nCMD 00 faults=1 rng=01\nHEAP accounted=5\nmem tick=0 accounted=1\nmem tick=1 accounted=2\n";
        let l = audit_line("p", t);
        assert!(
            l.starts_with("p | EVENTS ok*2,R:x\\n\\ty\\nCMD 00 faults=1 rng=01\\nHEAP accounted=5 | memtrace lines=2 fnv="),
            "{l}"
        );
        assert_eq!(
            audit_line("q", "EVENTS ok\nCMD a\nHEAP accounted=1\n"),
            "q | EVENTS ok\\nCMD a\\nHEAP accounted=1"
        );
        assert_eq!(audit_line("r", "LOAD L:x\n"), "r | LOAD L:x");
    }

    #[test]
    fn corpus_classes() {
        assert_eq!(corpus_class(&ScriptError::BudgetExceeded), "B");
        assert_eq!(corpus_class(&ScriptError::MemoryLimit), "M");
        assert!(corpus_class(&ScriptError::Load("x".into())).starts_with("L:"));
        assert!(corpus_class(&ScriptError::UnsupportedBackend("x".into())).starts_with("X:"));
        assert_eq!(corpus_msg(&ScriptError::MemoryLimit), "MemoryLimit");
        assert_eq!(probe_class(&ScriptError::Load("y".into())), "L:y");
        assert_eq!(probe_class(&ScriptError::MemoryLimit), "M");
        assert!(probe_class(&ScriptError::UnsupportedBackend("z".into())).starts_with("X:"));
        assert_eq!(
            probe_transcript(b"syntax error(", "big", 1).lines().count(),
            1
        );
    }
}
