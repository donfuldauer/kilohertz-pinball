//! Lane, flipper-gap, wireform, scoop / VUK and restriction checks.

use super::geom::{self, Filter, LayerSel, Slope, Tri, TriIndex, WALKABLE_NZ};
use super::{
    Ball, Feature, Finding, Sink, TABLE, VUK_EXIT_TOLERANCE_MM, WIREFORM_MAX_CONTACT_DEG,
    WIREFORM_MIN_CONTACT_DEG, mm,
};
use core::cell::Cell;
use glam::{DVec2, DVec3, Vec3};
use pin_assets::{GltfScene, LoadedTable};
use pin_core::PhysicsDefaults;
use pin_core::flipper::FlipperShape;
use pin_core::fmath::{max_f32, max_f64, min_f32, min_f64};
use pin_core::schema::table::{MechKind, SplineKind};
use pin_physics::ball::MovingBodies;
use pin_physics::flipper::FlipperSet;
use pin_physics::world::CubicSpline;

/// A VUK exit within this plan distance (m) of a guide or wireform of its
/// layer counts as supported (a ramp or rail catches it); so does one
/// within it of a walkable backbox collider of its layer below it.
const EXIT_SPLINE_REACH_M: f64 = 0.1;

/// Spacing (m) of the samples along lane rails and wireform centrelines.
const SAMPLE_STEP_M: f64 = 2.0e-3;

/// A guide wall seen in plan view.
pub(super) struct GuideWall {
    pub layer: u8,
    /// The guide's plan view (z = 0).
    pub flat: CubicSpline,
    /// Lowest point of the wall's bottom edge, m.
    pub z_lo: f64,
}

/// What the checks read.
pub(super) struct World<'a> {
    pub table: &'a LoadedTable,
    pub scene: &'a GltfScene,
    pub tris: &'a [Tri],
    pub index: &'a TriIndex,
    /// Narrow-phase candidates examined so far (`IndexStats::pairs_examined`).
    pub pairs: Cell<u64>,
    /// The playfield glTF's file name (findings on meshes).
    pub glb: &'a str,
    /// The bundle's backbox colliders (`pin_assets::BACKBOX_COLLIDERS_FILE`),
    /// when it has them: their triangles follow the playfield's in `tris`,
    /// with mesh indices offset by `scene.meshes.len()`.
    pub backbox: Option<&'a GltfScene>,
}

impl World<'_> {
    /// Counts `n` narrow-phase candidates examined.
    pub fn count(&self, n: usize) {
        self.pairs.set(self.pairs.get().saturating_add(n as u64));
    }

    /// The file, the mesh index within that file and the node name of
    /// [`Tri::mesh`] `mesh` (`"?"` when out of range).
    pub fn mesh_ref(&self, mesh: usize) -> (&str, usize, &str) {
        let own = self.scene.meshes.len();
        if mesh < own {
            return (self.glb, mesh, self.scene.meshes[mesh].name.as_str());
        }
        match self.backbox {
            Some(bb) => (
                pin_assets::BACKBOX_COLLIDERS_FILE,
                mesh - own,
                bb.meshes.get(mesh - own).map_or("?", |m| m.name.as_str()),
            ),
            None => (self.glb, mesh, "?"),
        }
    }

    pub fn guide_walls(&self) -> Vec<GuideWall> {
        let mut out = Vec::new();
        for s in &self.table.splines {
            if s.kind != SplineKind::Guide {
                continue;
            }
            let flat: Vec<Vec3> = s
                .points_m
                .iter()
                .map(|p| Vec3::new(p[0], p[1], 0.0))
                .collect();
            let Some(spline) = geom::build_spline(&flat, s.closed) else {
                continue;
            };
            let z_lo = s
                .points_m
                .iter()
                .map(|p| f64::from(p[2]))
                .fold(f64::INFINITY, min_f64);
            out.push(GuideWall {
                layer: s.layer,
                flat: spline,
                z_lo,
            });
        }
        out
    }

    /// Whether a ball of radius `r` centred at `e` on `layer` is over a
    /// walkable collider of that layer (whose surface is below the ball's
    /// centre by at least `r` minus a millimetre), or near a guide or
    /// wireform of the layer, or within [`EXIT_SPLINE_REACH_M`] (plan) of
    /// a walkable backbox collider of the layer below it (the shelf around
    /// the entry hole the generated backbox VUK kicks the ball up through).
    fn supported(&self, layer: u8, e: DVec3, r: f64) -> bool {
        let q = e.truncate();
        let below = |t: &Tri, p: DVec2| t.z_at(p) <= e.z - r + 1.0e-3;
        let mut idx = Vec::new();
        let walkable = Filter {
            layer: LayerSel::Only(layer),
            slopes: Slope::Walkable.bit(),
            ..Filter::ANY
        };
        self.index.query(self.tris, q, q, &walkable, &mut idx);
        let floor = idx.iter().any(|&i| {
            self.count(1);
            let t = &self.tris[i as usize];
            t.layer == layer && t.nz() >= WALKABLE_NZ && t.contains_plan(q) && below(t, q)
        });
        let reach = DVec2::splat(EXIT_SPLINE_REACH_M);
        let backbox_floor = self.backbox.is_some() && {
            let own = self.scene.meshes.len();
            self.index
                .query(self.tris, q - reach, q + reach, &walkable, &mut idx);
            idx.iter().any(|&i| {
                self.count(1);
                let t = &self.tris[i as usize];
                if t.mesh < own || t.layer != layer || t.nz() < WALKABLE_NZ {
                    return false;
                }
                let p = t.plan_closest(q);
                p.distance(q) <= EXIT_SPLINE_REACH_M && below(t, p)
            })
        };
        floor
            || backbox_floor
            || self.table.splines.iter().any(|s| {
                s.layer == layer && near_spline(&s.points_m, s.closed, e, EXIT_SPLINE_REACH_M)
            })
    }

    /// Smallest distance from `c` to the colliders of `layer` accepted by
    /// `keep`, looked for within `reach` (returns `reach` when none is
    /// closer). Guide walls of the layer count when their bottom edge is
    /// below `c.z + top` (their height is not known here: taken as tall).
    fn clearance(
        &self,
        guides: &[GuideWall],
        layer: u8,
        c: DVec3,
        reach: f64,
        top: f64,
        keep: impl Fn(&Tri, DVec3) -> bool,
    ) -> f64 {
        let mut best = reach;
        let mut idx = Vec::new();
        let r = DVec2::splat(reach);
        let near = Filter {
            layer: LayerSel::Only(layer),
            z_lo: c.z - reach,
            z_hi: c.z + reach,
            ..Filter::ANY
        };
        self.index.query(
            self.tris,
            c.truncate() - r,
            c.truncate() + r,
            &near,
            &mut idx,
        );
        self.count(idx.len());
        for &i in &idx {
            let t = &self.tris[i as usize];
            if t.layer != layer || t.min.z > c.z + reach || t.max.z < c.z - reach {
                continue;
            }
            let q = t.closest(c);
            if keep(t, q) {
                best = min_f64(best, q.distance(c));
            }
        }
        for g in guides
            .iter()
            .filter(|g| g.layer == layer && g.z_lo <= c.z + top)
        {
            let cp = g
                .flat
                .closest_point(Vec3::new(c.x as f32, c.y as f32, 0.0), None);
            if cp.distance.is_finite() {
                best = min_f64(best, f64::from(cp.distance));
            }
        }
        best
    }
}

/// Whether `e` lies within `reach` of the interpolated spline through
/// `points` (as the loader builds it, closing segment included); the
/// control-point chords stand in only when the spline does not construct.
pub(super) fn near_spline(points: &[[f32; 3]], closed: bool, e: DVec3, reach: f64) -> bool {
    let pts: Vec<Vec3> = points.iter().map(|&p| vec3(p)).collect();
    if let Some(sp) = geom::build_spline(&pts, closed) {
        let d = f64::from(sp.closest_point(e.as_vec3(), None).distance);
        return d <= reach;
    }
    points.windows(2).any(|p| {
        let (a, b) = (
            DVec3::from_array(p[0].map(f64::from)),
            DVec3::from_array(p[1].map(f64::from)),
        );
        let ab = b - a;
        let t = if ab.length_squared() > 0.0 {
            ((e - a).dot(ab) / ab.length_squared()).clamp(0.0, 1.0)
        } else {
            0.0
        };
        (a + ab * t).distance(e) <= reach
    })
}

fn vec3(p: [f32; 3]) -> Vec3 {
    Vec3::from_array(p)
}

/// Lane widths: guide pairs `<base>.left` / `<base>.right` on one layer.
pub(super) fn lanes(w: &World<'_>, balls: &[Ball], sink: &mut Sink) {
    let splines = &w.table.splines;
    for (i, left) in splines.iter().enumerate() {
        if left.kind != SplineKind::Guide {
            continue;
        }
        let Some(base) = left.name.strip_suffix(".left") else {
            continue;
        };
        let Some(right) = splines.iter().find(|o| {
            o.kind == SplineKind::Guide
                && o.layer == left.layer
                && o.name.strip_suffix(".right") == Some(base)
        }) else {
            continue;
        };
        // Plan view: the width is horizontal (a raised rail does not widen
        // the lane).
        let pts = |s: &pin_assets::SplineSi| {
            s.points_m
                .iter()
                .map(|&p| Vec3::new(p[0], p[1], 0.0))
                .collect::<Vec<_>>()
        };
        let (Some(ls), Some(rs)) = (
            geom::build_spline(&pts(left), left.closed),
            geom::build_spline(&pts(right), right.closed),
        ) else {
            continue;
        };
        // (width, plan midpoint) per left-rail sample.
        let mut seed = None;
        let widths: Vec<(f64, DVec2)> = geom::sample_params(&ls, SAMPLE_STEP_M)
            .into_iter()
            .filter_map(|t| {
                let p = ls.point(t);
                let cp = rs.closest_point(p, seed);
                seed = Some(cp.t);
                let d = f64::from(cp.distance);
                d.is_finite()
                    .then(|| (d, ((p + cp.point) * 0.5).as_dvec3().truncate()))
            })
            .collect();
        for ball in balls {
            if !ball.allowed.layer(left.layer) {
                continue;
            }
            let narrowest = widths
                .iter()
                .filter(|(_, mid)| ball.allowed.near(left.layer, *mid, ball.r()))
                .map(|(d, _)| *d)
                .fold(f64::INFINITY, min_f64);
            if narrowest < ball.needed() {
                sink.error(Finding {
                    feature: Feature::Lane,
                    name: base,
                    ball: &ball.name,
                    file: TABLE,
                    path: format!("splines[{i}]"),
                    required_m: ball.needed(),
                    actual_m: narrowest,
                    message: format!(
                        "lane {base:?} (guides {:?} / {:?}, layer {}) is {} wide; ball {:?} ({}) needs {}",
                        left.name,
                        right.name,
                        left.layer,
                        mm(narrowest),
                        ball.name,
                        mm(ball.d),
                        mm(ball.needed())
                    ),
                });
            }
        }
    }
}

/// How far (m) a bat reaches from its pivot (upper bound).
fn bat_reach(shape: &FlipperShape) -> f64 {
    let v = match *shape {
        FlipperShape::StraightCapsule {
            length_mm,
            base_radius_mm,
            tip_radius_mm,
        } => length_mm + max_f32(base_radius_mm, tip_radius_mm),
        FlipperShape::CurvedBanana {
            length_mm,
            arc_radius_mm,
            tube_radius_mm,
            ..
        } => length_mm + min_f32(arc_radius_mm, length_mm) + tube_radius_mm,
    };
    let v = f64::from(v) * 1.0e-3;
    if v.is_finite() { max_f64(v, 0.0) } else { 0.0 }
}

/// Most coarse-grid points per axis of the flipper-gap search.
const GAP_GRID_SIDE: f64 = 300.0;

/// The narrowest gap between two bats at rest: `(gap, midpoint)`, from
/// minimising `d_a(x) + d_b(x)` over the mid-height plane of bat `a`.
fn bat_gap(
    a: &FlipperSet,
    b: &FlipperSet,
    normal: Vec3,
    reach: (f64, f64),
) -> Option<(f64, DVec3)> {
    let id_a = a.id_of(0)?;
    let id_b = b.id_of(0)?;
    let pa = a.pivot_m(id_a)?.as_dvec3();
    let pb = b.pivot_m(id_b)?.as_dvec3();
    let dir = a.bat_direction(id_a)?;
    let n = normal.as_dvec3().normalize_or_zero();
    let u = dir.as_dvec3();
    let v = n.cross(u);
    if !(n.is_finite() && v.length_squared() > 0.5) {
        return None;
    }
    let lift = n * (0.5 * f64::from(a.tuning().bat_height_m));
    let to = |q: DVec2| pa + lift + u * q.x + v * q.y;
    let f = |q: DVec2| -> f64 {
        let x = to(q).as_vec3();
        match (a.closest_point(0, 0.0, x), b.closest_point(0, 0.0, x)) {
            (Some(da), Some(db)) => f64::from(da.distance) + f64::from(db.distance),
            _ => f64::INFINITY,
        }
    };
    let rel = DVec2::new((pb - pa).dot(u), (pb - pa).dot(v));
    let (lo_a, lo_b) = (DVec2::splat(-reach.0), rel - DVec2::splat(reach.1));
    let lo = DVec2::new(min_f64(lo_a.x, lo_b.x), min_f64(lo_a.y, lo_b.y));
    let (hi_a, hi_b) = (DVec2::splat(reach.0), rel + DVec2::splat(reach.1));
    let hi = DVec2::new(max_f64(hi_a.x, hi_b.x), max_f64(hi_a.y, hi_b.y));
    let span = hi - lo;
    let step = max_f64(max_f64(span.x, span.y) / GAP_GRID_SIDE, 1.0e-3);
    let (nx, ny) = (
        ((hi.x - lo.x) / step).ceil() as usize,
        ((hi.y - lo.y) / step).ceil() as usize,
    );
    let mut best = (f64::INFINITY, DVec2::ZERO);
    for j in 0..=ny {
        for i in 0..=nx {
            let q = lo + DVec2::new(i as f64, j as f64) * step;
            let val = f(q);
            if val < best.0 {
                best = (val, q);
            }
        }
    }
    if !best.0.is_finite() {
        return None;
    }
    // Pattern search down to 1 µm.
    let mut h = step;
    while h > 1.0e-6 {
        let mut moved = false;
        for d in [
            DVec2::X,
            DVec2::NEG_X,
            DVec2::Y,
            DVec2::NEG_Y,
            DVec2::ONE,
            -DVec2::ONE,
            DVec2::new(1.0, -1.0),
            DVec2::new(-1.0, 1.0),
        ] {
            let q = best.1 + d * h;
            let val = f(q);
            if val < best.0 {
                best = (val, q);
                moved = true;
            }
        }
        if !moved {
            h *= 0.5;
        }
    }
    Some((best.0, to(best.1)))
}

/// Gaps between flippers on the same layer, both at rest.
pub(super) fn flippers(w: &World<'_>, balls: &[Ball], sink: &mut Sink) {
    let cfgs = &w.table.flippers;
    let name = |i: usize| -> String {
        w.table
            .manifest
            .flippers
            .get(i)
            .map_or_else(|| format!("flipper {}", cfgs[i].id.0), |d| d.id.clone())
    };
    let built: Vec<Option<FlipperSet>> = cfgs
        .iter()
        .map(|c| FlipperSet::new(core::slice::from_ref(c)).ok())
        .collect();
    for (i, c) in cfgs.iter().enumerate() {
        let partner = cfgs
            .iter()
            .enumerate()
            .any(|(j, o)| j != i && o.collision_layer == c.collision_layer);
        if built[i].is_none()
            && partner
            && let Err(e) = FlipperSet::new(core::slice::from_ref(c))
        {
            {
                let n = name(i);
                sink.warning(Finding {
                    feature: Feature::FlipperGap,
                    name: &n,
                    ball: "",
                    file: TABLE,
                    path: format!("flippers[{i}]"),
                    required_m: 0.0,
                    actual_m: 0.0,
                    message: format!(
                        "flipper {n:?}: gaps to other flippers not checked (the physics cannot build it: {e})"
                    ),
                });
            }
        }
    }
    let largest = balls.iter().map(Ball::needed).fold(0.0, max_f64);
    for i in 0..cfgs.len() {
        for j in i + 1..cfgs.len() {
            if cfgs[i].collision_layer != cfgs[j].collision_layer {
                continue;
            }
            let (Some(a), Some(b)) = (&built[i], &built[j]) else {
                continue;
            };
            let reach = (bat_reach(&cfgs[i].shape), bat_reach(&cfgs[j].shape));
            let pivots = DVec3::from_array(cfgs[i].base_position_mm.map(f64::from))
                .distance(DVec3::from_array(cfgs[j].base_position_mm.map(f64::from)))
                * 1.0e-3;
            // NaN-safe: also skips non-finite distances.
            if (pivots - reach.0 - reach.1).partial_cmp(&largest) != Some(core::cmp::Ordering::Less)
            {
                continue;
            }
            let normal = Vec3::from_array(cfgs[i].surface_normal);
            let Some((gap, mid)) = bat_gap(a, b, normal, reach) else {
                continue;
            };
            if gap.partial_cmp(&0.0) != Some(core::cmp::Ordering::Greater) {
                continue;
            }
            let layer = cfgs[i].collision_layer;
            let pair = format!("{} / {}", name(i), name(j));
            for ball in balls {
                if gap < ball.needed() && ball.allowed.near(layer, mid.truncate(), ball.r()) {
                    sink.error(Finding {
                        feature: Feature::FlipperGap,
                        name: &pair,
                        ball: &ball.name,
                        file: TABLE,
                        path: format!("flippers[{i}]"),
                        required_m: ball.needed(),
                        actual_m: gap,
                        message: format!(
                            "flippers {pair:?} (layer {layer}) leave a {} gap at rest; ball {:?} ({}) would wedge in it (needs {})",
                            mm(gap),
                            ball.name,
                            mm(ball.d),
                            mm(ball.needed())
                        ),
                    });
                }
            }
        }
    }
}

/// Wireform gauges: the contact angle of the ball on the rails.
pub(super) fn wireforms(w: &World<'_>, balls: &[Ball], sink: &mut Sink) {
    let lo_sin = libm::sin(f64::from(WIREFORM_MIN_CONTACT_DEG).to_radians());
    let hi_sin = libm::sin(f64::from(WIREFORM_MAX_CONTACT_DEG).to_radians());
    for (i, s) in w.table.splines.iter().enumerate() {
        if s.kind != SplineKind::Wireform {
            continue;
        }
        let Some(g) = s
            .gauge_m
            .map(f64::from)
            .filter(|g| g.is_finite() && *g > 0.0)
        else {
            continue;
        };
        let pts: Vec<Vec3> = s.points_m.iter().map(|&p| vec3(p)).collect();
        let samples: Vec<DVec2> = match geom::build_spline(&pts, s.closed) {
            Some(sp) => geom::sample_params(&sp, 5.0 * SAMPLE_STEP_M)
                .into_iter()
                .map(|t| sp.point(t).as_dvec3().truncate())
                .collect(),
            None => pts.iter().map(|p| p.as_dvec3().truncate()).collect(),
        };
        for ball in balls {
            if !ball.allowed.on_path(s.layer, &samples) {
                continue;
            }
            let (min_g, max_g) = (ball.d * lo_sin, ball.d * hi_sin);
            let sin = min_f64(g / ball.d, 1.0);
            let alpha = libm::asin(sin).to_degrees();
            let (required, what) = if g < min_g {
                (
                    min_g,
                    format!(
                        "is too narrow: the ball perches on the rails at {alpha:.1}° from vertical (at least {WIREFORM_MIN_CONTACT_DEG}° needs a gauge of at least {})",
                        mm(min_g)
                    ),
                )
            } else if g > max_g {
                let how = if g >= ball.d {
                    "drops through the rails".to_owned()
                } else {
                    format!("sits {alpha:.1}° deep between the rails")
                };
                (
                    max_g,
                    format!(
                        "is too wide: the ball {how} (at most {WIREFORM_MAX_CONTACT_DEG}° needs a gauge of at most {})",
                        mm(max_g)
                    ),
                )
            } else {
                continue;
            };
            sink.error(Finding {
                feature: Feature::Wireform,
                name: &s.name,
                ball: &ball.name,
                file: TABLE,
                path: format!("splines[{i}]"),
                required_m: required,
                actual_m: g,
                message: format!(
                    "wireform {:?} (layer {}, gauge {}) {what} for ball {:?} ({})",
                    s.name,
                    s.layer,
                    mm(g),
                    ball.name,
                    mm(ball.d)
                ),
            });
        }
    }
}

/// Scoop pockets and VUK exits.
pub(super) fn vuks(w: &World<'_>, balls: &[Ball], sink: &mut Sink) {
    let defaults = PhysicsDefaults::builtin().mechs.vuk;
    let guides = w.guide_walls();
    for (i, m) in w.table.manifest.mechs.iter().enumerate() {
        if m.kind != MechKind::Vuk {
            continue;
        }
        let Some(pos) = m.position else { continue };
        let pos = DVec3::from_array(pos.map(f64::from)) * 1.0e-3;
        if !pos.is_finite() {
            continue;
        }
        let p = m.params();
        let layer = p.layer.unwrap_or(0);
        let exit_layer = p.exit_layer.unwrap_or(defaults.exit_layer);
        let offset = p.exit_offset.map_or(
            DVec3::from_array(defaults.exit_offset.map(f64::from)),
            |o| DVec3::from_array(o.map(f64::from)) * 1.0e-3,
        );
        for ball in balls {
            if !ball.allowed.near(layer, pos.truncate(), ball.r()) {
                continue;
            }
            let r = ball.r();
            // Scoop pocket: walls (steeper than 45°) and anything above the
            // held ball's centre.
            let c = pos + DVec3::Z * r;
            let half = 0.5 * ball.needed();
            let free = w.clearance(&guides, layer, c, half + 1.0e-3, r, |t, q| {
                t.nz() < WALKABLE_NZ || q.z > c.z
            });
            if 2.0 * free < ball.needed() {
                sink.error(Finding {
                    feature: Feature::Scoop,
                    name: &m.id,
                    ball: &ball.name,
                    file: TABLE,
                    path: format!("mechs[{i}]"),
                    required_m: ball.needed(),
                    actual_m: 2.0 * free,
                    message: format!(
                        "scoop of vuk {:?} (layer {layer}) is {} across at the hold point; ball {:?} ({}) needs {}",
                        m.id,
                        mm(2.0 * free),
                        ball.name,
                        mm(ball.d),
                        mm(ball.needed())
                    ),
                });
            }
            // Exit: the ejected ball must not overlap its exit layer.
            let e = pos + offset;
            if e.is_finite() {
                let tol = f64::from(VUK_EXIT_TOLERANCE_MM) * 1.0e-3;
                let need = r - tol;
                let gap = w.clearance(&guides, exit_layer, e, r + 1.0e-3, r, |_, _| true);
                if gap < need {
                    sink.error(Finding {
                        feature: Feature::VukExit,
                        name: &m.id,
                        ball: &ball.name,
                        file: TABLE,
                        path: format!("mechs[{i}].exit_offset"),
                        required_m: need,
                        actual_m: gap,
                        message: format!(
                            "vuk {:?} ejects ball {:?} ({}) to a point {} from layer {exit_layer}'s geometry; it overlaps it by {} (at most {} allowed)",
                            m.id,
                            ball.name,
                            mm(ball.d),
                            mm(gap),
                            mm(r - gap),
                            mm(tol)
                        ),
                    });
                } else if !w.supported(exit_layer, e, r) {
                    // Not overlapping anything, but not in free space over
                    // a surface of its layer either (below the playfield,
                    // inside a solid, off the table).
                    sink.error(Finding {
                        feature: Feature::VukExit,
                        name: &m.id,
                        ball: &ball.name,
                        file: TABLE,
                        path: format!("mechs[{i}].exit_offset"),
                        required_m: need,
                        actual_m: gap,
                        message: format!(
                            "vuk {:?} ejects ball {:?} ({}) to a point with no surface of layer {exit_layer} below it (and no guide or wireform of that layer within {}): the ball would fall out of the table",
                            m.id,
                            ball.name,
                            mm(ball.d),
                            mm(EXIT_SPLINE_REACH_M)
                        ),
                    });
                }
            }
            // Where the ball lands, when that is known; else the layer.
            let exit_allowed = if e.is_finite() {
                ball.allowed.at(exit_layer, e.truncate())
            } else {
                ball.allowed.layer(exit_layer)
            };
            if !exit_allowed {
                sink.warning(Finding {
                    feature: Feature::Restriction,
                    name: &m.id,
                    ball: &ball.name,
                    file: TABLE,
                    path: format!("mechs[{i}].exit_layer"),
                    required_m: 0.0,
                    actual_m: 0.0,
                    message: format!(
                        "vuk {:?} can capture ball {:?} on layer {layer} and eject it onto layer {exit_layer} where its restriction does not allow it",
                        m.id, ball.name
                    ),
                });
            }
        }
    }
}

/// Layer transitions that lead a restricted ball off its layers.
pub(super) fn transitions(w: &World<'_>, balls: &[Ball], sink: &mut Sink) {
    for (i, t) in w.table.transitions.iter().enumerate() {
        let lo = DVec2::new(f64::from(t.zone_min_m[0]), f64::from(t.zone_min_m[1]));
        let hi = DVec2::new(f64::from(t.zone_max_m[0]), f64::from(t.zone_max_m[1]));
        for ball in balls.iter().filter(|b| b.allowed.restricted()) {
            if ball.allowed.in_box(t.from_layer, lo, hi) && !ball.allowed.layer(t.to_layer) {
                sink.warning(Finding {
                    feature: Feature::Restriction,
                    name: &t.name,
                    ball: &ball.name,
                    file: TABLE,
                    path: format!("layer_transitions[{i}]"),
                    required_m: 0.0,
                    actual_m: 0.0,
                    message: format!(
                        "layer transition {:?} ({} -> {}) is within ball {:?}'s restriction and leads to layer {}, which it does not allow",
                        t.name, t.from_layer, t.to_layer, ball.name, t.to_layer
                    ),
                });
            }
        }
    }
}

/// The layer-exit lint (`crate::layout::entry`, the generator's rule and
/// message) over the bundle's collider triangles (`world.tris`: playfield
/// and backbox colliders, node-transformed) and the table's layer
/// transitions: one [`Feature::LayerExit`] warning per transition leading
/// to a layer without an exit zone over unsupported area, about no
/// particular ball. Each layer's support list is built once.
pub(super) fn layer_exits(world: &World<'_>, sink: &mut Sink) {
    use crate::layout::entry::{Support, layer_exit_findings, powered_return};
    let transitions = &world.table.manifest.layer_transitions;
    let findings = layer_exit_findings(
        transitions,
        |layer| {
            world
                .tris
                .iter()
                .filter(|t| t.layer == layer)
                .filter_map(|t| Support::new(t.p.map(|q| q.to_array())))
                .collect()
        },
        |n, s| powered_return(&world.table.manifest, n, s),
    );
    for (i, message) in findings {
        sink.warning(Finding {
            feature: Feature::LayerExit,
            name: &transitions[i].id,
            ball: "",
            file: TABLE,
            path: format!("layer_transitions[{i}]"),
            required_m: 0.0,
            actual_m: 0.0,
            message,
        });
    }
}
