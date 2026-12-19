//! Playfield shadow detail: a second, tight key-light map over a focus box
//! (the playfield), contact-hardening filtering on it, tinted partial
//! shadows of transmissive casters (ramps, plastics), and the ball shadows
//! of the lamps' diffuse pools. GPU-free; `forward.wgsl` mirrors these
//! terms.
//!
//! # Contact hardening
//! The key light has an angular radius θ ([`ShadowDetail::light_size`] =
//! `tan θ`). A receiver a distance Δ behind a blocker edge (along the
//! light) sees that edge cross the light's disc over `2 Δ tan θ`, so the
//! penumbra's half width is `Δ tan θ` ([`penumbra_half_width`]): sharp
//! where the ball touches the playfield, softer further from the caster.
//! The shader estimates Δ as the depth difference of the blocker nearest
//! the receiver among those found around it in the focus map (a blocker
//! search over `light_size · MAX_BLOCKER_DISTANCE`): the edge that sets
//! the penumbra, such as a ball's silhouette, rather than the mean, which
//! the ball's top would pull towards the light. The map is then
//! box-filtered over that half width (at least one texel, at most
//! [`MAX_PENUMBRA_TEXELS`]).
//!
//! # Transmissive casters
//! A transparent draw transmits [`sheet_transmittance`] of the key light
//! through each of its faces: two faces for a closed ramp or plastic. The
//! renderer multiplies the faces in front of the opaque focus map into a
//! transmittance map and keeps the depth of the transmissive face farthest
//! from the light; a receiver behind that face takes the product, one in
//! front of it (a ball on the ramp, the ramp's own top) is untinted.

use super::{LightFrame, ShadowSphere, above, dot, smoothstep, sub};
use crate::pbr::MaterialParams;

/// The default [`ShadowDetail::light_size`]: `tan θ` of a 0.5 m ceiling
/// fixture 2.5 m above the cabinet (θ ≈ 5.7°).
pub const KEY_LIGHT_SIZE: f32 = 0.1;
/// Largest [`ShadowDetail::light_size`] (θ ≈ 26.6°).
pub const MAX_LIGHT_SIZE: f32 = 0.5;
/// Deepest blocker (metres along the light in front of the receiver) the
/// contact-hardening search looks for: a ramp 15 cm above the playfield.
pub const MAX_BLOCKER_DISTANCE: f32 = 0.15;
/// Widest contact-hardening filter half width, in focus-map texels.
pub const MAX_PENUMBRA_TEXELS: f32 = 24.0;
/// A receiver is tinted by the transmissive casters only when it lies
/// more than this (metres along the light) behind the farthest
/// transmissive face: 3 mm, a little more than the 16-bit float depth step
/// of the transmittance map over a cabinet-sized depth range. Transmissive
/// receivers (the sheets themselves) are never tinted.
pub const TRANSMIT_BIAS: f32 = 0.003;
/// Radius (metres) of the glowing area that lights a lamp's diffuse pool:
/// an insert's lens or a bulb behind its reflector, about 12 mm. The ball
/// shadows of the pool use this source size.
pub const POOL_SOURCE_RADIUS: f32 = 0.012;

/// Playfield shadow detail (quality presets set these plain fields; all
/// off in [`OFF`](Self::OFF)). Everything here needs
/// [`ShadowSettings::enabled`](super::ShadowSettings::enabled) and a key
/// light; the focus box comes from `PbrRenderer::set_shadow_focus`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShadowDetail {
    /// A second key-light map of the same size, fitted to the focus box.
    /// Receivers inside it use it instead of the room-wide map.
    pub focus: bool,
    /// Contact-hardening (blocker search + variable-width) filtering of the
    /// focus map; off, the focus map uses the room map's box filter.
    pub soft: bool,
    /// `tan` of the key light's angular radius (`0..=MAX_LIGHT_SIZE`).
    pub light_size: f32,
    /// Transparent draws cast tinted partial shadows into the focus map.
    pub transmissive: bool,
}

impl ShadowDetail {
    /// Everything off; `light_size` [`KEY_LIGHT_SIZE`].
    pub const OFF: ShadowDetail = ShadowDetail {
        focus: false,
        soft: false,
        light_size: KEY_LIGHT_SIZE,
        transmissive: false,
    };

    /// `light_size` in `0..=MAX_LIGHT_SIZE` (NaN: [`KEY_LIGHT_SIZE`]);
    /// `soft` and `transmissive` only with `focus`.
    pub fn clamped(self) -> ShadowDetail {
        ShadowDetail {
            focus: self.focus,
            soft: self.focus && self.soft,
            light_size: if self.light_size.is_nan() {
                KEY_LIGHT_SIZE
            } else {
                self.light_size.clamp(0.0, MAX_LIGHT_SIZE)
            },
            transmissive: self.focus && self.transmissive,
        }
    }
}

impl Default for ShadowDetail {
    fn default() -> Self {
        Self::OFF
    }
}

/// The focus map's frame: the room map `wide` (same axes and depth range,
/// so the two compare the same depths) re-centred and shrunk to the
/// square that holds `focus` (world `(min, max)`) seen along the light,
/// padded by 1 %. `None` when `focus` is not finite or inverted, or the
/// result is degenerate.
pub fn fit_focus_frame(
    wide: &LightFrame,
    focus: ([f32; 3], [f32; 3]),
    map_size: u32,
) -> Option<LightFrame> {
    let (lo, hi) = focus;
    if !lo.iter().chain(hi.iter()).all(|c| c.is_finite()) || (0..3).any(|a| lo[a] > hi[a]) {
        return None;
    }
    let mut x = [f32::INFINITY, f32::NEG_INFINITY];
    let mut y = [f32::INFINITY, f32::NEG_INFINITY];
    for k in 0..8 {
        let corner = [
            if k & 1 == 0 { lo[0] } else { hi[0] },
            if k & 2 == 0 { lo[1] } else { hi[1] },
            if k & 4 == 0 { lo[2] } else { hi[2] },
        ];
        let d = sub(corner, wide.center);
        let (cx, cy) = (dot(d, wide.right), dot(d, wide.up));
        x = [x[0].min(cx), x[1].max(cx)];
        y = [y[0].min(cy), y[1].max(cy)];
    }
    let (mx, my) = (0.5 * (x[0] + x[1]), 0.5 * (y[0] + y[1]));
    let radius = 1.01 * (0.5 * (x[1] - x[0])).max(0.5 * (y[1] - y[0])).max(1e-3);
    let center: [f32; 3] =
        core::array::from_fn(|a| wide.center[a] + mx * wide.right[a] + my * wide.up[a]);
    let inv_r = 1.0 / radius;
    // Rows right / r and up / r about the new centre; the depth row is the
    // room map's (moving the centre along right / up leaves depth alone).
    let row = |axis: [f32; 3]| {
        [
            axis[0] * inv_r,
            axis[1] * inv_r,
            axis[2] * inv_r,
            -dot(center, axis) * inv_r,
        ]
    };
    let (r0, r1) = (row(wide.right), row(wide.up));
    let w = &wide.view_proj;
    let view_proj = [
        [r0[0], r1[0], w[0][2], 0.0],
        [r0[1], r1[1], w[1][2], 0.0],
        [r0[2], r1[2], w[2][2], 0.0],
        [r0[3], r1[3], w[3][2], 1.0],
    ];
    if !view_proj.iter().flatten().all(|c| c.is_finite()) {
        return None;
    }
    let size = super::ShadowSettings {
        map_size,
        ..super::ShadowSettings::OFF
    }
    .effective_map_size();
    Some(LightFrame {
        center,
        radius,
        view_proj,
        texel_world: 2.0 * radius / size as f32,
        ..*wide
    })
}

/// Penumbra half width (metres) of a blocker edge `blocker_depth` along
/// the light in front of a receiver at `receiver_depth` (light-space
/// depths in metres), for a key light of `light_size = tan θ`:
/// `light_size · max(receiver_depth − blocker_depth, 0)`.
pub fn penumbra_half_width(light_size: f32, receiver_depth: f32, blocker_depth: f32) -> f32 {
    let d = receiver_depth - blocker_depth;
    if d > 0.0 {
        light_size.max(0.0) * d
    } else {
        0.0
    }
}

/// The contact-hardening filter half width in focus-map texels for a
/// penumbra half width `half_width_m` and texel edge `texel_m`: at least 1,
/// at most [`MAX_PENUMBRA_TEXELS`] (NaN or non-positive texel: 1).
pub fn penumbra_texels(half_width_m: f32, texel_m: f32) -> f32 {
    let t = half_width_m / texel_m;
    if t.is_nan() || !above(texel_m, 0.0) {
        1.0
    } else {
        t.clamp(1.0, MAX_PENUMBRA_TEXELS)
    }
}

/// Fraction (linear RGB, `0..=1`) of the key light one face of a
/// transparent `material` lets through: `transmission · (1 − F0) · base`,
/// `F0 = min(0.04 · specular, 1)` the face's normal-incidence Fresnel
/// reflectance and `base` the base colour (each factor clamped to `0..=1`,
/// NaN as 0, so untrusted values never brighten a shadow). A closed sheet
/// has two faces: its shadow is the square.
pub fn sheet_transmittance(material: &MaterialParams) -> [f32; 3] {
    let unit = |x: f32| if x.is_nan() { 0.0 } else { x.clamp(0.0, 1.0) };
    let f0 = unit(0.04 * material.specular);
    let t = unit(material.transmission) * (1.0 - f0);
    core::array::from_fn(|c| t * unit(material.base_color[c]))
}

/// [`sphere_point_occlusion`](super::sphere_point_occlusion) for a glowing
/// source of radius `source_radius` (metres) centred on `light`: the
/// fraction of the source `sphere` hides from receiver `p` (unit normal
/// `n`), times [`point_shadow_reach`](super::point_shadow_reach). A
/// non-finite or non-positive `source_radius` casts no shadow.
pub fn sphere_area_occlusion(
    p: [f32; 3],
    n: [f32; 3],
    light: [f32; 3],
    sphere: &ShadowSphere,
    source_radius: f32,
) -> f32 {
    if !above(source_radius, 0.0) || !source_radius.is_finite() {
        return 0.0;
    }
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
    let bulb = (source_radius / dl).atan();
    let cover = ((ball * ball) / (bulb * bulb)).min(1.0);
    let overlap = 1.0 - smoothstep((ball - bulb).abs(), ball + bulb, apart);
    cover * overlap * super::point_shadow_reach(p, n, sphere)
}

#[cfg(test)]
mod tests;
