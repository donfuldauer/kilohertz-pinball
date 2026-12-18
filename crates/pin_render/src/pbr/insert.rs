//! The radial glow of a lit playfield insert.
//!
//! A real insert is lit by one bulb or LED a little below its centre, so
//! it is brightest in the middle and dims toward its rim. The forward
//! shader scales a hotspot mesh's lamp emission by
//! `gain · profile(ρ)`, where `ρ` is the fragment's distance from the
//! insert centre over the insert's bounding radius ([`insert_profile`]).
//! The gain is chosen so the mean of that scale over the insert's area is
//! exactly 1: the insert emits the same total light as the old uniform
//! disc, it is only redistributed.

/// Relative emission at the rim of an insert (`profile(1)`); the centre
/// is `profile(0) = 1`.
pub const INSERT_RIM: f32 = 0.35;

/// The unnormalised radial profile at `rho` (distance from the centre in
/// bounding radii, clamped to `0..=1`): `INSERT_RIM + (1 − INSERT_RIM) ·
/// (1 − ρ²)²`. Flat at the centre, smoothly falling to [`INSERT_RIM`] at
/// the rim. Same as `insert_profile` in `forward.wgsl`.
pub fn insert_profile(rho: f32) -> f32 {
    let r2 = (rho * rho).clamp(0.0, 1.0);
    let u = 1.0 - r2;
    INSERT_RIM + (1.0 - INSERT_RIM) * u * u
}

/// The hotspot of one insert mesh, in the mesh's object space.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct InsertHotspot {
    /// Area-weighted centroid of the mesh's triangles (object space).
    pub center: [f32; 3],
    /// Largest distance from [`center`](Self::center) to a vertex of any
    /// triangle (object space, `> 0`).
    pub radius: f32,
    /// `area / ∫ profile dA`: makes the area mean of
    /// `gain · profile` exactly 1.
    pub gain: f32,
}

// Degree-5 symmetric quadrature on a triangle (seven points; exact for
// polynomials up to degree 5, which includes the degree-4 profile):
// (weight, barycentric a, b, b) and its permutations.
const QUAD: [(f64, f64, f64); 3] = [
    (0.225, 1.0 / 3.0, 1.0 / 3.0),
    (
        0.132_394_152_788_506_2,
        0.059_715_871_789_769_8,
        0.470_142_064_105_115_1,
    ),
    (
        0.125_939_180_544_827_1,
        0.797_426_985_353_087_3,
        0.101_286_507_323_456_3,
    ),
];

fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn area(a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> f64 {
    let (u, v) = (sub(b, a), sub(c, a));
    let n = [
        u[1] * v[2] - u[2] * v[1],
        u[2] * v[0] - u[0] * v[2],
        u[0] * v[1] - u[1] * v[0],
    ];
    0.5 * (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt()
}

impl InsertHotspot {
    /// The hotspot of a triangle mesh (`indices` in threes, each `<
    /// positions.len()`), or `None` when the mesh has no finite area or
    /// any referenced position is not finite.
    pub fn from_triangles(positions: &[[f32; 3]], indices: &[u32]) -> Option<InsertHotspot> {
        let tri = |t: &[u32]| -> Option<[[f64; 3]; 3]> {
            let mut out = [[0.0; 3]; 3];
            for (o, &i) in out.iter_mut().zip(t) {
                let p = positions.get(i as usize)?;
                if !p.iter().all(|c| c.is_finite()) {
                    return None;
                }
                *o = p.map(f64::from);
            }
            Some(out)
        };
        let mut total = 0.0;
        let mut moment = [0.0f64; 3];
        for t in indices.chunks_exact(3) {
            let [a, b, c] = tri(t)?;
            let w = area(a, b, c);
            total += w;
            for k in 0..3 {
                moment[k] += w * (a[k] + b[k] + c[k]) / 3.0;
            }
        }
        if !(total.is_finite() && total > 0.0) {
            return None;
        }
        let center = moment.map(|m| m / total);
        let mut r2 = 0.0f64;
        for t in indices.chunks_exact(3) {
            for p in tri(t)? {
                let d = sub(p, center);
                r2 = r2.max(d[0] * d[0] + d[1] * d[1] + d[2] * d[2]);
            }
        }
        let radius = r2.sqrt();
        if !(radius > 0.0 && radius.is_finite()) {
            return None;
        }
        let profile = |p: [f64; 3]| {
            let d = sub(p, center);
            f64::from(insert_profile(
                ((d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() / radius) as f32,
            ))
        };
        let mut integral = 0.0;
        for t in indices.chunks_exact(3) {
            let [a, b, c] = tri(t)?;
            let at = |u: f64, v: f64, z: f64| {
                profile(core::array::from_fn(|k| u * a[k] + v * b[k] + z * c[k]))
            };
            let (w0, x0, _) = QUAD[0];
            let mut s = w0 * at(x0, x0, x0);
            for &(weight, x, y) in &QUAD[1..] {
                s += weight * (at(x, y, y) + at(y, x, y) + at(y, y, x));
            }
            integral += area(a, b, c) * s;
        }
        let gain = total / integral;
        gain.is_finite().then(|| InsertHotspot {
            center: center.map(|c| c as f32),
            radius: radius as f32,
            gain: gain as f32,
        })
    }

    /// The emission scale at object-space point `p`: `gain ·
    /// insert_profile(|p − center| / radius)`.
    pub fn scale_at(&self, p: [f32; 3]) -> f32 {
        let d = [
            p[0] - self.center[0],
            p[1] - self.center[1],
            p[2] - self.center[2],
        ];
        let rho = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt() / self.radius;
        self.gain * insert_profile(rho)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn polygon(outline: &[[f32; 2]]) -> (Vec<[f32; 3]>, Vec<u32>) {
        // A fan from the outline's first vertex (convex or star-shaped
        // about it).
        let positions = outline.iter().map(|p| [p[0], p[1], 0.0001]).collect();
        let indices = (1..outline.len() as u32 - 1)
            .flat_map(|i| [0, i, i + 1])
            .collect();
        (positions, indices)
    }

    fn disc(r: f32, n: usize) -> (Vec<[f32; 3]>, Vec<u32>) {
        let mut positions = vec![[0.2, 0.3, 0.0001]];
        for i in 0..n {
            let a = i as f32 / n as f32 * core::f32::consts::TAU;
            positions.push([0.2 + r * a.cos(), 0.3 + r * a.sin(), 0.0001]);
        }
        let indices = (0..n as u32)
            .flat_map(|i| [0, 1 + i, 1 + (i + 1) % n as u32])
            .collect();
        (positions, indices)
    }

    /// Brute-force area mean of the scale: the midpoint rule on every
    /// triangle split into N² similar sub-triangles (independent of the
    /// quadrature).
    fn grid_mean(h: &InsertHotspot, positions: &[[f32; 3]], indices: &[u32]) -> f64 {
        const N: usize = 120;
        let (mut sum, mut total) = (0.0f64, 0.0f64);
        for t in indices.chunks_exact(3) {
            let [a, b, c] = [0, 1, 2].map(|k| positions[t[k] as usize]);
            let area = 0.5
                * f64::from(((b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0])).abs());
            let mut s = 0.0f64;
            let mut add = |u: f32, v: f32| {
                let w = 1.0 - u - v;
                let p = core::array::from_fn(|k| w * a[k] + u * b[k] + v * c[k]);
                s += f64::from(h.scale_at(p));
            };
            for i in 0..N {
                for j in 0..N - i {
                    add(
                        (i as f32 + 1.0 / 3.0) / N as f32,
                        (j as f32 + 1.0 / 3.0) / N as f32,
                    );
                    if i + j + 1 < N {
                        add(
                            (i as f32 + 2.0 / 3.0) / N as f32,
                            (j as f32 + 2.0 / 3.0) / N as f32,
                        );
                    }
                }
            }
            sum += area * s / (N * N) as f64;
            total += area;
        }
        sum / total
    }

    /// The hotspot only redistributes the insert's light: the area mean of
    /// the emission scale is 1 (the old uniform disc), the centre is
    /// brighter than the rim, and the profile falls monotonically.
    #[test]
    fn insert_hotspot_preserves_mean_emission() {
        let arrow = polygon(&[
            [0.0, 0.011],
            [-0.011, -0.002],
            [-0.004, -0.002],
            [-0.004, -0.011],
            [0.004, -0.011],
            [0.004, -0.002],
            [0.011, -0.002],
        ]);
        let square = polygon(&[[0.0, 0.0], [0.02, 0.0], [0.02, 0.02], [0.0, 0.02]]);
        for (name, (p, i)) in [
            ("disc", disc(0.008, 48)),
            ("big disc", disc(0.03, 96)),
            ("arrow", arrow),
            ("square", square),
        ] {
            let h = InsertHotspot::from_triangles(&p, &i).unwrap();
            let mean = grid_mean(&h, &p, &i);
            assert!((mean - 1.0).abs() < 2e-3, "{name}: mean {mean}");
            assert!(h.scale_at(h.center) > 1.0, "{name}: core not brighter");
            let rim = p
                .iter()
                .map(|&q| h.scale_at(q))
                .fold(f32::INFINITY, f32::min);
            assert!(rim < 1.0 && h.scale_at(h.center) > 2.0 * rim, "{name}");
        }
        // A fine disc: mean of the profile is RIM + (1 − RIM) / 3.
        let (p, i) = disc(0.008, 256);
        let h = InsertHotspot::from_triangles(&p, &i).unwrap();
        let expect = 1.0 / (INSERT_RIM + (1.0 - INSERT_RIM) / 3.0);
        assert!(
            (h.gain - expect).abs() < 2e-3 * expect,
            "{} vs {expect}",
            h.gain
        );
        assert!((h.center[0] - 0.2).abs() < 1e-6 && (h.center[1] - 0.3).abs() < 1e-6);
        let mut last = f32::INFINITY;
        for k in 0..=100 {
            let v = insert_profile(k as f32 / 100.0);
            assert!(v <= last && v >= INSERT_RIM);
            last = v;
        }
        assert_eq!(insert_profile(0.0), 1.0);
        assert_eq!(insert_profile(1.0), INSERT_RIM);
        assert_eq!(insert_profile(3.0), INSERT_RIM);
    }

    /// Degenerate or non-finite meshes get no hotspot.
    #[test]
    fn insert_hotspot_rejects_degenerate_meshes() {
        let line = [[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]];
        assert!(InsertHotspot::from_triangles(&line, &[0, 1, 2]).is_none());
        let bad = [[0.0, 0.0, 0.0], [1.0, f32::NAN, 0.0], [0.0, 1.0, 0.0]];
        assert!(InsertHotspot::from_triangles(&bad, &[0, 1, 2]).is_none());
        assert!(InsertHotspot::from_triangles(&line, &[0, 1, 7]).is_none());
        assert!(InsertHotspot::from_triangles(&line, &[]).is_none());
    }
}
