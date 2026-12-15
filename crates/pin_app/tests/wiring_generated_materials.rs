//! Render-kind selection for generated (pin_tablegen) tables, GPU-free: the
//! generated glTF names its materials `wood`, `acrylic`, `steel` and
//! `insert #rrggbb`, never `pbr_*`, so the visuals must come from the
//! physical material and the lamp tag (fix-15). Inserts must be able to light
//! (`lamp_emissive > 0`) and acrylic decks must be drawn blended.

mod support;

use pin_app::orchestrator::{TableVisuals, validate_table};
use pin_render::pbr::MaterialKind;
use support::{greybox_bundle, greybox_inserts_bundle, on_big_stack};

fn visuals(dir: &'static std::path::Path) -> TableVisuals {
    on_big_stack(move || TableVisuals::of(&validate_table(dir).unwrap()))
}

#[test]
fn acrylic_decks_are_transparent_with_transmission() {
    let v = visuals(greybox_bundle());
    let acrylic = MaterialKind::ClearAcrylic.params();
    let decks: Vec<_> = v.meshes.iter().filter(|m| m.transparent).collect();
    assert!(
        !decks.is_empty(),
        "no transparent mesh: acrylic decks opaque"
    );
    for d in &decks {
        assert!(d.material.transmission > 0.0, "{}", d.name);
        assert_eq!(d.material.transmission, acrylic.transmission, "{}", d.name);
        assert_eq!(d.lamp, None, "{}", d.name);
    }
    // The grey box has acrylic decks (3 of them) and no other transparent mesh.
    assert_eq!(
        decks.len(),
        3,
        "{:?}",
        decks.iter().map(|m| &m.name).collect::<Vec<_>>()
    );
}

#[test]
fn inserts_emit_with_their_lamp() {
    let v = visuals(greybox_inserts_bundle());
    let inserts: Vec<_> = v.meshes.iter().filter(|m| m.lamp.is_some()).collect();
    assert_eq!(
        inserts.len(),
        2,
        "{:?}",
        inserts.iter().map(|m| &m.name).collect::<Vec<_>>()
    );
    for i in inserts {
        assert!(i.material.lamp_emissive > 0.0, "{} does not light", i.name);
        assert!(!i.transparent, "{}", i.name);
    }
}

#[test]
fn a_greybox_without_inserts_has_no_lamp_meshes() {
    let v = visuals(greybox_bundle());
    assert!(v.meshes.iter().all(|m| m.lamp.is_none()));
}

/// REQ-VIS-001, REQ-BUILD-004. A model can be its own collider. Hiding
/// the redundant wall meshes must leave every imported group visible.
#[test]
fn imported_groups_keep_absolute_pbr_factors_and_remain_drawn() {
    on_big_stack(|| {
        let mut checked = validate_table(greybox_bundle()).unwrap();
        let scene = &mut checked.scene;
        let wall = scene
            .meshes
            .iter()
            .find(|m| m.name == "walls[0]")
            .unwrap()
            .clone();
        assert!(wall.extras.collider);
        for (i, alpha) in [1.0, 0.4].into_iter().enumerate() {
            let mut m = wall.clone();
            m.name = format!("model:custom#{i}");
            let mut mat = scene.materials[m.material.unwrap()].clone();
            mat.name = format!("finish_{i}");
            mat.base_color = [0.1, 0.2, 0.9, alpha];
            mat.metallic = 0.75;
            mat.roughness = 0.17;
            m.material = Some(scene.materials.len());
            scene.materials.push(mat);
            scene.meshes.push(m);
        }
        let visuals = TableVisuals::of(&checked);
        let find = |name: &str| {
            visuals
                .meshes
                .iter()
                .enumerate()
                .find(|(_, m)| m.name == name)
                .unwrap()
        };
        assert!(
            visuals
                .parts
                .binding(find("walls[0]").0)
                .unwrap()
                .is_hidden()
        );
        for (i, alpha) in [1.0, 0.4].into_iter().enumerate() {
            let (index, m) = find(&format!("model:custom#{i}"));
            assert!(visuals.parts.binding(index).is_none());
            assert_eq!(m.positions, wall.positions);
            assert_eq!(m.material.base_color, [0.1, 0.2, 0.9, alpha]);
            assert_eq!(m.material.metallic, 0.75);
            assert_eq!(m.material.roughness, 0.17);
            assert_eq!(m.transparent, i == 1);
        }
    });
}

/// Slots follow mechs and motors, then spring owners in first-primitive order.
/// A fixed model and an omitted primitive between the groups consume no slot.
#[test]
fn spring_owners_follow_motor_slots_and_preserve_authored_pose() {
    use pin_assets::validate::Mount;
    use pin_core::snapshot::FrameStateSnapshot;
    use pin_render::pbr::math::{IDENTITY, mul};
    on_big_stack(|| {
        let dir = support::scratch("spring_visuals");
        support::build_greybox_bundle(&dir);
        std::fs::write(
            dir.join("motors.toml"),
            r#"
schema_version = 1
[[discs]]
id = "wheel"
coil = "left_flipper_coil"
position = [120.0, 600.0, 0.0]
radius = 20.0
rpm = 60.0
spin_up_ms = 300
"#,
        )
        .unwrap();
        let mut checked = validate_table(&dir).unwrap();
        let motor = checked.table.manifest.mechs.len();
        let first = motor + 1;
        let scene = &mut checked.scene;
        let wall = scene
            .meshes
            .iter()
            .find(|m| m.name == "walls[0]")
            .unwrap()
            .clone();
        let mut omitted = wall.clone();
        omitted.name = "empty".into();
        omitted.indices.clear();
        omitted.extras.collider = false;
        scene.meshes.push(omitted);
        let spring = |axis| Mount::Spring {
            axis,
            mass_kg: 0.1,
            stiffness_n_m: 200.0,
            damping_ns_m: 1.0,
            travel_mm: 10.0,
        };
        let right: Mount = toml::from_str(r#"
kind = "suspension"
pivot_mm = [210.0,320.0,40.0]
mass_kg = 0.28
linear = [{axis=[1.0,0.0,0.0], stiffness_n_m=360.0, damping_ns_m=10.0, travel_mm=10.0}]
angular = [{axis=[0.0,0.0,1.0], inertia_kg_m2=0.0005, stiffness_nm_rad=0.6, damping_nms_rad=0.012, travel_deg=15.0}]
"#).unwrap();
        let up = spring([0., 0., 1.]);
        let mut rest = IDENTITY;
        // A scaled, rotated model ensures travel is in metres in the
        // table frame, independent of its local axes and unit conversion.
        rest[0] = [0., 2., 0., 0.];
        rest[1] = [-2., 0., 0., 0.];
        rest[3] = [0.2, 0.3, 0.04, 1.];
        for (owner, name, mount) in [
            ("model:zed", "model:zed#0", right),
            ("model:fixed", "model:fixed#0", Mount::Surface {}),
            ("model:alpha", "model:alpha#0", up),
            ("model:zed", "model:zed#1", right),
            ("posts[999]", "posts[999]", up),
            ("posts[999]", "visual:posts[999]", up),
            ("posts[999]", "visual:posts[999]#cap", up),
        ] {
            let mut m = wall.clone();
            m.name = name.into();
            m.transform = rest;
            m.extras.mount_owner = Some(owner.into());
            m.extras.mount = Some(mount);
            m.extras.collider = !name.starts_with("visual:");
            scene.meshes.push(m);
        }
        let v = TableVisuals::of(&checked);
        let index = |name: &str| v.meshes.iter().position(|m| m.name == name).unwrap();
        let slot = |i| v.parts.binding(i).and_then(|motion| motion.slot());
        let wheel = v
            .meshes
            .iter()
            .position(|m| m.name.starts_with("motor:wheel#"))
            .unwrap();
        assert_eq!(slot(wheel), Some(motor));
        assert!(v.parts.binding(index("posts[999]")).unwrap().is_hidden());
        let mut snap = FrameStateSnapshot {
            dynamic_mesh_count: (first + 3) as u8,
            ..Default::default()
        };
        for (name, expected) in [
            ("model:zed#0", Some(first)),
            ("model:zed#1", Some(first)),
            ("model:fixed#0", None),
            ("model:alpha#0", Some(first + 1)),
            ("visual:posts[999]", Some(first + 2)),
            ("visual:posts[999]#cap", Some(first + 2)),
        ] {
            let i = index(name);
            assert_eq!(slot(i), expected, "{name} {:?}", v.warnings);
            let posed = |s: &FrameStateSnapshot| {
                mul(
                    &v.parts.pose(i, s, &v.flippers).unwrap(),
                    &v.meshes[i].model,
                )
            };
            assert_eq!(posed(&snap), rest);
            let (s, c) = 0.2_f32.sin_cos();
            let (q, w) = 0.1_f32.sin_cos();
            // Rigid motion about (210, 320) mm followed by +6 mm along X.
            snap.dynamic_meshes[first].position_m =
                [0.216 - 0.21 * c + 0.32 * s, 0.32 - 0.21 * s - 0.32 * c, 0.];
            snap.dynamic_meshes[first].orientation = [0., 0., q, w];
            snap.dynamic_meshes[first + 1].position_m = [0., 0., -0.004];
            snap.dynamic_meshes[first + 2].position_m = [0., 0., 0.007];
            let mut moved = rest;
            if expected == Some(first) {
                moved[0] = [-2. * s, 2. * c, 0., 0.];
                moved[1] = [-2. * c, -2. * s, 0., 0.];
                moved[3][0] = 0.216 - 0.01 * c + 0.02 * s;
                moved[3][1] = 0.32 - 0.01 * s - 0.02 * c;
            } else if let Some(slot) = expected {
                for (coordinate, offset) in moved[3]
                    .iter_mut()
                    .zip(snap.dynamic_meshes[slot].position_m)
                {
                    *coordinate += offset;
                }
            }
            let actual = posed(&snap);
            assert!(
                actual
                    .iter()
                    .flatten()
                    .zip(moved.iter().flatten())
                    .all(|(a, b)| (a - b).abs() < 2e-7),
                "{name}: {actual:?} expected {moved:?}"
            );
            snap.dynamic_meshes.fill(Default::default());
            assert_eq!(posed(&snap), rest);
        }
    });
}
