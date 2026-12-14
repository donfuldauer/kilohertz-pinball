//! REQ-VIS-006 (SPEC §7.4, issue #107 brief requirement 5: NODE-NAMING
//! CONTRACT 5 and 7), Independent Tester, black box, as invariants (no
//! exact positions):
//!
//! * every wireform support (`visual:<id>#support<k>`) that reaches below
//!   one ball diameter above the playfield has its plan footprint inside
//!   the plan footprint of a layer-0 `walls[i]` / `posts[i]` collider
//!   grown by 0.5 mm, or outside the playfield rectangle;
//! * every GI bulb and flasher dome either has its footprint inside such a
//!   wall or post footprint, or tops out at most 0.5 mm above the
//!   playfield;
//! * `visual:apron` and `visual:trough_cover` (when present) are finite,
//!   at most `FLUSH_MM` = 0.5 mm above the playfield wherever they are
//!   over the playfield rectangle (or below it), and have no vertex
//!   under a ball that can reach it: the region is the flood fill of the
//!   ball centre's free space (a ball radius from every layer-0 wall,
//!   post, lane rail, guide, mech and flipper at rest) from the middle of
//!   the playfield, grown by the ball radius.
//!
//! Checked on the four shipped tables and the fixture; the oracles are
//! shown to fail on a support, bulb or apron vertex placed in the open
//! playfield.

#[path = "spec_kp026_common.rs"]
mod common;

use common::*;
use pin_assets::GltfScene;
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::{LayoutManifest, TableManifest};

/// Contract 7 for the supports of every wireform.
fn support_problems(
    tag: &str,
    layout: &LayoutManifest,
    table: &TableManifest,
    scene: &GltfScene,
) -> Vec<String> {
    let foot = wall_post_footprint(scene);
    let (w, l) = (
        f64::from(layout.playfield.width),
        f64::from(layout.playfield.length),
    );
    let mut bad = Vec::new();
    for (_, def) in wire_ids(table) {
        for k in support_indices(scene, &def.id) {
            let n = format!("visual:{}#support{k}", def.id);
            let v = node_vertices(scene, &n);
            for p in &v {
                if !p.iter().all(|c| c.is_finite()) {
                    bad.push(format!("{tag}: `{n}` has a non-finite vertex"));
                    break;
                }
            }
            let low = v.iter().map(|p| p[2]).fold(f64::INFINITY, min_f64);
            if low >= BALL_DIAMETER_MM {
                continue;
            }
            if let Some(p) = v.iter().find(|p| {
                let outside = p[0] < 0.0 || p[1] < 0.0 || p[0] > w || p[1] > l;
                !outside && !in_footprint(**p, &foot, TOL_MM)
            }) {
                bad.push(format!(
                    "{tag}: `{n}` (down to z {low:.2} mm) has a plan point {p:?} on the open playfield, outside every layer-0 wall/post footprint grown by 0.5 mm"
                ));
            }
        }
    }
    bad
}

/// Contract 7 for GI bulbs and flasher domes.
fn bulb_problems(tag: &str, table: &TableManifest, scene: &GltfScene) -> Vec<String> {
    use pin_core::schema::table::LampKind;
    let foot = wall_post_footprint(scene);
    let mut bad = Vec::new();
    for lamp in table
        .lamps
        .iter()
        .filter(|l| matches!(l.kind, LampKind::Gi | LampKind::Flasher))
    {
        let n = format!("visual:lamp:{}", lamp.id);
        let v = node_vertices(scene, &n);
        if v.is_empty() {
            continue;
        }
        let top = v.iter().map(|p| p[2]).fold(f64::NEG_INFINITY, max_f64);
        if top <= FLUSH_MM {
            continue;
        }
        if let Some(p) = v.iter().find(|p| !in_footprint(**p, &foot, TOL_MM)) {
            bad.push(format!(
                "{tag}: `{n}` rises to {top:.2} mm and has a plan point {p:?} outside every layer-0 wall/post footprint grown by 0.5 mm"
            ));
        }
    }
    bad
}

/// Contract 5 for the apron and the trough cover.
fn apron_problems(
    tag: &str,
    layout: &LayoutManifest,
    table: &TableManifest,
    scene: &GltfScene,
    reach: &Reach,
) -> Vec<String> {
    let (w, l) = (
        f64::from(layout.playfield.width),
        f64::from(layout.playfield.length),
    );
    let mut bad = Vec::new();
    for m in &scene.meshes {
        let Some((g, _)) = kit3_class(&m.name, table) else {
            continue;
        };
        if !matches!(g, Group::Apron | Group::TroughCover) {
            continue;
        }
        bad.extend(
            mesh_sanity(&m.name, m)
                .into_iter()
                .map(|p| format!("{tag}: {p}")),
        );
        for p in world_mm(m) {
            if !p.iter().all(|c| c.is_finite()) {
                bad.push(format!("{tag}: `{}` has a non-finite vertex", m.name));
                break;
            }
            // "above the playfield" applies over the playfield: a vertex
            // outside its plan rectangle (or on its edge, within 0.5 mm) is
            // not above it (DECISIONS "#107 tester — Apron and trough
            // cover readings").
            let over = p[0] > TOL_MM && p[1] > TOL_MM && p[0] < w - TOL_MM && p[1] < l - TOL_MM;
            if over && p[2] > FLUSH_MM {
                bad.push(format!(
                    "{tag}: `{}` vertex {p:?} is {:.3} mm above the playfield (at most {FLUSH_MM})",
                    m.name, p[2]
                ));
                break;
            }
            if reach.covers(p) {
                bad.push(format!(
                    "{tag}: `{}` vertex {p:?} lies where a ball can go",
                    m.name
                ));
                break;
            }
        }
    }
    bad
}

fn reach_of(layout: &LayoutManifest, table: &TableManifest, scene: &GltfScene) -> Reach {
    Reach::compute(
        scene,
        table,
        f64::from(layout.playfield.width),
        f64::from(layout.playfield.length),
    )
}

/// REQ-VIS-006 (brief requirement 5): supports, bulbs, domes, apron and
/// trough cover of the four shipped tables keep out of the ball's way.
#[test]
fn req_vis_006_shipped_supports_apron_and_trough_cover_keep_out_of_the_ball_path() {
    let mut bad = Vec::new();
    for name in SHIPPED {
        let (l, _) = shipped(name);
        let g = shipped_generated(name);
        let scene = scene_of(&g.glb, name);
        let reach = reach_of(&l, &g.table, &scene);
        assert!(
            reach.reached > 10_000,
            "{name}: the reach flood found {} cells",
            reach.reached
        );
        bad.extend(support_problems(name, &l, &g.table, &scene));
        bad.extend(bulb_problems(name, &g.table, &scene));
        bad.extend(apron_problems(name, &l, &g.table, &scene, &reach));
    }
    assert!(bad.is_empty(), "REQ-VIS-006:\n{}", bad.join("\n"));
}

/// REQ-VIS-006 (brief requirement 5): the same on the fixture (supports of
/// four wireforms, one over walls[5]; bulbs and domes hidden in posts or
/// sunk; its apron and trough cover).
#[test]
fn req_vis_006_fixture_supports_bulbs_domes_apron_and_trough_cover() {
    let l = layout();
    let g = generated();
    let scene = scene_of(&g.glb, "fixture");
    let reach = reach_of(&l, &g.table, &scene);
    let mut bad = support_problems("fixture", &l, &g.table, &scene);
    bad.extend(bulb_problems("fixture", &g.table, &scene));
    bad.extend(apron_problems("fixture", &l, &g.table, &scene, &reach));
    assert!(bad.is_empty(), "REQ-VIS-006:\n{}", bad.join("\n"));
}

/// The reach oracle is sound and can fail: on the fixture it covers the
/// middle of the playfield and the drain between the funnel walls, not the
/// closed pocket below the left inlane and left of the funnel, not outside
/// the cabinet; on each shipped table it covers the playfield's middle
/// and not the outside. A support or bulb vertex placed in the open
/// playfield fails the footprint rule; a vertex on a post passes.
#[test]
fn req_vis_006_oracles_accept_hidden_and_reject_open_playfield_points() {
    let l = layout();
    let g = generated();
    let scene = scene_of(&g.glb, "oracle");
    let reach = reach_of(&l, &g.table, &scene);
    assert!(reach.covers([257.0, 600.0, 0.0]), "middle of the playfield");
    assert!(
        reach.covers([257.0, 30.0, 0.0]),
        "the drain between the funnel walls"
    );
    assert!(
        !reach.covers([60.0, 100.0, 0.0]),
        "the pocket below the left inlane"
    );
    assert!(
        !reach.covers([450.0, 100.0, 0.0]),
        "the pocket below the right inlane"
    );
    assert!(!reach.covers([257.0, -20.0, 0.0]), "outside the cabinet");
    let foot = wall_post_footprint(&scene);
    assert!(
        !in_footprint([257.0, 700.0, 0.0], &foot, TOL_MM),
        "open playfield"
    );
    assert!(
        in_footprint([400.0, 420.0, 0.0], &foot, TOL_MM),
        "inside posts[1]"
    );
    assert!(
        in_footprint([60.3, 600.0, 0.0], &foot, TOL_MM),
        "on walls[5]"
    );
    assert!(
        !in_footprint([61.0, 600.0, 0.0], &foot, TOL_MM),
        "1 mm off walls[5]"
    );
    for name in SHIPPED {
        let (sl, _) = shipped(name);
        let sg = shipped_generated(name);
        let s = scene_of(&sg.glb, name);
        let r = reach_of(&sl, &sg.table, &s);
        let (w, len) = (
            f64::from(sl.playfield.width),
            f64::from(sl.playfield.length),
        );
        assert!(
            r.covers([w / 2.0, len * 0.55, 0.0]) || r.covers([w / 2.0, len * 0.5, 0.0]),
            "{name}: middle"
        );
        assert!(!r.covers([w / 2.0, -25.0, 0.0]), "{name}: outside");
    }
}
