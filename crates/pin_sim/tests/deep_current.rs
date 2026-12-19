//! REQ-TBL-005. Cabinet input only. Keep the same handle through the
//! entrance, opposing slope, lower bat shot and coil-powered lift.
#![cfg(feature = "native-backends")]
mod generation_support;
use pin_core::{
    TableManifest,
    input::{CabinetInput, InputEvent},
    sim::{SimStep, TICK_NS},
    snapshot::{BallState, FrameStateSnapshot},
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

/// A fresh bundle in a temporary folder: the prebuilt one when
/// `GENERATION_BUNDLES` names it (checked against the committed rules),
/// else built from the sources.
fn bundle(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("deep-current-{tag}-{}", std::process::id()));
    if let Some(root) = std::env::var_os("GENERATION_BUNDLES") {
        let source = Path::new(&root).join("deep_current");
        for (file, expected) in [
            (
                "rules.wasm",
                include_bytes!("../../../tables/generations/deep_current/rules.wasm").as_slice(),
            ),
            (
                "rules.lua",
                include_bytes!("../../../tables/generations/deep_current/rules.lua").as_slice(),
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
    dir
}

/// Include one sample before capture to catch a snap *onto* the seat, plus
/// the first landing after leaving the guide. All samples are solver state.
fn check_lift(samples: &[(u64, BallState, bool)]) {
    let tick = |i: usize| samples[i].0;
    let ball = |i: usize| samples[i].1;
    let pos = |i| glam::Vec3::from_array(ball(i).position_m);
    let launch = (2..samples.len()).find(|&i| !samples[i].2).unwrap();
    let outlet = (launch..samples.len())
        .find(|&i| ball(i).layer == 0)
        .unwrap();
    let seat = glam::Vec3::new(0.246, 0.790, -0.1189);
    assert!(!samples[0].2 && samples[1].2);
    assert!(samples[launch..].iter().all(|s| !s.2), "recapture");
    assert!(
        pos(1).distance(seat) > 0.015,
        "capture must preserve approach"
    );
    eprintln!(
        "seat {}",
        tick((1..launch).find(|&i| pos(i).distance(seat) < 1e-6).unwrap())
    );
    assert!(tick(launch) - tick(1) >= 399);
    assert!(pos(launch - 1).distance(seat) < 1e-6);
    assert_eq!(ball(launch - 1).velocity_m_s, [0.; 3]);
    let mut peak = 0.0f32;
    for i in 1..samples.len() {
        assert_eq!(tick(i), tick(i - 1) + 1);
        let step = pos(i).distance(pos(i - 1));
        if step > peak {
            peak = step;
        }
        // Even 1.2 m/s +4% at the lip requires <2.1 m/s at the seat.
        let bound = if i < launch { 0.0015 } else { 0.0021 };
        assert!(step < bound, "jump at {}: {step} m", tick(i));
        if i < launch {
            assert!(pos(i).distance(seat) <= pos(i - 1).distance(seat) + 1e-6);
        }
    }
    let [vx, vy, vz] = ball(outlet).velocity_m_s;
    assert!((pos(outlet).z - 0.0176).abs() < 1e-6);
    assert!((vz - 1.2).abs() < 1.2 * 0.04);
    assert!(((vx * vx + vy * vy).sqrt() - vz).abs() < 1e-5);
    let angle = libm::atan2f(vy, vx).to_degrees();
    assert!(
        (angle + 117.).abs() <= 4.001,
        "authored 243° kick and scatter"
    );
    // Independent flight time and potential + kinetic energy across the
    // 136.5 mm lift. The horizontal kick comes from the lip deflector.
    let g = 9.81 * libm::cosf(6.5_f32.to_radians());
    let rise = 0.1365;
    let launch_speed = (vz * vz + 2. * g * rise).sqrt();
    let time_ms = 1000. * (launch_speed - vz) / g;
    let flight = tick(outlet) - tick(launch) + 1;
    assert!((flight as f32 - time_ms).abs() < 1.);
    for i in launch..outlet {
        let [x, y, z] = ball(i).position_m;
        let w = ball(i).velocity_m_s[2];
        assert!(z > pos(i - 1).z && w > vz && ball(i).layer == 1);
        assert!(libm::hypotf(x - seat.x, y - seat.y) <= 0.00301);
        assert!((w * w + 2. * g * (z - seat.z) - launch_speed * launch_speed).abs() < 1e-4);
    }
    let rebound = (outlet + 1..samples.len())
        .find(|&i| ball(i - 1).velocity_m_s[2] < -0.5 && ball(i).velocity_m_s[2] > 0.)
        .unwrap();
    assert!(pos(rebound).z >= 0.01349 && pos(rebound).z < 0.0145);
    eprintln!(
        "cup {} pulse {} lip {} ({flight} ms vs {time_ms:.3} ms) {vx:.4} {vy:.4} {vz:.4} m/s, rebound {}, peak step {:.4} mm",
        tick(1),
        tick(launch),
        tick(outlet),
        tick(rebound),
        peak * 1000.
    );
}

const LOWER_SHOT: u64 = 3940;

fn play(dir: &Path, action: bool, flip_below: bool) -> Vec<u64> {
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
    let mut reached = [false; 6];
    let mut landed = false;
    let mut cup = None;
    let mut samples = Vec::new();
    let mut previous = None;
    let mut exit = None;
    for t in 1..=20000 {
        let event = [
            (1, Start),
            (500, Launch),
            (650, Action),
            (2508, RightFlipper),
            (LOWER_SHOT, RightFlipper),
        ]
        .into_iter()
        .find_map(|(tick, key)| {
            ((key != Action || action)
                && (tick != LOWER_SHOT || flip_below)
                && (t == tick || t == tick + 65))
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
            eprintln!("drain {t}");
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
        let closed = sim.switch_closed("cup") == Some(true);
        if closed && samples.is_empty() {
            samples.push(previous.unwrap());
        }
        previous = Some((t, b, closed));
        if !samples.is_empty() && exit.is_none_or(|e| t <= e + 300) {
            samples.push((t, b, closed));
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
            if t == LOWER_SHOT {
                assert!((0.25..0.31).contains(&x) && y > 0.65);
                assert_eq!(sim.score(0), Some(2500));
                reached[1] = true;
            }
            if (LOWER_SHOT + 1..LOWER_SHOT + 100).contains(&t) && b.velocity_m_s[1] < -2.0 {
                reached[2] = true;
            }
            if t == LOWER_SHOT + 100 {
                // Omit only the second press. The upper shot and the first
                // coral bell must not produce a second award on their own.
                if !flip_below {
                    assert!(landed && reached[1] && !reached[2]);
                    assert_eq!(sim.score(0), Some(2500));
                    return trace;
                }
                assert_eq!(sim.score(0), Some(5000));
            }
            if sim.score(0) == Some(42500) {
                reached[5] = true;
            }
            if closed {
                cup.get_or_insert(t);
                reached[3] = true;
            }
        } else if reached[0] && !reached[4] {
            assert!(t - cup.expect("cup precedes ascent") >= 399);
            assert!(z > 0.013 && b.velocity_m_s[2] > 0.);
            assert_eq!((frame.lamps[46], frame.lamps[48]), (1., 0.));
            assert_eq!(sim.score(0), Some(45000));
            exit = Some(t);
            reached[4] = true;
        }
    }
    assert!(
        action && landed && reached.iter().all(|&b| b),
        "{reached:?}"
    );
    check_lift(&samples);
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
            let dir = bundle("replay");
            upper_guides(&dir);
            play(&dir, false, false);
            play(&dir, true, false);
            let lua = play(&dir, true, true);
            let manifest = dir.join("table.toml");
            let text = fs::read_to_string(&manifest).unwrap();
            let wasm = text.replace(
                "script_entry = \"rules.lua\"",
                "script_entry = \"rules.wasm\"",
            );
            assert_ne!(text, wasm);
            fs::write(manifest, wasm).unwrap();
            assert_eq!(lua, play(&dir, true, true));
            fs::remove_dir_all(dir).unwrap();
        })
        .unwrap()
        .join()
        .unwrap();
}

const BALL_RADIUS_MM: f64 = 13.5;

fn segment_distance(p: [f64; 2], a: [f64; 2], b: [f64; 2]) -> f64 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0. {
        (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0., 1.)
    } else {
        0.
    };
    libm::hypot(p[0] - a[0] - t * dx, p[1] - a[1] - t * dy)
}

/// Where a ball at `x_mm` rests against the up-table side of the bell (the
/// layout's `walls[9]`), table frame, m: the lowest centre above the wall
/// that clears it by a ball radius plus 0.01 mm.
fn on_the_bell_back(dir: &Path, x_mm: f64) -> [f32; 3] {
    let layout =
        pin_tablegen::layout::parse_layout(&fs::read_to_string(dir.join("layout.toml")).unwrap())
            .unwrap();
    let pts: Vec<[f64; 2]> = layout.walls[9]
        .points
        .iter()
        .map(|p| [f64::from(p[0]), f64::from(p[1])])
        .collect();
    let top = pts
        .iter()
        .map(|p| p[1])
        .fold(f64::NEG_INFINITY, pin_core::fmath::max_f64);
    let mut y = 280.;
    while y < top
        || pts
            .windows(2)
            .any(|w| segment_distance([x_mm, y], w[0], w[1]) < BALL_RADIUS_MM + 0.01)
    {
        y += 0.01;
    }
    [(x_mm * 1e-3) as f32, (y * 1e-3) as f32, 0.0135]
}

/// Runs until the ball at `handle` is gone or more than a ball diameter from
/// `start`, up to `ticks`; `Some(tick)` when it got free.
fn freed(
    sim: &mut Simulation,
    handle: pin_sim::BallHandle,
    start: [f32; 3],
    ticks: u64,
    mut input: impl FnMut(u64) -> Option<InputEvent>,
) -> Option<u64> {
    let mut frame = FrameStateSnapshot::default();
    for t in 1..=ticks {
        let event = input(t);
        sim.step_1ms(t, event.as_slice(), &mut frame);
        assert!(!sim.script_faulted(), "tick {t}: {:?}", sim.script_error());
        let Some(b) = sim.ball(handle) else {
            return Some(t);
        };
        let p = glam::Vec3::from_array(b.position_m);
        if p.distance(glam::Vec3::from_array(start)) > 0.027 {
            return Some(t);
        }
    }
    None
}

/// The up-table side of the bell sheds a ball that comes to rest on it, at
/// either end and in the middle (a face square to the slope would hold it
/// in exact balance).
#[test]
fn a_ball_at_rest_on_the_back_of_the_bell_rolls_off() {
    let dir = bundle("bell");
    let mut stuck = Vec::new();
    for x in [216., 246., 276.] {
        let mut sim = Simulation::load(&dir, SimConfig::default()).unwrap();
        let start = on_the_bell_back(&dir, x);
        let ball = sim.spawn_ball("standard_steel", start, [0.; 3]).unwrap();
        let t = freed(&mut sim, ball, start, 3000, |_| None);
        eprintln!("bell back x {x} mm, rest {start:?}: freed at {t:?}");
        if t.is_none() {
            stuck.push(start);
        }
    }
    assert!(
        stuck.is_empty(),
        "balls at rest stay on the bell: {stuck:?}"
    );
    fs::remove_dir_all(dir).unwrap();
}

/// The rules search for a ball no switch can see. A ball resting on top of
/// the tower, in a started game with no other input, is freed within 12 s.
#[test]
fn ball_search_frees_a_ball_resting_on_the_tower() {
    let dir = bundle("tower");
    let mut stuck = Vec::new();
    for x in [0.330, 0.346, 0.362] {
        let mut sim = Simulation::load(&dir, SimConfig::default()).unwrap();
        let start = [x, 0.946, 0.0135];
        let ball = sim.spawn_ball("standard_steel", start, [0.; 3]).unwrap();
        let t = freed(&mut sim, ball, start, 12_000, |t| {
            (t == 1 || t == 66)
                .then(|| InputEvent::button((t - 1) * TICK_NS, CabinetInput::Start, t == 1))
        });
        eprintln!("tower top x {x} m: freed at {t:?}");
        if t.is_none() {
            stuck.push(start);
        }
    }
    assert!(
        stuck.is_empty(),
        "balls at rest stay on the tower: {stuck:?}"
    );
    fs::remove_dir_all(dir).unwrap();
}

/// A soak finding names the motor a ball rests against, not the nearest
/// layout post.
#[test]
fn findings_name_the_tower_and_the_disc() {
    let dir = bundle("names");
    let info = pin_sim::autoplay::TableInfo::load(&dir).unwrap();
    for x in [0.330, 0.346, 0.362] {
        let subject = info.subject_at(glam::Vec3::new(x, 0.946, 0.0135));
        assert!(subject.starts_with("tower @"), "{subject}");
    }
    let subject = info.subject_at(glam::Vec3::new(0.170, 0.905, 0.0135));
    assert!(subject.starts_with("current @"), "{subject}");
    fs::remove_dir_all(dir).unwrap();
}

/// The apron rails below the bats stay clear of each bat through its whole
/// stroke in plan, and start close enough to the pivot that no ball fits
/// between a rail and the bat's heel.
#[test]
fn apron_rails_clear_the_bats_and_close_the_heel() {
    use pin_core::schema::table::FlipperShapeDef;
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/generations/deep_current");
    let table =
        TableManifest::from_toml_str(&fs::read_to_string(src.join("table.toml")).unwrap()).unwrap();
    let layout =
        pin_tablegen::layout::parse_layout(&fs::read_to_string(src.join("layout.toml")).unwrap())
            .unwrap();
    for (wall, bat) in [(6, 0), (7, 1)] {
        let f = &table.flippers[bat];
        let FlipperShapeDef::StraightCapsule {
            length,
            base_radius,
            tip_radius,
        } = f.shape
        else {
            panic!("bat {bat} is not a straight capsule");
        };
        let pts = &layout.walls[wall].points;
        let [a, b] = [pts[0], pts[1]].map(|p| [f64::from(p[0]), f64::from(p[1])]);
        let pivot = [f64::from(f.base_position[0]), f64::from(f.base_position[1])];
        let mut gap = f64::INFINITY;
        for i in 0..=100 {
            let angle =
                f64::from(f.rest_angle_deg) + f64::from(f.sweep_angle_deg) * f64::from(i) / 100.;
            let (s, c) = libm::sincos(angle.to_radians());
            for j in 0..=200 {
                let t = f64::from(j) / 200.;
                let along = f64::from(length) * t;
                let r = f64::from(base_radius) + f64::from(tip_radius - base_radius) * t;
                let p = [pivot[0] + c * along, pivot[1] + s * along];
                gap = pin_core::fmath::min_f64(gap, segment_distance(p, a, b) - r);
            }
        }
        assert!(gap > 0.5, "walls[{wall}] is {gap} mm from bat {bat}");
        let heel = libm::hypot(a[0] - pivot[0], a[1] - pivot[1]) - f64::from(base_radius);
        assert!(
            heel < 2. * BALL_RADIUS_MM,
            "walls[{wall}] leaves {heel} mm at the heel of bat {bat}"
        );
    }
}
