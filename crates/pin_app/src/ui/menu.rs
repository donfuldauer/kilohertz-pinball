//! The menu state machine: panels, focus, settings edits, the table-switch
//! lifecycle and the command stream. Driven only by [`MenuInput`] values, so
//! tests need neither SDL nor a GPU.
//!
//! ## Navigation model
//! Each panel is a list of rows. Row 0 is the tab bar; `Left`/`Right` (or
//! `Select`) there switch panels. In the table browser rows `1..` are the
//! (filtered) tables; `Select` loads the focused one. In settings
//! panels rows `1..` are [`SettingRow`]s; `Left`/`Right` step the value and
//! `Select` cycles choices / toggles switches. `Back` on a row returns focus
//! to the tab bar; `Back` on the tab bar closes the menu. Mouse clicks and
//! slider drags arrive as the direct inputs ([`MenuInput::ShowPanel`],
//! [`MenuInput::LoadTable`], [`MenuInput::Set`], ...).
//!
//! ## Table switch lifecycle
//! `Idle → LoadRequested(path) → Loading(path) → Loaded(path) | Failed → Idle`:
//! * a request pushes [`UiCommand::LoadTable`] and enters `LoadRequested`;
//! * draining that command with [`MenuState::drain_commands`] enters `Loading`
//!   (the consumer has taken it);
//! * the consumer reports the outcome with [`MenuState::report_load_result`]:
//!   success enters `Loaded`, records [`AppConfig::last_table`] (a
//!   [`UiCommand::ConfigChanged`]) and closes the menu; failure enters
//!   `Failed` with the error, shown in the browser;
//! * `Loaded` / `Failed` return to `Idle` on [`MenuState::acknowledge_load`],
//!   on the next menu input, or when a new request starts.
//!
//! A second request while `LoadRequested` or `Loading` is **refused**
//! ([`LoadRefusal::Busy`]), not queued: a queued switch would fire after the player has already
//! seen
//! the first table start, and a refusal is visible in the menu at once.

use super::config::overrides;
use super::config::{
    AUTO_PROFILE, AppConfig, CabinetConfig, CameraPreset, DisplayMode, MAX_CAMERA_OVERRIDES,
    MAX_DECODED_BUDGET_MIB, MAX_DISPLAY_INDEX, MAX_PIP_WIDTH, MAX_UI_SCALE, MIN_DECODED_BUDGET_MIB,
    MIN_PIP_WIDTH, MIN_UI_SCALE, PipCorner, ScoreDisplayKind, StagingMode, TRAIL_LENGTH_MAX_MS,
    TRAIL_LENGTH_MIN_MS, TrailsColor, is_override_table_id,
};
use super::config::{FRAME_LIMIT_PRESETS_HZ, MAX_FRAME_LIMIT_HZ, MIN_FRAME_LIMIT_HZ, VsyncMode};
use super::live::InputMonitor;
use super::panels;
use super::scan::TableEntry;
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::feedback::{FeedbackMap, FeedbackStatus, parse_bindings};
use crate::orchestrator::CustomCameraParams as Custom;
use crate::orchestrator::pause::SimInputs;
use pin_core::input::{CabinetAxis, CabinetInput};
use pin_input::GamepadButton;
use pin_render::post::{AaCapabilities, RenderQuality};
use pin_render::topology::{
    DisplayReport, LayoutSuggestion, Rotation, SurfaceRole, suggest_layout,
};
use std::path::{Path, PathBuf};

mod quality;
pub use quality::QualityRow;

/// SDL scancode of `Esc` (`SDL_SCANCODE_ESCAPE`), which toggles the menu.
pub const MENU_TOGGLE_SCANCODE: u32 = 41;

/// Gamepad button that toggles the menu: the controller's Guide / home
/// button (`Start` is a cabinet input in the built-in profiles and `Back`
/// is the Pause host action, KP-223).
pub const MENU_TOGGLE_BUTTON: GamepadButton = GamepadButton::Guide;

/// Whether a key press with this SDL scancode toggles the menu.
pub fn is_menu_toggle_key(scancode: u32) -> bool {
    scancode == MENU_TOGGLE_SCANCODE
}

/// Whether this gamepad button toggles the menu.
pub fn is_menu_toggle_button(button: GamepadButton) -> bool {
    button == MENU_TOGGLE_BUTTON
}

/// SDL scancode of `R` (`SDL_SCANCODE_R`), which asks for a table rescan
/// ([`MenuInput::Rescan`]) while the menu is open (#246). No shipped input profile binds it
/// and it is not a camera key.
pub const MENU_RESCAN_SCANCODE: u32 = 21;

/// Gamepad button that asks for a table rescan ([`MenuInput::Rescan`])
/// while the menu is open: D-pad down, which is not a camera button (uses
/// D-pad left/right). While the menu is closed it is the gamepad tilt
/// (KP-223, `platform::keymap::TILT_BUTTON`).
pub const MENU_RESCAN_BUTTON: GamepadButton = GamepadButton::DpadDown;

/// Whether a key press with this SDL scancode asks for a rescan while the
/// menu is open.
pub fn is_menu_rescan_key(scancode: u32) -> bool {
    scancode == MENU_RESCAN_SCANCODE
}

/// Whether this gamepad button asks for a rescan while the menu is open.
pub fn is_menu_rescan_button(button: GamepadButton) -> bool {
    button == MENU_RESCAN_BUTTON
}

/// The shown menu panels (tabs).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash)]
pub enum Panel {
    /// Table browser.
    #[default]
    Tables,
    /// Display setup.
    Display,
    /// Input setup.
    Input,
    /// Game modes and player options (KP-223: the pause settings).
    Game,
    /// Frame pacing of the playfield (KP-238): VSync, variable refresh
    /// rate, frame-rate limit and the FPS counter.
    Pacing,
    /// Graphics options (#534 KP-237: the ball trails).
    Graphics,
    /// Home-cabinet display layout (#539 KP-242).
    Cabinet,
}

impl Panel {
    /// Every panel, in tab order.
    pub const ALL: [Panel; 7] = [
        Panel::Tables,
        Panel::Display,
        Panel::Input,
        Panel::Game,
        Panel::Pacing,
        Panel::Graphics,
        Panel::Cabinet,
    ];

    /// Number of panels.
    pub const COUNT: usize = Panel::ALL.len();

    /// Tab label.
    pub const fn label(self) -> &'static str {
        match self {
            Panel::Tables => "Tables",
            Panel::Display => "Display",
            Panel::Input => "Input",
            Panel::Game => "Game",
            Panel::Pacing => "Frame pacing",
            Panel::Graphics => "Graphics",
            Panel::Cabinet => "Cabinet",
        }
    }

    const fn index(self) -> usize {
        match self {
            Panel::Tables => 0,
            Panel::Display => 1,
            Panel::Input => 2,
            Panel::Game => 3,
            Panel::Pacing => 4,
            Panel::Graphics => 5,
            Panel::Cabinet => 6,
        }
    }

    /// The next panel (wraps).
    pub const fn next(self) -> Panel {
        Panel::ALL[(self.index() + 1) % Panel::COUNT]
    }

    /// The previous panel (wraps).
    pub const fn prev(self) -> Panel {
        Panel::ALL[(self.index() + Panel::COUNT - 1) % Panel::COUNT]
    }
}

/// One editable row of a settings panel.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum SettingRow {
    /// [`AppConfig::display_mode`].
    DisplayMode,
    /// [`AppConfig::playfield_display`].
    PlayfieldDisplay,
    /// [`AppConfig::backglass_display`].
    BackglassDisplay,
    /// [`AppConfig::score_display_monitor`].
    ScoreDisplayMonitor,
    /// [`AppConfig::show_pip`]: "Picture-in-picture" on/off (#115 KP-034;
    /// applied live).
    ShowPip,
    /// Scene quality preset or adapter default.
    RenderQuality,
    /// One individual graphics quality setting.
    Quality(QualityRow),
    /// [`AppConfig::backglass_pip`] corner.
    BackglassPipCorner,
    /// [`AppConfig::backglass_pip`] width.
    BackglassPipWidth,
    /// [`AppConfig::score_pip`] corner.
    ScorePipCorner,
    /// [`AppConfig::score_pip`] width.
    ScorePipWidth,
    /// [`AppConfig::camera_preset`].
    CameraPreset,
    /// [`AppConfig::score_display`] (DMD vs. LCD).
    ScoreDisplay,
    /// [`AppConfig::ui_scale`]: menu size on screen (applied live).
    UiScale,
    /// [`AppConfig::input_profile`].
    InputProfile,
    /// [`AppConfig::staging_mode`].
    StagingMode,
    /// Dual-stage lower threshold.
    DualStageLower,
    /// Dual-stage upper threshold.
    DualStageUpper,
    /// Plunger deadzone.
    PlungerDeadzone,
    /// Plunger rest tracking rate.
    PlungerRestTracking,
    /// Plunger minimum release speed.
    PlungerReleaseMinSpeed,
    /// Plunger release window.
    PlungerReleaseWindow,
    /// Nudge high-pass cut-off.
    NudgeHighPass,
    /// Nudge gain.
    NudgeGain,
    /// Nudge curve exponent.
    NudgeCurve,
    /// Nudge deadzone.
    NudgeDeadzone,
    /// Nudge output clamp.
    NudgeMax,
    /// [`AppConfig::wireframe`].
    Wireframe,
    /// [`AudioConfig::decoded_budget_mib`](super::config::AudioConfig) (advanced;
    /// applies to the next table load).
    DecodedAudioBudget,
    /// The current table's camera override
    /// ([`AppConfig::camera_overrides`]): "Global"
    /// (no override) or one of the fourteen presets. Last row of the display
    /// panel; a no-op while no table is loaded
    /// ([`MenuState::set_current_table`]).
    TableCameraPreset,
    /// Custom camera distance (m).
    CameraDistance,
    /// Custom camera height (m).
    CameraHeight,
    /// Custom camera pitch (°).
    CameraPitch,
    /// Custom camera field of view (°).
    CameraFov,
    /// Custom camera lateral offset (m).
    CameraLateral,
    /// Ball trails on/off (`[graphics.trails] enabled`, #534 KP-237).
    TrailsEnabled,
    /// Ball trail length, ms of history.
    TrailsLength,
    /// Ball trail opacity at the ball.
    TrailsOpacity,
    /// Ball trail colour: the ball's tint or a palette colour.
    TrailsColor,
    /// Ball trail fade towards the oldest point.
    TrailsFade,
    /// [`GameConfig::pause_on_menu`](super::config::GameConfig): opening the
    /// menu pauses the game (KP-223; applied live).
    PauseOnMenu,
    /// [`GameConfig::pause_on_focus_loss`](super::config::GameConfig):
    /// losing focus or minimising pauses (KP-223; applied live).
    PauseOnFocusLoss,
    /// [`GameConfig::resume_countdown_s`](super::config::GameConfig): the
    /// resume countdown, 0..=3 s in whole seconds (KP-223; next resume).
    ResumeCountdown,
    /// [`DisplayPacingConfig::vsync`](super::config::DisplayPacingConfig):
    /// On / Off / Adaptive (KP-238; applied live).
    Vsync,
    /// [`DisplayPacingConfig::vrr`](super::config::DisplayPacingConfig):
    /// variable refresh rate on/off (KP-238; applied live).
    Vrr,
    /// [`DisplayPacingConfig::frame_limit_hz`](super::config::DisplayPacingConfig):
    /// Off, the presets ([`FRAME_LIMIT_PRESETS_HZ`]), then Custom
    /// (`245..=500` in steps of 5; any `30..=500` value that is not a
    /// preset shows as Custom and steps by 5). KP-238; applied live.
    FrameLimit,
    /// [`DisplayPacingConfig::show_fps`](super::config::DisplayPacingConfig):
    /// the FPS and frame-time counter on/off (KP-238; applied live).
    ShowFps,
    /// Cabinet panel action (#539 KP-242): apply the layout suggested for
    /// the connected displays (mode, monitors, layout, rotations, mirrors).
    CabinetSuggest,
    /// `[cabinet] layout`: cycles the layout presets and "custom"; a preset
    /// sets the roles' rotations and mirrors.
    CabinetLayout,
    /// `[cabinet] playfield_rotation` (0/90/180/270; live).
    CabinetPlayfieldRotation,
    /// `[cabinet] playfield_mirror` (live).
    CabinetPlayfieldMirror,
    /// `[cabinet] backglass_rotation` (0/90/180/270; live).
    CabinetBackglassRotation,
    /// `[cabinet] backglass_mirror` (live).
    CabinetBackglassMirror,
    /// `[cabinet] score_rotation` (0/90/180/270; live).
    CabinetScoreRotation,
    /// `[cabinet] score_mirror` (live).
    CabinetScoreMirror,
    /// `[cabinet] panel_width_mm` (0 = reported / auto-fit; live).
    CabinetPanelWidth,
    /// `[cabinet] panel_height_mm` (0 = reported / auto-fit; live).
    CabinetPanelHeight,
    /// `[cabinet] eye_x_m` (live).
    CabinetEyeX,
    /// `[cabinet] eye_y_m` (live).
    CabinetEyeY,
    /// `[cabinet] eye_z_m` (live).
    CabinetEyeZ,
    /// Local opt-in for binary USB pulses.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    FeedbackEnabled,
    /// Binding of one physical output, numbered 1 through 8.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    FeedbackOutput(u8),
}

/// Numeric range and step of a slider row.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct NumericRange {
    /// Minimum.
    pub min: f64,
    /// Maximum.
    pub max: f64,
    /// Step of one `Left`/`Right` press.
    pub step: f64,
}

impl SettingRow {
    /// Rows of the display panel, in order (menu rows `1..`).
    pub const DISPLAY: [SettingRow; 15] = [
        SettingRow::DisplayMode,
        SettingRow::PlayfieldDisplay,
        SettingRow::BackglassDisplay,
        SettingRow::ScoreDisplayMonitor,
        SettingRow::ShowPip,
        SettingRow::BackglassPipCorner,
        SettingRow::BackglassPipWidth,
        SettingRow::ScorePipCorner,
        SettingRow::ScorePipWidth,
        SettingRow::CameraPreset,
        SettingRow::RenderQuality,
        SettingRow::ScoreDisplay,
        SettingRow::UiScale,
        SettingRow::DecodedAudioBudget,
        SettingRow::TableCameraPreset,
    ];

    /// Rows of the input panel, in order (menu rows `1..`).
    pub const INPUT: [SettingRow; 14] = [
        SettingRow::InputProfile,
        SettingRow::StagingMode,
        SettingRow::DualStageLower,
        SettingRow::DualStageUpper,
        SettingRow::PlungerDeadzone,
        SettingRow::PlungerRestTracking,
        SettingRow::PlungerReleaseMinSpeed,
        SettingRow::PlungerReleaseWindow,
        SettingRow::NudgeHighPass,
        SettingRow::NudgeGain,
        SettingRow::NudgeCurve,
        SettingRow::NudgeDeadzone,
        SettingRow::NudgeMax,
        SettingRow::Wireframe,
    ];

    /// Rows of the game panel, in order (menu rows `1..`; KP-223).
    pub const GAME: [SettingRow; 3] = [
        SettingRow::PauseOnMenu,
        SettingRow::PauseOnFocusLoss,
        SettingRow::ResumeCountdown,
    ];

    /// Rows of the frame pacing panel, in order (menu rows `1..`; KP-238).
    pub const PACING: [SettingRow; 4] = [
        SettingRow::Vsync,
        SettingRow::Vrr,
        SettingRow::FrameLimit,
        SettingRow::ShowFps,
    ];

    /// Rows of the cabinet panel, in gamepad order (menu rows `1..`; #539
    /// KP-242). The monitor rows are the display panel's (same keys).
    pub const CABINET: [SettingRow; if cfg!(any(target_os = "linux", target_os = "macos")) {
        26
    } else {
        17
    }] = [
        SettingRow::CabinetSuggest,
        SettingRow::CabinetLayout,
        SettingRow::DisplayMode,
        SettingRow::PlayfieldDisplay,
        SettingRow::CabinetPlayfieldRotation,
        SettingRow::CabinetPlayfieldMirror,
        SettingRow::BackglassDisplay,
        SettingRow::CabinetBackglassRotation,
        SettingRow::CabinetBackglassMirror,
        SettingRow::ScoreDisplayMonitor,
        SettingRow::CabinetScoreRotation,
        SettingRow::CabinetScoreMirror,
        SettingRow::CabinetPanelWidth,
        SettingRow::CabinetPanelHeight,
        SettingRow::CabinetEyeX,
        SettingRow::CabinetEyeY,
        SettingRow::CabinetEyeZ,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackEnabled,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(1),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(2),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(3),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(4),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(5),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(6),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(7),
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        SettingRow::FeedbackOutput(8),
    ];

    /// Row label.
    pub const fn label(self) -> &'static str {
        match self {
            SettingRow::DisplayMode => "Monitors",
            SettingRow::PlayfieldDisplay => "Playfield monitor",
            SettingRow::BackglassDisplay => "Backglass monitor",
            SettingRow::ScoreDisplayMonitor => "Score display monitor",
            SettingRow::ShowPip => "Picture-in-picture",
            SettingRow::RenderQuality => "Render quality",
            SettingRow::Quality(row) => row.label(),
            SettingRow::BackglassPipCorner => "Backglass PiP corner",
            SettingRow::BackglassPipWidth => "Backglass PiP width",
            SettingRow::ScorePipCorner => "Score PiP corner",
            SettingRow::ScorePipWidth => "Score PiP width",
            SettingRow::CameraDistance => "Distance (m)",
            SettingRow::CameraHeight => "Height (m)",
            SettingRow::CameraPitch => "Pitch (°)",
            SettingRow::CameraFov => "Field of view (°)",
            SettingRow::CameraLateral => "Lateral offset (m)",
            SettingRow::CameraPreset => "Camera",
            SettingRow::ScoreDisplay => "Score display",
            SettingRow::UiScale => "UI scale",
            SettingRow::InputProfile => "Input profile",
            SettingRow::StagingMode => "Flipper staging",
            SettingRow::DualStageLower => "Dual-stage lower",
            SettingRow::DualStageUpper => "Dual-stage upper",
            SettingRow::PlungerDeadzone => "Plunger deadzone",
            SettingRow::PlungerRestTracking => "Plunger rest tracking (1/s)",
            SettingRow::PlungerReleaseMinSpeed => "Plunger release speed (min)",
            SettingRow::PlungerReleaseWindow => "Plunger release window (ms)",
            SettingRow::NudgeHighPass => "Nudge high-pass (Hz)",
            SettingRow::NudgeGain => "Nudge gain",
            SettingRow::NudgeCurve => "Nudge curve exponent",
            SettingRow::NudgeDeadzone => "Nudge deadzone",
            SettingRow::NudgeMax => "Nudge max",
            SettingRow::Wireframe => "Debug wireframe",
            SettingRow::DecodedAudioBudget => "Audio decode budget",
            SettingRow::TableCameraPreset => "Camera (this table)",
            SettingRow::TrailsEnabled => "Ball trails",
            SettingRow::TrailsLength => "Trail length (ms)",
            SettingRow::TrailsOpacity => "Trail opacity",
            SettingRow::TrailsColor => "Trail colour",
            SettingRow::TrailsFade => "Trail fade",
            SettingRow::PauseOnMenu => "Pause when the menu opens",
            SettingRow::PauseOnFocusLoss => "Pause on focus loss",
            SettingRow::ResumeCountdown => "Resume countdown (s)",
            SettingRow::Vsync => "VSync",
            SettingRow::Vrr => "Variable refresh rate",
            SettingRow::FrameLimit => "Frame limit",
            SettingRow::ShowFps => "FPS counter",
            SettingRow::CabinetSuggest => "Suggest layout",
            SettingRow::CabinetLayout => "Layout preset",
            SettingRow::CabinetPlayfieldRotation => "Playfield rotation",
            SettingRow::CabinetPlayfieldMirror => "Playfield mirror",
            SettingRow::CabinetBackglassRotation => "Backglass rotation",
            SettingRow::CabinetBackglassMirror => "Backglass mirror",
            SettingRow::CabinetScoreRotation => "Score display rotation",
            SettingRow::CabinetScoreMirror => "Score display mirror",
            SettingRow::CabinetPanelWidth => "Playfield panel width (mm)",
            SettingRow::CabinetPanelHeight => "Playfield panel height (mm)",
            SettingRow::CabinetEyeX => "Eye point x (m)",
            SettingRow::CabinetEyeY => "Eye point y (m)",
            SettingRow::CabinetEyeZ => "Eye point height (m)",
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            SettingRow::FeedbackEnabled => "USB feedback",
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            SettingRow::FeedbackOutput(channel) => match channel {
                1 => "Output 1",
                2 => "Output 2",
                3 => "Output 3",
                4 => "Output 4",
                5 => "Output 5",
                6 => "Output 6",
                7 => "Output 7",
                8 => "Output 8",
                _ => "Invalid output",
            },
        }
    }

    /// Range of a numeric (slider) row, `None` for choice and toggle rows.
    pub fn range(self) -> Option<NumericRange> {
        let r = |min, max, step| Some(NumericRange { min, max, step });
        match self {
            SettingRow::BackglassPipWidth | SettingRow::ScorePipWidth => {
                r(MIN_PIP_WIDTH as f64, MAX_PIP_WIDTH as f64, 0.05)
            }
            SettingRow::CameraDistance => r(
                f64::from(Custom::MIN_DISTANCE_M),
                f64::from(Custom::MAX_DISTANCE_M),
                0.05,
            ),
            SettingRow::CameraHeight => r(
                f64::from(Custom::MIN_HEIGHT_M),
                f64::from(Custom::MAX_HEIGHT_M),
                0.05,
            ),
            SettingRow::CameraPitch => r(
                f64::from(Custom::MIN_PITCH_DEG),
                f64::from(Custom::MAX_PITCH_DEG),
                1.0,
            ),
            SettingRow::CameraFov => r(
                f64::from(Custom::MIN_FOV_DEG),
                f64::from(Custom::MAX_FOV_DEG),
                1.0,
            ),
            SettingRow::CameraLateral => r(
                f64::from(-Custom::MAX_LATERAL_M),
                f64::from(Custom::MAX_LATERAL_M),
                0.025,
            ),
            SettingRow::DualStageLower | SettingRow::DualStageUpper => r(0.0, 1.0, 0.05),
            SettingRow::PlungerDeadzone => r(0.0, 0.5, 0.005),
            SettingRow::PlungerRestTracking => r(0.0, 100.0, 0.1),
            SettingRow::PlungerReleaseMinSpeed => r(0.0, 1000.0, 0.5),
            SettingRow::PlungerReleaseWindow => r(1.0, 1024.0, 10.0),
            SettingRow::NudgeHighPass => r(0.0, 50.0, 0.5),
            SettingRow::NudgeGain => r(0.0, 10.0, 0.1),
            SettingRow::NudgeCurve => r(0.1, 5.0, 0.1),
            SettingRow::NudgeDeadzone => r(0.0, 1.0, 0.005),
            SettingRow::NudgeMax => r(0.0, 10.0, 0.1),
            SettingRow::UiScale => r(f64::from(MIN_UI_SCALE), f64::from(MAX_UI_SCALE), 0.25),
            SettingRow::DecodedAudioBudget => r(
                f64::from(MIN_DECODED_BUDGET_MIB),
                f64::from(MAX_DECODED_BUDGET_MIB),
                64.0,
            ),
            SettingRow::TrailsLength => r(
                f64::from(TRAIL_LENGTH_MIN_MS),
                f64::from(TRAIL_LENGTH_MAX_MS),
                50.0,
            ),
            SettingRow::TrailsOpacity | SettingRow::TrailsFade => r(0.0, 1.0, 0.05),
            SettingRow::ResumeCountdown => r(
                0.0,
                f64::from(crate::orchestrator::pause::MAX_RESUME_COUNTDOWN_S),
                1.0,
            ),
            SettingRow::CabinetPanelWidth | SettingRow::CabinetPanelHeight => {
                r(0.0, f64::from(CabinetConfig::MAX_PANEL_MM), 5.0)
            }
            SettingRow::CabinetEyeX | SettingRow::CabinetEyeY => r(
                f64::from(-CabinetConfig::MAX_EYE_COORD_M),
                f64::from(CabinetConfig::MAX_EYE_COORD_M),
                0.01,
            ),
            SettingRow::CabinetEyeZ => r(
                f64::from(CabinetConfig::MIN_EYE_Z_M),
                f64::from(CabinetConfig::MAX_EYE_Z_M),
                0.01,
            ),
            _ => None,
        }
    }

    /// The current numeric value of a slider row (`None` otherwise).
    pub fn number(self, c: &AppConfig) -> Option<f64> {
        let cal = &c.calibration;
        Some(match self {
            SettingRow::BackglassPipWidth => c.backglass_pip.width_fraction.into(),
            SettingRow::ScorePipWidth => c.score_pip.width_fraction.into(),
            SettingRow::CameraDistance => c.camera_distance_m.into(),
            SettingRow::CameraHeight => c.camera_height_m.into(),
            SettingRow::CameraPitch => c.camera_pitch_deg.into(),
            SettingRow::CameraFov => c.camera_fov_deg.into(),
            SettingRow::CameraLateral => c.camera_lateral_offset_m.into(),
            SettingRow::DualStageLower => cal.dual_stage_lower.into(),
            SettingRow::DualStageUpper => cal.dual_stage_upper.into(),
            SettingRow::PlungerDeadzone => cal.plunger.deadzone.into(),
            SettingRow::PlungerRestTracking => cal.plunger.rest_tracking_per_s.into(),
            SettingRow::PlungerReleaseMinSpeed => cal.plunger.release_min_speed.into(),
            SettingRow::PlungerReleaseWindow => cal.plunger.release_window_ms.into(),
            SettingRow::NudgeHighPass => cal.nudge.high_pass_hz.into(),
            SettingRow::NudgeGain => cal.nudge.gain.into(),
            SettingRow::NudgeCurve => cal.nudge.curve_exponent.into(),
            SettingRow::NudgeDeadzone => cal.nudge.deadzone.into(),
            SettingRow::NudgeMax => cal.nudge.max.into(),
            SettingRow::UiScale => c.ui_scale.into(),
            SettingRow::DecodedAudioBudget => c.audio.decoded_budget_mib.into(),
            SettingRow::TrailsLength => c.graphics.trails.length_ms.into(),
            SettingRow::TrailsOpacity => c.graphics.trails.opacity.into(),
            SettingRow::TrailsFade => c.graphics.trails.fade.into(),
            SettingRow::ResumeCountdown => c.game.resume_countdown_s.into(),
            SettingRow::CabinetPanelWidth => c.cabinet.panel_width_mm.into(),
            SettingRow::CabinetPanelHeight => c.cabinet.panel_height_mm.into(),
            SettingRow::CabinetEyeX => c.cabinet.eye_x_m.into(),
            SettingRow::CabinetEyeY => c.cabinet.eye_y_m.into(),
            SettingRow::CabinetEyeZ => c.cabinet.eye_z_m.into(),
            _ => return None,
        })
    }

    /// The value as shown in the menu. [`SettingRow::TableCameraPreset`]
    /// has no table here and reads "Global"; the menu shows
    /// [`value_text_for`](Self::value_text_for) with its current table
    /// ([`MenuState::setting_text`]).
    pub fn value_text(self, c: &AppConfig) -> String {
        self.value_text_for(c, None)
    }

    /// [`value_text`](Self::value_text) for the table `table` (its id):
    /// [`SettingRow::TableCameraPreset`] reads that table's override label,
    /// or "Global" when it has none (or there is no table). Every other row
    /// ignores `table`.
    pub fn value_text_for(self, c: &AppConfig, table: Option<&str>) -> String {
        let monitor = |m: Option<u32>| match m {
            Some(i) => format!("Monitor {}", i + 1),
            None => "PiP".to_owned(),
        };
        match self {
            SettingRow::DisplayMode => match c.display_mode {
                DisplayMode::Single => "Single (PiP)".to_owned(),
                DisplayMode::Multi => "Multi-monitor".to_owned(),
            },
            SettingRow::PlayfieldDisplay => format!("Monitor {}", c.playfield_display + 1),
            SettingRow::BackglassDisplay => monitor(c.backglass_display),
            SettingRow::ScoreDisplayMonitor => monitor(c.score_display_monitor),
            SettingRow::BackglassPipCorner => c.backglass_pip.corner.label().to_owned(),
            SettingRow::ScorePipCorner => c.score_pip.corner.label().to_owned(),
            SettingRow::CameraPreset => c.camera_preset.label().to_owned(),
            SettingRow::TableCameraPreset => table
                .and_then(|id| c.camera_overrides.get(id))
                .map_or(GLOBAL_CAMERA_LABEL, |p| p.label())
                .to_owned(),
            SettingRow::ScoreDisplay => c.score_display.label().to_owned(),
            SettingRow::InputProfile => c.input_profile.clone(),
            SettingRow::StagingMode => c.staging_mode.label().to_owned(),
            SettingRow::Wireframe => if c.wireframe { "On" } else { "Off" }.to_owned(),
            SettingRow::Quality(row) => row.text(c.render_quality.unwrap_or_default().settings()),
            SettingRow::RenderQuality => c
                .render_quality
                .map_or_else(|| "Automatic".to_owned(), |q| q.label().to_owned()),
            SettingRow::ShowPip => if c.show_pip { "On" } else { "Off" }.to_owned(),
            SettingRow::TrailsEnabled => if c.graphics.trails.enabled {
                "On"
            } else {
                "Off"
            }
            .to_owned(),
            SettingRow::TrailsLength => format!("{} ms", c.graphics.trails.length_ms),
            SettingRow::TrailsColor => trail_color_label(c.graphics.trails.color),
            SettingRow::PlungerReleaseWindow => {
                format!("{}", c.calibration.plunger.release_window_ms)
            }
            SettingRow::DecodedAudioBudget => format!("{} MiB", c.audio.decoded_budget_mib),
            SettingRow::PauseOnMenu => if c.game.pause_on_menu { "On" } else { "Off" }.to_owned(),
            SettingRow::PauseOnFocusLoss => if c.game.pause_on_focus_loss {
                "On"
            } else {
                "Off"
            }
            .to_owned(),
            SettingRow::ResumeCountdown => match c.game.resume_countdown_s {
                0 => "Off".to_owned(),
                s => format!("{s} s"),
            },
            SettingRow::Vsync => c.display_pacing.vsync.label().to_owned(),
            SettingRow::Vrr => if c.display_pacing.vrr { "On" } else { "Off" }.to_owned(),
            SettingRow::FrameLimit => frame_limit_text(c.display_pacing.frame_limit_hz),
            SettingRow::ShowFps => if c.display_pacing.show_fps {
                "On"
            } else {
                "Off"
            }
            .to_owned(),
            SettingRow::CabinetSuggest => "Apply".to_owned(),
            SettingRow::CabinetLayout => pin_render::topology::preset_by_id(&c.cabinet.layout)
                .map_or("Custom", |p| p.name)
                .to_owned(),
            SettingRow::CabinetPlayfieldRotation
            | SettingRow::CabinetBackglassRotation
            | SettingRow::CabinetScoreRotation => {
                let role = cabinet_row_role(self).unwrap_or(SurfaceRole::Playfield);
                format!("{}°", c.cabinet.rotation(role).degrees())
            }
            SettingRow::CabinetPlayfieldMirror
            | SettingRow::CabinetBackglassMirror
            | SettingRow::CabinetScoreMirror => {
                let role = cabinet_row_role(self).unwrap_or(SurfaceRole::Playfield);
                if c.cabinet.mirror(role) { "On" } else { "Off" }.to_owned()
            }
            SettingRow::CabinetPanelWidth | SettingRow::CabinetPanelHeight => {
                match self.number(c).unwrap_or(0.0) {
                    0.0 => "Reported / auto-fit".to_owned(),
                    v => format!("{v:.0} mm"),
                }
            }
            SettingRow::CabinetEyeX | SettingRow::CabinetEyeY | SettingRow::CabinetEyeZ => {
                format!("{:.2} m", self.number(c).unwrap_or(0.0))
            }
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            SettingRow::FeedbackEnabled => if c.cabinet.feedback_enabled {
                "On"
            } else {
                "Off"
            }
            .to_owned(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            SettingRow::FeedbackOutput(channel) => parse_bindings(&c.cabinet.feedback_bindings)
                .and_then(|bindings| bindings.into_iter().find(|b| b.channel == channel))
                .map_or_else(
                    || "Unbound".to_owned(),
                    |b| format!("{:?}{}", b.element_type, b.number),
                ),
            SettingRow::UiScale => format!("{:.2}x", c.ui_scale),
            SettingRow::BackglassPipWidth | SettingRow::ScorePipWidth => {
                format!("{:.0} %", self.number(c).unwrap_or(0.0) * 100.0)
            }
            _ => format!("{:.3}", self.number(c).unwrap_or(0.0)),
        }
    }
}

/// The value text of [`SettingRow::TableCameraPreset`] without an override.
pub const GLOBAL_CAMERA_LABEL: &str = "Global";

/// The text of a frame-rate limit (KP-238): "Off" for `0`, `"<n> Hz"` for a
/// preset ([`FRAME_LIMIT_PRESETS_HZ`]), `"Custom (<n> Hz)"` otherwise.
pub fn frame_limit_text(hz: u32) -> String {
    if hz == 0 {
        "Off".to_owned()
    } else if FRAME_LIMIT_PRESETS_HZ.contains(&hz) {
        format!("{hz} Hz")
    } else {
        format!("Custom ({hz} Hz)")
    }
}

/// Step of a custom frame-rate limit, Hz (KP-238).
pub const FRAME_LIMIT_CUSTOM_STEP_HZ: u32 = 5;

/// One `Left` (`dir < 0`) or `Right` / `Select` (`dir > 0`) step of the
/// frame-rate limit `hz` (KP-238, pure). The scale is Off (`0`), the
/// presets ([`FRAME_LIMIT_PRESETS_HZ`]), then Custom: from the last preset
/// a step right gives the next multiple of 5 above it. A value that is not
/// a preset (Custom, `30..=500`) steps by 5 on the grid of multiples of 5
/// and is clamped to `30..=500`, becoming a preset again when it lands on
/// one. The ends clamp (Off stays Off, 500 stays 500); an invalid `hz` is
/// treated as its clamped value.
pub fn step_frame_limit(hz: u32, dir: i32) -> u32 {
    let step = FRAME_LIMIT_CUSTOM_STEP_HZ;
    let hz = clamp_frame_limit(hz);
    if dir == 0 {
        return hz;
    }
    let up = dir > 0;
    if hz == 0 {
        return if up { FRAME_LIMIT_PRESETS_HZ[0] } else { 0 };
    }
    if let Some(i) = FRAME_LIMIT_PRESETS_HZ.iter().position(|p| *p == hz) {
        return match (up, i) {
            (false, 0) => 0,
            (false, i) => FRAME_LIMIT_PRESETS_HZ[i - 1],
            (true, i) if i + 1 < FRAME_LIMIT_PRESETS_HZ.len() => FRAME_LIMIT_PRESETS_HZ[i + 1],
            (true, _) => (hz / step + 1) * step,
        };
    }
    // Custom: the next multiple of 5 in the direction of the step.
    let next = if up {
        (hz / step + 1) * step
    } else {
        (hz - 1) / step * step
    };
    next.clamp(MIN_FRAME_LIMIT_HZ, MAX_FRAME_LIMIT_HZ)
}

/// A frame-rate limit as the menu stores it (KP-238): `0` stays off,
/// `1..=29` becomes 30 and anything above 500 becomes 500.
pub const fn clamp_frame_limit(hz: u32) -> u32 {
    if hz == 0 {
        0
    } else if hz < MIN_FRAME_LIMIT_HZ {
        MIN_FRAME_LIMIT_HZ
    } else if hz > MAX_FRAME_LIMIT_HZ {
        MAX_FRAME_LIMIT_HZ
    } else {
        hz
    }
}

/// A direct edit of one setting (from a slider, combo box or checkbox).
/// Values are clamped to the row's range when applied.
#[derive(Clone, Debug, PartialEq)]
pub enum SettingChange {
    /// Single vs. multi-monitor.
    DisplayMode(DisplayMode),
    /// Playfield monitor index.
    PlayfieldDisplay(u32),
    /// Backglass monitor (`None` = PiP).
    BackglassDisplay(Option<u32>),
    /// Score display monitor (`None` = PiP).
    ScoreDisplayMonitor(Option<u32>),
    /// Picture-in-picture on/off ([`AppConfig::show_pip`]).
    ShowPip(bool),
    /// Apply a render preset or return to automatic selection.
    RenderQuality(Option<pin_render::post::RenderQuality>),
    /// Backglass PiP corner.
    BackglassPipCorner(PipCorner),
    /// Backglass PiP width fraction.
    BackglassPipWidth(f32),
    /// Score PiP corner.
    ScorePipCorner(PipCorner),
    /// Score PiP width fraction.
    ScorePipWidth(f32),
    /// Global camera preset ([`AppConfig::camera_preset`]).
    CameraPreset(CameraPreset),
    /// The current table's camera override: `Some` sets
    /// `camera_overrides[<current table id>]`, `None` removes it. A no-op
    /// without a current table ([`MenuState::set_current_table`]), for an
    /// id that is not [`is_override_table_id`], and for a new entry while
    /// [`MAX_CAMERA_OVERRIDES`] exist.
    TableCameraPreset(Option<CameraPreset>),
    /// Custom camera distance (m).
    CameraDistance(f32),
    /// Custom camera height (m).
    CameraHeight(f32),
    /// Custom camera pitch (°).
    CameraPitch(f32),
    /// Custom camera field of view (°).
    CameraFov(f32),
    /// Custom camera lateral offset (m).
    CameraLateral(f32),
    /// DMD vs. LCD.
    ScoreDisplay(ScoreDisplayKind),
    /// Input profile id ([`AUTO_PROFILE`] or a known profile).
    InputProfile(String),
    /// Flipper staging mode.
    StagingMode(StagingMode),
    /// Dual-stage lower threshold (kept ≤ upper).
    DualStageLower(f32),
    /// Dual-stage upper threshold (kept ≥ lower).
    DualStageUpper(f32),
    /// Plunger deadzone.
    PlungerDeadzone(f32),
    /// Plunger rest tracking rate.
    PlungerRestTracking(f32),
    /// Plunger minimum release speed.
    PlungerReleaseMinSpeed(f32),
    /// Plunger release window, ms.
    PlungerReleaseWindow(u32),
    /// Nudge high-pass cut-off.
    NudgeHighPass(f32),
    /// Nudge gain.
    NudgeGain(f32),
    /// Nudge curve exponent.
    NudgeCurve(f32),
    /// Nudge deadzone.
    NudgeDeadzone(f32),
    /// Nudge max.
    NudgeMax(f32),
    /// Debug wireframe on/off.
    Wireframe(bool),
    /// Decoded-audio budget, MiB (clamped to 64..=8192).
    DecodedAudioBudget(u32),
    /// Menu scale factor (clamped to 0.5..=4; non-finite → the default).
    UiScale(f32),
    /// Ball trails on/off.
    TrailsEnabled(bool),
    /// Ball trail length, ms (clamped to 50..=1000).
    TrailsLength(u32),
    /// Ball trail opacity (clamped to 0..=1; non-finite → the default).
    TrailsOpacity(f32),
    /// Ball trail colour.
    TrailsColor(TrailsColor),
    /// Ball trail fade (clamped to 0..=1; non-finite → the default).
    TrailsFade(f32),
    /// Pause when the menu opens on/off (KP-223).
    PauseOnMenu(bool),
    /// Pause on focus loss or minimise on/off (KP-223).
    PauseOnFocusLoss(bool),
    /// Resume countdown, whole seconds (clamped to 0..=3; KP-223).
    ResumeCountdown(u8),
    /// VSync of the playfield (KP-238).
    Vsync(VsyncMode),
    /// Variable refresh rate on/off (KP-238).
    Vrr(bool),
    /// Frame-rate limit, Hz; `0` = off (clamped with
    /// [`clamp_frame_limit`]; KP-238).
    FrameLimit(u32),
    /// FPS counter on/off (KP-238).
    ShowFps(bool),
    /// Apply the layout suggested for the connected displays
    /// ([`MenuState::set_display_reports`]; #539 KP-242). Without reported
    /// displays a notice says so and nothing changes.
    CabinetSuggest,
    /// `[cabinet] layout`: a preset id (its transforms are applied) or
    /// `"custom"`; an unknown id is ignored.
    CabinetLayout(String),
    /// A role's rotation in degrees (0/90/180/270; other values ignored).
    CabinetRotation(SurfaceRole, u16),
    /// A role's mirror.
    CabinetMirror(SurfaceRole, bool),
    /// Playfield panel width, mm (0, or clamped to 50..=5000; below 50 is 0).
    CabinetPanelWidth(f32),
    /// Playfield panel height, mm (0, or clamped to 50..=5000; below 50 is 0).
    CabinetPanelHeight(f32),
    /// Eye point x, m (clamped to ±10).
    CabinetEyeX(f32),
    /// Eye point y, m (clamped to ±10).
    CabinetEyeY(f32),
    /// Eye point height, m (clamped to 0.05..=10).
    CabinetEyeZ(f32),
}

/// The role a cabinet rotation / mirror row edits.
pub fn cabinet_row_role(row: SettingRow) -> Option<SurfaceRole> {
    match row {
        SettingRow::CabinetPlayfieldRotation | SettingRow::CabinetPlayfieldMirror => {
            Some(SurfaceRole::Playfield)
        }
        SettingRow::CabinetBackglassRotation | SettingRow::CabinetBackglassMirror => {
            Some(SurfaceRole::Backglass)
        }
        SettingRow::CabinetScoreRotation | SettingRow::CabinetScoreMirror => {
            Some(SurfaceRole::Score)
        }
        _ => None,
    }
}

/// The colours the Trail colour row cycles through after the ball's own
/// tint, with their names: `(name, #RRGGBB bytes)`.
pub const TRAIL_PALETTE: [(&str, [u8; 3]); 8] = [
    ("White", [0xFF, 0xFF, 0xFF]),
    ("Red", [0xFF, 0x40, 0x40]),
    ("Orange", [0xFF, 0x9A, 0x2E]),
    ("Yellow", [0xFF, 0xE0, 0x40]),
    ("Green", [0x40, 0xFF, 0x70]),
    ("Cyan", [0x40, 0xE0, 0xFF]),
    ("Blue", [0x40, 0x80, 0xFF]),
    ("Magenta", [0xFF, 0x40, 0xD0]),
];

/// The choices of the Trail colour row, in cycle order: the ball's tint,
/// then [`TRAIL_PALETTE`].
pub fn trail_color_choices() -> [TrailsColor; 1 + TRAIL_PALETTE.len()] {
    std::array::from_fn(|i| match i.checked_sub(1) {
        None => TrailsColor::Ball,
        Some(k) => TrailsColor::Custom(TRAIL_PALETTE[k].1),
    })
}

/// The menu text of a trail colour: "Ball", a palette name, or `#RRGGBB`.
pub fn trail_color_label(c: TrailsColor) -> String {
    match c {
        TrailsColor::Ball => "Ball".to_owned(),
        TrailsColor::Custom(rgb) => TRAIL_PALETTE
            .iter()
            .find(|(_, p)| *p == rgb)
            .map_or_else(|| c.to_config_string(), |(name, _)| (*name).to_owned()),
    }
}

impl SettingChange {
    /// The change setting numeric `row` to `value` (`None` for a row that is
    /// not numeric). The value is clamped when applied.
    pub fn number(row: SettingRow, value: f64) -> Option<SettingChange> {
        let v = value as f32;
        Some(match row {
            SettingRow::BackglassPipWidth => SettingChange::BackglassPipWidth(v),
            SettingRow::ScorePipWidth => SettingChange::ScorePipWidth(v),
            SettingRow::CameraDistance => SettingChange::CameraDistance(v),
            SettingRow::CameraHeight => SettingChange::CameraHeight(v),
            SettingRow::CameraPitch => SettingChange::CameraPitch(v),
            SettingRow::CameraFov => SettingChange::CameraFov(v),
            SettingRow::CameraLateral => SettingChange::CameraLateral(v),
            SettingRow::DualStageLower => SettingChange::DualStageLower(v),
            SettingRow::DualStageUpper => SettingChange::DualStageUpper(v),
            SettingRow::PlungerDeadzone => SettingChange::PlungerDeadzone(v),
            SettingRow::PlungerRestTracking => SettingChange::PlungerRestTracking(v),
            SettingRow::PlungerReleaseMinSpeed => SettingChange::PlungerReleaseMinSpeed(v),
            SettingRow::PlungerReleaseWindow => {
                // Saturating float → int cast; NaN → 0 (clamped to 1 on apply).
                SettingChange::PlungerReleaseWindow(value.round() as u32)
            }
            SettingRow::NudgeHighPass => SettingChange::NudgeHighPass(v),
            SettingRow::NudgeGain => SettingChange::NudgeGain(v),
            SettingRow::NudgeCurve => SettingChange::NudgeCurve(v),
            SettingRow::NudgeDeadzone => SettingChange::NudgeDeadzone(v),
            SettingRow::NudgeMax => SettingChange::NudgeMax(v),
            SettingRow::UiScale => SettingChange::UiScale(v),
            SettingRow::DecodedAudioBudget => {
                // Saturating cast; NaN → 0 (clamped to the minimum on apply).
                SettingChange::DecodedAudioBudget(value.round() as u32)
            }
            // Saturating cast; NaN → 0 (clamped to the minimum on apply).
            SettingRow::TrailsLength => SettingChange::TrailsLength(value.round() as u32),
            SettingRow::TrailsOpacity => SettingChange::TrailsOpacity(v),
            SettingRow::TrailsFade => SettingChange::TrailsFade(v),
            SettingRow::ResumeCountdown => {
                // Saturating cast; NaN → 0 (clamped to 0..=3 on apply).
                SettingChange::ResumeCountdown(value.round() as u8)
            }
            SettingRow::CabinetPanelWidth => SettingChange::CabinetPanelWidth(v),
            SettingRow::CabinetPanelHeight => SettingChange::CabinetPanelHeight(v),
            SettingRow::CabinetEyeX => SettingChange::CabinetEyeX(v),
            SettingRow::CabinetEyeY => SettingChange::CabinetEyeY(v),
            SettingRow::CabinetEyeZ => SettingChange::CabinetEyeZ(v),
            _ => return None,
        })
    }
}

/// Everything that drives the menu.
#[derive(Clone, Debug, PartialEq)]
pub enum MenuInput {
    /// `Esc` / controller menu button: open or close.
    Toggle,
    /// Show the printed cards from the current table, or return to the menu.
    Apron,
    /// Focus up.
    Up,
    /// Focus down.
    Down,
    /// Previous panel (tab bar) / decrease the value (setting row).
    Left,
    /// Next panel (tab bar) / increase the value (setting row).
    Right,
    /// Activate the focused row: next panel, load table, cycle a choice, toggle.
    Select,
    /// Focus the tab bar, or close the menu from the tab bar.
    Back,
    /// Show a panel (tab click); focus goes to the tab bar.
    ShowPanel(Panel),
    /// Focus table `i` of the full table list (list click).
    FocusTable(usize),
    /// Focus row `r` of the shown panel (clamped; 0 = tab bar).
    FocusRow(usize),
    /// One-click load of table `i` of the full table list.
    LoadTable(usize),
    /// Browser filter text changed (case-insensitive substring of title,
    /// author or file name; empty = all).
    SetFilter(String),
    /// Direct setting edit.
    Set(SettingChange),
    /// Ask for a new directory scan: the Tables panel's Rescan button, or
    /// from the keyboard and controller [`MENU_RESCAN_SCANCODE`] /
    /// [`MENU_RESCAN_BUTTON`] while the menu is open (the platform's
    /// `EventForwarder` maps them, #246).
    Rescan,
}

/// What the menu asks the application to do. Drain with
/// [`MenuState::drain_commands`].
#[derive(Clone, Debug, PartialEq)]
pub enum UiCommand {
    /// The menu opened: cabinet inputs now drive the menu, and the game
    /// pauses when `[game] pause_on_menu` is on (KP-223,
    /// [`MenuController`](super::MenuController)).
    MenuOpened,
    /// The menu closed: the menu's pause reason clears (the game resumes
    /// unless another reason holds it).
    MenuClosed,
    /// Load this table bundle; report back with
    /// [`MenuState::report_load_result`].
    LoadTable(PathBuf),
    /// Settings changed: apply them and save `config.toml` (on the I/O
    /// worker). Consecutive changes are coalesced: at most one is pending,
    /// holding the latest settings.
    ConfigChanged(Box<AppConfig>),
    /// Emitted when the menu opens, just before [`UiCommand::MenuOpened`]:
    /// the cabinet buttons the simulation last saw pressed and the axes it
    /// last saw away from neutral (0.0), as tracked by
    /// [`MenuState::route_cabinet`] / [`MenuState::route_axis`]. The app
    /// must send the sim a release for each button and 0.0 for each axis,
    /// since while the menu is open the real releases go to the menu.
    /// Not emitted when nothing is held.
    ReleaseToSim {
        /// Buttons to release, in `CabinetInput::ALL` order.
        buttons: Vec<CabinetInput>,
        /// Axes to set to 0.0, in `CabinetAxis::ALL` order.
        axes: Vec<CabinetAxis>,
    },
    /// Scan the tables folder again (on the I/O worker) and pass the result
    /// to [`MenuState::set_tables`].
    Rescan,
}

/// Table switch lifecycle (see the module docs).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum TableLoadState {
    /// Nothing in progress.
    #[default]
    Idle,
    /// A [`UiCommand::LoadTable`] is pending in the command stream.
    LoadRequested(PathBuf),
    /// The consumer took the command and is loading.
    Loading(PathBuf),
    /// The load succeeded.
    Loaded(PathBuf),
    /// The load failed.
    Failed {
        /// The bundle.
        path: PathBuf,
        /// Why.
        error: String,
    },
}

impl TableLoadState {
    /// Whether a load is pending or running (new requests are refused).
    pub fn is_busy(&self) -> bool {
        matches!(
            self,
            TableLoadState::LoadRequested(_) | TableLoadState::Loading(_)
        )
    }
}

/// Why [`MenuState::request_load`] refused a request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LoadRefusal {
    /// Another load is pending or running (that one's path).
    Busy(PathBuf),
    /// The table is listed as broken (its validation error).
    Broken(String),
    /// No such table index.
    NoSuchTable(usize),
}

impl std::fmt::Display for LoadRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadRefusal::Busy(p) => write!(f, "busy loading {}", p.display()),
            LoadRefusal::Broken(e) => write!(f, "table is broken: {e}"),
            LoadRefusal::NoSuchTable(i) => write!(f, "no table #{i}"),
        }
    }
}

/// Where a cabinet input goes.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum InputRoute {
    /// Menu closed: forward to the simulation.
    Sim,
    /// Menu open: consumed by the menu (never forwarded).
    Menu,
}

/// The menu navigation a cabinet input means while the menu is open:
/// left/right flipper = up/down, left/right upper = left/right,
/// start/launch = select, action = back, tilt = nothing.
pub fn cabinet_menu_input(input: CabinetInput) -> Option<MenuInput> {
    match input {
        CabinetInput::LeftFlipper => Some(MenuInput::Up),
        CabinetInput::RightFlipper => Some(MenuInput::Down),
        CabinetInput::LeftUpper => Some(MenuInput::Left),
        CabinetInput::RightUpper => Some(MenuInput::Right),
        CabinetInput::Start | CabinetInput::Launch => Some(MenuInput::Select),
        CabinetInput::Action => Some(MenuInput::Back),
        CabinetInput::Tilt => None,
    }
}

/// Profile ids offered by default: [`AUTO_PROFILE`] then the built-ins
/// that [`keyboard_router`](super::keyboard_router) accepts (the input
/// profile setting picks the keyboard's profile; gamepads are always
/// auto-detected, so a gamepad-only profile is not offered, #246).
pub fn default_profile_choices() -> Vec<String> {
    std::iter::once(AUTO_PROFILE.to_owned())
        .chain(
            pin_input::builtin_profiles()
                .iter()
                .filter(|p| super::app::keyboard_router(&p.id).is_ok())
                .map(|p| p.id.clone()),
        )
        .collect()
}

/// The menu: open/closed, panel, focus, the scanned tables, the settings
/// being edited, the table-load lifecycle and the outgoing commands.
#[derive(Clone, Debug)]
pub struct MenuState {
    open: bool,
    pub(crate) reading_apron: bool,
    panel: Panel,
    /// Focused row per panel (0 = tab bar).
    focus: [usize; Panel::COUNT],
    tables: Vec<TableEntry>,
    filter: String,
    /// Indices into `tables` passing the filter.
    visible: Vec<usize>,
    config: AppConfig,
    automatic_quality: RenderQuality,
    pub(crate) aa_caps: AaCapabilities,
    profiles: Vec<String>,
    display_count: u32,
    load: TableLoadState,
    notice: Option<String>,
    commands: Vec<UiCommand>,
    monitor: InputMonitor,
    /// Buttons forwarded to the sim as pressed (bit = `CabinetInput::index`).
    sim_buttons: u8,
    /// Axes forwarded to the sim with a non-neutral value (bit = position in
    /// `CabinetAxis::ALL`).
    sim_axes: u8,
    /// Buttons whose latest press the open menu consumed and that were not
    /// released since (bit = `CabinetInput::index`).
    menu_buttons: u8,
    /// Id of the latest accepted load request (0 = none yet).
    load_id: u64,
    /// `meta.id` of the table being played (the per-table camera row).
    current_table: Option<String>,
    /// Why the playfield's present mode differs from the VSync setting
    /// (KP-238), shown beside the VSync row; set by the render thread.
    pacing_note: Option<String>,
    /// The connected displays with their reported physical sizes (#539
    /// KP-242: "Suggest layout" and the cabinet panel's display text).
    reports: Vec<DisplayReport>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(super) feedback: FeedbackInfo,
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
#[derive(Clone, Debug, Default)]
pub(super) struct FeedbackInfo {
    pub(super) map: FeedbackMap,
    pub(super) status: Option<FeedbackStatus>,
    pub(super) held: bool,
    pub(super) save_failed: bool,
    pub(super) unconfirmed: bool,
    pub(super) cleanup_warning: bool,
    pub(super) refused: bool,
    pub(super) edited: bool,
}

impl Default for MenuState {
    fn default() -> Self {
        MenuState::new(AppConfig::default())
    }
}

/// One step of `v` on the grid of multiples of `r.step` (anchored at 0, so
/// round defaults such as a 100 ms release window stay on it), clamped to the
/// range. A value off the grid snaps to the nearest grid point first.
fn step_value(v: f64, dir: i32, r: NumericRange) -> f64 {
    let steps = (v / r.step).round() + f64::from(dir.signum());
    (steps * r.step).clamp(r.min, r.max)
}

/// A panel side from the menu: below [`CabinetConfig::MIN_PANEL_MM`] is 0
/// ("reported / auto-fit"), otherwise whole millimetres.
fn panel_mm(v: f32) -> f32 {
    if v < CabinetConfig::MIN_PANEL_MM {
        0.0
    } else {
        v.round()
    }
}

fn cycle<T: Copy + PartialEq>(all: &[T], cur: T, dir: i32) -> T {
    let n = all.len() as i64;
    let i = all.iter().position(|x| *x == cur).unwrap_or(0) as i64;
    all[(i + i64::from(dir.signum())).rem_euclid(n) as usize]
}

impl MenuState {
    /// A closed menu on the table browser, editing `config` (sanitized like
    /// [`set_config`](Self::set_config)), with no tables
    /// (call [`set_tables`](Self::set_tables)), one monitor and the default
    /// profile choices.
    pub fn new(mut config: AppConfig) -> Self {
        config.sanitize(&mut Vec::new());
        MenuState {
            open: false,
            reading_apron: false,
            panel: Panel::Tables,
            focus: [0; Panel::COUNT],
            tables: Vec::new(),
            filter: String::new(),
            visible: Vec::new(),
            config,
            automatic_quality: RenderQuality::default(),
            aa_caps: AaCapabilities::from_sample_counts(&[2, 4, 8]),
            profiles: default_profile_choices(),
            display_count: 1,
            load: TableLoadState::Idle,
            notice: None,
            commands: Vec::new(),
            monitor: InputMonitor::new(),
            sim_buttons: 0,
            sim_axes: 0,
            menu_buttons: 0,
            load_id: 0,
            current_table: None,
            pacing_note: None,
            reports: Vec::new(),
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            feedback: FeedbackInfo::default(),
        }
    }

    /// Whether the menu is shown.
    pub fn is_open(&self) -> bool {
        self.open
    }

    /// The shown panel.
    pub fn panel(&self) -> Panel {
        self.panel
    }

    /// The focused row of the shown panel (0 = tab bar).
    pub fn focus(&self) -> usize {
        self.focus[self.panel.index()]
    }

    /// The rows of the display panel for the active camera: the custom
    /// camera exposes its tuning controls after the preset rows (see
    /// [`panels::display_rows`]). The table override stays in place as it
    /// cycles through Custom.
    pub fn display_rows(&self) -> &'static [SettingRow] {
        panels::display_rows(self.effective_camera())
    }

    fn clamp_display_focus(&mut self) {
        let count = self.display_rows().len();
        let row = &mut self.focus[Panel::Display.index()];
        *row = (*row).min(count);
    }

    /// Number of rows of the shown panel, tab bar included.
    pub fn row_count(&self) -> usize {
        1 + panels::panel_for(self.panel).row_count(self)
    }

    /// The setting row under the focus (display/input panels).
    pub fn focused_setting(&self) -> Option<SettingRow> {
        let row = self.focus().checked_sub(1)?;
        panels::panel_for(self.panel)
            .nav_rows(self)
            .get(row)
            .copied()
    }

    /// Index (into [`tables`](Self::tables)) of the focused table.
    pub fn focused_table(&self) -> Option<usize> {
        let row = self.focus[Panel::Tables.index()].checked_sub(1)?;
        self.visible.get(row).copied()
    }

    /// The player catalog, in scan order.
    pub fn tables(&self) -> &[TableEntry] {
        &self.tables
    }

    /// Indices into [`tables`](Self::tables) shown by the current filter.
    pub fn visible_tables(&self) -> &[usize] {
        &self.visible
    }

    /// The browser filter text.
    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// The settings being edited (always sanitized).
    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    /// The table-switch lifecycle state.
    pub fn load_state(&self) -> &TableLoadState {
        &self.load
    }

    /// The last refusal or hint shown at the bottom of the menu.
    pub fn notice(&self) -> Option<&str> {
        self.notice.as_deref()
    }

    /// Sets the table being played (`meta.id`; `None`: no table), whose
    /// camera override [`SettingRow::TableCameraPreset`] edits. Emits
    /// nothing.
    pub fn set_current_table(&mut self, id: Option<String>) {
        self.current_table = id;
        self.clamp_display_focus();
    }

    /// The table being played ([`set_current_table`](Self::set_current_table)).
    pub fn current_table(&self) -> Option<&str> {
        self.current_table.as_deref()
    }

    /// The camera preset in effect for the current table
    /// ([`AppConfig::camera_for`]; the global preset without a table).
    pub fn effective_camera(&self) -> CameraPreset {
        match &self.current_table {
            Some(id) => self.config.camera_for(id),
            None => self.config.camera_preset,
        }
    }

    /// The value text of `row` as the menu shows it
    /// ([`SettingRow::value_text_for`] with the current table).
    pub fn setting_text(&self, row: SettingRow) -> String {
        if let SettingRow::Quality(q) = row {
            let mut settings = self.quality_settings();
            if q == QualityRow::Aa {
                settings.post.aa = self.aa_caps.resolve(settings.post.aa).mode;
            }
            return q.text(settings);
        }
        let text = row.value_text_for(&self.config, self.current_table.as_deref());
        match (row, self.pacing_note.as_deref()) {
            (SettingRow::Vsync, Some(note)) => format!("{text} ({note})"),
            _ => text,
        }
    }

    /// Sets the reason the playfield's present mode differs from the VSync
    /// setting (KP-238; `None`: it does not), shown beside the VSync row
    /// ([`setting_text`](Self::setting_text)). The render thread sets it on
    /// the state it paints. Emits nothing.
    pub fn set_pacing_note(&mut self, note: Option<String>) {
        self.pacing_note = note;
    }

    /// The note of [`set_pacing_note`](Self::set_pacing_note).
    pub fn pacing_note(&self) -> Option<&str> {
        self.pacing_note.as_deref()
    }

    /// Applies a camera change ([`SettingChange::CameraPreset`] or
    /// [`SettingChange::TableCameraPreset`]) whether the menu is open or
    /// closed (camera keys work during play), emitting
    /// [`UiCommand::ConfigChanged`] when the settings changed. Returns
    /// `false` (and changes nothing) for any other change.
    pub fn set_camera(&mut self, change: SettingChange) -> bool {
        match change {
            SettingChange::CameraPreset(_) | SettingChange::TableCameraPreset(_) => {
                self.set(change);
                true
            }
            _ => false,
        }
    }

    /// Profile ids the input panel cycles through.
    pub fn profile_choices(&self) -> &[String] {
        &self.profiles
    }

    /// Number of monitors the display panel offers.
    pub fn display_count(&self) -> u32 {
        self.display_count
    }

    /// Live input readings for the input panel.
    pub fn monitor(&self) -> &InputMonitor {
        &self.monitor
    }

    /// Live input readings, for the app to update.
    pub fn monitor_mut(&mut self) -> &mut InputMonitor {
        &mut self.monitor
    }

    /// Pending commands (not drained).
    pub fn pending_commands(&self) -> &[UiCommand] {
        &self.commands
    }

    /// Takes the pending commands, oldest first. Taking a
    /// [`UiCommand::LoadTable`] moves `LoadRequested` to `Loading`.
    pub fn drain_commands(&mut self) -> Vec<UiCommand> {
        let cmds = std::mem::take(&mut self.commands);
        if let TableLoadState::LoadRequested(p) = &self.load
            && cmds
                .iter()
                .any(|c| matches!(c, UiCommand::LoadTable(q) if q == p))
        {
            self.load = TableLoadState::Loading(p.clone());
        }
        cmds
    }

    /// Replaces the table list (a scan result). The focused table is kept by
    /// path when it is still listed.
    pub fn set_tables(&mut self, mut tables: Vec<TableEntry>) {
        // Keep the shipped diagnostic available by path. Match the validated metadata
        // as well as the archive name so broken entries and custom tables stay visible.
        tables.retain(|entry| {
            !(entry.file_name == "greybox.pinbundle"
                && entry.info().is_some_and(|info| {
                    info.id == "greybox"
                        && info.name == "Grey Box"
                        && info.author == "Kilohertz Pinball"
                }))
        });
        let focused = self.focused_table().map(|i| self.tables[i].path.clone());
        self.tables = tables;
        self.refilter(focused.as_deref());
    }

    /// Sets the profile ids the input panel offers (e.g. built-ins plus user
    /// profiles). [`AUTO_PROFILE`] is always offered first.
    pub fn set_profile_choices(&mut self, ids: Vec<String>) {
        let mut v = vec![AUTO_PROFILE.to_owned()];
        for id in ids {
            if !v.contains(&id) {
                v.push(id);
            }
        }
        self.profiles = v;
    }

    /// Sets how many monitors exist (≥ 1). Monitor settings beyond the count
    /// are kept (the monitor may come back) but the panel only cycles through
    /// existing ones.
    pub fn set_display_count(&mut self, n: u32) {
        self.display_count = n.clamp(1, MAX_DISPLAY_INDEX + 1);
    }

    /// Sets the connected displays and their reported physical sizes (#539
    /// KP-242), and the monitor count ([`set_display_count`](Self::set_display_count))
    /// from them (at least 1). Emits nothing.
    pub fn set_display_reports(&mut self, reports: Vec<DisplayReport>) {
        self.reports = reports;
        self.set_display_count(self.reported_monitor_ids().len() as u32);
    }

    // A platform report carries the actual monitor key. Like the layout
    // suggestion, offer each reported index once, in report order.
    fn reported_monitor_ids(&self) -> Vec<u32> {
        let mut ids = Vec::new();
        for report in &self.reports {
            if let Ok(id) = u32::try_from(report.info.index)
                && id <= MAX_DISPLAY_INDEX
                && !ids.contains(&id)
            {
                ids.push(id);
            }
        }
        ids
    }

    fn monitor_choices(&self) -> Vec<u32> {
        let mut ids = self.reported_monitor_ids();
        if ids.is_empty() {
            // Legacy callers supply just a count, always at least one.
            ids.extend(0..self.display_count);
        }
        ids
    }

    /// The connected displays ([`set_display_reports`](Self::set_display_reports)).
    pub fn display_reports(&self) -> &[DisplayReport] {
        &self.reports
    }

    /// The reported physical size (mm) of the playfield monitor, if known.
    pub fn reported_playfield_mm(&self) -> Option<[f32; 2]> {
        let i = self.config.playfield_display as usize;
        self.reports
            .iter()
            .find(|r| r.info.index == i)
            .and_then(|r| r.physical_mm)
    }

    /// The layout "Suggest layout" would apply for the connected displays.
    pub fn suggested_layout(&self) -> Option<LayoutSuggestion> {
        suggest_layout(&self.reports)
    }

    /// Replaces the settings (e.g. after the app loaded `config.toml`).
    /// Emits nothing.
    pub fn set_config(&mut self, mut config: AppConfig) {
        config.sanitize(&mut Vec::new());
        self.config = config;
    }

    /// Opens the menu (no-op when open).
    pub fn open(&mut self) {
        if !self.open {
            self.open = true;
            self.acknowledge_load();
            if self.sim_buttons != 0 || self.sim_axes != 0 {
                let buttons = CabinetInput::ALL
                    .into_iter()
                    .filter(|i| self.sim_buttons & (1 << i.index()) != 0)
                    .collect();
                let axes = CabinetAxis::ALL
                    .into_iter()
                    .enumerate()
                    .filter(|(k, _)| self.sim_axes & (1 << k) != 0)
                    .map(|(_, a)| a)
                    .collect();
                self.sim_buttons = 0;
                self.sim_axes = 0;
                self.commands
                    .push(UiCommand::ReleaseToSim { buttons, axes });
            }
            self.commands.push(UiCommand::MenuOpened);
        }
    }

    /// Closes the menu (no-op when closed).
    pub fn close(&mut self) {
        if self.open {
            self.open = false;
            self.reading_apron = false;
            self.commands.push(UiCommand::MenuClosed);
        }
    }

    /// Routes a cabinet button event: while the menu is open it is consumed
    /// (a press becomes [`cabinet_menu_input`] navigation, a release does
    /// nothing) and must not reach the simulation; while closed it goes to
    /// the simulation untouched, and the menu remembers what the sim holds so
    /// that opening the menu releases it ([`UiCommand::ReleaseToSim`]).
    /// A button pressed while the menu was open and still held when it
    /// closes reaches the sim on its next press.
    pub fn route_cabinet(&mut self, input: CabinetInput, pressed: bool) -> InputRoute {
        let bit = 1u8 << input.index();
        if self.open && pressed {
            self.menu_buttons |= bit;
        } else {
            self.menu_buttons &= !bit;
        }
        if !self.open {
            if pressed {
                self.sim_buttons |= bit;
            } else {
                self.sim_buttons &= !bit;
            }
            return InputRoute::Sim;
        }
        if pressed && let Some(m) = cabinet_menu_input(input) {
            self.apply(m);
        }
        InputRoute::Menu
    }

    /// The held buttons whose press the menu consumed (bit =
    /// `CabinetInput::index`): the simulation must not get those presses.
    pub(crate) fn menu_buttons(&self) -> u8 {
        self.menu_buttons
    }

    /// Restores [`menu_buttons`](Self::menu_buttons) after synthetic resume
    /// events, which are not physical releases, went through
    /// [`route_cabinet`](Self::route_cabinet).
    pub(crate) fn set_menu_buttons(&mut self, buttons: u8) {
        self.menu_buttons = buttons;
    }

    /// Records that the simulation holds what `given` says, so that opening
    /// the menu releases it: a menu opened and closed while the game was
    /// held forgot it, although its releases never reached the simulation.
    pub(crate) fn note_sim_holds(&mut self, given: &SimInputs) {
        self.sim_buttons |= given.buttons;
        for (k, value) in given.axes.iter().enumerate() {
            if *value != 0.0 {
                self.sim_axes |= 1 << k;
            }
        }
    }

    /// Whether analog cabinet input (plunger, nudge, flipper axes) goes to
    /// the simulation: only while the menu is closed. (The live readings in
    /// the input panel still update through [`monitor_mut`](Self::monitor_mut).)
    pub fn forwards_to_sim(&self) -> bool {
        !self.open
    }

    /// Routes an analog axis value: to the sim while closed (remembering a
    /// non-neutral value, i.e. not 0.0, so that opening the menu sends the
    /// neutral value, [`UiCommand::ReleaseToSim`]); consumed while open.
    pub fn route_axis(&mut self, axis: CabinetAxis, value: f32) -> InputRoute {
        if self.open {
            return InputRoute::Menu;
        }
        let k = CabinetAxis::ALL
            .iter()
            .position(|a| *a == axis)
            .unwrap_or(0);
        if value != 0.0 {
            self.sim_axes |= 1 << k;
        } else {
            self.sim_axes &= !(1 << k);
        }
        InputRoute::Sim
    }

    /// Id of the pending or running load (each accepted request gets a new
    /// one), for [`report_load_result_for`](Self::report_load_result_for).
    pub fn pending_load_id(&self) -> Option<u64> {
        self.load.is_busy().then_some(self.load_id)
    }

    /// Like [`report_load_result`](Self::report_load_result), but only for
    /// the request `id`; a stale report (a cancelled or older request)
    /// returns `false` and changes nothing.
    pub fn report_load_result_for(&mut self, id: u64, result: Result<(), String>) -> bool {
        if self.pending_load_id() != Some(id) {
            return false;
        }
        self.report_load_result(result)
    }

    /// Abandons the pending or running load (e.g. the loader gave up or
    /// never answered): back to `Idle`, the undrained `LoadTable` command is
    /// dropped and later reports for it are rejected (by id) or ignored.
    /// Returns `false` when nothing was pending.
    pub fn cancel_load(&mut self) -> bool {
        let path = match &self.load {
            TableLoadState::LoadRequested(p) | TableLoadState::Loading(p) => p.clone(),
            _ => return false,
        };
        self.commands
            .retain(|c| !matches!(c, UiCommand::LoadTable(q) if *q == path));
        self.load = TableLoadState::Idle;
        self.load_id += 1;
        self.notice = Some(format!("Loading {} cancelled", path.display()));
        true
    }

    /// Requests a load of the bundle at `path` (the app may call this too,
    /// e.g. for [`AppConfig::last_table`] at start-up).
    pub fn request_load(&mut self, path: &Path) -> Result<(), LoadRefusal> {
        if let TableLoadState::LoadRequested(p) | TableLoadState::Loading(p) = &self.load {
            let r = LoadRefusal::Busy(p.clone());
            self.notice = Some(r.to_string());
            return Err(r);
        }
        self.load = TableLoadState::LoadRequested(path.to_path_buf());
        self.load_id += 1;
        self.notice = None;
        self.commands.push(UiCommand::LoadTable(path.to_path_buf()));
        Ok(())
    }

    /// Requests a load of table `index` of [`tables`](Self::tables).
    pub fn request_load_index(&mut self, index: usize) -> Result<(), LoadRefusal> {
        let Some(entry) = self.tables.get(index) else {
            return Err(LoadRefusal::NoSuchTable(index));
        };
        if let Some(e) = entry.error() {
            let r = LoadRefusal::Broken(e.to_owned());
            self.notice = Some(format!("{}: {r}", entry.title()));
            return Err(r);
        }
        let path = entry.path.clone();
        self.request_load(&path)
    }

    /// Reports the outcome of the pending load. Returns `false` (and changes
    /// nothing) when no load is pending or running. Success records
    /// [`AppConfig::last_table`] and closes the menu.
    pub fn report_load_result(&mut self, result: Result<(), String>) -> bool {
        let path = match &self.load {
            TableLoadState::LoadRequested(p) | TableLoadState::Loading(p) => p.clone(),
            _ => return false,
        };
        // A request reported before its command was drained: drop the command.
        self.commands
            .retain(|c| !matches!(c, UiCommand::LoadTable(q) if *q == path));
        match result {
            Ok(()) => {
                self.config.last_table = Some(path.clone());
                self.push_config_changed();
                self.load = TableLoadState::Loaded(path);
                self.notice = None;
                self.close();
            }
            Err(error) => {
                self.notice = Some(format!("Loading {} failed: {error}", path.display()));
                self.load = TableLoadState::Failed { path, error };
            }
        }
        true
    }

    /// `Loaded` / `Failed` → `Idle` (no-op otherwise).
    pub fn acknowledge_load(&mut self) {
        if matches!(
            self.load,
            TableLoadState::Loaded(_) | TableLoadState::Failed { .. }
        ) {
            self.load = TableLoadState::Idle;
        }
    }

    /// Applies one input. Inputs other than [`MenuInput::Toggle`] are ignored
    /// while the menu is closed.
    pub fn apply(&mut self, input: MenuInput) {
        if input == MenuInput::Toggle {
            if self.open {
                self.close();
            } else {
                self.open();
            }
            return;
        }
        if !self.open {
            return;
        }
        if self.reading_apron {
            if matches!(
                input,
                MenuInput::Back | MenuInput::Apron | MenuInput::Select
            ) {
                self.reading_apron = false;
            }
            return;
        }
        self.acknowledge_load();
        match input {
            MenuInput::Apron => self.reading_apron = true,
            MenuInput::Toggle => {}
            MenuInput::Up => self.move_focus(-1),
            MenuInput::Down => self.move_focus(1),
            MenuInput::Left => self.horizontal(-1),
            MenuInput::Right => self.horizontal(1),
            MenuInput::Select => self.select(),
            MenuInput::Back => {
                if self.focus() == 0 {
                    self.close();
                } else {
                    self.focus[self.panel.index()] = 0;
                }
            }
            MenuInput::ShowPanel(p) => {
                self.panel = p;
                self.focus[p.index()] = 0;
            }
            MenuInput::FocusTable(i) => {
                if let Some(row) = self.visible.iter().position(|v| *v == i) {
                    self.panel = Panel::Tables;
                    self.focus[Panel::Tables.index()] = row + 1;
                }
            }
            MenuInput::FocusRow(r) => {
                let n = self.row_count();
                self.focus[self.panel.index()] = r.min(n - 1);
            }
            MenuInput::LoadTable(i) => {
                let _ = self.request_load_index(i);
            }
            MenuInput::SetFilter(text) => {
                let focused = self.focused_table().map(|i| self.tables[i].path.clone());
                self.filter = text;
                self.refilter(focused.as_deref());
            }
            MenuInput::Set(change) => self.set(change),
            MenuInput::Rescan => self.commands.push(UiCommand::Rescan),
        }
    }

    /// Applies several inputs in order.
    pub fn apply_all(&mut self, inputs: impl IntoIterator<Item = MenuInput>) {
        for i in inputs {
            self.apply(i);
        }
    }

    fn move_focus(&mut self, d: i64) {
        let n = self.row_count() as i64;
        let f = &mut self.focus[self.panel.index()];
        *f = (*f as i64 + d).clamp(0, n - 1) as usize;
    }

    fn horizontal(&mut self, dir: i32) {
        if self.focus() == 0 {
            self.panel = if dir > 0 {
                self.panel.next()
            } else {
                self.panel.prev()
            };
            self.focus[self.panel.index()] = 0;
        } else if let Some(row) = self.focused_setting() {
            self.step(row, dir);
        }
    }

    fn select(&mut self) {
        if self.focus() == 0 {
            self.horizontal(1);
            return;
        }
        match self.panel {
            Panel::Tables => {
                if let Some(i) = self.focused_table() {
                    let _ = self.request_load_index(i);
                }
            }
            Panel::Display
            | Panel::Input
            | Panel::Game
            | Panel::Pacing
            | Panel::Graphics
            | Panel::Cabinet => {
                if let Some(row) = self.focused_setting()
                    && row.range().is_none()
                {
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    if row == SettingRow::FeedbackEnabled {
                        self.set_feedback(!self.config.cabinet.feedback_enabled);
                        return;
                    }
                    self.step(row, 1);
                }
            }
        }
    }

    fn refilter(&mut self, keep: Option<&Path>) {
        let needle = self.filter.trim().to_lowercase();
        self.visible = self
            .tables
            .iter()
            .enumerate()
            .filter(|(_, t)| {
                needle.is_empty()
                    || t.title().to_lowercase().contains(&needle)
                    || t.file_name.to_lowercase().contains(&needle)
                    || t.info()
                        .is_some_and(|i| i.author.to_lowercase().contains(&needle))
            })
            .map(|(i, _)| i)
            .collect();
        let f = &mut self.focus[Panel::Tables.index()];
        *f = match keep.and_then(|p| {
            self.visible
                .iter()
                .position(|i| self.tables[*i].path.as_path() == p)
        }) {
            Some(row) => row + 1,
            None => (*f).min(self.visible.len()),
        };
    }

    /// One `Left` (`dir < 0`) or `Right` / `Select` (`dir > 0`) step of `row`.
    fn step(&mut self, row: SettingRow, dir: i32) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        match row {
            SettingRow::FeedbackEnabled => return self.set_feedback(dir > 0),
            SettingRow::FeedbackOutput(channel) => return self.step_output(channel, dir),
            _ => {}
        }
        let c = &self.config;
        let secondary = |current| {
            let choices: Vec<_> = std::iter::once(None)
                .chain(self.monitor_choices().into_iter().map(Some))
                .collect();
            cycle(&choices, current, dir)
        };
        let change = if let Some(r) = row.range() {
            let cur = row.number(c).unwrap_or(r.min);
            let v = match row {
                // From "reported / auto-fit" (0) up: the reported size,
                // else the smallest valid size.
                SettingRow::CabinetPanelWidth | SettingRow::CabinetPanelHeight
                    if cur == 0.0 && dir > 0 =>
                {
                    let k = usize::from(row == SettingRow::CabinetPanelHeight);
                    self.reported_playfield_mm()
                        .map_or(f64::from(CabinetConfig::MIN_PANEL_MM), |mm| {
                            f64::from(mm[k]).round()
                        })
                }
                _ => step_value(cur, dir, r),
            };
            SettingChange::number(row, v)
        } else {
            match row {
                SettingRow::DisplayMode => Some(SettingChange::DisplayMode(cycle(
                    &[DisplayMode::Single, DisplayMode::Multi],
                    c.display_mode,
                    dir,
                ))),
                SettingRow::PlayfieldDisplay => {
                    let all = self.monitor_choices();
                    let cur = if all.contains(&c.playfield_display) {
                        c.playfield_display
                    } else {
                        all[all.len() - 1]
                    };
                    Some(SettingChange::PlayfieldDisplay(cycle(&all, cur, dir)))
                }
                SettingRow::BackglassDisplay => Some(SettingChange::BackglassDisplay(secondary(
                    c.backglass_display,
                ))),
                SettingRow::ScoreDisplayMonitor => Some(SettingChange::ScoreDisplayMonitor(
                    secondary(c.score_display_monitor),
                )),
                SettingRow::BackglassPipCorner => Some(SettingChange::BackglassPipCorner(cycle(
                    &PipCorner::ALL,
                    c.backglass_pip.corner,
                    dir,
                ))),
                SettingRow::ScorePipCorner => Some(SettingChange::ScorePipCorner(cycle(
                    &PipCorner::ALL,
                    c.score_pip.corner,
                    dir,
                ))),
                SettingRow::CameraPreset => Some(SettingChange::CameraPreset(cycle(
                    &CameraPreset::ALL,
                    c.camera_preset,
                    dir,
                ))),
                SettingRow::TableCameraPreset => {
                    // "Global" (no override), then the fourteen presets.
                    let choices: [Option<CameraPreset>; 15] =
                        std::array::from_fn(|i| i.checked_sub(1).map(|k| CameraPreset::ALL[k]));
                    let cur = self
                        .current_table
                        .as_deref()
                        .and_then(|id| c.camera_overrides.get(id).copied());
                    Some(SettingChange::TableCameraPreset(cycle(&choices, cur, dir)))
                }
                SettingRow::ScoreDisplay => Some(SettingChange::ScoreDisplay(cycle(
                    &[ScoreDisplayKind::Dmd, ScoreDisplayKind::Lcd],
                    c.score_display,
                    dir,
                ))),
                SettingRow::InputProfile => {
                    let len = self.profiles.len() as i64;
                    let i = self
                        .profiles
                        .iter()
                        .position(|p| *p == c.input_profile)
                        .map(|i| i as i64)
                        // An unlisted profile: Right goes to the first, Left to the last.
                        .unwrap_or(if dir > 0 { -1 } else { 0 });
                    let next = (i + i64::from(dir.signum())).rem_euclid(len) as usize;
                    Some(SettingChange::InputProfile(self.profiles[next].clone()))
                }
                SettingRow::StagingMode => Some(SettingChange::StagingMode(cycle(
                    &StagingMode::ALL,
                    c.staging_mode,
                    dir,
                ))),
                SettingRow::Wireframe => Some(SettingChange::Wireframe(!c.wireframe)),
                SettingRow::RenderQuality => {
                    let [minimum, low, medium, high, ultra] = RenderQuality::ALL.map(Some);
                    let custom = Some(RenderQuality::Custom(self.quality_settings()));
                    Some(SettingChange::RenderQuality(cycle(
                        &[None, minimum, low, medium, high, ultra, custom],
                        c.render_quality,
                        dir,
                    )))
                }
                SettingRow::Quality(q) => Some(q.step(self.quality_settings(), dir, &self.aa_caps)),
                SettingRow::ShowPip => Some(SettingChange::ShowPip(!c.show_pip)),
                SettingRow::TrailsEnabled => {
                    Some(SettingChange::TrailsEnabled(!c.graphics.trails.enabled))
                }
                SettingRow::TrailsColor => Some(SettingChange::TrailsColor(cycle(
                    &trail_color_choices(),
                    c.graphics.trails.color,
                    dir,
                ))),
                SettingRow::PauseOnMenu => Some(SettingChange::PauseOnMenu(!c.game.pause_on_menu)),
                SettingRow::PauseOnFocusLoss => {
                    Some(SettingChange::PauseOnFocusLoss(!c.game.pause_on_focus_loss))
                }
                SettingRow::Vsync => Some(SettingChange::Vsync(cycle(
                    &VsyncMode::ALL,
                    c.display_pacing.vsync,
                    dir,
                ))),
                SettingRow::Vrr => Some(SettingChange::Vrr(!c.display_pacing.vrr)),
                SettingRow::FrameLimit => Some(SettingChange::FrameLimit(step_frame_limit(
                    c.display_pacing.frame_limit_hz,
                    dir,
                ))),
                SettingRow::ShowFps => Some(SettingChange::ShowFps(!c.display_pacing.show_fps)),
                SettingRow::CabinetSuggest => Some(SettingChange::CabinetSuggest),
                SettingRow::CabinetLayout => {
                    let all = CabinetConfig::layout_choices();
                    let cur = all
                        .iter()
                        .copied()
                        .find(|id| *id == c.cabinet.layout)
                        .unwrap_or(CabinetConfig::CUSTOM_LAYOUT);
                    Some(SettingChange::CabinetLayout(
                        cycle(&all, cur, dir).to_owned(),
                    ))
                }
                SettingRow::CabinetPlayfieldRotation
                | SettingRow::CabinetBackglassRotation
                | SettingRow::CabinetScoreRotation => cabinet_row_role(row).map(|role| {
                    let next = cycle(&Rotation::ALL, c.cabinet.rotation(role), dir);
                    SettingChange::CabinetRotation(role, next.degrees())
                }),
                SettingRow::CabinetPlayfieldMirror
                | SettingRow::CabinetBackglassMirror
                | SettingRow::CabinetScoreMirror => cabinet_row_role(row)
                    .map(|role| SettingChange::CabinetMirror(role, !c.cabinet.mirror(role))),
                _ => None,
            }
        };
        if let Some(ch) = change {
            self.set(ch);
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn set_feedback(&mut self, on: bool) {
        let cabinet = &mut self.config.cabinet;
        self.feedback.refused = on
            && !parse_bindings(&cabinet.feedback_bindings)
                .is_some_and(|bindings| self.feedback.map.accepts(&bindings));
        if !self.feedback.refused && on != cabinet.feedback_enabled {
            cabinet.feedback_enabled = on;
            self.feedback.edited = true;
            self.push_config_changed();
        }
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn step_output(&mut self, channel: u8, dir: i32) {
        let cabinet = &mut self.config.cabinet;
        let Some(bindings) = parse_bindings(&cabinet.feedback_bindings) else {
            return;
        };
        let index = bindings.iter().position(|b| b.channel == channel);
        let current = index.map(|i| (bindings[i].element_type, bindings[i].number));
        let choices: Vec<_> = std::iter::once(None)
            .chain(
                self.feedback
                    .map
                    .keys
                    .iter()
                    .copied()
                    .filter(|key| {
                        !bindings
                            .iter()
                            .any(|b| b.channel != channel && *key == (b.element_type, b.number))
                    })
                    .map(Some),
            )
            .collect();
        // Never silently substitute another key for a stale assignment.
        let next = if choices.contains(&current) {
            cycle(&choices, current, dir)
        } else {
            None
        };
        if current == next {
            return;
        }
        let saved = &mut cabinet.feedback_bindings;
        if let Some((kind, number)) = next {
            let value = format!("{kind:?}{number}={channel}");
            if let Some(index) = index {
                saved[index] = value;
            } else {
                saved.push(value);
            }
        } else if let Some(index) = index {
            saved.remove(index);
        }
        cabinet.feedback_enabled = false;
        self.feedback.refused = false;
        self.feedback.edited = true;
        self.push_config_changed();
    }

    /// Applies a direct edit (clamped), emitting [`UiCommand::ConfigChanged`]
    /// when the settings actually changed.
    fn set(&mut self, change: SettingChange) {
        // Compared without the preserved unknown keys (`extra`), which an
        // edit never touches and which may hold a `nan` (never equal).
        let mut before = self.config.clone();
        before.extra = toml::Table::new();
        let c = &mut self.config;
        let clamp = |v: f32, row: SettingRow| -> f32 {
            let r = row.range().expect("numeric row");
            if v.is_finite() {
                v.clamp(r.min as f32, r.max as f32)
            } else {
                row.number(&AppConfig::default()).unwrap_or(r.min) as f32
            }
        };
        let monitor = |m: Option<u32>| m.filter(|i| *i <= MAX_DISPLAY_INDEX);
        match change {
            SettingChange::DisplayMode(m) => c.display_mode = m,
            SettingChange::PlayfieldDisplay(i) => {
                c.playfield_display = i.min(MAX_DISPLAY_INDEX);
            }
            SettingChange::BackglassDisplay(m) => c.backglass_display = monitor(m),
            SettingChange::ScoreDisplayMonitor(m) => c.score_display_monitor = monitor(m),
            SettingChange::BackglassPipCorner(k) => c.backglass_pip.corner = k,
            SettingChange::BackglassPipWidth(v) => {
                c.backglass_pip.width_fraction = clamp(v, SettingRow::BackglassPipWidth);
            }
            SettingChange::ScorePipCorner(k) => c.score_pip.corner = k,
            SettingChange::ScorePipWidth(v) => {
                c.score_pip.width_fraction = clamp(v, SettingRow::ScorePipWidth);
            }
            SettingChange::CameraPreset(p) => c.camera_preset = p,
            SettingChange::TableCameraPreset(p) => {
                if let Some(id) = self.current_table.as_deref()
                    && is_override_table_id(id)
                {
                    match p {
                        Some(p) => {
                            if !overrides::set(&mut c.camera_overrides, id, p, MAX_CAMERA_OVERRIDES)
                            {
                                self.notice = Some(format!(
                                    "at most {MAX_CAMERA_OVERRIDES} tables keep their own camera"
                                ));
                            }
                        }
                        None => {
                            overrides::clear(&mut c.camera_overrides, id);
                        }
                    }
                }
            }
            SettingChange::ScoreDisplay(k) => c.score_display = k,
            SettingChange::InputProfile(id) => {
                if self.profiles.contains(&id) {
                    c.input_profile = id;
                } else {
                    self.notice = Some(format!("unknown input profile {id:?}"));
                }
            }
            SettingChange::StagingMode(m) => c.staging_mode = m,
            SettingChange::DualStageLower(v) => {
                let v = clamp(v, SettingRow::DualStageLower);
                c.calibration.dual_stage_lower = v.min(c.calibration.dual_stage_upper);
            }
            SettingChange::DualStageUpper(v) => {
                let v = clamp(v, SettingRow::DualStageUpper);
                c.calibration.dual_stage_upper = v.max(c.calibration.dual_stage_lower);
            }
            SettingChange::PlungerDeadzone(v) => {
                c.calibration.plunger.deadzone = clamp(v, SettingRow::PlungerDeadzone);
            }
            SettingChange::PlungerRestTracking(v) => {
                c.calibration.plunger.rest_tracking_per_s =
                    clamp(v, SettingRow::PlungerRestTracking);
            }
            SettingChange::PlungerReleaseMinSpeed(v) => {
                c.calibration.plunger.release_min_speed =
                    clamp(v, SettingRow::PlungerReleaseMinSpeed);
            }
            SettingChange::PlungerReleaseWindow(ms) => {
                c.calibration.plunger.release_window_ms =
                    ms.clamp(1, pin_input::calibration::MAX_RELEASE_WINDOW_MS);
            }
            SettingChange::NudgeHighPass(v) => {
                c.calibration.nudge.high_pass_hz = clamp(v, SettingRow::NudgeHighPass);
            }
            SettingChange::NudgeGain(v) => {
                c.calibration.nudge.gain = clamp(v, SettingRow::NudgeGain)
            }
            SettingChange::NudgeCurve(v) => {
                c.calibration.nudge.curve_exponent = clamp(v, SettingRow::NudgeCurve);
            }
            SettingChange::NudgeDeadzone(v) => {
                c.calibration.nudge.deadzone = clamp(v, SettingRow::NudgeDeadzone);
            }
            SettingChange::NudgeMax(v) => c.calibration.nudge.max = clamp(v, SettingRow::NudgeMax),
            SettingChange::CameraDistance(v) => {
                c.camera_distance_m = clamp(v, SettingRow::CameraDistance)
            }
            SettingChange::CameraHeight(v) => {
                c.camera_height_m = clamp(v, SettingRow::CameraHeight)
            }
            SettingChange::CameraPitch(v) => c.camera_pitch_deg = clamp(v, SettingRow::CameraPitch),
            SettingChange::CameraFov(v) => c.camera_fov_deg = clamp(v, SettingRow::CameraFov),
            SettingChange::CameraLateral(v) => {
                c.camera_lateral_offset_m = clamp(v, SettingRow::CameraLateral)
            }
            SettingChange::Wireframe(on) => c.wireframe = on,
            SettingChange::RenderQuality(q) => c.render_quality = q,
            SettingChange::ShowPip(on) => c.show_pip = on,
            SettingChange::DecodedAudioBudget(mib) => {
                c.audio.decoded_budget_mib =
                    mib.clamp(MIN_DECODED_BUDGET_MIB, MAX_DECODED_BUDGET_MIB);
            }
            SettingChange::UiScale(v) => c.ui_scale = clamp(v, SettingRow::UiScale),
            SettingChange::TrailsEnabled(on) => c.graphics.trails.enabled = on,
            SettingChange::TrailsLength(ms) => {
                c.graphics.trails.length_ms = ms.clamp(TRAIL_LENGTH_MIN_MS, TRAIL_LENGTH_MAX_MS);
            }
            SettingChange::TrailsOpacity(v) => {
                c.graphics.trails.opacity = clamp(v, SettingRow::TrailsOpacity);
            }
            SettingChange::TrailsColor(k) => c.graphics.trails.color = k,
            SettingChange::TrailsFade(v) => {
                c.graphics.trails.fade = clamp(v, SettingRow::TrailsFade);
            }
            SettingChange::PauseOnMenu(on) => c.game.pause_on_menu = on,
            SettingChange::PauseOnFocusLoss(on) => c.game.pause_on_focus_loss = on,
            SettingChange::ResumeCountdown(s) => {
                c.game.resume_countdown_s =
                    s.min(crate::orchestrator::pause::MAX_RESUME_COUNTDOWN_S);
            }
            SettingChange::Vsync(m) => c.display_pacing.vsync = m,
            SettingChange::Vrr(on) => c.display_pacing.vrr = on,
            SettingChange::FrameLimit(hz) => {
                c.display_pacing.frame_limit_hz = clamp_frame_limit(hz)
            }
            SettingChange::ShowFps(on) => c.display_pacing.show_fps = on,
            SettingChange::CabinetSuggest => match suggest_layout(&self.reports) {
                Some(sug) => {
                    CabinetConfig::apply_suggestion(c, &sug);
                    self.notice = Some(format!(
                        "Layout \"{}\" applied; the monitors apply at the next start",
                        sug.preset.name
                    ));
                }
                None => self.notice = Some("no displays reported".to_owned()),
            },
            SettingChange::CabinetLayout(id) => c.cabinet.apply_preset(&id),
            SettingChange::CabinetRotation(role, deg) => {
                if let Some(rotation) = Rotation::from_degrees(deg) {
                    let mut t = c.cabinet.transform(role);
                    t.rotation = rotation;
                    c.cabinet.set_transform(role, t);
                }
            }
            SettingChange::CabinetMirror(role, on) => {
                let mut t = c.cabinet.transform(role);
                t.mirror = on;
                c.cabinet.set_transform(role, t);
            }
            SettingChange::CabinetPanelWidth(v) => {
                c.cabinet.panel_width_mm = panel_mm(clamp(v, SettingRow::CabinetPanelWidth));
            }
            SettingChange::CabinetPanelHeight(v) => {
                c.cabinet.panel_height_mm = panel_mm(clamp(v, SettingRow::CabinetPanelHeight));
            }
            SettingChange::CabinetEyeX(v) => c.cabinet.eye_x_m = clamp(v, SettingRow::CabinetEyeX),
            SettingChange::CabinetEyeY(v) => c.cabinet.eye_y_m = clamp(v, SettingRow::CabinetEyeY),
            SettingChange::CabinetEyeZ(v) => c.cabinet.eye_z_m = clamp(v, SettingRow::CabinetEyeZ),
        }
        let extra = std::mem::take(&mut self.config.extra);
        let changed = self.config != before;
        self.config.extra = extra;
        if changed {
            self.clamp_display_focus();
            self.push_config_changed();
        }
    }

    fn push_config_changed(&mut self) {
        self.commands
            .retain(|c| !matches!(c, UiCommand::ConfigChanged(_)));
        self.commands
            .push(UiCommand::ConfigChanged(Box::new(self.config.clone())));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::config::DEFAULT_UI_SCALE;

    fn greybox_entry(file: &str, id: &str, name: &str, author: &str) -> TableEntry {
        use crate::ui::{TableInfo, TableStatus};

        TableEntry {
            path: Path::new("tables").join(file),
            file_name: file.into(),
            status: TableStatus::Ready(TableInfo {
                id: id.into(),
                name: name.into(),
                author: author.into(),
                version: "1.0.0".into(),
                players_max: 1,
                features: Vec::new(),
                preview: None,
                preview_error: None,
                warning_count: 0,
            }),
        }
    }

    #[test]
    fn spec_4_4_only_the_packaged_diagnostic_is_hidden_from_the_catalog() {
        const FILE: &str = "greybox.pinbundle";
        const AUTHOR: &str = "Kilohertz Pinball";
        let stock = greybox_entry(FILE, "greybox", "Grey Box", AUTHOR);
        let mut broken = stock.clone();
        broken.status = crate::ui::TableStatus::Broken("invalid archive".into());
        let mut menu = MenuState::default();
        menu.set_tables(vec![stock.clone()]);
        assert!(menu.tables().is_empty());
        assert!(menu.visible_tables().is_empty());
        for entry in [
            greybox_entry("custom.pinbundle", "greybox", "Grey Box", AUTHOR),
            greybox_entry(FILE, "custom", "Grey Box", AUTHOR),
            greybox_entry(FILE, "greybox", "Custom", AUTHOR),
            greybox_entry(FILE, "greybox", "Grey Box", "Player"),
            broken,
        ] {
            menu.set_tables(vec![entry.clone()]);
            assert_eq!(menu.tables(), &[entry]);
        }
        menu.request_load(&stock.path).unwrap();
        assert_eq!(menu.drain_commands(), [UiCommand::LoadTable(stock.path)]);
    }

    #[test]
    fn spec_4_4_catalog_rescan_preserves_keyboard_selection_past_diagnostic() {
        let stock = greybox_entry(
            "greybox.pinbundle",
            "greybox",
            "Grey Box",
            "Kilohertz Pinball",
        );
        let custom = greybox_entry("my.pinbundle", "my", "My Table", "Player");
        let mut menu = MenuState::default();
        menu.set_tables(vec![stock.clone(), custom.clone()]);
        menu.apply(MenuInput::Toggle);
        menu.apply(MenuInput::ShowPanel(Panel::Tables));
        menu.apply(MenuInput::Down);
        assert_eq!(menu.focused_table(), Some(0));
        menu.set_tables(vec![
            greybox_entry("another.pinbundle", "another", "Another Table", "Player"),
            stock,
            custom.clone(),
        ]);
        assert_eq!(menu.focused_table(), Some(1));
        menu.drain_commands();
        menu.apply(MenuInput::Select);
        assert_eq!(menu.drain_commands(), [UiCommand::LoadTable(custom.path)]);
    }

    fn display_menu() -> MenuState {
        let mut m = MenuState::default();
        m.apply(MenuInput::Toggle);
        m.apply(MenuInput::ShowPanel(Panel::Display));
        m.drain_commands();
        m
    }

    /// #131: the `UiScale` row sits in the display
    /// panel right after `ScoreDisplay` and before the audio budget row
    /// (under its "Advanced" heading), which is followed only by the
    /// per-table camera row #101 appends.
    #[test]
    fn spec_4_4_ui_scale_row_placement() {
        let d = SettingRow::DISPLAY;
        let at = |r| d.iter().position(|x| *x == r).unwrap();
        assert_eq!(d.len(), 15);
        assert_eq!(
            at(SettingRow::RenderQuality),
            at(SettingRow::CameraPreset) + 1
        );
        assert_eq!(at(SettingRow::UiScale), at(SettingRow::ScoreDisplay) + 1);
        assert_eq!(
            at(SettingRow::DecodedAudioBudget),
            at(SettingRow::UiScale) + 1
        );
        assert_eq!(at(SettingRow::DecodedAudioBudget), d.len() - 2);
        assert_eq!(d.last(), Some(&SettingRow::TableCameraPreset));
        assert!(!SettingRow::INPUT.contains(&SettingRow::UiScale));
        assert_eq!(SettingRow::UiScale.label(), "UI scale");
        assert_eq!(
            SettingRow::UiScale.range(),
            Some(NumericRange {
                min: 0.5,
                max: 4.0,
                step: 0.25
            })
        );
        let mut c = AppConfig::default();
        assert_eq!(SettingRow::UiScale.number(&c), Some(1.0));
        assert_eq!(SettingRow::UiScale.value_text(&c), "1.00x");
        c.ui_scale = 2.5;
        assert_eq!(SettingRow::UiScale.number(&c), Some(2.5));
        assert_eq!(SettingRow::UiScale.value_text(&c), "2.50x");
    }

    /// #131: `SettingChange::UiScale` clamps to the
    /// row range and resets a non-finite value to the default.
    #[test]
    fn spec_4_4_ui_scale_change_clamps() {
        assert_eq!(
            SettingChange::number(SettingRow::UiScale, 1.5),
            Some(SettingChange::UiScale(1.5))
        );
        let mut m = display_menu();
        for (v, want) in [
            (3.0, 3.0),
            (100.0, 4.0),
            (0.1, 0.5),
            (-2.0, 0.5),
            (f32::INFINITY, DEFAULT_UI_SCALE),
            (f32::NAN, DEFAULT_UI_SCALE),
            (f32::NEG_INFINITY, DEFAULT_UI_SCALE),
        ] {
            m.apply(MenuInput::Set(SettingChange::UiScale(3.5)));
            m.apply(MenuInput::Set(SettingChange::UiScale(v)));
            assert_eq!(m.config().ui_scale, want, "{v}");
        }
    }

    /// #131: `Left` / `Right` on the row step by
    /// 0.25 inside 0.5..=4 and emit one coalesced `ConfigChanged` holding
    /// the latest scale.
    #[test]
    fn spec_4_4_ui_scale_steps_and_emits_config_changed() {
        let mut m = display_menu();
        let row = 1 + SettingRow::DISPLAY
            .iter()
            .position(|r| *r == SettingRow::UiScale)
            .unwrap();
        m.apply(MenuInput::FocusRow(row));
        assert_eq!(m.focused_setting(), Some(SettingRow::UiScale));
        m.apply(MenuInput::Right);
        assert_eq!(m.config().ui_scale, 1.25);
        m.apply(MenuInput::Right);
        assert_eq!(m.config().ui_scale, 1.5);
        m.apply(MenuInput::Left);
        assert_eq!(m.config().ui_scale, 1.25);
        let changed: Vec<_> = m
            .pending_commands()
            .iter()
            .filter_map(|c| match c {
                UiCommand::ConfigChanged(c) => Some(c.ui_scale),
                _ => None,
            })
            .collect();
        assert_eq!(changed, [1.25]);
        // Select does nothing on a numeric row.
        m.apply(MenuInput::Select);
        assert_eq!(m.config().ui_scale, 1.25);
        for _ in 0..20 {
            m.apply(MenuInput::Right);
        }
        assert_eq!(m.config().ui_scale, 4.0);
        m.drain_commands();
        m.apply(MenuInput::Right);
        assert!(m.pending_commands().is_empty(), "no change at the top");
        for _ in 0..20 {
            m.apply(MenuInput::Left);
        }
        assert_eq!(m.config().ui_scale, 0.5);
    }

    /// (input panel), #246 / PR #197 thread r4713880948: the
    /// input panel offers `auto` and exactly the built-in profiles
    /// `keyboard_router` accepts; the gamepad-only ones (which it rejects)
    /// are not offered.
    #[test]
    fn spec_4_4_profile_choices_are_the_keyboard_router_ones() {
        let m = MenuState::default();
        let want: Vec<String> = std::iter::once(AUTO_PROFILE.to_owned())
            .chain(
                pin_input::builtin_profiles()
                    .iter()
                    .filter(|p| crate::ui::keyboard_router(&p.id).is_ok())
                    .map(|p| p.id.clone()),
            )
            .collect();
        assert_eq!(m.profile_choices(), want.as_slice());
        assert_eq!(default_profile_choices(), want);
        assert_eq!(
            m.profile_choices(),
            ["auto", "generic_keyboard", "xarcade_keyboard"]
        );
        for id in m.profile_choices() {
            assert!(crate::ui::keyboard_router(id).is_ok(), "{id} is rejected");
        }
        for rejected in ["generic_gamepad", "xarcade_gamepad"] {
            assert!(crate::ui::keyboard_router(rejected).is_err());
            assert!(
                !m.profile_choices().iter().any(|c| c == rejected),
                "{rejected} is offered"
            );
        }
        // Cycling the row visits only the offered ids.
        let mut m = m;
        m.apply(MenuInput::Toggle);
        m.apply(MenuInput::ShowPanel(Panel::Input));
        m.apply(MenuInput::FocusRow(1));
        assert_eq!(m.focused_setting(), Some(SettingRow::InputProfile));
        let mut seen = Vec::new();
        for _ in 0..m.profile_choices().len() {
            m.apply(MenuInput::Right);
            seen.push(m.config().input_profile.clone());
        }
        seen.sort();
        let mut offered = m.profile_choices().to_vec();
        offered.sort();
        assert_eq!(seen, offered);
        // Choosing a gamepad-only id directly is refused with a notice.
        let before = m.config().input_profile.clone();
        m.apply(MenuInput::Set(SettingChange::InputProfile(
            "generic_gamepad".into(),
        )));
        assert_eq!(m.config().input_profile, before);
        assert!(m.notice().is_some());
    }

    /// #246 / PR #197 thread r4713880948: a gamepad-only (or
    /// unknown) id read from an existing config is kept as read, not
    /// rewritten or dropped; the app's existing fallback (the auto keyboard
    /// profile, `keyboard_router` rejecting the id) is unchanged; the input
    /// panel shows it until the player picks an offered profile (Right goes
    /// to the first offered one).
    #[test]
    fn spec_4_4_unsupported_profile_from_config_keeps_its_fallback() {
        for id in ["xarcade_gamepad", "no_such_profile"] {
            let cfg = AppConfig {
                input_profile: id.to_owned(),
                ..AppConfig::default()
            };
            let mut m = MenuState::new(cfg.clone());
            assert_eq!(m.config().input_profile, id, "kept as read");
            assert!(!m.profile_choices().iter().any(|c| c == id));
            assert!(crate::ui::keyboard_router(id).is_err(), "fallback to auto");
            m.set_config(cfg);
            assert_eq!(m.config().input_profile, id);
            m.apply(MenuInput::Toggle);
            m.apply(MenuInput::ShowPanel(Panel::Input));
            m.apply(MenuInput::FocusRow(1));
            // Navigation and other edits leave it alone.
            m.apply(MenuInput::Down);
            m.apply(MenuInput::Up);
            m.apply(MenuInput::Set(SettingChange::Wireframe(true)));
            assert_eq!(m.config().input_profile, id);
            assert_eq!(
                SettingRow::InputProfile.value_text(m.config()),
                id,
                "the panel shows the id read"
            );
            m.apply(MenuInput::Right);
            assert_eq!(m.config().input_profile, AUTO_PROFILE);
        }
    }

    /// #246 / PR #197 thread r4713880943 and KP-262. Rescan stays separate
    /// from menu toggle, camera and nudge controls. R is unbound in every
    /// shipped profile. Only the two gamepads share D-pad down with Tilt,
    /// which applies when the menu is closed.
    #[test]
    fn spec_4_4_rescan_inputs_only_share_dpad_down_with_tilt() {
        use pin_input::RawInput;
        assert!(is_menu_rescan_key(MENU_RESCAN_SCANCODE));
        assert!(is_menu_rescan_button(MENU_RESCAN_BUTTON));
        let keys: Vec<u32> = (0u32..512).filter(|&k| is_menu_rescan_key(k)).collect();
        assert_eq!(keys, [21], "only R (SDL_SCANCODE_R)");
        let buttons: Vec<GamepadButton> = GamepadButton::ALL
            .into_iter()
            .filter(|b| is_menu_rescan_button(*b))
            .collect();
        assert_eq!(buttons, [GamepadButton::DpadDown]);
        assert!(!is_menu_toggle_key(MENU_RESCAN_SCANCODE));
        assert!(!is_menu_toggle_button(MENU_RESCAN_BUTTON));
        // F1..F12 are SDL scancodes 58..=69; V = 25, B = 5.
        for camera in (58u32..=69).chain([25, 5]) {
            assert!(!is_menu_rescan_key(camera), "camera key {camera}");
        }
        for camera in [GamepadButton::DpadLeft, GamepadButton::DpadRight] {
            assert!(!is_menu_rescan_button(camera));
        }
        let mut dpad_down = Vec::new();
        for p in pin_input::builtin_profiles() {
            for &(raw, input) in &p.buttons {
                assert_ne!(raw, RawInput::Key(MENU_RESCAN_SCANCODE), "{}", p.id);
                if raw == RawInput::Button(MENU_RESCAN_BUTTON) {
                    dpad_down.push((p.id.as_str(), input));
                }
            }
            for &(raw, _) in &p.nudge_buttons {
                assert_ne!(raw, RawInput::Key(MENU_RESCAN_SCANCODE), "{}", p.id);
                assert_ne!(raw, RawInput::Button(MENU_RESCAN_BUTTON), "{}", p.id);
            }
        }
        dpad_down.sort_unstable();
        assert_eq!(
            dpad_down,
            [
                ("generic_gamepad", CabinetInput::Tilt),
                ("xarcade_gamepad", CabinetInput::Tilt),
            ]
        );
    }

    #[test]
    fn quality_row_cycles_and_round_trips() {
        let mut m = MenuState::new(AppConfig::default());
        let row = SettingRow::RenderQuality;
        assert_eq!(m.setting_text(row), "Automatic");
        for preset in pin_render::post::RenderQuality::ALL {
            m.step(row, 1);
            assert_eq!(m.setting_text(row), preset.label());
            let saved = toml::to_string(m.config()).unwrap();
            let result = AppConfig::from_toml_str(&saved);
            assert!(result.warnings.is_empty());
            assert_eq!(result.config.render_quality, Some(preset));
        }
        m.step(row, 1);
        assert_eq!(m.setting_text(row), "Custom");
        assert_eq!(m.quality_settings(), RenderQuality::Ultra.settings());
        m.step(row, 1);
        assert!(m.config().render_quality.is_none());
        m.step(row, -1);
        assert_eq!(m.setting_text(row), "Custom");
        assert_eq!(m.quality_settings(), RenderQuality::Medium.settings());
        m.step(row, -1);
        assert_eq!(m.config().render_quality, Some(RenderQuality::Ultra));
    }

    /// #115 KP-034: the "Picture-in-picture" row sits right
    /// before the backglass PiP corner in the display panel, reads Off by
    /// default and toggles like the wireframe row (Select, Left, Right, a
    /// direct edit), each change queuing one `ConfigChanged` (saved and
    /// published to the render thread, which applies it live).
    #[test]
    fn kp115_impl_show_pip_row_toggles() {
        let i = SettingRow::DISPLAY
            .iter()
            .position(|r| *r == SettingRow::ShowPip)
            .expect("in the display panel");
        assert_eq!(SettingRow::DISPLAY[i + 1], SettingRow::BackglassPipCorner);
        assert!(!SettingRow::INPUT.contains(&SettingRow::ShowPip));
        assert_eq!(SettingRow::ShowPip.label(), "Picture-in-picture");
        assert_eq!(SettingRow::ShowPip.range(), None);
        let mut m = display_menu();
        assert_eq!(m.setting_text(SettingRow::ShowPip), "Off");
        m.apply(MenuInput::FocusRow(i + 1));
        assert_eq!(m.focused_setting(), Some(SettingRow::ShowPip));
        m.drain_commands();
        m.apply(MenuInput::Select);
        assert!(m.config().show_pip);
        assert_eq!(m.setting_text(SettingRow::ShowPip), "On");
        m.apply(MenuInput::Right);
        assert!(!m.config().show_pip);
        m.apply(MenuInput::Left);
        assert!(m.config().show_pip);
        m.apply(MenuInput::Set(SettingChange::ShowPip(false)));
        assert!(!m.config().show_pip);
        let changed: Vec<bool> = m
            .drain_commands()
            .iter()
            .filter_map(|c| match c {
                UiCommand::ConfigChanged(c) => Some(c.show_pip),
                _ => None,
            })
            .collect();
        assert!(
            !changed.is_empty() && changed.last() == Some(&false),
            "{changed:?}"
        );
        m.apply(MenuInput::Set(SettingChange::ShowPip(false)));
        assert!(m.pending_commands().is_empty(), "no change, no command");
    }
}
