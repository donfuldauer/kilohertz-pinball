//! Parts kit III: wireform rails and their supports, plastic ramps,
//! printed plastics and decorations, GI bulbs, flasher domes, part-styled
//! insert lenses, the apron and the trough cover (SPEC §7.4, REQ-VIS-001,
//! REQ-VIS-004, REQ-VIS-006).
//!
//! Owner: #107 (KP-026). The node names are listed in the
//! [parts module docs](super). Every generator is pure and deterministic
//! (fixed iteration order, `libm` for transcendentals, `f64` arithmetic
//! rounded to `f32` once per vertex), works in metres in the playfield
//! frame with identity node transforms, and refuses a value that makes a
//! mesh impossible (non-finite, non-positive, over [`MAX_PART_SIZE_MM`],
//! a degenerate spline, over the [`MAX_PART_VERTICES`] budget) with a
//! [`PartsError::InvalidPart`] naming the part; it never panics.
//!
//! # What a ball can reach (REQ-VIS-006)
//!
//! Nothing new is drawn where a ball can go: a wireform support only
//! inside the plan footprint of a layer-0 post collider (it stands on the
//! post); a GI bulb or flasher dome whole only inside a post's footprint,
//! below the playfield, or off the playfield, else as a flush lens disc
//! [`LENS_LIFT_MM`] above the playfield; the apron and the trough cover
//! only in front of a playfield front edge that layer-0 walls close (see
//! [`KitScene`]).

mod check;
mod wire;

#[cfg(test)]
mod tests;

pub(crate) use check::check;
pub use wire::{
    FLAP_LENGTH_MM, FLOOR_DROP_MM, MAX_SUPPORTS, RampStyle, SUPPORT_RADIUS_MM, WireStyle,
    rail_params, wire_model, wireform_visual,
};

use super::mechs::shapes::{append, f32x3};
use super::mechs::{BoundCollider, MechGenError, MechNode};
use super::{BACKBOX_PREFIX, PartMesh, PartsError, VISUAL_PREFIX};
use crate::layout::GENERATED_PREFIX;
use crate::layout::geom;
use crate::layout::mesh::{self, Mesh};
use pin_core::builtin_profile;
use pin_core::fmath::{max_f64, min_f64};
use pin_core::schema::LayoutManifest;
use pin_core::schema::parts::{
    PartKind, PartLibrary, Placement, ResolvedPart, Shape, StyleFields, parse_layout_bind,
};
use pin_core::schema::table::{LampDef, LampKind, SplineKind, SwitchKind, TableManifest};

/// Owner prefix of a lamp's drawing (`lamp:<id>`).
pub const LAMP_PREFIX: &str = "lamp:";
/// Owner prefix of a declared plastic or decoration (`part:<id>`).
pub const PART_PREFIX: &str = "part:";
/// Owner of the apron node.
pub const APRON_OWNER: &str = "apron";
/// Owner of the trough cover node.
pub const TROUGH_COVER_OWNER: &str = "trough_cover";
/// Most vertices of one owner's kit-III nodes together.
pub const MAX_PART_VERTICES: usize = 3000;
/// Largest dimension a kit-III part may have, mm (0.5 m, as for mechs).
pub const MAX_PART_SIZE_MM: f32 = 500.0;
/// Depth of the apron in front of the playfield's front edge, mm.
pub const APRON_DEPTH_MM: f32 = 40.0;
/// Height of the apron's top above the playfield surface, mm.
pub const APRON_HEIGHT_MM: f32 = 25.0;
/// Gap between the playfield's front edge and the back faces of the apron
/// and the trough cover, mm (they never touch the playfield).
pub const APRON_GAP_MM: f32 = 1.0;
/// Depth of the trough cover in front of the playfield's front edge, mm.
pub const TROUGH_COVER_DEPTH_MM: f32 = 30.0;
/// Thickness of the trough cover lying on the apron, mm.
pub const TROUGH_COVER_THICKNESS_MM: f32 = 3.0;
/// Size of a part-styled insert lens whose style gives no `size`, mm.
pub const INSERT_SIZE_MM: f32 = 20.0;
/// Height above the playfield of the flush lens drawn for a GI bulb or
/// flasher dome a ball could reach, mm (below `FLUSH_MM`).
pub const LENS_LIFT_MM: f32 = 0.2;
/// Default GI bulb `diameter` × `height`, mm (the built-in style's).
pub const GI_BULB_MM: [f32; 2] = [10.0, 20.0];
/// Default flasher dome `diameter` × `height`, mm (the built-in style's).
pub const FLASHER_DOME_MM: [f32; 2] = [38.0, 30.0];
/// Default plate size `width` × `length` × `thickness` of a plastic or
/// decoration, mm (the built-in `plastic` style's).
pub const PLATE_MM: [f32; 3] = [50.0, 30.0, 3.0];
/// Standard ball diameter, m (when no declared profile resolves).
const STANDARD_BALL_M: f64 = 0.027;
/// Most sides of a round kit-III piece.
const MAX_ROUND_SIDES: usize = 64;
/// Most points of a plate outline the vertex budget allows (six vertices
/// per outline point).
pub const MAX_OUTLINE_POINTS: usize = MAX_PART_VERTICES / 6;
/// Slack of the plan containment and edge tests, m.
const EDGE_SLACK_M: f64 = 1.0e-6;
/// Smallest sides of a generated post (`mesh::circle_sides`): a post's
/// inscribed radius is at least `cos(π / 16)` of its vertex radius.
const POST_MIN_SIDES: f64 = 16.0;

/// A layer-0 post collider of the playfield (plan footprint and top), m.
#[derive(Clone, Debug, PartialEq)]
pub struct PostFootprint {
    /// Node name (`posts[i]`).
    pub name: String,
    /// Plan centre.
    pub centre: [f64; 2],
    /// Inscribed plan radius (the collider polygon's apothem, at least).
    pub radius: f64,
    /// Top height.
    pub top: f64,
}

/// What the kit-III generators know of the generated playfield's colliders
/// and the table's balls (m).
#[derive(Clone, Debug, PartialEq)]
pub struct KitScene {
    /// Plan bounds `[lo, hi]` of the `floor` collider, when there is one.
    pub floor: Option<[[f64; 2]; 2]>,
    /// The `posts[i]` colliders, in node order.
    pub posts: Vec<PostFootprint>,
    /// True when layer-0 `walls[i]` colliders standing on the playfield,
    /// at least one ball diameter tall, cover the floor's whole front edge
    /// (`y` = the floor's lowest `y`).
    pub front_closed: bool,
    /// Lowest `y` of any collider vertex (infinite when none).
    pub min_collider_y: f64,
    /// Radius of the largest declared ball (the standard ball's when none
    /// resolves).
    pub ball_radius_m: f64,
}

/// `posts` or `walls` index of a node named `posts[<n>]` / `walls[<n>]`.
fn layout_node(name: &str, section: &str) -> bool {
    name.strip_prefix(section)
        .and_then(|r| r.strip_prefix('['))
        .and_then(|r| r.strip_suffix(']'))
        .is_some_and(|d| !d.is_empty() && d.bytes().all(|b| b.is_ascii_digit()))
}

/// Every triangle of a collider (bad indices skipped), m.
fn collider_tris(c: &BoundCollider<'_>) -> Vec<[[f64; 3]; 3]> {
    c.indices
        .chunks_exact(3)
        .filter_map(|t| {
            let get = |i: u32| c.positions.get(i as usize).map(|p| p.map(f64::from));
            Some([get(t[0])?, get(t[1])?, get(t[2])?])
        })
        .collect()
}

/// The largest declared ball diameter of `table`, m (the standard ball's
/// when none resolves).
pub fn ball_diameter_of(table: &TableManifest) -> f64 {
    table
        .balls
        .profiles
        .iter()
        .filter_map(|n| builtin_profile(n))
        .map(|p| f64::from(p.diameter_m))
        .filter(|d| d.is_finite() && *d > 0.0)
        .fold(None, |a: Option<f64>, d| {
            Some(a.map_or(d, |a| max_f64(a, d)))
        })
        .or_else(|| builtin_profile("standard_steel").map(|p| f64::from(p.diameter_m)))
        .unwrap_or(STANDARD_BALL_M)
}

impl KitScene {
    /// Reads the playfield's colliders: the `floor`'s plan bounds, the
    /// `posts[i]` footprints, whether `walls[i]` close the front edge, the
    /// lowest collider `y`; and the table's largest ball.
    #[must_use]
    pub fn new(table: &TableManifest, bound: &[BoundCollider<'_>]) -> KitScene {
        let ball = ball_diameter_of(table);
        let mut floor: Option<[[f64; 2]; 2]> = None;
        let mut posts = Vec::new();
        let mut min_y = f64::INFINITY;
        for c in bound {
            for p in c.positions {
                if p[1].is_finite() {
                    min_y = min_f64(min_y, f64::from(p[1]));
                }
            }
            if c.name == "floor" {
                floor = plan_bounds(c.positions);
            } else if layout_node(c.name, "posts")
                && let Some(post) = post_footprint(c)
            {
                posts.push(post);
            }
        }
        let front_closed = floor.is_some_and(|f| {
            let walls: Vec<&BoundCollider<'_>> = bound
                .iter()
                .filter(|c| layout_node(c.name, "walls"))
                .collect();
            front_edge_closed(&walls, f, ball)
        });
        KitScene {
            floor,
            posts,
            front_closed,
            min_collider_y: min_y,
            ball_radius_m: 0.5 * ball,
        }
    }

    /// The post whose plan footprint contains the disc of `radius` (m)
    /// about `centre` with [`VISUAL_TOLERANCE_MM`](super::VISUAL_TOLERANCE_MM)
    /// to spare.
    #[must_use]
    pub fn post_under(&self, centre: [f64; 2], radius: f64) -> Option<&PostFootprint> {
        let tol = f64::from(super::VISUAL_TOLERANCE_MM) * 1.0e-3;
        self.posts.iter().find(|p| {
            let d = libm::hypot(centre[0] - p.centre[0], centre[1] - p.centre[1]);
            d + radius + tol <= p.radius
        })
    }

    /// True when the plan disc of `radius` (m) about `centre` lies wholly
    /// off the floor (no floor counts as off).
    #[must_use]
    pub fn off_floor(&self, centre: [f64; 2], radius: f64) -> bool {
        match self.floor {
            None => true,
            Some([lo, hi]) => {
                centre[0] + radius < lo[0]
                    || centre[0] - radius > hi[0]
                    || centre[1] + radius < lo[1]
                    || centre[1] - radius > hi[1]
            }
        }
    }
}

fn plan_bounds(points: &[[f32; 3]]) -> Option<[[f64; 2]; 2]> {
    let mut b: Option<[[f64; 2]; 2]> = None;
    for p in points {
        let q = [f64::from(p[0]), f64::from(p[1])];
        if !(q[0].is_finite() && q[1].is_finite()) {
            return None;
        }
        b = Some(match b {
            None => [q, q],
            Some([lo, hi]) => [
                [min_f64(lo[0], q[0]), min_f64(lo[1], q[1])],
                [max_f64(hi[0], q[0]), max_f64(hi[1], q[1])],
            ],
        });
    }
    b
}

fn post_footprint(c: &BoundCollider<'_>) -> Option<PostFootprint> {
    let [lo, hi] = plan_bounds(c.positions)?;
    let centre = [0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1])];
    let mut r = 0.0f64;
    let mut top = f64::NEG_INFINITY;
    for p in c.positions {
        r = max_f64(
            r,
            libm::hypot(f64::from(p[0]) - centre[0], f64::from(p[1]) - centre[1]),
        );
        top = max_f64(top, f64::from(p[2]));
    }
    let apothem = r * libm::cos(core::f64::consts::PI / POST_MIN_SIDES);
    (apothem.is_finite() && apothem > 0.0 && top.is_finite()).then(|| PostFootprint {
        name: c.name.to_owned(),
        centre,
        radius: apothem,
        top,
    })
}

/// Whether the wall colliders' plan segments on the floor's front edge
/// (standing on the playfield, at least `ball` tall) cover it end to end.
fn front_edge_closed(walls: &[&BoundCollider<'_>], floor: [[f64; 2]; 2], ball: f64) -> bool {
    let [lo, hi] = floor;
    let y0 = lo[1];
    let mut spans: Vec<[f64; 2]> = Vec::new();
    for w in walls {
        for t in collider_tris(w) {
            let edges = [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])];
            let plan = |e: &([f64; 3], [f64; 3])| libm::hypot(e.1[0] - e.0[0], e.1[1] - e.0[1]);
            let longest = edges
                .iter()
                .copied()
                .fold(edges[0], |a, e| if plan(&e) > plan(&a) { e } else { a });
            let (a, b) = longest;
            let zmin = min_f64(min_f64(t[0][2], t[1][2]), t[2][2]);
            let zmax = max_f64(max_f64(t[0][2], t[1][2]), t[2][2]);
            if (a[1] - y0).abs() <= EDGE_SLACK_M
                && (b[1] - y0).abs() <= EDGE_SLACK_M
                && zmin <= EDGE_SLACK_M
                && zmax + EDGE_SLACK_M >= ball
            {
                spans.push([min_f64(a[0], b[0]), max_f64(a[0], b[0])]);
            }
        }
    }
    spans.sort_by(|a, b| a[0].total_cmp(&b[0]).then(a[1].total_cmp(&b[1])));
    let mut reach = lo[0];
    for s in &spans {
        if s[0] > reach + EDGE_SLACK_M {
            break;
        }
        reach = max_f64(reach, s[1]);
    }
    reach + EDGE_SLACK_M >= hi[0]
}

/// A part error naming `id` and `field`.
pub(crate) fn invalid(id: &str, field: &str, message: impl Into<String>) -> PartsError {
    PartsError::InvalidPart {
        id: id.to_owned(),
        field: field.to_owned(),
        message: message.into(),
    }
}

/// `v` mm checked finite, positive and at most [`MAX_PART_SIZE_MM`]; in m.
pub(crate) fn size_m(id: &str, field: &str, v: f32) -> Result<f64, PartsError> {
    if v.is_finite() && v > 0.0 && v <= MAX_PART_SIZE_MM {
        Ok(f64::from(v) * 1.0e-3)
    } else {
        Err(invalid(
            id,
            field,
            format!("must be a number above 0 and at most {MAX_PART_SIZE_MM} mm, got {v}"),
        ))
    }
}

/// A finite mm position in m.
fn position_m(id: &str, p: [f32; 3]) -> Result<[f64; 3], PartsError> {
    if p.iter().all(|v| v.is_finite()) {
        Ok(p.map(|v| f64::from(v) * 1.0e-3))
    } else {
        Err(invalid(id, "position", format!("is not finite: {p:?}")))
    }
}

/// One kit-III node of `owner` (or its detail).
pub(crate) fn node(
    owner: &str,
    detail: Option<&str>,
    layer: u8,
    mesh: Mesh,
    material: &str,
) -> MechNode {
    MechNode {
        name: match detail {
            Some(d) => format!("{VISUAL_PREFIX}{owner}#{d}"),
            None => format!("{VISUAL_PREFIX}{owner}"),
        },
        owner: owner.to_owned(),
        layer,
        moving: false,
        mesh: PartMesh {
            positions: mesh.positions,
            normals: mesh.normals,
            indices: mesh.indices,
            material: material.to_owned(),
        },
    }
}

/// Fails when `nodes` together exceed [`MAX_PART_VERTICES`].
pub(crate) fn within_budget(id: &str, nodes: &[MechNode]) -> Result<(), PartsError> {
    let n: usize = nodes.iter().map(|n| n.mesh.positions.len()).sum();
    if n > MAX_PART_VERTICES {
        return Err(invalid(
            id,
            "geometry",
            format!("needs {n} vertices, more than the {MAX_PART_VERTICES} one part may have"),
        ));
    }
    Ok(())
}

/// The material id of `part` (its resolved material, else its style's),
/// else `default`.
fn material_of(part: Option<&ResolvedPart>, fields: &StyleFields, default: &str) -> String {
    part.and_then(|p| p.material.as_ref())
        .map(|m| m.def.id.clone())
        .or_else(|| fields.material.clone())
        .unwrap_or_else(|| default.to_owned())
}

/// Whether part `p` binds to `id` of table section `section` (`"<id>"` or
/// `"<section>:<id>"`).
fn binds_to(p: &ResolvedPart, section: &str, id: &str) -> bool {
    p.bind.as_deref().is_some_and(|b| {
        b == id
            || b.strip_prefix(section)
                .and_then(|r| r.strip_prefix(':'))
                .is_some_and(|r| r == id)
    })
}

// ------------------------------------------------------------------ shapes

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn dot3(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn unit32(v: [f64; 3]) -> [f32; 3] {
    let l = libm::sqrt(dot3(v, v));
    if l > 0.0 && l.is_finite() {
        f32x3([v[0] / l, v[1] / l, v[2] / l])
    } else {
        [0.0, 0.0, 1.0]
    }
}

/// Sides of a round kit-III piece of radius `r` (m).
fn round_sides(r: f64) -> usize {
    mesh::circle_sides(r).min(MAX_ROUND_SIDES)
}

/// A counter-clockwise circle of radius `r` about the origin (any unit).
fn circle(r: f64, n: usize) -> Vec<[f64; 2]> {
    (0..n)
        .map(|k| {
            let u = mesh::ring(k, n);
            [r * u[0], r * u[1]]
        })
        .collect()
}

/// A counter-clockwise stadium `w` across by `l` long (any unit), the
/// round ends on the longer axis.
fn capsule(w: f64, l: f64, n: usize) -> Vec<[f64; 2]> {
    let half = n.max(8) / 2;
    let (r, along_y) = if l >= w {
        (0.5 * w, true)
    } else {
        (0.5 * l, false)
    };
    let off = if along_y { 0.5 * l - r } else { 0.5 * w - r };
    let mut out = Vec::with_capacity(2 * (half + 1));
    for (end, start) in [(1.0f64, 0.0f64), (-1.0, core::f64::consts::PI)] {
        for k in 0..=half {
            // Each end: a half circle; the y-capsule's top end runs from
            // angle 0 to π, the x-capsule's right end from -π/2 to π/2.
            let base = if along_y {
                start
            } else {
                start - core::f64::consts::FRAC_PI_2
            };
            let a = base + core::f64::consts::PI * k as f64 / half as f64;
            let (c, s) = (libm::cos(a), libm::sin(a));
            if along_y {
                out.push([r * c, end * off + r * s]);
            } else {
                out.push([end * off + r * c, r * s]);
            }
        }
    }
    out
}

/// A counter-clockwise star of `points` points, outer radius `r`, inner
/// `r / 2`, the first point toward `+y` (any unit).
fn star(r: f64, points: u32) -> Vec<[f64; 2]> {
    let n = points as usize;
    (0..2 * n)
        .map(|k| {
            let a = core::f64::consts::FRAC_PI_2 + core::f64::consts::PI * k as f64 / n as f64;
            let rad = if k % 2 == 0 { r } else { 0.5 * r };
            [rad * libm::cos(a), rad * libm::sin(a)]
        })
        .collect()
}

/// A counter-clockwise arrow `w` wide and `l` long pointing `+y`, centred
/// on the origin: a shaft half as wide, the head the front 40 %.
fn arrow(w: f64, l: f64) -> Vec<[f64; 2]> {
    let neck = 0.1 * l;
    vec![
        [-0.25 * w, -0.5 * l],
        [0.25 * w, -0.5 * l],
        [0.25 * w, neck],
        [0.5 * w, neck],
        [0.0, 0.5 * l],
        [-0.5 * w, neck],
        [-0.25 * w, neck],
    ]
}

/// A counter-clockwise isosceles triangle `w` wide (base at `-l/2`) and
/// `l` long pointing `+y`.
fn triangle(w: f64, l: f64) -> Vec<[f64; 2]> {
    vec![[-0.5 * w, -0.5 * l], [0.5 * w, -0.5 * l], [0.0, 0.5 * l]]
}

fn rectangle(w: f64, l: f64) -> Vec<[f64; 2]> {
    vec![
        [-0.5 * w, -0.5 * l],
        [0.5 * w, -0.5 * l],
        [0.5 * w, 0.5 * l],
        [-0.5 * w, 0.5 * l],
    ]
}

/// A plate over the part-local `outline` (mm, counter-clockwise, simple)
/// from local `z` = 0 to `thickness` (mm), placed by `place` (part-local
/// mm to playfield mm): top, bottom and side faces, m.
fn plate_mesh(
    id: &str,
    outline: &[[f64; 2]],
    thickness: f64,
    place: &Placement,
) -> Result<Mesh, PartsError> {
    let tris = geom::triangulate(outline).ok_or_else(|| {
        invalid(
            id,
            "outline",
            "cannot be triangulated (not a simple polygon)",
        )
    })?;
    let rot = place.rotation_matrix();
    let turn = |v: [f64; 3]| [dot3(rot[0], v), dot3(rot[1], v), dot3(rot[2], v)];
    let at = |p: [f64; 2], z: f64| {
        let w = place.to_playfield([p[0], p[1], z]);
        f32x3([w[0] * 1.0e-3, w[1] * 1.0e-3, w[2] * 1.0e-3])
    };
    let mut m = Mesh::default();
    let up = unit32(turn([0.0, 0.0, 1.0]));
    let down = unit32(turn([0.0, 0.0, -1.0]));
    let base = m.positions.len() as u32;
    for p in outline {
        m.vertex(at(*p, thickness), up);
    }
    for t in &tris {
        m.indices.extend(t.iter().map(|&k| base + k as u32));
    }
    let base = m.positions.len() as u32;
    for p in outline {
        m.vertex(at(*p, 0.0), down);
    }
    for t in &tris {
        m.indices
            .extend_from_slice(&[base + t[0] as u32, base + t[2] as u32, base + t[1] as u32]);
    }
    let n = outline.len();
    for k in 0..n {
        let (a, b) = (outline[k], outline[(k + 1) % n]);
        m.quad(at(a, 0.0), at(b, 0.0), at(b, thickness), at(a, thickness));
    }
    Ok(m)
}

/// A solid of revolution about the local `z` axis through the profile
/// `(radius, z)` (mm, bottom to top) with outward profile normals
/// `(radial, z)`, closed by a bottom disc; placed by `place`, m.
fn lathe(profile: &[([f64; 2], [f64; 2])], sides: usize, place: &Placement) -> Mesh {
    let rot = place.rotation_matrix();
    let turn = |v: [f64; 3]| [dot3(rot[0], v), dot3(rot[1], v), dot3(rot[2], v)];
    let at = |p: [f64; 3]| {
        let w = place.to_playfield(p);
        f32x3([w[0] * 1.0e-3, w[1] * 1.0e-3, w[2] * 1.0e-3])
    };
    let mut m = Mesh::default();
    for &([r, z], [nr, nz]) in profile {
        for k in 0..sides {
            let u = mesh::ring(k, sides);
            m.vertex(
                at([r * u[0], r * u[1], z]),
                unit32(turn([nr * u[0], nr * u[1], nz])),
            );
        }
    }
    let s = sides as u32;
    for i in 0..profile.len().saturating_sub(1) as u32 {
        for k in 0..s {
            let j = (k + 1) % s;
            let (a, b, c, d) = (i * s + k, i * s + j, (i + 1) * s + j, (i + 1) * s + k);
            m.indices.extend_from_slice(&[a, b, c, a, c, d]);
        }
    }
    if let Some(&([r, z], _)) = profile.first() {
        let down = unit32(turn([0.0, 0.0, -1.0]));
        let centre = m.vertex(at([0.0, 0.0, z]), down);
        let base = m.positions.len() as u32;
        for k in 0..sides {
            let u = mesh::ring(k, sides);
            m.vertex(at([r * u[0], r * u[1], z]), down);
        }
        for k in 0..s {
            m.indices
                .extend_from_slice(&[centre, base + (k + 1) % s, base + k]);
        }
    }
    m
}

/// Steps of a dome's quarter profile.
const DOME_STEPS: usize = 8;

/// The profile of a bulb (`cylinder` true: a cylinder topped by a dome of
/// at most its radius) or a dome (a half spheroid), `d` across and `h`
/// tall (mm), from local `z` = 0.
fn bulb_profile(d: f64, h: f64, cylinder: bool) -> Vec<([f64; 2], [f64; 2])> {
    let r = 0.5 * d;
    let cap = if cylinder { min_f64(r, h) } else { h };
    let shaft = h - cap;
    let mut out = vec![([r, 0.0], [1.0, 0.0])];
    if shaft > 0.0 {
        out.push(([r, shaft], [1.0, 0.0]));
    }
    for k in 1..=DOME_STEPS {
        let a = core::f64::consts::FRAC_PI_2 * k as f64 / DOME_STEPS as f64;
        let (c, s) = (libm::cos(a), libm::sin(a));
        out.push(([r * c, shaft + cap * s], [c / r, s / cap]));
    }
    out
}

// ------------------------------------------------------------------ lamps

/// The part bound to lamp `id` of the kind its `kind` takes.
fn lamp_part<'a>(parts: &'a [ResolvedPart], def: &LampDef) -> Option<&'a ResolvedPart> {
    let kind = lamp_part_kind(def.kind);
    parts
        .iter()
        .find(|p| p.kind == kind && binds_to(p, "lamps", &def.id))
}

fn lamp_part_kind(kind: LampKind) -> PartKind {
    match kind {
        LampKind::Gi => PartKind::GiBulb,
        LampKind::Flasher => PartKind::FlasherDome,
        LampKind::Insert => PartKind::Insert,
    }
}

/// The drawing of a `[[lamps]]` entry ([`LAMP_PREFIX`]` + id`, layer 0):
/// a GI bulb or a flasher dome of the bound `gi_bulb` / `flasher_dome`
/// part (else `style`, the kind's default style) standing on the lamp's
/// `position`, or, where a ball could reach it, a flush lens disc of its
/// diameter [`LENS_LIFT_MM`] above the playfield; for an insert lamp the
/// bound `insert` part's lens `lift` above its position (none without a
/// bound part). `None` for a lamp without a `position`.
///
/// # Errors
/// [`PartsError::InvalidPart`] naming `lamp:<id>` for a non-finite
/// position or a size the drawing cannot take.
pub fn lamp_visual(
    def: &LampDef,
    part: Option<&ResolvedPart>,
    style: &StyleFields,
    scene: &KitScene,
) -> Result<Option<MechNode>, PartsError> {
    let Some(pos) = def.position else {
        return Ok(None);
    };
    let owner = format!("{LAMP_PREFIX}{}", def.id);
    let p = position_m(&owner, pos)?;
    let fields = part.map_or(style, |p| &p.fields);
    let rz = part.map_or(0.0, |p| p.placement.rotation_deg[2]);
    if !rz.is_finite() {
        return Err(invalid(&owner, "rotation_deg", "is not finite"));
    }
    let place = Placement {
        position: pos,
        rotation_deg: [0.0, 0.0, rz],
    };
    match def.kind {
        LampKind::Insert => {
            let Some(part) = part else {
                return Ok(None);
            };
            let size = size_m(&owner, "size", fields.size.unwrap_or(INSERT_SIZE_MM))? * 1.0e3;
            let lift = fields.lift.unwrap_or(0.1);
            if !(lift.is_finite() && (0.0..=1000.0).contains(&lift)) {
                return Err(invalid(
                    &owner,
                    "lift",
                    format!("must be a number from 0 to 1000 mm, got {lift}"),
                ));
            }
            let n = round_sides(0.5 * size * 1.0e-3);
            let outline = match fields.shape.unwrap_or(Shape::Round) {
                Shape::Rectangle => rectangle(size, size),
                Shape::Triangle => {
                    let h = libm::sqrt(0.75) * size;
                    vec![
                        [-0.5 * size, -h / 3.0],
                        [0.5 * size, -h / 3.0],
                        [0.0, 2.0 * h / 3.0],
                    ]
                }
                Shape::Arrow => arrow(0.6 * size, size),
                Shape::Capsule => capsule(size, 0.5 * size, n),
                _ => circle(0.5 * size, n),
            };
            let tris = geom::triangulate(&outline)
                .ok_or_else(|| invalid(&owner, "shape", "cannot be triangulated"))?;
            let mut m = Mesh::default();
            let z = f64::from(lift);
            for q in &outline {
                let w = place.to_playfield([q[0], q[1], z]);
                m.vertex(
                    f32x3([w[0] * 1.0e-3, w[1] * 1.0e-3, w[2] * 1.0e-3]),
                    [0.0, 0.0, 1.0],
                );
            }
            for t in &tris {
                m.indices.extend(t.iter().map(|&k| k as u32));
            }
            let mat = material_of(Some(part), fields, "insert_lens");
            Ok(Some(node(&owner, None, 0, m, &mat)))
        }
        LampKind::Gi | LampKind::Flasher => {
            let (dflt, cylinder) = if def.kind == LampKind::Gi {
                (GI_BULB_MM, true)
            } else {
                (FLASHER_DOME_MM, false)
            };
            let d = size_m(&owner, "diameter", fields.diameter.unwrap_or(dflt[0]))?;
            let h = size_m(&owner, "height", fields.height.unwrap_or(dflt[1]))?;
            let mat = material_of(part, fields, "lamp_lens");
            let r = 0.5 * d;
            let plan = [p[0], p[1]];
            let whole =
                scene.post_under(plan, r).is_some() || scene.off_floor(plan, r) || p[2] + h <= 0.0;
            let sides = round_sides(r);
            let m = if whole {
                lathe(&bulb_profile(d * 1.0e3, h * 1.0e3, cylinder), sides, &place)
            } else {
                // A ball could pass here: only a flush lens (REQ-VIS-006).
                let z = f64::from(LENS_LIFT_MM) * 1.0e-3;
                let mut m = Mesh::default();
                let c = m.vertex(f32x3([p[0], p[1], z]), [0.0, 0.0, 1.0]);
                for k in 0..sides {
                    let u = mesh::ring(k, sides);
                    m.vertex(
                        f32x3([p[0] + r * u[0], p[1] + r * u[1], z]),
                        [0.0, 0.0, 1.0],
                    );
                }
                let s = sides as u32;
                for k in 0..s {
                    m.indices.extend_from_slice(&[c, 1 + k, 1 + (k + 1) % s]);
                }
                m
            };
            Ok(Some(node(&owner, None, 0, m, &mat)))
        }
    }
}

// ------------------------------------------------------------------ plastics

/// The drawing of a declared `plastic` or `decoration` part
/// ([`PART_PREFIX`]` + id`, layer 0): a plate of its `shape` whose bottom
/// face lies at part-local `z` = 0 and top at `thickness`, placed by its
/// `position` and `rotation_deg` (SPEC A.5: `position + Rz·Ry·Rx·p`), so
/// an unrotated plastic's bottom is exactly at its declared `z`. Shapes
/// (part-local, centred on the origin, mm): `rectangle` and `capsule`
/// `width` × `length`; `round` `diameter` (a plastic's `width`);
/// `triangle` and `arrow` `width` × `length` pointing `+y`; `polygon` the
/// `outline`; `star` `star_points` points of outer diameter `size` (or
/// `diameter`, `width`); `dome` a half spheroid `diameter` across and
/// `height` tall. Unset sizes take [`PLATE_MM`].
///
/// # Errors
/// [`PartsError::InvalidPart`] naming the part id and the field: a size
/// out of range, a polygon outline that is too short, too long, not
/// finite or not simple, a non-finite placement.
pub fn plastic_visual(part: &ResolvedPart) -> Result<MechNode, PartsError> {
    let id = part.name.as_str();
    let f = &part.fields;
    let pl = &part.placement;
    if !pl
        .position
        .iter()
        .chain(&pl.rotation_deg)
        .all(|v| v.is_finite())
    {
        return Err(invalid(id, "position", "placement is not finite"));
    }
    let mm = |field: &str, v: Option<f32>, dflt: f32| -> Result<f64, PartsError> {
        Ok(size_m(id, field, v.unwrap_or(dflt))? * 1.0e3)
    };
    let width = mm("width", f.width.or(f.size).or(f.diameter), PLATE_MM[0])?;
    let length = mm("length", f.length.or(f.size).or(f.diameter), PLATE_MM[1])?;
    let thickness = mm("thickness", f.thickness, PLATE_MM[2])?;
    let shape = f.shape.unwrap_or(Shape::Rectangle);
    let material = material_of(Some(part), f, "plastic_translucent");
    let owner = format!("{PART_PREFIX}{id}");
    let mesh = match shape {
        Shape::Dome => {
            let d = mm("diameter", f.diameter.or(f.size).or(f.width), PLATE_MM[0])?;
            let h = mm("height", f.height, (0.5 * d) as f32)?;
            lathe(&bulb_profile(d, h, false), round_sides(0.5e-3 * d), pl)
        }
        _ => {
            let outline = match shape {
                Shape::Polygon => {
                    let o = f.outline.as_deref().unwrap_or_default();
                    polygon_outline(id, o)?
                }
                Shape::Round => {
                    let d = mm("diameter", f.diameter.or(f.size).or(f.width), PLATE_MM[0])?;
                    circle(0.5 * d, round_sides(0.5e-3 * d))
                }
                Shape::Capsule => capsule(width, length, round_sides(0.5e-3 * width)),
                Shape::Star => {
                    let d = mm("size", f.size.or(f.diameter).or(f.width), PLATE_MM[0])?;
                    let n = f.star_points.unwrap_or(5);
                    if !(3..=24).contains(&n) {
                        return Err(invalid(
                            id,
                            "star_points",
                            format!("must be 3 to 24, got {n}"),
                        ));
                    }
                    star(0.5 * d, n)
                }
                Shape::Triangle => triangle(width, length),
                Shape::Arrow => arrow(width, length),
                _ => rectangle(width, length),
            };
            plate_mesh(id, &outline, thickness, pl)?
        }
    };
    let n = node(&owner, None, 0, mesh, &material);
    within_budget(id, core::slice::from_ref(&n))?;
    Ok(n)
}

/// A checked counter-clockwise copy of a part-local polygon outline (mm).
fn polygon_outline(id: &str, o: &[[f32; 2]]) -> Result<Vec<[f64; 2]>, PartsError> {
    if o.len() < 3 || o.len() > MAX_OUTLINE_POINTS {
        return Err(invalid(
            id,
            "outline",
            format!(
                "needs 3 to {MAX_OUTLINE_POINTS} points (the vertex budget), got {}",
                o.len()
            ),
        ));
    }
    if let Some(k) = o
        .iter()
        .position(|p| !p.iter().all(|v| v.is_finite() && v.abs() <= 5000.0))
    {
        return Err(invalid(
            id,
            "outline",
            format!("point {k} is not finite or beyond ±5000 mm"),
        ));
    }
    let mut pts: Vec<[f64; 2]> = o
        .iter()
        .map(|p| [f64::from(p[0]), f64::from(p[1])])
        .collect();
    let area = geom::signed_area2(&pts);
    if area == 0.0 || !area.is_finite() {
        return Err(invalid(id, "outline", "encloses no area"));
    }
    if area < 0.0 {
        pts.reverse();
    }
    if geom::self_intersection(&pts).is_some() {
        return Err(invalid(id, "outline", "crosses itself"));
    }
    Ok(pts)
}

// ------------------------------------------------------------------ apron

/// A closed axis-aligned box from `lo` to `hi` (m), six quads facing out.
fn aabb(lo: [f64; 3], hi: [f64; 3]) -> Mesh {
    let mut m = Mesh::default();
    let c = |x: usize, y: usize, z: usize| {
        f32x3([
            if x == 0 { lo[0] } else { hi[0] },
            if y == 0 { lo[1] } else { hi[1] },
            if z == 0 { lo[2] } else { hi[2] },
        ])
    };
    // Bottom, top, -x, +x, -y, +y: counter-clockwise seen from outside.
    m.quad(c(0, 0, 0), c(0, 1, 0), c(1, 1, 0), c(1, 0, 0));
    m.quad(c(0, 0, 1), c(1, 0, 1), c(1, 1, 1), c(0, 1, 1));
    m.quad(c(0, 0, 0), c(0, 0, 1), c(0, 1, 1), c(0, 1, 0));
    m.quad(c(1, 0, 0), c(1, 1, 0), c(1, 1, 1), c(1, 0, 1));
    m.quad(c(0, 0, 0), c(1, 0, 0), c(1, 0, 1), c(0, 0, 1));
    m.quad(c(0, 1, 0), c(0, 1, 1), c(1, 1, 1), c(1, 1, 0));
    m
}

/// The apron and the trough cover (layer 0, material `plastic_black` and
/// `brushed_steel`), drawn only where no ball can be: in front of the
/// floor's front edge (`y` below the floor's lowest `y`), when layer-0
/// walls at least one ball diameter tall close that edge end to end and
/// no collider reaches in front of it ([`KitScene`]). The apron spans the
/// floor's width, [`APRON_DEPTH_MM`] deep, from the playfield surface to
/// [`APRON_HEIGHT_MM`]; the trough cover lies on it, [`TROUGH_COVER_DEPTH_MM`]
/// deep and [`TROUGH_COVER_THICKNESS_MM`] thick, across the drain: the
/// `x` span of the layer-0 `trough` switches with a `position` (each
/// widened by its `radius`, else a ball radius), clipped to the floor.
/// Empty otherwise (no error).
#[must_use]
pub fn apron_visuals(table: &TableManifest, scene: &KitScene) -> Vec<MechNode> {
    let Some([lo, hi]) = scene.floor else {
        return Vec::new();
    };
    let y0 = lo[1];
    if !scene.front_closed || scene.min_collider_y + EDGE_SLACK_M < y0 {
        return Vec::new();
    }
    let h = f64::from(APRON_HEIGHT_MM) * 1.0e-3;
    let depth = f64::from(APRON_DEPTH_MM) * 1.0e-3;
    let back = y0 - f64::from(APRON_GAP_MM) * 1.0e-3;
    let mut out = vec![node(
        APRON_OWNER,
        None,
        0,
        aabb([lo[0], back - depth, 0.0], [hi[0], back, h]),
        "plastic_black",
    )];
    let mut span: Option<[f64; 2]> = None;
    for s in &table.switches {
        let Some(p) = s.position else {
            continue;
        };
        if s.kind != SwitchKind::Trough || s.layer != 0 || s.id.starts_with(BACKBOX_PREFIX) {
            continue;
        }
        let r = s
            .radius
            .filter(|r| r.is_finite() && *r > 0.0)
            .map_or(scene.ball_radius_m, |r| f64::from(r) * 1.0e-3);
        let x = f64::from(p[0]) * 1.0e-3;
        if !x.is_finite() {
            continue;
        }
        let (a, b) = (x - r, x + r);
        span = Some(span.map_or([a, b], |s| [min_f64(s[0], a), max_f64(s[1], b)]));
    }
    if let Some([a, b]) = span {
        let (a, b) = (max_f64(a, lo[0]), min_f64(b, hi[0]));
        if a < b {
            let t = f64::from(TROUGH_COVER_THICKNESS_MM) * 1.0e-3;
            let d = f64::from(TROUGH_COVER_DEPTH_MM) * 1.0e-3;
            out.push(node(
                TROUGH_COVER_OWNER,
                None,
                0,
                aabb([a, back - d, h], [b, back, h + t]),
                "brushed_steel",
            ));
        }
    }
    out
}

// ------------------------------------------------------------------ table

/// The kit-III parts bound to wireform spline `id`: its `wireform` part
/// and its `plastic_ramp` part (bound to the spline, or, with `layout`,
/// to the `ramps[i]` whose spline it is).
pub(crate) fn spline_parts<'a>(
    table: &TableManifest,
    layout: Option<&LayoutManifest>,
    parts: &'a [ResolvedPart],
    id: &str,
) -> (Option<&'a ResolvedPart>, Option<&'a ResolvedPart>) {
    let direct = |kind: PartKind| {
        parts
            .iter()
            .find(|p| p.kind == kind && binds_to(p, "splines", id))
    };
    let via_ramp = |kind: PartKind| {
        let layout = layout?;
        let n = layout.ramps.iter().position(|r| r.spline == id)?;
        let bound = table.parts.iter().any(|p| {
            p.kind == kind
                && p.bind
                    .as_deref()
                    .and_then(parse_layout_bind)
                    .is_some_and(|b| b == ("ramps", n))
        });
        let name = format!("ramps[{n}]");
        bound
            .then(|| parts.iter().find(|p| p.kind == kind && p.name == name))
            .flatten()
    };
    let wire = direct(PartKind::Wireform).or_else(|| via_ramp(PartKind::Wireform));
    let ramp = direct(PartKind::PlasticRamp).or_else(|| via_ramp(PartKind::PlasticRamp));
    (wire, ramp)
}

/// Every kit-III node of `table`, in the contract order: wireform splines
/// (`[[splines]]` order, ids starting `tablegen:` skipped), lamps
/// (`[[lamps]]` order, the backbox's skipped), declared plastics and
/// decorations (`[[parts]]` order, bound parts and the backbox's
/// skipped), then the apron and the trough cover ([`apron_visuals`]).
/// `parts` are the table's resolved parts (`TableManifest::all_parts`),
/// `bound` the playfield's collider nodes. `layout`, when given, lets a
/// part bound to a layout `ramps[i]` style its spline (the layout
/// generator's hook passes none: see DECISIONS.md "#107 — Parts bound to
/// `ramps[i]`").
///
/// # Errors
/// The first [`MechGenError`], naming `splines[i]`, `lamps[i]` or
/// `parts[i]`.
pub fn table_kit3_visuals(
    table: &TableManifest,
    layout: Option<&LayoutManifest>,
    parts: &[ResolvedPart],
    bound: &[BoundCollider<'_>],
) -> Result<Vec<MechNode>, MechGenError> {
    let scene = KitScene::new(table, bound);
    let mut out = Vec::new();
    for (i, s) in table.splines.iter().enumerate() {
        if s.kind != SplineKind::Wireform || s.id.starts_with(GENERATED_PREFIX) {
            continue;
        }
        let (wire, ramp) = spline_parts(table, layout, parts, &s.id);
        let nodes = wireform_visual(s, wire, ramp, &scene).map_err(|error| MechGenError {
            element: format!("splines[{i}]"),
            error,
        })?;
        out.extend(nodes);
    }
    let lib = table
        .part_library()
        .or_else(|_| PartLibrary::builtin())
        .ok();
    let style = |kind: PartKind| {
        lib.as_ref()
            .and_then(|l| l.resolve_style(kind.name()).ok())
            .map(|s| s.fields)
            .unwrap_or_default()
    };
    for (i, def) in table.lamps.iter().enumerate() {
        if def.id.starts_with(BACKBOX_PREFIX) || def.id.starts_with(GENERATED_PREFIX) {
            continue;
        }
        let part = lamp_part(parts, def);
        let st = style(lamp_part_kind(def.kind));
        let n = lamp_visual(def, part, &st, &scene).map_err(|error| MechGenError {
            element: format!("lamps[{i}]"),
            error,
        })?;
        out.extend(n);
    }
    for (i, p) in table.parts.iter().enumerate() {
        if !matches!(p.kind, PartKind::Plastic | PartKind::Decoration)
            || p.bind.is_some()
            || p.id.starts_with(BACKBOX_PREFIX)
        {
            continue;
        }
        let Some(r) = parts.iter().find(|r| r.name == p.id && r.kind == p.kind) else {
            continue;
        };
        let n = plastic_visual(r).map_err(|error| MechGenError {
            element: format!("parts[{i}]"),
            error,
        })?;
        out.push(n);
    }
    out.extend(apron_visuals(table, &scene));
    Ok(out)
}

/// Appends `src` to `dst` (re-export of the mech kit's helper for the
/// wire module).
pub(crate) fn append_mesh(dst: &mut Mesh, src: Mesh) {
    append(dst, src);
}

/// Outward-facing check of a quad strip's winding (see `wire.rs`).
pub(crate) fn faces(a: [f64; 3], b: [f64; 3], c: [f64; 3], n: [f64; 3]) -> bool {
    dot3(cross3(sub3(b, a), sub3(c, a)), n) >= 0.0
}
