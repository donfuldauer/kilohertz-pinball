//! Shared helpers for the #112 (KP-031) Independent Tester spec tests in
//! pin_assetgen (black box: the brief's public API only).
#![allow(dead_code)]

use pin_assetgen::TableMeta;
use pin_assetgen::art::{CABINET_ART, Image, luma};
use pin_core::fmath::max_f64;
use pin_core::schema::{CabinetGeometry, LayoutManifest, TableManifest, Theme};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

pub const PRESETS: [&str; 3] = ["classic_standard", "classic_widebody", "modern_standard"];

/// The ids that draw the theme title.
pub const TITLE_IDS: [&str; 7] = [
    "img_cabinet_side_left",
    "img_cabinet_side_right",
    "img_cabinet_front",
    "img_backbox_side_left",
    "img_backbox_side_right",
    "img_apron_score",
    "img_apron_instructions",
];

pub fn ids() -> Vec<&'static str> {
    CABINET_ART.iter().map(|(i, _)| *i).collect()
}

pub fn preset(id: &str) -> CabinetGeometry {
    CabinetGeometry::preset(id).unwrap_or_else(|e| panic!("{e}"))
}

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A fresh, empty folder under the cargo test tmp dir.
pub fn tmp(name: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("spec_kp031")
        .join(format!(
            "{name}_{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

pub fn hexc(s: &str) -> [u8; 3] {
    let v = u32::from_str_radix(s.trim_start_matches('#'), 16).unwrap();
    [(v >> 16) as u8, (v >> 8) as u8, v as u8]
}

pub fn theme(title: &str, palette: &[&str], motif: &str) -> Theme {
    Theme {
        title: title.to_string(),
        palette: palette.iter().map(|c| hexc(c)).collect(),
        motif: motif.to_string(),
        fonts: BTreeMap::new(),
    }
}

pub fn meta(theme: &Theme, seed: u64) -> TableMeta {
    TableMeta {
        title: theme.title.clone(),
        palette: theme.palette.clone(),
        seed,
    }
}

/// The brief's theme set.
pub fn themes() -> Vec<Theme> {
    vec![
        apex_theme(),
        theme(
            "Neon Reef",
            &["#ffffff", "#000000", "#ff00ff", "#00ffff"],
            "stripes",
        ),
        theme("Sunny", &["#f5f0dc", "#e9d8a6", "#ee9b00"], "dots"),
        theme("Circuit One", &["#336699"], "circuit"),
    ]
}

pub fn apex_theme() -> Theme {
    theme(
        "Apex Circuit",
        &["#0b132b", "#1c2541", "#ff6b35"],
        "geometric",
    )
}

pub fn apex_layout() -> LayoutManifest {
    let s = std::fs::read_to_string(repo_root().join("tables/apex_circuit/layout.toml")).unwrap();
    LayoutManifest::from_toml_str(&s).unwrap_or_else(|e| panic!("{e}"))
}

pub fn apex_table() -> TableManifest {
    let s = std::fs::read_to_string(repo_root().join("tables/apex_circuit/table.toml")).unwrap();
    TableManifest::from_toml_str(&s).unwrap_or_else(|e| panic!("{e}"))
}

/// The spec's mm size of a surface (f64 of the f32 fields).
pub fn surface_mm(c: &CabinetGeometry, id: &str) -> (f64, f64) {
    let f = |x: f32| f64::from(x);
    match id {
        "img_cabinet_side_left" | "img_cabinet_side_right" => (
            f(c.body.length),
            max_f64(f(c.body.front_height), f(c.body.rear_height)),
        ),
        "img_cabinet_front" => (f(c.body.width), f(c.body.front_height)),
        "img_backbox_side_left" | "img_backbox_side_right" => {
            (f(c.backbox.depth), f(c.backbox.height))
        }
        "img_backbox_speaker_panel" => (f(c.backbox.width), f(c.backbox.speaker_panel_height)),
        "img_cabinet_coin_door" => (
            f(c.controls.coin_door.width),
            f(c.controls.coin_door.height),
        ),
        "img_cabinet_blade_left" | "img_cabinet_blade_right" => (f(c.body.length), 150.0),
        "img_apron_score" | "img_apron_instructions" => (
            (f(c.body.width) - 2.0 * f(c.body.wall_thickness)) / 2.0,
            100.0,
        ),
        _ => panic!("unknown id {id}"),
    }
}

/// The rule's pixel size for finite, positive mm sizes.
pub fn rule_px(w: f64, h: f64) -> (u32, u32) {
    let longer = max_f64(w, h);
    let s = if longer > 2048.0 {
        2048.0 / longer
    } else {
        1.0
    };
    (
        ((w * s).round() as u32).max(1),
        ((h * s).round() as u32).max(1),
    )
}

pub fn expected_px(c: &CabinetGeometry, id: &str) -> (u32, u32) {
    let (w, h) = surface_mm(c, id);
    rule_px(w, h)
}

pub fn pixels(img: &Image) -> Vec<[u8; 3]> {
    assert_eq!(img.data.len(), (img.width * img.height * 3) as usize);
    img.data
        .chunks_exact(3)
        .map(|c| [c[0], c[1], c[2]])
        .collect()
}

/// Luminance standard deviation (of `luma` per pixel) and distinct colours.
pub fn lum_std_and_colours(img: &Image) -> (f64, usize) {
    let px = pixels(img);
    let n = px.len() as f64;
    let l: Vec<f64> = px.iter().map(|p| f64::from(luma(*p))).collect();
    let m = l.iter().sum::<f64>() / n;
    let var = l.iter().map(|x| (x - m) * (x - m)).sum::<f64>() / n;
    let set: BTreeSet<[u8; 3]> = px.into_iter().collect();
    (var.sqrt(), set.len())
}

pub fn has_colour(img: &Image, c: [u8; 3]) -> bool {
    img.data.chunks_exact(3).any(|p| p == c)
}

/// Every file under `dir`: bundle-relative '/' path -> bytes.
pub fn read_tree(dir: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                walk(root, &p, out);
            } else {
                let rel = p
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, std::fs::read(&p).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}
