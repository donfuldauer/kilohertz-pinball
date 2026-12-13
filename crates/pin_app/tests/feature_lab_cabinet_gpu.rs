//! KP-041, REQ-VIS-002. Observe the actual cabinet texture in the PBR scene.
//! No separate display or picture-in-picture route participates in this test.
#![cfg(feature = "gpu-tests")]

mod feature_lab_support;
use feature_lab_support::{bundle, on_big_stack};
use pin_app::orchestrator::{
    BACKBOX_TRANSLITE_NODE, TableRenderOptions, TableRenderer, TableVisuals, load_checked,
    validate_table,
};
use pin_core::snapshot::BallState;
use pin_render::gpu::{context_for_tests, wgpu};
use pin_render::pbr::math::{PbrCamera, mul, transform_point};
use pin_render::post::PostConfig;
use pin_sim::SimConfig;

#[test]
fn moving_a_layer_four_ball_changes_the_in_world_translite() {
    on_big_stack(|| {
        let gpu = context_for_tests("feature_lab_cabinet_gpu").expect("GPU");
        let checked = validate_table(bundle()).unwrap();
        let sim = load_checked(&checked, SimConfig::default()).unwrap();
        let visuals = TableVisuals::of(&checked);
        let mut r = TableRenderer::new(
            &gpu,
            wgpu::TextureFormat::Rgba8Unorm,
            (960, 720),
            &visuals,
            TableRenderOptions {
                post: PostConfig::neutral(),
                ..Default::default()
            },
        )
        .unwrap();
        let node = visuals
            .cabinet_meshes
            .iter()
            .find(|m| m.name == BACKBOX_TRANSLITE_NODE)
            .unwrap();
        let m = mul(&visuals.room_from_cabinet().unwrap(), &node.model);
        let mut center = [0.0; 3];
        for &p in &node.positions {
            let q = transform_point(&m, p);
            for i in 0..3 {
                center[i] += q[i] / node.positions.len() as f32;
            }
        }
        let mut eye = center;
        eye[1] -= 1.15;
        r.set_camera(PbrCamera::look_at(
            eye,
            center,
            [0.0, 0.0, 1.0],
            30.0_f32.to_radians(),
            4.0 / 3.0,
            0.02,
            50.0,
        ));
        let mut snap = *sim.snapshot();
        snap.push_ball(BallState {
            layer: 4,
            position_m: [0.157, 0.937, 0.28],
            ..Default::default()
        });
        let left = r.render_to_image(&gpu, &[], &snap).unwrap();
        let first = r.backbox_redraw_counts().0;
        snap.tick += 1;
        assert!(!r.update_backbox_displays(&snap).0, "unchanged scene");
        snap.tick += 1;
        snap.balls[0].position_m[0] += 0.20;
        let right = r.render_to_image(&gpu, &[], &snap).unwrap();
        assert_eq!(r.backbox_redraw_counts().0, first + 1);
        let mut changed = [0; 2];
        for (i, (a, b)) in left
            .pixels
            .chunks_exact(4)
            .zip(right.pixels.chunks_exact(4))
            .enumerate()
        {
            if (0..3).any(|j| a[j].abs_diff(b[j]) > 8) {
                changed[usize::from(i % 960 >= 480)] += 1;
            }
        }
        assert!(
            changed.iter().all(|&n| n > 20),
            "left and right ball footprints: {changed:?}"
        );
    });
}
