//! Independent GPU image tests for #397 (KP-171), REQ-CAM-004 (SPEC §7.2) lighting half: with
//! an off-axis (Cabinet-style) projection, a point light near each screen edge lights the
//! same pixels as an unclustered brute-force reference.
//!
//! Image test policy D30: (a) analytic assertions on pixels first (patch lit, outside the
//! range exactly dark, patch centred on the projected light, mirrored light pairs give
//! mirrored profiles, analytic Lambert mean); then the brute-force reference comparison.
//! No snapshot is stored: the reference render is the oracle.
//!
//! Scene: a large unit-white diffuse quad (the playfield, z = 0, normal +z) seen from
//! `(0, 0, 1)` straight down with up = +y, black environment, no GI, black clear, only
//! point lights. The camera is `PbrCamera::look_at` with `proj[2][0]`, `proj[2][1]`
//! overwritten like the Cabinet preset does. With `a = proj[0][0]`, `b = proj[1][1]` and
//! shifts `sx`, `sy`, the visible window at depth `d` is `x/d in [(-1+sx)/a, (1+sx)/a]`,
//! `y/d in [(-1+sy)/b, (1+sy)/b]`.
//!
//! Reference: the same view and lights through a SYMMETRIC projection whose window is the
//! smallest symmetric window containing the off-axis one (scales `a' = a/(1+|sx|)`,
//! `b' = b/(1+|sy|)`, zero shift) on a `W(1+|sx|) x H(1+|sy|)` image, then cropped. Same
//! pixels per metre in both, so the crop is pixel exact: horizontally the crop starts at
//! `W*sx` for `sx > 0` (the window touches the right edge of the larger one) and at 0
//! otherwise; vertically (row 0 = top) at 0 for `sy > 0` (touches the top edge) and at
//! `H*|sy|` for `sy < 0`. (The brief says "proj[0][0] = a" for the reference together with
//! the enlarged image; with the same `a` the window would not be larger, so the scales are
//! divided by `1 + |s|` as derived above: this keeps the pixel size equal as the brief
//! requires.)
//!
//! `CLUSTER_OFFAXIS_DUMP=<dir>` writes the off-axis render and the reference crop as PNG.
#![cfg(feature = "gpu-tests")]
#![allow(clippy::needless_range_loop)]

use std::sync::OnceLock;

use pin_render::gpu::{GpuContext, context_for_tests};
use pin_render::pbr::math::{Mat4, PbrCamera, scale_translation};
use pin_render::pbr::{
    DrawItem, Environment, FrameDesc, HdrImage, MaterialKind, MaterialParams, MeshGeometry,
    PbrRenderer, PointLight,
};

fn gpu() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("cluster_offaxis_gpu"))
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

/// Vertical projection scale `b = 1/tan(fov_y/2)` of the test camera.
const B: f64 = 1.2;
/// Camera height above the playfield (m): the plane is at depth 1.
const EYE_H: f32 = 1.0;
/// Light height above the playfield (m): brief 0.05..0.1.
const LIGHT_H: f32 = 0.05;
/// Light intensity: peak radiance `I / (pi h^2)` is about 0.5.
const INTENSITY: f32 = 0.004;
/// Where the foot of each light is, in NDC, along its edge direction (brief 0.85..0.9; the
/// light itself, `LIGHT_H` closer to the camera, projects to about 0.89).
const EDGE_NDC: f64 = 0.85;
/// Minimum number of reference pixels with luminance > 0.01 per light patch (non-vacuity).
const MIN_PATCH_PIXELS: usize = 100;

#[derive(Copy, Clone, Debug)]
struct Case {
    name: &'static str,
    w: u32,
    h: u32,
    shift: [f32; 2],
    /// Light range (m): chosen so each patch stays inside the frame at EDGE_NDC.
    range: f32,
}

const CASES: [Case; 4] = [
    Case {
        name: "p9x16_s50_00",
        w: 180,
        h: 320,
        shift: [0.5, 0.0],
        range: 0.08,
    },
    Case {
        name: "p9x16_s40_m30",
        w: 180,
        h: 320,
        shift: [0.4, -0.3],
        range: 0.08,
    },
    Case {
        name: "l16x9_s50_00",
        w: 320,
        h: 180,
        shift: [0.5, 0.0],
        range: 0.12,
    },
    Case {
        name: "l16x9_s40_m30",
        w: 320,
        h: 180,
        shift: [0.4, -0.3],
        range: 0.12,
    },
];

// ---- maths -----------------------------------------------------------------------------

type M4 = [[f64; 4]; 4]; // m[row][col], f64

fn to_rows(m: &Mat4) -> M4 {
    let mut o = [[0.0; 4]; 4];
    for c in 0..4 {
        for r in 0..4 {
            o[r][c] = m[c][r] as f64;
        }
    }
    o
}

fn invert(m: &M4) -> M4 {
    let mut a = *m;
    let mut inv = [[0.0; 4]; 4];
    for i in 0..4 {
        inv[i][i] = 1.0;
    }
    for col in 0..4 {
        let mut piv = col;
        for r in col + 1..4 {
            if a[r][col].abs() > a[piv][col].abs() {
                piv = r;
            }
        }
        assert!(a[piv][col].abs() > 1e-12, "singular view_proj");
        a.swap(col, piv);
        inv.swap(col, piv);
        let d = a[col][col];
        for k in 0..4 {
            a[col][k] /= d;
            inv[col][k] /= d;
        }
        for r in 0..4 {
            if r != col {
                let f = a[r][col];
                for k in 0..4 {
                    a[r][k] -= f * a[col][k];
                    inv[r][k] -= f * inv[col][k];
                }
            }
        }
    }
    inv
}

fn unproject(inv: &M4, nx: f64, ny: f64, zc: f64) -> [f64; 3] {
    let v = [nx, ny, zc, 1.0];
    let mut o = [0.0; 4];
    for r in 0..4 {
        for c in 0..4 {
            o[r] += inv[r][c] * v[c];
        }
    }
    [o[0] / o[3], o[1] / o[3], o[2] / o[3]]
}

/// World point on the plane `z = zp` seen at NDC (nx, ny), by unprojecting two depths with
/// the inverse of `view_proj`.
fn plane_point(inv: &M4, nx: f64, ny: f64, zp: f64) -> [f64; 3] {
    let p0 = unproject(inv, nx, ny, 0.0);
    let p1 = unproject(inv, nx, ny, 1.0);
    let t = (zp - p0[2]) / (p1[2] - p0[2]);
    [p0[0] + t * (p1[0] - p0[0]), p0[1] + t * (p1[1] - p0[1]), zp]
}

/// Projection of a world point to continuous pixel coordinates (x right, y down; pixel
/// `i` covers `[i, i+1)`).
fn project_px(vp: &M4, p: [f64; 3], w: u32, h: u32) -> [f64; 2] {
    let v = [p[0], p[1], p[2], 1.0];
    let mut o = [0.0; 4];
    for r in 0..4 {
        for c in 0..4 {
            o[r] += vp[r][c] * v[c];
        }
    }
    let (nx, ny) = (o[0] / o[3], o[1] / o[3]);
    [(nx + 1.0) * 0.5 * w as f64, (1.0 - ny) * 0.5 * h as f64]
}

fn lum(p: [f32; 4]) -> f32 {
    0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
}

fn srgb8(v: f32) -> u8 {
    let v = v.clamp(0.0, 1.0);
    let s = if v <= 0.003_130_8 {
        12.92 * v
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

fn px(img: &HdrImage, x: u32, y: u32) -> [f32; 4] {
    img.pixels[(y * img.width + x) as usize]
}

// ---- scene -----------------------------------------------------------------------------

/// The test camera (symmetric part `b`, `aspect = a/b` inverse) with the given shift.
fn camera(w: u32, h: u32, shift: [f32; 2]) -> PbrCamera {
    let fov_y = (2.0 * (1.0 / B).atan()) as f32;
    let mut cam = PbrCamera::look_at(
        [0.0, 0.0, EYE_H],
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        fov_y,
        w as f32 / h as f32,
        0.1,
        4.0,
    );
    cam.proj[2][0] = shift[0];
    cam.proj[2][1] = shift[1];
    cam
}

/// Crop offsets (pixels, from the left and from the top) and the reference image size for
/// a case; asserts the derivation's integrality.
fn crop_geometry(c: &Case) -> (u32, u32, u32, u32) {
    let (sx, sy) = (c.shift[0] as f64, c.shift[1] as f64);
    let fx = c.w as f64 * sx.abs();
    let fy = c.h as f64 * sy.abs();
    assert!(
        (fx - fx.round()).abs() < 1e-3,
        "W*|sx| = {fx} must be an integer"
    );
    assert!(
        (fy - fy.round()).abs() < 1e-3,
        "H*|sy| = {fy} must be an integer"
    );
    let ox = if sx > 0.0 { fx.round() as u32 } else { 0 };
    let oy = if sy < 0.0 { fy.round() as u32 } else { 0 };
    let (rw, rh) = (c.w + fx.round() as u32, c.h + fy.round() as u32);
    assert!(ox + c.w <= rw && oy + c.h <= rh);
    (ox, oy, rw, rh)
}

/// Symmetric reference camera for `c` (larger window, zero shift, same pixel size).
fn reference_camera(c: &Case) -> PbrCamera {
    let off = camera(c.w, c.h, c.shift);
    let a = off.proj[0][0];
    let b = off.proj[1][1];
    let (a2, b2) = (a / (1.0 + c.shift[0].abs()), b / (1.0 + c.shift[1].abs()));
    let fov_y = 2.0 * (1.0 / b2).atan();
    let mut cam = PbrCamera::look_at(
        [0.0, 0.0, EYE_H],
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        fov_y,
        b2 / a2,
        0.1,
        4.0,
    );
    cam.proj[0][0] = a2;
    cam.proj[1][1] = b2;
    cam.proj[2][0] = 0.0;
    cam.proj[2][1] = 0.0;
    cam
}

struct Scene {
    ctx: &'static GpuContext,
    renderer: PbrRenderer,
    quad: pin_render::pbr::MeshId,
}

impl Scene {
    fn new(ctx: &'static GpuContext, w: u32, h: u32) -> Scene {
        let mut renderer = PbrRenderer::new(ctx, w, h).expect("PbrRenderer::new");
        let quad = renderer
            .upload_mesh(&MeshGeometry::quad(1.0))
            .expect("upload quad");
        Scene {
            ctx,
            renderer,
            quad,
        }
    }

    fn render(&mut self, cam: &PbrCamera, lights: &[PointLight]) -> HdrImage {
        let mut item = DrawItem::new(
            self.quad,
            scale_translation(30.0, [0.0, 0.0, 0.0]),
            MaterialKind::CeramicPearl,
        );
        item.material = MaterialParams::lambert([1.0, 1.0, 1.0]);
        item.transparent = false;
        item.emission = 0.0;
        let draws = [item];
        let mut frame = FrameDesc::new(cam, lights, &draws);
        frame.environment = Environment::BLACK;
        frame.gi = [0.0, 0.0, 0.0, 0.0];
        frame.clear = [0.0, 0.0, 0.0, 1.0];
        let img = self
            .renderer
            .render_to_image(self.ctx, &frame)
            .expect("render_to_image");
        for (i, p) in img.pixels.iter().enumerate() {
            assert!(
                p.iter().all(|c| c.is_finite()),
                "pixel {i} not finite: {p:?}"
            );
        }
        img
    }
}

/// Lights with the world point on the plane below each.
type Lights = Vec<(PointLight, [f64; 3])>;

/// One light per screen edge: foot at NDC `EDGE_NDC` toward the edge, `LIGHT_H` above the
/// plane. Returns the lights and their feet (world, on the plane).
fn edge_lights(cam: &PbrCamera, range: f32, mirror: [bool; 2]) -> Vec<(PointLight, [f64; 3])> {
    let inv = invert(&to_rows(&cam.view_proj()));
    let mut out = Vec::new();
    for &(nx, ny) in &[
        (-EDGE_NDC, 0.0), // left
        (EDGE_NDC, 0.0),  // right
        (0.0, EDGE_NDC),  // top
        (0.0, -EDGE_NDC), // bottom
    ] {
        let (nx, ny) = (
            if mirror[0] { -nx } else { nx },
            if mirror[1] { -ny } else { ny },
        );
        let foot = plane_point(&inv, nx, ny, 0.0);
        let pos = [foot[0] as f32, foot[1] as f32, LIGHT_H];
        out.push((
            PointLight::new(pos, [1.0, 1.0, 1.0], INTENSITY, range),
            foot,
        ));
    }
    out
}

/// Analytic radiance of the white Lambert plane (z = 0, normal +z) at world point `p`:
/// `sum I cos / (pi d^2) * (1 - (d/range)^4)^2`.
fn analytic_radiance(p: [f64; 3], lights: &[PointLight]) -> f64 {
    let mut e = 0.0;
    for l in lights {
        let v = [
            l.position[0] as f64 - p[0],
            l.position[1] as f64 - p[1],
            l.position[2] as f64 - p[2],
        ];
        let d = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
        let cos = v[2] / d;
        let q = (d / l.range as f64).powi(4);
        let win = (1.0 - q).clamp(0.0, 1.0).powi(2);
        e += l.intensity as f64 * cos / (std::f64::consts::PI * d * d) * win;
    }
    e
}

/// Per-pixel world point on the plane for an image of the camera `cam`.
fn pixel_plane_points(cam: &PbrCamera, w: u32, h: u32) -> Vec<[f64; 3]> {
    let inv = invert(&to_rows(&cam.view_proj()));
    let mut v = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let nx = (x as f64 + 0.5) / w as f64 * 2.0 - 1.0;
            let ny = 1.0 - (y as f64 + 0.5) / h as f64 * 2.0;
            v.push(plane_point(&inv, nx, ny, 0.0));
        }
    }
    v
}

fn dist2d(a: [f64; 3], b: [f64; 3]) -> f64 {
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt()
}

/// Radius (m) on the plane at which a light of `range` at `LIGHT_H` stops reaching it.
fn patch_radius(range: f32) -> f64 {
    ((range as f64).powi(2) - (LIGHT_H as f64).powi(2)).sqrt()
}

// ---- dumping ---------------------------------------------------------------------------

fn dump(name: &str, img: &HdrImage, crop: Option<(u32, u32, u32, u32)>) {
    let Ok(dir) = std::env::var("CLUSTER_OFFAXIS_DUMP") else {
        return;
    };
    let (x0, y0, w, h) = crop.unwrap_or((0, 0, img.width, img.height));
    let mut bytes = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let p = px(img, x0 + x, y0 + y);
            bytes.extend_from_slice(&[srgb8(p[0]), srgb8(p[1]), srgb8(p[2]), 255]);
        }
    }
    std::fs::create_dir_all(&dir).expect("create dump dir");
    let path = std::path::Path::new(&dir).join(format!("{name}.png"));
    image::save_buffer(&path, &bytes, w, h, image::ColorType::Rgba8).expect("write dump png");
}

// ---- (a) analytic assertions -----------------------------------------------------------

/// Analytic checks on the off-axis render `img` of `lights` (feet `feet`). Returns the
/// number of pixels per light with luminance > 0.01 for logging.
fn analytic_checks(
    c: &Case,
    label: &str,
    cam: &PbrCamera,
    img: &HdrImage,
    lights: &[(PointLight, [f64; 3])],
) {
    let pts = pixel_plane_points(cam, c.w, c.h);
    let vp = to_rows(&cam.view_proj());
    let range = lights[0].0.range;
    let radius = patch_radius(range);
    let plain: Vec<PointLight> = lights.iter().map(|l| l.0).collect();

    // Dark: pixels beyond every light's reach (+ 5 mm) are exactly dark.
    let mut dark_n = 0usize;
    let mut dark_max = 0.0f32;
    let mut dark_sum = 0.0f64;
    for (i, p) in pts.iter().enumerate() {
        if lights.iter().all(|(_, f)| dist2d(*p, *f) > radius + 0.005) {
            let l = lum(img.pixels[i]);
            dark_max = dark_max.max(l);
            dark_sum += l as f64;
            dark_n += 1;
        }
    }
    println!(
        "[{} {label}] dark region: {dark_n} px, max luminance {dark_max:e}",
        c.name
    );
    assert!(
        dark_n > (c.w * c.h) as usize / 2,
        "dark region unexpectedly small"
    );
    assert!(
        dark_max <= 1e-5,
        "[{} {label}] pixels outside every light's range are not dark: max {dark_max:e}",
        c.name
    );
    let dark_mean = dark_sum / dark_n as f64;

    for (k, (_, foot)) in lights.iter().enumerate() {
        // The patch must lie inside the frame (test construction check).
        let fpx = project_px(&vp, *foot, c.w, c.h);
        let ex = project_px(&vp, [foot[0] + radius, foot[1], 0.0], c.w, c.h);
        let ey = project_px(&vp, [foot[0], foot[1] + radius, 0.0], c.w, c.h);
        let (rx, ry) = ((ex[0] - fpx[0]).abs(), (ey[1] - fpx[1]).abs());
        // Lit region: pixels within half the patch radius of the foot.
        let (mut n, mut sum, mut ana) = (0usize, 0.0f64, 0.0f64);
        // centroid of the whole patch (all pixels within the reach)
        let (mut cw, mut cx, mut cy) = (0.0f64, 0.0f64, 0.0f64);
        let (mut ax, mut ay, mut aw) = (0.0f64, 0.0f64, 0.0f64);
        let mut lit_px = 0usize;
        for y in 0..c.h {
            for x in 0..c.w {
                let i = (y * c.w + x) as usize;
                let d = dist2d(pts[i], *foot);
                let l = lum(img.pixels[i]) as f64;
                if d <= 0.5 * radius {
                    n += 1;
                    sum += l;
                    ana += analytic_radiance(pts[i], &plain[k..k + 1]);
                }
                if d <= radius + 0.005 {
                    cw += l;
                    cx += l * (x as f64 + 0.5);
                    cy += l * (y as f64 + 0.5);
                    let e = analytic_radiance(pts[i], &plain[k..k + 1]);
                    aw += e;
                    ax += e * (x as f64 + 0.5);
                    ay += e * (y as f64 + 0.5);
                    if l > 0.01 {
                        lit_px += 1;
                    }
                }
            }
        }
        let mean = sum / n as f64;
        let amean = ana / n as f64;
        println!(
            "[{} {label}] light {k}: foot px ({:.1},{:.1}); inner mean {mean:.4} (analytic {amean:.4}), dark mean {dark_mean:e}, lit px {lit_px}",
            c.name, fpx[0], fpx[1]
        );
        // The analytic patch must fit inside the frame, otherwise the centroid test is moot.
        assert!(
            fpx[0] - rx >= 0.0
                && fpx[0] + rx <= c.w as f64
                && fpx[1] - ry >= 0.0
                && fpx[1] + ry <= c.h as f64,
            "[{} {label}] light {k}: patch (radius {rx:.1} x {ry:.1} px around {fpx:?}) is not inside the frame",
            c.name
        );
        assert!(
            mean >= 0.1 && mean >= 10.0 * dark_mean.max(1e-6),
            "[{} {label}] light {k} patch is not clearly lit: mean {mean:.5} (need >= 0.1 and >= 10x dark {dark_mean:e})",
            c.name
        );
        assert!(
            (mean / amean - 1.0).abs() <= 0.03,
            "[{} {label}] light {k} inner mean {mean:.5} differs from analytic Lambert {amean:.5} by > 3 %",
            c.name
        );
        let (cxm, cym) = (cx / cw, cy / cw);
        let (axm, aym) = (ax / aw, ay / aw);
        println!(
            "[{} {label}] light {k}: centroid ({cxm:.2},{cym:.2}), analytic centroid ({axm:.2},{aym:.2}), projected foot ({:.2},{:.2})",
            c.name, fpx[0], fpx[1]
        );
        assert!(
            (cxm - fpx[0]).abs() <= 2.0 && (cym - fpx[1]).abs() <= 2.0,
            "[{} {label}] light {k} patch centroid ({cxm:.2},{cym:.2}) is more than 2 px from the projected light ({:.2},{:.2})",
            c.name,
            fpx[0],
            fpx[1]
        );
        assert!(
            (cxm - axm).abs() <= 0.5 && (cym - aym).abs() <= 0.5,
            "[{} {label}] light {k} centroid ({cxm:.2},{cym:.2}) differs from the analytic centroid ({axm:.2},{aym:.2})",
            c.name
        );
        assert!(
            lit_px >= MIN_PATCH_PIXELS,
            "[{} {label}] light {k}: only {lit_px} lit px",
            c.name
        );
    }
}

// ---- reference comparison --------------------------------------------------------------

/// Compares the off-axis image with the cropped reference (D30 per-backend tolerance) and
/// checks there is no coherent run of large differences inside the lit patches.
fn compare_with_reference(
    ctx: &GpuContext,
    c: &Case,
    label: &str,
    off: &HdrImage,
    reference: &HdrImage,
    lights: &[(PointLight, [f64; 3])],
    ref_cam: &PbrCamera,
) {
    let (ox, oy, rw, rh) = crop_geometry(c);
    assert_eq!((reference.width, reference.height), (rw, rh));
    let name = format!("{}_{label}", c.name);
    dump(&format!("{name}_offaxis"), off, None);
    dump(
        &format!("{name}_reference"),
        reference,
        Some((ox, oy, c.w, c.h)),
    );

    // Sanity: the reference lit patches have enough pixels (non-vacuous comparison) and
    // sit where the analytic model says (validates the crop derivation).
    let ref_pts = pixel_plane_points(ref_cam, rw, rh);
    let radius = patch_radius(lights[0].0.range);
    for (k, (_, foot)) in lights.iter().enumerate() {
        let mut n = 0usize;
        for y in 0..c.h {
            for x in 0..c.w {
                let (rx, ry) = (x + ox, y + oy);
                let i = (ry * rw + rx) as usize;
                if dist2d(ref_pts[i], *foot) <= radius + 0.005 && lum(reference.pixels[i]) > 0.01 {
                    n += 1;
                }
            }
        }
        println!(
            "[{name}] reference patch {k}: {n} px with luminance > 0.01 (need >= {MIN_PATCH_PIXELS})"
        );
        assert!(
            n >= MIN_PATCH_PIXELS,
            "[{name}] reference patch {k} has only {n} lit pixels: comparison would be vacuous"
        );
    }

    let info = ctx.adapter_info();
    let llvmpipe = info.name.to_lowercase().contains("llvmpipe");
    let (max_mean, max_outliers) = if llvmpipe { (0.5, 0.005) } else { (2.0, 0.03) };
    let mut sum = 0u64;
    let mut outliers = 0usize;
    let mut big = vec![false; (c.w * c.h) as usize];
    let mut lit = vec![false; (c.w * c.h) as usize];
    for y in 0..c.h {
        for x in 0..c.w {
            let a = px(off, x, y);
            let b = px(reference, x + ox, y + oy);
            let mut worst = 0u8;
            for ch in 0..3 {
                let d = srgb8(a[ch]).abs_diff(srgb8(b[ch]));
                sum += d as u64;
                if d > 12 {
                    outliers += 1;
                }
                worst = worst.max(d);
            }
            let i = (y * c.w + x) as usize;
            big[i] = worst > 12;
            lit[i] = lum(a).max(lum(b)) > 0.003;
        }
    }
    let chans = (c.w * c.h * 3) as f64;
    let mean = sum as f64 / chans;
    let frac = outliers as f64 / chans;
    println!(
        "[{name}] on {}: mean abs diff {mean:.4}/255 (max {max_mean}), {:.3} % channels off by > 12 (max {:.2} %)",
        info.name,
        frac * 100.0,
        max_outliers * 100.0
    );
    // Runs of >= 4 adjacent differing pixels inside the lit patch, rows and columns.
    let mut worst_run = 0usize;
    for y in 0..c.h as usize {
        let mut run = 0;
        for x in 0..c.w as usize {
            let i = y * c.w as usize + x;
            if big[i] && lit[i] {
                run += 1;
                worst_run = worst_run.max(run);
            } else {
                run = 0;
            }
        }
    }
    for x in 0..c.w as usize {
        let mut run = 0;
        for y in 0..c.h as usize {
            let i = y * c.w as usize + x;
            if big[i] && lit[i] {
                run += 1;
                worst_run = worst_run.max(run);
            } else {
                run = 0;
            }
        }
    }
    println!(
        "[{name}] longest run of > 12/255 differences inside the lit patch: {worst_run} px (limit 3)"
    );
    assert!(
        worst_run < 4,
        "[{name}] a coherent region of {worst_run} adjacent lit pixels differs by > 12/255 from the brute-force reference (missing light or cluster-edge cut)"
    );
    assert!(
        mean <= max_mean && frac <= max_outliers,
        "[{name}] off-axis render differs from the brute-force reference: mean abs diff {mean:.4} (max {max_mean}), {:.3} % channels off by > 12 (max {:.2} %)",
        frac * 100.0,
        max_outliers * 100.0
    );
}

fn run_case(c: Case) {
    let ctx = need_gpu!();
    let cam = camera(c.w, c.h, c.shift);
    let ref_cam = reference_camera(&c);
    let (_, _, rw, rh) = crop_geometry(&c);
    println!(
        "[{}] {}x{} shift {:?} range {}; reference {}x{} a' {:.4} b' {:.4}",
        c.name, c.w, c.h, c.shift, c.range, rw, rh, ref_cam.proj[0][0], ref_cam.proj[1][1]
    );
    let all = edge_lights(&cam, c.range, [false, false]);
    let mut scene = Scene::new(ctx, c.w, c.h);
    let mut rscene = Scene::new(ctx, rw, rh);

    // Frames: each light alone, then all four. All analytic assertions of every frame come
    // before any reference comparison (D30 order).
    let mut frames: Vec<(String, Lights)> = all
        .iter()
        .enumerate()
        .map(|(k, l)| (["left", "right", "top", "bottom"][k].to_string(), vec![*l]))
        .collect();
    frames.push(("all".to_string(), all.clone()));
    let mut renders = Vec::new();
    for (label, ls) in &frames {
        let plain: Vec<PointLight> = ls.iter().map(|l| l.0).collect();
        let img = scene.render(&cam, &plain);
        analytic_checks(&c, label, &cam, &img, ls);
        renders.push(img);
    }
    for ((label, ls), img) in frames.iter().zip(&renders) {
        let plain: Vec<PointLight> = ls.iter().map(|l| l.0).collect();
        let reference = rscene.render(&ref_cam, &plain);
        compare_with_reference(ctx, &c, label, img, &reference, ls, &ref_cam);
    }
}

/// REQ-CAM-004: Cabinet-style off-axis projection at 9:16, shift (0.5, 0).
#[test]
fn req_cam_004_edge_lights_portrait_shift_x() {
    run_case(CASES[0]);
}

/// REQ-CAM-004: Cabinet-style off-axis projection at 9:16, shift (0.4, -0.3).
#[test]
fn req_cam_004_edge_lights_portrait_shift_xy() {
    run_case(CASES[1]);
}

/// REQ-CAM-004: Cabinet-style off-axis projection at 16:9, shift (0.5, 0).
#[test]
fn req_cam_004_edge_lights_landscape_shift_x() {
    run_case(CASES[2]);
}

/// REQ-CAM-004: Cabinet-style off-axis projection at 16:9, shift (0.4, -0.3).
#[test]
fn req_cam_004_edge_lights_landscape_shift_xy() {
    run_case(CASES[3]);
}

/// REQ-CAM-004 (D30 a, symmetry): a light pair mirrored about the screen centre under the
/// mirrored shift gives mirrored luminance profiles: the world is mirrored, so the whole
/// image is the mirror image, whatever the cluster layout does.
#[test]
fn req_cam_004_mirrored_light_pairs_give_mirrored_images() {
    let ctx = need_gpu!();
    for c in CASES {
        for mirror in [[true, false], [false, true], [true, true]] {
            let cam1 = camera(c.w, c.h, c.shift);
            let shift2 = [
                if mirror[0] { -c.shift[0] } else { c.shift[0] },
                if mirror[1] { -c.shift[1] } else { c.shift[1] },
            ];
            let cam2 = camera(c.w, c.h, shift2);
            let l1: Vec<PointLight> = edge_lights(&cam1, c.range, [false, false])
                .iter()
                .map(|l| l.0)
                .collect();
            let l2: Vec<PointLight> = edge_lights(&cam2, c.range, mirror)
                .iter()
                .map(|l| l.0)
                .collect();
            let mut scene = Scene::new(ctx, c.w, c.h);
            let i1 = scene.render(&cam1, &l1);
            let i2 = scene.render(&cam2, &l2);
            let peak = i1.pixels.iter().map(|p| lum(*p)).fold(0.0f32, f32::max);
            assert!(peak > 0.1, "peak {peak}");
            let mut worst = 0.0f32;
            for y in 0..c.h {
                for x in 0..c.w {
                    let (mx, my) = (
                        if mirror[0] { c.w - 1 - x } else { x },
                        if mirror[1] { c.h - 1 - y } else { y },
                    );
                    worst = worst.max((lum(px(&i1, x, y)) - lum(px(&i2, mx, my))).abs());
                }
            }
            println!(
                "[{} mirror {mirror:?}] max |profile difference| {worst:e} (peak {peak:.3}, limit {:e})",
                c.name,
                0.01 * peak
            );
            assert!(
                worst <= 0.01 * peak,
                "[{} mirror {mirror:?}] mirrored light pair is not mirrored: max difference {worst:e} (peak {peak})",
                c.name
            );
        }
    }
}
