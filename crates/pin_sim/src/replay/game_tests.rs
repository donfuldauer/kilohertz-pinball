//! #165 KP-071 (D43, REQ-WEB-001), deliverable 5: [`apply_game_op`] lets a
//! driver that steps the simulation itself replay a recorded bot game
//! exactly as [`GameRecording::play`] does.

use super::*;
use crate::autoplay::{Bot, SkillLevel};
#[cfg(feature = "native-backends")]
use crate::load::external_tests::fixture;
use crate::load::external_tests::{Stub, load_stub, on_sim_thread};
use pin_core::input::CabinetInput;

const GAME_TICKS: u64 = 8_000;

/// Plays a bot game on `sim` for [`GAME_TICKS`] ticks, recording it.
fn record(mut sim: Simulation, seed: u64) -> (GameRecording, u64) {
    let mut rec = GameRecording::new(seed, sim.table_hash());
    let mut bot = Bot::new(seed, SkillLevel::Standard);
    while sim.tick() < GAME_TICKS {
        bot.tick_recorded(&mut sim, &mut rec);
        sim.advance(1);
    }
    rec.ticks = sim.tick();
    (rec, sim.state_hash())
}

/// A hand-built recording of every operation kind: flipper presses and
/// releases on a fixed cadence, a start press and cabinet nudges.
fn scripted(seed: u64, table_hash: u64) -> GameRecording {
    let mut rec = GameRecording::new(seed, table_hash);
    rec.ticks = GAME_TICKS;
    let set = |input, closed| GameOp::SetSwitch { input, closed };
    for t in 1..=GAME_TICKS {
        let mut ops = Vec::new();
        if t % 700 == 300 {
            ops.push(GameOp::Nudge {
                dv: [0.02, -0.01, 0.0],
            });
        }
        if t == 500 {
            ops.push(set(CabinetInput::Start, true));
        }
        if t == 560 {
            ops.push(GameOp::ReleaseSwitch {
                input: CabinetInput::Start,
            });
        }
        match t % 400 {
            100 => ops.push(set(CabinetInput::LeftFlipper, true)),
            180 => ops.push(set(CabinetInput::LeftFlipper, false)),
            181 => ops.push(GameOp::ReleaseSwitch {
                input: CabinetInput::LeftFlipper,
            }),
            250 => ops.push(set(CabinetInput::RightFlipper, true)),
            330 => ops.push(GameOp::ReleaseSwitch {
                input: CabinetInput::RightFlipper,
            }),
            _ => {}
        }
        rec.ops.extend(ops.into_iter().map(|op| (t, op)));
    }
    rec
}

/// Replays `rec` on `sim` op by op with [`apply_game_op`], stepping the
/// simulation itself (as a web frame loop would).
fn drive(sim: &mut Simulation, rec: &GameRecording) -> u64 {
    let mut ops = rec.ops.iter().peekable();
    while sim.tick() < rec.ticks {
        let now = sim.tick() + 1;
        while let Some(&&(tick, op)) = ops.peek() {
            if tick > now {
                break;
            }
            apply_game_op(sim, op).expect("op applies");
            ops.next();
        }
        sim.advance(1);
    }
    sim.state_hash()
}

/// REQ-WEB-001 / D43, deliverable 5 (test e): with an external backend (no
/// built-in backend needed), [`apply_game_op`] op by op reaches the same
/// final state hash as [`GameRecording::play`] and as the recorded game,
/// also for a recording with every operation kind.
#[test]
fn apply_game_op_matches_play_with_external_backend_req_web_001() {
    on_sim_thread(|| {
        let cfg = SimConfig {
            seed: 99,
            ..SimConfig::default()
        };
        // No ball at init: the bot presses start and the stub serves.
        let no_ball = |s: &mut Stub| s.init_ball = false;
        let (rec, recorded) = record(load_stub(cfg, no_ball).0, 99);
        assert!(
            rec.ops
                .iter()
                .any(|(_, op)| matches!(op, GameOp::SetSwitch { .. })),
            "the bot applied no switch operation"
        );
        let mut a = load_stub(cfg, no_ball).0;
        let played = GameRecording::play(&mut a, &rec).unwrap();
        let mut b = load_stub(cfg, no_ball).0;
        let driven = drive(&mut b, &rec);
        assert_eq!(played.state_hash, recorded);
        assert_eq!(driven, recorded);
        assert_eq!(b.tick(), GAME_TICKS);
        assert_eq!(b.score(0), played.score);

        let rec = scripted(99, a.table_hash());
        let played = GameRecording::play(&mut load_stub(cfg, |_| {}).0, &rec).unwrap();
        let driven = drive(&mut load_stub(cfg, |_| {}).0, &rec);
        assert_eq!(driven, played.state_hash);
    });
}

/// REQ-WEB-001 / D43, deliverable 5 (test e): the same with the built-in
/// Lua backend of the replay fixture, for a bot game and a recording with
/// every operation kind.
#[cfg(feature = "native-backends")]
#[test]
fn apply_game_op_matches_play_with_built_in_backend_req_web_001() {
    on_sim_thread(|| {
        let cfg = SimConfig {
            seed: 7,
            ..SimConfig::default()
        };
        let load = || Simulation::load(&fixture(), cfg).unwrap();
        // The bot game (on this fixture the bot only watches: the rules
        // serve a ball at init).
        let (rec, recorded) = record(load(), 7);
        let played = GameRecording::play(&mut load(), &rec).unwrap();
        let driven = drive(&mut load(), &rec);
        assert_eq!(played.state_hash, recorded);
        assert_eq!(driven, recorded);
        // A recording with every operation kind.
        let rec = scripted(7, load().table_hash());
        let played = GameRecording::play(&mut load(), &rec).unwrap();
        let mut b = load();
        let driven = drive(&mut b, &rec);
        assert_eq!(driven, played.state_hash);
        assert_eq!(b.score(0), played.score);
        assert!(played.score.is_some_and(|s| s > 0));
        // The operations changed the game.
        assert_ne!(played.state_hash, recorded);
    });
}

/// REQ-WEB-001 / D43, deliverable 5 (test e): every kind of operation
/// applies, and a cabinet switch the simulation does not know is
/// [`SimError::UnknownSwitch`] (for set and release).
#[test]
fn apply_game_op_unknown_switch_req_web_001() {
    on_sim_thread(|| {
        let (mut sim, _) = load_stub(SimConfig::default(), |_| {});
        let start = CabinetInput::Start;
        let set = |input, closed| GameOp::SetSwitch { input, closed };
        apply_game_op(&mut sim, set(start, true)).unwrap();
        assert_eq!(sim.switch_hits("start"), Some(1));
        apply_game_op(&mut sim, GameOp::ReleaseSwitch { input: start }).unwrap();
        apply_game_op(
            &mut sim,
            GameOp::Nudge {
                dv: [0.01, 0.0, 0.0],
            },
        )
        .unwrap();
        sim.advance(1);
        // A validated bundle declares every cabinet switch (the schema
        // requires all eight), so a table lacking one is modelled by
        // clearing the simulation's id tables.
        sim.ids = pin_assets::TableIds::default();
        let tilt = CabinetInput::Tilt;
        assert_eq!(
            apply_game_op(&mut sim, set(tilt, true)),
            Err(SimError::UnknownSwitch("tilt".into()))
        );
        assert_eq!(
            apply_game_op(&mut sim, GameOp::ReleaseSwitch { input: tilt }),
            Err(SimError::UnknownSwitch("tilt".into()))
        );
    });
}
