//! `[cabinet]` section of `config.toml`: home-cabinet display layout (#539
//! KP-242).
//!
//! The monitors and the mode stay in the top-level keys (`display_mode`,
//! `playfield_display`, `backglass_display`, `score_display_monitor`);
//! `[cabinet]` holds the layout label, each role's rotation and mirror, the
//! playfield panel's physical size and the viewer's eye point.
//! Linux and macOS also store local USB feedback choices here. A section at
//! its defaults is never written (see [`CabinetConfig::is_empty`]), so
//! existing files and the default save stay byte-identical; an empty
//! `[cabinet]` table loads without a warning. Cabinet settings are
//! local to the app and never reach the simulation or a recording.

use super::*;
use crate::orchestrator::{CabinetCameraParams, CameraRig, ScreenRotation};
use pin_render::topology::{
    DisplayInfo, LAYOUT_PRESETS, LayoutSuggestion, RoleAssignment, RoleTransform, Rotation,
    SurfaceRole, TopologyError, TopologyPlan, plan_assignments, plan_topology, preset_by_id,
};

/// Known keys of `[cabinet]`; a key not listed is preserved and reported as
/// `cabinet.<key>`.
pub(super) const KEYS: &[&str] = &[
    "layout",
    "playfield_rotation",
    "backglass_rotation",
    "score_rotation",
    "playfield_mirror",
    "backglass_mirror",
    "score_mirror",
    "panel_width_mm",
    "panel_height_mm",
    "eye_x_m",
    "eye_y_m",
    "eye_z_m",
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    "feedback_enabled",
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    "feedback_bindings",
];

/// Dotted paths of the `f32` settings of `[cabinet]` (written as shortest
/// round-trip decimals).
pub(super) const F32_KEYS: &[&[&str]] = &[
    &["cabinet", "panel_width_mm"],
    &["cabinet", "panel_height_mm"],
    &["cabinet", "eye_x_m"],
    &["cabinet", "eye_y_m"],
    &["cabinet", "eye_z_m"],
];

/// The settings of `[cabinet]` (#539 KP-242). Every rotation, mirror and
/// eye change applies live (the render thread's camera rig and the
/// backglass / score windows); the monitors (top-level keys) apply at the
/// next start.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CabinetConfig {
    /// The layout preset id the roles came from
    /// ([`LAYOUT_PRESETS`](pin_render::topology::LAYOUT_PRESETS)) or
    /// [`CabinetConfig::CUSTOM_LAYOUT`] (default). Informational: it never
    /// changes behaviour by itself.
    pub layout: String,
    /// Playfield rotation, degrees clockwise (0, 90, 180 or 270): the
    /// Cabinet camera's screen rotation.
    pub playfield_rotation: u16,
    /// Backglass rotation on its own display (0, 90, 180 or 270).
    pub backglass_rotation: u16,
    /// Score display rotation on its own display (0, 90, 180 or 270).
    pub score_rotation: u16,
    /// Mirror the Cabinet camera's picture horizontally.
    pub playfield_mirror: bool,
    /// Mirror the backglass on its own display.
    pub backglass_mirror: bool,
    /// Mirror the score display on its own display.
    pub score_mirror: bool,
    /// Playfield panel active-area width (mm, along the screen's x as the
    /// OS presents it): 0 uses the reported size; else `50..=5000`.
    pub panel_width_mm: f32,
    /// Playfield panel active-area height (mm): 0 uses the reported size;
    /// else `50..=5000`.
    pub panel_height_mm: f32,
    /// Viewer's eye, table x (m, across the playfield; `-10..=10`).
    pub eye_x_m: f32,
    /// Viewer's eye, table y (m, up the playfield; negative in front of
    /// it; `-10..=10`).
    pub eye_y_m: f32,
    /// Viewer's eye height above the playfield plane (m, `0.05..=10`).
    pub eye_z_m: f32,
    /// Local opt-in for the binary USB profile. Never supplied by a table.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub feedback_enabled: bool,
    /// Ordered logical key to output assignments, for example `S1=2`.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub feedback_bindings: Vec<String>,
    /// Keys of `[cabinet]` this build does not know, preserved verbatim and
    /// written back by [`AppConfig::save`]. Not a serde field: filled when
    /// the file is loaded.
    #[serde(skip)]
    pub extra: toml::Table,
}

impl Default for CabinetConfig {
    fn default() -> Self {
        let [eye_x_m, eye_y_m, eye_z_m] = CabinetCameraParams::default().eye_table_m;
        CabinetConfig {
            layout: Self::CUSTOM_LAYOUT.to_owned(),
            playfield_rotation: 0,
            backglass_rotation: 0,
            score_rotation: 0,
            playfield_mirror: false,
            backglass_mirror: false,
            score_mirror: false,
            panel_width_mm: 0.0,
            panel_height_mm: 0.0,
            eye_x_m,
            eye_y_m,
            eye_z_m,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            feedback_enabled: false,
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            feedback_bindings: Vec::new(),
            extra: toml::Table::new(),
        }
    }
}

/// Whether `v` is a valid panel side: 0 or finite within
/// `MIN_PANEL_MM..=MAX_PANEL_MM`.
fn panel_mm_ok(v: f32) -> bool {
    v == 0.0
        || (v.is_finite()
            && (CabinetConfig::MIN_PANEL_MM..=CabinetConfig::MAX_PANEL_MM).contains(&v))
}

/// The roles, in menu order.
const ROLES: [SurfaceRole; 3] = [
    SurfaceRole::Playfield,
    SurfaceRole::Backglass,
    SurfaceRole::Score,
];

impl CabinetConfig {
    // Keep the native pending veto beside exactly the file the shared
    // settings writer will replace, including through a dangling link.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(in crate::ui) fn feedback_target(path: &std::path::Path) -> std::io::Result<PathBuf> {
        super::io::resolve_symlinks(path)
    }

    /// The `layout` value of a layout that matches no preset.
    pub const CUSTOM_LAYOUT: &'static str = "custom";
    /// Smallest panel side accepted (mm; 0 means "use the reported size").
    pub const MIN_PANEL_MM: f32 = 50.0;
    /// Largest panel side accepted (mm).
    pub const MAX_PANEL_MM: f32 = 5000.0;
    /// Largest eye x / y magnitude (m).
    pub const MAX_EYE_COORD_M: f32 = 10.0;
    /// Lowest eye height above the playfield plane (m).
    pub const MIN_EYE_Z_M: f32 = 0.05;
    /// Largest eye height (m).
    pub const MAX_EYE_Z_M: f32 = 10.0;

    /// Whether the section holds nothing worth writing: every setting at its
    /// default and no preserved unknown keys. An empty section is left out of
    /// the saved file.
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// Resets out-of-range values of this section to their defaults, one
    /// [`ConfigWarning::InvalidValue`] each (`cabinet.<key>`): a layout that
    /// is neither a preset id nor `"custom"`, a rotation other than
    /// 0/90/180/270, a panel side that is not 0 or within `50..=5000` mm, an
    /// eye coordinate that is not finite or outside ±10 m (height
    /// `0.05..=10` m).
    pub(super) fn sanitize(&mut self, w: &mut Vec<ConfigWarning>) {
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            if crate::feedback::parse_bindings(&self.feedback_bindings).is_none() {
                bad(
                    w,
                    "cabinet.feedback_bindings",
                    "expected up to eight unique assignments such as S1=2".to_owned(),
                );
                self.feedback_bindings.clear();
            }
            if self.feedback_enabled && self.feedback_bindings.is_empty() {
                bad(
                    w,
                    "cabinet.feedback_enabled",
                    "USB feedback needs at least one valid output assignment".to_owned(),
                );
                self.feedback_enabled = false;
            }
        }
        let d = CabinetConfig::default();
        if self.layout != Self::CUSTOM_LAYOUT && preset_by_id(&self.layout).is_none() {
            bad(
                w,
                "cabinet.layout",
                format!("{:?} is not a layout preset or \"custom\"", self.layout),
            );
            self.layout = d.layout.clone();
        }
        for (key, v) in [
            ("cabinet.playfield_rotation", &mut self.playfield_rotation),
            ("cabinet.backglass_rotation", &mut self.backglass_rotation),
            ("cabinet.score_rotation", &mut self.score_rotation),
        ] {
            if Rotation::from_degrees(*v).is_none() {
                bad(w, key, format!("{v} is not 0, 90, 180 or 270"));
                *v = 0;
            }
        }
        for (key, v) in [
            ("cabinet.panel_width_mm", &mut self.panel_width_mm),
            ("cabinet.panel_height_mm", &mut self.panel_height_mm),
        ] {
            if !panel_mm_ok(*v) {
                bad(
                    w,
                    key,
                    format!(
                        "{v} mm is not 0 or within {}..={}",
                        Self::MIN_PANEL_MM,
                        Self::MAX_PANEL_MM
                    ),
                );
                *v = 0.0;
            }
        }
        let xy = (-Self::MAX_EYE_COORD_M, Self::MAX_EYE_COORD_M);
        let z = (Self::MIN_EYE_Z_M, Self::MAX_EYE_Z_M);
        for (key, v, (lo, hi), def) in [
            ("cabinet.eye_x_m", &mut self.eye_x_m, xy, d.eye_x_m),
            ("cabinet.eye_y_m", &mut self.eye_y_m, xy, d.eye_y_m),
            ("cabinet.eye_z_m", &mut self.eye_z_m, z, d.eye_z_m),
        ] {
            if !(v.is_finite() && (lo..=hi).contains(v)) {
                bad(w, key, format!("{v} m is outside {lo}..={hi}"));
                *v = def;
            }
        }
    }

    /// The rotation of `role` (an invalid stored value reads as 0°).
    pub fn rotation(&self, role: SurfaceRole) -> Rotation {
        let d = match role {
            SurfaceRole::Playfield => self.playfield_rotation,
            SurfaceRole::Backglass => self.backglass_rotation,
            SurfaceRole::Score => self.score_rotation,
        };
        Rotation::from_degrees(d).unwrap_or_default()
    }

    /// Whether `role` is mirrored.
    pub fn mirror(&self, role: SurfaceRole) -> bool {
        match role {
            SurfaceRole::Playfield => self.playfield_mirror,
            SurfaceRole::Backglass => self.backglass_mirror,
            SurfaceRole::Score => self.score_mirror,
        }
    }

    /// The transform of `role` ([`rotation`](Self::rotation) and
    /// [`mirror`](Self::mirror)).
    pub fn transform(&self, role: SurfaceRole) -> RoleTransform {
        RoleTransform {
            rotation: self.rotation(role),
            mirror: self.mirror(role),
        }
    }

    /// Sets the transform of `role`.
    pub fn set_transform(&mut self, role: SurfaceRole, t: RoleTransform) {
        let deg = t.rotation.degrees();
        match role {
            SurfaceRole::Playfield => {
                self.playfield_rotation = deg;
                self.playfield_mirror = t.mirror;
            }
            SurfaceRole::Backglass => {
                self.backglass_rotation = deg;
                self.backglass_mirror = t.mirror;
            }
            SurfaceRole::Score => {
                self.score_rotation = deg;
                self.score_mirror = t.mirror;
            }
        }
    }

    /// The Cabinet camera's parameters: the eye point (table frame, m) and
    /// the playfield rotation, sanitised
    /// ([`CabinetCameraParams::sanitized`]).
    pub fn camera_params(&self) -> CabinetCameraParams {
        CabinetCameraParams {
            eye_table_m: [self.eye_x_m, self.eye_y_m, self.eye_z_m],
            rotation: ScreenRotation::from(self.rotation(SurfaceRole::Playfield)),
        }
        .sanitized()
    }

    /// The entered panel size `[width, height]` in mm, when both sides are
    /// set (non-zero and valid).
    pub fn entered_panel_mm(&self) -> Option<[f32; 2]> {
        let [w, h] = [self.panel_width_mm, self.panel_height_mm];
        (w != 0.0 && h != 0.0 && panel_mm_ok(w) && panel_mm_ok(h)).then_some([w, h])
    }

    /// The playfield panel size in mm used for true scale (physical size
    /// order: entered, then `reported` by the platform when both its sides
    /// are within `50..=5000` mm, then `None`: the Cabinet camera fits the
    /// playfield to the frame).
    pub fn panel_mm(&self, reported: Option<[f32; 2]>) -> Option<[f32; 2]> {
        self.entered_panel_mm()
            .or_else(|| reported.filter(|r| r.iter().all(|v| *v != 0.0 && panel_mm_ok(*v))))
    }

    /// Applies the Cabinet camera settings to `rig` at once: eye and
    /// rotation ([`camera_params`](Self::camera_params)), the panel of
    /// [`panel_mm`](Self::panel_mm) with the platform's `reported` playfield
    /// panel size, and the playfield mirror.
    pub fn apply_to_rig(&self, rig: &mut CameraRig, reported: Option<[f32; 2]>) {
        rig.set_cabinet(self.camera_params());
        rig.set_cabinet_panel(self.panel_mm(reported).and_then(CameraRig::panel_from_mm));
        rig.set_cabinet_mirror(self.playfield_mirror);
    }

    /// The camera preset in effect for the display mode and the chosen
    /// preset (#539 KP-242): multi-monitor (cabinet) mode with the default
    /// [`CameraPreset::Standard`] chosen gives [`CameraPreset::Cabinet`];
    /// any other choice wins.
    pub fn effective_camera_preset(mode: DisplayMode, chosen: CameraPreset) -> CameraPreset {
        if mode == DisplayMode::Multi && chosen == CameraPreset::Standard {
            CameraPreset::Cabinet
        } else {
            chosen
        }
    }

    /// The role assignments of `config` in cabinet mode: the playfield,
    /// backglass and score monitors of the top-level keys with this
    /// section's transforms (a role without a monitor is left out: it
    /// becomes a PiP).
    pub fn assignments(config: &AppConfig) -> Vec<RoleAssignment> {
        let c = &config.cabinet;
        let mut out = vec![RoleAssignment {
            role: SurfaceRole::Playfield,
            display: config.playfield_display as usize,
            transform: c.transform(SurfaceRole::Playfield),
        }];
        for (role, d) in [
            (SurfaceRole::Backglass, config.backglass_display),
            (SurfaceRole::Score, config.score_display_monitor),
        ] {
            if let Some(d) = d {
                out.push(RoleAssignment {
                    role,
                    display: d as usize,
                    transform: c.transform(role),
                });
            }
        }
        out
    }

    /// The topology plan of `config` on `displays`: in multi-monitor mode
    /// [`plan_assignments`] of [`assignments`](Self::assignments) (each
    /// window carries its role transform; the windows and viewports equal
    /// those of [`AppConfig::topology_mode`]), else the single-monitor plan.
    ///
    /// # Errors
    /// The planner's.
    pub fn plan(
        config: &AppConfig,
        displays: &[DisplayInfo],
    ) -> Result<TopologyPlan, TopologyError> {
        match config.display_mode {
            DisplayMode::Multi => plan_assignments(displays, &Self::assignments(config)),
            DisplayMode::Single => plan_topology(displays, &config.topology_mode()),
        }
    }

    /// Writes `suggestion` into `config` ("Suggest layout"): `display_mode`
    /// (single for the `"single"` preset, else multi), the three monitor
    /// keys, `[cabinet] layout` and every role's rotation and mirror (a
    /// role without a display gets no transform).
    pub fn apply_suggestion(config: &mut AppConfig, suggestion: &LayoutSuggestion) {
        let monitor = |role| {
            suggestion
                .display_of(role)
                .map(|d| u32::try_from(d).unwrap_or(u32::MAX).min(MAX_DISPLAY_INDEX))
        };
        config.display_mode = if suggestion.preset.id == "single" {
            DisplayMode::Single
        } else {
            DisplayMode::Multi
        };
        config.playfield_display = monitor(SurfaceRole::Playfield).unwrap_or(0);
        config.backglass_display = monitor(SurfaceRole::Backglass);
        config.score_display_monitor = monitor(SurfaceRole::Score);
        config.cabinet.layout = suggestion.preset.id.to_owned();
        for role in ROLES {
            let t = suggestion
                .assignments
                .iter()
                .find(|a| a.role == role)
                .map_or(RoleTransform::NONE, |a| a.transform);
            config.cabinet.set_transform(role, t);
        }
    }

    /// The layout choices the menu cycles: every preset id, then `"custom"`.
    pub fn layout_choices() -> [&'static str; LAYOUT_PRESETS.len() + 1] {
        core::array::from_fn(|i| LAYOUT_PRESETS.get(i).map_or(Self::CUSTOM_LAYOUT, |p| p.id))
    }

    /// Applies preset `id` to the roles' transforms (its playfield
    /// rotation, no mirrors) and records it as the layout; `"custom"` only
    /// records the label. Monitors are not changed ("Suggest layout" sets
    /// them). An unknown id changes nothing.
    pub fn apply_preset(&mut self, id: &str) {
        if id == Self::CUSTOM_LAYOUT {
            self.layout = Self::CUSTOM_LAYOUT.to_owned();
            return;
        }
        let Some(p) = preset_by_id(id) else {
            return;
        };
        self.layout = p.id.to_owned();
        for role in ROLES {
            self.set_transform(role, p.default_transform(role));
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod feedback_tests {
    use super::*;
    use proptest::prelude::*;

    fn invalid(warnings: &[ConfigWarning], name: &str) -> bool {
        warnings
            .iter()
            .any(|w| matches!(w, ConfigWarning::InvalidValue { key, .. } if key == name))
    }

    /// #542 D2. Defaults do not change the existing byte stream. Populated
    /// controls round trip with display settings and unknown datetimes.
    #[test]
    fn preferences_are_independent_and_omit_defaults() {
        let default = AppConfig::default().to_toml_string().unwrap();
        assert!(!default.contains("[cabinet]"));
        let text = "[cabinet]\nplayfield_rotation = 90\nfuture = 1979-05-27T07:32:00Z\n";
        let load = AppConfig::from_toml_str(text);
        assert!(
            matches!(load.warnings.as_slice(), [ConfigWarning::UnknownKey(name)] if name == "cabinet.future")
        );
        let mut cfg = load.config;
        let old = cfg.to_toml_string().unwrap();
        assert!(!old.contains("feedback_"));
        assert!(old.contains("future = 1979-05-27T07:32:00Z"));
        cfg.cabinet.feedback_bindings = [
            "E65535=4", "W0=3", "S0=1", "L0=7", "G0=5", "E0=6", "S1=8", "W65535=2",
        ]
        .map(str::to_owned)
        .to_vec();
        let bindings = cfg.to_toml_string().unwrap();
        assert!(bindings.contains("feedback_bindings"));
        assert!(!bindings.contains("feedback_enabled"));
        cfg.cabinet.feedback_enabled = true;
        let enabled = cfg.to_toml_string().unwrap();
        assert!(enabled.contains("feedback_enabled = true"));
        let decoded = AppConfig::from_toml_str(&enabled);
        assert_eq!(decoded.config, cfg);
        assert_eq!(decoded.config.to_toml_string().unwrap(), enabled);
        cfg.cabinet.feedback_bindings.clear();
        let no_bindings = cfg.to_toml_string().unwrap();
        assert!(!no_bindings.contains("feedback_bindings"));
        let rejected = AppConfig::from_toml_str(&no_bindings);
        assert!(invalid(&rejected.warnings, "cabinet.feedback_enabled"));
        assert_eq!(rejected.config.to_toml_string().unwrap(), old);
    }

    /// #542 D2. Wrong types and malformed, duplicate or oversized lists
    /// fail as a unit, while adjacent known and future keys survive.
    #[test]
    fn unsafe_consent_is_never_partially_kept() {
        for bad in [
            "true",
            "['W0=1', 3]",
            "['W0=1','E2=1']",
            "['W0=1','W0=2']",
            "['S1=1','S2=2','S3=3','S4=4','S5=5','S6=6','S7=7','S8=8','S9=9']",
            "['S1=1','W01=2']",
            "['L+0=1']",
            "['G-1=1']",
            "['G65536=1']",
            "['W=1']",
            "['s1=1']",
            "['S١=1']",
            "['S1=⑴']",
            "['S2=9']",
            "['S1=0']",
            "['S1=01']",
            "['E1=2 ']",
            "[' E1=2']",
            "['L1=2x']",
            "['P1=3']",
        ] {
            let text = format!(
                "[cabinet]\nplayfield_mirror=true\nfeedback_enabled=true\nfeedback_bindings={bad}\nfuture=nan"
            );
            let load = AppConfig::from_toml_str(&text);
            assert!(
                invalid(&load.warnings, "cabinet.feedback_bindings"),
                "{bad}"
            );
            assert!(invalid(&load.warnings, "cabinet.feedback_enabled"), "{bad}");
            let c = load.config.cabinet;
            assert!(!c.feedback_enabled && c.feedback_bindings.is_empty());
            assert!(c.playfield_mirror && c.extra["future"].as_float().unwrap().is_nan());
        }
        for bad in ["1", "'yes'", "[]"] {
            let text = format!("[cabinet]\nfeedback_enabled={bad}\nfeedback_bindings=['S1=2']");
            let load = AppConfig::from_toml_str(&text);
            assert!(invalid(&load.warnings, "cabinet.feedback_enabled"));
            assert!(!load.config.cabinet.feedback_enabled);
            assert_eq!(load.config.cabinet.feedback_bindings, ["S1=2"]);
        }
        let malformed = AppConfig::from_toml_bytes(&[0xff]);
        assert!(matches!(
            malformed.warnings.as_slice(),
            [ConfigWarning::Corrupt(_)]
        ));
        let over = AppConfig::from_toml_bytes(&vec![0; 1_048_577]);
        assert!(matches!(
            over.warnings.as_slice(),
            [ConfigWarning::TooLarge(1_048_577)]
        ));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(48))]

        /// #542 D2, R11. Bounded arbitrary bytes through the real parser,
        /// and structured assignment lists through both TOML and policy.
        #[test]
        fn bounded_config_inputs(bytes in proptest::collection::vec(any::<u8>(), 0..512),
            rows in proptest::collection::vec("[SWLEGQ0-9=+ -]{0,11}", 0..12)) {
            let mut text = b"[cabinet]\nfeedback_enabled=true\nfeedback_bindings=".to_vec();
            text.extend(bytes);
            let load = AppConfig::from_toml_bytes(&text);
            let cfg = load.config.cabinet;
            prop_assert!(!cfg.feedback_enabled || !cfg.feedback_bindings.is_empty());
            let mut candidate = AppConfig::default();
            candidate.cabinet.feedback_enabled = true;
            candidate.cabinet.feedback_bindings.clone_from(&rows);
            let save = candidate.to_toml_string().unwrap();
            let decoded = AppConfig::from_toml_str(&save).config.cabinet;
            let valid = !rows.is_empty() && crate::feedback::parse_bindings(&rows).is_some();
            prop_assert_eq!(decoded.feedback_enabled, valid);
            if valid {
                prop_assert_eq!(decoded.feedback_bindings, rows);
            } else {
                prop_assert!(decoded.feedback_bindings.is_empty());
            }
        }
    }
}
