//! `pin_input`: Input ingestion, flipper staging, device profiles, calibration and haptics.
//!
//! Module directories are pre-stubbed by Subphase 1.1 (PLAN.md §2.1, D3); each
//! module names the subphase that owns it.

pub mod calibration;
pub mod events;
pub mod haptics;
pub mod profiles;
pub mod staging;

pub use calibration::{
    DigitalNudge, NudgeConfig, NudgeFilter, PlungerConfig, PlungerFilter, PlungerOutput,
    thumbstick_nudge,
};
pub use events::{CabinetFrame, IngestConfig, InputIngest};
pub use profiles::{
    AXIS_BUTTON_THRESHOLD, AxisBinding, DeviceMatch, DeviceProfile, GamepadAxis, GamepadButton,
    NudgeDirection, ProfileError, ProfileMapper, RawInput, SdlGuid, builtin_profiles, detect,
    detect_in, parse_profile,
};
pub use staging::{
    DEFAULT_LOWER_THRESHOLD, DEFAULT_UPPER_THRESHOLD, FlipperStage, FlipperStagingRouter,
    StagingEntry, StagingError,
};

/// Nudge vector component of one digital nudge press (`-1..=1` axis units).
/// At 0.03 m/s per full-scale tick the 60 ms pulse imparts 0.072 m/s.
/// A single tap swings the standard bob inside its ring, while closely
/// spaced taps can combine to reach the ring.
pub const DIGITAL_NUDGE_STRENGTH: f32 = 0.04;

/// How long one digital nudge press pushes, ms.
pub const DIGITAL_NUDGE_MS: u32 = 60;
