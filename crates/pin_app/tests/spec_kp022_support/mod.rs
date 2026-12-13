//! Shared helpers of the KP-022 / #102 Independent Tester spec tests
//! (`spec_kp022_*.rs`): building the grey-box and Apex Circuit bundles with an
//! edited `table.toml` (`[[lamps]]` overrides), cheap per-case bundle copies
//! for the random `[[lamps]]` run, a big-stack runner, hand-built
//! `TableVisuals`, and the image helpers (decode, region means, PNG output
//! under `<target dir>/images/spec/`).
#![allow(dead_code)]

use pin_app::orchestrator::{TableVisuals, VisualMesh};
use pin_assetgen::{TableMeta, generate_kit};
use pin_core::schema::table::TableManifest;
use pin_render::displays::RgbaImage;
use pin_render::pbr::MaterialParams;
use pin_tablegen::layout::parse_layout;
use pin_tablegen::{generate, write_bundle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Identity model matrix (column-major).
pub const IDENTITY: [[f32; 4]; 4] = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

/// `tables/<name>` (the sources).
pub fn table_src(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tables")
        .join(name)
}

/// Files copied unchanged into the grey-box bundle (as its `build.sh`).
const GREYBOX_COPIED: [&str; 8] = [
    "rules.lua",
    "backglass.toml",
    "layout.toml",
    "glass.toml",
    "display/scene_attract.toml",
    "display/scene_score.toml",
    "display/scene_game_over.toml",
    "display/scene_powerball_mania.toml",
];

/// Files copied unchanged into the Apex Circuit bundle (as its `build.sh`).
const APEX_COPIED: [&str; 17] = [
    "rules.lua",
    "backglass.toml",
    "layout.toml",
    "glass.toml",
    "display/scene_attract.toml",
    "display/scene_score.toml",
    "display/scene_game_over.toml",
    "display/scene_powerball_mania.toml",
    "display/scene_combo_chain.toml",
    "display/scene_overdrive.toml",
    "display/scene_bonus.toml",
    "display/scene_high_score.toml",
    "display/scene_skill_shot.toml",
    "display/scene_firewall_save.toml",
    "display/scene_apex_jackpot.toml",
    "display/scene_extra_ball.toml",
    "display/scene_ball_saved.toml",
];

/// Two grey-box `[[inserts]]` (lamps `powerball_lamp` and `backglass_logo`),
/// so both lamps get tagged meshes.
pub const GREYBOX_INSERTS: &str = "\
[[inserts]]
lamp = \"powerball_lamp\"
position = [200.0, 300.0]
shape = \"circle\"
size = 60.0

[[inserts]]
lamp = \"backglass_logo\"
position = [380.0, 950.0]
shape = \"circle\"
size = 60.0
";

fn parse_hex(c: &str) -> [u8; 3] {
    let h = c.trim_start_matches('#');
    let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).expect("palette colour");
    [b(0), b(2), b(4)]
}

/// Builds the bundle of `tables/<name>` into `out_dir` like its `build.sh`,
/// with `layout_extra` appended to the layout and `edit` applied to the
/// source `table.toml` (as a TOML table) before generation.
pub fn build_bundle(
    name: &str,
    out_dir: &Path,
    layout_extra: &str,
    edit: &dyn Fn(&mut toml::Table),
) {
    let src = table_src(name);
    let mut layout_text = std::fs::read_to_string(src.join("layout.toml")).expect("layout.toml");
    layout_text.push('\n');
    layout_text.push_str(layout_extra);
    let table_text = std::fs::read_to_string(src.join("table.toml")).expect("table.toml");
    let mut t: toml::Table = toml::from_str(&table_text).expect("table.toml is TOML");
    edit(&mut t);
    let table_text = toml::to_string(&t).expect("table.toml serialises");
    let layout = parse_layout(&layout_text).expect("layout.toml parses");
    let base = TableManifest::from_toml_str(&table_text)
        .unwrap_or_else(|e| panic!("edited table.toml parses: {e}"));
    let generated = generate(&layout, &base).unwrap_or_else(|e| panic!("pin_tablegen: {e}"));
    write_bundle(&generated, out_dir).expect("write bundle");
    let copied: &[&str] = if name == "greybox" {
        &GREYBOX_COPIED
    } else {
        &APEX_COPIED
    };
    for f in copied {
        let to = out_dir.join(f);
        std::fs::create_dir_all(to.parent().unwrap()).unwrap();
        std::fs::copy(src.join(f), &to).unwrap_or_else(|e| panic!("copy {f}: {e}"));
    }
    let meta = TableMeta {
        title: base.meta.name.clone(),
        palette: base.meta.palette.iter().map(|c| parse_hex(c)).collect(),
        seed: 0,
    };
    generate_kit(&meta, out_dir).expect("placeholder kit");
    pin_assetgen::media::write_scene_media(&base, out_dir).expect("display media");
}

/// The `[[lamps]]` entry with `id` (panics when absent).
pub fn lamp_entry<'a>(t: &'a mut toml::Table, id: &str) -> &'a mut toml::Table {
    t.get_mut("lamps")
        .and_then(|l| l.as_array_mut())
        .expect("[[lamps]]")
        .iter_mut()
        .filter_map(|v| v.as_table_mut())
        .find(|e| e.get("id").and_then(|i| i.as_str()) == Some(id))
        .unwrap_or_else(|| panic!("lamp {id}"))
}

/// A fresh scratch directory under the target dir (tests never share one).
pub fn scratch(tag: &str) -> PathBuf {
    static N: AtomicU64 = AtomicU64::new(0);
    let base = PathBuf::from(env!("CARGO_TARGET_TMPDIR"));
    let p = base.join(format!(
        "pin_app_kp022_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

/// Recreates `from` in `to` with hard links (a copy when linking fails),
/// except `table.toml`, which the caller writes.
pub fn link_bundle(from: &Path, to: &Path) {
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let p = e.path();
        let name = p.file_name().unwrap();
        let q = to.join(name);
        if e.file_type().unwrap().is_dir() {
            std::fs::create_dir_all(&q).unwrap();
            link_bundle(&p, &q);
        } else if name != "table.toml" && std::fs::hard_link(&p, &q).is_err() {
            std::fs::copy(&p, &q).unwrap();
        }
    }
}

/// Runs `f` on a thread with an 8 MiB stack.
pub fn on_big_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::Builder::new()
        .stack_size(8 << 20)
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
}

// ------------------------------------------------------------ hand-built scenes

/// An axis-aligned flat quad in the table plane at height `z`, centred on
/// `c` with half sizes `hx`, `hy`, facing table +z.
pub fn quad(
    name: &str,
    c: [f32; 2],
    hx: f32,
    hy: f32,
    z: f32,
    material: MaterialParams,
    lamp: Option<usize>,
) -> VisualMesh {
    VisualMesh {
        name: name.to_owned(),
        positions: vec![
            [c[0] - hx, c[1] - hy, z],
            [c[0] + hx, c[1] - hy, z],
            [c[0] + hx, c[1] + hy, z],
            [c[0] - hx, c[1] + hy, z],
        ],
        normals: vec![[0.0, 0.0, 1.0]; 4],
        indices: vec![0, 1, 2, 0, 2, 3],
        model: IDENTITY,
        material,
        transparent: false,
        lamp,
        double_sided: false,
        uvs: Vec::new(),
        base_color_image: None,
        emissive_image: None,
    }
}

/// Hand-built visuals: `meshes`, table bounds 0.52 x 1.07 m, pitch 6.5.
pub fn visuals(meshes: Vec<VisualMesh>) -> TableVisuals {
    TableVisuals {
        meshes,
        flippers: Vec::new(),
        bounds: ([0.0, 0.0, -0.05], [0.52, 1.07, 0.1]),
        displays: None,
        debug_lines: Vec::new(),
        warnings: Vec::new(),
        pitch_deg: 6.5,
        lamp_sources: Vec::new(),
        cabinet_geometry: None,
        cabinet_meshes: Vec::new(),
        images: Vec::new(),
        flipper_buttons: Vec::new(),
        plunger_slot: None,
        parts: Default::default(),
    }
}

// ------------------------------------------------------------ images

/// Saves an image for the verifier as
/// `<target dir>/images/spec/kp022_<name>.png`.
pub fn save(img: &RgbaImage, name: &str) {
    // CARGO_TARGET_TMPDIR is `<target dir>/tmp`.
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("../images/spec");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("kp022_{name}.png"));
    image::RgbaImage::from_raw(img.width, img.height, img.pixels.clone())
        .expect("RGBA8 buffer")
        .save(&path)
        .unwrap_or_else(|e| panic!("save {}: {e}", path.display()));
}

/// The linear value of an 8-bit channel. `PostConfig::neutral()` tone maps
/// with a linear clamp, and on a non-`*Srgb` target such as `Rgba8Unorm` the
/// post chain then applies the sRGB curve itself (pin_render `post` module
/// docs: "then the sRGB curve unless the output format encodes it"), so the
/// transfer the target uses is the sRGB encoding: decode with the sRGB EOTF.
pub fn lin(v: u8) -> f64 {
    let c = f64::from(v) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Mean linear RGB over the square of half size `r` pixels centred on
/// `(cx, cy)` (clamped to the image).
pub fn mean_rgb(img: &RgbaImage, cx: f64, cy: f64, r: f64) -> [f64; 3] {
    let x0 = (cx - r).round().max(0.0) as u32;
    let y0 = (cy - r).round().max(0.0) as u32;
    let x1 = ((cx + r).round() as u32).min(img.width - 1);
    let y1 = ((cy + r).round() as u32).min(img.height - 1);
    let mut acc = [0.0f64; 3];
    let mut n = 0.0;
    for y in y0..=y1 {
        for x in x0..=x1 {
            let p = img.pixel(x, y);
            for k in 0..3 {
                acc[k] += lin(p[k]);
            }
            n += 1.0;
        }
    }
    acc.map(|a| a / n)
}

/// Largest per-channel (RGB) 8-bit difference at pixel `(x, y)`.
pub fn px_diff(a: &RgbaImage, b: &RgbaImage, x: u32, y: u32) -> u8 {
    let (p, q) = (a.pixel(x, y), b.pixel(x, y));
    (0..3).map(|k| p[k].abs_diff(q[k])).max().unwrap()
}
