//! Display settings of `config.toml`: monitors, picture-in-picture
//! placement, the preferred score display kind and the menu scale.

use super::*;

/// Single window with picture-in-picture, or one window per monitor.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DisplayMode {
    /// One window; backglass and score display are PiP rectangles.
    #[default]
    Single,
    /// Cabinet: playfield, backglass and score display on their own monitors
    /// where assigned (a role without a monitor falls back to a PiP).
    Multi,
}

/// Window corner a PiP is anchored to (mirror of [`Corner`] with serde names).
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PipCorner {
    /// Top-left.
    TopLeft,
    /// Top-right.
    TopRight,
    /// Bottom-left.
    BottomLeft,
    /// Bottom-right.
    BottomRight,
}

impl PipCorner {
    /// Every corner, in menu cycling order.
    pub const ALL: [PipCorner; 4] = [
        PipCorner::TopLeft,
        PipCorner::TopRight,
        PipCorner::BottomLeft,
        PipCorner::BottomRight,
    ];

    /// The topology corner.
    pub const fn to_corner(self) -> Corner {
        match self {
            PipCorner::TopLeft => Corner::TopLeft,
            PipCorner::TopRight => Corner::TopRight,
            PipCorner::BottomLeft => Corner::BottomLeft,
            PipCorner::BottomRight => Corner::BottomRight,
        }
    }

    /// Display label.
    pub const fn label(self) -> &'static str {
        match self {
            PipCorner::TopLeft => "Top left",
            PipCorner::TopRight => "Top right",
            PipCorner::BottomLeft => "Bottom left",
            PipCorner::BottomRight => "Bottom right",
        }
    }
}

/// Smallest PiP width fraction the config accepts.
pub const MIN_PIP_WIDTH: f32 = 0.05;
/// Largest PiP width fraction the config accepts.
pub const MAX_PIP_WIDTH: f32 = 1.0;

/// Where a PiP sits and how wide it is.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PipConfig {
    /// Anchor corner.
    pub corner: PipCorner,
    /// Width as a fraction of the window width, [`MIN_PIP_WIDTH`]..=[`MAX_PIP_WIDTH`].
    pub width_fraction: f32,
}

impl PipConfig {
    /// The topology placement.
    pub fn to_placement(self) -> PipPlacement {
        PipPlacement {
            corner: self.corner.to_corner(),
            width_fraction: self.width_fraction,
        }
    }
}

/// Score display technology the player prefers.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScoreDisplayKind {
    /// Dot-matrix display.
    #[default]
    Dmd,
    /// Full-colour LCD.
    Lcd,
}

impl ScoreDisplayKind {
    /// Display label.
    pub const fn label(self) -> &'static str {
        match self {
            ScoreDisplayKind::Dmd => "DMD",
            ScoreDisplayKind::Lcd => "LCD",
        }
    }
}

/// Known keys of a `[backglass_pip]` / `[score_pip]` table.
pub(super) const PIP_KEYS: &[&str] = &["corner", "width_fraction"];

/// Largest monitor index the config accepts.
pub const MAX_DISPLAY_INDEX: u32 = 15;

/// Default menu scale ([`AppConfig::ui_scale`]): the menu at its designed size.
pub const DEFAULT_UI_SCALE: f32 = 1.0;
/// Smallest accepted [`AppConfig::ui_scale`].
pub const MIN_UI_SCALE: f32 = 0.5;
/// Largest accepted [`AppConfig::ui_scale`] (a 4K cabinet monitor viewed
/// from a distance).
pub const MAX_UI_SCALE: f32 = 4.0;

/// A `[*_pip]` table as written: every key optional.
#[derive(Deserialize)]
pub(super) struct PartialPip {
    corner: Option<PipCorner>,
    width_fraction: Option<f32>,
}

impl PartialPip {
    fn or(self, d: PipConfig) -> PipConfig {
        PipConfig {
            corner: self.corner.unwrap_or(d.corner),
            width_fraction: self.width_fraction.unwrap_or(d.width_fraction),
        }
    }
}

pub(super) fn de_backglass_pip<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<PipConfig, D::Error> {
    Ok(PartialPip::deserialize(d)?.or(AppConfig::default().backglass_pip))
}

pub(super) fn de_score_pip<'de, D: serde::Deserializer<'de>>(d: D) -> Result<PipConfig, D::Error> {
    Ok(PartialPip::deserialize(d)?.or(AppConfig::default().score_pip))
}

/// Warning text of a monitor index past [`MAX_DISPLAY_INDEX`].
pub(super) fn monitor_msg(i: u32) -> String {
    format!("{i} is not a monitor index 0..={MAX_DISPLAY_INDEX}")
}

impl AppConfig {
    /// The display topology these settings describe.
    pub fn topology_mode(&self) -> TopologyMode {
        let display = self.playfield_display as usize;
        match self.display_mode {
            DisplayMode::Single => TopologyMode::SingleMonitor {
                display,
                backglass: self.backglass_pip.to_placement(),
                score: self.score_pip.to_placement(),
            },
            DisplayMode::Multi => TopologyMode::Cabinet {
                playfield: display,
                backglass: self.backglass_display.map(|d| d as usize),
                score: self.score_display_monitor.map(|d| d as usize),
            },
        }
    }
}

/// Resets an out-of-range monitor index to its default, with one warning
/// each (first half of the display checks of [`AppConfig::sanitize`]).
pub(super) fn sanitize_monitors(c: &mut AppConfig, d: &AppConfig, w: &mut Vec<ConfigWarning>) {
    if c.playfield_display > MAX_DISPLAY_INDEX {
        bad(w, "playfield_display", monitor_msg(c.playfield_display));
        c.playfield_display = d.playfield_display;
    }
    for (key, v) in [
        ("backglass_display", &mut c.backglass_display),
        ("score_display_monitor", &mut c.score_display_monitor),
    ] {
        if let Some(i) = *v
            && i > MAX_DISPLAY_INDEX
        {
            bad(w, key, monitor_msg(i));
            *v = None;
        }
    }
}

/// Range checks of `ui_scale` and the two PiP widths, one warning each
/// (second half of the display checks of [`AppConfig::sanitize`]).
pub(super) fn sanitize_scale_and_pips(
    c: &mut AppConfig,
    d: &AppConfig,
    w: &mut Vec<ConfigWarning>,
) {
    let (pw, sw) = (MIN_PIP_WIDTH, MAX_PIP_WIDTH);
    let checks: [(&str, &mut f32, f32, f32, f32); 3] = [
        (
            "ui_scale",
            &mut c.ui_scale,
            MIN_UI_SCALE,
            MAX_UI_SCALE,
            d.ui_scale,
        ),
        (
            "backglass_pip.width_fraction",
            &mut c.backglass_pip.width_fraction,
            pw,
            sw,
            d.backglass_pip.width_fraction,
        ),
        (
            "score_pip.width_fraction",
            &mut c.score_pip.width_fraction,
            pw,
            sw,
            d.score_pip.width_fraction,
        ),
    ];
    for (key, v, lo, hi, dv) in checks {
        if !(v.is_finite() && *v >= lo && *v <= hi) {
            bad(w, key, format!("{v} is outside {lo}..={hi}"));
            *v = dv;
        }
    }
}
