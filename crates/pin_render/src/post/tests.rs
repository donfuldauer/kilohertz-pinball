use super::*;
use proptest::prelude::*;

#[test]
fn aces_film_reference_points() {
    // Narkowicz 2015, evaluated in f64.
    let reference =
        |x: f64| ((x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14)).clamp(0.0, 1.0);
    for x in [0.0f32, 0.01, 0.1, 0.18, 0.5, 1.0, 2.0, 4.0, 10.0, 100.0] {
        let got = aces_film(x);
        let want = reference(f64::from(x)) as f32;
        assert!((got - want).abs() < 1e-6, "aces({x}) = {got}, want {want}");
    }
    assert!((aces_film(1.0) - 0.803_797).abs() < 1e-5);
    assert_eq!(aces_film(0.0), 0.0);
    assert_eq!(aces_film(-1.0), 0.0);
    assert_eq!(aces_film(f32::NAN), 0.0);
    assert_eq!(aces_film(f32::INFINITY), 1.0);
    assert_eq!(aces_film(1e6), 1.0);
}

#[test]
fn bloom_prefilter_threshold_knee_and_clamp() {
    let cfg = BloomConfig::default();
    // Below the knee: nothing.
    assert_eq!(bloom_prefilter([0.4, 0.4, 0.4], &cfg), [0.0; 3]);
    // Far above: L − t of the luminance, colour kept.
    let b = bloom_prefilter([3.0, 3.0, 3.0], &cfg);
    assert!((luminance(b) - 2.0).abs() < 1e-4, "{b:?}");
    // Firefly clamp.
    let f = bloom_prefilter([3000.0, 3000.0, 3000.0], &cfg);
    assert!((luminance(f) - cfg.firefly_clamp).abs() < 1e-2, "{f:?}");
    // Threshold 0, knee 0: everything.
    let all = BloomConfig {
        threshold: 0.0,
        knee: 0.0,
        firefly_clamp: 0.0,
        ..cfg
    };
    assert_eq!(bloom_prefilter([0.2, 0.5, 7.0], &all), [0.2, 0.5, 7.0]);
    // Garbage in, zeros out.
    assert_eq!(bloom_prefilter([f32::NAN, -1.0, 0.0], &cfg), [0.0; 3]);
    assert_eq!(
        bloom_prefilter([f32::INFINITY, 0.0, 0.0], &cfg),
        [0.0; 3],
        "inf is treated as 0"
    );
}

proptest! {
    #[test]
    fn bloom_prefilter_never_exceeds_its_input(
        r in 0.0f32..1e4, g in 0.0f32..1e4, b in 0.0f32..1e4,
        t in 0.0f32..10.0, k in 0.0f32..10.0, fc in -1.0f32..200.0,
    ) {
        let cfg = BloomConfig { threshold: t, knee: k, firefly_clamp: fc, ..BloomConfig::default() };
        let c = [r, g, b];
        let o = bloom_prefilter(c, &cfg);
        for i in 0..3 {
            prop_assert!(o[i] >= 0.0 && o[i] <= c[i] * (1.0 + 1e-6), "{c:?} -> {o:?}");
        }
        if fc > 0.0 {
            prop_assert!(luminance(o) <= fc * (1.0 + 1e-4));
        }
        // Monotone in the input scale.
        let o2 = bloom_prefilter([r * 2.0, g * 2.0, b * 2.0], &cfg);
        prop_assert!(luminance(o2) + 1e-4 >= luminance(o));
    }

    #[test]
    fn aces_is_monotone_and_bounded(a in 0.0f32..1e3, d in 0.0f32..10.0) {
        let (x, y) = (aces_film(a), aces_film(a + d));
        prop_assert!((0.0..=1.0).contains(&x));
        prop_assert!(y + 1e-6 >= x);
    }

    #[test]
    fn screen_motion_is_finite_or_none(
        x in -2.0f32..2.0, y in -2.0f32..2.0, z in -2.0f32..2.0,
        vx in -50.0f32..50.0, vy in -50.0f32..50.0, vz in -50.0f32..50.0,
        r in 0.0f32..0.1, shutter in -1.0f32..1.0,
    ) {
        let cam = PbrCamera::look_at([0.0, -3.0, 0.0], [0.0; 3], [0.0, 0.0, 1.0], 0.6, 1.0, 0.1, 20.0);
        let ball = MotionBall { position: [x, y, z], velocity: [vx, vy, vz], radius: r };
        if let Some(m) = screen_motion(&cam, &ball, shutter, 64, 64) {
            prop_assert!(m.radius_px >= 0.0);
            prop_assert!(m.center_px.iter().chain(&m.displacement_px).all(|v| v.is_finite()));
        }
    }
}

fn cam() -> PbrCamera {
    PbrCamera::look_at(
        [0.0, -3.0, 0.0],
        [0.0; 3],
        [0.0, 0.0, 1.0],
        30f32.to_radians(),
        1.0,
        0.1,
        20.0,
    )
}

#[test]
fn screen_motion_geometry() {
    let c = cam();
    let still = MotionBall {
        position: [0.0; 3],
        velocity: [0.0; 3],
        radius: 0.25,
    };
    let m = screen_motion(&c, &still, 1.0 / 60.0, 128, 128).unwrap();
    assert!((m.center_px[0] - 64.0).abs() < 1e-3 && (m.center_px[1] - 64.0).abs() < 1e-3);
    assert_eq!(m.displacement_px, [0.0, 0.0]);
    // Radius: 0.25 m at 3 m with a 30° fov over 128 px.
    let want = 0.25 / 3.0 / (15f32.to_radians().tan()) * 64.0;
    assert!(
        (m.radius_px - want).abs() < 0.05,
        "{} vs {want}",
        m.radius_px
    );
    // Moving +x (screen right) at 6 m/s for 1/60 s: 0.1 m.
    let fast = MotionBall {
        velocity: [6.0, 0.0, 0.0],
        ..still
    };
    let m = screen_motion(&c, &fast, 1.0 / 60.0, 128, 128).unwrap();
    let want_dx = 0.1 / 3.0 / (15f32.to_radians().tan()) * 64.0;
    assert!((m.displacement_px[0] - want_dx).abs() < 0.05, "{m:?}");
    assert!(m.displacement_px[1].abs() < 1e-3);
    // Moving +z (screen up = −y in pixels).
    let up = MotionBall {
        velocity: [0.0, 0.0, 6.0],
        ..still
    };
    let m = screen_motion(&c, &up, 1.0 / 60.0, 128, 128).unwrap();
    assert!(m.displacement_px[1] < -1.0 && m.displacement_px[0].abs() < 1e-3);
    // Behind the camera.
    let behind = MotionBall {
        position: [0.0, -5.0, 0.0],
        ..still
    };
    assert!(screen_motion(&c, &behind, 0.01, 128, 128).is_none());
    // From a snapshot state.
    let s = pin_core::snapshot::BallState {
        position_m: [1.0, 2.0, 3.0],
        velocity_m_s: [4.0, 5.0, 6.0],
        ..Default::default()
    };
    let b = MotionBall::from_state(&s, 0.0135);
    assert_eq!(b.position, [1.0, 2.0, 3.0]);
    assert_eq!(b.velocity, [4.0, 5.0, 6.0]);
    assert_eq!(b.radius, 0.0135);
}

#[test]
fn configs_and_ldr_helpers() {
    let d = PostConfig::default();
    assert_eq!(d.aa, AaMode::Msaa4);
    assert_eq!(d.tone_map, ToneMap::AcesFilm);
    assert!(d.bloom.enabled && d.motion_blur.enabled);
    let n = PostConfig::neutral();
    assert!(!n.bloom.enabled && !n.motion_blur.enabled);
    assert_eq!(n.aa.samples(), 1);
    assert_eq!(AaMode::Msaa4.samples(), 4);
    assert_eq!(AaMode::default(), AaMode::Msaa4);
    // KP-234: the five modes and their PBR sample counts.
    assert_eq!(
        AaMode::ALL.map(AaMode::samples),
        [1, 1, 2, 4, 8],
        "Off, PostAa, Msaa2, Msaa4, Msaa8"
    );
    assert_eq!(ToneMap::default(), ToneMap::AcesFilm);
    let img = LdrImage {
        width: 2,
        height: 1,
        pixels: vec![[0, 10, 20, 255], [100, 110, 120, 255]],
    };
    assert_eq!(img.at(1, 0), [100, 110, 120, 255]);
    assert_eq!(img.region_mean(0, 0, 2, 1), [50.0, 60.0, 70.0, 255.0]);
    assert_eq!(img.region_mean(3, 3, 4, 4), [0.0; 4]);
    assert_eq!(img.to_rgba8(), vec![0, 10, 20, 255, 100, 110, 120, 255]);
    assert!((luminance([1.0, 1.0, 1.0]) - 1.0).abs() < 1e-6);
}

fn cam_at(eye: [f32; 3], target: [f32; 3]) -> PbrCamera {
    PbrCamera::look_at(
        eye,
        target,
        [0.0, 0.0, 1.0],
        30f32.to_radians(),
        1.0,
        0.1,
        20.0,
    )
}

proptest! {
    /// Identical cameras give exactly `screen_motion`.
    #[test]
    fn between_same_camera_is_screen_motion(
        x in -2.0f32..2.0, y in -2.0f32..2.0, z in -2.0f32..2.0,
        vx in -50.0f32..50.0, vy in -50.0f32..50.0, vz in -50.0f32..50.0,
        r in 0.0f32..0.1, shutter in -1.0f32..1.0,
    ) {
        let c = cam();
        let ball = MotionBall { position: [x, y, z], velocity: [vx, vy, vz], radius: r };
        let a = screen_motion(&c, &ball, shutter, 96, 64);
        let b = screen_motion_between(&c, &c, &ball, shutter, 96, 64);
        match (a, b) {
            (None, None) => {}
            (Some(a), Some(b)) => {
                prop_assert_eq!(a.center_px.map(f32::to_bits), b.center_px.map(f32::to_bits));
                prop_assert_eq!(a.radius_px.to_bits(), b.radius_px.to_bits());
                prop_assert_eq!(
                    a.displacement_px.map(f32::to_bits),
                    b.displacement_px.map(f32::to_bits)
                );
            }
            other => prop_assert!(false, "{other:?}"),
        }
    }

    /// A camera moving with the ball by velocity·shutter gives no blur.
    #[test]
    fn following_camera_has_no_blur(
        x in -0.5f32..0.5, z in -0.5f32..0.5,
        vx in -10.0f32..10.0, vz in -10.0f32..10.0,
    ) {
        let shutter = 1.0 / 60.0;
        let prev = cam_at([0.0, -3.0, 0.0], [0.0; 3]);
        let (dx, dz) = (vx * shutter, vz * shutter);
        let cur = cam_at([dx, -3.0, dz], [dx, 0.0, dz]);
        let ball = MotionBall { position: [x, 0.0, z], velocity: [vx, 0.0, vz], radius: 0.0135 };
        let m = screen_motion_between(&prev, &cur, &ball, shutter, 128, 128).unwrap();
        prop_assert!(m.displacement_px[0].abs() < 1e-3 && m.displacement_px[1].abs() < 1e-3, "{m:?}");
    }
}

/// Still-camera blur is unchanged; a ball moving with the
/// camera has none.
#[test]
fn following_vs_still_camera() {
    let shutter = 1.0 / 60.0;
    let prev = cam();
    let ball = MotionBall {
        position: [0.0; 3],
        velocity: [6.0, 0.0, 0.0],
        radius: 0.25,
    };
    let moved = cam_at([0.1, -3.0, 0.0], [0.1, 0.0, 0.0]);
    let follow = screen_motion_between(&prev, &moved, &ball, shutter, 128, 128).unwrap();
    assert!(
        follow.displacement_px.iter().all(|d| d.abs() < 1e-3),
        "{follow:?}"
    );
    let still = screen_motion_between(&prev, &prev, &ball, shutter, 128, 128).unwrap();
    assert_eq!(Some(still), screen_motion(&prev, &ball, shutter, 128, 128));
    assert!(still.displacement_px[0] > 1.0);
}

/// A camera-only move shifts a resting ball by the difference of
/// its two projections.
#[test]
fn camera_only_move() {
    let prev = cam();
    let cur = cam_at([0.2, -3.0, 0.0], [0.2, 0.0, 0.0]);
    let ball = MotionBall {
        position: [0.3, 0.0, 0.1],
        velocity: [0.0; 3],
        radius: 0.0135,
    };
    let m = screen_motion_between(&prev, &cur, &ball, 1.0 / 60.0, 128, 128).unwrap();
    let a = project_px(&prev, ball.position, 128, 128).unwrap().0;
    let b = project_px(&cur, ball.position, 128, 128).unwrap().0;
    assert_eq!(m.displacement_px, [b[0] - a[0], b[1] - a[1]]);
    assert!(m.displacement_px[0] < -1.0);
    assert_eq!(m.center_px, b);
}

/// `None` behind either camera's near plane or on bad input.
#[test]
fn between_none_rules() {
    let prev = cam();
    let cur = cam_at([0.0, -8.0, 0.0], [0.0; 3]);
    // y = -4 is in front of `cur` (eye y = -8) but behind `prev` (eye y = -3).
    let ball = MotionBall {
        position: [0.0, -4.0, 0.0],
        velocity: [0.0; 3],
        radius: 0.01,
    };
    assert!(screen_motion_between(&cur, &cur, &ball, 0.01, 64, 64).is_some());
    assert!(screen_motion_between(&prev, &cur, &ball, 0.01, 64, 64).is_none());
    let ok = MotionBall {
        position: [0.0; 3],
        velocity: [0.0; 3],
        radius: 0.01,
    };
    assert!(screen_motion_between(&prev, &cur, &ok, 0.01, 64, 64).is_some());
    let nan = MotionBall {
        position: [f32::NAN, 0.0, 0.0],
        ..ok
    };
    assert!(screen_motion_between(&prev, &cur, &nan, 0.01, 64, 64).is_none());
    let inf = MotionBall {
        velocity: [f32::INFINITY, 0.0, 0.0],
        ..ok
    };
    assert!(screen_motion_between(&prev, &cur, &inf, 0.01, 64, 64).is_none());
}

/// Motion tags in the HDR attachment are private to a frame.
/// Reusing draw zero in a standalone scene must preserve ordinary RGBA.
#[cfg(feature = "gpu-tests")]
#[test]
fn motion_tags_do_not_escape_the_frame() {
    use crate::pbr::math::IDENTITY;
    use crate::pbr::{DrawItem, Environment, FrameDesc, MaterialKind, MeshGeometry};

    let Some(ctx) = crate::gpu::shared_context_for_tests("motion_tags_do_not_escape_the_frame")
    else {
        return;
    };
    let mut cfg = PostConfig::neutral();
    cfg.motion_blur = MotionBlurConfig {
        enabled: true,
        shutter_s: 1.0 / 60.0,
        samples: 24,
        max_length_px: 64.0,
    };
    let mut renderer = FrameRenderer::new(ctx, 128, 128, cfg).unwrap();
    let camera = cam();
    let sphere = renderer
        .pbr_mut()
        .upload_mesh(&MeshGeometry::uv_sphere(0.12, 48, 24))
        .unwrap();
    let mut ball = DrawItem::new(sphere, IDENTITY, MaterialKind::Rubber);
    ball.material.emissive = [0.9, 0.0, 0.0];
    let draws = [ball];
    let mut frame = FrameDesc::new(&camera, &[], &draws);
    frame.environment = Environment::BLACK;
    frame.clear = [0.0; 4];
    let moving = [SceneBall {
        draw: 0,
        position: [0.0; 3],
        velocity: [18.0, 0.0, 0.0],
        radius: 0.12,
    }];
    let mut other = ball;
    other.material.emissive = [0.0, 0.6, 0.0];
    let unrelated = [other];
    let mut plain = FrameDesc::new(&camera, &[], &unrelated);
    plain.environment = Environment::BLACK;
    plain.clear = [0.0, 0.0, 0.0, 0.25];

    renderer.step(ctx, &frame, &moving).unwrap();
    let standalone = renderer.pbr_mut().render_to_image(ctx, &plain).unwrap();
    assert!(standalone.at(64, 64)[1] > 0.5);
    assert_eq!(standalone.at(64, 64)[3], 1.0);
    assert_eq!(standalone.at(0, 0)[3], 0.25);

    let tagged = renderer.render(ctx, &frame, &moving).unwrap();
    assert!(tagged.hdr.pixels.iter().all(|p| p[3] == 1.0));
    assert!(tagged.hdr.at(78, 64)[0] < 0.01);
    assert!(tagged.ldr.at(78, 64)[0] > 20, "missing blur beyond ball");
    let again = renderer.pbr_mut().render_to_image(ctx, &plain).unwrap();
    assert_eq!(again.pixels, standalone.pixels);
    let untagged = renderer.render(ctx, &plain, &[]).unwrap();
    assert_eq!(untagged.hdr.pixels, standalone.pixels);
}

/// Chain level: history is used by `encode`, cleared by
/// `reset_camera_history` and `resize`, and not advanced by readbacks.
#[cfg(feature = "gpu-tests")]
#[test]
fn chain_camera_history() {
    let Some(ctx) = crate::gpu::shared_context_for_tests("chain_camera_history") else {
        return;
    };
    let (w, h) = (64u32, 64u32);
    let mut chain = PostChain::new(ctx, w, h, wgpu::TextureFormat::Rgba8Unorm).unwrap();
    let input = ctx.device().create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some("test hdr"),
        size: wgpu::Extent3d {
            width: w,
            height: h,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: crate::pbr::HDR_FORMAT,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let in_view = input.create_view(&wgpu::TextureViewDescriptor::default());
    let out = chain.output_view().clone();
    let shutter = chain.config().motion_blur.shutter_s;
    let prev = cam();
    let (dx, ball_v) = (0.4f32, 0.4 / shutter);
    let cur = cam_at([dx, -3.0, 0.0], [dx, 0.0, 0.0]);
    let balls = [MotionBall {
        position: [0.0; 3],
        velocity: [ball_v, 0.0, 0.0],
        radius: 0.25,
    }];
    let run = |chain: &mut PostChain, camera: &PbrCamera| {
        let mut enc = ctx.device().create_command_encoder(&Default::default());
        chain.encode(
            &mut enc,
            &in_view,
            &PostFrame {
                camera,
                balls: &balls,
            },
            &out,
        );
        ctx.queue().submit([enc.finish()]);
        chain.stats()
    };
    // First frame: current camera at both ends, so the ball blurs.
    assert_eq!(run(&mut chain, &prev).blurred_balls, 1);
    // Second frame follows the ball: no blur.
    assert_eq!(run(&mut chain, &cur).blurred_balls, 0);
    // After a reset the cut frame has no history and blurs again.
    chain.reset_camera_history();
    assert_eq!(run(&mut chain, &cur).blurred_balls, 1);
    // A readback does not advance history: with none stored it stays none.
    chain.reset_camera_history();
    chain
        .render_to_ldr(
            ctx,
            &in_view,
            &PostFrame {
                camera: &prev,
                balls: &balls,
            },
        )
        .unwrap();
    assert_eq!(run(&mut chain, &cur).blurred_balls, 1);
    // Resize clears it.
    run(&mut chain, &prev);
    assert_eq!(run(&mut chain, &cur).blurred_balls, 0);
    run(&mut chain, &prev);
    chain.resize(w, h).unwrap();
    assert_eq!(run(&mut chain, &cur).blurred_balls, 1);
}

#[cfg(all(feature = "gpu-tests", not(target_arch = "wasm32")))]
mod coverage;
#[cfg(all(feature = "gpu-tests", not(target_arch = "wasm32")))]
mod dither;

mod spec_kp233_upscale;
