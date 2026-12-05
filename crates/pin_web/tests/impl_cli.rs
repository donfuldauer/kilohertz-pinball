//! #177 KP-083 implementer tests: the native binaries (REQ-WEB-002,
//! REQ-WEB-007): `pin_web_headless` prints `format_digests` and fails with
//! exit 1 and the error on stderr; `pin_web_probes` prints the same lines
//! as the library; `pin_web_fixtures` writes the 20 Node cases.

mod impl_support;

use impl_support::{ci_zip, on_big_stack};
use pin_web::fixtures;
use pin_web::headless::{self, RecordingKind};
use std::process::Command;

fn headless_bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_pin_web_headless"))
}

/// REQ-WEB-002: the CLI's stdout is the library's digest text.
#[test]
fn headless_cli_prints_format_digests_req_web_002() {
    let dir = fixtures::scratch("cli").expect("scratch");
    let zip = dir.join("t.zip");
    std::fs::write(&zip, ci_zip()).unwrap();
    let hash = fixtures::table_hash(ci_zip()).unwrap();
    let rec_bytes = fixtures::pattern_recording(pin_sim::DEFAULT_SEED, hash, 300, false).to_bytes();
    let rec = dir.join("r.khzrec");
    std::fs::write(&rec, &rec_bytes).unwrap();
    let out = headless_bin()
        .arg(&zip)
        .arg(&rec)
        .arg("input")
        .output()
        .expect("run");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let want = on_big_stack(move || {
        headless::format_digests(
            &headless::replay(ci_zip(), &rec_bytes, RecordingKind::Input).unwrap(),
        )
    });
    assert_eq!(String::from_utf8(out.stdout).unwrap(), want);
    // Errors: exit 1, text on stderr, nothing on stdout.
    for args in [
        vec![zip.to_str().unwrap(), rec.to_str().unwrap(), "both"],
        vec![zip.to_str().unwrap(), rec.to_str().unwrap(), "game"],
        vec![rec.to_str().unwrap(), rec.to_str().unwrap(), "input"],
        vec!["/nonexistent.zip", rec.to_str().unwrap(), "input"],
        vec![zip.to_str().unwrap()],
    ] {
        let out = headless_bin().args(&args).output().expect("run");
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        assert!(!out.stderr.is_empty(), "{args:?}");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// REQ-WEB-005 / REQ-WEB-007: the probes CLI prints the library's lines.
#[test]
fn probes_cli_prints_library_lines() {
    let out = Command::new(env!("CARGO_BIN_EXE_pin_web_probes"))
        .arg("budget_edge")
        .output()
        .expect("run");
    assert!(out.status.success());
    let want = on_big_stack(pin_web::headless::corpus::budget_edge);
    assert_eq!(String::from_utf8(out.stdout).unwrap(), want);
    let dir = fixtures::scratch("probes").expect("scratch");
    let z = dir.join("ok.zip");
    std::fs::write(&z, ci_zip()).unwrap();
    let bad = dir.join("bad.zip");
    std::fs::write(&bad, b"not a zip").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_pin_web_probes"))
        .arg("zip_check")
        .arg(&z)
        .arg(&bad)
        .output()
        .expect("run");
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(
        text,
        format!(
            "ok.zip {}\nbad.zip {}\n",
            pin_web::loader::zip_check(ci_zip()),
            pin_web::loader::zip_check(b"not a zip")
        )
    );
    let out = Command::new(env!("CARGO_BIN_EXE_pin_web_probes"))
        .arg("nope")
        .output()
        .expect("run");
    assert_eq!(out.status.code(), Some(1));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The Node inputs: 20 cases (9 fixtures x 2 backends, CI fixture, soak),
/// every file in place.
#[test]
fn fixtures_cli_writes_twenty_cases() {
    let dir = fixtures::scratch("nodefx").expect("scratch");
    let out = Command::new(env!("CARGO_BIN_EXE_pin_web_fixtures"))
        .arg(&dir)
        .output()
        .expect("run");
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let cases = std::fs::read_to_string(dir.join("cases.txt")).unwrap();
    assert_eq!(cases.lines().count(), 20);
    for l in cases.lines() {
        let f: Vec<&str> = l.split(' ').collect();
        assert_eq!(f.len(), 4, "{l}");
        assert!(dir.join(f[1]).is_file() && dir.join(f[2]).is_file(), "{l}");
        assert!(f[3] == "game" || f[3] == "input");
    }
    let out = Command::new(env!("CARGO_BIN_EXE_pin_web_fixtures"))
        .output()
        .expect("run");
    assert_eq!(out.status.code(), Some(1));
    let _ = std::fs::remove_dir_all(&dir);
}
