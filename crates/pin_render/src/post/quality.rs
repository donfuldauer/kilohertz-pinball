//! Shared render budgets for native and browser players (REQ-VIS-005).

use super::{AaMode, PostConfig};
use crate::pbr::{ShadowDetail, ShadowFilter, ShadowSettings};

/// A complete scene budget. Saved as `low`, `medium`, or `high`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderQuality {
    /// Software and integrated graphics. Half-size scene, native UI.
    Low,
    /// Native resolution with bloom, light blur, reflections and post
    /// anti-aliasing.
    #[default]
    Medium,
    /// Native resolution with 4× MSAA and soft shadows.
    High,
}

/// Settings derived from one [`RenderQuality`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct QualitySettings {
    /// Post chain and PBR sample count.
    pub post: PostConfig,
    /// Directional and analytic contact shadows.
    pub shadows: ShadowSettings,
    /// Playfield shadow detail: the focus map, contact hardening and the
    /// tinted shadows of transmissive casters (off on Low, whose budget
    /// has no room for the extra passes).
    pub shadow_detail: ShadowDetail,
    /// Glossy coats (the playfield lacquer) mirror the balls (off on Low).
    pub coat_reflections: bool,
    /// Dither the 8-bit output ([`PostChain::set_dither`](super::PostChain::set_dither);
    /// off on Low).
    pub dither: bool,
    /// Capture per-ball reflections rather than the room environment.
    pub probe_captures: bool,
    /// Longest side of material images on the GPU, in pixels.
    pub texture_cap: u32,
    /// Longest side of the display textures on the cabinet, in pixels.
    pub display_cap: u32,
    /// Fraction of output width and height at which to shade the scene.
    pub render_scale: f32,
}

impl RenderQuality {
    /// Increasing order, used by the Display menu.
    pub const ALL: [Self; 3] = [Self::Low, Self::Medium, Self::High];

    /// Quality-dependent settings. Geometry, camera and exposure are independent.
    pub fn settings(self) -> QualitySettings {
        let mut post = PostConfig::default();
        let (map_size, filter, texture_cap, display_cap) = match self {
            Self::Low => {
                post.aa = AaMode::Off;
                post.motion_blur.enabled = false;
                post.bloom.enabled = false;
                (512, ShadowFilter::Hard, 1024, 256)
            }
            Self::Medium => {
                post.aa = AaMode::Fxaa;
                post.bloom.max_levels = 4;
                post.motion_blur.samples = 8;
                (1024, ShadowFilter::Pcf3x3, 2048, 512)
            }
            Self::High => (2048, ShadowFilter::Pcf5x5, 4096, 1024),
        };
        // Keep the moving ball distinct from its contact shadow. At
        // 3 m/s a 2 ms exposure spans 6 mm, less than a quarter diameter.
        if post.motion_blur.enabled {
            post.motion_blur.shutter_s = 1.0 / 500.0;
        }
        QualitySettings {
            post,
            shadows: ShadowSettings {
                enabled: true,
                map_size,
                filter,
                ..ShadowSettings::OFF
            },
            shadow_detail: ShadowDetail {
                focus: self != Self::Low,
                soft: self != Self::Low,
                transmissive: self != Self::Low,
                ..ShadowDetail::OFF
            },
            coat_reflections: self != Self::Low,
            dither: self != Self::Low,
            probe_captures: self != Self::Low,
            texture_cap,
            display_cap,
            render_scale: if self == Self::Low { 0.5 } else { 1.0 },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn req_vis_005_quality_budgets() {
        let [low, medium, high] = RenderQuality::ALL.map(RenderQuality::settings);
        let lean = crate::gpu::LeanQuality::lean();
        assert_eq!(low.render_scale, lean.render_scale);
        assert_eq!(low.probe_captures, lean.probe_captures);
        assert_eq!(low.post, lean.apply_to_post(PostConfig::default()));
        assert!(medium.post.bloom.enabled && medium.post.motion_blur.enabled);
        for preset in [medium, high] {
            let blur = preset.post.motion_blur;
            assert!(blur.enabled);
            assert_eq!(blur.shutter_s, 1.0 / 500.0);
            assert!(3.0 * blur.shutter_s < 0.027 / 4.0);
        }
        assert_eq!(PostConfig::default().motion_blur.shutter_s, 1.0 / 120.0);
        assert_eq!(medium.post.motion_blur.samples, 8);
        assert_eq!(high.post.motion_blur.samples, 16);
        assert!(medium.probe_captures && high.probe_captures);
        // The balls mirrored in the playfield lacquer on Medium and High.
        assert!(!low.coat_reflections && medium.coat_reflections && high.coat_reflections);
        // The dithered 8-bit output on Medium and High.
        assert!(!low.dither && medium.dither && high.dither);
        assert_eq!(high.post.aa, AaMode::Msaa4);
        assert_eq!(high.post.aa.samples(), 4);
        // The automatic preset on real GPUs gets the post filter (one PBR
        // sample); Low stays without anti-aliasing.
        assert_eq!(medium.post.aa, AaMode::Fxaa);
        assert_eq!(medium.post.aa.samples(), 1);
        assert_eq!(low.post.aa, AaMode::Off);
        // Playfield shadow detail on Medium and High only.
        assert_eq!(low.shadow_detail, crate::pbr::ShadowDetail::OFF);
        for preset in [medium, high] {
            let d = preset.shadow_detail;
            assert!(d.focus && d.soft && d.transmissive);
            assert_eq!(d.clamped(), d);
        }
        for [a, b] in [[low, medium], [medium, high]] {
            assert!(a.texture_cap < b.texture_cap && a.display_cap < b.display_cap);
            assert!(a.shadows.enabled && a.shadows.map_size < b.shadows.map_size);
        }
    }
}
