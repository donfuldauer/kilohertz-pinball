//! The visual validator rules (see the [module docs](super)).

use super::flipper::{Pose, pose};
use super::kit::flipper_config;
use super::mechs::{
    FLUSH_MM, MECH_FOOTPRINT_TOLERANCE_MM, MECH_PREFIX, MechCollider, binding_mechs, contact_parts,
    mech_collider, resolve_mech, rest_collider,
};
use super::surface::{Surface, segment_distance, vmax2, vmax3, vmin2, vmin3};
use super::{
    BACKBOX_PREFIX, VISUAL_PREFIX, VISUAL_TOLERANCE_MM, VisualFinding, VisualReport, VisualRule,
};
use crate::layout::mesh::FACET_TOLERANCE_M;
use glam::{DVec2, DVec3, Vec3};
use pin_assets::validate::TABLE_FILE;
use pin_assets::{AssetError, GltfScene, LoadedTable, MeshData, Vfs, load_gltf, load_table};
use pin_core::builtin_profile;
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::parts::{PartKind, ResolvedPart};
use pin_core::schema::physics::MechDefaults;
use pin_core::schema::table::{MechDef, MechKind, SplineKind, SwitchKind};
use pin_physics::world::CubicSpline;
use std::collections::BTreeMap;

/// Diameter of the standard ball, m (when no profile is declared and the
/// built-in lookup fails).
const STANDARD_BALL_M: f64 = 0.027;
/// Tolerance, m.
const TOL_M: f64 = VISUAL_TOLERANCE_MM as f64 * 1.0e-3;
/// Most centre-line samples of one spline.
const MAX_SPLINE_SAMPLES: usize = 65_536;
/// Largest spacing of the centre-line samples of the pass-through check, m.
const PASS_SAMPLE_M: f64 = 1.0e-3;
/// Slack of the height comparison, m (1 µm: f32 positions).
const HEIGHT_SLACK_M: f64 = 1.0e-6;
/// Spline samples per bounding box of the pass-through prefilter.
const BLOCK: usize = 64;
/// Most segment and triangle tests of the pass-through check per bundle
/// (R11: hostile geometry cannot make it run unboundedly); past it the
/// part being checked is reported as not verifiable.
const MAX_PASS_CHECKS: u64 = 200_000_000;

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

/// Every triangle of `mesh` in world space (bad indices skipped).
fn world_tris(mesh: &MeshData) -> Vec<[DVec3; 3]> {
    mesh.indices
        .chunks_exact(3)
        .filter_map(|t| {
            let get = |i: u32| mesh.positions.get(i as usize).map(|&p| world(mesh, p));
            Some([get(t[0])?, get(t[1])?, get(t[2])?])
        })
        .collect()
}

/// Every vertex of `mesh` in world space.
fn world_points(mesh: &MeshData) -> Vec<DVec3> {
    mesh.positions.iter().map(|&p| world(mesh, p)).collect()
}

fn mm(p: DVec3) -> String {
    format!(
        "({:.2}, {:.2}, {:.2}) mm",
        p.x * 1.0e3,
        p.y * 1.0e3,
        p.z * 1.0e3
    )
}

fn dist_mm(d: f64) -> String {
    if d.is_finite() {
        format!("{:.3} mm", d * 1.0e3)
    } else {
        "infinitely far (no surface)".to_owned()
    }
}

/// `v` (m) in mm with two decimals.
fn fmt_mm(v: f64) -> String {
    format!("{:.2}", v * 1.0e3)
}

/// Axis-aligned bounds of `points` (`None` when empty or not finite).
fn points_bounds(points: impl Iterator<Item = DVec3>) -> Option<(DVec3, DVec3)> {
    let mut b: Option<(DVec3, DVec3)> = None;
    for p in points {
        if !p.is_finite() {
            return None;
        }
        b = Some(match b {
            Some((lo, hi)) => (vmin3(lo, p), vmax3(hi, p)),
            None => (p, p),
        });
    }
    b
}

/// `walls` or `posts` for a node named `walls[<n>]` / `posts[<n>]`.
fn layout_section(name: &str) -> Option<&'static str> {
    ["walls", "posts"].into_iter().find(|s| {
        name.strip_prefix(s)
            .and_then(|r| r.strip_prefix('['))
            .and_then(|r| r.strip_suffix(']'))
            .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
    })
}

struct Ctx<'a> {
    table: &'a LoadedTable,
    scene: &'a GltfScene,
    glb: String,
    /// Node name → first mesh index.
    by_name: BTreeMap<&'a str, usize>,
    /// Owner → its detail nodes (`visual:<owner>#...`), scene order.
    details: BTreeMap<&'a str, Vec<usize>>,
    errors: Vec<VisualFinding>,
    /// Tests the pass-through check may still run.
    pass_budget: u64,
}

impl<'a> Ctx<'a> {
    fn new(table: &'a LoadedTable, scene: &'a GltfScene) -> Ctx<'a> {
        let mut by_name = BTreeMap::new();
        let mut details: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
        for (i, m) in scene.meshes.iter().enumerate() {
            by_name.entry(m.name.as_str()).or_insert(i);
            if let Some((owner, _)) = m
                .name
                .strip_prefix(VISUAL_PREFIX)
                .and_then(|r| r.split_once('#'))
            {
                details.entry(owner).or_default().push(i);
            }
        }
        Ctx {
            table,
            scene,
            glb: table.manifest.meta.playfield_mesh.clone(),
            by_name,
            details,
            errors: Vec::new(),
            pass_budget: MAX_PASS_CHECKS,
        }
    }

    fn push(&mut self, rule: VisualRule, part: &str, file: &str, path: String, message: String) {
        self.errors.push(VisualFinding {
            rule,
            part: part.to_owned(),
            file: file.to_owned(),
            path,
            message,
        });
    }

    fn visual(&self, owner: &str) -> Option<usize> {
        self.by_name
            .get(format!("{VISUAL_PREFIX}{owner}").as_str())
            .copied()
    }

    fn details_of(&self, owner: &str) -> Vec<usize> {
        self.details.get(owner).cloned().unwrap_or_default()
    }

    fn undrawn(&mut self, owner: &str, file: &str, path: String, what: &str) {
        let glb = self.glb.clone();
        self.push(
            VisualRule::UndrawnCollider,
            owner,
            file,
            path,
            format!(
                "{what} `{owner}` has no visual node `{VISUAL_PREFIX}{owner}` in {glb} \
                 (REQ-VIS-001: every collider is drawn)"
            ),
        );
    }

    fn mismatch(&mut self, owner: &str, mesh: usize, message: String) {
        let glb = self.glb.clone();
        self.push(
            VisualRule::ColliderVisualMismatch,
            owner,
            &glb,
            format!("meshes[{mesh}]"),
            message,
        );
    }

    /// Both directions of the 0.5 mm agreement between visual node `vi`
    /// and the collider `surface` (with `collider_points` on it).
    fn agree(&mut self, owner: &str, vi: usize, surface: &Surface, collider_points: &[DVec3]) {
        let vis = &self.scene.meshes[vi];
        let vname = vis.name.clone();
        let points = world_points(vis);
        if let Some(k) = points.iter().position(|p| !surface.near(*p)) {
            let d = surface.distance(points[k]);
            self.mismatch(
                owner,
                vi,
                format!(
                    "vertex {k} of `{vname}` at {} is {} from the collider of `{owner}` \
                     (more than {VISUAL_TOLERANCE_MM} mm)",
                    mm(points[k]),
                    dist_mm(d)
                ),
            );
        }
        let visual = Surface::new(world_tris(vis), TOL_M);
        if let Some(k) = collider_points.iter().position(|p| !visual.near(*p)) {
            let d = visual.distance(collider_points[k]);
            self.mismatch(
                owner,
                vi,
                format!(
                    "collider point {k} of `{owner}` at {} is {} from its visual `{vname}` \
                     (more than {VISUAL_TOLERANCE_MM} mm)",
                    mm(collider_points[k]),
                    dist_mm(d)
                ),
            );
        }
    }

    /// Detail nodes of `owner` must lie within the tolerance of `surface`.
    fn details_on(&mut self, owner: &str, surface: &Surface) {
        for di in self.details_of(owner) {
            let m = &self.scene.meshes[di];
            let name = m.name.clone();
            let points = world_points(m);
            if let Some(k) = points.iter().position(|p| !surface.near(*p)) {
                let d = surface.distance(points[k]);
                self.mismatch(
                    owner,
                    di,
                    format!(
                        "detail `{name}` vertex {k} at {} is {} from the collider of `{owner}` \
                         (more than {VISUAL_TOLERANCE_MM} mm)",
                        mm(points[k]),
                        dist_mm(d)
                    ),
                );
            }
        }
    }

    /// Glb colliders `walls[i]` and `posts[i]`.
    fn layout_colliders(&mut self) {
        for (mi, m) in self.scene.meshes.iter().enumerate() {
            if !m.extras.collider {
                continue;
            }
            let Some(section) = layout_section(&m.name) else {
                continue;
            };
            let owner = m.name.as_str();
            if section == "walls" && self.mech_bound_wall(owner) {
                continue;
            }
            let Some(vi) = self.visual(owner) else {
                let glb = self.glb.clone();
                self.undrawn(owner, &glb, format!("meshes[{mi}]"), "collider");
                continue;
            };
            let tris = world_tris(m);
            let points: Vec<DVec3> = tris.iter().flatten().copied().collect();
            let surface = Surface::new(tris, TOL_M);
            self.agree(owner, vi, &surface, &points);
            if section == "posts" {
                self.post_details(owner, &points);
            } else {
                self.details_on(owner, &surface);
            }
        }
    }

    /// The nodes of the gate or diverter mechs binding the glb collider
    /// `name` (#281): `None` when no mech binds it, else the binding mechs'
    /// nodes ([`Self::mech_nodes`]), possibly empty.
    fn binding_mech_nodes(&self, name: &str) -> Option<Vec<usize>> {
        let mut any = false;
        let mut out = Vec::new();
        for (_, def) in binding_mechs(&self.table.manifest.mechs, name) {
            any = true;
            out.extend(self.mech_nodes(&def.id));
        }
        any.then_some(out)
    }

    /// A glb collider `walls[i]` bound to a gate or diverter (#281): it is
    /// drawn by the mech's nodes, so it needs no `visual:walls[i]` (a
    /// binding mech without any node is reported by [`Self::mechs`]), and
    /// a static visual drawn for it (or a detail `visual:walls[i]#...`) is
    /// a [`VisualRule::ColliderVisualMismatch`], one per offending node.
    /// Returns false (nothing checked) when no mech binds it.
    fn mech_bound_wall(&mut self, owner: &str) -> bool {
        let manifest = &self.table.manifest;
        let Some((_, mech)) = binding_mechs(&manifest.mechs, owner).next() else {
            return false;
        };
        let (id, kind) = (mech.id.clone(), kind_name(mech.kind));
        let exact = format!("{VISUAL_PREFIX}{owner}");
        let detail = format!("{exact}#");
        let offending: Vec<(usize, String)> = self
            .scene
            .meshes
            .iter()
            .enumerate()
            .filter(|(_, m)| m.name == exact || m.name.starts_with(detail.as_str()))
            .map(|(k, m)| (k, m.name.clone()))
            .collect();
        for (k, name) in offending {
            self.mismatch(
                owner,
                k,
                format!(
                    "static visual `{name}` is drawn for collider `{owner}`, which is bound to \
                     the {kind} mech `{id}` and drawn by the mech's moving node \
                     `{MECH_PREFIX}{id}.<part>`: the static copy shows the wall where the mech \
                     has moved it (REQ-VIS-001, REQ-VIS-002)"
                ),
            );
        }
        true
    }

    /// Post details stay within the post's plan radius plus the tolerance.
    fn post_details(&mut self, owner: &str, collider: &[DVec3]) {
        if collider.is_empty() {
            return;
        }
        // The axis: the centre of the plan bounds (exact for the
        // generator's regular polygons, whose side count is a multiple of 4).
        let (lo, hi) = collider.iter().fold(
            (DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY)),
            |(lo, hi), p| (vmin2(lo, p.truncate()), vmax2(hi, p.truncate())),
        );
        let centre = (lo + hi) * 0.5;
        let radius = collider
            .iter()
            .map(|p| (p.truncate() - centre).length())
            .fold(0.0, max_f64);
        for di in self.details_of(owner) {
            let m = &self.scene.meshes[di];
            let name = m.name.clone();
            let points = world_points(m);
            if let Some(k) = points
                .iter()
                .position(|p| outside_radius((p.truncate() - centre).length(), radius))
            {
                let r = (points[k].truncate() - centre).length();
                self.mismatch(
                    owner,
                    di,
                    format!(
                        "detail `{name}` vertex {k} at {} is {:.3} mm from the axis of `{owner}`, \
                         beyond its collider radius {:.3} mm + {VISUAL_TOLERANCE_MM} mm \
                         (REQ-VIS-006: nothing is drawn where the ball can go)",
                        mm(points[k]),
                        r * 1.0e3,
                        radius * 1.0e3
                    ),
                );
            }
        }
    }

    /// Every guide spline.
    fn guides(&mut self) {
        let manifest = &self.table.manifest;
        for (i, def) in manifest.splines.iter().enumerate() {
            if def.kind != SplineKind::Guide {
                continue;
            }
            let owner = def.id.as_str();
            let Some(vi) = self.visual(owner) else {
                self.undrawn(owner, TABLE_FILE, format!("splines[{i}]"), "guide spline");
                continue;
            };
            let Some(samples) = self.spline_samples(owner, FACET_TOLERANCE_M) else {
                continue;
            };
            let vis = &self.scene.meshes[vi];
            let points = world_points(vis);
            let mut height = points.iter().map(|p| p.z).fold(f64::NEG_INFINITY, max_f64)
                - samples.iter().map(|p| p.z).fold(f64::INFINITY, min_f64);
            if height.is_nan() || height <= 0.0 || height.is_infinite() {
                height = 0.0;
            }
            let up = DVec3::Z * height;
            let tris: Vec<[DVec3; 3]> = samples
                .windows(2)
                .flat_map(|w| [[w[0], w[1], w[1] + up], [w[0], w[1] + up, w[0] + up]])
                .collect();
            let surface = Surface::new(tris, TOL_M);
            // The foot of the wall is the collider's: the visual must
            // cover it; the visual's own top gives the height.
            self.agree(owner, vi, &surface, &samples);
            self.details_on(owner, &surface);
        }
    }

    /// Samples of the loader's spline `name` (m), chords at most `step`
    /// apart along each Bézier segment (estimated), at most
    /// [`MAX_SPLINE_SAMPLES`]; `None` when it does not construct.
    fn spline_samples(&self, name: &str, tolerance: f64) -> Option<Vec<DVec3>> {
        let s = self.table.splines.iter().find(|s| s.name == name)?;
        spline_samples(&s.points_m, s.closed, tolerance)
    }

    /// Every flipper (not the backbox's).
    fn flippers(&mut self) {
        let manifest = &self.table.manifest;
        for (i, def) in manifest.flippers.iter().enumerate() {
            if def.id.starts_with(BACKBOX_PREFIX) {
                continue;
            }
            let owner = format!("flipper:{}", def.id);
            let Some(vi) = self.visual(&owner) else {
                self.undrawn(&owner, TABLE_FILE, format!("flippers[{i}]"), "flipper");
                continue;
            };
            let config = flipper_config(def);
            let Ok(p) = pose(&config, config.rest_angle_deg, 0.0) else {
                continue;
            };
            self.flipper_agree(&owner, vi, &p);
        }
    }

    fn flipper_agree(&mut self, owner: &str, vi: usize, p: &Pose) {
        let outside = |w: DVec3| {
            let local = p.frame.local(w);
            let d = p
                .bat
                .closest_point(Vec3::new(local.x as f32, local.y as f32, local.z as f32));
            f64::from(d.distance)
        };
        let vis = &self.scene.meshes[vi];
        let vname = vis.name.clone();
        let points = world_points(vis);
        if let Some((k, d)) = points
            .iter()
            .map(|&w| outside(w))
            .enumerate()
            .find(|(_, d)| d.is_nan() || d.abs() > TOL_M)
        {
            self.mismatch(
                owner,
                vi,
                format!(
                    "vertex {k} of `{vname}` at {} is {} from the physics bat of `{owner}` at \
                     rest (more than {VISUAL_TOLERANCE_MM} mm)",
                    mm(points[k]),
                    dist_mm(d.abs())
                ),
            );
        }
        // The bat's rims (bottom and top) must be covered by the visual.
        let visual = Surface::new(world_tris(vis), TOL_M);
        let rims: Vec<DVec3> = [0.0, p.height]
            .into_iter()
            .flat_map(|z| {
                p.profile
                    .outline
                    .iter()
                    .map(move |q| p.frame.world([q[0], q[1], z]))
            })
            .collect();
        if let Some(k) = rims.iter().position(|w| !visual.near(*w)) {
            let d = visual.distance(rims[k]);
            self.mismatch(
                owner,
                vi,
                format!(
                    "the physics bat of `{owner}` at {} is {} from its visual `{vname}` \
                     (more than {VISUAL_TOLERANCE_MM} mm)",
                    mm(rims[k]),
                    dist_mm(d)
                ),
            );
        }
        for di in self.details_of(owner) {
            let m = &self.scene.meshes[di];
            let name = m.name.clone();
            let points = world_points(m);
            if let Some((k, d)) = points
                .iter()
                .map(|&w| outside(w))
                .enumerate()
                .find(|(_, d)| d.is_nan() || *d > TOL_M)
            {
                self.mismatch(
                    owner,
                    di,
                    format!(
                        "detail `{name}` vertex {k} at {} lies {} outside the physics bat of \
                         `{owner}` at rest (more than {VISUAL_TOLERANCE_MM} mm)",
                        mm(points[k]),
                        dist_mm(d)
                    ),
                );
            }
        }
    }

    /// Every rollover switch with a position (not the backbox's).
    fn rollovers(&mut self) {
        let manifest = &self.table.manifest;
        for (i, s) in manifest.switches.iter().enumerate() {
            if s.kind != SwitchKind::Rollover
                || s.position.is_none()
                || s.id.starts_with(BACKBOX_PREFIX)
            {
                continue;
            }
            let owner = format!("rollover:{}", s.id);
            if self.visual(&owner).is_none() {
                self.undrawn(
                    &owner,
                    TABLE_FILE,
                    format!("switches[{i}]"),
                    "rollover switch",
                );
            }
        }
    }

    /// The nodes of mech `id`: its moving nodes `mech:<id>.<part>` (a part
    /// without a `.`), `visual:mech:<id>` and its details, scene order.
    fn mech_nodes(&self, id: &str) -> Vec<usize> {
        let prefix = format!("{MECH_PREFIX}{id}.");
        let owner = format!("{MECH_PREFIX}{id}");
        let mut out: Vec<usize> = self
            .by_name
            .range(prefix.as_str()..)
            .take_while(|(name, _)| name.starts_with(prefix.as_str()))
            .filter(|(name, _)| {
                let part = &name[prefix.len()..];
                !part.is_empty() && !part.contains('.')
            })
            .map(|(_, &i)| i)
            .collect();
        out.extend(self.visual(&owner));
        out.extend(self.details_of(&owner));
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Every `[[mechs]]` entry (not the backbox's): drawn, its contact
    /// nodes' bounds equal to its collider's within
    /// [`MECH_FOOTPRINT_TOLERANCE_MM`], and every vertex of its nodes
    /// inside its collider grown by [`VISUAL_TOLERANCE_MM`] or flush
    /// (at most [`FLUSH_MM`] above its playfield).
    fn mechs(&mut self) {
        let defaults = MechDefaults::default();
        let manifest = &self.table.manifest;
        for (i, def) in manifest.mechs.iter().enumerate() {
            if !super::mechs::on_playfield(def) {
                continue;
            }
            let owner = format!("{MECH_PREFIX}{}", def.id);
            let nodes = self.mech_nodes(&def.id);
            if nodes.is_empty() {
                let glb = self.glb.clone();
                self.push(
                    VisualRule::UndrawnCollider,
                    &owner,
                    TABLE_FILE,
                    format!("mechs[{i}]"),
                    format!(
                        "mech `{owner}` has no visual node (`{owner}.<part>` or \
                         `{VISUAL_PREFIX}{owner}#<detail>`) in {glb} (REQ-VIS-001: every \
                         mechanism is drawn)"
                    ),
                );
                continue;
            }
            // A mech the solver refuses has no collider to agree with (the
            // loader reports it).
            let Ok(resolved) = resolve_mech(def, &defaults) else {
                continue;
            };
            let floor = resolved.position_m[2];
            let collider = mech_collider(&resolved);
            // Only the colliders pin_sim enables at rest (#281): a gate's
            // bound set, a diverter's `.off` set.
            let bound: Vec<usize> = match collider {
                MechCollider::Bound => self
                    .scene
                    .meshes
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.extras.collider && rest_collider(def.kind, &def.id, &m.name))
                    .map(|(k, _)| k)
                    .collect(),
                _ => Vec::new(),
            };
            let bound_tris: Vec<[DVec3; 3]> = bound
                .iter()
                .flat_map(|&k| world_tris(&self.scene.meshes[k]))
                .collect();
            let target = match collider {
                MechCollider::Bound if !bound_tris.is_empty() => {
                    points_bounds(bound_tris.iter().flatten().copied())
                }
                c => c
                    .bounds()
                    .map(|(lo, hi)| (DVec3::from_array(lo), DVec3::from_array(hi))),
            };
            if let Some(target) = target {
                self.mech_footprint(i, def, &owner, target);
            }
            let surface = (!bound_tris.is_empty()).then(|| Surface::new(bound_tris, TOL_M));
            self.mech_vertices(&owner, &nodes, &collider, surface.as_ref(), floor);
        }
    }

    /// The bounds of the contact nodes of mech `def` against `target`.
    fn mech_footprint(&mut self, i: usize, def: &MechDef, owner: &str, target: (DVec3, DVec3)) {
        let tol = f64::from(MECH_FOOTPRINT_TOLERANCE_MM) * 1.0e-3 + HEIGHT_SLACK_M;
        let mut union: Option<(DVec3, DVec3)> = None;
        let mut first = None;
        for part in contact_parts(def.kind) {
            let name = format!("{owner}.{part}");
            let Some(&k) = self.by_name.get(name.as_str()) else {
                self.push(
                    VisualRule::ColliderVisualMismatch,
                    owner,
                    TABLE_FILE,
                    format!("mechs[{i}]"),
                    format!(
                        "mech `{owner}` has no contact node `{name}`: its collider is not drawn \
                         (REQ-VIS-001)"
                    ),
                );
                return;
            };
            first.get_or_insert(k);
            if let Some(b) = points_bounds(world_points(&self.scene.meshes[k]).into_iter()) {
                union = Some(match union {
                    Some((lo, hi)) => (vmin3(lo, b.0), vmax3(hi, b.1)),
                    None => b,
                });
            }
        }
        let Some(k) = first else {
            return;
        };
        let parts = contact_parts(def.kind)
            .iter()
            .map(|p| format!("`{owner}.{p}`"))
            .collect::<Vec<_>>()
            .join(" + ");
        let Some((lo, hi)) = union else {
            self.mismatch(
                owner,
                k,
                format!("the contact nodes {parts} of mech `{owner}` have no vertex"),
            );
            return;
        };
        let (tlo, thi) = target;
        let faces = [
            ("-x", lo.x, tlo.x),
            ("-y", lo.y, tlo.y),
            ("-z", lo.z, tlo.z),
            ("+x", hi.x, thi.x),
            ("+y", hi.y, thi.y),
            ("+z", hi.z, thi.z),
        ];
        if let Some((face, v, c)) = faces
            .into_iter()
            .find(|(_, v, c)| (v - c).abs().is_nan() || (v - c).abs() > tol)
        {
            self.mismatch(
                owner,
                k,
                format!(
                    "the {face} face of the contact nodes {parts} of mech `{owner}` is at {} mm, \
                     {} from its collider's {} mm (more than {MECH_FOOTPRINT_TOLERANCE_MM} mm)",
                    fmt_mm(v),
                    dist_mm((v - c).abs()),
                    fmt_mm(c)
                ),
            );
        }
    }

    /// Every vertex of the mech's nodes inside its collider grown by the
    /// tolerance, or flush with its playfield (REQ-VIS-006).
    fn mech_vertices(
        &mut self,
        owner: &str,
        nodes: &[usize],
        collider: &MechCollider,
        bound: Option<&Surface>,
        floor: f64,
    ) {
        let flush = floor + f64::from(FLUSH_MM) * 1.0e-3 + HEIGHT_SLACK_M;
        for &k in nodes {
            let m = &self.scene.meshes[k];
            let name = m.name.clone();
            let points = world_points(m);
            let inside = |p: DVec3| {
                if p.z <= flush {
                    return true;
                }
                match (collider.outside_distance(p.to_array()), bound) {
                    (Some(d), _) => d <= TOL_M + HEIGHT_SLACK_M,
                    (None, Some(s)) => s.near(p),
                    (None, None) => false,
                }
            };
            if let Some(v) = points.iter().position(|&p| !inside(p)) {
                self.mismatch(
                    owner,
                    k,
                    format!(
                        "vertex {v} of `{name}` at {} is neither within {VISUAL_TOLERANCE_MM} mm \
                         of the collider of `{owner}` nor flush (at most {FLUSH_MM} mm above its \
                         playfield) (REQ-VIS-006: nothing is drawn where the ball can go)",
                        mm(points[v])
                    ),
                );
            }
        }
    }

    /// REQ-VIS-006: ramps, wireforms and decks over drawn layer-0 walls.
    fn pass_through(&mut self) {
        let d = ball_diameter_m(self.table);
        let walls: Vec<Wall> = self
            .scene
            .meshes
            .iter()
            .filter(|m| {
                m.extras.collider
                    && m.extras.collision_layer.unwrap_or(0) == 0
                    && layout_section(&m.name) == Some("walls")
                    && (self.visual(&m.name).is_some()
                        // A mech-bound wall is drawn by its flap or blade
                        // at rest (#281).
                        || self
                            .binding_mech_nodes(&m.name)
                            .is_some_and(|n| !n.is_empty()))
            })
            .filter_map(Wall::new)
            .collect();
        if walls.is_empty() {
            return;
        }
        let parts = table_parts(self.table);
        let manifest = &self.table.manifest;
        let mut budget = self.pass_budget;
        for (i, def) in manifest.splines.iter().enumerate() {
            if !(def.layer > 0 || def.kind == SplineKind::Wireform) {
                continue;
            }
            let Some(samples) = self.spline_samples(&def.id, FACET_TOLERANCE_M) else {
                continue;
            };
            let samples = densify(&samples, PASS_SAMPLE_M);
            let (half, drop) = footprint(def.kind, def.gauge, &def.id, &parts);
            // Only an entirely recessed run with room for the largest
            // declared ball can pass below a wall. Check the actual top
            // of the guide too, not just its centreline. A run crossing
            // z=0 is still subject to the normal overflight test.
            let mut top = samples.iter().map(|p| p.z).fold(f64::NEG_INFINITY, max_f64) + d + drop;
            if top <= HEIGHT_SLACK_M
                && let Some(vi) = self.visual(&def.id)
            {
                for p in world_points(&self.scene.meshes[vi]) {
                    top = max_f64(top, p.z);
                }
            }
            let blocks = Blocks::new(&samples, half);
            for w in &walls {
                if def.layer > 0 && w.above(top) {
                    continue;
                }
                let Some(lowest) = blocks.lowest_over(w, half, &mut budget) else {
                    self.over_budget(&def.id, TABLE_FILE, format!("splines[{i}]"));
                    return;
                };
                if let Some(z) = lowest {
                    self.check_clearance(
                        &def.id,
                        TABLE_FILE,
                        format!("splines[{i}]"),
                        w,
                        z - drop,
                        d,
                    );
                }
            }
        }
        for (mi, m) in self.scene.meshes.iter().enumerate() {
            if !(m.extras.collider && m.extras.collision_layer.unwrap_or(0) >= 1) {
                continue;
            }
            let tris = world_tris(m);
            let top = tris
                .iter()
                .flatten()
                .map(|p| p.z)
                .fold(f64::NEG_INFINITY, max_f64)
                + d;
            for w in &walls {
                if w.above(top) {
                    continue;
                }
                let cost = (tris.len() as u64).saturating_mul(w.segments.len() as u64);
                if cost > budget {
                    let glb = self.glb.clone();
                    self.over_budget(&m.name, &glb, format!("meshes[{mi}]"));
                    return;
                }
                budget -= cost;
                let lowest = tris
                    .iter()
                    .filter(|t| w.overlaps_triangle(t))
                    .map(|t| min_f64(min_f64(t[0].z, t[1].z), t[2].z))
                    .fold(None, |a: Option<f64>, z| {
                        Some(a.map_or(z, |a| min_f64(a, z)))
                    });
                if let Some(z) = lowest {
                    let glb = self.glb.clone();
                    self.check_clearance(&m.name, &glb, format!("meshes[{mi}]"), w, z, d);
                }
            }
        }
    }

    fn over_budget(&mut self, part: &str, file: &str, path: String) {
        self.push(
            VisualRule::DrawnPassThrough,
            part,
            file,
            path,
            format!(
                "`{part}` could not be checked against the drawn walls within the validator's \
                 work budget ({MAX_PASS_CHECKS} tests); simplify the geometry"
            ),
        );
    }

    fn check_clearance(
        &mut self,
        part: &str,
        file: &str,
        path: String,
        w: &Wall,
        lowest: f64,
        d: f64,
    ) {
        let required = w.top + d;
        if lowest + HEIGHT_SLACK_M >= required {
            return;
        }
        self.push(
            VisualRule::DrawnPassThrough,
            part,
            file,
            path,
            format!(
                "`{part}` passes over the drawn wall `{}` with its lowest point {:.2} mm above \
                 the playfield, below the {:.2} mm REQ-VIS-006 requires (wall top {:.2} mm + \
                 ball diameter {:.2} mm)",
                w.name,
                lowest * 1.0e3,
                required * 1.0e3,
                w.top * 1.0e3,
                d * 1.0e3
            ),
        );
    }
}

/// The table's own resolved parts (layout-bound ones cannot be resolved
/// without `layout.toml` and are left out); empty when they do not
/// resolve.
pub(super) fn table_parts(table: &LoadedTable) -> Vec<ResolvedPart> {
    let m = &table.manifest;
    let Ok(lib) = m.part_library() else {
        return Vec::new();
    };
    let mut parts = m.resolve_parts(&lib).unwrap_or_default();
    // The generator applies a table's kind defaults to unbound wireforms
    // too. Use that same tube radius for the rail and headroom checks.
    if !m.part_styles.is_empty() {
        let _ = crate::layout::finishes::defaults(None, m, &mut parts, &lib);
    }
    parts
}

/// Plan half-width and drop below the centre line (m) of a ramp spline:
/// a wireform's gauge / 2 + tube radius and its tube radius (the rails'
/// tubes hang that far below their axes); a guide's half thickness (0 when
/// no part gives one) and no drop: a guide is a vertical wall standing on
/// its spline, so its foot is its lowest point.
fn footprint(kind: SplineKind, gauge: Option<f32>, id: &str, parts: &[ResolvedPart]) -> (f64, f64) {
    let bound = parts.iter().find(|p| {
        p.bind
            .as_deref()
            .is_some_and(|b| b == id || b.strip_prefix("splines:") == Some(id))
    });
    let positive = |v: Option<f32>| v.filter(|v| v.is_finite() && *v > 0.0).map(f64::from);
    match kind {
        SplineKind::Wireform => {
            let tube = positive(bound.and_then(|p| p.fields.tube_radius))
                .or_else(|| positive(builtin_field(PartKind::Wireform, |f| f.tube_radius)))
                .unwrap_or(1.5)
                * 1.0e-3;
            let g = positive(gauge).unwrap_or(0.0) * 1.0e-3;
            (0.5 * g + tube, tube)
        }
        SplineKind::Guide => {
            let t = positive(bound.and_then(|p| p.fields.thickness)).unwrap_or(0.0) * 1.0e-3;
            (0.5 * t, 0.0)
        }
    }
}

fn builtin_field(
    kind: PartKind,
    f: impl Fn(&pin_core::schema::parts::StyleFields) -> Option<f32>,
) -> Option<f32> {
    pin_core::schema::parts::PartLibrary::builtin()
        .ok()?
        .resolve_style(kind.name())
        .ok()
        .and_then(|s| f(&s.fields))
}

/// The largest declared ball diameter (m); the standard ball's when none
/// is declared.
pub(super) fn ball_diameter_m(table: &LoadedTable) -> f64 {
    let d = table
        .manifest
        .balls
        .profiles
        .iter()
        .filter_map(|n| builtin_profile(n))
        .map(|p| f64::from(p.diameter_m))
        .filter(|d| d.is_finite() && *d > 0.0)
        .fold(None, |a: Option<f64>, d| {
            Some(a.map_or(d, |a| max_f64(a, d)))
        });
    d.or_else(|| builtin_profile("standard_steel").map(|p| f64::from(p.diameter_m)))
        .unwrap_or(STANDARD_BALL_M)
}

/// Samples of the spline through `points` (m): per Bézier segment, `k`
/// uniform steps with `max|B''| / (8 k²) ≤ tolerance`, at most
/// [`MAX_SPLINE_SAMPLES`] in all. `None` when it does not construct.
pub(crate) fn spline_samples(
    points: &[[f32; 3]],
    closed: bool,
    tolerance: f64,
) -> Option<Vec<DVec3>> {
    let through: Vec<Vec3> = points.iter().map(|&p| Vec3::from_array(p)).collect();
    if through.len() < 2 || through.iter().any(|p| !p.is_finite()) {
        return None;
    }
    let spline = if closed {
        CubicSpline::interpolate_closed(&through)
    } else {
        CubicSpline::interpolate(&through)
    }
    .ok()?;
    let segments = spline.segments();
    let per_segment_cap = (MAX_SPLINE_SAMPLES / segments.len().max(1)).max(1);
    let mut out = Vec::new();
    for (i, seg) in segments.iter().enumerate() {
        let [p0, p1, p2, p3] = seg.p;
        let a = (p0 - p1 * 2.0 + p2).as_dvec3().length();
        let b = (p1 - p2 * 2.0 + p3).as_dvec3().length();
        let k = libm::sqrt(6.0 * max_f64(a, b) / (8.0 * tolerance)).ceil();
        let k = if k.is_finite() {
            (k as usize).clamp(1, per_segment_cap)
        } else {
            per_segment_cap
        };
        if i == 0 {
            out.push(p0.as_dvec3());
        }
        for j in 1..k {
            out.push(seg.point(j as f32 / k as f32).as_dvec3());
        }
        out.push(p3.as_dvec3());
    }
    Some(out)
}

/// `points` with extra points on every chord longer than `step` (m), at
/// most [`MAX_SPLINE_SAMPLES`] extra per chord.
fn densify(points: &[DVec3], step: f64) -> Vec<DVec3> {
    let mut out = Vec::with_capacity(points.len());
    for (i, &p) in points.iter().enumerate() {
        if i > 0 {
            let a = points[i - 1];
            let n = ((p - a).length() / step).ceil();
            let n = if n.is_finite() {
                (n as usize).clamp(1, MAX_SPLINE_SAMPLES)
            } else {
                1
            };
            for j in 1..n {
                out.push(a + (p - a) * (j as f64 / n as f64));
            }
        }
        out.push(p);
    }
    out
}

fn cross2(a: DVec2, b: DVec2) -> f64 {
    a.x * b.y - a.y * b.x
}

/// Whether plan segments `a b` and `c d` cross or touch.
fn segments_cross(a: DVec2, b: DVec2, c: DVec2, d: DVec2) -> bool {
    let (d1, d2) = (cross2(d - c, a - c), cross2(d - c, b - c));
    let (d3, d4) = (cross2(b - a, c - a), cross2(b - a, d - a));
    let straddle = |x: f64, y: f64| (x > 0.0 && y < 0.0) || (x < 0.0 && y > 0.0);
    if straddle(d1, d2) && straddle(d3, d4) {
        return true;
    }
    let on = |p: DVec2, q: DVec2, r: DVec2, o: f64| {
        o == 0.0
            && r.x >= min_f64(p.x, q.x)
            && r.x <= max_f64(p.x, q.x)
            && r.y >= min_f64(p.y, q.y)
            && r.y <= max_f64(p.y, q.y)
    };
    on(c, d, a, d1) || on(c, d, b, d2) || on(a, b, c, d3) || on(a, b, d, d4)
}

/// Plan distance between segments `a b` and `c d`.
fn segment_gap(a: DVec2, b: DVec2, c: DVec2, d: DVec2) -> f64 {
    if segments_cross(a, b, c, d) {
        return 0.0;
    }
    let e = |p: DVec2, q: DVec2, r: DVec2| {
        segment_distance(p.extend(0.0), q.extend(0.0), r.extend(0.0))
    };
    min_f64(
        min_f64(e(a, c, d), e(b, c, d)),
        min_f64(e(c, a, b), e(d, a, b)),
    )
}

/// A drawn layer-0 wall: its plan centre line (one segment per triangle:
/// its longest plan edge) and its top height.
struct Wall {
    name: String,
    segments: Vec<(DVec2, DVec2)>,
    top: f64,
    bottom: f64,
    lo: DVec2,
    hi: DVec2,
}

impl Wall {
    fn above(&self, top: f64) -> bool {
        top.is_finite() && top <= min_f64(0.0, self.bottom) + HEIGHT_SLACK_M
    }

    fn new(m: &MeshData) -> Option<Wall> {
        let tris = world_tris(m);
        if tris.is_empty() {
            return None;
        }
        let mut segments = Vec::with_capacity(tris.len());
        let mut top = f64::NEG_INFINITY;
        let mut bottom = f64::INFINITY;
        let (mut lo, mut hi) = (DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY));
        for t in &tris {
            let p = t.map(|v| v.truncate());
            let edges = [(p[0], p[1]), (p[1], p[2]), (p[2], p[0])];
            let longest = edges.into_iter().fold(edges[0], |a, e| {
                if (e.1 - e.0).length() > (a.1 - a.0).length() {
                    e
                } else {
                    a
                }
            });
            segments.push(longest);
            for v in t {
                top = max_f64(top, v.z);
                bottom = min_f64(bottom, v.z);
                lo = vmin2(lo, v.truncate());
                hi = vmax2(hi, v.truncate());
            }
        }
        Some(Wall {
            name: m.name.clone(),
            segments,
            top,
            bottom,
            lo,
            hi,
        })
    }

    /// Whether the plan triangle `t` overlaps the wall's centre line.
    fn overlaps_triangle(&self, t: &[DVec3; 3]) -> bool {
        let p = t.map(|v| v.truncate());
        let (tlo, thi) = (
            vmin2(vmin2(p[0], p[1]), p[2]),
            vmax2(vmax2(p[0], p[1]), p[2]),
        );
        if tlo.x > self.hi.x || tlo.y > self.hi.y || thi.x < self.lo.x || thi.y < self.lo.y {
            return false;
        }
        let area = cross2(p[1] - p[0], p[2] - p[0]);
        let inside = |q: DVec2| {
            if area == 0.0 {
                return false;
            }
            let s = area.signum();
            (0..3).all(|k| s * cross2(p[(k + 1) % 3] - p[k], q - p[k]) >= 0.0)
        };
        self.segments.iter().any(|&(a, b)| {
            inside(a) || inside(b) || (0..3).any(|k| segments_cross(a, b, p[k], p[(k + 1) % 3]))
        })
    }
}

/// Spline samples grouped into blocks with plan bounds, for the
/// pass-through prefilter.
struct Blocks<'a> {
    samples: &'a [DVec3],
    bounds: Vec<(usize, DVec2, DVec2)>,
}

impl<'a> Blocks<'a> {
    fn new(samples: &'a [DVec3], half: f64) -> Blocks<'a> {
        let mut bounds = Vec::new();
        let mut start = 0;
        while start + 1 < samples.len() {
            let end = (start + BLOCK).min(samples.len() - 1);
            let (mut lo, mut hi) = (DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY));
            for p in &samples[start..=end] {
                lo = vmin2(lo, p.truncate());
                hi = vmax2(hi, p.truncate());
            }
            bounds.push((start, lo - half, hi + half));
            start = end;
        }
        Blocks { samples, bounds }
    }

    /// The lowest centre-line height (m) where the spline, `half` wide in
    /// plan, overlaps the wall's centre line (`Some(None)` when it never
    /// does); `None` when the tests would exceed `budget` (decremented).
    fn lowest_over(&self, w: &Wall, half: f64, budget: &mut u64) -> Option<Option<f64>> {
        let mut lowest: Option<f64> = None;
        for &(start, lo, hi) in &self.bounds {
            if lo.x > w.hi.x || lo.y > w.hi.y || hi.x < w.lo.x || hi.y < w.lo.y {
                continue;
            }
            // Only the wall segments near this block.
            let near: Vec<(DVec2, DVec2)> = w
                .segments
                .iter()
                .copied()
                .filter(|&(c, d)| {
                    let (slo, shi) = (vmin2(c, d), vmax2(c, d));
                    slo.x <= hi.x && slo.y <= hi.y && shi.x >= lo.x && shi.y >= lo.y
                })
                .collect();
            let end = (start + BLOCK).min(self.samples.len() - 1);
            let cost = (w.segments.len() + (end - start) * near.len()) as u64;
            if cost > *budget {
                return None;
            }
            *budget -= cost;
            for k in start..end {
                let (a, b) = (self.samples[k], self.samples[k + 1]);
                let (pa, pb) = (a.truncate(), b.truncate());
                if near.iter().any(|&(c, d)| segment_gap(pa, pb, c, d) <= half) {
                    let z = min_f64(a.z, b.z);
                    lowest = Some(lowest.map_or(z, |l| min_f64(l, z)));
                }
            }
        }
        Some(lowest)
    }
}

/// The kind's name in `table.toml` (gate or diverter, the kinds that
/// bind glb colliders).
fn kind_name(kind: MechKind) -> &'static str {
    match kind {
        MechKind::Diverter => "diverter",
        _ => "gate",
    }
}

/// Whether a detail at plan distance `r` (m) from a post's axis reaches
/// beyond the post's `radius` plus the tolerance (NaN counts as beyond).
fn outside_radius(r: f64, radius: f64) -> bool {
    r.is_nan() || r > radius + TOL_M
}

/// Checks the bundle's visuals against its colliders (see the
/// [module docs](super)): [`VisualRule::UndrawnCollider`],
/// [`VisualRule::ColliderVisualMismatch`] and
/// [`VisualRule::DrawnPassThrough`] errors, sorted by (file, path,
/// message). `scene` is the table's `meta.playfield_mesh`, loaded with
/// `pin_assets::load_gltf`.
///
/// Pure (no I/O), deterministic, and never panics: it tolerates empty or
/// degenerate meshes, out-of-range indices and hand-built inconsistent
/// tables. Guide visuals are checked in plan and from the guide's foot up;
/// the guide height lives in `layout.toml`, so the visual's own top is
/// taken as the ribbon's height.
#[must_use]
pub fn validate_visuals(table: &LoadedTable, scene: &GltfScene) -> VisualReport {
    validate_with_budget(table, scene, MAX_PASS_CHECKS)
}

/// [`validate_visuals`] with a pass-through work budget of `budget` tests.
pub(super) fn validate_with_budget(
    table: &LoadedTable,
    scene: &GltfScene,
    budget: u64,
) -> VisualReport {
    let mut ctx = Ctx::new(table, scene);
    ctx.pass_budget = budget;
    ctx.layout_colliders();
    ctx.guides();
    ctx.flippers();
    ctx.rollovers();
    ctx.mechs();
    ctx.pass_through();
    let glb = ctx.glb.clone();
    ctx.errors.extend(super::kit3::check(table, scene, &glb));
    let mut errors = ctx.errors;
    errors.sort_by(|a, b| (&a.file, &a.path, &a.message).cmp(&(&b.file, &b.path, &b.message)));
    errors.dedup();
    VisualReport {
        errors,
        warnings: Vec::new(),
    }
}

/// Loads a bundle (`load_table`, then `load_gltf` of
/// `meta.playfield_mesh`) and runs [`validate_visuals`] on it.
///
/// # Errors
/// Whatever `load_table` / `load_gltf` report.
pub fn validate_bundle(vfs: &Vfs) -> Result<VisualReport, AssetError> {
    let table = load_table(vfs)?;
    let scene = load_gltf(vfs, &table.manifest.meta.playfield_mesh)?;
    Ok(validate_visuals(&table, &scene))
}
