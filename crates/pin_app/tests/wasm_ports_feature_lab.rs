//! 6.3: the Wasm port of the Feature Lab rules
//! (`tables/feature_lab/rules-wasm`, committed as `rules.wasm`) behaves
//! exactly as the frozen `rules.lua`.
//!
//! * A recorded played game (mode selector steps on `action` included)
//!   replays tick for tick to identical simulation output under the Lua and
//!   the Wasm bundle, with identical final scores and `state_hash`, and
//!   byte-identical command queues in the two simulations after every tick
//!   (`Simulation::last_commands`).
//! * Seeded random switch traffic gives byte-identical queues and identical
//!   PCG draws (the `on_init` mode-selector draw) for several seeds, and
//!   starts every one of the five modes.
//! * The outlane ball save is decided when the ball is lost, under both
//!   backends.

mod feature_lab_support;
mod wasm_ports_support;

use feature_lab_support::{MODES, bundle, healthy, mm, persist, press, select_mode, start_game};
use pin_sim::{BallHandle, SimConfig, Simulation};
use std::path::PathBuf;
use wasm_ports_support::{
    Lockstep, RandomEdges, TempDir, key, on_big_stack, played_game_parity, wasm_bundle,
};

const TABLE: &str = "feature_lab";

/// The Lua bundle and a Wasm copy of it; the copy is removed when the
/// returned [`TempDir`] drops (keep it alive through the replay).
fn bundles() -> (PathBuf, TempDir) {
    let lua = bundle().to_path_buf();
    let wasm = TempDir::new("feature_lab_wasm_bundle");
    wasm_bundle(&lua, TABLE, wasm.path());
    (lua, wasm)
}

#[test]
fn a_recorded_game_matches_tick_for_tick_under_lua_and_wasm() {
    let (lua, wasm_dir) = bundles();
    on_big_stack(move || {
        let wasm = wasm_dir.path();
        let keys = MODES.map(|m| format!("mode:{m}"));
        let keys: Vec<&str> = keys.iter().map(String::as_str).collect();
        let r = played_game_parity(&lua, wasm, 7000, 300_000, &keys);
        println!("{r:?}");
        assert_eq!(r.scores.0, r.scores.1, "final scores");
        assert_eq!(r.hashes.0, r.hashes.1, "final state_hash");
        assert!(r.scores.1.is_some_and(|s| s > 0), "the Wasm game scored");
        assert!(r.max_ball >= 2, "the Wasm game ran past ball 1");
        assert!(r.ticks_with_output > 100 && r.queue_busy_ticks > 100 && r.queue_commands > 500);
        assert!(r.games >= 2, "several games were played");
        let started = r.modes.iter().filter(|(_, n)| *n > 0).count();
        assert!(started >= 2, "several modes started in the played games");
    });
}

#[test]
fn random_switch_traffic_gives_identical_queues_and_draws() {
    let lua = bundle().to_path_buf();
    on_big_stack(move || {
        let sim = Simulation::load(&lua, SimConfig::default()).expect("load");
        let mut sels = Vec::new();
        for seed in [0x6_3C_u64, 1, 2, 3, 4] {
            let mut ls = Lockstep::new(&sim, &lua, TABLE, seed);
            assert!(ls.rng_moves >= 1, "on_init draws the mode selector");
            sels.push(ls.view().persist[usize::from(key(&sim, "mode_sel"))]);
            let mut edges = RandomEdges::new(&sim, seed, 10, 40_000);
            let ticks = if seed == 0x6_3C { 400_000 } else { 20_000 };
            for t in 1..=ticks {
                edges.step(&mut ls, t);
            }
            if seed == 0x6_3C {
                let v = ls.view();
                let p = |n: &str| v.persist[usize::from(key(&sim, n))];
                let reached = MODES.map(|m| (m, p(&format!("mode:{m}"))));
                println!(
                    "{reached:?}; games {}; busy ticks {}, commands {}",
                    p("games_played"),
                    ls.busy_ticks,
                    ls.commands
                );
                for (m, c) in reached {
                    assert!(c > 0, "mode {m} never started: the traffic missed it");
                }
            }
        }
        println!("mode_sel drawn per seed: {sels:?}");
    });
}

/// Puts ball `h` at rest at (x, y) mm on the main deck.
fn place(s: &mut Simulation, h: BallHandle, [x, y]: [f32; 2]) {
    let mut b = s.ball(h).expect("ball to place");
    b.position_m = mm(x, y);
    b.velocity_m_s = [0.0; 3];
    b.angular_velocity_rad_s = [0.0; 3];
    b.layer = 0;
    assert!(s.set_ball_state(h, &b));
}

/// With the Glo-Ball in play as well, an outlane loss within five seconds
/// of the launch saves the ball however late and wherever the other ball
/// drains; centre drains and a late outlane loss do not.
#[test]
fn an_outlane_loss_is_saved_by_when_it_happens_not_by_the_last_drain() {
    const OUTLANE: [f32; 2] = [19.0, 317.0];
    const CENTRE: [f32; 2] = [257.0, 22.0];
    // (first drain, ticks until the second, second drain, ball afterwards);
    // the first drain comes about 1.5 s after the launch.
    let cases = [
        (OUTLANE, 4000, CENTRE, 1),
        (OUTLANE, 500, CENTRE, 1),
        (CENTRE, 500, OUTLANE, 1),
        (CENTRE, 4000, OUTLANE, 2),
        (CENTRE, 500, CENTRE, 2),
    ];
    let (lua, wasm_dir) = bundles();
    on_big_stack(move || {
        for (kind, dir) in [("lua", lua.as_path()), ("wasm", wasm_dir.path())] {
            for (n, (first, wait, second, ball)) in cases.into_iter().enumerate() {
                let mut s = Simulation::load(dir, SimConfig::default()).expect("load");
                start_game(&mut s);
                select_mode(&mut s, 4);
                let steel = s.ball_handles()[0];
                press(&mut s, "launch", 10);
                s.advance(1500);
                press(&mut s, "bumper_2_ring", 3);
                s.advance(1);
                press(&mut s, "bumper_3_ring", 3);
                s.advance(5);
                assert_eq!(s.balls_in_play(), 2, "{kind} case {n}: Glo-Ball served");
                place(&mut s, steel, first);
                s.advance(3);
                assert!(s.ball(steel).is_none(), "{kind} case {n}: first drain");
                s.advance(wait);
                assert_eq!(persist(&s, "ball"), 1, "{kind} case {n}: still in play");
                let glo = s.ball_handles()[0];
                place(&mut s, glo, second);
                s.advance(10);
                assert!(s.ball(glo).is_none(), "{kind} case {n}: second drain");
                assert_eq!(persist(&s, "ball"), ball, "{kind} case {n}");
                healthy(&s);
            }
        }
    });
}
