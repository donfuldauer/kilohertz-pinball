//! CPU meshes for the PBR renderer (positions, normals, triangle indices;
//! counter-clockwise front faces, as in glTF) and CPU tangent generation
//! for UV-mapped meshes ([`generate_tangents`], #92 KP-012).

use crate::gpu::GpuError;

/// An indexed triangle mesh.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct MeshGeometry {
    /// Object-space positions.
    pub positions: Vec<[f32; 3]>,
    /// Object-space unit normals (one per position).
    pub normals: Vec<[f32; 3]>,
    /// Triangle list, counter-clockwise seen from outside.
    pub indices: Vec<u32>,
}

impl MeshGeometry {
    /// A UV sphere of `radius` around the origin with `segments` (≥ 3)
    /// around the z axis and `rings` (≥ 2) from pole to pole.
    pub fn uv_sphere(radius: f32, segments: u32, rings: u32) -> MeshGeometry {
        let segments = segments.max(3);
        let rings = rings.max(2);
        let mut m = MeshGeometry::default();
        for r in 0..=rings {
            let theta = core::f32::consts::PI * r as f32 / rings as f32;
            let (st, ct) = theta.sin_cos();
            for s in 0..=segments {
                let phi = core::f32::consts::TAU * s as f32 / segments as f32;
                let (sp, cp) = phi.sin_cos();
                let n = [st * cp, st * sp, ct];
                m.normals.push(n);
                m.positions
                    .push([n[0] * radius, n[1] * radius, n[2] * radius]);
            }
        }
        let row = segments + 1;
        for r in 0..rings {
            for s in 0..segments {
                let a = r * row + s;
                let b = a + row;
                // Ring r is nearer +z; outward-facing CCW order.
                if r != 0 {
                    m.indices.extend_from_slice(&[a, b, a + 1]);
                }
                if r != rings - 1 {
                    m.indices.extend_from_slice(&[a + 1, b, b + 1]);
                }
            }
        }
        m
    }

    /// A square of side `size` in the z = 0 plane centred on the origin,
    /// facing +z.
    pub fn quad(size: f32) -> MeshGeometry {
        let h = 0.5 * size;
        MeshGeometry {
            positions: vec![[-h, -h, 0.0], [h, -h, 0.0], [h, h, 0.0], [-h, h, 0.0]],
            normals: vec![[0.0, 0.0, 1.0]; 4],
            indices: vec![0, 1, 2, 0, 2, 3],
        }
    }
}

/// Checks a triangle mesh the way every PBR upload does: `positions`
/// non-empty, `normals.len() == positions.len()`, `indices` a non-empty
/// multiple of 3 whose length fits a `u32`, each index `< positions.len()`.
pub(crate) fn validate_mesh(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    indices: &[u32],
) -> Result<(), GpuError> {
    if positions.is_empty() || normals.len() != positions.len() {
        return Err(GpuError::InvalidArgument(format!(
            "mesh: {} positions, {} normals",
            positions.len(),
            normals.len()
        )));
    }
    if indices.is_empty()
        || !indices.len().is_multiple_of(3)
        || indices.iter().any(|&i| i as usize >= positions.len())
        || u32::try_from(indices.len()).is_err()
    {
        return Err(GpuError::InvalidArgument(format!(
            "mesh: {} indices over {} vertices (need a non-empty triangle list in range)",
            indices.len(),
            positions.len()
        )));
    }
    Ok(())
}

/// [`validate_mesh`] plus `uvs.len() == positions.len()`.
pub(crate) fn validate_uv_mesh(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    uvs: &[[f32; 2]],
    indices: &[u32],
) -> Result<(), GpuError> {
    validate_mesh(positions, normals, indices)?;
    if uvs.len() != positions.len() {
        return Err(GpuError::InvalidArgument(format!(
            "mesh: {} positions, {} uvs",
            positions.len(),
            uvs.len()
        )));
    }
    Ok(())
}

type D3 = [f64; 3];

fn d3(v: [f32; 3]) -> D3 {
    [f64::from(v[0]), f64::from(v[1]), f64::from(v[2])]
}
fn sub3(a: D3, b: D3) -> D3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn scale3(a: D3, s: f64) -> D3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
fn dot3(a: D3, b: D3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross3(a: D3, b: D3) -> D3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
fn finite3(a: D3) -> bool {
    a.iter().all(|c| c.is_finite())
}
/// `a / |a|`, or `None` when `a` is zero or not finite (or its length
/// overflows).
fn unit3(a: D3) -> Option<D3> {
    if !finite3(a) {
        return None;
    }
    let len = dot3(a, a).sqrt();
    (len.is_finite() && len > 0.0).then(|| scale3(a, 1.0 / len))
}

/// A unit vector perpendicular to the unit vector `n`, built from `n` alone
/// (the branchless orthonormal basis of Duff et al. 2017, first vector):
/// `+x` for `n = +z`. Used where the UV mapping gives no tangent.
fn fallback_tangent(n: D3) -> D3 {
    let sign = if n[2] < 0.0 { -1.0 } else { 1.0 };
    let a = -1.0 / (sign + n[2]);
    let b = n[0] * n[1] * a;
    let t = [1.0 + sign * n[0] * n[0] * a, sign * b, -sign * n[0]];
    unit3(t).unwrap_or([1.0, 0.0, 0.0])
}

/// Per-vertex tangents `[tx, ty, tz, w]` of a UV-mapped triangle mesh
/// (REQ-VIS-003, REQ-VIS-004: the vertex data that normal-mapped and
/// textured materials need), computed on the CPU without a GPU.
///
/// Inputs are checked like [`PbrRenderer::upload_mesh_data`]
/// (`positions` non-empty, `normals` and `uvs` one per position, `indices` a
/// non-empty multiple of 3, each `< positions.len()`); a violation is a
/// [`GpuError::InvalidArgument`], never a panic.
///
/// # Convention (glTF)
/// * **Tangent** `t`: the direction of increasing `u` on the surface
///   (`∂P/∂u` of the supplied UV mapping). Each triangle's `∂P/∂u` is
///   normalised and accumulated into its three vertices, weighted by the
///   triangle's interior angle at that vertex; the sum is then
///   Gram-Schmidt orthogonalised against the (normalised) vertex normal and
///   normalised: `t = normalize(t − n (n·t))`.
/// * **Handedness** `w ∈ {+1, −1}`: `+1` when `cross(n, t)` points along
///   increasing `v` (the angle-weighted `∂P/∂v` of the supplied UVs, no `v`
///   flip), else `−1`. Shaders reconstruct `bitangent = w · cross(n, t)`.
///
/// A quad in the z = 0 plane facing `+z` with `u` growing along `+x` and
/// `v` along `+y` gets `t = +x`, `w = +1`; reversing `u` gives `t = −x`,
/// `w = −1`.
///
/// # Degenerate input
/// Triangles with zero area, zero UV area or non-finite data contribute
/// nothing. A vertex left without a usable tangent (unreferenced, all
/// incident triangles degenerate, or the tangent parallel to the normal)
/// gets a fixed unit vector perpendicular to its normal, built from the
/// normal alone (`+x` for a `+z` normal), with `w = +1`. A vertex whose
/// normal is zero or not finite is treated as having the normal `+z`
/// (so it gets `[1, 0, 0, 1]`). Every output is finite and unit length.
///
/// # Determinism
/// Triangles are visited in index order and vertices in array order, in
/// `f64` without fused multiply-add; the same input gives the same bits.
///
/// [`PbrRenderer::upload_mesh_data`]: super::PbrRenderer::upload_mesh_data
pub fn generate_tangents(
    positions: &[[f32; 3]],
    normals: &[[f32; 3]],
    uvs: &[[f32; 2]],
    indices: &[u32],
) -> Result<Vec<[f32; 4]>, GpuError> {
    validate_uv_mesh(positions, normals, uvs, indices)?;
    let mut tan = vec![[0.0f64; 3]; positions.len()];
    let mut bit = vec![[0.0f64; 3]; positions.len()];
    for tri in indices.chunks_exact(3) {
        let ids = [tri[0] as usize, tri[1] as usize, tri[2] as usize];
        let p = ids.map(|i| d3(positions[i]));
        let uv = ids.map(|i| [f64::from(uvs[i][0]), f64::from(uvs[i][1])]);
        let e1 = sub3(p[1], p[0]);
        let e2 = sub3(p[2], p[0]);
        let (du1, dv1) = (uv[1][0] - uv[0][0], uv[1][1] - uv[0][1]);
        let (du2, dv2) = (uv[2][0] - uv[0][0], uv[2][1] - uv[0][1]);
        let det = du1 * dv2 - du2 * dv1;
        if !det.is_finite() || det == 0.0 || unit3(cross3(e1, e2)).is_none() {
            continue;
        }
        // ∂P/∂u = (e1 dv2 − e2 dv1) / det and ∂P/∂v = (e2 du1 − e1 du2) /
        // det; only their directions are used, so divide by |·| instead of
        // det (no overflow for tiny det).
        let sign = det.signum();
        let (Some(t), Some(b)) = (
            unit3(sub3(scale3(e1, dv2), scale3(e2, dv1))),
            unit3(sub3(scale3(e2, du1), scale3(e1, du2))),
        ) else {
            continue;
        };
        let (t, b) = (scale3(t, sign), scale3(b, sign));
        for k in 0..3 {
            let (Some(a), Some(c)) = (
                unit3(sub3(p[(k + 1) % 3], p[k])),
                unit3(sub3(p[(k + 2) % 3], p[k])),
            ) else {
                continue;
            };
            let angle = libm::atan2(dot3(cross3(a, c), cross3(a, c)).sqrt(), dot3(a, c));
            if !angle.is_finite() || angle <= 0.0 {
                continue;
            }
            let v = ids[k];
            for j in 0..3 {
                tan[v][j] += t[j] * angle;
                bit[v][j] += b[j] * angle;
            }
        }
    }
    let out = normals
        .iter()
        .zip(tan.iter().zip(&bit))
        .map(|(&n, (&t, &b))| {
            let Some(n) = unit3(d3(n)) else {
                return [1., 0., 0., 1.];
            };
            let ortho = sub3(t, scale3(n, dot3(n, t)));
            let t_len = dot3(t, t).sqrt();
            let o_len = dot3(ortho, ortho).sqrt();
            // A tangent (nearly) parallel to the normal has no usable
            // direction left after orthogonalisation.
            let usable = t_len.is_finite() && o_len.is_finite() && o_len > 1e-6 * t_len;
            let (t, w) = match unit3(ortho).filter(|_| usable) {
                Some(t) => {
                    let w = if dot3(cross3(n, t), b) < 0.0 {
                        -1.0f32
                    } else {
                        1.0
                    };
                    (t, w)
                }
                None => (fallback_tangent(n), 1.0f32),
            };
            [t[0] as f32, t[1] as f32, t[2] as f32, w]
        })
        .collect();
    Ok(out)
}

#[cfg(test)]
mod tests {

    #[test]
    fn review497_invalid_normal_or_flat_triangle_ignores_uv_direction() {
        let uv = [[0., 0.], [1., 0.], [0., 1.]];
        let n = [0., 0., 1.];
        let fallback = [1., 0., 0., 1.];
        let tri = [[0.; 3], [0., 1., 0.], [-1., 0., 0.]];
        for bad in [[0.; 3], [0., f32::NAN, 0.]] {
            let t = generate_tangents(&tri, &[bad, n, n], &uv, &[0, 1, 2]).unwrap();
            assert_eq!(t[0], fallback);
            assert_eq!(t[1], [0., 1., 0., 1.]);
        }
        let line = [[0.; 3], [0., 1., 0.], [0., 2., 0.]];
        assert_eq!(
            generate_tangents(&line, &[n; 3], &uv, &[0, 1, 2]).unwrap(),
            [fallback; 3]
        );
    }

    use super::*;

    fn tri_normal(m: &MeshGeometry, t: &[u32]) -> [f32; 3] {
        let p = |i: u32| m.positions[i as usize];
        let (a, b, c) = (p(t[0]), p(t[1]), p(t[2]));
        let u = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
        let v = [c[0] - a[0], c[1] - a[1], c[2] - a[2]];
        [
            u[1] * v[2] - u[2] * v[1],
            u[2] * v[0] - u[0] * v[2],
            u[0] * v[1] - u[1] * v[0],
        ]
    }

    #[test]
    fn sphere_faces_outward() {
        let m = MeshGeometry::uv_sphere(0.5, 12, 8);
        assert_eq!(m.positions.len(), m.normals.len());
        for t in m.indices.chunks(3) {
            let n = tri_normal(&m, t);
            let c: [f32; 3] = core::array::from_fn(|k| {
                t.iter().map(|&i| m.positions[i as usize][k]).sum::<f32>() / 3.0
            });
            let d = n[0] * c[0] + n[1] * c[1] + n[2] * c[2];
            assert!(d > 0.0, "inward triangle {t:?}");
        }
        let q = MeshGeometry::quad(2.0);
        assert!(tri_normal(&q, &q.indices[..3])[2] > 0.0);
        assert_eq!(MeshGeometry::uv_sphere(1.0, 0, 0).indices.len(), 3 * 3 * 2);
    }

    // ---- generate_tangents (#92 KP-012; REQ-VIS-003, REQ-VIS-004) ----

    fn dotf(a: [f32; 3], b: [f32; 3]) -> f32 {
        a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
    }
    fn xyz(t: [f32; 4]) -> [f32; 3] {
        [t[0], t[1], t[2]]
    }
    fn lenf(a: [f32; 3]) -> f32 {
        dotf(a, a).sqrt()
    }

    /// Asserts finite, unit-length tangents orthogonal to unit normals and
    /// `|w| = 1` for every vertex.
    fn assert_frame(normals: &[[f32; 3]], tangents: &[[f32; 4]]) {
        assert_eq!(normals.len(), tangents.len());
        for (i, (n, t)) in normals.iter().zip(tangents).enumerate() {
            assert!(t.iter().all(|c| c.is_finite()), "vertex {i}: {t:?}");
            assert!((lenf(xyz(*t)) - 1.0).abs() < 1e-4, "vertex {i}: |t| {t:?}");
            assert!(t[3] == 1.0 || t[3] == -1.0, "vertex {i}: w {t:?}");
            if (lenf(*n) - 1.0).abs() < 1e-4 {
                assert!(
                    dotf(*n, xyz(*t)).abs() < 1e-3,
                    "vertex {i}: t·n {t:?} {n:?}"
                );
            }
        }
    }

    fn quad_uvs(q: &MeshGeometry, size: f32, f: impl Fn(f32, f32) -> [f32; 2]) -> Vec<[f32; 2]> {
        q.positions
            .iter()
            .map(|p| f(p[0] / size + 0.5, p[1] / size + 0.5))
            .collect()
    }

    /// REQ-VIS-003 / REQ-VIS-004: a quad facing +z with u along +x and v
    /// along +y has t = +x and w = +1 at every vertex (orthonormal frame).
    #[test]
    fn req_vis_003_004_quad_tangent_is_plus_x_right_handed() {
        let size = 2.0;
        let q = MeshGeometry::quad(size);
        let uvs = quad_uvs(&q, size, |u, v| [u, v]);
        let t = generate_tangents(&q.positions, &q.normals, &uvs, &q.indices).unwrap();
        assert_frame(&q.normals, &t);
        for v in &t {
            assert!((v[0] - 1.0).abs() < 1e-6 && v[1].abs() < 1e-6 && v[2].abs() < 1e-6);
            assert_eq!(v[3], 1.0);
        }
    }

    /// REQ-VIS-003 / REQ-VIS-004: mirrored UVs. Reversing u gives t = −x
    /// and flips the handedness (w = −1, since cross(+z, −x) = −y while v
    /// still grows along +y); reversing v keeps t = +x with w = −1.
    #[test]
    fn req_vis_003_004_mirrored_uv_quad_flips_handedness() {
        let size = 1.0;
        let q = MeshGeometry::quad(size);
        let mirrored_u = quad_uvs(&q, size, |u, v| [1.0 - u, v]);
        let t = generate_tangents(&q.positions, &q.normals, &mirrored_u, &q.indices).unwrap();
        assert_frame(&q.normals, &t);
        for v in &t {
            assert!((v[0] + 1.0).abs() < 1e-6 && v[1].abs() < 1e-6 && v[2].abs() < 1e-6);
            assert_eq!(v[3], -1.0);
        }
        let mirrored_v = quad_uvs(&q, size, |u, v| [u, 1.0 - v]);
        let t = generate_tangents(&q.positions, &q.normals, &mirrored_v, &q.indices).unwrap();
        for v in &t {
            assert!((v[0] - 1.0).abs() < 1e-6);
            assert_eq!(v[3], -1.0);
        }
    }

    fn sphere_uvs(segments: u32, rings: u32) -> Vec<[f32; 2]> {
        let mut uvs = Vec::new();
        for r in 0..=rings {
            for s in 0..=segments {
                uvs.push([s as f32 / segments as f32, r as f32 / rings as f32]);
            }
        }
        uvs
    }

    /// REQ-VIS-003 / REQ-VIS-004: on a UV sphere (u = s/segments, v =
    /// r/rings, v growing toward −z) every non-pole tangent is unit,
    /// orthogonal to the normal, along ∂P/∂u (increasing azimuth) with
    /// |t·∂P/∂u|/|∂P/∂u| > 0.999, and w = −1 (cross(n, t) points to +z,
    /// against increasing v). Pole vertices are finite, unit and orthogonal.
    #[test]
    fn req_vis_003_004_uv_sphere_tangents_follow_dp_du() {
        let (segments, rings) = (128, 64);
        let m = MeshGeometry::uv_sphere(0.5, segments, rings);
        let uvs = sphere_uvs(segments, rings);
        let t = generate_tangents(&m.positions, &m.normals, &uvs, &m.indices).unwrap();
        assert_frame(&m.normals, &t);
        let row = segments + 1;
        for r in 1..rings {
            for s in 0..=segments {
                let i = (r * row + s) as usize;
                let phi = core::f32::consts::TAU * s as f32 / segments as f32;
                let dpdu = [-phi.sin(), phi.cos(), 0.0];
                let along = dotf(xyz(t[i]), dpdu) / lenf(dpdu);
                assert!(along > 0.999, "r {r} s {s}: t·∂P/∂u = {along}");
                assert_eq!(t[i][3], -1.0, "r {r} s {s}: w");
            }
        }
        // The equator, explicitly.
        let eq = (rings / 2 * row) as usize;
        assert!((t[eq][1] - 1.0).abs() < 1e-3, "{:?}", t[eq]);
        assert_eq!(t[eq][3], -1.0);
    }

    /// REQ-VIS-003 / REQ-VIS-004: on a coarse sphere every interior
    /// (non-seam, non-pole) vertex still meets the 0.999 bound, and the
    /// default sphere's poles stay finite and orthogonal.
    #[test]
    fn req_vis_003_004_coarse_sphere_interior_and_poles() {
        let (segments, rings) = (12, 8);
        let m = MeshGeometry::uv_sphere(1.0, segments, rings);
        let uvs = sphere_uvs(segments, rings);
        let t = generate_tangents(&m.positions, &m.normals, &uvs, &m.indices).unwrap();
        assert_frame(&m.normals, &t);
        let row = segments + 1;
        for r in 1..rings {
            for s in 1..segments {
                let i = (r * row + s) as usize;
                let phi = core::f32::consts::TAU * s as f32 / segments as f32;
                let along = dotf(xyz(t[i]), [-phi.sin(), phi.cos(), 0.0]);
                assert!(along > 0.999, "r {r} s {s}: {along}");
            }
        }
    }

    /// REQ-VIS-003 / REQ-VIS-004: degenerate input never yields NaN. A
    /// zero-UV-area triangle, a zero-area triangle, an unreferenced vertex,
    /// zero / NaN normals and a NaN position all give finite unit tangents
    /// perpendicular to the (valid) normal, using the fallback (`+x` for a
    /// `+z` normal) with w = +1 where no UV tangent exists.
    #[test]
    fn req_vis_003_004_degenerate_input_falls_back() {
        let positions = [
            [0.0, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            // Zero-area triangle 3, 4, 5 (collinear).
            [0.0, 0.0, 1.0],
            [1.0, 0.0, 1.0],
            [2.0, 0.0, 1.0],
            // Unreferenced.
            [5.0, 5.0, 5.0],
            // Triangle 7, 8, 9 with a NaN position.
            [f32::NAN, 0.0, 0.0],
            [1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
        ];
        let normals = [
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, -1.0],
            [f32::NAN, 0.0, 1.0],
            [1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0],
            [0.0, 0.0, f32::INFINITY],
            [0.6, 0.0, 0.8],
        ];
        // Triangle 0 has all three UVs equal (zero UV area).
        let uvs = [[0.5, 0.5]; 10];
        let mut uvs = uvs.to_vec();
        uvs[3] = [0.0, 0.0];
        uvs[4] = [1.0, 0.0];
        uvs[5] = [0.0, 1.0];
        let indices = [0, 1, 2, 3, 4, 5, 7, 8, 9];
        let t = generate_tangents(&positions, &normals, &uvs, &indices).unwrap();
        assert_frame(&normals, &t);
        assert_eq!(t[0], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(t[1], [1.0, 0.0, 0.0, 1.0]);
        // Zero / non-finite normals are treated as +z.
        assert_eq!(t[2], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(t[5], [1.0, 0.0, 0.0, 1.0]);
        assert_eq!(t[8], [1.0, 0.0, 0.0, 1.0]);
        // −z and +x normals: perpendicular fallbacks.
        assert!(dotf(xyz(t[4]), [0.0, 0.0, -1.0]).abs() < 1e-6);
        assert!(dotf(xyz(t[6]), [1.0, 0.0, 0.0]).abs() < 1e-6);
        assert!(t.iter().all(|v| v[3] == 1.0));
    }

    /// The fallback is unit and perpendicular for normals all over the
    /// sphere, including the −z branch and the axes.
    #[test]
    fn fallback_tangent_is_perpendicular_unit() {
        let mut normals = vec![
            [0.0, 0.0, 1.0],
            [0.0, 0.0, -1.0],
            [1.0, 0.0, 0.0],
            [-1.0, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            [0.0, 0.0, -0.0],
        ];
        for k in 0..64 {
            let a = k as f64 * 0.7;
            let z = (k as f64 / 32.0) - 1.0;
            let r = (1.0 - z * z).max(0.0).sqrt();
            normals.push([(r * a.cos()) as f32, (r * a.sin()) as f32, z as f32]);
        }
        for n in normals {
            let nd = unit3(d3(n)).unwrap_or([0.0, 0.0, 1.0]);
            let t = fallback_tangent(nd);
            assert!((dot3(t, t).sqrt() - 1.0).abs() < 1e-12, "{n:?}");
            assert!(dot3(t, nd).abs() < 1e-12, "{n:?}");
        }
        assert_eq!(fallback_tangent([0.0, 0.0, 1.0]), [1.0, 0.0, 0.0]);
    }

    /// REQ-VIS-003 / REQ-VIS-004 (R11): malformed meshes are errors, never
    /// panics: length mismatches, empty input, out-of-range indices and
    /// non-triangle index counts.
    #[test]
    fn req_vis_003_004_bad_shapes_are_errors() {
        let q = MeshGeometry::quad(1.0);
        let uvs = vec![[0.0f32; 2]; 4];
        let bad = |p: &[[f32; 3]], n: &[[f32; 3]], uv: &[[f32; 2]], i: &[u32]| {
            matches!(
                generate_tangents(p, n, uv, i),
                Err(GpuError::InvalidArgument(_))
            )
        };
        assert!(bad(&q.positions, &q.normals, &uvs[..3], &q.indices));
        assert!(bad(&q.positions, &q.normals, &[[0.0; 2]; 5], &q.indices));
        assert!(bad(&q.positions, &q.normals[..3], &uvs, &q.indices));
        assert!(bad(&[], &[], &[], &[0, 0, 0]));
        assert!(bad(&q.positions, &q.normals, &uvs, &[]));
        assert!(bad(&q.positions, &q.normals, &uvs, &[0, 1]));
        assert!(bad(&q.positions, &q.normals, &uvs, &[0, 1, 4]));
        assert!(bad(&q.positions, &q.normals, &uvs, &[0, 1, u32::MAX]));
        assert!(generate_tangents(&q.positions, &q.normals, &uvs, &q.indices).is_ok());
        assert!(validate_mesh(&q.positions, &q.normals, &q.indices).is_ok());
    }

    /// Same input, same bits (R3).
    #[test]
    fn req_vis_003_004_tangents_are_bit_deterministic() {
        let m = MeshGeometry::uv_sphere(0.3, 17, 9);
        let uvs = sphere_uvs(17, 9);
        let a = generate_tangents(&m.positions, &m.normals, &uvs, &m.indices).unwrap();
        let b = generate_tangents(&m.positions, &m.normals, &uvs, &m.indices).unwrap();
        let bits = |v: &[[f32; 4]]| v.iter().flatten().map(|c| c.to_bits()).collect::<Vec<_>>();
        assert_eq!(bits(&a), bits(&b));
    }

    mod props {
        use super::super::*;
        use super::assert_frame;
        use proptest::prelude::*;

        /// A small random mesh: (positions, normals, uvs, indices).
        type Mesh = (Vec<[f32; 3]>, Vec<[f32; 3]>, Vec<[f32; 2]>, Vec<u32>);

        fn unit_or_raw(v: [f32; 3]) -> [f32; 3] {
            let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
            if l > 1e-3 {
                [v[0] / l, v[1] / l, v[2] / l]
            } else {
                v
            }
        }

        fn mesh(coord: impl Strategy<Value = f32> + Clone) -> impl Strategy<Value = Mesh> {
            (3usize..12).prop_flat_map(move |n| {
                (
                    prop::collection::vec([coord.clone(), coord.clone(), coord.clone()], n),
                    prop::collection::vec([coord.clone(), coord.clone(), coord.clone()], n),
                    // Few distinct UV values, so zero-UV-area triangles occur.
                    prop::collection::vec([0u8..4, 0u8..4], n),
                    prop::collection::vec([0..n as u32, 0..n as u32, 0..n as u32], 1..10),
                )
                    .prop_map(|(p, nrm, uv, tris)| {
                        (
                            p,
                            nrm.into_iter().map(unit_or_raw).collect(),
                            uv.into_iter()
                                .map(|[u, v]| [f32::from(u) * 0.25, f32::from(v) * 0.5])
                                .collect(),
                            tris.into_iter().flatten().collect(),
                        )
                    })
            })
        }

        proptest! {
            /// REQ-VIS-003 / REQ-VIS-004: for random small meshes with random
            /// UVs every tangent is finite and unit, orthogonal to its (unit)
            /// normal, |w| = 1, and two calls give the same bits.
            #[test]
            fn req_vis_003_004_random_meshes_give_orthonormal_tangents(
                (p, n, uv, idx) in mesh(-1.0f32..1.0)
            ) {
                let a = generate_tangents(&p, &n, &uv, &idx).unwrap();
                assert_frame(&n, &a);
                let b = generate_tangents(&p, &n, &uv, &idx).unwrap();
                let bits = |v: &[[f32; 4]]| v.iter().flatten().map(|c| c.to_bits()).collect::<Vec<_>>();
                prop_assert_eq!(bits(&a), bits(&b));
            }

            /// R11: arbitrary f32 bit patterns (NaN, infinities, huge and
            /// subnormal values) never panic and never produce a
            /// non-finite or non-unit tangent.
            #[test]
            fn req_vis_003_004_arbitrary_floats_stay_finite(
                (p, n, mut uv, idx) in mesh(any::<f32>()),
                raw_uv in prop::collection::vec(any::<[f32; 2]>(), 12),
            ) {
                for (dst, src) in uv.iter_mut().zip(&raw_uv) {
                    *dst = *src;
                }
                let t = generate_tangents(&p, &n, &uv, &idx).unwrap();
                for v in &t {
                    prop_assert!(v.iter().all(|c| c.is_finite()), "{:?}", v);
                    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
                    prop_assert!((l - 1.0).abs() < 1e-4, "{:?}", v);
                    prop_assert!(v[3] == 1.0 || v[3] == -1.0);
                }
            }
        }
    }
}
