//! The S1 `glam_ops` probe (REQ-WEB-009, D9): FNV-1a 64 digests of the
//! exact result bits of the vector, quaternion and matrix operations the
//! simulation relies on, over a fixed stream of PCG-generated inputs.
//!
//! Ported from the S1 spike's `glam_ops(n)` with the same input stream
//! (`Pcg32` seeded `0x005E_ED51`, values in `[-1, 1)` with signed zeros),
//! the same 15 operations in the same order, and the simulation's portable
//! code paths instead of glam's SIMD types: quaternions through
//! `pin_physics::quat_ops` and `integrate_orientation`, `min`/`max` through
//! `pin_core::fmath`, and the `Vec4`/`Mat4` operations as plain `f32` code
//! that reproduces glam's SSE2 grouping (the `(x + z) + (y + w)` 4-lane
//! dot, column-by-column matrix products, the glm inverse). The results
//! are therefore the same bits on every IEEE-754 target (x86_64, aarch64,
//! wasm32 with or without `simd128`); floats are hashed through
//! `Fnv64::write_f32` (NaN canonical). DECISIONS "#179 KP-085 — glam_ops
//! port and constants".
#![forbid(unsafe_code)]

use glam::{Quat, Vec3};
use pin_core::fmath::{max_f32, min_f32};
use pin_core::{Pcg32, Rng, SeedableRng};
use pin_physics::ball::contact::integrate_orientation;
use pin_physics::quat_ops;
use pin_sim::hash::Fnv64;

/// The 15 operation names, in digest order.
pub const GLAM_OPS_NAMES: [&str; 15] = [
    "quat_mul",
    "quat_normalize",
    "quat_mul_vec3",
    "quat_conj_mul_vec3",
    "quat_from_rotation_arc",
    "integrate_orientation",
    "vec4_dot",
    "vec4_length",
    "vec4_normalize",
    "vec4_min_max",
    "mat4_mul_mat4",
    "mat4_transform_point3",
    "mat4_inverse",
    "vec3_ops",
    "libm_trig",
];

/// Inputs per digest run (the spike's `glam_ops(200_000)`).
pub const GLAM_OPS_INPUTS: u32 = 200_000;

type V4 = [f32; 4];
/// Column-major 4×4 matrix (columns `x_axis`..`w_axis`).
type M4 = [V4; 4];

/// glam SSE2 `dot4`: `(x·x' + z·z') + (y·y' + w·w')`.
fn dot4(a: V4, b: V4) -> f32 {
    let p = [a[0] * b[0], a[1] * b[1], a[2] * b[2], a[3] * b[3]];
    (p[0] + p[2]) + (p[1] + p[3])
}

/// glam SSE2 `Vec4::length`.
fn length4(a: V4) -> f32 {
    dot4(a, a).sqrt()
}

/// glam SSE2 `Vec4::normalize_or_zero` (`self · (1 / length)`).
fn normalize_or_zero4(a: V4) -> V4 {
    let rcp = 1.0 / length4(a);
    if rcp.is_finite() && rcp > 0.0 {
        a.map(|v| v * rcp)
    } else {
        [0.0; 4]
    }
}

/// glam `Mat4::quat_to_axes` (scalar in every backend).
fn quat_to_axes(q: Quat) -> [V4; 3] {
    let (x, y, z, w) = (q.x, q.y, q.z, q.w);
    let (x2, y2, z2) = (x + x, y + y, z + z);
    let (xx, xy, xz) = (x * x2, x * y2, x * z2);
    let (yy, yz, zz) = (y * y2, y * z2, z * z2);
    let (wx, wy, wz) = (w * x2, w * y2, w * z2);
    [
        [1.0 - (yy + zz), xy + wz, xz - wy, 0.0],
        [xy - wz, 1.0 - (xx + zz), yz + wx, 0.0],
        [xz + wy, yz - wx, 1.0 - (xx + yy), 0.0],
    ]
}

/// glam `Mat4::from_scale_rotation_translation`.
fn from_srt(s: Vec3, q: Quat, t: Vec3) -> M4 {
    let [x, y, z] = quat_to_axes(q);
    [
        x.map(|v| v * s.x),
        y.map(|v| v * s.y),
        z.map(|v| v * s.z),
        [t.x, t.y, t.z, 1.0],
    ]
}

/// glam `Mat4::from_rotation_translation`.
fn from_rt(q: Quat, t: Vec3) -> M4 {
    let [x, y, z] = quat_to_axes(q);
    [x, y, z, [t.x, t.y, t.z, 1.0]]
}

/// glam SSE2 `Mat4::mul_vec4`: `((x·v.x + y·v.y) + z·v.z) + w·v.w`.
fn mul_vec4(m: &M4, v: V4) -> V4 {
    core::array::from_fn(|i| ((m[0][i] * v[0] + m[1][i] * v[1]) + m[2][i] * v[2]) + m[3][i] * v[3])
}

/// glam `Mat4 * Mat4`, column by column.
fn mul_mat4(a: &M4, b: &M4) -> M4 {
    core::array::from_fn(|c| mul_vec4(a, b[c]))
}

/// glam SSE2 `Mat4::transform_point3`: `((x·p.x + y·p.y) + z·p.z) + w`.
fn transform_point3(m: &M4, p: Vec3) -> [f32; 3] {
    core::array::from_fn(|i| ((m[0][i] * p.x + m[1][i] * p.y) + m[2][i] * p.z) + m[3][i])
}

/// glam SSE2 `Mat4::inverse` (the glm algorithm; the determinant through
/// [`dot4`], then a multiply by its reciprocal).
fn inverse(m: &M4) -> M4 {
    let [
        [m00, m01, m02, m03],
        [m10, m11, m12, m13],
        [m20, m21, m22, m23],
        [m30, m31, m32, m33],
    ] = *m;
    let coef00 = m22 * m33 - m32 * m23;
    let coef02 = m12 * m33 - m32 * m13;
    let coef03 = m12 * m23 - m22 * m13;
    let coef04 = m21 * m33 - m31 * m23;
    let coef06 = m11 * m33 - m31 * m13;
    let coef07 = m11 * m23 - m21 * m13;
    let coef08 = m21 * m32 - m31 * m22;
    let coef10 = m11 * m32 - m31 * m12;
    let coef11 = m11 * m22 - m21 * m12;
    let coef12 = m20 * m33 - m30 * m23;
    let coef14 = m10 * m33 - m30 * m13;
    let coef15 = m10 * m23 - m20 * m13;
    let coef16 = m20 * m32 - m30 * m22;
    let coef18 = m10 * m32 - m30 * m12;
    let coef19 = m10 * m22 - m20 * m12;
    let coef20 = m20 * m31 - m30 * m21;
    let coef22 = m10 * m31 - m30 * m11;
    let coef23 = m10 * m21 - m20 * m11;
    let fac0 = [coef00, coef00, coef02, coef03];
    let fac1 = [coef04, coef04, coef06, coef07];
    let fac2 = [coef08, coef08, coef10, coef11];
    let fac3 = [coef12, coef12, coef14, coef15];
    let fac4 = [coef16, coef16, coef18, coef19];
    let fac5 = [coef20, coef20, coef22, coef23];
    let vec0 = [m10, m00, m00, m00];
    let vec1 = [m11, m01, m01, m01];
    let vec2 = [m12, m02, m02, m02];
    let vec3 = [m13, m03, m03, m03];
    // ((a·f − b·g) + c·h) · sign, lane by lane (the sign multiply is exact).
    let comb = |a: V4, f: V4, b: V4, g: V4, c: V4, h: V4, sign: V4| -> V4 {
        core::array::from_fn(|i| ((a[i] * f[i] - b[i] * g[i]) + c[i] * h[i]) * sign[i])
    };
    let sign_a = [1.0, -1.0, 1.0, -1.0];
    let sign_b = [-1.0, 1.0, -1.0, 1.0];
    let inv0 = comb(vec1, fac0, vec2, fac1, vec3, fac2, sign_a);
    let inv1 = comb(vec0, fac0, vec2, fac3, vec3, fac4, sign_b);
    let inv2 = comb(vec0, fac1, vec1, fac3, vec3, fac5, sign_a);
    let inv3 = comb(vec0, fac2, vec1, fac4, vec2, fac5, sign_b);
    let row = [inv0[0], inv1[0], inv2[0], inv3[0]];
    let rcp = 1.0 / dot4(m[0], row);
    [inv0, inv1, inv2, inv3].map(|c| c.map(|v| v * rcp))
}

/// The digests of [`GLAM_OPS_NAMES`] over `n` inputs, in name order.
#[must_use]
pub fn digests(n: u32) -> [(&'static str, u64); 15] {
    let mut rng = Pcg32::seed_from_u64(0x005E_ED51);
    let mut f = move || {
        let r = rng.next_u32();
        if r % 97 == 0 {
            if r & 1 == 0 { 0.0 } else { -0.0 }
        } else {
            (r >> 8) as f32 / (1u32 << 24) as f32 * 2.0 - 1.0
        }
    };
    let mut h = [Fnv64::new(); 15];
    let w = |h: &mut Fnv64, v: &[f32]| v.iter().for_each(|x| h.write_f32(*x));
    let q4 = |q: Quat| [q.x, q.y, q.z, q.w];
    for _ in 0..n {
        // The evaluation order of the spike's argument lists (left to right).
        let qa = quat_ops::normalize(Quat::from_xyzw(f(), f(), f(), f()));
        let qb = quat_ops::normalize(Quat::from_xyzw(f(), f(), f(), f()));
        let v = Vec3::new(f(), f(), f());
        let wv = Vec3::new(f() * 300.0, f() * 300.0, f() * 300.0);
        let a = [f(), f(), f(), f()];
        let b = [f(), f(), f(), f()];
        w(&mut h[0], &q4(quat_ops::mul(qa, qb)));
        w(
            &mut h[1],
            &q4(quat_ops::normalize(Quat::from_xyzw(a[0], a[1], a[2], a[3]))),
        );
        w(&mut h[2], &quat_ops::mul_vec3(qa, v).to_array());
        let conj = Quat::from_xyzw(-qa.x, -qa.y, -qa.z, qa.w);
        w(&mut h[3], &quat_ops::mul_vec3(conj, v).to_array());
        if v.length_squared() > 1e-6 {
            w(
                &mut h[4],
                &q4(quat_ops::from_rotation_arc(Vec3::Z, v.normalize())),
            );
        }
        w(&mut h[5], &q4(integrate_orientation(qa, wv, 0.001)));
        h[6].write_f32(dot4(a, b));
        h[7].write_f32(length4(a));
        w(&mut h[8], &normalize_or_zero4(a));
        let mn: V4 = core::array::from_fn(|i| min_f32(a[i], b[i]));
        let mx: V4 = core::array::from_fn(|i| max_f32(a[i], b[i]));
        w(&mut h[9], &mn);
        w(&mut h[9], &mx);
        let ma = from_rt(qa, v);
        let mb = from_srt(Vec3::new(1.0 + a[0].abs(), 1.0, 2.0), qb, wv);
        for c in mul_mat4(&ma, &mb) {
            w(&mut h[10], &c);
        }
        w(&mut h[11], &transform_point3(&mb, v));
        for c in inverse(&mb) {
            w(&mut h[12], &c);
        }
        w(
            &mut h[13],
            &(v.cross(wv).normalize_or_zero() + v * v.dot(wv) - wv.length() * v).to_array(),
        );
        h[14].write_f32(libm::sinf(wv.x));
        h[14].write_f32(libm::atan2f(wv.y, wv.z));
        h[14].write_f32(libm::expf(a[0] * 10.0));
    }
    core::array::from_fn(|i| (GLAM_OPS_NAMES[i], h[i].finish()))
}
