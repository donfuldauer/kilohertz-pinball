//! #174 KP-080 spec fixture (Independent Tester), REQ-WEB-006 and spike S4
//! §6.4: the wasm32 + Node check of the wasmi backend.
//!
//! Built as a `cdylib` for `wasm32-unknown-unknown` with
//! `--no-default-features --features wasmi` (no wasm-bindgen; plain
//! `extern "C"` exports) by `tests/spec_wasmi_node.rs`, and loaded by
//! `tests/spec_wasmi_node/run.mjs` in Node's V8 with an empty import
//! object.
//!
//! * [`khz_run_loop`] loads a hand-assembled rules module (no imports, no
//!   `wat` crate: it needs the `wasmtime` feature) whose `on_tick` is an
//!   endless back-edge loop (`loop br 0 end`) into a `WasmiBackend` with the
//!   given `fuel_per_callback`, calls `on_tick` once and returns
//!   [`BUDGET_EXCEEDED`] (1) when the backend is faulted with
//!   `ScriptError::BudgetExceeded`, else another code per outcome.
//!
//!   Negative evidence (S4 §6.4): with wasmi's `auto-dispatch` feature off,
//!   the interpreter recurses on the host stack while it runs a long
//!   callback, and the same 100 000-fuel loop dies in V8 with
//!   `RangeError: Maximum call stack size exceeded` instead of returning 1.
//!   Parity tests alone do not see that, because natively the host stack is
//!   large; run.mjs reports the RangeError and the test fails on it.
//! * [`khz_run_prod`] runs a production `rules.wasm` (apex_circuit) for
//!   `ticks` ticks of seeded traffic and returns a digest of every
//!   callback's queue (or a negative code), so the native test can compare
//!   the wasm32 result with the same function run natively.
//!
//! The native test includes this file as a module (`#[path]`), so everything here also builds
//! for the host.

#[path = "../tests/spec_wasmi_support/names.rs"]
mod names;

use pin_core::{
    HostCommandQueue, HostCtx, HostView, Pcg32, Rng, ScriptError, SeedableRng, SwitchEdge,
    SwitchId, TableScriptBackend,
};
use pin_script::NameTables;
use pin_script::wasm::WasmConfig;
use pin_script::wasm::wasmi::WasmiBackend;

/// [`khz_run_loop`]: faulted with `BudgetExceeded` (the expected outcome).
pub const BUDGET_EXCEEDED: i32 = 1;
/// [`khz_run_loop`]: `WasmiBackend::new` failed.
pub const LOAD_FAILED: i32 = 2;
/// [`khz_run_loop`]: `on_tick` returned without a fault.
pub const NOT_FAULTED: i32 = 3;
/// [`khz_run_loop`]: faulted with a `Runtime` error.
pub const RUNTIME_FAULT: i32 = 4;
/// [`khz_run_loop`]: faulted with another error or no `last_error`.
pub const OTHER_FAULT: i32 = 5;

/// The rules module: types `() -> ()` and `(i32, i32) -> ()`, functions
/// `on_init` (empty), `on_tick` (`loop br 0 end`), `on_switch_edge`
/// (empty), one page of memory, the four ABI exports, no imports.
pub const LOOP_MODULE: [u8; 96] = [
    0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00, // header
    // type section: 2 types
    0x01, 0x09, 0x02, 0x60, 0x00, 0x00, 0x60, 0x02, 0x7f, 0x7f, 0x00,
    // function section: 3 functions (types 0, 0, 1)
    0x03, 0x04, 0x03, 0x00, 0x00, 0x01, //
    // memory section: 1 memory, min 1 page, no max
    0x05, 0x03, 0x01, 0x00, 0x01, //
    // export section: 4 exports, 47 bytes
    0x07, 0x2f, 0x04, //
    0x07, b'o', b'n', b'_', b'i', b'n', b'i', b't', 0x00, 0x00, //
    0x07, b'o', b'n', b'_', b't', b'i', b'c', b'k', 0x00, 0x01, //
    0x0e, b'o', b'n', b'_', b's', b'w', b'i', b't', b'c', b'h', b'_', b'e', b'd', b'g', b'e', 0x00,
    0x02, //
    0x06, b'm', b'e', b'm', b'o', b'r', b'y', 0x02, 0x00, //
    // code section: 3 bodies, 15 bytes
    0x0a, 0x0f, 0x03, //
    0x02, 0x00, 0x0b, // on_init: no locals, end
    0x07, 0x00, 0x03, 0x40, 0x0c, 0x00, 0x0b, 0x0b, // on_tick: loop br 0 end end
    0x02, 0x00, 0x0b, // on_switch_edge
];

/// Loads [`LOOP_MODULE`] with `fuel` per callback, runs `on_tick` once and
/// classifies the outcome ([`BUDGET_EXCEEDED`] expected).
#[unsafe(no_mangle)]
pub extern "C" fn khz_run_loop(fuel: u32) -> i32 {
    let cfg = WasmConfig {
        fuel_per_callback: u64::from(fuel),
        ..WasmConfig::engine()
    };
    let Ok(mut b) = WasmiBackend::new(&LOOP_MODULE, &NameTables::default(), cfg) else {
        return LOAD_FAILED;
    };
    let view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(1);
    let mut cmd = HostCommandQueue::default();
    b.on_tick(&mut HostCtx {
        view: &view,
        rng: &mut rng,
        cmd: &mut cmd,
    });
    match (b.is_faulted(), b.last_error()) {
        (false, _) => NOT_FAULTED,
        (true, Some(ScriptError::BudgetExceeded)) => BUDGET_EXCEEDED,
        (true, Some(ScriptError::Runtime(_))) => RUNTIME_FAULT,
        (true, _) => OTHER_FAULT,
    }
}

/// apex_circuit's committed rules module and table file.
const PROD_WASM: &[u8] = include_bytes!("../../../tables/apex_circuit/rules.wasm");
const PROD_TOML: &str = include_str!("../../../tables/apex_circuit/table.toml");

/// Name tables of the table file (the tester's line scan, shared with
/// the native tests).
fn prod_names() -> NameTables {
    names::names_from_toml(PROD_TOML)
}

/// FNV-1a 64 step.
fn fnv(mut h: u64, bytes: &[u8]) -> u64 {
    for b in bytes {
        h ^= u64::from(*b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Digest of a queue (coil pulses and holds, lamps as bits, scores,
/// scenes, sounds, persist writes).
fn queue_hash(mut h: u64, q: &HostCommandQueue) -> u64 {
    for (c, ms) in &q.coil_pulses {
        h = fnv(h, &[1]);
        h = fnv(h, &c.0.to_le_bytes());
        h = fnv(h, &ms.to_le_bytes());
    }
    for (c, on) in &q.coil_holds {
        h = fnv(h, &[2, u8::from(*on)]);
        h = fnv(h, &c.0.to_le_bytes());
    }
    for (l, i) in &q.lamps {
        h = fnv(h, &[3]);
        h = fnv(h, &l.0.to_le_bytes());
        h = fnv(h, &i.to_bits().to_le_bytes());
    }
    for (p, s) in &q.scores {
        h = fnv(h, &[4, *p]);
        h = fnv(h, &s.to_le_bytes());
    }
    for s in &q.display_scenes {
        h = fnv(h, &[5]);
        h = fnv(h, &s.0.to_le_bytes());
    }
    for (s, g) in &q.sounds {
        h = fnv(h, &[6]);
        h = fnv(h, &s.0.to_le_bytes());
        h = fnv(h, &g.to_bits().to_le_bytes());
    }
    for (k, v) in &q.persist_writes {
        h = fnv(h, &[7]);
        h = fnv(h, &k.0.to_le_bytes());
        h = fnv(h, &v.to_le_bytes());
    }
    h
}

/// Runs apex_circuit's `rules.wasm` (`WasmConfig::engine()`): `on_init`,
/// then `ticks` ticks of seeded traffic (0-3 switch edges and `on_tick`);
/// returns the digest of every callback's queue and the host RNG as a
/// non-negative i64, -1 when the load fails, -2 on a fault.
#[unsafe(no_mangle)]
pub extern "C" fn khz_run_prod(ticks: u32) -> i64 {
    let names = prod_names();
    let Ok(mut b) = WasmiBackend::new(PROD_WASM, &names, WasmConfig::engine()) else {
        return -1;
    };
    let numbers: Vec<u16> = names.switches.iter().map(|(_, s)| s.0).collect();
    let mut view = HostView::default();
    let mut rng = Pcg32::seed_from_u64(0x5eed);
    let mut cmd = HostCommandQueue::default();
    let mut traffic = Pcg32::seed_from_u64(0x0174);
    let mut closed = [false; 256];
    b.on_init(&mut HostCtx {
        view: &view,
        rng: &mut rng,
        cmd: &mut cmd,
    });
    let mut h = queue_hash(0xcbf2_9ce4_8422_2325, &cmd);
    for tick in 1..=u64::from(ticks) {
        view.tick = tick;
        cmd.clear();
        for _ in 0..traffic.next_u32() % 4 {
            let x = traffic.next_u32();
            let id = if x & 1 == 0 && !numbers.is_empty() {
                numbers[(x >> 1) as usize % numbers.len()]
            } else {
                ((x >> 1) & 0xff) as u16
            };
            let slot = usize::from(id & 0xff);
            closed[slot] = !closed[slot];
            view.set_switch(SwitchId(id), closed[slot]);
            let edge = if closed[slot] {
                SwitchEdge::Closed
            } else {
                SwitchEdge::Opened
            };
            b.on_switch_edge(
                SwitchId(id),
                edge,
                &mut HostCtx {
                    view: &view,
                    rng: &mut rng,
                    cmd: &mut cmd,
                },
            );
        }
        b.on_tick(&mut HostCtx {
            view: &view,
            rng: &mut rng,
            cmd: &mut cmd,
        });
        h = queue_hash(h, &cmd);
    }
    if b.is_faulted() {
        return -2;
    }
    h = fnv(h, &rng.next_u64().to_le_bytes());
    (h >> 1) as i64
}
