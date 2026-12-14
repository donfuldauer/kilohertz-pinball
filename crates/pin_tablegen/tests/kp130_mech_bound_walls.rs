//! #281 (KP-130), SPEC §7.4 REQ-VIS-001 / REQ-VIS-002 / REQ-VIS-006:
//! a layout wall bound to a gate or diverter mech is drawn once, by the
//! mech's moving node (no static `visual:walls[i]`); a diverter's blade is
//! the colliders the simulation enables at rest; the validator flags a
//! static visual drawn for a mech-bound wall, still counts the wall as
//! drawn for the pass-through rule, and never panics on mutated input
//! (R11). Implementer tests (the Independent Tester's are
//! `spec_kp130_*.rs`).

#[path = "mech_kit_common.rs"]
mod common;

use common::*;
use pin_assets::{GltfScene, LoadedTable, MeshData, NodeExtras};
use pin_core::Material;
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::LayoutManifest;
use pin_core::schema::layout::Wall;
use pin_core::schema::table::{MechDef, MechKind};
use pin_tablegen::layout::GeneratedTable;
use pin_tablegen::parts::{FLUSH_MM, VisualFinding, VisualRule, validate_visuals};
use proptest::prelude::*;

// ------------------------------------------------------------------ fixtures

/// The sweep layout (border wall `walls[0]`) plus walls `walls[1..n]`:
/// short vertical walls in a row, `walls[16]` (when `n > 16`) at the
/// original Feature Lab gate position, (470, 930) to (470, 1000) mm.
fn layout_with(n: usize) -> LayoutManifest {
    let mut l = sweep_layout();
    for i in 1..n {
        let points = if i == 16 {
            vec![[470.0, 930.0], [470.0, 1000.0]]
        } else {
            let x = 20.0 + 15.0 * i as f32;
            vec![[x, 100.0], [x, 170.0]]
        };
        l.walls.push(Wall {
            points,
            closed: false,
            material: Material::Wood,
        });
    }
    l
}

/// The centre (mm) of wall `i` of [`layout_with`].
fn wall_centre(i: usize) -> [f32; 3] {
    if i == 16 {
        [470.0, 965.0, 0.0]
    } else {
        [20.0 + 15.0 * i as f32, 135.0, 0.0]
    }
}

/// A gate or diverter mech `walls[i]` at the wall's centre.
fn bound_mech(i: usize, kind: MechKind) -> MechDef {
    mech(&format!("walls[{i}]"), kind, wall_centre(i))
}

/// Generated, written and loaded.
fn build(
    layout: &LayoutManifest,
    mechs: Vec<MechDef>,
    tag: &str,
) -> (GeneratedTable, LoadedTable, GltfScene) {
    let g = gen_ok(layout, &table_with(mechs, Vec::new()));
    let b = Bundle::with(&g, tag);
    let (t, s) = b.load();
    (g, t, s)
}

fn names(scene: &GltfScene) -> Vec<&str> {
    scene.meshes.iter().map(|m| m.name.as_str()).collect()
}

/// Nodes drawing wall `i` statically: `visual:walls[i]` or
/// `visual:walls[i]#...`.
fn static_visuals(scene: &GltfScene, i: usize) -> Vec<usize> {
    let exact = format!("visual:walls[{i}]");
    let detail = format!("{exact}#");
    scene
        .meshes
        .iter()
        .enumerate()
        .filter(|(_, m)| m.name == exact || m.name.starts_with(&detail))
        .map(|(k, _)| k)
        .collect()
}

fn index_of(scene: &GltfScene, name: &str) -> usize {
    scene
        .meshes
        .iter()
        .position(|m| m.name == name)
        .unwrap_or_else(|| panic!("no node {name}"))
}

fn bounds_mm(points: &[V3]) -> Aabb {
    let mut b = Aabb {
        lo: [f64::INFINITY; 3],
        hi: [f64::NEG_INFINITY; 3],
    };
    for p in points {
        for (k, &v) in p.iter().enumerate() {
            b.lo[k] = min_f64(b.lo[k], v);
            b.hi[k] = max_f64(b.hi[k], v);
        }
    }
    b
}

fn show(fs: &[VisualFinding]) -> String {
    fs.iter()
        .map(|f| {
            format!(
                "  [{:?}] {} {} {}: {}\n",
                f.rule, f.part, f.file, f.path, f.message
            )
        })
        .collect()
}

/// A copy of collider mesh `k` as a static visual node `name`.
fn static_copy(scene: &GltfScene, k: usize, name: &str) -> MeshData {
    let mut m = scene.meshes[k].clone();
    m.name = name.into();
    m.extras = NodeExtras {
        collider: false,
        ..m.extras.clone()
    };
    m
}

/// Distance (mm) from `p` to triangle `t` (closest point, Ericson's
/// region test).
fn point_triangle(p: V3, t: [V3; 3]) -> f64 {
    let [a, b, c] = t;
    let (ab, ac, ap) = (sub(b, a), sub(c, a), sub(p, a));
    let (d1, d2) = (dot(ab, ap), dot(ac, ap));
    let len = |v: V3| dot(v, v).sqrt();
    if d1 <= 0.0 && d2 <= 0.0 {
        return len(ap);
    }
    let bp = sub(p, b);
    let (d3, d4) = (dot(ab, bp), dot(ac, bp));
    if d3 >= 0.0 && d4 <= d3 {
        return len(bp);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return len(sub(p, add(a, scale(ab, v))));
    }
    let cp = sub(p, c);
    let (d5, d6) = (dot(ab, cp), dot(ac, cp));
    if d6 >= 0.0 && d5 <= d6 {
        return len(cp);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return len(sub(p, add(a, scale(ac, w))));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return len(sub(p, add(b, scale(sub(c, b), w))));
    }
    let denom = 1.0 / (va + vb + vc);
    let (v, w) = (vb * denom, vc * denom);
    len(sub(p, add(a, add(scale(ab, v), scale(ac, w)))))
}

/// The non-collider nodes (names) drawn on the surface of the vertical
/// wall at `x` from `y0` to `y1`, `top` tall (mm), above flush: a triangle
/// within 0.5 mm of a sample of the wall's face (every 1 mm, 2 mm inside
/// its ends, at a quarter, half and nine tenths of its height).
fn drawn_over_wall(scene: &GltfScene, x: f64, y0: f64, y1: f64, top: f64) -> Vec<String> {
    let mut samples = Vec::new();
    let mut y = y0 + 2.0;
    while y <= y1 - 2.0 {
        for f in [0.25, 0.5, 0.9] {
            samples.push([x, y, top * f]);
        }
        y += 1.0;
    }
    let mut out: Vec<String> = scene
        .meshes
        .iter()
        .filter(|m| !m.extras.collider)
        .filter(|m| {
            let w = world_mm(m);
            m.indices.chunks_exact(3).any(|t| {
                let (Some(&a), Some(&b), Some(&c)) = (
                    w.get(t[0] as usize),
                    w.get(t[1] as usize),
                    w.get(t[2] as usize),
                ) else {
                    return false;
                };
                [a, b, c].iter().any(|p| p[2] > f64::from(FLUSH_MM))
                    && samples.iter().any(|&p| point_triangle(p, [a, b, c]) <= 0.5)
            })
        })
        .map(|m| m.name.clone())
        .collect();
    out.sort();
    out.dedup();
    out
}

/// Asserts the acceptance criterion for gate `walls[16]` on `scene`
/// (collider `walls[16]` at x = gate_x, y = 930..1000 mm): no static
/// visual, exactly one `mech:walls[16].flap` (the only node drawn above
/// flush over the wall), its bounds the collider's within 0.1 mm.
fn assert_gate_wall_drawn_once(scene: &GltfScene, gate_x: f64, what: &str) {
    assert!(
        static_visuals(scene, 16).is_empty(),
        "{what}: a static visual of the gate-bound wall"
    );
    let flaps = nodes(scene, "mech:walls[16].flap");
    assert_eq!(flaps.len(), 1, "{what}: one moving flap");
    let collider = nodes(scene, "walls[16]");
    assert_eq!(collider.len(), 1, "{what}");
    let top = bounds_mm(&world_mm(collider[0])).hi[2];
    assert_eq!(
        drawn_over_wall(scene, gate_x, 930.0, 1000.0, top),
        vec!["mech:walls[16].flap".to_owned()],
        "{what}: the drawn nodes over the gate-bound wall"
    );
    assert!(collider[0].extras.collider, "{what}");
    let (c, f) = (
        bounds_mm(&world_mm(collider[0])),
        bounds_mm(&world_mm(flaps[0])),
    );
    for k in 0..3 {
        assert!(
            (c.lo[k] - f.lo[k]).abs() <= FOOT_MM && (c.hi[k] - f.hi[k]).abs() <= FOOT_MM,
            "{what}: flap {f:?} vs collider {c:?}"
        );
    }
    // The bracket is flush hardware, not a drawing of the wall.
    for p in node_vertices(scene, "visual:mech:walls[16]#bracket") {
        assert!(p[2] <= f64::from(FLUSH_MM) + 1e-3, "{what}: bracket {p:?}");
    }
}

// ------------------------------------------------------------------ generator

/// REQ-VIS-002 (#281 deliverable 1 and 2, Feature-Lab-shaped fixture): the
/// gate-bound wall `walls[16]` has no `visual:` node and exactly one drawn
/// node, the moving `mech:walls[16].flap`; the collider `walls[16]` is
/// byte-for-byte the one generated without the mech; every other wall
/// keeps its visual; the bundle validates clean.
#[test]
fn req_vis_002_gate_bound_wall_is_drawn_only_by_its_flap() {
    let l = layout_with(17);
    let (_, ta, a) = build(&l, vec![bound_mech(16, MechKind::Gate)], "gate");
    let (_, _, b) = build(&l, Vec::new(), "nogate");
    assert_gate_wall_drawn_once(&a, 470.0, "fixture");
    assert_eq!(static_visuals(&b, 16).len(), 1, "unbound: drawn statically");
    // The collider is unchanged (every byte the loader exposes).
    let (ca, cb) = (nodes(&a, "walls[16]")[0], nodes(&b, "walls[16]")[0]);
    assert_eq!(ca, cb);
    assert_eq!(node_digest(&a, ca), node_digest(&b, cb));
    // Every collider node and its order is unchanged.
    let colliders = |s: &GltfScene| -> Vec<(String, u64)> {
        s.meshes
            .iter()
            .filter(|m| m.extras.collider)
            .map(|m| (m.name.clone(), node_digest(s, m)))
            .collect()
    };
    assert_eq!(colliders(&a), colliders(&b));
    for i in (0..17).filter(|&i| i != 16) {
        assert_eq!(
            static_visuals(&a, i).len(),
            1,
            "walls[{i}] keeps its visual"
        );
    }
    let r = validate_visuals(&ta, &a);
    assert!(r.errors.is_empty(), "{}", show(&r.errors));
}

/// REQ-VIS-002 acceptance on the shipped Feature Lab sources (read-only):
/// its gate-bound wall `walls[16]` has exactly one drawn node, the gate's
/// moving flap.
#[test]
fn req_vis_002_feature_lab_gate_wall_has_one_drawn_node() {
    let (l, t) = shipped("feature_lab");
    let g = gen_ok(&l, &t);
    let scene = scene_of(&g.glb, "feature_lab");
    assert_gate_wall_drawn_once(&scene, 540.0, "feature_lab");
}

/// REQ-VIS-001 (#281 deliverable 1 and 3): a diverter whose id is a wall's
/// (`walls[N]`, only the bare collider: the active state, disabled at
/// rest) has no static visual and a flush moving `blade`; the bundle
/// validates clean.
#[test]
fn req_vis_001_diverter_bound_wall_has_a_flush_blade() {
    let l = layout_with(6);
    let (g, t, s) = build(&l, vec![bound_mech(4, MechKind::Diverter)], "div");
    assert!(static_visuals(&s, 4).is_empty(), "{:?}", names(&s));
    assert_eq!(nodes(&s, "mech:walls[4].blade").len(), 1);
    for n in s.meshes.iter().filter(|m| is_node_of(&m.name, "walls[4]")) {
        for p in world_mm(n) {
            assert!(p[2] <= f64::from(FLUSH_MM) + 1e-3, "{} {p:?}", n.name);
        }
    }
    assert_eq!(
        drawn_over_wall(&s, f64::from(wall_centre(4)[0]), 100.0, 170.0, 28.0),
        Vec::<String>::new(),
        "nothing above flush where the ball passes at rest"
    );
    let r = validate_visuals(&t, &s);
    assert!(r.errors.is_empty(), "{}", show(&r.errors));
    assert!(nodes(&s, "walls[4]")[0].extras.collider);
    assert!(g.table_toml.contains("walls[4]"));
}

/// R11 / #281 deliverable 5: odd manifests never panic the generator or
/// the validator: a gate whose id matches no node (flush flap), two mechs
/// binding one wall (each draws it; no static visual), a backbox-named
/// mech.
#[test]
fn odd_mech_bindings_never_panic() {
    let l = layout_with(6);
    let (_, t, s) = build(
        &l,
        vec![
            mech("walls[99]", MechKind::Gate, [100.0, 500.0, 0.0]),
            bound_mech(2, MechKind::Gate),
        ],
        "odd",
    );
    let r = validate_visuals(&t, &s);
    assert!(r.errors.is_empty(), "{}", show(&r.errors));
    for p in node_vertices(&s, "mech:walls[99].flap") {
        assert!(p[2] <= f64::from(FLUSH_MM) + 1e-3);
    }
    // Two mechs binding one wall: generated without panic; a gate and a
    // diverter of the same id bind it, neither draws it statically.
    let both = vec![
        bound_mech(3, MechKind::Gate),
        bound_mech(3, MechKind::Diverter),
    ];
    let g = gen_ok(&l, &table_with(both.clone(), Vec::new()));
    let s2 = scene_of(&g.glb, "both");
    assert!(static_visuals(&s2, 3).is_empty());
    // The validator on that scene, with the loaded table's mechs replaced.
    let mut t2 = t.clone();
    t2.manifest.mechs = both;
    let _ = validate_visuals(&t2, &s2);
}

// ------------------------------------------------------------------ validator

/// REQ-VIS-001 / REQ-VIS-002 (#281 deliverable 4a, 4b): a static visual
/// re-added for the gate-bound wall is exactly one ColliderVisualMismatch
/// (part `walls[16]`, the glb, `meshes[k]` of that node, the message naming
/// the node, the mech and its kind, "drawn by the mech"), one more for a
/// detail; without it there is no finding, in particular no
/// UndrawnCollider for `walls[16]`.
#[test]
fn req_vis_001_static_visual_of_a_gate_bound_wall_is_flagged() {
    let l = layout_with(17);
    let (_, t, s) = build(&l, vec![bound_mech(16, MechKind::Gate)], "flag");
    let r = validate_visuals(&t, &s);
    assert!(r.errors.is_empty(), "{}", show(&r.errors));
    let ci = index_of(&s, "walls[16]");
    let mut bad = s.clone();
    bad.meshes.push(static_copy(&s, ci, "visual:walls[16]"));
    let k = bad.meshes.len() - 1;
    let r = validate_visuals(&t, &bad);
    assert_eq!(r.errors.len(), 1, "{}", show(&r.errors));
    let f = &r.errors[0];
    assert_eq!(f.rule, VisualRule::ColliderVisualMismatch);
    assert_eq!(f.part, "walls[16]");
    assert_eq!(f.file, t.manifest.meta.playfield_mesh);
    assert_eq!(f.path, format!("meshes[{k}]"));
    for word in [
        "`visual:walls[16]`",
        "`walls[16]`",
        "gate",
        "drawn by the mech",
    ] {
        assert!(f.message.contains(word), "{word}: {}", f.message);
    }
    // A detail is one more finding, on its own node.
    bad.meshes
        .push(static_copy(&s, ci, "visual:walls[16]#trim"));
    let r = validate_visuals(&t, &bad);
    assert_eq!(r.errors.len(), 2, "{}", show(&r.errors));
    let paths: Vec<&str> = r.errors.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(
        paths,
        vec![format!("meshes[{k}]"), format!("meshes[{}]", k + 1)]
    );
    assert!(r.errors[1].message.contains("visual:walls[16]#trim"));
    assert!(
        r.errors
            .iter()
            .all(|f| f.rule == VisualRule::ColliderVisualMismatch && f.part == "walls[16]")
    );
}

/// REQ-VIS-001 (#281 deliverable 4a): the same for a diverter (message
/// names the diverter); an unbound wall without its visual is still an
/// UndrawnCollider; a bound wall whose mech has no node at all is reported
/// once, as the mech.
#[test]
fn req_vis_001_undrawn_rules_for_bound_and_unbound_walls() {
    let l = layout_with(6);
    let (_, t, s) = build(&l, vec![bound_mech(4, MechKind::Diverter)], "undrawn");
    let mut bad = s.clone();
    bad.meshes
        .push(static_copy(&s, index_of(&s, "walls[4]"), "visual:walls[4]"));
    let r = validate_visuals(&t, &bad);
    assert_eq!(r.errors.len(), 1, "{}", show(&r.errors));
    assert!(r.errors[0].message.contains("diverter"));
    assert!(r.errors[0].message.contains("`walls[4]`"));
    // Unbound wall without its visual.
    let mut bad = s.clone();
    bad.meshes.retain(|m| m.name != "visual:walls[3]");
    let r = validate_visuals(&t, &bad);
    assert_eq!(r.errors.len(), 1, "{}", show(&r.errors));
    assert_eq!(r.errors[0].rule, VisualRule::UndrawnCollider);
    assert_eq!(r.errors[0].part, "walls[3]");
    // The diverter's nodes all removed: the wall is undrawn, reported once,
    // as the mech (`mechs[0]`), not a second time as `walls[4]`.
    let mut bad = s.clone();
    bad.meshes.retain(|m| !is_node_of(&m.name, "walls[4]"));
    let r = validate_visuals(&t, &bad);
    assert_eq!(r.errors.len(), 1, "{}", show(&r.errors));
    assert_eq!(
        (
            r.errors[0].rule,
            r.errors[0].part.as_str(),
            r.errors[0].path.as_str()
        ),
        (VisualRule::UndrawnCollider, "mech:walls[4]", "mechs[0]")
    );
}

/// #281 deliverable 5: a mech id that is a prefix of another wall's
/// (`walls[1]` vs `walls[10]`, `walls[11]`) binds only its own wall, in
/// the generator and the validator.
#[test]
fn req_vis_001_mech_id_prefix_binds_only_its_wall() {
    let l = layout_with(12);
    let (_, t, s) = build(&l, vec![bound_mech(1, MechKind::Gate)], "prefix");
    assert!(static_visuals(&s, 1).is_empty());
    assert_eq!(static_visuals(&s, 10).len(), 1);
    assert_eq!(static_visuals(&s, 11).len(), 1);
    let r = validate_visuals(&t, &s);
    assert!(r.errors.is_empty(), "{}", show(&r.errors));
    let mut bad = s.clone();
    bad.meshes.retain(|m| m.name != "visual:walls[10]");
    let r = validate_visuals(&t, &bad);
    assert_eq!(r.errors.len(), 1, "{}", show(&r.errors));
    assert_eq!(
        (r.errors[0].rule, r.errors[0].part.as_str()),
        (VisualRule::UndrawnCollider, "walls[10]")
    );
    let mut bad = s.clone();
    bad.meshes
        .push(static_copy(&s, index_of(&s, "walls[1]"), "visual:walls[1]"));
    let r = validate_visuals(&t, &bad);
    assert_eq!(r.errors.len(), 1, "{}", show(&r.errors));
    assert_eq!(r.errors[0].part, "walls[1]");
}

/// REQ-VIS-006 (#281 deliverable 4d): a deck passing low over a
/// gate-bound wall is still a DrawnPassThrough (the flap draws the wall
/// at rest), though the wall has no `visual:` node.
#[test]
fn req_vis_006_pass_through_still_checks_a_mech_bound_wall() {
    let l = layout_with(17);
    let (_, t, s) = build(&l, vec![bound_mech(16, MechKind::Gate)], "pass");
    // A layer-1 deck 5 mm over the 28 mm wall: far below top + one ball.
    let deck = MeshData {
        name: "decks[9]".into(),
        positions: vec![
            [0.45, 0.94, 0.033],
            [0.49, 0.94, 0.033],
            [0.47, 0.99, 0.033],
        ],
        normals: vec![[0.0, 0.0, 1.0]; 3],
        uvs: Vec::new(),
        indices: vec![0, 1, 2],
        material: None,
        transform: s.meshes[0].transform,
        extras: NodeExtras {
            collider: true,
            collision_layer: Some(1),
            ..NodeExtras::default()
        },
    };
    let mut bad = s.clone();
    bad.meshes.push(deck);
    let r = validate_visuals(&t, &bad);
    let pass: Vec<&VisualFinding> = r
        .errors
        .iter()
        .filter(|f| f.rule == VisualRule::DrawnPassThrough)
        .collect();
    assert_eq!(pass.len(), 1, "{}", show(&r.errors));
    assert_eq!(pass[0].part, "decks[9]");
    assert!(
        pass[0].message.contains("`walls[16]`"),
        "{}",
        pass[0].message
    );
    // With the gate's nodes gone the wall is undrawn, so not checked.
    bad.meshes.retain(|m| !is_node_of(&m.name, "walls[16]"));
    let r = validate_visuals(&t, &bad);
    assert!(
        r.errors
            .iter()
            .all(|f| f.rule != VisualRule::DrawnPassThrough),
        "{}",
        show(&r.errors)
    );
}

// ------------------------------------------------------------------ properties

fn assignment() -> impl Strategy<Value = (usize, Vec<Option<bool>>)> {
    (2usize..10).prop_flat_map(|n| {
        (
            Just(n),
            proptest::collection::vec(
                prop_oneof![
                    2 => Just(None),
                    1 => Just(Some(true)),
                    1 => Just(Some(false)),
                ],
                n,
            ),
        )
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(12))]

    /// REQ-VIS-001 / REQ-VIS-002 (#281) over random wall counts and
    /// gate / diverter placements: no bound wall has both a static visual
    /// and its mech's node, every unbound wall keeps its visual, each mech
    /// has exactly one moving node, generation is byte-deterministic and
    /// the bundle validates clean.
    #[test]
    fn bound_walls_are_never_drawn_twice((n, kinds) in assignment()) {
        let l = layout_with(n);
        let mechs: Vec<MechDef> = kinds
            .iter()
            .enumerate()
            .skip(1)
            .filter_map(|(i, k)| {
                k.map(|gate| {
                    bound_mech(i, if gate { MechKind::Gate } else { MechKind::Diverter })
                })
            })
            .collect();
        let table = table_with(mechs.clone(), Vec::new());
        let a = gen_ok(&l, &table);
        let b = gen_ok(&l, &table);
        prop_assert!(a.glb == b.glb, "glb differs between runs");
        prop_assert_eq!(&a.table_toml, &b.table_toml);
        let bundle = Bundle::with(&a, "prop");
        let (t, s) = bundle.load();
        for i in 0..n {
            let bound = mechs.iter().find(|m| m.id == format!("walls[{i}]"));
            match bound {
                Some(m) => {
                    prop_assert!(static_visuals(&s, i).is_empty(), "walls[{}]", i);
                    let part = if m.kind == MechKind::Gate { "flap" } else { "blade" };
                    prop_assert_eq!(nodes(&s, &format!("mech:walls[{i}].{part}")).len(), 1);
                }
                None => prop_assert_eq!(static_visuals(&s, i).len(), 1, "walls[{}]", i),
            }
        }
        let r = validate_visuals(&t, &s);
        prop_assert!(r.errors.is_empty(), "{}", show(&r.errors));
    }
}

/// The gate fixture's loaded table and scene (once).
fn gate_fixture() -> &'static (LoadedTable, GltfScene, Vec<u8>) {
    static F: std::sync::OnceLock<(LoadedTable, GltfScene, Vec<u8>)> = std::sync::OnceLock::new();
    F.get_or_init(|| {
        let l = layout_with(17);
        let (g, t, s) = build(
            &l,
            vec![
                bound_mech(16, MechKind::Gate),
                bound_mech(3, MechKind::Diverter),
            ],
            "mutate",
        );
        (t, s, g.glb)
    })
}

fn name_pool() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("visual:walls[16]".to_owned()),
        Just("visual:walls[16]#x".to_owned()),
        Just("walls[16]".to_owned()),
        Just("walls[16].on".to_owned()),
        Just("walls[3].off".to_owned()),
        Just("mech:walls[16].flap".to_owned()),
        Just("mech:walls[3].blade".to_owned()),
        Just("visual:walls[3]".to_owned()),
        Just("walls[1]".to_owned()),
        Just("visual:mech:walls[16]#bracket".to_owned()),
        "[a-z:#.\\[\\]0-9]{0,12}",
    ]
}

#[derive(Clone, Debug)]
enum Op {
    Rename(usize, String),
    Collider(usize),
    Layer(usize, u8),
    Point(usize, usize, f32),
    Index(usize, u32),
    Truncate(usize),
    Duplicate(usize),
    Remove(usize),
    MechKind(usize, bool),
    MechId(usize, String),
}

fn op() -> impl Strategy<Value = Op> {
    let f = prop_oneof![
        Just(f32::NAN),
        Just(f32::INFINITY),
        Just(-1.0e30f32),
        Just(0.0f32),
        -2.0f32..2.0,
    ];
    prop_oneof![
        (any::<usize>(), name_pool()).prop_map(|(i, n)| Op::Rename(i, n)),
        any::<usize>().prop_map(Op::Collider),
        (any::<usize>(), any::<u8>()).prop_map(|(i, l)| Op::Layer(i, l)),
        (any::<usize>(), any::<usize>(), f).prop_map(|(i, k, v)| Op::Point(i, k, v)),
        (any::<usize>(), any::<u32>()).prop_map(|(i, v)| Op::Index(i, v)),
        any::<usize>().prop_map(Op::Truncate),
        any::<usize>().prop_map(Op::Duplicate),
        any::<usize>().prop_map(Op::Remove),
        (any::<usize>(), any::<bool>()).prop_map(|(i, g)| Op::MechKind(i, g)),
        (any::<usize>(), name_pool()).prop_map(|(i, n)| Op::MechId(i, n)),
    ]
}

fn apply(t: &mut LoadedTable, s: &mut GltfScene, op: Op) {
    let n = s.meshes.len();
    if n == 0 {
        return;
    }
    match op {
        Op::Rename(i, name) => s.meshes[i % n].name = name,
        Op::Collider(i) => s.meshes[i % n].extras.collider ^= true,
        Op::Layer(i, l) => s.meshes[i % n].extras.collision_layer = Some(l),
        Op::Point(i, k, v) => {
            let m = &mut s.meshes[i % n];
            if !m.positions.is_empty() {
                let p = k % m.positions.len();
                m.positions[p][k % 3] = v;
            }
        }
        Op::Index(i, v) => {
            let m = &mut s.meshes[i % n];
            if !m.indices.is_empty() {
                let k = v as usize % m.indices.len();
                m.indices[k] = v;
            }
        }
        Op::Truncate(i) => {
            let m = &mut s.meshes[i % n];
            let keep = m.indices.len() / 2 + 1;
            m.indices.truncate(keep);
        }
        Op::Duplicate(i) => {
            let m = s.meshes[i % n].clone();
            s.meshes.push(m);
        }
        Op::Remove(i) => {
            s.meshes.remove(i % n);
        }
        Op::MechKind(i, gate) => {
            let len = t.manifest.mechs.len().max(1);
            if let Some(m) = t.manifest.mechs.get_mut(i % len) {
                m.kind = if gate {
                    MechKind::Gate
                } else {
                    MechKind::Diverter
                };
            }
        }
        Op::MechId(i, id) => {
            let len = t.manifest.mechs.len().max(1);
            if let Some(m) = t.manifest.mechs.get_mut(i % len) {
                m.id = id;
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(96))]

    /// R11 (#281 deliverable 5): `validate_visuals` never panics on a
    /// mutated scene and manifest (renamed, duplicated, removed nodes,
    /// flipped collider flags, broken geometry and indices, mech ids and
    /// kinds changed).
    #[test]
    fn validator_survives_mutated_scenes(ops in proptest::collection::vec(op(), 1..12)) {
        let (t0, s0, _) = gate_fixture();
        let (mut t, mut s) = (t0.clone(), s0.clone());
        for o in ops {
            apply(&mut t, &mut s, o);
        }
        let _ = validate_visuals(&t, &s);
    }

    /// R11: bounded random byte flips of the gate fixture's glb never
    /// panic the loader or the validator.
    #[test]
    fn validator_survives_flipped_glb_bytes(
        flips in proptest::collection::vec((any::<usize>(), any::<u8>()), 1..16),
    ) {
        let (t, _, glb) = gate_fixture();
        let mut bytes = glb.clone();
        for (at, x) in flips {
            let k = at % bytes.len();
            bytes[k] ^= x.max(1);
        }
        if let Ok(s) = try_scene_of(&bytes, "flip") {
            let _ = validate_visuals(t, &s);
        }
    }
}
