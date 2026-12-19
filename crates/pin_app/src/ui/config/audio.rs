//! Audio settings of `config.toml` (`[audio]`).

use super::*;

/// Default per-bundle decoded-audio budget, MiB (human ruling "decoded-audio
/// budget (512 MiB, user setting)").
pub const DEFAULT_DECODED_BUDGET_MIB: u32 = 512;
/// Smallest accepted decoded-audio budget, MiB.
pub const MIN_DECODED_BUDGET_MIB: u32 = 64;
/// Largest accepted decoded-audio budget, MiB.
pub const MAX_DECODED_BUDGET_MIB: u32 = 8192;

/// Audio settings (`[audio]` in `config.toml`).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioConfig {
    /// Per-bundle decoded-audio safety cap, MiB,
    /// [`MIN_DECODED_BUDGET_MIB`]..=[`MAX_DECODED_BUDGET_MIB`] (default
    /// [`DEFAULT_DECODED_BUDGET_MIB`]). Out-of-range or unparsable values fall
    /// back to the default with a warning. A change applies to the next table
    /// load (the loader builds one `DecodeBudget` per bundle from it).
    pub decoded_budget_mib: u32,
}

impl Default for AudioConfig {
    fn default() -> Self {
        AudioConfig {
            decoded_budget_mib: DEFAULT_DECODED_BUDGET_MIB,
        }
    }
}

impl AudioConfig {
    /// The budget in bytes (`decoded_budget_mib` × 1 MiB).
    pub fn decoded_budget_bytes(&self) -> u64 {
        u64::from(self.decoded_budget_mib) << 20
    }
}

/// Known keys of `[audio]`.
pub(super) const AUDIO_KEYS: &[&str] = &["decoded_budget_mib"];

/// Drops an `[audio]` value that would not deserialize (wrong type, negative,
/// too large for `u32`) or an `audio` key that is not a table, with a warning,
/// so it takes its default instead of failing the whole file.
pub(super) fn lenient_audio(raw: &mut toml::Table, w: &mut Vec<ConfigWarning>) {
    match raw.get_mut("audio") {
        None => {}
        Some(toml::Value::Table(audio)) => {
            if let Some(v) = audio.get("decoded_budget_mib") {
                let ok = v.as_integer().is_some_and(|i| u32::try_from(i).is_ok());
                if !ok {
                    bad(
                        w,
                        "audio.decoded_budget_mib",
                        format!("{v} is not a whole number of MiB"),
                    );
                    audio.remove("decoded_budget_mib");
                }
            }
        }
        Some(v) => {
            bad(w, "audio", format!("{v} is not a table"));
            raw.remove("audio");
        }
    }
}

/// Range check of `audio.decoded_budget_mib`, with one warning.
pub(super) fn sanitize(c: &mut AppConfig, d: &AppConfig, w: &mut Vec<ConfigWarning>) {
    let budget = c.audio.decoded_budget_mib;
    if !(MIN_DECODED_BUDGET_MIB..=MAX_DECODED_BUDGET_MIB).contains(&budget) {
        bad(
            w,
            "audio.decoded_budget_mib",
            format!("{budget} MiB is outside {MIN_DECODED_BUDGET_MIB}..={MAX_DECODED_BUDGET_MIB}"),
        );
        c.audio.decoded_budget_mib = d.audio.decoded_budget_mib;
    }
}
