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
