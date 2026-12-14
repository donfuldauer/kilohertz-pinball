//! Independent Tester helpers of the #115 KP-034 spec tests ("backglass and
//! score display on the 3D backbox", SPEC §7.1 REQ-VIEW-002 / -003).
//! Black-box: only the public API pinned by the brief and the API that
//! existed before #115.
//!
//! * The #114 tester's helpers (grey-box bundle, region algebra, region
//!   statistics) are reused unchanged through `#[path]` (not edited).
//! * The cabinet as the renderer sees it: `TableVisuals.cabinet_meshes`
//!   (node `model` in the cabinet frame) composed with
//!   `TableVisuals::room_from_cabinet()`, rasterised on the CPU through a
//!   room camera with a depth test (the see-through playfield glass left
//!   out), keeping per pixel the nearest node and the interpolated room
//!   point (perspective correct).
//! * The neutral post chain (linear tone map, no bloom, blur or AA, a known
//!   exposure) and sRGB 8-bit → linear decoding.
//! * Image output under `<CARGO_TARGET_DIR>/images/kp115/` (D30: written
//!   only after the analytic assertions of a test ran).
#![allow(dead_code)]

#[path = "../spec_kp033_support/mod.rs"]
pub mod kp033;

pub use kp033::{Region, V3, apply_point, apply4, frame_of, greybox, pixel, srgb_to_linear, whole};

use pin_app::orchestrator::{
    CameraPreset, CameraRig, MachineFrame, TableRenderOptions, TableRenderer, TableVisuals,
};
use pin_core::snapshot::FrameStateSnapshot;
use pin_render::displays::{DisplayRoute, RgbaImage};
use pin_render::gpu::{GpuContext, wgpu};
use pin_render::pbr::math::PbrCamera;
use pin_render::post::PostConfig;
use std::path::PathBuf;
use std::sync::OnceLock;

/// The frame size of the GPU tests.
pub const W: u32 = 960;
/// The frame size of the GPU tests.
pub const H: u32 = 540;

/// The exposure of the neutral post chain (docs/DECISIONS.md "#114 KP-033
/// (tester) — Texture ratio less the albedo-independent radiance"; "#115
/// KP-034 (tester) — HDR ratio of the backbox DMD").
pub const NEUTRAL_EXPOSURE: f32 = 0.5;

/// The node of the score display quad.
pub const DISPLAY_NODE: &str = "cabinet.backbox.display";
/// The node of the backglass sheet.
pub const TRANSLITE_NODE: &str = "cabinet.backbox.translite";
/// The see-through playfield glass (left out of the CPU rasteriser).
pub const GLASS_NODE: &str = "cabinet.glass";

/// The GPU context of this test binary (never skips: PIN_REQUIRE_GPU=1).
pub fn gpu() -> &'static GpuContext {
    static GPU: OnceLock<Option<GpuContext>> = OnceLock::new();
    GPU.get_or_init(|| pin_render::gpu::context_for_tests("spec_kp115"))
        .as_ref()
        .expect("spec_kp115 needs a GPU adapter (PIN_REQUIRE_GPU=1, lavapipe); it never skips")
}

/// `TableRenderOptions::default()` with the neutral post chain (linear,
/// no bloom, blur or AA) at [`NEUTRAL_EXPOSURE`]; `backbox_displays` as
/// given.
pub fn neutral_opts(backbox_displays: bool) -> TableRenderOptions {
    let mut post = PostConfig::neutral();
    post.exposure = NEUTRAL_EXPOSURE;
    TableRenderOptions {
        post,
        backbox_displays,
        ..TableRenderOptions::default()
    }
}

/// A renderer of `v` at `W × H` with `opts`.
pub fn renderer_with(
    ctx: &GpuContext,
    v: &TableVisuals,
    opts: TableRenderOptions,
) -> TableRenderer {
    TableRenderer::new(ctx, wgpu::TextureFormat::Rgba8Unorm, (W, H), v, opts)
        .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"))
}

/// The grey box's machine frame (default cabinet, as the #114 tests).
pub fn machine_frame(v: &TableVisuals) -> MachineFrame {
    frame_of(v)
}

/// A preset's camera at its defaults for `W × H`: the rig after one
/// simulated second of updates with no ball (as the #114 tests).
pub fn preset_camera(v: &TableVisuals, p: CameraPreset) -> PbrCamera {
    let mut rig = CameraRig::new(machine_frame(v), p, W as f32 / H as f32);
    for t in 0..=60u64 {
        rig.update(t * 16, &[]);
    }
    rig.camera()
}

/// The grey-box snapshot with no ball.
pub fn no_ball_snap() -> FrameStateSnapshot {
    let mut s = greybox().snap;
    s.ball_count = 0;
    s
}

/// Renders `snap` twice with `routes` and returns the second frame (the
/// settled view; the first frame after a camera change may carry blur).
pub fn render2(
    ctx: &GpuContext,
    r: &mut TableRenderer,
    routes: &[DisplayRoute],
    snap: &FrameStateSnapshot,
) -> RgbaImage {
    let _ = r.render_to_image(ctx, routes, snap).expect("render");
    r.render_to_image(ctx, routes, snap).expect("render")
}

/// Renders once.
pub fn render1(
    ctx: &GpuContext,
    r: &mut TableRenderer,
    routes: &[DisplayRoute],
    snap: &FrameStateSnapshot,
) -> RgbaImage {
    r.render_to_image(ctx, routes, snap).expect("render")
}

// ---------------------------------------------------------------------------
// Images
// ---------------------------------------------------------------------------

/// `<CARGO_TARGET_DIR>/images/kp115/` (or `$KP115_IMAGE_DIR`).
pub fn image_dir() -> PathBuf {
    let d = std::env::var_os("KP115_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("../images/kp115"));
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Saves `img` as `<image_dir>/<name>.png`.
pub fn save(img: &RgbaImage, name: &str) -> PathBuf {
    let path = image_dir().join(format!("{name}.png"));
    image::RgbaImage::from_raw(img.width, img.height, img.pixels.clone())
        .expect("RGBA8 buffer")
        .save(&path)
        .unwrap_or_else(|e| panic!("save {}: {e}", path.display()));
    println!("[kp115_spec] wrote {}", path.display());
    path
}

/// The absolute difference of two images scaled by 16 (opaque), with the
/// outline of `outline` drawn in pure green.
pub fn diff_x16(a: &RgbaImage, b: &RgbaImage, outline: &Region) -> RgbaImage {
    let mut out = RgbaImage::new(a.width, a.height);
    for (i, (p, q)) in a.pixels.chunks(4).zip(b.pixels.chunks(4)).enumerate() {
        for k in 0..3 {
            out.pixels[i * 4 + k] = (u32::from(p[k].abs_diff(q[k])) * 16).min(255) as u8;
        }
        out.pixels[i * 4 + 3] = 255;
    }
    let edge = outline.minus(&outline.erode(1));
    for (x, y) in edge.pixels() {
        let i = ((y * a.width + x) * 4) as usize;
        out.pixels[i..i + 4].copy_from_slice(&[0, 255, 0, 255]);
    }
    out
}

// ---------------------------------------------------------------------------
// Pixel comparisons
// ---------------------------------------------------------------------------

/// Largest per-channel difference (RGB, 0..255) between `a` and `b` over
/// the pixels of `r`, and the number of pixels that differ at all.
pub fn max_diff(a: &RgbaImage, b: &RgbaImage, r: &Region) -> (u8, usize) {
    let mut m = 0u8;
    let mut n = 0usize;
    for (x, y) in r.pixels() {
        let (p, q) = (a.pixel(x, y), b.pixel(x, y));
        let d = (0..3).map(|k| p[k].abs_diff(q[k])).max().unwrap_or(0);
        m = m.max(d);
        if d > 0 {
            n += 1;
        }
    }
    (m, n)
}

/// Mean decoded (sRGB → linear) RGB of `img` over `r`.
pub fn mean_linear(img: &RgbaImage, r: &Region) -> [f64; 3] {
    let mut s = [0.0f64; 3];
    let mut n = 0usize;
    for (x, y) in r.pixels() {
        let p = img.pixel(x, y);
        for k in 0..3 {
            s[k] += srgb_to_linear(p[k]);
        }
        n += 1;
    }
    s.map(|v| v / n.max(1) as f64)
}

/// Mean decoded RGB of a whole image.
pub fn mean_linear_all(img: &RgbaImage) -> [f64; 3] {
    mean_linear(img, &whole(img.width, img.height))
}

/// Rec. 709 luma of linear RGB.
pub fn luma_lin(c: [f64; 3]) -> f64 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// Mean 8-bit Rec. 709 luma (on the encoded values) over `r`.
pub fn mean_luma8(img: &RgbaImage, r: &Region) -> f64 {
    let mut s = 0.0f64;
    let mut n = 0usize;
    for (x, y) in r.pixels() {
        let p = img.pixel(x, y);
        s += 0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]);
        n += 1;
    }
    s / n.max(1) as f64
}

// ---------------------------------------------------------------------------
// The cabinet as the renderer places it, rasterised on the CPU
// ---------------------------------------------------------------------------

/// Cabinet nodes in the room: name and triangles.
pub type RoomNodes = Vec<(String, Vec<[V3; 3]>)>;

/// The cabinet triangles of `v` in the room: per node, its name and
/// triangles (`room_from_cabinet · model · position`). `None` without a
/// cabinet.
pub fn room_cabinet(v: &TableVisuals) -> Option<RoomNodes> {
    let room = v.room_from_cabinet()?;
    Some(
        v.cabinet_meshes
            .iter()
            .map(|m| {
                let world: Vec<V3> = m
                    .positions
                    .iter()
                    .map(|p| {
                        let c = apply_point(&m.model, p.map(f64::from));
                        apply_point(&room, c)
                    })
                    .collect();
                let tris = m
                    .indices
                    .chunks_exact(3)
                    .map(|t| {
                        [
                            world[t[0] as usize],
                            world[t[1] as usize],
                            world[t[2] as usize],
                        ]
                    })
                    .collect();
                (m.name.clone(), tris)
            })
            .collect(),
    )
}

/// One CPU raster of the cabinet: per pixel the nearest node (or `None`)
/// and the room point it shows; and per pixel the nearest depth (`1/w`) of
/// each node set.
pub struct Raster {
    /// Width.
    pub w: u32,
    /// Height.
    pub h: u32,
    /// Node names.
    pub names: Vec<String>,
    /// Nearest node per pixel.
    pub node: Vec<Option<u32>>,
    /// Nearest `1/w` per pixel (0 = nothing).
    pub depth: Vec<f64>,
    /// The room point of the nearest triangle per pixel.
    pub point: Vec<V3>,
}

/// Rasterises `nodes` through `cam` at `w × h` (pixel centres at
/// `(x + 0.5, y + 0.5)`; perspective-correct interpolation). Nodes for
/// which `skip` holds are not drawn.
pub fn rasterise(
    nodes: &[(String, Vec<[V3; 3]>)],
    cam: &PbrCamera,
    w: u32,
    h: u32,
    skip: &dyn Fn(&str) -> bool,
) -> Raster {
    let vp = cam.view_proj();
    let n = (w * h) as usize;
    let mut r = Raster {
        w,
        h,
        names: nodes.iter().map(|(n, _)| n.clone()).collect(),
        node: vec![None; n],
        depth: vec![0.0; n],
        point: vec![[0.0; 3]; n],
    };
    for (ni, (name, tris)) in nodes.iter().enumerate() {
        if skip(name) {
            continue;
        }
        for t in tris {
            let c = t.map(|p| apply4(&vp, p));
            if c.iter().any(|c| c[3] <= f64::from(cam.near) * 0.5) {
                continue;
            }
            let s: [[f64; 3]; 3] = c.map(|c| {
                [
                    (c[0] / c[3] * 0.5 + 0.5) * f64::from(w),
                    (0.5 - c[1] / c[3] * 0.5) * f64::from(h),
                    1.0 / c[3],
                ]
            });
            let area = (s[1][0] - s[0][0]) * (s[2][1] - s[0][1])
                - (s[2][0] - s[0][0]) * (s[1][1] - s[0][1]);
            if area.abs() < 1e-12 {
                continue;
            }
            let fx =
                |f: fn(f64, f64) -> f64, init: f64, k: usize| s.iter().map(|p| p[k]).fold(init, f);
            let x0 = fx(f64::min, f64::INFINITY, 0).floor().max(0.0) as i64;
            let x1 = fx(f64::max, f64::NEG_INFINITY, 0).ceil().min(f64::from(w)) as i64;
            let y0 = fx(f64::min, f64::INFINITY, 1).floor().max(0.0) as i64;
            let y1 = fx(f64::max, f64::NEG_INFINITY, 1).ceil().min(f64::from(h)) as i64;
            for y in y0..y1 {
                for x in x0..x1 {
                    let (px, py) = (x as f64 + 0.5, y as f64 + 0.5);
                    let e = |a: [f64; 3], b: [f64; 3]| {
                        (b[0] - a[0]) * (py - a[1]) - (px - a[0]) * (b[1] - a[1])
                    };
                    let b0 = e(s[1], s[2]) / area;
                    let b1 = e(s[2], s[0]) / area;
                    let b2 = e(s[0], s[1]) / area;
                    if b0 < 0.0 || b1 < 0.0 || b2 < 0.0 {
                        continue;
                    }
                    let iw = b0 * s[0][2] + b1 * s[1][2] + b2 * s[2][2];
                    let k = (y as u32 * w + x as u32) as usize;
                    if iw > r.depth[k] {
                        r.depth[k] = iw;
                        r.node[k] = Some(ni as u32);
                        let (q0, q1, q2) =
                            (b0 * s[0][2] / iw, b1 * s[1][2] / iw, b2 * s[2][2] / iw);
                        r.point[k] =
                            std::array::from_fn(|a| q0 * t[0][a] + q1 * t[1][a] + q2 * t[2][a]);
                    }
                }
            }
        }
    }
    r
}

impl Raster {
    /// Pixels whose nearest node is `name`.
    pub fn region_of(&self, name: &str) -> Region {
        let mut out = Region::empty(self.w, self.h);
        let Some(idx) = self.names.iter().position(|n| n == name) else {
            return out;
        };
        for (k, n) in self.node.iter().enumerate() {
            if *n == Some(idx as u32) {
                out.mask[k] = true;
            }
        }
        out
    }

    /// Pixels where any cabinet node is drawn.
    pub fn any(&self) -> Region {
        Region {
            w: self.w,
            h: self.h,
            mask: self.node.iter().map(Option::is_some).collect(),
        }
    }
}

/// The visible pixels of node `name` through `cam` at `W × H`: the node's
/// own raster where its depth is at least the nearest depth of every other
/// node (the playfield glass left out) less a relative 1e-5 (a coplanar
/// neighbour does not hide it). Also returns the node's raster alone
/// (every pixel its triangles cover, occluded or not) and the full raster.
pub fn visible_node(
    nodes: &[(String, Vec<[V3; 3]>)],
    cam: &PbrCamera,
    name: &str,
) -> (Region, Region, Raster) {
    let own = rasterise(nodes, cam, W, H, &|n| n != name);
    let others = rasterise(nodes, cam, W, H, &|n| n == name || n == GLASS_NODE);
    let mut vis = Region::empty(W, H);
    let mut all = Region::empty(W, H);
    for k in 0..(W * H) as usize {
        if own.node[k].is_some() {
            all.mask[k] = true;
            if own.depth[k] >= others.depth[k] * (1.0 - 1e-5) {
                vis.mask[k] = true;
            }
        }
    }
    (vis, all, own)
}

/// Every cabinet node (glass left out) through `cam`.
pub fn full_raster(nodes: &[(String, Vec<[V3; 3]>)], cam: &PbrCamera) -> Raster {
    rasterise(nodes, cam, W, H, &|n| n == GLASS_NODE)
}
