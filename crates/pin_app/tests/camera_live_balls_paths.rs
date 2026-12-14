//! REQ-CAM-005. Only the matched trailing captive path may be removed.
mod support;

use pin_app::orchestrator::{TableVisuals, validate_table};
use pin_core::FrameStateSnapshot;
use pin_core::snapshot::BallState;

#[test]
fn crossing_balls_layers_and_full_snapshots() {
    support::on_big_stack(|| {
        let checked = validate_table(support::greybox_bundle()).unwrap();
        let feed = TableVisuals::of(&checked).parts.camera_feed;
        let captive = BallState {
            position_m: [0.330, 0.480, 0.0135],
            velocity_m_s: [0.0, -0.09, 0.0],
            ..Default::default()
        };
        let mut snap = FrameStateSnapshot {
            ball_count: 1,
            ..Default::default()
        };
        snap.balls[0] = captive;
        assert!(feed.live(&snap).is_empty());
        for live in [
            BallState {
                position_m: [0.330, 0.430, 0.0135],
                ..captive
            },
            BallState {
                position_m: [0.330, 0.480, 0.060],
                ..captive
            },
            BallState {
                layer: 1,
                ..captive
            },
            BallState {
                velocity_m_s: [0.21, 0.0, 0.0],
                ..captive
            },
            BallState {
                angular_velocity_rad_s: [0.0, 0.0, 1.0],
                ..captive
            },
        ] {
            snap.balls[0] = live;
            snap.ball_count = 1;
            assert_eq!(feed.live(&snap), &[live]);
            snap.balls[1] = captive;
            snap.ball_count = 2;
            assert_eq!(feed.live(&snap), &[live]);
            snap.balls.fill(live);
            snap.ball_count = u8::MAX;
            assert_eq!(feed.live(&snap), snap.balls());
        }
    });
}
