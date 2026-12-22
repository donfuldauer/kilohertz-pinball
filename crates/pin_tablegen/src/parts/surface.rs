//! Point-to-triangle-set distance queries for the visual validator, with
//! a bounded plan-view grid so a query visits only nearby triangles.

use glam::{DVec2, DVec3};
use pin_core::fmath::{max_f64, min_f64};

/// Component-wise minimum.
pub(crate) fn vmin2(a: DVec2, b: DVec2) -> DVec2 {
    DVec2::new(min_f64(a.x, b.x), min_f64(a.y, b.y))
}

/// Component-wise maximum.
pub(crate) fn vmax2(a: DVec2, b: DVec2) -> DVec2 {
    DVec2::new(max_f64(a.x, b.x), max_f64(a.y, b.y))
}

/// Component-wise minimum.
pub(crate) fn vmin3(a: DVec3, b: DVec3) -> DVec3 {
    DVec3::new(min_f64(a.x, b.x), min_f64(a.y, b.y), min_f64(a.z, b.z))
}

/// Component-wise maximum.
pub(crate) fn vmax3(a: DVec3, b: DVec3) -> DVec3 {
    DVec3::new(max_f64(a.x, b.x), max_f64(a.y, b.y), max_f64(a.z, b.z))
}

/// Most grid cells along one axis.
const MAX_CELLS_PER_AXIS: usize = 128;
/// A triangle covering more cells than this is kept in a list every query
/// visits instead (bounds the grid's memory and build time).
const MAX_CELLS_PER_TRIANGLE: usize = 256;

/// A set of triangles (m, playfield frame) for "is this point within
/// `reach` of the surface" queries.
pub(crate) struct Surface {
    tris: Vec<[DVec3; 3]>,
    reach: f64,
    lo: DVec2,
    cell: f64,
    nx: usize,
    ny: usize,
    cells: Vec<Vec<u32>>,
    oversize: Vec<u32>,
}

/// Distance from `p` to the closed segment `a b`.
pub(crate) fn segment_distance(p: DVec3, a: DVec3, b: DVec3) -> f64 {
    let ab = b - a;
    let len2 = ab.length_squared();
    let t = if len2 > 0.0 {
        ((p - a).dot(ab) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (a + ab * t - p).length()
}

/// Distance from `p` to the triangle `t` (closed, both sides); a
/// degenerate triangle counts as its edges.
pub(crate) fn triangle_distance(p: DVec3, t: &[DVec3; 3]) -> f64 {
    let [a, b, c] = *t;
    let (ab, ac) = (b - a, c - a);
    let n = ab.cross(ac);
    let n2 = n.length_squared();
    let edges = || {
        min_f64(
            segment_distance(p, a, b),
            min_f64(segment_distance(p, b, c), segment_distance(p, c, a)),
        )
    };
    if n2.is_nan() || n2 <= 1.0e-30 {
        return edges();
    }
    // Inside the prism over the triangle: the plane distance.
    let ap = p - a;
    let u = (ap.cross(ac)).dot(n) / n2;
    let v = (ab.cross(ap)).dot(n) / n2;
    if u >= 0.0 && v >= 0.0 && u + v <= 1.0 {
        return (ap.dot(n) / n2.sqrt()).abs();
    }
    edges()
}

impl Surface {
    /// Indexes `tris` for queries up to `reach` (m). Non-finite triangles
    /// are dropped.
    pub(crate) fn new(tris: Vec<[DVec3; 3]>, reach: f64) -> Surface {
        let tris: Vec<[DVec3; 3]> = tris
            .into_iter()
            .filter(|t| t.iter().all(|v| v.is_finite()))
            .collect();
        let reach = if reach.is_finite() {
            max_f64(reach, 0.0)
        } else {
            0.0
        };
        let mut lo = DVec2::splat(f64::INFINITY);
        let mut hi = DVec2::splat(f64::NEG_INFINITY);
        for t in &tris {
            for v in t {
                lo = vmin2(lo, v.truncate());
                hi = vmax2(hi, v.truncate());
            }
        }
        let mut s = Surface {
            tris,
            reach,
            lo: DVec2::ZERO,
            cell: 1.0,
            nx: 0,
            ny: 0,
            cells: Vec::new(),
            oversize: Vec::new(),
        };
        if s.tris.is_empty() {
            return s;
        }
        lo -= DVec2::splat(reach);
        hi += DVec2::splat(reach);
        let extent = max_f64(hi.x - lo.x, hi.y - lo.y);
        let cell = max_f64(extent / MAX_CELLS_PER_AXIS as f64, 1.0e-4);
        let count = |e: f64| ((e / cell).ceil() as usize).clamp(1, MAX_CELLS_PER_AXIS);
        s.lo = lo;
        s.cell = cell;
        s.nx = count(hi.x - lo.x);
        s.ny = count(hi.y - lo.y);
        s.cells = vec![Vec::new(); s.nx * s.ny];
        for (i, t) in s.tris.iter().enumerate() {
            let tlo = vmin2(vmin2(t[0].truncate(), t[1].truncate()), t[2].truncate()) - reach;
            let thi = vmax2(vmax2(t[0].truncate(), t[1].truncate()), t[2].truncate()) + reach;
            let (x0, y0) = s.cell_of(tlo);
            let (x1, y1) = s.cell_of(thi);
            if (x1 - x0 + 1) * (y1 - y0 + 1) > MAX_CELLS_PER_TRIANGLE {
                s.oversize.push(i as u32);
                continue;
            }
            for y in y0..=y1 {
                for x in x0..=x1 {
                    s.cells[y * s.nx + x].push(i as u32);
                }
            }
        }
        s
    }

    fn cell_of(&self, p: DVec2) -> (usize, usize) {
        let c = |v: f64, lo: f64, n: usize| {
            let k = ((v - lo) / self.cell).floor();
            if k.is_finite() && k > 0.0 {
                (k as usize).min(n - 1)
            } else {
                0
            }
        };
        (c(p.x, self.lo.x, self.nx), c(p.y, self.lo.y, self.ny))
    }

    /// True when the surface has no triangle.
    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.tris.is_empty()
    }

    /// The triangles.
    #[cfg(test)]
    pub(crate) fn triangles(&self) -> &[[DVec3; 3]] {
        &self.tris
    }

    /// Whether `p` lies within `reach` of the surface.
    pub(crate) fn near(&self, p: DVec3) -> bool {
        if self.tris.is_empty() || !p.is_finite() {
            return false;
        }
        let q = p.truncate();
        let inside = |v: f64, lo: f64, n: usize| v >= lo && v <= lo + self.cell * n as f64;
        let check = |i: &u32| {
            let t = &self.tris[*i as usize];
            let lo = vmin3(vmin3(t[0], t[1]), t[2]) - DVec3::splat(self.reach);
            let hi = vmax3(vmax3(t[0], t[1]), t[2]) + DVec3::splat(self.reach);
            p.cmpge(lo).all() && p.cmple(hi).all() && triangle_distance(p, t) <= self.reach
        };
        if self.oversize.iter().any(check) {
            return true;
        }
        let in_grid = inside(q.x, self.lo.x, self.nx) && inside(q.y, self.lo.y, self.ny);
        if !in_grid {
            return false;
        }
        let (x, y) = self.cell_of(q);
        self.cells[y * self.nx + x].iter().any(check)
    }

    /// The exact distance from `p` to the surface (infinite when empty).
    pub(crate) fn distance(&self, p: DVec3) -> f64 {
        self.tris
            .iter()
            .map(|t| triangle_distance(p, t))
            .fold(f64::INFINITY, min_f64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(z: f64) -> Vec<[DVec3; 3]> {
        let (a, b, c, d) = (
            DVec3::new(0.0, 0.0, z),
            DVec3::new(1.0, 0.0, z),
            DVec3::new(1.0, 1.0, z),
            DVec3::new(0.0, 1.0, z),
        );
        vec![[a, b, c], [a, c, d]]
    }

    #[test]
    fn distances_to_triangles_and_segments() {
        let t = square(0.0)[0];
        assert_eq!(triangle_distance(DVec3::new(0.5, 0.2, 0.3), &t), 0.3);
        assert!((triangle_distance(DVec3::new(2.0, 0.0, 0.0), &t) - 1.0).abs() < 1e-12);
        // Degenerate: a segment.
        let deg = [DVec3::ZERO, DVec3::X, DVec3::X * 2.0];
        assert!((triangle_distance(DVec3::new(1.0, 1.0, 0.0), &deg) - 1.0).abs() < 1e-12);
        assert_eq!(segment_distance(DVec3::Y, DVec3::ZERO, DVec3::ZERO), 1.0);
    }

    #[test]
    fn near_matches_brute_force() {
        let s = Surface::new(square(0.0), 0.01);
        assert!(!s.is_empty());
        assert_eq!(s.triangles().len(), 2);
        for (p, want) in [
            (DVec3::new(0.5, 0.5, 0.005), true),
            (DVec3::new(0.5, 0.5, 0.02), false),
            (DVec3::new(1.005, 0.5, 0.0), true),
            (DVec3::new(1.02, 0.5, 0.0), false),
            (DVec3::new(-5.0, 0.5, 0.0), false),
            (DVec3::new(f64::NAN, 0.5, 0.0), false),
        ] {
            assert_eq!(s.near(p), want, "{p}");
            if p.is_finite() {
                assert_eq!(s.distance(p) <= 0.01, want, "{p}");
            }
        }
        let empty = Surface::new(Vec::new(), 0.01);
        assert!(empty.is_empty());
        assert!(!empty.near(DVec3::ZERO));
        assert_eq!(empty.distance(DVec3::ZERO), f64::INFINITY);
        let nan = Surface::new(vec![[DVec3::NAN, DVec3::ZERO, DVec3::X]], 0.01);
        assert!(nan.is_empty());
    }

    #[test]
    fn oversize_triangles_are_still_found() {
        // One small triangle widens the grid; a huge one goes to the
        // oversize list.
        let mut tris = square(0.0);
        tris.push([
            DVec3::new(0.0, 0.0, 1.0),
            DVec3::new(0.001, 0.0, 1.0),
            DVec3::new(0.0, 0.001, 1.0),
        ]);
        let s = Surface::new(tris, 1.0e-3);
        assert!(!s.oversize.is_empty());
        assert!(s.near(DVec3::new(0.7, 0.2, 0.0005)));
        assert!(s.near(DVec3::new(0.0002, 0.0002, 1.0)));
    }
}
