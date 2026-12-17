//! #109 (KP-028) Independent Tester spec tests, deliverable 5: the
//! `pin_tablegen --playfield-art` command line, and a full command-line
//! build of the shipped apex_circuit table that loads (REQ-VIS-003, D32).

mod spec_kp028_support;

use spec_kp028_support::*;
use std::path::Path;
use std::process::{Command, Output};

fn tablegen(layout: &Path, table: &Path, out: &Path, art: bool) -> Output {
    let mut c = Command::new(env!("CARGO_BIN_EXE_pin_tablegen"));
    c.arg(layout)
        .arg("--table")
        .arg(table)
        .arg("--out")
        .arg(out);
    if art {
        c.arg("--playfield-art");
    }
    c.output().unwrap()
}

fn ok(o: &Output, what: &str) {
    assert!(
        o.status.success(),
        "{what}: exit {:?}\n{}",
        o.status.code(),
        String::from_utf8_lossy(&o.stderr)
    );
}

/// REQ-VIS-003 (brief 5): `--playfield-art` writes a glb referencing
/// `art/playfield.png` with TEXCOORD_0 on the floor and decks. Without
/// the flag those surfaces have neither. Textured model primitives keep
/// their own UVs in both builds. Compare each GLB with the library's.
#[test]
fn req_vis_003_playfield_art_flag_selects_generate_with_art() {
    for name in SHIPPED {
        let (layout, table, src) = shipped(name);
        let with = tmp(&format!("cli_with_{name}"));
        let without = tmp(&format!("cli_without_{name}"));
        let (l, t) = (src.join("layout.toml"), src.join("table.toml"));
        ok(&tablegen(&l, &t, &with, true), name);
        ok(&tablegen(&l, &t, &without, false), name);
        let gw = std::fs::read(with.join("playfield.glb")).unwrap();
        let gwo = std::fs::read(without.join("playfield.glb")).unwrap();
        let (jw, jwo) = (glb_json_text(&gw), glb_json_text(&gwo));
        assert!(
            jw.contains("art/playfield.png"),
            "{name}: flag glb lacks the art uri"
        );
        assert!(jw.contains("TEXCOORD_0"), "{name}: flag glb lacks UVs");
        assert!(
            !jwo.contains("art/playfield.png"),
            "{name}: plain glb names the art"
        );
        let mut expected = Vec::new();
        if name == "sky_deck" {
            expected.extend((0..4).map(|i| format!("model:falcon#{i}")));
        }
        for (glb, text, art) in [(&gwo, &jwo, false), (&gw, &jw, true)] {
            if art {
                expected.push("floor".to_owned());
                expected.extend((0..layout.decks.len()).map(|i| format!("decks[{i}]")));
            }
            expected.sort();
            let mut owners: Vec<_> = texcoord_nodes(&glb_json(glb))
                .into_iter()
                .filter_map(|(node, has)| has.then_some(node))
                .collect();
            owners.sort();
            assert_eq!(owners, expected, "{name}: UV owners, art = {art}");
            assert_eq!(
                text.matches("TEXCOORD_0").count(),
                expected.len(),
                "{name}: UV sets, art = {art}"
            );
        }
        let lib_art = pin_tablegen::layout::generate_from_dir(&layout, &table, &src, true).unwrap();
        let lib_plain =
            pin_tablegen::layout::generate_from_dir(&layout, &table, &src, false).unwrap();
        // A table with a backbox_layout.toml beside it may get the backbox
        // merged by the command line; the library comparison is for the
        // others.
        if !src.join("backbox_layout.toml").exists() {
            assert!(
                gw == lib_art.glb,
                "{name}: CLI --playfield-art glb != generate_with_art"
            );
            assert!(gwo == lib_plain.glb, "{name}: CLI glb != generate");
        }
        assert_eq!(
            std::fs::read_to_string(with.join("table.toml")).unwrap(),
            std::fs::read_to_string(without.join("table.toml")).unwrap(),
            "{name}: table.toml depends on the flag"
        );
        let _ = std::fs::remove_dir_all(with);
        let _ = std::fs::remove_dir_all(without);
    }
}

/// REQ-VIS-003 / D32 (brief 5): a full command-line build of apex_circuit
/// (tablegen with the flag, then the assetgen command line with the layout
/// flags) yields a bundle whose glb loads with `pin_assets::load_gltf`, the
/// floor textured with the decoded playfield art.
#[test]
fn req_vis_003_full_cli_build_of_apex_circuit_loads() {
    let (layout, table, src) = shipped("apex_circuit");
    let out = tmp("cli_full_apex");
    let (l, t) = (src.join("layout.toml"), src.join("table.toml"));
    ok(&tablegen(&l, &t, &out, true), "tablegen");
    // The build script's title and palette.
    pin_assetgen::cli::run(
        [
            "--title",
            "Apex Circuit",
            "--palette",
            "#0b132b,#1c2541,#ff6b35",
            "--out",
            &out.display().to_string(),
            "--layout",
            &l.display().to_string(),
            "--table",
            &t.display().to_string(),
        ]
        .map(String::from),
    )
    .unwrap_or_else(|e| panic!("assetgen CLI: {e}"));
    assert!(out.join("art/playfield.png").is_file());
    let scene = load_scene(&out);
    let floor = scene.meshes.iter().find(|m| m.name == "floor").unwrap();
    assert!(!floor.uvs.is_empty(), "floor has no UVs");
    // The art is the `playfield_art` material's texture (the floor keeps
    // `wood` until #114 KP-033 re-points it; #109 CI fix).
    let mat = scene
        .materials
        .iter()
        .find(|m| m.name == "playfield_art")
        .expect("playfield_art material");
    let img = &scene.images[mat.base_color_image.expect("art texture")];
    let s = f64::from(pin_assetgen::art::playfield_px_per_mm(&layout));
    assert_eq!(
        (img.width, img.height),
        (
            (f64::from(layout.playfield.width) * s).round() as u32,
            (f64::from(layout.playfield.length) * s).round() as u32
        )
    );
    assert_eq!(img.rgba8.len(), (img.width * img.height * 4) as usize);
    let _ = table;
    let _ = std::fs::remove_dir_all(out);
}
