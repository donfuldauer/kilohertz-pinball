//! Parts kit III (issue #107, KP-026) on the four shipped tables, SPEC §7.4
//! REQ-VIS-001 / REQ-VIS-004 / REQ-VIS-006, analytic evidence: every
//! wireform spline is drawn as two tubes on the physics rails (ring centres
//! and chord midpoints within 0.5 mm, every vertex within the tube radius +
//! 0.5 mm, at most 3000 vertices), the apron and the trough cover lie in
//! front of the playfield's front edge (no ball can be there), lamps and
//! plastics drawn are listed, and the glb loads within the loader's
//! budgets. Run with `--nocapture` for the numbers.

#[path = "mech_kit_common.rs"]
mod common;

use common::*;
use glam::DVec3;
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::parts::PartKind;
use pin_core::schema::table::SplineKind;
use pin_tablegen::parts::{MAX_PART_VERTICES, WireStyle, wire_model};

/// The ball-free side of the front edge: every vertex of the apron and the
/// trough cover lies at `y < 0` (the floor starts at `y = 0`).
fn front_of_playfield(points: &[V3]) -> bool {
    points.iter().all(|p| p[1] < 0.0)
}

fn polyline_distance(line: &[DVec3], p: DVec3) -> f64 {
    line.windows(2)
        .map(|w| {
            let ab = w[1] - w[0];
            let t = ((p - w[0]).dot(ab) / max_f64(ab.length_squared(), 1.0e-30)).clamp(0.0, 1.0);
            (w[0] + ab * t - p).length()
        })
        .fold(f64::INFINITY, min_f64)
}

/// REQ-VIS-001 / REQ-VIS-006 on greybox, apex_circuit, sky_deck and
/// feature_lab: wireform tubes on the physics rails, apron and trough cover
/// off the playfield, every kit-III node a non-collider after the
/// pre-existing nodes.
#[test]
fn req_vis_001_shipped_kit3_drawings_agree_with_the_physics() {
    let mut bad = Vec::new();
    for name in SHIPPED {
        let (l, t) = shipped(name);
        let g = gen_ok(&l, &t);
        let scene = scene_of(&g.glb, name);
        let parts = g
            .table
            .resolve_parts(&g.table.part_library().unwrap())
            .unwrap();
        for def in g
            .table
            .splines
            .iter()
            .filter(|s| s.kind == SplineKind::Wireform && !s.id.starts_with("tablegen:"))
        {
            let node = format!("visual:{}", def.id);
            let Some(m) = scene.meshes.iter().find(|m| m.name == node) else {
                bad.push(format!("{name}: `{node}` missing"));
                continue;
            };
            let wf = wire_model(def).unwrap();
            let n = wf.centerline().segment_count() * 64;
            let max_t = wf.centerline().max_t();
            let rails: [Vec<DVec3>; 2] = [0, 1].map(|side| {
                (0..=n)
                    .map(|k| {
                        let (a, b) = wf.rail_points(max_t * k as f32 / n as f32);
                        if side == 0 { a } else { b }.as_dvec3()
                    })
                    .collect()
            });
            // Group complete rings. Averaging eight vertices of a 16-sided
            // tube measures the centre of a semicircle instead of the rail.
            let wire = parts.iter().find(|p| {
                p.kind == PartKind::Wireform
                    && p.bind
                        .as_deref()
                        .is_some_and(|b| b.strip_prefix("splines:").unwrap_or(b) == def.id)
            });
            let style = WireStyle::of(&def.id, wire).unwrap();
            let sides = style.tube_sides;
            let radius = style.tube_radius;
            assert!(radius <= 1.5e-3);
            assert_eq!(
                m.positions.len() % (2 * sides),
                0,
                "{name}: {node} incomplete ring"
            );
            let rings = m.positions.len() / (2 * sides);
            assert!(rings >= 2, "{name}: {node} missing rail segments");
            let pt = |p: [f32; 3]| DVec3::from_array(p.map(f64::from));
            let mut worst = 0.0f64;
            let mut far = 0.0f64;
            for (rail, line) in rails.iter().enumerate() {
                let centres: Vec<DVec3> = (0..rings)
                    .map(|i| {
                        let s = (rail * rings + i) * sides;
                        m.positions[s..s + sides]
                            .iter()
                            .map(|&p| pt(p))
                            .sum::<DVec3>()
                            / sides as f64
                    })
                    .collect();
                // Check the reverse direction too. Every sampled physical
                // contact must lie inside the tube, even on its polygon's
                // flat side and between consecutive rings.
                let apothem = radius * libm::cos(std::f64::consts::PI / sides as f64);
                for &contact in line {
                    let d = polyline_distance(&centres, contact);
                    assert!(d < apothem, "{name}: {node} exposed contact on rail {rail}");
                    worst = max_f64(worst, d);
                }
                for (i, c) in centres.iter().enumerate() {
                    let start = (rail * rings + i) * sides;
                    for &p in &m.positions[start..start + sides] {
                        assert!(
                            (pt(p).distance(*c) - radius).abs() < 1.0e-6,
                            "{name}: {node} rail {rail}, ring {i} violates tube radius"
                        );
                    }
                    worst = max_f64(worst, polyline_distance(line, *c));
                    if i + 1 < centres.len() {
                        worst =
                            max_f64(worst, polyline_distance(line, (*c + centres[i + 1]) * 0.5));
                    }
                }
                let s0 = rail * rings * sides;
                for &p in &m.positions[s0..s0 + rings * sides] {
                    far = max_f64(far, polyline_distance(line, pt(p)));
                }
            }
            let owned: usize = scene
                .meshes
                .iter()
                .filter(|x| x.name == node || x.name.starts_with(&format!("{node}#")))
                .map(|x| x.positions.len())
                .sum();
            eprintln!(
                "{name}: `{node}` max centre-line deviation {:.4} mm, max vertex distance {:.4} mm \
                 (tube {:.2} mm), {} vertices ({} rings × 2 rails × {sides} sides), layer {}",
                worst * 1.0e3,
                far * 1.0e3,
                radius * 1.0e3,
                m.positions.len(),
                rings,
                m.extras.collision_layer.unwrap_or(0)
            );
            if worst > 0.5e-3 || far > radius + 0.5e-3 || owned > MAX_PART_VERTICES {
                bad.push(format!("{name}: `{node}` {worst} {far} {owned}"));
            }
            if m.extras.collider || m.extras.collision_layer != Some(def.layer) {
                bad.push(format!("{name}: `{node}` extras"));
            }
        }
        for owner in ["visual:apron", "visual:trough_cover"] {
            let Some(m) = scene.meshes.iter().find(|m| m.name == owner) else {
                bad.push(format!("{name}: `{owner}` missing"));
                continue;
            };
            let pts = world_mm(m);
            let b = Aabb::of(&pts);
            eprintln!(
                "{name}: `{owner}` x {:.1}..{:.1} y {:.1}..{:.1} z {:.1}..{:.1} mm",
                b.lo[0], b.hi[0], b.lo[1], b.hi[1], b.lo[2], b.hi[2]
            );
            if !front_of_playfield(&pts) || m.extras.collider {
                bad.push(format!("{name}: `{owner}` reaches the playfield"));
            }
        }
        for m in scene
            .meshes
            .iter()
            .filter(|m| m.name.starts_with("visual:lamp:") || m.name.starts_with("visual:part:"))
        {
            let b = Aabb::of(&world_mm(m));
            eprintln!(
                "{name}: `{}` x {:.1}..{:.1} y {:.1}..{:.1} z {:.2}..{:.2} mm",
                m.name, b.lo[0], b.hi[0], b.lo[1], b.hi[1], b.lo[2], b.hi[2]
            );
        }
        let lamps_with_position = g
            .table
            .lamps
            .iter()
            .filter(|l| l.position.is_some())
            .count();
        let plastics = g.table.parts.iter().filter(|p| p.bind.is_none()).count();
        eprintln!(
            "{name}: {lamps_with_position} lamps with a position, {plastics} unbound parts, {} nodes",
            scene.meshes.len()
        );
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}
