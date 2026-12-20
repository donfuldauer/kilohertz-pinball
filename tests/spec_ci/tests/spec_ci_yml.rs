//! Subphase 1.2 brief, checked against `.github/workflows/ci.yml`.

use spec_ci::*;

const CORE: [&str; 7] = [
    "pin_core",
    "pin_physics",
    "pin_input",
    "pin_script",
    "pin_assets",
    "pin_tablegen",
    "pin_sim",
];
const GPU: [&str; 3] = ["pin_render", "pin_audio", "pin_app"];
const REQUIRED_JOBS: [&str; 5] = ["core-tests", "gpu-tests", "clippy", "fmt", "replay-hash"];

fn ci() -> Workflow {
    Workflow::load("ci.yml")
}

fn job(id: &str) -> Job {
    ci().job(id)
        .unwrap_or_else(|| panic!("ci.yml has no job `{id}`"))
}

/// Jobs that are split into a Linux job (`<id>`, PR and push) and a cross-OS job
/// (`<id>-cross`, Windows and macOS, never on pull requests).
const SPLIT_JOBS: [&str; 4] = ["core-tests", "gpu-tests", "clippy", "replay-hash"];

/// The Linux job and the cross-OS job of a split family.
fn family(id: &str) -> [Job; 2] {
    [job(id), job(&format!("{id}-cross"))]
}

/// Whether a job-level `if:` excludes pull requests.
fn skips_pull_requests(j: &Job) -> bool {
    j.condition()
        .is_some_and(|c| c.contains("github.event_name != 'pull_request'"))
}

#[test]
fn parses_as_a_single_workflow_document() {
    ci();
}

#[test]
fn has_no_tabs_and_ends_with_newline() {
    let text = workflow_text("ci.yml");
    assert!(!text.contains('\t'), "tabs are invalid YAML indentation");
    assert!(text.ends_with('\n'));
}

#[test]
fn triggers_on_push_and_only_known_events() {
    let t = ci().triggers();
    assert!(t.iter().any(|e| e == "push"), "push trigger missing: {t:?}");
    assert!(t.iter().any(|e| e == "pull_request"), "{t:?}");
    assert!(t.iter().any(|e| e == "workflow_dispatch"), "{t:?}");
    for e in &t {
        assert!(
            [
                "push",
                "pull_request",
                "workflow_dispatch",
                "merge_group",
                "schedule"
            ]
            .contains(&e.as_str()),
            "unexpected trigger {e}"
        );
    }
}

#[test]
fn push_runs_only_for_main() {
    // The full CI runs on pushes to main; PR branches are covered by pull_request.
    assert_eq!(
        ci().trigger_branches("push"),
        Some(vec!["main".to_owned()]),
        "push must be limited to `branches: [main]`"
    );
}

#[test]
fn required_jobs_exist() {
    let ids: Vec<String> = ci().jobs().into_iter().map(|j| j.id).collect();
    for want in REQUIRED_JOBS {
        assert!(
            ids.iter().any(|i| i == want),
            "job `{want}` missing; have {ids:?}"
        );
    }
    for id in SPLIT_JOBS {
        let cross = format!("{id}-cross");
        assert!(ids.contains(&cross), "job `{cross}` missing; have {ids:?}");
    }
    for want in ["changes", "coverage", "dof-bridge", "gate-a1"] {
        assert!(ids.iter().any(|i| i == want), "job `{want}` missing");
    }
}

#[test]
fn build_and_test_jobs_cover_all_three_platforms() {
    for id in SPLIT_JOBS {
        let [lin, cross] = family(id);
        for os in Os::ALL {
            assert!(
                lin.covers(os) || cross.covers(os),
                "{id} does not run on {os:?} (Linux job {:?}, cross job {:?})",
                lin.runner_labels(),
                cross.runner_labels()
            );
        }
        // The split itself: Linux job is Linux only, the cross job is Windows + macOS only.
        assert!(lin.covers(Os::Linux), "{id} must run on Linux");
        assert!(
            !lin.covers(Os::Windows) && !lin.covers(Os::Macos),
            "{id}: the Linux job must not run on Windows or macOS"
        );
        assert!(
            cross.covers(Os::Windows) && cross.covers(Os::Macos) && !cross.covers(Os::Linux),
            "{id}-cross must run on Windows and macOS only"
        );
    }
}

#[test]
fn pull_requests_run_only_the_linux_set() {
    // Every Windows/macOS job and coverage is skipped on pull_request (job-level `if`,
    // so a skipped job reports success), and no Linux job of the split families is.
    for id in SPLIT_JOBS {
        let [lin, cross] = family(id);
        assert!(
            skips_pull_requests(&cross),
            "{id}-cross must skip pull requests: {:?}",
            cross.condition()
        );
        assert!(
            !skips_pull_requests(&lin),
            "{id} (Linux) must run on pull requests: {:?}",
            lin.condition()
        );
    }
    assert!(
        !skips_pull_requests(&job("fmt")),
        "fmt must run on pull requests"
    );
    assert!(
        skips_pull_requests(&job("coverage")),
        "coverage must skip pull requests"
    );
    // Any other job on a non-Linux runner (dof-bridge, path-gated) is exempt from the blanket rule.
    for j in ci().jobs() {
        if (j.covers(Os::Windows) || j.covers(Os::Macos)) && j.id != "dof-bridge" {
            assert!(
                skips_pull_requests(&j),
                "job `{}` runs on Windows/macOS but is not skipped on pull requests",
                j.id
            );
        }
    }
    // A guard that could run a job after an upstream failure would defeat the split.
    // The one exception is the `pr-checks` aggregator, which must run after any failure.
    for j in ci().jobs().into_iter().filter(|j| j.id != "pr-checks") {
        if let Some(c) = j.condition() {
            assert!(!c.contains("always()"), "job `{}`: {c}", j.id);
        }
    }
}

#[test]
fn path_gated_jobs_follow_the_changes_outputs() {
    let gpu = job("gpu-tests").condition().unwrap_or_default();
    assert!(
        gpu.contains("needs.changes.outputs.code == 'true'")
            && gpu.contains("needs.changes.outputs.gpu == 'true'"),
        "gpu-tests (lavapipe) must be gated on the gpu output: {gpu}"
    );
    let dof = job("dof-bridge").condition().unwrap_or_default();
    assert!(
        dof.contains("needs.changes.outputs.dof == 'true'"),
        "dof-bridge must be gated on the dof output: {dof}"
    );
    let text = job_text("changes");
    for path in [
        "crates/pin_render/",
        "crates/pin_app/",
        "*.wgsl",
        "tools/dof_bridge/",
    ] {
        assert!(text.contains(path), "changes job does not look at {path}");
    }
    // Fail closed: gpu and dof start true and are only cleared for a PR with a file list.
    assert!(
        text.contains("gpu=true\n          dof=true"),
        "gpu and dof must default to true (fail closed)"
    );
    assert!(
        text.contains("git diff -z --name-only --no-renames") && text.contains("read -r -d ''"),
        "changes step must read NUL-separated paths (git diff -z) so quoted paths cannot miss globs"
    );
    assert!(
        text.contains("case \"$f\" in\n                  *.md | .coderabbit.yaml) ;;\n"),
        "docs-only skip must stay, with no documentation file listed as code before it"
    );
}

#[test]
fn macos_runner_is_apple_silicon() {
    for id in [
        "core-tests-cross",
        "gpu-tests-cross",
        "clippy-cross",
        "replay-hash-cross",
    ] {
        let labels = job(id).runner_labels();
        let mac: Vec<_> = labels
            .iter()
            .filter(|l| runner_os(l) == Some(Os::Macos))
            .collect();
        assert!(
            mac.iter().any(|l| is_arm64_macos_label(l)),
            "{id}: no aarch64-apple-darwin runner among {mac:?}"
        );
    }
}

/// Keep every exceptional budget tied to the exact job that requires it: 60 minutes for
/// `gpu-tests-cross`, `core-tests-cross` and `gpu-tests`, 135 for manual `gate-a1`, 45 for the
/// rest. #565 CI timing evidence: Windows core-tests was cancelled at 46.2/46.3 min and Linux
/// gpu-tests hit 45.2 min. Gate A1 runs three complete soaks and must remain manual.
#[test]
fn every_job_has_a_bounded_timeout_and_only_manual_a1_gets_135_minutes() {
    for j in ci().jobs() {
        let t = j
            .timeout_minutes()
            .unwrap_or_else(|| panic!("job `{}` lacks integer timeout-minutes", j.id));
        let max = match j.id.as_str() {
            "gpu-tests-cross" | "core-tests-cross" | "gpu-tests" => 60,
            "gate-a1" => {
                assert_eq!(
                    j.condition().as_deref(),
                    Some("github.event_name == 'workflow_dispatch'")
                );
                assert_eq!(t, 135, "manual Gate A1 must budget all three full soaks");
                135
            }
            _ => 45,
        };
        assert!(
            (1..=max).contains(&t),
            "job `{}` timeout-minutes = {t} (cap {max})",
            j.id
        );
    }
}

#[test]
fn every_job_has_a_runner_and_steps() {
    for j in ci().jobs() {
        assert!(
            !j.runner_labels().is_empty(),
            "job `{}` names no hosted runner",
            j.id
        );
        assert!(j.step_count() > 0, "job `{}` has no steps", j.id);
    }
}

#[test]
fn concurrency_cancels_superseded_runs_per_ref() {
    let wf = ci();
    let groups: Vec<Concurrency> = match wf.concurrency() {
        Some(c) => vec![c],
        None => wf
            .jobs()
            .iter()
            .map(|j| {
                j.concurrency()
                    .unwrap_or_else(|| panic!("no concurrency (workflow or job `{}`)", j.id))
            })
            .collect(),
    };
    for c in groups {
        assert!(
            c.is_per_ref(),
            "concurrency group `{}` is not keyed on the ref",
            c.group
        );
        assert!(
            c.is_per_event(),
            "concurrency group `{}` does not include github.event_name",
            c.group
        );
        assert!(
            c.cancel_in_progress,
            "cancel-in-progress not enabled for `{}`",
            c.group
        );
    }
}

#[test]
fn main_push_runs_are_never_cancelled() {
    // The full matrix exists only on main push / workflow_dispatch runs, so only
    // pull_request runs may be cancelled by a newer run.
    let raw = ci()
        .concurrency_cancel_raw()
        .expect("ci.yml has no workflow-level concurrency.cancel-in-progress");
    assert_ne!(raw, "true", "cancel-in-progress is a literal true");
    assert_eq!(
        raw, "${{ github.event_name == 'pull_request' }}",
        "only pull_request runs may be cancelled"
    );
}

#[test]
fn core_tests_runs_every_gpu_free_crate_and_no_gpu_crate() {
    for j in family("core-tests") {
        core_tests_job_runs_every_gpu_free_crate(&j);
    }
}

fn core_tests_job_runs_every_gpu_free_crate(j: &Job) {
    let script = j.script();
    // As amended:
    // the Linux job runs the workspace with `cargo nextest run` (and `cargo test --doc`), the
    // cross job with `cargo test`; every one of those lines is held to the same GPU-free rules.
    let mut lines = cargo_lines(&script, "test");
    lines.extend(cargo_lines(&script, "nextest"));
    assert!(
        !lines.is_empty(),
        "{} never runs `cargo test` or `cargo nextest`:\n{script}",
        j.id
    );

    // KP-082: this one target translates shader source with Naga, without
    // an adapter, SDL or the gpu-tests feature. Require it on every Linux
    // event, and keep the workspace commands and cross jobs unchanged.
    const WEBGL: &str =
        "cargo test --locked --manifest-path crates/pin_render/Cargo.toml --test glsl_es300";
    if j.id == "core-tests" {
        let checks: Vec<_> = j
            .step_infos()
            .into_iter()
            .filter(|s| s.run == WEBGL)
            .collect();
        assert_eq!(checks.len(), 1, "one exact GLSL ES 3.00 translation step");
        assert_eq!(checks[0].condition, None, "GLSL must run on every event");
    }
    let mut covered: Vec<String> = Vec::new();
    for l in &lines {
        if j.id == "core-tests" && *l == WEBGL {
            continue;
        }
        if l.contains("--manifest-path") {
            // A standalone package outside the root workspace (e.g. this spec crate).
            assert!(
                !GPU.iter().any(|g| l.contains(g)),
                "core-tests must stay GPU-free: {l}"
            );
            continue;
        }
        if l.split_whitespace()
            .any(|t| t == "--workspace" || t == "--all")
        {
            let ex = excluded_packages(l);
            for g in GPU {
                assert!(
                    ex.iter().any(|e| e == g),
                    "workspace test does not exclude {g}: {l}"
                );
            }
            for c in CORE {
                assert!(
                    !ex.iter().any(|e| e == c),
                    "core crate {c} is excluded: {l}"
                );
            }
            covered.extend(CORE.iter().map(|c| (*c).to_owned()));
        } else {
            let sel = selected_packages(l);
            assert!(
                !sel.is_empty(),
                "cargo test with neither --workspace nor -p: {l}"
            );
            for g in GPU {
                assert!(
                    !sel.iter().any(|s| s == g),
                    "core-tests must stay GPU-free but tests {g}: {l}"
                );
            }
            covered.extend(sel);
        }
        // R5: no GPU feature in the GPU-free job, whatever the runner.
        assert!(
            !l.contains("gpu-tests") && !l.contains("--all-features"),
            "core-tests must not enable the GPU tests: {l}"
        );
    }
    for c in CORE {
        assert!(
            covered.iter().any(|x| x == c),
            "core-tests does not test {c}:\n{script}"
        );
    }
}

#[test]
fn core_tests_linux_also_runs_the_spec_ci_steps() {
    // The workflow conformance tests run in the PR set, so in the Linux core-tests job.
    let script = job("core-tests").script();
    assert!(
        cargo_lines(&script, "test")
            .iter()
            .any(|l| l.contains("--manifest-path tests/spec_ci/Cargo.toml")),
        "core-tests (Linux) must run the spec_ci tests:\n{script}"
    );
    assert!(
        cargo_lines(&script, "clippy")
            .iter()
            .any(|l| l.contains("tests/spec_ci/Cargo.toml") && l.contains("-D warnings")),
        "core-tests (Linux) must lint spec_ci:\n{script}"
    );
}

#[test]
fn gpu_tests_runs_render_audio_app() {
    for id in ["gpu-tests", "gpu-tests-cross"] {
        gpu_job_runs_render_audio_app(&job(id));
    }
}

#[test]
fn gpu_tests_cover_every_adapter_across_the_split() {
    let text = format!("{}{}", job_text("gpu-tests"), job_text("gpu-tests-cross"));
    for adapter in ["adapter: lavapipe", "adapter: WARP", "adapter: Metal"] {
        assert!(text.contains(adapter), "no gpu-tests leg for {adapter}");
    }
    assert!(job_text("gpu-tests").contains("adapter: lavapipe"));
    assert!(!job_text("gpu-tests").contains("adapter: WARP"));
    assert!(!job_text("gpu-tests").contains("adapter: Metal"));
}

fn gpu_job_runs_render_audio_app(j: &Job) {
    let script = j.script();
    // The Linux gpu-tests job runs `cargo nextest run`; gpu-tests-cross keeps `cargo test`.
    let mut lines = cargo_lines(&script, "test");
    lines.extend(cargo_lines(&script, "nextest"));
    assert!(
        !lines.is_empty(),
        "{} never runs `cargo test` or `cargo nextest`:\n{script}",
        j.id
    );
    let sel: Vec<String> = lines.iter().flat_map(|l| selected_packages(l)).collect();
    for g in GPU {
        assert!(
            sel.iter().any(|s| s == g),
            "gpu-tests does not test {g}:\n{script}"
        );
    }
}

#[test]
fn gpu_tests_installs_software_vulkan_and_xvfb_on_linux() {
    let script = job("gpu-tests").script();
    for pkg in ["mesa-vulkan-drivers", "xvfb"] {
        assert!(script.contains(pkg), "gpu-tests does not install {pkg}");
    }
}

#[test]
fn clippy_denies_warnings_across_the_workspace() {
    for id in ["clippy", "clippy-cross"] {
        clippy_job_denies_warnings(&job(id));
    }
}

fn clippy_job_denies_warnings(j: &Job) {
    let script = j.script();
    let lines = cargo_lines(&script, "clippy");
    assert!(
        !lines.is_empty(),
        "{} never runs `cargo clippy`:\n{script}",
        j.id
    );
    assert!(
        lines.iter().any(|l| {
            let (cargo_args, lint_args) = l.split_once(" -- ").unwrap_or((l, ""));
            cargo_args.contains("--workspace")
                && cargo_args.contains("--all-targets")
                && lint_args.contains("-D warnings")
        }),
        "want `cargo clippy --workspace --all-targets -- -D warnings`, got {lines:?}"
    );
}

#[test]
fn fmt_checks_whole_workspace_on_linux_only() {
    let j = job("fmt");
    assert!(j.covers(Os::Linux), "fmt must run on Linux");
    assert!(
        !j.covers(Os::Windows) && !j.covers(Os::Macos),
        "fmt is Linux only: {:?}",
        j.runner_labels()
    );
    let script = j.script();
    let lines = cargo_lines(&script, "fmt");
    assert!(
        lines
            .iter()
            .any(|l| l.contains("--all") && l.contains("--check")),
        "want `cargo fmt --all --check`, got {lines:?}"
    );
}

/// A job's text (from its key to the next job key), for the job-level
/// settings the parsed `Job` does not expose (env, strategy).
fn job_text(id: &str) -> String {
    let text = workflow_text("ci.yml");
    let key = format!("\n  {id}:");
    let start = text.find(&key).expect("job key present in text") + 1;
    let mut end = start;
    for (i, line) in text[start..].split_inclusive('\n').enumerate() {
        let next_job = i > 0
            && line.starts_with("  ")
            && line[2..].starts_with(|c: char| !c.is_whitespace() && c != '#');
        if next_job {
            break;
        }
        end += line.len();
    }
    text[start..end].to_owned()
}

/// The committed x86_64-linux golden of the replay-hash fixture (KP-069).
const GOLDEN: &str = "crates/pin_sim/tests/fixtures/replay_table.golden";
/// The one place the replay-hash legs share the record / replay / golden logic (KP-069).
const ASSERT_SCRIPT: &str = "scripts/ci/replay_hash_assert.sh";

fn assert_script_text() -> String {
    std::fs::read_to_string(repo_root().join(ASSERT_SCRIPT))
        .unwrap_or_else(|e| panic!("{ASSERT_SCRIPT}: {e}"))
}

/// Subphase 2.5 filled the 1.2 placeholder: the golden replay-hash check. KP-069 (§2.4; PROCESS
/// R3): every leg also asserts the committed x86_64-linux golden.
#[test]
fn replay_hash_records_replays_and_asserts_the_golden_on_every_os() {
    let [lin, cross] = family("replay-hash");
    for os in Os::ALL {
        assert!(
            lin.covers(os) || cross.covers(os),
            "replay-hash must run on {os:?}"
        );
    }
    for (j, text_id) in [
        (lin, "replay-hash"),
        (cross, "replay-hash-cross"),
        (job("replay-hash-aarch64"), "replay-hash-aarch64"),
    ] {
        replay_hash_job_checks(&j, text_id);
    }
    // No job compares one leg's output with another's: each leg compares with the committed
    // golden. Only the pr-checks aggregator may list a replay-hash job (it reads results, not
    // hashes), no replay-hash job exports outputs, and no expression reads one.
    for j in ci().jobs().into_iter().filter(|j| j.id != "pr-checks") {
        assert!(
            !j.needs().iter().any(|n| n.starts_with("replay-hash")),
            "job `{}` consumes a replay-hash job via needs: {:?}",
            j.id,
            j.needs()
        );
    }
    for id in ["replay-hash", "replay-hash-cross", "replay-hash-aarch64"] {
        assert!(
            !job_text(id).contains("\n    outputs:"),
            "{id} must not export the hash as a job output"
        );
    }
    let all = workflow_text("ci.yml");
    assert!(
        !all.contains("needs.replay-hash"),
        "no expression may read a replay-hash job's outputs"
    );
}

fn replay_hash_job_checks(j: &Job, text_id: &str) {
    let script = j.script();
    let builds = cargo_lines(&script, "build");
    assert!(
        builds
            .iter()
            .any(|l| l.contains("--release") && selected_packages(l).iter().any(|p| p == "pin_sim")),
        "want `cargo build --release -p pin_sim`, got {builds:?}"
    );
    let text = job_text(text_id);
    // Record, 10 replays and the golden comparison live in the assert script; each leg runs it.
    assert!(
        script.contains(&format!("bash {ASSERT_SCRIPT} target/")),
        "{text_id} must run {ASSERT_SCRIPT} on its pin_sim:\n{script}"
    );
    assert!(
        text.contains("FIXTURE: crates/pin_sim/tests/fixtures/replay_table")
            && (text.contains("TICKS: \"10000\"") || text.contains("TICKS: \"10_000\"")),
        "{text_id} must record the fixture for 10 000 ticks:\n{text}"
    );
    // A matrix job runs every OS leg to the end: one failing OS must not cancel the others
    // (the old `fail-fast: false` assertion, restored under KP-069). Jobs without a
    // `strategy.matrix` (replay-hash-aarch64) have nothing to cancel and are not checked.
    if text.contains("\n    strategy:") && text.contains("\n      matrix:") {
        assert!(
            text.contains("fail-fast: false"),
            "one OS must not cancel the others: {text_id} must set `fail-fast: false`:\n{text}"
        );
    }
    // Seam digests: the test runs with --nocapture and its printed lines are checked.
    let seam = cargo_lines(&script, "test");
    assert!(
        seam.iter()
            .any(|l| selected_packages(l).iter().any(|p| p == "pin_physics")
                && l.contains("--test ball_seam_bitident")
                && l.contains("--release")
                && l.contains("--nocapture")),
        "{text_id} must run ball_seam_bitident:\n{script}"
    );
    assert!(
        script.contains("set -euo pipefail") && script.contains("| tee \"$log\""),
        "{text_id}: the seam output is captured with tee and pipe failures are not masked:\n{script}"
    );
    assert!(
        script.contains(&format!("bash {ASSERT_SCRIPT} --seam-digests \"$log\"")),
        "{text_id} must check the printed seam digests:\n{script}"
    );
    assert!(
        !text.contains("continue-on-error"),
        "{text_id} must gate (no continue-on-error)"
    );
    assert!(
        !text.to_ascii_lowercase().contains("report only"),
        "{text_id} gates the golden and the seam digests; no step may call itself report only"
    );
    assert!(
        text.contains("REPLAY_HASH_TARGET:"),
        "{text_id}: annotations must name the leg"
    );
}

#[test]
fn replay_hash_assert_script_records_replays_and_compares_with_the_golden() {
    let s = assert_script_text();
    assert!(s.starts_with("#!/usr/bin/env bash\n"), "bash shebang");
    assert!(s.contains("set -euo pipefail"));
    assert!(
        s.contains("--record-inputs") && s.contains("--ticks") && s.contains("--replay-inputs"),
        "the script must record and replay the fixture"
    );
    assert!(
        s.contains("TICKS:-10000") && s.contains("crates/pin_sim/tests/fixtures/replay_table}"),
        "defaults: the fixture at 10 000 ticks"
    );
    assert!(
        s.contains("for i in 1 2 3 4 5 6 7 8 9 10; do"),
        "replay 10 times"
    );
    assert!(
        s.contains("[ \"$replayed\" != \"$recorded\" ]"),
        "in-machine mismatch must be compared"
    );
    assert!(
        s.contains("[ \"$recorded\" != \"$want\" ]") && s.contains(GOLDEN),
        "the recording must be compared with the golden"
    );
    assert!(s.contains("exit $fail") && s.contains("::error"));
    assert!(s.contains("::notice title=replay-hash ${target}::"));
    // CRLF checkouts (Windows): \r is stripped from the golden and from program output.
    assert!(
        s.contains("want=\"$(tr -d '\\r' < \"$golden\")\""),
        "the golden must be read with \\r stripped"
    );
    assert!(
        s.contains("| tr -d '\\r' | grep '^state_hash='"),
        "pin_sim output must be read with \\r stripped"
    );
    // Seam check: exactly five lines, all `same`, any `differs` fails.
    assert!(s.contains("--seam-digests") && s.contains("'^\\[seam digest\\] '"));
    assert!(s.contains("grep -q 'differs'") && s.contains("-ne 5"));
    // Portable to bash 3.2 and Git Bash (comments may name what is avoided).
    let code: String = s
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    for banned in ["mapfile", "readarray", "declare -A", "local -A", "sed -i"] {
        assert!(!code.contains(banned), "{ASSERT_SCRIPT} uses {banned}");
    }
}

/// Runs the assert script with `args`; the exit code and stdout.
fn run_assert_script(args: &[&str]) -> (Option<i32>, String) {
    let out = std::process::Command::new("bash")
        .arg(repo_root().join(ASSERT_SCRIPT))
        .args(args)
        .current_dir(repo_root())
        .env("REPLAY_HASH_TARGET", "spec_ci")
        .output()
        .expect("bash is required");
    (
        out.status.code(),
        String::from_utf8_lossy(&out.stdout).into_owned(),
    )
}

fn seam_fixture(lines: &[&str]) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("spec_ci_seam_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let n = std::fs::read_dir(&dir).unwrap().count();
    let path = dir.join(format!("seam_{n}.log"));
    std::fs::write(&path, lines.join("\r\n") + "\r\n").unwrap();
    path
}

#[test]
fn seam_digest_check_fails_on_differs_or_missing_lines() {
    let same = [
        "running 1 test",
        "[seam digest] spec_scenario: 0xa8e8957e1b4cee40 (x86_64-linux HEAD: 0xa8e8957e1b4cee40, same)",
        "[seam digest] spec_scenario_hook: 0x9da6a4436316c72e (x86_64-linux HEAD: 0x9da6a4436316c72e, same)",
        "[seam digest] box: 0x7850af7058aace12 (x86_64-linux HEAD: 0x7850af7058aace12, same)",
        "[seam digest] belt: 0x710c25cd832c76c2 (x86_64-linux HEAD: 0x710c25cd832c76c2, same)",
        "[seam digest] slope: 0x1764f34e6e37436f (x86_64-linux HEAD: 0x1764f34e6e37436f, same)",
        "test no_bodies_no_hooks_is_bit_identical_to_head ... ok",
    ];
    let p = seam_fixture(&same);
    assert_eq!(
        run_assert_script(&["--seam-digests", p.to_str().unwrap()]).0,
        Some(0),
        "five `same` lines (CRLF) pass"
    );
    let mut differs = same;
    differs[4] =
        "[seam digest] belt: 0x0000000000000001 (x86_64-linux HEAD: 0x710c25cd832c76c2, differs)";
    let p = seam_fixture(&differs);
    let (code, out) = run_assert_script(&["--seam-digests", p.to_str().unwrap()]);
    assert_eq!(code, Some(1), "a `differs` line fails:\n{out}");
    assert!(out.contains("::error"), "{out}");
    let four: Vec<&str> = same
        .iter()
        .copied()
        .filter(|l| !l.contains("slope"))
        .collect();
    let p = seam_fixture(&four);
    assert_eq!(
        run_assert_script(&["--seam-digests", p.to_str().unwrap()]).0,
        Some(1),
        "four lines fail"
    );
    let mut six = same.to_vec();
    six.push("[seam digest] extra: 0x0 (x86_64-linux HEAD: 0x0, ?)");
    let p = seam_fixture(&six);
    assert_eq!(
        run_assert_script(&["--seam-digests", p.to_str().unwrap()]).0,
        Some(1),
        "a sixth, unknown line fails"
    );
    let p = seam_fixture(&["test result: ok. 1 passed"]);
    assert_eq!(
        run_assert_script(&["--seam-digests", p.to_str().unwrap()]).0,
        Some(1),
        "no lines fail"
    );
    let _ = std::fs::remove_dir_all(p.parent().unwrap());
}

#[test]
fn replay_hash_assert_script_rejects_a_malformed_golden_before_running() {
    let dir = std::env::temp_dir().join(format!("spec_ci_golden_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let bad = dir.join("bad.golden");
    std::fs::write(&bad, "state_hash=25097C21C2C3ADC1\n").unwrap();
    let (code, out) = run_assert_script(&["/nonexistent/pin_sim", "", bad.to_str().unwrap()]);
    assert_eq!(code, Some(1), "{out}");
    assert!(out.contains("not lowercase hex"), "{out}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn replay_hash_golden_is_one_lowercase_hex_state_hash_line() {
    let raw = std::fs::read(repo_root().join(GOLDEN)).expect("golden file present");
    // A Windows checkout may turn LF into CRLF; the consumers strip \r.
    let text: String = String::from_utf8(raw)
        .expect("ASCII")
        .chars()
        .filter(|c| *c != '\r')
        .collect();
    let hex = text
        .strip_prefix("state_hash=")
        .and_then(|r| r.strip_suffix('\n'))
        .unwrap_or_else(|| panic!("golden is not `state_hash=<hex>\\n`: {text:?}"));
    assert_eq!(hex.len(), 16, "{text:?}");
    assert!(
        hex.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "{text:?}"
    );
}

#[test]
fn replay_hash_aarch64_cross_builds_and_runs_under_qemu() {
    let j = job("replay-hash-aarch64");
    let text = job_text("replay-hash-aarch64");
    assert_eq!(j.runner_labels(), vec!["ubuntu-latest".to_owned()]);
    let t = j.timeout_minutes().expect("timeout-minutes");
    assert!((1..=45).contains(&t), "timeout-minutes = {t}");
    assert_eq!(j.needs(), vec!["changes".to_owned()]);
    let cond = j.condition().unwrap_or_default();
    assert!(
        cond.contains("needs.changes.outputs.aarch64 == 'true'")
            && cond.contains("|| github.event_name != 'pull_request'"),
        "runs on PRs that touch the simulation and on every non-PR event: {cond}"
    );
    assert!(!skips_pull_requests_only(&cond), "{cond}");
    let script = j.script();
    for pkg in [
        "qemu-user",
        "gcc-aarch64-linux-gnu",
        "g++-aarch64-linux-gnu",
        "libc6-dev-arm64-cross",
    ] {
        assert!(script.contains(pkg), "does not install {pkg}:\n{script}");
    }
    assert!(
        text.contains("targets: aarch64-unknown-linux-gnu"),
        "the aarch64 target must be added to the toolchain"
    );
    assert!(
        text.contains("key: aarch64"),
        "the rust-cache key must differ from the x86_64 job"
    );
    let builds = cargo_lines(&script, "build");
    assert!(
        builds.iter().any(|l| l.contains("--release")
            && l.contains("--target aarch64-unknown-linux-gnu")
            && selected_packages(l).iter().any(|p| p == "pin_sim")),
        "want `cargo build --release --target aarch64-unknown-linux-gnu -p pin_sim`: {builds:?}"
    );
    assert!(
        script.contains(&format!(
            "bash {ASSERT_SCRIPT} target/aarch64-unknown-linux-gnu/release/pin_sim \"qemu-aarch64 -L /usr/aarch64-linux-gnu\""
        )),
        "the golden is asserted on the aarch64 binary under qemu:\n{script}"
    );
    let tests = cargo_lines(&script, "test");
    assert!(
        tests
            .iter()
            .any(|l| l.contains("--target aarch64-unknown-linux-gnu")
                && l.contains("--test ball_seam_bitident")),
        "ball_seam_bitident must run for aarch64: {tests:?}"
    );
    for (k, v) in [
        (
            "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER:",
            "aarch64-linux-gnu-gcc",
        ),
        (
            "CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_RUNNER:",
            "qemu-aarch64",
        ),
        ("CC_aarch64_unknown_linux_gnu:", "aarch64-linux-gnu-gcc"),
        ("QEMU_LD_PREFIX:", "/usr/aarch64-linux-gnu"),
    ] {
        let line = text
            .lines()
            .find(|l| l.trim_start().starts_with(k))
            .unwrap_or_else(|| panic!("env {k} missing"));
        assert!(line.contains(v), "{line}");
    }
    assert!(!text.contains("continue-on-error"));
}

/// A condition that would skip every pull request (the aarch64 job must not).
fn skips_pull_requests_only(cond: &str) -> bool {
    cond.contains("github.event_name != 'pull_request'") && !cond.contains("||")
}

#[test]
fn changes_exposes_the_aarch64_filter_failing_closed() {
    let text = job_text("changes");
    assert!(
        text.contains("aarch64: ${{ steps.filter.outputs.aarch64 }}"),
        "changes must declare the aarch64 output"
    );
    assert!(
        text.contains("dof=true\n          aarch64=true\n"),
        "aarch64 must default to true (fail closed)"
    );
    assert!(text.contains("echo \"aarch64=$aarch64\" >> \"$GITHUB_OUTPUT\""));
    for path in [
        "crates/pin_core/*",
        "crates/pin_physics/*",
        "crates/pin_input/*",
        "crates/pin_sim/*",
        "crates/pin_script/*",
        "crates/pin_assets/*",
        "third_party/lua-src/*",
        "tables/*",
        "Cargo.toml",
        "Cargo.lock",
        "versions.toml",
        ".github/workflows/ci.yml",
        ASSERT_SCRIPT,
    ] {
        assert!(text.contains(path), "aarch64 filter misses {path}");
    }
}

/// #252: the real-Chromium AudioWorklet parity test runs in CI and cannot skip.
#[test]
fn web_audio_browser_job_requires_the_browser_and_builds_wasm32() {
    let j = job("web-audio-browser");
    let text = job_text("web-audio-browser");
    assert_eq!(j.runner_labels(), vec!["ubuntu-latest".to_owned()]);
    let t = j.timeout_minutes().expect("timeout-minutes");
    assert!((1..=45).contains(&t), "timeout-minutes = {t}");
    assert_eq!(j.needs(), vec!["changes".to_owned()]);
    let cond = j.condition().unwrap_or_default();
    assert!(
        cond.contains("needs.changes.outputs.webaudio == 'true'")
            && cond.contains("github.event_name != 'pull_request'"),
        "{cond}"
    );
    assert!(!skips_pull_requests_only(&cond), "{cond}");
    // PIN_REQUIRE_BROWSER=1 on the step that runs the crate's tests (or the job).
    let step_env = j.step_env("cargo test -p pin_web_audio", "PIN_REQUIRE_BROWSER");
    let job_env = text.contains("\n    env:\n") && text.contains("PIN_REQUIRE_BROWSER: \"1\"");
    assert!(
        step_env.as_deref() == Some("1") || job_env,
        "PIN_REQUIRE_BROWSER must be \"1\" for the test step: {step_env:?}"
    );
    let script = j.script();
    let tests = cargo_lines(&script, "test");
    assert!(
        tests
            .iter()
            .any(|l| selected_packages(l) == ["pin_web_audio"] && l.contains("--nocapture")),
        "{tests:?}"
    );
    // The skip guard (defence in depth) and the PASS requirement.
    assert!(script.contains("set -euo pipefail"), "{script}");
    assert!(script.contains("tee "), "{script}");
    assert!(script.contains("SKIPPED wa_browser"), "{script}");
    assert!(script.contains("grep -q 'PASS'"), "{script}");
    // node 22, Playwright and Chromium, wasm32 target.
    assert!(
        j.uses()
            .iter()
            .any(|u| u.starts_with("actions/setup-node@")),
        "setup-node"
    );
    assert!(text.contains("node-version: \"22\""), "node 22");
    assert!(
        script.contains("npm install")
            && script.contains("playwright@")
            && script.contains("NODE_PATH=")
            && script.contains("playwright\" install --with-deps chromium"),
        "{script}"
    );
    assert!(
        text.contains("targets: wasm32-unknown-unknown"),
        "the wasm32 target must be installed"
    );
    assert!(
        cargo_lines(&script, "build")
            .iter()
            .any(|l| l.contains("-p pin_web_audio")
                && l.contains("--release")
                && l.contains("--target wasm32-unknown-unknown")),
        "{script}"
    );
    assert!(
        cargo_lines(&script, "clippy")
            .iter()
            .any(|l| l.contains("-p pin_web_audio")
                && l.contains("--lib")
                && l.contains("--target wasm32-unknown-unknown")
                && l.contains("-D warnings")),
        "{script}"
    );
    // Default flags only.
    assert!(!script.contains("--workspace"), "{script}");
    assert!(
        !text.contains("RUSTFLAGS") && !text.contains("simd128"),
        "no RUSTFLAGS or simd128 in the web-audio-browser job"
    );
    // Aggregated by pr-checks.
    assert!(
        job("pr-checks")
            .needs()
            .contains(&"web-audio-browser".to_owned())
    );
}

/// #252: `changes` exposes a `webaudio` output, failing closed.
#[test]
fn changes_exposes_the_webaudio_filter_failing_closed() {
    let text = job_text("changes");
    assert!(text.contains("webaudio: ${{ steps.filter.outputs.webaudio }}"));
    assert!(
        text.contains("aarch64=true\n          webaudio=true\n"),
        "webaudio must default to true (fail closed)"
    );
    assert!(
        text.contains("aarch64=false\n              webaudio=false\n"),
        "webaudio is cleared only for a PR with a file list"
    );
    assert!(text.contains("echo \"webaudio=$webaudio\" >> \"$GITHUB_OUTPUT\""));
    for path in [
        "crates/pin_web_audio/*",
        "crates/pin_audio/*",
        "crates/pin_core/*",
        "Cargo.toml",
        "Cargo.lock",
        "versions.toml",
        ".github/workflows/ci.yml",
    ] {
        assert!(text.contains(path), "webaudio filter misses {path}");
    }
    assert!(text.contains(") webaudio=true ;;"));
}

#[test]
fn rosetta_and_cross_legs_assert_the_golden() {
    // ci.yml legs: x86_64 Linux, Windows x86_64 and macOS arm64 run the assert script.
    for id in ["replay-hash", "replay-hash-cross"] {
        assert!(
            job(id)
                .script()
                .contains(&format!("bash {ASSERT_SCRIPT} target/release/pin_sim")),
            "{id} must assert the golden"
        );
    }
    let cross = job_text("replay-hash-cross");
    assert!(
        cross.contains("target: x86_64-pc-windows-msvc")
            && cross.contains("target: aarch64-apple-darwin")
    );
    // release.yml: the x86_64-apple-darwin (Rosetta 2) verify leg asserts the golden.
    let release = Workflow::load("release.yml");
    let verify = release.job("verify").expect("release.yml verify job");
    let text = workflow_text("release.yml");
    let at = text
        .find(&format!(
            "bash {ASSERT_SCRIPT} target/x86_64-apple-darwin/release/pin_sim"
        ))
        .expect("release.yml runs the assert script on the x86_64-apple-darwin pin_sim");
    let step_start = text[..at].rfind("      - name:").expect("step");
    let step = &text[step_start..at];
    assert!(
        step.contains("if: matrix.target == 'x86_64-apple-darwin'"),
        "the Rosetta replay-hash step must be conditional on the x86_64-apple-darwin leg:\n{step}"
    );
    assert!(
        verify.script().contains(
            "cargo build --release -p pin_sim --bin pin_sim --target x86_64-apple-darwin"
        ),
        "the Rosetta step builds the x86_64 pin_sim"
    );
    assert!(
        text.contains("RUSTFLAGS: \"-D warnings\""),
        "-D warnings kept"
    );
}

#[test]
fn toolchain_is_the_exact_pin_from_versions_toml_with_cache() {
    let wf = ci();
    let pin = pinned_toolchain();
    let want = format!("dtolnay/rust-toolchain@{pin}");
    assert!(
        workflow_text("ci.yml").contains(&pin),
        "ci.yml never mentions toolchain {pin}"
    );
    for id in [
        "core-tests",
        "core-tests-cross",
        "gpu-tests",
        "gpu-tests-cross",
        "clippy",
        "clippy-cross",
    ] {
        let uses = wf.job(id).unwrap().uses();
        assert!(
            uses.iter().any(|u| u.starts_with("actions/checkout@")),
            "{id}: no checkout"
        );
        assert!(uses.contains(&want), "{id}: want {want}, have {uses:?}");
        assert!(
            uses.iter().any(|u| u == "Swatinem/rust-cache@v2"),
            "{id}: {uses:?}"
        );
    }
    let fmt = wf.job("fmt").unwrap().uses();
    assert!(fmt.contains(&want), "fmt: want {want}, have {fmt:?}");
    // No job anywhere may float on another toolchain (stable, beta, other pins).
    for j in wf.jobs() {
        for u in j
            .uses()
            .iter()
            .filter(|u| u.starts_with("dtolnay/rust-toolchain@"))
        {
            assert_eq!(*u, want, "job `{}` uses a different toolchain", j.id);
        }
    }
}

#[test]
fn core_tests_installs_no_sdl_or_windowing_packages() {
    // GPU-free crates must build without SDL / display / audio system headers.
    let script = family("core-tests")
        .iter()
        .map(Job::script)
        .collect::<Vec<_>>()
        .join("\n")
        .to_ascii_lowercase();
    for pkg in [
        "libsdl",
        "libx11",
        "libxext",
        "libxrandr",
        "libxcursor",
        "libxi-",
        "libxkbcommon",
        "libwayland",
        "libasound",
        "libpulse",
        "libudev",
        "libdrm",
        "libgbm",
        "libegl",
        "libgl1",
        "mesa-vulkan-drivers",
        "xvfb",
    ] {
        assert!(
            !script.contains(pkg),
            "core-tests must stay display-free but installs {pkg}"
        );
    }
}

#[test]
fn clippy_also_lints_this_spec_package_with_warnings_denied() {
    let mut found = Vec::new();
    for j in ci().jobs() {
        for (dir, script) in j.run_steps_with_dir() {
            let in_dir = dir.trim_end_matches('/').ends_with("tests/spec_ci");
            let mut cd = false;
            for l in script.lines() {
                cd |= l.contains("cd ") && l.contains("tests/spec_ci");
                if !cargo_lines(l, "clippy").is_empty()
                    && (in_dir || cd || l.contains("tests/spec_ci/Cargo.toml"))
                {
                    found.push(l.to_owned());
                }
            }
        }
    }
    assert!(
        found.iter().any(|l| l
            .split_once(" -- ")
            .is_some_and(|(_, lint)| lint.contains("-D warnings"))),
        "ci.yml has no `cargo clippy ... -- -D warnings` for tests/spec_ci: {found:?}"
    );
}

#[test]
fn sdl_source_build_prerequisites_are_installed_on_linux() {
    // SDL builds from source: cmake + X11/Wayland/audio/udev headers.
    for id in ["gpu-tests", "clippy"] {
        let script = job(id).script();
        assert!(
            script.contains("apt-get") || script.contains("apt "),
            "{id}: no apt install step"
        );
        for pkg in [
            "cmake",
            "libx11-dev",
            "libwayland-dev",
            "libasound2-dev",
            "libudev-dev",
        ] {
            assert!(
                script.contains(pkg),
                "{id}: Linux dependency {pkg} not installed"
            );
        }
    }
}

#[test]
fn cargo_commands_in_ci_exist_in_the_brief() {
    // Guard against typos in subcommands: every `cargo X` is a known one.
    let known = [
        "test",
        "clippy",
        "fmt",
        "build",
        "check",
        "llvm-cov",
        "nextest",
        "install",
        "fetch",
        "doc",
        "--version",
        "-V",
        "run",
        "metadata",
    ];
    for j in ci().jobs() {
        for line in j
            .script()
            .lines()
            .filter(|l| !l.trim_start().starts_with('#'))
        {
            let toks: Vec<&str> = line.split_whitespace().collect();
            for (i, t) in toks.iter().enumerate() {
                if *t == "cargo"
                    && (i == 0
                        || ["run", "xvfb-run", "-a", "&&", ";", "then", "|"].contains(&toks[i - 1]))
                {
                    let mut sub = toks.get(i + 1).copied().unwrap_or("");
                    if sub.starts_with('+') {
                        sub = toks.get(i + 2).copied().unwrap_or("");
                    }
                    assert!(
                        known.contains(&sub),
                        "job `{}`: unknown `cargo {sub}` in: {line}",
                        j.id
                    );
                }
            }
        }
    }
}

/// The Linux/PR-set job ids that `pr-checks` aggregates.
const PR_SET: [&str; 10] = [
    "changes",
    "fmt",
    "clippy",
    "core-tests",
    "replay-hash",
    "replay-hash-aarch64",
    "gpu-tests",
    "dof-bridge",
    "web-audio-browser",
    "citation-guard",
];

#[test]
fn pr_checks_aggregates_exactly_the_pr_set_and_always_runs() {
    let j = job("pr-checks");
    assert_eq!(j.condition().as_deref(), Some("always()"));
    let mut needs = j.needs();
    needs.sort();
    let mut want: Vec<String> = PR_SET.iter().map(|s| (*s).to_owned()).collect();
    want.sort();
    assert_eq!(needs, want, "pr-checks needs");
    assert!(
        !needs.iter().any(|n| n.ends_with("-cross")),
        "pr-checks must not need a -cross job: {needs:?}"
    );
    // The check name must be exactly `pr-checks` (the required check in the ruleset).
    let text = job_text("pr-checks");
    assert!(
        !text.contains("\n    name:") || text.contains("\n    name: pr-checks\n"),
        "pr-checks check name must be `pr-checks`"
    );
    assert!(j.runner_labels().contains(&"ubuntu-latest".to_owned()));
}

#[test]
fn every_pull_request_job_is_wired_into_pr_checks() {
    let needs = job("pr-checks").needs();
    for j in ci().jobs() {
        if j.id == "pr-checks" || j.id.ends_with("-cross") {
            continue;
        }
        let runs_on_pr = !skips_pull_requests(&j)
            && !j
                .condition()
                .is_some_and(|c| c.contains("github.event_name == 'workflow_dispatch'"));
        if runs_on_pr {
            assert!(
                needs.contains(&j.id),
                "job `{}` can run on pull_request but is not in pr-checks needs {needs:?}",
                j.id
            );
        }
    }
}

/// `pr-checks` needs are exactly the pull-request set (`PR_SET`).
#[test]
fn pr_checks_needs_are_unchanged() {
    let j = job("pr-checks");
    let mut needs = j.needs();
    needs.sort();
    let mut want: Vec<String> = PR_SET.iter().map(|s| (*s).to_owned()).collect();
    want.sort();
    assert_eq!(needs, want);
}

fn pr_checks_script() -> String {
    let j = job("pr-checks");
    let scripts = j.raw_run_scripts();
    assert_eq!(scripts.len(), 1, "pr-checks has one run step");
    assert_eq!(
        j.step_env("jq", "NEEDS").as_deref(),
        Some("${{ toJSON(needs) }}"),
        "needs must reach the script as JSON through an env var"
    );
    assert!(
        !scripts[0].contains("${{"),
        "no expression interpolation inside the script"
    );
    scripts[0].clone()
}

#[test]
fn pr_checks_script_requires_changes_to_succeed() {
    let script = pr_checks_script();
    assert!(
        script.contains(".changes.result") && script.contains("\"success\""),
        "script must require changes == success:\n{script}"
    );
}

/// Run the extracted script with a NEEDS fixture; the exit code.
fn run_pr_checks(results: [(&str, &str); 10]) -> Option<i32> {
    run_pr_checks_with_trace(
        results,
        r#"{"trace1":"valid","trace2":"absent","trace3":"absent"}"#,
    )
}

fn run_pr_checks_with_trace(results: [(&str, &str); 10], traces: &str) -> Option<i32> {
    let body: Vec<String> = results
        .iter()
        .map(|&(k, v)| {
            let outputs = if k == "gpu-tests" && v == "success" {
                traces
            } else {
                "{}"
            };
            format!(r#""{k}": {{"result": "{v}", "outputs": {outputs}}}"#)
        })
        .collect();
    let needs = format!("{{{}}}", body.join(","));
    std::process::Command::new("bash")
        .arg("-c")
        .arg(pr_checks_script())
        .env("NEEDS", needs)
        .output()
        .expect("bash and jq are required")
        .status
        .code()
}

fn fixture(over: &[(&str, &str)], default: &str) -> [(&'static str, &'static str); 10] {
    let mut out = [("", ""); 10];
    for (i, id) in PR_SET.iter().enumerate() {
        let r = over
            .iter()
            .find(|(k, _)| k == id)
            .map_or(default, |(_, v)| *v);
        out[i] = (id, Box::leak(r.to_owned().into_boxed_str()));
    }
    out
}

#[test]
fn real_shot_trace_must_come_from_exactly_one_linux_shard() {
    let success = fixture(&[], "success");
    for outputs in [
        r#"{"trace1":"valid","trace2":"absent","trace3":"absent"}"#,
        r#"{"trace1":"absent","trace2":"valid","trace3":"absent"}"#,
        r#"{"trace1":"absent","trace2":"absent","trace3":"valid"}"#,
    ] {
        assert_eq!(run_pr_checks_with_trace(success, outputs), Some(0));
    }
    for outputs in [
        "{}",
        r#"{"trace1":"valid","trace2":"absent"}"#,
        r#"{"trace1":"absent","trace2":"absent","trace3":"absent"}"#,
        r#"{"trace1":"valid","trace2":"valid","trace3":"absent"}"#,
        r#"{"trace1":"absent","trace2":"invalid","trace3":"valid"}"#,
    ] {
        assert_eq!(run_pr_checks_with_trace(success, outputs), Some(1));
    }
}

#[test]
fn pr_checks_script_exit_codes() {
    assert_eq!(run_pr_checks(fixture(&[], "success")), Some(0));
    assert_eq!(
        run_pr_checks(fixture(
            &[("gpu-tests", "skipped"), ("dof-bridge", "skipped")],
            "success"
        )),
        Some(0)
    );
    assert_ne!(
        run_pr_checks(fixture(&[("clippy", "failure")], "success")),
        Some(0)
    );
    assert_ne!(
        run_pr_checks(fixture(&[("core-tests", "cancelled")], "success")),
        Some(0)
    );
    // replay-hash-aarch64 (KP-069): skipped passes, failed or cancelled fails.
    assert_eq!(
        run_pr_checks(fixture(&[("replay-hash-aarch64", "skipped")], "success")),
        Some(0)
    );
    assert_ne!(
        run_pr_checks(fixture(&[("replay-hash-aarch64", "failure")], "success")),
        Some(0)
    );
    assert_ne!(
        run_pr_checks(fixture(&[("replay-hash-aarch64", "cancelled")], "success")),
        Some(0)
    );
    // citation-guard (#551): failed or cancelled fails; it is never skipped by `changes`.
    assert_eq!(
        run_pr_checks(fixture(&[("citation-guard", "failure")], "success")),
        Some(1)
    );
    assert_eq!(
        run_pr_checks(fixture(&[("citation-guard", "cancelled")], "success")),
        Some(1)
    );
    // web-audio-browser (#252): skipped passes, failed or cancelled fails.
    assert_eq!(
        run_pr_checks(fixture(&[("web-audio-browser", "skipped")], "success")),
        Some(0)
    );
    assert_ne!(
        run_pr_checks(fixture(&[("web-audio-browser", "failure")], "success")),
        Some(0)
    );
    assert_ne!(
        run_pr_checks(fixture(&[("web-audio-browser", "cancelled")], "success")),
        Some(0)
    );
    assert_ne!(
        run_pr_checks(fixture(&[("changes", "failure")], "skipped")),
        Some(0)
    );
    assert_ne!(
        run_pr_checks(fixture(&[("changes", "skipped")], "skipped")),
        Some(0)
    );
}

/// Issue #220 (KP-104): the `save-if` every `Swatinem/rust-cache@v2` step must carry, so only
/// `main` runs write caches and pull-request caches cannot evict `main`'s.
const SAVE_ONLY_ON_MAIN: &str = "${{ github.ref == 'refs/heads/main' }}";

/// `(job id, trimmed with.save-if)` for every `Swatinem/rust-cache@v2` step of a workflow,
/// read from the raw YAML (the `Job` helper does not expose a step's `with:`).
fn rust_cache_save_ifs(file: &str) -> Vec<(String, Option<String>)> {
    use yaml_rust2::{Yaml, YamlLoader};
    let docs = YamlLoader::load_from_str(&workflow_text(file))
        .unwrap_or_else(|e| panic!("{file} parses: {e}"));
    let jobs = docs[0]["jobs"]
        .as_hash()
        .unwrap_or_else(|| panic!("{file} has jobs"));
    let mut out = Vec::new();
    for (id, node) in jobs {
        let id = id.as_str().expect("job ids are strings").to_owned();
        for step in node["steps"].as_vec().map(Vec::as_slice).unwrap_or(&[]) {
            if step["uses"].as_str() != Some("Swatinem/rust-cache@v2") {
                continue;
            }
            let save_if = match &step["with"]["save-if"] {
                Yaml::String(s) => Some(s.trim().to_owned()),
                _ => None,
            };
            out.push((id.clone(), save_if));
        }
    }
    out
}

/// Issue #220 (KP-104), deliverable 3(a): every rust-cache step in ci.yml saves only on `main`.
#[test]
fn every_rust_cache_step_saves_only_on_main() {
    let steps = rust_cache_save_ifs("ci.yml");
    assert!(
        steps.len() >= 6,
        "ci.yml lost its rust-cache steps: {steps:?}"
    );
    // Every job that uses rust-cache is covered by the YAML walk above.
    for j in ci().jobs() {
        if j.uses().iter().any(|u| u == "Swatinem/rust-cache@v2") {
            assert!(
                steps.iter().any(|(id, _)| *id == j.id),
                "job `{}` uses rust-cache but its step was not found",
                j.id
            );
        }
    }
    for (id, save_if) in &steps {
        assert_eq!(
            save_if.as_deref(),
            Some(SAVE_ONLY_ON_MAIN),
            "job `{id}`: the rust-cache step must save only on main (issue #220)"
        );
    }
}

/// Issue #220 (KP-104), deliverable 1: the other cargo workflows' rust-cache steps also save
/// only on `main`.
#[test]
fn other_workflows_rust_cache_steps_save_only_on_main() {
    for file in ["spikes.yml", "windowed.yml", "rules-wasm.yml", "soak.yml"] {
        let steps = rust_cache_save_ifs(file);
        assert!(!steps.is_empty(), "{file} has no rust-cache step");
        for (id, save_if) in &steps {
            assert_eq!(
                save_if.as_deref(),
                Some(SAVE_ONLY_ON_MAIN),
                "{file} job `{id}`: the rust-cache step must save only on main (issue #220)"
            );
        }
    }
}

/// Issue #220 (KP-104), deliverable 3(b): the gpu-tests-cross build and test budgets reserve
/// 5 min for the cache save on a miss and 1 min on an exact hit, and stay in step. Issue #433
/// (KP-185): `JOB_TIMEOUT_MIN` and the job cap are 60.
#[test]
fn gpu_tests_cross_budgets_reserve_five_minutes_on_a_miss_and_one_on_a_hit() {
    use yaml_rust2::YamlLoader;
    let docs = YamlLoader::load_from_str(&workflow_text("ci.yml")).expect("ci.yml parses");
    let steps = docs[0]["jobs"]["gpu-tests-cross"]["steps"]
        .as_vec()
        .expect("gpu-tests-cross has steps")
        .clone();
    let want = r#"if [ "$CACHE_HIT" = "true" ]; then reserve=1; else reserve=5; fi"#;
    for name in ["Build-step budget", "Test-step budget"] {
        let step = steps
            .iter()
            .find(|s| s["name"].as_str() == Some(name))
            .unwrap_or_else(|| panic!("gpu-tests-cross has no `{name}` step"));
        let script = step["run"].as_str().expect("budget step has a script");
        let reserves: Vec<&str> = script
            .lines()
            .map(str::trim)
            .filter(|l| l.contains("reserve="))
            .collect();
        assert_eq!(
            reserves,
            vec![want],
            "`{name}`: exactly one reserve line, 5 min on a miss and 1 on a hit (issue #220)"
        );
        assert_eq!(
            step["env"]["JOB_TIMEOUT_MIN"].as_str(),
            Some("60"),
            "{name} (issue #433: equals the 60-minute job cap)"
        );
    }
    // Deliverable 3(c), amended by issue #433: the job cap is 60 minutes (cold-cache path).
    let cap = job("gpu-tests-cross")
        .timeout_minutes()
        .expect("timeout-minutes");
    assert_eq!(
        cap, 60,
        "gpu-tests-cross timeout-minutes = {cap} (issue #433)"
    );
}

/// Issue #393 (KP-169): checks the gpu-tests-cross headroom invariants on a ci.yml text.
/// Returns the first violated invariant, if any.
fn gpu_tests_cross_headroom_violation(text: &str) -> Option<String> {
    use yaml_rust2::YamlLoader;
    let docs = YamlLoader::load_from_str(text).ok()?;
    let j = &docs[0]["jobs"]["gpu-tests-cross"];
    for var in ["CARGO_PROFILE_DEV_DEBUG", "CARGO_PROFILE_TEST_DEBUG"] {
        if j["env"][var].as_str() != Some("0") {
            return Some(format!("{var} must be \"0\""));
        }
    }
    let cap = j["timeout-minutes"].as_i64()?;
    if cap != 60 {
        return Some(format!(
            "job timeout-minutes is {cap}, must be 60 (issue #433)"
        ));
    }
    // Each binary runs on every OS. Nextest hashes the test name, so
    // checking the entire set of partition indices proves no gaps or overlap.
    let matrix = &j["strategy"]["matrix"];
    if matrix.as_hash().map(|m| m.len()) != Some(1) {
        return Some("unexpected GPU matrix selector".into());
    }
    let mut partitions = Vec::new();
    for leg in matrix["include"].as_vec().into_iter().flatten() {
        let platform = (
            leg["os"].as_str(),
            leg["target"].as_str(),
            leg["adapter"].as_str(),
            leg["wgpu_backend"].as_str(),
        );
        let system = match platform {
            (
                Some("windows-latest"),
                Some("x86_64-pc-windows-msvc"),
                Some("WARP"),
                Some("dx12"),
            ) => "windows",
            (Some("macos-latest"), Some("aarch64-apple-darwin"), Some("Metal"), Some("metal")) => {
                "macos"
            }
            _ => return Some("unexpected GPU platform".into()),
        };
        partitions.push((system, leg["shard"].as_str().unwrap_or_default()));
    }
    partitions.sort_unstable();
    if partitions
        != [
            ("macos", "1/1"),
            ("windows", "1/3"),
            ("windows", "2/3"),
            ("windows", "3/3"),
        ]
    {
        return Some(format!("incomplete GPU test partitions: {partitions:?}"));
    }
    let steps = j["steps"].as_vec()?;
    for name in ["Build-step budget", "Test-step budget"] {
        let step = steps.iter().find(|s| s["name"].as_str() == Some(name))?;
        if step["env"]["JOB_TIMEOUT_MIN"].as_str() != Some(cap.to_string().as_str()) {
            return Some(format!(
                "`{name}` JOB_TIMEOUT_MIN differs from the job timeout"
            ));
        }
    }
    let test_cmd = "cargo nextest run --profile default -p pin_render --features gpu-tests -p pin_audio -p pin_app --partition hash:${{ matrix.shard }}";
    let build_cmd =
        "cargo nextest run --no-run -p pin_render --features gpu-tests -p pin_audio -p pin_app"
            .to_owned();
    let find_run = |cmd: &str| {
        steps
            .iter()
            .find(|s| s["run"].as_str().map(str::trim) == Some(cmd))
    };
    let build = match find_run(&build_cmd) {
        Some(b) => b,
        None => return Some("the --no-run build command is missing".into()),
    };
    if find_run(test_cmd).is_none() {
        return Some("the test command is missing".into());
    }
    match build["timeout-minutes"].as_str() {
        Some(t) if t.contains("build_budget.outputs.minutes") => {}
        _ => return Some("the build step lost its own budgeted timeout-minutes".into()),
    }
    for cmd in [test_cmd, build_cmd.as_str()] {
        for bad in ["--skip", "--exclude", "--ignored"] {
            if cmd.contains(bad) {
                return Some(format!("`{cmd}` must not contain {bad} (R10)"));
            }
        }
    }
    None
}

/// Issue #393 (KP-169): gpu-tests-cross builds with debug info 0 for headroom, keeps
/// the budget steps, and runs every GPU test (no skip/exclude/ignored). Issue #433 (KP-185):
/// the job cap is 60 minutes, and both budget steps' `JOB_TIMEOUT_MIN` equal it.
#[test]
fn gpu_tests_cross_headroom_debug_zero_cap_and_full_test_run_kp169() {
    let text = workflow_text("ci.yml");
    assert_eq!(gpu_tests_cross_headroom_violation(&text), None);

    // Build step's own timeout is below the job's (its budget is clamped to MAX_BUILD_MIN 32).
    let cap = job("gpu-tests-cross").timeout_minutes().expect("timeout");
    assert_eq!(cap, 60, "#433 sets the 60-minute cap");
    assert!(text.contains("MAX_BUILD_MIN: \"32\""));
    assert!(32 < cap);

    // Mutations are caught.
    let m = text.replacen(
        "CARGO_PROFILE_DEV_DEBUG: \"0\"",
        "CARGO_PROFILE_DEV_DEBUG: line-tables-only",
        1,
    );
    assert!(
        gpu_tests_cross_headroom_violation(&m).is_some(),
        "debug var mutation"
    );
    let at = text.find("\n  gpu-tests-cross:").expect("job present");
    let (head, tail) = text.split_at(at);
    for (from, to) in [
        (r#"shard: "2/3""#, r#"shard: "1/3""#),
        (r#"shard: "3/3""#, ""),
        (r#"shard: "1/1""#, r#"shard: "1/2""#),
        (r#"shard: "1/3""#, r#"shard: "1/3 --skip x""#),
    ] {
        let m = format!("{head}{}", tail.replacen(from, to, 1));
        assert_ne!(m, text, "cross partition mutation applied");
        assert!(
            gpu_tests_cross_headroom_violation(&m).is_some(),
            "partition mutation {from} -> {to}"
        );
    }
    // Issue #433: lowering the cap back to 45 or raising it to 90 is caught, and so is a
    // JOB_TIMEOUT_MIN of 45 in either budget step alone.
    for (from, to) in [
        ("    timeout-minutes: 60\n", "    timeout-minutes: 45\n"),
        ("    timeout-minutes: 60\n", "    timeout-minutes: 90\n"),
    ] {
        let m = format!("{head}{}", tail.replacen(from, to, 1));
        assert_ne!(m, text, "cap mutation {to:?} applied");
        assert!(
            gpu_tests_cross_headroom_violation(&m).is_some(),
            "cap mutation {to:?}"
        );
    }
    for nth in 0..2 {
        let needle = "          JOB_TIMEOUT_MIN: \"60\"\n";
        let at = tail
            .match_indices(needle)
            .nth(nth)
            .map(|(i, _)| i)
            .expect("two JOB_TIMEOUT_MIN lines");
        let m = format!(
            "{head}{}          JOB_TIMEOUT_MIN: \"45\"\n{}",
            &tail[..at],
            &tail[at + needle.len()..]
        );
        assert!(
            gpu_tests_cross_headroom_violation(&m).is_some(),
            "JOB_TIMEOUT_MIN 45 mutation in budget step {nth}"
        );
    }
    let m = format!(
        "{head}{}",
        tail.replacen(
            "run: cargo nextest run --profile default -p pin_render --features gpu-tests -p pin_audio -p pin_app --partition hash:${{ matrix.shard }}\n",
            "run: cargo nextest run --profile default -p pin_render --features gpu-tests -p pin_audio -p pin_app --partition hash:${{ matrix.shard }} --skip x\n",
            1,
        )
    );
    assert!(
        gpu_tests_cross_headroom_violation(&m).is_some(),
        "skip mutation"
    );
}

/// PROCESS.md P5 unit gate item 1, KP-059 / DEVELOPMENT.md CI: the clippy job (whose Linux leg
/// installs the SDL3 build prerequisites) builds the rustdoc with warnings denied, twice, on
/// Linux only. KP-135 (#292) requires the entire workspace, including pin_app.
#[test]
fn clippy_job_builds_rustdoc_with_warnings_denied_on_linux_only() {
    let j = job("clippy");
    for (cmd, name) in [
        ("cargo doc --workspace --no-deps", "workspace"),
        (
            "cargo doc -p pin_audio --no-deps --no-default-features",
            "pin_audio no default features",
        ),
    ] {
        let flags = j
            .step_env(cmd, "RUSTDOCFLAGS")
            .unwrap_or_else(|| panic!("clippy: no `{cmd}` step with RUSTDOCFLAGS in env ({name})"));
        assert!(flags.contains("-D warnings"), "RUSTDOCFLAGS = {flags:?}");
        let text = job_text("clippy");
        let at = text.find(&format!("run: {cmd}\n")).expect("step text");
        let step_start = text[..at].rfind("      - name:").expect("step name");
        assert!(
            text[step_start..at].contains("if: runner.os == 'Linux'"),
            "`{cmd}` must be Linux-only"
        );
    }
    assert!(
        !j.script().contains("--exclude"),
        "the rustdoc build must cover the entire workspace"
    );
    assert!(
        !j.script().contains("--document-private-items"),
        "rustdoc must not document private items"
    );
}

/// PROCESS.md P5 unit gate item 1, KP-059 / DEVELOPMENT.md CI: the fmt job shellchecks every
/// tracked `*.sh` except `third_party/` (`target/` is untracked), on Linux only.
#[test]
fn fmt_job_shellchecks_every_shell_script_on_linux_only() {
    let j = job("fmt");
    let script = j.script();
    assert!(
        script.contains("shellcheck --version"),
        "prints the version"
    );
    let line = script
        .lines()
        .find(|l| l.contains("xargs") && l.contains("shellcheck"))
        .expect("a `... | xargs shellcheck` line");
    assert!(
        line.contains("git ls-files") && line.contains("'*.sh'"),
        "{line}"
    );
    assert!(
        line.contains("third_party/"),
        "third_party excluded: {line}"
    );
    assert!(
        !script.contains("shellcheck -S") && !script.contains("--severity"),
        "default severity"
    );
    let text = job_text("fmt");
    let at = text.find("shellcheck --version").expect("step");
    let step_start = text[..at].rfind("      - name:").expect("step name");
    assert!(
        text[step_start..at].contains("if: runner.os == 'Linux'"),
        "shellcheck step must be Linux-only"
    );
    assert!(j.covers(Os::Linux) && !j.covers(Os::Windows) && !j.covers(Os::Macos));
}

/// PROCESS.md P5 unit gate item 1, KP-059 / DEVELOPMENT.md CI: the rustdoc and shellcheck
/// steps add no job. The id set and `pr-checks` needs now also name `web-audio-browser`
/// (#252), the only job added since.
#[test]
fn kp059_adds_no_job_and_leaves_pr_checks_needs_unchanged() {
    let mut ids: Vec<String> = ci().jobs().into_iter().map(|j| j.id).collect();
    ids.sort();
    let mut want: Vec<String> = [
        "changes",
        "core-tests",
        "core-tests-cross",
        "gpu-tests",
        "gpu-tests-cross",
        "clippy",
        "clippy-cross",
        "fmt",
        "replay-hash",
        "replay-hash-aarch64",
        "replay-hash-cross",
        "gate-a1",
        "coverage",
        "dof-bridge",
        "web-audio-browser",
        "citation-guard",
        "pr-checks",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    want.sort();
    assert_eq!(ids, want, "job id set");
    let mut needs = job("pr-checks").needs();
    needs.sort();
    let mut want: Vec<String> = PR_SET.iter().map(|s| (*s).to_owned()).collect();
    want.sort();
    assert_eq!(needs, want, "pr-checks needs");
}

/// PROCESS.md P5 unit gate item 1, KP-059 / DEVELOPMENT.md CI: the `core-tests` comment no
/// longer claims that only pin_app uses sdl3 (pin_audio, behind its `sdl` feature, does too).
#[test]
fn core_tests_sdl_comment_names_every_sdl3_user() {
    let text = workflow_text("ci.yml");
    assert!(
        !text.contains("only pin_app uses sdl3"),
        "stale sdl3 comment still present"
    );
    for id in ["core-tests", "core-tests-cross"] {
        let t = job_text(id);
        assert!(
            t.contains("pin_audio") && t.contains("`sdl`"),
            "{id}: sdl3 comment must name pin_audio and its `sdl` feature flag"
        );
    }
}

/// The `include:` legs of the coverage matrix as `(leg, crate, select tokens)`, read from the raw
/// job text (the `select:` folded scalar holds the cargo target flags).
fn coverage_include_legs() -> Vec<(String, String, Vec<String>)> {
    let text = job_text("coverage");
    let mut legs: Vec<(String, String, Vec<String>)> = Vec::new();
    let mut in_select = false;
    for l in text.lines() {
        let t = l.trim();
        if let Some(c) = t.strip_prefix("- crate:") {
            legs.push((String::new(), c.trim().to_string(), Vec::new()));
            in_select = false;
        } else if let Some(n) = t.strip_prefix("leg:") {
            legs.last_mut().expect("leg inside include").0 = n.trim().to_string();
            in_select = false;
        } else if t.starts_with("select:") {
            in_select = true;
        } else if in_select && t.starts_with("--") {
            legs.last_mut()
                .expect("select inside include")
                .2
                .push(t.to_string());
        } else {
            in_select = false;
        }
    }
    legs
}

/// KP-115 / #244, KP-160 / #379;; PROCESS.md P5 unit gate step 4:
/// `coverage` is a per-crate matrix over exactly the seven GPU-free core crates: six in the inline
/// `crate: [..]` list, and `pin_sim` through `include:` legs (requirement 4 of #379: the same
/// property in the new shape), so no leg approaches the timeout.
#[test]
fn coverage_is_a_per_crate_matrix_over_the_core_crates() {
    let text = job_text("coverage");
    assert!(
        text.contains("\n    strategy:"),
        "coverage needs a strategy:\n{text}"
    );
    let line = text
        .lines()
        .find(|l| l.trim_start().starts_with("crate: ["))
        .unwrap_or_else(|| panic!("coverage matrix needs a `crate:` list:\n{text}"));
    let inner = line
        .split_once('[')
        .and_then(|(_, r)| r.split_once(']'))
        .unwrap_or_else(|| panic!("crate list must be inline `[..]`: {line}"))
        .0;
    let mut got: Vec<String> = inner.split(',').map(|c| c.trim().to_string()).collect();
    got.extend(coverage_include_legs().into_iter().map(|l| l.1));
    got.sort_unstable();
    got.dedup();
    let mut want: Vec<&str> = CORE.to_vec();
    want.sort_unstable();
    assert_eq!(got, want, "coverage matrix crates");
    assert!(
        coverage_include_legs().iter().all(|l| l.1 == "pin_sim"),
        "only pin_sim is split into include legs"
    );
}

/// KP-115 / #244, KP-160 / #379;; PROCESS.md P5 unit gate step 4: one
/// failing leg must not cancel the others, and each leg builds exactly one crate (the command is
/// `cargo llvm-cov --summary-only -p ${{ matrix.crate }}` plus the leg's `matrix.select`).
#[test]
fn coverage_legs_do_not_fail_fast_and_run_one_crate_each() {
    let text = job_text("coverage");
    assert!(
        text.contains("fail-fast: false"),
        "coverage needs `fail-fast: false`:\n{text}"
    );
    let script = job("coverage").script();
    let lines = cargo_lines(&script, "llvm-cov");
    assert_eq!(lines.len(), 1, "one llvm-cov command per leg: {script}");
    assert!(
        normalize_script(&script).contains("cargo llvm-cov --summary-only -p ${{ matrix.crate }}"),
        "leg must run `cargo llvm-cov --summary-only -p ${{{{ matrix.crate }}}}`:\n{script}"
    );
    assert_eq!(
        script.matches(" -p ").count(),
        1,
        "no leg may build more than one crate:\n{script}"
    );
}

/// KP-160 / #379;; PROCESS.md P5 unit gate step 4: the `pin_sim` legs together cover every
/// test target exactly once: each `crates/pin_sim/tests/*.rs` file (a target; subdirectories are
/// helpers unless they hold a `main.rs`) is in exactly one leg's `--test` list, the lib and bin
/// unit tests are in exactly one leg, and no leg names a target that does not exist. A new test
/// file fails this until it is placed in a leg.
#[test]
fn coverage_pin_sim_legs_partition_every_test_target() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../crates/pin_sim/tests");
    let mut targets: Vec<String> = Vec::new();
    for e in std::fs::read_dir(&root).expect("crates/pin_sim/tests") {
        let p = e.expect("dir entry").path();
        if p.is_file() && p.extension().is_some_and(|x| x == "rs") {
            targets.push(p.file_stem().unwrap().to_string_lossy().into_owned());
        } else if p.is_dir() {
            assert!(
                !p.join("main.rs").exists(),
                "{} is a directory target; add it to this test and the legs",
                p.display()
            );
        }
    }
    targets.sort_unstable();
    let legs: Vec<_> = coverage_include_legs()
        .into_iter()
        .filter(|l| l.1 == "pin_sim")
        .collect();
    assert!(legs.len() >= 2, "pin_sim must be split into 2+ legs");
    let mut names: Vec<&str> = legs.iter().map(|l| l.0.as_str()).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), legs.len(), "pin_sim legs need unique names");
    let mut named: Vec<String> = Vec::new();
    let (mut libs, mut bins) = (0, 0);
    for (leg, _, sel) in &legs {
        for tok in sel {
            if let Some(n) = tok.strip_prefix("--test ") {
                named.push(n.trim().to_string());
            } else if tok == "--lib" {
                libs += 1;
            } else if tok == "--bin pin_sim" {
                bins += 1;
            } else {
                panic!("leg {leg}: unexpected selection `{tok}`");
            }
        }
    }
    named.sort_unstable();
    assert_eq!(libs, 1, "lib unit tests must be in exactly one leg");
    assert_eq!(bins, 1, "bin unit tests must be in exactly one leg");
    let mut dups = named.clone();
    dups.dedup();
    assert_eq!(dups, named, "a target is selected by more than one leg");
    assert_eq!(
        named, targets,
        "pin_sim legs' `--test` selections must equal crates/pin_sim/tests/*.rs"
    );
}

/// KP-115 / #244, KP-160 / #379;; PROCESS.md P5 unit gate step 4:
/// `coverage` stays non-gating, skips pull requests, and its per-leg timeout is at most 40
/// minutes (every leg is predicted at about 20 minutes or less, at least 25 % headroom; pin_sim
/// was 22-27 min before the split; repo cap 45; and "#379 KP-160").
#[test]
fn coverage_stays_non_gating_skips_prs_and_has_headroom() {
    let text = job_text("coverage");
    assert!(
        text.contains("continue-on-error: true"),
        "coverage must be non-gating"
    );
    let j = job("coverage");
    assert!(skips_pull_requests(&j), "coverage must skip pull requests");
    for other in ci().jobs() {
        assert!(
            !other.needs().iter().any(|n| n == "coverage"),
            "job `{}` must not depend on coverage",
            other.id
        );
    }
    let t = j.timeout_minutes().expect("integer timeout-minutes");
    assert!(
        (1..=40).contains(&t),
        "coverage leg timeout {t} must be at most 40 (pin_sim legs are split; repo cap 45)"
    );
}

/// KP-115 / #244, KP-160 / #379: every coverage leg has its own cache
/// key (`matrix.leg`, falling back to `matrix.crate`), so legs do not overwrite each other's
/// cache; saving stays on `main` only.
#[test]
fn coverage_cache_is_keyed_per_leg_and_saved_only_on_main() {
    let text = job_text("coverage");
    assert!(
        text.contains("key: coverage-${{ matrix.leg || matrix.crate }}"),
        "coverage cache key must contain matrix.leg and matrix.crate:\n{text}"
    );
    assert!(
        text.contains("name: coverage (${{ matrix.leg || matrix.crate }}, non-gating)"),
        "coverage leg names must be unique and readable:\n{text}"
    );
    assert!(
        text.contains(&format!("save-if: {SAVE_ONLY_ON_MAIN}")),
        "coverage cache must save only on main"
    );
}

#[test]
fn kp_138_core_tests_linux_runs_lua_src_clippy_and_unit_tests_and_workspace_excludes_it() {
    // KP-138: the vendored lua-src crate is a standalone package, so its unit tests need their own steps.
    let text = job_text("core-tests");
    let lines: Vec<&str> = text.lines().collect();
    for (needle, sub) in [
        (
            "cargo clippy --manifest-path third_party/lua-src/Cargo.toml --all-targets -- -D warnings",
            "clippy",
        ),
        (
            "cargo test --manifest-path third_party/lua-src/Cargo.toml",
            "test",
        ),
    ] {
        let idx = lines
            .iter()
            .position(|l| l.trim_start().strip_prefix("run:").map(str::trim) == Some(needle))
            .unwrap_or_else(|| panic!("core-tests has no `{needle}` step"));
        assert!(!cargo_lines(needle, sub).is_empty());
        let step_start = lines[..idx]
            .iter()
            .rposition(|l| l.trim_start().starts_with("- "))
            .expect("step start");
        assert!(
            lines[step_start..idx]
                .iter()
                .any(|l| l.trim() == "if: runner.os == 'Linux'"),
            "`{needle}` must be guarded by `if: runner.os == 'Linux'`"
        );
    }
    let root = std::fs::read_to_string(repo_root().join("Cargo.toml")).expect("root Cargo.toml");
    let doc: toml::Table = root.parse().expect("root Cargo.toml parses");
    let exclude = doc["workspace"]["exclude"]
        .as_array()
        .expect("workspace.exclude");
    assert!(
        exclude
            .iter()
            .any(|v| v.as_str() == Some("third_party/lua-src")),
        "workspace.exclude must contain third_party/lua-src: {exclude:?}"
    );
}

/// Gate #163 round 13 (deferred, #246 / KP-116), deliverable 1: when less than 1 minute remains
/// for the gpu-tests-cross build, the `build_budget` step fails before the build with an
/// `::error::` line instead of clamping the timeout up to 1 minute; the upper clamp stays.
#[test]
fn gpu_tests_cross_build_budget_fails_early_instead_of_clamping_to_one_minute() {
    use yaml_rust2::YamlLoader;
    let docs = YamlLoader::load_from_str(&workflow_text("ci.yml")).expect("ci.yml parses");
    let steps = docs[0]["jobs"]["gpu-tests-cross"]["steps"]
        .as_vec()
        .expect("gpu-tests-cross has steps")
        .clone();
    let step = steps
        .iter()
        .find(|s| s["id"].as_str() == Some("build_budget"))
        .expect("gpu-tests-cross has the build_budget step");
    let script = step["run"].as_str().expect("build_budget has a script");
    let lines: Vec<&str> = script.lines().map(str::trim).collect();
    assert!(
        !lines.contains(&r#"if [ "$minutes" -lt 1 ]; then minutes=1; fi"#)
            && !script.contains("minutes=1;")
            && !script.contains("minutes=1\n"),
        "the clamp of the build budget up to 1 minute must be gone"
    );
    let lt = lines
        .iter()
        .position(|l| l.starts_with(r#"if [ "$minutes" -lt 1 ]"#))
        .expect("a `minutes -lt 1` branch exists");
    assert!(
        lines[lt + 1..]
            .iter()
            .take(3)
            .any(|l| l.starts_with("echo \"::error::")),
        "the failing branch prints an ::error:: line"
    );
    assert!(
        lines[lt + 1..].iter().take(3).any(|l| *l == "exit 1"),
        "the failing branch exits 1"
    );
    let output = lines
        .iter()
        .position(|l| l.contains(r#">> "$GITHUB_OUTPUT""#))
        .expect("the step writes its output");
    assert!(lt < output, "the failure precedes the output");
    assert!(
        lines.contains(
            &r#"if [ "$minutes" -gt "$MAX_BUILD_MIN" ]; then minutes=$MAX_BUILD_MIN; fi"#
        ),
        "the MAX_BUILD_MIN upper clamp stays"
    );
}

/// KP-152 / #348; CI requirements: the Windows and macOS `core-tests-cross` job
/// keeps its 45-minute headroom with line-table-only debug info, and builds the test binaries in
/// a step of its own (timeout below the job's, cache saved on failure) before running them.
#[test]
fn core_tests_cross_has_headroom_line_tables_and_a_separate_build_step() {
    let text = job_text("core-tests-cross");
    for key in ["CARGO_PROFILE_DEV_DEBUG", "CARGO_PROFILE_TEST_DEBUG"] {
        assert!(
            text.contains(&format!("      {key}: line-tables-only\n")),
            "core-tests-cross must set {key}: line-tables-only in its env:\n{text}"
        );
    }
    assert!(
        text.contains("cache-on-failure: true"),
        "rust-cache must save on failure so a failed build step keeps its cache:\n{text}"
    );
    let build = text
        .find("run: cargo test --no-run --workspace --exclude pin_render --exclude pin_audio --exclude pin_app")
        .expect("a `cargo test --no-run` build step with the GPU-free exclusions");
    let test = text
        .find("run: cargo test --workspace --exclude pin_render --exclude pin_audio --exclude pin_app")
        .expect("the `cargo test (GPU-free crates)` step");
    assert!(
        build < test,
        "the no-run build step must precede the test step"
    );
    let step_timeout: i64 = text[..build]
        .rsplit_once("timeout-minutes: ")
        .and_then(|(_, r)| r.lines().next())
        .and_then(|v| v.trim().parse().ok())
        .expect("the build step has its own timeout-minutes");
    let job_timeout = job("core-tests-cross")
        .timeout_minutes()
        .expect("job timeout");
    assert!(
        (1..job_timeout).contains(&step_timeout),
        "build step timeout {step_timeout} must be below the job timeout {job_timeout}"
    );
    assert!(
        !text.contains("continue-on-error") && !text.contains("--skip"),
        "no test may be skipped or allowed to fail (R10)"
    );
}

/// KP-168 / #387 (CI): the Linux `gpu-tests` job ran out of disk after its tests
/// passed. It gets line-table-only debug info (as `core-tests`, #347, and #205), keeps its
/// `Free disk space (Linux)` step, and reports `df -h /` and `du -sh target` before and after the
/// tests. The test set is unchanged (R10).
#[test]
fn gpu_tests_has_line_tables_debug_and_disk_reports() {
    let text = job_text("gpu-tests");
    assert!(
        !text.contains("gpu-tests-cross"),
        "job_text(\"gpu-tests\") must stop before the gpu-tests-cross job"
    );
    for key in ["CARGO_PROFILE_DEV_DEBUG", "CARGO_PROFILE_TEST_DEBUG"] {
        assert!(
            text.contains(&format!("      {key}: line-tables-only\n")),
            "gpu-tests must set {key}: line-tables-only in its env:\n{text}"
        );
    }
    let free = text
        .find("- name: Free disk space (Linux)")
        .expect("the Free disk space (Linux) step is kept");
    let cache = text
        .find("Swatinem/rust-cache")
        .expect("the rust-cache step");
    assert!(free < cache, "disk is freed before rust-cache restores");

    // The Linux step runs
    // the same packages and feature under Xvfb with cargo-nextest (default profile, full set).
    let test_line = "xvfb-run -a cargo nextest run --profile default -p pin_render --features gpu-tests -p pin_audio -p pin_app";
    let test = text
        .find(test_line)
        .expect("the Linux xvfb cargo nextest step keeps the GPU test set");
    assert!(
        test_line.contains("--features gpu-tests")
            && test_line.contains("-p pin_render")
            && test_line.contains("-p pin_audio")
            && test_line.contains("-p pin_app"),
        "the GPU test set is unchanged (R10)"
    );

    let step_at = |name: &str| {
        let at = text
            .find(&format!("- name: {name}"))
            .unwrap_or_else(|| panic!("step `{name}` present"));
        let end = text[at + 1..]
            .find("\n      - ")
            .map_or(text.len(), |n| at + 1 + n);
        (at, &text[at..end])
    };
    let (before_at, before) = step_at("Disk report before tests");
    let (after_at, after) = step_at("Disk report after tests");
    assert!(before_at < test, "a disk report precedes the test step");
    assert!(after_at > test, "a disk report follows the test step");
    let after_if = after
        .lines()
        .find(|l| l.trim_start().starts_with("if:"))
        .expect("the after-tests report has an if:");
    assert!(
        after_if.contains("always()"),
        "the after-tests report runs even when the tests fail: {after_if}"
    );
    for (name, step) in [("before", before), ("after", after)] {
        assert!(
            step.contains("df -h /") && step.contains("du -sh target"),
            "the {name}-tests report needs df -h / and du -sh target:\n{step}"
        );
    }
}

/// #551 (KP-253): the `citation-guard` job exists, checks the five deleted file names, runs the
/// citation script, needs nothing and carries no `if:` (so the `changes` filter cannot skip it, and
/// documentation-only pull requests run it), reads the repository only, and `pr-checks` needs it.
#[test]
fn citation_guard_job_checks_files_runs_script_and_gates_pr_checks() {
    let j = job("citation-guard");
    let script = j.script();
    for f in [
        "docs/SPEC.md",
        "docs/HUMAN_QUEUE.md",
        "docs/HUMAN_ACCEPTANCE.md",
        "docs/DECISIONS.md",
        "docs/RUN_LOG.md",
    ] {
        assert!(
            script.contains(f),
            "citation-guard does not check {f}:\n{script}"
        );
    }
    assert!(
        j.run_scripts()
            .iter()
            .any(|s| s.trim() == "python3 -I scripts/citation_check.py"),
        "citation-guard must run `python3 -I scripts/citation_check.py`"
    );
    assert!(
        j.needs().is_empty(),
        "citation-guard must not need `changes`"
    );
    assert_eq!(
        j.condition(),
        None,
        "citation-guard must not be conditional"
    );
    let text = job_text("citation-guard");
    assert!(
        text.contains("permissions:\n      contents: read"),
        "citation-guard needs `permissions: contents: read`"
    );
    assert!(
        job("pr-checks")
            .needs()
            .contains(&"citation-guard".to_owned())
    );
}

/// #551 (KP-253): the file check of `citation-guard` fails when a deleted document exists and
/// passes when none does, run for real in a scratch directory.
#[test]
fn citation_guard_file_check_fails_when_a_deleted_document_reappears() {
    let step = job("citation-guard")
        .raw_run_scripts()
        .into_iter()
        .find(|s| s.contains("docs/SPEC.md"))
        .expect("file check step");
    let dir = std::env::temp_dir().join(format!("kp551_guard_{}", std::process::id()));
    std::fs::create_dir_all(dir.join("docs")).unwrap();
    let run = || {
        std::process::Command::new("bash")
            .arg("-c")
            .arg(&step)
            .current_dir(&dir)
            .output()
            .expect("bash")
            .status
            .code()
    };
    assert_eq!(run(), Some(0), "clean tree must pass");
    for f in [
        "SPEC",
        "HUMAN_QUEUE",
        "HUMAN_ACCEPTANCE",
        "DECISIONS",
        "RUN_LOG",
    ] {
        let p = dir.join("docs").join(format!("{f}.md"));
        std::fs::write(&p, "x").unwrap();
        assert_eq!(run(), Some(1), "docs/{f}.md present must fail");
        std::fs::remove_file(&p).unwrap();
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
