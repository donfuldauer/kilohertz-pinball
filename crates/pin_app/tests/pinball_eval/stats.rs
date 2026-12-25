//! Numeric helpers. [`self_check`] runs before every measurement (#648 req 4, 5).
use crate::json::{Json, obj};

/// Nearest-rank percentile, the definition `scripts/windows_gpu` uses.
pub fn percentile(sorted: &[f64], p: u32) -> f64 {
    assert!(!sorted.is_empty() && (1..=100).contains(&p));
    sorted[(p as usize * sorted.len()).div_ceil(100) - 1]
}

pub fn sorted(values: &[f64]) -> Vec<f64> {
    let mut v = values.to_vec();
    v.sort_by(f64::total_cmp);
    v
}

/// p50, p95, p99, max and the frames above three times the median.
pub fn distribution(values: &[f64]) -> Json {
    let v = sorted(values);
    let p50 = percentile(&v, 50);
    obj! {
        "p50" => p50,
        "p95" => percentile(&v, 95),
        "p99" => percentile(&v, 99),
        "max" => v[v.len() - 1],
        "over_3x_median" => v.iter().filter(|x| **x > 3. * p50).count(),
    }
}

/// Count, min, max, mean and spread (max - min) of one repeated measurement.
pub fn spread(values: &[f64]) -> Json {
    let v = sorted(values);
    if v.is_empty() {
        return obj! { "count" => 0u32, "min" => Json::Null, "max" => Json::Null,
        "mean" => Json::Null, "spread" => Json::Null };
    }
    let (lo, hi) = (v[0], v[v.len() - 1]);
    obj! {
        "count" => v.len(),
        "min" => lo,
        "max" => hi,
        "mean" => v.iter().sum::<f64>() / v.len() as f64,
        "spread" => hi - lo,
    }
}

pub fn dot(a: [f32; 3], b: [f32; 3]) -> f64 {
    (0..3).map(|i| f64::from(a[i]) * f64::from(b[i])).sum()
}

pub fn length(v: [f32; 3]) -> f64 {
    dot(v, v).sqrt()
}

/// Specific mechanical energy of a solid sphere, J/kg:
/// `|v|^2/2 + r^2|w|^2/5 - g.p`.
pub fn energy(p: [f32; 3], v: [f32; 3], w: [f32; 3], r: f32, g: [f32; 3]) -> f64 {
    let r = f64::from(r);
    0.5 * dot(v, v) + r * r * dot(w, w) / 5. - dot(g, p)
}

/// Restitution from the normal velocities at the two ends of the 1 ms tick
/// that holds the impact. `n` points from the surface to the ball, and
/// `toi` is the free-flight time before contact. Gravity acts for `toi`
/// before the impact and for the rest of the tick after it.
pub fn restitution(before: [f32; 3], after: [f32; 3], n: [f32; 3], g: [f32; 3], toi: f64) -> f64 {
    let gn = dot(g, n);
    let approach = -(dot(before, n) + gn * toi);
    let rebound = dot(after, n) - gn * (0.001 - toi);
    rebound / approach
}

/// FNV-1a over a sequence of state hashes.
#[derive(Clone, Copy)]
pub struct Fold(pub u64);
impl Fold {
    pub const NEW: Fold = Fold(0xcbf2_9ce4_8422_2325);
    pub fn add(&mut self, x: u64) {
        for b in x.to_le_bytes() {
            self.0 = (self.0 ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
        }
    }
}

pub fn self_check() {
    let v: Vec<f64> = (1..=100).rev().map(f64::from).collect();
    let s = sorted(&v);
    assert_eq!([50, 95, 99].map(|p| percentile(&s, p)), [50., 95., 99.]);
    assert_eq!(percentile(&[7.], 50), 7.);
    // 1 kg at 2 m/s, rolling, 0.5 m up a vertical field of 10 m/s^2:
    // 2 + 2*4/10 + 5 J.
    let e = energy(
        [0., 0., 0.5],
        [2., 0., 0.],
        [0., 4., 0.],
        0.5,
        [0., 0., -10.],
    );
    assert!((e - 7.8).abs() < 1e-6, "{e}");
    // A drop meeting the floor after 0.4 ms at 2.004 m/s and leaving at half
    // of that, slowed by gravity for the other 0.6 ms.
    let after = [0., 0., 0.5 * 2.004 - 0.006];
    let e = restitution([0., 0., -2.], after, [0., 0., 1.], [0., 0., -10.], 0.0004);
    assert!((e - 0.5).abs() < 1e-6, "{e}");
}
