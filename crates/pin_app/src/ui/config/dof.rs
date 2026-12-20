//! DirectOutput Framework bridge settings of `config.toml` (`[dof]`).

use super::*;

/// DirectOutput Framework bridge settings (`[dof]` in `config.toml`, KP-006).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DofConfig {
    /// `dof.enabled`: start the DOF bridge on table load when the table has
    /// `[dof]`, the bridge is installed next to the engine and telemetry is
    /// enabled (Windows only; default `true`). A change applies to the next
    /// table load.
    pub enabled: bool,
}

impl Default for DofConfig {
    fn default() -> Self {
        DofConfig { enabled: true }
    }
}

/// Known keys of `[dof]`.
pub(super) const DOF_KEYS: &[&str] = &["enabled"];
