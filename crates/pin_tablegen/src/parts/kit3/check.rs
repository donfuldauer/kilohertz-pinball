//! The kit-III validator rules (see the [parts module docs](crate::parts)):
//! every wireform spline drawn, its tubes on the physics rails, and every
//! other kit-III node a non-collider on its owner's layer that agrees with
//! the drawing the table's own parameters give.

use super::wire::WireStyle;
use super::{
    APRON_OWNER, LAMP_PREFIX, PART_PREFIX, TROUGH_COVER_OWNER, rail_params, spline_parts,
    table_kit3_visuals, wire_model,
};
use crate::layout::GENERATED_PREFIX;
use crate::layout::mesh::FACET_TOLERANCE_M;
use crate::parts::mechs::{BoundCollider, MechNode};
use crate::parts::surface::{Surface, segment_distance};
use crate::parts::{VISUAL_PREFIX, VISUAL_TOLERANCE_MM, VisualFinding, VisualRule};
use glam::DVec3;
use pin_assets::validate::TABLE_FILE;
use pin_assets::{GltfScene, LoadedTable, MeshData};
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::parts::ResolvedPart;
use pin_core::schema::table::{SplineDef, SplineKind};
use std::collections::BTreeMap;

/// Tolerance, m.
const TOL_M: f64 = VISUAL_TOLERANCE_MM as f64 * 1.0e-3;
/// Slack of the comparisons, m (1 µm: f32 positions).
const SLACK_M: f64 = 1.0e-6;
/// Most rail samples of one wireform.
const MAX_RAIL_SAMPLES: usize = 8192;
/// Most vertex-to-rail-segment tests of one tube node (R11).
const MAX_TUBE_CHECKS: u64 = 100_000_000;

/// World (node-transformed) position of `p` in `mesh`.
fn world(mesh: &MeshData, p: [f32; 3]) -> DVec3 {
    let m = &mesh.transform;
    let mut o = [0.0f64; 3];
    for (row, out) in o.iter_mut().enumerate() {
        *out = f64::from(m[0][row]) * f64::from(p[0])
            + f64::from(m[1][row]) * f64::from(p[1])
            + f64::from(m[2][row]) * f64::from(p[2])
            + f64::from(m[3][row]);
    }
    DVec3::from_array(o)
}

fn world_points(mesh: &MeshData) -> Vec<DVec3> {
    mesh.positions.iter().map(|&p| world(mesh, p)).collect()
}

fn world_tris(mesh: &MeshData) -> Vec<[DVec3; 3]> {
    mesh.indices
        .chunks_exact(3)
        .filter_map(|t| {
            let get = |i: u32| mesh.positions.get(i as usize).map(|&p| world(mesh, p));
            Some([get(t[0])?, get(t[1])?, get(t[2])?])
        })
        .collect()
}

fn node_tris(n: &MechNode) -> Vec<[DVec3; 3]> {
    let m = &n.mesh;
    m.indices
        .chunks_exact(3)
        .filter_map(|t| {
            let get = |i: u32| {
                m.positions
                    .get(i as usize)
                    .map(|p| DVec3::from_array(p.map(f64::from)))
            };
            Some([get(t[0])?, get(t[1])?, get(t[2])?])
        })
        .collect()
}

fn mm(p: DVec3) -> String {
    format!(
        "({:.2}, {:.2}, {:.2}) mm",
        p.x * 1.0e3,
        p.y * 1.0e3,
        p.z * 1.0e3
    )
}

struct Checker<'a> {
    scene: &'a GltfScene,
    glb: &'a str,
    out: Vec<VisualFinding>,
}

impl Checker<'_> {
    fn mismatch(&mut self, owner: &str, mesh: usize, message: String) {
        self.out.push(VisualFinding {
            rule: VisualRule::ColliderVisualMismatch,
            part: owner.to_owned(),
            file: self.glb.to_owned(),
            path: format!("meshes[{mesh}]"),
            message,
        });
    }

    /// The tubes of wireform `def` (node `mi`): every vertex the same
    /// distance from the nearer physics rail within twice the tolerance
    /// (the tube axes within 0.5 mm of the rails), no farther than the
    /// style's tube radius plus the tolerance, and every rail sample
    /// inside the tubes' reach.
    fn tubes(&mut self, def: &SplineDef, mi: usize, wire: Option<&ResolvedPart>) {
        let Ok(wf) = wire_model(def) else {
            return;
        };
        let Some(params) = [FACET_TOLERANCE_M, 1.0e-4, 4.5e-4]
            .iter()
            .find_map(|&t| rail_params(&wf, t, MAX_RAIL_SAMPLES))
        else {
            return;
        };
        let id = def.id.as_str();
        let rails: [Vec<DVec3>; 2] = [0, 1].map(|side| {
            params
                .iter()
                .map(|&t| {
                    let (a, b) = wf.rail_points(t);
                    if side == 0 { a } else { b }.as_dvec3()
                })
                .collect()
        });
        let m = &self.scene.meshes[mi];
        let name = m.name.clone();
        let points = world_points(m);
        if points.is_empty() {
            self.mismatch(id, mi, format!("`{name}` of wireform `{id}` has no vertex"));
            return;
        }
        let cost = (points.len() as u64).saturating_mul(2 * params.len() as u64);
        if cost > MAX_TUBE_CHECKS {
            self.mismatch(
                id,
                mi,
                format!(
                    "`{name}` of wireform `{id}` could not be checked against its rails within \
                     the validator's work budget ({MAX_TUBE_CHECKS} tests); simplify the mesh"
                ),
            );
            return;
        }
        let rail_distance = |p: DVec3| {
            rails
                .iter()
                .flat_map(|r| r.windows(2))
                .map(|w| segment_distance(p, w[0], w[1]))
                .fold(f64::INFINITY, min_f64)
        };
        let (mut lo, mut hi) = ((f64::INFINITY, 0usize), (f64::NEG_INFINITY, 0usize));
        for (k, &p) in points.iter().enumerate() {
            let d = rail_distance(p);
            if d.is_nan() {
                self.mismatch(id, mi, format!("vertex {k} of `{name}` is not finite"));
                return;
            }
            if d < lo.0 {
                lo = (d, k);
            }
            if d > hi.0 {
                hi = (d, k);
            }
        }
        let off = 0.5 * (hi.0 - lo.0);
        if off > TOL_M + SLACK_M {
            self.mismatch(
                id,
                mi,
                format!(
                    "the tube centre line of `{name}` lies up to {:.3} mm off the physics rails \
                     of wireform `{id}` (vertices {} and {} are {:.3} and {:.3} mm from the \
                     rails; more than {VISUAL_TOLERANCE_MM} mm)",
                    off * 1.0e3,
                    lo.1,
                    hi.1,
                    lo.0 * 1.0e3,
                    hi.0 * 1.0e3
                ),
            );
            return;
        }
        if let Ok(style) = WireStyle::of(id, wire)
            && hi.0 > style.tube_radius + TOL_M + SLACK_M
        {
            self.mismatch(
                id,
                mi,
                format!(
                    "vertex {} of `{name}` at {} is {:.3} mm from the physics rails of wireform \
                     `{id}`, beyond its tube radius {:.3} mm + {VISUAL_TOLERANCE_MM} mm",
                    hi.1,
                    mm(points[hi.1]),
                    hi.0 * 1.0e3,
                    style.tube_radius * 1.0e3
                ),
            );
            return;
        }
        let surface = Surface::new(world_tris(m), hi.0 + TOL_M);
        if let Some(p) = rails.iter().flatten().find(|p| !surface.near(**p)) {
            self.mismatch(
                id,
                mi,
                format!(
                    "the physics rail of wireform `{id}` at {} is not inside its tubes `{name}` \
                     (more than {:.3} mm from them)",
                    mm(*p),
                    (hi.0 + TOL_M) * 1.0e3
                ),
            );
        }
    }

    /// A plastic ramp's detail `detail` (node `mi`) on wireform `def`,
    /// style-free (the ramp's style may come from a layout binding the
    /// validator cannot see): `#floor` within the tolerance of the surface
    /// spanned by the rails (the plane of the rail axes), at most
    /// `half` (m, the floor's half width) from the centre line;
    /// `#wall_left` / `#wall_right` on their side, outside the floor, not
    /// below it; `#flap` in the floor's plane, at most
    /// [`FLAP_LENGTH_MM`](super::FLAP_LENGTH_MM) before the spline start.
    fn ramp_detail(&mut self, def: &SplineDef, mi: usize, detail: &str, half: Option<f64>) {
        let Ok(wf) = wire_model(def) else {
            return;
        };
        let Some(params) = [FACET_TOLERANCE_M, 1.0e-4, 4.5e-4]
            .iter()
            .find_map(|&t| rail_params(&wf, t, MAX_RAIL_SAMPLES))
        else {
            return;
        };
        let id = def.id.as_str();
        let m = &self.scene.meshes[mi];
        let name = m.name.clone();
        let points = world_points(m);
        let cost = (points.len() as u64).saturating_mul(params.len() as u64);
        if cost > MAX_TUBE_CHECKS {
            self.mismatch(
                id,
                mi,
                format!(
                    "`{name}` of wireform `{id}` could not be checked against its rails within \
                     the validator's work budget ({MAX_TUBE_CHECKS} tests); simplify the mesh"
                ),
            );
            return;
        }
        let centre = wf.centerline();
        let samples: Vec<DVec3> = params.iter().map(|&t| centre.point(t).as_dvec3()).collect();
        let along =
            |p: DVec3, t: f32| (p - centre.point(t).as_dvec3()).dot(centre.tangent(t).as_dvec3());
        // The cross-section coordinates (along, s, h) of `p` at its foot on
        // the centre line (bisection between the neighbours of the nearest
        // sample), m.
        let section = |p: DVec3| {
            let k = (0..samples.len())
                .min_by(|&a, &b| {
                    (samples[a] - p)
                        .length()
                        .total_cmp(&(samples[b] - p).length())
                })
                .unwrap_or(0);
            let mut t = params[k];
            for (a, b) in [
                (params[k.saturating_sub(1)], params[k]),
                (params[k], params[(k + 1).min(params.len() - 1)]),
            ] {
                let (fa, fb) = (along(p, a), along(p, b));
                if a < b && fa * fb <= 0.0 {
                    let (mut lo, mut hi, mut flo) = (a, b, fa);
                    for _ in 0..30 {
                        let mid = 0.5 * (lo + hi);
                        let fm = along(p, mid);
                        if (fm <= 0.0) == (flo <= 0.0) {
                            lo = mid;
                            flo = fm;
                        } else {
                            hi = mid;
                        }
                    }
                    t = 0.5 * (lo + hi);
                    break;
                }
            }
            let f = wf.frame_at(t);
            let d = p - centre.point(t).as_dvec3();
            (
                d.dot(f.tangent.as_dvec3()),
                d.dot(f.binormal.as_dvec3()),
                d.dot(f.normal.as_dvec3()),
            )
        };
        let start = wf.frame_at(0.0);
        let c0 = centre.point(0.0).as_dvec3();
        let flap = f64::from(super::FLAP_LENGTH_MM) * 1.0e-3;
        let tol = TOL_M + SLACK_M;
        let wide = |s: f64| half.is_some_and(|h| s.abs() > h + tol);
        let bad = points.iter().enumerate().find_map(|(k, &p)| {
            let why = match detail {
                "floor" => {
                    let (_, s, h) = section(p);
                    if h.abs() > tol {
                        Some(format!(
                            "{:.3} mm off the plane of the rails",
                            h.abs() * 1.0e3
                        ))
                    } else if wide(s) {
                        Some(format!(
                            "{:.3} mm beside the centre line, wider than the floor",
                            s.abs() * 1.0e3
                        ))
                    } else {
                        None
                    }
                }
                "wall_left" | "wall_right" => {
                    let sign = if detail == "wall_left" { -1.0 } else { 1.0 };
                    let (_, s, h) = section(p);
                    let inner = half.unwrap_or(0.0) - tol;
                    if s * sign < inner {
                        Some(format!(
                            "{:.3} mm inside its side of the ramp (the floor's edge is {:.3} mm)",
                            s * sign * 1.0e3,
                            half.unwrap_or(0.0) * 1.0e3
                        ))
                    } else if h < -tol {
                        Some(format!("{:.3} mm below the plane of the rails", -h * 1.0e3))
                    } else {
                        None
                    }
                }
                _ => {
                    let d = p - c0;
                    let (a, s, h) = (
                        d.dot(start.tangent.as_dvec3()),
                        d.dot(start.binormal.as_dvec3()),
                        d.dot(start.normal.as_dvec3()),
                    );
                    if h.abs() > tol || a > tol || a < -flap - tol || wide(s) {
                        Some(format!(
                            "off the entry flap's place before the spline start (along {:.3}, \
                             across {:.3}, up {:.3} mm)",
                            a * 1.0e3,
                            s * 1.0e3,
                            h * 1.0e3
                        ))
                    } else {
                        None
                    }
                }
            };
            why.map(|w| (k, w))
        });
        if let Some((k, why)) = bad {
            self.mismatch(
                id,
                mi,
                format!(
                    "vertex {k} of `{name}` at {} is {why} of wireform `{id}` (more than \
                     {VISUAL_TOLERANCE_MM} mm)",
                    mm(points[k])
                ),
            );
        }
    }

    /// Half the width (m) of the plastic ramp floor node `fi` on wireform
    /// `def`: the largest distance of its vertices from the centre line
    /// across it, at the start ring (where the floor is exactly across).
    fn floor_half_width(&self, def: &SplineDef, fi: usize) -> Option<f64> {
        let wf = wire_model(def).ok()?;
        let f = wf.frame_at(0.0);
        let c0 = wf.centerline().point(0.0).as_dvec3();
        let b = f.binormal.as_dvec3();
        let t = f.tangent.as_dvec3();
        world_points(&self.scene.meshes[fi])
            .into_iter()
            .filter(|p| (*p - c0).dot(t).abs() <= SLACK_M * 10.0)
            .map(|p| (p - c0).dot(b).abs())
            .fold(None, |a: Option<f64>, s| {
                Some(a.map_or(s, |a| max_f64(a, s)))
            })
    }

    /// Node `mi` against the drawing `want` the table's parameters give:
    /// every vertex within the tolerance of it and every vertex of it
    /// within the tolerance of the node; a plastic's bottom at its
    /// declared height.
    fn agree(&mut self, owner: &str, mi: usize, want: &MechNode) {
        let m = &self.scene.meshes[mi];
        let name = m.name.clone();
        let points = world_points(m);
        let expected = Surface::new(node_tris(want), TOL_M);
        if let Some(k) = points.iter().position(|p| !expected.near(*p)) {
            self.mismatch(
                owner,
                mi,
                format!(
                    "vertex {k} of `{name}` at {} is {:.3} mm from where the parameters of \
                     `{owner}` put it (more than {VISUAL_TOLERANCE_MM} mm)",
                    mm(points[k]),
                    expected.distance(points[k]) * 1.0e3
                ),
            );
            return;
        }
        let actual = Surface::new(world_tris(m), TOL_M);
        let want_points: Vec<DVec3> = want
            .mesh
            .positions
            .iter()
            .map(|p| DVec3::from_array(p.map(f64::from)))
            .collect();
        if let Some(k) = want_points.iter().position(|p| !actual.near(*p)) {
            self.mismatch(
                owner,
                mi,
                format!(
                    "`{name}` does not reach {} where the parameters of `{owner}` put it \
                     (more than {VISUAL_TOLERANCE_MM} mm off)",
                    mm(want_points[k])
                ),
            );
            return;
        }
        if owner.starts_with(PART_PREFIX) {
            let low = |p: &mut dyn Iterator<Item = f64>| p.fold(f64::INFINITY, min_f64);
            let got = low(&mut points.iter().map(|p| p.z));
            let declared = low(&mut want_points.iter().map(|p| p.z));
            if (got - declared).abs().is_nan() || (got - declared).abs() > SLACK_M {
                self.mismatch(
                    owner,
                    mi,
                    format!(
                        "the bottom of `{name}` is at {:.4} mm, not at the {:.4} mm `{owner}` \
                         declares",
                        got * 1.0e3,
                        declared * 1.0e3
                    ),
                );
            }
        }
    }
}

/// The table's own resolved parts (empty when they do not resolve).
fn table_parts(table: &LoadedTable) -> Vec<ResolvedPart> {
    let m = &table.manifest;
    m.part_library()
        .and_then(|lib| m.resolve_parts(&lib))
        .unwrap_or_default()
}

/// The kit-III findings of `scene` (the table's `glb`) against `table`.
pub(crate) fn check(table: &LoadedTable, scene: &GltfScene, glb: &str) -> Vec<VisualFinding> {
    let manifest = &table.manifest;
    let mut c = Checker {
        scene,
        glb,
        out: Vec::new(),
    };
    let wireforms: Vec<(usize, &SplineDef)> = manifest
        .splines
        .iter()
        .enumerate()
        .filter(|(_, s)| s.kind == SplineKind::Wireform && !s.id.starts_with(GENERATED_PREFIX))
        .collect();
    let mut by_name: BTreeMap<&str, usize> = BTreeMap::new();
    for (i, m) in scene.meshes.iter().enumerate() {
        by_name.entry(m.name.as_str()).or_insert(i);
    }
    let parts = table_parts(table);
    // (a) every wireform drawn; (b) its tubes on the rails.
    for &(i, def) in &wireforms {
        let name = format!("{VISUAL_PREFIX}{}", def.id);
        match by_name.get(name.as_str()) {
            None => c.out.push(VisualFinding {
                rule: VisualRule::UndrawnCollider,
                part: def.id.clone(),
                file: TABLE_FILE.to_owned(),
                path: format!("splines[{i}]"),
                message: format!(
                    "wireform spline `{}` has no visual node `{name}` in {glb} (REQ-VIS-001: \
                     every collider is drawn)",
                    def.id
                ),
            }),
            Some(&mi) => {
                let (wire, _) = spline_parts(manifest, None, &parts, &def.id);
                c.tubes(def, mi, wire);
            }
        }
    }
    // (c) the other kit-III nodes against the table's own drawing.
    let worlds: Vec<(String, Vec<[f32; 3]>)> = scene
        .meshes
        .iter()
        .filter(|m| m.extras.collider)
        .map(|m| {
            let p = m
                .positions
                .iter()
                .map(|&p| world(m, p).as_vec3().to_array())
                .collect();
            (m.name.clone(), p)
        })
        .collect();
    let colliders: Vec<&MeshData> = scene.meshes.iter().filter(|m| m.extras.collider).collect();
    let bound: Vec<BoundCollider<'_>> = worlds
        .iter()
        .zip(&colliders)
        .map(|((name, positions), m)| BoundCollider {
            name,
            positions,
            normals: &m.normals,
            indices: &m.indices,
        })
        .collect();
    let expected: BTreeMap<String, MechNode> = table_kit3_visuals(manifest, None, &parts, &bound)
        .map(|v| v.into_iter().map(|n| (n.name.clone(), n)).collect())
        .unwrap_or_default();
    let layers: BTreeMap<&str, u8> = wireforms
        .iter()
        .map(|(_, d)| (d.id.as_str(), d.layer))
        .collect();
    for (mi, m) in scene.meshes.iter().enumerate() {
        let Some(rest) = m.name.strip_prefix(VISUAL_PREFIX) else {
            continue;
        };
        let (owner, detail) = match rest.split_once('#') {
            Some((o, d)) => (o, Some(d)),
            None => (rest, None),
        };
        let layer = if let Some(&l) = layers.get(owner) {
            l
        } else if owner.starts_with(LAMP_PREFIX)
            || owner.starts_with(PART_PREFIX)
            || owner == APRON_OWNER
            || owner == TROUGH_COVER_OWNER
        {
            0
        } else {
            continue;
        };
        if m.extras.collider || m.extras.collision_layer.unwrap_or(0) != layer {
            c.mismatch(
                owner,
                mi,
                format!(
                    "`{}` must be a visual node (`collider: false`) on layer {layer} like \
                     `{owner}`, not {} on layer {}",
                    m.name,
                    if m.extras.collider {
                        "a collider"
                    } else {
                        "a visual"
                    },
                    m.extras.collision_layer.unwrap_or(0)
                ),
            );
            continue;
        }
        if detail.is_none() && layers.contains_key(owner) {
            continue;
        }
        if let (Some(d @ ("floor" | "wall_left" | "wall_right" | "flap")), Some(def)) = (
            detail,
            wireforms
                .iter()
                .find(|(_, w)| w.id == owner)
                .map(|(_, w)| *w),
        ) {
            let half = by_name
                .get(format!("{VISUAL_PREFIX}{owner}#floor").as_str())
                .and_then(|&fi| c.floor_half_width(def, fi));
            c.ramp_detail(def, mi, d, half);
            continue;
        }
        if let Some(want) = expected.get(m.name.as_str()) {
            c.agree(owner, mi, want);
        }
    }
    c.out
}
