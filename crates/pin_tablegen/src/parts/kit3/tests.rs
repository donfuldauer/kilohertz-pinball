//! Unit tests of parts kit III (SPEC §7.4: REQ-VIS-001, REQ-VIS-004,
//! REQ-VIS-006).

use super::check::check;
use super::*;
use crate::layout::{GeneratedTable, generate, generate_colliders_only};
use crate::parts::surface::{vmax3, vmin3};
use crate::parts::tests::{Loaded, apex_dir, copy_dir, load_generated, load_in, scratch};
use crate::parts::{VisualReport, VisualRule, validate_visuals};
use glam::{DVec3, Vec3};
use pin_assets::{GltfScene, MeshData, Vfs, load_gltf};
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::parts::ResolvedMaterial;
use pin_core::schema::table::{LampDef, SplineDef};
use pin_physics::world::Wireform;
use proptest::prelude::*;
use std::path::Path;

const FIXTURE_TABLE: &str = include_str!("../../../tests/fixtures/parts_kit/table.toml");
const FIXTURE_LAYOUT: &str = include_str!("../../../tests/fixtures/parts_kit/layout.toml");
const TOL: f64 = 0.5e-3;

fn base(extra: &str) -> TableManifest {
    TableManifest::from_toml_str(&format!("{FIXTURE_TABLE}\n{extra}")).unwrap()
}

fn layout(extra: &str) -> LayoutManifest {
    LayoutManifest::from_toml_str(&format!("{FIXTURE_LAYOUT}\n{extra}")).unwrap()
}

/// A closed front edge (the fixture's border is open on the apron side).
const FRONT_WALL: &str = r#"
[[walls]]
points = [[0.0, 0.0], [514.0, 0.0]]
material = "wood"
"#;

fn scene_of(g: &GeneratedTable) -> GltfScene {
    let d = scratch("k3scene");
    std::fs::write(d.0.join("playfield.glb"), &g.glb).unwrap();
    let vfs = Vfs::open(&d.0).unwrap();
    load_gltf(&vfs, "playfield.glb").unwrap()
}

fn wire(id: &str, points: Vec<[f32; 3]>, gauge: f32, roll: Option<Vec<f32>>) -> SplineDef {
    SplineDef {
        id: id.into(),
        kind: SplineKind::Wireform,
        layer: 1,
        gauge: Some(gauge),
        points,
        roll_deg: roll,
    }
}

fn wire_part(fields: StyleFields) -> ResolvedPart {
    ResolvedPart {
        name: "wire_style".into(),
        kind: PartKind::Wireform,
        style: "wireform".into(),
        bind: None,
        fields,
        material: None,
        trim_material: None,
        placement: Placement {
            position: [0.0; 3],
            rotation_deg: [0.0; 3],
        },
    }
}

fn empty_scene() -> KitScene {
    KitScene {
        floor: Some([[0.0, 0.0], [0.514, 1.07]]),
        posts: Vec::new(),
        front_closed: false,
        min_collider_y: 0.0,
        ball_radius_m: 0.0135,
    }
}

fn v(p: [f32; 3]) -> DVec3 {
    DVec3::from_array(p.map(f64::from))
}

/// Checks the tube node of `def` against the physics rails: every ring
/// centre and every chord midpoint between ring centres within 0.5 mm of
/// a rail, every vertex within the tube radius + 0.5 mm; returns the
/// largest centre-line deviation (m).
fn check_tubes(def: &SplineDef, n: &MechNode, sides: usize, radius: f64, chords: bool) -> f64 {
    let wf = wire_model(def).unwrap();
    let rails = dense_rails(&wf);
    let m = &n.mesh;
    assert_eq!(m.positions.len() % (2 * sides), 0, "{}", def.id);
    let rings = m.positions.len() / (2 * sides);
    let mut worst = 0.0f64;
    for (rail, line) in rails.iter().enumerate() {
        let centres: Vec<DVec3> = (0..rings)
            .map(|i| {
                let start = (rail * rings + i) * sides;
                m.positions[start..start + sides]
                    .iter()
                    .map(|&p| v(p))
                    .sum::<DVec3>()
                    / sides as f64
            })
            .collect();
        for (i, c) in centres.iter().enumerate() {
            let d = polyline_distance(line, *c);
            worst = max_f64(worst, d);
            assert!(d <= TOL, "{}: ring {i} centre {d} m off", def.id);
            if chords && i + 1 < centres.len() {
                let mid = (*c + centres[i + 1]) * 0.5;
                let d = polyline_distance(line, mid);
                worst = max_f64(worst, d);
                assert!(d <= TOL, "{}: chord {i} midpoint {d} m off", def.id);
            }
            // Every vertex of the ring: the tube radius from its centre.
            let start = (rail * rings + i) * sides;
            for &p in &m.positions[start..start + sides] {
                let d = (v(p) - *c).length();
                assert!(
                    (d - radius).abs() < 2.0e-6,
                    "{}: ring {i} radius {d}",
                    def.id
                );
                assert!(d + worst <= radius + TOL);
            }
        }
    }
    worst
}

/// The two physics rails sampled densely (`Wireform::rail_points`, 64
/// samples per segment), m.
fn dense_rails(wf: &Wireform) -> [Vec<DVec3>; 2] {
    let n = wf.centerline().segment_count() * 64;
    let max_t = wf.centerline().max_t();
    let pts: Vec<(DVec3, DVec3)> = (0..=n)
        .map(|k| {
            let (a, b) = wf.rail_points(max_t * k as f32 / n as f32);
            (a.as_dvec3(), b.as_dvec3())
        })
        .collect();
    [
        pts.iter().map(|p| p.0).collect(),
        pts.iter().map(|p| p.1).collect(),
    ]
}

fn polyline_distance(line: &[DVec3], p: DVec3) -> f64 {
    line.windows(2)
        .map(|w| crate::parts::surface::segment_distance(p, w[0], w[1]))
        .fold(f64::INFINITY, min_f64)
}

fn finite_and_indexed(n: &MechNode) {
    let m = &n.mesh;
    assert!(
        m.positions.iter().flatten().all(|x| x.is_finite()),
        "{}",
        n.name
    );
    assert!(
        m.normals.iter().flatten().all(|x| x.is_finite()),
        "{}",
        n.name
    );
    assert_eq!(m.positions.len(), m.normals.len(), "{}", n.name);
    assert_eq!(m.indices.len() % 3, 0, "{}", n.name);
    assert!(
        m.indices.iter().all(|&i| (i as usize) < m.positions.len()),
        "{}",
        n.name
    );
}

fn bounds_of(points: &[[f32; 3]]) -> (DVec3, DVec3) {
    points.iter().fold(
        (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY)),
        |(lo, hi), &p| (vmin3(lo, v(p)), vmax3(hi, v(p))),
    )
}

fn bounds(n: &MechNode) -> (DVec3, DVec3) {
    bounds_of(&n.mesh.positions)
}

fn mesh_bounds(m: &MeshData) -> (DVec3, DVec3) {
    bounds_of(&m.positions)
}

// ------------------------------------------------------------------ wireforms

/// REQ-VIS-001: straight, curved and rolled wireforms; the tube axes sit
/// on the physics rails (ring centres and chord midpoints within 0.5 mm),
/// every vertex within the tube radius + 0.5 mm; the node follows the
/// naming contract.
#[test]
fn req_vis_001_wireform_tubes_follow_the_physics_rails() {
    let straight = wire(
        "straight",
        vec![[100.0, 100.0, 50.0], [100.0, 300.0, 60.0]],
        13.0,
        None,
    );
    let curved = wire(
        "curved",
        vec![
            [100.0, 400.0, 60.0],
            [160.0, 460.0, 70.0],
            [240.0, 470.0, 80.0],
            [300.0, 420.0, 90.0],
        ],
        19.0,
        None,
    );
    let rolled = wire(
        "rolled",
        vec![
            [100.0, 600.0, 60.0],
            [180.0, 640.0, 65.0],
            [260.0, 600.0, 70.0],
        ],
        25.0,
        Some(vec![0.0, 40.0, -20.0]),
    );
    for def in [&straight, &curved, &rolled] {
        let out = wireform_visual(def, None, None, &empty_scene()).unwrap();
        assert_eq!(out.len(), 1, "{}", def.id);
        let n = &out[0];
        assert_eq!(n.name, format!("visual:{}", def.id));
        assert_eq!(n.owner, def.id);
        assert_eq!(n.layer, 1);
        assert!(!n.moving);
        assert_eq!(n.mesh.material, "chrome");
        finite_and_indexed(n);
        let worst = check_tubes(def, n, 8, 1.5e-3, true);
        assert!(worst < 0.1e-3, "{}: {worst}", def.id);
    }
}

/// REQ-VIS-001: a bound `wireform` part gives the tube radius, sides and
/// material (A.5: `wireform_chrome`); out-of-range values are errors
/// naming the spline.
#[test]
fn req_vis_001_wireform_part_styles_the_tubes() {
    let t = base(
        r#"
[[splines]]
id = "wire_s"
kind = "wireform"
layer = 1
gauge = 15.0
points = [[100.0, 600.0, 60.0], [200.0, 700.0, 70.0], [300.0, 720.0, 80.0]]

[[parts]]
id = "wire_style"
kind = "wireform"
style = "wireform_chrome"
bind = "splines:wire_s"
overrides = { tube_radius = 2.5, tube_sides = 12 }
"#,
    );
    let l = layout("");
    let parts = t.all_parts(&l).unwrap();
    let def = t.splines.iter().find(|s| s.id == "wire_s").unwrap();
    let (w, r) = spline_parts(&t, None, &parts, "wire_s");
    assert!(w.is_some() && r.is_none());
    let out = wireform_visual(def, w, None, &empty_scene()).unwrap();
    assert_eq!(out[0].mesh.material, "chrome");
    check_tubes(def, &out[0], 12, 2.5e-3, true);
    let style = WireStyle::of("wire_s", w).unwrap();
    assert_eq!((style.tube_sides, style.material.as_str()), (12, "chrome"));
    let mut bad = w.unwrap().clone();
    bad.fields.tube_sides = Some(70);
    let e = wireform_visual(def, Some(&bad), None, &empty_scene()).unwrap_err();
    assert!(
        matches!(&e, PartsError::InvalidPart { id, field, .. } if id == "wire_s" && field == "tube_sides"),
        "{e}"
    );
    bad.fields.tube_sides = Some(8);
    bad.fields.tube_radius = Some(f32::NAN);
    let e = wireform_visual(def, Some(&bad), None, &empty_scene()).unwrap_err();
    assert!(e.to_string().contains("tube_radius"), "{e}");
}

/// REQ-VIS-001 / R11: degenerate or hostile splines are errors naming the
/// spline and the field, never panics.
#[test]
fn req_vis_001_degenerate_wireforms_are_errors_naming_the_spline() {
    let ok = vec![[0.0, 0.0, 10.0], [0.0, 100.0, 10.0]];
    let cases: Vec<(SplineDef, &str)> = vec![
        (wire("one", vec![[0.0, 0.0, 0.0]], 13.0, None), "points"),
        (
            wire(
                "nan",
                vec![[0.0, f32::NAN, 0.0], [1.0, 1.0, 1.0]],
                13.0,
                None,
            ),
            "points",
        ),
        (
            wire("same", vec![[5.0, 5.0, 5.0], [5.0, 5.0, 5.0]], 13.0, None),
            "points",
        ),
        (wire("g0", ok.clone(), 0.0, None), "gauge"),
        (wire("gneg", ok.clone(), -3.0, None), "gauge"),
        (wire("ghuge", ok.clone(), 1.0e9, None), "gauge"),
        (wire("ginf", ok.clone(), f32::INFINITY, None), "gauge"),
        (wire("roll", ok.clone(), 13.0, Some(vec![0.0])), "roll_deg"),
        (
            wire("rollnan", ok.clone(), 13.0, Some(vec![0.0, f32::NAN])),
            "roll_deg",
        ),
        (
            wire("many", vec![[0.0, 0.0, 0.0]; 5000], 13.0, None),
            "points",
        ),
    ];
    for (def, field) in cases {
        let e = wireform_visual(&def, None, None, &empty_scene()).unwrap_err();
        match &e {
            PartsError::InvalidPart { id, field: f, .. } => {
                assert_eq!(id, &def.id);
                assert_eq!(f, field, "{e}");
            }
            other => panic!("{other}"),
        }
    }
    let mut no_gauge = wire("nog", ok, 13.0, None);
    no_gauge.gauge = None;
    let e = wireform_visual(&no_gauge, None, None, &empty_scene()).unwrap_err();
    assert_eq!(
        e.to_string(),
        "part `nog`: `gauge` is missing (a wireform needs its rail spacing)"
    );
}

/// REQ-VIS-001: a long, curly 64-sided wireform stays within the vertex
/// budget (the ring count is capped) and its rings stay on the rails.
#[test]
fn req_vis_001_ring_count_is_capped_by_the_vertex_budget() {
    let points: Vec<[f32; 3]> = (0..15)
        .map(|i| {
            let a = i as f32 * 0.9;
            [
                250.0 + 150.0 * libm::cosf(a),
                500.0 + 150.0 * libm::sinf(a) + 10.0 * i as f32,
                40.0 + 2.0 * i as f32,
            ]
        })
        .collect();
    let def = wire("curly", points, 33.0, None);
    let rp = wire_part(StyleFields {
        tube_sides: Some(64),
        ..StyleFields::default()
    });
    let out = wireform_visual(&def, Some(&rp), None, &empty_scene()).unwrap();
    let total: usize = out.iter().map(|n| n.mesh.positions.len()).sum();
    assert!(total <= MAX_PART_VERTICES, "{total}");
    let wf = wire_model(&def).unwrap();
    let m = &out[0].mesh;
    let rings = m.positions.len() / 128;
    assert!(rings > wf.centerline().segment_count());
    let rails = dense_rails(&wf);
    for i in 0..2 * rings {
        let c = m.positions[i * 64..(i + 1) * 64]
            .iter()
            .map(|&p| v(p))
            .sum::<DVec3>()
            / 64.0;
        let d = min_f64(
            polyline_distance(&rails[0], c),
            polyline_distance(&rails[1], c),
        );
        assert!(d <= TOL, "ring {i}: {d}");
    }
    // More segments than rings: the rings are spread evenly along the
    // curve, still on the rails, still within the budget.
    let many: Vec<[f32; 3]> = (0..200)
        .map(|i| [100.0 + (i % 2) as f32 * 3.0, 10.0 * i as f32, 40.0])
        .collect();
    let def = wire("many", many, 13.0, None);
    let out = wireform_visual(&def, Some(&rp), None, &empty_scene()).unwrap();
    assert!(out.iter().map(|n| n.mesh.positions.len()).sum::<usize>() <= MAX_PART_VERTICES);
    check_tubes(&def, &out[0], 64, 1.5e-3, false);
    // `rail_params` refuses a cap below the ring count it needs.
    assert!(rail_params(&wf, 1.0e-4, 2).is_none());
}

/// REQ-VIS-006: a support is drawn only on a layer-0 post under the wire
/// (from the post's top to below a resting ball), numbered from the
/// spline start; nowhere else.
#[test]
fn req_vis_006_supports_stand_only_on_posts() {
    let def = wire(
        "sup",
        vec![
            [100.0, 100.0, 80.0],
            [100.0, 300.0, 90.0],
            [100.0, 500.0, 100.0],
        ],
        13.0,
        None,
    );
    let post = |x: f64, y: f64, r: f64| PostFootprint {
        name: "posts[0]".into(),
        centre: [x, y],
        radius: r,
        top: 0.028,
    };
    let mut scene = empty_scene();
    // Two posts under the wire (out of order), one too thin, one beside it.
    scene.posts = vec![
        post(0.1, 0.4, 0.008),
        post(0.1, 0.2, 0.008),
        post(0.1, 0.3, 0.001),
        post(0.3, 0.3, 0.01),
    ];
    let out = wireform_visual(&def, None, None, &scene).unwrap();
    let names: Vec<&str> = out.iter().map(|n| n.name.as_str()).collect();
    assert_eq!(
        names,
        ["visual:sup", "visual:sup#support0", "visual:sup#support1"]
    );
    let wf = wire_model(&def).unwrap();
    let sag = 0.0135 - libm::sqrt(0.0135f64.powi(2) - 0.0065f64.powi(2));
    for (n, y) in out[1..].iter().zip([0.2, 0.4]) {
        finite_and_indexed(n);
        let (lo, hi) = bounds(n);
        assert!((lo.z - 0.028).abs() < 1.0e-6, "{}", lo.z);
        for p in &n.mesh.positions {
            let d = libm::hypot(f64::from(p[0]) - 0.1, f64::from(p[1]) - y);
            assert!(d + TOL <= 0.008, "{d}");
        }
        // Under the wire, below a resting ball's lowest point.
        let c = wf
            .centerline()
            .closest_point(Vec3::new(0.1, y as f32, 0.09), None);
        assert!(hi.z <= f64::from(c.point.z) - sag + 1.0e-6, "{}", hi.z);
        assert_eq!(n.layer, 1);
        assert_eq!(n.mesh.material, "chrome");
    }
}

// ------------------------------------------------------------------ plastic ramps

const RAMP_TABLE: &str = r#"
[[splines]]
id = "wire_p"
kind = "wireform"
layer = 1
gauge = 13.0
points = [[300.0, 600.0, 60.0], [320.0, 700.0, 70.0], [330.0, 800.0, 80.0]]

[[parts]]
id = "ramp_p"
kind = "plastic_ramp"
bind = "ramps[0]"
"#;

const RAMP_LAYOUT: &str = r#"
[[ramps]]
spline = "wire_p"
entry_width = 40.0
"#;

/// The local cross-section coordinates `(along, s, h)` of `p` in the
/// wireform's frame at its closest centre-line point (m).
fn section(wf: &Wireform, p: DVec3) -> (f64, f64, f64) {
    let c = wf.centerline().closest_point(p.as_vec3(), None);
    let f = wf.frame_at(c.t);
    let d = p - c.point.as_dvec3();
    (
        d.dot(f.tangent.as_dvec3()),
        d.dot(f.binormal.as_dvec3()),
        d.dot(f.normal.as_dvec3()),
    )
}

/// REQ-VIS-001: a plastic ramp bound to the layout ramp using the spline
/// gets `#floor` (between the rails, `width` wide, in the plane of the
/// rail axes within 0.5 mm), `#wall_left` / `#wall_right` (`height` tall,
/// `thickness` thick at the floor's edges) and `#flap` (before the
/// spline start, in the floor's plane): defaults and overrides.
#[test]
fn req_vis_001_plastic_ramp_floor_walls_and_flap() {
    for (over, want) in [
        ("", [60.0, 25.0, 3.0]),
        (
            "overrides = { width = 40.0, height = 10.0, thickness = 1.0 }",
            [40.0, 10.0, 1.0],
        ),
        (
            "overrides = { width = 80.0, height = 35.0, thickness = 5.0 }",
            [80.0, 35.0, 5.0],
        ),
    ] {
        let t = base(&format!("{RAMP_TABLE}{over}\n"));
        let l = layout(RAMP_LAYOUT);
        let parts = t.all_parts(&l).unwrap();
        let out = table_kit3_visuals(&t, Some(&l), &parts, &[]).unwrap();
        let names: Vec<&str> = out.iter().map(|n| n.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "visual:wire_p",
                "visual:wire_p#floor",
                "visual:wire_p#wall_left",
                "visual:wire_p#wall_right",
                "visual:wire_p#flap"
            ]
        );
        let def = t.splines.iter().find(|s| s.id == "wire_p").unwrap();
        let wf = wire_model(def).unwrap();
        let [w, h, th] = want.map(|x: f64| x * 1.0e-3);
        let drop = f64::from(FLOOR_DROP_MM) * 1.0e-3;
        let by = |name: &str| out.iter().find(|n| n.name == name).unwrap();
        let floor = by("visual:wire_p#floor");
        assert_eq!(floor.mesh.material, "plastic_translucent");
        let mut widest = 0.0f64;
        for &p in &floor.mesh.positions {
            let (_, s, hh) = section(&wf, v(p));
            assert!((hh + drop).abs() < 1.0e-5, "floor h {hh}");
            assert!(hh.abs() <= TOL);
            assert!(s.abs() <= 0.5 * w + 1.0e-5, "floor s {s}");
            widest = max_f64(widest, s.abs());
        }
        assert!((widest - 0.5 * w).abs() < 1.0e-5);
        for (name, sign) in [
            ("visual:wire_p#wall_left", -1.0),
            ("visual:wire_p#wall_right", 1.0),
        ] {
            let n = by(name);
            assert_eq!(n.layer, 1);
            let (mut lo_s, mut hi_s, mut hi_h) = (f64::INFINITY, 0.0f64, f64::NEG_INFINITY);
            for &p in &n.mesh.positions {
                let (_, s, hh) = section(&wf, v(p));
                assert!(s * sign > 0.0, "{name} on the wrong side");
                lo_s = min_f64(lo_s, s.abs());
                hi_s = max_f64(hi_s, s.abs());
                hi_h = max_f64(hi_h, hh);
                assert!(hh >= -drop - 1.0e-5 && hh <= h + 1.0e-5, "{name} h {hh}");
            }
            assert!((lo_s - 0.5 * w).abs() < 1.0e-5, "{name} inner {lo_s}");
            assert!((hi_s - 0.5 * w - th).abs() < 1.0e-5, "{name} outer {hi_s}");
            assert!((hi_h - h).abs() < 1.0e-5, "{name} top {hi_h}");
        }
        let flap = by("visual:wire_p#flap");
        let start = wf.frame_at(0.0);
        let c0 = wf.centerline().point(0.0).as_dvec3();
        for &p in &flap.mesh.positions {
            let d = v(p) - c0;
            let along = d.dot(start.tangent.as_dvec3());
            assert!(along <= 1.0e-6 && along >= -f64::from(FLAP_LENGTH_MM) * 1.0e-3 - 1.0e-6);
            assert!((d.dot(start.normal.as_dvec3()) + drop).abs() < 1.0e-5);
            assert!(d.dot(start.binormal.as_dvec3()).abs() <= 0.5 * w + 1.0e-5);
        }
        for n in &out {
            finite_and_indexed(n);
        }
        let total: usize = out.iter().map(|n| n.mesh.positions.len()).sum();
        assert!(total <= MAX_PART_VERTICES);
        // Without the layout (the generator's hook) the ramp style is
        // unknown: the tubes alone.
        let plain = table_kit3_visuals(&t, None, &parts, &[]).unwrap();
        assert_eq!(plain.len(), 1);
        let with_layout =
            crate::parts::table_visuals_with_layout(&t, Some(&l), &Default::default(), &parts, &[])
                .unwrap();
        assert!(with_layout.iter().any(|n| n.name == "visual:wire_p#floor"));
    }
}

/// REQ-VIS-001: a plastic ramp's sizes out of range are errors naming the
/// spline; the trim material dresses the walls and the flap.
#[test]
fn req_vis_001_plastic_ramp_style_errors_and_trim() {
    let t = base(RAMP_TABLE);
    let l = layout(RAMP_LAYOUT);
    let parts = t.all_parts(&l).unwrap();
    let def = t.splines.iter().find(|s| s.id == "wire_p").unwrap();
    let (_, ramp) = spline_parts(&t, Some(&l), &parts, "wire_p");
    let mut r = ramp.unwrap().clone();
    let style = RampStyle::of("wire_p", &r).unwrap();
    assert_eq!(style.trim_material, "plastic_translucent");
    r.fields.width = Some(600.0);
    let e = wireform_visual(def, None, Some(&r), &empty_scene()).unwrap_err();
    assert!(e.to_string().contains("`width`"), "{e}");
    r.fields.width = None;
    r.trim_material = t
        .part_library()
        .unwrap()
        .material("plastic_black")
        .map(|d| ResolvedMaterial {
            def: d.clone(),
            physical: None,
        });
    let out = wireform_visual(def, None, Some(&r), &empty_scene()).unwrap();
    for n in &out[1..] {
        let want = if n.name.ends_with("#floor") {
            "plastic_translucent"
        } else {
            "plastic_black"
        };
        assert_eq!(n.mesh.material, want, "{}", n.name);
    }
}

// ------------------------------------------------------------------ plastics

fn plastic(extra: &str) -> ResolvedPart {
    let t = base(&format!("[[parts]]\nid = \"pl\"\n{extra}\n"));
    let lib = t.part_library().unwrap();
    t.resolve_parts(&lib)
        .unwrap()
        .into_iter()
        .find(|p| p.name == "pl")
        .unwrap()
}

/// REQ-VIS-001 / REQ-VIS-004: a plastic's bottom face is exactly at its
/// declared `z` (within 1 µm in f32) and its top `thickness` above; the
/// node is `visual:part:<id>`, layer 0, the style's material.
#[test]
fn req_vis_004_plastics_sit_at_their_declared_heights() {
    for z in [0.0f32, 27.5, 50.0, 61.3] {
        let p = plastic(&format!(
            "kind = \"plastic\"\nposition = [200.0, 500.0, {z}]\n"
        ));
        let n = plastic_visual(&p).unwrap();
        assert_eq!(n.name, "visual:part:pl");
        assert_eq!(n.owner, "part:pl");
        assert_eq!(n.layer, 0);
        assert_eq!(n.mesh.material, "plastic_translucent");
        finite_and_indexed(&n);
        let (lo, hi) = bounds(&n);
        let want = f64::from(z) * 1.0e-3;
        assert!((lo.z - want).abs() <= 1.0e-6, "bottom {} vs {want}", lo.z);
        assert!((hi.z - want - 0.003).abs() <= 1.0e-6, "top {}", hi.z);
        assert!((hi.x - lo.x - 0.05).abs() < 1.0e-6 && (hi.y - lo.y - 0.03).abs() < 1.0e-6);
        assert!(((lo.x + hi.x) * 0.5 - 0.2).abs() < 1.0e-6);
    }
}

/// REQ-VIS-004 (SPEC A.5 placement): `position + Rz·Ry·Rx·p`; a 90° `rz`
/// swaps the plan extents, a 90° `rx` stands the plate up (local `z`
/// along `-y`, local `y` along `z`).
#[test]
fn req_vis_004_plastic_rotations_follow_appendix_a5() {
    let at = "kind = \"plastic\"\nposition = [200.0, 500.0, 40.0]\n";
    let rz = plastic(&format!("{at}rotation_deg = [0.0, 0.0, 90.0]\n"));
    let (lo, hi) = bounds(&plastic_visual(&rz).unwrap());
    assert!((hi.x - lo.x - 0.03).abs() < 1.0e-6, "{lo} {hi}");
    assert!((hi.y - lo.y - 0.05).abs() < 1.0e-6);
    assert!((lo.z - 0.04).abs() < 1.0e-6 && (hi.z - 0.043).abs() < 1.0e-6);
    let rx = plastic(&format!("{at}rotation_deg = [90.0, 0.0, 0.0]\n"));
    let (lo, hi) = bounds(&plastic_visual(&rx).unwrap());
    assert!((hi.x - lo.x - 0.05).abs() < 1.0e-6);
    assert!(
        (lo.y - 0.497).abs() < 1.0e-6 && (hi.y - 0.5).abs() < 1.0e-6,
        "{lo} {hi}"
    );
    assert!((lo.z - 0.025).abs() < 1.0e-6 && (hi.z - 0.055).abs() < 1.0e-6);
    // Rx first, then Rz: the stood-up plate turned to face x.
    let both = plastic(&format!("{at}rotation_deg = [90.0, 0.0, 90.0]\n"));
    let (lo, hi) = bounds(&plastic_visual(&both).unwrap());
    assert!(
        (lo.x - 0.2).abs() < 1.0e-6 && (hi.x - 0.203).abs() < 1.0e-6,
        "{lo} {hi}"
    );
    assert!((hi.y - lo.y - 0.05).abs() < 1.0e-6);
}

/// REQ-VIS-004: every A.5 shape draws within its declared extents; a
/// polygon follows its outline (either winding); a star has its points.
#[test]
fn req_vis_004_plastic_shapes() {
    let at = "position = [250.0, 500.0, 30.0]";
    let p = |kind: &str, o: &str| format!("kind = \"{kind}\"\n{at}\noverrides = {{ {o} }}");
    let cases: Vec<(String, [f64; 2])> = vec![
        (
            p(
                "plastic",
                "shape = \"rectangle\", width = 60.0, length = 20.0",
            ),
            [60.0, 20.0],
        ),
        (
            p(
                "plastic",
                "shape = \"capsule\", width = 20.0, length = 70.0",
            ),
            [20.0, 70.0],
        ),
        (
            p(
                "plastic",
                "shape = \"capsule\", width = 70.0, length = 20.0",
            ),
            [70.0, 20.0],
        ),
        (
            p("plastic", "shape = \"round\", width = 40.0"),
            [40.0, 40.0],
        ),
        (
            p(
                "plastic",
                "shape = \"triangle\", width = 40.0, length = 30.0",
            ),
            [40.0, 30.0],
        ),
        (
            p("plastic", "shape = \"arrow\", width = 30.0, length = 50.0"),
            [30.0, 50.0],
        ),
        (
            p(
                "plastic",
                "shape = \"polygon\", outline = [[0.0, 0.0], [40.0, 0.0], [40.0, 10.0], [10.0, 10.0], [10.0, 30.0], [0.0, 30.0]]",
            ),
            [40.0, 30.0],
        ),
        (
            p(
                "plastic",
                "shape = \"polygon\", outline = [[0.0, 30.0], [10.0, 30.0], [10.0, 10.0], [40.0, 10.0], [40.0, 0.0], [0.0, 0.0]]",
            ),
            [40.0, 30.0],
        ),
        (
            p(
                "decoration",
                "shape = \"star\", star_points = 6, size = 40.0",
            ),
            [40.0 * 0.866_025_4, 40.0],
        ),
        (
            p(
                "decoration",
                "shape = \"dome\", diameter = 30.0, height = 12.0",
            ),
            [30.0, 30.0],
        ),
        (format!("kind = \"decoration\"\n{at}"), [50.0, 30.0]),
    ];
    for (toml, [w, l]) in cases {
        let n = plastic_visual(&plastic(&toml)).unwrap_or_else(|e| panic!("{toml}: {e}"));
        finite_and_indexed(&n);
        let (lo, hi) = bounds(&n);
        assert!(
            (hi.x - lo.x - w * 1.0e-3).abs() < 2.0e-5,
            "{toml}: x {}",
            hi.x - lo.x
        );
        assert!(
            (hi.y - lo.y - l * 1.0e-3).abs() < 2.0e-5,
            "{toml}: y {}",
            hi.y - lo.y
        );
        assert!((lo.z - 0.03).abs() < 1.0e-6, "{toml}: bottom {}", lo.z);
        assert!(n.mesh.positions.len() <= MAX_PART_VERTICES);
    }
    let deco = plastic_visual(&plastic(&format!("kind = \"decoration\"\n{at}"))).unwrap();
    assert_eq!(deco.mesh.material, "plastic_white");
}

/// R11: hostile plastic values are errors naming the part and field.
#[test]
fn hostile_plastics_are_errors_naming_the_part() {
    let ok = plastic("kind = \"plastic\"\nposition = [200.0, 500.0, 40.0]\n");
    let poly = |p: &mut ResolvedPart, o: Vec<[f32; 2]>| {
        p.fields.shape = Some(Shape::Polygon);
        p.fields.outline = Some(o);
    };
    type Edit = Box<dyn Fn(&mut ResolvedPart)>;
    let cases: Vec<(&str, Edit)> = vec![
        ("width", Box::new(|p| p.fields.width = Some(f32::NAN))),
        ("length", Box::new(|p| p.fields.length = Some(-1.0))),
        ("thickness", Box::new(|p| p.fields.thickness = Some(1.0e9))),
        (
            "position",
            Box::new(|p| p.placement.position[1] = f32::INFINITY),
        ),
        (
            "position",
            Box::new(|p| p.placement.rotation_deg[0] = f32::NAN),
        ),
        (
            "outline",
            Box::new(move |p| poly(p, vec![[0.0, 0.0]; 1025])),
        ),
        (
            "outline",
            Box::new(move |p| poly(p, vec![[0.0, 0.0], [1.0, 0.0]])),
        ),
        (
            "outline",
            Box::new(move |p| poly(p, vec![[0.0, 0.0], [1.0, 1.0], [1.0, 0.0], [0.0, 1.0]])),
        ),
        (
            "outline",
            Box::new(move |p| poly(p, vec![[0.0, 0.0], [1.0, 0.0], [2.0, 0.0]])),
        ),
        (
            "outline",
            Box::new(move |p| poly(p, vec![[0.0, 0.0], [f32::NAN, 0.0], [2.0, 1.0]])),
        ),
        (
            "star_points",
            Box::new(|p| {
                p.fields.shape = Some(Shape::Star);
                p.fields.star_points = Some(70);
            }),
        ),
    ];
    for (field, edit) in cases {
        let mut p = ok.clone();
        edit(&mut p);
        match plastic_visual(&p) {
            Err(PartsError::InvalidPart { id, field: got, .. }) => {
                assert_eq!(id, "pl");
                assert_eq!(got, field);
            }
            other => panic!("{field}: {other:?}"),
        }
    }
}

// ------------------------------------------------------------------ lamps

fn lamp(id: &str, kind: LampKind, position: Option<[f32; 3]>) -> LampDef {
    LampDef {
        id: id.into(),
        number: 70,
        kind,
        color: None,
        response: Default::default(),
        position,
        radius: None,
    }
}

fn lamp_scene() -> KitScene {
    let mut s = empty_scene();
    s.posts = vec![PostFootprint {
        name: "posts[1]".into(),
        centre: [0.4, 0.4],
        radius: 0.0125,
        top: 0.028,
    }];
    s
}

/// REQ-VIS-004 / REQ-VIS-006: a GI bulb on a post is drawn whole (10 ×
/// 20 mm by default, `lamp_lens`), on open playfield only as a flush lens;
/// a flasher dome off the playfield whole (38 × 30 mm); a lamp without a
/// position is skipped.
#[test]
fn req_vis_004_gi_bulbs_and_flasher_domes() {
    let lib = PartLibrary::builtin().unwrap();
    let gi = lib.resolve_style("gi_bulb").unwrap().fields;
    let fl = lib.resolve_style("flasher_dome").unwrap().fields;
    let s = lamp_scene();
    let draw = |d: LampDef, st: &StyleFields| lamp_visual(&d, None, st, &s);
    let on_post = draw(lamp("gi_a", LampKind::Gi, Some([400.0, 400.0, 30.0])), &gi)
        .unwrap()
        .unwrap();
    assert_eq!(on_post.name, "visual:lamp:gi_a");
    assert_eq!(on_post.owner, "lamp:gi_a");
    assert_eq!(
        (on_post.layer, on_post.mesh.material.as_str()),
        (0, "lamp_lens")
    );
    finite_and_indexed(&on_post);
    let (lo, hi) = bounds(&on_post);
    assert!(
        (lo.z - 0.03).abs() < 1.0e-6 && (hi.z - 0.05).abs() < 1.0e-6,
        "{lo} {hi}"
    );
    assert!((hi.x - lo.x - 0.01).abs() < 1.0e-5);
    let open = draw(lamp("gi_b", LampKind::Gi, Some([257.0, 600.0, 15.0])), &gi)
        .unwrap()
        .unwrap();
    let (lo, hi) = bounds(&open);
    assert!(
        lo.z >= 0.0 && hi.z <= f64::from(crate::parts::FLUSH_MM) * 1.0e-3,
        "{lo} {hi}"
    );
    assert!((hi.x - lo.x - 0.01).abs() < 1.0e-5);
    let dome = draw(
        lamp("fl", LampKind::Flasher, Some([600.0, 500.0, 0.0])),
        &fl,
    )
    .unwrap()
    .unwrap();
    let (lo, hi) = bounds(&dome);
    assert!((hi.z - lo.z - 0.03).abs() < 1.0e-6 && (hi.x - lo.x - 0.038).abs() < 1.0e-4);
    // Below the playfield: whole.
    let under = draw(lamp("gu", LampKind::Gi, Some([257.0, 600.0, -40.0])), &gi)
        .unwrap()
        .unwrap();
    assert!((bounds(&under).1.z + 0.02).abs() < 1.0e-6);
    assert!(draw(lamp("np", LampKind::Gi, None), &gi).unwrap().is_none());
    let bad = draw(lamp("nan", LampKind::Gi, Some([f32::NAN, 0.0, 0.0])), &gi);
    assert!(matches!(bad, Err(PartsError::InvalidPart { id, .. }) if id == "lamp:nan"));
    // An insert lamp without a bound part has no kit-III node.
    let ins = lamp("in", LampKind::Insert, Some([257.0, 600.0, 0.0]));
    assert!(lamp_visual(&ins, None, &gi, &s).unwrap().is_none());
}

/// REQ-VIS-004: lamps through the table: bound parts style the bulb, dome
/// and insert lens (sizes, `lift`, custom materials); an insert without a
/// bound part, a lamp without a position and the backbox's lamps get no
/// node; nodes follow `[[lamps]]` order.
#[test]
fn req_vis_004_table_lamps_and_insert_lenses() {
    let t = base(
        r#"
[[lamps]]
id = "gi_1"
number = 60
kind = "gi"
position = [400.0, 400.0, 30.0]

[[lamps]]
id = "fl_1"
number = 61
kind = "flasher"
position = [600.0, 300.0, 0.0]

[[lamps]]
id = "ins_1"
number = 62
kind = "insert"
position = [150.0, 650.0, 0.0]

[[lamps]]
id = "ins_2"
number = 63
kind = "insert"
position = [150.0, 700.0, 0.0]

[[lamps]]
id = "tablegen:backbox.gi"
number = 64
kind = "gi"
position = [100.0, 100.0, 0.0]

[[parts]]
id = "gi_style"
kind = "gi_bulb"
bind = "lamps:gi_1"
material = "plastic_uv"
overrides = { diameter = 12.0, height = 25.0 }

[[parts]]
id = "fl_style"
kind = "flasher_dome"
bind = "fl_1"
overrides = { diameter = 50.0, height = 20.0 }

[[parts]]
id = "ins_style"
kind = "insert"
bind = "lamps:ins_1"
overrides = { shape = "rectangle", size = 20.0, lift = 0.3 }
"#,
    );
    let l = layout("");
    let parts = t.all_parts(&l).unwrap();
    let g = generate(&l, &t).unwrap();
    let scene = scene_of(&g);
    let names: Vec<&str> = scene
        .meshes
        .iter()
        .map(|m| m.name.as_str())
        .filter(|n| n.starts_with("visual:lamp:"))
        .collect();
    assert_eq!(
        names,
        ["visual:lamp:gi_1", "visual:lamp:fl_1", "visual:lamp:ins_1"]
    );
    // The GI bulb stands on posts[1] (400, 400, r 12.5): whole.
    let gi_node = scene
        .meshes
        .iter()
        .find(|m| m.name == "visual:lamp:gi_1")
        .unwrap();
    let (lo, hi) = mesh_bounds(gi_node);
    assert!((hi.z - lo.z - 0.025).abs() < 1.0e-6, "{lo} {hi}");
    let out = table_kit3_visuals(&t, None, &parts, &[]).unwrap();
    let by = |n: &str| out.iter().find(|x| x.name == n).unwrap();
    let gi = by("visual:lamp:gi_1");
    assert_eq!(gi.mesh.material, "plastic_uv");
    let (lo, hi) = bounds(gi);
    // No floor collider: off the playfield, whole.
    assert!((hi.x - lo.x - 0.012).abs() < 1.0e-5 && (hi.z - lo.z - 0.025).abs() < 1.0e-6);
    let fl = by("visual:lamp:fl_1");
    let (lo, hi) = bounds(fl);
    assert!((hi.z - lo.z - 0.02).abs() < 1.0e-6 && (hi.x - lo.x - 0.05).abs() < 1.0e-4);
    let ins = by("visual:lamp:ins_1");
    assert_eq!(ins.mesh.material, "insert_lens");
    let (lo, hi) = bounds(ins);
    assert!((lo.z - 0.3e-3).abs() < 1.0e-7 && (hi.z - 0.3e-3).abs() < 1.0e-7);
    assert!((hi.x - lo.x - 0.02).abs() < 1.0e-6 && (hi.y - lo.y - 0.02).abs() < 1.0e-6);
    // Insert shapes and sizes.
    let ins_def = t.lamps.iter().find(|l| l.id == "ins_1").unwrap();
    let mut p = parts
        .iter()
        .find(|p| p.name == "ins_style")
        .unwrap()
        .clone();
    for (shape, w, h) in [
        (Shape::Round, 20.0, 20.0),
        (Shape::Triangle, 20.0, 20.0 * 0.866_025_4),
        (Shape::Arrow, 12.0, 20.0),
        (Shape::Capsule, 20.0, 10.0),
    ] {
        p.fields.shape = Some(shape);
        let n = lamp_visual(ins_def, Some(&p), &p.fields.clone(), &empty_scene())
            .unwrap()
            .unwrap();
        let (lo, hi) = bounds(&n);
        assert!((hi.x - lo.x - w * 1.0e-3).abs() < 1.0e-5, "{shape:?}");
        assert!((hi.y - lo.y - h * 1.0e-3).abs() < 1.0e-5, "{shape:?}");
    }
    p.fields.lift = Some(f32::NAN);
    assert!(lamp_visual(ins_def, Some(&p), &p.fields.clone(), &empty_scene()).is_err());
    p.fields.lift = Some(0.1);
    p.placement.rotation_deg[2] = f32::NAN;
    assert!(lamp_visual(ins_def, Some(&p), &p.fields.clone(), &empty_scene()).is_err());
}

// ------------------------------------------------------------------ apron

/// REQ-VIS-001 / REQ-VIS-006: the apron and the trough cover are drawn
/// only in front of a front edge closed by walls, clear of the floor; the
/// cover spans the trough switches; an open front, a collider in front of
/// the edge or a front wall lower than a ball draws neither.
#[test]
fn req_vis_006_apron_and_trough_cover_stay_off_the_playfield() {
    let troughs = r#"
[[switches]]
id = "trough_a"
number = 90
kind = "trough"
position = [200.0, 20.0, 0.0]
radius = 20.0

[[switches]]
id = "trough_b"
number = 91
kind = "trough"
position = [300.0, 20.0, 0.0]
"#;
    let g = generate(&layout(FRONT_WALL), &base(troughs)).unwrap();
    let scene = scene_of(&g);
    let get = |n: &str| scene.meshes.iter().find(|m| m.name == n).cloned();
    let apron = get("visual:apron").expect("apron");
    let cover = get("visual:trough_cover").expect("trough cover");
    assert_eq!(scene.meshes[scene.meshes.len() - 2].name, "visual:apron");
    assert_eq!(
        scene.meshes[scene.meshes.len() - 1].name,
        "visual:trough_cover"
    );
    let (lo, hi) = mesh_bounds(&apron);
    let gap = f64::from(APRON_GAP_MM) * 1.0e-3;
    assert!(
        (hi.y + gap).abs() < 1.0e-6 && (lo.y + gap + 0.04).abs() < 1.0e-6,
        "{lo} {hi}"
    );
    assert!(lo.x.abs() < 1.0e-6 && (hi.x - 0.514).abs() < 1.0e-6);
    assert!(lo.z.abs() < 1.0e-6 && (hi.z - 0.025).abs() < 1.0e-6);
    let (lo, hi) = mesh_bounds(&cover);
    assert!(
        (lo.x - 0.18).abs() < 1.0e-6 && (hi.x - 0.3135).abs() < 1.0e-6,
        "{lo} {hi}"
    );
    assert!(hi.y < 0.0 && (lo.z - 0.025).abs() < 1.0e-6);
    assert!(!apron.extras.collider && apron.extras.collision_layer == Some(0));
    // The fixture's border is open on the apron side: no apron.
    let s = scene_of(&generate(&layout(""), &base(troughs)).unwrap());
    assert!(
        !s.meshes
            .iter()
            .any(|m| m.name == "visual:apron" || m.name == "visual:trough_cover")
    );
    // A post reaching in front of the edge: a ball could be there.
    let front_post = format!("{FRONT_WALL}\n[[posts]]\nposition = [100.0, -2.0]\nradius = 5.0\n");
    let s = scene_of(&generate(&layout(&front_post), &base(troughs)).unwrap());
    assert!(!s.meshes.iter().any(|m| m.name == "visual:apron"));
    // A front wall lower than a ball does not close the edge.
    let mut short = layout(FRONT_WALL);
    short.playfield.wall_height = 20.0;
    let mut t = base("");
    t.parts.clear();
    let s = scene_of(&generate(&short, &t).unwrap());
    assert!(!s.meshes.iter().any(|m| m.name == "visual:apron"));
    let no_floor = KitScene {
        floor: None,
        ..empty_scene()
    };
    assert!(apron_visuals(&t, &no_floor).is_empty());
    assert!(no_floor.off_floor([0.0, 0.0], 1.0));
}

// ------------------------------------------------------------------ table and validator

/// The contract order: wireforms, lamps, parts, apron, trough cover after
/// every pre-existing node and material (unchanged, `table.toml` too);
/// `tablegen:` splines and backbox parts skipped; errors name the element;
/// generation is byte-identical across runs.
#[test]
fn req_vis_001_table_order_and_errors() {
    let t = base(
        r#"
[[splines]]
id = "w1"
kind = "wireform"
layer = 2
gauge = 13.0
points = [[100.0, 600.0, 60.0], [150.0, 700.0, 70.0]]

[[splines]]
id = "tablegen:w"
kind = "wireform"
layer = 2
gauge = 13.0
points = [[100.0, 600.0, 60.0], [150.0, 700.0, 70.0]]

[[lamps]]
id = "g1"
number = 60
kind = "gi"
position = [10.0, 10.0, 0.0]

[[parts]]
id = "pl1"
kind = "plastic"
position = [200.0, 400.0, 40.0]

[[switches]]
id = "tr"
number = 92
kind = "trough"
position = [250.0, 20.0, 0.0]
"#,
    );
    let l = layout(FRONT_WALL);
    let g = generate(&l, &t).unwrap();
    let scene = scene_of(&g);
    let names: Vec<&str> = scene.meshes.iter().map(|m| m.name.as_str()).collect();
    let at = |n: &str| {
        names
            .iter()
            .position(|x| *x == n)
            .unwrap_or_else(|| panic!("{n}"))
    };
    let order = [
        at("visual:w1"),
        at("visual:lamp:g1"),
        at("visual:part:pl1"),
        at("visual:apron"),
        at("visual:trough_cover"),
    ];
    assert!(order.windows(2).all(|w| w[1] == w[0] + 1), "{order:?}");
    assert_eq!(order[4], names.len() - 1);
    assert!(order[0] > at("mech:bumper_1.ring"));
    assert!(
        !names
            .iter()
            .any(|n| n.contains("tablegen:w") || n.contains("backbox"))
    );
    // Every pre-existing node and material keeps its index and bytes.
    let colliders_only = generate_colliders_only(&l, &t).unwrap();
    let before = scene_of(&colliders_only);
    assert!(before.meshes.len() < scene.meshes.len());
    assert_eq!(g.table_toml, colliders_only.table_toml);
    let mut no_kit3 = t.clone();
    no_kit3.splines.retain(|s| s.id != "w1");
    no_kit3.lamps.retain(|x| x.id != "g1");
    no_kit3.parts.retain(|p| p.id != "pl1");
    no_kit3.switches.retain(|s| s.id != "tr");
    let main = scene_of(&generate(&l, &no_kit3).unwrap());
    let kept = order[0];
    assert_eq!(kept, main.meshes.len() - 1, "the apron aside");
    assert_eq!(&scene.meshes[..kept], &main.meshes[..kept]);
    // Errors name the table element.
    let mut bad = t.clone();
    let k = bad.splines.iter().position(|s| s.id == "w1").unwrap();
    bad.splines[k].gauge = Some(f32::NAN);
    let e = generate(&l, &bad).unwrap_err();
    assert_eq!(e.element, format!("splines[{k}]"), "{e}");
    let mut bad = t.clone();
    let k = bad.lamps.iter().position(|x| x.id == "g1").unwrap();
    bad.lamps[k].position = Some([0.0, f32::NAN, 0.0]);
    let parts = bad.all_parts(&l).unwrap();
    let e = table_kit3_visuals(&bad, None, &parts, &[]).unwrap_err();
    assert_eq!(e.element, format!("lamps[{k}]"));
    let mut bad = t.clone();
    let k = bad.parts.iter().position(|x| x.id == "pl1").unwrap();
    bad.parts[k].overrides = Some(StyleFields {
        width: Some(900.0),
        ..StyleFields::default()
    });
    let parts = bad.all_parts(&l).unwrap();
    let e = table_kit3_visuals(&bad, None, &parts, &[]).unwrap_err();
    assert_eq!(e.element, format!("parts[{k}]"));
    // Determinism.
    assert_eq!(generate(&l, &t).unwrap().glb, g.glb);
}

fn kit3_bundle(tag: &str) -> (GeneratedTable, Loaded) {
    let t = base(
        r#"
[[splines]]
id = "w1"
kind = "wireform"
layer = 2
gauge = 13.0
points = [[120.0, 250.0, 60.0], [120.0, 300.0, 70.0], [125.0, 380.0, 75.0]]

[[lamps]]
id = "g1"
number = 60
kind = "gi"
position = [400.0, 400.0, 30.0]

[[parts]]
id = "pl1"
kind = "plastic"
position = [200.0, 450.0, 40.0]

[[switches]]
id = "tr"
number = 92
kind = "trough"
position = [250.0, 20.0, 0.0]
"#,
    );
    let g = generate(&layout(FRONT_WALL), &t).unwrap();
    let l = load_generated(&g, tag);
    (g, l)
}

fn findings(r: &VisualReport) -> Vec<(VisualRule, String)> {
    r.errors.iter().map(|e| (e.rule, e.part.clone())).collect()
}

/// REQ-VIS-001 validator: the generated kit-III nodes are clean; a
/// wireform without its node is an UndrawnCollider naming the spline
/// (`table.toml`, `splines[i]`); tubes moved 1 mm off the rails, a support
/// moved, a plastic raised, a lamp moved, the apron or the trough cover
/// moved, a kit-III node marked a collider or put on another layer, a
/// tube without vertices, with one rail or fatter than its style are
/// ColliderVisualMismatch naming the owner.
#[test]
fn req_vis_001_validator_kit3_rules() {
    let (_, l) = kit3_bundle("k3val");
    let names: Vec<&str> = l.scene.meshes.iter().map(|m| m.name.as_str()).collect();
    assert!(names.contains(&"visual:w1#support0"), "{names:?}");
    let clean = validate_visuals(&l.table, &l.scene);
    assert!(clean.is_ok(), "{:#?}", clean.errors);
    let idx = |s: &GltfScene, n: &str| s.meshes.iter().position(|m| m.name == n).unwrap();
    // Renamed in place: undrawn.
    let mut s = l.scene.clone();
    let k = idx(&s, "visual:w1");
    s.meshes[k].name = "visual:w1_renamed".into();
    let r = validate_visuals(&l.table, &s);
    let i = l
        .table
        .manifest
        .splines
        .iter()
        .position(|x| x.id == "w1")
        .unwrap();
    assert_eq!(
        findings(&r),
        [(VisualRule::UndrawnCollider, "w1".to_owned())]
    );
    assert_eq!(
        (r.errors[0].file.as_str(), r.errors[0].path.clone()),
        ("table.toml", format!("splines[{i}]"))
    );
    let shifted = |name: &str, d: [f32; 3]| {
        let mut s = l.scene.clone();
        let k = idx(&s, name);
        for p in &mut s.meshes[k].positions {
            for a in 0..3 {
                p[a] += d[a];
            }
        }
        validate_visuals(&l.table, &s)
    };
    for (name, d, owner) in [
        ("visual:w1", [0.001, 0.0, 0.0], "w1"),
        ("visual:w1", [0.0, 0.0, 0.001], "w1"),
        ("visual:w1#support0", [0.001, 0.0, 0.0], "w1"),
        ("visual:part:pl1", [0.0, 0.0, 0.001], "part:pl1"),
        ("visual:lamp:g1", [0.001, 0.0, 0.0], "lamp:g1"),
        ("visual:apron", [0.0, 0.002, 0.0], "apron"),
        ("visual:trough_cover", [0.0, 0.0, 0.001], "trough_cover"),
    ] {
        let r = shifted(name, d);
        assert_eq!(
            findings(&r),
            [(VisualRule::ColliderVisualMismatch, owner.to_owned())],
            "{name} {d:?}"
        );
    }
    // Within the tolerance: clean.
    assert!(shifted("visual:w1", [0.0003, 0.0, 0.0]).is_ok());
    // A plastic raised by 2 µm: its bottom is off its declared height.
    let r = shifted("visual:part:pl1", [0.0, 0.0, 2.0e-6]);
    assert_eq!(
        findings(&r),
        [(VisualRule::ColliderVisualMismatch, "part:pl1".to_owned())]
    );
    assert!(
        r.errors[0].message.contains("bottom"),
        "{}",
        r.errors[0].message
    );
    // Extras.
    let mut s = l.scene.clone();
    let k = idx(&s, "visual:lamp:g1");
    s.meshes[k].extras.collider = true;
    let direct = VisualReport {
        errors: check(&l.table, &s, "playfield.glb"),
        warnings: Vec::new(),
    };
    assert_eq!(
        findings(&direct),
        [(VisualRule::ColliderVisualMismatch, "lamp:g1".to_owned())]
    );
    let mut s = l.scene.clone();
    let k = idx(&s, "visual:w1");
    s.meshes[k].extras.collision_layer = Some(0);
    assert_eq!(
        findings(&validate_visuals(&l.table, &s)),
        [(VisualRule::ColliderVisualMismatch, "w1".to_owned())]
    );
    // A tube node with no vertex, or with one rail only.
    let mut s = l.scene.clone();
    let k = idx(&s, "visual:w1");
    s.meshes[k].positions.clear();
    s.meshes[k].indices.clear();
    s.meshes[k].normals.clear();
    assert_eq!(
        findings(&validate_visuals(&l.table, &s)),
        [(VisualRule::ColliderVisualMismatch, "w1".to_owned())]
    );
    let mut s = l.scene.clone();
    let k = idx(&s, "visual:w1");
    let half = s.meshes[k].positions.len() / 2;
    s.meshes[k].positions.truncate(half);
    s.meshes[k].normals.truncate(half);
    s.meshes[k].indices.retain(|&i| (i as usize) < half);
    let tri = s.meshes[k].indices.len() / 3 * 3;
    s.meshes[k].indices.truncate(tri);
    assert_eq!(
        findings(&validate_visuals(&l.table, &s)),
        [(VisualRule::ColliderVisualMismatch, "w1".to_owned())]
    );
    // A fatter tube than the style's.
    let mut s = l.scene.clone();
    let def = l.table.manifest.splines[i].clone();
    let fat = wireform_visual(
        &def,
        Some(&wire_part(StyleFields {
            tube_radius: Some(3.0),
            ..StyleFields::default()
        })),
        None,
        &empty_scene(),
    )
    .unwrap();
    let k = idx(&s, "visual:w1");
    s.meshes[k].positions = fat[0].mesh.positions.clone();
    s.meshes[k].normals = fat[0].mesh.normals.clone();
    s.meshes[k].indices = fat[0].mesh.indices.clone();
    let r = validate_visuals(&l.table, &s);
    assert_eq!(
        findings(&r),
        [(VisualRule::ColliderVisualMismatch, "w1".to_owned())]
    );
    assert!(
        r.errors[0].message.contains("tube radius"),
        "{}",
        r.errors[0].message
    );
}

/// REQ-VIS-001 / REQ-VIS-006 on the shipped tables: no UndrawnCollider and
/// no ColliderVisualMismatch; the DrawnPassThrough findings are exactly
/// those of the scene without the kit-III nodes (the new nodes add none);
/// every kit-III node comes after the pre-existing ones; `table.toml` is
/// unchanged; the apron and trough cover lie in front of the floor.
#[test]
fn req_vis_001_shipped_tables_validate_with_kit3() {
    let tables = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables");
    for name in ["greybox", "apex_circuit", "sky_deck", "feature_lab"] {
        let dir = tables.join(name);
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
        let layout = LayoutManifest::from_toml_str(&read("layout.toml")).unwrap();
        let mut base = TableManifest::from_toml_str(&read("table.toml")).unwrap();
        base.sounds.clear();
        let g = generate(&layout, &base).unwrap();
        let before = generate_colliders_only(&layout, &base).unwrap();
        assert_eq!(g.table_toml, before.table_toml, "{name}");
        let d = scratch(name);
        copy_dir(&dir, &d.0);
        copy_dir(&apex_dir().join("backglass"), &d.0.join("backglass"));
        std::fs::copy(
            apex_dir().join("backglass.toml"),
            d.0.join("backglass.toml"),
        )
        .unwrap();
        let l = load_in(d, &g);
        let r = validate_visuals(&l.table, &l.scene);
        let bad: Vec<_> = r
            .errors
            .iter()
            .filter(|e| e.rule != VisualRule::DrawnPassThrough)
            .collect();
        assert!(bad.is_empty(), "{name}: {bad:#?}");
        let wires: Vec<String> = l
            .table
            .manifest
            .splines
            .iter()
            .filter(|s| s.kind == SplineKind::Wireform && !s.id.starts_with("tablegen:"))
            .map(|s| format!("visual:{}", s.id))
            .collect();
        let is_kit3 = |n: &str| {
            wires
                .iter()
                .any(|w| n == w || n.starts_with(&format!("{w}#")))
                || n.starts_with("visual:lamp:")
                || n.starts_with("visual:part:")
                || n == "visual:apron"
                || n == "visual:trough_cover"
        };
        let first = l
            .scene
            .meshes
            .iter()
            .position(|m| is_kit3(&m.name))
            .unwrap();
        assert!(
            l.scene.meshes[first..].iter().all(|m| is_kit3(&m.name)),
            "{name}"
        );
        let mut stripped = l.scene.clone();
        stripped.meshes.truncate(first);
        let pass = |r: &VisualReport| -> Vec<String> {
            r.errors
                .iter()
                .filter(|e| e.rule == VisualRule::DrawnPassThrough)
                .map(ToString::to_string)
                .collect()
        };
        let without = validate_visuals(&l.table, &stripped);
        assert_eq!(
            pass(&r),
            pass(&without),
            "{name}: DrawnPassThrough unchanged"
        );
        assert!(
            l.scene.meshes.iter().any(|m| m.name == "visual:apron"),
            "{name}"
        );
        for m in l
            .scene
            .meshes
            .iter()
            .filter(|m| m.name == "visual:apron" || m.name == "visual:trough_cover")
        {
            assert!(m.positions.iter().all(|p| p[1] < 0.0), "{name}: {}", m.name);
        }
        for w in &wires {
            assert!(l.scene.meshes.iter().any(|m| &m.name == w), "{name}: {w}");
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 24, ..ProptestConfig::default() })]

    /// REQ-VIS-001 (property): random wireforms of 2 to 30 points, rolled
    /// or not, with any tube style: deterministic, finite, indices in
    /// range, under the vertex budget, named by the contract, rings and
    /// chords on the rails within 0.5 mm, vertices within the radius +
    /// 0.5 mm.
    #[test]
    fn req_vis_001_random_wireforms_follow_the_rails(
        n in 2usize..=30,
        turns in proptest::collection::vec(-0.6f32..0.6, 30),
        steps in proptest::collection::vec(25.0f32..80.0, 30),
        rises in proptest::collection::vec(-8.0f32..8.0, 30),
        rolls in proptest::collection::vec(-40.0f32..40.0, 30),
        rolled in any::<bool>(),
        gauge in 8.0f32..40.0,
        sides in prop::sample::select(vec![3u32, 8, 16, 64]),
        radius in 0.5f32..4.0,
    ) {
        let mut p = [250.0f32, 300.0, 60.0];
        let mut a = 1.2f32;
        let mut points = Vec::new();
        for i in 0..n {
            points.push(p);
            a += turns[i];
            p = [p[0] + steps[i] * libm::cosf(a), p[1] + steps[i] * libm::sinf(a), p[2] + rises[i]];
        }
        let roll = rolled.then(|| rolls[..n].to_vec());
        let def = wire("rnd", points, gauge, roll);
        let part = wire_part(StyleFields {
            tube_radius: Some(radius),
            tube_sides: Some(sides),
            ..StyleFields::default()
        });
        let out = wireform_visual(&def, Some(&part), None, &empty_scene()).unwrap();
        prop_assert_eq!(&wireform_visual(&def, Some(&part), None, &empty_scene()).unwrap(), &out);
        prop_assert_eq!(out[0].name.as_str(), "visual:rnd");
        prop_assert!(out.iter().map(|n| n.mesh.positions.len()).sum::<usize>() <= MAX_PART_VERTICES);
        for node in &out {
            finite_and_indexed(node);
        }
        // Chords are within the tolerance unless the ring count was capped.
        let wf = wire_model(&def).unwrap();
        let cap = (MAX_PART_VERTICES - MAX_SUPPORTS * 48) / (2 * sides as usize);
        let uncapped = rail_params(&wf, 4.5e-4, cap).is_some();
        check_tubes(&def, &out[0], sides as usize, f64::from(radius) * 1.0e-3, uncapped);
    }

    /// REQ-VIS-004 (property): random plastic placements: bottom at the
    /// declared z when unrotated about x and y, finite, deterministic,
    /// under the budget.
    #[test]
    fn req_vis_004_random_plastics(
        x in -500.0f32..1000.0, y in -500.0f32..1500.0, z in -50.0f32..200.0,
        rz in -360.0f32..360.0,
        w in 0.5f32..400.0, l in 0.5f32..400.0, t in 0.1f32..20.0,
        shape in prop::sample::select(vec![
            Shape::Rectangle, Shape::Round, Shape::Capsule, Shape::Triangle, Shape::Arrow,
        ]),
    ) {
        let part = ResolvedPart {
            name: "rp".into(),
            kind: PartKind::Plastic,
            style: "plastic".into(),
            bind: None,
            fields: StyleFields {
                shape: Some(shape),
                width: Some(w),
                length: Some(l),
                thickness: Some(t),
                ..StyleFields::default()
            },
            material: None,
            trim_material: None,
            placement: Placement { position: [x, y, z], rotation_deg: [0.0, 0.0, rz] },
        };
        let n = plastic_visual(&part).unwrap();
        prop_assert_eq!(&plastic_visual(&part).unwrap(), &n);
        finite_and_indexed(&n);
        let (lo, hi) = bounds(&n);
        prop_assert!((lo.z - f64::from(z) * 1.0e-3).abs() <= 1.0e-6);
        prop_assert!((hi.z - lo.z - f64::from(t) * 1.0e-3).abs() <= 1.0e-6);
        prop_assert!(n.mesh.positions.len() <= MAX_PART_VERTICES);
    }

    /// R11 (property): hostile wireform, lamp and plastic values never
    /// panic: an error naming the part, or a bounded, finite drawing.
    #[test]
    fn hostile_kit3_values_never_panic(
        vals in proptest::collection::vec(prop::sample::select(vec![
            f32::NAN, f32::INFINITY, -f32::INFINITY, -1.0, 0.0, 1.0e-30, 1.0e9, 0.3, 13.0,
            499.0, 501.0, 5000.0,
        ]), 12),
        n in 0usize..40,
        sides in 0u32..80,
    ) {
        let points: Vec<[f32; 3]> = (0..n)
            .map(|i| [vals[i % 12], vals[(i + 1) % 12] + i as f32, vals[(i + 2) % 12]])
            .collect();
        let def = wire("h", points, vals[3], Some(vec![vals[4]; n]));
        let fields = StyleFields {
            tube_radius: Some(vals[5]),
            tube_sides: Some(sides),
            width: Some(vals[6]),
            length: Some(vals[7]),
            thickness: Some(vals[8]),
            diameter: Some(vals[9]),
            height: Some(vals[10]),
            size: Some(vals[11]),
            lift: Some(vals[0]),
            ..StyleFields::default()
        };
        let mut part = wire_part(fields);
        part.placement = Placement {
            position: [vals[0], vals[1], vals[2]],
            rotation_deg: [vals[3], 0.0, vals[4]],
        };
        if let Ok(out) = wireform_visual(&def, Some(&part), Some(&part), &empty_scene()) {
            prop_assert!(out.iter().map(|n| n.mesh.positions.len()).sum::<usize>() <= MAX_PART_VERTICES);
            for node in &out {
                finite_and_indexed(node);
            }
        }
        let mut pl = part.clone();
        pl.kind = PartKind::Plastic;
        for shape in [Shape::Rectangle, Shape::Round, Shape::Polygon, Shape::Star, Shape::Dome] {
            pl.fields.shape = Some(shape);
            pl.fields.outline = Some((0..n).map(|i| [vals[i % 12], vals[(i + 5) % 12]]).collect());
            if let Ok(node) = plastic_visual(&pl) {
                finite_and_indexed(&node);
                prop_assert!(node.mesh.positions.len() <= MAX_PART_VERTICES);
            }
        }
        for kind in [LampKind::Gi, LampKind::Flasher, LampKind::Insert] {
            let d = lamp("hl", kind, Some([vals[0], vals[1], vals[2]]));
            if let Ok(Some(node)) = lamp_visual(&d, Some(&part), &part.fields, &lamp_scene()) {
                finite_and_indexed(&node);
            }
        }
    }
}

fn mesh_data(n: &MechNode) -> MeshData {
    MeshData {
        name: n.name.clone(),
        positions: n.mesh.positions.clone(),
        normals: n.mesh.normals.clone(),
        uvs: Vec::new(),
        indices: n.mesh.indices.clone(),
        material: None,
        transform: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
        extras: pin_assets::NodeExtras {
            collision_layer: Some(n.layer),
            collider: false,
            ..pin_assets::NodeExtras::default()
        },
    }
}

/// REQ-VIS-001 validator, plastic ramps: the floor, walls and flap drawn
/// with the layout's ramp binding validate clean; a floor 1 mm off the
/// plane of the rails, a wall moved into the floor, a wall pushed below
/// the floor and a flap moved off the start are ColliderVisualMismatch
/// naming the spline.
#[test]
fn req_vis_001_validator_plastic_ramp_details() {
    let t = base(RAMP_TABLE);
    let l = layout(RAMP_LAYOUT);
    let g = generate(&l, &t).unwrap();
    let loaded = load_generated(&g, "k3ramp");
    let parts = t.all_parts(&l).unwrap();
    let nodes = table_kit3_visuals(&t, Some(&l), &parts, &[]).unwrap();
    let mut scene = loaded.scene.clone();
    for n in nodes.iter().filter(|n| n.name.contains('#')) {
        scene.meshes.push(mesh_data(n));
    }
    let r = validate_visuals(&loaded.table, &scene);
    assert!(r.is_ok(), "{:#?}", r.errors);
    let idx = |s: &GltfScene, n: &str| s.meshes.iter().position(|m| m.name == n).unwrap();
    let def = t.splines.iter().find(|s| s.id == "wire_p").unwrap();
    let wf = wire_model(def).unwrap();
    let f0 = wf.frame_at(0.0);
    let (n0, b0, t0) = (
        f0.normal.to_array(),
        f0.binormal.to_array(),
        f0.tangent.to_array(),
    );
    let moved = |name: &str, d: [f32; 3], scale: f32| {
        let mut s = scene.clone();
        let k = idx(&s, name);
        for p in &mut s.meshes[k].positions {
            for a in 0..3 {
                p[a] += d[a] * scale;
            }
        }
        findings(&validate_visuals(&loaded.table, &s))
    };
    let want = [(VisualRule::ColliderVisualMismatch, "wire_p".to_owned())];
    assert_eq!(moved("visual:wire_p#floor", n0, 1.0e-3), want);
    assert_eq!(moved("visual:wire_p#wall_left", b0, 5.0e-3), want);
    assert_eq!(moved("visual:wire_p#wall_right", n0, -1.0e-3), want);
    assert_eq!(moved("visual:wire_p#flap", t0, 5.0e-3), want);
    assert_eq!(moved("visual:wire_p#flap", b0, 5.0e-3), want);
    assert!(moved("visual:wire_p#floor", n0, 0.2e-3).is_empty());
}

/// The wireform of issue #382's minimal failing input of
/// `req_vis_001_random_wireforms_follow_the_rails` (built exactly as the
/// property builds it), with its tube style.
fn issue_382_wire() -> (SplineDef, ResolvedPart) {
    let turns: [f32; 17] = [
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.293_434_5,
        0.203_533_26,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
    ];
    let steps: [f32; 17] = [
        25.0, 25.0, 66.692_16, 25.0, 25.0, 62.993_48, 73.9553, 43.507_91, 43.341_04, 54.201_424,
        72.558_044, 25.0, 25.0, 67.709_53, 25.0, 25.0, 25.0,
    ];
    let rises: [f32; 17] = [
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        -3.741_064_3,
        5.248_145_6,
        5.864_428,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
    ];
    let rolls: Vec<f32> = vec![
        -36.820_053,
        10.362_515,
        -35.632_668,
        15.475_098,
        16.879_211,
        10.247_551,
        -1.278_030_9,
        8.966_606,
        -31.285_578,
        35.616_684,
        -12.058_272,
        -0.356_823,
        15.068_472,
        31.266_726,
        27.841_915,
        37.959_02,
        2.820_672_3,
    ];
    let mut p = [250.0f32, 300.0, 60.0];
    let mut a = 1.2f32;
    let mut points = Vec::new();
    for i in 0..17 {
        points.push(p);
        a += turns[i];
        p = [
            p[0] + steps[i] * libm::cosf(a),
            p[1] + steps[i] * libm::sinf(a),
            p[2] + rises[i],
        ];
    }
    let def = wire("rnd", points, 33.688_63, Some(rolls));
    let part = wire_part(StyleFields {
        tube_radius: Some(3.786_646_4),
        tube_sides: Some(8),
        ..StyleFields::default()
    });
    (def, part)
}

/// REQ-VIS-001 (issue #382 regression): the minimal failing input of the
/// random-wireform property (a fast roll swing on a straight run between
/// two turns) keeps every ring centre and every chord midpoint of both
/// tubes within 0.5 mm of the rails, with the ring count uncapped.
#[test]
fn req_vis_001_issue_382_chord_midpoint_regression() {
    let (def, part) = issue_382_wire();
    let out = wireform_visual(&def, Some(&part), None, &empty_scene()).unwrap();
    assert_eq!(out[0].name, "visual:rnd");
    let wf = wire_model(&def).unwrap();
    let cap = (MAX_PART_VERTICES - MAX_SUPPORTS * 48) / (2 * 8);
    let uncapped = rail_params(&wf, 4.5e-4, cap).is_some();
    assert!(uncapped, "the issue #382 input fits the budget at 0.45 mm");
    let worst = check_tubes(&def, &out[0], 8, 3.786_646_4e-3, uncapped);
    assert!(worst <= TOL, "{worst}");
}
