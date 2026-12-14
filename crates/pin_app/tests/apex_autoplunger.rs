//! #118 KP-037 (deliverable 4, REQ-TBL-002, SPEC Appendix F.1 item 4): the
//! Apex Circuit autoplunger and the plunge path.
//!
//! * The rod strikes the ball exactly once on every launch (balls 1..3 of
//!   34 games: steel and the ceramic Powerball), and the ball reaches the
//!   top of the table. A strike is one contact episode of the `plunger_tip`
//!   switch (closed while the ball touches the tip) from the tick the rod
//!   starts forward (its published slot moves towards rest) until the ball
//!   is clear of the plunger. While the rod pushes the ball the switch
//!   closes every other tick (the rod's velocity is constant within a tick,
//!   so rod and ball touch and part alternately as they accelerate
//!   together); closings at most `MERGE_TICKS` apart are one episode. A ball
//!   still rolling back when the coil lets go is hit, flies off and is hit
//!   again 8 or more ticks later: two strikes.
//! * With the old fixed 300 ms pulse that is what happens: the double
//!   strike. The cause (measured here): the coil pulls the rod back 45 mm in
//!   30 ms and holds it; the ball, no longer held, rolls back after it, and
//!   300 ms in it is most of the way back, so the rod hits it slowly
//!   mid-stroke, the ball flies off and the still-accelerating rod hits it
//!   again. The shipped rules pulse the coil for 60 ms once the ball rests
//!   on the tip: the rod is fully back after 30 ms and lets go before the
//!   ball has rolled back about 1.4 mm, so it crosses its whole stroke and
//!   strikes the ball once, at full speed, where the rest stop holds it.
//!   (Measured alternatives: any pulse of 35..200 ms strikes a resting ball
//!   once; holding the coil until the ball lands on the pulled rod pushes
//!   steel in one run but strikes the lighter Powerball twice; a 1000 ms
//!   pulse lets steel settle on the pulled rod but the Powerball keeps
//!   bouncing on it and is struck twice.)
//! * The plunge never meets an armed magnet: across the same launches the
//!   rules never energise `apex_magnet`, and the ball's speed profile up to
//!   the top equals a run with the magnet's strength scaled by 1e-6 (0.1 %).

mod apex_support;

use apex_support::{apex_src, build_apex_bundle, mm, on_big_stack, scratch};
use pin_sim::{SimConfig, Simulation};
use std::path::{Path, PathBuf};

/// Index of the `plunger` mech in `table.toml` `[[mechs]]` (its dynamic
/// mesh slot).
const PLUNGER_SLOT: usize = 11;
/// Contact closings at most this many ticks apart are one strike.
const MERGE_TICKS: u32 = 3;
/// Games played per launch run (3 launches each: steel, Powerball, steel).
const GAMES: u64 = 34;

/// One launch: contact runs of the rod from its release, whether the ball
/// reached the top (y above 950 mm), the ball's `vy` per tick from the
/// press, and whether the magnet was ever energised during it.
#[derive(Clone)]
struct Launch {
    ball: i64,
    strikes: u32,
    reached_top: bool,
    vy: Vec<f32>,
    magnet_on: bool,
}

/// The Apex bundle; with `old_pulse` the launch handler is the old fixed
/// pulse of that many ms (`pulse_coil`, no hold); when `weak_magnet`, the
/// magnet's `k_coil` is scaled by 1e-6.
fn variant(old_pulse: Option<u32>, weak_magnet: bool) -> PathBuf {
    let d = scratch(&format!("plunger_{old_pulse:?}_{weak_magnet}"));
    build_apex_bundle(&d);
    assert_eq!(
        std::fs::read_to_string(d.join("rules.lua")).unwrap(),
        std::fs::read_to_string(apex_src().join("rules.lua")).unwrap()
    );
    if let Some(ms) = old_pulse {
        let rules = std::fs::read_to_string(d.join("rules.lua")).unwrap();
        let shipped = "      plunge_req = true\n      plunge_at = ticks\n";
        assert!(rules.contains(shipped), "the shipped launch handler");
        let rules = rules.replace(
            shipped,
            &format!("      pinball.pulse_coil(coil.plunger, {ms})\n"),
        );
        std::fs::write(d.join("rules.lua"), rules).unwrap();
    }
    if weak_magnet {
        let table = std::fs::read_to_string(d.join("table.toml")).unwrap();
        let mut out = String::new();
        let mut n = 0;
        for line in table.lines() {
            if let Some(v) = line.strip_prefix("k_coil = ") {
                let k: f64 = v.trim().parse().unwrap();
                out.push_str(&format!("k_coil = {:e}\n", k * 1.0e-6));
                n += 1;
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
        assert_eq!(n, 1, "one magnet");
        std::fs::write(d.join("table.toml"), out).unwrap();
    }
    d
}

fn press(s: &mut Simulation, name: &str) {
    s.set_switch(name, true).unwrap();
    s.advance(1);
    s.release_switch(name).unwrap();
}

fn rod(s: &Simulation) -> f32 {
    s.snapshot().dynamic_meshes()[PLUNGER_SLOT].position_m[1]
}

/// Plays `GAMES` games on `bundle`, launching every served ball once and
/// following it to the top; each ball is then drained (moved into the
/// trough) so the rules serve the next. `old_pulse`: the bundle's launch is
/// a fixed pulse of that many ms from the press, else the rules' pulse
/// (`pulse_coil` of `plunger_coil`) once the ball rests on the tip; the
/// coil lets go when that pulse ends.
fn launches(bundle: &Path, old_pulse: Option<u32>) -> Vec<Launch> {
    let bundle = bundle.to_path_buf();
    on_big_stack(move || {
        let mut out = Vec::new();
        for game in 0..GAMES {
            let mut s = Simulation::load(
                &bundle,
                SimConfig {
                    seed: game + 1,
                    ..SimConfig::default()
                },
            )
            .unwrap();
            let mag = s
                .ids()
                .get(pin_assets::IdKind::Magnet, "apex_magnet")
                .unwrap();
            let ball_key = apex_support::persist_key(&s, "ball");
            let coil = s
                .ids()
                .get(pin_assets::IdKind::Coil, "plunger_coil")
                .unwrap();
            s.advance(10);
            press(&mut s, "start");
            for _ in 0..3 {
                // Served: wait for the ball to settle on the plunger tip.
                s.advance(1500);
                assert_eq!(s.balls_in_play(), 1, "game {game}: one ball served");
                let h = s.ball_handles()[0];
                let ball = s.persist(ball_key);
                press(&mut s, "launch");
                let mut l = Launch {
                    ball,
                    strikes: 0,
                    reached_top: false,
                    vy: Vec::new(),
                    magnet_on: false,
                };
                // `let_go`: the coil has let go; `forward`: the rod has
                // started forward since (strikes count from then on).
                let mut let_go = false;
                // (tick, ms) of the coil pulse; the press's own tick is 0.
                let pulse_now = |s: &Simulation| {
                    s.last_commands()
                        .coil_pulses
                        .iter()
                        .find(|p| p.0.0 == coil)
                        .map(|p| u32::from(p.1))
                };
                let mut fired: Option<(u32, u32)> = match old_pulse {
                    Some(ms) => Some((0, ms)),
                    None => pulse_now(&s).map(|ms| (0, ms)),
                };
                let mut forward = false;
                let mut last_rod = rod(&s);
                let mut last_contact: Option<u32> = None;
                for tick in 1..=4000u32 {
                    s.advance(1);
                    if fired.is_none() {
                        fired = pulse_now(&s).map(|ms| (tick, ms));
                    }
                    let_go |= fired.is_some_and(|(at, ms)| tick > at + ms);
                    if s.last_commands()
                        .magnets
                        .iter()
                        .any(|&(m, p)| m.0 == mag && p > 0.0)
                    {
                        l.magnet_on = true;
                    }
                    let b = s.ball(h).expect("the launched ball stays in play");
                    l.vy.push(b.velocity_m_s[1]);
                    let tip = s.switch_closed("plunger_tip").unwrap();
                    let r = rod(&s);
                    if let_go && !forward && r > last_rod + 1.0e-6 {
                        // The rod starts forward.
                        forward = true;
                    }
                    if forward && b.position_m[1] < 0.2 && tip {
                        // A new episode unless the last closing was at
                        // most MERGE_TICKS ago.
                        if last_contact.is_none_or(|t| tick - t > MERGE_TICKS) {
                            l.strikes += 1;
                        }
                        last_contact = Some(tick);
                    }
                    last_rod = r;
                    if b.position_m[1] > 0.95 {
                        l.reached_top = true;
                        break;
                    }
                }
                out.push(l);
                // Drain it: the rules serve the next ball after the bonus.
                if let Some(h) = s.ball_handles().first().copied() {
                    s.remove_ball(h);
                }
                s.spawn_ball("standard_steel", mm(257.0, 25.0), [0.0; 3])
                    .unwrap();
                s.advance(2500);
            }
        }
        out
    })
}

/// Deliverable 4: with the shipped rules the rod strikes every ball exactly
/// once (102 launches, steel and the Powerball) and every ball reaches the
/// top of the table (the plunge feeds the top lanes and the left orbit,
/// Appendix F.1 item 4).
#[test]
fn autoplunger_strikes_every_ball_exactly_once() {
    let ls = launches(&variant(None, false), None);
    assert_eq!(ls.len() as u64, 3 * GAMES);
    let powerballs = ls.iter().filter(|l| l.ball == 2).count();
    assert_eq!(powerballs as u64, GAMES, "ball 2 is the Powerball");
    for (i, l) in ls.iter().enumerate() {
        assert_eq!(l.strikes, 1, "launch {i} (ball {}): {l:?}", l.ball);
        assert!(l.reached_top, "launch {i} reaches the top");
    }
    let vmax = ls
        .iter()
        .map(|l| l.vy.iter().copied().fold(0.0f32, f32::max))
        .fold(f32::INFINITY, f32::min);
    eprintln!(
        "{} launches, all single strikes, slowest launch {vmax:.2} m/s",
        ls.len()
    );
}

impl std::fmt::Debug for Launch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let vmax = self.vy.iter().copied().fold(0.0f32, f32::max);
        write!(
            f,
            "ball {} strikes {} top {} vmax {vmax:.3} magnet {}",
            self.ball, self.strikes, self.reached_top, self.magnet_on
        )
    }
}

/// Deliverable 4 regression: the old 300 ms pulse lets go while the ball is
/// still rolling back onto the pulled rod, and the rod strikes it twice
/// (measured: 68 of the 102 launches), the double strike the issue reports.
#[test]
fn old_300_ms_pulse_strikes_twice() {
    let ls = launches(&variant(Some(300), false), Some(300));
    let doubles = ls.iter().filter(|l| l.strikes >= 2).count();
    eprintln!(
        "300 ms pulse: {doubles} of {} launches struck twice",
        ls.len()
    );
    assert!(
        doubles * 2 > ls.len(),
        "most launches double-strike with 300 ms: {doubles} of {}",
        ls.len()
    );
}

/// REQ-TBL-002, Appendix F.1 item 4: across every launch the rules never
/// energise the magnet, and the plunged ball's speed profile equals the one
/// with the magnet's strength scaled by 1e-6 within 0.1 %.
#[test]
fn plunge_never_meets_an_armed_magnet() {
    let with = launches(&variant(None, false), None);
    let weak = launches(&variant(None, true), None);
    assert_eq!(with.len(), weak.len());
    for (i, (a, b)) in with.iter().zip(&weak).enumerate() {
        assert!(!a.magnet_on, "launch {i}: magnet energised on the plunge");
        assert_eq!(a.vy.len(), b.vy.len(), "launch {i}: same flight time");
        for (t, (va, vb)) in a.vy.iter().zip(&b.vy).enumerate() {
            let tol = 1.0e-3 * va.abs().max(vb.abs()).max(1.0e-3);
            assert!(
                (va - vb).abs() <= tol,
                "launch {i} tick {t}: vy {va} vs {vb} without the magnet"
            );
        }
    }
}
