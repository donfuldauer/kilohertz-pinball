//! SPEC §4 Subphase 2.7 Verification 2, KP-053 (issue #134): Magnus
//! free-flight accuracy must not depend on the gravity the hook was
//! registered with.
//!
//! Independent black-box tests. A spinning ball flies through an empty
//! world (no contacts), so the only velocity changes per 1 ms tick are the
//! solver's gravity `g·DT` and the Magnus hook (SPEC §4 2.2-S sub-step
//! order: gravity, magnet force, external hooks). The measured lateral
//! acceleration of one tick is
//!
//! `acc = (v_after − v_before)/DT − g_applied`
//!
//! with `g_applied = solver.config().gravity` (the gravity actually in force
//! for that tick), and it must match the Magnus law (SPEC §3.2)
//!
//! `expect = S_m (ω_before × v̄) / m`,  `v̄ = ½(v_before + v_after)`
//!
//! within `|acc − expect| ≤ 1 % · |expect| + FLOOR` on every tick, for any
//! solver gravity, whether it was set before or after the hook was
//! registered, and when it changes mid-run (D9: everything is simulated
//! time, no sleeps, no wall clock).

use glam::{DVec3, Vec3};
use pin_core::fmath::{max_f32, max_f64, min_f64};
use pin_core::ids::ProfileId;
use pin_core::profiles::{BUILTIN_PROFILE_NAMES, builtin_profiles};
use pin_core::{BallProfile, PhysicsDefaults};
use pin_physics::ball::{Ball, BallEvents, BallHandle, BallSolver, BallSolverConfig, Geometry};
use pin_physics::ball_ext::{Magnus, register_all};
use pin_physics::world::{StaticWorld, StaticWorldBuilder};
use proptest::prelude::*;

/// Simulation tick (s).
const DT: f32 = 1.0e-3;

/// Glo-Ball Magnus coefficient used by these tests (kg), per the issue brief.
const S_M: f32 = 3.011_375_2e-5;

/// Enlarged Magnus coefficient for the property test (kg): ten times
/// [`S_M`] (never reduced), so `|expect|` is ≳ 0.1–5 m/s² and the 1 % bound
/// dominates the f32 floor. The per-tick rotation angle stays below 0.01 rad.
const S_M_PROP: f32 = 10.0 * S_M;

/// Relative accuracy bound of SPEC §4 Subphase 2.7 Verification 2.
const REL: f64 = 0.01;

/// Absolute f32-noise floor on the per-tick acceleration (m/s²).
///
/// The solver keeps velocity in f32. With |v| of a few m/s one ulp of a
/// velocity component is ≤ 4.8e-7 m/s; the per-tick velocity update rounds
/// at most a few times (gravity add, hook add/rotation), so `Δv` carries an
/// error of order 1e-6 m/s, i.e. `Δv/DT` an error of order 1e-4 to 5e-4 m/s²
/// per component. The difference is formed here in f64 (exact for f32
/// inputs), so the measurement itself adds no rounding. 1e-3 m/s² covers the
/// solver's own rounding with margin and stays within the brief's cap.
const FLOOR: f64 = 1.0e-3;

/// `|expect|` above which the floor is ≤ 10 % of the 1 % budget, so the
/// relative error alone is meaningful (m/s²).
const REL_ONLY_MIN: f64 = 1.0;

const G_ZERO: Vec3 = Vec3::ZERO;
const G_MOON: Vec3 = Vec3::new(0.0, 0.0, -1.62);
const G_SIDE_X: Vec3 = Vec3::new(29.4, 0.0, 0.0);
const G_SIDE_Y: Vec3 = Vec3::new(0.0, -29.4, 0.0);
const G_DEFAULT: Vec3 = Vec3::new(0.0, 0.0, -9.81);

/// The gravities exercised (SPEC §4 2.7 Verification 2 at any gravity).
const GRAVITIES: [Vec3; 5] = [G_ZERO, G_MOON, G_SIDE_X, G_SIDE_Y, G_DEFAULT];

fn globall_id() -> ProfileId {
    let i = BUILTIN_PROFILE_NAMES
        .iter()
        .position(|n| *n == "uv_globall")
        .expect("uv_globall is a builtin profile");
    ProfileId(i as u16)
}

/// Builtin profiles with `uv_globall.magnus_coeff = s_m`.
fn profiles_with(s_m: f32) -> Vec<BallProfile> {
    let mut p: Vec<BallProfile> = builtin_profiles().collect();
    let gi = globall_id().0 as usize;
    assert_eq!(p[gi].name, "uv_globall");
    p[gi].magnus_coeff = s_m;
    p
}

fn default_config() -> BallSolverConfig {
    BallSolverConfig::from_defaults(&PhysicsDefaults::builtin())
}

fn empty_world() -> StaticWorld {
    StaticWorldBuilder::new().build()
}

/// How the Magnus hook is registered.
#[derive(Clone, Copy, Debug)]
enum Hook {
    /// `register_all` (Magnus, then remanence).
    All,
    /// `add_external_force(Box::new(Magnus))` only.
    Plain,
}

/// When the test gravity is applied relative to hook registration.
#[derive(Clone, Copy, Debug)]
enum Order {
    /// (a) the solver is built with the gravity, then the hook registered.
    BuiltWith,
    /// (b) built with default gravity, hook registered, then `set_gravity`.
    SetAfter,
}

fn register(s: &mut BallSolver, hook: Hook) {
    match hook {
        Hook::All => {
            let _ = register_all(s);
        }
        Hook::Plain => s.add_external_force(Box::new(Magnus)),
    }
}

/// Builds a solver with gravity `g` installed in registration order `order`.
fn solver_for(g: Vec3, hook: Hook, order: Order, profiles: &[BallProfile]) -> BallSolver {
    match order {
        Order::BuiltWith => {
            let mut cfg = default_config();
            cfg.gravity = g;
            let mut s = BallSolver::new(cfg, profiles);
            register(&mut s, hook);
            s
        }
        Order::SetAfter => {
            let mut s = BallSolver::new(default_config(), profiles);
            register(&mut s, hook);
            s.set_gravity(g);
            s
        }
    }
}

fn d(v: Vec3) -> DVec3 {
    v.as_dvec3()
}

/// Running free-flight measurement of one ball.
struct Meter {
    s_m: f64,
    mass: f64,
    /// Ticks measured.
    ticks: usize,
    /// Worst relative error `|acc − expect| / |expect|` over all ticks.
    worst_rel: f64,
    /// Worst relative error over ticks with `|expect| ≥ REL_ONLY_MIN`.
    worst_rel_large: f64,
    /// Smallest `|expect|` seen (m/s²).
    min_expect: f64,
    /// First tick that broke the criterion, as a message.
    failure: Option<String>,
}

impl Meter {
    fn new(profiles: &[BallProfile]) -> Self {
        let p = &profiles[globall_id().0 as usize];
        Self {
            s_m: f64::from(p.magnus_coeff),
            mass: f64::from(p.mass_kg),
            ticks: 0,
            worst_rel: 0.0,
            worst_rel_large: 0.0,
            min_expect: f64::INFINITY,
            failure: None,
        }
    }

    /// Steps `n` ticks and checks the SPEC §4 2.7 Verification 2 criterion
    /// on each one.
    fn run(&mut self, s: &mut BallSolver, geo: &Geometry, h: BallHandle, n: usize) {
        let mut events = BallEvents::default();
        for _ in 0..n {
            let b0 = s.ball(h).expect("ball alive before tick");
            let (v0, w0) = (d(b0.velocity), d(b0.angular_velocity));
            let g = d(s.config().gravity);
            s.step(geo, DT, &mut events);
            let b1 = s.ball(h).expect("ball alive after tick (free flight)");
            let v1 = d(b1.velocity);
            assert!(v1.is_finite(), "velocity became non-finite: {v1:?}");
            let acc = (v1 - v0) / f64::from(DT) - g;
            let vbar = 0.5 * (v0 + v1);
            let expect = self.s_m * w0.cross(vbar) / self.mass;
            let e = expect.length();
            let err = (acc - expect).length();
            let rel = err / e;
            self.min_expect = min_f64(self.min_expect, e);
            self.worst_rel = max_f64(self.worst_rel, rel);
            if e >= REL_ONLY_MIN {
                self.worst_rel_large = max_f64(self.worst_rel_large, rel);
            }
            if err > REL * e + FLOOR && self.failure.is_none() {
                self.failure = Some(format!(
                    "tick {}: g = {g:?}, acc = {acc:?}, expect = {expect:?}, \
                     |err| = {err:.3e} > 1 % of {e:.3e} + {FLOOR:.0e} (rel {:.3} %)",
                    self.ticks,
                    rel * 100.0
                ));
            }
            self.ticks += 1;
        }
    }

    fn check(&self, label: &str) {
        if let Some(f) = &self.failure {
            panic!("{label}: SPEC §4 2.7 Verification 2 criterion broken at {f}");
        }
        assert!(
            self.worst_rel_large <= REL,
            "{label}: worst relative error {:.3} % > 1 % on large-signal ticks",
            self.worst_rel_large * 100.0
        );
    }
}

/// Adds a Glo-Ball at the origin with velocity `v` and spin `w`.
fn spawn(s: &mut BallSolver, v: Vec3, w: Vec3) -> BallHandle {
    let mut b = Ball::new(globall_id(), Vec3::ZERO);
    b.velocity = v;
    b.angular_velocity = w;
    s.add_ball(b).expect("ball slot")
}

/// One free-flight run of `ticks` ticks; returns the meter.
fn measure(g: Vec3, hook: Hook, order: Order, s_m: f32, v: Vec3, w: Vec3, ticks: usize) -> Meter {
    let profiles = profiles_with(s_m);
    let world = empty_world();
    let geo = Geometry::new(&world);
    let mut s = solver_for(g, hook, order, &profiles);
    assert_eq!(s.config().gravity, g, "solver gravity installed");
    let h = spawn(&mut s, v, w);
    let mut m = Meter::new(&profiles);
    m.run(&mut s, &geo, h, ticks);
    m
}

// ------------------------------------------------------------ deterministic

/// The failing-case shape of issue #134 (Glo-Ball S_m, spin nearly along
/// the velocity so |ω × v| is small and a gravity bias shows up).
const W_CASE: Vec3 = Vec3::new(-255.0, -155.0, -127.0);
const V_CASE: Vec3 = Vec3::new(-2.42, -1.28, -1.28);

fn deterministic_case(g: Vec3, label: &str) {
    for hook in [Hook::All, Hook::Plain] {
        let m = measure(g, hook, Order::SetAfter, S_M, V_CASE, W_CASE, 40);
        eprintln!(
            "{label} ({hook:?}, set_gravity after registration): worst relative error \
             {:.4} % over {} ticks (min |expect| {:.4} m/s²)",
            m.worst_rel * 100.0,
            m.ticks,
            m.min_expect
        );
        m.check(&format!("{label} {hook:?}"));
        assert!(
            m.worst_rel <= REL,
            "{label} {hook:?}: worst relative error {:.3} % > 1 %",
            m.worst_rel * 100.0
        );
    }
}

/// SPEC §4 Subphase 2.7 Verification 2, KP-053: zero gravity set after
/// registration, Glo-Ball defaults; max relative error ≤ 1 %.
#[test]
fn spec_2_7_v2_kp053_zero_gravity_set_after_registration() {
    deterministic_case(G_ZERO, "zero g");
}

/// SPEC §4 Subphase 2.7 Verification 2, KP-053: moon gravity set after
/// registration, Glo-Ball defaults; max relative error ≤ 1 %.
#[test]
fn spec_2_7_v2_kp053_moon_gravity_set_after_registration() {
    deterministic_case(G_MOON, "moon g");
}

/// SPEC §4 Subphase 2.7 Verification 2, KP-053: 29.4 m/s² sideways gravity
/// set after registration, Glo-Ball defaults; max relative error ≤ 1 %.
#[test]
fn spec_2_7_v2_kp053_sideways_gravity_set_after_registration() {
    deterministic_case(G_SIDE_X, "sideways +x 29.4");
    deterministic_case(G_SIDE_Y, "sideways -y 29.4");
}

/// SPEC §4 Subphase 2.7 Verification 2, KP-053: gravity changed mid-run
/// (default → moon → 29.4 sideways); the criterion holds on every tick,
/// including the first tick after each change, so the hook reads the
/// gravity of the current sub-step instead of a cached one.
#[test]
fn spec_2_7_v2_kp053_gravity_changed_mid_run() {
    for hook in [Hook::All, Hook::Plain] {
        let profiles = profiles_with(S_M);
        let world = empty_world();
        let geo = Geometry::new(&world);
        let mut s = BallSolver::new(default_config(), &profiles);
        register(&mut s, hook);
        let h = spawn(&mut s, V_CASE, W_CASE);
        let mut m = Meter::new(&profiles);
        m.run(&mut s, &geo, h, 20);
        s.set_gravity(G_MOON);
        m.run(&mut s, &geo, h, 20);
        s.set_gravity(G_SIDE_X);
        m.run(&mut s, &geo, h, 20);
        eprintln!(
            "mid-run change ({hook:?}): worst relative error {:.4} % over {} ticks",
            m.worst_rel * 100.0,
            m.ticks
        );
        assert_eq!(m.ticks, 60);
        m.check(&format!("mid-run {hook:?}"));
        assert!(
            m.worst_rel <= REL,
            "worst relative error {:.3} % > 1 %",
            m.worst_rel * 100.0
        );
    }
}

/// SPEC §4 Subphase 2.7 Verification 2, KP-053 control: with
/// `magnus_coeff = 0` the hook adds exactly nothing, so under any gravity
/// (set after registration) every tick's velocity is bit-identical to a
/// solver without the hook and the velocity change is exactly `g·DT`.
#[test]
fn spec_2_7_v2_kp053_zero_coefficient_adds_nothing() {
    let profiles = profiles_with(0.0);
    let world = empty_world();
    let geo = Geometry::new(&world);
    for g in GRAVITIES {
        for hook in [Hook::All, Hook::Plain] {
            let mut with = solver_for(g, hook, Order::SetAfter, &profiles);
            let mut without = BallSolver::new(default_config(), &profiles);
            without.set_gravity(g);
            let hw = spawn(&mut with, V_CASE, W_CASE);
            let ho = spawn(&mut without, V_CASE, W_CASE);
            let mut ev = BallEvents::default();
            for tick in 0..40 {
                let v0 = with.ball(hw).unwrap().velocity;
                with.step(&geo, DT, &mut ev);
                without.step(&geo, DT, &mut ev);
                let v1 = with.ball(hw).unwrap().velocity;
                let vo = without.ball(ho).unwrap().velocity;
                assert_eq!(
                    v1.to_array().map(f32::to_bits),
                    vo.to_array().map(f32::to_bits),
                    "g = {g:?} {hook:?} tick {tick}: hook with S_m = 0 changed the velocity"
                );
                // Δv is g·DT up to the solver's own f32 rounding of its
                // gravity integration (the hookless solver above rounds the
                // same way; see DECISIONS.md "#134 — Zero-coefficient
                // control compares bits with a hookless solver"): at most
                // 2 ulp of the velocity component.
                for i in 0..3 {
                    let ulp = f32::EPSILON * max_f32(v0[i].abs(), v1[i].abs());
                    let dv = f64::from(v1[i]) - f64::from(v0[i]);
                    let gdt = f64::from(g[i]) * f64::from(DT);
                    assert!(
                        (dv - gdt).abs() <= 2.0 * f64::from(ulp),
                        "g = {g:?} {hook:?} tick {tick} axis {i}: Δv = {dv:e} vs g·DT = {gdt:e}"
                    );
                }
            }
        }
    }
}

// ----------------------------------------------------------------- property

/// Spin with components in ±300 rad/s and |ω| ≥ 100.
fn spin() -> impl Strategy<Value = Vec3> {
    (-300.0f32..300.0, -300.0f32..300.0, -300.0f32..300.0)
        .prop_map(|(x, y, z)| Vec3::new(x, y, z))
        .prop_filter("|ω| ≥ 100 rad/s", |w| w.length() >= 100.0)
}

/// Velocity with components in ±4 m/s and |v| ≥ 1.
fn velocity() -> impl Strategy<Value = Vec3> {
    (-4.0f32..4.0, -4.0f32..4.0, -4.0f32..4.0)
        .prop_map(|(x, y, z)| Vec3::new(x, y, z))
        .prop_filter("|v| ≥ 1 m/s", |v| v.length() >= 1.0)
}

/// `v` not parallel to `ω` within 10°.
fn not_parallel(w: Vec3, v: Vec3) -> bool {
    let c = (w.dot(v) / (w.length() * v.length())).abs();
    c <= libm::cosf(10.0f32.to_radians())
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 64, ..ProptestConfig::default() })]

    /// SPEC §4 Subphase 2.7 Verification 2, KP-053 property: for random
    /// spin and velocity, at zero, moon, 29.4 m/s² sideways (+x and −y) and
    /// default gravity, in both registration orders (built with the gravity
    /// then hooked; hooked at default gravity then `set_gravity`), with
    /// `register_all` and with plain `Magnus`, every one of 25 free-flight
    /// ticks meets `|acc − expect| ≤ 1 %·|expect| + FLOOR`. Run with the
    /// Glo-Ball `S_m` and with `S_m` enlarged ten-fold (`S_M_PROP`), which
    /// lifts `|expect|` well above the f32 floor for most draws so the 1 %
    /// bound, not the floor, decides.
    #[test]
    fn spec_2_7_v2_kp053_magnus_accuracy_any_gravity(
        (w, v) in (spin(), velocity()).prop_filter("v not ∥ ω within 10°", |(w, v)| not_parallel(*w, *v)),
    ) {
        for g in GRAVITIES {
            for order in [Order::BuiltWith, Order::SetAfter] {
                for hook in [Hook::All, Hook::Plain] {
                    for s_m in [S_M, S_M_PROP] {
                        let m = measure(g, hook, order, s_m, v, w, 25);
                        prop_assert!(
                            m.failure.is_none() && m.worst_rel_large <= REL,
                            "g = {:?} {:?} {:?} S_m = {:e} ω = {:?} v = {:?}: {:?} \
                             (worst rel {:.3} %)",
                            g, order, hook, s_m, w, v, m.failure, m.worst_rel * 100.0
                        );
                    }
                }
            }
        }
    }
}
