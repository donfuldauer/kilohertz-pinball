//! REQ-VIS-001 and REQ-VIS-006 (SPEC §7.4, issue #104), Independent Tester,
//! black box: `generate` draws every wall, post, guide, rollover and flipper
//! it collides, and each `visual:` node agrees with its collider within
//! 0.5 mm. Bundles are generated from `fixtures/parts_kit` (layout.toml and
//! table.toml), written with `write_bundle` into a unique temporary folder
//! and read back with `pin_assets` (`Vfs::open`, `load_table`, `load_gltf`).

#[path = "parts_kit_common.rs"]
mod common;

use common::*;
use pin_assets::{GltfScene, LoadedTable};
use pin_core::fmath::max_f64;
use pin_core::schema::table::{SplineKind, SwitchKind};
use pin_tablegen::layout::generate;
use pin_tablegen::parts::VISUAL_PREFIX;

/// Bound `[[parts]]` height of `walls[3]` and `posts[2]` in the fixture, mm.
const BOUND_HEIGHT: f64 = 35.0;

/// The expected drawn and collided height of a wall / post (REQ-VIS-006:
/// "drawn and collided at that height"): the bound override or
/// `playfield.wall_height`.
fn expected_height(section: &str, i: usize) -> f64 {
    match (section, i) {
        ("walls", 3) | ("posts", 2) => BOUND_HEIGHT,
        _ => f64::from(layout().playfield.wall_height),
    }
}

fn guide_ids(table: &LoadedTable) -> Vec<String> {
    table
        .manifest
        .splines
        .iter()
        .filter(|s| s.kind == SplineKind::Guide)
        .map(|s| s.id.clone())
        .collect()
}

fn require(scene: &GltfScene, name: &str) {
    assert!(
        has(scene, name),
        "missing node `{name}`; nodes: {:?}",
        scene.meshes.iter().map(|m| &m.name).collect::<Vec<_>>()
    );
}

/// REQ-VIS-001: every collider owner of the fixture has its `visual:` node:
/// walls, posts, guide splines (generated lane rails and the hand-authored
/// guide), the positioned rollover and both flippers (with rubber and shaft).
#[test]
fn req_vis_001_every_collider_owner_has_a_visual_node() {
    assert_eq!(VISUAL_PREFIX, "visual:");
    let (_b, table, scene) = fixture_bundle("owners");
    let lay = layout();
    for i in 0..lay.walls.len() {
        require(&scene, &format!("visual:walls[{i}]"));
    }
    for i in 0..lay.posts.len() {
        require(&scene, &format!("visual:posts[{i}]"));
    }
    let guides = guide_ids(&table);
    assert!(guides.iter().any(|g| g == "guide_a"), "{guides:?}");
    assert!(
        guides.iter().any(|g| g.starts_with("tablegen:lanes[0]")),
        "lane rails are guide splines: {guides:?}"
    );
    for id in &guides {
        require(&scene, &format!("visual:{id}"));
    }
    let mut rollovers = 0;
    for s in &table.manifest.switches {
        if s.kind == SwitchKind::Rollover && s.position.is_some() {
            require(&scene, &format!("visual:rollover:{}", s.id));
            rollovers += 1;
        }
    }
    assert_eq!(rollovers, 1);
    let mut flippers = 0;
    for f in &table.manifest.flippers {
        if f.id.starts_with("tablegen:backbox.") {
            continue;
        }
        for suffix in ["", "#rubber", "#shaft"] {
            require(&scene, &format!("visual:flipper:{}{suffix}", f.id));
        }
        flippers += 1;
    }
    assert_eq!(flippers, 2);
}

/// REQ-VIS-001: every new node is drawn only (`collider: false`) and the old
/// collider nodes are still there, tagged as before.
#[test]
fn req_vis_001_visual_nodes_are_not_colliders_and_old_nodes_remain() {
    let (_b, _table, scene) = fixture_bundle("flags");
    let mut visuals = 0;
    for m in &scene.meshes {
        if m.name.starts_with(VISUAL_PREFIX) {
            visuals += 1;
            assert!(!m.extras.collider, "{} must be collider: false", m.name);
        }
    }
    assert!(visuals > 0);
    let lay = layout();
    require(&scene, "floor");
    for (section, n) in [("walls", lay.walls.len()), ("posts", lay.posts.len())] {
        for i in 0..n {
            let name = format!("{section}[{i}]");
            let ms = nodes(&scene, &name);
            assert!(!ms.is_empty(), "missing collider `{name}`");
            assert!(
                ms.iter()
                    .all(|m| m.extras.collider && m.extras.collision_layer == Some(0)),
                "{name} must stay a layer-0 collider"
            );
        }
    }
    require(&scene, "inserts[0]");
}

/// REQ-VIS-001 / REQ-VIS-006: each `visual:posts[i]` is the post's contact
/// cylinder: its vertices lie within 0.5 mm of the collider cylinder (and of
/// the collider mesh), the collider's vertices within 0.5 mm of the visual
/// surface, both top out at the post's height (the bound 35 mm for posts[2],
/// `wall_height` otherwise), and detail nodes `visual:posts[i]#*` stay within
/// collider radius + 0.5 mm of the axis in plan.
#[test]
fn req_vis_001_post_visuals_match_their_collider_cylinders() {
    let (_b, _table, scene) = fixture_bundle("posts");
    let lay = layout();
    for (i, post) in lay.posts.iter().enumerate() {
        let c = [f64::from(post.position[0]), f64::from(post.position[1])];
        let r = f64::from(post.radius);
        let h = expected_height("posts", i);
        let name = format!("posts[{i}]");
        let vname = format!("visual:{name}");
        let col_v = node_vertices(&scene, &name);
        let col_t = node_tris(&scene, &name);
        let vis_v = node_vertices(&scene, &vname);
        let vis_t = node_tris(&scene, &vname);
        assert!(!vis_v.is_empty() && !vis_t.is_empty(), "{vname} is empty");
        for p in &vis_v {
            let d = dist_to_cylinder(*p, c, r, h);
            assert!(
                d <= TOL_MM,
                "{vname}: vertex {p:?} is {d:.3} mm from the r = {r} mm, h = {h} mm cylinder"
            );
        }
        let (d, p) = one_sided(&vis_v, &col_t);
        assert!(
            d <= TOL_MM,
            "{vname}: vertex {p:?} is {d:.3} mm from the collider mesh"
        );
        let (d, p) = one_sided(&col_v, &vis_t);
        assert!(
            d <= TOL_MM,
            "{name}: collider vertex {p:?} is {d:.3} mm from the visual"
        );
        let (tc, tv) = (top_mm(&scene, &name), top_mm(&scene, &vname));
        assert!(
            (tc - h).abs() <= TOL_MM,
            "{name}: collider top {tc:.3} mm, expected {h}"
        );
        assert!(
            (tv - h).abs() <= TOL_MM,
            "{vname}: visual top {tv:.3} mm, expected {h}"
        );
        let prefix = format!("{vname}#");
        for m in scene.meshes.iter().filter(|m| m.name.starts_with(&prefix)) {
            assert!(!m.extras.collider, "{} must be collider: false", m.name);
            for p in world_mm(m) {
                let rho = libm::hypot(p[0] - c[0], p[1] - c[1]);
                assert!(
                    rho <= r + TOL_MM,
                    "{}: detail vertex {p:?} reaches {rho:.3} mm from the axis (r = {r})",
                    m.name
                );
            }
        }
    }
}

/// REQ-VIS-001 / REQ-VIS-006: each `visual:walls[i]` is the collider's own
/// ribbon: every visual vertex within 0.5 mm of the collider surface and every
/// collider vertex within 0.5 mm of the visual surface, both at the wall's
/// height (35 mm for the bound walls[3], `wall_height` otherwise).
#[test]
fn req_vis_001_wall_visuals_match_their_collider_ribbons() {
    let (_b, _table, scene) = fixture_bundle("walls");
    let lay = layout();
    for i in 0..lay.walls.len() {
        let name = format!("walls[{i}]");
        let vname = format!("visual:{name}");
        let h = expected_height("walls", i);
        let col_v = node_vertices(&scene, &name);
        let col_t = node_tris(&scene, &name);
        let vis_v = node_vertices(&scene, &vname);
        let vis_t = node_tris(&scene, &vname);
        assert!(!col_t.is_empty(), "{name} has no triangles");
        assert!(!vis_t.is_empty(), "{vname} has no triangles");
        let (d, p) = one_sided(&vis_v, &col_t);
        assert!(
            d <= TOL_MM,
            "{vname}: vertex {p:?} is {d:.3} mm from the collider"
        );
        let (d, p) = one_sided(&col_v, &vis_t);
        assert!(
            d <= TOL_MM,
            "{name}: collider vertex {p:?} is {d:.3} mm from the visual"
        );
        let (tc, tv) = (top_mm(&scene, &name), top_mm(&scene, &vname));
        assert!(
            (tc - h).abs() <= TOL_MM,
            "{name}: collider top {tc:.3} mm, expected {h}"
        );
        assert!(
            (tv - h).abs() <= TOL_MM,
            "{vname}: visual top {tv:.3} mm, expected {h}"
        );
    }
}

/// REQ-VIS-006: a bound `[[parts]]` height (35 mm) is both collided and
/// drawn; walls and posts without one keep `playfield.wall_height` (28 mm).
#[test]
fn req_vis_006_bound_height_is_collided_and_drawn() {
    let (_b, _table, scene) = fixture_bundle("heights");
    let lay = layout();
    let wall_h = f64::from(lay.playfield.wall_height);
    assert!(
        (wall_h - BOUND_HEIGHT).abs() > 1.0,
        "fixture heights must differ"
    );
    for (section, n) in [("walls", lay.walls.len()), ("posts", lay.posts.len())] {
        for i in 0..n {
            let h = expected_height(section, i);
            for name in [format!("{section}[{i}]"), format!("visual:{section}[{i}]")] {
                let top = top_mm(&scene, &name);
                assert!(
                    (top - h).abs() <= TOL_MM,
                    "{name}: tops out at {top:.3} mm, expected {h} mm"
                );
            }
        }
    }
}

/// REQ-VIS-001: guide visuals (generated lane rails and the hand-authored
/// guide) lie within 0.5 mm in plan of the spline's centre line (pin_physics'
/// `CubicSpline` through the points, sampled finely) and between the floor
/// and the guide height (`playfield.wall_height`).
#[test]
fn req_vis_001_guide_visuals_follow_their_spline_centre_lines() {
    let (_b, table, scene) = fixture_bundle("guides");
    let wall_h = f64::from(layout().playfield.wall_height);
    let mut checked = 0;
    for s in &table.manifest.splines {
        if s.kind != SplineKind::Guide {
            continue;
        }
        let line: Vec<V3> = spline_samples_mm(&s.points)
            .into_iter()
            .map(|p| [p[0], p[1], 0.0])
            .collect();
        let vname = format!("visual:{}", s.id);
        let verts = node_vertices(&scene, &vname);
        assert!(!verts.is_empty(), "{vname} is missing or empty");
        for p in &verts {
            let d = dist_to_polyline([p[0], p[1], 0.0], &line, false);
            assert!(
                d <= TOL_MM,
                "{vname}: vertex {p:?} is {d:.3} mm in plan from the centre line"
            );
            assert!(
                p[2] >= -1e-3 && p[2] <= wall_h + 1e-3,
                "{vname}: vertex z {:.3} mm outside [0, {wall_h}]",
                p[2]
            );
        }
        checked += 1;
    }
    assert!(checked >= 3, "guide_a and both lane rails: {checked}");
}

/// REQ-VIS-001: the drawn flippers (`visual:flipper:<id>`, `#rubber`,
/// `#shaft`) sit at the rest pose in the playfield frame: no vertex is outside
/// the physics bat by more than 0.5 mm, and together they reach as far from
/// the pivot as the bat does (within 0.5 mm).
#[test]
fn req_vis_001_flipper_nodes_sit_on_the_physics_bat_at_rest() {
    let (_b, table, scene) = fixture_bundle("flippers");
    for def in &table.manifest.flippers {
        let cfg = config_of(def);
        let bat = PhysBat::of(&cfg);
        let frame = BatFrame::new(&cfg, cfg.rest_angle_deg, 0.0);
        let mut far = 0.0f64;
        for suffix in ["", "#rubber", "#shaft"] {
            let name = format!("visual:flipper:{}{suffix}", def.id);
            let verts = node_vertices(&scene, &name);
            assert!(!verts.is_empty(), "{name} is missing or empty");
            for p in verts {
                let local = frame.local(scale(p, 0.001));
                let d = bat.closest(local).distance;
                assert!(
                    d <= TOL_M,
                    "{name}: vertex {p:?} is {:.3} mm outside the physics bat",
                    d * 1000.0
                );
                far = max_f64(far, f64::from(libm::hypotf(local.x, local.y)) * 1000.0);
            }
        }
        let reach = f64::from(bat.reach()) * 1000.0;
        assert!(
            (far - reach).abs() <= TOL_MM,
            "flipper {}: drawn reach {far:.3} mm, physics reach {reach:.3} mm",
            def.id
        );
    }
}

/// REQ-VIS-001 (R3): generation is deterministic (identical glb and
/// table.toml bytes) and idempotent on its own output.
#[test]
fn req_vis_001_generation_is_deterministic_and_idempotent() {
    let (lay, base) = (layout(), base_table());
    let a = generate(&lay, &base).unwrap();
    let b = generate(&lay, &base).unwrap();
    assert!(a.glb == b.glb, "two runs give different glb bytes");
    assert_eq!(a.table_toml, b.table_toml);
    let again = generate(&lay, &a.table).unwrap_or_else(|e| panic!("rerun: {e}"));
    assert!(
        again.glb == a.glb,
        "rerun on the generated table changes the glb"
    );
    assert_eq!(again.table_toml, a.table_toml, "rerun changes table.toml");
    assert!(
        !a.table_toml.contains(VISUAL_PREFIX),
        "visual nodes never reach table.toml"
    );
}
