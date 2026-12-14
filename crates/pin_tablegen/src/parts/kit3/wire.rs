//! Wireform rails (two tubes on the physics rails), their supports, and
//! plastic ramps (floor, side walls, entry flap) on a wireform spline.

use super::{
    KitScene, MAX_PART_VERTICES, append_mesh, faces, invalid, node, size_m, unit32, within_budget,
};
use crate::layout::mesh::{self, FACET_TOLERANCE_M, Mesh};
use crate::parts::PartsError;
use crate::parts::mechs::MechNode;
use crate::parts::mechs::shapes::f32x3;
use crate::parts::surface::segment_distance;
use glam::{DVec3, Vec3};
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::parts::ResolvedPart;
use pin_core::schema::table::SplineDef;
use pin_physics::world::{CubicSpline, Wireform};

/// Radius of a wireform support rod, mm.
pub const SUPPORT_RADIUS_MM: f32 = 1.0;
/// Most supports of one wireform.
pub const MAX_SUPPORTS: usize = 8;
/// Length of a plastic ramp's entry flap behind the spline start, mm.
pub const FLAP_LENGTH_MM: f32 = 12.0;
/// How far a plastic ramp's floor lies below the plane of the rail axes,
/// mm (inside the 0.5 mm agreement).
pub const FLOOR_DROP_MM: f32 = 0.25;
/// Most through-points of a wireform spline the drawing accepts.
const MAX_SPLINE_POINTS: usize = 4096;
/// Chord tolerances (m) tried in turn until the rings fit the vertex
/// budget; the last keeps the tube axes within 0.45 mm of the rails.
const RING_TOLERANCES_M: [f64; 6] = [FACET_TOLERANCE_M, 5.0e-5, 1.0e-4, 2.0e-4, 3.0e-4, 4.5e-4];
/// Roll probes per segment for the roll-variation estimate.
const ROLL_PROBES: usize = 32;
/// Rail samples per chord for the measured chord deviation.
const SAG_PROBES: usize = 16;
/// Sub-steps of the support position refinement.
const SUPPORT_REFINE: usize = 32;
/// Default tube radius, mm (SPEC A.5).
const TUBE_RADIUS_MM: f32 = 1.5;
/// Default tube sides (SPEC A.5).
const TUBE_SIDES: u32 = 8;
/// Default plastic ramp `width`, `height`, `thickness`, mm (SPEC A.5).
const RAMP_MM: [f32; 3] = [60.0, 25.0, 3.0];

/// The tube style of a wireform: bound `wireform` part's, else SPEC A.5's
/// defaults (1.5 mm, 8 sides, `chrome`).
#[derive(Clone, Debug, PartialEq)]
pub struct WireStyle {
    /// Tube radius, m.
    pub tube_radius: f64,
    /// Tube sides, 3 to 64.
    pub tube_sides: usize,
    /// Library material of the tubes and supports.
    pub material: String,
}

/// The style of a plastic ramp on a wireform (m).
#[derive(Clone, Debug, PartialEq)]
pub struct RampStyle {
    /// Floor width, across the rails.
    pub width: f64,
    /// Side wall height above the floor.
    pub height: f64,
    /// Side wall thickness.
    pub thickness: f64,
    /// Library material of the floor.
    pub material: String,
    /// Library material of the walls and the flap.
    pub trim_material: String,
}

impl WireStyle {
    /// The style of the `wireform` part `wire` (`None`: the defaults).
    ///
    /// # Errors
    /// [`PartsError::InvalidPart`] naming `id` for a tube radius or side
    /// count the drawing cannot take.
    pub fn of(id: &str, wire: Option<&ResolvedPart>) -> Result<WireStyle, PartsError> {
        let f = wire.map(|p| &p.fields);
        let tube_radius = size_m(
            id,
            "tube_radius",
            f.and_then(|f| f.tube_radius).unwrap_or(TUBE_RADIUS_MM),
        )?;
        let sides = f.and_then(|f| f.tube_sides).unwrap_or(TUBE_SIDES);
        if !(3..=64).contains(&sides) {
            return Err(invalid(
                id,
                "tube_sides",
                format!("must be 3 to 64, got {sides}"),
            ));
        }
        let material = wire
            .and_then(|p| p.material.as_ref())
            .map_or_else(|| "chrome".to_owned(), |m| m.def.id.clone());
        Ok(WireStyle {
            tube_radius,
            tube_sides: sides as usize,
            material,
        })
    }
}

impl RampStyle {
    /// The style of the `plastic_ramp` part `ramp`.
    ///
    /// # Errors
    /// [`PartsError::InvalidPart`] naming `id` for a size the drawing
    /// cannot take.
    pub fn of(id: &str, ramp: &ResolvedPart) -> Result<RampStyle, PartsError> {
        let f = &ramp.fields;
        let material = ramp
            .material
            .as_ref()
            .map(|m| m.def.id.clone())
            .or_else(|| f.material.clone())
            .unwrap_or_else(|| "plastic_translucent".to_owned());
        let trim_material = ramp
            .trim_material
            .as_ref()
            .map(|m| m.def.id.clone())
            .or_else(|| f.trim_material.clone())
            .unwrap_or_else(|| material.clone());
        Ok(RampStyle {
            width: size_m(id, "width", f.width.unwrap_or(RAMP_MM[0]))?,
            height: size_m(id, "height", f.height.unwrap_or(RAMP_MM[1]))?,
            thickness: size_m(id, "thickness", f.thickness.unwrap_or(RAMP_MM[2]))?,
            material,
            trim_material,
        })
    }
}

/// The loader's wireform of `def` (`pin_sim`: `Wireform::new(spline,
/// roll_deg, gauge, +z)`, metres).
///
/// # Errors
/// [`PartsError::InvalidPart`] naming the spline for fewer than 2 or more
/// than 4096 points, non-finite values, a missing, non-positive or over
/// 0.5 m gauge, a roll list of the wrong length, or a spline the physics
/// does not construct.
pub fn wire_model(def: &SplineDef) -> Result<Wireform, PartsError> {
    let id = def.id.as_str();
    let n = def.points.len();
    if !(2..=MAX_SPLINE_POINTS).contains(&n) {
        return Err(invalid(
            id,
            "points",
            format!("needs 2 to {MAX_SPLINE_POINTS} points, got {n}"),
        ));
    }
    if let Some(k) = def
        .points
        .iter()
        .position(|p| !p.iter().all(|v| v.is_finite()))
    {
        return Err(invalid(id, "points", format!("point {k} is not finite")));
    }
    let gauge = def.gauge.ok_or_else(|| {
        invalid(
            id,
            "gauge",
            "is missing (a wireform needs its rail spacing)",
        )
    })?;
    let gauge = size_m(id, "gauge", gauge)? as f32;
    let roll = def.roll_deg.clone().unwrap_or_else(|| vec![0.0; n]);
    if roll.len() != n || roll.iter().any(|r| !r.is_finite()) {
        return Err(invalid(
            id,
            "roll_deg",
            format!("needs {n} finite angles, got {}", roll.len()),
        ));
    }
    let pts: Vec<Vec3> = def
        .points
        .iter()
        .map(|&p| Vec3::from_array(p.map(|v| v * 1.0e-3)))
        .collect();
    let spline = CubicSpline::interpolate(&pts)
        .map_err(|e| invalid(id, "points", format!("does not construct: {e}")))?;
    Wireform::new(spline, &roll, gauge, Vec3::Z)
        .map_err(|e| invalid(id, "points", format!("does not construct: {e}")))
}

/// Per-segment ring counts keeping both rails' chords within `tol` (m):
/// centre-line curvature (margin 4 for the rails) and roll swing.
fn ring_counts(wf: &Wireform, tol: f64, cap: usize) -> Vec<usize> {
    let centre = wf.centerline();
    let half = f64::from(wf.gauge()) * 0.5;
    let roll_step = if half > tol {
        2.0 * libm::acos(1.0 - tol / half)
    } else {
        f64::INFINITY
    };
    centre
        .segments()
        .iter()
        .enumerate()
        .map(|(i, seg)| {
            let [p0, p1, p2, p3] = seg.p;
            let a = (p0 - p1 * 2.0 + p2).as_dvec3().length();
            let b = (p1 - p2 * 2.0 + p3).as_dvec3().length();
            let k_curve = libm::sqrt(4.0 * 6.0 * max_f64(a, b) / (8.0 * tol)).ceil();
            let mut variation = 0.0f64;
            let mut prev = f64::from(wf.roll_rad(i as f32));
            for j in 1..=ROLL_PROBES {
                let r = f64::from(wf.roll_rad(i as f32 + j as f32 / ROLL_PROBES as f32));
                variation += (r - prev).abs();
                prev = r;
            }
            let k_roll = (variation / roll_step).ceil();
            let k = max_f64(max_f64(k_curve, k_roll), 1.0);
            if k.is_finite() {
                (k as usize).clamp(1, cap.max(1))
            } else {
                cap.max(1)
            }
        })
        .collect()
}

/// Curve parameter of ring `j` of `k` in segment `i` (`j = k`: the start
/// of the next segment), as [`rail_params`] places it.
fn ring_t(i: usize, j: usize, k: usize) -> f32 {
    if j >= k {
        (i + 1) as f32
    } else {
        i as f32 + j as f32 / k as f32
    }
}

/// The measured chord deviation (m) of both rails between the rings at
/// `t0` and `t1`: the largest of the distances from the chord's points
/// (at [`SAG_PROBES`] fractions) to the rail sampled between the rings,
/// and from those rail samples to the chord, over both rails (f64).
fn chord_sag(wf: &Wireform, t0: f32, t1: f32) -> f64 {
    let sample = |s: usize| {
        let t = if s == SAG_PROBES {
            t1
        } else {
            (f64::from(t0) + (f64::from(t1) - f64::from(t0)) * s as f64 / SAG_PROBES as f64) as f32
        };
        let (p, q) = wf.rail_points(t);
        (p.as_dvec3(), q.as_dvec3())
    };
    let samples: [(DVec3, DVec3); SAG_PROBES + 1] = core::array::from_fn(sample);
    let rails = [samples.map(|p| p.0), samples.map(|p| p.1)];
    let mut worst = 0.0f64;
    for line in &rails {
        let (a, b) = (line[0], line[SAG_PROBES]);
        for s in 1..SAG_PROBES {
            let q = a + (b - a) * (s as f64 / SAG_PROBES as f64);
            let to_rail = line
                .windows(2)
                .map(|w| segment_distance(q, w[0], w[1]))
                .fold(f64::INFINITY, min_f64);
            worst = max_f64(worst, max_f64(to_rail, segment_distance(line[s], a, b)));
        }
    }
    worst
}

/// The ring count of segment `i` raised from the estimate `k` until every
/// measured chord of both rails ([`chord_sag`]) is within `tol` (m);
/// `None` once it would pass `limit`.
fn refined_count(wf: &Wireform, i: usize, k: usize, tol: f64, limit: usize) -> Option<usize> {
    let mut k = k;
    loop {
        if k > limit {
            return None;
        }
        let worst = (0..k)
            .map(|j| chord_sag(wf, ring_t(i, j, k), ring_t(i, j + 1, k)))
            .fold(0.0f64, max_f64);
        if worst <= tol {
            return Some(k);
        }
        // A chord's sag falls with the square of its length: aim for the
        // count that brings the worst chord within `tol`, at least one more.
        let grow = libm::ceil(k as f64 * libm::sqrt(worst / tol) * 1.05);
        k = if grow.is_finite() && grow < (limit + 1) as f64 {
            (grow as usize).max(k + 1)
        } else {
            limit + 1
        };
    }
}

/// Curve parameters of the rings along `wf` keeping the rails' chords
/// within `tol` (m), at most `cap` in all when that suffices (`None`
/// when the rings needed are over `cap`). The per-segment counts start
/// from a curvature and roll estimate and are raised where a measured
/// chord of either rail still deviates by more than `tol` (the estimate
/// misses, for example, the rail's swing from a non-uniform roll rate).
#[must_use]
pub fn rail_params(wf: &Wireform, tol: f64, cap: usize) -> Option<Vec<f32>> {
    let mut counts = ring_counts(wf, tol, cap);
    let mut total: usize = counts.iter().sum::<usize>() + 1;
    if total > cap {
        return None;
    }
    for (i, k) in counts.iter_mut().enumerate() {
        let limit = cap - (total - *k);
        let refined = refined_count(wf, i, *k, tol, limit)?;
        total += refined - *k;
        *k = refined;
    }
    let mut out = Vec::with_capacity(total);
    for (i, &k) in counts.iter().enumerate() {
        for j in 0..k {
            out.push(i as f32 + j as f32 / k as f32);
        }
    }
    out.push(wf.centerline().max_t());
    Some(out)
}

/// Ring parameters capped at `cap` rings in all: the loosest tolerance's
/// per-segment counts scaled down (at least one ring per segment), or,
/// when the segments alone need more than `cap` rings, `cap` rings evenly
/// spaced in the curve parameter; `None` when `cap` is below 2. The rings
/// stay on the rails; only the chords between them may sag further.
fn capped_params(wf: &Wireform, cap: usize) -> Option<Vec<f32>> {
    if cap < 2 {
        return None;
    }
    let tol = RING_TOLERANCES_M[RING_TOLERANCES_M.len() - 1];
    let counts = ring_counts(wf, tol, cap);
    let segments = counts.len();
    let max_t = wf.centerline().max_t();
    if segments + 1 > cap {
        return Some(
            (0..cap)
                .map(|k| {
                    if k + 1 == cap {
                        max_t
                    } else {
                        (f64::from(max_t) * k as f64 / (cap - 1) as f64) as f32
                    }
                })
                .collect(),
        );
    }
    // One ring per segment, the rest shared in proportion to the extra
    // rings each segment asked for (so the total is at most `cap`).
    let extra: usize = counts.iter().map(|k| k - 1).sum();
    let room = cap - 1 - segments;
    let mut out = Vec::with_capacity(cap);
    for (i, &k) in counts.iter().enumerate() {
        let k = 1 + ((k - 1) * room).checked_div(extra).unwrap_or(0);
        for j in 0..k {
            out.push(i as f32 + j as f32 / k as f32);
        }
    }
    out.push(max_t);
    Some(out)
}

/// A strip through per-ring point pairs (`rows[i] = (a, b)`), every quad
/// wound to face the ring's normal `normals[i]`.
fn strip(m: &mut Mesh, rows: &[([f64; 3], [f64; 3])], normals: &[[f64; 3]]) {
    let base = m.positions.len() as u32;
    for ((a, b), n) in rows.iter().zip(normals) {
        let nn = unit32(*n);
        m.vertex(f32x3(*a), nn);
        m.vertex(f32x3(*b), nn);
    }
    for i in 0..rows.len().saturating_sub(1) {
        let k = base + 2 * i as u32;
        let (a0, b0, a1, b1) = (k, k + 1, k + 2, k + 3);
        if faces(rows[i].0, rows[i].1, rows[i + 1].1, normals[i]) {
            m.indices.extend_from_slice(&[a0, b0, b1, a0, b1, a1]);
        } else {
            m.indices.extend_from_slice(&[a0, b1, b0, a0, a1, b1]);
        }
    }
}

fn add(a: [f64; 3], b: [f64; 3], s: f64) -> [f64; 3] {
    [a[0] + b[0] * s, a[1] + b[1] * s, a[2] + b[2] * s]
}

fn neg(a: [f64; 3]) -> [f64; 3] {
    [-a[0], -a[1], -a[2]]
}

/// One ring's frame: centre, tangent, normal, binormal (m, unit).
#[derive(Copy, Clone)]
struct Ring {
    c: [f64; 3],
    t: [f64; 3],
    n: [f64; 3],
    b: [f64; 3],
}

fn ring_at(wf: &Wireform, t: f32) -> Ring {
    let f = wf.frame_at(t);
    let d = |v: Vec3| v.as_dvec3().to_array();
    Ring {
        c: d(wf.centerline().point(t)),
        t: d(f.tangent),
        n: d(f.normal),
        b: d(f.binormal),
    }
}

/// The plastic ramp's floor, walls and flap over `rings`.
fn ramp_meshes(rings: &[Ring], s: &RampStyle) -> [(&'static str, Mesh, bool); 4] {
    let hw = 0.5 * s.width;
    let drop = f64::from(FLOOR_DROP_MM) * 1.0e-3;
    let mut floor = Mesh::default();
    let rows: Vec<_> = rings
        .iter()
        .map(|r| {
            let base = add(r.c, r.n, -drop);
            (add(base, r.b, -hw), add(base, r.b, hw))
        })
        .collect();
    let up: Vec<_> = rings.iter().map(|r| r.n).collect();
    let down: Vec<_> = rings.iter().map(|r| neg(r.n)).collect();
    strip(&mut floor, &rows, &up);
    strip(&mut floor, &rows, &down);
    let wall = |side: f64| {
        let mut m = Mesh::default();
        let at = |r: &Ring, off: f64, h: f64| add(add(r.c, r.b, side * off), r.n, h);
        let (inner, outer) = (hw, hw + s.thickness);
        let (h0, h1) = (-drop, s.height);
        let rows_in: Vec<_> = rings
            .iter()
            .map(|r| (at(r, inner, h0), at(r, inner, h1)))
            .collect();
        let rows_out: Vec<_> = rings
            .iter()
            .map(|r| (at(r, outer, h0), at(r, outer, h1)))
            .collect();
        let rows_top: Vec<_> = rings
            .iter()
            .map(|r| (at(r, inner, h1), at(r, outer, h1)))
            .collect();
        let toward: Vec<_> = rings.iter().map(|r| add([0.0; 3], r.b, -side)).collect();
        let away: Vec<_> = rings.iter().map(|r| add([0.0; 3], r.b, side)).collect();
        strip(&mut m, &rows_in, &toward);
        strip(&mut m, &rows_out, &away);
        strip(&mut m, &rows_top, &up);
        m
    };
    let mut flap = Mesh::default();
    if let Some(r) = rings.first() {
        let len = f64::from(FLAP_LENGTH_MM) * 1.0e-3;
        let base = add(r.c, r.n, -drop);
        let p0 = add(base, r.b, -hw);
        let p1 = add(base, r.b, hw);
        let p2 = add(p1, r.t, -len);
        let p3 = add(p0, r.t, -len);
        let rows = [(p0, p1), (p3, p2)];
        strip(&mut flap, &rows, &[r.n, r.n]);
        strip(&mut flap, &rows, &[neg(r.n), neg(r.n)]);
    }
    [
        ("floor", floor, false),
        ("wall_left", wall(-1.0), true),
        ("wall_right", wall(1.0), true),
        ("flap", flap, true),
    ]
}

/// The supports of a wireform: one per layer-0 post whose plan footprint
/// holds a support under the centre line with the tolerance to spare,
/// from the post's top to just under a resting ball (`(t, mesh)`, by
/// curve parameter, at most [`MAX_SUPPORTS`]).
fn supports(wf: &Wireform, params: &[f32], scene: &KitScene) -> Vec<(f32, Mesh)> {
    let rs = f64::from(SUPPORT_RADIUS_MM) * 1.0e-3;
    let tol = f64::from(crate::parts::VISUAL_TOLERANCE_MM) * 1.0e-3;
    let centre = wf.centerline();
    let half = 0.5 * f64::from(wf.gauge());
    let r = scene.ball_radius_m;
    let sag = if r > half {
        r - libm::sqrt(r * r - half * half)
    } else {
        r
    };
    let points: Vec<[f64; 3]> = params
        .iter()
        .map(|&t| centre.point(t).as_dvec3().to_array())
        .collect();
    let mut out: Vec<(f32, [f64; 3], f64, f64)> = Vec::new();
    for post in &scene.posts {
        let plan = |p: &[f64; 3]| libm::hypot(p[0] - post.centre[0], p[1] - post.centre[1]);
        let Some(best) =
            (0..points.len()).min_by(|&a, &b| plan(&points[a]).total_cmp(&plan(&points[b])))
        else {
            continue;
        };
        let (t0, t1) = (
            params[best.saturating_sub(1)],
            params[(best + 1).min(params.len() - 1)],
        );
        let mut found = (params[best], points[best]);
        for k in 0..=SUPPORT_REFINE {
            let t = t0 + (t1 - t0) * k as f32 / SUPPORT_REFINE as f32;
            let p = centre.point(t).as_dvec3().to_array();
            if plan(&p) < plan(&found.1) {
                found = (t, p);
            }
        }
        let (t, p) = found;
        if plan(&p) + rs + tol > post.radius {
            continue;
        }
        let top = p[2] - sag - tol;
        if top > post.top + 1.0e-3 {
            out.push((t, p, post.top, top));
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    out.truncate(MAX_SUPPORTS);
    out.into_iter()
        .map(|(t, p, z0, z1)| (t, mesh::post([p[0], p[1]], rs, z0 as f32, z1 as f32)))
        .collect()
}

/// Vertices of one support rod.
fn support_vertices() -> usize {
    3 * mesh::circle_sides(f64::from(SUPPORT_RADIUS_MM) * 1.0e-3)
}

/// The drawing of a wireform spline `def` (owner = its id, its `layer`):
/// `visual:<id>`, the two rail tubes on the physics rails
/// ([`wire_model`]), radius and sides from the bound `wireform` part
/// `wire` ([`WireStyle`]); `visual:<id>#support<k>` under the wire on
/// layer-0 posts; and with a bound `plastic_ramp` part `ramp`
/// ([`RampStyle`]) `#floor`, `#wall_left`, `#wall_right` and `#flap`. The
/// ring count follows the facet tolerance and is loosened (never past
/// 0.45 mm) to fit [`MAX_PART_VERTICES`].
///
/// # Errors
/// [`PartsError::InvalidPart`] naming the spline: [`wire_model`]'s, a
/// style value out of range, or a spline that needs more rings than the
/// vertex budget allows at 0.45 mm.
pub fn wireform_visual(
    def: &SplineDef,
    wire: Option<&ResolvedPart>,
    ramp: Option<&ResolvedPart>,
    scene: &KitScene,
) -> Result<Vec<MechNode>, PartsError> {
    let id = def.id.as_str();
    let wf = wire_model(def)?;
    let style = WireStyle::of(id, wire)?;
    let ramp_style = ramp.map(|r| RampStyle::of(id, r)).transpose()?;
    // Vertex cost: per ring, the two tubes and (ramp) floor 4 + walls 12;
    // fixed: the flap and the supports.
    let per_ring = 2 * style.tube_sides + if ramp_style.is_some() { 16 } else { 0 };
    let fixed = MAX_SUPPORTS * support_vertices() + if ramp_style.is_some() { 8 } else { 0 };
    let cap = (MAX_PART_VERTICES - fixed) / per_ring;
    let params = RING_TOLERANCES_M
        .iter()
        .find_map(|&tol| rail_params(&wf, tol, cap))
        .or_else(|| capped_params(&wf, cap))
        .ok_or_else(|| {
            invalid(
                id,
                "points",
                format!(
                    "leaves room for {cap} rings of {}-sided tubes in the \
                     {MAX_PART_VERTICES}-vertex budget, fewer than 2",
                    style.tube_sides
                ),
            )
        })?;
    let r = style.tube_radius as f32;
    let mut tubes = Mesh::default();
    for side in 0..2 {
        let mut pts = Vec::with_capacity(params.len());
        let mut frames = Vec::with_capacity(params.len());
        for &t in &params {
            let (a, b) = wf.rail_points(t);
            pts.push(if side == 0 { a } else { b }.to_array());
            let f = wf.frame_at(t);
            frames.push((f.normal.to_array(), f.binormal.to_array()));
        }
        append_mesh(&mut tubes, mesh::tube(&pts, &frames, r, style.tube_sides));
    }
    let layer = def.layer;
    let mut out = vec![node(id, None, layer, tubes, &style.material)];
    for (k, (_, m)) in supports(&wf, &params, scene).into_iter().enumerate() {
        out.push(node(
            id,
            Some(&format!("support{k}")),
            layer,
            m,
            &style.material,
        ));
    }
    if let Some(s) = &ramp_style {
        let rings: Vec<Ring> = params.iter().map(|&t| ring_at(&wf, t)).collect();
        for (detail, m, trim) in ramp_meshes(&rings, s) {
            let mat = if trim { &s.trim_material } else { &s.material };
            out.push(node(id, Some(detail), layer, m, mat));
        }
    }
    if out
        .iter()
        .any(|n| n.mesh.positions.iter().flatten().any(|v| !v.is_finite()))
    {
        return Err(invalid(id, "points", "gives a non-finite vertex"));
    }
    within_budget(id, &out)?;
    Ok(out)
}

#[cfg(test)]
mod tests {
    //! Unit tests of the measured ring refinement (REQ-VIS-001, issue
    //! #382).

    use super::*;
    use pin_core::schema::table::SplineKind;

    fn def(points: Vec<[f32; 3]>, roll: Option<Vec<f32>>) -> SplineDef {
        SplineDef {
            id: "w".into(),
            kind: SplineKind::Wireform,
            layer: 1,
            gauge: Some(30.0),
            points,
            roll_deg: roll,
        }
    }

    /// `ring_t` places ring `j` of `k` at `i + j / k` and the closing
    /// ring at the next segment's start.
    #[test]
    fn req_vis_001_ring_t_matches_rail_params() {
        assert_eq!(ring_t(3, 0, 4), 3.0);
        assert_eq!(ring_t(3, 2, 4), 3.5);
        assert_eq!(ring_t(3, 4, 4), 4.0);
        let wf = wire_model(&def(
            vec![[0.0, 0.0, 50.0], [60.0, 10.0, 50.0], [120.0, 0.0, 55.0]],
            None,
        ))
        .unwrap();
        let params = rail_params(&wf, 4.5e-4, 1000).unwrap();
        let counts = ring_counts(&wf, 4.5e-4, 1000);
        assert_eq!(params.len(), counts.iter().sum::<usize>() + 1);
        let mut at = 0;
        for (i, &k) in counts.iter().enumerate() {
            for j in 0..k {
                assert_eq!(params[at], ring_t(i, j, k));
                at += 1;
            }
        }
        assert_eq!(params[at], wf.centerline().max_t());
    }

    /// `chord_sag`: zero on a straight unrolled wire, the circle sag
    /// `h (1 - cos(Δθ / 2))` or more on a rolled one.
    #[test]
    fn req_vis_001_chord_sag_measures_both_rails() {
        let straight = wire_model(&def(vec![[0.0, 0.0, 50.0], [100.0, 0.0, 50.0]], None)).unwrap();
        assert!(chord_sag(&straight, 0.0, 1.0) < 1.0e-6);
        let rolled = wire_model(&def(
            vec![[0.0, 0.0, 50.0], [100.0, 0.0, 50.0]],
            Some(vec![0.0, 90.0]),
        ))
        .unwrap();
        let h = 0.015;
        let circle = h * (1.0 - libm::cos(core::f64::consts::FRAC_PI_4));
        let sag = chord_sag(&rolled, 0.0, 1.0);
        assert!(sag >= circle * 0.99, "{sag} vs {circle}");
        assert!(chord_sag(&rolled, 0.0, 0.1) < sag);
    }

    /// `refined_count` keeps a count already within the tolerance, raises
    /// one that is not until every chord is, and gives up past `limit`.
    #[test]
    fn req_vis_001_refined_count_raises_until_within_tol() {
        let wf = wire_model(&def(
            vec![[0.0, 0.0, 50.0], [100.0, 0.0, 50.0]],
            Some(vec![0.0, 90.0]),
        ))
        .unwrap();
        let tol = 4.5e-4;
        let k = refined_count(&wf, 0, 1, tol, 1000).unwrap();
        assert!(k > 1);
        for j in 0..k {
            assert!(chord_sag(&wf, ring_t(0, j, k), ring_t(0, j + 1, k)) <= tol);
        }
        assert_eq!(refined_count(&wf, 0, k, tol, 1000), Some(k));
        assert_eq!(refined_count(&wf, 0, 1, tol, 2), None);
        assert_eq!(refined_count(&wf, 0, 5, tol, 4), None);
    }
}
