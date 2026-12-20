//! #532 KP-235 image-quality harness on a real adapter (item 9).
//!
//! 1. The metrics through the real edge-adaptive upscaler (KP-233): an
//!    anti-aliased straight edge shaded at 70 % and upscaled shows no
//!    stair-step wider than 2 px against the same edge shaded at output
//!    size, on diagonal slopes; the aliased (no AA) edge through the same
//!    upscaler does, on a steep slope (the metric can fail on the GPU path).
//! 2. A synthetic scene (an emissive ball of the Standard camera's 1080p
//!    size and three guide-like bars on black) rendered with the
//!    [`RenderQuality::Minimum`] and [`RenderQuality::High`] presets
//!    (resolved for this adapter: MSAA, render scale, upscaler, post) through
//!    `PbrRenderer` and `PostChain`, at the same camera and output size:
//!    SSIM >= 0.90 and no stair-step wider than 2 px on the bars' long
//!    edges (the ball's arcs are measured and printed; see the test).
//!
//! Metric limitation found while building this harness (reported, not
//! hidden): the stair-step definition compares crossing tracks whose speed
//! depends on the sub-pixel phase of the edge, so for edges within about
//! 17° of a pixel axis (slope below 0.3) it reports stair-steps wider than
//! 2 px even for an exactly anti-aliased edge resampled by plain bilinear
//! filtering. The sweeps here therefore use slopes of 0.3 and above
//! (17°..45° off the axes), where an ideal resampling passes.
//!
//! PNGs for the visual checklist go to `<repo>/target/235_images/`.
#![cfg(feature = "gpu-tests")]

mod kp235_quality;

use std::path::PathBuf;
use std::sync::OnceLock;

use kp235_quality::*;
use pin_render::gpu::{GpuContext, context_for_tests, wgpu};
use pin_render::pbr::math::IDENTITY;
use pin_render::pbr::{
    DrawItem, Environment, FrameDesc, HdrImage, MaterialParams, MeshId, PbrCamera, PbrRenderer,
};
use pin_render::post::{
    AaCapabilities, HdrInput, LdrImage, PostChain, PostConfig, PostFrame, RenderQuality,
    UpscaleConfig, render_scale_percent, scene_size,
};

/// Output side of the synthetic renders.
const N: u32 = 256;

fn gpu() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("kp235_minimum_gpu"))
        .as_ref()
}

/// Camera on +z looking at the origin; the z = 0 plane spans world
/// `[-1, 1]` on both axes: world `(x, y)` is pixel `((x + 1) / 2 · N,
/// (1 − y) / 2 · N)`.
fn camera() -> PbrCamera {
    let fov = 40f64.to_radians();
    let d = 1.0 / (fov / 2.0).tan();
    PbrCamera::look_at(
        [0.0, 0.0, d as f32],
        [0.0; 3],
        [0.0, 1.0, 0.0],
        fov as f32,
        1.0,
        0.1,
        50.0,
    )
}

/// Pixel of world point `(x, y)` on the z = 0 plane.
fn px(x: f64, y: f64) -> (f64, f64) {
    (
        (x + 1.0) / 2.0 * f64::from(N),
        (1.0 - y) / 2.0 * f64::from(N),
    )
}

fn image_dir() -> PathBuf {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/235_images");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn save(name: &str, img: &LdrImage) {
    let path = image_dir().join(format!("{name}.png"));
    image::save_buffer(
        &path,
        &img.to_rgba8(),
        img.width,
        img.height,
        image::ColorType::Rgba8,
    )
    .unwrap();
    println!("[{name}] image: {}", path.display());
}

fn hdr(l: &Luma) -> HdrImage {
    HdrImage {
        width: l.width as u32,
        height: l.height as u32,
        pixels: l
            .px
            .iter()
            .map(|&v| [v as f32, v as f32, v as f32, 1.0])
            .collect(),
    }
}

/// `scene` (linear values) through a neutral post chain with `cfg`,
/// resampled to `out`×`out`.
fn upscale(ctx: &GpuContext, scene: &Luma, out: usize, cfg: UpscaleConfig) -> Luma {
    let input = HdrInput::from_image(ctx, &hdr(scene)).unwrap();
    let mut c = PostChain::new(
        ctx,
        scene.width as u32,
        scene.height as u32,
        wgpu::TextureFormat::Rgba8Unorm,
    )
    .unwrap();
    c.set_config(PostConfig::neutral());
    c.set_upscale(cfg);
    let cam = camera();
    let img = c
        .render_upscaled_to_ldr(
            ctx,
            &input.view,
            &PostFrame {
                camera: &cam,
                balls: &[],
            },
            (out as u32, out as u32),
        )
        .unwrap();
    Luma::from_rgba(out, out, &img.pixels)
}

/// Item 9 (analytic, through the GPU upscaler): an anti-aliased straight
/// edge (64×8 samples per pixel) shaded at 70 % and resampled by the
/// edge-adaptive upscaler with the preset sharpening shows no stair-step
/// wider than 2 output pixels against the same edge at output size, on
/// slopes 0.3..1; the aliased edge through the same path shows one wider
/// than 2 on slope 0.3.
#[test]
fn edge_adaptive_upscale_of_a_70_percent_edge_has_no_wide_stair_steps() {
    let Some(ctx) = gpu() else { return };
    let n = 128;
    let r = Region {
        x0: 0,
        y0: 0,
        x1: n,
        y1: n,
    };
    let preset = RenderQuality::Minimum.settings();
    assert_eq!(render_scale_percent(preset.render_scale), 70);
    for slope in [0.3, 0.4, 0.5, 0.65, 0.8, 1.0] {
        let reference = edge_image(n, 1.0, 40.0, slope, (0.0, 0.8), (64, 8));
        let high = upscale(ctx, &reference, n, preset.upscale);
        let scene = edge_image(n, 0.7, 40.0, slope, (0.0, 0.8), (64, 8));
        assert_eq!(scene.width, 90);
        let min = upscale(ctx, &scene, n, preset.upscale);
        let st = stair_step(&min, &high, r, Scan::Rows);
        println!("slope {slope}: anti-aliased at 70 %: {st:?}");
        assert!(st.lines >= n / 2, "{slope}: {st:?}");
        assert!(st.width <= 2, "{slope}: {st:?}");
        assert!(ssim(&min, &high) >= 0.9, "{slope}");
    }
    let reference = edge_image(n, 1.0, 40.0, 0.3, (0.0, 0.8), (64, 8));
    let high = upscale(ctx, &reference, n, preset.upscale);
    let aliased = edge_image(n, 0.7, 40.0, 0.3, (0.0, 0.8), (1, 1));
    let min = upscale(ctx, &aliased, n, preset.upscale);
    let st = stair_step(&min, &high, r, Scan::Rows);
    println!("slope 0.3: aliased at 70 %: {st:?}");
    assert!(st.width >= 3, "the metric must catch aliasing: {st:?}");
}

/// One bar of the synthetic scene: centre, direction (degrees from +x),
/// half length and half width (world units).
struct Bar {
    centre: [f64; 2],
    deg: f64,
    half_len: f64,
    half_w: f64,
}

/// Three guide-like bars at the angles of inlane guides and slingshots
/// (30°, 45° and 60° from horizontal).
const BARS: [Bar; 3] = [
    Bar {
        centre: [-0.45, 0.35],
        deg: 30.0,
        half_len: 0.38,
        half_w: 0.04,
    },
    Bar {
        centre: [0.45, 0.35],
        deg: 135.0,
        half_len: 0.38,
        half_w: 0.04,
    },
    Bar {
        centre: [0.0, -0.45],
        deg: 60.0,
        half_len: 0.38,
        half_w: 0.04,
    },
];

/// Ball centre (world).
const BALL_C: [f64; 2] = [0.013, -0.021];
/// Ball radius (px at `N`): the Standard camera's ball at 1920x1080.
const BALL_R_PX: f64 = 6.0;

/// The synthetic meshes (ball disc, then the bars), uploaded to `pbr`.
fn upload(pbr: &mut PbrRenderer) -> Vec<MeshId> {
    let mut out = Vec::new();
    let segs = 256u32;
    let r = BALL_R_PX * 2.0 / f64::from(N);
    let mut pos = vec![[BALL_C[0] as f32, BALL_C[1] as f32, 0.0]];
    let mut idx = Vec::new();
    for k in 0..segs {
        let a = std::f64::consts::TAU * f64::from(k) / f64::from(segs);
        pos.push([
            (BALL_C[0] + r * a.cos()) as f32,
            (BALL_C[1] + r * a.sin()) as f32,
            0.0,
        ]);
        idx.extend([0, 1 + k, 1 + (k + 1) % segs]);
    }
    let normals = vec![[0.0f32, 0.0, 1.0]; pos.len()];
    out.push(pbr.upload_mesh_data(&pos, &normals, &idx).expect("ball"));
    for b in &BARS {
        let (s, c) = b.deg.to_radians().sin_cos();
        let p = |a: f64, w: f64| {
            [
                (b.centre[0] + a * c - w * s) as f32,
                (b.centre[1] + a * s + w * c) as f32,
                0.0,
            ]
        };
        let pos = vec![
            p(-b.half_len, -b.half_w),
            p(b.half_len, -b.half_w),
            p(b.half_len, b.half_w),
            p(-b.half_len, b.half_w),
        ];
        let normals = vec![[0.0f32, 0.0, 1.0]; 4];
        out.push(
            pbr.upload_mesh_data(&pos, &normals, &[0, 1, 2, 0, 2, 3])
                .expect("bar"),
        );
    }
    out
}

/// The synthetic scene with `quality` resolved for this adapter: the PBR
/// pass at the preset's scene size and sample count, then the post chain
/// with the preset's post settings and upscaler into an `N`×`N` output.
fn render_scene(ctx: &GpuContext, quality: RenderQuality) -> LdrImage {
    let caps = AaCapabilities::query(ctx);
    let s = quality.resolved(&caps).settings;
    let (w, h) = scene_size((N, N), s.render_scale);
    let mut pbr = PbrRenderer::new(ctx, w, h).expect("pbr");
    pbr.set_msaa_samples(s.post.aa.samples()).expect("msaa");
    pbr.set_anisotropy(s.anisotropy);
    let meshes = upload(&mut pbr);
    let mut grey = MaterialParams::lambert([0.0; 3]);
    grey.emissive = [0.8; 3];
    let draws: Vec<DrawItem> = meshes
        .iter()
        .map(|&mesh| DrawItem {
            mesh,
            model: IDENTITY,
            material: grey,
            transparent: false,
            emission: 0.0,
            double_sided: true,
        })
        .collect();
    let cam = camera();
    let mut frame = FrameDesc::new(&cam, &[], &draws);
    frame.environment = Environment::BLACK;
    frame.gi = [0.0; 4];
    frame.clear = [0.0, 0.0, 0.0, 1.0];
    let mut encoder = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    pbr.encode(&mut encoder, &frame);
    ctx.queue().submit([encoder.finish()]);
    let mut post = PostChain::new(ctx, w, h, wgpu::TextureFormat::Rgba8Unorm).expect("post");
    post.set_config(s.post);
    post.set_upscale(s.upscale);
    post.render_upscaled_to_ldr(
        ctx,
        pbr.hdr_view(),
        &PostFrame {
            camera: &cam,
            balls: &[],
        },
        (N, N),
    )
    .expect("post")
}

/// The edge regions of the synthetic scene: the ball's four arcs and the
/// middle 60 % of each bar's upper long edge.
fn scene_regions() -> Vec<(String, Region, Scan)> {
    let n = N as usize;
    let (cx, cy) = px(BALL_C[0], BALL_C[1]);
    let mut out: Vec<(String, Region, Scan)> = ball_regions((cx, cy), BALL_R_PX, n, n)
        .into_iter()
        .map(|(name, reg, scan)| (name.to_owned(), reg, scan))
        .collect();
    for (i, b) in BARS.iter().enumerate() {
        let (s, c) = b.deg.to_radians().sin_cos();
        let at = |a: f64, w: f64| px(b.centre[0] + a * c - w * s, b.centre[1] + a * s + w * c);
        // The edge at +half_w, middle 60 %; the region is its bounding box
        // plus the margin (the far edge of the bar, 2·half_w = 10 px away,
        // stays mostly outside).
        let (p, q) = (
            at(-0.6 * b.half_len, b.half_w),
            at(0.6 * b.half_len, b.half_w),
        );
        let reg = Region::around(
            (p.0.min(q.0), p.1.min(q.1), p.0.max(q.0), p.1.max(q.1)),
            n,
            n,
        )
        .expect("bar region");
        out.push((
            format!("bar {i} ({}°)", b.deg),
            reg,
            Scan::across(q.0 - p.0, q.1 - p.1),
        ));
    }
    out
}

/// Item 9 on a synthetic scene: the Minimum preset's frame scores SSIM >=
/// 0.90 against the High preset's frame of the same scene, camera and
/// output size, and shows no stair-step wider than 2 px on the guide-like
/// bars.
///
/// The ball's four arcs are measured and printed but not asserted here:
/// each arc of a 6 px disc contains tangents within 17° of a pixel axis,
/// where the stair-step definition fails even an exactly anti-aliased edge
/// resampled bilinearly (see the module docs). On this flat-shaded disc the
/// Minimum frame measured 5, 6, 5 and 0 px on lavapipe, and post-process
/// AA made it worse (7, 8, 5, 2 px; SSIM 0.974 against 0.988), so no
/// cheaper-than-MSAA setting improves it. The ball floor is asserted on the
/// shipped tables (`pin_app` `impl_kp235_minimum_tables_gpu`).
#[test]
fn minimum_against_high_on_a_synthetic_scene() {
    let Some(ctx) = gpu() else { return };
    let min_img = render_scene(ctx, RenderQuality::Minimum);
    let high_img = render_scene(ctx, RenderQuality::High);
    save("synthetic_minimum", &min_img);
    save("synthetic_high", &high_img);
    let n = N as usize;
    let min = Luma::from_rgba(n, n, &min_img.pixels);
    let high = Luma::from_rgba(n, n, &high_img.pixels);
    let score = ssim(&min, &high);
    println!("synthetic: SSIM {score:.4}");
    assert!(score >= 0.90, "SSIM {score}");
    let mut measured = 0;
    for (name, region, scan) in scene_regions() {
        let st = stair_step(&min, &high, region, scan);
        println!("synthetic {name}: {st:?}");
        if name.starts_with("bar") {
            assert!(st.lines >= 10, "{name}: {st:?}");
            assert!(st.width <= 2, "{name}: {st:?}");
            measured += st.lines;
        }
    }
    assert!(measured >= 40, "too few scan lines measured: {measured}");
    // The Minimum frame is a different image (scaled, no MSAA), and both
    // frames show the scene.
    assert_ne!(min_img.pixels, high_img.pixels);
    let (cx, cy) = px(BALL_C[0], BALL_C[1]);
    for img in [&min, &high] {
        assert!(img.at(cx as usize, cy as usize) > 150.0);
        assert!(img.at(2, 2) < 5.0);
    }
}
