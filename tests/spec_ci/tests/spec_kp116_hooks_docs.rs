//! Issue #246 (KP-116): deferred round-14 process findings. Shell-level tests of the
//! `build_budget` arithmetic and the `commit-msg` hook (temporary git repositories, no network,
//! no sleeping), plus text checks of the pr-watch skill and the README determinism bullet.

use spec_ci::{repo_root, workflow_text};
use std::path::{Path, PathBuf};
use std::process::Command;

fn read(rel: &str) -> String {
    let p = repo_root().join(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("cannot read {}: {e}", p.display()))
}

fn scratch(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("kp116_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn build_budget_script() -> String {
    use yaml_rust2::YamlLoader;
    let docs = YamlLoader::load_from_str(&workflow_text("ci.yml")).expect("ci.yml parses");
    let steps = docs[0]["jobs"]["gpu-tests-cross"]["steps"]
        .as_vec()
        .expect("steps")
        .clone();
    let step = steps
        .iter()
        .find(|s| s["id"].as_str() == Some("build_budget"))
        .expect("build_budget step");
    step["run"].as_str().expect("script").to_string()
}

/// Runs the build_budget script with the 5 min miss reserve and the given job timeout.
///
/// JOB_START is 30 s in the future, so the script sees `date +%s - JOB_START` between -30 and -1
/// for any clock skew under 30 s, and `elapsed = (diff + 59) / 60 + 1 = (29..58) / 60 + 1 = 0 + 1
/// = 1` always (the rounded-up difference never crosses a minute boundary). Then
/// `minutes = JOB_TIMEOUT_MIN - 5 - 1`.
fn run_budget(timeout_min: &str, tag: &str) -> (Option<i32>, String, String) {
    let dir = scratch(tag);
    let out = dir.join("out");
    std::fs::write(&out, "").unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        + 30;
    let r = Command::new("bash")
        .arg("-c")
        .arg(build_budget_script())
        .env("JOB_START", now.to_string())
        .env("JOB_TIMEOUT_MIN", timeout_min)
        .env("CACHE_HIT", "false")
        .env("MAX_BUILD_MIN", "32")
        .env("GITHUB_OUTPUT", &out)
        .output()
        .expect("bash runs");
    let written = std::fs::read_to_string(&out).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    (
        r.status.code(),
        written,
        String::from_utf8_lossy(&r.stdout).into_owned(),
    )
}

/// #246 item 1: plenty of time is clamped to MAX_BUILD_MIN.
#[test]
fn build_budget_with_plenty_of_time_is_capped_at_max_build_min() {
    let (code, out, _) = run_budget("100", "plenty");
    assert_eq!(code, Some(0));
    assert_eq!(out.trim(), "minutes=32");
}

/// #246 item 1: exactly 1 minute left (timeout 7 gives 7 - 5 - 1 = 1) still builds with a 1-minute budget.
#[test]
fn build_budget_with_exactly_one_minute_left_runs_with_one_minute() {
    let (code, out, _) = run_budget("7", "one");
    assert_eq!(code, Some(0));
    assert_eq!(out.trim(), "minutes=1");
}

/// #246 item 1: 0 minutes left fails before the build, with an `::error::` line and no output.
#[test]
fn build_budget_with_zero_minutes_left_fails_early() {
    let (code, out, stdout) = run_budget("6", "zero");
    assert_eq!(code, Some(1), "stdout: {stdout}");
    assert!(stdout.contains("::error::"), "stdout: {stdout}");
    assert!(out.is_empty(), "no minutes output on failure: {out:?}");
}

/// #246 item 2: the missed-gate close-out requires a passing work-verifier on the candidate
/// head; the test-suite fallback stays for report-only runs.
#[test]
fn pr_watch_missed_gate_close_out_requires_a_passing_work_verifier() {
    let text = read(".agents/skills/pr-watch/SKILL.md");
    let flat = text.split_whitespace().collect::<Vec<_>>().join(" ");
    assert!(
        flat.contains("a missed-gate close-out additionally requires a passing `work-verifier` result on the candidate head"),
        "missed-gate close-out must name the work-verifier requirement"
    );
    assert!(
        flat.contains("test and conformance suites alone do not close a missed gate"),
        "test suites alone must not close a missed gate"
    );
    assert!(
        flat.contains("for a standalone report-only run that pushes no fixes and does not merge, passing the applicable test and conformance suites suffices"),
        "the test-suite fallback for report-only runs stays"
    );
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_remove("KILOHERTZ_COAUTHOR")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .expect("git runs");
    assert!(o.status.success(), "git {args:?}: {o:?}");
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// Runs the real hook on `message` in a fresh repository with an agent author, returns the
/// resulting message file.
fn run_hook(message: &str, tag: &str) -> String {
    let dir = scratch(tag);
    git(&dir, &["init", "-q"]);
    git(
        &dir,
        &[
            "config",
            "kilohertz.coauthor",
            "Pat Person <pat@example.com>",
        ],
    );
    let msg = dir.join("MSG");
    std::fs::write(&msg, message).unwrap();
    let hook = repo_root().join(".githooks/commit-msg");
    let o = Command::new("bash")
        .arg(&hook)
        .arg(&msg)
        .current_dir(&dir)
        .env_remove("KILOHERTZ_COAUTHOR")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Claude")
        .env("GIT_AUTHOR_EMAIL", "noreply@anthropic.com")
        .env("GIT_COMMITTER_NAME", "Claude")
        .env("GIT_COMMITTER_EMAIL", "noreply@anthropic.com")
        .output()
        .expect("hook runs");
    assert!(o.status.success(), "hook failed: {o:?}");
    let r = std::fs::read_to_string(&msg).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    r
}

fn trailer_count(msg: &str) -> usize {
    msg.lines()
        .filter(|l| l.starts_with("Co-authored-by: Pat Person <pat@example.com>"))
        .count()
}

/// #246 item 3(a): an existing real trailer for the contributor is not duplicated.
#[test]
fn commit_msg_hook_does_not_duplicate_an_existing_trailer() {
    let m = "[#1] Subject\n\nBody.\n\nCo-authored-by: Pat Person <pat@example.com>\n";
    let r = run_hook(m, "existing");
    assert_eq!(trailer_count(&r), 1, "{r}");
}

/// #246 item 3(b): the email in body prose or a quoted line is not a trailer, so one is added.
#[test]
fn commit_msg_hook_appends_when_the_email_only_appears_in_prose() {
    let m = "[#1] Subject\n\nAsked pat@example.com.\n\nCo-authored-by: Pat Person <pat@example.com> is how it looks\nin the middle of the body.\n\n> Co-authored-by: Pat Person <pat@example.com>\n\nMore text.\n";
    let r = run_hook(m, "prose");
    let last = r.trim_end().lines().last().unwrap();
    assert_eq!(last, "Co-authored-by: Pat Person <pat@example.com>", "{r}");
    assert_eq!(trailer_count(&r), 2, "{r}");
}

/// #246 item 3(c): no trailer at all gets one appended.
#[test]
fn commit_msg_hook_appends_when_there_is_no_trailer() {
    let r = run_hook("[#1] Subject\n\nBody.\n", "none");
    assert_eq!(trailer_count(&r), 1, "{r}");
}

/// #246 item 4: the README determinism bullet separates replay CI checks (which fail) from the
/// report-only soak hashes, in one bullet.
#[test]
fn readme_determinism_bullet_distinguishes_replay_checks_from_report_only_soak() {
    let text = read("README.md");
    let bullets: Vec<&str> = text
        .lines()
        .filter(|l| l.starts_with("- **Determinism:**"))
        .collect();
    assert_eq!(bullets.len(), 1, "one determinism bullet");
    let b = bullets[0];
    assert!(b.contains("replay-hash CI checks fail"), "{b}");
    assert!(b.contains("soak"), "{b}");
    assert!(b.contains("report-only"), "{b}");
    assert!(
        !b.contains("Cross-OS replay hashes are reported by CI but do not fail"),
        "old wording gone"
    );
}
