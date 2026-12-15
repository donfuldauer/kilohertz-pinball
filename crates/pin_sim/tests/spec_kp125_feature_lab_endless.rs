//! Gate A2 criteria A2.0 / A2.1a, SPEC §5 Gate A2, issue #271 KP-125:
//! the Feature Lab standard-skill soak at seed 1 must not report an
//! `EndlessBall` (or any stuck / escaped / non-finite / script / queue
//! finding) in game 614, and the replay of that game is deterministic (R3).
//!
//! The game is played exactly as the soak plays it (`play_soak_game`), with
//! the default 600 000-tick game limit and 300 000-tick endless-ball limit.

#[path = "fixtures/autoplay/support.rs"]
mod support;

use pin_sim::autoplay::{
    FindingKind, GameOutcome, GameSummary, SkillLevel, SoakConfig, play_soak_game,
};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Number of times the bundle was built in this process (must stay 1).
static BUILDS: AtomicUsize = AtomicUsize::new(0);

/// The Feature Lab bundle, built once per test binary and then only read.
///
/// The tests run on parallel threads of one process, so a per-test build into
/// one scratch folder (named by process id only) would delete and copy over
/// files another thread has open, which Windows refuses (os error 32).
fn build_bundle() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        BUILDS.fetch_add(1, Ordering::SeqCst);
        let out = support::scratch("kp125_feature_lab");
        let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/feature_lab");
        pin_tablegen::backbox::build_from_hd(&src, &out).expect("build Feature Lab bundle");
        out
    })
    .clone()
}

fn soak_cfg(games: u32) -> SoakConfig {
    SoakConfig {
        games,
        seed: 1,
        skill: SkillLevel::Standard,
        threads: 1,
        check_tick_budget: false,
        ..SoakConfig::default()
    }
}

fn play(bundle: &Path, games: u32, game: u32) -> (GameSummary, GameOutcome) {
    let bundle = bundle.to_path_buf();
    support::on_sim_thread(move || {
        play_soak_game(&bundle, &soak_cfg(games), game).expect("play_soak_game")
    })
}

/// Panics listing every A2.1a finding of `outcome` (A2.1a kinds only).
fn assert_clean(game: u32, outcome: &GameOutcome) {
    let bad: Vec<String> = outcome
        .findings
        .iter()
        .filter(|f| {
            matches!(
                f.kind,
                FindingKind::EndlessBall
                    | FindingKind::StuckBall
                    | FindingKind::EscapedBall
                    | FindingKind::NonFinite
                    | FindingKind::ScriptError
                    | FindingKind::QueueOverflow
            )
        })
        .map(|f| {
            format!(
                "{:?} subject={} tick={} detail={}",
                f.kind, f.subject, f.tick, f.detail
            )
        })
        .collect();
    assert!(
        bad.is_empty(),
        "A2.1a KP-125 #271: game {game} has {} finding(s):\n{}",
        bad.len(),
        bad.join("\n")
    );
    assert!(
        !outcome
            .findings
            .iter()
            .any(|f| f.kind == FindingKind::EndlessBall),
        "A2.0 KP-125 #271: EndlessBall in game {game}"
    );
}

/// KP-125 / A2.1a / #271: game 614 (seed 1, Standard) has no endless ball,
/// and replaying it gives the same state hash, ticks and score (R3).
#[test]
fn kp125_a2_1a_feature_lab_game_614_no_endless_ball_and_deterministic() {
    let bundle = build_bundle();
    let (s1, o1) = play(&bundle, 615, 614);
    assert_clean(614, &o1);
    let (s2, o2) = play(&bundle, 615, 614);
    assert_clean(614, &o2);
    assert_eq!(s1.state_hash, s2.state_hash, "R3 state hash");
    assert_eq!(s1.ticks, s2.ticks, "R3 ticks");
    assert_eq!(s1.score, s2.score, "R3 score");
}

/// KP-125 / A2.1a / #271: neighbouring games are clean too, so a fix that
/// only moves the problem is caught.
#[test]
fn kp125_a2_1a_feature_lab_neighbour_games_clean() {
    let bundle = build_bundle();
    for game in [612, 613, 615, 616] {
        let (_, o) = play(&bundle, 617, game);
        assert_clean(game, &o);
    }
}

/// SPEC §5 Gate A2 harness / SPEC §2 CI: the bundle is built exactly once and
/// shared by every caller. The original failure (os error 32 while two tests
/// built into one scratch folder) only reproduces on Windows; this test pins
/// the single-build invariant that prevents it, and runs on Linux.
#[test]
fn build_bundle_is_built_once_and_shared() {
    const THREADS: usize = 8;
    let barrier = std::sync::Barrier::new(THREADS);
    let paths: Vec<PathBuf> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..THREADS)
            .map(|_| {
                s.spawn(|| {
                    barrier.wait();
                    build_bundle()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    assert!(paths.iter().all(|p| p == &paths[0]), "one shared path");
    assert!(paths[0].join("table.toml").is_file(), "table.toml exists");
    assert!(paths[0].join("rules.lua").is_file(), "rules.lua exists");
    assert_eq!(BUILDS.load(Ordering::SeqCst), 1, "built exactly once");
}
