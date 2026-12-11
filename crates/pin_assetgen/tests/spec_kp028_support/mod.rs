//! Shared helpers for the #109 (KP-028) Independent Tester spec tests in
//! pin_assetgen (black box: the brief's public API only).
#![allow(dead_code, clippy::needless_range_loop)]

use pin_assetgen::TableMeta;
use pin_assetgen::art::{ColorType, Image, playfield_px_per_mm};
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::parts::parse_color;
use pin_core::schema::{LayoutManifest, TableManifest};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

pub fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// A fresh, empty folder under the cargo test tmp dir.
pub fn tmp(name: &str) -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("spec_kp028")
        .join(format!(
            "{name}_{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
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

pub const FIX_PALETTE: [[u8; 3]; 3] = [[0x14, 0x21, 0x3d], [0xfc, 0xa3, 0x11], [0xe5, 0xe5, 0xe5]];
pub const FIX_TITLE: &str = "Spec Fixture";
pub const FIX_LAMPS: [(&str, [u8; 3]); 4] = [
    ("pink", [0xff, 0x00, 0xff]),
    ("cyan", [0x00, 0xff, 0xff]),
    ("gold", [0xff, 0xff, 0x00]),
    ("lime", [0x00, 0xff, 0x00]),
];

pub fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// The pin_assets Appendix A example table.toml with a `[theme]` and the
/// fixture lamps (plus `extra_lamps`).
pub fn table_toml(
    title: &str,
    palette: &[[u8; 3]],
    motif: &str,
    extra_lamps: &[(&str, Option<[u8; 3]>)],
) -> String {
    let mut s = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../pin_assets/tests/fixtures/apex/table.toml"),
    )
    .unwrap();
    let pal: Vec<String> = palette.iter().map(|c| format!("\"{}\"", hex(*c))).collect();
    s.push_str(&format!(
        "\n[theme]\ntitle = \"{title}\"\npalette = [{}]\nmotif = \"{motif}\"\n",
        pal.join(", ")
    ));
    for (n, (id, c)) in (90..).zip(
        FIX_LAMPS
            .iter()
            .map(|(i, c)| (*i, Some(*c)))
            .chain(extra_lamps.iter().copied()),
    ) {
        s.push_str(&format!(
            "\n[[lamps]]\nid = \"{id}\"\nnumber = {n}\nkind = \"insert\"\n"
        ));
        if let Some(c) = c {
            s.push_str(&format!("color = \"{}\"\n", hex(c)));
        }
    }
    s
}

pub fn table(title: &str, palette: &[[u8; 3]], motif: &str) -> TableManifest {
    TableManifest::from_toml_str(&table_toml(title, palette, motif, &[]))
        .unwrap_or_else(|e| panic!("{e}"))
}

pub fn fixture_table() -> TableManifest {
    table(FIX_TITLE, &FIX_PALETTE, "geometric")
}

pub fn meta_of(table: &TableManifest) -> TableMeta {
    let t = table.effective_theme();
    TableMeta {
        title: t.title,
        palette: t.palette,
        seed: 0,
    }
}

/// One insert: lamp, position (mm), shape, size (mm).
#[derive(Clone, Copy, Debug)]
pub struct Ins(pub &'static str, pub [f32; 2], pub &'static str, pub f32);

/// R7 sweep: every shape at several positions and sizes.
pub fn insert_variants() -> Vec<Vec<Ins>> {
    vec![
        vec![
            Ins("pink", [100.0, 200.0], "circle", 18.0),
            Ins("cyan", [400.0, 900.0], "arrow", 30.0),
            Ins("gold", [400.0, 200.0], "triangle", 24.0),
            Ins("lime", [100.0, 900.0], "rect", 28.0),
        ],
        vec![
            Ins("pink", [400.0, 900.0], "circle", 40.0),
            Ins("cyan", [100.0, 200.0], "arrow", 20.0),
            Ins("gold", [100.0, 900.0], "triangle", 36.0),
            Ins("lime", [400.0, 200.0], "rect", 16.0),
        ],
        vec![
            Ins("pink", [250.0, 350.0], "circle", 12.0),
            Ins("cyan", [140.0, 760.0], "arrow", 45.0),
            Ins("gold", [380.0, 820.0], "triangle", 30.0),
            Ins("lime", [330.0, 420.0], "rect", 20.0),
        ],
    ]
}

pub type LaneSpec = (&'static str, Vec<[f32; 2]>, f32);

pub fn fixture_lanes() -> Vec<LaneSpec> {
    vec![
        ("inlane", vec![[60.0, 420.0], [80.0, 300.0]], 32.0),
        ("outlane", vec![[470.0, 300.0], [470.0, 420.0]], 30.0),
        (
            "orbit",
            vec![[200.0, 440.0], [240.0, 540.0], [260.0, 600.0]],
            36.0,
        ),
    ]
}

pub fn layout_toml(width: f32, length: f32, lanes: &[LaneSpec], inserts: &[Ins]) -> String {
    let mut s = format!(
        "schema_version = 1\n\n[playfield]\nwidth = {width:?}\nlength = {length:?}\nwall_height = 28.0\n"
    );
    for (kind, pts, w) in lanes {
        let p: Vec<String> = pts
            .iter()
            .map(|p| format!("[{:?}, {:?}]", p[0], p[1]))
            .collect();
        s.push_str(&format!(
            "\n[[lanes]]\nkind = \"{kind}\"\npoints = [{}]\nwidth = {w:?}\n",
            p.join(", ")
        ));
    }
    for Ins(lamp, pos, shape, size) in inserts {
        s.push_str(&format!(
            "\n[[inserts]]\nlamp = \"{lamp}\"\nposition = [{:?}, {:?}]\nshape = \"{shape}\"\nsize = {size:?}\n",
            pos[0], pos[1]
        ));
    }
    s
}

pub fn layout(width: f32, length: f32, lanes: &[LaneSpec], inserts: &[Ins]) -> LayoutManifest {
    LayoutManifest::from_toml_str(&layout_toml(width, length, lanes, inserts))
        .unwrap_or_else(|e| panic!("{e}"))
}

pub fn fixture_layout(inserts: &[Ins]) -> LayoutManifest {
    layout(514.0, 1070.0, &fixture_lanes(), inserts)
}

pub fn lamp_colour(table: &TableManifest, lamp: &str) -> [u8; 3] {
    table
        .lamps
        .iter()
        .find(|l| l.id == lamp)
        .and_then(|l| l.color.as_deref())
        .and_then(parse_color)
        .unwrap_or([255, 255, 255])
}

/// Pixel access in playfield mm (the art frame contract: column x*s, row
/// (length - y)*s, row 0 the back).
pub struct Frame<'a> {
    pub image: &'a Image,
    pub s: f64,
    pub length: f64,
}

impl<'a> Frame<'a> {
    pub fn new(image: &'a Image, layout: &LayoutManifest) -> Self {
        assert_eq!(image.color, ColorType::Rgb);
        Frame {
            image,
            s: f64::from(playfield_px_per_mm(layout)),
            length: f64::from(layout.playfield.length),
        }
    }
    pub fn px(&self, c: u32, r: u32) -> [u8; 3] {
        let o = ((r * self.image.width + c) * 3) as usize;
        [
            self.image.data[o],
            self.image.data[o + 1],
            self.image.data[o + 2],
        ]
    }
    /// The pixel containing playfield point `p` (mm).
    pub fn at_mm(&self, p: [f64; 2]) -> [u8; 3] {
        let c = (p[0] * self.s)
            .floor()
            .clamp(0.0, f64::from(self.image.width - 1)) as u32;
        let r = ((self.length - p[1]) * self.s)
            .floor()
            .clamp(0.0, f64::from(self.image.height - 1)) as u32;
        self.px(c, r)
    }
    /// Pixel centre in mm.
    pub fn centre_mm(&self, c: u32, r: u32) -> [f64; 2] {
        [
            (f64::from(c) + 0.5) / self.s,
            self.length - (f64::from(r) + 0.5) / self.s,
        ]
    }
    /// Pixels whose centres are in the mm rect [x0, y0, x1, y1].
    pub fn pixels_in(&self, rect: [f64; 4]) -> Vec<(u32, u32)> {
        let mut v = Vec::new();
        let c0 = max_f64((rect[0] * self.s - 0.5).floor(), 0.0) as u32;
        let c1 = (max_f64((rect[2] * self.s).ceil(), 0.0) as u32).min(self.image.width);
        let r0 = max_f64(((self.length - rect[3]) * self.s - 0.5).floor(), 0.0) as u32;
        let r1 =
            (max_f64(((self.length - rect[1]) * self.s).ceil(), 0.0) as u32).min(self.image.height);
        for r in r0..r1 {
            for c in c0..c1 {
                let p = self.centre_mm(c, r);
                if p[0] >= rect[0] && p[0] <= rect[2] && p[1] >= rect[1] && p[1] <= rect[3] {
                    v.push((c, r));
                }
            }
        }
        v
    }
    /// Bounding box (mm, pixel centres) of the pixels in `rect` equal to
    /// `colour`, and their count.
    pub fn colour_bbox(&self, rect: [f64; 4], colour: [u8; 3]) -> ([f64; 4], usize) {
        let mut b = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        let mut n = 0;
        for (c, r) in self.pixels_in(rect) {
            if self.px(c, r) == colour {
                let p = self.centre_mm(c, r);
                n += 1;
                b[0] = min_f64(b[0], p[0]);
                b[1] = min_f64(b[1], p[1]);
                b[2] = max_f64(b[2], p[0]);
                b[3] = max_f64(b[3], p[1]);
            }
        }
        (b, n)
    }
}

/// Channel means and Rec. 601 luminance standard deviation.
pub fn stats(pixels: impl Iterator<Item = [u8; 3]>) -> ([f64; 3], f64) {
    let mut sum = [0.0f64; 3];
    let mut lum = Vec::new();
    for p in pixels {
        for k in 0..3 {
            sum[k] += f64::from(p[k]);
        }
        lum.push(0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]));
    }
    let n = lum.len() as f64;
    assert!(n > 0.0, "empty region");
    let lm = lum.iter().sum::<f64>() / n;
    let var = lum.iter().map(|l| (l - lm).powi(2)).sum::<f64>() / n;
    ([sum[0] / n, sum[1] / n, sum[2] / n], var.sqrt())
}
