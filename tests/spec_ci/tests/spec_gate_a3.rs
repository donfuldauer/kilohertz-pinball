//! REQ-GATE-001, REQ-TBL-004 and REQ-TBL-005. The release screenshot
//! roster expands independently of the long-running A2 matrix.
use spec_ci::workflow_text;
use yaml_rust2::YamlLoader;

#[test]
fn gate_a3_collects_three_soaks_and_all_117_presented_views() {
    let docs = YamlLoader::load_from_str(&workflow_text("gate-a3.yml")).unwrap();
    let jobs = &docs[0]["jobs"];
    let shards = jobs["soak"]["strategy"]["matrix"]["table"]
        .as_vec()
        .unwrap();
    assert_eq!(
        shards
            .iter()
            .map(|s| s.as_str().unwrap())
            .collect::<Vec<_>>(),
        ["apex_circuit", "feature_lab", "sky_deck"]
    );
    let play = &jobs["play"];
    assert!(play["needs"].is_badvalue());
    assert_eq!(play["if"], jobs["soak"]["if"]);
    let verdict = &jobs["verdict"];
    let needs = verdict["needs"].as_vec().unwrap();
    assert_eq!(
        needs
            .iter()
            .map(|s| s.as_str().unwrap())
            .collect::<Vec<_>>(),
        ["soak", "play"]
    );
    let finish = verdict["steps"].as_vec().unwrap();
    assert_eq!(finish[1]["with"]["path"].as_str(), Some("target/gate_a3"));
    assert_eq!(
        finish[2]["with"]["path"].as_str(),
        Some("target/gate_a3_shards")
    );
    assert_eq!(
        finish[3]["run"].as_str(),
        Some("scripts/gate_a3.sh --from-matrix")
    );
    assert!(finish[3]["continue-on-error"].is_badvalue());
    assert_eq!(finish[4]["if"].as_str(), Some("always()"));
    assert_eq!(finish[4]["with"]["path"].as_str(), Some("target/gate_a3"));
    let steps = play["steps"].as_vec().unwrap();
    let step = |command: &str| {
        steps
            .iter()
            .position(|s| s["run"].as_str().is_some_and(|v| v.contains(command)))
            .unwrap()
    };
    let test = step("unittest discover -s scripts/gate_a3");
    let capture = step("python3 -I scripts/gate_a3/run.py --capture");
    let count =
        step(r#"test "$(find target/gate_a3/screenshots -type f -name '*.png' | wc -l)" -eq 117"#);
    let upload = steps
        .iter()
        .position(|s| {
            s["uses"]
                .as_str()
                .is_some_and(|v| v.starts_with("actions/upload-artifact@"))
        })
        .unwrap();
    assert!(test < capture && capture < count && count < upload);
    for i in [test, capture, count] {
        assert!(steps[i]["continue-on-error"].is_badvalue());
        assert!(steps[i]["if"].is_badvalue());
    }
    assert_eq!(steps[upload]["if"].as_str(), Some("always()"));
    let options = &steps[upload]["with"];
    assert_eq!(options["if-no-files-found"].as_str(), Some("error"));
    let paths = options["path"].as_str().unwrap();
    for required in [
        "target/gate_a3/screenshots",
        "target/gate_a3/verdict.json",
        "target/gate_a3/capture.json",
        "target/gate_a3/readiness",
        "target/gate_a3/windowed",
    ] {
        assert!(paths.lines().any(|line| line == required));
    }
}

#[test]
fn gate_a3_restores_only_cargo_builds_outside_fresh_evidence_directories() {
    let docs = YamlLoader::load_from_str(&workflow_text("gate-a3.yml")).unwrap();
    for name in ["soak", "play"] {
        let job = &docs[0]["jobs"][name];
        let target = job["env"]["CARGO_TARGET_DIR"].as_str().unwrap();
        let relative = target.strip_prefix("${{ github.workspace }}/").unwrap();
        assert_eq!(relative, "target/a3-cargo", "{name}");
        let steps = job["steps"].as_vec().unwrap();
        let caches = steps
            .iter()
            .filter(|s| {
                s["uses"]
                    .as_str()
                    .is_some_and(|v| v.starts_with("Swatinem/rust-cache@"))
            })
            .collect::<Vec<_>>();
        assert_eq!(caches.len(), 1, "{name}");
        let options = &caches[0]["with"];
        // Never fall back to the old archives containing all of target/.
        assert_eq!(options["prefix-key"].as_str(), Some("a3-cargo-v1"));
        assert_eq!(
            options["workspaces"].as_str().unwrap(),
            format!(". -> {relative}")
        );
        assert!(options["cache-directories"].is_badvalue());
    }
}
