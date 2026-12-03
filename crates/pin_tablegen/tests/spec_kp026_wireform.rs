//! REQ-VIS-001 (SPEC §7.4, issue #107 brief requirement 1), Independent
//! Tester, black box: the `visual:<id>` tubes of every wireform spline (the
//! four shipped tables, the fixture and a synthetic sweep of 2 to 30
//! points, curved and rolled, gauge 14 to 40 mm, tube radius and sides from
//! a bound `wireform` part) follow the physics rails of
//! `pin_physics::world::Wireform` built as the loader builds them: (i) the
//! tube axis lies within 0.5 mm of the rail curve, (ii) every vertex lies
//! within tube radius + 0.5 mm of a rail, (iii) every 1 mm rail sample lies
//! within tube radius + 0.5 mm of the tube surface; the nodes follow the
//! naming contract. The oracle itself is checked against the pre-existing
//! `ramps[i]` rails (1.5 mm tubes centred on the physics rails since #29)
//! and fails on a node shifted 1 mm.

#[path = "spec_kp026_common.rs"]
mod common;

use common::*;
use pin_assets::GltfScene;
use pin_core::schema::parts::{PartDef, PartKind, StyleFields};
use pin_core::schema::table::{SplineDef, SplineKind};
use pin_core::schema::{LayoutManifest, TableManifest};

/// The tube checks (i)-(iii) of every wireform of a generated table, with
/// the per-spline worst numbers in the messages.
fn check_wires(
    tag: &str,
    layout: &LayoutManifest,
    table: &TableManifest,
    scene: &GltfScene,
) -> Vec<String> {
    let mut bad = Vec::new();
    for (_, def) in wire_ids(table) {
        let style = wire_style(layout, table, &def.id);
        let w = match physics_wireform(def) {
            Ok(w) => w,
            Err(e) => {
                bad.push(format!(
                    "{tag} `{}`: the oracle does not build: {e}",
                    def.id
                ));
                continue;
            }
        };
        let s = rail_samples(&w);
        let name = format!("visual:{}", def.id);
        let r = tube_check(
            &def.id,
            &node_vertices(scene, &name),
            &node_tris(scene, &name),
            &s,
            style.radius,
        );
        if !r.problems.is_empty() {
            bad.push(format!(
                "{tag} `{}` (radius {} mm): axis off by up to {:.3} mm, vertices up to {:.3} mm from a rail, rail up to {:.3} mm from the tube:\n    {}",
                def.id,
                style.radius,
                r.worst_axis,
                r.max_out,
                r.worst_cover,
                r.problems.join("\n    ")
            ));
        }
    }
    bad
}

/// The naming-contract problems of every wireform's nodes.
fn check_names(
    tag: &str,
    layout: &LayoutManifest,
    table: &TableManifest,
    glb: &[u8],
) -> Vec<String> {
    let scene = scene_of(glb, tag);
    let raw = raw_nodes(glb);
    let mut bad = Vec::new();
    for (_, def) in wire_ids(table) {
        let style = wire_style(layout, table, &def.id);
        let owned: Vec<&str> = scene
            .meshes
            .iter()
            .map(|m| m.name.as_str())
            .filter(|n| is_owner_node(n, &format!("visual:{}", def.id)))
            .collect();
        for n in &owned {
            if !allowed_wire_name(n, &def.id, style.ramp.is_some()) {
                bad.push(format!(
                    "{tag}: `{n}` is not a contract name for `{}`",
                    def.id
                ));
            }
            for p in node_contract(&scene, &raw, n, &def.id, def.layer) {
                bad.push(format!("{tag}: {p}"));
            }
        }
        let main = format!("visual:{}", def.id);
        if !owned.contains(&main.as_str()) {
            bad.push(format!("{tag}: `{main}` missing"));
        }
        let k = support_indices(&scene, &def.id);
        if k != (0..k.len()).collect::<Vec<_>>() {
            bad.push(format!(
                "{tag} `{}`: supports numbered {k:?}, want 0, 1, .. in node order",
                def.id
            ));
        }
    }
    bad
}

/// REQ-VIS-001 (brief requirement 1a): on each shipped table, every
/// wireform's `visual:<id>` tubes follow the physics rails (checks i-iii,
/// 1.5 mm default tube) and its nodes follow the naming contract.
#[test]
fn req_vis_001_shipped_wireform_tubes_follow_the_physics_rails() {
    let mut bad = Vec::new();
    let mut wires = 0;
    for name in SHIPPED {
        let (l, t) = shipped(name);
        let g = shipped_generated(name);
        let scene = scene_of(&g.glb, name);
        wires += wire_ids(&g.table).len();
        bad.extend(check_wires(name, &l, &g.table, &scene));
        bad.extend(check_names(name, &l, &g.table, &g.glb));
        assert_eq!(wire_ids(&g.table).len(), wire_ids(&t).len(), "{name}");
    }
    assert!(wires >= 3, "the shipped tables have {wires} wireforms");
    assert!(bad.is_empty(), "shipped wireforms:\n{}", bad.join("\n"));
}

/// REQ-VIS-001 (brief requirement 1b): the fixture's four wireforms (a
/// bound `wireform` style with a 2 mm tube, two plastic ramps, an unbound
/// layer-2 wire) are drawn on the physics rails with their tube radius.
#[test]
fn req_vis_001_fixture_wireform_tubes_follow_the_physics_rails() {
    let g = generated();
    let scene = scene_of(&g.glb, "fixture");
    let l = layout();
    assert_eq!(wire_ids(&g.table).len(), 4);
    assert_eq!(wire_style(&l, &g.table, "wire_a").radius, 2.0);
    let mut bad = check_wires("fixture", &l, &g.table, &scene);
    bad.extend(check_names("fixture", &l, &g.table, &g.glb));
    assert!(bad.is_empty(), "fixture wireforms:\n{}", bad.join("\n"));
}

/// REQ-VIS-001 (contract 1 "Material: the part's material, else `chrome`
/// for wires"): the bound `wire_a` tubes use the part's `brushed_steel`,
/// the unbound `wire_d` tubes `chrome`.
#[test]
fn req_vis_001_wireform_tube_material() {
    let g = generated();
    let scene = scene_of(&g.glb, "material");
    for (node, want) in [
        ("visual:wire_a", "brushed_steel"),
        ("visual:wire_d", "chrome"),
    ] {
        let prims = nodes(&scene, node);
        assert!(!prims.is_empty(), "`{node}` missing");
        for m in prims {
            assert_eq!(material_name(&scene, m), Some(want), "`{node}` material");
        }
    }
}

/// A synthetic wireform: `n` points from (150, 300, 20) heading up the
/// table, turning by `curl` degrees per step (alternating sign every
/// third step), climbing 1.5 mm per step, roll `roll` degrees alternating.
pub fn synthetic(id: &str, n: usize, gauge: f32, curl: f32, roll: Option<f32>) -> SplineDef {
    let step = if n == 2 {
        80.0
    } else {
        pin_core::fmath::min_f32(600.0 / (n - 1) as f32, 60.0)
    };
    let mut p = [150.0f32, 300.0, 20.0];
    let mut heading = 80.0f32;
    let mut points = Vec::with_capacity(n);
    for k in 0..n {
        points.push(p);
        let sign = if (k / 3) % 2 == 0 { 1.0 } else { -1.0 };
        heading += sign * curl;
        let a = heading.to_radians();
        p = [
            p[0] + step * libm::cosf(a),
            p[1] + step * libm::sinf(a),
            p[2] + 1.5,
        ];
    }
    SplineDef {
        id: id.into(),
        kind: SplineKind::Wireform,
        layer: 1,
        gauge: Some(gauge),
        roll_deg: roll.map(|r| (0..n).map(|k| if k % 2 == 0 { r } else { -r }).collect()),
        points,
    }
}

/// The fixture layout without its ramps (so the splines can be replaced).
pub fn bare_layout() -> LayoutManifest {
    let mut l = layout();
    l.ramps.clear();
    l
}

/// The fixture table with `splines` and only `parts` (lamps and the rest
/// kept).
pub fn table_with(splines: Vec<SplineDef>, parts: Vec<PartDef>) -> TableManifest {
    let mut t = base_table();
    t.splines = splines;
    t.parts = parts;
    t
}

/// A `wireform` style part bound to spline `id`.
pub fn wire_part(id: &str, radius: Option<f32>, sides: Option<u32>) -> PartDef {
    PartDef {
        id: format!("{id}_style"),
        kind: PartKind::Wireform,
        style: None,
        bind: Some(format!("splines:{id}")),
        position: None,
        rotation_deg: [0.0; 3],
        material: None,
        overrides: Some(StyleFields {
            tube_radius: radius,
            tube_sides: sides,
            ..StyleFields::default()
        }),
    }
}

/// REQ-VIS-001 (brief requirement 1b): a deterministic sweep of synthetic
/// wireforms, 2 to 30 points, straight and curved, rolled and not, gauge
/// 14 to 40 mm, default and overridden tube radius (0.8 to 4 mm) and sides
/// (3 to 64; 64 sides on a short wire, within the 3000-vertex budget of
/// brief requirement 9): checks i-iii and the naming contract hold for
/// each.
#[test]
fn req_vis_001_synthetic_wireform_sweep_follows_the_physics_rails() {
    /// (points, gauge, curl, roll, tube radius, tube sides).
    type Case = (usize, f32, f32, Option<f32>, Option<f32>, Option<u32>);
    let cases: [Case; 11] = [
        (2, 14.0, 0.0, None, None, None),
        (2, 40.0, 0.0, Some(10.0), Some(3.0), Some(6)),
        (2, 30.0, 0.0, None, Some(2.0), Some(64)),
        (3, 20.0, 15.0, None, None, None),
        (5, 27.0, 12.0, Some(15.0), Some(0.8), Some(3)),
        (8, 14.0, 10.0, Some(5.0), None, Some(16)),
        (12, 33.0, 8.0, None, Some(4.0), Some(24)),
        (16, 40.0, 6.0, Some(20.0), None, None),
        (20, 22.0, 5.0, Some(8.0), Some(1.2), None),
        (25, 18.0, 4.0, None, None, Some(12)),
        (30, 40.0, 3.0, Some(12.0), Some(2.5), Some(8)),
    ];
    let l = bare_layout();
    let mut bad = Vec::new();
    for (k, (n, gauge, curl, roll, radius, sides)) in cases.into_iter().enumerate() {
        let id = format!("syn_{k}");
        let parts = if radius.is_some() || sides.is_some() {
            vec![wire_part(&id, radius, sides)]
        } else {
            Vec::new()
        };
        let t = table_with(vec![synthetic(&id, n, gauge, curl, roll)], parts);
        let g = match pin_tablegen::layout::generate(&l, &t) {
            Ok(g) => g,
            Err(e) => {
                bad.push(format!(
                    "case {k} ({n} points, gauge {gauge}): generate: {e}"
                ));
                continue;
            }
        };
        let scene = scene_of(&g.glb, &id);
        let tag = format!(
            "case {k} ({n} points, gauge {gauge}, roll {roll:?}, radius {radius:?}, sides {sides:?})"
        );
        bad.extend(check_wires(&tag, &l, &g.table, &scene));
        bad.extend(check_names(&tag, &l, &g.table, &g.glb));
    }
    assert!(bad.is_empty(), "synthetic wireforms:\n{}", bad.join("\n"));
}

/// The oracle is sound and can fail (brief "TESTS REQUIRED": a negative
/// test per check): the pre-existing `ramps[i]` nodes (main since #29: the
/// 1.5 mm tubes centred on the physics rails) pass checks i-iii against it;
/// the same tubes shifted 1 mm along z (or along x) fail (i) and (ii);
/// half the tube removed fails (iii).
#[test]
fn req_vis_001_tube_oracle_accepts_the_rails_and_rejects_a_1mm_shift() {
    let g = generated();
    let scene = scene_of(&g.glb, "oracle");
    let l = layout();
    for (i, r) in l.ramps.iter().enumerate() {
        let def = g.table.splines.iter().find(|s| s.id == r.spline).unwrap();
        let s = rail_samples(&physics_wireform(def).unwrap());
        let name = format!("ramps[{i}]");
        let v = node_vertices(&scene, &name);
        let t = node_tris(&scene, &name);
        assert!(!v.is_empty(), "`{name}` missing");
        let ok = tube_check(&def.id, &v, &t, &s, WIRE_RADIUS_MM);
        assert!(
            ok.problems.is_empty(),
            "`{name}` must pass the oracle (axis {:.4}, out {:.4}, cover {:.4}):\n{}",
            ok.worst_axis,
            ok.max_out,
            ok.worst_cover,
            ok.problems.join("\n")
        );
        for d in [[0.0, 0.0, 1.0], [1.0, 0.0, 0.0]] {
            let sv: Vec<V3> = v.iter().map(|p| add(*p, d)).collect();
            let st: Vec<[V3; 3]> = t.iter().map(|q| q.map(|p| add(p, d))).collect();
            let r = tube_check(&def.id, &sv, &st, &s, WIRE_RADIUS_MM);
            assert!(
                r.problems.iter().any(|p| p.starts_with("(i)"))
                    && r.problems.iter().any(|p| p.starts_with("(ii)")),
                "`{name}` shifted {d:?} must fail (i) and (ii): axis {:.3}, out {:.3}",
                r.worst_axis,
                r.max_out
            );
        }
        let half: Vec<[V3; 3]> = t[..t.len() / 2].to_vec();
        let r = tube_check(&def.id, &v, &half, &s, WIRE_RADIUS_MM);
        assert!(
            r.problems.iter().any(|p| p.starts_with("(iii)")),
            "`{name}` with half its triangles must fail (iii)"
        );
    }
}

/// R11 / brief requirement 9: a wire whose tubes would need more than the
/// 3000-vertex budget (64 sides on a 12-point, 600 mm wire) is a generator
/// error naming the spline (`splines[0]`), not a panic and not an
/// over-budget drawing.
#[test]
fn req_vis_001_over_budget_wireform_is_a_generator_error() {
    let id = "syn_big";
    let t = table_with(
        vec![synthetic(id, 12, 33.0, 8.0, None)],
        vec![wire_part(id, Some(4.0), Some(64))],
    );
    match pin_tablegen::layout::generate(&bare_layout(), &t) {
        Err(e) => assert!(
            e.element.contains("splines[0]") || e.message.contains(id),
            "the error must name the spline: {e}"
        ),
        Ok(g) => {
            let scene = scene_of(&g.glb, "big");
            let n: usize = scene
                .meshes
                .iter()
                .filter(|m| is_owner_node(&m.name, &format!("visual:{id}")))
                .map(|m| m.positions.len())
                .sum();
            assert!(n <= MAX_OWNER_VERTICES, "`{id}` drawn with {n} vertices");
        }
    }
}
