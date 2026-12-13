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
