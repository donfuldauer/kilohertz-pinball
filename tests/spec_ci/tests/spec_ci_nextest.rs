//! DECISIONS.md "CI — nextest and main-only slow-test tier (amends D40)", checked against
//! `.github/workflows/ci.yml`, `.config/nextest.toml`, docs/DEVELOPMENT.md and docs/DECISIONS.md.
//!
//! D40 as amended: the Linux `core-tests` and `gpu-tests` jobs run their tests with
//! cargo-nextest at an exact version; on pull requests `core-tests` uses the `pr` profile, which
//! leaves out a documented slow tier; pushes to main and workflow_dispatch run the full set
//! (default profile). Doctests stay on `cargo test --doc`. Cross jobs, coverage, replay-hash,
//! aarch64 and web-audio keep `cargo test` (checked in spec_ci_yml.rs and below).

use spec_ci::*;

/// The DECISIONS.md heading of this amendment.
const DECISION: &str = "## CI — nextest and main-only slow-test tier (amends D40)";
/// The GPU-free crate set of `core-tests` (R5).
const GPU_FREE: &str = "--workspace --exclude pin_render --exclude pin_audio --exclude pin_app";
/// The GPU crate set of `gpu-tests`.
const GPU_SET: &str = "-p pin_render --features gpu-tests -p pin_audio -p pin_app";

/// The documented slow tier: `(binary id, test)` (`None` = the whole binary). Must equal the
/// `slow` profile's `default-filter` and the complement of the `pr` profile's, entry for entry.
const SLOW_TIER: &[(&str, Option<&str>)] = &[
    ("pin_sim::drop_reset_escape", None),
    (
        "pin_tablegen::clearance_props",
        Some("spec_2_8_kp054_fine_index_matches_legacy_on_random_scenes"),
    ),
    ("pin_sim::spec_fix_2_9_bot_timing", None),
];

/// Cheap determinism / replay-hash / golden-digest guards and allocation guards that must stay
/// on pull requests (R3, R4): no slow-tier entry may name them.
const PR_GUARDS: [&str; 10] = [
    "pin_web::impl_replay",
    "pin_web::spec_web_hashes",
    "pin_physics::ball_seam_regress2",
    "pin_physics::ball_seam_bitident",
    "pin_physics::world_open_ends",
    "pin_sim::replay_format",
    "pin_sim::replay_determinism",
    "pin_sim::spec_kp067_nan_hash",
    "pin_sim::sim_alloc",
    "pin_sim::spec_2_5_alloc",
];

fn ci() -> Workflow {
    Workflow::load("ci.yml")
}

fn job(id: &str) -> Job {
    ci().job(id)
        .unwrap_or_else(|| panic!("ci.yml has no job `{id}`"))
}

fn read(rel: &str) -> String {
    let p = repo_root().join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("cannot read {}: {e}", p.display()))
}

fn nextest_toml() -> toml::Table {
    read(".config/nextest.toml")
        .parse()
        .expect(".config/nextest.toml is valid TOML")
}

fn profile<'a>(t: &'a toml::Table, name: &str) -> &'a toml::Table {
    t.get("profile")
        .and_then(|p| p.get(name))
        .and_then(toml::Value::as_table)
        .unwrap_or_else(|| panic!("nextest.toml has no [profile.{name}]"))
}

fn default_filter(t: &toml::Table, name: &str) -> String {
    profile(t, name)
        .get("default-filter")
        .and_then(toml::Value::as_str)
        .unwrap_or_else(|| panic!("[profile.{name}] has no string default-filter"))
        .to_owned()
}

/// The pinned version: workflow-level `NEXTEST_VERSION`, an exact `x.y.z`.
fn pinned_nextest() -> String {
    let text = workflow_text("ci.yml");
    let line = text
        .lines()
        .find(|l| l.starts_with("  NEXTEST_VERSION:"))
        .expect("ci.yml has a workflow-level NEXTEST_VERSION");
    let v = line
        .split_once(':')
        .map(|(_, v)| v.trim().trim_matches('"'))
        .unwrap_or("")
        .to_owned();
    let parts: Vec<&str> = v.split('.').collect();
    assert!(
        parts.len() == 3
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())),
        "NEXTEST_VERSION must be an exact x.y.z, got {v:?}"
    );
    v
}

fn slow_tier() -> Vec<SlowEntry> {
    let mut v: Vec<SlowEntry> = SLOW_TIER
        .iter()
        .map(|(b, t)| SlowEntry {
            binary_id: (*b).to_owned(),
            test: t.map(str::to_owned),
        })
        .collect();
    v.sort();
    v
}

/// D40 amendment: nextest is installed at the exact pin in both Linux test jobs, through the
/// same action, and the run fails unless `cargo nextest --version` is exactly that pin.
#[test]
fn nextest_is_installed_at_the_exact_pin_in_core_gpu_and_gpu_cross_tests() {
    let pin = pinned_nextest();
    for id in ["core-tests", "gpu-tests", "gpu-tests-cross"] {
        let steps = job(id).step_infos();
        let install: Vec<&StepInfo> = steps
            .iter()
            .filter(|s| s.uses.starts_with("taiki-e/install-action@"))
            .collect();
        assert_eq!(install.len(), 1, "{id}: one install-action step");
        let s = install[0];
        assert_eq!(s.uses, "taiki-e/install-action@v2", "{id}: action ref");
        assert_eq!(
            s.with,
            vec![(
                "tool".to_owned(),
                "nextest@${{ env.NEXTEST_VERSION }}".to_owned()
            )],
            "{id}: install exactly nextest@NEXTEST_VERSION"
        );
        let checks = steps
            .iter()
            .filter(|s| {
                s.run.contains("cargo nextest --version")
                    && s.run.contains("\"$nextest\" != \"$NEXTEST_VERSION\"")
                    && s.run.contains("exit 1")
            })
            .count();
        assert!(checks >= 1, "{id}: no exact nextest version check");
        let first_nextest = steps
            .iter()
            .position(|s| !cargo_lines(&s.run, "nextest").is_empty())
            .expect("a step runs cargo nextest");
        let install_at = steps
            .iter()
            .position(|s| s.uses.starts_with("taiki-e/install-action@"))
            .unwrap();
        assert!(install_at < first_nextest, "{id}: install before use");
    }
    let cfg = nextest_toml();
    let required = cfg
        .get("nextest-version")
        .and_then(|v| v.get("required"))
        .and_then(toml::Value::as_str)
        .expect("nextest.toml sets nextest-version.required");
    assert_eq!(required, pin, "nextest.toml nextest-version vs ci.yml pin");
    // No other job installs or runs nextest (cross, coverage, replay-hash, aarch64, web-audio).
    for j in ci().jobs() {
        if ["core-tests", "gpu-tests", "gpu-tests-cross"].contains(&j.id.as_str()) {
            continue;
        }
        assert!(
            cargo_lines(&j.script(), "nextest").is_empty()
                && !j
                    .uses()
                    .iter()
                    .any(|u| u.starts_with("taiki-e/install-action@v2")),
            "job `{}` must keep cargo test (nextest is for core-tests, gpu-tests and gpu-tests-cross)",
            j.id
        );
    }
}

/// The nextest test steps of a job: `(condition, normalised command)`.
fn nextest_runs(j: &Job) -> Vec<(Option<String>, String)> {
    j.step_infos()
        .into_iter()
        .flat_map(|s| {
            cargo_lines(&s.run, "nextest")
                .into_iter()
                .filter(|l| l.contains("nextest run"))
                .map(|l| (s.condition.clone(), l.to_owned()))
                .collect::<Vec<_>>()
        })
        .collect()
}

/// D40 amendment, deliverables 1 and 3: core-tests runs nextest over exactly the GPU-free set,
/// with `--profile pr` on pull_request and `--profile default` on every other event, never both.
#[test]
fn core_tests_selects_the_pr_profile_on_pull_requests_and_the_full_set_otherwise() {
    let j = job("core-tests");
    let runs = nextest_runs(&j);
    assert_eq!(runs.len(), 2, "two nextest runs (pr / full): {runs:?}");
    let want_pr = format!("cargo nextest run --profile pr {GPU_FREE}");
    let want_full = format!("cargo nextest run --profile default {GPU_FREE}");
    let pr = runs
        .iter()
        .find(|(_, l)| *l == want_pr)
        .unwrap_or_else(|| panic!("no `{want_pr}`: {runs:?}"));
    let full = runs
        .iter()
        .find(|(_, l)| *l == want_full)
        .unwrap_or_else(|| panic!("no `{want_full}`: {runs:?}"));
    assert_eq!(
        pr.0.as_deref(),
        Some("github.event_name == 'pull_request'"),
        "the pr profile runs on pull_request only"
    );
    assert_eq!(
        full.0.as_deref(),
        Some("github.event_name != 'pull_request'"),
        "the full set runs on push and workflow_dispatch"
    );
    for event in ["pull_request", "push", "workflow_dispatch"] {
        let ran: Vec<&String> = runs
            .iter()
            .filter(|(c, _)| step_runs_for(c.as_deref(), event, "Linux").unwrap())
            .map(|(_, l)| l)
            .collect();
        assert_eq!(
            ran.len(),
            1,
            "{event}: exactly one nextest run, got {ran:?}"
        );
        let want = if event == "pull_request" {
            &want_pr
        } else {
            &want_full
        };
        assert_eq!(ran[0], want, "{event}");
    }
    // The profile is chosen only by those flags: nothing sets NEXTEST_PROFILE. No PROPTEST_CASES
    // anywhere in ci.yml: it would override every property test's cases (proptest 1.12 applies it
    // on top of explicit configs), and main must keep full cases (DECISIONS entry above).
    let text = workflow_text("ci.yml");
    assert!(
        !text.contains("NEXTEST_PROFILE"),
        "NEXTEST_PROFILE must not be set"
    );
    assert!(
        !text.contains("PROPTEST_CASES"),
        "PROPTEST_CASES must not be set in ci.yml (main keeps full proptest cases)"
    );
}

/// D40 amendment, deliverable 6: on a pull_request every step of core-tests and gpu-tests that
/// runs tests is `cargo nextest run` or `cargo test --doc`, except the standalone packages outside
/// the workspace (tests/spec_ci, third_party/lua-src) that keep `cargo test --manifest-path`.
/// On push and workflow_dispatch the nextest runs use the default (full) profile.
#[test]
fn every_linux_test_step_is_nextest_or_doc_and_main_runs_the_full_profile() {
    for id in ["core-tests", "gpu-tests"] {
        let j = job(id);
        for event in ["pull_request", "push", "workflow_dispatch"] {
            let mut nextest_seen = 0;
            for s in j.step_infos() {
                let runs = step_runs_for(s.condition.as_deref(), event, "Linux")
                    .unwrap_or_else(|e| panic!("{id} step `{}`: {e}", s.name));
                if !runs {
                    continue;
                }
                for l in cargo_lines(&s.run, "test") {
                    let toks: Vec<&str> = l.split_whitespace().collect();
                    assert!(
                        toks.contains(&"--doc") || toks.contains(&"--manifest-path"),
                        "{id} ({event}): `{l}` must be nextest or `cargo test --doc`"
                    );
                    assert!(
                        !toks.contains(&"--workspace") || toks.contains(&"--doc"),
                        "{id} ({event}): workspace tests run under nextest: {l}"
                    );
                }
                for l in cargo_lines(&s.run, "nextest") {
                    if !l.contains("nextest run") {
                        continue;
                    }
                    nextest_seen += 1;
                    let profile = l
                        .split_once("--profile ")
                        .and_then(|(_, r)| r.split_whitespace().next())
                        .unwrap_or_else(|| panic!("{id}: name the profile explicitly: {l}"));
                    let want = if id == "core-tests" && event == "pull_request" {
                        "pr"
                    } else {
                        "default"
                    };
                    assert_eq!(profile, want, "{id} ({event}): {l}");
                    // Only the exhaustive, separately checked GPU matrix may partition.
                    let l = if id == "gpu-tests" {
                        l.strip_suffix(" --partition hash:${{ matrix.shard }}")
                            .expect("Linux GPU run must use the complete matrix")
                    } else {
                        l
                    };
                    for banned in [
                        "-E",
                        "--filterset",
                        "--filter-expr",
                        "--ignore-default-filter",
                        "--run-ignored",
                        "--retries",
                        "--partition",
                        "--",
                    ] {
                        assert!(
                            !l.split_whitespace().any(|t| t == banned),
                            "{id}: `{banned}` would change the tested set: {l}"
                        );
                    }
                }
            }
            assert_eq!(nextest_seen, 1, "{id} ({event}): one nextest run");
        }
    }
}

/// D40 amendment, deliverable 1: the doctests of the GPU-free set keep running on every event,
/// GPU-free (R5): no GPU crate, no GPU feature, `SDL_VIDEO_DRIVER=dummy` for the job.
#[test]
fn core_tests_keeps_a_gpu_free_doctest_step_on_every_event() {
    let j = job("core-tests");
    let doc: Vec<StepInfo> = j
        .step_infos()
        .into_iter()
        .filter(|s| {
            cargo_lines(&s.run, "test")
                .iter()
                .any(|l| l.split_whitespace().any(|t| t == "--doc"))
        })
        .collect();
    assert_eq!(doc.len(), 1, "one doctest step");
    assert_eq!(doc[0].condition, None, "doctests run on every event");
    assert_eq!(doc[0].run, format!("cargo test --doc {GPU_FREE}"));
    let text = workflow_text("ci.yml");
    let core =
        &text[text.find("\n  core-tests:").unwrap()..text.find("\n  core-tests-cross:").unwrap()];
    assert!(core.contains("\n      SDL_VIDEO_DRIVER: dummy\n"));
}

/// Every Linux test belongs to exactly one hash partition. A missing,
/// duplicated or incompatible runner must never give a passing rollup.
fn complete_lavapipe_matrix(text: &str) -> bool {
    let docs = yaml_rust2::YamlLoader::load_from_str(text).unwrap();
    let strategy = &docs[0]["jobs"]["gpu-tests"]["strategy"];
    let matrix = &strategy["matrix"];
    if strategy["fail-fast"].as_bool() != Some(false) || matrix.as_hash().unwrap().len() != 1 {
        return false;
    }
    let mut shards = Vec::new();
    for leg in matrix["include"].as_vec().unwrap() {
        if leg["os"].as_str() != Some("ubuntu-latest")
            || leg["target"].as_str() != Some("x86_64-unknown-linux-gnu")
            || leg["adapter"].as_str() != Some("lavapipe")
            || leg["wgpu_backend"].as_str() != Some("vulkan")
        {
            return false;
        }
        shards.push(leg["shard"].as_str().unwrap_or_default());
    }
    shards.sort_unstable();
    shards == ["1/3", "2/3", "3/3"]
}

#[test]
fn linux_gpu_hash_partitions_cover_the_full_set_exactly_once() {
    let ci = workflow_text("ci.yml");
    assert!(complete_lavapipe_matrix(&ci));
    let (head, tail) = ci.split_once("\n  gpu-tests-cross:").unwrap();
    for invalid in ["1/3", "2/4", "", "2/3 --skip x"] {
        let mutation = head.replacen(r#"shard: "2/3""#, &format!(r#"shard: "{invalid}""#), 1);
        assert!(!complete_lavapipe_matrix(&format!(
            "{mutation}\n  gpu-tests-cross:{tail}"
        )));
    }
}

#[test]
fn linux_gpu_trace_uses_the_single_partitioned_run() {
    let gpu = job("gpu-tests");
    let steps = gpu.raw_run_scripts();
    let run = steps
        .iter()
        .position(|s| s.contains("xvfb-run -a cargo nextest run"))
        .unwrap();
    let (before, _) = steps[run].split_once("xvfb-run -a").unwrap();
    assert!(before.contains(r#"export BAT_TRACE="$RUNNER_TEMP/single-stroke.tsv""#));
    assert!(before.contains(r#"test ! -e "$BAT_TRACE""#));
    let check = &steps[run + 1];
    assert!(check.contains(r#"Path(os.environ["RUNNER_TEMP"]) / "single-stroke.tsv""#));
    assert!(check.contains(r#"runpy.run_path("scripts/real_shots/compare.py")["read_sim"]"#));
    assert!(check.contains("list(range(161))"));
    assert!(check.contains("complex(195, 240)"));
    assert!(check.contains("trace{shard}={status}"));
    assert_eq!(
        gpu.step_env("trace{shard}", "PARTITION").as_deref(),
        Some("${{ matrix.shard }}")
    );
    let ci = workflow_text("ci.yml");
    for key in ["trace1", "trace2", "trace3"] {
        assert!(ci.contains(&format!("{key}: ${{{{ steps.trace.outputs.{key} }}}}")));
    }
    assert!(job("changes").script().contains("scripts/real_shots/*"));
}

/// D40 amendment, deliverable 1: gpu-tests (lavapipe) runs nextest under Xvfb over the same
/// packages and feature, with `PIN_REQUIRE_GPU=1` and `WGPU_BACKEND` from the matrix (vulkan).
#[test]
fn gpu_tests_runs_nextest_under_xvfb_with_the_gpu_set() {
    let j = job("gpu-tests");
    let runs = nextest_runs(&j);
    assert_eq!(runs.len(), 1, "{runs:?}");
    let (cond, line) = &runs[0];
    assert_eq!(cond.as_deref(), Some("runner.os == 'Linux'"));
    assert_eq!(
        line,
        &format!(
            "xvfb-run -a cargo nextest run --profile default {GPU_SET} --partition hash:${{{{ matrix.shard }}}}"
        )
    );
    let text = workflow_text("ci.yml");
    let gpu =
        &text[text.find("\n  gpu-tests:").unwrap()..text.find("\n  gpu-tests-cross:").unwrap()];
    for want in [
        "      WGPU_BACKEND: ${{ matrix.wgpu_backend }}\n",
        "      PIN_REQUIRE_GPU: \"1\"\n",
        "            wgpu_backend: vulkan\n",
        "mesa-vulkan-drivers",
        "xvfb",
    ] {
        assert!(gpu.contains(want), "gpu-tests lost `{want}`");
    }
}

/// DECISIONS.md "CI — GPU cross-OS leg moves to nextest": `gpu-tests-cross` (Windows WARP, macOS
/// Metal) builds with `nextest run --no-run` and runs the GPU crates under nextest's default
/// profile, bounded by the same budget steps, with no `cargo test` and no doctest step.
#[test]
fn gpu_cross_runs_gpu_crates_under_nextest() {
    let j = job("gpu-tests-cross");
    let steps = j.step_infos();
    // (i) install step and exact version check.
    assert_eq!(
        steps
            .iter()
            .filter(|s| s.uses == "taiki-e/install-action@v2"
                && s.with
                    == [(
                        "tool".to_owned(),
                        "nextest@${{ env.NEXTEST_VERSION }}".to_owned()
                    )])
            .count(),
        1,
        "one nextest install step"
    );
    assert!(
        steps
            .iter()
            .any(|s| s.run.contains("cargo nextest --version")
                && s.run.contains("\"$nextest\" != \"$NEXTEST_VERSION\"")
                && s.run.contains(
                    "::error::cargo-nextest $nextest, expected exactly $NEXTEST_VERSION"
                )),
        "exact nextest version check"
    );
    // (ii) build and test commands; no cargo test at all.
    let build = format!("cargo nextest run --no-run {GPU_SET}");
    let test = format!(
        "cargo nextest run --profile default {GPU_SET} --partition hash:${{{{ matrix.shard }}}}"
    );
    let at = |cmd: &str| {
        let hits: Vec<usize> = steps
            .iter()
            .enumerate()
            .filter(|(_, s)| s.run.trim() == cmd)
            .map(|(i, _)| i)
            .collect();
        assert_eq!(hits.len(), 1, "exactly one step runs `{cmd}`");
        hits[0]
    };
    let (b, t) = (at(&build), at(&test));
    assert!(b < t, "build before test");
    let script = j.script();
    assert!(
        cargo_lines(&script, "test").is_empty(),
        "gpu-tests-cross has no `cargo test` line"
    );
    // (iii) conditions and budget-computed timeouts.
    let docs = yaml_rust2::YamlLoader::load_from_str(&workflow_text("ci.yml")).unwrap();
    let raw = &docs[0]["jobs"]["gpu-tests-cross"]["steps"];
    for (i, budget) in [(b, "build_budget"), (t, "budget")] {
        assert_eq!(steps[i].condition.as_deref(), Some("runner.os != 'Linux'"));
        assert_eq!(
            raw[i]["timeout-minutes"].as_str(),
            Some(format!("${{{{ fromJSON(steps.{budget}.outputs.minutes) }}}}").as_str())
        );
    }
    // (iv) no doctest step.
    assert!(
        cargo_lines(&script, "test")
            .iter()
            .all(|l| !l.contains("--doc")),
        "no `cargo test --doc` in gpu-tests-cross"
    );
    // (v) the Linux-only gpu-tests job has no dead non-Linux step.
    for s in job("gpu-tests").step_infos() {
        assert_ne!(
            s.condition.as_deref(),
            Some("runner.os != 'Linux'"),
            "gpu-tests step `{}` can never run (Linux-only matrix)",
            s.name
        );
    }
}

/// D40 amendment, deliverable 3: the slow tier lives in one reviewed list. `pr` is exactly
/// `not (<slow tier>)`, the `slow` profile selects exactly the slow tier, the default profile has
/// no filter (the full set), and the list is the one documented here and in DECISIONS.md.
#[test]
fn pr_profile_excludes_exactly_the_documented_slow_tier() {
    let cfg = nextest_toml();
    assert!(
        profile(&cfg, "default").get("default-filter").is_none(),
        "the default profile must run every test"
    );
    let pr = slow_tier_entries(&default_filter(&cfg, "pr")).expect("pr default-filter");
    let mut sorted = pr.clone();
    sorted.sort();
    assert_eq!(
        sorted,
        slow_tier(),
        "pr profile vs the documented slow tier"
    );
    let mut dedup = sorted.clone();
    dedup.dedup();
    assert_eq!(dedup.len(), sorted.len(), "duplicate slow-tier entries");
    assert!(!pr.is_empty(), "the slow tier is not empty");
    // The `slow` profile (local runs of the slow tier) selects exactly the same entries.
    let slow_filter = default_filter(&cfg, "slow");
    let mut slow = slow_tier_entries(&format!("not ({slow_filter})")).expect("slow filter");
    slow.sort();
    assert_eq!(slow, slow_tier(), "slow profile vs pr profile");
    for p in ["pr", "slow"] {
        let inherits = profile(&cfg, p)
            .get("inherits")
            .and_then(toml::Value::as_str);
        assert_eq!(inherits, Some("default"), "[profile.{p}] inherits default");
        for key in ["retries", "fail-fast", "test-threads", "overrides"] {
            assert!(
                profile(&cfg, p).get(key).is_none(),
                "[profile.{p}] must not override `{key}`"
            );
        }
    }
}

/// D40 amendment: the cheap replay-hash, determinism, golden-digest and allocation guards stay on
/// pull requests (R3, R4): the slow tier names none of them.
#[test]
fn replay_hash_and_determinism_guards_stay_on_pull_requests() {
    let cfg = nextest_toml();
    let filter = default_filter(&cfg, "pr");
    for g in PR_GUARDS {
        assert!(
            !slow_tier().iter().any(|e| e.binary_id == g),
            "{g} is a PR guard"
        );
        let bin = g.split_once("::").unwrap().1;
        assert!(!filter.contains(bin), "pr filter mentions guard {g}");
    }
}

/// D40 amendment: every slow-tier entry still names a real test, so a rename fails here loudly
/// instead of moving a test silently back to (or out of) the PR set. Each integration binary is
/// `crates/<pkg>/tests/<bin>.rs`, each named test is a `fn` in it, and each entry has a comment
/// in nextest.toml (crate, measured time, why it is not an essential PR guard).
#[test]
fn every_slow_tier_entry_names_an_existing_test_and_is_commented() {
    let text = read(".config/nextest.toml");
    let comments: Vec<&str> = text
        .lines()
        .filter(|l| l.trim_start().starts_with('#'))
        .collect();
    for e in slow_tier() {
        let (pkg, bin) = e
            .binary_id
            .split_once("::")
            .unwrap_or_else(|| panic!("{}: an integration test binary id", e.binary_id));
        let src = read(&format!("crates/{pkg}/tests/{bin}.rs"));
        if let Some(t) = &e.test {
            let leaf = t.rsplit("::").next().unwrap();
            assert!(
                src.contains(&format!("fn {leaf}(")),
                "{}: no `fn {leaf}(` in crates/{pkg}/tests/{bin}.rs",
                e.binary_id
            );
        } else {
            assert!(
                src.contains("#[test]") || src.contains("proptest!"),
                "crates/{pkg}/tests/{bin}.rs has no tests"
            );
        }
        let what = e.test.clone().unwrap_or_else(|| bin.to_owned());
        assert!(
            comments
                .iter()
                .any(|c| c.contains(&what) && c.contains(pkg) && c.contains(" s")),
            "nextest.toml needs a comment for {what} ({pkg}) with its measured time"
        );
    }
}

/// D40 amendment, deliverable 2: the tests that must not overlap are serialised in nextest test
/// groups with `max-threads = 1`: the GPU/window tests and pin_web's shared bundle cache.
#[test]
fn serial_test_groups_exist_and_are_used() {
    let cfg = nextest_toml();
    let groups = cfg
        .get("test-groups")
        .and_then(toml::Value::as_table)
        .expect("[test-groups]");
    for g in ["gpu-serial", "pin-web-bundle-cache"] {
        let max = groups
            .get(g)
            .and_then(|v| v.get("max-threads"))
            .and_then(toml::Value::as_integer);
        assert_eq!(max, Some(1), "test group {g} must have max-threads = 1");
    }
    let overrides = profile(&cfg, "default")
        .get("overrides")
        .and_then(toml::Value::as_array)
        .expect("[[profile.default.overrides]]");
    let filter_of = |g: &str| -> String {
        overrides
            .iter()
            .filter(|o| o.get("test-group").and_then(toml::Value::as_str) == Some(g))
            .filter_map(|o| o.get("filter").and_then(toml::Value::as_str))
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let gpu = filter_of("gpu-serial");
    let gpu_compact: String = gpu.split_whitespace().collect();
    for want in [
        "package(pin_render)",
        "(binary_id(=pin_app)&test(/::gpu::/))",
        "(package(pin_app)&binary(/gpu|window|render|present/))",
    ] {
        assert!(
            gpu_compact.contains(want),
            "gpu-serial must contain `{want}`: {gpu}"
        );
    }
    // Every pin_app test binary that opens an adapter or an SDL window is in gpu-serial, by name
    // (`gpu|window|render|present`) or listed; a new one that is neither fails here.
    let listed: Vec<String> = gpu_compact
        .split("binary_id(=pin_app::")
        .skip(1)
        .filter_map(|r| r.split_once(')').map(|(n, _)| n.to_owned()))
        .collect();
    let dir = repo_root().join("crates/pin_app/tests");
    let mut names: Vec<String> = std::fs::read_dir(&dir)
        .expect("crates/pin_app/tests")
        .filter_map(|e| {
            let p = e.ok()?.path();
            (p.extension()? == "rs").then(|| p.file_stem()?.to_str().map(str::to_owned))?
        })
        .collect();
    names.sort();
    for n in &listed {
        assert!(
            names.contains(n),
            "gpu-serial lists pin_app::{n}, which has no crates/pin_app/tests/{n}.rs"
        );
    }
    let mut touched = 0;
    for n in &names {
        let src = std::fs::read_to_string(dir.join(format!("{n}.rs"))).unwrap();
        let opens_gpu_or_window = [
            "context_for_tests",
            "GpuContext",
            "request_adapter",
            "PIN_REQUIRE_GPU",
            ".video()",
            "sdl3::init",
        ]
        .iter()
        .any(|m| src.contains(m));
        if !opens_gpu_or_window {
            continue;
        }
        touched += 1;
        let by_name = ["gpu", "window", "render", "present"]
            .iter()
            .any(|w| n.contains(w));
        assert!(
            by_name || listed.contains(n),
            "pin_app::{n} opens an adapter or a window but is not in gpu-serial"
        );
    }
    assert!(
        touched >= 10,
        "the GPU/window scan found only {touched} binaries"
    );
    let web = filter_of("pin-web-bundle-cache");
    for bin in [
        "spec_web_alloc",
        "spec_web_hashes",
        "spec_web_loader",
        "spec_web_node",
    ] {
        assert!(
            web.contains(&format!("binary_id(=pin_web::{bin})")),
            "pin-web-bundle-cache must cover {bin}: {web}"
        );
    }
    for o in overrides {
        assert!(
            o.get("retries").is_none(),
            "no override may add retries (R3): {o:?}"
        );
    }
    let d = profile(&cfg, "default");
    assert_eq!(d.get("retries").and_then(toml::Value::as_integer), Some(0));
    assert_eq!(
        d.get("fail-fast").and_then(toml::Value::as_bool),
        Some(false)
    );
    let slow = d.get("slow-timeout");
    assert!(
        slow.is_none_or(|s| s.get("terminate-after").is_none()),
        "slow-timeout reports only; it must not kill tests on wall-clock time (R6)"
    );
}

/// DECISIONS.md "CI — nextest list wrapper removed": `pin_testmain` prints libtest's exact terse
/// list, so nextest.toml has no experimental `wrapper-scripts`, no `scripts` table and no
/// list-wrapper / run-wrapper key under any profile.
#[test]
fn nextest_toml_has_no_list_wrapper() {
    const MSG: &str = "the list wrapper was removed once pin_testmain printed libtest's exact terse list; see DECISIONS.md \"CI — nextest list wrapper removed\"";
    fn walk(path: &str, v: &toml::Value, bad: &mut Vec<String>) {
        if let Some(t) = v.as_table() {
            for (k, child) in t {
                let here = format!("{path}.{k}");
                if k == "list-wrapper" || k == "run-wrapper" {
                    bad.push(here.clone());
                }
                walk(&here, child, bad);
            }
        } else if let Some(a) = v.as_array() {
            for (i, child) in a.iter().enumerate() {
                walk(&format!("{path}[{i}]"), child, bad);
            }
        }
    }
    let t = nextest_toml();
    let experimental = t
        .get("experimental")
        .map(|e| e.to_string())
        .unwrap_or_default();
    assert!(!experimental.contains("wrapper-scripts"), "{MSG}");
    assert!(t.get("scripts").is_none(), "{MSG}");
    let mut bad = Vec::new();
    walk("", &toml::Value::Table(t.clone()), &mut bad);
    assert!(bad.is_empty(), "wrapper keys {bad:?}: {MSG}");
}

/// D40 amendment, deliverable 4: the docs. The ci.yml header names nextest, the pr profile and
/// the DECISIONS entry; DECISIONS.md has the entry with the red-main rule, the slow tier and
/// the pin; DEVELOPMENT.md documents the local commands and the install.
#[test]
fn docs_record_the_amendment() {
    let pin = pinned_nextest();
    let ci = workflow_text("ci.yml");
    let header: String = ci
        .lines()
        .take_while(|l| !l.starts_with("on:"))
        .collect::<Vec<_>>()
        .join("\n");
    for want in [
        "nextest",
        "`pr` profile",
        "slow tier",
        "CI — nextest and main-only slow-test tier (amends D40)",
        "cargo test --doc",
        "red main stops merges",
    ] {
        assert!(header.contains(want), "ci.yml header lacks `{want}`");
    }
    let decisions = read("docs/DECISIONS.md");
    let at = decisions
        .find(&format!("\n{DECISION}\n"))
        .expect("DECISIONS.md has the amendment entry");
    let entry = &decisions[at + 1..];
    let entry = &entry[..entry[3..].find("\n## ").map_or(entry.len(), |n| n + 3)];
    for want in [
        "**Decision",
        "**Rationale",
        "**Alternatives",
        "red `main`",
        "PROCESS.md P6",
        pin.as_str(),
        "PROPTEST_CASES",
        "doctest",
        "default-filter",
        "test-group",
    ] {
        assert!(entry.contains(want), "DECISIONS entry lacks `{want}`");
    }
    for e in slow_tier() {
        let what = e.test.clone().unwrap_or_else(|| e.binary_id.clone());
        let leaf = what.rsplit("::").next().unwrap();
        assert!(entry.contains(leaf), "DECISIONS entry does not list {what}");
    }
    let dev = read("docs/DEVELOPMENT.md");
    for want in [
        format!("cargo install cargo-nextest --locked --version {pin}"),
        format!("cargo nextest run --profile pr {GPU_FREE}"),
        format!("cargo nextest run --profile slow {GPU_FREE}"),
        format!("cargo test --doc {GPU_FREE}"),
        "CI — nextest and main-only slow-test tier (amends D40)".to_owned(),
    ] {
        assert!(dev.contains(&want), "DEVELOPMENT.md lacks `{want}`");
    }
}

/// The condition evaluator the step tests rely on: known forms, and a loud error otherwise.
#[test]
fn step_condition_evaluator() {
    assert_eq!(step_runs_for(None, "pull_request", "Linux"), Ok(true));
    let pr = Some("github.event_name == 'pull_request'");
    let not_pr = Some("${{ github.event_name != 'pull_request' }}");
    assert_eq!(step_runs_for(pr, "pull_request", "Linux"), Ok(true));
    assert_eq!(step_runs_for(pr, "push", "Linux"), Ok(false));
    assert_eq!(step_runs_for(not_pr, "push", "Linux"), Ok(true));
    assert_eq!(step_runs_for(not_pr, "pull_request", "Linux"), Ok(false));
    let lin = Some("runner.os == 'Linux' && always()");
    assert_eq!(step_runs_for(lin, "push", "Linux"), Ok(true));
    assert_eq!(step_runs_for(lin, "push", "Windows"), Ok(false));
    for bad in [
        "a || b",
        "github.ref == 'refs/heads/main'",
        "contains(github.event_name, 'pull')",
        "runner.os == Linux",
        "",
    ] {
        assert!(step_runs_for(Some(bad), "push", "Linux").is_err(), "{bad}");
    }
}

/// The slow-tier parser accepts only the documented shape (so the filter cannot exclude more
/// than its entries) and never panics.
#[test]
fn slow_tier_parser_accepts_only_the_documented_shape() {
    let ok = "not (\n binary_id(=a::b)\n | (binary_id(=c::d) & test(=m::t))\n)";
    assert_eq!(
        slow_tier_entries(ok),
        Ok(vec![
            SlowEntry {
                binary_id: "a::b".into(),
                test: None
            },
            SlowEntry {
                binary_id: "c::d".into(),
                test: Some("m::t".into())
            },
        ])
    );
    for bad in [
        "binary_id(=a::b)",
        "not (binary_id(a::b))",
        "not (binary_id(=a::b) + binary_id(=c::d))",
        "not (binary_id(=a::b) - test(=x))",
        "not (binary_id(=a::b) | package(c))",
        "not (binary_id(=a::b) or binary_id(=c::d))",
        "not (binary_id(=a::*))",
        "not (test(/slow/))",
        "not ()",
        "nothing (binary_id(=a::b))",
    ] {
        assert!(slow_tier_entries(bad).is_err(), "{bad}");
    }
}

mod props {
    use proptest::prelude::*;
    use spec_ci::{slow_tier_entries, step_runs_for};

    proptest! {
        #![proptest_config(ProptestConfig { cases: 256, ..ProptestConfig::default() })]

        /// Parsers survive arbitrary input (R11 style): an `Err`, never a panic.
        #[test]
        fn parsers_never_panic(s in "\\PC{0,80}") {
            let _ = slow_tier_entries(&s);
            let _ = step_runs_for(Some(&s), "push", "Linux");
        }

        /// Every accepted filter round-trips: rebuilding it from its entries parses the same.
        #[test]
        fn accepted_filters_round_trip(
            entries in proptest::collection::vec(
                ("[a-z][a-z_]{0,8}::[a-z][a-z0-9_]{0,10}", proptest::option::of("[a-z][a-z_:]{0,10}[a-z]")),
                1..6,
            )
        ) {
            let parts: Vec<String> = entries
                .iter()
                .map(|(b, t)| match t {
                    Some(t) => format!("(binary_id(={b}) & test(={t}))"),
                    None => format!("binary_id(={b})"),
                })
                .collect();
            let filter = format!("not (\n  {}\n)", parts.join("\n  | "));
            let got = slow_tier_entries(&filter);
            let ok_names = entries.iter().all(|(_, t)| t.as_deref().is_none_or(|t| !t.contains(":::") && !t.ends_with(':')));
            if ok_names {
                let got = got.expect("accepted");
                prop_assert_eq!(got.len(), entries.len());
                for (g, (b, t)) in got.iter().zip(&entries) {
                    prop_assert_eq!(&g.binary_id, b);
                    prop_assert_eq!(&g.test, t);
                }
            }
        }
    }
}
