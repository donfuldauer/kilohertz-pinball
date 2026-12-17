//! SPEC §2.5, §4.3 and REQ-VIS-006. Compare the same authored Sky Deck
//! triangles under four physical constraints. Only collisions trip falcon_hit.
#![cfg(feature = "native-backends")]
mod generation_support;
mod sim_support;

use glam::Vec3;
use pin_core::{
    TableManifest,
    input::{CabinetInput, InputEvent},
};
use pin_sim::{
    SimConfig, Simulation,
    alloc_guard::{CountingAlloc, count_allocs_split, is_installed},
    replay::{Recorder, replay},
};
use sim_support::{on_sim_thread, scratch_dir};
use std::{fs, path::Path};

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

const FIXED: &str = r#"mount = { kind = "surface" }"#;
const GUIDED: &str = r#"mount = { kind = "spring", axis = [0.0, 1.0, 0.0], mass_kg = 0.28, stiffness_n_m = 360.0, damping_ns_m = 10.0, travel_mm = 8.0 }"#;
const ROTATING: &str = r#"mount = { kind = "suspension", pivot_mm = [368.0, 684.0, 15.0], mass_kg = 0.28, angular = [{axis = [0.0, 0.0, 1.0], inertia_kg_m2 = 0.0002, stiffness_nm_rad = 0.6, damping_nms_rad = 0.012, travel_deg = 12.0}] }"#;
const PIVOT: Vec3 = Vec3::new(0.368, 0.684, 0.015);

/// None retains the actual shipped suspension, with both guides and yaw.
fn build(dir: &Path, mount: Option<&str>, aimed_feed: bool, wasm: bool) -> usize {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/sky_deck");
    let stage = dir.join("source");
    generation_support::copy_bundle(&src, &stage);
    let read = |name: &str| fs::read_to_string(stage.join(name)).unwrap();
    if let Some(mount) = mount {
        let models = read("models.toml");
        let old = models
            .lines()
            .find(|line| line.starts_with("mount = "))
            .unwrap();
        fs::write(stage.join("models.toml"), models.replacen(old, mount, 1)).unwrap();
    }
    let mut base = TableManifest::from_toml_str(&read("table.toml")).unwrap();
    if aimed_feed {
        // Replay records inputs only, so use a test dispenser to aim at the tail.
        let feed = base.dispensers.iter_mut().find(|d| d.id == "feed").unwrap();
        feed.exit_position = [350., 635., 16.];
        feed.exit_velocity = [0., 2., 0.];
    }
    if wasm {
        base.meta.script_entry = "rules.wasm".into();
    }
    let layout = pin_tablegen::layout::parse_layout(&read("layout.toml")).unwrap();
    let bundle = pin_tablegen::layout::generate_from_dir(&layout, &base, &stage, true).unwrap();
    let out = dir.join("bundle");
    fs::create_dir_all(out.join("display")).unwrap();
    pin_tablegen::write_bundle(&bundle, &out).unwrap();
    let meta = pin_assetgen::TableMeta {
        title: base.meta.name.clone(),
        palette: vec![
            [9, 21, 50],
            [32, 57, 115],
            [88, 231, 255],
            [174, 140, 255],
            [255, 204, 102],
        ],
        seed: 0,
    };
    pin_assetgen::generate_kit_for_layout(&meta, &layout, &base, &out).unwrap();
    for file in [
        "layout.toml",
        "cabinet.toml",
        "glass.toml",
        "rules.lua",
        "rules.wasm",
        "backglass.toml",
    ]
    .into_iter()
    .chain(base.scenes.iter().map(|s| s.file.as_str()))
    {
        fs::copy(stage.join(file), out.join(file)).unwrap();
    }
    base.mechs.len()
}

fn advance(sim: &mut Simulation, ticks: u64) {
    let ((), allocations, _) = count_allocs_split(|| sim.advance(ticks));
    assert_eq!(allocations, 0, "simulation allocations at {}", sim.tick());
    assert!(!sim.script_faulted(), "{:?}", sim.script_error());
}

/// Independently reconstruct where the published rotation moves the
/// installed pivot. Rotating about the table origin would fail this.
fn check_pose(sim: &Simulation, slot: usize, mount: Option<&str>) -> (f32, f32) {
    let set = sim.spring_set();
    let meshes = sim.snapshot().dynamic_meshes();
    if mount == Some(FIXED) {
        assert!(set.is_empty());
        assert_eq!(meshes.len(), slot);
        return (0., 0.);
    }
    assert_eq!(set.len(), 1);
    assert_eq!(meshes.len(), slot + 1);
    let (translation, rotation) = set.pose(0);
    assert_eq!(meshes[slot].position_m, translation.to_array());
    assert_eq!(meshes[slot].orientation, rotation.to_array());
    let state = |i| set.axis_state(0, i).unwrap().0;
    let (x, y, yaw) = match mount {
        Some(GUIDED) => (0., state(0), 0.),
        Some(ROTATING) => (0., 0., state(0)),
        None => (state(1), state(0), state(2)),
        _ => unreachable!(),
    };
    assert!(x.abs() <= 0.006001 && y.abs() <= 0.008001 && yaw.abs() <= 12.001_f32.to_radians());
    assert!((rotation * PIVOT + translation - PIVOT - Vec3::new(x, y, 0.)).length() < 1e-6);
    let expected = Vec3::new(libm::cosf(yaw), libm::sinf(yaw), 0.);
    assert!((rotation * Vec3::X - expected).length() < 1e-6);
    (y, yaw)
}

fn play(mount: Option<&str>, wasm: bool) -> f32 {
    let dir = scratch_dir("falcon");
    let slot = build(&dir, mount, false, wasm);
    let mut sim = Simulation::load(&dir.join("bundle"), SimConfig::default()).unwrap();
    sim.set_switch("start", true).unwrap();
    advance(&mut sim, 5);
    sim.release_switch("start").unwrap();
    advance(&mut sim, 1000);
    assert_eq!(check_pose(&sim, slot, mount), (0., 0.));
    let g = sim.solver().config().gravity;
    assert!((g.y + 9.81 * libm::sinf(6.5_f32.to_radians())).abs() < 1e-5);
    let mut first_speed = 0.;
    for (hits, (x, score)) in [
        // Miss to the left. The mirrored shot at x=425 mm intersects
        // the right orbit guide near its bend at (423, 644) mm.
        (0.311, 0),
        (0.350, 500),
        (0.386, 1000),
        (0.350, 11500),
        (0.386, 12000),
    ]
    .into_iter()
    .enumerate()
    {
        // 1 mm off the vertical face and 2.5 mm above the floor. The
        // first millisecond isolates the contact from rolling friction.
        let ball = sim
            .spawn_ball("standard_steel", [x, 0.6455, 0.016], [0., 2., 0.])
            .unwrap();
        advance(&mut sim, 1);
        let speed = sim.ball(ball).unwrap().velocity_m_s[1];
        if hits == 0 {
            assert!(speed > 1.99);
        } else {
            assert!(speed < 0., "no rebound {mount:?}, {speed}");
            if hits == 1 {
                first_speed = speed;
            }
            // Relative restitution 0.72, mass ratio 80:280. The fixed
            // wall has infinite effective mass. Gravity costs <0.002 m/s.
            if mount == Some(FIXED) {
                assert!((speed + 1.44).abs() < 0.01);
            }
            if mount == Some(GUIDED) {
                assert!((speed - (0.08 - 0.72 * 0.28) * 2. / 0.36).abs() < 0.01);
            }
        }
        let mut peak = 0.;
        let mut turn = 0.;
        for _ in 0..25 {
            advance(&mut sim, 1);
            let (y, yaw) = check_pose(&sim, slot, mount);
            peak = pin_core::fmath::max_f32(peak, y);
            turn = pin_core::fmath::max_f32(turn, yaw * (x - PIVOT.x).signum());
        }
        if hits == 0 {
            assert_eq!(check_pose(&sim, slot, mount), (0., 0.));
        } else {
            if mount.is_none() || mount == Some(GUIDED) {
                assert!(peak > 0.0079, "expected 8 mm stop, got {peak}");
            }
            if mount.is_none() || mount == Some(ROTATING) {
                assert!(turn > 0.04, "expected signed rotation, got {turn}");
            }
        }
        assert!(sim.remove_ball(ball));
        advance(&mut sim, 730);
        let (y, yaw) = check_pose(&sim, slot, mount);
        assert!(y.abs() < 1e-6 && yaw.abs() < 1e-5, "residual {y}, {yaw}");
        assert_eq!(sim.switch_hits("falcon_hit"), Some(hits as u32));
        assert_eq!(sim.score(0), Some(score));
    }
    // The actual served ball still takes the ordinary launch path.
    assert_eq!(sim.balls_in_play(), 1);
    assert_eq!(sim.switch_closed("plunger_tip"), Some(true));
    sim.set_switch("launch", true).unwrap();
    advance(&mut sim, 60);
    sim.release_switch("launch").unwrap();
    advance(&mut sim, 1940);
    assert!(sim.switch_hits("loop_top").unwrap() > 0);
    first_speed
}

#[test]
fn slow_deck_returns_roll_off_both_sides_of_the_nose() {
    on_sim_thread(|| {
        let dir = scratch_dir("falcon_nose");
        let slot = build(&dir, None, false, false);
        let mut sim = Simulation::load(&dir.join("bundle"), Default::default()).unwrap();
        // Seed 1, novice 488, tick 34829. After bouncing under the
        // upper deck the ball rolled back into a 2 mm flat. It then
        // stayed at y = 737.1 mm until the 10 s stuck limit.
        for side in [-1., 1.] {
            for speed in [0.35526156, 0.075, 0.55] {
                let p = [0.368 + side * 0.00071317, 0.73758364, 0.0135];
                let vx = -side * 0.0003235853;
                let h = sim
                    .spawn_ball("standard_steel", p, [vx, -speed, 0.])
                    .unwrap();
                let mut b = sim.ball(h).unwrap();
                b.angular_velocity_rad_s = [speed / 0.0135, vx / 0.0135, -side * 0.4402853];
                assert!(sim.set_ball_state(h, &b));
                let mut compression = 0.0_f32;
                for _ in 0..150 {
                    advance(&mut sim, 10);
                    let (y, _) = check_pose(&sim, slot, None);
                    compression = pin_core::fmath::max_f32(compression, -y);
                    b = sim.ball(h).unwrap();
                    if b.position_m[1] < 0.675 {
                        break;
                    }
                }
                assert!(compression > 0.00001, "missed the sprung target");
                assert!(b.position_m[1] < 0.675 && b.velocity_m_s[1] < 0., "{b:?}");
                assert!(side * (b.position_m[0] - 0.368) > 0.043, "{b:?}");
                assert!(sim.remove_ball(h));
                advance(&mut sim, 730);
            }
        }
    });
}

#[test]
fn four_mounts_transfer_different_momentum_with_identical_awards() {
    on_sim_thread(|| {
        assert!(is_installed());
        let fixed = play(Some(FIXED), false);
        let guided = play(Some(GUIDED), false);
        let rotating = play(Some(ROTATING), false);
        let combined = play(None, false);
        assert!(
            fixed < guided && guided < combined && fixed < rotating && rotating < combined,
            "{fixed}, {guided}, {rotating}, {combined}"
        );
    });
}

#[test]
fn wasm_also_awards_the_bonus_only_on_hit_three() {
    on_sim_thread(|| {
        play(None, true);
    });
}

#[test]
fn recorded_start_replays_during_combined_motion() {
    on_sim_thread(|| {
        let dir = scratch_dir("falcon_replay");
        let slot = build(&dir, None, true, false);
        let path = dir.join("bundle");
        let mut rec = Recorder::new(Simulation::load(&path, SimConfig::default()).unwrap());
        rec.step(&[InputEvent::button(0, CabinetInput::Start, true)]);
        for _ in 0..17 {
            rec.step(&[]);
        }
        let (sim, recording) = rec.finish();
        assert_eq!(sim.score(0), Some(500));
        let (y, yaw) = check_pose(&sim, slot, None);
        assert!(y > 0.001 && yaw < -0.01);
        assert_eq!(sim.state_hash(), replay(&path, &recording).unwrap());
    });
}

#[test]
fn vertical_travel_cannot_cross_the_glass() {
    on_sim_thread(|| {
        let dir = scratch_dir("falcon_glass");
        let vertical = GUIDED
            .replace("axis = [0.0, 1.0, 0.0]", "axis = [0.0, 0.0, 1.0]")
            .replace("travel_mm = 8.0", "travel_mm = 125.0");
        build(&dir, Some(&vertical), false, false);
        let err = Simulation::load(&dir.join("bundle"), SimConfig::default())
            .err()
            .expect("travel through glass accepted")
            .to_string();
        assert!(err.contains("glass.toml height"), "{err}");
    });
}
