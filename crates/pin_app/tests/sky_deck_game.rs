//! KP-040, REQ-TBL-001 and REQ-TBL-003. Drive the game with cabinet and
//! shot events, letting the simulator serve and retire the actual balls.
mod sky_deck_support;
use sky_deck_support::{drain, healthy, hit, key, load, on_big_stack, only_ball, start_game};

#[test]
fn pilot_skill_save_bonus_match_and_record() {
    on_big_stack(|| {
        let mut s = load();
        s.advance(10);
        start_game(&mut s);
        hit(&mut s, "shooter_lane");
        hit(&mut s, "loop_top");
        assert_eq!(s.persist(13), 1);
        let h = only_ball(&s);
        drain(&mut s, h);
        s.advance(8);
        assert_eq!(s.persist(8), 1);
        assert_eq!(s.persist(key::BALL), 1);
        hit(&mut s, "ramp_made");
        for ball in 1..=3 {
            assert_eq!(s.persist(key::BALL), ball);
            let h = only_ball(&s);
            drain(&mut s, h);
            s.advance(8);
            if ball == 1 {
                assert_eq!(s.persist(7), 1000);
            }
        }
        assert_eq!(s.persist(key::GAMES), 1);
        let points = s.persist(key::HIGH);
        assert!(points >= 7000);
        let digit = s.persist(10);
        assert!((0..=9).contains(&digit));
        assert_eq!(s.persist(11), i64::from((points / 100) % 10 == digit));
        hit(&mut s, "action");
        assert_eq!(s.persist(12), 1);
        s.advance(4100);
        assert_eq!(s.persist(key::STATE), 0);
        healthy(&s);
    });
}

#[test]
fn overdrive_bank_awards_an_extra_ball() {
    on_big_stack(|| {
        let mut s = load();
        s.advance(10);
        start_game(&mut s);
        hit(&mut s, "newton_sw");
        let bank = ["drop_1_sw", "drop_2_sw", "drop_3_sw"];
        for shot in bank {
            hit(&mut s, shot);
        }
        hit(&mut s, "action");
        s.advance(1600);
        assert_eq!(s.persist(key::MODE), 1);
        assert_eq!(s.balls_in_play(), 2);
        for shot in bank {
            hit(&mut s, shot);
        }
        assert_eq!(s.persist(9), 1);
        for h in s.ball_handles() {
            drain(&mut s, h);
            s.advance(8);
        }
        assert_eq!(s.persist(key::BALL), 1);
        assert_eq!(s.persist(7), 4000);
        let h = only_ball(&s);
        drain(&mut s, h);
        s.advance(8);
        assert_eq!(s.persist(key::BALL), 2);
        healthy(&s);
    });
}
