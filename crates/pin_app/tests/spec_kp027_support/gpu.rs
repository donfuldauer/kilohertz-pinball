//! GPU helpers of the #108 KP-027 spec image tests (/ R12: analytic
//! region assertions first, a regression snapshot only after them).
//!
//! * One GPU context per test binary (never skips: `PIN_REQUIRE_GPU=1`).
//! * Renderers with bloom, motion blur, tone curve and AA off
//!   (`PostConfig::neutral()`), so pixel values are predictable.
//! * Cameras looking at a table point, set in the room frame through
//!   `TableRenderer::room_from_table`; table points are projected through
//!   `TableRenderer::camera()` (the same camera in the table frame).
//! * Pixel masks of triangles (a CPU rasteriser: pixel centres inside the
//!   projected triangle), erosion / dilation, and region statistics.
//! * Luma regression snapshots (`KP027_BLESS=1` writes them, lavapipe only).

use super::geom::*;
use pin_app::orchestrator::{TableRenderOptions, TableRenderer, TableVisuals};
use pin_core::snapshot::FrameStateSnapshot;
use pin_render::displays::{DisplayRoute, RgbaImage};
use pin_render::gpu::{GpuContext, wgpu};
use pin_render::pbr::math::PbrCamera;
use pin_render::post::PostConfig;
use std::path::PathBuf;
use std::sync::OnceLock;

/// The GPU context of this test binary.
pub fn gpu() -> &'static GpuContext {
    static GPU: OnceLock<Option<GpuContext>> = OnceLock::new();
    GPU.get_or_init(|| pin_render::gpu::context_for_tests("spec_kp027"))
        .as_ref()
        .expect("spec_kp027 needs a GPU adapter (PIN_REQUIRE_GPU=1, lavapipe); it never skips")
}

/// Render options: post chain neutral (no bloom, no motion blur, linear
/// tone curve, no AA), overlay off.
pub fn options() -> TableRenderOptions {
    TableRenderOptions {
        post: PostConfig::neutral(),
        ..TableRenderOptions::default()
    }
}

/// A renderer of `v` at `size` with [`options`].
pub fn renderer(ctx: &GpuContext, v: &TableVisuals, size: (u32, u32)) -> TableRenderer {
    TableRenderer::new(ctx, wgpu::TextureFormat::Rgba8Unorm, size, v, options())
        .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"))
}

fn room_dir(m: &Mat4, d: V3) -> V3 {
    let mut o = [0.0f64; 3];
    for (r, out) in o.iter_mut().enumerate() {
        *out = f64::from(m[0][r]) * d[0] + f64::from(m[1][r]) * d[1] + f64::from(m[2][r]) * d[2];
    }
    o
}

/// A room-frame camera looking at the table point `target` from `eye`
/// (table frame), with table `up`, showing `half_m` metres above and below
/// the target at the target's distance.
pub fn camera_at(r: &TableRenderer, eye: V3, target: V3, up: V3, half_m: f64) -> PbrCamera {
    let (w, h) = r.size();
    let m = r.room_from_table();
    let e = apply_point(&m, eye);
    let t = apply_point(&m, target);
    let u = room_dir(&m, up);
    let d = dist(eye, target);
    let fov = 2.0 * (half_m / d).atan();
    PbrCamera::look_at(
        e.map(|x| x as f32),
        t.map(|x| x as f32),
        u.map(|x| x as f32),
        fov as f32,
        w as f32 / h as f32,
        0.01,
        (d + 2.0) as f32,
    )
}

/// A camera over `target` tilted `tilt_deg` off the table normal toward
/// the front (`−y`), table `+y` up in the image, at `max(0.3, 3·half_m)`
/// metres (a narrow field of view: little perspective splay).
pub fn tilted(r: &TableRenderer, target: V3, half_m: f64, tilt_deg: f64) -> PbrCamera {
    let a = tilt_deg.to_radians();
    let d = (3.0 * half_m).max(0.3);
    camera_at(
        r,
        add(target, [0.0, -d * a.sin(), d * a.cos()]),
        target,
        [0.0, 1.0, 0.0],
        half_m,
    )
}

/// [`tilted`] straight down the table normal.
pub fn top_down(r: &TableRenderer, target: V3, half_m: f64) -> PbrCamera {
    tilted(r, target, half_m, 0.0)
}

/// Sets `cam` and renders `snap` twice (the post chain keeps the previous
/// frame for motion blur; the second frame is the settled one).
pub fn render(
    ctx: &GpuContext,
    r: &mut TableRenderer,
    cam: PbrCamera,
    routes: &[DisplayRoute],
    snap: &FrameStateSnapshot,
) -> RgbaImage {
    r.set_camera(cam);
    let _ = r.render_to_image(ctx, routes, snap).expect("render");
    r.render_to_image(ctx, routes, snap).expect("render")
}

/// Pixel `(x right, y down)` of a table point through the renderer's
/// current camera, or `None` behind the eye.
pub fn project(r: &TableRenderer, p: V3) -> Option<[f64; 2]> {
    let (w, h) = r.size();
    let m = r.camera().view_proj();
    let mut c = [0.0f64; 4];
    for (row, out) in c.iter_mut().enumerate() {
        *out = f64::from(m[0][row]) * p[0]
            + f64::from(m[1][row]) * p[1]
            + f64::from(m[2][row]) * p[2]
            + f64::from(m[3][row]);
    }
    (c[3] > 1e-9).then(|| {
        [
            (c[0] / c[3] * 0.5 + 0.5) * f64::from(w),
            (0.5 - c[1] / c[3] * 0.5) * f64::from(h),
        ]
    })
}

/// Pixels per metre at table point `p` along table direction `d` (unit),
/// through the current camera.
pub fn px_per_m(r: &TableRenderer, p: V3, d: V3) -> f64 {
    let a = project(r, p).expect("in front");
    let b = project(r, add(p, scale(d, 0.001))).expect("in front");
    ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt() * 1000.0
}

/// A pixel mask.
#[derive(Clone, Debug, PartialEq)]
pub struct Mask {
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
    /// Row-major bits.
    pub bits: Vec<bool>,
}

impl Mask {
    /// An empty mask.
    pub fn new(w: u32, h: u32) -> Mask {
        Mask {
            w,
            h,
            bits: vec![false; (w * h) as usize],
        }
    }

    /// The pixels whose centres lie inside a projected triangle of `tris`
    /// (through the renderer's current camera).
    pub fn of_tris(r: &TableRenderer, tris: &[Tri]) -> Mask {
        let (w, h) = r.size();
        let mut m = Mask::new(w, h);
        for t in tris {
            let Some(p) = t
                .iter()
                .map(|q| project(r, *q))
                .collect::<Option<Vec<[f64; 2]>>>()
            else {
                continue;
            };
            let lo = [
                p.iter().map(|q| q[0]).fold(f64::INFINITY, f64::min),
                p.iter().map(|q| q[1]).fold(f64::INFINITY, f64::min),
            ];
            let hi = [
                p.iter().map(|q| q[0]).fold(f64::NEG_INFINITY, f64::max),
                p.iter().map(|q| q[1]).fold(f64::NEG_INFINITY, f64::max),
            ];
            let x0 = lo[0].floor().max(0.0) as i64;
            let x1 = (hi[0].ceil() as i64).min(i64::from(w) - 1);
            let y0 = lo[1].floor().max(0.0) as i64;
            let y1 = (hi[1].ceil() as i64).min(i64::from(h) - 1);
            let edge = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| {
                (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])
            };
            let area = edge(p[0], p[1], p[2]);
            if area.abs() < 1e-12 {
                continue;
            }
            for y in y0..=y1 {
                for x in x0..=x1 {
                    let c = [x as f64 + 0.5, y as f64 + 0.5];
                    let e0 = edge(p[1], p[2], c) / area;
                    let e1 = edge(p[2], p[0], c) / area;
                    let e2 = edge(p[0], p[1], c) / area;
                    if e0 >= 0.0 && e1 >= 0.0 && e2 >= 0.0 {
                        m.bits[(y as u32 * w + x as u32) as usize] = true;
                    }
                }
            }
        }
        m
    }

    /// The pixels within `k` pixels (square neighbourhood) of the mask.
    pub fn dilate(&self, k: i64) -> Mask {
        let mut o = Mask::new(self.w, self.h);
        for y in 0..i64::from(self.h) {
            for x in 0..i64::from(self.w) {
                if !self.get(x, y) {
                    continue;
                }
                for dy in -k..=k {
                    for dx in -k..=k {
                        o.set(x + dx, y + dy);
                    }
                }
            }
        }
        o
    }

    /// The pixels whose whole `k`-pixel neighbourhood is in the mask.
    pub fn erode(&self, k: i64) -> Mask {
        self.not().dilate(k).not()
    }

    /// The complement.
    pub fn not(&self) -> Mask {
        Mask {
            w: self.w,
            h: self.h,
            bits: self.bits.iter().map(|b| !b).collect(),
        }
    }

    /// `self ∩ o`.
    pub fn and(&self, o: &Mask) -> Mask {
        Mask {
            w: self.w,
            h: self.h,
            bits: self
                .bits
                .iter()
                .zip(&o.bits)
                .map(|(a, b)| *a && *b)
                .collect(),
        }
    }

    /// `self ∪ o`.
    pub fn or(&self, o: &Mask) -> Mask {
        Mask {
            w: self.w,
            h: self.h,
            bits: self
                .bits
                .iter()
                .zip(&o.bits)
                .map(|(a, b)| *a || *b)
                .collect(),
        }
    }

    /// `self \ o`.
    pub fn minus(&self, o: &Mask) -> Mask {
        self.and(&o.not())
    }

    /// Pixels set.
    pub fn count(&self) -> usize {
        self.bits.iter().filter(|b| **b).count()
    }

    fn get(&self, x: i64, y: i64) -> bool {
        x >= 0
            && y >= 0
            && x < i64::from(self.w)
            && y < i64::from(self.h)
            && self.bits[(y as u32 * self.w + x as u32) as usize]
    }

    fn set(&mut self, x: i64, y: i64) {
        if x >= 0 && y >= 0 && x < i64::from(self.w) && y < i64::from(self.h) {
            self.bits[(y as u32 * self.w + x as u32) as usize] = true;
        }
    }

    /// A filled disc of radius `rad` px about `c`.
    pub fn disc(w: u32, h: u32, c: [f64; 2], rad: f64) -> Mask {
        let mut m = Mask::new(w, h);
        for y in 0..h {
            for x in 0..w {
                let dx = f64::from(x) + 0.5 - c[0];
                let dy = f64::from(y) + 0.5 - c[1];
                if dx * dx + dy * dy <= rad * rad {
                    m.bits[(y * w + x) as usize] = true;
                }
            }
        }
        m
    }
}

/// The largest channel difference of pixel `i` between `a` and `b`.
pub fn px_diff(a: &RgbaImage, b: &RgbaImage, i: usize) -> u8 {
    (0..3)
        .map(|k| a.pixels[4 * i + k].abs_diff(b.pixels[4 * i + k]))
        .max()
        .unwrap_or(0)
}

/// The pixels where `a` and `b` differ by more than `thr` in a channel.
pub fn changed(a: &RgbaImage, b: &RgbaImage, thr: u8) -> Mask {
    let mut m = Mask::new(a.width, a.height);
    for i in 0..(a.width * a.height) as usize {
        m.bits[i] = px_diff(a, b, i) > thr;
    }
    m
}

/// Mean absolute channel difference (0..255) of `a` and `b` over `m`.
pub fn mean_abs_diff(a: &RgbaImage, b: &RgbaImage, m: &Mask) -> f64 {
    let mut s = 0.0;
    let mut n = 0usize;
    for (i, bit) in m.bits.iter().enumerate() {
        if *bit {
            for k in 0..3 {
                s += f64::from(a.pixels[4 * i + k].abs_diff(b.pixels[4 * i + k]));
            }
            n += 3;
        }
    }
    if n == 0 { 0.0 } else { s / n as f64 }
}

/// The largest channel difference of `a` and `b` over `m`.
pub fn max_abs_diff(a: &RgbaImage, b: &RgbaImage, m: &Mask) -> u8 {
    m.bits
        .iter()
        .enumerate()
        .filter(|(_, b)| **b)
        .map(|(i, _)| px_diff(a, b, i))
        .max()
        .unwrap_or(0)
}

/// sRGB 8-bit → linear.
pub fn srgb_to_linear(c: u8) -> f64 {
    let c = f64::from(c) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Rec. 709 luma (linear light) of pixel `i`.
pub fn luma(img: &RgbaImage, i: usize) -> f64 {
    let p = &img.pixels[4 * i..4 * i + 3];
    0.2126 * srgb_to_linear(p[0]) + 0.7152 * srgb_to_linear(p[1]) + 0.0722 * srgb_to_linear(p[2])
}

/// Mean and variance of the luma over `m`.
pub fn luma_stats(img: &RgbaImage, m: &Mask) -> (f64, f64) {
    let v: Vec<f64> = m
        .bits
        .iter()
        .enumerate()
        .filter(|(_, b)| **b)
        .map(|(i, _)| luma(img, i))
        .collect();
    if v.is_empty() {
        return (0.0, 0.0);
    }
    let mean = v.iter().sum::<f64>() / v.len() as f64;
    let var = v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / v.len() as f64;
    (mean, var)
}

/// Where the spec images go: `$KP027_IMAGE_DIR`, else
/// `<target dir>/images/kp027_spec`.
pub fn image_dir() -> PathBuf {
    let d = std::env::var_os("KP027_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("../images/kp027_spec"));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Saves `img` as `<image_dir>/<name>.png` (for the verifier's visual
/// checklist).
pub fn save(img: &RgbaImage, name: &str) -> PathBuf {
    let path = image_dir().join(format!("{name}.png"));
    image::RgbaImage::from_raw(img.width, img.height, img.pixels.clone())
        .expect("RGBA8 buffer")
        .save(&path)
        .unwrap_or_else(|e| panic!("save {}: {e}", path.display()));
    println!("[kp027_spec] wrote {}", path.display());
    path
}

/// The luma reduction of `img` for a regression snapshot: `f`×`f` box
/// averages of the Rec. 709 weights on the 8-bit values, rounded.
pub fn luma_reduce(img: &RgbaImage, f: u32) -> (u32, u32, Vec<u8>) {
    let (w, h) = (img.width / f, img.height / f);
    let mut out = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let mut s = 0.0;
            for yy in 0..f {
                for xx in 0..f {
                    let i = (((y * f + yy) * img.width) + x * f + xx) as usize;
                    let p = &img.pixels[4 * i..4 * i + 3];
                    s += 0.2126 * f64::from(p[0])
                        + 0.7152 * f64::from(p[1])
                        + 0.0722 * f64::from(p[2]);
                }
            }
            out.push((s / f64::from(f * f)).round().clamp(0.0, 255.0) as u8);
        }
    }
    (w, h, out)
}

/// Mean absolute difference (0..255) tolerated against a stored snapshot
/// on lavapipe (where they are blessed) and on other backends.
pub const SNAP_TOL_LAVAPIPE: f64 = 3.0;
/// See [`SNAP_TOL_LAVAPIPE`].
pub const SNAP_TOL_OTHER: f64 = 8.0;

/// Compares the luma reduction of `img` (4×4 boxes) with the
/// stored `spec_kp027_support/snapshots/<name>.pgm`; `KP027_BLESS=1`
/// writes it instead (lavapipe only). Call only after the analytic checks
/// on the same image passed.
pub fn regression_snapshot(ctx: &GpuContext, img: &RgbaImage, name: &str) {
    let (w, h, px) = luma_reduce(img, 4);
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/spec_kp027_support/snapshots")
        .join(format!("{name}.pgm"));
    let info = ctx.adapter_info();
    let lavapipe = info.name.to_lowercase().contains("llvmpipe");
    if std::env::var_os("KP027_BLESS").is_some() {
        assert!(
            lavapipe,
            "bless the snapshots on lavapipe (adapter is {})",
            info.name
        );
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut bytes = format!("P5\n{w} {h}\n255\n").into_bytes();
        bytes.extend_from_slice(&px);
        std::fs::write(&path, bytes).unwrap();
        println!("[kp027_spec] blessed {}", path.display());
        return;
    }
    let bytes = std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "snapshot {} missing ({e}); run once on lavapipe with KP027_BLESS=1 after the \
             analytic checks pass",
            path.display()
        )
    });
    let header = format!("P5\n{w} {h}\n255\n");
    assert!(
        bytes.starts_with(header.as_bytes()),
        "snapshot {name}: size changed (want {w}x{h})"
    );
    let want = &bytes[header.len()..];
    assert_eq!(want.len(), px.len(), "snapshot {name}: size changed");
    let mean = px
        .iter()
        .zip(want)
        .map(|(a, b)| f64::from(a.abs_diff(*b)))
        .sum::<f64>()
        / px.len() as f64;
    let tol = if lavapipe {
        SNAP_TOL_LAVAPIPE
    } else {
        SNAP_TOL_OTHER
    };
    println!(
        "[kp027_spec] snapshot {name} on {}: mean |diff| {mean:.3}/255 (max {tol})",
        info.name
    );
    assert!(
        mean <= tol,
        "snapshot {name} on {}: mean abs diff {mean:.3}/255 > {tol}/255",
        info.name
    );
}

/// The [`regression_snapshot`] limit of `ctx`'s adapter: [`SNAP_TOL_LAVAPIPE`]
/// on lavapipe, [`SNAP_TOL_OTHER`] on every other adapter.
pub fn snapshot_tolerance(ctx: &GpuContext) -> f64 {
    if ctx.adapter_info().name.to_lowercase().contains("llvmpipe") {
        SNAP_TOL_LAVAPIPE
    } else {
        SNAP_TOL_OTHER
    }
}

/// The stored `spec_kp027_support/snapshots/<name>.pgm` as `(w, h, luma)`.
pub fn stored_snapshot(name: &str) -> (u32, u32, Vec<u8>) {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/spec_kp027_support/snapshots")
        .join(format!("{name}.pgm"));
    let bytes = std::fs::read(&path).unwrap_or_else(|e| {
        panic!(
            "snapshot {} missing ({e}); run once on lavapipe with KP027_BLESS=1 after the \
             analytic checks pass",
            path.display()
        )
    });
    let mut fields = Vec::new();
    let mut at = 0;
    while fields.len() < 4 {
        while bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        let start = at;
        while !bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        fields.push(String::from_utf8_lossy(&bytes[start..at]).into_owned());
    }
    assert_eq!(fields[0], "P5", "{name}: not a binary PGM");
    let (w, h): (u32, u32) = (fields[1].parse().unwrap(), fields[2].parse().unwrap());
    let px = bytes[at + 1..].to_vec();
    assert_eq!(px.len(), (w * h) as usize, "{name}: truncated");
    (w, h, px)
}

/// Mean absolute difference (0..255) of two luma reductions `w` cells wide,
/// over the cells of `roi` (`[x0, y0, x1, y1)` in cells; `None`: all).
pub fn luma_mean_diff(a: &[u8], b: &[u8], w: u32, roi: Option<[u32; 4]>) -> f64 {
    assert_eq!(a.len(), b.len(), "luma reductions of different sizes");
    let h = a.len() as u32 / w;
    let [x0, y0, x1, y1] = roi.unwrap_or([0, 0, w, h]);
    let (mut sum, mut n) = (0.0, 0.0);
    for y in y0..y1.min(h) {
        for x in x0..x1.min(w) {
            let i = (y * w + x) as usize;
            sum += f64::from(a[i].abs_diff(b[i]));
            n += 1.0;
        }
    }
    assert!(n > 0.0, "empty region {roi:?}");
    sum / n
}
