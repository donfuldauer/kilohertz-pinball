//! Full CI and the auxiliary suites run once each night on GitHub's default branch.

use spec_ci::{Workflow, workflow_text};
use yaml_rust2::YamlLoader;

const AUXILIARY: &[&str] = &[
    "gate-a3.yml",
    "rules-wasm.yml",
    "soak.yml",
    "spikes.yml",
    "web.yml",
    "windowed.yml",
];

#[test]
fn auxiliary_workflows_only_run_on_schedule_or_by_request() {
    for file in AUXILIARY {
        let mut events = Workflow::load(file).triggers();
        events.sort();
        assert_eq!(events, ["schedule", "workflow_dispatch"], "{file}");
    }
}

#[test]
fn full_workflows_have_one_daily_schedule() {
    for file in AUXILIARY.iter().copied().chain(["ci.yml", "release.yml"]) {
        let docs = YamlLoader::load_from_str(&workflow_text(file)).unwrap();
        let schedules = docs[0]["on"]["schedule"]
            .as_vec()
            .unwrap_or_else(|| panic!("{file} needs a schedule"));
        assert_eq!(schedules.len(), 1, "{file}");
        let cron = schedules[0]["cron"].as_str().unwrap();
        let fields: Vec<_> = cron.split_whitespace().collect();
        assert_eq!(fields.len(), 5, "{file}: {cron}");
        assert_eq!(fields[2..], ["*", "*", "*"], "{file}: {cron}");
        assert!(
            matches!(fields[0].parse::<u8>(), Ok(0..=59)),
            "{file}: {cron}"
        );
        assert!(
            matches!(fields[1].parse::<u8>(), Ok(0..=23)),
            "{file}: {cron}"
        );
    }
}
