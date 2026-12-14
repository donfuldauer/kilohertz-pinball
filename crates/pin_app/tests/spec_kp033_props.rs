//! #114 KP-033 spec tests (Independent Tester): properties of the drawn
//! machine (SPEC §7.1 REQ-VIEW-001, REQ-VIEW-005; §7.3 REQ-CAB-001,
//! REQ-CAB-003). Behind `gpu-tests` with the rest of the KP-033 spec tests
//! (the cabinet-alignment properties need no GPU; the flipper-angle
//! property renders on a real adapter and never skips: PIN_REQUIRE_GPU=1).
#![cfg(feature = "gpu-tests")]

mod spec_kp033_support;

use pin_app::orchestrator::{CameraPreset, CameraRig, MachineFrame};
use pin_core::schema::cabinet::{CabinetGeometry, preset_ids};
use proptest::prelude::*;
use spec_kp033_support::*;

/// REQ-CAB-001, REQ-VIEW-001: the grey box's generated cabinet
/// (`classic_standard`) meets every `MachineFrame` box face within 1 mm
/// under the anchor that fixes the face (`alignment_failures`), and the
/// accepted placements put the levelers on the floor or the playfield's
/// front edge at 0.80 m.
#[test]
fn req_cab_001_greybox_cabinet_aligns_with_machine_frame() {
    let t = greybox();
    let f = frame_of(&t.visuals);
    let g = default_geometry();
    let cab = Cabinet::default_cabinet();
    let fails = alignment_failures(&f, cab, &g, 1e-3);
    let a = Anchors::of(&f, cab, &g);
    println!("[kp033_spec] anchors {a:?}");
    assert!(fails.is_empty(), "alignment:\n{}", fails.join("\n"));
    // Front-anchored on the floor: the lowest cabinet point is at z = 0.
    let (lo, _) = cab.moved(a.front_floor).bounds_where(|_| true);
    assert!(lo[2].abs() < 1e-3, "lowest cabinet point at z = {}", lo[2]);
    // The body's front face is `mount.inset` in front of the playfield's
    // front edge (room y = 0).
    let (blo, _) = cab.moved(a.front_floor).bounds_where(is_body);
    assert!(
        (blo[1] + f64::from(g.mount.inset) * 1e-3).abs() < 1e-3,
        "body front face at room y = {} (want -{} mm)",
        blo[1],
        g.mount.inset
    );
    assert!((playfield_front_height(&f) - 0.80).abs() < 1e-4);
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    /// REQ-CAB-001, REQ-CAB-003: for a random shipped cabinet preset (and a
    /// random playfield pitch of 3..8 degrees on the grey box's plan), the
    /// generated cabinet's nodes meet the preset's `MachineFrame` boxes
    /// within 1 mm (`alignment_failures`), and the frame is finite.
    #[test]
    fn req_cab_001_any_preset_aligns_with_machine_frame(idx in 0usize..64, pitch in 3.0f32..8.0) {
        let ids = preset_ids();
        prop_assume!(!ids.is_empty());
        let id = ids[idx % ids.len()];
        let g = CabinetGeometry::preset(id).unwrap_or_else(|e| panic!("preset {id}: {e}"));
        let cab = Cabinet::generate(&g);
        let plan = greybox().visuals.plan_bounds();
        let f = MachineFrame::from_table(plan, pitch, &g);
        for b in [f.cabinet_box, f.backbox_box, f.left_side, f.right_side] {
            prop_assert!(b.0.iter().chain(&b.1).all(|v| v.is_finite()));
        }
        let fails = alignment_failures(&f, &cab, &g, 1e-3);
        prop_assert!(fails.is_empty(), "preset {} pitch {}:\n{}", id, pitch, fails.join("\n"));
    }
}

/// Pure-black pixels of an image.
fn black_px(img: &pin_render::displays::RgbaImage) -> usize {
    img.pixels.chunks(4).filter(|p| p[..3] == [0, 0, 0]).count()
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 8, ..ProptestConfig::default() })]

    /// REQ-VIEW-005, REQ-VIEW-001: for random finite flipper angles in
    /// [-1.5, 1.5] rad and coil states, `TableVisuals::of` + the draw never
    /// produce a non-finite pixel: every pixel is opaque, and the image has
    /// no more pure-black pixels (where a NaN or infinity lands after the
    /// post chain) than the rest frame plus 0.5 % of the image.
    #[test]
    fn req_view_005_random_flipper_states_render_finite(
        angles in proptest::array::uniform3(-1.5f32..1.5),
        coils in proptest::array::uniform3(any::<bool>()),
    ) {
        let ctx = gpu();
        let t = greybox();
        let (w, h) = (192u32, 108u32);
        let f = frame_of(&t.visuals);
        let cam = CameraRig::static_camera(&f, CameraPreset::Standard, w as f32 / h as f32);
        let mut r = renderer(ctx, &t.visuals, (w, h));
        let base = render_settled(ctx, &mut r, cam, &t.snap);
        let mut s = t.snap;
        for i in 0..usize::from(s.flipper_count).min(3) {
            s.flippers[i].angle_rad = angles[i];
            s.flippers[i].coil_energised = coils[i];
        }
        let img = render_settled(ctx, &mut r, cam, &s);
        let not_opaque = img.pixels.chunks(4).filter(|p| p[3] != 255).count();
        prop_assert_eq!(not_opaque, 0);
        let (b0, b1) = (black_px(&base), black_px(&img));
        prop_assert!(
            b1 <= b0 + (w * h) as usize / 200,
            "{} pure-black px with angles {:?} coils {:?} (rest frame: {})", b1, angles, coils, b0
        );
    }
}
