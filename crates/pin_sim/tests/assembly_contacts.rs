//! Drive a pair of imported solids with a real ball.
//! The 0.5 mm receiving plate is thinner than one tick of striker travel.
#![cfg(feature = "native-backends")]
mod sim_support;

use glam::Vec3;
use pin_core::TableManifest;
use pin_sim::{
    SimConfig, Simulation,
    alloc_guard::{CountingAlloc, count_allocs_split, is_installed},
    replay::{Recorder, replay},
};
use sim_support::{ScratchDir, fixture_table_toml, fixture_variant, on_sim_thread, scratch_dir};
use std::fs;

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

// Flat strike face with a single point projecting towards the receiver.
// All geometry is in mm. The point is 10 mm right and 5 mm above the
// pivot, so the impulse has moments about X and Z, never directly about Y.
const STRIKER: &str = "v -8 0 -8
v 8 0 -8
v 8 0 8
v -8 0 8
v 0 8 0
f 1 2 3
f 1 3 4
f 1 5 2
f 2 5 3
f 3 5 4
f 4 5 1
";

const PLATE: &str = "v -20 0 -15
v 20 0 -15
v 20 0 15
v -20 0 15
v -20 0.5 -15
v 20 0.5 -15
v 20 0.5 15
v -20 0.5 15
f 1 2 3
f 1 3 4
f 5 8 7
f 5 7 6
f 1 5 6
f 1 6 2
f 2 6 7
f 2 7 3
f 3 7 8
f 3 8 4
f 4 8 5
f 4 5 1
";

const MODELS: &str = r#"
schema_version = 1
[[models]]
id = "driver"
file = "driver.obj"
position_mm = [400.0, 600.0, 35.0]
scale_mm = 1.0
material = "steel"
look = "chrome"
restitution = 0.8
hit_switch = "driver_hit"
mount = { kind = "spring", axis = [0.0, 1.0, 0.0], mass_kg = 0.12, stiffness_n_m = 0.1, damping_ns_m = 0.0, travel_mm = 45.0 }

[[models]]
id = "receiver"
file = "plate.obj"
position_mm = [390.0, 612.5, 30.0]
scale_mm = 1.0
layer = 0
material = "steel"
look = "chrome"
restitution = 0.65
hit_switch = "plate_hit"

[models.mount]
kind = "suspension"
pivot_mm = [390.0, 612.75, 30.0]
mass_kg = 0.15
linear = [{axis = [0.0, 1.0, 0.0], stiffness_n_m = 0.1, damping_ns_m = 0.0, travel_mm = 45.0}]
angular = [
    {axis=[1.0,0.0,0.0], inertia_kg_m2=0.00006, stiffness_nm_rad=0.00001, damping_nms_rad=0.0, travel_deg=45.0},
    {axis=[0.0,1.0,0.0], inertia_kg_m2=0.00010, stiffness_nm_rad=0.00001, damping_nms_rad=0.0, travel_deg=45.0},
    {axis=[0.0,0.0,1.0], inertia_kg_m2=0.00008, stiffness_nm_rad=0.00001, damping_nms_rad=0.0, travel_deg=45.0}
]
"#;

const RULES: &str = r#"
local score = 0
function on_init()
  pinball.set_score(1, score)
  pinball.spawn_ball(pinball.dispenser.trough_exit, pinball.profile.standard_steel)
end
function on_switch(id, closed)
  if not closed then return end
  if id == pinball.sw.driver_hit then score = score + 1 end
  if id == pinball.sw.plate_hit then score = score + 100 end
  pinball.set_score(1, score)
end
"#;

fn build(layer: u8) -> ScratchDir {
    let src = scratch_dir("assembly_src");
    fs::write(src.join("driver.obj"), STRIKER).unwrap();
    fs::write(src.join("plate.obj"), PLATE).unwrap();
    fs::write(
        src.join("models.toml"),
        MODELS.replace("layer = 0", &format!("layer = {layer}")),
    )
    .unwrap();
    fs::write(
        src.join("tuning.toml"),
        "schema_version = 1
[[material_pairs]]
materials = ['steel', 'steel']
friction = 0.0
restitution = 0.3
",
    )
    .unwrap();
    let dir = fixture_variant("assembly", &[("rules.lua", Some(RULES.as_bytes()))]);
    let layout =
        pin_tablegen::layout::parse_layout(&fs::read_to_string(dir.join("layout.toml")).unwrap())
            .unwrap();
    let mut text = fixture_table_toml();
    for (id, n, mask) in [("driver_hit", 16, 0), ("plate_hit", 17, layer)] {
        text.push_str(&format!(
            "\n[[switches]]\nid='{id}'\nnumber={n}\nkind='target'\nlayer={mask}\n"
        ));
    }
    let mut table = TableManifest::from_toml_str(&text).unwrap();
    table.dispensers[0].exit_position = [400., 585.5, 35.];
    table.dispensers[0].exit_velocity = [0., 3., 0.];
    let generated = pin_tablegen::layout::generate_from_dir(&layout, &table, &src, false).unwrap();
    pin_tablegen::write_bundle(&generated, &dir).unwrap();
    dir
}

const TIP: Vec3 = Vec3::new(0.4, 0.608, 0.035);
const FACE: Vec3 = Vec3::new(0.39, 0.6125, 0.03);

fn face_gap(sim: &Simulation) -> f32 {
    let set = sim.spring_set();
    let published = sim.snapshot().dynamic_meshes();
    // The fixture has one ordinary mechanism before the two imports.
    assert_eq!(published.len(), 3);
    for i in 0..2 {
        let (t, r) = set.pose(i);
        assert_eq!(published[i + 1].position_m, t.to_array());
        assert_eq!(published[i + 1].orientation, r.to_array());
    }
    let (ta, ra) = set.pose(0);
    let (tb, rb) = set.pose(1);
    let delta = (ra * TIP + ta) - (rb * FACE + tb);
    // The tip is inside the projected rectangle throughout the shot.
    assert!(delta.dot(rb * Vec3::X).abs() < 0.020 && delta.dot(rb * Vec3::Z).abs() < 0.015);
    -delta.dot(rb * Vec3::Y)
}

fn run(layer: u8) {
    assert!(is_installed());
    let dir = build(layer);
    let mut rec = Recorder::new(Simulation::load(&dir, SimConfig::default()).unwrap());
    let mut approach = 0.;
    let mut momentum = Vec3::ZERO;
    let mut spin = Vec3::ZERO;
    for tick in 1..=12 {
        let ((), allocs, _) = count_allocs_split(|| rec.step(&[]));
        assert_eq!(allocs, 0);
        let sim = rec.sim();
        assert!(!sim.script_faulted(), "{:?}", sim.script_error());
        let set = sim.spring_set();
        let gap = face_gap(sim);
        let a = set.axis_state(0, 0).unwrap().1;
        let b = set.axis_state(1, 0).unwrap().1;
        if tick == 2 {
            // Steel ball (80 g) transfers 1.8 * 80/200 * 3 m/s.
            assert!((a - 2.16).abs() < 0.003);
            assert!(gap > 0. && gap + 0.0005 < a * 0.001);
            assert_eq!(sim.score(0), Some(1));
            approach = a;
        }
        if layer != 0 || tick < 3 {
            assert_eq!(b, 0.);
            assert_eq!(set.angular_velocity(1), Some(Vec3::ZERO));
            if tick >= 3 {
                assert!(gap < -0.0005);
            }
            continue;
        }
        assert!(gap >= -1e-6, "tip tunneled through plate at {tick}: {gap}");
        let l = set.angular_momentum(1).unwrap();
        let w = set.angular_velocity(1).unwrap();
        if tick == 3 {
            // The frictionless point impulse has effective inverse mass
            // 1/mA + 1/mB + rz²/Ix + rx²/Iz. The smaller surface e wins.
            let j = 1.65 * approach
                / (1. / 0.12 + 1. / 0.15 + 0.005 * 0.005 / 0.00006 + 0.01 * 0.01 / 0.00008);
            assert!((b - j / 0.15).abs() < 0.005, "receiver speed {b}");
            assert!(
                (a - (approach - j / 0.12)).abs() < 0.005,
                "striker speed {a}"
            );
            assert!(
                (l - Vec3::new(-0.005, 0., 0.01) * j).length() < 1e-5,
                "angular momentum {l:?}"
            );
            momentum = l;
            spin = w;
        }
        assert!((l - momentum).length() < 1e-6, "external torque at {tick}");
        let energy = set.kinetic_energy(0).unwrap() + set.kinetic_energy(1).unwrap();
        assert!(energy < 0.5 * 0.12 * approach * approach);
        if tick == 12 {
            assert!(gap > 0.008);
            // At impact, Euler's equation predicts dωy/dt =
            // (Iz-Ix) ωz ωx / Iy. The inertia tensor then rotates.
            let slope = 0.2 * spin.z * spin.x;
            let dy = w.y - spin.y;
            assert!(
                slope < -40. && (dy / (0.009 * slope) - 1.).abs() < 0.1,
                "spin {spin:?} -> {w:?}"
            );
        }
    }
    let (sim, recording) = rec.finish();
    let connected = layer == 0;
    assert_eq!(
        sim.switch_hits("driver_hit"),
        Some(if connected { 2 } else { 1 })
    );
    assert_eq!(sim.switch_hits("plate_hit"), Some(u32::from(connected)));
    assert_eq!(sim.score(0), Some(if connected { 102 } else { 1 }));
    assert_eq!(sim.state_hash(), replay(&dir, &recording).unwrap());
}

#[test]
fn thin_receiver_takes_linear_and_angular_impulse_and_precesses() {
    on_sim_thread(|| run(0));
}

#[test]
fn same_trajectory_on_different_layers_never_trips_the_plate() {
    on_sim_thread(|| run(1));
}

/// The sprung part is steel: the reported strike is not flipper rubber.
#[test]
fn strike_on_a_sprung_part_reports_the_part_material() {
    on_sim_thread(|| {
        let dir = build(1);
        let mut sim = Simulation::load(&dir, SimConfig::default()).unwrap();
        let mut materials = Vec::new();
        for _ in 0..4 {
            sim.advance(1);
            materials.extend(sim.strikes().map(|s| s.material));
        }
        assert_eq!(sim.switch_hits("driver_hit"), Some(1));
        assert!(!materials.is_empty());
        assert!(
            materials.iter().all(|&m| m == pin_core::Material::Steel),
            "{materials:?}"
        );
    });
}
