//! KP-012 / #92 Independent Tester spec tests (GPU-free): CPU tangent generation
//! `pin_render::pbr::generate_tangents`. REQ-VIS-003 (UV vertex data path) and
//! REQ-VIS-004 (tangent / material readiness), docs/SPEC.md section 7.4.
#![allow(clippy::needless_range_loop)]

use std::f32::consts::PI;

use pin_render::gpu::GpuError;
use pin_render::pbr::{MeshGeometry, generate_tangents};
use proptest::prelude::*;

type V3 = [f32; 3];

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn len(a: V3) -> f32 {
    dot(a, a).sqrt()
}
fn norm(a: V3) -> V3 {
    let l = len(a);
    [a[0] / l, a[1] / l, a[2] / l]
}
fn xyz(t: [f32; 4]) -> V3 {
    [t[0], t[1], t[2]]
}
fn all_finite(t: &[[f32; 4]]) -> bool {
    t.iter().all(|v| v.iter().all(|c| c.is_finite()))
}

fn quad_case(s: f32, flip_u: bool) -> (Vec<[f32; 4]>, Vec<V3>) {
    let g = MeshGeometry::quad(s);
    let uvs: Vec<[f32; 2]> = g
        .positions
        .iter()
        .map(|p| {
            let u = p[0] / s + 0.5;
            [if flip_u { 1.0 - u } else { u }, p[1] / s + 0.5]
        })
        .collect();
    let t = generate_tangents(&g.positions, &g.normals, &uvs, &g.indices).expect("quad tangents");
    (t, g.normals.clone())
}

/// REQ-VIS-004: UV quad has t = +x and handedness +1, for several sizes.
#[test]
fn req_vis_004_quad_tangent_is_plus_x_with_positive_handedness() {
    for s in [0.01f32, 0.5, 1.0, 2.5, 100.0] {
        let (t, n) = quad_case(s, false);
        assert_eq!(t.len(), n.len());
        for (tv, nv) in t.iter().zip(&n) {
            assert!(all_finite(&[*tv]));
            let tt = xyz(*tv);
            assert!((tt[0] - 1.0).abs() < 1e-4, "s={s} t={tt:?}");
            assert!(tt[1].abs() < 1e-4 && tt[2].abs() < 1e-4, "s={s} t={tt:?}");
            assert!((len(tt) - 1.0).abs() < 1e-4);
            assert!(dot(tt, *nv).abs() < 1e-3);
            assert_eq!(tv[3], 1.0, "s={s}");
        }
    }
}

/// REQ-VIS-004: reversed u gives t = -x and w = -1 so that w*cross(n,t) still follows +v.
#[test]
fn req_vis_004_quad_reversed_u_flips_tangent_and_handedness() {
    for s in [0.1f32, 1.0, 3.0] {
        let (t, n) = quad_case(s, true);
        for (tv, nv) in t.iter().zip(&n) {
            let tt = xyz(*tv);
            assert!((tt[0] + 1.0).abs() < 1e-4, "t={tt:?}");
            assert!(tt[1].abs() < 1e-4 && tt[2].abs() < 1e-4);
            assert_eq!(tv[3], -1.0);
            // bitangent = w * cross(n, t) must point along +y (increasing v).
            let c = [
                nv[1] * tt[2] - nv[2] * tt[1],
                nv[2] * tt[0] - nv[0] * tt[2],
                nv[0] * tt[1] - nv[1] * tt[0],
            ];
            assert!(tv[3] * c[1] > 0.99);
        }
    }
}

fn sphere_check(segments: u32, rings: u32, r: f32, strict_dir: bool) {
    let g = MeshGeometry::uv_sphere(r, segments, rings);
    let mut uvs = Vec::new();
    for ring in 0..=rings {
        for seg in 0..=segments {
            uvs.push([seg as f32 / segments as f32, ring as f32 / rings as f32]);
        }
    }
    assert_eq!(uvs.len(), g.positions.len());
    let t = generate_tangents(&g.positions, &g.normals, &uvs, &g.indices).expect("sphere");
    assert_eq!(t.len(), g.positions.len());
    assert!(all_finite(&t));
    for ring in 0..=rings {
        for seg in 0..=segments {
            let i = (ring * (segments + 1) + seg) as usize;
            let tt = xyz(t[i]);
            let n = g.normals[i];
            assert!(
                (len(tt) - 1.0).abs() < 1e-4,
                "({ring},{seg}) |t|={}",
                len(tt)
            );
            assert!(dot(tt, n).abs() < 1e-3, "({ring},{seg}) t.n={}", dot(tt, n));
            assert_eq!(t[i][3].abs(), 1.0, "({ring},{seg}) w");
            if ring == 0 || ring == rings {
                continue;
            }
            assert_eq!(t[i][3], -1.0, "({ring},{seg}) handedness");
            if strict_dir {
                let phi = 2.0 * PI * seg as f32 / segments as f32;
                let d = norm([-phi.sin(), phi.cos(), 0.0]);
                let c = dot(tt, d).abs();
                assert!(c > 0.999, "({ring},{seg}) |t.dPdu|={c}");
            }
        }
    }
}

/// REQ-VIS-004: UV sphere tangents are orthonormal, aligned with dP/du (> 0.999) and have
/// w = -1 at every non-pole vertex; at fine tessellation, over several radii.
#[test]
fn req_vis_004_sphere_tangents_align_with_dp_du() {
    for (segs, rings, r) in [(128u32, 32u32, 1.0f32), (160, 64, 0.0135), (200, 48, 4.0)] {
        sphere_check(segs, rings, r, true);
    }
}

/// REQ-VIS-004: unit length, orthogonality and w = -1 hold for coarse tessellations too
/// (direction is not asserted here since faceting dominates).
#[test]
fn req_vis_004_sphere_tangents_orthonormal_across_tessellations() {
    for segs in [3u32, 4, 7, 16, 33] {
        for rings in [2u32, 3, 5, 12] {
            sphere_check(segs, rings, 1.0, false);
        }
    }
}

/// REQ-VIS-003: invalid arguments are rejected with `GpuError::InvalidArgument`.
#[test]
fn req_vis_003_invalid_arguments_return_invalid_argument() {
    let p = [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let n = [[0.0f32, 0.0, 1.0]; 3];
    let uv = [[0.0f32, 0.0], [1.0, 0.0], [0.0, 1.0]];
    let idx = [0u32, 1, 2];
    assert!(generate_tangents(&p, &n, &uv, &idx).is_ok());
    let cases: Vec<Result<Vec<[f32; 4]>, GpuError>> = vec![
        generate_tangents(&[], &[], &[], &idx),
        generate_tangents(&p, &n[..2], &uv, &idx),
        generate_tangents(&p, &n, &uv[..2], &idx),
        generate_tangents(&p, &n, &uv, &[]),
        generate_tangents(&p, &n, &uv, &[0, 1]),
        generate_tangents(&p, &n, &uv, &[0, 1, 2, 0]),
        generate_tangents(&p, &n, &uv, &[0, 1, 3]),
        generate_tangents(&p, &n, &uv, &[0, 1, u32::MAX]),
    ];
    for (i, c) in cases.iter().enumerate() {
        assert!(
            matches!(c, Err(GpuError::InvalidArgument(_))),
            "case {i} should be InvalidArgument"
        );
    }
}

/// REQ-VIS-004: degenerate input stays finite, unit tangent for valid normals.
#[test]
fn req_vis_004_degenerate_input_is_finite_and_unit() {
    let n = [0.0f32, 0.0, 1.0];
    let tri = [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    // All UVs equal.
    let t = generate_tangents(&tri, &[n; 3], &[[0.3, 0.7]; 3], &[0, 1, 2]).unwrap();
    assert!(all_finite(&t));
    for v in &t {
        assert!((len(xyz(*v)) - 1.0).abs() < 1e-4);
        assert!(dot(xyz(*v), n).abs() < 1e-3);
        assert_eq!(v[3].abs(), 1.0);
    }
    // Zero geometric area (collinear and fully coincident).
    for p in [
        [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [2.0, 0.0, 0.0]],
        [[0.5f32, 0.5, 0.5]; 3],
    ] {
        let t = generate_tangents(
            &p,
            &[n; 3],
            &[[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            &[0, 1, 2],
        )
        .unwrap();
        assert!(all_finite(&t));
        for v in &t {
            assert!((len(xyz(*v)) - 1.0).abs() < 1e-4);
            assert!(dot(xyz(*v), n).abs() < 1e-3);
        }
    }
    // Unreferenced vertex.
    let p4 = [tri[0], tri[1], tri[2], [5.0, 5.0, 5.0]];
    let n4 = [n; 4];
    let uv4 = [[0.0, 0.0], [1.0, 0.0], [0.0, 1.0], [0.5, 0.5]];
    let t = generate_tangents(&p4, &n4, &uv4, &[0, 1, 2]).unwrap();
    assert_eq!(t.len(), 4);
    assert!(all_finite(&t));
    assert!((len(xyz(t[3])) - 1.0).abs() < 1e-4);
    assert!(dot(xyz(t[3]), n).abs() < 1e-3);
    // Zero-length and NaN normals: finite only.
    for bad in [[0.0f32; 3], [f32::NAN; 3], [f32::INFINITY, 0.0, 0.0]] {
        let t = generate_tangents(
            &tri,
            &[bad, n, n],
            &[[0.0, 0.0], [1.0, 0.0], [0.0, 1.0]],
            &[0, 1, 2],
        );
        if let Ok(t) = t {
            assert!(all_finite(&t), "bad normal {bad:?} gave {t:?}");
            for v in &t[1..] {
                assert!((len(xyz(*v)) - 1.0).abs() < 1e-4);
            }
        }
    }
}

/// REQ-VIS-004 / R3: identical input gives bit-identical output.
#[test]
fn req_vis_004_deterministic_bit_identical() {
    let g = MeshGeometry::uv_sphere(1.0, 24, 12);
    let uvs: Vec<[f32; 2]> = g
        .positions
        .iter()
        .map(|p| [p[0] * 0.5 + 0.5, p[1] * 0.5 + 0.5])
        .collect();
    let a = generate_tangents(&g.positions, &g.normals, &uvs, &g.indices).unwrap();
    let b = generate_tangents(&g.positions, &g.normals, &uvs, &g.indices).unwrap();
    for (x, y) in a.iter().zip(&b) {
        for c in 0..4 {
            assert_eq!(x[c].to_bits(), y[c].to_bits());
        }
    }
}

fn unit_vec() -> impl Strategy<Value = V3> {
    (-1.0f32..1.0, -1.0f32..1.0, -1.0f32..1.0)
        .prop_filter("non-tiny", |(x, y, z)| (x * x + y * y + z * z).sqrt() > 0.1)
        .prop_map(|(x, y, z)| norm([x, y, z]))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// REQ-VIS-004: random valid small meshes give finite, unit, orthogonal tangents, |w| = 1.
    #[test]
    fn req_vis_004_random_valid_meshes_orthonormal(
        verts in prop::collection::vec(
            ((-1.0f32..1.0, -1.0f32..1.0, -1.0f32..1.0), unit_vec(), (0.0f32..1.0, 0.0f32..1.0)),
            3..12,
        ),
        tri_seed in prop::collection::vec(0u32..1000, 3..30),
    ) {
        let positions: Vec<V3> = verts.iter().map(|v| [v.0.0, v.0.1, v.0.2]).collect();
        let normals: Vec<V3> = verts.iter().map(|v| v.1).collect();
        let uvs: Vec<[f32; 2]> = verts.iter().map(|v| [v.2.0, v.2.1]).collect();
        let nv = positions.len() as u32;
        let mut indices: Vec<u32> = tri_seed.iter().map(|s| s % nv).collect();
        indices.truncate(indices.len() / 3 * 3);
        let t = generate_tangents(&positions, &normals, &uvs, &indices).unwrap();
        prop_assert_eq!(t.len(), positions.len());
        for (v, n) in t.iter().zip(&normals) {
            prop_assert!(v.iter().all(|c| c.is_finite()));
            prop_assert!((len(xyz(*v)) - 1.0).abs() < 1e-4);
            prop_assert!(dot(xyz(*v), *n).abs() < 1e-3);
            prop_assert_eq!(v[3].abs(), 1.0);
        }
    }

    /// REQ-VIS-003 / R11: arbitrary bit patterns never panic; Ok results are finite.
    #[test]
    fn req_vis_003_hostile_bytes_never_panic(
        p in prop::collection::vec(any::<[u32; 3]>(), 0..8),
        n in prop::collection::vec(any::<[u32; 3]>(), 0..8),
        uv in prop::collection::vec(any::<[u32; 2]>(), 0..8),
        idx in prop::collection::vec(prop_oneof![0u32..8, any::<u32>()], 0..18),
        same_len in any::<bool>(),
    ) {
        let f3 = |v: &Vec<[u32; 3]>| v.iter().map(|a| a.map(f32::from_bits)).collect::<Vec<V3>>();
        let positions = f3(&p);
        let mut normals = f3(&n);
        let mut uvs: Vec<[f32; 2]> = uv.iter().map(|a| a.map(f32::from_bits)).collect();
        if same_len {
            normals.resize(positions.len(), [0.0, 0.0, 1.0]);
            uvs.resize(positions.len(), [0.0, 0.0]);
        }
        if let Ok(t) = generate_tangents(&positions, &normals, &uvs, &idx) {
            prop_assert_eq!(t.len(), positions.len());
            prop_assert!(all_finite(&t));
        }
    }
}
