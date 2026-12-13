//! Shared render budgets for native and browser players (REQ-VIS-005).

use super::{AaMode, PostConfig};
use crate::pbr::{ShadowFilter, ShadowSettings};

/// A complete scene budget. Saved as `low`, `medium`, or `high`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RenderQuality {
    /// Software and integrated graphics. Half-size scene, native UI.
    Low,
    /// Native resolution with bloom, light blur and reflections.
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
                post.aa = AaMode::Off;
                post.bloom.max_levels = 4;
                post.motion_blur.samples = 8;
                (1024, ShadowFilter::Pcf3x3, 2048, 512)
            }
            Self::High => (2048, ShadowFilter::Pcf5x5, 4096, 1024),
        };
        QualitySettings {
            post,
            shadows: ShadowSettings {
                enabled: true,
                map_size,
                filter,
                ..ShadowSettings::OFF
            },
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
        assert!(medium.probe_captures && high.probe_captures);
        assert_eq!(high.post.aa.samples(), 4);
        for [a, b] in [[low, medium], [medium, high]] {
            assert!(a.texture_cap < b.texture_cap && a.display_cap < b.display_cap);
            assert!(a.shadows.enabled && a.shadows.map_size < b.shadows.map_size);
        }
    }
}
