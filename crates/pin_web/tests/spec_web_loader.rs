//! #177 KP-083 Independent Tester: REQ-WEB-007, SPEC §3.5 (web additions),
//! D25, R11. The web loader's limits are the SPEC's (64 MiB total, 32 MiB
//! per file, ratio 100, 10 000 entries; `File.size` ≤ 32 MiB), every hostile
//! zip is refused with exactly the text native `Vfs::from_zip_bytes` gives
//! under those limits, a refused bundle leaves the engine usable, and random
//! or mutated bytes never panic the loader.
//!
//! The zips are built by this file's own writer (`spec_fixtures/support.rs`,
//! stored entries plus a synthetic fixed-Huffman deflate stream for the size
//! and ratio cases, so no case holds more than about 1 MB) and, when python3
//! is installed, by Python's `zipfile` (`spec_fixtures/make_hostile_zips.py`).

#[path = "spec_fixtures/support.rs"]
mod support;

use pin_assets::{Vfs, ZipLimits};
use pin_sim::{SimConfig, Simulation};
use pin_web::loader::{
    LoadError, MAX_FILE_SIZE, WEB_ZIP_LIMITS, check_file_size, load_bundle, zip_check,
};
use support::*;

/// What native code says about `bytes` under the web limits: the zip
/// refusal, or the table load refusal, or `None` when it loads.
fn native_refusal(bytes: &[u8]) -> Option<String> {
    match Vfs::from_zip_bytes(bytes.to_vec(), WEB_ZIP_LIMITS) {
        Err(e) => Some(e.to_string()),
        Ok(vfs) => Simulation::load_from_vfs(&vfs, SimConfig::default())
            .err()
            .map(|e| e.to_string()),
    }
}

/// `load_bundle`'s refusal text, or `None` when it loads.
fn web_refusal(bytes: &[u8]) -> Option<String> {
    match load_bundle(bytes.to_vec()) {
        Ok(engine) => {
            assert_eq!(engine.sim().tick(), 0, "a loaded engine starts at tick 0");
            None
        }
        Err(e) => Some(e.to_string()),
    }
}

/// A valid bundle loads (the engine is still usable after a refusal).
fn assert_valid_loads(after: &str) {
    let zip = &bundle("apex_circuit", Rules::Lua).zip;
    assert_eq!(
        web_refusal(zip),
        None,
        "REQ-WEB-007: a valid bundle must load after the refused {after}"
    );
}

/// REQ-WEB-007, SPEC §3.5: the web zip limits and the file size cap.
#[test]
fn req_web_007_web_zip_limits_and_file_size_cap() {
    let l: ZipLimits = WEB_ZIP_LIMITS;
    assert_eq!(l.max_total_uncompressed, 67_108_864);
    assert_eq!(l.max_file, 33_554_432);
    assert_eq!(l.max_ratio, 100);
    assert_eq!(l.max_entries, 10_000);
    assert_eq!(MAX_FILE_SIZE, 33_554_432);
    assert!(check_file_size(0).is_ok());
    assert!(check_file_size(33_554_432).is_ok());
    for bad in [33_554_433, 64 << 20, u64::MAX] {
        match check_file_size(bad) {
            Err(LoadError::FileTooLarge { size }) => assert_eq!(size, bad),
            Err(e) => panic!("{bad}: wrong refusal {e}"),
            Ok(()) => panic!("{bad}: a file over 32 MiB must be refused"),
        }
    }
}

/// REQ-WEB-007: `load_bundle` refuses more than 32 MiB of bytes by size
/// alone (the pages of the zeroed buffer are never touched by a copy), and
/// exactly 32 MiB is not refused for its size.
#[test]
fn req_web_007_load_bundle_checks_the_size_first() {
    let over = vec![0u8; (MAX_FILE_SIZE + 1) as usize];
    match load_bundle(over) {
        Err(LoadError::FileTooLarge { size }) => assert_eq!(size, MAX_FILE_SIZE + 1),
        Err(e) => panic!("32 MiB + 1: wrong refusal {e}"),
        Ok(_) => panic!("32 MiB + 1 must be refused"),
    }
    match load_bundle(vec![0u8; MAX_FILE_SIZE as usize]) {
        Err(LoadError::FileTooLarge { .. }) => panic!("exactly 32 MiB is within the limit"),
        Err(_) => {}
        Ok(_) => panic!("32 MiB of zeros is not a bundle"),
    }
    big_stack(|| assert_valid_loads("32 MiB + 1 file"));
}

/// REQ-WEB-007, SPEC §3.5, R11: every hostile zip is refused by
/// `load_bundle` (and `zip_check`) with exactly the native
/// `Vfs::from_zip_bytes(.., WEB_ZIP_LIMITS)` text; each case hits the
/// limit it is built for; the engine loads a valid bundle after each one.
#[test]
fn req_web_007_hostile_zips_refused_with_native_texts() {
    big_stack(|| {
        for (name, bytes, hits) in hostile_set() {
            assert!(bytes.len() < 4 << 20, "{name}: test data stays small");
            let native = Vfs::from_zip_bytes(bytes.clone(), WEB_ZIP_LIMITS)
                .err()
                .unwrap_or_else(|| panic!("{name}: native must refuse it"));
            assert!(
                hits(&native),
                "{name}: native refusal is not the targeted one: {native}"
            );
            let web = match load_bundle(bytes.clone()) {
                Err(LoadError::Zip(e)) => e,
                Err(e) => panic!("{name}: refused, but not as a zip error: {e}"),
                Ok(_) => panic!("{name}: REQ-WEB-007 hostile zip loaded"),
            };
            assert_eq!(
                web.to_string(),
                native.to_string(),
                "{name}: AssetError text"
            );
            assert_eq!(
                web_refusal(&bytes).as_deref(),
                Some(native.to_string().as_str()),
                "{name}: LoadError Display must be the native text unchanged"
            );
            assert_eq!(
                zip_check(&bytes),
                format!("ERR {native}"),
                "{name}: zip_check line"
            );
            assert_valid_loads(name);
        }
    });
}

/// REQ-WEB-007: the per-file and total caps are the web's, not the
/// desktop's: the desktop default limits open the same two archives.
#[test]
fn req_web_007_size_cases_open_under_desktop_limits() {
    for (name, bytes, _) in hostile_set() {
        if name == "file_over_32mib" || name == "total_over_64mib" {
            assert!(
                Vfs::from_zip_bytes(bytes, ZipLimits::default()).is_ok(),
                "{name}: the desktop limits accept it (only the web refuses)"
            );
        }
    }
}

/// REQ-WEB-007: a zip with no root marker (`table.toml`) opens but is not a
/// table; `load_bundle` refuses it with the native load text, and the
/// engine stays usable.
#[test]
fn req_web_007_no_root_marker_refused_with_native_text() {
    big_stack(|| {
        let mut z = ZipBuilder::new();
        z.stored("readme.txt", b"no table here")
            .stored("rules.lua", b"-- x");
        let bytes = z.finish();
        let native = native_refusal(&bytes).expect("native refuses a bundle without table.toml");
        let web = web_refusal(&bytes).expect("REQ-WEB-007: a bundle without a root marker loaded");
        assert_eq!(web, native);
        assert!(
            Vfs::from_zip_bytes(bytes.clone(), WEB_ZIP_LIMITS).is_ok(),
            "the archive itself is acceptable"
        );
        assert_valid_loads("bundle without a root marker");
    });
}

/// REQ-WEB-001/007: every included table loads through `load_bundle` with
/// both backends, and `zip_check` lists it as `ok <files>`.
#[test]
fn req_web_007_included_bundles_load_and_zip_check_ok() {
    big_stack(|| {
        for table in TABLES {
            for rules in Rules::BOTH {
                let b = bundle(table, rules);
                assert_eq!(web_refusal(&b.zip), None, "{table}/{}", rules.name());
                let files = files_under(&b.dir).len();
                assert_eq!(zip_check(&b.zip), format!("ok {files}"), "{table}");
            }
        }
    });
}

/// REQ-WEB-007, R11: Python's own zip writer: every hostile case is refused
/// with the native text, the valid (deflated, and wrapped in one folder)
/// bundles load. Skipped with a message when python3 is not installed.
#[test]
fn req_web_007_python_written_hostile_zips() {
    let probe = std::process::Command::new("python3")
        .arg("--version")
        .output();
    if !probe.is_ok_and(|o| o.status.success()) {
        eprintln!("SKIP req_web_007_python_written_hostile_zips: python3 is not installed");
        return;
    }
    big_stack(|| {
        let out = scratch("pyzips");
        let script = repo_root().join("crates/pin_web/tests/spec_fixtures/make_hostile_zips.py");
        let b = bundle("sky_deck", Rules::Lua);
        let o = std::process::Command::new("python3")
            .arg("-I")
            .arg(&script)
            .arg(&out)
            .arg(&b.dir)
            .output()
            .expect("run python3");
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let mut files: Vec<_> = std::fs::read_dir(&out)
            .expect("out")
            .map(|e| e.expect("e").path())
            .collect();
        files.sort();
        assert!(files.len() >= 12, "python wrote {} zips", files.len());
        for f in files {
            let name = f.file_name().expect("n").to_string_lossy().into_owned();
            let bytes = std::fs::read(&f).expect("read");
            let native = native_refusal(&bytes);
            let web = web_refusal(&bytes);
            assert_eq!(web, native, "{name}: web and native outcome");
            if name.starts_with("ok_") {
                assert_eq!(web, None, "{name} must load");
            } else {
                assert!(web.is_some(), "{name}: REQ-WEB-007 hostile zip loaded");
                assert_valid_loads(&name);
            }
        }
        let _ = std::fs::remove_dir_all(&out);
    });
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(128))]

    /// R11: bounded random bytes never panic `load_bundle` or `zip_check`.
    #[test]
    fn req_web_007_r11_random_bytes_never_panic(
        bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..4096),
        pk in proptest::prelude::any::<bool>(),
    ) {
        let mut bytes = bytes;
        if pk {
            // Start like a zip so the parser goes further.
            bytes.splice(0..0, *b"PK\x03\x04");
        }
        let r = std::panic::catch_unwind(|| {
            (load_bundle(bytes.clone()).is_err(), zip_check(&bytes))
        });
        let (refused, line) = r.map_err(|_| proptest::test_runner::TestCaseError::fail("panic"))?;
        proptest::prop_assert!(refused);
        proptest::prop_assert!(line.starts_with("ERR "), "{}", line);
    }
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(48))]

    /// R11: flipping or truncating bytes of a small valid archive never
    /// panics; the outcome equals the native one.
    #[test]
    fn req_web_007_r11_mutated_zip_never_panics(
        flips in proptest::collection::vec(
            (proptest::prelude::any::<proptest::sample::Index>(), 1u8..=255), 1..6),
        cut in proptest::prelude::any::<proptest::sample::Index>(),
        truncate in proptest::prelude::any::<bool>(),
    ) {
        let mut z = ZipBuilder::new();
        z.stored("table.toml", b"schema_version = 1\n")
            .stored("rules.lua", b"function on_tick() end\n");
        add_synth(&mut z, "pad.bin", 4096, 1);
        let mut bytes = z.finish();
        for (i, x) in &flips {
            let k = i.index(bytes.len());
            bytes[k] ^= x;
        }
        if truncate {
            bytes.truncate(cut.index(bytes.len() + 1));
        }
        let b2 = bytes.clone();
        let r = std::panic::catch_unwind(move || zip_check(&b2));
        let line = r.map_err(|_| proptest::test_runner::TestCaseError::fail("panic"))?;
        if let Err(e) = Vfs::from_zip_bytes(bytes, WEB_ZIP_LIMITS) {
            proptest::prop_assert_eq!(line, format!("ERR {e}"));
        }
    }
}
