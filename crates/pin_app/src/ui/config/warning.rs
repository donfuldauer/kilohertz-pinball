//! Warnings produced while loading `config.toml`.

use super::*;

/// A problem found while loading `config.toml`. Loading still succeeds.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigWarning {
    /// The file could not be read (other than "not found").
    Unreadable(String),
    /// The file is larger than [`MAX_CONFIG_BYTES`].
    TooLarge(u64),
    /// The file is not valid TOML / does not match the schema; every setting
    /// fell back to its default. The text is the parser's message.
    Corrupt(String),
    /// One value was out of range or invalid and was reset to its default.
    InvalidValue {
        /// Dotted key, e.g. `calibration.plunger.deadzone`.
        key: String,
        /// What was wrong.
        message: String,
    },
    /// A key this build does not know (preserved, not used).
    UnknownKey(String),
}

impl fmt::Display for ConfigWarning {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigWarning::Unreadable(e) => {
                write!(f, "config.toml could not be read ({e}); using defaults")
            }
            ConfigWarning::TooLarge(n) => write!(
                f,
                "config.toml is {n} bytes (max {MAX_CONFIG_BYTES}); using defaults (not backed up)"
            ),
            ConfigWarning::Corrupt(e) => {
                write!(
                    f,
                    "config.toml is corrupt; using defaults: {}",
                    e.trim_end()
                )
            }
            ConfigWarning::InvalidValue { key, message } => {
                write!(f, "config.toml: {key}: {message}; using the default")
            }
            ConfigWarning::UnknownKey(k) => write!(f, "config.toml: unknown key {k} (kept)"),
        }
    }
}

/// Result of [`AppConfig::load`].
#[derive(Clone, Debug, PartialEq)]
pub struct ConfigLoad {
    /// The settings (defaults where the file was missing or bad).
    pub config: AppConfig,
    /// Problems found; empty for a clean file or a missing one.
    pub warnings: Vec<ConfigWarning>,
}

/// Longest parser message kept in [`ConfigWarning`] texts, characters.
pub const MAX_WARNING_CHARS: usize = 512;

/// Cuts `m` to [`MAX_WARNING_CHARS`] characters (marking the cut with `…`).
pub(super) fn truncate_message(m: String) -> String {
    match m.char_indices().nth(MAX_WARNING_CHARS) {
        Some((i, _)) => format!("{}…", &m[..i]),
        None => m,
    }
}

/// Pushes one [`ConfigWarning::InvalidValue`].
pub(super) fn bad(w: &mut Vec<ConfigWarning>, key: &str, message: String) {
    w.push(ConfigWarning::InvalidValue {
        key: key.to_owned(),
        message,
    });
}
