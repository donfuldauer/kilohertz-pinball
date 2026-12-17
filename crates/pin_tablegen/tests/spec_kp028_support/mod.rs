//! Shared helpers for the #109 (KP-028) Independent Tester spec tests in
//! pin_tablegen: fixtures, bundle builds, a tiny GLB/JSON reader and the CPU
//! orthographic top-down rasteriser of the generated playfield art
//! (REQ-VIS-003, REQ-CAB-002, SPEC Appendix F.3, D32). Black box: written
//! from the brief's public API only.
#![allow(dead_code, clippy::needless_range_loop, clippy::too_many_arguments)]

use pin_assetgen::art::{ColorType, Image, encode_png, palette_color, title_band_mm};
use pin_assetgen::{KitManifest, TableMeta, generate_kit_for_layout};
use pin_assets::{GltfScene, MeshData, Vfs, load_gltf};
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::parts::parse_color;
use pin_core::schema::{LayoutManifest, TableManifest};
use pin_tablegen::layout::{GeneratedTable, generate_with_art, parse_layout, write_bundle};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

// ---------------------------------------------------------------------------
// Paths and temporary folders.
// ---------------------------------------------------------------------------

/// Repository root.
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

/// Where the renders go for the verifier: `$CARGO_TARGET_DIR/kp028/`
/// (falling back to `<repo>/target/109/kp028/`).
pub fn render_dir() -> PathBuf {
    let base = std::env::var("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| repo_root().join("target/109"));
    let dir = base.join("kp028");
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// Every file under `dir` (bundle-relative '/' path -> bytes), without the
/// writer's lock file.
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
                if rel != ".tablegen-lock" {
                    out.insert(rel, std::fs::read(&p).unwrap());
                }
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

// ---------------------------------------------------------------------------
// Fixtures.
// ---------------------------------------------------------------------------

/// Fixture palette (theme and meta): none of these is a fixture lamp colour.
pub const FIX_PALETTE: [[u8; 3]; 3] = [[0x14, 0x21, 0x3d], [0xfc, 0xa3, 0x11], [0xe5, 0xe5, 0xe5]];
/// Fixture title.
pub const FIX_TITLE: &str = "Spec Fixture";

/// Fixture insert lamps: distinct colours that are not palette colours.
pub const FIX_LAMPS: [(&str, [u8; 3]); 4] = [
    ("pink", [0xff, 0x00, 0xff]),
    ("cyan", [0x00, 0xff, 0xff]),
    ("gold", [0xff, 0xff, 0x00]),
    ("lime", [0x00, 0xff, 0x00]),
];

pub fn hex(c: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2])
}

/// The pin_assets Appendix A example `table.toml` plus a `[theme]` and the
/// four fixture insert lamps.
pub fn fixture_table_toml(title: &str, palette: &[[u8; 3]], motif: &str) -> String {
    let mut s = std::fs::read_to_string(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../pin_assets/tests/fixtures/apex/table.toml"),
    )
    .unwrap();
    let pal: Vec<String> = palette.iter().map(|c| format!("\"{}\"", hex(*c))).collect();
    s.push_str(&format!(
        "\n[theme]\ntitle = \"{title}\"\npalette = [{}]\nmotif = \"{motif}\"\n",
        pal.join(", ")
    ));
    for (i, (id, c)) in FIX_LAMPS.iter().enumerate() {
        s.push_str(&format!(
            "\n[[lamps]]\nid = \"{id}\"\nnumber = {}\nkind = \"insert\"\ncolor = \"{}\"\n",
            90 + i,
            hex(*c)
        ));
    }
    s
}

pub fn fixture_table(title: &str, palette: &[[u8; 3]], motif: &str) -> TableManifest {
    TableManifest::from_toml_str(&fixture_table_toml(title, palette, motif))
        .unwrap_or_else(|e| panic!("fixture table.toml: {e}"))
}

/// One fixture insert: lamp, position (mm), shape, size (mm).
#[derive(Clone, Copy, Debug)]
pub struct Ins(pub &'static str, pub [f32; 2], pub &'static str, pub f32);

/// The R7 sweep: every shape at several positions (asymmetric in x and y,
/// so a flip or a transposition fails) and sizes.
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

/// Fixture lanes: (kind, centre-line points, width). Each has at least 40 mm
/// free behind `points[0]` for its arrow.
pub fn fixture_lanes() -> Vec<(&'static str, Vec<[f32; 2]>, f32)> {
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

/// A 514 x 1070 mm fixture layout: outer wall, one deck, the fixture lanes
/// and `inserts`.
pub fn fixture_layout_toml(inserts: &[Ins]) -> String {
    let mut s = String::from(
        "schema_version = 1\n\n[playfield]\nwidth = 514.0\nlength = 1070.0\nwall_height = 28.0\n\n\
         [[walls]]\npoints = [[0.0, 0.0], [0.0, 1070.0], [514.0, 1070.0], [514.0, 0.0]]\n\
         closed = true\nmaterial = \"wood\"\n\n\
         [[decks]]\nlayer = 1\nz = 65.0\n\
         outline = [[300.0, 500.0], [480.0, 500.0], [480.0, 640.0], [300.0, 640.0]]\n\
         material = \"acrylic\"\n",
    );
    for (kind, pts, w) in fixture_lanes() {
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

pub fn fixture_layout(inserts: &[Ins]) -> LayoutManifest {
    parse_layout(&fixture_layout_toml(inserts)).unwrap_or_else(|e| panic!("fixture layout: {e}"))
}

/// The kit metadata the brief prescribes: title and palette from
/// `table.effective_theme()`, seed 0.
pub fn meta_of(table: &TableManifest) -> TableMeta {
    let t = table.effective_theme();
    TableMeta {
        title: t.title,
        palette: t.palette,
        seed: 0,
    }
}

/// A shipped table: (`layout.toml` text, `table.toml` parsed).
pub fn shipped(name: &str) -> (LayoutManifest, TableManifest, PathBuf) {
    let dir = repo_root().join("tables").join(name);
    let layout = parse_layout(&std::fs::read_to_string(dir.join("layout.toml")).unwrap())
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    let table =
        TableManifest::from_toml_str(&std::fs::read_to_string(dir.join("table.toml")).unwrap())
            .unwrap_or_else(|e| panic!("{name}: {e}"));
    (layout, table, dir)
}

pub const SHIPPED: [&str; 4] = ["apex_circuit", "sky_deck", "greybox", "feature_lab"];

/// Library build: `generate_with_art` -> `write_bundle`, then
/// `generate_kit_for_layout` into the same folder.
pub fn build_bundle(
    layout: &LayoutManifest,
    table: &TableManifest,
    meta: &TableMeta,
    dir: &Path,
) -> (GeneratedTable, KitManifest) {
    let generated = generate_with_art(layout, table).unwrap_or_else(|e| panic!("{e}"));
    write_bundle(&generated, dir).unwrap();
    let kit = generate_kit_for_layout(meta, layout, table, dir).unwrap();
    (generated, kit)
}

pub fn load_scene(dir: &Path) -> GltfScene {
    let vfs = Vfs::open(dir).unwrap();
    load_gltf(&vfs, "playfield.glb").unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
}

/// The sRGB lamp colour of `lamp` in `table` (white when absent).
pub fn lamp_colour(table: &TableManifest, lamp: &str) -> [u8; 3] {
    table
        .lamps
        .iter()
        .find(|l| l.id == lamp)
        .and_then(|l| l.color.as_deref())
        .and_then(parse_color)
        .unwrap_or([255, 255, 255])
}

// ---------------------------------------------------------------------------
// Meshes.
// ---------------------------------------------------------------------------

/// World-space positions of `m` (column-major node transform applied).
pub fn world_positions(m: &MeshData) -> Vec<[f64; 3]> {
    let t = m.transform;
    m.positions
        .iter()
        .map(|p| {
            let mut o = [0.0f64; 3];
            for r in 0..3 {
                o[r] = f64::from(t[0][r]) * f64::from(p[0])
                    + f64::from(t[1][r]) * f64::from(p[1])
                    + f64::from(t[2][r]) * f64::from(p[2])
                    + f64::from(t[3][r]);
            }
            o
        })
        .collect()
}

/// Plan bounding box of the node `name` in mm: [x0, y0, x1, y1].
pub fn node_bbox_mm(scene: &GltfScene, name: &str) -> [f64; 4] {
    let mut b = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut any = false;
    for m in scene.meshes.iter().filter(|m| m.name == name) {
        for p in world_positions(m) {
            any = true;
            b[0] = min_f64(b[0], p[0] * 1000.0);
            b[1] = min_f64(b[1], p[1] * 1000.0);
            b[2] = max_f64(b[2], p[0] * 1000.0);
            b[3] = max_f64(b[3], p[1] * 1000.0);
        }
    }
    assert!(any, "no mesh node named {name}");
    b
}

// ---------------------------------------------------------------------------
// The CPU orthographic top-down rasteriser (brief deliverable 1).
// ---------------------------------------------------------------------------

/// Sample spacing, mm.
pub const STEP_MM: f64 = 0.5;

/// A top-down render in playfield mm: sample (i, j) is at
/// x = (i + 0.5) * STEP_MM, y = length - (j + 0.5) * STEP_MM (row 0 is the
/// back of the table).
pub struct Render {
    pub nx: usize,
    pub ny: usize,
    pub length_mm: f64,
    /// Bilinear sampling (what the verifier looks at).
    pub bilinear: Vec<[u8; 3]>,
    /// Nearest-neighbour sampling (exact texel colours, for colour matches).
    pub nearest: Vec<[u8; 3]>,
    /// Whether a textured triangle covers the sample.
    pub covered: Vec<bool>,
}

impl Render {
    pub fn xy(&self, i: usize, j: usize) -> [f64; 2] {
        [
            (i as f64 + 0.5) * STEP_MM,
            self.length_mm - (j as f64 + 0.5) * STEP_MM,
        ]
    }

    /// The sample nearest to playfield point `p` (mm), clamped.
    pub fn index_of(&self, p: [f64; 2]) -> (usize, usize) {
        let i = (p[0] / STEP_MM - 0.5)
            .round()
            .clamp(0.0, (self.nx - 1) as f64) as usize;
        let j = ((self.length_mm - p[1]) / STEP_MM - 0.5)
            .round()
            .clamp(0.0, (self.ny - 1) as f64) as usize;
        (i, j)
    }

    /// Sample indices whose centres lie in the rect [x0, y0, x1, y1] (mm).
    pub fn samples_in(&self, r: [f64; 4]) -> Vec<(usize, usize)> {
        let mut v = Vec::new();
        let i0 = max_f64((r[0] / STEP_MM - 0.5).floor(), 0.0) as usize;
        let i1 =
            (max_f64((r[2] / STEP_MM - 0.5).ceil(), 0.0) as usize).min(self.nx.saturating_sub(1));
        let j0 = max_f64(((self.length_mm - r[3]) / STEP_MM - 0.5).floor(), 0.0) as usize;
        let j1 = (max_f64(((self.length_mm - r[1]) / STEP_MM - 0.5).ceil(), 0.0) as usize)
            .min(self.ny.saturating_sub(1));
        for j in j0..=j1 {
            for i in i0..=i1 {
                let p = self.xy(i, j);
                if p[0] >= r[0] && p[0] <= r[2] && p[1] >= r[1] && p[1] <= r[3] {
                    v.push((i, j));
                }
            }
        }
        v
    }

    pub fn at(&self, i: usize, j: usize) -> usize {
        j * self.nx + i
    }

    /// Saves the bilinear render as `<render_dir>/<name>_topdown.png`.
    pub fn save(&self, name: &str) -> PathBuf {
        let mut data = Vec::with_capacity(self.nx * self.ny * 3);
        for c in &self.bilinear {
            data.extend_from_slice(c);
        }
        let png = encode_png(self.nx as u32, self.ny as u32, ColorType::Rgb, &data)
            .expect("non-empty render");
        let path = render_dir().join(format!("{name}_topdown.png"));
        std::fs::write(&path, png).unwrap();
        path
    }
}

fn texel(img: &pin_assets::ImageData, x: i64, y: i64) -> [f64; 3] {
    let x = x.clamp(0, i64::from(img.width) - 1) as usize;
    let y = y.clamp(0, i64::from(img.height) - 1) as usize;
    let o = (y * img.width as usize + x) * 4;
    [
        f64::from(img.rgba8[o]),
        f64::from(img.rgba8[o + 1]),
        f64::from(img.rgba8[o + 2]),
    ]
}

/// glTF conventions: UV (0,0) is the top-left corner, v down, texel centres
/// at +0.5, clamp to edge.
fn sample_nearest(img: &pin_assets::ImageData, u: f64, v: f64) -> [f64; 3] {
    let x = (u * f64::from(img.width)).floor() as i64;
    let y = (v * f64::from(img.height)).floor() as i64;
    texel(img, x, y)
}

fn sample_bilinear(img: &pin_assets::ImageData, u: f64, v: f64) -> [f64; 3] {
    let fx = u * f64::from(img.width) - 0.5;
    let fy = v * f64::from(img.height) - 0.5;
    let (x0, y0) = (fx.floor(), fy.floor());
    let (tx, ty) = (fx - x0, fy - y0);
    let (x0, y0) = (x0 as i64, y0 as i64);
    let a = texel(img, x0, y0);
    let b = texel(img, x0 + 1, y0);
    let c = texel(img, x0, y0 + 1);
    let d = texel(img, x0 + 1, y0 + 1);
    let mut o = [0.0; 3];
    for k in 0..3 {
        let top = a[k] + (b[k] - a[k]) * tx;
        let bot = c[k] + (d[k] - c[k]) * tx;
        o[k] = top + (bot - top) * ty;
    }
    o
}

fn to_byte(c: [f64; 3], f: [f32; 4]) -> [u8; 3] {
    let mut o = [0u8; 3];
    for k in 0..3 {
        o[k] = (c[k] * f64::from(f[k])).round().clamp(0.0, 255.0) as u8;
    }
    o
}

/// Renders every textured mesh (material with `base_color_image`, with
/// UVs) of `scene` top-down over the `width_mm` x `length_mm` playfield at
/// [`STEP_MM`]; the highest z wins; unlit sRGB bytes. The `floor` node is
/// textured with the `playfield_art` material through its UVs (the glb
/// points the floor at it since #427 KP-181), so this is the floor as it
/// is drawn.
pub fn render_topdown(scene: &GltfScene, width_mm: f64, length_mm: f64) -> Render {
    let art = scene.materials.iter().find(|m| m.name == "playfield_art");
    let nx = (width_mm / STEP_MM).ceil() as usize;
    let ny = (length_mm / STEP_MM).ceil() as usize;
    let mut r = Render {
        nx,
        ny,
        length_mm,
        bilinear: vec![[0, 0, 0]; nx * ny],
        nearest: vec![[0, 0, 0]; nx * ny],
        covered: vec![false; nx * ny],
    };
    let mut zbuf = vec![f64::NEG_INFINITY; nx * ny];
    for m in &scene.meshes {
        let own = m.material.map(|i| &scene.materials[i]);
        let mat = if m.name == "floor" { art.or(own) } else { own };
        let Some(mat) = mat else {
            continue;
        };
        let Some(img) = mat.base_color_image.map(|i| &scene.images[i]) else {
            continue;
        };
        if m.uvs.is_empty() {
            continue;
        }
        assert!(
            img.width > 0 && img.height > 0,
            "{}: the base colour image did not decode",
            m.name
        );
        let pos: Vec<[f64; 3]> = world_positions(m)
            .into_iter()
            .map(|p| [p[0] * 1000.0, p[1] * 1000.0, p[2] * 1000.0])
            .collect();
        for t in m.indices.chunks_exact(3) {
            let (a, b, c) = (t[0] as usize, t[1] as usize, t[2] as usize);
            let (pa, pb, pc) = (pos[a], pos[b], pos[c]);
            let det = (pb[0] - pa[0]) * (pc[1] - pa[1]) - (pc[0] - pa[0]) * (pb[1] - pa[1]);
            if det.abs() < 1e-12 {
                continue;
            }
            let xmin = min_f64(min_f64(pa[0], pb[0]), pc[0]);
            let xmax = max_f64(max_f64(pa[0], pb[0]), pc[0]);
            let ymin = min_f64(min_f64(pa[1], pb[1]), pc[1]);
            let ymax = max_f64(max_f64(pa[1], pb[1]), pc[1]);
            for (i, j) in r.samples_in([xmin, ymin, xmax, ymax]) {
                let p = r.xy(i, j);
                let w1 =
                    ((p[0] - pa[0]) * (pc[1] - pa[1]) - (pc[0] - pa[0]) * (p[1] - pa[1])) / det;
                let w2 =
                    ((pb[0] - pa[0]) * (p[1] - pa[1]) - (p[0] - pa[0]) * (pb[1] - pa[1])) / det;
                let w0 = 1.0 - w1 - w2;
                let eps = -1e-9;
                if w0 < eps || w1 < eps || w2 < eps {
                    continue;
                }
                let z = w0 * pa[2] + w1 * pb[2] + w2 * pc[2];
                let k = r.at(i, j);
                if z < zbuf[k] {
                    continue;
                }
                zbuf[k] = z;
                let uv = |q: usize| [f64::from(m.uvs[q][0]), f64::from(m.uvs[q][1])];
                let (ua, ub, uc) = (uv(a), uv(b), uv(c));
                let u = w0 * ua[0] + w1 * ub[0] + w2 * uc[0];
                let v = w0 * ua[1] + w1 * ub[1] + w2 * uc[1];
                r.nearest[k] = to_byte(sample_nearest(img, u, v), mat.base_color);
                r.bilinear[k] = to_byte(sample_bilinear(img, u, v), mat.base_color);
                r.covered[k] = true;
            }
        }
    }
    r
}

// ---------------------------------------------------------------------------
// Analytic checks on a render (D30a).
// ---------------------------------------------------------------------------

/// One insert alignment measurement.
#[derive(Debug)]
pub struct InsertMeasure {
    pub index: usize,
    pub lamp: String,
    pub matched: usize,
    pub art_centre_mm: [f64; 2],
    pub mesh_centre_mm: [f64; 2],
    pub distance_mm: f64,
}

/// Brief 1a/1b: the bounding box of the exact-lamp-colour samples within
/// `size/2 + 8` mm of each insert against the insert node's bounding box.
/// Returns (measurements, skipped inserts whose lamp colour is a palette
/// colour).
pub fn measure_inserts(
    render: &Render,
    scene: &GltfScene,
    layout: &LayoutManifest,
    table: &TableManifest,
    palette: &[[u8; 3]],
) -> (Vec<InsertMeasure>, usize) {
    let mut out = Vec::new();
    let mut skipped = 0;
    for (i, ins) in layout.inserts.iter().enumerate() {
        let colour = lamp_colour(table, &ins.lamp);
        if palette.contains(&colour) {
            skipped += 1;
            continue;
        }
        let half = f64::from(ins.size) / 2.0 + 8.0;
        let (cx, cy) = (f64::from(ins.position[0]), f64::from(ins.position[1]));
        let mut b = [
            f64::INFINITY,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::NEG_INFINITY,
        ];
        let mut n = 0;
        for (si, sj) in render.samples_in([cx - half, cy - half, cx + half, cy + half]) {
            let k = render.at(si, sj);
            if render.covered[k] && render.nearest[k] == colour {
                let p = render.xy(si, sj);
                n += 1;
                b[0] = min_f64(b[0], p[0]);
                b[1] = min_f64(b[1], p[1]);
                b[2] = max_f64(b[2], p[0]);
                b[3] = max_f64(b[3], p[1]);
            }
        }
        let mb = node_bbox_mm(scene, &format!("inserts[{i}]"));
        let art = [(b[0] + b[2]) / 2.0, (b[1] + b[3]) / 2.0];
        let mesh = [(mb[0] + mb[2]) / 2.0, (mb[1] + mb[3]) / 2.0];
        let d = if n == 0 {
            f64::INFINITY
        } else {
            ((art[0] - mesh[0]).powi(2) + (art[1] - mesh[1]).powi(2)).sqrt()
        };
        out.push(InsertMeasure {
            index: i,
            lamp: ins.lamp.clone(),
            matched: n,
            art_centre_mm: art,
            mesh_centre_mm: mesh,
            distance_mm: d,
        });
    }
    (out, skipped)
}

/// Asserts every measurement is within 1 mm (brief 1a; never loosened).
pub fn assert_inserts_aligned(name: &str, m: &[InsertMeasure]) {
    let bad: Vec<&InsertMeasure> = m
        .iter()
        .filter(|x| x.matched == 0 || x.distance_mm > 1.0)
        .collect();
    assert!(
        bad.is_empty(),
        "{name}: insert art not within 1 mm of the insert mesh: {bad:#?}\nall: {m:#?}"
    );
}

/// Channel means and Rec. 601 luminance standard deviation of `pixels`.
pub fn stats(pixels: impl Iterator<Item = [u8; 3]>) -> ([f64; 3], f64, usize) {
    let mut sum = [0.0f64; 3];
    let mut lum = Vec::new();
    for p in pixels {
        for k in 0..3 {
            sum[k] += f64::from(p[k]);
        }
        lum.push(0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2]));
    }
    let n = lum.len();
    assert!(n > 0, "empty region");
    let mean = [sum[0] / n as f64, sum[1] / n as f64, sum[2] / n as f64];
    let lm = lum.iter().sum::<f64>() / n as f64;
    let var = lum.iter().map(|l| (l - lm).powi(2)).sum::<f64>() / n as f64;
    (mean, var.sqrt(), n)
}

/// Mean of `image` (RGB) over the pixel rect of the mm rect `r`:
/// columns x0*s..x1*s, rows (length - y1)*s..(length - y0)*s.
pub fn image_mean_mm(image: &Image, r: [f64; 4], s: f64, length_mm: f64) -> [f64; 3] {
    assert_eq!(image.color, ColorType::Rgb);
    let c0 = (r[0] * s).round() as u32;
    let c1 = ((r[2] * s).round() as u32).min(image.width);
    let r0 = ((length_mm - r[3]) * s).round() as u32;
    let r1 = (((length_mm - r[1]) * s).round() as u32).min(image.height);
    let px = (r0..r1).flat_map(|row| {
        (c0..c1).map(move |col| {
            let o = ((row * image.width + col) * 3) as usize;
            [image.data[o], image.data[o + 1], image.data[o + 2]]
        })
    });
    stats(px).0
}

/// Brief 1c: the title band's render mean against the image mean (5 %
/// relative per channel, denominator max(mean, 8)); not flat (std > 8); a
/// region the band does not cover differs in mean.
pub fn check_title_band(
    name: &str,
    render: &Render,
    image: &Image,
    layout: &LayoutManifest,
    s: f64,
) {
    let band = title_band_mm(layout).map(f64::from);
    let l = f64::from(layout.playfield.length);
    let samples = render.samples_in(band);
    let (rm, rstd, n) = stats(
        samples
            .iter()
            .map(|&(i, j)| render.bilinear[render.at(i, j)]),
    );
    let im = image_mean_mm(image, band, s, l);
    for k in 0..3 {
        let rel = (rm[k] - im[k]).abs() / max_f64(im[k], 8.0);
        assert!(
            rel <= 0.05,
            "{name}: title band channel {k}: render mean {:.3} vs image mean {:.3} ({:.2} % > 5 %); band {band:?}, {n} samples",
            rm[k],
            im[k],
            rel * 100.0
        );
    }
    assert!(
        rstd > 8.0,
        "{name}: the title band is flat in the render (luminance std {rstd:.3} <= 8); band {band:?}"
    );
    // A region of the same size at the other end of the table.
    let h = band[3] - band[1];
    let other = if (band[1] + band[3]) / 2.0 > l / 2.0 {
        [band[0], 0.0, band[2], h]
    } else {
        [band[0], l - h, band[2], l]
    };
    assert!(
        other[3] <= band[1] || other[1] >= band[3],
        "{name}: band {band:?} covers more than half the table; no disjoint comparison region"
    );
    let (om, _, _) = stats(
        render
            .samples_in(other)
            .iter()
            .map(|&(i, j)| render.bilinear[render.at(i, j)]),
    );
    let diff = (0..3).map(|k| (om[k] - rm[k]).abs()).fold(0.0, max_f64);
    assert!(
        diff > 2.0,
        "{name}: a region outside the title band ({other:?}, mean {om:?}) has the band's mean {rm:?}"
    );
}

/// Brief 1d: lane outline points within +/-1.5 mm of an exact
/// `palette_color(meta, 1)` sample, arrow centroids exactly
/// `palette_color(meta, 2)`.
pub fn check_lanes(name: &str, render: &Render, layout: &LayoutManifest, meta: &TableMeta) {
    let c1 = palette_color(meta, 1);
    let c2 = palette_color(meta, 2);
    let mut failures = Vec::new();
    for (li, lane) in layout.lanes.iter().enumerate() {
        let pts: Vec<[f64; 2]> = lane
            .points
            .iter()
            .map(|p| [f64::from(p[0]), f64::from(p[1])])
            .collect();
        let hw = f64::from(lane.width) / 2.0;
        for (si, w) in pts.windows(2).enumerate() {
            let d = [w[1][0] - w[0][0], w[1][1] - w[0][1]];
            let len = (d[0] * d[0] + d[1] * d[1]).sqrt();
            let n = [-d[1] / len, d[0] / len];
            let mid = [(w[0][0] + w[1][0]) / 2.0, (w[0][1] + w[1][1]) / 2.0];
            for sign in [-1.0, 1.0] {
                let p = [mid[0] + sign * hw * n[0], mid[1] + sign * hw * n[1]];
                let hit = render
                    .samples_in([p[0] - 1.5, p[1] - 1.5, p[0] + 1.5, p[1] + 1.5])
                    .iter()
                    .any(|&(i, j)| render.nearest[render.at(i, j)] == c1);
                if !hit {
                    failures.push(format!(
                        "lanes[{li}] segment {si} edge {sign}: no {c1:?} sample within 1.5 mm of {p:?}"
                    ));
                }
            }
        }
        let d = [pts[1][0] - pts[0][0], pts[1][1] - pts[0][1]];
        let len = (d[0] * d[0] + d[1] * d[1]).sqrt();
        let centroid = [pts[0][0] - 30.0 * d[0] / len, pts[0][1] - 30.0 * d[1] / len];
        let (i, j) = render.index_of(centroid);
        let got = render.nearest[render.at(i, j)];
        if got != c2 {
            failures.push(format!(
                "lanes[{li}] arrow centroid {centroid:?}: {got:?}, expected {c2:?}"
            ));
        }
    }
    assert!(failures.is_empty(), "{name}: {failures:#?}");
}

// ---------------------------------------------------------------------------
// A tiny GLB / JSON reader (no serde_json in this crate's dependencies).
// ---------------------------------------------------------------------------

/// A JSON value.
#[derive(Clone, Debug, PartialEq)]
pub enum Json {
    Null,
    Bool(bool),
    Num(f64),
    Str(String),
    Arr(Vec<Json>),
    Obj(Vec<(String, Json)>),
}

impl Json {
    pub fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Obj(v) => v.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn arr(&self) -> &[Json] {
        match self {
            Json::Arr(v) => v,
            _ => &[],
        }
    }
    pub fn str(&self) -> Option<&str> {
        match self {
            Json::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn num(&self) -> Option<f64> {
        match self {
            Json::Num(n) => Some(*n),
            _ => None,
        }
    }
    pub fn idx(&self, key: &str) -> Option<usize> {
        self.get(key).and_then(Json::num).map(|n| n as usize)
    }
}

struct P<'a> {
    b: &'a [u8],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.b.len() && self.b[self.i].is_ascii_whitespace() {
            self.i += 1;
        }
    }
    fn value(&mut self) -> Json {
        self.ws();
        match self.b[self.i] {
            b'{' => {
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    self.ws();
                    if self.b[self.i] == b'}' {
                        self.i += 1;
                        break;
                    }
                    let Json::Str(k) = self.value() else {
                        panic!("object key")
                    };
                    self.ws();
                    assert_eq!(self.b[self.i], b':');
                    self.i += 1;
                    let val = self.value();
                    v.push((k, val));
                    self.ws();
                    if self.b[self.i] == b',' {
                        self.i += 1;
                    }
                }
                Json::Obj(v)
            }
            b'[' => {
                self.i += 1;
                let mut v = Vec::new();
                loop {
                    self.ws();
                    if self.b[self.i] == b']' {
                        self.i += 1;
                        break;
                    }
                    v.push(self.value());
                    self.ws();
                    if self.b[self.i] == b',' {
                        self.i += 1;
                    }
                }
                Json::Arr(v)
            }
            b'"' => {
                self.i += 1;
                let mut s = Vec::new();
                while self.b[self.i] != b'"' {
                    if self.b[self.i] == b'\\' {
                        self.i += 1;
                        match self.b[self.i] {
                            b'n' => s.push(b'\n'),
                            b't' => s.push(b'\t'),
                            b'u' => {
                                let h =
                                    std::str::from_utf8(&self.b[self.i + 1..self.i + 5]).unwrap();
                                let c = char::from_u32(u32::from_str_radix(h, 16).unwrap())
                                    .unwrap_or('?');
                                let mut buf = [0u8; 4];
                                s.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                                self.i += 4;
                            }
                            c => s.push(c),
                        }
                    } else {
                        s.push(self.b[self.i]);
                    }
                    self.i += 1;
                }
                self.i += 1;
                Json::Str(String::from_utf8(s).unwrap())
            }
            b't' => {
                self.i += 4;
                Json::Bool(true)
            }
            b'f' => {
                self.i += 5;
                Json::Bool(false)
            }
            b'n' => {
                self.i += 4;
                Json::Null
            }
            _ => {
                let s = self.i;
                while self.i < self.b.len()
                    && matches!(
                        self.b[self.i],
                        b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9'
                    )
                {
                    self.i += 1;
                }
                Json::Num(
                    std::str::from_utf8(&self.b[s..self.i])
                        .unwrap()
                        .parse()
                        .unwrap(),
                )
            }
        }
    }
}

/// The JSON chunk of a GLB, parsed.
pub fn glb_json(glb: &[u8]) -> Json {
    assert!(glb.len() >= 20 && &glb[0..4] == b"glTF", "not a GLB");
    let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    assert_eq!(&glb[16..20], b"JSON");
    let mut p = P {
        b: &glb[20..20 + len],
        i: 0,
    };
    p.value()
}

/// The raw JSON chunk text of a GLB.
pub fn glb_json_text(glb: &[u8]) -> String {
    let len = u32::from_le_bytes(glb[12..16].try_into().unwrap()) as usize;
    String::from_utf8_lossy(&glb[20..20 + len]).into_owned()
}

/// Node name -> whether its primitives carry TEXCOORD_0 (from the JSON).
pub fn texcoord_nodes(json: &Json) -> Vec<(String, bool)> {
    let meshes = json.get("meshes").map(Json::arr).unwrap_or(&[]);
    json.get("nodes")
        .map(Json::arr)
        .unwrap_or(&[])
        .iter()
        .filter_map(|n| {
            let mi = n.idx("mesh")?;
            let name = n.get("name").and_then(Json::str).unwrap_or("").to_owned();
            let has = meshes[mi]
                .get("primitives")
                .map(Json::arr)
                .unwrap_or(&[])
                .iter()
                .any(|p| {
                    p.get("attributes")
                        .and_then(|a| a.get("TEXCOORD_0"))
                        .is_some()
                });
            Some((name, has))
        })
        .collect()
}

/// Whether `name` is `decks[N]`.
pub fn is_deck(name: &str) -> bool {
    name.strip_prefix("decks[")
        .and_then(|r| r.strip_suffix(']'))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}
