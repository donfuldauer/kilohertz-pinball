//! Issue #382 (KP-161), SPEC §7.4 REQ-VIS-001: the generated wireform tubes
//! follow the physics rails. For every wireform whose ring count was not
//! capped by the vertex budget, every ring centre and every chord midpoint
//! between consecutive ring centres of both tubes is within 0.5 mm of the
//! dense physics rail polyline, and every tube vertex is the tube radius from
//! its ring centre. Black-box: public API only. The tolerance is fixed.

use glam::DVec3;
use pin_core::schema::parts::{PartKind, Placement, ResolvedPart, StyleFields};
use pin_core::schema::table::{SplineDef, SplineKind};
use pin_physics::world::Wireform;
use pin_tablegen::parts::{
    KitScene, MAX_PART_VERTICES, MAX_SUPPORTS, MechNode, rail_params, wire_model, wireform_visual,
};
use proptest::prelude::*;

/// The fixed check tolerance, metres (REQ-VIS-001: 0.5 mm).
const TOL: f64 = 0.5e-3;

fn scene() -> KitScene {
    KitScene {
        floor: Some([[0.0, 0.0], [0.514, 1.07]]),
        posts: Vec::new(),
        front_closed: false,
        min_collider_y: 0.0,
        ball_radius_m: 0.0135,
    }
}

fn wire_style(radius_mm: f32, sides: u32) -> ResolvedPart {
    ResolvedPart {
        name: "wire_style".into(),
        kind: PartKind::Wireform,
        style: "wireform".into(),
        bind: None,
        fields: StyleFields {
            tube_radius: Some(radius_mm),
            tube_sides: Some(sides),
            ..StyleFields::default()
        },
        material: None,
        trim_material: None,
        placement: Placement {
            position: [0.0; 3],
            rotation_deg: [0.0; 3],
        },
    }
}

fn spline(points: Vec<[f32; 3]>, rolls: Option<Vec<f32>>, gauge: f32) -> SplineDef {
    SplineDef {
        id: "w".into(),
        kind: SplineKind::Wireform,
        layer: 1,
        gauge: Some(gauge),
        points,
        roll_deg: rolls,
    }
}

/// Build the points: start `p0`, heading `a0`, then per point push, turn, step.
fn build_points(
    p0: [f32; 3],
    a0: f32,
    turns: &[f32],
    steps: &[f32],
    rises: &[f32],
) -> Vec<[f32; 3]> {
    let mut points = Vec::new();
    let mut p = p0;
    let mut a = a0;
    for i in 0..turns.len() {
        points.push(p);
        a += turns[i];
        p = [
            p[0] + steps[i] * libm::cosf(a),
            p[1] + steps[i] * libm::sinf(a),
            p[2] + rises[i],
        ];
    }
    points
}

fn dist_to_polyline(line: &[DVec3], p: DVec3) -> f64 {
    let mut best = f64::INFINITY;
    for w in line.windows(2) {
        let ab = w[1] - w[0];
        let l2 = ab.length_squared();
        let t = if l2 > 1.0e-30 {
            ((p - w[0]).dot(ab) / l2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        let d = (w[0] + ab * t - p).length();
        if d < best {
            best = d;
        }
    }
    best
}

fn dense_rails(wf: &Wireform) -> [Vec<DVec3>; 2] {
    let n = wf.centerline().segment_count() * 64;
    let max_t = wf.centerline().max_t();
    [0usize, 1].map(|side| {
        (0..=n)
            .map(|k| {
                let (a, b) = wf.rail_points(max_t * k as f32 / n as f32);
                if side == 0 { a } else { b }.as_dvec3()
            })
            .collect()
    })
}

fn cap_for(sides: usize) -> usize {
    (MAX_PART_VERTICES - MAX_SUPPORTS * 48) / (2 * sides)
}

/// Run the generator and every check; `Ok(uncapped)` or a failure message.
fn check(def: &SplineDef, radius_mm: f32, sides: u32) -> Result<bool, String> {
    let sides_us = sides as usize;
    let wf = wire_model(def).map_err(|e| format!("wire_model: {e:?}"))?;
    let part = wire_style(radius_mm, sides);
    let nodes: Vec<MechNode> = wireform_visual(def, Some(&part), None, &scene())
        .map_err(|e| format!("wireform_visual: {e:?}"))?;
    let again = wireform_visual(def, Some(&part), None, &scene())
        .map_err(|e| format!("wireform_visual (2nd): {e:?}"))?;
    if nodes.len() != again.len()
        || nodes.iter().zip(&again).any(|(a, b)| {
            a.name != b.name
                || a.mesh.positions != b.mesh.positions
                || a.mesh.indices != b.mesh.indices
        })
    {
        return Err("not deterministic".into());
    }
    let total: usize = nodes.iter().map(|n| n.mesh.positions.len()).sum();
    if total > MAX_PART_VERTICES {
        return Err(format!("{total} vertices > {MAX_PART_VERTICES}"));
    }
    for n in &nodes {
        let len = n.mesh.positions.len() as u32;
        if n.mesh.indices.len() % 3 != 0 || n.mesh.indices.iter().any(|&i| i >= len) {
            return Err(format!("bad indices in {}", n.name));
        }
        if n.mesh.positions.iter().flatten().any(|v| !v.is_finite()) {
            return Err(format!("non-finite position in {}", n.name));
        }
    }
    let first = nodes.first().ok_or("no nodes")?;
    if first.name != "visual:w" || first.owner != "w" || first.layer != 1 || first.moving {
        return Err(format!("unexpected first node {}", first.name));
    }
    let pos = &first.mesh.positions;
    if pos.is_empty() || pos.len() % (2 * sides_us) != 0 {
        return Err(format!("{} vertices not a multiple of 2*sides", pos.len()));
    }
    let rings = pos.len() / (2 * sides_us);
    let uncapped = rail_params(&wf, 4.5e-4, cap_for(sides_us)).is_some();
    let rails = dense_rails(&wf);
    let radius = f64::from(radius_mm) * 1.0e-3;
    let pt = |p: [f32; 3]| DVec3::from_array(p.map(f64::from));
    for (rail, line) in rails.iter().enumerate() {
        let mut centres = Vec::with_capacity(rings);
        for i in 0..rings {
            let s = (rail * rings + i) * sides_us;
            let ring = &pos[s..s + sides_us];
            let c = ring.iter().map(|&p| pt(p)).sum::<DVec3>() / sides_us as f64;
            for &v in ring {
                let r = (pt(v) - c).length();
                if (r - radius).abs() > 2.0e-6 {
                    return Err(format!(
                        "rail {rail} ring {i}: vertex radius {r} vs tube radius {radius}"
                    ));
                }
                let d = dist_to_polyline(line, pt(v));
                if d > radius + TOL {
                    return Err(format!(
                        "rail {rail} ring {i}: vertex {d} from rail > radius + 0.5 mm"
                    ));
                }
            }
            let d = dist_to_polyline(line, c);
            if d > TOL {
                return Err(format!("rail {rail} ring {i}: centre {d} m from rail"));
            }
            centres.push(c);
        }
        if uncapped {
            for i in 0..rings.saturating_sub(1) {
                let m = (centres[i] + centres[i + 1]) * 0.5;
                let d = dist_to_polyline(line, m);
                if d > TOL {
                    return Err(format!(
                        "rail {rail}: chord midpoint of ring {i} is {d} m from rail ({rings} rings)"
                    ));
                }
            }
        }
    }
    Ok(uncapped)
}

/// REQ-VIS-001 (SPEC §7.4), issue #382: the minimal failing input from CI run
/// 47606664659 (chord midpoint of ring 75 was 0.511 mm off) now follows the
/// rails within 0.5 mm.
#[test]
fn req_vis_001_issue_382_minimal_case_follows_the_rails() {
    let turns = [
        0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.2934345, 0.20353326, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0,
        0.0, 0.0f32,
    ];
    let steps = [
        25.0, 25.0, 66.69216, 25.0, 25.0, 62.99348, 73.9553, 43.50791, 43.34104, 54.201424,
        72.558044, 25.0, 25.0, 67.70953, 25.0, 25.0, 25.0f32,
    ];
    let rises = [
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        -3.7410643,
        5.2481456,
        5.864428,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        0.0,
        -7.113954f32,
    ];
    let rolls = vec![
        -36.820053,
        10.362515,
        -35.632668,
        15.475098,
        16.879211,
        10.247551,
        -1.2780309,
        8.966606,
        -31.285578,
        35.616684,
        -12.058272,
        -0.356823,
        15.068472,
        31.266726,
        27.841915,
        37.95902,
        2.8206723f32,
    ];
    let points = build_points([250.0, 300.0, 60.0], 1.2, &turns, &steps, &rises);
    assert_eq!(points.len(), 17);
    let def = spline(points, Some(rolls), 33.68863);
    let uncapped = check(&def, 3.7866464, 8).unwrap_or_else(|e| panic!("{e}"));
    assert!(uncapped, "the minimal case must be within the ring budget");
}

#[allow(clippy::type_complexity)]
fn wire_strategy() -> impl Strategy<
    Value = (
        Vec<f32>,
        Vec<f32>,
        Vec<f32>,
        Vec<f32>,
        bool,
        f32,
        u32,
        f32,
        [f32; 3],
        f32,
    ),
> {
    (2usize..=30).prop_flat_map(|n| {
        (
            proptest::collection::vec(-0.6f32..0.6, n),
            proptest::collection::vec(25.0f32..80.0, n),
            proptest::collection::vec(-8.0f32..8.0, n),
            proptest::collection::vec(-40.0f32..40.0, n),
            any::<bool>(),
            8.0f32..40.0,
            prop_oneof![Just(3u32), Just(8u32), Just(16u32), Just(64u32)],
            0.5f32..4.0,
            [100.0f32..400.0, 100.0f32..900.0, 20.0f32..100.0],
            0.0f32..std::f32::consts::TAU,
        )
    })
}

#[allow(clippy::too_many_arguments)]
fn def_of(
    turns: &[f32],
    steps: &[f32],
    rises: &[f32],
    rolls: &[f32],
    rolled: bool,
    gauge: f32,
    p0: [f32; 3],
    a0: f32,
) -> SplineDef {
    let points = build_points(p0, a0, turns, steps, rises);
    spline(points, rolled.then(|| rolls.to_vec()), gauge)
}

proptest! {
    /// REQ-VIS-001 (SPEC §7.4), issue #382: random valid wireforms, ring
    /// centres, chord midpoints (when uncapped) and vertices follow the
    /// rails within 0.5 mm; deterministic; at most 3000 vertices.
    #[test]
    fn req_vis_001_random_wireforms_chords_on_rails(
        (turns, steps, rises, rolls, rolled, gauge, sides, radius, p0, a0) in wire_strategy()
    ) {
        let def = def_of(&turns, &steps, &rises, &rolls, rolled, gauge, p0, a0);
        if let Err(e) = check(&def, radius, sides) {
            prop_assert!(false, "{}", e);
        }
    }

    /// REQ-VIS-001 (SPEC §7.4), issue #382: `rail_params` at 2e-4 m, when it
    /// fits, is strictly increasing from 0 to `max_t` within the cap; when
    /// 4.5e-4 m fits, rail 0 has at least two rings.
    #[test]
    fn req_vis_001_more_rings_never_drift(
        (turns, steps, rises, rolls, rolled, gauge, sides, radius, p0, a0) in wire_strategy()
    ) {
        let def = def_of(&turns, &steps, &rises, &rolls, rolled, gauge, p0, a0);
        let wf = wire_model(&def).map_err(|e| TestCaseError::fail(format!("{e:?}")))?;
        let cap = cap_for(sides as usize);
        if let Some(v) = rail_params(&wf, 2.0e-4, cap) {
            prop_assert!(v.len() <= cap);
            prop_assert!(!v.is_empty());
            prop_assert_eq!(v[0], 0.0f32);
            prop_assert_eq!(*v.last().unwrap(), wf.centerline().max_t());
            prop_assert!(v.windows(2).all(|w| w[1] > w[0]), "not strictly increasing");
        }
        if rail_params(&wf, 4.5e-4, cap).is_some() {
            let nodes = wireform_visual(&def, Some(&wire_style(radius, sides)), None, &scene())
                .map_err(|e| TestCaseError::fail(format!("{e:?}")))?;
            let rings = nodes[0].mesh.positions.len() / (2 * sides as usize);
            prop_assert!(rings >= 2, "{rings} rings");
        }
    }
}

/// REQ-VIS-001 (SPEC §7.4), issue #382: a fixed grid of tightly rolled
/// curves, all within 0.5 mm; at least half stay within the ring budget so
/// the chord check is not vacuous.
#[test]
fn req_vis_001_stress_sweep_rolled_curves() {
    let mut total = 0usize;
    let mut uncapped_n = 0usize;
    for gauge in [10.0f32, 20.0, 33.7, 40.0] {
        for turn in [0.3f32, 0.6] {
            for rise in [0.0f32, 8.0] {
                for step in [25.0f32, 80.0] {
                    for n in [6usize, 12] {
                        let rolls: Vec<f32> = (0..n)
                            .map(|i| if i % 2 == 0 { 40.0 } else { -40.0 })
                            .collect();
                        let def = spline(
                            build_points(
                                [250.0, 300.0, 60.0],
                                1.2,
                                &vec![turn; n],
                                &vec![step; n],
                                &vec![rise; n],
                            ),
                            Some(rolls),
                            gauge,
                        );
                        total += 1;
                        match check(&def, 2.0, 8) {
                            Ok(u) => uncapped_n += usize::from(u),
                            Err(e) => panic!(
                                "gauge {gauge} turn {turn} rise {rise} step {step} n {n}: {e}"
                            ),
                        }
                    }
                }
            }
        }
    }
    println!("stress sweep: {uncapped_n} of {total} uncapped");
    assert!(uncapped_n * 2 >= total, "{uncapped_n} of {total} uncapped");
}
