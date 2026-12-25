//! Issue #651 (KP-270): the ball search on whole simulations. Requirement
//! numbers are the issue's.
#![cfg(feature = "native-backends")]
mod generation_support;
mod sim_support;

use pin_core::TableManifest;
use pin_core::snapshot::BallState;
use pin_sim::alloc_guard::{CountingAlloc, count_allocs_split, is_installed};
use pin_sim::autoplay::{Bot, SkillLevel};
use pin_sim::ball_search::{PULSE_INTERVAL_TICKS, REST_TICKS, RETURN_SPACING_TICKS, RETURN_TICKS};
use pin_sim::cli::record_pattern;
use pin_sim::replay::replay;
use pin_sim::{BallHandle, SimConfig, Simulation};
use sim_support::{on_sim_thread, scratch_dir};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

#[global_allocator]
static GLOBAL: CountingAlloc = CountingAlloc;

const BALL_Z: f32 = 0.0135;
/// Sky Deck, the nose of the model: a place one ball rests in.
const NOSE: [f32; 3] = [0.368, 0.737, BALL_Z];

fn autoplay_fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/autoplay")
        .join(name)
}

/// The shipped Sky Deck, built once.
fn sky_deck() -> &'static Path {
    static BUNDLE: OnceLock<sim_support::ScratchDir> = OnceLock::new();
    BUNDLE.get_or_init(|| {
        let dir = scratch_dir("ball_search_sky_deck");
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/sky_deck");
        generation_support::copy_bundle(&src, &dir);
        let read = |n: &str| fs::read_to_string(dir.join(n)).unwrap();
        let base = TableManifest::from_toml_str(&read("table.toml")).unwrap();
        let layout = pin_tablegen::layout::parse_layout(&read("layout.toml")).unwrap();
        let bundle = pin_tablegen::layout::generate_from_dir(&layout, &base, &dir, true).unwrap();
        pin_tablegen::write_bundle(&bundle, &dir).unwrap();
        let meta = pin_assetgen::TableMeta {
            title: base.meta.name.clone(),
            palette: vec![[9, 21, 50]; 5],
            seed: 0,
        };
        pin_assetgen::generate_kit_for_layout(&meta, &layout, &base, &dir).unwrap();
        dir
    })
}

fn load(bundle: &Path) -> Simulation {
    Simulation::load(bundle, SimConfig::default()).unwrap()
}

fn at_rest(p: [f32; 3]) -> BallState {
    BallState {
        position_m: p,
        ..BallState::default()
    }
}

/// Holds ball `h` still at `p` for `ticks` ticks, as a pocket would.
fn hold(sim: &mut Simulation, h: BallHandle, p: [f32; 3], ticks: u64) {
    for _ in 0..ticks {
        let state = BallState {
            profile: sim.ball(h).unwrap().profile,
            ..at_rest(p)
        };
        assert!(sim.set_ball_state(h, &state));
        sim.advance(1);
    }
}

/// `(pulses, freed, returned)`.
fn counts(sim: &Simulation) -> (u32, u32, u32) {
    let c = sim.counters();
    (c.ball_search_pulses, c.balls_freed, c.balls_returned)
}

/// Requirement 1: Sky Deck's slings fire in mech order, 250 ticks apart, each
/// with its own haptic event, but not the bridge coil, which also drives a
/// mech of another kind; then the ball is in the shooter lane with the same
/// handle and profile.
#[test]
fn a_resting_ball_gets_pulses_and_then_the_shooter_lane() {
    on_sim_thread(|| {
        let mut sim = load(sky_deck());
        let h = sim.spawn_ball("uv_globall", NOSE, [0.0; 3]).unwrap();
        let mut fired = Vec::new();
        for _ in 1..RETURN_TICKS {
            hold(&mut sim, h, NOSE, 1);
            fired.extend(sim.haptic_events().iter().map(|e| (e.tick, e.source)));
        }
        let coil = |n: &str| sim.ids().get(pin_assets::IdKind::Coil, n).unwrap();
        let t = REST_TICKS;
        assert_eq!(
            fired,
            [
                (t, coil("sling_left_coil")),
                (t + PULSE_INTERVAL_TICKS, coil("sling_right_coil")),
            ]
        );
        assert_eq!(counts(&sim), (2, 0, 0));
        let profile = sim.ball(h).unwrap().profile;
        hold(&mut sim, h, NOSE, 1);
        assert_eq!(counts(&sim), (2, 1, 1));
        let b = sim.ball(h).expect("the same handle");
        assert_eq!(b.profile, profile);
        assert!((b.position_m[0] - 0.492).abs() < 1.0e-3, "{b:?}");
        assert!((b.position_m[1] - 0.160).abs() < 1.0e-3, "{b:?}");
        // There the player reaches it: the search leaves it alone.
        sim.advance(2 * RETURN_TICKS);
        assert_eq!(counts(&sim), (2, 1, 1));
    });
}

/// Requirement 2: a held flipper, the shooter lane, a VUK and a closed
/// trough zone hold the ball; the same rest with the hold released does not.
#[test]
fn a_held_ball_is_left_alone() {
    on_sim_thread(|| {
        let clean = autoplay_fixture("clean");
        let mut sim = load(&clean);
        // Beside the left bat, clear of it at rest and raised.
        let p = [0.172, 0.144, BALL_Z];
        let h = sim.spawn_ball("standard_steel", p, [0.0; 3]).unwrap();
        sim.set_switch("left_flipper", true).unwrap();
        hold(&mut sim, h, p, RETURN_TICKS + 1_000);
        assert_eq!(counts(&sim), (0, 0, 0), "on a raised flipper");
        sim.set_switch("left_flipper", false).unwrap();
        hold(&mut sim, h, p, REST_TICKS + 10);
        assert_eq!(counts(&sim).0, 1, "the flipper is down");

        // On the plunger, and in the lane beyond the detector's 60 mm.
        for y in [0.08, 0.15] {
            let mut sim = load(sky_deck());
            let p = [0.492, y, BALL_Z];
            let h = sim.spawn_ball("standard_steel", p, [0.0; 3]).unwrap();
            hold(&mut sim, h, p, RETURN_TICKS + 1_000);
            assert_eq!(counts(&sim), (0, 0, 0), "lane y {y}");
        }

        // In the scoop: its switch is closed while it holds the ball.
        let mut sim = load(sky_deck());
        let p = [0.257, 0.692, BALL_Z];
        let h = sim.spawn_ball("standard_steel", p, [0.0; 3]).unwrap();
        for _ in 0..RETURN_TICKS + 1_000 {
            sim.set_switch("vuk_sw", true).unwrap();
            hold(&mut sim, h, p, 1);
        }
        assert_eq!(counts(&sim), (0, 0, 0), "VUK");

        // Just outside the trough zone while its switch is closed.
        let mut sim = load(&clean);
        let p = [0.257 + 0.041, 0.045, BALL_Z];
        let h = sim.spawn_ball("standard_steel", p, [0.0; 3]).unwrap();
        sim.set_switch("trough", true).unwrap();
        hold(&mut sim, h, p, RETURN_TICKS + 1_000);
        assert_eq!(counts(&sim), (0, 0, 0), "trough");
    });
}

/// Requirement 2: the script sees nothing of a return: no trough edge, no
/// drain, and the same balls in play, score and persistent values.
#[test]
fn the_rules_do_not_see_a_return() {
    on_sim_thread(|| {
        let mut sim = load(sky_deck());
        sim.set_switch("start", true).unwrap();
        sim.advance(100);
        sim.set_switch("start", false).unwrap();
        sim.advance(1_000);
        let handles = sim.ball_handles();
        assert_eq!(handles.len(), 1, "a game with its first ball");
        let h = handles[0];
        hold(&mut sim, h, NOSE, RETURN_TICKS - 1);
        let look = |s: &Simulation| {
            let persist: Vec<i64> = (0..64).map(|k| s.persist(k)).collect();
            (
                s.balls_in_play(),
                s.score(0),
                persist,
                s.switch_hits("trough"),
                s.counters().balls_drained,
                s.counters().balls_escaped,
            )
        };
        let before = look(&sim);
        assert_eq!(counts(&sim).2, 0);
        hold(&mut sim, h, NOSE, 1);
        assert_eq!(counts(&sim).2, 1);
        assert_eq!(look(&sim), before);
        sim.advance(2);
        assert_eq!(look(&sim), before);
        assert!(!sim.script_faulted());
    });
}

/// Requirement 1: the second of two resting balls follows 2,000 ticks after
/// the first, and not while the first still lies at the exit.
#[test]
fn two_returns_are_spaced_and_wait_for_a_clear_exit() {
    on_sim_thread(|| {
        let mut sim = load(sky_deck());
        let far = [0.300, 0.500, BALL_Z];
        let a = sim.spawn_ball("standard_steel", NOSE, [0.0; 3]).unwrap();
        let b = sim.spawn_ball("standard_steel", far, [0.0; 3]).unwrap();
        for _ in 0..RETURN_TICKS {
            assert!(sim.set_ball_state(a, &at_rest(NOSE)));
            hold(&mut sim, b, far, 1);
        }
        assert_eq!(counts(&sim).2, 1);
        assert!(sim.ball(a).unwrap().position_m[0] > 0.48);
        // Ball a stays at the exit: ball b waits.
        let exit = [0.492, 0.160, BALL_Z];
        for _ in 0..RETURN_SPACING_TICKS + 500 {
            assert!(sim.set_ball_state(a, &at_rest(exit)));
            hold(&mut sim, b, far, 1);
        }
        assert_eq!(counts(&sim).2, 1);
        // It leaves: ball b follows at once.
        assert!(sim.set_ball_state(a, &at_rest([0.492, 0.080, BALL_Z])));
        hold(&mut sim, b, far, 1);
        assert_eq!(counts(&sim).2, 2);
    });
}

/// Requirement 1: at every place the issue lists the balls return to play
/// without input. Each case moves the balls by up to 1 mm.
#[test]
fn balls_leave_every_recorded_place() {
    const CASES: u32 = 4;
    let places: [(&str, u8, f32, &[[f32; 2]]); 9] = [
        ("model a", 0, 13.5, &[[425.2, 701.0], [404.8, 683.4]]),
        ("model b", 0, 13.5, &[[395.4, 692.9], [422.3, 690.6]]),
        ("model c", 0, 13.5, &[[400.0, 689.0], [425.0, 699.0]]),
        ("nose", 0, 13.5, &[[368.0, 737.0]]),
        ("landing", 1, 78.5, &[[192.0, 943.0], [171.0, 960.0]]),
        ("divider", 0, 13.5, &[[441.0, 713.0], [456.0, 736.0]]),
        ("inlane a", 0, 13.5, &[[65.17, 343.13], [45.85, 361.99]]),
        ("inlane b", 0, 13.5, &[[59.0, 342.0], [46.0, 365.0]]),
        ("sling", 0, 13.5, &[[75.4, 347.3]]),
    ];
    on_sim_thread(move || {
        let bundle = pin_sim::load::BundleSnapshot::capture(sky_deck()).unwrap();
        for (name, layer, z, balls) in places {
            for case in 0..CASES {
                let mut sim = Simulation::load_snapshot(&bundle, SimConfig::default()).unwrap();
                let mut placed = Vec::new();
                for (i, p) in balls.iter().enumerate() {
                    let n = pin_sim::autoplay::soak::splitmix64(u64::from(case) * 8 + i as u64);
                    let d = |k: u32| ((n >> k) & 0xffff) as f32 / 32_768.0 - 1.0;
                    let p = [(p[0] + d(0)) * 1.0e-3, (p[1] + d(16)) * 1.0e-3, z * 1.0e-3];
                    let h = sim
                        .spawn_ball_on_layer("standard_steel", layer, p, [0.0; 3])
                        .unwrap();
                    placed.push((h, p));
                }
                // Two returns, and a repeat for a ball that rests again.
                sim.advance(2 * RETURN_TICKS + RETURN_SPACING_TICKS + REST_TICKS);
                for (h, p) in placed {
                    let Some(b) = sim.ball(h) else { continue };
                    let q = b.position_m;
                    let away = ((q[0] - p[0]).powi(2) + (q[1] - p[1]).powi(2)).sqrt();
                    let in_lane = (q[0] - 0.492).abs() < 0.0135 && q[1] < 0.175;
                    assert!(away > 0.027 && in_lane, "{name} case {case}: {b:?}");
                }
            }
        }
    });
}

/// Requirement 3: pulses and a return allocate nothing in engine code.
#[test]
fn a_full_search_allocates_nothing() {
    assert!(is_installed());
    on_sim_thread(|| {
        let mut sim = load(sky_deck());
        let h = sim.spawn_ball("standard_steel", NOSE, [0.0; 3]).unwrap();
        for _ in 0..RETURN_TICKS + 500 {
            if counts(&sim).2 == 0 {
                assert!(sim.set_ball_state(h, &at_rest(NOSE)));
            }
            let ((), engine, _) = count_allocs_split(|| sim.advance(1));
            assert_eq!(engine, 0, "tick {}", sim.tick());
        }
        assert_eq!(counts(&sim), (2, 1, 1));
    });
}

/// Requirement 3: a recording in which balls are returned replays to the same
/// hash ten times, and to another one than without the search.
#[test]
fn a_recording_with_returns_replays_identically() {
    on_sim_thread(|| {
        // The fixture's cup catches every served ball.
        let trap = autoplay_fixture("trap");
        let (sim, rec) = record_pattern(load(&trap), 40_000, false);
        assert!(counts(&sim).2 >= 1, "{:?}", counts(&sim));
        for _ in 0..10 {
            assert_eq!(replay(&trap, &rec).unwrap(), sim.state_hash());
        }
        let mut off = load(&trap);
        off.set_ball_search(false);
        let (off, _) = record_pattern(off, 40_000, false);
        assert_eq!(counts(&off), (0, 0, 0));
        assert_ne!(off.state_hash(), sim.state_hash());
    });
}

/// Requirement 3: play without a resting ball is bit-identical with the
/// search on and off.
#[test]
fn the_search_changes_nothing_while_no_ball_rests() {
    on_sim_thread(|| {
        let clean = autoplay_fixture("clean");
        for (bundle, seed) in [(clean.as_path(), 1), (&clean, 2), (sky_deck(), 3)] {
            let mut on = load(bundle);
            let mut off = load(bundle);
            off.set_ball_search(false);
            let mut bots = [
                Bot::new(seed, SkillLevel::Standard),
                Bot::new(seed, SkillLevel::Standard),
            ];
            for tick in 1..=60_000u64 {
                bots[0].tick(&mut on);
                bots[1].tick(&mut off);
                on.advance(1);
                off.advance(1);
                if tick % 1_000 == 0 {
                    assert_eq!(on.state_hash(), off.state_hash(), "seed {seed} tick {tick}");
                }
            }
            assert_eq!(counts(&on), (0, 0, 0), "seed {seed}");
            assert!(on.counters().balls_drained > 0);
        }
    });
}

/// A copy of the `clean` fixture without its dispenser, whose rules serve no
/// ball; `trough` keeps its trough zone or drops that too.
fn without_dispenser(dir: &Path, trough: bool) {
    generation_support::copy_bundle(&autoplay_fixture("clean"), dir);
    let mut table = fs::read_to_string(dir.join("table.toml")).unwrap();
    let mut cut = |from: &str, to: &str| {
        let a = table.find(from).unwrap();
        let b = a + 2 + table[a + 2..].find(to).unwrap();
        table.replace_range(a..b, "");
    };
    cut("[[dispensers]]", "[[mechs]]");
    if !trough {
        cut("[[switches]]\nid = \"trough\"", "[[switches]]");
    }
    fs::write(dir.join("table.toml"), table).unwrap();
    fs::write(dir.join("rules.lua"), "function on_tick() end\n").unwrap();
}

/// Requirement 1: a table without a dispenser drains the ball through its
/// trough, with the switch and counter of a drain; one without a trough
/// either keeps the ball and nothing panics.
#[test]
fn a_table_without_a_dispenser_drains_the_ball() {
    on_sim_thread(|| {
        let p = [0.374, 0.790, BALL_Z];
        for trough in [true, false] {
            let dir = scratch_dir("ball_search_no_dispenser");
            without_dispenser(&dir, trough);
            let mut sim = load(&dir);
            let h = sim.spawn_ball("standard_steel", p, [0.0; 3]).unwrap();
            hold(&mut sim, h, p, RETURN_TICKS - 1);
            assert_eq!(sim.balls_in_play(), 1);
            hold(&mut sim, h, p, 1);
            if trough {
                assert_eq!(counts(&sim), (1, 1, 0));
                assert!(sim.ball(h).is_none());
                assert_eq!(sim.counters().balls_drained, 1);
                assert_eq!(sim.switch_closed("trough"), Some(true));
                sim.advance(1);
                assert_eq!(sim.switch_closed("trough"), Some(false));
                assert_eq!(sim.switch_hits("trough"), Some(1));
            } else {
                hold(&mut sim, h, p, RETURN_TICKS);
                assert_eq!(counts(&sim), (1, 0, 0));
            }
        }
    });
}
