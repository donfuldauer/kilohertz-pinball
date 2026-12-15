//! REQ-TBL-001, Appendix F.1. Follow the ball that made each shot, including
//! during Night Overdrive, where the other ball may drain at any time.
#[path = "sky_deck_support/delivery.rs"]
mod delivery;
mod sky_deck_support;
use pin_core::ids::FlipperId;
use pin_sim::autoplay::{Bot, SkillLevel, SoakConfig, TableInfo, bot_seed, game_seed};
use pin_sim::{BallHandle, Simulation};
use sky_deck_support::{on_big_stack, sky_deck_bundle};
use std::path::Path;

const R: f32 = 0.0135;

// Capsule test in the bat's plane, with the same 1.5 mm tick tolerance as
// the Apex Circuit flow test. The caller checks the layer.
fn touches_flipper(s: &Simulation, f: (&str, f32, f32, f32), p: [f32; 3]) -> bool {
    let id: FlipperId = s.ids().flipper(f.0).unwrap();
    let fs = s.flipper_set();
    let (Some(pivot), Some(dir)) = (fs.pivot_m(id), fs.bat_direction(id)) else {
        return false;
    };
    let len = f.1 * 1.0e-3;
    let (dx, dy) = (p[0] - pivot.x, p[1] - pivot.y);
    let t = ((dx * dir.x + dy * dir.y) / len).clamp(0.0, 1.0);
    let (cx, cy) = (pivot.x + dir.x * len * t, pivot.y + dir.y * len * t);
    let d = ((p[0] - cx).powi(2) + (p[1] - cy).powi(2)).sqrt();
    let radius = (f.2 + (f.3 - f.2) * t) * 1.0e-3;
    d <= radius + R + 1.5e-3
}

#[derive(Default, Clone, Copy)]
struct Track {
    handle: Option<BallHandle>,
    last_touch: Option<u64>,
    shot_start: [Option<u64>; 3],
    pending: [u32; 2],
}

// Switch centre in plan (mm). Attribute a rising edge to its nearest ball.
const SENSORS: [(&str, f32, f32); 6] = [
    ("loop_entry", 38., 700.),
    ("loop_top", 170., 1040.),
    ("ramp_entry", 175., 643.),
    ("ramp_made", 175., 885.),
    ("vuk_sw", 257., 692.),
    ("deck_opto", 449., 945.),
];

#[derive(Default, Debug)]
struct Counts {
    shots: [u32; 3],
    exits: [u32; 2],
    missed: [u32; 2],
    redirects: [u32; 2],
    subtick: [u32; 2],
}

fn observe(bundle: &Path, games: u32) -> Counts {
    let cfg = SoakConfig {
        skill: SkillLevel::Expert,
        seed: 1,
        games,
        ..Default::default()
    };
    let info = TableInfo::load(bundle).unwrap();
    let mut counts = Counts::default();
    for game in 0..games {
        let seed = game_seed(cfg.seed, game);
        let mut sim = Simulation::load(bundle, pin_sim::SimConfig { seed, ..cfg.sim }).unwrap();
        let mut bot = Bot::new(bot_seed(seed), cfg.skill)
            .with_table(&info)
            .with_config(cfg.bot);
        let mut tracks = [Track::default(); pin_core::snapshot::MAX_BALLS];
        let lower = ["lower_left", "lower_right"].map(|name| sim.ids().flipper(name).unwrap());
        let mut prior = [None; pin_core::snapshot::MAX_BALLS];
        let mut hits = [0; 6];
        let mut idle = 0;
        while sim.tick() < cfg.max_game_ticks {
            bot.tick(&mut sim);
            sim.advance(1);
            let tick = sim.tick();
            let balls = sim.ball_handles();
            let mut current = [None; pin_core::snapshot::MAX_BALLS];
            for &h in &balls {
                let t = &mut tracks[usize::from(h.slot())];
                if t.handle != Some(h) {
                    *t = Track {
                        handle: Some(h),
                        ..Default::default()
                    };
                }
                let b = sim.ball(h).unwrap();
                let slot = usize::from(h.slot());
                current[slot] = Some((h, b));
                let p = b.position_m;
                let mut touch = match b.layer {
                    0 => {
                        touches_flipper(&sim, ("lower_left", 76., 11., 6.5), p)
                            || touches_flipper(&sim, ("lower_right", 76., 11., 6.5), p)
                    }
                    1 => touches_flipper(&sim, ("upper_right", 52., 9., 5.5), p),
                    _ => false,
                };
                if !touch
                    && t.pending != [0; 2]
                    && b.layer == 0
                    && p[1] < 0.270
                    && let Some((old_handle, a)) = prior[slot]
                    && old_handle == h
                {
                    for id in lower {
                        let bats = sim.flipper_set();
                        let pivot = bats.pivot_m(id).unwrap();
                        let dir = bats.bat_direction(id).unwrap();
                        if delivery::bat_impulse(
                            a,
                            b,
                            [dir.x, dir.y],
                            bats.angular_velocity(id),
                            [pivot.x, pivot.y],
                        ) {
                            eprintln!(
                                "game {game} tick {tick} sub-tick bat impulse {h:?} {:?}",
                                t.pending
                            );
                            for k in 0..2 {
                                counts.subtick[k] += t.pending[k];
                            }
                            touch = true;
                            break;
                        }
                    }
                    if !touch
                        && balls.iter().any(|&other| {
                            other != h
                                && prior[usize::from(other.slot())].is_some_and(|(old, c)| {
                                    old == other
                                        && delivery::redirect(a, b, c, sim.ball(other).unwrap())
                                })
                        })
                        && delivery::reaches_resting_bat(bundle, a)
                    {
                        eprintln!(
                            "game {game} tick {tick} ball-ball redirect, isolated bat contact {h:?} {:?}",
                            t.pending
                        );
                        for k in 0..2 {
                            counts.redirects[k] += t.pending[k];
                        }
                        t.pending = [0; 2];
                    }
                }
                if touch {
                    t.last_touch = Some(tick);
                }
                // Just below the sling guards, inside the two inlane guides.
                let lane = b.layer == 0
                    && (0.241..0.265).contains(&p[1])
                    && ((0.064..0.119).contains(&p[0]) || (0.366..0.421).contains(&p[0]));
                if touch || lane {
                    t.pending = [0; 2];
                }
            }
            prior = current;
            for (i, &(name, x, y)) in SENSORS.iter().enumerate() {
                let n = sim.switch_hits(name).unwrap();
                if n == hits[i] {
                    continue;
                }
                hits[i] = n;
                let h = balls
                    .iter()
                    .min_by_key(|&&h| {
                        let p = sim.ball(h).unwrap().position_m;
                        ((p[0] * 1000. - x).powi(2) + (p[1] * 1000. - y).powi(2)).to_bits()
                    })
                    .expect("ball at shot sensor");
                let t = &mut tracks[usize::from(h.slot())];
                let k = i / 2;
                if i % 2 == 0 {
                    t.shot_start[k] = t
                        .last_touch
                        .filter(|&last| tick - last <= 3000)
                        .map(|_| tick);
                } else {
                    if t.shot_start[k]
                        .take()
                        .is_some_and(|start| tick - start <= [3000, 3000, 9000][k])
                    {
                        counts.shots[k] += 1;
                    }
                    if k < 2 {
                        counts.exits[k] += 1;
                        t.pending[k] += 1;
                    }
                }
            }
            for t in &mut tracks {
                if t.handle.is_some_and(|h| sim.ball(h).is_none()) {
                    if t.pending != [0; 2] {
                        eprintln!("game {game} tick {tick} missed {:?}", t.pending);
                    }
                    for k in 0..2 {
                        counts.missed[k] += t.pending[k];
                    }
                    *t = Track::default();
                }
            }
            if balls.is_empty() {
                idle += 1;
            } else {
                idle = 0;
            }
            if bot.seen_ball() && idle >= cfg.idle_end_ticks {
                break;
            }
        }
        for t in tracks {
            for k in 0..2 {
                counts.missed[k] += t.pending[k];
            }
        }
        assert!(!sim.script_faulted());
    }
    counts
}

// Expert 65, tick 93800. Start above the wireform guide contact so that
// the simulation determines the full descent and lateral velocity.
// A glancing blow on the left sling used to send this return down
// the centre. Exercise nearby discharges with both bats at rest.
#[test]
fn descending_wire_returns_to_the_lower_left_bat() {
    on_big_stack(|| {
        let mut sim = sky_deck_support::load();
        for dx in [0., -0.0005, 0.0005] {
            for dv in [0., -0.005, 0.005] {
                let h = sim
                    .spawn_ball_on_layer(
                        "standard_steel",
                        1,
                        [0.17663889 + dx, 0.7022039, 0.03366725],
                        [-0.050527614 + dv, -1.64214, -1.1907084],
                    )
                    .unwrap();
                let mut b = sim.ball(h).unwrap();
                b.angular_velocity_rad_s = [-30.571602, 2.7915936, -28.555426];
                assert!(sim.set_ball_state(h, &b));
                let mut touched = false;
                for _ in 0..1000 {
                    sim.advance(1);
                    let b = sim.ball(h).expect("drained returning from wire");
                    let p = b.position_m;
                    assert!(p[1] > 0.120, "drain at dx={dx} dv={dv}: {p:?}");
                    if b.layer == 0 && touches_flipper(&sim, ("lower_left", 76., 11., 6.5), p) {
                        touched = true;
                        break;
                    }
                }
                assert!(touched, "missed left bat at dx={dx} dv={dv}");
                sky_deck_support::healthy(&sim);
                assert!(sim.remove_ball(h));
            }
        }
    });
}

#[test]
fn req_tbl_001_expert_shots_and_returns() {
    let result = on_big_stack(|| observe(sky_deck_bundle(), 100));
    eprintln!("{result:?}");
    assert!(result.shots.iter().all(|&n| n > 0), "{result:?}");
    assert_eq!(result.missed, [0; 2], "{result:?}");
}

// Expert 68 at tick 190710, immediately before the orbit exit guard.
// Before the return channel, the ball rolled across the top of the captive Newton
// ball and fell straight between the bats. With the bats at rest here,
// even a lucky rebound from the centre post must not count as a return.
#[test]
fn forward_orbit_clears_the_newton_ball() {
    on_big_stack(|| {
        let mut sim = Simulation::load(sky_deck_bundle(), Default::default()).unwrap();
        let h = sim
            .spawn_ball(
                "standard_steel",
                [0.41436508, 0.56242114, 0.0135],
                [-0.029587388, -0.8934324, 0.0],
            )
            .unwrap();
        let mut b = sim.ball(h).unwrap();
        b.angular_velocity_rad_s = [66.180176, -2.1916583, 36.242474];
        assert!(sim.set_ball_state(h, &b));
        let mut inlane = false;
        for _ in 0..3000 {
            sim.advance(1);
            let p = sim
                .ball(h)
                .expect("drained before reaching a flipper")
                .position_m;
            assert!(
                p[1] > 0.120,
                "ball entered the centre drain before either bat at {p:?}"
            );
            inlane |= (0.241..0.265).contains(&p[1]) && (0.366..0.421).contains(&p[0]);
            if touches_flipper(&sim, ("lower_right", 76., 11., 6.5), p) {
                assert!(inlane, "return bypassed the right inlane");
                return;
            }
        }
        panic!("orbit return did not reach the right bat");
    });
}

// Seed 1 Expert games 58 (t40050) and 92 (t60200) after the linked
// controls and stock sling calibration. The fast orbit rebounds from
// the upper right corner. The slow one just crests the return. Both
// previously rolled over the VUK pocket and into the active right sling.
#[test]
fn forward_orbit_routes_corner_rebounds_and_slow_rollovers_to_the_bat() {
    on_big_stack(|| {
        for (position, velocity, spin) in [
            // 20 at t104250 and 89 at t165750 with the lighter slings,
            // plus a nearby return observed during a guard trial (15 at
            // t71250). Each corner rebound missed the guide on the left
            // and ricocheted off the right sling towards the drain.
            (
                [0.4212062, 0.8719068, 0.0135],
                [-0.030237868, -0.56323946, 0.],
                [41.72144, -2.239842, 43.014545],
            ),
            (
                [0.4236621, 0.8331258, 0.0135],
                [-0.037789844, -0.6086631, 0.],
                [45.08615, -2.7992475, 29.878725],
            ),
            (
                [0.4186985, 0.8648783, 0.0135],
                [-0.018852511, -0.56701887, 0.],
                [42.001396, -1.3964822, 55.132496],
            ),
            (
                [0.30114807, 1.0523584, 0.0135],
                [1.7975293, -0.007927207, 0.0],
                [-33.08504, 58.271008, 80.35245],
            ),
            (
                [0.18144235, 1.0387015, 0.0135],
                [0.24363123, -0.07672324, 0.0],
                [5.6832027, 18.046757, 35.17754],
            ),
        ] {
            let mut sim = Simulation::load(sky_deck_bundle(), Default::default()).unwrap();
            let h = sim
                .spawn_ball("standard_steel", position, velocity)
                .unwrap();
            let mut b = sim.ball(h).unwrap();
            b.angular_velocity_rad_s = spin;
            assert!(sim.set_ball_state(h, &b));
            let mut lane = false;
            let mut bat = false;
            for _ in 0..4000 {
                sim.advance(1);
                let b = sim.ball(h).expect("orbit drained before the right bat");
                assert_eq!(b.layer, 0);
                let [x, y, _] = b.position_m;
                if (0.32..0.64).contains(&y) {
                    assert!(x > 0.405, "missed the orbit guide at {:?}", b.position_m);
                }
                lane |= (0.241..0.265).contains(&y) && (0.366..0.421).contains(&x);
                if touches_flipper(&sim, ("lower_right", 76., 11., 6.5), b.position_m) {
                    bat = true;
                    break;
                }
            }
            assert!(lane && bat, "failed return from {position:?}");
            sky_deck_support::healthy(&sim);
        }
    });
}

// Exercise the full return without using the award switch to decide
// which balls must reach the flipper. Includes a genuine pass underneath
// the ramp, three weak approaches and shots reaching or crossing the wire.
#[test]
fn wire_entry_requires_the_incline_and_every_tested_rollback_reaches_the_bat() {
    on_big_stack(|| {
        for (y, speed, entries, award) in [
            (710., -0.65, 0, 0),
            (490., 0.32, 0, 0),
            (490., 0.40, 0, 0),
            (490., 0.45, 0, 0),
            (490., 0.50, 1, 1000),
            (490., 0.60, 2, 2000),
            (490., 1.00, 2, 2000),
            (490., 2.20, 2, 27000),
        ] {
            let mut sim = sky_deck_support::load();
            sim.advance(10);
            sky_deck_support::start_game(&mut sim);
            let h = sky_deck_support::only_ball(&sim);
            let mut ball = sim.ball(h).unwrap();
            ball.position_m = sky_deck_support::mm(175., y);
            ball.velocity_m_s = [0., speed, 0.];
            ball.angular_velocity_rad_s = [-speed / R, 0., 0.];
            assert!(sim.set_ball_state(h, &ball));
            let mut reached_wire = false;
            let mut passed_under = false;
            let mut peak = 0_f32;
            let mut touched = false;
            for _ in 0..3500 {
                sim.advance(1);
                let b = sim.ball(h).expect("lost return");
                let p = b.position_m;
                peak = peak.max(p[1]);
                reached_wire |= b.layer == 1 && p[1] >= 0.627;
                passed_under |= b.layer == 0 && (0.627..0.659).contains(&p[1]);
                assert!(p[1] > 0.120, "missed the bat at {speed} m/s");
                if b.layer == 0 && touches_flipper(&sim, ("lower_left", 76., 11., 6.5), p) {
                    touched = true;
                    break;
                }
            }
            assert!(touched, "no physical return at {speed} m/s");
            assert_eq!(passed_under, speed < 0.);
            assert!(peak > 0.541, "approach did not cross the old opto");
            assert_eq!(reached_wire, entries != 0);
            assert_eq!(sim.switch_hits("ramp_entry"), Some(entries), "{speed} m/s");
            assert_eq!(sim.score(0), Some(award), "{speed} m/s");
            sky_deck_support::healthy(&sim);
        }
    });
}

// Same approach speed, no player input. A glance off the raised rubber
// post should put the ball on the playable side of either resting tip.
// Farther from the post the ball must still pass down either drain.
#[test]
fn centre_post_returns_glances_and_leaves_both_drains_open() {
    on_big_stack(|| {
        let mut s = sky_deck_support::load();
        for profile in ["standard_steel", "uv_globall"] {
            for (bat, direction, glance, miss) in [
                ("lower_left", -1., 247.5, 238.),
                ("lower_right", 1., 268.5, 277.),
            ] {
                let drop_at = |s: &mut Simulation, x| {
                    s.spawn_ball(profile, sky_deck_support::mm(x, 175.), [0., -1., 0.])
                        .unwrap()
                };
                let h = drop_at(&mut s, glance);
                let mut outward = false;
                let mut returned = false;
                for _ in 0..160 {
                    s.advance(1);
                    let b = s.ball(h).expect("glancing return drained");
                    let p = b.position_m;
                    assert!(p[1] > 0.112, "{profile} below {bat} tip: {p:?}");
                    outward |= direction * b.velocity_m_s[0] > 0.3;
                    if outward
                        && touches_flipper(&s, (bat, 76., 11., 6.5), p)
                        && direction * b.velocity_m_s[0] < 0.
                    {
                        returned = true;
                        break;
                    }
                }
                assert!(returned, "{profile} did not rebound from {bat}");
                assert!(s.remove_ball(h));
                let before = s.counters().balls_drained;
                let h = drop_at(&mut s, miss);
                s.advance(250);
                assert!(s.ball(h).is_none(), "{profile} blocked beside {bat}");
                assert_eq!(s.counters().balls_drained, before + 1);
                sky_deck_support::healthy(&s);
            }
        }
    });
}
