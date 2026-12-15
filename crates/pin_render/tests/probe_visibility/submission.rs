//! #467 / KP-199, SPEC §§5.1–5.2. Public submit hooks and capture lifetimes.
use super::*;
use pin_render::pbr::{KeyLight, MAX_LIGHTS, ShadowSettings, ShadowSphere};

#[test]
fn immediate_submissions_see_live_texture_writes_per_face_and_ball() {
    let Some(ctx) = ctx() else { return };
    let mut pbr = PbrRenderer::new(ctx, N, N).unwrap();
    let (sphere, _) = upload(&mut pbr);
    let mut probes = OctahedralProbes::new(ctx, &pbr, ProbeConfig::default()).unwrap();
    let shell = MeshGeometry::uv_sphere(0.4, 16, 8);
    let uv: Vec<_> = shell.positions.iter().map(|p| [p[0], p[1]]).collect();
    let mesh = pbr
        .upload_mesh_data_uv(&shell.positions, &shell.normals, &uv, &shell.indices)
        .unwrap();
    let live = ctx.device().create_texture(&wgpu::TextureDescriptor {
        label: None,
        size: wgpu::Extent3d {
            width: 1,
            height: 1,
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    let id = pbr
        .create_material_textures_external_emissive(&live.create_view(&Default::default()), 1.0)
        .unwrap();
    // The neighbour lies on a diagonal, leaving all six axes unobstructed.
    let balls = [0, 1].map(|draw| ReflectiveBall {
        draw,
        position: [0.08 * draw as f32, 0.08 * draw as f32, 0.0],
        radius: BALL_R,
    });
    let [a, b] = balls.map(|ball| {
        DrawItem::new(
            sphere,
            scale_translation(1.0, ball.position),
            MaterialKind::ChromeSteel,
        )
    });
    let draws = [a, b, card(mesh, [0.0; 3], 1.0, BLACK)];
    let camera = insert_camera();
    let frame = dark_frame(&camera, &[], &draws);
    let initial = (probes.stats(), pbr.stats());
    for bad in [&[None][..], &[Some(id), None, None]] {
        let result =
            probes.prepare_textured_with_submit(ctx, &mut pbr, &frame, bad, &balls, &mut |_| {
                panic!("invalid binding reached submission")
            });
        assert!(result.is_err());
        assert_eq!((probes.stats(), pbr.stats()), initial);
    }

    // Queue one distinct 1x1 emissive texel immediately before each face.
    // Six directions in face_basis order. Rotate the palette for ball two.
    let colours = [
        RED,
        GREEN,
        BLUE,
        [1.0, 1.0, 0.0],
        [1.0, 0.0, 1.0],
        [0.0, 1.0, 1.0],
    ];
    let mut calls = 0usize;
    probes
        .prepare_textured_with_submit(
            ctx,
            &mut pbr,
            &frame,
            &[None, None, Some(id)],
            &balls,
            &mut |cmd| {
                let [r, g, b] = colours[(calls + calls / 6) % 6].map(|c| (255.0 * c) as u8);
                ctx.queue().write_texture(
                    live.as_image_copy(),
                    &[r, g, b, 255],
                    Default::default(),
                    live.size(),
                );
                ctx.queue().submit([cmd]);
                calls += 1;
            },
        )
        .unwrap();
    assert_eq!(calls, 12);
    assert_eq!(probes.scheduler().last_updates(), &[0, 1]);
    assert_eq!(probes.stats().total_updates, 2);
    assert_eq!(pbr.stats().frames, 12);
    for slot in 0..2 {
        let map = probes.read_probe(ctx, slot).unwrap();
        for face in 0..6 {
            let mut ray = [0.0; 3];
            ray[face / 2] = if face % 2 == 0 { 1.0 } else { -1.0 };
            expect_colour(&map, ray, colours[(face + slot) % 6]);
        }
    }
    // Same draws on the untextured entry point must lose the live emission.
    probes.prepare(ctx, &mut pbr, &frame, &balls).unwrap();
    for slot in 0..2 {
        expect_colour(
            &probes.read_probe(ctx, slot).unwrap(),
            [0.0, 0.0, 1.0],
            BLACK,
        );
    }
}

#[test]
fn consecutive_captures_refresh_draws_lights_and_shadow_inputs() {
    let Some(ctx) = ctx() else { return };
    let mut pbr = PbrRenderer::new(ctx, N, N).unwrap();
    let (sphere, quad) = upload(&mut pbr);
    let mut probes = OctahedralProbes::new(ctx, &pbr, ProbeConfig::default()).unwrap();
    let ball = ReflectiveBall {
        draw: 0,
        position: [0.0; 3],
        radius: BALL_R,
    };
    let camera = PbrCamera::look_at(
        ball.position,
        [0.0, 0.0, -1.0],
        [0.0, 1.0, 0.0],
        core::f32::consts::FRAC_PI_2,
        1.0,
        0.005,
        1.0,
    );
    let mut floor = card(quad, [0.0, 0.0, -0.1], 0.3, BLACK);
    floor.material = MaterialParams::lambert([1.0; 3]);
    let main = dark_frame(&camera, &[], std::slice::from_ref(&floor));
    pbr.set_shadow_settings(ShadowSettings {
        enabled: true,
        contact_shadows: true,
        map_size: 256,
        ..ShadowSettings::OFF
    });
    let pane = |z, colour| {
        let mut draw = card(quad, [0.0, 0.0, z], 0.036, colour);
        draw.transparent = true;
        draw.material.transmission = 0.5;
        draw
    };
    for (i, side) in [-1.0, 1.0].into_iter().enumerate() {
        let x = side * 0.06;
        let level = if i == 0 { 1.0 } else { 0.5 };
        pbr.set_key_light(Some(KeyLight {
            direction: [0.0, 0.0, -1.0],
            color: BLUE,
            irradiance: core::f32::consts::PI * level,
            center: [0.0; 3],
            radius: 0.3,
        }));
        pbr.set_contact_spheres(&[ShadowSphere {
            center: [x, 0.0, -0.1 + BALL_R],
            radius: BALL_R,
        }]);
        // At 100 mm depth, ±60 mm projects to columns 12 and 51.
        let before = pbr.render_to_image(ctx, &main).unwrap();
        let (dark, lit) = if i == 0 { (12, 51) } else { (51, 12) };
        assert!(before.at(lit, 32)[2] > 0.9 * level);
        assert!(before.at(dark, 32)[2] < 0.7 * level);

        let mut lamp = card(quad, [0.0, 0.0, 0.08], 0.06, BLACK);
        let colour = [RED, GREEN][i];
        lamp.material = MaterialParams {
            lamp_emissive: 1.0,
            ..MaterialParams::lambert(colour)
        };
        lamp.emission = level;
        let draws = [
            DrawItem::new(sphere, IDENTITY, MaterialKind::ChromeSteel),
            floor,
            lamp,
            pane(-0.06 - side * 0.01, RED),
            pane(-0.06 + side * 0.01, GREEN),
        ];
        let mut lights = vec![PointLight::new([x, 0.0, -0.07], RED, 0.003, 0.05)];
        if i == 0 {
            lights.resize(MAX_LIGHTS, PointLight::new([10.0; 3], BLUE, 1.0, 0.01));
            lights.push(PointLight::new([x, 0.0, -0.07], GREEN, 1.0, 0.05));
        }
        let frame = dark_frame(&camera, &lights, &draws);
        let mut calls = 0;
        probes
            .prepare_with_submit(ctx, &mut pbr, &frame, &[ball], &mut |cmd| {
                ctx.queue().submit([cmd]);
                calls += 1;
            })
            .unwrap();
        assert_eq!(calls, 6);
        assert_eq!(probes.stats().total_updates, i as u64 + 1);
        let stats = pbr.stats();
        assert_eq!(stats.frames, 7 + 8 * i as u64);
        assert_eq!(stats.draws_skipped, 0);
        assert_eq!(stats.frame_lights, lights.len().min(MAX_LIGHTS) as u32);
        assert_eq!(stats.frame_lights_rejected, u64::from(i == 0));
        assert_eq!(stats.lights_rejected, 6);
        let map = probes.read_probe(ctx, 0).unwrap();
        expect_colour(&map, [0.0, 0.0, 1.0], colour.map(|c| c * level));
        // Red is nearer on the first frame, green on the second.
        let mut stack = sample(&map, [0.0, 0.0, -1.0]);
        if i == 1 {
            stack.swap(0, 1);
        }
        check_stack(stack);
        // Probe key lighting is unshadowed. Only the accepted red point
        // light adds to the Lambert floor, on the side of the contact.
        let [r, g, b, _] = sample(&map, [x, 0.0, -0.1]);
        assert!(
            r > 0.1 && g < 0.001 && (b - level).abs() < 0.01,
            "{r} {g} {b}"
        );
        expect_colour(&map, [-x, 0.0, -0.1], [0.0, 0.0, level]);
        assert!(
            before == pbr.render_to_image(ctx, &main).unwrap(),
            "main shadow state changed"
        );
    }
}
