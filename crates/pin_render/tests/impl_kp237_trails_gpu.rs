//! Ball trails on the GPU (#534 KP-237): analytic pixel assertions first,
//! then one regression snapshot (R12 order).
//!
//! Without an adapter every test prints a SKIP note and passes, unless
//! `PIN_REQUIRE_GPU=1` (CI), which turns "no adapter" into a failure.
//!
//! The camera is a top-down orthographic view of the unit square
//! (`x` right, `y` up, image row 0 at `y = 1`) whose depth falls with
//! height: `depth = 0.5 − 0.5 · z`, so a box with a higher top is in front.
//!
//! Regression snapshot: [`SNAPSHOT`] holds the 16×16 cell means (RGB hex)
//! of [`scene`], recorded on lavapipe after the analytic checks passed.
//! Tolerance: every channel of every cell within ±4/255. Run with
//! `PIN_UPDATE_SNAPSHOTS=1` to print a new table.
#![cfg(feature = "gpu-tests")]

use pin_render::gpu::{GpuContext, context_for_tests, wgpu};
use pin_render::trails::{
    TrailColor, TrailHistory, TrailOccluder, TrailParams, TrailRenderer, TrailSample,
    render_offscreen,
};
use std::sync::OnceLock;

const N: u32 = 128;
const BLACK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const R: f32 = 0.04; // ball radius: 5.12 px half-width

fn ctx() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("impl_kp237_trails_gpu"))
        .as_ref()
}

fn vp() -> [[f32; 4]; 4] {
    [
        [2.0, 0.0, 0.0, 0.0],
        [0.0, 2.0, 0.0, 0.0],
        [0.0, 0.0, -0.5, 0.0],
        [-1.0, -1.0, 0.5, 1.0],
    ]
}

fn ball(x: f32, y: f32, tint: [f32; 3]) -> Option<TrailSample> {
    Some(TrailSample {
        position: [x, y, 0.02],
        radius: R,
        tint,
        layer: 0,
    })
}

struct Image(Vec<u8>);

impl Image {
    fn at(&self, x: u32, y: u32) -> [u8; 4] {
        let i = ((y * N + x) * 4) as usize;
        [self.0[i], self.0[i + 1], self.0[i + 2], self.0[i + 3]]
    }
    /// Pixel at world `(x, y)`.
    fn world(&self, x: f32, y: f32) -> [u8; 4] {
        self.at((x * N as f32) as u32, ((1.0 - y) * N as f32) as u32)
    }
}

fn render(occluders: &[TrailOccluder], h: &TrailHistory, p: &TrailParams) -> Option<Image> {
    let ctx = ctx()?;
    Some(Image(
        render_offscreen(ctx, N, N, BLACK, &vp(), occluders, h, p).expect("render"),
    ))
}

/// A straight trail from (0.2, 0.5) at tick 0 to (0.8, 0.5) at tick 200 in
/// 4 ms steps.
fn straight(tint: [f32; 3]) -> TrailHistory {
    let mut h = TrailHistory::new();
    for k in 0..=50u64 {
        let x = 0.2 + 0.6 * k as f32 / 50.0;
        h.record(k * 4, &[ball(x, 0.5, tint)]);
    }
    h
}

fn on() -> TrailParams {
    TrailParams {
        enabled: true,
        length_ms: 200,
        opacity: 0.5,
        color: TrailColor::Fixed([1.0, 0.0, 0.0]),
        fade: 0.0,
    }
}

fn close(a: u8, e: f32, tol: f32) -> bool {
    (f32::from(a) - e * 255.0).abs() <= tol
}

/// Acceptance "trail pixels follow a scripted path": on-path pixels are the
/// alpha-over colour `dst·(1−a) + src·a` with `a = opacity` (fade 0),
/// pixels off the path or beyond its ends equal the clear colour exactly,
/// and the ribbon is the ball's diameter wide.
#[test]
fn kp237_gpu_trail_follows_path_with_alpha_over() {
    let Some(img) = render(&[], &straight([1.0; 3]), &on()) else {
        return;
    };
    for x in [0.25f32, 0.4, 0.5, 0.6, 0.75] {
        let p = img.world(x, 0.5);
        assert!(
            close(p[0], 0.5, 2.0) && p[1] == 0 && p[2] == 0,
            "{x}: {p:?}"
        );
        assert_eq!(p[3], 255, "alpha of the target kept");
        // Inside the half-width, outside it.
        assert!(close(img.world(x, 0.5 + 0.8 * R)[0], 0.5, 2.0));
        assert_eq!(img.world(x, 0.5 + 1.3 * R), [0, 0, 0, 255]);
        assert_eq!(img.world(x, 0.5 - 1.3 * R), [0, 0, 0, 255]);
    }
    for (x, y) in [(0.1, 0.5), (0.9, 0.5), (0.5, 0.2), (0.5, 0.8)] {
        assert_eq!(img.world(x, y), [0, 0, 0, 255], "({x}, {y}) off path");
    }
    let lit_rows = (0..N).filter(|&y| img.at(N / 2, y)[0] > 0).count() as f32;
    assert!((lit_rows - 2.0 * R * N as f32).abs() <= 2.0, "{lit_rows}");
}

/// Requirement "fade": with fade 1 the alpha falls linearly from `opacity`
/// at the ball to 0 at the oldest point; with fade 0 it is constant.
#[test]
fn kp237_gpu_fade_zero_vs_one() {
    let h = straight([1.0; 3]);
    let faded = TrailParams { fade: 1.0, ..on() };
    let (Some(flat), Some(img)) = (render(&[], &h, &on()), render(&[], &h, &faded)) else {
        return;
    };
    for px in (30..100).step_by(7) {
        let x = (px as f32 + 0.5) / N as f32;
        let f = ((0.8 - x) / 0.6).clamp(0.0, 1.0);
        let expect = 0.5 * (1.0 - f);
        let got = img.at(px, N / 2)[0];
        assert!(
            close(got, expect, 3.0),
            "x {x}: {got} vs {}",
            expect * 255.0
        );
        assert!(close(flat.at(px, N / 2)[0], 0.5, 2.0));
    }
    // Narrower at the old end: half-width R/2 there.
    let rows = |px: u32| (0..N).filter(|&y| img.at(px, y)[0] > 0).count();
    assert!(rows(30) < rows(100), "{} {}", rows(30), rows(100));
}

/// Requirement "colour (ball tint or a chosen colour)": BallTint uses each
/// point's tint, Fixed the chosen colour.
#[test]
fn kp237_gpu_ball_tint_vs_fixed() {
    let h = straight([0.0, 0.0, 1.0]);
    let tint = TrailParams {
        color: TrailColor::BallTint,
        opacity: 1.0,
        ..on()
    };
    let fixed = TrailParams {
        color: TrailColor::Fixed([0.0, 1.0, 0.0]),
        opacity: 1.0,
        ..on()
    };
    let (Some(a), Some(b)) = (render(&[], &h, &tint), render(&[], &h, &fixed)) else {
        return;
    };
    assert_eq!(a.world(0.5, 0.5), [0, 0, 255, 255]);
    assert_eq!(b.world(0.5, 0.5), [0, 255, 0, 255]);
}

/// Requirements "off by default" and "opacity": disabled, opacity 0 or an
/// empty history draw nothing (the image equals the clear colour exactly).
#[test]
fn kp237_gpu_disabled_or_transparent_draws_nothing() {
    let h = straight([1.0; 3]);
    let cases = [
        (TrailParams::default(), &h),
        (
            TrailParams {
                enabled: false,
                ..on()
            },
            &h,
        ),
        (
            TrailParams {
                opacity: 0.0,
                ..on()
            },
            &h,
        ),
    ];
    let empty = TrailHistory::new();
    for (p, h) in cases.into_iter().chain([(on(), &empty)]) {
        let Some(img) = render(&[], h, &p) else {
            return;
        };
        assert!(
            img.0.chunks(4).all(|px| px == [0, 0, 0, 255]),
            "{p:?}: drew something"
        );
    }
}

/// Requirement "depth-tested against the playfield geometry": a box in
/// front of the trail hides it where it covers it (the box colour stays
/// exactly), a box behind it does not, and the trail is unchanged where no
/// box is.
#[test]
fn kp237_gpu_occluder_in_front_hides_trail() {
    let green = [0.0, 1.0, 0.0, 1.0];
    let front = TrailOccluder {
        min: [0.4, 0.3, 0.0],
        max: [0.5, 0.7, 0.1],
        color: green,
    };
    let behind = TrailOccluder {
        min: [0.6, 0.3, -0.2],
        max: [0.7, 0.7, -0.1],
        color: green,
    };
    let Some(img) = render(&[front, behind], &straight([1.0; 3]), &on()) else {
        return;
    };
    // Under the front box: only the box.
    assert_eq!(img.world(0.45, 0.5), [0, 255, 0, 255]);
    // Over the back box: alpha-over of red on green.
    let p = img.world(0.65, 0.5);
    assert!(close(p[0], 0.5, 2.0) && close(p[1], 0.5, 2.0), "{p:?}");
    // Box beside the trail: the box; the trail elsewhere: red.
    assert_eq!(img.world(0.45, 0.35), [0, 255, 0, 255]);
    let p = img.world(0.3, 0.5);
    assert!(close(p[0], 0.5, 2.0) && p[1] == 0, "{p:?}");
}

/// Acceptance "no trail while a ball is inside a scoop": a ball recorded
/// rolling and then hidden (`None`) draws nothing.
#[test]
fn kp237_gpu_no_trail_inside_scoop() {
    let mut h = straight([1.0; 3]);
    h.record(204, &[None]);
    let Some(img) = render(&[], &h, &on()) else {
        return;
    };
    assert!(img.0.chunks(4).all(|px| px == [0, 0, 0, 255]));
}

/// Acceptance "a lock re-serve leaves no streak across the table": a ball
/// rolling near a lock jumps to the shooter lane; no pixel between the two
/// positions is lit, the pre-jump path is gone, the post-jump strip shows.
#[test]
fn kp237_gpu_reserve_teleport_leaves_no_streak() {
    let mut h = TrailHistory::new();
    let mut t = 0;
    for k in 0..10 {
        h.record(t, &[ball(0.15 + 0.01 * k as f32, 0.85, [1.0; 3])]);
        t += 16;
    }
    // Re-served at the shooter lane, then rolling up it.
    for k in 0..10 {
        h.record(t, &[ball(0.85, 0.15 + 0.01 * k as f32, [1.0; 3])]);
        t += 16;
    }
    let Some(img) = render(
        &[],
        &h,
        &TrailParams {
            length_ms: 1000,
            ..on()
        },
    ) else {
        return;
    };
    for k in 1..20 {
        let s = k as f32 / 20.0;
        let (x, y) = (0.24 + (0.85 - 0.24) * s, 0.85 + (0.15 - 0.85) * s);
        if y > 0.3 {
            assert_eq!(img.world(x, y), [0, 0, 0, 255], "streak at ({x}, {y})");
        }
    }
    assert_eq!(img.world(0.2, 0.85), [0, 0, 0, 255], "pre-jump path gone");
    assert!(img.world(0.85, 0.2)[0] > 100, "post-jump strip shows");
}

/// Multisampled target (the app's MSAA main pass): drawing into a 4×
/// target and resolving gives the same alpha-over colour on the path and
/// the clear colour off it.
#[test]
fn kp237_gpu_msaa_draw_resolves() {
    let Some(ctx) = ctx() else {
        return;
    };
    let device = ctx.device();
    let queue = ctx.queue();
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let size = wgpu::Extent3d {
        width: N,
        height: N,
        depth_or_array_layers: 1,
    };
    let tex = |samples, format, usage| {
        device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: None,
            size,
            mip_level_count: 1,
            sample_count: samples,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage,
            view_formats: &[],
        })
    };
    let ms = tex(4, format, wgpu::TextureUsages::RENDER_ATTACHMENT);
    let depth = tex(
        4,
        wgpu::TextureFormat::Depth32Float,
        wgpu::TextureUsages::RENDER_ATTACHMENT,
    );
    let resolved = tex(
        1,
        format,
        wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
    );
    let (ms_view, depth_view, res_view) = (
        ms.create_view(&Default::default()),
        depth.create_view(&Default::default()),
        resolved.create_view(&Default::default()),
    );
    let mut enc = device.create_command_encoder(&Default::default());
    {
        let _clear = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: None,
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: &ms_view,
                depth_slice: None,
                resolve_target: None,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                    store: wgpu::StoreOp::Store,
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &depth_view,
                depth_ops: Some(wgpu::Operations {
                    load: wgpu::LoadOp::Clear(1.0),
                    store: wgpu::StoreOp::Store,
                }),
                stencil_ops: None,
            }),
            timestamp_writes: None,
            occlusion_query_set: None,
            multiview_mask: None,
        });
    }
    let mut r =
        TrailRenderer::with_samples(device, format, Some(wgpu::TextureFormat::Depth32Float), 4);
    assert_eq!(r.sample_count(), 4);
    assert!(r.has_depth());
    r.draw_resolved(
        &mut enc,
        queue,
        &ms_view,
        Some(&res_view),
        Some(&depth_view),
        &vp(),
        &straight([1.0; 3]),
        &on(),
    );
    assert_eq!(r.last_vertex_count(), 50 * 6);
    let px = read(ctx, enc, &resolved);
    let at = |x: u32, y: u32| {
        let i = ((y * N + x) * 4) as usize;
        [px[i], px[i + 1], px[i + 2], px[i + 3]]
    };
    let p = at(N / 2, N / 2);
    assert!(close(p[0], 0.5, 2.0) && p[1] == 0, "{p:?}");
    assert_eq!(at(N / 2, N / 8), [0, 0, 0, 255]);
}

fn read(ctx: &GpuContext, mut enc: wgpu::CommandEncoder, t: &wgpu::Texture) -> Vec<u8> {
    let device = ctx.device();
    let row = N as usize * 4;
    let padded = row.div_ceil(256) * 256;
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: None,
        size: (padded * N as usize) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: t,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded as u32),
                rows_per_image: Some(N),
            },
        },
        t.size(),
    );
    ctx.queue().submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buf.map_async(wgpu::MapMode::Read, .., move |r| {
        let _ = tx.send(r);
    });
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .expect("poll");
    rx.recv().expect("callback").expect("map");
    let mapped = buf.get_mapped_range(..).expect("mapped");
    let mut out = Vec::with_capacity(row * N as usize);
    for y in 0..N as usize {
        out.extend_from_slice(&mapped[y * padded..y * padded + row]);
    }
    out
}

/// No per-frame growth: across many frames of changing histories the
/// renderer's staging array and vertex buffer keep their size, and the
/// vertex count follows the history.
#[test]
fn kp237_gpu_draw_buffers_keep_capacity() {
    let Some(ctx) = ctx() else {
        return;
    };
    let device = ctx.device();
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: None,
        size: wgpu::Extent3d {
            width: N,
            height: N,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let view = tex.create_view(&Default::default());
    let mut r = TrailRenderer::new(device, wgpu::TextureFormat::Rgba8Unorm, None);
    let (cap, bytes) = (r.staging_capacity(), r.vertex_buffer_size());
    assert_eq!(cap, pin_render::trails::MAX_TRAIL_VERTICES);
    let mut h = TrailHistory::new();
    let p = TrailParams {
        length_ms: 1000,
        ..on()
    };
    for frame in 0..400u64 {
        let samples: [Option<TrailSample>; 16] = std::array::from_fn(|i| {
            ball(0.05 + 0.05 * i as f32, 0.1 + 0.001 * frame as f32, [1.0; 3])
        });
        h.record(frame * 4, &samples);
        let mut enc = device.create_command_encoder(&Default::default());
        r.draw(&mut enc, ctx.queue(), &view, None, &vp(), &h, &p);
        ctx.queue().submit([enc.finish()]);
        assert_eq!((r.staging_capacity(), r.vertex_buffer_size()), (cap, bytes));
        assert!(r.last_vertex_count() <= cap);
    }
    assert_eq!(
        r.last_vertex_count(),
        16 * 250 * 6,
        "16 full 1000 ms trails"
    );
    println!(
        "[kp237] staging {} vertices, vertex buffer {} bytes, unchanged over 400 frames",
        cap, bytes
    );
}

/// The regression scene: a curved tinted trail, a faded fixed-colour trail
/// and a box in front of one of them.
fn scene() -> (Vec<TrailOccluder>, TrailHistory, TrailParams) {
    let mut h = TrailHistory::new();
    for k in 0..=60u64 {
        let a = k as f32 * 0.05;
        h.record(
            k * 8,
            &[
                ball(0.5 + 0.3 * a.cos(), 0.5 + 0.3 * a.sin(), [0.9, 0.6, 0.2]),
                ball(0.1 + 0.013 * k as f32, 0.15, [0.2, 0.6, 0.9]),
            ],
        );
    }
    let occ = vec![TrailOccluder {
        min: [0.45, 0.72, 0.0],
        max: [0.6, 0.9, 0.1],
        color: [0.3, 0.3, 0.3, 1.0],
    }];
    (
        occ,
        h,
        TrailParams {
            enabled: true,
            length_ms: 480,
            opacity: 0.8,
            color: TrailColor::BallTint,
            fade: 1.0,
        },
    )
}

/// 16×16 cell means (RGB hex) of [`scene`] on lavapipe.
const SNAPSHOT: &str = "
000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000
000000 000000 000000 000000 000000 000000 000000 151515 1c1c1c 111111 000000 000000 000000 000000 000000 000000
000000 000000 000000 000000 000000 000000 0a0602 3f3d3a 4c4c4c 2f2f2f 000000 000000 000000 000000 000000 000000
000000 000000 000000 000000 110b03 573a13 6e4918 4e473d 4c4c4c 484035 261908 020100 000000 000000 000000 000000
000000 000000 000000 150e04 83571d 4f3511 070501 1c1c1c 262626 181817 181005 241807 010000 000000 000000 000000
000000 000000 000000 7e541c 634115 000000 000000 000000 000000 000000 000000 0e0903 0f0a03 000000 000000 000000
000000 000000 231707 ad7326 120c04 000000 000000 000000 000000 000000 000000 000000 0e0903 000000 000000 000000
000000 000000 110b03 38250c 000000 000000 000000 000000 000000 000000 000000 000000 030200 000000 000000 000000
000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000
000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000
000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000
000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000
000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000
000000 000000 020609 040d14 07151f 0a2030 0e2a3f 10324c 133b59 164365 1c5581 206192 236aa0 2674af 050f17 000000
000000 000000 000000 000000 000000 000000 000000 020609 02080c 03090e 030a10 040c12 081a28 091d2b 010305 000000
000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000 000000
";

/// R12 (b): the regression snapshot, compared only after the scene's own
/// analytic checks pass.
#[test]
fn kp237_gpu_snapshot_after_analytic_checks() {
    let (occ, h, p) = scene();
    let Some(img) = render(&occ, &h, &p) else {
        return;
    };
    // (a) analytic: the newest end of the arc is its brightest point, the
    // box hides the arc under it, and the background is the clear colour.
    // Just behind the head (8 ms old): the brightest part of the arc.
    let head = img.world(0.5 + 0.3 * 2.95f32.cos(), 0.5 + 0.3 * 2.95f32.sin());
    assert!(
        close(head[0], 0.8 * (1.0 - 8.0 / 480.0) * 0.9, 4.0),
        "{head:?}"
    );
    let arc = |a: f32| img.world(0.5 + 0.3 * a.cos(), 0.5 + 0.3 * a.sin());
    let boxed = arc(1.5);
    assert!(boxed[..3].iter().all(|&c| close(c, 0.3, 1.0)), "{boxed:?}");
    let lit = arc(2.2);
    let f = (3.0 - 2.2) / 3.0;
    assert!(close(lit[0], 0.8 * (1.0 - f) * 0.9, 4.0), "{lit:?}");
    assert_eq!(img.world(0.05, 0.95), [0, 0, 0, 255]);
    // For the visual checklist (c): the image under `<target>/images/`.
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("../images");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("kp237_trails_scene.png");
    image::RgbaImage::from_raw(N, N, img.0.clone())
        .expect("RGBA8 buffer")
        .save(&path)
        .unwrap();
    println!("[kp237] wrote {}", path.display());
    // (b) snapshot of 16×16 cell means.
    let cells = 16u32;
    let step = N / cells;
    let mut table = String::new();
    for cy in 0..cells {
        for cx in 0..cells {
            let mut sum = [0u32; 3];
            for y in cy * step..(cy + 1) * step {
                for x in cx * step..(cx + 1) * step {
                    let p = img.at(x, y);
                    for c in 0..3 {
                        sum[c] += u32::from(p[c]);
                    }
                }
            }
            let m = sum.map(|s| s / (step * step));
            table.push_str(&format!("{:02x}{:02x}{:02x}", m[0], m[1], m[2]));
            table.push(if cx + 1 == cells { '\n' } else { ' ' });
        }
    }
    if std::env::var("PIN_UPDATE_SNAPSHOTS").is_ok_and(|v| v == "1") {
        println!("[kp237] new SNAPSHOT table:\n{table}");
        return;
    }
    let want: Vec<&str> = SNAPSHOT.split_whitespace().collect();
    let got: Vec<&str> = table.split_whitespace().collect();
    assert_eq!(want.len(), got.len(), "snapshot size");
    for (i, (w, g)) in want.iter().zip(&got).enumerate() {
        for c in 0..3 {
            let a = u8::from_str_radix(&w[2 * c..2 * c + 2], 16).unwrap();
            let b = u8::from_str_radix(&g[2 * c..2 * c + 2], 16).unwrap();
            assert!(a.abs_diff(b) <= 4, "cell {i} channel {c}: {w} vs {g}");
        }
    }
}
