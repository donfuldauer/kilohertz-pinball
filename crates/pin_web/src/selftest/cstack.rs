//! The Lua C-stack check of the self-test (REQ-WEB-009, S10 §8 (c)):
//! case `cstack_pcall_nest` of the S2 sandbox corpus (200 nested `pcall`,
//! Lua's deepest legal C recursion), run exactly as the corpus runner of
//! `crate::headless::corpus` runs it (`LuaConfig::engine()`, plan
//! `on_init` then one `on_tick`, the same command digest, fault and RNG
//! fields), in a fresh Lua state per run.
#![forbid(unsafe_code)]

use pin_core::TableScriptBackend;
use pin_core::{HostCommandQueue, HostCtx, HostView, Pcg32, Rng, ScriptError, SeedableRng};
use pin_script::NameTables;
use pin_script::lua::{LuaConfig, LuaScriptBackend};
use pin_sim::hash::fnv1a64;
use std::fmt::Write as _;

use crate::headless::corpus::compress_events;
use crate::headless::encode_queue;

/// The corpus case name.
pub const CASE_NAME: &str = "cstack_pcall_nest";

/// The case's Lua source (byte for byte the corpus case's).
pub const CASE_SRC: &str = "function on_tick() local function f(n) return pcall(f, n+1) end local ok = f(1) pinball.set_score(1, ok and 1 or 2) end";

/// FNV-1a 64 offset basis.
const FNV0: u64 = 0xcbf2_9ce4_8422_2325;

fn fnv_extend(mut h: u64, bytes: &[u8]) -> u64 {
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn class(e: &ScriptError) -> String {
    match e {
        ScriptError::BudgetExceeded => "B".into(),
        ScriptError::MemoryLimit => "M".into(),
        ScriptError::Runtime(m) => format!("R:{:016x}", fnv1a64(m.as_bytes())),
        ScriptError::Load(m) => format!("L:{:016x}", fnv1a64(m.as_bytes())),
        other => format!("X:{other:?}"),
    }
}

fn message(e: &ScriptError) -> String {
    match e {
        ScriptError::Runtime(m) | ScriptError::Load(m) => m.clone(),
        other => format!("{other:?}"),
    }
}

/// Runs the case once in a new Lua state and returns its corpus line
/// (`<name> | events=… | cmd=… | faults=… faulted=… rng=… | first_msg=…`).
#[must_use]
pub fn run_case_line() -> String {
    let names = NameTables::default();
    let mut out = format!("{CASE_NAME} |");
    let mut b = match LuaScriptBackend::new(CASE_SRC.as_bytes(), &names, LuaConfig::engine()) {
        Ok(b) => b,
        Err(e) => {
            let _ = write!(out, " new={} | first_msg={:?}", class(&e), message(&e));
            return out;
        }
    };
    let mut view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(0x5eed_0002);
    let mut digest = FNV0;
    let mut scratch = Vec::with_capacity(256);
    let mut events: Vec<String> = Vec::with_capacity(2);
    let mut first_msg: Option<String> = None;
    let mut last_faults = 0;
    for tick in [false, true] {
        let mut cmd = HostCommandQueue::default();
        if tick {
            view.tick += 1;
        }
        {
            let mut ctx = HostCtx {
                view: &view,
                rng: &mut rng,
                cmd: &mut cmd,
            };
            if tick {
                b.on_tick(&mut ctx);
            } else {
                b.on_init(&mut ctx);
            }
        }
        scratch.clear();
        encode_queue(&cmd, &mut scratch);
        digest = fnv_extend(digest, &scratch);
        let ev = if b.fault_count() != last_faults {
            last_faults = b.fault_count();
            let e = b
                .last_error()
                .cloned()
                .unwrap_or(ScriptError::Runtime("?".into()));
            if first_msg.is_none() {
                first_msg = Some(message(&e));
            }
            class(&e)
        } else if b.is_faulted() {
            "f".into()
        } else {
            "ok".into()
        };
        events.push(ev);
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
