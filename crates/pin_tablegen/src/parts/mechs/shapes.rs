//! Mesh builders of the mech kit: boxes, open cylinders, flush discs,
//! rings and plates in a mech's frame. Metres, playfield frame, `f64`
//! arithmetic rounded to `f32` once per vertex; `libm` for every
//! transcendental (R3).

use crate::layout::mesh::{self, Mesh};

/// Most sides of one round mech piece (a multiple of 4, so the polygon's
/// extreme vertices lie on the circle's axis-aligned extremes and its
/// bounds are the circle's). At the largest mech radius (0.5 m) the facet
/// sag is 0.067 mm, inside the 0.1 mm footprint agreement.
pub(crate) const MAX_SIDES: usize = 192;

/// Sides of a round mech piece of radius `r` (m): the generator's facet
/// tolerance, capped at [`MAX_SIDES`] (keeps a mech under its vertex
/// budget).
pub(crate) fn sides(r: f64) -> usize {
    mesh::circle_sides(r).min(MAX_SIDES)
}

/// Most sides of a round decoration that is not a contact surface (an
/// inscribed polygon stays inside its circle whatever its side count).
pub(crate) const MAX_DETAIL_SIDES: usize = 48;

/// Sides of a round decoration of radius `r` (m): [`sides`], capped at
/// [`MAX_DETAIL_SIDES`].
pub(crate) fn detail_sides(r: f64) -> usize {
    sides(r).min(MAX_DETAIL_SIDES)
}

/// A mech's frame: origin `o` (m), in-plane unit direction `u`, side
/// `s = z × u`, and the playfield normal `+z`. Local coordinates are
/// `[along u, along s, along z]`.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Frame {
    /// Origin, m.
    pub o: [f64; 3],
    /// Unit direction in the playfield plane.
    pub u: [f64; 2],
}

impl Frame {
    /// The side direction `z × u`.
    pub fn s(&self) -> [f64; 2] {
        [-self.u[1], self.u[0]]
    }

    /// World point of local `l`.
    pub fn at(&self, l: [f64; 3]) -> [f64; 3] {
        let s = self.s();
        [
            self.o[0] + self.u[0] * l[0] + s[0] * l[1],
            self.o[1] + self.u[1] * l[0] + s[1] * l[1],
            self.o[2] + l[2],
        ]
    }

    /// World direction of local axis `axis` (0 = u, 1 = s, 2 = z).
    pub fn axis(&self, axis: usize) -> [f64; 3] {
        match axis {
            0 => [self.u[0], self.u[1], 0.0],
            1 => {
                let s = self.s();
                [s[0], s[1], 0.0]
            }
            _ => [0.0, 0.0, 1.0],
        }
    }
}

/// `f64` world point to a glb position.
pub(crate) fn f32x3(p: [f64; 3]) -> [f32; 3] {
    [p[0] as f32, p[1] as f32, p[2] as f32]
}

/// Appends `src` to `dst` (indices shifted).
pub(crate) fn append(dst: &mut Mesh, src: Mesh) {
    let base = dst.positions.len() as u32;
    dst.positions.extend(src.positions);
    dst.normals.extend(src.normals);
    dst.indices
        .extend(src.indices.into_iter().map(|i| base + i));
}

/// A closed box in `f`: local ranges `r[axis] = [lo, hi]` (m) along
/// u, s and z; six flat quads facing out.
pub(crate) fn cuboid(f: &Frame, r: [[f64; 2]; 3]) -> Mesh {
    let mut m = Mesh::default();
    // (fixed axis, its side, e1, e2) with e1 × e2 the outward normal;
    // (u, s, z) is right-handed.
    let faces: [(usize, usize, usize, usize); 6] = [
        (0, 1, 1, 2),
        (0, 0, 2, 1),
        (1, 1, 2, 0),
        (1, 0, 0, 2),
        (2, 1, 0, 1),
        (2, 0, 1, 0),
    ];
    for (fixed, side, e1, e2) in faces {
        let corner = |a: usize, b: usize| {
            let mut l = [0.0; 3];
            l[fixed] = r[fixed][side];
            l[e1] = r[e1][a];
            l[e2] = r[e2][b];
            f32x3(f.at(l))
        };
        m.quad(corner(0, 0), corner(1, 0), corner(1, 1), corner(0, 1));
    }
    m
}

/// A flat plate at local height `z` (m) over the local rectangle
/// `u × s`, facing `+z`.
pub(crate) fn plate(f: &Frame, u: [f64; 2], s: [f64; 2], z: f64) -> Mesh {
    let mut m = Mesh::default();
    let c = |a: f64, b: f64| f32x3(f.at([a, b, z]));
    m.quad(c(u[0], s[0]), c(u[1], s[0]), c(u[1], s[1]), c(u[0], s[1]));
    m
}

/// The side wall of an upright cylinder of radius `r` (m) about
/// `centre` (plan, m) from `z0` to `z1` (world, m), `n` sides; radial
/// normals (pointing at the axis when `inward`).
pub(crate) fn band(centre: [f64; 2], r: f64, z0: f64, z1: f64, n: usize, inward: bool) -> Mesh {
    let mut m = Mesh::default();
    let sign = if inward { -1.0 } else { 1.0 };
    for k in 0..n {
        let w = mesh::ring(k, n);
        let p = [centre[0] + r * w[0], centre[1] + r * w[1]];
        let nrm = [(sign * w[0]) as f32, (sign * w[1]) as f32, 0.0];
        m.vertex(f32x3([p[0], p[1], z0]), nrm);
        m.vertex(f32x3([p[0], p[1], z1]), nrm);
    }
    let n = n as u32;
    for k in 0..n {
        let j = (k + 1) % n;
        let (b0, t0, b1, t1) = (2 * k, 2 * k + 1, 2 * j, 2 * j + 1);
        if inward {
            m.indices.extend_from_slice(&[b0, t1, b1, b0, t0, t1]);
        } else {
            m.indices.extend_from_slice(&[b0, b1, t1, b0, t1, t0]);
        }
    }
    m
}

/// A flat disc of radius `r` (m) about `centre` at height `z` (m), `n`
/// sides, facing `+z` (or `-z` when `down`).
pub(crate) fn disc(centre: [f64; 2], r: f64, z: f64, n: usize, down: bool) -> Mesh {
    let mut m = Mesh::default();
    let nrm = if down {
        [0.0, 0.0, -1.0]
    } else {
        [0.0, 0.0, 1.0]
    };
    m.vertex(f32x3([centre[0], centre[1], z]), nrm);
    for k in 0..n {
        let w = mesh::ring(k, n);
        m.vertex(f32x3([centre[0] + r * w[0], centre[1] + r * w[1], z]), nrm);
    }
    let n = n as u32;
    for k in 0..n {
        let (a, b) = (1 + k, 1 + (k + 1) % n);
        if down {
            m.indices.extend_from_slice(&[0, b, a]);
        } else {
            m.indices.extend_from_slice(&[0, a, b]);
        }
    }
    m
}

/// A flat ring from radius `r0` to `r1` (m) about `centre` at height `z`
/// (m), `n` sides, facing `+z`.
pub(crate) fn annulus(centre: [f64; 2], r0: f64, r1: f64, z: f64, n: usize) -> Mesh {
    let mut m = Mesh::default();
    for k in 0..n {
        let w = mesh::ring(k, n);
        for r in [r0, r1] {
            m.vertex(
                f32x3([centre[0] + r * w[0], centre[1] + r * w[1], z]),
                [0.0, 0.0, 1.0],
            );
        }
    }
    let n = n as u32;
    for k in 0..n {
        let j = (k + 1) % n;
        let (i0, o0, i1, o1) = (2 * k, 2 * k + 1, 2 * j, 2 * j + 1);
        m.indices.extend_from_slice(&[i0, o0, o1, i0, o1, i1]);
    }
    m
}

/// A straight round rod of radius `r` (m) from `a` to `b` (world, m)
/// whose axis is horizontal along `dir` (unit, plan); 8 sides, open ends.
pub(crate) fn rod(a: [f64; 3], b: [f64; 3], dir: [f64; 2], r: f64) -> Mesh {
    // Frame vectors perpendicular to the horizontal axis: the plan normal
    // and +z.
    let side = [-dir[1] as f32, dir[0] as f32, 0.0];
    let up = [0.0, 0.0, 1.0];
    mesh::tube(
        &[f32x3(a), f32x3(b)],
        &[(side, up), (side, up)],
        r as f32,
        8,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bounds(m: &Mesh) -> ([f32; 3], [f32; 3]) {
        let mut lo = [f32::INFINITY; 3];
        let mut hi = [f32::NEG_INFINITY; 3];
        for p in &m.positions {
            for k in 0..3 {
                lo[k] = pin_core::fmath::min_f32(lo[k], p[k]);
                hi[k] = pin_core::fmath::max_f32(hi[k], p[k]);
            }
        }
        (lo, hi)
    }

    /// Every face of a box points away from its centre.
    #[test]
    fn cuboid_faces_point_out() {
        let f = Frame {
            o: [0.1, 0.2, 0.0],
            u: [libm::cos(0.7), libm::sin(0.7)],
        };
        let m = cuboid(&f, [[-0.01, 0.02], [-0.03, 0.03], [0.0, 0.025]]);
        assert_eq!(m.positions.len(), 24);
        assert_eq!(m.indices.len(), 36);
        let c = f.at([0.005, 0.0, 0.0125]);
        for (p, n) in m.positions.iter().zip(&m.normals) {
            let d: f64 = (0..3)
                .map(|k| (f64::from(p[k]) - c[k]) * f64::from(n[k]))
                .sum();
            assert!(d > 0.0, "{p:?} {n:?}");
        }
    }

    #[test]
    fn round_pieces_have_their_radius_as_bounds() {
        let n = sides(0.03);
        assert_eq!(n % 4, 0);
        assert!(n <= MAX_SIDES);
        assert_eq!(sides(0.5), MAX_SIDES);
        assert_eq!(detail_sides(0.5), MAX_DETAIL_SIDES);
        assert_eq!(detail_sides(0.001), sides(0.001));
        let b = band([0.1, 0.2], 0.03, 0.0, 0.02, n, false);
        let (lo, hi) = bounds(&b);
        assert!((lo[0] - 0.07).abs() < 1e-7 && (hi[0] - 0.13).abs() < 1e-7);
        assert!((lo[1] - 0.17).abs() < 1e-7 && (hi[1] - 0.23).abs() < 1e-7);
        let inward = band([0.0, 0.0], 0.01, -0.03, 0.0, 16, true);
        assert_eq!(inward.normals[0], [-1.0, 0.0, 0.0]);
        let d = disc([0.0, 0.0], 0.01, 0.0, 16, true);
        assert_eq!(d.normals[0], [0.0, 0.0, -1.0]);
        assert_eq!(d.indices.len(), 48);
        let a = annulus([0.0, 0.0], 0.01, 0.02, 0.0, 16);
        assert_eq!(a.positions.len(), 32);
        let r = rod([0.0, 0.0, 0.01], [0.0, 0.04, 0.01], [0.0, 1.0], 0.0004);
        assert_eq!(r.positions.len(), 16);
        let mut all = Mesh::default();
        append(&mut all, d);
        append(&mut all, a);
        assert_eq!(all.indices.iter().copied().max(), Some(48));
    }
}
