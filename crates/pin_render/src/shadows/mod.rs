//! Shadows (#96 KP-016, REQ-VIS-004): the GPU-free half.
//!
//! The PBR pass ([`PbrRenderer`](crate::pbr::PbrRenderer)) gains one
//! directional **room key light** ([`KeyLight`]) with an orthographic,
//! PCF-filtered shadow map, and an analytic **contact shadow** of each ball
//! ([`ShadowSphere`]) on the surfaces near it. This module holds what does
//! not need an adapter: the quality knobs ([`ShadowSettings`],
//! [`ShadowFilter`]), the light-matrix fitting ([`fit_light_frame`]), the
//! bias maths ([`receiver_plane_gradient`], [`biased_receiver_depth`]), the
//! PCF weights ([`pcf_weights`]) and a CPU reference of the sphere
//! occlusion ([`sphere_key_occlusion`], [`sphere_ambient_occlusion`],
//! [`contact_visibility`]) and of the point-light ball shadows
//! ([`sphere_point_occlusion`], [`point_shadow_spheres`],
//! [`point_light_visibility`]) that the WGSL in `pbr/shaders/forward.wgsl`
//! mirrors term for term.
//!
//! # Conventions
//! * World frame: the table frame, z up, metres (as the rest of `pbr`).
//! * A [`KeyLight`]'s `direction` is the direction the light **travels**
//!   (from the light toward the scene); `L = -direction / |direction|`
//!   points toward the light.
//! * Light space ([`LightFrame`]): `right`, `up`, `forward` (= the unit
//!   travel direction) are orthonormal; clip x = `dot(p - center, right) /
//!   radius`, clip y = `dot(p - center, up) / radius`, clip depth =
//!   `(dot(p - center, forward) - near) / (far - near)` in `0..1` (wgpu).
//!   Map texture coordinates: `u = 0.5 + 0.5 x`, `v = 0.5 - 0.5 y`.
//! * Visibility 1 = lit, 0 = fully shadowed. The map visibility and the
//!   analytic sphere visibility combine with `min` (a ball that is also in
//!   the map is not darkened twice).

use crate::pbr::math::Mat4;

/// The shadow-map filter (REQ-VIS-004): box-weighted percentage-closer
/// filtering with texel-sized steps, each tap a bilinear hardware
/// comparison.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShadowFilter {
    /// One comparison tap.
    Hard,
    /// 3×3 taps, box weights.
    Pcf3x3,
    /// 5×5 taps, box weights.
    Pcf5x5,
}

impl ShadowFilter {
    /// Half width of the tap grid in texels: 0, 1 or 2.
    pub fn kernel_radius(self) -> u32 {
        match self {
            ShadowFilter::Hard => 0,
            ShadowFilter::Pcf3x3 => 1,
            ShadowFilter::Pcf5x5 => 2,
        }
    }

    /// Number of taps: 1, 9 or 25.
    pub fn taps(self) -> u32 {
        let side = 2 * self.kernel_radius() + 1;
        side * side
    }
}

/// The box weights of `filter`, row by row (`taps()` entries, each
/// `1 / taps()`; they sum to 1). The tap at index `k` sits at texel offset
/// `(k % side - radius, k / side - radius)`.
pub fn pcf_weights(filter: ShadowFilter) -> impl Iterator<Item = f32> {
    let taps = filter.taps();
    let w = 1.0 / taps as f32;
    (0..taps).map(move |_| w)
}

/// Shadow quality knobs and the off switch (REQ-VIS-004; REQ-VIS-005
/// quality presets set these plain fields).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowSettings {
    /// Master switch: the shadow map **and** the contact shadows. Off, the
    /// renderer allocates no map (a 1×1 dummy is bound) and runs no shadow
    /// pass.
    pub enabled: bool,
    /// Square shadow-map edge in texels; [`clamped`](Self::clamped) to
    /// `256..=8192` and rounded down to a power of two.
    pub map_size: u32,
    /// The PCF filter.
    pub filter: ShadowFilter,
    /// Constant bias along the light direction (metres, `>= 0`).
    pub depth_bias: f32,
    /// Receiver offset along its geometric normal (metres, `>= 0`); only
    /// the offset's component along the light ray changes the compared
    /// depth, so it never moves a shadow edge sideways.
    pub normal_bias: f32,
    /// Analytic ball contact shadows (needs [`enabled`](Self::enabled)).
    pub contact_shadows: bool,
    /// Maximum darkening of the contact term, `0..=1`.
    pub contact_strength: f32,
}

/// Smallest [`ShadowSettings::map_size`].
pub const MIN_SHADOW_MAP_SIZE: u32 = 256;
/// Largest [`ShadowSettings::map_size`].
pub const MAX_SHADOW_MAP_SIZE: u32 = 8192;

impl ShadowSettings {
    /// Shadows off (the default): `enabled: false`, map 2048, 3×3 PCF,
    /// depth bias 0.5 mm, normal bias 1 mm, contact shadows on at full
    /// strength (once enabled).
    pub const OFF: ShadowSettings = ShadowSettings {
        enabled: false,
        map_size: 2048,
        filter: ShadowFilter::Pcf3x3,
        depth_bias: 0.0005,
        normal_bias: 0.001,
        contact_shadows: true,
        contact_strength: 1.0,
    };

    /// The settings with every field in range: `map_size` =
    /// [`effective_map_size`](Self::effective_map_size); `depth_bias`,
    /// `normal_bias` `>= 0` (`+inf` becomes `f32::MAX`);
    /// `contact_strength` in `0..=1`. A NaN field takes its
    /// [`OFF`](Self::OFF) value.
    pub fn clamped(self) -> ShadowSettings {
        let non_negative = |x: f32, off: f32| {
            if x.is_nan() {
                off
            } else {
                x.clamp(0.0, f32::MAX)
            }
        };
        ShadowSettings {
            enabled: self.enabled,
            map_size: self.effective_map_size(),
            filter: self.filter,
            depth_bias: non_negative(self.depth_bias, Self::OFF.depth_bias),
            normal_bias: non_negative(self.normal_bias, Self::OFF.normal_bias),
            contact_shadows: self.contact_shadows,
            contact_strength: if self.contact_strength.is_nan() {
                Self::OFF.contact_strength
            } else {
                self.contact_strength.clamp(0.0, 1.0)
            },
        }
    }

    /// `map_size` clamped to `256..=8192` and rounded down to a power of
    /// two.
    pub fn effective_map_size(&self) -> u32 {
        let s = self
            .map_size
            .clamp(MIN_SHADOW_MAP_SIZE, MAX_SHADOW_MAP_SIZE);
        1 << (31 - s.leading_zeros())
    }

    /// Whether the analytic contact term is active (`enabled &&
    /// contact_shadows`).
    pub fn contact_active(&self) -> bool {
        self.enabled && self.contact_shadows
    }
}

impl Default for ShadowSettings {
    fn default() -> Self {
        Self::OFF
    }
}

/// The room key light (REQ-VIS-004, REQ-VIEW-004): one directional light
/// shaded through the same BRDF as the point lights, shadowed by the map.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct KeyLight {
    /// World direction the light travels (from the light toward the
    /// scene); need not be unit. Zero or non-finite: the light is ignored.
    pub direction: [f32; 3],
    /// Linear RGB colour.
    pub color: [f32; 3],
    /// Irradiance on a surface facing the light: a white Lambert surface
    /// facing it reflects `irradiance / π` (the [`PointLight`](crate::pbr::PointLight)
    /// convention).
    pub irradiance: f32,
    /// World point the orthographic shadow map is centred on.
    pub center: [f32; 3],
    /// Half extent (metres) of the map's square footprint around `center`,
    /// perpendicular to the light; `> 0` (otherwise the light is unshadowed).
    pub radius: f32,
}

impl KeyLight {
    /// The unit direction toward the light (`-direction` normalised), or
    /// `None` when `direction` is zero or not finite (the light is
    /// ignored).
    pub fn to_light(&self) -> Option<[f32; 3]> {
        let d = self.direction;
        if !d.iter().all(|c| c.is_finite()) {
            return None;
        }
        let len =
            (d[0] as f64 * d[0] as f64 + d[1] as f64 * d[1] as f64 + d[2] as f64 * d[2] as f64)
                .sqrt();
        if !len.is_finite() || len == 0.0 {
            return None;
        }
        Some(d.map(|c| (-(c as f64) / len) as f32))
    }

    /// `color · irradiance` with negative and non-finite parts as 0.
    pub fn radiance(&self) -> [f32; 3] {
        let s = |x: f32| if x.is_finite() { x.max(0.0) } else { 0.0 };
        let i = s(self.irradiance);
        self.color.map(|c| {
            let v = s(c) * i;
            if v.is_finite() { v } else { 0.0 }
        })
    }
}

/// A ball for the contact shadows: world centre and radius in metres
/// (radius `<= 0` or non-finite values: the sphere is ignored).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowSphere {
    /// World centre (metres).
    pub center: [f32; 3],
    /// Radius (metres).
    pub radius: f32,
}

impl ShadowSphere {
    /// Whether the sphere takes part (finite centre, finite radius > 0).
    pub fn is_valid(&self) -> bool {
        self.center.iter().all(|c| c.is_finite()) && self.radius.is_finite() && self.radius > 0.0
    }
}

/// Most contact spheres per frame; further ones are ignored.
pub const MAX_SHADOW_SPHERES: usize = 16;

/// The contact terms fade out between `CONTACT_FADE_START · r` and
/// `CONTACT_CUTOFF · r` from the sphere (along the light ray for the key
/// term, centre distance for the ambient term).
pub const CONTACT_FADE_START: f32 = 2.0;
/// See [`CONTACT_FADE_START`]: no contact darkening at or beyond this
/// many radii.
pub const CONTACT_CUTOFF: f32 = 4.0;
/// Penumbra width of the key-light contact term per metre of the sphere
/// centre's distance from the receiver along the light ray.
pub const CONTACT_PENUMBRA_SLOPE: f32 = 0.5;
/// Smallest penumbra width, in radii.
pub const CONTACT_MIN_PENUMBRA: f32 = 0.1;

/// GLSL / WGSL `smoothstep`.
pub fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// The distance window of the contact terms: 1 up to
/// [`CONTACT_FADE_START`] radii, smoothly 0 at [`CONTACT_CUTOFF`] radii.
pub fn contact_window(x: f32, radius: f32) -> f32 {
    1.0 - smoothstep(CONTACT_FADE_START * radius, CONTACT_CUTOFF * radius, x)
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let l = dot(v, v).sqrt();
    [v[0] / l, v[1] / l, v[2] / l]
}

/// Key-light occlusion (0..1) of receiver `p` by `sphere`, before the
/// strength (CPU reference of `sphere_key_occlusion` in the forward
/// shader). `to_light` is the unit direction toward the light.
///
/// `t = dot(c - p, L)` is the sphere centre's distance along the ray from
/// `p` toward the light and `s` the centre's distance from that ray. No
/// occlusion when `t <= 0` (the sphere is not between `p` and the light)
/// or when the centre is not in front of the receiver's tangent plane
/// (`dot(n, c - p) <= 0`: the sphere never shadows itself, whose normals
/// point away from its centre, nor a surface above its centre); else `(1 - smoothstep(r, r + w, s)) ·
/// window(t)` with the penumbra width `w = max(0.5 t, 0.1 r)` growing with
/// the height of the sphere above `p`. The penumbra lies outside the
/// geometric silhouette (`s >= r`), so it never lightens the map's
/// shadow under `min`.
pub fn sphere_key_occlusion(
    p: [f32; 3],
    n: [f32; 3],
    to_light: [f32; 3],
    sphere: &ShadowSphere,
) -> f32 {
    let r = sphere.radius;
    let pc = sub(sphere.center, p);
    let d2 = dot(pc, pc);
    let t = dot(pc, to_light);
    let facing = dot(n, pc);
    if !(t > 0.0 && facing > 0.0) {
        return 0.0;
    }
    let s = (d2 - t * t).max(0.0).sqrt();
    let w = (CONTACT_PENUMBRA_SLOPE * t).max(CONTACT_MIN_PENUMBRA * r);
    (1.0 - smoothstep(r, r + w, s)) * contact_window(t, r)
}

/// Radius (metres) of the spherical bulb a point light stands for in the
/// ball shadows: a small insert or GI lamp, 4 to 6 mm.
pub const POINT_SHADOW_BULB_RADIUS: f32 = 0.005;
/// Most balls tested per point light and receiver (the first ones within
/// reach, in sphere order).
pub const POINT_SHADOW_SPHERES: usize = 4;
/// Distance (metres) from the ball centre where its point-light shadow
/// starts to fade.
pub const POINT_SHADOW_FADE_START: f32 = 0.09;
/// Distance (metres) from the ball centre beyond which it casts no
/// point-light shadow (keeps the per-light cost bounded).
pub const POINT_SHADOW_REACH: f32 = 0.15;

/// `a > b`, false when either is NaN (so a NaN input reads as "no
/// shadow" in the point-light helpers).
fn above(a: f32, b: f32) -> bool {
    a > b
}

/// Reach of `sphere`'s point-light shadow at receiver `p` (unit normal
/// `n`): `1 - smoothstep(POINT_SHADOW_FADE_START, POINT_SHADOW_REACH, |c -
/// p|)`, and 0 when the centre is not in front of the receiver's tangent
/// plane (CPU reference of `point_shadow_reach` in the forward shader).
pub fn point_shadow_reach(p: [f32; 3], n: [f32; 3], sphere: &ShadowSphere) -> f32 {
    let pc = sub(sphere.center, p);
    if !above(dot(n, pc), 0.0) {
        return 0.0;
    }
    1.0 - smoothstep(
        POINT_SHADOW_FADE_START,
        POINT_SHADOW_REACH,
        dot(pc, pc).sqrt(),
    )
}

/// Fraction (0..1) of a spherical bulb of radius
/// [`POINT_SHADOW_BULB_RADIUS`] centred on `light` that `sphere` hides from
/// receiver `p` (unit normal `n`), times [`point_shadow_reach`] (CPU
/// reference of `sphere_point_occlusion` in the forward shader).
///
/// Seen from `p` the bulb is a disc of angular radius `b = atan(R_bulb /
/// |light - p|)`, the ball one of angular radius `s = asin(r / |c - p|)`,
/// their centres `a` apart. Fully apart (`a >= s + b`): 0. Concentric: the
/// covered fraction `min(1, s² / b²)`, so 1 (the umbra) behind a ball that
/// looks larger than the bulb. In between the overlap falls as `1 -
/// smoothstep(|s - b|, s + b, a)`: the penumbra. No shadow when the ball
/// centre is not between the receiver and the light along the ray
/// (`0 < t < |light - p|`) or `p` is inside the ball.
pub fn sphere_point_occlusion(
    p: [f32; 3],
    n: [f32; 3],
    light: [f32; 3],
    sphere: &ShadowSphere,
) -> f32 {
    let r = sphere.radius;
    let pc = sub(sphere.center, p);
    let pl = sub(light, p);
    let dl = dot(pl, pl).sqrt();
    let dc2 = dot(pc, pc);
    if !above(dl, 1e-6) || !above(dc2, r * r) {
        return 0.0;
    }
    let t = dot(pc, pl) / dl;
    if !above(t, 0.0) || !above(dl, t) {
        return 0.0;
    }
    let dc = dc2.sqrt();
    let apart = (dc2 - t * t).max(0.0).sqrt().atan2(t);
    let ball = (r / dc).min(1.0).asin();
    let bulb = (POINT_SHADOW_BULB_RADIUS / dl).atan();
    let cover = ((ball * ball) / (bulb * bulb)).min(1.0);
    let overlap = 1.0 - smoothstep((ball - bulb).abs(), ball + bulb, apart);
    cover * overlap * point_shadow_reach(p, n, sphere)
}

/// The balls the shader tests for point-light shadows at receiver `p`
/// (unit normal `n`): the first [`POINT_SHADOW_SPHERES`] of the first
/// [`MAX_SHADOW_SPHERES`] valid `spheres` with a non-zero
/// [`point_shadow_reach`], in order.
pub fn point_shadow_spheres(
    p: [f32; 3],
    n: [f32; 3],
    spheres: &[ShadowSphere],
) -> ([ShadowSphere; POINT_SHADOW_SPHERES], usize) {
    let mut near = [ShadowSphere {
        center: [0.0; 3],
        radius: 0.0,
    }; POINT_SHADOW_SPHERES];
    let mut count = 0;
    for s in spheres
        .iter()
        .filter(|s| s.is_valid())
        .take(MAX_SHADOW_SPHERES)
    {
        if count < POINT_SHADOW_SPHERES && point_shadow_reach(p, n, s) > 0.0 {
            near[count] = *s;
            count += 1;
        }
    }
    (near, count)
}

/// The visibility (0..1) of the point light at `light` from receiver `p`
/// (unit normal `n`), as the forward shader computes it for the light's
/// direct term: `min(mix(1, isotropic, strength), 1 - strength ·
/// max_i sphere_point_occlusion)` over [`point_shadow_spheres`]. The
/// isotropic factor is the projected-solid-angle loss of the bounce from
/// the field around the ball (the shader's `visible²` in the cabinet,
/// `visible` elsewhere, `visible = 1 - clamp(Σ ambient occlusion, 0, 1)`);
/// taking the darker of the two never darkens a light twice.
pub fn point_light_visibility(
    p: [f32; 3],
    n: [f32; 3],
    light: [f32; 3],
    spheres: &[ShadowSphere],
    strength: f32,
    isotropic: f32,
) -> f32 {
    let strength = if strength.is_nan() {
        1.0
    } else {
        strength.clamp(0.0, 1.0)
    };
    let (near, count) = point_shadow_spheres(p, n, spheres);
    let occ = near[..count]
        .iter()
        .map(|s| sphere_point_occlusion(p, n, light, s))
        .fold(0.0f32, f32::max);
    let iso = 1.0 + strength * (isotropic - 1.0);
    iso.min(1.0 - strength * occ)
}

/// Ambient occlusion (0..1) of receiver `p` with unit normal `n` by
/// `sphere`, before the strength (CPU reference of
/// `sphere_ambient_occlusion` in the forward shader): `(r² / d²) ·
/// max(dot(n, (c - p) / d), 0) · window(d)`, clamped to `0..=1` (the
/// sphere's own surface faces away from its centre, so it gets 0).
pub fn sphere_ambient_occlusion(p: [f32; 3], n: [f32; 3], sphere: &ShadowSphere) -> f32 {
    let r = sphere.radius;
    let pc = sub(sphere.center, p);
    let d2 = dot(pc, pc);
    if d2.is_nan() || d2 <= 1e-12 {
        return 0.0;
    }
    let d = d2.sqrt();
    let cos = (dot(n, pc) / d).max(0.0);
    ((r * r / d2) * cos * contact_window(d, r)).clamp(0.0, 1.0)
}

/// The combined analytic contact visibilities of receiver `p` (normal
/// `n`) for `spheres` (first [`MAX_SHADOW_SPHERES`] valid ones), as the
/// shader computes them: `(key, ambient)` where `key = 1 - strength ·
/// max_i(sphere_key_occlusion)` (1 without a key light) and `ambient = 1 -
/// strength · clamp(sum_i(sphere_ambient_occlusion), 0, 1)`.
pub fn contact_visibility(
    p: [f32; 3],
    n: [f32; 3],
    to_light: Option<[f32; 3]>,
    spheres: &[ShadowSphere],
    strength: f32,
) -> (f32, f32) {
    let strength = if strength.is_nan() {
        1.0
    } else {
        strength.clamp(0.0, 1.0)
    };
    let mut key = 0.0f32;
    let mut amb = 0.0f32;
    for s in spheres
        .iter()
        .filter(|s| s.is_valid())
        .take(MAX_SHADOW_SPHERES)
    {
        if let Some(l) = to_light {
            key = key.max(sphere_key_occlusion(p, n, l, s));
        }
        amb += sphere_ambient_occlusion(p, n, s);
    }
    (1.0 - strength * key, 1.0 - strength * amb.clamp(0.0, 1.0))
}

/// The orthographic light frame of the shadow map (see the module docs).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LightFrame {
    /// Light-space x axis (world, unit).
    pub right: [f32; 3],
    /// Light-space y axis (world, unit).
    pub up: [f32; 3],
    /// The unit travel direction of the light (light-space depth axis).
    pub forward: [f32; 3],
    /// The footprint centre (world).
    pub center: [f32; 3],
    /// Half extent of the footprint (metres).
    pub radius: f32,
    /// Depth (metres along `forward`, relative to `center`) of clip depth 0.
    pub near: f32,
    /// Depth of clip depth 1.
    pub far: f32,
    /// World → clip (column-major).
    pub view_proj: Mat4,
    /// Edge of one map texel in metres (`2 radius / map_size`).
    pub texel_world: f32,
}

impl LightFrame {
    /// `view_proj · [p, 1]` (x, y in `-1..1` and depth in `0..1` inside the
    /// footprint and the fitted depth range).
    pub fn project(&self, p: [f32; 3]) -> [f32; 3] {
        let m = &self.view_proj;
        let mut out = [0.0f32; 3];
        for (r, o) in out.iter_mut().enumerate() {
            *o = m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r];
        }
        out
    }

    /// Metres of light depth per unit of clip depth (`far - near`).
    pub fn depth_range(&self) -> f32 {
        self.far - self.near
    }
}

/// Fits the orthographic shadow frame of `light` (REQ-VIS-004): looking
/// along the light's travel direction, centred on `light.center`, covering
/// a square of side `2 · radius`, with the depth range fitted to the
/// world-space box `bounds` (`(min, max)`; the opaque draws' bounding
/// extent) and the footprint's own `±radius` slab, padded by 1 % (at least
/// 1 mm) on each side. The light-space up axis is world z projected
/// perpendicular to the light, or world y when the light is within ~8° of
/// vertical. `None` when the light is ignored (zero or non-finite
/// direction) or unshadowable (non-finite centre, radius not finite and
/// `> 0`, or non-finite bounds).
pub fn fit_light_frame(
    light: &KeyLight,
    bounds: Option<([f32; 3], [f32; 3])>,
    map_size: u32,
) -> Option<LightFrame> {
    let to_light = light.to_light()?;
    let forward = to_light.map(|c| -c);
    let center = light.center;
    let radius = light.radius;
    if !center.iter().all(|c| c.is_finite()) || !radius.is_finite() || radius <= 0.0 {
        return None;
    }
    let world_up = if forward[2].abs() > 0.99 {
        [0.0, 1.0, 0.0]
    } else {
        [0.0, 0.0, 1.0]
    };
    let right = normalize(cross(forward, world_up));
    let up = cross(right, forward);
    let mut t_min = -radius;
    let mut t_max = radius;
    if let Some((lo, hi)) = bounds {
        if !lo.iter().chain(hi.iter()).all(|c| c.is_finite()) {
            return None;
        }
        for k in 0..8 {
            let corner = [
                if k & 1 == 0 { lo[0] } else { hi[0] },
                if k & 2 == 0 { lo[1] } else { hi[1] },
                if k & 4 == 0 { lo[2] } else { hi[2] },
            ];
            let t = dot(sub(corner, center), forward);
            t_min = t_min.min(t);
            t_max = t_max.max(t);
        }
    }
    let pad = (0.01 * (t_max - t_min)).max(1e-3);
    let near = t_min - pad;
    let far = t_max + pad;
    let inv_r = 1.0 / radius;
    let inv_range = 1.0 / (far - near);
    // Rows: right / r, up / r, forward / range; translations from center.
    let row = |axis: [f32; 3], scale: f32, offset: f32| {
        [
            axis[0] * scale,
            axis[1] * scale,
            axis[2] * scale,
            (-dot(center, axis) - offset) * scale,
        ]
    };
    let r0 = row(right, inv_r, 0.0);
    let r1 = row(up, inv_r, 0.0);
    let r2 = row(forward, inv_range, near);
    let view_proj = [
        [r0[0], r1[0], r2[0], 0.0],
        [r0[1], r1[1], r2[1], 0.0],
        [r0[2], r1[2], r2[2], 0.0],
        [r0[3], r1[3], r2[3], 1.0],
    ];
    if !view_proj.iter().flatten().all(|c| c.is_finite()) {
        return None;
    }
    let size = ShadowSettings {
        map_size,
        ..ShadowSettings::OFF
    }
    .effective_map_size();
    Some(LightFrame {
        right,
        up,
        forward,
        center,
        radius,
        near,
        far,
        view_proj,
        texel_world: 2.0 * radius / size as f32,
    })
}

/// Largest receiver-plane depth slope (metres of light depth per metre
/// across the light) the bias compensates; steeper receivers (within
/// ~14° of grazing) are clamped.
pub const MAX_RECEIVER_SLOPE: f32 = 4.0;

/// The receiver-plane depth gradient of a surface with unit geometric
/// normal `n` in `frame`: `(dt/dx, dt/dy)` in metres of light depth per
/// metre along `right` / `up`, each clamped to `±MAX_RECEIVER_SLOPE`. A
/// PCF tap at light-space offset `(dx, dy)` metres compares against the
/// receiver depth `t + dt/dx · dx + dt/dy · dy`, so a flat receiver never
/// shadows itself (no acne) and the depth biases never move an edge.
pub fn receiver_plane_gradient(n: [f32; 3], frame: &LightFrame) -> [f32; 2] {
    let ns = dot(n, frame.right);
    let nu = dot(n, frame.up);
    let nd = dot(n, frame.forward);
    let nd = if nd.abs() < 1e-6 {
        if nd < 0.0 { -1e-6 } else { 1e-6 }
    } else {
        nd
    };
    [
        (-ns / nd).clamp(-MAX_RECEIVER_SLOPE, MAX_RECEIVER_SLOPE),
        (-nu / nd).clamp(-MAX_RECEIVER_SLOPE, MAX_RECEIVER_SLOPE),
    ]
}

/// The biased clip depth a receiver at `p` (unit geometric normal `n`)
/// compares at its own texel: the clip depth of `p + n · normal_bias`
/// (only its component along the light) minus `depth_bias`, minus the
/// bilinear-footprint margin of one texel of receiver slope
/// (`(|dt/dx| + |dt/dy|) · texel_world`), all in clip-depth units.
pub fn biased_receiver_depth(
    p: [f32; 3],
    n: [f32; 3],
    frame: &LightFrame,
    depth_bias: f32,
    normal_bias: f32,
) -> f32 {
    let g = receiver_plane_gradient(n, frame);
    let t = dot(sub(p, frame.center), frame.forward) - frame.near;
    let along = normal_bias * dot(n, frame.forward);
    let margin = (g[0].abs() + g[1].abs()) * frame.texel_world;
    (t + along - depth_bias - margin) / frame.depth_range()
}

#[cfg(test)]
mod tests;
