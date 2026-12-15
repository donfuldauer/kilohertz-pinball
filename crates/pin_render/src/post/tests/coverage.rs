//! GPU controls for tagged visibility and the scaled composite (#497).
use super::*;
use crate::gpu::shared_context_for_tests;
use crate::pbr::{
    DrawItem, Environment, FrameDesc, HdrImage, MaterialKind, MeshGeometry, math::IDENTITY,
};

fn camera() -> PbrCamera {
    PbrCamera::look_at(
        [0., -3., 0.],
        [0.; 3],
        [0., 0., 1.],
        30f32.to_radians(),
        1.,
        0.1,
        20.,
    )
}

#[test]
fn review497_bloom_location_scales_with_output() {
    let Some(ctx) = shared_context_for_tests("scaled bloom") else {
        return;
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut post = PostChain::new(ctx, 64, 64, format).unwrap();
    let mut cfg = PostConfig::neutral();
    cfg.bloom = BloomConfig {
        enabled: true,
        threshold: 0.,
        knee: 0.,
        intensity: 1.,
        radius: 0.,
        ..BloomConfig::default()
    };
    post.set_config(cfg);
    let mut source = HdrImage {
        width: 64,
        height: 64,
        pixels: vec![[0.; 4]; 64 * 64],
    };
    for y in 18..22 {
        for x in 18..22 {
            source.pixels[64 * y + x] = [1.; 4];
        }
    }
    let input = HdrInput::from_image(ctx, &source).unwrap();
    let mut encoder = ctx
        .device()
        .create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
    let out = PostChain::new(ctx, 128, 128, format).unwrap();
    post.encode(
        &mut encoder,
        &input.view,
        &PostFrame {
            camera: &camera(),
            balls: &[],
        },
        out.output_view(),
    );
    ctx.queue().submit([encoder.finish()]);
    let img = out.read_ldr(ctx).unwrap();
    assert!(img.at(40, 40)[0] > 100, "{:?}", img.at(40, 40));
    assert_eq!(img.at(20, 20)[0], 0);
    assert!(img.at(45, 40)[0] > 0, "missing halo beyond bright patch");
}

#[test]
fn review497_motion_resolves_stationary_tags_and_expires_after_render() {
    let Some(ctx) = shared_context_for_tests("motion tags") else {
        return;
    };
    let mut cfg = PostConfig::neutral();
    cfg.motion_blur = MotionBlurConfig {
        enabled: true,
        shutter_s: 1. / 60.,
        samples: 24,
        max_length_px: 64.,
    };
    let mut fr = FrameRenderer::new(ctx, 128, 128, cfg).unwrap();
    let cam = camera();
    let mut sphere = |radius, emission| {
        let mesh = fr
            .pbr_mut()
            .upload_mesh(&MeshGeometry::uv_sphere(radius, 48, 24))
            .unwrap();
        let mut draw = DrawItem::new(mesh, IDENTITY, MaterialKind::Rubber);
        draw.material.emissive = emission;
        draw
    };
    let red = sphere(0.12, [0.9, 0., 0.]);
    let mut green = sphere(0.055, [0., 0.8, 0.]);
    let moving = SceneBall {
        position: [0.; 3],
        velocity: [18., 0., 0.],
        radius: 0.12,
        draw: 0,
    };
    for depth in [2.4, 3.6] {
        // Place a still green ball on the red ball's trail at x=80.
        let x = 16.5 * depth / (cam.proj[0][0] * 64.);
        green.model[3] = [x, depth - 3., 0., 1.];
        let other = SceneBall {
            position: [x, depth - 3., 0.],
            velocity: [0.; 3],
            radius: 0.055,
            draw: 1,
        };
        let draws = [red, green];
        let mut f = FrameDesc::new(&cam, &[], &draws);
        f.environment = Environment::BLACK;
        let img = fr.render(ctx, &f, &[moving, other]).unwrap();
        assert_eq!(fr.post_mut().stats().blurred_balls, 1);
        let covered = img.ldr.at(80, 64);
        assert!(covered[1] > 120);
        assert_eq!(covered[0] > 20, depth > 3., "{covered:?} at depth {depth}");
        assert_eq!(img.hdr.at(64, 64)[3], 1.);
    }
    // A later standalone pass may reuse the very same draw index.
    let draws = [red];
    let f = FrameDesc::new(&cam, &[], &draws);
    let plain = fr.pbr_mut().render_to_image(ctx, &f).unwrap();
    assert_eq!(plain.at(64, 64)[3], 1.);
}

#[test]
fn glass_preserves_motion_tags_and_blends_normal_rgba() {
    let Some(ctx) = shared_context_for_tests("glass over rolling ball") else {
        return;
    };
    let mut cfg = PostConfig::neutral();
    cfg.motion_blur = MotionBlurConfig {
        enabled: true,
        shutter_s: 1. / 60.,
        samples: 24,
        max_length_px: 64.,
    };
    let mut fr = FrameRenderer::new(ctx, 128, 128, cfg).unwrap();
    let cam = camera();
    let sphere = fr
        .pbr_mut()
        .upload_mesh(&MeshGeometry::uv_sphere(0.12, 48, 24))
        .unwrap();
    let mut red = DrawItem::new(sphere, IDENTITY, MaterialKind::Rubber);
    red.material.emissive = [0.9, 0., 0.];
    let plane = fr.pbr_mut().upload_mesh(&MeshGeometry::quad(2.)).unwrap();
    let glass = DrawItem::new(
        plane,
        [
            [1., 0., 0., 0.],
            [0., 0., 1., 0.],
            [0., -1., 0., 0.],
            [0., -0.3, 0., 1.],
        ],
        MaterialKind::Glass,
    );
    let draws = [red, glass];
    let mut frame = FrameDesc::new(&cam, &[], &draws);
    frame.environment = Environment::BLACK;
    frame.clear[3] = 0.;
    let moving = SceneBall {
        position: [0.; 3],
        velocity: [18., 0., 0.],
        radius: 0.12,
        draw: 0,
    };
    let img = fr.render(ctx, &frame, &[moving]).unwrap();
    // A glass pane must leave the opaque sphere's tag intact so the
    // post pass can sample its colour outside the instantaneous disc.
    assert!(img.ldr.at(78, 64)[0] > 20, "{:?}", img.ldr.at(78, 64));
    let plain = fr.pbr_mut().render_to_image(ctx, &frame).unwrap();
    let alpha = plain.at(78, 64)[3];
    assert!(alpha > 0. && alpha < 1., "ordinary glass opacity {alpha}");
    assert_eq!(plain.at(78, 64)[0], 0.);
}
