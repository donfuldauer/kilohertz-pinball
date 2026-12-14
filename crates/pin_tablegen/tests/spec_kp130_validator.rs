//! REQ-VIS-001 / REQ-VIS-006 (SPEC §7.4, issue #281, KP-130), Independent
//! Tester, black box. O3: `validate_visuals` / `validate_bundle` on a
//! generated table with gate- or diverter-bound walls: clean when fresh; a
//! static `visual:walls[N]` (or `#detail`) added for a mech-bound wall is
//! one ColliderVisualMismatch per node naming the node, the mech and "drawn
//! by the mech"; the same on an unbound wall is the normal drawing; an
//! unbound wall without its visual is still one UndrawnCollider; the mech
//! id binds by whole name (`walls[1]` never binds `walls[10]`); a bound
//! wall is not UndrawnCollider.

#[path = "spec_kp130_common.rs"]
mod kp;

use kp::*;
use pin_assets::{GltfScene, LoadedTable};
use pin_core::schema::table::MechKind;
use pin_tablegen::parts::{VisualRule, validate_bundle, validate_visuals};

const N: usize = 14;
const KINDS: [MechKind; 2] = [MechKind::Gate, MechKind::Diverter];
/// (bound wall, unbound wall) pairs; includes the 1 / 10 prefix pair.
const PAIRS: [(usize, usize); 4] = [(1, 10), (10, 1), (5, 6), (13, 2)];

fn fixture(
    kinds: &[(usize, MechKind)],
) -> (
    Bundle,
    pin_tablegen::layout::GeneratedTable,
    LoadedTable,
    GltfScene,
) {
    let g = gen_n(N, kinds.iter().map(|&(w, k)| wall_mech(w, k)).collect());
    let (b, t, s) = loaded(&g, "val");
    (b, g, t, s)
}

fn is(rule: &VisualRule, want: &str) -> bool {
    format!("{rule:?}") == want
}

/// REQ-VIS-001: a freshly generated table with a gate- or diverter-bound
/// wall: no finding (neither UndrawnCollider nor ColliderVisualMismatch), in
/// memory and as a bundle; the bound wall has no static drawing.
#[test]
fn req_vis_001_fresh_table_with_bound_walls_is_clean() {
    let (b0, _g0, t0, s0) = fixture(&[]);
    assert_clean("baseline", &validate_visuals(&t0, &s0));
    drop(b0);
    for kind in KINDS {
        for (w, _) in PAIRS {
            let (b, _g, t, s) = fixture(&[(w, kind)]);
            let what = format!("{kind:?} on walls[{w}]");
            assert!(
                !has(&s, &format!("visual:walls[{w}]")),
                "{what}: static drawing kept"
            );
            assert_clean(&what, &validate_visuals(&t, &s));
            let r = validate_bundle(&b.vfs()).unwrap_or_else(|e| panic!("{what}: {e}"));
            assert_clean(&format!("{what} (bundle)"), &r);
        }
    }
    // Both kinds at once, on different walls.
    let (_b, _g, t, s) = fixture(&[(3, MechKind::Gate), (4, MechKind::Diverter)]);
    assert_clean("gate and diverter", &validate_visuals(&t, &s));
}

/// REQ-VIS-006: a static `visual:walls[N]` added for a mech-bound wall is
/// exactly one ColliderVisualMismatch (part, file, path, message).
#[test]
fn req_vis_006_static_drawing_of_a_mech_bound_wall_is_one_mismatch() {
    for kind in KINDS {
        for (w, _) in PAIRS {
            let (_b, _g, t, s) = fixture(&[(w, kind)]);
            let id = format!("walls[{w}]");
            let name = format!("visual:{id}");
            let src = nodes(&s, &id)[0].clone();
            let k = s.meshes.len();
            let mut bad = s.clone();
            bad.meshes.push(drawing_copy(&src, &name));
            let r = validate_visuals(&t, &bad);
            let f = findings(&r);
            let what = format!("{kind:?} on {id}");
            assert_eq!(f.len(), 1, "{what}:\n{}", dump(&f));
            let f = f[0];
            assert!(
                is(&f.rule, "ColliderVisualMismatch"),
                "{what}: rule {:?}",
                f.rule
            );
            assert_eq!(f.part, id, "{what}: part");
            assert_eq!(f.file, t.manifest.meta.playfield_mesh, "{what}: file");
            assert_eq!(f.path, format!("meshes[{k}]"), "{what}: path");
            assert!(
                f.message.contains(&name),
                "{what}: message names the node: {}",
                f.message
            );
            assert!(
                f.message.contains(&id),
                "{what}: message names the mech: {}",
                f.message
            );
            assert!(
                f.message.contains("drawn by the mech"),
                "{what}: message: {}",
                f.message
            );
            assert!(
                !r.is_ok() || !r.warnings.is_empty(),
                "{what}: report not clean"
            );
        }
    }
}

/// REQ-VIS-006: one finding per offending static node: an added
/// `visual:walls[N]#x` detail gives a second finding, at its own index.
#[test]
fn req_vis_006_one_mismatch_per_static_node() {
    for kind in KINDS {
        let w = 7;
        let (_b, _g, t, s) = fixture(&[(w, kind)]);
        let id = format!("walls[{w}]");
        let src = nodes(&s, &id)[0].clone();
        let k = s.meshes.len();
        let mut bad = s.clone();
        bad.meshes.push(drawing_copy(&src, &format!("visual:{id}")));
        bad.meshes
            .push(drawing_copy(&src, &format!("visual:{id}#x")));
        let r = validate_visuals(&t, &bad);
        let f = findings(&r);
        assert_eq!(f.len(), 2, "{kind:?}:\n{}", dump(&f));
        let mut paths: Vec<&str> = f.iter().map(|x| x.path.as_str()).collect();
        paths.sort_unstable();
        let mut want = [format!("meshes[{k}]"), format!("meshes[{}]", k + 1)];
        want.sort();
        assert_eq!(paths, want.iter().map(String::as_str).collect::<Vec<_>>());
        for x in &f {
            assert!(is(&x.rule, "ColliderVisualMismatch"), "{:?}", x.rule);
            assert_eq!(x.part, id);
            assert!(x.message.contains("drawn by the mech") && x.message.contains(&id));
        }
        assert!(
            f.iter()
                .any(|x| x.message.contains(&format!("visual:{id}#x")))
        );
    }
}

/// REQ-VIS-001: the same added `visual:walls[M]` on a wall that is not
/// mech-bound is the normal drawing: no ColliderVisualMismatch.
#[test]
fn req_vis_001_static_drawing_of_an_unbound_wall_is_not_a_mismatch() {
    for kind in KINDS {
        for (w, m) in PAIRS {
            let (_b, _g, t, s) = fixture(&[(w, kind)]);
            let src = nodes(&s, &format!("walls[{m}]"))[0].clone();
            let name = format!("visual:walls[{m}]");
            // Added beside the generated drawing.
            let mut dup = s.clone();
            dup.meshes.push(drawing_copy(&src, &name));
            let r = validate_visuals(&t, &dup);
            let f = findings(&r)
                .into_iter()
                .filter(|x| is(&x.rule, "ColliderVisualMismatch"))
                .collect::<Vec<_>>();
            assert!(
                f.is_empty(),
                "{kind:?} on walls[{w}], added to walls[{m}]:\n{}",
                dump(&f)
            );
            // Replacing the generated drawing.
            let mut swapped = s.clone();
            swapped.meshes.retain(|x| x.name != name);
            swapped.meshes.push(drawing_copy(&src, &name));
            let r = validate_visuals(&t, &swapped);
            let f = findings(&r);
            assert!(
                f.is_empty(),
                "{kind:?} on walls[{w}], swapped on walls[{m}]:\n{}",
                dump(&f)
            );
        }
    }
}

/// REQ-VIS-001: an unbound wall whose `visual:walls[M]` is removed is still
/// exactly one UndrawnCollider for `walls[M]`, beside a bound wall.
#[test]
fn req_vis_001_unbound_wall_without_drawing_is_one_undrawn_collider() {
    for kind in KINDS {
        for (w, m) in PAIRS {
            let (_b, _g, t, s) = fixture(&[(w, kind)]);
            let name = format!("visual:walls[{m}]");
            let mut bad = s.clone();
            bad.meshes.retain(|x| x.name != name);
            assert!(
                bad.meshes.len() < s.meshes.len(),
                "precondition: {name} existed"
            );
            let r = validate_visuals(&t, &bad);
            let f = findings(&r);
            let what = format!("{kind:?} on walls[{w}], {name} removed");
            assert_eq!(f.len(), 1, "{what}:\n{}", dump(&f));
            assert!(is(&f[0].rule, "UndrawnCollider"), "{what}: {:?}", f[0].rule);
            assert_eq!(f[0].part, format!("walls[{m}]"), "{what}: part");
        }
    }
}

/// REQ-VIS-001: prefix safety: a mech `walls[1]` does not bind `walls[10]`
/// (and `walls[10]` does not bind `walls[1]`): the unbound wall keeps its
/// drawing, has no finding, and loses it only to an UndrawnCollider.
#[test]
fn req_vis_001_mech_id_binds_by_whole_name() {
    for kind in KINDS {
        for (bound, other) in [(1usize, 10usize), (10, 1)] {
            let (_b, _g, t, s) = fixture(&[(bound, kind)]);
            let keep = format!("visual:walls[{other}]");
            assert!(has(&s, &keep), "{kind:?} on walls[{bound}]: `{keep}` kept");
            assert!(!has(&s, &format!("visual:walls[{bound}]")));
            assert_clean("prefix pair", &validate_visuals(&t, &s));
            // Its drawing, taken away, is reported (so it is not treated as bound).
            let mut bad = s.clone();
            bad.meshes.retain(|x| x.name != keep);
            let f = findings(&validate_visuals(&t, &bad)).len();
            assert_eq!(f, 1, "{kind:?} on walls[{bound}]: `{keep}` removed");
        }
    }
}

/// REQ-VIS-001: a gate- or diverter-bound wall is not an UndrawnCollider
/// although it has no `visual:walls[N]`; removing its mech drawing is
/// (the mech is then undrawn).
#[test]
fn req_vis_001_bound_wall_is_drawn_by_the_mech_alone() {
    for kind in KINDS {
        let w = 5;
        let (_b, _g, t, s) = fixture(&[(w, kind)]);
        let id = format!("walls[{w}]");
        assert!(!s.meshes.iter().any(|m| is_wall_drawing(&m.name, w)));
        let r = validate_visuals(&t, &s);
        assert!(
            !findings(&r)
                .iter()
                .any(|f| is(&f.rule, "UndrawnCollider") && f.part == id),
            "{kind:?}: {id} reported undrawn"
        );
        let mut gone = s.clone();
        gone.meshes.retain(|m| !is_node_of(&m.name, &id));
        assert!(
            !findings(&validate_visuals(&t, &gone)).is_empty(),
            "{kind:?}: removing the mech drawing is not reported"
        );
    }
}
