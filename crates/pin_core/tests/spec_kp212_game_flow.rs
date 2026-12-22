//! Black-box spec tests for the KP-212 game-flow surface of `pin_core::script`
//! (issue #509): the read-only `GameView` snapshot, the six new
//! `HostCommandQueue` commands with their overflow rules, the seven new
//! default-no-op `TableScriptBackend` callbacks and the fixed-capacity
//! per-player slots. Written from the brief alone (Independent Tester).

use std::collections::HashSet;
use std::fmt::Debug;
use std::hash::Hash;

use pin_core::ids::{
    CoilId, DispenserId, DiverterId, FlipperId, LampId, MagnetId, PersistKey, ProfileId, SceneId,
    SoundId, SwitchId,
};
use pin_core::script::{
    Difficulty, GameMode, GameView, HostCommandQueue, HostCtx, HostView, MAX_PLAYERS, PLAYER_SLOTS,
    PowerUp, QueueOverflow, ScriptError, SwitchEdge, TableScriptBackend, mode_event,
};
use pin_core::{Pcg32, SeedableRng};
use proptest::prelude::*;

const OVERFLOW_TEXT: &str = "host command queue full; command dropped";

fn view(tick: u64) -> HostView {
    HostView {
        tick,
        switches: [0u64; 4],
        balls_in_play: 0,
        persist: [0i64; 64],
    }
}

fn seeded_rng() -> Pcg32 {
    Pcg32::seed_from_u64(0x5eed_0509)
}

fn assert_overflow(r: Result<(), QueueOverflow>) {
    match r {
        Err(e) => assert_eq!(e.to_string(), OVERFLOW_TEXT),
        Ok(()) => panic!("expected QueueOverflow"),
    }
}

/// Model of the new-command part of `len()` from the brief.
fn new_len(q: &HostCommandQueue) -> usize {
    q.score_reports.len()
        + q.extra_ball_awards as usize
        + usize::from(q.ball_save.is_some())
        + q.power_ups.len()
        + q.player_slot_writes.len()
        + usize::from(q.end_ball_now)
}

/// A view whose slot `i` is `i * 7 - 100`, with `i64::MIN` / `i64::MAX` at the ends.
fn filled_view() -> GameView {
    let mut slots = [0i64; PLAYER_SLOTS];
    for (i, s) in slots.iter_mut().enumerate() {
        *s = i as i64 * 7 - 100;
    }
    slots[0] = i64::MIN;
    slots[PLAYER_SLOTS - 1] = i64::MAX;
    GameView {
        slots,
        ..GameView::default()
    }
}

// ---------------------------------------------------------------- constants

/// AC1 / requirement "fixed-capacity per-player slots": PLAYER_SLOTS = 64, MAX_PLAYERS = 4.
#[test]
fn constants_match_the_contract() {
    assert_eq!(PLAYER_SLOTS, 64);
    assert_eq!(MAX_PLAYERS, 4);
    let v = GameView::default();
    assert_eq!(v.slots.len(), PLAYER_SLOTS);
}

/// Requirement "mode_event constants": TIME_UP..POWER_UP_ENDED are 1..=5 (u16).
#[test]
fn mode_event_constants_are_one_to_five() {
    let all: [u16; 5] = [
        mode_event::TIME_UP,
        mode_event::FLIPS_EXHAUSTED,
        mode_event::DISTANCE_REACHED,
        mode_event::POWER_UP_AWARDED,
        mode_event::POWER_UP_ENDED,
    ];
    assert_eq!(all, [1, 2, 3, 4, 5]);
}

// ---------------------------------------------------------------- enums

fn assert_value_traits<T: Copy + Clone + Debug + PartialEq + Eq + Hash>() {}
fn assert_default<T: Default>() {}

/// Requirement "GameMode": variant order, ALL, index, from_index over every u8, Default Standard, derives.
#[test]
fn game_mode_order_index_and_default() {
    assert_value_traits::<GameMode>();
    assert_default::<GameMode>();
    let expected = [
        GameMode::Standard,
        GameMode::Practice,
        GameMode::Arcade,
        GameMode::OneBall,
        GameMode::Time,
        GameMode::Flips,
        GameMode::Distance,
        GameMode::Tournament,
    ];
    assert_eq!(GameMode::ALL, expected);
    assert_eq!(GameMode::default(), GameMode::Standard);
    for (i, m) in GameMode::ALL.iter().enumerate() {
        assert_eq!(m.index(), i as u8);
    }
    for b in 0..=u8::MAX {
        let got = GameMode::from_index(b);
        if (b as usize) < GameMode::ALL.len() {
            assert_eq!(got, Some(GameMode::ALL[b as usize]));
            assert_eq!(got.map(GameMode::index), Some(b));
        } else {
            assert_eq!(got, None, "from_index({b})");
        }
    }
    let set: HashSet<GameMode> = GameMode::ALL.iter().copied().collect();
    assert_eq!(set.len(), 8);
}

/// Requirement "Difficulty": Easy, Normal (Default), Hard; index 0..=2; from_index None for >= 3.
#[test]
fn difficulty_order_index_and_default() {
    assert_value_traits::<Difficulty>();
    assert_default::<Difficulty>();
    assert_eq!(Difficulty::default(), Difficulty::Normal);
    let all = [Difficulty::Easy, Difficulty::Normal, Difficulty::Hard];
    for (i, d) in all.iter().enumerate() {
        assert_eq!(d.index(), i as u8);
    }
    for b in 0..=u8::MAX {
        let got = Difficulty::from_index(b);
        if b < 3 {
            assert_eq!(got, Some(all[b as usize]));
        } else {
            assert_eq!(got, None, "from_index({b})");
        }
    }
    let set: HashSet<Difficulty> = all.iter().copied().collect();
    assert_eq!(set.len(), 3);
}

/// Requirement "PowerUp": BallSave, ScoreMultiplier, SuperSlowMotion; ALL, index, from_index.
#[test]
fn power_up_order_and_index() {
    assert_value_traits::<PowerUp>();
    assert_eq!(
        PowerUp::ALL,
        [
            PowerUp::BallSave,
            PowerUp::ScoreMultiplier,
            PowerUp::SuperSlowMotion
        ]
    );
    for (i, p) in PowerUp::ALL.iter().enumerate() {
        assert_eq!(p.index(), i as u8);
    }
    for b in 0..=u8::MAX {
        let got = PowerUp::from_index(b);
        if b < 3 {
            assert_eq!(got, Some(PowerUp::ALL[b as usize]));
        } else {
            assert_eq!(got, None, "from_index({b})");
        }
    }
    let set: HashSet<PowerUp> = PowerUp::ALL.iter().copied().collect();
    assert_eq!(set.len(), 3);
}

// ---------------------------------------------------------------- GameView

/// Requirement "GameView": documented default values and derives (Copy, Default, Eq, Debug).
#[test]
fn game_view_default_values() {
    fn assert_view_traits<T: Copy + Clone + Debug + PartialEq + Eq + Default>() {}
    assert_view_traits::<GameView>();

    let v = GameView::default();
    assert!(!v.game_active);
    assert_eq!(v.player_up, 0u8);
    assert_eq!(v.player_count, 0u8);
    assert_eq!(v.ball_number, 0u8);
    assert_eq!(v.balls_per_game, 0u8);
    assert_eq!(v.mode, GameMode::Standard);
    assert_eq!(v.difficulty, Difficulty::Normal);
    assert_eq!(v.extra_balls_pending, 0u8);
    assert!(!v.ball_save_active);
    assert_eq!(v.multiplier, 1u16);
    assert_eq!(v.slots, [0i64; PLAYER_SLOTS]);
}

/// Requirement "GameView": struct-update construction and Copy semantics.
#[test]
fn game_view_struct_update_and_copy() {
    let v = GameView {
        game_active: true,
        player_up: 2,
        player_count: 4,
        ball_number: 3,
        balls_per_game: 5,
        mode: GameMode::Tournament,
        difficulty: Difficulty::Hard,
        extra_balls_pending: 1,
        ball_save_active: true,
        multiplier: u16::MAX,
        ..GameView::default()
    };
    let copy = v; // Copy
    assert_eq!(v, copy);
    assert_eq!(copy.player_up, 2);
    assert_eq!(copy.multiplier, u16::MAX);
    assert_eq!(copy.slots, [0; PLAYER_SLOTS]);
    let only_player = GameView {
        player_up: 2,
        ..GameView::default()
    };
    assert_ne!(only_player, GameView::default());
    assert_eq!(
        GameView {
            player_up: 0,
            ..only_player
        },
        GameView::default()
    );
    assert!(!format!("{v:?}").is_empty());
}

/// Slot bounds (AC1): `slot(i)` is `slots[i]` for i < 64 and 0 (no panic) otherwise.
#[test]
fn game_view_slot_bounds() {
    let v = filled_view();
    assert_eq!(v.slot(0), i64::MIN);
    assert_eq!(v.slot(1), 7 - 100);
    assert_eq!(v.slot(2), 14 - 100);
    assert_eq!(v.slot(62), 62 * 7 - 100);
    assert_eq!(v.slot(63), i64::MAX);
    assert_eq!(v.slot(64), 0);
    assert_eq!(v.slot(65), 0);
    assert_eq!(v.slot(usize::MAX), 0);
    for i in 0..PLAYER_SLOTS {
        assert_eq!(v.slot(i), v.slots[i]);
    }
    for i in PLAYER_SLOTS..1024 {
        assert_eq!(v.slot(i), 0);
    }
    // Negative interior values are returned verbatim.
    assert!(v.slot(1) < 0);
}

// ---------------------------------------------------------------- report_score

/// AC1 encode/overflow for report_score: capacity 4, 5th Err and not stored, order kept, player 255 ok.
#[test]
fn report_score_capacity_and_order() {
    let mut q = HostCommandQueue::default();
    let reports = [(0u8, 10i64), (255, -5), (3, i64::MAX), (1, i64::MIN)];
    for (p, s) in reports {
        q.report_score(p, s).expect("room");
    }
    assert_eq!(q.score_reports.as_slice(), &reports);
    assert_eq!(q.score_reports.len(), 4);
    assert_overflow(q.report_score(2, 99));
    assert_overflow(q.report_score(0, 0));
    assert_eq!(q.score_reports.as_slice(), &reports);
    assert_eq!(q.score_reports[1], (255, -5));
    assert_eq!(q.score_reports.iter().count(), 4);
    assert_eq!(q.len(), 4);
}

/// AC1: `set_score`/`scores` (cap 4) and `report_score`/`score_reports` (cap 4) are independent.
#[test]
fn report_score_is_independent_of_set_score() {
    let mut q = HostCommandQueue::default();
    for p in 0..4u8 {
        q.set_score(p, i64::from(p)).expect("scores room");
    }
    assert!(q.set_score(0, 1).is_err());
    assert!(q.score_reports.is_empty());
    for p in 0..4u8 {
        q.report_score(p, 100 + i64::from(p))
            .expect("score_reports room despite full scores");
    }
    assert_overflow(q.report_score(0, 0));
    assert_eq!(q.scores.len(), 4);
    assert_eq!(q.score_reports.len(), 4);
    assert_eq!(q.len(), 8);

    // And the other way round.
    let mut q = HostCommandQueue::default();
    for p in 0..4u8 {
        q.report_score(p, 1).unwrap();
    }
    for p in 0..4u8 {
        q.set_score(p, 1)
            .expect("scores room despite full score_reports");
    }
    assert_eq!(q.scores.len(), 4);
}

// ---------------------------------------------------------------- award_extra_ball

/// AC1 encode/overflow for award_extra_ball: 4 ok, 5th Err, counter stays 4.
#[test]
fn award_extra_ball_caps_at_four() {
    let mut q = HostCommandQueue::default();
    assert_eq!(q.extra_ball_awards, 0u8);
    for n in 1..=4u8 {
        q.award_extra_ball().expect("room");
        assert_eq!(q.extra_ball_awards, n);
        assert_eq!(q.len(), n as usize);
    }
    for _ in 0..10 {
        assert_overflow(q.award_extra_ball());
        assert_eq!(q.extra_ball_awards, 4);
    }
    assert_eq!(q.len(), 4);
}

// ---------------------------------------------------------------- start_ball_save

/// AC1 for start_ball_save: last write wins, never overflows, 0 and u32::MAX stored.
#[test]
fn start_ball_save_last_write_wins() {
    let mut q = HostCommandQueue::default();
    assert_eq!(q.ball_save, None);
    q.start_ball_save(0);
    assert_eq!(q.ball_save, Some(0));
    assert_eq!(q.len(), 1);
    q.start_ball_save(u32::MAX);
    assert_eq!(q.ball_save, Some(u32::MAX));
    for i in 0..1000u32 {
        q.start_ball_save(i * 3);
        assert_eq!(q.ball_save, Some(i * 3));
        assert_eq!(q.len(), 1);
    }
    assert_eq!(q.ball_save, Some(999 * 3));
}

// ---------------------------------------------------------------- award_power_up

/// AC1 encode/overflow for award_power_up: all kinds, capacity 8, 9th Err, order kept.
#[test]
fn award_power_up_capacity_and_order() {
    let mut q = HostCommandQueue::default();
    let mut expected = Vec::new();
    for i in 0..8usize {
        let kind = PowerUp::ALL[(i * 2 + i / 3) % 3];
        q.award_power_up(kind).expect("room");
        expected.push(kind);
    }
    for kind in PowerUp::ALL {
        assert!(expected.contains(&kind));
    }
    assert_eq!(q.power_ups.as_slice(), expected.as_slice());
    for kind in PowerUp::ALL {
        assert_overflow(q.award_power_up(kind));
    }
    assert_eq!(q.power_ups.len(), 8);
    assert_eq!(q.power_ups.as_slice(), expected.as_slice());
    assert_eq!(q.len(), 8);
}

// ---------------------------------------------------------------- set_player_slot

/// Slot bounds + AC1: every slot 0..=63 is accepted on a fresh queue and stored verbatim.
#[test]
fn set_player_slot_accepts_every_valid_slot() {
    for slot in 0..PLAYER_SLOTS as u8 {
        let mut q = HostCommandQueue::default();
        let value = i64::from(slot) * -13 + 5;
        q.set_player_slot(slot, value).expect("valid slot");
        assert_eq!(q.player_slot_writes.as_slice(), &[(slot, value)]);
        assert_eq!(q.len(), 1);
    }
}

/// Slot bounds + AC1: every slot 64..=255 is rejected on a fresh queue and nothing is stored.
#[test]
fn set_player_slot_rejects_out_of_range_slots() {
    for slot in PLAYER_SLOTS as u8..=u8::MAX {
        let mut q = HostCommandQueue::default();
        assert_overflow(q.set_player_slot(slot, 1));
        assert!(q.player_slot_writes.is_empty(), "slot {slot} stored");
        assert_eq!(q.len(), 0);
        assert!(q.is_empty());
        assert_eq!(q, HostCommandQueue::default());
    }
}

/// AC1 overflow: 16 valid writes fit, the 17th is Err; duplicates kept in order; extremes verbatim.
#[test]
fn set_player_slot_capacity_order_and_extremes() {
    let mut q = HostCommandQueue::default();
    let mut expected = Vec::new();
    for i in 0..16u8 {
        let slot = [5u8, 5, 63, 0][usize::from(i % 4)];
        let value = match i {
            0 => i64::MIN,
            15 => i64::MAX,
            _ => i64::from(i) - 8,
        };
        q.set_player_slot(slot, value).expect("room");
        expected.push((slot, value));
    }
    assert_eq!(q.player_slot_writes.as_slice(), expected.as_slice());
    assert_eq!(q.player_slot_writes[0], (5, i64::MIN));
    assert_eq!(q.player_slot_writes[1].0, 5);
    assert_eq!(q.player_slot_writes[15], (0, i64::MAX));
    assert_overflow(q.set_player_slot(1, 1));
    assert_overflow(q.set_player_slot(64, 1));
    assert_eq!(q.player_slot_writes.as_slice(), expected.as_slice());
    assert_eq!(q.len(), 16);
}

/// Slot bounds: a rejected out-of-range write does not consume capacity.
#[test]
fn rejected_slot_write_consumes_no_capacity() {
    let mut q = HostCommandQueue::default();
    for i in 0..15u8 {
        q.set_player_slot(i, i64::from(i)).unwrap();
    }
    for bad in [64u8, 65, 100, 200, 255] {
        assert_overflow(q.set_player_slot(bad, 7));
    }
    assert_eq!(q.player_slot_writes.len(), 15);
    q.set_player_slot(63, -1)
        .expect("16th valid write fits after invalid ones");
    assert_eq!(q.player_slot_writes.len(), 16);
    assert_eq!(q.player_slot_writes[15], (63, -1));
    assert_overflow(q.set_player_slot(0, 0));
}

// ---------------------------------------------------------------- end_ball_now

/// AC1 for end_ball_now: default false, true after the call, idempotent (counts once).
#[test]
fn end_ball_now_is_an_idempotent_flag() {
    let mut q = HostCommandQueue::default();
    assert!(!q.end_ball_now);
    q.end_ball_now();
    assert!(q.end_ball_now);
    assert_eq!(q.len(), 1);
    for _ in 0..100 {
        q.end_ball_now();
    }
    assert!(q.end_ball_now);
    assert_eq!(q.len(), 1);
}

// ---------------------------------------------------------------- len / is_empty / clear

/// Requirement "fresh queue": empty, len 0, every new field zero/empty/None/false.
#[test]
fn default_queue_has_empty_new_fields() {
    let q = HostCommandQueue::default();
    assert!(q.is_empty());
    assert_eq!(q.len(), 0);
    assert!(q.score_reports.is_empty());
    assert_eq!(q.extra_ball_awards, 0);
    assert_eq!(q.ball_save, None);
    assert!(q.power_ups.is_empty());
    assert!(q.player_slot_writes.is_empty());
    assert!(!q.end_ball_now);
    assert_eq!(q.score_reports.capacity(), 4);
    assert_eq!(q.power_ups.capacity(), 8);
    assert_eq!(q.player_slot_writes.capacity(), 16);
}

fn check_single(apply: fn(&mut HostCommandQueue), expected_len: usize) {
    let mut q = HostCommandQueue::default();
    apply(&mut q);
    assert_eq!(q.len(), expected_len);
    assert_eq!(q.len(), new_len(&q));
    assert!(!q.is_empty());
    assert_ne!(q, HostCommandQueue::default());
    let cloned = q.clone();
    assert_eq!(cloned, q);
    q.clear();
    assert_eq!(q, HostCommandQueue::default());
    assert_eq!(q.len(), 0);
    assert!(q.is_empty());
}

/// len/is_empty/clear accounting for each new command individually.
#[test]
fn len_and_clear_for_each_new_command() {
    check_single(|q| q.report_score(1, 2).unwrap(), 1);
    check_single(
        |q| {
            for _ in 0..3 {
                q.report_score(0, 0).unwrap();
            }
        },
        3,
    );
    check_single(|q| q.award_extra_ball().unwrap(), 1);
    check_single(
        |q| {
            for _ in 0..4 {
                q.award_extra_ball().unwrap();
            }
        },
        4,
    );
    check_single(|q| q.start_ball_save(0), 1);
    check_single(|q| q.award_power_up(PowerUp::SuperSlowMotion).unwrap(), 1);
    check_single(|q| q.set_player_slot(63, -1).unwrap(), 1);
    check_single(|q| q.end_ball_now(), 1);
}

fn fill_new(q: &mut HostCommandQueue) {
    for p in 0..4u8 {
        q.report_score(p, -1).unwrap();
    }
    for _ in 0..4 {
        q.award_extra_ball().unwrap();
    }
    q.start_ball_save(8000);
    for i in 0..8usize {
        q.award_power_up(PowerUp::ALL[i % 3]).unwrap();
    }
    for s in 0..16u8 {
        q.set_player_slot(s * 4, i64::from(s)).unwrap();
    }
    q.end_ball_now();
}

/// len accounting with every new command filled: 4+4+1+8+16+1 = 34.
#[test]
fn len_for_all_new_commands_combined() {
    let mut q = HostCommandQueue::default();
    fill_new(&mut q);
    assert_eq!(new_len(&q), 34);
    assert_eq!(q.len(), 34);
    assert!(!q.is_empty());
    q.clear();
    assert_eq!(q, HostCommandQueue::default());
    assert_eq!(q.len(), 0);
}

fn fill_old(q: &mut HostCommandQueue) -> usize {
    for i in 0..32u16 {
        q.coil_pulses.push((CoilId(i), 10));
        q.coil_holds.push((CoilId(i), true));
    }
    for i in 0..8u16 {
        q.magnets.push((MagnetId(i), 1.0));
        q.zippers.push((FlipperId(i), true));
        q.ball_spawns.push((DispenserId(i), ProfileId(i)));
        q.display_scenes.push(SceneId(i));
        q.persist_writes.push((PersistKey(i), i64::from(i)));
    }
    for i in 0..16u16 {
        q.diverters.push((DiverterId(i), false));
        q.sounds.push((SoundId(i), 0.5));
    }
    for i in 0..256u16 {
        q.lamps.push((LampId(i), 0.25));
    }
    for p in 0..4u8 {
        q.set_score(p, 1).unwrap();
    }
    32 + 32 + 8 * 5 + 16 * 2 + 256 + 4
}

/// Existing behaviour kept + additivity: old capacities and old len unchanged; combined len is old + new.
#[test]
fn len_combines_old_and_new_lists() {
    let mut q = HostCommandQueue::default();
    let old_sum = fill_old(&mut q);
    assert_eq!(q.len(), old_sum);
    // Existing capacities remain.
    assert_eq!(q.coil_pulses.capacity(), 32);
    assert_eq!(q.coil_holds.capacity(), 32);
    assert_eq!(q.magnets.capacity(), 8);
    assert_eq!(q.zippers.capacity(), 8);
    assert_eq!(q.ball_spawns.capacity(), 8);
    assert_eq!(q.display_scenes.capacity(), 8);
    assert_eq!(q.persist_writes.capacity(), 8);
    assert_eq!(q.diverters.capacity(), 16);
    assert_eq!(q.sounds.capacity(), 16);
    assert_eq!(q.lamps.capacity(), 256);
    assert_eq!(q.scores.capacity(), 4);
    assert_overflow(q.set_score(0, 0));

    fill_new(&mut q);
    assert_eq!(q.len(), old_sum + 34);
    q.clear();
    assert_eq!(q, HostCommandQueue::default());
    assert!(q.is_empty());
}

// ---------------------------------------------------------------- overflow identity

/// Overflow identity: every new command's Err is QueueOverflow and displays the contract text.
#[test]
fn every_overflow_is_queue_overflow_with_contract_text() {
    let mut q = HostCommandQueue::default();
    fill_new(&mut q);
    let errs: [Result<(), QueueOverflow>; 4] = [
        q.report_score(0, 0),
        q.award_extra_ball(),
        q.award_power_up(PowerUp::BallSave),
        q.set_player_slot(0, 0),
    ];
    for r in errs {
        assert!(matches!(r, Err(QueueOverflow)));
        assert_overflow(r);
    }
    let mut fresh = HostCommandQueue::default();
    let r = fresh.set_player_slot(64, 0);
    assert!(matches!(r, Err(QueueOverflow)));
    assert_eq!(QueueOverflow.to_string(), OVERFLOW_TEXT);
}

// ---------------------------------------------------------------- additivity of the trait

/// A backend that implements only the four ORIGINAL methods.
#[derive(Default)]
struct OriginalOnly {
    ticks: u32,
}

impl TableScriptBackend for OriginalOnly {
    fn on_init(&mut self, _ctx: &mut HostCtx) {}
    fn on_tick(&mut self, _ctx: &mut HostCtx) {
        self.ticks += 1;
    }
    fn on_switch_edge(&mut self, _switch: SwitchId, _edge: SwitchEdge, _ctx: &mut HostCtx) {}
    fn apply_reload(&mut self, _source: &[u8]) -> Result<(), ScriptError> {
        Ok(())
    }
}

fn call_all_new(b: &mut dyn TableScriptBackend, game: &GameView, ctx: &mut HostCtx) {
    b.on_game_view(game);
    b.on_game_start(ctx);
    b.on_ball_start(1, 2, ctx);
    b.on_ball_end(1, 2, ctx);
    b.on_player_change(3, ctx);
    b.on_mode_event(mode_event::FLIPS_EXHAUSTED, ctx);
    b.on_game_over(ctx);
}

/// Additivity: four-field HostView and three-field HostCtx literals still compile; an
/// old-style backend runs through `&mut dyn` and the seven new methods default to no-ops.
#[test]
fn old_backend_gets_no_op_defaults() {
    let host_view = HostView {
        tick: 7,
        switches: [1, 2, 3, 4],
        balls_in_play: 2,
        persist: [9; 64],
    };
    assert_eq!(host_view.tick, 7);
    assert_eq!(host_view.balls_in_play, 2);
    let mut rng = seeded_rng();
    let rng_before = rng.clone();
    let mut cmd = HostCommandQueue::default();
    let mut backend = OriginalOnly::default();
    {
        let mut ctx = HostCtx {
            view: &host_view,
            rng: &mut rng,
            cmd: &mut cmd,
        };
        let dyn_b: &mut dyn TableScriptBackend = &mut backend;
        dyn_b.on_init(&mut ctx);
        dyn_b.on_tick(&mut ctx);
        dyn_b.on_switch_edge(SwitchId(3), SwitchEdge::Closed, &mut ctx);
        assert!(dyn_b.apply_reload(b"x").is_ok());
        call_all_new(dyn_b, &filled_view(), &mut ctx);
    }
    assert_eq!(backend.ticks, 1);
    assert!(cmd.is_empty());
    assert_eq!(cmd, HostCommandQueue::default());
    assert_eq!(
        rng, rng_before,
        "default callbacks must not draw randomness"
    );
}

// ---------------------------------------------------------------- callback dispatch

#[derive(Debug, PartialEq, Eq)]
enum Call {
    View(Box<GameView>),
    GameStart(u64),
    BallStart(u8, u8),
    BallEnd(u8, u8),
    PlayerChange(u8),
    GameOver,
    ModeEvent(u16),
}

#[derive(Default)]
struct Recorder {
    calls: Vec<Call>,
}

impl TableScriptBackend for Recorder {
    fn on_init(&mut self, _ctx: &mut HostCtx) {}
    fn on_tick(&mut self, _ctx: &mut HostCtx) {}
    fn on_switch_edge(&mut self, _switch: SwitchId, _edge: SwitchEdge, _ctx: &mut HostCtx) {}
    fn apply_reload(&mut self, _source: &[u8]) -> Result<(), ScriptError> {
        Ok(())
    }
    fn on_game_view(&mut self, game: &GameView) {
        self.calls.push(Call::View(Box::new(*game)));
    }
    fn on_game_start(&mut self, ctx: &mut HostCtx) {
        self.calls.push(Call::GameStart(ctx.view.tick));
        ctx.cmd.start_ball_save(5000);
    }
    fn on_ball_start(&mut self, player: u8, ball: u8, ctx: &mut HostCtx) {
        self.calls.push(Call::BallStart(player, ball));
        let _ = ctx
            .cmd
            .report_score(player, i64::from(ball) * 1000 + i64::from(player));
    }
    fn on_ball_end(&mut self, player: u8, ball: u8, ctx: &mut HostCtx) {
        self.calls.push(Call::BallEnd(player, ball));
        let _ = ctx.cmd.set_player_slot(ball, i64::from(player));
    }
    fn on_player_change(&mut self, player: u8, ctx: &mut HostCtx) {
        self.calls.push(Call::PlayerChange(player));
        let _ = ctx.cmd.award_extra_ball();
    }
    fn on_game_over(&mut self, ctx: &mut HostCtx) {
        self.calls.push(Call::GameOver);
        ctx.cmd.end_ball_now();
    }
    fn on_mode_event(&mut self, kind: u16, ctx: &mut HostCtx) {
        self.calls.push(Call::ModeEvent(kind));
        if let Some(p) = PowerUp::from_index((kind % 3) as u8) {
            let _ = ctx.cmd.award_power_up(p);
        }
    }
}

/// Callback dispatch: overridden callbacks receive exact arguments through `Box<dyn>` and
/// `&mut dyn`, can push commands, and `Box<dyn TableScriptBackend>` is `Send`.
#[test]
fn overridden_callbacks_dispatch_through_trait_objects() {
    fn assert_send<T: Send + ?Sized>() {}
    assert_send::<Box<dyn TableScriptBackend>>();

    let game = GameView {
        game_active: true,
        player_up: 2,
        player_count: 3,
        ball_number: 3,
        mode: GameMode::Time,
        ..filled_view()
    };
    let host_view = view(42);
    let mut rng = seeded_rng();
    let mut cmd = HostCommandQueue::default();
    let mut boxed: Box<dyn TableScriptBackend> = Box::new(Recorder::default());
    {
        let mut ctx = HostCtx {
            view: &host_view,
            rng: &mut rng,
            cmd: &mut cmd,
        };
        boxed.on_game_view(&game);
        boxed.on_game_start(&mut ctx);
        boxed.on_ball_start(2, 3, &mut ctx);
        let dyn_ref: &mut dyn TableScriptBackend = boxed.as_mut();
        dyn_ref.on_ball_end(2, 3, &mut ctx);
        dyn_ref.on_player_change(0, &mut ctx);
        dyn_ref.on_mode_event(mode_event::TIME_UP, &mut ctx);
        dyn_ref.on_mode_event(mode_event::POWER_UP_ENDED, &mut ctx);
        dyn_ref.on_game_over(&mut ctx);
    }
    assert_eq!(cmd.ball_save, Some(5000));
    assert_eq!(cmd.score_reports.as_slice(), &[(2, 3002)]);
    assert_eq!(cmd.player_slot_writes.as_slice(), &[(3, 2)]);
    assert_eq!(cmd.extra_ball_awards, 1);
    // TIME_UP = 1 -> ScoreMultiplier; POWER_UP_ENDED = 5 -> SuperSlowMotion.
    assert_eq!(
        cmd.power_ups.as_slice(),
        &[PowerUp::ScoreMultiplier, PowerUp::SuperSlowMotion]
    );
    assert!(cmd.end_ball_now);
    assert_eq!(cmd.len(), 1 + 1 + 1 + 1 + 2 + 1);

    // The box crosses a thread boundary (Send) and keeps its recorded calls.
    let handle = std::thread::spawn(move || {
        let mut b = boxed;
        b.apply_reload(b"").is_ok()
    });
    assert!(handle.join().expect("thread"));

    // Recheck argument passing on a concrete recorder via &mut dyn.
    let mut rec = Recorder::default();
    let mut cmd = HostCommandQueue::default();
    let mut rng = seeded_rng();
    {
        let mut ctx = HostCtx {
            view: &host_view,
            rng: &mut rng,
            cmd: &mut cmd,
        };
        call_all_new(&mut rec, &game, &mut ctx);
    }
    assert_eq!(
        rec.calls,
        vec![
            Call::View(Box::new(game)),
            Call::GameStart(42),
            Call::BallStart(1, 2),
            Call::BallEnd(1, 2),
            Call::PlayerChange(3),
            Call::ModeEvent(mode_event::FLIPS_EXHAUSTED),
            Call::GameOver,
        ]
    );
    if let Call::View(v) = &rec.calls[0] {
        assert_eq!(v.player_up, 2);
        assert_eq!(v.slot(63), i64::MAX);
        assert_eq!(v.mode, GameMode::Time);
    }
}

// ---------------------------------------------------------------- property tests

#[derive(Debug, Clone)]
enum Op {
    Report(u8, i64),
    Extra,
    Save(u32),
    Power(u8),
    Slot(u8, i64),
    EndBall,
    Clear,
}

fn op_strategy() -> impl Strategy<Value = Op> {
    prop_oneof![
        (any::<u8>(), any::<i64>()).prop_map(|(p, s)| Op::Report(p, s)),
        Just(Op::Extra),
        any::<u32>().prop_map(Op::Save),
        (0u8..3).prop_map(Op::Power),
        (any::<u8>(), any::<i64>()).prop_map(|(s, v)| Op::Slot(s, v)),
        Just(Op::EndBall),
        Just(Op::Clear),
    ]
}

#[derive(Default)]
struct Model {
    reports: Vec<(u8, i64)>,
    extra: u8,
    save: Option<u32>,
    powers: Vec<PowerUp>,
    slots: Vec<(u8, i64)>,
    end: bool,
}

impl Model {
    fn len(&self) -> usize {
        self.reports.len()
            + usize::from(self.extra)
            + usize::from(self.save.is_some())
            + self.powers.len()
            + self.slots.len()
            + usize::from(self.end)
    }
}

proptest! {
    /// Index round-trip over all u8 for GameMode, Difficulty and PowerUp.
    #[test]
    fn prop_enum_index_round_trip(b in any::<u8>()) {
        match GameMode::from_index(b) {
            Some(m) => { prop_assert!(b < 8); prop_assert_eq!(m.index(), b); }
            None => prop_assert!(b >= 8),
        }
        match Difficulty::from_index(b) {
            Some(d) => { prop_assert!(b < 3); prop_assert_eq!(d.index(), b); }
            None => prop_assert!(b >= 3),
        }
        match PowerUp::from_index(b) {
            Some(p) => { prop_assert!(b < 3); prop_assert_eq!(p.index(), b); }
            None => prop_assert!(b >= 3),
        }
    }

    /// Slot bounds: `GameView::slot` for arbitrary usize equals the model (value or 0).
    #[test]
    fn prop_game_view_slot_matches_model(
        values in proptest::collection::vec(any::<i64>(), PLAYER_SLOTS),
        index in prop_oneof![0usize..80, any::<usize>()],
    ) {
        let mut slots = [0i64; PLAYER_SLOTS];
        slots.copy_from_slice(&values);
        let v = GameView { slots, ..GameView::default() };
        let expected = if index < PLAYER_SLOTS { values[index] } else { 0 };
        prop_assert_eq!(v.slot(index), expected);
    }

    /// len accounting: a random mixed sequence keeps `len()` equal to a model, never above 34,
    /// with exact overflow results and contents; clear returns to default.
    #[test]
    fn prop_mixed_new_commands_match_model(ops in proptest::collection::vec(op_strategy(), 0..120)) {
        let mut q = HostCommandQueue::default();
        let mut m = Model::default();
        for op in ops {
            match op {
                Op::Report(p, s) => {
                    let r = q.report_score(p, s);
                    if m.reports.len() < 4 { prop_assert!(r.is_ok()); m.reports.push((p, s)); }
                    else { prop_assert!(matches!(r, Err(QueueOverflow))); }
                }
                Op::Extra => {
                    let r = q.award_extra_ball();
                    if m.extra < 4 { prop_assert!(r.is_ok()); m.extra += 1; }
                    else { prop_assert!(matches!(r, Err(QueueOverflow))); }
                }
                Op::Save(d) => { q.start_ball_save(d); m.save = Some(d); }
                Op::Power(i) => {
                    let p = PowerUp::ALL[usize::from(i)];
                    let r = q.award_power_up(p);
                    if m.powers.len() < 8 { prop_assert!(r.is_ok()); m.powers.push(p); }
                    else { prop_assert!(matches!(r, Err(QueueOverflow))); }
                }
                Op::Slot(s, v) => {
                    let r = q.set_player_slot(s, v);
                    if usize::from(s) < PLAYER_SLOTS && m.slots.len() < 16 {
                        prop_assert!(r.is_ok());
                        m.slots.push((s, v));
                    } else {
                        prop_assert!(matches!(r, Err(QueueOverflow)));
                    }
                }
                Op::EndBall => { q.end_ball_now(); m.end = true; }
                Op::Clear => {
                    q.clear();
                    m = Model::default();
                    prop_assert_eq!(&q, &HostCommandQueue::default());
                }
            }
            prop_assert_eq!(q.len(), m.len());
            prop_assert!(q.len() <= 34);
            prop_assert_eq!(q.is_empty(), m.len() == 0);
            prop_assert_eq!(q.score_reports.as_slice(), m.reports.as_slice());
            prop_assert_eq!(q.extra_ball_awards, m.extra);
            prop_assert_eq!(q.ball_save, m.save);
            prop_assert_eq!(q.power_ups.as_slice(), m.powers.as_slice());
            prop_assert_eq!(q.player_slot_writes.as_slice(), m.slots.as_slice());
            prop_assert_eq!(q.end_ball_now, m.end);
        }
        q.clear();
        prop_assert_eq!(q, HostCommandQueue::default());
    }
}
