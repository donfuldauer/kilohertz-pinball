//! Black-box spec tests of issue #651 (KP-270), the ball search, on the real
//! Sky Deck table: every recorded resting place returns to play without
//! input, a running game, Night Overdrive, tilt and the ball save are not
//! disturbed, and play without a resting ball is bit-identical.
//!
//! Only the public `pin_sim` API is used. Simulated time only.

mod sky_deck_support;

use pin_core::snapshot::BallState;
use pin_sim::autoplay::{Bot, SkillLevel, TableInfo, bot_seed, game_seed};
use pin_sim::ball_search::RETURN_TICKS;
use pin_sim::load::BundleSnapshot;
use pin_sim::{BallHandle, SimConfig, Simulation};
use sky_deck_support::{
    balls_of, drain, healthy, hit, is_uv, key, load_seeded, mm, on_big_stack, only_ball, press,
    sky_deck_bundle, start_game,
};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

const STEEL: &str = "standard_steel";
const GLO: &str = "uv_globall";
const PROFILES: [&str; 2] = [STEEL, GLO];

/// Seeded cases per place.
const CASES: usize = 300;
/// Every placed ball is back in play by this tick.
const LIMIT_TICKS: u64 = 60_000;
/// A ball that stays this long in the shooter lane waits there.
const LANE_TICKS: u64 = 500;
/// Persist index of `ball_saves` (`table.toml` `[persist] keys`).
const BALL_SAVES: u16 = 8;

/// The Sky Deck bundle, captured once; every trial loads from this copy.
fn snapshot() -> &'static BundleSnapshot {
    static SNAP: OnceLock<BundleSnapshot> = OnceLock::new();
    SNAP.get_or_init(|| {
        on_big_stack(|| BundleSnapshot::capture(sky_deck_bundle()).expect("capture bundle"))
    })
}

fn load(seed: u64) -> Simulation {
    let cfg = SimConfig {
        seed,
        ..SimConfig::default()
    };
    Simulation::load_snapshot(snapshot(), cfg).expect("load bundle")
}

/// SplitMix64.
fn mix(mut z: u64) -> u64 {
    z = z.wrapping_add(0x9E37_79B9_7F4A_7C15);
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// A seeded offset of at most 1 mm, mm.
fn offset(place: usize, case: usize, ball: usize) -> [f32; 2] {
    let mut s = mix(mix(place as u64) ^ mix((case as u64) << 8) ^ ball as u64);
    let mut unit = || {
        s = mix(s);
        (s >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
    };
    loop {
        let (x, y) = (unit(), unit());
        if x * x + y * y <= 1.0 {
            return [x, y];
        }
    }
}

/// `f(0..n)` on worker threads with 8 MiB stacks, results in index order.
fn parallel<T: Send>(n: usize, threads: usize, f: impl Fn(usize) -> T + Sync) -> Vec<T> {
    let next = AtomicUsize::new(0);
    let out: Mutex<Vec<Option<T>>> = Mutex::new((0..n).map(|_| None).collect());
    std::thread::scope(|s| {
        for _ in 0..threads {
            std::thread::Builder::new()
                .stack_size(8 << 20)
                .spawn_scoped(s, || {
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        if i >= n {
                            break;
                        }
                        let r = f(i);
                        out.lock().expect("no worker panicked")[i] = Some(r);
                    }
                })
                .expect("spawn worker");
        }
    });
    out.into_inner()
        .expect("no worker panicked")
        .into_iter()
        .map(|r| r.expect("every case ran"))
        .collect()
}

fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().min(8))
}

/// The heavy tests run one after another; each uses every worker thread.
fn heavy() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------- 1

/// A recorded resting place: number, layer, ball centre height and ball
/// positions, mm.
type Place = (usize, u8, f32, &'static [[f32; 2]]);

/// What one placed case did.
#[derive(Clone, Debug, PartialEq)]
struct Case {
    /// The tick at which every ball had drained or waited in the lane.
    decided: Option<u64>,
    /// Balls that drained, and balls that wait in the shooter lane.
    drained: usize,
    waiting: usize,
    /// The search's counters.
    pulses: u32,
    freed: u32,
    returned: u32,
    escaped: u32,
    state_hash: u64,
}

impl Case {
    /// Whether the search had to act on a resting ball.
    fn needed(&self) -> bool {
        self.pulses > 0 || self.freed > 0 || self.returned > 0
    }
}

fn run_case(place: Place, case: usize) -> Case {
    let (number, layer, z, balls) = place;
    let mut s = load(mix(number as u64) ^ mix(1_000 + case as u64));
    let placed: Vec<BallHandle> = balls
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let o = offset(number, case, i);
            let at = [(p[0] + o[0]) * 1.0e-3, (p[1] + o[1]) * 1.0e-3, z * 1.0e-3];
            // Two balls cycle the four steel / glo pairings.
            let profile = PROFILES[(case >> i) & 1];
            s.spawn_ball_on_layer(profile, layer, at, [0.0; 3])
                .expect("spawn")
        })
        .collect();
    let mut lane = vec![0u64; placed.len()];
    let mut decided = None;
    while s.tick() < LIMIT_TICKS && decided.is_none() {
        s.advance(1);
        for (n, &h) in lane.iter_mut().zip(&placed) {
            *n = match s.ball(h) {
                Some(b) if in_lane(&b) => *n + 1,
                _ => 0,
            };
        }
        if placed
            .iter()
            .zip(&lane)
            .all(|(&h, &n)| s.ball(h).is_none() || n >= LANE_TICKS)
        {
            decided = Some(s.tick());
        }
    }
    let c = s.counters();
    Case {
        decided,
        drained: placed.iter().filter(|&&h| s.ball(h).is_none()).count(),
        waiting: lane.iter().filter(|&&n| n >= LANE_TICKS).count(),
        pulses: c.ball_search_pulses,
        freed: c.balls_freed,
        returned: c.balls_returned,
        escaped: c.balls_escaped,
        state_hash: s.state_hash(),
    }
}

/// Whether the ball lies in the shooter lane, at or below the exit.
fn in_lane(b: &BallState) -> bool {
    b.layer == 0 && (b.position_m[0] - 0.492).abs() <= 0.0135 && b.position_m[1] < 0.190
}

fn check_place(place: Place) {
    let _one_at_a_time = heavy();
    snapshot();
    let cases = parallel(CASES, threads(), |c| run_case(place, c));
    let needed = cases.iter().filter(|c| c.needed()).count();
    let count = |f: &dyn Fn(&Case) -> bool| cases.iter().filter(|c| f(c)).count();
    eprintln!(
        "P{}: {} of {CASES} back in play; needed the search {needed} (returned {}, freed \
         without a return {}, pulsed {}); latest decided {:?}",
        place.0,
        count(&|c| c.decided.is_some()),
        count(&|c| c.returned > 0),
        count(&|c| c.returned == 0 && c.freed > 0),
        count(&|c| c.pulses > 0),
        cases.iter().filter_map(|c| c.decided).max(),
    );
    let bad: Vec<(usize, &Case)> = cases
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            c.decided.is_none() || c.escaped > 0 || c.drained + c.waiting != place.3.len()
        })
        .collect();
    assert!(
        bad.is_empty(),
        "P{}: {} of {CASES} cases not back in play by tick {LIMIT_TICKS}; first {:?}",
        place.0,
        bad.len(),
        &bad[..bad.len().min(5)]
    );
    assert!(needed > 0, "P{}: vacuous, no case came to rest", place.0);
}

const P4: [f32; 2] = [368.0, 737.0];
const P9: [f32; 2] = [75.4, 347.3];

/// Requirement 1 and the acceptance criterion, place P1.
#[test]
fn place_1_always_returns_to_play() {
    check_place((1, 0, 13.5, &[[425.2, 701.0], [404.8, 683.4]]));
}

/// Requirement 1 and the acceptance criterion, place P2.
#[test]
fn place_2_always_returns_to_play() {
    check_place((2, 0, 13.5, &[[395.4, 692.9], [422.3, 690.6]]));
}

/// Requirement 1 and the acceptance criterion, place P3.
#[test]
fn place_3_always_returns_to_play() {
    check_place((3, 0, 13.5, &[[400.0, 689.0], [425.0, 699.0]]));
}

/// Requirement 1 and the acceptance criterion, place P4 (one ball).
#[test]
fn place_4_always_returns_to_play() {
    check_place((4, 0, 13.5, &[P4]));
}

/// Requirement 1 and the acceptance criterion, place P5 (upper deck).
#[test]
fn place_5_always_returns_to_play() {
    check_place((5, 1, 78.5, &[[192.0, 943.0], [171.0, 960.0]]));
}

/// Requirement 1 and the acceptance criterion, place P6.
#[test]
fn place_6_always_returns_to_play() {
    check_place((6, 0, 13.5, &[[441.0, 713.0], [456.0, 736.0]]));
}

/// Requirement 1 and the acceptance criterion, place P7.
#[test]
fn place_7_always_returns_to_play() {
    check_place((7, 0, 13.5, &[[65.17, 343.13], [45.85, 361.99]]));
}

/// Requirement 1 and the acceptance criterion, place P8.
#[test]
fn place_8_always_returns_to_play() {
    check_place((8, 0, 13.5, &[[59.0, 342.0], [46.0, 365.0]]));
}

/// Requirement 1 and the acceptance criterion, place P9 (one ball).
#[test]
fn place_9_always_returns_to_play() {
    check_place((9, 0, 13.5, &[P9]));
}

/// Requirement 3: a case gives the same result on one thread and on several.
#[test]
fn cases_do_not_depend_on_the_thread_order() {
    let _one_at_a_time = heavy();
    snapshot();
    let place: Place = (4, 0, 13.5, &[P4]);
    let one = parallel(12, 1, |c| run_case(place, c));
    let many = parallel(12, 4, |c| run_case(place, c));
    assert_eq!(one, many);
}

// ---------------------------------------------------------------- 2..5

fn trough_hits(s: &Simulation) -> (u32, u32) {
    (
        s.switch_hits("trough_1").unwrap(),
        s.switch_hits("trough_2").unwrap(),
    )
}

/// What a return must not change in a running game: score, `ball`,
/// `game_state`, `mode:night_overdrive`, `ball_saves`, balls in play and
/// trough hits.
fn rules_state(s: &Simulation) -> (Option<i64>, [i64; 4], usize, (u32, u32)) {
    (
        s.score(0),
        [key::BALL, key::STATE, key::MODE, BALL_SAVES].map(|k| s.persist(k)),
        s.balls_in_play(),
        trough_hits(s),
    )
}

/// Puts ball `h` to rest at `p` mm on the main deck.
fn place_at(s: &mut Simulation, h: BallHandle, p: [f32; 2]) {
    let b = BallState {
        position_m: mm(p[0], p[1]),
        velocity_m_s: [0.0; 3],
        angular_velocity_rad_s: [0.0; 3],
        layer: 0,
        ..s.ball(h).expect("the ball to place")
    };
    assert!(s.set_ball_state(h, &b));
}

/// Keeps ball `h` at rest at `p` until the search returns it, with the
/// rules' state unchanged throughout, and lets it settle on the plunger.
fn rest_until_returned(s: &mut Simulation, h: BallHandle, p: [f32; 2]) {
    let before = rules_state(s);
    let profile = s.ball(h).unwrap().profile;
    let returned = s.counters().balls_returned;
    let mut t = 0;
    while s.counters().balls_returned == returned {
        t += 1;
        assert!(t <= RETURN_TICKS + 2, "not returned: {:?}", s.counters());
        place_at(s, h, p);
        s.advance(1);
        assert_eq!(rules_state(s), before, "tick {t} of the rest");
    }
    for t in 1..=1_500 {
        s.advance(1);
        assert_eq!(rules_state(s), before, "tick {t} after the return");
    }
    let b = s.ball(h).expect("the ball keeps its handle");
    assert_eq!(b.profile, profile);
    assert!(in_lane(&b), "waits in the lane: {b:?}");
    assert_eq!(s.counters().balls_returned, returned + 1);
}

/// Presses launch and waits until the ball is in play.
fn launch(s: &mut Simulation, h: BallHandle) {
    let lane = s.switch_hits("shooter_lane").unwrap();
    press(s, "launch", 5);
    for _ in 0..3_000 {
        s.advance(1);
        if s.ball(h).is_some_and(|b| b.position_m[1] > 0.6) {
            assert!(s.switch_hits("shooter_lane").unwrap() > lane);
            return;
        }
    }
    panic!("the launch button did not put the ball back into play");
}

/// A running game with the ball still on the plunger, search on or off.
fn new_game(seed: u64, search: bool) -> (Simulation, BallHandle) {
    let mut s = load(seed);
    s.set_ball_search(search);
    s.advance(10);
    start_game(&mut s);
    let h = only_ball(&s);
    (s, h)
}

/// Requirement 2, in a running game: a return changes neither the score, the
/// ball number, the game state, the mode nor the balls in play, and the
/// rules see no drain. The launch button puts the ball back into play and
/// the ball still counts as the same ball.
///
/// A ball at P9 touches the left sling, which scores by itself in a running
/// game, so there "unchanged" means: as in the same game without the search,
/// tick by tick. P4 touches nothing and is also held to its first state.
#[test]
fn a_running_game_goes_on_after_a_return() {
    on_big_stack(|| {
        for p in [P4, P9] {
            let ((mut s, h), (mut off, h_off)) = (new_game(1, true), new_game(1, false));
            let first = rules_state(&s);
            for t in 1..=RETURN_TICKS + 2 {
                place_at(&mut s, h, p);
                place_at(&mut off, h_off, p);
                s.advance(1);
                off.advance(1);
                assert_eq!(rules_state(&s), rules_state(&off), "{p:?}: tick {t}");
                if p == P4 {
                    assert_eq!(rules_state(&s), first, "{p:?}: tick {t}");
                }
                if s.counters().balls_returned > 0 {
                    break;
                }
            }
            let c = s.counters();
            eprintln!("{p:?}: {c:?}, score {:?}", s.score(0));
            assert_eq!(c.balls_returned, 1, "{p:?}: not returned");
            assert!(c.ball_search_pulses > 0, "{p:?}: the coils were tried");
            let at_return = rules_state(&s);
            for t in 1..=1_500 {
                s.advance(1);
                assert_eq!(rules_state(&s), at_return, "{p:?}: {t} after the return");
            }
            launch(&mut s, h);
            assert_eq!(s.persist(key::BALL), 1);
            drain(&mut s, h);
            s.advance(5);
            healthy(&s);
        }
    });
}

/// Requirement 2, the same with nothing holding the ball down: a ball that
/// settles by itself at P4 is returned, and the rules' state stays as it was.
#[test]
fn a_ball_that_settles_by_itself_in_a_game_comes_back() {
    on_big_stack(|| {
        for seed in 1..=4 {
            let (mut s, h) = new_game(seed, true);
            place_at(&mut s, h, P4);
            let before = rules_state(&s);
            let mut t = 0;
            while s.counters().balls_returned == 0 {
                t += 1;
                assert!(t <= RETURN_TICKS + 1_000, "{:?}", s.counters());
                s.advance(1);
                assert_eq!(rules_state(&s), before, "tick {t}");
            }
            eprintln!("P4 seed {seed}: returned after {t}: {:?}", s.counters());
            assert!(t >= RETURN_TICKS - 2, "too early: {t}");
            s.advance(1_500);
            assert_eq!(rules_state(&s), before);
            launch(&mut s, h);
            healthy(&s);
        }
    });
}

/// Requirement 2, two balls that rest beside the left sling (P7) in a running
/// game: the search pulses that sling, and the pulses score nothing. Up to
/// the tick at which the first ball is freed (it may drain after that, as any
/// ball in play) the game is the one without the search.
#[test]
fn pulsing_the_sling_beside_a_resting_pair_scores_nothing() {
    on_big_stack(|| {
        for case in 0..8 {
            let pair = |search: bool| {
                let (mut s, h) = new_game(1 + case as u64, search);
                let o = [offset(7, case, 0), offset(7, case, 1)];
                place_at(&mut s, h, [65.17 + o[0][0], 343.13 + o[0][1]]);
                let at = mm(45.85 + o[1][0], 361.99 + o[1][1]);
                s.spawn_ball_on_layer(PROFILES[case & 1], 0, at, [0.0; 3])
                    .expect("spawn");
                s
            };
            let (mut on, mut off) = (pair(true), pair(false));
            while on.counters().balls_freed == 0 && on.tick() < 20_000 {
                on.advance(1);
                off.advance(1);
                assert_eq!(rules_state(&on), rules_state(&off), "tick {}", on.tick());
            }
            let c = on.counters();
            eprintln!("P7 in a game, case {case}: tick {}: {c:?}", on.tick());
            assert!(c.ball_search_pulses > 0, "case {case}: no rest");
            assert_eq!(c.balls_freed, 1, "case {case}: not freed");
            healthy(&on);
        }
    });
}

/// A lone ball at P9 rests only while no game runs. In a game it touches the
/// left sling, whose rules kick it away at once, so the search has nothing
/// to do and must stay out of it.
#[test]
fn the_sling_itself_clears_place_9_in_a_game() {
    on_big_stack(|| {
        for seed in 1..=20 {
            let (mut s, h) = new_game(seed, true);
            place_at(&mut s, h, P9);
            s.advance(1_000);
            let away = s.ball(h).is_none_or(|b| {
                let (dx, dy) = (b.position_m[0] - 0.0754, b.position_m[1] - 0.3473);
                dx * dx + dy * dy > 0.027 * 0.027
            });
            assert!(away, "seed {seed}: still at P9");
            assert_eq!(s.counters().ball_search_pulses, 0);
            assert_eq!(s.counters().balls_returned, 0);
        }
    });
}

/// Requirement 2, multiball: with Night Overdrive running, one ball jammed
/// and the other held on a raised flipper for more than 60 s, only the
/// jammed one is returned. Nothing is pulsed, the cradled ball is not
/// touched and the mode runs on.
#[test]
fn only_the_jammed_ball_of_a_multiball_is_returned() {
    on_big_stack(|| {
        let mut s = load(1);
        s.advance(10);
        start_game(&mut s);
        let steel = only_ball(&s);
        for name in ["newton_sw", "drop_1_sw", "drop_2_sw", "drop_3_sw", "action"] {
            hit(&mut s, name);
        }
        assert_eq!(s.persist(key::MODE), 1, "Night Overdrive runs");
        let mut wait = 0;
        while !balls_of(&s, GLO)
            .first()
            .is_some_and(|&g| s.ball(g).unwrap().layer == 1)
        {
            wait += 1;
            assert!(wait < 5_000, "the Glo-Ball did not reach the deck");
            s.advance(1);
        }
        let glo = balls_of(&s, GLO)[0];
        s.set_switch("left_flipper", true).unwrap();
        s.advance(100);
        place_at(&mut s, steel, [185.0, 190.0]);
        place_at(&mut s, glo, P4);
        s.advance(3_000);
        let before = rules_state(&s);
        let cradle = s.ball(steel).expect("cradled").position_m;
        assert!((cradle[1] - 0.1758).abs() < 0.01, "cradled at {cradle:?}");
        for t in 1..=LIMIT_TICKS + 1_000 {
            s.advance(1);
            assert_eq!(rules_state(&s), before, "tick {t}");
            assert!(is_uv(s.snapshot().gi), "tick {t}: the mode ended");
            let c = s.counters();
            assert_eq!(c.ball_search_pulses, 0, "tick {t}: pulsed");
            let p = s.ball(steel).expect("still cradled").position_m;
            for i in 0..3 {
                assert!((p[i] - cradle[i]).abs() < 0.002, "tick {t}: moved to {p:?}");
            }
        }
        assert_eq!(s.counters().balls_returned, 1);
        assert!(in_lane(&s.ball(glo).expect("the Glo-Ball")));
        healthy(&s);
    });
}

/// Points a forced sling hit scores.
fn sling_points(s: &mut Simulation) -> i64 {
    let before = s.score(0).unwrap();
    hit(s, "sling_left_sw");
    s.advance(2);
    s.score(0).unwrap() - before
}

/// Requirement 2, tilt: on a tilted table a resting ball is still returned,
/// and the tilt still voids scoring afterwards, until the ball ends.
#[test]
fn a_tilt_survives_a_return() {
    on_big_stack(|| {
        for tilted in [false, true] {
            let mut s = load(1);
            s.advance(10);
            start_game(&mut s);
            let h = only_ball(&s);
            assert_eq!(sling_points(&mut s), 1_000);
            if tilted {
                hit(&mut s, "tilt");
            }
            let points = if tilted { 0 } else { 1_000 };
            assert_eq!(sling_points(&mut s), points);
            rest_until_returned(&mut s, h, P4);
            assert_eq!(sling_points(&mut s), points, "after the return");
            drain(&mut s, h);
            s.advance(5);
            assert_eq!(s.persist(key::BALL), 2);
            assert_eq!(sling_points(&mut s), 1_000, "the next ball scores");
            healthy(&s);
        }
    });
}

/// Requirement 2, ball save: a return neither uses the save (it is still
/// there for the first plunge) nor grants one (a second plunge after the
/// save ran out is not saved).
#[test]
fn a_return_neither_uses_nor_grants_the_ball_save() {
    on_big_stack(|| {
        // Before the first plunge: the save is not used up.
        let mut s = load(1);
        s.advance(10);
        start_game(&mut s);
        let h = only_ball(&s);
        rest_until_returned(&mut s, h, P4);
        launch(&mut s, h);
        assert_eq!(s.persist(BALL_SAVES), 0);
        drain(&mut s, h);
        s.advance(10);
        assert_eq!(s.persist(BALL_SAVES), 1, "the first plunge is still saved");
        assert_eq!(s.persist(key::BALL), 1);
        healthy(&s);

        // After it: the save has run out and a return does not renew it.
        let mut s = load(1);
        s.advance(10);
        start_game(&mut s);
        let h = only_ball(&s);
        launch(&mut s, h);
        rest_until_returned(&mut s, h, P4);
        launch(&mut s, h);
        drain(&mut s, h);
        s.advance(10);
        assert_eq!(s.persist(BALL_SAVES), 0, "no save was granted");
        assert_eq!(s.persist(key::BALL), 2, "the ball ended");
        healthy(&s);
    });
}

// ---------------------------------------------------------------- 6

const BOT_GAMES: usize = 12;
const BOT_TICKS: u64 = 90_000;
const HASH_EVERY: u64 = 1_000;

/// Requirement 3: as long as the search has not acted, a bot game with the
/// search on is bit-identical to the same game with it off. Most games must
/// run to the end without the search, or the test proves little.
#[test]
fn play_without_a_resting_ball_is_bit_identical() {
    let _one_at_a_time = heavy();
    let info = on_big_stack(|| TableInfo::load(sky_deck_bundle()).expect("table info"));
    let games = parallel(BOT_GAMES, threads(), |g| {
        let seed = game_seed(651, g as u32);
        let play = |search: bool| {
            let mut s = load_seeded(seed);
            s.set_ball_search(search);
            let bot = Bot::new(bot_seed(seed), SkillLevel::Standard).with_table(&info);
            (s, bot)
        };
        let ((mut on, mut bot_on), (mut off, mut bot_off)) = (play(true), play(false));
        let mut compared = 0;
        while on.tick() < BOT_TICKS {
            for _ in 0..HASH_EVERY {
                bot_on.tick(&mut on);
                on.advance(1);
                bot_off.tick(&mut off);
                off.advance(1);
            }
            let c = off.counters();
            assert_eq!(
                (c.ball_search_pulses, c.balls_freed, c.balls_returned),
                (0, 0, 0),
                "a disabled search acts"
            );
            let c = on.counters();
            if (c.ball_search_pulses, c.balls_freed, c.balls_returned) != (0, 0, 0) {
                break;
            }
            assert_eq!(
                on.state_hash(),
                off.state_hash(),
                "game {g} at {}",
                on.tick()
            );
            assert_eq!(on.score(0), off.score(0));
            compared += 1;
        }
        (compared, on.score(0))
    });
    eprintln!(
        "equal hashes per game (of {}), score: {games:?}",
        BOT_TICKS / HASH_EVERY
    );
    let whole = games
        .iter()
        .filter(|g| g.0 == BOT_TICKS / HASH_EVERY)
        .count();
    assert!(
        whole * 2 > BOT_GAMES,
        "only {whole} games ran without the search"
    );
    assert!(games.iter().filter(|g| g.1.is_some_and(|s| s > 0)).count() * 2 > BOT_GAMES);
}
