//! A ball carried by a through-floor lift keeps its force-hook state current.
#[path = "mech_util.rs"]
mod util;

use pin_core::ids::{CoilId, SwitchId};
use pin_core::schema::table::MechKind;
use pin_physics::ball::{Ball, Magnet};
use pin_physics::ball_ext::register_all;
use pin_physics::mech::MechSpec;
use util::*;

/// Magnetises a ball on its way into a through-floor lift, switches the
/// magnet off and lets the lift hold the ball for five time constants.
#[test]
fn magnetisation_decays_while_a_lift_holds_the_ball() {
    let mut spec = MechSpec::new(MechKind::Vuk, v(0.0, 0.0, -0.1324))
        .with_coil(CoilId(1))
        .with_switch(SwitchId(1));
    spec.params.layer = Some(1);
    spec.params.exit_layer = Some(0);
    spec.params.exit_offset = Some([0.0, 0.0, 150.0]);
    spec.params.eject_speed_m_s = Some(1.0);
    spec.params.kick_speed_m_s = Some(0.3);
    let mut t = Table::new(&[spec], world(&[]), 0.0);
    let remanence = register_all(&mut t.solver);
    let magnet = t.solver.add_magnet(Magnet {
        position: v(0.0, 0.0, -0.15),
        k_coil: 1.0e-12,
        d_min: 0.01,
        range: 0.2,
        layer_mask: 0xff,
    });
    t.solver.set_magnet_power(magnet, 1.0);
    let mut b = Ball::new(STEEL, v(0.0, 0.0, -0.1324 + radius(STEEL) + 0.03));
    b.layer = 1;
    let h = t.solver.add_ball(b).unwrap();
    let mut ticks = 0;
    while t.mechs.vuk_ball(0).is_none() {
        t.tick();
        ticks += 1;
        assert!(ticks < 500, "never captured");
    }
    let start = remanence.magnetisation(h);
    assert!(start > 0.3, "{start}");
    t.solver.set_magnet_power(magnet, 0.0);
    // Tau is 60 ms.
    for tau in 1..=5u8 {
        for _ in 0..60 {
            t.tick();
        }
        assert_eq!(t.mechs.vuk_ball(0), Some(h));
        let want = start * libm::expf(-f32::from(tau));
        let got = remanence.magnetisation(h);
        assert!(
            (got - want).abs() < 1.0e-3 * start,
            "{tau} tau: {got}, not {want}"
        );
    }
}
