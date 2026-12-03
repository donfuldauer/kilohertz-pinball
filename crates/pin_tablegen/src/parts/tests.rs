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

struct Dir(PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn scratch(tag: &str) -> Dir {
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

fn copy_dir(from: &Path, to: &Path) {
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

fn apex_dir() -> PathBuf {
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
struct Loaded {
    dir: Dir,
    vfs: Vfs,
    table: LoadedTable,
    scene: GltfScene,
}

fn load_generated(g: &GeneratedTable, tag: &str) -> Loaded {
    let dir = scratch(tag);
    copy_dir(&apex_dir(), &dir.0);
    load_in(dir, g)
}

/// Writes `g` into `dir` (with a placeholder backbox scene for the
/// backglass) and loads it.
fn load_in(dir: Dir, g: &GeneratedTable) -> Loaded {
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

/// REQ-VIS-001 sim neutrality: for every shipped table the collider nodes
/// (indeed every node of before) and `table.toml` are exactly what `main`
/// generated. Method: the colliders-only generator is pinned to `main`'s
/// `playfield.glb` and `table.toml` digests (length, FNV-1a-64; computed on
/// origin/main 44a5bd5 from `tables/<name>/build.sh`), and the full
/// generator's non-visual nodes and materials equal it node for node.
#[test]
fn req_vis_001_shipped_tables_keep_their_colliders() {
    fn fnv(b: &[u8]) -> u64 {
        b.iter().fold(0xcbf2_9ce4_8422_2325, |h, &x| {
            (h ^ u64::from(x)).wrapping_mul(0x100_0000_01b3)
        })
    }
    let tables = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables");
    type Digest = (usize, u64);
    let shipped: [(&str, Digest, Option<Digest>); 4] = [
        (
            "greybox",
            (142_852, 0x7700_1ef6_3a05_8c5f),
            Some((12_575, 0x7956_79be_2963_a3ff)),
        ),
        (
            "apex_circuit",
            (152_632, 0x1dd8_1167_0db3_5f2c),
            Some((15_461, 0xfa1f_edf4_3935_e22f)),
        ),
        (
            "sky_deck",
            (152_492, 0xae96_06b4_d206_b3f8),
            Some((14_340, 0x4403_fe8a_b1cd_a587)),
        ),
        // The bundle's table.toml also has the backbox's entries.
        ("feature_lab", (42_500, 0x6f34_4d13_bed6_f16d), None),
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
        if let Some(t) = toml {
            let bytes = before.table_toml.as_bytes();
            assert_eq!((bytes.len(), fnv(bytes)), t, "{name}: main's table.toml");
        }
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
        assert!(
            a.scene.meshes[n..]
                .iter()
                .all(|m| m.name.starts_with(VISUAL_PREFIX) && !m.extras.collider),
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
    // Pending kinds (floor, decks, wireform splines, mechs) are skipped.
    assert!(
        !l.scene
            .meshes
            .iter()
            .any(|m| m.name == "visual:floor" || m.name == "visual:return_wireform")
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

/// REQ-VIS-006 pass-through is reported by the API but not enforced by
/// `pin_tablegen validate` yet (DECISIONS.md "#104 — REQ-VIS-006
/// pass-through rule stopped in `pin_tablegen validate`").
#[test]
fn req_vis_006_cli_does_not_enforce_pass_through_yet() {
    let l = crossing("cli_pass", 10.0, None);
    assert!(!validate_bundle(&l.vfs).unwrap().is_ok());
    let dir = l.dir.0.to_string_lossy().into_owned();
    let out = crate::clearance::run_validate_cli(std::slice::from_ref(&dir)).unwrap();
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
