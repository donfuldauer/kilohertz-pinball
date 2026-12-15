//! 6.2 T3: every Sky Deck mechanism closes its switch by physics (balls
//! placed with `spawn_ball_on_layer` / `set_ball_state` and run with
//! `advance`; switches are never forced here): the Newton ball, each drop
//! target and the bank reset, both slingshots, the loop and ramp shot
//! sequences, the flipper EOS switches, the shooter lane, the plunger tip
//! and the trough.

mod sky_deck_support;

use pin_core::snapshot::BallState;
use pin_sim::Simulation;
use sky_deck_support::{
    DECK_Z_MM, at, bundle_manifest, healthy, load, mm, on_big_stack, only_ball, press, start_game,
};

/// What one [`run_trial`] observed.
struct Trial {
    /// Hits of each watched switch gained during the trial.
    gained: Vec<u32>,
    /// The tick (1-based, counted from the spawn) on which each watched
    /// switch first gained a hit (from the per-tick count deltas).
    first_gain: Vec<Option<u64>>,
    /// `balls_drained` gained during the trial, read before the cleanup.
    drained: u32,
    /// The ball's state after every tick while it was on the table.
    path: Vec<BallState>,
}

/// Spawns a ball on `layer`, runs up to `ticks` ticks (stops when it
/// drains), records what happened, then removes the ball if still there.
fn run_trial(
    s: &mut Simulation,
    layer: u8,
    p: [f32; 3],
    v: [f32; 3],
    ticks: u64,
    names: &[&str],
) -> Trial {
    let before: Vec<u32> = names.iter().map(|n| s.switch_hits(n).unwrap()).collect();
    let drained0 = s.counters().balls_drained;
    let h = s
        .spawn_ball_on_layer("standard_steel", layer, p, v)
        .unwrap();
    let mut first_gain = vec![None; names.len()];
    let mut path = Vec::new();
    for t in 1..=ticks {
        s.advance(1);
        for (i, n) in names.iter().enumerate() {
            if first_gain[i].is_none() && s.switch_hits(n).unwrap() > before[i] {
                first_gain[i] = Some(t);
            }
        }
        match s.ball(h) {
            Some(b) => path.push(b),
            None => break,
        }
    }
    let drained = s.counters().balls_drained - drained0;
    if s.ball(h).is_some() {
        s.remove_ball(h);
    }
    let gained = names
        .iter()
        .zip(before)
        .map(|(n, b)| s.switch_hits(n).unwrap() - b)
        .collect();
    Trial {
        gained,
        first_gain,
        drained,
        path,
    }
}

/// [`run_trial`], returning only the hits gained.
fn trial(
    s: &mut Simulation,
    layer: u8,
    p: [f32; 3],
    v: [f32; 3],
    ticks: u64,
    names: &[&str],
) -> Vec<u32> {
    run_trial(s, layer, p, v, ticks, names).gained
}

/// The loaded table's `window_ms` of shot `id` (ticks at 1 kHz).
fn shot_window_ticks(id: &str) -> u64 {
    let m = bundle_manifest();
    let shot = m.shots.iter().find(|x| x.id == id).expect("shot declared");
    u64::from(shot.window_ms)
}

#[test]
fn newton_ball_slings_and_trough_close_by_physics() {
    on_big_stack(|| {
        let mut s = load();
        s.advance(10);
        // The Newton ball ("Reactor Core" guard) at (330, 415): a ball
        // rolling up into it from below.
        for (x, speed) in [(330.0f32, 1.2f32), (325.0, 2.0), (335.0, 3.0)] {
            let got = trial(
                &mut s,
                0,
                mm(x, 345.0),
                [0.0, speed, 0.0],
                300,
                &["newton_sw"],
            );
            assert!(got[0] >= 1, "Newton ball from x {x} at {speed} m/s");
            s.advance(500);
        }
        // Slingshots (the rules fire the coil only in a game; the leaf
        // switch closes on contact either way).
        let got = trial(
            &mut s,
            0,
            mm(149.0, 324.0),
            [-0.8, -0.6, 0.0],
            300,
            &["sling_left_sw"],
        );
        assert!(got[0] >= 1, "left sling");
        let got = trial(
            &mut s,
            0,
            mm(326.0, 324.0),
            [0.8, -0.6, 0.0],
            300,
            &["sling_right_sw"],
        );
        assert!(got[0] >= 1, "right sling");
        // Trough: a ball dropped below the flippers (under the centre post)
        // drains.
        let tr = run_trial(
            &mut s,
            0,
            mm(257.0, 80.0),
            [0.0; 3],
            2000,
            &["trough_1", "trough_2"],
        );
        let got = &tr.gained;
        assert!(got[0] + got[1] >= 1, "trough {got:?}");
        assert_eq!(tr.drained, 1, "the trough drained the ball itself");
        assert_eq!(s.balls_in_play(), 0);
        // Outlanes drain too: a ball dropped into each outlane.
        for x in [15.0f32, 455.0] {
            let before = s.counters().balls_drained;
            let h = s
                .spawn_ball("standard_steel", mm(x, 380.0), [0.0; 3])
                .unwrap();
            for _ in 0..4000 {
                s.advance(1);
                if s.ball(h).is_none() {
                    break;
                }
            }
            assert!(s.ball(h).is_none(), "outlane at x {x} drains");
            assert_eq!(s.counters().balls_drained, before + 1);
        }
        healthy(&s);
    });
}

#[test]
fn each_drop_target_drops_and_the_bank_resets() {
    on_big_stack(|| {
        let mut s = load();
        s.advance(10);
        start_game(&mut s);
        // Face normal 290 degrees: approach from in front of each target.
        let n = 290f32.to_radians();
        let (nx, ny) = (n.cos(), n.sin());
        for (i, (x, y)) in [(392.6f32, 987.8f32), (418.0, 997.0), (443.4, 1006.2)]
            .into_iter()
            .enumerate()
        {
            let name = format!("drop_{}_sw", i + 1);
            let p = at(x + nx * 40.0, y + ny * 40.0, DECK_Z_MM);
            let got = trial(
                &mut s,
                1,
                p,
                [-nx * 1.2, -ny * 1.2, 0.0],
                200,
                &[name.as_str()],
            );
            assert_eq!(got[0], 1, "{name} dropped");
            assert_eq!(s.switch_closed(&name), Some(true), "{name} stays down");
        }
        // The bank is complete: the rules reset it (1.5 s), the switches open.
        s.advance(2500);
        for i in 1..=3 {
            let name = format!("drop_{i}_sw");
            assert_eq!(s.switch_closed(&name), Some(false), "{name} reset");
        }
        // A slow touch does not drop a target (threshold 0.5 m/s).
        let p = at(418.0 + nx * 20.0, 997.0 + ny * 20.0, DECK_Z_MM);
        let tr = run_trial(
            &mut s,
            1,
            p,
            [-nx * 0.2, -ny * 0.2, 0.0],
            100,
            &["drop_2_sw"],
        );
        // It did touch the face: the approach speed (along the face's
        // inward normal) reverses within one tick, far faster than the
        // deck's slope alone changes it (about 0.003 m/s per tick); a ball
        // stopping short only slows gradually.
        let approach = |b: &BallState| -(b.velocity_m_s[0] * nx + b.velocity_m_s[1] * ny);
        let bounce = tr
            .path
            .windows(2)
            .map(|w| (approach(&w[0]), approach(&w[1])))
            .filter(|&(a, b)| a > 0.0 && b < 0.0)
            .map(|(a, b)| a - b)
            .fold(0.0f32, f32::max);
        assert!(
            bounce > 0.05,
            "slow ball never reached the target: {bounce} m/s"
        );
        assert_eq!(tr.gained[0], 0, "slow touch");
        assert_eq!(s.switch_closed("drop_2_sw"), Some(false), "target still up");
        healthy(&s);
    });
}

#[test]
fn loop_and_ramp_shots_complete_their_sequences() {
    on_big_stack(|| {
        let mut s = load();
        s.advance(10);
        let loop_window = shot_window_ticks("loop");
        let ramp_window = shot_window_ticks("ramp");
        // Loop: up the left leg from its lower end, round the top.
        for speed in [2.5f32, 3.0, 3.5] {
            let (dx, dy) = (-30.0f32, 35.0f32);
            let l = dx.hypot(dy);
            let before_top = s.switch_hits("loop_top").unwrap();
            let before_entry = s.switch_hits("loop_entry").unwrap();
            let h = s
                .spawn_ball(
                    "standard_steel",
                    mm(80.0, 621.0),
                    [dx / l * speed, dy / l * speed, 0.0],
                )
                .unwrap();
            let mut entry_at = None;
            let mut top_at = None;
            for t in 0..3000u64 {
                s.advance(1);
                if entry_at.is_none() && s.switch_hits("loop_entry").unwrap() > before_entry {
                    entry_at = Some(t);
                }
                if top_at.is_none() && s.switch_hits("loop_top").unwrap() > before_top {
                    top_at = Some(t);
                }
            }
            let (e, t) = (entry_at.expect("loop_entry"), top_at.expect("loop_top"));
            assert!(
                e < t && t - e <= loop_window,
                "{speed} m/s: entry {e}, top {t}, window {loop_window}"
            );
            s.remove_ball(h);
        }
        // Ramp: up the entry lane onto the wire.
        for speed in [2.2f32, 2.8, 3.4] {
            let tr = run_trial(
                &mut s,
                0,
                mm(175.0, 470.0),
                [0.0, speed, 0.0],
                2500,
                &["ramp_entry", "ramp_made"],
            );
            let got = &tr.gained;
            assert!(got[0] >= 1 && got[1] >= 1, "ramp at {speed} m/s: {got:?}");
            // In order: ramp_entry on an earlier tick than ramp_made, within
            // the shot's window.
            let (e, m) = (
                tr.first_gain[0].expect("ramp_entry"),
                tr.first_gain[1].expect("ramp_made"),
            );
            assert!(
                e < m && m - e <= ramp_window,
                "ramp at {speed} m/s: entry {e}, made {m}, window {ramp_window}"
            );
        }
        healthy(&s);
    });
}

#[test]
fn flippers_shooter_lane_and_plunger_close_their_switches() {
    on_big_stack(|| {
        let mut s = load();
        s.advance(10);
        start_game(&mut s);
        assert_eq!(
            s.switch_closed("plunger_tip"),
            Some(true),
            "ball on the plunger"
        );
        for (button, flipper, eos) in [
            ("left_flipper", "lower_left", "lower_left_eos"),
            ("right_flipper", "lower_right", "lower_right_eos"),
            ("right_flipper", "upper_right", "upper_right_eos"),
        ] {
            let before = s.switch_hits(eos).unwrap();
            s.set_switch(button, true).unwrap();
            s.advance(80);
            let (angle, _) = s.flipper(flipper).unwrap();
            assert!(angle.abs() > 0.7, "{flipper} raised: {angle}");
            s.release_switch(button).unwrap();
            s.advance(300);
            assert_eq!(s.switch_hits(eos).unwrap() - before, 1, "{eos}");
        }
        let before = s.switch_hits("shooter_lane").unwrap();
        press(&mut s, "launch", 400);
        s.advance(600);
        assert!(
            s.switch_hits("shooter_lane").unwrap() > before,
            "shooter lane"
        );
        let h = only_ball(&s);
        assert!(
            s.ball(h).unwrap().position_m[1] > 0.5,
            "launched up the table"
        );
        healthy(&s);
    });
}

/// Regression (Independent Tester's pre-restart report): every plunge rode
/// the loop, hit the left sling and was kicked across into the right
/// outlane (x about 456 mm), draining about 3.6 s after the launch with no
/// flip. With the Newton ball across that line, a plunged ball that is
/// never flipped rides the loop and does not enter either outlane channel
/// (x < 30 or x > 440 mm below the separators' tops) within 8 s of the
/// launch, over a seed sweep and a launch-hold sweep. (Unflipped, it may
/// still roll down between the flippers: that is play, not the defect.)
#[test]
fn an_unflipped_plunge_does_not_go_down_an_outlane() {
    on_big_stack(|| {
        for seed in [1u64, 2, 3, 4, 5] {
            for hold in [60u64, 300] {
                let mut s = sky_deck_support::load_seeded(seed);
                s.advance(10);
                start_game(&mut s);
                let loop_top = s.switch_hits("loop_top").unwrap();
                let h = only_ball(&s);
                s.set_switch("launch", true).unwrap();
                for t in 0..8000u64 {
                    if t == hold {
                        s.release_switch("launch").unwrap();
                    }
                    s.advance(1);
                    let Some(b) = s.ball(h) else { break };
                    let (x, y) = (b.position_m[0] * 1e3, b.position_m[1] * 1e3);
                    assert!(
                        !(b.layer == 0 && y < 380.0 && (x < 30.0 || (440.0..470.0).contains(&x))),
                        "seed {seed} hold {hold}: in an outlane at ({x:.0}, {y:.0}) mm, tick {t}"
                    );
                }
                assert!(
                    s.switch_hits("loop_top").unwrap() > loop_top,
                    "seed {seed} hold {hold}: the plunge rides the loop"
                );
                healthy(&s);
            }
        }
    });
}

/// A lofted ball can land behind the 35 mm drain funnel. Sweep the
/// cabinet edge beneath the apron, including the pockets reached by
/// both balls in the airborne regression cases.
#[test]
fn apron_catches_balls_behind_both_drain_guides() {
    on_big_stack(|| {
        let mut sim = load();
        sim.advance(100);
        for x in (0..=443)
            .map(|i| i as f32 + 13.5)
            .chain([137., 326.68, 398.68])
        {
            let t = run_trial(
                &mut sim,
                0,
                mm(x, 13.5),
                [0.; 3],
                2,
                &["trough_1", "trough_2"],
            );
            assert_eq!(t.drained, 1, "ball behind the guide at {x}");
            assert!(t.gained.iter().any(|&n| n > 0), "no switch at {x}");
            sim.advance(50); // Allow the trough switch to reopen.
        }
        let t = run_trial(
            &mut sim,
            0,
            mm(483.5, 13.5),
            [0.; 3],
            2,
            &["trough_1", "trough_2"],
        );
        assert_eq!(t.drained, 0, "shooter lane remains outside the pickup");
        healthy(&sim);
    });
}

/// Launch the high cross-field shot seen in Expert game 83. A ball
/// flying 67 mm above the floor must rebound from the screen and return
/// to the playfield, not fall outside the curved orbit.
#[test]
fn airborne_cross_shot_returns_from_the_upper_corner() {
    on_big_stack(|| {
        let mut sim = load();
        sim.advance(100);
        let t = run_trial(
            &mut sim,
            0,
            [0.14942, 0.92502, 0.06744],
            [-1.632, 5.45, 0.05],
            5000,
            &[],
        );
        assert!(t.path.iter().any(|b| b.position_m[1] > 1.0));
        assert!(
            t.path
                .iter()
                .all(|b| b.position_m[0] > 0.03 || b.position_m[1] < 0.88)
        );
        assert!(t.path.iter().any(|b| b.position_m[1] < 0.7));
        healthy(&sim);
    });
}

/// A loft across the shooter divider could land behind the plunger tip.
/// Reproduce Expert 435, Standard 345 and Novice 600 during multiball.
#[test]
fn lofted_multiball_cannot_land_behind_the_shooter_tip() {
    on_big_stack(|| {
        for (start, v) in [
            ([0.44048, 0.09744, 0.08658], [1.744, -1., -0.48]),
            ([0.44272, 0.22747, 0.07698], [0.552, -1.04, -0.52]),
            ([0.44072, 0.21463, 0.07229], [0.532, -0.94, -0.78]),
        ] {
            let mut sim = load();
            sim.advance(10);
            start_game(&mut sim);
            let h = sim.spawn_ball("uv_globall", start, v).unwrap();
            for _ in 0..500 {
                sim.advance(1);
                let Some(b) = sim.ball(h) else { break };
                assert!(b.position_m[0] < 0.470, "crossed shooter divider: {b:?}");
            }
            healthy(&sim);
        }
    });
}

/// A slow return through the launch opening must reach the tip and
/// relaunch normally without ever touching either under-apron pickup.
#[test]
fn returning_ball_can_be_plunged_again() {
    on_big_stack(|| {
        let mut sim = load();
        sim.advance(10);
        start_game(&mut sim);
        let h = only_ball(&sim);
        let mut ball = sim.ball(h).unwrap();
        ball.position_m = mm(492., 915.);
        ball.velocity_m_s = [0., -0.5, 0.];
        assert!(sim.set_ball_state(h, &ball));
        sim.advance(4000);
        assert_eq!(sim.switch_closed("plunger_tip"), Some(true));
        let before = sim.switch_hits("shooter_lane").unwrap();
        press(&mut sim, "launch", 400);
        sim.advance(600);
        assert!(sim.switch_hits("shooter_lane").unwrap() > before);
        assert!(sim.ball(h).unwrap().position_m[1] > 0.5);
        assert_eq!(sim.counters().balls_drained, 0);
        healthy(&sim);
    });
}

/// Two lofts onto the outside of the orbit's inner rail used to drop
/// behind its filler into a closed pocket at (74.63, 687.12) mm.
#[test]
fn airborne_orbit_approaches_clear_the_inner_filler() {
    on_big_stack(|| {
        for (p, v, spin) in [
            (
                [0.043212645, 0.57267356, 0.1046761],
                [0.32183054, 0.99199075, -0.11142762],
                [-1.8012924, -57.400845, 80.891525],
            ),
            (
                [0.063694924, 0.6037332, 0.055687226],
                [0.31360427, 0.70520675, -0.8444103],
                [-5.604784, -52.189705, 65.2179],
            ),
        ] {
            let mut sim = load();
            let h = sim.spawn_ball("uv_globall", p, v).unwrap();
            let mut ball = sim.ball(h).unwrap();
            ball.angular_velocity_rad_s = spin;
            assert!(sim.set_ball_state(h, &ball));
            sim.advance(1000);
            assert!(sim.ball(h).unwrap().position_m[1] < 0.615);
            healthy(&sim);
        }
    });
}
