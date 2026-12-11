//! #112 (KP-031) Independent Tester spec tests: cabinet and backbox art
//! generated from the table theme (REQ-CAB-002, SPEC §7.3; Appendix F.3
//! item 2; D32). Analytic pixel assertions; black box on the brief's API.

mod spec_kp031_support;

use image::GenericImageView;
use pin_assetgen::art::{
    CABINET_ART, ColorType, Image, PLAYFIELD_MAX_SIDE_PX, cabinet_art, cabinet_art_size_px,
    palette_color,
};
use pin_assetgen::{
    AssetKind, KitManifest, MANIFEST_FILE, TableMeta, generate_kit, generate_kit_for_layout,
    sha256_hex, stable_ids,
};
use pin_core::fmath::max_f64;
use pin_core::schema::{CabinetGeometry, Theme};
use proptest::prelude::*;
use spec_kp031_support::*;

fn art(m: &TableMeta, t: &Theme, c: &CabinetGeometry, id: &str) -> Image {
    cabinet_art(m, t, c, id).unwrap_or_else(|| panic!("no art for {id}"))
}

fn png(m: &TableMeta, t: &Theme, c: &CabinetGeometry, id: &str) -> Vec<u8> {
    art(m, t, c, id).to_png().expect("png encodes")
}

const EXPECTED: [(&str, &str); 11] = [
    ("img_cabinet_side_left", "art/cabinet/side_left.png"),
    ("img_cabinet_side_right", "art/cabinet/side_right.png"),
    ("img_cabinet_front", "art/cabinet/front.png"),
    ("img_backbox_side_left", "art/backbox/side_left.png"),
    ("img_backbox_side_right", "art/backbox/side_right.png"),
    ("img_backbox_speaker_panel", "art/backbox/speaker_panel.png"),
    ("img_cabinet_coin_door", "art/cabinet/coin_door.png"),
    ("img_cabinet_blade_left", "art/cabinet/blade_left.png"),
    ("img_cabinet_blade_right", "art/cabinet/blade_right.png"),
    ("img_apron_score", "art/apron/score.png"),
    ("img_apron_instructions", "art/apron/instructions.png"),
];

/// REQ-CAB-002 / D32: the id table is exactly the 11 surfaces, with unique
/// ids, unique valid bundle paths and valid id characters.
#[test]
fn req_cab_002_ids_and_paths() {
    assert_eq!(CABINET_ART, &EXPECTED[..]);
    let mut ids = std::collections::BTreeSet::new();
    let mut paths = std::collections::BTreeSet::new();
    for (id, path) in CABINET_ART {
        assert!(ids.insert(*id), "dup id {id}");
        assert!(paths.insert(*path), "dup path {path}");
        assert!(
            id.chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
            "{id}"
        );
        assert!(!path.starts_with('/') && !path.contains('\\') && !path.contains(".."));
        assert!(path.split('/').all(|s| !s.is_empty() && s != "."), "{path}");
        assert!(path.ends_with(".png"));
    }
}

/// REQ-CAB-002: unknown ids give None.
#[test]
fn req_cab_002_unknown_id_is_none() {
    let t = apex_theme();
    let m = meta(&t, 0);
    let c = preset("classic_standard");
    for id in [
        "",
        "img_nope",
        "img_cabinet_side",
        "IMG_CABINET_FRONT",
        "art/cabinet/front.png",
    ] {
        assert!(cabinet_art(&m, &t, &c, id).is_none(), "{id}");
        assert!(cabinet_art_size_px(&c, id).is_none(), "{id}");
    }
}

/// REQ-CAB-002: sizes follow the mm -> px rule for every preset, and the
/// image has the right layout and a PNG that decodes to the same size.
#[test]
fn req_cab_002_sizes_per_preset() {
    let t = apex_theme();
    let m = meta(&t, 7);
    for p in PRESETS {
        let c = preset(p);
        for id in ids() {
            let want = expected_px(&c, id);
            assert_eq!(cabinet_art_size_px(&c, id), Some(want), "{p} {id}");
            let img = art(&m, &t, &c, id);
            assert_eq!((img.width, img.height), want, "{p} {id}");
            assert_eq!(img.color, ColorType::Rgb);
            assert_eq!(img.data.len(), (want.0 * want.1 * 3) as usize);
            let bytes = img.to_png().expect("png");
            let dec = image::load_from_memory(&bytes).expect("decodes");
            assert_eq!(dec.dimensions(), want, "{p} {id}");
        }
    }
}

/// REQ-CAB-002: the 2048 px cap on the longer side, hand-modified geometry.
#[test]
fn req_cab_002_size_cap() {
    let t = apex_theme();
    let m = meta(&t, 0);
    for len in [2048.0f32, 2049.0, 5000.0, 1e9] {
        let mut c = preset("classic_standard");
        c.body.length = len;
        for id in ids() {
            let want = expected_px(&c, id);
            assert!(want.0.max(want.1) <= PLAYFIELD_MAX_SIDE_PX, "{id}");
            assert_eq!(cabinet_art_size_px(&c, id), Some(want), "len {len} {id}");
            if len <= 5000.0 {
                let img = art(&m, &t, &c, id);
                assert_eq!((img.width, img.height), want, "len {len} {id}");
            }
        }
    }
}

/// REQ-CAB-002 (R11): degenerate geometry never panics and stays in 1..=2048.
#[test]
fn req_cab_002_degenerate_geometry() {
    let t = apex_theme();
    let m = meta(&t, 0);
    let bad = [0.0f32, -5.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY];
    type Setter = fn(&mut CabinetGeometry, f32);
    let setters: Vec<(&str, Setter)> = vec![
        ("body.length", |c, v| c.body.length = v),
        ("body.width", |c, v| c.body.width = v),
        ("body.front_height", |c, v| c.body.front_height = v),
        ("body.rear_height", |c, v| c.body.rear_height = v),
        ("body.wall_thickness", |c, v| c.body.wall_thickness = v),
        ("backbox.width", |c, v| c.backbox.width = v),
        ("backbox.height", |c, v| c.backbox.height = v),
        ("backbox.depth", |c, v| c.backbox.depth = v),
        ("backbox.speaker_panel_height", |c, v| {
            c.backbox.speaker_panel_height = v
        }),
        ("coin_door.width", |c, v| c.controls.coin_door.width = v),
        ("coin_door.height", |c, v| c.controls.coin_door.height = v),
    ];
    for (name, set) in setters {
        for v in bad {
            let mut c = preset("modern_standard");
            set(&mut c, v);
            for id in ids() {
                let (w, h) =
                    cabinet_art_size_px(&c, id).unwrap_or_else(|| panic!("{name}={v} {id}"));
                assert!(
                    w >= 1 && h >= 1 && w.max(h) <= 2048,
                    "{name}={v} {id}: {w}x{h}"
                );
                let img = art(&m, &t, &c, id);
                assert_eq!((img.width, img.height), (w, h), "{name}={v} {id}");
                assert_eq!(img.data.len(), (w * h * 3) as usize);
            }
        }
    }
}

/// REQ-CAB-002 (non-uniform): luminance sd >= 10 and >= 8 colours for every
/// id x preset x theme (images >= 16 x 16).
#[test]
fn req_cab_002_non_uniform() {
    for th in themes() {
        let m = meta(&th, 3);
        for p in PRESETS {
            let c = preset(p);
            for id in ids() {
                let img = art(&m, &th, &c, id);
                if img.width < 16 || img.height < 16 {
                    continue;
                }
                let (sd, n) = lum_std_and_colours(&img);
                assert!(sd >= 10.0, "{} {p} {id}: sd {sd}", th.title);
                assert!(n >= 8, "{} {p} {id}: {n} colours", th.title);
            }
        }
    }
}

/// REQ-CAB-002 / F.3 item 2 (theme palette): palette entries 0..3 occur as
/// exact pixel values, including empty and one-colour palettes.
#[test]
fn req_cab_002_uses_theme_palette() {
    let mut all = themes();
    let mut empty = apex_theme();
    empty.palette.clear();
    all.push(empty);
    for th in all {
        let m = meta(&th, 11);
        for p in PRESETS {
            let c = preset(p);
            for id in ids() {
                let img = art(&m, &th, &c, id);
                if img.width < 16 || img.height < 16 {
                    continue;
                }
                for i in 0..3 {
                    let col = palette_color(&m, i);
                    assert!(
                        has_colour(&img, col),
                        "{} {p} {id}: palette {i} {col:?} missing",
                        th.title
                    );
                }
            }
        }
    }
}

/// REQ-CAB-002 (stable hashes): equal inputs give identical PNG bytes and
/// SHA-256, independent of call order.
#[test]
fn req_cab_002_deterministic_and_order_independent() {
    for th in themes() {
        let m = meta(&th, 99);
        let c = preset("classic_widebody");
        let fwd: Vec<(String, Vec<u8>)> = ids()
            .into_iter()
            .map(|id| (id.to_string(), png(&m, &th, &c, id)))
            .collect();
        let mut rev: Vec<(String, Vec<u8>)> = ids()
            .into_iter()
            .rev()
            .map(|id| (id.to_string(), png(&m, &th, &c, id)))
            .collect();
        rev.reverse();
        assert_eq!(fwd, rev, "{}", th.title);
        for (id, b) in &fwd {
            assert_eq!(sha256_hex(b), sha256_hex(&png(&m, &th, &c, id)), "{id}");
        }
    }
}

fn differs(a: &TableMeta, ta: &Theme, b: &TableMeta, tb: &Theme, id: &str) -> bool {
    let c = preset("classic_standard");
    png(a, ta, &c, id) != png(b, tb, &c, id)
}

/// REQ-CAB-002 / F.3 item 2: palette and motif changes change every image.
#[test]
fn req_cab_002_palette_and_motif_vary_every_image() {
    let t = apex_theme();
    let m = meta(&t, 5);
    for k in 0..3 {
        let mut t2 = t.clone();
        t2.palette[k][0] ^= 0x40;
        t2.palette[k][2] = t2.palette[k][2].wrapping_add(0x55);
        let m2 = meta(&t2, 5);
        for id in ids() {
            assert!(differs(&m, &t, &m2, &t2, id), "palette[{k}] {id}");
        }
    }
    let motifs = ["geometric", "circuit", "stripes", "dots"];
    for id in ids() {
        for i in 0..4 {
            for j in (i + 1)..4 {
                let (mut a, mut b) = (t.clone(), t.clone());
                a.motif = motifs[i].into();
                b.motif = motifs[j].into();
                assert!(
                    differs(&m, &a, &m, &b, id),
                    "{id}: {} vs {}",
                    motifs[i],
                    motifs[j]
                );
            }
        }
    }
}

/// REQ-CAB-002: the title shows on the 7 title surfaces; other surfaces
/// still render fine.
#[test]
fn req_cab_002_title_varies_title_surfaces() {
    let t = apex_theme();
    let mut t2 = t.clone();
    t2.title = "Zed Quartz".into();
    let (m, m2) = (meta(&t, 5), meta(&t2, 5));
    let c = preset("classic_standard");
    for id in ids() {
        if TITLE_IDS.contains(&id) {
            assert!(differs(&m, &t, &m2, &t2, id), "{id}");
        } else {
            let img = art(&m2, &t2, &c, id);
            let (sd, n) = lum_std_and_colours(&img);
            assert!(sd >= 10.0 && n >= 8, "{id}");
        }
    }
}

/// REQ-CAB-002: the table seed varies the five side images (cabinet sides,
/// front, backbox sides; see DECISIONS.md).
#[test]
fn req_cab_002_seed_varies_sides() {
    let t = apex_theme();
    let (m, m2) = (meta(&t, 1), meta(&t, 2));
    for id in [
        "img_cabinet_side_left",
        "img_cabinet_side_right",
        "img_cabinet_front",
        "img_backbox_side_left",
        "img_backbox_side_right",
    ] {
        assert!(differs(&m, &t, &m2, &t, id), "{id}");
    }
}

/// REQ-CAB-002 (R11): an unknown motif id still renders every surface.
#[test]
fn req_cab_002_unknown_motif_is_total() {
    let mut t = apex_theme();
    t.motif = "no_such_motif \u{1f3b1}".into();
    let m = meta(&t, 0);
    let c = preset("classic_standard");
    for id in ids() {
        assert!(cabinet_art(&m, &t, &c, id).is_some(), "{id}");
    }
}

/// REQ-CAB-002 / D32: the 11 PNGs of one theme are pairwise different.
#[test]
fn req_cab_002_images_pairwise_distinct() {
    for th in themes() {
        let m = meta(&th, 0);
        for p in PRESETS {
            let c = preset(p);
            let pngs: Vec<(&str, Vec<u8>)> = ids()
                .into_iter()
                .map(|id| (id, png(&m, &th, &c, id)))
                .collect();
            for i in 0..pngs.len() {
                for j in (i + 1)..pngs.len() {
                    assert_ne!(pngs[i].1, pngs[j].1, "{p} {} vs {}", pngs[i].0, pngs[j].0);
                }
            }
        }
    }
}

fn geo_f32() -> impl Strategy<Value = f32> {
    prop_oneof![
        any::<f32>(),
        Just(f32::NAN),
        Just(f32::INFINITY),
        Just(f32::NEG_INFINITY),
        Just(-1.0f32),
        Just(0.0f32),
        -100.0f32..3000.0f32,
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    /// REQ-CAB-002 (R11): arbitrary titles, palettes, seeds and geometry never
    /// panic, always give Some for known ids and sizes within the rule.
    #[test]
    fn req_cab_002_robust_arbitrary_inputs(
        title in prop_oneof!["\\PC{0,64}", "\\PC{1000,1500}", Just(String::new())],
        palette in proptest::collection::vec(any::<[u8; 3]>(), 0..=16),
        seed in any::<u64>(),
        vals in proptest::collection::vec(geo_f32(), 11),
    ) {
        let th = Theme {
            title: title.clone(),
            palette: palette.clone(),
            motif: "geometric".into(),
            fonts: Default::default(),
        };
        let m = TableMeta { title, palette, seed };
        let mut c = preset("classic_standard");
        c.body.length = vals[0];
        c.body.width = vals[1];
        c.body.front_height = vals[2];
        c.body.rear_height = vals[3];
        c.body.wall_thickness = vals[4];
        c.backbox.width = vals[5];
        c.backbox.height = vals[6];
        c.backbox.depth = vals[7];
        c.backbox.speaker_panel_height = vals[8];
        c.controls.coin_door.width = vals[9];
        c.controls.coin_door.height = vals[10];
        for id in ids() {
            let (w, h) = surface_mm(&c, id);
            let sane = w.is_finite() && h.is_finite() && w > 0.0 && h > 0.0;
            let sz = cabinet_art_size_px(&c, id).expect("known id");
            prop_assert!(sz.0 >= 1 && sz.1 >= 1 && sz.0.max(sz.1) <= 2048);
            if sane && max_f64(w, h) < 1e12 {
                let want = rule_px(w, h);
                prop_assert!(sz.0.abs_diff(want.0) <= 1 && sz.1.abs_diff(want.1) <= 1,
                    "{id}: {sz:?} vs {want:?}");
            }
            let img = cabinet_art(&m, &th, &c, id).expect("some");
            prop_assert_eq!((img.width, img.height), sz);
            prop_assert_eq!(img.data.len(), (sz.0 * sz.1 * 3) as usize);
        }
    }
}

fn check_kit(dir: &std::path::Path, man: &KitManifest) {
    let n = man.entries.len();
    assert!(n >= 11);
    for (e, (id, path)) in man.entries[n - 11..].iter().zip(CABINET_ART) {
        assert_eq!((e.id.as_str(), e.path.as_str()), (*id, *path));
        assert_eq!(e.kind, AssetKind::Image);
    }
    let mut seen = std::collections::BTreeSet::new();
    for e in &man.entries {
        assert!(seen.insert(e.id.clone()), "dup {}", e.id);
        let bytes = std::fs::read(dir.join(&e.path)).unwrap_or_else(|_| panic!("{}", e.path));
        assert_eq!(sha256_hex(&bytes), e.sha256_or_hash, "{}", e.id);
    }
    assert_eq!(&KitManifest::read(dir).expect("reads"), man);
    let c = preset("classic_standard");
    for (id, path) in CABINET_ART {
        let bytes = std::fs::read(dir.join(path)).unwrap();
        let dec = image::load_from_memory(&bytes).expect("png decodes");
        assert_eq!(dec.dimensions(), expected_px(&c, id), "{id}");
    }
}

/// REQ-CAB-002 / D32 (kit): both generators write the 11 files at the tail of
/// the manifest, hashes match, output is byte-identical across runs, and the
/// stable ids end with the 11 ids.
#[test]
fn req_cab_002_kit() {
    let table = apex_table();
    let layout = apex_layout();
    let th = table.effective_theme();
    let m = TableMeta {
        title: th.title.clone(),
        palette: th.palette.clone(),
        seed: 0,
    };

    let ids_all = stable_ids();
    let n = ids_all.len();
    let new: Vec<String> = CABINET_ART.iter().map(|(i, _)| i.to_string()).collect();
    assert_eq!(&ids_all[n - 11..], &new[..]);
    assert!(ids_all[..n - 11].iter().all(|i| !new.contains(i)));
    let set: std::collections::BTreeSet<_> = ids_all.iter().collect();
    assert_eq!(set.len(), n);

    let (a1, a2, b1, b2) = (tmp("plain_a"), tmp("plain_b"), tmp("lay_a"), tmp("lay_b"));
    let ma1 = generate_kit(&m, &a1).unwrap();
    let ma2 = generate_kit(&m, &a2).unwrap();
    let mb1 = generate_kit_for_layout(&m, &layout, &table, &b1).unwrap();
    let mb2 = generate_kit_for_layout(&m, &layout, &table, &b2).unwrap();
    check_kit(&a1, &ma1);
    check_kit(&b1, &mb1);
    assert_eq!(ma1, ma2);
    assert_eq!(mb1, mb2);
    assert_eq!(read_tree(&a1), read_tree(&a2));
    assert_eq!(read_tree(&b1), read_tree(&b2));
    assert!(read_tree(&a1).contains_key(MANIFEST_FILE));
    // Same ids and order in both kits.
    let idl = |k: &KitManifest| k.entries.iter().map(|e| e.id.clone()).collect::<Vec<_>>();
    assert_eq!(idl(&ma1), idl(&mb1));
    assert_eq!(&idl(&ma1)[idl(&ma1).len() - 11..], &new[..]);
    if th.motif == "geometric" {
        let (ta, tb) = (read_tree(&a1), read_tree(&b1));
        for (_, path) in CABINET_ART {
            assert_eq!(ta[*path], tb[*path], "{path}");
        }
    }
    for d in [a1, a2, b1, b2] {
        let _ = std::fs::remove_dir_all(d);
    }
}

/// REQ-CAB-002 (visual support, not an assertion): with `KP031_DUMP_DIR` set,
/// writes the apex theme's 11 PNGs there for the verifier.
#[test]
fn req_cab_002_dump_images() {
    let Ok(dir) = std::env::var("KP031_DUMP_DIR") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let t = apex_theme();
    let m = meta(&t, 0);
    let c = preset("classic_standard");
    for (id, _) in CABINET_ART {
        std::fs::write(dir.join(format!("{id}.png")), png(&m, &t, &c, id)).unwrap();
    }
}
