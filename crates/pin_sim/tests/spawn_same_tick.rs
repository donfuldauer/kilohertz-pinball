//! Two balls spawned by a script at one feed in the same tick.
#![cfg(feature = "native-backends")]

#[path = "fixtures/spec_2_5/support.rs"]
mod support;

use support::*;

#[test]
fn two_spawns_in_one_tick_give_two_separate_balls() {
    on_sim_thread(|| {
        let lua = "local n = 0\n\
                   function on_tick()\n\
                   n = n + 1\n\
                   if n == 1 then\n\
                   pinball.spawn_ball(pinball.dispenser.feed, pinball.profile.standard_steel)\n\
                   pinball.spawn_ball(pinball.dispenser.feed, pinball.profile.standard_steel)\n\
                   end\n\
                   end\n";
        let dir = bundle_with_script("two_spawns_in_one_tick", lua);
        let mut sim = load_at(&dir, DEFAULT_SEED);
        sim.advance(1);
        assert_eq!(sim.ball_handles().len(), 2);
        sim.advance(2);
        let b: Vec<_> = sim.solver().balls().map(|(_, b)| *b).collect();
        let d = b[0].position.distance(b[1].position);
        assert!(d > 0.0269, "{d} m apart");
        assert!(b[0].velocity.distance(b[1].velocity) < 0.05);
        for b in &b {
            assert!(b.position.z > 0.0134, "centre at z = {}", b.position.z);
        }
    });
}
