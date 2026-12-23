//! Structure of the `web-dist` job of `.github/workflows/release.yml` and its wiring into
//! `draft-release` (#186 KP-092; `WEB`: draft prereleases carry
//! `kilohertz-web-<version>.zip`, the static site plus `serve.cjs`).
//!
//! Each check is a function of the workflow text, so the mutation self-tests at the end can show
//! that it rejects a broken copy (the checks cannot pass vacuously).

use spec_ci::*;
use yaml_rust2::{Yaml, YamlLoader};

type Check = Result<(), String>;

/// Every `uses:` the release workflow may contain.
const ALLOWED_USES: [&str; 8] = [
    "actions/checkout@v5",
    "Swatinem/rust-cache@v2",
    "dtolnay/rust-toolchain@1.97.0",
    "actions/setup-dotnet@v4",
    "actions/setup-node@v4",
    "actions/upload-artifact@v4",
    "actions/download-artifact@v4",
    "actions/cache@v4",
];

fn text() -> String {
    workflow_text("release.yml")
}

fn root_of(text: &str) -> Yaml {
    let mut docs = YamlLoader::load_from_str(text).expect("YAML parses");
    assert_eq!(docs.len(), 1, "one YAML document");
    docs.remove(0)
}

fn steps_of(root: &Yaml, id: &str) -> Vec<Yaml> {
    root["jobs"][id]["steps"]
        .as_vec()
        .cloned()
        .unwrap_or_default()
}

fn run_of(s: &Yaml) -> &str {
    s["run"].as_str().unwrap_or("")
}

fn uses_of(s: &Yaml) -> &str {
    s["uses"].as_str().unwrap_or("")
}

/// Index of the first step satisfying `f`.
fn pos(steps: &[Yaml], what: &str, f: &dyn Fn(&Yaml) -> bool) -> Result<usize, String> {
    steps
        .iter()
        .position(f)
        .ok_or_else(|| format!("web-dist has no step: {what}"))
}

fn runs(needle: &'static str) -> impl Fn(&Yaml) -> bool {
    move |s| run_of(s).contains(needle)
}

// ---- the checks ---------------------------------------------------------------------------------

/// The job exists, runs on Linux, never on the nightly run, needs `version` but not `verify`, has a
/// bounded timeout, no `continue-on-error`, no job-level `permissions`, no cache action.
fn check_job_shape(text: &str) -> Check {
    let wf = Workflow::parse(text)?;
    let job = wf.job("web-dist").ok_or("no web-dist job")?;
    if job.runner_labels() != ["ubuntu-latest"] || !job.covers(Os::Linux) {
        return Err(format!("runner labels {:?}", job.runner_labels()));
    }
    let cond = job.condition().ok_or("web-dist has no `if`")?;
    if cond.split_whitespace().collect::<Vec<_>>().join(" ")
        != "github.event_name == 'workflow_dispatch' || github.event_name == 'push'"
    {
        return Err(format!("web-dist `if` is `{cond}`"));
    }
    let needs = job.needs();
    if !needs.iter().any(|n| n == "version") {
        return Err(format!("web-dist needs {needs:?}, not `version`"));
    }
    if needs.iter().any(|n| n == "verify") {
        return Err("web-dist must not need `verify`".into());
    }
    match job.timeout_minutes() {
        Some(m) if (1..=60).contains(&m) => {}
        other => return Err(format!("timeout-minutes {other:?}")),
    }
    let root = root_of(text);
    let node = &root["jobs"]["web-dist"];
    if !node["continue-on-error"].is_badvalue() {
        return Err("web-dist sets continue-on-error".into());
    }
    if !node["permissions"].is_badvalue() {
        return Err("web-dist has job-level permissions".into());
    }
    for u in job.uses() {
        if u.starts_with("Swatinem/rust-cache") || u.starts_with("actions/cache") {
            return Err(format!("web-dist uses a cache action: {u}"));
        }
    }
    for s in steps_of(&root, "web-dist") {
        if !s["continue-on-error"].is_badvalue() {
            return Err("a web-dist step sets continue-on-error".into());
        }
    }
    Ok(())
}

/// `web-dist` has no `continue-on-error` at job or step level (kept apart for the mutation test).
fn check_no_continue_on_error(text: &str) -> Check {
    check_job_shape(text).and_then(|()| {
        let root = root_of(text);
        let hit = !root["jobs"]["web-dist"]["continue-on-error"].is_badvalue()
            || steps_of(&root, "web-dist")
                .iter()
                .any(|s| !s["continue-on-error"].is_badvalue());
        if hit {
            Err("continue-on-error in web-dist".into())
        } else {
            Ok(())
        }
    })
}

/// The `if` of `web-dist` excludes the nightly run.
fn check_schedule_exclusion(text: &str) -> Check {
    let job = Workflow::parse(text)?
        .job("web-dist")
        .ok_or("no web-dist job")?;
    match job.condition() {
        Some(c)
            if c.contains(
                "github.event_name == 'workflow_dispatch' || github.event_name == 'push'",
            ) =>
        {
            Ok(())
        }
        other => Err(format!("web-dist `if` is {other:?}")),
    }
}

/// Step order: fetch < clean < build < both check_module < zip < verify < upload.
fn check_step_order(text: &str) -> Check {
    let root = root_of(text);
    let steps = steps_of(&root, "web-dist");
    let fetch = pos(
        &steps,
        "fetch_tools.sh",
        &runs("sh scripts/web/fetch_tools.sh"),
    )?;
    let clean = pos(&steps, "clean", &|s| {
        let r = run_of(s);
        r.contains("rm -rf")
            && [
                "target/web/dist",
                "target/web/dist.log",
                "target/web/dist.work",
            ]
            .iter()
            .all(|p| r.split_whitespace().any(|w| w == *p))
    })?;
    let build = pos(
        &steps,
        "build_web.sh --artifact both --out target/web/dist",
        &runs("sh scripts/web/build_web.sh --artifact both --out target/web/dist"),
    )?;
    let gpu = pos(
        &steps,
        "check_module --webgpu",
        &runs("sh scripts/web/check_module.sh target/web/dist/webgpu/pin_web_bg.wasm --webgpu"),
    )?;
    let gl = pos(
        &steps,
        "check_module --webgl",
        &runs("sh scripts/web/check_module.sh target/web/dist/webgl/pin_web_bg.wasm --webgl"),
    )?;
    let zip = pos(&steps, "zip", &|s| run_of(s).contains("zip -X -r -9"))?;
    let verify = pos(&steps, "verify", &|s| {
        run_of(s).contains("sha256sum -c SHA256SUMS") && run_of(s).contains("node serve.cjs dist 0")
    })?;
    let upload = pos(&steps, "upload-artifact", &|s| {
        uses_of(s).starts_with("actions/upload-artifact@")
    })?;
    if !(fetch < clean && clean < build && build < gpu.min(gl) && gpu.max(gl) < zip) {
        return Err(format!(
            "fetch {fetch}, clean {clean}, build {build}, checks {gpu}/{gl}, zip {zip}"
        ));
    }
    if !(zip < verify && verify < upload) {
        return Err(format!("zip {zip}, verify {verify}, upload {upload}"));
    }
    Ok(())
}

/// Toolchain target, Node pin (equal to web.yml's), the zip and verify scripts, env-only version.
fn check_zip_and_pins(text: &str, web_text: &str) -> Check {
    let root = root_of(text);
    let steps = steps_of(&root, "web-dist");
    let tc = steps
        .iter()
        .find(|s| uses_of(s) == "dtolnay/rust-toolchain@1.97.0")
        .ok_or("no rust-toolchain@1.97.0 step")?;
    if tc["with"]["targets"].as_str() != Some("wasm32-unknown-unknown") {
        return Err("toolchain step lacks targets: wasm32-unknown-unknown".into());
    }
    let node = steps
        .iter()
        .find(|s| uses_of(s) == "actions/setup-node@v4")
        .ok_or("no setup-node@v4 step")?;
    let pin = node["with"]["node-version"]
        .as_str()
        .map(str::to_owned)
        .or_else(|| node["with"]["node-version"].as_i64().map(|i| i.to_string()))
        .unwrap_or_default();
    if pin != "22.23.5" {
        return Err(format!("node-version {pin}"));
    }
    let web = root_of(web_text);
    let web_pin = steps_of(&web, "web-build")
        .iter()
        .find(|s| uses_of(s) == "actions/setup-node@v4")
        .and_then(|s| s["with"]["node-version"].as_str().map(str::to_owned))
        .ok_or("web.yml web-build has no setup-node pin")?;
    if web_pin != pin {
        return Err(format!("web-dist node {pin}, web.yml web-build {web_pin}"));
    }
    let zip = steps
        .iter()
        .find(|s| run_of(s).contains("zip -X -r -9"))
        .ok_or("no zip step")?;
    let zr = run_of(zip);
    for needle in [
        "set -euo pipefail",
        "kilohertz-web-$VERSION",
        ".zip",
        "serve.cjs",
        "README.txt",
        "scripts/web/serve.cjs",
        "target/web/dist",
    ] {
        if !zr.contains(needle) {
            return Err(format!("zip step lacks `{needle}`"));
        }
    }
    if zip["shell"].as_str() != Some("bash") {
        return Err("zip step does not say shell: bash".into());
    }
    if zip["env"]["VERSION"].as_str() != Some("${{ needs.version.outputs.version }}") {
        return Err("zip step VERSION is not from needs.version.outputs.version".into());
    }
    for s in &steps {
        if run_of(s).contains("${{") {
            return Err(format!("`${{{{` inside a run: script: {}", run_of(s)));
        }
    }
    Ok(())
}

/// The README text written by the zip step.
fn check_readme(text: &str) -> Check {
    let root = root_of(text);
    let steps = steps_of(&root, "web-dist");
    let zr = steps
        .iter()
        .map(run_of)
        .find(|r| r.contains("README.txt") && r.contains("zip -X"))
        .ok_or("no zip step")?;
    let start = zr.find("<<EOF").ok_or("no README heredoc")?;
    let end = zr[start..]
        .find("\nEOF")
        .ok_or("README heredoc not closed")?
        + start;
    let readme = &zr[start..end];
    if readme.lines().count() > 27 {
        return Err("README is too long".into());
    }
    for needle in [
        "node serve.cjs dist",
        "SHA256SUMS",
        "deliberately absent",
        "Node 22",
        "127.0.0.1",
        "--host <addr> --tls <cert> <key>",
        "Publishing is done by a person",
    ] {
        if !readme.contains(needle) {
            return Err(format!("README lacks `{needle}`"));
        }
    }
    let low = readme.to_ascii_lowercase();
    for bad in [
        "enable coop",
        "set coop",
        "add coop",
        "require-corp",
        "same-origin",
    ] {
        if low.contains(bad) {
            return Err(format!("README gives COOP-enabling advice: `{bad}`"));
        }
    }
    Ok(())
}

/// The upload step: name `kilohertz-web`, `if-no-files-found: error`, outside `kilohertz-pinball-*`.
fn check_upload(text: &str) -> Check {
    let root = root_of(text);
    let steps = steps_of(&root, "web-dist");
    let up = steps
        .iter()
        .find(|s| uses_of(s) == "actions/upload-artifact@v4")
        .ok_or("no upload-artifact@v4 step")?;
    let name = up["with"]["name"].as_str().unwrap_or("");
    if name != "kilohertz-web" {
        return Err(format!("artifact name `{name}`"));
    }
    if name.starts_with("kilohertz-pinball-") {
        return Err("artifact name matches kilohertz-pinball-*".into());
    }
    if up["with"]["if-no-files-found"].as_str() != Some("error") {
        return Err("if-no-files-found is not error".into());
    }
    let path = up["with"]["path"].as_str().unwrap_or("");
    if !path.contains("kilohertz-web-") || !path.ends_with(".zip") || path.contains('\n') {
        return Err(format!("upload path `{path}` is not the zip only"));
    }
    Ok(())
}

/// `draft-release` stays a tag-only, draft, prerelease, verify-tag job and takes the web zip.
fn check_draft_release(text: &str) -> Check {
    let wf = Workflow::parse(text)?;
    let job = wf.job("draft-release").ok_or("no draft-release job")?;
    if !job.needs().iter().any(|n| n == "web-dist") {
        return Err(format!("draft-release needs {:?}", job.needs()));
    }
    let cond = job.condition().unwrap_or_default();
    if !(cond.contains("github.event_name == 'push'") && cond.contains("github.ref_type == 'tag'"))
    {
        return Err(format!("draft-release `if` is `{cond}`"));
    }
    let root = root_of(text);
    let dl = steps_of(&root, "draft-release").into_iter().any(|s| {
        uses_of(&s) == "actions/download-artifact@v4"
            && s["with"]["name"].as_str() == Some("kilohertz-web")
    });
    if !dl {
        return Err("no download-artifact of kilohertz-web".into());
    }
    let script = job.raw_run_scripts().join("\n");
    for needle in [
        "gh release create",
        "--draft",
        "--prerelease",
        "--verify-tag",
        "expected 3 .sha256 files",
        "web/kilohertz-web-*.zip",
        "sha256sum",
        "sort -k 2",
    ] {
        if !script.contains(needle) {
            return Err(format!("draft-release script lacks `{needle}`"));
        }
    }
    for bad in ["--draft=false", "gh release edit", "publish"] {
        if script.contains(bad) {
            return Err(format!("draft-release script contains `{bad}`"));
        }
    }
    if !script.contains("if [ ${#sums[@]} -ne 3 ]") {
        return Err("the exactly-3 .sha256 check changed".into());
    }
    Ok(())
}

/// Every `uses:` in the file is one already allowed.
fn check_uses(text: &str) -> Check {
    let wf = Workflow::parse(text)?;
    for job in wf.jobs() {
        for u in job.uses() {
            if !ALLOWED_USES.contains(&u.as_str()) {
                return Err(format!("{}: `{u}` is not an allowed action", job.id));
            }
        }
    }
    Ok(())
}

// ---- tests on the real file ---------------------------------------------------------------------

#[test]
fn web_dist_job_shape() {
    check_job_shape(&text()).unwrap();
    check_no_continue_on_error(&text()).unwrap();
    check_schedule_exclusion(&text()).unwrap();
}

#[test]
fn web_dist_step_order() {
    check_step_order(&text()).unwrap();
}

#[test]
fn web_dist_pins_zip_and_version_via_env() {
    check_zip_and_pins(&text(), &workflow_text("web.yml")).unwrap();
}

#[test]
fn web_dist_readme_says_coop_coep_are_absent() {
    check_readme(&text()).unwrap();
}

#[test]
fn web_dist_uploads_kilohertz_web_outside_the_platform_pattern() {
    check_upload(&text()).unwrap();
}

#[test]
fn draft_release_takes_the_web_zip_and_still_never_publishes() {
    check_draft_release(&text()).unwrap();
}

#[test]
fn every_action_in_release_yml_is_an_allowed_one() {
    check_uses(&text()).unwrap();
}

// ---- mutation self-tests --------------------------------------------------------------------------

/// `text` with the first occurrence of `from` replaced by `to` (which must exist).
fn mutate(text: &str, from: &str, to: &str) -> String {
    assert!(
        text.contains(from),
        "mutation anchor `{from}` not in release.yml"
    );
    text.replacen(from, to, 1)
}

// Both dry-run and web-dist install Node. Mutations of the packaging job
// must land in that job even if another setup step comes first.
fn mutate_web_dist(text: &str, from: &str, to: &str) -> String {
    let (before, job) = text.split_once("\n  web-dist:").unwrap();
    let (job, after) = job.split_once("\n  draft-release:").unwrap();
    let changed = mutate(job, from, to);
    format!("{before}\n  web-dist:{changed}\n  draft-release:{after}")
}

#[test]
fn benchmark_tests_use_the_release_node_version_on_nightly_runs() {
    let steps = steps_of(&root_of(&text()), "dry-run");
    let node = steps
        .iter()
        .position(|s| uses_of(s) == "actions/setup-node@v4")
        .unwrap();
    assert_eq!(
        steps[node]["with"]["node-version"].as_str(),
        Some("22.23.5")
    );
    assert!(steps[node + 1..].iter().any(|s| {
        run_of(s) == "node --test scripts/browser_gpu/*.test.mjs"
            && s["if"].is_badvalue()
            && s["continue-on-error"].is_badvalue()
    }));
}

#[test]
fn mutation_draft_release_without_web_dist_is_detected_issue_186() {
    let t = text();
    let m = mutate(
        &t,
        "needs: [package, version, web-dist]",
        "needs: [package, version]",
    );
    assert!(check_draft_release(&m).is_err());
    let m = mutate(
        &t,
        "          name: kilohertz-web\n          path: web\n",
        "          name: kilohertz-web-x\n          path: web\n",
    );
    assert!(check_draft_release(&m).is_err());
    let m = mutate(&t, "--verify-tag --repo", "--repo");
    assert!(check_draft_release(&m).is_err());
    let m = mutate(&t, "--prerelease", "--prerelease --draft=false");
    assert!(check_draft_release(&m).is_err());
}

#[test]
fn mutation_upload_name_in_the_platform_pattern_is_detected_issue_186() {
    let t = text();
    let m = mutate(
        &t,
        "name: kilohertz-web\n          path: ${{",
        "name: kilohertz-pinball-web\n          path: ${{",
    );
    assert!(check_upload(&m).is_err());
    let m = mutate(
        &t,
        "if-no-files-found: error\n          retention-days: 14\n\n  # Tag",
        "if-no-files-found: warn\n          retention-days: 14\n\n  # Tag",
    );
    assert!(check_upload(&m).is_err());
}

#[test]
fn mutation_clean_step_after_the_build_is_detected_issue_186() {
    let t = text();
    let clean = "      - name: Clean the web build output (rust-cache restores a stale target/web/dist)\n        run: rm -rf target/web/dist target/web/dist.log target/web/dist.work\n\n";
    let build_hdr = "      - name: Build both artifacts\n        run: sh scripts/web/build_web.sh --artifact both --out target/web/dist\n\n";
    // The first clean step in the file belongs to web-dist (the only job here with one).
    let m = mutate(&t, clean, "");
    let m = mutate(&m, build_hdr, &format!("{build_hdr}{clean}"));
    assert!(check_step_order(&m).is_err());
    assert!(check_step_order(&mutate(&t, clean, "")).is_err());
    assert!(check_step_order(&t).is_ok());
}

#[test]
fn mutation_continue_on_error_is_detected_issue_186() {
    let t = text();
    let m = mutate(
        &t,
        "    needs: [version]\n    runs-on: ubuntu-latest\n    timeout-minutes: 60\n",
        "    needs: [version]\n    runs-on: ubuntu-latest\n    timeout-minutes: 60\n    continue-on-error: true\n",
    );
    assert!(check_no_continue_on_error(&m).is_err());
    assert!(check_job_shape(&m).is_err());
}

#[test]
fn mutation_schedule_exclusion_removed_is_detected_issue_186() {
    let t = text();
    let anchor = "    name: web-dist (kilohertz-web-<version>.zip)\n    if: github.event_name == 'workflow_dispatch' || github.event_name == 'push'\n";
    let m = mutate(
        &t,
        anchor,
        "    name: web-dist (kilohertz-web-<version>.zip)\n",
    );
    assert!(check_schedule_exclusion(&m).is_err());
    assert!(check_job_shape(&m).is_err());
}

#[test]
fn mutation_needs_verify_cache_timeout_and_uses_are_detected_issue_186() {
    let t = text();
    let anchor = "    needs: [version]\n    runs-on: ubuntu-latest\n    timeout-minutes: 60\n";
    assert!(
        check_job_shape(&mutate(
            &t,
            anchor,
            "    needs: [version, verify]\n    runs-on: ubuntu-latest\n    timeout-minutes: 60\n"
        ))
        .is_err()
    );
    assert!(
        check_job_shape(&mutate(
            &t,
            anchor,
            "    needs: [version]\n    runs-on: ubuntu-latest\n    timeout-minutes: 90\n"
        ))
        .is_err()
    );
    assert!(
        check_job_shape(&mutate(
            &t,
            anchor,
            "    needs: [version]\n    runs-on: ubuntu-latest\n"
        ))
        .is_err()
    );
    let m = mutate_web_dist(
        &t,
        "      - uses: actions/setup-node@v4\n",
        "      - uses: Swatinem/rust-cache@v2\n      - uses: actions/setup-node@v4\n",
    );
    // Swatinem is an allowed action elsewhere, but not inside web-dist.
    assert!(check_job_shape(&m).is_err());
    assert!(
        check_uses(&mutate(
            &t,
            "actions/setup-node@v4",
            "actions/setup-node@main"
        ))
        .is_err()
    );
}

#[test]
fn mutation_pins_and_env_version_are_detected_issue_186() {
    let t = text();
    let web = workflow_text("web.yml");
    assert!(
        check_zip_and_pins(
            &mutate_web_dist(&t, "node-version: 22.23.5", "node-version: 22"),
            &web
        )
        .is_err()
    );
    // Dry-run and native package jobs also install this target for
    // generation rules. Exercise the web-dist check on its own toolchain.
    let (prefix, job) = t.split_once("\n  web-dist:\n").unwrap();
    let job = mutate(job, "          targets: wasm32-unknown-unknown\n", "");
    assert_eq!(
        check_zip_and_pins(&format!("{prefix}\n  web-dist:\n{job}"), &web),
        Err("toolchain step lacks targets: wasm32-unknown-unknown".into())
    );
    assert!(
        check_zip_and_pins(
            &mutate(&t, "cp scripts/web/serve.cjs \"$stage/serve.cjs\"", "true"),
            &web
        )
        .is_err()
    );
    assert!(
        check_zip_and_pins(
            &mutate(
                &t,
                "zip -X -r -9 \"kilohertz-web-$VERSION.zip\"",
                "zip -X -r -9 \"kilohertz-web-${{ needs.version.outputs.version }}.zip\""
            ),
            &web
        )
        .is_err()
    );
    let web_other = web.replace("node-version: 22.23.5", "node-version: 22.99.0");
    assert!(check_zip_and_pins(&t, &web_other).is_err());
}

#[test]
fn mutation_readme_is_detected_issue_186() {
    let t = text();
    assert!(check_readme(&mutate(&t, "node serve.cjs dist 8790", "node server.js")).is_err());
    assert!(check_readme(&mutate(&t, "deliberately absent", "enabled")).is_err());
    assert!(
        check_readme(&mutate(
            &t,
            "COOP and COEP headers are",
            "enable COOP and COEP, they are"
        ))
        .is_err()
    );
}
