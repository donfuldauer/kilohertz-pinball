//! Render quality presets (KP-235) shared by the native and browser players.
//!
//! A [`RenderQuality`] is one of five named presets, in increasing order
//! [`Minimum`](RenderQuality::Minimum), [`Low`](RenderQuality::Low),
//! [`Medium`](RenderQuality::Medium) (the default),
//! [`High`](RenderQuality::High) and [`Ultra`](RenderQuality::Ultra), or
//! [`Custom`](RenderQuality::Custom) settings. Every form is a complete
//! [`QualitySettings`]: render scale and upscaler, anti-aliasing, shadows,
//! bloom, motion blur, reflections, texture caps, anisotropic filtering and
//! the ball-trail length cap. A higher preset never lowers any setting of a
//! lower one. [`RenderQuality::matching`] turns edited settings back into the
//! preset they equal, or `Custom`.
//!
//! The MSAA count of a preset may be one the adapter lacks;
//! [`QualitySettings::resolved`] applies the fallback of
//! [`AaCapabilities::resolve`] with its reason ([`ResolvedQuality`]).
//!
//! # Saved form (`config.toml`)
//!
//! A preset is saved as its lowercase name ([`RenderQuality::config_name`]):
//! `render_quality = "minimum"` .. `"ultra"`; the values `"low"`, `"medium"`
//! and `"high"` written before the presets were extended load as the presets
//! of the same names. `Custom` is a table of integers, booleans and names
//! (no floating-point value), inline or as a `[render_quality]` section:
//!
//! ```toml
//! render_quality = { preset = "custom", render_scale_percent = 70, upscaler = "edge_adaptive",
//!   sharpness_percent = 25, aa = "post_aa", shadows = "pcf3x3", shadow_map_size = 1024,
//!   contact_shadows = true, bloom = true, bloom_levels = 4, motion_blur = true,
//!   motion_blur_samples = 8, probe_captures = true, ray_query = false, texture_cap = 2048,
//!   display_cap = 512, anisotropy = 1, trail_max_length_ms = 1000 }
//! ```
//!
//! A missing key takes the [`Medium`](RenderQuality::Medium) value, an out of
//! range number is clamped by [`QualitySettings::sanitized`], and a bare
//! `"custom"` loads the Medium settings as `Custom`. An unknown preset name,
//! an unknown name inside the table or a value of the wrong type is an error,
//! so the configuration loader drops that one key with a warning.

use super::{
    AaCapabilities, AaMode, AaResolution, PostConfig, UpscaleConfig, render_scale_percent,
};
use crate::pbr::{ShadowFilter, ShadowSettings, snap_anisotropy};

/// A complete scene budget: one of five named presets in increasing order,
/// or custom settings. Saved as described in the [module docs](self).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum RenderQuality {
    /// The integrated-GPU floor: the scene shades at 70 % of the output
    /// resolution through the edge-adaptive upscaler, with hard 1024-texel
    /// shadows and no bloom, motion blur or ball probes.
    Minimum,
    /// Between Minimum and Medium: 85 % scale, bloom, larger texture caps.
    Low,
    /// Native resolution with bloom, light blur and reflections.
    #[default]
    Medium,
    /// Native resolution with 4× MSAA and soft shadows.
    High,
    /// Supersampled (125 %) with 8× MSAA (where the adapter has it),
    /// 4096-texel soft shadows, 16× anisotropic filtering and the largest
    /// texture caps.
    Ultra,
    /// Individually chosen settings (sanitised when read, see
    /// [`settings`](Self::settings)).
    Custom(QualitySettings),
}

/// Settings of one [`RenderQuality`]: every quality-related setting of the
/// renderer.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QualitySettings {
    /// Post chain and PBR anti-aliasing (MSAA sample count or post AA).
    pub post: PostConfig,
    /// Directional and analytic contact shadows.
    pub shadows: ShadowSettings,
    /// Capture per-ball reflections rather than the room environment.
    pub probe_captures: bool,
    /// Longest side of material images on the GPU, in pixels.
    pub texture_cap: u32,
    /// Longest side of the display textures on the cabinet, in pixels.
    pub display_cap: u32,
    /// Fraction of output width and height at which to shade the scene.
    pub render_scale: f32,
    /// How the scene is resampled to the output size, and its sharpening.
    pub upscale: UpscaleConfig,
    /// Anisotropic filtering level of the material textures (1, 2, 4, 8 or
    /// 16; 1 = off).
    pub anisotropy: u32,
    /// Ball reflections by ray query (implies
    /// [`probe_captures`](Self::probe_captures)). Carried as data: no
    /// renderer consumes it yet, and every preset has it off.
    pub ray_query: bool,
    /// Cap on the player's ball-trail length (ms, `50..=1000`): trails draw
    /// at most this long. Trails themselves stay a player setting.
    pub trail_max_length_ms: u32,
}

/// [`QualitySettings`] after [`AaCapabilities::resolve`]: the settings to
/// apply on one adapter, and how the requested anti-aliasing was resolved.
#[derive(Clone, Debug, PartialEq)]
pub struct ResolvedQuality {
    /// The sanitised settings with `post.aa` replaced by the applied mode
    /// (`settings.post.aa == aa.mode`).
    pub settings: QualitySettings,
    /// The requested and the applied anti-aliasing mode, with the reason
    /// when they differ.
    pub aa: AaResolution,
}

/// Smallest texture or display cap [`QualitySettings::sanitized`] keeps.
const MIN_CAP: u32 = 64;
/// Largest texture or display cap [`QualitySettings::sanitized`] keeps.
const MAX_CAP: u32 = 16384;
/// Shortest trail-length cap (ms).
const MIN_TRAIL_CAP_MS: u32 = 50;
/// Longest trail-length cap (ms).
const MAX_TRAIL_CAP_MS: u32 = 1000;

/// The values that differ between the named presets.
struct Preset {
    render_scale: f32,
    aa: AaMode,
    bloom: bool,
    bloom_levels: u32,
    motion_blur: bool,
    blur_samples: u32,
    map_size: u32,
    filter: ShadowFilter,
    probes: bool,
    texture_cap: u32,
    display_cap: u32,
    anisotropy: u32,
    trail_cap_ms: u32,
}

/// Medium: today's values (and the base of `Custom` and of missing saved
/// keys).
const MEDIUM: Preset = Preset {
    render_scale: 1.0,
    aa: AaMode::Off,
    bloom: true,
    bloom_levels: 4,
    motion_blur: true,
    blur_samples: 8,
    map_size: 1024,
    filter: ShadowFilter::Pcf3x3,
    probes: true,
    texture_cap: 2048,
    display_cap: 512,
    anisotropy: 1,
    trail_cap_ms: MAX_TRAIL_CAP_MS,
};

impl RenderQuality {
    /// The named presets in increasing order (`Custom` excluded): Minimum,
    /// Low, Medium, High, Ultra.
    pub const ALL: [Self; 5] = [
        Self::Minimum,
        Self::Low,
        Self::Medium,
        Self::High,
        Self::Ultra,
    ];

    /// Number of [`slot`](Self::slot)s: one per named preset and one for
    /// `Custom` (for per-preset tables).
    pub const SLOTS: usize = 6;

    /// The preset's values (`Custom`: Medium's).
    fn preset(self) -> Preset {
        match self {
            Self::Minimum => Preset {
                render_scale: 0.7,
                aa: AaMode::Off,
                bloom: false,
                bloom_levels: 3,
                motion_blur: false,
                blur_samples: 4,
                // 512 texels give visibly blocky hard shadow edges at
                // 1080p; 1024 halves the blocks for a cheap depth pass.
                map_size: 1024,
                filter: ShadowFilter::Hard,
                probes: false,
                texture_cap: 1024,
                display_cap: 256,
                anisotropy: 1,
                trail_cap_ms: 250,
            },
            Self::Low => Preset {
                render_scale: 0.85,
                aa: AaMode::Off,
                bloom: true,
                bloom_levels: 3,
                motion_blur: false,
                blur_samples: 4,
                map_size: 1024,
                filter: ShadowFilter::Hard,
                probes: false,
                texture_cap: 2048,
                display_cap: 512,
                anisotropy: 1,
                trail_cap_ms: 500,
            },
            Self::Medium | Self::Custom(_) => MEDIUM,
            Self::High => Preset {
                aa: AaMode::Msaa4,
                bloom_levels: 6,
                blur_samples: 16,
                map_size: 2048,
                filter: ShadowFilter::Pcf5x5,
                texture_cap: 4096,
                display_cap: 1024,
                ..MEDIUM
            },
            Self::Ultra => Preset {
                render_scale: 1.25,
                aa: AaMode::Msaa8,
                bloom_levels: 6,
                blur_samples: 16,
                map_size: 4096,
                filter: ShadowFilter::Pcf5x5,
                texture_cap: 8192,
                display_cap: 2048,
                anisotropy: 16,
                ..MEDIUM
            },
        }
    }

    /// The complete settings: a named preset's fixed values, or the
    /// `Custom` settings [`sanitized`](QualitySettings::sanitized). Geometry,
    /// camera and exposure do not depend on the quality.
    pub fn settings(self) -> QualitySettings {
        if let Self::Custom(s) = self {
            return s.sanitized();
        }
        let p = self.preset();
        let mut post = PostConfig {
            aa: p.aa,
            ..PostConfig::default()
        };
        post.bloom.enabled = p.bloom;
        post.bloom.max_levels = p.bloom_levels;
        post.motion_blur.enabled = p.motion_blur;
        post.motion_blur.samples = p.blur_samples;
        // Keep the moving ball distinct from its contact shadow. At
        // 3 m/s a 2 ms exposure spans 6 mm, less than a quarter diameter.
        // Presets without motion blur carry the same shutter, so every
        // field outside the saved Custom table is equal in all presets and
        // a Custom setting made from any preset round trips exactly.
        post.motion_blur.shutter_s = 1.0 / 500.0;
        QualitySettings {
            post,
            shadows: ShadowSettings {
                enabled: true,
                map_size: p.map_size,
                filter: p.filter,
                ..ShadowSettings::OFF
            },
            probe_captures: p.probes,
            texture_cap: p.texture_cap,
            display_cap: p.display_cap,
            render_scale: p.render_scale,
            upscale: UpscaleConfig::default(),
            anisotropy: p.anisotropy,
            ray_query: false,
            trail_max_length_ms: p.trail_cap_ms,
        }
    }

    /// Human-readable name: "Minimum", "Low", "Medium", "High", "Ultra" or
    /// "Custom".
    pub fn label(self) -> &'static str {
        match self {
            Self::Minimum => "Minimum",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Ultra => "Ultra",
            Self::Custom(_) => "Custom",
        }
    }

    /// The name saved in `config.toml`: "minimum", "low", "medium", "high",
    /// "ultra" or "custom".
    pub fn config_name(self) -> &'static str {
        match self {
            Self::Minimum => "minimum",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Ultra => "ultra",
            Self::Custom(_) => "custom",
        }
    }

    /// Index for per-preset tables: Minimum 0, Low 1, Medium 2, High 3,
    /// Ultra 4, Custom 5 (always `< SLOTS`).
    pub fn slot(self) -> usize {
        match self {
            Self::Minimum => 0,
            Self::Low => 1,
            Self::Medium => 2,
            Self::High => 3,
            Self::Ultra => 4,
            Self::Custom(_) => 5,
        }
    }

    /// The named preset whose [`settings`](Self::settings) equal `settings`
    /// exactly, else `Custom(settings)`: changing any one setting of a
    /// preset switches to `Custom`, and changing it back returns to the
    /// preset.
    pub fn matching(settings: QualitySettings) -> RenderQuality {
        Self::ALL
            .into_iter()
            .find(|p| p.settings() == settings)
            .unwrap_or(Self::Custom(settings))
    }

    /// [`settings`](Self::settings) resolved for an adapter with `caps`
    /// (see [`QualitySettings::resolved`]).
    pub fn resolved(self, caps: &AaCapabilities) -> ResolvedQuality {
        self.settings().resolved(caps)
    }
}

/// `x` when finite, else `fallback`.
fn finite_or(x: f32, fallback: f32) -> f32 {
    if x.is_finite() { x } else { fallback }
}

impl QualitySettings {
    /// The settings with every field valid (idempotent):
    /// * `render_scale` snapped to 50–200 % in 5 % steps
    ///   ([`render_scale_percent`] / 100; NaN or infinite → 1.0);
    /// * `anisotropy` snapped to 1, 2, 4, 8 or 16 ([`snap_anisotropy`]);
    /// * `shadows` [`clamped`](ShadowSettings::clamped);
    /// * `post.motion_blur.samples` in `1..=64`, `post.bloom.max_levels` in
    ///   `1..=8`; `upscale` [`clamped`](UpscaleConfig::clamped);
    /// * `texture_cap` and `display_cap` in `64..=16384`,
    ///   `trail_max_length_ms` in `50..=1000`;
    /// * every other non-finite float takes the
    ///   [`Medium`](RenderQuality::Medium) preset's value;
    /// * `ray_query` is off when `probe_captures` is off.
    pub fn sanitized(self) -> QualitySettings {
        let m = RenderQuality::Medium.settings();
        let mut s = self;
        let (p, mp) = (&mut s.post, &m.post);
        p.exposure = finite_or(p.exposure, mp.exposure);
        let (b, mb) = (&mut p.bloom, &mp.bloom);
        b.threshold = finite_or(b.threshold, mb.threshold);
        b.knee = finite_or(b.knee, mb.knee);
        b.intensity = finite_or(b.intensity, mb.intensity);
        b.radius = finite_or(b.radius, mb.radius);
        b.firefly_clamp = finite_or(b.firefly_clamp, mb.firefly_clamp);
        b.max_levels = b.max_levels.clamp(1, 8);
        let (v, mv) = (&mut p.motion_blur, &mp.motion_blur);
        v.shutter_s = finite_or(v.shutter_s, mv.shutter_s);
        v.max_length_px = finite_or(v.max_length_px, mv.max_length_px);
        v.samples = v.samples.clamp(1, 64);
        let (sh, ms) = (&mut s.shadows, &m.shadows);
        sh.depth_bias = finite_or(sh.depth_bias, ms.depth_bias);
        sh.normal_bias = finite_or(sh.normal_bias, ms.normal_bias);
        sh.contact_strength = finite_or(sh.contact_strength, ms.contact_strength);
        s.shadows = s.shadows.clamped();
        s.upscale.sharpness = finite_or(s.upscale.sharpness, m.upscale.sharpness);
        s.upscale = s.upscale.clamped();
        s.render_scale = render_scale_percent(s.render_scale) as f32 / 100.0;
        s.anisotropy = u32::from(snap_anisotropy(s.anisotropy));
        s.texture_cap = s.texture_cap.clamp(MIN_CAP, MAX_CAP);
        s.display_cap = s.display_cap.clamp(MIN_CAP, MAX_CAP);
        s.trail_max_length_ms = s
            .trail_max_length_ms
            .clamp(MIN_TRAIL_CAP_MS, MAX_TRAIL_CAP_MS);
        s.ray_query &= s.probe_captures;
        s
    }

    /// The [`sanitized`](Self::sanitized) settings for an adapter with
    /// `caps`: `post.aa` becomes the mode [`AaCapabilities::resolve`]
    /// applies (an unsupported MSAA count falls back to the next lower
    /// supported one, else `Off`, with a reason); every other field is
    /// unchanged.
    pub fn resolved(self, caps: &AaCapabilities) -> ResolvedQuality {
        let mut settings = self.sanitized();
        let aa = caps.resolve(settings.post.aa);
        settings.post.aa = aa.mode;
        ResolvedQuality { settings, aa }
    }
}

#[cfg(not(target_arch = "wasm32"))]
mod saved {
    //! The `config.toml` form of [`RenderQuality`] (see the [module
    //! docs](super)).

    use super::*;
    use crate::post::Upscaler;
    use serde::de::{self, Deserializer, MapAccess, Visitor};
    use serde::ser::{SerializeStruct, Serializer};
    use serde::{Deserialize, Serialize};

    /// Saved upscaler name.
    #[derive(Clone, Copy, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum UpscalerName {
        Bilinear,
        EdgeAdaptive,
    }

    /// Saved anti-aliasing name.
    #[derive(Clone, Copy, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum AaName {
        Off,
        PostAa,
        Msaa2,
        Msaa4,
        Msaa8,
    }

    /// Saved shadow mode (`off` or the filter).
    #[derive(Clone, Copy, Serialize, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum ShadowName {
        Off,
        Hard,
        Pcf3x3,
        Pcf5x5,
    }

    /// The saved `Custom` table; every key optional (a missing one takes
    /// the Medium value). Unknown keys are ignored.
    #[derive(Default, Deserialize)]
    #[serde(default)]
    struct CustomTable {
        preset: Option<String>,
        render_scale_percent: Option<i64>,
        upscaler: Option<UpscalerName>,
        sharpness_percent: Option<i64>,
        aa: Option<AaName>,
        shadows: Option<ShadowName>,
        shadow_map_size: Option<i64>,
        contact_shadows: Option<bool>,
        bloom: Option<bool>,
        bloom_levels: Option<i64>,
        motion_blur: Option<bool>,
        motion_blur_samples: Option<i64>,
        probe_captures: Option<bool>,
        ray_query: Option<bool>,
        texture_cap: Option<i64>,
        display_cap: Option<i64>,
        anisotropy: Option<i64>,
        trail_max_length_ms: Option<i64>,
    }

    /// `v` clamped to `0..=u32::MAX`.
    fn to_u32(v: i64) -> u32 {
        v.clamp(0, i64::from(u32::MAX)) as u32
    }

    impl CustomTable {
        /// The sanitised settings: Medium's, overridden by each present key.
        fn settings(self) -> QualitySettings {
            let mut s = RenderQuality::Medium.settings();
            if let Some(p) = self.render_scale_percent {
                s.render_scale = p.clamp(0, 1000) as f32 / 100.0;
            }
            if let Some(u) = self.upscaler {
                s.upscale.upscaler = match u {
                    UpscalerName::Bilinear => Upscaler::Bilinear,
                    UpscalerName::EdgeAdaptive => Upscaler::EdgeAdaptive,
                };
            }
            if let Some(p) = self.sharpness_percent {
                s.upscale.sharpness = p.clamp(0, 100) as f32 / 100.0;
            }
            if let Some(a) = self.aa {
                s.post.aa = match a {
                    AaName::Off => AaMode::Off,
                    AaName::PostAa => AaMode::PostAa,
                    AaName::Msaa2 => AaMode::Msaa2,
                    AaName::Msaa4 => AaMode::Msaa4,
                    AaName::Msaa8 => AaMode::Msaa8,
                };
            }
            match self.shadows {
                None => {}
                Some(ShadowName::Off) => s.shadows.enabled = false,
                Some(f) => {
                    s.shadows.enabled = true;
                    s.shadows.filter = match f {
                        ShadowName::Hard => ShadowFilter::Hard,
                        ShadowName::Pcf5x5 => ShadowFilter::Pcf5x5,
                        ShadowName::Pcf3x3 | ShadowName::Off => ShadowFilter::Pcf3x3,
                    };
                }
            }
            let set = |dst: &mut u32, v: Option<i64>| {
                if let Some(v) = v {
                    *dst = to_u32(v);
                }
            };
            set(&mut s.shadows.map_size, self.shadow_map_size);
            set(&mut s.post.bloom.max_levels, self.bloom_levels);
            set(&mut s.post.motion_blur.samples, self.motion_blur_samples);
            set(&mut s.texture_cap, self.texture_cap);
            set(&mut s.display_cap, self.display_cap);
            set(&mut s.anisotropy, self.anisotropy);
            set(&mut s.trail_max_length_ms, self.trail_max_length_ms);
            let flag = |dst: &mut bool, v: Option<bool>| {
                if let Some(v) = v {
                    *dst = v;
                }
            };
            flag(&mut s.shadows.contact_shadows, self.contact_shadows);
            flag(&mut s.post.bloom.enabled, self.bloom);
            flag(&mut s.post.motion_blur.enabled, self.motion_blur);
            flag(&mut s.probe_captures, self.probe_captures);
            flag(&mut s.ray_query, self.ray_query);
            s.sanitized()
        }
    }

    /// Every saved name, in menu order.
    const NAMES: &[&str] = &["minimum", "low", "medium", "high", "ultra", "custom"];

    /// The quality of a saved name (`"custom"`: Medium's settings as
    /// `Custom`).
    fn from_name(name: &str) -> Option<RenderQuality> {
        RenderQuality::ALL
            .into_iter()
            .find(|p| p.config_name() == name)
            .or_else(|| {
                (name == "custom").then(|| RenderQuality::Custom(RenderQuality::Medium.settings()))
            })
    }

    impl Serialize for RenderQuality {
        /// A named preset as its [`config_name`](RenderQuality::config_name);
        /// `Custom` as the integer table of the [module docs](super) (of
        /// its sanitised settings).
        fn serialize<S: Serializer>(&self, ser: S) -> Result<S::Ok, S::Error> {
            let RenderQuality::Custom(s) = *self else {
                return ser.serialize_str(self.config_name());
            };
            let s = s.sanitized();
            let int = i64::from;
            let mut t = ser.serialize_struct("RenderQuality", 18)?;
            t.serialize_field("preset", "custom")?;
            t.serialize_field(
                "render_scale_percent",
                &int(render_scale_percent(s.render_scale)),
            )?;
            t.serialize_field(
                "upscaler",
                &match s.upscale.upscaler {
                    Upscaler::Bilinear => UpscalerName::Bilinear,
                    Upscaler::EdgeAdaptive => UpscalerName::EdgeAdaptive,
                },
            )?;
            t.serialize_field(
                "sharpness_percent",
                &((s.upscale.sharpness * 100.0).round() as i64),
            )?;
            t.serialize_field(
                "aa",
                &match s.post.aa {
                    AaMode::Off => AaName::Off,
                    AaMode::PostAa => AaName::PostAa,
                    AaMode::Msaa2 => AaName::Msaa2,
                    AaMode::Msaa4 => AaName::Msaa4,
                    AaMode::Msaa8 => AaName::Msaa8,
                },
            )?;
            t.serialize_field(
                "shadows",
                &match (s.shadows.enabled, s.shadows.filter) {
                    (false, _) => ShadowName::Off,
                    (true, ShadowFilter::Hard) => ShadowName::Hard,
                    (true, ShadowFilter::Pcf3x3) => ShadowName::Pcf3x3,
                    (true, ShadowFilter::Pcf5x5) => ShadowName::Pcf5x5,
                },
            )?;
            t.serialize_field("shadow_map_size", &int(s.shadows.map_size))?;
            t.serialize_field("contact_shadows", &s.shadows.contact_shadows)?;
            t.serialize_field("bloom", &s.post.bloom.enabled)?;
            t.serialize_field("bloom_levels", &int(s.post.bloom.max_levels))?;
            t.serialize_field("motion_blur", &s.post.motion_blur.enabled)?;
            t.serialize_field("motion_blur_samples", &int(s.post.motion_blur.samples))?;
            t.serialize_field("probe_captures", &s.probe_captures)?;
            t.serialize_field("ray_query", &s.ray_query)?;
            t.serialize_field("texture_cap", &int(s.texture_cap))?;
            t.serialize_field("display_cap", &int(s.display_cap))?;
            t.serialize_field("anisotropy", &int(s.anisotropy))?;
            t.serialize_field("trail_max_length_ms", &int(s.trail_max_length_ms))?;
            t.end()
        }
    }

    /// Reads a saved name or a `Custom` table.
    struct QualityVisitor;

    impl<'de> Visitor<'de> for QualityVisitor {
        type Value = RenderQuality;

        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str(
                "\"minimum\", \"low\", \"medium\", \"high\", \"ultra\", \"custom\" \
                 or a custom quality table",
            )
        }

        fn visit_str<E: de::Error>(self, v: &str) -> Result<RenderQuality, E> {
            from_name(v).ok_or_else(|| de::Error::unknown_variant(v, NAMES))
        }

        fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<RenderQuality, A::Error> {
            let table = CustomTable::deserialize(de::value::MapAccessDeserializer::new(map))?;
            match table.preset.as_deref() {
                None | Some("custom") => Ok(RenderQuality::Custom(table.settings())),
                Some(other) => Err(de::Error::invalid_value(
                    de::Unexpected::Str(other),
                    &"preset = \"custom\"",
                )),
            }
        }
    }

    impl<'de> Deserialize<'de> for RenderQuality {
        /// A saved name or a `Custom` table (see the [module docs](super)).
        fn deserialize<D: Deserializer<'de>>(de: D) -> Result<RenderQuality, D::Error> {
            de.deserialize_any(QualityVisitor)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::post::Upscaler;
    use proptest::prelude::*;

    /// Rank of an AA mode in `AaMode::ALL` order.
    fn aa_rank(m: AaMode) -> usize {
        AaMode::ALL.iter().position(|&a| a == m).unwrap()
    }

    fn filter_rank(f: ShadowFilter) -> usize {
        match f {
            ShadowFilter::Hard => 0,
            ShadowFilter::Pcf3x3 => 1,
            ShadowFilter::Pcf5x5 => 2,
        }
    }

    /// Every ordered field of a preset, as numbers (higher = better).
    fn ordered(s: &QualitySettings) -> Vec<(&'static str, f64)> {
        let b = |v: bool| f64::from(u8::from(v));
        vec![
            ("render_scale", f64::from(s.render_scale)),
            ("aa", aa_rank(s.post.aa) as f64),
            ("shadows.enabled", b(s.shadows.enabled)),
            ("shadows.filter", filter_rank(s.shadows.filter) as f64),
            ("shadows.map_size", f64::from(s.shadows.map_size)),
            ("contact_shadows", b(s.shadows.contact_shadows)),
            ("bloom.enabled", b(s.post.bloom.enabled)),
            ("bloom.max_levels", f64::from(s.post.bloom.max_levels)),
            ("motion_blur.enabled", b(s.post.motion_blur.enabled)),
            ("motion_blur.samples", f64::from(s.post.motion_blur.samples)),
            ("probe_captures", b(s.probe_captures)),
            ("ray_query", b(s.ray_query)),
            ("texture_cap", f64::from(s.texture_cap)),
            ("display_cap", f64::from(s.display_cap)),
            ("anisotropy", f64::from(s.anisotropy)),
            ("trail_max_length_ms", f64::from(s.trail_max_length_ms)),
        ]
    }

    /// Requirement "monotonic presets" (item 3): along `ALL`, no field of
    /// item 3 ever decreases, adjacent presets differ, and every preset
    /// uses the default upscaler.
    #[test]
    fn presets_are_monotonic_and_distinct() {
        assert_eq!(
            RenderQuality::ALL,
            [
                RenderQuality::Minimum,
                RenderQuality::Low,
                RenderQuality::Medium,
                RenderQuality::High,
                RenderQuality::Ultra
            ]
        );
        for pair in RenderQuality::ALL.windows(2) {
            let (a, b) = (pair[0].settings(), pair[1].settings());
            for ((name, x), (_, y)) in ordered(&a).into_iter().zip(ordered(&b)) {
                assert!(y >= x, "{:?} -> {:?} lowers {name}", pair[0], pair[1]);
            }
            assert_ne!(a, b, "{:?} and {:?} are equal", pair[0], pair[1]);
        }
        let medium = RenderQuality::Medium.settings();
        for q in RenderQuality::ALL {
            let s = q.settings();
            // Fields outside the saved Custom table are the same in every
            // preset (so Custom round trips from any of them).
            assert_eq!(s.post.exposure, medium.post.exposure);
            assert_eq!(s.post.tone_map, medium.post.tone_map);
            assert_eq!(s.post.motion_blur.shutter_s, 1.0 / 500.0, "{q:?}");
            assert_eq!(
                s.post.motion_blur.max_length_px,
                medium.post.motion_blur.max_length_px
            );
            let mut bloom = s.post.bloom;
            bloom.enabled = medium.post.bloom.enabled;
            bloom.max_levels = medium.post.bloom.max_levels;
            assert_eq!(bloom, medium.post.bloom, "{q:?}");
            let shadows = ShadowSettings {
                enabled: medium.shadows.enabled,
                map_size: medium.shadows.map_size,
                filter: medium.shadows.filter,
                contact_shadows: medium.shadows.contact_shadows,
                ..s.shadows
            };
            assert_eq!(shadows, medium.shadows, "{q:?}");
            assert_eq!(q.settings().upscale, UpscaleConfig::default(), "{q:?}");
            assert_eq!(q.settings(), q.settings().sanitized(), "{q:?} is valid");
            assert!(!q.settings().ray_query);
        }
    }

    /// No-regression requirement: Medium and High keep today's values on
    /// every existing field; the new fields are neutral.
    #[test]
    fn medium_and_high_are_todays_values() {
        let mut medium = PostConfig {
            aa: AaMode::Off,
            ..PostConfig::default()
        };
        medium.bloom.max_levels = 4;
        medium.motion_blur.samples = 8;
        medium.motion_blur.shutter_s = 1.0 / 500.0;
        let mut high = PostConfig::default();
        high.motion_blur.shutter_s = 1.0 / 500.0;
        for (q, post, map_size, filter, tex, disp) in [
            (
                RenderQuality::Medium,
                medium,
                1024,
                ShadowFilter::Pcf3x3,
                2048,
                512,
            ),
            (
                RenderQuality::High,
                high,
                2048,
                ShadowFilter::Pcf5x5,
                4096,
                1024,
            ),
        ] {
            let want = QualitySettings {
                post,
                shadows: ShadowSettings {
                    enabled: true,
                    map_size,
                    filter,
                    ..ShadowSettings::OFF
                },
                probe_captures: true,
                texture_cap: tex,
                display_cap: disp,
                render_scale: 1.0,
                upscale: UpscaleConfig::default(),
                anisotropy: 1,
                ray_query: false,
                trail_max_length_ms: 1000,
            };
            assert_eq!(q.settings(), want, "{q:?}");
        }
        assert_eq!(RenderQuality::default(), RenderQuality::Medium);
        assert_eq!(PostConfig::default().motion_blur.shutter_s, 1.0 / 120.0);
        assert!(3.0 * high.motion_blur.shutter_s < 0.027 / 4.0);
    }

    /// Item 3: Minimum shades at >= 67 % with the edge-adaptive upscaler
    /// and caps no larger than Low's; Ultra's fixed values.
    #[test]
    fn minimum_and_ultra_values() {
        let min = RenderQuality::Minimum.settings();
        let low = RenderQuality::Low.settings();
        assert_eq!(render_scale_percent(min.render_scale), 70);
        assert!(render_scale_percent(min.render_scale) >= 67);
        assert_eq!(min.upscale.upscaler, Upscaler::EdgeAdaptive);
        assert!(min.texture_cap <= low.texture_cap && min.display_cap <= low.display_cap);
        let medium = RenderQuality::Medium.settings();
        assert!(low.render_scale > min.render_scale && low.render_scale < medium.render_scale);
        let u = RenderQuality::Ultra.settings();
        assert_eq!(u.render_scale, 1.25);
        assert_eq!(u.post.aa, AaMode::Msaa8);
        assert_eq!(u.anisotropy, 16);
        assert!(u.shadows.enabled);
        assert_eq!(
            (u.shadows.map_size, u.shadows.filter),
            (4096, ShadowFilter::Pcf5x5)
        );
        assert_eq!((u.texture_cap, u.display_cap), (8192, 2048));
        assert_eq!(u.post.bloom.max_levels, 6);
        assert_eq!(u.post.motion_blur.samples, 16);
        assert_eq!(u.post.motion_blur.shutter_s, 1.0 / 500.0);
        assert!(u.probe_captures);
    }

    /// Item 8: the software adapter's lean overrides on Minimum turn AA,
    /// bloom and motion blur off and keep Minimum's scale.
    #[test]
    fn minimum_with_lean_overrides() {
        let min = RenderQuality::Minimum.settings();
        let lean = crate::gpu::LeanQuality::lean();
        let post = lean.apply_to_post(min.post);
        assert_eq!(post.aa, AaMode::Off);
        assert!(!post.bloom.enabled && !post.motion_blur.enabled);
        assert_eq!(min.render_scale, 0.7);
        assert!(!min.probe_captures);
    }

    /// Item 1: labels, saved names and slots.
    #[test]
    fn labels_names_and_slots() {
        let custom = RenderQuality::Custom(RenderQuality::Medium.settings());
        let all: Vec<_> = RenderQuality::ALL.into_iter().chain([custom]).collect();
        let labels: Vec<_> = all.iter().map(|q| q.label()).collect();
        assert_eq!(
            labels,
            ["Minimum", "Low", "Medium", "High", "Ultra", "Custom"]
        );
        for (i, q) in all.iter().enumerate() {
            assert_eq!(q.slot(), i);
            assert!(q.slot() < RenderQuality::SLOTS);
            assert_eq!(q.config_name(), q.label().to_lowercase());
        }
        assert_eq!(custom.settings(), RenderQuality::Medium.settings());
    }

    /// Item 1: `matching` returns each preset for its own settings and
    /// `Custom` for one changed field ("changing any one switches to
    /// Custom").
    #[test]
    fn matching_round_trips_and_detects_custom() {
        for q in RenderQuality::ALL {
            let s = q.settings();
            assert_eq!(RenderQuality::matching(s), q);
            let edits: [fn(&mut QualitySettings); 12] = [
                |s| s.render_scale = if s.render_scale == 1.0 { 0.9 } else { 1.0 },
                |s| {
                    s.post.aa = if s.post.aa == AaMode::PostAa {
                        AaMode::Off
                    } else {
                        AaMode::PostAa
                    }
                },
                |s| s.post.bloom.enabled ^= true,
                |s| s.post.motion_blur.samples += 1,
                |s| s.shadows.enabled ^= true,
                |s| s.shadows.contact_shadows ^= true,
                |s| s.probe_captures ^= true,
                |s| s.texture_cap += 1,
                |s| s.anisotropy = if s.anisotropy == 2 { 4 } else { 2 },
                |s| s.trail_max_length_ms -= 1,
                |s| s.upscale.upscaler = Upscaler::Bilinear,
                |s| s.upscale.sharpness = 0.5,
            ];
            for (i, edit) in edits.iter().enumerate() {
                let mut c = s;
                edit(&mut c);
                assert_eq!(
                    RenderQuality::matching(c),
                    RenderQuality::Custom(c),
                    "{q:?} edit {i}"
                );
            }
        }
    }

    /// Item 4: MSAA fallback through `resolved`.
    #[test]
    fn resolved_falls_back_with_a_reason() {
        let lavapipe = AaCapabilities::from_sample_counts(&[1, 4]);
        let all = AaCapabilities::from_sample_counts(&[1, 2, 4, 8]);
        let none = AaCapabilities::from_sample_counts(&[1]);
        let r = RenderQuality::Ultra.resolved(&lavapipe);
        assert_eq!(r.settings.post.aa, AaMode::Msaa4);
        assert_eq!(r.aa.mode, AaMode::Msaa4);
        assert_eq!(r.aa.requested, AaMode::Msaa8);
        assert!(r.aa.reason.as_deref().unwrap().contains("MSAA 8x"));
        let mut rest = r.settings;
        rest.post.aa = AaMode::Msaa8;
        assert_eq!(rest, RenderQuality::Ultra.settings());
        let exact = RenderQuality::Ultra.resolved(&all);
        assert!(exact.aa.is_exact() && exact.aa.reason.is_none());
        assert_eq!(exact.settings, RenderQuality::Ultra.settings());
        let high = RenderQuality::High.resolved(&none);
        assert_eq!(high.settings.post.aa, AaMode::Off);
        assert!(high.aa.reason.is_some());
        for caps in [&lavapipe, &all, &none] {
            let m = RenderQuality::Minimum.resolved(caps);
            assert_eq!(m.aa.reason, None);
            assert_eq!(m.settings, RenderQuality::Minimum.settings());
            for q in RenderQuality::ALL {
                let r = q.resolved(caps);
                assert_eq!(r.settings.post.aa, r.aa.mode);
            }
        }
    }

    fn arb_settings() -> impl Strategy<Value = QualitySettings> {
        let floats = prop::array::uniform16(any::<f32>());
        let ints = prop::array::uniform8(any::<u32>());
        let flags = prop::array::uniform8(any::<bool>());
        let picks = (0usize..5, 0usize..3, 0usize..2);
        (floats, ints, flags, picks).prop_map(|(f, i, b, (aa, filter, up))| {
            let mut s = RenderQuality::Medium.settings();
            s.post.exposure = f[0];
            s.post.bloom.threshold = f[1];
            s.post.bloom.knee = f[2];
            s.post.bloom.intensity = f[3];
            s.post.bloom.radius = f[4];
            s.post.bloom.firefly_clamp = f[5];
            s.post.motion_blur.shutter_s = f[6];
            s.post.motion_blur.max_length_px = f[7];
            s.shadows.depth_bias = f[8];
            s.shadows.normal_bias = f[9];
            s.shadows.contact_strength = f[10];
            s.render_scale = f[11];
            s.upscale.sharpness = f[12];
            s.post.bloom.max_levels = i[0];
            s.post.motion_blur.samples = i[1];
            s.shadows.map_size = i[2];
            s.texture_cap = i[3];
            s.display_cap = i[4];
            s.anisotropy = i[5];
            s.trail_max_length_ms = i[6];
            s.post.bloom.enabled = b[0];
            s.post.motion_blur.enabled = b[1];
            s.shadows.enabled = b[2];
            s.shadows.contact_shadows = b[3];
            s.probe_captures = b[4];
            s.ray_query = b[5];
            s.post.aa = AaMode::ALL[aa];
            s.shadows.filter = [
                ShadowFilter::Hard,
                ShadowFilter::Pcf3x3,
                ShadowFilter::Pcf5x5,
            ][filter];
            s.upscale.upscaler = Upscaler::ALL[up];
            s
        })
    }

    fn all_floats(s: &QualitySettings) -> [f32; 13] {
        [
            s.post.exposure,
            s.post.bloom.threshold,
            s.post.bloom.knee,
            s.post.bloom.intensity,
            s.post.bloom.radius,
            s.post.bloom.firefly_clamp,
            s.post.motion_blur.shutter_s,
            s.post.motion_blur.max_length_px,
            s.shadows.depth_bias,
            s.shadows.normal_bias,
            s.shadows.contact_strength,
            s.render_scale,
            s.upscale.sharpness,
        ]
    }

    proptest! {
        /// Item 2: `sanitized` is idempotent and puts every field in range
        /// (arbitrary values, non-finite floats included); `resolved` keeps
        /// every field but the AA mode, and `Custom` reads sanitised.
        #[test]
        fn sanitized_is_idempotent_and_in_range(s in arb_settings()) {
            let t = s.sanitized();
            prop_assert_eq!(t.sanitized(), t);
            prop_assert!(all_floats(&t).iter().all(|x| x.is_finite()));
            let pct = render_scale_percent(t.render_scale);
            prop_assert_eq!(t.render_scale, pct as f32 / 100.0);
            prop_assert!((50..=200).contains(&pct) && pct.is_multiple_of(5));
            if !s.render_scale.is_finite() {
                prop_assert_eq!(t.render_scale, 1.0);
            }
            prop_assert!([1, 2, 4, 8, 16].contains(&t.anisotropy));
            prop_assert!((1..=64).contains(&t.post.motion_blur.samples));
            prop_assert!((1..=8).contains(&t.post.bloom.max_levels));
            prop_assert!((256..=8192).contains(&t.shadows.map_size));
            prop_assert!(t.shadows.map_size.is_power_of_two());
            prop_assert!((0.0..=1.0).contains(&t.upscale.sharpness));
            prop_assert!((0.0..=1.0).contains(&t.shadows.contact_strength));
            prop_assert!((64..=16384).contains(&t.texture_cap));
            prop_assert!((64..=16384).contains(&t.display_cap));
            prop_assert!((50..=1000).contains(&t.trail_max_length_ms));
            prop_assert!(!t.ray_query || t.probe_captures);
            prop_assert_eq!(t.ray_query, s.ray_query && s.probe_captures);
            let m = RenderQuality::Medium.settings();
            if !s.post.exposure.is_finite() {
                prop_assert_eq!(t.post.exposure, m.post.exposure);
            }
            if !s.upscale.sharpness.is_finite() {
                prop_assert_eq!(t.upscale.sharpness, m.upscale.sharpness);
            }
            prop_assert_eq!(RenderQuality::Custom(s).settings(), t);
            let caps = AaCapabilities::from_sample_counts(&[1, 4]);
            let r = s.resolved(&caps);
            prop_assert_eq!(r.settings.post.aa, r.aa.mode);
            let mut back = r.settings;
            back.post.aa = t.post.aa;
            prop_assert_eq!(back, t);
        }
    }

    #[derive(serde::Serialize, serde::Deserialize, Debug, PartialEq)]
    struct Doc {
        render_quality: RenderQuality,
    }

    fn load(text: &str) -> Result<RenderQuality, toml::de::Error> {
        toml::from_str::<Doc>(text).map(|d| d.render_quality)
    }

    /// Item 6: presets save as bare lowercase names and round trip; the
    /// saved values of the three-preset era load as the same-named presets
    /// (the migration).
    #[test]
    fn presets_round_trip_and_legacy_names_migrate() {
        for q in RenderQuality::ALL {
            let text = toml::to_string(&Doc { render_quality: q }).unwrap();
            assert_eq!(
                text.trim(),
                format!("render_quality = \"{}\"", q.config_name())
            );
            assert_eq!(load(&text).unwrap(), q);
        }
        for (name, q) in [
            ("low", RenderQuality::Low),
            ("medium", RenderQuality::Medium),
            ("high", RenderQuality::High),
        ] {
            assert_eq!(load(&format!("render_quality = \"{name}\"")).unwrap(), q);
        }
        assert_eq!(
            load("render_quality = \"custom\"").unwrap(),
            RenderQuality::Custom(RenderQuality::Medium.settings())
        );
        let err = load("render_quality = \"High\"").unwrap_err().to_string();
        assert!(
            err.contains(
                "unknown variant `High`, expected one of `minimum`, `low`, `medium`, `high`, \
                 `ultra`, `custom`"
            ),
            "{err}"
        );
        for bad in [
            "\"Low\"",
            "\"lowest\"",
            "\"\"",
            "1",
            "1.5",
            "true",
            "[\"low\"]",
            "{ preset = \"high\" }",
            "{ aa = \"msaa16\" }",
            "{ render_scale_percent = 70.0 }",
            "{ bloom = 1 }",
        ] {
            assert!(load(&format!("render_quality = {bad}")).is_err(), "{bad}");
        }
    }

    /// Item 6: the full Custom table of the module docs loads, every key
    /// is an integer, a boolean or a name, and it round trips.
    #[test]
    fn custom_table_loads_and_round_trips() {
        let text = "render_quality = { preset = \"custom\", render_scale_percent = 70, \
            upscaler = \"edge_adaptive\", sharpness_percent = 25, aa = \"post_aa\", \
            shadows = \"pcf3x3\", shadow_map_size = 1024, contact_shadows = true, bloom = true, \
            bloom_levels = 4, motion_blur = true, motion_blur_samples = 8, \
            probe_captures = true, ray_query = false, texture_cap = 2048, display_cap = 512, \
            anisotropy = 1, trail_max_length_ms = 1000 }";
        let q = load(text).unwrap();
        let mut want = RenderQuality::Medium.settings();
        want.render_scale = 0.7;
        want.post.aa = AaMode::PostAa;
        assert_eq!(q, RenderQuality::Custom(want));
        let saved = toml::to_string(&Doc { render_quality: q }).unwrap();
        assert!(!saved.contains('.'), "no float in {saved}");
        assert_eq!(load(&saved).unwrap(), q);
        let table: toml::Table = toml::from_str(&saved).unwrap();
        let t = table["render_quality"].as_table().unwrap();
        assert_eq!(t.len(), 18, "{saved}");
        assert!(
            t.values()
                .all(|v| v.is_integer() || v.is_bool() || v.is_str())
        );
        // An empty table is Medium as Custom; out-of-range values clamp.
        assert_eq!(
            load("render_quality = {}").unwrap(),
            RenderQuality::Custom(RenderQuality::Medium.settings())
        );
        let clamped = load(
            "render_quality = { render_scale_percent = 5, sharpness_percent = 400, \
             shadow_map_size = -3, bloom_levels = 99, motion_blur_samples = 0, \
             texture_cap = 99999999999, display_cap = 1, anisotropy = 3, \
             trail_max_length_ms = 5000, shadows = \"off\", ray_query = true, \
             probe_captures = false, unknown_key = 1 }",
        )
        .unwrap();
        let RenderQuality::Custom(c) = clamped else {
            panic!("{clamped:?}")
        };
        assert_eq!(c, c.sanitized());
        assert_eq!(c.render_scale, 0.5);
        assert_eq!(c.upscale.sharpness, 1.0);
        assert_eq!(c.shadows.map_size, 256);
        assert!(!c.shadows.enabled);
        assert_eq!(c.post.bloom.max_levels, 8);
        assert_eq!(c.post.motion_blur.samples, 1);
        assert_eq!((c.texture_cap, c.display_cap), (16384, 64));
        assert_eq!(c.anisotropy, 2);
        assert_eq!(c.trail_max_length_ms, 1000);
        assert!(!c.ray_query);
    }

    fn arb_grid_settings() -> impl Strategy<Value = QualitySettings> {
        let picks = (0usize..5, 0usize..4, 0usize..2, 10u32..=40, 0u32..=100);
        let ints = (
            0u32..6,
            1u32..=8,
            1u32..=64,
            64u32..=16384,
            64u32..=16384,
            0usize..5,
            50u32..=1000,
        );
        (picks, ints, prop::array::uniform6(any::<bool>())).prop_map(
            |((aa, sh, up, scale, sharp), (map, bloom, blur, tex, disp, an, trail), b)| {
                let mut s = RenderQuality::Medium.settings();
                s.post.aa = AaMode::ALL[aa];
                s.shadows.enabled = sh > 0;
                if sh > 0 {
                    s.shadows.filter = [
                        ShadowFilter::Hard,
                        ShadowFilter::Pcf3x3,
                        ShadowFilter::Pcf5x5,
                    ][sh - 1];
                }
                s.upscale.upscaler = Upscaler::ALL[up];
                s.render_scale = (scale * 5) as f32 / 100.0;
                s.upscale.sharpness = sharp as f32 / 100.0;
                s.shadows.map_size = 256 << map;
                s.post.bloom.max_levels = bloom;
                s.post.motion_blur.samples = blur;
                s.texture_cap = tex;
                s.display_cap = disp;
                s.anisotropy = [1, 2, 4, 8, 16][an];
                s.trail_max_length_ms = trail;
                s.shadows.contact_shadows = b[0];
                s.post.bloom.enabled = b[1];
                s.post.motion_blur.enabled = b[2];
                s.probe_captures = b[3];
                s.ray_query = b[4] && b[3];
                s
            },
        )
    }

    proptest! {
        /// Item 6: `Custom` round trips exactly for sanitised settings on the
        /// 5 % / 1 % grid (shadow filter kept whenever shadows are on).
        #[test]
        fn custom_round_trips(s in arb_grid_settings()) {
            let s = s.sanitized();
            let q = RenderQuality::Custom(s);
            let text = toml::to_string(&Doc { render_quality: q }).unwrap();
            prop_assert!(!text.contains('.'));
            let back = load(&text).unwrap();
            let mut want = s;
            if !want.shadows.enabled {
                // "off" carries no filter: Medium's is loaded.
                want.shadows.filter = RenderQuality::Medium.settings().shadows.filter;
            }
            prop_assert_eq!(back, RenderQuality::Custom(want));
        }

        /// R11: bounded random bytes as a `render_quality` value (and as a
        /// whole document) never panic.
        #[test]
        fn random_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..256)) {
            let text = String::from_utf8_lossy(&bytes);
            let _ = load(&format!("render_quality = {text}"));
            let _ = load(&format!("render_quality = {{ {text} }}"));
            let _ = load(&text);
        }

        /// R11: random tables of known keys with random-typed values never
        /// panic, and whatever loads is sanitised.
        #[test]
        fn random_tables_never_panic(
            entries in prop::collection::vec((0usize..19, any::<i64>(), any::<bool>(), 0usize..4), 0..24)
        ) {
            const KEYS: [&str; 19] = [
                "preset", "render_scale_percent", "upscaler", "sharpness_percent", "aa",
                "shadows", "shadow_map_size", "contact_shadows", "bloom", "bloom_levels",
                "motion_blur", "motion_blur_samples", "probe_captures", "ray_query",
                "texture_cap", "display_cap", "anisotropy", "trail_max_length_ms", "extra",
            ];
            let mut t = toml::Table::new();
            for (k, i, b, kind) in entries {
                let v = match kind {
                    0 => toml::Value::Integer(i),
                    1 => toml::Value::Boolean(b),
                    2 => toml::Value::String(["custom", "off", "msaa8", "hard", "x"][i.unsigned_abs() as usize % 5].into()),
                    _ => toml::Value::Float(i as f64),
                };
                t.insert(KEYS[k].into(), v);
            }
            let mut doc = toml::Table::new();
            doc.insert("render_quality".into(), toml::Value::Table(t));
            if let Ok(RenderQuality::Custom(s)) = load(&toml::to_string(&doc).unwrap()) {
                prop_assert_eq!(s, s.sanitized());
            }
        }
    }
}
