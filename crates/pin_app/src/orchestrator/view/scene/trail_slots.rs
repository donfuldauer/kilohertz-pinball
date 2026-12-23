//! Which ball each trail history slot follows. A snapshot lists its balls
//! densely and without an identity, so a ball that leaves or joins the table
//! shifts the others. Balls are therefore matched from frame to frame by
//! position, velocity and profile.

use pin_core::snapshot::{BallState, MAX_BALLS};
use pin_render::trails::{TELEPORT_MIN_DISTANCE_M, is_teleport};

/// The trail slot of one ball of a snapshot.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(super) struct Assigned {
    /// Index of the slot, below [`MAX_BALLS`].
    pub slot: usize,
    /// The ball is new in this slot, whose older points are not its own.
    pub joined: bool,
}

/// The ball each slot followed in the last recorded frame.
#[derive(Clone, Debug, Default)]
pub(super) struct TrailSlots([Option<BallState>; MAX_BALLS]);

impl TrailSlots {
    /// The slot of each ball of a snapshot `elapsed` ticks after the last one
    /// (`None`: the first one, or the tick went backwards; every ball joins).
    ///
    /// Pairs that can be one ball ([`mismatch`]) match best first; every
    /// other ball joins the lowest slot no matched ball holds. Slots without
    /// a ball are forgotten. Never allocates.
    pub fn assign(
        &mut self,
        elapsed: Option<u64>,
        balls: &[BallState],
    ) -> [Option<Assigned>; MAX_BALLS] {
        let balls = &balls[..balls.len().min(MAX_BALLS)];
        let mut out = [None; MAX_BALLS];
        let mut previous = std::mem::take(&mut self.0);
        while let Some(ticks) = elapsed {
            let mut best: Option<(f32, usize, usize)> = None;
            for (slot, was) in previous.iter().enumerate() {
                let Some(was) = was else { continue };
                for (i, now) in balls.iter().enumerate() {
                    if out[i].is_none()
                        && let Some(m) = mismatch(was, now, ticks)
                        && best.is_none_or(|(least, ..)| m < least)
                    {
                        best = Some((m, slot, i));
                    }
                }
            }
            let Some((_, slot, i)) = best else { break };
            previous[slot] = None;
            self.0[slot] = Some(balls[i]);
            out[i] = Some(Assigned {
                slot,
                joined: false,
            });
        }
        for (ball, o) in balls.iter().zip(&mut out) {
            if o.is_none()
                && let Some(slot) = self.0.iter().position(Option::is_none)
            {
                self.0[slot] = Some(*ball);
                *o = Some(Assigned { slot, joined: true });
            }
        }
        out
    }
}

/// How far (m) `now` is from where `was` should be after `ticks`, moving at
/// the mean of both velocities (exact for a collision half way); `None` when
/// they cannot be one ball: another profile, a teleport, or a longer way
/// than the faster of the two velocities covers plus
/// [`TELEPORT_MIN_DISTANCE_M`] (a kick and a stop between the frames).
fn mismatch(was: &BallState, now: &BallState, ticks: u64) -> Option<f32> {
    if was.profile != now.profile || is_teleport(was.position_m, now.position_m, ticks) {
        return None;
    }
    let length = |v: [f32; 3]| (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    let dt = ticks as f32 * 1.0e-3;
    let way: [f32; 3] = std::array::from_fn(|k| now.position_m[k] - was.position_m[k]);
    let reach = length(was.velocity_m_s).max(length(now.velocity_m_s)) * dt;
    if length(way) > reach + TELEPORT_MIN_DISTANCE_M {
        return None;
    }
    let miss = length(std::array::from_fn(|k| {
        way[k] - 0.5 * (was.velocity_m_s[k] + now.velocity_m_s[k]) * dt
    }));
    miss.is_finite().then_some(miss)
}

#[cfg(test)]
mod tests {
    use super::*;
    use pin_core::ProfileId;

    fn ball(x: f32, vx: f32) -> BallState {
        BallState {
            position_m: [x, 0.5, 0.0135],
            velocity_m_s: [vx, 0.0, 0.0],
            ..BallState::default()
        }
    }

    /// `(slot, joined)` of each ball.
    fn assign(s: &mut TrailSlots, elapsed: Option<u64>, balls: &[BallState]) -> Vec<(usize, bool)> {
        let out = s.assign(elapsed, balls);
        assert!(out[balls.len()..].iter().all(Option::is_none));
        out[..balls.len()]
            .iter()
            .map(|a| a.map(|a| (a.slot, a.joined)).expect("a slot per ball"))
            .collect()
    }

    #[test]
    fn touching_balls_keep_their_slots_when_the_first_leaves() {
        let mut s = TrailSlots::default();
        let row = [ball(0.1, 0.0), ball(0.127, 0.0), ball(0.154, 0.0)];
        assert_eq!(
            assign(&mut s, None, &row),
            [(0, true), (1, true), (2, true)]
        );
        assert_eq!(
            assign(&mut s, Some(16), &row[1..]),
            [(1, false), (2, false)]
        );
        // The freed slot goes to the next ball, wherever it is listed.
        assert_eq!(
            assign(&mut s, Some(16), &row),
            [(0, true), (1, false), (2, false)]
        );
    }

    #[test]
    fn crossing_and_colliding_balls_keep_their_slots() {
        // Side by side, listed in the other order after passing each other.
        let beside = |x, vx| {
            let mut b = ball(x, vx);
            b.position_m[1] += 0.03;
            b
        };
        let mut s = TrailSlots::default();
        assign(&mut s, None, &[ball(0.10, 2.0), beside(0.14, -2.0)]);
        assert_eq!(
            assign(&mut s, Some(20), &[beside(0.10, -2.0), ball(0.14, 2.0)]),
            [(1, false), (0, false)]
        );
        // A rolling ball hits a resting one half way and stops there.
        let mut s = TrailSlots::default();
        assign(&mut s, None, &[ball(0.10, 2.0), ball(0.147, 0.0)]);
        assert_eq!(
            assign(&mut s, Some(20), &[ball(0.12, 0.0), ball(0.167, 2.0)]),
            [(0, false), (1, false)]
        );
    }

    #[test]
    fn a_ball_that_cannot_be_the_old_one_joins() {
        let other = BallState {
            profile: ProfileId(1),
            ..ball(0.1, 0.0)
        };
        for (elapsed, now) in [
            (Some(16), ball(0.3, 0.0)),
            (Some(16), other),
            (Some(16), ball(f32::NAN, 0.0)),
            (Some(5000), ball(0.1, 0.0)),
            (None, ball(0.1, 0.0)),
        ] {
            let mut s = TrailSlots::default();
            assign(&mut s, None, &[ball(0.1, 0.0)]);
            assert_eq!(assign(&mut s, elapsed, &[now]), [(0, true)], "{now:?}");
        }
        let mut s = TrailSlots::default();
        assign(&mut s, None, &[ball(0.1, 0.0)]);
        assert_eq!(assign(&mut s, Some(16), &[ball(0.18, 5.0)]), [(0, false)]);
    }

    #[test]
    fn a_full_table_gives_every_ball_its_own_slot() {
        let mut s = TrailSlots::default();
        let mut row: [BallState; MAX_BALLS] = std::array::from_fn(|i| ball(0.03 * i as f32, 0.0));
        assign(&mut s, None, &row);
        row[4] = ball(2.0, 0.0);
        row.reverse();
        let got = assign(&mut s, Some(16), &row);
        for (i, &(slot, joined)) in got.iter().enumerate() {
            assert_eq!(slot, MAX_BALLS - 1 - i);
            assert_eq!(joined, slot == 4);
        }
    }
}
