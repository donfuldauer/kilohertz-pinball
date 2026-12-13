//! REQ-TBL-004 and REQ-TBL-005. Guard the shared guest and nested game guests.
use spec_ci::{repo_root, workflow_text};
use yaml_rust2::YamlLoader;

fn checks_guests(text: &str) -> bool {
    let docs = YamlLoader::load_from_str(text).expect("rules-wasm workflow parses");
    let workflow = &docs[0];
    for event in ["push", "pull_request"] {
        let paths = workflow["on"][event]["paths"].as_vec().unwrap();
        if !paths
            .iter()
            .any(|p| p.as_str() == Some("tables/generations/**"))
        {
            return false;
        }
    }
    let steps = workflow["jobs"]["rules-wasm"]["steps"].as_vec().unwrap();
    let runs = steps
        .iter()
        .filter_map(|s| s["run"].as_str())
        .collect::<Vec<_>>();
    let checks = |commands: &[&str]| {
        runs.iter().any(|run| {
            commands.iter().all(|command| {
                run.lines()
                    .any(|l| !l.trim_start().starts_with('#') && l.contains(command))
            })
        })
    };
    checks(&[
        "for crate in tables/*/rules-wasm tables/generations/*/rules-wasm",
        "for run in 1 2",
        r#"committed="$(dirname "$crate")/rules.wasm""#,
        r#"target-$table-$run" sh "$crate/rebuild.sh" "$out""#,
        r#"cmp "$out" "$committed""#,
        "exit $fail",
    ]) && checks(&[
        "tables/generations/*/build.sh",
        r#"sh "$builder" "$dest""#,
        r#"cmp tables/generations/rules.wasm "$dest/rules.wasm""#,
        r#"cmp "$source_dir/rules.wasm" "$dest/rules.wasm""#,
        "--test generations -- --ignored",
        "--test deep_current",
    ])
}

#[test]
fn rebuild_twice_and_compare_actual_games() {
    let workflow = workflow_text("rules-wasm.yml");
    assert!(checks_guests(&workflow));
    for removed in [
        "tables/generations/*/rules-wasm",
        "for run in 1 2",
        "cmp tables/generations/rules.wasm",
        "--test generations",
        "--test deep_current",
    ] {
        assert!(!checks_guests(&workflow.replace(removed, "")), "{removed}");
    }
}

#[test]
fn each_generation_game_has_a_rebuildable_guest() {
    let kit = repo_root().join("tables/generations");
    let mut games = Vec::new();
    for entry in kit.read_dir().unwrap() {
        let dir = entry.unwrap().path();
        if !dir.join("build.sh").is_file() {
            continue;
        }
        games.push(dir.file_name().unwrap().to_str().unwrap().to_owned());
        let guest = if dir.join("game.lua").is_file() {
            &kit
        } else {
            &dir
        };
        for file in [
            "rules.wasm",
            "rules-wasm/rebuild.sh",
            "rules-wasm/Cargo.lock",
            "rules-wasm/Cargo.toml",
        ] {
            let path = guest.join(file);
            assert!(path.is_file(), "missing {}", path.display());
        }
    }
    for expected in [
        "penny_fair",
        "bell_garden",
        "solar_relay",
        "night_post",
        "deep_current",
    ] {
        assert!(
            games.iter().any(|name| name == expected),
            "missing game {expected}"
        );
    }
    let release = workflow_text("release.yml");
    assert!(release.contains("night_post deep_current; do"));
    assert!(release.contains("--test deep_current -- --nocapture"));
}
