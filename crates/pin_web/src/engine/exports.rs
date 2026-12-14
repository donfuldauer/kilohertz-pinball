//! The wasm-bindgen exports of the engine module (wasm32 only;
//! `wasm-bindgen --target web`, also loadable in Node with `initSync`).
//! The names are fixed: the Node parity check and the Independent
//! Tester's suites call them.
//!
//! Every export returns text: a result, or `ERR <Display text>` for an
//! error, so a failure never throws.
//!
//! **Unsafe code:** the `#[wasm_bindgen]` expansion contains `unsafe`
//! glue; this file and the global allocator are the crate's only
//! exemptions from `deny(unsafe_code)`. No hand-written `unsafe` here.
#![allow(unsafe_code)]

use wasm_bindgen::prelude::wasm_bindgen;

use crate::headless::{self, RecordingKind};

fn kind_of(kind: u8) -> Result<RecordingKind, String> {
    RecordingKind::from_u8(kind)
        .ok_or_else(|| format!("ERR recording kind {kind} (expected 0 game or 1 input)"))
}

/// `format_digests(replay(bundle, recording, kind))`, or `ERR <text>`
/// (`kind`: 0 game, 1 input).
#[wasm_bindgen]
#[must_use]
pub fn replay_digests(bundle: &[u8], recording: &[u8], kind: u8) -> String {
    match kind_of(kind) {
        Err(e) => e,
        Ok(k) => match headless::replay(bundle, recording, k) {
            Ok(d) => headless::format_digests(&d),
            Err(e) => format!("ERR {e}"),
        },
    }
}

/// `ticks=<N> allocs=<M>`: allocations inside `step_1ms` over the whole
/// recording (outside the Lua arena's exempt scopes), or `ERR <text>`.
#[wasm_bindgen]
#[must_use]
pub fn alloc_check(bundle: &[u8], recording: &[u8], kind: u8) -> String {
    match kind_of(kind) {
        Err(e) => e,
        Ok(k) => headless::alloc_check(bundle, recording, k).unwrap_or_else(|e| format!("ERR {e}")),
    }
}

/// The Lua per-step stream check's report
/// (`steps=N mismatches=M first_mismatch=<tick|none> exhausted=E`), or
/// `ERR <text>`.
#[wasm_bindgen]
#[must_use]
pub fn stream_check(bundle: &[u8], recording: &[u8], kind: u8) -> String {
    match kind_of(kind) {
        Err(e) => e,
        Ok(k) => headless::stream_check(bundle, recording, k)
            .map_or_else(|e| format!("ERR {e}"), |r| r.to_string()),
    }
}

/// The S2 79-case sandbox corpus lines (feature `lua`).
#[wasm_bindgen]
#[must_use]
pub fn lua_corpus() -> String {
    #[cfg(feature = "lua")]
    return headless::corpus::lua_corpus();
    #[cfg(not(feature = "lua"))]
    return "ERR the Lua backend is not built in".into();
}

/// The S8 audit probe lines (feature `lua`).
#[wasm_bindgen]
#[must_use]
pub fn audit_probes() -> String {
    #[cfg(feature = "lua")]
    return headless::corpus::audit_probes();
    #[cfg(not(feature = "lua"))]
    return "ERR the Lua backend is not built in".into();
}

/// The KP-072 budget-edge line (feature `lua`).
#[wasm_bindgen]
#[must_use]
pub fn budget_edge() -> String {
    #[cfg(feature = "lua")]
    return headless::corpus::budget_edge();
    #[cfg(not(feature = "lua"))]
    return "ERR the Lua backend is not built in".into();
}

/// The 82-line adversarial Wasm corpus on wasmi (feature `wasmi`).
#[wasm_bindgen]
#[must_use]
pub fn wasm_corpus() -> String {
    #[cfg(feature = "wasmi")]
    return headless::wasm_corpus::wasm_corpus();
    #[cfg(not(feature = "wasmi"))]
    return "ERR the wasmi backend is not built in".into();
}

/// [`crate::loader::zip_check`]: `ok <files>` or `ERR <native text>`.
#[wasm_bindgen]
#[must_use]
pub fn zip_check(bytes: &[u8]) -> String {
    crate::loader::zip_check(bytes)
}

/// The page's `File.size` check before any byte is copied (REQ-WEB-007):
/// an empty string when `size` (bytes) is within the 32 MiB limit, else
/// `ERR <text>` (the native `LoadError` text). A negative or NaN size is
/// refused.
#[wasm_bindgen]
#[must_use]
pub fn file_size_check(size: f64) -> String {
    if size.is_nan() || size < 0.0 {
        return format!("ERR invalid file size {size}");
    }
    // `as` saturates: sizes above u64::MAX are u64::MAX (refused).
    match crate::loader::check_file_size(size as u64) {
        Ok(()) => String::new(),
        Err(e) => format!("ERR {e}"),
    }
}

/// Installs the `console.error` panic hook.
#[wasm_bindgen]
pub fn install_panic_hook() {
    crate::engine::install_panic_hook();
}

/// Heap statistics of the module's allocator: `live=<bytes>
/// peak=<bytes> allocs=<n>`.
#[wasm_bindgen]
#[must_use]
pub fn heap_stats() -> String {
    let s = crate::engine::alloc::heap_stats();
    format!(
        "live={} peak={} allocs={}",
        s.live_bytes, s.peak_bytes, s.allocs
    )
}

// ---------------------------------------------------------------------------
// #179 KP-085: the startup self-test (REQ-WEB-009) and the page-visible
// half of the f64 tick-count rule (REQ-WEB-017). Text results, never throw;
// the texts are built by the host-tested `selftest::*_text` and
// `frame::tick_count_text`.

/// The embedded CI fixture replay: `ticks=<N> state_hash=<hex16>
/// ext_hash=<hex16> ok=<true|false>`, or `ERR <text>`. The page times this
/// call for the JIT verdict ([`selftest_speed`]).
#[wasm_bindgen]
#[must_use]
pub fn selftest_sim() -> String {
    crate::selftest::sim_text()
}

/// The 15 operation digests, one `<name>=<hex16>` line each, then
/// `ok=<true|false>`.
#[wasm_bindgen]
#[must_use]
pub fn selftest_ops() -> String {
    crate::selftest::ops_text()
}

/// The Lua C-stack check: `ok`, `skipped <why>` or `fail <why>`.
#[wasm_bindgen]
#[must_use]
pub fn selftest_cstack() -> String {
    crate::selftest::cstack_text()
}

/// The JIT verdict for `ticks` simulated in `elapsed_ms`: `jit` or
/// `nojit <NO_JIT_MESSAGE>`.
#[wasm_bindgen]
#[must_use]
pub fn selftest_speed(ticks: f64, elapsed_ms: f64) -> String {
    crate::selftest::speed_text(ticks, elapsed_ms)
}

/// `ok <N>` for a valid tick count, `ERR bad tick count` otherwise.
#[wasm_bindgen]
#[must_use]
pub fn frame_tick_count(n: f64) -> String {
    crate::frame::tick_count_text(n)
}
