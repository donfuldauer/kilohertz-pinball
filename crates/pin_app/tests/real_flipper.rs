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
    omega: f32,
    layer: u8,
}

fn sample(s: &Simulation, side: &str) -> Frame {
    let b = s.ball(only_ball(s)).unwrap();
    let id = s.ids().flipper(side).unwrap();
    let bats = s.flipper_set();
    let dir = bats.bat_direction(id).unwrap();
    Frame {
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
    let (sin, cos) = a.angle.sin_cos();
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
        use CabinetInput::{Launch, RightFlipper, Start};
        for flip in [false, true] {
            let mut s = load_seeded(SEED);
            for (t, key, down) in [
                (10, Start, true),
                (40, Start, false),
                (1600, Launch, true),
                (1630, Launch, false),
            ] {
                s.advance(t - s.tick() - 1);
                edge(&mut s, key, down);
            }
            s.advance(5959 - s.tick());
            let h = only_ball(&s);
            let mut right = None;
            let mut left = None;
            let mut last = sample(&s, "lower_right");
            assert!(last.v[1] < -0.6 && last.v[0] > 0.1, "{last:?}");
            for t in 5960..=6480 {
                if t == 5960 && flip {
                    edge(&mut s, RightFlipper, true)
                } else {
                    s.advance(1)
                }
                let next = sample(
                    &s,
                    if t < 6200 {
                        "lower_right"
                    } else {
                        "lower_left"
                    },
                );
                assert_eq!(only_ball(&s), h);
                if flip {
                    if t == 6100 {
                        assert!(next.p[1] > 260., "powered counterfactual: {next:?}");
                        break;
                    }
                } else {
                    assert!(next.omega.abs() < 0.01, "bat moving t={t}: {next:?}");
                    if t < 6200 && dead_contact(&last, &next, 363.) {
                        assert!(next.v[0] < -0.25 && next.v[1] < 0.5, "{next:?}");
                        right = Some(t);
                    }
                    if t > 6200 && dead_contact(&last, &next, 151.) {
                        left = Some(t);
                    }
                }
                last = next;
            }
            if !flip {
                eprintln!("passive bounce right={right:?} left={left:?}");
                assert!(matches!(
                    (right, left),
                    (Some(5960..=6050), Some(6350..=6480))
                ));
            }
            healthy(&s);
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
    play(x, speed, down, up, 0, end)
}

fn play(x: f32, speed: f32, down: usize, up: usize, again: usize, end: usize) -> Run {
    let mut s = load_seeded(SEED);
    s.advance(10);
    start_game(&mut s);
    let h = only_ball(&s);
    let mut b = s.ball(h).unwrap();
    assert_eq!(b.profile, profile_id("standard_steel"));
    b.position_m = mm(x, 240.);
    b.velocity_m_s = [0., -speed, 0.];
    b.angular_velocity_rad_s = [speed / 0.0135, 0., 0.];
    assert!(s.set_ball_state(h, &b));
    let mut frames = vec![sample(&s, "lower_left")];
    let mut entered = false;
    for t in 1..=end {
        if t == down || t == up || t == again {
            edge(&mut s, CabinetInput::LeftFlipper, t != up)
        } else {
            s.advance(1)
        }
        assert_eq!(only_ball(&s), h, "x={x} speed={speed} down={down} t={t}");
        frames.push(sample(&s, "lower_left"));
        if s.switch_hits("ramp_made").unwrap() > 0 {
            assert!(
                entered,
                "ramp completion without an earlier entry: {speed} m/s {down} ms tick {t}"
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
        let control = play(175., 1.2, 24, UP, 0, UP + 950);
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
        for delay in [729, 730, 731, 745, 760, 761, 762] {
            let press = UP + delay;
            let run = play(175., 1.2, 24, UP, press, press + 230);
            assert_eq!(run.frames[press - 1].p, f[press - 1].p);
            assert_eq!(run.frames[press - 1].v, f[press - 1].v);
            let shot = &run.frames[press..];
            let x = shot.iter().find(|p| p.p[1] >= 400.).unwrap().p[0];
            xs.push(x);
            let end = shot.last().unwrap();
            let in_cup = (end.p[0] - 257.).hypot(end.p[1] - 692.) < 1.;
            let hit = (730..=761).contains(&delay);
            eprintln!(
                "reflip +{delay} ms: x(y=400)={x} VUK={} end={end:?}",
                run.vuk
            );
            assert_eq!((run.vuk, in_cup), (u32::from(hit), hit));
        }
        assert!(xs.windows(2).all(|x| x[1] > x[0]), "{xs:?}");
    });
}
