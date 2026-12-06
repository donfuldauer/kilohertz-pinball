//! #93 KP-013 independent spec tests (GPU): material textures on the PBR path
//! (REQ-VIS-003, docs/SPEC.md §7.4; REQ-CAB-002, §7.3), black-box and
//! analytic only (image policy D30: no stored snapshots; sample renders go to
//! the system temp directory for the verifier's visual checklist).
//!
//! Scene: `MeshGeometry::quad(1.0)` face-on at z = 0, camera on +z looking at
//! the origin with up = +y (look_at: right = forward x up = (0,0,-1)x(0,1,0)
//! = +x, so +x is screen right and +y screen up). UVs are u = x + 1/2,
//! v = 1/2 - y, so texel (0,0) is the top-left corner. Pinhole model: a
//! world point (x, y, 0) lands at pixel column (x/h + 1)/2 * N and row
//! (1 - y/h)/2 * N with h = d * tan(fov/2).
//!
//! Without an adapter every test prints a SKIP note and passes, unless
//! `PIN_REQUIRE_GPU=1`.
#![allow(clippy::needless_range_loop)]
#![cfg(feature = "gpu-tests")]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::OnceLock;

use pin_render::gpu::{GpuContext, context_for_tests};
use pin_render::pbr::math::{IDENTITY, PbrCamera, translation};
use pin_render::pbr::{
    DrawItem, Environment, FrameDesc, HdrImage, MaterialKind, MaterialParams, MaterialTexturesId,
    MeshGeometry, MeshId, PbrRenderer, PointLight, TextureImage, TextureWrap,
};

const N: u32 = 128;

fn gpu() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("spec_kp013_material_textures_gpu"))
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

/// sRGB EOTF of a byte (standard piecewise curve).
fn eotf(b: u8) -> f64 {
    let c = f64::from(b) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

fn lin(rgba: [u8; 4]) -> [f64; 3] {
    [eotf(rgba[0]), eotf(rgba[1]), eotf(rgba[2])]
}

/// Pinhole camera over the z = 0 plane.
#[derive(Copy, Clone)]
struct Cam {
    d: f64,
    fov_deg: f64,
    far: f32,
}

impl Cam {
    /// Camera whose quad (size 1) is `pixels` pixels wide.
    fn with_quad_pixels(pixels: f64, fov_deg: f64) -> Cam {
        let t = (fov_deg.to_radians() / 2.0).tan();
        // pixels = 1 * (N/2) / h  =>  h = N / (2 * pixels).
        let h = f64::from(N) / (2.0 * pixels);
        Cam {
            d: h / t,
            fov_deg,
            far: 200.0,
        }
    }
    /// Default: the quad is 78 pixels wide (61 % of the frame), so the 2x2
    /// texel centres (world +-0.25) fall exactly on pixel centres (columns
    /// and rows 44 and 83).
    fn standard() -> Cam {
        Cam::with_quad_pixels(78.0, 40.0)
    }
    fn h(&self) -> f64 {
        self.d * (self.fov_deg.to_radians() / 2.0).tan()
    }
    fn camera(&self) -> PbrCamera {
        PbrCamera::look_at(
            [0.0, 0.0, self.d as f32],
            [0.0; 3],
            [0.0, 1.0, 0.0],
            self.fov_deg.to_radians() as f32,
            1.0,
            0.1,
            self.far,
        )
    }
    /// Pixel coordinate (continuous) of world x.
    fn px(&self, x: f64) -> f64 {
        (x / self.h() + 1.0) / 2.0 * f64::from(N)
    }
    /// Pixel row (continuous) of world y.
    fn py(&self, y: f64) -> f64 {
        (1.0 - y / self.h()) / 2.0 * f64::from(N)
    }
    /// World x of the centre of pixel column `i`.
    fn wx(&self, i: u32) -> f64 {
        ((f64::from(i) + 0.5) / f64::from(N) * 2.0 - 1.0) * self.h()
    }
    /// World y of the centre of pixel row `j`.
    fn wy(&self, j: u32) -> f64 {
        (1.0 - (f64::from(j) + 0.5) / f64::from(N) * 2.0) * self.h()
    }
    /// Pixel column / row containing world (x, y).
    fn pixel_of(&self, x: f64, y: f64) -> (u32, u32) {
        (self.px(x).floor() as u32, self.py(y).floor() as u32)
    }
    /// Pixel ranges `[x0, x1)` and `[y0, y1)` of quadrant `(qx, qy)` of the
    /// size-1 quad, at least `margin` pixels from every border.
    fn quadrant(&self, qx: u32, qy: u32, margin: u32) -> ((u32, u32), (u32, u32)) {
        let c = self.px(0.0).round() as u32;
        let l = self.px(-0.5).ceil() as u32;
        let r = self.px(0.5).floor() as u32;
        let t = self.py(0.5).ceil() as u32;
        let b = self.py(-0.5).floor() as u32;
        let xr = if qx == 0 {
            (l + margin, c - margin)
        } else {
            (c + margin, r - margin)
        };
        let yr = if qy == 0 {
            (t + margin, c - margin)
        } else {
            (c + margin, b - margin)
        };
        (xr, yr)
    }
}

impl Cam {
    /// Pixel ranges of the part of quadrant `(qx, qy)` between the quad edge
    /// and the texel centre of the 2x2 texture (world +-0.5 .. +-0.25), at
    /// least `margin` pixels from the quad edge. Any magnification filter
    /// (nearest or bilinear) gives the texel colour there.
    fn flat_zone(&self, qx: u32, qy: u32, margin: u32) -> ((u32, u32), (u32, u32)) {
        let l = self.px(-0.5).ceil() as u32;
        let r = self.px(0.5).floor() as u32;
        let t = self.py(0.5).ceil() as u32;
        let b = self.py(-0.5).floor() as u32;
        let xr = if qx == 0 {
            (l + margin, self.px(-0.25).floor() as u32 - 1)
        } else {
            (self.px(0.25).ceil() as u32 + 1, r - margin)
        };
        let yr = if qy == 0 {
            (t + margin, self.py(0.25).floor() as u32 - 1)
        } else {
            (self.py(-0.25).ceil() as u32 + 1, b - margin)
        };
        (xr, yr)
    }
}

type Zone = fn(&Cam, u32, u32, u32) -> ((u32, u32), (u32, u32));
fn full_quadrant(c: &Cam, qx: u32, qy: u32, m: u32) -> ((u32, u32), (u32, u32)) {
    c.quadrant(qx, qy, m)
}
fn flat_zone(c: &Cam, qx: u32, qy: u32, m: u32) -> ((u32, u32), (u32, u32)) {
    c.flat_zone(qx, qy, m)
}

fn quad_mesh(r: &mut PbrRenderer, uv_scale: f32) -> MeshId {
    let q = MeshGeometry::quad(1.0);
    let uvs: Vec<[f32; 2]> = q
        .positions
        .iter()
        .map(|p| [(p[0] + 0.5) * uv_scale, (0.5 - p[1]) * uv_scale])
        .collect();
    r.upload_mesh_data_uv(&q.positions, &q.normals, &uvs, &q.indices)
        .expect("quad")
}

fn renderer(ctx: &GpuContext) -> PbrRenderer {
    PbrRenderer::new(ctx, N, N).expect("renderer")
}

fn tex(w: u32, h: u32, rgba8: &[u8], wrap: TextureWrap) -> TextureImage<'_> {
    TextureImage {
        width: w,
        height: h,
        rgba8,
        wrap,
    }
}

/// The four texels either literally (2x2, `(2, data)`) or as four solid
/// 32x32 blocks of a 64x64 texture (`(64, data)`). Under the specified linear
/// magnification a literal 2x2 texture is not flat inside a quadrant; blocks
/// are exact except within about one texel of a block border.
fn side(blocks: bool) -> u32 {
    if blocks { 64 } else { 2 }
}

/// Data for [`side`].
fn pick(t: [[u8; 4]; 4], blocks: bool) -> Vec<u8> {
    if !blocks {
        return texels(t);
    }
    let mut v = Vec::with_capacity(64 * 64 * 4);
    for y in 0..64usize {
        for x in 0..64usize {
            v.extend_from_slice(&t[(y / 32) * 2 + x / 32]);
        }
    }
    v
}

/// Flatten four RGBA texels (row-major, row 0 = top).
fn texels(t: [[u8; 4]; 4]) -> Vec<u8> {
    t.iter().flatten().copied().collect()
}

/// One Lambert draw of `mesh` (identity model), black environment, no GI.
fn render_one(
    ctx: &GpuContext,
    r: &mut PbrRenderer,
    cam: &Cam,
    mesh: MeshId,
    material: MaterialParams,
    lights: &[PointLight],
    mats: &[Option<MaterialTexturesId>],
) -> HdrImage {
    let camera = cam.camera();
    let mut draws = [DrawItem::new(mesh, IDENTITY, MaterialKind::PlayfieldWood)];
    draws[0].material = material;
    let mut f = FrameDesc::new(&camera, lights, &draws);
    f.environment = Environment::BLACK;
    f.gi = [0.0; 4];
    f.clear = [0.0, 0.0, 0.0, 1.0];
    r.render_textured_to_image(ctx, &f, mats).expect("render")
}

fn mean_rgb(img: &HdrImage, x: (u32, u32), y: (u32, u32)) -> [f64; 3] {
    assert!(x.1 > x.0 && y.1 > y.0, "empty region {x:?} {y:?}");
    let m = img.region_mean(x.0, y.0, x.1, y.1);
    [f64::from(m[0]), f64::from(m[1]), f64::from(m[2])]
}

/// Per-pixel Lambert radiance of white-lit albedo under a point light at
/// (0, 0, d), for the surface point (x, y, 0) (normal +z).
fn lambert_at(albedo: [f64; 3], inten: f64, d: f64, range: f64, x: f64, y: f64) -> [f64; 3] {
    let r2 = d * d + x * x + y * y;
    let r = r2.sqrt();
    let w = (1.0 - (r / range).powi(4)).max(0.0).powi(2);
    let k = inten * (d / r) / (std::f64::consts::PI * r2) * w;
    [albedo[0] * k, albedo[1] * k, albedo[2] * k]
}

/// Mean of `lambert_at` over the pixel-centre samples of a region.
fn expected_lit_mean(
    cam: &Cam,
    albedo: [f64; 3],
    inten: f64,
    d: f64,
    range: f64,
    x: (u32, u32),
    y: (u32, u32),
) -> [f64; 3] {
    let mut s = [0.0; 3];
    let mut n = 0.0;
    for j in y.0..y.1 {
        for i in x.0..x.1 {
            let v = lambert_at(albedo, inten, d, range, cam.wx(i), cam.wy(j));
            for c in 0..3 {
                s[c] += v[c];
            }
            n += 1.0;
        }
    }
    [s[0] / n, s[1] / n, s[2] / n]
}

fn close(got: f64, want: f64, rel: f64, abs: f64) -> bool {
    (got - want).abs() <= rel * want.abs() + abs
}

fn write_ppm(img: &HdrImage, name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("kp013_{name}.ppm"));
    let rgba = img.to_srgb8();
    let mut out = format!("P6\n{} {}\n255\n", img.width, img.height).into_bytes();
    for p in rgba.chunks_exact(4) {
        out.extend_from_slice(&p[..3]);
    }
    std::fs::write(&path, out).expect("write ppm");
    println!("SAMPLE IMAGE: {}", path.display());
    path
}

const CHECKER_2X2: [[u8; 4]; 4] = [
    [255, 64, 32, 255],
    [32, 200, 64, 255],
    [64, 64, 255, 255],
    [240, 240, 240, 255],
];

const RANGE: f64 = 1000.0;

/// Shared sweep of the one-light checker scene: `zone` picks the region
/// compared against the analytic Lambert integral; `centre` additionally
/// checks the tiny region at each quadrant centre.
fn lit_checker_sweep(zone: Zone, centre: bool, blocks: bool, sample: &str) {
    let ctx = need_gpu!();
    let cam = Cam::standard();
    let bytes = pick(CHECKER_2X2, blocks);
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 1.0);
    let id = r
        .create_material_textures(
            Some(tex(side(blocks), side(blocks), &bytes, TextureWrap::Clamp)),
            None,
            1.0,
        )
        .expect("textures");
    for (d, inten) in [(1.0f64, 5.0f64), (2.0, 20.0), (1.5, 9.0), (0.8, 2.0)] {
        let light = [PointLight::new(
            [0.0, 0.0, d as f32],
            [1.0; 3],
            inten as f32,
            RANGE as f32,
        )];
        let img = render_one(
            ctx,
            &mut r,
            &cam,
            mesh,
            MaterialParams::lambert([1.0; 3]),
            &light,
            &[Some(id)],
        );
        if (d, inten) == (1.0, 5.0) {
            write_ppm(&img, sample);
        }
        for qy in 0..2u32 {
            for qx in 0..2u32 {
                let albedo = lin(CHECKER_2X2[(qy * 2 + qx) as usize]);
                if !centre {
                    let (xr, yr) = zone(&cam, qx, qy, 3);
                    let got = mean_rgb(&img, xr, yr);
                    let want = expected_lit_mean(&cam, albedo, inten, d, RANGE, xr, yr);
                    for c in 0..3 {
                        assert!(
                            close(got[c], want[c], 0.03, 1e-4),
                            "d={d} I={inten} quadrant ({qx},{qy}) channel {c}: got {} want {}",
                            got[c],
                            want[c]
                        );
                    }
                    continue;
                }
                // Small region at the quadrant centre (world +-0.25, +-0.25).
                let (cx, cy) = (
                    if qx == 0 { -0.25 } else { 0.25 },
                    if qy == 0 { 0.25 } else { -0.25 },
                );
                let (pi, pj) = (cam.px(cx).floor() as u32, cam.py(cy).floor() as u32);
                assert!((cam.wx(pi) - cx).abs() < 1e-6 && (cam.wy(pj) - cy).abs() < 1e-6);
                let got = mean_rgb(&img, (pi, pi + 1), (pj, pj + 1));
                let r3 = (d * d + cx * cx + cy * cy).sqrt();
                let k = inten / (std::f64::consts::PI * d * d) * (d / r3).powi(3);
                for c in 0..3 {
                    let want = albedo[c] * k;
                    assert!(
                        close(got[c], want, 0.03, 1e-4),
                        "d={d} I={inten} centre ({qx},{qy}) channel {c}: got {} want {want}",
                        got[c]
                    );
                }
            }
        }
    }
}

/// REQ-VIS-003 acceptance 1: a 2x2 sRGB checker (four solid 32x32 blocks of
/// a 64x64 texture, so linear magnification is exact inside each quadrant)
/// under one light; each
/// quadrant's interior region mean (>= 3 px from the quad edge and from the
/// quadrant borders) equals the analytic Lambert integral of the decoded
/// albedo within 3 %, over four light heights / intensities.
#[test]
fn req_vis_003_srgb_checker_quadrant_means() {
    lit_checker_sweep(full_quadrant, false, true, "checker_lit");
}

/// REQ-VIS-003 acceptance 1 (on-axis-equivalent form): the pixel at the
/// centre of each quadrant (it samples the texel centre exactly) equals
/// decoded albedo x I/(pi d^2) x (d/r)^3 within 3 %.
#[test]
fn req_vis_003_srgb_checker_quadrant_centres() {
    lit_checker_sweep(full_quadrant, true, false, "checker_lit_centres");
}

/// REQ-VIS-003 acceptance 1, filter-agnostic variant: the same analytic
/// comparison on the outer part of each quadrant (quad edge to texel
/// centre), where nearest and bilinear magnification agree.
#[test]
fn req_vis_003_srgb_checker_outer_zone_means() {
    lit_checker_sweep(flat_zone, false, false, "checker_lit_outer");
}

/// REQ-VIS-003 / REQ-CAB-002: texel (0,0) is the top-left quadrant, (1,0)
/// top-right, (0,1) bottom-left, (1,1) bottom-right (row 0 of the data is
/// the top row, v down).
#[test]
fn req_vis_003_texel_orientation() {
    let ctx = need_gpu!();
    let cam = Cam::standard();
    let bytes = texels(CHECKER_2X2);
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 1.0);
    let id = r
        .create_material_textures(Some(tex(2, 2, &bytes, TextureWrap::Clamp)), None, 1.0)
        .expect("textures");
    let light = [PointLight::new([0.0, 0.0, 1.5], [1.0; 3], 6.0, 1000.0)];
    let img = render_one(
        ctx,
        &mut r,
        &cam,
        mesh,
        MaterialParams::lambert([1.0; 3]),
        &light,
        &[Some(id)],
    );
    let q = |qx, qy| {
        let (xr, yr) = cam.flat_zone(qx, qy, 3);
        mean_rgb(&img, xr, yr)
    };
    let tl = q(0, 0);
    assert!(
        tl[0] > 3.0 * tl[1] && tl[0] > 3.0 * tl[2],
        "top-left red: {tl:?}"
    );
    let tr = q(1, 0);
    assert!(
        tr[1] > 1.5 * tr[0] && tr[1] > 3.0 * tr[2],
        "top-right green: {tr:?}"
    );
    let bl = q(0, 1);
    assert!(
        bl[2] > 3.0 * bl[0] && bl[2] > 3.0 * bl[1],
        "bottom-left blue: {bl:?}"
    );
    let br = q(1, 1);
    assert!(
        (br[0] - br[1]).abs() < 0.03 * br[0] && (br[1] - br[2]).abs() < 0.03 * br[0],
        "bottom-right grey: {br:?}"
    );
}

const EMIT_TEXELS: [[u8; 4]; 4] = [
    [255, 0, 128, 255],
    [10, 100, 200, 255],
    [200, 200, 20, 255],
    [128, 128, 128, 255],
];

fn emissive_material() -> MaterialParams {
    MaterialParams::lambert([1.0; 3])
}

/// Emissive sweep over `zone` (see `req_vis_003_emissive_texture_adds_decoded_value_times_scale`).
fn emissive_sweep(zone: Zone, blocks: bool) {
    let ctx = need_gpu!();
    let cam = Cam::standard();
    let bytes = pick(EMIT_TEXELS, blocks);
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 1.0);
    for scale in [0.5f32, 1.0, 3.0, 0.0] {
        let id = r
            .create_material_textures(
                None,
                Some(tex(side(blocks), side(blocks), &bytes, TextureWrap::Clamp)),
                scale,
            )
            .expect("textures");
        let img = render_one(
            ctx,
            &mut r,
            &cam,
            mesh,
            emissive_material(),
            &[],
            &[Some(id)],
        );
        for qy in 0..2u32 {
            for qx in 0..2u32 {
                let t = EMIT_TEXELS[(qy * 2 + qx) as usize];
                let (xr, yr) = zone(&cam, qx, qy, 3);
                for j in yr.0..yr.1 {
                    for i in xr.0..xr.1 {
                        let p = img.at(i, j);
                        for c in 0..3 {
                            let want = eotf(t[c]) * f64::from(scale);
                            if scale == 0.0 {
                                assert!(p[c] == 0.0, "scale 0 pixel ({i},{j}) = {p:?}");
                            } else {
                                assert!(
                                    close(f64::from(p[c]), want, 0.01, 2e-3),
                                    "scale {scale} ({qx},{qy}) px ({i},{j}) c{c}: {} vs {want}",
                                    p[c]
                                );
                            }
                        }
                    }
                }
            }
        }
    }
}

/// REQ-VIS-003 acceptance 2: emissive texture only, black environment and no
/// lights: every pixel of each quadrant interior renders decoded value x scale
/// (1 % + 2e-3), scale sweep {0.5, 1, 3}; scale 0 is exactly black.
#[test]
fn req_vis_003_emissive_texture_adds_decoded_value_times_scale() {
    emissive_sweep(full_quadrant, true);
}

/// REQ-VIS-003 acceptance 2, filter-agnostic variant on the outer zone of each
/// quadrant (quad edge to texel centre).
#[test]
fn req_vis_003_emissive_texture_outer_zone() {
    emissive_sweep(flat_zone, false);
}

/// Additivity sweep over `zone`.
fn additive_sweep(zone: Zone, blocks: bool) {
    let ctx = need_gpu!();
    let cam = Cam::standard();
    let em_bytes = pick(EMIT_TEXELS, blocks);
    let base_bytes = pick(CHECKER_2X2, blocks);
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 1.0);

    // Draw emissive + texture * scale.
    let scale = 1.5f32;
    let id = r
        .create_material_textures(
            None,
            Some(tex(
                side(blocks),
                side(blocks),
                &em_bytes,
                TextureWrap::Clamp,
            )),
            scale,
        )
        .unwrap();
    let mut mat = emissive_material();
    mat.emissive = [0.1, 0.0, 0.0];
    let img = render_one(ctx, &mut r, &cam, mesh, mat, &[], &[Some(id)]);
    for qy in 0..2u32 {
        for qx in 0..2u32 {
            let t = EMIT_TEXELS[(qy * 2 + qx) as usize];
            let (xr, yr) = zone(&cam, qx, qy, 3);
            let got = mean_rgb(&img, xr, yr);
            for c in 0..3 {
                let want = eotf(t[c]) * f64::from(scale) + if c == 0 { 0.1 } else { 0.0 };
                assert!(
                    close(got[c], want, 0.01, 2e-3),
                    "draw emissive ({qx},{qy}) c{c}: {} vs {want}",
                    got[c]
                );
            }
        }
    }

    // Base + emissive textures under one light: additive within 3 %.
    let (d, inten) = (1.5f64, 8.0f64);
    let light = [PointLight::new(
        [0.0, 0.0, d as f32],
        [1.0; 3],
        inten as f32,
        1000.0,
    )];
    let both = r
        .create_material_textures(
            Some(tex(
                side(blocks),
                side(blocks),
                &base_bytes,
                TextureWrap::Clamp,
            )),
            Some(tex(
                side(blocks),
                side(blocks),
                &em_bytes,
                TextureWrap::Clamp,
            )),
            scale,
        )
        .unwrap();
    let img = render_one(
        ctx,
        &mut r,
        &cam,
        mesh,
        MaterialParams::lambert([1.0; 3]),
        &light,
        &[Some(both)],
    );
    for qy in 0..2u32 {
        for qx in 0..2u32 {
            let i = (qy * 2 + qx) as usize;
            let (xr, yr) = zone(&cam, qx, qy, 3);
            let got = mean_rgb(&img, xr, yr);
            let lit = expected_lit_mean(&cam, lin(CHECKER_2X2[i]), inten, d, RANGE, xr, yr);
            let em = lin(EMIT_TEXELS[i]);
            for c in 0..3 {
                let want = lit[c] + em[c] * f64::from(scale);
                assert!(
                    close(got[c], want, 0.03, 2e-3),
                    "base+emissive ({qx},{qy}) c{c}: {} vs {want}",
                    got[c]
                );
            }
        }
    }
}

/// REQ-VIS-003: the draw's own emissive adds to texture x scale; with a base
/// texture under a light the result is base-lit term + emissive term (3 %).
#[test]
fn req_vis_003_emissive_is_additive() {
    additive_sweep(full_quadrant, true);
}

/// REQ-VIS-003: the additivity check on the outer zone of each quadrant
/// (filter-agnostic).
#[test]
fn req_vis_003_emissive_is_additive_outer_zone() {
    additive_sweep(flat_zone, false);
}

/// A 256x256 1-pixel black/white checker (opaque).
fn big_checker() -> Vec<u8> {
    let mut v = Vec::with_capacity(256 * 256 * 4);
    for y in 0..256u32 {
        for x in 0..256u32 {
            let c = if (x + y) % 2 == 0 { 255 } else { 0 };
            v.extend_from_slice(&[c, c, c, 255]);
        }
    }
    v
}

/// REQ-VIS-003 acceptance 3 / REQ-CAB-002: a minified 1-pixel checker
/// averages 0.5 +- 2 % with no tile variance. Footprint sweep: 7 px (36 texels
/// per pixel, region mean), 6 px, 20 px and 48 px (5.3 texels per pixel; every
/// 4x4 sub-block mean within 2 %).
#[test]
fn req_vis_003_minified_checker_averages_half() {
    let ctx = need_gpu!();
    let bytes = big_checker();
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 1.0);
    let id = r
        .create_material_textures(None, Some(tex(256, 256, &bytes, TextureWrap::Repeat)), 1.0)
        .expect("textures");
    for footprint in [7.0f64, 6.0, 20.0, 48.0] {
        let cam = Cam::with_quad_pixels(footprint, 40.0);
        let img = render_one(
            ctx,
            &mut r,
            &cam,
            mesh,
            emissive_material(),
            &[],
            &[Some(id)],
        );
        let tag = format!("minified_{}px", footprint as u32);
        write_ppm(&img, &tag);
        let l = cam.px(-0.5).ceil() as u32;
        let rr = cam.px(0.5).floor() as u32;
        let t = cam.py(0.5).ceil() as u32;
        let b = cam.py(-0.5).floor() as u32;
        assert!(256.0 / footprint >= 5.0, "footprint {footprint}");
        if footprint <= 8.0 {
            assert!(
                rr - l >= 2 && b - t >= 2,
                "interior too small at {footprint}"
            );
            let m = mean_rgb(&img, (l, rr), (t, b));
            for c in 0..3 {
                assert!(
                    (m[c] - 0.5).abs() <= 0.01,
                    "footprint {footprint}px: region mean c{c} = {} (want 0.5 +- 2 %)",
                    m[c]
                );
            }
        } else {
            let (x0, x1, y0, y1) = (l + 2, rr - 2, t + 2, b - 2);
            let mut blocks = 0;
            let mut y = y0;
            while y + 4 <= y1 {
                let mut x = x0;
                while x + 4 <= x1 {
                    let m = mean_rgb(&img, (x, x + 4), (y, y + 4));
                    for c in 0..3 {
                        assert!(
                            (m[c] - 0.5).abs() <= 0.01,
                            "footprint {footprint}px block ({x},{y}) c{c} = {}",
                            m[c]
                        );
                    }
                    blocks += 1;
                    x += 4;
                }
                y += 4;
            }
            assert!(blocks >= 4, "too few blocks: {blocks}");
        }
    }
}

/// REQ-VIS-003: mips are not over-selected. An 8x8 checker magnified onto a
/// 100-pixel quad shows near-1 / near-0 at each texel centre (0.9 / 0.1).
#[test]
fn req_vis_003_magnified_checker_not_blurred() {
    let ctx = need_gpu!();
    let mut bytes = Vec::new();
    for y in 0..8u32 {
        for x in 0..8u32 {
            let c = if (x + y) % 2 == 0 { 255 } else { 0 };
            bytes.extend_from_slice(&[c, c, c, 255]);
        }
    }
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 1.0);
    let id = r
        .create_material_textures(None, Some(tex(8, 8, &bytes, TextureWrap::Repeat)), 1.0)
        .unwrap();
    let cam = Cam::with_quad_pixels(100.0, 40.0);
    let img = render_one(
        ctx,
        &mut r,
        &cam,
        mesh,
        emissive_material(),
        &[],
        &[Some(id)],
    );
    write_ppm(&img, "magnified");
    for ty in 0..8u32 {
        for tx in 0..8u32 {
            let wx = -0.5 + (f64::from(tx) + 0.5) / 8.0;
            let wy = 0.5 - (f64::from(ty) + 0.5) / 8.0;
            let (pi, pj) = cam.pixel_of(wx, wy);
            let p = img.at(pi, pj);
            for c in 0..3 {
                if (tx + ty) % 2 == 0 {
                    assert!(p[c] > 0.9, "texel ({tx},{ty}) white centre = {p:?}");
                } else {
                    assert!(p[c] < 0.1, "texel ({tx},{ty}) black centre = {p:?}");
                }
            }
        }
    }
}

const WRAP_TEXELS: [[u8; 4]; 4] = [
    [255, 0, 0, 255],
    [0, 255, 0, 255],
    [0, 0, 255, 255],
    [255, 255, 0, 255],
];

/// Centre pixel of cell (c, r) of the 4x4 grid over the size-1 quad.
fn cell_pixel(cam: &Cam, c: u32, r: u32) -> (u32, u32) {
    let x = -0.5 + 0.25 * (f64::from(c) + 0.5);
    let y = 0.5 - 0.25 * (f64::from(r) + 0.5);
    cam.pixel_of(x, y)
}

/// REQ-CAB-002 (art surfaces) / REQ-VIS-003: UVs scaled to [0,2]: Repeat
/// shows four copies of the 2x2 pattern, Clamp extends the last texel over
/// the right and bottom halves.
#[test]
fn req_cab_002_repeat_and_clamp_wrap() {
    let ctx = need_gpu!();
    let cam = Cam::standard();
    let bytes = texels(WRAP_TEXELS);
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 2.0);
    for (wrap, name) in [
        (TextureWrap::Repeat, "repeat"),
        (TextureWrap::Clamp, "clamp"),
    ] {
        let id = r
            .create_material_textures(None, Some(tex(2, 2, &bytes, wrap)), 1.0)
            .unwrap();
        let img = render_one(
            ctx,
            &mut r,
            &cam,
            mesh,
            emissive_material(),
            &[],
            &[Some(id)],
        );
        write_ppm(&img, &format!("wrap_{name}"));
        for row in 0..4u32 {
            for col in 0..4u32 {
                let (tx, ty) = match wrap {
                    TextureWrap::Repeat => (col % 2, row % 2),
                    TextureWrap::Clamp => (col.min(1), row.min(1)),
                };
                let t = WRAP_TEXELS[(ty * 2 + tx) as usize];
                let (pi, pj) = cell_pixel(&cam, col, row);
                let p = img.at(pi, pj);
                for c in 0..3 {
                    let want = eotf(t[c]);
                    assert!(
                        (f64::from(p[c]) - want).abs() <= 0.08,
                        "{name} cell ({col},{row}) c{c}: {} vs {want}",
                        p[c]
                    );
                }
            }
        }
    }
}

/// REQ-CAB-002: base Repeat and emissive Clamp in one material behave
/// independently (each keeps its own sampler).
#[test]
fn req_cab_002_mixed_wrap_modes_are_independent() {
    let ctx = need_gpu!();
    let cam = Cam::standard();
    let base = texels(CHECKER_2X2);
    let em = texels(WRAP_TEXELS);
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 2.0);
    let (d, inten, scale) = (1.5f64, 4.0f64, 0.5f32);
    let light = [PointLight::new(
        [0.0, 0.0, d as f32],
        [1.0; 3],
        inten as f32,
        1000.0,
    )];
    let id = r
        .create_material_textures(
            Some(tex(2, 2, &base, TextureWrap::Repeat)),
            Some(tex(2, 2, &em, TextureWrap::Clamp)),
            scale,
        )
        .unwrap();
    let img = render_one(
        ctx,
        &mut r,
        &cam,
        mesh,
        MaterialParams::lambert([1.0; 3]),
        &light,
        &[Some(id)],
    );
    for row in 0..4u32 {
        for col in 0..4u32 {
            let b = CHECKER_2X2[((row % 2) * 2 + col % 2) as usize];
            let e = WRAP_TEXELS[((row.min(1)) * 2 + col.min(1)) as usize];
            let (pi, pj) = cell_pixel(&cam, col, row);
            let lit = lambert_at(lin(b), inten, d, RANGE, cam.wx(pi), cam.wy(pj));
            let ev = lin(e);
            let p = img.at(pi, pj);
            for c in 0..3 {
                let want = lit[c] + ev[c] * f64::from(scale);
                assert!(
                    (f64::from(p[c]) - want).abs() <= 0.08,
                    "cell ({col},{row}) c{c}: {} vs {want}",
                    p[c]
                );
            }
        }
    }
}

/// The untextured scene of deliverable 11: a no-UV sphere and two UV quads.
fn identity_scene(
    ctx: &GpuContext,
    r: &mut PbrRenderer,
    mats: &[Option<MaterialTexturesId>],
    textured: bool,
) -> HdrImage {
    let sphere = MeshGeometry::uv_sphere(0.45, 24, 12);
    let s = r
        .upload_mesh_data(&sphere.positions, &sphere.normals, &sphere.indices)
        .unwrap();
    let q = quad_mesh(r, 1.0);
    let cam = PbrCamera::look_at(
        [0.3, -2.2, 2.0],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        0.8,
        1.0,
        0.1,
        20.0,
    );
    let mut metal = DrawItem::new(q, translation([0.9, 0.2, 0.05]), MaterialKind::ChromeSteel);
    metal.material.metallic = 1.0;
    let draws = [
        DrawItem::new(s, translation([-0.4, 0.0, 0.3]), MaterialKind::CeramicPearl),
        DrawItem::new(q, IDENTITY, MaterialKind::PlayfieldWood),
        metal,
    ];
    assert!(draws[1].material.clearcoat > 0.0, "scene has a clear coat");
    let lights = [
        PointLight::new([-1.0, -1.0, 2.0], [1.0, 0.9, 0.8], 6.0, 20.0),
        PointLight::new([1.5, 0.5, 1.0], [0.3, 0.5, 1.0], 3.0, 20.0),
    ];
    let mut f = FrameDesc::new(&cam, &lights, &draws);
    f.clear = [0.02, 0.03, 0.04, 1.0];
    if textured {
        r.render_textured_to_image(ctx, &f, mats).unwrap()
    } else {
        r.render_to_image(ctx, &f).unwrap()
    }
}

/// Bits of the binary16 value `v` (an f32 that is exactly an f16 value, as
/// every Rgba16Float readback is). Zero, subnormals and normals of either
/// sign are handled; mantissa bits below f16 precision are truncated and a
/// magnitude above the f16 range maps to infinity, so a value that is not an
/// f16 value fails the round trip through [`f16_to_f32`].
///
/// # Panics
///
/// On NaN or infinity.
fn f32_to_f16_bits(v: f32) -> u16 {
    assert!(v.is_finite(), "f32_to_f16_bits: non-finite value {v}");
    let bits = v.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let a = v.abs();
    if a == 0.0 {
        return sign;
    }
    let exp = ((bits >> 23) & 0xff) as i32 - 127;
    if exp < -14 {
        // f16 subnormal: a = m * 2^-24 with m < 1024.
        let m = (f64::from(a) * 16_777_216.0) as u32;
        return sign | m.min(0x3ff) as u16;
    }
    let e16 = exp + 15;
    if e16 >= 31 {
        return sign | 0x7c00;
    }
    sign | ((e16 as u16) << 10) | ((bits >> 13) & 0x3ff) as u16
}

/// The f32 value of the binary16 bits `h`.
fn f16_to_f32(h: u16) -> f32 {
    let sign = if h & 0x8000 != 0 { -1.0f64 } else { 1.0 };
    let exp = i32::from((h >> 10) & 0x1f);
    let mant = f64::from(h & 0x3ff);
    let mag = match exp {
        0 => mant * 2f64.powi(-24),
        31 if mant == 0.0 => f64::INFINITY,
        31 => f64::NAN,
        _ => (1.0 + mant / 1024.0) * 2f64.powi(exp - 15),
    };
    (sign * mag) as f32
}

/// Distance in f16 ULPs between two f16 bit patterns: their positions on the
/// monotonic f16 number line (+0 and -0 coincide).
fn f16_ulp_distance(a: u16, b: u16) -> u32 {
    fn key(h: u16) -> i32 {
        if h & 0x8000 != 0 {
            -i32::from(h & 0x7fff)
        } else {
            i32::from(h)
        }
    }
    key(a).abs_diff(key(b))
}

/// The f16 bits of a readback value, failing the test if the value is not an
/// Rgba16Float value (the format assumption behind the ULP bound).
fn readback_f16(v: f32, image: &str, pixel: usize, c: usize) -> u16 {
    assert!(
        v.is_finite(),
        "{image} pixel {pixel} c{c}: non-finite readback {v}"
    );
    let h = f32_to_f16_bits(v);
    assert_eq!(
        f16_to_f32(h).to_bits(),
        v.to_bits(),
        "{image} pixel {pixel} c{c}: readback {v} is not an Rgba16Float value"
    );
    h
}

/// The f16 helpers of `req_vis_003_untextured_path_is_unchanged` (no GPU).
#[test]
fn req_vis_003_f16_ulp_helpers() {
    assert_eq!(f32_to_f16_bits(0.0), 0x0000);
    assert_eq!(f32_to_f16_bits(-0.0), 0x8000);
    assert_eq!(f16_ulp_distance(0x0000, 0x8000), 0);
    assert_eq!(f32_to_f16_bits(1.0), 0x3c00);
    assert_eq!(f32_to_f16_bits(-2.0), 0xc000);
    assert_eq!(f32_to_f16_bits(65504.0), 0x7bff);
    let a = f32_to_f16_bits(1794.0 / 8192.0);
    let b = f32_to_f16_bits(1795.0 / 8192.0);
    assert_eq!(f16_ulp_distance(a, b), 1);
    // The Metal failure of main run 47629585725 (adjacent f16 values).
    assert_eq!(
        f16_ulp_distance(f32_to_f16_bits(0.218_994_14), f32_to_f16_bits(0.219_116_21)),
        1
    );
    assert_eq!(f32_to_f16_bits(2f32.powi(-24)), 0x0001);
    assert_eq!(f32_to_f16_bits(-(2f32.powi(-24))), 0x8001);
    assert_eq!(f32_to_f16_bits(1023.0 * 2f32.powi(-24)), 0x03ff);
    assert_eq!(f32_to_f16_bits(2f32.powi(-14)), 0x0400);
    assert_eq!(f16_ulp_distance(0x03ff, 0x0400), 1);
    assert_eq!(f16_ulp_distance(0x3bff, 0x3c00), 1);
    assert_eq!(f16_ulp_distance(0x8001, 0x0001), 2);
    // Every finite f16 value round-trips.
    for h in 0..=u16::MAX {
        if h & 0x7c00 == 0x7c00 {
            continue;
        }
        let v = f16_to_f32(h);
        assert_eq!(f32_to_f16_bits(v), h, "bits {h:#06x}");
        assert_eq!(readback_f16(v, "helper", 0, 0), h);
    }
    // Values that are not f16 values fail the round trip.
    for v in [0.1f32, 1.0 + f32::EPSILON, 2f32.powi(-25), 70000.0] {
        let h = f32_to_f16_bits(v);
        assert_ne!(f16_to_f32(h).to_bits(), v.to_bits(), "{v}");
    }
}

#[test]
#[should_panic(expected = "non-finite")]
fn req_vis_003_f16_helper_rejects_nan() {
    f32_to_f16_bits(f32::NAN);
}

#[test]
#[should_panic(expected = "non-finite")]
fn req_vis_003_f16_helper_rejects_infinity() {
    f32_to_f16_bits(f32::NEG_INFINITY);
}

/// REQ-VIS-003 acceptance 4: with no textures bound the textured entry point
/// renders bit-identically to `render_to_image`. A `Some(id)` made from
/// (None, None, 1.0) matches within one Rgba16Float ULP on c0..c2 with exact
/// alpha, and at most 1 % of all channels may differ at all: the textured
/// and untextured shaders are different pipelines (vs_main_tex / fs_opaque_tex
/// against fs_opaque) that the driver compiles separately (e.g. Metal with
/// fast math on), so a few f32 ULP can flip an f16 rounding even though the
/// multiply by 1.0 and add of 0.0 are exact. See docs/DECISIONS.md
/// "#386 KP-167 — Default-texture identity is asserted to one Rgba16Float
/// ULP" (and "#93 KP-013 — material texture binding").
#[test]
fn req_vis_003_untextured_path_is_unchanged() {
    let ctx = need_gpu!();
    let mut r = renderer(ctx);
    let reference = identity_scene(ctx, &mut r, &[], false);
    let none = identity_scene(ctx, &mut r, &[None, None, None], true);
    assert_eq!(reference.pixels.len(), none.pixels.len());
    for (i, (a, b)) in reference.pixels.iter().zip(&none.pixels).enumerate() {
        for c in 0..4 {
            assert_eq!(
                a[c].to_bits(),
                b[c].to_bits(),
                "pixel {i} channel {c}: {a:?} vs {b:?}"
            );
        }
    }
    let id = r
        .create_material_textures(None, None, 1.0)
        .expect("defaults");
    let dflt = identity_scene(ctx, &mut r, &[None, Some(id), Some(id)], true);
    assert_eq!(reference.pixels.len(), dflt.pixels.len());
    let total = reference.pixels.len() * 4;
    let budget = total / 100;
    // D30 analytic guard: the reference is not blank, so the 1 % budget
    // cannot pass on an empty render (clear colour f.clear = [0.02, 0.03,
    // 0.04, 1]).
    let clear = [0.02f32, 0.03, 0.04];
    let lit = reference
        .pixels
        .iter()
        .filter(|p| (0..3).any(|c| (p[c] - clear[c]).abs() > 1e-3))
        .count();
    assert!(
        lit > budget && lit < reference.pixels.len(),
        "reference must show the scene over the clear colour: {lit} of {} pixels lit, budget {budget}",
        reference.pixels.len()
    );
    let mut differing = 0usize;
    let mut first = None;
    for (i, (a, b)) in reference.pixels.iter().zip(&dflt.pixels).enumerate() {
        for c in 0..4 {
            let ha = readback_f16(a[c], "reference", i, c);
            let hb = readback_f16(b[c], "default textures", i, c);
            let ulps = f16_ulp_distance(ha, hb);
            let allowed = if c == 3 { 0 } else { 1 };
            assert!(
                ulps <= allowed,
                "default textures pixel {i} c{c}: {} vs {} ({ulps} f16 ULP, allowed {allowed})",
                a[c],
                b[c]
            );
            if ulps > 0 {
                differing += 1;
                first.get_or_insert((i, c, a[c], b[c]));
            }
        }
    }
    eprintln!("req_vis_003 default-texture differing channels: {differing}/{total}");
    assert!(
        differing <= budget,
        "default textures: {differing} of {total} channels differ by 1 f16 ULP, budget {budget}; first (pixel, channel, reference, default) = {first:?}"
    );
}

/// R11 / REQ-VIS-003: bad arguments are errors, never panics, and leave the
/// renderer usable.
#[test]
fn r11_errors_and_robustness() {
    let ctx = need_gpu!();
    let cam = Cam::standard();
    let bytes = texels(CHECKER_2X2);
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 1.0);
    let q = MeshGeometry::quad(1.0);
    let plain = r
        .upload_mesh_data(&q.positions, &q.normals, &q.indices)
        .unwrap();
    let good = r
        .create_material_textures(Some(tex(2, 2, &bytes, TextureWrap::Clamp)), None, 1.0)
        .unwrap();

    let cameras = cam.camera();
    let lights: [PointLight; 0] = [];
    let draws = [DrawItem::new(mesh, IDENTITY, MaterialKind::PlayfieldWood)];
    let frame = FrameDesc::new(&cameras, &lights, &draws);
    // Length mismatch (both entry points).
    assert!(r.render_textured_to_image(ctx, &frame, &[]).is_err());
    assert!(
        r.render_textured_to_image(ctx, &frame, &[None, None])
            .is_err()
    );
    let mut enc = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    assert!(
        r.encode_textured(&mut enc, &frame, &[Some(good), None])
            .is_err()
    );
    drop(enc);
    // Some(id) on a mesh without UVs.
    let draws_plain = [DrawItem::new(plain, IDENTITY, MaterialKind::PlayfieldWood)];
    let frame_plain = FrameDesc::new(&cameras, &lights, &draws_plain);
    assert!(
        r.render_textured_to_image(ctx, &frame_plain, &[Some(good)])
            .is_err()
    );
    // None on the no-UV mesh is fine.
    assert!(
        r.render_textured_to_image(ctx, &frame_plain, &[None])
            .is_ok()
    );

    // Invalid images, in either slot.
    let short = [0u8; 15];
    let long = [0u8; 17];
    let wide = vec![0u8; 16385 * 4];
    let bad: Vec<(u32, u32, &[u8])> = vec![
        (0, 2, &bytes[..]),
        (2, 0, &bytes[..]),
        (0, 0, &[]),
        (2, 2, &short[..]),
        (2, 2, &long[..]),
        (16385, 1, &wide[..]),
        (1, 16385, &wide[..]),
        (u32::MAX, u32::MAX, &[]),
    ];
    for (w, h, data) in &bad {
        let t = tex(*w, *h, data, TextureWrap::Repeat);
        assert!(
            r.create_material_textures(Some(t), None, 1.0).is_err(),
            "base {w}x{h} len {}",
            data.len()
        );
        assert!(
            r.create_material_textures(None, Some(t), 1.0).is_err(),
            "emissive {w}x{h} len {}",
            data.len()
        );
    }
    // Invalid emissive scale.
    for s in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, -0.001] {
        assert!(
            r.create_material_textures(None, Some(tex(2, 2, &bytes, TextureWrap::Clamp)), s)
                .is_err(),
            "scale {s}"
        );
    }
    // Larger than the adapter's maximum 2-D dimension.
    let max = ctx.device().limits().max_texture_dimension_2d;
    if (1..65_536).contains(&max) {
        let data = vec![255u8; (max as usize + 1) * 4];
        let t = tex(max + 1, 1, &data, TextureWrap::Clamp);
        assert!(r.create_material_textures(Some(t), None, 1.0).is_err());
        let t = tex(1, max + 1, &data, TextureWrap::Clamp);
        assert!(r.create_material_textures(None, Some(t), 1.0).is_err());
    } else {
        println!("adapter max dimension {max}: oversize-texture check not applicable");
    }
    // The renderer still works after all the rejections.
    let img = render_one(
        ctx,
        &mut r,
        &cam,
        mesh,
        emissive_material(),
        &[],
        &[Some(good)],
    );
    assert!(img.pixels.iter().all(|p| p.iter().all(|v| v.is_finite())));
}

/// REQ-VIS-003: 50 textured materials, ids distinct, each renders its own
/// colour.
#[test]
fn req_vis_003_fifty_materials_distinct() {
    let ctx = need_gpu!();
    let cam = Cam::standard();
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 1.0);
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for i in 0..50u32 {
        let px = [(i * 5) as u8, (255 - i * 5) as u8, (i * 3 + 20) as u8, 255];
        let id = r
            .create_material_textures(None, Some(tex(1, 1, &px, TextureWrap::Clamp)), 1.0)
            .expect("material");
        assert!(seen.insert(id), "id {i} repeated");
        ids.push((id, px));
    }
    for (id, px) in ids {
        let img = render_one(
            ctx,
            &mut r,
            &cam,
            mesh,
            emissive_material(),
            &[],
            &[Some(id)],
        );
        let m = mean_rgb(&img, (60, 68), (60, 68));
        let t = lin(px);
        for c in 0..3 {
            assert!(
                close(m[c], t[c], 0.01, 2e-3),
                "{px:?} c{c}: {} vs {}",
                m[c],
                t[c]
            );
        }
    }
}
