//! `.github/workflows/auto-assign-pr.yml` must start on a public repository: GitHub's default
//! Actions policy ("Restrict events") blocks `pull_request_target` there, so every run of the
//! old trigger ended in "Startup failure" (https://gh.io/securely-using-pull_request_target).

use spec_ci::*;

/// Workflow text without comment-only lines and trailing comments.
fn code_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(|l| l.split(" #").next().unwrap_or("").trim_end().to_owned())
        .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
        .collect()
}

#[test]
fn auto_assign_triggers_on_pull_request_opened_only() {
    let code = code_lines(&workflow_text("auto-assign-pr.yml")).join("\n");
    let on = code
        .split("\npermissions:")
        .next()
        .expect("on block precedes permissions");
    assert!(
        on.contains("on:\n  pull_request:\n    types: [opened]"),
        "{on}"
    );
    assert!(!code.contains("pull_request_target"), "{code}");
}

#[test]
fn auto_assign_runs_no_pr_code_and_keeps_write_permissions() {
    let code = code_lines(&workflow_text("auto-assign-pr.yml")).join("\n");
    assert!(
        !code.contains("uses:"),
        "no action steps, no checkout:\n{code}"
    );
    assert!(!code.contains("actions/checkout"), "{code}");
    assert!(
        code.contains("\npermissions: {}\n"),
        "workflow-level permissions must be empty:\n{code}"
    );
    let job = code.split("\njobs:\n").nth(1).expect("jobs block");
    let block: Vec<&str> = job
        .split("    permissions:\n")
        .nth(1)
        .expect("job-level permissions")
        .lines()
        .take_while(|l| l.starts_with("      ") && !l.starts_with("       "))
        .map(str::trim)
        .collect();
    assert_eq!(
        block,
        vec!["issues: write", "pull-requests: write"],
        "{code}"
    );
}

#[test]
fn auto_assign_skips_fork_and_dependabot_pull_requests() {
    let code = code_lines(&workflow_text("auto-assign-pr.yml")).join("\n");
    let expected = "    if: >-\n      github.event.pull_request.head.repo.full_name == github.repository \
                    && github.actor != 'dependabot[bot]'";
    assert!(
        code.contains(expected),
        "fork and Dependabot PRs get a read-only token; the job must skip them:\n{code}"
    );
}

#[test]
fn no_workflow_uses_pull_request_target() {
    let dir = repo_root().join(".github/workflows");
    let mut seen = 0;
    for entry in std::fs::read_dir(&dir).expect("workflows dir") {
        let path = entry.expect("entry").path();
        if path.extension().and_then(|e| e.to_str()) != Some("yml") {
            continue;
        }
        seen += 1;
        let text = std::fs::read_to_string(&path).expect("read workflow");
        assert!(
            !code_lines(&text)
                .iter()
                .any(|l| l.contains("pull_request_target")),
            "{} uses pull_request_target, which GitHub's default Actions policy \
             (\"Restrict events\") blocks on public repositories (startup failure)",
            path.display()
        );
    }
    assert!(seen > 0, "no workflows found");
}
