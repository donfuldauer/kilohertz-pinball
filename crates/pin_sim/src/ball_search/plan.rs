//! What the search knows about a table, taken from the loaded table once.

use glam::{Vec2, Vec3};
use pin_assets::LoadedTable;
use pin_assets::validate::DispenserSi;
use pin_core::BallProfile;
use pin_core::flipper::FlipperShape;
use pin_core::fmath::max_f32;
use pin_core::ids::{CoilId, FlipperId, ProfileId, SwitchId};
use pin_core::schema::table::{MechKind, SwitchKind};
use pin_physics::ball::{Ball, BallHandle as PhysHandle};

use super::LANE_REACH_M;
use crate::Simulation;
use crate::sim::bit;

/// Radius of the standard ball the exclusion distances are measured with, m.
pub(crate) const BALL_RADIUS_M: f32 = 0.0135;

/// A ball this close to a VUK is held by it, m.
pub(crate) const VUK_RADIUS_M: f32 = 0.04;

/// A ball this close to a plunger waits in the shooter lane, m.
pub(crate) const PLUNGER_RADIUS_M: f32 = 0.06;

/// Reach beyond the bat of a flipper that holds a ball, m.
pub(crate) const CRADLE_MARGIN_M: f32 = 0.01;

/// A plunger and the lane ahead of it.
#[derive(Copy, Clone, Debug, PartialEq)]
pub(crate) struct Lane {
    pub origin: Vec2,
    /// Unit direction the plunger kicks in.
    pub dir: Vec2,
    pub layer: u8,
    /// Distance along `dir` to the furthest lane dispenser's exit, m;
    /// `None` when no dispenser feeds the lane.
    pub exit: Option<f32>,
}

impl Lane {
    /// `(distance along the axis, distance from it)` of `p`, m.
    fn along(&self, p: Vec2) -> (f32, f32) {
        let d = p - self.origin;
        (d.dot(self.dir), d.perp_dot(self.dir).abs())
    }

    /// Whether a dispenser with its exit at `p` feeds the lane, for a ball
    /// of `radius`; its distance along the axis.
    fn feeds(&self, p: Vec3, radius: f32) -> Option<f32> {
        let (ahead, off) = self.along(p.truncate());
        (off <= radius && (0.0..=LANE_REACH_M).contains(&ahead)).then_some(ahead)
    }

    /// Whether a ball of `radius` at `p` waits in the lane.
    pub fn holds(&self, p: Vec3, radius: f32) -> bool {
        let (ahead, off) = self.along(p.truncate());
        self.exit
            .is_some_and(|e| off <= radius && ahead >= 0.0 && ahead <= e + radius)
    }
}

struct Bat {
    id: FlipperId,
    layer: u8,
    reach: f32,
}

/// The table data of the search.
pub(crate) struct SearchPlan {
    /// Coils to pulse, by ascending mech index, each once.
    pub coils: Vec<CoilId>,
    /// Index of the return dispenser per profile.
    exits: Vec<Option<usize>>,
    lanes: Vec<Lane>,
    vuks: Vec<(Vec2, Option<SwitchId>)>,
    troughs: Vec<(Vec2, f32, SwitchId)>,
    bats: Vec<Bat>,
}

/// The coils the search pulses: those whose every mech in `mechs` is a
/// bumper, sling or kickback and that are not in `taken` (flippers, motors).
pub(crate) fn coils(mechs: &[(MechKind, Option<CoilId>)], taken: &[CoilId]) -> Vec<CoilId> {
    let kicks = |k| matches!(k, MechKind::Bumper | MechKind::Sling | MechKind::Kickback);
    let mut out = Vec::new();
    for coil in mechs.iter().filter_map(|m| m.1) {
        let all = mechs.iter().filter(|m| m.1 == Some(coil));
        if all.into_iter().all(|m| kicks(m.0)) && !taken.contains(&coil) && !out.contains(&coil) {
            out.push(coil);
        }
    }
    out
}

/// The dispenser (index) a ball of `profile` is returned to.
///
/// Of the dispensers whose contents include the profile or one at least as
/// large, one that feeds a plunger lane, then the lowest id; the lowest id of
/// all when none qualifies.
pub(crate) fn return_dispenser(
    dispensers: &[DispenserSi],
    lanes: &[Lane],
    profiles: &[BallProfile],
    profile: ProfileId,
) -> Option<usize> {
    let radius = |p: ProfileId| profiles.get(p.index()).map_or(0.0, BallProfile::radius_m);
    let own = radius(profile);
    let fits = |d: &DispenserSi| d.contents.iter().any(|&c| c == profile || radius(c) >= own);
    let feeds = |d: &DispenserSi| {
        let p = Vec3::from_array(d.exit_position_m);
        lanes.iter().any(|l| l.feeds(p, own).is_some())
    };
    let all = || dispensers.iter().enumerate();
    all()
        .filter(|(_, d)| fits(d))
        .min_by_key(|(_, d)| (!feeds(d), d.id))
        .or_else(|| all().min_by_key(|(_, d)| d.id))
        .map(|(i, _)| i)
}

/// The plunger lanes of `table`.
fn lanes(table: &LoadedTable) -> Vec<Lane> {
    let mut out = Vec::new();
    for m in table.mechs.iter().filter(|m| m.kind == MechKind::Plunger) {
        let Some(p) = m.position_m else { continue };
        let def = table.manifest.mechs.iter().find(|d| d.id == m.name);
        let angle = def.and_then(|d| d.angle_deg).unwrap_or(90.0).to_radians();
        let mut lane = Lane {
            origin: Vec2::new(p[0], p[1]),
            dir: Vec2::new(libm::cosf(angle), libm::sinf(angle)),
            layer: def.and_then(|d| d.layer).unwrap_or(0),
            exit: None,
        };
        for d in &table.dispensers {
            if let Some(a) = lane.feeds(Vec3::from_array(d.exit_position_m), BALL_RADIUS_M) {
                lane.exit = Some(lane.exit.map_or(a, |e| max_f32(e, a)));
            }
        }
        out.push(lane);
    }
    out
}

impl SearchPlan {
    /// The plan of `table`; `motors` are the coils of its motors.
    pub fn new(table: &LoadedTable, profiles: &[BallProfile], motors: &[CoilId]) -> Self {
        let lanes = lanes(table);
        let mut taken: Vec<CoilId> = table.flippers.iter().map(|f| f.coil).collect();
        taken.extend_from_slice(motors);
        let mechs: Vec<_> = table.mechs.iter().map(|m| (m.kind, m.coil)).collect();
        Self {
            coils: coils(&mechs, &taken),
            exits: (0..profiles.len())
                .map(|i| return_dispenser(&table.dispensers, &lanes, profiles, ProfileId(i as u16)))
                .collect(),
            lanes,
            vuks: table
                .mechs
                .iter()
                .filter(|m| m.kind == MechKind::Vuk)
                .filter_map(|m| Some((Vec3::from_array(m.position_m?).truncate(), m.switch)))
                .collect(),
            troughs: table
                .switches
                .iter()
                .filter(|s| s.kind == SwitchKind::Trough)
                .filter_map(|s| {
                    Some((
                        Vec3::from_array(s.position_m?).truncate(),
                        s.radius_m? + BALL_RADIUS_M,
                        s.id,
                    ))
                })
                .collect(),
            bats: table
                .flippers
                .iter()
                .map(|f| {
                    let (length, radius) = match f.shape {
                        FlipperShape::StraightCapsule {
                            length_mm,
                            base_radius_mm,
                            ..
                        } => (length_mm, base_radius_mm),
                        FlipperShape::CurvedBanana {
                            length_mm,
                            tube_radius_mm,
                            ..
                        } => (length_mm, tube_radius_mm),
                    };
                    Bat {
                        id: f.id,
                        layer: f.collision_layer,
                        reach: length * 1.0e-3 + radius * 1.0e-3 + BALL_RADIUS_M + CRADLE_MARGIN_M,
                    }
                })
                .collect(),
        }
    }

    /// Index of the dispenser a ball of `profile` is returned to.
    pub fn exit(&self, profile: ProfileId) -> Option<usize> {
        self.exits.get(profile.index()).copied().flatten()
    }
}

impl Simulation {
    /// Whether a player control or a mechanism holds ball `h` (`b`): the
    /// soak monitor's exemptions
    /// ([`GameMonitor::exempt`](crate::autoplay::GameMonitor::exempt)), a
    /// ball in a VUK, and the lane between a plunger and its dispenser.
    pub(crate) fn search_excludes(&self, h: PhysHandle, b: &Ball) -> bool {
        let plan = &self.search_plan;
        let q = b.position.truncate();
        let closed = |s: SwitchId| bit(&self.view.switches, s.index());
        let radius = self
            .solver
            .profiles()
            .get(b.profile.index())
            .map_or(BALL_RADIUS_M, BallProfile::radius_m);
        plan.lanes.iter().any(|l| {
            q.distance(l.origin) <= PLUNGER_RADIUS_M
                || (b.layer == l.layer && l.holds(b.position, radius))
        }) || plan
            .vuks
            .iter()
            .any(|&(p, s)| q.distance(p) <= VUK_RADIUS_M && s.is_none_or(closed))
            || plan
                .troughs
                .iter()
                .any(|&(p, r, s)| q.distance(p) <= r && closed(s))
            || plan.bats.iter().any(|f| {
                f.layer == b.layer
                    && self.flippers.is_energised(f.id)
                    && self
                        .flippers
                        .pivot_m(f.id)
                        .is_some_and(|p| q.distance(p.truncate()) <= f.reach)
            })
            || self
                .solver
                .magnets()
                .iter()
                .any(|m| m.power > 0.0 && m.in_range(b.position, b.layer))
            || (0..self.mechs.len()).any(|i| self.mechs.vuk_ball(i) == Some(h))
    }
}
