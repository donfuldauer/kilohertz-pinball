//! #578: each table's `rules-wasm/rebuild.sh` gives the same bytes wherever
//! the repository is checked out and whatever `CARGO_TARGET_DIR` is.
//!
//! For each of the five Wasm ports, the crate (`Cargo.toml`, `Cargo.lock`,
//! `rebuild.sh`, `src/`) and the guest SDK (`Cargo.toml`, `src/`) are copied,
//! with the repository's relative layout, under two scratch roots whose paths
//! differ in length from the repository's and from each other. `rebuild.sh`
//! runs in each copy with its own target dir and a scrubbed environment, and
//! the output must equal the committed `tables/<table>/rules.wasm`. This
//! checks the issue's first requirement (byte-identical output from checkout
//! paths of different lengths, whatever the target dir) and its second (the
//! committed module is still the rebuild output).
//!
//! Like `wasm_ports_rebuild`, the check is skipped with a printed `SKIP:`
//! note where `wasm32-unknown-unknown` is not installed, and fails instead
//! when `PIN_REQUIRE_WASM32` is set.

mod wasm_ports_support;

use std::path::{Path, PathBuf};
use std::process::Command;
use wasm_ports_support::{TempDir, committed_wasm, wasm32_gate};

/// The five ports, as paths under `tables/`.
const PORTS: [&str; 5] = [
    "apex_circuit",
    "sky_deck",
    "feature_lab",
    "generations",
    "generations/deep_current",
];

/// The repository root (`crates/pin_app/../..`).
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("canonicalize the repository root")
}

/// Copies the file or directory `rel` of the repository to `root/rel`.
fn copy_rel(repo: &Path, root: &Path, rel: &str) {
    copy_path(&repo.join(rel), &root.join(rel));
}

fn copy_path(from: &Path, to: &Path) {
    if from.is_dir() {
        std::fs::create_dir_all(to).unwrap_or_else(|e| panic!("create {}: {e}", to.display()));
        let mut entries: Vec<_> = std::fs::read_dir(from)
            .unwrap_or_else(|e| panic!("read {}: {e}", from.display()))
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for e in entries {
            copy_path(&e, &to.join(e.file_name().unwrap()));
        }
    } else {
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(from, to)
            .unwrap_or_else(|e| panic!("copy {} to {}: {e}", from.display(), to.display()));
    }
}

/// `root`, lengthened by `x`s if its path has exactly `repo_len` bytes, so
/// that it never has the repository's path length.
fn other_length(mut root: PathBuf, repo_len: usize) -> PathBuf {
    while root.as_os_str().len() == repo_len {
        root.as_mut_os_string().push("x");
    }
    root
}

/// Copies what `tables/<port>/rules-wasm/rebuild.sh` reads under `root`
/// (same relative layout as the repository), runs it there into a scratch
/// file with `target` as its `CARGO_TARGET_DIR`, and returns the bytes.
fn rebuild_from(repo: &Path, root: &Path, port: &str, target: &Path) -> Vec<u8> {
    let crate_rel = format!("tables/{port}/rules-wasm");
    for f in ["Cargo.toml", "Cargo.lock", "rebuild.sh", "src"] {
        copy_rel(repo, root, &format!("{crate_rel}/{f}"));
    }
    for f in ["Cargo.toml", "src"] {
        copy_rel(repo, root, &format!("crates/pin_script/guest-sdk/{f}"));
    }
    let out = root.join("rules.wasm");
    let status = Command::new("sh")
        .arg(root.join(&crate_rel).join("rebuild.sh"))
        .arg(&out)
        .current_dir(root)
        .env("CARGO_TARGET_DIR", target)
        .env_remove("RUSTFLAGS")
        .env_remove("RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_TARGET")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .status()
        .expect("run rebuild.sh");
    assert!(
        status.success(),
        "{port}: rebuild.sh failed in the copy at {}",
        root.display()
    );
    std::fs::read(&out).unwrap_or_else(|e| panic!("read {}: {e}", out.display()))
}

/// Requirements 1 and 2 of #578: every port's `rebuild.sh`, run from two
/// checkout copies whose paths differ in length from the repository's (and
/// from each other), each with its own target dir, reproduces the committed
/// `rules.wasm` byte for byte.
#[test]
fn rebuild_scripts_give_the_committed_bytes_from_other_checkout_paths() {
    if !wasm32_gate("rules.wasm not rebuilt from other checkout paths") {
        return;
    }
    let repo = repo_root();
    let repo_len = repo.as_os_str().len();
    let tmp = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    for (n, port) in PORTS.iter().enumerate() {
        let committed = committed_wasm(port);
        let scratch = TempDir::new(&format!("checkout_paths_{n}"));
        let short = scratch.path().join(format!("c{n}"));
        let long = scratch.path().join(format!(
            "a-different-length-checkout-{n}-with-a-much-longer-directory-name"
        ));
        for (k, root) in [short, long].into_iter().enumerate() {
            let root = other_length(root, repo_len);
            let len = root.as_os_str().len();
            let target = tmp.join(format!("checkout_paths_{}_{k}", port.replace('/', "_")));
            let built = rebuild_from(&repo, &root, port, &target);
            assert!(
                built == committed,
                "{port}: rebuild.sh run from {} ({len}-byte path; the repository's is \
                 {repo_len}) gives {} bytes that differ from the committed \
                 tables/{port}/rules.wasm ({} bytes): the output depends on the checkout path",
                root.display(),
                built.len(),
                committed.len()
            );
        }
    }
}
