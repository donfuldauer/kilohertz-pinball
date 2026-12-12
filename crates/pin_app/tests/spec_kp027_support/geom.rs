//! Geometry helpers of the #108 KP-027 spec tests (f64, table frame,
//! metres): vectors, quaternions, the closest point of a triangle, a
//! uniform plan grid of triangles, and the independent pose maths of the
//! SPEC Appendix A.5 slot convention and of the flipper bat frame.

/// A point or vector, `f64`.
pub type V3 = [f64; 3];
/// A triangle.
pub type Tri = [V3; 3];
/// Column-major 4×4 (`m[col][row]`).
pub type Mat4 = [[f32; 4]; 4];

/// `a + b`.
pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

/// `a − b`.
pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// `a · s`.
pub fn scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}

/// `a · b`.
pub fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// `a × b`.
pub fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

/// `|a|`.
pub fn len(a: V3) -> f64 {
    dot(a, a).sqrt()
}

/// `|a − b|`.
pub fn dist(a: V3, b: V3) -> f64 {
    len(sub(a, b))
}

/// `a / |a|`, or zero for a zero vector.
pub fn unit(a: V3) -> V3 {
    let l = len(a);
    if l > 0.0 && l.is_finite() {
        scale(a, 1.0 / l)
    } else {
        [0.0; 3]
    }
}

/// `f32` triple → `f64`.
pub fn v(a: [f32; 3]) -> V3 {
    a.map(f64::from)
}

/// `m · [p, 1]` (affine part).
pub fn apply_point(m: &Mat4, p: V3) -> V3 {
    let mut o = [0.0f64; 3];
    for (r, out) in o.iter_mut().enumerate() {
        *out = f64::from(m[0][r]) * p[0]
            + f64::from(m[1][r]) * p[1]
            + f64::from(m[2][r]) * p[2]
            + f64::from(m[3][r]);
    }
    o
}

/// Rotates `p` by the unit quaternion `q = [x, y, z, w]` (normalised here;
/// a zero or non-finite quaternion is the identity).
pub fn quat_rotate(q: [f32; 4], p: V3) -> V3 {
    let q = q.map(f64::from);
    let n = (q[0] * q[0] + q[1] * q[1] + q[2] * q[2] + q[3] * q[3]).sqrt();
    if !(n.is_finite() && n > 1e-12) {
        return p;
    }
    let (x, y, z, w) = (q[0] / n, q[1] / n, q[2] / n, q[3] / n);
    let u = [x, y, z];
    // p' = p + 2w (u × p) + 2 u × (u × p)
    let t = scale(cross(u, p), 2.0);
    add(add(p, scale(t, w)), cross(u, t))
}

/// The quaternion `[x, y, z, w]` of a rotation by `angle` (rad) about the
/// unit `axis`.
pub fn quat_axis_angle(axis: V3, angle: f64) -> [f32; 4] {
    let a = unit(axis);
    let (s, c) = (angle * 0.5).sin_cos();
    [
        (a[0] * s) as f32,
        (a[1] * s) as f32,
        (a[2] * s) as f32,
        c as f32,
    ]
}

/// Rotates `p` about the unit `axis` through the origin by `angle` (rad,
/// right-handed; Rodrigues).
pub fn rotate_axis(axis: V3, angle: f64, p: V3) -> V3 {
    let k = unit(axis);
    let (s, c) = angle.sin_cos();
    add(
        add(scale(p, c), scale(cross(k, p), s)),
        scale(k, dot(k, p) * (1.0 - c)),
    )
}

/// The closest point of triangle `t` to `p` (Ericson, "Real-Time Collision
/// Detection" §5.1.5).
pub fn closest_on_triangle(p: V3, t: &Tri) -> V3 {
    let [a, b, c] = *t;
    let ab = sub(b, a);
    let ac = sub(c, a);
    let ap = sub(p, a);
    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return a;
    }
    let bp = sub(p, b);
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return b;
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let w = d1 / (d1 - d3);
        return add(a, scale(ab, w));
    }
    let cp = sub(p, c);
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return c;
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return add(a, scale(ac, w));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return add(b, scale(sub(c, b), w));
    }
    let denom = 1.0 / (va + vb + vc);
    if !denom.is_finite() {
        // Degenerate (zero-area) triangle: the nearest of its edges.
        let e = [(a, b), (b, c), (c, a)];
        return e
            .iter()
            .map(|&(u, w)| closest_on_segment(p, u, w))
            .min_by(|x, y| dist(*x, p).total_cmp(&dist(*y, p)))
            .unwrap_or(a);
    }
    let vv = vb * denom;
    let ww = vc * denom;
    add(a, add(scale(ab, vv), scale(ac, ww)))
}

/// The distance from a ball centre `c` to triangle `t` when the direction
/// from the triangle's closest point to `c` lies within the cone `cone`
/// (cosine) about the unit impulse `n` (the triangle can have pushed the
/// ball along `n`); `None` otherwise.
pub fn cone_distance(c: V3, n: V3, t: &Tri, cone: f64) -> Option<f64> {
    let q = closest_on_triangle(c, t);
    let d = dist(c, q);
    if d <= 1e-9 {
        return Some(0.0);
    }
    let dir = scale(sub(c, q), 1.0 / d);
    (dot(dir, n) >= cone).then_some(d)
}

/// Per-node nearest cone distances, reduced to a touch gap: for each node
/// the nearest of its triangles facing the impulse ([`cone_distance`]),
/// and the signed gap of that node `d − r` (negative when the node
/// penetrates the ball). [`Touch::best`] is the node whose gap, by a
/// given measure of the signed gap, is smallest.
#[derive(Default)]
pub struct Touch {
    near: Vec<(u32, f64)>,
}

impl Touch {
    /// Records a triangle of node `node` at cone distance `d`.
    pub fn add(&mut self, node: u32, d: f64) {
        match self.near.iter_mut().find(|(k, _)| *k == node) {
            Some(e) => e.1 = e.1.min(d),
            None => self.near.push((node, d)),
        }
    }

    /// `(gap, node)` of the node with the smallest `gap(d − r)` (the
    /// signed gap `d − r` is negative when the node penetrates the ball),
    /// or `(∞, u32::MAX)`.
    pub fn best(&self, r: f64, gap: impl Fn(f64) -> f64) -> (f64, u32) {
        let mut best = (f64::INFINITY, u32::MAX);
        for &(k, d) in &self.near {
            let g = gap(d - r);
            if g < best.0 {
                best = (g, k);
            }
        }
        best
    }
}

/// The effective "drawn" gap of a signed touch gap (docs/DECISIONS.md
/// "#108 KP-027 (tester) — Bounce detector"): a surface outside the ball
/// counts by its distance; a drawn solid that overlaps the ball counts as
/// touching up to [`OVERLAP_M`] of overlap (a wireform tube drawn around
/// its zero-thickness physics rail overlaps a ball on the rail by the tube
/// radius, 1.5 mm), beyond that by the excess.
pub fn drawn_gap(signed: f64) -> f64 {
    if signed >= 0.0 {
        signed
    } else {
        (-signed - OVERLAP_M).max(0.0)
    }
}

/// Overlap of a drawn solid with the ball that still counts as touching,
/// m (item 1 only; a bat must be within 1 mm either way).
pub const OVERLAP_M: f64 = 1.0e-3;

/// Cosine of the largest angle between an impulse and the contact normal
/// of a surface that gave it (78°: friction tilts the impulse off the
/// normal, and a ball pinched between two parts gets the sum of two
/// normals).
pub const TOUCH_CONE_COS: f64 = 0.2;

/// The cone cosine for the deck (60°): a rolling ball always touches the
/// deck, so the deck explains only an impulse mostly along its normal.
pub const DECK_CONE_COS: f64 = 0.5;

/// Distance from `p` to triangle `t`.
pub fn tri_distance(p: V3, t: &Tri) -> f64 {
    dist(p, closest_on_triangle(p, t))
}

/// The closest point of segment `a b` to `p`.
pub fn closest_on_segment(p: V3, a: V3, b: V3) -> V3 {
    let ab = sub(b, a);
    let l2 = dot(ab, ab);
    if l2 <= 0.0 {
        return a;
    }
    let t = (dot(sub(p, a), ab) / l2).clamp(0.0, 1.0);
    add(a, scale(ab, t))
}

/// A uniform plan (x, y) grid of triangles for nearest-surface queries up
/// to [`Grid::reach`] metres.
pub struct Grid {
    cell: f64,
    reach: f64,
    origin: [f64; 2],
    dims: [usize; 2],
    cells: Vec<Vec<u32>>,
    /// Every triangle with the index of its node.
    pub tris: Vec<(Tri, u32)>,
}

impl Grid {
    /// A grid of `tris` (each tagged with its node index); a query sees the
    /// triangles within `reach` (m) of the point in plan.
    pub fn new(tris: Vec<(Tri, u32)>, cell: f64, reach: f64) -> Grid {
        let mut lo = [f64::INFINITY; 2];
        let mut hi = [f64::NEG_INFINITY; 2];
        for (t, _) in &tris {
            for p in t {
                for k in 0..2 {
                    lo[k] = lo[k].min(p[k]);
                    hi[k] = hi[k].max(p[k]);
                }
            }
        }
        if lo[0] > hi[0] {
            lo = [0.0; 2];
            hi = [0.0; 2];
        }
        let origin = [lo[0] - reach - cell, lo[1] - reach - cell];
        let dims = [
            ((hi[0] - origin[0] + reach + cell) / cell).ceil() as usize + 1,
            ((hi[1] - origin[1] + reach + cell) / cell).ceil() as usize + 1,
        ];
        let mut cells = vec![Vec::new(); dims[0] * dims[1]];
        for (i, (t, _)) in tris.iter().enumerate() {
            let mut a = [f64::INFINITY; 2];
            let mut b = [f64::NEG_INFINITY; 2];
            for p in t {
                for k in 0..2 {
                    a[k] = a[k].min(p[k]);
                    b[k] = b[k].max(p[k]);
                }
            }
            let i0 = ((a[0] - reach - origin[0]) / cell).floor().max(0.0) as usize;
            let i1 = (((b[0] + reach - origin[0]) / cell).floor() as usize).min(dims[0] - 1);
            let j0 = ((a[1] - reach - origin[1]) / cell).floor().max(0.0) as usize;
            let j1 = (((b[1] + reach - origin[1]) / cell).floor() as usize).min(dims[1] - 1);
            for j in j0..=j1 {
                for ii in i0..=i1 {
                    cells[j * dims[0] + ii].push(i as u32);
                }
            }
        }
        Grid {
            cell,
            reach,
            origin,
            dims,
            cells,
            tris,
        }
    }

    /// The query reach, m.
    pub fn reach(&self) -> f64 {
        self.reach
    }

    /// Calls `f` with every triangle (and its node) that may lie within the
    /// reach of `p` in plan.
    pub fn each_near(&self, p: V3, mut f: impl FnMut(&Tri, u32)) {
        if !(p[0].is_finite() && p[1].is_finite() && p[2].is_finite()) {
            return;
        }
        let i = ((p[0] - self.origin[0]) / self.cell).floor();
        let j = ((p[1] - self.origin[1]) / self.cell).floor();
        if i < 0.0 || j < 0.0 || i >= self.dims[0] as f64 || j >= self.dims[1] as f64 {
            return;
        }
        for &k in &self.cells[j as usize * self.dims[0] + i as usize] {
            let (t, node) = &self.tris[k as usize];
            f(t, *node);
        }
    }

    /// The nearest triangle within the reach: `(distance, node index)`, or
    /// `(f64::INFINITY, u32::MAX)` when none is.
    pub fn nearest(&self, p: V3) -> (f64, u32) {
        let mut best = (f64::INFINITY, u32::MAX);
        self.each_near(p, |t, node| {
            let d = tri_distance(p, t);
            if d < best.0 {
                best = (d, node);
            }
        });
        best
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closest_point_basics() {
        let t: Tri = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
        assert!((tri_distance([0.2, 0.2, 0.5], &t) - 0.5).abs() < 1e-12);
        assert!((tri_distance([-1.0, 0.0, 0.0], &t) - 1.0).abs() < 1e-12);
        assert!((tri_distance([1.0, 1.0, 0.0], &t) - 0.5f64.sqrt()).abs() < 1e-12);
    }
}
