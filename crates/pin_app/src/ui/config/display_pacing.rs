//! `[display_pacing]` section of `config.toml`: frame pacing of the
//! playfield window (KP-238).
//!
//! * `vsync`: `"on"` (default; `Fifo`, or `FifoRelaxed` with `vrr`),
//!   `"off"` (`Mailbox` or `Immediate`, as the adapter offers) or
//!   `"adaptive"` (`FifoRelaxed`). The render thread picks the mode with
//!   [`select_playfield_present_mode`](crate::orchestrator::select_playfield_present_mode).
//! * `vrr`: variable refresh rate (default off; the `--vrr` flag ORs in).
//! * `frame_limit_hz`: `0` (default, no limit) or `30..=500` frames per
//!   second ([`MIN_FRAME_LIMIT_HZ`], [`MAX_FRAME_LIMIT_HZ`]); any other value
//!   falls back to `0` with one [`ConfigWarning::InvalidValue`].
//! * `show_fps`: show the FPS and frame-time counter at start (default
//!   off); the FPS counter key toggles it for the session only.
//!
//! Every setting applies live and only to the playfield surface; the
//! backglass and score windows keep their own presenter behaviour. A
//! section at its defaults is never written ([`DisplayPacingConfig::is_empty`]),
//! so existing files and the default save stay byte-identical. An invalid
//! `vsync` string (or a value of the wrong type) is dropped alone with one
//! [`ConfigWarning::InvalidValue`] and takes its default, like every other
//! bad value of a section.

use super::*;

/// Known keys of `[display_pacing]`; a key not listed is preserved and
/// reported as `display_pacing.<key>`.
pub(super) const KEYS: &[&str] = &["vsync", "vrr", "frame_limit_hz", "show_fps"];

/// Dotted paths of the `f32` settings of `[display_pacing]` (none).
pub(super) const F32_KEYS: &[&[&str]] = &[];

/// Lowest frame-rate limit, frames per second.
pub const MIN_FRAME_LIMIT_HZ: u32 = 30;

/// Highest frame-rate limit, frames per second.
pub const MAX_FRAME_LIMIT_HZ: u32 = 500;

/// The frame-rate limit presets the menu steps through (after "Off" and
/// before "Custom"), frames per second.
pub const FRAME_LIMIT_PRESETS_HZ: [u32; 7] = [30, 60, 90, 120, 144, 165, 240];

/// Vertical sync of the playfield surface.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VsyncMode {
    /// Wait for vertical blank (`Fifo`; `FifoRelaxed` with variable refresh
    /// rate). Today's behaviour.
    #[default]
    On,
    /// Do not wait: `Mailbox`, else `Immediate`, as the adapter offers.
    Off,
    /// Wait unless the frame is late (`FifoRelaxed`).
    Adaptive,
}

impl VsyncMode {
    /// Every mode, in menu order.
    pub const ALL: [VsyncMode; 3] = [VsyncMode::On, VsyncMode::Off, VsyncMode::Adaptive];

    /// The menu label: "On", "Off", "Adaptive".
    pub const fn label(self) -> &'static str {
        match self {
            VsyncMode::On => "On",
            VsyncMode::Off => "Off",
            VsyncMode::Adaptive => "Adaptive",
        }
    }
}

/// Settings of `[display_pacing]` (see the module docs).
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DisplayPacingConfig {
    /// Vertical sync of the playfield surface (default [`VsyncMode::On`]).
    pub vsync: VsyncMode,
    /// Variable refresh rate (default off; `--vrr` ORs in).
    pub vrr: bool,
    /// Frame-rate limit of the playfield, frames per second: `0` (default)
    /// is no limit, else `30..=500`.
    pub frame_limit_hz: u32,
    /// Show the FPS and frame-time counter at start (default off).
    pub show_fps: bool,
    /// Keys of `[display_pacing]` this build does not know, preserved
    /// verbatim and written back by [`AppConfig::save`]. Not a serde field:
    /// filled when the file is loaded.
    #[serde(skip)]
    pub extra: toml::Table,
}

impl DisplayPacingConfig {
    /// Whether the section holds nothing worth writing: every setting at its
    /// default and no preserved unknown keys. An empty section is left out of
    /// the saved file.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Whether `hz` is a valid `frame_limit_hz`: `0` (off) or
    /// `30..=500`.
    pub const fn valid_limit(hz: u32) -> bool {
        hz == 0 || (hz >= MIN_FRAME_LIMIT_HZ && hz <= MAX_FRAME_LIMIT_HZ)
    }

    /// Resets out-of-range values of this section to their defaults, one
    /// [`ConfigWarning::InvalidValue`] each: a `frame_limit_hz` that is
    /// neither `0` nor in `30..=500`.
    pub(super) fn sanitize(&mut self, w: &mut Vec<ConfigWarning>) {
        if !Self::valid_limit(self.frame_limit_hz) {
            bad(
                w,
                "display_pacing.frame_limit_hz",
                format!(
                    "{} Hz is neither 0 (off) nor in {MIN_FRAME_LIMIT_HZ}..={MAX_FRAME_LIMIT_HZ}",
                    self.frame_limit_hz
                ),
            );
            self.frame_limit_hz = 0;
        }
    }
}
