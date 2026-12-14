//! Helpers for the KP-181 (#427) playfield-art floor tests (REQ-VIS-003).
#![allow(dead_code)]

use pin_assets::{GltfScene, Vfs, load_gltf};
use pin_core::schema::TableManifest;
use pin_tablegen::PLAYFIELD_ART_FILE;
use pin_tablegen::layout::{generate, generate_with_art, parse_layout};
use std::path::{Path, PathBuf};

/// Placeholder art size (width, height).
pub const ART_W: u32 = 8;
pub const ART_H: u32 = 4;

/// The four shipped tables.
pub const SHIPPED: [&str; 4] = ["greybox", "apex_circuit", "sky_deck", "feature_lab"];

/// A synthetic layout whose size differs from the shipped 514 x 1070 mm.
pub const SYNTH_LAYOUT: &str = r#"
schema_version = 1

[playfield]
width = 400.0
length = 900.0
wall_height = 90.0

[[walls]]
points = [[0.0, 0.0], [0.0, 900.0], [400.0, 900.0], [400.0, 0.0]]
closed = true
material = "wood"
"#;

pub fn tables_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables")
}

/// (layout text, table text) of a shipped table.
pub fn shipped_sources(name: &str) -> (String, String) {
    let dir = tables_dir().join(name);
    let l = std::fs::read_to_string(dir.join("layout.toml")).expect("layout.toml");
    let t = std::fs::read_to_string(dir.join("table.toml")).expect("table.toml");
    (l, t)
}

/// The synthetic layout replaces the Grey Box walls with one perimeter.
/// Bindings to the original wall indices belong only to the shipped layout.
/// Keep the four shipped sources intact for their own comparisons.
pub fn synth_sources() -> (String, String) {
    let (_, t) = shipped_sources("greybox");
    let mut table = TableManifest::from_toml_str(&t).expect("Grey Box table parses");
    table.parts.retain(|part| {
        !part
            .bind
            .as_deref()
            .is_some_and(|b| b.starts_with("walls["))
    });
    (
        SYNTH_LAYOUT.to_string(),
        toml::to_string(&table).expect("serialize synthetic table"),
    )
}

/// Both glbs (no art, art) of one source pair.
pub fn glbs(layout: &str, table: &str) -> (Vec<u8>, Vec<u8>) {
    let l = parse_layout(layout).expect("layout parses");
    let t = TableManifest::from_toml_str(table).expect("table parses");
    let plain = generate(&l, &t).expect("generate").glb;
    let art = generate_with_art(&l, &t).expect("generate_with_art").glb;
    (plain, art)
}

/// A scratch directory named with the process id and a tag.
pub struct Scratch(pub PathBuf);

impl Scratch {
    pub fn new(tag: &str) -> Scratch {
        let p = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
            "kp181_{}_{}",
            tag,
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(p.join("art")).unwrap();
        Scratch(p)
    }

    pub fn write_png(&self) {
        let png = pin_assetgen::art::Image::new(ART_W, ART_H, pin_assetgen::art::ColorType::Rgb)
            .to_png()
            .expect("png");
        std::fs::write(self.0.join(PLAYFIELD_ART_FILE), png).unwrap();
    }

    /// Writes `glb` as `playfield.glb` and loads it.
    pub fn load(&self, glb: &[u8]) -> Result<GltfScene, String> {
        std::fs::write(self.0.join("playfield.glb"), glb).unwrap();
        let vfs = Vfs::open(&self.0).map_err(|e| format!("{e:?}"))?;
        load_gltf(&vfs, "playfield.glb").map_err(|e| format!("{e:?}"))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The JSON chunk text of a glb (little-endian header, JSON chunk first).
pub fn json_chunk(glb: &[u8]) -> String {
    assert_eq!(&glb[0..4], b"glTF");
    let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    assert_eq!(&glb[16..20], b"JSON");
    String::from_utf8(glb[20..20 + len].to_vec()).expect("json utf8")
}

/// Every integer value that follows a `"material":` key in the JSON text.
pub fn material_indices(json: &str) -> Vec<usize> {
    let mut out = Vec::new();
    let key = "\"material\"";
    let mut rest = json;
    while let Some(p) = rest.find(key) {
        rest = &rest[p + key.len()..];
        let after = rest.trim_start();
        let Some(after) = after.strip_prefix(':') else {
            continue;
        };
        let after = after.trim_start();
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty() {
            out.push(digits.parse().unwrap());
        }
    }
    out
}

/// Fixed-seed xorshift64 (R3).
pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
}
