//! `HostCommandQueue` application.
//!
//! Owner: Subphase 2.5. Stub created by Subphase 1.1.
//!
//! Tick step 3: everything the script queued in step 2 (or in
//! `on_init`) is applied list by list, in the order of the table below, and
//! each list in the order it was queued. The queue is kept until the next
//! tick's step 2 clears it (before the first script call), so
//! [`Simulation::last_commands`] can show it read-only. Nothing allocates.
//!
//! | list | effect |
//! |---|---|
//! | `coil_pulses (coil, ms)` | a flipper coil is energised for `ms` ticks from this tick (from tick 1 for `on_init`); mech coils ([`MechSet::fire_coil`](pin_physics::mech::MechSet::fire_coil)); a gate's coil opens it for `ms` ticks; a haptic impulse (for a flipper coil only when it energises the flipper) |
//! | `coil_holds (coil, on)` | flipper hold, [`MechSet::hold_coil`](pin_physics::mech::MechSet::hold_coil), gate hold; a haptic impulse when switched on (not when already held) |
//! | `magnets (magnet, power)` | the solver magnet's power (clamped `0..=1`) |
//! | `zippers (flipper, on)` | [`FlipperSet::set_zipper`](pin_physics::flipper::FlipperSet::set_zipper) |
//! | `diverters (diverter, on)` | enables the diverter's `on` colliders and disables its `off` ones (or the reverse) |
//! | `ball_spawns (dispenser, profile)` | a ball of `profile` at the dispenser's exit with its exit velocity (layer 0); counted as failed when the slot arena is full or an id is unknown |
//! | `lamps`, `gi_tint` | the snapshot's lamp intensities (clamped `0..=1`) and GI tint |
//! | `scores (player, score)` | stored for [`Simulation::score`] (0-based players below [`MAX_PLAYERS`](crate::MAX_PLAYERS); the host only stores what scripts report) |
//! | `persist_writes (key, value)` | `HostView::persist` |
//! | `display_scenes`, `sounds`, `scores` | also copied (replacing the previous tick's) for [`Simulation::display_scenes`], [`Simulation::sound_commands`] and [`Simulation::score_reports`]: output only, never read back by the sim (Subphase 6.0 routes them to the displays and the mixer) |
//!
//! **Pulses before holds.** Every `coil_pulses` entry of a tick is applied
//! before any `coil_holds` entry, whatever the order of the calls. Releasing
//! a coil also ends its pulse, so a release queued in the same tick as a
//! pulse of the same coil always cancels the pulse, even when the script
//! pulsed the coil after releasing it. This is deliberate: the releases queued
//! when a script faults must win over anything it queued before. A script that
//! wants to pulse a coil it has just released does so on the next tick.

use pin_core::CoilId;
use pin_physics::ball::Ball;

use crate::sim::{Simulation, set_bit};

fn unit(v: f32) -> f32 {
    if v.is_nan() { 0.0 } else { v.clamp(0.0, 1.0) }
}

impl Simulation {
    /// Whether `coil` drives a flipper: its haptic impulse is the flipper's
    /// energise edge (`collect_flipper_haptics`), not the command.
    fn is_flipper_coil(&self, coil: CoilId) -> bool {
        self.drives.iter().any(|d| d.coil == coil)
    }

    /// A haptic impulse for every coil that this tick's `coil_holds` leave
    /// held and that was not held before them. Releasing and holding a coil
    /// again in one tick never switches it off, so it counts as held.
    fn collect_hold_haptics(&mut self) {
        for i in 0..self.cmd.coil_holds.len() {
            let (coil, on) = self.cmd.coil_holds[i];
            let last = !self.cmd.coil_holds[i + 1..].iter().any(|h| h.0 == coil);
            if !last {
                continue;
            }
            let word = &mut self.held_coils[coil.index() / 64];
            let b = 1u64 << (coil.index() % 64);
            let was = *word & b != 0;
            *word = if on { *word | b } else { *word & !b };
            if on && !was && !self.is_flipper_coil(coil) {
                self.push_haptic(coil.0);
            }
        }
    }

    /// Applies the command queue: tick step 3, or after `on_init` in
    /// `load`. The queue is not cleared here: step 2 of the next tick
    /// clears it, so [`Simulation::last_commands`] shows what was applied.
    ///
    /// `first_physics_tick` is the first tick whose physics step sees the
    /// commands: the current tick in step 3, tick 1 after `on_init` (load
    /// runs no physics). A flipper or gate pulse of `ms` is energised for
    /// the `ms` ticks from there.
    pub(crate) fn apply_commands(&mut self, first_physics_tick: u64) {
        for i in 0..self.cmd.coil_pulses.len() {
            let (coil, ms) = self.cmd.coil_pulses[i];
            let until = first_physics_tick.saturating_add(u64::from(ms));
            for d in &mut self.drives {
                if d.coil == coil {
                    d.pulse_until = d.pulse_until.max(until);
                }
            }
            for g in &mut self.gates {
                if g.coil == Some(coil) {
                    g.pulse_until = g.pulse_until.max(until);
                }
            }
            self.mechs.fire_coil(coil, ms);
            if ms > 0 && !self.is_flipper_coil(coil) {
                self.push_haptic(coil.0);
            }
        }
        for i in 0..self.cmd.coil_holds.len() {
            let (coil, on) = self.cmd.coil_holds[i];
            for d in &mut self.drives {
                if d.coil == coil {
                    d.held = on;
                    if !on {
                        d.pulse_until = 0;
                    }
                }
            }
            for g in &mut self.gates {
                if g.coil == Some(coil) {
                    g.held = on;
                    if !on {
                        g.pulse_until = 0;
                    }
                }
            }
            self.mechs.hold_coil(coil, on);
        }
        self.collect_hold_haptics();
        for &(magnet, power) in &self.cmd.magnets {
            if let Some(&(_, sid)) = self.magnets.iter().find(|(m, _)| *m == magnet) {
                self.solver.set_magnet_power(sid, power);
            }
        }
        for &(flipper, on) in &self.cmd.zippers {
            self.flippers.set_zipper(flipper, on);
        }
        for &(diverter, on) in &self.cmd.diverters {
            for d in &mut self.diverters {
                if d.id == diverter && d.active != on {
                    d.active = on;
                    for &c in &d.on {
                        self.world.set_enabled(c, on);
                    }
                    for &c in &d.off {
                        self.world.set_enabled(c, !on);
                    }
                }
            }
        }
        for i in 0..self.cmd.ball_spawns.len() {
            let (dispenser, profile) = self.cmd.ball_spawns[i];
            let exit = self
                .dispensers
                .iter()
                .find(|(d, _, _)| *d == dispenser)
                .map(|&(_, p, v)| (p, v));
            let added = exit.and_then(|(p, v)| {
                let mut ball = Ball::new(profile, p);
                ball.velocity = v;
                self.solver.add_ball(ball)
            });
            match added {
                Some(h) => {
                    self.adopt(h);
                }
                None => self.counters.spawns_failed = self.counters.spawns_failed.saturating_add(1),
            }
        }
        for &(lamp, v) in &self.cmd.lamps {
            if let Some(l) = self.lamps.get_mut(lamp.index()) {
                *l = unit(v);
            }
        }
        if let Some(t) = self.cmd.gi_tint {
            self.gi = t.map(unit);
        }
        for &(player, score) in &self.cmd.scores {
            if player >= crate::sim::MAX_PLAYERS {
                continue;
            }
            self.scores[usize::from(player)] = score;
            set_bit(&mut self.scores_reported, usize::from(player), true);
        }
        for &(key, value) in &self.cmd.persist_writes {
            if let Some(p) = self.view.persist.get_mut(key.index()) {
                *p = value;
            }
        }
        // Output-only copies for the host (6.0): fixed capacities equal to
        // the queue's, so nothing allocates or overflows.
        self.out_scenes.clear();
        self.out_scenes
            .try_extend_from_slice(&self.cmd.display_scenes)
            .expect("same capacity as the queue");
        self.out_sounds.clear();
        self.out_sounds
            .try_extend_from_slice(&self.cmd.sounds)
            .expect("same capacity as the queue");
        self.out_scores.clear();
        self.out_scores
            .try_extend_from_slice(&self.cmd.scores)
            .expect("same capacity as the queue");
    }
}
