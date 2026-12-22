//! `[controls]` section of `config.toml`: controls options.
//!
//! Registered but empty: no setting exists yet, the section is never written
//! (see [`ControlsConfig::is_empty`]) and an empty `[controls]` table loads without a
//! warning. The unit that adds its settings edits only this file (fields,
//! `KEYS`, `F32_KEYS` and the sanitize hook).

use super::*;

/// Known keys of `[controls]`; a key not listed is preserved and reported as
/// `controls.<key>`. Empty until the unit that owns this section adds settings.
pub(super) const KEYS: &[&str] = &[];

/// Dotted paths of the `f32` settings of `[controls]` (written as shortest
/// round-trip decimals). Empty until a setting needs it.
pub(super) const F32_KEYS: &[&[&str]] = &[];

/// Settings of `[controls]`: filled by the M3 controls units (key and button bindings, input feel).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ControlsConfig {
    /// Keys of `[controls]` this build does not know, preserved verbatim and
    /// written back by [`AppConfig::save`]. Not a serde field: filled when
    /// the file is loaded.
    #[serde(skip)]
    pub extra: toml::Table,
}

impl ControlsConfig {
    /// Whether the section holds nothing worth writing: every setting at its
    /// default and no preserved unknown keys. An empty section is left out of
    /// the saved file.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Resets out-of-range values of this section to their defaults, one
    /// [`ConfigWarning::InvalidValue`] each. Nothing to check yet.
    pub(super) fn sanitize(&mut self, _w: &mut Vec<ConfigWarning>) {}
}
