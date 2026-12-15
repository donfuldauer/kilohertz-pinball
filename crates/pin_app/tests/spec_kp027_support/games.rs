//! The bot-game harness of the #108 KP-027 spec tests (acceptance
//! criteria 1 and 2; REQ-VIS-001, REQ-VIS-002, REQ-VIS-007).
//!
//! Each game is played as `pin_sim::autoplay::play_soak_game` plays it
//! (the default soak seed, game seeds from `game_seed`, a `Standard` bot
//! seeded by `bot_seed`), stepping one 1 ms tick at a time and reading
//! every free ball (through its handle) and the snapshot after every tick.
//! Games end as the soak ends them (game over after 5 s without a ball, no
//! ball within 10 s) or at the soak's tick cap.
//!
//! **Bounce detector** (docs/DECISIONS.md "#108 KP-027 (tester) — Bounce
//! detector"): a tick where a ball's velocity change minus gravity,
//! `Δv − g·dt`, is at least [`IMPULSE_DV_M_S`] is an impulse along
//! `n = unit(Δv − g·dt)`. Its instant `tc` is where the incoming and
//! outgoing straight paths meet (clamped into the tick), the ball centre
//! then `c = p0 + v0·tc`. The contact is drawn when a drawn node facing
//! the impulse (its closest point within 78° of `n`; 60° for the deck,
//! which a rolling ball always touches) has its nearest point at the ball
//! radius `r` from `c` within [`TOL_M`] (a drawn solid may overlap the ball
//! by up to [`OVERLAP_M`] more: wireform tubes are drawn around their
//! zero-thickness rails). Moving parts are posed with the slots of either
//! tick end or interpolated to `tc`.
//!
//! **Exclusions** (not bounces; counted separately): a ball that changed
//! layer or profile; a ball whose end position is more than [`TELEPORT_M`]
//! off its straight path (a teleport: layer transitions, VUK ejects); a
//! nudge (the [`NUDGE_WINDOW_TICKS`] after the bot nudges: a cabinet force
//! with no collider); ball–ball contacts (another ball, captive balls
//! included, within the two radii + [`BALL_GAP_M`]); a ball within a
//! magnet's range (a force with no collider); a ball inside a VUK / scoop
//! capture footprint (kick and hold have no collider); a bumper's kick at a
//! distance (pin_physics kicks balls up to `kick_reach` off the ring); the
//! playfield glass (an impulse pointing down with the ball top within 3 mm
//! of the glass underside: the glass is no drawn part of the REQ-VIS-001
//! list); and the backbox layer (drawn in the backbox scene on the
//! backglass, in its own frame; brief item 7 tests it).
//!
//! **Flipper contacts** (item 2): an impulse whose ball lies within a bat's
//! reach ([`Bat::in_reach`]) and whose drawn bat gap is no larger than any
//! other drawn part's (or no other part is within 1 mm). The bat is posed
//! by the flipper state at `tc` ([`bat_at`]); its gap must be at most
//! [`TOL_M`] either way (no overlap allowance).
//!
//! **Held balls** (REQ-VIS-007): a ball whose centre lies within a VUK's
//! capture radius + 2 mm of its position is in a capture footprint (hidden
//! below the playfield by the renderer; the GPU test checks the pixels).
//! A ball at rest (< 0.05 m/s) in a footprint is captured until it leaves
//! the footprint (its eject). A tick where a ball moves farther than one
//! tick of travel (`max(|v0|, |v1|)·dt + 2 mm`) is a jump; a jump of a
//! captured ball leaving the footprint must land at its authored exit on
//! the correct layer. Visible jumps of free balls remain report-only.

use super::Shipped;
use super::geom::*;
use super::scene::*;
use pin_core::snapshot::{BallState, FlipperState, FrameStateSnapshot};
use pin_sim::autoplay::{Bot, SkillLevel, SoakConfig, TableInfo, bot_seed, game_seed};
use pin_sim::{BallHandle, SimConfig, Simulation};
use std::collections::BTreeMap;

/// One tick, s.
pub const DT: f64 = 1.0e-3;
/// Smallest `|Δv − g·dt|` of an impulse (bounce), m/s.
pub const IMPULSE_DV_M_S: f64 = 0.2;
/// Largest distance of the end position from the straight path before the
/// tick counts as a teleport, m.
pub const TELEPORT_M: f64 = 0.003;
/// "Drawn" tolerance: a drawn triangle within this of the contact, m.
pub const TOL_M: f64 = 0.001;
/// Ticks after a bot nudge whose impulses are not bounces.
pub const NUDGE_WINDOW_TICKS: u64 = 500;
/// Gap added to two radii for a ball–ball contact, m.
pub const BALL_GAP_M: f64 = 0.005;
/// Slack of the one-tick travel bound of the jump check, m.
pub const JUMP_SLACK_M: f64 = 0.002;
/// The gap at which pin_physics counts a ball as touching a bumper ring, m.
pub const RING_TOUCH_M: f64 = 1.0e-4;
/// Margin of the flipper reach test, m.
pub const REACH_MARGIN_M: f64 = 0.003;

/// Per-table numbers of the bot games.
#[derive(Clone, Debug, Default)]
pub struct Metrics {
    /// Games played.
    pub games: u32,
    /// The game being played (for the examples).
    pub game: u32,
    /// Ticks simulated.
    pub ticks: u64,
    /// Impulses seen (before exclusions).
    pub impulses: u64,
    /// Bounces (impulses not excluded and not flipper contacts).
    pub bounces: u64,
    /// Bounces with no drawn triangle within 1 mm.
    pub undrawn: u64,
    /// Flipper contacts.
    pub flipper_contacts: u64,
    /// Flipper contacts more than 1 mm from the drawn bat.
    pub flipper_over: u64,
    /// Largest flipper-contact distance, m.
    pub flipper_max_m: f64,
    /// Exclusions by reason.
    pub excluded: BTreeMap<&'static str, u64>,
    /// Undrawn bounces by the nearest node within reach (or `-`).
    pub undrawn_by_node: BTreeMap<String, u64>,
    /// Up to 6 undrawn-bounce examples.
    pub undrawn_examples: Vec<String>,
    /// Up to 6 over-1-mm flipper-contact examples.
    pub flipper_examples: Vec<String>,
    /// Up to 6 visible or held-ball jump examples.
    pub jump_examples: Vec<String>,
    /// Captures (a ball came to rest inside a capture footprint).
    pub captures: u64,
    /// Ejects (a captured ball left the footprint).
    pub ejects: u64,
    /// Jumps (more than one tick of travel), hidden ones included.
    pub jumps: u64,
    /// Jumps drawn on the playfield (neither end inside a footprint), at
    /// any time (information only).
    pub visible_jumps: u64,
    /// Impossible departures from a capture footprint
    /// (REQ-VIS-007: must be 0).
    pub held_jumps: u64,
    /// Bounce distance samples (m), for the pilot statistics.
    pub bounce_d: Vec<f64>,
    /// Flipper contact distance samples (m).
    pub flipper_d: Vec<f64>,
}

impl Metrics {
    /// Adds `o` into `self`.
    pub fn add(&mut self, o: &Metrics) {
        self.games += o.games;
        self.ticks += o.ticks;
        self.impulses += o.impulses;
        self.bounces += o.bounces;
        self.undrawn += o.undrawn;
        self.flipper_contacts += o.flipper_contacts;
        self.flipper_over += o.flipper_over;
        self.flipper_max_m = self.flipper_max_m.max(o.flipper_max_m);
        for (k, n) in &o.excluded {
            *self.excluded.entry(k).or_default() += n;
        }
        for (k, n) in &o.undrawn_by_node {
            *self.undrawn_by_node.entry(k.clone()).or_default() += n;
        }
        for (to, from) in [
            (&mut self.undrawn_examples, &o.undrawn_examples),
            (&mut self.flipper_examples, &o.flipper_examples),
            (&mut self.jump_examples, &o.jump_examples),
        ] {
            for e in from {
                if to.len() < 6 {
                    to.push(e.clone());
                }
            }
        }
        self.captures += o.captures;
        self.ejects += o.ejects;
        self.jumps += o.jumps;
        self.visible_jumps += o.visible_jumps;
        self.held_jumps += o.held_jumps;
        self.bounce_d.extend_from_slice(&o.bounce_d);
        self.flipper_d.extend_from_slice(&o.flipper_d);
    }

    fn exclude(&mut self, why: &'static str) {
        *self.excluded.entry(why).or_default() += 1;
    }

    /// One summary line.
    pub fn line(&self, t: Shipped) -> String {
        let pct = |a: u64, b: u64| {
            if b == 0 {
                0.0
            } else {
                100.0 * a as f64 / b as f64
            }
        };
        format!(
            "[kp027] {}: games {} ticks {} impulses {} | bounces {} undrawn {} ({:.2} %) | \
             flipper contacts {} over 1 mm {} ({:.2} %, max {:.3} mm) | captures {} ejects {} \
             jumps {} visible jumps {} held-ball jumps {} | excluded {:?}",
            t.dir_name(),
            self.games,
            self.ticks,
            self.impulses,
            self.bounces,
            self.undrawn,
            pct(self.undrawn, self.bounces),
            self.flipper_contacts,
            self.flipper_over,
            pct(self.flipper_over, self.flipper_contacts),
            self.flipper_max_m * 1e3,
            self.captures,
            self.ejects,
            self.jumps,
            self.visible_jumps,
            self.held_jumps,
            self.excluded,
        )
    }
}

/// A deliberate error put into the drawn geometry, to show the detectors
/// see one (the harness's own sensitivity check).
#[derive(Copy, Clone, Debug, Default)]
pub struct Perturb {
    /// Added to every posed drawn bat, m.
    pub bat_shift_m: V3,
    /// Static and mounted drawn nodes whose name starts with this are treated as not
    /// drawn.
    pub hide_prefix: Option<&'static str>,
}

/// A flipper contact kept for the rendered-bat check (item 2).
#[derive(Clone, Debug)]
pub struct FlipperHit {
    /// The snapshot of the contact tick.
    pub snap: FrameStateSnapshot,
    /// The bat (index into [`TableGeom::bats`]).
    pub bat: usize,
    /// Distance to the drawn bat, m.
    pub d: f64,
}

/// A capture kept for the hidden-ball check (item 5).
#[derive(Clone, Debug)]
pub struct Capture {
    /// The snapshot of a tick while the ball is held.
    pub snap: FrameStateSnapshot,
    /// The frames a 60 Hz presenter would have drawn before it (every
    /// [`FRAME_TICKS`]th tick of the last [`HISTORY_TICKS`], oldest
    /// first), for a renderer that follows the ball from frame to frame.
    pub frames: Vec<FrameStateSnapshot>,
    /// The held ball's index in `snap.balls()`.
    pub ball: usize,
    /// The VUK (index into [`TableGeom::mechs`]).
    pub mech: usize,
}

/// What a harness run keeps besides the numbers.
#[derive(Default)]
pub struct Keep {
    /// Flipper contacts to keep (at most).
    pub flipper_hits: usize,
    /// Kept flipper contacts.
    pub hits: Vec<FlipperHit>,
    /// Captures to keep (at most).
    pub captures: usize,
    /// Kept captures.
    pub caps: Vec<Capture>,
}

/// Games per table: `KP027_GAMES` when set, else [`DEFAULT_GAMES`].
pub fn games_from_env() -> u32 {
    std::env::var("KP027_GAMES")
        .ok()
        .and_then(|s| s.trim().parse().ok())
        .filter(|&n| n > 0)
        .unwrap_or(DEFAULT_GAMES)
}

/// Default games per table (docs/DECISIONS.md "#108 KP-027 (tester) — Bot
/// game cost control").
pub const DEFAULT_GAMES: u32 = 30;
/// Tick cap per game (simulated time; the soak's own cap is 600 000).
pub const MAX_GAME_TICKS: u64 = 600_000;

fn hidden(g: &TableGeom, b: &BallState) -> Option<usize> {
    let p = v(b.position_m);
    g.mechs.iter().position(|m| {
        m.kind == pin_core::schema::table::MechKind::Vuk && {
            let d = [p[0] - m.position_m[0], p[1] - m.position_m[1], 0.0];
            len(d) <= m.capture_radius_m + 0.002
        }
    })
}

/// A bumper's kick at a distance (pin_physics: while the coil is on, a ball
/// whose gap to the ring is at most `kick_reach` gets a radial kick): the
/// ball starts the tick off the physics ring by more than [`RING_TOUCH_M`]
/// (pin_physics' own touch gap) but within the kick reach + [`TOL_M`], and
/// the impulse is radial (within 30°).
fn reach_kick(g: &TableGeom, layer: u8, p0: V3, r: f64, n: V3) -> bool {
    g.mechs.iter().any(|m| {
        if m.kind != pin_core::schema::table::MechKind::Bumper || m.layer != layer {
            return false;
        }
        let d = [p0[0] - m.position_m[0], p0[1] - m.position_m[1], 0.0];
        let gap = len(d) - m.ring_radius_m - r;
        gap > RING_TOUCH_M
            && gap <= m.kick_reach_m + TOL_M
            && dot(unit(d), unit([n[0], n[1], 0.0])) > 0.866
    })
}

/// `s1` with its dynamic mesh slots interpolated from `s0` at the tick
/// fraction `f` (translations linearly, orientations by normalised linear
/// interpolation on the shorter arc).
pub fn lerp_slots(s0: &FrameStateSnapshot, s1: &FrameStateSnapshot, f: f64) -> FrameStateSnapshot {
    let mut s = *s1;
    let n = usize::from(s1.dynamic_mesh_count).min(usize::from(s0.dynamic_mesh_count));
    for i in 0..n {
        let (a, b) = (&s0.dynamic_meshes[i], &s1.dynamic_meshes[i]);
        let t = &mut s.dynamic_meshes[i];
        for k in 0..3 {
            t.position_m[k] = (f64::from(a.position_m[k])
                + (f64::from(b.position_m[k]) - f64::from(a.position_m[k])) * f)
                as f32;
        }
        let d: f32 = (0..4).map(|k| a.orientation[k] * b.orientation[k]).sum();
        let sgn = if d < 0.0 { -1.0 } else { 1.0 };
        // Normalised when posed (`quat_rotate`).
        t.orientation = std::array::from_fn(|k| {
            (f64::from(a.orientation[k])
                + (f64::from(sgn * b.orientation[k]) - f64::from(a.orientation[k])) * f)
                as f32
        });
    }
    s
}

/// Recover the bat pose at the impulse without using the measured gap.
/// The start snapshot precedes this tick's drive impulse. For a free bat
/// the final angular velocity is the speed *after* ball contact, constant
/// between the impact and the tick boundary. Trace that leg backwards.
/// When the bat arrives at a stop the solver limits the surface speed to
/// reach it exactly at the boundary, then publishes the rebound velocity.
/// Use the swept angle in that case. Zipper travel is linear throughout.
pub fn bat_at(b: &Bat, f0: &FlipperState, f1: &FlipperState, f: f64) -> FlipperState {
    if f <= 0.0 {
        return *f0;
    }
    if f >= 1.0 {
        return *f1;
    }
    let mut st = lerp_state(f0, f1, f);
    let sweep = f64::from(b.cfg.sweep_angle_deg).to_radians();
    let end = f64::from(f1.angle_rad);
    // The snapshot stores radians in f32, the reference uses f64.
    if end == 0.0 || (sweep - end).abs() <= f64::from(f32::EPSILON) {
        return st;
    }
    let a = end - f64::from(f1.angular_velocity_rad_s) * (1.0 - f) * DT;
    st.angle_rad = a.clamp(sweep.min(0.0), sweep.max(0.0)) as f32;
    st
}

fn lerp_state(a: &FlipperState, b: &FlipperState, f: f64) -> FlipperState {
    let mut s = *b;
    s.angle_rad =
        (f64::from(a.angle_rad) + (f64::from(b.angle_rad) - f64::from(a.angle_rad)) * f) as f32;
    s.zipper_offset_m = (f64::from(a.zipper_offset_m)
        + (f64::from(b.zipper_offset_m) - f64::from(a.zipper_offset_m)) * f)
        as f32;
    s
}

/// Plays game `game` of table `t` and adds its numbers to `m`.
pub fn play_game(
    t: Shipped,
    game: u32,
    max_ticks: u64,
    perturb: &Perturb,
    m: &mut Metrics,
    keep: &mut Keep,
) {
    let g = TableGeom::of(t);
    let bundle = t.bundle();
    let info = TableInfo::load(bundle).expect("TableInfo::load");
    let seed = game_seed(SoakConfig::default().seed, game);
    let mut sim = Simulation::load(
        bundle,
        SimConfig {
            seed,
            ..SimConfig::default()
        },
    )
    .expect("Simulation::load");
    let mut bot = Bot::new(bot_seed(seed), SkillLevel::Standard).with_table(&info);
    let mut s0 = *sim.snapshot();
    let mut prev: Vec<(BallHandle, BallState)> = Vec::new();
    let mut captured: Vec<(BallHandle, u64)> = Vec::new();
    let mut nudge_until = 0u64;
    let mut idle = 0u64;
    let mut hist: std::collections::VecDeque<FrameStateSnapshot> =
        std::collections::VecDeque::with_capacity(HISTORY_TICKS + 1);
    m.games += 1;
    m.game = game;
    while sim.tick() < max_ticks {
        let n0 = bot.stats().nudges;
        bot.tick(&mut sim);
        sim.advance(1);
        m.ticks += 1;
        if bot.stats().nudges != n0 {
            nudge_until = sim.tick() + NUDGE_WINDOW_TICKS;
        }
        let s1 = *sim.snapshot();
        if keep.captures > 0 {
            if hist.len() == HISTORY_TICKS {
                hist.pop_front();
            }
            hist.push_back(s1);
        }
        let cur: Vec<(BallHandle, BallState)> = sim
            .ball_handles()
            .iter()
            .filter_map(|&h| sim.ball(h).map(|b| (h, b)))
            .collect();
        for (h, b1) in &cur {
            let Some((_, b0)) = prev.iter().find(|(x, _)| x == h) else {
                continue;
            };
            held_check(g, *h, b0, b1, &s1, &hist, &mut captured, m, keep);
            analyse(
                g,
                perturb,
                b0,
                b1,
                &s0,
                &s1,
                sim.tick() <= nudge_until,
                m,
                keep,
            );
        }
        captured.retain(|(h, _)| cur.iter().any(|(x, _)| x == h));
        prev = cur;
        s0 = s1;
        if sim.balls_in_play() == 0 {
            idle += 1;
        } else {
            idle = 0;
        }
        if bot.seen_ball() && sim.balls_in_play() == 0 && idle >= 5_000 {
            break;
        }
        if !bot.seen_ball() && sim.balls_in_play() == 0 && sim.tick() >= 10_000 {
            break;
        }
        let hits_done = keep.hits.len() >= keep.flipper_hits;
        let caps_done = keep.caps.len() >= keep.captures;
        if (keep.flipper_hits > 0 || keep.captures > 0) && hits_done && caps_done {
            break;
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn held_check(
    g: &TableGeom,
    h: BallHandle,
    b0: &BallState,
    b1: &BallState,
    s1: &FrameStateSnapshot,
    hist: &std::collections::VecDeque<FrameStateSnapshot>,
    captured: &mut Vec<(BallHandle, u64)>,
    m: &mut Metrics,
    keep: &mut Keep,
) {
    let (p0, p1) = (v(b0.position_m), v(b1.position_m));
    let travel = len(v(b0.velocity_m_s)).max(len(v(b1.velocity_m_s))) * DT + JUMP_SLACK_M;
    let (h0, h1) = (hidden(g, b0), hidden(g, b1));
    let held_since = captured.iter().find(|(x, _)| *x == h).map(|(_, t)| *t);
    let held = held_since.is_some();
    if dist(p0, p1) > travel {
        m.jumps += 1;
        let visible = h0.is_none() && h1.is_none();
        if visible {
            m.visible_jumps += 1;
        }
        // Judge the departure before clearing the hold. The shipped VUKs
        // explicitly declare their exit in mm. Allow the documented ±3 mm
        // lateral scatter plus the same one-tick travel as for a free ball.
        let missed_exit = held
            && h1 != h0
            && !h0.is_some_and(|i| {
                let mech = &g.manifest.mechs[i];
                mech.exit_layer == Some(b1.layer)
                    && mech.exit_offset.is_some_and(|offset| {
                        let exit = add(g.mechs[i].position_m, scale(v(offset), 1e-3));
                        dist(p1, exit) <= 0.003 + travel
                    })
            });
        if missed_exit {
            m.held_jumps += 1;
        }
        if (visible || missed_exit) && m.jump_examples.len() < 6 {
            m.jump_examples.push(format!(
                "{} jump {:.1} mm at tick {}: {:?} -> {:?} mm (layer {} -> {})",
                if missed_exit { "held-ball" } else { "visible" },
                dist(p0, p1) * 1e3,
                s1.tick,
                p0.map(|x| (x * 1e3).round()),
                p1.map(|x| (x * 1e3).round()),
                b0.layer,
                b1.layer
            ));
        }
    }
    match (held, h1) {
        (false, Some(_)) if len(v(b1.velocity_m_s)) < 0.05 => {
            captured.push((h, s1.tick));
            m.captures += 1;
        }
        (true, None) => {
            captured.retain(|(x, _)| *x != h);
            m.ejects += 1;
        }
        (true, Some(mech)) => {
            // Kept HOLD_KEEP_TICKS after the capture, while still held.
            if held_since.is_some_and(|t| s1.tick == t + HOLD_KEEP_TICKS)
                && keep.caps.len() < keep.captures
                && let Some(i) = s1
                    .balls()
                    .iter()
                    .position(|b| b.position_m == b1.position_m)
            {
                let n = hist.len();
                let frames = (0..n)
                    .rev()
                    .step_by(FRAME_TICKS)
                    .skip(1)
                    .map(|k| hist[k])
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                keep.caps.push(Capture {
                    snap: *s1,
                    frames,
                    ball: i,
                    mech,
                });
            }
        }
        _ => {}
    }
}

/// A kept capture's snapshot is taken this many ticks after the capture
/// (0.5 s: after any drawn sinking into the hole, REQ-VIS-007).
pub const HOLD_KEEP_TICKS: u64 = 500;
/// Ticks between two presented frames (60 Hz).
pub const FRAME_TICKS: usize = 16;
/// Ticks of snapshot history kept for [`Capture::frames`] (the whole
/// hold up to the kept tick, and 100 ticks before the capture).
pub const HISTORY_TICKS: usize = HOLD_KEEP_TICKS as usize + 100;

#[allow(clippy::too_many_arguments)]
fn analyse(
    g: &TableGeom,
    perturb: &Perturb,
    b0: &BallState,
    b1: &BallState,
    s0: &FrameStateSnapshot,
    s1: &FrameStateSnapshot,
    nudging: bool,
    m: &mut Metrics,
    keep: &mut Keep,
) {
    let (p0, p1) = (v(b0.position_m), v(b1.position_m));
    let (v0, v1) = (v(b0.velocity_m_s), v(b1.velocity_m_s));
    let res = sub(sub(v1, v0), scale(g.gravity, DT));
    if len(res) < IMPULSE_DV_M_S {
        return;
    }
    m.impulses += 1;
    if b0.layer != b1.layer || b0.profile != b1.profile {
        return m.exclude("layer or profile change");
    }
    let path = add(p0, scale(add(v0, v1), 0.5 * DT));
    if dist(p1, path) > TELEPORT_M {
        return m.exclude("teleport");
    }
    if nudging {
        return m.exclude("nudge");
    }
    let r = g.radius(b1.profile);
    let near_ball = |s: &FrameStateSnapshot, p: V3| {
        s.balls().iter().any(|o| {
            let q = v(o.position_m);
            let d = dist(p, q);
            d > 1e-7 && d < r + g.radius(o.profile) + BALL_GAP_M
        })
    };
    if near_ball(s0, p0) || near_ball(s1, p1) {
        return m.exclude("ball-ball");
    }
    if g.magnets
        .iter()
        .any(|(q, range)| dist(*q, p1) < range + r || dist(*q, p0) < range + r)
    {
        return m.exclude("magnet");
    }
    if hidden(g, b0).is_some() || hidden(g, b1).is_some() {
        return m.exclude("vuk");
    }
    if g.backbox_layer == Some(b1.layer) {
        return m.exclude("backbox layer");
    }
    let n = unit(res);
    if reach_kick(g, b1.layer, p0, r, n) {
        return m.exclude("bumper reach kick");
    }
    // The impulse instant: where the incoming and outgoing straight paths
    // meet (`tc`, clamped into the tick; a ball carried along a surface
    // gives a clamped end), and the ball centre then.
    let dv = sub(v0, v1);
    let tc = (dot(sub(sub(p1, p0), scale(v1, DT)), dv) / dot(dv, dv)).clamp(0.0, DT);
    let f = tc / DT;
    let c = add(p0, scale(v0, tc));
    if n[2] < -0.5 && c[2] + r >= g.glass_m - 0.003 {
        return m.exclude("glass");
    }
    // The drawn static parts, deck and moving parts: the effective gap of
    // the nearest facing node. Moving parts with the slots of either tick
    // end or interpolated to the instant (a sling arm carries the ball
    // through the tick; a drop target drops in the tick of its hit).
    let snap = lerp_slots(s0, s1, f);
    let other = {
        let a = g.static_touch(c, r, n, perturb.hide_prefix);
        let b = g.mech_touch(c, r, n, &[s0, &snap, s1]);
        let fixed_or_mech = if b.0 < a.0 { b } else { a };
        let mounted = g.mounted_touch(c, r, n, &snap, perturb.hide_prefix);
        if mounted.0 < fixed_or_mech.0 {
            mounted
        } else {
            fixed_or_mech
        }
    };
    let other_eff = other.0;
    // Pose each bat independently at the impulse time inferred from
    // the ball trajectory. Never select a time by proximity to the mesh.
    let mut bat: Option<(usize, f64)> = None;
    for (bi, b) in g.bats.iter().enumerate() {
        if b.cfg.collision_layer != b1.layer {
            continue;
        }
        let (Some(f0), Some(f1)) = (g.bat_state(bi, s0), g.bat_state(bi, s1)) else {
            continue;
        };
        let st = bat_at(b, f0, f1, f);
        if !b.in_reach(&st, c, r, REACH_MARGIN_M) {
            continue;
        }
        let d = g.bat_touch(bi, &st, perturb.bat_shift_m, c, r, n).abs();
        if bat.is_none_or(|(_, e)| d < e) {
            bat = Some((bi, d));
        }
    }
    if let Some((bi, d)) = bat
        && (d <= other_eff || other_eff > TOL_M)
    {
        m.flipper_contacts += 1;
        m.flipper_d.push(d);
        m.flipper_max_m = m.flipper_max_m.max(if d.is_finite() { d } else { 1.0 });
        if d > TOL_M {
            m.flipper_over += 1;
            if m.flipper_examples.len() < 6 {
                m.flipper_examples.push(format!(
                    "flipper {} contact {:.3} mm off the drawn bat in game {} at tick {} (ball {:?} mm, \
                     angle {:.3} rad, |dv| {:.2} m/s)",
                    g.bats[bi].name,
                    d * 1e3,
                    m.game,
                    s1.tick,
                    p1.map(|x| (x * 1e4).round() / 10.0),
                    g.bat_state(bi, s1).map_or(0.0, |f| f.angle_rad),
                    len(res)
                ));
            }
        }
        if keep.hits.len() < keep.flipper_hits {
            keep.hits.push(FlipperHit {
                snap: *s1,
                bat: bi,
                d,
            });
        }
        return;
    }
    m.bounces += 1;
    m.bounce_d.push(other_eff);
    if other_eff > TOL_M {
        m.undrawn += 1;
        let near = g.static_nearest(sub(p1, scale(n, r)));
        let name = if other_eff.is_finite() {
            g.node_name(other.1).to_string()
        } else if near.0.is_finite() {
            format!("(nearest {})", g.node_name(near.1))
        } else {
            "-".to_string()
        };
        *m.undrawn_by_node.entry(name.clone()).or_default() += 1;
        if m.undrawn_examples.len() < 6 {
            m.undrawn_examples.push(format!(
                "undrawn bounce in game {} at tick {}: ball {:?} mm, n {:?}, layer {}, |dv| {:.2} m/s, \
                 best {} signed gap {:.2} mm",
                m.game,
                s1.tick,
                p1.map(|x| (x * 1e4).round() / 10.0),
                n.map(|x| (x * 100.0).round() / 100.0),
                b1.layer,
                len(res),
                name,
                other.0 * 1e3
            ));
        }
    }
}

/// Plays `games` games of `t` (games `0..games`) and returns the numbers.
pub fn play_games(t: Shipped, games: u32, perturb: &Perturb) -> Metrics {
    let mut total = Metrics::default();
    for game in 0..games {
        let mut m = Metrics::default();
        play_game(
            t,
            game,
            MAX_GAME_TICKS,
            perturb,
            &mut m,
            &mut Keep::default(),
        );
        total.add(&m);
    }
    total
}

/// Nearest-rank percentile of `xs` (m → mm), for the report.
pub fn pct_mm(xs: &[f64], q: f64) -> f64 {
    if xs.is_empty() {
        return 0.0;
    }
    let mut s: Vec<f64> = xs
        .iter()
        .map(|x| if x.is_finite() { *x } else { 1.0 })
        .collect();
    s.sort_by(f64::total_cmp);
    let k = ((q * s.len() as f64).ceil() as usize).clamp(1, s.len()) - 1;
    s[k] * 1e3
}
