//! Continuous two-sided triangle contacts. The immutable BVH is built at
//! setup, in rest coordinates. The tick traverses it without allocating.
//! Time is absolute within the tick. All normals point from A to B.

use super::{AssemblyContact, Frame, MovingBodies, SpringSet, pairs::CLOSING_SPEED, quat_ops};
use arrayvec::ArrayVec;
use glam::{DVec3, Vec3};
use pin_core::fmath::{max_f32, max_f64, min_f32, min_f64};

const GAP: f64 = 2.5e-7;
const PATCH: f64 = 2.0e-6;
type Triangle = [DVec3; 3];

#[derive(Clone, Copy)]
struct Bounds(Vec3, Vec3);
impl Bounds {
    fn empty() -> Self {
        Self(Vec3::splat(f32::INFINITY), Vec3::splat(f32::NEG_INFINITY))
    }
    fn include(&mut self, p: Vec3) {
        for k in 0..3 {
            self.0[k] = min_f32(self.0[k], p[k]);
            self.1[k] = max_f32(self.1[k], p[k]);
        }
    }
    fn swept(self, pose: &Pose, pad: f32) -> Self {
        let center = pose.transform((self.0 + self.1) * 0.5);
        let half = (self.1 - self.0) * 0.5;
        let mut extent = Vec3::splat(pad + PATCH as f32);
        for (d, len) in [Vec3::X, Vec3::Y, Vec3::Z].into_iter().zip(half.to_array()) {
            extent += quat_ops::mul_vec3(pose.frame.rotation, d).abs() * len;
        }
        Self(center - extent, center + extent)
    }
    fn overlaps(self, b: Self) -> bool {
        self.0.cmple(b.1).all() && b.0.cmple(self.1).all()
    }
}
struct Node {
    bounds: Bounds,
    kind: Kind,
}
enum Kind {
    Branch(usize, usize),
    Leaf(usize),
}

pub(super) struct Mesh {
    nodes: Vec<Node>,
    triangles: Vec<[Vec3; 3]>,
    seams: Vec<[bool; 3]>,
}

impl Mesh {
    pub(super) fn new(vertices: &[Vec3], indices: &[[u32; 3]]) -> Self {
        let mut mesh = Self {
            nodes: Vec::with_capacity(indices.len() * 2),
            seams: vec![[false; 3]; indices.len()],
            triangles: indices
                .iter()
                .map(|tri| tri.map(|i| vertices[i as usize]))
                .collect(),
        };
        let mut order = (0..indices.len()).collect::<Vec<_>>();
        // Adjacent coplanar triangles may use distinct vertex indices
        // (e.g. a split UV). Internal edges can *separate* triangle pairs
        // but must not supply spurious contact normals at a face seam.
        let mut shared = std::collections::BTreeMap::new();
        let key = |p: Vec3| p.to_array().map(|x| if x == 0. { 0 } else { x.to_bits() });
        for (i, tri) in mesh.triangles.iter().enumerate() {
            for k in 0..3 {
                let mut ends = [key(tri[k]), key(tri[(k + 1) % 3])];
                ends.sort_unstable();
                let edge = tri[(k + 1) % 3].as_dvec3() - tri[k].as_dvec3();
                let inside = edge
                    .cross(tri[(k + 2) % 3].as_dvec3() - tri[k].as_dvec3())
                    .cross(edge);
                if let Some((j, l, other)) = shared.insert(ends, (i, k, inside))
                    && inside.dot(other)
                        < -0.99999999 * libm::sqrt(inside.length_squared() * other.length_squared())
                {
                    mesh.seams[i][k] = true;
                    mesh.seams[j][l] = true;
                }
            }
        }
        mesh.build(&mut order);
        mesh
    }

    pub(super) fn bounds(&self) -> (Vec3, Vec3) {
        let b = self.nodes[0].bounds;
        (b.0, b.1)
    }

    fn build(&mut self, order: &mut [usize]) -> usize {
        let mut bounds = Bounds::empty();
        for &i in order.iter() {
            for p in self.triangles[i] {
                bounds.include(p);
            }
        }
        let id = self.nodes.len();
        self.nodes.push(Node {
            bounds,
            kind: Kind::Leaf(order[0]),
        });
        if order.len() > 1 {
            let span = bounds.1 - bounds.0;
            let axis = if span.x >= span.y && span.x >= span.z {
                0
            } else if span.y >= span.z {
                1
            } else {
                2
            };
            let key = |i: usize| {
                let [a, b, c] = self.triangles[i];
                a[axis] + b[axis] + c[axis]
            };
            // Author triangle order breaks coincident-centroid ties.
            order.sort_unstable_by(|&a, &b| key(a).total_cmp(&key(b)).then(a.cmp(&b)));
            let (l, r) = order.split_at_mut(order.len() / 2);
            let left = self.build(l);
            let right = self.build(r);
            self.nodes[id].kind = Kind::Branch(left, right);
        }
        id
    }
}

struct Pose {
    frame: Frame,
    pivot: Vec3,
}
impl Pose {
    fn at(set: &SpringSet, i: usize, t: f32) -> Self {
        let mount = set.mount(i);
        Self {
            frame: mount.frame(t),
            pivot: mount.pivot,
        }
    }
    fn transform(&self, p: Vec3) -> Vec3 {
        self.frame.center + quat_ops::mul_vec3(self.frame.rotation, p - self.pivot)
    }
    fn triangle(&self, tri: [Vec3; 3]) -> Triangle {
        tri.map(|p| self.transform(p).as_dvec3())
    }
}

fn interval(tri: Triangle, n: DVec3) -> (f64, f64) {
    let [a, b, c] = tri.map(|p| p.dot(n));
    (min_f64(a, min_f64(b, c)), max_f64(a, max_f64(b, c)))
}

fn edges(t: Triangle) -> Triangle {
    [t[1] - t[0], t[2] - t[1], t[0] - t[2]]
}

struct Separation {
    gap: f64,
    axis: DVec3,
    feature: u8,
}

// For convex triangles, the separating directions are both face normals
// and all edge cross products. The six extra in-plane directions handle
// coplanar polygons, whose edge cross products alone miss lateral gaps.
fn separation(
    a: Triangle,
    b: Triangle,
    reference: DVec3,
    seams: [[bool; 3]; 2],
    planar: bool,
) -> Separation {
    let ea = edges(a);
    let eb = edges(b);
    let na = ea[0].cross(ea[1]);
    let nb = eb[0].cross(eb[1]);
    let mut best = Separation {
        gap: f64::NEG_INFINITY,
        axis: DVec3::ZERO,
        feature: 0,
    };
    let mut test = |v: DVec3, id: u8, seam: bool| {
        let len = libm::sqrt(v.length_squared());
        if !(len > 1e-24 && len.is_finite()) {
            return;
        }
        let axis = v / len;
        let (alo, ahi) = interval(a, axis);
        let (blo, bhi) = interval(b, axis);
        let (forward, backward) = (blo - ahi, alo - bhi);
        let positive = if forward.abs() <= GAP && backward.abs() <= GAP {
            reference.dot(axis) >= 0.
        } else {
            forward > backward || (forward == backward && reference.dot(axis) >= 0.)
        };
        let (gap, axis) = if positive {
            (forward, axis)
        } else {
            (backward, -axis)
        };
        if seam && gap <= GAP {
            return;
        }
        if gap > best.gap + 1e-12 {
            best = Separation {
                gap,
                axis,
                feature: id,
            };
        }
    };
    if !planar {
        test(na, 0, false);
        test(nb, 1, false);
        for i in 0..3 {
            for (j, &edge) in eb.iter().enumerate() {
                test(
                    ea[i].cross(edge),
                    2 + (i * 3 + j) as u8,
                    seams[0][i] || seams[1][j],
                );
            }
        }
    }
    for i in 0..3 {
        test(na.cross(ea[i]), 11 + i as u8, seams[0][i]);
        test(nb.cross(eb[i]), 14 + i as u8, seams[1][i]);
    }
    best
}

#[derive(Clone, Copy)]
struct Patch {
    point: DVec3,
    // Nonzero only when two parallel faces share finite area.
    area: f64,
}

// Clip one face against the other's half-planes. An area-weighted patch
// centroid is invariant to splitting either flat face along a seam.
fn face_patch(a: Triangle, b: Triangle, n: DVec3) -> Option<Patch> {
    let ea = edges(a);
    let eb = edges(b);
    let bn = eb[0].cross(eb[1]);
    if a.iter().any(|p| (*p - b[0]).dot(n).abs() > PATCH)
        || ea
            .iter()
            .chain(&eb)
            .any(|e| e.dot(n).abs() > 1e-6 * libm::sqrt(e.length_squared()))
    {
        return None;
    }
    let mut polygon = ArrayVec::<DVec3, 24>::new();
    polygon.extend(a);
    for i in 0..3 {
        let inward = bn.cross(eb[i]);
        let distance = |p: DVec3| inward.dot(p - b[i]);
        let mut prev = *polygon.last()?;
        let mut d = distance(prev);
        let mut next = ArrayVec::new();
        for &p in &polygon {
            let e = distance(p);
            if (d < 0.) != (e < 0.) {
                next.push(prev + (p - prev) * (d / (d - e)));
            }
            if e >= 0. {
                next.push(p);
            }
            prev = p;
            d = e;
        }
        polygon = next;
    }
    let origin = *polygon.first()?;
    let mut area = 0.;
    let mut moment = DVec3::ZERO;
    for edge in polygon[1..].windows(2) {
        let w = (edge[0] - origin).cross(edge[1] - origin).dot(n).abs();
        area += w;
        moment += (origin + edge[0] + edge[1]) * w;
    }
    if area < 1e-18 {
        return None;
    }
    let p = moment / (3. * area);
    Some(Patch {
        point: p + n * (0.5 * (b[0] - p).dot(n)),
        area,
    })
}

// Intersection of an edge and a face, including a vertex just short of
// contact. Returning the shared point avoids applying torque at a centroid
// that isn't on the contacting feature.
fn edge_face(p: DVec3, q: DVec3, t: Triangle) -> Option<DVec3> {
    let e = edges(t);
    let v = e[0].cross(e[1]);
    let n = v / libm::sqrt(v.length_squared());
    let d = n.dot(p - t[0]);
    let f = n.dot(q - t[0]);
    let s = if d.abs() <= PATCH {
        0.
    } else if (d > 0.) != (f > 0.) {
        d / (d - f)
    } else {
        return None;
    };
    let point = p + (q - p) * s;
    for i in 0..3 {
        if n.dot(e[i].cross(point - t[i])) < -PATCH * libm::sqrt(e[i].length_squared()) {
            return None;
        }
    }
    Some(point - n * (0.5 * n.dot(point - t[0])))
}

// Closest points on closed line segments. Also covers a parallel edge
// and a vertex clamped to an endpoint.
fn closest_edges(p: DVec3, u: DVec3, q: DVec3, v: DVec3) -> (DVec3, DVec3) {
    let w = p - q;
    let (a, b, c, d, e) = (u.dot(u), u.dot(v), v.dot(v), u.dot(w), v.dot(w));
    let det = a * c - b * b;
    let mut s = if det > 1e-14 * a * c {
        ((b * e - c * d) / det).clamp(0., 1.)
    } else {
        0.
    };
    let mut t = (b * s + e) / c;
    if t < 0. {
        t = 0.;
        s = (-d / a).clamp(0., 1.);
    } else if t > 1. {
        t = 1.;
        s = ((b - d) / a).clamp(0., 1.);
    }
    (p + s * u, q + t * v)
}

fn contact_patch(a: Triangle, b: Triangle, n: DVec3) -> Option<Patch> {
    if let Some(p) = face_patch(a, b, n) {
        return Some(p);
    }
    let mut points = ArrayVec::<DVec3, 15>::new();
    let mut add = |p: DVec3| {
        if points.iter().all(|q| q.distance_squared(p) > PATCH * PATCH) {
            points.push(p);
        }
    };
    for (x, y) in [(a, b), (b, a)] {
        for i in 0..3 {
            if let Some(p) = edge_face(x[i], x[(i + 1) % 3], y) {
                add(p);
            }
        }
    }
    for i in 0..3 {
        for j in 0..3 {
            let (p, q) = closest_edges(a[i], a[(i + 1) % 3] - a[i], b[j], b[(j + 1) % 3] - b[j]);
            if p.distance_squared(q) <= PATCH * PATCH {
                add((p + q) * 0.5);
            }
        }
    }
    if points.is_empty() {
        return None;
    }
    Some(Patch {
        point: points.iter().copied().sum::<DVec3>() / (points.len() as f64),
        area: 0.,
    })
}

struct Hit {
    contact: AssemblyContact,
    area: f64,
    // A persistent triangle ID is the index from the original soup,
    // independent of tree layout. Axis IDs put faces before edges on ties.
    feature: (u8, usize, usize),
}

struct Query<'a> {
    set: &'a SpringSet,
    bodies: [usize; 2],
    poses: [Pose; 2],
    from: f32,
    until: f32,
    speeds: [f32; 2],
    reference: DVec3,
    best: Option<Hit>,
    budget: usize,
}

impl Query<'_> {
    fn merge(&mut self, h: Hit) {
        let Some(old) = &mut self.best else {
            self.best = Some(h);
            return;
        };
        let delta = h.contact.time - old.contact.time;
        if delta.abs() * (self.speeds[0] + self.speeds[1]) > GAP as f32 {
            if delta < 0. {
                *old = h;
            }
            return;
        }
        if h.area > 0.
            && old.area > 0.
            && h.contact.normal.dot(old.contact.normal) > 0.999999
            && (h.contact.point - old.contact.point)
                .dot(old.contact.normal)
                .abs()
                < PATCH as f32
        {
            let area = h.area + old.area;
            old.contact.point = ((old.contact.point.as_dvec3() * old.area
                + h.contact.point.as_dvec3() * h.area)
                / area)
                .as_vec3();
            old.area = area;
            old.contact.time = min_f32(h.contact.time, old.contact.time);
        } else if (old.area == 0. && h.area > 0.)
            || ((old.area > 0.) == (h.area > 0.) && h.feature < old.feature)
        {
            *old = h;
        }
    }

    fn visit(&mut self, ia: usize, ib: usize) {
        if self.budget == 0 {
            return;
        }
        self.budget -= 1;
        let [a, b] = self.bodies;
        let left = &self.set.surfaces[a].geometry.nodes[ia];
        let right = &self.set.surfaces[b].geometry.nodes[ib];
        let duration = self.best.as_ref().map_or(self.until, |h| h.contact.time) - self.from;
        if !left
            .bounds
            .swept(&self.poses[0], duration * self.speeds[0])
            .overlaps(
                right
                    .bounds
                    .swept(&self.poses[1], duration * self.speeds[1]),
            )
        {
            return;
        }
        // Split one branch at a time. The median tree has depth <= 15.
        match (&left.kind, &right.kind) {
            (Kind::Leaf(i), Kind::Leaf(j)) => {
                if let Some(h) = self.leaves(*i, *j) {
                    self.merge(h);
                }
            }
            (Kind::Branch(l, r), Kind::Branch(p, q)) => {
                if (left.bounds.1 - left.bounds.0).length_squared()
                    >= (right.bounds.1 - right.bounds.0).length_squared()
                {
                    self.visit(*l, ib);
                    self.visit(*r, ib);
                } else {
                    self.visit(ia, *p);
                    self.visit(ia, *q);
                }
            }
            (Kind::Branch(l, r), _) => {
                self.visit(*l, ib);
                self.visit(*r, ib);
            }
            (_, Kind::Branch(l, r)) => {
                self.visit(ia, *l);
                self.visit(ia, *r);
            }
        }
    }

    fn leaves(&self, i: usize, j: usize) -> Option<Hit> {
        let [a, b] = self.bodies;
        let triangles = [
            self.set.surfaces[a].geometry.triangles[i],
            self.set.surfaces[b].geometry.triangles[j],
        ];
        let mut start = self.from;
        let until = self.best.as_ref().map_or(self.until, |h| h.contact.time);
        // At most twelve independent stops in this pair (six per owner).
        for _ in 0..=12 {
            let mut end = until;
            for body in [a, b] {
                let m = self.set.mount(body);
                for axis in m.linear.iter().chain(&m.angular) {
                    let stop = axis.stop_time();
                    if stop > start && stop < end {
                        end = stop;
                    }
                }
            }
            if let Some((contact, area, id)) = self.segment(
                triangles,
                [
                    self.set.surfaces[a].geometry.seams[i],
                    self.set.surfaces[b].geometry.seams[j],
                ],
                start,
                end,
            ) {
                return Some(Hit {
                    contact,
                    area,
                    feature: (id, i, j),
                });
            }
            if end >= until {
                break;
            }
            start = end;
        }
        None
    }

    // Upper bound on displacement along a *fixed* world direction over
    // the remaining interval until a stop. For one hinge Taylor's theorem
    // bounds the rotational remainder by radius * omega² * dt² / 2.
    // For coupled rotational motion use the mount's energy bound instead.
    fn projected(&self, body: usize, tri: Triangle, t: f32, n: DVec3) -> (f64, f64) {
        let m = self.set.mount(body);
        let radius = f64::from(self.set.surfaces[body].radius);
        let spin = f64::from(m.angular_bound());
        if m.angular.len() > 1 {
            let drift: f64 = m
                .linear
                .iter()
                .map(|a| a.direction.as_dvec3().dot(n) * f64::from(a.at(t).1))
                .sum();
            return (drift + radius * spin, 0.);
        }
        let rate = tri
            .into_iter()
            .map(|p| self.set.velocity_at(body, t, p.as_vec3()).as_dvec3().dot(n))
            .fold(f64::NEG_INFINITY, max_f64);
        (rate, radius * spin * spin)
    }

    fn segment(
        &self,
        triangles: [[Vec3; 3]; 2],
        seams: [[bool; 3]; 2],
        start: f32,
        end: f32,
    ) -> Option<(AssemblyContact, f64, u8)> {
        let [a, b] = self.bodies;
        let speed = f64::from(self.speeds[0] + self.speeds[1]);
        let linear = self.set.mount(a).angular.is_empty() && self.set.mount(b).angular.is_empty();
        let mut t = start;
        let mut previous = None;
        // Pure translation crosses each fixed SAT plane at most once.
        // With rotation, the gap on ANY separating axis is a lower bound
        // for distance, and the speed sum bounds the rate it can close.
        for _ in 0..128 {
            let [x, y] = std::array::from_fn(|k| {
                if t == self.from {
                    self.poses[k].triangle(triangles[k])
                } else {
                    Pose::at(self.set, self.bodies[k], t).triangle(triangles[k])
                }
            });
            let sep = separation(x, y, self.reference, seams, false);
            if !sep.gap.is_finite() {
                return None;
            }
            if sep.gap <= GAP {
                let (axis, mut feature) = previous.unwrap_or((sep.axis, sep.feature));
                let patch = contact_patch(x, y, axis)?;
                let point = patch.point.as_vec3();
                let mut normal = axis.as_vec3();
                let velocity =
                    self.set.velocity_at(a, t, point) - self.set.velocity_at(b, t, point);
                // At an exactly touching in-plane edge there is no
                // previous separating plane. The face normals have zero
                // closing speed, so test the coplanar boundary directly.
                if previous.is_none()
                    && velocity.dot(normal).abs() <= CLOSING_SPEED
                    && x.into_iter()
                        .chain(y)
                        .all(|p| (p - x[0]).dot(axis).abs() <= GAP)
                {
                    let edge = separation(x, y, self.reference, seams, true);
                    if edge.gap.abs() <= GAP {
                        normal = edge.axis.as_vec3();
                        feature = edge.feature;
                    }
                }
                let closing = velocity.dot(normal);
                if closing <= CLOSING_SPEED || !closing.is_finite() {
                    return None;
                }
                return Some((
                    AssemblyContact {
                        a,
                        b,
                        time: t,
                        point,
                        normal,
                    },
                    patch.area,
                    feature,
                ));
            }
            if t >= end || sep.gap > speed * f64::from(end - t) + GAP {
                return None;
            }
            let dt = if linear {
                let v =
                    self.set.velocity_at(a, t, Vec3::ZERO) - self.set.velocity_at(b, t, Vec3::ZERO);
                let close = v.as_dvec3().dot(sep.axis);
                if close <= 0. {
                    return None;
                }
                sep.gap / close
            } else {
                let (va, aa) = self.projected(a, x, t, sep.axis);
                let (vb, ab) = self.projected(b, y, t, -sep.axis);
                let v = va + vb;
                let accel = aa + ab;
                // Solve gap = v dt + accel dt² / 2 without cancellation.
                let root = libm::sqrt(v * v + 2. * accel * sep.gap);
                let bound = if v >= 0. && root > 0. {
                    2. * sep.gap / (v + root)
                } else if accel > 0. {
                    (root - v) / accel
                } else {
                    return None;
                };
                max_f64(sep.gap / speed, bound)
            };
            let next = (f64::from(t) + dt) as f32;
            previous = Some((sep.axis, sep.feature));
            t = min_f32(end, max_f32(t.next_up(), next));
        }
        None
    }
}

pub(super) fn cast(
    set: &SpringSet,
    a: usize,
    b: usize,
    from: f32,
    until: f32,
) -> Option<AssemblyContact> {
    if a > b {
        let hit = cast(set, b, a, from, until)?;
        return Some(AssemblyContact {
            a,
            b,
            normal: -hit.normal,
            ..hit
        });
    }
    let speeds = [set.max_surface_speed(a), set.max_surface_speed(b)];
    if !speeds.iter().all(|v| v.is_finite()) || speeds[0] + speeds[1] <= CLOSING_SPEED {
        return None;
    }
    let rest = |i: usize| {
        let (lo, hi) = set.surfaces[i].geometry.bounds();
        (lo + hi) * 0.5
    };
    let mut query = Query {
        set,
        bodies: [a, b],
        poses: [Pose::at(set, a, from), Pose::at(set, b, from)],
        from,
        until,
        speeds,
        reference: (rest(b) - rest(a)).as_dvec3(),
        best: None,
        // Fixed worst-case visit count even for coincident soups.
        budget: 65_536,
    };
    query.visit(0, 0);
    query.best.map(|h| h.contact)
}

// Project the two soups on the contact normal. For a concave mesh this
// is an upper bound, so the caller limits its passive correction.
pub(super) fn penetration(set: &SpringSet, hit: AssemblyContact) -> f32 {
    let support = |body: usize, n: Vec3| {
        let pose = Pose::at(set, body, hit.time);
        set.surfaces[body]
            .geometry
            .triangles
            .iter()
            .flatten()
            .fold(f32::NEG_INFINITY, |best, &p| {
                max_f32(best, pose.transform(p).dot(n))
            })
    };
    max_f32(0., support(hit.a, hit.normal) + support(hit.b, -hit.normal))
}

#[cfg(test)]
mod tests {
    use super::super::{SpringParams, StaticShape, TorsionParams};
    use super::*;
    use pin_core::Material;

    fn slide(s: &mut SpringSet, mesh: StaticShape, velocity: f32) {
        let id = s
            .add_mount(SpringParams {
                axis: Vec3::X,
                mass_kg: 1.,
                stiffness_n_m: 1.,
                damping_ns_m: 0.,
                travel_m: 0.25,
            })
            .unwrap();
        s.add_mesh(id, mesh, 1, Material::Steel, None, None)
            .unwrap();
        s.apply_impulse(id, 0., Vec3::ZERO, velocity * Vec3::X);
    }

    fn face(x: f32, flip: bool) -> StaticShape {
        let vertices = [(-1., -1.), (1., -1.), (1., 1.), (-1., 1.)]
            .map(|(y, z)| Vec3::new(x, y * 0.1, z * 0.1));
        StaticShape::TriMesh {
            vertices: vertices.into(),
            indices: if flip {
                vec![[0, 1, 3], [3, 1, 2]]
            } else {
                vec![[0, 1, 2], [0, 2, 3]]
            },
        }
    }

    fn triangle(p: [Vec3; 3]) -> StaticShape {
        StaticShape::TriMesh {
            vertices: p.into(),
            indices: vec![[0, 1, 2]],
        }
    }

    #[test]
    fn fast_opposing_faces_centroid_is_independent_of_seams() {
        for flip in [false, true] {
            let mut s = SpringSet::default();
            slide(&mut s, face(0., false), 40.);
            slide(&mut s, face(0.04, flip), -40.);
            assert!(cast(&s, 0, 1, 0., 0.00049).is_none());
            let h = cast(&s, 0, 1, 0.0001, 0.001).unwrap();
            assert!((h.time - 0.0005).abs() < 1e-9);
            assert!((h.point - Vec3::X * 0.02).length() < 1e-7);
            assert_eq!(h.normal, Vec3::X);
            let rev = cast(&s, 1, 0, 0.0001, 0.001).unwrap();
            assert_eq!(rev.point, h.point);
            assert_eq!(rev.time, h.time);
            assert_eq!(rev.normal, -h.normal);
            assert!(cast(&s, 0, 1, 0.00051, 0.001).is_none());
        }
    }

    #[test]
    fn skew_edges_contact_at_interiors() {
        let mut s = SpringSet::default();
        slide(
            &mut s,
            triangle([Vec3::Y * 0.03, -Vec3::Y * 0.03, Vec3::new(-0.01, 0., 0.002)]),
            5.,
        );
        slide(
            &mut s,
            triangle(
                [Vec3::Z * 0.03, -Vec3::Z * 0.03, Vec3::new(0.01, 0.002, 0.)]
                    .map(|v| v + Vec3::X * 0.002),
            ),
            0.,
        );
        let h = cast(&s, 0, 1, 0., 0.001).unwrap();
        assert!((h.time - 0.0004).abs() < 1e-8);
        assert!((h.point - Vec3::X * 0.002).length() < 1e-7);
        assert_eq!(h.normal, Vec3::X);
    }

    #[test]
    fn initial_intersection_only_closing_and_grazing_clearance() {
        for (penetration_m, velocity, expect) in [
            (0.0001, 2., true),
            (0.0001, -2., false),
            (0., 2., true),
            (-0.003, 2., false),
        ] {
            let mut s = SpringSet::default();
            slide(
                &mut s,
                triangle([
                    Vec3::ZERO,
                    Vec3::new(-0.02, 0.01, 0.),
                    Vec3::new(-0.02, -0.01, 0.),
                ]),
                velocity,
            );
            slide(&mut s, face(-penetration_m, true), 0.);
            let h = cast(&s, 0, 1, 0., 0.001);
            assert_eq!(h.is_some(), expect);
            if let Some(hit) = h {
                assert_eq!(hit.time, 0.);
                assert!(
                    (penetration(&s, hit) - penetration_m).abs() < 1e-7,
                    "{:?}, {} vs {}",
                    hit.normal,
                    penetration(&s, hit),
                    penetration_m
                );
            }
        }
        let mut s = SpringSet::default();
        slide(
            &mut s,
            triangle([Vec3::Y * 0.10001, Vec3::Y * 0.2, Vec3::new(-0.01, 0.12, 0.)]),
            10.,
        );
        slide(&mut s, face(0.002, true), 0.);
        assert!(cast(&s, 0, 1, 0., 0.001).is_none());
    }

    #[test]
    fn initial_coplanar_touch_distinguishes_approach_and_retreat() {
        let tip = [
            Vec3::ZERO,
            Vec3::new(-0.02, 0.01, 0.),
            Vec3::new(-0.02, -0.01, 0.),
        ];
        let edge = [Vec3::Y * 0.03, -Vec3::Y * 0.03, Vec3::X * 0.01];
        for speed in [1., -1.] {
            let mut s = SpringSet::default();
            slide(&mut s, triangle(tip), speed);
            slide(&mut s, triangle(edge), 0.);
            let hit = cast(&s, 0, 1, 0., 0.001);
            assert_eq!(hit.is_some(), speed > 0.);
            if let Some(h) = hit {
                assert_eq!(h.time, 0.);
                assert_eq!(h.normal, Vec3::X);
            }
        }
    }

    #[test]
    fn arc_hits_even_when_endpoint_poses_miss() {
        // Both endpoints lie to the left of the plane, with a brief
        // crossing near the extremum of a 3 radian sweep.
        for gap in [0.04999, 0.05001] {
            let mut s = SpringSet::default();
            let id = s
                .add_suspension(
                    Vec3::ZERO,
                    1.,
                    &[],
                    &[TorsionParams {
                        axis: Vec3::Z,
                        inertia_kg_m2: 0.001,
                        stiffness_nm_rad: 0.1,
                        damping_nms_rad: 0.,
                        travel_rad: 3.1,
                    }],
                )
                .unwrap();
            let tip = Vec3::Y * 0.05;
            s.add_mesh(
                id,
                triangle([tip, Vec3::new(0., 0.04, 0.001), Vec3::new(0., 0.04, -0.001)]),
                1,
                Material::Steel,
                None,
                None,
            )
            .unwrap();
            s.apply_impulse(0, 0., tip, 60. * Vec3::X);
            slide(&mut s, face(gap, false), 0.);
            let h = cast(&s, 0, 1, 0., 0.001);
            if gap > 0.05 {
                assert!(h.is_none());
            } else {
                let h = h.unwrap();
                let expected = libm::asinf(gap / 0.05) / 3000.;
                assert!((h.time - expected).abs() < 1e-7, "{} vs {expected}", h.time);
                assert!((h.point.x - gap).abs() < 1e-6);
                assert_eq!(h.normal, Vec3::X);
            }
        }
    }
}
