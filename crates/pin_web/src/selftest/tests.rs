//! Unit tests of the self-test (REQ-WEB-009).

use super::*;
use proptest::prelude::*;

fn report(sim: Check, glam_ops: Check, lua_cstack: Check, jit: JitVerdict) -> SelfTestReport {
    SelfTestReport {
        sim,
        glam_ops,
        lua_cstack,
        us_per_tick: 7.5,
        jit,
        elapsed_ms: 75.0,
    }
}

/// REQ-WEB-009: the operation digests equal the embedded constants, in
/// name order, deterministically.
#[test]
fn glam_ops_digests_equal_expected_req_web_009() {
    let a = glam_ops_digests();
    assert_eq!(a, EXPECTED_GLAM_OPS);
    assert_eq!(glam_ops_digests(), a, "deterministic");
    let names: Vec<&str> = a.iter().map(|x| x.0).collect();
    assert_eq!(names, GLAM_OPS_NAMES);
    assert_eq!(compare_glam_ops(&a), Check::Pass);
}

/// REQ-WEB-009: a changed digest names the operation.
#[test]
fn glam_ops_mismatch_names_req_web_009() {
    let mut a = EXPECTED_GLAM_OPS;
    a[3].1 ^= 1;
    a[12].1 ^= 1;
    assert_eq!(
        compare_glam_ops(&a),
        Check::Fail("quat_conj_mul_vec3,mat4_inverse".into())
    );
    let t = digests_text(&a);
    assert!(t.ends_with("ok=false"));
    assert_eq!(t.lines().count(), 16);
    let t = digests_text(&EXPECTED_GLAM_OPS);
    assert!(t.starts_with("quat_mul=fc16b055f9183578\n"));
    assert!(t.ends_with("\nok=true"));
}

/// The probe's input count changes the digests (the inputs are hashed).
#[test]
fn glam_ops_depend_on_inputs_req_web_009() {
    let few = glam_ops::digests(10);
    let more = glam_ops::digests(11);
    for i in 0..15 {
        assert_ne!(few[i].1, more[i].1, "{}", few[i].0);
    }
}

/// REQ-WEB-009: `judge_speed` boundaries.
#[test]
fn judge_speed_boundaries_req_web_009() {
    assert_eq!(NO_JIT_US_PER_TICK, 100.0);
    assert!(NO_JIT_MESSAGE.contains("this browser runs WebAssembly without a JIT"));
    // 100 us per tick exactly is Jit; above is NoJit.
    assert_eq!(judge_speed(10_000, 1_000.0), JitVerdict::Jit);
    assert_eq!(judge_speed(10_000, 1_000.000_1), JitVerdict::NoJit);
    assert_eq!(judge_speed(10_000, 75.0), JitVerdict::Jit);
    assert_eq!(judge_speed(10_000, 3_000.0), JitVerdict::NoJit);
    assert_eq!(judge_speed(0, 1e9), JitVerdict::Jit);
    assert_eq!(judge_speed(10, f64::NAN), JitVerdict::Jit);
    assert_eq!(judge_speed(10, -5.0), JitVerdict::Jit);
    assert_eq!(judge_speed(10, f64::INFINITY), JitVerdict::NoJit);
    assert_eq!(judge_speed(u64::MAX, 1.0), JitVerdict::Jit);
}

/// The `selftest_speed` text.
#[test]
fn speed_text_req_web_009() {
    assert_eq!(speed_text(10_000.0, 80.0), "jit");
    assert_eq!(
        speed_text(10_000.0, 3_000.0),
        format!("nojit {NO_JIT_MESSAGE}")
    );
    for bad in [f64::NAN, -1.0, 0.5, f64::INFINITY] {
        assert_eq!(speed_text(bad, 3_000.0), "jit", "{bad}");
    }
}

/// REQ-WEB-009: the cstack comparison helper: equal, a `mem=` suffix
/// ignored, a wrong expected line fails.
#[test]
fn cstack_comparison_req_web_009() {
    assert_eq!(
        compare_cstack_line(EXPECTED_CSTACK_LINE, EXPECTED_CSTACK_LINE),
        Check::Pass
    );
    let with_mem = format!("{EXPECTED_CSTACK_LINE} | mem=1234");
    assert_eq!(
        compare_cstack_line(&with_mem, EXPECTED_CSTACK_LINE),
        Check::Pass
    );
    let wrong = EXPECTED_CSTACK_LINE.replace("faults=0", "faults=1");
    assert!(matches!(
        compare_cstack_line(EXPECTED_CSTACK_LINE, &wrong),
        Check::Fail(_)
    ));
    let overflow = "cstack_pcall_nest | events=ok,R:0123456789abcdef | cmd=0 | faults=1 faulted=false rng=0 | first_msg=\"stack overflow\"";
    assert!(matches!(
        compare_cstack_line(overflow, EXPECTED_CSTACK_LINE),
        Check::Fail(_)
    ));
    assert_eq!(check_text(&Check::Pass), "ok");
    assert_eq!(check_text(&Check::Skipped("x".into())), "skipped x");
    assert_eq!(check_text(&Check::Fail("y".into())), "fail y");
}

/// REQ-WEB-009: `cstack_pcall_nest` twice in fresh Lua states gives the
/// corpus line (feature `lua`; the native Lua C stack needs a big stack).
#[cfg(feature = "lua")]
#[test]
fn lua_cstack_passes_req_web_009() {
    let (check, line, text) = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(|| (lua_cstack_check(), cstack::run_case_line(), cstack_text()))
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(line, EXPECTED_CSTACK_LINE);
    assert_eq!(check, Check::Pass);
    assert_eq!(text, "ok");
}

/// REQ-WEB-009: the sim check and its text.
#[test]
fn sim_check_and_text_req_web_009() {
    let ok = Ok((EXPECTED_STATE_HASH, EXPECTED_EXT_HASH));
    assert_eq!(sim_check(&ok), Check::Pass);
    assert_eq!(
        fixture_text(&ok),
        "ticks=10000 state_hash=25097c21c2c3adc1 ext_hash=282eb5e2d66104e8 ok=true"
    );
    let bad = Ok((1, EXPECTED_EXT_HASH));
    assert_eq!(
        sim_check(&bad),
        Check::Fail(format!(
            "state_hash=0000000000000001 ext_hash={EXPECTED_EXT_HASH:016x}"
        ))
    );
    assert!(fixture_text(&bad).ends_with("ok=false"));
    let err: Result<(u64, u64), String> = Err("boom".into());
    assert_eq!(sim_check(&err), Check::Fail("ERR boom".into()));
    assert_eq!(fixture_text(&err), "ERR boom");
}

/// REQ-WEB-009: `passed`, `player_bundles_allowed`, `supported` and
/// `summary` over every combination of outcomes.
#[test]
fn report_combinations_req_web_009() {
    let sims = [Check::Pass, Check::Fail("state_hash=1".into())];
    let ops = [Check::Pass, Check::Fail("vec4_dot".into())];
    let lua = [
        Check::Pass,
        Check::Fail("stack".into()),
        Check::Skipped("the Lua backend is not built in".into()),
    ];
    for s in &sims {
        for o in &ops {
            for l in &lua {
                for j in [JitVerdict::Jit, JitVerdict::NoJit] {
                    let r = report(s.clone(), o.clone(), l.clone(), j);
                    let good = *s == Check::Pass && *o == Check::Pass;
                    let lua_ok = !matches!(l, Check::Fail(_));
                    assert_eq!(r.passed(), good && lua_ok && j == JitVerdict::Jit);
                    assert_eq!(r.player_bundles_allowed(), good && lua_ok);
                    assert_eq!(r.supported(), j == JitVerdict::Jit);
                    let m = r.summary();
                    let head = if r.passed() {
                        "selftest PASS "
                    } else {
                        "selftest FAIL "
                    };
                    assert!(m.starts_with(head), "{m}");
                    assert!(m.contains(if *s == Check::Pass {
                        "sim_fixture=ok "
                    } else {
                        "sim_fixture=MISMATCH(state_hash=1) "
                    }));
                    assert!(m.contains(if *o == Check::Pass {
                        "glam_ops=ok "
                    } else {
                        "glam_ops=MISMATCH(vec4_dot) "
                    }));
                    assert!(m.contains(match l {
                        Check::Pass => "lua_cstack=ok ",
                        Check::Fail(_) => "lua_cstack=INSUFFICIENT(stack) ",
                        Check::Skipped(_) => "lua_cstack=skipped ",
                    }));
                    assert!(m.contains("us_per_tick=7.50 "));
                    assert!(m.contains(match j {
                        JitVerdict::Jit => "jit=jit",
                        JitVerdict::NoJit => "jit=nojit",
                    }));
                    assert_eq!(
                        m.contains(" -> refuse user bundles (included tables only)"),
                        !r.player_bundles_allowed()
                    );
                    assert_eq!(m.contains(&format!(" -> {NO_JIT_MESSAGE}")), !r.supported());
                }
            }
        }
    }
    // A cstack failure refuses player bundles; the engine stays supported.
    let r = report(
        Check::Pass,
        Check::Pass,
        Check::Fail("x".into()),
        JitVerdict::Jit,
    );
    assert!(!r.player_bundles_allowed() && r.supported() && !r.passed());
}

proptest! {
    /// REQ-WEB-009: `judge_speed` never panics and follows its rule for
    /// any input.
    #[test]
    fn judge_speed_total_req_web_009(ticks in any::<u64>(), bits in any::<u64>()) {
        let e = f64::from_bits(bits);
        let v = judge_speed(ticks, e);
        let want = if ticks == 0 || e.is_nan() || e < 0.0 {
            JitVerdict::Jit
        } else if e * 1000.0 / ticks as f64 > NO_JIT_US_PER_TICK {
            JitVerdict::NoJit
        } else {
            JitVerdict::Jit
        };
        prop_assert_eq!(v, want);
        let _ = speed_text(f64::from_bits(bits.rotate_left(7)), e);
    }
}
