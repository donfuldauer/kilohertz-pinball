//! Unit tests of the parts kit (SPEC §7.4: REQ-VIS-001, REQ-VIS-006).

use super::flipper::{banana_profile, capsule_profile, pose, rubber_band};
use super::validate::{ball_diameter_m, spline_samples, validate_with_budget};
use super::*;
use crate::layout::{
    GENERATED_PREFIX, GeneratedTable, generate, generate_colliders_only, write_bundle,
};
use glam::{DVec3, Vec3};
use pin_assets::{GltfScene, LoadedTable, MeshData, Vfs, load_gltf, load_table};
use pin_core::fmath::{max_f32, max_f64, min_f32, min_f64};
use pin_core::schema::LayoutManifest;
use pin_core::schema::table::TableManifest;
use pin_core::{
    CabinetInput, CoilId, FlipperConfig, FlipperId, FlipperShape, FlipperStagingMode, SwitchId,
};
use pin_physics::flipper::{BatShape, FlipperTuning, StraightCapsule, plane_axes};
use pin_physics::flipper_banana::CurvedBanana;
use proptest::prelude::*;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

const TOL_M: f32 = 5.0e-4;

// ------------------------------------------------------------ flippers

fn config(
    shape: FlipperShape,
    rest: f32,
    sweep: f32,
    normal: [f32; 3],
    zipper: Option<[f32; 3]>,
) -> FlipperConfig {
    FlipperConfig {
        id: FlipperId(0),
        coil: CoilId(1),
        eos_switch: SwitchId(2),
        collision_layer: 0,
        base_position_mm: [180.0, 120.0, 4.0],
        surface_normal: normal,
        rest_angle_deg: rest,
        sweep_angle_deg: sweep,
        eos_angle_fraction: 0.92,
        shape,
        inertia_kg_m2: 1.0e-4,
        power_torque_nm: 1.0,
        hold_torque_nm: 0.1,
        return_spring_torque_nm: 0.03,
        stop_restitution: 0.1,
        rubber_restitution: 0.6,
        rubber_damping: 0.3,
        staging: FlipperStagingMode::DedicatedButton(CabinetInput::LeftFlipper),
        zipper_slide_axis_mm: zipper,
        zipper_slide_speed_mm_s: 200.0,
    }
}

fn straight(l: f32, rb: f32, rt: f32) -> FlipperShape {
    FlipperShape::StraightCapsule {
        length_mm: l,
        base_radius_mm: rb,
        tip_radius_mm: rt,
    }
}

fn banana(l: f32, r: f32, sweep: f32, t: f32) -> FlipperShape {
    FlipperShape::CurvedBanana {
        length_mm: l,
        arc_radius_mm: r,
        arc_sweep_deg: sweep,
        tube_radius_mm: t,
    }
}

/// The solver's bat, built here independently of the kit (the brief's
/// oracle): signed distance (m) of a bat-frame point (m), reach, height.
struct Oracle {
    distance: Box<dyn Fn(Vec3) -> f32>,
    reach: f32,
    height: f32,
}

fn oracle(c: &FlipperConfig) -> Oracle {
    let h = FlipperTuning::default().bat_height_m;
    match c.shape {
        FlipperShape::StraightCapsule {
            length_mm,
            base_radius_mm,
            tip_radius_mm,
        } => {
            let b = StraightCapsule::new(
                length_mm * 1e-3,
                base_radius_mm * 1e-3,
                tip_radius_mm * 1e-3,
                0.0,
                h,
            )
            .unwrap();
            Oracle {
                reach: b.reach(),
                height: h,
                distance: Box::new(move |p| b.closest_point(p).distance),
            }
        }
        FlipperShape::CurvedBanana { .. } => {
            let b = CurvedBanana::from_config(c, h).unwrap();
            Oracle {
                reach: b.reach(),
                height: h,
                distance: Box::new(move |p| b.closest_point(p).distance),
            }
        }
    }
}

/// Playfield point (m) → bat frame (m) at `angle_deg`, slide `slide_mm`.
fn to_bat(c: &FlipperConfig, angle_deg: f32, slide_mm: f32, w: Vec3) -> Vec3 {
    let n = Vec3::from_array(c.surface_normal).normalize();
    let (zero, quarter) = plane_axes(n);
    let a = angle_deg.to_radians();
    let d = zero * libm::cosf(a) + quarter * libm::sinf(a);
    let y = n.cross(d);
    let axis = c.zipper_slide_axis_mm.map_or(Vec3::ZERO, Vec3::from_array);
    let unit = axis.try_normalize().unwrap_or(Vec3::ZERO);
    let pivot = (Vec3::from_array(c.base_position_mm) + unit * slide_mm) * 1e-3;
    let r = w - pivot;
    Vec3::new(r.dot(d), r.dot(y), r.dot(n))
}

fn check_flipper(c: &FlipperConfig) {
    let o = oracle(c);
    let travel = c
        .zipper_slide_axis_mm
        .map_or(0.0, |a| Vec3::from_array(a).length());
    let is_banana = matches!(c.shape, FlipperShape::CurvedBanana { .. });
    for slide in [0.0, travel] {
        for k in 0..=8 {
            let angle = c.rest_angle_deg + k as f32 * c.sweep_angle_deg / 8.0;
            let v = flipper_visual(c, angle, slide).unwrap();
            let what = format!("{:?} angle {angle} slide {slide}", c.shape);
            // Silhouette: on the physics surface, in the mounting plane,
            // counter-clockwise about the normal, reaching the bat's reach.
            assert!(
                v.silhouette_mm.len() >= if is_banana { 48 } else { 32 },
                "{what}"
            );
            let local: Vec<Vec3> = v
                .silhouette_mm
                .iter()
                .map(|p| to_bat(c, angle, slide, Vec3::from_array(*p) * 1e-3))
                .collect();
            let mut area = 0.0f64;
            let mut reach = 0.0f32;
            for (i, p) in local.iter().enumerate() {
                let d = (o.distance)(*p);
                assert!(d.abs() <= TOL_M, "{what}: silhouette {i} {p} at {d}");
                assert!(
                    p.z.abs() <= 1e-6,
                    "{what}: silhouette {i} off the plane {p}"
                );
                let q = local[(i + 1) % local.len()];
                area += f64::from(p.x) * f64::from(q.y) - f64::from(q.x) * f64::from(p.y);
                reach = max_f32(reach, p.truncate().length());
            }
            assert!(area > 0.0, "{what}: clockwise silhouette");
            assert!(
                (reach - o.reach).abs() <= TOL_M,
                "{what}: reach {reach} vs {}",
                o.reach
            );
            assert_ne!(v.silhouette_mm.first(), v.silhouette_mm.last(), "{what}");
            // Meshes: never outside the physics bat by more than 0.5 mm.
            for (name, m) in [("bat", &v.bat), ("rubber", &v.rubber), ("shaft", &v.shaft)] {
                assert!(
                    !m.indices.is_empty() && m.indices.len() % 3 == 0,
                    "{what} {name}"
                );
                assert!(m.indices.iter().all(|&i| (i as usize) < m.positions.len()));
                assert_eq!(m.normals.len(), m.positions.len());
                for p in &m.positions {
                    let l = to_bat(c, angle, slide, Vec3::from_array(*p));
                    let d = (o.distance)(l);
                    assert!(d <= TOL_M, "{what}: {name} vertex {l} outside by {d}");
                    if name == "rubber" {
                        assert!(d.abs() <= TOL_M, "{what}: rubber vertex {l} at {d}");
                    }
                }
            }
            // The bat spans the collider's height, not the 22 mm style's.
            let (lo, hi) = v
                .bat
                .positions
                .iter()
                .map(|p| to_bat(c, angle, slide, Vec3::from_array(*p)).z)
                .fold((f32::MAX, f32::MIN), |(a, b), z| {
                    (min_f32(a, z), max_f32(b, z))
                });
            assert!(
                lo.abs() <= 1e-6 && (hi - o.height).abs() <= 1e-6,
                "{what}: {lo}..{hi}"
            );
            assert_eq!(v.bat.material, "plastic_white");
            assert_eq!(v.rubber.material, "rubber_black");
        }
    }
}

/// REQ-VIS-001 acceptance 1: straight capsules of several sizes (base
/// wider, equal and narrower than the tip), both mirror images, tilted
/// normals, 9 angles, both zipper offsets.
#[test]
fn req_vis_001_straight_flipper_agrees_with_the_physics_bat() {
    for (shape, rest, sweep, normal, zip) in [
        (
            straight(76.0, 11.0, 6.5),
            -30.0,
            50.0,
            [0.0, 0.0, 1.0],
            Some([12.0, 0.0, 0.0]),
        ),
        (
            straight(76.0, 11.0, 6.5),
            210.0,
            -50.0,
            [0.0, 0.0, 1.0],
            Some([-12.0, 0.0, 0.0]),
        ),
        (straight(55.0, 9.0, 5.5), -35.0, 50.0, [0.0, 0.1, 1.0], None),
        (
            straight(100.0, 12.0, 12.0),
            10.0,
            45.0,
            [0.0, 0.0, -1.0],
            None,
        ),
        (
            straight(60.0, 6.0, 10.0),
            200.0,
            -40.0,
            [0.3, -0.2, 1.0],
            Some([0.0, 8.0, 0.0]),
        ),
    ] {
        check_flipper(&config(shape, rest, sweep, normal, zip));
    }
}

/// REQ-VIS-001 acceptance 1: bananas of several arc radii, both signs of
/// `sweep_angle_deg` and `arc_sweep_deg`, both zipper offsets.
#[test]
fn req_vis_001_banana_flipper_agrees_with_the_physics_bat() {
    for (r, arc) in [(40.0, 30.0), (60.0, -20.0), (120.0, 25.0), (1000.0, -5.0)] {
        for (rest, sweep, zip) in [(-30.0, 50.0, Some([10.0, 0.0, 0.0])), (210.0, -50.0, None)] {
            check_flipper(&config(
                banana(80.0, r, arc, 8.0),
                rest,
                sweep,
                [0.0, 0.0, 1.0],
                zip,
            ));
        }
    }
}

/// REQ-VIS-001: outlines are counter-clockwise and their triangles tile
/// them exactly once.
#[test]
fn req_vis_001_profiles_are_counter_clockwise_and_triangulated() {
    for p in [
        capsule_profile(0.076, 0.011, 0.0065),
        capsule_profile(0.06, 0.006, 0.01),
        banana_profile(0.08, 0.05, 0.008),
        banana_profile(0.08, 1.0, 0.008),
    ] {
        let n = p.outline.len();
        let area: f64 = (0..n)
            .map(|i| {
                let (a, b) = (p.outline[i], p.outline[(i + 1) % n]);
                a[0] * b[1] - b[0] * a[1]
            })
            .sum();
        assert!(area > 0.0);
        let total = (n + p.extra.len()) as u32;
        let mut tri_area = 0.0;
        for t in &p.tris {
            assert!(t.iter().all(|&i| i < total));
            let q = |i: u32| {
                let i = i as usize;
                if i < n { p.outline[i] } else { p.extra[i - n] }
            };
            let (a, b, c) = (q(t[0]), q(t[1]), q(t[2]));
            let cross = (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
            assert!(cross > -1e-15, "clockwise triangle {t:?}");
            tri_area += cross;
        }
        assert!(
            (tri_area - area).abs() <= 1e-9 * max_f64(area.abs(), 1.0),
            "{tri_area} {area}"
        );
    }
}

/// The rubber band sits around half height and stays inside the bat.
#[test]
fn rubber_band_is_inside_the_bat() {
    let (lo, hi) = rubber_band(0.03, 4.8);
    assert!((lo - 0.0102).abs() < 1e-9 && (hi - 0.0198).abs() < 1e-9);
    let (lo, hi) = rubber_band(0.03, 100.0);
    assert!((lo - 0.003).abs() < 1e-12 && (hi - 0.027).abs() < 1e-12);
    assert_eq!(rubber_band(0.03, f32::NAN), rubber_band(0.03, 4.8));
}

/// `flipper_visual` refuses what the solver refuses, naming the field.
#[test]
fn req_vis_001_flipper_errors_name_the_field() {
    let ok = config(
        straight(76.0, 11.0, 6.5),
        -30.0,
        50.0,
        [0.0, 0.0, 1.0],
        Some([12.0, 0.0, 0.0]),
    );
    let field = |r: Result<FlipperVisual, PartsError>| match r.unwrap_err() {
        PartsError::InvalidFlipper { field, .. } => field,
        e @ (PartsError::InvalidMech { .. } | PartsError::InvalidPart { .. }) => {
            panic!("not a flipper error: {e}")
        }
    };
    assert_eq!(field(flipper_visual(&ok, f32::NAN, 0.0)), "bat_angle_deg");
    assert_eq!(field(flipper_visual(&ok, 0.0, 12.5)), "slide_mm");
    assert_eq!(field(flipper_visual(&ok, 0.0, -0.1)), "slide_mm");
    assert_eq!(field(flipper_visual(&ok, 0.0, f32::INFINITY)), "slide_mm");
    assert!(flipper_visual(&ok, 0.0, 12.0).is_ok());
    let mut c = ok.clone();
    c.zipper_slide_axis_mm = None;
    assert_eq!(field(flipper_visual(&c, 0.0, 1.0)), "slide_mm");
    c.zipper_slide_axis_mm = Some([f32::NAN, 0.0, 0.0]);
    assert_eq!(field(flipper_visual(&c, 0.0, 0.0)), "zipper_slide_axis_mm");
    let mut c = ok.clone();
    c.surface_normal = [0.0; 3];
    assert_eq!(field(flipper_visual(&c, 0.0, 0.0)), "surface_normal");
    c.surface_normal = [f32::NAN, 0.0, 1.0];
    assert_eq!(field(flipper_visual(&c, 0.0, 0.0)), "surface_normal");
    let mut c = ok.clone();
    c.base_position_mm = [f32::INFINITY, 0.0, 0.0];
    assert_eq!(field(flipper_visual(&c, 0.0, 0.0)), "base_position_mm");
    let mut c = ok.clone();
    c.shape = straight(76.0, 0.0, 6.5);
    assert_eq!(field(flipper_visual(&c, 0.0, 0.0)), "shape");
    c.shape = straight(f32::NAN, 1.0, 6.5);
    assert_eq!(field(flipper_visual(&c, 0.0, 0.0)), "shape.length_mm");
    c.shape = straight(76.0, f32::NAN, 6.5);
    assert_eq!(field(flipper_visual(&c, 0.0, 0.0)), "shape.base_radius_mm");
    c.shape = straight(76.0, 1.0, f32::NAN);
    assert_eq!(field(flipper_visual(&c, 0.0, 0.0)), "shape.tip_radius_mm");
    c.shape = banana(80.0, 30.0, 10.0, 8.0);
    let e = flipper_visual(&c, 0.0, 0.0).unwrap_err();
    assert!(e.to_string().contains("shape"), "{e}");
    let _: &dyn std::error::Error = &e;
}

// ------------------------------------------------------------ bundles

pub(super) struct Dir(pub(super) PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub(super) fn scratch(tag: &str) -> Dir {
    static N: AtomicUsize = AtomicUsize::new(0);
    let dir = std::env::temp_dir().join(format!(
        "pin_tablegen_parts_unit_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    Dir(dir)
}

pub(super) fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

pub(super) fn apex_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../pin_assets/tests/fixtures/apex")
}

/// Kit additions to the apex fixture's `table.toml`: a rollover, a guide,
/// a banana zipper flipper and parts bound to the layout's posts and walls
/// and to the flippers.
const KIT_TABLE: &str = r#"
[[switches]]
id = "kit_rollover"
number = 200
kind = "rollover"
position = [100.0, 800.0, 0.0]
radius = 10.0

[[switches]]
id = "kit_eos"
number = 201
kind = "eos"

[[coils]]
id = "kit_coil"
number = 30
kind = "flipper"

[[splines]]
id = "kit_guide"
kind = "guide"
points = [[350.0, 700.0, 0.0], [410.0, 740.0, 0.0], [470.0, 700.0, 0.0]]

[[flippers]]
id = "kit_banana"
coil = "kit_coil"
eos_switch = "kit_eos"
collision_layer = 0
base_position = [450.0, 120.0, 0.0]
surface_normal = [0.0, 0.0, 1.0]
rest_angle_deg = 210.0
sweep_angle_deg = -50.0
eos_angle_fraction = 0.92
shape = { type = "CurvedBanana", length = 80.0, arc_radius = 120.0, arc_sweep_deg = 25.0, tube_radius = 8.0 }
staging = { type = "DedicatedButton", input = "right_flipper" }
zipper_slide_axis = [-10.0, 0.0, 0.0]
zipper_slide_speed = 200.0

[[parts]]
id = "kit_star"
kind = "star_post"
bind = "posts[1]"

[[parts]]
id = "kit_ring"
kind = "rubber_ring"
bind = "posts[2]"

[[parts]]
id = "kit_tall_post"
kind = "post"
bind = "posts[4]"
overrides = { height = 40.0 }

[[parts]]
id = "kit_tall_wall"
kind = "wall"
bind = "walls[1]"
overrides = { height = 35.0 }

[[parts]]
id = "kit_bat"
kind = "flipper_bat"
bind = "flippers:lower_left"
material = "plastic_black"

[[parts]]
id = "kit_rubber"
kind = "flipper_rubber"
bind = "flippers:kit_banana"
overrides = { section = 3.0, material = "rubber_red" }
"#;

const KIT_LAYOUT: &str = r#"
schema_version = 1
[playfield]
width = 514.0
length = 1070.0
wall_height = 28.0

[[walls]]
points = [[480.0, 100.0], [480.0, 500.0]]
material = "wood"

[[walls]]
points = [[300.0, 300.0], [340.0, 380.0], [380.0, 360.0]]
material = "wood"

[[posts]]
position = [300.0, 600.0]
radius = 5.0
rubber = true

[[posts]]
position = [330.0, 600.0]
radius = 4.0

[[posts]]
position = [360.0, 600.0]
radius = 6.0
rubber = true

[[posts]]
position = [390.0, 600.0]
radius = 3.0

[[posts]]
position = [420.0, 600.0]
radius = 5.0

[[lanes]]
kind = "inlane"
points = [[250.0, 150.0], [250.0, 250.0]]
width = 40.0
"#;

fn kit_base() -> TableManifest {
    let text = std::fs::read_to_string(apex_dir().join("table.toml")).unwrap();
    let mut t = TableManifest::from_toml_str(&format!("{text}\n{KIT_TABLE}")).unwrap();
    // One ball: clearance findings are not this kit's business.
    t.balls.profiles = vec!["standard_steel".into()];
    t.balls.restrict.clear();
    t
}

fn kit_layout() -> LayoutManifest {
    LayoutManifest::from_toml_str(KIT_LAYOUT).unwrap()
}

/// A loaded bundle: the apex fixture with the generated playfield.
pub(super) struct Loaded {
    pub(super) dir: Dir,
    pub(super) vfs: Vfs,
    pub(super) table: LoadedTable,
    pub(super) scene: GltfScene,
}

pub(super) fn load_generated(g: &GeneratedTable, tag: &str) -> Loaded {
    let dir = scratch(tag);
    copy_dir(&apex_dir(), &dir.0);
    load_in(dir, g)
}

/// Writes `g` into `dir` (with a placeholder backbox scene for the
/// backglass) and loads it.
pub(super) fn load_in(dir: Dir, g: &GeneratedTable) -> Loaded {
    std::fs::write(dir.0.join("backbox.glb"), b"placeholder").unwrap();
    write_bundle(g, &dir.0).unwrap();
    let vfs = Vfs::open(&dir.0).unwrap();
    let table = load_table(&vfs).unwrap_or_else(|e| panic!("{e}"));
    let scene = load_gltf(&vfs, &table.manifest.meta.playfield_mesh).unwrap();
    Loaded {
        dir,
        vfs,
        table,
        scene,
    }
}

fn kit_bundle(tag: &str) -> (GeneratedTable, Loaded) {
    let g = generate(&kit_layout(), &kit_base()).unwrap_or_else(|e| panic!("{e}"));
    let l = load_generated(&g, tag);
    (g, l)
}

fn mesh<'a>(scene: &'a GltfScene, name: &str) -> &'a MeshData {
    scene
        .meshes
        .iter()
        .find(|m| m.name == name)
        .unwrap_or_else(|| panic!("no node {name}"))
}

fn top(m: &MeshData) -> f32 {
    m.positions.iter().fold(f32::MIN, |a, p| max_f32(a, p[2]))
}

fn names(r: &VisualReport) -> Vec<(VisualRule, String)> {
    r.errors.iter().map(|e| (e.rule, e.part.clone())).collect()
}

/// REQ-VIS-001, REQ-VIS-006, REQ-BUILD-005: the generator draws every
/// covered part with the right extras, details stay inside the post
/// radius, style heights move collider and visual alike, materials come
/// from the library, and the bundle validates clean.
#[test]
fn req_vis_001_generator_draws_every_covered_part() {
    let (g, l) = kit_bundle("draws");
    let scene = &l.scene;
    let mut expected: Vec<String> = Vec::new();
    for i in 0..2 {
        expected.push(format!("visual:walls[{i}]"));
    }
    for i in 0..5 {
        expected.push(format!("visual:posts[{i}]"));
    }
    for id in [
        "tablegen:lanes[0].left",
        "tablegen:lanes[0].right",
        "kit_guide",
    ] {
        expected.push(format!("visual:{id}"));
    }
    expected.push("visual:rollover:kit_rollover".into());
    for f in ["lower_left", "kit_banana"] {
        for suffix in ["", "#rubber", "#shaft"] {
            expected.push(format!("visual:flipper:{f}{suffix}"));
        }
    }
    for name in &expected {
        let m = mesh(scene, name);
        assert!(!m.extras.collider, "{name} is not a collider");
        assert_eq!(m.extras.collision_layer, Some(0), "{name}");
        assert!(!m.indices.is_empty(), "{name}");
    }
    // `visual_of` names the owner.
    let text = String::from_utf8_lossy(&g.glb);
    assert!(text.contains("\"visual_of\":\"posts[3]\""));
    assert!(text.contains("\"visual_of\":\"flipper:kit_banana\""));
    assert!(text.contains("\"visual_of\":\"rollover:kit_rollover\""));
    assert!(text.contains("\"visual_of\":\"tablegen:lanes[0].left\""));
    // Details: rubber posts a ring and a cap, the star post a star, the
    // ring post a ring and a cap, a steel post a cap; all inside the
    // collider radius.
    let layout = kit_layout();
    for (post, details) in [
        (0, &["ring", "cap"][..]),
        (1, &["star"][..]),
        (2, &["ring", "cap"][..]),
        (3, &["cap"][..]),
        (4, &["cap"][..]),
    ] {
        let c = layout.posts[post].position;
        let r = f64::from(layout.posts[post].radius) * 1e-3;
        for d in details {
            let m = mesh(scene, &format!("visual:posts[{post}]#{d}"));
            for v in &m.positions {
                let dx = f64::from(v[0]) - f64::from(c[0]) * 1e-3;
                let dy = f64::from(v[1]) - f64::from(c[1]) * 1e-3;
                assert!(libm::hypot(dx, dy) <= r + 5e-4, "posts[{post}]#{d}");
            }
        }
    }
    // A ring's outer radius is the collider's.
    let outer = mesh(scene, "visual:posts[2]#ring")
        .positions
        .iter()
        .map(|v| libm::hypot(f64::from(v[0]) - 0.36, f64::from(v[1]) - 0.6))
        .fold(0.0, max_f64);
    assert!((outer - 0.006).abs() < 1e-6, "{outer}");
    // Style heights: the star post is 25 mm (its style), the bound post 40,
    // the bound wall 35; collider and visual alike. Unbound: wall_height.
    for (name, h) in [
        ("posts[1]", 0.025),
        ("posts[4]", 0.040),
        ("walls[1]", 0.035),
        ("posts[0]", 0.028),
        ("walls[0]", 0.028),
    ] {
        let c = mesh(scene, name);
        assert!(c.extras.collider);
        let v = mesh(scene, &format!("visual:{name}"));
        assert_eq!(c.positions, v.positions, "{name}: the collider's own mesh");
        assert_eq!(c.indices, v.indices, "{name}");
        assert!((top(c) - h).abs() < 1e-6, "{name}: {}", top(c));
    }
    // Materials from the library through the resolved part.
    let mat = |name: &str| {
        let m = mesh(scene, name);
        scene.materials[m.material.unwrap()].name.clone()
    };
    assert_eq!(mat("visual:flipper:lower_left"), "plastic_black");
    assert_eq!(mat("visual:flipper:kit_banana#rubber"), "rubber_red");
    assert_eq!(mat("visual:flipper:kit_banana"), "plastic_white");
    assert_eq!(mat("visual:flipper:kit_banana#shaft"), "chrome");
    assert_eq!(mat("visual:posts[0]"), "rubber");
    assert_eq!(mat("visual:posts[3]#cap"), "chrome");
    assert_eq!(mat("visual:kit_guide"), "steel");
    assert_eq!(mat("visual:walls[0]"), "wood");
    // The flipper visual is the rest pose of the kit's flipper visual,
    // with the bound rubber's section and material.
    let def = l
        .table
        .manifest
        .flippers
        .iter()
        .find(|f| f.id == "kit_banana")
        .unwrap();
    let c = kit::flipper_config(def);
    let mut style = FlipperStyle::builtin();
    style.rubber_material = "rubber_red".into();
    style.rubber_section_mm = 3.0;
    let v = flipper_visual_styled(&c, c.rest_angle_deg, 0.0, &style).unwrap();
    assert_eq!(
        mesh(scene, "visual:flipper:kit_banana").positions,
        v.bat.positions
    );
    assert_eq!(
        mesh(scene, "visual:flipper:kit_banana#rubber").positions,
        v.rubber.positions
    );
    // Guide visuals: plan distance to the centre line within 0.5 mm, z in
    // [0, guide height].
    let si = l
        .table
        .splines
        .iter()
        .find(|s| s.name == "kit_guide")
        .unwrap();
    let samples = spline_samples(&si.points_m, si.closed, 1e-6).unwrap();
    for v in &mesh(scene, "visual:kit_guide").positions {
        let p = DVec3::new(f64::from(v[0]), f64::from(v[1]), 0.0);
        let d = samples
            .windows(2)
            .map(|w| {
                surface::segment_distance(
                    p,
                    w[0].truncate().extend(0.0),
                    w[1].truncate().extend(0.0),
                )
            })
            .fold(f64::INFINITY, min_f64);
        assert!(d <= 5e-4, "{d}");
        assert!((-1e-7..=0.028 + 1e-7).contains(&v[2]), "{v:?}");
    }
    // Clean: generate, then validate.
    let report = validate_visuals(&l.table, &l.scene);
    assert!(report.is_ok(), "{:#?}", report.errors);
    assert!(report.warnings.is_empty());
    let report = validate_bundle(&l.vfs).unwrap();
    assert!(report.is_ok(), "{:#?}", report.errors);
}

/// REQ-VIS-001 sim neutrality. Pin the colliders-only `playfield.glb` and
/// `table.toml` by length and FNV-1a-64, then compare the full generator's
/// non-visual nodes and materials node for node. Initial digests came from
/// `tables/<name>/build.sh` at 44a5bd5. For the new guides and gate pivots,
/// reproduce the previous values with the unmodified generator at
/// 166b04d39dff before measuring the revised table sources with it.
#[test]
fn req_vis_001_shipped_tables_keep_their_colliders() {
    fn fnv(b: &[u8]) -> u64 {
        b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &x| {
            (h ^ u64::from(x)).wrapping_mul(0x100_0000_01b3)
        })
    }
    let tables = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables");
    type Digest = (usize, u64);
    // The themed tables' manifest digests moved when their `[theme] fonts`
    // entries named each table's own look; the colliders did not.
    let shipped: [(&str, Digest, Digest); 4] = [
        (
            "greybox",
            (143_896, 0xe3df_d499_9591_acd8),
            (13_032, 0x1714_428c_24cc_fc0a),
        ),
        (
            "apex_circuit",
            // #118 KP-037: the Apex Circuit v2 sources (layout, parts,
            // cabinet; fix round 2: the closed top, the right-orbit gate and
            // its coil; CI fix: lamp colours, `gi_top_left` and the sling
            // plastics in table.toml), re-recorded from the unchanged
            // generator.
            (178_948, 0x36b7_f868_2872_8bf9),
            // The raised gate changes only the manifest in collider-only output;
            // so does the flap radius and pin height of the one-way gate.
            (23_744, 0xc883_c62b_b81e_696a),
        ),
        (
            "sky_deck",
            (185_040, 0x7f58_0552_0eef_b985),
            // The Falcon adds one target switch to the 2694c433 manifest.
            // Plain generation does not read the optional model file.
            (21_970, 0x8653_b10e_a77b_4cd1),
        ),
        // Pin the raised gate before the backbox entries are merged; the
        // manifest includes its flap radius and pin height.
        (
            "feature_lab",
            (70_976, 0x98a5_65b1_736a_ebee),
            (16_469, 0xad4a_f5d8_d54f_4177),
        ),
    ];
    for (name, glb, toml) in shipped {
        let dir = tables.join(name);
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
        let layout = LayoutManifest::from_toml_str(&read("layout.toml")).unwrap();
        let base = TableManifest::from_toml_str(&read("table.toml")).unwrap();
        let before = generate_colliders_only(&layout, &base).unwrap();
        assert_eq!(
            (before.glb.len(), fnv(&before.glb)),
            glb,
            "{name}: main's playfield.glb"
        );
        let bytes = before.table_toml.as_bytes();
        assert_eq!((bytes.len(), fnv(bytes)), toml, "{name}: main's table.toml");
        let after = generate(&layout, &base).unwrap();
        assert_eq!(after.table_toml, before.table_toml, "{name}");
        assert_eq!(after.table, before.table, "{name}");
        assert_eq!(after.warnings, before.warnings, "{name}");
        // Loaded as the clearance tests load shipped tables: the table's
        // own folder, the apex fixture's backglass, no sounds.
        let mut quiet = base.clone();
        quiet.sounds.clear();
        let load = |g: &GeneratedTable, tag: &str| {
            let d = scratch(tag);
            copy_dir(&dir, &d.0);
            copy_dir(&apex_dir().join("backglass"), &d.0.join("backglass"));
            std::fs::copy(
                apex_dir().join("backglass.toml"),
                d.0.join("backglass.toml"),
            )
            .unwrap();
            load_in(d, g)
        };
        let a = load(&generate(&layout, &quiet).unwrap(), name);
        let b = load(&generate_colliders_only(&layout, &quiet).unwrap(), name);
        let n = b.scene.meshes.len();
        assert_eq!(
            &a.scene.meshes[..n],
            &b.scene.meshes[..],
            "{name}: every node of before, first and unchanged"
        );
        // #106: a mech's moving parts are named `mech:<id>.<part>` (the
        // REQ-VIS-002 slot-binding contract), not `visual:...`.
        assert!(
            a.scene.meshes[n..].iter().all(|m| {
                (m.name.starts_with(VISUAL_PREFIX) || m.name.starts_with(MECH_PREFIX))
                    && !m.extras.collider
            }),
            "{name}: only visual nodes are added"
        );
        assert_eq!(
            &a.scene.materials[..b.scene.materials.len()],
            &b.scene.materials[..],
            "{name}"
        );
        // Undrawn and mismatch rules are clean on every shipped table.
        let r = validate_visuals(&a.table, &a.scene);
        assert!(
            r.errors
                .iter()
                .all(|e| e.rule == VisualRule::DrawnPassThrough),
            "{name}: {:#?}",
            r.errors
        );
    }
}

/// REQ-VIS-001: an undrawn collider is an error naming the part (posts,
/// walls, guides, flippers, rollovers), with file and key path.
#[test]
fn req_vis_001_undrawn_collider_names_the_part() {
    let (_, l) = kit_bundle("undrawn");
    let glb = l.table.manifest.meta.playfield_mesh.clone();
    let spline = |id: &str| {
        let i = l.table.manifest.splines.iter().position(|s| s.id == id);
        format!("splines[{}]", i.unwrap())
    };
    let flipper = l
        .table
        .manifest
        .flippers
        .iter()
        .position(|f| f.id == "kit_banana")
        .unwrap();
    let switch = l
        .table
        .manifest
        .switches
        .iter()
        .position(|s| s.id == "kit_rollover")
        .unwrap();
    for (drop, part, file, path) in [
        ("visual:posts[3]", "posts[3]", glb.as_str(), None),
        ("visual:walls[0]", "walls[0]", glb.as_str(), None),
        (
            "visual:kit_guide",
            "kit_guide",
            "table.toml",
            Some(spline("kit_guide")),
        ),
        (
            "visual:tablegen:lanes[0].right",
            "tablegen:lanes[0].right",
            "table.toml",
            Some(spline("tablegen:lanes[0].right")),
        ),
        (
            "visual:flipper:kit_banana",
            "flipper:kit_banana",
            "table.toml",
            Some(format!("flippers[{flipper}]")),
        ),
        (
            "visual:rollover:kit_rollover",
            "rollover:kit_rollover",
            "table.toml",
            Some(format!("switches[{switch}]")),
        ),
    ] {
        let mut scene = l.scene.clone();
        scene.meshes.retain(|m| m.name != drop);
        let r = validate_visuals(&l.table, &scene);
        assert_eq!(
            names(&r),
            vec![(VisualRule::UndrawnCollider, part.to_owned())],
            "{drop}: {:#?}",
            r.errors
        );
        let e = &r.errors[0];
        assert_eq!(e.file, file);
        assert!(e.message.contains(part), "{}", e.message);
        match path {
            Some(p) => assert_eq!(e.path, p),
            None => assert!(e.path.starts_with("meshes["), "{}", e.path),
        }
        assert_eq!(
            e.to_string(),
            format!("{}: {}: {}", e.file, e.path, e.message)
        );
    }
    // Backbox flippers and rollovers are another unit's: no error.
    let mut table = l.table.clone();
    for f in &mut table.manifest.flippers {
        f.id = format!("{BACKBOX_PREFIX}{}", f.id);
    }
    for s in &mut table.manifest.switches {
        s.id = format!("{BACKBOX_PREFIX}{}", s.id);
    }
    let mut scene = l.scene.clone();
    scene.meshes.retain(|m| {
        !m.name.starts_with("visual:flipper:") && !m.name.starts_with("visual:rollover:")
    });
    let r = validate_visuals(&table, &scene);
    assert!(r.is_ok(), "{:#?}", r.errors);
    // Pending kinds (floor, decks) are skipped; #107 draws wireform
    // splines (`visual:return_wireform`).
    assert!(!l.scene.meshes.iter().any(|m| m.name == "visual:floor"));
    assert!(
        l.scene
            .meshes
            .iter()
            .any(|m| m.name == "visual:return_wireform")
    );
}

fn shift(scene: &mut GltfScene, name: &str, all: bool, d: [f32; 3]) {
    let m = scene.meshes.iter_mut().find(|m| m.name == name).unwrap();
    let n = if all { m.positions.len() } else { 1 };
    for p in m.positions.iter_mut().take(n) {
        for k in 0..3 {
            p[k] += d[k];
        }
    }
}

/// REQ-VIS-001: a visual moved off its collider by more than 0.5 mm is a
/// mismatch, in either direction; a detail beyond the post radius too.
#[test]
fn req_vis_001_mismatch_beyond_half_a_millimetre() {
    let (_, l) = kit_bundle("mismatch");
    for (name, all, d, part) in [
        ("visual:posts[0]", false, [0.0006, 0.0, 0.0], "posts[0]"),
        ("visual:walls[1]", true, [0.0, 0.0, -0.0006], "walls[1]"),
        ("visual:kit_guide", true, [0.0, 0.0006, 0.0], "kit_guide"),
        (
            "visual:flipper:lower_left",
            false,
            [0.0, 0.0, -0.0006],
            "flipper:lower_left",
        ),
        (
            "visual:flipper:kit_banana",
            true,
            [0.0006, 0.0, 0.0],
            "flipper:kit_banana",
        ),
        (
            "visual:flipper:kit_banana#shaft",
            false,
            [0.0, 0.0, -0.0008],
            "flipper:kit_banana",
        ),
        (
            "visual:posts[1]#star",
            false,
            [0.0, 0.0006, 0.0],
            "posts[1]",
        ),
    ] {
        let mut scene = l.scene.clone();
        shift(&mut scene, name, all, d);
        let r = validate_visuals(&l.table, &scene);
        assert!(!r.errors.is_empty(), "{name}");
        assert!(
            r.errors
                .iter()
                .all(|e| e.rule == VisualRule::ColliderVisualMismatch && e.part == part),
            "{name}: {:#?}",
            r.errors
        );
        assert!(
            r.errors[0].message.contains(" mm"),
            "{}",
            r.errors[0].message
        );
    }
    // 0.4 mm is within the tolerance.
    let mut scene = l.scene.clone();
    shift(&mut scene, "visual:posts[0]", false, [0.0004, 0.0, 0.0]);
    assert!(validate_visuals(&l.table, &scene).is_ok());
    // An empty visual node covers nothing.
    let mut scene = l.scene.clone();
    let m = scene
        .meshes
        .iter_mut()
        .find(|m| m.name == "visual:walls[0]")
        .unwrap();
    m.positions.clear();
    m.indices.clear();
    m.normals.clear();
    let r = validate_visuals(&l.table, &scene);
    assert_eq!(
        names(&r),
        vec![(VisualRule::ColliderVisualMismatch, "walls[0]".to_owned())]
    );
    assert!(
        r.errors[0].message.contains("no surface"),
        "{}",
        r.errors[0].message
    );
    // Wall and guide details are checked against their colliders.
    for (owner, d) in [
        ("walls[0]", [0.002, 0.0, 0.0]),
        ("kit_guide", [0.0, 0.0, -0.002]),
    ] {
        let mut scene = l.scene.clone();
        let mut m = mesh(&scene, &format!("visual:{owner}")).clone();
        m.name = format!("visual:{owner}#trim");
        for p in &mut m.positions {
            for k in 0..3 {
                p[k] += d[k];
            }
        }
        scene.meshes.push(m);
        let r = validate_visuals(&l.table, &scene);
        assert_eq!(
            names(&r),
            vec![(VisualRule::ColliderVisualMismatch, owner.to_owned())],
            "{owner}"
        );
        assert!(r.errors[0].message.contains("#trim"));
    }
}

/// The kit fixture with a layer-1 wireform ramp crossing `walls[0]` (x =
/// 480, 28 mm tall) at height `z` mm and, optionally, a layer-1 deck over
/// it at `deck_z` mm; one declared 27 mm ball.
fn crossing(tag: &str, z: f32, deck_z: Option<f32>) -> Loaded {
    let mut base = kit_base();
    base.balls.profiles = vec!["standard_steel".into()];
    base.balls.restrict.clear();
    base.splines.push(pin_core::schema::table::SplineDef {
        id: "kit_ramp".into(),
        kind: pin_core::schema::table::SplineKind::Wireform,
        layer: 1,
        gauge: Some(19.0),
        points: vec![[440.0, 300.0, z], [480.0, 300.0, z], [510.0, 300.0, z]],
        roll_deg: None,
    });
    let mut layout = kit_layout();
    if let Some(dz) = deck_z {
        layout.decks.push(pin_core::schema::layout::Deck {
            slope_y: 0.0,
            window: false,
            layer: 1,
            z: dz,
            outline: vec![
                [470.0, 400.0],
                [500.0, 400.0],
                [500.0, 450.0],
                [470.0, 450.0],
            ],
            material: pin_core::Material::Acrylic,
        });
    }
    let g = generate(&layout, &base).unwrap_or_else(|e| panic!("{e}"));
    load_generated(&g, tag)
}

/// REQ-VIS-006: a ramp or deck through (or too close over) a drawn wall is
/// rejected naming the part, the wall and the numbers; at wall top + d it
/// passes (boundaries just below and just above).
#[test]
fn req_vis_006_ramp_and_deck_over_a_drawn_wall() {
    // 28 mm wall + 27 mm ball; the wire's lowest point is its centre line
    // minus the 1.5 mm tube.
    let need = 28.0 + 27.0 + 1.5;
    let l = crossing("pass_low", 10.0, None);
    let r = validate_visuals(&l.table, &l.scene);
    assert_eq!(
        names(&r),
        vec![(VisualRule::DrawnPassThrough, "kit_ramp".to_owned())]
    );
    let e = &r.errors[0];
    let i = l
        .table
        .manifest
        .splines
        .iter()
        .position(|s| s.id == "kit_ramp")
        .unwrap();
    assert_eq!(
        (e.file.as_str(), e.path.clone()),
        ("table.toml", format!("splines[{i}]"))
    );
    for s in ["kit_ramp", "walls[0]", "8.50 mm", "55.00 mm", "27.00 mm"] {
        assert!(e.message.contains(s), "{s}: {}", e.message);
    }
    let below = crossing("pass_below", need - 0.01, None);
    assert_eq!(
        names(&validate_visuals(&below.table, &below.scene)),
        vec![(VisualRule::DrawnPassThrough, "kit_ramp".to_owned())]
    );
    let above = crossing("pass_above", need + 0.01, None);
    assert!(validate_visuals(&above.table, &above.scene).is_ok());
    // Decks: the lowest vertex over the wall.
    let deck_low = crossing("deck_low", need + 1.0, Some(55.0 - 0.01));
    let r = validate_visuals(&deck_low.table, &deck_low.scene);
    assert_eq!(
        names(&r),
        vec![(VisualRule::DrawnPassThrough, "decks[0]".to_owned())]
    );
    assert!(r.errors[0].message.contains("walls[0]"));
    assert!(r.errors[0].path.starts_with("meshes["));
    let deck_ok = crossing("deck_ok", need + 1.0, Some(55.0 + 0.01));
    assert!(validate_visuals(&deck_ok.table, &deck_ok.scene).is_ok());
    // An undrawn wall is not a drawn surface (the wall is the error).
    let mut scene = l.scene.clone();
    scene.meshes.retain(|m| m.name != "visual:walls[0]");
    assert_eq!(
        names(&validate_visuals(&l.table, &scene)),
        vec![(VisualRule::UndrawnCollider, "walls[0]".to_owned())]
    );
    // A layer-2 guide (a ramp's side wall) through the wall: its foot is
    // its lowest point; a bound part's thickness lowers it by half.
    let mut table = l.table.clone();
    table.manifest.splines.retain(|s| s.id != "kit_ramp");
    table.splines.retain(|s| s.name != "kit_ramp");
    let side = table
        .splines
        .iter()
        .position(|s| s.name == "kit_guide")
        .unwrap();
    table.splines[side].layer = 2;
    let m = table
        .manifest
        .splines
        .iter_mut()
        .find(|s| s.id == "kit_guide")
        .unwrap();
    m.layer = 2;
    table.splines[side].points_m = vec![[0.46, 0.2, 0.05], [0.5, 0.21, 0.05], [0.51, 0.22, 0.05]];
    let r = validate_visuals(&table, &l.scene);
    assert!(
        r.errors
            .iter()
            .any(|e| e.rule == VisualRule::DrawnPassThrough
                && e.part == "kit_guide"
                && e.message.contains("50.00 mm")),
        "{:#?}",
        r.errors
    );
}

/// R11: the pass-through check stops at its work budget and reports the
/// part it could not verify instead of running unboundedly.
#[test]
fn req_vis_006_pass_through_work_is_bounded() {
    let l = crossing("budget", 10.0, Some(20.0));
    for budget in [0, 50] {
        let r = validate_with_budget(&l.table, &l.scene, budget);
        let budgeted: Vec<_> = r
            .errors
            .iter()
            .filter(|e| e.message.contains("work budget"))
            .collect();
        assert_eq!(budgeted.len(), 1, "{budget}: {:#?}", r.errors);
        assert_eq!(budgeted[0].rule, VisualRule::DrawnPassThrough);
    }
    // Without ramp splines the deck's triangles meet the budget first.
    let mut table = l.table.clone();
    table.manifest.splines.clear();
    table.splines.clear();
    let r = validate_with_budget(&table, &l.scene, 0);
    let budgeted: Vec<_> = r
        .errors
        .iter()
        .filter(|e| e.message.contains("work budget"))
        .collect();
    assert_eq!(budgeted.len(), 1, "{:#?}", r.errors);
    assert_eq!(budgeted[0].part, "decks[0]");
    assert!(
        validate_visuals(&l.table, &l.scene)
            .errors
            .iter()
            .all(|e| !e.message.contains("work budget"))
    );
}

/// REQ-VIS-006: the ball is the largest declared profile, else the
/// standard ball.
#[test]
fn req_vis_006_ball_diameter_is_the_largest_profile() {
    let (_, mut l) = kit_bundle("ball");
    l.table.manifest.balls.profiles = vec!["standard_steel".into(), "jumbo_xl_resin".into()];
    let jumbo = pin_core::builtin_profile("jumbo_xl_resin")
        .unwrap()
        .diameter_m;
    assert!((ball_diameter_m(&l.table) - f64::from(jumbo)).abs() < 1e-9);
    l.table.manifest.balls.profiles.clear();
    assert!((ball_diameter_m(&l.table) - 0.027).abs() < 1e-6);
    l.table.manifest.balls.profiles = vec!["no_such_ball".into()];
    assert!((ball_diameter_m(&l.table) - 0.027).abs() < 1e-6);
}

/// `pin_tablegen validate`: a clean bundle prints the unchanged summary
/// line; a visual finding is a `file: path: message` line with exit code
/// 1, merged with the clearance validator's.
#[test]
fn req_vis_001_cli_reports_visual_errors() {
    let (_, l) = kit_bundle("cli");
    let dir = l.dir.0.to_string_lossy().into_owned();
    let args = std::slice::from_ref(&dir);
    let (summary, _) =
        crate::clearance::validate_cli_output(args).unwrap_or_else(|e| panic!("{e}"));
    let warnings = crate::clearance::validate_bundle(&l.vfs)
        .unwrap()
        .warnings
        .len();
    let plural = if warnings == 1 { "" } else { "s" };
    assert_eq!(
        summary,
        format!("{dir}: clearance ok ({warnings} warning{plural})")
    );
    // The same bundle without any visual node: the CLI fails naming them.
    let without = generate_colliders_only(&kit_layout(), &kit_base()).unwrap();
    write_bundle(&without, &l.dir.0).unwrap();
    let e = crate::clearance::run_validate_cli(args).unwrap_err();
    assert_eq!(e.exit_code(), 1);
    let text = e.to_string();
    assert!(
        text.lines()
            .any(|line| line.starts_with("playfield.glb: meshes[")
                && line.contains("`posts[3]` has no visual node")),
        "{text}"
    );
    assert!(
        text.contains("table.toml: flippers[0]: flipper `flipper:lower_left`"),
        "{text}"
    );
}

/// REQ-VIS-006 is enforced by `pin_tablegen validate` (issue #279): a ramp
/// through a drawn layer-0 wall fails with exit code 1 and a line naming the
/// part and the wall; a ramp that clears the wall by one ball diameter
/// passes with a `clearance ok` summary.
#[test]
fn req_vis_006_cli_rejects_a_ramp_through_a_drawn_wall() {
    let l = crossing("cli_pass", 10.0, None);
    assert!(!validate_bundle(&l.vfs).unwrap().is_ok());
    let dir = l.dir.0.to_string_lossy().into_owned();
    let i = l
        .table
        .manifest
        .splines
        .iter()
        .position(|s| s.id == "kit_ramp")
        .unwrap();
    match crate::clearance::run_validate_cli(std::slice::from_ref(&dir)) {
        Err(crate::layout::CliError::Failed(text)) => {
            let prefix = format!("table.toml: splines[{i}]: ");
            assert!(
                text.lines().any(|line| line.starts_with(&prefix)
                    && line.contains("`kit_ramp`")
                    && line.contains("`walls[0]`")
                    && line.contains("REQ-VIS-006")),
                "{text}"
            );
        }
        other => panic!("expected CliError::Failed (exit 1), got {other:?}"),
    }
    // Positive control: the wire's lowest point at wall top + ball diameter
    // (28 + 27 mm, plus the 1.5 mm tube) clears the wall.
    let need = 28.0 + 27.0 + 1.5;
    let ok = crossing("cli_clear", need, None);
    assert!(validate_bundle(&ok.vfs).unwrap().is_ok());
    let dir = ok.dir.0.to_string_lossy().into_owned();
    let out = crate::clearance::run_validate_cli(std::slice::from_ref(&dir))
        .unwrap_or_else(|e| panic!("{e:?}"));
    assert!(out.starts_with(&format!("{dir}: clearance ok")), "{out}");
}

// ------------------------------------------------------------ hostile input

fn hostile_mesh(
    name: &str,
    positions: Vec<[f32; 3]>,
    indices: Vec<u32>,
    collider: bool,
    layer: u8,
) -> MeshData {
    let mut m = MeshData {
        name: name.to_owned(),
        normals: vec![[0.0, 0.0, 1.0]; positions.len()],
        positions,
        indices,
        transform: [
            [1.0, 0.0, 0.0, 0.0],
            [0.0, 1.0, 0.0, 0.0],
            [0.0, 0.0, 1.0, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ],
        ..MeshData::default()
    };
    m.extras.collider = collider;
    m.extras.collision_layer = Some(layer);
    m
}

/// R11: NaN, empty meshes, out-of-range indices, degenerate triangles and
/// inconsistent tables never panic.
#[test]
fn hostile_scenes_never_panic() {
    let (_, l) = kit_bundle("hostile");
    let mut scene = l.scene.clone();
    let degenerate = vec![[0.48, 0.5, 0.0], [0.48, 0.6, 0.0], [0.48, 0.6, 0.0]];
    for m in [
        hostile_mesh(
            "walls[9]",
            vec![[f32::NAN, 0.0, 0.0]; 3],
            vec![0, 1, 2, 7, 8, 9],
            true,
            0,
        ),
        hostile_mesh("visual:walls[9]", vec![], vec![], false, 0),
        hostile_mesh("posts[9]", vec![], vec![], true, 0),
        hostile_mesh(
            "visual:posts[9]",
            vec![[0.0; 3]; 3],
            vec![0, 1, 2],
            false,
            0,
        ),
        hostile_mesh("visual:posts[9]#x", vec![[1.0; 3]], vec![], false, 0),
        hostile_mesh("walls[8]", degenerate.clone(), vec![0, 1, 2], true, 0),
        hostile_mesh("visual:walls[8]", degenerate, vec![0, 1, 2], false, 0),
        hostile_mesh(
            "deck",
            vec![[0.4, 0.5, 0.01], [0.5, 0.5, 0.01], [0.5, 0.6, 0.01]],
            vec![0, 1, 2, 0, 0, 0],
            true,
            3,
        ),
        hostile_mesh("posts[x]", vec![], vec![], true, 0),
    ] {
        scene.meshes.push(m);
    }
    let r = validate_visuals(&l.table, &scene);
    assert!(
        r.errors.iter().any(|e| e.part == "walls[9]"),
        "{:#?}",
        r.errors
    );
    assert!(!r.errors.iter().any(|e| e.part == "posts[x]"));
    let mut table = l.table.clone();
    table.splines.clear();
    table.manifest.flippers[0].surface_normal = [0.0; 3];
    table.manifest.flippers[1].shape = pin_core::schema::table::FlipperShapeDef::StraightCapsule {
        length: f32::NAN,
        base_radius: 1.0,
        tip_radius: 1.0,
    };
    let _ = validate_visuals(&table, &scene);
    let _ = validate_visuals(&table, &GltfScene::default());
    // Splines that do not construct are skipped.
    assert!(spline_samples(&[[0.0; 3]], false, 1e-5).is_none());
    assert!(spline_samples(&[[0.0; 3], [f32::NAN, 0.0, 0.0]], false, 1e-5).is_none());
    assert!(spline_samples(&[[0.0; 3], [0.0; 3]], false, 1e-5).is_none());
}

/// Generator materials: library colours; bad values are clamped.
#[test]
fn flat_materials_follow_the_library() {
    let lib = pin_core::schema::parts::PartLibrary::builtin().unwrap();
    let m = kit::flat_material(lib.material("acrylic_clear").unwrap());
    assert_eq!(m.name, "acrylic_clear");
    assert!(m.base_color[3] < 1.0);
    assert!(m.base_color.iter().all(|c| (0.0..=1.0).contains(c)));
    let mut def = lib.material("chrome").unwrap().clone();
    def.metallic = f32::NAN;
    def.base_color = "bad".into();
    let m = kit::flat_material(&def);
    assert_eq!(m.metallic, 1.0);
    assert_eq!(&m.base_color[..3], &[1.0, 1.0, 1.0]);
}

/// Kit shapes: ring outer radius, star and cap inside their radius,
/// rollover loop over its switch.
#[test]
fn kit_shapes_stay_inside_their_parts() {
    let ring = kit::post_ring([0.1, 0.2], 0.005, 0.0032, 0.0135);
    let rmax = ring
        .positions
        .iter()
        .map(|p| libm::hypot(f64::from(p[0]) - 0.1, f64::from(p[1]) - 0.2))
        .fold(0.0, max_f64);
    assert!((rmax - 0.005).abs() < 1e-6);
    let star = kit::post_star([0.0, 0.0], 0.008, 5, 0.025, 0.026);
    assert!(
        star.positions
            .iter()
            .all(|p| libm::hypotf(p[0], p[1]) <= 0.008 + 1e-6)
    );
    assert_eq!(star.indices.len() % 3, 0);
    let roll = kit::rollover_loop([0.1, 0.8, 0.0]);
    assert!(
        roll.positions
            .iter()
            .all(|p| (p[1] - 0.8).abs() <= 0.013 && p[2] >= -0.001)
    );
    let c = kit::post_cap([0.0, 0.0], 0.005, 0.028, 0.0295);
    assert!(
        c.positions
            .iter()
            .all(|p| libm::hypotf(p[0], p[1]) <= 0.003 + 1e-7)
    );
}

/// The pose's frame is the solver's: pivot slid along the zipper axis.
#[test]
fn pose_frame_matches_the_solver() {
    let c = config(
        straight(76.0, 11.0, 6.5),
        -30.0,
        50.0,
        [0.0, 0.0, 1.0],
        Some([0.0, 12.0, 0.0]),
    );
    let p = pose(&c, 15.0, 6.0).unwrap();
    assert!((p.frame.pivot - DVec3::new(0.18, 0.126, 0.004)).length() < 1e-9);
    let w = p.frame.world([0.01, 0.02, 0.003]);
    let back = p.frame.local(w);
    assert!((back - DVec3::new(0.01, 0.02, 0.003)).length() < 1e-12);
    let o = to_bat(&c, 15.0, 6.0, w.as_vec3());
    assert!((o.as_dvec3() - back).length() < 1e-6);
    assert!((f64::from(p.bat.reach()) - 0.0825).abs() < 1e-6);
    assert_eq!(p.height, f64::from(FlipperTuning::default().bat_height_m));
}

/// Display of the rules and errors.
#[test]
fn labels_and_display() {
    assert_eq!(VisualRule::UndrawnCollider.label(), "undrawn collider");
    assert_eq!(
        VisualRule::ColliderVisualMismatch.label(),
        "collider/visual mismatch"
    );
    assert_eq!(VisualRule::DrawnPassThrough.label(), "drawn pass-through");
    let e = PartsError::InvalidFlipper {
        field: "shape".into(),
        message: "is bad".into(),
    };
    assert_eq!(e.to_string(), "flipper `shape` is bad");
    let f = VisualFinding {
        rule: VisualRule::UndrawnCollider,
        part: "posts[0]".into(),
        file: "playfield.glb".into(),
        path: "meshes[3]".into(),
        message: "m".into(),
    };
    assert_eq!(f.to_string(), "playfield.glb: meshes[3]: m");
    let v = f.to_validation_error();
    assert_eq!(
        (v.file, v.path, v.message),
        ("playfield.glb".into(), "meshes[3]".into(), "m".into())
    );
    let _: &dyn std::error::Error = &f;
    assert!(VisualReport::default().is_ok());
    assert_eq!(GENERATED_PREFIX, "tablegen:");
    assert!(SHAFT_PROUD_M < f64::from(VISUAL_TOLERANCE_MM) * 1e-3);
}

// ------------------------------------------------------------ properties

type RandomLayout = (LayoutManifest, Vec<(f32, f32, f32)>);

fn random_layout() -> impl Strategy<Value = RandomLayout> {
    let post = (
        40.0f32..470.0,
        400.0f32..1000.0,
        2.0f32..12.0,
        any::<bool>(),
    );
    let wall = (
        40.0f32..470.0,
        400.0f32..1000.0,
        20.0f32..200.0,
        0.0f32..core::f32::consts::TAU,
    );
    let flipper = (20.0f32..80.0, 0.3f32..0.9, 0.3f32..0.9);
    (
        prop::collection::vec(post, 0..6),
        prop::collection::vec(wall, 0..4),
        20.0f32..120.0,
        prop::collection::vec(flipper, 1..3),
    )
        .prop_map(|(posts, walls, wall_height, flippers)| {
            let mut l = kit_layout();
            l.playfield.wall_height = wall_height;
            l.posts = posts
                .into_iter()
                .map(|(x, y, r, rubber)| pin_core::schema::layout::Post {
                    position: [x, y],
                    radius: r,
                    rubber,
                })
                .collect();
            l.walls = walls
                .into_iter()
                .map(|(x, y, len, a)| pin_core::schema::layout::Wall {
                    points: vec![[x, y], [x + len * libm::cosf(a), y + len * libm::sinf(a)]],
                    closed: false,
                    material: pin_core::Material::Wood,
                })
                .collect();
            (l, flippers)
        })
}

/// The kit base table without parts, with straight flippers of the given
/// (length, base fraction, tip fraction).
fn plain_base(flippers: &[(f32, f32, f32)]) -> TableManifest {
    let mut base = kit_base();
    base.parts.clear();
    let template = base.flippers[0].clone();
    base.flippers = flippers
        .iter()
        .enumerate()
        .map(|(i, &(l, rb, rt))| {
            let mut f = template.clone();
            f.id = format!("f{i}");
            f.base_position = [100.0 + 150.0 * i as f32, 120.0, 0.0];
            f.shape = pin_core::schema::table::FlipperShapeDef::StraightCapsule {
                length: l,
                base_radius: rb * 15.0,
                tip_radius: rt * 10.0,
            };
            f
        })
        .collect();
    base
}

thread_local! {
    /// The kit fixture's loaded table (built once per test thread).
    static KIT: LoadedTable = kit_bundle("thread").1.table;
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 12, ..ProptestConfig::default() })]

    /// REQ-VIS-001 (property): random posts, walls, flippers and lane
    /// guides generate a bundle whose visuals validate clean, and dropping
    /// any one visual node names exactly its part.
    #[test]
    fn req_vis_001_random_layouts_validate_clean(
        (layout, flippers) in random_layout(),
        pick in any::<prop::sample::Index>(),
    ) {
        let base = plain_base(&flippers);
        let g = match generate(&layout, &base) {
            Ok(g) => g,
            Err(e) => return Err(TestCaseError::reject(e.to_string())),
        };
        let l = load_generated(&g, "prop");
        let r = validate_visuals(&l.table, &l.scene);
        let wrong: Vec<_> = r
            .errors
            .iter()
            .filter(|e| e.rule != VisualRule::DrawnPassThrough)
            .collect();
        prop_assert!(wrong.is_empty(), "{:#?}", wrong);
        let mains: Vec<&MeshData> = l
            .scene
            .meshes
            .iter()
            .filter(|m| m.name.starts_with(VISUAL_PREFIX) && !m.name.contains('#'))
            .collect();
        prop_assume!(!mains.is_empty());
        let victim = mains[pick.index(mains.len())].name.clone();
        let owner = victim.strip_prefix(VISUAL_PREFIX).unwrap().to_owned();
        let mut scene = l.scene.clone();
        scene.meshes.retain(|m| m.name != victim);
        let r = validate_visuals(&l.table, &scene);
        let undrawn: Vec<String> = r
            .errors
            .iter()
            .filter(|e| e.rule == VisualRule::UndrawnCollider)
            .map(|e| e.part.clone())
            .collect();
        prop_assert_eq!(undrawn, vec![owner]);
    }

    /// R11: random glb bytes through `load_gltf` never make the validator
    /// panic (bounded run).
    #[test]
    fn random_glb_bytes_never_panic(
        bytes in prop::collection::vec(any::<u8>(), 0..512),
        header in any::<bool>(),
    ) {
        let table = KIT.with(Clone::clone);
        let dir = scratch("bytes");
        let mut data = if header { b"glTF\x02\0\0\0".to_vec() } else { Vec::new() };
        data.extend_from_slice(&bytes);
        std::fs::write(dir.0.join("x.glb"), &data).unwrap();
        let vfs = Vfs::open(&dir.0).unwrap();
        if let Ok(scene) = load_gltf(&vfs, "x.glb") {
            let _ = validate_visuals(&table, &scene);
        }
    }

    /// R11: random meshes with NaN, huge and degenerate values never panic.
    #[test]
    fn random_meshes_never_panic(
        points in prop::collection::vec(prop::array::uniform3(prop_oneof![
            -1.0f32..1.0,
            Just(f32::NAN),
            Just(f32::INFINITY),
            Just(0.0f32),
            Just(1.0e30f32),
        ]), 0..24),
        indices in prop::collection::vec(0u32..30, 0..48),
        name in prop_oneof![
            Just("walls[0]"),
            Just("posts[1]"),
            Just("visual:posts[1]"),
            Just("visual:walls[0]"),
            Just("visual:flipper:lower_left"),
            Just("visual:posts[1]#ring"),
            Just("decks[0]"),
            Just("mech:bumper_1.ring"),
            Just("mech:bumper_1.skirt"),
            Just("visual:mech:bumper_1#cap"),
        ],
        collider in any::<bool>(),
        layer in 0u8..3,
    ) {
        let table = KIT.with(Clone::clone);
        let mut scene = GltfScene::default();
        scene.meshes.push(hostile_mesh(name, points.clone(), indices.clone(), collider, layer));
        scene.meshes.push(hostile_mesh("walls[0]", points, indices, true, 0));
        let _ = validate_visuals(&table, &scene);
    }
}

// ------------------------------------------------------------ mechs (#106)

/// Every mech kind on the kit fixture (bumper_1 and orbit_magnet are the
/// apex fixture's own): a gate bound to the layout's `walls[0]` collider,
/// a raised-layer drop target, a diverter with nothing bound.
const MECH_TABLE: &str = r#"
[[mechs]]
id = "kit_sling"
kind = "sling"
position = [120.0, 300.0, 0.0]
angle_deg = 35.0

[[mechs]]
id = "kit_kickback"
kind = "kickback"
position = [30.0, 250.0, 0.0]
angle_deg = 90.0

[[mechs]]
id = "kit_drop"
kind = "drop_target"
position = [200.0, 470.0, 0.0]
angle_deg = 290.0
layer = 1

[[mechs]]
id = "kit_spinner"
kind = "spinner"
position = [60.0, 745.0, 0.0]
length = 34.0

[[mechs]]
id = "kit_vuk"
kind = "vuk"
position = [110.0, 900.0, 0.0]
radius = 14.0

[[mechs]]
id = "kit_plunger"
kind = "plunger"
position = [492.0, 50.0, 0.0]

[[mechs]]
id = "walls[0]"
kind = "gate"
position = [480.0, 300.0, 0.0]

[[mechs]]
id = "kit_diverter"
kind = "diverter"
position = [175.0, 950.0, 0.0]

[[mechs]]
id = "kit_newton"
kind = "newton_ball"
position = [330.0, 450.0, 0.0]
length = 50.0
"#;

fn mech_bundle(tag: &str) -> (GeneratedTable, Loaded) {
    let base = TableManifest::from_toml_str(&format!(
        "{}\n{KIT_TABLE}\n{MECH_TABLE}",
        std::fs::read_to_string(apex_dir().join("table.toml")).unwrap()
    ))
    .unwrap_or_else(|e| panic!("{e}"));
    let mut base = base;
    base.balls.profiles = vec!["standard_steel".into()];
    base.balls.restrict.clear();
    let g = generate(&kit_layout(), &base).unwrap_or_else(|e| panic!("{e}"));
    let l = load_generated(&g, tag);
    (g, l)
}

/// World bounds of a loaded node.
fn node_bounds(m: &MeshData) -> (DVec3, DVec3) {
    m.positions.iter().fold(
        (DVec3::splat(f64::INFINITY), DVec3::splat(f64::NEG_INFINITY)),
        |(lo, hi), p| {
            let p = DVec3::new(f64::from(p[0]), f64::from(p[1]), f64::from(p[2]));
            (surface::vmin3(lo, p), surface::vmax3(hi, p))
        },
    )
}

fn mech_node_names(def: &pin_core::schema::table::MechDef) -> Vec<String> {
    let owner = format!("{MECH_PREFIX}{}", def.id);
    moving_parts(def.kind)
        .iter()
        .map(|p| format!("{owner}.{p}"))
        .chain(
            static_details(def.kind)
                .iter()
                .map(|d| format!("{VISUAL_PREFIX}{owner}#{d}")),
        )
        .collect()
}

/// REQ-VIS-001, REQ-VIS-002: the generator draws every mech of the table
/// with the contract's names, `collider: false`, the mech's layer and
/// `visual_of`, after every other node, in `[[mechs]]` then `[[magnets]]`
/// order; the gate copies its bound collider; the bundle validates clean.
#[test]
fn req_vis_002_generator_draws_every_mech_with_the_contract_names() {
    let (g, l) = mech_bundle("mechs");
    let scene = &l.scene;
    let manifest = &l.table.manifest;
    assert_eq!(manifest.mechs.len(), 10);
    let index = |name: &str| {
        scene
            .meshes
            .iter()
            .position(|m| m.name == name)
            .unwrap_or_else(|| panic!("no node {name}"))
    };
    let last_flipper = index("visual:flipper:kit_banana#shaft");
    let mut order = Vec::new();
    let text = String::from_utf8_lossy(&g.glb);
    for def in &manifest.mechs {
        let names = mech_node_names(def);
        assert!(!names.is_empty());
        let mut vertices = 0;
        for name in &names {
            let m = mesh(scene, name);
            assert!(!m.extras.collider, "{name}");
            assert_eq!(m.extras.collision_layer, Some(def.layer.unwrap_or(0)));
            assert!(!m.indices.is_empty(), "{name}");
            vertices += m.positions.len();
            order.push(index(name));
        }
        assert!(vertices <= MAX_MECH_VERTICES, "{}: {vertices}", def.id);
        assert!(text.contains(&format!("\"visual_of\":\"mech:{}\"", def.id)));
    }
    order.push(index("visual:magnet:orbit_magnet#cap"));
    assert!(text.contains("\"visual_of\":\"magnet:orbit_magnet\""));
    assert!(
        order[0] > last_flipper,
        "mech nodes follow every other node"
    );
    assert!(
        order.windows(2).all(|w| w[1] == w[0] + 1),
        "[[mechs]] then [[magnets]] order: {order:?}"
    );
    // #107: only the kit-III nodes (here the wireform `return_wireform`)
    // follow the last magnet.
    let last = order.last().copied().unwrap();
    assert!(
        scene.meshes[last + 1..]
            .iter()
            .all(|m| m.name == "visual:return_wireform"
                || m.name.starts_with("visual:return_wireform#")),
        "{:?}",
        scene.meshes[last + 1..]
            .iter()
            .map(|m| &m.name)
            .collect::<Vec<_>>()
    );
    assert!(
        scene.meshes[last + 1..]
            .iter()
            .any(|m| m.name == "visual:return_wireform")
    );
    // The gate's flap is its bound collider, exactly.
    let flap = node_bounds(mesh(scene, "mech:walls[0].flap"));
    assert_eq!(flap, node_bounds(mesh(scene, "walls[0]")));
    // Materials come from the library.
    let mat = |name: &str| {
        let m = mesh(scene, name);
        scene.materials[m.material.unwrap()].name.clone()
    };
    assert_eq!(mat("mech:bumper_1.ring"), "chrome");
    assert_eq!(mat("mech:kit_sling.rubber"), "rubber_white");
    assert_eq!(mat("visual:mech:kit_vuk#cup"), "plastic_black");
    let lib = pin_core::schema::parts::PartLibrary::builtin().unwrap();
    for m in &scene.meshes {
        if m.name.starts_with(MECH_PREFIX) || m.name.contains(":mech:") {
            let name = &scene.materials[m.material.unwrap()].name;
            assert!(lib.material(name).is_some(), "{}: {name}", m.name);
        }
    }
    let report = validate_visuals(&l.table, scene);
    assert!(report.is_ok(), "{:#?}", report.errors);
    let report = validate_bundle(&l.vfs).unwrap();
    assert!(report.is_ok(), "{:#?}", report.errors);
}

/// REQ-VIS-001: a mech whose nodes were removed is an UndrawnCollider
/// naming `mech:<id>`, file `table.toml`, path `mechs[<i>]` (every kind);
/// keeping any one of its nodes counts as drawn.
#[test]
fn req_vis_001_undrawn_mech_names_the_mech() {
    let (_, l) = mech_bundle("mech_undrawn");
    for (i, def) in l.table.manifest.mechs.iter().enumerate() {
        let owner = format!("mech:{}", def.id);
        let mine = |m: &MeshData| {
            m.name.starts_with(&format!("{owner}."))
                || m.name.starts_with(&format!("visual:{owner}#"))
        };
        let mut scene = l.scene.clone();
        scene.meshes.retain(|m| !mine(m));
        let r = validate_visuals(&l.table, &scene);
        assert_eq!(r.errors.len(), 1, "{owner}: {:#?}", r.errors);
        let e = &r.errors[0];
        assert_eq!(e.rule, VisualRule::UndrawnCollider);
        assert_eq!(e.part, owner);
        assert_eq!(e.file, "table.toml");
        assert_eq!(e.path, format!("mechs[{i}]"));
        assert!(e.message.contains(&owner), "{}", e.message);
    }
    // A single static node (not a contact node) is "drawn", but a missing
    // contact node is a mismatch naming the mech.
    let mut scene = l.scene.clone();
    scene.meshes.retain(|m| m.name != "mech:bumper_1.ring");
    let r = validate_visuals(&l.table, &scene);
    assert_eq!(
        names(&r),
        vec![(VisualRule::ColliderVisualMismatch, "mech:bumper_1".into())]
    );
    assert!(r.errors[0].message.contains("mech:bumper_1.ring"));
    // A node of mech `a.b` does not draw mech `a`.
    let mut scene = l.scene.clone();
    for m in &mut scene.meshes {
        if m.name.starts_with("mech:kit_vuk") || m.name.starts_with("visual:mech:kit_vuk") {
            m.name = m.name.replace("kit_vuk", "kit_vuk.x");
        }
    }
    let r = validate_visuals(&l.table, &scene);
    assert_eq!(
        names(&r),
        vec![(VisualRule::UndrawnCollider, "mech:kit_vuk".into())]
    );
}

/// REQ-VIS-001: a moved or scaled contact node disagrees with the
/// collider beyond 0.1 mm (a ColliderVisualMismatch naming the mech and
/// the node); within 0.1 mm it is clean; a static piece lifted off the
/// playfield where nothing collides breaks REQ-VIS-006.
#[test]
fn req_vis_001_moved_or_scaled_mech_node_is_a_mismatch() {
    let (_, l) = mech_bundle("mech_mismatch");
    let scale = |scene: &mut GltfScene, name: &str, f: f32| {
        let m = scene.meshes.iter_mut().find(|m| m.name == name).unwrap();
        let (lo, hi) = node_bounds(m);
        let c = (lo + hi) * 0.5;
        for p in &mut m.positions {
            for k in 0..3 {
                p[k] = (f64::from(p[k]) + (f64::from(p[k]) - c[k]) * f64::from(f - 1.0)) as f32;
            }
        }
    };
    for (name, d, owner) in [
        ("mech:bumper_1.ring", [0.0002, 0.0, 0.0], "mech:bumper_1"),
        ("mech:kit_sling.arm", [0.0, -0.0002, 0.0], "mech:kit_sling"),
        ("mech:kit_drop.face", [0.0, 0.0, 0.0002], "mech:kit_drop"),
        (
            "mech:kit_spinner.flap",
            [0.0, 0.0, -0.0002],
            "mech:kit_spinner",
        ),
        (
            "mech:kit_plunger.tip",
            [0.0, 0.0002, 0.0],
            "mech:kit_plunger",
        ),
        (
            "mech:kit_kickback.rubber",
            [0.0, 0.0002, 0.0],
            "mech:kit_kickback",
        ),
        ("mech:walls[0].flap", [0.0002, 0.0, 0.0], "mech:walls[0]"),
        (
            "visual:mech:kit_newton#rail",
            [0.0, 0.0, 0.001],
            "mech:kit_newton",
        ),
        (
            "visual:mech:kit_vuk#rim",
            [0.0, 0.0, 0.0006],
            "mech:kit_vuk",
        ),
        (
            "mech:kit_diverter.blade",
            [0.0, 0.0, 0.001],
            "mech:kit_diverter",
        ),
        (
            "visual:mech:bumper_1#cap",
            [0.0, 0.0, 0.0006],
            "mech:bumper_1",
        ),
        ("visual:magnet:orbit_magnet#cap", [0.0, 0.0, 0.01], ""),
    ] {
        let mut scene = l.scene.clone();
        shift(&mut scene, name, true, d);
        let r = validate_visuals(&l.table, &scene);
        if owner.is_empty() {
            // Magnets have no collider and no mech entry: not checked.
            assert!(r.is_ok(), "{name}: {:#?}", r.errors);
            continue;
        }
        assert!(!r.errors.is_empty(), "{name}");
        for e in &r.errors {
            assert_eq!(e.rule, VisualRule::ColliderVisualMismatch, "{name}");
            assert_eq!(e.part, owner, "{name}");
            assert!(e.path.starts_with("meshes["), "{}", e.path);
        }
        assert!(
            r.errors.iter().any(|e| e.message.contains(name)),
            "{name}: {:#?}",
            r.errors
        );
        // Within 0.1 mm (and not lifting a flush piece): clean.
        if d[2] == 0.0 {
            let mut scene = l.scene.clone();
            shift(&mut scene, name, true, d.map(|v| v * 0.4));
            let r = validate_visuals(&l.table, &scene);
            assert!(r.is_ok(), "{name}: {:#?}", r.errors);
        }
    }
    for (name, f) in [("mech:kit_drop.face", 1.02), ("mech:bumper_1.ring", 0.98)] {
        let mut scene = l.scene.clone();
        scale(&mut scene, name, f);
        let r = validate_visuals(&l.table, &scene);
        assert!(
            r.errors
                .iter()
                .any(|e| e.rule == VisualRule::ColliderVisualMismatch && e.message.contains(name)),
            "{name}: {:#?}",
            r.errors
        );
    }
    // A contact node with no vertex.
    let mut scene = l.scene.clone();
    let m = scene
        .meshes
        .iter_mut()
        .find(|m| m.name == "mech:kit_drop.face")
        .unwrap();
    m.positions.clear();
    let r = validate_visuals(&l.table, &scene);
    assert!(r.errors[0].message.contains("no vertex"), "{:#?}", r.errors);
}

/// The validator skips `tablegen:backbox.*` mechs and mechs the solver
/// refuses (the loader reports those), and gives no finding for a sensor
/// `target` switch with a position (it has no collider, REQ-VIS-006; a
/// stand-up target with a collider is a `standup_target` mech since #282,
/// see `req_vis_001_standup_mech_is_drawn_and_validated`).
#[test]
fn req_vis_001_mech_rule_skips_backbox_refused_and_pending() {
    let (_, l) = mech_bundle("mech_skip");
    let mut table = l.table.clone();
    let mut extra = table.manifest.mechs[0].clone();
    extra.id = format!("{BACKBOX_PREFIX}bumper");
    table.manifest.mechs.push(extra);
    // Refused by the solver: still must be drawn, but has no footprint.
    let refused = table
        .manifest
        .mechs
        .iter_mut()
        .find(|m| m.id == "kit_sling")
        .unwrap();
    refused.length = Some(f32::NAN);
    let mut target = table.manifest.switches[0].clone();
    target.id = "kit_standup".into();
    target.kind = pin_core::schema::table::SwitchKind::Target;
    target.position = Some([250.0, 500.0, 0.0]);
    table.manifest.switches.push(target);
    let mut scene = l.scene.clone();
    shift(&mut scene, "mech:kit_sling.rubber", true, [0.01, 0.0, 0.0]);
    let r = validate_visuals(&table, &scene);
    assert!(r.is_ok(), "{:#?}", r.errors);
}

/// R11: a mech the solver would refuse is a GenError naming `mechs[i]`
/// (generation stops; nothing is half drawn), and a magnet likewise.
#[test]
fn hostile_mechs_are_gen_errors_naming_the_entry() {
    let mut base = kit_base();
    let i = base.mechs.len();
    let mut bad = base.mechs[0].clone();
    bad.id = "bad".into();
    bad.radius = Some(f32::INFINITY);
    base.mechs.push(bad);
    let e = generate(&kit_layout(), &base).unwrap_err();
    assert_eq!(e.element, format!("mechs[{i}]"));
    assert!(e.message.contains("`radius`"), "{e}");
    let mut base = kit_base();
    base.magnets[0].position[0] = f32::NAN;
    let e = generate(&kit_layout(), &base).unwrap_err();
    assert_eq!(e.element, "magnets[0]");
}

/// REQ-VIS-001 (#106 acceptance): every mech of the four shipped tables
/// is drawn with the contract's nodes, each mech under the vertex budget,
/// inside the loader's glb budgets (generation checks them), and the
/// mech rules are clean (with the shipped `physics_defaults.toml`).
#[test]
fn req_vis_001_shipped_tables_draw_every_mech() {
    let tables = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables");
    let mut kinds = std::collections::BTreeSet::new();
    for name in ["greybox", "apex_circuit", "sky_deck", "feature_lab"] {
        let dir = tables.join(name);
        let read = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap();
        let layout = LayoutManifest::from_toml_str(&read("layout.toml")).unwrap();
        let base = TableManifest::from_toml_str(&read("table.toml")).unwrap();
        let g = generate(&layout, &base).unwrap_or_else(|e| panic!("{name}: {e}"));
        let mut glb_names: std::collections::BTreeMap<String, usize> = Default::default();
        let d = scratch(name);
        std::fs::write(d.0.join("playfield.glb"), &g.glb).unwrap();
        // The loader's default budgets.
        let load = load_gltf(&Vfs::open(&d.0).unwrap(), "playfield.glb")
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        for m in &load.meshes {
            *glb_names.entry(m.name.clone()).or_default() += m.positions.len();
        }
        for def in &base.mechs {
            kinds.insert(format!("{:?}", def.kind));
            let mut v = 0;
            for n in mech_node_names(def) {
                v += glb_names
                    .get(&n)
                    .unwrap_or_else(|| panic!("{name}: no node {n}"));
            }
            assert!(v <= MAX_MECH_VERTICES, "{name} {}: {v}", def.id);
        }
        for m in &base.magnets {
            assert!(glb_names.contains_key(&format!("visual:magnet:{}#cap", m.id)));
        }
    }
    // The shipped tables use these kinds between them.
    for k in [
        "Bumper",
        "Sling",
        "DropTarget",
        "Spinner",
        "Vuk",
        "Plunger",
        "Kickback",
        "Diverter",
        "NewtonBall",
        "Gate",
    ] {
        assert!(kinds.contains(k), "{k}");
    }
}

// ------------------------------------------------------------ stand-up targets (#282)

/// A stand-up target mech (#282) on the mech fixture, with its switch and
/// a `standup_target` part bound to it.
const STANDUP_TABLE: &str = r#"
[[switches]]
id = "kit_standup_sw"
number = 210
kind = "target"

[[mechs]]
id = "kit_standup"
kind = "standup_target"
switch = "kit_standup_sw"
position = [400.0, 820.0, 0.0]
angle_deg = 250.0

[[parts]]
id = "kit_standup_face"
kind = "standup_target"
bind = "mechs:kit_standup"
material = "plastic_black"
"#;

fn standup_bundle(tag: &str) -> (GeneratedTable, Loaded) {
    let mut base = TableManifest::from_toml_str(&format!(
        "{}\n{KIT_TABLE}\n{MECH_TABLE}\n{STANDUP_TABLE}",
        std::fs::read_to_string(apex_dir().join("table.toml")).unwrap()
    ))
    .unwrap_or_else(|e| panic!("{e}"));
    base.balls.profiles = vec!["standard_steel".into()];
    base.balls.restrict.clear();
    let g = generate(&kit_layout(), &base).unwrap_or_else(|e| panic!("{e}"));
    let l = load_generated(&g, tag);
    (g, l)
}

/// REQ-VIS-001, REQ-VIS-002 (#282): a `standup_target` mech is drawn as
/// `mech:<id>.face` (its contact part, the bound part's material) and
/// `visual:mech:<id>#base`, after the other mechs in `[[mechs]]` order;
/// the face bounds equal the collider footprint within 0.1 mm; the bundle
/// validates clean. Undrawn is an UndrawnCollider; a missing face, a face
/// shifted by 0.2 mm, a stray vertex or a lifted base is a
/// ColliderVisualMismatch naming `mech:<id>`.
#[test]
fn req_vis_001_standup_mech_is_drawn_and_validated() {
    let (_, l) = standup_bundle("standup");
    let scene = &l.scene;
    let manifest = &l.table.manifest;
    let i = manifest
        .mechs
        .iter()
        .position(|m| m.id == "kit_standup")
        .unwrap();
    let def = &manifest.mechs[i];
    assert_eq!(
        mech_node_names(def),
        ["mech:kit_standup.face", "visual:mech:kit_standup#base"]
    );
    let index = |name: &str| scene.meshes.iter().position(|m| m.name == name).unwrap();
    let face = index("mech:kit_standup.face");
    assert_eq!(index("visual:mech:kit_standup#base"), face + 1);
    // After the previous mech's last node.
    let prev = mech_node_names(&manifest.mechs[i - 1]);
    assert_eq!(index(prev.last().unwrap()) + 1, face);
    let m = &scene.meshes[face];
    assert!(!m.extras.collider);
    assert_eq!(m.extras.collision_layer, Some(0));
    assert_eq!(scene.materials[m.material.unwrap()].name, "plastic_black");
    // Face bounds equal the collider footprint within 0.1 mm.
    let r = resolve_mech(def, &pin_core::schema::physics::MechDefaults::default()).unwrap();
    let (clo, chi) = mech_collider(&r).bounds().unwrap();
    let (lo, hi) = node_bounds(m);
    for k in 0..3 {
        assert!((lo[k] - clo[k]).abs() <= 1.0e-4, "lo {k}: {lo} vs {clo:?}");
        assert!((hi[k] - chi[k]).abs() <= 1.0e-4, "hi {k}: {hi} vs {chi:?}");
    }
    let report = validate_visuals(&l.table, scene);
    assert!(report.is_ok(), "{:#?}", report.errors);
    let report = validate_bundle(&l.vfs).unwrap();
    assert!(report.is_ok(), "{:#?}", report.errors);

    let owner = "mech:kit_standup";
    // Undrawn.
    let mut s = scene.clone();
    s.meshes.retain(|m| !m.name.contains("mech:kit_standup"));
    let r = validate_visuals(&l.table, &s);
    assert_eq!(names(&r), vec![(VisualRule::UndrawnCollider, owner.into())]);
    assert_eq!(r.errors[0].path, format!("mechs[{i}]"));
    assert_eq!(r.errors[0].file, "table.toml");
    // Missing contact part.
    let mut s = scene.clone();
    s.meshes.retain(|m| m.name != "mech:kit_standup.face");
    let r = validate_visuals(&l.table, &s);
    assert_eq!(
        names(&r),
        vec![(VisualRule::ColliderVisualMismatch, owner.into())]
    );
    assert!(r.errors[0].message.contains("mech:kit_standup.face"));
    // Face shifted by 0.2 mm on each axis: a mismatch; by 0.04 mm: clean.
    for d in [[0.0002, 0.0, 0.0], [0.0, -0.0002, 0.0], [0.0, 0.0, 0.0002]] {
        let mut s = scene.clone();
        shift(&mut s, "mech:kit_standup.face", true, d);
        let r = validate_visuals(&l.table, &s);
        assert!(!r.errors.is_empty(), "{d:?}");
        assert!(
            r.errors
                .iter()
                .all(|e| e.rule == VisualRule::ColliderVisualMismatch && e.part == owner),
            "{:#?}",
            r.errors
        );
        let mut s = scene.clone();
        shift(&mut s, "mech:kit_standup.face", true, d.map(|v| v * 0.2));
        let r = validate_visuals(&l.table, &s);
        assert!(r.is_ok(), "{d:?}: {:#?}", r.errors);
    }
    // A stray vertex 1 mm above the face's top.
    let mut s = scene.clone();
    let m = s
        .meshes
        .iter_mut()
        .find(|m| m.name == "mech:kit_standup.face")
        .unwrap();
    let top = m
        .positions
        .iter()
        .map(|p| p[2])
        .fold(f32::NEG_INFINITY, max_f32);
    let k = m.positions.iter().position(|p| p[2] == top).unwrap();
    m.positions[k][2] += 0.001;
    let r = validate_visuals(&l.table, &s);
    assert!(
        r.errors
            .iter()
            .any(|e| e.rule == VisualRule::ColliderVisualMismatch
                && e.part == owner
                && e.message.contains("vertex")),
        "{:#?}",
        r.errors
    );
    // The flush base lifted 1 mm off the playfield.
    let mut s = scene.clone();
    shift(
        &mut s,
        "visual:mech:kit_standup#base",
        true,
        [0.0, 0.0, 0.001],
    );
    let r = validate_visuals(&l.table, &s);
    assert_eq!(
        names(&r),
        vec![(VisualRule::ColliderVisualMismatch, owner.into())]
    );
}

/// R11 (#282): hostile stand-up parameters and a non-rectangular face
/// style are GenErrors naming `mechs[i]` and the field.
#[test]
fn hostile_standup_mechs_are_gen_errors_naming_the_entry() {
    let i = {
        let base = TableManifest::from_toml_str(&format!(
            "{}\n{KIT_TABLE}\n{MECH_TABLE}\n{STANDUP_TABLE}",
            std::fs::read_to_string(apex_dir().join("table.toml")).unwrap()
        ))
        .unwrap();
        base.mechs
            .iter()
            .position(|m| m.id == "kit_standup")
            .unwrap()
    };
    for (field, value) in [
        ("length", "nan"),
        ("height", "inf"),
        ("thickness", "0.0"),
        ("length", "-4.0"),
        ("height", "10000.0"),
        ("thickness", "500.5"),
        ("layer", "8"),
        ("angle_deg", "nan"),
    ] {
        let mut base = TableManifest::from_toml_str(&format!(
            "{}\n{KIT_TABLE}\n{MECH_TABLE}\n{STANDUP_TABLE}",
            std::fs::read_to_string(apex_dir().join("table.toml")).unwrap()
        ))
        .unwrap();
        let m = &mut base.mechs[i];
        let v: f32 = value.parse().unwrap();
        match field {
            "length" => m.length = Some(v),
            "height" => m.height = Some(v),
            "thickness" => m.thickness = Some(v),
            "layer" => m.layer = Some(8),
            _ => m.angle_deg = Some(v),
        }
        let e = generate(&kit_layout(), &base).unwrap_err();
        assert_eq!(e.element, format!("mechs[{i}]"), "{field} = {value}");
        assert!(e.message.contains(&format!("`{field}`")), "{e}");
    }
    let mut base = TableManifest::from_toml_str(&format!(
        "{}\n{KIT_TABLE}\n{MECH_TABLE}\n{}",
        std::fs::read_to_string(apex_dir().join("table.toml")).unwrap(),
        STANDUP_TABLE.replace(
            "material = \"plastic_black\"",
            "overrides = { shape = \"round\" }"
        )
    ))
    .unwrap();
    base.balls.profiles = vec!["standard_steel".into()];
    let e = generate(&kit_layout(), &base).unwrap_err();
    assert_eq!(e.element, format!("mechs[{i}]"));
    assert!(e.message.contains("`shape`"), "{e}");
}

/// A negative lowest vertex alone does not establish underpass clearance.
/// Check the entire span and include the declared ball and tube radius.
#[test]
fn req_vis_006_recessed_passage_needs_headroom_across_the_whole_run() {
    let mut l = crossing("underpass", -44.0, Some(56.0));
    shift(&mut l.scene, "decks[0]", true, [0.0, 0.0, -0.1]);
    let report = validate_visuals(&l.table, &l.scene);
    assert!(report.is_ok(), "{report:?}");
    for dz in [0.018, 0.048] {
        let mut scene = l.scene.clone();
        shift(&mut scene, "decks[0]", false, [0.0, 0.0, dz]);
        assert_eq!(
            names(&validate_visuals(&l.table, &scene)),
            vec![(VisualRule::DrawnPassThrough, "decks[0]".to_owned())]
        );
    }
    let close = crossing("underpass_shallow_wire", -28.0, None);
    assert_eq!(
        names(&validate_visuals(&close.table, &close.scene)),
        vec![(VisualRule::DrawnPassThrough, "kit_ramp".to_owned())]
    );
}

/// SPEC A.5, REQ-VIS-006. Material and size edits go through the complete
/// manifest -> GLB -> bundle loader path. A style-only change must not
/// introduce any of the kit's nominal dimensions into the physics model.
#[test]
fn part_styles_drive_solver_dimensions_and_independent_finishes() {
    let text = format!(
        r##"
{}
{KIT_TABLE}
{MECH_TABLE}
[[materials]]
id = "coated"
base_color = "#000000"
metallic = 0.65
roughness = 0.27
physical = "plastic"

[[part_styles]]
id = "wireform"
kind = "wireform"
tube_radius = 2.45
tube_sides = 16
material = "brushed_steel"

[[part_styles]]
kind = "pop_bumper"
id = "tower"
material = "coated"
color = "#ff0080"
diameter = 60.0
height = 44.0
trim_material = "chrome"

[[parts]]
id = "jet"
kind = "pop_bumper"
style = "tower"
bind = "mechs:bumper_1"
overrides = {{ height = 41.0 }}

[[part_styles]]
id = "slingshot"
kind = "slingshot"
trim_material = "plastic_black"

[[parts]]
id = "flap"
kind = "spinner"
bind = "kit_spinner"
overrides = {{ width = 42.0, height = 16.0, thickness = 2.0 }}

[[parts]]
id = "launcher"
kind = "decoration"
bind = "mechs:kit_plunger"
material = "rubber_red"
overrides = {{ trim_material = "brushed_steel" }}

[[parts]]
id = "lane"
kind = "lane_guide"
bind = "lanes[0]"
overrides = {{ height = 42.0, color = "#008000" }}
"##,
        std::fs::read_to_string(apex_dir().join("table.toml")).unwrap()
    );
    let mut base = TableManifest::from_toml_str(&text).unwrap();
    base.balls.profiles = vec!["standard_steel".into()];
    base.balls.restrict.clear();
    let generated = generate(&kit_layout(), &base).unwrap();
    let loaded = load_generated(&generated, "part_custom");
    let scene = &loaded.scene;
    let mat = |node: &str| &scene.materials[mesh(scene, node).material.unwrap()];
    let def = |id: &str| {
        loaded
            .table
            .manifest
            .mechs
            .iter()
            .find(|m| m.id == id)
            .unwrap()
    };
    assert_eq!(mat("visual:return_wireform").name, "brushed_steel");
    let jet = def("bumper_1");
    assert_eq!((jet.radius, jet.height), (Some(30.), Some(41.)));
    let (lo, hi) = node_bounds(mesh(scene, "mech:bumper_1.ring"));
    assert!((hi.x - lo.x - 0.060).abs() < 1e-4);
    assert!((hi.z - 0.041).abs() < 1e-6);
    let finish = mat("visual:mech:bumper_1#body");
    assert_eq!(finish.metallic, 0.65);
    assert_eq!(finish.roughness, 0.27);
    assert_eq!(finish.base_color[..2], [1., 0.]);
    assert!((finish.base_color[2] - 0.21586).abs() < 1e-5);
    assert_eq!(mat("visual:mech:bumper_1#cap").name, "chrome");
    assert_eq!(mat("visual:mech:kit_sling#cover").name, "plastic_black");
    assert_eq!(def("kit_sling").length, None);
    assert_eq!(mat("mech:kit_plunger.tip").name, "rubber_red");
    assert_eq!(mat("mech:kit_plunger.rod").name, "brushed_steel");
    let spinner = def("kit_spinner");
    assert_eq!(
        (spinner.length, spinner.radius, spinner.thickness),
        (Some(34.), Some(16.), Some(2.))
    );
    assert_eq!(spinner.height, None);
    for side in ["left", "right"] {
        let name = format!("tablegen:lanes[0].{side}");
        for id in [&name, &format!("visual:{name}")] {
            assert!((top(mesh(scene, id)) - 0.042).abs() < 1e-6);
        }
        let color = mat(&format!("visual:{name}")).base_color;
        assert!((color[1] - 0.21586).abs() < 1e-5);
    }
    let report = validate_visuals(&loaded.table, scene);
    assert!(report.is_ok(), "{:#?}", report.errors);
    let jet = base.parts.iter_mut().find(|p| p.id == "jet").unwrap();
    jet.rotation_deg[0] = 35.;
    assert!(
        generate(&kit_layout(), &base)
            .unwrap_err()
            .to_string()
            .contains("z axis")
    );
}

/// SPEC A.5 and REQ-VIS-006. A free part owns a single set of triangles,
/// in world coordinates, and can be hit without any second proxy.
#[test]
fn standalone_solids_and_switch_bound_mechanisms() {
    let text = format!(
        r##"
{}
{KIT_TABLE}
[[parts]]
id = "stud"
kind = "post"
position = [100.0, 400.0, 2.0]
rotation_deg = [0.0, 0.0, 45.0]
overrides = {{ shape = "rectangle", diameter = 10.0, height = 20.0, color = "#123456" }}

[[parts]]
id = "spacer"
kind = "star_post"
position = [250.0, 400.0, 0.0]
overrides = {{ diameter = 24.0, star_points = 6 }}

[[parts]]
id = "loop"
kind = "rubber_ring"
position = [340.0, 400.0, 10.0]
rotation_deg = [90.0, 0.0, 0.0]
overrides = {{ inner_diameter = 12.0, section = 4.0 }}

[[parts]]
id = "ring_trigger"
kind = "pop_bumper"
position = [260.0, 820.0, 0.0]
bind = "switches:bumper_1_ring"
overrides = {{ trim_material = "brushed_steel", height = 41.0 }}
"##,
        std::fs::read_to_string(apex_dir().join("table.toml")).unwrap()
    );
    let mut base = TableManifest::from_toml_str(&text).unwrap();
    base.balls.profiles = vec!["standard_steel".into()];
    base.balls.restrict.clear();
    let generated = generate(&kit_layout(), &base).unwrap();
    let loaded = load_generated(&generated, "standalone_solids");
    let scene = &loaded.scene;
    for (name, physical, size) in [
        ("stud", pin_core::Material::Steel, [14.142, 14.142, 20.]),
        ("spacer", pin_core::Material::Plastic, [20.785, 24., 25.]),
        ("loop", pin_core::Material::Rubber, [20., 4., 20.]),
    ] {
        let m = mesh(scene, &format!("part:{name}"));
        assert!(m.extras.collider);
        assert_eq!(m.extras.material, Some(physical));
        let (lo, hi) = node_bounds(m);
        assert!(
            ((hi - lo) * 1000. - DVec3::from_array(size))
                .to_array()
                .into_iter()
                .all(|v| v.abs() < 0.06),
            "{name}: {lo:?}..{hi:?}"
        );
        assert_eq!(m.positions.len(), m.normals.len());
    }
    let cap = mesh(scene, "visual:mech:bumper_1#cap");
    assert_eq!(scene.materials[cap.material.unwrap()].name, "brushed_steel");
    assert_eq!(loaded.table.manifest.mechs[0].height, Some(41.));
    let report = validate_visuals(&loaded.table, scene);
    assert!(report.is_ok(), "{:#?}", report.errors);
}

/// REQ-VIS-006. Turn surfaces into finite solids without moving the
/// playfield-relative centreline or rolling face. Back faces are contacts.
#[test]
fn wall_and_deck_thickness_use_the_collision_mesh() {
    let mut base = kit_base();
    let style = |id: &str, t: f32| {
        toml::from_str(&format!("id='{id}'\nkind='{id}'\nthickness={t}")).unwrap()
    };
    base.part_styles.push(style("wall", 6.0));
    base.part_styles.push(style("deck", 4.0));
    let mut layout = kit_layout();
    layout.decks.push(pin_core::schema::layout::Deck {
        layer: 1,
        z: 90.,
        slope_y: 0.,
        window: false,
        material: pin_core::Material::Acrylic,
        outline: vec![[400., 200.], [400., 400.], [500., 400.], [500., 200.]],
    });
    layout.walls.push(pin_core::schema::layout::Wall {
        points: vec![[30., 30.], [100., 30.], [100., 100.], [30., 100.]],
        closed: true,
        material: pin_core::Material::Wood,
    });
    let g = generate(&layout, &base).unwrap();
    let loaded = load_generated(&g, "thick");
    let scene = &loaded.scene;
    for (id, span) in [
        ("walls[0]", [6., 400., 28.]),
        ("walls[2]", [76., 76., 28.]),
        ("decks[0]", [100., 200., 4.]),
    ] {
        let c = mesh(scene, id);
        assert!(c.extras.collider);
        let (lo, hi) = node_bounds(c);
        assert!(
            ((hi - lo) * 1000. - DVec3::from_array(span))
                .to_array()
                .iter()
                .all(|v| v.abs() < 0.001),
            "{id}: {lo:?}..{hi:?}"
        );
        if id.starts_with("walls") {
            let v = mesh(scene, &format!("visual:{id}"));
            assert_eq!(c.positions, v.positions);
            assert_eq!(c.indices, v.indices);
        } else {
            assert!((hi.z - 0.090).abs() < 1e-6);
            assert!(c.normals.contains(&[0., 0., -1.]));
        }
    }
    let report = validate_visuals(&loaded.table, scene);
    assert!(report.is_ok(), "{:#?}", report.errors);
    // At 57 mm above a 28 mm wall only the former zero-thickness deck would clear this wall.
    layout.decks[0].z = 57.;
    let thin_gap = load_generated(&generate(&layout, &base).unwrap(), "no_headroom");
    assert!(
        validate_visuals(&thin_gap.table, &thin_gap.scene)
            .errors
            .iter()
            .any(|e| e.rule == VisualRule::DrawnPassThrough)
    );
    layout.walls[2].points[1] = [31., 30.];
    layout.walls[2].points[2] = [31., 100.];
    assert!(
        generate(&layout, &base)
            .unwrap_err()
            .to_string()
            .contains("thickness")
    );
}
