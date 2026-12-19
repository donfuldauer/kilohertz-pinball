//! Calibration settings of `config.toml`: plunger, nudge and the dual-stage
//! thresholds (`[calibration]`).

use super::*;

/// Plunger calibration (`pin_input::PlungerConfig` in config form).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PlungerCalibration {
    /// Deadzone around the rest position, full-scale, 0..=0.5.
    pub deadzone: f32,
    /// Rest tracking rate, 1/s, 0..=100 (0 = off).
    pub rest_tracking_per_s: f32,
    /// Minimum release speed, full-scale/s, 0..=1000.
    pub release_min_speed: f32,
    /// Release speed window, ms, 1..=1024.
    pub release_window_ms: u32,
}

impl Default for PlungerCalibration {
    fn default() -> Self {
        PlungerCalibration::from(PlungerConfig::default())
    }
}

impl From<PlungerConfig> for PlungerCalibration {
    fn from(c: PlungerConfig) -> Self {
        PlungerCalibration {
            deadzone: c.deadzone,
            rest_tracking_per_s: c.rest_tracking_per_s,
            release_min_speed: c.release_min_speed,
            release_window_ms: c.release_window_ms,
        }
    }
}

impl PlungerCalibration {
    /// The filter configuration.
    pub fn to_config(self) -> PlungerConfig {
        PlungerConfig {
            deadzone: self.deadzone,
            rest_tracking_per_s: self.rest_tracking_per_s,
            release_min_speed: self.release_min_speed,
            release_window_ms: self.release_window_ms,
        }
    }
}

/// Accelerometer nudge calibration (`pin_input::NudgeConfig` in config form).
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NudgeCalibration {
    /// High-pass cut-off, Hz, 0..=50 (0 = off).
    pub high_pass_hz: f32,
    /// Output gain, 0..=10.
    pub gain: f32,
    /// Output curve exponent, 0.1..=5.
    pub curve_exponent: f32,
    /// Per-axis deadzone, 0..=1.
    pub deadzone: f32,
    /// Output clamp, 0..=10.
    pub max: f32,
}

impl Default for NudgeCalibration {
    fn default() -> Self {
        NudgeCalibration::from(NudgeConfig::default())
    }
}

impl From<NudgeConfig> for NudgeCalibration {
    fn from(c: NudgeConfig) -> Self {
        NudgeCalibration {
            high_pass_hz: c.high_pass_hz,
            gain: c.gain,
            curve_exponent: c.curve_exponent,
            deadzone: c.deadzone,
            max: c.max,
        }
    }
}

impl NudgeCalibration {
    /// The filter configuration.
    pub fn to_config(self) -> NudgeConfig {
        NudgeConfig {
            high_pass_hz: self.high_pass_hz,
            gain: self.gain,
            curve_exponent: self.curve_exponent,
            deadzone: self.deadzone,
            max: self.max,
        }
    }
}

/// Calibration values edited live in the input panel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CalibrationConfig {
    /// Plunger filter.
    pub plunger: PlungerCalibration,
    /// Nudge filter.
    pub nudge: NudgeCalibration,
    /// Dual-stage lower threshold, 0..=1 (≤ upper).
    pub dual_stage_lower: f32,
    /// Dual-stage upper threshold, 0..=1 (≥ lower).
    pub dual_stage_upper: f32,
}

impl Default for CalibrationConfig {
    fn default() -> Self {
        CalibrationConfig {
            plunger: PlungerCalibration::default(),
            nudge: NudgeCalibration::default(),
            dual_stage_lower: DEFAULT_LOWER_THRESHOLD,
            dual_stage_upper: DEFAULT_UPPER_THRESHOLD,
        }
    }
}

/// Known keys of `[calibration]`.
pub(super) const CALIBRATION_KEYS: &[&str] =
    &["plunger", "nudge", "dual_stage_lower", "dual_stage_upper"];
pub(super) const PLUNGER_KEYS: &[&str] = &[
    "deadzone",
    "rest_tracking_per_s",
    "release_min_speed",
    "release_window_ms",
];
pub(super) const NUDGE_KEYS: &[&str] =
    &["high_pass_hz", "gain", "curve_exponent", "deadzone", "max"];

/// Range checks of the calibration values, one warning each.
pub(super) fn sanitize(c: &mut AppConfig, d: &AppConfig, w: &mut Vec<ConfigWarning>) {
    let c = &mut c.calibration;
    let dc = &d.calibration;
    let checks: [(&str, &mut f32, f32, f32, f32); 10] = [
        (
            "calibration.plunger.deadzone",
            &mut c.plunger.deadzone,
            0.0,
            0.5,
            dc.plunger.deadzone,
        ),
        (
            "calibration.plunger.rest_tracking_per_s",
            &mut c.plunger.rest_tracking_per_s,
            0.0,
            100.0,
            dc.plunger.rest_tracking_per_s,
        ),
        (
            "calibration.plunger.release_min_speed",
            &mut c.plunger.release_min_speed,
            0.0,
            1000.0,
            dc.plunger.release_min_speed,
        ),
        (
            "calibration.nudge.high_pass_hz",
            &mut c.nudge.high_pass_hz,
            0.0,
            50.0,
            dc.nudge.high_pass_hz,
        ),
        (
            "calibration.nudge.gain",
            &mut c.nudge.gain,
            0.0,
            10.0,
            dc.nudge.gain,
        ),
        (
            "calibration.nudge.curve_exponent",
            &mut c.nudge.curve_exponent,
            0.1,
            5.0,
            dc.nudge.curve_exponent,
        ),
        (
            "calibration.nudge.deadzone",
            &mut c.nudge.deadzone,
            0.0,
            1.0,
            dc.nudge.deadzone,
        ),
        (
            "calibration.nudge.max",
            &mut c.nudge.max,
            0.0,
            10.0,
            dc.nudge.max,
        ),
        (
            "calibration.dual_stage_lower",
            &mut c.dual_stage_lower,
            0.0,
            1.0,
            dc.dual_stage_lower,
        ),
        (
            "calibration.dual_stage_upper",
            &mut c.dual_stage_upper,
            0.0,
            1.0,
            dc.dual_stage_upper,
        ),
    ];
    for (key, v, lo, hi, dv) in checks {
        if !(v.is_finite() && *v >= lo && *v <= hi) {
            bad(w, key, format!("{v} is outside {lo}..={hi}"));
            *v = dv;
        }
    }
    let max_ms = pin_input::calibration::MAX_RELEASE_WINDOW_MS;
    if !(1..=max_ms).contains(&c.plunger.release_window_ms) {
        bad(
            w,
            "calibration.plunger.release_window_ms",
            format!("{} is outside 1..={max_ms}", c.plunger.release_window_ms),
        );
        c.plunger.release_window_ms = dc.plunger.release_window_ms;
    }
    if c.dual_stage_lower > c.dual_stage_upper {
        bad(
            w,
            "calibration.dual_stage_lower",
            format!(
                "lower threshold {} is above the upper threshold {}",
                c.dual_stage_lower, c.dual_stage_upper
            ),
        );
        c.dual_stage_lower = dc.dual_stage_lower;
        c.dual_stage_upper = dc.dual_stage_upper;
    }
}
