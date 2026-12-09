//! #94 KP-014 independent spec tests (GPU): normal (tangent space),
//! metallic-roughness and occlusion textures in the textured PBR material
//! binding (REQ-VIS-004, docs/SPEC.md §7: distinct materials such as chrome,
//! brushed steel, rubber, plastic, wood). Black-box and analytic only (image
//! policy D30: analytic assertions first, no stored snapshots; sample renders
//! go to the system temp directory for the verifier's visual checklist).
//!
//! Quad scene: `MeshGeometry::quad(1.0)` face-on at z = 0 (normal +z), camera
//! on +z looking at the origin with up = +y, so +x is screen right and +y
//! screen up. UVs are u = x + 1/2, v = 1/2 - y (glTF, v down; texel (0,0) is
//! the top-left corner). The tangent frame comes from the public
//! `generate_tangents`: T = +x (increasing u), B = w * cross(N, T) = the
//! direction of increasing v = -y (w = -1 for v-down UVs).
//!
//! Oracles come from the brief's SEMANTICS only: the normal decode
//! `clamp((b - 128)/127) * normal_scale`, Lambert radiance
//! `albedo/pi * I/r^2 * max(0, n.l)`, MR factors `G/255`, `B/255`, occlusion
//! `1 + s (R/255 - 1)` on the ambient term only.
//!
//! Without an adapter every test prints a SKIP note and passes, unless
//! `PIN_REQUIRE_GPU=1`.
#![allow(clippy::needless_range_loop, clippy::too_many_arguments)]
#![cfg(feature = "gpu-tests")]

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::OnceLock;

use pin_render::gpu::{GpuContext, GpuError, context_for_tests};
use pin_render::pbr::math::{IDENTITY, Mat4, PbrCamera, translation};
use pin_render::pbr::{
    DrawItem, Environment, FrameDesc, HdrImage, MaterialKind, MaterialParams, MaterialTextureSet,
    MaterialTexturesId, MeshGeometry, MeshId, PbrRenderer, PointLight, TextureImage, TextureWrap,
    generate_tangents,
};

const N: u32 = 128;
const PI: f64 = std::f64::consts::PI;

fn gpu() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("spec_kp014_material_textures_gpu"))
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
// Reference models (brief SEMANTICS)
// ---------------------------------------------------------------------------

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

/// Reference decode of a normal-map texel (brief SEMANTICS; the same model is
/// property-tested in `spec_kp014_material_textures_cpu.rs`).
fn decode_normal(t: [u8; 4], scale: f64) -> [f64; 3] {
    let c = |b: u8| (f64::from(b) - 128.0) / 127.0;
    let x = c(t[0]).clamp(-1.0, 1.0) * scale;
    let y = c(t[1]).clamp(-1.0, 1.0) * scale;
    let z = c(t[2]).clamp(0.0, 1.0);
    let l = (x * x + y * y + z * z).sqrt();
    if l < 1e-6 {
        [0.0, 0.0, 1.0]
    } else {
        [x / l, y / l, z / l]
    }
}

/// Texel of a normal tilted by `deg` toward +T (`axis` 0) or +B (`axis` 1);
/// a negative angle tilts toward -T / -B (brief item 1 byte formula).
fn tilt_texel(deg: f64, axis: usize) -> [u8; 4] {
    let s = deg.to_radians().sin();
    let c = deg.to_radians().cos();
    let mut t = [128u8, 128, (128.0 + 127.0 * c).round() as u8, 255];
    t[axis] = (128.0 + 127.0 * s).round() as u8;
    t
}

const IDENTITY_TEXEL: [u8; 4] = [128, 128, 255, 255];

type V3 = [f64; 3];

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn norm(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    [a[0] / l, a[1] / l, a[2] / l]
}
fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// World tangent frame (T, B, N) of the test quad, from the public tangent
/// generator over the same UVs the quad is uploaded with (B = w cross(N, T)).
fn quad_frame() -> (V3, V3, V3) {
    let q = MeshGeometry::quad(1.0);
    let uvs = quad_uvs(&q, 1.0);
    let t = generate_tangents(&q.positions, &q.normals, &uvs, &q.indices).expect("tangents");
    let n0 = q.normals[0];
    let nn = [f64::from(n0[0]), f64::from(n0[1]), f64::from(n0[2])];
    let tt = [f64::from(t[0][0]), f64::from(t[0][1]), f64::from(t[0][2])];
    let w = f64::from(t[0][3]);
    let c = cross(nn, tt);
    let bb = [w * c[0], w * c[1], w * c[2]];
    for (i, tv) in t.iter().enumerate() {
        assert_eq!(*tv, t[0], "quad tangent {i} differs");
    }
    (tt, bb, nn)
}

/// The decoded tangent-space normal of `texel` in world space on the quad.
fn world_normal(texel: [u8; 4], scale: f64) -> V3 {
    let (t, b, n) = quad_frame();
    let d = decode_normal(texel, scale);
    norm([
        d[0] * t[0] + d[1] * b[0] + d[2] * n[0],
        d[0] * t[1] + d[1] * b[1] + d[2] * n[1],
        d[0] * t[2] + d[1] * b[2] + d[2] * n[2],
    ])
}

/// Lambert radiance at world point `p` with shading normal `n`, white point
/// light `inten` at `light`, range window of `range`, albedo 1.
fn lambert(p: V3, n: V3, light: V3, inten: f64, range: f64) -> f64 {
    let dl = sub(light, p);
    let r2 = dot(dl, dl);
    let r = r2.sqrt();
    let l = [dl[0] / r, dl[1] / r, dl[2] / r];
    let w = (1.0 - (r / range).powi(4)).max(0.0).powi(2);
    inten / (PI * r2) * dot(n, l).max(0.0) * w
}

// ---------------------------------------------------------------------------
// Camera, meshes, rendering
// ---------------------------------------------------------------------------

/// Pinhole camera over the z = 0 plane.
#[derive(Copy, Clone)]
struct Cam {
    d: f64,
    fov_deg: f64,
}

impl Cam {
    /// Camera whose quad (size 1) is `pixels` pixels wide.
    fn with_quad_pixels(pixels: f64, fov_deg: f64) -> Cam {
        let t = (fov_deg.to_radians() / 2.0).tan();
        let h = f64::from(N) / (2.0 * pixels);
        Cam { d: h / t, fov_deg }
    }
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
            200.0,
        )
    }
    fn px(&self, x: f64) -> f64 {
        (x / self.h() + 1.0) / 2.0 * f64::from(N)
    }
    fn py(&self, y: f64) -> f64 {
        (1.0 - y / self.h()) / 2.0 * f64::from(N)
    }
    fn wx(&self, i: u32) -> f64 {
        ((f64::from(i) + 0.5) / f64::from(N) * 2.0 - 1.0) * self.h()
    }
    fn wy(&self, j: u32) -> f64 {
        (1.0 - (f64::from(j) + 0.5) / f64::from(N) * 2.0) * self.h()
    }
    fn pixel_of(&self, x: f64, y: f64) -> (u32, u32) {
        (self.px(x).floor() as u32, self.py(y).floor() as u32)
    }
    /// Pixel ranges `[x0, x1)`, `[y0, y1)` of the central third of the quad
    /// (world |x|, |y| <= 1/6).
    fn central_third(&self) -> ((u32, u32), (u32, u32)) {
        let s = 1.0 / 6.0;
        (
            (self.px(-s).ceil() as u32, self.px(s).floor() as u32),
            (self.py(s).ceil() as u32, self.py(-s).floor() as u32),
        )
    }
}

fn quad_uvs(q: &MeshGeometry, uv_scale: f32) -> Vec<[f32; 2]> {
    q.positions
        .iter()
        .map(|p| [(p[0] + 0.5) * uv_scale, (0.5 - p[1]) * uv_scale])
        .collect()
}

fn quad_mesh(r: &mut PbrRenderer, uv_scale: f32) -> MeshId {
    let q = MeshGeometry::quad(1.0);
    r.upload_mesh_data_uv(
        &q.positions,
        &q.normals,
        &quad_uvs(&q, uv_scale),
        &q.indices,
    )
    .expect("quad")
}

/// UV sphere with u = s / segments, v = r / rings (the vertex order of
/// `uv_sphere`, as in the #92 tests), times `uv_scale`.
fn sphere_mesh(r: &mut PbrRenderer, radius: f32, uv_scale: f32) -> MeshId {
    let (segs, rings) = (48u32, 24u32);
    let s = MeshGeometry::uv_sphere(radius, segs, rings);
    let mut uvs = Vec::new();
    for ri in 0..=rings {
        for si in 0..=segs {
            uvs.push([
                si as f32 / segs as f32 * uv_scale,
                ri as f32 / rings as f32 * uv_scale,
            ]);
        }
    }
    assert_eq!(uvs.len(), s.positions.len(), "uv_sphere vertex layout");
    r.upload_mesh_data_uv(&s.positions, &s.normals, &uvs, &s.indices)
        .expect("sphere")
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

/// A `w` x `h` image of one texel value.
fn solid(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
    px.iter()
        .copied()
        .cycle()
        .take((w * h * 4) as usize)
        .collect()
}

fn set() -> MaterialTextureSet<'static> {
    MaterialTextureSet::default()
}

/// One draw of `mesh` (identity model) with `material`; `env`, no GI, black
/// clear.
fn render_one(
    ctx: &GpuContext,
    r: &mut PbrRenderer,
    cam: &Cam,
    mesh: MeshId,
    material: MaterialParams,
    lights: &[PointLight],
    env: Environment,
    mats: &[Option<MaterialTexturesId>],
) -> HdrImage {
    let camera = cam.camera();
    let mut draws = [DrawItem::new(mesh, IDENTITY, MaterialKind::PlayfieldWood)];
    draws[0].material = material;
    let mut f = FrameDesc::new(&camera, lights, &draws);
    f.environment = env;
    f.gi = [0.0; 4];
    f.clear = [0.0, 0.0, 0.0, 1.0];
    r.render_textured_to_image(ctx, &f, mats).expect("render")
}

fn mean_rgb(img: &HdrImage, x: (u32, u32), y: (u32, u32)) -> [f64; 3] {
    assert!(x.1 > x.0 && y.1 > y.0, "empty region {x:?} {y:?}");
    let m = img.region_mean(x.0, y.0, x.1, y.1);
    [f64::from(m[0]), f64::from(m[1]), f64::from(m[2])]
}

fn all_finite(img: &HdrImage) -> bool {
    img.pixels.iter().all(|p| p.iter().all(|v| v.is_finite()))
}

/// Writes a tone-clamped PNG sample to the system temp directory (never the
/// repository) and prints its path for the verifier.
fn write_png(img: &HdrImage, name: &str) -> PathBuf {
    let path = std::env::temp_dir().join(format!("kp014_{name}.png"));
    let rgba = img.to_srgb8();
    image::save_buffer(&path, &rgba, img.width, img.height, image::ColorType::Rgba8)
        .expect("write png");
    println!("SAMPLE IMAGE: {}", path.display());
    path
}

// ---------------------------------------------------------------------------
// f16 comparison helpers (as in #93)
// ---------------------------------------------------------------------------

/// Bits of the binary16 value `v` (an f32 that is exactly an f16 value).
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
        let m = (f64::from(a) * 16_777_216.0) as u32;
        return sign | m.min(0x3ff) as u16;
    }
    let e16 = exp + 15;
    if e16 >= 31 {
        return sign | 0x7c00;
    }
    sign | ((e16 as u16) << 10) | ((bits >> 13) & 0x3ff) as u16
}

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

/// Distance on the monotonic f16 number line (+0 and -0 coincide).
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

/// Number of pixels whose colour differs from `clear` (D30 blank guard).
fn lit_pixels(img: &HdrImage, clear: [f32; 3]) -> usize {
    img.pixels
        .iter()
        .filter(|p| (0..3).any(|c| (p[c] - clear[c]).abs() > 1e-3))
        .count()
}

/// Full-image byte identity (every f16 value, all four channels), with the
/// D30 guard that the reference shows the scene on at least `min_lit` pixels.
fn assert_identical(reference: &HdrImage, got: &HdrImage, min_lit: usize, what: &str) {
    assert_eq!(reference.pixels.len(), got.pixels.len(), "{what}: size");
    let lit = lit_pixels(reference, [0.0; 3]);
    assert!(
        lit >= min_lit,
        "{what}: reference shows the scene on {lit} pixels, need {min_lit}"
    );
    for (i, (a, b)) in reference.pixels.iter().zip(&got.pixels).enumerate() {
        for c in 0..4 {
            let ha = readback_f16(a[c], what, i, c);
            let hb = readback_f16(b[c], what, i, c);
            assert_eq!(ha, hb, "{what}: pixel {i} c{c}: {} vs {}", a[c], b[c]);
        }
    }
}

/// Every channel within one f16 ULP (alpha exact) and at most 1 % of all
/// channels differing at all (brief item 4), with the D30 blank guard.
fn assert_within_one_ulp(reference: &HdrImage, got: &HdrImage, min_lit: usize, what: &str) {
    assert_eq!(reference.pixels.len(), got.pixels.len(), "{what}: size");
    let total = reference.pixels.len() * 4;
    let budget = total / 100;
    let lit = lit_pixels(reference, [0.0; 3]);
    assert!(
        lit >= min_lit.max(budget + 1),
        "{what}: reference shows the scene on {lit} pixels, need {}",
        min_lit.max(budget + 1)
    );
    let mut differing = 0usize;
    let mut first = None;
    for (i, (a, b)) in reference.pixels.iter().zip(&got.pixels).enumerate() {
        for c in 0..4 {
            let ha = readback_f16(a[c], what, i, c);
            let hb = readback_f16(b[c], what, i, c);
            let ulps = f16_ulp_distance(ha, hb);
            let allowed = if c == 3 { 0 } else { 1 };
            assert!(
                ulps <= allowed,
                "{what}: pixel {i} c{c}: {} vs {} ({ulps} f16 ULP, allowed {allowed})",
                a[c],
                b[c]
            );
            if ulps > 0 {
                differing += 1;
                first.get_or_insert((i, c, a[c], b[c]));
            }
        }
    }
    assert!(
        differing <= budget,
        "{what}: {differing} of {total} channels differ, budget {budget}; first {first:?}"
    );
}

// ---------------------------------------------------------------------------
// Item 1 / 2: tilted normal map against the analytic cosine lobe
// ---------------------------------------------------------------------------

const SWEEP_DEG: [f64; 8] = [-30.0, 0.0, 30.0, 45.0, 60.0, 75.0, 90.0, 120.0];
const LIGHT_D: f64 = 10.0;
const LIGHT_I: f64 = 300.0;
const RANGE: f64 = 1000.0;

/// Light at angle `deg` from +z toward the unit in-plane direction `axis`,
/// `LIGHT_D` from the quad centre.
fn light_at(deg: f64, axis: V3) -> V3 {
    let (s, c) = (deg.to_radians().sin(), deg.to_radians().cos());
    [
        LIGHT_D * s * axis[0],
        LIGHT_D * s * axis[1],
        LIGHT_D * c + LIGHT_D * s * axis[2],
    ]
}

fn point_light(p: V3) -> PointLight {
    PointLight::new(
        [p[0] as f32, p[1] as f32, p[2] as f32],
        [1.0; 3],
        LIGHT_I as f32,
        RANGE as f32,
    )
}

/// One reading of the sweep: angle, measured central-third mean (channel 0;
/// the other channels are checked equal), per-pixel analytic mean, and the
/// brief's centre formula `I/(pi d^2) max(0, n.l_centre)`.
struct Reading {
    deg: f64,
    got: f64,
    want: f64,
    centre: f64,
}

/// Renders the lit quad with a uniform 4x4 normal map of `texel`
/// (`normal_scale` = `scale`; `None` = no normal map) for every sweep angle
/// along `axis`.
fn sweep(
    ctx: &GpuContext,
    r: &mut PbrRenderer,
    mesh: MeshId,
    texel: Option<[u8; 4]>,
    scale: f32,
    axis: V3,
) -> Vec<Reading> {
    let cam = Cam::standard();
    let data = solid(4, 4, texel.unwrap_or(IDENTITY_TEXEL));
    let mut s = set();
    if texel.is_some() {
        s.normal = Some(tex(4, 4, &data, TextureWrap::Repeat));
    }
    s.normal_scale = scale;
    let id = r.create_material_textures_pbr(&s).expect("normal set");
    let n = match texel {
        Some(t) => world_normal(t, f64::from(scale)),
        None => [0.0, 0.0, 1.0],
    };
    let (xr, yr) = cam.central_third();
    assert!(
        (xr.1 - xr.0) * (yr.1 - yr.0) >= 400,
        "central third too small: {xr:?} {yr:?}"
    );
    let mut out = Vec::new();
    for deg in SWEEP_DEG {
        let lp = light_at(deg, axis);
        let img = render_one(
            ctx,
            r,
            &cam,
            mesh,
            MaterialParams::lambert([1.0; 3]),
            &[point_light(lp)],
            Environment::BLACK,
            &[Some(id)],
        );
        assert!(all_finite(&img), "non-finite output at {deg}");
        let got = mean_rgb(&img, xr, yr);
        assert!(
            (got[0] - got[1]).abs() <= 1e-3 + 0.005 * got[0]
                && (got[0] - got[2]).abs() <= 1e-3 + 0.005 * got[0],
            "white light on white albedo must be grey at {deg}: {got:?}"
        );
        let mut want = 0.0;
        let mut count = 0.0;
        for j in yr.0..yr.1 {
            for i in xr.0..xr.1 {
                want += lambert([cam.wx(i), cam.wy(j), 0.0], n, lp, LIGHT_I, RANGE);
                count += 1.0;
            }
        }
        let l = norm(lp);
        let centre = LIGHT_I / (PI * LIGHT_D * LIGHT_D) * dot(n, l).max(0.0);
        out.push(Reading {
            deg,
            got: got[0],
            want: want / count,
            centre,
        });
    }
    out
}

/// Brief item 1 assertions over a sweep: 3 % where the expectation is at
/// least 0.2 x its peak, an absolute residual below 2 % of the peak elsewhere
/// (including where it is 0); optionally the measured peak lies at 30 +- 15
/// degrees.
fn check_sweep(readings: &[Reading], check_peak: bool, what: &str) -> f64 {
    let peak = readings.iter().map(|r| r.want).fold(0.0, f64::max);
    assert!(peak > 0.5, "{what}: analytic peak {peak} (scene not lit)");
    for r in readings {
        // The brief's centre formula and the per-pixel mean are one oracle.
        if r.centre >= 0.2 * peak {
            assert!(
                (r.want - r.centre).abs() <= 0.005 * r.centre,
                "{what} {}: per-pixel mean {} vs centre formula {}",
                r.deg,
                r.want,
                r.centre
            );
        }
        if r.want >= 0.2 * peak {
            assert!(
                (r.got - r.want).abs() <= 0.03 * r.want,
                "{what} theta={}: got {} want {} ({:+.2} %)",
                r.deg,
                r.got,
                r.want,
                100.0 * (r.got / r.want - 1.0)
            );
        } else {
            assert!(
                (r.got - r.want).abs() <= 0.02 * peak,
                "{what} theta={}: got {} want {} (abs residual limit {})",
                r.deg,
                r.got,
                r.want,
                0.02 * peak
            );
        }
    }
    if check_peak {
        let best = readings
            .iter()
            .max_by(|a, b| a.got.total_cmp(&b.got))
            .unwrap();
        assert!(
            (best.deg - 30.0).abs() <= 15.0,
            "{what}: measured peak at {} deg, want 30 +- 15",
            best.deg
        );
    }
    let report: Vec<String> = readings
        .iter()
        .map(|r| format!("{}:{:.4}/{:.4}", r.deg, r.got, r.want))
        .collect();
    println!("{what}: {}", report.join(" "));
    readings.iter().find(|r| r.deg == 30.0).unwrap().got
}

fn angle_deg(n: V3, toward: V3) -> f64 {
    dot(n, toward).atan2(n[2]).to_degrees()
}

/// REQ-VIS-004 acceptance 1: a uniform normal map tilted 30 degrees toward +T
/// (= +x) matches the analytic cosine lobe `I/(pi d^2) max(0, n.l)` of the
/// decoded normal within 3 % over the light sweep, peaks at 30 degrees, and
/// its 30-degree reading equals the 0-degree reading without a map (the lobe
/// is rotated by 30 degrees). The same holds with the light sweeping toward -x
/// for a -x tilt; and the +x map lit from -x follows the same oracle.
#[test]
fn req_vis_004_normal_map_tilt_x_matches_cosine_lobe() {
    let ctx = need_gpu!();
    let (t, _, nn) = quad_frame();
    assert!(
        (t[0] - 1.0).abs() < 1e-6 && nn[2] > 0.999_999,
        "T = +x, N = +z"
    );
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 1.0);

    let plus = tilt_texel(30.0, 0);
    let minus = tilt_texel(-30.0, 0);
    assert_eq!(plus, [192, 128, 238, 255]);
    assert_eq!(minus, [65, 128, 238, 255]);
    let dp = angle_deg(world_normal(plus, 1.0), [1.0, 0.0, 0.0]);
    let dm = angle_deg(world_normal(minus, 1.0), [-1.0, 0.0, 0.0]);
    assert!((dp - 30.0).abs() < 1.0, "decoded +x tilt {dp}");
    assert!((dm - 30.0).abs() < 1.0, "decoded -x tilt {dm}");

    let flat = sweep(ctx, &mut r, mesh, None, 1.0, [1.0, 0.0, 0.0]);
    check_sweep(&flat, false, "no map, light toward +x");
    let flat0 = flat.iter().find(|r| r.deg == 0.0).unwrap().got;

    let px = sweep(ctx, &mut r, mesh, Some(plus), 1.0, [1.0, 0.0, 0.0]);
    let p30 = check_sweep(&px, true, "+x tilt, light toward +x");
    assert!(
        (p30 - flat0).abs() <= 0.03 * flat0,
        "+x tilt at 30 deg {p30} vs no map at 0 deg {flat0}"
    );
    let mx = sweep(ctx, &mut r, mesh, Some(minus), 1.0, [-1.0, 0.0, 0.0]);
    let m30 = check_sweep(&mx, true, "-x tilt, light toward -x");
    assert!(
        (m30 - flat0).abs() <= 0.03 * flat0,
        "-x tilt at 30 deg {m30} vs no map at 0 deg {flat0}"
    );
    // The +x map lit from the -x side: dimmer, same oracle.
    let opp = sweep(ctx, &mut r, mesh, Some(plus), 1.0, [-1.0, 0.0, 0.0]);
    check_sweep(&opp, false, "+x tilt, light toward -x");
    let o45 = opp.iter().find(|r| r.deg == 45.0).unwrap().got;
    let p45 = px.iter().find(|r| r.deg == 45.0).unwrap().got;
    assert!(p45 > 1.5 * o45, "+x tilt: +x light {p45} vs -x light {o45}");
}

/// REQ-VIS-004 acceptance 1 (handedness): the bitangent is B = w cross(N, T)
/// of the public tangent generator, which for v-down UVs is -y (increasing v).
/// A texel with G > 128 tilts toward +B, G < 128 toward -B; each matches the
/// analytic lobe swept along its own tilt direction and peaks at 30 degrees,
/// and the +B map is brighter with the light on the world -y side than on +y.
#[test]
fn req_vis_004_normal_map_tilt_y_handedness() {
    let ctx = need_gpu!();
    let (_, b, _) = quad_frame();
    assert!(
        (b[1] + 1.0).abs() < 1e-6 && b[0].abs() < 1e-6 && b[2].abs() < 1e-6,
        "B = -y for v-down UVs, got {b:?}"
    );
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 1.0);
    let flat0 = sweep(ctx, &mut r, mesh, None, 1.0, b)
        .iter()
        .find(|r| r.deg == 0.0)
        .unwrap()
        .got;

    let plus = tilt_texel(30.0, 1);
    let minus = tilt_texel(-30.0, 1);
    assert_eq!(plus, [128, 192, 238, 255]);
    assert_eq!(minus, [128, 65, 238, 255]);
    let neg_b = [-b[0], -b[1], -b[2]];
    let pb = sweep(ctx, &mut r, mesh, Some(plus), 1.0, b);
    let pb30 = check_sweep(&pb, true, "+B tilt, light toward +B (-y)");
    assert!((pb30 - flat0).abs() <= 0.03 * flat0, "{pb30} vs {flat0}");
    let mb = sweep(ctx, &mut r, mesh, Some(minus), 1.0, neg_b);
    let mb30 = check_sweep(&mb, true, "-B tilt, light toward -B (+y)");
    assert!((mb30 - flat0).abs() <= 0.03 * flat0, "{mb30} vs {flat0}");
    // World-space statement of the handedness: green > 128 faces world -y.
    let toward_minus_y = sweep(ctx, &mut r, mesh, Some(plus), 1.0, [0.0, -1.0, 0.0]);
    let toward_plus_y = sweep(ctx, &mut r, mesh, Some(plus), 1.0, [0.0, 1.0, 0.0]);
    check_sweep(&toward_plus_y, false, "+B tilt, light toward +y");
    let a = toward_minus_y.iter().find(|r| r.deg == 45.0).unwrap().got;
    let c = toward_plus_y.iter().find(|r| r.deg == 45.0).unwrap().got;
    assert!(
        a > 1.5 * c,
        "G > 128 must face world -y (v down): light at -y {a}, at +y {c}"
    );
}

/// REQ-VIS-004 acceptance 1 (`normal_scale`): scale 0.5 on the 30-degree map
/// matches the analytic lobe of the decoded normal with x, y halved (3 %).
#[test]
fn req_vis_004_normal_scale_half_matches_analytic() {
    let ctx = need_gpu!();
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 1.0);
    let plus = tilt_texel(30.0, 0);
    let n = world_normal(plus, 0.5);
    let deg = angle_deg(n, [1.0, 0.0, 0.0]);
    assert!((10.0..20.0).contains(&deg), "half-scale tilt {deg}");
    let readings = sweep(ctx, &mut r, mesh, Some(plus), 0.5, [1.0, 0.0, 0.0]);
    check_sweep(&readings, true, "+x tilt, normal_scale 0.5");
}

/// The lit-with-environment quad scene used for the byte-identity checks: a
/// full (specular, clear-coated) material, one light and the studio
/// environment.
fn full_quad_render(
    ctx: &GpuContext,
    r: &mut PbrRenderer,
    mesh: MeshId,
    id: MaterialTexturesId,
) -> HdrImage {
    let cam = Cam::standard();
    let mut d = DrawItem::new(mesh, IDENTITY, MaterialKind::PlayfieldWood);
    d.material.roughness = 0.35;
    let lp = light_at(45.0, [1.0, 0.0, 0.0]);
    let light = [PointLight::new(
        [lp[0] as f32 * 0.2, 0.3, lp[2] as f32 * 0.2],
        [1.0, 0.9, 0.8],
        8.0,
        50.0,
    )];
    render_one(
        ctx,
        r,
        &cam,
        mesh,
        d.material,
        &light,
        Environment::STUDIO,
        &[Some(id)],
    )
}

/// REQ-VIS-004 acceptance 1 (`normal_scale`): scale 0 on the 30-degree map
/// renders byte-identically to no normal map, for a Lambert and for a full
/// specular material under a light and the environment.
#[test]
fn req_vis_004_normal_scale_zero_is_no_map() {
    let ctx = need_gpu!();
    let cam = Cam::standard();
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 1.0);
    let data = solid(4, 4, tilt_texel(30.0, 0));
    let none = r.create_material_textures_pbr(&set()).unwrap();
    let mut s = set();
    s.normal = Some(tex(4, 4, &data, TextureWrap::Repeat));
    s.normal_scale = 0.0;
    let zero = r.create_material_textures_pbr(&s).unwrap();
    let lp = light_at(45.0, [1.0, 0.0, 0.0]);
    for (name, env) in [
        ("lambert", Environment::BLACK),
        ("lambert+env", Environment::STUDIO),
    ] {
        let render = |r: &mut PbrRenderer, id| {
            render_one(
                ctx,
                r,
                &cam,
                mesh,
                MaterialParams::lambert([0.7, 0.5, 0.3]),
                &[point_light(lp)],
                env,
                &[Some(id)],
            )
        };
        let a = render(&mut r, none);
        let b = render(&mut r, zero);
        assert_identical(&a, &b, 3000, &format!("normal_scale 0 ({name})"));
    }
    let a = full_quad_render(ctx, &mut r, mesh, none);
    let b = full_quad_render(ctx, &mut r, mesh, zero);
    assert_identical(&a, &b, 3000, "normal_scale 0 (full material)");
}

// ---------------------------------------------------------------------------
// Item 3: identity normal map
// ---------------------------------------------------------------------------

/// Quad + UV sphere, two lights, studio environment, full materials; every
/// draw uses `id`.
fn quad_sphere_scene(
    ctx: &GpuContext,
    r: &mut PbrRenderer,
    quad: MeshId,
    sphere: MeshId,
    id: MaterialTexturesId,
) -> HdrImage {
    let cam = PbrCamera::look_at(
        [0.3, -2.2, 2.0],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        0.8,
        1.0,
        0.1,
        20.0,
    );
    let mut metal = DrawItem::new(
        quad,
        translation([0.9, 0.2, 0.05]),
        MaterialKind::ChromeSteel,
    );
    metal.material.metallic = 1.0;
    metal.material.roughness = 0.3;
    let draws = [
        DrawItem::new(
            sphere,
            translation([-0.4, 0.0, 0.3]),
            MaterialKind::CeramicPearl,
        ),
        DrawItem::new(quad, IDENTITY, MaterialKind::PlayfieldWood),
        metal,
    ];
    let lights = [
        PointLight::new([-1.0, -1.0, 2.0], [1.0, 0.9, 0.8], 6.0, 20.0),
        PointLight::new([1.5, 0.5, 1.0], [0.3, 0.5, 1.0], 3.0, 20.0),
    ];
    let mut f = FrameDesc::new(&cam, &lights, &draws);
    f.clear = [0.0, 0.0, 0.0, 1.0];
    f.environment = Environment::STUDIO;
    r.render_textured_to_image(ctx, &f, &[Some(id); 3])
        .expect("render")
}

const CHECKER_2X2: [[u8; 4]; 4] = [
    [255, 64, 32, 255],
    [32, 200, 64, 255],
    [64, 64, 255, 255],
    [240, 240, 240, 255],
];

fn flatten(t: [[u8; 4]; 4]) -> Vec<u8> {
    t.iter().flatten().copied().collect()
}

/// REQ-VIS-004 acceptance 1: an identity normal map (every texel
/// (128, 128, 255, 255)) is byte-identical to no normal map: 1x1, 16x16
/// Repeat and 16x16 Clamp, on a flat quad and a curved UV sphere, with a base
/// colour texture present, full f16 image compared.
#[test]
fn req_vis_004_identity_normal_map_is_byte_identical() {
    let ctx = need_gpu!();
    let mut r = renderer(ctx);
    let quad = quad_mesh(&mut r, 1.0);
    let sphere = sphere_mesh(&mut r, 0.35, 1.0);
    let base = flatten(CHECKER_2X2);
    let mut s = set();
    s.base_color = Some(tex(2, 2, &base, TextureWrap::Repeat));
    let reference_id = r.create_material_textures_pbr(&s).unwrap();
    let reference = quad_sphere_scene(ctx, &mut r, quad, sphere, reference_id);
    let one = solid(1, 1, IDENTITY_TEXEL);
    let big = solid(16, 16, IDENTITY_TEXEL);
    for (name, img) in [
        ("1x1", tex(1, 1, &one, TextureWrap::Repeat)),
        ("16x16 repeat", tex(16, 16, &big, TextureWrap::Repeat)),
        ("16x16 clamp", tex(16, 16, &big, TextureWrap::Clamp)),
    ] {
        let mut sn = s;
        sn.normal = Some(img);
        let id = r.create_material_textures_pbr(&sn).unwrap();
        let got = quad_sphere_scene(ctx, &mut r, quad, sphere, id);
        assert_identical(&reference, &got, 3000, &format!("identity map {name}"));
    }
}

// ---------------------------------------------------------------------------
// Item 4: constant metallic-roughness
// ---------------------------------------------------------------------------

fn sphere_cam() -> PbrCamera {
    PbrCamera::look_at(
        [0.0, 0.0, 3.0],
        [0.0; 3],
        [0.0, 1.0, 0.0],
        35f32.to_radians(),
        1.0,
        0.1,
        20.0,
    )
}

#[derive(Copy, Clone, Debug)]
enum Lighting {
    LightAndEnv,
    LightOnly,
    EnvOnly,
}

fn sphere_lights(l: Lighting) -> (Vec<PointLight>, Environment) {
    let light = PointLight::new([1.5, 1.5, 2.5], [1.0, 0.95, 0.9], 10.0, 50.0);
    match l {
        Lighting::LightAndEnv => (vec![light], Environment::STUDIO),
        Lighting::LightOnly => (vec![light], Environment::BLACK),
        Lighting::EnvOnly => (vec![], Environment::STUDIO),
    }
}

/// A sphere material with the given metallic / roughness and no clear coat.
fn sphere_material(metallic: f32, roughness: f32) -> MaterialParams {
    let mut m = MaterialKind::PlayfieldWood.params();
    m.base_color = [0.8, 0.5, 0.3, 1.0];
    m.metallic = metallic;
    m.roughness = roughness;
    m.clearcoat = 0.0;
    m
}

/// One sphere draw; `mats` `None` renders through the untextured entry point.
fn render_sphere(
    ctx: &GpuContext,
    r: &mut PbrRenderer,
    sphere: MeshId,
    material: MaterialParams,
    lighting: Lighting,
    id: Option<MaterialTexturesId>,
) -> HdrImage {
    let cam = sphere_cam();
    let (lights, env) = sphere_lights(lighting);
    let mut draws = [DrawItem::new(sphere, IDENTITY, MaterialKind::PlayfieldWood)];
    draws[0].material = material;
    let mut f = FrameDesc::new(&cam, &lights, &draws);
    f.environment = env;
    f.gi = [0.0; 4];
    f.clear = [0.0, 0.0, 0.0, 1.0];
    match id {
        Some(id) => r.render_textured_to_image(ctx, &f, &[Some(id)]),
        None => r.render_to_image(ctx, &f),
    }
    .expect("render")
}

/// REQ-VIS-004 acceptance 2: a constant metallic-roughness texture (G =
/// roughness factor, B = metallic factor) renders like an untextured draw
/// with `roughness = base x G/255`, `metallic = base x B/255` (every channel
/// within one f16 ULP, at most 1 % of channels differing), for dielectric and
/// metal texels, G != B, base factors 1/1 and 0.8/0.6, an 8x8 texture
/// minified through its mip chain, under light + environment, light only and
/// environment only.
#[test]
fn req_vis_004_constant_metallic_roughness_matches_uniform() {
    let ctx = need_gpu!();
    let mut r = renderer(ctx);
    let sphere = sphere_mesh(&mut r, 0.5, 1.0);
    let sphere_tiled = sphere_mesh(&mut r, 0.5, 16.0);
    // (texel, size, base metallic, base roughness, minified mesh?)
    let cases: [([u8; 4], u32, f32, f32, bool); 5] = [
        ([17, 102, 0, 255], 4, 1.0, 1.0, false), // dielectric, r 0.4
        ([200, 51, 255, 255], 4, 1.0, 1.0, false), // metal, r 0.2
        ([0, 230, 140, 255], 4, 1.0, 1.0, false), // G != B
        ([0, 128, 191, 255], 4, 0.8, 0.6, false), // factors 0.8 / 0.6
        ([9, 77, 166, 255], 8, 1.0, 1.0, true),  // 8x8, mip chain
    ];
    for (texel, size, bm, br, tiled) in cases {
        let data = solid(size, size, texel);
        let mut s = set();
        s.metallic_roughness = Some(tex(size, size, &data, TextureWrap::Repeat));
        let id = r.create_material_textures_pbr(&s).unwrap();
        let mesh = if tiled { sphere_tiled } else { sphere };
        let metallic = bm * (f32::from(texel[2]) / 255.0);
        let roughness = br * (f32::from(texel[1]) / 255.0);
        for lighting in [
            Lighting::LightAndEnv,
            Lighting::LightOnly,
            Lighting::EnvOnly,
        ] {
            let want = render_sphere(
                ctx,
                &mut r,
                mesh,
                sphere_material(metallic, roughness),
                lighting,
                None,
            );
            let got = render_sphere(
                ctx,
                &mut r,
                mesh,
                sphere_material(bm, br),
                lighting,
                Some(id),
            );
            assert_within_one_ulp(
                &want,
                &got,
                1000,
                &format!("MR {texel:?} {size}x{size} base {bm}/{br} {lighting:?}"),
            );
        }
    }
}

/// REQ-VIS-004 acceptance 2: a (255, 255, 255) metallic-roughness texel is
/// byte-identical to no MR texture, and the texture really is in use (a
/// non-neutral texel changes the image).
#[test]
fn req_vis_004_neutral_metallic_roughness_is_byte_identical() {
    let ctx = need_gpu!();
    let mut r = renderer(ctx);
    let sphere = sphere_mesh(&mut r, 0.5, 1.0);
    let none = r.create_material_textures_pbr(&set()).unwrap();
    let white = solid(4, 4, [255; 4]);
    let mut s = set();
    s.metallic_roughness = Some(tex(4, 4, &white, TextureWrap::Clamp));
    let neutral = r.create_material_textures_pbr(&s).unwrap();
    let other = solid(4, 4, [255, 40, 255, 255]);
    s.metallic_roughness = Some(tex(4, 4, &other, TextureWrap::Clamp));
    let shiny = r.create_material_textures_pbr(&s).unwrap();
    for lighting in [Lighting::LightAndEnv, Lighting::EnvOnly] {
        let m = sphere_material(0.8, 0.6);
        let a = render_sphere(ctx, &mut r, sphere, m, lighting, Some(none));
        let b = render_sphere(ctx, &mut r, sphere, m, lighting, Some(neutral));
        assert_identical(&a, &b, 2000, &format!("MR 255 {lighting:?}"));
        let c = render_sphere(ctx, &mut r, sphere, m, lighting, Some(shiny));
        let changed = a
            .pixels
            .iter()
            .zip(&c.pixels)
            .filter(|(p, q)| (0..3).any(|k| (p[k] - q[k]).abs() > 1e-3))
            .count();
        assert!(
            changed > 500,
            "{lighting:?}: an MR texel of roughness 40/255 changes only {changed} pixels"
        );
    }
}

// ---------------------------------------------------------------------------
// Item 5 / 7: constant occlusion
// ---------------------------------------------------------------------------

/// Region boxes inside the sphere silhouette (radius 0.5 at distance 3,
/// fov 35 degrees: about 34 px): centre and four off-centre boxes.
const SPHERE_REGIONS: [((u32, u32), (u32, u32)); 5] = [
    ((56, 72), (56, 72)),
    ((42, 54), (58, 70)),
    ((74, 86), (58, 70)),
    ((58, 70), (42, 54)),
    ((58, 70), (74, 86)),
];

fn occ_set(data: &[u8], strength: f32) -> MaterialTextureSet<'_> {
    let mut s = set();
    s.occlusion = Some(tex(4, 4, data, TextureWrap::Clamp));
    s.occlusion_strength = strength;
    s
}

/// The full-clear-coat sphere material used for occlusion (diffuse,
/// specular and clear-coat environment terms all present).
fn occ_material() -> MaterialParams {
    let mut m = sphere_material(0.0, 0.4);
    m.clearcoat = 0.5;
    m.clearcoat_roughness = 0.1;
    m
}

/// REQ-VIS-004 acceptance 2: occlusion texel R = 255 (strength 1) or
/// strength 0 (R = 64) is byte-identical to no occlusion texture, under light
/// + environment.
#[test]
fn req_vis_004_neutral_occlusion_is_byte_identical() {
    let ctx = need_gpu!();
    let mut r = renderer(ctx);
    let sphere = sphere_mesh(&mut r, 0.5, 1.0);
    let none = r.create_material_textures_pbr(&set()).unwrap();
    let white = solid(4, 4, [255; 4]);
    let dark = solid(4, 4, [64, 64, 64, 255]);
    let full = r
        .create_material_textures_pbr(&occ_set(&white, 1.0))
        .unwrap();
    let zero = r
        .create_material_textures_pbr(&occ_set(&dark, 0.0))
        .unwrap();
    for lighting in [Lighting::LightAndEnv, Lighting::EnvOnly] {
        let a = render_sphere(ctx, &mut r, sphere, occ_material(), lighting, Some(none));
        let b = render_sphere(ctx, &mut r, sphere, occ_material(), lighting, Some(full));
        assert_identical(&a, &b, 2000, &format!("occlusion R=255 {lighting:?}"));
        let c = render_sphere(ctx, &mut r, sphere, occ_material(), lighting, Some(zero));
        assert_identical(&a, &c, 2000, &format!("occlusion strength 0 {lighting:?}"));
    }
}

/// REQ-VIS-004 acceptance 2 (and item 7, linear sampling): in an
/// environment-only scene a constant occlusion texel R = c at strength s
/// scales every region mean by `1 + s (c/255 - 1)` within 1 %, for c in
/// {64, 128} and s in {1, 0.5}. c = 128 at s = 1 gives about 0.502, not the
/// about 0.216 an sRGB decode would give.
#[test]
fn req_vis_004_constant_occlusion_scales_environment() {
    let ctx = need_gpu!();
    let mut r = renderer(ctx);
    let sphere = sphere_mesh(&mut r, 0.5, 1.0);
    let none = r.create_material_textures_pbr(&set()).unwrap();
    let reference = render_sphere(
        ctx,
        &mut r,
        sphere,
        occ_material(),
        Lighting::EnvOnly,
        Some(none),
    );
    let ref_means: Vec<[f64; 3]> = SPHERE_REGIONS
        .iter()
        .map(|(x, y)| mean_rgb(&reference, *x, *y))
        .collect();
    for (k, m) in ref_means.iter().enumerate() {
        assert!(
            m.iter().all(|v| *v > 0.02),
            "region {k} of the env-only reference is too dark: {m:?}"
        );
    }
    for c in [64u8, 128] {
        let data = solid(4, 4, [c, 7, 250, 255]);
        for s in [1.0f32, 0.5] {
            let id = r.create_material_textures_pbr(&occ_set(&data, s)).unwrap();
            let img = render_sphere(
                ctx,
                &mut r,
                sphere,
                occ_material(),
                Lighting::EnvOnly,
                Some(id),
            );
            let occ = 1.0 + f64::from(s) * (f64::from(c) / 255.0 - 1.0);
            for (k, (x, y)) in SPHERE_REGIONS.iter().enumerate() {
                let got = mean_rgb(&img, *x, *y);
                for ch in 0..3 {
                    let want = occ * ref_means[k][ch];
                    assert!(
                        (got[ch] - want).abs() <= 0.01 * want,
                        "c={c} s={s} region {k} ch{ch}: got {} want {want} (ratio {}, occ {occ})",
                        got[ch],
                        got[ch] / ref_means[k][ch]
                    );
                }
            }
            if c == 128 && s == 1.0 {
                let ratio =
                    mean_rgb(&img, SPHERE_REGIONS[0].0, SPHERE_REGIONS[0].1)[0] / ref_means[0][0];
                assert!(
                    (ratio - 128.0 / 255.0).abs() < 0.01 && (ratio - eotf(128)).abs() > 0.2,
                    "occlusion must be linear data: ratio {ratio} (linear 0.502, sRGB {})",
                    eotf(128)
                );
            }
        }
    }
}

/// REQ-VIS-004 acceptance 2: occlusion does not touch direct light or
/// emission. Lights-only (black environment) and emissive-only scenes are
/// byte-identical with and without a c = 64 occlusion texture; with light +
/// environment the result is `light-only + occ x environment-only` (1 % per
/// region mean), and with emission + environment `emission + occ x env`.
#[test]
fn req_vis_004_occlusion_spares_direct_light_and_emission() {
    let ctx = need_gpu!();
    let mut r = renderer(ctx);
    let sphere = sphere_mesh(&mut r, 0.5, 1.0);
    let none = r.create_material_textures_pbr(&set()).unwrap();
    let data = solid(4, 4, [64, 64, 64, 255]);
    let occ_id = r
        .create_material_textures_pbr(&occ_set(&data, 1.0))
        .unwrap();
    let occ = 64.0 / 255.0;

    // Lights only.
    let a = render_sphere(
        ctx,
        &mut r,
        sphere,
        occ_material(),
        Lighting::LightOnly,
        Some(none),
    );
    let b = render_sphere(
        ctx,
        &mut r,
        sphere,
        occ_material(),
        Lighting::LightOnly,
        Some(occ_id),
    );
    assert_identical(&a, &b, 2000, "occlusion, lights only");

    // Emissive only (draw emissive and lamp emission), no lights, black env.
    let mut em = MaterialParams::lambert([0.0; 3]);
    em.emissive = [0.4, 0.2, 0.1];
    em.lamp_emissive = 2.0;
    em.base_color = [0.5, 0.5, 0.5, 1.0];
    let render_em = |r: &mut PbrRenderer, id, env: Environment| {
        let cam = sphere_cam();
        let mut draws = [DrawItem::new(sphere, IDENTITY, MaterialKind::LightInsert)];
        draws[0].material = em;
        draws[0].emission = 1.0;
        let mut f = FrameDesc::new(&cam, &[], &draws);
        f.environment = env;
        f.gi = [0.0; 4];
        f.clear = [0.0, 0.0, 0.0, 1.0];
        r.render_textured_to_image(ctx, &f, &[Some(id)])
            .expect("render")
    };
    let e0 = render_em(&mut r, none, Environment::BLACK);
    let e1 = render_em(&mut r, occ_id, Environment::BLACK);
    assert_identical(&e0, &e1, 2000, "occlusion, emissive only");

    // Linearity: light + env and emission + env.
    let env_only = render_sphere(
        ctx,
        &mut r,
        sphere,
        occ_material(),
        Lighting::EnvOnly,
        Some(none),
    );
    let both = render_sphere(
        ctx,
        &mut r,
        sphere,
        occ_material(),
        Lighting::LightAndEnv,
        Some(occ_id),
    );
    let em_env_none = render_em(&mut r, none, Environment::STUDIO);
    let em_env_occ = render_em(&mut r, occ_id, Environment::STUDIO);
    for (k, (x, y)) in SPHERE_REGIONS.iter().enumerate() {
        let l = mean_rgb(&a, *x, *y);
        let e = mean_rgb(&env_only, *x, *y);
        let got = mean_rgb(&both, *x, *y);
        let em0 = mean_rgb(&e0, *x, *y);
        let emn = mean_rgb(&em_env_none, *x, *y);
        let emo = mean_rgb(&em_env_occ, *x, *y);
        for ch in 0..3 {
            assert!(e[ch] > 0.02, "region {k}: env term too small {e:?}");
            let want = l[ch] + occ * e[ch];
            assert!(
                (got[ch] - want).abs() <= 0.01 * want,
                "light+env region {k} ch{ch}: got {} want {want}",
                got[ch]
            );
            // Environment part of the emissive draw = (emissive+env) - emissive.
            let env_part = emn[ch] - em0[ch];
            let want = em0[ch] + occ * env_part;
            assert!(
                (emo[ch] - want).abs() <= 0.01 * want,
                "emission+env region {k} ch{ch}: got {} want {want} (env part {env_part})",
                emo[ch]
            );
        }
    }
}

// ---------------------------------------------------------------------------
// Item 6: combination
// ---------------------------------------------------------------------------

/// REQ-VIS-004: base colour, emissive, normal, MR and occlusion in one set.
/// (a) all-neutral data textures are byte-identical to the base + emissive
/// set; (b) a Lambert quad with a constant base colour, a 30-degree +x
/// normal, MR (255, 100, 255), occlusion 64 under one light and a black
/// environment equals `decoded base/pi x I/r^2 x n.l + decoded emissive x
/// scale` within 3 %; (c) every texture non-neutral under light +
/// environment renders finite output; (d) constant MR with identity normal
/// and base colour equals the uniform-parameter render (one f16 ULP).
#[test]
fn req_vis_004_combined_set() {
    let ctx = need_gpu!();
    let cam = Cam::standard();
    let mut r = renderer(ctx);
    let quad = quad_mesh(&mut r, 1.0);
    let sphere = sphere_mesh(&mut r, 0.35, 1.0);
    let base_px = [200u8, 150, 100, 255];
    let em_px = [20u8, 40, 60, 255];
    let base = solid(4, 4, base_px);
    let em = solid(4, 4, em_px);
    let ident = solid(4, 4, IDENTITY_TEXEL);
    let white = solid(4, 4, [255; 4]);

    // (a) neutral.
    let mut be = set();
    be.base_color = Some(tex(4, 4, &base, TextureWrap::Repeat));
    be.emissive = Some(tex(4, 4, &em, TextureWrap::Repeat));
    be.emissive_scale = 0.5;
    let be_id = r.create_material_textures_pbr(&be).unwrap();
    let mut all = be;
    all.normal = Some(tex(4, 4, &ident, TextureWrap::Repeat));
    all.metallic_roughness = Some(tex(4, 4, &white, TextureWrap::Clamp));
    all.occlusion = Some(tex(4, 4, &white, TextureWrap::Clamp));
    let all_id = r.create_material_textures_pbr(&all).unwrap();
    let a = quad_sphere_scene(ctx, &mut r, quad, sphere, be_id);
    let b = quad_sphere_scene(ctx, &mut r, quad, sphere, all_id);
    assert_identical(&a, &b, 3000, "all-neutral combination");

    // (b) analytic sum.
    let tilt = solid(4, 4, tilt_texel(30.0, 0));
    let mr = solid(4, 4, [255, 100, 255, 255]);
    let occ = solid(4, 4, [64, 64, 64, 255]);
    let mut comb = be;
    comb.normal = Some(tex(4, 4, &tilt, TextureWrap::Repeat));
    comb.metallic_roughness = Some(tex(4, 4, &mr, TextureWrap::Clamp));
    comb.occlusion = Some(tex(4, 4, &occ, TextureWrap::Clamp));
    let comb_id = r.create_material_textures_pbr(&comb).unwrap();
    let lp = light_at(30.0, [1.0, 0.0, 0.0]);
    let img = render_one(
        ctx,
        &mut r,
        &cam,
        quad,
        MaterialParams::lambert([1.0; 3]),
        &[point_light(lp)],
        Environment::BLACK,
        &[Some(comb_id)],
    );
    assert!(all_finite(&img));
    let n = world_normal(tilt_texel(30.0, 0), 1.0);
    let (xr, yr) = cam.central_third();
    let got = mean_rgb(&img, xr, yr);
    let mut lam = 0.0;
    let mut cnt = 0.0;
    for j in yr.0..yr.1 {
        for i in xr.0..xr.1 {
            lam += lambert([cam.wx(i), cam.wy(j), 0.0], n, lp, LIGHT_I, RANGE);
            cnt += 1.0;
        }
    }
    let lam = lam / cnt;
    let (lb, le) = (lin(base_px), lin(em_px));
    for c in 0..3 {
        let want = lb[c] * lam + le[c] * 0.5;
        assert!(
            (got[c] - want).abs() <= 0.03 * want,
            "combined ch{c}: got {} want {want}",
            got[c]
        );
    }

    // (c) everything non-neutral, light + environment: finite.
    let bumpy = dome_map(16);
    let mut wild = comb;
    wild.normal = Some(tex(16, 16, &bumpy, TextureWrap::Repeat));
    wild.normal_scale = 2.0;
    wild.occlusion_strength = 0.7;
    let wild_id = r.create_material_textures_pbr(&wild).unwrap();
    let img = quad_sphere_scene(ctx, &mut r, quad, sphere, wild_id);
    assert!(all_finite(&img), "non-finite combined output");
    assert!(lit_pixels(&img, [0.0; 3]) > 3000);

    // (d) constant MR + identity normal + base colour = uniform parameters.
    let mr2 = solid(4, 4, [0, 102, 0, 255]);
    let mut d = set();
    d.base_color = Some(tex(4, 4, &base, TextureWrap::Repeat));
    let d_ref = r.create_material_textures_pbr(&d).unwrap();
    d.normal = Some(tex(4, 4, &ident, TextureWrap::Repeat));
    d.metallic_roughness = Some(tex(4, 4, &mr2, TextureWrap::Clamp));
    let d_id = r.create_material_textures_pbr(&d).unwrap();
    for lighting in [Lighting::LightAndEnv, Lighting::LightOnly] {
        let want = render_sphere(
            ctx,
            &mut r,
            sphere,
            sphere_material(0.0, 102.0 / 255.0),
            lighting,
            Some(d_ref),
        );
        let got = render_sphere(
            ctx,
            &mut r,
            sphere,
            sphere_material(1.0, 1.0),
            lighting,
            Some(d_id),
        );
        assert_within_one_ulp(&want, &got, 1000, &format!("combined MR {lighting:?}"));
    }
}

/// A `size` x `size` dome normal map: the tangent-space normal of a
/// hemisphere bulging out of the texture (x toward +u, y toward +v).
fn dome_map(size: u32) -> Vec<u8> {
    let mut v = Vec::with_capacity((size * size * 4) as usize);
    for j in 0..size {
        for i in 0..size {
            let x = (f64::from(i) + 0.5) / f64::from(size) * 2.0 - 1.0;
            let y = (f64::from(j) + 0.5) / f64::from(size) * 2.0 - 1.0;
            let r2 = (x * x + y * y).min(0.81);
            let n = norm([x, y, (1.0 - r2).sqrt()]);
            let b = |c: f64| (128.0 + 127.0 * c).round().clamp(0.0, 255.0) as u8;
            v.extend_from_slice(&[b(n[0]), b(n[1]), b(n[2]), 255]);
        }
    }
    v
}

// ---------------------------------------------------------------------------
// Item 7: wrap modes of the normal map
// ---------------------------------------------------------------------------

/// REQ-VIS-004 item 7: a single-colour (1x1) non-neutral normal map renders
/// the same under Repeat and Clamp for UVs within 0..1.
#[test]
fn req_vis_004_normal_map_single_texel_wrap_agnostic() {
    let ctx = need_gpu!();
    let cam = Cam::standard();
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 1.0);
    let px = [180u8, 90, 230, 255];
    let one = solid(1, 1, px);
    let mut ids = Vec::new();
    for wrap in [TextureWrap::Repeat, TextureWrap::Clamp] {
        let mut s = set();
        s.normal = Some(tex(1, 1, &one, wrap));
        ids.push(r.create_material_textures_pbr(&s).unwrap());
    }
    let lp = light_at(40.0, norm([1.0, 1.0, 0.0]));
    let imgs: Vec<HdrImage> = ids
        .iter()
        .map(|id| {
            render_one(
                ctx,
                &mut r,
                &cam,
                mesh,
                MaterialParams::lambert([0.9; 3]),
                &[point_light(lp)],
                Environment::STUDIO,
                &[Some(*id)],
            )
        })
        .collect();
    assert_identical(&imgs[0], &imgs[1], 3000, "1x1 normal map Repeat vs Clamp");
}

/// REQ-VIS-004 item 7 (wrap modes, as for base colour in #93): a 2x2 normal
/// map of four distinct tilts over UVs 0..2. Repeat shows the 2x2 pattern in
/// each half, Clamp extends the last texel over the right and bottom halves;
/// each 4x4 cell centre (a texel centre on a pixel centre) matches the
/// analytic Lambert value of its texel's decoded normal within 3 %.
#[test]
fn req_vis_004_normal_map_repeat_and_clamp_wrap() {
    let ctx = need_gpu!();
    // 76 px per metre: cell centres (world +-0.125, +-0.375) are pixel centres.
    let cam = Cam::with_quad_pixels(76.0, 40.0);
    let texels = [
        tilt_texel(30.0, 0),
        tilt_texel(-30.0, 0),
        tilt_texel(30.0, 1),
        IDENTITY_TEXEL,
    ];
    let data = flatten(texels);
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 2.0);
    let lp = [0.3, 0.2, 1.2];
    let inten = 8.0;
    let mut images = Vec::new();
    for (wrap, name) in [
        (TextureWrap::Repeat, "repeat"),
        (TextureWrap::Clamp, "clamp"),
    ] {
        let mut s = set();
        s.normal = Some(tex(2, 2, &data, wrap));
        let id = r.create_material_textures_pbr(&s).unwrap();
        let img = render_one(
            ctx,
            &mut r,
            &cam,
            mesh,
            MaterialParams::lambert([1.0; 3]),
            &[PointLight::new(
                [lp[0] as f32, lp[1] as f32, lp[2] as f32],
                [1.0; 3],
                inten as f32,
                RANGE as f32,
            )],
            Environment::BLACK,
            &[Some(id)],
        );
        for row in 0..4u32 {
            for col in 0..4u32 {
                let (tx, ty) = match wrap {
                    TextureWrap::Repeat => (col % 2, row % 2),
                    TextureWrap::Clamp => (col.min(1), row.min(1)),
                };
                let t = texels[(ty * 2 + tx) as usize];
                let x = -0.5 + 0.25 * (f64::from(col) + 0.5);
                let y = 0.5 - 0.25 * (f64::from(row) + 0.5);
                let (pi, pj) = cam.pixel_of(x, y);
                assert!(
                    (cam.wx(pi) - x).abs() < 1e-9 && (cam.wy(pj) - y).abs() < 1e-9,
                    "cell ({col},{row}) centre not on a pixel centre"
                );
                let want = lambert([x, y, 0.0], world_normal(t, 1.0), lp, inten, RANGE);
                let got = f64::from(img.at(pi, pj)[0]);
                assert!(want > 0.3, "cell ({col},{row}) dim oracle {want}");
                assert!(
                    (got - want).abs() <= 0.03 * want,
                    "{name} cell ({col},{row}) texel {t:?}: got {got} want {want}"
                );
            }
        }
        images.push(img);
    }
    // The modes really differ on the cells where the texels differ.
    let mut differing_cells = 0;
    for row in 0..4u32 {
        for col in 0..4u32 {
            let rep_t = texels[((row % 2) * 2 + col % 2) as usize];
            let cla_t = texels[(row.min(1) * 2 + col.min(1)) as usize];
            if rep_t == cla_t {
                continue;
            }
            let x = -0.5 + 0.25 * (f64::from(col) + 0.5);
            let y = 0.5 - 0.25 * (f64::from(row) + 0.5);
            let (pi, pj) = cam.pixel_of(x, y);
            let rep = images[0].at(pi, pj)[0];
            let cla = images[1].at(pi, pj)[0];
            assert!(
                (rep - cla).abs() > 0.05 * rep.max(cla),
                "Repeat {rep} vs Clamp {cla} at cell ({col},{row})"
            );
            differing_cells += 1;
        }
    }
    assert_eq!(
        differing_cells, 7,
        "cells whose texel differs between modes"
    );
}

// ---------------------------------------------------------------------------
// Item 8: validation and ids
// ---------------------------------------------------------------------------

fn is_invalid(r: &Result<MaterialTexturesId, GpuError>) -> bool {
    matches!(r, Err(GpuError::InvalidArgument(_)))
}

/// Put `img` into slot `slot` (0 base, 1 emissive, 2 normal, 3 MR,
/// 4 occlusion) of a default set.
fn in_slot(slot: usize, img: TextureImage<'_>) -> MaterialTextureSet<'_> {
    let mut s = MaterialTextureSet::default();
    match slot {
        0 => s.base_color = Some(img),
        1 => s.emissive = Some(img),
        2 => s.normal = Some(img),
        3 => s.metallic_roughness = Some(img),
        _ => s.occlusion = Some(img),
    }
    s
}

const SLOTS: [&str; 5] = [
    "base_color",
    "emissive",
    "normal",
    "metallic_roughness",
    "occlusion",
];

/// REQ-VIS-004 / R11: every invalid image (zero width or height, over the
/// size limit, wrong byte length) in every slot, and every invalid scalar
/// (`emissive_scale` / `normal_scale` negative or non-finite,
/// `occlusion_strength` NaN, infinite, < 0 or > 1) is
/// `GpuError::InvalidArgument`; boundary values are accepted. Failed calls
/// create nothing: ids from successful calls stay valid and distinct and a
/// following valid call works.
#[test]
fn req_vis_004_validation_errors() {
    let ctx = need_gpu!();
    let cam = Cam::standard();
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 1.0);
    let red = solid(1, 1, [255, 0, 0, 255]);
    let mut s = set();
    s.emissive = Some(tex(1, 1, &red, TextureWrap::Clamp));
    let first = r.create_material_textures_pbr(&s).expect("first");

    let bytes = [0u8; 16];
    let short = [0u8; 15];
    let long = [0u8; 17];
    let wide = vec![0u8; 16385 * 4];
    let bad: Vec<(u32, u32, &[u8])> = vec![
        (0, 2, &bytes[..8]),
        (2, 0, &bytes[..8]),
        (0, 0, &[]),
        (2, 2, &short[..]),
        (2, 2, &long[..]),
        (2, 2, &[]),
        (16385, 1, &wide[..]),
        (1, 16385, &wide[..]),
        (u32::MAX, u32::MAX, &[]),
        (u32::MAX, 1, &bytes[..4]),
    ];
    for slot in 0..5 {
        for (w, h, data) in &bad {
            for wrap in [TextureWrap::Repeat, TextureWrap::Clamp] {
                let res = r.create_material_textures_pbr(&in_slot(slot, tex(*w, *h, data, wrap)));
                assert!(
                    is_invalid(&res),
                    "{} {w}x{h} len {}: {res:?}",
                    SLOTS[slot],
                    data.len()
                );
            }
        }
        // Over the adapter's maximum 2-D dimension.
        let max = ctx.device().limits().max_texture_dimension_2d;
        if (1..65_536).contains(&max) {
            let data = vec![255u8; (max as usize + 1) * 4];
            for (w, h) in [(max + 1, 1), (1, max + 1)] {
                let res = r.create_material_textures_pbr(&in_slot(
                    slot,
                    tex(w, h, &data, TextureWrap::Clamp),
                ));
                assert!(is_invalid(&res), "{} {w}x{h}: {res:?}", SLOTS[slot]);
            }
        } else {
            println!("adapter max dimension {max}: oversize check not applicable");
        }
    }
    // A bad image next to good ones still fails, whatever slot is bad.
    let good = solid(2, 2, [128, 128, 255, 255]);
    for slot in 0..5 {
        let mut s = MaterialTextureSet {
            base_color: Some(tex(2, 2, &good, TextureWrap::Repeat)),
            emissive: Some(tex(2, 2, &good, TextureWrap::Repeat)),
            normal: Some(tex(2, 2, &good, TextureWrap::Repeat)),
            metallic_roughness: Some(tex(2, 2, &good, TextureWrap::Repeat)),
            occlusion: Some(tex(2, 2, &good, TextureWrap::Repeat)),
            ..MaterialTextureSet::default()
        };
        let badimg = Some(tex(2, 2, &short, TextureWrap::Repeat));
        match slot {
            0 => s.base_color = badimg,
            1 => s.emissive = badimg,
            2 => s.normal = badimg,
            3 => s.metallic_roughness = badimg,
            _ => s.occlusion = badimg,
        }
        assert!(
            is_invalid(&r.create_material_textures_pbr(&s)),
            "bad {} among good",
            SLOTS[slot]
        );
    }
    // Scalars.
    let img = tex(2, 2, &good, TextureWrap::Clamp);
    let full = MaterialTextureSet {
        base_color: Some(img),
        emissive: Some(img),
        normal: Some(img),
        metallic_roughness: Some(img),
        occlusion: Some(img),
        ..MaterialTextureSet::default()
    };
    for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -1.0, -0.001] {
        for base in [set(), full] {
            let mut s = base;
            s.emissive_scale = v;
            assert!(
                is_invalid(&r.create_material_textures_pbr(&s)),
                "emissive_scale {v}"
            );
            let mut s = base;
            s.normal_scale = v;
            assert!(
                is_invalid(&r.create_material_textures_pbr(&s)),
                "normal_scale {v}"
            );
        }
    }
    for v in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        -0.001,
        -1.0,
        1.001,
        2.0,
    ] {
        for base in [set(), full] {
            let mut s = base;
            s.occlusion_strength = v;
            assert!(
                is_invalid(&r.create_material_textures_pbr(&s)),
                "occlusion_strength {v}"
            );
        }
    }
    // Boundary values are valid.
    let mut ok_ids = vec![first];
    for (es, ns, os) in [
        (0.0f32, 1.0f32, 1.0f32),
        (1.0, 0.0, 1.0),
        (1.0, 1.0, 0.0),
        (1.0, 1.0, 1.0),
        (100.0, 10.0, 0.5),
    ] {
        let mut s = full;
        s.emissive_scale = es;
        s.normal_scale = ns;
        s.occlusion_strength = os;
        ok_ids.push(
            r.create_material_textures_pbr(&s)
                .unwrap_or_else(|e| panic!("valid ({es}, {ns}, {os}) rejected: {e:?}")),
        );
    }
    // After all the failures: a new valid call works and every id is distinct.
    let green = solid(1, 1, [0, 255, 0, 255]);
    let mut s = set();
    s.emissive = Some(tex(1, 1, &green, TextureWrap::Clamp));
    let last = r.create_material_textures_pbr(&s).expect("after failures");
    ok_ids.push(last);
    let distinct: HashSet<_> = ok_ids.iter().copied().collect();
    assert_eq!(distinct.len(), ok_ids.len(), "ids repeat: {ok_ids:?}");
    // The first and last ids render their own emissive colours.
    for (id, want) in [(first, [1.0, 0.0, 0.0]), (last, [0.0, 1.0, 0.0])] {
        let img = render_one(
            ctx,
            &mut r,
            &cam,
            mesh,
            MaterialParams::lambert([0.0; 3]),
            &[],
            Environment::BLACK,
            &[Some(id)],
        );
        let m = mean_rgb(&img, (56, 72), (56, 72));
        for c in 0..3 {
            assert!(
                (m[c] - want[c]).abs() < 0.01,
                "id {id:?} ch{c}: {} vs {}",
                m[c],
                want[c]
            );
        }
    }
    for id in &ok_ids {
        let img = quad_sphere_like(ctx, &mut r, mesh, *id);
        assert!(all_finite(&img), "id {id:?} renders non-finite");
    }
}

fn quad_sphere_like(
    ctx: &GpuContext,
    r: &mut PbrRenderer,
    mesh: MeshId,
    id: MaterialTexturesId,
) -> HdrImage {
    full_quad_render(ctx, r, mesh, id)
}

/// REQ-VIS-004 item 8: a set with every image `None` (default scalars)
/// renders byte-identically to the #93 `create_material_textures(None, None,
/// 1.0)` id.
#[test]
fn req_vis_004_empty_set_matches_kp013_defaults() {
    let ctx = need_gpu!();
    let mut r = renderer(ctx);
    let quad = quad_mesh(&mut r, 1.0);
    let sphere = sphere_mesh(&mut r, 0.35, 1.0);
    let old = r.create_material_textures(None, None, 1.0).unwrap();
    let new = r.create_material_textures_pbr(&set()).unwrap();
    assert_ne!(old, new);
    let a = quad_sphere_scene(ctx, &mut r, quad, sphere, old);
    let b = quad_sphere_scene(ctx, &mut r, quad, sphere, new);
    assert_identical(&a, &b, 3000, "empty set vs create_material_textures");
    // Same with base + emissive through both constructors.
    let base = flatten(CHECKER_2X2);
    let em = solid(2, 2, [30, 60, 90, 255]);
    let bt = tex(2, 2, &base, TextureWrap::Repeat);
    let et = tex(2, 2, &em, TextureWrap::Clamp);
    let old = r.create_material_textures(Some(bt), Some(et), 0.7).unwrap();
    let new = r
        .create_material_textures_pbr(&MaterialTextureSet {
            base_color: Some(bt),
            emissive: Some(et),
            emissive_scale: 0.7,
            ..MaterialTextureSet::default()
        })
        .unwrap();
    let a = quad_sphere_scene(ctx, &mut r, quad, sphere, old);
    let b = quad_sphere_scene(ctx, &mut r, quad, sphere, new);
    assert_identical(
        &a,
        &b,
        3000,
        "base+emissive set vs create_material_textures",
    );
}

// ---------------------------------------------------------------------------
// Item 9: bounded random bytes
// ---------------------------------------------------------------------------

/// PCG32 (XSH RR), fixed seed: no external randomness.
struct Pcg(u64);
impl Pcg {
    fn next(&mut self) -> u32 {
        let old = self.0;
        self.0 = old
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let xs = (((old >> 18) ^ old) >> 27) as u32;
        let rot = (old >> 59) as u32;
        xs.rotate_right(rot)
    }
    fn below(&mut self, n: u32) -> u32 {
        self.next() % n
    }
    fn unit(&mut self) -> f32 {
        (self.next() >> 8) as f32 / (1u32 << 24) as f32
    }
}

/// R11 / REQ-VIS-004 item 9: 200 rounds of random small images (1..16 per
/// side, random bytes) in the normal, MR and occlusion slots, random valid
/// scalars, occasionally a wrong byte length. Creation never panics (a wrong
/// length is `InvalidArgument`), and every render of a quad and a sphere
/// under a light and the environment is finite (no NaN / inf in the f16
/// readback).
#[test]
fn req_vis_004_random_bytes_never_panic() {
    let ctx = need_gpu!();
    let mut r = PbrRenderer::new(ctx, 32, 32).expect("renderer");
    let quad = quad_mesh(&mut r, 1.0);
    let sphere = sphere_mesh(&mut r, 0.35, 3.0);
    let mut rng = Pcg(0x0094_C0FF_EE14_2026);
    let cam = PbrCamera::look_at(
        [0.3, -2.2, 2.0],
        [0.0; 3],
        [0.0, 0.0, 1.0],
        0.8,
        1.0,
        0.1,
        20.0,
    );
    let lights = [PointLight::new([-1.0, -1.0, 2.0], [1.0; 3], 6.0, 20.0)];
    let (mut rejected, mut rendered) = (0, 0);
    for round in 0..200 {
        let mut imgs: Vec<(u32, u32, Vec<u8>, TextureWrap)> = Vec::new();
        let mut bad_len = false;
        for _ in 0..3 {
            let w = 1 + rng.below(16);
            let h = 1 + rng.below(16);
            let mut len = (w * h * 4) as usize;
            if rng.below(10) == 0 {
                bad_len = true;
                len = if rng.below(2) == 0 { len - 1 } else { len + 4 };
            }
            let data: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
            let wrap = if rng.below(2) == 0 {
                TextureWrap::Repeat
            } else {
                TextureWrap::Clamp
            };
            imgs.push((w, h, data, wrap));
        }
        let t = |i: usize| tex(imgs[i].0, imgs[i].1, &imgs[i].2, imgs[i].3);
        let s = MaterialTextureSet {
            normal: Some(t(0)),
            normal_scale: rng.unit() * 4.0,
            metallic_roughness: Some(t(1)),
            occlusion: Some(t(2)),
            occlusion_strength: rng.unit(),
            ..MaterialTextureSet::default()
        };
        let res = r.create_material_textures_pbr(&s);
        if bad_len {
            assert!(is_invalid(&res), "round {round}: bad length accepted");
            rejected += 1;
            continue;
        }
        let id = res.unwrap_or_else(|e| panic!("round {round}: valid set rejected: {e:?}"));
        let mut draws = [
            DrawItem::new(quad, IDENTITY, MaterialKind::PlayfieldWood),
            DrawItem::new(
                sphere,
                translation([-0.3, 0.0, 0.3]),
                MaterialKind::ChromeSteel,
            ),
        ];
        draws[1].material.roughness = rng.unit();
        let mut f = FrameDesc::new(&cam, &lights, &draws);
        f.environment = Environment::STUDIO;
        let img = r
            .render_textured_to_image(ctx, &f, &[Some(id), Some(id)])
            .expect("render");
        for (i, p) in img.pixels.iter().enumerate() {
            for c in 0..4 {
                readback_f16(p[c], &format!("round {round}"), i, c);
            }
        }
        rendered += 1;
    }
    println!("random rounds: {rendered} rendered, {rejected} rejected");
    assert!(rendered >= 100 && rejected >= 10, "{rendered} / {rejected}");
}

// ---------------------------------------------------------------------------
// Item 11: sample images (after the analytic assertions above)
// ---------------------------------------------------------------------------

fn wide_camera(aspect: f32) -> PbrCamera {
    PbrCamera::look_at(
        [0.0, 0.0, 4.0],
        [0.0; 3],
        [0.0, 1.0, 0.0],
        2.0 * (0.25f32 / 4.0).atan(),
        aspect,
        0.1,
        50.0,
    )
}

/// REQ-VIS-004 item 11 (visual checklist): sample PNGs in the system temp
/// directory. Analytic sanity first: the +x-tilted quad is brightest with the
/// light at +x, the -x one with the light at -x is not; the MR row's peak
/// highlight rises as roughness falls; the occluded sphere is darker in its
/// ambient-lit region.
#[test]
fn req_vis_004_sample_images() {
    let ctx = need_gpu!();
    let cam = Cam::standard();
    let mut r = renderer(ctx);
    let mesh = quad_mesh(&mut r, 1.0);
    let lp = light_at(45.0, [1.0, 0.0, 0.0]);
    let (xr, yr) = cam.central_third();
    let mut means = Vec::new();
    let plus = solid(4, 4, tilt_texel(30.0, 0));
    let minus = solid(4, 4, tilt_texel(-30.0, 0));
    let dome = dome_map(64);
    for (name, data, side) in [
        ("quad45_nomap", None, 4u32),
        ("quad45_plus_x", Some(&plus), 4),
        ("quad45_minus_x", Some(&minus), 4),
        ("quad45_dome", Some(&dome), 64),
    ] {
        let mut s = set();
        if let Some(d) = data {
            s.normal = Some(tex(side, side, d, TextureWrap::Clamp));
        }
        let id = r.create_material_textures_pbr(&s).unwrap();
        let img = render_one(
            ctx,
            &mut r,
            &cam,
            mesh,
            MaterialParams::lambert([0.8; 3]),
            &[point_light(lp)],
            Environment::BLACK,
            &[Some(id)],
        );
        assert!(all_finite(&img));
        means.push(mean_rgb(&img, xr, yr)[0]);
        if name == "quad45_dome" {
            // The dome's side facing the light (+x) is brighter.
            let l = mean_rgb(&img, (40, 52), (58, 70))[0];
            let rr = mean_rgb(&img, (76, 88), (58, 70))[0];
            assert!(rr > 1.2 * l, "dome: lit side {rr} vs far side {l}");
        }
        write_png(&img, name);
    }
    assert!(
        means[1] > means[0] && means[0] > means[2],
        "45-degree light: +x {} > none {} > -x {}",
        means[1],
        means[0],
        means[2]
    );

    // MR sphere row, roughness 0.1 .. 1.0 through the MR texture (metal).
    let (w, h) = (640u32, 80u32);
    let mut row = PbrRenderer::new(ctx, w, h).expect("row renderer");
    let sphere = sphere_mesh(&mut row, 0.18, 1.0);
    let mut ids = Vec::new();
    let datas: Vec<Vec<u8>> = (1..=10u32)
        .map(|k| solid(4, 4, [255, (k as f32 * 25.5).round() as u8, 255, 255]))
        .collect();
    for d in &datas {
        let mut s = set();
        s.metallic_roughness = Some(tex(4, 4, d, TextureWrap::Clamp));
        ids.push(Some(row.create_material_textures_pbr(&s).unwrap()));
    }
    let draws: Vec<DrawItem> = (0..10)
        .map(|k| {
            let mut d = DrawItem::new(
                sphere,
                translation([-1.8 + 0.4 * k as f32, 0.0, 0.0]),
                MaterialKind::ChromeSteel,
            );
            d.material = sphere_material(1.0, 1.0);
            d.material.base_color = [0.9, 0.9, 0.9, 1.0];
            d
        })
        .collect();
    let cam_row = wide_camera(w as f32 / h as f32);
    let lights = [PointLight::new([0.0, 1.0, 3.0], [1.0; 3], 20.0, 50.0)];
    let mut f = FrameDesc::new(&cam_row, &lights, &draws);
    f.environment = Environment::STUDIO;
    f.clear = [0.0, 0.0, 0.0, 1.0];
    let img = row.render_textured_to_image(ctx, &f, &ids).unwrap();
    assert!(all_finite(&img));
    let peaks: Vec<f32> = (0..10u32)
        .map(|k| {
            let x0 = k * w / 10;
            let mut p = 0.0f32;
            for y in 0..h {
                for x in x0..x0 + w / 10 {
                    p = p.max(img.at(x, y)[0]);
                }
            }
            p
        })
        .collect();
    assert!(
        peaks[0] > 1.5 * peaks[9],
        "MR row: roughness 0.1 peak {} vs roughness 1.0 peak {}",
        peaks[0],
        peaks[9]
    );
    write_png(&img, "mr_row");

    // Occlusion 0.25 vs none, side by side.
    let (w, h) = (256u32, 128u32);
    let mut pair = PbrRenderer::new(ctx, w, h).expect("pair renderer");
    let sphere = sphere_mesh(&mut pair, 0.5, 1.0);
    let none = pair.create_material_textures_pbr(&set()).unwrap();
    let occ = solid(4, 4, [64, 64, 64, 255]);
    let occ_id = pair
        .create_material_textures_pbr(&occ_set(&occ, 1.0))
        .unwrap();
    let place = |x: f32| -> Mat4 { translation([x, 0.0, 0.0]) };
    let mut draws = [
        DrawItem::new(sphere, place(-0.65), MaterialKind::PlayfieldWood),
        DrawItem::new(sphere, place(0.65), MaterialKind::PlayfieldWood),
    ];
    draws[0].material = occ_material();
    draws[1].material = occ_material();
    let cam_pair = PbrCamera::look_at(
        [0.0, 0.0, 3.5],
        [0.0; 3],
        [0.0, 1.0, 0.0],
        35f32.to_radians(),
        2.0,
        0.1,
        20.0,
    );
    let lights = [PointLight::new([0.0, 1.5, 2.5], [1.0; 3], 8.0, 50.0)];
    let mut f = FrameDesc::new(&cam_pair, &lights, &draws);
    f.environment = Environment::STUDIO;
    f.clear = [0.0, 0.0, 0.0, 1.0];
    let img = pair
        .render_textured_to_image(ctx, &f, &[Some(none), Some(occ_id)])
        .unwrap();
    assert!(all_finite(&img));
    // Lower half of each sphere (lit by the environment, away from the key).
    let left = mean_rgb(&img, (52, 76), (80, 96));
    let right = mean_rgb(&img, (180, 204), (80, 96));
    assert!(
        right[0] < 0.8 * left[0],
        "occluded sphere ambient region {right:?} vs unoccluded {left:?}"
    );
    write_png(&img, "occlusion_pair");
}
