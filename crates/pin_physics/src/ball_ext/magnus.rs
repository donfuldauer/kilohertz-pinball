//! Magnus force `F = S_m (ω × v)` (PLAN.md §3.2).

use glam::Vec3;
use pin_core::BallProfile;

use crate::ball::{Ball, BallHandle, ExternalForce, ForceContext};

/// "No force" as a hook result: `-0.0` in every component, the identity
/// of IEEE addition (`x + -0.0 == x` bit for bit, also for `x = -0.0`),
/// so adding it to the solver's force sum cannot change a single bit.
/// It compares equal to [`Vec3::ZERO`].
pub(crate) const NO_FORCE: Vec3 = Vec3::splat(-0.0);

/// The instantaneous Magnus force `S_m (ω × v)` (N), with `S_m` in kg,
/// `ω` in rad/s and `v` in m/s. Perpendicular to `v`.
#[must_use]
pub fn magnus_force(magnus_coeff: f32, angular_velocity: Vec3, velocity: Vec3) -> Vec3 {
    angular_velocity.cross(velocity) * magnus_coeff
}

/// The Magnus force the hook applies over one sub-step of `h` seconds: the
/// mean force of the exact solution of `m·dv/dt = S_m (ω × v)` with `ω`
/// held constant over the sub-step, i.e. `m (R v − v) / h` where `R`
/// rotates `v` about `ω` by `φ = S_m |ω| h / m`.
///
/// To first order in `φ` this is [`magnus_force`]; unlike the explicit
/// force it leaves `|v + F h / m|` equal to `|v|` up to rounding, so the
/// Magnus term does no work even at large spin (the explicit force adds
/// `(F h / m)²` to `|v|²` every sub-step). Returns exactly zero (as `-0.0`)
/// for `S_m = 0`, `ω = 0`, a non-positive mass or step, or any non-finite
/// input.
#[must_use]
pub fn magnus_step_force(
    magnus_coeff: f32,
    mass: f32,
    angular_velocity: Vec3,
    velocity: Vec3,
    h: f32,
) -> Vec3 {
    let positive = |x: f32| x.is_finite() && x > 0.0;
    if magnus_coeff == 0.0 || !magnus_coeff.is_finite() || !positive(mass) || !positive(h) {
        return NO_FORCE;
    }
    if angular_velocity == Vec3::ZERO || !velocity.is_finite() {
        return NO_FORCE;
    }
    let w = angular_velocity.length();
    if !positive(w) {
        return NO_FORCE;
    }
    let axis = angular_velocity / w;
    let phi = magnus_coeff * w * h / mass;
    let v_par = axis * axis.dot(velocity);
    let v_perp = velocity - v_par;
    let side = axis.cross(velocity);
    // R v − v = (ω̂ × v) sin φ + v⊥ (cos φ − 1), with cos φ − 1 written as
    // −2 sin²(φ/2) so it keeps its precision for small φ.
    let half = libm::sinf(0.5 * phi);
    let dv = side * libm::sinf(phi) - v_perp * (2.0 * half * half);
    let f = dv * (mass / h);
    if f.is_finite() { f } else { NO_FORCE }
}

/// Gravity of `BallSolverConfig::from_defaults` (m/s²). Only the
/// context-free [`ExternalForce::force`] of [`Magnus`] assumes it; the
/// solver's call, [`ExternalForce::force_in`], reads the solver's own
/// gravity from [`ForceContext::gravity`].
pub const DEFAULT_GRAVITY: Vec3 = Vec3::new(0.0, 0.0, -9.81);

/// Magnus effect hook (PLAN.md §3.2): `F = S_m (ω × v)` with
/// `S_m = BallProfile::magnus_coeff`, integrated over each sub-step as an
/// exact rotation of the velocity ([`magnus_step_force`]), so it bends
/// the path without changing the speed.
///
/// **Midpoint velocity.** The solver adds `g·h` to the ball's velocity
/// before it calls the hooks, so the hook sees the velocity at the *end*
/// of the free-fall part of the sub-step. Evaluating Magnus there biases
/// the lateral acceleration by `(S_m/m)·ω × (g·h/2)` (≈ 2e-3 m/s² for a
/// spinning Glo-Ball, beyond 1 % at moderate speeds). The hook therefore
/// rotates the sub-step's midpoint velocity `v_mid = v − g·h/2`, with `g`
/// read from [`ForceContext::gravity`] (the gravity the solver applied in
/// that very sub-step, so it follows `BallSolver::set_gravity`). The
/// applied change is a pure rotation of `v_mid` (perpendicular to it: no
/// work by the midpoint rule).
///
/// The context-free [`ExternalForce::force`] has no [`ForceContext`]; it
/// is a convenience that assumes [`DEFAULT_GRAVITY`] and is right only for
/// a solver with the default gravity. The solver never calls it (it calls
/// `force_in`).
///
/// Stateless. A ball whose profile has `magnus_coeff = 0` (every built-in
/// profile but `uv_globall`) or that does not spin gets exactly no force,
/// so it is bit-identical to a solver without the hook.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Magnus;

impl Magnus {
    /// The Magnus hook (it reads the solver's gravity from
    /// [`ForceContext::gravity`]).
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

/// The hook's force for `ball` over a sub-step `h` with gravity `g`.
fn step_force(gravity: Vec3, ball: &Ball, profile: &BallProfile, h: f32) -> Vec3 {
    if profile.magnus_coeff == 0.0 {
        return NO_FORCE;
    }
    let v_mid = ball.velocity - gravity * (0.5 * h);
    magnus_step_force(
        profile.magnus_coeff,
        profile.mass_kg,
        ball.angular_velocity,
        v_mid,
        h,
    )
}

impl ExternalForce for Magnus {
    /// The Magnus force over the sub-step `dt`, rotating the midpoint
    /// velocity `v − ctx.gravity·dt/2`.
    fn force_in(
        &mut self,
        ctx: &ForceContext<'_>,
        _handle: BallHandle,
        ball: &Ball,
        profile: &BallProfile,
        dt: f32,
    ) -> Vec3 {
        step_force(ctx.gravity, ball, profile, dt)
    }

    /// Convenience without a context: as [`force_in`](Self::force_in) with
    /// gravity [`DEFAULT_GRAVITY`], so only right for a solver with the
    /// default gravity. The solver never calls it.
    fn force(&mut self, _handle: BallHandle, ball: &Ball, profile: &BallProfile, dt: f32) -> Vec3 {
        step_force(DEFAULT_GRAVITY, ball, profile, dt)
    }
}
