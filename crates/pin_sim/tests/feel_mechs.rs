//! REQ-FEEL-001. Record the ball speed ten ticks after each switch
//! closure, after the coil has fired and the sling has completed its
//! 12 mm stroke. Grey Box is single ball. A fresh hit within that
//! interval supersedes the unfinished sample.
use pin_sim::{
    SimConfig, Simulation,
    autoplay::{Bot, SoakConfig, TableInfo, bot_seed, game_seed},
};
#[test]
#[ignore = "100 games: set GREYBOX_BUNDLE to the built table"]
fn greybox_mechanism_exit_medians() {
    let dir = std::path::PathBuf::from(std::env::var_os("GREYBOX_BUNDLE").expect("GREYBOX_BUNDLE"));
    let info = TableInfo::load(&dir).unwrap();
    let config = SoakConfig::default();
    let mut speeds = [Vec::new(), Vec::new()];
    for game in 0..100 {
        let seed = game_seed(1, game);
        let mut sim = Simulation::load(
            &dir,
            SimConfig {
                seed,
                ..Default::default()
            },
        )
        .unwrap();
        let mut bot = Bot::new(bot_seed(seed), config.skill).with_table(&info);
        let ids = [
            "bumper_1_ring",
            "bumper_2_ring",
            "bumper_3_ring",
            "sling_left_sw",
            "sling_right_sw",
        ]
        .map(|s| sim.switch_id(s).unwrap().index());
        let mut previous = sim.switch_bits();
        let mut pending = None;
        let mut idle = 0;
        for t in 1..=config.max_game_ticks {
            bot.tick(&mut sim);
            sim.advance(1);
            if sim.balls_in_play() == 0 && bot.seen_ball() {
                pending = None;
                idle += 1;
                if idle >= config.idle_end_ticks {
                    break;
                }
            } else {
                idle = 0;
            }
            let now = sim.switch_bits();
            for (i, &n) in ids.iter().enumerate() {
                if now[n / 64] & !previous[n / 64] & (1u64 << (n % 64)) != 0 {
                    pending = Some((t + 10, usize::from(i >= 3)));
                }
            }
            previous = now;
            if let Some((at, k)) = pending
                && t == at
            {
                pending = None;
                if let [h] = sim.ball_handles().as_slice() {
                    let v = sim.ball(*h).unwrap().velocity_m_s;
                    speeds[k].push(v.iter().map(|x| x * x).sum::<f32>().sqrt());
                }
            }
        }
        assert!(bot.seen_ball(), "game {game} never started");
        if game % 10 == 9 {
            println!("{} games", game + 1);
        }
    }
    let medians = speeds.map(|mut v| {
        assert!(!v.is_empty());
        v.sort_by(f32::total_cmp);
        println!("{} closures", v.len());
        (v[v.len() / 2] + v[(v.len() - 1) / 2]) * 0.5
    });
    println!("bumper / sling medians (m/s): {medians:?}");
    assert!(
        (1.35..=2.30).contains(&medians[0]),
        "bumper {} m/s",
        medians[0]
    );
    assert!(
        (1.35..=2.40).contains(&medians[1]),
        "sling {} m/s",
        medians[1]
    );
}
