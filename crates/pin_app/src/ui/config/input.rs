//! Input settings of `config.toml`: the input profile and the flipper
//! staging mode.

use super::*;

/// Input profile value meaning "pick the built-in profile per device"
/// (`pin_input::detect`).
pub const AUTO_PROFILE: &str = "auto";

/// How cabinet buttons drive the table's flippers.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StagingMode {
    /// Use each flipper's staging from `table.toml`.
    #[default]
    Table,
    /// Every button-driven flipper becomes a dedicated button
    /// (dual-stage flippers use the button of their stage).
    Dedicated,
    /// Analog dual-stage buttons: left/right flippers (lower and upper) follow
    /// the left/right analog axis with the configured thresholds.
    DualStage,
}

impl StagingMode {
    /// Every mode, in menu cycling order.
    pub const ALL: [StagingMode; 3] = [
        StagingMode::Table,
        StagingMode::Dedicated,
        StagingMode::DualStage,
    ];

    /// Display label.
    pub const fn label(self) -> &'static str {
        match self {
            StagingMode::Table => "Table default",
            StagingMode::Dedicated => "Dedicated buttons",
            StagingMode::DualStage => "Dual-stage analog",
        }
    }

    /// The staging a flipper gets under this mode. `table` is the flipper's
    /// staging from `table.toml`, `stage` its stage (lower/upper). Auto
    /// "Thing Flip" flippers and flippers on non-flipper buttons (e.g.
    /// `action`) keep their table staging in every mode.
    pub fn resolve(
        self,
        table: FlipperStagingMode,
        stage: FlipperStage,
        lower_threshold: f32,
        upper_threshold: f32,
    ) -> FlipperStagingMode {
        let side = |input: CabinetInput| match input {
            CabinetInput::LeftFlipper | CabinetInput::LeftUpper => Some(false),
            CabinetInput::RightFlipper | CabinetInput::RightUpper => Some(true),
            _ => None,
        };
        let axis_side = |axis: CabinetAxis| match axis {
            CabinetAxis::LeftFlipper => Some(false),
            CabinetAxis::RightFlipper => Some(true),
            _ => None,
        };
        let flipper_side = match table {
            FlipperStagingMode::DedicatedButton(i) | FlipperStagingMode::ParallelLinked(i) => {
                side(i)
            }
            FlipperStagingMode::DualStageThreshold { axis, .. } => axis_side(axis),
            FlipperStagingMode::AutoSensorThingFlip { .. } => None,
        };
        let Some(right) = flipper_side else {
            return table;
        };
        match self {
            StagingMode::Table => table,
            StagingMode::Dedicated => {
                // A dedicated binding is already explicit. Split a shared
                // side button by stage just like a dual-stage axis.
                if let FlipperStagingMode::DedicatedButton(_) = table {
                    return table;
                }
                FlipperStagingMode::DedicatedButton(match (right, stage) {
                    (false, FlipperStage::Lower) => CabinetInput::LeftFlipper,
                    (false, FlipperStage::Upper) => CabinetInput::LeftUpper,
                    (true, FlipperStage::Lower) => CabinetInput::RightFlipper,
                    (true, FlipperStage::Upper) => CabinetInput::RightUpper,
                })
            }
            StagingMode::DualStage => FlipperStagingMode::DualStageThreshold {
                axis: if right {
                    CabinetAxis::RightFlipper
                } else {
                    CabinetAxis::LeftFlipper
                },
                lower_threshold,
                upper_threshold,
            },
        }
    }
}

/// Resets an empty or over-long `input_profile` to its default, with one
/// warning (last check of [`AppConfig::sanitize`]).
pub(super) fn sanitize_profile(c: &mut AppConfig, d: &AppConfig, w: &mut Vec<ConfigWarning>) {
    if c.input_profile.trim().is_empty() || c.input_profile.len() > 128 {
        bad(
            w,
            "input_profile",
            "must be \"auto\" or a profile id (1..=128 bytes)".to_owned(),
        );
        c.input_profile = d.input_profile.clone();
    }
}
