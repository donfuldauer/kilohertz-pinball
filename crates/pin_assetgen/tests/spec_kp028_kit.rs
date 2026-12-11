//! #109 (KP-028) Independent Tester spec tests: `generate_kit_for_layout`
//! (REQ-CAB-002, D32 stable ids; acceptance "Asset hashes stable; IDs
//! resolve").

mod spec_kp028_support;

use pin_assetgen::art::playfield_from_layout;
use pin_assetgen::{KitManifest, generate_kit, generate_kit_for_layout, sha256_hex, stable_ids};
use spec_kp028_support::*;

/// D32 / REQ-CAB-002: same files, ids, paths and manifest order as
/// `generate_kit`; every file other than `img_playfield` byte-identical;
/// `img_playfield` is `art/playfield.png`, hashed with SHA-256, and decodes
/// to `playfield_from_layout`'s pixels; `generate_kit` keeps its own,
/// different, generic playfield.
#[test]
fn d32_kit_for_layout_is_generate_kit_with_the_layout_playfield() {
    let t = fixture_table();
    let meta = meta_of(&t);
    for (v, ins) in insert_variants().iter().enumerate() {
        let lay = fixture_layout(ins);
        let a = tmp(&format!("kit_layout_{v}"));
        let g = tmp(&format!("kit_generic_{v}"));
        let ka = generate_kit_for_layout(&meta, &lay, &t, &a).unwrap();
        let kg = generate_kit(&meta, &g).unwrap();
        assert_eq!(
            KitManifest::read(&a).unwrap(),
            ka,
            "assets.toml is the returned manifest"
        );
        let ids: Vec<&str> = ka.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            stable_ids().iter().map(String::as_str).collect::<Vec<_>>()
        );
        let (ta, tg) = (read_tree(&a), read_tree(&g));
        assert_eq!(
            ta.keys().collect::<Vec<_>>(),
            tg.keys().collect::<Vec<_>>(),
            "file lists"
        );
        for (x, y) in ka.entries.iter().zip(&kg.entries) {
            assert_eq!((&x.id, &x.path, &x.kind), (&y.id, &y.path, &y.kind));
            let bytes = &ta[&x.path];
            assert_eq!(sha256_hex(bytes), x.sha256_or_hash, "{}", x.id);
            if x.id == "img_playfield" {
                assert_eq!(x.path, "art/playfield.png");
                assert!(
                    bytes != &tg[&y.path],
                    "the layout playfield equals generate_kit's"
                );
                let decoded = image::load_from_memory(bytes).unwrap().to_rgb8();
                let lib = playfield_from_layout(&meta, &lay, &t);
                assert_eq!((decoded.width(), decoded.height()), (lib.width, lib.height));
                assert!(
                    decoded.as_raw() == &lib.data,
                    "art/playfield.png is not playfield_from_layout"
                );
            } else {
                assert_eq!(x.sha256_or_hash, y.sha256_or_hash, "{}", x.id);
                assert!(
                    bytes == &tg[&y.path],
                    "{} differs from generate_kit's",
                    x.id
                );
            }
        }
        let _ = std::fs::remove_dir_all(a);
        let _ = std::fs::remove_dir_all(g);
    }
}

/// Acceptance "Asset hashes stable" (D32): two runs are byte identical.
#[test]
fn d32_kit_for_layout_is_byte_stable() {
    let t = fixture_table();
    let meta = meta_of(&t);
    let lay = fixture_layout(&insert_variants()[1]);
    let (a, b) = (tmp("stable_a"), tmp("stable_b"));
    let ka = generate_kit_for_layout(&meta, &lay, &t, &a).unwrap();
    let kb = generate_kit_for_layout(&meta, &lay, &t, &b).unwrap();
    assert_eq!(ka, kb);
    assert!(read_tree(&a) == read_tree(&b), "two runs differ");
    // Regenerating into the same folder is idempotent.
    let again = generate_kit_for_layout(&meta, &lay, &t, &a).unwrap();
    assert_eq!(again, ka);
    assert!(read_tree(&a) == read_tree(&b));
    let _ = std::fs::remove_dir_all(a);
    let _ = std::fs::remove_dir_all(b);
}

/// D32 / REQ-CAB-002: an insert move or a theme-title change alters only
/// `img_playfield`'s hash (and, for the title, the cabinet art that draws the
/// theme title, #112 KP-031); nothing else in the kit depends on the layout.
#[test]
fn d32_only_the_playfield_hash_tracks_the_layout_and_theme_title() {
    let t = fixture_table();
    let meta = meta_of(&t);
    let ins = insert_variants()[0].clone();
    let hashes = |lay: &pin_core::schema::LayoutManifest,
                  tab: &pin_core::schema::TableManifest,
                  tag: &str| {
        let d = tmp(tag);
        let k = generate_kit_for_layout(&meta, lay, tab, &d).unwrap();
        let _ = std::fs::remove_dir_all(d);
        k.entries
            .into_iter()
            .map(|e| (e.id, e.sha256_or_hash))
            .collect::<Vec<_>>()
    };
    let base = hashes(&fixture_layout(&ins), &t, "h0");
    let mut moved = ins.clone();
    moved[3].1[1] -= 40.0;
    let m = hashes(&fixture_layout(&moved), &t, "h1");
    let r = hashes(
        &fixture_layout(&ins),
        &table("Renamed", &FIX_PALETTE, "geometric"),
        "h2",
    );
    // #112 KP-031 (REQ-CAB-002): the cabinet art drawn from
    // `table.effective_theme()` shows the theme title on these surfaces, so a
    // theme-title change alters them too (never a layout move).
    const TITLED: [&str; 7] = [
        "img_cabinet_side_left",
        "img_cabinet_side_right",
        "img_cabinet_front",
        "img_backbox_side_left",
        "img_backbox_side_right",
        "img_apron_score",
        "img_apron_instructions",
    ];
    assert_eq!(base.len(), m.len());
    assert_eq!(base.len(), r.len());
    for (other, title_changed) in [(&m, false), (&r, true)] {
        for (x, y) in base.iter().zip(other) {
            if x.0 == "img_playfield" || (title_changed && TITLED.contains(&x.0.as_str())) {
                assert_ne!(x.1, y.1, "{} did not change", x.0);
            } else {
                assert_eq!(x, y, "{} changed", x.0);
            }
        }
    }
}
