//! REQ-TBL-004. The release job sets GENERATION_BUNDLES to the actual output
//! of the four builders. No nested Cargo, table edits or Wasm cross-compilation
//! on a test thread. Both backends play to the physical trough.
#![cfg(feature = "native-backends")]
use pin_core::input::{CabinetAxis, InputEvent};
use pin_core::sim::SimStep;
use pin_sim::{SimConfig, Simulation};
use std::fs;
use std::path::{Path, PathBuf};

const BALL: u16 = 2;
const STATE: u16 = 3;
const AWARD: u16 = 4;
const MULTIPLIER: u16 = 6;
const MODES: u16 = 7;

fn copy_bundle(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for file in fs::read_dir(from).unwrap() {
        let file = file.unwrap();
        let destination = to.join(file.file_name());
        if file.file_type().unwrap().is_dir() {
            copy_bundle(&file.path(), &destination);
        } else {
            fs::copy(file.path(), destination).unwrap();
        }
    }
}

fn press(s: &mut Simulation, id: &str, hold: u64) {
    s.set_switch(id, true).unwrap();
    s.advance(hold);
    s.release_switch(id).unwrap();
    s.advance(5);
    assert_eq!(s.script_fault_count(), 0, "{:?}", s.script_error());
}
fn start(path: &Path) -> Simulation {
    let mut s = Simulation::load(path, SimConfig::default()).unwrap();
    s.advance(5);
    assert_eq!(s.persist(STATE), 0);
    press(&mut s, "start", 5);
    assert_eq!(s.balls_in_play(), 1);
    assert_eq!(s.score(0), Some(0));
    s
}

fn nudge(s: &mut Simulation) {
    for (value, delay) in [(-0.8, 35), (0.0, 1)] {
        let t = s.tick() + 1;
        s.step_1ms(
            t,
            &[InputEvent::axis(t * 1_000_000, CabinetAxis::NudgeX, value)],
            &mut Default::default(),
        );
        s.advance(delay);
    }
}

/// No forced channels, rings, targets or drains. A timed 36 ms nudge
/// sends the unguided pin-board ball through each of the two other lanes.
fn game(path: &Path, id: &str) -> Vec<u64> {
    let mut s = start(path);
    let mut trace = Vec::new();
    for ball in 1..=3 {
        assert_eq!(s.persist(BALL), ball);
        s.advance(1500);
        assert_eq!(s.switch_closed("plunger_tip"), Some(true));
        press(&mut s, "launch", 5);
        s.advance(700);
        let h = s.ball_handles()[0];
        assert!(s.ball(h).unwrap().position_m[1] > 0.8);
        trace.push(s.state_hash());
        if id == "penny_fair" && ball > 1 {
            if ball == 3 {
                s.advance(100);
            }
            nudge(&mut s);
        }
        if id == "solar_relay" {
            // Right bat intercepts the return from the upper bank.
            s.advance(1380);
            press(&mut s, "right_flipper", 100);
        }
        for _ in 0..200 {
            if s.persist(BALL) != ball {
                break;
            }
            s.advance(100);
            trace.push(s.state_hash());
        }
        assert_ne!(s.persist(BALL), ball, "{id} did not drain");
        assert_eq!(s.script_fault_count(), 0, "{:?}", s.script_error());
        if id == "penny_fair" {
            assert_eq!(s.score(0), Some([10, 35, 85][ball as usize - 1]));
        }
    }
    let score = s.score(0).unwrap();
    assert!(score > 0, "{id} recorded no playfield score");
    assert_eq!(s.balls_in_play(), 0);
    assert_eq!(s.persist(STATE), 2);
    assert_eq!(s.persist(0), 1);
    assert_eq!(s.persist(1), score);
    eprintln!(
        "{id} score {score}, tick {}, hash {:016x}",
        s.tick(),
        s.state_hash()
    );
    s.advance(3400);
    assert_eq!(s.persist(STATE), 0);
    press(&mut s, "start", 5);
    assert_eq!(s.persist(BALL), 1);
    assert_eq!(s.balls_in_play(), 1);
    assert_eq!(s.score(0), Some(0));
    trace.push(s.state_hash());
    trace
}

/// An electrical switch test, independent of the launch replay. Isolate
/// awards from incidental contacts by leaving the served ball on the tip.
fn sequence(path: &Path, id: &str) {
    let mut s = start(path);
    if id == "night_post" {
        press(&mut s, "score03", 5);
        assert_eq!(s.score(0), Some(0));
    }
    for i in ["score01", "score02", "score03"] {
        press(&mut s, i, 5);
    }
    let (points, bonus, count) = match id {
        "penny_fair" => (85, 50, 3),
        "bell_garden" => (800, 500, 1),
        "solar_relay" => (8000, 5000, 1),
        "night_post" => (40000, 25000, 1),
        _ => unreachable!(),
    };
    assert_eq!(s.score(0), Some(points));
    assert_eq!(s.persist(AWARD), bonus);
    assert_eq!(s.persist(MODES), count);
    if id == "solar_relay" {
        assert_eq!(s.persist(MULTIPLIER), 2);
        s.advance(350);
        press(&mut s, "score02", 5);
        assert_eq!(s.score(0), Some(10000));
    }
}

#[test]
#[ignore = "runs against generated release kits"]
fn generations_launch_drain_restart_and_award_with_identical_wasm_play() {
    let root = PathBuf::from(
        std::env::var_os("GENERATION_BUNDLES")
            .expect("set GENERATION_BUNDLES to the release bundle directory"),
    );
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            for id in ["penny_fair", "bell_garden", "solar_relay", "night_post"] {
                let lua = root.join(id);
                let shipped = fs::read(lua.join("rules.wasm")).unwrap();
                let shared = include_bytes!("../../../tables/generations/rules.wasm");
                assert!(shipped == shared.as_slice(), "{id}: bundled guest is stale");
                let wasm =
                    std::env::temp_dir().join(format!("generations-{}-{id}", std::process::id()));
                copy_bundle(&lua, &wasm);
                let table = wasm.join("table.toml");
                let text = fs::read_to_string(&table).unwrap();
                let entry = "script_entry = \"rules.lua\"";
                assert_eq!(text.matches(entry).count(), 1);
                fs::write(&table, text.replace(entry, "script_entry = \"rules.wasm\"")).unwrap();
                sequence(&lua, id);
                sequence(&wasm, id);
                assert_eq!(game(&lua, id), game(&wasm, id), "{id}");
                fs::remove_dir_all(wasm).unwrap();
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

/// Both balls start directly above the same point of the lower playfield.
/// They pass each other at different heights, with neither crossover nor a
/// snag at the diagonal of the two triangles supporting the lower ball.
#[test]
fn recessed_window_rolls_against_the_main_pitch_on_its_own_layer() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            use pin_core::schema::table::TableManifest;
            let base = TableManifest::from_toml_str(
                r#"
schema_version = 1
[meta]
id = "incline"
name = "Incline"
author = "Test"
version = "1"
script_entry = "rules.lua"
playfield_mesh = "playfield.glb"
players_max = 1
pitch_deg = 6.5
[balls]
profiles = ["standard_steel"]
[cabinet_switches]
left_flipper = 1
right_flipper = 2
left_upper = 3
right_upper = 4
action = 5
start = 6
launch = 7
tilt = 8
[[layer_transitions]]
id = "intake"
from_layer = 0
to_layer = 1
zone = { min = [145.0, 304.0, 0.0], max = [188.0, 336.0, 35.0] }
"#,
            )
            .unwrap();
            let layout = pin_tablegen::layout::parse_layout(
                r#"
schema_version = 1
[playfield]
width = 514.0
length = 1070.0
wall_height = 90.0
[[decks]]
layer = 1
z = -44.0
window = true
slope_y = -0.17
outline = [[82.0, 270.0], [410.0, 270.0], [410.0, 830.0], [82.0, 830.0]]
material = "wood"
"#,
            )
            .unwrap();
            let generated = pin_tablegen::generate(&layout, &base).unwrap();
            let dir = std::env::temp_dir().join(format!("incline-{}", std::process::id()));
            fs::create_dir_all(&dir).unwrap();
            pin_tablegen::write_bundle(&generated, &dir).unwrap();
            fs::write(dir.join("layout.toml"), layout.to_toml_string().unwrap()).unwrap();
            fs::write(
                dir.join("backglass.toml"),
                include_str!("fixtures/replay_table/backglass.toml"),
            )
            .unwrap();
            fs::write(dir.join("rules.lua"), "function on_tick() end").unwrap();
            let mut s = Simulation::load(&dir, SimConfig::default()).unwrap();
            let upper = s
                .spawn_ball("standard_steel", [0.246, 0.5, 0.0135], [0.; 3])
                .unwrap();
            let lower = s
                .spawn_ball_on_layer("standard_steel", 1, [0.246, 0.5, -0.0694], [0.; 3])
                .unwrap();
            for _ in 0..8 {
                s.advance(100);
                let u = s.ball(upper).unwrap();
                let l = s.ball(lower).unwrap();
                let [_, y, z] = l.position_m;
                assert_eq!((u.layer, l.layer), (0, 1));
                assert!(u.velocity_m_s[1] < 0.0 && l.velocity_m_s[1] > 0.0);
                assert!((u.position_m[2] - 0.0135).abs() < 1e-4);
                let normal_distance = (z + 0.044 + 0.17 * (y - 0.270)) * 0.98585585;
                assert!((normal_distance - 0.0135).abs() < 1e-4, "{l:?}");
            }
            assert!(s.ball(lower).unwrap().position_m[1] > 0.58);
            assert!(s.ball(upper).unwrap().position_m[1] < 0.35);
            // A rising ball strikes the bottom of the glazing, while
            // another can physically fall through its transfer opening.
            let mut s = Simulation::load(&dir, SimConfig::default()).unwrap();
            let rise = s
                .spawn_ball_on_layer("standard_steel", 1, [0.310, 0.610, -0.070], [0., 0., 2.])
                .unwrap();
            let drop = s
                .spawn_ball("standard_steel", [0.167, 0.344, 0.0135], [0., -0.16, 0.])
                .unwrap();
            for _ in 0..180 {
                s.advance(1);
                let b = s.ball(rise).unwrap();
                assert!(b.position_m[2] < -0.015, "window overflight {b:?}");
            }
            let b = s.ball(drop).unwrap();
            assert_eq!(b.layer, 1);
            assert!(b.position_m[2] < -0.025, "opening obstructed {b:?}");
            for mount in ["height = 20.0", "pitch_deg = 11.0"] {
                fs::write(
                    dir.join("cabinet.toml"),
                    format!(
                        "schema_version = 1\npreset = \"classic_standard\"\n[mount]\n{mount}\n"
                    ),
                )
                .unwrap();
                let err = Simulation::load(&dir, SimConfig::default()).err().unwrap();
                assert!(err.to_string().contains("window"), "{err}");
            }
            fs::remove_dir_all(dir).unwrap();
        })
        .unwrap()
        .join()
        .unwrap();
}
