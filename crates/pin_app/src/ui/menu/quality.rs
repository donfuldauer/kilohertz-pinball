//! Individual graphics controls. Each edit starts from the current preset.
use super::{MenuState, SettingChange, cycle};
use pin_render::pbr::ShadowFilter;
use pin_render::post::{AaCapabilities, AaMode, QualitySettings, RenderQuality, Upscaler};

/// One editable part of the render quality preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum QualityRow {
    /// Percentage of output resolution.
    Scale,
    /// Resampling filter.
    Upscaling,
    /// Edge-adaptive sharpening.
    Sharpness,
    /// Anti-aliasing mode.
    Aa,
    /// Shadow switch and filter.
    Shadows,
    /// Shadow texture resolution.
    ShadowMap,
    /// Ball contact shadows.
    Contact,
    /// Bloom switch.
    Bloom,
    /// Maximum bloom levels.
    BloomLevels,
    /// Motion blur switch.
    Blur,
    /// Sample count for motion blur.
    BlurSamples,
    /// Room or per-ball reflections.
    Reflections,
    /// Material texture size cap.
    Textures,
    /// Score display texture size cap.
    Display,
    /// Anisotropic filtering level.
    Anisotropy,
    /// Maximum ball trail duration.
    TrailCap,
}

impl QualityRow {
    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::Scale => "Render scale",
            Self::Upscaling => "Upscaler",
            Self::Sharpness => "Sharpening",
            Self::Aa => "Anti-aliasing",
            Self::Shadows => "Shadows",
            Self::ShadowMap => "Shadow map size",
            Self::Contact => "Contact shadows",
            Self::Bloom => "Bloom",
            Self::BloomLevels => "Bloom levels",
            Self::Blur => "Motion blur",
            Self::BlurSamples => "Blur samples",
            Self::Reflections => "Reflections",
            Self::Textures => "Texture limit",
            Self::Display => "Score texture limit",
            Self::Anisotropy => "Anisotropic filtering",
            Self::TrailCap => "Trail length limit",
        }
    }

    pub(super) fn text(self, s: QualitySettings) -> String {
        let toggle = |v| if v { "On" } else { "Off" };
        match self {
            Self::Scale => format!("{:.0}%", s.render_scale * 100.0),
            Self::Upscaling => match s.upscale.upscaler {
                Upscaler::Bilinear => "Bilinear",
                Upscaler::EdgeAdaptive => "Edge-adaptive",
            }
            .into(),
            Self::Sharpness => format!("{:.0}%", s.upscale.sharpness * 100.0),
            Self::Aa => s.post.aa.label().into(),
            Self::Shadows if !s.shadows.enabled => "Off".into(),
            Self::Shadows => match s.shadows.filter {
                ShadowFilter::Hard => "Hard",
                ShadowFilter::Pcf3x3 => "PCF 3×3",
                ShadowFilter::Pcf5x5 => "PCF 5×5",
            }
            .into(),
            Self::ShadowMap => format!("{} px", s.shadows.map_size),
            Self::Contact => toggle(s.shadows.contact_shadows).into(),
            Self::Bloom => toggle(s.post.bloom.enabled).into(),
            Self::BloomLevels => s.post.bloom.max_levels.to_string(),
            Self::Blur => toggle(s.post.motion_blur.enabled).into(),
            Self::BlurSamples => s.post.motion_blur.samples.to_string(),
            Self::Reflections => if s.probe_captures {
                "Ball probes"
            } else {
                "Room"
            }
            .into(),
            Self::Textures => format!("{} px", s.texture_cap),
            Self::Display => format!("{} px", s.display_cap),
            Self::Anisotropy => format!("{}×", s.anisotropy),
            Self::TrailCap => format!("{} ms", s.trail_max_length_ms),
        }
    }

    pub(super) fn step(
        self,
        mut s: QualitySettings,
        dir: i32,
        caps: &AaCapabilities,
    ) -> SettingChange {
        let step = |v: u32, by: i32| v.saturating_add_signed(dir.signum() * by);
        let caps_px = [64, 128, 256, 512, 1024, 2048, 4096, 8192, 16384];
        match self {
            Self::Scale => s.render_scale += dir as f32 * 0.05,
            Self::Upscaling => s.upscale.upscaler = cycle(&Upscaler::ALL, s.upscale.upscaler, dir),
            Self::Sharpness => {
                s.upscale.sharpness =
                    step((s.upscale.sharpness * 100.0).round() as u32, 5) as f32 / 100.0
            }
            Self::Aa => {
                // Off is always available.
                s.post.aa = caps.resolve(s.post.aa).mode;
                loop {
                    s.post.aa = cycle(&AaMode::ALL, s.post.aa, dir);
                    if caps.check(s.post.aa).is_ok() {
                        break;
                    }
                }
            }
            Self::Shadows => {
                use ShadowFilter::*;
                let filter = cycle(
                    &[None, Some(Hard), Some(Pcf3x3), Some(Pcf5x5)],
                    s.shadows.enabled.then_some(s.shadows.filter),
                    dir,
                );
                s.shadows.enabled = filter.is_some();
                s.shadows.filter = filter.unwrap_or(Pcf3x3);
            }
            Self::ShadowMap => s.shadows.map_size = cycle(&caps_px[2..8], s.shadows.map_size, dir),
            Self::Contact => s.shadows.contact_shadows ^= true,
            Self::Bloom => s.post.bloom.enabled ^= true,
            Self::BloomLevels => s.post.bloom.max_levels = step(s.post.bloom.max_levels, 1),
            Self::Blur => s.post.motion_blur.enabled ^= true,
            Self::BlurSamples => s.post.motion_blur.samples = step(s.post.motion_blur.samples, 1),
            Self::Reflections => s.probe_captures ^= true,
            Self::Textures => s.texture_cap = cycle(&caps_px, s.texture_cap, dir),
            Self::Display => s.display_cap = cycle(&caps_px, s.display_cap, dir),
            Self::Anisotropy => s.anisotropy = cycle(&[1, 2, 4, 8, 16], s.anisotropy, dir),
            Self::TrailCap => s.trail_max_length_ms = step(s.trail_max_length_ms, 50),
        }
        SettingChange::RenderQuality(Some(RenderQuality::Custom(s.sanitized())))
    }
}

impl MenuState {
    /// Supply the device's Automatic preset and available anti-aliasing modes.
    pub fn set_quality_adapter(&mut self, automatic: RenderQuality, caps: AaCapabilities) {
        self.automatic_quality = automatic;
        self.aa_caps = caps;
    }

    pub(crate) fn quality_settings(&self) -> QualitySettings {
        self.config
            .render_quality
            .unwrap_or(self.automatic_quality)
            .settings()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{AppConfig, MenuInput, Panel, SettingRow, UiCommand};

    #[test]
    fn quality_controls_edit_and_save_the_current_preset() {
        let mut menu = MenuState::default();
        menu.set_quality_adapter(
            RenderQuality::Minimum,
            AaCapabilities::from_sample_counts(&[4]),
        );
        menu.apply(MenuInput::Toggle);
        menu.apply(MenuInput::ShowPanel(Panel::Graphics));
        let mut edited = 0;
        for _ in 1..menu.row_count() {
            menu.apply(MenuInput::Down);
            let Some(row @ SettingRow::Quality(_)) = menu.focused_setting() else {
                continue;
            };
            let before = menu.setting_text(row);
            menu.drain_commands();
            menu.apply(MenuInput::Right);
            assert_ne!(menu.setting_text(row), before, "{row:?}");
            let [UiCommand::ConfigChanged(config)] = &menu.drain_commands()[..] else {
                panic!("{row:?}")
            };
            let Some(RenderQuality::Custom(settings)) = config.render_quality else {
                panic!("{row:?}")
            };
            if row == SettingRow::Quality(QualityRow::Scale) {
                let mut expected = RenderQuality::Minimum.settings();
                expected.render_scale = 0.75;
                assert_eq!(settings, expected);
            }
            let saved = toml::to_string(config.as_ref()).unwrap();
            let loaded = AppConfig::from_toml_str(&saved);
            assert_eq!(
                loaded.config.render_quality, config.render_quality,
                "{row:?}"
            );
            edited += 1;
        }
        assert_eq!(edited, 16);
    }

    #[test]
    fn quality_aa_cycles_only_available_modes() {
        let mut menu = MenuState::default();
        menu.set_quality_adapter(
            RenderQuality::Ultra,
            AaCapabilities::from_sample_counts(&[4]),
        );
        let row = SettingRow::Quality(QualityRow::Aa);
        for mode in [AaMode::Off, AaMode::PostAa, AaMode::Msaa4, AaMode::Off] {
            menu.step(row, 1);
            assert_eq!(menu.quality_settings().post.aa, mode);
        }
        menu.step(row, -1);
        assert_eq!(menu.quality_settings().post.aa, AaMode::Msaa4);
    }
}
