//! REQ-TBL-001 F.1. A slow inlane return must roll down the face of
//! the left sling guard, even when it approaches almost vertically.

mod apex_support;
mod feature_lab_support;
mod sky_deck_support;
mod support;

use pin_sim::Simulation;
use std::path::Path;

fn check_returns(dir: &Path, offset_mm: [f32; 2]) {
    let mut sim = Simulation::load(dir, Default::default()).unwrap();
    // Standard Apex, seed 1, games 306, 535, 861, at ticks 41630, 48230,
    // 43240. Preserve the angular state before the first contact. Feature
    // Lab moved its guard and sling together, so translate the start only.
    for (game, [x, y], [vx, vy], spin) in [
        (
            306,
            [64.5406, 344.4661],
            [-0.010633203, -0.014054671],
            [1.0410868, -0.7876447, -1.5690771],
        ),
        (
            535,
            [59.990425, 346.0013],
            [0.028359992, -0.111289054],
            [8.243633, 2.10074, -11.556338],
        ),
        (
            861,
            [60.164864, 348.4318],
            [0.019624036, -0.15303953],
            [11.336261, 1.4536322, -20.862667],
        ),
    ] {
        for (dx, dv) in [(0., 0.), (-0.5, 0.005), (0.5, -0.005)] {
            let position = [
                (x + dx + offset_mm[0]) / 1000.,
                (y + offset_mm[1]) / 1000.,
                0.0135,
            ];
            let h = sim
                .spawn_ball("standard_steel", position, [vx + dv, vy, 0.])
                .unwrap();
            let mut ball = sim.ball(h).unwrap();
            ball.angular_velocity_rad_s = spin;
            assert!(sim.set_ball_state(h, &ball));
            for _ in 0..2500 {
                sim.advance(1);
                ball = sim.ball(h).expect("lost at guard");
                if ball.position_m[1] < 0.240 {
                    break;
                }
            }
            let [x, y, _] = ball.position_m;
            assert!(
                y < 0.240 && (0.096..0.114).contains(&x),
                "{dir:?} game {game} dx={dx} mm dv={dv} m/s missed inlane at {ball:?}"
            );
            assert!(sim.remove_ball(h));
        }
    }
    assert!(!sim.script_faulted());
}

#[test]
fn slow_returns_clear_the_left_guards() {
    support::on_big_stack(|| {
        check_returns(apex_support::apex_bundle(), [0., 0.]);
        check_returns(support::greybox_bundle(), [0., 0.]);
        check_returns(feature_lab_support::bundle(), [21.62, 20.80]);
        check_returns(sky_deck_support::sky_deck_bundle(), [0., 0.]);
    });
}
