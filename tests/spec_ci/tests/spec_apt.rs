//! Playwright --with-deps performs apt-get update internally.

use spec_ci::repo_root;
use yaml_rust2::YamlLoader;

#[test]
fn prepare_hosted_apt_after_checkout_and_before_dependency_install() {
    let mut jobs = 0;
    for file in std::fs::read_dir(repo_root().join(".github/workflows")).unwrap() {
        let path = file.unwrap().path();
        if !matches!(
            path.extension().and_then(|e| e.to_str()),
            Some("yml" | "yaml")
        ) {
            continue;
        }
        let docs = YamlLoader::load_from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for (job, config) in docs[0]["jobs"].as_hash().unwrap() {
            let mut checkout = false;
            let mut prepared = false;
            let mut uses_apt = false;
            for step in config["steps"].as_vec().into_iter().flatten() {
                checkout |= step["uses"]
                    .as_str()
                    .is_some_and(|s| s.starts_with("actions/checkout@"));
                for line in step["run"].as_str().unwrap_or_default().lines() {
                    if line.trim() == r#"python3 -I "$GITHUB_WORKSPACE/scripts/ci/prepare_apt.py""# {
                        assert!(checkout, "{path:?} {job:?} missing checkout");
                        prepared = true;
                    }
                    if line.contains("apt-get ") || line.contains("--with-deps") {
                        assert!(
                            prepared,
                            "{path:?} {job:?} missing apt preparation before {line}"
                        );
                        uses_apt = true;
                    }
                }
            }
            jobs += usize::from(uses_apt);
        }
    }
    assert!(jobs > 0);
}
