//! Camera settings of `config.toml`: the global preset, the custom camera
//! parameters and the per-table camera overrides.

use super::overrides::{self, OverrideSpec};
use super::*;

/// Playfield camera presets: the twelve
/// desktop presets in the order, then Custom and
/// Cabinet. The TOML id of each is its snake_case name
/// (`standard`, `standard_low`, ..., `cabinet`); the pre-#101 id `desktop`
/// still loads, as [`Standard`](Self::Standard), and is written back as
/// `standard`. The view's own enum is
/// [`orchestrator::CameraPreset`](crate::orchestrator::CameraPreset)
/// ([`to_view`](Self::to_view), [`from_view`](Self::from_view)).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraPreset {
    /// 1 Standard (the default): whole playfield, whole backbox.
    #[default]
    #[serde(alias = "desktop")]
    Standard,
    /// 2 Standard Low: whole playfield and the score display.
    StandardLow,
    /// 3 Full Machine: the whole machine including legs and floor contact.
    FullMachine,
    /// 4 High Overhead: whole playfield, backbox out of frame.
    HighOverhead,
    /// 5 Top-Down: whole playfield along the playfield normal.
    TopDown,
    /// 6 Close Playfield: whole playfield filling the window height.
    ClosePlayfield,
    /// 7 Flipper Zone (ball-following).
    FlipperZone,
    /// 8 Follow Close (ball-following, 300 mm around the ball).
    FollowClose,
    /// 9 Follow Wide (ball-following, half the playfield).
    FollowWide,
    /// 10 Left Three-Quarter: whole playfield and the left cabinet side.
    LeftThreeQuarter,
    /// 11 Right Three-Quarter: whole playfield and the right cabinet side.
    RightThreeQuarter,
    /// 12 Backbox Showcase: whole backbox and the top third of the playfield.
    BackboxShowcase,
    /// The player's own camera (not in the desktop cycle).
    Custom,
    /// A cabinet's flat playfield monitor (not in the desktop
    /// cycle).
    Cabinet,
}

impl CameraPreset {
    /// Every preset, in menu order (the desktop presets, then Custom and
    /// Cabinet).
    pub const ALL: [CameraPreset; 14] = [
        CameraPreset::Standard,
        CameraPreset::StandardLow,
        CameraPreset::FullMachine,
        CameraPreset::HighOverhead,
        CameraPreset::TopDown,
        CameraPreset::ClosePlayfield,
        CameraPreset::FlipperZone,
        CameraPreset::FollowClose,
        CameraPreset::FollowWide,
        CameraPreset::LeftThreeQuarter,
        CameraPreset::RightThreeQuarter,
        CameraPreset::BackboxShowcase,
        CameraPreset::Custom,
        CameraPreset::Cabinet,
    ];

    /// The twelve desktop presets in the order: `F1`..`F12`
    /// select them and `V` / `B` cycle through them.
    pub const DESKTOP: [CameraPreset; 12] = [
        CameraPreset::Standard,
        CameraPreset::StandardLow,
        CameraPreset::FullMachine,
        CameraPreset::HighOverhead,
        CameraPreset::TopDown,
        CameraPreset::ClosePlayfield,
        CameraPreset::FlipperZone,
        CameraPreset::FollowClose,
        CameraPreset::FollowWide,
        CameraPreset::LeftThreeQuarter,
        CameraPreset::RightThreeQuarter,
        CameraPreset::BackboxShowcase,
    ];

    /// Display label: the name.
    pub const fn label(self) -> &'static str {
        match self {
            CameraPreset::Standard => "Standard",
            CameraPreset::StandardLow => "Standard Low",
            CameraPreset::FullMachine => "Full Machine",
            CameraPreset::HighOverhead => "High Overhead",
            CameraPreset::TopDown => "Top-Down",
            CameraPreset::ClosePlayfield => "Close Playfield",
            CameraPreset::FlipperZone => "Flipper Zone",
            CameraPreset::FollowClose => "Follow Close",
            CameraPreset::FollowWide => "Follow Wide",
            CameraPreset::LeftThreeQuarter => "Left Three-Quarter",
            CameraPreset::RightThreeQuarter => "Right Three-Quarter",
            CameraPreset::BackboxShowcase => "Backbox Showcase",
            CameraPreset::Custom => "Custom",
            CameraPreset::Cabinet => "Cabinet",
        }
    }

    /// Desktop preset `i` (`F1` is 0): `Some` for `0..12`.
    pub fn from_desktop_index(i: usize) -> Option<CameraPreset> {
        CameraPreset::DESKTOP.get(i).copied()
    }

    /// Position in [`DESKTOP`](Self::DESKTOP), `None` for Custom and Cabinet.
    pub fn desktop_index(self) -> Option<usize> {
        CameraPreset::DESKTOP.iter().position(|p| *p == self)
    }

    /// The next desktop preset (`V`, D-pad right), wrapping after Backbox
    /// Showcase. From Custom or Cabinet (not in the desktop cycle) the cycle restarts at Standard.
    pub fn next_desktop(self) -> CameraPreset {
        match self.desktop_index() {
            Some(i) => CameraPreset::DESKTOP[(i + 1) % CameraPreset::DESKTOP.len()],
            None => CameraPreset::DESKTOP[0],
        }
    }

    /// The previous desktop preset (`B`, D-pad left), wrapping before
    /// Standard. From Custom or Cabinet the cycle restarts at Backbox
    /// Showcase.
    pub fn prev_desktop(self) -> CameraPreset {
        let n = CameraPreset::DESKTOP.len();
        match self.desktop_index() {
            Some(i) => CameraPreset::DESKTOP[(i + n - 1) % n],
            None => CameraPreset::DESKTOP[n - 1],
        }
    }

    /// The view's preset of the same name.
    pub fn to_view(self) -> crate::orchestrator::CameraPreset {
        use crate::orchestrator::CameraPreset as V;
        match self {
            CameraPreset::Standard => V::Standard,
            CameraPreset::StandardLow => V::StandardLow,
            CameraPreset::FullMachine => V::FullMachine,
            CameraPreset::HighOverhead => V::HighOverhead,
            CameraPreset::TopDown => V::TopDown,
            CameraPreset::ClosePlayfield => V::ClosePlayfield,
            CameraPreset::FlipperZone => V::FlipperZone,
            CameraPreset::FollowClose => V::FollowClose,
            CameraPreset::FollowWide => V::FollowWide,
            CameraPreset::LeftThreeQuarter => V::LeftThreeQuarter,
            CameraPreset::RightThreeQuarter => V::RightThreeQuarter,
            CameraPreset::BackboxShowcase => V::BackboxShowcase,
            CameraPreset::Custom => V::Custom,
            CameraPreset::Cabinet => V::Cabinet,
        }
    }

    /// The config preset of the view's preset `p` (inverse of
    /// [`to_view`](Self::to_view)).
    pub fn from_view(p: crate::orchestrator::CameraPreset) -> CameraPreset {
        use crate::orchestrator::CameraPreset as V;
        match p {
            V::Standard => CameraPreset::Standard,
            V::StandardLow => CameraPreset::StandardLow,
            V::FullMachine => CameraPreset::FullMachine,
            V::HighOverhead => CameraPreset::HighOverhead,
            V::TopDown => CameraPreset::TopDown,
            V::ClosePlayfield => CameraPreset::ClosePlayfield,
            V::FlipperZone => CameraPreset::FlipperZone,
            V::FollowClose => CameraPreset::FollowClose,
            V::FollowWide => CameraPreset::FollowWide,
            V::LeftThreeQuarter => CameraPreset::LeftThreeQuarter,
            V::RightThreeQuarter => CameraPreset::RightThreeQuarter,
            V::BackboxShowcase => CameraPreset::BackboxShowcase,
            V::Custom => CameraPreset::Custom,
            V::Cabinet => CameraPreset::Cabinet,
        }
    }
}

/// How the per-table camera overrides (`[camera_overrides]`) are read and
/// checked; warning keys and texts are the same as before the generic
/// override helper existed.
pub(super) const CAMERA_OVERRIDES: OverrideSpec = OverrideSpec {
    section: "camera_overrides",
    value_name: "a camera preset id",
    plural: "camera overrides",
    cap: MAX_CAMERA_OVERRIDES,
};

impl AppConfig {
    /// The camera preset for table `table_id` (its `meta.id`): its override
    /// in [`camera_overrides`](Self::camera_overrides) if there is one,
    /// else the global [`camera_preset`](Self::camera_preset).
    pub fn camera_for(&self, table_id: &str) -> CameraPreset {
        overrides::get_or(&self.camera_overrides, table_id, self.camera_preset)
    }

    /// The bounded custom camera passed to the renderer.
    pub fn custom_camera(&self) -> crate::orchestrator::CustomCameraParams {
        crate::orchestrator::CustomCameraParams {
            distance_m: self.camera_distance_m,
            height_m: self.camera_height_m,
            pitch_deg: self.camera_pitch_deg,
            fov_deg: self.camera_fov_deg,
            lateral_offset_m: self.camera_lateral_offset_m,
        }
        .clamped()
    }
}

/// Clamps the custom camera values to their bounds, one warning each.
pub(super) fn sanitize_custom(c: &mut AppConfig, w: &mut Vec<ConfigWarning>) {
    let custom = c.custom_camera();
    for (key, stored, bounded) in [
        (
            "camera_distance_m",
            &mut c.camera_distance_m,
            custom.distance_m,
        ),
        ("camera_height_m", &mut c.camera_height_m, custom.height_m),
        (
            "camera_pitch_deg",
            &mut c.camera_pitch_deg,
            custom.pitch_deg,
        ),
        ("camera_fov_deg", &mut c.camera_fov_deg, custom.fov_deg),
        (
            "camera_lateral_offset_m",
            &mut c.camera_lateral_offset_m,
            custom.lateral_offset_m,
        ),
    ] {
        if *stored != bounded {
            bad(w, key, format!("adjusted {stored} to {bounded}"));
            *stored = bounded;
        }
    }
}

/// Drops camera overrides with a bad table id or beyond the cap, with one
/// summary warning (see [`overrides::retain_valid`]).
pub(super) fn sanitize_overrides(c: &mut AppConfig, w: &mut Vec<ConfigWarning>) {
    overrides::retain_valid(&mut c.camera_overrides, &CAMERA_OVERRIDES, w);
}

/// Removes `camera_overrides` from `raw` and returns its valid entries (see
/// [`overrides::take_table`]).
pub(super) fn take_camera_overrides(
    raw: &mut toml::Table,
    w: &mut Vec<ConfigWarning>,
) -> std::collections::BTreeMap<String, CameraPreset> {
    overrides::take_table(raw, &CAMERA_OVERRIDES, w)
}
