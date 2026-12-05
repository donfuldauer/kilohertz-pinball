//! #177 KP-083 Independent Tester: the Node parity check of the real wasm32
//! engine module (REQ-WEB-002, REQ-WEB-003, REQ-WEB-005, REQ-WEB-006,
//! REQ-WEB-007; D43; acceptance "20/20 per-tick parity in Node").
//!
//! This wrapper generates everything natively into a scratch folder (the
//! included bundles with `rules.lua` and `rules.wasm`, per table a 60 000-tick
//! bot game "bot60", a 60 000-tick input recording "pat60" and a multiball
//! recording "mb8" with 8 extra balls, the CI replay fixture's 10 000-tick
//! recording, a 600 000-tick soak, the native corpus lines and the hostile
//! zips), checks that the native `pin_web_headless` output equals this
//! suite's own oracle for the 20 required cases, and runs
//! `spec_node/check_parity.mjs` with `node`, which compares the module with
//! native tick for tick and prints `equal 20/20`.
//!
//! Environment: `PIN_WEB_PKG` = directory with `pin_web.js` and
//! `pin_web_bg.wasm` (wasm-bindgen `--target web`). Without `node` or
//! `PIN_WEB_PKG` the test prints why and skips; with `PIN_REQUIRE_NODE=1` it
//! fails instead.

#[path = "spec_fixtures/support.rs"]
mod support;

use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use support::*;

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

fn put(dir: &Path, name: &str, bytes: &[u8]) -> String {
    let p = dir.join(name);
    std::fs::write(&p, bytes).expect("write");
    p.to_string_lossy().into_owned()
}

fn case(name: &str, bundle: &str, rec: &str, bytes: &[u8]) -> Value {
    json!({
        "name": name,
        "bundle": bundle,
        "recording": rec,
        "kind": kind_of(bytes).word(),
        "ticks": ticks_of(bytes),
    })
}

/// Writes the inputs and the manifest; returns the manifest path.
fn prepare(dir: &Path) -> PathBuf {
    let mut parity = Vec::new();
    let mut alloc = Vec::new();
    let mut stream = Vec::new();
    let mut oracle_checks: Vec<(String, Vec<u8>, Vec<u8>)> = Vec::new();
    let mut zips_of = std::collections::BTreeMap::new();
    for table in TABLES {
        for rules in Rules::BOTH {
            let b = bundle(table, rules);
            zips_of.insert(
                (table, rules.name()),
                put(dir, &format!("{table}_{}.zip", rules.name()), &b.zip),
            );
        }
        let recs = [
            ("bot60", bot_recording(table, 60_000, SEED + 30)),
            ("pat60", input_recording(table, 60_000, SEED + 31)),
            ("mb8", mb8(table, 20_000, SEED + 32)),
        ];
        for (what, bytes) in &recs {
            let rp = put(dir, &format!("{table}_{what}.khzrec"), bytes);
            for rules in Rules::BOTH {
                let zp = &zips_of[&(table, rules.name())];
                let name = format!("{table}_{what}_{}", rules.name());
                parity.push(case(&name, zp, &rp, bytes));
                oracle_checks.push((
                    name.clone(),
                    bundle(table, rules).zip.clone(),
                    bytes.clone(),
                ));
                if *what == "bot60" {
                    alloc.push(case(&name, zp, &rp, bytes));
                }
            }
            if *what == "pat60" {
                let zip = &bundle(table, Rules::Lua).zip;
                let rep = pin_web::headless::stream_check(zip, bytes, Kind::Input.web())
                    .expect("native stream_check");
                assert!(rep.passed(), "native stream check {table}: {rep}");
                let mut c = case(
                    &format!("{table}_pat60_lua"),
                    &zips_of[&(table, "lua")],
                    &rp,
                    bytes,
                );
                c["expected"] = json!(rep.to_string());
                stream.push(c);
            }
        }
    }
    // The CI replay fixture (Lua only) and the soak.
    let (ci_zip, _, golden) = ci_fixture();
    let sim = native_sim(&ci_zip, pin_sim::DEFAULT_SEED);
    let (sim, rec) = pin_sim::cli::record_pattern(sim, 10_000, false);
    assert_eq!(sim.state_hash(), golden);
    let ci_rec = rec.to_bytes();
    let czp = put(dir, "replay_table.zip", &ci_zip);
    let crp = put(dir, "replay_table_ci10000.khzrec", &ci_rec);
    let after = parity.len();
    parity.push(case("replay_table_ci10000_lua", &czp, &crp, &ci_rec));
    oracle_checks.push(("replay_table_ci10000_lua".into(), ci_zip, ci_rec));
    let soak = input_recording("apex_circuit", 600_000, SEED + 33);
    let srp = put(dir, "apex_circuit_soak600k.khzrec", &soak);
    parity.push(case(
        "apex_circuit_soak600k_lua",
        &zips_of[&("apex_circuit", "lua")],
        &srp,
        &soak,
    ));
    oracle_checks.push((
        "apex_circuit_soak600k_lua".into(),
        bundle("apex_circuit", Rules::Lua).zip.clone(),
        soak,
    ));
    assert_eq!(parity.len(), 20, "the 20 required parity cases");

    // Native headless output = this suite's oracle, for every required case.
    for (name, zip, rec) in &oracle_checks {
        let kind = kind_of(rec);
        let web = pin_web::headless::replay(zip, rec, kind.web()).expect("native replay");
        let want = oracle_digests(zip, rec, kind);
        if let Some(d) = first_diff(&want, &from_web(&web)) {
            panic!("{name}: native pin_web differs from the oracle: {d}");
        }
    }

    // Committed recordings as extra opaque inputs.
    let mut extra = Vec::new();
    let fixtures = repo_root().join("crates/pin_web/tests/fixtures/recordings");
    if let Ok(rd) = std::fs::read_dir(&fixtures) {
        let mut files: Vec<_> = rd.map(|e| e.expect("e").path()).collect();
        files.sort();
        for f in files {
            let n = f.file_stem().expect("stem").to_string_lossy().into_owned();
            let Some(table) = TABLES.iter().find(|t| n.starts_with(&format!("{t}_"))) else {
                continue;
            };
            let bytes = std::fs::read(&f).expect("read");
            let rp = f.to_string_lossy().into_owned();
            for rules in Rules::BOTH {
                let name = format!("committed_{n}_{}", rules.name());
                extra.push(case(&name, &zips_of[&(*table, rules.name())], &rp, &bytes));
            }
        }
    }

    // A corrupt recording.
    let mut bad = std::fs::read(parity[0]["recording"].as_str().expect("path")).expect("read");
    let mid = bad.len() / 2;
    bad[mid] ^= 0x10;
    let corrupt = json!({
        "bundle": parity[0]["bundle"],
        "recording": put(dir, "corrupt.khzrec", &bad),
        "kind": parity[0]["kind"],
    });

    // Native corpus lines.
    let corpora = json!({
        "lua_corpus": put(dir, "lua_corpus.txt", pin_web::headless::corpus::lua_corpus().as_bytes()),
        "audit_probes": put(dir, "audit_probes.txt", pin_web::headless::corpus::audit_probes().as_bytes()),
        "budget_edge": put(dir, "budget_edge.txt", pin_web::headless::corpus::budget_edge().as_bytes()),
        "wasm_corpus": put(dir, "wasm_corpus.txt", pin_web::headless::wasm_corpus::wasm_corpus().as_bytes()),
    });

    // Hostile zips (this suite's set, plus Python's when available) and
    // the valid bundles; expected = the native zip_check line, which for a
    // hostile archive is "ERR " + native Vfs::from_zip_bytes text.
    let zdir = dir.join("zips");
    std::fs::create_dir_all(&zdir).expect("zips dir");
    let mut zfiles: Vec<(String, Vec<u8>)> = Vec::new();
    for (name, bytes, _) in hostile_set() {
        let native =
            match pin_assets::Vfs::from_zip_bytes(bytes.clone(), pin_web::loader::WEB_ZIP_LIMITS) {
                Err(e) => e,
                Ok(_) => panic!("{name}: hostile zip opened natively"),
            };
        assert_eq!(pin_web::loader::zip_check(&bytes), format!("ERR {native}"));
        zfiles.push((format!("{name}.zip"), bytes));
    }
    for table in TABLES {
        for rules in Rules::BOTH {
            zfiles.push((
                format!("valid_{table}_{}.zip", rules.name()),
                bundle(table, rules).zip.clone(),
            ));
        }
    }
    if std::process::Command::new("python3")
        .arg("--version")
        .output()
        .is_ok_and(|o| o.status.success())
    {
        let py = dir.join("py");
        let script = repo_root().join("crates/pin_web/tests/spec_fixtures/make_hostile_zips.py");
        let o = std::process::Command::new("python3")
            .arg("-I")
            .arg(&script)
            .arg(&py)
            .arg(&bundle("sky_deck", Rules::Lua).dir)
            .output()
            .expect("python3");
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        let mut files: Vec<_> = std::fs::read_dir(&py)
            .expect("py")
            .map(|e| e.expect("e").path())
            .collect();
        files.sort();
        for f in files {
            let n = f.file_name().expect("n").to_string_lossy().into_owned();
            zfiles.push((n, std::fs::read(&f).expect("read")));
        }
    } else {
        eprintln!("python3 not installed: the Python-written zips are not in the Node set");
    }
    let zips: Vec<Value> = zfiles
        .iter()
        .map(|(n, bytes)| {
            json!({
                "name": n,
                "file": put(&zdir, n, bytes),
                "expected": pin_web::loader::zip_check(bytes),
            })
        })
        .collect();

    let manifest = json!({
        "parity": parity,
        "extra": extra,
        "after": after,
        "alloc": alloc,
        "stream": stream,
        "corrupt": corrupt,
        "corpora": corpora,
        "zips": zips,
    });
    let p = dir.join("manifest.json");
    std::fs::write(&p, serde_json::to_vec_pretty(&manifest).expect("json")).expect("manifest");
    p
}

/// REQ-WEB-002/003/005/006/007 in Node: 20/20 per-tick parity (3 tables ×
/// {bot60, pat60, mb8} × {Lua, rules.wasm}, the CI fixture, the 600 000-tick
/// soak), the committed recordings, `alloc_check` allocs=0 for 3 tables × 2
/// backends over 60 000 ticks, the Lua stream check, the four corpora line
/// for line, `zip_check` on the hostile set, and a corrupt recording giving
/// an `ERR` string with the module still usable.
#[test]
fn req_web_002_node_parity_20_of_20_and_module_corpora() {
    let require = std::env::var("PIN_REQUIRE_NODE").is_ok_and(|v| v == "1");
    let pkg = match pkg_dir() {
        Ok(p) => p,
        Err(why) => {
            assert!(
                !require,
                "PIN_REQUIRE_NODE=1 but the Node check cannot run: {why}"
            );
            eprintln!("SKIP req_web_002_node_parity (Node parity NOT run): {why}");
            return;
        }
    };
    let dir = big_stack(|| {
        let dir = scratch("node");
        prepare(&dir);
        dir
    });
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/spec_node/check_parity.mjs");
    let o = std::process::Command::new("node")
        .arg(&script)
        .arg(dir.join("manifest.json"))
        .env("PIN_WEB_PKG", &pkg)
        .env("PIN_WEB_HEADLESS", env!("CARGO_BIN_EXE_pin_web_headless"))
        .output()
        .expect("run node");
    let out = String::from_utf8_lossy(&o.stdout);
    let err = String::from_utf8_lossy(&o.stderr);
    println!("{out}");
    eprintln!("{err}");
    assert!(
        o.status.success(),
        "Node parity check failed ({}):\n{err}",
        o.status
    );
    assert!(
        out.contains("\nequal 20/20\n"),
        "20/20 per-tick parity line"
    );
    assert!(out.contains("alloc_check 6/6 allocs=0"), "alloc_check line");
    for c in [
        "lua_corpus equal 79/79",
        "budget_edge equal 1/1",
        "wasm_corpus equal 82/82",
    ] {
        assert!(out.contains(c), "missing `{c}`");
    }
    assert!(
        out.contains("audit_probes equal 14/14"),
        "audit probe lines"
    );
    assert!(out.trim_end().ends_with("PASS"));
    let _ = std::fs::remove_dir_all(&dir);
}
