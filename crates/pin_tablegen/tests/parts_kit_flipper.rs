//! REQ-VIS-001 (SPEC §7.4, issue #104 acceptance 1), Independent Tester,
//! black box: the generated flipper visual (`pin_tablegen::parts::flipper_visual`)
//! agrees with the physics bat within 0.5 mm at the 9 angles
//! `rest + k·sweep/8` (k = 0..8) and at both zipper offsets.
//!
//! The oracle is pin_physics' own bat (`StraightCapsule::new` /
//! `CurvedBanana::from_config`, `FlipperTuning::default().bat_height_m` tall,
//! `BatShape::closest_point` signed distances) placed in the bat frame built
//! from `plane_axes(surface_normal)`; nothing the visual generator computes is
//! used to judge it.

#[path = "parts_kit_common.rs"]
mod common;

use common::*;
use glam::Vec3;
use pin_core::fmath::max_f64;
use pin_core::{FlipperConfig, FlipperShape};
use pin_tablegen::parts::{FlipperVisual, PartMesh, flipper_visual};

/// One flipper under test, with a label for messages.
struct Case {
    what: String,
    cfg: FlipperConfig,
}

const UP: [f32; 3] = [0.0, 0.0, 1.0];

/// A left flipper (rest −30°, sweep +50°) and its mirror image (rest 210°,
/// sweep −50°) for each shape, on a flat and a tilted mounting plane; the
/// tilted ones are zipper flippers.
fn cases(shapes: &[(&str, FlipperShape)]) -> Vec<Case> {
    let tilted = {
        let n = Vec3::new(0.25, -0.12, 0.96).normalize();
        n.to_array()
    };
    let mut out = Vec::new();
    for (name, shape) in shapes {
        out.push(Case {
            what: format!("{name} left"),
            cfg: flipper(*shape, [180.0, 120.0, 0.0], UP, -30.0, 50.0, None),
        });
        out.push(Case {
            what: format!("{name} right (mirror)"),
            cfg: flipper(*shape, [334.0, 120.0, 0.0], UP, 210.0, -50.0, None),
        });
        out.push(Case {
            what: format!("{name} left zipper, tilted plane"),
            cfg: flipper(
                *shape,
                [150.0, 300.0, 12.0],
                tilted,
                -25.0,
                45.0,
                Some([14.0, 6.0, 0.0]),
            ),
        });
        out.push(Case {
            what: format!("{name} right zipper (mirror)"),
            cfg: flipper(
                *shape,
                [360.0, 300.0, 0.0],
                UP,
                205.0,
                -45.0,
                Some([-10.0, 0.0, 0.0]),
            ),
        });
    }
    out
}

/// Straight capsules: standard, long and thin, strongly tapered, short and fat.
fn straight_cases() -> Vec<Case> {
    cases(&[
        ("standard", straight(76.0, 11.0, 6.5)),
        ("long thin", straight(110.0, 7.0, 4.0)),
        ("strongly tapered", straight(80.0, 16.0, 3.0)),
        ("short fat", straight(40.0, 14.0, 10.0)),
    ])
}

/// Bananas: arc radius just above length/2 to nearly straight, both signs of
/// `arc_sweep_deg` (and, through the mirror cases, of `sweep_angle_deg`).
fn banana_cases() -> Vec<Case> {
    cases(&[
        ("banana tight", banana(70.0, 35.5, 30.0, 8.0)),
        ("banana medium", banana(76.0, 60.0, -20.0, 9.0)),
        ("banana gentle", banana(80.0, 200.0, 10.0, 10.0)),
        ("banana nearly straight", banana(72.0, 5000.0, -5.0, 7.0)),
    ])
}

fn is_banana(cfg: &FlipperConfig) -> bool {
    matches!(cfg.shape, FlipperShape::CurvedBanana { .. })
}

/// The 9 angles `rest + k·sweep/8`.
fn angles(cfg: &FlipperConfig) -> Vec<f32> {
    (0..=8)
        .map(|k| cfg.rest_angle_deg + k as f32 * cfg.sweep_angle_deg / 8.0)
        .collect()
}

/// Slides 0 and `|zipper_slide_axis_mm|` (only 0 without a zipper).
fn slides(cfg: &FlipperConfig) -> Vec<f32> {
    let l = slide_len_mm(cfg);
    if l > 0.0 { vec![0.0, l] } else { vec![0.0] }
}

fn visual(c: &Case, angle: f32, slide: f32) -> FlipperVisual {
    flipper_visual(&c.cfg, angle, slide)
        .unwrap_or_else(|e| panic!("{}: flipper_visual({angle}, {slide}) failed: {e}", c.what))
}

/// Every pose of every case: `(case, angle, slide)`.
fn poses(cases: &[Case]) -> Vec<(&Case, f32, f32)> {
    let mut out = Vec::new();
    for c in cases {
        for a in angles(&c.cfg) {
            for s in slides(&c.cfg) {
                out.push((c, a, s));
            }
        }
    }
    out
}

// ------------------------------------------------------------------ silhouette

/// The silhouette as a vertex loop (a repeated closing vertex dropped), mm.
fn silhouette_loop(v: &FlipperVisual) -> Vec<V3> {
    let mut pts: Vec<V3> = v.silhouette_mm.iter().map(|p| f64v(*p)).collect();
    if pts.len() > 1 && dist(pts[0], pts[pts.len() - 1]) < 1e-6 {
        pts.pop();
    }
    pts
}

/// Twice the signed area of the loop projected on the mounting plane, the
/// sign taken about `n` (positive = counter-clockwise about `n`).
fn signed_area_about(pts: &[V3], n: V3) -> f64 {
    let mut s = [0.0; 3];
    for i in 0..pts.len() {
        let c = cross(pts[i], pts[(i + 1) % pts.len()]);
        s = add(s, c);
    }
    dot(s, n)
}

/// Whether two segments in the plane (2-D coordinates) properly intersect.
fn segments_cross(a: [f64; 2], b: [f64; 2], c: [f64; 2], d: [f64; 2]) -> bool {
    let orient = |p: [f64; 2], q: [f64; 2], r: [f64; 2]| {
        (q[0] - p[0]) * (r[1] - p[1]) - (q[1] - p[1]) * (r[0] - p[0])
    };
    let (o1, o2) = (orient(a, b, c), orient(a, b, d));
    let (o3, o4) = (orient(c, d, a), orient(c, d, b));
    o1 * o2 < 0.0 && o3 * o4 < 0.0
}

/// Checks one pose's silhouette against the physics bat; returns an error
/// description.
fn check_silhouette(c: &Case, angle: f32, slide: f32, v: &FlipperVisual) -> Result<(), String> {
    let what = format!("{} at {angle}° slide {slide} mm", c.what);
    let bat = PhysBat::of(&c.cfg);
    let frame = BatFrame::new(&c.cfg, angle, slide);
    let pivot_mm = scale(frame.pivot, 1000.0);
    let pts = silhouette_loop(v);
    let min = if is_banana(&c.cfg) { 48 } else { 32 };
    if pts.len() < min {
        return Err(format!(
            "{what}: silhouette has {} vertices, at least {min} required",
            pts.len()
        ));
    }
    if pts.iter().flatten().any(|x| !x.is_finite()) {
        return Err(format!("{what}: silhouette has a non-finite vertex"));
    }
    // On the mounting plane through the pivot.
    for p in &pts {
        let off = dot(sub(*p, pivot_mm), frame.z);
        if off.abs() > TOL_MM {
            return Err(format!(
                "{what}: silhouette vertex {p:?} is {off:.3} mm off the mounting plane"
            ));
        }
    }
    // Counter-clockwise about the normal, and a simple closed loop.
    let rel: Vec<V3> = pts.iter().map(|p| sub(*p, pivot_mm)).collect();
    let area = signed_area_about(&rel, frame.z);
    if area <= 0.0 {
        return Err(format!(
            "{what}: silhouette is not counter-clockwise about the surface normal (2A = {area:.3})"
        ));
    }
    let plane: Vec<[f64; 2]> = rel
        .iter()
        .map(|p| [dot(*p, frame.x), dot(*p, frame.y)])
        .collect();
    let n = plane.len();
    for i in 0..n {
        for j in i + 2..n {
            if i == 0 && j == n - 1 {
                continue;
            }
            if segments_cross(plane[i], plane[(i + 1) % n], plane[j], plane[(j + 1) % n]) {
                return Err(format!(
                    "{what}: silhouette edges {i} and {j} cross (the loop is not simple)"
                ));
            }
        }
    }
    // Every vertex on the physics surface: as given (in the mounting plane)
    // and, stricter, in plan at mid-height of the bat.
    let mut far = 0.0f64;
    for p in &pts {
        let local = frame.local(scale(*p, 0.001));
        let d = bat.closest(local).distance;
        if d.abs() > TOL_M || d.is_nan() {
            return Err(format!(
                "{what}: silhouette vertex {p:?} is {:.3} mm from the physics bat",
                d * 1000.0
            ));
        }
        let d = bat.plan_distance(local);
        if d.abs() > TOL_M || d.is_nan() {
            return Err(format!(
                "{what}: silhouette vertex {p:?} is {:.3} mm from the bat outline in plan",
                d * 1000.0
            ));
        }
        far = max_f64(far, dist(*p, pivot_mm));
    }
    let reach = f64::from(bat.reach()) * 1000.0;
    if (far - reach).abs() > TOL_MM {
        return Err(format!(
            "{what}: silhouette reaches {far:.3} mm from the pivot, the bat {reach:.3} mm"
        ));
    }
    // Coverage: every physics outline point is within 0.5 mm of the
    // silhouette polyline (the visual is not smaller than the collider).
    for q in outline_samples(&bat) {
        let w = scale(frame.world(from_glam(q)), 1000.0);
        let d = dist_to_polyline(w, &pts, true);
        if d > TOL_MM {
            return Err(format!(
                "{what}: physics outline point {:?} (bat frame, mm) is {d:.3} mm from the silhouette",
                scale(from_glam(q), 1000.0)
            ));
        }
    }
    Ok(())
}

/// Points of the physics bat's outline in the mounting plane (bat frame,
/// metres, z = 0): a grid of outside points projected onto the surface by the
/// oracle at mid-height.
fn outline_samples(bat: &PhysBat) -> Vec<Vec3> {
    let reach = bat.reach();
    let step = 0.002f32;
    let lo = -reach - 0.004;
    let hi = reach + 0.004;
    let n = ((hi - lo) / step) as i32;
    let h = bat.height() * 0.5;
    let mut out = Vec::new();
    for i in 0..=n {
        for j in 0..=n {
            let q = Vec3::new(lo + i as f32 * step, lo + j as f32 * step, h);
            let cp = bat.closest(q);
            if cp.distance > 0.0 && cp.distance <= 0.006 {
                out.push(Vec3::new(cp.point.x, cp.point.y, 0.0));
            }
        }
    }
    out
}

// ------------------------------------------------------------------ meshes

/// Mesh well-formedness: non-empty, triangle list in range, finite
/// positions, one unit normal per vertex, a material name.
fn check_mesh(what: &str, m: &PartMesh) -> Result<(), String> {
    if m.positions.is_empty() || m.indices.is_empty() {
        return Err(format!("{what}: empty mesh"));
    }
    if !m.indices.len().is_multiple_of(3) {
        return Err(format!(
            "{what}: {} indices, not a triangle list",
            m.indices.len()
        ));
    }
    if let Some(i) = m.indices.iter().find(|&&i| i as usize >= m.positions.len()) {
        return Err(format!(
            "{what}: index {i} out of range ({} vertices)",
            m.positions.len()
        ));
    }
    if m.positions.iter().flatten().any(|x| !x.is_finite()) {
        return Err(format!("{what}: non-finite position"));
    }
    if m.normals.len() != m.positions.len() {
        return Err(format!(
            "{what}: {} normals for {} positions",
            m.normals.len(),
            m.positions.len()
        ));
    }
    for n in &m.normals {
        let l = norm(f64v(*n));
        if !l.is_finite() || (l - 1.0).abs() > 1e-3 {
            return Err(format!("{what}: normal {n:?} has length {l}"));
        }
    }
    if m.material.trim().is_empty() {
        return Err(format!("{what}: empty material name"));
    }
    Ok(())
}

/// Every vertex of bat, rubber and shaft is not outside the physics bat
/// (signed distance ≤ +0.5 mm), and the rubber's outer vertices lie on the
/// physics surface within 0.5 mm.
fn check_meshes(c: &Case, angle: f32, slide: f32, v: &FlipperVisual) -> Result<(), String> {
    let what = format!("{} at {angle}° slide {slide} mm", c.what);
    let bat = PhysBat::of(&c.cfg);
    let frame = BatFrame::new(&c.cfg, angle, slide);
    for (part, m) in [("bat", &v.bat), ("rubber", &v.rubber), ("shaft", &v.shaft)] {
        check_mesh(&format!("{what}: {part}"), m)?;
        for p in &m.positions {
            let d = bat.closest(frame.local(f64v(*p))).distance;
            if d > TOL_M || d.is_nan() {
                return Err(format!(
                    "{what}: {part} vertex {p:?} is {:.3} mm outside the physics bat",
                    d * 1000.0
                ));
            }
        }
    }
    check_rubber_outer(&what, &bat, &frame, &v.rubber)
}

/// The rubber's outer vertices: those at the largest distance from the bat's
/// centre line among the rubber vertices of the same side and station (within
/// 2 mm along the centre line). Each must lie within 0.5 mm of the physics
/// surface in plan.
fn check_rubber_outer(
    what: &str,
    bat: &PhysBat,
    frame: &BatFrame,
    rubber: &PartMesh,
) -> Result<(), String> {
    let line = bat.centre_line();
    let cum: Vec<f64> = std::iter::once(0.0)
        .chain(line.windows(2).scan(0.0, |s, w| {
            *s += dist(w[0], w[1]);
            Some(*s)
        }))
        .collect();
    // (station along the centre line m, side, distance from it m, plan distance)
    let mut info = Vec::new();
    for p in &rubber.positions {
        let l = frame.local(f64v(*p));
        let q = [f64::from(l.x), f64::from(l.y), 0.0];
        let mut best = (f64::INFINITY, 0.0, 0.0);
        for (k, w) in line.windows(2).enumerate() {
            let ab = sub(w[1], w[0]);
            let t = (dot(sub(q, w[0]), ab) / dot(ab, ab)).clamp(0.0, 1.0);
            let c = add(w[0], scale(ab, t));
            let d = dist(q, c);
            if d < best.0 {
                let side = cross(ab, sub(q, c))[2];
                best = (d, cum[k] + t * norm(ab), side);
            }
        }
        let side = if best.2 >= 0.0 { 1 } else { -1 };
        info.push((best.1, side, best.0, bat.plan_distance(l)));
    }
    let mut outer = 0;
    for (i, a) in info.iter().enumerate() {
        let dominated = info
            .iter()
            .any(|b| b.1 == a.1 && (b.0 - a.0).abs() <= 0.002 && b.2 > a.2 + 0.000_25);
        if dominated {
            continue;
        }
        outer += 1;
        if a.3.abs() > TOL_M {
            return Err(format!(
                "{what}: rubber outer vertex {:?} is {:.3} mm from the physics surface",
                rubber.positions[i],
                a.3 * 1000.0
            ));
        }
    }
    if outer == 0 {
        return Err(format!("{what}: the rubber has no outer vertex"));
    }
    Ok(())
}

/// Rodrigues rotation of `p` by `angle` (radians) about the axis `n` through
/// `origin`.
fn rotate_about(p: V3, origin: V3, n: V3, angle: f64) -> V3 {
    let v = sub(p, origin);
    let (s, c) = (libm::sin(angle), libm::cos(angle));
    let r = add(
        add(scale(v, c), scale(cross(n, v), s)),
        scale(n, dot(n, v) * (1.0 - c)),
    );
    add(origin, r)
}

fn assert_all(results: Vec<Result<(), String>>) {
    let errors: Vec<String> = results.into_iter().filter_map(Result::err).collect();
    assert!(
        errors.is_empty(),
        "{} failure(s):\n{}",
        errors.len(),
        errors
            .iter()
            .take(20)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}

// ------------------------------------------------------------------ tests

/// REQ-VIS-001 acceptance 1: every straight-capsule silhouette vertex is
/// within 0.5 mm of the physics bat at the 9 angles and both zipper offsets;
/// the silhouette is closed, CCW about the normal, on the mounting plane,
/// reaches `length + tip radius` and covers the collider.
#[test]
fn req_vis_001_straight_silhouette_matches_physics_bat_at_nine_angles_and_both_slides() {
    let cases = straight_cases();
    let results = poses(&cases)
        .into_iter()
        .map(|(c, a, s)| check_silhouette(c, a, s, &visual(c, a, s)))
        .collect();
    assert_all(results);
}

/// REQ-VIS-001 acceptance 1: the same for curved bananas (reach
/// `length + tube radius`, at least 48 silhouette vertices).
#[test]
fn req_vis_001_banana_silhouette_matches_physics_bat_at_nine_angles_and_both_slides() {
    let cases = banana_cases();
    let results = poses(&cases)
        .into_iter()
        .map(|(c, a, s)| check_silhouette(c, a, s, &visual(c, a, s)))
        .collect();
    assert_all(results);
}

/// REQ-VIS-001: bat, rubber and shaft meshes are well formed and never
/// outside the physics bat; the rubber's outer surface is the bat surface.
#[test]
fn req_vis_001_flipper_meshes_stay_inside_the_physics_bat_and_rubber_is_on_its_surface() {
    let mut cases = straight_cases();
    cases.extend(banana_cases());
    let results = poses(&cases)
        .into_iter()
        .map(|(c, a, s)| check_meshes(c, a, s, &visual(c, a, s)))
        .collect();
    assert_all(results);
}

/// REQ-VIS-001: the visual is the same rigid body in every pose: the mesh at
/// angle a + Δ is the mesh at a turned by Δ about the pivot axis, and a slide
/// moves every vertex by exactly the slide vector (1e-4 m).
#[test]
fn req_vis_001_flipper_mesh_is_rigid_under_rotation_and_slide() {
    let mut cases = straight_cases();
    cases.extend(banana_cases());
    let mut errors = Vec::new();
    for c in &cases {
        let rest = c.cfg.rest_angle_deg;
        for s in slides(&c.cfg) {
            let base = visual(c, rest, s);
            let frame = BatFrame::new(&c.cfg, rest, s);
            for a in angles(&c.cfg).into_iter().skip(1) {
                let turned = visual(c, a, s);
                let delta = f64::from(a - rest).to_radians();
                for (part, m0, m1) in [
                    ("bat", &base.bat, &turned.bat),
                    ("rubber", &base.rubber, &turned.rubber),
                    ("shaft", &base.shaft, &turned.shaft),
                ] {
                    if m0.positions.len() != m1.positions.len() || m0.indices != m1.indices {
                        errors.push(format!(
                            "{}: {part} topology differs between {rest}° and {a}°",
                            c.what
                        ));
                        continue;
                    }
                    for (p0, p1) in m0.positions.iter().zip(&m1.positions) {
                        let want = rotate_about(f64v(*p0), frame.pivot, frame.z, delta);
                        let d = dist(want, f64v(*p1));
                        if d > 1e-4 {
                            errors.push(format!(
                                "{}: {part} vertex at {a}° is {:.4} mm from the rotated rest pose",
                                c.what,
                                d * 1000.0
                            ));
                            break;
                        }
                    }
                }
            }
        }
        let l = slide_len_mm(&c.cfg);
        if l > 0.0 {
            let shift = scale(
                unit(f64v(c.cfg.zipper_slide_axis_mm.unwrap())),
                f64::from(l) * 0.001,
            );
            for a in angles(&c.cfg) {
                let v0 = visual(c, a, 0.0);
                let v1 = visual(c, a, l);
                for (part, m0, m1) in [
                    ("bat", &v0.bat, &v1.bat),
                    ("rubber", &v0.rubber, &v1.rubber),
                    ("shaft", &v0.shaft, &v1.shaft),
                ] {
                    if m0.positions.len() != m1.positions.len() {
                        errors.push(format!(
                            "{}: {part} topology changes with the slide",
                            c.what
                        ));
                        continue;
                    }
                    for (p0, p1) in m0.positions.iter().zip(&m1.positions) {
                        let d = dist(add(f64v(*p0), shift), f64v(*p1));
                        if d > 1e-4 {
                            errors.push(format!(
                                "{}: {part} vertex at {a}° moves {:.4} mm off the slide vector",
                                c.what,
                                d * 1000.0
                            ));
                            break;
                        }
                    }
                }
            }
        }
    }
    assert!(errors.is_empty(), "{}", errors.join("\n"));
}

/// REQ-VIS-001 / R11: a shape the physics cannot build is an error, never a
/// panic or a mesh (NaN length, non-positive radius, a banana arc shorter
/// than its chord allows).
#[test]
fn req_vis_001_invalid_flipper_shapes_are_errors() {
    for shape in [
        straight(f32::NAN, 11.0, 6.5),
        straight(76.0, -1.0, 6.5),
        straight(76.0, 11.0, 0.0),
        banana(70.0, 30.0, 20.0, 8.0),
        banana(70.0, 40.0, 20.0, 0.0),
        banana(f32::INFINITY, 40.0, 20.0, 8.0),
    ] {
        let cfg = flipper(shape, [180.0, 120.0, 0.0], UP, -30.0, 50.0, None);
        match flipper_visual(&cfg, -30.0, 0.0) {
            Ok(_) => panic!("{shape:?}: expected an error"),
            Err(e) => assert!(!e.to_string().is_empty(), "{shape:?}: empty Display"),
        }
    }
    // Determinism (R3): the same call twice gives the same visual.
    let cfg = flipper(
        straight(76.0, 11.0, 6.5),
        [180.0, 120.0, 0.0],
        UP,
        -30.0,
        50.0,
        None,
    );
    let a = flipper_visual(&cfg, -10.0, 0.0).unwrap();
    let b = flipper_visual(&cfg, -10.0, 0.0).unwrap();
    assert_eq!(a.silhouette_mm, b.silhouette_mm);
    assert_eq!(a.bat.positions, b.bat.positions);
}
