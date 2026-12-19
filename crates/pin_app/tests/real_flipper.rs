//! REQ-FEEL-001. Sky Deck production bats, cabinet inputs and 1 ms physics.
//! Only the dead bounce starts from an unmodified plunge. The other tests
//! set one controlled rolling arrival, then let the entire machine run.
mod sky_deck_support;

use pin_core::{CabinetInput, InputEvent, SimStep, TICK_NS};
use pin_sim::Simulation;
use sky_deck_support::{healthy, load_seeded, mm, on_big_stack, only_ball, profile_id, start_game};
use std::io::Write;

const SEED: u64 = 0x4B_485A;

#[derive(Debug)]
struct Frame {
    // Playfield coordinates in mm. Velocities in m/s, angles in radians.
    p: [f32; 3],
    v: [f32; 3],
    angle: f32,
    right: f32,
    right_omega: f32,
    omega: f32,
    layer: u8,
}

fn sample(s: &Simulation) -> Frame {
    let b = s.ball(only_ball(s)).unwrap();
    let id = s.ids().flipper("lower_left").unwrap();
    let right_id = s.ids().flipper("lower_right").unwrap();
    let bats = s.flipper_set();
    let dir = bats.bat_direction(id).unwrap();
    let right = bats.bat_direction(right_id).unwrap();
    Frame {
        right: right.y.atan2(right.x),
        right_omega: bats.angular_velocity(right_id),
        p: b.position_m.map(|u| u * 1000.),
        v: b.velocity_m_s,
        angle: dir.y.atan2(dir.x),
        omega: bats.angular_velocity(id),
        layer: b.layer,
    }
}

fn edge(s: &mut Simulation, button: CabinetInput, pressed: bool) {
    let t = s.tick() + 1;
    let e = InputEvent::button(t * TICK_NS, button, pressed);
    s.step_1ms(t, &[e], &mut Default::default());
}

// Distance to the tapered bat in plan, as in sky_deck_flow. The centreline
// is 76 mm, the end radii 11 and 6.5 mm, and the ball radius 13.5 mm.
fn gap_mm(a: &Frame, pivot_x: f32) -> f32 {
    let [x, y, _] = a.p;
    let (dx, dy) = (x - pivot_x, y - 150.);
    let angle = if pivot_x > 257. { a.right } else { a.angle };
    let (sin, cos) = angle.sin_cos();
    let u = (dx * cos + dy * sin).clamp(0., 76.);
    (dx - u * cos).hypot(dy - u * sin) - (24.5 - u * 4.5 / 76.)
}

// Require both the incoming contact geometry and an upward rebound.
fn dead_contact(a: &Frame, b: &Frame, pivot_x: f32) -> bool {
    gap_mm(a, pivot_x).abs() < 1.5 && a.layer == 0 && a.p[2] < 15. && a.v[1] < -0.1 && b.v[1] > 0.15
}

#[test]
fn launch_dead_bounce() {
    on_big_stack(|| {
        use CabinetInput::{RightFlipper, Start};
        // Repeat with two manual plunges of different strength. Neither run
        // touches a bat until 25 ms before the predicted passive impact.
        // The 62.1% shot hits at 5239 ms and 5512 ms, the 63.95% shot at
        // 4313 ms and 4718 ms. With the new pocket geometry the old 63.2%
        // shot drains before the transfer. The launch button is no longer
        // used: its fixed-strength plunge strikes the captive ball, which
        // returns the ball at 0.90 restitution, and no launch-button timing
        // (any press time or length, or a relaunch of a later ball) gives a
        // passive transfer on this seed.
        for (pull, decision, transfer) in [(0.621, 5214, 298), (0.6395, 4288, 430)] {
            for flip in [false, true] {
                let mut s = load_seeded(SEED);
                for (t, down) in [(10, true), (40, false)] {
                    s.advance(t - s.tick() - 1);
                    edge(&mut s, Start, down);
                }
                for (t, pull) in [(500, pull), (1100, 0.)] {
                    s.advance(t - s.tick() - 1);
                    let axis = pin_core::input::CabinetAxis::Plunger;
                    let e = InputEvent::axis(t * TICK_NS, axis, pull);
                    s.step_1ms(t, &[e], &mut Default::default());
                }
                s.advance(decision - 1 - s.tick());
                let h = only_ball(&s);
                let mut right = None;
                let mut left = None;
                let mut last = sample(&s);
                assert!(last.v[1] < -0.6 && last.v[0] > 0.1, "{last:?}");
                for t in 0..=520 {
                    if t == 0 && flip {
                        edge(&mut s, RightFlipper, true)
                    } else {
                        s.advance(1)
                    }
                    let next = sample(&s);
                    assert_eq!(only_ball(&s), h);
                    if flip {
                        if t == 140 {
                            assert!(next.p[1] > 260., "powered counterfactual: {next:?}");
                            break;
                        }
                    } else {
                        assert!(
                            next.omega.abs() < 0.01 && next.right_omega.abs() < 0.01,
                            "bat moving t={t}: {next:?}"
                        );
                        if t < 240 && dead_contact(&last, &next, 363.) {
                            assert!(next.v[0] < -0.25 && next.v[1] < 0.5, "{next:?}");
                            right = Some(t);
                        }
                        if t > 240 && dead_contact(&last, &next, 151.) {
                            left = Some(t);
                        }
                    }
                    last = next;
                }
                if !flip {
                    eprintln!(
                        "pull={pull} from t={decision}: passive right=+{right:?} left=+{left:?}"
                    );
                    assert_eq!((right, left), (Some(25), Some(transfer)));
                }
                healthy(&s);
            }
        }
    });
}

struct Run {
    frames: Vec<Frame>,
    entry: u32,
    made: u32,
    vuk: u32,
}

// Button times are relative to the controlled arrival. Zero omits an edge.
fn rolling(x: f32, speed: f32, down: usize, up: usize, end: usize) -> Run {
    play(x, speed, false, &[down, up], end)
}

// Each listed button edge toggles the current level. For a drop catch
// power up the real bat before presenting the incoming ball.
fn play(x: f32, speed: f32, mut held: bool, edges: &[usize], end: usize) -> Run {
    let mut s = load_seeded(SEED);
    s.advance(10);
    start_game(&mut s);
    if held {
        edge(&mut s, CabinetInput::LeftFlipper, true);
        s.advance(100);
    }
    let h = only_ball(&s);
    let mut b = s.ball(h).unwrap();
    assert_eq!(b.profile, profile_id("standard_steel"));
    b.position_m = mm(x, 240.);
    b.velocity_m_s = [0., -speed, 0.];
    b.angular_velocity_rad_s = [speed / 0.0135, 0., 0.];
    assert!(s.set_ball_state(h, &b));
    let mut frames = vec![sample(&s)];
    let mut entered = false;
    for t in 1..=end {
        if edges.contains(&t) {
            held = !held;
            edge(&mut s, CabinetInput::LeftFlipper, held)
        } else {
            s.advance(1)
        }
        assert_eq!(
            only_ball(&s),
            h,
            "x={x} speed={speed} edges={edges:?} t={t}"
        );
        frames.push(sample(&s));
        if s.switch_hits("ramp_made").unwrap() > 0 {
            assert!(
                entered,
                "ramp completion without an earlier entry: {speed} m/s {edges:?} ms tick {t}"
            );
        }
        entered |= s.switch_hits("ramp_entry").unwrap() > 0;
    }
    healthy(&s);
    Run {
        frames,
        entry: s.switch_hits("ramp_entry").unwrap(),
        made: s.switch_hits("ramp_made").unwrap(),
        vuk: s.switch_hits("vuk_sw").unwrap(),
    }
}

/// An isolated impact and a driven re-strike are different events.
/// Start with the same oblique rolling feed and vary only the release.
/// See the side-by-side observations in docs/FIDELITY.md.
#[test]
fn powered_bat_can_catch_up_after_recoil() {
    on_big_stack(|| {
        let run = |release: usize| {
            let mut s = load_seeded(SEED);
            s.advance(10);
            start_game(&mut s);
            let h = only_ball(&s);
            let mut b = s.ball(h).unwrap();
            assert_eq!(b.profile, profile_id("standard_steel"));
            b.position_m = mm(219., 177.);
            b.velocity_m_s = [-0.60, -0.65, 0.];
            b.angular_velocity_rad_s = [0.65 / 0.0135, -0.60 / 0.0135, 0.];
            assert!(s.set_ball_state(h, &b));
            let mut f = vec![sample(&s)];
            let mut hits = vec![];
            for tick in 1..=50 {
                if release != 0 && (tick == 1 || tick == release) {
                    edge(&mut s, CabinetInput::LeftFlipper, tick == 1);
                } else {
                    s.advance(1);
                }
                assert_eq!(only_ball(&s), h);
                f.push(sample(&s));
                for strike in s
                    .strikes()
                    .filter(|e| e.material == pin_core::Material::Rubber)
                {
                    assert!(strike.mech.is_none() && strike.speed > 0.5);
                    assert!(gap_mm(&f[tick], 151.).abs() < 2.);
                    assert!(f[tick].v[1] - f[tick - 1].v[1] > 0.15);
                    hits.push(tick);
                }
            }
            healthy(&s);
            (hits, f)
        };
        let (passive, rest) = run(0);
        assert_eq!(passive, [41]);
        assert!(rest.iter().all(|a| a.omega == 0.));
        let (hits, driven) = run(51);
        assert_eq!(hits, [17, 23, 26]);
        assert!(driven[16].omega > 65. && driven[17].omega < -10.);
        assert!(driven[18].omega.abs() < 1. && driven[22].omega > 60.);
        assert!(gap_mm(&driven[19], 151.) > 3.);
        assert!(gap_mm(&driven[24], 151.) > 2.);
        assert!(driven[28].angle > 19.9_f32.to_radians());
        assert!((3.6..3.8).contains(&driven[34].v[1]));
        for (release, expected, speed) in [
            (18, &[17][..], 1.56),
            (20, &[17, 29], 1.74),
            (24, &[17, 23], 2.84),
        ] {
            let (hits, f) = run(release);
            assert_eq!(f[release - 1].p, driven[release - 1].p);
            assert_eq!(f[release - 1].v, driven[release - 1].v);
            assert_eq!(hits, expected, "release {release}");
            assert!((f[34].v[1] - speed).abs() < 0.02);
        }
    });
}

#[test]
fn single_stroke() {
    on_big_stack(|| {
        let run = rolling(195., 1.2, 36, 105, 160);
        let f = &run.frames;
        let impulses: Vec<_> = f
            .windows(2)
            .enumerate()
            .filter(|(_, p)| p[1].v[1] - p[0].v[1] > 0.25)
            .map(|(i, _)| i + 1)
            .collect();
        assert_eq!(impulses.len(), 1, "impulses={impulses:?}");
        let hit = impulses[0];
        let stop = f
            .iter()
            .position(|p| p.angle >= 19.9_f32.to_radians())
            .unwrap();
        eprintln!("button down 36 hit {hit} stop {stop} release 105");
        assert!((50..=58).contains(&hit) && stop > hit && stop < 70);
        assert!(f[hit - 1].v[1] < -1.2 && f[hit].v[1] > 2. && f[hit - 1].omega > 50.);
        assert!(f[160].angle < 0. && f[160].omega < 0.);
        if let Some(path) = std::env::var_os("BAT_TRACE") {
            let mut out = std::io::BufWriter::new(std::fs::File::create(path).unwrap());
            writeln!(
                out,
                "tick\tx_mm\ty_mm\tz_mm\tvx_m_s\tvy_m_s\tvz_m_s\t\
                left_bat_angle_rad\tleft_bat_angular_velocity_rad_s"
            )
            .unwrap();
            for (t, a) in f.iter().enumerate() {
                let [x, y, z] = a.p;
                let [vx, vy, vz] = a.v;
                writeln!(
                    out,
                    "{t}\t{x}\t{y}\t{z}\t{vx}\t{vy}\t{vz}\t{}\t{}",
                    a.angle, a.omega
                )
                .unwrap();
            }
            out.flush().unwrap();
        }
    });
}

// A brief speed minimum or a ricochet that eventually returns is not
// control. Require absorption on contact, containment, and sustained rest
// touching the energised bat near its heel for the last 120 ms.
fn caught(f: &[Frame]) -> bool {
    let Some(hit) = f
        .windows(2)
        .position(|p| p[1].v[1] - p[0].v[1] > 0.2)
        .map(|i| i + 1)
    else {
        return false;
    };
    let a = &f[hit];
    (40..=55).contains(&hit)
        && f[hit - 1].v[1] < -1.
        && a.v[0].hypot(a.v[1]) < 0.25
        && a.angle > 17_f32.to_radians()
        && gap_mm(a, 151.).abs() < 1.5
        && f[hit..]
            .iter()
            .all(|p| (125.0..=185.).contains(&p.p[0]) && (165.0..=200.).contains(&p.p[1]))
        && f[880..].iter().all(|p| {
            let [x, y, z] = p.p;
            (145.0..=165.).contains(&x)
                && (172.0..=181.).contains(&y)
                && gap_mm(p, 151.).abs() < 1.5
                && z < 14.
                && p.angle > 19_f32.to_radians()
                && p.v[0].hypot(p.v[1]) < 0.05
        })
}

#[test]
fn live_catch_window() {
    on_big_stack(|| {
        let mut windows = Vec::new();
        for speed in [1.24, 1.2, 1.16] {
            let mut caught_at = Vec::new();
            for down in 21..=28 {
                let run = rolling(175., speed, down, 0, 1000);
                if caught(&run.frames) {
                    caught_at.push(down)
                }
            }
            eprintln!("live catch x=175 speed={speed} m/s inputs {caught_at:?} ms");
            assert!(
                !caught_at.is_empty() && caught_at[0] > 21 && caught_at.last().unwrap() < &28,
                "need misses on both sides at {speed}: {caught_at:?}"
            );
            assert!(
                caught_at.windows(2).all(|pair| pair[1] == pair[0] + 1),
                "discontinuous catches: {caught_at:?}"
            );
            windows.push(caught_at);
        }
        assert!(
            windows[1].len() >= 2 && windows[0][0] < windows[1][0] && windows[1][0] < windows[2][0],
            "{windows:?}"
        );
        assert!(!caught(&rolling(175., 1.2, 0, 0, 1000).frames));
    });
}

#[test]
fn ramp_aim_window() {
    on_big_stack(|| {
        for (speed, start) in [(1.2, 32), (1.25, 30)] {
            let mut xs = Vec::new();
            let mut switches = Vec::new();
            for down in start..start + 6 {
                let run = rolling(193., speed, down, 0, 800);
                // Before the ramp entrance or any guide, later strokes
                // should steer further right on this single-contact arc.
                let x = run.frames.iter().find(|p| p.p[1] >= 400.).unwrap().p[0];
                xs.push(x);
                switches.push((run.entry > 0, run.made));
                if run.entry > 0 && run.made == 0 {
                    let apex = run.frames.iter().map(|f| f.p[1]).fold(0., f32::max);
                    let end = run.frames.last().unwrap();
                    assert!(
                        apex > 643. && end.p[1] < apex - 10. && end.v[1] < -0.1,
                        "no rollback at {speed} m/s {down} ms: {apex} mm, {end:?}"
                    );
                }
                if run.made > 0 {
                    assert!(
                        run.frames
                            .iter()
                            .any(|p| p.layer == 1 && p.p[1] > 885. && p.p[2] > 65.),
                        "no physical ascent at {speed} m/s {down} ms"
                    );
                }
            }
            eprintln!(
                "x=193 speed={speed} from {start} ms: x(y=400)={xs:?} entered/made={switches:?}"
            );
            assert!(
                xs.windows(2).all(|x| (2.0..12.).contains(&(x[1] - x[0]))),
                "{xs:?}"
            );
            // Require a two-tick ramp completion window between a left miss and
            // a weak rollback that really did pass the entry opto.
            assert_eq!(
                switches,
                [
                    (false, 0),
                    (false, 0),
                    (true, 1),
                    (true, 1),
                    (true, 0),
                    (false, 0)
                ]
            );
        }
    });
}

// Same ball from the rolling arrival through the live catch, hold,
// release, roll out to the tip and reflip. The two edge sweeps distinguish
// steering into the actual VUK cup from merely shooting in its direction.
#[test]
fn trap_roll_and_reflip() {
    on_big_stack(|| {
        const UP: usize = 1350;
        let control = play(175., 1.2, false, &[24, UP], UP + 950);
        let f = &control.frames;
        assert!(caught(&f[..=1000]));
        assert!(
            f[UP - 100..UP]
                .iter()
                .all(|p| p.v[0].hypot(p.v[1]) < 0.01 && gap_mm(p, 151.).abs() < 0.2)
        );
        assert!(f[UP..UP + 760].iter().all(|p| gap_mm(p, 151.).abs() < 1.5));
        let heel = &f[UP + 100];
        let rolled = &f[UP + 750];
        assert!(
            heel.angle < -0.5
                && rolled.angle < -0.5
                && rolled.p[0] - heel.p[0] > 48.
                && heel.p[1] - rolled.p[1] > 25.,
            "{heel:?} → {rolled:?}"
        );
        assert!(f[UP + 950].p[1] < 125. && control.vuk == 0);
        let mut xs = Vec::new();
        // Sweep every millisecond across both edges. A ball riding the
        // accelerating rubber used to jump backwards in aim at a tick
        // boundary, even though a few well-spaced samples looked ordered.
        for delay in 729..=781 {
            let press = UP + delay;
            let run = play(175., 1.2, false, &[24, UP, press], press + 230);
            assert_eq!(run.frames[press - 1].p, f[press - 1].p);
            assert_eq!(run.frames[press - 1].v, f[press - 1].v);
            let shot = &run.frames[press..];
            let x = shot.iter().find(|p| p.p[1] >= 400.).unwrap().p[0];
            xs.push(x);
            let end = shot.last().unwrap();
            let in_cup = (end.p[0] - 257.).hypot(end.p[1] - 692.) < 1.;
            let hit = (745..=780).contains(&delay);
            eprintln!(
                "reflip +{delay} ms: x(y=400)={x} VUK={} end={end:?}",
                run.vuk
            );
            assert_eq!((run.vuk, in_cup), (u32::from(hit), hit));
        }
        assert!(xs.windows(2).all(|x| x[1] > x[0]), "{xs:?}");
    });
}

// From the same cradle, vary pulse length alone. A successful tap is a
// playable bounce off the receiving bat. A skim underneath its nose or a
// ricochet from the inlane guide does not count.
#[test]
fn tap_pass() {
    on_big_stack(|| {
        const TAP: usize = 1350 + 700;
        let mut heights = Vec::new();
        let mut received = Vec::new();
        for width in 7..=11 {
            let run = play(175., 1.2, false, &[24, 1350, TAP, TAP + width], TAP + 530);
            let shot = &run.frames[TAP..];
            assert!(
                shot.iter()
                    .all(|p| p.angle < 0. && (p.right.to_degrees() + 150.).abs() < 0.01)
            );
            let y = shot.iter().find(|p| p.p[0] >= 257.).unwrap().p[1];
            heights.push(y);
            let rebound = shot
                .windows(2)
                .position(|w| dead_contact(&w[0], &w[1], 363.))
                .map(|i| i + 1);
            eprintln!("tap {width} ms: y(x=257)={y} right rebound={rebound:?}");
            if let Some(t) = rebound {
                assert!((300..500).contains(&t) && shot[t].p[0] > 280. && shot[t].p[0] < 340.);
                received.push(width);
            }
        }
        assert_eq!(received, [8, 9, 10]);
        assert!(heights.windows(2).all(|y| y[1] > y[0] + 5.), "{heights:?}");
    });
}

// Release an already raised bat to absorb the arrival. The ball must be
// carried down, still controllable on the resting blade after 150 ms.
// Compare leaving the coil on and releasing too early on the same feed.
#[test]
fn drop_catch() {
    on_big_stack(|| {
        let at = |release| play(193., 1.2, true, &[release], 200).frames;
        let held = at(0);
        let early = at(5);
        assert!(held[150].p[1] > 250. && held[150].v[1] > 0.7);
        assert!(early[200].p[1] < 120. && early[200].p[0] > 230.);
        let mut supported = Vec::new();
        for release in 19..=34 {
            let f = at(release);
            let hit = f
                .windows(2)
                .position(|p| p[1].v[1] - p[0].v[1] > 0.2)
                .unwrap()
                + 1;
            let a = &f[hit];
            eprintln!(
                "release +{release} ms: contact t={hit} {a:?}, at 150 ms {:?}",
                f[150]
            );
            assert!(hit > release && a.angle > 0. && a.omega < 0. && gap_mm(a, 151.).abs() < 1.5);
            if release <= 32 {
                assert!(f[hit..150].iter().all(|p| p.v[1] < 0.1));
            } else {
                assert!(f[hit..150].iter().any(|p| p.v[1] > 0.2));
                assert!(f[150..=180].iter().any(|p| gap_mm(p, 151.) > 20.));
            }
            if f[150..=180].iter().all(|p| {
                p.angle < -0.5 && p.v[0].hypot(p.v[1]) < 0.3 && gap_mm(p, 151.).abs() < 1.5
            }) {
                supported.push(release);
            }
        }
        // At 19 ms the ball rolls too fast. At 33 and 34 ms its
        // speed alone would count a catch while it rebounds clear.
        assert_eq!(supported, (20..=32).collect::<Vec<_>>());
    });
}
