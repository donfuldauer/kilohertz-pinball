//! `[game]` section of `config.toml`: game modes and player options.
//!
//! Registered but empty: no setting exists yet, the section is never written
//! (see [`GameConfig::is_empty`]) and an empty `[game]` table loads without a
//! warning. The unit that adds its settings edits only this file (fields,
//! `KEYS`, `F32_KEYS` and the sanitize hook).

use super::*;

/// Known keys of `[game]`; a key not listed is preserved and reported as
/// `game.<key>`. Empty until the unit that owns this section adds settings.
pub(super) const KEYS: &[&str] = &[];

/// Dotted paths of the `f32` settings of `[game]` (written as shortest
/// round-trip decimals). Empty until a setting needs it.
pub(super) const F32_KEYS: &[&[&str]] = &[];

/// Settings of `[game]`: filled by the M3 game-mode and player-options units (ball count, tilt, extra-ball rules).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameConfig {
    /// Keys of `[game]` this build does not know, preserved verbatim and
    /// written back by [`AppConfig::save`]. Not a serde field: filled when
    /// the file is loaded.
    #[serde(skip)]
    pub extra: toml::Table,
}

impl GameConfig {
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
