//! REQ-VIS-001 / REQ-VIS-002 / REQ-VIS-007 property tests (SPEC §7.4,
//! issue #106 brief requirement 9, R7, R11), Independent Tester, black box:
//! random valid mechs of every kind (position inside the playfield, angle
//! 0..360, sizes in sane ranges, layers 0..2) are drawn with their required
//! parts, their contact bounds match the collider within 0.1 mm (analytic
//! oracle, cross-checked against `MechSet`), every vertex is finite, every
//! index in range, and generation is byte-identical across runs; hostile
//! `[[mechs]]` values (NaN, infinities, negative, enormous) never panic:
//! `generate` returns a `GenError` or a loadable, drawn, finite result.
//! Bounded case counts with fixed seeds (deterministic, R3).

#[path = "mech_kit_common.rs"]
mod common;

use common::*;
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::table::{MechDef, MechKind};
use pin_tablegen::layout::generate;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed, TestRunner};

fn config(cases: u32, seed: u64) -> Config {
    Config {
        cases,
        rng_seed: RngSeed::Fixed(seed),
        failure_persistence: None,
        max_shrink_iters: 256,
        ..Config::default()
    }
}

fn kind() -> impl Strategy<Value = MechKind> {
    prop::sample::select(ALL_KINDS.to_vec())
}

/// A valid mech: kind, plan position, layer (z = 40 mm per layer), angle,
/// and optional size overrides within sane ranges.
fn valid_mech() -> impl Strategy<Value = MechDef> {
    (
        kind(),
        (60.0f32..454.0, 60.0f32..1010.0, 0u8..3),
        prop::option::of(0.0f32..360.0),
        prop::option::of(6.0f32..45.0),
        prop::option::of(10.0f32..140.0),
        prop::option::of(8.0f32..50.0),
        prop::option::of(1.5f32..20.0),
    )
        .prop_map(|(k, (x, y, layer), angle, r, l, h, t)| {
            let mut d = mech("m", k, [x, y, 40.0 * f32::from(layer)]);
            d.layer = Some(layer);
            d.angle_deg = angle;
            d.radius = r;
            d.length = l;
            d.height = h;
            d.thickness = t;
            if k == MechKind::Spinner {
                // The pivot stands above the hanging flap.
                let flap = f64::from(r.unwrap_or(28.0));
                let pivot = f64::from(h.unwrap_or(42.0));
                if pivot < flap + 2.0 {
                    d.height = Some((flap + 2.0 + pivot * 0.25) as f32);
                }
            }
            d
        })
}

fn check_generated(mechs: &[MechDef]) -> Result<(), TestCaseError> {
    let table = table_with(mechs.to_vec(), vec![]);
    let g = generate(&sweep_layout(), &table)
        .map_err(|e| TestCaseError::fail(format!("generate rejected a valid mech: {e}")))?;
    let again = generate(&sweep_layout(), &table).unwrap();
    prop_assert!(g.glb == again.glb, "glb not byte-identical across runs");
    prop_assert_eq!(&g.table_toml, &again.table_toml);
    let scene = try_scene_of(&g.glb, "prop").map_err(TestCaseError::fail)?;
    for m in &scene.meshes {
        let n = m.positions.len();
        prop_assert!(
            m.indices.iter().all(|&i| (i as usize) < n),
            "`{}`: index out of range",
            m.name
        );
        prop_assert!(m.indices.len() % 3 == 0, "`{}`: ragged indices", m.name);
        prop_assert!(
            m.positions.iter().flatten().all(|c| c.is_finite()),
            "`{}`: non-finite vertex",
            m.name
        );
    }
    let phys = mechset_bounds(mechs);
    for (def, p) in mechs.iter().zip(&phys) {
        for name in required_nodes(def) {
            prop_assert!(
                has(&scene, &name),
                "{:?} `{}`: `{}` missing",
                def.kind,
                def.id,
                name
            );
        }
        let geo = analytic(def);
        if let Some(solid) = geo.solid {
            let want = solid.aabb();
            let p = p.expect("collider kinds have a MechSet surface");
            prop_assert!(
                want.face_error(&p) <= 0.01,
                "oracle vs MechSet: {:?} {:?}",
                want,
                p
            );
            let got = contact_bounds(&scene, def);
            let e = want.face_error(&got);
            prop_assert!(
                e <= FOOT_MM,
                "{:?} {:?}: contact bounds off by {} mm\n collider {:?}\n contact {:?}",
                def.kind,
                def,
                e,
                want,
                got
            );
            for m in mech_meshes(&scene, &def.id) {
                let v = world_mm(m);
                let top = v.iter().map(|q| q[2]).fold(f64::NEG_INFINITY, max_f64);
                if top - geo.pos[2] > TOL_MM {
                    let out = v.iter().map(|q| solid.outside(*q)).fold(0.0, max_f64);
                    prop_assert!(
                        out <= TOL_MM,
                        "`{}` {} mm outside its collider",
                        m.name,
                        out
                    );
                }
            }
        }
        if def.kind == MechKind::Vuk {
            let cup = node_vertices(&scene, &static_node(&def.id, "cup"));
            let top = cup.iter().map(|q| q[2]).fold(f64::NEG_INFINITY, max_f64);
            let bottom = cup.iter().map(|q| q[2]).fold(f64::INFINITY, min_f64);
            let r = cup
                .iter()
                .map(|q| libm::hypot(q[0] - geo.pos[0], q[1] - geo.pos[1]))
                .fold(0.0, max_f64);
            prop_assert!(top - geo.pos[2] <= FOOT_MM, "VUK cup above the playfield");
            prop_assert!(geo.pos[2] - bottom >= 27.0 - FOOT_MM, "VUK cup too shallow");
            prop_assert!(
                (r - geo.vuk_radius).abs() <= FOOT_MM,
                "VUK hole radius {} vs {}",
                r,
                geo.vuk_radius
            );
        }
    }
    Ok(())
}

/// REQ-VIS-001 / REQ-VIS-002 / REQ-VIS-007 (brief requirement 9): one to
/// four random valid mechs per table: drawn with every required part,
/// footprint within 0.1 mm, inside the collider + 0.5 mm, finite, indices
/// in range, deterministic.
#[test]
fn req_vis_001_prop_random_valid_mechs_are_drawn_on_their_colliders() {
    let mut runner = TestRunner::new(config(96, 0x1060_0001));
    let strategy = prop::collection::vec(valid_mech(), 1..5);
    runner
        .run(&strategy, |mut mechs| {
            for (i, m) in mechs.iter_mut().enumerate() {
                m.id = format!("p{i}");
            }
            check_generated(&mechs)
        })
        .unwrap();
}

/// REQ-VIS-001 (R7): one random valid mech of each collider kind per case,
/// so every kind gets the same number of cases.
#[test]
fn req_vis_001_prop_every_collider_kind_holds_its_footprint() {
    let mut runner = TestRunner::new(config(32, 0x1060_0002));
    let strategy = prop::collection::vec(valid_mech(), COLLIDER_KINDS.len());
    runner
        .run(&strategy, |mut mechs| {
            for (i, m) in mechs.iter_mut().enumerate() {
                m.id = format!("k{i}");
                m.kind = COLLIDER_KINDS[i];
                if m.kind == MechKind::Spinner {
                    let flap = m.radius.unwrap_or(28.0);
                    if m.height.unwrap_or(42.0) < flap + 2.0 {
                        m.height = Some(flap + 2.0);
                    }
                }
            }
            check_generated(&mechs)
        })
        .unwrap();
}

/// A hostile float: NaN, infinities, negative, zero, tiny, enormous or a
/// plain value.
fn hostile_f32() -> impl Strategy<Value = f32> {
    prop_oneof![
        Just(f32::NAN),
        Just(f32::INFINITY),
        Just(f32::NEG_INFINITY),
        Just(-25.0f32),
        Just(0.0f32),
        Just(1.0e-30f32),
        Just(1.0e9f32),
        Just(1.0e30f32),
        Just(f32::MAX),
        10.0f32..60.0,
    ]
}

fn hostile_mech() -> impl Strategy<Value = MechDef> {
    (
        kind(),
        prop::array::uniform3(prop_oneof![hostile_f32(), 50.0f32..450.0]),
        prop::option::of(hostile_f32()),
        prop::option::of(any::<u8>()),
        prop::array::uniform4(prop::option::of(hostile_f32())),
    )
        .prop_map(|(k, pos, angle, layer, [r, l, h, t])| {
            let mut d = mech("hostile", k, pos);
            d.angle_deg = angle;
            d.layer = layer;
            d.radius = r;
            d.length = l;
            d.height = h;
            d.thickness = t;
            d
        })
}

/// R11 (brief requirement 9): hostile `[[mechs]]` values never panic (or
/// hang): `generate` returns a `GenError`, or a glb that loads, has only
/// finite vertices and in-range indices, and draws the mech.
#[test]
fn req_vis_001_prop_hostile_mech_values_never_panic() {
    let mut runner = TestRunner::new(config(160, 0x1060_0003));
    runner
        .run(&hostile_mech(), |def| {
            let table = table_with(vec![def.clone()], vec![]);
            let Ok(g) = generate(&sweep_layout(), &table) else {
                return Ok(());
            };
            let scene = try_scene_of(&g.glb, "hostile").map_err(|e| {
                TestCaseError::fail(format!(
                    "generate accepted {def:?} but the glb does not load: {e}"
                ))
            })?;
            for m in &scene.meshes {
                let n = m.positions.len();
                prop_assert!(m.indices.iter().all(|&i| (i as usize) < n));
                prop_assert!(m.positions.iter().flatten().all(|c| c.is_finite()));
            }
            prop_assert!(
                scene.meshes.iter().any(|m| is_node_of(&m.name, &def.id)),
                "generate accepted {:?} without drawing it",
                def
            );
            Ok(())
        })
        .unwrap();
}
