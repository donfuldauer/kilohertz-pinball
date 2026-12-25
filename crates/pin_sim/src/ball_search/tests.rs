use super::clocks::{BallSearch, Cause, Seen};
use super::plan::{self, Lane, coils, return_dispenser};
use super::*;
use pin_assets::validate::DispenserSi;
use pin_core::ids::{CoilId, DispenserId, ProfileId};
use pin_core::profiles::{BUILTIN_PROFILE_NAMES, builtin_profile};
use pin_core::schema::table::MechKind;

const COILS: [CoilId; 3] = [CoilId(4), CoilId(2), CoilId(9)];

fn at(x: f32) -> Seen {
    Seen {
        generation: 1,
        position: Vec3::new(x, 0.0, 0.0),
        slow: true,
        excluded: false,
    }
}

/// The search with the actions of a simulation: `(tick, slot)` per return and
/// `(tick, coil)` per pulse.
struct Rig {
    search: BallSearch,
    tick: u64,
    returns: Vec<(u64, usize)>,
    pulses: Vec<(u64, CoilId)>,
    freed: u32,
}

impl Rig {
    fn new() -> Self {
        Self {
            search: BallSearch::new(),
            tick: 0,
            returns: Vec::new(),
            pulses: Vec::new(),
            freed: 0,
        }
    }

    fn step(&mut self, balls: &[Option<Seen>]) {
        self.tick += 1;
        assert!(self.search.begin_tick());
        let mut seen = [None; MAX_BALLS];
        seen[..balls.len()].copy_from_slice(balls);
        self.freed += self.search.update(self.tick, &seen);
        if let Some(slot) = (0..MAX_BALLS).find(|&s| self.search.due(self.tick, s)) {
            self.returns.push((self.tick, slot));
            let to = Vec3::new(9.0, 0.0, 0.0);
            self.search
                .returned(self.tick, slot, Cause::Returned(DispenserId(0)), to);
        }
        if let Some(c) = self.search.next_pulse(self.tick, &COILS, |_| false) {
            self.pulses.push((self.tick, c));
        }
    }

    fn run(&mut self, ticks: u64, balls: &[Option<Seen>]) {
        for _ in 0..ticks {
            self.step(balls);
        }
    }

    fn last_cause(&self) -> Option<Cause> {
        self.search.events().last().and_then(|e| e.freed)
    }
}

/// Requirements 1 and 2: the search rests and excludes by the same constants
/// as the soak's detector, and acts after it.
#[test]
fn shared_constants_equal_the_monitors() {
    use crate::autoplay::{bot, monitor};
    assert_eq!(REST_SPEED_M_S, monitor::STUCK_SPEED_M_S);
    assert_eq!(REST_RADIUS_M, 2.0 * bot::BALL_RADIUS_M);
    assert_eq!(plan::BALL_RADIUS_M, bot::BALL_RADIUS_M);
    assert_eq!(plan::VUK_RADIUS_M, monitor::LOCK_RADIUS_M);
    assert_eq!(plan::PLUNGER_RADIUS_M, monitor::PLUNGER_RADIUS_M);
    assert_eq!(plan::CRADLE_MARGIN_M, monitor::CRADLE_MARGIN_M);
    const { assert!(REST_TICKS > monitor::DEFAULT_STUCK_TICKS) };
}

/// Requirement 1: one coil every 250 ticks from the rest time, each once in
/// list order, then the return.
#[test]
fn pulses_go_through_the_list_once_and_the_return_follows() {
    let mut r = Rig::new();
    r.run(RETURN_TICKS, &[Some(at(0.0))]);
    let t = REST_TICKS;
    assert_eq!(
        r.pulses,
        [
            (t, COILS[0]),
            (t + PULSE_INTERVAL_TICKS, COILS[1]),
            (t + 2 * PULSE_INTERVAL_TICKS, COILS[2]),
        ]
    );
    assert_eq!(r.returns, [(RETURN_TICKS, 0)]);
    assert_eq!(r.last_cause(), Some(Cause::Returned(DispenserId(0))));
}

/// Requirement 1: a coil that is on is passed over for the next one.
#[test]
fn a_coil_that_is_on_is_skipped() {
    let mut s = BallSearch::new();
    let mut seen = [None; MAX_BALLS];
    seen[0] = Some(at(0.0));
    let mut fired = Vec::new();
    for t in 1..RETURN_TICKS {
        s.update(t, &seen);
        fired.extend(s.next_pulse(t, &COILS, |c| c == COILS[0]));
    }
    assert_eq!(fired, COILS[1..]);
}

/// Requirement 1: the displacement clock counts at any speed; leaving the
/// circle moves the anchor and restarts it.
#[test]
fn the_anchor_moves_when_the_ball_leaves_its_circle() {
    let rattle = |x: f32| Seen {
        slow: false,
        ..at(x)
    };
    let mut r = Rig::new();
    for i in 0..REST_TICKS - 1 {
        r.step(&[Some(rattle(if i % 2 == 0 { 0.0 } else { 0.026 }))]);
    }
    assert!(r.pulses.is_empty());
    // 28 mm away: a new anchor, and a full rest from there.
    r.run(REST_TICKS - 1, &[Some(rattle(0.028))]);
    assert!(r.pulses.is_empty() && r.freed == 0);
    r.step(&[Some(rattle(0.028))]);
    assert_eq!(r.pulses.len(), 1);
}

/// Requirement 1: a ball creeping below 1 cm/s rests by the speed clock.
#[test]
fn a_creeping_ball_rests_by_the_speed_clock() {
    let mut r = Rig::new();
    for i in 0..REST_TICKS {
        r.step(&[Some(at(i as f32 * 5.0e-6))]);
    }
    assert_eq!(r.pulses.len(), 1);
}

/// Requirement 2: one excluded tick restarts both clocks, and ends a search
/// without counting the ball as freed. A new ball in the slot starts afresh.
#[test]
fn an_excluded_tick_or_a_new_ball_restarts_the_clocks() {
    let held = Seen {
        excluded: true,
        ..at(0.0)
    };
    let next = Seen {
        generation: 2,
        ..at(0.0)
    };
    for reset in [held, next] {
        let mut r = Rig::new();
        r.run(REST_TICKS - 1, &[Some(at(0.0))]);
        r.step(&[Some(reset)]);
        let after = Seen {
            excluded: false,
            ..reset
        };
        let more = REST_TICKS - u64::from(!reset.excluded) - 1;
        r.run(more, &[Some(after)]);
        assert!(r.pulses.is_empty());
        r.step(&[Some(after)]);
        assert_eq!(r.pulses.len(), 1);
        r.step(&[Some(held)]);
        r.run(5_000, &[Some(held)]);
        assert_eq!((r.pulses.len(), r.returns.len(), r.freed), (1, 0, 0));
    }
}

/// Requirement 2: no coil is pulsed while another ball is held or moves; the
/// return does not wait for that.
#[test]
fn pulses_wait_for_every_other_ball_to_settle() {
    let held = Seen {
        excluded: true,
        ..at(0.5)
    };
    let mut r = Rig::new();
    r.run(REST_TICKS + 400, &[Some(at(0.0)), Some(held)]);
    assert!(r.pulses.is_empty());
    // Settled for 1,000 ticks: the pulses start.
    r.run(SETTLED_TICKS - 1, &[Some(at(0.0)), Some(at(0.5))]);
    assert!(r.pulses.is_empty());
    r.step(&[Some(at(0.0)), Some(at(0.5))]);
    assert_eq!(r.pulses, [(REST_TICKS + 400 + SETTLED_TICKS, COILS[0])]);
    let mut r = Rig::new();
    r.run(RETURN_TICKS, &[Some(at(0.0)), Some(held)]);
    assert!(r.pulses.is_empty());
    assert_eq!(r.returns, [(RETURN_TICKS, 0)]);
}

/// Requirement 1: a ball that rests again within 60 s of a pulse made for it
/// goes straight to the return; one tick later it is searched for again.
#[test]
fn a_repeat_within_the_window_returns_at_the_rest_time() {
    for (gap, direct) in [(0, true), (1, false)] {
        let mut r = Rig::new();
        r.run(REST_TICKS, &[Some(at(0.0))]);
        let pulsed = r.tick;
        r.step(&[Some(at(1.0))]);
        assert_eq!(r.freed, 1);
        assert_eq!(r.last_cause(), Some(Cause::Pulses));
        // On the move until the rest that ends at the edge of the window.
        let rest_at = pulsed + REPEAT_WINDOW_TICKS + gap;
        let mut x = 1.0;
        while r.tick < rest_at - REST_TICKS {
            x += 0.05;
            r.step(&[Some(Seen {
                slow: false,
                ..at(x)
            })]);
        }
        r.run(REST_TICKS, &[Some(at(x + 1.0))]);
        assert_eq!(r.tick, rest_at);
        assert_eq!(r.returns.len(), usize::from(direct), "gap {gap}");
        assert_eq!(r.pulses.len(), 2 - usize::from(direct), "gap {gap}");
    }
}

/// Requirement 1: two balls due together are returned 2,000 ticks apart, the
/// lowest slot first.
#[test]
fn returns_are_spaced() {
    let mut r = Rig::new();
    r.run(RETURN_TICKS, &[Some(at(0.0)), Some(at(0.1))]);
    assert_eq!(r.returns, [(RETURN_TICKS, 0)]);
    r.run(RETURN_SPACING_TICKS, &[Some(at(9.0)), Some(at(0.1))]);
    assert_eq!(
        r.returns,
        [(RETURN_TICKS, 0), (RETURN_TICKS + RETURN_SPACING_TICKS, 1)]
    );
}

/// Requirement 4: a ball that rolls away once its neighbour was returned is
/// freed, and the event says why.
#[test]
fn a_ball_freed_by_its_neighbours_return_says_so() {
    let mut r = Rig::new();
    r.run(RETURN_TICKS, &[Some(at(0.0)), Some(at(0.1))]);
    r.step(&[Some(at(9.0)), Some(at(0.3))]);
    assert_eq!(r.freed, 1);
    assert_eq!(r.last_cause(), Some(Cause::OtherReturned));
}

/// Requirement 4: a ball that drains while the search is active is freed; one
/// that drains in play is not.
#[test]
fn a_drain_counts_as_freed_only_during_a_search() {
    let mut r = Rig::new();
    r.run(REST_TICKS - 1, &[Some(at(0.0))]);
    assert!(!r.search.clone().drained(0));
    r.step(&[Some(at(0.0))]);
    assert!(r.search.drained(0));
    assert!(!r.search.drained(0));
}

/// Requirement 1: coils of bumpers, slings and kickbacks only, once each, in
/// mech order; never one shared with another kind, a flipper or a motor.
#[test]
fn only_harmless_coils_are_pulsed() {
    let c = |n| Some(CoilId(n));
    let mechs = [
        (MechKind::Sling, c(7)),
        (MechKind::Vuk, c(1)),
        (MechKind::Bumper, c(3)),
        (MechKind::Bumper, None),
        (MechKind::Kickback, c(2)),
        (MechKind::Bumper, c(7)),
        (MechKind::Plunger, c(4)),
        (MechKind::DropTarget, c(5)),
        (MechKind::Gate, c(6)),
        (MechKind::Diverter, c(8)),
        (MechKind::Sling, c(6)),
        (MechKind::Bumper, c(10)),
    ];
    assert_eq!(
        coils(&mechs, &[]),
        [CoilId(7), CoilId(3), CoilId(2), CoilId(10)]
    );
    assert_eq!(
        coils(&mechs, &[CoilId(3), CoilId(10)]),
        [CoilId(7), CoilId(2)]
    );
}

fn dispenser(id: u16, exit_mm: [f32; 2], contents: &[&str]) -> DispenserSi {
    DispenserSi {
        id: DispenserId(id),
        name: format!("d{id}"),
        exit_position_m: [exit_mm[0] * 1.0e-3, exit_mm[1] * 1.0e-3, 0.0135],
        exit_velocity_m_s: [0.0; 3],
        contents: contents.iter().map(|n| profile(n)).collect(),
    }
}

fn profile(name: &str) -> ProfileId {
    crate::sim::profile_id(name).unwrap()
}

fn chosen(d: &[DispenserSi], lanes: &[Lane], name: &str) -> Option<u16> {
    let all: Vec<_> = BUILTIN_PROFILE_NAMES
        .iter()
        .filter_map(|n| builtin_profile(n))
        .collect();
    return_dispenser(d, lanes, &all, profile(name)).map(|i| d[i].id.0)
}

/// Requirement 1: the return goes to a dispenser that can hold the ball, a
/// shooter-lane one first, then the lowest id; any when none can hold it.
#[test]
fn the_return_dispenser_fits_the_ball() {
    let lane = Lane {
        origin: glam::Vec2::new(0.492, 0.05),
        dir: glam::Vec2::Y,
        layer: 0,
        exit: Some(0.11),
    };
    let glo = dispenser(1, [257.0, 668.0], &["uv_globall"]);
    let feed = dispenser(2, [492.0, 160.0], &["standard_steel"]);
    let xl = dispenser(3, [55.0, 210.0], &["jumbo_xl_resin"]);
    let all = [xl, feed, glo];
    // The Glo-Ball goes to the lane although its own feed has a lower id.
    assert_eq!(chosen(&all, &[lane], "uv_globall"), Some(2));
    assert_eq!(chosen(&all, &[lane], "standard_steel"), Some(2));
    assert_eq!(chosen(&all, &[lane], "jumbo_xl_resin"), Some(3));
    // No plunger: the lowest id that fits.
    assert_eq!(chosen(&all, &[], "standard_steel"), Some(1));
    // None fits: the lowest id. No dispenser at all: none.
    assert_eq!(chosen(&all[1..], &[lane], "jumbo_xl_resin"), Some(1));
    assert_eq!(chosen(&[], &[lane], "standard_steel"), None);
    // Too far ahead, behind, or beside the axis: not a lane dispenser.
    for exit in [[492.0, 360.0], [492.0, 40.0], [470.0, 160.0]] {
        let d = [
            dispenser(1, [100.0, 100.0], &["standard_steel"]),
            dispenser(2, exit, &["standard_steel"]),
        ];
        assert_eq!(chosen(&d, &[lane], "standard_steel"), Some(1), "{exit:?}");
    }
}

/// Requirement 2: the lane holds a ball up to one radius past the exit and
/// one radius off the axis.
#[test]
fn the_lane_column_ends_past_the_exit() {
    let lane = Lane {
        origin: glam::Vec2::new(0.492, 0.05),
        dir: glam::Vec2::Y,
        layer: 0,
        exit: Some(0.11),
    };
    let holds = |x: f32, y: f32| lane.holds(Vec3::new(x, y, 0.0135), 0.0135);
    assert!(holds(0.492, 0.12) && holds(0.504, 0.173) && holds(0.480, 0.05));
    assert!(!holds(0.492, 0.175) && !holds(0.507, 0.12) && !holds(0.492, 0.04));
    let open = Lane { exit: None, ..lane };
    assert!(!open.holds(Vec3::new(0.492, 0.12, 0.0), 0.0135));
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(48))]
    /// Requirements 1 and 2: whatever a ball does before, the search never
    /// acts on it before it has rested for REST_TICKS, and a ball that rests
    /// is always returned by RETURN_TICKS.
    #[test]
    fn acts_after_the_rest_time_and_by_the_return_time(
        spans in proptest::collection::vec((0u8..3, 1u64..11_900), 0..6),
        x in -1.0f32..1.0,
    ) {
        let mut r = Rig::new();
        let mut p = x;
        for (kind, ticks) in spans {
            for _ in 0..ticks {
                match kind {
                    0 => p += 0.03,
                    1 => {}
                    _ => p += 1.0e-4,
                }
                r.step(&[Some(Seen { excluded: kind == 1, slow: false, ..at(p) })]);
            }
            proptest::prop_assert!(r.pulses.is_empty() && r.returns.is_empty() && r.freed == 0);
            // Every span ends in a new place, as a held ball let go does.
            p += 0.05;
        }
        let start = r.tick;
        r.run(REST_TICKS - 1, &[Some(at(p))]);
        proptest::prop_assert!(r.pulses.is_empty() && r.returns.is_empty());
        r.run(RETURN_TICKS - REST_TICKS + 1, &[Some(at(p))]);
        proptest::prop_assert_eq!(r.pulses.first().map(|p| p.0), Some(start + REST_TICKS));
        proptest::prop_assert_eq!(&r.returns, &[(start + RETURN_TICKS, 0)]);
    }
}
