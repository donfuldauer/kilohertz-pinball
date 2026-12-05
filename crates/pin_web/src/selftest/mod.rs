//! The startup self-test (REQ-WEB-009, S10 §8): what the page runs once,
//! before it loads any bundle, to check that this browser's engine
//! computes the same bits as the native build.
//!
//! 1. **Simulation** ([`run_sim_fixture`]): replays the repository's CI
//!    fixture (`crates/pin_sim/tests/fixtures/replay_table`, Lua rules,
//!    [`FIXTURE_TICKS`] ticks of the recorded input pattern), embedded in
//!    the module, and compares the final `state_hash` / `ext_hash` with
//!    [`EXPECTED_STATE_HASH`] / [`EXPECTED_EXT_HASH`] (the `last=10000`
//!    line of `tests/fixtures/goldens/replay_table_lua.golden`).
//! 2. **Operations** ([`glam_ops_digests`]): the 15 operation digests of
//!    the S1 `glam_ops` probe against [`EXPECTED_GLAM_OPS`].
//! 3. **Lua C stack** ([`lua_cstack_check`]): Lua's deepest legal C
//!    recursion (`cstack_pcall_nest`, 200 nested `pcall`) twice, each in a
//!    fresh Lua state, must give the corpus line. A failure means the
//!    engine's stack is too small for the Lua C-call limit: player bundles
//!    are refused, the included tables (which need < 20 KiB) still run.
//! 4. **Speed** ([`judge_speed`]): the fixture's time per tick tells a
//!    WebAssembly engine without a JIT (above [`NO_JIT_US_PER_TICK`]); the
//!    engine is then reported as unsupported with [`NO_JIT_MESSAGE`].
//!
//! [`run`] does all four, each independently, and returns a
//! [`SelfTestReport`]; [`SelfTestReport::summary`] is the page's line.
//! The clock is injected (`performance.now()` in the page, a fake clock in
//! the tests, R6). It takes 0.3-0.5 s on the default tiers.
#![forbid(unsafe_code)]

#[cfg(feature = "lua")]
pub mod cstack;
pub mod glam_ops;

pub use glam_ops::GLAM_OPS_NAMES;

use crate::headless::{Player, RecordingKind, ext_hash, load_for};
use std::fmt::Write as _;

/// Final `state_hash` of the CI fixture after [`FIXTURE_TICKS`] ticks.
pub const EXPECTED_STATE_HASH: u64 = 0x2509_7c21_c2c3_adc1;
/// Final `ext_hash` of the CI fixture after [`FIXTURE_TICKS`] ticks.
pub const EXPECTED_EXT_HASH: u64 = 0x282e_b5e2_d661_04e8;
/// Ticks of the CI fixture's recording.
pub const FIXTURE_TICKS: u64 = 10_000;

/// The CI fixture's bundle (`replay_table` zipped by
/// `pin_web::fixtures::replay_table_zip`).
pub const FIXTURE_BUNDLE: &[u8] = include_bytes!("fixture/replay_table.zip");
/// The CI fixture's input recording (`pin_web::fixtures::ci_recording`).
pub const FIXTURE_RECORDING: &[u8] = include_bytes!("fixture/replay_table_ci.khzrec");

/// The expected [`glam_ops_digests`], measured natively on x86_64 on main.
/// 14 equal the S1 spike's `+simd128` constants; `vec4_min_max` differs
/// because the spike used glam's wasm `Vec4::min`/`max` (`f32x4.pmin` /
/// `pmax`: a ±0 tie gives the first operand) where the simulation's
/// `pin_core::fmath` gives the second (spike `b968422b2e284151`; DECISIONS
/// "#179 KP-085 — glam_ops port and constants").
pub const EXPECTED_GLAM_OPS: [(&str, u64); 15] = [
    ("quat_mul", 0xfc16_b055_f918_3578),
    ("quat_normalize", 0xb883_ddc5_f62e_282e),
    ("quat_mul_vec3", 0x5da4_fcba_241c_daa3),
    ("quat_conj_mul_vec3", 0x3857_8744_ec37_e5cf),
    ("quat_from_rotation_arc", 0xd51a_e0b6_7788_166a),
    ("integrate_orientation", 0x0b2a_08bb_6584_9acb),
    ("vec4_dot", 0x27bd_8125_8b83_f772),
    ("vec4_length", 0x01c0_8873_31eb_fb9b),
    ("vec4_normalize", 0xee5f_ae86_98c5_afab),
    ("vec4_min_max", 0x2865_c280_c17f_7e51),
    ("mat4_mul_mat4", 0x1313_5b2e_0bf0_70d7),
    ("mat4_transform_point3", 0x7768_50b3_8547_9b00),
    ("mat4_inverse", 0x3235_440e_b031_dc11),
    ("vec3_ops", 0x0c5d_9fcd_4bce_9ee0),
    ("libm_trig", 0xeb9e_ae02_8998_65f5),
];

/// The corpus line `cstack_pcall_nest` must give (the part before
/// ` | mem=`).
pub const EXPECTED_CSTACK_LINE: &str = "cstack_pcall_nest | events=ok*2 | cmd=f0fe52c18d5c80cd | faults=0 faulted=false rng=946d8d8f651b91e9 | first_msg=\"\"";

/// The page's text for an engine without a WebAssembly JIT.
pub const NO_JIT_MESSAGE: &str =
    "this browser runs WebAssembly without a JIT: the simulation cannot run in real time";

/// Time per simulated tick above which the engine has no WebAssembly JIT,
/// microseconds (JIT engines run the fixture at about 6-8 us per tick, a
/// JIT-less engine at 265-330 us per tick).
pub const NO_JIT_US_PER_TICK: f64 = 100.0;

/// The outcome of one check.
#[derive(Debug, Clone, PartialEq)]
pub enum Check {
    /// The check passed.
    Pass,
    /// The check failed, with the reason.
    Fail(String),
    /// The check did not run, with the reason.
    Skipped(String),
}

/// Whether the engine runs WebAssembly with a JIT.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JitVerdict {
    /// Real-time capable.
    Jit,
    /// Too slow for the 1 kHz simulation: unsupported.
    NoJit,
}

/// [`JitVerdict::NoJit`] iff `elapsed_ms · 1000 / ticks` exceeds
/// [`NO_JIT_US_PER_TICK`]. `ticks == 0`, a NaN or a negative `elapsed_ms`
/// give [`JitVerdict::Jit`] (no verdict without a measurement). Never
/// panics.
#[must_use]
pub fn judge_speed(ticks: u64, elapsed_ms: f64) -> JitVerdict {
    if ticks == 0 || elapsed_ms.is_nan() || elapsed_ms < 0.0 {
        return JitVerdict::Jit;
    }
    if elapsed_ms * 1000.0 / ticks as f64 > NO_JIT_US_PER_TICK {
        JitVerdict::NoJit
    } else {
        JitVerdict::Jit
    }
}

/// Replays the embedded CI fixture ([`FIXTURE_BUNDLE`],
/// [`FIXTURE_RECORDING`]) and returns the final `(state_hash, ext_hash)`.
///
/// # Errors
/// The load or replay error's text, or a tick-count mismatch.
pub fn run_sim_fixture() -> Result<(u64, u64), String> {
    let (rec, mut engine) = load_for(FIXTURE_BUNDLE, FIXTURE_RECORDING, RecordingKind::Input)
        .map_err(|e| e.to_string())?;
    let sim = engine.sim_mut();
    let mut player = Player::new(&rec);
    while !player.done(sim) {
        player.advance(sim).map_err(|e| e.to_string())?;
    }
    if sim.tick() != FIXTURE_TICKS {
        return Err(format!(
            "the fixture ran {} ticks (expected {FIXTURE_TICKS})",
            sim.tick()
        ));
    }
    Ok((sim.state_hash(), ext_hash(sim)))
}

/// The digests of the 15 operations of [`GLAM_OPS_NAMES`] over the S1
/// probe's 200 000 inputs (see [`glam_ops`]).
#[must_use]
pub fn glam_ops_digests() -> [(&'static str, u64); 15] {
    glam_ops::digests(glam_ops::GLAM_OPS_INPUTS)
}

/// Compares measured digests with [`EXPECTED_GLAM_OPS`]: `Pass`, or
/// `Fail` with the mismatching names joined by `,`.
#[must_use]
pub fn compare_glam_ops(got: &[(&str, u64); 15]) -> Check {
    let bad: Vec<&str> = got
        .iter()
        .zip(EXPECTED_GLAM_OPS.iter())
        .filter(|(g, e)| g != e)
        .map(|(_, e)| e.0)
        .collect();
    if bad.is_empty() {
        Check::Pass
    } else {
        Check::Fail(bad.join(","))
    }
}

/// Compares a corpus line with `expected`, ignoring a trailing
/// ` | mem=…` part of `got`: `Pass` or `Fail` with both lines.
#[must_use]
pub fn compare_cstack_line(got: &str, expected: &str) -> Check {
    let got = got.split(" | mem=").next().unwrap_or(got);
    if got == expected {
        Check::Pass
    } else {
        Check::Fail(format!("got {got:?}, expected {expected:?}"))
    }
}

/// Runs `cstack_pcall_nest` twice, each in a fresh Lua state, and compares
/// both lines with [`EXPECTED_CSTACK_LINE`]. A mismatch or a panic is
/// `Fail` (an engine stack overflow in the browser traps the module; the
/// page reports that as a failure of this check). Without feature `lua`:
/// `Skipped("the Lua backend is not built in")`.
#[must_use]
pub fn lua_cstack_check() -> Check {
    #[cfg(feature = "lua")]
    {
        for run in 1..=2 {
            let line = match std::panic::catch_unwind(cstack::run_case_line) {
                Ok(l) => l,
                Err(_) => return Check::Fail(format!("run {run}: the case panicked")),
            };
            if let Check::Fail(why) = compare_cstack_line(&line, EXPECTED_CSTACK_LINE) {
                return Check::Fail(format!("run {run}: {why}"));
            }
        }
        Check::Pass
    }
    #[cfg(not(feature = "lua"))]
    {
        Check::Skipped("the Lua backend is not built in".into())
    }
}

/// The self-test's result.
#[derive(Debug, Clone, PartialEq)]
pub struct SelfTestReport {
    /// The CI fixture replay.
    pub sim: Check,
    /// The operation digests.
    pub glam_ops: Check,
    /// The Lua C-stack check.
    pub lua_cstack: Check,
    /// The fixture's time per tick, microseconds.
    pub us_per_tick: f64,
    /// The JIT verdict from that time.
    pub jit: JitVerdict,
    /// Wall time of the fixture replay, ms.
    pub elapsed_ms: f64,
}

impl SelfTestReport {
    /// Every check passed: `sim` and `glam_ops` are `Pass`, `lua_cstack`
    /// is `Pass` or `Skipped`, and the engine has a JIT.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.sim == Check::Pass
            && self.glam_ops == Check::Pass
            && matches!(self.lua_cstack, Check::Pass | Check::Skipped(_))
            && self.jit == JitVerdict::Jit
    }

    /// Whether player bundles may be loaded: false when the Lua C-stack
    /// check failed (only the included tables run) and when the
    /// simulation or operation check failed.
    #[must_use]
    pub fn player_bundles_allowed(&self) -> bool {
        self.sim == Check::Pass
            && self.glam_ops == Check::Pass
            && !matches!(self.lua_cstack, Check::Fail(_))
    }

    /// Whether the engine is supported: false without a WebAssembly JIT
    /// (the page shows [`NO_JIT_MESSAGE`], REQ-WEB-009).
    #[must_use]
    pub fn supported(&self) -> bool {
        self.jit == JitVerdict::Jit
    }

    /// The one-line summary: `selftest PASS|FAIL sim_fixture=ok|MISMATCH(…)
    /// glam_ops=ok|MISMATCH(…) lua_cstack=ok|INSUFFICIENT(…)|skipped
    /// us_per_tick=<f> jit=jit|nojit`, then ` -> refuse user bundles
    /// (included tables only)` when player bundles are not allowed and
    /// ` -> <NO_JIT_MESSAGE>` when unsupported.
    #[must_use]
    pub fn summary(&self) -> String {
        let field = |c: &Check, bad: &str| match c {
            Check::Pass => "ok".to_owned(),
            Check::Fail(why) => format!("{bad}({why})"),
            Check::Skipped(_) => "skipped".to_owned(),
        };
        let mut s = format!(
            "selftest {} sim_fixture={} glam_ops={} lua_cstack={} us_per_tick={:.2} jit={}",
            if self.passed() { "PASS" } else { "FAIL" },
            field(&self.sim, "MISMATCH"),
            field(&self.glam_ops, "MISMATCH"),
            field(&self.lua_cstack, "INSUFFICIENT"),
            self.us_per_tick,
            match self.jit {
                JitVerdict::Jit => "jit",
                JitVerdict::NoJit => "nojit",
            }
        );
        if !self.player_bundles_allowed() {
            s.push_str(" -> refuse user bundles (included tables only)");
        }
        if !self.supported() {
            s.push_str(" -> ");
            s.push_str(NO_JIT_MESSAGE);
        }
        s
    }
}

/// The [`Check`] of a fixture result.
#[must_use]
pub fn sim_check(result: &Result<(u64, u64), String>) -> Check {
    match result {
        Ok((s, e)) if *s == EXPECTED_STATE_HASH && *e == EXPECTED_EXT_HASH => Check::Pass,
        Ok((s, e)) => Check::Fail(format!("state_hash={s:016x} ext_hash={e:016x}")),
        Err(why) => Check::Fail(format!("ERR {why}")),
    }
}

/// Runs the self-test: the fixture (timed with `clock`, ms), the
/// operation digests and the Lua C-stack check, each independently.
#[must_use]
pub fn run(clock: &mut dyn FnMut() -> f64) -> SelfTestReport {
    let t0 = clock();
    let fixture = run_sim_fixture();
    let elapsed_ms = clock() - t0;
    let sim = sim_check(&fixture);
    let glam_ops = compare_glam_ops(&glam_ops_digests());
    let lua_cstack = lua_cstack_check();
    SelfTestReport {
        sim,
        glam_ops,
        lua_cstack,
        us_per_tick: elapsed_ms * 1000.0 / FIXTURE_TICKS as f64,
        jit: judge_speed(FIXTURE_TICKS, elapsed_ms),
        elapsed_ms,
    }
}

/// The `selftest_sim` export's text: `ticks=<N> state_hash=<hex16>
/// ext_hash=<hex16> ok=<true|false>`, or `ERR <text>`.
#[must_use]
pub fn sim_text() -> String {
    fixture_text(&run_sim_fixture())
}

/// [`sim_text`] of a given fixture result.
#[must_use]
pub fn fixture_text(result: &Result<(u64, u64), String>) -> String {
    match result {
        Ok((s, e)) => format!(
            "ticks={FIXTURE_TICKS} state_hash={s:016x} ext_hash={e:016x} ok={}",
            sim_check(result) == Check::Pass
        ),
        Err(e) => format!("ERR {e}"),
    }
}

/// The `selftest_ops` export's text: one `<name>=<hex16>` line per
/// operation, then `ok=<true|false>`.
#[must_use]
pub fn ops_text() -> String {
    digests_text(&glam_ops_digests())
}

/// [`ops_text`] of given digests.
#[must_use]
pub fn digests_text(got: &[(&str, u64); 15]) -> String {
    let mut s = String::with_capacity(16 * 40);
    for (name, d) in got {
        let _ = writeln!(s, "{name}={d:016x}");
    }
    let _ = write!(s, "ok={}", compare_glam_ops(got) == Check::Pass);
    s
}

/// The `selftest_cstack` export's text: `ok`, `skipped <why>` or
/// `fail <why>`.
#[must_use]
pub fn cstack_text() -> String {
    check_text(&lua_cstack_check())
}

/// [`cstack_text`] of a given check.
#[must_use]
pub fn check_text(c: &Check) -> String {
    match c {
        Check::Pass => "ok".into(),
        Check::Skipped(why) => format!("skipped {why}"),
        Check::Fail(why) => format!("fail {why}"),
    }
}

/// The `selftest_speed` export's text: `jit` or `nojit <NO_JIT_MESSAGE>`
/// for `ticks` (a JavaScript number) simulated in `elapsed_ms`. A NaN,
/// infinite, negative or fractional `ticks` is no measurement (`jit`).
#[must_use]
pub fn speed_text(ticks: f64, elapsed_ms: f64) -> String {
    let ticks = if ticks.is_finite() && ticks >= 0.0 && ticks.fract() == 0.0 {
        // `as` saturates at u64::MAX.
        ticks as u64
    } else {
        0
    };
    match judge_speed(ticks, elapsed_ms) {
        JitVerdict::Jit => "jit".into(),
        JitVerdict::NoJit => format!("nojit {NO_JIT_MESSAGE}"),
    }
}

#[cfg(test)]
mod tests;
