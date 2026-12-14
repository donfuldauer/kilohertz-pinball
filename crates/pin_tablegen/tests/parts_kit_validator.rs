//! REQ-VIS-001 and REQ-VIS-006 (SPEC §7.4, issue #104 acceptance 2),
//! Independent Tester, black box: `pin_tablegen::parts::validate_visuals`
//! rejects an undrawn collider, a visual that leaves its collider by more
//! than 0.5 mm, and a ramp, wireform or deck that passes over a layer-0 wall
//! lower than wall top + one ball diameter, naming the part; pending kinds
//! (the floor, decks as drawn parts, ramp visuals, the backbox; mechs since
//! #106 are drawn and checked) are skipped silently; nothing panics.
//!
//! The scene is mutated in memory (MeshData is a plain struct); table changes
//! are written back to the bundle's table.toml and reloaded with `load_table`
//! so the `LoadedTable` stays consistent.

#[path = "parts_kit_common.rs"]
mod common;

use common::*;
use pin_assets::{GltfScene, LoadedTable, MeshData, NodeExtras, Vfs, load_table};
use pin_core::schema::TableManifest;
use pin_core::schema::table::{SplineDef, SplineKind};
use pin_tablegen::parts::{
    KitScene, VisualFinding, VisualReport, VisualRule, validate_bundle, validate_visuals,
    wireform_visual,
};

// ------------------------------------------------------------------ helpers

fn rule_name(r: &VisualRule) -> &'static str {
    match r {
        VisualRule::UndrawnCollider => "UndrawnCollider",
        VisualRule::ColliderVisualMismatch => "ColliderVisualMismatch",
        VisualRule::DrawnPassThrough => "DrawnPassThrough",
    }
}

fn show(f: &VisualFinding) -> String {
    format!(
        "[{}] part `{}` {}: {}: {}",
        rule_name(&f.rule),
        f.part,
        f.file,
        f.path,
        f.message
    )
}

fn dump(r: &VisualReport) -> String {
    let mut s = String::new();
    for e in &r.errors {
        s.push_str(&format!("error {}\n", show(e)));
    }
    for w in &r.warnings {
        s.push_str(&format!("warning {}\n", show(w)));
    }
    s
}

fn assert_clean(what: &str, r: &VisualReport) {
    assert!(
        r.is_ok() && r.errors.is_empty() && r.warnings.is_empty(),
        "{what}: expected no finding, got:\n{}",
        dump(r)
    );
}

/// Exactly one error, of `rule`, for `part`, whose message names `named`.
fn assert_one(what: &str, r: &VisualReport, rule: VisualRule, part: &str, named: &str) {
    assert!(!r.is_ok(), "{what}: report must not be ok");
    assert_eq!(
        r.errors.len(),
        1,
        "{what}: expected one error:\n{}",
        dump(r)
    );
    assert_found(what, &r.errors[0], &rule, part, named);
}

/// At least one error, every one of `rule` for `part` naming `named`.
fn assert_only(what: &str, r: &VisualReport, rule: VisualRule, part: &str, named: &str) {
    assert!(!r.is_ok(), "{what}: report must not be ok");
    assert!(!r.errors.is_empty(), "{what}: expected an error");
    for e in &r.errors {
        assert_found(what, e, &rule, part, named);
    }
}

fn assert_found(what: &str, e: &VisualFinding, rule: &VisualRule, part: &str, named: &str) {
    assert_eq!(rule_name(&e.rule), rule_name(rule), "{what}: {}", show(e));
    assert_eq!(e.part, part, "{what}: {}", show(e));
    assert!(
        e.message.contains(named),
        "{what}: message must name `{named}`: {}",
        show(e)
    );
    assert!(
        !e.file.is_empty(),
        "{what}: finding names no file: {}",
        show(e)
    );
    let v = e.to_validation_error();
    assert_eq!(
        (v.file.as_str(), v.path.as_str(), v.message.as_str()),
        (e.file.as_str(), e.path.as_str(), e.message.as_str()),
        "{what}: to_validation_error"
    );
    assert!(e.to_string().contains(&e.message), "{what}: Display: {e}");
}

/// The scene without every primitive called `name`.
fn without(scene: &GltfScene, name: &str) -> GltfScene {
    let mut s = scene.clone();
    let before = s.meshes.len();
    s.meshes.retain(|m| m.name != name);
    assert!(s.meshes.len() < before, "fixture has no node `{name}`");
    s
}

/// Solves `L·x = d` for the linear part `L` of a column-major node transform
/// (Cramer's rule): the object-space vector whose world image is `d`.
fn solve_linear(t: &[[f32; 4]; 4], d: V3) -> V3 {
    let col = |c: usize| [f64::from(t[c][0]), f64::from(t[c][1]), f64::from(t[c][2])];
    let (a, b, c) = (col(0), col(1), col(2));
    let det = dot(a, cross(b, c));
    assert!(det.abs() > 1e-12, "singular node transform");
    [
        dot(d, cross(b, c)) / det,
        dot(a, cross(d, c)) / det,
        dot(a, cross(b, d)) / det,
    ]
}

/// Moves vertex `v` of primitive `mesh` by the world vector `delta_mm`.
fn moved(scene: &GltfScene, mesh: usize, v: usize, delta_mm: V3) -> GltfScene {
    let mut s = scene.clone();
    let m = &mut s.meshes[mesh];
    let local = solve_linear(&m.transform, scale(delta_mm, 0.001));
    let p = &mut m.positions[v];
    p[0] += local[0] as f32;
    p[1] += local[1] as f32;
    p[2] += local[2] as f32;
    s
}

/// The (primitive, vertex) among nodes called `name` maximising `score` of
/// the world position (mm).
fn pick(scene: &GltfScene, name: &str, score: impl Fn(V3) -> f64) -> (usize, usize, V3) {
    let mut best = (0, 0, [0.0; 3], f64::NEG_INFINITY);
    for (i, m) in scene.meshes.iter().enumerate() {
        if m.name != name {
            continue;
        }
        for (j, p) in world_mm(m).into_iter().enumerate() {
            let s = score(p);
            if s > best.3 {
                best = (i, j, p, s);
            }
        }
    }
    assert!(best.3.is_finite(), "no vertex in `{name}`");
    (best.0, best.1, best.2)
}

/// Writes `edit(manifest)` to the bundle's table.toml and reloads it.
fn reload(b: &Bundle, table: &LoadedTable, edit: impl FnOnce(&mut TableManifest)) -> LoadedTable {
    let mut m = table.manifest.clone();
    edit(&mut m);
    std::fs::write(b.0.join("table.toml"), m.to_toml_string().unwrap()).unwrap();
    load_table(&Vfs::open(&b.0).unwrap()).unwrap_or_else(|e| panic!("reload: {e}"))
}

/// A flat `[[splines]]` ramp at height `z` mm through plan points `xy`.
fn ramp(id: &str, kind: SplineKind, layer: u8, xy: &[[f32; 2]], z: f32) -> SplineDef {
    SplineDef {
        id: id.into(),
        kind,
        layer,
        gauge: (kind == SplineKind::Wireform).then_some(19.0),
        points: xy.iter().map(|p| [p[0], p[1], z]).collect(),
        roll_deg: None,
    }
}

/// The tube radius (mm) the validator subtracts from a wireform's centre-line
/// z to get its lowest point: the built-in wireform style's `tube_radius`
/// (`crates/pin_core/data/part_styles.toml`); the fixture binds no part to the
/// ramp. Implementer brief requirement 7: lowest = centre line - tube radius.
const WIREFORM_TUBE_MM: f32 = 1.5;

/// Crosses walls[0] (x = 120 mm, y 500..800) and nothing else.
const OVER_WALL_0: [[f32; 2]; 3] = [[60.0, 650.0], [180.0, 660.0], [260.0, 680.0]];
/// Crosses walls[3] (the 35 mm wall) and nothing else.
const OVER_WALL_3: [[f32; 2]; 3] = [[380.0, 210.0], [420.0, 215.0], [470.0, 220.0]];
/// Crosses no wall.
const CLEAR_OF_WALLS: [[f32; 2]; 3] = [[200.0, 300.0], [260.0, 350.0], [280.0, 420.0]];

/// A flat layer-`layer` collider quad (a deck) at height `z_mm` over the plan
/// rectangle `[x0, x1] × [y0, y1]` mm.
fn deck(name: &str, layer: u8, x: [f32; 2], y: [f32; 2], z_mm: f32) -> MeshData {
    let z = z_mm * 0.001;
    let positions = vec![
        [x[0] * 0.001, y[0] * 0.001, z],
        [x[1] * 0.001, y[0] * 0.001, z],
        [x[1] * 0.001, y[1] * 0.001, z],
        [x[0] * 0.001, y[1] * 0.001, z],
    ];
    MeshData {
        name: name.into(),
        normals: vec![[0.0, 0.0, 1.0]; 4],
        positions,
        uvs: vec![],
        indices: vec![0, 1, 2, 0, 2, 3],
        material: None,
        transform: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
        extras: NodeExtras {
            collision_layer: Some(layer),
            collider: true,
            ..NodeExtras::default()
        },
    }
}

/// `scene` with the kit-III tube node (`visual:<id>`, issue #107) of every
/// wireform spline of `table` that has none, as the generator draws it:
/// the wireforms these tests add to `table.toml` are drawn, so only the
/// rule under test can fire (#107 made an undrawn wireform an
/// UndrawnCollider).
fn drawn(scene: &GltfScene, table: &LoadedTable) -> GltfScene {
    let mut s = scene.clone();
    let kit = KitScene::new(&table.manifest, &[]);
    for def in &table.manifest.splines {
        let name = format!("visual:{}", def.id);
        if def.kind != SplineKind::Wireform || s.meshes.iter().any(|m| m.name == name) {
            continue;
        }
        let node = wireform_visual(def, None, None, &kit)
            .unwrap_or_else(|e| panic!("{e}"))
            .remove(0);
        s.meshes.push(MeshData {
            name: node.name,
            normals: node.mesh.normals,
            positions: node.mesh.positions,
            uvs: vec![],
            indices: node.mesh.indices,
            material: None,
            transform: [
                [1.0, 0.0, 0.0, 0.0],
                [0.0, 1.0, 0.0, 0.0],
                [0.0, 0.0, 1.0, 0.0],
                [0.0, 0.0, 0.0, 1.0],
            ],
            extras: NodeExtras {
                collision_layer: Some(def.layer),
                collider: false,
                ..NodeExtras::default()
            },
        });
    }
    s
}

fn wall_top(i: usize, scene: &GltfScene) -> f32 {
    top_mm(scene, &format!("walls[{i}]")) as f32
}

// ------------------------------------------------------------------ (a)

/// REQ-VIS-001 (a): the clean generated fixture passes, in memory and as a
/// bundle (`parts::validate_bundle`).
#[test]
fn req_vis_001_clean_generated_bundle_passes() {
    let (b, table, scene) = fixture_bundle("clean");
    assert_clean("validate_visuals", &validate_visuals(&table, &scene));
    let r = validate_bundle(&Vfs::open(&b.0).unwrap()).unwrap_or_else(|e| panic!("{e}"));
    assert_clean("validate_bundle", &r);
}

// ------------------------------------------------------------------ (b)

/// REQ-VIS-001 acceptance 2 (b): removing one visual node gives exactly one
/// UndrawnCollider naming that part: a post, a wall, the hand-authored guide,
/// a generated lane rail, a flipper and a rollover, each on its own.
#[test]
fn req_vis_001_undrawn_collider_is_rejected_naming_the_part() {
    let (_b, table, scene) = fixture_bundle("undrawn");
    for (node, part, named) in [
        ("visual:posts[0]", "posts[0]", "posts[0]"),
        ("visual:walls[1]", "walls[1]", "walls[1]"),
        ("visual:guide_a", "guide_a", "guide_a"),
        (
            "visual:tablegen:lanes[0].left",
            "tablegen:lanes[0].left",
            "tablegen:lanes[0].left",
        ),
        (
            "visual:flipper:lower_left",
            "flipper:lower_left",
            "lower_left",
        ),
        (
            "visual:flipper:lower_right",
            "flipper:lower_right",
            "lower_right",
        ),
        (
            "visual:rollover:rollover_a",
            "rollover:rollover_a",
            "rollover_a",
        ),
    ] {
        let r = validate_visuals(&table, &without(&scene, node));
        assert_one(node, &r, VisualRule::UndrawnCollider, part, named);
    }
}

// ------------------------------------------------------------------ (c)

/// REQ-VIS-001 (c): a visual vertex moved 1.0 mm off its collider is a
/// ColliderVisualMismatch naming the part; moved 0.3 mm it is still clean.
#[test]
fn req_vis_001_visual_off_its_collider_by_more_than_half_a_millimetre_is_rejected() {
    let (_b, table, scene) = fixture_bundle("mismatch");
    let lay = layout();

    // A post: the vertex farthest from the axis, pushed radially outward.
    let c = [
        f64::from(lay.posts[0].position[0]),
        f64::from(lay.posts[0].position[1]),
    ];
    let (mi, vi, p) = pick(&scene, "visual:posts[0]", |p| {
        libm::hypot(p[0] - c[0], p[1] - c[1])
    });
    let out = unit([p[0] - c[0], p[1] - c[1], 0.0]);
    for (step, bad) in [(1.0, true), (0.3, false)] {
        let r = validate_visuals(&table, &moved(&scene, mi, vi, scale(out, step)));
        if bad {
            assert_only(
                "post +1.0 mm",
                &r,
                VisualRule::ColliderVisualMismatch,
                "posts[0]",
                "posts[0]",
            );
        } else {
            assert_clean("post +0.3 mm", &r);
        }
    }

    // A wall: the highest vertex, lifted.
    let (mi, vi, _) = pick(&scene, "visual:walls[0]", |p| p[2]);
    for (step, bad) in [(1.0, true), (0.3, false)] {
        let r = validate_visuals(&table, &moved(&scene, mi, vi, [0.0, 0.0, step]));
        if bad {
            assert_only(
                "wall +1.0 mm",
                &r,
                VisualRule::ColliderVisualMismatch,
                "walls[0]",
                "walls[0]",
            );
        } else {
            assert_clean("wall +0.3 mm", &r);
        }
    }

    // A flipper: the drawn vertex farthest from the pivot, pushed outward.
    let def = table
        .manifest
        .flippers
        .iter()
        .find(|f| f.id == "lower_left")
        .unwrap();
    let pivot = f64v(def.base_position);
    let far = |p: V3| plan_dist(p, pivot);
    let candidates: Vec<(usize, usize, V3)> = ["", "#rubber", "#shaft"]
        .iter()
        .map(|s| pick(&scene, &format!("visual:flipper:lower_left{s}"), far))
        .collect();
    let (mi, vi, p) = candidates
        .into_iter()
        .max_by(|a, b| far(a.2).total_cmp(&far(b.2)))
        .unwrap();
    let out = unit([p[0] - pivot[0], p[1] - pivot[1], 0.0]);
    for (step, bad) in [(1.0, true), (0.3, false)] {
        let r = validate_visuals(&table, &moved(&scene, mi, vi, scale(out, step)));
        if bad {
            assert_only(
                "flipper +1.0 mm",
                &r,
                VisualRule::ColliderVisualMismatch,
                "flipper:lower_left",
                "lower_left",
            );
        } else {
            assert_clean("flipper +0.3 mm", &r);
        }
    }

    // A guide: a vertex pushed 1.0 mm sideways, away from the centre line.
    let g = table
        .manifest
        .splines
        .iter()
        .find(|s| s.id == "guide_a")
        .unwrap();
    let line = spline_samples_mm(&g.points);
    let (mi, vi, p) = pick(&scene, "visual:guide_a", |p| p[2]);
    let k = (0..line.len())
        .min_by(|&a, &b| plan_dist(p, line[a]).total_cmp(&plan_dist(p, line[b])))
        .unwrap();
    let k1 = (k + 1).min(line.len() - 1);
    let k0 = k1 - 1;
    let tangent = unit([line[k1][0] - line[k0][0], line[k1][1] - line[k0][1], 0.0]);
    let mut side = [-tangent[1], tangent[0], 0.0];
    if dot(sub([p[0], p[1], 0.0], [line[k][0], line[k][1], 0.0]), side) < 0.0 {
        side = scale(side, -1.0);
    }
    let r = validate_visuals(&table, &moved(&scene, mi, vi, side));
    assert_only(
        "guide +1.0 mm",
        &r,
        VisualRule::ColliderVisualMismatch,
        "guide_a",
        "guide_a",
    );
}

// ------------------------------------------------------------------ (d)

/// REQ-VIS-006 acceptance 2 (d): a layer-1 ramp `ramp_a` crossing walls[0]
/// below wall top + d (d = the declared standard ball's diameter, 27 mm) is a
/// DrawnPassThrough naming the ramp and the wall; above it, or not crossing
/// any wall, it is clean.
#[test]
fn req_vis_006_ramp_through_a_drawn_wall_is_rejected_naming_ramp_and_wall() {
    let (b, table, scene) = fixture_bundle("ramp");
    let top = wall_top(0, &scene);
    assert!((top - layout().playfield.wall_height).abs() < 0.01);
    let d = ball_diameter_mm(&table.manifest) as f32;
    assert!((d - 27.0).abs() < 0.01, "standard ball: {d}");
    for (z, bad) in [
        (top - 5.0, true),
        (top + d + WIREFORM_TUBE_MM - 1.0, true),
        (top + d + WIREFORM_TUBE_MM + 1.0, false),
    ] {
        let t = reload(&b, &table, |m| {
            m.splines
                .push(ramp("ramp_a", SplineKind::Wireform, 1, &OVER_WALL_0, z));
        });
        let r = validate_visuals(&t, &drawn(&scene, &t));
        let what = format!("ramp_a at {z} mm");
        if bad {
            assert_one(
                &what,
                &r,
                VisualRule::DrawnPassThrough,
                "ramp_a",
                "walls[0]",
            );
            assert!(r.errors[0].message.contains("walls[0]"));
        } else {
            assert_clean(&what, &r);
        }
    }
    // Not over any wall: clean however low.
    let t = reload(&b, &table, |m| {
        m.splines.push(ramp(
            "ramp_a",
            SplineKind::Wireform,
            1,
            &CLEAR_OF_WALLS,
            10.0,
        ));
    });
    assert_clean(
        "ramp clear of walls",
        &validate_visuals(&t, &drawn(&scene, &t)),
    );
}

/// REQ-VIS-006: a layer-0 wireform is a ramp too, the wall top is the wall's
/// own (bound 35 mm) height, and d is the largest declared ball.
#[test]
fn req_vis_006_clearance_uses_wall_height_kind_and_largest_ball() {
    let (b, table, scene) = fixture_bundle("ramp_rules");
    let d = ball_diameter_mm(&table.manifest) as f32;
    // A layer-0 wireform under the clearance.
    let z = wall_top(0, &scene) + d + WIREFORM_TUBE_MM - 1.0;
    let t = reload(&b, &table, |m| {
        m.splines
            .push(ramp("wire_b", SplineKind::Wireform, 0, &OVER_WALL_0, z));
    });
    assert_one(
        "layer-0 wireform",
        &validate_visuals(&t, &drawn(&scene, &t)),
        VisualRule::DrawnPassThrough,
        "wire_b",
        "walls[0]",
    );
    // Over the 35 mm wall: 28 + d + 1 is too low, 35 + d + 1 clears it.
    let tall = wall_top(3, &scene);
    assert!((tall - 35.0).abs() < 0.5, "walls[3] top {tall}");
    for (z, bad) in [
        (28.0 + d + 1.0, true),
        (tall + d + WIREFORM_TUBE_MM + 1.0, false),
    ] {
        let t = reload(&b, &table, |m| {
            m.splines
                .push(ramp("ramp_c", SplineKind::Wireform, 1, &OVER_WALL_3, z));
        });
        let r = validate_visuals(&t, &drawn(&scene, &t));
        if bad {
            assert_one(
                "over walls[3]",
                &r,
                VisualRule::DrawnPassThrough,
                "ramp_c",
                "walls[3]",
            );
        } else {
            assert_clean("over walls[3]", &r);
        }
    }
    // A larger declared ball raises the clearance.
    let mut big = table.manifest.clone();
    big.balls.profiles.push("jumbo_steel".into());
    let d_big = ball_diameter_mm(&big) as f32;
    assert!(d_big > d + 2.0, "jumbo ball {d_big} mm");
    let z = wall_top(0, &scene) + d + 1.0;
    let t = reload(&b, &table, |m| {
        m.balls.profiles.push("jumbo_steel".into());
        m.splines
            .push(ramp("ramp_a", SplineKind::Wireform, 1, &OVER_WALL_0, z));
    });
    assert_one(
        "jumbo ball",
        &validate_visuals(&t, &drawn(&scene, &t)),
        VisualRule::DrawnPassThrough,
        "ramp_a",
        "walls[0]",
    );
}

/// REQ-VIS-006 (d): a deck (collider on layer >= 1) lower than wall top + d
/// over a layer-0 wall is a DrawnPassThrough naming the deck and the wall; a
/// deck high enough is clean (and needs no visual of its own yet).
#[test]
fn req_vis_006_deck_too_low_over_a_wall_is_rejected_naming_the_deck() {
    let (_b, table, scene) = fixture_bundle("deck");
    let top = wall_top(0, &scene);
    let d = ball_diameter_mm(&table.manifest) as f32;
    for (z, bad) in [(40.0, true), (top + d - 1.0, true), (top + d + 1.0, false)] {
        let mut s = scene.clone();
        s.meshes
            .push(deck("decks[0]", 1, [100.0, 140.0], [600.0, 700.0], z));
        let r = validate_visuals(&table, &s);
        let what = format!("deck at {z} mm");
        if bad {
            assert_one(
                &what,
                &r,
                VisualRule::DrawnPassThrough,
                "decks[0]",
                "walls[0]",
            );
        } else {
            assert_clean(&what, &r);
        }
    }
}

// ------------------------------------------------------------------ (e), (f)

/// REQ-VIS-001 (e): kinds not yet covered are skipped silently: the floor,
/// a deck as a drawn part and a ramp's own visual give no error and no
/// warning. (#106 moved mechs out of the pending kinds: the bumper mech is
/// now drawn, as `mech:bumper_1.<part>`, and validates clean. #107 moved
/// wireforms out: the added wireform is drawn here, and without its
/// `visual:ramp_a` it is an UndrawnCollider naming it.)
#[test]
fn req_vis_001_pending_kinds_give_no_finding() {
    let (b, table, scene) = fixture_bundle("pending");
    assert!(table.manifest.mechs.iter().any(|m| m.id == "bumper_1"));
    assert!(has(&scene, "floor") && !has(&scene, "visual:floor"));
    assert!(!has(&scene, "visual:bumper_1"));
    assert!(has(&scene, "mech:bumper_1.ring") && has(&scene, "mech:bumper_1.skirt"));
    let t = reload(&b, &table, |m| {
        m.splines
            .push(ramp("ramp_a", SplineKind::Wireform, 1, &OVER_WALL_0, 80.0));
    });
    let mut s = drawn(&scene, &t);
    s.meshes
        .push(deck("decks[0]", 1, [100.0, 140.0], [600.0, 700.0], 80.0));
    assert_clean("pending kinds", &validate_visuals(&t, &s));
    let mut undrawn = scene.clone();
    undrawn
        .meshes
        .push(deck("decks[0]", 1, [100.0, 140.0], [600.0, 700.0], 80.0));
    assert_one(
        "undrawn wireform",
        &validate_visuals(&t, &undrawn),
        VisualRule::UndrawnCollider,
        "ramp_a",
        "ramp_a",
    );
}

/// REQ-VIS-001 (f): a flipper whose id starts `tablegen:backbox.` needs no
/// visual; any other undrawn flipper is an UndrawnCollider naming it.
#[test]
fn req_vis_001_backbox_flippers_need_no_visual() {
    let (b, table, scene) = fixture_bundle("backbox");
    let mut extra = table.manifest.flippers[0].clone();
    extra.id = "tablegen:backbox.left".into();
    let t = reload(&b, &table, |m| m.flippers.push(extra.clone()));
    assert_clean("backbox flipper", &validate_visuals(&t, &scene));
    extra.id = "upper_extra".into();
    let t = reload(&b, &table, |m| m.flippers.push(extra));
    assert_one(
        "plain extra flipper",
        &validate_visuals(&t, &scene),
        VisualRule::UndrawnCollider,
        "flipper:upper_extra",
        "upper_extra",
    );
}

// ------------------------------------------------------------------ (g)

/// R11 (g): the validator never panics: an empty scene, NaN vertices, a mesh
/// without indices or with indices out of range, no walls, no flippers; and
/// `parts::validate_bundle` on a missing or garbage bundle is an error.
#[test]
fn req_vis_001_validator_never_panics_on_hostile_input() {
    let (b, table, scene) = fixture_bundle("hostile");
    // Empty scene: the table's guides, flippers and rollover are undrawn.
    let r = validate_visuals(&table, &GltfScene::default());
    assert!(
        !r.is_ok(),
        "an empty scene leaves the table's colliders undrawn"
    );
    // NaN vertices in a visual and in a collider.
    for name in ["visual:posts[0]", "posts[0]", "visual:walls[0]", "walls[0]"] {
        let mut s = scene.clone();
        for m in s.meshes.iter_mut().filter(|m| m.name == name) {
            m.positions[0] = [f32::NAN, f32::NAN, f32::NAN];
        }
        let _ = validate_visuals(&table, &s);
    }
    // No indices, indices out of range, a ragged index list.
    for name in ["visual:posts[1]", "walls[1]", "visual:flipper:lower_left"] {
        for indices in [vec![], vec![0, 1, 9_999_999], vec![0, 1]] {
            let mut s = scene.clone();
            for m in s.meshes.iter_mut().filter(|m| m.name == name) {
                m.indices = indices.clone();
            }
            let _ = validate_visuals(&table, &s);
        }
    }
    // No walls at all, no flippers at all.
    let mut s = scene.clone();
    s.meshes.retain(|m| !m.name.contains("walls["));
    let _ = validate_visuals(&table, &s);
    let t = reload(&b, &table, |m| m.flippers.clear());
    let mut s = scene.clone();
    s.meshes.retain(|m| !m.name.starts_with("visual:flipper:"));
    assert_clean("no flippers", &validate_visuals(&t, &s));
    // A deck with no triangles and a ramp with a single point over a wall.
    let mut s = scene.clone();
    let mut empty = deck("decks[0]", 1, [100.0, 140.0], [600.0, 700.0], 10.0);
    empty.indices.clear();
    s.meshes.push(empty);
    let _ = validate_visuals(&table, &s);

    // Bundles: an empty folder, garbage table.toml, garbage playfield.glb.
    let empty = Bundle::fresh("hostile_empty");
    for e in std::fs::read_dir(&empty.0).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            std::fs::remove_dir_all(p).unwrap();
        } else {
            std::fs::remove_file(p).unwrap();
        }
    }
    assert!(validate_bundle(&Vfs::open(&empty.0).unwrap()).is_err());
    let garbage = Bundle::with(&generated(), "hostile_glb");
    std::fs::write(garbage.0.join("playfield.glb"), b"glTF\x02\0\0\0garbage").unwrap();
    assert!(validate_bundle(&Vfs::open(&garbage.0).unwrap()).is_err());
    std::fs::write(garbage.0.join("table.toml"), "this is = not [ toml").unwrap();
    assert!(validate_bundle(&Vfs::open(&garbage.0).unwrap()).is_err());
}
