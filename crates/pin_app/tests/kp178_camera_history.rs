//! REQ-CAM-005. Still readbacks have no previous camera.
#![cfg(feature = "gpu-tests")]
mod support;

use pin_app::orchestrator::{
    CameraPreset, CameraRig, MachineFrame, TableRenderOptions, TableRenderer, TableVisuals,
    validate_table,
};
use pin_core::{FrameStateSnapshot, schema::cabinet::CabinetGeometry};
use pin_render::gpu::{context_for_tests, wgpu};

#[test]
fn resting_ball_has_identical_pixels_after_different_views() {
    let ctx = context_for_tests("kp178_camera_history").expect("a GPU is required");
    let visuals = support::on_big_stack(|| {
        TableVisuals::of(&validate_table(support::greybox_bundle()).unwrap())
    });
    let cabinet = visuals
        .cabinet_geometry
        .clone()
        .unwrap_or_else(|| CabinetGeometry::default_preset().unwrap());
    let frame = MachineFrame::from_table(visuals.plan_bounds(), visuals.pitch_deg, &cabinet);
    let mut options = TableRenderOptions::default();
    options.post.motion_blur.enabled = true;
    let mut renderer = TableRenderer::new(
        &ctx,
        wgpu::TextureFormat::Rgba8Unorm,
        (400, 300),
        &visuals,
        options,
    )
    .unwrap();
    let mut snap = FrameStateSnapshot {
        ball_count: 1,
        ..Default::default()
    };
    snap.balls[0].position_m = [0.25, 0.48, 0.0135];
    let render = |r: &mut TableRenderer, preset| {
        r.set_camera(CameraRig::static_camera(&frame, preset, 4.0 / 3.0));
        r.render_to_image(&ctx, &[], &snap).unwrap().pixels
    };
    let expected = render(&mut renderer, CameraPreset::TopDown);
    for preset in [CameraPreset::LeftThreeQuarter, CameraPreset::FullMachine] {
        let other = render(&mut renderer, preset);
        assert!(expected != other);
        let actual = render(&mut renderer, CameraPreset::TopDown);
        assert_eq!(
            expected.iter().zip(&actual).filter(|(a, b)| a != b).count(),
            0,
            "after {preset:?}"
        );
    }
}
