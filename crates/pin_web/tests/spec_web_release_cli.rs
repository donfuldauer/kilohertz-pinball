//! REQ-WEB-002, REQ-TBL-004. Run the browser fixture workflow through the
//! native tools. Each rules VM needs its own table-bound recording, while
//! the actual tick digests must agree.

use pin_sim::replay::Recording;
use pin_web::fixtures::{self, Table};
use std::fs;
use std::process::Command;

#[test]
fn launch_recording_replays_both_rule_vms_and_rejects_a_spurious_dive() {
    let table = fixtures::build_table(Table::ApexCircuit).expect("build Apex Circuit");
    let dir = fixtures::scratch("release_cli").expect("scratch");
    let mut digests = Vec::new();
    for (vm, bytes) in [("lua", table.lua_zip), ("wasm", table.wasm_zip)] {
        let bundle = dir.join(format!("{vm}.pinbundle"));
        let recording = dir.join(format!("{vm}.khzrec"));
        fs::write(&bundle, &bytes).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_pin_web_fixtures"))
            .arg("--record-release")
            .arg(&bundle)
            .arg(&recording)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let rec = Recording::from_bytes(&fs::read(&recording).unwrap()).unwrap();
        assert_eq!(rec.table_hash, fixtures::table_hash(&bytes).unwrap());
        assert_eq!(rec.ticks, 5_000);
        assert!(!rec.events.is_empty());

        let out = Command::new(env!("CARGO_BIN_EXE_pin_web_headless"))
            .arg(&bundle)
            .arg(&recording)
            .arg("input")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let text = String::from_utf8(out.stdout).unwrap();
        assert_eq!(text.lines().count(), 5_001);
        for (tick, line) in text.lines().enumerate() {
            assert_eq!(
                line.split_once(' ').unwrap().0.parse::<usize>().unwrap(),
                tick
            );
        }
        digests.push(text);
    }
    for (tick, (lua, wasm)) in digests[0].lines().zip(digests[1].lines()).enumerate() {
        assert_eq!(lua, wasm, "release digests differ at tick {tick}");
    }

    // Apex has no reverse lower playfield, so it cannot prove that
    // the lower flipper and powered return on Deep Current worked.
    let invalid = dir.join("dive.khzrec");
    let out = Command::new(env!("CARGO_BIN_EXE_pin_web_fixtures"))
        .arg("--record-dive")
        .arg(dir.join("lua.pinbundle"))
        .arg(&invalid)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(1));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("Missing a clean powered lower-deck return")
    );
    assert!(!invalid.exists());
    fs::remove_dir_all(table.dir).unwrap();
    fs::remove_dir_all(dir).unwrap();
}
