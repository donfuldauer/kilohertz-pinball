//! #532 KP-235 independent spec tests on a real adapter (lavapipe in CI):
//! items 3 (b), (c) and 4 of the tester's brief.
//!
//! Requirements covered (each test's doc comment names its own):
//! * "Measured: >=67 %, SSIM >= 0.90, stair-step <= 2": a synthetic scene
//!   (a lit floor, a sphere "ball" and a long straight raised "guide" bar,
//!   fixed camera, 1280x720 output) rendered with the Minimum and the High
//!   preset through pin_render's own PBR + post APIs. Minimum shades at
//!   `scene_size(output, render_scale)` and is upscaled by the post chain;
//!   its luma SSIM against High is at least 0.90, and no ball or guide edge
//!   shows a stair-step wider than 2 output pixels. The metrics are the
//!   tester's own (`spec_kp235_metrics/`, checked analytically in
//!   `spec_kp235_metrics.rs` first, R12 order).
//! * "Minimum target ... must not be pixelated": the Minimum frame is not
//!   byte-identical to the bilinear upscale of the same scene.
//! * "MSAA fallback with reason": Ultra resolved against the adapter's own
//!   `AaCapabilities::query` never applies an unsupported count, carries a
//!   reason exactly when MSAA 8x is unsupported, and renders.
//!
//! Images for the verifier's visual checklist (Minimum, High, their
//! difference, and the bilinear control) go to `$KP235_IMAGE_DIR` when set,
//! else to `<workspace>/target/235_spec_images` (never committed).
//!
//! Without an adapter every test prints a SKIP note and passes, unless
//! `PIN_REQUIRE_GPU=1` (then it fails).
#![cfg(feature = "gpu-tests")]

#[path = "spec_kp235_metrics/mod.rs"]
mod metrics;

use std::path::PathBuf;
use std::sync::OnceLock;

use metrics::{Luma, Region, Scan, ssim, stair_step_width};
use pin_render::gpu::{GpuContext, context_for_tests};
use pin_render::pbr::math::{IDENTITY, Mat4, translation};
use pin_render::pbr::{
    DrawItem, Environment, FrameDesc, KeyLight, MaterialParams, MeshGeometry, MeshId, PbrCamera,
    ShadowSphere,
};
use pin_render::post::{
    AaCapabilities, AaMode, FrameRenderer, LdrImage, PostFrame, QualitySettings, RenderQuality,
    ResolvedQuality, Upscaler, scene_size,
};

/// Output size of the image-quality scene.
const OUT: (u32, u32) = (1280, 720);
/// Ball radius (m, a real ball).
const BALL_R: f32 = 0.0135;
/// Ball centre (m), resting on the floor.
const BALL_C: [f32; 3] = [-0.07, 0.0, BALL_R];
/// Guide bar: centre (x, y), length, width, height (m) and yaw (degrees).
const GUIDE_C: [f32; 2] = [0.045, 0.03];
const GUIDE_LEN: f32 = 0.16;
const GUIDE_W: f32 = 0.024;
const GUIDE_H: f32 = 0.012;
const GUIDE_YAW_DEG: f32 = 7.0;
/// Margin of each edge region around the feature (brief: 8 px).
const MARGIN: f64 = 8.0;

fn gpu() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("spec_kp235_gpu"))
        .as_ref()
}

macro_rules! need_gpu {
    () => {
        match gpu() {
            Some(c) => c,
            None => return,
        }
    };
}

fn image_dir() -> PathBuf {
    let d = std::env::var_os("KP235_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/235_spec_images")
        });
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn save_ldr(name: &str, img: &LdrImage) {
    let path = image_dir().join(format!("{name}.png"));
    image::save_buffer(
        &path,
        &img.to_rgba8(),
        img.width,
        img.height,
        image::ColorType::Rgba8,
    )
    .unwrap();
    println!("[spec_kp235_gpu] image: {}", path.display());
}

/// Saves `|a − b|` luma, amplified 4×, as a grey image.
fn save_diff(name: &str, a: &Luma, b: &Luma) {
    let bytes: Vec<u8> = a
        .values
        .iter()
        .zip(&b.values)
        .flat_map(|(x, y)| {
            let v = ((x - y).abs() * 4.0).round().clamp(0.0, 255.0) as u8;
            [v, v, v, 255]
        })
        .collect();
    let path = image_dir().join(format!("{name}.png"));
    image::save_buffer(
        &path,
        &bytes,
        a.width as u32,
        a.height as u32,
        image::ColorType::Rgba8,
    )
    .unwrap();
    println!("[spec_kp235_gpu] image: {}", path.display());
}

fn luma(img: &LdrImage) -> Luma {
    Luma::from_rgba8(img.width as usize, img.height as usize, &img.pixels)
}

// ------------------------------------------------------------------ scene

fn camera(out: (u32, u32)) -> PbrCamera {
    PbrCamera::look_at(
        [0.0, -0.20, 0.26],
        [0.0, 0.01, 0.0],
        [0.0, 0.0, 1.0],
        40f32.to_radians(),
        out.0 as f32 / out.1 as f32,
        0.02,
        3.0,
    )
}

/// Continuous pixel coordinates (pixel `i` spans `[i, i+1)`) of a world
/// point at output size `out`.
fn project(cam: &PbrCamera, out: (u32, u32), p: [f32; 3]) -> (f64, f64) {
    let m: Mat4 = cam.view_proj();
    let c: [f64; 4] = core::array::from_fn(|r| {
        f64::from(m[0][r]) * f64::from(p[0])
            + f64::from(m[1][r]) * f64::from(p[1])
            + f64::from(m[2][r]) * f64::from(p[2])
            + f64::from(m[3][r])
    });
    let (nx, ny) = (c[0] / c[3], c[1] / c[3]);
    (
        (nx + 1.0) * 0.5 * f64::from(out.0),
        (1.0 - ny) * 0.5 * f64::from(out.1),
    )
}

/// The guide bar's eight corners: index `k` has bits (x end, y side, top).
fn guide_corner(k: usize) -> [f32; 3] {
    let (s, c) = GUIDE_YAW_DEG.to_radians().sin_cos();
    let lx = if k & 1 == 0 { -0.5 } else { 0.5 } * GUIDE_LEN;
    let ly = if k & 2 == 0 { -0.5 } else { 0.5 } * GUIDE_W;
    let z = if k & 4 == 0 { 0.0 } else { GUIDE_H };
    [
        GUIDE_C[0] + c * lx - s * ly,
        GUIDE_C[1] + s * lx + c * ly,
        z,
    ]
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// The guide bar as a closed box mesh (flat-shaded faces, outward CCW).
fn guide_mesh() -> MeshGeometry {
    // Faces as corner indices, CCW seen from outside.
    const FACES: [[usize; 4]; 6] = [
        [4, 5, 7, 6], // top
        [0, 2, 3, 1], // bottom
        [0, 1, 5, 4], // -y side
        [3, 2, 6, 7], // +y side
        [1, 3, 7, 5], // +x end
        [2, 0, 4, 6], // -x end
    ];
    let mut m = MeshGeometry::default();
    for f in FACES {
        let p: Vec<[f32; 3]> = f.iter().map(|&k| guide_corner(k)).collect();
        let n = cross(sub(p[1], p[0]), sub(p[2], p[0]));
        let len = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        let n = n.map(|v| v / len);
        let base = m.positions.len() as u32;
        m.positions.extend_from_slice(&p);
        m.normals.extend_from_slice(&[n; 4]);
        m.indices
            .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    // Every face's normal points away from the bar's centre.
    let centre = [GUIDE_C[0], GUIDE_C[1], GUIDE_H / 2.0];
    for q in m.positions.chunks(4).zip(m.normals.chunks(4)) {
        let d = sub(q.0[0], centre);
        let n = q.1[0];
        assert!(
            d[0] * n[0] + d[1] * n[1] + d[2] * n[2] > 0.0,
            "face winding"
        );
    }
    m
}

fn key_light() -> KeyLight {
    KeyLight {
        // Travels down and toward the camera (−y), so shadows fall on the
        // near side, away from the measured far edge of the guide.
        direction: [0.0, -0.3, -1.0],
        color: [1.0; 3],
        irradiance: 2.5,
        center: [0.0, 0.0, 0.0],
        radius: 0.35,
    }
}

fn material(albedo: f32, emissive: f32) -> MaterialParams {
    let mut m = MaterialParams::lambert([albedo; 3]);
    m.emissive = [emissive; 3];
    m
}

fn draw(mesh: MeshId, model: Mat4, material: MaterialParams) -> DrawItem {
    DrawItem {
        mesh,
        model,
        material,
        transparent: false,
        emission: 0.0,
        double_sided: false,
    }
}

/// One rendered frame of the scene.
struct Shot {
    ldr: LdrImage,
    /// The size the scene was shaded at (the PBR and post targets).
    scene: (u32, u32),
    /// The AA mode the frame renderer applied.
    aa: AaMode,
}

/// Renders the scene at output size `out` with `s` (already resolved for
/// this device) applied the way the renderers take it: the post config, the
/// shadow settings, the upscaler, anisotropy, and a scene of
/// `scene_size(out, s.render_scale)` resampled to `out` by the post chain.
fn render(ctx: &GpuContext, s: &QualitySettings, out: (u32, u32)) -> Shot {
    let scene = scene_size(out, s.render_scale);
    let mut fr = FrameRenderer::new(ctx, scene.0, scene.1, s.post).expect("frame renderer");
    fr.post_mut().set_upscale(s.upscale);
    fr.pbr_mut().set_shadow_settings(s.shadows);
    fr.pbr_mut().set_anisotropy(s.anisotropy);
    fr.pbr_mut().set_key_light(Some(key_light()));
    fr.pbr_mut().set_contact_spheres(&[ShadowSphere {
        center: BALL_C,
        radius: BALL_R,
    }]);
    let floor = fr
        .pbr_mut()
        .upload_mesh(&MeshGeometry::quad(1.0))
        .expect("floor");
    let ball = fr
        .pbr_mut()
        .upload_mesh(&MeshGeometry::uv_sphere(BALL_R, 128, 96))
        .expect("ball");
    let guide = fr.pbr_mut().upload_mesh(&guide_mesh()).expect("guide");
    let cam = camera(out);
    let draws = [
        draw(floor, IDENTITY, material(0.08, 0.0)),
        draw(ball, translation(BALL_C), material(0.3, 0.45)),
        draw(guide, IDENTITY, material(0.8, 0.25)),
    ];
    let mut frame = FrameDesc::new(&cam, &[], &draws);
    frame.environment = Environment::BLACK;
    frame.gi = [0.0; 4];
    frame.clear = [0.0, 0.0, 0.0, 1.0];
    fr.step(ctx, &frame, &[]).expect("frame");
    let hdr = fr.pbr().hdr_view().clone();
    let ldr = fr
        .post_mut()
        .render_upscaled_to_ldr(
            ctx,
            &hdr,
            &PostFrame {
                camera: &cam,
                balls: &[],
            },
            out,
        )
        .expect("upscaled frame");
    assert_eq!((ldr.width, ldr.height), out, "output size");
    assert_eq!(fr.pbr().size(), scene, "PBR shaded at the scene size");
    assert_eq!(fr.post().size(), scene, "post chain at the scene size");
    assert!(ldr.pixels.iter().all(|p| p[3] == 255), "opaque output");
    Shot {
        ldr,
        scene,
        aa: fr.aa_resolution().mode,
    }
}

fn resolved(ctx: &GpuContext, q: RenderQuality) -> ResolvedQuality {
    let caps = AaCapabilities::query(ctx);
    let r = q.resolved(&caps);
    assert!(caps.supports_samples(r.aa.mode.samples()), "{q:?}: {r:?}");
    r
}

struct Frames {
    minimum: Shot,
    high: Shot,
    bilinear: Shot,
    min_settings: QualitySettings,
}

/// The Minimum, High and Minimum-with-bilinear frames of the same scene,
/// tick and camera (rendered once per process).
fn frames(ctx: &GpuContext) -> &'static Frames {
    static F: OnceLock<Frames> = OnceLock::new();
    F.get_or_init(|| {
        let min = resolved(ctx, RenderQuality::Minimum);
        let high = resolved(ctx, RenderQuality::High);
        let minimum = render(ctx, &min.settings, OUT);
        let high_shot = render(ctx, &high.settings, OUT);
        assert_eq!(minimum.aa, min.aa.mode);
        assert_eq!(high_shot.aa, high.aa.mode);
        let mut bil = min.settings;
        bil.upscale.upscaler = Upscaler::Bilinear;
        let bilinear = render(ctx, &bil, OUT);
        save_ldr("minimum", &minimum.ldr);
        save_ldr("high", &high_shot.ldr);
        save_ldr("minimum_bilinear", &bilinear.ldr);
        save_diff(
            "diff_minimum_high_x4",
            &luma(&minimum.ldr),
            &luma(&high_shot.ldr),
        );
        save_diff(
            "diff_minimum_bilinear_x4",
            &luma(&minimum.ldr),
            &luma(&bilinear.ldr),
        );
        Frames {
            minimum,
            high: high_shot,
            bilinear,
            min_settings: min.settings,
        }
    })
}

// ------------------------------------------------------------ edge regions

fn region(x0: f64, y0: f64, x1: f64, y1: f64) -> Region {
    Region {
        x0: x0.floor().max(0.0) as usize,
        y0: y0.floor().max(0.0) as usize,
        x1: x1.ceil().max(0.0) as usize,
        y1: y1.ceil().max(0.0) as usize,
    }
    .clamped(OUT.0 as usize, OUT.1 as usize)
}

/// The ball silhouette's four edge regions (top, bottom: columns; left,
/// right: rows), each the 90° arc where the silhouette is within 45° of
/// the scan's crossing direction, plus 8 px across the edge.
fn ball_regions() -> Vec<(String, Region, Scan)> {
    let cam = camera(OUT);
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for i in 0..=64 {
        let th = std::f32::consts::PI * i as f32 / 64.0;
        for j in 0..128 {
            let ph = std::f32::consts::TAU * j as f32 / 128.0;
            let p = [
                BALL_C[0] + BALL_R * th.sin() * ph.cos(),
                BALL_C[1] + BALL_R * th.sin() * ph.sin(),
                BALL_C[2] + BALL_R * th.cos(),
            ];
            let (x, y) = project(&cam, OUT, p);
            x0 = x0.min(x);
            x1 = x1.max(x);
            y0 = y0.min(y);
            y1 = y1.max(y);
        }
    }
    let (cx, cy) = (0.5 * (x0 + x1), 0.5 * (y0 + y1));
    let (rx, ry) = (0.5 * (x1 - x0), 0.5 * (y1 - y0));
    println!(
        "[spec_kp235_gpu] ball silhouette centre ({cx:.1}, {cy:.1}) radii ({rx:.1}, {ry:.1}) px"
    );
    assert!(rx > 25.0 && ry > 25.0, "ball too small: {rx} x {ry}");
    let k = std::f64::consts::FRAC_1_SQRT_2;
    vec![
        (
            "ball top".into(),
            region(cx - k * rx, y0 - MARGIN, cx + k * rx, cy - k * ry + MARGIN),
            Scan::Columns,
        ),
        (
            "ball bottom".into(),
            region(cx - k * rx, cy + k * ry - MARGIN, cx + k * rx, y1 + MARGIN),
            Scan::Columns,
        ),
        (
            "ball left".into(),
            region(x0 - MARGIN, cy - k * ry, cx - k * rx + MARGIN, cy + k * ry),
            Scan::Rows,
        ),
        (
            "ball right".into(),
            region(cx + k * rx - MARGIN, cy - k * ry, x1 + MARGIN, cy + k * ry),
            Scan::Rows,
        ),
    ]
}

/// The guide's two long top edges, each cut into straight segments of at
/// most 160 px (inset 30 px from the bar's ends), each segment's bounding
/// box plus 8 px. The edges are closer to horizontal: columns.
fn guide_regions() -> Vec<(String, Region, Scan)> {
    let cam = camera(OUT);
    let mut out = Vec::new();
    // Top corners: far edge (+y side) 6 → 7, near edge (−y side) 4 → 5.
    for (name, a, b) in [("guide far", 6, 7), ("guide near", 4, 5)] {
        let pa = project(&cam, OUT, guide_corner(a));
        let pb = project(&cam, OUT, guide_corner(b));
        let slope = (pb.1 - pa.1) / (pb.0 - pa.0);
        assert!(
            slope.abs() < 0.5,
            "{name}: slope {slope} not near horizontal"
        );
        let (xa, xb) = (pa.0.min(pb.0) + 30.0, pa.0.max(pb.0) - 30.0);
        assert!(xb - xa > 300.0, "{name}: only {} px long", xb - xa);
        let pieces = ((xb - xa) / 160.0).ceil() as usize;
        let step = (xb - xa) / pieces as f64;
        let y_at = |x: f64| pa.1 + slope * (x - pa.0);
        for i in 0..pieces {
            let (u0, u1) = (xa + step * i as f64, xa + step * (i + 1) as f64);
            let (ya, yb) = (y_at(u0), y_at(u1));
            out.push((
                format!("{name} {i}"),
                region(u0, ya.min(yb) - MARGIN, u1, ya.max(yb) + MARGIN),
                Scan::Columns,
            ));
        }
    }
    out
}

// ------------------------------------------------------------------ tests

/// Measured: >=67 %, SSIM >= 0.90, stair-step <= 2. The Minimum frame is
/// shaded at `scene_size(output, render_scale)` (at least 67 % of each
/// output side, below 100 %) and upscaled to 1280x720; its luma SSIM
/// against the High frame of the same scene, tick and camera is at least
/// 0.90; and the ball silhouette and the guide edges show no stair-step
/// wider than 2 output pixels (tester's own metrics, brief definitions).
#[test]
fn kp235_minimum_meets_image_quality_floor() {
    let ctx = need_gpu!();
    let f = frames(ctx);
    // Shaded at the scaled size.
    let want = scene_size(OUT, f.min_settings.render_scale);
    assert_eq!(f.minimum.scene, want);
    assert!(
        f64::from(want.0) >= 0.67 * f64::from(OUT.0)
            && f64::from(want.1) >= 0.67 * f64::from(OUT.1),
        "Minimum shades {want:?} for {OUT:?}"
    );
    assert!(
        want.0 < OUT.0 && want.1 < OUT.1,
        "Minimum is not scaled: {want:?}"
    );
    assert_eq!(f.high.scene, OUT, "High shades at output size");
    assert_eq!(f.min_settings.upscale.upscaler, Upscaler::EdgeAdaptive);

    let (lm, lh) = (luma(&f.minimum.ldr), luma(&f.high.ldr));
    // The scene is really there (ball and guide visibly brighter than the
    // floor in the High frame).
    let max_h = lh.values.iter().cloned().fold(0.0, f64::max);
    let min_h = lh.values.iter().cloned().fold(255.0, f64::min);
    assert!(max_h - min_h > 120.0, "flat High frame: {min_h}..{max_h}");

    let s = ssim(&lm, &lh);
    println!(
        "[spec_kp235_gpu] Minimum {:?} (aa {:?}) vs High {:?} (aa {:?}): luma SSIM {s:.4}",
        f.minimum.scene, f.minimum.aa, f.high.scene, f.high.aa
    );
    let mut failures = Vec::new();
    if s < 0.90 {
        failures.push(format!("SSIM {s:.4} < 0.90"));
    }
    for (name, r, scan) in ball_regions().into_iter().chain(guide_regions()) {
        let lines = match scan {
            Scan::Rows => r.y1 - r.y0,
            Scan::Columns => r.x1 - r.x0,
        };
        let (w, valid) = stair_step_width(&lm, &lh, r, scan);
        let (wh, _) = stair_step_width(&lh, &lh, r, scan);
        println!(
            "[spec_kp235_gpu] {name}: region {r:?} {scan:?}, {valid}/{lines} lines, \
             stair-step {w} px (High vs itself {wh})"
        );
        // The measure is not vacuous: most scan lines see exactly one
        // crossing in both frames.
        if valid * 10 < lines * 7 {
            failures.push(format!("{name}: only {valid}/{lines} usable scan lines"));
        }
        if w > 2 {
            failures.push(format!("{name}: stair-step {w} px > 2"));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// The widest stair-step of `test` against `reference` over every ball and
/// guide region, with the region's name.
fn widest_step(test: &Luma, reference: &Luma) -> (usize, String) {
    ball_regions()
        .into_iter()
        .chain(guide_regions())
        .map(|(name, r, scan)| (stair_step_width(test, reference, r, scan).0, name))
        .max()
        .unwrap()
}

/// Measured (instrument control on a real render, R12 analytic order): the
/// stair-step measure detects plain aliasing in this scene. The High
/// preset rendered with anti-aliasing off at full output resolution (no
/// upscaling involved) shows stair-steps wider than 2 px against the High
/// frame, so a pass of the image-quality floor is not vacuous. Also prints,
/// for information only, the widths of Minimum variants (other AA modes,
/// bilinear upscale).
#[test]
fn kp235_stair_step_control_detects_aliasing() {
    let ctx = need_gpu!();
    let f = frames(ctx);
    let lh = luma(&f.high.ldr);
    let mut aliased = resolved(ctx, RenderQuality::High).settings;
    aliased.post.aa = AaMode::Off;
    let shot = render(ctx, &aliased, OUT);
    assert_eq!(shot.scene, OUT);
    save_ldr("control_high_aa_off", &shot.ldr);
    let (w, name) = widest_step(&luma(&shot.ldr), &lh);
    println!("[spec_kp235_gpu] control High with AA off: widest stair-step {w} px ({name})");
    assert!(
        w > 2,
        "aliased full-resolution edges must be detected, got {w}"
    );
    // Information only (no assertion): the widest stair-step of the
    // Minimum preset and of Minimum variants (other AA modes, bilinear
    // upscale), to show what the floor needs.
    let report = |what: &str, img: &LdrImage| {
        let (w, name) = widest_step(&luma(img), &lh);
        println!(
            "[spec_kp235_gpu] info: {what}: widest stair-step {w} px ({name}); SSIM {:.4}",
            ssim(&luma(img), &lh)
        );
    };
    report("Minimum preset", &f.minimum.ldr);
    report("High with AA off (control)", &shot.ldr);
    let caps = AaCapabilities::query(ctx);
    for (mode, upscaler, file) in [
        (
            AaMode::PostAa,
            Upscaler::EdgeAdaptive,
            "info_minimum_post_aa",
        ),
        (AaMode::Msaa4, Upscaler::EdgeAdaptive, "info_minimum_msaa4"),
        (
            AaMode::Msaa4,
            Upscaler::Bilinear,
            "info_minimum_msaa4_bilinear",
        ),
    ] {
        if caps.check(mode).is_err() {
            continue;
        }
        let mut s = f.min_settings;
        s.post.aa = mode;
        s.upscale.upscaler = upscaler;
        let shot = render(ctx, &s, OUT);
        save_ldr(file, &shot.ldr);
        report(
            &format!("Minimum with {} and {upscaler:?}", mode.label()),
            &shot.ldr,
        );
    }
}

/// Minimum target, "must not be pixelated": the Minimum frame comes from
/// the edge-adaptive path, so it is not byte-identical to a plain bilinear
/// upscale of the same scene (same scene size, same everything else).
#[test]
fn kp235_minimum_uses_edge_adaptive_upscale() {
    let ctx = need_gpu!();
    let f = frames(ctx);
    assert_eq!(f.bilinear.scene, f.minimum.scene);
    let differing = f
        .minimum
        .ldr
        .pixels
        .iter()
        .zip(&f.bilinear.ldr.pixels)
        .filter(|(a, b)| a != b)
        .count();
    println!("[spec_kp235_gpu] Minimum vs bilinear upscale: {differing} pixels differ");
    assert!(
        differing > 0,
        "the Minimum frame equals the bilinear upscale byte for byte"
    );
    // Both still show the same scene.
    let s = ssim(&luma(&f.minimum.ldr), &luma(&f.bilinear.ldr));
    println!("[spec_kp235_gpu] SSIM Minimum vs bilinear: {s:.4}");
    assert!(s > 0.8, "{s}");
}

/// MSAA fallback with reason, on the real device: Ultra resolved against
/// `AaCapabilities::query` never applies an unsupported MSAA count, carries
/// a reason exactly when MSAA 8x is unsupported (then falling back to the
/// next lower supported count), and a frame renders with the resolved
/// settings. Every other preset resolves to a supported count and renders
/// too.
#[test]
fn kp235_ultra_resolves_on_this_adapter() {
    let ctx = need_gpu!();
    let caps = AaCapabilities::query(ctx);
    println!(
        "[spec_kp235_gpu] adapter MSAA counts: {:?}",
        caps.supported_sample_counts()
    );
    let r = RenderQuality::Ultra.resolved(&caps);
    assert_eq!(r.aa.requested, AaMode::Msaa8);
    assert!(caps.supports_samples(r.aa.mode.samples()), "{r:?}");
    assert_eq!(r.settings.post.aa, r.aa.mode);
    let has8 = caps.supports_samples(8);
    assert_eq!(r.aa.reason.is_some(), !has8, "{r:?}");
    if has8 {
        assert_eq!(r.aa.mode, AaMode::Msaa8);
    } else {
        let want = [4u32, 2]
            .into_iter()
            .find(|c| caps.supports_samples(*c))
            .map_or(AaMode::Off, |c| AaMode::from_samples(c).unwrap());
        assert_eq!(r.aa.mode, want);
        let reason = r.aa.reason.clone().unwrap();
        assert!(reason.contains("MSAA 8x"), "{reason}");
        assert!(reason.contains(want.label()), "{reason}");
        println!("[spec_kp235_gpu] Ultra fallback reason: {reason}");
    }
    let mut expect = RenderQuality::Ultra.settings();
    expect.post.aa = r.aa.mode;
    assert_eq!(r.settings, expect);
    let out = (320, 180);
    for q in RenderQuality::ALL {
        let r = resolved(ctx, q);
        let shot = render(ctx, &r.settings, out);
        assert_eq!(shot.aa, r.aa.mode, "{q:?}");
        assert_eq!(
            shot.scene,
            scene_size(out, r.settings.render_scale),
            "{q:?}"
        );
        let l = luma(&shot.ldr);
        let max = l.values.iter().cloned().fold(0.0, f64::max);
        assert!(max > 100.0, "{q:?}: frame is dark ({max})");
        if q == RenderQuality::Ultra {
            save_ldr("ultra_320x180", &shot.ldr);
        }
    }
}
