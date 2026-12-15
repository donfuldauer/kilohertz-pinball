//! #467 / KP-199, SPEC §§5.1–5.2. Compare separate renderer and atlas lifetimes.
use super::*;
use pin_render::pbr::{
    KeyLight, MAX_LIGHTS, ShadowSettings, ShadowSphere, TextureImage, TextureWrap,
};

const COLOURS: [V3; 6] = [
    RED,
    GREEN,
    BLUE,
    [1.0, 1.0, 0.0],
    [1.0, 0.0, 1.0],
    [0.0, 1.0, 1.0],
];

// Inward-facing white panels 100 mm from the first ball. The floor
// extends beyond the side panels so it also crosses both ±X/-Z seams.
fn panel(quad: MeshId, face: usize) -> DrawItem {
    let axis = face / 2;
    let sign = if face.is_multiple_of(2) { 1.0 } else { -1.0 };
    let width = if face == 5 { 0.32 } else { 0.12 };
    let mut draw = card(quad, [0.0; 3], 1.0, BLACK);
    draw.material = MaterialParams::lambert([1.0; 3]);
    draw.model[..3].fill([0.0; 4]);
    draw.model[0][(axis + 1) % 3] = width;
    draw.model[1][(axis + 2) % 3] = -sign * width;
    draw.model[2][axis] = -sign * width;
    draw.model[3][axis] = sign * 0.1;
    draw
}

fn check_faces(map: &HdrImage, side: f32) {
    // The local lights move from -35 to +35 mm along their respective
    // walls. The opposite patch is outside their 40 mm range. The key
    // contributes at most 0.05 on any white Lambert receiver.
    for (face, colour) in COLOURS.iter().enumerate() {
        let mut ray = [0.0; 3];
        ray[face / 2] = if face.is_multiple_of(2) {
            100.0
        } else {
            -100.0
        };
        let tangent = (face / 2 + 1) % 3;
        ray[tangent] = side * 35.0;
        let pixel = sample(map, ray);
        for c in 0..3 {
            assert!(
                if colour[c] == 1.0 {
                    pixel[c] > 0.4
                } else {
                    pixel[c] < 0.1
                },
                "wrong light on face {face}: {pixel:?}"
            );
        }
        ray[tangent] *= -1.0;
        assert!(
            sample(map, ray)[..3].iter().all(|v| *v < 0.1),
            "stale light on face {face}"
        );
    }
    for x in [85.0, 115.0] {
        assert!(sample(map, [side * x, 0.0, -100.0])[0] > 0.2, "seam x={x}");
    }
    let mut stack = sample(map, [0.0, 0.0, -1.0]);
    if side > 0.0 {
        stack.swap(0, 1);
    }
    check_stack(stack);
}

#[test]
fn batched_cubes_match_immediate_faces_across_shadow_map_replacement() {
    let Some(ctx) = ctx() else { return };
    let run = |batched: bool| {
        let mut pbr = PbrRenderer::new(ctx, N, N).unwrap();
        let (sphere, quad) = upload(&mut pbr);
        let mut probes = OctahedralProbes::new(ctx, &pbr, ProbeConfig::default()).unwrap();
        let q = MeshGeometry::quad(1.0);
        let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
        let mesh = pbr
            .upload_mesh_data_uv(&q.positions, &q.normals, &uv, &q.indices)
            .unwrap();
        let tex = TextureImage {
            width: 1,
            height: 1,
            rgba8: &[0, 0, 255, 255],
            wrap: TextureWrap::Clamp,
        };
        let id = pbr.create_material_textures(None, Some(tex), 1.0).unwrap();
        let camera = PbrCamera::look_at(
            [0.0; 3],
            [0.0, 0.0, -1.0],
            [0.0, 1.0, 0.0],
            core::f32::consts::FRAC_PI_2,
            1.0,
            0.005,
            1.0,
        );
        pbr.set_key_light(Some(KeyLight {
            direction: [0.0, 0.0, -1.0],
            color: [1.0; 3],
            irradiance: 0.05 * core::f32::consts::PI,
            center: [0.0; 3],
            radius: 0.3,
        }));
        pbr.set_contact_spheres(&[ShadowSphere {
            center: [0.0, 0.0, BALL_R - 0.1],
            radius: BALL_R,
        }]);
        let balls = [0, 1].map(|draw| ReflectiveBall {
            draw,
            position: [-0.04 * draw as f32, -0.04 * draw as f32, 0.04 * draw as f32],
            radius: BALL_R,
        });
        let mut results = Vec::new();
        for (count, side, map_size) in [(1, -1.0, 512), (2, 1.0, 1024)] {
            let balls = &balls[..count];
            pbr.set_shadow_settings(ShadowSettings {
                enabled: true,
                contact_shadows: true,
                map_size,
                ..ShadowSettings::OFF
            });
            assert_eq!(pbr.shadow_map_size(), Some(map_size));
            let floor = [panel(quad, 5)];
            let main = dark_frame(&camera, &[], &floor);
            let before = pbr.render_to_image(ctx, &main).unwrap();
            assert!(before.at(32, 32)[0] < 0.035 && before.at(12, 32)[0] > 0.045);

            let mut draws: Vec<_> = balls
                .iter()
                .map(|b| {
                    DrawItem::new(
                        sphere,
                        scale_translation(1.0, b.position),
                        MaterialKind::ChromeSteel,
                    )
                })
                .collect();
            let mut lights = Vec::new();
            for (face, colour) in COLOURS.into_iter().enumerate() {
                let wall = panel(quad, face);
                let [x, y, z, _] = wall.model[3];
                let mut p = [x, y, z].map(|v| v * 0.78);
                p[(face / 2 + 1) % 3] = side * 0.035;
                lights.push(PointLight::new(p, colour, 0.003, 0.04));
                draws.push(wall);
            }
            lights.push(PointLight::new(
                [side * 0.1, 0.0, -0.075],
                [1.0; 3],
                0.004,
                0.045,
            ));
            if count == 1 {
                // Put pressure on every cluster, then overflow the light budget.
                lights.resize(MAX_LIGHTS, PointLight::new([0.0; 3], RED, 1e-9, 50.0));
                lights.push(PointLight::new([0.0; 3], GREEN, 1.0, 50.0));
            }
            for (z, colour) in [(-0.055 - side * 0.01, RED), (-0.055 + side * 0.01, GREEN)] {
                let mut pane = card(quad, [0.0, 0.0, z], 0.018, colour);
                pane.transparent = true;
                pane.material.transmission = 0.5;
                draws.push(pane);
            }
            draws.push(card(
                mesh,
                [0.0, 0.0, -0.08],
                0.026,
                if count == 1 { BLUE } else { BLACK },
            ));
            let frame = dark_frame(&camera, &lights, &draws);
            let mut bindings = vec![None; draws.len()];
            *bindings.last_mut().unwrap() = Some(id);
            let materials = (count == 2).then_some(bindings.as_slice());
            if batched && count == 2 {
                let stats = (probes.stats(), pbr.stats());
                let mut bad = bindings.clone();
                bad[0] = Some(id); // non-UV sphere
                for invalid in [&bad[..], &bindings[1..]] {
                    assert!(
                        probes
                            .prepare_cube_with_submit(
                                ctx,
                                &mut pbr,
                                &frame,
                                Some(invalid),
                                balls,
                                &mut |_| panic!("invalid binding submitted")
                            )
                            .is_err()
                    );
                    assert_eq!((probes.stats(), pbr.stats()), stats);
                }
            }
            let mut calls = 0usize;
            let mut submit = |cmd| {
                ctx.queue().submit([cmd]);
                calls += 1;
            };
            if batched {
                probes.prepare_cube_with_submit(
                    ctx,
                    &mut pbr,
                    &frame,
                    materials,
                    balls,
                    &mut submit,
                )
            } else if let Some(ids) = materials {
                probes.prepare_textured_with_submit(ctx, &mut pbr, &frame, ids, balls, &mut submit)
            } else {
                probes.prepare_with_submit(ctx, &mut pbr, &frame, balls, &mut submit)
            }
            .unwrap();
            assert_eq!(calls, count * if batched { 1 } else { 6 });
            assert_eq!(probes.stats().last_frame_updates as usize, count);
            assert_eq!(pbr.stats().lights_rejected, 6);
            let maps: Vec<_> = (0..count)
                .map(|i| probes.read_probe(ctx, i).unwrap())
                .collect();
            check_faces(&maps[probes.draw_layers()[0] as usize], side);
            if count == 2 {
                // From ball two at (-40,-40,40) mm, the -X panel's
                // green spot is at (-100,35,0). A reused eye misses it.
                let second = &maps[probes.draw_layers()[1] as usize];
                assert!(sample(second, [-60.0, 75.0, -40.0])[1] > 0.4);
            }
            let counters = (
                pbr.stats(),
                probes.stats(),
                probes.scheduler().last_updates().to_vec(),
                probes.scheduler().ages().to_vec(),
                probes.draw_layers().to_vec(),
            );
            let after = pbr.render_to_image(ctx, &main).unwrap();
            assert!(before == after, "main view changed after capture");
            results.push((counters, maps, after));
        }
        results
    };
    let legacy = run(false);
    let batched = run(true);
    for (i, ((stats, maps, main), (actual, cubes, image))) in
        legacy.iter().zip(&batched).enumerate()
    {
        assert_eq!(stats, actual, "state differs on frame {i}");
        assert!(maps == cubes, "probe atlas differs on frame {i}");
        assert!(main == image, "main image differs on frame {i}");
    }
}
