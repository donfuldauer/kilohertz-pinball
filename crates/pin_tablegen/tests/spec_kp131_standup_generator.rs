//! KP-131 (issue #282), Independent Tester, black box. A `[[mechs]]` entry of
//! kind `standup_target` is drawn by the generator from the same parameters
//! as its collider (SPEC §7.4 REQ-VIS-001): the moving node
//! `mech:<id>.face` has the collider box as its bounds (0.1 mm), every
//! vertex of the mech lies within 0.5 mm of the box or is flush, the vertex
//! count is within `MAX_MECH_VERTICES`, the bundle loads and a `MechSet` can
//! be built from it; the stand-up keeps its `[[mechs]]` slot (REQ-VIS-002);
//! hostile parameters are generator errors naming `mechs[i]` (R11); tables
//! without a stand-up are unchanged (sim neutrality).

#[path = "spec_kp131_common.rs"]
mod common;

use common::*;
use pin_assets::{GltfScene, MeshData};
use pin_core::PhysicsDefaults;
use pin_core::fmath::{max_f64, min_f64};
use pin_core::ids::SwitchId;
use pin_core::schema::TableManifest;
use pin_core::schema::table::{MechDef, MechKind};
use pin_physics::mech::{MechSet, MechSpec};
use pin_tablegen::layout::{generate, generate_with_art};
use pin_tablegen::parts::MAX_MECH_VERTICES;

type Case = (String, Box<dyn Fn(&mut MechDef)>);

const ANGLES: [f32; 5] = [0.0, 37.0, 90.0, 180.0, 271.0];
/// (length, height, thickness) overrides of the sweep; `None` is the default.
const SIZES: [[Option<f32>; 3]; 4] = [
    [None, None, None],
    [Some(10.0), Some(10.0), Some(3.0)],
    [Some(40.0), Some(50.0), Some(6.0)],
    [Some(60.0), None, Some(8.5)],
];

/// 20 stand-ups on a grid (5 angles x 4 size sets) plus one on layer 1 at
/// z = 40 mm turned -33 degrees.
fn sweep_defs() -> Vec<MechDef> {
    let mut v = Vec::new();
    for (si, s) in SIZES.iter().enumerate() {
        for (ai, a) in ANGLES.iter().enumerate() {
            let id = format!("st_{si}_{ai}");
            let mut d = standup(
                &id,
                Some(&format!("sw_{id}")),
                [70.0 + 95.0 * ai as f32, 220.0 + 110.0 * si as f32, 0.0],
            );
            d.angle_deg = Some(*a);
            d.length = s[0];
            d.height = s[1];
            d.thickness = s[2];
            v.push(d);
        }
    }
    let mut hi = standup("st_hi", Some("sw_st_hi"), [250.0, 700.0, 40.0]);
    hi.layer = Some(1);
    hi.angle_deg = Some(-33.0);
    hi.height = Some(20.0);
    v.push(hi);
    v
}

fn sweep() -> (Vec<MechDef>, pin_tablegen::layout::GeneratedTable) {
    let defs = sweep_defs();
    let g = gen_ok(&layout(), &table_with(defs.clone()));
    (defs, g)
}

// ------------------------------------------------------------------ (a)(b)

/// REQ-VIS-001 (a), (b): `mech:<id>.face` exists exactly once per stand-up,
/// and its vertex bounds equal the collider box on all six faces within
/// 0.1 mm, for every angle and size of the sweep (defaults 25 x 32 x 5 mm
/// included).
#[test]
fn req_vis_001_face_node_once_and_bounds_equal_collider() {
    let (defs, g) = sweep();
    let (_b, _t, scene) = bundle_of(&g, "faces");
    let mut bad = Vec::new();
    for d in &defs {
        let n = nodes(&scene, &face_name(&d.id)).len();
        if n != 1 {
            bad.push(format!("{}: {n} nodes named {}", d.id, face_name(&d.id)));
            continue;
        }
        let bx = BoxMm::of(d);
        let e = bx.face_error(&node_vertices(&scene, &face_name(&d.id)));
        if e > FOOT_MM {
            bad.push(format!(
                "{}: face bounds differ from the box by {e} mm",
                d.id
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// REQ-VIS-001: the defaults of the face are the `[mechs.drop_target]`
/// values 25 x 32 x 5 mm (checked against literals, not the helper).
#[test]
fn req_vis_001_default_face_is_25_by_32_by_5_mm() {
    let g = gen_ok(&layout(), &base_table());
    assert_eq!(g.table.mechs[1].kind, MechKind::StandupTarget);
    assert!(g.table.mechs[1].length.is_none(), "fixture uses defaults");
    let scene_bundle = bundle_of(&g, "defaults");
    let scene = &scene_bundle.2;
    let pts = node_vertices(scene, &face_name("standup_1"));
    let bx = BoxMm::of(&g.table.mechs[1]);
    assert_eq!(bx.half, [2.5, 12.5, 16.0]);
    assert!(bx.face_error(&pts) <= FOOT_MM);
    // Extent along the three axes of the box frame.
    for (k, want) in [5.0, 25.0, 32.0].iter().enumerate() {
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for p in &pts {
            let l = bx.local(*p)[k];
            lo = min_f64(lo, l);
            hi = max_f64(hi, l);
        }
        assert!((hi - lo - want).abs() <= FOOT_MM, "axis {k}: {}", hi - lo);
    }
}

// ------------------------------------------------------------------ (c)

/// REQ-VIS-001 (c), REQ-VIS-006: every vertex of every node of the mech
/// (`mech:<id>.*`, `visual:mech:<id>`, `visual:mech:<id>#*`) is within
/// 0.5 mm of the collider box or flush with the playfield.
#[test]
fn req_vis_006_every_vertex_of_the_mech_is_on_the_box_or_flush() {
    let (defs, g) = sweep();
    let (_b, _t, scene) = bundle_of(&g, "tol");
    let mut bad = Vec::new();
    for d in &defs {
        let bx = BoxMm::of(d);
        let ms = mech_meshes(&scene, &d.id);
        if ms.is_empty() {
            bad.push(format!("{}: no node", d.id));
        }
        for m in ms {
            for p in world_mm(m) {
                if !bx.near_or_flush(p, TOL_MM) {
                    bad.push(format!(
                        "{}: node {} vertex {p:?} is {} mm from the box",
                        d.id,
                        m.name,
                        bx.distance(p)
                    ));
                    break;
                }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// REQ-VIS-001: the face is the only part named `mech:<id>.*` (the moving and
/// contact part) and the base, if any, is a static `visual:mech:<id>#...`
/// node; nothing else carries the mech's name.
#[test]
fn req_vis_001_only_face_and_static_details_carry_the_mech_name() {
    let (defs, g) = sweep();
    let (_b, _t, scene) = bundle_of(&g, "names");
    for d in &defs {
        for m in mech_meshes(&scene, &d.id) {
            let ok =
                m.name == face_name(&d.id) || m.name.starts_with(&format!("visual:mech:{}#", d.id));
            assert!(ok, "unexpected node `{}` of mech {}", m.name, d.id);
        }
    }
}

// ------------------------------------------------------------------ (d)

/// REQ-VIS-001 (d): at most `MAX_MECH_VERTICES` vertices per mech.
#[test]
fn req_vis_001_vertex_count_within_budget() {
    let (defs, g) = sweep();
    let (_b, _t, scene) = bundle_of(&g, "budget");
    for d in &defs {
        let n = mech_vertex_count(&scene, &d.id);
        assert!(n > 0, "{}: no vertices", d.id);
        assert!(
            n <= MAX_MECH_VERTICES,
            "{}: {n} > {MAX_MECH_VERTICES}",
            d.id
        );
    }
}

// ------------------------------------------------------------------ (e)

/// REQ-VIS-001 (e): the generated bundle loads with `load_table`, keeps every
/// stand-up def, and a `MechSet` can be built from the mech defs.
#[test]
fn req_vis_001_bundle_loads_and_mechset_builds() {
    let (defs, g) = sweep();
    let (_b, table, _scene) = bundle_of(&g, "load");
    let loaded = &table.manifest.mechs;
    assert_eq!(loaded.len(), defs.len());
    let specs: Vec<MechSpec> = loaded
        .iter()
        .enumerate()
        .map(|(i, d)| MechSpec::from_def(d, None, Some(SwitchId(100 + i as u16))))
        .collect();
    let set = MechSet::new(&specs, &PhysicsDefaults::builtin())
        .unwrap_or_else(|e| panic!("MechSet::new: {e}"));
    assert_eq!(set.len(), defs.len());
    for i in 0..set.len() {
        assert_eq!(set.kind(i), Some(MechKind::StandupTarget));
        assert_eq!(set.drop_target_down(i), None, "stand-ups never drop");
        assert!(!set.mech_switch_closed(i));
    }
}

// ------------------------------------------------------------------ slots

/// REQ-VIS-002: the generated `table.toml` keeps `[[mechs]]` order, so the
/// stand-up between a bumper and a sling is slot 1; the in-memory manifest
/// and the text agree.
#[test]
fn req_vis_002_mech_order_is_preserved_in_the_output() {
    let g = generated();
    let ids: Vec<&str> = g.table.mechs.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["bumper_1", "standup_1", "sling_1"]);
    let parsed = TableManifest::from_toml_str(&g.table_toml).unwrap();
    let ids: Vec<&str> = parsed.mechs.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["bumper_1", "standup_1", "sling_1"]);
    assert_eq!(parsed.mechs[1].kind, MechKind::StandupTarget);
    assert_eq!(parsed.mechs[1].switch.as_deref(), Some("standup_1_sw"));
    // Text order: the stand-up's entry sits between the other two.
    let t = &g.table_toml;
    let (a, b, c) = (
        t.find("bumper_1\"").unwrap(),
        t.find("id = \"standup_1\"").unwrap(),
        t.find("id = \"sling_1\"").unwrap(),
    );
    assert!(a < b && b < c, "text order {a} {b} {c}");
}

/// REQ-VIS-002: the sweep keeps its 21 stand-ups in input order.
#[test]
fn req_vis_002_sweep_order_is_preserved() {
    let (defs, g) = sweep();
    let want: Vec<&str> = defs.iter().map(|d| d.id.as_str()).collect();
    let got: Vec<&str> = g.table.mechs.iter().map(|d| d.id.as_str()).collect();
    assert_eq!(got, want);
}

// ------------------------------------------------------------------ hostile

/// REQ-VIS-001, R11: non-finite, zero, negative and absurd (10 m) sizes and
/// non-finite position or angle are `GenError`s naming `mechs[1]`, never a
/// panic.
#[test]
fn req_vis_001_hostile_parameters_are_generator_errors_naming_the_mech() {
    let mut cases: Vec<Case> = Vec::new();
    for v in [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.0,
        -5.0,
        10_000.0,
    ] {
        cases.push((format!("length {v}"), Box::new(move |d| d.length = Some(v))));
        cases.push((format!("height {v}"), Box::new(move |d| d.height = Some(v))));
        cases.push((
            format!("thickness {v}"),
            Box::new(move |d| d.thickness = Some(v)),
        ));
    }
    for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        cases.push((
            format!("angle {v}"),
            Box::new(move |d| d.angle_deg = Some(v)),
        ));
        cases.push((
            format!("position x {v}"),
            Box::new(move |d| d.position = Some([v, 500.0, 0.0])),
        ));
        cases.push((
            format!("position y {v}"),
            Box::new(move |d| d.position = Some([300.0, v, 0.0])),
        ));
        cases.push((
            format!("position z {v}"),
            Box::new(move |d| d.position = Some([300.0, 500.0, v])),
        ));
    }
    let mut bad = Vec::new();
    for (what, edit) in &cases {
        let mut t = base_table();
        edit(&mut t.mechs[1]);
        match generate(&layout(), &t) {
            Ok(_) => bad.push(format!("{what}: generated without error")),
            Err(e) => {
                let s = format!("{e} {}", e.element);
                if !s.contains("mechs[1]") {
                    bad.push(format!("{what}: error does not name mechs[1]: {s}"));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ------------------------------------------------------------------ neutrality

/// Parses the pinned (length, digest) of `name`.
fn pinned(text: &str, name: &str) -> (usize, u64) {
    for l in text.lines() {
        let f: Vec<&str> = l.split(' ').collect();
        if f.len() == 3 && f[0] == name {
            return (
                f[1].parse().unwrap(),
                u64::from_str_radix(f[2], 16).unwrap(),
            );
        }
    }
    panic!("no digest line for {name}");
}

fn shipped(name: &str) -> (pin_core::schema::LayoutManifest, TableManifest) {
    let d = shipped_dir(name);
    (
        read_layout(&d.join("layout.toml")),
        read_table(&d.join("table.toml")),
    )
}

/// REQ-VIS-001 (sim neutrality): no shipped table contains a stand-up, and
/// each generates deterministically.
#[test]
fn req_vis_001_no_shipped_table_has_a_standup_target() {
    for name in SHIPPED {
        let (l, t) = shipped(name);
        assert!(
            t.mechs.iter().all(|m| m.kind != MechKind::StandupTarget),
            "{name}"
        );
        let a = gen_ok(&l, &t);
        let b = gen_ok(&l, &t);
        assert_eq!(a.glb, b.glb, "{name}: glb differs between runs");
        assert_eq!(a.table_toml, b.table_toml, "{name}: table.toml differs");
        assert!(
            !a.table_toml.contains("standup_target"),
            "{name}: table.toml mentions a stand-up"
        );
    }
}

/// REQ-VIS-001 (sim neutrality): the Feature Lab `playfield.glb` has the
/// length and FNV-1a-64 pinned for both the original and hanging gates
/// (the `pin_tablegen build` output, which maps the playfield art since
/// KP-028 (#109): `generate_with_art`).
#[test]
fn req_vis_001_feature_lab_playfield_matches_the_pinned_digest() {
    let (l, mut t) = shipped("feature_lab");
    // The pinned build includes the backbox entrance cup on layer zero.
    let source = shipped_dir("feature_lab").join("backbox_layout.toml");
    let bb = pin_tablegen::backbox::parse_backbox_layout(&std::fs::read_to_string(source).unwrap())
        .expect("backbox layout");
    let check = |t: &TableManifest, digests| {
        let (len, hash) = pinned(digests, "playfield.glb");
        let merged = pin_tablegen::backbox::generate_backbox(&bb.backbox, t).expect("backbox");
        let g = generate_with_art(&l, &merged.table).expect("generate_with_art");
        assert_eq!(g.glb.len(), len, "playfield.glb length");
        assert_eq!(fnv1a64(&g.glb), hash, "playfield.glb FNV-1a-64");
    };
    check(&t, include_str!("fixtures/feature_lab_gate.digests"));
    let gate = t.mechs.iter_mut().find(|m| m.id == "walls[16]").unwrap();
    gate.position = Some([540., 965., 0.]);
    gate.angle_deg = None;
    gate.length = None;
    check(&t, include_str!("fixtures/feature_lab_bundle.digests"));
}

fn plain_digest(m: &MeshData) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(m.name.as_bytes());
    for p in &m.positions {
        for c in p {
            v.extend_from_slice(&c.to_bits().to_le_bytes());
        }
    }
    for x in &m.indices {
        v.extend_from_slice(&x.to_le_bytes());
    }
    for col in &m.transform {
        for c in col {
            v.extend_from_slice(&c.to_bits().to_le_bytes());
        }
    }
    v
}

fn without_nodes_of(scene: &GltfScene, id: &str) -> Vec<Vec<u8>> {
    scene
        .meshes
        .iter()
        .filter(|m| !is_node_of(&m.name, id))
        .map(plain_digest)
        .collect()
}

/// REQ-VIS-001 (sim neutrality): adding a stand-up changes no other node:
/// every other primitive of the fixture (and every other `[[mechs]]` entry
/// of `table.toml`) is identical to the table without it.
#[test]
fn req_vis_001_a_standup_changes_no_other_node() {
    let with = generated();
    let mut t = base_table();
    t.mechs.retain(|m| m.id != "standup_1");
    t.switches.retain(|s| s.id != "standup_1_sw");
    let without = gen_ok(&layout(), &t);
    let (_b1, _t1, s1) = bundle_of(&with, "with");
    let (_b2, _t2, s2) = bundle_of(&without, "without");
    let a = without_nodes_of(&s1, "standup_1");
    let b: Vec<Vec<u8>> = s2.meshes.iter().map(plain_digest).collect();
    assert_eq!(a.len(), b.len(), "node counts");
    assert!(a == b, "a node other than the stand-up's changed");
    let ids_with: Vec<_> = with
        .table
        .mechs
        .iter()
        .filter(|m| m.id != "standup_1")
        .cloned()
        .collect();
    assert_eq!(ids_with, without.table.mechs);
    // And the stand-up did add its own nodes.
    assert!(s1.meshes.len() > s2.meshes.len());
}

/// REQ-VIS-001: a target switch with a position and no stand-up mech is not
/// drawn (the generator adds no node for it).
#[test]
fn req_vis_001_plain_target_switch_is_not_drawn() {
    let mut t = base_table();
    t.mechs.retain(|m| m.id != "standup_1");
    let g = gen_ok(&layout(), &t);
    let (_b, _t, scene) = bundle_of(&g, "plain");
    assert!(
        scene
            .meshes
            .iter()
            .all(|m| !m.name.contains("plain_target") && !m.name.contains("standup")),
        "unexpected node for a plain target switch"
    );
}
