//! The plain test table keeps its art byte for byte: its theme asks for no
//! lettering, label, card or trim style, so every per-table look falls back
//! to the default drawing.

use pin_assetgen::{TableMeta, generate_kit_for_layout, generate_kit_for_layout_hd, sha256_hex};
use pin_core::schema::LayoutManifest;
use pin_core::schema::table::TableManifest;
use std::path::{Path, PathBuf};

/// SHA-256 of the greybox `assets.toml` (which lists the SHA-256 of every
/// generated file) as `tables/greybox/build.sh` writes it (high print
/// density), recorded on the base commit 22d21b76 before the per-table
/// looks were added.
const GREYBOX_HD_MANIFEST: &str =
    "6f7da1732ba4b3c6f50ea06ab950f8480800612e4275ef7710183b3aad770a6e";
/// The same at the standard print density.
const GREYBOX_MANIFEST: &str = "3d8a714f6da7b2bacf727aaba6b641441af254ddb6f9dc81d8e9d3bd45740585";

fn greybox() -> (TableMeta, LayoutManifest, TableManifest) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/greybox");
    let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
    let layout = LayoutManifest::from_toml_str(&read("layout.toml")).unwrap();
    let table = TableManifest::from_toml_str(&read("table.toml")).unwrap();
    // The flags of tables/greybox/build.sh.
    let meta = TableMeta {
        title: "Grey Box".into(),
        palette: vec![[0x2b, 0x2d, 0x42], [0x8d, 0x99, 0xae], [0xef, 0x23, 0x3c]],
        seed: 0,
    };
    (meta, layout, table)
}

fn scratch(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("pin_assetgen_look_{tag}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn greybox_art_is_byte_identical_to_the_base_commit() {
    let (meta, layout, table) = greybox();
    assert!(table.theme.is_none(), "greybox has no [theme]");
    for (hd, want) in [(true, GREYBOX_HD_MANIFEST), (false, GREYBOX_MANIFEST)] {
        let dir = scratch(if hd { "hd" } else { "std" });
        let write = if hd {
            generate_kit_for_layout_hd
        } else {
            generate_kit_for_layout
        };
        write(&meta, &layout, &table, &dir).unwrap();
        let got = sha256_hex(&std::fs::read(dir.join("assets.toml")).unwrap());
        println!("greybox hd={hd} manifest {got}");
        assert_eq!(got, want, "greybox kit changed (hd={hd})");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
