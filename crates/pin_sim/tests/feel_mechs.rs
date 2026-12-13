//! REQ-FEEL-001. Record the ball speed ten ticks after each switch
//! closure, after the coil has fired and the sling has completed its
//! 12 mm stroke. Grey Box is single ball. A fresh hit within that
//! interval supersedes the unfinished sample.
use pin_sim::{
    SimConfig, Simulation,
    autoplay::{Bot, SkillLevel, TableInfo, bot_seed, game_seed},
};
#[test]
#[ignore = "100 games: set GREYBOX_BUNDLE to the built table"]
fn greybox_mechanism_exit_medians() {
    let dir = std::path::PathBuf::from(std::env::var_os("GREYBOX_BUNDLE").expect("GREYBOX_BUNDLE"));
    let info = TableInfo::load(&dir).unwrap();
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
        let mut bot = Bot::new(bot_seed(seed), SkillLevel::Standard).with_table(&info);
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
        for t in 1..=600_000 {
            bot.tick(&mut sim);
            sim.advance(1);
            if sim.balls_in_play() == 0 && bot.seen_ball() {
                break;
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
        if game % 10 == 9 {
            println!("{} games", game + 1);
        }
    }
    let medians = speeds.map(|mut v| {
        v.sort_by(f32::total_cmp);
        println!("{} closures", v.len());
        (v[v.len() / 2] + v[(v.len() - 1) / 2]) * 0.5
    });
    println!("bumper / sling medians (m/s): {medians:?}");
    assert!(medians.iter().all(|v| (2.2..=3.3).contains(v)));
}
