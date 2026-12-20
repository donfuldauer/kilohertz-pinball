//! `config.toml`: the typed application settings the menu edits.
//!
//! * [`AppConfig::load`] never fails: a missing file gives the defaults
//!   silently (first run); an unreadable, oversized, non-UTF-8 or malformed
//!   file gives the defaults plus a [`ConfigWarning`]; a well-formed file with
//!   out-of-range values keeps the rest and resets each bad value to its
//!   default, with one warning per value.
//! * Unknown keys are **preserved**:
//!   they are kept in the `extra` table of the section they appear in and
//!   written back by [`AppConfig::save`], so a newer build's settings survive a
//!   round trip through an older one. Each unknown key is also reported as a
//!   warning so typos are visible.
//! * [`AppConfig::save`] is atomic and durable: the text is written to a
//!   temporary file in the same directory, flushed to disk, renamed over the
//!   target, and (on Unix) the directory itself is synced so the rename
//!   survives a power cut. The temporary file never outlives a save.
//!   * A symlinked `config.toml` (single or chained, relative or absolute
//!     links) is written **through**: the temporary file is created next to
//!     the link's final target and renamed over that target, so the link stays
//!     a link. A dangling link creates its target. At most
//!     [`MAX_SYMLINK_HOPS`] links are followed; a loop is an error.
//!   * The file mode is kept: on Unix the temporary file is created `0600`
//!     (never wider than the result, even transiently), then given the
//!     existing target's permissions before the rename. A new file stays
//!     `0600`.
//!   * A `tables_dir` / `last_table` that is not valid UTF-8 cannot be written
//!     as TOML text; it is left out of the file (the in-memory value is
//!     unchanged) instead of failing the save.
//! * Text form: every `f32` setting is written as its shortest round-trip
//!   decimal (`deadzone = 0.1`, not `0.10000000149011612`), so a reload gives
//!   the bit-identical value; preserved unknown keys are written back exactly
//!   as read (datetimes stay TOML datetimes, `f64` values are untouched).
//!
//! * Camera (issue #101): `camera_preset` is the
//!   global preset ([`CameraPreset`], fourteen ids in the order
//!   plus `custom` and `cabinet`; the pre-#101 `desktop` loads as
//!   `standard` silently and is saved as `standard`), and the optional
//!   `[camera_overrides]` table maps a table id to its own preset
//!   ([`AppConfig::camera_for`]). Each override entry is checked alone: a bad
//!   one is dropped with a warning, the rest are kept (at most
//!   [`MAX_CAMERA_OVERRIDES`]).
//!
//! Layout: this file is the root (the [`AppConfig`] struct, the known-key
//! lists and the registered M3 sections); the settings of each group live in
//! `config/<section>.rs` and everything public is re-exported here. The
//! `game`, `physics`, `graphics`, `controls` and `cabinet` sections are
//! registered but empty (never written, unknown keys preserved and warned as
//! `<section>.<key>`) until the M3 unit that owns each fills its file.
//!
//! Units follow the input layer (full-scale units, Hz, ms); `config.toml` is
//! not a table manifest, so the mm/g/deg rule does not apply.

mod audio;
mod calibration;
mod camera;
mod display;
mod dof;
mod input;
mod io;
pub mod overrides;
mod telemetry;
mod validate;
mod warning;

mod cabinet;
mod controls;
mod game;
mod graphics;
mod physics;

pub use audio::*;
pub use cabinet::CabinetConfig;
pub use calibration::*;
pub use camera::*;
pub use controls::ControlsConfig;
pub use display::*;
pub use dof::*;
pub use game::GameConfig;
pub use graphics::GraphicsConfig;
pub use input::*;
pub use io::*;
pub use overrides::{
    DEFAULT_MAX_TABLE_OVERRIDES, MAX_CAMERA_OVERRIDES, MAX_TABLE_ID_BYTES, OverrideSpec,
    is_override_table_id,
};
pub use physics::PhysicsConfig;
pub use telemetry::*;
pub use warning::*;

use self::validate::{collect_unknown, drop_bad_values, merge_missing, wrap};
use self::warning::{bad, truncate_message};

use pin_core::flipper::FlipperStagingMode;
use pin_core::input::{CabinetAxis, CabinetInput};
use pin_input::{
    DEFAULT_LOWER_THRESHOLD, DEFAULT_UPPER_THRESHOLD, FlipperStage, NudgeConfig, PlungerConfig,
};
use pin_render::topology::{Corner, PipPlacement, TopologyMode};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;

/// The application settings stored in `config.toml`.
///
/// Field names are the TOML keys. Every key is optional in the file (missing
/// keys take their defaults); keys this build does not know are kept in
/// [`extra`](Self::extra) and written back unchanged.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    /// Single window with PiP, or one window per monitor.
    pub display_mode: DisplayMode,
    /// Monitor (SDL display index) of the playfield window.
    pub playfield_display: u32,
    /// Monitor of the backglass in [`DisplayMode::Multi`]; `None` = PiP.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backglass_display: Option<u32>,
    /// Monitor of the score display in [`DisplayMode::Multi`]; `None` = PiP.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub score_display_monitor: Option<u32>,
    /// Draw the picture-in-picture rectangles of the backglass and score
    /// display even when the 3D backbox shows them (#115 KP-034
    /// the PiP layout is an option, off by default). A
    /// display not on the backbox keeps its PiP either way. Applied live.
    pub show_pip: bool,
    /// Backglass PiP placement (used whenever the backglass has no monitor).
    /// A key missing from `[backglass_pip]` takes its own default.
    #[serde(deserialize_with = "de_backglass_pip")]
    pub backglass_pip: PipConfig,
    /// Score display PiP placement. A key missing from `[score_pip]` takes
    /// its own default.
    #[serde(deserialize_with = "de_score_pip")]
    pub score_pip: PipConfig,
    /// Playfield camera preset (global).
    pub camera_preset: CameraPreset,
    /// Custom camera distance (m).
    pub camera_distance_m: f32,
    /// Custom camera height (m).
    pub camera_height_m: f32,
    /// Custom camera pitch (°).
    pub camera_pitch_deg: f32,
    /// Custom camera field of view (°).
    pub camera_fov_deg: f32,
    /// Custom camera lateral offset (m).
    pub camera_lateral_offset_m: f32,
    /// Per-table camera overrides (`[camera_overrides]`, `"<table id>" =
    /// "<preset id>"`), at most [`MAX_CAMERA_OVERRIDES`], keys
    /// [`is_override_table_id`]. Left out of the file when empty. A bad
    /// entry is dropped alone with a [`ConfigWarning::InvalidValue`] for
    /// `camera_overrides.<id>`. See [`camera_for`](AppConfig::camera_for).
    #[serde(skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub camera_overrides: std::collections::BTreeMap<String, CameraPreset>,
    /// Preferred score display (a table whose backglass only defines one
    /// mode uses that one).
    pub score_display: ScoreDisplayKind,
    /// Input profile id: [`AUTO_PROFILE`] or a profile id
    /// (`pin_input::builtin_profiles`).
    pub input_profile: String,
    /// Flipper staging override.
    pub staging_mode: StagingMode,
    /// Plunger, nudge and dual-stage calibration.
    pub calibration: CalibrationConfig,
    /// Room key light, shadow map and ball contact shadows. Applied at startup.
    pub shadows: bool,
    /// None selects the adapter default. A menu choice is saved explicitly.
    pub render_quality: Option<pin_render::post::RenderQuality>,
    /// Debug wireframe overlay on the playfield.
    pub wireframe: bool,
    /// Menu scale factor, [`MIN_UI_SCALE`]..=[`MAX_UI_SCALE`] (default
    /// [`DEFAULT_UI_SCALE`]): the menu is laid out at
    /// `pixels_per_point × ui_scale`, so it appears this many times larger
    /// (e.g. 2.0 on a 4K cabinet monitor). Applied live. A non-finite,
    /// out-of-range or wrong-type value falls back to the default with a
    /// warning.
    pub ui_scale: f32,
    /// Audio settings (`[audio]`).
    pub audio: AudioConfig,
    /// UDP telemetry settings (`[telemetry]`).
    pub telemetry: TelemetryConfig,
    /// Opt into version 2 session-aware datagrams. The receiver must support v2.
    pub telemetry_v2: bool,
    /// DOF bridge settings (`[dof]`).
    pub dof: DofConfig,
    /// Folder scanned for table bundles; `None` = `tables/` next to the
    /// executable (resolved by the app). A path that is not valid UTF-8 is
    /// kept in memory but left out of the saved file.
    #[serde(skip_serializing_if = "skip_path")]
    pub tables_dir: Option<PathBuf>,
    /// The table loaded last (set when a load succeeds). A path that is not
    /// valid UTF-8 is kept in memory but left out of the saved file.
    #[serde(skip_serializing_if = "skip_path")]
    pub last_table: Option<PathBuf>,
    /// `[game]` (game modes and player options; empty until the M3 game unit
    /// fills `config/game.rs`). Never written while empty.
    #[serde(skip_serializing_if = "GameConfig::is_empty")]
    pub game: GameConfig,
    /// `[physics]` (empty until the M3 physics unit fills `config/physics.rs`).
    #[serde(skip_serializing_if = "PhysicsConfig::is_empty")]
    pub physics: PhysicsConfig,
    /// `[graphics]` (empty until the M3 graphics unit fills `config/graphics.rs`).
    #[serde(skip_serializing_if = "GraphicsConfig::is_empty")]
    pub graphics: GraphicsConfig,
    /// `[controls]` (empty until the M3 controls unit fills `config/controls.rs`).
    #[serde(skip_serializing_if = "ControlsConfig::is_empty")]
    pub controls: ControlsConfig,
    /// `[cabinet]` (empty until the M3 cabinet unit fills `config/cabinet.rs`).
    #[serde(skip_serializing_if = "CabinetConfig::is_empty")]
    pub cabinet: CabinetConfig,
    /// Keys this build does not know, preserved verbatim at their place in
    /// the file: unknown top-level keys and tables, and unknown keys inside
    /// the known tables (e.g. `calibration.plunger.future_key` is stored as
    /// `extra["calibration"]["plunger"]["future_key"]`). Written back by
    /// [`AppConfig::save`] wherever they do not clash with a known setting.
    #[serde(flatten)]
    pub extra: toml::Table,
}

/// Whether an optional path is left out of the saved file: `None`, or a path
/// TOML text cannot hold (not valid UTF-8).
fn skip_path(p: &Option<PathBuf>) -> bool {
    p.as_deref().is_none_or(|p| p.to_str().is_none())
}

impl Default for AppConfig {
    fn default() -> Self {
        AppConfig {
            display_mode: DisplayMode::Single,
            playfield_display: 0,
            backglass_display: None,
            score_display_monitor: None,
            show_pip: false,
            backglass_pip: PipConfig {
                corner: PipCorner::TopRight,
                width_fraction: 0.25,
            },
            score_pip: PipConfig {
                corner: PipCorner::BottomRight,
                width_fraction: 0.25,
            },
            camera_preset: CameraPreset::Standard,
            camera_distance_m: crate::orchestrator::CustomCameraParams::default().distance_m,
            camera_height_m: crate::orchestrator::CustomCameraParams::default().height_m,
            camera_pitch_deg: crate::orchestrator::CustomCameraParams::default().pitch_deg,
            camera_fov_deg: crate::orchestrator::CustomCameraParams::default().fov_deg,
            camera_lateral_offset_m: crate::orchestrator::CustomCameraParams::default()
                .lateral_offset_m,
            camera_overrides: std::collections::BTreeMap::new(),
            score_display: ScoreDisplayKind::Dmd,
            input_profile: AUTO_PROFILE.to_owned(),
            staging_mode: StagingMode::Table,
            calibration: CalibrationConfig::default(),
            shadows: true,
            render_quality: None,
            wireframe: false,
            ui_scale: DEFAULT_UI_SCALE,
            audio: AudioConfig::default(),
            telemetry: TelemetryConfig::default(),
            telemetry_v2: false,
            dof: DofConfig::default(),
            game: GameConfig::default(),
            physics: PhysicsConfig::default(),
            graphics: GraphicsConfig::default(),
            controls: ControlsConfig::default(),
            cabinet: CabinetConfig::default(),
            tables_dir: None,
            last_table: None,
            extra: toml::Table::new(),
        }
    }
}

// Known keys of each table, for the unknown-key warnings.
const TOP_KEYS: &[&str] = &[
    "display_mode",
    "playfield_display",
    "backglass_display",
    "score_display_monitor",
    "show_pip",
    "backglass_pip",
    "score_pip",
    "camera_preset",
    "camera_distance_m",
    "camera_height_m",
    "camera_pitch_deg",
    "camera_fov_deg",
    "camera_lateral_offset_m",
    "camera_overrides",
    "score_display",
    "input_profile",
    "staging_mode",
    "calibration",
    "shadows",
    "render_quality",
    "wireframe",
    "ui_scale",
    "audio",
    "telemetry",
    "telemetry_v2",
    "dof",
    "tables_dir",
    "last_table",
    // Registered M3 sections (see `M3_SECTIONS`).
    "game",
    "physics",
    "graphics",
    "controls",
    "cabinet",
];

/// Dotted paths of every `f32` setting, written as shortest round-trip
/// decimals by [`AppConfig::to_toml_string`].
const F32_KEYS: [&[&str]; 18] = [
    &["camera_distance_m"],
    &["camera_height_m"],
    &["camera_pitch_deg"],
    &["camera_fov_deg"],
    &["camera_lateral_offset_m"],
    &["backglass_pip", "width_fraction"],
    &["score_pip", "width_fraction"],
    &["calibration", "plunger", "deadzone"],
    &["calibration", "plunger", "rest_tracking_per_s"],
    &["calibration", "plunger", "release_min_speed"],
    &["calibration", "nudge", "high_pass_hz"],
    &["calibration", "nudge", "gain"],
    &["calibration", "nudge", "curve_exponent"],
    &["calibration", "nudge", "deadzone"],
    &["calibration", "nudge", "max"],
    &["calibration", "dual_stage_lower"],
    &["calibration", "dual_stage_upper"],
    &["ui_scale"],
];
/// Known keys of the nested tables (dotted path, keys).
const SECTIONS: [(&[&str], &[&str]); 8] = [
    (&["backglass_pip"], PIP_KEYS),
    (&["score_pip"], PIP_KEYS),
    (&["calibration"], CALIBRATION_KEYS),
    (&["calibration", "plunger"], PLUNGER_KEYS),
    (&["calibration", "nudge"], NUDGE_KEYS),
    (&["audio"], AUDIO_KEYS),
    (&["telemetry"], TELEMETRY_KEYS),
    (&["dof"], DOF_KEYS),
];

/// The registered M3 sections, in one list: TOML table name and the keys
/// the section knows. A later unit fills its own `config/<name>.rs` (its
/// `KEYS`); this list never changes when a setting is added.
const M3_SECTIONS: [(&str, &[&str]); 5] = [
    ("game", game::KEYS),
    ("physics", physics::KEYS),
    ("graphics", graphics::KEYS),
    ("controls", controls::KEYS),
    ("cabinet", cabinet::KEYS),
];

/// `f32` setting paths of the registered M3 sections (see [`F32_KEYS`]).
const M3_F32_KEYS: [&[&[&str]]; 5] = [
    game::F32_KEYS,
    physics::F32_KEYS,
    graphics::F32_KEYS,
    controls::F32_KEYS,
    cabinet::F32_KEYS,
];

/// Every nested section with its known keys: the core ones, then the
/// registered M3 sections.
fn all_sections() -> impl Iterator<Item = (&'static [&'static str], &'static [&'static str])> {
    // Each M3 section is a one-element path.
    static PATHS: [[&str; 1]; 5] = [
        ["game"],
        ["physics"],
        ["graphics"],
        ["controls"],
        ["cabinet"],
    ];
    SECTIONS.iter().copied().chain(
        PATHS
            .iter()
            .zip(M3_SECTIONS)
            .map(|(p, (_, keys))| (p.as_slice(), keys)),
    )
}

impl AppConfig {
    /// The preserved-extra table of each registered M3 section, by name.
    fn m3_extras(&mut self) -> [(&'static str, &mut toml::Table); 5] {
        [
            ("game", &mut self.game.extra),
            ("physics", &mut self.physics.extra),
            ("graphics", &mut self.graphics.extra),
            ("controls", &mut self.controls.extra),
            ("cabinet", &mut self.cabinet.extra),
        ]
    }

    /// Moves the unknown keys `collect_unknown` stored under each M3 section
    /// name in [`extra`](Self::extra) into that section's own `extra`.
    fn adopt_m3_extras(&mut self) {
        let mut taken = Vec::new();
        for (name, _) in M3_SECTIONS {
            if let Some(toml::Value::Table(t)) = self.extra.remove(name) {
                taken.push((name, t));
            }
        }
        for (name, table) in self.m3_extras() {
            if let Some((_, t)) = taken.iter().find(|(n, _)| *n == name) {
                *table = t.clone();
            }
        }
    }

    /// Resets every out-of-range value to its default, pushing one
    /// [`ConfigWarning::InvalidValue`] each. Sections are checked in file
    /// order: camera, display, calibration, audio, telemetry, camera
    /// overrides, input profile, then the M3 sections.
    pub fn sanitize(&mut self, warnings: &mut Vec<ConfigWarning>) {
        let d = AppConfig::default();
        let w = warnings;
        camera::sanitize_custom(self, w);
        display::sanitize_monitors(self, &d, w);
        display::sanitize_scale_and_pips(self, &d, w);
        calibration::sanitize(self, &d, w);
        audio::sanitize(self, &d, w);
        telemetry::sanitize(self, &d, w);
        camera::sanitize_overrides(self, w);
        input::sanitize_profile(self, &d, w);
        self.game.sanitize(w);
        self.physics.sanitize(w);
        self.graphics.sanitize(w);
        self.controls.sanitize(w);
        self.cabinet.sanitize(w);
    }
}

/// Windows symlink and junction helpers of the tests.
#[cfg(all(test, windows))]
#[path = "../../../pin_assets/tests/fixtures/win_links.rs"]
mod win_links;

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// KP-006: `[telemetry]` and `[dof]` default to
    /// enabled, loopback port 35120; missing keys take their defaults.
    #[test]
    fn kp006_telemetry_and_dof_defaults() {
        let d = AppConfig::default();
        assert!(d.telemetry.enabled && d.dof.enabled);
        assert_eq!(d.telemetry.endpoint, "127.0.0.1:35120");
        assert_eq!(d.telemetry.endpoint, DEFAULT_TELEMETRY_ENDPOINT);
        let l = AppConfig::from_toml_str("[telemetry]\nenabled = false\n");
        assert_eq!(l.warnings, []);
        assert!(!l.config.telemetry.enabled);
        assert_eq!(l.config.telemetry.endpoint, DEFAULT_TELEMETRY_ENDPOINT);
        assert!(l.config.dof.enabled);
    }

    /// KP-006: the keys round-trip through `to_toml_string`, and unknown
    /// keys inside the new sections are kept and reported.
    #[test]
    fn kp006_telemetry_and_dof_round_trip() {
        let mut c = AppConfig::default();
        c.telemetry.enabled = false;
        c.telemetry.endpoint = "[::1]:40000".into();
        c.dof.enabled = false;
        let text = c.to_toml_string().unwrap();
        assert!(
            text.contains("[telemetry]") && text.contains("[dof]"),
            "{text}"
        );
        let l = AppConfig::from_toml_str(&text);
        assert_eq!(l.warnings, []);
        assert_eq!(l.config, c);
        let l = AppConfig::from_toml_str("[telemetry]\nfuture = 1\n[dof]\nfuture = 2\n");
        assert_eq!(
            l.warnings,
            [
                ConfigWarning::UnknownKey("telemetry.future".into()),
                ConfigWarning::UnknownKey("dof.future".into()),
            ]
        );
        let back = AppConfig::from_toml_str(&l.config.to_toml_string().unwrap());
        assert_eq!(back.config, l.config);
    }

    /// KP-006: a value of the wrong type, a section that is not a table or
    /// an empty endpoint takes its default with a warning; the rest of the
    /// file is kept.
    #[test]
    fn kp006_wrong_values_fall_back_with_a_warning() {
        let l = AppConfig::from_toml_str(
            "wireframe = true\n[telemetry]\nenabled = \"yes\"\nendpoint = 5\n[dof]\nenabled = 1\n",
        );
        assert!(l.config.wireframe);
        assert_eq!(l.config.telemetry, TelemetryConfig::default());
        assert_eq!(l.config.dof, DofConfig::default());
        let keys: Vec<&str> = l
            .warnings
            .iter()
            .filter_map(|w| match w {
                ConfigWarning::InvalidValue { key, .. } => Some(key.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            keys,
            ["dof.enabled", "telemetry.enabled", "telemetry.endpoint"]
        );
        let l = AppConfig::from_toml_str("telemetry = 3\ndof = \"off\"\n");
        assert_eq!(l.config, AppConfig::default());
        assert_eq!(l.warnings.len(), 2, "{:?}", l.warnings);
        for bad in ["", "   ", &"x".repeat(MAX_ENDPOINT_BYTES + 1)] {
            let l = AppConfig::from_toml_str(&format!("[telemetry]\nendpoint = {bad:?}\n"));
            assert_eq!(l.config.telemetry.endpoint, DEFAULT_TELEMETRY_ENDPOINT);
            assert!(
                l.warnings.iter().any(|w| matches!(
                    w,
                    ConfigWarning::InvalidValue { key, .. } if key == "telemetry.endpoint"
                )),
                "{:?}",
                l.warnings
            );
        }
    }

    /// A fresh scratch directory under the system temp dir, removed on drop.
    struct Scratch(PathBuf);

    impl Scratch {
        fn new(tag: &str) -> Scratch {
            use std::sync::atomic::{AtomicU32, Ordering};
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = std::env::temp_dir().join(format!(
                "kp_cfg131_{tag}_{}_{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        fn join(&self, p: impl AsRef<Path>) -> PathBuf {
            self.0.join(p)
        }

        /// Sorted entry names (to spot a left-over temporary file).
        fn names(&self, sub: &str) -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(self.0.join(sub))
                .unwrap()
                .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .collect();
            v.sort();
            v
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn shadows_opt_out_round_trips() {
        assert!(AppConfig::from_toml_str("").config.shadows);
        let disabled = AppConfig::from_toml_str("shadows = false");
        assert!(disabled.warnings.is_empty());
        assert!(!disabled.config.shadows);
        let saved = toml::to_string(&disabled.config).unwrap();
        assert!(!AppConfig::from_toml_str(&saved).config.shadows);
        let bad = AppConfig::from_toml_str("shadows = 1");
        assert!(!bad.warnings.is_empty());
        assert!(bad.config.shadows);
    }

    fn custom() -> AppConfig {
        let mut c = AppConfig {
            wireframe: true,
            ui_scale: 2.0,
            ..AppConfig::default()
        };
        c.calibration.plunger.deadzone = 0.1;
        c
    }

    fn invalid_keys(w: &[ConfigWarning]) -> Vec<&str> {
        w.iter()
            .filter_map(|w| match w {
                ConfigWarning::InvalidValue { key, .. } => Some(key.as_str()),
                _ => None,
            })
            .collect()
    }

    /// #131: saving through a symlink writes the
    /// link's target, the link stays a link and no temporary file is left in
    /// either directory.
    #[cfg(unix)]
    #[test]
    fn spec_4_4_save_writes_through_a_symlink() {
        let s = Scratch::new("symlink");
        std::fs::create_dir_all(s.join("real")).unwrap();
        std::fs::create_dir_all(s.join("links")).unwrap();
        let target = s.join("real/config.toml");
        AppConfig::default().save(&target).unwrap();
        let link = s.join("links/config.toml");
        // Relative link target.
        std::os::unix::fs::symlink("../real/config.toml", &link).unwrap();
        custom().save(&link).unwrap();
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink()
        );
        assert_eq!(AppConfig::load(&target).config, custom());
        assert_eq!(AppConfig::load(&link).config, custom());
        assert_eq!(s.names("real"), ["config.toml"]);
        assert_eq!(s.names("links"), ["config.toml"]);
        // Absolute link target.
        let abs = s.join("abs.toml");
        std::os::unix::fs::symlink(&target, &abs).unwrap();
        AppConfig::default().save(&abs).unwrap();
        assert!(std::fs::symlink_metadata(&abs).unwrap().is_symlink());
        assert_eq!(AppConfig::load(&target).config, AppConfig::default());
    }

    /// #131: chained links are followed to the end; a
    /// dangling link creates its target.
    #[cfg(unix)]
    #[test]
    fn spec_4_4_save_follows_chained_and_dangling_symlinks() {
        let s = Scratch::new("chain");
        let target = s.join("final.toml");
        std::os::unix::fs::symlink("final.toml", s.join("b.toml")).unwrap();
        std::os::unix::fs::symlink(s.join("b.toml"), s.join("a.toml")).unwrap();
        // Dangling: `final.toml` does not exist yet.
        custom().save(&s.join("a.toml")).unwrap();
        assert!(target.is_file());
        for l in ["a.toml", "b.toml"] {
            assert!(std::fs::symlink_metadata(s.join(l)).unwrap().is_symlink());
        }
        assert_eq!(AppConfig::load(&target).config, custom());
        assert_eq!(s.names(""), ["a.toml", "b.toml", "final.toml"]);
    }

    /// #131: a symlink loop (or a chain longer than
    /// `MAX_SYMLINK_HOPS`) is an error and writes nothing.
    #[cfg(unix)]
    #[test]
    fn spec_4_4_save_rejects_a_symlink_loop() {
        let s = Scratch::new("loop");
        std::os::unix::fs::symlink("y.toml", s.join("x.toml")).unwrap();
        std::os::unix::fs::symlink("x.toml", s.join("y.toml")).unwrap();
        assert!(custom().save(&s.join("x.toml")).is_err());
        assert_eq!(s.names(""), ["x.toml", "y.toml"]);
        // A chain of exactly MAX_SYMLINK_HOPS links is fine, one more is not.
        let n = MAX_SYMLINK_HOPS as usize;
        for i in 0..=n {
            std::os::unix::fs::symlink(format!("l{}", i + 1), s.join(format!("l{i}"))).unwrap();
        }
        assert!(custom().save(&s.join("l1")).is_ok());
        assert!(s.join(format!("l{}", n + 1)).is_file());
        std::fs::remove_file(s.join(format!("l{}", n + 1))).unwrap();
        assert!(custom().save(&s.join("l0")).is_err());
        assert!(!s.join(format!("l{}", n + 1)).exists());
    }

    /// Saving through Windows file symlinks (they need the privilege; see
    /// `win_links`): a relative and an absolute link are written through and
    /// stay links, chained links are followed and a dangling one creates its
    /// target, a loop or an over-long chain is an error that writes nothing.
    #[cfg(windows)]
    #[test]
    fn save_through_symlinks_on_windows() {
        // Relative and absolute link targets.
        let s = Scratch::new("symlink");
        std::fs::create_dir_all(s.join("real")).unwrap();
        std::fs::create_dir_all(s.join("links")).unwrap();
        let target = s.join("real/config.toml");
        AppConfig::default().save(&target).unwrap();
        let link = s.join("links/config.toml");
        if !win_links::symlink_file("..\\real\\config.toml", &link) {
            return;
        }
        custom().save(&link).unwrap();
        assert!(std::fs::symlink_metadata(&link).unwrap().is_symlink());
        assert_eq!(AppConfig::load(&target).config, custom());
        assert_eq!(AppConfig::load(&link).config, custom());
        assert_eq!(s.names("real"), ["config.toml"]);
        assert_eq!(s.names("links"), ["config.toml"]);
        let abs = s.join("abs.toml");
        assert!(win_links::symlink_file(&target, &abs));
        AppConfig::default().save(&abs).unwrap();
        assert!(std::fs::symlink_metadata(&abs).unwrap().is_symlink());
        assert_eq!(AppConfig::load(&target).config, AppConfig::default());

        // Chained and dangling.
        let s = Scratch::new("chain");
        let target = s.join("final.toml");
        assert!(win_links::symlink_file("final.toml", &s.join("b.toml")));
        assert!(win_links::symlink_file(s.join("b.toml"), &s.join("a.toml")));
        custom().save(&s.join("a.toml")).unwrap();
        assert!(target.is_file());
        for l in ["a.toml", "b.toml"] {
            assert!(std::fs::symlink_metadata(s.join(l)).unwrap().is_symlink());
        }
        assert_eq!(AppConfig::load(&target).config, custom());
        assert_eq!(s.names(""), ["a.toml", "b.toml", "final.toml"]);

        // A loop, and chains of MAX_SYMLINK_HOPS and one more links.
        let s = Scratch::new("loop");
        assert!(win_links::symlink_file("y.toml", &s.join("x.toml")));
        assert!(win_links::symlink_file("x.toml", &s.join("y.toml")));
        assert!(custom().save(&s.join("x.toml")).is_err());
        assert_eq!(s.names(""), ["x.toml", "y.toml"]);
        let n = MAX_SYMLINK_HOPS as usize;
        for i in 0..=n {
            assert!(win_links::symlink_file(
                format!("l{}", i + 1),
                &s.join(format!("l{i}"))
            ));
        }
        assert!(custom().save(&s.join("l1")).is_ok());
        assert!(s.join(format!("l{}", n + 1)).is_file());
        std::fs::remove_file(s.join(format!("l{}", n + 1))).unwrap();
        assert!(custom().save(&s.join("l0")).is_err());
        assert!(!s.join(format!("l{}", n + 1)).exists());
    }

    /// #131: an existing file's mode is kept (0600
    /// stays 0600, also through a symlink); a new file is not readable by
    /// group or others.
    #[cfg(unix)]
    #[test]
    fn spec_4_4_save_keeps_the_file_mode() {
        use std::os::unix::fs::PermissionsExt;
        let s = Scratch::new("mode");
        let path = s.join("config.toml");
        custom().save(&path).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&path) & 0o077, 0, "new file is {:o}", mode(&path));
        for m in [0o600, 0o640, 0o644] {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(m)).unwrap();
            AppConfig::default().save(&path).unwrap();
            assert_eq!(mode(&path), m);
        }
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = s.join("link.toml");
        std::os::unix::fs::symlink(&path, &link).unwrap();
        custom().save(&link).unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(AppConfig::load(&path).config, custom());
        assert_eq!(s.names(""), ["config.toml", "link.toml"]);
    }

    /// #131: no temporary file survives a save, a
    /// failed save, or a stale one left by a crash.
    #[test]
    fn spec_4_4_no_temp_file_remains() {
        let s = Scratch::new("tmp");
        let path = s.join("config.toml");
        // A stale temp file from a crashed save is replaced, not appended.
        std::fs::write(s.join(".config.toml.tmp"), b"garbage").unwrap();
        custom().save(&path).unwrap();
        assert_eq!(s.names(""), ["config.toml"]);
        assert_eq!(AppConfig::load(&path).config, custom());
        // The target is a non-empty directory: the rename fails.
        std::fs::create_dir_all(s.join("blocked/child")).unwrap();
        assert!(custom().save(&s.join("blocked")).is_err());
        assert_eq!(s.names(""), ["blocked", "config.toml"]);
        // No file name.
        assert!(custom().save(Path::new("/")).is_err());
    }

    /// #131: a `last_table` / `tables_dir` that is
    /// not valid UTF-8 does not fail the save; it is left out, every other
    /// setting is written and the in-memory value is unchanged.
    #[cfg(unix)]
    #[test]
    fn spec_4_4_non_utf8_paths_do_not_fail_the_save() {
        use std::os::unix::ffi::OsStrExt;
        let bad = PathBuf::from(std::ffi::OsStr::from_bytes(b"/t/bad_\xff\xfe.pinbundle"));
        let mut c = custom();
        c.last_table = Some(bad.clone());
        c.tables_dir = Some(bad.clone());
        let text = c.to_toml_string().expect("non-UTF-8 paths are left out");
        assert!(!text.contains("last_table") && !text.contains("tables_dir"));
        assert!(text.contains("wireframe = true"), "{text}");
        let s = Scratch::new("utf8");
        let path = s.join("config.toml");
        c.save(&path).unwrap();
        assert_eq!(c.last_table.as_deref(), Some(bad.as_path()));
        let back = AppConfig::load(&path);
        assert_eq!(back.warnings, []);
        let mut want = c.clone();
        want.last_table = None;
        want.tables_dir = None;
        assert_eq!(back.config, want);
        // A valid path next to a bad one is still written.
        c.tables_dir = Some("/t".into());
        let text = c.to_toml_string().unwrap();
        assert!(text.contains("tables_dir = \"/t\"") && !text.contains("last_table"));
    }

    /// The same on Windows, where a path that is not valid Unicode is
    /// ill-formed UTF-16 (a lone surrogate).
    #[cfg(windows)]
    #[test]
    fn non_unicode_paths_do_not_fail_the_save_on_windows() {
        use std::os::windows::ffi::OsStringExt;
        let mut wide: Vec<u16> = "\\t\\bad_".encode_utf16().collect();
        wide.push(0xD800);
        wide.extend(".pinbundle".encode_utf16());
        let bad = PathBuf::from(std::ffi::OsString::from_wide(&wide));
        assert!(bad.to_str().is_none());
        let mut c = custom();
        c.last_table = Some(bad.clone());
        c.tables_dir = Some(bad.clone());
        let text = c.to_toml_string().expect("non-Unicode paths are left out");
        assert!(!text.contains("last_table") && !text.contains("tables_dir"));
        assert!(text.contains("wireframe = true"), "{text}");
        let s = Scratch::new("utf16");
        let path = s.join("config.toml");
        c.save(&path).unwrap();
        assert_eq!(c.last_table.as_deref(), Some(bad.as_path()));
        let back = AppConfig::load(&path);
        assert_eq!(back.warnings, []);
        let mut want = c.clone();
        want.last_table = None;
        want.tables_dir = None;
        assert_eq!(back.config, want);
        // A valid path next to a bad one is still written.
        c.tables_dir = Some("/t".into());
        let text = c.to_toml_string().unwrap();
        assert!(text.contains("tables_dir = \"/t\"") && !text.contains("last_table"));
    }

    /// #131: preserved unknown keys keep datetimes as
    /// TOML datetimes (offset, local datetime, local date, local time; at the
    /// top level, in unknown tables, in arrays and in known sections).
    #[test]
    fn spec_4_4_unknown_datetimes_stay_datetimes() {
        let text = "released = 2024-05-06T07:08:09Z\n\
                    local = 2024-05-06T07:08:09\n\
                    day = 2024-05-06\n\
                    at = 07:08:09\n\
                    list = [2024-01-02, 1, \"s\"]\n\
                    [future]\n\
                    when = 1999-12-31T23:59:59.5+01:00\n\
                    [future.deep]\n\
                    t = 12:00:00\n\
                    [calibration]\n\
                    stamp = 2020-02-02\n";
        let l = AppConfig::from_toml_str(text);
        assert!(
            l.warnings
                .iter()
                .all(|w| matches!(w, ConfigWarning::UnknownKey(_))),
            "{:?}",
            l.warnings
        );
        let saved = l.config.to_toml_string().unwrap();
        let doc: toml::Table = saved.parse().unwrap();
        let want: toml::Table = text.parse().unwrap();
        let dt = |v: Option<&toml::Value>| matches!(v, Some(toml::Value::Datetime(_)));
        for k in ["released", "local", "day", "at"] {
            assert!(dt(doc.get(k)), "{k} in\n{saved}");
            assert_eq!(doc.get(k), want.get(k), "{k}");
        }
        assert_eq!(doc.get("list"), want.get("list"));
        assert!(dt(doc["list"].as_array().unwrap().first()));
        assert_eq!(doc.get("future"), want.get("future"), "{saved}");
        assert!(dt(doc["future"].get("when")));
        assert!(dt(doc["future"]["deep"].get("t")));
        assert!(dt(doc["calibration"].get("stamp")), "{saved}");
        assert!(saved.contains("released = 2024-05-06T07:08:09Z"), "{saved}");
        // And the second round trip is stable.
        let again = AppConfig::from_toml_str(&saved);
        assert_eq!(again.config.to_toml_string().unwrap(), saved);
    }

    /// #131: `deadzone = 0.1` is written as `0.1`
    /// and reloads bit-identical; `f64` values in unknown keys are untouched.
    #[test]
    fn spec_4_4_f32_written_as_shortest_decimal() {
        let l = AppConfig::from_toml_str(
            "ui_scale = 1.25\nfuture = 0.10000000149011612\n[calibration.plunger]\ndeadzone = 0.1\n",
        );
        assert_eq!(
            l.warnings,
            [ConfigWarning::UnknownKey("future".into())],
            "{:?}",
            l.warnings
        );
        assert_eq!(l.config.calibration.plunger.deadzone, 0.1f32);
        let text = l.config.to_toml_string().unwrap();
        assert!(text.contains("deadzone = 0.1\n"), "{text}");
        assert!(!text.contains("0.10000000149011612\n[") || text.contains("future"));
        assert!(text.contains("future = 0.10000000149011612"), "{text}");
        assert!(text.contains("ui_scale = 1.25"), "{text}");
        let back = AppConfig::from_toml_str(&text).config;
        assert_eq!(
            back.calibration.plunger.deadzone.to_bits(),
            0.1f32.to_bits()
        );
        // The defaults print short too (no 17-digit noise anywhere).
        let d = AppConfig::default().to_toml_string().unwrap();
        for line in d.lines() {
            if let Some((_, v)) = line.split_once(" = ")
                && let Ok(x) = v.parse::<f64>()
            {
                assert!(v.len() <= 12, "{line}");
                assert!(x.is_finite());
            }
        }
        assert_eq!(f32_value(-0.0).to_bits(), (-0.0f64).to_bits());
        assert!(f32_value(f32::NAN).is_nan());
    }

    proptest::proptest! {
        #![proptest_config(proptest::prelude::ProptestConfig {
            cases: 512,
            failure_persistence: None,
            ..proptest::prelude::ProptestConfig::default()
        })]

        /// #131: every in-range f32 setting saves
        /// and reloads bit-identical.
        #[test]
        fn spec_4_4_f32_settings_round_trip_exactly(
            dz in 0.0f32..=0.5,
            gain in 0.0f32..=10.0,
            rest in 0.0f32..=100.0,
            speed in 0.0f32..=1000.0,
            pip in MIN_PIP_WIDTH..=MAX_PIP_WIDTH,
            scale in MIN_UI_SCALE..=MAX_UI_SCALE,
            bits in proptest::prelude::any::<u32>(),
        ) {
            let mut c = AppConfig::default();
            c.calibration.plunger.deadzone = dz;
            c.calibration.nudge.gain = gain;
            c.calibration.plunger.rest_tracking_per_s = rest;
            c.calibration.plunger.release_min_speed = speed;
            c.backglass_pip.width_fraction = pip;
            c.ui_scale = scale;
            // Any finite f32 bit pattern, mapped into the deadzone range of
            // the nudge filter (0..=1) without losing low mantissa bits.
            let any = f32::from_bits(bits & 0x3f7f_ffff);
            c.calibration.nudge.deadzone = any;
            let text = c.to_toml_string().unwrap();
            let r = AppConfig::from_toml_str(&text);
            proptest::prop_assert!(r.warnings.is_empty(), "{:?}\n{}", r.warnings, text);
            let b = &r.config;
            for (x, y) in [
                (b.calibration.plunger.deadzone, dz),
                (b.calibration.nudge.gain, gain),
                (b.calibration.plunger.rest_tracking_per_s, rest),
                (b.calibration.plunger.release_min_speed, speed),
                (b.backglass_pip.width_fraction, pip),
                (b.ui_scale, scale),
                (b.calibration.nudge.deadzone, any),
            ] {
                proptest::prop_assert_eq!(x.to_bits(), y.to_bits(), "{}", text);
            }
            proptest::prop_assert_eq!(b.to_toml_string().unwrap(), text);
        }

        /// #131: `f32_value` is exact for every
        /// finite f32 bit pattern.
        #[test]
        fn spec_4_4_f32_value_is_exact(bits in proptest::prelude::any::<u32>()) {
            let x = f32::from_bits(bits);
            proptest::prop_assume!(x.is_finite());
            let d = f32_value(x);
            proptest::prop_assert_eq!((d as f32).to_bits(), x.to_bits());
            let printed: f64 = toml::Value::Float(d).to_string().parse().unwrap();
            proptest::prop_assert_eq!((printed as f32).to_bits(), x.to_bits());
        }
    }

    /// #131: `ui_scale` defaults to 1.0 (also when
    /// missing), keeps an in-range value, and resets a value that is out of
    /// range, NaN or of the wrong type with one `InvalidValue` warning.
    #[test]
    fn spec_4_4_ui_scale_key() {
        assert_eq!(AppConfig::default().ui_scale, DEFAULT_UI_SCALE);
        assert_eq!(DEFAULT_UI_SCALE, 1.0);
        assert!(TOP_KEYS.contains(&"ui_scale"));
        let l = AppConfig::from_toml_str("wireframe = true\n");
        assert_eq!((l.config.ui_scale, l.warnings.len()), (1.0, 0));
        for (v, want) in [("0.5", 0.5), ("2", 2.0), ("2.5", 2.5), ("4.0", 4.0)] {
            let l = AppConfig::from_toml_str(&format!("ui_scale = {v}\n"));
            assert_eq!(l.warnings, [], "{v}");
            assert_eq!(l.config.ui_scale, want);
        }
        for v in [
            "0.49", "4.01", "-1.0", "0", "nan", "inf", "-inf", "\"big\"", "[2.0]", "{}", "true",
        ] {
            let l = AppConfig::from_toml_str(&format!("ui_scale = {v}\nwireframe = true\n"));
            assert_eq!(l.config.ui_scale, DEFAULT_UI_SCALE, "{v}");
            assert!(l.config.wireframe, "{v}: the rest of the file is kept");
            assert_eq!(
                invalid_keys(&l.warnings),
                ["ui_scale"],
                "{v}: {:?}",
                l.warnings
            );
        }
        let mut c = AppConfig {
            ui_scale: f32::NAN,
            ..AppConfig::default()
        };
        let mut w = Vec::new();
        c.sanitize(&mut w);
        assert_eq!((c.ui_scale, invalid_keys(&w)), (1.0, vec!["ui_scale"]));
        let text = custom().to_toml_string().unwrap();
        assert!(text.contains("ui_scale = 2.0"), "{text}");
    }

    /// #115 KP-034: `show_pip` defaults to off, round-trips
    /// through the file, and a wrong type falls back alone with an
    /// `InvalidValue` warning (the rest of the file is kept); the topology
    /// plan does not depend on it.
    #[test]
    fn kp115_impl_show_pip_key() {
        assert!(!AppConfig::default().show_pip);
        assert!(TOP_KEYS.contains(&"show_pip"));
        let l = AppConfig::from_toml_str("show_pip = true\n");
        assert_eq!(l.warnings, []);
        assert!(l.config.show_pip);
        let text = l.config.to_toml_string().unwrap();
        assert!(text.contains("show_pip = true"), "{text}");
        assert_eq!(AppConfig::from_toml_str(&text).config, l.config);
        let text = AppConfig::default().to_toml_string().unwrap();
        assert!(text.contains("show_pip = false"), "{text}");
        for v in ["\"yes\"", "1", "[]", "{}"] {
            let l = AppConfig::from_toml_str(&format!("show_pip = {v}\nwireframe = true\n"));
            assert!(!l.config.show_pip, "{v}");
            assert!(l.config.wireframe, "{v}: the rest of the file is kept");
            assert_eq!(
                invalid_keys(&l.warnings),
                ["show_pip"],
                "{v}: {:?}",
                l.warnings
            );
        }
        let on = AppConfig {
            show_pip: true,
            ..AppConfig::default()
        };
        assert_eq!(on.topology_mode(), AppConfig::default().topology_mode());
    }
}
