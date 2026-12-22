//! `[graphics]` section of `config.toml`: graphics options.
//!
//! Registered but empty: no setting exists yet, the section is never written
//! (see [`GraphicsConfig::is_empty`]) and an empty `[graphics]` table loads without a
//! warning. The unit that adds its settings edits only this file (fields,
//! `KEYS`, `F32_KEYS` and the sanitize hook).

use super::*;

/// Known keys of `[graphics]`; a key not listed is preserved and reported as
/// `graphics.<key>`. Empty until the unit that owns this section adds settings.
pub(super) const KEYS: &[&str] = &["trails"];

/// Dotted paths of the `f32` settings of `[graphics]` (written as shortest
/// round-trip decimals). Empty until a setting needs it.
pub(super) const F32_KEYS: &[&[&str]] = &[];

/// Settings of `[graphics]`: filled by the M3 graphics-quality units (quality presets, effects).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GraphicsConfig {
    /// `[graphics.trails]`: ball trails (#534 KP-237; written only when a
    /// setting differs from its default or an unknown key is preserved).
    #[serde(skip_serializing_if = "TrailsConfig::is_empty")]
    pub trails: TrailsConfig,
    /// Keys of `[graphics]` this build does not know, preserved verbatim and
    /// written back by [`AppConfig::save`]. Not a serde field: filled when
    /// the file is loaded.
    #[serde(skip)]
    pub extra: toml::Table,
}

impl GraphicsConfig {
    /// Whether the section holds nothing worth writing: every setting at its
    /// default (the trails included) and no preserved unknown keys. An empty section is left out of
    /// the saved file.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Resets out-of-range values of this section to their defaults, one
    /// [`ConfigWarning::InvalidValue`] each.
    pub(super) fn sanitize(&mut self, w: &mut Vec<ConfigWarning>) {
        self.trails.sanitize(w);
    }
}

/// #532 KP-235: the saved `render_quality` key (top level of `config.toml`):
/// migration of the three-preset values, round trips of every preset and of
/// `Custom`, and the per-key fallback of an invalid value. The serde of the
/// key lives in `pin_render::post::RenderQuality`; `[graphics]` itself is
/// unchanged.
#[cfg(test)]
mod kp235_render_quality {
    use super::*;
    use pin_render::post::{AaMode, RenderQuality};

    fn invalid_keys(w: &[ConfigWarning]) -> Vec<&str> {
        w.iter()
            .filter_map(|w| match w {
                ConfigWarning::InvalidValue { key, .. } => Some(key.as_str()),
                _ => None,
            })
            .collect()
    }

    /// Item 6 (migration): saved `low`, `medium` and `high` load as the
    /// presets of the same names, with no warning.
    #[test]
    fn legacy_values_migrate_without_warnings() {
        for (text, want) in [
            ("low", RenderQuality::Low),
            ("medium", RenderQuality::Medium),
            ("high", RenderQuality::High),
        ] {
            let l = AppConfig::from_toml_str(&format!(
                "render_quality = \"{text}\"\nwireframe = true\n"
            ));
            assert_eq!(l.warnings, [], "{text}");
            assert_eq!(l.config.render_quality, Some(want), "{text}");
            assert!(l.config.wireframe);
        }
        let l = AppConfig::from_toml_str("wireframe = true\n");
        assert_eq!((l.config.render_quality, l.warnings.len()), (None, 0));
    }

    /// Item 6: every preset and a Custom setting round trip through the
    /// saved file with no warning; Custom is written with integers only;
    /// `[graphics]` is not written for them.
    #[test]
    fn presets_and_custom_round_trip_through_the_file() {
        let mut custom = RenderQuality::Minimum.settings();
        custom.post.aa = AaMode::PostAa;
        custom.render_scale = 0.8;
        custom.upscale.sharpness = 0.4;
        custom.anisotropy = 8;
        custom.trail_max_length_ms = 600;
        for q in RenderQuality::ALL
            .into_iter()
            .chain([RenderQuality::Custom(custom)])
        {
            let config = AppConfig {
                render_quality: Some(q),
                ..AppConfig::default()
            };
            let text = config.to_toml_string().unwrap();
            assert!(!text.contains("[graphics]"), "{text}");
            let back = AppConfig::from_toml_str(&text);
            assert_eq!(back.warnings, [], "{text}");
            assert_eq!(back.config.render_quality, Some(q), "{text}");
            assert_eq!(back.config, config);
            if let RenderQuality::Custom(_) = q {
                assert!(text.contains("render_scale_percent = 80"), "{text}");
                assert!(text.contains("sharpness_percent = 40"), "{text}");
                assert!(text.contains("aa = \"post_aa\""), "{text}");
            } else {
                assert!(
                    text.contains(&format!("render_quality = \"{}\"", q.config_name())),
                    "{text}"
                );
            }
            // `toml::to_string` of the config (what the menu tests use) too.
            let plain = toml::to_string(&config).unwrap();
            assert_eq!(
                AppConfig::from_toml_str(&plain).config.render_quality,
                Some(q)
            );
        }
        // The inline form of the docs loads the same way.
        let l = AppConfig::from_toml_str(
            "render_quality = { preset = \"custom\", render_scale_percent = 80, aa = \"post_aa\" }\n",
        );
        assert_eq!(l.warnings, []);
        let Some(RenderQuality::Custom(s)) = l.config.render_quality else {
            panic!("{:?}", l.config.render_quality)
        };
        assert_eq!((s.render_scale, s.post.aa), (0.8, AaMode::PostAa));
    }

    /// Item 6: an unknown preset name or a value of the wrong type costs
    /// only that key (one `InvalidValue` warning, Automatic), as every other
    /// invalid value of the file; an out-of-range Custom value is clamped
    /// without a warning.
    #[test]
    fn invalid_value_costs_only_that_key() {
        for v in [
            "\"lowest\"",
            "\"Ultra\"",
            "3",
            "true",
            "[\"low\"]",
            "{ preset = \"high\" }",
            "{ aa = \"msaa16\" }",
            "{ bloom = \"yes\" }",
            "{ render_scale_percent = 70.5 }",
        ] {
            let l = AppConfig::from_toml_str(&format!("render_quality = {v}\nwireframe = true\n"));
            assert_eq!(l.config.render_quality, None, "{v}");
            assert!(l.config.wireframe, "{v}: the rest of the file is kept");
            assert_eq!(
                invalid_keys(&l.warnings),
                ["render_quality"],
                "{v}: {:?}",
                l.warnings
            );
        }
        let l = AppConfig::from_toml_str(
            "render_quality = { render_scale_percent = 10, texture_cap = -5 }\n",
        );
        assert_eq!(l.warnings, []);
        let Some(RenderQuality::Custom(s)) = l.config.render_quality else {
            panic!("{:?}", l.config.render_quality)
        };
        assert_eq!((s.render_scale, s.texture_cap), (0.5, 64));
    }

    proptest::proptest! {
        /// R11: bounded random bytes as the `render_quality` value never
        /// panic the loader, and whatever loads is a valid quality.
        #[test]
        fn random_render_quality_values_never_panic(
            bytes in proptest::collection::vec(proptest::prelude::any::<u8>(), 0..200)
        ) {
            let v = String::from_utf8_lossy(&bytes);
            for text in [
                format!("render_quality = {v}\n"),
                format!("render_quality = {{ {v} }}\n"),
                format!("[render_quality]\n{v}\n"),
            ] {
                let l = AppConfig::from_toml_str(&text);
                if let Some(RenderQuality::Custom(s)) = l.config.render_quality {
                    proptest::prop_assert_eq!(s, s.sanitized());
                }
            }
        }
    }
}
