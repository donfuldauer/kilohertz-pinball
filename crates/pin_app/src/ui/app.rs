//! The menu in the running app (issue #84): `config.toml`
//! load and save, the `Esc` / controller-menu toggle, cabinet routing while
//! the menu is open, and the hand-off of the menu state to the render thread.
//!
//! GPU-free. [`MenuController`] wraps a [`MenuState`] and executes its
//! [`UiCommand`]s; the platform's
//! [`EventForwarder`](crate::platform::EventForwarder) owns one (set with
//! `EventForwarder::set_menu`) and calls [`MenuController::toggle`] for the
//! toggle key or button and [`MenuController::route`] for every cabinet
//! event, so the controller sits between the input router and the input ring.
//! Everything here runs on the main thread (never on the sim or render
//! thread, R4). Through a [`MenuShare`], the render thread receives menu
//! snapshots and reports its adapter's graphics options.

use super::config::{AUTO_PROFILE, AppConfig, ConfigLoad, ConfigWarning};
use super::menu::{InputRoute, MenuInput, MenuState, SettingChange, UiCommand};
use super::scan::{TableEntry, scan_tables};
#[cfg(any(target_os = "linux", target_os = "macos"))]
use crate::feedback::{CabinetFeedback, FeedbackMap, FeedbackStatus};
use crate::orchestrator::pause::{PauseReason, PauseState};
use crate::platform::InputRouter;
use pin_core::input::{InputEvent, InputEventKind};
use pin_render::post::{AaCapabilities, RenderQuality};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// The error a menu table load gets when the app does not switch tables: a
/// `--table` run (the table browser, KP-005, is enabled only without
/// `--table`, [`MenuController::set_browser_enabled`]). The load lifecycle
/// ends in `Failed` at once and never hangs in `Loading`.
pub const LOAD_NOT_WIRED: &str = "table switching from the menu arrives with the table browser";

/// SDL pref-path organisation name of the per-user data directory.
pub const PREF_ORG: &str = "kilohertz";
/// SDL pref-path application name of the per-user data directory.
pub const PREF_APP: &str = "pinball";

/// Most distinct save errors printed on stderr (later ones are still kept in
/// [`MenuController::last_save_error`]).
const MAX_REPORTED_ERRORS: usize = 16;

/// Most command-drain rounds per call (executing a command can queue more:
/// a failed load report, a close; the chain is short and finite).
const MAX_DRAIN_ROUNDS: usize = 8;

type QualityAdapter = (RenderQuality, AaCapabilities);

/// A latest-value slot that carries the menu state from the main thread to
/// the render thread (cheap to clone; every clone is the same slot).
///
/// The main thread [`publish`](Self::publish)es a clone of the
/// [`MenuState`] whenever the menu changed; the render thread
/// [`take`](Self::take)s it when it is newer than what it shows. The mutex
/// is held only to swap an `Option`; it is used by the main and render
/// threads only, never by the sim thread (R4).
///
/// It also carries the app's pause state (KP-223,
/// [`with_pause`](Self::with_pause)) to the render thread, whose menu
/// overlay draws the PAUSED banner and the resume countdown from it.
#[derive(Clone, Debug, Default)]
pub struct MenuShare {
    slot: Arc<Mutex<Option<MenuState>>>,
    // Reverse direction, updated only on GPU startup and device recovery.
    adapter: Arc<Mutex<Option<QualityAdapter>>>,
    pause: Option<Arc<PauseState>>,
}

impl MenuShare {
    /// An empty slot.
    #[must_use]
    pub fn new() -> MenuShare {
        MenuShare::default()
    }

    /// The same slot, also carrying `pause` to the render thread (KP-223).
    #[must_use]
    pub fn with_pause(mut self, pause: Arc<PauseState>) -> MenuShare {
        self.pause = Some(pause);
        self
    }

    /// The pause state carried with the menu ([`with_pause`](Self::with_pause)).
    #[must_use]
    pub fn pause(&self) -> Option<&Arc<PauseState>> {
        self.pause.as_ref()
    }

    pub(crate) fn publish_quality_adapter(&self, automatic: RenderQuality, caps: AaCapabilities) {
        *self.adapter.lock().unwrap_or_else(|e| e.into_inner()) = Some((automatic, caps));
    }

    /// Replaces the slot's content with a clone of `state` (an untaken older
    /// state is dropped: only the latest matters).
    pub fn publish(&self, state: &MenuState) {
        let copy = state.clone();
        let old = match self.slot.lock() {
            Ok(mut g) => g.replace(copy),
            Err(p) => p.into_inner().replace(copy),
        };
        // Dropped outside the lock.
        drop(old);
    }

    /// The state published since the last `take`, if any.
    pub fn take(&self) -> Option<MenuState> {
        match self.slot.lock() {
            Ok(mut g) => g.take(),
            Err(p) => p.into_inner().take(),
        }
    }
}

/// One of the settings the app already has a use for (issue #84 apply
/// list; the camera joined with #101).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum AppSetting {
    /// Single vs. multi-monitor and the monitor indices
    /// (`display_mode`, `playfield_display`, `backglass_display`,
    /// `score_display_monitor`).
    DisplayMode,
    /// Backglass and score PiP corner and width (`backglass_pip`,
    /// `score_pip`).
    PipPlacement,
    /// Whether the PiPs of displays shown on the 3D backbox are drawn
    /// (`show_pip`, #115 KP-034): the render thread re-filters every
    /// window's display routes live.
    ShowPip,
    /// Scene quality preset.
    RenderQuality,
    /// DMD vs. LCD score display (`score_display`).
    ScoreDisplay,
    /// Input profile (`input_profile`).
    InputProfile,
    /// Flipper staging override (`staging_mode`).
    StagingMode,
    /// Debug wireframe over the playfield (`wireframe`).
    Wireframe,
    /// The playfield camera (`camera_preset`, `camera_overrides`): the render thread switches
    /// presets live.
    CameraPreset,
    /// The pause settings (`[game] pause_on_menu`, `pause_on_focus_loss`,
    /// `resume_countdown_s`; KP-223): the main thread's pause state follows
    /// them at once.
    Pause,
    /// Frame pacing of the playfield (`[display_pacing] vsync`, `vrr`,
    /// `frame_limit_hz`, `show_fps`; KP-238): the render thread re-selects
    /// the playfield present mode, the frame-rate limit and the FPS counter
    /// at once.
    Pacing,
    /// The cabinet presentation (`[cabinet]`, #539 KP-242: rotations,
    /// mirrors, playfield panel size, eye point, layout label): the render
    /// thread's Cabinet camera and the backglass / score windows follow at
    /// once. (The monitors are [`AppSetting::DisplayMode`].)
    Cabinet,
}

/// When a changed [`AppSetting`] takes effect in the app.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ApplyTiming {
    /// At once, while the game runs.
    Live,
    /// When a table is next loaded (at start-up, or when the table browser
    /// swaps in a table, KP-005).
    NextTableLoad,
    /// At the next start of the app.
    NextStart,
    /// Stored and saved, but nothing in the app reads it yet.
    NoConsumer,
}

impl ApplyTiming {
    /// How the app reports it (`pin_app: config: <setting> changed; <this>`).
    #[must_use]
    pub const fn describe(self) -> &'static str {
        match self {
            ApplyTiming::Live => "applied now",
            ApplyTiming::NextTableLoad => "applies at the next table load",
            ApplyTiming::NextStart => "applies at the next start",
            ApplyTiming::NoConsumer => "saved; nothing in the app uses it yet",
        }
    }
}

impl AppSetting {
    /// Every setting, in menu order.
    pub const ALL: [AppSetting; 12] = [
        AppSetting::DisplayMode,
        AppSetting::PipPlacement,
        AppSetting::ShowPip,
        AppSetting::ScoreDisplay,
        AppSetting::InputProfile,
        AppSetting::StagingMode,
        AppSetting::Wireframe,
        AppSetting::CameraPreset,
        AppSetting::RenderQuality,
        AppSetting::Pause,
        AppSetting::Pacing,
        AppSetting::Cabinet,
    ];

    /// Name used on stderr.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            AppSetting::DisplayMode => "display mode",
            AppSetting::PipPlacement => "PiP placement",
            AppSetting::ShowPip => "picture-in-picture",
            AppSetting::RenderQuality => "render quality",
            AppSetting::ScoreDisplay => "score display",
            AppSetting::InputProfile => "input profile",
            AppSetting::StagingMode => "staging mode",
            AppSetting::Wireframe => "debug wireframe",
            AppSetting::CameraPreset => "camera preset",
            AppSetting::Pause => "pause settings",
            AppSetting::Pacing => "frame pacing",
            AppSetting::Cabinet => "cabinet layout",
        }
    }

    /// When a change takes effect (see [`MenuController`] for the reasons).
    #[must_use]
    pub const fn timing(self) -> ApplyTiming {
        match self {
            AppSetting::DisplayMode | AppSetting::PipPlacement => ApplyTiming::NextStart,
            AppSetting::InputProfile
            | AppSetting::CameraPreset
            | AppSetting::ShowPip
            | AppSetting::RenderQuality
            | AppSetting::Pause
            | AppSetting::Pacing
            | AppSetting::Cabinet => ApplyTiming::Live,
            AppSetting::Wireframe => ApplyTiming::NextTableLoad,
            AppSetting::ScoreDisplay | AppSetting::StagingMode => ApplyTiming::NoConsumer,
        }
    }

    /// Whether this setting differs between `old` and `new`.
    #[must_use]
    pub fn differs(self, old: &AppConfig, new: &AppConfig) -> bool {
        match self {
            AppSetting::DisplayMode => {
                old.display_mode != new.display_mode
                    || old.playfield_display != new.playfield_display
                    || old.backglass_display != new.backglass_display
                    || old.score_display_monitor != new.score_display_monitor
            }
            AppSetting::PipPlacement => {
                old.backglass_pip != new.backglass_pip || old.score_pip != new.score_pip
            }
            AppSetting::RenderQuality => old.render_quality != new.render_quality,
            AppSetting::ShowPip => old.show_pip != new.show_pip,
            AppSetting::ScoreDisplay => old.score_display != new.score_display,
            AppSetting::InputProfile => old.input_profile != new.input_profile,
            AppSetting::StagingMode => old.staging_mode != new.staging_mode,
            AppSetting::Wireframe => old.wireframe != new.wireframe,
            AppSetting::CameraPreset => {
                old.camera_preset != new.camera_preset
                    || old.camera_overrides != new.camera_overrides
                    || old.custom_camera() != new.custom_camera()
            }
            AppSetting::Cabinet => {
                let strip = |c: &AppConfig| super::config::CabinetConfig {
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    feedback_enabled: false,
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    feedback_bindings: Vec::new(),
                    extra: toml::Table::new(),
                    ..c.cabinet.clone()
                };
                strip(old) != strip(new)
            }
            AppSetting::Pause => {
                old.game.pause_on_menu != new.game.pause_on_menu
                    || old.game.pause_on_focus_loss != new.game.pause_on_focus_loss
                    || old.game.resume_countdown_s != new.game.resume_countdown_s
            }
            AppSetting::Pacing => {
                let (o, n) = (&old.display_pacing, &new.display_pacing);
                o.vsync != n.vsync
                    || o.vrr != n.vrr
                    || o.frame_limit_hz != n.frame_limit_hz
                    || o.show_fps != n.show_fps
            }
        }
    }
}

/// The listed settings that differ between `old` and `new`, in
/// [`AppSetting::ALL`] order.
#[must_use]
pub fn changed_settings(old: &AppConfig, new: &AppConfig) -> Vec<AppSetting> {
    AppSetting::ALL
        .into_iter()
        .filter(|s| s.differs(old, new))
        .collect()
}

/// The input router for `profile` (the `input_profile` setting): the
/// auto-detected keyboard profile for [`AUTO_PROFILE`], else the built-in
/// profile of that id when it binds keyboard keys.
///
/// # Errors
/// An unknown id, or a profile without keyboard bindings (a gamepad
/// profile): the message says why; the caller keeps the auto profile
/// ([`InputRouter::new`]). Gamepads are always auto-detected.
pub fn keyboard_router(profile: &str) -> Result<InputRouter, String> {
    if profile == AUTO_PROFILE {
        return Ok(InputRouter::new());
    }
    let Some(p) = pin_input::builtin_profiles()
        .iter()
        .find(|p| p.id == profile)
    else {
        return Err(format!(
            "input profile {profile:?} is unknown; the keyboard uses the auto-detected profile"
        ));
    };
    if !p
        .buttons
        .iter()
        .any(|(raw, _)| matches!(raw, pin_input::RawInput::Key(_)))
    {
        return Err(format!(
            "input profile {profile:?} binds no keyboard keys; the keyboard uses the \
             auto-detected profile"
        ));
    }
    Ok(InputRouter::with_keyboard_profile(p))
}

/// The `--config <path>` argument: `None` without the flag.
///
/// # Errors
/// The flag without a value, or with a value starting with `--` (an option,
/// not a path; `./--x` is a path).
pub fn config_path_arg(args: &[String]) -> Result<Option<PathBuf>, String> {
    let Some(i) = args.iter().position(|a| a == "--config") else {
        return Ok(None);
    };
    match args.get(i + 1) {
        Some(v) if !v.starts_with("--") => Ok(Some(PathBuf::from(v))),
        _ => Err("--config needs a path".to_owned()),
    }
}

/// Where `config.toml` lives without `--config`: `config.toml` in SDL's
/// per-user data directory (`SDL_GetPrefPath("kilohertz", "pinball")`,
/// which SDL creates), or `config.toml` in the current directory when SDL
/// cannot give one (with the reason, for one stderr line).
#[must_use]
pub fn default_config_path() -> (PathBuf, Option<String>) {
    match sdl3::filesystem::get_pref_path(PREF_ORG, PREF_APP) {
        Ok(dir) => (dir.join(super::config::CONFIG_FILE), None),
        Err(e) => (
            PathBuf::from(super::config::CONFIG_FILE),
            Some(format!(
                "no per-user data directory ({e}); using ./{}",
                super::config::CONFIG_FILE
            )),
        ),
    }
}

/// Settings compared without the preserved unknown keys (which may hold a
/// `nan`, never equal to itself, and which an edit never touches).
fn same_settings(a: &AppConfig, b: &AppConfig) -> bool {
    let strip = |c: &AppConfig| AppConfig {
        extra: toml::Table::new(),
        ..c.clone()
    };
    strip(a) == strip(b)
}

/// The Subphase 4.4 menu as the running app uses it.
///
/// It loads `config.toml` ([`load`](Self::load)), tracks the menu
/// ([`MenuState`]) and executes its commands inside [`toggle`](Self::toggle),
/// [`route`](Self::route) and [`apply`](Self::apply):
///
/// * [`UiCommand::ReleaseToSim`] becomes button releases and neutral axis
///   values stamped with the toggling event's own timestamp, so the
///   simulation applies them on the same tick as the `Esc` press;
/// * [`UiCommand::ConfigChanged`] saves `config.toml` atomically
///   ([`AppConfig::save`]) on the calling (main) thread unless the settings
///   equal the saved ones, and always keeps the change for
///   [`take_config_change`](Self::take_config_change);
/// * [`UiCommand::MenuOpened`] / [`UiCommand::MenuClosed`] set and clear
///   the menu's pause reason ([`PauseReason::Menu`]) of the app's pause
///   state ([`set_pause`](Self::set_pause), KP-223) when `[game]
///   pause_on_menu` is on (the default): the simulation, audio and scene
///   playback stop under the overlay. With the setting off the game keeps
///   running under the menu. A settings change re-applies the setting at
///   once (turning it off while the menu is open resumes), and the resume
///   countdown setting is handed to the pause state;
/// * [`UiCommand::LoadTable`]: with the table browser enabled
///   ([`set_browser_enabled`](Self::set_browser_enabled), a run without
///   `--table`) the request is kept for the app
///   ([`take_load_request`](Self::take_load_request)), which loads the table
///   off the main thread and reports with [`finish_load`](Self::finish_load);
///   otherwise it is answered with [`LOAD_NOT_WIRED`];
/// * [`UiCommand::Rescan`]: with the browser enabled it is kept for the app
///   ([`take_rescan_request`](Self::take_rescan_request); the app's I/O
///   worker scans and the result comes back through
///   [`set_tables`](Self::set_tables)); otherwise `tables_dir` is scanned
///   here when it is set.
///
/// # When each setting applies
///
/// | Setting | Applies | Why |
/// |---|---|---|
/// | display mode (and monitors) | next start | the windows and surfaces are planned and created once at start-up from [`AppConfig::topology_mode`] |
/// | PiP placement | next start | part of the same start-up topology plan (the PiP viewports are fixed per surface) |
/// | picture-in-picture (`show_pip`) | live | the render thread receives every menu change ([`MenuShare`]) and re-filters each window's display routes (`AppSurfaces::set_show_pip`); the PiP rectangles stay in the plan |
/// | render quality | live | the render thread applies the selected preset or custom values when it receives a new menu state |
/// | score display (DMD / LCD) | no consumer yet | the table's own `backglass.toml` picks the display kind; nothing in the app reads the preference |
/// | input profile | live | the main thread replaces the keyboard router ([`keyboard_router`]) after releasing everything the old one holds |
/// | staging mode | no consumer yet | the table loader does not apply a staging override yet |
/// | debug wireframe | next table load | it is a table-renderer option ORed into `TableRenderOptions::debug_overlay` when the renderer is built for a table (at start-up, and when the table browser swaps in a table) |
/// | camera preset (global and per table) | live | the main thread hands the effective preset of the current table to the render thread (`orchestrator::CameraShare`), whose camera rig blends to it |
/// | pause settings (`[game]`: pause on menu, pause on focus loss, resume countdown) | live | the main thread owns the pause state ([`PauseState`]): the menu reason follows `pause_on_menu` at once, the event forwarder re-evaluates the focus reason every pump, and the countdown applies from the next resume |
/// | cabinet layout (`[cabinet]`: rotations, mirrors, panel size, eye point; #539 KP-242) | live | the main thread hands the cabinet settings and the reported playfield panel size to the render thread (`orchestrator::CameraShare::set_cabinet`): the Cabinet camera and the backglass / score windows' transforms follow at once |
///
/// ([`AppSetting::timing`] states the same table in code.)
///
/// The plunger calibration (`[calibration.plunger]`) applies live, from the
/// next plunger reading. The nudge and dual-stage calibration have no
/// consumer yet.
#[derive(Debug)]
pub struct MenuController {
    path: PathBuf,
    menu: MenuState,
    /// The settings last written to (or read from) `path`.
    saved: AppConfig,
    /// The file at `path` exists but could not be read: the first save keeps
    /// it under a recovery name.
    unread: bool,
    change: Option<AppConfig>,
    saves: u64,
    last_save_error: Option<String>,
    reported_errors: Vec<String>,
    share: Option<MenuShare>,
    revision: u64,
    /// The table browser hands loads and rescans to the app (no `--table`).
    browser: bool,
    /// A load the app has not taken yet (browser enabled).
    load_request: Option<(u64, PathBuf)>,
    /// A rescan the app has not taken yet (browser enabled).
    rescan_request: bool,
    /// The app's pause state (KP-223; `None`: the menu pauses nothing).
    pause: Option<Arc<PauseState>>,
    // Main-thread only. A menu snapshot never owns or controls hardware.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    feedback_owner: std::sync::Weak<Mutex<CabinetFeedback>>,
}

impl MenuController {
    /// Loads `config_path` ([`AppConfig::load`]: a missing file gives the
    /// defaults and creates nothing) and builds a closed
    /// [`MenuState::new`] on it. Writes nothing (except the recovery copy
    /// `AppConfig::load` makes of a file it could not fully use). Returns
    /// the load warnings for the caller to print.
    pub fn load(config_path: impl Into<PathBuf>) -> (MenuController, Vec<ConfigWarning>) {
        let path = config_path.into();
        let load = AppConfig::load(&path);
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if feedback_consent::blocked(&path, load.config.cabinet.feedback_enabled) {
            let mut load = load;
            load.config.cabinet.feedback_enabled = false;
            let message = "USB consent unconfirmed. Enable again to retry.".to_owned();
            load.warnings.push(ConfigWarning::InvalidValue {
                key: "cabinet.feedback_enabled".to_owned(),
                message: message.clone(),
            });
            let (mut controller, warnings) = Self::from_load(path, load);
            controller.menu.feedback.unconfirmed = true;
            controller.last_save_error = Some(message);
            return (controller, warnings);
        }
        Self::from_load(path, load)
    }

    /// The controller of the settings `load` read from `path`.
    fn from_load(path: PathBuf, load: ConfigLoad) -> (MenuController, Vec<ConfigWarning>) {
        let ConfigLoad { config, warnings } = load;
        let unread = warnings
            .iter()
            .any(|w| matches!(w, ConfigWarning::Unreadable(_)));
        let menu = MenuState::new(config);
        let saved = menu.config().clone();
        (
            MenuController {
                path,
                menu,
                saved,
                unread,
                change: None,
                saves: 0,
                last_save_error: None,
                reported_errors: Vec::new(),
                share: None,
                revision: 0,
                browser: false,
                load_request: None,
                rescan_request: false,
                pause: None,
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                feedback_owner: std::sync::Weak::new(),
            },
            warnings,
        )
    }

    /// The app's menu: `config.toml` from `--config <path>`
    /// ([`config_path_arg`]) or else [`default_config_path`], loaded with
    /// [`load`](Self::load). The second value holds the stderr lines to
    /// print, one per note or load warning, each prefixed
    /// `pin_app: config: `.
    ///
    /// # Errors
    /// A bad `--config` argument.
    pub fn for_app(args: &[String]) -> Result<(MenuController, Vec<String>), String> {
        let mut lines = Vec::new();
        let path = match config_path_arg(args)? {
            Some(p) => p,
            None => {
                let (p, note) = default_config_path();
                lines.extend(note);
                p
            }
        };
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some(pair) = args.windows(2).find(|pair| pair[0] == "--latency-trace")
            && feedback_consent::reserved(&path, Path::new(&pair[1]))
        {
            return Err(
                "--latency-trace: destination reserved for USB consent recovery".to_owned(),
            );
        }
        let (menu, warnings) = MenuController::load(path);
        lines.extend(warnings.iter().map(ToString::to_string));
        for l in &mut lines {
            l.insert_str(0, "pin_app: config: ");
        }
        Ok((menu, lines))
    }

    /// The `config.toml` path.
    #[must_use]
    pub fn config_path(&self) -> &Path {
        &self.path
    }

    /// First window on a fresh desktop install. At landscape aspect the
    /// physical backbox shrinks the playable area, so show the score and
    /// translite in the right gutter beside the full-height player view.
    /// The choice is marked with [`AppConfig::auto_layout`], so a later
    /// start plans the same viewports again while the saved PiP placements
    /// are still the automatic ones for this display.
    /// Leave every other saved configuration (including explicit Standard)
    /// untouched. The initial choice alone causes no file write.
    #[must_use]
    pub fn first_playfield_plan(
        &mut self,
        displays: &[pin_render::topology::DisplayInfo],
    ) -> Option<pin_render::topology::TopologyPlan> {
        use pin_render::topology::{SurfaceRole, plan_topology};
        let fresh = matches!(self.path.try_exists(), Ok(false));
        if !(fresh || self.config().auto_layout)
            || self.config().display_mode != super::DisplayMode::Single
        {
            return None;
        }
        let mut c = self.config().clone();
        let screen = displays
            .iter()
            .find(|d| d.index == c.playfield_display as usize)?
            .bounds;
        if screen.w <= screen.h || screen.h < 64 {
            return None;
        }
        // Reserve a centred strip 0.78 window-heights wide for the
        // machine (the wide body's width plus perspective and margins).
        // Cap the displays in ultra-wide windows so the stack still fits.
        let w = screen.w as f32;
        let h = screen.h as f32;
        let pad = (screen.h / 48).max(1) as i32;
        let width = ((w - 0.78 * h) * 0.5 - pad as f32)
            .min(0.22 * w)
            .min(crate::platform::MAX_PIP_WIDTH_PER_HEIGHT * h);
        if width < 8. || width / w < super::config::MIN_PIP_WIDTH {
            return None;
        }
        let saved_pips = (c.backglass_pip, c.score_pip);
        let d = AppConfig::default();
        (c.backglass_pip, c.score_pip) = (d.backglass_pip, d.score_pip);
        c.score_pip.width_fraction = width / w;
        c.backglass_pip.width_fraction = width / w;
        if fresh {
            c.camera_preset = super::CameraPreset::ClosePlayfield;
            c.show_pip = true;
            c.auto_layout = true;
        } else if saved_pips != (c.backglass_pip, c.score_pip) {
            return None;
        }
        let mut plan = plan_topology(displays, &c.topology_mode()).ok()?;
        for (role, r) in &mut plan.windows[0].viewports {
            match role {
                SurfaceRole::Playfield => continue,
                SurfaceRole::Backglass => r.y += pad,
                SurfaceRole::Score => r.y -= pad,
            }
            r.x -= pad;
        }
        if fresh {
            self.menu.set_config(c);
            self.saved = self.config().clone();
        }
        Some(plan)
    }

    /// The menu state (read-only: painting and tests).
    #[must_use]
    pub fn menu(&self) -> &MenuState {
        &self.menu
    }

    /// The settings (`== menu().config()`).
    #[must_use]
    pub fn config(&self) -> &AppConfig {
        self.menu.config()
    }

    /// Whether the menu is open.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.menu.is_open()
    }

    /// How many monitors the display panel offers
    /// ([`MenuState::set_display_count`]).
    pub fn set_display_count(&mut self, n: u32) {
        self.menu.set_display_count(n);
        self.changed();
    }

    /// The connected displays and their reported physical sizes (#539
    /// KP-242; [`MenuState::set_display_reports`], which also sets the
    /// monitor count). Saves nothing; republishes the menu.
    pub fn set_display_reports(&mut self, reports: Vec<pin_render::topology::DisplayReport>) {
        self.menu.set_display_reports(reports);
        self.changed();
    }

    /// Retire this run's local worker synchronously before feedback saves
    /// and holds. The native host owns the controller. Neither the worker
    /// nor the sender uses this main-thread reference.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn set_feedback_owner(&mut self, owner: &Arc<Mutex<CabinetFeedback>>) {
        self.feedback_owner = Arc::downgrade(owner);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn retire_feedback(&self) {
        if let Some(owner) = self.feedback_owner.upgrade() {
            // Stop joins now. Any error stays latched for the host to report.
            let _ = owner.lock().unwrap_or_else(|e| e.into_inner()).stop();
        }
    }

    /// Publish just the current table choices and worker state. This does
    /// not edit, persist or authorize any preference or control the worker.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn set_feedback_context(
        &mut self,
        map: Option<&crate::dof::ResolvedDofMap>,
        status: FeedbackStatus,
    ) {
        let choices = FeedbackMap::new(map);
        let held = self.pause.as_ref().is_some_and(|pause| pause.is_held());
        let info = &mut self.menu.feedback;
        if info.map != choices || info.status != Some(status) || info.held != held {
            info.held = held;
            if info.map != choices {
                info.refused = false;
                info.map = choices;
            }
            info.status = Some(status);
            self.changed();
        }
    }

    /// The reported physical size (mm) of the playfield monitor
    /// ([`MenuState::reported_playfield_mm`]).
    #[must_use]
    pub fn reported_playfield_mm(&self) -> Option<[f32; 2]> {
        self.menu.reported_playfield_mm()
    }

    /// Sets the table being played (its `meta.id`; `None`: no table), whose
    /// per-table camera override the menu edits
    /// ([`MenuState::set_current_table`]). The app calls it at start-up and
    /// at every table swap. Saves nothing; republishes the menu.
    pub fn set_current_table(&mut self, id: Option<String>) {
        self.menu.set_current_table(id);
        self.changed();
    }

    /// The table being played ([`set_current_table`](Self::set_current_table)).
    #[must_use]
    pub fn current_table(&self) -> Option<&str> {
        self.menu.current_table()
    }

    /// The camera preset in effect for the current table
    /// ([`MenuState::effective_camera`]).
    #[must_use]
    pub fn effective_camera(&self) -> super::CameraPreset {
        self.menu.effective_camera()
    }

    /// Publishes the menu state into `share` now and after every visible
    /// change (the render thread paints from it).
    pub fn set_share(&mut self, share: MenuShare) {
        share.publish(&self.menu);
        self.share = Some(share);
    }

    /// Apply a newly reported GPU's capabilities before processing menu input.
    /// This changes available choices only, never the saved preference.
    pub fn refresh_quality_adapter(&mut self) {
        let Some(share) = &self.share else { return };
        let update = share
            .adapter
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some((automatic, caps)) = update {
            self.menu.set_quality_adapter(automatic, caps);
            self.changed();
        }
    }

    /// Connects the app's pause state (KP-223): from now on the menu sets
    /// and clears [`PauseReason::Menu`] as it opens and closes while
    /// `[game] pause_on_menu` is on, and hands `resume_countdown_s` to the
    /// state. Applies the current settings at once (an open menu pauses
    /// now).
    pub fn set_pause(&mut self, pause: Arc<PauseState>) {
        self.pause = Some(pause);
        self.apply_pause_settings();
    }

    /// The connected pause state ([`set_pause`](Self::set_pause)).
    #[must_use]
    pub fn pause(&self) -> Option<&Arc<PauseState>> {
        self.pause.as_ref()
    }

    /// Makes the pause state follow the menu and its settings: the menu
    /// reason is set exactly while the menu is open and `pause_on_menu` is
    /// on, and the countdown setting is copied (a countdown started by the
    /// menu closing runs from the event forwarder's next look).
    fn apply_pause_settings(&self) {
        if let Some(p) = &self.pause {
            let game = &self.menu.config().game;
            p.set_resume_countdown_s(game.resume_countdown_s);
            let on = self.menu.is_open() && game.pause_on_menu;
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if on && !p.has_reason(PauseReason::Menu) {
                self.retire_feedback();
            }
            p.set_reason(PauseReason::Menu, on);
        }
    }

    /// Counts the visible menu changes (opening, closing, navigation, edits).
    #[must_use]
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// `Esc` or the controller menu button was pressed (not a repeat);
    /// `ts_ns` is the SDL timestamp of that event. Opening pushes into
    /// `out`, in this order, `InputEvent::button(ts_ns, input, false)` for
    /// every cabinet button the simulation last saw pressed
    /// (`CabinetInput::ALL` order), then `InputEvent::axis(ts_ns, axis, 0.0)`
    /// for every axis it last saw away from 0.0 (`CabinetAxis::ALL` order).
    /// Closing pushes nothing. Pending commands are executed before
    /// returning.
    pub fn toggle(&mut self, ts_ns: u64, out: &mut impl FnMut(InputEvent)) {
        self.menu.apply(MenuInput::Toggle);
        self.execute(ts_ns, out);
        self.changed();
    }

    /// A cabinet event from the input router. Menu closed: passed to `out`
    /// unchanged (and remembered through [`MenuState::route_cabinet`] /
    /// [`MenuState::route_axis`], so opening can release it). Menu open:
    /// consumed (a button press navigates, [`cabinet_menu_input`](super::cabinet_menu_input));
    /// `out` is not called except for commands the navigation caused.
    /// Every event also updates the input panel's live readings.
    pub fn route(&mut self, ev: InputEvent, out: &mut impl FnMut(InputEvent)) {
        let route = match ev.kind {
            InputEventKind::Button { input, pressed } => {
                self.menu.monitor_mut().set_button(0, input, pressed);
                self.menu.route_cabinet(input, pressed)
            }
            InputEventKind::Axis { axis, value } => {
                self.menu.monitor_mut().set_axis(axis, value);
                self.menu.route_axis(axis, value)
            }
        };
        match route {
            InputRoute::Sim => out(ev),
            InputRoute::Menu => {
                self.execute(ev.timestamp_ns, out);
                self.changed();
            }
        }
    }

    /// Updates the input panel's plunger and nudge readings from the input
    /// router; an open menu is republished when they changed.
    pub(crate) fn set_live_readings(&mut self, router: &InputRouter) {
        let monitor = self.menu.monitor_mut();
        let before = (monitor.plunger(), monitor.nudge());
        let (raw, out, rest) = router.plunger_reading();
        monitor.set_plunger_raw(raw);
        monitor.set_plunger(out, rest);
        monitor.set_nudge(router.nudge_reading());
        if self.menu.is_open()
            && before != (self.menu.monitor().plunger(), self.menu.monitor().nudge())
        {
            self.changed();
        }
    }

    /// The menu state, for the event forwarder's resume.
    pub(crate) fn menu_state_mut(&mut self) -> &mut MenuState {
        &mut self.menu
    }

    /// Applies a menu input that did not come from a cabinet button (what
    /// the egui widgets produce; [`MenuInput::Toggle`] works like
    /// [`toggle`](Self::toggle)). `ts_ns` stamps any release it causes.
    ///
    /// A camera change ([`SettingChange::CameraPreset`],
    /// [`SettingChange::TableCameraPreset`], what the camera keys send) also
    /// applies while the menu is closed ([`MenuState::set_camera`]) and is
    /// saved like any edit; every other input is ignored while closed.
    pub fn apply(&mut self, input: MenuInput, ts_ns: u64, out: &mut impl FnMut(InputEvent)) {
        match input {
            MenuInput::Set(
                change @ (SettingChange::CameraPreset(_) | SettingChange::TableCameraPreset(_)),
            ) if !self.menu.is_open() => {
                self.menu.set_camera(change);
            }
            input => self.menu.apply(input),
        }
        self.execute(ts_ns, out);
        self.changed();
    }

    /// The latest changed settings since the previous call (`None` if
    /// nothing changed): what the app applies live. A change is returned
    /// even when saving it failed (it still applies to this run;
    /// [`last_save_error`](Self::last_save_error) says why it was not
    /// saved).
    pub fn take_config_change(&mut self) -> Option<AppConfig> {
        self.change.take()
    }

    /// Successful `config.toml` saves so far.
    #[must_use]
    pub fn saves(&self) -> u64 {
        self.saves
    }

    /// The error of the last save attempt, `None` when it succeeded or none
    /// was made. Each distinct error is also printed once on stderr.
    #[must_use]
    pub fn last_save_error(&self) -> Option<&str> {
        self.last_save_error.as_deref()
    }

    /// Enables (`true`, a run without `--table`) or disables the table
    /// browser hand-off (KP-005). Enabled, a menu load is kept for
    /// [`take_load_request`](Self::take_load_request) and stays `Loading`
    /// until [`finish_load`](Self::finish_load), and a rescan is kept for
    /// [`take_rescan_request`](Self::take_rescan_request). Disabled (the
    /// default), a load fails at once with [`LOAD_NOT_WIRED`] and a rescan
    /// scans `tables_dir` here when it is set.
    ///
    /// Disabling drops a queued rescan and completes a queued, untaken load
    /// with [`LOAD_NOT_WIRED`] (the menu shows `Failed` and is republished),
    /// so no request outlives the browser.
    pub fn set_browser_enabled(&mut self, on: bool) {
        self.browser = on;
        if !on {
            self.rescan_request = false;
            if let Some((id, _)) = self.load_request.take() {
                self.finish_load(id, Err(LOAD_NOT_WIRED.to_owned()));
            }
        }
    }

    /// The menu's table load request since the previous call, once: its id
    /// (`menu().pending_load_id()`) and the bundle path. The menu stays in
    /// `Loading` until [`finish_load`](Self::finish_load) reports the
    /// outcome. Always `None` while the browser is disabled.
    pub fn take_load_request(&mut self) -> Option<(u64, PathBuf)> {
        self.load_request.take()
    }

    /// Whether the menu asked for a rescan since the previous call (once
    /// per request batch). Always `false` while the browser is disabled.
    pub fn take_rescan_request(&mut self) -> bool {
        std::mem::take(&mut self.rescan_request)
    }

    /// Reports the outcome of load `id` ([`MenuState::report_load_result_for`]):
    /// `Ok` enters `Loaded`, records [`AppConfig::last_table`] (saved to
    /// `config.toml` like any other change) and closes the menu; `Err`
    /// enters `Failed` with the error shown in the menu. A stale `id` (not
    /// the pending load) changes nothing. The menu is republished to its
    /// [`MenuShare`].
    pub fn finish_load(&mut self, id: u64, result: Result<(), String>) {
        if self.load_request.as_ref().is_some_and(|(r, _)| *r == id) {
            self.load_request = None;
        }
        if self.menu.report_load_result_for(id, result) {
            // Closing releases nothing (only opening does): no input event
            // can be produced here.
            self.execute(0, &mut |_| {});
        }
        self.changed();
    }

    /// Replaces the browser's table list (a scan result,
    /// [`MenuState::set_tables`]) and republishes the menu to its
    /// [`MenuShare`].
    pub fn set_tables(&mut self, tables: Vec<TableEntry>) {
        self.menu.set_tables(tables);
        self.changed();
    }

    fn changed(&mut self) {
        self.revision += 1;
        if let Some(s) = &self.share {
            s.publish(&self.menu);
        }
    }

    /// Executes the menu's pending commands.
    fn execute(&mut self, ts_ns: u64, out: &mut impl FnMut(InputEvent)) {
        for _ in 0..MAX_DRAIN_ROUNDS {
            if self.menu.pending_commands().is_empty() {
                return;
            }
            for cmd in self.menu.drain_commands() {
                match cmd {
                    UiCommand::ReleaseToSim { buttons, axes } => {
                        for input in buttons {
                            out(InputEvent::button(ts_ns, input, false));
                        }
                        for axis in axes {
                            out(InputEvent::axis(ts_ns, axis, 0.0));
                        }
                    }
                    UiCommand::ConfigChanged(cfg) => {
                        self.persist(*cfg);
                        // A pause setting applies live (KP-223).
                        self.apply_pause_settings();
                    }
                    // KP-223: the menu pauses the game while `pause_on_menu`
                    // is on (it no longer keeps running under the overlay).
                    UiCommand::MenuOpened | UiCommand::MenuClosed => {
                        self.apply_pause_settings();
                    }
                    UiCommand::LoadTable(path) => {
                        if let Some(id) = self.menu.pending_load_id() {
                            if self.browser {
                                self.load_request = Some((id, path));
                            } else {
                                self.menu
                                    .report_load_result_for(id, Err(LOAD_NOT_WIRED.to_owned()));
                            }
                        }
                    }
                    UiCommand::Rescan if self.browser => self.rescan_request = true,
                    UiCommand::Rescan => {
                        if let Some(dir) = self.menu.config().tables_dir.clone() {
                            self.menu.set_tables(scan_tables(&dir));
                        }
                    }
                }
            }
        }
    }

    /// Keeps `cfg` for [`take_config_change`](Self::take_config_change)
    /// (always: after a failed save the app may run settings other than the
    /// saved ones, so a revert to them is a change too) and saves it unless
    /// it equals the saved settings, in which case the file already matches
    /// and any earlier save error no longer applies. A file the load could
    /// not read is set aside first, not overwritten.
    fn persist(&mut self, cfg: AppConfig) {
        self.persist_with(cfg, AppConfig::save_keeping_unread);
    }

    fn persist_with(
        &mut self,
        cfg: AppConfig,
        write: impl FnOnce(&AppConfig, &Path, &mut bool) -> std::io::Result<()>,
    ) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let (edited, enabling, uncertain) = {
            let edited = std::mem::take(&mut self.menu.feedback.edited);
            if edited {
                self.retire_feedback();
            }
            (
                edited,
                edited && cfg.cabinet.feedback_enabled,
                self.menu.feedback.save_failed || self.menu.feedback.unconfirmed,
            )
        };
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let (enabling, uncertain) = (false, false);
        // Renewed enable must succeed even after a failed disable left an
        // identical preference on disk.
        if !enabling && !uncertain && same_settings(&cfg, &self.saved) {
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            {
                self.menu.feedback.save_failed = false;
            }
            self.last_save_error = None;
            self.change = Some(cfg);
            return;
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let result = if enabling {
            feedback_consent::save(&cfg, &self.path, &mut self.unread, write)
        } else {
            write(&cfg, &self.path, &mut self.unread).map(|()| None)
        };
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let result = write(&cfg, &self.path, &mut self.unread).map(|()| None::<std::io::Error>);
        match result {
            Ok(cleanup) => {
                self.saves += 1;
                self.saved = cfg.clone();
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                {
                    let info = &mut self.menu.feedback;
                    info.save_failed = false;
                    if enabling {
                        info.unconfirmed = false;
                        info.cleanup_warning = cleanup.is_some();
                    } else if !cfg.cabinet.feedback_enabled {
                        info.cleanup_warning = false;
                    }
                }
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                let keep_warning =
                    self.menu.feedback.unconfirmed || self.menu.feedback.cleanup_warning;
                #[cfg(not(any(target_os = "linux", target_os = "macos")))]
                let keep_warning = false;
                if let Some(e) = cleanup {
                    self.save_warning(format!(
                        "USB consent saved, marker cleanup durability uncertain: {e}"
                    ));
                } else if !keep_warning {
                    self.last_save_error = None;
                }
            }
            Err(e) => {
                self.save_warning(format!("saving {}: {e}", self.path.display()));
                #[cfg(any(target_os = "linux", target_os = "macos"))]
                {
                    self.menu.feedback.save_failed |= edited;
                    if enabling {
                        self.menu.feedback.unconfirmed = true;
                        self.menu.feedback.cleanup_warning = false;
                        let mut off = cfg;
                        off.cabinet.feedback_enabled = false;
                        self.menu.set_config(off.clone());
                        self.change = Some(off);
                        return;
                    }
                }
            }
        }
        self.change = Some(cfg);
    }

    fn save_warning(&mut self, text: String) {
        if !self.reported_errors.contains(&text) {
            eprintln!("pin_app: config: {text}");
            if self.reported_errors.len() < MAX_REPORTED_ERRORS {
                self.reported_errors.push(text.clone());
            }
        }
        self.last_save_error = Some(text);
    }
}

/// A negative interlock only. The shared writer can report an error
/// *after* publishing the new bytes. Keep this separate, durable veto
/// until an explicitly authorized write to this target has committed.
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod feedback_consent {
    use super::{AppConfig, Path, PathBuf};
    use crate::ui::config::{CabinetConfig, MAX_CONFIG_BYTES};
    use std::fs::{self, File, Metadata, OpenOptions};
    use std::io::{self, Read, Write};
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};

    fn invalid() -> io::Error {
        io::Error::other("cannot verify the USB feedback consent marker")
    }

    fn paths(path: &Path) -> io::Result<(PathBuf, PathBuf)> {
        let target = CabinetConfig::feedback_target(path)?;
        let mut name = std::ffi::OsString::from(".");
        name.push(target.file_name().ok_or_else(invalid)?);
        name.push(".kp245-pending");
        let marker = target.with_file_name(name);
        Ok((target, marker))
    }

    // No startup mutation. An occupied name (even a dangling symlink)
    // always vetoes. If we cannot check, never use enabled bytes.
    pub(super) fn blocked(path: &Path, enabled: bool) -> bool {
        match paths(path).and_then(|(_, marker)| fs::symlink_metadata(marker)) {
            Ok(_) => true,
            Err(e) => enabled && e.kind() != io::ErrorKind::NotFound,
        }
    }

    pub(super) fn reserved(path: &Path, dest: &Path) -> bool {
        let Ok((_, marker)) = paths(path) else {
            return false;
        };
        if let (Ok(a), Ok(b)) = (fs::metadata(&marker), fs::metadata(dest))
            && same(&a, &b)
        {
            return true;
        }
        let parent = |p: &Path| {
            fs::metadata(
                p.parent()
                    .filter(|p| !p.as_os_str().is_empty())
                    .unwrap_or(Path::new(".")),
            )
        };
        marker == dest
            || (matches!((marker.file_name(), dest.file_name()), (Some(a), Some(b)) if a.eq_ignore_ascii_case(b))
                && matches!((parent(&marker), parent(dest)), (Ok(a), Ok(b)) if same(&a, &b)))
    }

    fn same(a: &Metadata, b: &Metadata) -> bool {
        (a.dev(), a.ino()) == (b.dev(), b.ino())
    }

    fn private_file(m: &Metadata, directory: &Metadata) -> bool {
        m.is_file() && m.nlink() == 1 && m.mode() & 0o7777 == 0o600 && m.uid() == directory.uid()
    }

    fn verify(marker: &Path, file: &File, directory: &Metadata) -> io::Result<()> {
        let m = fs::symlink_metadata(marker)?;
        if !private_file(&m, directory) || !same(&m, &file.metadata()?) {
            return Err(invalid());
        }
        Ok(())
    }

    /// Exclusive creation or conservative recovery of our own abandoned
    /// veto. Reject a live writer, non-regular file, link or unknown data.
    /// Never truncate an existing file, including one with a damaged tag.
    fn reserve(marker: &Path, directory: &Metadata) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options
            .read(true)
            .write(true)
            .mode(0o600)
            .custom_flags(sdl3::libc::O_NOFOLLOW | sdl3::libc::O_NONBLOCK);
        let (mut file, fresh) = match options.create_new(true).open(marker) {
            Ok(file) => (file, true),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let old = fs::symlink_metadata(marker)?;
                if !private_file(&old, directory) {
                    return Err(invalid());
                }
                let file = options.create_new(false).open(marker)?;
                if !same(&old, &file.metadata()?) {
                    return Err(invalid());
                }
                (file, false)
            }
            Err(e) => return Err(e),
        };
        file.try_lock()?;
        verify(marker, &file, directory)?;
        let m = file.metadata()?;
        let tag = format!(
            "Kilohertz USB feedback pending v1 {} {}\n",
            m.dev(),
            m.ino()
        );
        if fresh {
            file.write_all(tag.as_bytes())?;
        } else {
            let mut contents = Vec::new();
            Read::by_ref(&mut file)
                .take(tag.len() as u64 + 1)
                .read_to_end(&mut contents)?;
            if contents != tag.as_bytes() {
                return Err(invalid());
            }
        }
        file.sync_all()?;
        Ok(file)
    }

    // The only commit point is removal of our verified veto AFTER the
    // config is durable. Uncertainty syncing that removal is a cleanup
    // warning. A veto that reappears on restart will still block consent.
    pub(super) fn save(
        cfg: &AppConfig,
        path: &Path,
        unread: &mut bool,
        write: impl FnOnce(&AppConfig, &Path, &mut bool) -> io::Result<()>,
    ) -> io::Result<Option<io::Error>> {
        let (target, marker) = paths(path)?;
        let parent = target
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(Path::new("."));
        let dir = OpenOptions::new()
            .read(true)
            .custom_flags(sdl3::libc::O_DIRECTORY)
            .open(parent)?;
        let directory = dir.metadata()?;
        let guard = reserve(&marker, &directory)?;
        let check = || {
            if CabinetConfig::feedback_target(path)? != target
                || !same(&directory, &fs::metadata(parent)?)
            {
                return Err(invalid());
            }
            verify(&marker, &guard, &directory)
        };
        dir.sync_all()?;
        check()?;
        write(cfg, path, unread)?;
        dir.sync_all()?;
        check()?;
        let expected = cfg.to_toml_string().map_err(io::Error::other)?;
        if expected.len() as u64 > MAX_CONFIG_BYTES || !fs::symlink_metadata(&target)?.is_file() {
            return Err(invalid());
        }
        let mut installed = Vec::new();
        OpenOptions::new()
            .read(true)
            .custom_flags(sdl3::libc::O_NOFOLLOW | sdl3::libc::O_NONBLOCK)
            .open(&target)?
            .take(expected.len() as u64 + 1)
            .read_to_end(&mut installed)?;
        if installed != expected.as_bytes() {
            return Err(invalid());
        }
        check()?;
        fs::remove_file(marker)?;
        Ok(dir.sync_all().err())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::{Panel, SettingChange};
    use pin_core::input::{CabinetAxis, CabinetInput};

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "pin_app_ui_app_{tag}_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn collect(
        c: &mut MenuController,
        f: impl FnOnce(&mut MenuController, &mut dyn FnMut(InputEvent)),
    ) -> Vec<InputEvent> {
        let mut v = Vec::new();
        f(c, &mut |e| v.push(e));
        v
    }

    #[test]
    fn share_keeps_only_the_latest_state() {
        let s = MenuShare::new();
        assert!(s.take().is_none());
        let mut m = MenuState::default();
        s.publish(&m);
        m.open();
        s.clone().publish(&m);
        let got = s.take().unwrap();
        assert!(got.is_open());
        assert!(s.take().is_none());
    }

    #[test]
    fn adapter_change_republishes_menu_once_without_saving() {
        let path = dir("adapter").join("config.toml");
        let (mut controller, _) = MenuController::load(&path);
        let share = MenuShare::new();
        controller.set_share(share.clone());
        let initial = share.take().unwrap();
        share.publish_quality_adapter(
            RenderQuality::Minimum,
            AaCapabilities::from_sample_counts(&[4]),
        );
        controller.refresh_quality_adapter();
        let published = share.take().unwrap();
        assert_eq!(published.config(), initial.config());
        assert_eq!(
            published.quality_settings(),
            RenderQuality::Minimum.settings()
        );
        controller.refresh_quality_adapter();
        assert!(share.take().is_none());
        assert!(!path.exists());
    }

    /// A controller whose load of `path` failed to read the file (injected,
    /// so that it does not depend on the user running the test).
    fn unread(path: &Path) -> MenuController {
        MenuController::from_load(
            path.to_path_buf(),
            ConfigLoad {
                config: AppConfig::default(),
                warnings: vec![ConfigWarning::Unreadable("denied".into())],
            },
        )
        .0
    }

    fn set_wireframe(c: &mut MenuController, on: bool) {
        c.toggle(1, &mut |_| {});
        c.apply(MenuInput::Set(SettingChange::Wireframe(on)), 2, &mut |_| {});
        c.toggle(3, &mut |_| {});
    }

    #[test]
    fn an_unreadable_config_is_set_aside_by_the_first_save_only() {
        let d = dir("unread");
        let path = d.join("config.toml");
        let read = |name: &str| std::fs::read_to_string(d.join(name)).unwrap();
        std::fs::write(&path, "first = 1\n").unwrap();
        let mut c = unread(&path);
        assert_eq!(read("config.toml"), "first = 1\n", "a load moves nothing");
        set_wireframe(&mut c, true);
        assert_eq!((c.saves(), c.last_save_error()), (1, None));
        assert_eq!(read("config.toml.bak"), "first = 1\n");
        assert!(AppConfig::load(&path).config.wireframe);
        // Later saves replace the app's own file: nothing more is kept.
        set_wireframe(&mut c, false);
        assert_eq!(c.saves(), 2);
        assert_eq!(read("config.toml.bak"), "first = 1\n");
        assert!(!d.join("config.toml.bak2").exists());
        // An existing `.bak` stays; the second name is used.
        std::fs::write(&path, "second = 2\n").unwrap();
        set_wireframe(&mut unread(&path), true);
        assert_eq!(read("config.toml.bak"), "first = 1\n");
        assert_eq!(read("config.toml.bak2"), "second = 2\n");
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_failed_first_save_leaves_an_unreadable_config_in_place() {
        let d = dir("unread_fail");
        let path = d.join("config.toml");
        std::fs::write(&path, "mine = 1\n").unwrap();
        // A directory at the scratch name makes every save fail.
        let scratch = AppConfig::save_scratch_path(&path).unwrap();
        std::fs::create_dir(&scratch).unwrap();
        let mut c = unread(&path);
        set_wireframe(&mut c, true);
        assert!(c.last_save_error().is_some());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "mine = 1\n");
        // The next save that works still keeps the original.
        std::fs::remove_dir(&scratch).unwrap();
        set_wireframe(&mut c, false);
        set_wireframe(&mut c, true);
        assert_eq!(c.last_save_error(), None);
        assert_eq!(
            std::fs::read_to_string(d.join("config.toml.bak")).unwrap(),
            "mine = 1\n"
        );
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn settings_timing_table() {
        use ApplyTiming::*;
        let t: Vec<_> = AppSetting::ALL.iter().map(|s| s.timing()).collect();
        assert_eq!(
            t,
            [
                NextStart,
                NextStart,
                Live,
                NoConsumer,
                Live,
                NoConsumer,
                NextTableLoad,
                Live,
                Live,
                // KP-223: the pause settings.
                Live,
                // KP-238: frame pacing.
                Live,
                // #539 KP-242: the cabinet presentation.
                Live
            ]
        );
        for s in AppSetting::ALL {
            assert!(!s.label().is_empty());
            assert!(!s.timing().describe().is_empty());
        }
    }

    #[test]
    fn changed_settings_lists_each_difference() {
        let a = AppConfig::default();
        assert!(changed_settings(&a, &a).is_empty());
        let mut b = a.clone();
        b.display_mode = crate::ui::DisplayMode::Multi;
        b.score_pip.width_fraction = 0.5;
        b.show_pip = true;
        b.render_quality = Some(pin_render::post::RenderQuality::High);
        b.score_display = crate::ui::ScoreDisplayKind::Lcd;
        b.input_profile = "generic_keyboard".into();
        b.staging_mode = crate::ui::StagingMode::Dedicated;
        b.wireframe = true;
        b.camera_preset = crate::ui::CameraPreset::FullMachine;
        // KP-223: the pause settings.
        b.game.resume_countdown_s = 2;
        // KP-238: frame pacing.
        b.display_pacing.frame_limit_hz = 60;
        // #539 KP-242: the cabinet presentation.
        b.cabinet.playfield_rotation = 90;
        assert_eq!(changed_settings(&a, &b), AppSetting::ALL.to_vec());
        let mut c = a.clone();
        c.backglass_display = Some(1);
        assert_eq!(changed_settings(&a, &c), [AppSetting::DisplayMode]);
        // #101: the camera is applied live; a global
        // preset or an override change is a camera change.
        let mut d = a.clone();
        d.camera_preset = crate::ui::CameraPreset::TopDown;
        assert_eq!(changed_settings(&a, &d), [AppSetting::CameraPreset]);
        let mut e = a.clone();
        e.camera_overrides
            .insert("t".into(), crate::ui::CameraPreset::Cabinet);
        assert_eq!(changed_settings(&a, &e), [AppSetting::CameraPreset]);
        assert_eq!(AppSetting::CameraPreset.label(), "camera preset");
    }

    #[test]
    fn keyboard_router_profiles() {
        assert!(keyboard_router(AUTO_PROFILE).is_ok());
        let kb = pin_input::builtin_profiles()
            .iter()
            .find(|p| p.matches.contains(&pin_input::DeviceMatch::Keyboard))
            .unwrap();
        let r = keyboard_router(&kb.id).unwrap();
        assert_eq!(r.keyboard_profile(), kb.id);
        assert!(
            keyboard_router("no_such_profile")
                .err()
                .unwrap()
                .contains("unknown")
        );
        let pad = pin_input::builtin_profiles()
            .iter()
            .find(|p| {
                !p.buttons
                    .iter()
                    .any(|(r, _)| matches!(r, pin_input::RawInput::Key(_)))
            })
            .unwrap();
        assert!(
            keyboard_router(&pad.id)
                .err()
                .unwrap()
                .contains("no keyboard")
        );
    }

    #[test]
    fn first_playfield_plan_keeps_huds_clear_and_respects_saved_presets() {
        use crate::ui::CameraPreset;
        use pin_render::topology::{DisplayInfo, Rect, SurfaceRole};
        let path = dir("first_playfield").join("config.toml");
        let display = |w, h| DisplayInfo {
            index: 0,
            bounds: Rect::new(0, 0, w, h),
            refresh_hz: 60.,
            content_scale: 1.,
        };
        for (w, h) in [(801, 800), (1024, 768), (1920, 1080), (3840, 1080)] {
            let mut menu = MenuController::load(&path).0;
            let plan = menu.first_playfield_plan(&[display(w, h)]).unwrap();
            assert_eq!(menu.effective_camera(), CameraPreset::ClosePlayfield);
            assert!(menu.config().show_pip && !path.exists());
            let (_, bg) = plan.find(SurfaceRole::Backglass).unwrap();
            let (_, score) = plan.find(SurfaceRole::Score).unwrap();
            assert!(bg.bottom() < i64::from(score.y));
            for r in [bg, score] {
                assert!(r.x as f32 >= 0.5 * w as f32 + 0.38 * h as f32);
                assert!(r.right() < i64::from(w) && r.y > 0 && r.bottom() < i64::from(h));
            }
        }
        let mut menu = MenuController::load(&path).0;
        assert!(menu.first_playfield_plan(&[display(720, 1280)]).is_none());
        for preset in ["standard", "standard_low", "cabinet", "custom"] {
            std::fs::write(&path, format!("camera_preset = '{preset}'")).unwrap();
            let mut menu = MenuController::load(&path).0;
            let before = menu.config().clone();
            assert!(menu.first_playfield_plan(&[display(1920, 1080)]).is_none());
            assert_eq!(*menu.config(), before);
        }
    }

    #[test]
    fn automatic_layout_is_kept_at_the_next_start_until_a_pip_changes() {
        use crate::ui::SettingChange;
        use pin_render::topology::{DisplayInfo, Rect};
        for (w, h) in [(801, 800), (1024, 768), (1920, 1080), (3840, 1080)] {
            let path = dir("automatic_layout").join("config.toml");
            let displays = [DisplayInfo {
                index: 0,
                bounds: Rect::new(0, 0, w, h),
                refresh_hz: 60.,
                content_scale: 1.,
            }];
            let mut first = MenuController::load(&path).0;
            let plan = first.first_playfield_plan(&displays).unwrap();
            assert!(!path.exists());
            // An unrelated setting writes the file.
            first.toggle(1, &mut |_| {});
            first.apply(
                MenuInput::Set(SettingChange::Wireframe(true)),
                2,
                &mut |_| {},
            );
            assert_eq!(first.saves(), 1);

            let (mut second, warnings) = MenuController::load(&path);
            assert!(warnings.is_empty(), "{warnings:?}");
            let before = second.config().clone();
            assert_eq!(second.first_playfield_plan(&displays), Some(plan));
            assert_eq!(*second.config(), before);

            // The player's own PiP choice is an explicit layout.
            second.toggle(3, &mut |_| {});
            second.apply(
                MenuInput::Set(SettingChange::ScorePipWidth(0.1)),
                4,
                &mut |_| {},
            );
            assert_eq!(second.saves(), 1);
            let mut third = MenuController::load(&path).0;
            assert_eq!(third.first_playfield_plan(&displays), None);

            // So is a written layout that happens to have the automatic size.
            let (bg, score) = (before.backglass_pip, before.score_pip);
            std::fs::write(
                &path,
                format!(
                    "[backglass_pip]\nwidth_fraction = {}\n[score_pip]\nwidth_fraction = {}\n",
                    bg.width_fraction, score.width_fraction
                ),
            )
            .unwrap();
            let mut written = MenuController::load(&path).0;
            assert_eq!(written.config().backglass_pip, bg);
            assert_eq!(written.first_playfield_plan(&displays), None);
        }
    }

    #[test]
    fn config_path_argument() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        assert_eq!(config_path_arg(&a(&["--table", "x"])), Ok(None));
        assert_eq!(
            config_path_arg(&a(&["--config", "a/b.toml"])),
            Ok(Some(PathBuf::from("a/b.toml")))
        );
        assert!(config_path_arg(&a(&["--config"])).is_err());
        assert!(config_path_arg(&a(&["--config", "--run-ms"])).is_err());
        assert_eq!(
            config_path_arg(&a(&["--config", "./--x"])),
            Ok(Some(PathBuf::from("./--x")))
        );
    }

    #[test]
    fn default_path_ends_in_config_toml() {
        let (p, _) = default_config_path();
        assert_eq!(p.file_name().unwrap(), "config.toml");
    }

    #[test]
    fn for_app_uses_the_config_flag_and_prefixes_warnings() {
        let d = dir("for_app");
        let path = d.join("config.toml");
        std::fs::write(&path, "wireframe = true\nfuture_key = 1\n").unwrap();
        let args: Vec<String> = ["--config", path.to_str().unwrap()]
            .iter()
            .map(|s| s.to_string())
            .collect();
        let (c, lines) = MenuController::for_app(&args).unwrap();
        assert_eq!(c.config_path(), path);
        assert!(c.config().wireframe);
        assert_eq!(lines.len(), 1, "{lines:?}");
        assert!(lines[0].starts_with("pin_app: config: "), "{lines:?}");
        assert!(lines[0].contains("future_key"), "{lines:?}");
        assert!(MenuController::for_app(&["--config".to_owned()]).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn toggle_releases_and_saves_on_change() {
        let d = dir("toggle");
        let path = d.join("config.toml");
        let (mut c, w) = MenuController::load(&path);
        assert!(w.is_empty());
        assert_eq!(c.config_path(), path);
        assert!(!c.is_open());
        let share = MenuShare::new();
        c.set_share(share.clone());
        assert!(!share.take().unwrap().is_open());
        c.set_display_count(2);
        assert_eq!(c.menu().display_count(), 2);
        let fwd = collect(&mut c, |c, mut o| {
            c.route(
                InputEvent::button(5, CabinetInput::LeftFlipper, true),
                &mut o,
            );
            c.route(InputEvent::axis(6, CabinetAxis::Plunger, 0.5), &mut o);
        });
        assert_eq!(fwd.len(), 2);
        let r0 = c.revision();
        let rel = collect(&mut c, |c, mut o| c.toggle(9, &mut o));
        assert_eq!(
            rel,
            [
                InputEvent::button(9, CabinetInput::LeftFlipper, false),
                InputEvent::axis(9, CabinetAxis::Plunger, 0.0)
            ]
        );
        assert!(c.is_open() && c.revision() > r0);
        assert!(share.take().unwrap().is_open());
        // Open: consumed, navigates.
        let none = collect(&mut c, |c, mut o| {
            c.route(
                InputEvent::button(10, CabinetInput::RightUpper, true),
                &mut o,
            );
            c.route(InputEvent::axis(11, CabinetAxis::Plunger, 0.7), &mut o);
        });
        assert!(none.is_empty());
        assert_eq!(c.menu().panel(), Panel::Display);
        // A change saves once; the same value again does not.
        collect(&mut c, |c, mut o| {
            c.apply(MenuInput::Set(SettingChange::Wireframe(true)), 12, &mut o)
        });
        assert_eq!(c.saves(), 1);
        assert!(c.take_config_change().unwrap().wireframe);
        assert!(c.take_config_change().is_none());
        collect(&mut c, |c, mut o| {
            c.apply(MenuInput::Set(SettingChange::Wireframe(true)), 13, &mut o)
        });
        assert_eq!(c.saves(), 1);
        assert!(c.last_save_error().is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn load_table_is_answered_and_rescan_scans() {
        let d = dir("load");
        std::fs::create_dir_all(d.join("tables")).unwrap();
        let path = d.join("config.toml");
        std::fs::write(
            &path,
            format!("tables_dir = {:?}\n", d.join("tables").to_str().unwrap()),
        )
        .unwrap();
        let (mut c, _) = MenuController::load(&path);
        collect(&mut c, |c, mut o| c.toggle(1, &mut o));
        collect(&mut c, |c, mut o| c.apply(MenuInput::Rescan, 2, &mut o));
        assert!(c.menu().tables().is_empty());
        // A direct request is refused with the deferral message, not hung.
        let mut m = c.menu().clone();
        assert!(m.request_load(Path::new("/x")).is_ok());
        let mut c2 = MenuController {
            menu: m,
            ..MenuController::load(&path).0
        };
        collect(&mut c2, |c, mut o| c.apply(MenuInput::Up, 3, &mut o));
        assert!(matches!(
            c2.menu().load_state(),
            crate::ui::TableLoadState::Failed { error, .. } if error == LOAD_NOT_WIRED
        ));
        assert!(c2.menu().pending_load_id().is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn save_errors_are_reported_without_panicking() {
        let d = dir("err");
        // A directory where the file should be: the rename fails.
        let path = d.join("config.toml");
        std::fs::create_dir_all(path.join("sub")).unwrap();
        let (mut c, _) = MenuController::load(&path);
        collect(&mut c, |c, mut o| c.toggle(1, &mut o));
        collect(&mut c, |c, mut o| {
            c.apply(MenuInput::Set(SettingChange::Wireframe(true)), 2, &mut o)
        });
        let e = c.last_save_error().unwrap().to_owned();
        assert!(e.contains("config.toml"), "{e}");
        collect(&mut c, |c, mut o| {
            c.apply(MenuInput::Set(SettingChange::Wireframe(false)), 3, &mut o);
            c.apply(MenuInput::Set(SettingChange::Wireframe(true)), 4, &mut o);
        });
        assert_eq!(c.saves(), 0);
        assert_eq!(c.reported_errors.len(), 1, "one line per distinct error");
        assert!(c.take_config_change().unwrap().wireframe);
        let _ = std::fs::remove_dir_all(&d);
    }
    /// PR #197 finding 2 (issue #84 live input-profile change): when saving
    /// profile B fails, the app still applies B; reverting to the saved
    /// profile A must then be reported too, or the menu shows A while the
    /// app keeps B's router. A later successful save still works.
    #[test]
    fn persist_reports_change_when_save_failed_then_reverted() {
        let d = dir("revert");
        // The config's parent is a regular file: every save fails.
        let blocker = d.join("not_a_dir");
        std::fs::write(&blocker, "x").unwrap();
        let path = blocker.join("config.toml");
        let (mut c, _) = MenuController::load(&path);
        let a = c.config().clone();
        let b_id = "xarcade_keyboard";
        assert_ne!(a.input_profile, b_id);
        collect(&mut c, |c, mut o| c.toggle(1, &mut o));
        collect(&mut c, |c, mut o| {
            c.apply(
                MenuInput::Set(SettingChange::InputProfile(b_id.into())),
                2,
                &mut o,
            )
        });
        assert!(c.last_save_error().is_some());
        assert_eq!(c.saves(), 0);
        assert!(same_settings(&c.saved, &a), "saved stays A");
        let b = c.take_config_change().expect("change = Some(B)");
        assert_eq!(b.input_profile, b_id);
        // Back to A: equal to the saved settings, still a change.
        collect(&mut c, |c, mut o| {
            c.apply(
                MenuInput::Set(SettingChange::InputProfile(a.input_profile.clone())),
                3,
                &mut o,
            )
        });
        let back = c.take_config_change().expect("revert to A is reported");
        assert!(same_settings(&back, &a));
        assert!(c.last_save_error().is_none(), "the file matches A");
        assert_eq!(c.saves(), 0, "no write for the saved settings");
        // The path becomes writable: B saves.
        std::fs::remove_file(&blocker).unwrap();
        std::fs::create_dir_all(&blocker).unwrap();
        collect(&mut c, |c, mut o| {
            c.apply(
                MenuInput::Set(SettingChange::InputProfile(b_id.into())),
                4,
                &mut o,
            )
        });
        assert_eq!(c.saves(), 1);
        assert!(c.last_save_error().is_none());
        assert_eq!(c.take_config_change().unwrap().input_profile, b_id);
        assert_eq!(AppConfig::load(&path).config.input_profile, b_id);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// KP-005: with the browser enabled a load is handed to
    /// the app once and stays `Loading` until `finish_load`; a rescan is a
    /// one-shot flag and scans nothing here; a stale id changes nothing.
    #[test]
    fn browser_hand_off() {
        let d = dir("handoff");
        let path = d.join("config.toml");
        // A tables_dir the old executor would scan: the browser must not.
        std::fs::write(
            &path,
            format!("tables_dir = {:?}\n", d.join("nope").to_str().unwrap()),
        )
        .unwrap();
        let mut m = MenuState::new(AppConfig::default());
        m.open();
        let _ = m.drain_commands();
        assert!(m.request_load(Path::new("/t/two")).is_ok());
        let id = m.pending_load_id().unwrap();
        let (base, _) = MenuController::load(&path);
        let mut c = MenuController { menu: m, ..base };
        let share = MenuShare::new();
        c.set_share(share.clone());
        let _ = share.take();
        c.set_browser_enabled(true);
        assert!(!c.take_rescan_request());
        collect(&mut c, |c, mut o| c.apply(MenuInput::Rescan, 1, &mut o));
        assert!(c.take_rescan_request());
        assert!(!c.take_rescan_request(), "one shot");
        assert_eq!(c.take_load_request(), Some((id, PathBuf::from("/t/two"))));
        assert_eq!(c.take_load_request(), None, "one shot");
        assert_eq!(
            c.menu().load_state(),
            &crate::ui::TableLoadState::Loading(PathBuf::from("/t/two"))
        );
        // Stale report: nothing changes, but the menu is republished.
        c.finish_load(id + 7, Ok(()));
        assert!(c.menu().load_state().is_busy());
        assert!(share.take().is_some());
        c.finish_load(id, Ok(()));
        assert_eq!(
            c.menu().load_state(),
            &crate::ui::TableLoadState::Loaded(PathBuf::from("/t/two"))
        );
        assert!(!c.is_open());
        assert_eq!(c.config().last_table.as_deref(), Some(Path::new("/t/two")));
        assert_eq!(c.saves(), 1, "last_table saved");
        assert_eq!(
            c.take_config_change().unwrap().last_table.as_deref(),
            Some(Path::new("/t/two"))
        );
        let published = share.take().unwrap();
        assert!(!published.is_open());
        // A failure keeps the error text.
        collect(&mut c, |c, mut o| c.toggle(2, &mut o));
        let mut m = c.menu().clone();
        assert!(m.request_load(Path::new("/t/bad")).is_ok());
        c.menu = m;
        collect(&mut c, |c, mut o| c.apply(MenuInput::Down, 3, &mut o));
        let (id2, p2) = c.take_load_request().unwrap();
        assert_eq!(p2, PathBuf::from("/t/bad"));
        c.finish_load(id2, Err("broken".into()));
        assert!(matches!(
            c.menu().load_state(),
            crate::ui::TableLoadState::Failed { error, .. } if error == "broken"
        ));
        assert!(c.is_open());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// KP-005: `set_tables` replaces the list and republishes.
    #[test]
    fn set_tables_republishes() {
        let d = dir("set_tables");
        let (mut c, _) = MenuController::load(d.join("config.toml"));
        let share = MenuShare::new();
        c.set_share(share.clone());
        let _ = share.take();
        let r0 = c.revision();
        c.set_tables(vec![TableEntry {
            path: d.join("x"),
            file_name: "x".into(),
            status: crate::ui::TableStatus::Broken("bad".into()),
        }]);
        assert_eq!(c.menu().tables().len(), 1);
        assert!(c.revision() > r0);
        assert_eq!(share.take().unwrap().tables().len(), 1);
        // Disabled browser: nothing is handed over.
        collect(&mut c, |c, mut o| c.toggle(1, &mut o));
        collect(&mut c, |c, mut o| c.apply(MenuInput::Rescan, 2, &mut o));
        assert!(!c.take_rescan_request());
        assert!(c.take_load_request().is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #246 / PR #197 thread r4713880943: with a
    /// table running under the open menu, `MenuInput::Rescan` (what the
    /// rescan key and button map to) reaches the browser as one rescan
    /// request; repeated requests before the app takes it stay one scan,
    /// and a new one after it was taken is a new request. Closed, the menu
    /// asks for nothing.
    #[test]
    fn spec_4_4_rescan_while_a_table_runs_coalesces() {
        let d = dir("rescan_coalesce");
        let (mut c, _) = MenuController::load(d.join("config.toml"));
        c.set_browser_enabled(true);
        // Closed (the table plays): ignored.
        collect(&mut c, |c, mut o| c.apply(MenuInput::Rescan, 1, &mut o));
        assert!(!c.take_rescan_request());
        // A flipper held by the running table; the menu opens over it.
        let fwd = collect(&mut c, |c, mut o| {
            c.route(
                InputEvent::button(2, CabinetInput::LeftFlipper, true),
                &mut o,
            )
        });
        assert_eq!(fwd.len(), 1);
        let rel = collect(&mut c, |c, mut o| c.toggle(3, &mut o));
        assert_eq!(
            rel,
            [InputEvent::button(3, CabinetInput::LeftFlipper, false)]
        );
        for ts in 4..9 {
            let out = collect(&mut c, |c, mut o| c.apply(MenuInput::Rescan, ts, &mut o));
            assert!(out.is_empty(), "a rescan sends nothing to the sim");
        }
        assert!(c.take_rescan_request());
        assert!(!c.take_rescan_request(), "five presses, one scan");
        collect(&mut c, |c, mut o| c.apply(MenuInput::Rescan, 9, &mut o));
        assert!(c.take_rescan_request(), "a later press scans again");
        assert!(c.is_open());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #246 / PR #197 thread r4713880948: a gamepad-only
    /// `input_profile` in an existing `config.toml` is loaded as is (no
    /// warning rewrites it), the keyboard falls back to the auto profile
    /// (`keyboard_router` rejects the id) and nothing is saved until the
    /// player changes a setting; then the file keeps the other settings.
    #[test]
    fn spec_4_4_gamepad_only_profile_in_config_is_kept() {
        let d = dir("profile_kept");
        let path = d.join("config.toml");
        let text = "input_profile = \"xarcade_gamepad\"\n";
        std::fs::write(&path, text).unwrap();
        let (mut c, _) = MenuController::load(&path);
        assert_eq!(c.config().input_profile, "xarcade_gamepad");
        assert!(keyboard_router(&c.config().input_profile).is_err());
        assert!(
            !c.menu()
                .profile_choices()
                .iter()
                .any(|p| p == "xarcade_gamepad")
        );
        collect(&mut c, |c, mut o| c.toggle(1, &mut o));
        collect(&mut c, |c, mut o| {
            c.apply(MenuInput::ShowPanel(Panel::Input), 2, &mut o)
        });
        collect(&mut c, |c, mut o| c.apply(MenuInput::Down, 3, &mut o));
        assert_eq!(c.saves(), 0);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
        collect(&mut c, |c, mut o| {
            c.apply(MenuInput::Set(SettingChange::Wireframe(true)), 4, &mut o)
        });
        assert_eq!(c.saves(), 1);
        let (again, _) = MenuController::load(&path);
        assert_eq!(again.config().input_profile, "xarcade_gamepad");
        assert!(again.config().wireframe);
        let _ = std::fs::remove_dir_all(&d);
    }

    /// #115 KP-034: `show_pip` is a live setting: a toggle
    /// from the menu is saved, published to the render thread's share (the
    /// render thread applies it from there) and reported as applied now.
    #[test]
    fn kp115_impl_show_pip_applies_live() {
        assert_eq!(AppSetting::ShowPip.timing(), ApplyTiming::Live);
        let a = AppConfig::default();
        let b = AppConfig {
            show_pip: true,
            ..a.clone()
        };
        assert_eq!(changed_settings(&a, &b), [AppSetting::ShowPip]);
        let d = dir("show_pip");
        let (mut c, _) = MenuController::load(d.join("config.toml"));
        let share = MenuShare::new();
        c.set_share(share.clone());
        assert!(!share.take().unwrap().config().show_pip);
        collect(&mut c, |c, mut o| c.toggle(1, &mut o));
        collect(&mut c, |c, mut o| {
            c.apply(MenuInput::Set(SettingChange::ShowPip(true)), 2, &mut o)
        });
        assert!(share.take().unwrap().config().show_pip, "published");
        assert!(c.take_config_change().is_some_and(|n| n.show_pip));
        assert!(
            AppConfig::load(&d.join("config.toml")).config.show_pip,
            "saved"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    mod feedback {
        use super::*;
        use crate::dof::{DofMapEntry, DofSourceKind, ResolvedDofMap};
        use crate::ui::{SettingRow, panels::cabinet_info_lines};
        use pin_core::schema::table::DofElementType::{L, S, W};
        use std::fs;

        fn setup(tag: &str) -> (PathBuf, MenuController, ResolvedDofMap) {
            let path = dir(tag).join("config.toml");
            fs::write(&path, "[telemetry]\nenabled=false\n[dof]\nenabled=false\n").unwrap();
            let (menu, warnings) = MenuController::load(&path);
            assert!(warnings.is_empty(), "{warnings:?}");
            let map = ResolvedDofMap {
                rom_name: String::new(),
                table_name: String::new(),
                entries: [(W, 0), (S, 1), (L, 1), (S, 2), (S, 2)]
                    .into_iter()
                    .map(|(element_type, number)| DofMapEntry {
                        source: DofSourceKind::Coil,
                        id: 1,
                        name: String::new(),
                        element_type,
                        number,
                    })
                    .collect(),
            };
            (path, menu, map)
        }

        fn press(c: &mut MenuController, input: MenuInput) {
            c.apply(input, 0, &mut |_| panic!("unexpected simulator input"));
        }

        fn visit(c: &mut MenuController) {
            press(c, MenuInput::Toggle);
            press(c, MenuInput::ShowPanel(Panel::Cabinet));
            press(c, MenuInput::FocusRow(18));
        }

        /// #542 B. Only the policy owns a fault latch. A supplied status is
        /// a transient display value, including the first value after Fault.
        #[test]
        fn changed_status_is_published_before_return_even_after_fault() {
            use FeedbackStatus::*;
            let (path, mut c, map) = setup("feedback_status");
            let original = fs::read(&path).unwrap();
            let share = MenuShare::new();
            c.set_share(share.clone());
            let initial = share.take().unwrap();
            let mut revision = c.revision();
            for (status, text) in [
                (Off, "off"),
                (NoTelemetry, "no telemetry sender"),
                (NoMap, "no table map"),
                (NoBindings, "no bindings"),
                (InvalidBindings, "invalid or ambiguous binding"),
                (Paused, "paused"),
                (Absent, "no compatible device"),
                (Fault, "fault latched"),
                (Armed, "may still be synchronizing"),
                (Off, "off"),
            ] {
                c.set_feedback_context(Some(&map), status);
                let published = share.take().unwrap();
                assert_eq!(published.feedback.status, Some(status));
                assert_eq!(published.config(), initial.config());
                let summary = cabinet_info_lines(&published).join("\n");
                for message in [
                    text,
                    "unverified on hardware",
                    "100 ms",
                    "watchdog",
                    "cutoff",
                ] {
                    assert!(summary.contains(message), "{summary}");
                }
                revision += 1;
                c.set_feedback_context(Some(&map), status);
                assert!(share.take().is_none());
                assert_eq!(c.revision(), revision);
            }
            c.set_feedback_context(None, Off);
            assert!(
                cabinet_info_lines(&share.take().unwrap())
                    .join("\n")
                    .contains("no table map")
            );
            assert_eq!(c.saves(), 0);
            assert!(c.take_config_change().is_none());
            assert_eq!(fs::read(&path).unwrap(), original);
        }

        /// #542 A/B. Qualified keys cycle in declaration order. Preserve
        /// other channels and keep display/camera notifications independent.
        #[test]
        fn assignments_are_ordered_exclusive_and_never_consent() {
            use MenuInput::*;
            let (path, mut c, map) = setup("feedback_choices");
            let previous = c.config().clone();
            c.set_feedback_context(Some(&map), FeedbackStatus::NoTelemetry);
            visit(&mut c);
            press(&mut c, Right);
            assert!(!c.config().cabinet.feedback_enabled);
            assert!(
                cabinet_info_lines(c.menu())
                    .join("\n")
                    .contains("Cannot enable")
            );
            assert_eq!(c.saves(), 0);
            press(&mut c, Down);
            for (action, key) in [
                (Left, "L1"),
                (Right, "Unbound"),
                (Select, "W0"),
                (Right, "S1"),
            ] {
                press(&mut c, action);
                assert_eq!(c.menu().setting_text(SettingRow::FeedbackOutput(1)), key);
            }
            press(&mut c, Down);
            for (action, key) in [
                (Right, "W0"),
                (Right, "L1"),
                (Right, "Unbound"),
                (Select, "W0"),
            ] {
                press(&mut c, action);
                assert_eq!(c.menu().setting_text(SettingRow::FeedbackOutput(2)), key);
            }
            assert_eq!(c.config().cabinet.feedback_bindings, ["S1=1", "W0=2"]);
            assert!(!c.config().cabinet.feedback_enabled);
            press(&mut c, FocusRow(18));
            press(&mut c, Select);
            assert!(c.config().cabinet.feedback_enabled);
            let saved = c.saves();
            press(&mut c, Right);
            assert_eq!(c.saves(), saved);
            press(&mut c, Down);
            press(&mut c, Right);
            assert!(!c.config().cabinet.feedback_enabled);
            assert_eq!(c.config().cabinet.feedback_bindings, ["L1=1", "W0=2"]);
            assert!(changed_settings(&previous, c.config()).is_empty());
            c.set_feedback_context(None, FeedbackStatus::NoMap);
            assert_eq!(c.menu().setting_text(SettingRow::FeedbackOutput(1)), "L1");
            assert_eq!(c.saves(), saved + 1);
            press(&mut c, Left);
            assert_eq!(
                c.menu().setting_text(SettingRow::FeedbackOutput(1)),
                "Unbound"
            );
            assert_eq!(c.config().cabinet.feedback_bindings, ["W0=2"]);
            assert_eq!(&AppConfig::load(&path).config, c.config());
        }

        /// #542 A. Fail the actual writer, including as root. Renewed enable
        /// must reach disk even if a failed disable left identical bytes.
        #[test]
        fn feedback_consent_is_revoked_before_any_later_edit() {
            use MenuInput::*;
            let (path, mut c, map) = setup("feedback_failure");
            let tmp = AppConfig::save_scratch_path(&path).unwrap();
            c.set_feedback_context(Some(&map), FeedbackStatus::NoTelemetry);
            visit(&mut c);
            for action in [Down, Right, Up] {
                press(&mut c, action);
            }
            fs::create_dir(&tmp).unwrap();
            press(&mut c, Right);
            assert!(c.last_save_error().is_some());
            assert!(!c.take_config_change().unwrap().cabinet.feedback_enabled);
            assert!(!AppConfig::load(&path).config.cabinet.feedback_enabled);
            c.set_feedback_context(None, FeedbackStatus::NoMap);
            c.set_feedback_context(Some(&map), FeedbackStatus::Armed);
            assert!(!c.config().cabinet.feedback_enabled);
            assert!(
                cabinet_info_lines(c.menu())
                    .join("\n")
                    .contains("Save failed")
            );
            fs::remove_dir(&tmp).unwrap();
            press(&mut c, Set(SettingChange::Wireframe(true)));
            let disk = AppConfig::load(&path).config;
            assert!(disk.wireframe && !disk.cabinet.feedback_enabled);
            assert!(!c.take_config_change().unwrap().cabinet.feedback_enabled);
            press(&mut c, Right);
            assert!(AppConfig::load(&path).config.cabinet.feedback_enabled);
            fs::create_dir(&tmp).unwrap();
            press(&mut c, Left);
            assert!(!c.config().cabinet.feedback_enabled);
            assert!(AppConfig::load(&path).config.cabinet.feedback_enabled);
            assert!(
                cabinet_info_lines(c.menu())
                    .join("\n")
                    .contains("may remain on disk")
            );
            press(&mut c, Right);
            assert!(!c.config().cabinet.feedback_enabled);
            assert!(c.last_save_error().is_some());
            fs::remove_dir(&tmp).unwrap();
            press(&mut c, Set(SettingChange::Wireframe(false)));
            assert!(!AppConfig::load(&path).config.cabinet.feedback_enabled);
            press(&mut c, Right);
            assert!(AppConfig::load(&path).config.cabinet.feedback_enabled);
            assert!(c.last_save_error().is_none());
        }
        fn pending(path: &Path) -> PathBuf {
            path.with_file_name(".config.toml.kp245-pending")
        }

        /// #542 A. Return an error *after* the real write, or invalidate
        /// exclusive ownership before release. No rollback is assumed.
        #[test]
        fn feedback_consent_visible_failed_image_is_inert_until_deliberate_recovery() {
            use crate::feedback::{CabinetFeedback, Transport};
            use std::io;
            use std::os::unix::fs::symlink;
            use std::time::Duration;

            struct Never;
            impl Transport for Never {
                fn write(&mut self, _: &[u8; 9]) -> io::Result<()> {
                    panic!("output after unconfirmed consent")
                }
            }

            for lose_identity in [false, true] {
                let (path, _, map) = setup("feedback_consent_restart");
                let marker = pending(&path);
                let alias = path.with_file_name("alias");
                let link = path.with_file_name("link");
                let copy = path.with_file_name("protected");
                symlink("config.toml", &alias).unwrap();
                symlink("alias", &link).unwrap();
                let backup = AppConfig::recovery_path(&path).unwrap();
                fs::write(&backup, "keep me").unwrap();
                let (mut c, _) = MenuController::load(&link);
                assert!(!marker.exists());
                c.set_feedback_context(Some(&map), FeedbackStatus::Off);
                visit(&mut c);
                for action in [MenuInput::Down, MenuInput::Right, MenuInput::Up] {
                    press(&mut c, action);
                }
                assert!(!marker.exists());
                c.menu.apply(MenuInput::Right);
                let mut commands = c.menu.drain_commands();
                let UiCommand::ConfigChanged(enabled) = commands.pop().unwrap() else {
                    panic!()
                };
                assert!(commands.is_empty());
                c.persist_with(*enabled, |cfg, target, unread| {
                    assert!(marker.is_file());
                    cfg.save_keeping_unread(target, unread)?;
                    assert!(AppConfig::load(&path).config.cabinet.feedback_enabled);
                    assert!(
                        !MenuController::load(&path)
                            .0
                            .config()
                            .cabinet
                            .feedback_enabled
                    );
                    if lose_identity {
                        fs::hard_link(&marker, &copy)?;
                        Ok(())
                    } else {
                        Err(io::Error::other("injected post-rename sync failure"))
                    }
                });
                assert!(c.last_save_error().is_some());
                assert!(!c.config().cabinet.feedback_enabled);
                assert!(!c.take_config_change().unwrap().cabinet.feedback_enabled);
                assert!(AppConfig::load(&path).config.cabinet.feedback_enabled);
                drop(c);
                if lose_identity {
                    assert_eq!(fs::read(&copy).unwrap(), fs::read(&marker).unwrap());
                    fs::remove_file(&copy).unwrap();
                }
                let mut owner = CabinetFeedback::with_mock::<Never>(
                    || Duration::ZERO,
                    |_| panic!("unexpected factory"),
                );
                let _tap = owner.tap().unwrap();
                for entry in [&link, &alias, &path] {
                    let (reloaded, warnings) = MenuController::load(entry);
                    assert_eq!(warnings.len(), 1);
                    assert!(reloaded.last_save_error().is_some());
                    let cabinet = &reloaded.config().cabinet;
                    assert!(!cabinet.feedback_enabled);
                    assert_eq!(cabinet.feedback_bindings, ["W0=1"]);
                    assert_eq!(
                        owner.attach(Some(map.clone()), true, cabinet, false),
                        FeedbackStatus::Off
                    );
                }
                let (mut c, _) = MenuController::load(&link);
                c.set_feedback_context(Some(&map), FeedbackStatus::Off);
                visit(&mut c);
                press(&mut c, MenuInput::Set(SettingChange::Wireframe(true)));
                assert!(marker.is_file());
                assert!(c.last_save_error().is_some());
                assert!(!c.take_config_change().unwrap().cabinet.feedback_enabled);
                assert!(AppConfig::load(&path).config.wireframe);
                press(&mut c, MenuInput::Right);
                assert!(c.last_save_error().is_none());
                assert!(!marker.exists());
                assert!(
                    MenuController::load(&path)
                        .0
                        .config()
                        .cabinet
                        .feedback_enabled
                );
                assert!(
                    MenuController::load(&link)
                        .0
                        .config()
                        .cabinet
                        .feedback_enabled
                );
                assert_eq!(fs::read_to_string(&backup).unwrap(), "keep me");
                assert!(link.is_symlink() && alias.is_symlink());
            }
        }

        /// #542 A. Unexpected entries are never used, followed or removed.
        #[test]
        fn feedback_consent_protects_unrelated_and_linked_entries() {
            use std::os::unix::fs::{PermissionsExt, symlink};
            let (path, mut c, map) = setup("feedback_consent_guard");
            let marker = pending(&path);
            let other = path.with_file_name("other");
            c.set_feedback_context(Some(&map), FeedbackStatus::Off);
            visit(&mut c);
            for action in [MenuInput::Down, MenuInput::Right, MenuInput::Up] {
                press(&mut c, action);
            }
            let before = fs::read(&path).unwrap();
            let reject = |c: &mut MenuController| {
                press(c, MenuInput::Right);
                assert!(c.last_save_error().is_some());
                assert!(!c.take_config_change().unwrap().cabinet.feedback_enabled);
                assert_eq!(fs::read(&path).unwrap(), before);
            };
            symlink(&other, &marker).unwrap();
            reject(&mut c);
            assert!(marker.is_symlink() && !other.exists());
            fs::write(&other, "unchanged").unwrap();
            reject(&mut c);
            assert_eq!(fs::read_to_string(&other).unwrap(), "unchanged");
            fs::remove_file(&marker).unwrap();
            fs::write(&marker, "unrelated").unwrap();
            fs::set_permissions(&marker, fs::Permissions::from_mode(0o600)).unwrap();
            reject(&mut c);
            assert_eq!(fs::read_to_string(&marker).unwrap(), "unrelated");
            fs::remove_file(&marker).unwrap();
            fs::create_dir(&marker).unwrap();
            reject(&mut c);
            assert!(marker.is_dir());
        }

        #[test]
        fn feedback_consent_reserves_only_its_trace_name_through_a_dangling_alias() {
            use std::os::unix::fs::symlink;
            let (path, _, _) = setup("feedback_consent_trace");
            fs::remove_file(&path).unwrap();
            let alias = path.with_file_name("alias");
            symlink("config.toml", &alias).unwrap();
            let args = |dest: &Path| {
                vec![
                    "--config".to_owned(),
                    alias.to_str().unwrap().to_owned(),
                    "--latency-trace".to_owned(),
                    dest.to_str().unwrap().to_owned(),
                ]
            };
            assert!(MenuController::for_app(&args(&pending(&path))).is_err());
            assert!(MenuController::for_app(&args(&path.with_file_name("trace.csv"))).is_ok());
            assert!(!pending(&path).exists() && !path.exists());
        }
    }
}
