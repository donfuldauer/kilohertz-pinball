//! Independent GPU spec tests for #564 (KP-259): score lamps, segment display
//! technologies and customisable score devices (`gpu-tests`, lavapipe in CI;
//! skips without an adapter unless `PIN_REQUIRE_GPU=1`).
//!
//! Order (R12): analytic pixel assertions first, then a regression snapshot
//! (stored in `tests/fixtures/kp259/` only after the analytic checks of the
//! same test pass; tolerance as `displays_gpu.rs`: mean |delta| <= 3/255 and
//! <= 2 % of channels off by more than 16/255; `PIN_UPDATE_SNAPSHOTS=1`
//! rewrites them). Every image asserted on is written to
//! `$CARGO_TARGET_TMPDIR/kp259_images/` for the verifier's visual checklist.
//!
//! Pixel selection never depends on implementation geometry (contract G):
//! segment pixels are found by differencing two renders (a cell showing 8 vs
//! 0 differs at the middle segment), customisation regions by differencing a
//! default render against one with a single field changed, and the layer box
//! by rendering a `rect` layer of the same box and measuring it.
//!
//! Pixel identity (backward compatibility): `pixel_identity_with_base_commit`
//! compares renders of pre-existing scenes with `fixtures/kp259/baseline/`,
//! captured on the base commit 751280e with `PIN_UPDATE_BASELINE=1` and
//! `KP259_BASELINE_OUT=<dir>` (this file copied into a detached worktree of the
//! base commit). In normal runs it compares and never writes. The comparison is
//! exact on llvmpipe (where the baselines were captured) and toleranced on other
//! rasterisers (max channel diff <= 8 and mean |delta| <= 0.25/255), because
//! Metal and WARP round the unchanged default shader path by 1-5 code values.
#![cfg(feature = "gpu-tests")]

use pin_core::SceneId;
use pin_render::displays::*;
use pin_render::gpu::{GpuContext, context_for_tests};
use std::sync::OnceLock;

// ---------------------------------------------------------------------------------------
// Harness
// ---------------------------------------------------------------------------------------

/// One device per test process, shared by every test (as displays_gpu.rs).
fn ctx(name: &str) -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests(name)).as_ref()
}

fn out_dir() -> std::path::PathBuf {
    let d = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("kp259_images");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_png(path: &std::path::Path, img: &RgbaImage) {
    image::save_buffer(
        path,
        &img.pixels,
        img.width,
        img.height,
        image::ColorType::Rgba8,
    )
    .unwrap();
}

fn save(name: &str, img: &RgbaImage) {
    write_png(&out_dir().join(format!("{name}.png")), img);
}

/// Regression snapshot (second, after the analytic checks of the caller).
fn snapshot(name: &str, img: &RgbaImage) {
    save(name, img);
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/kp259")
        .join(format!("{name}.png"));
    if std::env::var("PIN_UPDATE_SNAPSHOTS").is_ok_and(|v| v.trim() == "1") {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        write_png(&path, img);
        return;
    }
    let want = image::open(&path)
        .unwrap_or_else(|e| {
            panic!(
                "[{name}] missing snapshot {} ({e}); run with PIN_UPDATE_SNAPSHOTS=1 after the analytic checks pass",
                path.display()
            )
        })
        .to_rgba8();
    assert_eq!((want.width(), want.height()), (img.width, img.height));
    let (mut sum, mut big) = (0u64, 0usize);
    for (a, b) in want.as_raw().iter().zip(&img.pixels) {
        let d = a.abs_diff(*b);
        sum += u64::from(d);
        big += usize::from(d > 16);
    }
    let n = img.pixels.len();
    let mean = sum as f64 / n as f64;
    assert!(
        mean <= 3.0 && big as f64 <= 0.02 * n as f64,
        "[{name}] snapshot differs: mean {mean:.2}, {big} channels > 16"
    );
}

/// Render size of the analytic tests (the LCD canvas is 1920 x 1080).
const W: u32 = 960;
const H: u32 = 540;

fn spec() -> LcdSpec {
    LcdSpec::new(1920, 1080).unwrap()
}

fn scene_src(layers: &str) -> String {
    format!("schema_version = 1\nbackground = \"#000000\"\n{layers}")
}

fn model_for(full_scene: &str) -> ScoreDisplayModel {
    let scene = Scene::from_toml_str(full_scene)
        .unwrap_or_else(|e| panic!("scene loads: {e:?}\n{full_scene}"));
    let mut lib = SceneLibrary::new();
    lib.insert(SceneId(0), SCORE_SCENE, scene);
    ScoreDisplayModel::new(ScoreDisplayConfig::Lcd(spec()), lib)
}

fn draw(ctx: &GpuContext, m: &ScoreDisplayModel, t: u64, w: u32, h: u32) -> RgbaImage {
    let DisplayContent::Lcd(list) = m.compose(t) else {
        panic!("expected LCD content")
    };
    render_lcd_to_image(ctx, spec(), &list, &ImageSet::new(), w, h).unwrap()
}

/// Renders `layers` at W x H with `score` set long before `t` (at rest).
fn render(ctx: &GpuContext, layers: &str, score: i64) -> RgbaImage {
    let mut m = model_for(&scene_src(layers));
    m.set_score_at(0, score, 0);
    draw(ctx, &m, 10_000, W, H)
}

type Rgb = [f32; 3];

fn hex(c: &str) -> Rgb {
    let v = u32::from_str_radix(c.trim_start_matches('#'), 16).unwrap();
    [
        ((v >> 16) & 255) as f32,
        ((v >> 8) & 255) as f32,
        (v & 255) as f32,
    ]
}

fn luma(c: Rgb) -> f32 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

fn dist(a: Rgb, b: Rgb) -> f32 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

fn max_ch_diff(a: Rgb, b: Rgb) -> f32 {
    (0..3).map(|i| (a[i] - b[i]).abs()).fold(0.0, f32::max)
}

/// Pixel indices whose RGB differs between `a` and `b` by more than `thr` in a channel.
fn changed(a: &RgbaImage, b: &RgbaImage, thr: u8) -> Vec<usize> {
    assert_eq!((a.width, a.height), (b.width, b.height));
    (0..(a.width * a.height) as usize)
        .filter(|&i| (0..3).any(|c| a.pixels[i * 4 + c].abs_diff(b.pixels[i * 4 + c]) > thr))
        .collect()
}

/// The "strong" part of a change mask: pixels whose change is at least half the
/// largest change of that field (anti-aliased blends of two parts change by at
/// most about half for each part, so strong masks of different parts are disjoint).
fn strong(a: &RgbaImage, b: &RgbaImage) -> Vec<usize> {
    let d = |i: usize| {
        (0..3)
            .map(|c| u32::from(a.pixels[i * 4 + c].abs_diff(b.pixels[i * 4 + c])))
            .sum::<u32>()
    };
    let n = (a.width * a.height) as usize;
    let max = (0..n).map(d).max().unwrap_or(0);
    (0..n).filter(|&i| max > 0 && 2 * d(i) >= max).collect()
}

fn mean_rgb(img: &RgbaImage, idx: &[usize]) -> Rgb {
    let mut s = [0.0f64; 3];
    for &i in idx {
        for (c, v) in s.iter_mut().enumerate() {
            *v += f64::from(img.pixels[i * 4 + c]);
        }
    }
    let n = idx.len().max(1) as f64;
    [(s[0] / n) as f32, (s[1] / n) as f32, (s[2] / n) as f32]
}

fn overlap(a: &[usize], b: &[usize]) -> usize {
    let set: std::collections::BTreeSet<usize> = a.iter().copied().collect();
    b.iter().filter(|i| set.contains(i)).count()
}

/// Asserts two change masks are disjoint up to 2 % of the smaller one.
#[track_caller]
fn assert_disjoint(what: &str, a: &[usize], b: &[usize]) {
    let o = overlap(a, b);
    let small = a.len().min(b.len());
    assert!(
        o as f64 <= 0.02 * small as f64,
        "{what}: change masks overlap in {o} px (sizes {} and {})",
        a.len(),
        b.len()
    );
}

/// The pixel box `[x0, y0, x1, y1]` (x1, y1 exclusive) of a layer box, measured by
/// rendering a white `rect` layer of the same box.
fn measure_box(ctx: &GpuContext, bx: &str) -> [f32; 4] {
    let img = render(
        ctx,
        &format!("[[layers]]\nkind = \"rect\"\n{bx}\ncolor = \"#ffffff\"\n"),
        0,
    );
    let (mut x0, mut y0, mut x1, mut y1) = (u32::MAX, u32::MAX, 0, 0);
    for y in 0..img.height {
        for x in 0..img.width {
            if img.pixel(x, y)[0] > 127 {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x + 1);
                y1 = y1.max(y + 1);
            }
        }
    }
    assert!(x0 < x1 && y0 < y1, "rect layer drew nothing");
    [x0 as f32, y0 as f32, x1 as f32, y1 as f32]
}

/// Pixel indices whose centre lies at `lo..=hi` px from `(cx, cy)`.
fn annulus(img: &RgbaImage, cx: f32, cy: f32, lo: f32, hi: f32) -> Vec<usize> {
    let mut v = Vec::new();
    let (x_lo, x_hi) = (
        (cx - hi - 1.0).max(0.0) as u32,
        ((cx + hi + 1.0) as u32).min(img.width - 1),
    );
    let (y_lo, y_hi) = (
        (cy - hi - 1.0).max(0.0) as u32,
        ((cy + hi + 1.0) as u32).min(img.height - 1),
    );
    for y in y_lo..=y_hi {
        for x in x_lo..=x_hi {
            let d = ((x as f32 + 0.5 - cx).powi(2) + (y as f32 + 0.5 - cy).powi(2)).sqrt();
            if d >= lo && d <= hi {
                v.push((y * img.width + x) as usize);
            }
        }
    }
    v
}

fn at(img: &RgbaImage, i: usize) -> Rgb {
    [
        f32::from(img.pixels[i * 4]),
        f32::from(img.pixels[i * 4 + 1]),
        f32::from(img.pixels[i * 4 + 2]),
    ]
}

// ---------------------------------------------------------------------------------------
// 2a. Score lamps (contract C, pixel part)
// ---------------------------------------------------------------------------------------

const LAMP_BOX: &str = "x = 0.05\ny = 0.05\nw = 0.9\nh = 0.9";
const LIT_DEFAULT: Rgb = [255.0, 214.0, 120.0];
const UNLIT_DEFAULT: &str = "#3a2c18";
const PRINT_DEFAULT: &str = "#101010";

/// The 6-decade grid: lamp (m, k) at x (m - 0.5) / 9, y (5 - k + 0.5) / 6.
fn grid_lamps() -> (String, Vec<(u64, u32, f32, f32)>) {
    let mut v = Vec::new();
    let mut src = Vec::new();
    for k in 0..6u32 {
        for m in 1..=9u64 {
            let (x, y) = ((m as f32 - 0.5) / 9.0, (5.0 - k as f32 + 0.5) / 6.0);
            src.push(format!(
                "{{ x = {x:?}, y = {y:?}, value = {} }}",
                m * 10u64.pow(k)
            ));
            v.push((m, k, x, y));
        }
    }
    (format!("lamps = [{}]", src.join(", ")), v)
}

fn lamps_layer(lamps: &str, extra: &str) -> String {
    format!("[[layers]]\nkind = \"score_lamps\"\n{LAMP_BOX}\n{extra}\n{lamps}\n")
}

/// C: a known score lights exactly the right lamps (flat lit / unlit colour at
/// 0.80..0.95 r), the label sits inside 0.75 r in the print colour, lit lamps
/// glow 1.1..1.6 r with glow > 0 and never beyond 2 r; unlit lamps and glow 0
/// never glow. Then the snapshot.
#[test]
fn lamps_light_exactly_the_score() {
    let Some(ctx) = ctx("lamps_light_exactly_the_score") else {
        return;
    };
    let b = measure_box(ctx, LAMP_BOX);
    let (bw, bh) = (b[2] - b[0], b[3] - b[1]);
    let r = 0.04 * bh;
    assert!(r > 12.0, "lamp radius {r} px too small to sample");
    let (lamps, grid) = grid_lamps();
    let score = 407_350u64;
    let lit_of = |m: u64, k: u32| (score / 10u64.pow(k)) % 10 == m;
    let unlit = hex(UNLIT_DEFAULT);
    let print = hex(PRINT_DEFAULT);
    let mut images = Vec::new();
    for glow in ["", "glow = 0.5", "glow = 0.0"] {
        let img = render(ctx, &lamps_layer(&lamps, glow), score as i64);
        save(
            &format!(
                "lamps_407350_{}",
                if glow.is_empty() {
                    "default"
                } else {
                    &glow[7..]
                }
            ),
            &img,
        );
        let glows = glow != "glow = 0.0";
        let centres: Vec<(f32, f32)> = grid
            .iter()
            .map(|&(_, _, x, y)| (b[0] + x * bw, b[1] + y * bh))
            .collect();
        let mut n_lit = 0;
        for (&(m, k, _, _), &(cx, cy)) in grid.iter().zip(&centres) {
            let lit = lit_of(m, k);
            n_lit += usize::from(lit);
            let want = if lit { LIT_DEFAULT } else { unlit };
            let tag = format!(
                "[{glow}] lamp {m}x10^{k} ({})",
                if lit { "lit" } else { "unlit" }
            );
            // Flat colour ring.
            let ring = annulus(&img, cx, cy, 0.80 * r + 0.5, 0.95 * r - 0.5);
            assert!(ring.len() > 20, "{tag}: ring has {} px", ring.len());
            for &i in &ring {
                assert!(
                    max_ch_diff(at(&img, i), want) <= 6.0,
                    "{tag}: ring pixel {:?} not {want:?}",
                    at(&img, i)
                );
            }
            // Label: inside 0.75 r, differs from the fill and leans to the print colour.
            let inner = annulus(&img, cx, cy, 0.0, 0.75 * r);
            let ink: Vec<usize> = inner
                .iter()
                .copied()
                .filter(|&i| max_ch_diff(at(&img, i), want) > 24.0)
                .collect();
            assert!(ink.len() >= 3, "{tag}: no printed label ({} px)", ink.len());
            assert!(
                dist(mean_rgb(&img, &ink), print) < dist(want, print),
                "{tag}: label ink {:?} does not lean to {print:?}",
                mean_rgb(&img, &ink)
            );
            // Glow ring 1.1..1.6 r against the black background.
            let halo = annulus(&img, cx, cy, 1.1 * r, 1.6 * r);
            for &i in &halo {
                let p = at(&img, i);
                if lit && glows {
                    assert!(
                        p.iter().sum::<f32>() > 0.0,
                        "{tag}: halo pixel at {:.1} r not brighter than the background",
                        {
                            let (x, y) = (
                                (i as u32 % img.width) as f32 + 0.5,
                                (i as u32 / img.width) as f32 + 0.5,
                            );
                            ((x - cx).powi(2) + (y - cy).powi(2)).sqrt() / r
                        }
                    );
                } else {
                    assert_eq!(p, [0.0; 3], "{tag}: halo pixel must equal the background");
                }
            }
        }
        assert_eq!(n_lit, 4, "407350 lights 4 lamps of the 1-9 grid");
        // Nothing beyond 2 r of any lamp (+1 px anti-aliasing).
        for y in 0..img.height {
            for x in 0..img.width {
                let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
                if centres
                    .iter()
                    .all(|&(cx, cy)| ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() > 2.0 * r + 1.0)
                {
                    assert_eq!(
                        &img.pixel(x, y)[..3],
                        &[0, 0, 0],
                        "[{glow}] pixel ({x},{y}) beyond 2 r of every lamp is not background"
                    );
                }
            }
        }
        images.push(img);
    }
    // Default glow is 0.5: identical to the explicit value.
    assert_eq!(images[0].pixels, images[1].pixels, "default glow is 0.5");
    snapshot("lamps_407350", &images[0]);
}

/// C / customisation: each lamp field changes only its own region (diff against
/// the default render), and different fields' changes are disjoint.
#[test]
fn lamp_fields_change_only_their_region() {
    let Some(ctx) = ctx("lamp_fields_change_only_their_region") else {
        return;
    };
    let b = measure_box(ctx, LAMP_BOX);
    let (bw, bh) = (b[2] - b[0], b[3] - b[1]);
    let r = 0.1 * bh;
    // Lamp A (value 1, lit by score 1) and lamp B (value 2, unlit).
    let a = (b[0] + 0.25 * bw, b[1] + 0.5 * bh);
    let bb = (b[0] + 0.75 * bw, b[1] + 0.5 * bh);
    let layer = |layer_extra: &str, a_extra: &str| {
        let a_radius = if a_extra.contains("radius") {
            ""
        } else {
            ", radius = 0.1"
        };
        lamps_layer(
            &format!(
                "lamps = [{{ x = 0.25, y = 0.5, value = 1{a_radius}{a_extra} }}, {{ x = 0.75, y = 0.5, value = 2, radius = 0.1 }}]"
            ),
            layer_extra,
        )
    };
    let base = render(ctx, &layer("", ""), 1);
    save("lamp_fields_default", &base);
    let inside = |idx: &[usize], discs: &[((f32, f32), f32, f32)]| {
        idx.iter().all(|&i| {
            let (x, y) = ((i as u32 % W) as f32 + 0.5, (i as u32 / W) as f32 + 0.5);
            discs.iter().any(|&((cx, cy), lo, hi)| {
                let d = ((x - cx).powi(2) + (y - cy).powi(2)).sqrt();
                d >= lo && d <= hi
            })
        })
    };
    let run = |name: &str, layer_extra: &str, a_extra: &str| {
        let img = render(ctx, &layer(layer_extra, a_extra), 1);
        save(&format!("lamp_fields_{name}"), &img);
        let m = changed(&base, &img, 0);
        assert!(!m.is_empty(), "{name}: changes nothing");
        (img, m)
    };
    let (c_img, color) = run("color", "color = \"#20a0ff\"", "");
    assert!(
        inside(&color, &[(a, 0.0, 2.0 * r + 1.0)]),
        "color: only lamp A (lit) and its glow"
    );
    let ring = annulus(&c_img, a.0, a.1, 0.82 * r, 0.93 * r);
    assert!(max_ch_diff(mean_rgb(&c_img, &ring), hex("#20a0ff")) <= 6.0);
    let (u_img, unlit) = run("unlit_color", "unlit_color = \"#a02060\"", "");
    assert!(
        inside(&unlit, &[(bb, 0.0, r + 1.5)]),
        "unlit_color: only lamp B's disc"
    );
    let ring = annulus(&u_img, bb.0, bb.1, 0.82 * r, 0.93 * r);
    assert!(max_ch_diff(mean_rgb(&u_img, &ring), hex("#a02060")) <= 6.0);
    let (p_img, print) = run("print_color", "print_color = \"#e040ff\"", "");
    assert!(
        inside(
            &print,
            &[(a, 0.0, 0.75 * r + 1.0), (bb, 0.0, 0.75 * r + 1.0)]
        ),
        "print_color: only the labels"
    );
    assert!(
        dist(mean_rgb(&p_img, &print), hex("#e040ff"))
            < dist(mean_rgb(&base, &print), hex("#e040ff")),
        "print_color moves the label toward the chosen colour"
    );
    let (_, radius) = run("radius", "", ", radius = 0.15");
    let r2 = 0.15 * bh;
    assert!(
        inside(&radius, &[(a, 0.0, 2.0 * r2 + 1.0)]),
        "radius: only lamp A"
    );
    assert!(
        radius.iter().any(|&i| {
            let (x, y) = ((i as u32 % W) as f32 + 0.5, (i as u32 / W) as f32 + 0.5);
            let d = ((x - a.0).powi(2) + (y - a.1).powi(2)).sqrt();
            d > r + 1.0 && d < r2 - 1.0
        }),
        "radius grows the disc"
    );
    let (_, label) = run("label", "", ", label = \"X\"");
    assert!(
        inside(&label, &[(a, 0.0, 0.75 * r + 1.0)]),
        "label: only lamp A's label"
    );
    let (_, glow) = run("glow", "glow = 0.0", "");
    assert!(
        inside(&glow, &[(a, 0.95 * r - 1.0, 2.0 * r + 1.0)]),
        "glow: only lamp A's halo"
    );
    assert_disjoint("color / unlit_color", &color, &unlit);
    assert_disjoint("glow / print_color", &glow, &print);
    assert_disjoint("glow / label", &glow, &label);
    assert_disjoint("glow / unlit_color", &glow, &unlit);
    assert_disjoint("label / unlit_color", &label, &unlit);
}

// ---------------------------------------------------------------------------------------
// 2b. Segment technologies (contract B)
// ---------------------------------------------------------------------------------------

const TECHS: [(&str, &str, f32); 4] = [
    ("led_red", "#ff270e", 0.065),
    ("plasma_orange", "#ff9a27", 0.065),
    ("vfd_blue_green", "#5fffd7", 0.12),
    ("vfd_green", "#7dff5a", 0.12),
];

const SEG_BOX: &str = "x = 0.35\ny = 0.1\nw = 0.3\nh = 0.8";

fn seg_layer(kind: &str, extra: &str) -> String {
    format!("[[layers]]\nkind = \"{kind}\"\n{SEG_BOX}\ndigits = 1\n{extra}\n")
}

fn text_layer(kind: &str, text: &str, extra: &str) -> String {
    format!("[[layers]]\nkind = \"{kind}\"\n{SEG_BOX}\ndigits = 1\ntext = \"{text}\"\n{extra}\n")
}

/// A lit and an unlit segment pixel found by differencing (contract G): among
/// the pixels where `on` and `off` differ, the one with the largest lit-minus-
/// unlit luminance whose lit colour is not clipped (no channel at 255, so the
/// channel ratios are the segment colour's, not a saturated hot core).
fn seg_pixel(on: &RgbaImage, off: &RgbaImage) -> usize {
    let d: Vec<usize> = changed(on, off, 8)
        .into_iter()
        .filter(|&i| at(on, i).iter().all(|&c| c < 255.0))
        .collect();
    assert!(!d.is_empty(), "the two renders do not differ (unclipped)");
    let gain = |i: usize| luma(at(on, i)) - luma(at(off, i));
    *d.iter()
        .max_by(|&&i, &&j| gain(i).total_cmp(&gain(j)).then(j.cmp(&i)))
        .unwrap()
}

fn hue_class_ok(tech: &str, p: Rgb) -> bool {
    let [r, g, b] = p;
    match tech {
        "led_red" => r > 2.0 * g && r > 2.0 * b,
        "plasma_orange" => r > g && g > b && g >= 0.35 * r && g <= 0.85 * r && b < 0.5 * g,
        "vfd_blue_green" => g > r && b > r && g >= b,
        "vfd_green" => g > r && g > b,
        _ => false,
    }
}

/// Chromaticity (colour / max channel) close to the preset's.
fn chroma_close(p: Rgb, want: Rgb) -> bool {
    let n = |c: Rgb| {
        let m = c[0].max(c[1]).max(c[2]).max(1.0);
        [c[0] / m, c[1] / m, c[2] / m]
    };
    let (a, b) = (n(p), n(want));
    (0..3).all(|i| (a[i] - b[i]).abs() <= 0.15)
}

/// B: each technology's lit and unlit colours match its preset (lit hue class
/// and chromaticity, lit > 4x unlit, unlit ghosting ordering vfd > led/plasma >
/// 0.0, ghosting 0.0 no brighter than the glass), on seven-segment digits and an
/// alphanumeric letter. Then the snapshots.
#[test]
fn technologies_match_their_presets() {
    let Some(ctx) = ctx("technologies_match_their_presets") else {
        return;
    };
    let mut ratios = Vec::new();
    for (tech, lit_hex, _ghost) in TECHS {
        let want = hex(lit_hex);
        for kind in ["seven_segment", "alphanumeric"] {
            let t = format!("technology = \"{tech}\"");
            let t0 = format!("{t}\nglow = 0.0");
            let img8 = render(ctx, &seg_layer(kind, &t0), 8);
            let img0 = render(ctx, &seg_layer(kind, &t0), 0);
            let img1 = render(ctx, &seg_layer(kind, &t0), 1);
            save(&format!("tech_{tech}_{kind}_8_glow0"), &img8);
            save(&format!("tech_{tech}_{kind}_0_glow0"), &img0);
            // Middle segment: lit in 8, unlit in 0. Other segments: 8 vs 1.
            for (what, on, off) in [("middle", &img8, &img0), ("outer", &img8, &img1)] {
                let p = seg_pixel(on, off);
                let (lit, unlit) = (at(on, p), at(off, p));
                let tag = format!("{tech} {kind} {what}: lit {lit:?} unlit {unlit:?}");
                assert!(hue_class_ok(tech, lit), "{tag}: lit hue class");
                assert!(
                    chroma_close(lit, want),
                    "{tag}: lit chromaticity vs {want:?}"
                );
                assert!(luma(lit) > 4.0 * luma(unlit), "{tag}: lit > 4x unlit");
                // Ghosting 0.0: the unlit segment is no brighter than the glass.
                let g0 = format!("{t0}\nghosting = 0.0");
                let off0 = render(
                    ctx,
                    &seg_layer(kind, &g0),
                    if what == "middle" { 0 } else { 1 },
                );
                let g5 = format!("{t0}\nghosting = 0.5");
                let off5 = render(
                    ctx,
                    &seg_layer(kind, &g5),
                    if what == "middle" { 0 } else { 1 },
                );
                // Glass: pixels no segment state or ghosting level touches.
                let touched: std::collections::BTreeSet<usize> = changed(&off0, &off5, 0)
                    .into_iter()
                    .chain(changed(&img8, &img0, 0))
                    .chain(changed(&img8, &img1, 0))
                    .collect();
                let (px, py) = ((p as u32 % W) as i64, (p as u32 / W) as i64);
                let glass = (0..(W * H) as usize)
                    .filter(|i| !touched.contains(i))
                    .min_by_key(|&i| {
                        let (x, y) = ((i as u32 % W) as i64, (i as u32 / W) as i64);
                        (x - px).pow(2) + (y - py).pow(2)
                    })
                    .unwrap();
                assert!(
                    luma(at(&off0, p)) <= luma(at(&off0, glass)) + 1.0,
                    "{tag}: ghosting 0 unlit {:?} brighter than the glass {:?}",
                    at(&off0, p),
                    at(&off0, glass)
                );
                assert!(
                    luma(at(&off5, p)) > luma(at(&off0, p)),
                    "{tag}: ghosting raises the unlit segment"
                );
                // The ghosting level of the preset, with the glass removed: the
                // unlit segment over the ghosting-0 render, relative to lit.
                if what == "middle" {
                    let g = luma(at(&off0, p));
                    ratios.push((tech, kind, (luma(unlit) - g) / (luma(lit) - g)));
                }
            }
        }
        // Alphanumeric letter: "A" vs "H" differ at the top segment.
        let t0 = format!("technology = \"{tech}\"\nglow = 0.0");
        let a = render(ctx, &text_layer("alphanumeric", "A", &t0), 0);
        let h = render(ctx, &text_layer("alphanumeric", "H", &t0), 0);
        save(&format!("tech_{tech}_alnum_A"), &a);
        let p = seg_pixel(&a, &h);
        assert!(
            hue_class_ok(tech, at(&a, p)),
            "{tech} letter A: {:?}",
            at(&a, p)
        );
        assert!(
            luma(at(&a, p)) > 4.0 * luma(at(&h, p)),
            "{tech} letter A lit > 4x unlit"
        );
    }
    // Unlit-segment brightness ordering: vfd (0.12) > led / plasma (0.065).
    for kind in ["seven_segment", "alphanumeric"] {
        let ratio = |t: &str| {
            ratios
                .iter()
                .find(|(tt, k, _)| *tt == t && *k == kind)
                .unwrap()
                .2
        };
        for vfd in ["vfd_blue_green", "vfd_green"] {
            for led in ["led_red", "plasma_orange"] {
                assert!(
                    ratio(vfd) > 1.2 * ratio(led),
                    "{kind}: ghosting {vfd} {} not above {led} {}",
                    ratio(vfd),
                    ratio(led)
                );
            }
        }
        for t in ["led_red", "plasma_orange"] {
            assert!(
                ratio(t) > 0.02,
                "{kind} {t}: unlit segments ghost ({})",
                ratio(t)
            );
        }
    }
    // Snapshots, after the analytic checks: every technology, both kinds.
    for (tech, _, _) in TECHS {
        let mut layers = String::new();
        for (i, kind) in ["seven_segment", "alphanumeric"].iter().enumerate() {
            layers.push_str(&format!(
                "[[layers]]\nkind = \"{kind}\"\nx = 0.05\ny = {}\nw = 0.9\nh = 0.4\ndigits = 6\ntechnology = \"{tech}\"\n",
                0.05 + 0.5 * i as f32
            ));
        }
        let img = render(ctx, &layers, 801_234);
        snapshot(&format!("tech_{tech}"), &img);
    }
}

/// B: glow 0.0 vs 1.0 changes only the halo outside the bars' cores; the lit
/// segment centre keeps its colour class.
#[test]
fn glow_changes_only_the_halo() {
    let Some(ctx) = ctx("glow_changes_only_the_halo") else {
        return;
    };
    for (tech, _, _) in TECHS {
        for kind in ["seven_segment", "alphanumeric"] {
            let t = format!("technology = \"{tech}\"");
            let g0 = render(ctx, &seg_layer(kind, &format!("{t}\nglow = 0.0")), 8);
            let g1 = render(ctx, &seg_layer(kind, &format!("{t}\nglow = 1.0")), 8);
            let zero = render(ctx, &seg_layer(kind, &format!("{t}\nglow = 0.0")), 0);
            save(&format!("glow_{tech}_{kind}_1"), &g1);
            let p = seg_pixel(&g0, &zero);
            let tag = format!("{tech} {kind}");
            assert!(
                hue_class_ok(tech, at(&g1, p)),
                "{tag}: core class with glow 1.0 ({:?} at glow 0.0, {:?} at glow 1.0)",
                at(&g0, p),
                at(&g1, p)
            );
            assert!(
                max_ch_diff(at(&g0, p), at(&g1, p)) <= 3.0,
                "{tag}: the bar core changes with glow ({:?} -> {:?})",
                at(&g0, p),
                at(&g1, p)
            );
            let halo = changed(&g0, &g1, 0);
            assert!(!halo.is_empty(), "{tag}: glow 1.0 draws no halo");
            // The halo brightens: the changed pixels are brighter with glow 1.0.
            assert!(
                luma(mean_rgb(&g1, &halo)) > luma(mean_rgb(&g0, &halo)),
                "{tag}: halo is not brighter"
            );
            // Changed pixels include pixels dark in the glow-0 render (outside the bars).
            assert!(
                halo.iter()
                    .any(|&i| luma(at(&g0, i)) < 0.1 * luma(at(&g0, p))),
                "{tag}: the halo lies outside the bars"
            );
        }
    }
}

/// B: the exact pixel equalities of the presets (same renderer, same device).
#[test]
fn preset_pixel_equalities() {
    let Some(ctx) = ctx("preset_pixel_equalities") else {
        return;
    };
    let dev = |kind: &str, extra: &str| {
        format!(
            "[[layers]]\nkind = \"{kind}\"\nx = 0.05\ny = 0.2\nw = 0.9\nh = 0.6\ndigits = 6\n{extra}\n"
        )
    };
    let eq = |what: &str, a: &str, b: &str| {
        for score in [801i64, 407_350, 0] {
            let ia = render(ctx, a, score);
            let ib = render(ctx, b, score);
            let d = changed(&ia, &ib, 0);
            assert!(
                d.is_empty(),
                "{what} (score {score}): {} px differ",
                d.len()
            );
            assert!(ia.pixels.iter().any(|&v| v > 0), "{what}: drew something");
        }
    };
    eq(
        "default seven_segment == led_red",
        &dev("seven_segment", ""),
        &dev("seven_segment", "technology = \"led_red\""),
    );
    eq(
        "default alphanumeric == plasma_orange",
        &dev("alphanumeric", ""),
        &dev("alphanumeric", "technology = \"plasma_orange\""),
    );
    for kind in ["seven_segment", "alphanumeric"] {
        eq(
            &format!("{kind}: plasma_orange + #ff270e == led_red"),
            &dev(kind, "technology = \"plasma_orange\"\ncolor = \"#ff270e\""),
            &dev(kind, "technology = \"led_red\""),
        );
        eq(
            &format!("{kind}: vfd_green + #5fffd7 == vfd_blue_green"),
            &dev(kind, "technology = \"vfd_green\"\ncolor = \"#5fffd7\""),
            &dev(kind, "technology = \"vfd_blue_green\""),
        );
        // Explicit ghosting / glow override the preset.
        eq(
            &format!("{kind}: led_red + vfd colour, ghosting, glow == vfd_blue_green"),
            &dev(
                kind,
                "technology = \"led_red\"\ncolor = \"#5fffd7\"\nghosting = 0.12\nglow = 0.55",
            ),
            &dev(kind, "technology = \"vfd_blue_green\""),
        );
        eq(
            &format!("{kind}: vfd_green + led colour, ghosting, glow == led_red"),
            &dev(
                kind,
                "technology = \"vfd_green\"\ncolor = \"#ff270e\"\nghosting = 0.065\nglow = 0.35",
            ),
            &dev(kind, "technology = \"led_red\""),
        );
        // And an explicit override differs from the preset value.
        let a = render(ctx, &dev(kind, "technology = \"vfd_blue_green\""), 801);
        let b = render(
            ctx,
            &dev(kind, "technology = \"vfd_blue_green\"\nghosting = 0.3"),
            801,
        );
        assert!(
            !changed(&a, &b, 0).is_empty(),
            "{kind}: ghosting 0.3 overrides the preset"
        );
        let c = render(
            ctx,
            &dev(kind, "technology = \"vfd_blue_green\"\nglow = 0.0"),
            801,
        );
        assert!(
            !changed(&a, &c, 0).is_empty(),
            "{kind}: glow 0.0 overrides the preset"
        );
    }
}

// ---------------------------------------------------------------------------------------
// 2c. Customisation changes only what it names
// ---------------------------------------------------------------------------------------

/// Two devices of `kind`: the first gets `extra`, the second stays default.
fn pair(kind: &str, extra: &str) -> String {
    format!(
        "[[layers]]\nkind = \"{kind}\"\nx = 0.05\ny = 0.05\nw = 0.9\nh = 0.4\ndigits = 3\n{extra}\n\
         [[layers]]\nkind = \"{kind}\"\nx = 0.05\ny = 0.55\nw = 0.9\nh = 0.4\ndigits = 3\n"
    )
}

struct FieldChange {
    name: &'static str,
    all: Vec<usize>,
    strong: Vec<usize>,
}

/// Renders `kind` default vs `field = value` (on the first device only) and checks:
/// the change is non-empty, inside the first device's box, moves the changed
/// pixels toward `target` (when given).
fn field_change(
    ctx: &GpuContext,
    kind: &str,
    name: &'static str,
    kv: &str,
    target: Option<Rgb>,
) -> FieldChange {
    let first_box = measure_box(ctx, "x = 0.05\ny = 0.05\nw = 0.9\nh = 0.4");
    let base = render(ctx, &pair(kind, ""), 407);
    let img = render(ctx, &pair(kind, kv), 407);
    save(&format!("custom_{kind}_default"), &base);
    save(&format!("custom_{kind}_{name}"), &img);
    let all = changed(&base, &img, 0);
    assert!(!all.is_empty(), "{kind} {name}: changes nothing");
    for &i in &all {
        let (x, y) = ((i as u32 % W) as f32 + 0.5, (i as u32 / W) as f32 + 0.5);
        assert!(
            x >= first_box[0] - 2.0
                && x <= first_box[2] + 2.0
                && y >= first_box[1] - 2.0
                && y <= first_box[3] + 2.0,
            "{kind} {name}: pixel ({x},{y}) outside the customised device changed"
        );
    }
    if let Some(t) = target {
        let (before, after) = (mean_rgb(&base, &all), mean_rgb(&img, &all));
        assert!(
            dist(after, t) < dist(before, t),
            "{kind} {name}: changed pixels {before:?} -> {after:?} do not move toward {t:?}"
        );
    }
    let strong = strong(&base, &img);
    FieldChange { name, all, strong }
}

fn pairwise_disjoint(kind: &str, fields: &[&FieldChange]) {
    for (i, a) in fields.iter().enumerate() {
        for b in &fields[i + 1..] {
            assert_disjoint(
                &format!("{kind}: {} / {}", a.name, b.name),
                &a.strong,
                &b.strong,
            );
        }
    }
}

/// Customisation: tally face / print / pointer colours and values per division.
#[test]
fn tally_fields_change_only_what_they_name() {
    let Some(ctx) = ctx("tally_fields_change_only_what_they_name") else {
        return;
    };
    let face = field_change(
        ctx,
        "tally",
        "face_color",
        "face_color = \"#2040ff\"",
        Some(hex("#2040ff")),
    );
    let print = field_change(
        ctx,
        "tally",
        "print_color",
        "print_color = \"#ff3030\"",
        Some(hex("#ff3030")),
    );
    let pointer = field_change(
        ctx,
        "tally",
        "pointer_color",
        "pointer_color = \"#30ff30\"",
        Some(hex("#30ff30")),
    );
    let vpd = field_change(
        ctx,
        "tally",
        "values_per_division_2",
        "values_per_division = 2",
        None,
    );
    let vpd5 = field_change(
        ctx,
        "tally",
        "values_per_division_5",
        "values_per_division = 5",
        None,
    );
    pairwise_disjoint("tally", &[&face, &print, &pointer]);
    pairwise_disjoint("tally", &[&vpd, &pointer]);
    pairwise_disjoint("tally", &[&vpd5, &pointer]);
    // face_color equal to `color` is no change; `face_color` wins over `color`.
    let a = render(ctx, &pair("tally", "color = \"#c0a080\""), 407);
    let b = render(
        ctx,
        &pair("tally", "color = \"#c0a080\"\nface_color = \"#c0a080\""),
        407,
    );
    assert!(
        changed(&a, &b, 0).is_empty(),
        "face_color defaults to color"
    );
    // With face_color set, the face keeps it whatever `color` says: over the
    // pixels a `color` change repaints, the render with face_color stays with
    // the face_color render, not the `color` one.
    let magenta = render(ctx, &pair("tally", "color = \"#ff00ff\""), 407);
    let c = render(
        ctx,
        &pair("tally", "color = \"#ff00ff\"\nface_color = \"#c0a080\""),
        407,
    );
    let f = changed(&a, &magenta, 0);
    assert!(!f.is_empty());
    let (mc, ma, mm) = (mean_rgb(&c, &f), mean_rgb(&a, &f), mean_rgb(&magenta, &f));
    assert!(
        dist(mc, ma) < dist(mc, mm),
        "face_color wins over color: {mc:?} vs {ma:?} / {mm:?}"
    );
    // Snapshot after the analytic checks: a customised tally.
    let img = render(
        ctx,
        &pair(
            "tally",
            "face_color = \"#f0e8d0\"\nprint_color = \"#202020\"\npointer_color = \"#d02020\"\nvalues_per_division = 5",
        ),
        407,
    );
    snapshot("tally_customised", &img);
}

/// Customisation: reels face / number / bezel colours, number font and
/// advance_ms (no pixel effect at rest).
#[test]
fn reels_fields_change_only_what_they_name() {
    let Some(ctx) = ctx("reels_fields_change_only_what_they_name") else {
        return;
    };
    let face = field_change(
        ctx,
        "reels",
        "face_color",
        "face_color = \"#2050ff\"",
        Some(hex("#2050ff")),
    );
    let number = field_change(
        ctx,
        "reels",
        "number_color",
        "number_color = \"#ff2020\"",
        Some(hex("#ff2020")),
    );
    let bezel = field_change(
        ctx,
        "reels",
        "bezel_color",
        "bezel_color = \"#20c040\"",
        Some(hex("#20c040")),
    );
    let font = field_change(ctx, "reels", "number_font", "number_font = \"8x16\"", None);
    pairwise_disjoint("reels", &[&face, &number, &bezel]);
    // The font changes only the reel faces' numbers (inside the face / number regions).
    let region: std::collections::BTreeSet<usize> =
        face.all.iter().chain(&number.all).copied().collect();
    let outside = font.all.iter().filter(|i| !region.contains(i)).count();
    assert!(
        outside as f64 <= 0.02 * font.all.len() as f64,
        "number_font changes {outside} px outside the reel faces"
    );
    assert_disjoint(
        "reels: number_font / bezel_color",
        &font.strong,
        &bezel.strong,
    );
    // 5x7 is the default font.
    let a = render(ctx, &pair("reels", ""), 407);
    let b = render(ctx, &pair("reels", "number_font = \"5x7\""), 407);
    assert!(
        changed(&a, &b, 0).is_empty(),
        "5x7 is the default number font"
    );
    // advance_ms has no pixel effect at rest.
    for v in [40, 145, 1000] {
        let c = render(ctx, &pair("reels", &format!("advance_ms = {v}")), 407);
        assert!(
            changed(&a, &c, 0).is_empty(),
            "advance_ms {v} changes the reels at rest"
        );
    }
    // Snapshot after the analytic checks: customised reels.
    let img = render(
        ctx,
        &pair(
            "reels",
            "face_color = \"#f4f4f4\"\nnumber_color = \"#101010\"\nbezel_color = \"#806040\"\nnumber_font = \"8x16\"",
        ),
        407,
    );
    snapshot("reels_customised", &img);
}

/// Customisation: a segment device's custom `color` changes only the lit colour
/// (toward the chosen colour), inside its own device.
#[test]
fn segment_color_changes_only_the_lit_colour() {
    let Some(ctx) = ctx("segment_color_changes_only_the_lit_colour") else {
        return;
    };
    for kind in ["seven_segment", "alphanumeric"] {
        let c = field_change(
            ctx,
            kind,
            "color",
            "color = \"#20ff40\"",
            Some(hex("#20ff40")),
        );
        assert!(!c.strong.is_empty());
        let t = field_change(
            ctx,
            kind,
            "technology",
            "technology = \"vfd_blue_green\"",
            Some(hex("#5fffd7")),
        );
        assert!(!t.all.is_empty());
    }
}

// ---------------------------------------------------------------------------------------
// 2d. Pixel identity with the base commit (backward compatibility)
// ---------------------------------------------------------------------------------------

const BASE_W: u32 = 640;
const BASE_H: u32 = 360;

struct BaseCase {
    name: String,
    scene: String,
    /// (score before, score after, ms after the change at which to compose).
    score: (i64, i64, u64),
}

fn baseline_cases() -> Vec<BaseCase> {
    let mut v = Vec::new();
    let kinds = ["tally", "reels", "seven_segment", "alphanumeric"];
    for kind in kinds {
        for (sname, score) in [("0", 0i64), ("9", 9), ("407350", 407_350), ("neg", -5)] {
            let mut layers = String::new();
            for (i, digits) in [1u32, 6, 24].iter().enumerate() {
                layers.push_str(&format!(
                    "[[layers]]\nkind = \"{kind}\"\nx = 0.02\ny = {}\nw = 0.96\nh = 0.2\ndigits = {digits}\n",
                    0.02 + 0.245 * i as f32
                ));
            }
            layers.push_str(&format!(
                "[[layers]]\nkind = \"{kind}\"\nx = 0.3\ny = 0.76\nw = 0.4\nh = 0.2\ndigits = 2\ntext = \"{{persist:ball}}\"\n"
            ));
            v.push(BaseCase {
                name: format!("{kind}_{sname}"),
                scene: scene_src(&layers),
                score: (score, score, 5000),
            });
        }
    }
    v.push(BaseCase {
        name: "alphanumeric_message".into(),
        scene: scene_src(
            "[[layers]]\nkind = \"alphanumeric\"\nx = 0.02\ny = 0.3\nw = 0.96\nh = 0.4\ndigits = 9\ntext = \"HELLO 123\"\n",
        ),
        score: (0, 0, 0),
    });
    v.push(BaseCase {
        name: "mid_advance".into(),
        scene: scene_src(
            "[[layers]]\nkind = \"reels\"\nx = 0.02\ny = 0.02\nw = 0.96\nh = 0.46\ndigits = 6\n\
             [[layers]]\nkind = \"tally\"\nx = 0.02\ny = 0.52\nw = 0.96\nh = 0.46\ndigits = 6\n",
        ),
        score: (99_999, 100_000, 60),
    });
    v.push(BaseCase {
        name: "dmd_era_text_rect".into(),
        scene: scene_src(
            "[[layers]]\nkind = \"rect\"\nx = 0.1\ny = 0.1\nw = 0.8\nh = 0.8\ncolor = \"#203050\"\n\
             [[layers]]\nkind = \"text\"\ntext = \"SCORE {score}\"\nx = 0.5\ny = 0.5\nsize = 0.12\ncolor = \"#ffcc40\"\n",
        ),
        score: (0, 1_234_560, 5000),
    });
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/generations");
    for table in ["bell_garden", "solar_relay"] {
        let scene =
            std::fs::read_to_string(root.join(table).join("display/scene_score.toml")).unwrap();
        v.push(BaseCase {
            name: format!("table_{table}"),
            scene,
            score: (0, 4_070, 5000),
        });
    }
    v
}

fn render_case(ctx: &GpuContext, c: &BaseCase) -> RgbaImage {
    let mut m = model_for(&c.scene);
    m.set_persist_names(["ball"]);
    m.persist_mut().set(0, 3);
    let (before, after, age) = c.score;
    m.set_score_at(0, before, 0);
    m.set_score_at(0, after, 10_000);
    draw(ctx, &m, 10_000 + age, BASE_W, BASE_H)
}

/// Largest per-channel difference accepted on a non-llvmpipe adapter. Observed
/// rasteriser rounding on Metal and WARP is 1-5 code values; 8 leaves headroom
/// yet still rejects a real colour change of a few percent (> 8/255).
const NON_REFERENCE_MAX_DIFF: u8 = 8;

/// Largest mean |delta| per channel (RGBA bytes, in code values) accepted on a
/// non-llvmpipe adapter. Observed noise is at most 4.6 % of pixels at 1-5 codes
/// (worst case bound about 0.1), so 0.25 leaves headroom.
const NON_REFERENCE_MEAN_DIFF: f64 = 0.25;

/// Backward compatible: every pre-existing device configuration and the existing
/// instrument tables' score scenes render byte-identically to the base commit on
/// llvmpipe (the reference rasteriser) and identically up to rasteriser rounding
/// (see the constants above) on other adapters.
#[test]
fn pixel_identity_with_base_commit() {
    let Some(ctx) = ctx("pixel_identity_with_base_commit") else {
        return;
    };
    let update = std::env::var("PIN_UPDATE_BASELINE").is_ok_and(|v| v.trim() == "1");
    let dir = if update {
        std::path::PathBuf::from(
            std::env::var("KP259_BASELINE_OUT")
                .expect("PIN_UPDATE_BASELINE=1 needs KP259_BASELINE_OUT"),
        )
    } else {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/kp259/baseline")
    };
    let cases = baseline_cases();
    assert!(cases.len() >= 20);
    let info = ctx.adapter_info();
    // Baselines were captured on llvmpipe: exact there, toleranced elsewhere.
    let exact = info.name.to_lowercase().contains("llvmpipe");
    let mut failures = Vec::new();
    for c in &cases {
        let img = render_case(ctx, c);
        assert!(
            img.pixels.chunks(4).any(|p| p[..3] != [0, 0, 0]),
            "{}: blank",
            c.name
        );
        let path = dir.join(format!("{}.png", c.name));
        if update {
            std::fs::create_dir_all(&dir).unwrap();
            write_png(&path, &img);
            continue;
        }
        save(&format!("identity_{}", c.name), &img);
        let want = image::open(&path)
            .unwrap_or_else(|e| panic!("missing baseline {} ({e})", path.display()))
            .to_rgba8();
        assert_eq!((want.width(), want.height()), (img.width, img.height));
        let max = want
            .as_raw()
            .iter()
            .zip(&img.pixels)
            .map(|(a, b)| a.abs_diff(*b))
            .max()
            .unwrap_or(0);
        let n = want
            .as_raw()
            .chunks(4)
            .zip(img.pixels.chunks(4))
            .filter(|(a, b)| a != b)
            .count();
        let sum: u64 = want
            .as_raw()
            .iter()
            .zip(&img.pixels)
            .map(|(a, b)| u64::from(a.abs_diff(*b)))
            .sum();
        let mean = sum as f64 / img.pixels.len().max(1) as f64;
        let ok = if exact {
            max == 0
        } else {
            max <= NON_REFERENCE_MAX_DIFF && mean <= NON_REFERENCE_MEAN_DIFF
        };
        if !ok {
            failures.push(format!(
                "{}: {n} px differ, max channel diff {max}, mean |delta| {mean:.4}/255",
                c.name
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "not pixel-identical to the base commit on adapter '{}' ({:?}, {}):\n{}",
        info.name,
        info.backend,
        if exact {
            "exact".to_string()
        } else {
            format!(
                "tolerance: max diff <= {NON_REFERENCE_MAX_DIFF}, mean <= {NON_REFERENCE_MEAN_DIFF}"
            )
        },
        failures.join("\n")
    );
}

/// Pixel identity needs a deterministic renderer: two renders of the same case
/// in one process are byte-identical.
#[test]
fn renders_are_deterministic() {
    let Some(ctx) = ctx("renders_are_deterministic") else {
        return;
    };
    for c in baseline_cases().iter().step_by(5) {
        let a = render_case(ctx, c);
        let b = render_case(ctx, c);
        assert_eq!(
            a.pixels, b.pixels,
            "{} renders differ between two runs",
            c.name
        );
    }
}
