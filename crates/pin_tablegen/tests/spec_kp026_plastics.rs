//! REQ-VIS-001 / REQ-VIS-004 (SPEC §7.4, issue #107 brief requirement 3),
//! Independent Tester, black box: every standalone `[[parts]]` plastic or
//! decoration is drawn as `visual:part:<id>` (owner `part:<id>`, layer 0)
//! with its bottom face at exactly the `position` z (within 1 µm) and its
//! top at z + `thickness`; `rotation_deg` [rx, ry, rz] rotates about the
//! fixed playfield axes x, y, z in that order (`position + Rz·Ry·Rx·p`,
//! counter-clockwise looking from the positive axis): a polygon plate is
//! checked against its exact prism; the plan bounds of every shape equal
//! the style dimensions within 0.1 mm; `material` selects the library or
//! table material (`plastic_translucent` by default). A plate lifted 1 mm
//! or rotated the wrong way fails the same oracle.

#[path = "spec_kp026_common.rs"]
mod common;

use common::*;
use pin_assets::GltfScene;
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::TableManifest;
use pin_core::schema::parts::PartDef;

/// The brief's rotation, built independently: `Rz(rz)·Ry(ry)·Rx(rx)`,
/// each counter-clockwise looking from the positive axis toward the
/// origin (row-major).
fn rotation(deg: [f32; 3]) -> [[f64; 3]; 3] {
    let r = |d: f32| f64::from(d) * core::f64::consts::PI / 180.0;
    let (sx, cx) = (libm::sin(r(deg[0])), libm::cos(r(deg[0])));
    let (sy, cy) = (libm::sin(r(deg[1])), libm::cos(r(deg[1])));
    let (sz, cz) = (libm::sin(r(deg[2])), libm::cos(r(deg[2])));
    let rx = [[1.0, 0.0, 0.0], [0.0, cx, -sx], [0.0, sx, cx]];
    let ry = [[cy, 0.0, sy], [0.0, 1.0, 0.0], [-sy, 0.0, cy]];
    let rz = [[cz, -sz, 0.0], [sz, cz, 0.0], [0.0, 0.0, 1.0]];
    mul(rz, mul(ry, rx))
}

fn mul(a: [[f64; 3]; 3], b: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    let mut o = [[0.0; 3]; 3];
    for (i, row) in o.iter_mut().enumerate() {
        for (j, v) in row.iter_mut().enumerate() {
            *v = (0..3).map(|k| a[i][k] * b[k][j]).sum();
        }
    }
    o
}

fn apply(m: [[f64; 3]; 3], p: V3) -> V3 {
    [dot(m[0], p), dot(m[1], p), dot(m[2], p)]
}

fn transpose(m: [[f64; 3]; 3]) -> [[f64; 3]; 3] {
    [
        [m[0][0], m[1][0], m[2][0]],
        [m[0][1], m[1][1], m[2][1]],
        [m[0][2], m[1][2], m[2][2]],
    ]
}

fn part<'a>(t: &'a TableManifest, id: &str) -> &'a PartDef {
    t.parts.iter().find(|p| p.id == id).unwrap()
}

fn vertices_of(scene: &GltfScene, id: &str) -> Vec<V3> {
    node_vertices(scene, &format!("visual:part:{id}"))
}

/// Distance from plan point `p` to the polygon `poly` (0 inside).
fn polygon_distance(p: [f64; 2], poly: &[[f64; 2]]) -> f64 {
    let mut inside = false;
    let mut d = f64::INFINITY;
    for i in 0..poly.len() {
        let a = poly[i];
        let b = poly[(i + 1) % poly.len()];
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x = a[0] + (p[1] - a[1]) * (b[0] - a[0]) / (b[1] - a[1]);
            if p[0] < x {
                inside = !inside;
            }
        }
        d = min_f64(
            d,
            point_segment_distance([p[0], p[1], 0.0], [a[0], a[1], 0.0], [b[0], b[1], 0.0]),
        );
    }
    if inside { 0.0 } else { d }
}

/// The exact-prism check of a polygon plate: every vertex maps back (by
/// `Rᵀ(v − position)`) into the outline × [0, thickness] within `eps` mm,
/// and every outline corner at z = 0 and z = thickness has a vertex within
/// `eps` mm.
fn prism_problems(
    id: &str,
    verts: &[V3],
    p: &PartDef,
    rot: [f32; 3],
    thickness: f64,
    eps: f64,
) -> Vec<String> {
    let mut bad = Vec::new();
    let outline: Vec<[f64; 2]> = p
        .overrides
        .as_ref()
        .and_then(|o| o.outline.clone())
        .unwrap()
        .iter()
        .map(|q| [f64::from(q[0]), f64::from(q[1])])
        .collect();
    let pos = f64v(p.position.unwrap());
    let r = rotation(rot);
    let rt = transpose(r);
    if verts.is_empty() {
        bad.push(format!("`visual:part:{id}` missing"));
        return bad;
    }
    for v in verts {
        let l = apply(rt, sub(*v, pos));
        if l[2] < -eps || l[2] > thickness + eps || polygon_distance([l[0], l[1]], &outline) > eps {
            bad.push(format!(
                "`{id}`: vertex {v:?} is local {l:?}, outside the outline × [0, {thickness}]"
            ));
            break;
        }
    }
    for q in &outline {
        for z in [0.0, thickness] {
            let want = add(pos, apply(r, [q[0], q[1], z]));
            let d = verts
                .iter()
                .map(|v| dist(*v, want))
                .fold(f64::INFINITY, min_f64);
            if d > eps {
                bad.push(format!(
                    "`{id}`: corner {q:?} at local z {z} should be at {want:?}, nearest vertex {d:.4} mm away"
                ));
            }
        }
    }
    bad
}

/// REQ-VIS-001 / REQ-VIS-004 (brief requirement 3): plates at z = 0, 5,
/// 30 and 55 mm have their bottom face at exactly z and their top at z +
/// thickness (within 1 µm), plan bounds width × length within 0.1 mm, the
/// contract's name, owner, layer and extras.
#[test]
fn req_vis_001_plastic_heights_bottom_at_z_top_at_z_plus_thickness() {
    let g = generated();
    let scene = scene_of(&g.glb, "heights");
    let raw = raw_nodes(&g.glb);
    let mut bad = Vec::new();
    for (id, z, thk, w, l) in [
        ("pl_z0", 0.0, 3.0, 50.0, 30.0),
        ("pl_z5", 5.0, 2.0, 60.0, 40.0),
        ("pl_z30", 30.0, 4.0, 50.0, 30.0),
        ("pl_z55", 55.0, 3.0, 50.0, 30.0),
    ] {
        let n = format!("visual:part:{id}");
        bad.extend(node_contract(&scene, &raw, &n, &format!("part:{id}"), 0));
        let v = vertices_of(&scene, id);
        if v.is_empty() {
            continue;
        }
        let b = Aabb::of(&v);
        if (b.lo[2] - z).abs() > EXACT_MM {
            bad.push(format!("`{id}`: bottom at {:.6} mm, want {z}", b.lo[2]));
        }
        if (b.hi[2] - (z + thk)).abs() > EXACT_MM {
            bad.push(format!(
                "`{id}`: top at {:.6} mm, want {}",
                b.hi[2],
                z + thk
            ));
        }
        bad.extend(plan_size_problems(id, &b, w, l));
    }
    assert!(bad.is_empty(), "plastic heights:\n{}", bad.join("\n"));
}

/// The plan extents equal {w, l} (either orientation) within 0.1 mm.
fn plan_size_problems(id: &str, b: &Aabb, w: f64, l: f64) -> Vec<String> {
    let s = b.size();
    let (a, c) = (min_f64(s[0], s[1]), max_f64(s[0], s[1]));
    let (wa, wc) = (min_f64(w, l), max_f64(w, l));
    if (a - wa).abs() > BOUNDS_MM || (c - wc).abs() > BOUNDS_MM {
        vec![format!(
            "`{id}`: plan {:.3} × {:.3} mm, want {w} × {l}",
            s[0], s[1]
        )]
    } else {
        Vec::new()
    }
}

/// REQ-VIS-001 (brief requirement 3, rotation): polygon plates unrotated,
/// rz = 90, rx = 90 and [30, 20, 10] lie exactly (0.01 mm) on the prism
/// `position + Rz·Ry·Rx·(outline × [0, thickness])`; named checks: rz = 90
/// turns local +x to playfield +y, rx = 90 turns local +y to +z.
#[test]
fn req_vis_001_plastic_rotation_follows_rz_ry_rx_about_fixed_axes() {
    let g = generated();
    let scene = scene_of(&g.glb, "rotation");
    let mut bad = Vec::new();
    for (id, thk) in [
        ("pl_poly", 3.0),
        ("pl_poly_rz90", 3.0),
        ("pl_poly_rx90", 3.0),
        ("pl_poly_rot", 2.5),
    ] {
        let p = part(&g.table, id);
        bad.extend(prism_problems(
            id,
            &vertices_of(&scene, id),
            p,
            p.rotation_deg,
            thk,
            0.01,
        ));
    }
    // rz = 90: the corner at local (40, 0, 0) lies at position + (0, 40, 0).
    let v = vertices_of(&scene, "pl_poly_rz90");
    let want = [180.0, 990.0, 30.0];
    let d = v
        .iter()
        .map(|q| dist(*q, want))
        .fold(f64::INFINITY, min_f64);
    if d > 0.01 {
        bad.push(format!(
            "rz = 90: local +x (40, 0, 0) not at {want:?} (nearest {d:.4} mm)"
        ));
    }
    // rx = 90: the corner at local (10, 40, 0) lies at position + (10, 0, 40).
    let v = vertices_of(&scene, "pl_poly_rx90");
    let want = [270.0, 950.0, 70.0];
    let d = v
        .iter()
        .map(|q| dist(*q, want))
        .fold(f64::INFINITY, min_f64);
    if d > 0.01 {
        bad.push(format!(
            "rx = 90: local +y (10, 40, 0) not at {want:?} (nearest {d:.4} mm)"
        ));
    }
    assert!(bad.is_empty(), "plastic rotation:\n{}", bad.join("\n"));
}

/// REQ-VIS-001 (brief requirement 3, shapes): rectangle, capsule,
/// triangle and arrow plastics and a round decoration have the plan bounds
/// of their style dimensions within 0.1 mm and the bottom face at z = 30
/// (within 1 µm); the plastics' top at z + 3 (default thickness); a star
/// decoration fits its `size`.
#[test]
fn req_vis_001_plastic_shapes_plan_bounds_equal_the_style_dimensions() {
    let g = generated();
    let scene = scene_of(&g.glb, "shapes");
    let raw = raw_nodes(&g.glb);
    let mut bad = Vec::new();
    for (id, w, l, top) in [
        ("pl_rect", 44.0, 26.0, Some(33.0)),
        ("pl_capsule", 20.0, 60.0, Some(33.0)),
        ("pl_triangle", 40.0, 30.0, Some(33.0)),
        ("pl_arrow", 30.0, 50.0, Some(33.0)),
        ("dec_round", 40.0, 40.0, None),
    ] {
        bad.extend(node_contract(
            &scene,
            &raw,
            &format!("visual:part:{id}"),
            &format!("part:{id}"),
            0,
        ));
        let v = vertices_of(&scene, id);
        if v.is_empty() {
            continue;
        }
        let b = Aabb::of(&v);
        bad.extend(plan_size_problems(id, &b, w, l));
        if (b.lo[2] - 30.0).abs() > EXACT_MM {
            bad.push(format!("`{id}`: bottom at {:.6} mm, want 30", b.lo[2]));
        }
        if let Some(t) = top
            && (b.hi[2] - t).abs() > EXACT_MM
        {
            bad.push(format!("`{id}`: top at {:.6} mm, want {t}", b.hi[2]));
        }
    }
    bad.extend(node_contract(
        &scene,
        &raw,
        "visual:part:dec_star",
        "part:dec_star",
        0,
    ));
    let v = vertices_of(&scene, "dec_star");
    if !v.is_empty() {
        let b = Aabb::of(&v);
        let s = b.size();
        if s[0] > 40.0 + BOUNDS_MM || s[1] > 40.0 + BOUNDS_MM || max_f64(s[0], s[1]) < 20.0 {
            bad.push(format!(
                "`dec_star`: plan {:.3} × {:.3} mm, size 40",
                s[0], s[1]
            ));
        }
        if (b.lo[2] - 30.0).abs() > EXACT_MM {
            bad.push(format!("`dec_star`: bottom at {:.6} mm, want 30", b.lo[2]));
        }
    }
    assert!(bad.is_empty(), "plastic shapes:\n{}", bad.join("\n"));
}

/// REQ-VIS-004 (brief requirement 3, materials): `plastic_translucent` by
/// default, the part's `material` otherwise (`plastic_white`,
/// `acrylic_clear`, the table's own `[[materials]]` entry `kp026_tint`); a
/// decoration defaults to `plastic_white`.
#[test]
fn req_vis_004_plastic_material_selects_the_library_or_table_material() {
    let g = generated();
    let scene = scene_of(&g.glb, "materials");
    let mut bad = Vec::new();
    for (id, want) in [
        ("pl_z0", "plastic_translucent"),
        ("pl_z5", "plastic_white"),
        ("pl_z30", "acrylic_clear"),
        ("pl_z55", "kp026_tint"),
        ("pl_rect", "plastic_translucent"),
        ("dec_round", "plastic_white"),
    ] {
        let n = format!("visual:part:{id}");
        let prims = nodes(&scene, &n);
        if prims.is_empty() {
            bad.push(format!("`{n}` missing"));
        }
        for m in prims {
            if material_name(&scene, m) != Some(want) {
                bad.push(format!(
                    "`{n}`: material {:?}, want `{want}`",
                    material_name(&scene, m)
                ));
            }
        }
    }
    assert!(bad.is_empty(), "plastic materials:\n{}", bad.join("\n"));
}

/// The oracle can fail (brief "TESTS REQUIRED"): `pl_poly_rot`'s vertices
/// lifted 1 mm, or `pl_poly_rz90` checked as if unrotated or rotated the
/// other way (rz = -90), fail the prism check; `pl_z30` lifted 1 mm fails
/// the bottom-face check.
#[test]
fn req_vis_001_plastic_oracle_rejects_a_lift_and_a_wrong_rotation() {
    let g = generated();
    let scene = scene_of(&g.glb, "negative");
    let p = part(&g.table, "pl_poly_rot");
    let v = vertices_of(&scene, "pl_poly_rot");
    assert!(
        prism_problems("ok", &v, p, p.rotation_deg, 2.5, 0.01).is_empty(),
        "the clean plate must pass"
    );
    let lifted: Vec<V3> = v.iter().map(|q| add(*q, [0.0, 0.0, 1.0])).collect();
    assert!(!prism_problems("lifted", &lifted, p, p.rotation_deg, 2.5, 0.01).is_empty());
    let p = part(&g.table, "pl_poly_rz90");
    let v = vertices_of(&scene, "pl_poly_rz90");
    assert!(!prism_problems("unrotated", &v, p, [0.0; 3], 3.0, 0.01).is_empty());
    assert!(!prism_problems("clockwise", &v, p, [0.0, 0.0, -90.0], 3.0, 0.01).is_empty());
    let b = Aabb::of(&vertices_of(&scene, "pl_z30"));
    assert!((b.lo[2] + 1.0 - 30.0).abs() > EXACT_MM);
}

/// REQ-VIS-001 (contract 4): plastics bound to an existing element are not
/// drawn as standalone parts; the fixture's bound parts (wireform style,
/// plastic ramps, lamp parts) get no `visual:part:` node.
#[test]
fn req_vis_001_bound_parts_get_no_standalone_node() {
    let g = generated();
    let scene = scene_of(&g.glb, "bound");
    for p in g.table.parts.iter().filter(|p| p.bind.is_some()) {
        let n = format!("visual:part:{}", p.id);
        assert!(
            !has(&scene, &n),
            "`{n}` must not exist (bound to {:?})",
            p.bind
        );
    }
}
