//! REQ-VIS-001 / REQ-VIS-002 / REQ-VIS-006 (SPEC §7.4, issue #281, KP-130),
//! Independent Tester, black box. O1 and O4: a layout wall that is the
//! collider of a gate or diverter mech is drawn only by the mech's moving
//! node: no `visual:walls[N]` / `visual:walls[N]#..`, exactly one
//! `mech:walls[N].flap` / `.blade` (moving, not a collider, `visual_of` =
//! `mech:walls[N]`), the collider unchanged, other walls keep their drawing;
//! the gate flap equals the wall; a diverter bound to its bare wall draws a
//! flush blade; the Feature-Lab-shaped case.

#[path = "spec_kp130_common.rs"]
mod kp;

use kp::*;
use pin_core::schema::table::MechKind;
use pin_tablegen::parts::{FLUSH_MM, MECH_FOOTPRINT_TOLERANCE_MM};

const KINDS: [(MechKind, &str); 2] = [(MechKind::Gate, "flap"), (MechKind::Diverter, "blade")];
const WALL_COUNTS: [usize; 3] = [4, 12, 20];

/// The (wall count, wall index) sweep.
fn sweep() -> Vec<(usize, usize)> {
    let mut v = Vec::new();
    for n in WALL_COUNTS {
        for w in [1, 2, n / 2, n - 1] {
            if !v.contains(&(n, w)) {
                v.push((n, w));
            }
        }
    }
    v
}

/// REQ-VIS-002: a gate- or diverter-bound wall has exactly one drawn
/// moving node, no static drawing, an unchanged collider, and every other
/// wall keeps its drawing.
#[test]
fn req_vis_002_gate_bound_wall_has_only_the_moving_node() {
    let mut bad = Vec::new();
    for (n, w) in sweep() {
        let base = gen_n(n, vec![]);
        let (_b0, _t0, s0) = loaded(&base, "wo_base");
        assert!(
            has(&s0, &format!("visual:walls[{w}]")),
            "precondition: unbound wall {w} has its visual"
        );
        for (kind, part) in KINDS {
            let id = format!("walls[{w}]");
            let g = gen_n(n, vec![wall_mech(w, kind)]);
            let (_b, _t, s) = loaded(&g, "wo");
            let tag = format!("{n} walls, {kind:?} on {id}");
            if node_vertices(&s, &id) != node_vertices(&s0, &id) || !has(&s, &id) {
                bad.push(format!("{tag}: collider `{id}` changed or missing"));
            }
            let drawn: Vec<&str> = s
                .meshes
                .iter()
                .map(|m| m.name.as_str())
                .filter(|m| is_wall_drawing(m, w) || m.starts_with(&format!("visual:{id}")))
                .collect();
            if !drawn.is_empty() {
                bad.push(format!("{tag}: static drawing remains: {drawn:?}"));
            }
            let mover = moving_node(&id, part);
            let movers = nodes(&s, &mover);
            if movers.len() != 1 {
                bad.push(format!("{tag}: {} nodes named `{mover}`", movers.len()));
            } else if movers[0].extras.collider {
                bad.push(format!("{tag}: `{mover}` is a collider"));
            }
            let all_mover = s
                .meshes
                .iter()
                .filter(|m| m.name.starts_with(&format!("mech:{id}.")))
                .count();
            if all_mover != 1 {
                bad.push(format!("{tag}: {all_mover} nodes start `mech:{id}.`"));
            }
            let raw = raw_nodes(&g.glb);
            match raw.iter().find(|r| r.name == mover) {
                Some(r) if r.extra_str("visual_of") == Some(owner(&id).as_str()) => {}
                other => bad.push(format!("{tag}: visual_of of `{mover}`: {other:?}")),
            }
            for i in 0..n {
                if i == w {
                    continue;
                }
                let name = format!("visual:walls[{i}]");
                if has(&s0, &name) != has(&s, &name) {
                    bad.push(format!("{tag}: drawing of wall {i} changed"));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// REQ-VIS-001: a gate's flap equals the wall surface: its bounds equal the
/// wall collider's bounds within 0.1 mm.
#[test]
fn req_vis_001_gate_flap_equals_the_wall_collider() {
    let mut bad = Vec::new();
    for (n, w) in sweep() {
        let id = format!("walls[{w}]");
        let g = gen_n(n, vec![wall_mech(w, MechKind::Gate)]);
        let (_b, _t, s) = loaded(&g, "flap");
        let flap = bounds_of(&s, &moving_node(&id, "flap"));
        let wall = bounds_of(&s, &id);
        let e = flap.face_error(&wall);
        if e > MECH_FOOTPRINT_TOLERANCE_MM as f64 {
            bad.push(format!(
                "{n} walls, `{id}`: flap {flap:?} vs wall {wall:?}: {e} mm"
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// REQ-VIS-006: a diverter whose only bound collider is the bare wall draws
/// a flush blade: every vertex within FLUSH_MM above the mech's z, so no
/// blade stands in the ball's path.
#[test]
fn req_vis_006_diverter_on_a_bare_wall_draws_a_flush_blade() {
    assert!((FLUSH_MM - 0.5).abs() < 1e-6);
    let mut bad = Vec::new();
    for (n, w) in sweep() {
        let id = format!("walls[{w}]");
        let def = wall_mech(w, MechKind::Diverter);
        let z = f64::from(def.position.unwrap()[2]);
        let g = gen_n(n, vec![def]);
        let (_b, _t, s) = loaded(&g, "flush");
        let blade = node_vertices(&s, &moving_node(&id, "blade"));
        if blade.is_empty() {
            bad.push(format!("{n} walls, `{id}`: no blade"));
        }
        for v in &blade {
            if v[2] > z + f64::from(FLUSH_MM) + 1e-6 {
                bad.push(format!("{n} walls, `{id}`: blade vertex {v:?} above flush"));
                break;
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// REQ-VIS-002: the Feature-Lab-shaped case: >= 17 walls, a gate
/// `walls[16]` at the midpoint of wall 16: exactly one node starting
/// `mech:walls[16].` (the moving flap), zero `visual:walls[16]*`.
#[test]
fn req_vis_002_feature_lab_shaped_gate_wall_has_one_flap() {
    for n in [17usize, 20] {
        let g = gen_n(n, vec![wall_mech(16, MechKind::Gate)]);
        let (_b, _t, s) = loaded(&g, "fl");
        let movers: Vec<_> = s
            .meshes
            .iter()
            .filter(|m| m.name.starts_with("mech:walls[16]."))
            .collect();
        assert_eq!(movers.len(), 1, "{n} walls: nodes of the gate");
        assert_eq!(movers[0].name, "mech:walls[16].flap");
        assert!(!movers[0].extras.collider);
        let stat: Vec<&str> = s
            .meshes
            .iter()
            .map(|m| m.name.as_str())
            .filter(|m| m.starts_with("visual:walls[16]"))
            .collect();
        assert!(stat.is_empty(), "{n} walls: static drawing {stat:?}");
        assert!(has(&s, "walls[16]"), "collider kept");
        for i in (0..n).filter(|&i| i != 16) {
            assert!(has(&s, &format!("visual:walls[{i}]")), "wall {i} drawn");
        }
    }
}

/// REQ-VIS-002 (issue #281 acceptance 1): the shipped Feature Lab table
/// (read-only): its gate-bound wall `walls[16]` has exactly one drawn node,
/// the gate's moving flap.
#[test]
fn req_vis_002_shipped_feature_lab_gate_wall_has_one_flap() {
    let (lay, table) = shipped("feature_lab");
    let g = gen_ok(&lay, &table);
    let s = scene_of(&g.glb, "fl_shipped");
    let drawn: Vec<&str> = s
        .meshes
        .iter()
        .map(|m| m.name.as_str())
        .filter(|m| m.starts_with("mech:walls[16].") || m.starts_with("visual:walls[16]"))
        .collect();
    assert_eq!(
        drawn,
        vec!["mech:walls[16].flap"],
        "drawn nodes of walls[16]"
    );
}

/// REQ-VIS-001: a generated table is deterministic (R3) with gate- and
/// diverter-bound walls: two runs give identical glb bytes and table text.
#[test]
fn req_vis_001_generation_with_bound_walls_is_deterministic() {
    for (n, w) in sweep() {
        for (kind, _) in KINDS {
            let a = gen_n(n, vec![wall_mech(w, kind)]);
            let b = gen_n(n, vec![wall_mech(w, kind)]);
            assert_eq!(a.glb, b.glb, "{n} walls, {kind:?} on walls[{w}]");
            assert_eq!(a.table_toml, b.table_toml);
        }
    }
}
