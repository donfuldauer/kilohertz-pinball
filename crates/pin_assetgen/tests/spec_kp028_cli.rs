//! #109 (KP-028) Independent Tester spec tests: the pin_assetgen command
//! line with `--layout <layout.toml> --table <table.toml>` (REQ-CAB-002,
//! D32; R11 for bad inputs).

mod spec_kp028_support;

use pin_assetgen::generate_kit_for_layout;
use spec_kp028_support::*;
use std::path::Path;
use std::process::{Command, Output};

fn cli(args: &[&str], out: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pin_assetgen"))
        .args(args)
        .arg("--out")
        .arg(out)
        .output()
        .unwrap()
}

fn sources(tag: &str) -> (std::path::PathBuf, String, String) {
    let src = tmp(tag);
    let l = src.join("layout.toml");
    let t = src.join("table.toml");
    std::fs::write(
        &l,
        layout_toml(514.0, 1070.0, &fixture_lanes(), &insert_variants()[2]),
    )
    .unwrap();
    std::fs::write(&t, table_toml(FIX_TITLE, &FIX_PALETTE, "geometric", &[])).unwrap();
    (src, l.display().to_string(), t.display().to_string())
}

/// REQ-CAB-002 / D32: `pin_assetgen --title --palette --out --layout
/// --table` writes exactly what `generate_kit_for_layout` writes for the
/// same title and palette (and seed).
#[test]
fn req_cab_002_cli_layout_flags_equal_generate_kit_for_layout() {
    let (src, l, t) = sources("cli_src");
    let palette: Vec<String> = FIX_PALETTE.iter().map(|c| hex(*c)).collect();
    let pal = palette.join(",");
    for seed in ["0", "7"] {
        let out = tmp("cli_out");
        let o = cli(
            &[
                "--title",
                FIX_TITLE,
                "--palette",
                &pal,
                "--seed",
                seed,
                "--layout",
                &l,
                "--table",
                &t,
            ],
            &out,
        );
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let table = fixture_table();
        let lay = fixture_layout(&insert_variants()[2]);
        let mut meta = meta_of(&table);
        meta.seed = seed.parse().unwrap();
        let lib = tmp("cli_lib");
        generate_kit_for_layout(&meta, &lay, &table, &lib).unwrap();
        let (a, b) = (read_tree(&out), read_tree(&lib));
        assert_eq!(a.keys().collect::<Vec<_>>(), b.keys().collect::<Vec<_>>());
        for (k, v) in &a {
            assert!(
                v == &b[k],
                "seed {seed}: {k} differs from generate_kit_for_layout"
            );
        }
        let _ = std::fs::remove_dir_all(out);
        let _ = std::fs::remove_dir_all(lib);
    }
    let _ = std::fs::remove_dir_all(src);
}

/// REQ-CAB-002: `--layout` and `--table` only together: either alone is a
/// usage error (non-zero exit, usage text on stderr, nothing written).
#[test]
fn req_cab_002_cli_layout_and_table_flags_only_together() {
    let (src, l, t) = sources("cli_one");
    for args in [["--layout", l.as_str()], ["--table", t.as_str()]] {
        let out = tmp("cli_one_out");
        let mut v = vec!["--title", "T"];
        v.extend_from_slice(&args);
        let o = cli(&v, &out);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success(), "{args:?} alone succeeded");
        assert!(
            o.status.code().is_some_and(|c| c != 101),
            "{args:?}: {:?}\n{err}",
            o.status
        );
        assert!(
            err.to_lowercase().contains("usage"),
            "{args:?}: no usage text: {err}"
        );
        assert!(!out.join("assets.toml").exists(), "{args:?}: wrote a kit");
        let _ = std::fs::remove_dir_all(out);
    }
    let _ = std::fs::remove_dir_all(src);
}

/// R11: an unreadable or malformed layout/table is a clean error (non-zero
/// exit, a message, no panic).
#[test]
fn r11_cli_bad_layout_or_table_fails_cleanly() {
    let (src, l, t) = sources("cli_bad");
    let junk = src.join("junk.toml");
    std::fs::write(&junk, b"\xff\xfe[playfield\nwidth = \"x\"").unwrap();
    let junk = junk.display().to_string();
    let missing = src.join("missing.toml").display().to_string();
    for (lay, tab) in [(&junk, &t), (&l, &junk), (&missing, &t), (&l, &missing)] {
        let out = tmp("cli_bad_out");
        let o = cli(&["--title", "T", "--layout", lay, "--table", tab], &out);
        let err = String::from_utf8_lossy(&o.stderr);
        assert!(!o.status.success(), "{lay} {tab}: succeeded");
        assert!(
            o.status.code().is_some_and(|c| c != 101),
            "{lay} {tab}: {:?}\n{err}",
            o.status
        );
        assert!(!err.contains("panicked"), "{err}");
        assert!(!err.trim().is_empty());
        let _ = std::fs::remove_dir_all(out);
    }
    let _ = std::fs::remove_dir_all(src);
}
