//! KP-131 (issue #282), Independent Tester, black box. The visual validator
//! (`validate_visuals` / `validate_bundle`, SPEC §7.4 REQ-VIS-001) covers
//! stand-up targets: a generated fixture is clean; a stand-up with no node of
//! its own is `UndrawnCollider` naming `mech:<id>`; a missing face, a face
//! moved 0.2 mm along its normal, or a stray vertex 2 mm outside the box is
//! `ColliderVisualMismatch`; 0.05 mm is still clean; a plain target switch
//! with a position and no mech is neither drawn nor flagged.

#[path = "spec_kp131_common.rs"]
mod common;

use common::*;
use pin_assets::{GltfScene, MeshData};
use pin_tablegen::parts::{
    VisualFinding, VisualReport, VisualRule, validate_bundle, validate_visuals,
};

const ID: &str = "standup_1";

fn rule_name(r: &VisualRule) -> &'static str {
    match r {
        VisualRule::UndrawnCollider => "UndrawnCollider",
        VisualRule::ColliderVisualMismatch => "ColliderVisualMismatch",
        VisualRule::DrawnPassThrough => "DrawnPassThrough",
    }
}

/// Every finding except DrawnPassThrough (another issue's rule).
fn findings(r: &VisualReport) -> Vec<&VisualFinding> {
    r.errors
        .iter()
        .chain(&r.warnings)
        .filter(|f| !matches!(f.rule, VisualRule::DrawnPassThrough))
        .collect()
}

fn dump(fs: &[&VisualFinding]) -> String {
    fs.iter()
        .map(|f| {
            format!(
                "  [{}] part `{}` {}: {}: {}\n",
                rule_name(&f.rule),
                f.part,
                f.file,
                f.path,
                f.message
            )
        })
        .collect()
}

fn assert_clean(what: &str, r: &VisualReport) {
    let f = findings(r);
    assert!(
        f.is_empty(),
        "{what}: expected no finding, got:\n{}",
        dump(&f)
    );
}

/// Fixture scene, table and the stand-up's box.
fn fixture(tag: &str) -> (Bundle, pin_assets::LoadedTable, GltfScene, BoxMm) {
    let g = generated();
    let bx = BoxMm::of(&g.table.mechs[1]);
    let (b, t, s) = bundle_of(&g, tag);
    (b, t, s, bx)
}

fn translate(m: &mut MeshData, d: V3) {
    for (t, v) in m.transform[3].iter_mut().zip(d) {
        *t += (v * 0.001) as f32;
    }
}

/// Inverse image of world point `p` (mm) under a primitive's transform, as
/// local metres.
fn to_local(m: &MeshData, p: V3) -> [f32; 3] {
    let t = &m.transform;
    // Columns of the 3x3 part and the translation (metres).
    let c: [[f64; 3]; 3] = [
        [f64::from(t[0][0]), f64::from(t[0][1]), f64::from(t[0][2])],
        [f64::from(t[1][0]), f64::from(t[1][1]), f64::from(t[1][2])],
        [f64::from(t[2][0]), f64::from(t[2][1]), f64::from(t[2][2])],
    ];
    let r = [
        p[0] * 0.001 - f64::from(t[3][0]),
        p[1] * 0.001 - f64::from(t[3][1]),
        p[2] * 0.001 - f64::from(t[3][2]),
    ];
    // Solve [c0 c1 c2] x = r by Cramer's rule.
    let det = |a: [f64; 3], b: [f64; 3], d: [f64; 3]| {
        a[0] * (b[1] * d[2] - b[2] * d[1]) - a[1] * (b[0] * d[2] - b[2] * d[0])
            + a[2] * (b[0] * d[1] - b[1] * d[0])
    };
    let d0 = det(c[0], c[1], c[2]);
    assert!(d0.abs() > 1e-12, "singular node transform");
    [
        (det(r, c[1], c[2]) / d0) as f32,
        (det(c[0], r, c[2]) / d0) as f32,
        (det(c[0], c[1], r) / d0) as f32,
    ]
}

fn has_base(scene: &GltfScene) -> bool {
    scene
        .meshes
        .iter()
        .any(|m| m.name == format!("visual:mech:{ID}#base"))
}

// ------------------------------------------------------------------ clean

/// REQ-VIS-001: the freshly generated fixture (a bumper, a stand-up and a
/// sling, plus a plain target switch with a position) gives no finding, in
/// memory and through `validate_bundle`.
#[test]
fn req_vis_001_generated_standup_fixture_is_clean() {
    let (b, t, s, _bx) = fixture("clean");
    assert_clean("validate_visuals", &validate_visuals(&t, &s));
    let r = validate_bundle(&b.vfs()).unwrap_or_else(|e| panic!("validate_bundle: {e}"));
    assert_clean("validate_bundle", &r);
}

// ------------------------------------------------------------------ (a)

/// REQ-VIS-001 (a): removing every node of the stand-up gives exactly one
/// UndrawnCollider naming `mech:standup_1`. This is the proof that stand-ups
/// are no longer a pending kind.
#[test]
fn req_vis_001_undrawn_standup_is_an_undrawn_collider_naming_it() {
    let (_b, t, s, _bx) = fixture("undrawn");
    let mut sc = s.clone();
    let before = sc.meshes.len();
    sc.meshes.retain(|m| !is_node_of(&m.name, ID));
    assert!(sc.meshes.len() < before, "fixture has no node of {ID}");
    let r = validate_visuals(&t, &sc);
    let f = findings(&r);
    assert!(
        f.len() == 1
            && matches!(f[0].rule, VisualRule::UndrawnCollider)
            && f[0].part == format!("mech:{ID}"),
        "want one UndrawnCollider naming mech:{ID}:\n{}",
        dump(&f)
    );
    assert!(!r.is_ok(), "an undrawn collider is an error");
}

/// REQ-VIS-001 (a), through a bundle: the same table.toml beside a glb
/// generated without the stand-up reports exactly that finding.
#[test]
fn req_vis_001_undrawn_standup_in_a_written_bundle() {
    let with = generated();
    let mut t = base_table();
    t.mechs.retain(|m| m.id != ID);
    let without = gen_ok(&layout(), &t);
    let (b, _t, _s) = bundle_of(&without, "undrawn_bundle");
    std::fs::write(b.0.join("table.toml"), &with.table_toml).unwrap();
    let r = validate_bundle(&b.vfs()).unwrap_or_else(|e| panic!("validate_bundle: {e}"));
    let f = findings(&r);
    assert!(
        f.len() == 1
            && matches!(f[0].rule, VisualRule::UndrawnCollider)
            && f[0].part == format!("mech:{ID}"),
        "{}",
        dump(&f)
    );
}

// ------------------------------------------------------------------ (b)

/// REQ-VIS-001 (b): removing the face but keeping the base (when the
/// generator draws one) is a ColliderVisualMismatch naming the mech. If the
/// generator draws no base, the face is the only node: removing it is the
/// undrawn case of (a) and no mismatch can exist.
#[test]
fn req_vis_001_missing_face_is_a_mismatch() {
    let (_b, t, s, _bx) = fixture("noface");
    if !has_base(&s) {
        // Only the face is drawn: covered by (a).
        let mut sc = s.clone();
        sc.meshes.retain(|m| !is_node_of(&m.name, ID));
        let r = validate_visuals(&t, &sc);
        assert!(
            findings(&r)
                .iter()
                .any(|f| matches!(f.rule, VisualRule::UndrawnCollider))
        );
        return;
    }
    let mut sc = s.clone();
    sc.meshes.retain(|m| m.name != face_name(ID));
    let r = validate_visuals(&t, &sc);
    let f = findings(&r);
    assert!(
        !f.is_empty()
            && f.iter()
                .all(|x| matches!(x.rule, VisualRule::ColliderVisualMismatch)
                    && x.part == format!("mech:{ID}")),
        "want ColliderVisualMismatch naming mech:{ID}:\n{}",
        dump(&f)
    );
    assert!(!r.is_ok());
}

// ------------------------------------------------------------------ (c)

/// REQ-VIS-001 (c): the face shifted 0.2 mm along a face normal (u or
/// side), in either direction, is a ColliderVisualMismatch naming the mech;
/// shifted 0.05 mm it is still clean.
#[test]
fn req_vis_001_face_shifted_by_0_2_mm_is_a_mismatch_and_0_05_is_clean() {
    let (_b, t, s, bx) = fixture("shift");
    let normals: [(&str, V3); 4] = [
        ("+u", bx.u),
        ("-u", [-bx.u[0], -bx.u[1], 0.0]),
        ("+side", bx.side),
        ("+z", [0.0, 0.0, 1.0]),
    ];
    let mut bad = Vec::new();
    for (what, n) in normals {
        for (mm, mismatch) in [(0.2, true), (0.05, false)] {
            let mut sc = s.clone();
            let mut hit = 0;
            for m in sc.meshes.iter_mut().filter(|m| m.name == face_name(ID)) {
                translate(m, [n[0] * mm, n[1] * mm, n[2] * mm]);
                hit += 1;
            }
            assert_eq!(hit, 1, "face node count");
            let r = validate_visuals(&t, &sc);
            let f = findings(&r);
            let fine = if mismatch {
                !f.is_empty()
                    && f.iter().all(|x| {
                        matches!(x.rule, VisualRule::ColliderVisualMismatch)
                            && x.part == format!("mech:{ID}")
                    })
            } else {
                f.is_empty()
            };
            if !fine {
                bad.push(format!("face {what} {mm} mm:\n{}", dump(&f)));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ------------------------------------------------------------------ (d)

/// REQ-VIS-001 (d), REQ-VIS-006: a stray vertex 2 mm outside the box (on the
/// base when drawn, else on the face) is a ColliderVisualMismatch naming the
/// mech.
#[test]
fn req_vis_006_stray_vertex_outside_the_box_is_a_mismatch() {
    let (_b, t, s, bx) = fixture("stray");
    let target = if has_base(&s) {
        format!("visual:mech:{ID}#base")
    } else {
        face_name(ID)
    };
    // 2 mm beyond the +u face, at mid height (neither near the box nor flush).
    let hz = bx.half[2];
    let world = [
        bx.pos[0] + bx.u[0] * (bx.half[0] + 2.0),
        bx.pos[1] + bx.u[1] * (bx.half[0] + 2.0),
        bx.pos[2] + hz,
    ];
    assert!(bx.distance(world) >= 1.99 && world[2].abs() > TOL_MM);
    let mut sc = s.clone();
    let m = sc
        .meshes
        .iter_mut()
        .find(|m| m.name == target)
        .expect("target node");
    let local = to_local(m, world);
    let n = m.positions.len() as u32;
    assert!(n >= 3, "node has a triangle");
    let nrm = m.normals.first().copied().unwrap_or([0.0, 0.0, 1.0]);
    m.positions.push(local);
    if !m.normals.is_empty() {
        m.normals.push(nrm);
    }
    if !m.uvs.is_empty() {
        let uv = m.uvs[0];
        m.uvs.push(uv);
    }
    m.indices.extend_from_slice(&[0, 1, n]);
    let r = validate_visuals(&t, &sc);
    let f = findings(&r);
    assert!(
        !f.is_empty()
            && f.iter()
                .all(|x| matches!(x.rule, VisualRule::ColliderVisualMismatch)
                    && x.part == format!("mech:{ID}")),
        "want ColliderVisualMismatch naming mech:{ID}:\n{}",
        dump(&f)
    );
}

// ------------------------------------------------------------------ (e)

/// REQ-VIS-001 (e): a `[[switches]]` of kind `target` with a `position` and
/// no stand-up mech is not drawn and gives no finding: with the stand-up
/// removed from the table (and the glb regenerated) the bundle is clean, and
/// the scene has no node for the switch.
#[test]
fn req_vis_001_plain_target_switch_gives_no_finding() {
    let mut t = base_table();
    t.mechs.retain(|m| m.id != ID);
    assert!(
        t.switches
            .iter()
            .any(|s| s.id == "plain_target" && s.position.is_some()),
        "fixture has the positioned plain target switch"
    );
    let g = gen_ok(&layout(), &t);
    let (b, table, scene) = bundle_of(&g, "plain");
    assert!(
        scene
            .meshes
            .iter()
            .all(|m| !m.name.contains("plain_target")),
        "a plain target switch is not drawn"
    );
    assert_clean("validate_visuals", &validate_visuals(&table, &scene));
    let r = validate_bundle(&b.vfs()).unwrap_or_else(|e| panic!("validate_bundle: {e}"));
    assert_clean("validate_bundle", &r);
}
