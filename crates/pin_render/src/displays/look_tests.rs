//! Each themed table's displays have their own hand: distinct shapes
//! (palette removed) for every pair of tables, and legible text at the size
//! a player sees the score display on a 1080p screen.
//!
//! Everything runs CPU-side through the production scene path: DMD frames
//! from [`DmdFrame::compose`], LCD draw lists from [`LcdDrawList::compose`]
//! rasterised here (rectangles, instrument cells and glyph cells; images and
//! videos are not decoded, they only mark where art lies).
//!
//! `PIN_LOOK_TABLES` points the tests at another `tables` directory (the
//! before-state numbers were measured that way on the base commit's scene
//! files); `PIN_LOOK_OUT` also writes the masks and a face specimen there.

use super::faces::{Face, face_font, face_style, unstyle_char, wave_offset};
use super::*;
use pin_core::schema::backglass::BackglassManifest;
use std::path::{Path, PathBuf};

/// The eight themed tables `(name, directory under tables/)`.
pub(super) const THEMED: [(&str, &str); 8] = [
    ("apex_circuit", "apex_circuit"),
    ("feature_lab", "feature_lab"),
    ("sky_deck", "sky_deck"),
    ("penny_fair", "generations/penny_fair"),
    ("bell_garden", "generations/bell_garden"),
    ("solar_relay", "generations/solar_relay"),
    ("night_post", "generations/night_post"),
    ("deep_current", "generations/deep_current"),
];

fn tables_root() -> PathBuf {
    std::env::var_os("PIN_LOOK_TABLES").map_or_else(
        || Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables"),
        PathBuf::from,
    )
}

/// Every declared scene of each themed table, in declaration order.
pub(super) fn table_scenes() -> Vec<(&'static str, Vec<(String, Scene)>)> {
    THEMED
        .iter()
        .map(|&(name, dir)| {
            let dir = tables_root().join(dir);
            let text = std::fs::read_to_string(dir.join("table.toml")).unwrap();
            let t: toml::Table = text.parse().unwrap();
            let scenes = t["scenes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| {
                    let id = s["id"].as_str().unwrap().to_owned();
                    let file = s["file"].as_str().unwrap();
                    let src = std::fs::read_to_string(dir.join(file))
                        .unwrap_or_else(|e| panic!("{name} {file}: {e}"));
                    let scene =
                        Scene::from_toml_str(&src).unwrap_or_else(|e| panic!("{name} {file}: {e}"));
                    (id, scene)
                })
                .collect();
            (name, scenes)
        })
        .collect()
}

/// The score display of a themed table (its own `backglass.toml`, else the
/// generations' common one).
pub(super) fn display_of(dir: &str) -> ScoreDisplayConfig {
    let own = tables_root().join(dir).join("backglass.toml");
    let path = if own.exists() {
        own
    } else {
        tables_root().join("generations/common/backglass.toml")
    };
    let m: BackglassManifest = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    ScoreDisplayConfig::from_manifest(&m.score_display).unwrap()
}

/// The state every capture shows: one player, ball 1, 1,234,560 points.
pub(super) fn persist_for(scene: &Scene) -> PersistValues {
    persist_with(scene, 1, 12_000, 7)
}

/// The persist values of `scene`'s `{persist:<key>}` placeholders: `ball`
/// is `ball`, points-like keys (bonus, jackpot, score, award) are
/// `points`, other counters `counter`.
fn persist_with(scene: &Scene, ball: i64, points: i64, counter: i64) -> PersistValues {
    let mut names = Vec::new();
    for l in &scene.layers {
        let text = match &l.kind {
            LayerKind::Text(t) => Some(t.as_str()),
            LayerKind::Instrument { text, .. } => text.as_deref(),
            _ => None,
        };
        let mut rest = text.unwrap_or("");
        while let Some(i) = rest.find("{persist:") {
            let tail = &rest[i + 9..];
            let Some(end) = tail.find('}') else { break };
            names.push(tail[..end].to_owned());
            rest = &tail[end..];
        }
    }
    let mut p = PersistValues::new(names.clone());
    for (i, n) in names.iter().enumerate() {
        let is_points = ["bonus", "jackpot", "score", "award"]
            .iter()
            .any(|k| n.contains(k));
        p.set(
            i as u16,
            if n == "ball" {
                ball
            } else if is_points {
                points
            } else {
                counter
            },
        );
    }
    p
}

// ---------------------------------------------------------------------------
// A CPU raster of LCD draw lists and DMD frames.
// ---------------------------------------------------------------------------

/// Colour, glyph and art coverage of one composed display.
pub(super) struct Raster {
    pub w: usize,
    pub h: usize,
    pub rgb: Vec<[f32; 3]>,
    pub glyph: Vec<bool>,
    pub art: Vec<bool>,
    pub background: [f32; 3],
}

fn rgb01(c: [u8; 3]) -> [f32; 3] {
    c.map(|v| f32::from(v) / 255.0)
}

impl Raster {
    fn new(w: usize, h: usize, background: [f32; 3]) -> Raster {
        Raster {
            w,
            h,
            rgb: vec![background; w * h],
            glyph: vec![false; w * h],
            art: vec![false; w * h],
            background,
        }
    }

    fn span(&self, r: [f32; 4]) -> (usize, usize, usize, usize) {
        let c = |v: f32, n: usize| (v.round().max(0.0) as usize).min(n);
        (
            c(r[0], self.w),
            c(r[1], self.h),
            c(r[2], self.w),
            c(r[3], self.h),
        )
    }

    fn fill(&mut self, r: [f32; 4], col: [f32; 3], a: f32, glyph: bool) {
        let (x0, y0, x1, y1) = self.span(r);
        for y in y0..y1 {
            for x in x0..x1 {
                let p = &mut self.rgb[y * self.w + x];
                for i in 0..3 {
                    p[i] = p[i] * (1.0 - a) + col[i] * a;
                }
                if glyph {
                    self.glyph[y * self.w + x] = true;
                }
            }
        }
    }

    /// Mean colour inside `r` and whether art (an image or video) lies there.
    pub fn under(&self, r: [f32; 4]) -> ([f32; 3], bool) {
        let (x0, y0, x1, y1) = self.span(r);
        let (mut sum, mut n, mut art) = ([0.0f32; 3], 0.0f32, false);
        for y in y0..y1.max(y0 + 1).min(self.h) {
            for x in x0..x1.max(x0 + 1).min(self.w) {
                let p = self.rgb[y * self.w + x];
                for i in 0..3 {
                    sum[i] += p[i];
                }
                n += 1.0;
                art |= self.art[y * self.w + x];
            }
        }
        (sum.map(|v| v / n.max(1.0)), art)
    }
}

/// The colour standing in for image and video art (never decoded here).
const ART: [u8; 3] = [1, 2, 3];

/// `scene` with every image and video layer replaced by a rectangle of
/// `color` over the same box, so the art's footprint shows in a raster.
pub(super) fn art_as_rects(scene: &Scene, color: [u8; 3]) -> Scene {
    let mut s = scene.clone();
    for l in &mut s.layers {
        if matches!(l.kind, LayerKind::Image(_) | LayerKind::Video(_)) {
            l.kind = LayerKind::Rect;
            l.color = color;
            if l.h <= 0.0 {
                l.h = l.w;
            }
        }
    }
    s
}

/// One text item's glyph cells in canvas pixels: `(cell rect, lit)`.
pub(super) fn glyph_cells(text: &str, origin: [f32; 2], cell: f32) -> Vec<[f32; 4]> {
    let face = super::faces::text_face(text);
    let mut out = Vec::new();
    let (gw, gh) = face_font(face).map_or((5, 7), |f| (f.width(), f.height()));
    let style = face_style(face);
    let unit = cell / gh as f32;
    let ux = unit * style.x_scale;
    for (i, ch) in text.chars().enumerate() {
        let (_, plain) = unstyle_char(ch);
        let x0 = origin[0] + i as f32 * (gw + 1) as f32 * ux;
        let y0 = origin[1]
            + if style.wave {
                wave_offset(i) * unit
            } else {
                0.0
            };
        let lit = |x: u32, y: u32| match (face_font(face), plain) {
            (Some(f), Some(c)) => f.lit(f.glyph_or_fallback(c), x, y),
            (Some(f), None) => f.lit(f.fallback(), x, y),
            (None, c) => pin_assetgen::fonts::FONT_5X7
                .glyph_or_fallback(c.unwrap_or('\u{FFFD}'))
                .pixel(x, y),
        };
        for y in 0..gh {
            for x in 0..gw {
                if lit(x, y) {
                    let (cx, cy) = (x0 + x as f32 * ux, y0 + y as f32 * unit);
                    out.push([cx, cy, cx + ux, cy + unit]);
                }
            }
        }
    }
    out
}

/// Rasterises `list` at `1 / scale` of the canvas.
pub(super) fn raster_lcd(list: &LcdDrawList, scale: f32) -> Raster {
    let mut r = lcd_canvas(list, scale);
    for item in &list.items {
        draw_lcd_item(&mut r, item, scale);
    }
    r
}

/// An empty raster of `list`'s canvas at `1 / scale`.
fn lcd_canvas(list: &LcdDrawList, scale: f32) -> Raster {
    let (w, h) = (
        (list.width as f32 / scale) as usize,
        (list.height as f32 / scale) as usize,
    );
    Raster::new(w, h, rgb01(list.background))
}

/// Draws one item of an LCD draw list into `r` (at `1 / scale`).
fn draw_lcd_item(r: &mut Raster, item: &LcdItem, scale: f32) {
    let w = r.w;
    let s = |v: [f32; 4]| v.map(|c| c / scale);
    match item {
        LcdItem::Rect { rect, color } => {
            let c = [color[0], color[1], color[2]];
            let a = f32::from(color[3]) / 255.0;
            let (x0, y0, x1, y1) = r.span(s(*rect));
            for y in y0..y1 {
                for x in x0..x1 {
                    if c == ART {
                        r.art[y * w + x] = true;
                    } else if a >= 0.99 {
                        r.art[y * w + x] = false;
                    }
                }
            }
            let c = if c == ART { [128; 3] } else { c };
            r.fill(s(*rect), rgb01(c), a, false);
        }
        LcdItem::Image { rect, .. } | LcdItem::Video { rect, .. } => {
            let (x0, y0, x1, y1) = r.span(s(*rect));
            for y in y0..y1 {
                for x in x0..x1 {
                    r.art[y * w + x] = true;
                    r.rgb[y * w + x] = [0.5; 3];
                }
            }
        }
        LcdItem::Instrument { rect, color, .. } => {
            let c = [color[0], color[1], color[2]];
            r.fill(s(*rect), rgb01(c).map(|v| v * 0.6), 1.0, false);
        }
        LcdItem::Text {
            text,
            origin,
            cell,
            color,
        } => {
            let c = rgb01([color[0], color[1], color[2]]);
            let a = f32::from(color[3]) / 255.0;
            for g in glyph_cells(text, *origin, *cell) {
                r.fill(s(g), c, a, true);
            }
        }
    }
}

/// A DMD frame as dot colours; glyph dots are those that change when the
/// text and score layers are removed.
pub(super) fn raster_dmd(spec: &DmdSpec, scene: &Scene, t: u64, st: &ScoreState) -> Raster {
    let images = ImageSet::new();
    let fonts = DisplayFonts::builtin();
    let persist = persist_for(scene);
    let frame = DmdFrame::compose_with(spec, scene, t, st, &images, &fonts, &persist);
    let mut bare = scene.clone();
    bare.layers
        .retain(|l| !matches!(l.kind, LayerKind::Text(_) | LayerKind::Score));
    let without = DmdFrame::compose_with(spec, &bare, t, st, &images, &fonts, &persist);
    let bg = dmd_dot_color(spec.color, scene.background);
    let mut r = Raster::new(spec.width as usize, spec.height as usize, bg);
    for y in 0..spec.height {
        for x in 0..spec.width {
            let i = (y * spec.width + x) as usize;
            r.rgb[i] = dmd_dot_color(spec.color, frame.get(x, y));
            r.glyph[i] = frame.get(x, y) != without.get(x, y);
        }
    }
    r
}

/// The composed raster of one scene at `t` on `config`. Image and video
/// art is not decoded, so it is absent: each table's clips are its own
/// generated artwork already, and the masks compare what the scene files
/// themselves draw (frames, panels, lamps, instruments and lettering).
pub(super) fn raster(config: &ScoreDisplayConfig, scene: &Scene, t: u64) -> Raster {
    let st = super::identity_tests::sample_state();
    match config {
        ScoreDisplayConfig::Dmd(spec) => raster_dmd(spec, scene, t, &st),
        ScoreDisplayConfig::Lcd(spec) => {
            let persist = persist_for(scene);
            let list = LcdDrawList::compose_with(spec, scene, t, &st, &ImageSet::new(), &persist);
            raster_lcd(&list, spec.width as f32 / 480.0)
        }
    }
}

// ---------------------------------------------------------------------------
// Shape masks and distances.
// ---------------------------------------------------------------------------

const GW: usize = 96;
const GH: usize = 48;

/// `(drawn, glyph)` masks on a common `GW × GH` grid: a cell is on when at
/// least 30 % of the pixels it covers are drawn (differ from the scene
/// background by more than 0.1 in some channel) or are glyph pixels.
pub(super) fn masks(r: &Raster) -> (Vec<bool>, Vec<bool>) {
    let mut drawn = vec![false; GW * GH];
    let mut glyph = vec![false; GW * GH];
    for gy in 0..GH {
        for gx in 0..GW {
            let (x0, x1) = (gx * r.w / GW, ((gx + 1) * r.w / GW).max(gx * r.w / GW + 1));
            let (y0, y1) = (gy * r.h / GH, ((gy + 1) * r.h / GH).max(gy * r.h / GH + 1));
            let (mut d, mut g, mut n) = (0, 0, 0);
            for y in y0..y1.min(r.h) {
                for x in x0..x1.min(r.w) {
                    let i = y * r.w + x;
                    let p = r.rgb[i];
                    let diff = (0..3)
                        .map(|k| (p[k] - r.background[k]).abs())
                        .fold(0.0, f32::max);
                    d += usize::from(diff > 0.1 || r.art[i]);
                    g += usize::from(r.glyph[i]);
                    n += 1;
                }
            }
            drawn[gy * GW + gx] = d * 10 >= n * 3;
            glyph[gy * GW + gx] = g * 10 >= n * 3;
        }
    }
    (drawn, glyph)
}

/// `1 − IoU` of two masks (0 for two empty masks).
pub(super) fn distance(a: &[bool], b: &[bool]) -> f64 {
    let inter = a.iter().zip(b).filter(|(x, y)| **x && **y).count();
    let union = a.iter().zip(b).filter(|(x, y)| **x || **y).count();
    if union == 0 {
        0.0
    } else {
        1.0 - inter as f64 / union as f64
    }
}

/// Moments at which a scene's masks are taken (all layers settled).
const SHAPE_TIMES: [u64; 3] = [700, 1_500, 2_600];

/// The (drawn, glyph) masks of scene `id` of a table, OR-ed over
/// [`SHAPE_TIMES`] (within the scene's duration).
fn scene_masks(config: &ScoreDisplayConfig, scene: &Scene) -> (Vec<bool>, Vec<bool>) {
    let mut d = vec![false; GW * GH];
    let mut g = vec![false; GW * GH];
    for t in SHAPE_TIMES {
        let t = if scene.duration_ms > 0 {
            t.min(scene.duration_ms - 1)
        } else {
            t
        };
        let (a, b) = masks(&raster(config, scene, t));
        for i in 0..d.len() {
            d[i] |= a[i];
            g[i] |= b[i];
        }
    }
    (d, g)
}

/// Pairwise `(drawn, glyph)` distances of the score and attract scenes.
pub(super) fn pair_distances() -> Vec<(String, f64, f64)> {
    let tables = table_scenes();
    let mut per = Vec::new();
    for (name, scenes) in &tables {
        let dir = THEMED.iter().find(|t| t.0 == *name).unwrap().1;
        let config = display_of(dir);
        let mut m = Vec::new();
        for id in ["scene_score", "scene_attract"] {
            let scene = &scenes.iter().find(|(s, _)| s == id).unwrap().1;
            m.push(scene_masks(&config, scene));
        }
        per.push((*name, m));
    }
    let mut out = Vec::new();
    for i in 0..per.len() {
        for j in i + 1..per.len() {
            for (k, id) in ["score", "attract"].iter().enumerate() {
                let (a, b) = (&per[i].1[k], &per[j].1[k]);
                out.push((
                    format!("{} / {} {id}", per[i].0, per[j].0),
                    distance(&a.0, &b.0),
                    distance(&a.1, &b.1),
                ));
            }
        }
    }
    out
}

/// Smallest `1 − IoU` of the drawn masks between any two themed tables.
///
/// Before (the scene files these replaced): apex_circuit / feature_lab
/// score 0.000 (byte-identical scenes), penny_fair / bell_garden 0.057,
/// bell_garden / solar_relay 0.142 and penny_fair / solar_relay 0.159 (the
/// three framed tables shared one template): 6 pairs under 0.20, the
/// largest of those 0.203. After: every pair ≥ 0.40. 0.30 sits above every
/// shared-template number and below every redesigned one, so a table
/// drifting back to another's layout fails while a small design tweak
/// does not.
const MIN_DRAWN_DISTANCE: f64 = 0.30;

/// Smallest `1 − IoU` of the glyph masks between any two themed tables.
///
/// Before: apex_circuit / feature_lab 0.000, bell_garden / solar_relay
/// 0.344, sky_deck / deep_current 0.434 and penny_fair / bell_garden 0.475
/// (the same labels in the same font at the same places). After: every
/// pair ≥ 0.80. 0.60 catches every one of the shared-lettering pairs with
/// room to spare on both sides.
const MIN_GLYPH_DISTANCE: f64 = 0.60;

#[test]
fn themed_tables_have_distinct_display_shapes() {
    let pairs = pair_distances();
    let mut report = String::new();
    for (pair, d, g) in &pairs {
        report.push_str(&format!("{pair:40} drawn {d:.3} glyph {g:.3}\n"));
    }
    if let Some(out) = std::env::var_os("PIN_LOOK_OUT") {
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(Path::new(&out).join("distinctness.txt"), &report).unwrap();
    }
    println!("{report}");
    for (pair, d, g) in &pairs {
        assert!(
            *d >= MIN_DRAWN_DISTANCE,
            "{pair}: drawn shapes too alike ({d:.3})\n{report}"
        );
        assert!(
            *g >= MIN_GLYPH_DISTANCE,
            "{pair}: lettering too alike ({g:.3})\n{report}"
        );
    }
}

/// apex_circuit and feature_lab no longer share a score scene file.
#[test]
fn dot_matrix_tables_have_their_own_score_scenes() {
    let read = |t: &str| std::fs::read(tables_root().join(t).join("display/scene_score.toml"));
    assert_ne!(read("apex_circuit").unwrap(), read("feature_lab").unwrap());
}

/// No two themed tables draw any text in the same face, and every themed
/// table names a face for its text (so none is left on the shared look).
#[test]
fn every_themed_table_has_its_own_face() {
    let mut owner: std::collections::BTreeMap<Face, &str> = Default::default();
    for (name, scenes) in table_scenes() {
        let mut faces = std::collections::BTreeSet::new();
        for (id, scene) in &scenes {
            for l in &scene.layers {
                if matches!(l.kind, LayerKind::Text(_) | LayerKind::Score) {
                    let f = scene.face_of(l);
                    // Award scenes pinned by older tests keep the kit font.
                    if f == Face::Default {
                        continue;
                    }
                    faces.insert(f);
                    if let Some(prev) = owner.insert(f, name)
                        && prev != name
                    {
                        panic!("{name} {id}: face {} also used by {prev}", f.name());
                    }
                }
            }
        }
        assert!(!faces.is_empty(), "{name} names no face");
    }
}

/// The DMD dot colours differ between the two dot-matrix tables, and
/// neither is the shared orange of the plain test table.
#[test]
fn dot_matrix_tables_have_their_own_colour() {
    let ink = |dir: &str, scene: &str| {
        let ScoreDisplayConfig::Dmd(spec) = display_of(dir) else {
            panic!("{dir} is a DMD table")
        };
        let src =
            std::fs::read_to_string(tables_root().join(dir).join("display").join(scene)).unwrap();
        let s = Scene::from_toml_str(&src).unwrap();
        // The brightest text dot of the score view.
        let r = raster_dmd(&spec, &s, 1_500, &super::identity_tests::sample_state());
        let mut best = [0.0f32; 3];
        for (i, p) in r.rgb.iter().enumerate() {
            if r.glyph[i] && p.iter().sum::<f32>() > best.iter().sum::<f32>() {
                best = *p;
            }
        }
        best
    };
    let hue = |c: [f32; 3]| {
        let m = c.iter().copied().fold(0.0f32, f32::max).max(1e-6);
        c.map(|v| (v / m * 8.0).round())
    };
    let apex = hue(ink("apex_circuit", "scene_score.toml"));
    let lab = hue(ink("feature_lab", "scene_score.toml"));
    let orange = hue(dmd_tint(pin_core::schema::backglass::DmdColor::Orange));
    assert_ne!(apex, lab);
    assert_ne!(apex, orange);
    assert_ne!(lab, orange);
}

// ---------------------------------------------------------------------------
// Legibility.
// ---------------------------------------------------------------------------

/// The score display as a player sees it on a 1920 × 1080 screen: the
/// default score picture-in-picture, a quarter of the width at 4:1.
const VIEW_W: f32 = 480.0;
const VIEW_H: f32 = 120.0;
/// Smallest glyph cell height on that view, pixels: a 7-row glyph keeps
/// one pixel per row (the smallest legends of the earlier scenes sat at
/// 7.1 px).
const MIN_GLYPH_PX: f32 = 7.0;
/// Thinnest LCD stroke on that view, pixels: below about half a pixel the
/// filtered stroke fades into its background.
const MIN_STROKE_PX: f32 = 0.6;
/// Smallest DMD glyph height, dots: the 3×5 readout is the smallest form
/// that still separates every character.
const MIN_GLYPH_DOTS: i64 = 5;
/// Smallest text / background contrast ratio (relative luminance, the
/// 3:1 used for large display type).
const MIN_CONTRAST: f32 = 3.0;

fn luminance(c: [f32; 3]) -> f32 {
    let lin = |v: f32| {
        if v <= 0.04045 {
            v / 12.92
        } else {
            ((v + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * lin(c[0]) + 0.7152 * lin(c[1]) + 0.0722 * lin(c[2])
}

pub(super) fn contrast(a: [f32; 3], b: [f32; 3]) -> f32 {
    let (la, lb) = (luminance(a), luminance(b));
    (la.max(lb) + 0.05) / (la.min(lb) + 0.05)
}

/// Moments a scene is checked at: every 100 ms of its first four seconds.
fn check_times(scene: &Scene) -> impl Iterator<Item = u64> + '_ {
    (0..40)
        .map(|i| i * 100 + 50)
        .filter(move |&t| scene.duration_ms == 0 || t < scene.duration_ms)
}

/// One legibility finding per scene and text: the worst values seen.
#[derive(Default)]
pub(super) struct Legibility {
    pub lines: Vec<String>,
    pub failures: Vec<String>,
}

fn check_lcd(name: &str, id: &str, spec: &LcdSpec, scene: &Scene, out: &mut Legibility) {
    let view = (VIEW_W / spec.width as f32).min(VIEW_H / spec.height as f32);
    let persist = persist_for(scene);
    let scene = &art_as_rects(scene, ART);
    let st = super::identity_tests::sample_state();
    let mut worst: std::collections::BTreeMap<String, (f32, f32, f32, u8)> = Default::default();
    for t in check_times(scene) {
        let list = LcdDrawList::compose_with(spec, scene, t, &st, &ImageSet::new(), &persist);
        for (k, item) in list.items.iter().enumerate() {
            let LcdItem::Text {
                text,
                origin,
                cell,
                color,
            } = item
            else {
                continue;
            };
            let plain = super::faces::plain_text(text);
            if plain.trim().is_empty() || color[3] < 26 {
                continue;
            }
            let face = super::faces::text_face(text);
            let style = face_style(face);
            let (gw, gh) = face_font(face).map_or((5, 7), |f| (f.width(), f.height()));
            let unit = cell / gh as f32;
            let stroke = 2.0 * style.stroke_half_width * unit * style.x_scale.min(1.0);
            let width =
                (((gw + 1) * plain.chars().count() as u32) as f32 - 1.0) * unit * style.x_scale;
            let reach = if style.wave { 0.7 * unit } else { 0.0 };
            let bbox = [
                origin[0],
                origin[1] - reach,
                origin[0] + width,
                origin[1] + cell + reach,
            ];
            let msg = format!("{name} {id}: {plain:?} leaves the display");
            if (bbox[0] < -0.5
                || bbox[1] < -0.5
                || bbox[2] > spec.width as f32 + 0.5
                || bbox[3] > spec.height as f32 + 0.5)
                && !out.failures.contains(&msg)
            {
                out.failures.push(msg);
            }
            // The background is everything drawn before this text.
            let under = LcdDrawList {
                items: list.items[..k].to_vec(),
                ..list.clone()
            };
            let r = raster_lcd(&under, 4.0);
            let (bg, art) = r.under(bbox.map(|v| v / 4.0));
            let msg = format!("{name} {id}: {plain:?} lies on art without a backing panel");
            if art && !out.failures.contains(&msg) {
                out.failures.push(msg);
            }
            let a = f32::from(color[3]) / 255.0;
            let fg: [f32; 3] =
                core::array::from_fn(|i| bg[i] * (1.0 - a) + f32::from(color[i]) / 255.0 * a);
            let c = contrast(fg, bg);
            // Contrast is judged at the text's settled opacity (its
            // highest over the checked moments), not mid fade.
            let e = worst
                .entry(plain.clone())
                .or_insert((f32::MAX, f32::MAX, f32::MAX, 0));
            let c = match color[3].cmp(&e.3) {
                std::cmp::Ordering::Greater => c,
                std::cmp::Ordering::Equal => e.2.min(c),
                std::cmp::Ordering::Less => e.2,
            };
            *e = (
                e.0.min(cell * view),
                e.1.min(stroke * view),
                c,
                e.3.max(color[3]),
            );
        }
    }
    for (text, (h, s, c, _)) in worst {
        out.lines.push(format!(
            "{name:13} {id:24} {text:22} glyph {h:5.1}px stroke {s:4.2}px contrast {c:5.1}"
        ));
        if h < MIN_GLYPH_PX || s < MIN_STROKE_PX || c < MIN_CONTRAST {
            out.failures.push(format!(
                "{name} {id}: {text:?} glyph {h:.1}px stroke {s:.2}px contrast {c:.1}"
            ));
        }
    }
}

fn check_dmd(name: &str, id: &str, spec: &DmdSpec, scene: &Scene, out: &mut Legibility) {
    let persist = persist_for(scene);
    let st = super::identity_tests::sample_state();
    let fonts = DisplayFonts::builtin();
    let images = ImageSet::new();
    let mut worst: std::collections::BTreeMap<String, (i64, f32)> = Default::default();
    for (k, layer) in scene.layers.iter().enumerate() {
        let LayerKind::Text(t) = &layer.kind else {
            continue;
        };
        let text = expand_text_with(t, &st, &persist);
        if text.trim().is_empty() {
            continue;
        }
        let (fw, fh) = (spec.width as f32, spec.height as f32);
        let ext = super::dmd::text_extent(
            &text,
            [layer.x * fw, layer.y * fh],
            layer.size * fh,
            layer.align,
            layer.valign,
            layer.font,
            scene.face_of(layer),
            (fw * layer.w.min(1.0)).round() as u32,
            &fonts,
        );
        // A moving layer may slide in from off the display.
        if layer.from.is_none()
            && (ext.left < 0
                || ext.top - ext.amp < 0
                || ext.left + ext.w > i64::from(spec.width)
                || ext.top + ext.h + ext.amp > i64::from(spec.height))
        {
            out.failures.push(format!(
                "{name} {id}: {text:?} leaves the display ({}, {}, {}x{})",
                ext.left, ext.top, ext.w, ext.h
            ));
        }
        let mut without = scene.clone();
        without.layers.remove(k);
        for t in check_times(scene) {
            let Some(state) = scene.presentation(layer, t) else {
                continue;
            };
            if state.0.opacity < 0.999 {
                continue;
            }
            let a = DmdFrame::compose_with(spec, scene, t, &st, &images, &fonts, &persist);
            let b = DmdFrame::compose_with(spec, &without, t, &st, &images, &fonts, &persist);
            let (mut fg, mut bg, mut nf, mut nb) = ([0.0f32; 3], [0.0f32; 3], 0.0, 0.0);
            let (mut y0, mut y1) = (i64::MAX, i64::MIN);
            for y in 0..spec.height {
                for x in 0..spec.width {
                    let (p, q) = (a.get(x, y), b.get(x, y));
                    let inside = i64::from(x) >= ext.left
                        && i64::from(x) < ext.left + ext.w
                        && i64::from(y) >= ext.top - ext.amp
                        && i64::from(y) < ext.top + ext.h + ext.amp;
                    if p != q {
                        let c = dmd_dot_color(spec.color, p);
                        fg = core::array::from_fn(|i| fg[i] + c[i]);
                        nf += 1.0;
                        y0 = y0.min(i64::from(y));
                        y1 = y1.max(i64::from(y));
                    } else if inside {
                        let c = dmd_dot_color(spec.color, q);
                        bg = core::array::from_fn(|i| bg[i] + c[i]);
                        nb += 1.0;
                    }
                }
            }
            if nf == 0.0 {
                continue;
            }
            let fg = fg.map(|v| v / nf);
            let bg = if nb > 0.0 {
                bg.map(|v| v / nb)
            } else {
                dmd_dot_color(spec.color, scene.background)
            };
            // Display-encoded dot colours: the contrast of the lit text
            // against the dots around it.
            let c = contrast(fg, bg);
            let e = worst.entry(text.clone()).or_insert((i64::MAX, f32::MAX));
            *e = (e.0.min(y1 - y0 + 1).min(ext.h), e.1.min(c));
        }
    }
    let dot = (VIEW_W / spec.width as f32).min(VIEW_H / spec.height as f32);
    for (text, (h, c)) in worst {
        out.lines.push(format!(
            "{name:13} {id:24} {text:22} glyph {h:3} dots ({:5.1}px) contrast {c:5.1}",
            h as f32 * dot
        ));
        if h < MIN_GLYPH_DOTS || (h as f32 * dot) < MIN_GLYPH_PX || c < MIN_CONTRAST {
            out.failures.push(format!(
                "{name} {id}: {text:?} glyph {h} dots contrast {c:.1}"
            ));
        }
    }
}

// ---------------------------------------------------------------------------
// Margins: glyph ink stays clear of its box and of the display edge.
// ---------------------------------------------------------------------------

/// Smallest gap between an LCD text's glyph ink and the edge of its backing
/// panel (or of the display when no panel lies under it), pixels on the
/// 1080p player's view ([`VIEW_W`] × [`VIEW_H`]; 18 px of a 1920 × 1080
/// canvas, about 2.6 px at 720p): two rows of the smallest legend (7 px
/// cell). The lamp labels seen touching their boxes at 720p measured 1.1
/// to 1.6 px.
const MIN_LCD_MARGIN_PX: f32 = 2.0;
/// Smallest gap between DMD glyph ink and the display edge or another
/// layer's lit edge ([`MIN_DMD_EDGE_LEVEL`]), dots: two unlit dots, so a
/// lit stroke never reads as joined to a rim, a frame or the panel edge.
const MIN_DMD_MARGIN_DOTS: i64 = 2;
/// Free dots a score layer's ink keeps inside the layer's box (the score
/// view is clipped to it; less than one and a glyph is cut).
const MIN_SCORE_BOX_DOTS: i64 = 1;
/// The drive level from which another layer's dot is an edge the DMD
/// margin is measured to (half of full drive): rims, frames, flags and other
/// text. Fainter dots (a graticule at a fifth of full drive, say) are
/// ground texture a text may sit close to.
const MIN_DMD_EDGE_LEVEL: u8 = 128;

/// The score states a scene is checked at for margins: the captures'
/// sample, the idle machine (`ball == 0` prints the credits only), the
/// longest single-player line (an eleven-character score, ball 9,
/// credits 9) and a four-player game on ball 9 (the longest
/// `PLAYER <p>  BALL <b>` line and four long scores).
pub(super) fn margin_states() -> Vec<ScoreState> {
    let sample = super::identity_tests::sample_state();
    vec![
        sample.clone(),
        ScoreState {
            ball: 0,
            credits: 0,
            ..sample.clone()
        },
        ScoreState {
            scores: [99_999_999, 0, 0, 0],
            ball: 9,
            credits: 9,
            ..sample.clone()
        },
        ScoreState {
            scores: [99_999_999; 4],
            players: 4,
            current_player: 3,
            ball: 9,
            credits: 9,
        },
    ]
}

/// The persist values a scene is checked at for margins: those of the
/// captures ([`persist_for`]) and the longest each key shows (ball 9,
/// points-like keys 99,999 per award and counters 99).
pub(super) fn margin_persists(scene: &Scene) -> Vec<PersistValues> {
    vec![persist_for(scene), persist_with(scene, 9, 99_999, 99)]
}

/// How far the clear ground around a run of ink reaches, in raster
/// pixels: the Chebyshev distance from the ink rectangle `ink` (inclusive
/// pixel bounds) to the nearest pixel outside it that differs from the
/// ground (`differs(x, y)`), or to the raster edge, at most `cap`.
fn clear_reach(
    (w, h): (usize, usize),
    ink: [i64; 4],
    cap: i64,
    differs: impl Fn(usize, usize) -> bool,
) -> i64 {
    let (w, h) = (w as i64, h as i64);
    let mut m = ink[0]
        .min(ink[1])
        .min(w - 1 - ink[2])
        .min(h - 1 - ink[3])
        .min(cap);
    for d in 1..=m {
        let (x0, y0, x1, y1) = (ink[0] - d, ink[1] - d, ink[2] + d, ink[3] + d);
        let ring = (x0..=x1)
            .flat_map(|x| [(x, y0), (x, y1)])
            .chain((y0 + 1..y1).flat_map(|y| [(x0, y), (x1, y)]));
        if ring
            .into_iter()
            .any(|(x, y)| differs(x as usize, y as usize))
        {
            m = d - 1;
            break;
        }
    }
    m
}

/// Canvas pixels per raster pixel of the LCD margin raster.
const MARGIN_SCALE: f32 = 2.0;

fn margin_lcd(name: &str, id: &str, spec: &LcdSpec, scene: &Scene, out: &mut Legibility) {
    let view = (VIEW_W / spec.width as f32).min(VIEW_H / spec.height as f32);
    let cap = (16.0 / view / MARGIN_SCALE).ceil() as i64;
    let scene = &art_as_rects(scene, ART);
    let mut worst: std::collections::BTreeMap<String, f32> = Default::default();
    for st in margin_states() {
        for persist in margin_persists(scene) {
            for t in margin_times(scene) {
                let list =
                    LcdDrawList::compose_with(spec, scene, t, &st, &ImageSet::new(), &persist);
                let mut r = lcd_canvas(&list, MARGIN_SCALE);
                for item in &list.items {
                    if let LcdItem::Text {
                        text,
                        origin,
                        cell,
                        color,
                    } = item
                    {
                        let plain = super::faces::plain_text(text);
                        let ink = glyph_cells(text, *origin, *cell)
                            .into_iter()
                            .reduce(|a, b| {
                                [
                                    a[0].min(b[0]),
                                    a[1].min(b[1]),
                                    a[2].max(b[2]),
                                    a[3].max(b[3]),
                                ]
                            });
                        if let (false, true, Some(ink)) =
                            (plain.trim().is_empty(), color[3] >= 26, ink)
                        {
                            let px = |v: f32| (v / MARGIN_SCALE).floor() as i64;
                            let ink = [px(ink[0]), px(ink[1]), px(ink[2]) - 1, px(ink[3]) - 1];
                            // The ground: what lies under the text's centre.
                            let at = |x: usize, y: usize| y * r.w + x;
                            let c = at(
                                ((ink[0] + ink[2]) / 2).clamp(0, r.w as i64 - 1) as usize,
                                ((ink[1] + ink[3]) / 2).clamp(0, r.h as i64 - 1) as usize,
                            );
                            let (ground, ground_art) = (r.rgb[c], r.art[c]);
                            let m = clear_reach((r.w, r.h), ink, cap, |x, y| {
                                let i = at(x, y);
                                r.art[i] != ground_art
                                    || (0..3).any(|k| (r.rgb[i][k] - ground[k]).abs() > 0.02)
                            });
                            let m = m as f32 * MARGIN_SCALE * view;
                            let e = worst.entry(plain).or_insert(f32::MAX);
                            *e = e.min(m);
                        }
                    }
                    draw_lcd_item(&mut r, item, MARGIN_SCALE);
                }
            }
        }
    }
    for (text, m) in worst {
        out.lines
            .push(format!("{name:13} {id:24} {text:22} margin {m:5.2}px"));
        if m < MIN_LCD_MARGIN_PX {
            out.failures.push(format!(
                "{name} {id}: {text:?} ink {m:.2}px from its box (minimum {MIN_LCD_MARGIN_PX}px)"
            ));
        }
    }
}

/// The settled moments a scene's margins are checked at: its shape
/// moments ([`SHAPE_TIMES`], within the scene's duration).
fn margin_times(scene: &Scene) -> impl Iterator<Item = u64> + '_ {
    SHAPE_TIMES.into_iter().map(move |t| {
        if scene.duration_ms > 0 {
            t.min(scene.duration_ms - 1)
        } else {
            t
        }
    })
}

/// Lit-dot rectangle `[x0, y0, x1, y1]` (inclusive) where `a` and `b`
/// differ.
fn dmd_ink(a: &DmdFrame, b: &DmdFrame) -> Option<[i64; 4]> {
    let mut r: Option<[i64; 4]> = None;
    for y in 0..a.height {
        for x in 0..a.width {
            if a.get(x, y) != b.get(x, y) {
                let (x, y) = (i64::from(x), i64::from(y));
                r = Some(r.map_or([x, y, x, y], |r| {
                    [r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)]
                }));
            }
        }
    }
    r
}

fn margin_dmd(name: &str, id: &str, spec: &DmdSpec, scene: &Scene, out: &mut Legibility) {
    let fonts = DisplayFonts::builtin();
    let images = ImageSet::new();
    let (w, h) = (i64::from(spec.width), i64::from(spec.height));
    let mut worst: std::collections::BTreeMap<String, i64> = Default::default();
    for (k, layer) in scene.layers.iter().enumerate() {
        // A moving layer may slide in from off the display.
        if layer.from.is_some() || !matches!(layer.kind, LayerKind::Text(_) | LayerKind::Score) {
            continue;
        }
        // The score layer's box in dots (as the DMD lays the score view out).
        let score_box = matches!(layer.kind, LayerKind::Score).then(|| {
            let (fw, fh) = (spec.width as f32, spec.height as f32);
            let edge = |v: f32| (v - 0.5).ceil() as i64;
            [
                edge((layer.x * fw).max(0.0)),
                edge((layer.y * fh).max(0.0)),
                edge(((layer.x + layer.w) * fw).min(fw)) - 1,
                edge(((layer.y + layer.h) * fh).min(fh)) - 1,
            ]
        });
        let mut without = scene.clone();
        without.layers.remove(k);
        // Edges are what stays put: a moving layer (a sweep, a slide) only
        // passes by.
        let mut fixed = without.clone();
        fixed.layers.retain(|l| l.from.is_none());
        for st in margin_states() {
            for persist in margin_persists(scene) {
                let label = match &layer.kind {
                    LayerKind::Text(t) => expand_text_with(t, &st, &persist),
                    _ => format!("score view ({} player)", st.player_count()),
                };
                if label.trim().is_empty() {
                    continue;
                }
                for t in margin_times(scene) {
                    match scene.presentation(layer, t) {
                        Some(state) if state.0.opacity >= 0.999 => {}
                        _ => continue,
                    }
                    let a = DmdFrame::compose_with(spec, scene, t, &st, &images, &fonts, &persist);
                    let b =
                        DmdFrame::compose_with(spec, &without, t, &st, &images, &fonts, &persist);
                    let Some(ink) = dmd_ink(&a, &b) else {
                        continue;
                    };
                    let b = DmdFrame::compose_with(spec, &fixed, t, &st, &images, &fonts, &persist);
                    // The ground: the other layers' dot under the ink's centre.
                    let ground = b.get(
                        ((ink[0] + ink[2]) / 2) as u32,
                        ((ink[1] + ink[3]) / 2) as u32,
                    );
                    let level = |c: [u8; 3]| c.into_iter().max().unwrap_or(0);
                    let mut m = clear_reach((w as usize, h as usize), ink, 16, |x, y| {
                        let c = b.get(x as u32, y as u32);
                        c != ground && level(c) >= MIN_DMD_EDGE_LEVEL
                    });
                    // The score view is clipped to its layer box: a dot of
                    // the box stays free on every side, else a glyph is cut.
                    if let Some(bx) = score_box {
                        let free = (ink[0] - bx[0])
                            .min(ink[1] - bx[1])
                            .min(bx[2] - ink[2])
                            .min(bx[3] - ink[3]);
                        if free < MIN_SCORE_BOX_DOTS {
                            m = m.min(free);
                        }
                    }
                    let e = worst.entry(label.clone()).or_insert(i64::MAX);
                    *e = (*e).min(m);
                }
            }
        }
    }
    for (text, m) in worst {
        out.lines
            .push(format!("{name:13} {id:24} {text:22} margin {m:3} dots"));
        if m < MIN_DMD_MARGIN_DOTS {
            out.failures.push(format!(
                "{name} {id}: {text:?} ink {m} dots from its box or the display edge (minimum \
                 {MIN_DMD_MARGIN_DOTS})"
            ));
        }
    }
}

pub(super) fn legibility() -> Legibility {
    let mut out = Legibility::default();
    for (name, scenes) in table_scenes() {
        let dir = THEMED.iter().find(|t| t.0 == name).unwrap().1;
        let config = display_of(dir);
        for (id, scene) in &scenes {
            match &config {
                ScoreDisplayConfig::Lcd(spec) => {
                    check_lcd(name, id, spec, scene, &mut out);
                    margin_lcd(name, id, spec, scene, &mut out);
                }
                ScoreDisplayConfig::Dmd(spec) => {
                    check_dmd(name, id, spec, scene, &mut out);
                    margin_dmd(name, id, spec, scene, &mut out);
                }
            }
        }
    }
    out
}

/// The Apex Circuit score view's two lines: `(stroke weight, mean drive)`
/// of the score (upper) and of the status line (lower), from the score
/// layer's own dots. The stroke weight is the share of lit dots with a lit
/// dot beside them in the row: 1 for strokes two dots wide, near 0.5 for
/// single-dot verticals with run-on bars.
fn apex_line_weights() -> [(f32, f32); 2] {
    let ScoreDisplayConfig::Dmd(spec) = display_of("apex_circuit") else {
        panic!("apex_circuit is a DMD table")
    };
    let src = std::fs::read_to_string(tables_root().join("apex_circuit/display/scene_score.toml"))
        .unwrap();
    let scene = Scene::from_toml_str(&src).unwrap();
    let k = scene
        .layers
        .iter()
        .position(|l| matches!(l.kind, LayerKind::Score))
        .unwrap();
    let mut without = scene.clone();
    without.layers.remove(k);
    let st = super::identity_tests::sample_state();
    let (fonts, images, persist) = (
        DisplayFonts::builtin(),
        ImageSet::new(),
        persist_for(&scene),
    );
    let a = DmdFrame::compose_with(&spec, &scene, 1_500, &st, &images, &fonts, &persist);
    let b = DmdFrame::compose_with(&spec, &without, 1_500, &st, &images, &fonts, &persist);
    let ink = |x: u32, y: u32| x < spec.width && a.get(x, y) != b.get(x, y);
    // The status line is bottom-aligned in the lower third of the box.
    let split = spec.height * 2 / 3;
    [0..split, split..spec.height].map(|rows| {
        let (mut lit, mut paired, mut drive) = (0u32, 0u32, 0f32);
        for y in rows.clone() {
            for x in 0..spec.width {
                if ink(x, y) {
                    lit += 1;
                    paired += u32::from((x > 0 && ink(x - 1, y)) || ink(x + 1, y));
                    drive += f32::from(a.get(x, y)[0]) / 255.0;
                }
            }
        }
        (paired as f32 / lit as f32, drive / lit as f32)
    })
}

/// Apex Circuit's status line is as bright as its score, as the score
/// view intends (it gives both lines full emphasis, `ScoreText::emphasis`
/// 1.0): both drive their dots fully, and the status line's strokes are as
/// heavy as the score's (stroke weight at least 90 % of the score's). With
/// the single-dot strokes it had, a lit dot rendered at about 2 px a dot
/// (a 720p window) lost half its light to the gaps beside it and the
/// status read dim.
#[test]
fn apex_status_line_is_as_bright_as_the_score() {
    let [score, status] = apex_line_weights();
    println!(
        "apex score stroke weight {:.3} drive {:.3}; status stroke weight {:.3} drive {:.3}",
        score.0, score.1, status.0, status.1
    );
    assert!((status.1 - score.1).abs() < 1e-3, "{score:?} {status:?}");
    assert!(status.0 >= 0.9 * score.0, "{score:?} {status:?}");
}

/// Every text a themed table's scenes print is tall enough, stroked thick
/// enough and contrasted enough on the 1080p player's view, and stays on
/// the display; and its glyph ink keeps a clear margin to its box and to
/// the display edge (at least [`MIN_LCD_MARGIN_PX`] on an LCD,
/// [`MIN_DMD_MARGIN_DOTS`] dots on a dot matrix) for the longest strings
/// the scene can show ([`margin_states`], [`margin_persists`]). On the
/// scene files before the margin rule, Solar Relay's, Penny Fair's and
/// Bell Garden's "GAME OVER" lamp labels sat 1.1, 1.3 and 1.6 px from
/// their boxes, Penny Fair's "BALL" 0.7 px, and Apex Circuit's status line
/// one dot from the display's bottom edge (its game-over score under its
/// match line).
#[test]
fn themed_display_text_is_legible() {
    let l = legibility();
    let report = l.lines.join("\n");
    if let Some(out) = std::env::var_os("PIN_LOOK_OUT") {
        std::fs::create_dir_all(&out).unwrap();
        std::fs::write(Path::new(&out).join("legibility.txt"), &report).unwrap();
    }
    println!("{report}");
    assert!(l.failures.is_empty(), "{:#?}", l.failures);
}

// ---------------------------------------------------------------------------
// Optional image output (masks and a face specimen) for a person to look at.
// ---------------------------------------------------------------------------

fn write_png(path: &Path, w: usize, h: usize, rgb: &[[f32; 3]]) {
    let data: Vec<u8> = rgb
        .iter()
        .flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8))
        .collect();
    let png =
        pin_assetgen::art::encode_png(w as u32, h as u32, pin_assetgen::art::ColorType::Rgb, &data)
            .unwrap();
    std::fs::write(path, png).unwrap();
}

#[test]
fn write_look_images_when_asked() {
    let Some(out) = std::env::var_os("PIN_LOOK_OUT") else {
        return;
    };
    let out = Path::new(&out);
    std::fs::create_dir_all(out).unwrap();
    // Face specimen: every face's capitals, digits and punctuation.
    let lines = [
        "ABCDEFGHIJKLMNOPQRSTUVWXYZ",
        "0123456789 ,.+-!?/:'",
        "Night Run 1,234,560",
    ];
    let px = 6.0f32;
    let mut rows = Vec::new();
    for face in Face::ALL {
        for line in lines {
            rows.push((face, line));
        }
    }
    let (w, h) = (1100usize, rows.len() * 64 + 16);
    let mut list = LcdDrawList {
        width: w as u32,
        height: h as u32,
        background: [16, 16, 20],
        items: Vec::new(),
    };
    for (i, (face, line)) in rows.iter().enumerate() {
        list.items.push(LcdItem::Text {
            text: super::faces::styled_text(*face, line),
            origin: [8.0, 8.0 + i as f32 * 64.0],
            cell: px * 8.0,
            color: [255, 240, 200, 255],
        });
    }
    let r = raster_lcd(&list, 1.0);
    write_png(&out.join("face_specimen.png"), r.w, r.h, &r.rgb);
    // Per table: the score and attract rasters and their masks.
    for (name, scenes) in table_scenes() {
        let dir = THEMED.iter().find(|t| t.0 == name).unwrap().1;
        let config = display_of(dir);
        for id in ["scene_score", "scene_attract"] {
            let scene = &scenes.iter().find(|(s, _)| s == id).unwrap().1;
            let r = raster(&config, scene, 1_500);
            write_png(
                &out.join(format!("{name}_{id}_raster.png")),
                r.w,
                r.h,
                &r.rgb,
            );
            let (d, g) = scene_masks(&config, scene);
            let m: Vec<[f32; 3]> = d
                .iter()
                .zip(&g)
                .map(|(a, b)| [f32::from(u8::from(*a)), f32::from(u8::from(*b)), 0.0])
                .collect();
            write_png(&out.join(format!("{name}_{id}_mask.png")), GW, GH, &m);
        }
    }
}

/// With `PIN_LOOK_CAPTURE=<dir>` and `PIN_LOOK_MEDIA=<bundles>` (a folder
/// of built table bundles holding the generated clips), renders every
/// themed table's scenes through the GPU display renderers, 1.5 s in, as
/// `<dir>/<table>/display_<scene>.png` (DMD 1024 × 256, LCD 1920 × 1080).
#[cfg(feature = "gpu-tests")]
#[test]
fn capture_display_scenes_when_asked() {
    let (Some(out), Some(media)) = (
        std::env::var_os("PIN_LOOK_CAPTURE"),
        std::env::var_os("PIN_LOOK_MEDIA"),
    ) else {
        return;
    };
    let Some(ctx) = crate::gpu::shared_context_for_tests("capture_display_scenes_when_asked")
    else {
        return;
    };
    for &(name, dir) in &THEMED {
        let dir = tables_root().join(dir);
        let table = pin_core::TableManifest::from_toml_str(
            &std::fs::read_to_string(dir.join("table.toml")).unwrap(),
        )
        .unwrap();
        let config = ScoreDisplayConfig::from_manifest(&{
            let own = dir.join("backglass.toml");
            let path = if own.exists() {
                own
            } else {
                tables_root().join("generations/common/backglass.toml")
            };
            let m: BackglassManifest =
                toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
            m.score_display
        })
        .unwrap();
        let mut lib = SceneLibrary::load(&table.scenes, |f| {
            std::fs::read(dir.join(f)).map_err(|e| e.to_string())
        })
        .unwrap();
        let bundle = Path::new(&media).join(name);
        let mut warnings = Vec::new();
        lib.load_videos(
            |f, _| std::fs::read(bundle.join(f)).map_err(|e| e.to_string()),
            &mut warnings,
        );
        assert!(warnings.is_empty(), "{name}: {warnings:?}");
        let target = Path::new(&out).join(name);
        std::fs::create_dir_all(&target).unwrap();
        for (i, def) in table.scenes.iter().enumerate() {
            let mut model = ScoreDisplayModel::new(config, lib.clone());
            if let Some(p) = &table.persist {
                model.set_persist_names(p.keys.iter().cloned());
                if let Some(b) = p.keys.iter().position(|k| k == "ball") {
                    model.persist_mut().set(b as u16, 1);
                }
            }
            *model.scores_mut() = super::identity_tests::sample_state();
            let mut q = pin_core::HostCommandQueue::default();
            if def.id != SCORE_SCENE {
                q.show_scene(pin_core::SceneId(i as u16)).unwrap();
            }
            model.apply_commands(&q, 1_000);
            let img = match (model.compose(2_500), config) {
                (DisplayContent::Dmd(f), ScoreDisplayConfig::Dmd(spec)) => {
                    render_dmd_to_image(ctx, spec, &f, 1024, 256).unwrap()
                }
                (DisplayContent::Lcd(l), ScoreDisplayConfig::Lcd(spec)) => {
                    render_lcd_to_image(ctx, spec, &l, &*model.images_mut(), 1920, 1080).unwrap()
                }
                _ => unreachable!(),
            };
            let rgb: Vec<[f32; 3]> = img
                .pixels
                .chunks(4)
                .map(|p| [p[0], p[1], p[2]].map(|v| f32::from(v) / 255.0))
                .collect();
            write_png(
                &target.join(format!("display_{}.png", def.id)),
                img.width as usize,
                img.height as usize,
                &rgb,
            );
        }
    }
}
