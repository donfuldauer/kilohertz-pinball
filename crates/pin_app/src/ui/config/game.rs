//! `[game]` section of `config.toml`: game modes and player options.
//!
//! The pause settings (KP-223): `pause_on_menu`, `pause_on_focus_loss` and
//! `resume_countdown_s`. A section at its defaults is never written (see
//! [`GameConfig::is_empty`]), so existing files and the default save stay
//! byte-identical; an empty `[game]` table loads without a warning. Later
//! M3 units add their settings here (fields, `KEYS`, `F32_KEYS` and the
//! sanitize hook).

use super::*;
use crate::orchestrator::pause::MAX_RESUME_COUNTDOWN_S;

/// Known keys of `[game]`; a key not listed is preserved and reported as
/// `game.<key>`.
pub(super) const KEYS: &[&str] = &["pause_on_menu", "pause_on_focus_loss", "resume_countdown_s"];

/// Dotted paths of the `f32` settings of `[game]` (written as shortest
/// round-trip decimals). Empty until a setting needs it.
pub(super) const F32_KEYS: &[&[&str]] = &[];

/// Settings of `[game]`: game modes and player options (the pause settings
/// of KP-223; the later M3 units add ball count, tilt and extra-ball rules).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GameConfig {
    /// Opening the menu pauses the game (default `true`). Applied live.
    pub pause_on_menu: bool,
    /// Losing window focus or minimising the playfield window pauses the
    /// game (default `true`). Applied live: turning it off resumes a game
    /// paused for that reason.
    pub pause_on_focus_loss: bool,
    /// Countdown before the game resumes from a pause, whole seconds,
    /// `0..=3` ([`MAX_RESUME_COUNTDOWN_S`]; default 0: resume at once). An
    /// out-of-range value falls back to the default with one
    /// [`ConfigWarning::InvalidValue`]. Applied from the next resume.
    pub resume_countdown_s: u8,
    /// Keys of `[game]` this build does not know, preserved verbatim and
    /// written back by [`AppConfig::save`]. Not a serde field: filled when
    /// the file is loaded.
    #[serde(skip)]
    pub extra: toml::Table,
}

impl Default for GameConfig {
    fn default() -> Self {
        GameConfig {
            pause_on_menu: true,
            pause_on_focus_loss: true,
            resume_countdown_s: 0,
            extra: toml::Table::new(),
        }
    }
}

impl GameConfig {
    /// Whether the section holds nothing worth writing: every setting at its
    /// default and no preserved unknown keys. An empty section is left out of
    /// the saved file.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Resets out-of-range values of this section to their defaults, one
    /// [`ConfigWarning::InvalidValue`] each: `resume_countdown_s` above
    /// [`MAX_RESUME_COUNTDOWN_S`].
    pub(super) fn sanitize(&mut self, w: &mut Vec<ConfigWarning>) {
        if self.resume_countdown_s > MAX_RESUME_COUNTDOWN_S {
            bad(
                w,
                "game.resume_countdown_s",
                format!(
                    "{} s is outside 0..={MAX_RESUME_COUNTDOWN_S}",
                    self.resume_countdown_s
                ),
            );
            self.resume_countdown_s = GameConfig::default().resume_countdown_s;
        }
    }
}
