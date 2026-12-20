//! Static collision world: convex primitives in a `parry3d` BVH, with an
//! 8-bit layer mask and an enable flag per collider.
//!
//! The BVH (broad phase) is `parry3d::partitioning::Bvh` over one leaf per
//! primitive: a cuboid, a cylinder, or a single triangle of a mesh. The narrow
//! phase is the exact convex sphere cast / signed distance of
//! [`super::shapes`], which is allocation-free and deterministic.

use std::collections::BTreeMap;

use crate::quat_ops;
use arrayvec::ArrayVec;
use glam::{Quat, Vec3};
use parry3d::bounding_volume::Aabb;
use parry3d::partitioning::{Bvh, BvhBuildStrategy};
use pin_core::fmath::{max_f32, min_f32};

use super::shapes::{FEATURE_EDGE, FEATURE_VERTEX, Primitive, normals_parallel};

/// Margin added to every BVH leaf so that touching queries are never missed
/// through rounding (metres).
const LEAF_MARGIN: f32 = 1.0e-5;

/// Maximum number of contacts returned by [`StaticWorld::sphere_contacts`].
pub const MAX_SPHERE_CONTACTS: usize = 16;

/// Shape of a static collider (world space, metres).
#[derive(Debug, Clone, PartialEq)]
pub enum StaticShape {
    /// Oriented box.
    Cuboid {
        /// Centre.
        center: Vec3,
        /// Half extents along the local axes.
        half_extents: Vec3,
        /// Local-to-world rotation.
        rotation: Quat,
    },
    /// Solid cylinder (posts, pegs).
    Cylinder {
        /// Centre of the bottom cap.
        base: Vec3,
        /// Vector from the bottom-cap centre to the top-cap centre: its
        /// direction is the cylinder axis and its length the height (a unit
        /// vector gives a 1 m tall cylinder).
        axis: Vec3,
        /// Radius.
        radius: f32,
    },
    /// Two-sided triangle mesh (toys, ramps, playfield cut-outs).
    TriMesh {
        /// Vertex positions.
        vertices: Vec<Vec3>,
        /// Vertex indices of each triangle.
        indices: Vec<[u32; 3]>,
    },
}

/// Identifies a collider of a [`StaticWorld`], in insertion order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ColliderHandle(u32);

impl ColliderHandle {
    /// Insertion index of the collider.
    #[must_use]
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Result of [`StaticWorld::cast_sphere`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SphereHit {
    /// Time of impact in `[0, max_time]` (seconds).
    pub time: f32,
    /// Contact point on the collider surface.
    pub point: Vec3,
    /// Unit normal pointing from the surface toward the sphere centre.
    pub normal: Vec3,
    /// The collider that was hit.
    pub collider: ColliderHandle,
}

/// One overlap reported by [`StaticWorld::sphere_contacts`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SphereContact {
    /// Closest point on the collider surface.
    pub point: Vec3,
    /// Unit normal pointing from the surface toward the sphere centre.
    pub normal: Vec3,
    /// Penetration depth (`radius` minus signed distance), `>= 0`.
    pub depth: f32,
    /// The overlapping collider.
    pub collider: ColliderHandle,
}

/// Collects colliders for a [`StaticWorld`].
#[derive(Debug, Clone, Default)]
pub struct StaticWorldBuilder {
    shapes: Vec<(StaticShape, u8, bool)>,
}

impl StaticWorldBuilder {
    /// An empty builder.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Adds a collider on the layers in the `layers` mask
    /// ([`super::layers`]). Disabled colliders can be enabled later with
    /// [`StaticWorld::set_enabled`].
    ///
    /// Geometry that cannot collide (non-finite coordinates, zero-height
    /// cylinders, zero-area triangles, out-of-range indices) is skipped when
    /// the world is built; the handle stays valid.
    pub fn add_collider(
        &mut self,
        shape: StaticShape,
        layers: u8,
        enabled: bool,
    ) -> ColliderHandle {
        let handle = ColliderHandle(self.shapes.len() as u32);
        self.shapes.push((shape, layers, enabled));
        handle
    }

    /// Builds the BVH.
    #[must_use]
    pub fn build(self) -> StaticWorld {
        let mut prims: Vec<(Primitive, u32)> = Vec::new();
        let mut fans: Vec<(u32, VertexFans)> = Vec::new();
        let mut layers = Vec::with_capacity(self.shapes.len());
        let mut enabled = Vec::with_capacity(self.shapes.len());
        for (index, (shape, layer_mask, on)) in self.shapes.into_iter().enumerate() {
            let collider = index as u32;
            layers.push(layer_mask);
            enabled.push(on);
            match shape {
                StaticShape::Cuboid {
                    center,
                    half_extents,
                    rotation,
                } => {
                    let len2 = quat_ops::length_squared(rotation);
                    let finite = center.is_finite() && half_extents.is_finite();
                    if finite && len2.is_finite() && len2 > 0.0 {
                        prims.push((
                            Primitive::Cuboid {
                                center,
                                half_extents: half_extents.abs(),
                                rotation: quat_ops::normalize(rotation),
                            },
                            collider,
                        ));
                    }
                }
                StaticShape::Cylinder { base, axis, radius } => {
                    let height = axis.length();
                    if base.is_finite() && height.is_finite() && height > 0.0 && radius.is_finite()
                    {
                        prims.push((
                            Primitive::Cylinder {
                                base,
                                axis: axis / height,
                                height,
                                radius: radius.abs(),
                            },
                            collider,
                        ));
                    }
                }
                StaticShape::TriMesh { vertices, indices } => {
                    mesh_primitives(&vertices, &indices, collider, &mut prims, &mut fans);
                }
            }
        }

        let aabbs: Vec<Aabb> = prims
            .iter()
            .map(|(prim, _)| {
                let (min, max) = prim.aabb();
                Aabb::new(
                    min - Vec3::splat(LEAF_MARGIN),
                    max + Vec3::splat(LEAF_MARGIN),
                )
            })
            .collect();
        let bvh = if aabbs.is_empty() {
            Bvh::new()
        } else {
            Bvh::from_leaves(BvhBuildStrategy::Binned, &aabbs)
        };
        StaticWorld {
            bvh,
            prims,
            fans,
            layers,
            enabled,
        }
    }
}

/// Bit pattern of a position, with -0.0 folded onto +0.0, for welding.
fn weld_key(v: Vec3) -> [u32; 3] {
    [
        (v.x + 0.0).to_bits(),
        (v.y + 0.0).to_bits(),
        (v.z + 0.0).to_bits(),
    ]
}

/// Per corner of a triangle: the directions (unit, in the plane) of the two
/// boundary edges of the flat fan of coplanar triangles around that vertex,
/// or zero when the triangle's own edges there are both boundary edges (no
/// restriction beyond the triangle's own vertex region).
type VertexFans = [[Vec3; 2]; 3];

/// Converts a mesh into triangle primitives and flags the edges and vertices
/// that are interior to a flat region (both adjacent triangles coplanar), so
/// that a sphere rolling across a tessellated flat never collides with them.
///
/// A boundary vertex shared by several coplanar triangles (a flat fan) is
/// only a real contact feature where the query point projects outside the
/// whole fan, beyond both of its boundary edges: elsewhere a coplanar face or
/// a boundary edge owns the contact. For a fan of 180° or more (a straight or
/// reflex boundary) that region is empty and the vertex is turned off in the
/// fan's triangles; for a convex fan the boundary edge directions are
/// recorded in `fans` (by leaf) and checked per query
/// ([`StaticWorld::fan_allows`]).
fn mesh_primitives(
    vertices: &[Vec3],
    indices: &[[u32; 3]],
    collider: u32,
    prims: &mut Vec<(Primitive, u32)>,
    fans: &mut Vec<(u32, VertexFans)>,
) {
    struct Tri {
        /// Welded vertex ids.
        ids: [u32; 3],
        pos: [Vec3; 3],
        normal: Vec3,
    }
    // Weld vertices by position so that unindexed meshes still share edges.
    let mut welded: BTreeMap<[u32; 3], u32> = BTreeMap::new();
    let mut tris: Vec<Tri> = Vec::with_capacity(indices.len());
    for tri in indices {
        let mut pos = [Vec3::ZERO; 3];
        let mut ok = true;
        for (slot, &vi) in pos.iter_mut().zip(tri) {
            match vertices.get(vi as usize) {
                Some(v) if v.is_finite() => *slot = *v,
                _ => ok = false,
            }
        }
        if !ok {
            continue;
        }
        let cross = (pos[1] - pos[0]).cross(pos[2] - pos[0]);
        let area2 = cross.length();
        let longest = max_f32(
            max_f32(
                (pos[1] - pos[0]).length_squared(),
                (pos[2] - pos[1]).length_squared(),
            ),
            (pos[0] - pos[2]).length_squared(),
        );
        // Reject zero-area and numerically degenerate (needle) triangles.
        if !(area2 > 0.0 && area2 > 1.0e-6 * longest) {
            continue;
        }
        let mut ids = [0u32; 3];
        for (id, p) in ids.iter_mut().zip(pos) {
            let next = welded.len() as u32;
            *id = *welded.entry(weld_key(p)).or_insert(next);
        }
        tris.push(Tri {
            ids,
            pos,
            normal: cross / area2,
        });
    }

    // Edge -> (number of triangles, the first two as (triangle, local edge)).
    // Local edge e joins corners e and (e + 1) % 3; (e + 2) % 3 is opposite.
    type EdgeUse = (u32, [(usize, usize); 2]);
    let edge_key = |a: u32, b: u32| if a < b { (a, b) } else { (b, a) };
    let mut edges: BTreeMap<(u32, u32), EdgeUse> = BTreeMap::new();
    for (ti, tri) in tris.iter().enumerate() {
        for e in 0..3 {
            let key = edge_key(tri.ids[e], tri.ids[(e + 1) % 3]);
            let entry = edges.entry(key).or_insert((0, [(0, 0); 2]));
            if entry.0 < 2 {
                entry.1[entry.0 as usize] = (ti, e);
            }
            entry.0 += 1;
        }
    }
    // An edge is flat (inactive) when exactly two coplanar triangles share it
    // and lie on opposite sides of it.
    let is_flat = |usage: &EdgeUse| -> bool {
        if usage.0 != 2 {
            return false;
        }
        let (t1, e1) = usage.1[0];
        let (t2, e2) = usage.1[1];
        let (first, second) = (&tris[t1], &tris[t2]);
        if !normals_parallel(first.normal, second.normal) {
            return false;
        }
        let e0 = first.pos[e1];
        let edge = first.pos[(e1 + 1) % 3] - e0;
        let side = |p: Vec3| edge.cross(p - e0).dot(first.normal);
        side(first.pos[(e1 + 2) % 3]) * side(second.pos[(e2 + 2) % 3]) < 0.0
    };
    let flat_edges: BTreeMap<(u32, u32), bool> = edges
        .iter()
        .map(|(key, usage)| (*key, is_flat(usage)))
        .collect();
    let edge_is_flat = |a: u32, b: u32| flat_edges.get(&edge_key(a, b)).copied().unwrap_or(false);
    // A welded vertex is active when any edge that touches it is active.
    let mut vertex_active = vec![false; welded.len()];
    for (key, flat) in &flat_edges {
        if !flat {
            vertex_active[key.0 as usize] = true;
            vertex_active[key.1 as usize] = true;
        }
    }
    // Corner of triangle `ti` at welded vertex `v`, or None.
    let corner = |ti: usize, v: u32| tris[ti].ids.iter().position(|&id| id == v);
    let angle_at = |ti: usize, k: usize| {
        let t = &tris[ti];
        let e1 = (t.pos[(k + 1) % 3] - t.pos[k]).normalize_or_zero();
        let e2 = (t.pos[(k + 2) % 3] - t.pos[k]).normalize_or_zero();
        libm::acosf(e1.dot(e2).clamp(-1.0, 1.0))
    };
    // From triangle `ti`, across its edge (v, w) at vertex `v`, around the
    // coplanar fan until a boundary edge: its unit direction from `v` and the
    // angle of the triangles crossed (None: the fan closes, no boundary).
    // `visit` sees each triangle crossed and its edge at `v` leading on.
    let walk =
        |ti: usize, v: u32, w: u32, visit: &mut dyn FnMut(usize, u32)| -> Option<(Vec3, f32)> {
            let (mut cur, mut w) = (ti, w);
            let mut swept = 0.0f32;
            for _ in 0..tris.len() {
                let k = corner(cur, v)?;
                if !edge_is_flat(v, w) {
                    let wk = corner(cur, w)?;
                    return Some((
                        (tris[cur].pos[wk] - tris[cur].pos[k]).normalize_or_zero(),
                        swept,
                    ));
                }
                let usage = edges.get(&edge_key(v, w))?;
                let next = if usage.1[0].0 == cur {
                    usage.1[1].0
                } else {
                    usage.1[0].0
                };
                if next == ti {
                    return None;
                }
                let nk = corner(next, v)?;
                swept += angle_at(next, nk);
                // The neighbour's other edge at `v`.
                let t = &tris[next];
                w = if t.ids[(nk + 1) % 3] == w {
                    t.ids[(nk + 2) % 3]
                } else {
                    t.ids[(nk + 1) % 3]
                };
                visit(next, w);
                cur = next;
            }
            None
        };
    // A flat fan is convex at its vertex when its total angle is below
    // `PI - 1e-3`. The total is summed once per fan in f64, so every corner
    // of the fan gets the same decision and a fan costs linear time
    // whatever its angle. (Summing per corner in f32 made the decision
    // depend on the corner's summation order within a few ulp of the
    // threshold, and walking from every corner was quadratic.)
    let threshold = f64::from(core::f32::consts::PI - 1.0e-3);
    /// One connected flat fan around a vertex.
    struct Fan {
        /// Boundary directions at the two ends; None for a closed fan.
        ends: Option<[Vec3; 2]>,
        /// Whether the fan's total angle is below `PI - 1e-3`.
        convex: bool,
    }
    let mut fans_found: Vec<Fan> = Vec::new();
    // Per corner: (fan index, whether the walk across the corner's edge to
    // ids[(k + 1) % 3] reaches the fan's first end).
    let mut corner_fan: Vec<[Option<(u32, bool)>; 3]> = vec![[None; 3]; tris.len()];
    for (ti, tri) in tris.iter().enumerate() {
        let mut active = 0u8;
        let mut fan: VertexFans = [[Vec3::ZERO; 2]; 3];
        let mut restricted = false;
        for e in 0..3 {
            if !edge_is_flat(tri.ids[e], tri.ids[(e + 1) % 3]) {
                active |= FEATURE_EDGE[e];
            }
            let v = tri.ids[e];
            if !vertex_active[v as usize] {
                continue;
            }
            let (w1, w2) = (tri.ids[(e + 1) % 3], tri.ids[(e + 2) % 3]);
            if !edge_is_flat(v, w1) && !edge_is_flat(v, w2) {
                active |= FEATURE_VERTEX[e];
                continue;
            }
            // Part of a flat fan: find its boundary edges, once per fan.
            let (fi, first) = match corner_fan[ti][e] {
                Some(found) => found,
                None => {
                    let fi = fans_found.len() as u32;
                    // Triangles crossed towards each end, with their edge
                    // at `v` leading on towards that end.
                    let (mut to1, mut to2) = (Vec::new(), Vec::new());
                    let end1 = walk(ti, v, w1, &mut |t, w| to1.push((t, w)));
                    let end2 = walk(ti, v, w2, &mut |t, w| to2.push((t, w)));
                    let ends = end1.zip(end2).map(|(a, b)| [a.0, b.0]);
                    let mut total = f64::from(angle_at(ti, e));
                    corner_fan[ti][e] = Some((fi, true));
                    for (list, toward_first) in [(&to1, true), (&to2, false)] {
                        for &(t, w) in list {
                            let Some(k) = corner(t, v) else { continue };
                            total += f64::from(angle_at(t, k));
                            let leads = tris[t].ids[(k + 1) % 3] == w;
                            corner_fan[t][k].get_or_insert((fi, leads == toward_first));
                        }
                    }
                    let convex = total < threshold;
                    fans_found.push(Fan { ends, convex });
                    (fi, true)
                }
            };
            let found = &fans_found[fi as usize];
            let Some([e1, e2]) = found.ends else {
                continue;
            };
            if found.convex {
                active |= FEATURE_VERTEX[e];
                fan[e] = if first { [e1, e2] } else { [e2, e1] };
                restricted = true;
            }
        }
        if restricted {
            fans.push((prims.len() as u32, fan));
        }
        prims.push((
            Primitive::Triangle {
                a: tri.pos[0],
                b: tri.pos[1],
                c: tri.pos[2],
                normal: tri.normal,
                active,
            },
            collider,
        ));
    }
}

/// The static colliders of a table.
#[derive(Debug, Clone)]
pub struct StaticWorld {
    bvh: Bvh,
    /// Primitive and the index of the collider it belongs to; BVH leaf `i`
    /// is `prims[i]`.
    prims: Vec<(Primitive, u32)>,
    /// Flat-fan limits of mesh triangle vertices, by ascending leaf (see
    /// `mesh_primitives`).
    fans: Vec<(u32, VertexFans)>,
    layers: Vec<u8>,
    enabled: Vec<bool>,
}

impl StaticWorld {
    /// Number of colliders (enabled or not).
    #[must_use]
    pub fn collider_count(&self) -> usize {
        self.layers.len()
    }

    /// Enables or disables a collider (drop targets, gates, diverters).
    /// Unknown handles are ignored.
    pub fn set_enabled(&mut self, h: ColliderHandle, enabled: bool) {
        if let Some(flag) = self.enabled.get_mut(h.index()) {
            *flag = enabled;
        }
    }

    /// Whether a collider is enabled; false for an unknown handle.
    #[must_use]
    pub fn is_enabled(&self, h: ColliderHandle) -> bool {
        self.enabled.get(h.index()).copied().unwrap_or(false)
    }

    /// Layer mask of a collider; 0 for an unknown handle.
    #[must_use]
    pub fn collider_layers(&self, h: ColliderHandle) -> u8 {
        self.layers.get(h.index()).copied().unwrap_or(0)
    }

    fn active(&self, collider: u32, layer_mask: u8) -> bool {
        self.enabled[collider as usize] && self.layers[collider as usize] & layer_mask != 0
    }

    /// Whether a contact of the query point `p` at `point` of leaf `leaf` is
    /// owned by that triangle: false for a vertex of a flat fan when `p`
    /// projects inside the fan or beside one of its boundary edges (another
    /// coplanar face or the boundary edge owns it).
    fn fan_allows(&self, leaf: u32, p: Vec3, point: Vec3) -> bool {
        let Ok(i) = self.fans.binary_search_by_key(&leaf, |(l, _)| *l) else {
            return true;
        };
        let Primitive::Triangle {
            a, b, c, normal, ..
        } = self.prims[leaf as usize].0
        else {
            return true;
        };
        let Some(k) = [a, b, c].iter().position(|&v| v == point) else {
            return true;
        };
        let [d1, d2] = self.fans[i].1[k];
        let d = p - point;
        let d = d - normal * d.dot(normal);
        d.dot(d1) <= 0.0 && d.dot(d2) <= 0.0
    }

    /// Nearest enabled surface to a point in a translating mesh's rest
    /// frame. Search a ball-sized neighbourhood first, then widen it until
    /// the best distance excludes every omitted BVH leaf. Ties use leaf
    /// order, as in cast_sphere. No heap-backed nearest-neighbour queue.
    pub(crate) fn nearest_surface(&self, p: Vec3) -> Option<(Vec3, Vec3, f32)> {
        if !p.is_finite() || self.prims.is_empty() {
            return None;
        }
        let mut radius = 0.025;
        loop {
            let pad = Vec3::splat(radius);
            let mut best = None;
            let mut key = (radius, u32::MAX);
            for leaf in self.bvh.intersect_aabb(&Aabb::new(p - pad, p + pad)) {
                let (prim, collider) = &self.prims[leaf as usize];
                if !self.active(*collider, u8::MAX) {
                    continue;
                }
                let cl = prim.closest(p);
                if cl.valid && (cl.distance, leaf) < key && self.fan_allows(leaf, p, cl.point) {
                    key = (cl.distance, leaf);
                    best = Some((cl.point, cl.normal, cl.distance));
                }
            }
            if best.is_some() || radius == f32::MAX {
                return best;
            }
            radius = if radius < 0.4 { radius * 2.0 } else { f32::MAX };
        }
    }

    /// Continuous collision detection for a ball: the first time in
    /// `[0, max_time]` at which a sphere of `radius` starting at `center` and
    /// moving with constant `velocity` touches an enabled collider that shares
    /// a layer with `layer_mask`.
    ///
    /// The cast is exact for every primitive and cannot tunnel, whatever the
    /// speed. A sphere that already touches or overlaps a collider at time 0
    /// hits it at time 0 only if it moves into the surface; resting, sliding
    /// and separating overlaps are reported by
    /// [`sphere_contacts`](Self::sphere_contacts) instead. Simultaneous hits
    /// resolve to the collider added first. Never allocates.
    #[must_use]
    pub fn cast_sphere(
        &self,
        center: Vec3,
        radius: f32,
        velocity: Vec3,
        max_time: f32,
        layer_mask: u8,
    ) -> Option<SphereHit> {
        if self.prims.is_empty()
            || !(center.is_finite() && velocity.is_finite() && radius.is_finite())
            || max_time.is_nan()
            || max_time < 0.0
            || radius < 0.0
        {
            return None;
        }
        let end = center + velocity * max_time;
        if !end.is_finite() {
            return None;
        }
        let pad = Vec3::splat(radius + LEAF_MARGIN);
        let query = Aabb::new(
            Vec3::new(
                min_f32(center.x, end.x),
                min_f32(center.y, end.y),
                min_f32(center.z, end.z),
            ) - pad,
            Vec3::new(
                max_f32(center.x, end.x),
                max_f32(center.y, end.y),
                max_f32(center.z, end.z),
            ) + pad,
        );
        let mut best: Option<(f32, u32, super::shapes::Closest)> = None;
        for leaf in self.bvh.intersect_aabb(&query) {
            let (prim, collider) = &self.prims[leaf as usize];
            if !self.active(*collider, layer_mask) {
                continue;
            }
            // Later hits than the best so far cannot win.
            let limit = best.map_or(max_time, |(t, _, _)| t);
            if let Some((t, cl)) = prim.cast_sphere(center, radius, velocity, limit)
                && self.fan_allows(leaf, center + velocity * t, cl.point)
            {
                let better = match best {
                    None => true,
                    Some((bt, bleaf, _)) => t < bt || (t == bt && leaf < bleaf),
                };
                if better {
                    best = Some((t, leaf, cl));
                }
            }
        }
        best.map(|(time, leaf, cl)| SphereHit {
            time,
            point: cl.point,
            normal: cl.normal,
            collider: ColliderHandle(self.prims[leaf as usize].1),
        })
    }

    /// Collects the overlaps of a sphere with the enabled colliders that
    /// share a layer with `layer_mask`. `out` is cleared first.
    ///
    /// A sphere touching a surface (depth 0) counts. Coincident contacts on
    /// the same collider (the shared edge of two mesh triangles) are reported
    /// once. If more than 16 distinct contacts exist, the deepest are kept.
    /// Contacts come out in collider insertion order. Never allocates.
    pub fn sphere_contacts(
        &self,
        center: Vec3,
        radius: f32,
        layer_mask: u8,
        out: &mut ArrayVec<SphereContact, MAX_SPHERE_CONTACTS>,
    ) {
        out.clear();
        if self.prims.is_empty() || !(center.is_finite() && radius >= 0.0 && radius.is_finite()) {
            return;
        }
        let pad = Vec3::splat(radius + LEAF_MARGIN);
        let query = Aabb::new(center - pad, center + pad);
        let mut found: ArrayVec<(u32, SphereContact), MAX_SPHERE_CONTACTS> = ArrayVec::new();
        for leaf in self.bvh.intersect_aabb(&query) {
            let (prim, collider) = &self.prims[leaf as usize];
            if !self.active(*collider, layer_mask) {
                continue;
            }
            let cl = prim.closest(center);
            let depth = radius - cl.distance;
            if depth.is_nan()
                || depth < 0.0
                || !cl.valid
                || !self.fan_allows(leaf, center, cl.point)
            {
                continue;
            }
            let contact = SphereContact {
                point: cl.point,
                normal: cl.normal,
                depth,
                collider: ColliderHandle(*collider),
            };
            // Merge with a coincident contact of the same collider.
            let tol = 1.0e-5 + 1.0e-4 * radius;
            if let Some(existing) = found.iter_mut().find(|(_, c)| {
                c.collider == contact.collider
                    && c.point.distance_squared(contact.point) <= tol * tol
                    && c.normal.dot(contact.normal) > 0.999
            }) {
                if leaf < existing.0 {
                    *existing = (leaf, contact);
                }
                continue;
            }
            if !found.is_full() {
                found.push((leaf, contact));
                continue;
            }
            // Full: replace the shallowest if this one is deeper.
            let mut shallowest = 0;
            for (i, (_, c)) in found.iter().enumerate() {
                if c.depth < found[shallowest].1.depth {
                    shallowest = i;
                }
            }
            if contact.depth > found[shallowest].1.depth {
                found[shallowest] = (leaf, contact);
            }
        }
        // BVH traversal order is an implementation detail; sort by primitive.
        found.sort_unstable_by_key(|(leaf, _)| *leaf);
        for (_, contact) in found {
            out.push(contact);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A flat fan of three triangles around `a`, which lies on a straight
    /// boundary (`e`–`a`–`b`): a sphere over the third triangle must touch
    /// only that face, not vertex `a` of the first one.
    #[test]
    fn coplanar_fan_has_no_ghost_vertex_contact() {
        let a = Vec3::new(0.0, 0.0, 0.0);
        let b = Vec3::new(1.0, 0.0, 0.0);
        let c = Vec3::new(1.0, 1.0, 0.0);
        let d = Vec3::new(-1.0, 1.0, 0.0);
        let e = Vec3::new(-1.0, 0.0, 0.0);
        let mut builder = StaticWorldBuilder::new();
        builder.add_collider(
            StaticShape::TriMesh {
                vertices: vec![a, b, c, d, e],
                indices: vec![[0, 1, 2], [0, 2, 3], [0, 3, 4]],
            },
            0xff,
            true,
        );
        let world = builder.build();
        let mut out = ArrayVec::new();
        world.sphere_contacts(Vec3::new(-0.005, 0.001, 0.012), 0.0135, 0xff, &mut out);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!((out[0].normal - Vec3::Z).length() < 1e-6, "{out:?}");
        assert!((out[0].depth - 0.0015).abs() < 1e-6, "{out:?}");
    }

    /// A convex corner of a flat mesh made of several triangles keeps its
    /// vertex contact outside the corner, but not over the mesh.
    #[test]
    fn convex_fan_corner_keeps_its_outside_vertex_contact() {
        // Square [0,1]² split into four triangles around its centre, plus a
        // second split at corner o: o is shared by two coplanar triangles.
        let o = Vec3::ZERO;
        let p = Vec3::new(1.0, 0.0, 0.0);
        let q = Vec3::new(1.0, 1.0, 0.0);
        let r = Vec3::new(0.0, 1.0, 0.0);
        let mut builder = StaticWorldBuilder::new();
        builder.add_collider(
            StaticShape::TriMesh {
                vertices: vec![o, p, q, r],
                indices: vec![[0, 1, 2], [0, 2, 3]],
            },
            0xff,
            true,
        );
        let world = builder.build();
        let mut out = ArrayVec::new();
        // Outside the corner, diagonally: the vertex contact is real.
        world.sphere_contacts(Vec3::new(-0.005, -0.004, 0.01), 0.0135, 0xff, &mut out);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].point.length() < 1e-6, "{out:?}");
        assert!(out[0].normal.x < 0.0 && out[0].normal.y < 0.0, "{out:?}");
        // Outside an edge next to the corner: the edge owns it.
        world.sphere_contacts(Vec3::new(0.003, -0.004, 0.01), 0.0135, 0xff, &mut out);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!(out[0].normal.x.abs() < 1e-6, "{out:?}");
        // Over the mesh near the corner: the face only.
        world.sphere_contacts(Vec3::new(0.004, 0.001, 0.012), 0.0135, 0xff, &mut out);
        assert_eq!(out.len(), 1, "{out:?}");
        assert!((out[0].normal - Vec3::Z).length() < 1e-6, "{out:?}");
    }

    /// A large flat fan whose total angle sits at the convexity threshold
    /// (`PI - 1e-3`, within the f32 rounding of a per-corner sum) is decided
    /// once for the whole fan, in linear time.
    #[test]
    fn threshold_fan_builds_quickly() {
        const N: usize = 5000;
        let threshold = core::f32::consts::PI - 1.0e-3;
        // N - 1 thin triangles over a quarter turn, measured the way the
        // build measures them, then one wide triangle closing the fan at
        // the threshold.
        let at = |t: f32| Vec3::new(libm::cosf(t), libm::sinf(t), 0.0);
        let mut vertices = vec![Vec3::ZERO];
        let mut swept = 0.0f64;
        for i in 0..N {
            let p = at(core::f32::consts::FRAC_PI_2 * i as f32 / (N - 1) as f32);
            if let Some(&q) = vertices.last().filter(|_| i > 0) {
                let c = q.normalize().dot(p.normalize()).clamp(-1.0, 1.0);
                swept += f64::from(libm::acosf(c));
            }
            vertices.push(p);
        }
        let last = (f64::from(threshold) - swept) as f32;
        vertices.push(at(core::f32::consts::FRAC_PI_2 + last));
        let indices: Vec<[u32; 3]> = (0..N as u32).map(|i| [0, i + 1, i + 2]).collect();
        let start = std::time::Instant::now();
        let mut builder = StaticWorldBuilder::new();
        builder.add_collider(StaticShape::TriMesh { vertices, indices }, 0xff, true);
        let _world = builder.build();
        let elapsed = start.elapsed();
        assert!(elapsed < std::time::Duration::from_secs(1), "{elapsed:?}");
    }

    /// A flat fan of 5000 triangles around one vertex (a half disc, so its
    /// boundary is straight there) builds in linear-ish time: the fan's
    /// boundary is walked once per fan, not once per corner (which took
    /// seconds), and its hub has no ghost vertex contact.
    #[test]
    fn large_flat_fan_builds_quickly() {
        const N: usize = 5000;
        let mut vertices = vec![Vec3::ZERO];
        for i in 0..=N {
            let t = core::f32::consts::PI * i as f32 / N as f32;
            vertices.push(Vec3::new(libm::cosf(t), libm::sinf(t), 0.0));
        }
        let indices: Vec<[u32; 3]> = (0..N as u32).map(|i| [0, i + 1, i + 2]).collect();
        let start = std::time::Instant::now();
        let mut builder = StaticWorldBuilder::new();
        builder.add_collider(StaticShape::TriMesh { vertices, indices }, 0xff, true);
        let world = builder.build();
        let elapsed = start.elapsed();
        assert!(elapsed < std::time::Duration::from_secs(1), "{elapsed:?}");
        let mut out = ArrayVec::new();
        // Beside the straight boundary at the hub: the boundary edge owns
        // the contact, the hub vertex is no feature.
        world.sphere_contacts(Vec3::new(0.0, -0.004, 0.01), 0.0135, 0xff, &mut out);
        assert!(!out.is_empty(), "{out:?}");
        assert!(out.iter().all(|c| c.normal.x.abs() < 1e-5), "{out:?}");
        // Over the fan near the hub: the face only.
        world.sphere_contacts(Vec3::new(0.001, 0.002, 0.012), 0.0135, 0xff, &mut out);
        assert!(!out.is_empty(), "{out:?}");
        assert!(
            out.iter().all(|c| (c.normal - Vec3::Z).length() < 1e-5),
            "{out:?}"
        );
    }
}
