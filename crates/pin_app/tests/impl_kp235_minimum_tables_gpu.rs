//! #532 KP-235 shipped-tables image-quality run (deliverable 3, item 9):
//! for every shipped table (the grey box, Apex Circuit, Sky Deck, Feature
//! Lab and the five generation tables, the set the Gate A3 screenshots
//! enumerate) in the Standard camera at 1920×1080 with one ball in play, a
//! [`TableRenderer`] for [`RenderQuality::Minimum`] and one for
//! [`RenderQuality::High`] render the same snapshot, tick and camera; the
//! Minimum frame must score at least 0.90 luma SSIM against the High frame,
//! and neither the ball silhouette nor the first lane guide may show a
//! stair-step wider than 2 output pixels.
//!
//! Metrics: `pin_render/tests/kp235_quality` (Rec. 601 luma of the 8-bit
//! sRGB bytes; SSIM with an 11×11 Gaussian window, σ 1.5; the stair-step
//! width against the High frame's crossing track). Order (R12): the metric
//! modules' own analytic tests run in pin_render first; here the analytic
//! assertions come before the images, which are written afterwards to
//! `<repo>/target/235_images/` (never committed): `<table>_minimum.png`,
//! `<table>_high.png` and `<table>_diff.png` (absolute difference, ×4).
//!
//! The ball rests (zero velocity) where a short deterministic replay
//! leaves it, so motion blur of the High preset does not smear its
//! silhouette. The lane guide is the first open wall of the table's
//! `layout.toml` (file order) whose middle part projects into the frame
//! and crosses at least 8 scan lines of the High frame.
//!
//! The frame-time proxies (median wall time of a full 1080p frame,
//! readback included, on this adapter; shaded scene pixels) are printed
//! for the record and never asserted (R6).
#![cfg(feature = "gpu-tests")]

#[path = "../../pin_render/tests/kp235_quality/mod.rs"]
mod kp235_quality;

use kp235_quality::{Luma, Region, Scan, ball_regions, ssim, stair_step};
use pin_app::orchestrator::{
    CameraPreset, CameraRig, MachineFrame, TableRenderOptions, TableRenderer, TableVisuals,
    load_checked, validate_table,
};
use pin_assetgen::{TableMeta, generate_kit_for_layout_hd};
use pin_core::schema::table::TableManifest;
use pin_core::{CabinetInput, FrameStateSnapshot, InputEvent, SimStep, TICK_NS};
use pin_render::displays::RgbaImage;
use pin_render::gpu::{GpuContext, context_for_tests, wgpu};
use pin_render::pbr::PbrCamera;
use pin_render::pbr::math::transform_point;
use pin_render::post::RenderQuality;
use pin_sim::SimConfig;
use pin_tablegen::layout::parse_layout;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const W: u32 = 1920;
const H: u32 = 1080;
/// SSIM floor against the High frame.
const MIN_SSIM: f64 = 0.90;
/// Widest stair-step allowed (output pixels).
const MAX_STAIR_STEP: usize = 2;
/// A guide region must give at least this many High crossings.
const MIN_GUIDE_LINES: usize = 8;
/// Ball radius (m).
const BALL_R: f32 = 0.0135;

/// The generation tables (`tables/generations/<name>`).
const GENERATIONS: [&str; 5] = [
    "penny_fair",
    "bell_garden",
    "solar_relay",
    "night_post",
    "deep_current",
];

/// Every shipped table, in the screenshot harness's order.
const TABLES: [&str; 9] = [
    "greybox",
    "apex_circuit",
    "sky_deck",
    "feature_lab",
    "penny_fair",
    "bell_garden",
    "solar_relay",
    "night_post",
    "deep_current",
];

fn gpu() -> &'static GpuContext {
    static GPU: OnceLock<Option<GpuContext>> = OnceLock::new();
    GPU.get_or_init(|| context_for_tests("impl_kp235_minimum_tables_gpu"))
        .as_ref()
        .expect("impl_kp235_minimum_tables_gpu needs a GPU adapter (lavapipe)")
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// `tables/<name>` or `tables/generations/<name>`.
fn source(name: &str) -> PathBuf {
    if GENERATIONS.contains(&name) {
        repo().join("tables/generations").join(name)
    } else {
        repo().join("tables").join(name)
    }
}

/// Runs `f` on a thread with a 16 MiB stack.
fn on_big_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::Builder::new()
        .stack_size(16 << 20)
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
}

fn copy(from: &Path, to: &Path) {
    std::fs::copy(from, to).unwrap_or_else(|e| panic!("copy {}: {e}", from.display()));
}

/// Builds the bundle of `name` into `out` as its `build.sh` does (in
/// process): Feature Lab through `pin_tablegen::backbox::build_from_hd`; the
/// others generate the playfield from `layout.toml` and `table.toml` (plus
/// `geometry.toml` for a generation table), copy the rules, display scenes
/// and the side files (a generation table falls back to
/// `generations/common`), and add the placeholder kit.
fn build_bundle(name: &str, out: &Path) {
    let src = source(name);
    let _ = std::fs::remove_dir_all(out);
    std::fs::create_dir_all(out).unwrap();
    if name == "feature_lab" {
        pin_tablegen::backbox::build_from_hd(&src, out)
            .unwrap_or_else(|e| panic!("feature_lab build: {e}"));
        return;
    }
    let common = repo().join("tables/generations/common");
    let layout_text = std::fs::read_to_string(src.join("layout.toml")).expect("layout.toml");
    let mut table_text = std::fs::read_to_string(src.join("table.toml")).expect("table.toml");
    if src.join("geometry.toml").is_file() {
        table_text.push('\n');
        table_text += &std::fs::read_to_string(src.join("geometry.toml")).unwrap();
    }
    let layout = parse_layout(&layout_text).expect("layout.toml parses");
    let base = TableManifest::from_toml_str(&table_text).expect("table.toml parses");
    let generated = pin_tablegen::layout::generate_from_dir(&layout, &base, &src, true)
        .unwrap_or_else(|e| panic!("pin_tablegen {name}: {e}"));
    pin_tablegen::write_bundle(&generated, out).expect("write bundle");
    std::fs::create_dir_all(out.join("display")).unwrap();
    let mut scenes: Vec<PathBuf> = std::fs::read_dir(src.join("display"))
        .expect("display/")
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    scenes.sort();
    for p in scenes {
        copy(&p, &out.join("display").join(p.file_name().unwrap()));
    }
    for f in [
        "cabinet.toml",
        "glass.toml",
        "backglass.toml",
        "layout.toml",
        "motors.toml",
        "action.toml",
    ] {
        if src.join(f).is_file() {
            copy(&src.join(f), &out.join(f));
        } else if GENERATIONS.contains(&name) && common.join(f).is_file() {
            copy(&common.join(f), &out.join(f));
        }
    }
    if src.join("rules.lua").is_file() {
        copy(&src.join("rules.lua"), &out.join("rules.lua"));
        if src.join("rules.wasm").is_file() {
            copy(&src.join("rules.wasm"), &out.join("rules.wasm"));
        }
    } else {
        let game = std::fs::read_to_string(src.join("game.lua")).expect("game.lua");
        let rules = std::fs::read_to_string(common.join("rules.lua")).expect("common rules");
        std::fs::write(out.join("rules.lua"), game + &rules).unwrap();
        copy(
            &repo().join("tables/generations/rules.wasm"),
            &out.join("rules.wasm"),
        );
    }
    let theme = base.effective_theme();
    let meta = TableMeta {
        title: theme.title.clone(),
        palette: theme.palette.clone(),
        seed: 0,
    };
    generate_kit_for_layout_hd(&meta, &layout, &base, out).expect("placeholder kit");
}

/// The bundle folder of `name`: `$KP235_BUNDLES/<name>` when that variable
/// is set (bundles made by the tables' `build.sh`), otherwise built in
/// process under the target directory.
fn bundle(name: &str) -> PathBuf {
    if let Some(dir) = std::env::var_os("KP235_BUNDLES") {
        return PathBuf::from(dir).join(name);
    }
    let out = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("kp235_bundles_{}", std::process::id()))
        .join(name);
    let (n, o) = (name.to_owned(), out.clone());
    on_big_stack(move || build_bundle(&n, &o));
    out
}

/// One ball in play: the deterministic replay of the screenshot harness
/// (launch on the generation tables, a placed ball on the others), the
/// ball then put at rest where it is. Returns the snapshot and the live
/// ball's index in it (captive balls are drawn too).
fn one_ball(path: &Path, name: &str) -> (FrameStateSnapshot, usize) {
    let checked = validate_table(path).unwrap_or_else(|e| panic!("{name}: {e}"));
    let launch = GENERATIONS.contains(&name);
    let dive = name == "deep_current";
    let mut sim = load_checked(
        &checked,
        SimConfig {
            seed: if launch { 1 } else { 79 },
            ..Default::default()
        },
    )
    .unwrap();
    let end_tick = if dive {
        1217
    } else if launch {
        1650
    } else {
        let [x, y] = if name == "sky_deck" {
            [0.300, 0.735]
        } else {
            [0.257, 0.715]
        };
        sim.spawn_ball("standard_steel", [x, y, BALL_R], [0., 0.45, 0.])
            .unwrap();
        16
    };
    let mut snap = *sim.snapshot();
    for tick in 1..=end_tick {
        let edge = [
            (1, CabinetInput::Start),
            (500, CabinetInput::Launch),
            (650, CabinetInput::Action),
        ]
        .into_iter()
        .find_map(|(at, key)| {
            (launch && (key != CabinetInput::Action || dive) && (tick == at || tick == at + 65))
                .then(|| InputEvent::button((tick - 1) * TICK_NS, key, tick == at))
        });
        sim.step_1ms(tick, edge.as_slice(), &mut snap);
    }
    assert_eq!(sim.balls_in_play(), 1, "{name}: one ball in play");
    let position = sim.ball(sim.ball_handles()[0]).unwrap().position_m;
    let live = snap
        .balls()
        .iter()
        .position(|b| b.position_m == position)
        .expect("live ball published");
    snap.balls[live].velocity_m_s = [0.0; 3];
    (snap, live)
}

/// Pixel coordinates (continuous) of table point `p` (m).
fn project(r: &TableRenderer, cam: &PbrCamera, p: [f32; 3]) -> Option<(f64, f64)> {
    let q = transform_point(&r.room_from_table(), p);
    let m = cam.view_proj();
    let c: [f32; 4] =
        core::array::from_fn(|k| m[0][k] * q[0] + m[1][k] * q[1] + m[2][k] * q[2] + m[3][k]);
    (c[3] > 1e-6).then(|| {
        (
            f64::from(c[0] / c[3] * 0.5 + 0.5) * f64::from(W),
            f64::from(0.5 - c[1] / c[3] * 0.5) * f64::from(H),
        )
    })
}

/// Centre and radius (px) of the ball's silhouette: the projected centre and
/// the largest projected offset of eight points one radius from it in the
/// plane facing the camera (approximately).
fn ball_circle(r: &TableRenderer, cam: &PbrCamera, c: [f32; 3]) -> Option<((f64, f64), f64)> {
    let centre = project(r, cam, c)?;
    let mut radius: f64 = 0.0;
    for k in 0..8 {
        let a = k as f32 * std::f32::consts::FRAC_PI_4;
        for p in [
            [c[0] + BALL_R * a.cos(), c[1] + BALL_R * a.sin(), c[2]],
            [c[0] + BALL_R * a.cos(), c[1], c[2] + BALL_R * a.sin()],
            [c[0], c[1] + BALL_R * a.cos(), c[2] + BALL_R * a.sin()],
        ] {
            let q = project(r, cam, p)?;
            radius = radius.max((q.0 - centre.0).hypot(q.1 - centre.1));
        }
    }
    Some((centre, radius))
}

/// The lane-guide region: the first open wall segment of `layout.toml`
/// whose middle 60 % (base to top) lies in the frame and gives at least
/// [`MIN_GUIDE_LINES`] High crossings.
fn guide_region(
    src: &Path,
    r: &TableRenderer,
    cam: &PbrCamera,
    high: &Luma,
) -> Option<(String, Region, Scan)> {
    let layout = parse_layout(&std::fs::read_to_string(src.join("layout.toml")).ok()?).ok()?;
    let top = layout.playfield.wall_height * 1e-3;
    for (i, wall) in layout.walls.iter().enumerate() {
        if wall.closed {
            continue;
        }
        for (s, seg) in wall.points.windows(2).enumerate() {
            let at = |t: f32, z: f32| {
                let p = [
                    (seg[0][0] + (seg[1][0] - seg[0][0]) * t) * 1e-3,
                    (seg[0][1] + (seg[1][1] - seg[0][1]) * t) * 1e-3,
                    z,
                ];
                project(r, cam, p)
            };
            let pts: Option<Vec<(f64, f64)>> = [(0.2, 0.0), (0.8, 0.0), (0.2, top), (0.8, top)]
                .into_iter()
                .map(|(t, z)| at(t, z))
                .collect();
            let Some(pts) = pts else { continue };
            let inside = pts.iter().all(|p| {
                p.0 >= 8.0 && p.1 >= 8.0 && p.0 < f64::from(W) - 8.0 && p.1 < f64::from(H) - 8.0
            });
            if !inside {
                continue;
            }
            let (dx, dy) = (pts[1].0 - pts[0].0, pts[1].1 - pts[0].1);
            if dx.hypot(dy) < 24.0 {
                continue;
            }
            let x0 = pts.iter().map(|p| p.0).fold(f64::MAX, f64::min);
            let x1 = pts.iter().map(|p| p.0).fold(f64::MIN, f64::max);
            let y0 = pts.iter().map(|p| p.1).fold(f64::MAX, f64::min);
            let y1 = pts.iter().map(|p| p.1).fold(f64::MIN, f64::max);
            let Some(region) = Region::around((x0, y0, x1, y1), W as usize, H as usize) else {
                continue;
            };
            let scan = Scan::across(dx, dy);
            let st = stair_step(high, high, region, scan);
            if st.lines >= MIN_GUIDE_LINES {
                return Some((format!("guide walls[{i}] segment {s}"), region, scan));
            }
        }
    }
    None
}

fn luma(img: &RgbaImage) -> Luma {
    let px: Vec<[u8; 4]> = img
        .pixels
        .chunks_exact(4)
        .map(|p| [p[0], p[1], p[2], p[3]])
        .collect();
    Luma::from_rgba(img.width as usize, img.height as usize, &px)
}

fn out_dir() -> PathBuf {
    let d = repo().join("target/235_images");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn save(img: &RgbaImage, name: &str) {
    let p = out_dir().join(format!("{name}.png"));
    image::save_buffer(
        &p,
        &img.pixels,
        img.width,
        img.height,
        image::ExtendedColorType::Rgba8,
    )
    .unwrap();
    eprintln!("wrote {}", p.display());
}

fn diff(a: &RgbaImage, b: &RgbaImage) -> RgbaImage {
    let pixels = a
        .pixels
        .chunks_exact(4)
        .zip(b.pixels.chunks_exact(4))
        .flat_map(|(p, q)| {
            let d = |k: usize| (p[k].abs_diff(q[k]) as u32 * 4).min(255) as u8;
            [d(0), d(1), d(2), 255]
        })
        .collect();
    RgbaImage {
        width: a.width,
        height: a.height,
        pixels,
    }
}

/// Renders `snap` a few times (lamps settle) and returns the last frame.
fn render(r: &mut TableRenderer, snap: &FrameStateSnapshot) -> RgbaImage {
    let mut img = None;
    for _ in 0..3 {
        img = Some(r.render_to_image(gpu(), &[], snap).expect("render"));
    }
    img.unwrap()
}

/// Median wall time (ms) of `n` full frames with readback (a proxy only).
fn frame_ms(r: &mut TableRenderer, snap: &FrameStateSnapshot, n: usize) -> f64 {
    let mut t: Vec<f64> = (0..n)
        .map(|_| {
            let start = std::time::Instant::now();
            r.render_to_image(gpu(), &[], snap).expect("render");
            start.elapsed().as_secs_f64() * 1e3
        })
        .collect();
    t.sort_by(f64::total_cmp);
    t[n / 2]
}

fn renderer(visuals: &TableVisuals, quality: RenderQuality) -> TableRenderer {
    TableRenderer::new(
        gpu(),
        wgpu::TextureFormat::Rgba8Unorm,
        (W, H),
        visuals,
        TableRenderOptions {
            quality: Some(quality),
            shadows: quality.settings().shadows,
            ..TableRenderOptions::default()
        },
    )
    .unwrap_or_else(|e| panic!("TableRenderer::new {quality:?}: {e:?}"))
}

/// The measurements of one table.
struct Measured {
    ssim: f64,
    /// `(feature, widest stair-step, scan lines measured)`.
    edges: Vec<(String, usize, usize)>,
}

fn measure(name: &str) -> Measured {
    let path = bundle(name);
    let (snap, live) = {
        let (p, n) = (path.clone(), name.to_owned());
        on_big_stack(move || one_ball(&p, &n))
    };
    let checked = validate_table(&path).unwrap();
    let visuals = TableVisuals::of(&checked);
    let frame = MachineFrame::from_table(
        visuals.plan_bounds(),
        visuals.pitch_deg,
        visuals.cabinet_geometry.as_ref().expect("cabinet geometry"),
    );
    let cam = CameraRig::static_camera(&frame, CameraPreset::Standard, W as f32 / H as f32);
    let mut min_r = renderer(&visuals, RenderQuality::Minimum);
    let mut high_r = renderer(&visuals, RenderQuality::High);
    min_r.set_camera(cam);
    high_r.set_camera(cam);
    let min_img = render(&mut min_r, &snap);
    let high_img = render(&mut high_r, &snap);
    assert_eq!((min_img.width, min_img.height), (W, H));
    assert_eq!((high_img.width, high_img.height), (W, H));
    let (min, high) = (luma(&min_img), luma(&high_img));
    let score = ssim(&min, &high);
    let mut edges = Vec::new();
    let ball = snap.balls()[live].position_m;
    let (centre, radius) = ball_circle(&min_r, &cam, ball).expect("ball in front of the camera");
    assert!(
        centre.0 > radius && centre.1 > radius && centre.0 + radius < f64::from(W),
        "{name}: ball {centre:?} r {radius} not in the frame"
    );
    for (feature, region, scan) in ball_regions(centre, radius, W as usize, H as usize) {
        let st = stair_step(&min, &high, region, scan);
        edges.push((feature.to_owned(), st.width, st.lines));
    }
    let (feature, region, scan) =
        guide_region(&source(name), &min_r, &cam, &high).expect("a lane guide in view");
    let st = stair_step(&min, &high, region, scan);
    edges.push((feature, st.width, st.lines));
    let min_ms = frame_ms(&mut min_r, &snap, 5);
    let high_ms = frame_ms(&mut high_r, &snap, 5);
    let (sw, sh) =
        pin_render::post::scene_size((W, H), RenderQuality::Minimum.settings().render_scale);
    eprintln!(
        "kp235 {name}: SSIM {score:.4} (margin {:+.4}); ball r {radius:.1} px at ({:.0}, {:.0}); \
         edges {edges:?}; frame wall time Minimum {min_ms:.1} ms ({sw}x{sh} = {} px shaded), \
         High {high_ms:.1} ms ({} px)",
        score - MIN_SSIM,
        centre.0,
        centre.1,
        u64::from(sw) * u64::from(sh),
        u64::from(W) * u64::from(H),
    );
    save(&min_img, &format!("{name}_minimum"));
    save(&high_img, &format!("{name}_high"));
    save(&diff(&min_img, &high_img), &format!("{name}_diff"));
    Measured { ssim: score, edges }
}

/// Item 9 / acceptance criterion "Harness passes for Minimum on every
/// shipped table in the Standard camera": SSIM >= 0.90 against High and no
/// stair-step wider than 2 px on the ball silhouette and the lane guide.
#[test]
fn minimum_meets_the_image_quality_floor_on_every_shipped_table() {
    let _ = gpu();
    let mut failures = Vec::new();
    for name in TABLES {
        let m = measure(name);
        if m.ssim < MIN_SSIM {
            failures.push(format!("{name}: SSIM {:.4} < {MIN_SSIM}", m.ssim));
        }
        for (feature, width, lines) in &m.edges {
            if *width > MAX_STAIR_STEP {
                failures.push(format!(
                    "{name}: {feature} stair-step {width} px > {MAX_STAIR_STEP} ({lines} lines)"
                ));
            }
        }
        assert!(
            m.edges.iter().map(|e| e.2).sum::<usize>() >= MIN_GUIDE_LINES,
            "{name}: too few edge lines measured: {:?}",
            m.edges
        );
    }
    assert!(failures.is_empty(), "{failures:#?}");
}
