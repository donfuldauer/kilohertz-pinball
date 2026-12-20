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
fn magnification_preserves_a_dark_edge_next_to_a_glint() {
    let Some(ctx) = shared_context_for_tests("magnified glint") else {
        return;
    };
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut post = PostChain::new(ctx, 2, 1, format).unwrap();
    // The composite's own magnification: the bilinear upscaler (the
    // default edge-adaptive one resamples in a pass of its own).
    post.set_upscale(crate::post::UpscaleConfig {
        upscaler: crate::post::Upscaler::Bilinear,
        ..crate::post::UpscaleConfig::default()
    });
    let out = PostChain::new(ctx, 4, 2, format).unwrap();
    let source = HdrImage {
        width: 2,
        height: 1,
        pixels: vec![[0., 0., 0., 1.], [8., 8., 8., 1.]],
    };
    let input = HdrInput::from_image(ctx, &source).unwrap();
    for config in [RenderQuality::Low.settings().post, PostConfig::neutral()] {
        post.set_config(config);
        let mut encoder = ctx.device().create_command_encoder(&Default::default());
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
        // At 2× the two interior samples mix in 1/4 and 3/4 of a
        // saturated glint. Squaring and applying the sRGB curve gives
        // bytes 71 and 198. In linear mode both exceed white.
        let expected = match config.tone_map {
            ToneMap::AcesFilm => [0u8, 71, 198, 255],
            ToneMap::Linear => [0u8, 255, 255, 255],
        };
        for (x, value) in expected.into_iter().enumerate() {
            let sample = img.at(x as u32, 0)[0];
            assert!(
                sample.abs_diff(value) <= 2,
                "pixel {x}: {sample} vs {value}"
            );
        }
    }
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
fn moving_silhouette_integrates_over_the_shutter_but_the_foreground_stays_sharp() {
    let Some(ctx) = shared_context_for_tests("moving silhouette") else {
        return;
    };
    let mut cfg = PostConfig::neutral();
    cfg.aa = AaMode::Msaa4;
    cfg.motion_blur = MotionBlurConfig {
        enabled: true,
        shutter_s: 1. / 60.,
        samples: 32,
        max_length_px: 64.,
    };
    let mut fr = FrameRenderer::new(ctx, 128, 128, cfg).unwrap();
    let cam = camera();
    let radius = 0.197;
    let mesh = fr
        .pbr_mut()
        .upload_mesh(&MeshGeometry::uv_sphere(radius, 48, 24))
        .unwrap();
    let mut ball = DrawItem::new(mesh, IDENTITY, MaterialKind::Rubber);
    ball.material.emissive = [0.8, 0., 0.];
    let mut panel = |size, x, y, rgb| {
        let quad = fr.pbr_mut().upload_mesh(&MeshGeometry::quad(size)).unwrap();
        let mut draw = DrawItem::new(
            quad,
            [
                [1., 0., 0., 0.],
                [0., 0., 1., 0.],
                [0., -1., 0., 0.],
                [x, y, 0., 1.],
            ],
            MaterialKind::Rubber,
        );
        draw.material.emissive = rgb;
        draw
    };
    // The nearer green panel ends part way across a pixel. Blue fills
    // the background on the unobstructed side.
    let near = panel(0.7, -0.335, -0.4, [0., 0.8, 0.]);
    let far = panel(2., 0., 0.6, [0., 0., 0.2]);
    let mut error = 0.;
    let mut count = 0;
    for phase in 0..4 {
        let shift = 3. * phase as f32 * 0.25 / (cam.proj[0][0] * 64.);
        ball.model[3][0] = shift;
        let draws = [ball, near, far];
        let mut frame = FrameDesc::new(&cam, &[], &draws);
        frame.environment = Environment::BLACK;
        let mut sample = SceneBall {
            position: [shift, 0., 0.],
            velocity: [0.; 3],
            radius,
            draw: 0,
        };
        let still = fr.render(ctx, &frame, &[sample]).unwrap();
        // Travel 12 pixels. A pixel on the instantaneous right rim sees
        // the ball for half the shutter, within a pixel of rasterisation.
        sample.velocity[0] = 9.;
        let moving = fr.render(ctx, &frame, &[sample]).unwrap();
        for y in 54..74 {
            for x in 42..90 {
                let [red, green, ..] = still.hdr.at(x, y);
                let pixel = moving.ldr.at(x, y);
                if green > 0.1 {
                    assert_eq!(pixel, still.ldr.at(x, y), "foreground at ({x}, {y})");
                } else if x >= 76 && ((0.1..0.3).contains(&red) || (0.5..0.7).contains(&red)) {
                    // A stationary 2/4 sample is already half red. Check
                    // both 1/4 and 3/4 coverage, which must change.
                    let srgb = f32::from(pixel[0]) / 255.;
                    let linear = ((srgb + 0.055) / 1.055).powf(2.4);
                    error += (linear / 0.8 - 0.5).abs();
                    count += 1;
                }
            }
        }
    }
    assert!(count >= 8, "only {count} mixed samples");
    let mean = error / count as f32;
    eprintln!("mean rim error {mean} over {count} quarter/three-quarter samples");
    assert!(mean < 0.12, "mean rim error {mean} over {count} samples");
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
