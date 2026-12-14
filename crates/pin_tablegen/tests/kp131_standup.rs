//! #282 (KP-131) implementer tests: a stand-up target is a `[[mechs]]`
//! entry of kind `standup_target` (CR-017) with a collider the ball hits
//! and a switch, and its mesh is generated from the same parameters with
//! the face as the moving node `mech:<id>.face` (SPEC §7.4 REQ-VIS-001,
//! REQ-VIS-002, REQ-VIS-006). End to end on the `fixtures/kp131` table:
//! generate, write, `load_table`, build a `MechSet`, strike the face.

#[path = "mech_kit_common.rs"]
mod common;

use common::*;
use glam::{Quat, Vec3};
use pin_core::ids::SwitchId;
use pin_core::profiles::builtin_profiles;
use pin_core::schema::PhysicsDefaults;
use pin_core::schema::table::{MechKind, TableManifest};
use pin_physics::ball::{Ball, BallEvents, BallSolver, BallSolverConfig, Geometry};
use pin_physics::mech::{MechSet, MechSpec};
use pin_physics::world::{StaticShape, StaticWorld, StaticWorldBuilder, layers};
use pin_tablegen::parts::{
    MECH_FOOTPRINT_TOLERANCE_MM, VisualRule, mech_collider, resolve_mech, validate_visuals,
};
use proptest::prelude::*;
use std::path::PathBuf;

const ID: &str = "kp131_standup";

fn kp131_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/kp131")
}

fn kp131_table() -> TableManifest {
    read_table(&kp131_dir().join("table.toml"))
}

/// The fixture generated, written into a fresh bundle and loaded.
fn kp131_bundle(tag: &str) -> (Bundle, pin_assets::LoadedTable, pin_assets::GltfScene) {
    let layout = read_layout(&kp131_dir().join("layout.toml"));
    let g = gen_ok(&layout, &kp131_table());
    let b = Bundle::with(&g, tag);
    let (t, s) = b.load();
    (b, t, s)
}

/// A flat (6.5° pitched) wood floor with its top at z = 0, ±2 m.
fn floor() -> StaticWorld {
    let mut b = StaticWorldBuilder::new();
    b.add_collider(
        StaticShape::Cuboid {
            center: Vec3::new(0.0, 0.0, -0.05),
            half_extents: Vec3::new(2.0, 2.0, 0.05),
            rotation: Quat::IDENTITY,
        },
        layers::MAIN_DECK,
        true,
    );
    b.build()
}

fn solver(pitch_deg: f32) -> BallSolver {
    let mut cfg = BallSolverConfig::from_defaults(&PhysicsDefaults::builtin());
    let p = pitch_deg.to_radians();
    cfg.gravity = Vec3::new(0.0, -9.81 * libm::sinf(p), -9.81 * libm::cosf(p));
    BallSolver::new(cfg, &builtin_profiles().collect::<Vec<_>>())
}

/// REQ-VIS-001, REQ-VIS-002 (issue #282 acceptance 1): the fixture's
/// stand-up target loads through `load_table` with its switch, is drawn
/// as `mech:<id>.face` + `visual:mech:<id>#base` whose face bounds equal
/// the collider footprint (the generator's and the solver's `MechSet`)
/// within 0.1 mm, and the bundle validates clean.
#[test]
fn req_vis_001_fixture_face_matches_the_collider_footprint() {
    let (_b, t, scene) = kp131_bundle("kp131_face");
    let i = t.manifest.mechs.iter().position(|m| m.id == ID).unwrap();
    let def = &t.manifest.mechs[i];
    assert_eq!(def.kind, MechKind::StandupTarget);
    // Slot convention (REQ-VIS-002): the loader keeps manifest order, one
    // mech per `[[mechs]]` entry.
    assert_eq!(t.mechs.len(), t.manifest.mechs.len());
    assert_eq!(t.mechs[i].name, ID);
    assert_eq!(t.mechs[i].kind, MechKind::StandupTarget);
    let sw = t.mechs[i].switch.expect("the target switch resolves");
    assert_eq!(sw, SwitchId(40));
    let names: Vec<&str> = scene
        .meshes
        .iter()
        .filter(|m| m.name.contains(ID))
        .map(|m| m.name.as_str())
        .collect();
    assert_eq!(
        names,
        ["mech:kp131_standup.face", "visual:mech:kp131_standup#base"]
    );
    let face = scene
        .meshes
        .iter()
        .find(|m| m.name == "mech:kp131_standup.face")
        .unwrap();
    assert!(!face.extras.collider);
    assert_eq!(
        scene.materials[face.material.unwrap()].name,
        "plastic_black"
    );
    let mut fb = Aabb::empty();
    for p in node_vertices(&scene, "mech:kp131_standup.face") {
        fb.grow(p);
    }
    let tol = f64::from(MECH_FOOTPRINT_TOLERANCE_MM);
    // Against the generator's collider (mm).
    let r = resolve_mech(def, &PhysicsDefaults::builtin().mechs).unwrap();
    let (lo, hi) = mech_collider(&r).bounds().unwrap();
    let gen_box = Aabb {
        lo: lo.map(|v| v * 1000.0),
        hi: hi.map(|v| v * 1000.0),
    };
    assert!(fb.face_error(&gen_box) <= tol, "{fb:?} vs {gen_box:?}");
    // Against the solver's collider.
    let phys = mechset_bounds(std::slice::from_ref(def))[0].unwrap();
    assert!(fb.face_error(&phys) <= tol, "{fb:?} vs {phys:?}");
    let report = validate_visuals(&t, &scene);
    assert!(report.is_ok(), "{:#?}", report.errors);
}

/// REQ-VIS-001 (issue #282 acceptance 1, "the ball striking it closes its
/// switch"): the loaded fixture builds a `MechSet`; a ball rolled into the
/// face and a ball dropped onto the footprint each close the switch, and
/// neither ends inside the box (REQ-VIS-006).
#[test]
fn req_vis_001_fixture_strike_closes_the_switch() {
    let (_b, t, _) = kp131_bundle("kp131_strike");
    let specs: Vec<MechSpec> = t
        .manifest
        .mechs
        .iter()
        .zip(&t.mechs)
        .map(|(d, m)| MechSpec::from_def(d, m.coil, m.switch))
        .collect();
    let i = t.mechs.iter().position(|m| m.name == ID).unwrap();
    let sw = t.mechs[i].switch.unwrap();
    let d = &t.manifest.mechs[i];
    let pos = Vec3::from_array(d.position.unwrap()) * 1.0e-3;
    let a = d.angle_deg.unwrap().to_radians();
    let u = Vec3::new(libm::cosf(a), libm::sinf(a), 0.0);
    let world = floor();
    let r = 0.0135;
    for (start, vel) in [
        // Rolled into the face along -u.
        (pos + u * 0.08 + Vec3::Z * r, -u * 1.2),
        // Dropped onto the top of the box (the footprint) from 3 cm.
        (pos + Vec3::Z * (0.032 + r + 0.03), Vec3::ZERO),
    ] {
        let mut mechs = MechSet::new(&specs, &PhysicsDefaults::builtin()).unwrap();
        let mut s = solver(0.0);
        let mut b = Ball::new(pin_core::ids::ProfileId(0), start);
        b.velocity = vel;
        let h = s.add_ball(b).unwrap();
        let mut events = BallEvents::new();
        let mut closed = false;
        let mut edge = false;
        for _ in 0..300 {
            events.clear();
            mechs.step(&mut s, &Geometry::new(&world), None, 1.0e-3, &mut events);
            let mut bits = [0u64; 4];
            mechs.switch_states(&mut bits);
            closed |= bits[usize::from(sw.0) / 64] & (1 << (sw.0 % 64)) != 0;
            edge |= mechs.edges().contains(&(sw, pin_core::SwitchEdge::Closed));
            let p = s.ball(h).unwrap().position;
            let c = mechset_distance(&mechs, i, (p * 1000.0).to_array().map(f64::from));
            assert!(c.unwrap() > 13.5 - 0.5, "ball inside the target: {c:?}");
        }
        assert!(closed && edge, "start {start:?}: switch never closed");
    }
}

/// REQ-VIS-001 (issue #282 acceptance 2): an undrawn stand-up target is an
/// UndrawnCollider naming `mech:<id>`; a sensor `target` switch with a
/// position (no collider) gets no finding.
#[test]
fn req_vis_001_undrawn_standup_and_sensor_switch() {
    let (_b, t, scene) = kp131_bundle("kp131_undrawn");
    let mut s = scene.clone();
    s.meshes.retain(|m| !m.name.contains(ID));
    let r = validate_visuals(&t, &s);
    assert_eq!(r.errors.len(), 1, "{:#?}", r.errors);
    assert_eq!(r.errors[0].rule, VisualRule::UndrawnCollider);
    assert_eq!(r.errors[0].part, format!("mech:{ID}"));
    let mut t2 = t.clone();
    let mut sensor = t2.manifest.switches[0].clone();
    sensor.id = "sensor_target".into();
    sensor.number = 41;
    sensor.position = Some([100.0, 300.0, 0.0]);
    sensor.radius = Some(10.0);
    t2.manifest.switches.push(sensor);
    let r = validate_visuals(&t2, &scene);
    assert!(r.is_ok(), "{:#?}", r.errors);
}

/// R3 / issue #282 requirement 2.f: adding a stand-up target adds exactly
/// its two nodes, after every other node of the table's mechs; every other
/// node is byte-identical to the table without it.
#[test]
fn standup_adds_only_its_own_nodes() {
    let layout = layout();
    let base = base_table();
    let mut with = base.clone();
    let mut su = mech(ID, MechKind::StandupTarget, [230.0, 760.0, 0.0]);
    su.angle_deg = Some(15.0);
    with.mechs.push(su);
    let a = scene_of(&gen_ok(&layout, &base).glb, "kp131_without");
    let b = scene_of(&gen_ok(&layout, &with).glb, "kp131_with");
    let extra: Vec<&str> = b
        .meshes
        .iter()
        .filter(|m| m.name.contains(ID))
        .map(|m| m.name.as_str())
        .collect();
    assert_eq!(
        extra,
        ["mech:kp131_standup.face", "visual:mech:kp131_standup#base"]
    );
    let others: Vec<u64> = b
        .meshes
        .iter()
        .filter(|m| !m.name.contains(ID))
        .map(|m| node_digest(&b, m))
        .collect();
    let before: Vec<u64> = a.meshes.iter().map(|m| node_digest(&a, m)).collect();
    assert_eq!(others, before);
    // The new nodes follow the last mech node (the magnet comes after).
    let face = b
        .meshes
        .iter()
        .position(|m| m.name == "mech:kp131_standup.face")
        .unwrap();
    assert!(b.meshes[face - 1].name.contains("saucer_1"));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(64))]

    /// R11: a bounded random-bytes run of the `table.toml` parser (and the
    /// generator on whatever parses) over a table with `standup_target`
    /// entries never panics.
    #[test]
    fn table_parser_survives_random_bytes(
        edits in prop::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..24),
        cut in any::<prop::sample::Index>(),
    ) {
        let text = std::fs::read_to_string(kp131_dir().join("table.toml")).unwrap();
        let mut bytes = text.into_bytes();
        for (at, b) in edits {
            let k = at.index(bytes.len());
            bytes[k] = b;
        }
        let keep = cut.index(bytes.len() + 1).max(bytes.len() * 3 / 4);
        bytes.truncate(keep);
        if let Ok(s) = std::str::from_utf8(&bytes)
            && let Ok(t) = TableManifest::from_toml_str(s)
        {
            let layout = read_layout(&kp131_dir().join("layout.toml"));
            let _ = pin_tablegen::layout::generate(&layout, &t);
        }
    }

    /// R11: random `standup_target` parameter values (any `f32`, layers,
    /// angles) in the TOML text either parse and generate, or are errors;
    /// never a panic.
    #[test]
    fn hostile_standup_values_never_panic(
        length in any::<f32>(),
        height in any::<f32>(),
        thickness in any::<f32>(),
        angle in any::<f32>(),
        layer in any::<u8>(),
    ) {
        let mut t = kp131_table();
        let m = &mut t.mechs[0];
        (m.length, m.height, m.thickness, m.angle_deg, m.layer) =
            (Some(length), Some(height), Some(thickness), Some(angle), Some(layer));
        let layout = read_layout(&kp131_dir().join("layout.toml"));
        if let Err(e) = pin_tablegen::layout::generate(&layout, &t) {
            prop_assert_eq!(e.element, "mechs[0]");
        }
        let _ = MechSet::new(
            &[MechSpec::from_def(&t.mechs[0], None, None)],
            &PhysicsDefaults::builtin(),
        );
    }
}
