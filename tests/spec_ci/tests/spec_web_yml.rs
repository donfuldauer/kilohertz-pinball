//! Structure of `.github/workflows/web.yml` (#184 KP-090; D43, SPEC §4 Phase 9 `WEB`):
//! REQ-WEB-026 (the POSIX-sh build recipe with pinned tools on Linux, macOS arm64 and macOS
//! x86_64), REQ-WEB-002 / REQ-WEB-003 (Node parity against the committed goldens, alloc check),
//! REQ-WEB-011 / REQ-WEB-012 (module checks and brotli budgets), REQ-WEB-024 (Gate A4: the web
//! checks run in CI and are hard, JavaScriptCore and SpiderMonkey included).
//!
//! Each check is a function of the workflow text, so the mutation tests at the end can show that
//! it rejects a broken copy (the checks cannot pass vacuously).

use std::path::Path;

use spec_ci::*;
use yaml_rust2::{Yaml, YamlLoader};

const WEB_JOBS: [&str; 7] = [
    "changes",
    "web-build",
    "web-build-macos",
    "web-parity",
    "web-engines",
    "web-browser",
    "web-safari-firefox",
];

/// The web path list of the brief (deliverable 1).
const WEB_PATHS: [&str; 24] = [
    "crates/pin_web/**",
    "crates/pin_web_audio/**",
    "crates/pin_audio/**",
    "crates/pin_render/**",
    "crates/pin_app/**",
    "crates/pin_assetgen/**",
    "crates/pin_tablegen/**",
    "third_party/lewton/**",
    "scripts/package.py",
    "physics_defaults.toml",
    "crates/pin_core/**",
    "crates/pin_physics/**",
    "crates/pin_input/**",
    "crates/pin_engine/**",
    "crates/pin_sim/**",
    "crates/pin_script/**",
    "crates/pin_assets/**",
    "third_party/lua-src/**",
    "tables/**",
    "scripts/web/**",
    "Cargo.toml",
    "Cargo.lock",
    "versions.toml",
    ".github/workflows/web.yml",
];

const EVENTS: [&str; 4] = ["pull_request", "push", "schedule", "workflow_dispatch"];

type Check = Result<(), String>;

/// A predicate on a step's (label, run script).
type StepPredicate = dyn Fn(&str, &str) -> bool;

fn text() -> String {
    workflow_text("web.yml")
}

fn root_of(text: &str) -> Yaml {
    YamlLoader::load_from_str(text)
        .map_err(|e| e.to_string())
        .and_then(|mut d| {
            if d.len() == 1 {
                Ok(d.remove(0))
            } else {
                Err(format!("{} YAML documents", d.len()))
            }
        })
        .expect("web.yml parses")
}

fn wf_of(text: &str) -> Workflow {
    Workflow::parse(text).expect("web.yml parses")
}

/// The steps of job `id` as YAML nodes.
fn steps_of(root: &Yaml, id: &str) -> Vec<Yaml> {
    root["jobs"][id]["steps"]
        .as_vec()
        .cloned()
        .unwrap_or_default()
}

fn step_label(s: &Yaml) -> String {
    s["name"]
        .as_str()
        .or_else(|| s["uses"].as_str())
        .unwrap_or("<unnamed>")
        .to_owned()
}

/// Every mapping key anywhere in the document, with the path to it.
fn keys_everywhere(node: &Yaml, path: &str, out: &mut Vec<(String, String)>) {
    match node {
        Yaml::Hash(h) => {
            for (k, v) in h {
                let k = match k {
                    Yaml::String(s) => s.clone(),
                    Yaml::Boolean(b) => b.to_string(),
                    other => format!("{other:?}"),
                };
                out.push((path.to_owned(), k.clone()));
                keys_everywhere(v, &format!("{path}/{k}"), out);
            }
        }
        Yaml::Array(a) => {
            for (i, v) in a.iter().enumerate() {
                keys_everywhere(v, &format!("{path}[{i}]"), out);
            }
        }
        _ => {}
    }
}

// ---- the checks ---------------------------------------------------------------------------------

/// (a) The job list, exactly.
fn check_job_list(text: &str) -> Check {
    let ids: Vec<String> = wf_of(text).jobs().into_iter().map(|j| j.id).collect();
    if ids == WEB_JOBS {
        Ok(())
    } else {
        Err(format!("jobs {ids:?}, expected {WEB_JOBS:?}"))
    }
}

/// (c) No `continue-on-error` anywhere: no key of that name at any depth and not in the text
/// (any value, any step or job; a flow mapping or a comment trick would still show in the text).
fn check_no_continue_on_error(text: &str) -> Check {
    let mut keys = Vec::new();
    keys_everywhere(&root_of(text), "", &mut keys);
    if let Some((p, k)) = keys
        .iter()
        .find(|(_, k)| k.eq_ignore_ascii_case("continue-on-error"))
    {
        return Err(format!("`{k}` at {p}"));
    }
    if text.to_ascii_lowercase().contains("continue-on-error") {
        return Err("the text mentions continue-on-error".into());
    }
    Ok(())
}

/// (d) Every job has a literal `timeout-minutes` in 1..=45.
fn check_timeouts(text: &str) -> Check {
    for j in wf_of(text).jobs() {
        match j.timeout_minutes() {
            Some(t) if (1..=45).contains(&t) => {}
            other => return Err(format!("job {}: timeout-minutes {other:?}", j.id)),
        }
    }
    Ok(())
}

/// (b) Triggers: pull_request (no paths filter: the `changes` job filters), push to main,
/// a weekly schedule, workflow_dispatch.
fn check_triggers(text: &str) -> Check {
    let wf = wf_of(text);
    let mut t = wf.triggers();
    t.sort();
    if t != ["pull_request", "push", "schedule", "workflow_dispatch"] {
        return Err(format!("triggers {t:?}"));
    }
    if wf.trigger_branches("push") != Some(vec!["main".to_owned()]) {
        return Err(format!("push branches {:?}", wf.trigger_branches("push")));
    }
    for ev in ["pull_request", "push"] {
        if wf.trigger_paths(ev).is_some() {
            return Err(format!("{ev} has a paths filter (the changes job filters)"));
        }
    }
    let root = root_of(text);
    let crons = root["on"]["schedule"]
        .as_vec()
        .ok_or("schedule is not a list")?;
    if crons.len() != 1 {
        return Err(format!("{} schedule entries, expected 1", crons.len()));
    }
    let cron = crons[0]["cron"].as_str().ok_or("schedule has no cron")?;
    let f: Vec<&str> = cron.split_whitespace().collect();
    // Weekly: fixed minute and hour, any day of month and month, one day of the week.
    let weekly = f.len() == 5
        && f[0].parse::<u32>().is_ok_and(|m| m < 60)
        && f[1].parse::<u32>().is_ok_and(|h| h < 24)
        && f[2] == "*"
        && f[3] == "*"
        && f[4].parse::<u32>().is_ok_and(|d| d < 7);
    if !weekly {
        return Err(format!("cron `{cron}` is not weekly"));
    }
    Ok(())
}

/// The `WEB_PATHS` list of the changes step.
fn web_paths_of(text: &str) -> Result<Vec<String>, String> {
    let j = wf_of(text).job("changes").ok_or("no changes job")?;
    let list = j
        .step_env("WEB_PATHS", "WEB_PATHS")
        .ok_or("the changes step has no WEB_PATHS env")?;
    Ok(list
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_owned)
        .collect())
}

/// (b) The path list equals the brief's.
fn check_web_paths(text: &str) -> Check {
    let got = web_paths_of(text)?;
    if got == WEB_PATHS {
        Ok(())
    } else {
        Err(format!("WEB_PATHS {got:?}, expected {WEB_PATHS:?}"))
    }
}

/// The legs of `web-build-macos` that run for `event`: the matrix `leg` axis minus the legs the
/// `exclude` expressions select for that event. Only the form
/// `${{ github.event_name == '<event>' && '<leg>' || 'none' }}` (or a literal leg) is understood;
/// anything else is an error, so a rewrite of the exclusion updates this test.
fn macos_legs(text: &str, event: &str) -> Result<Vec<(String, String)>, String> {
    let root = root_of(text);
    let m = &root["jobs"]["web-build-macos"]["strategy"]["matrix"];
    let legs: Vec<String> = m["leg"]
        .as_vec()
        .ok_or("matrix has no `leg` axis")?
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect();
    let mut excluded = Vec::new();
    for ex in m["exclude"].as_vec().map_or(&[][..], Vec::as_slice) {
        let h = ex.as_hash().ok_or("exclude entry is not a mapping")?;
        if h.len() != 1 {
            return Err(format!("exclude entry {ex:?} has other keys than `leg`"));
        }
        let v = ex["leg"].as_str().ok_or("exclude entry without `leg`")?;
        let v = v.trim();
        if let Some(expr) = v
            .strip_prefix("${{")
            .and_then(|r| r.strip_suffix("}}"))
            .map(str::trim)
        {
            let parts: Vec<&str> = expr.split("'").collect();
            // github.event_name == '<ev>' && '<leg>' || 'none'
            let ok = parts.len() == 7
                && parts[0].trim() == "github.event_name =="
                && parts[2].trim() == "&&"
                && parts[4].trim() == "||"
                && parts[5] == "none"
                && parts[6].is_empty();
            if !ok {
                return Err(format!("unsupported exclude expression `{v}`"));
            }
            if parts[1] == event {
                excluded.push(parts[3].to_owned());
            }
        } else {
            excluded.push(v.to_owned());
        }
    }
    // GitHub applies `include` after `exclude`: an include entry whose leg was excluded no longer
    // matches a combination and is added back as a new one. So no `include` may sit next to the
    // `exclude`; the runner is derived from the leg in `runs-on` (checked in `check_macos_legs`).
    if !m["include"].is_badvalue() {
        return Err(
            "web-build-macos: matrix has `include` next to `exclude` (it re-adds excluded legs)"
                .into(),
        );
    }
    Ok(legs
        .into_iter()
        .filter(|l| !excluded.contains(l))
        .map(|l| {
            let os = if l == "intel" { MACOS_INTEL } else { MACOS_ARM };
            (l, os.to_owned())
        })
        .collect())
}

/// Runner labels of the macOS legs.
const MACOS_ARM: &str = "macos-15";
const MACOS_INTEL: &str = "macos-26-intel";
/// The exact `runs-on` expression tying each label to its leg.
const MACOS_RUNS_ON: &str = "${{ matrix.leg == 'intel' && 'macos-26-intel' || 'macos-15' }}";

/// (b, g) arm64 on macos-15 for pull requests, pushes and dispatch; Intel on macos-26-intel for
/// pushes, the weekly schedule and dispatch, never on pull requests.
fn check_macos_legs(text: &str) -> Check {
    let wf = wf_of(text);
    let j = wf.job("web-build-macos").ok_or("no web-build-macos")?;
    let _ = j;
    let root = root_of(text);
    let runs_on = root["jobs"]["web-build-macos"]["runs-on"].as_str();
    if runs_on.map(str::trim) != Some(MACOS_RUNS_ON) {
        return Err(format!(
            "web-build-macos runs-on {runs_on:?}, expected `{MACOS_RUNS_ON}`"
        ));
    }
    if root["jobs"]["web-build-macos"]["strategy"]["fail-fast"].as_bool() != Some(false) {
        return Err("web-build-macos: fail-fast is not false".into());
    }
    let arm = ("arm64".to_owned(), "macos-15".to_owned());
    let intel = ("intel".to_owned(), "macos-26-intel".to_owned());
    for ev in EVENTS {
        let got = macos_legs(text, ev)?;
        let want: Vec<(String, String)> = match ev {
            "pull_request" => vec![arm.clone()],
            "schedule" => vec![intel.clone()],
            _ => vec![arm.clone(), intel.clone()],
        };
        if got != want {
            return Err(format!("{ev}: legs {got:?}, expected {want:?}"));
        }
    }
    Ok(())
}

/// (e) `pr-checks` in ci.yml needs no web job and does not mention one.
fn check_pr_checks(ci_text: &str) -> Check {
    let ci = Workflow::parse(ci_text)?;
    let pr = ci.job("pr-checks").ok_or("ci.yml has no pr-checks")?;
    let needs = pr.needs();
    // `changes` is ci.yml's own job of that name; the web jobs are the other six.
    for web in &WEB_JOBS[1..] {
        if needs.iter().any(|n| n == web) {
            return Err(format!("pr-checks needs {web}"));
        }
    }
    let root = root_of(ci_text);
    let mut out = String::new();
    yaml_rust2::YamlEmitter::new(&mut out)
        .dump(&root["jobs"]["pr-checks"])
        .map_err(|e| e.to_string())?;
    for web in ["web-build", "web-parity", "web-engines"] {
        if out.contains(web) {
            return Err(format!("pr-checks mentions {web}"));
        }
    }
    for j in ci.jobs() {
        if WEB_JOBS[1..].contains(&j.id.as_str()) {
            return Err(format!("ci.yml defines {}", j.id));
        }
    }
    Ok(())
}

/// The `node` pin of scripts/web/tools.lock (equal on every platform).
fn tools_lock_node() -> String {
    let lock = std::fs::read_to_string(repo_root().join("scripts/web/tools.lock")).unwrap();
    let versions: Vec<String> = lock
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .map(|l| l.split_whitespace().collect::<Vec<_>>())
        .filter(|f| f.first() == Some(&"node"))
        .map(|f| f[3].to_owned())
        .collect();
    assert!(!versions.is_empty(), "tools.lock has no node line");
    assert!(
        versions.iter().all(|v| v == &versions[0]),
        "tools.lock node pins differ: {versions:?}"
    );
    versions[0].clone()
}

/// (f) The pinned tool versions.
fn check_pins(text: &str, rust: &str, node: &str) -> Check {
    let root = root_of(text);
    let wf = wf_of(text);
    if root["env"]["RUST_VERSION"].as_str() != Some(rust) {
        return Err(format!(
            "env RUST_VERSION {:?}",
            root["env"]["RUST_VERSION"]
        ));
    }
    if root["env"]["NODE_VERSION"].as_str() != Some(node) {
        return Err(format!(
            "env NODE_VERSION {:?}",
            root["env"]["NODE_VERSION"]
        ));
    }
    for j in wf.jobs() {
        for s in steps_of(&root, &j.id) {
            let Some(u) = s["uses"].as_str() else {
                continue;
            };
            let (name, version) = u
                .split_once('@')
                .ok_or(format!("{}: `{u}` has no version", j.id))?;
            let floating = ["latest", "main", "master", "stable", "nightly", "beta"];
            if floating.contains(&version) || version.is_empty() {
                return Err(format!("{}: unpinned action `{u}`", j.id));
            }
            if name == "dtolnay/rust-toolchain" {
                if version != rust {
                    return Err(format!("{}: `{u}`, expected @{rust}", j.id));
                }
                let targets = s["with"]["targets"].as_str().unwrap_or("");
                if !targets
                    .split([',', ' '])
                    .any(|t| t.trim() == "wasm32-unknown-unknown")
                {
                    return Err(format!(
                        "{}: rust-toolchain without wasm32-unknown-unknown",
                        j.id
                    ));
                }
            }
            if name == "actions/setup-node" {
                let v = match &s["with"]["node-version"] {
                    Yaml::String(v) => v.clone(),
                    other => format!("{other:?}"),
                };
                if v != node {
                    return Err(format!(
                        "{}: setup-node node-version {v}, expected {node}",
                        j.id
                    ));
                }
            }
        }
    }
    // Every job that builds or fetches tools pins the toolchain, Node, the tool cache and
    // rust-cache.
    for id in ["web-build", "web-build-macos", "web-engines"] {
        let uses = wf.job(id).ok_or(format!("no {id}"))?.uses();
        let has = |p: &str| uses.iter().any(|u| u.starts_with(p));
        for p in [
            "dtolnay/rust-toolchain@",
            "actions/setup-node@",
            "Swatinem/rust-cache@",
            "actions/cache@",
        ] {
            if !has(p) {
                return Err(format!("{id} does not use {p}"));
            }
        }
        let keyed = steps_of(&root, id).iter().any(|s| {
            s["uses"]
                .as_str()
                .is_some_and(|u| u.starts_with("actions/cache@"))
                && s["with"]["path"].as_str() == Some("target/web-tools")
                && s["with"]["key"]
                    .as_str()
                    .is_some_and(|k| k.contains("hashFiles('scripts/web/tools.lock')"))
        });
        if !keyed {
            return Err(format!(
                "{id}: no cache of target/web-tools keyed on hashFiles('scripts/web/tools.lock')"
            ));
        }
    }
    let engines_keyed = steps_of(&root, "web-engines").iter().any(|s| {
        s["with"]["key"]
            .as_str()
            .is_some_and(|k| k.contains("hashFiles('scripts/web/engines/engines.lock')"))
    });
    if !engines_keyed {
        return Err("web-engines: no shell cache keyed on engines.lock".into());
    }
    Ok(())
}

/// REQ-WEB-012 / #371: `web-build` and `web-build-macos` remove a stale `target/web/dist`
/// (restored by rust-cache without its `.khz-web-dist` marker) after the cache restore and before
/// `build_web.sh`, so the build always starts from a clean output directory.
fn check_clean_before_build(text: &str) -> Check {
    let root = root_of(text);
    for id in ["web-build", "web-build-macos"] {
        let steps = steps_of(&root, id);
        let pos = |f: &dyn Fn(&Yaml) -> bool| steps.iter().position(f);
        let cache = pos(&|s| {
            s["uses"]
                .as_str()
                .is_some_and(|u| u.starts_with("Swatinem/rust-cache@"))
        })
        .ok_or(format!("{id}: no Swatinem/rust-cache@ step"))?;
        let build = pos(&|s| {
            s["run"]
                .as_str()
                .is_some_and(|r| r.contains("scripts/web/build_web.sh"))
        })
        .ok_or(format!("{id}: no build_web.sh step"))?;
        let clean = pos(&|s| {
            s["run"].as_str().is_some_and(|r| {
                r.contains("rm -rf")
                    && ["target/web/dist", "target/web/dist.log", "target/web/dist.work"]
                        .iter()
                        .all(|p| r.split_whitespace().any(|w| w == *p))
            })
        })
        .ok_or(format!(
            "{id}: no step running `rm -rf target/web/dist target/web/dist.log target/web/dist.work`"
        ))?;
        if !(cache < clean && clean < build) {
            return Err(format!(
                "{id}: the clean step must sit after rust-cache and before build_web.sh \
                 (rust-cache {cache}, clean {clean}, build {build})"
            ));
        }
    }
    Ok(())
}

/// Every occurrence of `scripts/web/<name>.sh` in `script` (code lines only).
fn web_script_calls(script: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for line in script.lines() {
        if line.trim_start().starts_with('#') {
            continue;
        }
        let mut rest = line;
        while let Some(i) = rest.find("scripts/web/") {
            let tail = &rest[i..];
            let end = tail
                .find(|c: char| !(c.is_ascii_alphanumeric() || "_./-".contains(c)))
                .unwrap_or(tail.len());
            let path = &tail[..end];
            if path.ends_with(".sh") {
                out.push((path.to_owned(), rest[..i].to_owned()));
            }
            rest = &tail[end..];
        }
    }
    out
}

/// (g) web-build-macos: every scripts/web/*.sh through `/bin/sh`, no bash, no brew install, no
/// coreutils; the steps in the S11 §7 order; the sha256 step is a report.
fn check_macos_steps(text: &str) -> Check {
    let root = root_of(text);
    let job = &root["jobs"]["web-build-macos"];
    let mut dump = String::new();
    yaml_rust2::YamlEmitter::new(&mut dump)
        .dump(job)
        .map_err(|e| e.to_string())?;
    let lower = dump.to_ascii_lowercase();
    for banned in ["bash", "brew install", "coreutils", "gsha256sum", "gnu-"] {
        if lower.contains(banned) {
            return Err(format!("web-build-macos mentions `{banned}`"));
        }
    }
    if job["defaults"]["run"]["shell"].as_str() != Some("sh") {
        return Err("web-build-macos: defaults.run.shell is not sh".into());
    }
    let steps = steps_of(&root, "web-build-macos");
    let runs: Vec<(String, String)> = steps
        .iter()
        .map(|s| (step_label(s), s["run"].as_str().unwrap_or("").to_owned()))
        .collect();
    let mut calls = 0;
    for (label, run) in &runs {
        if !s_shell_ok(&steps, label) {
            return Err(format!("step `{label}` sets a shell other than sh"));
        }
        for (path, before) in web_script_calls(run) {
            calls += 1;
            if !before.trim_end().ends_with("/bin/sh") || before.ends_with("/bin/sh") {
                return Err(format!(
                    "step `{label}`: `{path}` is not run as `/bin/sh {path}`"
                ));
            }
        }
    }
    if calls < 5 {
        return Err(format!("only {calls} scripts/web/*.sh calls on macOS"));
    }
    // The S11 §7 order.
    let wanted: [(&str, &StepPredicate); 7] = [
        ("Xcode CLT present", &|l: &str, r: &str| {
            l == "Xcode CLT present" && r.trim() == "xcode-select -p"
        }),
        ("fetch_tools.sh", &|_: &str, r: &str| {
            r.contains("/bin/sh scripts/web/fetch_tools.sh")
        }),
        ("build_web.sh", &|_: &str, r: &str| {
            r.contains("/bin/sh scripts/web/build_web.sh")
        }),
        ("check_module.sh", &|_: &str, r: &str| {
            r.contains("/bin/sh scripts/web/check_module.sh")
        }),
        ("Node parity", &|_: &str, r: &str| {
            r.contains("node crates/pin_web/node/parity_node.mjs")
        }),
        ("size_report.sh", &|_: &str, r: &str| {
            r.contains("/bin/sh scripts/web/size_report.sh")
        }),
        ("Module sha256 vs Linux (report)", &|l: &str, _: &str| {
            l == "Module sha256 vs Linux (report)"
        }),
    ];
    let mut at = 0;
    for (what, pred) in wanted {
        match runs[at..].iter().position(|(l, r)| pred(l, r)) {
            Some(p) => at += p + 1,
            None => return Err(format!("macOS step `{what}` missing or out of order")),
        }
    }
    // Node parity: golden mode, required, both artifacts, the 20/20 line, no SKIPPED.
    let parity = steps
        .iter()
        .find(|s| {
            s["run"]
                .as_str()
                .is_some_and(|r| r.contains("parity_node.mjs"))
        })
        .ok_or("no parity step")?;
    if parity["env"]["PIN_WEB_GOLDENS"].as_str() != Some("crates/pin_web/tests/fixtures/goldens")
        || parity["env"]["PIN_REQUIRE_NODE"].as_str() != Some("1")
    {
        return Err("macOS parity step: PIN_WEB_GOLDENS / PIN_REQUIRE_NODE not set".into());
    }
    let pr = parity["run"].as_str().unwrap_or("");
    for needle in [
        "for a in webgpu webgl",
        "'^== parity: 20/20 equal$'",
        "SKIPPED",
        "PIN_WEB_PKG=\"target/web/dist/$a\"",
    ] {
        if !pr.contains(needle) {
            return Err(format!("macOS parity step lacks `{needle}`"));
        }
    }
    if pr.contains("pin_web_headless") {
        return Err("macOS parity step runs a native replay".into());
    }
    // The sha256 report: summary, both verdicts, notice/warning, never a failing exit.
    let sha = steps
        .iter()
        .find(|s| s["name"].as_str() == Some("Module sha256 vs Linux (report)"))
        .ok_or("no sha256 report step")?;
    let run = sha["run"].as_str().unwrap_or("");
    if run.lines().next().map(str::trim) != Some("set +e") {
        return Err("sha256 report: the script does not start with `set +e`".into());
    }
    let code: String = run
        .lines()
        .filter(|l| !l.trim_start().starts_with('#'))
        .collect::<Vec<_>>()
        .join("\n");
    if code
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|w| w == "exit" || w == "false")
    {
        return Err("sha256 report: an `exit`/`false` path".into());
    }
    for needle in [
        "GITHUB_STEP_SUMMARY",
        "verdict=equal",
        "verdict=different",
        "::notice::",
        "::warning::",
        "SHA256SUMS",
        "unavailable",
    ] {
        if !code.contains(needle) {
            return Err(format!("sha256 report lacks `{needle}`"));
        }
    }
    // The comparison uses the Linux web-build artifact.
    let dl = steps
        .iter()
        .find(|s| {
            s["uses"]
                .as_str()
                .is_some_and(|u| u.starts_with("actions/download-artifact@"))
        })
        .ok_or("no download of the Linux artifact")?;
    if dl["with"]["name"].as_str() != Some("web-dist-linux") {
        return Err("macOS downloads another artifact than web-dist-linux".into());
    }
    if !dl["if"]
        .as_str()
        .is_some_and(|c| c.contains("needs.web-build.result == 'success'"))
    {
        return Err("the download runs although web-build did not succeed".into());
    }
    Ok(())
}

fn s_shell_ok(steps: &[Yaml], label: &str) -> bool {
    steps
        .iter()
        .filter(|s| step_label(s) == label)
        .all(|s| s["shell"].is_badvalue() || s["shell"].as_str() == Some("sh"))
}

/// The header comment of a script (its usage text).
fn usage_text(path: &Path) -> String {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .take_while(|l| l.starts_with('#') || l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// (h) Every scripts/web/*.sh and crates/pin_web/node/*.mjs path the workflow runs exists, and
/// every `--flag` given to a script is in that script's usage text.
fn check_entry_points(text: &str) -> Check {
    let root = root_of(text);
    let mut seen_flags: Vec<String> = Vec::new();
    let mut seen_mjs = Vec::new();
    for j in wf_of(text).jobs() {
        for s in steps_of(&root, &j.id) {
            let Some(run) = s["run"].as_str() else {
                continue;
            };
            let run = normalize_script(run);
            for line in run.lines().filter(|l| !l.trim_start().starts_with('#')) {
                let toks: Vec<&str> = line.split_whitespace().collect();
                for (i, tok) in toks.iter().enumerate() {
                    let tok = tok.trim_matches('"');
                    if let Some(rel) = tok.strip_prefix("crates/pin_web/node/") {
                        let p = repo_root().join(tok);
                        if !p.is_file() {
                            return Err(format!("{}: {tok} does not exist", j.id));
                        }
                        seen_mjs.push(rel.to_owned());
                    }
                    if !(tok.starts_with("scripts/web/") && tok.ends_with(".sh")) {
                        continue;
                    }
                    let p = repo_root().join(tok);
                    if !p.is_file() {
                        return Err(format!("{}: {tok} does not exist", j.id));
                    }
                    let usage = usage_text(&p);
                    if !usage.contains(tok) {
                        return Err(format!("{tok}: its usage text does not name it"));
                    }
                    for arg in toks[i + 1..]
                        .iter()
                        .take_while(|a| !["&&", "||", ";", "|", ">", "2>&1"].contains(a))
                    {
                        if arg.starts_with("--") {
                            let flag = arg.split('=').next().unwrap_or(arg);
                            if !usage.contains(flag) {
                                return Err(format!(
                                    "{}: `{tok} {flag}`: {flag} is not in {tok}'s usage text",
                                    j.id
                                ));
                            }
                            seen_flags.push(flag.to_owned());
                        } else if tok.ends_with("run_engines.sh")
                            && !arg.starts_with('-')
                            && !arg.contains('/')
                            && !usage.contains(&format!("run_engines.sh {arg}"))
                        {
                            return Err(format!(
                                "run_engines.sh: subcommand `{arg}` not in its usage"
                            ));
                        }
                    }
                }
            }
        }
    }
    for f in ["--artifact", "--webgpu", "--webgl", "--out"] {
        if !seen_flags.iter().any(|s| s == f) {
            return Err(format!("the workflow never passes {f}"));
        }
    }
    for m in ["parity_node.mjs", "probes_node.mjs", "selftest_node.mjs"] {
        if !seen_mjs.iter().any(|s| s == m) {
            return Err(format!("the workflow never runs {m}"));
        }
    }
    Ok(())
}

/// (i) needs, and job conditions that skip (not fail) when the web paths did not change.
fn check_needs(text: &str) -> Check {
    let wf = wf_of(text);
    for id in WEB_JOBS.iter().copied().skip(1) {
        let j = wf.job(id).ok_or(format!("no {id}"))?;
        let needs = j.needs();
        if !needs.iter().any(|n| n == "changes") {
            return Err(format!("{id} does not need changes"));
        }
        if id != "web-build" && !needs.iter().any(|n| n == "web-build") {
            return Err(format!("{id} does not need web-build"));
        }
        let c = j.condition().unwrap_or_default();
        if !c.contains("needs.changes.outputs.web == 'true'") {
            return Err(format!("{id}: condition `{c}` does not test the web paths"));
        }
        if c.contains("always()") {
            return Err(format!("{id}: always() would also run cancelled runs"));
        }
    }
    let mac = wf.job("web-build-macos").unwrap().condition().unwrap();
    if !mac.contains("!cancelled()") || !mac.contains("needs.changes.result == 'success'") {
        return Err(format!(
            "web-build-macos must run without a successful web-build (report only): `{mac}`"
        ));
    }
    Ok(())
}

/// Runs the `changes` job's script under bash with a stub `git` that lists `files` (or fails),
/// and returns the `web=` output and the stub's recorded arguments. Each call has its own
/// directory, so parallel calls never share files (#380).
fn run_changes(text: &str, event: &str, files: Option<&[&str]>, before: &str) -> (String, String) {
    let wf = wf_of(text);
    let j = wf.job("changes").expect("changes job");
    let script = j
        .raw_run_scripts()
        .into_iter()
        .find(|s| s.contains("GITHUB_OUTPUT"))
        .expect("changes script");
    let paths = j.step_env("WEB_PATHS", "WEB_PATHS").expect("WEB_PATHS");
    let guard = RemoveOnDrop(unique_stub_dir());
    let dir = guard.0.clone();
    // The stub `git` is a shell function defined ahead of the script, not an executable file:
    // exec'ing a file this process just wrote fails with ETXTBSY ("Text file busy") when
    // another test thread forks while the file's write descriptor is open, and the script then
    // fails closed with `web=true` (#380).
    let script_file = dir.join("changes.sh");
    std::fs::write(&script_file, format!("{GIT_STUB}{script}")).unwrap();
    let output = dir.join("out.txt");
    std::fs::write(&output, "").unwrap();
    let st = std::process::Command::new("bash")
        .args(["--noprofile", "--norc", "-eo", "pipefail"])
        .arg(&script_file)
        .env("STUB_DIR", &dir)
        .env("STUB_FAIL", if files.is_none() { "1" } else { "0" })
        .env("STUB_FILES", files.unwrap_or(&[]).join("\n"))
        .env("EVENT_NAME", event)
        .env("BASE_SHA", "b0")
        .env("HEAD_SHA", "h1")
        .env("BEFORE_SHA", before)
        .env("AFTER_SHA", "a2")
        .env("WEB_PATHS", paths)
        .env("GITHUB_OUTPUT", &output)
        .output()
        .expect("bash is required");
    assert!(
        st.status.success(),
        "changes script failed: {}",
        String::from_utf8_lossy(&st.stderr)
    );
    let out = std::fs::read_to_string(&output).unwrap();
    let web = out
        .lines()
        .find_map(|l| l.strip_prefix("web="))
        .unwrap_or("<none>")
        .to_owned();
    let args = std::fs::read_to_string(dir.join("git.args")).unwrap_or_default();
    drop(guard);
    (web, args.trim().to_owned())
}

/// The stub `git` for [`run_changes`]: records its arguments in `$STUB_DIR/git.args`, fails
/// with 128 when `STUB_FAIL=1`, and otherwise prints `STUB_FILES` NUL-separated.
const GIT_STUB: &str = "git() {\n  echo \"$*\" > \"$STUB_DIR/git.args\"\n  [ \"$STUB_FAIL\" = 1 ] && return 128\n  [ -n \"$STUB_FILES\" ] && printf '%s\\n' \"$STUB_FILES\" | tr '\\n' '\\000'\n  return 0\n}\n";

/// Process-wide counter that makes every [`unique_stub_dir`] name distinct (#380).
static STUB_DIR_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Creates and returns a fresh, empty directory for one [`run_changes`] call (#380,
/// REQ-WEB-024). The name is pid + a process-wide atomic counter, so parallel calls in one test
/// binary never share a directory (the old pid + wall-clock-nanos name could repeat across
/// threads).
fn unique_stub_dir() -> std::path::PathBuf {
    use std::sync::atomic::Ordering;
    unique_dir_in(&std::env::temp_dir(), &mut || {
        STUB_DIR_COUNTER.fetch_add(1, Ordering::Relaxed)
    })
}

/// Creates `base/spec_web_yml_<pid>_<n>` for the first `n` from `next` whose directory does not
/// exist yet. The leaf is made with `create_dir`, so an existing directory (a repeated `n`, or a
/// left-over) is never reused: the next value is tried instead.
fn unique_dir_in(base: &Path, next: &mut dyn FnMut() -> u64) -> std::path::PathBuf {
    for _ in 0..10_000 {
        let dir = base.join(format!("spec_web_yml_{}_{}", std::process::id(), next()));
        match std::fs::create_dir(&dir) {
            Ok(()) => return dir,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => panic!("cannot create {}: {e}", dir.display()),
        }
    }
    panic!("no free stub directory name in {}", base.display());
}

/// Removes the directory when dropped, also when an assertion unwinds.
struct RemoveOnDrop(std::path::PathBuf);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// (b) The filter's behaviour: each web path triggers, an unrelated file does not, the workflow
/// itself triggers, and every doubt runs the jobs.
fn check_changes_behaviour(text: &str) -> Check {
    let samples = [
        "crates/pin_web/src/lib.rs",
        "crates/pin_core/src/schema/table.rs",
        "crates/pin_physics/src/lib.rs",
        "crates/pin_input/src/lib.rs",
        "crates/pin_engine/src/portable.rs",
        "crates/pin_sim/src/load/mod.rs",
        "crates/pin_script/src/lua.rs",
        "crates/pin_assets/src/lib.rs",
        "third_party/lua-src/lua-5.4/src/lvm.c",
        "tables/apex_circuit/rules.lua",
        "scripts/web/build_web.sh",
        "Cargo.toml",
        "Cargo.lock",
        "versions.toml",
        ".github/workflows/web.yml",
    ];
    for f in samples.into_iter().chain([
        "crates/pin_web_audio/src/lib.rs",
        "crates/pin_render/src/lib.rs",
        "crates/pin_app/src/lib.rs",
        "third_party/lewton/src/lib.rs",
    ]) {
        let (web, args) = run_changes(text, "pull_request", Some(&[f]), "x");
        if web != "true" {
            return Err(format!("pull request changing {f}: web={web}"));
        }
        if !args.contains("b0...h1") || !args.contains("--no-renames") {
            return Err(format!("pull request diff is `git {args}`"));
        }
    }
    for unrelated in [
        &["docs/AUTHORING.md"][..],
        &["docs/DEVELOPMENT.md", "crates/pin_editor/src/lib.rs"][..],
        &[".github/workflows/ci.yml", "crates/pin_webx/a.rs"][..],
    ] {
        let (web, _) = run_changes(text, "pull_request", Some(unrelated), "x");
        if web != "false" {
            return Err(format!("pull request changing {unrelated:?}: web={web}"));
        }
    }
    let (web, args) = run_changes(text, "push", Some(&["docs/AUTHORING.md"]), "p0");
    if web != "false" || !args.contains("p0..a2") {
        return Err(format!("push of docs only: web={web}, git {args}"));
    }
    let (web, _) = run_changes(text, "push", Some(&["crates/pin_sim/src/lib.rs"]), "p0");
    if web != "true" {
        return Err(format!("push of pin_sim: web={web}"));
    }
    let zeros = "0000000000000000000000000000000000000000";
    if run_changes(text, "push", Some(&["docs/AUTHORING.md"]), zeros).0 != "true" {
        return Err("push without a before commit does not fail closed".into());
    }
    if run_changes(text, "pull_request", None, "x").0 != "true" {
        return Err("a failing git diff does not fail closed".into());
    }
    if run_changes(text, "pull_request", Some(&[]), "x").0 != "true" {
        return Err("an empty diff does not fail closed".into());
    }
    for ev in ["schedule", "workflow_dispatch"] {
        if run_changes(text, ev, Some(&["docs/AUTHORING.md"]), "x").0 != "true" {
            return Err(format!("{ev} does not always run the web jobs"));
        }
    }
    Ok(())
}

/// (4) web-parity: both artifacts, golden mode, the 20/20 line, no SKIPPED, probes and
/// self-test; (6) web-engines: fetch then run with PAR=2, fails on FAIL lines, uploads the
/// summary.
fn check_parity_and_engines(text: &str) -> Check {
    let root = root_of(text);
    let wf = wf_of(text);
    let parity = wf.job("web-parity").ok_or("no web-parity")?;
    let s = parity.script();
    for needle in [
        "for a in webgpu webgl",
        "pkg=\"target/web/dist/$a\"",
        "PIN_WEB_GOLDENS=crates/pin_web/tests/fixtures/goldens node crates/pin_web/node/parity_node.mjs",
        "'^== parity: 20/20 equal$'",
        "grep -q 'SKIPPED'",
        "PIN_WEB_PKG=\"$pkg\" node crates/pin_web/node/probes_node.mjs",
        "PIN_WEB_PKG=\"$pkg\" node crates/pin_web/node/selftest_node.mjs",
        "'^== probes_node: all equal'",
        "'^selftest PASS '",
        "set -euo pipefail",
    ] {
        if !s.contains(needle) {
            return Err(format!("web-parity lacks `{needle}`"));
        }
    }
    if parity
        .step_env("parity_node.mjs", "PIN_REQUIRE_NODE")
        .as_deref()
        != Some("1")
    {
        return Err("web-parity: PIN_REQUIRE_NODE is not 1".into());
    }
    let engines = wf.job("web-engines").ok_or("no web-engines")?;
    let s = engines.script();
    let fetch = s.find("sh scripts/web/run_engines.sh fetch");
    let run = s.find("sh scripts/web/run_engines.sh run");
    match (fetch, run) {
        (Some(f), Some(r)) if f < r => {}
        _ => return Err("web-engines does not run `run_engines.sh fetch` then `run`".into()),
    }
    if engines.step_env("run_engines.sh run", "PAR").as_deref() != Some("2") {
        return Err("web-engines: PAR is not 2".into());
    }
    if !s.contains("grep -q '^FAIL'") {
        return Err("web-engines does not fail on a FAIL line".into());
    }
    let uploads_summary = steps_of(&root, "web-engines").iter().any(|st| {
        st["uses"]
            .as_str()
            .is_some_and(|u| u.starts_with("actions/upload-artifact@"))
            && st["with"]["path"]
                .as_str()
                .is_some_and(|p| p.contains("target/web-engines/summary.md"))
    });
    if !uploads_summary {
        return Err("web-engines does not upload the summary".into());
    }
    // web-build uploads the dist (SHA256SUMS inside) and the build log.
    let up = steps_of(&root, "web-build")
        .into_iter()
        .find(|st| {
            st["uses"]
                .as_str()
                .is_some_and(|u| u.starts_with("actions/upload-artifact@"))
        })
        .ok_or("web-build uploads nothing")?;
    let p = up["with"]["path"].as_str().unwrap_or("");
    if up["with"]["name"].as_str() != Some("web-dist-linux")
        || !p.contains("target/web/dist\n")
        || !p.contains("target/web/dist.log")
    {
        return Err(format!("web-build upload: {up:?}"));
    }
    let b = wf.job("web-build").unwrap().script();
    for needle in [
        "sh scripts/web/fetch_tools.sh",
        "sh scripts/web/build_web.sh --artifact both",
        "sh scripts/web/check_module.sh target/web/dist/webgpu/pin_web_bg.wasm --webgpu",
        "sh scripts/web/check_module.sh target/web/dist/webgl/pin_web_bg.wasm --webgl",
        "sh scripts/web/size_report.sh",
    ] {
        if !b.contains(needle) {
            return Err(format!("web-build lacks `{needle}`"));
        }
    }
    Ok(())
}

/// (7) Playwright and Chromium rules, should a step ever use them.
fn check_browser_rules(text: &str) -> Check {
    for bad in ["waitForFunction", "bypassCSP"] {
        if text.contains(bad) {
            return Err(format!("the workflow uses {bad}"));
        }
    }
    if text.contains("--use-angle") || text.contains("--enable-unsafe-webgpu") {
        let want = "--enable-unsafe-webgpu --enable-features=Vulkan --use-angle=vulkan --ignore-gpu-blocklist";
        if !text.contains(want)
            || !text.contains("VK_ICD_FILENAMES")
            || !text.contains("VK_DRIVER_FILES")
            || !text.contains("vk_swiftshader_icd.json")
        {
            return Err(
                "Chromium flags or the SwiftShader ICD variables are not the required form".into(),
            );
        }
    }
    Ok(())
}

/// The engine:tier list `run_engines.sh run` uses by default (#184 and #365): the ten fast
/// engine:tiers of #184 and the two JavaScriptCore interpreter tiers of #365.
const ENGINE_TIERS: [&str; 12] = [
    "v8:default",
    "jsc:default",
    "jsc:bbq",
    "jsc:omg",
    "sm160:default",
    "sm160:baseline",
    "sm160:ion",
    "sm153:default",
    "sm153:baseline",
    "sm153:ion",
    "jsc:ipint",
    "jsc:nojit",
];

/// The unit kinds `run_engines.sh run` runs by default (#184: sim corpus selftest micro; #365:
/// adv, the per-tick budget cases).
const ENGINE_KINDS: [&str; 5] = ["sim", "corpus", "selftest", "micro", "adv"];

/// (8) #365 KP-157 (REQ-WEB-003, REQ-WEB-024, D43): web-engines runs the full default plan of
/// `run_engines.sh` (no `--engines`, `--only` or plan variables in the run step), and that
/// default plan (`run_engines` = the script's text, `job` = engines/job.sh's) has every
/// engine:tier of [`ENGINE_TIERS`] with its tier flags, every kind of [`ENGINE_KINDS`], and the
/// per-tick budget cases with their native references and self-test.
fn check_engine_plan(text: &str, run_engines: &str, job: &str) -> Check {
    let wf = wf_of(text);
    let engines = wf.job("web-engines").ok_or("no web-engines")?;
    let run = engines
        .run_scripts()
        .into_iter()
        .find(|s| s.contains("sh scripts/web/run_engines.sh run"))
        .ok_or("web-engines has no `run_engines.sh run` step")?;
    for flag in ["--engines", "--only"] {
        if run.contains(flag) {
            return Err(format!("web-engines narrows the plan with {flag}"));
        }
    }
    for var in ["ENGINES", "NOJIT_SIM"] {
        if engines.step_env("run_engines.sh run", var).is_some() || run.contains(&format!("{var}="))
        {
            return Err(format!("web-engines sets {var}"));
        }
    }
    let line = |prefix: &str| {
        run_engines
            .lines()
            .find(|l| l.starts_with(prefix))
            .map(str::to_owned)
            .ok_or(format!("run_engines.sh has no `{prefix}` line"))
    };
    let default_engines = line("engines=${ENGINES:-\"")?;
    let listed: Vec<&str> = default_engines
        .trim_start_matches("engines=${ENGINES:-\"")
        .trim_end_matches("\"}")
        .split_whitespace()
        .collect();
    if listed != ENGINE_TIERS {
        return Err(format!("run_engines.sh default engines {listed:?}"));
    }
    let only = line("only=\"")?;
    let kinds: Vec<&str> = only
        .trim_start_matches("only=\"")
        .trim_end_matches('"')
        .split_whitespace()
        .collect();
    if kinds != ENGINE_KINDS {
        return Err(format!("run_engines.sh default kinds {kinds:?}"));
    }
    for (et, flags) in [
        ("jsc:ipint", "--useBBQJIT=0 --useOMGJIT=0"),
        ("jsc:nojit", "--useJIT=0"),
    ] {
        if !job.contains(&format!("{et}) flags=\"{flags}\" ;;")) {
            return Err(format!("job.sh: {et} does not run with `{flags}`"));
        }
    }
    for needle in [
        "engines/adv/adv.py\" make",
        "engines/adv/adv.py\" check",
        "engines/adv/adv_test.py",
        "\"$bin/pin_web_headless\"",
    ] {
        if !run_engines.contains(needle) {
            return Err(format!("run_engines.sh lacks `{needle}`"));
        }
    }
    Ok(())
}

fn run_engines_text() -> String {
    std::fs::read_to_string(repo_root().join("scripts/web/run_engines.sh")).unwrap()
}

fn job_sh_text() -> String {
    std::fs::read_to_string(repo_root().join("scripts/web/engines/job.sh")).unwrap()
}

// ---- the tests on the real files ----------------------------------------------------------------

#[test]
fn job_list_is_exactly_the_web_jobs_req_web_026() {
    check_job_list(&text()).unwrap();
}

#[test]
fn triggers_are_pull_request_push_main_weekly_schedule_and_dispatch_req_web_026() {
    check_triggers(&text()).unwrap();
}

#[test]
fn path_filter_is_the_web_path_list_req_web_026() {
    check_web_paths(&text()).unwrap();
}

#[test]
fn path_filter_runs_on_web_paths_only_and_fails_closed_req_web_024() {
    check_changes_behaviour(&text()).unwrap();
}

/// #380 regression (REQ-WEB-024): stub directories from many parallel calls are all distinct and
/// freshly created. Each call drops a marker naming its (thread, call); a shared directory would
/// hold two markers or repeat a path.
#[test]
fn run_changes_dirs_are_unique_under_parallel_calls_req_web_024() {
    const THREADS: usize = 64;
    const CALLS: usize = 50;
    let handles: Vec<_> = (0..THREADS)
        .map(|t| {
            std::thread::spawn(move || {
                (0..CALLS)
                    .map(|c| {
                        let dir = RemoveOnDrop(unique_stub_dir());
                        std::fs::write(dir.0.join(format!("marker_{t}_{c}")), "").unwrap();
                        (t, c, dir)
                    })
                    .collect::<Vec<_>>()
            })
        })
        .collect();
    let all: Vec<_> = handles
        .into_iter()
        .flat_map(|h| h.join().unwrap())
        .collect();
    assert_eq!(all.len(), THREADS * CALLS);
    let distinct: std::collections::BTreeSet<_> = all.iter().map(|(_, _, d)| d.0.clone()).collect();
    assert_eq!(
        distinct.len(),
        all.len(),
        "two calls got the same stub directory"
    );
    for (t, c, dir) in &all {
        let mut names: Vec<_> = std::fs::read_dir(&dir.0)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [format!("marker_{t}_{c}")],
            "{} was not freshly created for one call",
            dir.0.display()
        );
    }
}

/// #380 regression (REQ-WEB-024), deterministic: a name source that repeats values (as a
/// wall clock that has not advanced between two calls does) still yields distinct, freshly
/// created directories, because an existing directory is never reused.
#[test]
fn stub_dirs_stay_unique_when_the_name_source_repeats_req_web_024() {
    let base = RemoveOnDrop(unique_stub_dir());
    let mut seq = (0u64..).map(|i| i / 2);
    let mut next = move || seq.next().unwrap();
    let mut seen = std::collections::BTreeSet::new();
    for call in 0..50 {
        let dir = unique_dir_in(&base.0, &mut next);
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            0,
            "call {call}: {} was not freshly created",
            dir.display()
        );
        std::fs::write(dir.join("marker"), "").unwrap();
        assert!(
            seen.insert(dir.clone()),
            "call {call} reused {}",
            dir.display()
        );
    }
}

/// #380 regression (REQ-WEB-024): concurrent `run_changes` calls with different file lists each
/// get their own `web=` result.
#[test]
fn run_changes_is_correct_under_concurrent_calls_req_web_024() {
    let text = std::sync::Arc::new(text());
    let handles: Vec<_> = (0..8)
        .map(|t| {
            let text = std::sync::Arc::clone(&text);
            std::thread::spawn(move || {
                let (file, want) = if t % 2 == 0 {
                    ("docs/AUTHORING.md", "false")
                } else {
                    ("crates/pin_sim/src/lib.rs", "true")
                };
                for _ in 0..8 {
                    let (web, args) = run_changes(&text, "pull_request", Some(&[file]), "x");
                    assert_eq!(web, want, "thread {t} changing {file}");
                    assert!(args.contains("b0...h1"), "thread {t}: git {args}");
                }
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap();
    }
}

#[test]
fn no_continue_on_error_anywhere_req_web_024() {
    check_no_continue_on_error(&text()).unwrap();
}

#[test]
fn every_job_has_a_timeout_of_at_most_45_minutes_req_web_024() {
    check_timeouts(&text()).unwrap();
}

#[test]
fn pr_checks_needs_no_web_job_req_web_024() {
    check_pr_checks(&workflow_text("ci.yml")).unwrap();
}

#[test]
fn tool_versions_are_pinned_req_web_026() {
    let node = tools_lock_node();
    assert_eq!(node, "22.23.5", "tools.lock node pin");
    check_pins(&text(), &pinned_toolchain(), &node).unwrap();
}

#[test]
fn macos_legs_arm64_on_pull_requests_intel_on_push_schedule_dispatch_req_web_026() {
    check_macos_legs(&text()).unwrap();
}

#[test]
fn macos_runs_every_script_with_bin_sh_in_the_s11_order_req_web_026_req_web_002() {
    check_macos_steps(&text()).unwrap();
}

#[test]
fn builds_start_from_a_clean_output_directory_req_web_012_issue_371() {
    check_clean_before_build(&text()).unwrap();
}

#[test]
fn every_entry_point_and_flag_exists_req_web_011_req_web_012() {
    check_entry_points(&text()).unwrap();
}

#[test]
fn parity_and_engine_jobs_need_web_build_req_web_002_req_web_024() {
    check_needs(&text()).unwrap();
}

#[test]
fn parity_and_engine_jobs_are_hard_req_web_002_req_web_003_req_web_024() {
    check_parity_and_engines(&text()).unwrap();
}

#[test]
fn browser_rules_hold_req_web_024() {
    check_browser_rules(&text()).unwrap();
}

#[test]
fn engine_job_runs_the_full_plan_with_interpreter_tiers_and_tick_budget_req_web_003_req_web_024() {
    check_engine_plan(&text(), &run_engines_text(), &job_sh_text()).unwrap();
}

#[test]
fn concurrency_per_workflow_and_ref_cancels_only_pull_requests() {
    let wf = wf_of(&text());
    let c = wf.concurrency().expect("workflow-level concurrency");
    assert!(c.group.contains("github.workflow"), "group {}", c.group);
    assert!(c.is_per_ref(), "group {}", c.group);
    assert!(c.is_per_event(), "group {}", c.group);
    assert_eq!(
        wf.concurrency_cancel_raw().as_deref(),
        Some("${{ github.event_name == 'pull_request' }}")
    );
    let name = root_of(&text())["name"].as_str().map(str::to_owned);
    assert_eq!(name.as_deref(), Some("web"));
    for other in ["ci.yml", "windowed.yml", "release.yml", "spikes.yml"] {
        let n = root_of(&workflow_text(other))["name"]
            .as_str()
            .map(str::to_owned);
        assert_ne!(
            n, name,
            "{other} has the same name, so a shared concurrency group"
        );
    }
}

#[test]
fn permissions_are_contents_read_only() {
    let root = root_of(&text());
    let perms = root["permissions"].as_hash().expect("permissions map");
    assert_eq!(perms.len(), 1, "permissions: {perms:?}");
    assert_eq!(root["permissions"]["contents"].as_str(), Some("read"));
    for id in WEB_JOBS {
        assert!(
            root["jobs"][id]["permissions"].is_badvalue(),
            "{id} widens permissions"
        );
    }
}

#[test]
fn engine_shell_pins_are_the_s10_pins_req_web_024() {
    let lock =
        std::fs::read_to_string(repo_root().join("scripts/web/engines/engines.lock")).unwrap();
    let rows: Vec<Vec<&str>> = lock
        .lines()
        .filter(|l| !l.trim_start().starts_with('#') && !l.trim().is_empty())
        .map(|l| l.split_whitespace().collect())
        .collect();
    let want = [
        (
            "jsc",
            "327409@main",
            "c21a415deebd6e3eb867037d4ca290b9dd21bec12cc9c71f13403da7d8d042f0",
            "34718105",
            "linux-x86_64",
        ),
        (
            "sm160",
            "160.0.1",
            "b547d9ed0bc564ba4387a32cc09aa7aa490c4bdc32998a807c38d36a8078ad69",
            "18259420",
            "linux-x86_64",
        ),
        (
            "sm153",
            "153.7.0esr",
            "b453f9a0cf38a7d5087d51710b9d260effff11d09b7a89282897de7f06440f5c",
            "18200225",
            "linux-x86_64",
        ),
        (
            "sm160",
            "160.0.1",
            "1c2bd0e53de20a391f0ae9f9163f79479c441fe6c464a45ebe3244c7080a4ddb",
            "16657960",
            "linux-aarch64",
        ),
        (
            "sm153",
            "153.7.0esr",
            "b0731ae3f67000a0f8a3c3126de0126274b1aa33dfee4e20055d41b5192612a2",
            "16555554",
            "linux-aarch64",
        ),
    ];
    assert_eq!(rows.len(), want.len(), "engines.lock rows: {rows:?}");
    for (row, (name, ver, sha, bytes, host)) in rows.iter().zip(want) {
        assert_eq!(row.len(), 9, "{row:?}");
        assert_eq!(
            (row[0], row[1], row[2], row[3], row[8]),
            (name, ver, sha, bytes, host)
        );
        assert!(row[4].starts_with("https://") && row[5].starts_with("https://"));
        if name.starts_with("sm") {
            let base = format!("https://archive.mozilla.org/pub/firefox/releases/{ver}");
            assert_eq!(row[6], format!("jsshell/jsshell-{host}.zip"));
            assert_eq!(row[4], format!("{base}/{}", row[6]));
            assert_eq!(row[5], format!("{base}/SHA256SUMS"));
            assert_eq!(row[7], "sm");
        }
    }
}

/// KP-184 (#431), REQ-WEB-024: the native ARM64 leg exercises all SpiderMonkey
/// tiers on the same Linux artifact as x86_64. Each leg keeps its own results.
#[test]
fn engine_matrix_runs_native_linux_arm64_and_x86_64_req_web_024() {
    let source = text();
    let root = root_of(&source);
    let job = &root["jobs"]["web-engines"];
    assert_eq!(job["strategy"]["fail-fast"].as_bool(), Some(false));
    let arch = &job["strategy"]["matrix"]["arch"];
    assert_eq!(arch.as_vec().unwrap().len(), 2);
    assert_eq!(arch[0].as_str(), Some("x86_64"));
    assert_eq!(arch[1].as_str(), Some("aarch64"));
    assert!(job["strategy"]["matrix"]["exclude"].is_badvalue());
    assert_eq!(
        job["runs-on"].as_str(),
        Some("${{ matrix.arch == 'aarch64' && 'ubuntu-24.04-arm' || 'ubuntu-latest' }}")
    );
    let steps = steps_of(&root, "web-engines");
    assert!(
        steps
            .iter()
            .any(|s| s["with"]["name"].as_str() == Some("web-engines-summary-${{ matrix.arch }}"))
    );
    assert!(steps.iter().any(|s| {
        s["if"].as_str() == Some("matrix.arch == 'aarch64'")
            && s["run"].as_str().is_some_and(|cmd| {
                cmd.contains("scripts/web/tools.lock")
                    && cmd.contains("cargo install --locked")
                    && cmd.contains("wasm-tools")
            })
    }));
    let script = std::fs::read_to_string(repo_root().join("scripts/web/run_engines.sh")).unwrap();
    assert!(script.contains("Linux:aarch64 | Linux:arm64)"));
    assert!(script.contains("if ($9 == host) print"));
    let arm = script
        .split_once("platform=linux-aarch64")
        .unwrap()
        .1
        .split_once(";;")
        .unwrap()
        .0;
    for tier in ENGINE_TIERS {
        assert_eq!(arm.contains(tier), !tier.starts_with("jsc:"), "{tier}");
    }
}

// ---- mutation tests: each check rejects a broken copy ---------------------------------------------

/// `text` with the first occurrence of `from` replaced by `to` (which must exist).
fn mutate(text: &str, from: &str, to: &str) -> String {
    assert!(
        text.contains(from),
        "mutation anchor `{from}` not in web.yml"
    );
    text.replacen(from, to, 1)
}

#[test]
fn mutation_continue_on_error_is_detected() {
    let t = text();
    let m = mutate(
        &t,
        "      - name: Build both artifacts\n",
        "      - name: Build both artifacts\n        continue-on-error: true\n",
    );
    assert!(check_no_continue_on_error(&m).is_err());
    let m = mutate(
        &t,
        "    timeout-minutes: 45\n    steps:\n      - uses: actions/checkout@v5\n\n      - uses: dtolnay",
        "    timeout-minutes: 45\n    continue-on-error: ${{ false }}\n    steps:\n      - uses: actions/checkout@v5\n\n      - uses: dtolnay",
    );
    assert!(check_no_continue_on_error(&m).is_err());
}

#[test]
fn mutation_timeout_over_45_or_missing_is_detected() {
    let t = text();
    assert!(check_timeouts(&mutate(&t, "timeout-minutes: 45", "timeout-minutes: 60")).is_err());
    assert!(check_timeouts(&mutate(&t, "    timeout-minutes: 45\n", "")).is_err());
}

#[test]
fn mutation_job_list_is_detected() {
    let t = text();
    assert!(check_job_list(&mutate(&t, "  web-engines:\n", "  web-engine:\n")).is_err());
}

#[test]
fn mutation_path_list_is_detected() {
    let t = text();
    let m = mutate(&t, "            .github/workflows/web.yml\n", "");
    assert!(check_web_paths(&m).is_err());
    assert!(check_changes_behaviour(&m).is_err());
    let m = mutate(
        &t,
        "            crates/pin_sim/**\n",
        "            crates/**\n",
    );
    assert!(check_web_paths(&m).is_err());
    assert!(
        check_changes_behaviour(&m).is_err(),
        "crates/** matches pin_editor"
    );
    let m = mutate(&t, "web=false\n", "web=true\n");
    assert!(
        check_changes_behaviour(&m).is_err(),
        "a filter that never skips"
    );
}

#[test]
fn mutation_triggers_are_detected() {
    let t = text();
    assert!(check_triggers(&mutate(&t, "  workflow_dispatch:\n", "")).is_err());
    assert!(check_triggers(&mutate(&t, "\"41 3 * * 1\"", "\"41 3 * * *\"")).is_err());
    assert!(
        check_triggers(&mutate(
            &t,
            "on:\n  pull_request:\n",
            "on:\n  pull_request:\n    paths: [\"crates/**\"]\n"
        ))
        .is_err()
    );
}

#[test]
fn mutation_intel_on_pull_requests_is_detected() {
    let t = text();
    let m = mutate(
        &t,
        "          - leg: ${{ github.event_name == 'pull_request' && 'intel' || 'none' }}\n",
        "",
    );
    assert!(check_macos_legs(&m).is_err());
    let m = mutate(
        &t,
        "runs-on: ${{ matrix.leg == 'intel' && 'macos-26-intel'",
        "runs-on: ${{ matrix.leg == 'intel' && 'macos-15-intel'",
    );
    assert!(check_macos_legs(&m).is_err());
    let m = mutate(
        &t,
        "runs-on: ${{ matrix.leg == 'intel'",
        "runs-on: ${{ matrix.leg == 'arm64'",
    );
    assert!(check_macos_legs(&m).is_err(), "labels swapped between legs");
    let m = mutate(&t, "fail-fast: false", "fail-fast: true");
    assert!(check_macos_legs(&m).is_err());
}

/// The defect behind PR #366 run 47576470779: an `include` that adds `os` per leg is applied after
/// `exclude`, so the excluded Intel leg came back on pull requests.
#[test]
fn mutation_matrix_include_next_to_exclude_is_detected() {
    let t = text();
    assert!(check_macos_legs(&t).is_ok());
    let m = mutate(
        &t,
        "        # No `include` here",
        "        include:\n          - leg: arm64\n            os: macos-15\n          - leg: intel\n            os: macos-26-intel\n        # No `include` here",
    );
    assert!(check_macos_legs(&m).is_err());
    assert!(macos_legs(&m, "pull_request").is_err());
}

#[test]
fn mutation_macos_bash_or_reorder_is_detected() {
    let t = text();
    let m = mutate(
        &t,
        "run: /bin/sh scripts/web/fetch_tools.sh",
        "run: bash scripts/web/fetch_tools.sh",
    );
    assert!(check_macos_steps(&m).is_err());
    let m = mutate(
        &t,
        "run: /bin/sh scripts/web/fetch_tools.sh",
        "run: sh scripts/web/fetch_tools.sh",
    );
    assert!(check_macos_steps(&m).is_err(), "`sh` is not `/bin/sh`");
    let m = mutate(
        &t,
        "      - name: Xcode CLT present\n        run: xcode-select -p\n",
        "      - name: Xcode CLT present\n        run: brew install coreutils && xcode-select -p\n",
    );
    assert!(check_macos_steps(&m).is_err());
    let m = mutate(&t, "        shell: sh\n", "        shell: bash\n");
    assert!(check_macos_steps(&m).is_err());
    // size_report before the Node parity step.
    let size = "      - name: Size report (REQ-WEB-012 brotli budgets)\n        run: /bin/sh scripts/web/size_report.sh target/web/dist\n\n";
    let m = mutate(&t, size, "");
    let m = mutate(
        &m,
        "      - name: Node parity against the committed goldens",
        &format!("{size}      - name: Node parity against the committed goldens"),
    );
    assert!(check_macos_steps(&m).is_err());
}

#[test]
fn mutation_missing_or_late_clean_step_is_detected() {
    let t = text();
    let step = "      - name: Clean the web build output (rust-cache restores a stale target/web/dist)\n        run: rm -rf target/web/dist target/web/dist.log target/web/dist.work\n\n";
    assert!(check_clean_before_build(&t).is_ok());
    // Without the step (first occurrence is web-build, the second is web-build-macos).
    let m = mutate(&t, step, "");
    assert!(check_clean_before_build(&m).is_err(), "web-build lacks it");
    let m2 = mutate(&m, step, "");
    assert!(check_clean_before_build(&m2).is_err(), "both lack it");
    // After the build step instead of before it.
    let late = "      - name: check_module (WebGPU)\n";
    let m = mutate(&t, step, "");
    let m = mutate(&m, late, &format!("{step}{late}"));
    assert!(check_clean_before_build(&m).is_err(), "clean after build");
    // A partial clean (one path missing) is rejected.
    let m = mutate(
        &t,
        "rm -rf target/web/dist target/web/dist.log target/web/dist.work",
        "rm -rf target/web/dist target/web/dist.log",
    );
    assert!(check_clean_before_build(&m).is_err());
}

#[test]
fn mutation_sha256_step_that_can_fail_is_detected() {
    let t = text();
    let m = mutate(
        &t,
        "              if [ -n \"$mac\" ] && [ \"$mac\" = \"$lin\" ]; then verdict=equal; else verdict=different; fi\n",
        "              if [ -n \"$mac\" ] && [ \"$mac\" = \"$lin\" ]; then verdict=equal; else verdict=different; exit 1; fi\n",
    );
    assert!(check_macos_steps(&m).is_err());
    let m = mutate(
        &t,
        "          set +e\n          mac_sums",
        "          mac_sums",
    );
    assert!(check_macos_steps(&m).is_err());
}

#[test]
fn mutation_pins_are_detected() {
    let t = text();
    let rust = pinned_toolchain();
    let node = tools_lock_node();
    let m = mutate(
        &t,
        &format!("dtolnay/rust-toolchain@{rust}"),
        "dtolnay/rust-toolchain@1.96.0",
    );
    assert!(check_pins(&m, &rust, &node).is_err());
    let m = mutate(&t, "node-version: 22.23.5", "node-version: 22");
    assert!(check_pins(&m, &rust, &node).is_err());
    let m = mutate(&t, "actions/checkout@v5", "actions/checkout@main");
    assert!(check_pins(&m, &rust, &node).is_err());
    let m = mutate(&t, "          targets: wasm32-unknown-unknown\n", "");
    assert!(check_pins(&m, &rust, &node).is_err());
    let m = mutate(
        &t,
        "key: web-tools-${{ runner.os }}-${{ runner.arch }}-${{ hashFiles('scripts/web/tools.lock') }}",
        "key: web-tools-${{ runner.os }}",
    );
    assert!(check_pins(&m, &rust, &node).is_err());
}

#[test]
fn mutation_entry_points_are_detected() {
    let t = text();
    let m = mutate(
        &t,
        "build_web.sh --artifact both",
        "build_web.sh --artefact both",
    );
    assert!(check_entry_points(&m).is_err());
    let m = mutate(
        &t,
        "sh scripts/web/size_report.sh target",
        "sh scripts/web/size_reports.sh target",
    );
    assert!(check_entry_points(&m).is_err());
    let m = mutate(
        &t,
        "node crates/pin_web/node/parity_node.mjs",
        "node crates/pin_web/node/parity.mjs",
    );
    assert!(check_entry_points(&m).is_err());
    let m = mutate(
        &t,
        "sh scripts/web/run_engines.sh fetch",
        "sh scripts/web/run_engines.sh download",
    );
    assert!(check_entry_points(&m).is_err());
}

#[test]
fn mutation_needs_are_detected() {
    let t = text();
    let m = mutate(
        &t,
        "  web-engines:\n    name: web-engines (${{ matrix.arch }})\n    needs: [changes, web-build]",
        "  web-engines:\n    name: web-engines (${{ matrix.arch }})\n    needs: [changes]",
    );
    assert!(check_needs(&m).is_err());
}

#[test]
fn mutation_parity_without_the_20_of_20_line_is_detected() {
    let t = text();
    let m = mutate(
        &t,
        "              grep -q '^== parity: 20/20 equal$' \"$log\"",
        "              true",
    );
    assert!(check_parity_and_engines(&m).is_err());
    let m = mutate(
        &t,
        "          if grep -q '^FAIL' \"$log\"",
        "          if false",
    );
    assert!(check_parity_and_engines(&m).is_err());
}

#[test]
fn mutation_pr_checks_needing_a_web_job_is_detected() {
    let ci = workflow_text("ci.yml");
    let m = mutate(
        &ci,
        "      - web-audio-browser\n",
        "      - web-audio-browser\n      - web-parity\n",
    );
    assert!(check_pr_checks(&m).is_err());
}

#[test]
fn mutation_browser_rules_are_detected() {
    let t = text();
    let m = format!("{t}\n# page.waitForFunction(...)\n");
    assert!(check_browser_rules(&m).is_err());
    let m = format!("{t}\n# chromium --use-angle=swiftshader\n");
    assert!(check_browser_rules(&m).is_err());
}

#[test]
fn mutation_engine_plan_is_detected() {
    let (t, r, j) = (text(), run_engines_text(), job_sh_text());
    let narrowed = mutate(
        &t,
        "sh scripts/web/run_engines.sh run --pkg",
        "sh scripts/web/run_engines.sh run --engines \"v8:default\" --pkg",
    );
    assert!(check_engine_plan(&narrowed, &r, &j).is_err());
    let only = mutate(
        &t,
        "sh scripts/web/run_engines.sh run --pkg",
        "sh scripts/web/run_engines.sh run --only \"sim\" --pkg",
    );
    assert!(check_engine_plan(&only, &r, &j).is_err());
    let env = mutate(
        &t,
        "          PAR: \"2\"\n",
        "          PAR: \"2\"\n          NOJIT_SIM: \"x\"\n",
    );
    assert!(check_engine_plan(&env, &r, &j).is_err());
    let r_mut = |from: &str, to: &str| {
        assert!(
            r.contains(from),
            "mutation anchor `{from}` not in run_engines.sh"
        );
        r.replacen(from, to, 1)
    };
    for (from, to) in [
        (" jsc:ipint jsc:nojit\"}", "\"}"),
        (
            " sm153:ion jsc:ipint jsc:nojit\"}",
            " jsc:ipint jsc:nojit\"}",
        ),
        (
            "only=\"sim corpus selftest micro adv\"",
            "only=\"sim corpus selftest micro\"",
        ),
        ("engines/adv/adv.py\" check", "engines/adv/adv.py\" tilt"),
        ("python3 -I -B \"$here/engines/adv/adv_test.py\"", "true"),
    ] {
        assert!(
            check_engine_plan(&t, &r_mut(from, to), &j).is_err(),
            "{from}"
        );
    }
    let j_mut = j.replacen(
        "jsc:nojit) flags=\"--useJIT=0\" ;;",
        "jsc:nojit) flags=\"\" ;;",
        1,
    );
    assert_ne!(j_mut, j);
    assert!(check_engine_plan(&t, &r, &j_mut).is_err());
}

#[test]
fn browser_gates_use_the_same_linux_build_and_references() {
    let root = root_of(&text());
    for (id, os, arg) in [
        ("web-browser", "ubuntu-latest", "chromium"),
        ("web-safari-firefox", "macos-latest", "macos"),
    ] {
        let job = &root["jobs"][id];
        assert_eq!(job["runs-on"].as_str(), Some(os));
        assert_eq!(job["defaults"]["run"]["shell"].as_str(), Some("sh"));
        assert!(
            job["needs"]
                .as_vec()
                .unwrap()
                .iter()
                .any(|n| n.as_str() == Some("web-parity"))
        );
        for artifact in ["web-dist-linux", "web-browser-fixtures"] {
            assert!(steps_of(&root, id).iter().any(|s| s["uses"].as_str()
                == Some("actions/download-artifact@v4")
                && s["with"]["name"].as_str() == Some(artifact)));
        }
        let run = format!("node crates/pin_web/tests/browser/runner.cjs {arg}");
        assert!(
            steps_of(&root, id)
                .iter()
                .any(|s| s["run"].as_str() == Some(&run))
        );
    }
}

/// REQ-WEB-015. A new release table must get a native reference without
/// updating a second list in the browser job.
#[test]
fn browser_references_render_the_shipping_archives() {
    let root = root_of(&text());
    assert!(steps_of(&root, "web-parity").iter().any(|step| {
        let cmd = step["run"].as_str().unwrap_or_default();
        cmd.contains("for bundle in target/web/dist/tables/*.pinbundle; do")
            && cmd.contains(r#"table=$(basename "$bundle" .pinbundle)"#)
            && cmd.contains(r#"target/release/examples/web_reference "$bundle" "$dir/$table.rgba""#)
    }));
}
