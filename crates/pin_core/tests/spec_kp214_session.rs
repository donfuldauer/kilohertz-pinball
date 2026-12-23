//! KP-214 D1–D2. Independent checks for session data, its validation and
//! publication. The spec_2_5_alloc suite measures allocations during publication.

use pin_core::schema::GameModeDef;
use pin_core::session::{
    ArcadeParams, Difficulty, DistanceParams, FlipsParams, GameMode, MAX_PLAYERS, PhysicsPreset,
    PhysicsTuning, PowerUp, PracticeParams, SessionOptions, TimeParams, TournamentParams,
};
use pin_core::{FrameStateSnapshot, SessionSettings, SessionState, TripleBuffer};
use proptest::prelude::*;
use std::fmt::Debug;
use std::mem::{needs_drop, size_of};

fn defaults() -> SessionOptions {
    SessionOptions {
        mode: GameMode::Standard,
        players: 1,
        player_limit: 4,
        difficulty: Difficulty::Normal,
        preset: PhysicsPreset::Realistic,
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
        practice: PracticeParams { minutes: Some(60) },
        time: TimeParams { minutes: 5 },
        flips: FlipsParams { flips: 100 },
        distance: DistanceParams { metres: 1000 },
        arcade: ArcadeParams {
            ball_save_s: 15,
            score_step: 100_000,
            switch_hits: 100,
            slow_scale_permille: 250,
            slow_duration_s: 3,
        },
        tournament: TournamentParams {
            pitch_raise_mdeg: 500,
        },
    }
}

#[test]
fn d1_defaults_are_exact_even_for_inactive_modes() {
    fn check<T: Copy + Default + Debug + Eq + Send>(expected: T) {
        assert_eq!(T::default(), expected);
        assert!(!needs_drop::<T>());
    }
    let o = defaults();
    check(o.mode);
    check(o.difficulty);
    check(o.preset);
    check(o.practice);
    check(o.time);
    check(o.flips);
    check(o.distance);
    check(o.arcade);
    check(o.tournament);
    check(o.tuning);
    check(o);
    let (settings, changed) = SessionSettings::new(o);
    assert!(!changed);
    assert_eq!(settings.options(), o);
    check(settings);
}

#[test]
fn d1_script_and_table_tags_are_stable_and_exhaustive() {
    use pin_core::script;
    assert_eq!(MAX_PLAYERS, 4);
    assert_eq!(MAX_PLAYERS, script::MAX_PLAYERS);
    let modes = [
        script::GameMode::Standard,
        script::GameMode::Practice,
        script::GameMode::Arcade,
        script::GameMode::OneBall,
        script::GameMode::Time,
        script::GameMode::Flips,
        script::GameMode::Distance,
        script::GameMode::Tournament,
    ];
    let levels = [
        script::Difficulty::Easy,
        script::Difficulty::Normal,
        script::Difficulty::Hard,
    ];
    let powers = [
        script::PowerUp::BallSave,
        script::PowerUp::ScoreMultiplier,
        script::PowerUp::SuperSlowMotion,
    ];
    let presets = [
        PhysicsPreset::Realistic,
        PhysicsPreset::Arcade,
        PhysicsPreset::Custom,
    ];
    macro_rules! tags {
        ($ty:ty, $values:expr) => {
            assert_eq!(<$ty>::ALL, $values);
            for i in 0..=u8::MAX {
                let value = $values.get(usize::from(i)).copied();
                assert_eq!(<$ty>::from_index(i), value);
                if let Some(v) = value {
                    assert_eq!(v.index(), i);
                }
            }
        };
    }
    tags!(GameMode, modes);
    tags!(Difficulty, levels);
    tags!(PowerUp, powers);
    tags!(PhysicsPreset, presets);
    for mode in modes {
        assert_eq!(GameModeDef::from(mode).mode(), mode);
    }
}

// Compare each standalone validator against its own expected result before
// checking the combined settings. Tournament overrides happen only at the latter step.
fn check_validation(raw: SessionOptions) {
    let mut want = defaults();
    want.mode = raw.mode;
    want.player_limit = raw.player_limit.clamp(1, 4);
    want.players = raw.players.clamp(1, want.player_limit);
    want.difficulty = raw.difficulty;
    want.preset = raw.preset;
    want.practice.minutes = raw.practice.minutes.map(|m| {
        (5..=120u8)
            .step_by(5)
            .min_by_key(|n| n.abs_diff(m))
            .unwrap()
    });
    want.time.minutes = raw.time.minutes.clamp(1, 30);
    want.flips.flips = raw.flips.flips.clamp(25, 500);
    want.distance.metres = raw.distance.metres.clamp(100, 5000);
    want.tournament.pitch_raise_mdeg = raw.tournament.pitch_raise_mdeg.min(1500);
    let a = raw.arcade;
    want.arcade = ArcadeParams {
        ball_save_s: a.ball_save_s.clamp(10, 30),
        score_step: a.score_step.max(1),
        switch_hits: a.switch_hits.max(1),
        slow_scale_permille: a.slow_scale_permille.clamp(100, 500),
        slow_duration_s: a.slow_duration_s.clamp(2, 6),
    };
    let t = raw.tuning;
    want.tuning = PhysicsTuning {
        flipper_strength: t.flipper_strength.clamp(1, 5000),
        flipper_rubber_liveliness: t.flipper_rubber_liveliness.clamp(1, 5000),
        bumper_sling_strength: t.bumper_sling_strength.clamp(1, 5000),
        rolling_friction: t.rolling_friction.clamp(1, 5000),
        rubber_restitution: t.rubber_restitution.clamp(1, 5000),
        pitch_offset_mdeg: t.pitch_offset_mdeg.clamp(-1500, 1500),
        nudge_strength: t.nudge_strength.clamp(1, 5000),
        tilt_sensitivity: t.tilt_sensitivity.clamp(1, 5000),
    };
    macro_rules! nested {
        ($($field:ident),+) => {$(
            assert_eq!(raw.$field.validated(), (want.$field, raw.$field != want.$field));
            assert_eq!(want.$field.validated(), (want.$field, false));
        )+};
    }
    nested!(practice, time, flips, distance, tournament, arcade, tuning);
    if raw.mode == GameMode::Tournament {
        want.preset = PhysicsPreset::Realistic;
        want.difficulty = Difficulty::Hard;
        want.tuning = defaults().tuning;
    }
    let (settings, changed) = SessionSettings::new(raw);
    assert_eq!(settings.options(), want);
    assert_eq!(changed, raw != want, "{raw:?}");
    assert_eq!(SessionSettings::new(want), (settings, false));
}

#[test]
fn d1_each_clamp_alone_reports_even_when_inactive() {
    macro_rules! sweep {
        ($($field:ident).+, $values:expr) => {
            for v in $values {
                let mut o = defaults();
                o.$($field).+ = v;
                check_validation(o);
            }
        };
    }
    sweep!(practice.minutes, (0..=u8::MAX).map(Some).chain([None]));
    sweep!(time.minutes, [0, 1, 2, 29, 30, 31, u8::MAX]);
    sweep!(flips.flips, [0, 24, 25, 26, 499, 500, 501, u16::MAX]);
    sweep!(
        distance.metres,
        [0, 99, 100, 101, 4999, 5000, 5001, u16::MAX]
    );
    sweep!(arcade.ball_save_s, [0, 9, 10, 11, 29, 30, 31, u8::MAX]);
    sweep!(arcade.score_step, [0, 1, 2, u32::MAX]);
    sweep!(arcade.switch_hits, [0, 1, 2, u16::MAX]);
    sweep!(
        arcade.slow_scale_permille,
        [0, 99, 100, 101, 499, 500, 501, u16::MAX]
    );
    sweep!(arcade.slow_duration_s, [0, 1, 2, 5, 6, 7, u8::MAX]);
    sweep!(
        tournament.pitch_raise_mdeg,
        [0, 1, 1499, 1500, 1501, u16::MAX]
    );
    sweep!(
        tuning.pitch_offset_mdeg,
        [i16::MIN, -1501, -1500, -1499, 0, 1499, 1500, 1501, i16::MAX]
    );
    let scales = [0, 1, 2, 4999, 5000, 5001, u16::MAX];
    sweep!(tuning.flipper_strength, scales);
    sweep!(tuning.flipper_rubber_liveliness, scales);
    sweep!(tuning.bumper_sling_strength, scales);
    sweep!(tuning.rolling_friction, scales);
    sweep!(tuning.rubber_restitution, scales);
    sweep!(tuning.nudge_strength, scales);
    sweep!(tuning.tilt_sensitivity, scales);
    for players in [0, 1, 2, 3, 4, 5, u8::MAX] {
        for player_limit in [0, 1, 2, 3, 4, 5, u8::MAX] {
            check_validation(SessionOptions {
                players,
                player_limit,
                ..defaults()
            });
        }
    }
}

#[test]
fn d1_only_tournament_forces_hard_realistic_and_neutral_tuning() {
    for mode in GameMode::ALL {
        for difficulty in Difficulty::ALL {
            for preset in PhysicsPreset::ALL {
                for flipper_strength in [1000, 1300] {
                    check_validation(SessionOptions {
                        mode,
                        difficulty,
                        preset,
                        players: 3,
                        player_limit: 3,
                        practice: PracticeParams { minutes: None },
                        tournament: TournamentParams {
                            pitch_raise_mdeg: 1177,
                        },
                        tuning: PhysicsTuning {
                            flipper_strength,
                            ..defaults().tuning
                        },
                        ..defaults()
                    });
                }
            }
        }
    }
}

proptest! {
    #[test]
    fn d1_full_domain_combinations_are_idempotent_and_report_exactly(
        mode in prop::sample::select(GameMode::ALL.to_vec()),
        difficulty in prop::sample::select(Difficulty::ALL.to_vec()),
        preset in prop::sample::select(PhysicsPreset::ALL.to_vec()),
        (players, player_limit, practice, time, flips, metres, pitch_raise_mdeg)
            in any::<(u8, u8, Option<u8>, u8, u16, u16, u16)>(),
        (ball_save_s, score_step, switch_hits, slow_scale_permille, slow_duration_s)
            in any::<(u8, u32, u16, u16, u8)>(),
        sliders in any::<[u16; 7]>(),
        pitch_offset_mdeg in any::<i16>(),
    ) {
        check_validation(SessionOptions {
            mode, difficulty, preset, players, player_limit,
            practice: PracticeParams { minutes: practice },
            time: TimeParams { minutes: time },
            flips: FlipsParams { flips },
            distance: DistanceParams { metres },
            tournament: TournamentParams { pitch_raise_mdeg },
            arcade: ArcadeParams { ball_save_s, score_step, switch_hits, slow_scale_permille, slow_duration_s },
            tuning: PhysicsTuning {
                flipper_strength: sliders[0], flipper_rubber_liveliness: sliders[1],
                bumper_sling_strength: sliders[2], rolling_friction: sliders[3],
                rubber_restitution: sliders[4], pitch_offset_mdeg,
                nudge_strength: sliders[5], tilt_sensitivity: sliders[6],
            },
        });
    }

    #[test]
    fn d1_pitch_is_converted_from_millidegrees_to_si(
        pitch_offset_mdeg in -1500i16..=1500, pitch_raise_mdeg in 0u16..=1500,
    ) {
        let tuning = PhysicsTuning { pitch_offset_mdeg, ..defaults().tuning };
        let tournament = TournamentParams { pitch_raise_mdeg };
        let radians = |mdeg: f32| pin_core::units::deg_to_rad(mdeg / 1000.0).to_bits();
        prop_assert_eq!(tuning.pitch_offset_rad().to_bits(), radians(f32::from(pitch_offset_mdeg)));
        prop_assert_eq!(tournament.pitch_raise_rad().to_bits(), radians(f32::from(pitch_raise_mdeg)));
    }
}

#[test]
fn d2_inactive_snapshot_has_fixed_storage_and_exact_initial_state() {
    fn snapshot_contract<T: Copy + Debug + Default + PartialEq + Send>() {
        assert!(!needs_drop::<T>());
    }
    snapshot_contract::<FrameStateSnapshot>();
    snapshot_contract::<SessionState>();
    let state = SessionState {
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
    };
    assert_eq!(SessionState::default(), state);
    assert_eq!(FrameStateSnapshot::default().session, state);
    let session = size_of::<SessionState>();
    let frame = size_of::<FrameStateSnapshot>();
    assert!(session <= 128, "session uses {session} bytes");
    assert!(
        frame <= 4000 + session,
        "frame uses {frame} bytes including {session} for session"
    );
    assert!(frame < 8192);
}

#[test]
fn d2_four_players_charges_and_budgets_survive_successive_publications() {
    fn require_eq<T: Eq>() {}
    require_eq::<SessionState>();
    let (settings, changed) = SessionSettings::new(SessionOptions {
        players: 4,
        mode: GameMode::Arcade,
        preset: PhysicsPreset::Custom,
        ..defaults()
    });
    assert!(!changed);
    let state = SessionState {
        settings,
        game_active: true,
        player_count: 4,
        player_up: 3,
        ball_number: 2,
        scores: [i64::MIN, -37, 2_000_000_000_000, i64::MAX],
        remaining_ticks: 3_600_000,
        remaining_flips: 499,
        remaining_distance_um: 4_999_999_997,
        charges: PowerUp::ALL.map(Some),
        selected_charge: 2,
        multiplier: 4,
        multiplier_ticks: 29_999,
        ball_save_ticks: 13_012,
        slow_motion_armed: true,
        slow_motion_active: true,
        time_scale_permille: 265,
        slow_motion_remaining_ms: 2356,
        paused: true,
    };
    let initial = FrameStateSnapshot::default();
    let (mut writer, mut reader) = TripleBuffer::new(initial);
    assert_eq!(*reader.read(), initial);
    let active = FrameStateSnapshot {
        tick: 111,
        session: state,
        ..initial
    };
    let cleared = FrameStateSnapshot {
        tick: 112,
        ..initial
    };
    for expected in [active, cleared, active, cleared] {
        writer.publish(expected);
        assert_eq!(*reader.read(), expected);
        assert_eq!(*reader.read(), expected);
    }
}
