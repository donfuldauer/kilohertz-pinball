#![cfg(all(feature = "lua", feature = "wasmtime"))]
//! #168 KP-074 black-box spec test, REQ-WEB-005 (D25 amended; SPEC §3.4
//! heap cap in logical LP64 sizes with a 2x real-byte backstop; KHZ 33, 35):
//! the 14 S8 audit probes give the reference lines, the accounted heap is
//! the logical one, string positions saturate, and a state that cannot be
//! created under its cap is a load error.
//!
//! # Probes and how they are observed
//!
//! `spec_fixtures/lua_platform/probes/` holds the S8 probe sources
//! (`docs/spikes/web/S8/probes/*.lua` at commit 58acdfb, byte for byte):
//! `_lib.lua` plus 14 probes. Each probe runs as `_lib.lua` followed by the
//! probe, with the configuration the spike's `run_audit.sh` gave it
//! (`a_unpack_engine`: engine heap with a 400 000 000-instruction budget,
//! 1 tick; `b_gc_engine`: `LuaConfig::engine()`, 3000 ticks;
//! `b_memstep_engine`: `LuaConfig::engine()`, 400 ticks with the heap traced
//! after every callback; every other probe: 16 MiB, 400 000 000
//! instructions, 1 tick). The host loop is the spike's: `on_init`, then per
//! tick (stopping once faulted) a closing edge on switch 1 and `on_tick`,
//! each callback with a fresh command queue; name tables are empty and the
//! host generator is `Pcg32::seed_from_u64(0x5eed_0008)`.
//!
//! Two black-box channels, both through `LuaScriptBackend` only:
//!
//! * The **run transcript** (`golden/<probe>.run`) of the unmodified probe
//!   source: the outcome of every callback (`ok`, `f` faulted, `B`, `M`,
//!   `R:<message>`, `L:<message>`, run-length compressed), the FNV-1a 64 of
//!   every command queue (the spike's encoding), the fault count, the next
//!   `u64` of the host generator, `used_memory()` after the run (`HEAP`) and,
//!   for `b_memstep_engine`, `used_memory()` after each of the 801 callbacks
//!   (`mem` lines). The spike printed the same lines plus budget units
//!   (not observable through the public API, dropped here), the peak and
//!   counters of its instrumentation (dropped) and real bytes (dropped:
//!   platform dependent by nature).
//! * The **output lines** (`golden/<probe>.out`) the probe collected in the
//!   global `S8_OUT`. A script cannot print, so the test appends an observer
//!   to the probe source (after the probe, so no line number moves; it adds
//!   no global). It wraps `out`; when `S8_OUT` reaches line `K` it raises an
//!   error whose message carries the hex bytes of lines `F+1..=K` (at most
//!   12 000 bytes per run, continuing inside a line where needed), and the
//!   test reads that from the `Runtime` fault: it reads the lines in chunks,
//!   then checks that asking for one line more does not fire and that this
//!   run ends as the unobserved probe does. The observer acts only after a
//!   line is complete, so the C-call depth, tracebacks and values the probe
//!   computed before that point are the probe's own. `k_strcache` and
//!   `nan_sign` write `S8_OUT` by index instead of calling `out`; for them
//!   the observer wraps `on_tick` and reports after the last tick returns.
//!   Lines are compared as the spike printed them: each decoded lossily as
//!   UTF-8 (`s8_out` used `to_string_lossy`), then `\n`.
//!
//! # Golden provenance
//!
//! The reference tree is `git archive 1223e32` plus the spike patches
//! S1 0001-0004, S2 0001-0003 and S8 0001-0003 (S8 with `patch -p2`), built
//! with the spike's v2 build switches all on (Rust libm math, S8 fixes,
//! logical memory, key order), `--features pin_script/web-parity` and
//! `CFLAGS=-DLUAI_MAXCCALLS=100` (KHZ 38), on x86_64 Linux. One substitution
//! keeps it to this unit's scope: its KHZ 37 string cache hashes the whole
//! string, main's (KP-068) only the first 64 bytes, so `luaS_new` in the
//! reference tree uses main's 64-byte prefix (this changes only
//! `k_strcache.run`'s `HEAP` line; every other golden is the same with and
//! without it).
//!
//! * `.out` files are the `S8_OUT` lines the spike's own `s2 s8 probe|memtrace`
//!   printed from that build (every line before `EVENTS`); this file's
//!   observer, run inside the reference tree, reproduces 13 of them byte for
//!   byte. The exception is `g_pairs.out`, taken from the observer run in the
//!   reference tree: three `ORDER ADDR` lines (closures, userdata,
//!   tables_after_gc) are rotated against the spike's printout, because KHZ 34
//!   orders address-identity keys by creation sequence and the observer's own
//!   closures, created at load, take sequence numbers before the probe's tick
//!   (an observer effect, deterministic, identical in every build with
//!   KHZ 34; every other line is the spike's).
//! * `.run` files are this file's run transcript produced inside the
//!   reference tree with `used_memory()` replaced by the spike's accounted
//!   heap (`s8_stats()[13]`, the logical KHZ 33 count; the reference's own
//!   `used_memory()` was mlua's real byte count). Their `EVENTS` (units
//!   stripped), `CMD`, `HEAP accounted=` and `mem ... accounted=` values equal
//!   the spike's `s2` output from the same build.
//! * Against Lua's default limit of 200 nested C calls (the spike's audited
//!   v2 build), only `a_limits` changes: `pcall_nest` reaches depth 98
//!   instead of 198 (KHZ 38); every other line of every probe is identical.
//!   Nothing in the goldens is an address or a time.
//!
//! The spike's documents speak of "13 audit probes"; its probe directory and
//! its result table have 14 (`a_limits`, `a_unpack_engine`, `b_gc_engine`,
//! `b_memstep_engine`, `c_tostring`, `d_format`, `e_numbers`, `f_length`,
//! `g_pairs`, `h_sort`, `i_misc`, `j_api`, `k_strcache`, `nan_sign`), and
//! its 1 658 script-observable lines are those of all 14; all 14 run here.
//!
//! `golden/heap.txt`, `bombs.txt` and `load_limits.txt` (KHZ 33 and the load
//! error) and the KHZ 35 expectations were also produced or checked inside
//! the reference tree by this file; the KHZ 35 expectations are derived from
//! the 64-bit Lua 5.4 position rules (`posrelatI`, `getendpos`), which the
//! reference build passes.
//!
//! # Per-tick budget (D45, #169 KP-075)
//!
//! The goldens were recorded without a per-tick cap. Under D45 (SPEC §3.4)
//! one tick's callbacks share 200 000 units. No probe defines `on_switch`,
//! so the edge costs nothing and every `on_tick` already has a tick of its
//! own; what changes is that five probes' single `on_tick` needs more than
//! 200 000 units ([`CAPPED`]): for them the tests check the reference's
//! entries up to the cap and the D45 fault instead of the whole golden.
//! The observer's hex encoding was made cheaper (`string.byte` and one
//! `string.format` per 256 bytes instead of a `gsub` callback per byte,
//! with the same closures created at load), and the reader retries with
//! fewer bytes per run when a run does not fire, because the observer's own
//! units count against the same allowance.
//!
//! Set `KHZ168_DUMP_DIR` to also write the observed transcripts there.

mod spec_support;

use pin_core::{
    HostCommandQueue, HostCtx, HostView, Pcg32, Rng, ScriptError, SeedableRng, SwitchEdge,
    SwitchId, TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};
use proptest::prelude::*;
use spec_support::{Host, compress_events, encode_queue, fnv1a64_extend, names, persisted};
use std::fmt::Write as _;

/// The accounted Lua heap: the KHZ 33 logical (LP64) count the cap uses.
/// (The reference run replaces this one call by the spike's accounted heap.)
fn accounted_heap(b: &LuaScriptBackend) -> usize {
    b.used_memory()
}

const LIB: &[u8] = include_bytes!("spec_fixtures/lua_platform/probes/_lib.lua");

/// Probe name, source, configuration name and ticks (`run_audit.sh` `cfg`).
macro_rules! probe {
    ($name:literal, $cfg:literal, $ticks:literal) => {
        (
            $name,
            include_bytes!(concat!("spec_fixtures/lua_platform/probes/", $name, ".lua")).as_slice(),
            $cfg,
            $ticks,
            include_bytes!(concat!("spec_fixtures/lua_platform/golden/", $name, ".out")).as_slice(),
            include_str!(concat!("spec_fixtures/lua_platform/golden/", $name, ".run")),
        )
    };
}

type Probe = (
    &'static str,
    &'static [u8],
    &'static str,
    u64,
    &'static [u8],
    &'static str,
);

const PROBES: [Probe; 14] = [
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

/// Probes that fill `S8_OUT` by index instead of calling `out` (read after
/// their last tick returns).
const TICK_END: [&str; 2] = ["k_strcache", "nan_sign"];

/// The spike's configurations (`s8.rs` `cfg_named`).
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

fn dump(name: &str, text: &[u8]) {
    if let Some(dir) = std::env::var_os("KHZ168_DUMP_DIR") {
        let dir = std::path::PathBuf::from(dir);
        std::fs::create_dir_all(&dir).expect("dump dir");
        std::fs::write(dir.join(name), text).expect("dump write");
    }
}

fn class(e: &ScriptError) -> String {
    match e {
        ScriptError::BudgetExceeded => "B".into(),
        ScriptError::MemoryLimit => "M".into(),
        ScriptError::Runtime(m) => format!("R:{m}"),
        ScriptError::Load(m) => format!("L:{m}"),
        other => format!("X:{other:?}"),
    }
}

/// Outcome of the latest callback, as the spike classified it.
fn outcome(b: &LuaScriptBackend, faults_before: u32) -> String {
    if b.fault_count() != faults_before {
        b.last_error().map_or_else(|| "?".into(), class)
    } else if b.is_faulted() {
        "f".into()
    } else {
        "ok".into()
    }
}

/// The spike's probe loop over `src`: `on_init`, then per tick (until
/// faulted) a closing edge on switch 1 and `on_tick`. Calls `after` with the
/// backend, the tick and the outcome after every callback.
fn drive(
    src: &[u8],
    cfg: LuaConfig,
    ticks: u64,
    mut after: impl FnMut(&LuaScriptBackend, u64, String, &HostCommandQueue),
) -> Result<(LuaScriptBackend, Pcg32), ScriptError> {
    let mut b = LuaScriptBackend::new(src, &NameTables::default(), cfg)?;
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
        after(b, view.tick, outcome(b, before), &cmd);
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
    Ok((b, rng))
}

/// The run transcript of the unmodified probe (see the file header).
fn run_transcript(src: &[u8], cfg_name: &str, ticks: u64) -> String {
    let trace = cfg_name == "memtrace";
    let mut events = Vec::new();
    let mut digest = 0xcbf2_9ce4_8422_2325_u64;
    let mut scratch = Vec::with_capacity(4096);
    let mut mem = String::new();
    let r = drive(src, probe_cfg(cfg_name), ticks, |b, tick, ev, cmd| {
        scratch.clear();
        encode_queue(cmd, &mut scratch);
        digest = fnv1a64_extend(digest, &scratch);
        events.push(ev);
        if trace {
            let _ = writeln!(mem, "mem tick={tick} accounted={}", accounted_heap(b));
        }
    });
    let (b, rng) = match r {
        Ok(x) => x,
        Err(e) => return format!("LOAD {}\n", class(&e)),
    };
    let mut out = String::new();
    let _ = writeln!(out, "EVENTS {}", compress_events(&events));
    let _ = writeln!(
        out,
        "CMD {digest:016x} faults={} rng={:016x}",
        b.fault_count(),
        rng.clone().next_u64()
    );
    let _ = writeln!(out, "HEAP accounted={}", accounted_heap(&b));
    out.push_str(&mem);
    out
}

/// The observer appended to a probe (see the file header). It wraps only
/// `out`; when `S8_OUT` reaches `K` lines it raises (and keeps raising on
/// every later `out`, in case a probe's own `pcall` swallows it) an error
/// whose message is `<<CUT <#S8_OUT> <items> CUT>>`, one item
/// `<len>:<offset>:<hex bytes>;` per line from line `F+1` (starting at byte
/// `OFF` of it), at most `MAXB` raw bytes in all. With `K = 0` (probes that
/// write `S8_OUT` directly instead of calling `out`) it wraps `on_tick`
/// instead and reports after the probe's last tick (`T`) returns.
const OBSERVER: &str = r"
-- spec_lua_platform observer (appended by the test, not part of the probe)
do
  local F, OFF, K, MAXB = @F, @OFF, @K, @MAXB
  local base_out, msg = out, nil
  local function hex(s)
    local parts = {}
    for i = 1, #s, 256 do
      local j = math.min(i + 255, #s)
      parts[#parts + 1] = string.format(string.rep('%02x', j - i + 1), string.byte(s, i, j))
    end
    return table.concat(parts)
  end
  local function cut()
    local n, acc, budget = #S8_OUT, {}, MAXB
    for i = F + 1, n do
      local s = S8_OUT[i]
      local off = 0
      if i == F + 1 then off = OFF end
      local take = math.min(#s - off, budget)
      acc[#acc + 1] = #s .. ':' .. off .. ':' .. hex(string.sub(s, off + 1, off + take)) .. ';'
      budget = budget - take
      if budget <= 0 then break end
    end
    return '<<CUT ' .. n .. ' ' .. table.concat(acc) .. ' CUT>>'
  end
  if K > 0 then
    function out(...)
      if msg then error(msg, 0) end
      base_out(...)
      if #S8_OUT == K then msg = cut() error(msg, 0) end
    end
  else
    local probe_tick, calls = on_tick, 0
    on_tick = function(...)
      probe_tick(...)
      calls = calls + 1
      if calls == @T then error(cut(), 0) end
    end
  end
end
";

/// Raw bytes per observer run.
const MAXB: usize = 12_000;

/// The smallest number of raw bytes per observer run. Reading costs budget
/// units inside the probe's `on_tick` (about 2 per byte), and under D45 a
/// tick's callbacks share 200 000 units, so when a run with `MAXB` bytes
/// does not fire, the reader retries with a quarter of the bytes down to
/// this size before concluding that there is no further line (#169 KP-075).
const MIN_MAXB: usize = 32;

/// What one observer run saw.
enum Cut {
    /// The observer fired: `#S8_OUT` and the payload.
    Fired(usize, String),
    /// The run ended without the observer firing: the last non-`ok`
    /// outcome (empty when every callback succeeded).
    Not(String),
}

fn observe(src: &[u8], cfg_name: &str, ticks: u64, f: usize, off: usize, k: usize) -> Cut {
    observe_bytes(src, cfg_name, ticks, (f, off, k), MAXB)
}

/// [`observe`] reading at most `maxb` raw bytes; `at` is `(F, OFF, K)`.
fn observe_bytes(
    src: &[u8],
    cfg_name: &str,
    ticks: u64,
    at: (usize, usize, usize),
    maxb: usize,
) -> Cut {
    let (f, off, k) = at;
    let obs = OBSERVER
        .replace("@F", &f.to_string())
        .replace("@OFF", &off.to_string())
        .replace("@K", &k.to_string())
        .replace("@T", &ticks.to_string())
        .replace("@MAXB", &maxb.to_string());
    let mut full = src.to_vec();
    full.extend_from_slice(obs.as_bytes());
    let mut last = String::new();
    let r = drive(&full, probe_cfg(cfg_name), ticks, |_, _, ev, _| {
        if ev != "ok" && ev != "f" {
            last = ev;
        }
    });
    if let Err(e) = r {
        return Cut::Not(format!("LOAD {}", class(&e)));
    }
    let Some(start) = last.find("<<CUT ") else {
        return Cut::Not(last);
    };
    let rest = &last[start + 6..];
    let Some(end) = rest.find(" CUT>>") else {
        return Cut::Not(last);
    };
    let (n, payload) = rest[..end].split_once(' ').unwrap_or((&rest[..end], ""));
    Cut::Fired(n.parse().unwrap_or(usize::MAX), payload.to_owned())
}

/// `(len, offset, bytes)` items of a payload.
fn parse_items(payload: &str) -> Vec<(usize, usize, Vec<u8>)> {
    payload
        .split(';')
        .filter(|s| !s.is_empty())
        .map(|s| {
            let mut it = s.splitn(3, ':');
            let len = it.next().and_then(|v| v.parse().ok()).expect("len");
            let off = it.next().and_then(|v| v.parse().ok()).expect("offset");
            let hex = it.next().unwrap_or("");
            let bytes = (0..hex.len() / 2)
                .map(|i| u8::from_str_radix(&hex[2 * i..2 * i + 2], 16).expect("hex"))
                .collect();
            (len, off, bytes)
        })
        .collect()
}

/// Reads every `S8_OUT` line of a probe through the observer (raw bytes).
/// Returns the lines and the outcome of the run that looked for one line
/// more than there are (empty: the probe completed without a fault).
fn observe_lines(src: &[u8], cfg_name: &str, ticks: u64, tick_end: bool) -> (Vec<Vec<u8>>, String) {
    let mut lines: Vec<Vec<u8>> = Vec::new();
    let mut partial: Vec<u8> = Vec::new();
    let mut c = 1;
    let mut maxb = MAXB;
    loop {
        let (f, off) = (lines.len(), partial.len());
        let k = if tick_end { 0 } else { f + c };
        match observe_bytes(src, cfg_name, ticks, (f, off, k), maxb) {
            Cut::Fired(n, payload) => {
                if tick_end && n == f && off == 0 {
                    return (lines, String::new());
                }
                if !tick_end {
                    assert_eq!(n, k, "observer fired at line {n}, asked {k}");
                }
                let items = parse_items(&payload);
                assert!(!items.is_empty(), "observer payload is empty");
                let mut got = 0;
                for (i, (len, o, bytes)) in items.into_iter().enumerate() {
                    assert_eq!(o, if i == 0 { off } else { 0 }, "observer offset");
                    got += bytes.len();
                    partial.extend_from_slice(&bytes);
                    assert!(partial.len() <= len, "observer overran a line");
                    if partial.len() == len {
                        lines.push(std::mem::take(&mut partial));
                    } else {
                        break;
                    }
                }
                if got < maxb / 2 && c < 1024 {
                    c *= 2;
                }
            }
            Cut::Not(o) => {
                if tick_end {
                    assert!(partial.is_empty(), "a started line must exist");
                    return (lines, o);
                }
                if c > 1 {
                    c = 1;
                } else if maxb > MIN_MAXB {
                    maxb = (maxb / 4).max(MIN_MAXB);
                } else {
                    assert!(partial.is_empty(), "a started line must exist");
                    return (lines, o);
                }
            }
        }
    }
}

/// The text the spike printed for `lines` (`s8_out`: each line lossily
/// decoded as UTF-8, then `\n`).
fn as_spike_text(lines: &[Vec<u8>]) -> Vec<u8> {
    let mut t = Vec::new();
    for l in lines {
        t.extend_from_slice(String::from_utf8_lossy(l).as_bytes());
        t.push(b'\n');
    }
    t
}

/// Compares observed text with the golden text; returns readable
/// differences (first few differing lines).
fn diff_text(name: &str, got: &[u8], golden: &[u8]) -> Vec<String> {
    if got == golden {
        return Vec::new();
    }
    let g: Vec<&[u8]> = got.split(|&c| c == b'\n').collect();
    let w: Vec<&[u8]> = golden.split(|&c| c == b'\n').collect();
    let mut d = vec![format!(
        "{name}: {} byte(s) / {} text line(s) observed, golden {} / {}",
        got.len(),
        g.len() - 1,
        golden.len(),
        w.len() - 1
    )];
    for (i, (a, b)) in g.iter().zip(&w).enumerate() {
        if a != b {
            d.push(format!(
                "{name} text line {}:\n  got    {:?}\n  golden {:?}",
                i + 1,
                String::from_utf8_lossy(&a[..a.len().min(400)]),
                String::from_utf8_lossy(&b[..b.len().min(400)])
            ));
            if d.len() > 8 {
                break;
            }
        }
    }
    d
}

fn source(probe: &[u8]) -> Vec<u8> {
    let mut s = LIB.to_vec();
    s.extend_from_slice(probe);
    s
}

/// Probes whose single `on_tick` needs more than the 200 000 units D45
/// (SPEC §3.4) grants one tick's callbacks, with the number of `S8_OUT`
/// entries of this build's `on_tick` the observer reads before the
/// allowance runs out (measured for #169 KP-075 with a cut that only raises, so no observer
/// cost: units to the end of the probe without the cap are a_unpack_engine
/// 1 445 655 to its memory fault, d_format 341 635, h_sort 364 765,
/// i_misc 277 015 to its runtime error, j_api 255 254). `j_api` completes
/// 67 entries, but its 67th ends 372 units before the allowance (199 628
/// units), less than the observer needs to report it, so 66 are read.
/// Each probe's
/// sections are top-level statements of that one `on_tick`, so they cannot
/// be run as separate callbacks; the goldens were recorded without a
/// per-tick cap and stay the reference. For these probes the tests assert
/// what D45 leaves checkable against them: the entries before the cap are
/// the reference's first entries byte for byte, the run ends in a
/// `BudgetExceeded` fault in the callback where the reference ran the
/// probe's `on_tick` (callback 3, after `on_init` and the edge), and the
/// transcript values the reference also had at that point equal it (see
/// [`capped_transcript_differences`]). Every other probe fits in the
/// allowance and is compared in full.
const CAPPED: [(&str, usize); 5] = [
    ("a_unpack_engine", 0),
    ("d_format", 32),
    ("h_sort", 36),
    ("i_misc", 150),
    ("j_api", 66),
];

/// The entry count of a [`CAPPED`] probe.
fn capped(name: &str) -> Option<usize> {
    CAPPED.iter().find(|c| c.0 == name).map(|c| c.1)
}

/// `(digest, faults, rng)` of a transcript's `CMD` line.
fn cmd_line(run: &str) -> (String, String, String) {
    let line = run
        .lines()
        .find_map(|l| l.strip_prefix("CMD "))
        .unwrap_or_default();
    let mut it = line.split(' ');
    let digest = it.next().unwrap_or_default().to_owned();
    let faults = it
        .next()
        .and_then(|f| f.strip_prefix("faults="))
        .unwrap_or_default()
        .to_owned();
    let rng = it
        .next()
        .and_then(|r| r.strip_prefix("rng="))
        .unwrap_or_default()
        .to_owned();
    (digest, faults, rng)
}

/// D45 checks of a [`CAPPED`] probe's run transcript against the reference
/// transcript `golden` (recorded without a per-tick cap):
///
/// * `EVENTS`: the reference's first two outcomes (`on_init`, the edge),
///   then `B` for the probe's `on_tick`, which the reference ran to its end
///   (or to its own memory or runtime fault);
/// * `CMD`: one fault; the digest is that of three empty command queues
///   (the reference's `on_init` and edge queued nothing, and the faulted
///   `on_tick`'s commands are rolled back), which is the reference's own
///   digest for every capped probe except `j_api` (whose reference digest
///   includes the commands of its completed `on_tick`); the host generator
///   equals the reference's where the reference never drew from it
///   (`j_api` draws before the cap, so its generator state at the fault has
///   no reference value);
/// * `HEAP` after the run has no reference value at the fault point and is
///   not compared.
fn capped_transcript_differences(name: &str, got: &str, golden: &str) -> Vec<String> {
    let mut d = Vec::new();
    let first_token = golden
        .lines()
        .next()
        .and_then(|l| l.strip_prefix("EVENTS "))
        .and_then(|e| e.split(',').next())
        .unwrap_or_default();
    // "ok*2" or "ok*3": the reference's first two outcomes are "ok".
    let (ev, n) = first_token.split_once('*').unwrap_or((first_token, "1"));
    if ev != "ok" || n.parse::<u32>().unwrap_or(0) < 2 {
        d.push(format!("{name}: reference starts with {first_token:?}"));
    }
    let want_events = format!("EVENTS {}", compress_events(&["ok", "ok", "B"]));
    if got.lines().next() != Some(want_events.as_str()) {
        d.push(format!(
            "{name}: {:?}, D45 wants {want_events:?}",
            got.lines().next()
        ));
    }
    let mut empty = 0xcbf2_9ce4_8422_2325_u64;
    let mut scratch = Vec::new();
    for _ in 0..3 {
        scratch.clear();
        encode_queue(&HostCommandQueue::default(), &mut scratch);
        empty = fnv1a64_extend(empty, &scratch);
    }
    let fresh_rng = format!("{:016x}", Pcg32::seed_from_u64(0x5eed_0008).next_u64());
    let (digest, faults, rng) = cmd_line(got);
    let (ref_digest, _, ref_rng) = cmd_line(golden);
    if digest != format!("{empty:016x}") {
        d.push(format!(
            "{name}: command digest {digest}, three empty queues {empty:016x}"
        ));
    }
    if name != "j_api" && digest != ref_digest {
        d.push(format!(
            "{name}: command digest {digest}, reference {ref_digest}"
        ));
    }
    if faults != "1" {
        d.push(format!("{name}: faults={faults}, D45 wants 1"));
    }
    if ref_rng == fresh_rng && rng != ref_rng {
        d.push(format!("{name}: generator {rng}, reference {ref_rng}"));
    }
    if name != "j_api" && ref_rng != fresh_rng {
        d.push(format!("{name}: the reference drew from the generator"));
    }
    d
}

/// REQ-WEB-005, KHZ 33/34/35/37 (brief item 1): every S8 audit probe's
/// output lines equal the reference build's byte for byte, and no probe
/// produces a line more; for the [`CAPPED`] probes (D45, #169 KP-075) the
/// lines before the per-tick cap are the reference's first lines and the
/// run then ends in `BudgetExceeded`.
#[test]
fn req_web_005_s8_audit_probes_output_lines_equal_reference() {
    let mut all = Vec::new();
    let mut counts = String::new();
    for (name, probe, cfg, ticks, golden, run) in PROBES {
        let (lines, end) = observe_lines(&source(probe), cfg, ticks, TICK_END.contains(&name));
        let text = as_spike_text(&lines);
        dump(&format!("{name}.out"), &text);
        let _ = writeln!(counts, "{name} entries={} end={end:?}", lines.len());
        if let Some(n) = capped(name) {
            // D45: the entries before the cap are the reference's first
            // entries byte for byte, and the run then ends in the budget
            // fault (see `CAPPED`).
            if lines.len() != n {
                all.push(format!(
                    "{name}: {} entries before the D45 cap, measured {n}",
                    lines.len()
                ));
            }
            if !golden.starts_with(&text) {
                all.extend(diff_text(
                    name,
                    &text,
                    &golden[..text.len().min(golden.len())],
                ));
            }
            if end != "B" {
                all.push(format!(
                    "{name}: the run ended with {end:?}, D45 wants \"B\""
                ));
            }
            continue;
        }
        all.extend(diff_text(name, &text, golden));
        // The run past the last line ends as the unobserved probe does:
        // completed, or with the probe's own final fault.
        let events = run
            .strip_prefix("EVENTS ")
            .and_then(|r| r.split_once("\nCMD "))
            .map_or("", |(e, _)| e);
        let last_event = events.rsplit(',').next().unwrap_or("");
        let last_event = last_event.split_once('*').map_or(last_event, |(e, _)| e);
        let ends_ok = end.is_empty() && last_event == "ok";
        if !ends_ok && end != last_event {
            all.push(format!(
                "{name}: the run past the last line ended with {end:?}, reference {last_event:?}"
            ));
        }
    }
    dump("out_counts.txt", counts.as_bytes());
    assert!(
        all.is_empty(),
        "{} probe output difference(s):\n{}",
        all.len(),
        all.join("\n")
    );
    let golden_bytes: usize = PROBES.iter().map(|p| p.4.len()).sum();
    assert_eq!(
        golden_bytes, 146_037,
        "golden S8_OUT bytes over the 14 probes"
    );
}

/// REQ-WEB-005, KHZ 33 (brief item 1): every probe's run transcript
/// (per-callback outcomes, command digest, fault count, host generator,
/// accounted heap after the run) equals the reference build's; for the
/// [`CAPPED`] probes (D45, #169 KP-075) see
/// [`capped_transcript_differences`].
#[test]
fn req_web_005_s8_audit_probes_run_transcripts_equal_reference() {
    let mut all = Vec::new();
    for (name, probe, cfg, ticks, _, golden) in PROBES {
        if cfg == "memtrace" {
            continue; // req_web_005_khz33_memstep_heap_trace_equals_reference
        }
        let got = run_transcript(&source(probe), cfg, ticks);
        dump(&format!("{name}.run"), got.as_bytes());
        if capped(name).is_some() {
            all.extend(capped_transcript_differences(name, &got, golden));
            continue;
        }
        if got != golden {
            all.push(format!("{name}:\n--- got\n{got}--- golden\n{golden}"));
        }
    }
    assert!(all.is_empty(), "{}", all.join("\n"));
}

/// REQ-WEB-005, KHZ 33 (brief item 1): the accounted heap of
/// `b_memstep_engine` after each of its 801 callbacks (the GC schedule in
/// logical bytes) equals the reference trace line by line.
#[test]
fn req_web_005_khz33_memstep_heap_trace_equals_reference() {
    let (name, probe, cfg, ticks, _, golden) = PROBES[3];
    assert_eq!(name, "b_memstep_engine");
    let got = run_transcript(&source(probe), cfg, ticks);
    dump(&format!("{name}.run"), got.as_bytes());
    let mem = |t: &str| t.lines().filter(|l| l.starts_with("mem ")).count();
    assert_eq!(mem(golden), 801, "golden: init + 400 x (switch, tick)");
    let mut d = Vec::new();
    let g: Vec<&str> = got.lines().collect();
    let w: Vec<&str> = golden.lines().collect();
    for (i, (a, b)) in g.iter().zip(&w).enumerate() {
        if a != b {
            d.push(format!("line {}: got {a:?} golden {b:?}", i + 1));
        }
    }
    assert_eq!(g.len(), w.len(), "transcript length; first diffs: {d:?}");
    assert!(
        d.is_empty(),
        "{} differing line(s): {:?}",
        d.len(),
        &d[..d.len().min(20)]
    );
}

/// The observer channel itself: on a probe that completes, the cut at its
/// last line fires and one line more does not (the probe then completes
/// without a fault), and reading the lines one per run gives the same bytes
/// as reading them all in one run (no observer effect on earlier lines).
#[test]
fn req_web_005_probe_observer_is_consistent() {
    let (name, probe, cfg, ticks, _, _) = PROBES[7];
    assert_eq!(name, "f_length");
    let src = source(probe);
    let Cut::Fired(n, all) = observe(&src, cfg, ticks, 0, 0, 8) else {
        panic!("f_length: the cut at line 8 must fire");
    };
    assert_eq!(n, 8);
    let all: Vec<Vec<u8>> = parse_items(&all).into_iter().map(|i| i.2).collect();
    assert_eq!(all.len(), 8);
    match observe(&src, cfg, ticks, 8, 0, 9) {
        Cut::Not(o) => assert_eq!(o, "", "f_length completes after line 8"),
        Cut::Fired(n, _) => panic!("f_length has a line {n}"),
    }
    for (k, line) in all.iter().enumerate() {
        let Cut::Fired(_, one) = observe(&src, cfg, ticks, k, 0, k + 1) else {
            panic!("f_length: the cut at line {} must fire", k + 1);
        };
        assert_eq!(&parse_items(&one)[0].2, line, "line {}", k + 1);
    }
}

// ---------------------------------------------------------------------------
// KHZ 35: string positions saturate (brief item 3)
// ---------------------------------------------------------------------------

/// Lua 5.4 `posrelatI` on a 64-bit `lua_Integer`.
fn posrelat_i(pos: i64, len: i64) -> i64 {
    if pos > 0 {
        pos
    } else if pos == 0 || pos < -len {
        1
    } else {
        len + pos + 1
    }
}

/// Lua 5.4 `getendpos`.
fn getendpos(pos: i64, len: i64) -> i64 {
    if pos > len {
        len
    } else if pos >= 0 {
        pos
    } else if pos < -len {
        0
    } else {
        len + pos + 1
    }
}

/// 64-bit Lua 5.4 `string.sub(s, i, j)`.
fn model_sub(s: &[u8], i: i64, j: i64) -> Vec<u8> {
    let len = s.len() as i64;
    let (a, b) = (posrelat_i(i, len), getendpos(j, len));
    if a > b {
        Vec::new()
    } else {
        s[(a - 1) as usize..b as usize].to_vec()
    }
}

/// 64-bit Lua 5.4 `string.find(s, 'l', init, true)`: the first index.
fn model_find(s: &[u8], needle: u8, init: i64) -> Option<i64> {
    let len = s.len() as i64;
    let init = posrelat_i(init, len);
    if init > len + 1 {
        return None;
    }
    s.iter()
        .enumerate()
        .skip((init - 1) as usize)
        .find(|&(_, &c)| c == needle)
        .map(|(k, _)| k as i64 + 1)
}

/// Packs up to 7 bytes and the length into one non-negative integer
/// (bytes little-endian, then `* 8 + len`), as the probe script does.
fn pack(bytes: &[u8]) -> i64 {
    assert!(bytes.len() <= 7);
    let mut v: i64 = 0;
    for &c in bytes.iter().rev() {
        v = v * 256 + i64::from(c);
    }
    v * 8 + bytes.len() as i64
}

/// Lua expressions for `i` and `j` (integer literals; `math.mininteger` has
/// no literal).
fn lua_int(v: i64) -> String {
    if v == i64::MIN {
        "math.mininteger".into()
    } else {
        format!("({v})")
    }
}

/// Runs `string.sub`, `string.byte` (one and two positions) and
/// `string.find` (plain and pattern) on "hello" with positions `i`, `j` in
/// one callback; returns the five persisted results.
fn positions(i: &str, j: &str) -> [Option<i64>; 6] {
    let src = format!(
        r"
local function pack(...)
  local t = table.pack(...)
  local v = 0
  for k = t.n, 1, -1 do v = v * 256 + t[k] end
  return v * 8 + t.n
end
local function packs(r) return pack(string.byte(r, 1, -1)) end
function on_tick()
  local s, i, j = 'hello', {i}, {j}
  pinball.persist_set(0, packs(string.sub(s, i, j)))
  pinball.persist_set(1, packs(string.sub(s, i)))
  pinball.persist_set(2, pack(string.byte(s, i)))
  pinball.persist_set(3, pack(string.byte(s, i, j)))
  pinball.persist_set(4, string.find(s, 'l', i, true) or -1)
  pinball.persist_set(5, string.find(s, 'l', i) or -1)
end"
    );
    let cfg = LuaConfig {
        memory_limit_bytes: 16 << 20,
        instruction_budget: 1_000_000,
    };
    let mut b = LuaScriptBackend::new(src.as_bytes(), &names(), cfg).expect("loads");
    let mut host = Host::new(1);
    host.tick(&mut b);
    assert!(!b.is_faulted(), "i={i} j={j}: {:?}", b.last_error());
    std::array::from_fn(|k| persisted(&host.cmd, k as u16))
}

fn expected_positions(i: i64, j: i64) -> [Option<i64>; 6] {
    let s = b"hello";
    let byte1 = {
        let p = posrelat_i(i, 5);
        let e = getendpos(i, 5);
        if p > e {
            Vec::new()
        } else {
            s[(p - 1) as usize..e as usize].to_vec()
        }
    };
    [
        Some(pack(&model_sub(s, i, j))),
        Some(pack(&model_sub(s, i, -1))),
        Some(pack(&byte1)),
        Some(pack(&model_sub(s, i, j))),
        Some(model_find(s, b'l', i).unwrap_or(-1)),
        Some(model_find(s, b'l', i).unwrap_or(-1)),
    ]
}

/// REQ-WEB-005, KHZ 35 (brief item 3, issue acceptance criterion):
/// `string.sub("hello", 2^32)` is `""`, and the other positions at and past
/// 2^31, 2^32 and 2^33 behave as in 64-bit Lua 5.4.
#[test]
fn req_web_005_khz35_string_sub_hello_2_pow_32_is_empty() {
    let src = r#"
function on_tick()
  local r = {
    string.sub("hello", 2^32) == "",
    ("hello"):sub(-2^32) == "hello",
    select('#', string.byte("hello", 2^32)) == 0,
    string.find("hello", "l", 2^32) == nil,
    string.find("hello", "l", 2^32, true) == nil,
    string.sub("hello", 2^33) == "",
    string.sub("hello", math.maxinteger) == "",
    string.sub("hello", 2^31) == "",
    string.sub("hello", 2^31 - 1) == "",
    string.sub("hello", 2^32 - 1) == "",
    string.sub("hello", 2^32 + 1) == "",
    string.sub("hello", 1, 2^32) == "hello",
    string.sub("hello", 1, 2^32 + 1) == "hello",
    string.sub("hello", 2, 2^32 + 2) == "ello",
    string.sub("hello", -2^32 - 1) == "hello",
    string.sub("hello", 1, -2^32) == "",
    string.sub("hello", math.mininteger) == "hello",
    string.sub("hello", math.mininteger, math.maxinteger) == "hello",
    select('#', string.byte("hello", 1, 2^32)) == 5,
    string.find("hello", "", 2^32) == nil,
    string.match("hello", ".", 2^32) == nil,
  }
  local bits = 0
  for k = 1, #r do if r[k] then bits = bits | (1 << (k - 1)) end end
  pinball.persist_set(0, bits)
  pinball.persist_set(1, #r)
end"#;
    let mut b =
        LuaScriptBackend::new(src.as_bytes(), &names(), LuaConfig::default()).expect("loads");
    let mut host = Host::new(1);
    host.tick(&mut b);
    assert!(!b.is_faulted(), "{:?}", b.last_error());
    let n = persisted(&host.cmd, 1).expect("count");
    assert_eq!(n, 21);
    let bits = persisted(&host.cmd, 0).expect("bits");
    let failed: Vec<i64> = (0..n)
        .filter(|k| bits & (1 << k) == 0)
        .map(|k| k + 1)
        .collect();
    assert!(failed.is_empty(), "failing checks (1-based): {failed:?}");
}

/// Positions near the 32-bit boundaries and the 64-bit extremes.
fn position() -> impl Strategy<Value = i64> {
    prop_oneof![
        -12i64..12,
        (-3i64..=3).prop_map(|d| (1i64 << 31) + d),
        (-3i64..=3).prop_map(|d| -(1i64 << 31) + d),
        (-6i64..=6).prop_map(|d| (1i64 << 32) + d),
        (-6i64..=6).prop_map(|d| -(1i64 << 32) + d),
        (-3i64..=3).prop_map(|d| (1i64 << 33) + d),
        (-3i64..=3).prop_map(|d| -(1i64 << 33) + d),
        (0i64..=3).prop_map(|d| i64::MAX - d),
        (0i64..=3).prop_map(|d| i64::MIN + d),
        any::<i64>(),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 192, ..ProptestConfig::default() })]

    /// REQ-WEB-005, KHZ 35 (brief item 3): over positions around 2^31, 2^32,
    /// 2^33 and the integer extremes, `string.sub`, `string.byte` and
    /// `string.find` on "hello" give the 64-bit Lua 5.4 results (no wrap,
    /// no read outside the string).
    #[test]
    fn req_web_005_khz35_positions_match_64_bit_lua(i in position(), j in position()) {
        let got = positions(&lua_int(i), &lua_int(j));
        prop_assert_eq!(got, expected_positions(i, j), "i={} j={}", i, j);
    }
}

// ---------------------------------------------------------------------------
// KHZ 33: logical heap accounting, the cap and its backstop (brief item 4)
// ---------------------------------------------------------------------------

const HEAP_GOLDEN: &str = include_str!("spec_fixtures/lua_platform/golden/heap.txt");

/// Small scripts whose accounted heap after load (and after one tick) is
/// pinned against the reference (`heap.txt`).
const TINY: [(&str, &str); 4] = [
    ("empty", ""),
    ("tick", "function on_tick() end"),
    (
        "tables",
        "t = {} for i = 1, 100 do t[i] = {i, tostring(i)} end function on_tick() t[1] = {} end",
    ),
    (
        "strings",
        "s = {} for i = 1, 50 do s[i] = string.rep('x', i * 10) .. i end function on_tick() local x = s[1] .. s[2] end",
    ),
];

/// Rust-side heap noise: live allocations of pseudo-random sizes that shift
/// where the Lua allocator's blocks land (KP-068's idea). Keep it alive.
fn heap_noise(seed: u64, count: usize) -> Vec<Vec<u8>> {
    let mut x = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    (0..count)
        .map(|_| {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            vec![(x & 0xff) as u8; 1 + (x % 3000) as usize]
        })
        .collect()
}

fn tiny_heap(src: &str) -> (usize, usize, usize) {
    let mut b = LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), LuaConfig::engine())
        .expect("tiny script loads");
    let a = accounted_heap(&b);
    let a2 = accounted_heap(&b);
    assert_eq!(a, a2, "used_memory() twice in a row");
    let mut host = Host::new(3);
    host.init(&mut b);
    host.tick(&mut b);
    assert!(!b.is_faulted(), "{:?}", b.last_error());
    (a, a2, accounted_heap(&b))
}

/// REQ-WEB-005, KHZ 33 (brief item 4b): the accounted heap after load (and
/// after one tick) of small scripts is stable, independent of live Rust-side
/// allocations made before construction, and equal to the reference's
/// logical count.
#[test]
fn req_web_005_khz33_accounted_heap_is_logical_and_layout_free() {
    let mut got = String::new();
    for (name, src) in TINY {
        let (load, _, tick) = tiny_heap(src);
        for seed in 1..=6u64 {
            let noise = heap_noise(seed, 40 + seed as usize * 17);
            let (l2, _, t2) = tiny_heap(src);
            assert_eq!((l2, t2), (load, tick), "{name}: heap noise seed {seed}");
            std::hint::black_box(&noise);
        }
        let _ = writeln!(got, "{name} load={load} tick={tick}");
    }
    dump("heap.txt", got.as_bytes());
    assert_eq!(
        got, HEAP_GOLDEN,
        "accounted heap differs from the reference"
    );
}

/// Scripts whose kept heap grows every tick without bound, by kind.
const BOMBS: [(&str, &str); 4] = [
    (
        "strings",
        "t = {} function on_tick() for i = 1, 10 do t[#t + 1] = string.rep('x', 1000) .. i end end",
    ),
    (
        "tables",
        "t = {} function on_tick() for i = 1, 100 do t[#t + 1] = {i, i, i, i} end end",
    ),
    (
        "closures",
        "t = {} function on_tick() for i = 1, 100 do t[#t + 1] = function() return i end end end",
    ),
    (
        "gradual",
        "t = {} n = 0 function on_tick() n = n + 1 t[n] = string.rep('k', 4000) .. n end",
    ),
];

/// Runs a bomb until it faults; returns `(fault tick, error, heap after)`,
/// asserting on the way that the accounted heap never exceeds the cap and
/// that the faulted script stays tilted, silent and inert.
fn run_bomb(name: &str, src: &str, cfg: LuaConfig) -> (u64, ScriptError, usize) {
    let cap = cfg.memory_limit_bytes;
    let mut b =
        LuaScriptBackend::new(src.as_bytes(), &NameTables::default(), cfg).expect("bomb loads");
    let mut host = Host::new(9);
    host.init(&mut b);
    let mut fault_tick = None;
    for t in 1..=20_000u64 {
        host.tick(&mut b);
        let heap = accounted_heap(&b);
        assert!(
            heap <= cap,
            "{name}: accounted heap {heap} > cap {cap} at tick {t}"
        );
        if b.is_faulted() {
            fault_tick = Some(t);
            break;
        }
    }
    let t = fault_tick.unwrap_or_else(|| panic!("{name}: no fault within 20 000 ticks"));
    let e = b.last_error().cloned().expect("fault error");
    let heap = accounted_heap(&b);
    for _ in 0..20 {
        host.tick(&mut b);
        host.edge(&mut b, 7, true);
        assert!(b.is_faulted(), "{name}: stays tilted");
        assert_eq!(b.fault_count(), 1, "{name}: no further fault");
        assert_eq!(host.cmd, HostCommandQueue::default(), "{name}: silent");
        assert_eq!(accounted_heap(&b), heap, "{name}: no Lua runs");
    }
    (t, e, heap)
}

/// REQ-WEB-005, D25, SPEC §3.4, KHZ 33 (brief items 4c, 4d): a script whose
/// heap grows without bound under a 2 MiB cap (with a per-callback budget
/// large enough that only the heap can stop it) faults with `MemoryLimit`
/// at the reference build's tick; the accounted heap never exceeds the cap
/// (margin 0: the allocator refuses every allocation that would take the
/// accounted heap over the cap, so no accounted state above it exists; the
/// reference's heap after the fault is below 2 MiB for every script); the
/// following callbacks stay tilted, silent and inert. Under
/// `LuaConfig::engine()` itself the same scripts fault (memory, or the
/// budget charged by emergency collections near the cap) at the reference
/// tick, with the heap again within the cap: the engine config's `Ok`
/// backend is a capped one.
#[test]
fn req_web_005_khz33_cap_faults_memory_limit_and_holds() {
    let cap = LuaConfig::engine().memory_limit_bytes;
    assert_eq!(cap, 2 << 20);
    let big_budget = LuaConfig {
        memory_limit_bytes: cap,
        instruction_budget: 50_000_000,
    };
    let mut got = String::new();
    for (name, src) in BOMBS {
        let (t, e, heap) = run_bomb(name, src, big_budget);
        assert_eq!(e, ScriptError::MemoryLimit, "{name}: fault at tick {t}");
        let _ = writeln!(
            got,
            "{name} cap=2MiB budget=50M fault_tick={t} error={e:?} heap_after={heap}"
        );
        let (t, e, heap) = run_bomb(name, src, LuaConfig::engine());
        assert!(
            matches!(e, ScriptError::MemoryLimit | ScriptError::BudgetExceeded),
            "{name} (engine): {e:?}"
        );
        let _ = writeln!(
            got,
            "{name} engine fault_tick={t} error={e:?} heap_after={heap}"
        );
    }
    dump("bombs.txt", got.as_bytes());
    assert_eq!(got, BOMBS_GOLDEN, "fault points differ from the reference");
}

const BOMBS_GOLDEN: &str = include_str!("spec_fixtures/lua_platform/golden/bombs.txt");

// ---------------------------------------------------------------------------
// Load error instead of the C-heap fallback (brief item 6)
// ---------------------------------------------------------------------------

const LOAD_GOLDEN: &str = include_str!("spec_fixtures/lua_platform/golden/load_limits.txt");

fn load_class(r: &Result<LuaScriptBackend, ScriptError>) -> String {
    match r {
        Ok(_) => "Ok".into(),
        Err(ScriptError::Load(_)) => "Err(Load)".into(),
        Err(ScriptError::MemoryLimit) => "Err(MemoryLimit)".into(),
        Err(e) => format!("Err({e:?})"),
    }
}

/// REQ-WEB-005, D25, KHZ 33 (brief item 6): `LuaScriptBackend::new` with a
/// heap cap too small for the state and its libraries returns an error at
/// exactly the caps where the reference build does (`load_limits.txt`: every
/// cap up to 32 KiB fails, 48 KiB and 64 KiB load: the logical heap of the
/// empty state is about 39 KB). The error is `Load` (a failing
/// `lua_newstate`, this unit's change) or `MemoryLimit` (the reference gives
/// `MemoryLimit` for every one of these caps; it predates the `Load`
/// mapping, so it cannot tell which caps fail inside `lua_newstate`). It
/// never panics and never hands out a backend on an uncapped heap: whenever
/// it returns `Ok`, an unbounded allocation still ends in `MemoryLimit` with
/// the accounted heap within the cap. A normal source with the engine config
/// loads.
#[test]
fn req_web_005_tiny_heap_cap_is_a_load_error_not_a_fallback() {
    let src = b"function on_tick() end";
    assert!(
        LuaScriptBackend::new(src, &NameTables::default(), LuaConfig::engine()).is_ok(),
        "a normal source loads with the engine config"
    );
    let mut got = String::new();
    let mut kinds = String::new();
    for limit in [1usize, 64, 1024, 4096, 8192, 16384, 32768, 49152, 65536] {
        let cfg = LuaConfig {
            memory_limit_bytes: limit,
            instruction_budget: 100_000_000,
        };
        let r =
            std::panic::catch_unwind(|| LuaScriptBackend::new(src, &NameTables::default(), cfg))
                .unwrap_or_else(|_| panic!("new() panicked for limit {limit}"));
        let kind = load_class(&r);
        assert!(
            matches!(kind.as_str(), "Ok" | "Err(Load)" | "Err(MemoryLimit)"),
            "limit {limit}: {kind}"
        );
        let _ = writeln!(
            got,
            "limit={limit} {}",
            if r.is_ok() { "Ok" } else { "Err" }
        );
        let _ = writeln!(kinds, "limit={limit} {kind}");
        if let Ok(b) = r {
            let bomb = b"t = {} function on_tick() for i = 1, 1e9 do t[i] = string.rep('x', 100) .. i end end";
            drop(b);
            let mut b = LuaScriptBackend::new(bomb, &NameTables::default(), cfg)
                .expect("the bomb loads where the empty script did");
            let mut host = Host::new(1);
            host.tick(&mut b);
            assert_eq!(
                b.last_error(),
                Some(&ScriptError::MemoryLimit),
                "limit {limit}"
            );
            assert!(
                accounted_heap(&b) <= limit,
                "limit {limit}: heap within the cap"
            );
        }
    }
    dump("load_limits.txt", got.as_bytes());
    dump("load_limit_kinds.txt", kinds.as_bytes());
    assert_eq!(got, LOAD_GOLDEN, "load outcomes differ from the reference");
}

// ---------------------------------------------------------------------------
// Bounded random bytes (brief item 7)
// ---------------------------------------------------------------------------

/// Lua-ish fragments so random sources sometimes parse and run.
const FRAGMENTS: [&str; 16] = [
    "function on_tick() ",
    " end ",
    "local x = ",
    "string.rep('a', 70000)",
    "pcall(",
    ")",
    "setmetatable({}, {__index = function(t, k) return t[k] end}).x",
    "while true do end",
    "string.sub('hello', 2^32)",
    "{}",
    "..",
    "t = {} for i = 1, 1e9 do t[i] = i end",
    "error('x')",
    "pinball.persist_set(1, 2)",
    "tostring(setmetatable({}, {__tostring = function(s) return tostring(s) end}))",
    "\n",
];

fn run_untrusted(src: &[u8]) {
    let r = LuaScriptBackend::new(src, &NameTables::default(), LuaConfig::engine());
    if let Ok(mut b) = r {
        let mut host = Host::new(5);
        host.init(&mut b);
        for _ in 0..3 {
            host.tick(&mut b);
            host.edge(&mut b, 1, true);
        }
        assert!(accounted_heap(&b) <= LuaConfig::engine().memory_limit_bytes);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

    /// REQ-WEB-005, D25 / R11 (brief item 7): random bytes as the Lua source
    /// never panic: `new` returns an error, or the backend runs callbacks
    /// within its cap.
    #[test]
    fn req_web_005_random_source_bytes_never_panic(src in proptest::collection::vec(any::<u8>(), 0..512)) {
        run_untrusted(&src);
    }

    /// REQ-WEB-005, D25 / R11 (brief item 7): random concatenations of Lua
    /// fragments (some parse, some recurse, loop or allocate) never panic.
    #[test]
    fn req_web_005_random_fragment_sources_never_panic(ix in proptest::collection::vec(0usize..16, 0..24)) {
        let src: String = ix.iter().map(|&i| FRAGMENTS[i]).collect();
        run_untrusted(src.as_bytes());
    }
}
