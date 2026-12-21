//! Whole-frame reference images of two tables at the Medium and High
//! render presets, configured as the app configures them.
//!
//! The other reference images (the KP-027 luma snapshots,
//! `TableRenderer::comparison_frame`) render with shadows off and no
//! quality preset, so the focus, soft and tinted shadows, lamp bounce,
//! the clear-coat ball mirror, the dither and motion blur were covered
//! only by feature-level tests. These frames are rendered with
//! `TableRenderOptions { quality: Some(q), shadows: on, .. }`, the options
//! `pin_app`'s `engine_config` builds from `config.toml` (shadows default
//! on). The camera is a fixed close view (0.36 m from a point between
//! the balls and the bat, 35° off the playfield normal toward the
//! player, 0.24 m high at its target): the app's own `FollowClose` view
//! at this frame size leaves the ball and the bat so small that losing a
//! soft shadow or motion blur moved no region past the limit.
//! (The app itself drops to Low on a CPU adapter; these tests ask for the
//! preset regardless, so a software adapter renders exactly what a GPU
//! renders at that preset.)
//!
//! The state is fixed: the table's own load-time snapshot after one tick
//! (seed 1), then tick 1000, every lamp at full, one ball at rest on a lit
//! insert, a second ball hopping beside it (centre 45 mm up, so its soft
//! shadow and its mirror image in the coat stand clear of it) and the
//! table's first bat half way through its stroke, turning
//! up at 40 rad/s (motion blur sweeps it under High's 4× MSAA). No wall
//! clock, no script, no randomness.
//!
//! Each frame is compared as the KP-027 snapshots are (4×4 luma boxes,
//! mean absolute difference at most 3/255 on lavapipe, where the
//! references are blessed with `KP027_BLESS=1`, and 8/255 elsewhere): over
//! the whole frame, and over tight regions at the soft shadow edges beside
//! the hopping ball and at the swinging bat's tip,
//! where a lost feature shows although it moves the whole frame less than
//! the limit. `preset_features_move_the_reference` proves that: with the
//! soft shadows or (High) motion blur turned off, the frame or a region
//! differs from the full frame by more than the limit. The clear-coat ball
//! mirror is the exception: it moves no 4×4 cell by more than 2/255 in
//! these views, under every limit, so these references do not guard it
//! (its feature-level test does).
//!
//! A required GPU target: without an adapter every test fails (never
//! skips; `PIN_REQUIRE_GPU=1`).
#![cfg(feature = "gpu-tests")]

mod spec_kp027_support;

use pin_app::orchestrator::{
    TableRenderOptions, TableRenderer, TableVisuals, load_checked, validate_table,
};
use pin_core::snapshot::{BallState, FrameStateSnapshot};
use pin_render::displays::RgbaImage;
use pin_render::gpu::{GpuContext, wgpu};
use pin_render::pbr::ShadowDetail;
use pin_render::post::RenderQuality;
use pin_sim::SimConfig;
use spec_kp027_support::gpu::*;
use spec_kp027_support::{Shipped, on_big_stack, scratch};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// Frame size: the KP-027 snapshots' scale (a 160 × 90 luma reference).
const SIZE: (u32, u32) = (640, 360);
/// Half the height of the close view at its target, m (the vertical field
/// of view is `2·atan(VIEW_HALF_M / VIEW_DISTANCE_M)`).
const VIEW_HALF_M: f64 = 0.12;
/// The close view's tilt off the playfield normal toward the player, deg.
const VIEW_TILT_DEG: f64 = 35.0;
/// The close view's distance from its target, m.
const VIEW_DISTANCE_M: f64 = 0.36;
/// The hopping ball's offset from the resting one (right, down the
/// table) and its centre's height, m.
const HOP_DX_M: f64 = 0.045;
const HOP_DY_M: f64 = 0.020;
const HOP_Z_M: f64 = 0.045;
/// Every lamp's level.
const LAMP: f32 = 1.0;
/// The swinging bat's angular speed, rad/s (a full stroke of 50° takes
/// about 20 ms at this speed).
const BAT_SPEED: f32 = 40.0;
/// Half the side of the playfield square around the hopping ball's foot
/// that its shadow region must lie in, m.
const SHADOW_AREA_M: f64 = 0.060;
/// Half the side of the playfield square around the bat's pivot that the
/// bat region must lie in, m (a bat is about 75 mm long).
const BAT_AREA_M: f64 = 0.090;
/// Half the side of the playfield square around the insert's centre whose
/// cells the insert check searches, m.
const INSERT_AREA_M: f64 = 0.020;
/// How far above the frame's mean luma the lit insert's brightest cell
/// must be, /255.
const INSERT_ABOVE_MEAN: f64 = 60.0;

/// One table of the references.
#[derive(Copy, Clone, Debug)]
struct Table {
    /// Folder under `tables/`.
    dir: &'static str,
    /// The lit insert the ball lies on, `layout.toml` position, mm.
    insert_mm: [f64; 2],
    /// The shadow region, `[x0, y0, x1, y1)` in 4×4 cells of the frame:
    /// the soft shadow edges beside the hopping ball (its shadow and the
    /// insert plate's), where the soft filter moves the frame most.
    shadow_cells: [u32; 4],
    /// The bat region, cells: the swinging bat's tip, where its sweep
    /// under High's motion blur moves the frame most.
    bat_cells: [u32; 4],
}

/// An original table and a generations table.
const TABLES: [Table; 2] = [
    Table {
        dir: "sky_deck",
        // `overdrive_lamp`.
        insert_mm: [257.0, 285.0],
        shadow_cells: [99, 28, 102, 32],
        bat_cells: [66, 62, 72, 68],
    },
    Table {
        dir: "generations/deep_current",
        // `dive`.
        insert_mm: [246.0, 242.0],
        shadow_cells: [95, 35, 99, 39],
        bat_cells: [74, 60, 80, 66],
    },
];

const PRESETS: [RenderQuality; 2] = [RenderQuality::Medium, RenderQuality::High];

fn name(t: Table) -> &'static str {
    t.dir.rsplit('/').next().unwrap()
}

/// The reference's file name (`spec_kp027_support/snapshots/<name>.pgm`).
fn reference_name(t: Table, q: RenderQuality) -> String {
    format!("preset_{}_{}", name(t), format!("{q:?}").to_lowercase())
}

/// A generations table built as `tables/generations/build-table.sh` builds
/// it (playfield art, the shared files where the table has none, the kit
/// at high print density).
fn build_generation(src: &Path, title: &str, palette: &str, out: &Path) {
    let kit = src.parent().unwrap();
    let layout_text = std::fs::read_to_string(src.join("layout.toml")).unwrap();
    let table_text = std::fs::read_to_string(src.join("table.toml")).unwrap();
    assert!(
        !src.join("geometry.toml").exists(),
        "{}: geometry.toml is not merged here",
        src.display()
    );
    let layout = pin_tablegen::layout::parse_layout(&layout_text).unwrap();
    let base = pin_core::schema::table::TableManifest::from_toml_str(&table_text).unwrap();
    let generated = pin_tablegen::layout::generate_from_dir(&layout, &base, src, true)
        .unwrap_or_else(|e| panic!("pin_tablegen: {e}"));
    pin_tablegen::write_bundle(&generated, out).unwrap();
    std::fs::create_dir_all(out.join("display")).unwrap();
    let mut scenes: Vec<PathBuf> = std::fs::read_dir(src.join("display"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml"))
        .collect();
    scenes.sort();
    for p in scenes {
        std::fs::copy(&p, out.join("display").join(p.file_name().unwrap())).unwrap();
    }
    if src.join("motors.toml").exists() {
        std::fs::copy(src.join("motors.toml"), out.join("motors.toml")).unwrap();
    }
    for f in [
        "cabinet.toml",
        "glass.toml",
        "backglass.toml",
        "layout.toml",
    ] {
        let own = src.join(f);
        let from = if own.exists() {
            own
        } else {
            kit.join("common").join(f)
        };
        std::fs::copy(&from, out.join(f)).unwrap_or_else(|e| panic!("copy {f}: {e}"));
    }
    assert!(
        src.join("rules.lua").exists(),
        "{}: own rules",
        src.display()
    );
    for f in ["rules.lua", "rules.wasm"] {
        std::fs::copy(src.join(f), out.join(f)).unwrap();
    }
    let s = |p: &Path| p.to_string_lossy().into_owned();
    pin_assetgen::cli::run([
        "--title".to_owned(),
        title.to_owned(),
        "--palette".to_owned(),
        palette.to_owned(),
        "--out".to_owned(),
        s(out),
        "--layout".to_owned(),
        s(&src.join("layout.toml")),
        "--table".to_owned(),
        s(&src.join("table.toml")),
        "--print-density".to_owned(),
        "high".to_owned(),
    ])
    .unwrap_or_else(|e| panic!("pin_assetgen: {e}"));
}

/// The bundle of `t`, built once per test binary.
fn bundle(t: Table) -> &'static Path {
    static DEEP: OnceLock<PathBuf> = OnceLock::new();
    match name(t) {
        "sky_deck" => Shipped::SkyDeck.bundle(),
        "deep_current" => DEEP.get_or_init(|| {
            let d = scratch("bundle_deep_current");
            let src =
                Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/generations/deep_current");
            // The title and palette of `deep_current/build.sh`.
            build_generation(&src, "Deep Current", "#040e2a,#39ead8,#ff613e", &d);
            d
        }),
        other => panic!("no bundle for {other}"),
    }
}

/// What a reference frame shows and where its features are.
struct Scene {
    visuals: TableVisuals,
    snap: FrameStateSnapshot,
    /// The resting ball's centre, table frame, m.
    ball: [f64; 3],
    /// The hopping ball's centre, table frame, m.
    hop: [f64; 3],
    /// The swinging bat's pivot, table frame, m.
    pivot: [f64; 3],
}

fn scene(t: Table) -> &'static Scene {
    static S: [OnceLock<Scene>; 2] = [OnceLock::new(), OnceLock::new()];
    let i = TABLES.iter().position(|x| x.dir == t.dir).unwrap();
    S[i].get_or_init(|| {
        on_big_stack(move || {
            let checked = validate_table(bundle(t)).unwrap_or_else(|e| panic!("{}: {e}", t.dir));
            let mut sim = load_checked(
                &checked,
                SimConfig {
                    seed: 1,
                    ..SimConfig::default()
                },
            )
            .unwrap_or_else(|e| panic!("load_checked: {e}"));
            sim.advance(1);
            let mut snap = *sim.snapshot();
            snap.tick = 1000;
            snap.lamps = [LAMP; pin_core::snapshot::MAX_LAMPS];
            // One ball at rest on the lit insert, one hopping beside it
            // (its centre HOP_Z_M above the playfield, its mirror image
            // in the coat clear of it, its shadow cast from a height).
            let ball = [t.insert_mm[0] * 1e-3, t.insert_mm[1] * 1e-3, 0.0135];
            let hop = [ball[0] + HOP_DX_M, ball[1] - HOP_DY_M, HOP_Z_M];
            snap.ball_count = 0;
            for p in [ball, hop] {
                assert!(snap.push_ball(BallState {
                    position_m: p.map(|v| v as f32),
                    ..BallState::default()
                }));
            }
            let f = checked
                .table
                .flippers
                .first()
                .unwrap_or_else(|| panic!("{}: no flipper", t.dir));
            let k = snap
                .flippers()
                .iter()
                .position(|s| s.id == f.id)
                .unwrap_or_else(|| panic!("{}: first flipper not published", t.dir));
            let sweep = f.sweep_angle_deg.to_radians();
            snap.flippers[k].angle_rad = 0.5 * sweep;
            snap.flippers[k].angular_velocity_rad_s = BAT_SPEED * sweep.signum();
            snap.flippers[k].coil_energised = true;
            let pivot = f.base_position_mm.map(|v| f64::from(v) * 1e-3);
            Scene {
                visuals: TableVisuals::of(&checked),
                snap,
                ball,
                hop,
                pivot,
            }
        })
    })
}

/// A renderer of `t` at preset `q` as the app builds it, its camera the
/// fixed close view over the balls and the bat.
fn renderer(ctx: &GpuContext, t: Table, q: RenderQuality) -> TableRenderer {
    let s = scene(t);
    let mut r = TableRenderer::new(
        ctx,
        wgpu::TextureFormat::Rgba8Unorm,
        SIZE,
        &s.visuals,
        TableRenderOptions {
            quality: Some(q),
            shadows: pin_render::pbr::ShadowSettings {
                enabled: true,
                ..pin_render::pbr::ShadowSettings::OFF
            },
            ..TableRenderOptions::default()
        },
    )
    .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"));
    // A close view at a player's slant between the ball and the bat.
    let target = [
        0.5 * (s.hop[0] + s.pivot[0]),
        0.5 * (s.ball[1] + s.pivot[1]),
        0.0,
    ];
    let a = VIEW_TILT_DEG.to_radians();
    let eye = [
        target[0],
        target[1] - VIEW_DISTANCE_M * a.sin(),
        VIEW_DISTANCE_M * a.cos(),
    ];
    let cam = camera_at(&r, eye, target, [0.0, 1.0, 0.0], VIEW_HALF_M);
    r.set_camera(cam);
    r
}

/// Renders the scene twice (the second frame is the settled one).
fn draw(ctx: &GpuContext, r: &mut TableRenderer, t: Table) -> RgbaImage {
    let s = scene(t);
    let _ = r.render_to_image(ctx, &[], &s.snap).expect("render");
    r.render_to_image(ctx, &[], &s.snap).expect("render")
}

/// The pixel box `[x0, y0, x1, y1]` of the square of half side `half_m`
/// about the table point `c` in the playfield plane (and up to 20 mm
/// above it), as the renderer's camera projects it.
fn area(r: &TableRenderer, c: [f64; 3], half_m: f64) -> [f64; 4] {
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for dx in [-half_m, half_m] {
        for dy in [-half_m, half_m] {
            for z in [0.0, 0.02] {
                let p = project(r, [c[0] + dx, c[1] + dy, z]).expect("in front of the camera");
                x0 = x0.min(p[0]);
                y0 = y0.min(p[1]);
                x1 = x1.max(p[0]);
                y1 = y1.max(p[1]);
            }
        }
    }
    [x0, y0, x1, y1]
}

/// The shadow and bat regions of `t` (cells).
fn regions(t: Table) -> [(&'static str, [u32; 4]); 2] {
    [("shadow", t.shadow_cells), ("bat", t.bat_cells)]
}

/// Each region lies where its feature is: the shadow region within
/// [`SHADOW_AREA_M`] of the hopping ball's foot, the bat region within
/// [`BAT_AREA_M`] of the bat's pivot, both inside the frame.
fn regions_lie_on_their_features(r: &TableRenderer, t: Table) {
    let s = scene(t);
    let foot = [s.hop[0], s.hop[1], 0.0];
    for ((what, cells), (c, half)) in regions(t)
        .into_iter()
        .zip([(foot, SHADOW_AREA_M), (s.pivot, BAT_AREA_M)])
    {
        let a = area(r, c, half);
        let px = cells.map(|v| f64::from(v * 4));
        assert!(
            px[0] >= a[0] && px[1] >= a[1] && px[2] <= a[2] && px[3] <= a[3],
            "{} {what} region {cells:?} (px {px:?}) outside its feature's area {a:?}",
            t.dir
        );
        let (w, h) = r.size();
        assert!(px[2] <= f64::from(w) && px[3] <= f64::from(h));
    }
}

/// Analytic checks before any comparison: the frame is lit (not the clear
/// colour), both balls and the regions lie in the frame, and the lit insert
/// under the resting ball (every lamp at full) holds a cell well above the
/// frame's mean.
fn analytic_checks(img: &RgbaImage, r: &TableRenderer, t: Table) {
    let (w, h, luma) = luma_reduce(img, 4);
    let mean = luma.iter().map(|&v| f64::from(v)).sum::<f64>() / f64::from(w * h);
    assert!(mean > 20.0, "{}: frame mean luma {mean:.1} (unlit?)", t.dir);
    let s = scene(t);
    for (what, c) in [("ball", s.ball), ("hopping ball", s.hop)] {
        let q = project(r, c).unwrap_or_else(|| panic!("{} {what} behind the camera", t.dir));
        assert!(
            q[0] > 0.0 && q[1] > 0.0 && q[0] < f64::from(img.width) && q[1] < f64::from(img.height),
            "{}: {what} off the frame at {q:?}",
            t.dir
        );
    }
    regions_lie_on_their_features(r, t);
    let insert = [t.insert_mm[0] * 1e-3, t.insert_mm[1] * 1e-3, 0.0];
    let a = area(r, insert, INSERT_AREA_M);
    let cells = |lo: f64, hi: f64, n: u32| {
        ((lo.max(0.0) / 4.0) as u32).min(n - 1)..=((hi.max(0.0) / 4.0) as u32).min(n - 1)
    };
    let brightest = cells(a[1], a[3], h)
        .flat_map(|y| cells(a[0], a[2], w).map(move |x| (x, y)))
        .map(|(x, y)| f64::from(luma[(y * w + x) as usize]))
        .fold(0.0, f64::max);
    println!(
        "[preset_reference] {}: frame mean {mean:.1}, brightest insert cell {brightest}",
        t.dir
    );
    assert!(
        brightest > mean + INSERT_ABOVE_MEAN,
        "{}: brightest insert cell {brightest} not {INSERT_ABOVE_MEAN} above the frame mean {mean:.1}",
        t.dir
    );
}

/// Compares `img` with the stored reference over the whole frame and each
/// region, at the adapter's limit; `KP027_BLESS=1` stores it (lavapipe).
fn compare(ctx: &GpuContext, img: &RgbaImage, t: Table, q: RenderQuality) {
    let name = reference_name(t, q);
    regression_snapshot(ctx, img, &name);
    if std::env::var_os("KP027_BLESS").is_some() {
        return;
    }
    let (w, _, got) = luma_reduce(img, 4);
    let (_, _, want) = stored_snapshot(&name);
    let tol = snapshot_tolerance(ctx);
    for (what, roi) in regions(t) {
        let d = luma_mean_diff(&got, &want, w, Some(roi));
        println!(
            "[preset_reference] {name} {what} region {roi:?} on {}: mean |diff| {d:.3}/255 (max {tol})",
            ctx.adapter_info().name
        );
        assert!(
            d <= tol,
            "{name} {what} region {roi:?} on {}: mean abs diff {d:.3}/255 > {tol}/255",
            ctx.adapter_info().name
        );
    }
}

fn reference_test(q: RenderQuality) {
    let ctx = gpu();
    // Every frame is rendered and saved before any comparison.
    let frames: Vec<_> = TABLES
        .map(|t| {
            let mut r = renderer(ctx, t, q);
            let img = draw(ctx, &mut r, t);
            save(&img, &reference_name(t, q));
            (t, r, img)
        })
        .into_iter()
        .collect();
    for (t, r, img) in &frames {
        analytic_checks(img, r, *t);
        compare(ctx, img, *t, q);
    }
}

/// Sky Deck and Deep Current at the Medium preset match their references
/// (whole frame, shadow region, bat region).
#[test]
fn medium_preset_matches_the_reference() {
    on_big_stack(|| reference_test(RenderQuality::Medium));
}

/// Sky Deck and Deep Current at the High preset match their references
/// (whole frame, shadow region, bat region).
#[test]
fn high_preset_matches_the_reference() {
    on_big_stack(|| reference_test(RenderQuality::High));
}

/// One feature of a preset, turned off on a renderer.
#[derive(Copy, Clone, Debug)]
enum Feature {
    /// The focus map's contact-hardening filter (`ShadowDetail::soft`).
    SoftShadows,
    /// The clear-coat ball mirror.
    CoatMirror,
    /// Motion blur (High's bat sweep, the post chain's velocity blur).
    MotionBlur,
}

fn without(r: &mut TableRenderer, f: Feature) {
    match f {
        Feature::SoftShadows => {
            let d = r.shadow_detail();
            assert!(d.soft, "the preset has soft shadows");
            r.set_shadow_detail(ShadowDetail { soft: false, ..d });
        }
        Feature::CoatMirror => {
            assert!(r.coat_reflections(), "the preset mirrors the balls");
            r.set_coat_reflections(false);
        }
        Feature::MotionBlur => {
            assert!(r.motion_blur(), "the preset blurs motion");
            r.set_motion_blur(false);
        }
    }
}

/// Turning off the soft shadows (both presets) or motion blur (High)
/// moves the frame beyond the comparison limit over the whole frame or a
/// region, so the references catch either feature's loss. The coat mirror
/// is measured and must change the frame, but cannot be held to the limit:
/// a resting or hopping ball's mirror image in the lacquer moves single
/// pixels by at most about 15/255 and no 4×4 cell by more than 2/255 in
/// these views (Fresnel at the coat is a few per cent; the ball hides most
/// of its own image), so the references do not guard it and the
/// feature-level test (`pin_render` `coat_reflection_gpu_tests`) remains its
/// check. The differences are against the full frame rendered in the same
/// run, so they hold on any adapter.
#[test]
fn preset_features_move_the_reference() {
    on_big_stack(|| {
        let ctx = gpu();
        let tol = snapshot_tolerance(ctx);
        let mut failures = Vec::new();
        for t in TABLES {
            for q in PRESETS {
                let mut r = renderer(ctx, t, q);
                let full = draw(ctx, &mut r, t);
                let (w, _, full_luma) = luma_reduce(&full, 4);
                let mut features = vec![Feature::SoftShadows, Feature::CoatMirror];
                if q == RenderQuality::High {
                    features.push(Feature::MotionBlur);
                }
                for f in features {
                    let mut off = renderer(ctx, t, q);
                    without(&mut off, f);
                    let img = draw(ctx, &mut off, t);
                    save(&img, &format!("{}_no_{f:?}", reference_name(t, q)));
                    let (_, _, luma) = luma_reduce(&img, 4);
                    let whole = luma_mean_diff(&luma, &full_luma, w, None);
                    let max_cell = luma
                        .iter()
                        .zip(&full_luma)
                        .map(|(a, b)| a.abs_diff(*b))
                        .max()
                        .unwrap_or(0);
                    let mut line = format!(
                        "[preset_reference] {} without {f:?} on {}: whole {whole:.3}",
                        reference_name(t, q),
                        ctx.adapter_info().name
                    );
                    let mut caught = whole > tol;
                    for (what, roi) in regions(t) {
                        let d = luma_mean_diff(&luma, &full_luma, w, Some(roi));
                        line.push_str(&format!(", {what} region {d:.3}"));
                        caught |= d > tol;
                    }
                    line.push_str(&format!(", largest cell {max_cell} (limit {tol})"));
                    println!("{line}");
                    let ok = match f {
                        Feature::CoatMirror => max_cell > 0,
                        Feature::SoftShadows | Feature::MotionBlur => caught,
                    };
                    if !ok {
                        failures.push(line);
                    }
                }
            }
        }
        assert!(
            failures.is_empty(),
            "features the references do not catch (or a mirror that changes nothing):\n{}",
            failures.join("\n")
        );
    });
}
