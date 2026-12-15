//! 6.4-a2fix Fix 3 (Gate A2 run 1, class B StuckBall): the two
//! magnet-comparison balls can form a two-ball arch at the left inlane
//! mouth (between walls[3] and the free top end of walls[12] at
//! (63.87, 329.4) mm), and the main ball piles on behind them.
//!
//! The sweep releases two standard balls together above the mouth (the
//! investigator's 865-case release sweep: the replay of game 36's arrival
//! plus a 4 x 4 x 3 x 3 x 3 x 2 grid over the left ball's x, the pair's
//! spacing, the release height, the speed down the table, vx and a height
//! offset) and a single-ball sweep onto the free top end of walls[12]
//! (x 60..68, y 335..350 on the run-1 geometry, small vx). A case jams when
//! a ball anywhere on the table (no game runs, so nothing holds a ball:
//! no magnet, lock or plunger) stays slower than the StuckBall speed
//! (`pin_sim::autoplay::monitor::STUCK_SPEED_M_S`, 1 cm/s) for more than
//! 5 s of simulated time without draining or being freed (the monitor's
//! criterion, with 5 s for its 10 s `DEFAULT_STUCK_TICKS`).
//!
//! On the Gate A2 run-1 geometry 33 of the 865 cases jam (32 two-ball
//! arches and one single-ball rest on the guard's top end at (64, 343)),
//! and 5 of the 60 tip cases rest there.

mod feature_lab_support;

use feature_lab_support::*;
use pin_sim::autoplay::monitor::STUCK_SPEED_M_S;
use pin_sim::{SimConfig, Simulation};
use std::path::Path;

/// Slow ticks in the mouth area that count as a jam (5 s).
const JAM_TICKS: u32 = 5_000;
/// Simulated time per case, ticks (12 s: a jam forms within 4 s).
const CASE_TICKS: u32 = 12_000;

/// A ball's start (position m, velocity m/s).
type Start = ([f32; 3], [f32; 3]);

/// The 865 two-ball release cases, in the investigator's order.
fn two_ball_cases() -> Vec<Vec<Start>> {
    let z = R;
    let mut cases = vec![vec![
        ([0.024, 0.334, z], [0.216, 0.085, 0.0]),
        ([0.075, 0.366, z], [-0.308, -0.452, 0.0]),
    ]];
    for x1 in [0.016f32, 0.022, 0.028, 0.034] {
        for dx in [0.028f32, 0.034, 0.040, 0.046] {
            for y0 in [0.360f32, 0.400, 0.450] {
                for v in [0.0f32, 0.3, 0.6] {
                    for vx in [-0.2f32, 0.0, 0.2] {
                        for dy in [0.0f32, 0.010] {
                            cases.push(vec![
                                ([x1, y0, z], [vx, -v, 0.0]),
                                ([x1 + dx, y0 + dy, z], [vx, -v, 0.0]),
                            ]);
                        }
                    }
                }
            }
        }
    }
    cases
}

/// The free top end of the sling guard (layout.toml walls[12], its first
/// point) in the bundle `dir`, mm.
fn guard_tip(dir: &Path) -> [f32; 2] {
    let text = std::fs::read_to_string(dir.join("layout.toml")).expect("layout.toml");
    let t: toml::Table = toml::from_str(&text).expect("layout.toml parses");
    let p = &t["walls"].as_array().expect("walls")[12]["points"][0];
    let c = |k: usize| p[k].as_float().expect("coordinate") as f32;
    [c(0), c(1)]
}

/// The single-ball cases onto the free top end of walls[12]: x from 3.87
/// mm left to 4.13 mm right of it, 5.6..20.6 mm above it (on the Gate A2
/// run-1 geometry, tip (63.87, 329.4): x 60..68, y 335..350), small vx.
fn tip_cases(tip: [f32; 2]) -> Vec<Vec<Start>> {
    let mut cases = Vec::new();
    for dx in [-3.87f32, -1.87, 0.13, 2.13, 4.13] {
        for dy in [5.6f32, 10.6, 15.6, 20.6] {
            for vx in [-0.05f32, 0.0, 0.05] {
                cases.push(vec![(mm(tip[0] + dx, tip[1] + dy), [vx, 0.0, 0.0])]);
            }
        }
    }
    cases
}

/// Where a ball of `case` jams (rest point, mm), if one does.
fn jams(dir: &Path, case: &[Start]) -> Option<[f32; 2]> {
    let mut s = Simulation::load(dir, SimConfig::default()).expect("load");
    let hs: Vec<_> = case
        .iter()
        .map(|(p, v)| s.spawn_ball("standard_steel", *p, *v).expect("spawn"))
        .collect();
    let mut slow = vec![0u32; hs.len()];
    for _ in 0..CASE_TICKS {
        s.advance(1);
        let mut alive = false;
        for (k, h) in hs.iter().enumerate() {
            let Some(b) = s.ball(*h) else {
                slow[k] = 0;
                continue;
            };
            alive = true;
            let [vx, vy, vz] = b.velocity_m_s;
            let speed = (vx * vx + vy * vy + vz * vz).sqrt();
            let [x, y, _] = b.position_m;
            if speed < STUCK_SPEED_M_S {
                slow[k] += 1;
                if slow[k] > JAM_TICKS {
                    return Some([x * 1.0e3, y * 1.0e3]);
                }
            } else {
                slow[k] = 0;
            }
        }
        if !alive {
            break;
        }
    }
    None
}

/// Runs `cases` (index, balls) and returns the jammed ones with the rest
/// point (mm).
fn sweep(dir: &Path, cases: &[(usize, Vec<Start>)]) -> Vec<(usize, [f32; 2])> {
    cases
        .iter()
        .filter_map(|(i, c)| jams(dir, c).map(|p| (*i, p)))
        .collect()
}

/// The best measured bounds (docs/decisions/2026-11-19-6.4-a2fix.md
/// "6.4-a2-inlane"); the target for both is 0. Every residual is a lone
/// ball balanced on the guard's free top end: a ball whose centre is
/// within about 0.9 mm of straight up-table of a free wall end stays there,
/// because the playfield's rolling resistance outweighs the small sideways
/// pull (any free end has this perch, whatever its shape). No two-ball
/// arch is left.
const MAX_TWO_BALL_JAMS: usize = 2;
const MAX_TIP_RESTS: usize = 5;

/// Whether a rest point (mm) is the single-ball perch on the guard tip: the
/// ball touching the tip from straight up-table (within 2 mm).
fn on_tip_perch(p: [f32; 2], tip: [f32; 2]) -> bool {
    (p[0] - tip[0]).abs() < 2.0 && (p[1] - tip[1] - R * 1.0e3).abs() < 2.0
}

#[test]
fn single_ball_never_rests_on_the_free_end_of_the_sling_guard() {
    let dir = bundle().to_path_buf();
    on_big_stack(move || {
        let tip = guard_tip(&dir);
        let cases: Vec<_> = tip_cases(tip).into_iter().enumerate().collect();
        let j = sweep(&dir, &cases);
        println!("tip {tip:?} sweep: {} of {} rest", j.len(), cases.len());
        assert!(j.len() <= MAX_TIP_RESTS, "tip rests: {j:?}");
        assert!(
            j.iter().all(|(_, p)| on_tip_perch(*p, tip)),
            "a rest away from the tip perch: {j:?}"
        );
    });
}

#[test]
fn two_ball_release_sweep_865_cases() {
    let dir = bundle().to_path_buf();
    on_big_stack(move || {
        let cases: Vec<_> = two_ball_cases().into_iter().enumerate().collect();
        assert_eq!(cases.len(), 865);
        let j = sweep(&dir, &cases);
        println!("two-ball sweep: {} of 865 jam: {j:?}", j.len());
        assert!(j.len() <= MAX_TWO_BALL_JAMS, "jams: {j:?}");
        let tip = guard_tip(&dir);
        let arches: Vec<_> = j.iter().filter(|(_, p)| !on_tip_perch(*p, tip)).collect();
        assert!(
            arches.is_empty(),
            "jams other than the tip perch: {arches:?}"
        );
    });
}

/// Gate A2 Expert 174, tick 55,600. A second ball drove the leading
/// ball into the 27 mm gap between the left cabinet and the outside
/// of the orbit. It then rested at (13.5, 658.648) mm for ten seconds
/// even after its partner had rolled away. Recreate the approach
/// without depending on bot decisions or the order of earlier shots.
#[test]
fn paired_rebound_cannot_enter_the_pinch_behind_the_orbit() {
    let dir = bundle().to_path_buf();
    on_big_stack(move || {
        let mut s = Simulation::load(&dir, SimConfig::default()).unwrap();
        let pair = [
            ([0.025147015, 0.5882286, R], [-0.25442982, 0.45849153, 0.0]),
            ([0.018947009, 0.61496186, R], [0.1506863, 0.6341609, 0.0]),
        ]
        .map(|(p, v)| s.spawn_ball("standard_steel", p, v).unwrap());
        let mut clear = [false; 2];
        for tick in 1..=1800 {
            s.advance(1);
            for (i, h) in pair.iter().enumerate() {
                if clear[i] {
                    continue;
                }
                let [x, y, _] = s.ball(*h).expect("ball remains on the table").position_m;
                // No centre should reach the narrowing part of the
                // pocket above the deflector. The orbit itself stays open.
                assert!(x >= 0.04 || y < 0.64, "{tick}: ball {i} at {x}, {y}");
                clear[i] = y < 0.58 || x > 0.06;
            }
            if clear == [true; 2] {
                return;
            }
        }
        panic!("both balls must leave the guide, cleared = {clear:?}");
    });
}

/// A2 Expert 956 at tick 84,680. The loft clears the launch guide and
/// used to strand the ball at (570.5, 988.6) mm behind it. The tall
/// cabinet face must turn it back before it lands in that pocket.
#[test]
fn airborne_rebound_returns_to_the_playfield_at_the_launch_corner() {
    let dir = bundle().to_path_buf();
    on_big_stack(move || {
        let mut s = Simulation::load(&dir, SimConfig::default()).unwrap();
        let h = s
            .spawn_ball(
                "standard_steel",
                [0.490762, 0.990655, 0.047525],
                [2.1806824, 2.2258706, 0.28493932],
            )
            .unwrap();
        for tick in 1..=300 {
            s.advance(1);
            let [x, y, z] = s.ball(h).expect("ball remains in play").position_m;
            // walls[2] runs along x + y = 1.540 m.
            assert!(
                x + y < 1.540,
                "crossed the guide at tick {tick}: {x}, {y}, {z}"
            );
            if x < 0.47 && y < 0.97 {
                return;
            }
        }
        panic!("ball did not return from the launch corner");
    });
}

/// Expert game 317, tick 8940. A backbox return landed on the inner
/// orbit rail and rolled over the top of walls[11] into the triangle.
/// The sensor-free pocket trapped the ball at (75, 687) mm. Reproduce
/// the airborne approach, including spin, and vary the landing point.
#[test]
fn backbox_return_clears_the_orbit_deflector() {
    on_big_stack(|| {
        for dx in [-0.001, 0., 0.001] {
            for dz in [-0.001, 0., 0.001] {
                let mut s = Simulation::load(bundle(), SimConfig::default()).unwrap();
                // Power the pop that redirects this return into open play.
                start_game(&mut s);
                clear_balls(&mut s);
                let h = s
                    .spawn_ball(
                        "standard_steel",
                        [0.068643525 + dx, 0.757171, 0.045880564 + dz],
                        [0.20640579, -0.54988486, -0.11079092],
                    )
                    .unwrap();
                let mut b = s.ball(h).unwrap();
                b.angular_velocity_rad_s = [36.48879, 8.340278, -7.6752443];
                assert!(s.set_ball_state(h, &b));
                let mut clear = false;
                for _ in 0..800 {
                    s.advance(1);
                    let [x, y, z] = s.ball(h).expect("return stayed in play").position_m;
                    assert!(
                        !(x > 0.060 && x < 0.090 && y > 0.665 && y < 0.710 && z < 0.030),
                        "fell into the orbit pocket at {x},{y},{z}"
                    );
                    if x > 0.150 && z < 0.020 {
                        clear = true;
                        break;
                    }
                }
                assert!(clear, "return failed to reach the field at {dx},{dz}");
                healthy(&s);
            }
        }
    });
}

/// Standard game 0, tick 3920. A fast oblique rebound used to go
/// straight to the left outlane. A true outside roll must still drain.
#[test]
fn upper_post_returns_the_rebound_and_keeps_the_outlane_open() {
    on_big_stack(|| {
        for dx in [-0.001, 0., 0.001] {
            let mut s = Simulation::load(bundle(), SimConfig::default()).unwrap();
            let h = s
                .spawn_ball(
                    "standard_steel",
                    [0.061794657 + dx, 0.4520189, R],
                    [-0.4033993, -1.3749235, 0.],
                )
                .unwrap();
            let mut b = s.ball(h).unwrap();
            b.angular_velocity_rad_s = [30.639988, -25.02995, -91.307655];
            assert!(s.set_ball_state(h, &b));
            s.advance(130);
            let ball = s.ball(h).expect("deflected ball stayed in play");
            assert!(
                ball.position_m[0] > 0.12 && ball.velocity_m_s[0] > 0.5,
                "{ball:?}"
            );
            assert_eq!(s.switch_hits("outlane_left"), Some(0));
            healthy(&s);

            let mut s = Simulation::load(bundle(), SimConfig::default()).unwrap();
            let h = s
                .spawn_ball("standard_steel", [0.0165 + dx, 0.452, R], [0., -0.6, 0.])
                .unwrap();
            s.advance(250);
            assert!(s.ball(h).is_none());
            assert_eq!(s.switch_hits("outlane_left"), Some(1));
            healthy(&s);
        }
    });
}

/// Two balls can arch between a tall divider and the left sling guard.
/// Replay a measured pair just before they touched. Both must clear.
#[test]
fn staggered_pair_can_pass_below_the_upper_post() {
    on_big_stack(|| {
        for offset in [-0.001, 0., 0.001] {
            let pair = [
                ([0.063 + offset, 0.387, R], [0.052, -0.624, 0.]),
                ([0.078, 0.361, R], [-0.039, -0.027, 0.]),
            ];
            assert_eq!(jams(bundle(), &pair), None);
        }
    });
}

/// Standard game 108, tick 57500. A simultaneous return from the upper bat
/// and the sloping floor used to bridge the 40 mm opening. Keep each ball's
/// own handle through the descent, even when the opto stays closed.
#[test]
fn backbox_drain_passes_parallel_arrivals() {
    on_big_stack(|| {
        for dx in [0., -0.001, 0.001] {
            for dz in [0., -0.001, 0.001] {
                let mut s = Simulation::load(bundle(), SimConfig::default()).unwrap();
                let pair = [
                    (
                        "standard_steel",
                        [0.31449142 + dx, 0.93271524, 0.20721336 + dz],
                        [1.0400518, -0.07883775, -0.6919503],
                        [-0.002679501, 59.89347, -6.82079],
                    ),
                    (
                        "low_rem_steel",
                        [0.3404799, 0.92580247, 0.14654121],
                        [0.23137815, -0.03176162, -0.27876744],
                        [-8.953187e-6, 8.309027, -0.94669145],
                    ),
                ]
                .map(|(profile, p, v, spin)| {
                    let h = s.spawn_ball_on_layer(profile, 4, p, v).unwrap();
                    let mut b = s.ball(h).unwrap();
                    b.angular_velocity_rad_s = spin;
                    assert!(s.set_ball_state(h, &b));
                    h
                });
                let mut returned = [false; 2];
                for _ in 0..1000 {
                    s.advance(1);
                    for (i, h) in pair.iter().enumerate() {
                        if !returned[i] {
                            let b = s.ball(*h).expect("return must preserve the handle");
                            if b.layer == 0 {
                                assert!((0.366..=0.432).contains(&b.position_m[0]));
                                returned[i] = true;
                            }
                        }
                    }
                    if returned == [true; 2] {
                        break;
                    }
                }
                assert_eq!(returned, [true; 2], "backbox arch at {dx},{dz}");
                assert!(s.switch_hits("bb_drain").unwrap() > 0);
                healthy(&s);
            }
        }
    });
}

/// Expert game 944, tick 89300. A Glo-Ball and a steel ball stopped
/// shoulder to shoulder between the right guard and return rail. Include
/// the same arrivals rolling back uphill before gravity turns them around.
#[test]
fn right_return_passes_staggered_arrivals() {
    on_big_stack(|| {
        for direction in [1., -1.] {
            for dx in [0., -0.0005, 0.0005] {
                for dy in [0., -0.0005, 0.0005] {
                    let mut s = Simulation::load(bundle(), SimConfig::default()).unwrap();
                    let pair = [
                        (
                            "standard_steel",
                            [0.4509192, 0.26897952, R],
                            [-0.08905045, -0.079044774, -2.3551688e-10],
                            [5.855168, -6.59633, 8.669038],
                        ),
                        (
                            "uv_globall",
                            [0.43612322 + dx, 0.29855007 + dy, R],
                            [-0.09376889, -0.18540296, -4.8512305e-12],
                            [13.733552, -6.945843, -13.535942],
                        ),
                    ]
                    .map(|(profile, p, v, spin)| {
                        let h = s.spawn_ball(profile, p, v.map(|u| u * direction)).unwrap();
                        let mut b = s.ball(h).unwrap();
                        b.angular_velocity_rad_s = spin.map(|u| u * direction);
                        assert!(s.set_ball_state(h, &b));
                        h
                    });
                    let mut passed = [false; 2];
                    for _ in 0..2000 {
                        s.advance(1);
                        for (i, h) in pair.iter().enumerate() {
                            if !passed[i] {
                                let b = s.ball(*h).expect("missing right return");
                                passed[i] = b.position_m[0] < 0.380 && b.position_m[1] < 0.22;
                            }
                        }
                        if passed == [true; 2] {
                            break;
                        }
                    }
                    assert_eq!(
                        passed, [true; 2],
                        "right arch at {dx},{dy}, direction {direction}"
                    );
                    healthy(&s);
                }
            }
        }
    });
}
