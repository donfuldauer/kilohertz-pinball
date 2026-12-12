//! #112 KP-031 Implementer tests: cabinet and backbox art from the table
//! theme (REQ-CAB-002, SPEC §7.3; SPEC Appendix F.3 item 2; D32).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

use pin_assetgen::art::{
    APRON_CARD_HEIGHT_MM, APRON_INSTRUCTION_LINES, APRON_SCORE_HEADING, BLADE_ART_HEIGHT_MM,
    CABINET_ART, ColorType, Image, PLAYFIELD_MAX_SIDE_PX, cabinet_art, cabinet_art_size_px, luma,
    palette_color,
};
use pin_assetgen::{
    AssetKind, KIT_CABINET_PRESET, KitManifest, TableMeta, generate_kit, generate_kit_for_layout,
    sha256_hex, stable_ids,
};
use pin_core::schema::table::TableManifest;
use pin_core::schema::{CabinetGeometry, LayoutManifest, Theme};
use proptest::prelude::*;

const PRESETS: [&str; 3] = ["classic_standard", "classic_widebody", "modern_standard"];
const MOTIFS: [&str; 5] = ["geometric", "circuit", "stripes", "dots", "zigzag"];
/// The ids whose image shows the title (brief point 3).
const TITLED: [&str; 7] = [
    "img_cabinet_side_left",
    "img_cabinet_side_right",
    "img_cabinet_front",
    "img_backbox_side_left",
    "img_backbox_side_right",
    "img_apron_score",
    "img_apron_instructions",
];

struct TempDir(PathBuf);

impl std::ops::Deref for TempDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn temp_dir(tag: &str) -> TempDir {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "pin_assetgen_kp031_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    TempDir(dir)
}

fn apex() -> TableMeta {
    TableMeta {
        title: "Apex Circuit".into(),
        palette: vec![[0x0b, 0x13, 0x2b], [0x1c, 0x25, 0x41], [0xff, 0x6b, 0x35]],
        seed: 0,
    }
}

fn theme(title: &str, motif: &str) -> Theme {
    Theme {
        title: title.into(),
        palette: Vec::new(),
        motif: motif.into(),
        fonts: BTreeMap::new(),
    }
}

fn preset(id: &str) -> CabinetGeometry {
    CabinetGeometry::preset(id).unwrap()
}

fn palettes() -> Vec<Vec<[u8; 3]>> {
    vec![
        apex().palette,
        vec![],
        vec![[0, 0, 0]],
        vec![[255, 255, 255]; 3],
        vec![
            [0xf4, 0xf1, 0xde],
            [0xe0, 0x7a, 0x5f],
            [0x3d, 0x40, 0x5b],
            [0x81, 0xb2, 0x9a],
        ],
        vec![[10, 200, 30], [200, 10, 30]],
    ]
}

fn luma_std(img: &Image) -> f64 {
    let l: Vec<f64> = img
        .data
        .chunks_exact(3)
        .map(|c| f64::from(luma([c[0], c[1], c[2]])))
        .collect();
    let n = l.len() as f64;
    let mean = l.iter().sum::<f64>() / n;
    (l.iter().map(|v| (v - mean) * (v - mean)).sum::<f64>() / n).sqrt()
}

fn contains(img: &Image, c: [u8; 3]) -> bool {
    img.data.chunks_exact(3).any(|p| p == c)
}

fn png(meta: &TableMeta, th: &Theme, cab: &CabinetGeometry, id: &str) -> Vec<u8> {
    cabinet_art(meta, th, cab, id).unwrap().to_png().unwrap()
}

fn all_pngs(meta: &TableMeta, th: &Theme, cab: &CabinetGeometry) -> Vec<Vec<u8>> {
    CABINET_ART
        .iter()
        .map(|(id, _)| png(meta, th, cab, id))
        .collect()
}

/// REQ-CAB-002 (decision D-2): the size rule on the three presets.
#[test]
fn req_cab_002_sizes_for_the_three_presets() {
    let want: [(&str, [(u32, u32); 11]); 3] = [
        (
            "classic_standard",
            [
                (1315, 605),
                (1315, 605),
                (560, 400),
                (250, 730),
                (250, 730),
                (730, 200),
                (300, 330),
                (1315, 150),
                (1315, 150),
                (261, 100),
                (261, 100),
            ],
        ),
        (
            "classic_widebody",
            [
                (1315, 605),
                (1315, 605),
                (630, 400),
                (250, 730),
                (250, 730),
                (730, 200),
                (300, 330),
                (1315, 150),
                (1315, 150),
                (296, 100),
                (296, 100),
            ],
        ),
        (
            "modern_standard",
            [
                (1308, 603),
                (1308, 603),
                (559, 413),
                (250, 711),
                (250, 711),
                (705, 220),
                (300, 330),
                (1308, 150),
                (1308, 150),
                // (559 - 38) / 2 = 260.5 rounds away from zero.
                (261, 100),
                (261, 100),
            ],
        ),
    ];
    assert_eq!(BLADE_ART_HEIGHT_MM, 150.0);
    assert_eq!(APRON_CARD_HEIGHT_MM, 100.0);
    for (p, sizes) in want {
        let cab = preset(p);
        for ((id, _), size) in CABINET_ART.iter().zip(sizes) {
            assert_eq!(cabinet_art_size_px(&cab, id), Some(size), "{p} {id}");
            let img = cabinet_art(&apex(), &theme("Apex Circuit", "geometric"), &cab, id).unwrap();
            assert_eq!((img.width, img.height), size, "{p} {id}");
            assert_eq!(img.color, ColorType::Rgb);
            assert_eq!(img.data.len(), size.0 as usize * size.1 as usize * 3);
        }
    }
}

/// REQ-CAB-002 (D-2): a side longer than 2048 mm scales the surface so its
/// longer side is 2048 px; unknown ids are None.
#[test]
fn req_cab_002_size_cap() {
    let mut cab = preset("classic_standard");
    cab.body.length = 4096.0;
    cab.body.front_height = 400.0;
    cab.body.rear_height = 1000.0;
    assert_eq!(
        cabinet_art_size_px(&cab, "img_cabinet_side_left"),
        Some((2048, 500))
    );
    assert_eq!(
        cabinet_art_size_px(&cab, "img_cabinet_blade_right"),
        Some((2048, 75))
    );
    cab.backbox.height = 3000.0;
    cab.backbox.depth = 1000.0;
    // 1000 * 2048 / 3000 = 682.67.
    assert_eq!(
        cabinet_art_size_px(&cab, "img_backbox_side_right"),
        Some((683, 2048))
    );
    let img = cabinet_art(
        &apex(),
        &theme("Apex", "dots"),
        &cab,
        "img_backbox_side_right",
    )
    .unwrap();
    assert_eq!((img.width, img.height), (683, 2048));
    assert_eq!(cabinet_art_size_px(&cab, "img_playfield"), None);
    assert!(cabinet_art(&apex(), &theme("A", "dots"), &cab, "").is_none());
}

/// REQ-CAB-002 (D-2): non-finite, zero, negative and sub-1 mm dimensions
/// count as 1 mm.
#[test]
fn req_cab_002_degenerate_geometry() {
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 0.0, -10.0, 0.4] {
        let mut cab = preset("classic_standard");
        cab.body.length = bad;
        cab.body.width = bad;
        cab.body.front_height = bad;
        cab.body.rear_height = bad;
        cab.body.wall_thickness = 0.0;
        cab.backbox.width = bad;
        cab.backbox.height = bad;
        cab.backbox.depth = bad;
        cab.backbox.speaker_panel_height = bad;
        cab.controls.coin_door.width = bad;
        cab.controls.coin_door.height = bad;
        let want = [
            (1, 1),
            (1, 1),
            (1, 1),
            (1, 1),
            (1, 1),
            (1, 1),
            (1, 1),
            (1, 150),
            (1, 150),
            (1, 100),
            (1, 100),
        ];
        for ((id, _), want) in CABINET_ART.iter().zip(want) {
            assert_eq!(cabinet_art_size_px(&cab, id), Some(want), "{bad} {id}");
            let img = cabinet_art(&apex(), &theme("Apex", "circuit"), &cab, id).unwrap();
            assert_eq!((img.width, img.height), want);
            assert!(img.to_png().is_some());
        }
    }
}

/// REQ-CAB-002 / F.3 item 2 (properties 4a, 4b): every surface is
/// non-uniform (luma standard deviation >= 10) and holds palette entries 0,
/// 1 and 2 as exact pixels, over presets, palettes and motifs.
#[test]
fn req_cab_002_non_uniform_and_uses_the_palette() {
    let mut worst = f64::MAX;
    for p in PRESETS {
        let cab = preset(p);
        for (k, pal) in palettes().into_iter().enumerate() {
            let meta = TableMeta {
                palette: pal,
                ..apex()
            };
            let motif = MOTIFS[k % MOTIFS.len()];
            for (id, _) in CABINET_ART {
                let img = cabinet_art(&meta, &theme("Apex Circuit", motif), &cab, id).unwrap();
                let sd = luma_std(&img);
                worst = pin_core::fmath::min_f64(worst, sd);
                assert!(sd >= 10.0, "{p} {id} {motif}: luma std {sd}");
                for i in 0..3 {
                    let c = palette_color(&meta, i);
                    assert!(contains(&img, c), "{p} {id} {motif}: palette {i} {c:?}");
                }
            }
        }
    }
    // Margin over the acceptance floor.
    assert!(worst >= 15.0, "worst luma std {worst}");
}

/// REQ-CAB-002 (4c): identical inputs give byte-identical PNGs.
#[test]
fn req_cab_002_deterministic() {
    for p in PRESETS {
        let cab = preset(p);
        for motif in MOTIFS {
            let th = theme("Apex Circuit", motif);
            assert_eq!(all_pngs(&apex(), &th, &cab), all_pngs(&apex(), &th, &cab));
        }
    }
}

/// REQ-CAB-002 / D32 (4d): every image follows the theme: palette entries
/// and the motif change all eleven, the title changes the seven titled ones
/// (and only those), the seed changes every one (at least the cabinet and
/// backbox sides).
#[test]
fn req_cab_002_varies_with_the_theme() {
    let cab = preset("classic_standard");
    let th = theme("Apex Circuit", "geometric");
    let mut meta = apex();
    meta.palette.push([0x5b, 0xc0, 0xbe]);
    let base = all_pngs(&meta, &th, &cab);
    let all_differ = |other: &[Vec<u8>], what: &str| {
        for (i, (a, b)) in base.iter().zip(other).enumerate() {
            assert_ne!(a, b, "{what}: {} unchanged", CABINET_ART[i].0);
        }
    };
    for entry in 0..meta.palette.len() {
        let mut m = meta.clone();
        m.palette[entry][1] ^= 0x10;
        all_differ(&all_pngs(&m, &th, &cab), &format!("palette[{entry}]"));
    }
    for motif in ["circuit", "stripes", "dots", "zigzag"] {
        all_differ(&all_pngs(&meta, &theme("Apex Circuit", motif), &cab), motif);
    }
    let mut m = meta.clone();
    m.seed = 1;
    all_differ(&all_pngs(&m, &th, &cab), "seed");
    let renamed = all_pngs(&meta, &theme("Other Table", "geometric"), &cab);
    for (i, (a, b)) in base.iter().zip(&renamed).enumerate() {
        let id = CABINET_ART[i].0;
        assert_eq!(a != b, TITLED.contains(&id), "title change: {id}");
    }
}

/// REQ-CAB-002 (4e): all eleven images differ pairwise, left from right too.
#[test]
fn req_cab_002_distinct() {
    for p in PRESETS {
        let cab = preset(p);
        for motif in MOTIFS {
            let all = all_pngs(&apex(), &theme("Apex Circuit", motif), &cab);
            for i in 0..all.len() {
                for j in i + 1..all.len() {
                    assert_ne!(
                        all[i], all[j],
                        "{p} {motif}: {} == {}",
                        CABINET_ART[i].0, CABINET_ART[j].0
                    );
                }
            }
        }
    }
}

/// Number of pixels in rows `[y0, y1)` where `a` and `b` differ.
fn changed_rows(a: &Image, b: &Image, y0: u32, y1: u32) -> usize {
    let row = a.width as usize * 3;
    (y0 as usize..y1 as usize)
        .map(|y| {
            a.data[y * row..(y + 1) * row]
                .chunks_exact(3)
                .zip(b.data[y * row..(y + 1) * row].chunks_exact(3))
                .filter(|(p, q)| p != q)
                .count()
        })
        .sum()
}

/// REQ-CAB-002 (point 3): the title is drawn on the titled surfaces inside
/// the image (the change a title makes stays clear of the frame), and the
/// apron cards draw their fixed text.
#[test]
fn req_cab_002_title_and_card_text_placement() {
    assert_eq!(APRON_SCORE_HEADING, "SCORE");
    assert_eq!(
        APRON_INSTRUCTION_LINES,
        ["PRESS START", "FLIPPERS FLIP", "HIT THE LIT SHOTS"]
    );
    for p in PRESETS {
        let cab = preset(p);
        for id in TITLED {
            let a = cabinet_art(&apex(), &theme("Apex Circuit", "dots"), &cab, id).unwrap();
            let b = cabinet_art(&apex(), &theme("", "dots"), &cab, id).unwrap();
            let changed = changed_rows(&a, &b, 0, a.height);
            assert!(changed > 200, "{p} {id}: title drew {changed} px");
            // The outermost 3 rows and columns (the frame) never change.
            let edge = 3;
            assert_eq!(changed_rows(&a, &b, 0, edge), 0, "{p} {id}");
            assert_eq!(
                changed_rows(&a, &b, a.height - edge, a.height),
                0,
                "{p} {id}"
            );
            for y in 0..a.height as usize {
                for x in
                    (0..edge as usize).chain(a.width as usize - edge as usize..a.width as usize)
                {
                    let o = (y * a.width as usize + x) * 3;
                    assert_eq!(a.data[o..o + 3], b.data[o..o + 3], "{p} {id} ({x},{y})");
                }
            }
        }
    }
}

/// REQ-CAB-002 (point 3): the speaker panel has a grille cap in palette
/// entry 1 at both grille centres; the coin door has two black coin slots.
#[test]
fn req_cab_002_speaker_grilles_and_coin_door() {
    let cab = preset("classic_standard");
    let meta = apex();
    let c1 = palette_color(&meta, 1);
    let img = cabinet_art(
        &meta,
        &theme("Apex Circuit", "geometric"),
        &cab,
        "img_backbox_speaker_panel",
    )
    .unwrap();
    let (w, h) = (img.width as usize, img.height as usize);
    for cx in [w / 4, w - w / 4] {
        let o = ((h / 2) * w + cx) * 3;
        assert_eq!(img.data[o..o + 3], c1, "grille cap at {cx}");
    }
    let door = cabinet_art(
        &meta,
        &theme("Apex Circuit", "geometric"),
        &cab,
        "img_cabinet_coin_door",
    )
    .unwrap();
    // Two black coin slots, left and right of the centre.
    let (w, h) = (door.width as usize, door.height as usize);
    let black_in = |x0: usize, x1: usize| {
        (h * 3 / 10..h / 2)
            .any(|y| (x0..x1).any(|x| door.data[(y * w + x) * 3..][..3] == [0, 0, 0]))
    };
    assert!(black_in(w / 5, w * 2 / 5));
    assert!(black_in(w * 3 / 5, w * 4 / 5));
}

fn arb_dim() -> impl Strategy<Value = f32> {
    prop_oneof![
        -50.0f32..3000.0,
        Just(f32::NAN),
        Just(f32::INFINITY),
        Just(f32::NEG_INFINITY),
        Just(0.0f32),
        Just(f32::MAX),
        Just(-f32::MAX),
        1.0e4f32..1.0e30,
    ]
}

fn arb_title() -> impl Strategy<Value = String> {
    prop_oneof![
        ".{0,40}",
        Just(String::new()),
        Just("x".repeat(10_000)),
        Just("Ünïcødé 🚀 ".repeat(30)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    /// REQ-CAB-002 / R11 (4f): arbitrary geometry, titles, motifs and
    /// palettes (0..=16 entries) never panic; every known id draws at its
    /// size, the longer side within 1..=2048.
    #[test]
    fn req_cab_002_never_panics(
        dims in proptest::collection::vec(arb_dim(), 11),
        title in arb_title(),
        motif in ".{0,40}",
        palette in proptest::collection::vec(any::<[u8; 3]>(), 0..=16),
        seed in any::<u64>(),
        p in 0usize..3,
    ) {
        let mut cab = preset(PRESETS[p]);
        cab.body.length = dims[0];
        cab.body.width = dims[1];
        cab.body.front_height = dims[2];
        cab.body.rear_height = dims[3];
        cab.body.wall_thickness = dims[4];
        cab.backbox.width = dims[5];
        cab.backbox.height = dims[6];
        cab.backbox.depth = dims[7];
        cab.backbox.speaker_panel_height = dims[8];
        cab.controls.coin_door.width = dims[9];
        cab.controls.coin_door.height = dims[10];
        let meta = TableMeta { title: title.clone(), palette, seed };
        let th = theme(&title, &motif);
        for (id, _) in CABINET_ART {
            let (w, h) = cabinet_art_size_px(&cab, id).unwrap();
            prop_assert!(w >= 1 && h >= 1 && w.max(h) <= PLAYFIELD_MAX_SIDE_PX);
            let img = cabinet_art(&meta, &th, &cab, id).unwrap();
            prop_assert_eq!((img.width, img.height), (w, h));
            prop_assert!(img.to_png().is_some());
        }
    }
}

fn apex_table_text() -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/apex_circuit");
    std::fs::read_to_string(dir.join("table.toml")).unwrap()
}

fn apex_layout() -> LayoutManifest {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/apex_circuit");
    LayoutManifest::from_toml_str(&std::fs::read_to_string(dir.join("layout.toml")).unwrap())
        .unwrap()
}

/// REQ-CAB-002 / D32 (kit): the eleven ids follow the earlier entries in
/// `stable_ids()`; every id resolves to a file whose SHA-256 is the
/// manifest's; two runs are byte-identical; the PNGs decode to the size of
/// `classic_standard`; `assets.toml` round-trips with the new ids.
#[test]
fn req_cab_002_kit_entries_resolve_and_are_stable() {
    let ids = stable_ids();
    let n = ids.len();
    let tail: Vec<&str> = ids[n - CABINET_ART.len()..]
        .iter()
        .map(String::as_str)
        .collect();
    let want: Vec<&str> = CABINET_ART.iter().map(|(id, _)| *id).collect();
    assert_eq!(tail, want);
    let (a, b) = (temp_dir("a"), temp_dir("b"));
    let ka = generate_kit(&apex(), &a).unwrap();
    let kb = generate_kit(&apex(), &b).unwrap();
    assert_eq!(ka, kb);
    assert_eq!(
        std::fs::read(a.join("assets.toml")).unwrap(),
        std::fs::read(b.join("assets.toml")).unwrap()
    );
    let ids_a: Vec<String> = ka.entries.iter().map(|e| e.id.clone()).collect();
    assert_eq!(ids_a, ids);
    for e in &ka.entries {
        let bytes = std::fs::read(a.join(&e.path)).unwrap();
        assert_eq!(sha256_hex(&bytes), e.sha256_or_hash, "{}", e.id);
        assert_eq!(bytes, std::fs::read(b.join(&e.path)).unwrap(), "{}", e.id);
    }
    let cab = preset(KIT_CABINET_PRESET);
    let th = theme("Apex Circuit", "geometric");
    for &(id, path) in CABINET_ART {
        let e = ka.get(id).unwrap();
        assert_eq!((e.path.as_str(), e.kind), (path, AssetKind::Image));
        let bytes = std::fs::read(a.join(path)).unwrap();
        assert_eq!(bytes, png(&apex(), &th, &cab, id), "{id}");
        let decoded = image::load_from_memory(&bytes).unwrap();
        assert_eq!(
            Some((decoded.width(), decoded.height())),
            cabinet_art_size_px(&cab, id),
            "{id}"
        );
        assert!(matches!(decoded, image::DynamicImage::ImageRgb8(_)), "{id}");
    }
    let text = std::fs::read_to_string(a.join("assets.toml")).unwrap();
    let back = KitManifest::from_toml(&text).unwrap();
    assert_eq!(back, ka);
    for (id, path) in CABINET_ART {
        assert!(text.contains(&format!("id = \"{id}\"")), "{id}");
        assert_eq!(back.get(id).unwrap().path, *path);
    }
    assert_eq!(ka.to_toml(&apex()), text);
}

/// REQ-CAB-002 / D32: `generate_kit_for_layout` draws the eleven cabinet
/// art files from the table's `effective_theme()`. The shipped Apex Circuit
/// (v2, #118 KP-037) has its own `[theme]` (motif `circuit`, its palette),
/// so its layout kit's cabinet art is exactly that theme's drawing and
/// differs from `generate_kit`'s (meta's title and palette, the default
/// motif); a `[theme]` title and motif added to the table text likewise.
#[test]
fn req_cab_002_layout_kit_uses_the_table_theme() {
    let layout = apex_layout();
    let table = TableManifest::from_toml_str(&apex_table_text()).unwrap();
    let (g, l) = (temp_dir("g"), temp_dir("l"));
    generate_kit(&apex(), &g).unwrap();
    let kl = generate_kit_for_layout(&apex(), &layout, &table, &l).unwrap();
    let apex_theme = table.effective_theme();
    assert_eq!(
        (apex_theme.title.as_str(), apex_theme.motif.as_str()),
        ("Apex Circuit", "circuit")
    );
    let cab = preset(KIT_CABINET_PRESET);
    for (id, path) in CABINET_ART {
        let bytes = std::fs::read(l.join(path)).unwrap();
        assert_eq!(bytes, png(&apex(), &apex_theme, &cab, id), "{id}");
        assert_ne!(bytes, std::fs::read(g.join(path)).unwrap(), "{id}");
    }
    // Another `[theme]` title and motif (the table text has a `[theme]`
    // since #118: its title and motif lines are replaced).
    let text = apex_table_text();
    assert!(text.contains("title = \"Apex Circuit\"") && text.contains("motif = \"circuit\""));
    let themed = text
        .replacen("title = \"Apex Circuit\"", "title = \"Night Shift\"", 1)
        .replacen("motif = \"circuit\"", "motif = \"stripes\"", 1);
    let table2 = TableManifest::from_toml_str(&themed).unwrap();
    let t2 = temp_dir("t2");
    let k2 = generate_kit_for_layout(&apex(), &layout, &table2, &t2).unwrap();
    let th = table2.effective_theme();
    assert_eq!(
        (th.title.as_str(), th.motif.as_str()),
        ("Night Shift", "stripes")
    );
    let cab = preset(KIT_CABINET_PRESET);
    for (id, path) in CABINET_ART {
        let bytes = std::fs::read(t2.join(path)).unwrap();
        assert_eq!(bytes, png(&apex(), &th, &cab, id), "{id}");
        assert_ne!(
            k2.get(id).unwrap().sha256_or_hash,
            kl.get(id).unwrap().sha256_or_hash,
            "{id}"
        );
    }
}
