//! Issue #651 (KP-270) requirement 4: the soak reports every resting ball as
//! before the ball search existed, and the freed ones separately.
#![cfg(feature = "native-backends")]
#[path = "fixtures/autoplay/support.rs"]
mod support;

use pin_core::snapshot::BallState;
use pin_sim::autoplay::report::GameEnd;
use pin_sim::autoplay::soak::play_soak_game;
use pin_sim::autoplay::{Finding, FindingKind, GameMonitor, SoakConfig, TableInfo, run_soak};
use pin_sim::ball_search::{REST_TICKS, RETURN_TICKS};
use pin_sim::cli::parse_soak_args;
use pin_sim::{SimConfig, Simulation};
use std::path::PathBuf;
use support::*;

/// On the open slope: a ball rolls from here as soon as it is let go.
const P: [f32; 3] = [0.300, 0.500, 0.0135];

fn load(on: bool) -> (Simulation, TableInfo) {
    let b = fixture("clean");
    let mut sim = Simulation::load(&b, SimConfig::default()).unwrap();
    sim.set_ball_search(on);
    (sim, TableInfo::load(&b).unwrap())
}

/// Holds a ball at `P` for `ticks` ticks (until it is returned), then lets it
/// play for `after` ticks; the findings.
fn held(on: bool, ticks: u64, after: u64, stuck_ticks: u64) -> Vec<Finding> {
    let (mut sim, info) = load(on);
    let h = sim.spawn_ball("standard_steel", P, [0.0; 3]).unwrap();
    let mut mon = GameMonitor::new(&info, &sim, 7, stuck_ticks);
    mon.observe(&sim);
    for t in 0..ticks + after {
        if t < ticks {
            let state = BallState {
                position_m: P,
                ..BallState::default()
            };
            assert!(sim.set_ball_state(h, &state));
        }
        sim.advance(1);
        mon.observe(&sim);
    }
    mon.findings().to_vec()
}

fn kinds(f: &[Finding]) -> Vec<FindingKind> {
    f.iter().map(|f| f.kind).collect()
}

/// Requirement 4: the StuckBall finding is the same, tick, subject and
/// detail, with the search on and off; FreedBall follows with its subject.
#[test]
fn a_freed_ball_keeps_its_stuck_finding() {
    let off = held(false, RETURN_TICKS, 0, 10_000);
    let on = held(true, RETURN_TICKS, 0, 10_000);
    assert_eq!(kinds(&off), [FindingKind::StuckBall]);
    assert_eq!(kinds(&on), [FindingKind::StuckBall, FindingKind::FreedBall]);
    assert_eq!(on[0], off[0]);
    assert!(on[0].tick < REST_TICKS);
    assert_eq!((on[1].tick, on[1].game), (RETURN_TICKS, 7));
    assert_eq!(on[1].subject, on[0].subject);
    let after = RETURN_TICKS - on[0].tick;
    assert_eq!(
        on[1].detail,
        format!("ball in slot 0 returned to dispenser trough_exit, {after} ms after detection")
    );
}

/// Requirement 4: a ball that rolls away after a pulse is freed that way.
#[test]
fn a_ball_that_leaves_after_a_pulse_is_freed() {
    // Let go after the pulse.
    let f = held(true, REST_TICKS + 5, 2_000, 10_000);
    assert_eq!(kinds(&f), [FindingKind::StuckBall, FindingKind::FreedBall]);
    assert!(
        f[1].detail.contains("left after mechanism pulses"),
        "{}",
        f[1].detail
    );
}

/// Requirement 4: a ball that rests again is reported again.
#[test]
fn a_second_rest_is_reported_again() {
    let (mut sim, info) = load(true);
    let h = sim.spawn_ball("standard_steel", P, [0.0; 3]).unwrap();
    let mut mon = GameMonitor::new(&info, &sim, 0, 10_000);
    mon.observe(&sim);
    let state = BallState {
        position_m: P,
        ..BallState::default()
    };
    while sim.counters().balls_returned < 2 {
        assert!(sim.tick() < 2 * RETURN_TICKS);
        assert!(sim.set_ball_state(h, &state));
        sim.advance(1);
        mon.observe(&sim);
        assert_eq!(
            mon.findings()
                .iter()
                .filter(|f| f.kind == FindingKind::FreedBall)
                .count(),
            sim.counters().balls_freed as usize
        );
    }
    use FindingKind::{FreedBall, StuckBall};
    assert_eq!(
        kinds(mon.findings()),
        [StuckBall, FreedBall, StuckBall, FreedBall]
    );
    assert!(!mon.all_balls_stuck());
}

/// Requirement 4: a ball that leaves before the search acts gets no
/// FreedBall, and a ball the search acts on always gets a StuckBall first.
#[test]
fn every_freed_ball_has_a_stuck_ball_first() {
    let f = held(true, REST_TICKS - 1_000, 2_000, 10_000);
    assert_eq!(kinds(&f), [FindingKind::StuckBall]);
    let f = held(true, RETURN_TICKS, 0, u64::MAX);
    assert_eq!(kinds(&f), [FindingKind::StuckBall, FindingKind::FreedBall]);
    assert_eq!(f[0].tick, REST_TICKS);
    assert_eq!(f[0].subject, f[1].subject);
}

/// Requirement 4: FreedBall is reported, never failing.
#[test]
fn freed_ball_is_a_reported_kind() {
    let k = FindingKind::FreedBall;
    assert_eq!(k.name(), "FreedBall");
    assert_eq!(FindingKind::from_name("FreedBall"), Some(k));
    assert!(!k.fails_soak() && !k.is_coverage());
    assert!(FindingKind::ALL.contains(&k));
}

/// The `trap` fixture, whose cup catches every served ball, with a second
/// dispenser between the flippers that returns go to.
fn trap_with_exit() -> PathBuf {
    let dir = scratch("ball_search_trap");
    for e in std::fs::read_dir(fixture("trap")).unwrap() {
        let p = e.unwrap().path();
        std::fs::copy(&p, dir.join(p.file_name().unwrap())).unwrap();
    }
    let path = dir.join("table.toml");
    let table = std::fs::read_to_string(&path).unwrap();
    let table = table.replacen(
        "id = \"trough_exit\"\nnumber = 0",
        "id = \"trough_exit\"\nnumber = 1",
        1,
    );
    let exit = "\n[[dispensers]]\nid = \"clear_exit\"\nnumber = 0\nexit_position = [257.0, 85.0, 13.5]\nexit_velocity = [0.0, -0.3, 0.0]\ncontents = [\"standard_steel\"]\n";
    std::fs::write(path, table + exit).unwrap();
    dir
}

/// Requirement 4: without `play_on_stuck` a game ends when every ball is
/// stuck, as before; with it the freed balls play on to the end of the game.
/// Either way the stuck balls fail the soak.
#[test]
fn play_on_stuck_reaches_the_end_of_the_game() {
    on_sim_thread(|| {
        let dir = trap_with_exit();
        let cfg = cfg(1, 3, 600_000);
        assert!(!SoakConfig::default().play_on_stuck);
        let (g, out) = play_soak_game(&dir, &cfg, 0).unwrap();
        assert_eq!(g.end, GameEnd::Stuck);
        assert_eq!(kinds(&out.findings), [FindingKind::StuckBall]);
        assert_eq!(out.findings[0].tick, g.ticks);
        let on = SoakConfig {
            play_on_stuck: true,
            ..cfg
        };
        let (g, out) = play_soak_game(&dir, &on, 0).unwrap();
        assert_eq!(
            (g.end, g.balls),
            (GameEnd::GameOver, 3),
            "{:?}",
            out.findings
        );
        let count = |k| out.findings.iter().filter(|f| f.kind == k).count();
        assert!(count(FindingKind::FreedBall) >= 3);
        assert_eq!(count(FindingKind::FreedBall), count(FindingKind::StuckBall));
        let report = run_soak(&dir, &on).unwrap();
        assert!(!report.passed());
        let json = report.to_json();
        let n = count(FindingKind::FreedBall);
        assert!(json.contains(&format!("\"FreedBall\": {n}")), "{json}");
    });
}

/// Requirement 4: the CLI flag sets the option; it is off without the flag.
#[test]
fn the_cli_flag_is_parsed() {
    let parse = |a: &[&str]| {
        let a: Vec<String> = a.iter().map(ToString::to_string).collect();
        parse_soak_args(&a).unwrap().cfg.play_on_stuck
    };
    assert!(!parse(&["b", "--out", "o"]));
    assert!(parse(&["b", "--play-on-stuck", "--out", "o"]));
}
