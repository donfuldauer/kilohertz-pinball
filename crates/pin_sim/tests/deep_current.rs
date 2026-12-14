//! REQ-TBL-005. Cabinet input only. Keep the same handle through the
//! entrance, opposing slope, lower bat shot and coil-powered lift.
#![cfg(feature = "native-backends")]
mod generation_support;
use pin_core::{
    TableManifest,
    input::{CabinetInput, InputEvent},
    sim::{SimStep, TICK_NS},
    snapshot::FrameStateSnapshot,
};
use pin_sim::{SimConfig, Simulation};
use std::{fs, path::Path};

fn build(dir: &Path) {
    let kit = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/generations");
    let src = kit.join("deep_current");
    let read = |file: &str| fs::read_to_string(src.join(file)).unwrap();
    let base = TableManifest::from_toml_str(&read("table.toml")).unwrap();
    let layout = pin_tablegen::layout::parse_layout(&read("layout.toml")).unwrap();
    let table = pin_tablegen::generate_with_art(&layout, &base).unwrap();
    fs::create_dir_all(dir).unwrap();
    pin_tablegen::write_bundle(&table, dir).unwrap();
    for file in ["rules.lua", "rules.wasm", "layout.toml", "motors.toml"] {
        fs::copy(src.join(file), dir.join(file)).unwrap();
    }
    for file in ["backglass.toml", "glass.toml", "cabinet.toml"] {
        fs::copy(kit.join("common").join(file), dir.join(file)).unwrap();
    }
    fs::create_dir_all(dir.join("display")).unwrap();
    let meta = pin_assetgen::TableMeta {
        title: base.meta.name.clone(),
        palette: vec![[4, 14, 42], [57, 234, 216], [255, 97, 62]],
        seed: 0,
    };
    pin_assetgen::generate_kit_for_layout_hd(&meta, &layout, &base, dir).unwrap();
    for scene in base.scenes {
        fs::copy(src.join(&scene.file), dir.join(&scene.file)).unwrap();
    }
}

fn play(dir: &Path, action: bool) -> Vec<u64> {
    use CabinetInput::*;
    let mut sim = Simulation::load(
        dir,
        SimConfig {
            seed: 1,
            ..SimConfig::default()
        },
    )
    .unwrap();
    let mut frame = FrameStateSnapshot::default();
    let mut trace = Vec::new();
    let mut first = None;
    let mut reached = [false; 5];
    let mut landed = false;
    let mut cup = None;
    for t in 1..=20000 {
        let event = [
            (1, Start),
            (500, Launch),
            (650, Action),
            (2650, RightFlipper),
            (5400, RightFlipper),
        ]
        .into_iter()
        .find_map(|(tick, key)| {
            ((key != Action || action) && (t == tick || t == tick + 65))
                .then(|| InputEvent::button((t - 1) * TICK_NS, key, t == tick))
        });
        sim.step_1ms(t, event.as_slice(), &mut frame);
        assert!(!sim.script_faulted(), "tick {t}: {:?}", sim.script_error());
        if t % 100 == 0 {
            trace.push(sim.state_hash());
        }
        if t == 2000 {
            assert_eq!(frame.lamps[43], if action { 1. } else { 0. });
            assert_eq!((frame.lamps[46], frame.lamps[48]), (1., 0.));
        }
        if sim.persist(2) == 2 {
            break;
        }
        let Some(&handle) = sim.ball_handles().first() else {
            continue;
        };
        assert_eq!(*first.get_or_insert(handle), handle);
        let b = sim.ball(handle).unwrap();
        let [x, y, z] = b.position_m;
        if !action {
            assert_eq!(b.layer, 0, "closed gate at {t}");
            if t == 3000 {
                return trace;
            }
            continue;
        }
        if b.layer == 1 {
            assert!(
                (0.082..0.410).contains(&x) && (0.270..0.830).contains(&y),
                "{t}: {b:?}"
            );
            if !reached[0] {
                assert!((0.230..0.262).contains(&x) && (0.305..0.336).contains(&y));
                reached[0] = true;
            }
            if t == 3000 {
                assert!(z < -0.04 && b.velocity_m_s[1] > 0.0);
                assert_eq!((frame.lamps[46], frame.lamps[48]), (0., 1.));
                assert_eq!(sim.persist(6), 1);
                landed = true;
            }
            if t == 5400 {
                assert!((0.25..0.31).contains(&x) && y > 0.65);
                assert_eq!(sim.score(0), Some(2500));
                reached[1] = true;
            }
            if (5401..5500).contains(&t) && b.velocity_m_s[1] < -2.0 {
                reached[2] = true;
            }
            if t == 5500 {
                assert_eq!(sim.score(0), Some(5000));
            }
            if sim.switch_closed("cup") == Some(true) {
                cup.get_or_insert(t);
                reached[3] = true;
            }
        } else if reached[0] && !reached[4] {
            assert!(t - cup.expect("cup precedes ascent") >= 399);
            assert!(z > 0.013 && b.velocity_m_s[2] > 0.);
            assert_eq!((frame.lamps[46], frame.lamps[48]), (1., 0.));
            reached[4] = true;
        }
    }
    assert!(
        action && landed && reached.iter().all(|&b| b),
        "{reached:?}"
    );
    assert_eq!(sim.persist(2), 2, "powered return reaches ordinary drain");
    trace
}

/// Isolate the upper guides from the timing of the bats. Monitor the
/// descending ball at mid-table, where the solid shooter wall divides
/// a free replunge from a live return to the flippers.
fn upper_guides(path: &Path) {
    for (position, velocity, min_peak, replunge) in [
        // Shallow left bat return measured during the mixed-input game.
        ([0.14556, 0.53663, 0.0135], [-0.36, 3.18, 0.], 0.85, false),
        // Deliberate high orbit outside the post crosses the head.
        ([0.093, 0.820, 0.0135], [-0.30, 3.20, 0.], 1.02, true),
        // A weak plunge may roll back, without losing the ball.
        ([0.492, 0.500, 0.0135], [0., 0.85, 0.], 0.60, true),
    ] {
        let mut sim = Simulation::load(path, SimConfig::default()).unwrap();
        let ball = sim
            .spawn_ball("standard_steel", position, velocity)
            .unwrap();
        let mut peak = 0.0_f32;
        let mut return_lane = None;
        for _ in 0..3000 {
            sim.advance(1);
            let [x, y, _] = sim.ball(ball).unwrap().position_m;
            peak = pin_core::fmath::max_f32(peak, y);
            if y < 0.49 {
                return_lane = Some(x > 0.47);
                break;
            }
        }
        assert!(peak > min_peak, "short shot from {position:?}: {peak}");
        assert_eq!(return_lane, Some(replunge), "return from {position:?}");
    }
}

#[test]
fn real_launch_gate_descent_lower_shot_and_powered_return() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            let dir = std::env::temp_dir().join(format!("deep-current-{}", std::process::id()));
            if let Some(root) = std::env::var_os("GENERATION_BUNDLES") {
                let source = Path::new(&root).join("deep_current");
                for (file, expected) in [
                    (
                        "rules.wasm",
                        include_bytes!("../../../tables/generations/deep_current/rules.wasm")
                            .as_slice(),
                    ),
                    (
                        "rules.lua",
                        include_bytes!("../../../tables/generations/deep_current/rules.lua")
                            .as_slice(),
                    ),
                ] {
                    assert!(
                        fs::read(source.join(file)).unwrap() == expected,
                        "Deep Current: stale {file}"
                    );
                }
                generation_support::copy_bundle(&source, &dir);
            } else {
                build(&dir);
            }
            upper_guides(&dir);
            play(&dir, false);
            let lua = play(&dir, true);
            let manifest = dir.join("table.toml");
            let text = fs::read_to_string(&manifest).unwrap();
            let wasm = text.replace(
                "script_entry = \"rules.lua\"",
                "script_entry = \"rules.wasm\"",
            );
            assert_ne!(text, wasm);
            fs::write(manifest, wasm).unwrap();
            assert_eq!(lua, play(&dir, true));
            fs::remove_dir_all(dir).unwrap();
        })
        .unwrap()
        .join()
        .unwrap();
}
