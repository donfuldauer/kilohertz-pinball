//! UDP telemetry settings of `config.toml` (`[telemetry]`).

use super::*;

/// Default telemetry destination (`TELEMETRY_PROTOCOL.md` §1: loopback,
/// port 35120).
pub const DEFAULT_TELEMETRY_ENDPOINT: &str = "127.0.0.1:35120";

/// Longest accepted `telemetry.endpoint`, bytes.
pub const MAX_ENDPOINT_BYTES: usize = 255;

/// UDP telemetry settings (`[telemetry]` in `config.toml`,
/// KP-006).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TelemetryConfig {
    /// `telemetry.enabled`: send the cabinet state as UDP telemetry
    /// (`docs/TELEMETRY_PROTOCOL.md`) while a table runs (default `true`).
    /// A change applies to the next table load.
    pub enabled: bool,
    /// `telemetry.endpoint`: the destination `"host:port"` (IPv4,
    /// `[IPv6]:port` or a host name; default [`DEFAULT_TELEMETRY_ENDPOINT`],
    /// loopback only). An endpoint that does not resolve disables telemetry
    /// for the run with one stderr line. Its port is also the port the DOF
    /// bridge listens on. Empty or longer than [`MAX_ENDPOINT_BYTES`]: the
    /// default, with a warning.
    pub endpoint: String,
}

impl Default for TelemetryConfig {
    fn default() -> Self {
        TelemetryConfig {
            enabled: true,
            endpoint: DEFAULT_TELEMETRY_ENDPOINT.to_owned(),
        }
    }
}

/// Known keys of `[telemetry]`.
pub(super) const TELEMETRY_KEYS: &[&str] = &["enabled", "endpoint"];

/// Check of `telemetry.endpoint`, with one warning.
pub(super) fn sanitize(c: &mut AppConfig, d: &AppConfig, w: &mut Vec<ConfigWarning>) {
    let endpoint = &c.telemetry.endpoint;
    if endpoint.trim().is_empty() || endpoint.len() > MAX_ENDPOINT_BYTES {
        bad(
            w,
            "telemetry.endpoint",
            format!("must be \"host:port\" (1..={MAX_ENDPOINT_BYTES} bytes)"),
        );
        c.telemetry.endpoint = d.telemetry.endpoint.clone();
    }
}
