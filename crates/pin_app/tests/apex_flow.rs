//! #118 KP-037: SPEC Appendix F.1 on the Apex Circuit v2, judged by the
//! expert autoplay bot over 100-game soaks (seed 1, and seeds 2 and 3 for
//! the exits).
//!
//! * `expert_soak_is_clean_and_makes_every_shot` (REQ-TBL-001, F.1 items
//!   2 and 6): `pin_sim::autoplay::run_soak`, 100 Expert games (seed 1): no
//!   stuck, endless, escaped or non-finite ball, no script error or queue
//!   overflow, every switch hit, every shot made and both modes started.
//! * `expert_games_observed` replays the same 100 games tick by tick
//!   (`apex_support::flow::observe_games`, checked against the soak's final
//!   state hashes) and checks what the soak report cannot see:
//!   - F.1 item 2: every declared shot is made from a flipper at least once
//!     (a flipper touched the ball within `FROM_FLIPPER_MS` before the
//!     shot's first switch closed);
//!   - F.1 item 2: of the ramp, orbit and right-orbit exits (`orbit_top`,
//!     `magnet_opto` after `right_orbit_entry`, `ramp_made`, the deck's
//!     `deck_exit`) none goes down the centre, and every one (100 %, an
//!     equality, REQ-TBL-001 / F.1 item 2: "every ramp and orbit returns the
//!     ball to an inlane or a flipper") is followed by a flipper touch or an
//!     inlane rollover before the ball drains: none reaches an outlane, the
//!     drain or "other" (the counts per outcome are printed; a failure lists
//!     each offending exit with its game, tick and outcome);
//!   - REQ-TBL-002: the magnet is energised only while its insert
//!     (`magnet_lamp`) is lit, and never while a ball is on the plunge path
//!     (the shooter lane);
//!   - REQ-VIS-006: no playfield (layer-0) ball is ever under the wire ramp
//!     or the upper deck with its top above them (never drawn through them).
//! * `expert_seed_2_exits` and `expert_seed_3_exits`: the same exit, shot,
//!   magnet and ramp checks, and a soak with no finding, on the 100-game
//!   Expert soaks of seeds 2 and 3 (one worker thread each), so the 100 %
//!   is a property of the table, not of one seed's games.

mod apex_support;

use apex_support::flow::{EXIT_KINDS, Outcome, SHOTS, Stats, observe_games};
use apex_support::{apex_bundle, on_big_stack};
use pin_sim::autoplay::{FindingKind, GameEnd, SkillLevel, SoakConfig, SoakReport, run_soak};
use std::sync::OnceLock;

const GAMES: u32 = 100;

fn cfg(seed: u64, threads: usize) -> SoakConfig {
    SoakConfig {
        games: GAMES,
        seed,
        skill: SkillLevel::Expert,
        threads,
        max_game_ticks: 600_000,
        measure_timing: false,
        check_tick_budget: false,
        ..SoakConfig::default()
    }
}

/// The seed-1 soak, run once per test binary.
fn soak() -> &'static SoakReport {
    static R: OnceLock<SoakReport> = OnceLock::new();
    R.get_or_init(|| run_seed_soak(&cfg(1, 2)))
}

fn run_seed_soak(c: &SoakConfig) -> SoakReport {
    let dir = apex_bundle().to_path_buf();
    let c = *c;
    on_big_stack(move || run_soak(&dir, &c).expect("soak runs"))
}

/// The soak has no failing finding (REQ-TBL-001, F.1 item 6: no
/// resting places; Gate A2's stuck and endless-ball checks).
fn assert_clean_soak(r: &SoakReport, seed: u64) {
    for f in &r.findings {
        eprintln!(
            "seed {seed} finding: {:?} {} {}",
            f.kind, f.subject, f.detail
        );
    }
    let count = |k: FindingKind| r.findings.iter().filter(|f| f.kind == k).count();
    for k in [
        FindingKind::StuckBall,
        FindingKind::EndlessBall,
        FindingKind::EscapedBall,
        FindingKind::NonFinite,
        FindingKind::ScriptError,
        FindingKind::QueueOverflow,
        FindingKind::UnreachableSwitch,
        FindingKind::ShotCoverage,
        FindingKind::ModeCoverage,
    ] {
        assert_eq!(count(k), 0, "seed {seed}: {k:?}");
    }
    // A2 reports a LongBall only after broad switch activity and an
    // actual drain. Keep the 600 s cap, and require a natural end for
    // every game, including those reporting a long ball.
    assert!(r.passed(), "seed {seed}: failing soak");
    assert!(
        r.findings.iter().all(|f| f.kind == FindingKind::LongBall),
        "seed {seed}: findings"
    );
    for game in &r.game_list {
        assert_eq!(
            game.end,
            GameEnd::GameOver,
            "seed {seed}: game {}",
            game.game
        );
    }
    assert_eq!(r.game_list.len(), GAMES as usize);
    assert_eq!(r.counters.balls_escaped, 0, "seed {seed}: escaped balls");
}

/// REQ-TBL-001, SPEC Appendix F.1 items 2 and 6 (Gate A2 stuck-ball check):
/// the 100-game Expert soak ends naturally and covers every
/// switch, shot and mode.
#[test]
fn expert_soak_is_clean_and_makes_every_shot() {
    let r = soak();
    assert_clean_soak(r, 1);
    for s in &r.switches {
        assert!(s.hits > 0, "switch {} never hit", s.name);
    }
    let shots: Vec<&str> = r.shots.iter().map(|s| s.name.as_str()).collect();
    assert_eq!(
        shots,
        [
            "left_orbit",
            "right_orbit",
            "cross_ramp",
            "drop_bank",
            "lock_scoop"
        ]
    );
    for s in &r.shots {
        eprintln!("shot {}: {}", s.name, s.count);
        assert!(s.count > 0, "shot {} never made", s.name);
    }
    for m in &r.modes {
        assert!(m.starts > 0, "mode {} never started", m.name);
    }
    eprintln!(
        "ball time median {} ms, p90 {} ms",
        r.ball_time_ms.median, r.ball_time_ms.p90
    );
}

/// The observed-game checks of SPEC Appendix F.1 item 2 (REQ-TBL-001),
/// REQ-TBL-002 and REQ-VIS-006 on the games of `report` (see the module
/// docs).
fn check_observed(seed: u64, report: &SoakReport, stats: &Stats) {
    stats.print(&format!("seed {seed}"));
    // The same games as the soak.
    let soak_hashes: Vec<u64> = report.game_list.iter().map(|g| g.state_hash).collect();
    assert_eq!(
        stats.hashes, soak_hashes,
        "seed {seed}: observed games are the soak's"
    );
    for (shot, _, _) in SHOTS {
        let ff = stats.from_flipper.get(shot).copied().unwrap_or(0);
        assert!(ff > 0, "seed {seed}: shot {shot} never made from a flipper");
    }
    let bad: Vec<(&str, u32, u64, u64, Outcome)> = stats
        .bad_exits
        .iter()
        .map(|b| (b.kind, b.game, b.exit_tick, b.outcome_tick, b.outcome))
        .collect();
    assert!(
        bad.is_empty(),
        "seed {seed}: every ramp and orbit exit must reach an inlane or a flipper \
         (F.1 item 2); offending exits (kind, game, exit tick, outcome tick, outcome): {bad:?}"
    );
    let table = stats.exit_table();
    for kind in EXIT_KINDS {
        let o = table
            .get(kind)
            .unwrap_or_else(|| panic!("seed {seed}: no {kind} exit"));
        assert_eq!(
            o.get(&Outcome::DrainCentre).copied().unwrap_or(0),
            0,
            "seed {seed}: {kind}: an exit went straight down the centre"
        );
        let (good, total) = stats.good_of(kind);
        assert_eq!(
            good, total,
            "seed {seed}: {kind}: {good} of {total} exits reach a flipper or an inlane"
        );
    }
    assert!(
        stats.magnet_energised > 0,
        "seed {seed}: the armed magnet fired in play"
    );
    assert_eq!(
        stats.magnet_unlit, 0,
        "seed {seed}: magnet energised with its insert dark"
    );
    assert_eq!(stats.magnet_on_plunge_path, 0, "seed {seed}");
    assert_eq!(
        stats.under_ramp_ticks, 0,
        "seed {seed}: a ball drawn through the ramp"
    );
}

/// SPEC Appendix F.1 item 2 (REQ-TBL-001), REQ-TBL-002 and REQ-VIS-006 on
/// the seed-1 soak's 100 Expert games (see the module docs).
#[test]
fn expert_games_observed() {
    let report = soak();
    let stats = observe_games(apex_bundle(), &cfg(1, 2));
    check_observed(1, report, &stats);
}

/// SPEC Appendix F.1 items 2 and 6 (REQ-TBL-001) on the 100-game Expert
/// soak of `seed`: no finding, and every exit reaches an inlane or a
/// flipper (the same checks as `expert_games_observed`).
fn seed_exits(seed: u64) {
    let c = cfg(seed, 1);
    let report = run_seed_soak(&c);
    assert_clean_soak(&report, seed);
    let stats = observe_games(apex_bundle(), &c);
    check_observed(seed, &report, &stats);
}

/// REQ-TBL-001 / F.1 item 2: 100 % of exits on the seed-2 soak.
#[test]
fn expert_seed_2_exits() {
    seed_exits(2);
}

/// REQ-TBL-001 / F.1 item 2: 100 % of exits on the seed-3 soak.
#[test]
fn expert_seed_3_exits() {
    seed_exits(3);
}

/// The exit table's arithmetic (`Stats::good_of`, `Stats::merge`):
/// flipper, upper-flipper and inlane outcomes are good, the rest are not,
/// and merging adds counts and keeps game order.
#[test]
fn exit_table_counts_good_outcomes() {
    let mut a = Stats::default();
    a.exits.insert(("ramp", Outcome::Inlane), 3);
    a.exits.insert(("ramp", Outcome::DrainOutlane), 1);
    a.hashes.push(1);
    let mut b = Stats::default();
    b.exits.insert(("ramp", Outcome::Flipper), 2);
    b.exits.insert(("ramp", Outcome::UpperFlipper), 1);
    b.exits.insert(("ramp", Outcome::Other), 1);
    b.exits.insert(("deck_exit", Outcome::DrainCentre), 1);
    b.hashes.push(2);
    a.merge(b);
    assert_eq!(a.good_of("ramp"), (6, 8));
    assert_eq!(a.good_of("deck_exit"), (0, 1));
    assert_eq!(a.good_of("left_orbit"), (0, 0));
    assert_eq!(a.hashes, [1, 2]);
    assert_eq!(a.exit_table()["ramp"][&Outcome::Inlane], 3);
    for o in [Outcome::Flipper, Outcome::UpperFlipper, Outcome::Inlane] {
        assert!(o.is_good());
    }
    for o in [Outcome::DrainCentre, Outcome::DrainOutlane, Outcome::Other] {
        assert!(!o.is_good());
    }
}

/// A travelling ball can still lose the left outlane. These rolling
/// approaches have the same slope. The outside ball catches the bevel
/// earlier and takes the inlane, the later glance loses the save.
#[test]
fn left_lip_splits_rolling_feeds_even_with_a_second_ball() {
    on_big_stack(|| {
        let mut sim = pin_sim::Simulation::load(apex_bundle(), Default::default()).unwrap();
        for pair in [false, true] {
            for speed in [0.45, 0.90, 1.35, 1.80, 2.25] {
                for start in [38, 42, 46, 48, 50, 54, 56] {
                    let mut live = Vec::new();
                    let vx = -0.35 * speed;
                    for d in [0., 0.035] {
                        if d > 0. && !pair {
                            break;
                        }
                        let p = [start as f32 * 0.001 + d * 0.35, 0.406 + d, 0.0135];
                        let h = sim
                            .spawn_ball("standard_steel", p, [vx, -speed, 0.])
                            .unwrap();
                        let mut b = sim.ball(h).unwrap();
                        b.angular_velocity_rad_s = [speed / 0.0135, vx / 0.0135, 0.];
                        assert!(sim.set_ball_state(h, &b));
                        live.push(h);
                    }
                    let mut crossing = None;
                    for _ in 0..3000 {
                        sim.advance(1);
                        let [x, y, _] = sim.ball(live[0]).unwrap().position_m;
                        if y < 0.250 {
                            // The centre of the diagonal divider at y = 250 mm.
                            let wall = 0.036 + (0.29346 - y) * (119.68 / 121.46);
                            assert!((x - wall).abs() > 0.013);
                            crossing = Some(x > wall);
                            break;
                        }
                    }
                    assert_eq!(
                        crossing,
                        Some(start < 50 || (start == 50 && speed > 0.45)),
                        "x {start}, speed {speed}, pair {pair}"
                    );
                    for h in live {
                        let _ = sim.remove_ball(h);
                    }
                }
            }
        }
    });
}

/// An airborne shot can clear the 35 mm orbit guide. The outer rail used
/// to leave a pocket tapering to one ball diameter near y = 893 mm. Three
/// of these flights settled at (13.50, 893.24) for at least 12 seconds.
#[test]
fn lofted_left_orbit_returns_instead_of_wedging_behind_the_rail() {
    on_big_stack(|| {
        for (x, y) in [
            (45., 893.),
            (45., 909.),
            (58., 945.),
            (79., 990.),
            (107., 1025.),
        ] {
            let mut sim = pin_sim::Simulation::load(apex_bundle(), Default::default()).unwrap();
            let h = sim
                .spawn_ball(
                    "standard_steel",
                    [x * 0.001, y * 0.001, 0.064],
                    [-1.8, 0.08, 0.],
                )
                .unwrap();
            for _ in 0..20 {
                sim.advance(100);
                let b = sim.ball(h).expect("ball stayed in play");
                if b.position_m[1] < 0.62 {
                    break;
                }
            }
            let b = sim.ball(h).unwrap();
            assert!(
                b.position_m[1] < 0.62,
                "loft from ({x}, {y}) mm stopped at {b:?}"
            );
        }
    });
}

/// Expert seed 1 game 70 at tick 75956, on the way up over the 35 mm
/// launch deflector. The Powerball used to settle behind it against the
/// right wall at (500.5, 988.6) mm. Include shots 2 mm to either side.
#[test]
fn airborne_powerball_returns_from_the_launch_corner() {
    on_big_stack(|| {
        for dx in [-0.002, 0., 0.002] {
            let mut sim = pin_sim::Simulation::load(apex_bundle(), Default::default()).unwrap();
            let h = sim
                .spawn_ball(
                    "ceramic_powerball",
                    [0.42884153 + dx, 0.985108, 0.071757935],
                    [0.39955673, 1.1331323, 0.700676],
                )
                .unwrap();
            let mut ball = sim.ball(h).unwrap();
            ball.angular_velocity_rad_s = [-56.217438, 63.953682, -110.506714];
            assert!(sim.set_ball_state(h, &ball));
            for _ in 0..1000 {
                sim.advance(1);
                let [x, y, _] = sim.ball(h).expect("ball stayed in play").position_m;
                // The guide runs between (400, 1070) and (514, 956).
                // The centre must remain on the playable side even in flight.
                assert!(x + y < 1.470, "crossed deflector at ({x}, {y}), dx {dx}");
                if x < 0.320 {
                    break;
                }
            }
            let [x, y, _] = sim.ball(h).unwrap().position_m;
            assert!(
                x < 0.320 && y > 1.0,
                "expected a leftward return across the top, got ({x}, {y}), dx {dx}"
            );
        }
    });
}

/// REQ-VIS-006. Lofted steel balls reached the playfield *inside* the
/// wireform without passing through the entry zone. Cover both recorded
/// approaches, the far side of the shooter lane and the other two walls.
#[test]
fn lofts_cannot_enter_the_wire_lane_through_the_sides() {
    on_big_stack(|| {
        let mut sim = pin_sim::Simulation::load(apex_bundle(), Default::default()).unwrap();
        for (p, v, w) in [
            // Expert seed 1, game 82, tick 82942, and seed 2, game 62, tick 59712.
            (
                [0.39266303, 0.46945912, 0.036531873],
                [2.5283916, 2.0979567, 0.6208936],
                [24.477566, 2.2008896, 67.27727],
            ),
            (
                [0.39738744, 0.46831527, 0.03901061],
                [2.458541, 1.7931712, 0.63089424],
                [16.996363, 3.0716114, 56.022408],
            ),
            // Both ricochets, starting just after the outer cabinet wall.
            (
                [0.48953336, 0.5823564, 0.055306505],
                [-0.6320977, 1.4003098, -0.00093055516],
                [23.307014, 9.015847, -50.747025],
            ),
            (
                [0.48940003, 0.5628025, 0.058222253],
                [-0.6146352, 1.1135216, 0.001497291],
                [15.85815, 11.2648945, -58.635635],
            ),
            ([0.396, 0.678, 0.056], [1.55, 0.53, -0.12], [12.5, 51., 24.]),
            ([0.447, 0.988, 0.058], [0.11, -1.45, -0.15], [-52., 2., 49.]),
        ] {
            let h = sim.spawn_ball("standard_steel", p, v).unwrap();
            let mut b = sim.ball(h).unwrap();
            b.angular_velocity_rad_s = w;
            assert!(sim.set_ball_state(h, &b));
            for _ in 0..2000 {
                sim.advance(1);
                let b = sim.ball(h).expect("loft stayed on the playfield");
                let [x, y, _] = b.position_m;
                assert_eq!(b.layer, 0, "unexpected promotion from {p:?}");
                assert!(
                    !(0.425..=0.465).contains(&x) || !(0.595..=0.940).contains(&y),
                    "crossed into ramp from {p:?} at {b:?}"
                );
                if y < 0.420 || x < 0.300 {
                    break;
                }
            }
            assert!(sim.remove_ball(h));
        }
    });
}

/// Exercise the arch from both sides of the 31 mm opening. A rolling
/// shot must reach the deck. A high shot must rebound or drop low enough
/// to take the ordinary ramp entry, never coast through the drawn wire.
#[test]
fn ramp_arch_passes_rolling_entries_and_rejects_high_lofts() {
    on_big_stack(|| {
        let mut sim = pin_sim::Simulation::load(apex_bundle(), Default::default()).unwrap();
        for vz in [-0.5, 0., 0.5] {
            for vy in [1., 3., 6.] {
                for z in [
                    13.5, 15., 18., 19.5, 21., 24., 27., 32., 40., 50., 62., 70., 76.,
                ] {
                    let h = sim
                        .spawn_ball("standard_steel", [0.445, 0.550, z * 0.001], [0., vy, vz])
                        .unwrap();
                    let mut b = sim.ball(h).unwrap();
                    b.angular_velocity_rad_s[0] = -vy / 0.0135;
                    assert!(sim.set_ball_state(h, &b));
                    let mut entered = false;
                    let mut returned = false;
                    for _ in 0..2000 {
                        sim.advance(1);
                        let b = sim.ball(h).expect("ramp trial stayed in play");
                        entered |= b.layer == 2;
                        if b.layer == 1 {
                            assert!(entered);
                            break;
                        }
                        assert!(
                            b.layer == 2 || b.position_m[1] < 0.595,
                            "passed through ramp: {b:?}"
                        );
                        if b.position_m[1] < 0.540 {
                            returned = true;
                            break;
                        }
                    }
                    if z == 13.5 && vz == 0. {
                        assert_eq!(sim.ball(h).unwrap().layer, 1, "vy={vy}");
                    }
                    if z >= 62. {
                        assert!(!entered, "overflew arch at {z} mm");
                    }
                    assert!(
                        returned || sim.ball(h).unwrap().layer == 1,
                        "stalled: vy={vy} vz={vz} z={z}"
                    );
                    assert!(sim.remove_ball(h));
                }
            }
        }
    });
}
