//! 6.2 T6: bounded in-process autoplay soaks of the Sky Deck
//! (`pin_sim::autoplay::run_soak`, the 2.9 harness Gate A2 uses).
//!
//! * `soak_60_games_per_skill`: at every skill level, all games end naturally,
//!   no stuck, endless, escaped, non-finite, coverage, script or queue errors,
//!   every declared switch closed, every declared shot made, the Night
//!   Overdrive mode started, and the median ball time inside the 2.9
//!   `--gate a1` band (15..120 s).
//! * `r6c_ball_times_200_games_per_skill` (ignored: about 5 minutes
//!   in the test profile; run with `--ignored`): the 6.2 brief's R6c band
//!   on the release smoke's sample size (200 games per skill, seed 1): the
//!   standard median ball time in 25..100 s, every skill's in 20..120 s, and
//!   no censored ball times.
//!
//! Follow the Gate A2 decision `fix-a2-longball`. A ball still in play at
//! 300 s triggers the monitor. Only broad play followed by a natural drain
//! qualifies as LongBall. Report every such case and retain its full duration
//! in the distribution. Traps and games stopped at the tick limit fail.
//!
//! The full 1,000-game Gate A2 is the Orchestrator's (`pin_sim soak`).

mod sky_deck_support;

use pin_sim::autoplay::monitor::DEFAULT_ENDLESS_BALL_TICKS;
use pin_sim::autoplay::{
    Finding, FindingKind, GameEnd, GameSummary, SkillLevel, SoakConfig, SoakReport, run_soak,
};
use sky_deck_support::sky_deck_bundle;

const GAME_LIMIT: u64 = 600_000;

fn soak(skill: SkillLevel, games: u32) -> SoakReport {
    let cfg = SoakConfig {
        games,
        seed: 1,
        max_game_ticks: GAME_LIMIT,
        skill,
        threads: 2,
        // Test builds are slower than the release gate runs; wall-clock
        // tick budgets are the release soak's (`pin_sim soak`) to judge.
        measure_timing: false,
        check_tick_budget: false,
        ..SoakConfig::default()
    };
    run_soak(sky_deck_bundle(), &cfg).unwrap_or_else(|e| panic!("{e}"))
}

/// Median ball time, s.
fn median_s(r: &SoakReport) -> f64 {
    r.ball_time_ms.median as f64 / 1000.0
}

fn complete(games: &[GameSummary], findings: &[Finding]) -> bool {
    games.iter().enumerate().all(|(index, g)| {
        g.game as usize == index
            && g.end == GameEnd::GameOver
            && g.ticks <= GAME_LIMIT
            && g.balls > 0
    }) && findings.iter().all(|f| {
        f.kind == FindingKind::LongBall
            && f.tick > DEFAULT_ENDLESS_BALL_TICKS
            && games.get(f.game as usize).is_some_and(|g| f.tick < g.ticks)
    })
}

#[test]
fn only_broad_play_that_drained_can_be_reported_as_a_long_ball() {
    let mut game = GameSummary {
        game: 0,
        seed: 1,
        ticks: 350_000,
        end: GameEnd::GameOver,
        state_hash: 0,
        score: Some(1),
        balls: 3,
    };
    let mut long = Finding {
        kind: FindingKind::LongBall,
        game: 0,
        tick: 310_000,
        subject: "newton_sw".into(),
        detail: String::new(),
    };
    let accepted =
        |g: &GameSummary, f: &Finding| complete(std::slice::from_ref(g), std::slice::from_ref(f));
    assert!(accepted(&game, &long));
    for kind in FindingKind::ALL {
        let other = Finding {
            kind,
            ..long.clone()
        };
        let together = [long.clone(), other];
        assert_eq!(
            complete(std::slice::from_ref(&game), &together),
            kind == FindingKind::LongBall,
            "{kind:?}"
        );
    }
    for end in [GameEnd::MaxTicks, GameEnd::NoBall, GameEnd::Stuck] {
        game.end = end;
        assert!(!accepted(&game, &long));
    }
    game.end = GameEnd::GameOver;
    long.game = 1;
    assert!(!accepted(&game, &long));
    long.game = 0;
    game.ticks = GAME_LIMIT + 1;
    assert!(!accepted(&game, &long));
}

fn check(skill: SkillLevel, games: u32) -> SoakReport {
    let r = soak(skill, games);
    let name = skill.name();
    assert_eq!(r.games, games);
    assert_eq!(r.game_list.len(), games as usize, "{name}");
    for f in &r.findings {
        eprintln!(
            "{name} game {} tick {} {:?} {}: {}",
            f.game, f.tick, f.kind, f.subject, f.detail
        );
    }
    assert!(
        complete(&r.game_list, &r.findings),
        "{name}: findings {:#?}, abnormal games {:#?}",
        r.findings,
        r.game_list
            .iter()
            .filter(|g| g.end != GameEnd::GameOver || g.ticks > GAME_LIMIT)
            .collect::<Vec<_>>()
    );
    assert_eq!(r.ball_time_censored, 0, "{name}");
    assert_eq!(r.counters.balls_escaped, 0, "{name}");
    let missing: Vec<&str> = r
        .switches
        .iter()
        .filter(|s| s.hits == 0)
        .map(|s| s.name.as_str())
        .collect();
    assert!(
        missing.is_empty(),
        "{name}: switches never closed: {missing:?}"
    );
    for shot in ["loop", "ramp", "deck"] {
        let c = r.shots.iter().find(|s| s.name == shot).expect(shot);
        assert!(c.count > 0, "{name}: shot {shot} never made");
    }
    let m = r
        .modes
        .iter()
        .find(|m| m.name == "night_overdrive")
        .expect("mode");
    assert!(m.observable, "{name}: mode not observable");
    assert!(m.starts > 0, "{name}: Night Overdrive never started");
    assert_eq!(r.counters.script_queue_overflows, 0, "{name}");
    assert_eq!(r.counters.script_faults, 0, "{name}");
    println!(
        "{name}: {games} games, median ball {:.1} s (max {:.1} s), median score {}, mode starts {}",
        median_s(&r),
        r.ball_time_ms.max as f64 / 1000.0,
        r.game_score.median,
        m.starts
    );
    r
}

#[test]
fn soak_60_games_per_skill() {
    let mut scores = Vec::new();
    for skill in [SkillLevel::Novice, SkillLevel::Standard, SkillLevel::Expert] {
        let r = check(skill, 60);
        let m = median_s(&r);
        assert!(
            (15.0..=120.0).contains(&m),
            "{}: median ball time {m} s",
            skill.name()
        );
        scores.push(r.game_score.median);
    }
    // Score order by skill is reported, not asserted: the 2.9 bot's flip
    // timing (fix-2.9-bot-timing) decides it, not the table (6.2 brief,
    // KNOWN BOT ISSUE).
    println!("median scores novice / standard / expert: {scores:?}");
}

#[test]
#[ignore = "200 games per skill: about 5 minutes in the test profile; run with --ignored"]
fn r6c_ball_times_200_games_per_skill() {
    for skill in [SkillLevel::Novice, SkillLevel::Standard, SkillLevel::Expert] {
        let r = check(skill, 200);
        let m = median_s(&r);
        let band = if skill == SkillLevel::Standard {
            25.0..=100.0
        } else {
            20.0..=120.0
        };
        assert!(
            band.contains(&m),
            "{}: median ball time {m} s",
            skill.name()
        );
    }
}
