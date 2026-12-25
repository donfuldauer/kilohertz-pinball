//! The soak runner: N seeded bot games per table, headless and in
//! parallel, merged into one [`SoakReport`].
//!
//! Game `i` simulates with [`game_seed`]`(cfg.seed, i)` and its bot draws
//! from [`bot_seed`] of that, both fixed hashes of the soak seed and the
//! game index, so a game does not depend on which thread runs it or in
//! which order. Each game runs on simulated time only: the loop is
//! `bot.tick(&mut sim); sim.advance(1); monitor.observe(&sim)` until the
//! game ends ([`GameEnd`]). Results are merged in game order, so the report
//! is identical for every thread count. The only wall-clock reads are the
//! tick-time measurement around `sim.advance(1)` and the soak's total wall
//! time, both reported in the separate [`Timing`] section.
//!
//! The bundle is read once, into a [`BundleSnapshot`]: every game and the
//! table info come from the same bytes, so a bundle edited while the soak
//! runs changes nothing and the reported table hash holds for every game.
//!
//! A game stopped at `max_game_ticks` with a ball still on the table gets an
//! [`FindingKind::EndlessBall`] finding for that ball
//! ([`GameMonitor::end_at_cap`]); a ball older than
//! [`SoakConfig::endless_ball_ticks`] gets one too, unless it later drains
//! naturally after broad play, which makes it a reported, non-failing
//! [`FindingKind::LongBall`] (see [`monitor`](super::monitor)). Balls still on the table when a game ends count in the ball-time
//! distribution at their observed age, as censored samples
//! ([`SoakReport::ball_time_censored`]).
//!
//! [`run_soak_recording`] plays the same soak and also records selected
//! games' effective bot input as [`GameRecording`]s (the forced cabinet
//! switches and nudges the bot applied between ticks), which
//! [`replay_game`](crate::replay::replay_game) replays without the bot to
//! the game's state hash and score. Recording only observes: the bot's
//! decisions, the tick, the timing measurement (still around `advance(1)`
//! only) and the report are the same as [`run_soak`]'s, and an unselected
//! game runs the same code as in [`run_soak`] (the no-op sink `()`).

use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use super::bot::{Bot, BotConfig, BotStats, SkillLevel};
use super::monitor::{DEFAULT_ENDLESS_BALL_TICKS, DEFAULT_STUCK_TICKS, GameMonitor, GameOutcome};
use super::report::{
    CHECKPOINT_TICK, Continuation, CounterTotals, DEFAULT_IDLE_TICKS, Distribution, Finding,
    FindingKind, GameEnd, GameSummary, ModeCount, SOAK_WIDE, ShotCount, SoakReport, SwitchCount,
    Timing,
};
use super::table::{MODE_PERSIST_PREFIX, TableInfo};
use crate::cli::SIM_THREAD_STACK_BYTES;
use crate::load::BundleSnapshot;
use crate::replay::{GameOpSink, GameRecording, MAX_TICKS};
use crate::{DEFAULT_SEED, SimConfig, SimError, Simulation};

/// Default 99.9th-percentile tick budget, ms (Gate A1).
pub const DEFAULT_TICK_BUDGET_MS: f64 = 0.35;

/// Tick-time histogram resolution, ns.
pub const TIMING_BUCKET_NS: u64 = 100;

/// Tick-time histogram range, ns (longer ticks share the last bucket and
/// are tracked by the maximum).
pub const TIMING_RANGE_NS: u64 = 10_000_000;

/// Consecutive ticks with every ball reported stuck after which a game played
/// with [`SoakConfig::play_on_stuck`] ends as [`GameEnd::Stuck`]: twice the
/// time in which the ball search returns a ball it can return.
pub const STUCK_END_TICKS: u64 = 30_000;

/// Soak settings.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SoakConfig {
    /// Games to play.
    pub games: u32,
    /// Soak seed; game seeds derive from it ([`game_seed`]).
    pub seed: u64,
    /// Bot skill.
    pub skill: SkillLevel,
    /// Worker threads (at least 1; more than `games` are not started).
    pub threads: usize,
    /// Tick limit per game.
    pub max_game_ticks: u64,
    /// A game is over after this many ticks without a ball once one has
    /// been on the table. At the game limit the rules can also confirm
    /// completion while this idle window is still in progress.
    pub idle_end_ticks: u64,
    /// A game in which no ball appears within this many ticks ends with a
    /// [`FindingKind::NoBall`].
    pub start_timeout_ticks: u64,
    /// Slow ticks before a ball is reported stuck.
    pub stuck_ticks: u64,
    /// Whether a game goes on when every ball on the table is reported
    /// stuck, so that the [ball search](crate::ball_search) can free them.
    /// It then ends as [`GameEnd::Stuck`] only after
    /// [`STUCK_END_TICKS`] consecutive such ticks; `false` ends it at once.
    pub play_on_stuck: bool,
    /// Ball age after which a ball still on the table is an
    /// [`FindingKind::EndlessBall`], ticks.
    pub endless_ball_ticks: u64,
    /// Whether tick times are measured (wall clock).
    pub measure_timing: bool,
    /// Whether a 99.9th percentile above `tick_budget_ms` is a TickBudget
    /// finding.
    pub check_tick_budget: bool,
    /// The 99.9th-percentile tick budget, ms.
    pub tick_budget_ms: f64,
    /// Bot behaviour.
    pub bot: BotConfig,
    /// Simulation limits (the seed is replaced per game).
    pub sim: SimConfig,
}

impl Default for SoakConfig {
    /// 100 games, [`DEFAULT_SEED`], Standard skill, 1 thread, at most 10
    /// minutes of simulated time per game, game over after 5 s without a
    /// ball, 10 s start timeout, 10 s stuck time, 300 s endless-ball limit,
    /// timing measured and the 0.35 ms budget checked.
    fn default() -> Self {
        Self {
            games: 100,
            seed: DEFAULT_SEED,
            skill: SkillLevel::Standard,
            threads: 1,
            max_game_ticks: CHECKPOINT_TICK,
            idle_end_ticks: DEFAULT_IDLE_TICKS,
            start_timeout_ticks: 10_000,
            stuck_ticks: DEFAULT_STUCK_TICKS,
            play_on_stuck: false,
            endless_ball_ticks: DEFAULT_ENDLESS_BALL_TICKS,
            measure_timing: true,
            check_tick_budget: true,
            tick_budget_ms: DEFAULT_TICK_BUDGET_MS,
            bot: BotConfig::default(),
            sim: SimConfig::default(),
        }
    }
}

/// SplitMix64 finaliser.
#[must_use]
pub fn splitmix64(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The simulation seed of game `game` of a soak seeded `seed`.
#[must_use]
pub fn game_seed(seed: u64, game: u32) -> u64 {
    splitmix64(seed ^ splitmix64(u64::from(game).wrapping_add(1)))
}

/// The bot seed of a game with simulation seed `game_seed`.
#[must_use]
pub fn bot_seed(game_seed: u64) -> u64 {
    splitmix64(game_seed ^ 0x426F_7453_6565_6421)
}

/// A tick-time histogram ([`TIMING_BUCKET_NS`] buckets up to
/// [`TIMING_RANGE_NS`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TickHistogram {
    buckets: Vec<u64>,
    count: u64,
    max_ns: u64,
}

impl Default for TickHistogram {
    fn default() -> Self {
        Self::new()
    }
}

impl TickHistogram {
    /// An empty histogram.
    #[must_use]
    pub fn new() -> Self {
        Self {
            buckets: vec![0; (TIMING_RANGE_NS / TIMING_BUCKET_NS) as usize + 1],
            count: 0,
            max_ns: 0,
        }
    }

    /// Records one tick of `ns` nanoseconds.
    pub fn record(&mut self, ns: u64) {
        let i = ((ns / TIMING_BUCKET_NS) as usize).min(self.buckets.len() - 1);
        self.buckets[i] += 1;
        self.count += 1;
        self.max_ns = self.max_ns.max(ns);
    }

    /// Adds `o`'s samples.
    pub fn merge(&mut self, o: &TickHistogram) {
        for (a, b) in self.buckets.iter_mut().zip(&o.buckets) {
            *a += b;
        }
        self.count += o.count;
        self.max_ns = self.max_ns.max(o.max_ns);
    }

    /// Samples recorded.
    #[must_use]
    pub fn count(&self) -> u64 {
        self.count
    }

    /// Longest sample, ns.
    #[must_use]
    pub fn max_ns(&self) -> u64 {
        self.max_ns
    }

    /// The nearest-rank `q` quantile, ns: the upper edge of the bucket
    /// holding it (capped by the maximum; the maximum itself for the
    /// overflow bucket); 0 when empty.
    #[must_use]
    pub fn quantile_ns(&self, q: f64) -> u64 {
        if self.count == 0 {
            return 0;
        }
        let rank = ((q * self.count as f64).ceil() as u64).clamp(1, self.count);
        let mut seen = 0u64;
        for (i, &n) in self.buckets.iter().enumerate() {
            seen += n;
            if seen >= rank {
                if i + 1 == self.buckets.len() {
                    // The overflow bucket: only the maximum is known.
                    return self.max_ns;
                }
                return ((i as u64 + 1) * TIMING_BUCKET_NS).min(self.max_ns);
            }
        }
        self.max_ns
    }
}

/// The [`FindingKind::TickBudget`] finding when the 99.9th-percentile tick
/// time in `hist` exceeds `budget_ms`; `None` for an empty histogram or a
/// tick time within budget. A pure comparison, kept apart from the timing
/// measurement.
#[must_use]
pub fn tick_budget_finding(hist: &TickHistogram, budget_ms: f64) -> Option<Finding> {
    if hist.count() == 0 {
        return None;
    }
    let p999_us = hist.quantile_ns(0.999) as f64 / 1000.0;
    if p999_us <= budget_ms * 1000.0 {
        return None;
    }
    Some(Finding {
        kind: FindingKind::TickBudget,
        subject: "tick p99.9".to_owned(),
        game: SOAK_WIDE,
        tick: 0,
        detail: format!(
            "99.9th percentile tick time {p999_us:.1} µs exceeds the {budget_ms:.3} ms budget ({} ticks measured)",
            hist.count()
        ),
    })
}

/// One finished game, before merging.
#[derive(Clone, Debug)]
struct GameResult {
    summary: GameSummary,
    continuation: Option<Continuation>,
    outcome: GameOutcome,
    bot: BotStats,
    table_hash: u64,
    /// The game's bot operations, when it was selected for recording.
    recording: Option<GameRecording>,
}

/// Shared reference-table convention. Read by name because tables assign
/// different key indices. Do not assume an absent key is a zero.
fn progress(sim: &Simulation) -> Option<[i64; 3]> {
    let value = |name| {
        sim.ids()
            .get(pin_assets::IdKind::PersistKey, name)
            .map(|key| sim.persist(key))
    };
    Some([value("games_played")?, value("ball")?, value("game_state")?])
}

/// A final drain can fall inside the last idle window. Only recognize
/// a newly recorded, terminal game (OVER = 2), never an inter-ball pause.
fn completed_at_limit(
    before: Option<[i64; 3]>,
    after: Option<[i64; 3]>,
    seen_ball: bool,
    empty: bool,
    faulted: bool,
) -> bool {
    let (Some([games, 0, 0]), Some([finished, 0, 2])) = (before, after) else {
        return false;
    };
    seen_ball && empty && !faulted && games >= 0 && games.checked_add(1) == Some(finished)
}

/// Whether a game ends after `ticks` consecutive ticks in which every ball on
/// the table was reported stuck.
fn stuck_for_good(ticks: u64, play_on: bool) -> bool {
    ticks >= if play_on { STUCK_END_TICKS } else { 1 }
}

/// Plays game `game` of the soak, reporting the bot's operations to `sink`
/// (`()` for none).
fn play_game<S: GameOpSink>(
    bundle: &BundleSnapshot,
    info: &TableInfo,
    cfg: &SoakConfig,
    game: u32,
    hist: &mut TickHistogram,
    sink: &mut S,
) -> Result<GameResult, SimError> {
    let seed = game_seed(cfg.seed, game);
    let mut sim = Simulation::load_snapshot(bundle, SimConfig { seed, ..cfg.sim })?;
    let mut bot = Bot::new(bot_seed(seed), cfg.skill)
        .with_table(info)
        .with_config(cfg.bot);
    let mut mon = GameMonitor::new(info, &sim, game, cfg.stuck_ticks)
        .with_endless_ticks(cfg.endless_ball_ticks);
    mon.observe(&sim);
    let mut idle = 0u64;
    let before = progress(&sim);
    let mut end = GameEnd::MaxTicks;
    let mut checkpoint = None;
    let mut all_stuck = 0u64;
    while sim.tick() < cfg.max_game_ticks {
        bot.tick_recorded(&mut sim, sink);
        if cfg.measure_timing {
            let t0 = Instant::now();
            sim.advance(1);
            hist.record(u64::try_from(t0.elapsed().as_nanos()).unwrap_or(u64::MAX));
        } else {
            sim.advance(1);
        }
        mon.observe(&sim);
        if cfg.max_game_ticks > CHECKPOINT_TICK && sim.tick() == CHECKPOINT_TICK {
            checkpoint = Some((sim.state_hash(), u64::from(sim.counters().balls_drained)));
        }
        if sim.balls_in_play() == 0 {
            idle += 1;
        } else {
            idle = 0;
        }
        if bot.seen_ball() && sim.balls_in_play() == 0 && idle >= cfg.idle_end_ticks {
            end = GameEnd::GameOver;
            break;
        }
        if !bot.seen_ball() && sim.balls_in_play() == 0 && sim.tick() >= cfg.start_timeout_ticks {
            end = GameEnd::NoBall;
            break;
        }
        all_stuck = if mon.all_balls_stuck() {
            all_stuck + 1
        } else {
            0
        };
        if stuck_for_good(all_stuck, cfg.play_on_stuck) {
            end = GameEnd::Stuck;
            break;
        }
    }
    if end == GameEnd::MaxTicks {
        // Preserve the hard tick limit, monitor results and replay hash.
        if completed_at_limit(
            before,
            progress(&sim),
            bot.seen_ball(),
            sim.balls_in_play() == 0,
            sim.script_faulted(),
        ) {
            end = GameEnd::GameOver;
        } else {
            mon.end_at_cap(&sim);
        }
    }
    let mut outcome = mon.finish(&sim);
    if end == GameEnd::NoBall {
        outcome.findings.push(Finding {
            kind: FindingKind::NoBall,
            subject: "game start".to_owned(),
            game,
            tick: sim.tick(),
            detail: format!(
                "no ball appeared within the {} tick start timeout",
                cfg.start_timeout_ticks
            ),
        });
    }
    let state_hash = sim.state_hash();
    let continuation = checkpoint.filter(|_| sim.tick() > CHECKPOINT_TICK).map(
        |(checkpoint_hash, prior_drains)| Continuation {
            game,
            checkpoint_tick: CHECKPOINT_TICK,
            checkpoint_hash,
            prior_drains,
            max_ball_ms: outcome
                .ball_times_ms
                .iter()
                .chain(&outcome.censored_ball_times_ms)
                .copied()
                .max()
                .unwrap_or(0) as u64,
            end_tick: sim.tick(),
            end_hash: state_hash,
        },
    );
    Ok(GameResult {
        continuation,
        summary: GameSummary {
            game,
            seed,
            ticks: sim.tick(),
            end,
            state_hash,
            score: sim.score(0),
            balls: outcome.ball_times_ms.len() as u32,
        },
        outcome,
        bot: bot.stats(),
        table_hash: sim.table_hash(),
        recording: None,
    })
}

/// Plays game `game`, recording its bot operations when `record` (sorted
/// ascending) selects it.
fn play_selected(
    bundle: &BundleSnapshot,
    info: &TableInfo,
    cfg: &SoakConfig,
    game: u32,
    hist: &mut TickHistogram,
    record: &[u32],
) -> Result<GameResult, SimError> {
    if record.binary_search(&game).is_err() {
        return play_game(bundle, info, cfg, game, hist, &mut ());
    }
    let mut rec = GameRecording::default();
    let mut r = play_game(bundle, info, cfg, game, hist, &mut rec)?;
    rec.seed = r.summary.seed;
    rec.session = cfg.sim.session;
    rec.table_hash = r.table_hash;
    rec.ticks = r.summary.ticks;
    r.recording = Some(rec);
    Ok(r)
}

/// Plays only game `game` of the soak `cfg` describes, exactly as
/// [`run_soak`] plays it (same seeds, same monitor), on the calling thread
/// without tick timing; returns its summary and outcome. For reproducing
/// one game of a large soak.
///
/// # Errors
/// The [`SimError`] of a bundle or table that does not load.
pub fn play_soak_game(
    bundle: &Path,
    cfg: &SoakConfig,
    game: u32,
) -> Result<(GameSummary, GameOutcome), SimError> {
    let bundle = &BundleSnapshot::capture(bundle)?;
    let info = TableInfo::from_vfs(bundle.vfs())?;
    let cfg = SoakConfig {
        measure_timing: false,
        ..*cfg
    };
    let mut hist = TickHistogram::new();
    let r = play_game(bundle, &info, &cfg, game, &mut hist, &mut ())?;
    Ok((r.summary, r.outcome))
}

/// A soak with recorded games ([`run_soak_recording`]).
#[derive(Clone, Debug)]
pub struct RecordedSoak {
    /// The soak report, identical to [`run_soak`]'s for the same `cfg`
    /// (apart from the wall-clock [`Timing`] section).
    pub report: SoakReport,
    /// `(game index, recording)` of every selected game, ascending by game.
    pub recordings: Vec<(u32, GameRecording)>,
}

/// Why [`run_soak_recording`] failed.
#[derive(Clone, Debug, PartialEq)]
pub enum RecordSoakError {
    /// The selection or the configuration cannot be recorded (an index not
    /// below `cfg.games`, indices not strictly ascending, non-default
    /// script limits, or a tick limit above [`MAX_TICKS`]); nothing ran.
    Selection(String),
    /// The soak itself failed ([`run_soak`]'s errors).
    Sim(SimError),
}

impl core::fmt::Display for RecordSoakError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            RecordSoakError::Selection(m) => write!(f, "cannot record games: {m}"),
            RecordSoakError::Sim(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for RecordSoakError {}

impl From<SimError> for RecordSoakError {
    fn from(e: SimError) -> Self {
        RecordSoakError::Sim(e)
    }
}

/// Checks that the games `record` of the soak `cfg` can be recorded:
/// `record` strictly ascending with every index below `cfg.games`,
/// `cfg.sim` with [`SimConfig::default`]'s script limits (a recording
/// stores the seed and session but omits limits) and
/// `cfg.max_game_ticks` at most [`MAX_TICKS`].
///
/// # Errors
/// [`RecordSoakError::Selection`] naming the problem.
pub fn check_record_selection(cfg: &SoakConfig, record: &[u32]) -> Result<(), RecordSoakError> {
    let bad = |m: String| Err(RecordSoakError::Selection(m));
    if let Some(&g) = record.iter().find(|&&g| g >= cfg.games) {
        return bad(format!(
            "game {g} is not below the soak's {} games",
            cfg.games
        ));
    }
    if record.windows(2).any(|w| w[0] >= w[1]) {
        return bad("game indices must be strictly ascending".into());
    }
    let default = SimConfig::default();
    if cfg.sim.lua != default.lua || cfg.sim.wasm != default.wasm {
        return bad(
            "the soak runs with non-default script limits; a recorded game replays with the \
             defaults"
                .into(),
        );
    }
    if cfg.max_game_ticks > MAX_TICKS {
        return bad(format!(
            "a game may run {} ticks, more than a recording holds ({MAX_TICKS})",
            cfg.max_game_ticks
        ));
    }
    Ok(())
}

/// [`run_soak`], also recording the bot operations of the games `record`
/// (strictly ascending indices below `cfg.games`) as [`GameRecording`]s.
/// The report is the one [`run_soak`] gives; the recordings depend only on
/// the soak seed, session, skill, bot settings and game index, not on the thread
/// count. Each recording's `seed`, `table_hash` and `ticks` are the game's
/// [`GameSummary`] values.
///
/// # Errors
/// [`check_record_selection`]'s errors (before anything runs), and
/// [`run_soak`]'s as [`RecordSoakError::Sim`].
pub fn run_soak_recording(
    bundle: &Path,
    cfg: &SoakConfig,
    record: &[u32],
) -> Result<RecordedSoak, RecordSoakError> {
    check_record_selection(cfg, record)?;
    let (report, recordings) = soak(bundle, cfg, record)?;
    Ok(RecordedSoak { report, recordings })
}

type WorkerOut = (Vec<(u32, Result<GameResult, SimError>)>, TickHistogram);

/// Plays `cfg.games` seeded bot games on `bundle` and reports soundness and
/// coverage (see the [module docs](self) and [`SoakReport`]).
///
/// # Errors
/// The first (by game index) [`SimError`] of a game whose bundle does not
/// load, or the table-info load error; a worker thread that cannot start or
/// panics is [`SimError::Build`].
pub fn run_soak(bundle: &Path, cfg: &SoakConfig) -> Result<SoakReport, SimError> {
    soak(bundle, cfg, &[]).map(|(report, _)| report)
}

/// The soak of [`run_soak`], recording the games in `record` (sorted).
fn soak(
    bundle: &Path,
    cfg: &SoakConfig,
    record: &[u32],
) -> Result<(SoakReport, Vec<(u32, GameRecording)>), SimError> {
    let wall = Instant::now();
    let bundle = &BundleSnapshot::capture(bundle)?;
    let info = TableInfo::from_vfs(bundle.vfs())?;
    let games = cfg.games;
    let threads = cfg.threads.max(1).min(games.max(1) as usize);
    let next = AtomicU32::new(0);

    let outs: Vec<Result<WorkerOut, SimError>> = std::thread::scope(|s| {
        let mut handles = Vec::with_capacity(threads);
        for w in 0..threads {
            let (info, next) = (&info, &next);
            let h = std::thread::Builder::new()
                .name(format!("soak-{w}"))
                .stack_size(SIM_THREAD_STACK_BYTES)
                .spawn_scoped(s, move || {
                    let mut hist = TickHistogram::new();
                    let mut done = Vec::new();
                    loop {
                        let g = next.fetch_add(1, Ordering::Relaxed);
                        if g >= games {
                            break;
                        }
                        let r = play_selected(bundle, info, cfg, g, &mut hist, record);
                        let failed = r.is_err();
                        done.push((g, r));
                        if failed {
                            break;
                        }
                    }
                    (done, hist)
                });
            handles.push(h);
        }
        handles
            .into_iter()
            .map(|h| match h {
                Ok(j) => j
                    .join()
                    .map_err(|_| SimError::Build("a soak worker panicked".into())),
                Err(e) => Err(SimError::Build(format!("cannot start a soak worker: {e}"))),
            })
            .collect()
    });

    let mut hist = TickHistogram::new();
    let mut results: Vec<Option<Result<GameResult, SimError>>> = (0..games).map(|_| None).collect();
    for out in outs {
        let (done, h) = out?;
        hist.merge(&h);
        for (g, r) in done {
            results[g as usize] = Some(r);
        }
    }
    let mut played = Vec::with_capacity(games as usize);
    let mut recordings = Vec::with_capacity(record.len());
    for r in results {
        match r {
            Some(Ok(mut g)) => {
                if let Some(rec) = g.recording.take() {
                    recordings.push((g.summary.game, rec));
                }
                played.push(g);
            }
            Some(Err(e)) => return Err(e),
            // Only after another game's error stopped its worker.
            None => {}
        }
    }
    if played.len() != games as usize {
        return Err(SimError::Build("a soak game did not run".into()));
    }
    let wall_s = wall.elapsed().as_secs_f64();
    Ok((
        merge(&info, cfg, threads, played, &hist, wall_s),
        recordings,
    ))
}

fn merge(
    info: &TableInfo,
    cfg: &SoakConfig,
    threads: usize,
    played: Vec<GameResult>,
    hist: &TickHistogram,
    wall_s: f64,
) -> SoakReport {
    let cov: Vec<&super::table::SwitchInfo> = info.coverage_switches().collect();
    let mut switch_hits = vec![0u64; cov.len()];
    let mut shot_counts = vec![0u64; info.shots.len()];
    let mut mode_starts = vec![0u64; info.modes.len()];
    let mut findings: Vec<Finding> = Vec::new();
    let mut ball_times = Vec::new();
    let mut censored = 0u64;
    let mut scores = Vec::with_capacity(played.len());
    let mut counters = CounterTotals::default();
    let mut bot = BotStats::default();
    let mut game_list = Vec::with_capacity(played.len());
    let mut continuations = Vec::new();
    let mut table_hash = 0;
    for g in played {
        for (a, b) in switch_hits.iter_mut().zip(&g.outcome.switch_hits) {
            *a += b;
        }
        for (a, b) in shot_counts.iter_mut().zip(&g.outcome.shot_counts) {
            *a += b;
        }
        for (a, b) in mode_starts.iter_mut().zip(&g.outcome.mode_starts) {
            *a += b;
        }
        findings.extend(g.outcome.findings);
        ball_times.extend(g.outcome.ball_times_ms);
        censored += g.outcome.censored_ball_times_ms.len() as u64;
        ball_times.extend(g.outcome.censored_ball_times_ms);
        scores.push(g.summary.score.unwrap_or(0));
        counters.add(&g.outcome.counters);
        bot.add(&g.bot);
        table_hash = g.table_hash;
        continuations.extend(g.continuation);
        game_list.push(g.summary);
    }
    let games = game_list.len();
    let wide = |kind, subject: &str, detail: String| Finding {
        kind,
        subject: subject.to_owned(),
        game: SOAK_WIDE,
        tick: 0,
        detail,
    };
    for (s, &n) in cov.iter().zip(&switch_hits) {
        if n == 0 {
            findings.push(wide(
                FindingKind::UnreachableSwitch,
                &s.name,
                format!("switch {} was never hit in {games} games", s.name),
            ));
        }
    }
    for (s, &n) in info.shots.iter().zip(&shot_counts) {
        if n == 0 {
            let seq: Vec<&str> = s
                .sequence
                .iter()
                .map(|&id| info.switch_name(id).unwrap_or("?"))
                .collect();
            findings.push(wide(
                FindingKind::ShotCoverage,
                &s.name,
                format!(
                    "shot {} ({} within {} ms) was never completed in {games} games",
                    s.name,
                    seq.join(" -> "),
                    s.window_ticks
                ),
            ));
        }
    }
    for (m, &n) in info.modes.iter().zip(&mode_starts) {
        if n == 0 {
            let why = if m.persist_key.is_some() {
                String::new()
            } else {
                format!(
                    "; the table declares no persist key {MODE_PERSIST_PREFIX}{} to observe its start through",
                    m.name
                )
            };
            findings.push(wide(
                FindingKind::ModeCoverage,
                &m.name,
                format!(
                    "mode {} (start scene {}) was never observed started in {games} games{why}",
                    m.name, m.start_scene
                ),
            ));
        }
    }

    let ticks: u64 = game_list.iter().map(|g| g.ticks).sum();
    let us = |ns: u64| ns as f64 / 1000.0;
    let p999 = hist.quantile_ns(0.999);
    let mut timing = Timing {
        threads,
        measured: cfg.measure_timing,
        ticks_measured: hist.count(),
        wall_s,
        games_per_s: if wall_s > 0.0 {
            games as f64 / wall_s
        } else {
            0.0
        },
        ticks_per_s: if wall_s > 0.0 {
            ticks as f64 / wall_s
        } else {
            0.0
        },
        tick_p50_us: us(hist.quantile_ns(0.5)),
        tick_p99_us: us(hist.quantile_ns(0.99)),
        tick_p999_us: us(p999),
        tick_max_us: us(hist.max_ns()),
        budget_ms: cfg.tick_budget_ms,
        budget_checked: cfg.check_tick_budget && cfg.measure_timing,
        findings: Vec::new(),
    };
    if timing.budget_checked
        && let Some(f) = tick_budget_finding(hist, cfg.tick_budget_ms)
    {
        timing.findings.push(f);
    }

    SoakReport {
        table_id: info.table_id.clone(),
        table_hash,
        games: cfg.games,
        seed: cfg.seed,
        skill: cfg.skill,
        max_game_ticks: cfg.max_game_ticks,
        findings,
        switches: cov
            .iter()
            .zip(&switch_hits)
            .map(|(s, &hits)| SwitchCount {
                name: s.name.clone(),
                hits,
            })
            .collect(),
        shots: info
            .shots
            .iter()
            .zip(&shot_counts)
            .map(|(s, &count)| ShotCount {
                name: s.name.clone(),
                count,
            })
            .collect(),
        modes: info
            .modes
            .iter()
            .zip(&mode_starts)
            .map(|(m, &starts)| ModeCount {
                name: m.name.clone(),
                starts,
                observable: m.persist_key.is_some(),
            })
            .collect(),
        ball_time_ms: Distribution::of(&ball_times),
        ball_time_censored: censored,
        game_score: Distribution::of(&scores),
        counters,
        bot,
        game_list,
        continuations,
        timing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue #651 requirements 1 and 4: with play_on_stuck a game whose balls
    /// are never freed still ends, after longer than a return takes.
    #[test]
    fn a_game_that_cannot_go_on_ends() {
        use crate::ball_search::{RETURN_SPACING_TICKS, RETURN_TICKS};
        assert!(!stuck_for_good(0, false) && stuck_for_good(1, false));
        assert!(!stuck_for_good(STUCK_END_TICKS - 1, true));
        assert!(stuck_for_good(STUCK_END_TICKS, true));
        const { assert!(STUCK_END_TICKS > RETURN_TICKS + RETURN_SPACING_TICKS) };
    }

    #[test]
    fn terminal_rules_can_confirm_a_final_drain_inside_the_idle_window() {
        let start = Some([0, 0, 0]);
        let end = Some([1, 0, 2]);
        assert!(completed_at_limit(start, end, true, true, false));
        for pending in [
            None,
            Some([0, 0, 2]),
            Some([1, 3, 2]),
            Some([1, 0, 1]),
            Some([1, 0, 0]),
        ] {
            assert!(!completed_at_limit(start, pending, true, true, false));
        }
        assert!(!completed_at_limit(None, end, true, true, false));
        assert!(!completed_at_limit(start, end, false, true, false));
        assert!(!completed_at_limit(start, end, true, false, false));
        assert!(!completed_at_limit(start, end, true, true, true));
    }

    #[test]
    fn seeds_are_fixed_hashes() {
        assert_eq!(game_seed(1, 0), game_seed(1, 0));
        assert_ne!(game_seed(1, 0), game_seed(1, 1));
        assert_ne!(game_seed(1, 0), game_seed(2, 0));
        assert_ne!(bot_seed(5), 5);
        // SplitMix64 reference value for input 0.
        assert_eq!(splitmix64(0), 0xE220_A839_7B1D_CDAF);
    }

    #[test]
    fn tick_budget_finding_is_a_pure_comparison() {
        let empty = TickHistogram::new();
        assert!(tick_budget_finding(&empty, 0.0).is_none());
        let mut h = TickHistogram::new();
        h.record(150);
        let f = tick_budget_finding(&h, 0.0).expect("over a zero budget");
        assert_eq!(f.kind, FindingKind::TickBudget);
        assert_eq!(f.game, SOAK_WIDE);
        assert!(tick_budget_finding(&h, 1.0).is_none());
    }

    #[test]
    fn histogram_quantiles() {
        let mut h = TickHistogram::new();
        assert_eq!(h.quantile_ns(0.5), 0);
        for ns in [150, 250, 950, 20_000_000] {
            h.record(ns);
        }
        assert_eq!(h.count(), 4);
        assert_eq!(h.quantile_ns(0.25), 200);
        assert_eq!(h.quantile_ns(0.5), 300);
        assert_eq!(h.quantile_ns(0.75), 1000);
        assert_eq!(h.quantile_ns(1.0), 20_000_000);
        let mut g = TickHistogram::default();
        g.record(50);
        g.merge(&h);
        assert_eq!(g.count(), 5);
        assert_eq!(g.max_ns(), 20_000_000);
        assert_eq!(g.quantile_ns(0.0), 100);
    }
}
