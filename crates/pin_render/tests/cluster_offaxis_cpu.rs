//! Independent CPU tests for #397 (KP-171), REQ-CAM-004 (SPEC §7.2) lighting half: the
//! clustered-lighting grid follows the actual (off-axis) projection.
//!
//! The Cabinet preset builds `PbrCamera::look_at(..)` and then overwrites
//! `proj[2][0]` / `proj[2][1]` with the off-axis shift, so `camera.proj` is the truth and
//! `fov_y` / `aspect` only describe the symmetric part. For `a = proj[0][0]`,
//! `b = proj[1][1]`, shifts `sx`, `sy` and view depth `d = -z`:
//! `ndc_x = a x / d - sx`, `ndc_y = b y / d - sy`. These tests project with the matrix
//! themselves (never through the grid) and compare against `ClusterGrid`.
//!
//! Tile convention (index = x + dims[0] * (y + dims[1] * z)): tile x = 0 is on the left,
//! tile y = 0 at the bottom, slice 0 nearest.

#![allow(clippy::needless_range_loop)]

use pin_render::pbr::math::{Mat4, PbrCamera};
use pin_render::pbr::{
    ClusterAssignment, ClusterGrid, DEFAULT_CLUSTER_DIMS, MAX_LIGHTS, PointLight, assign_lights,
};
use proptest::prelude::*;

/// The shifts the brief names (REQ-CAM-004), zero included.
const SHIFTS: [[f32; 2]; 10] = [
    [0.0, 0.0],
    [0.5, 0.0],
    [-0.5, 0.0],
    [0.0, 0.5],
    [0.0, -0.5],
    [0.4, -0.3],
    [-0.7, 0.6],
    [0.9, 0.0],
    [0.0, 0.9],
    [-0.3, -0.8],
];

const ASPECTS: [f32; 2] = [9.0 / 16.0, 16.0 / 9.0];
const FOVS: [f32; 3] = [0.6, 1.0, 1.3];
const PLANES: [(f32, f32); 3] = [(0.1, 3.0), (0.05, 10.0), (0.2, 2.0)];

fn cabinet_camera(
    eye: [f32; 3],
    target: [f32; 3],
    fov_y: f32,
    aspect: f32,
    near: f32,
    far: f32,
    shift: [f32; 2],
) -> PbrCamera {
    let mut cam = PbrCamera::look_at(eye, target, [0.0, 1.0, 0.0], fov_y, aspect, near, far);
    cam.proj[2][0] = shift[0];
    cam.proj[2][1] = shift[1];
    cam
}

fn std_camera(shift_i: usize, asp_i: usize, fov_i: usize, pl_i: usize, eye_h: f32) -> PbrCamera {
    let (near, far) = PLANES[pl_i % PLANES.len()];
    cabinet_camera(
        [0.1, -0.2, eye_h],
        [0.0, 0.0, 0.0],
        FOVS[fov_i % FOVS.len()],
        ASPECTS[asp_i % ASPECTS.len()],
        near,
        far,
        SHIFTS[shift_i % SHIFTS.len()],
    )
}

/// Clip-space projection of a view-space point with the camera's own matrix
/// (column-major `m[column][row]`); returns `(ndc_x, ndc_y, depth)`.
fn project(proj: &Mat4, p: [f32; 3]) -> Option<(f32, f32, f32)> {
    let row = |r: usize| proj[0][r] * p[0] + proj[1][r] * p[1] + proj[2][r] * p[2] + proj[3][r];
    let w = row(3);
    if w <= 0.0 {
        return None;
    }
    Some((row(0) / w, row(1) / w, -p[2]))
}

/// A view-space point at depth `d` whose projected NDC is (`nx`, `ny`), derived from the
/// matrix entries `a`, `b`, `sx`, `sy`. Tests re-project it with [`project`] before use.
fn view_point(cam: &PbrCamera, nx: f32, ny: f32, d: f32) -> [f32; 3] {
    let a = cam.proj[0][0];
    let b = cam.proj[1][1];
    let sx = cam.proj[2][0];
    let sy = cam.proj[2][1];
    [d * (nx + sx) / a, d * (ny + sy) / b, -d]
}

/// Rigid inverse of a view matrix applied to a view-space point (view -> world).
fn view_to_world(view: &Mat4, p: [f32; 3]) -> [f32; 3] {
    let q = [p[0] - view[3][0], p[1] - view[3][1], p[2] - view[3][2]];
    [
        view[0][0] * q[0] + view[0][1] * q[1] + view[0][2] * q[2],
        view[1][0] * q[0] + view[1][1] * q[1] + view[1][2] * q[2],
        view[2][0] * q[0] + view[2][1] * q[1] + view[2][2] * q[2],
    ]
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f64 {
    let d = [
        a[0] as f64 - b[0] as f64,
        a[1] as f64 - b[1] as f64,
        a[2] as f64 - b[2] as f64,
    ];
    (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()
}

/// Fractional tile coordinate (`(ndc + 1) / 2 * dim`), unclamped.
fn tile_coord(ndc: f32, dim: u32) -> f64 {
    (ndc as f64 + 1.0) / 2.0 * dim as f64
}

fn tile_of(ndc: f32, dim: u32) -> u32 {
    (tile_coord(ndc, dim).floor().max(0.0) as u32).min(dim - 1)
}

/// True when a coordinate lies within `eps` of a cell boundary (such points are skipped
/// where float noise could legitimately flip the cell).
fn near_integer(v: f64, eps: f64) -> bool {
    (v - v.round()).abs() < eps
}

fn near_slice_boundary(depth: f32, near: f32, far: f32, z: u32) -> bool {
    let s = (depth as f64 / near as f64).ln() / (far as f64 / near as f64).ln() * z as f64;
    near_integer(s, 2e-3)
}

fn box_contains(bx: [f32; 6], p: [f32; 3], tol: f32) -> bool {
    (0..3).all(|k| p[k] >= bx[k] - tol && p[k] <= bx[k + 3] + tol)
}

// ---- A.1 -------------------------------------------------------------------------------

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// REQ-CAM-004: with an off-axis `proj`, a view-space point that projects inside NDC
    /// has a cluster, lies in that cluster's box, and the tile equals the one the
    /// projection gives; points projecting outside NDC have none.
    #[test]
    fn req_cam_004_cluster_of_follows_the_projection(
        shift_i in 0usize..SHIFTS.len(),
        asp_i in 0usize..2,
        fov_i in 0usize..3,
        pl_i in 0usize..3,
        pts in proptest::collection::vec((-0.995f32..0.995, -0.995f32..0.995, 0.001f32..0.999), 1..32),
        outs in proptest::collection::vec((1.02f32..3.0, any::<bool>(), any::<bool>(), -1.0f32..1.0, 0.001f32..0.999), 1..8),
    ) {
        let cam = std_camera(shift_i, asp_i, fov_i, pl_i, 1.0);
        let grid = ClusterGrid::for_camera(&cam);
        prop_assert_eq!(grid.dims(), DEFAULT_CLUSTER_DIMS);
        let dims = DEFAULT_CLUSTER_DIMS;
        for &(nx, ny, t) in &pts {
            let depth = cam.near * (cam.far / cam.near).powf(t);
            let p = view_point(&cam, nx, ny, depth);
            let (pnx, pny, pd) = project(&cam.proj, p).expect("in front of the camera");
            prop_assert!(pnx.abs() <= 1.0 && pny.abs() <= 1.0, "test point leaves NDC: {pnx} {pny}");
            prop_assert!(pd >= cam.near && pd <= cam.far);
            let idx = grid.cluster_of(p);
            prop_assert!(idx.is_some(), "point {:?} (ndc {},{} depth {}) has no cluster; shift {:?}",
                p, pnx, pny, pd, SHIFTS[shift_i]);
            let idx = idx.unwrap();
            prop_assert!(idx < grid.cluster_count());
            let bx = grid.cluster_box(idx);
            prop_assert!(bx.is_some(), "cluster {idx} has no box");
            prop_assert!(box_contains(bx.unwrap(), p, 1e-4),
                "point {:?} not in box {:?} of cluster {} (shift {:?}, aspect {})",
                p, bx, idx, SHIFTS[shift_i], cam.aspect);
            let ix = idx as u32 % dims[0];
            let iy = (idx as u32 / dims[0]) % dims[1];
            let (cx, cy) = (tile_coord(pnx, dims[0]), tile_coord(pny, dims[1]));
            if !near_integer(cx, 2e-3) {
                prop_assert_eq!(ix, tile_of(pnx, dims[0]),
                    "tile x of {:?}: ndc {} shift {:?}", p, pnx, SHIFTS[shift_i]);
            }
            if !near_integer(cy, 2e-3) {
                prop_assert_eq!(iy, tile_of(pny, dims[1]),
                    "tile y of {:?}: ndc {} shift {:?}", p, pny, SHIFTS[shift_i]);
            }
            if !near_slice_boundary(pd, cam.near, cam.far, dims[2]) {
                let iz = idx as u32 / (dims[0] * dims[1]);
                let want = ((pd as f64 / cam.near as f64).ln() / (cam.far as f64 / cam.near as f64).ln()
                    * dims[2] as f64).floor() as u32;
                prop_assert_eq!(iz, want.min(dims[2] - 1), "slice of depth {}", pd);
            }
        }
        // Outside NDC: no cluster.
        for &(mag, in_x, neg, other, t) in &outs {
            let depth = cam.near * (cam.far / cam.near).powf(t);
            let s = if neg { -mag } else { mag };
            let (nx, ny) = if in_x { (s, other) } else { (other, s) };
            let p = view_point(&cam, nx, ny, depth);
            let (pnx, pny, _) = project(&cam.proj, p).unwrap();
            prop_assert!(pnx.abs() > 1.0 || pny.abs() > 1.0);
            prop_assert!(grid.cluster_of(p).is_none(),
                "point {:?} projecting to ({}, {}) outside NDC got cluster {:?}; shift {:?}",
                p, pnx, pny, grid.cluster_of(p), SHIFTS[shift_i]);
        }
    }
}

/// REQ-CAM-004: the named shifts, deterministic sweep over a dense grid of NDC probes, so
/// the property above cannot miss a whole shift by chance. Every probe must land in a
/// box containing it; the tile must follow the projection.
#[test]
fn req_cam_004_dense_probe_sweep_for_every_named_shift() {
    for shift_i in 0..SHIFTS.len() {
        for asp_i in 0..2 {
            let cam = std_camera(shift_i, asp_i, 1, 0, 1.0);
            let grid = ClusterGrid::for_camera(&cam);
            assert_eq!(grid.dims(), DEFAULT_CLUSTER_DIMS);
            let dims = DEFAULT_CLUSTER_DIMS;
            let mut checked = 0;
            for iy in 0..=40 {
                for ix in 0..=40 {
                    let nx = -0.99 + 1.98 * ix as f32 / 40.0;
                    let ny = -0.99 + 1.98 * iy as f32 / 40.0;
                    for &t in &[0.05f32, 0.4, 0.8] {
                        let depth = cam.near * (cam.far / cam.near).powf(t);
                        let p = view_point(&cam, nx, ny, depth);
                        let (pnx, pny, _) = project(&cam.proj, p).unwrap();
                        let idx = grid.cluster_of(p).unwrap_or_else(|| {
                            panic!(
                                "no cluster for ndc ({pnx},{pny}) shift {:?} aspect {}",
                                SHIFTS[shift_i], cam.aspect
                            )
                        });
                        let bx = grid.cluster_box(idx).expect("box");
                        assert!(
                            box_contains(bx, p, 1e-4),
                            "shift {:?} aspect {}: {p:?} not in {bx:?}",
                            SHIFTS[shift_i],
                            cam.aspect
                        );
                        let (cx, cy) = (tile_coord(pnx, dims[0]), tile_coord(pny, dims[1]));
                        if !near_integer(cx, 2e-3) {
                            assert_eq!(idx as u32 % dims[0], tile_of(pnx, dims[0]));
                        }
                        if !near_integer(cy, 2e-3) {
                            assert_eq!((idx as u32 / dims[0]) % dims[1], tile_of(pny, dims[1]));
                        }
                        checked += 1;
                    }
                }
            }
            assert!(checked > 4000);
        }
    }
}

// ---- A.2 -------------------------------------------------------------------------------

/// A light described relative to the frustum: aimed at a probe or placed near a screen
/// edge.
#[derive(Clone, Debug)]
enum LightSpec {
    /// (probe selector, offset direction, offset as a fraction of range, range)
    Aimed(usize, [f32; 3], f32, f32),
    /// (edge 0..4 = left, right, bottom, top; position along the edge -1..1; ndc offset
    /// beyond/inside the edge; depth fraction; range as a fraction of depth)
    Edge(u8, f32, f32, f32, f32),
}

fn light_spec() -> impl Strategy<Value = LightSpec> {
    prop_oneof![
        (
            0usize..1000,
            [-1.0f32..1.0, -1.0f32..1.0, -1.0f32..1.0],
            0.0f32..1.5,
            0.002f32..0.8
        )
            .prop_map(|(s, d, k, r)| LightSpec::Aimed(s, d, k, r)),
        (
            0u8..4,
            -1.0f32..1.0,
            -0.25f32..0.15,
            0.0f32..1.0,
            0.01f32..0.3
        )
            .prop_map(|(e, u, o, t, r)| LightSpec::Edge(e, u, o, t, r)),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(160))]

    /// REQ-CAM-004: light assignment stays conservative under an off-axis projection,
    /// including lights close to each of the four screen edges: every light within range of
    /// a point inside the frustum is in the list of that point's cluster; no list is longer
    /// than MAX_LIGHTS.
    #[test]
    fn req_cam_004_assignment_is_conservative_off_axis(
        shift_i in 0usize..SHIFTS.len(),
        asp_i in 0usize..2,
        fov_i in 0usize..3,
        pl_i in 0usize..3,
        eye_h in 0.5f32..2.0,
        probes in proptest::collection::vec((-0.98f32..0.98, -0.98f32..0.98, 0.02f32..0.98), 1..24),
        specs in proptest::collection::vec(light_spec(), 1..150),
    ) {
        let cam = std_camera(shift_i, asp_i, fov_i, pl_i, eye_h);
        let grid = ClusterGrid::for_camera(&cam);
        let depth_of = |t: f32| cam.near * (cam.far / cam.near).powf(t);
        let pts_view: Vec<[f32; 3]> = probes.iter()
            .map(|&(nx, ny, t)| view_point(&cam, nx, ny, depth_of(t)))
            .collect();
        let pts_world: Vec<[f32; 3]> = pts_view.iter().map(|&p| view_to_world(&cam.view, p)).collect();
        let lights: Vec<PointLight> = specs.iter().map(|s| match *s {
            LightSpec::Aimed(sel, dir, k, r) => {
                let p = pts_world[sel % pts_world.len()];
                // Range scaled to the scene so some lights reach several probes.
                let range = r * cam.far.min(3.0);
                let pos = [p[0] + dir[0] * k * range, p[1] + dir[1] * k * range, p[2] + dir[2] * k * range];
                PointLight::new(pos, [1.0; 3], 1.0, range.max(1e-3))
            }
            LightSpec::Edge(edge, u, o, t, r) => {
                let d = depth_of(t);
                let (nx, ny) = match edge {
                    0 => (-1.0 + o, u),
                    1 => (1.0 - o, u),
                    2 => (u, -1.0 + o),
                    _ => (u, 1.0 - o),
                };
                let p = view_to_world(&cam.view, view_point(&cam, nx, ny, d));
                PointLight::new(p, [1.0; 3], 1.0, (r * d).max(1e-3))
            }
        }).collect();
        // Probes also ring each light so edge lights actually reach someone.
        let mut probe_world = pts_world.clone();
        for l in &lights {
            if let Some((nx, ny, d)) = project(&cam.proj, light_view(&cam, l.position)) {
                let (nx, ny) = (nx.clamp(-0.98, 0.98), ny.clamp(-0.98, 0.98));
                let d = d.clamp(cam.near * 1.05, cam.far * 0.95);
                probe_world.push(view_to_world(&cam.view, view_point(&cam, nx, ny, d)));
            }
        }
        let mut out = ClusterAssignment::new();
        assign_lights(&grid, &cam.view, &lights, &mut out);
        for c in 0..grid.cluster_count() {
            prop_assert!(out.lights_of(c).len() <= MAX_LIGHTS);
        }
        prop_assert!(out.max_count() as usize <= MAX_LIGHTS);
        for p in &probe_world {
            let c = grid.cluster_of_world(&cam.view, *p);
            prop_assert!(c.is_some(), "probe {:?} inside the frustum has no cluster (shift {:?})", p, SHIFTS[shift_i]);
            let c = c.unwrap();
            for (i, l) in lights.iter().enumerate().take(MAX_LIGHTS) {
                if dist(*p, l.position) <= l.range as f64 * 0.999 {
                    prop_assert!(out.lights_of(c).contains(&(i as u32)),
                        "light {} at {:?} range {} reaches {:?} (d = {}) but is missing from cluster {} (shift {:?}, aspect {})",
                        i, l.position, l.range, p, dist(*p, l.position), c, SHIFTS[shift_i], cam.aspect);
                }
            }
        }
    }
}

fn light_view(cam: &PbrCamera, w: [f32; 3]) -> [f32; 3] {
    let v = &cam.view;
    let mut o = [0.0f32; 3];
    for r in 0..3 {
        o[r] = v[0][r] * w[0] + v[1][r] * w[1] + v[2][r] * w[2] + v[3][r];
    }
    o
}

/// REQ-CAM-004: a light placed at each of the four screen edges reaches the pixels beside
/// it: deterministic version of the property with a light exactly on each edge at the
/// shifts the Cabinet preset uses.
#[test]
fn req_cam_004_edge_lights_reach_their_clusters() {
    for shift_i in 0..SHIFTS.len() {
        for asp_i in 0..2 {
            let cam = std_camera(shift_i, asp_i, 1, 0, 1.0);
            let grid = ClusterGrid::for_camera(&cam);
            let d = 0.9;
            for &(nx, ny) in &[(-0.97f32, 0.0f32), (0.97, 0.0), (0.0, -0.97), (0.0, 0.97)] {
                let pw = view_to_world(&cam.view, view_point(&cam, nx, ny, d));
                let light = PointLight::new(pw, [1.0; 3], 1.0, 0.05);
                let mut out = ClusterAssignment::new();
                assign_lights(&grid, &cam.view, &[light], &mut out);
                // Probes on a small ring around the light inside the range.
                for k in 0..8 {
                    let ang = k as f32 * std::f32::consts::FRAC_PI_4;
                    let off = [0.02 * ang.cos(), 0.02 * ang.sin(), 0.0];
                    let lv = light_view(&cam, pw);
                    let p_view = [lv[0] + off[0], lv[1] + off[1], lv[2]];
                    let Some((pnx, pny, _)) = project(&cam.proj, p_view) else {
                        continue;
                    };
                    if pnx.abs() > 0.99 || pny.abs() > 0.99 {
                        continue;
                    }
                    let c = grid
                        .cluster_of(p_view)
                        .expect("probe inside the frustum has a cluster");
                    assert!(
                        out.lights_of(c).contains(&0),
                        "edge light at ndc ({nx},{ny}) missing from cluster {c} of probe {p_view:?}; shift {:?} aspect {}",
                        SHIFTS[shift_i],
                        cam.aspect
                    );
                }
            }
        }
    }
}

// ---- A.4 -------------------------------------------------------------------------------

/// REQ-CAM-004: a symmetric projection is unchanged: `for_camera` equals `new(dims, fov_y,
/// aspect, near, far)` box for box (1e-5 relative) and returns identical `cluster_of`.
#[test]
fn req_cam_004_symmetric_grid_is_unchanged() {
    for asp_i in 0..2 {
        for fov_i in 0..3 {
            for pl_i in 0..3 {
                let cam = std_camera(0, asp_i, fov_i, pl_i, 1.0);
                assert_eq!(cam.proj[2][0], 0.0);
                assert_eq!(cam.proj[2][1], 0.0);
                let a = ClusterGrid::for_camera(&cam);
                let b = ClusterGrid::new(
                    DEFAULT_CLUSTER_DIMS,
                    cam.fov_y,
                    cam.aspect,
                    cam.near,
                    cam.far,
                );
                assert_eq!(a.dims(), b.dims());
                assert_eq!(a.cluster_count(), b.cluster_count());
                for i in 0..a.cluster_count() {
                    let (x, y) = (a.cluster_box(i), b.cluster_box(i));
                    match (x, y) {
                        (Some(x), Some(y)) => {
                            for k in 0..6 {
                                let tol = 1e-5 * x[k].abs().max(y[k].abs()) + 1e-7;
                                assert!(
                                    (x[k] - y[k]).abs() <= tol,
                                    "cluster {i} component {k}: {} vs {}",
                                    x[k],
                                    y[k]
                                );
                            }
                        }
                        (None, None) => {}
                        other => panic!("cluster {i}: box presence differs {other:?}"),
                    }
                }
                // Same cluster_of results on a deterministic probe set.
                let dims = DEFAULT_CLUSTER_DIMS;
                for iy in 0..=30 {
                    for ix in 0..=30 {
                        for &t in &[0.03f32, 0.33, 0.71, 0.97] {
                            let (nx, ny) =
                                (-1.1 + 2.2 * ix as f32 / 30.0, -1.1 + 2.2 * iy as f32 / 30.0);
                            let d = cam.near * (cam.far / cam.near).powf(t);
                            let p = view_point(&cam, nx, ny, d);
                            if near_integer(tile_coord(nx, dims[0]), 2e-3)
                                || near_integer(tile_coord(ny, dims[1]), 2e-3)
                                || near_slice_boundary(d, cam.near, cam.far, dims[2])
                                || (nx.abs() - 1.0).abs() < 2e-3
                                || (ny.abs() - 1.0).abs() < 2e-3
                            {
                                continue;
                            }
                            assert_eq!(a.cluster_of(p), b.cluster_of(p), "probe {p:?}");
                        }
                    }
                }
            }
        }
    }
}

// ---- A.5 -------------------------------------------------------------------------------

/// REQ-CAM-004: `matches` is true for the camera the grid was built for and false after the
/// shift or the x scale changes, however small.
#[test]
fn req_cam_004_matches_tracks_the_projection_entries() {
    for shift_i in 0..SHIFTS.len() {
        for asp_i in 0..2 {
            let cam = std_camera(shift_i, asp_i, 1, 0, 1.0);
            let grid = ClusterGrid::for_camera(&cam);
            assert!(
                grid.matches(DEFAULT_CLUSTER_DIMS, &cam),
                "shift {:?}",
                SHIFTS[shift_i]
            );
            assert!(
                !grid.matches([8, 4, 12], &cam),
                "different dims must not match"
            );
            for delta in [1e-3f32, -1e-3, 0.05, -0.2] {
                let mut c = cam;
                c.proj[2][0] += delta;
                assert!(
                    !grid.matches(DEFAULT_CLUSTER_DIMS, &c),
                    "proj[2][0] += {delta} still matches"
                );
                let mut c = cam;
                c.proj[2][1] += delta;
                assert!(
                    !grid.matches(DEFAULT_CLUSTER_DIMS, &c),
                    "proj[2][1] += {delta} still matches"
                );
            }
            let mut c = cam;
            c.proj[0][0] *= 1.01;
            assert!(
                !grid.matches(DEFAULT_CLUSTER_DIMS, &c),
                "proj[0][0] change still matches"
            );
            let mut c = cam;
            c.proj[1][1] *= 1.01;
            assert!(
                !grid.matches(DEFAULT_CLUSTER_DIMS, &c),
                "proj[1][1] change still matches"
            );
            // A grid built from the modified camera matches it and not the original.
            let mut moved = cam;
            moved.proj[2][0] += 0.01;
            let g2 = ClusterGrid::for_camera(&moved);
            assert!(g2.matches(DEFAULT_CLUSTER_DIMS, &moved));
            assert!(!g2.matches(DEFAULT_CLUSTER_DIMS, &cam));
        }
    }
}

// ---- A.6 -------------------------------------------------------------------------------

fn degenerate_cameras() -> Vec<(&'static str, PbrCamera)> {
    let base = std_camera(1, 1, 1, 0, 1.0);
    let mut v = Vec::new();
    let mut push = |name: &'static str, f: &dyn Fn(&mut PbrCamera)| {
        let mut c = base;
        f(&mut c);
        v.push((name, c));
    };
    push("shift x NaN", &|c| c.proj[2][0] = f32::NAN);
    push("shift y NaN", &|c| c.proj[2][1] = f32::NAN);
    push("shift x +inf", &|c| c.proj[2][0] = f32::INFINITY);
    push("shift y -inf", &|c| c.proj[2][1] = f32::NEG_INFINITY);
    push("a == 0", &|c| c.proj[0][0] = 0.0);
    push("a < 0", &|c| c.proj[0][0] = -1.5);
    push("a NaN", &|c| c.proj[0][0] = f32::NAN);
    push("a inf", &|c| c.proj[0][0] = f32::INFINITY);
    push("b == 0", &|c| c.proj[1][1] = 0.0);
    push("b < 0", &|c| c.proj[1][1] = -2.0);
    push("b NaN", &|c| c.proj[1][1] = f32::NAN);
    push("huge shift", &|c| {
        c.proj[2][0] = 1e30;
        c.proj[2][1] = -1e30;
    });
    push("all NaN", &|c| {
        c.proj[0][0] = f32::NAN;
        c.proj[1][1] = f32::NAN;
        c.proj[2][0] = f32::NAN;
        c.proj[2][1] = f32::NAN;
    });
    v
}

fn assert_boxes_finite(grid: &ClusterGrid, what: &str) {
    assert!(grid.cluster_count() > 0, "{what}: empty grid");
    for i in 0..grid.cluster_count() {
        if let Some(b) = grid.cluster_box(i) {
            assert!(
                b.iter().all(|v| v.is_finite()),
                "{what}: cluster {i} box not finite: {b:?}"
            );
        }
    }
}

/// REQ-CAM-004: degenerate projection entries never panic and never give a NaN box.
#[test]
fn req_cam_004_degenerate_projection_does_not_panic() {
    for (name, cam) in degenerate_cameras() {
        let grid = ClusterGrid::for_camera(&cam);
        assert_boxes_finite(&grid, name);
        let _ = grid.matches(DEFAULT_CLUSTER_DIMS, &cam);
        let lights = [
            PointLight::new([0.0, 0.0, 0.0], [1.0; 3], 1.0, 0.5),
            PointLight::new([0.3, -0.2, 0.1], [1.0; 3], 1.0, 0.05),
        ];
        let mut out = ClusterAssignment::new();
        assign_lights(&grid, &cam.view, &lights, &mut out);
        for c in 0..grid.cluster_count() {
            assert!(out.lights_of(c).len() <= MAX_LIGHTS, "{name}");
        }
        let _ = grid.cluster_of([0.0, 0.0, -1.0]);
        let _ = grid.cluster_of([f32::NAN, 0.0, -1.0]);
        let _ = grid.cluster_of_world(&cam.view, [0.0, 0.0, 0.0]);
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(128))]

    /// REQ-CAM-004: arbitrary (possibly non-finite) projection entries never panic and never
    /// yield a non-finite box.
    #[test]
    fn req_cam_004_arbitrary_projection_entries_are_survived(
        entries in proptest::collection::vec(prop_oneof![
            Just(f32::NAN), Just(f32::INFINITY), Just(f32::NEG_INFINITY), Just(0.0f32),
            -1e30f32..1e30, -5.0f32..5.0,
        ], 4),
    ) {
        let mut cam = std_camera(0, 0, 1, 0, 1.0);
        cam.proj[0][0] = entries[0];
        cam.proj[1][1] = entries[1];
        cam.proj[2][0] = entries[2];
        cam.proj[2][1] = entries[3];
        let grid = ClusterGrid::for_camera(&cam);
        for i in 0..grid.cluster_count() {
            if let Some(b) = grid.cluster_box(i) {
                prop_assert!(b.iter().all(|v| v.is_finite()), "cluster {} box {:?}", i, b);
            }
        }
        let mut out = ClusterAssignment::new();
        assign_lights(&grid, &cam.view, &[PointLight::new([0.0; 3], [1.0; 3], 1.0, 1.0)], &mut out);
        let _ = grid.cluster_of([0.1, 0.1, -0.5]);
    }
}
