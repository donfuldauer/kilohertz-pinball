//! Shared helpers of the Parts kit I spec tests (issue #104, KP-024,
//! SPEC §7.4 REQ-VIS-001 / REQ-VIS-006), written by the Independent Tester
//! from the brief and the published APIs alone: point-to-triangle distance,
//! the bat-frame mapping and physics-bat oracle, the fixture bundle writer
//! and loader. Included with `#[path]`; an empty test crate on its own.
#![allow(dead_code)]

use glam::Vec3;
use pin_assets::{GltfScene, LoadedTable, MeshData, Vfs, load_gltf, load_table};
use pin_core::fmath::{max_f64, min_f64};
use pin_core::ids::{CoilId, FlipperId, SwitchId};
use pin_core::schema::table::{FlipperDef, NameResolver};
use pin_core::schema::{LayoutManifest, PhysicsDefaults, TableManifest};
use pin_core::{CabinetInput, FlipperConfig, FlipperShape, FlipperStagingMode};
use pin_physics::flipper::{BatPoint, BatShape, FlipperTuning, StraightCapsule, plane_axes};
use pin_physics::flipper_banana::CurvedBanana;
use pin_physics::world::CubicSpline;
use pin_tablegen::layout::{GeneratedTable, generate, parse_layout, write_bundle};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

/// SPEC §7.4 REQ-VIS-001: visual and collision surfaces agree within 0.5 mm.
pub const TOL_MM: f64 = 0.5;
/// The same tolerance in metres (physics oracle units).
pub const TOL_M: f32 = 0.0005;
/// Prefix of every visual node (published API `VISUAL_PREFIX`).
pub const VISUAL: &str = "visual:";

// ------------------------------------------------------------------ vectors

pub type V3 = [f64; 3];

pub fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
pub fn add(a: V3, b: V3) -> V3 {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}
pub fn scale(a: V3, s: f64) -> V3 {
    [a[0] * s, a[1] * s, a[2] * s]
}
pub fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
pub fn cross(a: V3, b: V3) -> V3 {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}
pub fn norm(a: V3) -> f64 {
    libm::sqrt(dot(a, a))
}
pub fn dist(a: V3, b: V3) -> f64 {
    norm(sub(a, b))
}
pub fn unit(a: V3) -> V3 {
    scale(a, 1.0 / norm(a))
}
pub fn f64v(a: [f32; 3]) -> V3 {
    [f64::from(a[0]), f64::from(a[1]), f64::from(a[2])]
}
pub fn from_glam(v: Vec3) -> V3 {
    f64v(v.to_array())
}
pub fn to_glam(v: V3) -> Vec3 {
    Vec3::new(v[0] as f32, v[1] as f32, v[2] as f32)
}
/// Plan (x, y) distance.
pub fn plan_dist(a: V3, b: V3) -> f64 {
    libm::hypot(a[0] - b[0], a[1] - b[1])
}

/// Distance from `p` to the segment `a`–`b`.
pub fn point_segment_distance(p: V3, a: V3, b: V3) -> f64 {
    let ab = sub(b, a);
    let l2 = dot(ab, ab);
    if l2 <= 0.0 {
        return dist(p, a);
    }
    let t = (dot(sub(p, a), ab) / l2).clamp(0.0, 1.0);
    dist(p, add(a, scale(ab, t)))
}

/// Distance from `p` to the triangle `a b c` (closest-point regions, Ericson
/// "Real-Time Collision Detection" 5.1.5). A degenerate triangle falls back to
/// its edges.
pub fn point_triangle_distance(p: V3, a: V3, b: V3, c: V3) -> f64 {
    let ab = sub(b, a);
    let ac = sub(c, a);
    let n = cross(ab, ac);
    if norm(n) <= 1e-12 * max_f64(dot(ab, ab) + dot(ac, ac), 1e-30) {
        return min_f64(
            point_segment_distance(p, a, b),
            min_f64(
                point_segment_distance(p, b, c),
                point_segment_distance(p, c, a),
            ),
        );
    }
    let ap = sub(p, a);
    let d1 = dot(ab, ap);
    let d2 = dot(ac, ap);
    if d1 <= 0.0 && d2 <= 0.0 {
        return dist(p, a);
    }
    let bp = sub(p, b);
    let d3 = dot(ab, bp);
    let d4 = dot(ac, bp);
    if d3 >= 0.0 && d4 <= d3 {
        return dist(p, b);
    }
    let vc = d1 * d4 - d3 * d2;
    if vc <= 0.0 && d1 >= 0.0 && d3 <= 0.0 {
        let v = d1 / (d1 - d3);
        return dist(p, add(a, scale(ab, v)));
    }
    let cp = sub(p, c);
    let d5 = dot(ab, cp);
    let d6 = dot(ac, cp);
    if d6 >= 0.0 && d5 <= d6 {
        return dist(p, c);
    }
    let vb = d5 * d2 - d1 * d6;
    if vb <= 0.0 && d2 >= 0.0 && d6 <= 0.0 {
        let w = d2 / (d2 - d6);
        return dist(p, add(a, scale(ac, w)));
    }
    let va = d3 * d6 - d5 * d4;
    if va <= 0.0 && (d4 - d3) >= 0.0 && (d5 - d6) >= 0.0 {
        let w = (d4 - d3) / ((d4 - d3) + (d5 - d6));
        return dist(p, add(b, scale(sub(c, b), w)));
    }
    let denom = 1.0 / (va + vb + vc);
    let v = vb * denom;
    let w = vc * denom;
    dist(p, add(a, add(scale(ab, v), scale(ac, w))))
}

/// Smallest distance from `p` to any of `tris` (infinity for none).
pub fn dist_to_tris(p: V3, tris: &[[V3; 3]]) -> f64 {
    tris.iter()
        .map(|t| point_triangle_distance(p, t[0], t[1], t[2]))
        .fold(f64::INFINITY, min_f64)
}

/// Distance from `p` to the polyline `pts` (closed when `closed`).
pub fn dist_to_polyline(p: V3, pts: &[V3], closed: bool) -> f64 {
    let mut d = f64::INFINITY;
    if pts.len() == 1 {
        return dist(p, pts[0]);
    }
    for w in pts.windows(2) {
        d = min_f64(d, point_segment_distance(p, w[0], w[1]));
    }
    if closed && pts.len() > 2 {
        d = min_f64(d, point_segment_distance(p, pts[pts.len() - 1], pts[0]));
    }
    d
}

// ------------------------------------------------------------------ meshes

/// Every primitive of the scene called `name` (a node may carry several).
pub fn nodes<'a>(scene: &'a GltfScene, name: &str) -> Vec<&'a MeshData> {
    scene.meshes.iter().filter(|m| m.name == name).collect()
}

/// Whether the scene has a node called `name`.
pub fn has(scene: &GltfScene, name: &str) -> bool {
    scene.meshes.iter().any(|m| m.name == name)
}

/// World-space positions of a primitive, millimetres (column-major node
/// transform applied, metres to mm).
pub fn world_mm(m: &MeshData) -> Vec<V3> {
    let t = &m.transform;
    m.positions
        .iter()
        .map(|p| {
            let mut o = [0.0f64; 3];
            for (r, v) in o.iter_mut().enumerate() {
                *v = f64::from(t[0][r]) * f64::from(p[0])
                    + f64::from(t[1][r]) * f64::from(p[1])
                    + f64::from(t[2][r]) * f64::from(p[2])
                    + f64::from(t[3][r]);
                *v *= 1000.0;
            }
            o
        })
        .collect()
}

/// World-space triangles of a primitive, millimetres.
pub fn tris_mm(m: &MeshData) -> Vec<[V3; 3]> {
    let w = world_mm(m);
    m.indices
        .chunks_exact(3)
        .filter(|c| c.iter().all(|&i| (i as usize) < w.len()))
        .map(|c| [w[c[0] as usize], w[c[1] as usize], w[c[2] as usize]])
        .collect()
}

/// All world vertices (mm) of every primitive called `name`.
pub fn node_vertices(scene: &GltfScene, name: &str) -> Vec<V3> {
    nodes(scene, name).into_iter().flat_map(world_mm).collect()
}

/// All world triangles (mm) of every primitive called `name`.
pub fn node_tris(scene: &GltfScene, name: &str) -> Vec<[V3; 3]> {
    nodes(scene, name).into_iter().flat_map(tris_mm).collect()
}

/// Largest distance of any vertex of `a` from the surface `b` (mm).
pub fn one_sided(a: &[V3], b: &[[V3; 3]]) -> (f64, V3) {
    let mut worst = (0.0, [0.0; 3]);
    for &p in a {
        let d = dist_to_tris(p, b);
        if d > worst.0 || d.is_nan() {
            worst = (d, p);
        }
    }
    worst
}

/// Highest vertex z (mm) of a node.
pub fn top_mm(scene: &GltfScene, name: &str) -> f64 {
    node_vertices(scene, name)
        .iter()
        .map(|p| p[2])
        .fold(f64::NEG_INFINITY, max_f64)
}

/// Distance (mm) from `p` to the surface of the solid vertical cylinder of
/// radius `r` on plan centre `c`, from z = 0 to z = `h` (side, top disk and
/// bottom disk).
pub fn dist_to_cylinder(p: V3, c: [f64; 2], r: f64, h: f64) -> f64 {
    let rho = libm::hypot(p[0] - c[0], p[1] - c[1]);
    let out_z = max_f64(max_f64(-p[2], p[2] - h), 0.0);
    let side = libm::hypot(rho - r, out_z);
    let out_r = max_f64(rho - r, 0.0);
    let top = libm::hypot(p[2] - h, out_r);
    let bottom = libm::hypot(p[2], out_r);
    min_f64(side, min_f64(top, bottom))
}

// ------------------------------------------------------------------ fixtures

/// `crates/pin_tablegen/tests/fixtures/parts_kit`.
pub fn fixture_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/parts_kit")
}

/// The Appendix A example bundle of pin_assets (read-only): its rules,
/// backglass, audio and display files back every bundle written here.
pub fn apex_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../pin_assets/tests/fixtures/apex")
}

/// The fixture layout (`fixtures/parts_kit/layout.toml`).
pub fn layout() -> LayoutManifest {
    let text = std::fs::read_to_string(fixture_dir().join("layout.toml")).unwrap();
    parse_layout(&text).unwrap_or_else(|e| panic!("parts_kit layout: {e}"))
}

/// The fixture base table (`fixtures/parts_kit/table.toml`).
pub fn base_table() -> TableManifest {
    let text = std::fs::read_to_string(fixture_dir().join("table.toml")).unwrap();
    TableManifest::from_toml_str(&text).unwrap_or_else(|e| panic!("parts_kit table: {e}"))
}

/// `generate` on the fixture.
pub fn generated() -> GeneratedTable {
    generate(&layout(), &base_table()).unwrap_or_else(|e| panic!("generate: {e}"))
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    let mut entries: Vec<_> = std::fs::read_dir(from)
        .unwrap()
        .map(|e| e.unwrap())
        .collect();
    entries.sort_by_key(|e| e.file_name());
    for entry in entries {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// A temporary bundle folder, removed on drop.
pub struct Bundle(pub PathBuf);

impl Drop for Bundle {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Bundle {
    /// A fresh copy of the apex example bundle (plus the `backbox.glb` its
    /// backglass names) in a folder unique to this process, `tag` and call.
    pub fn fresh(tag: &str) -> Bundle {
        static N: AtomicUsize = AtomicUsize::new(0);
        let dir = std::env::temp_dir().join(format!(
            "pin_tablegen_parts_kit_{tag}_{}_{}",
            std::process::id(),
            N.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        copy_dir(&apex_dir(), &dir);
        std::fs::write(dir.join("backbox.glb"), b"placeholder").unwrap();
        Bundle(dir)
    }

    /// `generated` written (with `write_bundle`) into a fresh bundle.
    pub fn with(generated: &GeneratedTable, tag: &str) -> Bundle {
        let b = Bundle::fresh(tag);
        write_bundle(generated, &b.0).unwrap_or_else(|e| panic!("write_bundle: {e}"));
        b
    }

    /// The bundle loaded with `pin_assets`: `load_table` and `load_gltf` of
    /// its playfield mesh.
    pub fn load(&self) -> (LoadedTable, GltfScene) {
        let vfs = Vfs::open(&self.0).unwrap();
        let table = load_table(&vfs).unwrap_or_else(|e| panic!("load_table: {e}"));
        let scene = load_gltf(&vfs, &table.manifest.meta.playfield_mesh)
            .unwrap_or_else(|e| panic!("load_gltf: {e}"));
        (table, scene)
    }

    /// The bundle folder as the `validate` command's argument list.
    pub fn arg(&self) -> Vec<String> {
        vec![self.0.to_string_lossy().into_owned()]
    }
}

/// The fixture generated, written and loaded.
pub fn fixture_bundle(tag: &str) -> (Bundle, LoadedTable, GltfScene) {
    let b = Bundle::with(&generated(), tag);
    let (t, s) = b.load();
    (b, t, s)
}

/// The largest declared ball diameter of a table, mm (the standard ball when
/// none is declared), read from pin_core's built-in profiles.
pub fn ball_diameter_mm(table: &TableManifest) -> f64 {
    let names: Vec<&str> = if table.balls.profiles.is_empty() {
        vec!["standard_steel"]
    } else {
        table.balls.profiles.iter().map(String::as_str).collect()
    };
    names
        .iter()
        .map(|n| {
            f64::from(
                pin_core::builtin_profile(n)
                    .unwrap_or_else(|| panic!("unknown profile {n}"))
                    .diameter_m,
            ) * 1000.0
        })
        .fold(0.0, max_f64)
}

/// The centre line of a `[[splines]]` entry (mm) sampled finely with
/// pin_physics' own spline (`interpolate`, or `interpolate_closed` for a loop).
pub fn spline_samples_mm(points: &[[f32; 3]]) -> Vec<V3> {
    let pts: Vec<Vec3> = points
        .iter()
        .map(|p| Vec3::new(p[0], p[1], p[2]) * 0.001)
        .collect();
    let closed = pts.len() >= 4 && pts[0] == pts[pts.len() - 1];
    let spline = if closed {
        CubicSpline::interpolate_closed(&pts)
    } else {
        CubicSpline::interpolate(&pts)
    }
    .unwrap_or_else(|e| panic!("spline: {e:?}"));
    let n = (spline.segment_count() * 400).max(400);
    let max_t = spline.max_t();
    (0..=n)
        .map(|i| scale(from_glam(spline.point(max_t * i as f32 / n as f32)), 1000.0))
        .collect()
}

// ------------------------------------------------------------------ flippers

/// The physics bat oracle: pin_physics' straight capsule or curved banana,
/// built from the config exactly as the brief specifies (metres,
/// `FlipperTuning::default().bat_height_m` tall).
#[derive(Copy, Clone, Debug)]
pub enum PhysBat {
    Straight(StraightCapsule),
    Banana(CurvedBanana),
}

impl PhysBat {
    pub fn of(cfg: &FlipperConfig) -> PhysBat {
        let h = FlipperTuning::default().bat_height_m;
        match cfg.shape {
            FlipperShape::StraightCapsule {
                length_mm,
                base_radius_mm,
                tip_radius_mm,
            } => PhysBat::Straight(
                StraightCapsule::new(
                    length_mm * 0.001,
                    base_radius_mm * 0.001,
                    tip_radius_mm * 0.001,
                    0.0,
                    h,
                )
                .expect("valid straight capsule"),
            ),
            FlipperShape::CurvedBanana { .. } => {
                PhysBat::Banana(CurvedBanana::from_config(cfg, h).expect("valid banana"))
            }
        }
    }

    pub fn closest(&self, local: Vec3) -> BatPoint {
        match self {
            PhysBat::Straight(s) => s.closest_point(local),
            PhysBat::Banana(b) => b.closest_point(local),
        }
    }

    /// Largest distance of any surface point from the pivot axis, metres.
    pub fn reach(&self) -> f32 {
        match self {
            PhysBat::Straight(s) => s.reach(),
            PhysBat::Banana(b) => b.reach(),
        }
    }

    /// Bat height, metres.
    pub fn height(&self) -> f32 {
        match self {
            PhysBat::Straight(s) => s.height_range().1,
            PhysBat::Banana(b) => b.height_range().1,
        }
    }

    /// In-plane signed distance (metres) of a bat-frame point from the bat's
    /// outline: the oracle queried at mid-height.
    pub fn plan_distance(&self, local: Vec3) -> f32 {
        let mid = Vec3::new(local.x, local.y, self.height() * 0.5);
        self.closest(mid).distance
    }

    /// The bat's centre line in the bat frame (metres, z = 0), sampled.
    pub fn centre_line(&self) -> Vec<V3> {
        match self {
            PhysBat::Straight(s) => vec![[0.0; 3], [f64::from(s.length()), 0.0, 0.0]],
            PhysBat::Banana(b) => (0..=256)
                .map(|i| from_glam(b.centerline_point(i as f32 / 256.0)))
                .collect(),
        }
    }
}

/// The bat frame of a pose (brief oracle): `n = unit(surface_normal)`,
/// `(zero, quarter) = plane_axes(n)`, `x = zero·cos a + quarter·sin a`,
/// `z = n`, `y = n × x`, pivot = base + slide·unit(zipper axis). Metres.
#[derive(Copy, Clone, Debug)]
pub struct BatFrame {
    pub pivot: V3,
    pub x: V3,
    pub y: V3,
    pub z: V3,
}

impl BatFrame {
    pub fn new(cfg: &FlipperConfig, angle_deg: f32, slide_mm: f32) -> BatFrame {
        let n = Vec3::from_array(cfg.surface_normal).normalize();
        let (zero, quarter) = plane_axes(n);
        let a = f64::from(angle_deg).to_radians();
        let (zero, quarter, n) = (from_glam(zero), from_glam(quarter), from_glam(n));
        let x = add(scale(zero, libm::cos(a)), scale(quarter, libm::sin(a)));
        let y = cross(n, x);
        let mut pivot = scale(f64v(cfg.base_position_mm), 0.001);
        if let Some(axis) = cfg.zipper_slide_axis_mm {
            let ax = f64v(axis);
            if norm(ax) > 0.0 {
                pivot = add(pivot, scale(unit(ax), f64::from(slide_mm) * 0.001));
            }
        }
        BatFrame { pivot, x, y, z: n }
    }

    /// World point (metres) into the bat frame.
    pub fn local(&self, world_m: V3) -> Vec3 {
        let d = sub(world_m, self.pivot);
        to_glam([dot(d, self.x), dot(d, self.y), dot(d, self.z)])
    }

    /// Bat-frame point (metres) into the world.
    pub fn world(&self, local: V3) -> V3 {
        add(
            self.pivot,
            add(
                scale(self.x, local[0]),
                add(scale(self.y, local[1]), scale(self.z, local[2])),
            ),
        )
    }
}

/// `|zipper_slide_axis_mm|` (0 for a non-zipper flipper).
pub fn slide_len_mm(cfg: &FlipperConfig) -> f32 {
    cfg.zipper_slide_axis_mm
        .map(|a| norm(f64v(a)) as f32)
        .unwrap_or(0.0)
}

/// A flipper config with the shape and pose given; every other field is a
/// plausible constant (the visual depends on none of them).
pub fn flipper(
    shape: FlipperShape,
    base_mm: [f32; 3],
    normal: [f32; 3],
    rest_deg: f32,
    sweep_deg: f32,
    zipper: Option<[f32; 3]>,
) -> FlipperConfig {
    FlipperConfig {
        id: FlipperId(0),
        coil: CoilId(1),
        eos_switch: SwitchId(25),
        collision_layer: 0,
        base_position_mm: base_mm,
        surface_normal: normal,
        rest_angle_deg: rest_deg,
        sweep_angle_deg: sweep_deg,
        eos_angle_fraction: 0.92,
        shape,
        inertia_kg_m2: 2.5e-4,
        power_torque_nm: 2.0,
        hold_torque_nm: 0.4,
        return_spring_torque_nm: 0.1,
        stop_restitution: 0.2,
        rubber_restitution: 0.6,
        rubber_damping: 0.3,
        staging: FlipperStagingMode::DedicatedButton(CabinetInput::LeftFlipper),
        zipper_slide_axis_mm: zipper,
        zipper_slide_speed_mm_s: if zipper.is_some() { 200.0 } else { 0.0 },
    }
}

pub fn straight(length: f32, base: f32, tip: f32) -> FlipperShape {
    FlipperShape::StraightCapsule {
        length_mm: length,
        base_radius_mm: base,
        tip_radius_mm: tip,
    }
}

pub fn banana(length: f32, arc_radius: f32, arc_sweep: f32, tube: f32) -> FlipperShape {
    FlipperShape::CurvedBanana {
        length_mm: length,
        arc_radius_mm: arc_radius,
        arc_sweep_deg: arc_sweep,
        tube_radius_mm: tube,
    }
}

/// Resolves every coil and switch name to a dummy id (the visual does not
/// depend on them).
struct AnyName;

impl NameResolver for AnyName {
    fn coil(&self, _: &str) -> Option<CoilId> {
        Some(CoilId(1))
    }
    fn switch(&self, _: &str) -> Option<SwitchId> {
        Some(SwitchId(1))
    }
}

/// The runtime config of a `[[flippers]]` entry.
pub fn config_of(def: &FlipperDef) -> FlipperConfig {
    let params = PhysicsDefaults::builtin().resolve(None);
    def.to_config(FlipperId(0), &AnyName, &params)
        .unwrap_or_else(|e| panic!("flipper {}: {e}", def.id))
}
