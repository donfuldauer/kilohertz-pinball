//! Flipper motion blur on a real adapter: a bat turning during the
//! motion-blur exposure is drawn once per MSAA sample along its arc, a
//! bat at rest exactly as before.
//!
//! Analytic pixel assertions first; the images are then written under
//! `<target dir>/images/bat_sweep/` (never committed). Bloom is off so the
//! pixels near the bat depend on the bat alone.
//!
//! A required GPU target: without an adapter every test FAILS (never
//! skips).
#![cfg(feature = "gpu-tests")]

mod support;

use pin_app::orchestrator::{
    BAT_SWEEP_COPIES, MIN_BAT_SWEEP_RAD, TableRenderOptions, TableRenderer, TableVisuals,
    bat_sweep, load_checked, validate_table,
};
use pin_core::snapshot::FrameStateSnapshot;
use pin_render::displays::RgbaImage;
use pin_render::gpu::{GpuContext, context_for_tests, wgpu};
use pin_render::pbr::ShadowSettings;
use pin_render::pbr::math::{PbrCamera, transform_point};
use pin_render::post::{AaMode, PostConfig, RenderQuality};
use pin_sim::SimConfig;
use std::path::PathBuf;
use std::sync::OnceLock;

const W: u32 = 640;
const H: u32 = 480;
/// The exposure of the quality presets (s).
const SHUTTER: f32 = 1.0 / 500.0;

fn gpu() -> &'static GpuContext {
    static GPU: OnceLock<Option<GpuContext>> = OnceLock::new();
    GPU.get_or_init(|| context_for_tests("bat_sweep_gpu"))
        .as_ref()
        .expect("bat_sweep_gpu needs a GPU adapter (PIN_REQUIRE_GPU=1); it never skips")
}

struct Table {
    v: TableVisuals,
    snap: FrameStateSnapshot,
}

fn greybox() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| {
        let dir = support::greybox_bundle().to_path_buf();
        support::on_big_stack(move || {
            let c = validate_table(&dir).unwrap_or_else(|e| panic!("validate_table: {e}"));
            let sim = load_checked(&c, SimConfig::default()).expect("load");
            let mut snap = *sim.snapshot();
            snap.ball_count = 0;
            Table {
                v: TableVisuals::of(&c),
                snap,
            }
        })
    })
}

fn opts(aa: AaMode, blur: bool) -> TableRenderOptions {
    let mut post = PostConfig::default();
    post.bloom.enabled = false;
    post.motion_blur.enabled = blur;
    post.motion_blur.shutter_s = SHUTTER;
    post.aa = aa;
    TableRenderOptions {
        post,
        ..TableRenderOptions::default()
    }
}

fn renderer(v: &TableVisuals, o: TableRenderOptions) -> TableRenderer {
    TableRenderer::new(gpu(), wgpu::TextureFormat::Rgba8Unorm, (W, H), v, o)
        .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"))
}

/// The snapshot with flipper `id` at `angle`, turning at `omega`.
fn turning(s: &FrameStateSnapshot, id: usize, angle: f32, omega: f32) -> FrameStateSnapshot {
    let mut s = *s;
    let n = usize::from(s.flipper_count);
    let st = s.flippers[..n]
        .iter_mut()
        .find(|f| usize::from(f.id.0) == id)
        .expect("flipper state");
    st.angle_rad = angle;
    st.angular_velocity_rad_s = omega;
    st.coil_energised = true;
    s
}

/// A camera `h` m above table point `p`, table `+y` up in the image.
fn cam_above(r: &TableRenderer, p: [f32; 3], h: f32) -> PbrCamera {
    let m = r.room_from_table();
    let target = transform_point(&m, p);
    let eye = transform_point(&m, [p[0], p[1], p[2] + h]);
    let up0 = transform_point(&m, [0.0; 3]);
    let up1 = transform_point(&m, [0.0, 1.0, 0.0]);
    PbrCamera::look_at(
        eye,
        target,
        [up1[0] - up0[0], up1[1] - up0[1], up1[2] - up0[2]],
        30f32.to_radians(),
        W as f32 / H as f32,
        0.01,
        20.0,
    )
}

/// Image position of table point `p` through the renderer's camera.
fn px(r: &TableRenderer, p: [f32; 3]) -> [f32; 2] {
    let m = r.camera().view_proj();
    let c: [f32; 4] =
        core::array::from_fn(|k| m[0][k] * p[0] + m[1][k] * p[1] + m[2][k] * p[2] + m[3][k]);
    [
        (c[0] / c[3] * 0.5 + 0.5) * W as f32,
        (0.5 - c[1] / c[3] * 0.5) * H as f32,
    ]
}

fn luma(img: &RgbaImage, p: [f32; 2]) -> f32 {
    let (x, y) = (p[0] as u32, p[1] as u32);
    let c = img.pixel(x.min(W - 1), y.min(H - 1));
    0.2126 * f32::from(c[0]) + 0.7152 * f32::from(c[1]) + 0.0722 * f32::from(c[2])
}

fn save(img: &RgbaImage, name: &str) {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .parent()
        .expect("target dir")
        .join("images/bat_sweep");
    std::fs::create_dir_all(&d).expect("image dir");
    let p = d.join(format!("{name}.png"));
    image::save_buffer(
        &p,
        &img.pixels,
        img.width,
        img.height,
        image::ExtendedColorType::Rgba8,
    )
    .unwrap_or_else(|e| panic!("save {}: {e}", p.display()));
}

/// A bat at rest, or turning by less than the threshold over the exposure,
/// is drawn once (no copies, no masks) and its image is bit-identical to
/// the same frame with motion blur off; without 4× MSAA (one sample, or
/// 2× / 8×) a turning bat is drawn once.
#[test]
fn a_resting_bat_is_drawn_exactly_as_without_blur() {
    let t = greybox();
    let fo = t.v.flippers[0];
    let mut blur = renderer(&t.v, opts(AaMode::Msaa4, true));
    let mut still = renderer(&t.v, opts(AaMode::Msaa4, false));
    for r in [&mut blur, &mut still] {
        r.set_camera(cam_above(r, fo.base_m, 0.25));
    }
    let slow = 0.9 * MIN_BAT_SWEEP_RAD / SHUTTER;
    for (angle, omega) in [(0.0, 0.0), (0.6, 0.0), (0.6, slow), (0.6, -slow)] {
        let s = turning(&t.snap, 0, angle, omega);
        let a = blur.render_to_image(gpu(), &[], &s).expect("render");
        let draws = blur.frame_draws().len();
        assert!(blur.frame_sample_masks().is_empty(), "ω {omega}");
        let b = still.render_to_image(gpu(), &[], &s).expect("render");
        assert_eq!(draws, still.frame_draws().len());
        assert!(
            a.pixels == b.pixels,
            "angle {angle} ω {omega}: image changed"
        );
    }
    // One sample per pixel: a turning bat is drawn once.
    let mut post_aa = renderer(&t.v, opts(AaMode::PostAa, true));
    post_aa.set_camera(cam_above(&post_aa, fo.base_m, 0.25));
    let _ = post_aa
        .render_to_image(gpu(), &[], &turning(&t.snap, 0, 0.6, 100.0))
        .expect("render");
    assert!(post_aa.frame_sample_masks().is_empty());
    // 2× and 8× MSAA (where the adapter has them): the masks name four
    // samples, so a turning bat is drawn once there too.
    for mode in [AaMode::Msaa2, AaMode::Msaa8] {
        if pin_render::post::AaCapabilities::query(gpu())
            .check(mode)
            .is_err()
        {
            continue;
        }
        let mut r = renderer(&t.v, opts(mode, true));
        r.set_camera(cam_above(&r, fo.base_m, 0.25));
        let _ = r
            .render_to_image(gpu(), &[], &turning(&t.snap, 0, 0.6, 100.0))
            .expect("render");
        assert!(r.frame_sample_masks().is_empty(), "{mode:?}");
    }
}

/// A bat published at 0.6 rad turning at 100 rad/s over a 2 ms exposure
/// (Δ = 0.2 rad): each bat node is drawn as four copies at the angles of
/// `bat_sweep`, one per sample. On a circle about the pivot the drawn bat
/// spans from 7Δ/8 behind the still bat's trailing edge to Δ/8 behind its
/// leading edge (±2 px), its trailing edge is a blend of deck and bat
/// over ¾·Δ, and beyond the published leading edge nothing changes.
#[test]
fn a_turning_bat_is_blurred_along_its_arc() {
    let t = greybox();
    let (f, fo) = (0usize, t.v.flippers[0]);
    let (angle, omega) = (0.6f32, 100.0f32);
    let sweep = omega * SHUTTER;
    let mut r = renderer(&t.v, opts(AaMode::Msaa4, true));
    r.set_camera(cam_above(&r, fo.base_m, 0.25));
    let still = r
        .render_to_image(gpu(), &[], &turning(&t.snap, f, angle, 0.0))
        .expect("render");
    let plain_draws = r.frame_draws().len();
    let img = r
        .render_to_image(gpu(), &[], &turning(&t.snap, f, angle, omega))
        .expect("render");
    // Four copies of every node of flipper 0, one per sample.
    let masks = r.frame_sample_masks().to_vec();
    assert!(!masks.is_empty());
    assert_eq!(masks.len() % BAT_SWEEP_COPIES, 0);
    let nodes = masks.len() / BAT_SWEEP_COPIES;
    assert_eq!(r.frame_draws().len(), plain_draws + 3 * nodes);
    for chunk in masks.chunks(BAT_SWEEP_COPIES) {
        let bits: Vec<u32> = chunk.iter().map(|m| m.1).collect();
        assert_eq!(bits, [1, 2, 4, 8]);
    }
    let want = bat_sweep(angle, omega, SHUTTER, 0.0).expect("swept");
    assert!((want[0] - want[3] - 0.75 * sweep).abs() < 1e-5);

    // Profiles on a circle of radius ρ about the pivot, at 0.6 of the bat.
    let rho = 0.6 * fo.length_m;
    let at = |a: f32| {
        let d = fo.direction(a);
        [0, 1, 2].map(|k| fo.base_m[k] + rho * d[k] + if k == 2 { 0.02 } else { 0.0 })
    };
    let centre = px(&r, fo.base_m);
    let p0 = px(&r, at(0.0));
    let scale = (p0[0] - centre[0]).hypot(p0[1] - centre[1]) / rho;
    let steps = 2000;
    let (lo, hi) = (angle - 0.8, angle + 0.5);
    let profile = |img: &RgbaImage| -> Vec<(f32, f32)> {
        (0..=steps)
            .map(|i| {
                let a = lo + (hi - lo) * i as f32 / steps as f32;
                (a, luma(img, px(&r, at(a))))
            })
            .collect()
    };
    let (sharp, soft) = (profile(&still), profile(&img));
    // The deck behind the bat and the bat at the published angle.
    let deck = luma(&still, px(&r, at(lo)));
    let bat = luma(&still, px(&r, at(angle)));
    assert!((bat - deck).abs() > 30.0, "bat {bat} deck {deck}");
    // Where a profile first and last shows any bat (more than 10 codes off
    // the deck; the deck is smooth to within a few codes here). The
    // resolve averages the samples before tone mapping, so the levels of
    // the ramp are not linear in coverage; its extent is exact.
    let covered = |p: &[(f32, f32)]| {
        let hit = |s: &&(f32, f32)| (s.1 - deck).abs() > 10.0;
        let first = p.iter().find(hit).expect("bat on the profile").0;
        let last = p.iter().rev().find(hit).expect("bat on the profile").0;
        (first, last)
    };
    let (trail, lead) = covered(&sharp);
    let (soft_trail, soft_lead) = covered(&soft);
    let px_of = |a: f32| a * rho * scale;
    // The copies lie Δ/8 .. 7Δ/8 back from the published pose.
    let (want_trail, want_lead) = (trail - 0.875 * sweep, lead - 0.125 * sweep);
    eprintln!(
        "{scale:.0} px/m: covered {:.1}..{:.1} px, predicted {:.1}..{:.1} px (still {:.1}..{:.1})",
        px_of(soft_trail),
        px_of(soft_lead),
        px_of(want_trail),
        px_of(want_lead),
        px_of(trail),
        px_of(lead)
    );
    assert!(
        px_of((soft_trail - want_trail).abs()) <= 2.0,
        "trailing extent"
    );
    assert!(
        px_of((soft_lead - want_lead).abs()) <= 2.0,
        "leading extent"
    );
    // The trailing ramp (¾Δ·ρ long) is a blend of the deck and the bat in
    // steps, not a hard edge: at its quarter points the image lies
    // strictly between the two levels.
    for q in [0.25f32, 0.5, 0.75] {
        let a = soft_trail + q * 0.75 * sweep;
        let v = soft
            .iter()
            .min_by(|x, y| (x.0 - a).abs().total_cmp(&(y.0 - a).abs()))
            .expect("sample")
            .1;
        let (dl, bl) = ((v - deck).abs(), (v - bat).abs());
        eprintln!("ramp at {q}: {v:.1} (deck {deck:.1}, bat {bat:.1})");
        assert!(dl > 10.0 && bl > 10.0, "ramp at {q}: {v} is not a blend");
    }
    // Ahead of the published leading edge nothing changed.
    let ahead_from = lead + 2.0 / (rho * scale);
    for (s, o) in sharp.iter().zip(&soft).filter(|(s, _)| s.0 > ahead_from) {
        assert!(
            (s.1 - o.1).abs() <= 2.0,
            "ahead at {}: {} vs {}",
            s.0,
            s.1,
            o.1
        );
    }
    save(&still, "still");
    save(&img, "swept");
}

/// The live GPU objects whose creation compiles or links GPU code, or
/// allocates: render and compute pipelines, shader modules and layouts,
/// bind groups, buffers, textures and views (wgpu's live counters, the
/// dev-dependency `counters` feature).
fn created_objects(ctx: &GpuContext) -> [(&'static str, isize); 9] {
    let hal = ctx.device().get_internal_counters().hal;
    [
        ("render pipelines", hal.render_pipelines.read()),
        ("compute pipelines", hal.compute_pipelines.read()),
        ("shader modules", hal.shader_modules.read()),
        ("pipeline layouts", hal.pipeline_layouts.read()),
        ("bind group layouts", hal.bind_group_layouts.read()),
        ("bind groups", hal.bind_groups.read()),
        ("buffers", hal.buffers.read()),
        ("textures", hal.textures.read()),
        ("texture views", hal.texture_views.read()),
    ]
}

/// Play creates nothing: at every preset, once the renderer is set up and
/// has drawn a frame of the table at rest, frames with both flippers
/// turning (swept, motion-blurred bats at High) and with a moving ball
/// (reflection probes from Medium up) create no pipeline, shader module,
/// layout, bind group, buffer or texture. Before, the masked pipelines of
/// the swept bats were compiled on the first flipper press, which stalled
/// presentation for about two seconds at High, and the probes' cube
/// resources were created on the first frame with a ball.
#[test]
fn moving_flippers_and_balls_create_no_gpu_objects_at_any_preset() {
    let t = greybox();
    // A device of its own: the counters see only this test's objects.
    let ctx = context_for_tests("bat_sweep_gpu (pipelines)")
        .expect("bat_sweep_gpu needs a GPU adapter (PIN_REQUIRE_GPU=1); it never skips");
    let n = usize::from(t.snap.flipper_count);
    assert!(n >= 2, "greybox flippers");
    let mut turning_all = t.snap;
    for (k, f) in t.snap.flippers[..n].iter().enumerate() {
        let omega = if k % 2 == 0 { 100.0 } else { -100.0 };
        turning_all = turning(&turning_all, usize::from(f.id.0), 0.6, omega);
    }
    let mut ball = turning_all;
    ball.ball_count = 1;
    ball.balls[0].position_m = [0.25, 0.48, 0.0135];
    ball.balls[0].velocity_m_s = [0.5, 3.0, 0.0];
    for quality in [
        RenderQuality::Low,
        RenderQuality::Medium,
        RenderQuality::High,
    ] {
        let o = TableRenderOptions {
            quality: Some(quality),
            shadows: ShadowSettings {
                enabled: true,
                ..ShadowSettings::OFF
            },
            ..TableRenderOptions::default()
        };
        let start = std::time::Instant::now();
        let mut r = TableRenderer::new(&ctx, wgpu::TextureFormat::Rgba8Unorm, (W, H), &t.v, o)
            .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"));
        eprintln!(
            "{quality:?} setup: {:.1} ms",
            start.elapsed().as_secs_f64() * 1e3
        );
        let _ = r.render_to_image(&ctx, &[], &t.snap).expect("render");
        let before = created_objects(&ctx);
        assert!(before[0].1 > 0, "wgpu counters are off: {before:?}");
        let mut swept = false;
        for (name, s) in [
            ("flippers", &turning_all),
            ("ball", &ball),
            ("rest", &t.snap),
        ] {
            let start = std::time::Instant::now();
            let _ = r.render_to_image(&ctx, &[], s).expect("render");
            eprintln!(
                "{quality:?} {name} frame: {:.1} ms",
                start.elapsed().as_secs_f64() * 1e3
            );
            swept |= !r.frame_sample_masks().is_empty();
        }
        assert_eq!(
            created_objects(&ctx),
            before,
            "{quality:?}: objects created during play"
        );
        // The swept bats are drawn at High (4x MSAA, motion blur on).
        if quality == RenderQuality::High {
            assert!(swept, "High draws swept bats");
        }
        drop(r);
    }
}
