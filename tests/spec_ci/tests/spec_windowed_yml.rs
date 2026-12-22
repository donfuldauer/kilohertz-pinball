//! Structure of `.github/workflows/windowed.yml` (KP-002 #82, gate review
//! finding M9 of #163): triggers, concurrency, permissions, toolchain pin, the
//! windowed steps and the artifact upload, (in their CI form). DEVELOPMENT.md: "`tests/spec_ci`
//! asserts
//! the workflow structure; a workflow change updates it in the same PR."
//!
//! The file covers the jobs of `windowed.yml`: `windowed` (the latency
//! harness) and `vulkan-validation` (#312 KP-141: the windowed GPU targets run once under the
//! Khronos
//! validation layer and fail on any validation error).

use spec_ci::*;
use yaml_rust2::{Yaml, YamlLoader};

fn windowed() -> Workflow {
    Workflow::load("windowed.yml")
}

fn job() -> Job {
    windowed()
        .job("windowed")
        .expect("windowed.yml defines the `windowed` job")
}

fn validation_job() -> Job {
    windowed()
        .job("vulkan-validation")
        .expect("windowed.yml defines the `vulkan-validation` job")
}

fn root_yaml() -> Yaml {
    YamlLoader::load_from_str(&workflow_text("windowed.yml"))
        .expect("windowed.yml parses")
        .remove(0)
}

fn key<'a>(node: &'a Yaml, k: &str) -> &'a Yaml {
    &node[k]
}

/// The steps of the `windowed` job as YAML nodes.
fn steps() -> Vec<Yaml> {
    let root = root_yaml();
    key(key(key(&root, "jobs"), "windowed"), "steps")
        .as_vec()
        .expect("steps is a list")
        .clone()
}

#[test]
fn triggers_are_exactly_pull_request_push_and_workflow_dispatch() {
    let mut t = windowed().triggers();
    t.sort();
    assert_eq!(t, ["pull_request", "push", "workflow_dispatch"]);
}

#[test]
fn pull_request_paths_cover_every_crate_the_lockfile_the_tables_the_scripts_and_the_workflow() {
    let paths = windowed()
        .trigger_paths("pull_request")
        .expect("pull_request has a paths filter");
    assert_eq!(
        paths,
        [
            "crates/**",
            "Cargo.toml",
            "Cargo.lock",
            "tables/**",
            "scripts/windowed/**",
            ".github/workflows/windowed.yml",
        ]
    );
    // pin_app is built from the other crates, so a change deep in one of them
    // (here the simulation loader) must match a listed glob.
    let matches = |file: &str| {
        paths.iter().any(|g| match g.strip_suffix("/**") {
            Some(prefix) => file.starts_with(&format!("{prefix}/")),
            None => file == g,
        })
    };
    assert!(matches("crates/pin_sim/src/load/mod.rs"));
    assert!(matches("Cargo.lock"));
    assert!(matches("scripts/windowed/run.sh"));
    assert!(!matches("docs/AUTHORING.md"));
}

#[test]
fn push_runs_on_main_without_a_path_filter() {
    let wf = windowed();
    assert_eq!(wf.trigger_branches("push"), Some(vec!["main".to_owned()]));
    assert_eq!(wf.trigger_paths("push"), None, "push to main is unfiltered");
}

#[test]
fn concurrency_is_per_ref_per_event_and_cancels_only_pull_requests() {
    let wf = windowed();
    let c = wf.concurrency().expect("workflow-level concurrency");
    assert!(c.is_per_ref(), "group `{}` is not per ref", c.group);
    assert!(c.is_per_event(), "group `{}` is not per event", c.group);
    assert_eq!(
        wf.concurrency_cancel_raw().as_deref(),
        Some("${{ github.event_name == 'pull_request' }}")
    );
}

#[test]
fn concurrency_group_cannot_collide_with_ci_yml() {
    let w = windowed().concurrency().expect("windowed concurrency");
    if let Some(ci) = Workflow::load("ci.yml").concurrency() {
        assert!(
            ci.group != w.group || w.group.contains("github.workflow"),
            "ci.yml and windowed.yml share concurrency group `{}`",
            w.group
        );
    }
    assert!(
        w.group.contains("github.workflow"),
        "group `{}` is not keyed on the workflow name",
        w.group
    );
    // `github.workflow` expands to the workflow's `name:` (its file name when
    // there is none), not to a unique id: equal names would share one group at
    // the same ref and event.
    let effective_name = |file: &str| {
        YamlLoader::load_from_str(&workflow_text(file))
            .unwrap_or_else(|e| panic!("{file} parses: {e}"))
            .remove(0)["name"]
            .as_str()
            .map_or_else(|| file.to_owned(), str::to_owned)
    };
    assert_ne!(
        effective_name("windowed.yml"),
        effective_name("ci.yml"),
        "windowed.yml and ci.yml expand `github.workflow` to the same name, so they share a concurrency group"
    );
}

#[test]
fn permissions_are_contents_read_and_nothing_broader() {
    let root = root_yaml();
    let perms = key(&root, "permissions")
        .as_hash()
        .expect("permissions map");
    assert_eq!(perms.len(), 1, "permissions: {perms:?}");
    assert_eq!(
        key(key(&root, "permissions"), "contents").as_str(),
        Some("read")
    );
    let job_node = key(key(&root, "jobs"), "windowed");
    assert!(
        key(job_node, "permissions").is_badvalue(),
        "the job must not widen permissions"
    );
}

#[test]
fn job_runs_on_linux_with_a_timeout_of_at_most_45_minutes() {
    let j = job();
    assert!(j.covers(Os::Linux), "windowed job does not run on Linux");
    let t = j.timeout_minutes().expect("integer timeout-minutes");
    assert!((1..=45).contains(&t), "timeout-minutes = {t}");
}

#[test]
fn toolchain_is_the_exact_pin_from_versions_toml() {
    let want = format!("dtolnay/rust-toolchain@{}", pinned_toolchain());
    let uses: Vec<String> = job()
        .uses()
        .into_iter()
        .filter(|u| u.starts_with("dtolnay/rust-toolchain@"))
        .collect();
    assert_eq!(uses, [want]);
    let root = root_yaml();
    assert_eq!(
        key(key(&root, "env"), "RUST_VERSION").as_str(),
        Some(pinned_toolchain().as_str())
    );
}

#[test]
fn lavapipe_threads_are_capped_at_two() {
    let root = root_yaml();
    assert_eq!(key(key(&root, "env"), "LP_NUM_THREADS").as_str(), Some("2"));
}

#[test]
fn installs_xvfb_and_xdotool() {
    let apt: Vec<String> = job()
        .run_scripts()
        .into_iter()
        .filter(|s| s.contains("apt-get install"))
        .collect();
    assert_eq!(apt.len(), 1, "one apt-get install step: {apt:?}");
    for pkg in ["xvfb", "xdotool", "mesa-vulkan-drivers"] {
        assert!(
            apt[0].split_whitespace().any(|w| w == pkg),
            "apt install lacks {pkg}: {}",
            apt[0]
        );
    }
}

#[test]
fn runs_the_driver_script_and_the_windowed_verdict_tests() {
    let scripts = job().run_scripts();
    assert!(
        scripts
            .iter()
            .any(|s| s.contains("scripts/windowed/run.sh")),
        "no step runs scripts/windowed/run.sh"
    );
    assert!(
        scripts.iter().any(|s| {
            cargo_lines(s, "test").iter().any(|l| {
                l.contains("--release -p pin_app --test windowed") && !l.contains("--no-run")
            })
        }),
        "no step runs `cargo test --release -p pin_app --test windowed`"
    );
}

#[test]
fn run_step_forces_the_fallback_adapter() {
    assert_eq!(
        job()
            .step_env("scripts/windowed/run.sh", "PIN_FORCE_FALLBACK_ADAPTER")
            .as_deref(),
        Some("1")
    );
}

/// #534 KP-237: one step runs the ball-trail windowed evidence script, right
/// after the grey-box bundle build and right before the verdict unit tests,
/// on the fallback (lavapipe) adapter.
#[test]
fn kp237_trails_step_runs_between_the_bundle_and_the_verdict_tests() {
    let all = steps();
    let name_at = |i: usize| all[i]["name"].as_str().unwrap_or("").to_owned();
    let trail: Vec<usize> = (0..all.len())
        .filter(|&i| {
            all[i]["run"].as_str().is_some_and(|r| {
                r.contains("scripts/windowed/kp237_trails.sh target/kp237_windowed")
            })
        })
        .collect();
    assert_eq!(
        trail.len(),
        1,
        "one step runs scripts/windowed/kp237_trails.sh"
    );
    let i = trail[0];
    assert!(i > 0 && i + 1 < all.len());
    assert_eq!(name_at(i - 1), "Build the grey-box bundle");
    assert_eq!(name_at(i + 1), "Windowed verdict unit tests");
    assert_eq!(
        all[i]["env"]["PIN_FORCE_FALLBACK_ADAPTER"].as_str(),
        Some("1")
    );
}

/// #535 KP-238: the default windowed job runs pacing on lavapipe after
/// building the release app and grey-box bundle, then always uploads its frames.
#[test]
fn kp238_runs_pacing_after_the_builds_and_uploads_the_captures() {
    let all = steps();
    let info = job().step_infos();
    let runs = |step: &StepInfo, command: &str| step.run.lines().any(|line| line == command);
    for event in ["pull_request", "push", "workflow_dispatch"] {
        let active = |step: &StepInfo| match step.condition.as_deref() {
            Some("true") => true,
            Some("false") => false,
            condition => step_runs_for(condition, event, "Linux").unwrap(),
        };
        let pacing: Vec<_> = info
            .iter()
            .enumerate()
            .filter(|(_, s)| {
                runs(s, "scripts/windowed/kp238_pacing.sh target/windowed") && active(s)
            })
            .map(|(i, _)| i)
            .collect();
        assert_eq!(pacing.len(), 1, "one active pacing step on {event}");
        let i = pacing[0];
        assert_eq!(
            all[i]["env"]["PIN_FORCE_FALLBACK_ADAPTER"].as_str(),
            Some("1")
        );
        assert!(
            info[..i].iter().any(|s| {
                cargo_lines(&s.run, "build").iter().any(|line| {
                    line.split_whitespace().any(|flag| flag == "--release")
                        && selected_packages(line).iter().any(|p| p == "pin_app")
                }) && active(s)
            }),
            "pacing needs a prior release build of pin_app on {event}"
        );
        assert!(
            info[..i]
                .iter()
                .any(|s| runs(s, "tables/greybox/build.sh target/greybox") && active(s)),
            "pacing needs a prior grey-box bundle build on {event}"
        );
        assert!(
            all[i + 1..].iter().any(|s| {
                s["uses"]
                    .as_str()
                    .is_some_and(|u| u.starts_with("actions/upload-artifact@"))
                    && s["if"].as_str() == Some("always()")
                    && s["with"]["name"].as_str() == Some("windowed-latency")
                    && s["with"]["path"].as_str().is_some_and(|paths| {
                        paths
                            .lines()
                            .any(|p| p.trim() == "target/windowed/frame_*.png")
                    })
            }),
            "pacing frames must always upload to windowed-latency on {event}"
        );
    }
}

#[test]
fn artifact_windowed_latency_is_uploaded_on_every_outcome() {
    let ups: Vec<Yaml> = steps()
        .into_iter()
        .filter(|s| {
            s["uses"]
                .as_str()
                .is_some_and(|u| u.starts_with("actions/upload-artifact@"))
        })
        .collect();
    assert_eq!(ups.len(), 1, "one upload-artifact step");
    assert_eq!(ups[0]["if"].as_str(), Some("always()"));
    assert_eq!(ups[0]["with"]["name"].as_str(), Some("windowed-latency"));
}

#[test]
fn pr_checks_does_not_need_the_windowed_job() {
    let ci = Workflow::load("ci.yml");
    let pr = ci.job("pr-checks").expect("ci.yml has pr-checks");
    assert!(
        !pr.needs().iter().any(|n| n == "windowed"),
        "pr-checks needs windowed: {:?}",
        pr.needs()
    );
    assert!(
        ci.job("windowed").is_none(),
        "ci.yml must not define windowed"
    );
}

// ---- #312 KP-141: the `vulkan-validation` job ----

/// The `vulkan-validation` job as a YAML node.
fn validation_node() -> Yaml {
    let root = root_yaml();
    let n = key(key(&root, "jobs"), "vulkan-validation").clone();
    assert!(
        !n.is_badvalue(),
        "windowed.yml lacks `jobs.vulkan-validation`"
    );
    n
}

/// The steps of the `vulkan-validation` job as YAML nodes.
fn validation_steps() -> Vec<Yaml> {
    validation_node()["steps"]
        .as_vec()
        .expect("vulkan-validation steps is a list")
        .clone()
}

/// The script of the step that runs the scanner.
fn validation_run_script() -> String {
    let scripts: Vec<String> = validation_job()
        .run_scripts()
        .into_iter()
        .filter(|s| s.contains("vk_validation_check.sh"))
        .collect();
    assert_eq!(
        scripts.len(),
        1,
        "exactly one run step calls scripts/validation/vk_validation_check.sh: {scripts:?}"
    );
    scripts.into_iter().next().unwrap()
}

/// #312 KP-141: the job set of
/// `windowed.yml` also includes the opt-in P5 coverage measurement.
#[test]
fn jobs_are_windowed_validation_and_manual_coverage() {
    let mut ids: Vec<String> = windowed().jobs().into_iter().map(|j| j.id).collect();
    ids.sort();
    assert_eq!(
        ids,
        ["presentation-coverage", "vulkan-validation", "windowed"]
    );
    let root = root_yaml();
    let flag = &root["on"]["workflow_dispatch"]["inputs"]["presentation_coverage"];
    assert_eq!(flag["type"].as_str(), Some("boolean"));
    assert_eq!(flag["default"].as_bool(), Some(false));
    for id in ["windowed", "vulkan-validation"] {
        assert_eq!(
            root["jobs"][id]["if"].as_str(),
            Some("github.event_name != 'workflow_dispatch' || !inputs.presentation_coverage")
        );
    }
    let job = &root["jobs"]["presentation-coverage"];
    assert_eq!(
        job["if"].as_str(),
        Some("github.event_name == 'workflow_dispatch' && inputs.presentation_coverage")
    );
    assert_eq!(job["env"]["PIN_REQUIRE_GPU"].as_str(), Some("1"));
    let commands = job["steps"]
        .as_vec()
        .unwrap()
        .iter()
        .filter_map(|s| s["run"].as_str())
        .collect::<Vec<_>>()
        .join(" ");
    for token in [
        "xvfb-run -a cargo llvm-cov nextest --no-report --locked",
        "-p pin_render -p pin_audio -p pin_app -p pin_web -p pin_web_audio",
        "--features pin_render/gpu-tests",
        "cargo llvm-cov report --json --summary-only",
        "scripts/windowed/coverage.py",
    ] {
        assert!(commands.contains(token), "missing {token}");
    }
}

/// #153. An inherited X11 driver outranks SDL's normal-priority dummy
/// hint. Coverage mixes headless processes and real windows on one Xvfb.
#[test]
fn only_windowed_and_validation_force_x11() {
    let root = root_yaml();
    for id in ["windowed", "vulkan-validation"] {
        assert_eq!(
            root["jobs"][id]["env"]["SDL_VIDEODRIVER"].as_str(),
            Some("x11"),
            "{id} must use the X11 display"
        );
    }
    let coverage = &root["jobs"]["presentation-coverage"];
    for driver in ["SDL_VIDEODRIVER", "SDL_VIDEO_DRIVER"] {
        for scope in [&root, coverage]
            .into_iter()
            .chain(coverage["steps"].as_vec().unwrap())
        {
            assert!(
                scope["env"][driver].is_badvalue(),
                "coverage inherits {driver}"
            );
            assert!(
                !scope["run"].as_str().unwrap_or_default().contains(driver),
                "coverage must let SDL choose the video driver per process"
            );
        }
    }
}

/// #312 KP-141: pinned Ubuntu 26.04
/// runner (the layer version is part of the measurement) and a bounded timeout.
#[test]
fn validation_job_runs_on_ubuntu_2604_linux_with_a_timeout() {
    let j = validation_job();
    assert!(
        j.covers(Os::Linux),
        "vulkan-validation does not run on Linux"
    );
    assert_eq!(
        j.runner_labels(),
        ["ubuntu-26.04"],
        "runs-on must be the pinned ubuntu-26.04"
    );
    let t = j.timeout_minutes().expect("integer timeout-minutes");
    assert!((1..=60).contains(&t), "timeout-minutes = {t}");
}

/// #312 KP-141: the layer, Xvfb and
/// lavapipe are installed, and the installed layer version is printed.
#[test]
fn validation_job_installs_the_layer_and_xvfb() {
    let scripts = validation_job().run_scripts();
    let apt: Vec<&String> = scripts
        .iter()
        .filter(|s| s.contains("apt-get install"))
        .collect();
    assert_eq!(apt.len(), 1, "one apt-get install step: {apt:?}");
    for pkg in [
        "vulkan-validationlayers",
        "xvfb",
        "mesa-vulkan-drivers",
        "libvulkan1",
    ] {
        assert!(
            apt[0].split_whitespace().any(|w| w == pkg),
            "apt install lacks {pkg}: {}",
            apt[0]
        );
    }
    assert!(
        scripts
            .iter()
            .any(|s| s.contains("dpkg -s vulkan-validationlayers")),
        "no step prints the layer version with `dpkg -s vulkan-validationlayers`"
    );
}

/// #312 KP-141: the exact toolchain pin.
#[test]
fn validation_job_toolchain_is_the_exact_pin() {
    let uses: Vec<String> = validation_job()
        .uses()
        .into_iter()
        .filter(|u| u.starts_with("dtolnay/rust-toolchain@"))
        .collect();
    assert_eq!(
        uses,
        [format!("dtolnay/rust-toolchain@{}", pinned_toolchain())]
    );
}

/// #312 KP-141: both windowed GPU
/// targets run with the layer enabled, wgpu's own validation and debug
/// messenger off (so the layer prints), the loader's layer trace on (the
/// scanner's no-vacuous-pass marker) and lavapipe forced.
#[test]
fn validation_job_runs_both_targets_under_the_layer() {
    let j = validation_job();
    let scripts = j.run_scripts();
    assert!(
        scripts.iter().any(|s| {
            s.contains("device_loss_window")
                && s.contains("presenter_thread_window")
                && s.contains("--features gpu-tests")
        }),
        "no run script runs device_loss_window and presenter_thread_window with --features gpu-tests"
    );
    for (k, v) in [
        ("VK_LOADER_LAYERS_ENABLE", "*validation*"),
        ("WGPU_VALIDATION", "0"),
        ("PIN_FORCE_FALLBACK_ADAPTER", "1"),
        ("WGPU_BACKEND", "vulkan"),
        ("PIN_REQUIRE_GPU", "1"),
        ("VK_LOADER_DEBUG", "layer"),
        ("WGPU_DEBUG", "0"),
    ] {
        assert_eq!(
            j.step_env("vk_validation_check.sh", k).as_deref(),
            Some(v),
            "the run step's env {k} must be `{v}`"
        );
    }
}

/// #312 KP-141: a validation error,
/// a missing log or a failing target fails the step; nothing swallows it.
#[test]
fn validation_job_fails_on_the_scanner_exit() {
    let script = validation_run_script();
    assert!(
        script.contains("vk_validation_check.sh \"$log\""),
        "the scanner is not given the captured log path: {script}"
    );
    assert!(
        !script.contains("|| true"),
        "the run step swallows an exit code with `|| true`: {script}"
    );
    assert!(
        script.contains("set -uo pipefail"),
        "the run step lacks `set -uo pipefail`: {script}"
    );
    assert!(
        script.contains("status=1"),
        "the run step never records a failure into `status`: {script}"
    );
    assert!(
        script.contains("exit \"$status\""),
        "the run step does not finish with `exit \"$status\"`: {script}"
    );
    let node = validation_node();
    assert!(
        node["continue-on-error"].is_badvalue(),
        "the job has continue-on-error"
    );
    for s in validation_steps() {
        assert!(
            s["continue-on-error"].is_badvalue(),
            "a step has continue-on-error: {s:?}"
        );
    }
}

/// #451 KP-192: Actions invokes
/// bash with errexit. Collect both exits on every iteration, then fail once.
#[test]
fn validation_job_guards_each_failure_under_errexit() {
    let script = validation_run_script();
    let (_, targets) = script
        .split_once("for t in device_loss_window presenter_thread_window; do")
        .expect("validation loop over both targets");
    let (body, tail) = targets.rsplit_once("done").expect("loop end");
    assert!(body.contains("run=0"));
    assert!(body.contains(r#"| tee "$log" || run=$?"#));
    assert!(body.contains("check=0"));
    assert!(body.contains(r#"vk_validation_check.sh "$log" || check=$?"#));
    assert_eq!(tail.trim(), r#"exit "$status""#);
}

/// #312 KP-141: the logs are
/// uploaded whatever the outcome.
#[test]
fn validation_job_uploads_the_logs_always() {
    let ups: Vec<Yaml> = validation_steps()
        .into_iter()
        .filter(|s| {
            s["uses"]
                .as_str()
                .is_some_and(|u| u.starts_with("actions/upload-artifact@"))
        })
        .collect();
    assert_eq!(ups.len(), 1, "one upload-artifact step");
    assert_eq!(ups[0]["if"].as_str(), Some("always()"));
    assert_eq!(
        ups[0]["with"]["name"].as_str(),
        Some("vulkan-validation-logs")
    );
}

/// #312 KP-141: the job keeps the
/// workflow's read-only permissions.
#[test]
fn validation_job_inherits_read_only_permissions() {
    assert!(
        validation_node()["permissions"].is_badvalue(),
        "the validation job must not set its own permissions"
    );
}

/// #312 KP-141: the validation job
/// is separate from the latency harness and does not run its driver.
#[test]
fn validation_job_does_not_run_the_latency_driver() {
    for s in validation_job().run_scripts() {
        assert!(
            !s.contains("scripts/windowed/run.sh"),
            "the validation job runs the latency driver: {s}"
        );
    }
}
