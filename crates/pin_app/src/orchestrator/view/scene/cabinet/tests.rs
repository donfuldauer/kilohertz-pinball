//! GPU-free tests of the cabinet view (#114 KP-033).

use super::*;
use crate::orchestrator::table::{CabinetSource, load_cabinet, load_glb_bytes, stored_zip};
use crate::orchestrator::view::MachineFrame;
use crate::orchestrator::view::camera::room_from_plan;
use crate::orchestrator::view::scene::{ROOM_FLOOR_SIZE_M, ROOM_WALL_GAP_M, room_geometry};
use pin_assets::Vfs;
use pin_core::FlipperId;
use pin_core::schema::cabinet::{CabinetManifest, playfield_attitude, preset_ids};
use pin_core::snapshot::{FlipperState, MeshTransform};
use pin_render::pbr::math::transform_point;
use pin_tablegen::cabinet::{NODE_NAMES, generate_cabinet};
use proptest::prelude::*;

fn preset(id: &str) -> CabinetGeometry {
    CabinetGeometry::preset(id).expect("preset")
}

fn vfs(files: &[(&str, &[u8])]) -> Vfs {
    Vfs::from_zip_bytes(stored_zip(files).unwrap(), pin_assets::ZipLimits::default()).unwrap()
}

fn generated(g: &CabinetGeometry) -> GltfScene {
    load_glb_bytes("cabinet.glb", &generate_cabinet(g).unwrap().glb).unwrap()
}

fn no_files(f: &str) -> Result<Vec<u8>, String> {
    Err(format!("{f}: not in the bundle"))
}

/// Room-frame box of the named nodes' vertices.
fn room_box(meshes: &[VisualMesh], m: &Mat4, pick: impl Fn(&str) -> bool) -> ([f32; 3], [f32; 3]) {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for v in meshes.iter().filter(|v| pick(&v.name)) {
        let w = pin_render::pbr::math::mul(m, &v.model);
        for &p in &v.positions {
            let q = transform_point(&w, p);
            for k in 0..3 {
                lo[k] = lo[k].min(q[k]);
                hi[k] = hi[k].max(q[k]);
            }
        }
    }
    (lo, hi)
}

fn png(w: u32, h: u32, rgba: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    image::ImageEncoder::write_image(
        image::codecs::png::PngEncoder::new(&mut out),
        rgba,
        w,
        h,
        image::ExtendedColorType::Rgba8,
    )
    .unwrap();
    out
}

/// REQ-CAB-001 / REQ-CAB-004: without `cabinet.toml` or `cabinet.glb` the
/// table gets the generated `classic_standard` cabinet, every node of
/// `NODE_NAMES` that has a mesh.
#[test]
fn req_cab_001_source_none_is_the_generated_default_preset() {
    let mut w = Vec::new();
    let CabinetSource { geometry, scene } = load_cabinet(&vfs(&[("x.txt", b"x")]), &mut w);
    assert!(w.is_empty(), "{w:?}");
    assert_eq!(geometry.as_ref(), Some(&preset("classic_standard")));
    let scene = scene.expect("generated model");
    let names: Vec<&str> = scene.meshes.iter().map(|m| m.name.as_str()).collect();
    assert_eq!(
        names,
        NODE_NAMES.to_vec(),
        "every node has a mesh (two grilles)"
    );
}

/// REQ-CAB-003: a `cabinet.toml` is resolved against its preset and the
/// model generated from it.
#[test]
fn req_cab_003_source_toml_generates_its_geometry() {
    let toml = b"schema_version = 1\npreset = \"classic_widebody\"\n[mount]\ninset = 40.0\n";
    let mut w = Vec::new();
    let src = load_cabinet(&vfs(&[("cabinet.toml", toml)]), &mut w);
    assert!(w.is_empty(), "{w:?}");
    let g = src.geometry.unwrap();
    assert_eq!((g.body.width, g.mount.inset), (630.0, 40.0));
    let meshes = cabinet_meshes(&src.scene.unwrap(), &g, &no_files, &mut Vec::new(), &mut w);
    let (lo, hi) = room_box(&meshes, &IDENTITY, |n| n.starts_with("cabinet.body."));
    assert!(
        (lo[0] + 0.315).abs() < 1e-3 && (hi[0] - 0.315).abs() < 1e-3,
        "{lo:?} {hi:?}"
    );
}

/// REQ-CAB-001: a bundle's own `cabinet.glb` wins over the generated one.
#[test]
fn req_cab_001_source_bundle_glb_wins() {
    let wide = generate_cabinet(&preset("classic_widebody")).unwrap().glb;
    let mut w = Vec::new();
    let src = load_cabinet(&vfs(&[("cabinet.glb", &wide)]), &mut w);
    assert!(w.is_empty(), "{w:?}");
    let g = src.geometry.unwrap();
    assert_eq!(g.body.width, 560.0, "geometry: the default preset");
    let meshes = cabinet_meshes(&src.scene.unwrap(), &g, &no_files, &mut Vec::new(), &mut w);
    let (lo, _) = room_box(&meshes, &IDENTITY, |n| n.starts_with("cabinet.body."));
    assert!(
        (lo[0] + 0.315).abs() < 1e-3,
        "the bundle's widebody model: {lo:?}"
    );
}

/// REQ-CAB-001: an invalid `cabinet.toml` or `cabinet.glb` is a warning,
/// never a panic: no cabinet is drawn.
#[test]
fn req_cab_001_source_invalid_is_a_warning() {
    for bad in [
        &b"schema_version = 1\npreset = \"nope\"\n"[..],
        b"\xff\xfe",
        b"[body]\nwidth = -1\n",
    ] {
        let mut w = Vec::new();
        let src = load_cabinet(&vfs(&[("cabinet.toml", bad)]), &mut w);
        assert!(src.geometry.is_none() && src.scene.is_none());
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("cabinet.toml"), "{w:?}");
    }
    let mut w = Vec::new();
    let src = load_cabinet(&vfs(&[("cabinet.glb", b"glTF not really")]), &mut w);
    assert!(src.geometry.is_some() && src.scene.is_none());
    assert_eq!(w.len(), 1, "{w:?}");
    assert!(w[0].contains("cabinet.glb"), "{w:?}");
}

/// The plan of a playfield that fills `g`'s glass (table frame), so the
/// machine frame's front- and rear-anchored boxes describe one rigid
/// cabinet.
fn glass_plan(g: &CabinetGeometry) -> ([f32; 2], [f32; 2]) {
    let w = 0.5 * g.glass_panel.width * 1e-3 * 0.9;
    ([-w, 0.0], [w, g.glass_panel.length * 1e-3])
}

fn within(a: ([f32; 3], [f32; 3]), b: ([f32; 3], [f32; 3]), axes: &[usize], tol: f32) -> bool {
    axes.iter()
        .all(|&k| (a.0[k] - b.0[k]).abs() <= tol && (a.1[k] - b.1[k]).abs() <= tol)
}

/// REQ-VIEW-001 / REQ-CAB-001: for each preset the drawn cabinet (through
/// `room_from_cabinet`) coincides with `MachineFrame::from_table` within
/// 1 mm on every face of the body box, the backbox box and the side panels.
#[test]
fn req_view_001_cabinet_transform_matches_the_machine_frame() {
    assert_eq!(preset_ids().len(), 3);
    for id in preset_ids() {
        let g = preset(id);
        let pitch = playfield_attitude(&g).pitch_deg() as f32;
        let frame = MachineFrame::from_table(glass_plan(&g), pitch, &g);
        let m = room_from_cabinet(&g);
        let meshes = cabinet_meshes(
            &generated(&g),
            &g,
            &no_files,
            &mut Vec::new(),
            &mut Vec::new(),
        );
        // Across and along: the body panels; up: the body with its legs
        // (on the floor) and the rails and lockdown bar on top (the rails'
        // rounded profile overhangs the side walls across).
        let walls = |n: &str| n.starts_with("cabinet.body.");
        let body = |n: &str| {
            walls(n)
                || n.starts_with("cabinet.leg.")
                || n.starts_with("cabinet.rail.")
                || n == "cabinet.lockdown_bar"
        };
        let xy = room_box(&meshes, &m, walls);
        let z = room_box(&meshes, &m, body);
        assert!(
            within(xy, frame.cabinet_box, &[0, 1], 1e-3),
            "{id} body {xy:?} vs {:?}",
            frame.cabinet_box
        );
        assert!(
            within(z, frame.cabinet_box, &[2], 1e-3),
            "{id} body {z:?} vs {:?}",
            frame.cabinet_box
        );
        let bb = |n: &str| {
            matches!(
                n,
                "cabinet.backbox.shell"
                    | "cabinet.backbox.speaker_panel"
                    | "cabinet.backbox.translite_frame"
            )
        };
        let drawn = room_box(&meshes, &m, bb);
        assert!(
            within(drawn, frame.backbox_box, &[0, 1, 2], 1e-3),
            "{id} backbox {drawn:?} vs {:?}",
            frame.backbox_box
        );
        for (node, side) in [
            ("cabinet.body.side_left", frame.left_side),
            ("cabinet.body.side_right", frame.right_side),
        ] {
            let drawn = room_box(&meshes, &m, |n| n == node);
            assert!(
                within(drawn, side, &[0, 1], 1e-3),
                "{id} {node} {drawn:?} vs {side:?}"
            );
            assert!(
                (drawn.0[2] - side.0[2]).abs() <= 1e-3,
                "{id} {node} bottom {drawn:?} vs {side:?}"
            );
        }
        // The playfield's front-edge centre is where the renderer puts it.
        let pf = transform_point(
            &m,
            [
                g.mount.offset_x * 1e-3,
                g.mount.inset * 1e-3,
                (g.floor_height_mm(0.0, f64::from(g.mount.inset), f64::from(g.mount.height)) * 1e-3)
                    as f32,
            ],
        );
        assert!(
            pf.iter()
                .zip([0.0, 0.0, 0.8])
                .all(|(a, b)| (a - b).abs() < 1e-5),
            "{pf:?}"
        );
    }
}

/// REQ-VIEW-004: the room contains every preset's cabinet: on the floor,
/// inside the floor square and in front of the back wall.
#[test]
fn req_view_004_room_contains_the_cabinet() {
    for id in preset_ids() {
        let g = preset(id);
        let plan = glass_plan(&g);
        let pitch = playfield_attitude(&g).pitch_deg() as f32;
        let t = room_from_plan(pitch, plan);
        let bounds = ([plan.0[0], plan.0[1], -0.02], [plan.1[0], plan.1[1], 0.1]);
        let room = room_geometry(&t, bounds);
        let meshes = cabinet_meshes(
            &generated(&g),
            &g,
            &no_files,
            &mut Vec::new(),
            &mut Vec::new(),
        );
        let (lo, hi) = room_box(&meshes, &room_from_cabinet(&g), |_| true);
        assert!(
            lo[2].abs() < 1e-4,
            "{id}: the levelers stand on the floor ({lo:?})"
        );
        let fx = room.floor.positions.iter().map(|p| p[0]);
        let (x0, x1) = (
            fx.clone().fold(f32::MAX, f32::min),
            fx.fold(f32::MIN, f32::max),
        );
        assert!(x0 < lo[0] - 1.0 && x1 > hi[0] + 1.0 && x1 - x0 == ROOM_FLOOR_SIZE_M);
        let wall_y = room.wall.positions[0][1];
        assert!(
            hi[1] < wall_y - 0.5,
            "{id}: cabinet rear {} vs wall {wall_y}",
            hi[1]
        );
        let back = transform_point(&t, [0.0, plan.1[1], 0.0])[1];
        assert!((wall_y - back - ROOM_WALL_GAP_M).abs() < 1e-5);
    }
}

/// REQ-CAB-002: the material → kit-ID mapping and the `[art]` override.
#[test]
fn req_cab_002_art_mapping_and_override() {
    let mut g = preset("classic_standard");
    assert_eq!(
        art_file("cabinet.side_left", &g),
        Some(("art/cabinet/side_left.png", false))
    );
    assert_eq!(
        art_file("cabinet.backbox.speaker_panel", &g),
        Some(("art/backbox/speaker_panel.png", false))
    );
    assert_eq!(art_file("cabinet.glass", &g), None);
    assert_eq!(art_file("cabinet.body", &g), None);
    g.art
        .insert("img_cabinet_side_left".into(), "my/side.png".into());
    g.art.insert("cabinet.front".into(), "my/front.png".into());
    assert_eq!(
        art_file("cabinet.side_left", &g),
        Some(("my/side.png", true))
    );
    assert_eq!(art_file("cabinet.front", &g), Some(("my/front.png", true)));
    // Every mapped material exists in the generator's list.
    for (m, ..) in CABINET_ART_MAP {
        assert!(pin_tablegen::cabinet::MATERIAL_NAMES.contains(&m), "{m}");
    }
}

/// REQ-CAB-002: kit art is bound to the meshes of its material (white
/// base colour: the art is the albedo); an `[art]` override's file is read
/// instead; each file is decoded once.
#[test]
fn req_cab_002_art_binds_to_its_material() {
    let mut g = preset("classic_standard");
    g.art
        .insert("img_cabinet_front".into(), "custom/front.png".into());
    let red = png(2, 2, &[255, 0, 0, 255].repeat(4));
    let blue = png(2, 2, &[0, 0, 255, 255].repeat(4));
    let reads = std::cell::RefCell::new(Vec::new());
    let read = |f: &str| {
        reads.borrow_mut().push(f.to_owned());
        match f {
            "custom/front.png" => Ok(blue.clone()),
            f if f.starts_with("art/") => Ok(red.clone()),
            _ => Err("missing".to_owned()),
        }
    };
    let mut images = Vec::new();
    let mut w = Vec::new();
    let meshes = cabinet_meshes(&generated(&g), &g, &read, &mut images, &mut w);
    assert!(w.is_empty(), "{w:?}");
    let by = |n: &str| meshes.iter().find(|m| m.name == n).unwrap();
    let front = by("cabinet.body.front");
    let side = by("cabinet.body.side_left");
    let door = by("cabinet.coin_door");
    assert_eq!(
        images[front.base_color_image.unwrap()].rgba8[..4],
        [0, 0, 255, 255]
    );
    assert_eq!(
        images[side.base_color_image.unwrap()].rgba8[..4],
        [255, 0, 0, 255]
    );
    assert!(front.is_textured() && side.is_textured() && door.is_textured());
    assert_eq!(
        &door.material.base_color[..3],
        &[1.0, 1.0, 1.0],
        "art is the albedo"
    );
    assert!(by("cabinet.lockdown_bar").base_color_image.is_none());
    assert!(!by("cabinet.glass").is_textured());
    let mut r = reads.borrow().clone();
    let n = r.len();
    r.sort();
    r.dedup();
    assert_eq!(r.len(), n, "each file read once: {r:?}");
    assert_eq!(n, 7);
}

/// REQ-CAB-002 / R11: a missing, undecodable or oversize image is one
/// warning and an untextured surface.
#[test]
fn req_cab_002_bad_art_is_a_warning() {
    let g = preset("classic_standard");
    let huge = png(
        MAX_ART_SIDE + 1,
        1,
        &vec![0; 4 * (MAX_ART_SIDE as usize + 1)],
    );
    for (bytes, what) in [
        (None, "missing"),
        (Some(b"not a png".to_vec()), "garbage"),
        (Some(huge), "oversize"),
    ] {
        let read = |f: &str| bytes.clone().ok_or_else(|| format!("{f}: missing"));
        let mut images = Vec::new();
        let mut w = Vec::new();
        let meshes = cabinet_meshes(&generated(&g), &g, &read, &mut images, &mut w);
        assert_eq!(w.len(), CABINET_ART_MAP.len(), "{what}: {w:?}");
        assert!(w.iter().all(|l| l.starts_with("cabinet art ")), "{w:?}");
        assert!(
            images.is_empty() && meshes.iter().all(|m| !m.is_textured()),
            "{what}"
        );
        let side = meshes
            .iter()
            .find(|m| m.name == "cabinet.coin_door")
            .unwrap();
        assert!(
            side.material.base_color[0] < 0.1,
            "{what}: keeps its own colour"
        );
    }
    let err = decode_art(&png(
        MAX_ART_SIDE + 1,
        1,
        &vec![0; 4 * (MAX_ART_SIDE as usize + 1)],
    ))
    .unwrap_err();
    assert!(err.contains("8192"), "{err}");
}

/// REQ-CAB-001: the glass is blended, every other node opaque; materials
/// come from the glTF factors (rail tint, near-black speaker panel).
#[test]
fn req_cab_001_cabinet_materials() {
    let g = preset("classic_standard");
    let meshes = cabinet_meshes(
        &generated(&g),
        &g,
        &no_files,
        &mut Vec::new(),
        &mut Vec::new(),
    );
    for m in &meshes {
        assert_eq!(m.transparent, m.name == "cabinet.glass", "{}", m.name);
        assert!(m.material.base_color.iter().all(|c| c.is_finite()));
        assert_eq!(m.uvs.len(), m.positions.len(), "{}", m.name);
    }
    let glass = meshes.iter().find(|m| m.name == "cabinet.glass").unwrap();
    assert!(glass.double_sided && glass.material.transmission > 0.9);
    let panel = meshes
        .iter()
        .find(|m| m.name == "cabinet.backbox.speaker_panel")
        .unwrap();
    assert!(panel.material.base_color[0] < 0.05);
    assert_eq!(
        cabinet_material(None),
        (MaterialKind::PaintedWood.params(), false)
    );
}

/// REQ-VIEW-005: the flipper → button mapping from `staging`.
#[test]
fn req_view_005_flipper_button_from_staging() {
    use FlipperStagingMode as S;
    assert_eq!(
        flipper_button(&S::DedicatedButton(CabinetInput::LeftFlipper)),
        Some(CabinetInput::LeftFlipper)
    );
    assert_eq!(
        flipper_button(&S::ParallelLinked(CabinetInput::RightFlipper)),
        Some(CabinetInput::RightFlipper)
    );
    assert_eq!(
        flipper_button(&S::DedicatedButton(CabinetInput::LeftUpper)),
        Some(CabinetInput::LeftFlipper)
    );
    assert_eq!(
        flipper_button(&S::ParallelLinked(CabinetInput::RightUpper)),
        Some(CabinetInput::RightFlipper)
    );
    assert_eq!(
        flipper_button(&S::DedicatedButton(CabinetInput::Action)),
        None
    );
    let dual = |axis| S::DualStageThreshold {
        axis,
        lower_threshold: 0.3,
        upper_threshold: 0.8,
    };
    assert_eq!(
        flipper_button(&dual(CabinetAxis::LeftFlipper)),
        Some(CabinetInput::LeftFlipper)
    );
    assert_eq!(
        flipper_button(&dual(CabinetAxis::RightFlipper)),
        Some(CabinetInput::RightFlipper)
    );
    assert_eq!(flipper_button(&dual(CabinetAxis::Plunger)), None);
    let auto = S::AutoSensorThingFlip {
        trigger_switch: pin_core::SwitchId(0),
        delay_ms: 10.0,
        hold_duration_ms: 50.0,
    };
    assert_eq!(flipper_button(&auto), None);
}

fn snap_with(flippers: &[(u16, bool)], plunger: Option<(usize, [f32; 3])>) -> FrameStateSnapshot {
    let mut s = FrameStateSnapshot::default();
    for &(id, on) in flippers {
        s.push_flipper(FlipperState {
            id: FlipperId(id),
            angle_rad: if on { 0.5 } else { 0.0 },
            angular_velocity_rad_s: 0.0,
            zipper_offset_m: 0.0,
            coil_energised: on,
        });
    }
    if let Some((slot, p)) = plunger {
        for _ in 0..=slot {
            s.push_dynamic_mesh(MeshTransform::default());
        }
        s.dynamic_meshes[slot].position_m = p;
    }
    s
}

/// REQ-VIEW-005: a flipper's coil in this snapshot presses its button the
/// full 4 mm (no easing), the other button rests; the rod follows the
/// plunger slot, clamped to 80 mm; start / action as set.
#[test]
fn req_view_005_motion_of_a_snapshot() {
    let buttons = [
        Some(CabinetInput::LeftFlipper),
        Some(CabinetInput::RightFlipper),
        None,
    ];
    let rest = CabinetMotion::of(
        &snap_with(&[(0, false), (1, false)], None),
        &buttons,
        None,
        false,
        false,
    );
    assert_eq!(rest, CabinetMotion::default());
    let left = CabinetMotion::of(
        &snap_with(&[(0, true), (1, false), (2, true)], None),
        &buttons,
        None,
        false,
        false,
    );
    assert!(left.left && !left.right);
    assert_eq!(
        left.offset_m(CabinetPart::LeftFlipperButton),
        BUTTON_TRAVEL_M
    );
    assert_eq!(left.offset_m(CabinetPart::RightFlipperButton), 0.0);
    let dir = [0.0, 1.0, 0.0];
    for (offset, want) in [(-0.03, 0.03), (-0.5, PLUNGER_TRAVEL_M), (0.01, 0.0)] {
        let s = snap_with(&[], Some((2, [0.0, offset, 0.0])));
        let m = CabinetMotion::of(&s, &[], Some((2, dir)), true, false);
        assert!(
            (m.offset_m(CabinetPart::PlungerRod) - want).abs() < 1e-7,
            "{offset}"
        );
        assert_eq!(m.offset_m(CabinetPart::StartButton), BUTTON_TRAVEL_M);
        assert_eq!(
            (
                m.emission(CabinetPart::StartButton),
                m.emission(CabinetPart::ActionButton)
            ),
            (1.0, 0.0)
        );
    }
    // A slot past the published count leaves the rod at rest.
    let m = CabinetMotion::of(&snap_with(&[], None), &[], Some((3, dir)), false, false);
    assert_eq!(m.pull_m, 0.0);
}

/// REQ-VIEW-005: the moving nodes' model matrices: at rest the node's
/// transform, pressed moved along the documented axis by the travel.
#[test]
fn req_view_005_part_models_move_along_their_axes() {
    let g = preset("classic_standard");
    let m = room_from_cabinet(&g);
    let meshes = cabinet_meshes(
        &generated(&g),
        &g,
        &no_files,
        &mut Vec::new(),
        &mut Vec::new(),
    );
    for (name, part, axis, travel) in MOVING_NODES {
        assert_eq!(part_of(name), (part, axis, travel));
        let node = meshes.iter().find(|v| v.name == name).expect(name);
        let rest = pin_render::pbr::math::mul(&m, &node.model);
        let moved = translated(&rest, axis, travel);
        for k in 0..3 {
            assert!((moved[3][k] - rest[3][k] - axis[k] * travel).abs() < 1e-7);
        }
        assert_eq!(&moved[..3], &rest[..3]);
        assert_eq!(translated(&rest, axis, 0.0), rest);
    }
    assert_eq!(
        part_of("cabinet.glass"),
        (CabinetPart::Static, [0.0; 3], 0.0)
    );
}

/// REQ-VIEW-005: the plunger slot is the first plunger mech's, with its
/// launch direction.
#[test]
fn req_view_005_plunger_slot_of_the_mechs() {
    let mech = |id: &str, kind: MechKind, angle: Option<f32>| {
        let mut m: MechDef = toml::from_str(&format!("id = \"{id}\"\nkind = \"bumper\"")).unwrap();
        m.kind = kind;
        m.angle_deg = angle;
        m
    };
    assert_eq!(plunger_slot(&[]), None);
    let mechs = [
        mech("a", MechKind::Bumper, None),
        mech("p", MechKind::Plunger, None),
        mech("q", MechKind::Plunger, Some(0.0)),
    ];
    let (slot, dir) = plunger_slot(&mechs).unwrap();
    assert_eq!(slot, 1);
    assert!(dir[0].abs() < 1e-7 && (dir[1] - 1.0).abs() < 1e-7);
    let (_, dir) = plunger_slot(&mechs[2..]).unwrap();
    assert!((dir[0] - 1.0).abs() < 1e-7);
}

/// The stored-zip helper round-trips through the Vfs.
#[test]
fn stored_zip_round_trips() {
    let v = vfs(&[("a.bin", b"hello"), ("dir/b.bin", b"")]);
    assert_eq!(v.read("a.bin").unwrap(), b"hello");
    assert_eq!(v.read("dir/b.bin").unwrap(), b"");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// REQ-VIEW-005: the button travel is 0 or the full travel.
    #[test]
    fn req_view_005_button_offset_in_range(pressed in any::<bool>()) {
        let d = button_offset_m(pressed);
        prop_assert!((0.0..=BUTTON_TRAVEL_M).contains(&d));
        prop_assert_eq!(d == BUTTON_TRAVEL_M, pressed);
    }

    /// REQ-VIEW-005: the rod pull is finite and within 0..=80 mm for any
    /// input, finite or not.
    #[test]
    fn req_view_005_plunger_pull_is_bounded(
        o in prop::array::uniform3(any::<f32>()),
        d in prop::array::uniform3(any::<f32>()),
    ) {
        let p = plunger_pull_m(o, d);
        prop_assert!(p.is_finite() && (0.0..=PLUNGER_TRAVEL_M).contains(&p));
    }

    /// REQ-VIEW-005: the rod pull is monotone in the pull along the launch
    /// direction.
    #[test]
    fn req_view_005_plunger_pull_is_monotone(
        a in -0.2f32..0.2,
        b in -0.2f32..0.2,
        angle in 0.0f32..std::f32::consts::TAU,
    ) {
        let dir = [angle.cos(), angle.sin(), 0.0];
        let at = |x: f32| plunger_pull_m([dir[0] * -x, dir[1] * -x, 0.0], dir);
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        prop_assert!(at(lo) <= at(hi) + 1e-6);
    }

    /// R11: random bytes as an art image never panic.
    #[test]
    fn r11_decode_art_survives_random_bytes(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let _ = decode_art(&bytes);
        let mut b = png(1, 1, &[1, 2, 3, 4]);
        let n = b.len();
        for (i, x) in bytes.iter().enumerate().take(n) {
            b[(i * 7) % n] ^= x;
        }
        let _ = decode_art(&b);
    }

    /// R11: random bytes as a bundle's `cabinet.glb` never panic: a warning
    /// at most.
    #[test]
    fn r11_cabinet_glb_survives_random_bytes(bytes in prop::collection::vec(any::<u8>(), 0..512)) {
        let mut glb = b"glTF\x02\0\0\0".to_vec();
        glb.extend_from_slice(&bytes);
        for b in [&bytes, &glb] {
            let mut w = Vec::new();
            let src = load_cabinet(&vfs(&[("cabinet.glb", b)]), &mut w);
            prop_assert!(src.scene.is_some() || w.len() == 1);
        }
    }
}

/// R11: a `cabinet.toml` of random bytes never panics (bounded run).
#[test]
fn r11_cabinet_toml_survives_random_bytes() {
    let mut x = 0x2545_F491_4F6C_DD1Du64;
    for _ in 0..200 {
        let len = (x % 300) as usize;
        let bytes: Vec<u8> = (0..len)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x & 0x7f) as u8
            })
            .collect();
        let mut w = Vec::new();
        let src = load_cabinet(&vfs(&[("cabinet.toml", &bytes)]), &mut w);
        assert!(src.geometry.is_some() || w.len() == 1);
    }
    let _ = CabinetManifest::from_toml_str("");
}

#[test]
fn studio_steel_legs_are_grounded_and_framed_in_full_machine() {
    use crate::orchestrator::view::{CameraPreset, CameraRig};
    for id in preset_ids() {
        let mut g = preset(id);
        let m = room_from_cabinet(&g);
        let frame = MachineFrame::from_table(
            glass_plan(&g),
            playfield_attitude(&g).pitch_deg() as f32,
            &g,
        );
        let meshes = cabinet_meshes(
            &generated(&g),
            &g,
            &no_files,
            &mut Vec::new(),
            &mut Vec::new(),
        );
        let details: Vec<_> = meshes
            .iter()
            .filter_map(|v| super::super::legs::finish(v, &g))
            .collect();
        assert_eq!(details.len(), 12, "three original draw slots per leg");
        assert!(details.iter().map(|v| v.indices.len() / 3).sum::<usize>() < 4000);
        for v in &details {
            assert_eq!(v.positions.len(), v.normals.len());
            assert!(
                v.normals
                    .iter()
                    .all(|n| (n.iter().map(|x| x * x).sum::<f32>() - 1.).abs() < 0.001)
            );
            assert!(v.indices.iter().all(|&i| (i as usize) < v.positions.len()));
        }
        for (name, _) in g.legs.all() {
            let shaft = format!("cabinet.leg.{name}");
            let (lo, hi) = room_box(&details, &m, |n| n == shaft);
            assert!(
                lo[2].abs() < 1e-5 && hi[2] > 0.5,
                "{id} {name} {lo:?} {hi:?}"
            );
        }
        for aspect in [0.3, 9. / 16., 1., 16. / 9., 4.] {
            let camera = CameraRig::static_camera(&frame, CameraPreset::FullMachine, aspect);
            let vp = pin_render::pbr::math::mul(&camera.view_proj(), &m);
            for p in details.iter().flat_map(|v| &v.positions) {
                let clip =
                    |r: usize| vp[0][r] * p[0] + vp[1][r] * p[1] + vp[2][r] * p[2] + vp[3][r];
                assert!(
                    clip(0).abs().max(clip(1).abs()) <= 0.98 * clip(3),
                    "{id} {aspect} {p:?}"
                );
            }
        }
        g.legs.front_left.section.top = 80.;
        let custom = meshes
            .iter()
            .find(|v| v.name == "cabinet.leg.front_left")
            .unwrap();
        assert!(super::super::legs::finish(custom, &g).is_none());
    }
}

/// Project the actual added triangles onto both front openings. The added
/// leading edges must leave the full aperture, including its outer pixels,
/// clear head-on and from a raised, off-centre player position.
fn openings_clear(g: &CabinetGeometry, tri: [[f32; 3]; 3]) {
    let b = &g.backbox;
    let z = g.floor_height_mm(0., b.front_y.into(), b.bottom_z.into()) as f32;
    let o = &b.translite_opening;
    let d = &b.score_display;
    for (width, low, high) in [
        (o.width, o.bottom, o.bottom + o.height),
        (
            d.width,
            d.centre_v - d.height * 0.5,
            d.centre_v + d.height * 0.5,
        ),
    ] {
        for (side, up) in [(0., 0.), (-0.3, 0.5), (0.3, 0.5)] {
            let projected = tri.map(|[x, y, h]| {
                let depth = (b.front_y - y * 1000.).max(0.);
                [x * 1000. - side * depth, h * 1000. - z - up * depth]
            });
            assert!(
                projected.iter().all(|p| p[0] <= -width * 0.5)
                    || projected.iter().all(|p| p[0] >= width * 0.5)
                    || projected.iter().all(|p| p[1] <= low)
                    || projected.iter().all(|p| p[1] >= high),
                "trim crosses the {width} mm opening: {projected:?}"
            );
        }
    }
}

#[test]
fn stock_fittings_have_outward_faces_and_leave_live_displays_clear() {
    use super::super::{cross, normalize, sub};
    for id in preset_ids() {
        let mut g = preset(id);
        let meshes = cabinet_meshes(
            &generated(&g),
            &g,
            &no_files,
            &mut Vec::new(),
            &mut Vec::new(),
        );
        let mut added = 0;
        let mut batches = 0;
        for m in &meshes {
            let Some(detail) = fittings::fit(m, &g) else {
                continue;
            };
            assert_eq!(detail.model, m.model);
            assert_eq!(detail.name, m.name);
            assert_eq!(detail.positions.len(), detail.normals.len());
            assert!(detail.uvs.is_empty() || detail.uvs.len() == detail.positions.len());
            if m.name == "cabinet.backbox.translite" {
                batches += 1;
                assert_eq!(m.uvs, detail.uvs);
                assert_eq!(m.indices, detail.indices);
                let front = detail
                    .positions
                    .iter()
                    .map(|p| p[1] * 1000.)
                    .fold(f32::INFINITY, f32::min);
                assert!((front - g.backbox.front_y - 3.).abs() < 0.001);
                continue;
            }
            // The solid turned rod replaces the old GLB rather than
            // sitting over it. Exercise every triangle of that replacement.
            let extra = if m.name == "cabinet.plunger.rod" {
                &detail.indices[..]
            } else {
                &detail.indices[m.indices.len()..]
            };
            assert!(!extra.is_empty() && extra.len() % 3 == 0);
            batches += 1;
            added += extra.len() / 3;
            for f in extra.chunks_exact(3) {
                let pts = [f[0], f[1], f[2]].map(|i| detail.positions[i as usize]);
                let [a, b, c] = pts;
                let n = cross(sub(b, a), sub(c, a));
                assert!(n.iter().any(|v| v.abs() > 1e-12));
                let n = normalize(n);
                let flat = f
                    .iter()
                    .all(|&i| detail.normals[i as usize] == detail.normals[f[0] as usize]);
                for &i in f {
                    let v = detail.normals[i as usize];
                    assert!((v.iter().map(|x| x * x).sum::<f32>() - 1.).abs() < 1e-5);
                    let agreement = n[0] * v[0] + n[1] * v[1] + n[2] * v[2];
                    if flat {
                        assert!(agreement > 0.999, "{id} {} {pts:?} {agreement}", m.name);
                    } else {
                        // Interpolated lathe normals: a 41.4° maximum
                        // profile turn is bisected at the shared ring.
                        // Include half a 16-sided segment (11.25°) in yaw.
                        assert!(agreement > 0.91, "{id} {} {pts:?} {agreement}", m.name);
                    }
                }
                openings_clear(&g, pts.map(|p| transform_point(&m.model, p)));
            }
        }
        assert_eq!(batches, 9);
        eprintln!("{id}: {added} extra stock cabinet triangles");
        assert!(added < 12_000);
        g.backbox.front_y -= 1.;
        assert!(meshes.iter().all(|m| fittings::fit(m, &g).is_none()));
    }
}

#[test]
fn stock_action_button_faces_up_and_presses_down_on_every_bar() {
    use super::super::transform_dir;
    use crate::orchestrator::view::{CameraPreset, CameraRig};
    use pin_render::pbr::math::mul;
    for id in preset_ids() {
        let mut g = preset(id);
        let mut meshes = cabinet_meshes(
            &generated(&g),
            &g,
            &no_files,
            &mut Vec::new(),
            &mut Vec::new(),
        );
        let mount = action_mount(true, &meshes, Some(&g)).unwrap();
        assert!(action_mount(false, &meshes, Some(&g)).is_none());
        let rest = CabinetMotion::default();
        let pressed = CabinetMotion {
            action: true,
            ..rest
        };
        let mut checked = 0;
        for m in &meshes {
            let (model, part, axis) = node_mount(m, Some(&mount));
            let original = node_mount(m, None);
            if part != CabinetPart::ActionButton {
                assert_eq!((model, part, axis), original);
                assert_eq!(pressed.offset_m(part), 0.);
                continue;
            }
            checked += 1;
            assert_eq!(original.2, [0., 1., 0.]);
            assert_eq!(axis, [0., 0., -1.]);
            let center = transform_point(model, [0.; 3]);
            assert_eq!(center[0], 0.);
            assert!((center[1] * 2000. - g.body.lockdown_bar.depth).abs() < 0.001);
            assert!((center[2] * 1000. - g.lockdown_bar_top_height_mm() as f32).abs() < 0.001);
            let down = translated(model, axis, pressed.offset_m(part));
            assert_eq!(pressed.emission(part), 1.);
            assert_eq!(rest.emission(part), 0.);
            assert_eq!(translated(model, axis, rest.offset_m(part)), *model);
            let mut lens = m.clone();
            action_lens(&mut lens);
            assert_eq!(lens.material.base_color, m.material.base_color);
            assert!(lens.material.clearcoat > 0. && lens.material.roughness < m.material.roughness);
            let m = &lens;
            let mut cap = 0;
            for (&p, &normal) in m.positions.iter().zip(&m.normals) {
                let up = transform_point(model, p);
                let pushed = transform_point(&down, p);
                assert_eq!(&up[..2], &pushed[..2]);
                assert!((up[2] - pushed[2] - 0.004).abs() < 1e-6);
                if transform_dir(model, normal)[2] > 0.999 && up[2] - center[2] > 0.015 {
                    assert!((up[2] - center[2] - 0.016).abs() < 1e-6);
                    cap += 1;
                }
            }
            assert!(cap >= 16);
            let frame = MachineFrame::from_table(
                glass_plan(&g),
                playfield_attitude(&g).pitch_deg() as f32,
                &g,
            );
            for preset in [
                CameraPreset::Standard,
                CameraPreset::ClosePlayfield,
                CameraPreset::LeftThreeQuarter,
                CameraPreset::FullMachine,
            ] {
                let cam = CameraRig::static_camera(&frame, preset, 16. / 9.);
                let vp = mul(&cam.view_proj(), &room_from_cabinet(&g));
                for at in [model, &down] {
                    let p = transform_point(at, [0., -0.016, 0.]);
                    let clip =
                        |r: usize| vp[0][r] * p[0] + vp[1][r] * p[1] + vp[2][r] * p[2] + vp[3][r];
                    assert!(
                        clip(0).abs().max(clip(1).abs()) < clip(3),
                        "{id} {preset:?} center cropped"
                    );
                }
            }
        }
        assert_eq!(checked, 1);
        let mut rings = 0;
        for m in &mut meshes {
            let before = m.positions.len();
            action_socket(m, &mount);
            let added = &m.positions[before..];
            if !added.is_empty() {
                rings += 1;
                for [x, y, z] in added {
                    let radius = (x * x + (y - mount[3][1]).powi(2)).sqrt();
                    assert!((0.0159..0.0251).contains(&radius));
                    assert!(*z < mount[3][2] + 0.008);
                }
            }
        }
        assert_eq!(rings, 2);
        g.controls.action_button[1] = 0.;
        assert!(action_mount(true, &meshes, Some(&g)).is_none());
        meshes.retain(|m| m.name != "cabinet.button.action");
        assert!(action_mount(true, &meshes, Some(&preset(id))).is_none());
    }
}

#[test]
fn action_cap_led_follows_named_lamp_independent_of_motion() {
    use crate::orchestrator::table::{ActionCap, ActionLed};
    let g = preset("modern_standard");
    let meshes = cabinet_meshes(
        &generated(&g),
        &g,
        &no_files,
        &mut Vec::new(),
        &mut Vec::new(),
    );
    let button = meshes
        .iter()
        .find(|m| m.name == "cabinet.button.action")
        .unwrap();
    let opaque = ActionCap {
        color: [255, 128, 0],
        led: None,
    };
    let illuminated = ActionCap {
        led: Some(ActionLed {
            lamp: 5,
            color: [0, 255, 0],
            intensity: 3.,
        }),
        ..opaque
    };
    let mut snap = FrameStateSnapshot::default();
    snap.lamps[4] = 1.;
    for action in [None, Some(opaque), Some(illuminated)] {
        let mut m = button.clone();
        let mut warnings = Vec::new();
        configure_action(true, std::slice::from_mut(&mut m), action, &mut warnings);
        action_lens(&mut m);
        assert!(warnings.is_empty());
        if action.is_some() {
            assert_eq!(m.material.base_color[0], 1.);
            assert!((m.material.base_color[1] - 0.21586).abs() < 0.0001);
            assert_eq!(m.material.base_color[2], 0.);
        }
        for pressed in [true, false] {
            for (command, expected) in [
                (0., 0.),
                (0.25, 0.25),
                (1., 1.),
                (0., 0.),
                (2., 1.),
                (-1., 0.),
                (f32::NAN, 0.),
            ] {
                snap.lamps[5] = command;
                let mut mat = m.material;
                let level = action_emission(&mut mat, m.lamp, &snap, pressed);
                if action == Some(illuminated) {
                    assert_eq!(mat.emissive, [0., 3. * expected, 0.]);
                    assert_eq!(level, expected);
                    assert_eq!(mat.lamp_emissive, 0.);
                } else {
                    assert_eq!(mat.emissive, [0.; 3]);
                    let lit = pressed && action.is_none();
                    assert_eq!(
                        level * mat.lamp_emissive,
                        if lit { LIT_BUTTON_EMISSIVE } else { 0. }
                    );
                }
            }
        }
    }
    let mut custom = button.clone();
    let mut warnings = Vec::new();
    configure_action(
        false,
        std::slice::from_mut(&mut custom),
        Some(illuminated),
        &mut warnings,
    );
    assert_eq!(custom.material, button.material);
    assert_eq!(custom.lamp, None);
    configure_action(true, &mut [], Some(illuminated), &mut warnings);
    assert_eq!(warnings.len(), 2);
}

/// Normals must be radial at every sample, including the closing edge.
/// The ledge normal is separate and parallel to the axis at the same point.
#[test]
fn req_view_005_stock_plunger_is_smooth_and_seated_at_full_pull() {
    for id in preset_ids() {
        let g = preset(id);
        let meshes = cabinet_meshes(
            &generated(&g),
            &g,
            &no_files,
            &mut Vec::new(),
            &mut Vec::new(),
        );
        let m = meshes
            .iter()
            .find(|m| m.name == "cabinet.plunger.rod")
            .unwrap();
        let rod = fittings::fit(m, &g).unwrap();
        assert_eq!(rod.model, m.model);
        let mut shaft = 0;
        let mut lip = 0;
        for (&[x, y, z], &normal) in rod.positions.iter().zip(&rod.normals) {
            if (y + 0.054).abs() > 1e-6 {
                continue;
            }
            let radius = (x * x + z * z).sqrt();
            if (radius - 0.00475).abs() > 1e-6 {
                continue;
            }
            if normal == [0., 1., 0.] {
                lip += 1;
            } else {
                shaft += 1;
                assert!((x * normal[0] + z * normal[2]) / radius > 0.99999);
            }
        }
        assert!(shaft >= 40 && shaft == lip);
        let (_, axis, travel) = part_of(&m.name);
        let moved = translated(&rod.model, axis, travel);
        let tail = transform_point(&moved, [0., 0.1, 0.]);
        assert!((tail[1] - rod.model[3][1] - 0.020).abs() < 1e-6);
        assert!(rod.positions.iter().any(|p| (p[1] - 0.1).abs() < 1e-6));
        assert!(
            rod.positions
                .iter()
                .all(|p| p[1] >= -0.10201 && p[1] <= 0.10001)
        );
    }
}

#[test]
fn req_view_005_polished_caps_clear_the_stationary_bezels() {
    for id in preset_ids() {
        let mut g = preset(id);
        let meshes = cabinet_meshes(
            &generated(&g),
            &g,
            &no_files,
            &mut Vec::new(),
            &mut Vec::new(),
        );
        let mut count = 0;
        for m in &meshes {
            let Some(cap) = fittings::button(m, &g) else {
                continue;
            };
            assert_eq!(cap.model, m.model);
            assert_eq!(cap.material.base_color, m.material.base_color);
            let (_, axis, travel) = part_of(&m.name);
            let mut top = 0.0f32;
            for &[x, y, z] in &cap.positions {
                let radius = ((x * axis[1] - y * axis[0]).powi(2) + z * z).sqrt();
                assert!(radius <= 0.015001);
                let extension = -(x * axis[0] + y * axis[1]);
                top = top.max(extension);
                assert!(extension >= 0.);
            }
            assert!((top - 0.016).abs() < 1e-6);
            assert!((top - travel - 0.012).abs() < 1e-6);
            count += 1;
        }
        assert_eq!(count, 3);
        g.controls.start_button[0] += 1.;
        assert!(meshes.iter().all(|m| fittings::button(m, &g).is_none()));
    }
}
