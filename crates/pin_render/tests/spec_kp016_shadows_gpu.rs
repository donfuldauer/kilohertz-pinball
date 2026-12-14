//! #96 KP-016 independent spec tests (GPU): analytic image checks of ball
//! contact shadows and the PCF shadow map of the room key light
//! (REQ-VIS-004, docs/SPEC.md §7.4: "shadows from the room key light and the
//! GI onto the playfield (the ball casts a visible contact shadow)").
//!
//! Issue acceptance (verbatim):
//! - "The region under a ball lit from straight above is ≥ 30 % darker than
//!   a reference region with a smooth falloff."
//! - "A box between the key light and the floor casts a shadow whose edge
//!   lies within 2 px of the analytic projection at 1080p."
//! - "Shadows off is byte-identical to today."
//!
//! Image policy D30 step (a) only: analytic pixel assertions (region means,
//! luminance ratios, edge positions computed from the camera maths); no
//! stored snapshots.
//!
//! Written from the brief alone (black box). World frame z up, metres. All
//! lit scenes use `Environment::BLACK` unless a test says otherwise, so only
//! the key light (and the contact term) lights the scene, and white Lambert
//! materials (`MaterialParams::lambert([1.0; 3])`) so luminance is
//! proportional to the light reaching the surface.
//!
//! Without an adapter every test prints a SKIP note and passes, unless
//! `PIN_REQUIRE_GPU=1`.
#![cfg(feature = "gpu-tests")]
#![allow(clippy::needless_range_loop)]

use std::sync::OnceLock;

use pin_render::gpu::{GpuContext, context_for_tests};
use pin_render::pbr::math::{IDENTITY, Mat4, scale_translation, translation};
use pin_render::pbr::{
    DrawItem, Environment, FrameDesc, HdrImage, KeyLight, MAX_SHADOW_SPHERES, MaterialKind,
    MaterialParams, MeshGeometry, MeshId, PbrCamera, PbrRenderer, PointLight, ShadowFilter,
    ShadowSettings, ShadowSphere,
};

fn gpu() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("spec_kp016_shadows_gpu"))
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

// ---------------------------------------------------------------------------
// Maths and camera helpers
// ---------------------------------------------------------------------------

type V3 = [f32; 3];

/// Ball radius (metres) used throughout (brief: 0.0135 m).
const R: f32 = 0.0135;
/// Key-light irradiance (brief: 3.0).
const E: f32 = 3.0;

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn norm(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    [a[0] / l, a[1] / l, a[2] / l]
}

fn lum(p: [f32; 4]) -> f32 {
    0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
}

/// A camera plus the image size it renders at.
struct View {
    cam: PbrCamera,
    w: u32,
    h: u32,
}

impl View {
    #[allow(clippy::too_many_arguments)]
    fn new(eye: V3, target: V3, up: V3, fov_deg: f32, w: u32, h: u32, near: f32, far: f32) -> View {
        View {
            cam: PbrCamera::look_at(
                eye,
                target,
                up,
                fov_deg.to_radians(),
                w as f32 / h as f32,
                near,
                far,
            ),
            w,
            h,
        }
    }

    /// World direction through the centre of pixel (`x`, `y`) (row 0 at
    /// the top), from the camera's public view matrix and field of view.
    fn ray(&self, x: u32, y: u32) -> V3 {
        let cam = &self.cam;
        let t = (0.5 * cam.fov_y).tan();
        let nx = (2.0 * (x as f32 + 0.5) / self.w as f32 - 1.0) * t * cam.aspect;
        let ny = (1.0 - 2.0 * (y as f32 + 0.5) / self.h as f32) * t;
        let v = &cam.view;
        let s = [v[0][0], v[1][0], v[2][0]];
        let u = [v[0][1], v[1][1], v[2][1]];
        let f = [-v[0][2], -v[1][2], -v[2][2]];
        norm([
            s[0] * nx + u[0] * ny + f[0],
            s[1] * nx + u[1] * ny + f[1],
            s[2] * nx + u[2] * ny + f[2],
        ])
    }

    /// World point on the floor (z = 0) seen through the centre of pixel
    /// (`x`, `y`).
    fn floor_point(&self, x: u32, y: u32) -> V3 {
        let d = self.ray(x, y);
        let e = self.cam.eye;
        let t = -e[2] / d[2];
        [e[0] + t * d[0], e[1] + t * d[1], 0.0]
    }

    /// Continuous pixel coordinates of a world point (pixel `i` spans
    /// `[i, i + 1)`, so its centre is `i + 0.5`), with the camera's own
    /// view-projection matrix (column-major `m[column][row]`).
    fn project(&self, p: V3) -> (f32, f32) {
        let m: Mat4 = self.cam.view_proj();
        let c: [f32; 4] =
            core::array::from_fn(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r]);
        let (nx, ny) = (c[0] / c[3], c[1] / c[3]);
        (
            (nx + 1.0) * 0.5 * self.w as f32,
            (1.0 - ny) * 0.5 * self.h as f32,
        )
    }

    /// Whether the ray through pixel (`x`, `y`) passes within `radius` of
    /// `center` in front of the camera (i.e. could see the ball).
    fn ray_hits_sphere(&self, x: u32, y: u32, center: V3, radius: f32) -> bool {
        let d = self.ray(x, y);
        let oc = sub(center, self.cam.eye);
        let along = dot(oc, d);
        if along <= 0.0 {
            return false;
        }
        let perp2 = dot(oc, oc) - along * along;
        perp2 < radius * radius
    }
}

fn white() -> MaterialParams {
    MaterialParams::lambert([1.0; 3])
}

fn opaque(mesh: MeshId, model: Mat4) -> DrawItem {
    DrawItem {
        mesh,
        model,
        material: white(),
        transparent: false,
        emission: 0.0,
        double_sided: false,
    }
}

/// An axis-aligned box mesh `lo..hi` with outward normals and
/// counter-clockwise winding seen from outside.
fn box_mesh(lo: V3, hi: V3) -> MeshGeometry {
    let mut positions = Vec::new();
    let mut normals = Vec::new();
    let mut indices = Vec::new();
    // Each face: normal and its four corners (CCW seen from outside).
    let (x0, y0, z0, x1, y1, z1) = (lo[0], lo[1], lo[2], hi[0], hi[1], hi[2]);
    let faces: [(V3, [V3; 4]); 6] = [
        (
            [1.0, 0.0, 0.0],
            [[x1, y0, z0], [x1, y1, z0], [x1, y1, z1], [x1, y0, z1]],
        ),
        (
            [-1.0, 0.0, 0.0],
            [[x0, y1, z0], [x0, y0, z0], [x0, y0, z1], [x0, y1, z1]],
        ),
        (
            [0.0, 1.0, 0.0],
            [[x1, y1, z0], [x0, y1, z0], [x0, y1, z1], [x1, y1, z1]],
        ),
        (
            [0.0, -1.0, 0.0],
            [[x0, y0, z0], [x1, y0, z0], [x1, y0, z1], [x0, y0, z1]],
        ),
        (
            [0.0, 0.0, 1.0],
            [[x0, y0, z1], [x1, y0, z1], [x1, y1, z1], [x0, y1, z1]],
        ),
        (
            [0.0, 0.0, -1.0],
            [[x0, y1, z0], [x1, y1, z0], [x1, y0, z0], [x0, y0, z0]],
        ),
    ];
    for (n, c) in faces {
        // Winding check: (c1 - c0) x (c2 - c0) points along n.
        let a = sub(c[1], c[0]);
        let b = sub(c[2], c[0]);
        let cr = [
            a[1] * b[2] - a[2] * b[1],
            a[2] * b[0] - a[0] * b[2],
            a[0] * b[1] - a[1] * b[0],
        ];
        assert!(dot(cr, n) > 0.0, "box face winding for normal {n:?}");
        let base = positions.len() as u32;
        positions.extend_from_slice(&c);
        normals.extend_from_slice(&[n; 4]);
        indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    MeshGeometry {
        positions,
        normals,
        indices,
    }
}

fn render(
    ctx: &GpuContext,
    renderer: &mut PbrRenderer,
    view: &View,
    draws: &[DrawItem],
    lights: &[PointLight],
    env: Environment,
) -> HdrImage {
    let mut frame = FrameDesc::new(&view.cam, lights, draws);
    frame.environment = env;
    frame.clear = [0.0, 0.0, 0.0, 1.0];
    let img = renderer.render_to_image(ctx, &frame).expect("render");
    assert_eq!((img.width, img.height), (view.w, view.h));
    for (i, p) in img.pixels.iter().enumerate() {
        assert!(
            p.iter().all(|c| c.is_finite() && *c >= 0.0),
            "pixel {i} = {p:?} is not finite and non-negative"
        );
    }
    img
}

fn mean_lum(img: &HdrImage, px: &[(u32, u32)]) -> f64 {
    assert!(!px.is_empty(), "empty pixel region");
    let s: f64 = px.iter().map(|&(x, y)| f64::from(lum(img.at(x, y)))).sum();
    s / px.len() as f64
}

fn enabled(filter: ShadowFilter, map_size: u32) -> ShadowSettings {
    ShadowSettings {
        enabled: true,
        filter,
        map_size,
        ..ShadowSettings::OFF
    }
}

fn key(direction: V3, center: V3, radius: f32) -> KeyLight {
    KeyLight {
        direction,
        color: [1.0; 3],
        irradiance: E,
        center,
        radius,
    }
}

// ---------------------------------------------------------------------------
// Ball contact shadow scene (tests 4, 5, 11)
// ---------------------------------------------------------------------------

/// Ball scene camera: 512 x 512, tilted 35 degrees from vertical, on the -y
/// side, 0.3 m from a target 3 ball radii in front of (-y of) the ball.
///
/// A camera straight above would hide the floor under the ball behind the
/// ball itself, so (brief option 1) the camera is tilted: from 35 degrees
/// the floor strip under the ball's camera-facing half, between about
/// 0.52 r and r from the contact point, is visible below the ball's
/// silhouette (pixels whose ray passes within 1.03 r of the centre are
/// excluded, so no measured pixel is the ball).
fn ball_view() -> View {
    let tilt = 35f32.to_radians();
    let target = [0.0, -3.0 * R, 0.0];
    let d = 0.3;
    let eye = [
        target[0],
        target[1] - d * tilt.sin(),
        target[2] + d * tilt.cos(),
    ];
    View::new(eye, target, [0.0, 0.0, 1.0], 30.0, 512, 512, 0.05, 2.0)
}

const BALL_C: V3 = [0.0, 0.0, R];

struct BallScene {
    renderer: PbrRenderer,
    floor: MeshId,
    ball: MeshId,
}

fn ball_scene(ctx: &GpuContext, w: u32, h: u32) -> BallScene {
    let mut renderer = PbrRenderer::new(ctx, w, h).expect("renderer");
    let floor = renderer
        .upload_mesh(&MeshGeometry::quad(1.0))
        .expect("floor");
    let ball = renderer
        .upload_mesh(&MeshGeometry::uv_sphere(R, 64, 48))
        .expect("ball");
    BallScene {
        renderer,
        floor,
        ball,
    }
}

/// Floor pixels of the ball view whose floor point satisfies `keep` and
/// whose ray does not come within 1.03 r of the ball centre.
fn floor_pixels(view: &View, keep: impl Fn(V3) -> bool) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for y in 0..view.h {
        for x in 0..view.w {
            if view.ray_hits_sphere(x, y, BALL_C, 1.03 * R) {
                continue;
            }
            if keep(view.floor_point(x, y)) {
                out.push((x, y));
            }
        }
    }
    out
}

/// The region "under the ball": the visible floor directly below the ball's
/// camera-facing half, |x| <= 0.3 r, -0.95 r <= y <= -0.62 r.
fn under_region(view: &View) -> Vec<(u32, u32)> {
    let px = floor_pixels(view, |p| {
        p[0].abs() <= 0.3 * R && (-0.95 * R..=-0.62 * R).contains(&p[1])
    });
    assert!(px.len() >= 30, "under-ball region has only {} px", px.len());
    px
}

/// The reference region: floor around (0, -5 r) with half size 0.4 r.
fn reference_region(view: &View) -> Vec<(u32, u32)> {
    let px = floor_pixels(view, |p| {
        p[0].abs() <= 0.4 * R && (p[1] + 5.0 * R).abs() <= 0.4 * R
    });
    assert!(px.len() >= 30, "reference region has only {} px", px.len());
    px
}

fn render_ball(sc: &mut BallScene, ctx: &GpuContext, view: &View, s: ShadowSettings) -> HdrImage {
    sc.renderer.set_shadow_settings(s);
    sc.renderer
        .set_key_light(Some(key([0.0, 0.0, -1.0], [0.0, 0.0, 0.0], 0.15)));
    sc.renderer.set_contact_spheres(&[ShadowSphere {
        center: BALL_C,
        radius: R,
    }]);
    let draws = [
        opaque(sc.floor, scale_translation(1.0, [0.0, 0.0, 0.0])),
        opaque(sc.ball, translation(BALL_C)),
    ];
    render(ctx, &mut sc.renderer, view, &draws, &[], Environment::BLACK)
}

/// REQ-VIS-004, issue acceptance 1 (brief test 4): a white ball resting on
/// a white floor, key light straight down (irradiance 3), shadows and
/// contact shadows on: the floor directly under the ball is at least 30 %
/// darker than a reference region 5 ball radii away. With shadows disabled
/// (key light still set) the two regions are equal within 1 %, and the
/// reference matches the analytic E / pi of a white Lambert floor.
#[test]
fn req_vis_004_ball_contact_shadow_is_at_least_30_percent_darker() {
    let ctx = need_gpu!();
    let view = ball_view();
    let mut sc = ball_scene(ctx, view.w, view.h);
    let under = under_region(&view);
    let reference = reference_region(&view);

    let on = render_ball(&mut sc, ctx, &view, enabled(ShadowFilter::Pcf3x3, 2048));
    let (u, r) = (mean_lum(&on, &under), mean_lum(&on, &reference));
    println!(
        "shadows on: under {u:.4}, reference {r:.4}, ratio {:.3}",
        u / r
    );
    assert!(r > 0.5, "reference region is not lit: {r}");
    assert!(
        u <= 0.70 * r,
        "under-ball region {u:.4} is not >= 30 % darker than reference {r:.4} (ratio {:.3})",
        u / r
    );

    let off = render_ball(
        &mut sc,
        ctx,
        &view,
        ShadowSettings {
            enabled: false,
            ..enabled(ShadowFilter::Pcf3x3, 2048)
        },
    );
    let (u0, r0) = (mean_lum(&off, &under), mean_lum(&off, &reference));
    println!("shadows off: under {u0:.4}, reference {r0:.4}");
    assert!(
        (u0 / r0 - 1.0).abs() <= 0.01,
        "with shadows disabled the regions differ: {u0:.4} vs {r0:.4}"
    );
    let analytic = f64::from(E) / std::f64::consts::PI;
    assert!(
        (r0 / analytic - 1.0).abs() <= 0.04,
        "unshadowed floor {r0:.4} vs analytic E/pi {analytic:.4}"
    );
    assert!(
        (r / r0 - 1.0).abs() <= 0.01,
        "reference region changed with shadows on: {r:.4} vs {r0:.4}"
    );
}

/// REQ-VIS-004, issue acceptance 1 "with a smooth falloff" (brief test 5):
/// along the floor ray from the shadow under the ball outward (the image
/// column through x = 0, walking toward the camera), luminance is
/// non-decreasing within 1 % noise, no adjacent pixel step exceeds 15 % of
/// the unshadowed luminance, and it reaches 98 % of the reference
/// luminance within 6 ball radii.
#[test]
fn req_vis_004_ball_contact_shadow_falls_off_smoothly() {
    let ctx = need_gpu!();
    let view = ball_view();
    let mut sc = ball_scene(ctx, view.w, view.h);
    let reference = reference_region(&view);
    let img = render_ball(&mut sc, ctx, &view, enabled(ShadowFilter::Pcf3x3, 2048));
    let l_ref = mean_lum(&img, &reference) as f32;

    let x = view.w / 2;
    // (floor y, luminance) from the ball's silhouette outward.
    let mut ray: Vec<(f32, f32)> = Vec::new();
    for y in 0..view.h {
        if view.ray_hits_sphere(x, y, BALL_C, 1.03 * R) {
            continue;
        }
        let p = view.floor_point(x, y);
        if p[1] >= 0.0 || p[1] < -6.5 * R {
            continue;
        }
        ray.push((p[1], lum(img.at(x, y))));
    }
    assert!(ray.len() > 50, "falloff ray has only {} px", ray.len());
    // Walk outward: from the floor nearest the contact point to -6.5 r.
    ray.sort_by(|a, b| b.0.total_cmp(&a.0));
    println!(
        "falloff: start y = {:.2} r, L = {:.3} L_ref; {} px",
        ray[0].0 / R,
        ray[0].1 / l_ref,
        ray.len()
    );
    assert!(
        ray[0].1 <= 0.7 * l_ref,
        "the ray does not start in the shadow: {} vs {l_ref}",
        ray[0].1
    );
    for w in ray.windows(2) {
        let ((ya, la), (yb, lb)) = (w[0], w[1]);
        assert!(
            lb >= la - 0.01 * l_ref,
            "luminance decreases outward at y = {:.3} r -> {:.3} r: {la:.4} -> {lb:.4}",
            ya / R,
            yb / R
        );
        assert!(
            (lb - la).abs() <= 0.15 * l_ref,
            "step at y = {:.3} r -> {:.3} r is {:.1} % of the unshadowed luminance",
            ya / R,
            yb / R,
            100.0 * (lb - la).abs() / l_ref
        );
    }
    for &(y, l) in &ray {
        if y <= -6.0 * R {
            assert!(
                l >= 0.98 * l_ref,
                "at y = {:.2} r luminance {l:.4} < 98 % of reference {l_ref:.4}",
                y / R
            );
        }
    }
}

/// REQ-VIS-004 (brief test 11): the contact term has finite reach: a ball
/// 8 radii away from the measured floor region (key light vertical) leaves
/// that region within 1 % of the no-ball render. Run under
/// `Environment::BLACK` and under `Environment::STUDIO` (so the ambient
/// contact-occlusion term is exercised too).
#[test]
fn req_vis_004_far_ball_does_not_darken() {
    let ctx = need_gpu!();
    let view = View::new(
        [0.0, 0.0, 0.3],
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        30.0,
        256,
        256,
        0.05,
        2.0,
    );
    let mut sc = ball_scene(ctx, view.w, view.h);
    let far_c = [8.0 * R, 0.0, R];
    let mut region = Vec::new();
    for y in 0..view.h {
        for x in 0..view.w {
            let p = view.floor_point(x, y);
            if p[0] * p[0] + p[1] * p[1] <= R * R {
                region.push((x, y));
            }
        }
    }
    assert!(region.len() > 100, "region has {} px", region.len());
    sc.renderer
        .set_shadow_settings(enabled(ShadowFilter::Pcf3x3, 2048));
    sc.renderer
        .set_key_light(Some(key([0.0, 0.0, -1.0], [0.0, 0.0, 0.0], 0.15)));
    for env in [Environment::BLACK, Environment::STUDIO] {
        sc.renderer.set_contact_spheres(&[ShadowSphere {
            center: far_c,
            radius: R,
        }]);
        let with = render(
            ctx,
            &mut sc.renderer,
            &view,
            &[
                opaque(sc.floor, IDENTITY),
                opaque(sc.ball, translation(far_c)),
            ],
            &[],
            env,
        );
        sc.renderer.set_contact_spheres(&[]);
        let without = render(
            ctx,
            &mut sc.renderer,
            &view,
            &[opaque(sc.floor, IDENTITY)],
            &[],
            env,
        );
        let (a, b) = (mean_lum(&with, &region), mean_lum(&without, &region));
        println!("far ball: with {a:.5}, without {b:.5}");
        assert!(b > 0.1, "region not lit: {b}");
        assert!(
            (a / b - 1.0).abs() <= 0.01,
            "a ball 8 radii away changed the region by {:.2} %",
            100.0 * (a / b - 1.0)
        );
    }
}

// ---------------------------------------------------------------------------
// Box shadow-map scene at 1080p (tests 6-9)
// ---------------------------------------------------------------------------

const BOX_LO: V3 = [-0.10, -0.10, 0.0];
const BOX_HI: V3 = [0.10, 0.10, 0.10];
/// Light travel direction before normalisation (brief: [0.5, 0, -1]).
const BOX_LIGHT: V3 = [0.5, 0.0, -1.0];
/// Analytic far shadow edge on the floor: x_top + height * dx / (-dz).
const X_EDGE: f32 = BOX_HI[0] + (BOX_HI[2] - BOX_LO[2]) * BOX_LIGHT[0] / -BOX_LIGHT[2];

/// 1920 x 1080 camera 1 m straight above (0.05, 0, 0), +x right, +y up in
/// the image, vertical field of view showing 0.30 m of floor (horizontal
/// 0.533 m), i.e. about 3.6 px per mm on the floor.
fn box_view() -> View {
    let fov = 2.0 * (0.15f32).atan();
    View::new(
        [0.05, 0.0, 1.0],
        [0.05, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        fov.to_degrees(),
        1920,
        1080,
        0.5,
        2.0,
    )
}

struct BoxScene {
    renderer: PbrRenderer,
    floor: MeshId,
    cube: MeshId,
}

fn box_scene(ctx: &GpuContext) -> BoxScene {
    let mut renderer = PbrRenderer::new(ctx, 1920, 1080).expect("renderer");
    let floor = renderer
        .upload_mesh(&MeshGeometry::quad(1.0))
        .expect("floor");
    let cube = renderer
        .upload_mesh(&box_mesh(BOX_LO, BOX_HI))
        .expect("box");
    BoxScene {
        renderer,
        floor,
        cube,
    }
}

fn box_key() -> KeyLight {
    key(norm(BOX_LIGHT), [0.0, 0.0, 0.05], 0.5)
}

fn render_box(
    sc: &mut BoxScene,
    ctx: &GpuContext,
    view: &View,
    s: ShadowSettings,
    with_box: bool,
) -> HdrImage {
    sc.renderer.set_shadow_settings(s);
    sc.renderer.set_key_light(Some(box_key()));
    sc.renderer.set_contact_spheres(&[]);
    let mut draws = vec![opaque(sc.floor, scale_translation(1.5, [0.0; 3]))];
    if with_box {
        draws.push(opaque(sc.cube, IDENTITY));
    }
    render(ctx, &mut sc.renderer, view, &draws, &[], Environment::BLACK)
}

/// Per-column mean luminance over rows 440..640 (floor y within about
/// +-28 mm, well inside the box's y extent), for the columns whose floor x
/// lies in `x0..x1`. Returns (pixel-centre column coordinate, luminance).
fn column_profile(img: &HdrImage, view: &View, x0: f32, x1: f32) -> Vec<(f32, f32)> {
    let mut out = Vec::new();
    for x in 0..view.w {
        let px = view.floor_point(x, view.h / 2)[0];
        if px < x0 || px > x1 {
            continue;
        }
        let mut s = 0.0f64;
        for y in 440..640 {
            s += f64::from(lum(img.at(x, y)));
        }
        out.push((x as f32 + 0.5, (s / 200.0) as f32));
    }
    out
}

/// Measured shadow edge of one render.
struct Edge {
    /// Column (pixel coordinates) of the 50 % crossing.
    c50: f32,
    /// 10 %-90 % width in pixels.
    width: f32,
    lit: f32,
    shadow: f32,
}

/// First crossing of `level` (normalised 0 = shadow, 1 = lit) walking from
/// the shadow side to the lit side, linearly interpolated between pixel
/// centres.
fn crossing(profile: &[(f32, f32)], lo: f32, hi: f32, level: f32) -> f32 {
    let n = |v: f32| (v - lo) / (hi - lo);
    for w in profile.windows(2) {
        let (a, b) = (n(w[0].1), n(w[1].1));
        if a < level && b >= level {
            return w[0].0 + (level - a) / (b - a) * (w[1].0 - w[0].0);
        }
    }
    panic!("profile never crosses {level}");
}

fn measure_edge(img: &HdrImage, view: &View) -> Edge {
    let mean = |p: &[(f32, f32)]| p.iter().map(|v| v.1).sum::<f32>() / p.len() as f32;
    let shadow = mean(&column_profile(img, view, 0.115, 0.135));
    let lit = mean(&column_profile(img, view, 0.170, 0.195));
    assert!(
        lit > 0.5 && shadow < 0.5 * lit,
        "no shadow edge: lit {lit}, shadow {shadow}"
    );
    let prof = column_profile(img, view, 0.115, 0.195);
    let c10 = crossing(&prof, shadow, lit, 0.1);
    let c50 = crossing(&prof, shadow, lit, 0.5);
    let c90 = crossing(&prof, shadow, lit, 0.9);
    Edge {
        c50,
        width: c90 - c10,
        lit,
        shadow,
    }
}

/// Pixel column of the analytic edge and the pixels per millimetre on the
/// floor at the edge.
fn analytic_edge(view: &View) -> (f32, f32) {
    let (c, _) = view.project([X_EDGE, 0.0, 0.0]);
    let (c1, _) = view.project([X_EDGE + 0.001, 0.0, 0.0]);
    (c, c1 - c)
}

/// REQ-VIS-004, issue acceptance 2 (brief test 6): at 1920 x 1080 a 0.20 x
/// 0.20 x 0.10 m box on a white floor, key light travelling along
/// normalise([0.5, 0, -1]) (map 4096, footprint radius 0.5 m centred on the
/// box), casts a shadow whose 50 % edge lies within 2.0 px of the analytic
/// projection x = 0.10 + 0.10 * 0.5 = 0.15 m, for Hard, Pcf3x3 and Pcf5x5.
/// The shadow is dark and the lit floor matches E cos(theta) / pi.
#[test]
fn req_vis_004_box_shadow_edge_within_2px_of_analytic_at_1080p() {
    let ctx = need_gpu!();
    let view = box_view();
    let mut sc = box_scene(ctx);
    let (want, px_per_mm) = analytic_edge(&view);
    println!(
        "analytic edge x = {X_EDGE} m -> column {want:.3}; {px_per_mm:.3} px/mm ({:.3} mm/px)",
        1.0 / px_per_mm
    );
    assert!(px_per_mm >= 1.0, "1 px must be at most 1 mm of floor");
    let cos_l = -norm(BOX_LIGHT)[2];
    let lit_analytic = E * cos_l / std::f32::consts::PI;
    for filter in [
        ShadowFilter::Hard,
        ShadowFilter::Pcf3x3,
        ShadowFilter::Pcf5x5,
    ] {
        let img = render_box(&mut sc, ctx, &view, enabled(filter, 4096), true);
        let e = measure_edge(&img, &view);
        let err = e.c50 - want;
        println!(
            "{filter:?}: measured {:.3}, error {err:+.3} px, width {:.3} px, lit {:.4}, shadow {:.4}",
            e.c50, e.width, e.lit, e.shadow
        );
        assert!(
            err.abs() <= 2.0,
            "{filter:?}: edge at column {:.3}, analytic {want:.3} ({err:+.3} px)",
            e.c50
        );
        assert!(
            e.shadow <= 0.05 * e.lit,
            "{filter:?}: umbra not dark: {} vs lit {}",
            e.shadow,
            e.lit
        );
        assert!(
            (e.lit / lit_analytic - 1.0).abs() <= 0.04,
            "{filter:?}: lit floor {} vs analytic {lit_analytic}",
            e.lit
        );
    }
}

/// REQ-VIS-004 (brief test 7): PCF softens the edge without moving it: the
/// 10 %-90 % edge width satisfies Hard < Pcf3x3 < Pcf5x5, and the 50 %
/// crossing moves by at most 0.25 px between the three filters (map texel
/// no larger than 1 px: 4096 texels over 1 m is 0.244 mm, under 1 px of
/// about 0.28 mm).
#[test]
fn req_vis_004_pcf_widens_edge_without_moving_it() {
    let ctx = need_gpu!();
    let view = box_view();
    let mut sc = box_scene(ctx);
    let mut edges = Vec::new();
    for filter in [
        ShadowFilter::Hard,
        ShadowFilter::Pcf3x3,
        ShadowFilter::Pcf5x5,
    ] {
        let img = render_box(&mut sc, ctx, &view, enabled(filter, 4096), true);
        let e = measure_edge(&img, &view);
        println!("{filter:?}: c50 {:.3}, width {:.3} px", e.c50, e.width);
        edges.push(e);
    }
    assert!(
        edges[0].width < edges[1].width && edges[1].width < edges[2].width,
        "widths Hard {:.3}, Pcf3x3 {:.3}, Pcf5x5 {:.3} are not increasing",
        edges[0].width,
        edges[1].width,
        edges[2].width
    );
    for i in 0..3 {
        for j in i + 1..3 {
            let d = (edges[i].c50 - edges[j].c50).abs();
            assert!(
                d <= 0.25,
                "50 % crossing moved {d:.3} px between filters {i} and {j}"
            );
        }
    }
}

/// REQ-VIS-004 (brief test 8): the map_size knob: with Pcf3x3 and a 0.5 m
/// footprint radius, the edge is wider at map_size 256 than at 2048.
#[test]
fn req_vis_004_smaller_map_gives_wider_edge() {
    let ctx = need_gpu!();
    let view = box_view();
    let mut sc = box_scene(ctx);
    let small = measure_edge(
        &render_box(
            &mut sc,
            ctx,
            &view,
            enabled(ShadowFilter::Pcf3x3, 256),
            true,
        ),
        &view,
    );
    let large = measure_edge(
        &render_box(
            &mut sc,
            ctx,
            &view,
            enabled(ShadowFilter::Pcf3x3, 2048),
            true,
        ),
        &view,
    );
    println!(
        "map 256: width {:.3} px; map 2048: width {:.3} px",
        small.width, large.width
    );
    assert!(
        small.width > large.width,
        "edge at map 256 ({:.3} px) is not wider than at 2048 ({:.3} px)",
        small.width,
        large.width
    );
}

/// REQ-VIS-004 (brief test 9): the off switch: `ShadowSettings::OFF` with
/// the key light set casts no shadow: the floor columns through the box's
/// shadow position are uniform within 0.5 % and equal (within 0.5 %) the
/// lit floor of a floor-only render, which matches E cos(theta) / pi.
#[test]
fn req_vis_004_off_switch_casts_no_shadow() {
    let ctx = need_gpu!();
    let view = box_view();
    let mut sc = box_scene(ctx);
    let with_box = render_box(&mut sc, ctx, &view, ShadowSettings::OFF, true);
    let floor_only = render_box(&mut sc, ctx, &view, ShadowSettings::OFF, false);
    let prof = column_profile(&with_box, &view, 0.11, 0.30);
    assert!(prof.len() > 500, "profile has {} columns", prof.len());
    let mean = prof.iter().map(|v| v.1).sum::<f32>() / prof.len() as f32;
    for &(c, v) in &prof {
        assert!(
            (v / mean - 1.0).abs() <= 0.005,
            "column {c}: {v:.4} vs row mean {mean:.4} (shadow with OFF?)"
        );
    }
    let ref_prof = column_profile(&floor_only, &view, 0.11, 0.30);
    let ref_mean = ref_prof.iter().map(|v| v.1).sum::<f32>() / ref_prof.len() as f32;
    println!("OFF: box scene row {mean:.4}, floor-only {ref_mean:.4}");
    assert!(
        (mean / ref_mean - 1.0).abs() <= 0.005,
        "box scene row {mean:.4} vs floor-only {ref_mean:.4}"
    );
    let cos_l = -norm(BOX_LIGHT)[2];
    let analytic = E * cos_l / std::f32::consts::PI;
    assert!(
        (ref_mean / analytic - 1.0).abs() <= 0.04,
        "floor-only {ref_mean:.4} vs analytic E cos / pi {analytic:.4}"
    );
}

// ---------------------------------------------------------------------------
// Acne, determinism and API behaviour (tests 10, 12-14)
// ---------------------------------------------------------------------------

/// Top-down 512 x 512 view of the floor around the origin (0.27 m across).
fn top_view(n: u32) -> View {
    View::new(
        [0.0, 0.0, 0.5],
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        30.0,
        n,
        n,
        0.1,
        2.0,
    )
}

/// REQ-VIS-004 (brief test 10): no shadow acne: a flat floor only, key
/// light at 45 degrees elevation, map 2048, footprint radius 0.5 m, default
/// biases (`ShadowSettings::OFF` with `enabled: true`): a 200 x 200 pixel
/// patch has relative standard deviation below 1 %, no pixel below 90 % of
/// the mean, and the mean within 1 % of the same render with shadows off.
#[test]
fn req_vis_004_flat_floor_has_no_acne() {
    let ctx = need_gpu!();
    let view = top_view(512);
    let mut renderer = PbrRenderer::new(ctx, view.w, view.h).expect("renderer");
    let floor = renderer
        .upload_mesh(&MeshGeometry::quad(1.0))
        .expect("floor");
    renderer.set_key_light(Some(key(norm([1.0, 0.0, -1.0]), [0.0; 3], 0.5)));
    let draws = [opaque(floor, scale_translation(1.5, [0.0; 3]))];
    let patch: Vec<(u32, u32)> = (156..356)
        .flat_map(|y| (156..356).map(move |x| (x, y)))
        .collect();

    renderer.set_shadow_settings(ShadowSettings {
        enabled: true,
        ..ShadowSettings::OFF
    });
    let on = render(ctx, &mut renderer, &view, &draws, &[], Environment::BLACK);
    renderer.set_shadow_settings(ShadowSettings::OFF);
    let off = render(ctx, &mut renderer, &view, &draws, &[], Environment::BLACK);

    let mean = mean_lum(&on, &patch);
    let var = patch
        .iter()
        .map(|&(x, y)| (f64::from(lum(on.at(x, y))) - mean).powi(2))
        .sum::<f64>()
        / patch.len() as f64;
    let rsd = var.sqrt() / mean;
    let min = patch
        .iter()
        .map(|&(x, y)| f64::from(lum(on.at(x, y))))
        .fold(f64::INFINITY, f64::min);
    let off_mean = mean_lum(&off, &patch);
    println!("acne: mean {mean:.4}, rsd {rsd:.5}, min {min:.4}, off mean {off_mean:.4}");
    assert!(rsd < 0.01, "relative std {rsd:.5} >= 1 % (acne)");
    assert!(min >= 0.9 * mean, "pixel {min:.4} < 90 % of mean {mean:.4}");
    assert!(
        (mean / off_mean - 1.0).abs() <= 0.01,
        "shadowed floor mean {mean:.4} vs unshadowed {off_mean:.4}"
    );
}

/// The fixed scene of test 12: an opaque floor, a white Lambert sphere, a
/// chrome sphere, one transparent clear-acrylic sphere, two point lights,
/// default environment.
fn byte_scene(ctx: &GpuContext) -> (PbrRenderer, Vec<DrawItem>) {
    let mut r = PbrRenderer::new(ctx, 128, 128).expect("renderer");
    let floor = r.upload_mesh(&MeshGeometry::quad(1.0)).expect("floor");
    let sphere = r
        .upload_mesh(&MeshGeometry::uv_sphere(0.5, 48, 32))
        .expect("sphere");
    let draws = vec![
        opaque(floor, scale_translation(4.0, [0.0, 0.0, -0.5])),
        opaque(sphere, IDENTITY),
        DrawItem::new(
            sphere,
            scale_translation(0.4, [0.7, -0.3, -0.2]),
            MaterialKind::ChromeSteel,
        ),
        DrawItem::new(
            sphere,
            scale_translation(0.5, [-0.6, -0.6, -0.1]),
            MaterialKind::ClearAcrylic,
        ),
    ];
    assert!(
        draws[3].transparent,
        "the clear acrylic draw is transparent"
    );
    (r, draws)
}

fn byte_render(ctx: &GpuContext, r: &mut PbrRenderer, draws: &[DrawItem]) -> HdrImage {
    let view = View::new(
        [0.0, -3.0, 1.0],
        [0.0, 0.0, -0.2],
        [0.0, 0.0, 1.0],
        35.0,
        128,
        128,
        0.1,
        20.0,
    );
    let lights = [
        PointLight::new([-1.5, -2.5, 2.0], [1.0, 1.0, 1.0], 12.0, 50.0),
        PointLight::new([1.0, -1.0, 1.0], [1.0, 0.6, 0.3], 3.0, 10.0),
    ];
    let frame = FrameDesc::new(&view.cam, &lights, draws);
    r.render_to_image(ctx, &frame).expect("render")
}

fn assert_bit_equal(a: &HdrImage, b: &HdrImage, what: &str) {
    assert_eq!((a.width, a.height), (b.width, b.height), "{what}: size");
    for (i, (p, q)) in a.pixels.iter().zip(&b.pixels).enumerate() {
        for k in 0..4 {
            assert_eq!(
                p[k].to_bits(),
                q[k].to_bits(),
                "{what}: pixel {i} channel {k}: {} vs {}",
                p[k],
                q[k]
            );
        }
    }
}

/// REQ-VIS-004, issue acceptance 3 "Shadows off is byte-identical to today"
/// (brief test 12): a fixed scene (opaque and transparent draws, point
/// lights, default environment) rendered by a renderer that was never
/// configured is bit-identical (every f32 `to_bits`) to fresh renderers
/// configured with: OFF / no key light / no spheres; enabled with no key
/// light and no spheres; and a key light whose direction is zero or
/// non-finite (ignored), with shadows off and on.
#[test]
fn req_vis_004_shadows_off_is_byte_identical() {
    let ctx = need_gpu!();
    let (mut base_r, draws) = byte_scene(ctx);
    let base = byte_render(ctx, &mut base_r, &draws);
    assert!(
        base.pixels.iter().any(|p| lum(*p) > 0.05),
        "the fixed scene is lit"
    );

    let dead_key = |direction: V3| KeyLight {
        direction,
        color: [1.0; 3],
        irradiance: 3.0,
        center: [0.0; 3],
        radius: 2.0,
    };
    let on = ShadowSettings {
        enabled: true,
        ..ShadowSettings::OFF
    };
    let cases: [(&str, ShadowSettings, Option<KeyLight>); 9] = [
        ("OFF, no key light, no spheres", ShadowSettings::OFF, None),
        ("enabled, no key light, no spheres", on, None),
        (
            "OFF, zero-direction key light",
            ShadowSettings::OFF,
            Some(dead_key([0.0; 3])),
        ),
        (
            "OFF, NaN-direction key light",
            ShadowSettings::OFF,
            Some(dead_key([f32::NAN, 0.0, -1.0])),
        ),
        (
            "OFF, infinite-direction key light",
            ShadowSettings::OFF,
            Some(dead_key([0.0, f32::INFINITY, -1.0])),
        ),
        (
            "enabled, zero-direction key light",
            on,
            Some(dead_key([0.0; 3])),
        ),
        (
            "enabled, NaN-direction key light",
            on,
            Some(dead_key([0.0, 0.0, f32::NAN])),
        ),
        (
            "enabled, infinite-direction key light",
            on,
            Some(dead_key([f32::NEG_INFINITY, 0.0, -1.0])),
        ),
        (
            "Default settings, no key light",
            ShadowSettings::default(),
            None,
        ),
    ];
    for (what, s, k) in cases {
        let (mut r, draws) = byte_scene(ctx);
        r.set_shadow_settings(s);
        r.set_key_light(k);
        r.set_contact_spheres(&[]);
        let img = byte_render(ctx, &mut r, &draws);
        assert_bit_equal(&base, &img, what);
    }
}

/// REQ-VIS-004 (brief test 13): settings round-trip: a fresh renderer
/// reports `ShadowSettings::OFF`; `set_shadow_settings(s)` then
/// `shadow_settings() == s.clamped()` for in-range and out-of-range values.
#[test]
fn req_vis_004_settings_round_trip_through_renderer() {
    let ctx = need_gpu!();
    let mut r = PbrRenderer::new(ctx, 16, 16).expect("renderer");
    assert_eq!(r.shadow_settings(), ShadowSettings::OFF);
    let values = [
        ShadowSettings::OFF,
        ShadowSettings {
            enabled: true,
            map_size: 4096,
            filter: ShadowFilter::Pcf5x5,
            ..ShadowSettings::OFF
        },
        ShadowSettings {
            enabled: true,
            map_size: 3000,
            filter: ShadowFilter::Hard,
            depth_bias: -1.0,
            normal_bias: f32::NAN,
            contact_shadows: false,
            contact_strength: 2.5,
        },
        ShadowSettings {
            map_size: 1,
            depth_bias: f32::NAN,
            normal_bias: f32::INFINITY,
            contact_strength: f32::NAN,
            ..ShadowSettings::OFF
        },
        ShadowSettings {
            map_size: u32::MAX,
            contact_strength: -3.0,
            ..ShadowSettings::OFF
        },
    ];
    for s in values {
        r.set_shadow_settings(s);
        assert_eq!(r.shadow_settings(), s.clamped(), "round trip of {s:?}");
    }
}

/// REQ-VIS-004 (brief test 14): passing more than `MAX_SHADOW_SPHERES`
/// spheres does not panic and renders bit-identically to passing exactly
/// the first `MAX_SHADOW_SPHERES`. The first 16 lie far outside the view;
/// the 4 extra ones sit on the visible floor, and on their own they do
/// darken it (so dropping them is observable).
#[test]
fn req_vis_004_spheres_beyond_cap_are_ignored() {
    let ctx = need_gpu!();
    let view = View::new(
        [0.0, 0.0, 0.3],
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        30.0,
        128,
        128,
        0.05,
        2.0,
    );
    let mut spheres = Vec::new();
    for i in 0..MAX_SHADOW_SPHERES {
        let a = i as f32 * std::f32::consts::TAU / MAX_SHADOW_SPHERES as f32;
        spheres.push(ShadowSphere {
            center: [0.6 * a.cos(), 0.6 * a.sin(), R],
            radius: R,
        });
    }
    let extra = [
        [0.02, 0.02, R],
        [-0.02, 0.02, R],
        [0.02, -0.02, R],
        [-0.02, -0.02, R],
    ]
    .map(|center| ShadowSphere { center, radius: R });
    let mut all = spheres.clone();
    all.extend_from_slice(&extra);
    assert_eq!(all.len(), MAX_SHADOW_SPHERES + 4);

    let run = |set: &[ShadowSphere], env: Environment| -> HdrImage {
        let mut r = PbrRenderer::new(ctx, view.w, view.h).expect("renderer");
        let floor = r.upload_mesh(&MeshGeometry::quad(1.0)).expect("floor");
        r.set_shadow_settings(enabled(ShadowFilter::Pcf3x3, 2048));
        r.set_key_light(Some(key([0.0, 0.0, -1.0], [0.0; 3], 0.2)));
        r.set_contact_spheres(set);
        render(
            ctx,
            &mut r,
            &view,
            &[opaque(floor, scale_translation(2.0, [0.0; 3]))],
            &[],
            env,
        )
    };
    for env in [Environment::BLACK, Environment::STUDIO] {
        let capped = run(&all, env);
        let first = run(&spheres, env);
        assert_bit_equal(&first, &capped, "20 spheres vs the first 16");

        // Sanity: the extra spheres alone do darken the visible floor.
        let only_extra = run(&extra, env);
        let none = run(&[], env);
        let centre: Vec<(u32, u32)> = (0..view.h)
            .flat_map(|y| (0..view.w).map(move |x| (x, y)))
            .filter(|&(x, y)| {
                let p = view.floor_point(x, y);
                extra
                    .iter()
                    .any(|s| (p[0] - s.center[0]).hypot(p[1] - s.center[1]) <= 0.5 * R)
            })
            .collect();
        let (d, n) = (mean_lum(&only_extra, &centre), mean_lum(&none, &centre));
        println!("extra spheres alone: {d:.4} vs none {n:.4}");
        assert!(
            d < 0.9 * n,
            "the 4 extra spheres alone do not darken the floor under them ({d} vs {n})"
        );
    }
}
