//! #109 (KP-028) Independent Tester spec tests, deliverable 3: "Asset
//! hashes stable; IDs resolve" (REQ-CAB-002, D32: `img_playfield` ->
//! `art/playfield.png`), library and command-line builds.

mod spec_kp028_support;

use pin_assetgen::{KitManifest, TableMeta, generate_kit, sha256_hex, stable_ids};
use pin_core::schema::{LayoutManifest, TableManifest};
use spec_kp028_support::*;
use std::path::Path;
use std::process::Command;

/// The command-line build: `pin_tablegen L --table T --out D --playfield-art`
/// then the pin_assetgen command line (`pin_assetgen::cli::run`, the
/// binary's entry point; this crate's tests cannot run the other crate's
/// binary) with `--layout L --table T`.
fn cli_build(layout: &Path, table: &Path, meta: &TableMeta, out: &Path) {
    let o = Command::new(env!("CARGO_BIN_EXE_pin_tablegen"))
        .arg(layout)
        .arg("--table")
        .arg(table)
        .arg("--out")
        .arg(out)
        .arg("--playfield-art")
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "pin_tablegen --playfield-art failed: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    let palette: Vec<String> = meta.palette.iter().map(|c| hex(*c)).collect();
    let args = vec![
        "--title".to_owned(),
        meta.title.clone(),
        "--palette".to_owned(),
        palette.join(","),
        "--seed".to_owned(),
        meta.seed.to_string(),
        "--out".to_owned(),
        out.display().to_string(),
        "--layout".to_owned(),
        layout.display().to_string(),
        "--table".to_owned(),
        table.display().to_string(),
    ];
    pin_assetgen::cli::run(args).unwrap_or_else(|e| panic!("pin_assetgen CLI: {e}"));
}

fn fixture() -> (LayoutManifest, TableManifest, String, String) {
    let ins = &insert_variants()[0];
    let t = fixture_table_toml(FIX_TITLE, &FIX_PALETTE, "geometric");
    let l = fixture_layout_toml(ins);
    (
        fixture_layout(ins),
        fixture_table(FIX_TITLE, &FIX_PALETTE, "geometric"),
        l,
        t,
    )
}

fn assert_same_tree(a: &Path, b: &Path, what: &str) {
    let (ta, tb) = (read_tree(a), read_tree(b));
    assert_eq!(
        ta.keys().collect::<Vec<_>>(),
        tb.keys().collect::<Vec<_>>(),
        "{what}: file lists differ"
    );
    for (k, v) in &ta {
        assert!(v == &tb[k], "{what}: {k} differs");
    }
}

/// D32 / REQ-CAB-002: `img_playfield` resolves to `art/playfield.png`, its
/// hash is the file's SHA-256, the ids are `stable_ids()`, and the glb's
/// image uri is that path.
fn check_ids_resolve(dir: &Path, what: &str) -> KitManifest {
    let kit = KitManifest::read(dir).unwrap();
    let ids: Vec<String> = kit.entries.iter().map(|e| e.id.clone()).collect();
    assert_eq!(ids, stable_ids(), "{what}: ids");
    let e = kit.get("img_playfield").expect("img_playfield");
    assert_eq!(e.path, "art/playfield.png", "{what}");
    let bytes = std::fs::read(dir.join(&e.path)).unwrap();
    assert_eq!(
        e.sha256_or_hash,
        sha256_hex(&bytes),
        "{what}: img_playfield hash"
    );
    for e in &kit.entries {
        let bytes =
            std::fs::read(dir.join(&e.path)).unwrap_or_else(|_| panic!("{what}: {}", e.path));
        assert_eq!(e.sha256_or_hash, sha256_hex(&bytes), "{what}: {}", e.id);
    }
    let glb = std::fs::read(dir.join("playfield.glb")).unwrap();
    let json = glb_json(&glb);
    let uris: Vec<&str> = json
        .get("images")
        .map(Json::arr)
        .unwrap_or(&[])
        .iter()
        .filter_map(|i| i.get("uri").and_then(Json::str))
        .collect();
    assert!(
        uris.contains(&e.path.as_str()),
        "{what}: glb image uris {uris:?}"
    );
    // The id resolves through the loader too.
    let scene = load_scene(dir);
    assert!(
        scene.images.iter().any(|i| i.width > 0),
        "{what}: no decoded image"
    );
    kit
}

/// Acceptance "Asset hashes stable; IDs resolve" (D32, REQ-CAB-002): two
/// library builds and one command-line build of the same table are byte
/// identical (playfield.glb, table.toml, assets.toml, art/playfield.png and
/// every kit file), and the ids resolve.
#[test]
fn d32_builds_are_byte_identical_and_ids_resolve() {
    let (layout, table, ltext, ttext) = fixture();
    let meta = meta_of(&table);
    let a = tmp("hash_a");
    let b = tmp("hash_b");
    build_bundle(&layout, &table, &meta, &a);
    build_bundle(&layout, &table, &meta, &b);
    assert_same_tree(&a, &b, "library build twice");
    check_ids_resolve(&a, "library");

    let src = tmp("hash_src");
    std::fs::write(src.join("layout.toml"), ltext).unwrap();
    std::fs::write(src.join("table.toml"), ttext).unwrap();
    let c = tmp("hash_cli");
    cli_build(&src.join("layout.toml"), &src.join("table.toml"), &meta, &c);
    let d = tmp("hash_cli2");
    cli_build(&src.join("layout.toml"), &src.join("table.toml"), &meta, &d);
    assert_same_tree(&c, &d, "CLI build twice");
    assert_same_tree(&a, &c, "library vs CLI build");
    check_ids_resolve(&c, "CLI");
    for dir in [a, b, c, d, src] {
        let _ = std::fs::remove_dir_all(dir);
    }
}

/// D32 / REQ-CAB-002 (brief 3): every kit file other than `img_playfield`
/// equals `generate_kit`'s byte for byte, with the same ids, paths and
/// order; `generate_kit` keeps its own generic `art/playfield.png`, which
/// differs from the layout one.
#[test]
fn d32_layout_kit_differs_from_generate_kit_only_in_the_playfield() {
    let (layout, table, _, _) = fixture();
    let meta = meta_of(&table);
    let a = tmp("kit_layout");
    build_bundle(&layout, &table, &meta, &a);
    let g = tmp("kit_generic");
    let gk = generate_kit(&meta, &g).unwrap();
    let ak = KitManifest::read(&a).unwrap();
    assert_eq!(ak.entries.len(), gk.entries.len());
    for (x, y) in ak.entries.iter().zip(&gk.entries) {
        assert_eq!((&x.id, &x.path), (&y.id, &y.path));
        let (bx, by) = (
            std::fs::read(a.join(&x.path)).unwrap(),
            std::fs::read(g.join(&y.path)).unwrap(),
        );
        if x.id == "img_playfield" {
            assert_ne!(x.sha256_or_hash, y.sha256_or_hash);
            assert!(bx != by, "the layout playfield equals generate_kit's");
        } else {
            assert_eq!(x.sha256_or_hash, y.sha256_or_hash, "{}", x.id);
            assert!(bx == by, "{} differs from generate_kit's", x.id);
        }
    }
    let _ = std::fs::remove_dir_all(a);
    let _ = std::fs::remove_dir_all(g);
}

fn kit_hashes(
    layout: &LayoutManifest,
    table: &TableManifest,
    meta: &TableMeta,
    tag: &str,
) -> Vec<(String, String)> {
    let d = tmp(tag);
    build_bundle(layout, table, meta, &d);
    let k = KitManifest::read(&d).unwrap();
    let _ = std::fs::remove_dir_all(d);
    k.entries
        .into_iter()
        .map(|e| (e.id, e.sha256_or_hash))
        .collect()
}

fn split(h: &[(String, String)]) -> (String, Vec<(String, String)>) {
    let pf = h
        .iter()
        .find(|(i, _)| i == "img_playfield")
        .unwrap()
        .1
        .clone();
    (
        pf,
        h.iter()
            .filter(|(i, _)| i != "img_playfield")
            .cloned()
            .collect(),
    )
}

/// D32 / REQ-CAB-002 (brief 3): changing the theme title or an insert
/// position changes `art/playfield.png`'s hash and no other kit hash;
/// changing the palette changes the playfield hash and leaves the other
/// files as `generate_kit` makes them for the new palette.
#[test]
fn d32_playfield_hash_tracks_title_palette_and_inserts() {
    let ins = insert_variants()[0].clone();
    let layout = fixture_layout(&ins);
    let table = fixture_table(FIX_TITLE, &FIX_PALETTE, "geometric");
    let meta = meta_of(&table);
    let (pf0, rest0) = split(&kit_hashes(&layout, &table, &meta, "h_base"));

    let mut moved = ins.clone();
    moved[0].1 = [moved[0].1[0] + 37.0, moved[0].1[1] + 51.0];
    let (pf1, rest1) = split(&kit_hashes(
        &fixture_layout(&moved),
        &table,
        &meta,
        "h_moved",
    ));
    assert_ne!(pf1, pf0, "moving an insert did not change the playfield");
    assert_eq!(rest1, rest0, "moving an insert changed another kit file");

    let retitled = fixture_table("Another Title", &FIX_PALETTE, "geometric");
    let (pf2, rest2) = split(&kit_hashes(&layout, &retitled, &meta, "h_title"));
    assert_ne!(pf2, pf0, "the theme title did not change the playfield");
    // #112 KP-031 (REQ-CAB-002): exactly the seven cabinet surfaces that draw
    // the theme title change too; every other kit file stays byte-equal.
    const TITLED: [&str; 7] = [
        "img_cabinet_side_left",
        "img_cabinet_side_right",
        "img_cabinet_front",
        "img_backbox_side_left",
        "img_backbox_side_right",
        "img_apron_score",
        "img_apron_instructions",
    ];
    assert_eq!(rest2.len(), rest0.len());
    for (a, b) in rest0.iter().zip(&rest2) {
        assert_eq!(a.0, b.0, "kit entry order changed");
        if TITLED.contains(&a.0.as_str()) {
            assert_ne!(a.1, b.1, "{} did not change with the theme title", a.0);
        } else {
            assert_eq!(a, b, "the theme title changed another kit file: {}", a.0);
        }
    }
    for id in TITLED {
        assert!(
            pin_assetgen::art::CABINET_ART.iter().any(|(i, _)| *i == id),
            "{id} is not a cabinet art id"
        );
    }

    let pal = [[0x30, 0x10, 0x50], [0x10, 0xc0, 0x80], [0xc0, 0xc0, 0x20]];
    let repal = fixture_table(FIX_TITLE, &pal, "geometric");
    let meta3 = meta_of(&repal);
    let (pf3, rest3) = split(&kit_hashes(&layout, &repal, &meta3, "h_palette"));
    assert_ne!(pf3, pf0, "the palette did not change the playfield");
    let g = tmp("h_palette_generic");
    let gk = generate_kit(&meta3, &g).unwrap();
    let _ = std::fs::remove_dir_all(g);
    let (_, grest) = split(
        &gk.entries
            .into_iter()
            .map(|e| (e.id, e.sha256_or_hash))
            .collect::<Vec<_>>(),
    );
    assert_eq!(
        rest3, grest,
        "other kit files differ from generate_kit's for the new palette"
    );
}
