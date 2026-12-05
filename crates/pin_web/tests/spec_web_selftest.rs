//! #179 KP-085 Independent Tester: the startup self-test (REQ-WEB-009: "A
//! startup self-test replays the CI fixture, checks the glam operation
//! digests and Lua's deepest legal C recursion. On a stack failure player
//! bundles are refused; an engine without a Wasm JIT is reported as
//! unsupported.").
//!
//! Black-box tests of `pin_web::selftest` from the #179 brief alone. The
//! JIT detection is driven by an injected fake clock (R6, D8): nothing
//! sleeps and nothing reads `Instant` or `SystemTime`.

use pin_web::selftest::{
    Check, EXPECTED_EXT_HASH, EXPECTED_GLAM_OPS, EXPECTED_STATE_HASH, FIXTURE_TICKS,
    GLAM_OPS_NAMES, JitVerdict, NO_JIT_MESSAGE, NO_JIT_US_PER_TICK, SelfTestReport,
    glam_ops_digests, judge_speed, lua_cstack_check, run, run_sim_fixture,
};
use proptest::prelude::*;
use std::path::PathBuf;

fn big_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::Builder::new()
        .name("spec-web-selftest".into())
        .stack_size(64 << 20)
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
}

fn crate_file(rel: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join(rel)
}

// --------------------------------------------------------- sim fixture

/// The `last=` line of the committed CI fixture golden: (tick, state_hash,
/// ext_hash, queue_hash).
fn golden_last() -> (u64, u64, u64, u64) {
    let text =
        std::fs::read_to_string(crate_file("tests/fixtures/goldens/replay_table_lua.golden"))
            .expect("replay_table_lua.golden");
    let line = text
        .lines()
        .find(|l| l.starts_with("last="))
        .expect("a last= line");
    let mut f = line.trim_start_matches("last=").split_whitespace();
    let tick = f.next().expect("tick").parse().expect("tick number");
    let mut hex = || u64::from_str_radix(f.next().expect("hash"), 16).expect("hex");
    (tick, hex(), hex(), hex())
}

/// REQ-WEB-009: the expected constants are the committed golden's tick
/// 10 000 hashes.
#[test]
fn req_web_009_expected_constants_equal_golden() {
    let (tick, state, ext, _queue) = golden_last();
    assert_eq!(FIXTURE_TICKS, 10_000);
    assert_eq!(tick, FIXTURE_TICKS);
    assert_eq!(EXPECTED_STATE_HASH, 0x2509_7c21_c2c3_adc1);
    assert_eq!(EXPECTED_EXT_HASH, 0x282e_b5e2_d661_04e8);
    assert_eq!((EXPECTED_STATE_HASH, EXPECTED_EXT_HASH), (state, ext));
}

/// REQ-WEB-009, R3: replaying the embedded CI fixture gives the expected
/// (state_hash, ext_hash), ten times in a row.
#[test]
fn req_web_009_sim_fixture_matches_expected_ten_times() {
    big_stack(|| {
        for i in 0..10 {
            assert_eq!(
                run_sim_fixture(),
                Ok((EXPECTED_STATE_HASH, EXPECTED_EXT_HASH)),
                "call {i}"
            );
        }
    });
}

// ------------------------------------------------------------ glam ops

const SPIKE_REFERENCE: [(&str, u64); 15] = [
    ("quat_mul", 0xfc16_b055_f918_3578),
    ("quat_normalize", 0xb883_ddc5_f62e_282e),
    ("quat_mul_vec3", 0x5da4_fcba_241c_daa3),
    ("quat_conj_mul_vec3", 0x3857_8744_ec37_e5cf),
    ("quat_from_rotation_arc", 0xd51a_e0b6_7788_166a),
    ("integrate_orientation", 0x0b2a_08bb_6584_9acb),
    ("vec4_dot", 0x27bd_8125_8b83_f772),
    ("vec4_length", 0x01c0_8873_31eb_fb9b),
    ("vec4_normalize", 0xee5f_ae86_98c5_afab),
    // Spike value b968422b2e284151 came from glam SIMD pmin/pmax tie semantics; re-measured on
    // main as the portable fmath min/max, equal on native x86_64 and wasm32 under Node (DECISIONS).
    ("vec4_min_max", 0x2865_c280_c17f_7e51),
    ("mat4_mul_mat4", 0x1313_5b2e_0bf0_70d7),
    ("mat4_transform_point3", 0x7768_50b3_8547_9b00),
    ("mat4_inverse", 0x3235_440e_b031_dc11),
    ("vec3_ops", 0x0c5d_9fcd_4bce_9ee0),
    ("libm_trig", 0xeb9e_ae02_8998_65f5),
];

/// REQ-WEB-009: the glam operation digests have the 15 names in the
/// specified order, are deterministic, and equal `EXPECTED_GLAM_OPS`.
#[test]
fn req_web_009_glam_ops_names_order_determinism() {
    let names = [
        "quat_mul",
        "quat_normalize",
        "quat_mul_vec3",
        "quat_conj_mul_vec3",
        "quat_from_rotation_arc",
        "integrate_orientation",
        "vec4_dot",
        "vec4_length",
        "vec4_normalize",
        "vec4_min_max",
        "mat4_mul_mat4",
        "mat4_transform_point3",
        "mat4_inverse",
        "vec3_ops",
        "libm_trig",
    ];
    assert_eq!(GLAM_OPS_NAMES, names);
    let a = glam_ops_digests();
    let b = glam_ops_digests();
    assert_eq!(a.len(), 15);
    assert_eq!(a, b, "two calls give the same digests");
    let got: Vec<&str> = a.iter().map(|d| d.0).collect();
    assert_eq!(got, names);
    let exp: Vec<&str> = EXPECTED_GLAM_OPS.iter().map(|d| d.0).collect();
    assert_eq!(exp, names);
    assert_eq!(a, EXPECTED_GLAM_OPS);
    // The digests are distinct (no op collapsed to a constant).
    for i in 0..15 {
        for j in i + 1..15 {
            assert_ne!(a[i].1, a[j].1, "{} and {}", a[i].0, a[j].0);
        }
    }
}

/// REQ-WEB-009: the digests equal the spike's reference values (the brief
/// lists them; if they differ the failure prints both sets so the
/// Orchestrator can decide whether the spike measured an older tree).
#[test]
fn req_web_009_glam_ops_match_spike_reference() {
    let got = glam_ops_digests();
    let fmt = |s: &[(&str, u64)]| {
        s.iter()
            .map(|(n, d)| format!("{n}={d:016x}"))
            .collect::<Vec<_>>()
            .join(" ")
    };
    assert_eq!(
        got,
        SPIKE_REFERENCE,
        "\n  pin_web : {}\n  spike   : {}",
        fmt(&got),
        fmt(&SPIKE_REFERENCE)
    );
}

// ------------------------------------------------------------- Lua cstack

/// REQ-WEB-009: the brief's corpus line is the committed one.
#[test]
fn req_web_009_cstack_corpus_line_committed() {
    let text = std::fs::read_to_string(crate_file("tests/fixtures/corpus/lua_outcomes.txt"))
        .expect("lua_outcomes.txt");
    assert!(text.lines().any(|l| l
        == "cstack_pcall_nest | events=ok*2 | cmd=f0fe52c18d5c80cd | faults=0 faulted=false rng=946d8d8f651b91e9 | first_msg=\"\""));
}

/// REQ-WEB-009: Lua's deepest legal C recursion passes natively with the
/// default features.
#[cfg(feature = "lua")]
#[test]
fn req_web_009_lua_cstack_check_passes() {
    big_stack(|| {
        assert_eq!(lua_cstack_check(), Check::Pass);
        assert_eq!(lua_cstack_check(), Check::Pass, "a second run passes too");
    });
}

/// REQ-WEB-009: without the `lua` feature the check is skipped.
#[cfg(not(feature = "lua"))]
#[test]
fn req_web_009_lua_cstack_check_skipped_without_lua() {
    assert!(matches!(lua_cstack_check(), Check::Skipped(_)));
}

// ------------------------------------------------------------ judge_speed

/// REQ-WEB-009 (no-JIT detection): exactly 100 us per tick is a JIT, just
/// above is not; 0 ticks, NaN and negative elapsed are `Jit`; infinite
/// elapsed is `NoJit`; huge tick counts do not panic.
#[test]
fn req_web_009_judge_speed_boundaries() {
    assert_eq!(NO_JIT_US_PER_TICK, 100.0);
    assert!(NO_JIT_MESSAGE.contains("this browser runs WebAssembly without a JIT"));
    let cases = [
        (10_000u64, 1_000.0, JitVerdict::Jit),
        (10_000, 1_000.000_001, JitVerdict::NoJit),
        (10_000, 999.999, JitVerdict::Jit),
        (1, 0.1, JitVerdict::Jit),
        (1, 0.100_000_1, JitVerdict::NoJit),
        (10_000, 50.0, JitVerdict::Jit),
        (10_000, 5_000.0, JitVerdict::NoJit),
        // The measured JIT-less engine: 265-330 us per tick.
        (10_000, 2_650.0, JitVerdict::NoJit),
        (10_000, 80.0, JitVerdict::Jit),
        (0, 5_000.0, JitVerdict::Jit),
        (0, 0.0, JitVerdict::Jit),
        (10_000, f64::NAN, JitVerdict::Jit),
        (10_000, -1.0, JitVerdict::Jit),
        (10_000, -1e300, JitVerdict::Jit),
        (10_000, f64::NEG_INFINITY, JitVerdict::Jit),
        (10_000, f64::INFINITY, JitVerdict::NoJit),
        (u64::MAX, 1.0, JitVerdict::Jit),
        (u64::MAX, f64::MAX, JitVerdict::NoJit),
        (u64::MAX, 0.0, JitVerdict::Jit),
    ];
    for (ticks, ms, want) in cases {
        assert_eq!(judge_speed(ticks, ms), want, "ticks {ticks} elapsed {ms}");
    }
}

fn judge_oracle(ticks: u64, ms: f64) -> JitVerdict {
    if ticks == 0 || ms.is_nan() || ms < 0.0 {
        return JitVerdict::Jit;
    }
    if ms * 1000.0 / ticks as f64 > 100.0 {
        JitVerdict::NoJit
    } else {
        JitVerdict::Jit
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// REQ-WEB-009: `judge_speed` never panics, agrees with the brief's rule
    /// away from the exact boundary, and is monotone: more elapsed time
    /// never turns `NoJit` into `Jit`.
    #[test]
    fn req_web_009_judge_speed_total_and_monotone(
        ticks in prop_oneof![Just(0u64), 1u64..20_000, any::<u64>()],
        a in any::<f64>(),
        b in any::<f64>(),
    ) {
        for ms in [a, b] {
            let v = judge_speed(ticks, ms);
            let us = ms * 1000.0 / ticks as f64;
            // Skip only the exact-boundary band, where an equivalent
            // formulation may round the other way (tested exactly above).
            let on_boundary = (us - 100.0).abs() < 1e-9;
            if ticks == 0 || !on_boundary {
                prop_assert_eq!(v, judge_oracle(ticks, ms), "ticks {} ms {}", ticks, ms);
            }
        }
        if !a.is_nan() && !b.is_nan() && a >= 0.0 && b >= 0.0 {
            let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
            if judge_speed(ticks, lo) == JitVerdict::NoJit {
                prop_assert_eq!(judge_speed(ticks, hi), JitVerdict::NoJit);
            }
        }
    }
}

// ---------------------------------------------------------- report logic

fn checks() -> [Check; 3] {
    [
        Check::Pass,
        Check::Fail("broken".into()),
        Check::Skipped("not built".into()),
    ]
}

/// REQ-WEB-009: `passed`, `player_bundles_allowed`, `supported` and
/// `summary` for every combination of {sim, glam_ops, lua_cstack} x {Pass,
/// Fail, Skipped} x {Jit, NoJit}: a cstack failure refuses player bundles
/// yet leaves the engine supported; a NoJit report is unsupported and its
/// summary carries the no-JIT message.
#[test]
fn req_web_009_report_logic_all_combinations() {
    for sim in checks() {
        for glam in checks() {
            for cstack in checks() {
                for jit in [JitVerdict::Jit, JitVerdict::NoJit] {
                    let r = SelfTestReport {
                        sim: sim.clone(),
                        glam_ops: glam.clone(),
                        lua_cstack: cstack.clone(),
                        us_per_tick: 7.25,
                        jit,
                        elapsed_ms: 72.5,
                    };
                    let what = format!("{sim:?} {glam:?} {cstack:?} {jit:?}");
                    let passed = sim == Check::Pass
                        && glam == Check::Pass
                        && matches!(cstack, Check::Pass | Check::Skipped(_))
                        && jit == JitVerdict::Jit;
                    assert_eq!(r.passed(), passed, "passed: {what}");
                    assert_eq!(r.supported(), jit == JitVerdict::Jit, "supported: {what}");
                    if matches!(cstack, Check::Fail(_)) {
                        assert!(!r.player_bundles_allowed(), "cstack Fail refuses: {what}");
                    }
                    let definite = |c: &Check| matches!(c, Check::Pass | Check::Fail(_));
                    if definite(&sim) && definite(&glam) {
                        let allowed = sim == Check::Pass
                            && glam == Check::Pass
                            && !matches!(cstack, Check::Fail(_));
                        assert_eq!(r.player_bundles_allowed(), allowed, "allowed: {what}");
                    }
                    let s = r.summary();
                    assert!(!s.contains('\n'), "one line: {s}");
                    let head = if passed {
                        "selftest PASS"
                    } else {
                        "selftest FAIL"
                    };
                    assert!(s.starts_with(head), "{what}: {s}");
                    for key in [
                        "sim_fixture",
                        "glam_ops",
                        "lua_cstack",
                        "us_per_tick",
                        "jit",
                    ] {
                        assert!(s.contains(key), "{what}: {s} lacks {key}");
                    }
                    assert_eq!(
                        s.contains(" -> refuse user bundles"),
                        !r.player_bundles_allowed(),
                        "{what}: {s}"
                    );
                    assert_eq!(s.contains(NO_JIT_MESSAGE), !r.supported(), "{what}: {s}");
                }
            }
        }
    }
    // The two headline cases of REQ-WEB-009, stated directly.
    let stack_fail = SelfTestReport {
        sim: Check::Pass,
        glam_ops: Check::Pass,
        lua_cstack: Check::Fail("C stack overflow".into()),
        us_per_tick: 6.0,
        jit: JitVerdict::Jit,
        elapsed_ms: 60.0,
    };
    assert!(!stack_fail.player_bundles_allowed());
    assert!(stack_fail.supported());
    assert!(!stack_fail.passed());
    let no_jit = SelfTestReport {
        lua_cstack: Check::Pass,
        us_per_tick: 300.0,
        jit: JitVerdict::NoJit,
        elapsed_ms: 3000.0,
        ..stack_fail
    };
    assert!(!no_jit.supported());
    assert!(no_jit.player_bundles_allowed());
    assert!(no_jit.summary().contains(NO_JIT_MESSAGE));
}

// ------------------------------------------------------------- run()

/// A fake clock: 0 on the first read, `jump` on every later read; counts
/// reads.
fn run_with_jump(jump: f64) -> (SelfTestReport, u32) {
    big_stack(move || {
        let mut reads = 0u32;
        let mut clock = || {
            reads += 1;
            if reads == 1 { 0.0 } else { jump }
        };
        let r = run(&mut clock);
        (r, reads)
    })
}

/// REQ-WEB-009: `run` with a fake clock jumping 50 ms over the fixture
/// gives 5.0 us per tick, a JIT, all three checks passing and a PASS
/// summary.
#[test]
fn req_web_009_run_fast_clock_passes() {
    let (r, reads) = run_with_jump(50.0);
    assert!(reads >= 2, "{reads} clock reads");
    assert_eq!(r.sim, Check::Pass);
    assert_eq!(r.glam_ops, Check::Pass);
    #[cfg(feature = "lua")]
    assert_eq!(r.lua_cstack, Check::Pass);
    assert_eq!(r.elapsed_ms, 50.0);
    assert_eq!(r.us_per_tick, 5.0);
    assert_eq!(r.jit, JitVerdict::Jit);
    assert!(r.passed() && r.supported() && r.player_bundles_allowed());
    assert!(r.summary().starts_with("selftest PASS"), "{}", r.summary());
}

/// REQ-WEB-009: `run` with a fake clock jumping 5 000 ms over the fixture
/// gives 500 us per tick: NoJit, unsupported, the checks still all ran
/// and passed, and the summary carries the no-JIT message.
#[test]
fn req_web_009_run_slow_clock_reports_no_jit() {
    let (r, reads) = run_with_jump(5_000.0);
    assert!(reads >= 2, "{reads} clock reads");
    assert_eq!(r.us_per_tick, 500.0);
    assert_eq!(r.jit, JitVerdict::NoJit);
    assert!(!r.supported());
    assert!(!r.passed());
    assert_eq!(r.sim, Check::Pass);
    assert_eq!(r.glam_ops, Check::Pass);
    #[cfg(feature = "lua")]
    assert_eq!(r.lua_cstack, Check::Pass);
    let s = r.summary();
    assert!(s.starts_with("selftest FAIL"), "{s}");
    assert!(s.contains(NO_JIT_MESSAGE), "{s}");
}
