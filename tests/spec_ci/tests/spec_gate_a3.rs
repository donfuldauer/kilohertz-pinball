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
    assert_eq!(play["needs"].as_str(), Some("soak"));
    let steps = play["steps"].as_vec().unwrap();
    let step = |command: &str| {
        steps
            .iter()
            .position(|s| s["run"].as_str().is_some_and(|v| v.contains(command)))
            .unwrap()
    };
    let test = step("unittest discover -s scripts/gate_a3");
    let capture = step("scripts/gate_a3.sh --from-matrix");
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
    for required in ["target/gate_a3/screenshots", "target/gate_a3/verdict.json"] {
        assert!(paths.lines().any(|line| line == required));
    }
}
