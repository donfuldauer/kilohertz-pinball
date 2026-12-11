//! KP-019 / #99 Independent Tester GPU spec tests: the room frame, the
//! `TableRenderer::set_camera` setter, the room (floor, back wall, lights)
//! and the debug overlay's projection (REQ-VIEW-001, REQ-VIEW-004,
//! docs/SPEC.md §7.1).
//!
//! Room frame: x to the player's right, y toward the back wall, z up, floor
//! at z = 0. `room_from_table()` rotates the table frame about +x by the
//! playfield pitch and translates it. `camera()` is the current camera in the
//! table frame; `room_camera()` is the room-frame camera as set.
//!
//! Image checks are analytic (D30): projected positions, region means,
//! luminance and frame differences; no golden image. Every image asserted on
//! is saved as a PNG under `target/99/images/spec/` for the verifier.
//!
//! A required GPU target: without an adapter every test FAILS (never skips);
//! `PIN_REQUIRE_GPU=1` makes `context_for_tests` itself fail.
#![cfg(feature = "gpu-tests")]
#![allow(clippy::needless_range_loop)]

mod support;

use pin_app::orchestrator::{
    TableRenderOptions, TableRenderer, TableVisuals, load_checked, table_camera, validate_table,
};
use pin_core::snapshot::{BallState, FrameStateSnapshot};
use pin_render::debug::Camera as OrthoCamera;
use pin_render::displays::RgbaImage;
use pin_render::gpu::{GpuContext, context_for_tests, wgpu};
use pin_render::pbr::math::{IDENTITY, PbrCamera};
use pin_render::pbr::model_view_proj;
use pin_sim::SimConfig;
use std::path::PathBuf;
use std::sync::OnceLock;
use support::{greybox_bundle, on_big_stack};

type Mat4 = [[f32; 4]; 4];

/// The grey box's playfield pitch (degrees, its `meta.pitch_deg`) and the
/// fallback for an out-of-range or non-finite pitch.
const DEFAULT_PITCH_DEG: f32 = 6.5;
/// Table-frame ball centre height (radius 13.5 mm resting on the playfield).
const BALL_Z: f32 = 0.0135;

fn gpu() -> &'static GpuContext {
    // One context per test binary (lavapipe and many devices).
    static GPU: OnceLock<Option<GpuContext>> = OnceLock::new();
    GPU.get_or_init(|| context_for_tests("spec_kp019_room_frame"))
        .as_ref()
        .expect(
            "spec_kp019_room_frame needs a GPU adapter (PIN_REQUIRE_GPU=1 and a working \
             Vulkan/Metal/DX12 adapter, e.g. lavapipe); it never skips",
        )
}

/// The grey-box visuals and its load-time snapshot, loaded once.
fn table() -> (TableVisuals, FrameStateSnapshot) {
    static T: OnceLock<(TableVisuals, FrameStateSnapshot)> = OnceLock::new();
    T.get_or_init(|| {
        let dir = greybox_bundle().to_path_buf();
        on_big_stack(move || {
            let checked = validate_table(&dir).unwrap_or_else(|e| panic!("validate_table: {e}"));
            let sim = load_checked(&checked, SimConfig::default())
                .unwrap_or_else(|e| panic!("load_checked: {e}"));
            (TableVisuals::of(&checked), *sim.snapshot())
        })
    })
    .clone()
}

fn renderer(ctx: &GpuContext, v: &TableVisuals, size: (u32, u32), overlay: bool) -> TableRenderer {
    TableRenderer::new(
        ctx,
        wgpu::TextureFormat::Rgba8Unorm,
        size,
        v,
        TableRenderOptions {
            debug_overlay: overlay,
            ..TableRenderOptions::default()
        },
    )
    .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"))
}

/// The visuals with no geometry, meshes or cabinet meshes (a cheap renderer for
/// frame-only checks; `room_from_table` needs only the pitch and the plan).
fn bare(v: &TableVisuals) -> TableVisuals {
    let mut b = v.clone();
    b.meshes.clear();
    b.cabinet_meshes.clear();
    b.flippers.clear();
    b.debug_lines.clear();
    b.displays = None;
    b
}

// ---------------------------------------------------------------- maths (f64)

/// `m · [p, 1]` in f64 (column-major `m[col][row]`).
fn apply(m: &Mat4, p: [f64; 3]) -> [f64; 4] {
    let mut o = [0.0f64; 4];
    for r in 0..4 {
        o[r] = f64::from(m[0][r]) * p[0]
            + f64::from(m[1][r]) * p[1]
            + f64::from(m[2][r]) * p[2]
            + f64::from(m[3][r]);
    }
    o
}

/// The affine point `m · [p, 1]` (w is checked to be 1).
fn point(m: &Mat4, p: [f64; 3]) -> [f64; 3] {
    let o = apply(m, p);
    assert!((o[3] - 1.0).abs() < 1e-6, "not affine: w = {}", o[3]);
    [o[0], o[1], o[2]]
}

/// The linear part `R · d` (directions).
fn dir(m: &Mat4, d: [f64; 3]) -> [f64; 3] {
    let mut o = [0.0f64; 3];
    for r in 0..3 {
        o[r] = f64::from(m[0][r]) * d[0] + f64::from(m[1][r]) * d[1] + f64::from(m[2][r]) * d[2];
    }
    o
}

/// Normalised device coordinates of `p` under a view-projection matrix.
fn ndc(vp: &Mat4, p: [f64; 3]) -> [f64; 3] {
    let c = apply(vp, p);
    assert!(c[3] > 0.0, "point behind the camera: clip w = {}", c[3]);
    [c[0] / c[3], c[1] / c[3], c[2] / c[3]]
}

/// Pixel position (x right, y down from the top row) of an NDC point.
fn ndc_px(n: [f64; 3], w: u32, h: u32) -> [f64; 2] {
    [
        (n[0] * 0.5 + 0.5) * f64::from(w),
        (0.5 - n[1] * 0.5) * f64::from(h),
    ]
}

/// Pixel position of a table-frame point as the renderer's current camera
/// (`camera()`, table frame) projects it.
fn project(r: &TableRenderer, p: [f32; 3]) -> [f64; 2] {
    let m = model_view_proj(r.camera(), &IDENTITY);
    let (w, h) = r.size();
    ndc_px(ndc(&m, p.map(f64::from)), w, h)
}

fn f3(p: [f64; 3]) -> [f32; 3] {
    p.map(|v| v as f32)
}

fn plan(v: &TableVisuals) -> ([f32; 2], [f32; 2]) {
    (
        [v.bounds.0[0], v.bounds.0[1]],
        [v.bounds.1[0], v.bounds.1[1]],
    )
}

fn centre(v: &TableVisuals) -> [f32; 3] {
    let (lo, hi) = plan(v);
    [0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1]), 0.0]
}

/// A room-frame camera from `eye` at `target` (z up).
fn room_cam(eye: [f32; 3], target: [f32; 3], fov_deg: f32, size: (u32, u32)) -> PbrCamera {
    PbrCamera::look_at(
        eye,
        target,
        [0.0, 0.0, 1.0],
        fov_deg.to_radians(),
        size.0 as f32 / size.1 as f32,
        0.05,
        30.0,
    )
}

/// The player's-side view used by several tests: from in front of and
/// above the front edge, aimed at the table centre (room frame).
fn player_cam(r: &TableRenderer, v: &TableVisuals, size: (u32, u32)) -> PbrCamera {
    let m = r.room_from_table();
    let tc = point(&m, centre(v).map(f64::from));
    let (lo, _) = plan(v);
    let front = point(&m, [f64::from(centre(v)[0]), f64::from(lo[1]), 0.0]);
    let eye = [tc[0], front[1] - 0.7, front[2] + 0.75];
    room_cam(f3(eye), f3(tc), 40.0, size)
}

// ---------------------------------------------------------------- images

#[derive(Clone, Copy)]
struct Rect {
    x: u32,
    y: u32,
    w: u32,
    h: u32,
}

fn rect(x: i64, y: i64, w: u32, h: u32, img: &RgbaImage) -> Rect {
    let x = x.clamp(0, i64::from(img.width - w)) as u32;
    let y = y.clamp(0, i64::from(img.height - h)) as u32;
    Rect { x, y, w, h }
}

fn px_luma(p: [u8; 4]) -> f32 {
    0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2])
}

fn mean_luma(img: &RgbaImage, r: Rect) -> f32 {
    let mut acc = 0.0f64;
    for y in r.y..r.y + r.h {
        for x in r.x..r.x + r.w {
            acc += f64::from(px_luma(img.pixel(x, y)));
        }
    }
    (acc / f64::from(r.w * r.h)) as f32
}

fn luma_stddev(img: &RgbaImage, r: Rect) -> f32 {
    let m = mean_luma(img, r);
    let mut acc = 0.0f64;
    for y in r.y..r.y + r.h {
        for x in r.x..r.x + r.w {
            let d = px_luma(img.pixel(x, y)) - m;
            acc += f64::from(d * d);
        }
    }
    (acc / f64::from(r.w * r.h)).sqrt() as f32
}

/// Mean absolute per-channel (RGB) difference over a rectangle.
fn diff(a: &RgbaImage, b: &RgbaImage, r: Rect) -> f32 {
    let mut acc = 0.0f64;
    for y in r.y..r.y + r.h {
        for x in r.x..r.x + r.w {
            let (p, q) = (a.pixel(x, y), b.pixel(x, y));
            for k in 0..3 {
                acc += f64::from(p[k].abs_diff(q[k]));
            }
        }
    }
    (acc / f64::from(3 * r.w * r.h)) as f32
}

fn full(img: &RgbaImage) -> Rect {
    Rect {
        x: 0,
        y: 0,
        w: img.width,
        h: img.height,
    }
}

/// Saves an image for the verifier under `target/99/images/spec/`.
fn save(img: &RgbaImage, name: &str) {
    // `<target dir>/images/spec` (CARGO_TARGET_TMPDIR is `<target dir>/tmp`).
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("../images/spec");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("kp019_{name}.png"));
    image::RgbaImage::from_raw(img.width, img.height, img.pixels.clone())
        .expect("RGBA8 buffer")
        .save(&path)
        .unwrap_or_else(|e| panic!("save {}: {e}", path.display()));
}

/// [`table_px_box`] grown to the drawn cabinet (#114 KP-033): the machine's
/// pixels (table and cabinet) are not room pixels. With no cabinet it is
/// [`table_px_box`].
fn machine_px_box(r: &TableRenderer, v: &TableVisuals, margin: f64) -> Option<[i64; 4]> {
    let table = table_px_box(r, v, margin);
    let Some(m) = v.room_from_cabinet() else {
        return table;
    };
    let vp = r.room_camera().view_proj();
    let (w, h) = r.size();
    let mut b = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let (mut behind, mut front) = (0u64, 0u64);
    for mesh in &v.cabinet_meshes {
        for &q in &mesh.positions {
            let q = q.map(f64::from);
            let local = point(&mesh.model, q);
            let room = point(&m, local);
            let c = apply(&vp, room);
            if c[3] <= 1e-6 {
                behind += 1;
                continue;
            }
            front += 1;
            let p = ndc_px([c[0] / c[3], c[1] / c[3], c[2] / c[3]], w, h);
            b[0] = b[0].min(p[0]);
            b[1] = b[1].min(p[1]);
            b[2] = b[2].max(p[0]);
            b[3] = b[3].max(p[1]);
        }
    }
    if front == 0 {
        // The whole cabinet is behind the camera.
        return table;
    }
    if behind > 0 {
        // The camera is inside the cabinet's extent: all of it is machine.
        return Some([0, 0, i64::from(w) - 1, i64::from(h) - 1]);
    }
    if let Some(t) = table {
        b[0] = b[0].min(t[0] as f64);
        b[1] = b[1].min(t[1] as f64);
        b[2] = b[2].max(t[2] as f64);
        b[3] = b[3].max(t[3] as f64);
    }
    let x0 = (b[0] - margin).floor().max(0.0) as i64;
    let y0 = (b[1] - margin).floor().max(0.0) as i64;
    let x1 = (b[2] + margin).ceil().min(f64::from(w) - 1.0) as i64;
    let y1 = (b[3] + margin).ceil().min(f64::from(h) - 1.0) as i64;
    (x0 <= x1 && y0 <= y1).then_some([x0, y0, x1, y1])
}

/// The pixel bounding box (inclusive, grown by `margin`) of the table's
/// table-frame bounds box as the renderer's camera projects it, clamped to
/// the image; `None` when the box is entirely outside the image.
fn table_px_box(r: &TableRenderer, v: &TableVisuals, margin: f64) -> Option<[i64; 4]> {
    let (lo, hi) = v.bounds;
    let m = model_view_proj(r.camera(), &IDENTITY);
    let (w, h) = r.size();
    let mut b = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let mut behind = 0;
    for i in 0..8 {
        let p = [
            f64::from(if i & 1 == 0 { lo[0] } else { hi[0] }),
            f64::from(if i & 2 == 0 { lo[1] } else { hi[1] }),
            f64::from(if i & 4 == 0 { lo[2] } else { hi[2] }),
        ];
        let c = apply(&m, p);
        if c[3] <= 1e-6 {
            behind += 1;
            continue;
        }
        let q = ndc_px([c[0] / c[3], c[1] / c[3], c[2] / c[3]], w, h);
        b[0] = b[0].min(q[0]);
        b[1] = b[1].min(q[1]);
        b[2] = b[2].max(q[0]);
        b[3] = b[3].max(q[1]);
    }
    if behind == 8 {
        // The whole table is behind the camera.
        return None;
    }
    if behind > 0 {
        // The camera is among the corners: treat the whole image as table.
        return Some([0, 0, i64::from(w) - 1, i64::from(h) - 1]);
    }
    let x0 = (b[0] - margin).floor().max(0.0) as i64;
    let y0 = (b[1] - margin).floor().max(0.0) as i64;
    let x1 = (b[2] + margin).ceil().min(f64::from(w) - 1.0) as i64;
    let y1 = (b[3] + margin).ceil().min(f64::from(h) - 1.0) as i64;
    (x0 <= x1 && y0 <= y1).then_some([x0, y0, x1, y1])
}

/// Asserts every pixel in rows `rows` that is outside `skip` (inclusive
/// pixel box) has 8-bit luma of at least 8 and is never pure black.
fn assert_no_void(img: &RgbaImage, rows: std::ops::Range<u32>, skip: Option<[i64; 4]>, what: &str) {
    let mut checked = 0u64;
    for y in rows {
        for x in 0..img.width {
            if let Some([x0, y0, x1, y1]) = skip
                && (x0..=x1).contains(&i64::from(x))
                && (y0..=y1).contains(&i64::from(y))
            {
                continue;
            }
            let p = img.pixel(x, y);
            let l = px_luma(p);
            assert!(
                l >= 8.0 && p[..3] != [0, 0, 0],
                "{what}: room pixel ({x}, {y}) = {p:?} (luma {l:.2}) is a black void"
            );
            checked += 1;
        }
    }
    assert!(checked > 0, "{what}: no room pixel checked");
}

// ---------------------------------------------------------------- frame tests

/// Checks the room frame relations for one pitch on `r` (whose visuals had
/// bounds `bounds`).
fn check_room_frame(r: &TableRenderer, bounds: ([f32; 3], [f32; 3]), pitch_deg: f64, tag: &str) {
    let m = r.room_from_table();
    for row in 0..4 {
        for col in 0..4 {
            assert!(m[col][row].is_finite(), "{tag}: m[{col}][{row}] not finite");
        }
    }
    // Bottom row of an affine map.
    for (col, want) in [(0, 0.0), (1, 0.0), (2, 0.0), (3, 1.0)] {
        assert!(
            (f64::from(m[col][3]) - want).abs() < 1e-6,
            "{tag}: m[{col}][3] = {}",
            m[col][3]
        );
    }
    // Rigid: R^T R = I, det R = +1.
    let col = |c: usize| [0, 1, 2].map(|k| f64::from(m[c][k]));
    for i in 0..3 {
        for j in 0..3 {
            let d: f64 = (0..3).map(|k| col(i)[k] * col(j)[k]).sum();
            let want = if i == j { 1.0 } else { 0.0 };
            assert!((d - want).abs() < 1e-6, "{tag}: R^T R [{i}][{j}] = {d}");
        }
    }
    let (a, b, c) = (col(0), col(1), col(2));
    let det = a[0] * (b[1] * c[2] - b[2] * c[1]) - b[0] * (a[1] * c[2] - a[2] * c[1])
        + c[0] * (a[1] * b[2] - a[2] * b[1]);
    assert!((det - 1.0).abs() < 1e-6, "{tag}: det R = {det}");

    // Rotation about +x by the pitch.
    let p = pitch_deg.to_radians();
    let (s, co) = (p.sin(), p.cos());
    let close = |got: [f64; 3], want: [f64; 3], what: &str| {
        for k in 0..3 {
            assert!(
                (got[k] - want[k]).abs() < 1e-6,
                "{tag}: {what} = {got:?}, want {want:?}"
            );
        }
    };
    close(dir(&m, [1.0, 0.0, 0.0]), [1.0, 0.0, 0.0], "R x");
    close(dir(&m, [0.0, 1.0, 0.0]), [0.0, co, s], "R y");
    close(dir(&m, [0.0, 0.0, 1.0]), [0.0, -s, co], "R z");
    // Table-frame gravity is straight down in the room.
    close(dir(&m, [0.0, -s, -co]), [0.0, 0.0, -1.0], "R gravity");

    // Front and back edge centres.
    let (lo, hi) = bounds;
    let cx = 0.5 * (f64::from(lo[0]) + f64::from(hi[0]));
    let (y0, y1) = (f64::from(lo[1]), f64::from(hi[1]));
    let l = y1 - y0;
    let f = point(&m, [cx, y0, 0.0]);
    let bk = point(&m, [cx, y1, 0.0]);
    assert!(
        ((bk[2] - f[2]) - l * s).abs() < 1e-5,
        "{tag}: back - front height {} m, want L sin p = {} m",
        bk[2] - f[2],
        l * s
    );
    assert!(
        ((bk[1] - f[1]) - l * co).abs() < 1e-5,
        "{tag}: back - front depth {} m, want L cos p = {} m",
        bk[1] - f[1],
        l * co
    );
    assert!((bk[0] - f[0]).abs() < 1e-6, "{tag}: edges not aligned in x");
    if pitch_deg > 0.0 {
        assert!(bk[2] > f[2], "{tag}: the back edge must be higher");
    }
}

#[test]
fn req_view_001_room_frame_pitches_the_back_edge_up() {
    let ctx = gpu();
    let (v, _) = table();
    assert_eq!(v.pitch_deg, DEFAULT_PITCH_DEG);
    let b = bare(&v);
    // The loaded pitch (6.5) as is.
    let r = renderer(ctx, &b, (64, 64), false);
    check_room_frame(&r, b.bounds, 6.5, "greybox 6.5");
    for pitch in [0.0f32, 3.0, 10.0, 20.0, -5.0, 45.0, -45.0] {
        let mut vp = b.clone();
        vp.pitch_deg = pitch;
        let r = renderer(ctx, &vp, (64, 64), false);
        check_room_frame(&r, vp.bounds, f64::from(pitch), &format!("pitch {pitch}"));
        if pitch == 0.0 {
            // A pure translation.
            let m = r.room_from_table();
            for c in 0..3 {
                for k in 0..3 {
                    let want = if c == k { 1.0 } else { 0.0 };
                    assert_eq!(m[c][k], want, "pitch 0: m[{c}][{k}]");
                }
            }
        }
    }
}

/// A small deterministic generator (PCG-XSH-RR 32) for the sweep.
struct Pcg(u64);
impl Pcg {
    fn next(&mut self) -> u32 {
        let old = self.0;
        self.0 = old
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        let xs = (((old >> 18) ^ old) >> 27) as u32;
        xs.rotate_right((old >> 59) as u32)
    }
    fn unit(&mut self) -> f64 {
        f64::from(self.next()) / f64::from(u32::MAX)
    }
    fn range(&mut self, lo: f64, hi: f64) -> f64 {
        lo + (hi - lo) * self.unit()
    }
}

#[test]
fn req_view_001_room_frame_property_sweep() {
    let ctx = gpu();
    let (v, _) = table();
    let b = bare(&v);
    let mut rng = Pcg(0x4b50_3031_395f_726d);
    for i in 0..220 {
        let mut vp = b.clone();
        // Pitch in -45..=45 (the ends included at least once).
        let pitch = match i {
            0 => -45.0,
            1 => 45.0,
            _ => rng.range(-45.0, 45.0) as f32,
        };
        vp.pitch_deg = pitch;
        let x0 = rng.range(-0.6, 0.6) as f32;
        let y0 = rng.range(-0.4, 0.6) as f32;
        let w = rng.range(0.3, 1.0) as f32;
        let l = rng.range(0.5, 1.8) as f32;
        let zt = rng.range(0.02, 0.4) as f32;
        vp.bounds = ([x0, y0, -0.05], [x0 + w, y0 + l, zt]);
        let r = renderer(ctx, &vp, (16, 16), false);
        check_room_frame(
            &r,
            vp.bounds,
            f64::from(pitch),
            &format!("case {i}: pitch {pitch}, bounds {:?}", vp.bounds),
        );
    }
}

#[test]
fn req_view_001_out_of_range_pitch_falls_back_to_6_5_degrees() {
    let ctx = gpu();
    let (v, _) = table();
    let mut want_v = bare(&v);
    want_v.pitch_deg = DEFAULT_PITCH_DEG;
    let want = renderer(ctx, &want_v, (32, 32), false).room_from_table();
    check_room_frame(
        &renderer(ctx, &want_v, (32, 32), false),
        want_v.bounds,
        6.5,
        "6.5",
    );
    for bad in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        90.0,
        -90.0,
        45.5,
        -46.0,
        1.0e30,
    ] {
        let mut vb = want_v.clone();
        vb.pitch_deg = bad;
        let got = renderer(ctx, &vb, (32, 32), false).room_from_table();
        for c in 0..4 {
            for k in 0..4 {
                assert!(
                    (got[c][k] - want[c][k]).abs() <= 1e-7,
                    "pitch {bad}: m[{c}][{k}] = {}, the 6.5 degree frame has {}",
                    got[c][k],
                    want[c][k]
                );
            }
        }
    }
}

/// Asserts `camera()` (table frame) projects table points exactly as
/// `cam` (room frame) projects their room images.
fn assert_camera_relation(r: &TableRenderer, v: &TableVisuals, cam: &PbrCamera, tag: &str) {
    let m = r.room_from_table();
    let table_vp = r.camera().view_proj();
    let room_vp = cam.view_proj();
    let mvp = model_view_proj(r.camera(), &IDENTITY);
    let (lo, hi) = plan(v);
    let c = centre(v);
    let pts = [
        [lo[0], lo[1], 0.0],
        [hi[0], lo[1], 0.0],
        [lo[0], hi[1], 0.0],
        [hi[0], hi[1], 0.0],
        [c[0], c[1], 0.05],
    ];
    for p in pts {
        let p64 = p.map(f64::from);
        let a = ndc(&table_vp, p64);
        let a2 = ndc(&mvp, p64);
        let b = ndc(&room_vp, point(&m, p64));
        for k in 0..3 {
            assert!(
                (a[k] - b[k]).abs() < 1e-4,
                "{tag}: table point {p:?}: camera() NDC {a:?}, room camera NDC {b:?}"
            );
            assert!(
                (a2[k] - b[k]).abs() < 1e-4,
                "{tag}: model_view_proj(camera()) NDC {a2:?} vs {b:?}"
            );
        }
    }
}

#[test]
fn req_view_001_set_camera_round_trip() {
    let ctx = gpu();
    let (v, _) = table();
    let size = (400, 300);
    let mut r = renderer(ctx, &v, size, false);
    let m = r.room_from_table();
    let tc = f3(point(&m, centre(&v).map(f64::from)));
    let cams = [
        player_cam(&r, &v, size),
        room_cam([0.0, -1.2, 1.6], tc, 40.0, size),
        room_cam([tc[0] + 0.8, tc[1] - 0.9, tc[2] + 1.1], tc, 55.0, size),
        PbrCamera::look_at(
            [tc[0], tc[1], tc[2] + 2.0],
            tc,
            [0.0, 1.0, 0.0],
            60.0f32.to_radians(),
            4.0 / 3.0,
            0.1,
            12.0,
        ),
    ];
    for (i, cam) in cams.iter().enumerate() {
        r.set_camera(*cam);
        assert_eq!(
            r.room_camera(),
            cam,
            "camera {i}: room_camera() is C as set"
        );
        assert_eq!(r.room_camera().eye, cam.eye);
        assert_eq!(r.room_camera().view, cam.view);
        assert_eq!(r.room_camera().proj, cam.proj);
        assert_eq!(r.room_camera().fov_y, cam.fov_y);
        assert_eq!(r.room_camera().aspect, cam.aspect);
        assert_eq!(r.room_camera().near, cam.near);
        assert_eq!(r.room_camera().far, cam.far);
        assert_camera_relation(&r, &v, cam, &format!("camera {i}"));
    }
}

fn assert_cam_close(got: &PbrCamera, want: &PbrCamera, tag: &str) {
    for c in 0..4 {
        for k in 0..4 {
            assert!(
                (got.view[c][k] - want.view[c][k]).abs() <= 1e-5,
                "{tag}: view[{c}][{k}] = {}, table_camera has {}",
                got.view[c][k],
                want.view[c][k]
            );
            assert!(
                (got.proj[c][k] - want.proj[c][k]).abs() <= 1e-5,
                "{tag}: proj[{c}][{k}] = {}, table_camera has {}",
                got.proj[c][k],
                want.proj[c][k]
            );
        }
    }
    for k in 0..3 {
        assert!(
            (got.eye[k] - want.eye[k]).abs() <= 1e-5,
            "{tag}: eye {:?}, table_camera has {:?}",
            got.eye,
            want.eye
        );
    }
}

#[test]
fn req_view_001_default_camera_is_the_top_down_table_camera() {
    let ctx = gpu();
    let (v, _) = table();
    let (lo, hi) = plan(&v);
    let sizes = [(200u32, 400u32), (400, 300), (640, 480), (123, 457), (1, 1)];
    for &(w, h) in &sizes {
        let r = renderer(ctx, &v, (w, h), false);
        assert_eq!(r.size(), (w, h));
        let want = table_camera(lo, hi, w as f32 / h as f32);
        assert_cam_close(r.camera(), &want, &format!("new {w}x{h}"));
    }
    // Resizing keeps following the window aspect.
    let mut r = renderer(ctx, &v, sizes[0], false);
    for &(w, h) in sizes.iter().cycle().skip(1).take(8) {
        r.resize(w, h).expect("resize");
        assert_eq!(r.size(), (w, h));
        let want = table_camera(lo, hi, w as f32 / h as f32);
        assert_cam_close(r.camera(), &want, &format!("resize {w}x{h}"));
    }
    // A camera set with set_camera is kept as set across a resize.
    let c = player_cam(&r, &v, (400, 300));
    r.set_camera(c);
    for &(w, h) in &[(200u32, 400u32), (640, 480), (400, 300)] {
        r.resize(w, h).expect("resize");
        assert_eq!(
            r.room_camera(),
            &c,
            "resize {w}x{h} replaced the set camera"
        );
        assert_camera_relation(&r, &v, &c, &format!("set + resize {w}x{h}"));
    }
}

// ---------------------------------------------------------------- render tests

#[test]
fn req_view_001_top_down_render_is_unchanged() {
    let ctx = gpu();
    let (v, snap) = table();
    let (w, h) = (200u32, 400u32);
    let mut r = renderer(ctx, &v, (w, h), false);
    let without = r.render_to_image(ctx, &[], &snap).unwrap();
    save(&without, "top_down");
    let pf = Rect {
        x: 40,
        y: 120,
        w: 120,
        h: 160,
    };
    let m = mean_luma(&without, pf);
    assert!(m > 20.0, "top-down playfield too dark: luma {m}");
    let sd = luma_stddev(&without, pf);
    assert!(sd > 1.0, "top-down playfield flat: std dev {sd}");

    let c = centre(&v);
    let mut s = snap;
    s.push_ball(BallState {
        position_m: [c[0], c[1], BALL_Z],
        ..BallState::default()
    });
    let with = r.render_to_image(ctx, &[], &s).unwrap();
    save(&with, "top_down_ball");
    let mid = rect(i64::from(w / 2) - 3, i64::from(h / 2) - 3, 6, 6, &with);
    let d = diff(&with, &without, mid);
    assert!(
        d > 5.0,
        "top-down: ball not visible at the image centre ({d})"
    );
    let corner = Rect {
        x: 150,
        y: 20,
        w: 30,
        h: 30,
    };
    let d = diff(&with, &without, corner);
    assert!(d < 1.0, "top-down: the ball changed a far corner ({d})");
}

#[test]
fn req_view_001_pitched_view_from_the_player_side() {
    let ctx = gpu();
    let (v, snap) = table();
    let size = (400u32, 300u32);
    let mut r = renderer(ctx, &v, size, false);
    let cam = player_cam(&r, &v, size);
    r.set_camera(cam);
    let without = r.render_to_image(ctx, &[], &snap).unwrap();
    save(&without, "pitched");
    let c = centre(&v);
    let ball = [c[0], c[1], BALL_Z];
    let mut s = snap;
    s.push_ball(BallState {
        position_m: ball,
        ..BallState::default()
    });
    let with = r.render_to_image(ctx, &[], &s).unwrap();
    save(&with, "pitched_ball");

    let bp = project(&r, ball);
    assert!(
        bp[0] > 3.0
            && bp[0] < f64::from(size.0) - 3.0
            && bp[1] > 3.0
            && bp[1] < f64::from(size.1) - 3.0,
        "ball projects outside the image: {bp:?}"
    );
    let patch = rect(bp[0] as i64 - 3, bp[1] as i64 - 3, 6, 6, &with);
    let d = diff(&with, &without, patch);
    assert!(
        d > 5.0,
        "ball not visible at its projected position {bp:?} ({d})"
    );
    // Far from the ball nothing changes.
    let far = rect(5, 5, 30, 30, &with);
    assert!(
        diff(&with, &without, far) < 1.0,
        "the ball changed a far corner"
    );

    let (lo, hi) = plan(&v);
    let front = project(&r, [c[0], lo[1], 0.0]);
    let back = project(&r, [c[0], hi[1], 0.0]);
    assert!(
        back[1] < front[1],
        "back edge centre {back:?} must be above the front edge centre {front:?}"
    );
    // Perspective foreshortening: the near (front) edge is wider on screen.
    let fl = project(&r, [lo[0], lo[1], 0.0]);
    let fr = project(&r, [hi[0], lo[1], 0.0]);
    let bl = project(&r, [lo[0], hi[1], 0.0]);
    let br = project(&r, [hi[0], hi[1], 0.0]);
    let len = |a: [f64; 2], b: [f64; 2]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2)).sqrt();
    assert!(
        len(fl, fr) > len(bl, br) + 1.0,
        "front edge {:.1} px must be wider than the back edge {:.1} px",
        len(fl, fr),
        len(bl, br)
    );
    // The playfield is drawn where the camera says: its centre is lit.
    let pc = project(&r, c);
    let pfc = rect(pc[0] as i64 - 10, pc[1] as i64 - 10, 20, 20, &without);
    assert!(mean_luma(&without, pfc) > 20.0, "playfield centre dark");
}

#[test]
fn req_view_004_no_camera_shows_a_black_void() {
    let ctx = gpu();
    let (v, snap) = table();
    let size = (320u32, 240u32);
    let mut r = renderer(ctx, &v, size, false);
    let tx = point(&r.room_from_table(), centre(&v).map(f64::from))[0] as f32;

    // 1: from behind the player, looking at the back wall above the table.
    r.set_camera(room_cam([tx, -2.5, 1.7], [tx, 3.0, 2.0], 50.0, size));
    let a = r.render_to_image(ctx, &[], &snap).unwrap();
    save(&a, "room_wall");
    assert_no_void(
        &a,
        0..size.1,
        machine_px_box(&r, &v, 4.0),
        "toward the wall",
    );
    let top = Rect {
        x: 0,
        y: 0,
        w: size.0,
        h: size.1 / 4,
    };
    let m = mean_luma(&a, top);
    assert!(m > 12.0, "top quarter (wall) too dark: mean luma {m}");

    // 2: looking straight down from 6 m with a wide lens.
    let mut down = PbrCamera::look_at(
        [tx, 0.0, 6.0],
        [tx, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        70.0f32.to_radians(),
        size.0 as f32 / size.1 as f32,
        0.05,
        30.0,
    );
    r.set_camera(down);
    let b = r.render_to_image(ctx, &[], &snap).unwrap();
    save(&b, "room_down");
    assert_no_void(&b, 0..size.1, machine_px_box(&r, &v, 4.0), "straight down");

    // 3: turned away from the table toward the open front (no table seen).
    r.set_camera(room_cam([tx, -1.0, 1.5], [tx, -6.0, 0.5], 50.0, size));
    assert!(
        table_px_box(&r, &v, 0.0).is_none(),
        "camera 3 must not see the table"
    );
    let c = r.render_to_image(ctx, &[], &snap).unwrap();
    save(&c, "room_front");
    assert_no_void(&c, 0..size.1, None, "toward the open front");

    // 4: a camera that sees the table: the room around it in the upper
    // third is not black either.
    down = player_cam(&r, &v, size);
    r.set_camera(down);
    let d = r.render_to_image(ctx, &[], &snap).unwrap();
    save(&d, "room_player");
    assert!(
        table_px_box(&r, &v, 0.0).is_some(),
        "camera 4 sees the table"
    );
    assert_no_void(
        &d,
        0..size.1 / 3,
        machine_px_box(&r, &v, 4.0),
        "player view, upper third",
    );
}

#[test]
fn req_view_004_the_room_has_a_back_wall() {
    let ctx = gpu();
    let (v, snap) = table();
    let size = (320u32, 240u32);
    let mut r = renderer(ctx, &v, size, false);
    let tx = point(&r.room_from_table(), centre(&v).map(f64::from))[0] as f32;
    let eye = [tx, -1.5, 1.2];

    r.set_camera(room_cam(eye, [tx, 3.0, 1.2], 60.0, size));
    let toward = r.render_to_image(ctx, &[], &snap).unwrap();
    save(&toward, "wall_toward");
    let skip = machine_px_box(&r, &v, 4.0);
    assert_no_void(&toward, 0..size.1, skip, "toward the back wall");

    r.set_camera(room_cam(eye, [tx, -6.0, 1.2], 60.0, size));
    let away = r.render_to_image(ctx, &[], &snap).unwrap();
    save(&away, "wall_away");
    assert_no_void(
        &away,
        0..size.1,
        machine_px_box(&r, &v, 4.0),
        "away from the wall",
    );

    // Structure in the top half of the wall view: a horizon or wall edge
    // gives luma variation along a column.
    let best = (1..8)
        .map(|i| {
            let col = Rect {
                x: size.0 * i / 8,
                y: 0,
                w: 1,
                h: size.1 / 2,
            };
            luma_stddev(&toward, col)
        })
        .fold(0.0f32, f32::max);
    assert!(
        best > 1.0,
        "wall view top half has no structure (column std dev {best})"
    );

    let all = full(&toward);
    let dm = (mean_luma(&toward, all) - mean_luma(&away, all)).abs();
    let dd = diff(&toward, &away, all);
    assert!(
        dm > 1.0 || dd > 1.0,
        "the views toward and away from the wall look the same (mean {dm}, diff {dd})"
    );
}

// ---------------------------------------------------------------- overlay

/// Max over pixels within radius 3 of `p` of the largest per-channel
/// difference between `a` and `b`.
fn max_diff_near(a: &RgbaImage, b: &RgbaImage, p: [f64; 2]) -> u8 {
    let (cx, cy) = (p[0].floor() as i64, p[1].floor() as i64);
    let mut best = 0u8;
    for dy in -3i64..=3 {
        for dx in -3i64..=3 {
            if dx * dx + dy * dy > 9 {
                continue;
            }
            let (x, y) = (cx + dx, cy + dy);
            if x < 0 || y < 0 || x >= i64::from(a.width) || y >= i64::from(a.height) {
                continue;
            }
            let (pa, pb) = (a.pixel(x as u32, y as u32), b.pixel(x as u32, y as u32));
            for k in 0..3 {
                best = best.max(pa[k].abs_diff(pb[k]));
            }
        }
    }
    best
}

/// Debug lines whose endpoints project inside the image (6 px margin) and,
/// with `min_gap`, whose midpoint's perspective position differs from every
/// legacy orthographic top-down projection of the plan
/// (`pin_render::debug::Camera::ortho_top_down_with_margin`, margins 0 to
/// 5 cm) by more than `min_gap` pixels.
fn overlay_candidates(
    r: &TableRenderer,
    v: &TableVisuals,
    min_gap: Option<f64>,
) -> Vec<([f32; 3], [f64; 2])> {
    let (w, h) = r.size();
    let (lo, hi) = plan(v);
    let orthos: Vec<OrthoCamera> = [0.0f32, 0.005, 0.01, 0.02, 0.05]
        .iter()
        .map(|&m| OrthoCamera::ortho_top_down_with_margin(lo, hi, m))
        .collect();
    let inside = |q: [f64; 2]| {
        q[0] > 6.0 && q[1] > 6.0 && q[0] < f64::from(w) - 6.0 && q[1] < f64::from(h) - 6.0
    };
    let mvp = model_view_proj(r.camera(), &IDENTITY);
    let mut out = Vec::new();
    for l in &v.debug_lines {
        let mid = [0, 1, 2].map(|k| 0.5 * (l.a[k] + l.b[k]));
        let all_front = [l.a, l.b, mid]
            .iter()
            .all(|p| apply(&mvp, p.map(f64::from))[3] > 1e-3);
        if !all_front {
            continue;
        }
        let (pa, pb, pm) = (project(r, l.a), project(r, l.b), project(r, mid));
        if !(inside(pa) && inside(pb) && inside(pm)) {
            continue;
        }
        let ortho_gap = orthos
            .iter()
            .map(|o| {
                let c = o.project(mid);
                let q = ndc_px(
                    [
                        f64::from(c[0] / c[3]),
                        f64::from(c[1] / c[3]),
                        f64::from(c[2] / c[3]),
                    ],
                    w,
                    h,
                );
                ((q[0] - pm[0]).powi(2) + (q[1] - pm[1]).powi(2)).sqrt()
            })
            .fold(f64::INFINITY, f64::min);
        if min_gap.is_none_or(|g| ortho_gap > g) {
            out.push((mid, pm));
        }
    }
    out
}

fn check_overlay(
    ctx: &GpuContext,
    v: &TableVisuals,
    snap: &FrameStateSnapshot,
    size: (u32, u32),
    cam: Option<PbrCamera>,
    min_gap: Option<f64>,
    tag: &str,
) {
    let mut off = renderer(ctx, v, size, false);
    let mut on = renderer(ctx, v, size, true);
    if let Some(c) = cam {
        off.set_camera(c);
        on.set_camera(c);
    }
    let a = off.render_to_image(ctx, &[], snap).unwrap();
    let b = on.render_to_image(ctx, &[], snap).unwrap();
    save(&a, &format!("overlay_{tag}_off"));
    save(&b, &format!("overlay_{tag}_on"));
    let cands = overlay_candidates(&on, v, min_gap);
    assert!(
        !cands.is_empty(),
        "{tag}: no debug line separates the perspective and orthographic projections \
         ({} lines)",
        v.debug_lines.len()
    );
    // Spread the checked lines over the list (deterministic choice).
    let n = cands.len().min(6);
    for i in 0..n {
        let (mid, pm) = cands[i * cands.len() / n];
        let d = max_diff_near(&a, &b, pm);
        assert!(
            d >= 3,
            "{tag}: overlay line midpoint {mid:?} projects to {pm:?} but the overlay \
             drew nothing within 3 px there (max channel difference {d})"
        );
    }
}

#[test]
fn req_view_001_debug_overlay_uses_the_perspective_camera() {
    let ctx = gpu();
    let (v, snap) = table();
    assert!(
        !v.debug_lines.is_empty(),
        "the grey box has table debug lines"
    );
    let size = (400u32, 300u32);
    let probe = renderer(ctx, &bare(&v), size, false);
    let cam = player_cam(&probe, &v, size);
    check_overlay(ctx, &v, &snap, size, Some(cam), Some(6.0), "pitched");
}

#[test]
fn req_view_001_debug_overlay_matches_the_default_top_down_camera() {
    let ctx = gpu();
    let (v, snap) = table();
    // A window wider than the table: the perspective top-down camera fits
    // the plan with side margins, the legacy orthographic projection would
    // stretch it across the window.
    check_overlay(ctx, &v, &snap, (400, 200), None, Some(6.0), "top_down_wide");
    // The wiring size: perspective and legacy projections nearly agree at
    // z = 0 here, so this only checks the lines sit where the camera puts
    // them (DECISIONS.md "#99 KP-019 tests — Overlay projection checks").
    check_overlay(ctx, &v, &snap, (200, 400), None, None, "top_down");
}
