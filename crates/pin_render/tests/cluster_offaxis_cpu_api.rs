//! Independent tests for #397 (KP-171), REQ-CAM-004 (SPEC §7.2): the new
//! `ClusterGrid::from_projection(dims, &proj, near, far)` constructor. Kept apart from
//! `cluster_offaxis_cpu.rs` because it does not exist on the unfixed base commit.

use pin_render::pbr::math::PbrCamera;
use pin_render::pbr::{
    ClusterAssignment, ClusterGrid, DEFAULT_CLUSTER_DIMS, MAX_LIGHTS, PointLight, assign_lights,
};

const SHIFTS: [[f32; 2]; 8] = [
    [0.0, 0.0],
    [0.5, 0.0],
    [-0.5, 0.0],
    [0.0, 0.5],
    [0.0, -0.5],
    [0.4, -0.3],
    [-0.7, 0.6],
    [0.9, -0.9],
];

fn cabinet(aspect: f32, shift: [f32; 2]) -> PbrCamera {
    let mut cam = PbrCamera::look_at(
        [0.0, 0.0, 1.0],
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        1.0,
        aspect,
        0.1,
        3.0,
    );
    cam.proj[2][0] = shift[0];
    cam.proj[2][1] = shift[1];
    cam
}

/// REQ-CAM-004: `from_projection(DEFAULT_CLUSTER_DIMS, &cam.proj, near, far)` gives the
/// same grid (every `cluster_box`) as `for_camera(&cam)`.
#[test]
fn req_cam_004_from_projection_equals_for_camera() {
    for aspect in [9.0f32 / 16.0, 16.0 / 9.0, 1.0] {
        for shift in SHIFTS {
            let cam = cabinet(aspect, shift);
            let a = ClusterGrid::for_camera(&cam);
            let b =
                ClusterGrid::from_projection(DEFAULT_CLUSTER_DIMS, &cam.proj, cam.near, cam.far);
            assert_eq!(a.dims(), b.dims());
            assert_eq!(a.cluster_count(), b.cluster_count());
            assert_eq!(a.near(), b.near());
            assert_eq!(a.far(), b.far());
            for i in 0..a.cluster_count() {
                // Same boxes up to float rounding (1e-6 relative): the two paths may
                // associate the arithmetic differently (observed 1 ulp at zero shift).
                match (a.cluster_box(i), b.cluster_box(i)) {
                    (Some(x), Some(y)) => {
                        for k in 0..6 {
                            let tol = 1e-6 * x[k].abs().max(y[k].abs()) + 1e-9;
                            assert!(
                                (x[k] - y[k]).abs() <= tol,
                                "cluster {i} component {k}, aspect {aspect}, shift {shift:?}: {} vs {}",
                                x[k],
                                y[k]
                            );
                        }
                    }
                    (None, None) => {}
                    other => panic!("cluster {i}: box presence differs {other:?}"),
                }
            }
        }
    }
}

/// REQ-CAM-004: a shifted projection really changes the boxes (the constructor is not
/// ignoring the shift): the boxes of a shifted grid differ from the symmetric one by the
/// shift, `x -> x + d * sx / a`, `y -> y + d * sy / b`, at the near face of slice 0.
#[test]
fn req_cam_004_from_projection_boxes_are_displaced_by_the_shift() {
    let sym = cabinet(16.0 / 9.0, [0.0, 0.0]);
    let off = cabinet(16.0 / 9.0, [0.4, -0.3]);
    let g0 = ClusterGrid::from_projection(DEFAULT_CLUSTER_DIMS, &sym.proj, sym.near, sym.far);
    let g1 = ClusterGrid::from_projection(DEFAULT_CLUSTER_DIMS, &off.proj, off.near, off.far);
    let (a, b) = (sym.proj[0][0], sym.proj[1][1]);
    let (b0, b1) = (g0.cluster_box(0).unwrap(), g1.cluster_box(0).unwrap());
    // Same depth range (the depth slicing is unchanged).
    assert!((b0[2] - b1[2]).abs() <= 1e-6 && (b0[5] - b1[5]).abs() <= 1e-6);
    // The bottom-left tile's near-face min corner moves by d * s / a (x) and d * s / b (y)
    // (a box is the AABB of the tile's 8 corners; the min x/y corner is at the near or far
    // face depending on sign, so test against both depths).
    let (n, f) = (b0[5].abs().min(b0[2].abs()), b0[5].abs().max(b0[2].abs()));
    let exp_x = [n * 0.4 / a, f * 0.4 / a];
    let dx = b1[0] - b0[0];
    assert!(
        exp_x
            .iter()
            .any(|e| (dx - e).abs() <= 1e-3 * e.abs().max(1.0)),
        "min x moved by {dx}, expected one of {exp_x:?}"
    );
    let exp_y = [-n * 0.3 / b, -f * 0.3 / b];
    let dy = b1[1] - b0[1];
    assert!(
        exp_y
            .iter()
            .any(|e| (dy - e).abs() <= 1e-3 * e.abs().max(1.0)),
        "min y moved by {dy}, expected one of {exp_y:?}"
    );
}

/// REQ-CAM-004: degenerate projection entries give a finite grid from `from_projection`
/// and never panic, also through `assign_lights`.
#[test]
fn req_cam_004_from_projection_degenerate_input_does_not_panic() {
    let base = cabinet(16.0 / 9.0, [0.4, -0.3]);
    type Edit = (usize, usize, f32);
    let cases: [(&str, [Edit; 2]); 8] = [
        ("shift x NaN", [(2, 0, f32::NAN), (2, 1, 0.1)]),
        ("shift y inf", [(2, 1, f32::INFINITY), (2, 0, 0.1)]),
        ("a == 0", [(0, 0, 0.0), (2, 0, 0.1)]),
        ("a < 0", [(0, 0, -2.0), (2, 0, 0.1)]),
        ("a NaN", [(0, 0, f32::NAN), (2, 0, 0.1)]),
        ("b == 0", [(1, 1, 0.0), (2, 0, 0.1)]),
        ("b -inf", [(1, 1, f32::NEG_INFINITY), (2, 0, 0.1)]),
        ("b NaN", [(1, 1, f32::NAN), (2, 0, 0.1)]),
    ];
    for (name, edits) in cases {
        let mut cam = base;
        for (c, r, v) in edits {
            cam.proj[c][r] = v;
        }
        let grid = ClusterGrid::from_projection(DEFAULT_CLUSTER_DIMS, &cam.proj, cam.near, cam.far);
        assert!(grid.cluster_count() > 0, "{name}");
        for i in 0..grid.cluster_count() {
            if let Some(b) = grid.cluster_box(i) {
                assert!(b.iter().all(|v| v.is_finite()), "{name}: cluster {i} {b:?}");
            }
        }
        let mut out = ClusterAssignment::new();
        assign_lights(
            &grid,
            &cam.view,
            &[PointLight::new([0.0; 3], [1.0; 3], 1.0, 0.5)],
            &mut out,
        );
        for c in 0..grid.cluster_count() {
            assert!(out.lights_of(c).len() <= MAX_LIGHTS, "{name}");
        }
    }
    // Degenerate near / far must not panic either.
    for (n, f) in [
        (0.0, 1.0),
        (1.0, 1.0),
        (2.0, 1.0),
        (f32::NAN, 5.0),
        (0.1, f32::INFINITY),
    ] {
        let g = ClusterGrid::from_projection(DEFAULT_CLUSTER_DIMS, &base.proj, n, f);
        for i in 0..g.cluster_count() {
            if let Some(b) = g.cluster_box(i) {
                assert!(b.iter().all(|v| v.is_finite()), "near {n} far {f}: {b:?}");
            }
        }
    }
}
