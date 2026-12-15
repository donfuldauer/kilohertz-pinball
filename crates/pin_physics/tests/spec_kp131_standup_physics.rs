//! KP-131 (issue #282), Independent Tester, black box: the stand-up target is
//! a real collider (SPEC §7.4 REQ-VIS-001, REQ-VIS-006). A `standup_target`
//! `[[mechs]]` entry is a static plastic box (thickness along the face normal
//! u = (cos a, sin a, 0), length along side = (-sin a, cos a, 0), height
//! along z, standing on `position`). A ball hits it and rebounds; its
//! `switch` is closed after every tick in which a ball touched it (an impulse
//! on it, or a gap of at most 0.1 mm after the step) and open otherwise; it
//! never moves; a ball on another layer does not touch it; hostile parameters
//! are errors, never panics; everything is bit-deterministic.
//!
//! Operational readings (see docs/DECISIONS.md `## #282 tester`): "a tick of
//! the impact" is a tick up to and including the first one in which the
//! ball's velocity along u is positive; the gap is the distance from the ball
//! centre to the solid box minus the ball radius.

use glam::{Quat, Vec3};
use pin_core::fmath::{max_f64, min_f64};
use pin_core::ids::{CoilId, SwitchId};
use pin_core::profiles::{BUILTIN_PROFILE_NAMES, builtin_profiles};
use pin_core::schema::table::{MechDef, MechKind};
use pin_core::script::SwitchEdge;
use pin_core::{BallProfile, PhysicsDefaults, ProfileId};
use pin_physics::ball::{Ball, BallEvents, BallSolver, BallSolverConfig, Geometry};
use pin_physics::mech::{MechError, MechSet, MechSpec};
use pin_physics::world::{StaticShape, StaticWorld, StaticWorldBuilder, layers};

const DT: f32 = 0.001;
/// Standard steel ball radius, m.
const R: f64 = 0.0135;
const SW: SwitchId = SwitchId(5);
/// Position of the stand-up in every scenario, mm.
const POS: [f32; 3] = [100.0, 200.0, 0.0];

// ------------------------------------------------------------------ helpers

fn profiles() -> Vec<BallProfile> {
    builtin_profiles().collect()
}

fn steel() -> ProfileId {
    ProfileId(
        BUILTIN_PROFILE_NAMES
            .iter()
            .position(|n| *n == "standard_steel")
            .unwrap() as u16,
    )
}

fn empty_world() -> StaticWorld {
    StaticWorldBuilder::new().build()
}

fn floor_world() -> StaticWorld {
    let mut b = StaticWorldBuilder::new();
    b.add_collider(
        StaticShape::Cuboid {
            center: Vec3::new(0.0, 0.0, -0.05),
            half_extents: Vec3::new(2.0, 2.0, 0.05),
            rotation: Quat::IDENTITY,
        },
        layers::ALL,
        true,
    );
    b.build()
}

/// A `[[mechs]]` stand-up at `POS` (mm).
fn def(angle: f32) -> MechDef {
    MechDef {
        id: "st".into(),
        kind: MechKind::StandupTarget,
        coil: None,
        switch: Some("sw".into()),
        position: Some(POS),
        angle_deg: Some(angle),
        layer: None,
        radius: None,
        length: None,
        height: None,
        thickness: None,
        kick_speed_m_s: None,
        kick_reach: None,
        mass_g: None,
        force_n: None,
        stroke: None,
        spring_k_n_m: None,
        threshold_speed_m_s: None,
        inertia_kg_m2: None,
        damping_per_s: None,
        friction_rad_s2: None,
        scatter_scale: None,
        eject_speed_m_s: None,
        exit_layer: None,
        exit_offset: None,
        auto_pull: None,
    }
}

fn sized(angle: f32, l: f32, h: f32, t: f32) -> MechDef {
    let mut d = def(angle);
    d.length = Some(l);
    d.height = Some(h);
    d.thickness = Some(t);
    d
}

/// The box of a stand-up in metres: (length, height, thickness), with the
/// `[mechs.drop_target]` defaults 25 x 32 x 5 mm.
fn dims(d: &MechDef) -> (f64, f64, f64) {
    (
        f64::from(d.length.unwrap_or(25.0)) * 1e-3,
        f64::from(d.height.unwrap_or(32.0)) * 1e-3,
        f64::from(d.thickness.unwrap_or(5.0)) * 1e-3,
    )
}

/// The analytic box of `def` in metres.
#[derive(Copy, Clone)]
struct Bx {
    pos: [f64; 3],
    u: [f64; 2],
    s: [f64; 2],
    half: [f64; 3],
}

impl Bx {
    fn of(d: &MechDef) -> Bx {
        let a = f64::from(d.angle_deg.unwrap_or(90.0)).to_radians();
        let (l, h, t) = dims(d);
        let p = d.position.unwrap();
        Bx {
            pos: [
                f64::from(p[0]) * 1e-3,
                f64::from(p[1]) * 1e-3,
                f64::from(p[2]) * 1e-3,
            ],
            u: [libm::cos(a), libm::sin(a)],
            s: [-libm::sin(a), libm::cos(a)],
            half: [t / 2.0, l / 2.0, h / 2.0],
        }
    }

    /// World point from box-frame (u, side, z above the box base).
    fn world(&self, u: f64, s: f64, z: f64) -> Vec3 {
        Vec3::new(
            (self.pos[0] + self.u[0] * u + self.s[0] * s) as f32,
            (self.pos[1] + self.u[1] * u + self.s[1] * s) as f32,
            (self.pos[2] + z) as f32,
        )
    }

    fn dir(&self, du: f64, ds: f64) -> Vec3 {
        Vec3::new(
            (self.u[0] * du + self.s[0] * ds) as f32,
            (self.u[1] * du + self.s[1] * ds) as f32,
            0.0,
        )
    }

    fn local(&self, p: Vec3) -> [f64; 3] {
        let d = [f64::from(p.x) - self.pos[0], f64::from(p.y) - self.pos[1]];
        [
            d[0] * self.u[0] + d[1] * self.u[1],
            d[0] * self.s[0] + d[1] * self.s[1],
            f64::from(p.z) - (self.pos[2] + self.half[2]),
        ]
    }

    /// Distance from `p` to the solid box, metres.
    fn distance(&self, p: Vec3) -> f64 {
        let l = self.local(p);
        let mut s = 0.0;
        for (lk, hk) in l.iter().zip(self.half) {
            let o = max_f64(lk.abs() - hk, 0.0);
            s += o * o;
        }
        s.sqrt()
    }

    fn gap(&self, p: Vec3) -> f64 {
        self.distance(p) - R
    }

    fn u_comp(&self, v: Vec3) -> f64 {
        f64::from(v.x) * self.u[0] + f64::from(v.y) * self.u[1]
    }
}

/// A pass-by case: name, start in the box frame, direction in the box frame.
type PassCase = (&'static str, (f64, f64, f64), (f64, f64));

/// One tick of a trace.
#[derive(Clone, Debug)]
struct Rec {
    pos: Vec3,
    vel: Vec3,
    closed: bool,
    closing_edge: bool,
    opening_edge: bool,
}

impl Rec {
    fn bits(&self) -> [u32; 8] {
        [
            self.pos.x.to_bits(),
            self.pos.y.to_bits(),
            self.pos.z.to_bits(),
            self.vel.x.to_bits(),
            self.vel.y.to_bits(),
            self.vel.z.to_bits(),
            u32::from(self.closed),
            u32::from(self.closing_edge) | u32::from(self.opening_edge) << 1,
        ]
    }
}

fn spec_of(d: &MechDef) -> MechSpec {
    MechSpec::from_def(d, None, Some(SW))
}

/// Fires a ball (centre `start`, velocity `vel`, layer `ball_layer`) at the
/// stand-up `d` and steps `ticks` ticks of `MechSet::step`.
fn fly(
    d: &MechDef,
    world: &StaticWorld,
    gravity: Vec3,
    start: Vec3,
    vel: Vec3,
    ball_layer: u8,
    ticks: usize,
) -> Vec<Rec> {
    let defaults = PhysicsDefaults::builtin();
    let mut mechs = MechSet::new(&[spec_of(d)], &defaults).expect("valid stand-up");
    let mut cfg = BallSolverConfig::from_defaults(&defaults);
    cfg.gravity = gravity;
    let mut solver = BallSolver::new(cfg, &profiles());
    let mut ball = Ball::new(steel(), start);
    ball.velocity = vel;
    ball.layer = ball_layer;
    let h = solver.add_ball(ball).expect("ball slot");
    let mut events = BallEvents::new();
    let mut out = Vec::with_capacity(ticks);
    for _ in 0..ticks {
        events.clear();
        let geo = Geometry::new(world);
        mechs.step(&mut solver, &geo, None, DT, &mut events);
        let b = solver.ball(h).expect("ball");
        let mut bits = [0u64; 4];
        mechs.switch_states(&mut bits);
        let word = bits[SW.index() / 64] >> (SW.index() % 64) & 1 == 1;
        assert_eq!(word, mechs.mech_switch_closed(0), "switch word vs accessor");
        let edge = mechs
            .edges()
            .iter()
            .find(|(s, _)| *s == SW)
            .map(|(_, e)| *e);
        out.push(Rec {
            pos: b.position,
            vel: b.velocity,
            closed: mechs.mech_switch_closed(0),
            closing_edge: edge == Some(SwitchEdge::Closed),
            opening_edge: edge == Some(SwitchEdge::Opened),
        });
    }
    out
}

/// A head-on or oblique shot at the +u face: aimed so the ball centre meets
/// the face at `side_off` m along side at height `z` m, `off_deg` degrees off
/// the normal, from a 20 mm run-up measured along u.
fn shot(
    d: &MechDef,
    speed: f32,
    off_deg: f64,
    side_off: f64,
    z: f64,
    ball_layer: u8,
    ticks: usize,
) -> Vec<Rec> {
    let bx = Bx::of(d);
    let th = off_deg.to_radians();
    let t = bx.half[0];
    // Direction in the box frame: towards -u, sideways by theta.
    let (du, ds) = (-libm::cos(th), libm::sin(th));
    let run = 0.020 / libm::cos(th);
    let contact = (t + R, side_off);
    let start = bx.world(contact.0 - du * run, contact.1 - ds * run, z);
    let vel = bx.dir(du, ds) * speed;
    fly(d, &empty_world(), Vec3::ZERO, start, vel, ball_layer, ticks)
}

/// A shot along a direction of the box frame from an arbitrary start (box
/// frame u, side, z-above-base, metres).
fn line(
    d: &MechDef,
    from: (f64, f64, f64),
    dir: (f64, f64),
    speed: f32,
    ball_layer: u8,
    ticks: usize,
) -> Vec<Rec> {
    let bx = Bx::of(d);
    fly(
        d,
        &empty_world(),
        Vec3::ZERO,
        bx.world(from.0, from.1, from.2),
        bx.dir(dir.0, dir.1) * speed,
        ball_layer,
        ticks,
    )
}

fn ever_closed(t: &[Rec]) -> bool {
    t.iter().any(|r| r.closed)
}

fn mm(x: f64) -> f64 {
    x * 1e-3
}

// ------------------------------------------------------------------ (a)

/// REQ-VIS-001 (a): a steel ball fired at the face from the +u side at 0.3, 1
/// and 3 m/s, 0, 20 and 45 degrees off the normal, for four angles: the
/// switch closes on a tick of the impact, the ball's velocity along u
/// reverses, and its centre never gets nearer than radius - 0.1 mm to the
/// box. Also the switch is closed on every tick whose gap is at most 0.1 mm
/// (REQ-VIS-006: nothing passes through).
#[test]
fn req_vis_001_ball_hits_closes_switch_and_rebounds() {
    let mut bad = Vec::new();
    for angle in [0.0f32, 30.0, 90.0, 200.0] {
        let d = def(angle);
        let bx = Bx::of(&d);
        for speed in [0.3f32, 1.0, 3.0] {
            for off in [0.0f64, 20.0, 45.0] {
                let tr = shot(&d, speed, off, 0.0, R, 0, 400);
                let tag = format!("angle {angle} speed {speed} off {off}");
                let first_closed = tr.iter().position(|r| r.closed);
                let first_rebound = tr.iter().position(|r| bx.u_comp(r.vel) > 0.0);
                match (first_closed, first_rebound) {
                    (Some(c), Some(r)) if c <= r => {}
                    other => bad.push(format!("{tag}: closed/rebound ticks {other:?}")),
                }
                for (i, r) in tr.iter().enumerate() {
                    let dist = bx.distance(r.pos);
                    if dist < R - 1e-4 {
                        bad.push(format!(
                            "{tag}: tick {i}: centre {:.3} mm from the box",
                            dist * 1e3
                        ));
                        break;
                    }
                    if bx.gap(r.pos) <= 1e-4 && !r.closed {
                        bad.push(format!(
                            "{tag}: tick {i}: gap <= 0.1 mm but the switch is open"
                        ));
                        break;
                    }
                }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ------------------------------------------------------------------ (b)

/// REQ-VIS-001 (b): a ball passing the target with at least two ball radii
/// of clearance (in front of the face, behind it, and past either end) never
/// closes the switch and is not deflected.
#[test]
fn req_vis_001_ball_passing_with_clearance_never_closes() {
    let mut bad = Vec::new();
    for angle in [0.0f32, 30.0, 90.0, 200.0] {
        let d = def(angle);
        let bx = Bx::of(&d);
        let (t, l) = (bx.half[0], bx.half[1]);
        let clear = 3.0 * R; // centre distance = radius + two radii of gap
        for speed in [1.0f32, 3.0] {
            let cases: [PassCase; 4] = [
                ("front", (t + clear, -0.1, R), (0.0, 1.0)),
                ("behind", (-t - clear, 0.1, R), (0.0, -1.0)),
                ("past +side end", (-0.1, l + clear, R), (1.0, 0.0)),
                ("past -side end", (0.1, -l - clear, R), (-1.0, 0.0)),
            ];
            for (what, from, dir) in cases {
                let tr = line(
                    &d,
                    from,
                    dir,
                    speed,
                    0,
                    (0.25 / f64::from(speed) / 0.001) as usize,
                );
                let v0 = f64::from(speed);
                let last = tr.last().unwrap();
                if ever_closed(&tr) || tr.iter().any(|r| r.closing_edge || r.opening_edge) {
                    bad.push(format!(
                        "angle {angle} speed {speed} {what}: switch touched"
                    ));
                }
                let dv = (f64::from(last.vel.length()) - v0).abs();
                if dv > 1e-4 {
                    bad.push(format!(
                        "angle {angle} speed {speed} {what}: speed changed by {dv}"
                    ));
                }
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ------------------------------------------------------------------ (c)

/// REQ-VIS-001 (c): after the ball has left (three ticks without a touch) the
/// switch is open again, `edges()` reported exactly one closing and one
/// opening edge for the touch, and the closed ticks are the touching ticks.
#[test]
fn req_vis_001_switch_opens_after_the_ball_leaves_with_one_edge_pair() {
    let mut bad = Vec::new();
    for angle in [0.0f32, 30.0, 90.0, 200.0] {
        let d = def(angle);
        let bx = Bx::of(&d);
        for speed in [0.3f32, 1.0, 3.0] {
            let tr = shot(&d, speed, 0.0, 0.0, R, 0, 600);
            let tag = format!("angle {angle} speed {speed}");
            let closing = tr.iter().filter(|r| r.closing_edge).count();
            let opening = tr.iter().filter(|r| r.opening_edge).count();
            if closing != 1 || opening != 1 {
                bad.push(format!(
                    "{tag}: {closing} closing / {opening} opening edges"
                ));
            }
            let c = tr.iter().position(|r| r.closing_edge);
            let o = tr.iter().position(|r| r.opening_edge);
            if let (Some(c), Some(o)) = (c, o)
                && c >= o
            {
                bad.push(format!(
                    "{tag}: closing edge at {c} not before opening edge at {o}"
                ));
            }
            // The impact tick itself may end with a gap above 0.1 mm (the
            // ball rebounded within the tick); separation counts from the
            // ticks after the closing edge.
            let first = c.unwrap_or(usize::MAX - 2);
            for i in 2..tr.len() {
                let apart = i - 2 > first && (i - 2..=i).all(|k| bx.gap(tr[k].pos) > 1e-4);
                if apart && tr[i].closed {
                    bad.push(format!(
                        "{tag}: tick {i}: three ticks apart but the switch is closed"
                    ));
                    break;
                }
            }
            let end = tr.last().unwrap();
            if bx.gap(end.pos) < 0.005 || end.closed {
                bad.push(format!(
                    "{tag}: ball did not leave / switch closed at the end"
                ));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ------------------------------------------------------------------ (d)

/// REQ-VIS-001 (d): the target never moves: `drop_target_down` is `None`, a
/// mech set with no ball has its switch open and reports no edge on any tick,
/// and firing a coil that is wired to it changes nothing.
#[test]
fn req_vis_001_target_is_static() {
    let defaults = PhysicsDefaults::builtin();
    let mut spec = spec_of(&def(90.0));
    spec = spec.with_coil(CoilId(3));
    let mut mechs = MechSet::new(&[spec], &defaults).unwrap();
    let mut solver = BallSolver::new(BallSolverConfig::from_defaults(&defaults), &profiles());
    let world = empty_world();
    let mut events = BallEvents::new();
    assert_eq!(mechs.len(), 1);
    assert_eq!(mechs.kind(0), Some(MechKind::StandupTarget));
    for tick in 0..60 {
        if tick == 10 {
            mechs.fire_coil(CoilId(3), 30);
        }
        events.clear();
        mechs.step(&mut solver, &Geometry::new(&world), None, DT, &mut events);
        assert_eq!(mechs.drop_target_down(0), None, "tick {tick}");
        assert!(!mechs.mech_switch_closed(0), "tick {tick}");
        assert!(mechs.edges().is_empty(), "tick {tick}: {:?}", mechs.edges());
        let mut bits = [0u64; 4];
        mechs.switch_states(&mut bits);
        assert_eq!(bits, [0; 4], "tick {tick}");
    }
}

/// REQ-VIS-001 (d): a ball bouncing off the target does not move it: the same
/// shot gives the same rebound whether or not a coil is wired and fired, and
/// the target is never a drop target. `coil`, `threshold_speed_m_s` and
/// `kick_speed_m_s` are ignored.
#[test]
fn req_vis_001_coil_and_speed_parameters_are_ignored() {
    let plain = def(30.0);
    let mut noisy = def(30.0);
    noisy.coil = Some("coil".into());
    noisy.threshold_speed_m_s = Some(0.01);
    noisy.kick_speed_m_s = Some(9.0);
    let a = shot(&plain, 2.0, 0.0, 0.0, R, 0, 300);
    let bx = Bx::of(&noisy);
    let t = bx.half[0];
    let start = bx.world(t + R + 0.02, 0.0, R);
    let b = fly(
        &noisy,
        &empty_world(),
        Vec3::ZERO,
        start,
        bx.dir(-1.0, 0.0) * 2.0,
        0,
        300,
    );
    let bits_a: Vec<_> = a.iter().map(Rec::bits).collect();
    let bits_b: Vec<_> = b.iter().map(Rec::bits).collect();
    assert_eq!(bits_a, bits_b, "ignored parameters changed the behaviour");
}

// ------------------------------------------------------------------ (e)

/// REQ-VIS-001 (e): layers: a layer-0 ball flies straight through a target on
/// layer 1 and a layer-1 ball through a layer-0 target without closing the
/// switch; a layer-1 ball on a layer-1 target closes it (positive control).
#[test]
fn req_vis_001_layers_separate_ball_and_target() {
    let head_on = |d: &MechDef, ball_layer: u8| {
        let bx = Bx::of(d);
        let t = bx.half[0];
        line(d, (t + R + 0.03, 0.0, R), (-1.0, 0.0), 2.0, ball_layer, 80)
    };
    for angle in [0.0f32, 90.0, 200.0] {
        let mut on1 = def(angle);
        on1.layer = Some(1);
        let on0 = def(angle);
        let bx = Bx::of(&on0);
        for (what, d, ball_layer, touches) in [
            ("target layer 1, ball layer 0", &on1, 0u8, false),
            ("target layer 0, ball layer 1", &on0, 1, false),
            ("target layer 1, ball layer 1", &on1, 1, true),
            ("target layer 0, ball layer 0", &on0, 0, true),
        ] {
            let tr = head_on(d, ball_layer);
            assert_eq!(
                ever_closed(&tr),
                touches,
                "angle {angle}: {what}: switch closed = {}",
                ever_closed(&tr)
            );
            if !touches {
                // It really went through the box's volume.
                let crossed = tr.iter().any(|r| bx.local(r.pos)[0] < -bx.half[0] - R);
                assert!(
                    crossed,
                    "angle {angle}: {what}: ball did not cross the plane"
                );
                let last = tr.last().unwrap();
                assert!(
                    (f64::from(last.vel.length()) - 2.0).abs() < 1e-4,
                    "{what}: deflected"
                );
            }
        }
    }
}

// ------------------------------------------------------------------ (f)(g)

/// Probes the stand-up's box with 0.5 m/s balls aimed at its edges. `margin`
/// is how far (mm) the aim is inside (hit) or outside (miss) the contact
/// range of the box along each axis. Returns the failures.
fn probe_edges(d: &MechDef, margin_mm: f64) -> Vec<String> {
    let bx = Bx::of(d);
    let (hu, hs, hz) = (bx.half[0], bx.half[1], bx.half[2]);
    let m = mm(margin_mm);
    let mut bad = Vec::new();
    let mut check = |what: String, tr: Vec<Rec>, want: bool| {
        if ever_closed(&tr) != want {
            bad.push(format!(
                "{what}: switch closed = {}, want {want}",
                ever_closed(&tr)
            ));
        }
    };
    // Along side (end edges): head-on at the +u face, off-centre by +-(hs + R -/+ margin).
    for sgn in [1.0f64, -1.0] {
        for (inside, off) in [(true, hs + R - m), (false, hs + R + m)] {
            let tr = line(d, (hu + R + 0.03, sgn * off, R), (-1.0, 0.0), 0.5, 0, 400);
            check(
                format!("side end {sgn:+} inside={inside} (off {:.2} mm)", off * 1e3),
                tr,
                inside,
            );
        }
    }
    // Along u (thickness edges): approach the +side end face moving -side.
    for sgn in [1.0f64, -1.0] {
        for (inside, off) in [(true, hu + R - m), (false, hu + R + m)] {
            let tr = line(d, (sgn * off, hs + R + 0.03, R), (0.0, -1.0), 0.5, 0, 400);
            check(
                format!(
                    "thickness edge {sgn:+} inside={inside} (off {:.2} mm)",
                    off * 1e3
                ),
                tr,
                inside,
            );
        }
    }
    // Height (top edge): approach the +u face at z = 2 hz + R -/+ margin.
    for (inside, z) in [(true, 2.0 * hz + R - m), (false, 2.0 * hz + R + m)] {
        let tr = line(d, (hu + R + 0.03, 0.0, z), (-1.0, 0.0), 0.5, 0, 400);
        check(
            format!("top edge inside={inside} (z {:.2} mm)", z * 1e3),
            tr,
            inside,
        );
    }
    bad
}

/// REQ-VIS-001 (f): with size overrides (length 40, height 20, thickness 8
/// and others) a ball aimed 1 mm inside the face's edge hits, one aimed two
/// ball radii outside along side misses, and one arriving over the top at
/// more than height + radius does not touch it.
#[test]
fn req_vis_001_size_overrides_set_the_box() {
    let mut bad = Vec::new();
    for (l, h, t) in [
        (40.0f32, 20.0f32, 8.0f32),
        (10.0, 10.0, 3.0),
        (60.0, 50.0, 6.0),
    ] {
        for angle in [0.0f32, 30.0, 90.0, 200.0] {
            let d = sized(angle, l, h, t);
            let bx = Bx::of(&d);
            let (hu, hs, hz) = (bx.half[0], bx.half[1], bx.half[2]);
            let tag = format!("{l}x{h}x{t} angle {angle}");
            // 1 mm inside the end of the face: a flat hit that rebounds.
            for sgn in [1.0f64, -1.0] {
                let tr = line(
                    &d,
                    (
                        hu + R + 0.03,
                        sgn * (hs - mm(1.0)),
                        min_f64(R, 2.0 * hz - mm(1.0)),
                    ),
                    (-1.0, 0.0),
                    1.0,
                    0,
                    300,
                );
                if !ever_closed(&tr) || !tr.iter().any(|r| bx.u_comp(r.vel) > 0.0) {
                    bad.push(format!(
                        "{tag}: aimed 1 mm inside end {sgn:+}: no hit/rebound"
                    ));
                }
                // Two radii outside along side: a clean miss.
                let tr = line(
                    &d,
                    (hu + R + 0.03, sgn * (hs + 2.0 * R), R),
                    (-1.0, 0.0),
                    1.0,
                    0,
                    300,
                );
                if ever_closed(&tr) {
                    bad.push(format!("{tag}: aimed 2R outside end {sgn:+}: touched"));
                }
            }
            // Over the top: centre above height + radius + 1 mm.
            let tr = line(
                &d,
                (hu + R + 0.03, 0.0, 2.0 * hz + R + mm(1.0)),
                (-1.0, 0.0),
                1.0,
                0,
                300,
            );
            if ever_closed(&tr) {
                bad.push(format!("{tag}: over the top: touched"));
            }
            // And just below the top edge it touches (flat hit).
            let z = max_f64(2.0 * hz - mm(1.0), mm(1.0));
            let tr = line(&d, (hu + R + 0.03, 0.0, z), (-1.0, 0.0), 1.0, 0, 300);
            if !ever_closed(&tr) {
                bad.push(format!("{tag}: 1 mm below the top: not touched"));
            }
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    // Edge probes to 0.5 mm of the overridden box.
    let mut bad = Vec::new();
    for angle in [0.0f32, 30.0, 90.0, 200.0] {
        for e in probe_edges(&sized(angle, 40.0, 20.0, 8.0), 0.5) {
            bad.push(format!("40x20x8 angle {angle}: {e}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// REQ-VIS-001 (g): with no size overrides the box is 25 x 32 x 5 mm: balls
/// aimed at its length, thickness and height edges to within 0.5 mm hit
/// inside the contact range and miss outside it.
#[test]
fn req_vis_001_defaults_are_25_by_32_by_5_mm() {
    let mut bad = Vec::new();
    for angle in [0.0f32, 30.0, 90.0, 200.0] {
        let d = def(angle);
        let bx = Bx::of(&d);
        assert_eq!(bx.half, [0.0025, 0.0125, 0.016], "contract defaults");
        for e in probe_edges(&d, 0.5) {
            bad.push(format!("defaults angle {angle}: {e}"));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

// ------------------------------------------------------------------ (h)

/// REQ-VIS-001 (h), R11: non-finite, zero, negative and absurd (10 m)
/// `length`, `height` and `thickness`, and a non-finite `angle_deg`, are
/// `Err(MechError::BadParameter)`; a non-finite `position` is an error
/// (`BadParameter`, or `BadPosition` which the existing mech API uses for
/// positions). None panics, and the failing mech's index is reported.
#[test]
fn req_vis_001_hostile_parameters_are_errors() {
    let defaults = PhysicsDefaults::builtin();
    let bad_values = [
        f32::NAN,
        f32::INFINITY,
        f32::NEG_INFINITY,
        0.0,
        -1.0,
        -25.0,
        1.0e4, // 10 m in mm
        1.0e30,
    ];
    let mut bad = Vec::new();
    let mut run = |what: String, d: MechDef, position_error: bool| {
        // Index 1: the valid mech before it must not mask the error.
        let specs = [spec_of(&def(90.0)), spec_of(&d)];
        match MechSet::new(&specs, &defaults) {
            Err(MechError::BadParameter { mech: 1, .. }) => {}
            Err(MechError::BadPosition { mech: 1 }) if position_error => {}
            other => bad.push(format!("{what}: {:?}", other.map(|s| s.len()))),
        }
    };
    for v in bad_values {
        let mut d = def(90.0);
        d.length = Some(v);
        run(format!("length {v}"), d, false);
        let mut d = def(90.0);
        d.height = Some(v);
        run(format!("height {v}"), d, false);
        let mut d = def(90.0);
        d.thickness = Some(v);
        run(format!("thickness {v}"), d, false);
    }
    for v in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        let mut d = def(90.0);
        d.angle_deg = Some(v);
        run(format!("angle {v}"), d, false);
        for axis in 0..3 {
            let mut p = POS;
            p[axis] = v;
            let mut d = def(90.0);
            d.position = Some(p);
            run(format!("position[{axis}] {v}"), d, true);
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
    // And a valid one beside them is fine.
    assert!(MechSet::new(&[spec_of(&def(90.0))], &defaults).is_ok());
}

// ------------------------------------------------------------------ (i)

/// REQ-VIS-001 (i), R3: the same scenario twice (including one with gravity
/// on a floor, a ball resting against the face) gives bit-identical ball
/// states and switch histories.
#[test]
fn req_vis_001_scenarios_are_bit_deterministic() {
    for angle in [0.0f32, 37.0, 200.0] {
        let d = def(angle);
        let a = shot(&d, 1.7, 20.0, mm(3.0), R, 0, 500);
        let b = shot(&d, 1.7, 20.0, mm(3.0), R, 0, 500);
        assert_eq!(
            a.iter().map(Rec::bits).collect::<Vec<_>>(),
            b.iter().map(Rec::bits).collect::<Vec<_>>(),
            "angle {angle}"
        );
        let bx = Bx::of(&d);
        let start = bx.world(bx.half[0] + R + 0.01, 0.0, R + 1e-4);
        let vel = bx.dir(-1.0, 0.3) * 0.8;
        let g = Vec3::new(0.0, 0.0, -9.81);
        let run = || fly(&d, &floor_world(), g, start, vel, 0, 700);
        let (x, y) = (run(), run());
        assert_eq!(
            x.iter().map(Rec::bits).collect::<Vec<_>>(),
            y.iter().map(Rec::bits).collect::<Vec<_>>(),
            "angle {angle} on a floor"
        );
        assert!(
            ever_closed(&x),
            "angle {angle}: the floor shot touched the target"
        );
    }
}
