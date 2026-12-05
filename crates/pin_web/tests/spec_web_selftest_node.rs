//! #179 KP-085 Independent Tester: the startup self-test in Node
//! (REQ-WEB-009; acceptance "The self-test passes in Node").
//!
//! Runs `spec_node/check_selftest.mjs` with `node` against the real wasm32
//! engine module: `selftest_sim`, `selftest_ops`, `selftest_cstack`,
//! `selftest_speed` and `frame_tick_count` (D44, REQ-WEB-017 tick-count
//! validation), each returning text and never throwing.
//!
//! Environment (the convention of `spec_web_node.rs`): `PIN_WEB_PKG` =
//! directory with `pin_web.js` and `pin_web_bg.wasm` (wasm-bindgen
//! `--target web`, built by `crates/pin_web/node/build_for_node.sh`).
//! Without `node` or the package the test prints why and skips; with
//! `PIN_REQUIRE_NODE=1` it fails instead.

use std::path::PathBuf;

/// The module package directory, or why the Node check cannot run.
fn pkg_dir() -> Result<PathBuf, String> {
    let node = std::process::Command::new("node").arg("--version").output();
    if !node.is_ok_and(|o| o.status.success()) {
        return Err("`node` is not on PATH".into());
    }
    let pkg = PathBuf::from(std::env::var_os("PIN_WEB_PKG").ok_or("PIN_WEB_PKG is not set")?);
    for f in ["pin_web.js", "pin_web_bg.wasm"] {
        if !pkg.join(f).is_file() {
            return Err(format!("PIN_WEB_PKG has no {f}: {}", pkg.display()));
        }
    }
    Ok(pkg)
}

/// REQ-WEB-009 in Node: the self-test exports report the CI fixture's
/// golden hashes, the 15 glam operation digests, a passing Lua C-stack
/// check and the JIT verdicts; `frame_tick_count` refuses bad counts with
/// `ERR` text (D44, REQ-WEB-017); nothing throws.
#[test]
fn req_web_009_selftest_passes_in_node() {
    let require = std::env::var("PIN_REQUIRE_NODE").is_ok_and(|v| v == "1");
    let pkg = match pkg_dir() {
        Ok(p) => p,
        Err(why) => {
            assert!(
                !require,
                "PIN_REQUIRE_NODE=1 but the Node self-test cannot run: {why}"
            );
            eprintln!("SKIP req_web_009_selftest_passes_in_node (Node self-test NOT run): {why}");
            return;
        }
    };
    let script =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/spec_node/check_selftest.mjs");
    let o = std::process::Command::new("node")
        .arg(&script)
        .env("PIN_WEB_PKG", &pkg)
        .output()
        .expect("run node");
    let out = String::from_utf8_lossy(&o.stdout);
    let err = String::from_utf8_lossy(&o.stderr);
    println!("{out}");
    eprintln!("{err}");
    assert!(o.status.success(), "check_selftest.mjs failed: {err}");
    assert!(
        out.lines().any(|l| l == "check_selftest: PASS"),
        "no PASS line: {out}"
    );
}
