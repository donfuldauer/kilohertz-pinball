//! Ball search: the engine frees a ball that rests where no player control
//! reaches it, on every table and without the table's rules knowing.
//!
//! It runs in tick step 3, directly after the command queue is applied, on
//! the ball states the previous tick left. Until it acts it only reads the
//! simulation, so play in which no ball rests is bit-identical with the
//! search on or off ([`Simulation::set_ball_search`]).
//!
//! # Rest
//!
//! A ball rests by the rules of the soak's
//! [`GameMonitor`](crate::autoplay::GameMonitor): slower than
//! [`REST_SPEED_M_S`] for consecutive ticks, or within [`REST_RADIUS_M`] of
//! an anchor point, which moves to the ball whenever the ball leaves that
//! circle. When either clock reaches [`REST_TICKS`] the search is active for
//! the ball, until the ball leaves the circle, is excluded, or is returned.
//!
//! # Exclusions
//!
//! A tick in which a player control or a mechanism holds the ball resets
//! both clocks: on an energised flipper's bat, near a plunger, in the column
//! between a plunger and its lane dispenser's exit (on the plunger's layer),
//! near a VUK whose switch is closed, held by a VUK, in range of a powered
//! magnet, or in a closed trough zone. A paused game does not tick. Tilt,
//! ball save and multiball are not exclusions.
//!
//! # Steps
//!
//! 1. **Pulses.** From [`REST_TICKS`] to [`RETURN_TICKS`] one coil every
//!    [`PULSE_INTERVAL_TICKS`] is pulsed for [`PULSE_MS`], each once, by
//!    ascending mech index. Only coils that drive nothing but bumpers, slings
//!    and kickbacks take part, and none is pulsed while another ball is held
//!    or on the move.
//! 2. **Return.** At [`RETURN_TICKS`] the ball is moved to a dispenser's
//!    exit, keeping its handle and profile. A ball the search pulsed for less
//!    than [`REPEAT_WINDOW_TICKS`] ago is returned at [`REST_TICKS`]. On a
//!    table without a dispenser the ball drains through the first trough.
//!
//! The rules see a return as a ball that rolled: no switch edge, no drain and
//! no script call. [`SimCounters`](crate::SimCounters) counts pulses, freed
//! and returned balls.
//!
//! The search draws no random number and never allocates while stepping. Its
//! state is neither in [`Simulation::state_hash`] nor in recordings; it
//! follows from the ball states, so a replay repeats it.

mod clocks;
mod plan;

pub(crate) use clocks::{BallSearch, Cause, SearchEvent, Seen};
pub(crate) use plan::SearchPlan;

use glam::Vec3;
use pin_core::snapshot::MAX_BALLS;
use pin_physics::ball::{Ball, BallHandle as PhysHandle};

use crate::sim::set_bit;
use crate::{BallHandle, Simulation};

/// Ticks a ball rests before the search acts on it (12 s: later than the
/// soak's stuck-ball detector, which therefore still reports every such ball).
pub const REST_TICKS: u64 = 12_000;

/// Ticks from one coil pulse to the next.
pub const PULSE_INTERVAL_TICKS: u64 = 250;

/// Length of a coil pulse, ms.
pub const PULSE_MS: u16 = 25;

/// Ticks a ball rests before it is returned to a dispenser.
pub const RETURN_TICKS: u64 = 15_000;

/// Least ticks between two returns.
pub const RETURN_SPACING_TICKS: u64 = 2_000;

/// A ball that rests again this soon (ticks) after the search pulsed coils
/// for it is returned without another round of pulses.
pub const REPEAT_WINDOW_TICKS: u64 = 60_000;

/// Speed below which a ball counts as slow, m/s.
pub const REST_SPEED_M_S: f32 = 0.01;

/// Radius of the circle a resting ball stays in, m (one ball diameter).
pub const REST_RADIUS_M: f32 = 0.027;

/// No coil is pulsed while another ball has stayed in its circle for fewer
/// ticks than this.
pub const SETTLED_TICKS: u64 = 1_000;

/// Free space a returned ball needs around it at the exit, m.
pub const EXIT_CLEARANCE_M: f32 = 0.005;

/// How far ahead of a plunger its lane dispenser's exit may be, m.
pub const LANE_REACH_M: f32 = 0.3;

impl Simulation {
    /// Turns the [ball search](crate::ball_search) on (the default) or off
    /// and restarts its clocks. For tests and measurements: the setting is
    /// not recorded, so recordings always replay with the search on.
    pub fn set_ball_search(&mut self, enabled: bool) {
        self.search.restart(enabled);
    }

    /// The end of tick step 3: advances the search and lets it act.
    pub(crate) fn run_ball_search(&mut self) {
        if !self.search.begin_tick() {
            return;
        }
        let mut seen: [Option<Seen>; MAX_BALLS] = [None; MAX_BALLS];
        for (h, b) in self.solver.balls() {
            let slot = usize::from(h.0);
            seen[slot] = Some(Seen {
                generation: self.generations[slot],
                position: b.position,
                slow: b.velocity.length() < REST_SPEED_M_S,
                excluded: self.search_excludes(h, b),
            });
        }
        let freed = self.search.update(self.tick, &seen);
        self.count_freed(freed);
        self.return_resting_ball();
        let mechs = &self.mechs;
        if let Some(coil) = self
            .search
            .next_pulse(self.tick, &self.search_plan.coils, |c| mechs.coil_on(c))
        {
            self.mechs.fire_coil(coil, PULSE_MS);
            self.push_haptic(coil.0);
            let n = &mut self.counters.ball_search_pulses;
            *n = n.saturating_add(1);
        }
    }

    fn count_freed(&mut self, n: u32) {
        self.counters.balls_freed = self.counters.balls_freed.saturating_add(n);
    }

    /// Tells the search that the ball in `slot` drained in this tick.
    pub(crate) fn search_drained(&mut self, slot: usize) {
        if self.search.drained(slot) {
            self.count_freed(1);
        }
    }

    /// Returns the first ball that is due and can be placed.
    fn return_resting_ball(&mut self) {
        for slot in 0..MAX_BALLS {
            let h = PhysHandle(slot as u8);
            if !self.search.due(self.tick, slot) {
                continue;
            }
            let Some(ball) = self.solver.ball(h).copied() else {
                continue;
            };
            if let Some(exit) = self.search_plan.exit(ball.profile) {
                let (id, position, velocity) = self.dispensers[exit];
                if !self.exit_is_clear(h, &ball, position) {
                    continue;
                }
                if let Some(b) = self.solver.ball_mut(h) {
                    *b = Ball::new(ball.profile, position);
                    b.velocity = velocity;
                }
                self.prev_positions[slot] = position;
                self.mechs.release_ball(h);
                self.search
                    .returned(self.tick, slot, Cause::Returned(id), position);
                let n = &mut self.counters.balls_returned;
                *n = n.saturating_add(1);
            } else if let Some(trough) = self.troughs.first() {
                // As a drain in tick step 4, whose physics step merges the
                // trough's switch into this tick's drains.
                set_bit(&mut self.search_drains, trough.switch.index(), true);
                self.counters.balls_drained = self.counters.balls_drained.saturating_add(1);
                self.search
                    .returned(self.tick, slot, Cause::Drained, ball.position);
                self.remove_slot(slot);
            } else {
                return;
            }
            self.count_freed(1);
            return;
        }
    }

    /// Whether ball `h` fits at `exit` beside every other ball.
    fn exit_is_clear(&self, h: PhysHandle, ball: &Ball, exit: Vec3) -> bool {
        let radius = |b: &Ball| {
            self.solver
                .profiles()
                .get(b.profile.index())
                .map_or(0.0, |p| p.radius_m())
        };
        let own = radius(ball);
        self.solver
            .balls()
            .all(|(o, b)| o == h || b.position.distance(exit) > own + radius(b) + EXIT_CLEARANCE_M)
    }

    /// What the search did in the last tick.
    pub(crate) fn search_events(&self) -> &[SearchEvent] {
        self.search.events()
    }

    /// The handle of the ball that had `generation` in `slot`.
    pub(crate) fn search_handle(e: &SearchEvent) -> BallHandle {
        BallHandle {
            slot: e.slot,
            generation: e.generation,
        }
    }
}

#[cfg(test)]
mod tests;
