//! #179 KP-085 implementer test: the startup self-test passes in the
//! wasm32 engine module under Node (REQ-WEB-009, R12 evidence for this
//! unit), and the page-visible tick-count rule refuses `-1` and `10001`
//! and accepts `10000` (REQ-WEB-017).
//!
//! Runs `node crates/pin_web/node/selftest_node.mjs` with `PIN_WEB_PKG`
//! (built by `crates/pin_web/node/build_for_node.sh <dir>`). Without
//! `node` or `PIN_WEB_PKG` the test prints why and passes; with
//! `PIN_REQUIRE_NODE=1` that is a failure.

use std::path::PathBuf;
use std::process::Command;

/// Prints the reason and passes, or fails with `PIN_REQUIRE_NODE=1`.
fn skip(reason: &str) {
    assert!(
        std::env::var("PIN_REQUIRE_NODE").map_or(true, |v| v != "1"),
        "PIN_REQUIRE_NODE=1: {reason}"
    );
    eprintln!("SKIPPED impl_selftest_node: {reason}");
}

/// REQ-WEB-009, REQ-WEB-017: `selftest PASS` and the tick-count lines.
#[test]
fn selftest_passes_in_node_req_web_009() {
    let Ok(pkg) = std::env::var("PIN_WEB_PKG") else {
        skip("PIN_WEB_PKG is not set (crates/pin_web/node/build_for_node.sh <dir>)");
        return;
    };
    if Command::new("node").arg("--version").output().is_err() {
        skip("node is not on PATH");
        return;
    }
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("node/selftest_node.mjs");
    let out = Command::new("node")
        .arg(&script)
        .env("PIN_WEB_PKG", &pkg)
        .output()
        .expect("run node");
    let stdout = String::from_utf8_lossy(&out.stdout);
    eprintln!("{stdout}{}", String::from_utf8_lossy(&out.stderr));
    if stdout.starts_with("SKIPPED") {
        skip(stdout.trim());
        return;
    }
    assert!(out.status.success(), "selftest_node.mjs failed:\n{stdout}");
    let first = stdout.lines().next().unwrap_or_default();
    assert!(
        first.starts_with("selftest PASS sim_fixture=ok glam_ops=ok lua_cstack=ok "),
        "{first}"
    );
    assert!(first.ends_with("jit=jit"), "{first}");
    for want in [
        "frame_tick_count(-1)=ERR bad tick count",
        "frame_tick_count(10001)=ERR bad tick count",
        "frame_tick_count(10000)=ok 10000",
    ] {
        assert!(stdout.lines().any(|l| l == want), "missing {want:?}");
    }
}
