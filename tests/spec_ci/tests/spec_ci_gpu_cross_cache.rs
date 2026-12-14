//! Issue #205 (KP-099), SPEC §8 (CI): the `gpu-tests-cross` job must finish, including the
//! `Swatinem/rust-cache@v2` post-step save, inside the job cap (DECISIONS.md
//! "#205 KP-099 — gpu-tests-cross build budget and robust cache save"). Issue #433 (KP-185)
//! raised that cap from 45 to 60 minutes for this main-only job, because a cold cache (an
//! eviction under the 10 GB repository limit) no longer fit 45 (DECISIONS.md "#433 KP-185").
//!
//! Checked against `.github/workflows/ci.yml`: the cap is 60 minutes, debug info is
//! zero, the build (`cargo nextest run --no-run`) is a bounded step before the test run,
//! the cache key is the pinned compiler plus `Cargo.lock` and is saved on failure, and the test
//! step's timeout leaves a reserve for the cache save. The budget script is run in bash with a
//! fixed clock.

use std::path::PathBuf;
use std::process::Command;

use spec_ci::*;
use yaml_rust2::{Yaml, YamlLoader};

const JOB: &str = "gpu-tests-cross";
const GPU_TEST: &str = "cargo nextest run --profile default -p pin_render --features gpu-tests -p pin_audio -p pin_app --partition hash:${{ matrix.shard }}";
const GPU_BUILD: &str =
    "cargo nextest run --no-run -p pin_render --features gpu-tests -p pin_audio -p pin_app";
const BUILD_TIMEOUT_MIN: i64 = 32;
const MIN_TEST_MIN: i64 = 10;
/// Issue #433 (KP-185): the job cap, `timeout-minutes` and both `JOB_TIMEOUT_MIN` values.
const JOB_CAP_MIN: i64 = 60;
// Step timeouts never exceed the job cap.
const _: () = assert!(BUILD_TIMEOUT_MIN <= JOB_CAP_MIN);

fn key(k: &str) -> Yaml {
    Yaml::String(k.to_owned())
}

/// The `gpu-tests-cross` job node, parsed independently of the `spec_ci` helpers.
fn job_node() -> Yaml {
    let docs = YamlLoader::load_from_str(&workflow_text("ci.yml")).expect("ci.yml parses");
    docs[0]["jobs"][JOB].clone()
}

fn steps() -> Vec<Yaml> {
    job_node()["steps"]
        .as_vec()
        .expect("gpu-tests-cross has steps")
        .clone()
}

fn str_of<'a>(node: &'a Yaml, k: &str) -> Option<&'a str> {
    node.as_hash()?.get(&key(k))?.as_str()
}

/// Index of the step whose `run:` (whitespace-normalised) equals `cmd`.
fn run_step_index(steps: &[Yaml], cmd: &str) -> usize {
    steps
        .iter()
        .position(|s| str_of(s, "run").is_some_and(|r| normalize_script(r).trim() == cmd))
        .unwrap_or_else(|| panic!("{JOB} has no step running `{cmd}`"))
}

fn step_by_id<'a>(steps: &'a [Yaml], id: &str) -> (usize, &'a Yaml) {
    steps
        .iter()
        .enumerate()
        .find(|(_, s)| str_of(s, "id") == Some(id))
        .unwrap_or_else(|| panic!("{JOB} has no step with id `{id}`"))
}

/// Issue #433 (KP-185), SPEC §8; amends #205 (KP-099): the job cap is 60 minutes.
#[test]
fn gpu_cross_cache_job_timeout_is_60_minutes() {
    let j = Workflow::load("ci.yml").job(JOB).expect("job present");
    assert_eq!(
        j.timeout_minutes(),
        Some(JOB_CAP_MIN),
        "#433 sets the 60-minute cap for the cold-cache path"
    );
}

#[test]
fn gpu_cross_cache_debug_info_is_zero() {
    let env = &job_node()["env"];
    for var in ["CARGO_PROFILE_DEV_DEBUG", "CARGO_PROFILE_TEST_DEBUG"] {
        assert_eq!(
            str_of(env, var),
            Some("0"),
            "{JOB} env {var}: issue #393 (KP-169) cut debug info to 0"
        );
    }
    // The existing adapter settings stay, and no opt-level override sneaks in.
    assert_eq!(str_of(env, "PIN_REQUIRE_GPU"), Some("1"));
    assert!(str_of(env, "WGPU_BACKEND").is_some());
    let hash = env.as_hash().expect("env is a map");
    assert!(
        !hash
            .keys()
            .filter_map(Yaml::as_str)
            .any(|k| k.contains("OPT_LEVEL")),
        "#205 must not change opt-level"
    );
}

#[test]
fn gpu_cross_cache_build_step_precedes_bounded_test_run() {
    let steps = steps();
    let build = run_step_index(&steps, GPU_BUILD);
    let test = run_step_index(&steps, GPU_TEST);
    assert!(
        build < test,
        "the --no-run build must come before the test run"
    );
    // Gate #163 round 13: the build timeout is computed by `build_budget`, not a literal.
    assert_eq!(
        str_of(&steps[build], "timeout-minutes"),
        Some("${{ fromJSON(steps.build_budget.outputs.minutes) }}"),
        "build step timeout comes from the build_budget step"
    );
    let (start, _) = step_by_id(&steps, "start");
    let (build_budget, _) = step_by_id(&steps, "build_budget");
    assert!(
        start < build_budget && build_budget < build,
        "build_budget is computed after `start` and before the build"
    );
    let (budget, _) = step_by_id(&steps, "budget");
    assert!(
        build < budget && budget < test,
        "budget is computed after the build"
    );
    assert_eq!(
        str_of(&steps[test], "timeout-minutes"),
        Some("${{ fromJSON(steps.budget.outputs.minutes) }}"),
        "the test run is bounded by the computed budget"
    );
    for i in [build_budget, build, budget, test] {
        assert_eq!(str_of(&steps[i], "if"), Some("runner.os != 'Linux'"));
    }
}

/// Gate #163 round 13: the build step's cap is min(BUILD_TIMEOUT_MIN, job cap - reserve -
/// elapsed), using the same reserve/elapsed formula as the test-step budget.
#[test]
fn gpu_cross_cache_build_budget_clamps_to_the_job_cap() {
    let steps = steps();
    let (_, bb) = step_by_id(&steps, "build_budget");
    let (_, tb) = step_by_id(&steps, "budget");
    let env = &bb["env"];
    assert_eq!(
        str_of(env, "MAX_BUILD_MIN"),
        Some(BUILD_TIMEOUT_MIN.to_string().as_str()),
        "the build never gets more than the old fixed cap"
    );
    let cap = Workflow::load("ci.yml").job(JOB).unwrap().timeout_minutes();
    assert_eq!(
        str_of(env, "JOB_TIMEOUT_MIN").and_then(|v| v.parse::<i64>().ok()),
        cap,
        "build_budget uses the job's own timeout"
    );
    assert_eq!(
        str_of(env, "JOB_START"),
        Some("${{ steps.start.outputs.epoch }}")
    );
    assert_eq!(
        str_of(env, "CACHE_HIT"),
        Some("${{ steps.rust-cache.outputs.cache-hit }}")
    );
    let script = str_of(bb, "run").expect("build_budget has a script");
    let test_script = str_of(tb, "run").expect("budget has a script");
    let lines: Vec<&str> = script.lines().map(str::trim).collect();
    let test_lines: Vec<&str> = test_script.lines().map(str::trim).collect();
    for formula in [
        r#"if [ "$CACHE_HIT" = "true" ]; then reserve=1; else reserve=5; fi"#,
        "elapsed=$(( ($(date +%s) - JOB_START + 59) / 60 + 1 ))",
        "minutes=$(( JOB_TIMEOUT_MIN - reserve - elapsed ))",
    ] {
        assert!(lines.contains(&formula), "build_budget lacks `{formula}`");
        assert!(test_lines.contains(&formula), "budget lacks `{formula}`");
    }
    let clamp = r#"if [ "$minutes" -gt "$MAX_BUILD_MIN" ]; then minutes=$MAX_BUILD_MIN; fi"#;
    let pos = |l: &str| lines.iter().position(|x| *x == l);
    let calc = pos("minutes=$(( JOB_TIMEOUT_MIN - reserve - elapsed ))").unwrap();
    assert!(
        pos(clamp).is_some_and(|c| c > calc),
        "the MAX_BUILD_MIN clamp follows the formula"
    );
    assert!(script.contains(r#"echo "minutes=$minutes" >> "$GITHUB_OUTPUT""#));
}

#[test]
fn gpu_cross_cache_rust_cache_saves_on_failure_with_a_pinned_key() {
    let steps = steps();
    let (cache, node) = step_by_id(&steps, "rust-cache");
    assert_eq!(str_of(node, "uses"), Some("Swatinem/rust-cache@v2"));
    let with = &node["with"];
    assert_eq!(with["cache-on-failure"].as_bool(), Some(true));
    assert_eq!(with["add-rust-environment-hash-key"].as_bool(), Some(false));
    assert_eq!(
        str_of(with, "key"),
        Some("rustc-${{ env.RUST_VERSION }}-${{ hashFiles('Cargo.lock') }}")
    );
    let (start, _) = step_by_id(&steps, "start");
    assert_eq!(start, 0, "the job start time is recorded by the first step");
    let build = run_step_index(&steps, GPU_BUILD);
    assert!(cache < build, "cache is restored before the build");
}

#[test]
fn gpu_cross_cache_budget_constants_match_the_job() {
    let steps = steps();
    let (_, budget) = step_by_id(&steps, "budget");
    let env = &budget["env"];
    let cap = Workflow::load("ci.yml").job(JOB).unwrap().timeout_minutes();
    assert_eq!(
        str_of(env, "JOB_TIMEOUT_MIN").and_then(|v| v.parse::<i64>().ok()),
        cap,
        "the budget uses the job's own timeout"
    );
    assert_eq!(
        str_of(env, "MIN_TEST_MIN").and_then(|v| v.parse::<i64>().ok()),
        Some(MIN_TEST_MIN),
        "the budget declares the minimum useful test time"
    );
    assert_eq!(
        str_of(env, "JOB_START"),
        Some("${{ steps.start.outputs.epoch }}")
    );
    assert_eq!(
        str_of(env, "CACHE_HIT"),
        Some("${{ steps.rust-cache.outputs.cache-hit }}")
    );
}

/// Outcome of the budget script: exit success, the `minutes=` lines written, and stdout.
struct Budget {
    success: bool,
    minutes: Vec<i64>,
    stdout: String,
}

/// Runs the budget step's script in bash with `date` fixed at `now`.
fn run_budget(start: u64, now: u64, cache_hit: &str) -> Budget {
    run_budget_step("budget", start, now, cache_hit)
}

/// Runs the script of the budget step with id `id` (`budget` or `build_budget`) in bash with
/// `date` fixed at `now`, with the step's own literal env values.
fn run_budget_step(id: &str, start: u64, now: u64, cache_hit: &str) -> Budget {
    let steps = steps();
    let (_, budget) = step_by_id(&steps, id);
    let script = str_of(budget, "run")
        .expect("budget has a script")
        .to_owned();
    let timeout = str_of(&budget["env"], "JOB_TIMEOUT_MIN")
        .unwrap()
        .to_owned();
    let (limit_var, limit) = if id == "build_budget" {
        ("MAX_BUILD_MIN", str_of(&budget["env"], "MAX_BUILD_MIN"))
    } else {
        ("MIN_TEST_MIN", str_of(&budget["env"], "MIN_TEST_MIN"))
    };
    let limit = limit
        .unwrap_or_else(|| panic!("`{id}` declares {limit_var}"))
        .to_owned();

    let dir: PathBuf = std::env::temp_dir().join(format!(
        "spec_ci_gpu_cross_cache_{}_{id}_{start}_{now}_{cache_hit}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let fake_date = dir.join("date");
    std::fs::write(&fake_date, format!("#!/bin/sh\necho {now}\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake_date, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let output = dir.join("output");
    std::fs::write(&output, "").unwrap();
    let path = format!(
        "{}:{}",
        dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let res = Command::new("bash")
        .args(["--noprofile", "--norc", "-eo", "pipefail", "-c", &script])
        .env("PATH", path)
        .env("GITHUB_OUTPUT", &output)
        .env("JOB_START", start.to_string())
        .env("JOB_TIMEOUT_MIN", timeout)
        .env(limit_var, limit)
        .env("CACHE_HIT", cache_hit)
        .output()
        .expect("bash runs");
    let out = std::fs::read_to_string(&output).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    Budget {
        success: res.status.success(),
        minutes: out
            .lines()
            .filter_map(|l| l.strip_prefix("minutes="))
            .map(|v| v.trim().parse().expect("minutes is an integer"))
            .collect(),
        stdout: String::from_utf8_lossy(&res.stdout).into_owned(),
    }
}

/// Expects a successful run writing exactly one `minutes=` value.
fn minutes_of(start: u64, now: u64, cache_hit: &str) -> i64 {
    minutes_of_step("budget", start, now, cache_hit).0
}

/// Expects a successful run of step `id` writing exactly one `minutes=` value; returns it and
/// the `elapsed` minutes the script reported.
fn minutes_of_step(id: &str, start: u64, now: u64, cache_hit: &str) -> (i64, i64) {
    let b = run_budget_step(id, start, now, cache_hit);
    assert!(b.success, "`{id}` script failed: {}", b.stdout);
    assert_eq!(b.minutes.len(), 1, "one minutes= line");
    let elapsed = b
        .stdout
        .split_whitespace()
        .skip_while(|w| *w != "elapsed")
        .nth(1)
        .and_then(|v| v.parse().ok())
        .unwrap_or_else(|| panic!("`{id}` reports its elapsed minutes: {}", b.stdout));
    (b.minutes[0], elapsed)
}

#[test]
fn gpu_cross_cache_budget_leaves_time_for_the_cache_save() {
    const T0: u64 = 1_000_000;
    // Job cap 60 since issue #433 (was 45 under #205/#220/#393).
    // (a) Cold run (no exact cache hit), 25 min after the first step: elapsed rounds to
    // 25 + 1 min set-up allowance, reserve 5 (issue #220, was 8) -> 60 - 5 - 26 = 29.
    assert_eq!(minutes_of(T0, T0 + 25 * 60, "false"), 29);
    // A partial minute rounds up: 28 min 1 s counts as 29 (+1) -> 60 - 5 - 30 = 25.
    assert_eq!(minutes_of(T0, T0 + 28 * 60 + 1, ""), 25);
    // Warm run (exact hit, save skipped): 12 min used, reserve 1 -> 60 - 1 - 13 = 46,
    // which covers the ~15-minute warm test run.
    assert_eq!(minutes_of(T0, T0 + 12 * 60, "true"), 46);
    // Boundaries: exactly MIN_TEST_MIN left still runs the tests.
    assert_eq!(minutes_of(T0, T0 + 44 * 60, "false"), MIN_TEST_MIN);
    assert_eq!(minutes_of(T0, T0 + 48 * 60, "true"), MIN_TEST_MIN);
    // (b) Too little time left: the step fails before the test step (non-zero exit), writes
    // no `minutes=` line and reports the reason. Previously the clamp wrote minutes=1 here,
    // eating into the cache-save reserve. Fails when 60 - reserve - (used + 1) < MIN_TEST_MIN.
    for (used, hit) in [
        (59u64, "false"),
        (45, "false"),
        (46, ""),
        (49, "true"),
        (55, "true"),
    ] {
        let b = run_budget(T0, T0 + used * 60, hit);
        assert!(!b.success, "used {used} min, hit {hit:?} must fail");
        assert!(b.minutes.is_empty(), "no minutes= below the threshold");
        assert!(b.stdout.contains("::error::only "), "stdout: {}", b.stdout);
        assert!(b.stdout.contains("min left for the tests"));
    }
    // (c) The reserve is never reduced: every value written ends at least `reserve` minutes
    // before the job cap, and is at least MIN_TEST_MIN.
    for (hit, reserve) in [("false", 5i64), ("true", 1)] {
        for used in 0..=75u64 {
            let b = run_budget(T0, T0 + used * 60, hit);
            for m in &b.minutes {
                assert!(*m >= MIN_TEST_MIN);
                assert!(
                    (used as i64) + 1 + m + reserve <= JOB_CAP_MIN,
                    "used {used} min, reserve {reserve}, test step gets {m} min"
                );
            }
            assert_eq!(b.success, !b.minutes.is_empty(), "used {used} min");
            assert_eq!(
                b.success,
                JOB_CAP_MIN - reserve - (used as i64 + 1) >= MIN_TEST_MIN,
                "used {used} min, reserve {reserve}"
            );
        }
    }
}

/// Issue #433 (KP-185), SPEC §8: at the start of the job (1 min used, + 1 min set-up
/// allowance) the build budget is clamped to MAX_BUILD_MIN 32 on a cold and on a warm cache:
/// min(32, 60 - 5 - 2) = 32 and min(32, 60 - 1 - 2) = 32.
#[test]
fn gpu_cross_cache_build_budget_at_start_is_clamped_to_max_build_min_kp185() {
    const T0: u64 = 2_000_000;
    for hit in ["false", "", "true"] {
        let (m, elapsed) = minutes_of_step("build_budget", T0, T0 + 60, hit);
        assert_eq!(elapsed, 2, "hit {hit:?}");
        assert_eq!(
            m, BUILD_TIMEOUT_MIN,
            "hit {hit:?}: build gets MAX_BUILD_MIN"
        );
    }
}

/// Issue #433 (KP-185), SPEC §8: the cold-cache path measured in run 48744893248 (2 min
/// set-up, 21 min build, ~20 min of tests: 2742 of 3235 tests in 1010.7 s, scaled to ~1193 s)
/// fits the 60-minute cap with margin, and the worst case (the full 32-minute build) still
/// leaves MIN_TEST_MIN for the tests and the cache-save reserve inside the cap.
#[test]
fn gpu_cross_cache_cold_path_fits_the_60_minute_cap_kp185() {
    const T0: u64 = 3_000_000;
    const COLD_TEST_MIN: i64 = 20;
    const RESERVE_MISS: i64 = 5;
    // Measured cold run: the test-step budget ran at "elapsed 23 min" (and got 17 at cap 45).
    // At cap 60 the same point gets 60 - 5 - 23 = 32 min.
    let (m, elapsed) = minutes_of_step("budget", T0, T0 + 22 * 60, "false");
    assert_eq!((m, elapsed), (32, 23));
    // Predicted cold path: build done at elapsed 24 (2 set-up + 21 build + 1 allowance).
    // The test step needs ~20 min plus MIN_TEST_MIN of margin, minus 2 min of slack: >= 28.
    let (m, elapsed) = minutes_of_step("budget", T0, T0 + 23 * 60, "false");
    assert_eq!(elapsed, 24);
    assert!(
        m >= COLD_TEST_MIN + MIN_TEST_MIN - 2,
        "cold test step gets {m} min"
    );
    assert_eq!(m, 31, "60 - 5 - 24: ~11 min over the ~20 min cold test run");
    assert!(elapsed + COLD_TEST_MIN + RESERVE_MISS <= JOB_CAP_MIN - 10);

    // Worst case: the build budget is computed 1 min 30 s in (elapsed 3), the build uses all
    // of its 32 min, and the test budget runs right after it.
    let b_at = T0 + 90;
    let (build_min, b_elapsed) = minutes_of_step("build_budget", T0, b_at, "false");
    assert_eq!((build_min, b_elapsed), (BUILD_TIMEOUT_MIN, 3));
    let t_at = b_at + (build_min as u64) * 60;
    let (m, elapsed) = minutes_of_step("budget", T0, t_at, "false");
    assert_eq!(
        (m, elapsed),
        (20, 35),
        "60 - 5 - 35: zero margin over a 20 min run"
    );
    assert!(m >= MIN_TEST_MIN);
    assert!(elapsed + m + RESERVE_MISS <= JOB_CAP_MIN);
}

#[test]
fn gpu_cross_cache_test_run_keeps_full_gpu_coverage() {
    let j = Workflow::load("ci.yml").job(JOB).unwrap();
    let script = j.script();
    let runs: Vec<&str> = cargo_lines(&script, "nextest")
        .into_iter()
        .filter(|l| !l.contains("--no-run"))
        .collect();
    assert_eq!(runs.len(), 1, "one test-run line: {runs:?}");
    assert_eq!(
        selected_packages(runs[0]),
        ["pin_render", "pin_audio", "pin_app"]
    );
    assert!(runs[0].contains("--features gpu-tests"));
}
