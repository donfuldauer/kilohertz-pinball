//! The per-ball clocks and the choice of what to do next. No simulation
//! types: the caller says what it sees and carries out the answers.

use arrayvec::ArrayVec;
use glam::Vec3;
use pin_core::ids::{CoilId, DispenserId};
use pin_core::snapshot::MAX_BALLS;

use super::{
    PULSE_INTERVAL_TICKS, REPEAT_WINDOW_TICKS, REST_RADIUS_M, REST_TICKS, RETURN_SPACING_TICKS,
    RETURN_TICKS, SETTLED_TICKS,
};

/// One ball as the search sees it this tick.
#[derive(Copy, Clone, Debug)]
pub(crate) struct Seen {
    /// Tells a new ball in the slot from the last one.
    pub generation: u32,
    pub position: Vec3,
    /// Slower than [`REST_SPEED_M_S`](super::REST_SPEED_M_S).
    pub slow: bool,
    /// Held by a player control or a mechanism.
    pub excluded: bool,
}

/// How a ball left its resting place.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub(crate) enum Cause {
    /// With no action of the search before it (a nudge, another ball).
    Moved,
    /// After coil pulses.
    Pulses,
    /// After another ball was returned.
    OtherReturned,
    /// Moved to this dispenser.
    Returned(DispenserId),
    /// Drained by the search: the table has no dispenser.
    Drained,
}

/// Something the search did, for the soak's monitor.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct SearchEvent {
    pub slot: u8,
    pub generation: u32,
    /// Where the ball rested.
    pub position: Vec3,
    /// `None`: a coil was pulsed for the ball. `Some`: the ball is free.
    pub freed: Option<Cause>,
}

/// A slot gets at most a pulse, a leave or return and a drain per tick.
const EVENTS: usize = 3 * MAX_BALLS;

#[derive(Copy, Clone, Debug)]
struct Clock {
    generation: u32,
    position: Vec3,
    anchor: Vec3,
    slow: u64,
    near: u64,
    excluded: bool,
    /// Set when a clock reaches [`REST_TICKS`], until the ball leaves its
    /// circle, is excluded or is returned.
    resting: bool,
    /// This rest follows pulses for the same ball: return it at once.
    repeat: bool,
    /// Next entry of the coil list.
    next_coil: usize,
    cause: Cause,
    last_pulse: Option<u64>,
}

impl Clock {
    fn new(s: &Seen) -> Self {
        Self {
            generation: s.generation,
            position: s.position,
            anchor: s.position,
            slow: 0,
            near: 0,
            excluded: false,
            resting: false,
            repeat: false,
            next_coil: 0,
            cause: Cause::Moved,
            last_pulse: None,
        }
    }

    fn rested(&self) -> u64 {
        self.slow.max(self.near)
    }

    /// Whether the search may act on the ball now.
    fn active(&self) -> bool {
        self.resting && self.rested() >= REST_TICKS
    }

    fn clear(&mut self) {
        self.slow = 0;
        self.near = 0;
        self.resting = false;
    }
}

/// The search's state: fixed size, no allocation.
#[derive(Clone, Debug)]
pub(crate) struct BallSearch {
    enabled: bool,
    clocks: [Option<Clock>; MAX_BALLS],
    last_pulse: Option<u64>,
    last_return: Option<u64>,
    events: ArrayVec<SearchEvent, EVENTS>,
}

/// Whether `span` ticks have passed since `last`.
fn elapsed(tick: u64, last: Option<u64>, span: u64) -> bool {
    last.is_none_or(|t| tick.saturating_sub(t) >= span)
}

impl BallSearch {
    pub fn new() -> Self {
        Self {
            enabled: true,
            clocks: [None; MAX_BALLS],
            last_pulse: None,
            last_return: None,
            events: ArrayVec::new(),
        }
    }

    /// Forgets everything.
    pub fn restart(&mut self, enabled: bool) {
        *self = Self {
            enabled,
            ..Self::new()
        };
    }

    /// Forgets the last tick's events; whether the search runs.
    pub fn begin_tick(&mut self) -> bool {
        self.events.clear();
        self.enabled
    }

    pub fn events(&self) -> &[SearchEvent] {
        &self.events
    }

    fn event(&mut self, slot: usize, c: &Clock, freed: Option<Cause>) {
        let _ = self.events.try_push(SearchEvent {
            slot: slot as u8,
            generation: c.generation,
            position: c.anchor,
            freed,
        });
    }

    /// Advances every clock by one tick; the number of balls that left their
    /// resting place.
    pub fn update(&mut self, tick: u64, seen: &[Option<Seen>; MAX_BALLS]) -> u32 {
        let mut freed = 0;
        for (slot, seen) in seen.iter().enumerate() {
            let Some(s) = seen.filter(|s| s.position.is_finite()) else {
                self.clocks[slot] = None;
                continue;
            };
            let mut c = self.clocks[slot]
                .filter(|c| c.generation == s.generation)
                .unwrap_or_else(|| Clock::new(&s));
            c.position = s.position;
            c.excluded = s.excluded;
            if s.position.distance(c.anchor) > REST_RADIUS_M {
                if c.resting {
                    freed += 1;
                    self.event(slot, &c, Some(c.cause));
                    c.clear();
                }
                c.anchor = s.position;
                c.near = 0;
            }
            if s.excluded {
                c.clear();
            } else {
                c.slow = if s.slow { c.slow + 1 } else { 0 };
                c.near += 1;
                if !c.resting && c.rested() >= REST_TICKS {
                    c.resting = true;
                    c.repeat = !elapsed(tick, c.last_pulse, REPEAT_WINDOW_TICKS + 1);
                    c.next_coil = 0;
                    c.cause = Cause::Moved;
                }
            }
            self.clocks[slot] = Some(c);
        }
        freed
    }

    /// Whether the ball in `slot` is to be returned in this tick.
    pub fn due(&self, tick: u64, slot: usize) -> bool {
        elapsed(tick, self.last_return, RETURN_SPACING_TICKS)
            && self.clocks[slot]
                .is_some_and(|c| c.active() && (c.repeat || c.rested() >= RETURN_TICKS))
    }

    /// The ball in `slot` was moved to `position` (or removed).
    pub fn returned(&mut self, tick: u64, slot: usize, cause: Cause, position: Vec3) {
        self.last_return = Some(tick);
        if let Some(mut c) = self.clocks[slot] {
            self.event(slot, &c, Some(cause));
            c.clear();
            c.anchor = position;
            c.position = position;
            self.clocks[slot] = (cause != Cause::Drained).then_some(c);
        }
        for (i, c) in self.clocks.iter_mut().enumerate() {
            if let Some(c) = c
                && i != slot
            {
                c.cause = Cause::OtherReturned;
            }
        }
    }

    /// The ball in `slot` drained: whether the search was active for it.
    pub fn drained(&mut self, slot: usize) -> bool {
        match self.clocks[slot].take() {
            Some(c) if c.resting => {
                self.event(slot, &c, Some(c.cause));
                true
            }
            _ => false,
        }
    }

    /// The coil of `coils` to pulse in this tick, for the ball that has
    /// rested longest (ties: the lowest slot).
    pub fn next_pulse(
        &mut self,
        tick: u64,
        coils: &[CoilId],
        is_on: impl Fn(CoilId) -> bool,
    ) -> Option<CoilId> {
        if !elapsed(tick, self.last_pulse, PULSE_INTERVAL_TICKS) {
            return None;
        }
        let mut target: Option<(usize, Clock)> = None;
        for (slot, c) in self.clocks.iter().enumerate() {
            if let Some(c) = c
                && c.active()
                && target.is_none_or(|(_, t)| c.rested() > t.rested())
            {
                target = Some((slot, *c));
            }
        }
        let (slot, mut c) = target?;
        if c.repeat || c.rested() >= RETURN_TICKS {
            return None;
        }
        let others_rest = self
            .clocks
            .iter()
            .enumerate()
            .filter(|&(i, _)| i != slot)
            .all(|(_, o)| o.is_none_or(|o| !o.excluded && o.near >= SETTLED_TICKS));
        if !others_rest {
            return None;
        }
        let left = coils.get(c.next_coil..)?;
        let skipped = left.iter().take_while(|&&coil| is_on(coil)).count();
        let coil = left.get(skipped).copied();
        c.next_coil += skipped + usize::from(coil.is_some());
        if coil.is_some() {
            self.last_pulse = Some(tick);
            c.last_pulse = Some(tick);
            c.cause = Cause::Pulses;
            self.event(slot, &c, None);
        }
        self.clocks[slot] = Some(c);
        coil
    }
}
