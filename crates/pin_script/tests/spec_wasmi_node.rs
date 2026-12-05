//! #174 KP-080 spec test (Independent Tester), REQ-WEB-006 and spike S4
//! §6.4: the wasmi backend built for `wasm32-unknown-unknown` and run in
//! Node's V8 ends a 100 000-fuel back-edge loop as `BudgetExceeded`, with no
//! `RangeError`.
//!
//! The test builds `examples/spec_wasmi_node.rs` with
//! `cargo build --target wasm32-unknown-unknown --example spec_wasmi_node
//! --no-default-features --features wasmi -p pin_script` in a separate
//! target directory (`$CARGO_TARGET_DIR/spec_wasmi_node`: the outer
//! `cargo test` holds the lock of its own target directory, so a nested
//! build there would deadlock), then runs
//! `node tests/spec_wasmi_node/run.mjs <wasm> <ticks>`.
//!
//! Why this catches a lost `auto-dispatch` (negative evidence, S4 §6.4):
//! without wasmi's `auto-dispatch` feature the interpreter recurses on the
//! host stack during a long callback; natively the stack is large enough
//! and every parity test passes, but in V8 the same 100 000-fuel loop dies
//! with `RangeError: Maximum call stack size exceeded`. run.mjs reports
//! that as `"rangeError": true` and a non-zero exit, and this test fails.
//!
//! Prerequisites: Node (`/opt/node22/bin/node` or `node` on PATH) and the
//! wasm32-unknown-unknown standard library. When one is missing the test
//! prints `SKIPPED: <reason>` and passes, unless `KP174_REQUIRE_NODE=1`,
//! in which case it fails (CI and the verifier set it).

#[path = "../examples/spec_wasmi_node.rs"]
#[allow(dead_code)]
mod example;

use std::path::{Path, PathBuf};
use std::process::Command;

/// Production ticks run under Node and natively for the digest comparison.
const PROD_TICKS: u32 = 2_000;

fn require() -> bool {
    std::env::var("KP174_REQUIRE_NODE").is_ok_and(|v| v == "1")
}

/// Skips (or fails under `KP174_REQUIRE_NODE=1`) for a missing prerequisite.
fn missing(reason: &str) {
    assert!(
        !require(),
        "KP174_REQUIRE_NODE=1: prerequisite missing: {reason}"
    );
    println!("SKIPPED: {reason}");
}

fn node() -> Option<PathBuf> {
    let fixed = PathBuf::from("/opt/node22/bin/node");
    if fixed.is_file() {
        return Some(fixed);
    }
    let ok = Command::new("node")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success());
    ok.then(|| PathBuf::from("node"))
}

fn cargo() -> String {
    std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned())
}

fn has_wasm32_std() -> bool {
    let Ok(o) = Command::new("rustc").args(["--print", "sysroot"]).output() else {
        return false;
    };
    let root = String::from_utf8_lossy(&o.stdout).trim().to_owned();
    Path::new(&root)
        .join("lib/rustlib/wasm32-unknown-unknown/lib")
        .is_dir()
}

/// The outer target directory (`CARGO_TARGET_DIR`, else the workspace's
/// `target`), whose `spec_wasmi_node` subdirectory the nested build uses.
fn nested_target_dir() -> PathBuf {
    let outer = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target"));
    outer.join("spec_wasmi_node")
}

/// Native sanity check of the example's functions (the same code the wasm32
/// build runs): the loop ends as `BudgetExceeded`, and the production run
/// does not fault.
#[test]
fn example_runs_natively_req_web_006() {
    assert_eq!(example::khz_run_loop(100_000), example::BUDGET_EXCEEDED);
    assert_eq!(example::khz_run_loop(1), example::BUDGET_EXCEEDED);
    let d = example::khz_run_prod(PROD_TICKS);
    println!("host: khz_run_prod({PROD_TICKS}) = {d}");
    assert!(d >= 0, "production run on the host: code {d}");
}

/// REQ-WEB-006, D10, S4 §6.4: the wasm32 build of the wasmi backend, run
/// in Node, ends a 100 000-fuel back-edge loop as `BudgetExceeded` with no
/// `RangeError` (which would show a lost `auto-dispatch`), and its
/// production-module digest over 2 000 ticks equals the host's.
#[test]
fn wasm32_under_node_ends_fuel_loop_as_budget_exceeded_req_web_006() {
    let Some(node) = node() else {
        missing("node not found (/opt/node22/bin/node or PATH)");
        return;
    };
    if !has_wasm32_std() {
        missing("wasm32-unknown-unknown std not installed (rustup target add)");
        return;
    }
    let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let target_dir = nested_target_dir();
    let out = Command::new(cargo())
        .current_dir(&manifest)
        .args([
            "build",
            "--target",
            "wasm32-unknown-unknown",
            "--example",
            "spec_wasmi_node",
            "--no-default-features",
            "--features",
            "wasmi",
            "-p",
            "pin_script",
        ])
        .env("CARGO_TARGET_DIR", &target_dir)
        .env("CARGO_BUILD_JOBS", "2")
        .env("CARGO_INCREMENTAL", "0")
        .env("CARGO_PROFILE_DEV_DEBUG", "line-tables-only")
        .env("CARGO_PROFILE_TEST_DEBUG", "line-tables-only")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .output()
        .expect("spawn cargo");
    assert!(
        out.status.success(),
        "nested wasm32 build failed:\n{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let wasm = target_dir.join("wasm32-unknown-unknown/debug/examples/spec_wasmi_node.wasm");
    assert!(
        wasm.is_file(),
        "built module not found at {}",
        wasm.display()
    );
    let script = manifest.join("tests/spec_wasmi_node/run.mjs");
    let out = Command::new(&node)
        .arg(&script)
        .arg(&wasm)
        .arg(PROD_TICKS.to_string())
        .output()
        .expect("spawn node");
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let stderr = String::from_utf8_lossy(&out.stderr);
    let version = Command::new(&node)
        .arg("--version")
        .output()
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_owned())
        .unwrap_or_default();
    println!("node {version}: {stdout}");
    assert!(
        !stdout.contains("\"rangeError\":true"),
        "S4 §6.4: RangeError under Node (lost auto-dispatch?): {stdout}\n{stderr}"
    );
    assert!(
        out.status.success(),
        "run.mjs failed ({:?}): {stdout}\n{stderr}",
        out.status.code()
    );
    let want_prod = example::khz_run_prod(PROD_TICKS);
    let want = format!(
        "{{\"result\":{},\"rangeError\":false,\"prod\":\"{want_prod}\"}}",
        example::BUDGET_EXCEEDED
    );
    assert_eq!(
        stdout, want,
        "REQ-WEB-006: BudgetExceeded (code 1), no RangeError, and the host's production digest"
    );
}
