//! Session settings and the fixed-size view published with a frame (CR-030).
//!
//! Edit a [`SessionOptions`] and validate it with [`SessionSettings::new`]
//! before starting a run. Recordings retain even inactive mode parameters
//! and saved custom scales. A named physics preset uses its own values.
//! Scales and angles here are exact integer inputs. Resolve them against
//! the table's physical bounds at game start, using radians for simulation.

pub use crate::script::{Difficulty, GameMode, MAX_PLAYERS, PowerUp};
use crate::units::deg_to_rad;

/// Physics selected at game start.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum PhysicsPreset {
    /// Unmodified table physics.
    #[default]
    Realistic,
    /// More forgiving table physics.
    Arcade,
    /// Apply the player's [`PhysicsTuning`].
    Custom,
}

impl PhysicsPreset {
    /// Presets in recording index order.
    pub const ALL: [Self; 3] = [Self::Realistic, Self::Arcade, Self::Custom];

    /// Stable recording index (0 Realistic, 1 Arcade, 2 Custom).
    #[must_use]
    pub fn index(self) -> u8 {
        match self {
            Self::Realistic => 0,
            Self::Arcade => 1,
            Self::Custom => 2,
        }
    }

    /// Preset at recording index `i`, or `None` for an unknown index.
    #[must_use]
    pub fn from_index(i: u8) -> Option<Self> {
        Self::ALL.get(usize::from(i)).copied()
    }
}

/// Practice time limit.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PracticeParams {
    /// Untimed (`None`) or 5–120 minutes in five-minute steps (default 60).
    pub minutes: Option<u8>,
}

impl Default for PracticeParams {
    fn default() -> Self {
        Self { minutes: Some(60) }
    }
}

impl PracticeParams {
    /// Round a timed limit to the nearest allowed step and report any change.
    #[must_use]
    pub fn validated(self) -> (Self, bool) {
        let result = Self {
            minutes: self.minutes.map(|m| (m.clamp(5, 120) + 2) / 5 * 5),
        };
        (result, result != self)
    }
}

/// Time challenge.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TimeParams {
    /// Limit in simulated minutes, 1–30 (default 5).
    pub minutes: u8,
}

impl Default for TimeParams {
    fn default() -> Self {
        Self { minutes: 5 }
    }
}

impl TimeParams {
    /// Clamp each input and report whether any changed.
    #[must_use]
    pub fn validated(self) -> (Self, bool) {
        let result = Self {
            minutes: self.minutes.clamp(1, 30),
        };
        (result, result != self)
    }
}

/// Flips challenge.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct FlipsParams {
    /// Flip budget, 25–500 (default 100).
    pub flips: u16,
}

impl Default for FlipsParams {
    fn default() -> Self {
        Self { flips: 100 }
    }
}

impl FlipsParams {
    /// Clamp each input and report whether any changed.
    #[must_use]
    pub fn validated(self) -> (Self, bool) {
        let result = Self {
            flips: self.flips.clamp(25, 500),
        };
        (result, result != self)
    }
}

/// Distance challenge.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct DistanceParams {
    /// Total live-ball travel in metres, 100–5000 (default 1000).
    pub metres: u16,
}

impl Default for DistanceParams {
    fn default() -> Self {
        Self { metres: 1000 }
    }
}

impl DistanceParams {
    /// Clamp each input and report whether any changed.
    #[must_use]
    pub fn validated(self) -> (Self, bool) {
        let result = Self {
            metres: self.metres.clamp(100, 5000),
        };
        (result, result != self)
    }
}

/// Tournament uses Hard difficulty and Realistic physics with this pitch raise.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct TournamentParams {
    /// Increase over cabinet pitch in millidegrees, 0–1500 (default 500).
    pub pitch_raise_mdeg: u16,
}

impl Default for TournamentParams {
    fn default() -> Self {
        Self {
            pitch_raise_mdeg: 500,
        }
    }
}

impl TournamentParams {
    /// Clamp each input and report whether any changed.
    #[must_use]
    pub fn validated(self) -> (Self, bool) {
        let result = Self {
            pitch_raise_mdeg: self.pitch_raise_mdeg.min(1500),
        };
        (result, result != self)
    }

    /// Convert the pitch raise to radians.
    #[must_use]
    pub fn pitch_raise_rad(self) -> f32 {
        deg_to_rad(f32::from(self.pitch_raise_mdeg) / 1000.0)
    }
}

/// Configurable Arcade power-up parameters.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ArcadeParams {
    /// Ball save in simulated seconds, 10–30 (default 15).
    pub ball_save_s: u8,
    /// Positive score increment per charge milestone (default 100,000).
    pub score_step: u32,
    /// Positive switch-hit count per charge milestone (default 100).
    pub switch_hits: u16,
    /// Slow-motion speed in per mille, 100–500 (default 250).
    pub slow_scale_permille: u16,
    /// Slow-motion duration in wall seconds, 2–6 (default 3).
    pub slow_duration_s: u8,
}

impl Default for ArcadeParams {
    fn default() -> Self {
        Self {
            ball_save_s: 15,
            score_step: 100_000,
            switch_hits: 100,
            slow_scale_permille: 250,
            slow_duration_s: 3,
        }
    }
}

impl ArcadeParams {
    /// Clamp each input and report whether any changed.
    #[must_use]
    pub fn validated(self) -> (Self, bool) {
        let result = Self {
            ball_save_s: self.ball_save_s.clamp(10, 30),
            score_step: self.score_step.max(1),
            switch_hits: self.switch_hits.max(1),
            slow_scale_permille: self.slow_scale_permille.clamp(100, 500),
            slow_duration_s: self.slow_duration_s.clamp(2, 6),
        };
        (result, result != self)
    }
}

/// Saved Custom physics inputs. Each scale is 1–5000 per mille, neutral 1000.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PhysicsTuning {
    /// Flipper strength scale.
    pub flipper_strength: u16,
    /// Flipper rubber liveliness scale.
    pub flipper_rubber_liveliness: u16,
    /// Pop bumper and slingshot strength scale.
    pub bumper_sling_strength: u16,
    /// Playfield rolling friction scale.
    pub rolling_friction: u16,
    /// Rubber restitution scale.
    pub rubber_restitution: u16,
    /// Signed pitch offset in millidegrees, −1500 to 1500 (default 0).
    pub pitch_offset_mdeg: i16,
    /// Cabinet nudge strength scale.
    pub nudge_strength: u16,
    /// Tilt sensitivity scale.
    pub tilt_sensitivity: u16,
}

impl Default for PhysicsTuning {
    fn default() -> Self {
        Self {
            flipper_strength: 1000,
            flipper_rubber_liveliness: 1000,
            bumper_sling_strength: 1000,
            rolling_friction: 1000,
            rubber_restitution: 1000,
            pitch_offset_mdeg: 0,
            nudge_strength: 1000,
            tilt_sensitivity: 1000,
        }
    }
}

impl PhysicsTuning {
    /// Clamp each input and report whether any changed.
    #[must_use]
    pub fn validated(self) -> (Self, bool) {
        let result = Self {
            flipper_strength: self.flipper_strength.clamp(1, 5000),
            flipper_rubber_liveliness: self.flipper_rubber_liveliness.clamp(1, 5000),
            bumper_sling_strength: self.bumper_sling_strength.clamp(1, 5000),
            rolling_friction: self.rolling_friction.clamp(1, 5000),
            rubber_restitution: self.rubber_restitution.clamp(1, 5000),
            pitch_offset_mdeg: self.pitch_offset_mdeg.clamp(-1500, 1500),
            nudge_strength: self.nudge_strength.clamp(1, 5000),
            tilt_sensitivity: self.tilt_sensitivity.clamp(1, 5000),
        };
        (result, result != self)
    }

    /// Convert the pitch offset to radians.
    #[must_use]
    pub fn pitch_offset_rad(self) -> f32 {
        deg_to_rad(f32::from(self.pitch_offset_mdeg) / 1000.0)
    }
}

/// Editable session inputs. Standard and OneBall have no extra parameters.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SessionOptions {
    /// Game mode (default Standard).
    pub mode: GameMode,
    /// Players joined at start, 1 through `player_limit` (default 1).
    pub players: u8,
    /// Maximum joined players, 1–4 (default 4).
    pub player_limit: u8,
    /// Adjustable-part placements (default Normal).
    pub difficulty: Difficulty,
    /// Physics preset (default Realistic).
    pub preset: PhysicsPreset,
    /// Saved Custom values.
    pub tuning: PhysicsTuning,
    /// Practice settings.
    pub practice: PracticeParams,
    /// Time settings.
    pub time: TimeParams,
    /// Flips settings.
    pub flips: FlipsParams,
    /// Distance settings.
    pub distance: DistanceParams,
    /// Arcade settings.
    pub arcade: ArcadeParams,
    /// Tournament settings.
    pub tournament: TournamentParams,
}

impl Default for SessionOptions {
    fn default() -> Self {
        Self {
            mode: GameMode::Standard,
            players: 1,
            player_limit: MAX_PLAYERS as u8,
            difficulty: Difficulty::Normal,
            preset: PhysicsPreset::Realistic,
            tuning: PhysicsTuning::default(),
            practice: PracticeParams::default(),
            time: TimeParams::default(),
            flips: FlipsParams::default(),
            distance: DistanceParams::default(),
            arcade: ArcadeParams::default(),
            tournament: TournamentParams::default(),
        }
    }
}

/// Immutable game-start settings. Defaults reproduce a pre-session recording.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionSettings(SessionOptions);

impl SessionSettings {
    /// Validate every input, including inactive modes. Tournament forces Hard
    /// difficulty, Realistic physics and neutral tuning. The flag is true iff
    /// any field changed, including rounding and Tournament overrides.
    #[must_use]
    pub fn new(raw: SessionOptions) -> (Self, bool) {
        let player_limit = raw.player_limit.clamp(1, MAX_PLAYERS as u8);
        let mut options = SessionOptions {
            player_limit,
            players: raw.players.clamp(1, player_limit),
            tuning: raw.tuning.validated().0,
            practice: raw.practice.validated().0,
            time: raw.time.validated().0,
            flips: raw.flips.validated().0,
            distance: raw.distance.validated().0,
            arcade: raw.arcade.validated().0,
            tournament: raw.tournament.validated().0,
            ..raw
        };
        if options.mode == GameMode::Tournament {
            options.difficulty = Difficulty::Hard;
            options.preset = PhysicsPreset::Realistic;
            options.tuning = PhysicsTuning::default();
        }
        (Self(options), options != raw)
    }

    /// A copy of the normalized inputs, for editing or comparing with the originals.
    #[must_use]
    pub fn options(self) -> SessionOptions {
        self.0
    }
}

/// Published session view. Tick counters use 1 ms of simulation time.
/// Charges and timers describe the player up. Defaults describe an idle game.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct SessionState {
    /// Validated game-start settings.
    pub settings: SessionSettings,
    /// Whether a game is in progress.
    pub game_active: bool,
    /// Players currently joined, zero when idle.
    pub player_count: u8,
    /// Zero-based player index.
    pub player_up: u8,
    /// One-based ball number in an active game, otherwise zero.
    pub ball_number: u8,
    /// Scores by zero-based player index.
    pub scores: [i64; MAX_PLAYERS],
    /// Remaining Practice or Time ticks.
    pub remaining_ticks: u32,
    /// Remaining Flips budget.
    pub remaining_flips: u16,
    /// Remaining Distance budget in fixed-point metres, one unit per micrometre.
    pub remaining_distance_um: u64,
    /// Held Arcade power-ups, with `None` for an empty slot.
    pub charges: [Option<PowerUp>; 3],
    /// Zero-based index of the selected charge.
    pub selected_charge: u8,
    /// Current score multiplier (default 1).
    pub multiplier: u16,
    /// Ticks left on the multiplier.
    pub multiplier_ticks: u32,
    /// Ticks left on ball save.
    pub ball_save_ticks: u32,
    /// Whether slow motion is armed for automatic activation.
    pub slow_motion_armed: bool,
    /// Whether slow motion is active.
    pub slow_motion_active: bool,
    /// Current tick rate relative to real time, per mille (default 1000).
    pub time_scale_permille: u16,
    /// Wall milliseconds of slow motion left, for display only.
    pub slow_motion_remaining_ms: u16,
    /// Whether play is paused.
    pub paused: bool,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            settings: SessionSettings::default(),
            game_active: false,
            player_count: 0,
            player_up: 0,
            ball_number: 0,
            scores: [0; MAX_PLAYERS],
            remaining_ticks: 0,
            remaining_flips: 0,
            remaining_distance_um: 0,
            charges: [None; 3],
            selected_charge: 0,
            multiplier: 1,
            multiplier_ticks: 0,
            ball_save_ticks: 0,
            slow_motion_armed: false,
            slow_motion_active: false,
            time_scale_permille: 1000,
            slow_motion_remaining_ms: 0,
            paused: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn defaults_reproduce_the_pre_session_run() {
        fn inline<T: Copy + Eq + Default + Send + Sync>() {}
        inline::<SessionSettings>();
        inline::<SessionOptions>();
        inline::<SessionState>();
        let options = SessionOptions {
            mode: GameMode::Standard,
            players: 1,
            player_limit: 4,
            difficulty: Difficulty::Normal,
            preset: PhysicsPreset::Realistic,
            practice: PracticeParams { minutes: Some(60) },
            time: TimeParams { minutes: 5 },
            flips: FlipsParams { flips: 100 },
            distance: DistanceParams { metres: 1000 },
            tournament: TournamentParams {
                pitch_raise_mdeg: 500,
            },
            arcade: ArcadeParams {
                ball_save_s: 15,
                score_step: 100_000,
                switch_hits: 100,
                slow_scale_permille: 250,
                slow_duration_s: 3,
            },
            tuning: PhysicsTuning {
                flipper_strength: 1000,
                flipper_rubber_liveliness: 1000,
                bumper_sling_strength: 1000,
                rolling_friction: 1000,
                rubber_restitution: 1000,
                pitch_offset_mdeg: 0,
                nudge_strength: 1000,
                tilt_sensitivity: 1000,
            },
        };
        assert_eq!(SessionOptions::default(), options);
        assert_eq!(SessionSettings::default().options(), options);
        assert_eq!(
            SessionSettings::new(options),
            (SessionSettings::default(), false)
        );
        assert_eq!(
            SessionState::default(),
            SessionState {
                settings: SessionSettings::default(),
                game_active: false,
                player_count: 0,
                player_up: 0,
                ball_number: 0,
                scores: [0; 4],
                remaining_ticks: 0,
                remaining_flips: 0,
                remaining_distance_um: 0,
                charges: [None; 3],
                selected_charge: 0,
                multiplier: 1,
                multiplier_ticks: 0,
                ball_save_ticks: 0,
                slow_motion_armed: false,
                slow_motion_active: false,
                time_scale_permille: 1000,
                slow_motion_remaining_ms: 0,
                paused: false,
            }
        );
    }

    #[test]
    fn recording_indices_and_practice_rounding_cover_every_byte() {
        use PhysicsPreset::*;
        assert_eq!(PhysicsPreset::ALL, [Realistic, Arcade, Custom]);
        assert_eq!(GameMode::OneBall.index(), 3);
        for i in 0..=u8::MAX {
            let preset = PhysicsPreset::from_index(i);
            assert_eq!(preset, PhysicsPreset::ALL.get(usize::from(i)).copied());
            if let Some(preset) = preset {
                assert_eq!(preset.index(), i);
            }
            let nearest = (5u8..=120)
                .step_by(5)
                .min_by_key(|v| v.abs_diff(i))
                .unwrap();
            let (p, changed) = PracticeParams { minutes: Some(i) }.validated();
            assert_eq!((p.minutes, changed), (Some(nearest), nearest != i));
        }
        let untimed = PracticeParams { minutes: None };
        assert_eq!(untimed.validated(), (untimed, false));
    }

    #[test]
    fn thresholds_report_each_individual_clamp() {
        macro_rules! bounds {
            ($ty:ident, $field:ident, $lo:expr, $hi:expr) => {
                for value in [$lo - 1, $lo, $lo + 1, $hi - 1, $hi, $hi + 1] {
                    let raw = $ty {
                        $field: value,
                        ..Default::default()
                    };
                    let (valid, changed) = raw.validated();
                    assert_eq!(valid.$field, value.clamp($lo, $hi));
                    assert_eq!(changed, !($lo..=$hi).contains(&value));
                    assert_eq!(valid.validated(), (valid, false));
                }
            };
        }
        bounds!(ArcadeParams, ball_save_s, 10, 30);
        bounds!(ArcadeParams, slow_duration_s, 2, 6);
        bounds!(ArcadeParams, slow_scale_permille, 100, 500);
        bounds!(PhysicsTuning, flipper_strength, 1, 5000);
        bounds!(PhysicsTuning, flipper_rubber_liveliness, 1, 5000);
        bounds!(PhysicsTuning, bumper_sling_strength, 1, 5000);
        bounds!(PhysicsTuning, rolling_friction, 1, 5000);
        bounds!(PhysicsTuning, rubber_restitution, 1, 5000);
        bounds!(PhysicsTuning, pitch_offset_mdeg, -1500, 1500);
        bounds!(PhysicsTuning, nudge_strength, 1, 5000);
        bounds!(PhysicsTuning, tilt_sensitivity, 1, 5000);

        let thresholds = ArcadeParams {
            score_step: 0,
            switch_hits: 0,
            ..Default::default()
        };
        let minimum = ArcadeParams {
            score_step: 1,
            switch_hits: 1,
            ..thresholds
        };
        assert_eq!(thresholds.validated(), (minimum, true));
        let maximum = ArcadeParams {
            score_step: u32::MAX,
            switch_hits: u16::MAX,
            ..thresholds
        };
        assert_eq!(maximum.validated(), (maximum, false));
        for value in [
            0,
            1,
            24,
            25,
            26,
            99,
            100,
            101,
            499,
            500,
            501,
            1499,
            1500,
            1501,
            4999,
            5000,
            5001,
            u16::MAX,
        ] {
            assert_eq!(
                FlipsParams { flips: value }.validated().0.flips,
                value.clamp(25, 500)
            );
            assert_eq!(
                DistanceParams { metres: value }.validated().0.metres,
                value.clamp(100, 5000)
            );
            assert_eq!(
                TournamentParams {
                    pitch_raise_mdeg: value
                }
                .validated()
                .0
                .pitch_raise_mdeg,
                value.min(1500)
            );
        }
        for minutes in 0..=u8::MAX {
            assert_eq!(
                TimeParams { minutes }.validated().0.minutes,
                minutes.clamp(1, 30)
            );
        }
    }

    #[test]
    fn tournament_alone_overrides_saved_tuning_and_preserves_inactive_options() {
        let options = SessionOptions {
            preset: PhysicsPreset::Arcade,
            difficulty: Difficulty::Easy,
            tuning: PhysicsTuning {
                pitch_offset_mdeg: -700,
                ..Default::default()
            },
            time: TimeParams { minutes: 12 },
            ..Default::default()
        };
        for mode in GameMode::ALL {
            let raw = SessionOptions { mode, ..options };
            let (session, changed) = SessionSettings::new(raw);
            let expected = if mode == GameMode::Tournament {
                SessionOptions {
                    difficulty: Difficulty::Hard,
                    preset: PhysicsPreset::Realistic,
                    tuning: PhysicsTuning::default(),
                    ..raw
                }
            } else {
                raw
            };
            assert_eq!(session.options(), expected);
            assert_eq!(changed, mode == GameMode::Tournament);
            assert_eq!(SessionSettings::new(expected), (session, false));
        }
    }

    proptest! {
        #[test]
        fn raw_inputs_normalize_once(
            players in any::<u8>(), player_limit in any::<u8>(),
            practice in any::<Option<u8>>(), minutes in any::<u8>(),
            mode in prop::sample::select(&GameMode::ALL),
            arcade in any::<(u8,u32,u16,u16,u8)>(),
            limits in any::<[u16; 3]>(), scales in any::<[u16; 7]>(), pitch in any::<i16>(),
        ) {
            let raw = SessionOptions {
                mode, players, player_limit,
                practice: PracticeParams { minutes: practice },
                time: TimeParams { minutes },
                flips: FlipsParams { flips: limits[0] },
                distance: DistanceParams { metres: limits[1] },
                tournament: TournamentParams { pitch_raise_mdeg: limits[2] },
                arcade: ArcadeParams {
                    ball_save_s: arcade.0, score_step: arcade.1, switch_hits: arcade.2,
                    slow_scale_permille: arcade.3, slow_duration_s: arcade.4,
                },
                tuning: PhysicsTuning {
                    flipper_strength: scales[0], flipper_rubber_liveliness: scales[1],
                    bumper_sling_strength: scales[2], rolling_friction: scales[3],
                    rubber_restitution: scales[4], nudge_strength: scales[5],
                    tilt_sensitivity: scales[6], pitch_offset_mdeg: pitch,
                },
                ..Default::default()
            };
            let (session, changed) = SessionSettings::new(raw);
            let o = session.options();
            prop_assert_eq!(changed, raw != o);
            prop_assert_eq!(SessionSettings::new(o), (session, false));
            prop_assert_eq!(o.player_limit, player_limit.clamp(1, 4));
            prop_assert_eq!(o.players, players.clamp(1, o.player_limit));
            macro_rules! check {
                ($value:expr) => {{
                    let (normalized, changed) = $value.validated();
                    prop_assert_eq!(changed, normalized != $value);
                    prop_assert_eq!(normalized.validated(), (normalized, false));
                    normalized
                }};
            }
            prop_assert_eq!(o.practice, check!(raw.practice));
            prop_assert_eq!(o.time, check!(raw.time));
            prop_assert_eq!(o.flips, check!(raw.flips));
            prop_assert_eq!(o.distance, check!(raw.distance));
            prop_assert_eq!(o.tournament, check!(raw.tournament));
            prop_assert_eq!(o.arcade, check!(raw.arcade));
            let t = check!(raw.tuning);
            prop_assert_eq!(o.tuning, if mode == GameMode::Tournament { PhysicsTuning::default() } else { t });
            prop_assert_eq!(t.pitch_offset_rad().to_bits(), deg_to_rad(f32::from(pitch.clamp(-1500, 1500)) / 1000.0).to_bits());
            prop_assert_eq!(o.tournament.pitch_raise_rad().to_bits(), deg_to_rad(f32::from(limits[2].min(1500)) / 1000.0).to_bits());
        }
    }
}
