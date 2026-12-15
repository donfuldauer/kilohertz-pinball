//! CPU light clustering (view-space froxels), GPU-free.
//!
//! The view frustum is cut into `dims[0] × dims[1]` screen tiles and
//! `dims[2]` depth slices spaced exponentially between the near and far
//! planes (slice `k` covers view depths `near·(far/near)^(k/Z) ..
//! near·(far/near)^((k+1)/Z)`). Each cluster gets a list of the lights whose
//! range sphere touches its view-space bounding box, so the assignment is
//! conservative: every light that can reach a point is in the list of the
//! point's cluster. The fragment shader finds its cluster from the pixel
//! position and view depth with the same formulas ([`ClusterGrid::cluster_of`]).
//!
//! The grid follows the camera's actual projection matrix (REQ-CAM-004),
//! symmetric or off-axis: with `a = proj[0][0]`, `b = proj[1][1]` and the
//! off-axis shift `sx = proj[2][0]`, `sy = proj[2][1]` (column-major), a
//! view-space point at depth `d = −z` lands at
//! `ndc = (a·x/d − sx, b·y/d − sy)`, so the screen tile with NDC range
//! `[n0, n1]` covers `x = d·(n + sx)/a` for `n` in that range. Each cluster
//! box is the min/max over its eight frustum corners, which is exact for
//! any shift, including one that makes a frustum side vertical or puts the
//! optical axis outside the screen. [`ClusterGrid::for_camera`] reads
//! `camera.proj`; [`ClusterGrid::new`] builds the symmetric grid of a
//! field of view and aspect ratio.
//!
//! Cluster index: `x + dims[0] · (y + dims[1] · z)`, tile `x = 0` on the
//! left, `y = 0` at the bottom, slice `z = 0` nearest the camera.

use super::MAX_LIGHTS;
use super::light::PointLight;
use super::math::{Mat4, PbrCamera, perspective, sanitize, transform_point};
use arrayvec::ArrayVec;

/// Default grid: 16 × 9 tiles, 24 depth slices (3 456 clusters).
pub const DEFAULT_CLUSTER_DIMS: [u32; 3] = [16, 9, 24];

// A 64x64 probe face needs only four 16-pixel tiles per axis. Each
// candidate still passes the fragment shader's exact light range check.
const PROBE_CLUSTER_DIMS: [u32; 3] = [4, 4, 12];

/// Keep both projections warm across the main view and the six cube faces.
/// Only the boxes are cached. Each view assigns its current lights anew.
#[derive(Default)]
pub(super) struct ClusterGrids {
    main: Option<ClusterGrid>,
    probe: Option<ClusterGrid>,
}

impl ClusterGrids {
    pub(super) fn for_view(&mut self, camera: &PbrCamera, probe: bool) -> &ClusterGrid {
        let (slot, dims) = if probe {
            (&mut self.probe, PROBE_CLUSTER_DIMS)
        } else {
            (&mut self.main, DEFAULT_CLUSTER_DIMS)
        };
        if !slot.as_ref().is_some_and(|g| g.matches(dims, camera)) {
            *slot = Some(ClusterGrid::build(dims, Frustum::of_camera(camera)));
        }
        slot.as_ref().expect("grid initialized")
    }
}

/// Largest number of tiles or slices along one axis.
pub const MAX_CLUSTER_DIM: u32 = 64;

/// Relative and absolute growth of a light's sphere in the cluster test, so
/// rounding differences between the CPU boxes and the shader's cluster
/// lookup can never drop a light.
const SPHERE_SLACK_REL: f32 = 1e-3;
const SPHERE_SLACK_ABS: f32 = 1e-4;

/// The projection terms a grid is built from (all finite, `kx`, `ky` > 0).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Frustum {
    /// `proj[0][0]`, `proj[1][1]` (kept to detect a changed projection).
    a: f32,
    b: f32,
    /// Off-axis shift `proj[2][0]`, `proj[2][1]` (NDC).
    sx: f32,
    sy: f32,
    /// View-space half extents per unit depth: `1/a`, `1/b` (for a
    /// symmetric grid exactly `tan(fov_y/2)·aspect` and `tan(fov_y/2)`).
    kx: f32,
    ky: f32,
    // Keep the original f32 multiplication order for symmetric cameras.
    aspect: Option<f32>,
    near: f32,
    far: f32,
}

impl Frustum {
    /// The symmetric frustum of `fov_y`, `aspect` (sanitised).
    fn symmetric(fov_y: f32, aspect: f32, near: f32, far: f32) -> Frustum {
        let (fov_y, aspect, near, far) = sanitize(fov_y, aspect, near, far);
        let tan_half_y = (0.5 * fov_y).tan();
        let p = perspective(fov_y, aspect, near, far);
        Frustum {
            a: p[0][0],
            b: p[1][1],
            sx: 0.0,
            sy: 0.0,
            kx: tan_half_y * aspect,
            ky: tan_half_y,
            aspect: Some(aspect),
            near,
            far,
        }
    }

    /// The frustum of `proj`, or `None` when its scale or shift entries
    /// are not usable (non-finite, `<= 0`, or so small that `1/a`
    /// overflows).
    fn from_proj(proj: &Mat4, near: f32, far: f32) -> Option<Frustum> {
        let (a, b, sx, sy) = (proj[0][0], proj[1][1], proj[2][0], proj[2][1]);
        let (kx, ky) = (1.0 / a, 1.0 / b);
        let ok = |s: f32, k: f32| s.is_finite() && s > 0.0 && k.is_finite();
        if !(ok(a, kx) && ok(b, ky) && sx.is_finite() && sy.is_finite()) {
            return None;
        }
        let (_, _, near, far) = sanitize(1.0, 1.0, near, far);
        Some(Frustum {
            a,
            b,
            sx,
            sy,
            kx,
            ky,
            aspect: None,
            near,
            far,
        })
    }

    /// The frustum a grid for `camera` uses: `camera.proj` when usable
    /// (a projection equal to the symmetric one of `fov_y`/`aspect` keeps
    /// the exact symmetric half extents), else the symmetric frustum of
    /// `camera.fov_y`/`camera.aspect`.
    fn of_camera(camera: &PbrCamera) -> Frustum {
        let sym = Frustum::symmetric(camera.fov_y, camera.aspect, camera.near, camera.far);
        match Frustum::from_proj(&camera.proj, camera.near, camera.far) {
            Some(f) if f.sx == 0.0 && f.sy == 0.0 && f.a == sym.a && f.b == sym.b => sym,
            Some(f) => f,
            None => sym,
        }
    }
}

/// The cluster layout for one perspective projection.
#[derive(Clone, Debug, PartialEq)]
pub struct ClusterGrid {
    dims: [u32; 3],
    frustum: Frustum,
    /// `dims[2] / ln(far / near)`.
    slice_scale: f32,
    /// View-space boxes `[min x, min y, min z, max x, max y, max z]`.
    boxes: Vec<[f32; 6]>,
}

impl ClusterGrid {
    /// A grid of `dims` (each clamped to `1..=MAX_CLUSTER_DIM`) over the
    /// symmetric perspective frustum `fov_y` (full vertical, radians),
    /// `aspect` (width / height), `near`..`far` (sanitised as by
    /// [`PbrCamera::look_at`]); the frustum of
    /// [`perspective`](super::math::perspective) with zero shift.
    pub fn new(dims: [u32; 3], fov_y: f32, aspect: f32, near: f32, far: f32) -> ClusterGrid {
        Self::build(dims, Frustum::symmetric(fov_y, aspect, near, far))
    }

    /// Grid for the view->clip matrix `proj` (symmetric or off-axis perspective).
    ///
    /// The tiles follow `proj[0][0]`, `proj[1][1]` (scale) and `proj[2][0]`,
    /// `proj[2][1]` (off-axis shift in NDC); `near`..`far` set the depth
    /// slices (sanitised as by [`PbrCamera::look_at`]). `dims` is clamped
    /// as in [`new`](Self::new). When a scale entry is not finite or
    /// `<= 0`, or a shift is not finite, the grid falls back to the
    /// sanitised default symmetric projection (`fov_y = π/4`, aspect 1).
    pub fn from_projection(dims: [u32; 3], proj: &Mat4, near: f32, far: f32) -> ClusterGrid {
        let frustum = Frustum::from_proj(proj, near, far)
            .unwrap_or_else(|| Frustum::symmetric(f32::NAN, f32::NAN, near, far));
        Self::build(dims, frustum)
    }

    /// The default grid ([`DEFAULT_CLUSTER_DIMS`]) for `camera`, from its
    /// actual projection `camera.proj` (symmetric or off-axis) and
    /// `camera.near`/`camera.far`. When `camera.proj` has non-finite or
    /// non-positive scale entries or a non-finite shift, the symmetric grid
    /// of `camera.fov_y`/`camera.aspect` is used instead.
    pub fn for_camera(camera: &PbrCamera) -> ClusterGrid {
        Self::build(DEFAULT_CLUSTER_DIMS, Frustum::of_camera(camera))
    }

    /// `true` when this grid is the one [`for_camera`](Self::for_camera)
    /// would build for `camera` with `dims`: same dims, near, far and
    /// projection scale and shift entries, so a changed off-axis shift
    /// rebuilds the grid.
    pub fn matches(&self, dims: [u32; 3], camera: &PbrCamera) -> bool {
        self.dims == dims.map(|d| d.clamp(1, MAX_CLUSTER_DIM))
            && self.frustum == Frustum::of_camera(camera)
    }

    fn build(dims: [u32; 3], frustum: Frustum) -> ClusterGrid {
        let dims = dims.map(|d| d.clamp(1, MAX_CLUSTER_DIM));
        let slice_scale = dims[2] as f32 / (frustum.far / frustum.near).ln();
        let mut grid = ClusterGrid {
            dims,
            frustum,
            slice_scale,
            boxes: Vec::with_capacity((dims[0] * dims[1] * dims[2]) as usize),
        };
        let Frustum { sx, sy, kx, ky, .. } = frustum;
        let edge = |i: u32, n: u32| -1.0 + 2.0 * i as f32 / n as f32;
        for z in 0..dims[2] {
            let ds = [grid.slice_near(z), grid.slice_near(z + 1)];
            for y in 0..dims[1] {
                let ns_y = [edge(y, dims[1]), edge(y + 1, dims[1])];
                for x in 0..dims[0] {
                    let ns_x = [edge(x, dims[0]), edge(x + 1, dims[0])];
                    let mut b = [
                        f32::INFINITY,
                        f32::INFINITY,
                        -ds[1],
                        f32::NEG_INFINITY,
                        f32::NEG_INFINITY,
                        -ds[0],
                    ];
                    // The eight corners: x and y are linear in NDC and in
                    // depth, so the extremes are at the corners.
                    for d in ds {
                        for nx in ns_x {
                            for ny in ns_y {
                                let cx = (nx + sx) * d * kx;
                                let cy = (ny + sy) * d * ky;
                                b[0] = b[0].min(cx);
                                b[1] = b[1].min(cy);
                                b[3] = b[3].max(cx);
                                b[4] = b[4].max(cy);
                            }
                        }
                    }
                    grid.boxes.push(b);
                }
            }
        }
        grid
    }

    /// Tiles across, tiles up, depth slices.
    pub fn dims(&self) -> [u32; 3] {
        self.dims
    }

    /// Number of clusters.
    pub fn cluster_count(&self) -> usize {
        self.boxes.len()
    }

    /// Near plane distance.
    pub fn near(&self) -> f32 {
        self.frustum.near
    }

    /// Far plane distance.
    pub fn far(&self) -> f32 {
        self.frustum.far
    }

    /// The projection entries the grid follows: `[proj[0][0], proj[1][1],
    /// proj[2][0], proj[2][1]]` (scale x, scale y, off-axis shift x, y;
    /// after any fallback, so always finite with positive scales).
    pub fn projection_terms(&self) -> [f32; 4] {
        let f = &self.frustum;
        [f.a, f.b, f.sx, f.sy]
    }

    /// `dims[2] / ln(far / near)` (the shader's slice scale).
    pub fn slice_scale(&self) -> f32 {
        self.slice_scale
    }

    /// View depth where slice `k` begins (`k = dims[2]` gives `far`).
    pub fn slice_near(&self, k: u32) -> f32 {
        let (near, far) = (self.frustum.near, self.frustum.far);
        if k >= self.dims[2] {
            return far;
        }
        let t = f64::from(k) / f64::from(self.dims[2]);
        (f64::from(near) * (f64::from(far) / f64::from(near)).powf(t)) as f32
    }

    /// The depth slice of view depth `depth` (= −z), clamped to the grid.
    pub fn slice_of_depth(&self, depth: f32) -> u32 {
        let near = self.frustum.near;
        let s = (depth.max(near) / near).ln() * self.slice_scale;
        if s.is_nan() {
            return 0;
        }
        (s.max(0.0) as u32).min(self.dims[2] - 1)
    }

    /// Cluster index of tile `x`, `y` and slice `z`.
    pub fn index(&self, x: u32, y: u32, z: u32) -> usize {
        (x + self.dims[0] * (y + self.dims[1] * z)) as usize
    }

    /// The cluster holding the view-space point `p`, or `None` when `p` is
    /// outside the frustum (in front of `near`, beyond `far`, or off screen).
    ///
    /// Inverts exactly the mapping of the boxes: `ndc = (x/(d·kx) − sx,
    /// y/(d·ky) − sy)` with `kx = 1/proj[0][0]`, `ky = 1/proj[1][1]`, so the
    /// point lies in [`cluster_box`](Self::cluster_box) of the result.
    pub fn cluster_of(&self, p: [f32; 3]) -> Option<usize> {
        let f = &self.frustum;
        let depth = -p[2];
        if !(depth >= f.near && depth <= f.far) {
            return None;
        }
        let half_height = depth * f.ky;
        let half_width = f.aspect.map_or(depth * f.kx, |aspect| half_height * aspect);
        let project = |v: f32, extent: f32, scale: f32, shift: f32| {
            if extent.is_finite() && extent > 0.0 {
                v / extent - shift
            } else {
                // Finite projection terms can still overflow their product
                // with depth. Re-evaluate the projection in wider precision.
                (f64::from(v) * f64::from(scale) / f64::from(depth) - f64::from(shift)) as f32
            }
        };
        let ndc_x = project(p[0], half_width, f.a, f.sx);
        let ndc_y = project(p[1], half_height, f.b, f.sy);
        if !(ndc_x.abs() <= 1.0 && ndc_y.abs() <= 1.0) {
            return None;
        }
        let tile = |ndc: f32, n: u32| (((ndc + 1.0) * 0.5 * n as f32) as u32).min(n - 1);
        Some(self.index(
            tile(ndc_x, self.dims[0]),
            tile(ndc_y, self.dims[1]),
            self.slice_of_depth(depth),
        ))
    }

    /// [`cluster_of`](Self::cluster_of) for a world point seen through
    /// `view`.
    pub fn cluster_of_world(&self, view: &Mat4, p: [f32; 3]) -> Option<usize> {
        self.cluster_of(transform_point(view, p))
    }

    /// The view-space bounding box `[min x, min y, min z, max x, max y,
    /// max z]` of cluster `i`.
    pub fn cluster_box(&self, i: usize) -> Option<[f32; 6]> {
        self.boxes.get(i).copied()
    }
}

/// Per-cluster light lists, reused frame to frame (allocation only when
/// the grid size or the total list length grows).
#[derive(Clone, Debug, Default)]
pub struct ClusterAssignment {
    /// `[offset, count]` into `indices` per cluster.
    ranges: Vec<[u32; 2]>,
    /// Light indices (into the light slice given to [`assign_lights`]).
    indices: Vec<u32>,
    ignored: u64,
    max_count: u32,
}

impl ClusterAssignment {
    /// An empty assignment.
    pub fn new() -> Self {
        Self::default()
    }

    /// The light indices of cluster `i` (empty for an unknown cluster).
    pub fn lights_of(&self, i: usize) -> &[u32] {
        self.ranges.get(i).map_or(&[], |&[o, c]| {
            &self.indices[o as usize..o as usize + c as usize]
        })
    }

    /// `[offset, count]` per cluster (GPU layout).
    pub fn ranges(&self) -> &[[u32; 2]] {
        &self.ranges
    }

    /// All lists, back to back (GPU layout).
    pub fn indices(&self) -> &[u32] {
        &self.indices
    }

    /// Lights past [`MAX_LIGHTS`] in the last [`assign_lights`] call (not
    /// assigned anywhere).
    pub fn ignored(&self) -> u64 {
        self.ignored
    }

    /// The longest list (never above [`MAX_LIGHTS`]).
    pub fn max_count(&self) -> u32 {
        self.max_count
    }
}

fn sphere_touches_box(c: [f32; 3], r: f32, b: &[f32; 6]) -> bool {
    let mut d2 = 0.0f32;
    for k in 0..3 {
        let v = c[k];
        let e = if v < b[k] {
            b[k] - v
        } else if v > b[k + 3] {
            v - b[k + 3]
        } else {
            0.0
        };
        d2 += e * e;
    }
    d2 <= r * r
}

/// Assigns `lights` (world space) to the clusters of `grid` seen through
/// `view` (world → view), overwriting `out`.
///
/// Only the first [`MAX_LIGHTS`] lights are considered; the rest are
/// counted in [`ClusterAssignment::ignored`]. Inactive lights (see
/// [`PointLight::is_active`]) are in no list. A light is listed in every
/// cluster whose view-space box its range sphere (grown by 0.1 % + 0.1 mm)
/// touches, so the lists are conservative; no list exceeds [`MAX_LIGHTS`].
pub fn assign_lights(
    grid: &ClusterGrid,
    view: &Mat4,
    lights: &[PointLight],
    out: &mut ClusterAssignment,
) {
    let n = lights.len().min(MAX_LIGHTS);
    out.ignored = (lights.len() - n) as u64;
    out.ranges.clear();
    out.ranges.resize(grid.cluster_count(), [0, 0]);
    out.indices.clear();
    out.max_count = 0;
    // (view centre, radius, first slice, last slice, light index)
    let mut spheres: ArrayVec<([f32; 3], f32, u32, u32, u32), MAX_LIGHTS> = ArrayVec::new();
    for (i, l) in lights[..n].iter().enumerate() {
        if !l.is_active() {
            continue;
        }
        let c = transform_point(view, l.position);
        let r = l.range * (1.0 + SPHERE_SLACK_REL) + SPHERE_SLACK_ABS;
        let (d0, d1) = (-c[2] - r, -c[2] + r);
        if !(c.iter().all(|v| v.is_finite()) && d1 >= grid.near() && d0 <= grid.far()) {
            continue;
        }
        spheres.push((
            c,
            r,
            grid.slice_of_depth(d0),
            grid.slice_of_depth(d1),
            i as u32,
        ));
    }
    let [nx, ny, nz] = grid.dims;
    let mut in_slice: ArrayVec<([f32; 3], f32, u32), MAX_LIGHTS> = ArrayVec::new();
    for z in 0..nz {
        in_slice.clear();
        for &(c, r, k0, k1, i) in &spheres {
            if k0 <= z && z <= k1 {
                in_slice.push((c, r, i));
            }
        }
        for y in 0..ny {
            for x in 0..nx {
                let ci = grid.index(x, y, z);
                let offset = out.indices.len() as u32;
                let b = &grid.boxes[ci];
                for &(c, r, i) in &in_slice {
                    if sphere_touches_box(c, r, b) {
                        out.indices.push(i);
                    }
                }
                let count = out.indices.len() as u32 - offset;
                out.max_count = out.max_count.max(count);
                out.ranges[ci] = [offset, count];
            }
        }
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn review497_lookup_handles_overflow_in_horizontal_extent() {
        let mut proj = perspective(1., 1., 8., 9.);
        proj[0][0] = f32::MIN_POSITIVE;
        proj[2][0] = 0.125;
        let grid = ClusterGrid::from_projection([8, 1, 1], &proj, 8., 9.);
        // Projected x is 2/8 - 1/8, at the middle of column four.
        assert_eq!(
            grid.cluster_of([f32::from_bits(0x7f00_0000), 0., -8.]),
            Some(4)
        );
    }

    #[test]
    fn review497_symmetric_lookup_keeps_old_product_order() {
        let grid = ClusterGrid::new([16, 1, 1], 0.9, 1.5, 0.05, 20.);
        let x = f32::from_bits(0x3ec2_c48a);
        let old = x / ((2.1 * (0.9f32 / 2.).tan()) * 1.5);
        assert_eq!(
            grid.cluster_of([x, 0., -2.1]),
            Some(((old + 1.) * 8.) as usize)
        );
    }

    use super::*;
    use crate::pbr::math::look_at;

    #[test]
    fn grid_layout() {
        let g = ClusterGrid::new([4, 2, 3], 1.0, 2.0, 0.1, 10.0);
        assert_eq!(g.cluster_count(), 24);
        assert_eq!(g.dims(), [4, 2, 3]);
        assert!((g.slice_near(0) - 0.1).abs() < 1e-6);
        assert_eq!(g.slice_near(3), 10.0);
        assert_eq!(g.slice_of_depth(0.05), 0);
        assert_eq!(g.slice_of_depth(100.0), 2);
        assert_eq!(g.slice_of_depth(f32::NAN), 0);
        assert_eq!(g.cluster_of([0.0, 0.0, -0.05]), None);
        assert_eq!(g.cluster_of([0.0, 0.0, -11.0]), None);
        assert_eq!(g.cluster_of([100.0, 0.0, -1.0]), None);
        assert!(g.cluster_of([0.0, 0.0, -1.0]).is_some());
        assert!(g.cluster_box(23).is_some() && g.cluster_box(24).is_none());
        let clamped = ClusterGrid::new([0, 1000, 1], 1.0, 1.0, 0.1, 1.0);
        assert_eq!(clamped.dims(), [1, MAX_CLUSTER_DIM, 1]);
        assert!(g.slice_scale() > 0.0 && g.near() == 0.1 && g.far() == 10.0);
    }

    #[test]
    fn point_inside_box_of_its_cluster() {
        let g = ClusterGrid::new(DEFAULT_CLUSTER_DIMS, 0.9, 1.5, 0.05, 20.0);
        for &p in &[[0.1f32, 0.2, -1.0], [-0.5, -0.3, -2.5], [3.0, -1.0, -15.0]] {
            let c = g.cluster_of(p).unwrap();
            let b = g.cluster_box(c).unwrap();
            for k in 0..3 {
                assert!(
                    p[k] >= b[k] - 1e-4 && p[k] <= b[k + 3] + 1e-4,
                    "{p:?} {b:?}"
                );
            }
        }
    }

    #[test]
    fn assignment_lists_touching_lights() {
        let cam = PbrCamera::look_at(
            [0.0, 0.0, 2.0],
            [0.0; 3],
            [0.0, 1.0, 0.0],
            1.0,
            1.0,
            0.1,
            10.0,
        );
        let g = ClusterGrid::for_camera(&cam);
        assert!(g.matches(DEFAULT_CLUSTER_DIMS, &cam));
        let mut lights = vec![PointLight::new([0.0; 3], [1.0; 3], 1.0, 0.5); MAX_LIGHTS + 3];
        lights[1].range = 0.0; // inactive
        lights[2].position = [0.0, 0.0, 100.0]; // behind the camera
        let mut out = ClusterAssignment::new();
        assign_lights(&g, &cam.view, &lights, &mut out);
        assert_eq!(out.ignored(), 3);
        assert!(out.max_count() as usize <= MAX_LIGHTS);
        let c = g.cluster_of_world(
            &look_at([0.0, 0.0, 2.0], [0.0; 3], [0.0, 1.0, 0.0]),
            [0.0; 3],
        );
        let list = out.lights_of(c.unwrap());
        assert!(list.contains(&0) && !list.contains(&1) && !list.contains(&2));
        assert_eq!(out.ranges().len(), g.cluster_count());
        assert!(out.indices().len() >= list.len());
        assert!(out.lights_of(usize::MAX).is_empty());
    }

    // ---- REQ-CAM-004: the grid follows the actual (off-axis) projection ----

    use crate::pbr::math::mul;
    use proptest::prelude::*;

    /// A camera with the shift written into the projection the way the
    /// Cabinet preset does (`proj[2][0]`, `proj[2][1]`).
    fn shifted_camera(fov_y: f32, aspect: f32, shift: [f32; 2]) -> PbrCamera {
        let mut cam = PbrCamera::look_at(
            [0.3, -1.2, 2.0],
            [0.0, 0.1, 0.0],
            [0.0, 0.0, 1.0],
            fov_y,
            aspect,
            0.05,
            20.0,
        );
        cam.proj[2][0] = shift[0];
        cam.proj[2][1] = shift[1];
        cam
    }

    /// Clip-space NDC of view point `p` through `proj` (full matrix
    /// multiply, independent of the grid's formulas).
    fn ndc(proj: &Mat4, p: [f32; 3]) -> [f32; 2] {
        let v = [p[0], p[1], p[2], 1.0];
        let row = |r: usize| (0..4).map(|c| proj[c][r] * v[c]).sum::<f32>();
        let w = row(3);
        [row(0) / w, row(1) / w]
    }

    /// The view point at NDC `n` and view depth `d` through `proj`.
    fn unproject(proj: &Mat4, n: [f32; 2], d: f32) -> [f32; 3] {
        [
            d * (n[0] + proj[2][0]) / proj[0][0],
            d * (n[1] + proj[2][1]) / proj[1][1],
            -d,
        ]
    }

    /// The tile the shader picks for NDC `n` (pixel-position lookup).
    fn shader_tile(n: [f32; 2], dims: [u32; 3]) -> (u32, u32) {
        let t = |v: f32, k: u32| ((((v + 1.0) * 0.5) * k as f32).max(0.0) as u32).min(k - 1);
        (t(n[0], dims[0]), t(n[1], dims[1]))
    }

    fn assert_in_box(g: &ClusterGrid, p: [f32; 3]) -> usize {
        let c = g
            .cluster_of(p)
            .unwrap_or_else(|| panic!("{p:?} not in grid"));
        let b = g.cluster_box(c).unwrap();
        for k in 0..3 {
            let tol = 1e-4 * (1.0 + p[k].abs());
            assert!(
                p[k] >= b[k] - tol && p[k] <= b[k + 3] + tol,
                "{p:?} outside box {b:?} of cluster {c}"
            );
        }
        c
    }

    /// The previous symmetric box formula, kept as the reference for
    /// REQ-CAM-004 deliverable 7 (symmetric results unchanged).
    fn old_symmetric_boxes(
        dims: [u32; 3],
        fov_y: f32,
        aspect: f32,
        near: f32,
        far: f32,
    ) -> Vec<[f32; 6]> {
        let g = ClusterGrid::new(dims, fov_y, aspect, near, far);
        let (fov_y, aspect, _, _) = sanitize(fov_y, aspect, near, far);
        let tan_half_y = (0.5 * fov_y).tan();
        let dims = g.dims();
        let mut out = Vec::new();
        for z in 0..dims[2] {
            let d0 = g.slice_near(z);
            let d1 = g.slice_near(z + 1);
            for y in 0..dims[1] {
                let y0 = -1.0 + 2.0 * y as f32 / dims[1] as f32;
                let y1 = -1.0 + 2.0 * (y + 1) as f32 / dims[1] as f32;
                for x in 0..dims[0] {
                    let x0 = -1.0 + 2.0 * x as f32 / dims[0] as f32;
                    let x1 = -1.0 + 2.0 * (x + 1) as f32 / dims[0] as f32;
                    let sx = tan_half_y * aspect;
                    let sy = tan_half_y;
                    let xs = [x0 * d0 * sx, x0 * d1 * sx, x1 * d0 * sx, x1 * d1 * sx];
                    let ys = [y0 * d0 * sy, y0 * d1 * sy, y1 * d0 * sy, y1 * d1 * sy];
                    let min = |v: [f32; 4]| v.into_iter().fold(f32::INFINITY, f32::min);
                    let max = |v: [f32; 4]| v.into_iter().fold(f32::NEG_INFINITY, f32::max);
                    out.push([min(xs), min(ys), -d1, max(xs), max(ys), -d0]);
                }
            }
        }
        out
    }

    /// REQ-CAM-004: symmetric projections give exactly the previous boxes
    /// (`new` and `for_camera`), and `from_projection` of the symmetric
    /// matrix agrees with them at the ulp level.
    #[test]
    fn symmetric_grid_is_unchanged_req_cam_004() {
        for &(fov, aspect) in &[(0.9f32, 1.5f32), (0.6, 9.0 / 16.0), (1.2, 16.0 / 9.0)] {
            let g = ClusterGrid::new(DEFAULT_CLUSTER_DIMS, fov, aspect, 0.05, 20.0);
            assert_eq!(
                g.boxes,
                old_symmetric_boxes(DEFAULT_CLUSTER_DIMS, fov, aspect, 0.05, 20.0)
            );
            let cam = shifted_camera(fov, aspect, [0.0, 0.0]);
            let gc = ClusterGrid::for_camera(&cam);
            assert_eq!(gc, g, "for_camera of a symmetric camera equals new");
            assert_eq!(
                gc.projection_terms(),
                [cam.proj[0][0], cam.proj[1][1], 0.0, 0.0]
            );
            let gp = ClusterGrid::from_projection(DEFAULT_CLUSTER_DIMS, &cam.proj, 0.05, 20.0);
            assert_eq!(gp.projection_terms(), gc.projection_terms());
            assert_eq!(gp.cluster_count(), g.cluster_count());
            for i in 0..g.cluster_count() {
                let (a, b) = (g.cluster_box(i).unwrap(), gp.cluster_box(i).unwrap());
                for k in 0..6 {
                    assert!(
                        (a[k] - b[k]).abs() <= 1e-6 * (1.0 + a[k].abs()),
                        "{a:?} {b:?}"
                    );
                }
            }
            // Same cluster for interior points.
            for &p in &[
                [0.11f32, 0.23, -1.01],
                [-0.52, -0.31, -2.53],
                [3.1, -1.05, -15.2],
            ] {
                assert_eq!(g.cluster_of(p), gp.cluster_of(p));
            }
        }
    }

    /// REQ-CAM-004: off-axis (Cabinet) projections at 9:16 and 16:9: a view
    /// point that projects inside NDC lies in the box of the cluster
    /// `cluster_of` returns, and that cluster is the shader's pixel tile.
    #[test]
    fn offaxis_point_in_box_and_round_trip_req_cam_004() {
        let shifts = [
            [0.5f32, 0.3],
            [-0.5, 0.3],
            [0.5, -0.3],
            [-0.5, -0.3],
            [0.0, 1.4],
            [-1.6, 0.0],
        ];
        for &aspect in &[9.0f32 / 16.0, 16.0 / 9.0] {
            for &shift in &shifts {
                let cam = shifted_camera(0.8, aspect, shift);
                let g = ClusterGrid::for_camera(&cam);
                assert_eq!(g.projection_terms()[2..], shift);
                let dims = g.dims();
                let mut checked = 0;
                for &d in &[0.051f32, 0.3, 1.7, 7.0, 19.9] {
                    for iy in 0..=12 {
                        for ix in 0..=12 {
                            let n = [
                                -0.999 + 1.998 * ix as f32 / 12.0,
                                -0.999 + 1.998 * iy as f32 / 12.0,
                            ];
                            let p = unproject(&cam.proj, n, d);
                            let back = ndc(&cam.proj, p);
                            assert!((back[0] - n[0]).abs() < 1e-4 && (back[1] - n[1]).abs() < 1e-4);
                            let c = assert_in_box(&g, p);
                            let (tx, ty) = shader_tile(back, dims);
                            let (cx, cy) = (c as u32 % dims[0], c as u32 / dims[0] % dims[1]);
                            // Away from tile edges the CPU and pixel tiles agree.
                            let frac = |v: f32, k: u32| ((v + 1.0) * 0.5 * k as f32).fract();
                            let inner = |v: f32, k: u32| (0.01..0.99).contains(&frac(v, k));
                            if inner(back[0], dims[0]) && inner(back[1], dims[1]) {
                                assert_eq!((cx, cy), (tx, ty), "shift {shift:?} n {n:?}");
                            }
                            checked += 1;
                        }
                    }
                }
                assert_eq!(checked, 5 * 13 * 13);
                // Points off screen are in no cluster.
                assert_eq!(g.cluster_of(unproject(&cam.proj, [1.05, 0.0], 1.0)), None);
                assert_eq!(g.cluster_of(unproject(&cam.proj, [0.0, -1.05], 1.0)), None);
            }
        }
    }

    /// REQ-CAM-004: the old symmetric boxes put an off-axis pixel in the
    /// wrong place, the projection-derived ones do not (the defect).
    #[test]
    fn offaxis_boxes_differ_from_symmetric_req_cam_004() {
        let cam = shifted_camera(0.8, 9.0 / 16.0, [0.5, 0.3]);
        let sym = ClusterGrid::new(
            DEFAULT_CLUSTER_DIMS,
            cam.fov_y,
            cam.aspect,
            cam.near,
            cam.far,
        );
        let off = ClusterGrid::for_camera(&cam);
        // Left screen edge, mid height, depth 2.
        let p = unproject(&cam.proj, [-0.97, 0.0], 2.0);
        assert!(off.cluster_of(p).is_some());
        assert_ne!(sym.cluster_of(p), off.cluster_of(p));
        let c = off.cluster_of(p).unwrap() as u32;
        assert_eq!(c % 16, 0, "left edge pixel is in tile column 0");
    }

    /// REQ-CAM-004: `matches` compares the projection entries, so a
    /// changed shift or scale rebuilds the grid.
    #[test]
    fn matches_tracks_projection_req_cam_004() {
        let mut cam = shifted_camera(0.8, 16.0 / 9.0, [0.5, 0.3]);
        let g = ClusterGrid::for_camera(&cam);
        assert!(g.matches(DEFAULT_CLUSTER_DIMS, &cam));
        assert!(!g.matches([8, 9, 24], &cam));
        cam.proj[2][0] = 0.25;
        assert!(!g.matches(DEFAULT_CLUSTER_DIMS, &cam));
        cam.proj[2][0] = 0.5;
        cam.proj[2][1] = -0.3;
        assert!(!g.matches(DEFAULT_CLUSTER_DIMS, &cam));
        cam.proj[2][1] = 0.3;
        assert!(g.matches(DEFAULT_CLUSTER_DIMS, &cam));
        cam.proj[0][0] *= 1.01;
        assert!(!g.matches(DEFAULT_CLUSTER_DIMS, &cam));
        cam.proj[0][0] /= 1.01;
        cam.proj[1][1] *= 0.99;
        assert!(!g.matches(DEFAULT_CLUSTER_DIMS, &cam));
        // A shift back to zero matches the symmetric grid again.
        let sym = shifted_camera(0.8, 16.0 / 9.0, [0.0, 0.0]);
        let gs = ClusterGrid::for_camera(&sym);
        assert!(gs.matches(DEFAULT_CLUSTER_DIMS, &sym));
        assert!(!g.matches(DEFAULT_CLUSTER_DIMS, &sym));
        assert!(!gs.matches(DEFAULT_CLUSTER_DIMS, &cam));
        let mut far = sym;
        far.far = 30.0;
        assert!(!gs.matches(DEFAULT_CLUSTER_DIMS, &far));
    }

    /// Brute-force conservativeness: every point of `pts` within a light's
    /// range has that light in its cluster's list.
    fn assert_conservative(
        g: &ClusterGrid,
        view: &Mat4,
        lights: &[PointLight],
        pts: &[[f32; 3]],
    ) -> usize {
        let mut out = ClusterAssignment::new();
        assign_lights(g, view, lights, &mut out);
        assert!(out.max_count() as usize <= MAX_LIGHTS);
        let mut lit = 0;
        for &p in pts {
            let Some(c) = g.cluster_of(p) else { continue };
            for (i, l) in lights.iter().enumerate() {
                let lc = transform_point(view, l.position);
                let d2: f32 = (0..3).map(|k| (p[k] - lc[k]) * (p[k] - lc[k])).sum();
                if d2 <= l.range * l.range {
                    lit += 1;
                    assert!(
                        out.lights_of(c).contains(&(i as u32)),
                        "light {i} reaches {p:?} but is not in cluster {c}"
                    );
                }
            }
        }
        lit
    }

    /// SPEC 5.1/5.2, REQ-VIS-005: same projection, distinct grids, fresh
    /// light lists on every pass. The main grid survives a probe shift.
    #[test]
    fn probe_grid_switches_without_changing_main_view() {
        let cam = shifted_camera(1.0, 1.0, [0.0; 2]);
        let mut grids = ClusterGrids::default();
        let mut out = ClusterAssignment::new();
        let p = [0.0, 0.0, -1.0];
        let mut lights = [PointLight::new(p, [1.0; 3], 1.0, 0.1); MAX_LIGHTS];
        let expected: Vec<_> = (0..MAX_LIGHTS as u32).collect();
        for probe in [false, true, false] {
            let g = grids.for_view(&cam, probe);
            assert_eq!(g.dims(), if probe { [4, 4, 12] } else { [16, 9, 24] });
            let c = g.cluster_of(p).unwrap();
            for z in [-1.0, 1.0] {
                lights[0].position[2] = z;
                assign_lights(g, &crate::pbr::math::IDENTITY, &lights, &mut out);
                assert_eq!(out.ranges().len(), g.cluster_count());
                assert_eq!(out.lights_of(c), &expected[usize::from(z > 0.0)..]);
            }
            if probe {
                let mut changed = cam;
                changed.proj[2][0] = 0.25;
                let shifted = grids.for_view(&changed, true);
                assert!(shifted.matches(PROBE_CLUSTER_DIMS, &changed));
                assert!(!shifted.matches(PROBE_CLUSTER_DIMS, &cam));
                assert!(
                    grids
                        .main
                        .as_ref()
                        .unwrap()
                        .matches(DEFAULT_CLUSTER_DIMS, &cam)
                );
            }
        }
    }

    /// SPEC 5.1/5.2, REQ-VIS-005: the fallback alternates projections
    /// in the original single cache. Only compact probes retain two grids.
    #[test]
    fn probe_projection_cache_tracks_the_selected_path() {
        let main = shifted_camera(0.8, 16.0 / 9.0, [0.25, 0.0]);
        let face = shifted_camera(core::f32::consts::FRAC_PI_2, 1.0, [0.0; 2]);
        for compact in [false, true] {
            let mut grids = ClusterGrids::default();
            assert!(
                grids
                    .for_view(&main, false)
                    .matches(DEFAULT_CLUSTER_DIMS, &main)
            );
            assert!(grids.probe.is_none());

            let dims = if compact {
                PROBE_CLUSTER_DIMS
            } else {
                DEFAULT_CLUSTER_DIMS
            };
            assert!(grids.for_view(&face, compact).matches(dims, &face));
            let cached = if compact { &main } else { &face };
            assert!(
                grids
                    .main
                    .as_ref()
                    .unwrap()
                    .matches(DEFAULT_CLUSTER_DIMS, cached)
            );
            assert_eq!(grids.probe.is_some(), compact);

            assert!(
                grids
                    .for_view(&main, false)
                    .matches(DEFAULT_CLUSTER_DIMS, &main)
            );
            if compact {
                assert!(
                    grids
                        .probe
                        .as_ref()
                        .unwrap()
                        .matches(PROBE_CLUSTER_DIMS, &face)
                );
            } else {
                assert!(grids.probe.is_none());
            }
        }
    }

    /// REQ-CAM-004: under an off-axis projection (9:16 and 16:9) a light
    /// near each screen edge is listed in every cluster it can reach.
    #[test]
    fn offaxis_lights_near_each_edge_are_conservative_req_cam_004() {
        for &aspect in &[9.0f32 / 16.0, 16.0 / 9.0] {
            for &shift in &[[0.5f32, 0.3], [-0.5, -0.3], [0.0, 1.2]] {
                let cam = shifted_camera(0.8, aspect, shift);
                let g = ClusterGrid::for_camera(&cam);
                // Inverse of the rigid view matrix: world = R^T (v - t).
                let inv = |v: [f32; 3]| {
                    let t = [cam.view[3][0], cam.view[3][1], cam.view[3][2]];
                    let d = [v[0] - t[0], v[1] - t[1], v[2] - t[2]];
                    [0, 1, 2].map(|c| (0..3).map(|r| cam.view[c][r] * d[r]).sum::<f32>())
                };
                let edges = [[-0.97f32, 0.0], [0.97, 0.0], [0.0, -0.97], [0.0, 0.97]];
                let lights: Vec<PointLight> = edges
                    .iter()
                    .map(|&n| {
                        PointLight::new(inv(unproject(&cam.proj, n, 1.5)), [1.0; 3], 1.0, 0.2)
                    })
                    .collect();
                for (l, &n) in lights.iter().zip(&edges) {
                    let v = transform_point(&cam.view, l.position);
                    let back = ndc(&cam.proj, v);
                    assert!((back[0] - n[0]).abs() < 1e-3 && (back[1] - n[1]).abs() < 1e-3);
                }
                let mut pts = Vec::new();
                for k in 0..30 {
                    let d = 1.25 + 0.5 * k as f32 / 29.0;
                    for iy in 0..=40 {
                        for ix in 0..=40 {
                            let n = [-1.0 + 2.0 * ix as f32 / 40.0, -1.0 + 2.0 * iy as f32 / 40.0];
                            pts.push(unproject(&cam.proj, n.map(|v| v.clamp(-0.9999, 0.9999)), d));
                        }
                    }
                }
                let lit = assert_conservative(&g, &cam.view, &lights, &pts);
                assert!(lit > 100, "the sweep reaches lit points ({lit})");
            }
        }
    }

    /// REQ-CAM-004: degenerate projection entries never panic or give NaN
    /// boxes; `for_camera` falls back to the symmetric grid of
    /// fov_y/aspect, `from_projection` to the default symmetric projection.
    #[test]
    fn degenerate_projection_falls_back_req_cam_004() {
        let base = shifted_camera(0.8, 16.0 / 9.0, [0.0, 0.0]);
        let sym = ClusterGrid::new(
            DEFAULT_CLUSTER_DIMS,
            base.fov_y,
            base.aspect,
            base.near,
            base.far,
        );
        let default = ClusterGrid::new([4, 3, 5], f32::NAN, f32::NAN, 0.05, 20.0);
        let bad: [(usize, usize, f32); 10] = [
            (0, 0, f32::NAN),
            (0, 0, f32::INFINITY),
            (0, 0, 0.0),
            (0, 0, -1.0),
            (0, 0, f32::from_bits(1)),
            (1, 1, f32::NAN),
            (1, 1, -0.5),
            (2, 0, f32::NAN),
            (2, 1, f32::INFINITY),
            (2, 1, f32::NEG_INFINITY),
        ];
        for &(c, r, v) in &bad {
            let mut cam = base;
            cam.proj[c][r] = v;
            let g = ClusterGrid::for_camera(&cam);
            assert_eq!(g, sym, "for_camera fallback for proj[{c}][{r}] = {v}");
            assert!(g.matches(DEFAULT_CLUSTER_DIMS, &cam));
            let gp = ClusterGrid::from_projection([4, 3, 5], &cam.proj, 0.05, 20.0);
            assert_eq!(
                gp, default,
                "from_projection fallback for proj[{c}][{r}] = {v}"
            );
            assert_eq!(
                gp.projection_terms(),
                [
                    1.0 / (core::f32::consts::FRAC_PI_8).tan(),
                    1.0 / (core::f32::consts::FRAC_PI_8).tan(),
                    0.0,
                    0.0
                ]
            );
        }
        // Degenerate near/far are sanitised; extreme but finite shifts give
        // no NaN boxes.
        let mut proj = base.proj;
        proj[2][0] = 1e30;
        proj[2][1] = -1e30;
        let g = ClusterGrid::from_projection([4, 3, 5], &proj, f32::NAN, -1.0);
        assert!(g.near() > 0.0 && g.far() > g.near());
        for i in 0..g.cluster_count() {
            assert!(g.cluster_box(i).unwrap().iter().all(|v| !v.is_nan()));
        }
        assert_eq!(g.cluster_of([f32::NAN, 0.0, -1.0]), None);
        let mut out = ClusterAssignment::new();
        assign_lights(
            &g,
            &base.view,
            &[PointLight::new([0.0; 3], [1.0; 3], 1.0, 1.0)],
            &mut out,
        );
        assert!(out.max_count() <= 1);
    }

    /// REQ-CAM-004: a shift that makes one frustum side vertical (|s| = 1)
    /// or puts the optical axis off screen (|s| > 1) still gives boxes that
    /// hold every point of their cluster, checked on all corners.
    #[test]
    fn extreme_shift_boxes_hold_their_corners_req_cam_004() {
        for &shift in &[[1.0f32, 0.0], [-1.0, 1.0], [2.5, -1.7]] {
            let mut proj = perspective(0.7, 9.0 / 16.0, 0.05, 20.0);
            proj[2][0] = shift[0];
            proj[2][1] = shift[1];
            let g = ClusterGrid::from_projection([6, 5, 4], &proj, 0.05, 20.0);
            let dims = g.dims();
            for z in 0..dims[2] {
                for y in 0..dims[1] {
                    for x in 0..dims[0] {
                        let b = g.cluster_box(g.index(x, y, z)).unwrap();
                        for d in [g.slice_near(z), g.slice_near(z + 1)] {
                            for nx in [x, x + 1] {
                                for ny in [y, y + 1] {
                                    let n = [
                                        -1.0 + 2.0 * nx as f32 / dims[0] as f32,
                                        -1.0 + 2.0 * ny as f32 / dims[1] as f32,
                                    ];
                                    let p = unproject(&proj, n, d);
                                    for k in 0..3 {
                                        let tol = 1e-5 * (1.0 + p[k].abs());
                                        assert!(p[k] >= b[k] - tol && p[k] <= b[k + 3] + tol);
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if shift[0] == 1.0 {
                // The left frustum side is the plane x = 0.
                assert!(g.cluster_box(0).unwrap()[0].abs() < 1e-6);
            }
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(64))]

        /// SPEC 5.1/5.2: a light just across a tile or cube face boundary
        /// must reach a fragment inside the face, including at slice edges.
        #[test]
        fn probe_boundary_lights_are_conservative(
            tile in 0u32..=4,
            slice in 1u32..12,
            y in -0.999f32..0.999,
            side in prop::bool::ANY,
        ) {
            let cam = shifted_camera(core::f32::consts::FRAC_PI_2, 1.0, [0.0; 2]);
            let mut grids = ClusterGrids::default();
            let g = grids.for_view(&cam, true);
            let d = g.slice_near(slice);
            let edge = tile as f32 * 0.5 - 1.0;
            let sign = if tile == 0 || (tile < 4 && side) { 1.0 } else { -1.0 };
            let p = unproject(&cam.proj, [edge + sign * 0.001, y], d);
            let pos = unproject(&cam.proj, [edge - sign * 0.001, y], d * 1.001);
            let light = PointLight::new(pos, [1.0; 3], 1.0, 0.01 * d);
            prop_assert_eq!(assert_conservative(g, &crate::pbr::math::IDENTITY, &[light], &[p]), 1);
        }

        /// REQ-CAM-004: for random shift, aspect, fov and point, the point
        /// lies in the box of its cluster and a light reaching it is listed
        /// there (conservative assignment).
        #[test]
        fn offaxis_point_in_box_and_conservative_req_cam_004(
            sx in -2.0f32..2.0,
            sy in -2.0f32..2.0,
            aspect in 0.4f32..2.5,
            fov in 0.3f32..1.6,
            nx in -0.999f32..0.999,
            ny in -0.999f32..0.999,
            t in 0.0f32..1.0,
            off in prop::array::uniform3(-0.5f32..0.5),
            range in 0.01f32..1.0,
        ) {
            let cam = shifted_camera(fov, aspect, [sx, sy]);
            let g = ClusterGrid::for_camera(&cam);
            let d = cam.near * (cam.far / cam.near).powf(t * 0.999);
            let p = unproject(&cam.proj, [nx, ny], d);
            let back = ndc(&cam.proj, p);
            prop_assert!((back[0] - nx).abs() < 1e-3 && (back[1] - ny).abs() < 1e-3);
            let c = g.cluster_of(p);
            prop_assert!(c.is_some());
            let b = g.cluster_box(c.unwrap()).unwrap();
            for k in 0..3 {
                let tol = 1e-4 * (1.0 + p[k].abs());
                prop_assert!(p[k] >= b[k] - tol && p[k] <= b[k + 3] + tol, "{:?} {:?}", p, b);
            }
            // A light within `range` of p (placed in view space, mapped to
            // world through the inverse rigid view).
            let len = (off[0] * off[0] + off[1] * off[1] + off[2] * off[2]).sqrt().max(1e-6);
            let s = range * 0.999 / len.max(1.0);
            let lv = [p[0] + off[0] * s, p[1] + off[1] * s, p[2] + off[2] * s];
            let tr = [cam.view[3][0], cam.view[3][1], cam.view[3][2]];
            let dv = [lv[0] - tr[0], lv[1] - tr[1], lv[2] - tr[2]];
            let world = [0, 1, 2].map(|c| (0..3).map(|r| cam.view[c][r] * dv[r]).sum::<f32>());
            let light = PointLight::new(world, [1.0; 3], 1.0, range);
            assert_conservative(&g, &cam.view, &[light], &[p]);
        }
    }

    /// REQ-CAM-004: `ndc` above agrees with the renderer's view-projection
    /// for a shifted camera (the formula the grid inverts).
    #[test]
    fn ndc_formula_matches_view_proj_req_cam_004() {
        let cam = shifted_camera(0.8, 9.0 / 16.0, [0.5, -0.3]);
        let vp = mul(&cam.proj, &cam.view);
        let w = [0.2f32, 0.1, 0.3];
        let v = transform_point(&cam.view, w);
        let clip = |m: &Mat4, r: usize| m[0][r] * w[0] + m[1][r] * w[1] + m[2][r] * w[2] + m[3][r];
        let n = ndc(&cam.proj, v);
        assert!((clip(&vp, 0) / clip(&vp, 3) - n[0]).abs() < 1e-5);
        assert!((clip(&vp, 1) / clip(&vp, 3) - n[1]).abs() < 1e-5);
        let d = -v[2];
        assert!((cam.proj[0][0] * v[0] / d - 0.5 - n[0]).abs() < 1e-5);
        assert!((cam.proj[1][1] * v[1] / d + 0.3 - n[1]).abs() < 1e-5);
    }
}
