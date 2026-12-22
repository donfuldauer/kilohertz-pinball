//! KP-214 D3–D4. Black-box tests for both recording families. All offsets,
//! payloads and checksums below are independent of the production codec.

#[path = "fixtures/spec_2_5/support.rs"]
mod support;

use pin_core::input::{CabinetAxis, CabinetInput, InputEvent, InputEventKind};
use pin_core::session::{
    ArcadeParams, Difficulty, DistanceParams, FlipsParams, GameMode, PhysicsPreset, PhysicsTuning,
    PracticeParams, SessionOptions, TimeParams, TournamentParams,
};
use pin_core::{SessionSettings, SessionState};
use pin_sim::autoplay::{SoakConfig, run_soak_recording};
use pin_sim::replay::{
    self, GameOp, GameRecording, Recorder, Recording, ReplayError, game, replay, replay_game,
    replay_game_with_settings, replay_with_settings,
};
use pin_sim::{SimConfig, Simulation};
use proptest::prelude::*;
use std::path::{Path, PathBuf};
use support::{DEFAULT_SEED, bundle, on_sim_thread};

const SEED: u64 = 0x0123_4567_89ab_cdef;
const TABLE: u64 = 0x8877_6655_4433_2211;
const MAX_TICKS: u64 = 1 << 32;
const GOLDEN: u64 = 0x80d1_13cd_80dd_bf48;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Input,
    Bot,
}
const KINDS: [Kind; 2] = [Kind::Input, Kind::Bot];

impl Kind {
    fn magic(self) -> &'static [u8; 8] {
        match self {
            Self::Input => b"KHZREPL\0",
            Self::Bot => b"KHZGAME\0",
        }
    }

    fn decode(self, bytes: &[u8]) -> Result<(SessionSettings, Vec<u8>), ReplayError> {
        match self {
            Self::Input => Recording::from_bytes(bytes).map(|r| (r.session, r.to_bytes())),
            Self::Bot => GameRecording::from_bytes(bytes).map(|r| (r.session, r.to_bytes())),
        }
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |acc, b| {
        (acc ^ u64::from(*b)).wrapping_mul(0x100_0000_01b3)
    })
}

fn reseal(bytes: &mut [u8]) {
    let (body, trailer) = bytes.split_at_mut(bytes.len() - 8);
    trailer.copy_from_slice(&fnv(body).to_le_bytes());
}

// An absolute-offset oracle for both headers. None denotes v1, even for
// recordings with zero events. No format constants come from pin_sim.
fn wire(
    kind: Kind,
    seed: u64,
    hash: u64,
    ticks: u64,
    session: Option<SessionSettings>,
    payload: &[u8],
) -> Vec<u8> {
    assert_eq!(payload.len() % 24, 0);
    let mut b = vec![0; if session.is_some() { 84 } else { 44 }];
    b[..8].copy_from_slice(kind.magic());
    b[8..12].copy_from_slice(&(1 + u32::from(session.is_some())).to_le_bytes());
    b[12..20].copy_from_slice(&seed.to_le_bytes());
    b[20..28].copy_from_slice(&hash.to_le_bytes());
    b[28..36].copy_from_slice(&ticks.to_le_bytes());
    b[36..44].copy_from_slice(&(payload.len() as u64 / 24).to_le_bytes());
    if let Some(settings) = session {
        let o = settings.options();
        let a = o.arcade;
        let t = o.tuning;
        b[44..52].copy_from_slice(&[
            o.mode.index(),
            o.players,
            o.player_limit,
            o.difficulty.index(),
            o.preset.index(),
            o.practice.minutes.unwrap_or(0),
            o.time.minutes,
            a.ball_save_s,
        ]);
        b[52..54].copy_from_slice(&o.flips.flips.to_le_bytes());
        b[54..56].copy_from_slice(&o.distance.metres.to_le_bytes());
        b[56..60].copy_from_slice(&a.score_step.to_le_bytes());
        b[60..62].copy_from_slice(&a.switch_hits.to_le_bytes());
        b[62..64].copy_from_slice(&a.slow_scale_permille.to_le_bytes());
        b[64] = a.slow_duration_s;
        b[65] = 0;
        b[66..68].copy_from_slice(&o.tournament.pitch_raise_mdeg.to_le_bytes());
        b[68..70].copy_from_slice(&t.flipper_strength.to_le_bytes());
        b[70..72].copy_from_slice(&t.flipper_rubber_liveliness.to_le_bytes());
        b[72..74].copy_from_slice(&t.bumper_sling_strength.to_le_bytes());
        b[74..76].copy_from_slice(&t.rolling_friction.to_le_bytes());
        b[76..78].copy_from_slice(&t.rubber_restitution.to_le_bytes());
        b[78..80].copy_from_slice(&t.pitch_offset_mdeg.to_le_bytes());
        b[80..82].copy_from_slice(&t.nudge_strength.to_le_bytes());
        b[82..84].copy_from_slice(&t.tilt_sensitivity.to_le_bytes());
    }
    b.extend_from_slice(payload);
    b.extend_from_slice(&fnv(&b).to_le_bytes());
    b
}

fn input_payload(events: &[(u64, InputEvent)]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for &(tick, event) in events {
        bytes.extend_from_slice(&tick.to_le_bytes());
        bytes.extend_from_slice(&event.timestamp_ns.to_le_bytes());
        let (tag, code, value) = match event.kind {
            InputEventKind::Button { input, pressed } => (
                0,
                CabinetInput::ALL.iter().position(|&b| b == input).unwrap(),
                u32::from(pressed),
            ),
            InputEventKind::Axis { axis, value } => (
                1,
                CabinetAxis::ALL.iter().position(|&a| a == axis).unwrap(),
                value.to_bits(),
            ),
        };
        bytes.extend_from_slice(&[tag, code as u8, 0, 0]);
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

fn bot_payload(ops: &[(u64, GameOp)]) -> Vec<u8> {
    let code = |input| CabinetInput::ALL.iter().position(|&b| b == input).unwrap() as u8;
    let mut bytes = Vec::new();
    for (tick, op) in ops {
        bytes.extend_from_slice(&tick.to_le_bytes());
        let (tag, key, words) = match *op {
            GameOp::SetSwitch { input, closed } => (0, code(input), [u32::from(closed), 0, 0]),
            GameOp::ReleaseSwitch { input } => (1, code(input), [0; 3]),
            GameOp::Nudge { dv } => (2, 0, dv.map(f32::to_bits)),
        };
        bytes.extend_from_slice(&[tag, key, 0, 0]);
        for word in words {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
    }
    bytes
}

fn samples(session: SessionSettings, hash: u64) -> (Recording, GameRecording) {
    let input = CabinetInput::LeftFlipper;
    let mut r = Recording::new(SEED, hash);
    r.session = session;
    r.ticks = 8;
    r.events = vec![
        (2, InputEvent::button(1_500_000, input, true)),
        (2, InputEvent::axis(1_625_000, CabinetAxis::Plunger, -0.0)),
        (8, InputEvent::button(7_200_000, input, false)),
    ];
    let mut g = GameRecording::new(SEED, hash);
    g.session = session;
    g.ticks = 8;
    g.ops = vec![
        (
            2,
            GameOp::SetSwitch {
                input,
                closed: true,
            },
        ),
        (
            2,
            GameOp::Nudge {
                dv: [0.125, -0.0625, -0.0],
            },
        ),
        (8, GameOp::ReleaseSwitch { input }),
    ];
    (r, g)
}

fn canonical(options: SessionOptions) -> SessionSettings {
    let (session, changed) = SessionSettings::new(options);
    assert!(!changed, "expected canonical values: {options:?}");
    assert_eq!(session.options(), options);
    session
}

fn custom() -> SessionSettings {
    canonical(SessionOptions {
        mode: GameMode::Distance,
        players: 2,
        player_limit: 3,
        difficulty: Difficulty::Easy,
        preset: PhysicsPreset::Custom,
        practice: PracticeParams { minutes: None },
        time: TimeParams { minutes: 29 },
        distance: DistanceParams { metres: 3891 },
        flips: FlipsParams { flips: 488 },
        tournament: TournamentParams {
            pitch_raise_mdeg: 1234,
        },
        arcade: ArcadeParams {
            ball_save_s: 28,
            score_step: 0xabcd_1234,
            switch_hits: 0x4321,
            slow_scale_permille: 475,
            slow_duration_s: 5,
        },
        tuning: PhysicsTuning {
            flipper_strength: 11,
            flipper_rubber_liveliness: 1414,
            bumper_sling_strength: 4555,
            rolling_friction: 123,
            rubber_restitution: 3987,
            pitch_offset_mdeg: -1379,
            nudge_strength: 1043,
            tilt_sensitivity: 5000,
        },
    })
}

fn check_v2(session: SessionSettings) {
    let (r, g) = samples(session, TABLE);
    for (kind, payload, encoded) in [
        (Kind::Input, input_payload(&r.events), r.to_bytes()),
        (Kind::Bot, bot_payload(&g.ops), g.to_bytes()),
    ] {
        let expected = wire(kind, SEED, TABLE, 8, Some(session), &payload);
        assert_eq!(encoded, expected);
        assert_eq!(kind.decode(&expected).unwrap(), (session, expected));
    }
}

#[test]
fn d4_versions_sizes_empty_frames_and_every_tag_are_pinned() {
    assert_eq!(
        (
            replay::VERSION,
            replay::HEADER_BYTES,
            replay::EVENT_BYTES,
            replay::TRAILER_BYTES
        ),
        (2, 84, 24, 8)
    );
    assert_eq!(
        (
            game::GAME_VERSION,
            game::GAME_HEADER_BYTES,
            game::GAME_OP_BYTES,
            game::GAME_TRAILER_BYTES
        ),
        (2, 84, 24, 8)
    );
    assert_eq!(replay::MAX_TICKS, MAX_TICKS);
    let default = SessionSettings::default();
    let input = Recording::new(SEED, TABLE);
    let bot = GameRecording::new(SEED, TABLE);
    assert_eq!(input.session, default);
    assert_eq!(bot.session, default);
    for (kind, encoded) in [(Kind::Input, input.to_bytes()), (Kind::Bot, bot.to_bytes())] {
        let v2 = wire(kind, SEED, TABLE, 0, Some(default), &[]);
        assert_eq!(encoded, v2);
        for version in [None, Some(default)] {
            let bytes = wire(kind, SEED, TABLE, 0, version, &[]);
            assert_eq!(kind.decode(&bytes).unwrap(), (default, v2.clone()));
        }
    }
    check_v2(custom());
    for mode in GameMode::ALL {
        for difficulty in Difficulty::ALL {
            for preset in PhysicsPreset::ALL {
                let o = SessionOptions {
                    mode,
                    difficulty,
                    preset,
                    ..custom().options()
                };
                check_v2(SessionSettings::new(o).0);
            }
        }
    }
}

proptest! {
    #[test]
    fn d4_arbitrary_legal_fields_round_trip_in_both_headers(
        mode in prop::sample::select(GameMode::ALL.to_vec()),
        difficulty in prop::sample::select(Difficulty::ALL.to_vec()),
        preset in prop::sample::select(PhysicsPreset::ALL.to_vec()),
        (players, player_limit) in (1u8..=4, 1u8..=4),
        minutes in prop::option::of(1u8..=24),
        (time, flips, metres, pitch_raise_mdeg) in (1u8..=30, 25u16..=500, 100u16..=5000, 0u16..=1500),
        (ball_save_s, score_step, switch_hits, slow_scale_permille, slow_duration_s)
            in (10u8..=30, 1u32..=u32::MAX, 1u16..=u16::MAX, 100u16..=500, 2u8..=6),
        t in prop::array::uniform7(1u16..=5000),
        pitch_offset_mdeg in -1500i16..=1500,
    ) {
        let tournament = mode == GameMode::Tournament;
        check_v2(canonical(SessionOptions {
            mode, players: players.min(player_limit), player_limit,
            difficulty: if tournament { Difficulty::Hard } else { difficulty },
            preset: if tournament { PhysicsPreset::Realistic } else { preset },
            practice: PracticeParams { minutes: minutes.map(|m| 5 * m) },
            time: TimeParams { minutes: time }, flips: FlipsParams { flips },
            distance: DistanceParams { metres }, tournament: TournamentParams { pitch_raise_mdeg },
            arcade: ArcadeParams { ball_save_s, score_step, switch_hits, slow_scale_permille, slow_duration_s },
            tuning: if tournament { PhysicsTuning::default() } else {
                PhysicsTuning {
                    flipper_strength: t[0], flipper_rubber_liveliness: t[1], bumper_sling_strength: t[2],
                    rolling_friction: t[3], rubber_restitution: t[4], pitch_offset_mdeg,
                    nudge_strength: t[5], tilt_sensitivity: t[6],
                }
            },
        }));
    }
}

fn assert_setting_error(error: ReplayError, expected: &str, mismatch: bool) {
    let field: &'static str = match error {
        ReplayError::SettingsMismatch { field } if mismatch => field,
        ReplayError::BadSettings { field } if !mismatch => field,
        _ => panic!("wrong error for {expected}: {error:?}"),
    };
    // Group names are optional for unique leaf names. The two minute counts
    // must be distinguishable. Report the field in the user-facing message too.
    assert!(
        field == expected || field.ends_with(&format!(".{expected}")),
        "{expected}: {error}"
    );
    let message = error.to_string().to_lowercase();
    assert!(message.contains(field), "{message}");
    if mismatch {
        assert!(
            message.contains("setting") && message.contains("mismatch"),
            "{message}"
        );
    }
}

#[test]
fn d4_v2_rejects_every_noncanonical_field_only_after_checksum() {
    for kind in KINDS {
        let normal = SessionSettings::default();
        let mut bytes = wire(kind, SEED, TABLE, 0, Some(normal), &[]);
        let reject = |base: &[u8], offset: usize, replacement: &[u8], name: &str| {
            let mut bad = base.to_vec();
            bad[offset..offset + replacement.len()].copy_from_slice(replacement);
            assert_eq!(kind.decode(&bad).unwrap_err(), ReplayError::Checksum);
            reseal(&mut bad);
            assert_setting_error(kind.decode(&bad).unwrap_err(), name, false);
        };
        for (at, name, values) in [
            (44, "mode", &[8, 255][..]),
            (45, "players", &[0, 5, 255]),
            (46, "player_limit", &[0, 5, 255]),
            (47, "difficulty", &[3, 255]),
            (48, "preset", &[3, 255]),
            (49, "practice.minutes", &[1, 4, 7, 8, 119, 121, 255]),
            (50, "time.minutes", &[0, 31, 255]),
            (51, "ball_save_s", &[0, 9, 31, 255]),
            (64, "slow_duration_s", &[0, 1, 7, 255]),
            (65, "reserved", &[1, 255]),
        ] {
            for &value in values {
                reject(&bytes, at, &[value], name);
            }
        }
        reject(&bytes, 56, &0u32.to_le_bytes(), "score_step");
        for (at, name, values) in [
            (52, "flips", &[0u16, 24, 501, 65535][..]),
            (54, "metres", &[0, 99, 5001, 65535]),
            (60, "switch_hits", &[0]),
            (62, "slow_scale_permille", &[0, 99, 501, 65535]),
            (66, "pitch_raise_mdeg", &[1501, 65535]),
        ] {
            for &value in values {
                reject(&bytes, at, &value.to_le_bytes(), name);
            }
        }
        let scales = [
            (68, "flipper_strength"),
            (70, "flipper_rubber_liveliness"),
            (72, "bumper_sling_strength"),
            (74, "rolling_friction"),
            (76, "rubber_restitution"),
            (80, "nudge_strength"),
            (82, "tilt_sensitivity"),
        ];
        for (at, name) in scales {
            for value in [0u16, 5001, u16::MAX] {
                reject(&bytes, at, &value.to_le_bytes(), name);
            }
        }
        for value in [i16::MIN, -1501, 1501, i16::MAX] {
            reject(&bytes, 78, &value.to_le_bytes(), "pitch_offset_mdeg");
        }
        bytes[46] = 2;
        reseal(&mut bytes);
        reject(&bytes, 45, &[3], "players");

        // Every value below is in range, but Tournament disallows each one.
        let tournament = canonical(SessionOptions {
            mode: GameMode::Tournament,
            difficulty: Difficulty::Hard,
            ..normal.options()
        });
        let bytes = wire(kind, SEED, TABLE, 0, Some(tournament), &[]);
        reject(&bytes, 47, &[1], "difficulty");
        reject(&bytes, 48, &[2], "preset");
        for (at, name) in scales {
            reject(&bytes, at, &999u16.to_le_bytes(), name);
        }
        reject(&bytes, 78, &1i16.to_le_bytes(), "pitch_offset_mdeg");
    }
}

fn payloads() -> [(Kind, Vec<u8>); 2] {
    let (r, g) = samples(custom(), TABLE);
    [
        (Kind::Input, input_payload(&r.events)),
        (Kind::Bot, bot_payload(&g.ops)),
    ]
}

#[test]
fn d4_v1_and_v2_check_framing_length_overflow_tick_cap_and_all_truncations() {
    for (kind, payload) in payloads() {
        for session in [None, Some(custom())] {
            let header = if session.is_some() { 84u64 } else { 44 };
            for data in [&[][..], payload.as_slice()] {
                let good = wire(kind, SEED, TABLE, MAX_TICKS, session, data);
                assert!(kind.decode(&good).is_ok());
                for end in 0..good.len() {
                    assert!(
                        kind.decode(&good[..end]).is_err(),
                        "accepted {kind:?} at {end}"
                    );
                }
                let mut bad = good.clone();
                bad[7] = 1;
                assert_eq!(kind.decode(&bad).unwrap_err(), ReplayError::BadMagic);
                for version in [0u32, 3, u32::MAX] {
                    let mut bad = good.clone();
                    bad[8..12].copy_from_slice(&version.to_le_bytes());
                    assert_eq!(
                        kind.decode(&bad).unwrap_err(),
                        ReplayError::UnsupportedVersion(version)
                    );
                }
                for extra in [1, 24, 40] {
                    let mut bad = good.clone();
                    bad.resize(bad.len() + extra, 0);
                    reseal(&mut bad);
                    assert_eq!(
                        kind.decode(&bad).unwrap_err(),
                        ReplayError::BadLength {
                            expected: good.len() as u64,
                            actual: bad.len() as u64,
                        }
                    );
                }
                for count in [1u64, 1 << 32, u64::MAX / 24, 1 << 61, u64::MAX] {
                    let mut bad = good.clone();
                    bad[36..44].copy_from_slice(&count.to_le_bytes());
                    let expected = (header + 8).saturating_add(count.saturating_mul(24));
                    let error = ReplayError::BadLength {
                        expected,
                        actual: good.len() as u64,
                    };
                    assert_eq!(kind.decode(&bad).unwrap_err(), error);
                    reseal(&mut bad);
                    assert_eq!(kind.decode(&bad).unwrap_err(), error);
                }
                for ticks in [MAX_TICKS + 1, u64::MAX] {
                    let bytes = wire(kind, SEED, TABLE, ticks, session, data);
                    assert_eq!(
                        kind.decode(&bytes).unwrap_err(),
                        ReplayError::TooManyTicks(ticks)
                    );
                }
            }
        }
    }
}

#[test]
fn d4_resealed_payload_errors_report_the_exact_event_or_operation() {
    for (kind, payload) in payloads() {
        for session in [None, Some(custom())] {
            let good = wire(kind, SEED, TABLE, 8, session, &payload);
            let header = if session.is_some() { 84 } else { 44 };
            for index in 0..3 {
                let at = header + index * 24;
                let reject = |offset: usize, value: &[u8]| {
                    let mut bad = good.clone();
                    bad[at + offset..at + offset + value.len()].copy_from_slice(value);
                    assert_eq!(kind.decode(&bad).unwrap_err(), ReplayError::Checksum);
                    reseal(&mut bad);
                    assert_eq!(
                        kind.decode(&bad).unwrap_err(),
                        ReplayError::BadEvent {
                            index: index as u64
                        }
                    );
                };
                reject(0, &0u64.to_le_bytes());
                reject(0, &9u64.to_le_bytes());
                if index > 0 {
                    reject(0, &1u64.to_le_bytes());
                }
                let tag = if kind == Kind::Input { 16 } else { 8 };
                reject(tag, &[255]);
                reject(tag + 1, &[255]);
                reject(tag + 2, &[1]);
                reject(tag + 3, &[128]);
                match (kind, index) {
                    (Kind::Input, 1) => reject(20, &f32::NAN.to_le_bytes()),
                    (Kind::Input, _) => reject(20, &2u32.to_le_bytes()),
                    (Kind::Bot, 0) => {
                        reject(12, &2u32.to_le_bytes());
                        for offset in 16..24 {
                            reject(offset, &[1]);
                        }
                    }
                    (Kind::Bot, 1) => {
                        reject(9, &[1]);
                        for offset in [12, 16, 20] {
                            for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
                                reject(offset, &bad.to_le_bytes());
                            }
                        }
                    }
                    (Kind::Bot, _) => {
                        for offset in 12..24 {
                            reject(offset, &[1]);
                        }
                    }
                }
            }
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 512, ..ProptestConfig::default() })]

    /// R11. Exercise both parsers with arbitrary bytes and with a correct
    /// length and checksum surrounding arbitrary settings or payload bytes.
    /// Never play back a fuzz input, even one accepted by the parser.
    #[test]
    fn d4_bounded_random_bytes_are_safe_and_accepted_v2_is_canonical(
        raw in prop::collection::vec(any::<u8>(), 0..2048),
        settings in prop::collection::vec(any::<u8>(), 40),
    ) {
        for kind in KINDS {
            let _ = kind.decode(&raw);
            let payload = &raw[..raw.len() / 24 * 24];
            for session in [None, Some(custom())] {
                let framed = wire(kind, SEED, TABLE, MAX_TICKS, session, payload);
                if let Ok((decoded, v2)) = kind.decode(&framed) {
                    prop_assert_eq!(decoded, session.unwrap_or_default());
                    prop_assert_eq!(v2, wire(kind, SEED, TABLE, MAX_TICKS, Some(decoded), payload));
                }
            }
            let mut framed = wire(kind, SEED, TABLE, 0, Some(custom()), &[]);
            framed[44..84].copy_from_slice(&settings);
            reseal(&mut framed);
            if let Ok((_, v2)) = kind.decode(&framed) {
                prop_assert_eq!(v2, framed);
            }
        }
    }
}

fn fixture(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join(path)
}

// Check the original checksum, prefix and payload by reconstructing the entire
// file, including any independent spawn prelude. Only the inner replay upgrades.
fn check_legacy(kind: Kind, file: &[u8], spawns: bool) {
    let (prelude, v1) = file.split_at(if spawns { 312 } else { 0 });
    if spawns {
        assert_eq!(&prelude[..16], b"KHZSPWN\0\x01\0\0\0\x08\0\0\0");
        let checksum = fnv(&prelude[..304]);
        assert_eq!(checksum, 0x198a_33e4_1bfc_667f);
        assert_eq!(&prelude[304..], checksum.to_le_bytes());
    }
    let (seed, hash, ticks, payload) = match kind {
        Kind::Input => {
            let r = Recording::from_bytes(v1).unwrap();
            (r.seed, r.table_hash, r.ticks, input_payload(&r.events))
        }
        Kind::Bot => {
            let g = GameRecording::from_bytes(v1).unwrap();
            (g.seed, g.table_hash, g.ticks, bot_payload(&g.ops))
        }
    };
    assert!(!payload.is_empty());
    let original = wire(kind, seed, hash, ticks, None, &payload);
    assert_eq!([prelude, &original].concat(), file);
    let default = SessionSettings::default();
    let expected = wire(kind, seed, hash, ticks, Some(default), &payload);
    let (settings, v2) = kind.decode(v1).unwrap();
    assert_eq!(settings, default);
    assert_eq!(v2, expected);
    assert_eq!(kind.decode(&v2).unwrap(), (default, expected));
}

#[test]
fn ac1_all_ten_committed_v1_files_upgrade_without_changing_payloads() {
    let web = fixture("../pin_web/tests/fixtures/recordings");
    for table in ["apex_circuit", "feature_lab", "sky_deck"] {
        for (suffix, kind) in [
            ("bot60", Kind::Bot),
            ("pat60", Kind::Input),
            ("mb8", Kind::Input),
        ] {
            let bytes = std::fs::read(web.join(format!("{table}_{suffix}.khzrec"))).unwrap();
            check_legacy(kind, &bytes, suffix == "mb8");
        }
    }
    let bytes = std::fs::read(fixture(
        "../pin_web/src/selftest/fixture/replay_table_ci.khzrec",
    ))
    .unwrap();
    check_legacy(Kind::Input, &bytes, false);
}

#[test]
fn ac1_ac4_real_10000_tick_recording_and_hand_framed_v1_match_committed_digest() {
    on_sim_thread(|| {
        let path = fixture("tests/fixtures/replay_table");
        let sim = Simulation::load(&path, SimConfig::default()).unwrap();
        let hash = sim.table_hash();
        let (sim, recorded) = pin_sim::cli::record_pattern(sim, 10_000, false);
        assert_eq!(sim.tick(), 10_000);
        assert_eq!(sim.state_hash(), GOLDEN);
        assert!(!recorded.events.is_empty());
        let payload = input_payload(&recorded.events);
        let v1 = wire(Kind::Input, DEFAULT_SEED, hash, 10_000, None, &payload);
        let legacy = Recording::from_bytes(&v1).unwrap();
        assert_eq!(legacy.to_bytes(), recorded.to_bytes());
        let upgraded = Recording::from_bytes(&legacy.to_bytes()).unwrap();
        assert_eq!(replay(&path, &legacy).unwrap(), GOLDEN);
        assert_eq!(replay(&path, &upgraded).unwrap(), GOLDEN);

        // The committed web stream can refer to a differently packaged
        // bundle. Compare the actual events and tick pattern independently.
        let original = Recording::load(&fixture(
            "../pin_web/src/selftest/fixture/replay_table_ci.khzrec",
        ))
        .unwrap();
        assert_eq!((original.seed, original.ticks), (DEFAULT_SEED, 10_000));
        assert_eq!(input_payload(&original.events), payload);
    });
}

fn outcome(result: replay::GameReplay) -> (u64, u64, Option<i64>) {
    (result.state_hash, result.ticks, result.score)
}

#[test]
fn ac1_legacy_inputs_and_bot_ops_replay_identically_after_upgrade() {
    on_sim_thread(|| {
        let path = bundle();
        let hash = support::load().table_hash();
        let settings = SessionSettings::default();
        let (r, g) = samples(settings, hash);
        let events = input_payload(&r.events);
        let ops = bot_payload(&g.ops);
        let old = Recording::from_bytes(&wire(Kind::Input, SEED, hash, 8, None, &events)).unwrap();
        let new = Recording::from_bytes(&old.to_bytes()).unwrap();
        let reference = support::drive(&path, SEED, 8, &r.events);
        assert_eq!(replay(&path, &old).unwrap(), reference.state_hash());
        assert_eq!(replay(&path, &new).unwrap(), reference.state_hash());

        let old = GameRecording::from_bytes(&wire(Kind::Bot, SEED, hash, 8, None, &ops)).unwrap();
        let new = GameRecording::from_bytes(&old.to_bytes()).unwrap();
        let result = outcome(replay_game(&path, &old).unwrap());
        assert_eq!(result.1, 8);
        assert_eq!(outcome(replay_game(&path, &new).unwrap()), result);
        assert_eq!(
            outcome(replay_game_with_settings(&path, &new, settings).unwrap()),
            result
        );
    });
}

fn with_session(session: SessionSettings) -> SimConfig {
    SimConfig {
        seed: SEED,
        session,
        ..SimConfig::default()
    }
}

fn position(sim: &Simulation) -> (u64, u64) {
    (sim.tick(), sim.state_hash())
}

#[test]
fn d3_ac2_nondefault_config_survives_load_record_save_load_and_play() {
    on_sim_thread(|| {
        fn config_contract<T: Copy + Eq>() {}
        config_contract::<SimConfig>();
        let default = SimConfig::default();
        assert_eq!(default.seed, DEFAULT_SEED);
        assert_eq!(default.session, SessionSettings::default());
        assert_eq!(default.lua.instruction_budget, 100_000);
        assert_eq!(default.wasm.fuel_per_callback, 100_000);

        let cfg = with_session(custom());
        let path = bundle();
        let sim = Simulation::load(&path, cfg).unwrap();
        assert_eq!(sim.config(), cfg);
        assert_eq!(sim.snapshot().session, SessionState::default());
        let mut recorder = Recorder::new(sim);
        assert_eq!(recorder.recording().session, cfg.session);
        let events = support::input_script(250, 42);
        for tick in 1..=250 {
            let inputs: Vec<_> = events.iter().filter(|e| e.0 == tick).map(|e| e.1).collect();
            recorder.step(&inputs);
        }
        let (sim, recorded) = recorder.finish();
        assert_eq!(sim.config(), cfg);
        assert_eq!(recorded.session, cfg.session);
        assert_eq!(recorded.seed, SEED);
        assert_eq!(recorded.events, events);
        assert_eq!(recorded.ticks, 250);
        let reference = sim.state_hash();
        let dir = support::temp_dir("session-input");
        let file = dir.join("input.khzrec");
        recorded.save(&file).unwrap();
        let loaded = Recording::load(&file).unwrap();
        assert_eq!(loaded.session, cfg.session);
        assert_eq!(loaded.to_bytes(), recorded.to_bytes());
        assert_eq!(replay(&path, &loaded).unwrap(), reference);
        assert_eq!(
            replay_with_settings(&path, &loaded, cfg.session).unwrap(),
            reference
        );
        let mut preloaded = Simulation::load(&path, cfg).unwrap();
        assert_eq!(
            Recorder::try_play(&mut preloaded, &loaded).unwrap(),
            reference
        );
        assert_eq!(position(&preloaded), (250, reference));
        assert_eq!(preloaded.config(), cfg);
        // Session metadata has no effect on this script-driven fixture.
        let baseline = support::drive(&path, SEED, 250, &events);
        assert_eq!(position(&baseline), position(&sim));
    });
}

fn one_game(cfg: SimConfig) -> SoakConfig {
    SoakConfig {
        games: 1,
        threads: 1,
        max_game_ticks: 1000,
        check_tick_budget: false,
        measure_timing: false,
        sim: cfg,
        ..SoakConfig::default()
    }
}

#[test]
fn d3_ac2_sampled_bot_game_keeps_the_session_seed_ticks_and_exact_inputs() {
    on_sim_thread(|| {
        let path = fixture("tests/fixtures/autoplay/clean");
        let cfg = with_session(custom());
        let capture = |cfg| {
            let samples = run_soak_recording(&path, &one_game(cfg), &[0])
                .unwrap()
                .recordings;
            assert_eq!(samples.len(), 1);
            let (index, g) = samples.into_iter().next().unwrap();
            assert_eq!(index, 0);
            assert_eq!(g.session, cfg.session);
            assert!((1..=1000).contains(&g.ticks));
            assert!(!g.ops.is_empty());
            g
        };
        let recorded = capture(cfg);
        let baseline = capture(with_session(SessionSettings::default()));
        assert_eq!(
            (recorded.seed, recorded.ticks),
            (baseline.seed, baseline.ticks)
        );
        assert_eq!(bot_payload(&recorded.ops), bot_payload(&baseline.ops));
        let dir = support::temp_dir("session-bot");
        let file = dir.join("bot.khzrec");
        recorded.save(&file).unwrap();
        let loaded = GameRecording::load(&file).unwrap();
        assert_eq!(loaded.session, cfg.session);
        assert_eq!(loaded.to_bytes(), recorded.to_bytes());
        let mut sim = Simulation::load(
            &path,
            SimConfig {
                seed: loaded.seed,
                ..cfg
            },
        )
        .unwrap();
        let played = outcome(GameRecording::play(&mut sim, &loaded).unwrap());
        assert_eq!(played.0, sim.state_hash());
        assert_eq!(played.1, recorded.ticks);
        assert_eq!(played, outcome(replay_game(&path, &loaded).unwrap()));
        assert_eq!(
            played,
            outcome(replay_game_with_settings(&path, &loaded, cfg.session).unwrap())
        );
        assert_eq!(played, outcome(replay_game(&path, &baseline).unwrap()));
    });
}

fn assert_mismatch(sim: &mut Simulation, recorded: SessionSettings, field: &str) {
    let expected = sim.config().session;
    let before = position(sim);
    let (r, g) = samples(recorded, sim.table_hash());
    assert_setting_error(
        replay_with_settings(&bundle(), &r, expected).unwrap_err(),
        field,
        true,
    );
    assert_setting_error(
        replay_game_with_settings(&bundle(), &g, expected).unwrap_err(),
        field,
        true,
    );
    assert_setting_error(Recorder::try_play(sim, &r).unwrap_err(), field, true);
    assert_eq!(position(sim), before);
    assert_setting_error(GameRecording::play(sim, &g).unwrap_err(), field, true);
    assert_eq!(position(sim), before);
}

#[test]
fn ac2_each_changed_leaf_is_compared_including_inactive_modes_and_saved_tuning() {
    on_sim_thread(|| {
        let mut sim = support::load_at(&bundle(), SEED);
        macro_rules! changed {
            ($expected:literal, $($field:ident).+, $value:expr) => {{
                let mut options = SessionSettings::default().options();
                options.$($field).+ = $value;
                let settings = canonical(options);
                assert_ne!(settings, sim.config().session);
                check_v2(settings);
                assert_mismatch(&mut sim, settings, $expected);
            }};
        }
        changed!("mode", mode, GameMode::OneBall);
        changed!("players", players, 2);
        changed!("player_limit", player_limit, 2);
        changed!("difficulty", difficulty, Difficulty::Hard);
        changed!("preset", preset, PhysicsPreset::Arcade);
        changed!("practice.minutes", practice.minutes, None);
        changed!("time.minutes", time.minutes, 30);
        changed!("flips", flips.flips, 500);
        changed!("metres", distance.metres, 5000);
        changed!("ball_save_s", arcade.ball_save_s, 10);
        changed!("score_step", arcade.score_step, u32::MAX);
        changed!("switch_hits", arcade.switch_hits, u16::MAX);
        changed!("slow_scale_permille", arcade.slow_scale_permille, 100);
        changed!("slow_duration_s", arcade.slow_duration_s, 6);
        changed!("pitch_raise_mdeg", tournament.pitch_raise_mdeg, 1500);
        changed!("flipper_strength", tuning.flipper_strength, 1);
        changed!(
            "flipper_rubber_liveliness",
            tuning.flipper_rubber_liveliness,
            5000
        );
        changed!("bumper_sling_strength", tuning.bumper_sling_strength, 1001);
        changed!("rolling_friction", tuning.rolling_friction, 999);
        changed!("rubber_restitution", tuning.rubber_restitution, 2222);
        changed!("pitch_offset_mdeg", tuning.pitch_offset_mdeg, -1500);
        changed!("nudge_strength", tuning.nudge_strength, 1499);
        changed!("tilt_sensitivity", tuning.tilt_sensitivity, 1700);
        // Several fields differ. The diagnostic starts with the first one.
        assert_mismatch(&mut sim, custom(), "mode");
    });
}

fn assert_table_error(error: ReplayError, recorded: u64, bundle: u64) {
    assert_eq!(error, ReplayError::TableMismatch { recorded, bundle });
    let text = error.to_string().to_lowercase();
    assert!(text.contains("table") && text.contains("hash"), "{text}");
}

#[test]
fn ac2_table_and_session_refusals_are_atomic_even_at_zero_ticks_or_on_continuation() {
    on_sim_thread(|| {
        let settings = custom();
        let path = bundle();
        let mut sim = Simulation::load(&path, with_session(settings)).unwrap();
        let hash = sim.table_hash();
        let wrong = hash ^ (1 << 63);
        for advanced in [0, 3] {
            sim.advance(advanced);
            let before = position(&sim);
            for empty in [true, false] {
                let (mut r, mut g) = samples(settings, wrong);
                if empty {
                    r.ticks = 0;
                    r.events.clear();
                    g.ticks = 0;
                    g.ops.clear();
                }
                assert_table_error(replay(&path, &r).unwrap_err(), wrong, hash);
                assert_table_error(replay_game(&path, &g).unwrap_err(), wrong, hash);
                assert_table_error(
                    replay_with_settings(&path, &r, settings).unwrap_err(),
                    wrong,
                    hash,
                );
                assert_table_error(
                    replay_game_with_settings(&path, &g, settings).unwrap_err(),
                    wrong,
                    hash,
                );
                assert_table_error(Recorder::try_play(&mut sim, &r).unwrap_err(), wrong, hash);
                assert_eq!(position(&sim), before);
                assert_table_error(GameRecording::play(&mut sim, &g).unwrap_err(), wrong, hash);
                assert_eq!(position(&sim), before);
                r.table_hash = hash;
                g.table_hash = hash;
                r.session = SessionSettings::default();
                g.session = r.session;
                assert_setting_error(Recorder::try_play(&mut sim, &r).unwrap_err(), "mode", true);
                assert_eq!(position(&sim), before);
                assert_setting_error(GameRecording::play(&mut sim, &g).unwrap_err(), "mode", true);
                assert_eq!(position(&sim), before);
                let trusted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    Recorder::play(&mut sim, &r)
                }));
                assert!(trusted.is_err());
                assert_eq!(position(&sim), before);
            }
        }
    });
}

#[test]
fn ac2_preflight_rejects_before_script_initialization() {
    on_sim_thread(|| {
        let broken = support::bundle_with_script("session-broken", "this is invalid Lua");
        assert!(Simulation::load(&broken, SimConfig::default()).is_err());
        let (mut r, mut g) = samples(custom(), TABLE);
        // Recover the actual hash via a native mismatch. This also requires
        // the table identity check to precede the script load.
        let ReplayError::TableMismatch { recorded, bundle } = replay(&broken, &r).unwrap_err()
        else {
            panic!("expected table mismatch before script initialization");
        };
        assert_eq!(recorded, TABLE);
        assert_table_error(replay_game(&broken, &g).unwrap_err(), TABLE, bundle);
        r.table_hash = bundle;
        g.table_hash = bundle;
        let expected = SessionSettings::default();
        assert_setting_error(
            replay_with_settings(&broken, &r, expected).unwrap_err(),
            "mode",
            true,
        );
        assert_setting_error(
            replay_game_with_settings(&broken, &g, expected).unwrap_err(),
            "mode",
            true,
        );
        assert!(matches!(replay(&broken, &r), Err(ReplayError::Sim(_))));
        assert!(matches!(replay_game(&broken, &g), Err(ReplayError::Sim(_))));
    });
}

#[test]
fn d4_recorder_still_requires_tick_zero_and_default_script_limits() {
    fn rejected(cfg: SimConfig, tick: u64) {
        let mut sim = Simulation::load(&bundle(), cfg).unwrap();
        sim.advance(tick);
        let attempt = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let _ = Recorder::new(sim);
        }));
        assert!(attempt.is_err());
    }
    on_sim_thread(|| {
        let cfg = with_session(custom());
        rejected(cfg, 1);
        let mut lua = cfg;
        lua.lua.instruction_budget -= 1;
        let mut wasm = cfg;
        wasm.wasm.fuel_per_callback -= 1;
        for limited in [lua, wasm] {
            rejected(limited, 0);
            let path = fixture("tests/fixtures/autoplay/clean");
            assert!(run_soak_recording(&path, &one_game(limited), &[0]).is_err());
        }
    });
}

/// The web corpus uses generated bundles. Native replay must refuse a
/// different bundle, even for a genuine committed v1 file. Exercise its exact
/// operation stream in both versions on a single native fixture as well.
/// The web corpus tests separately exercise the unmodified originals.
#[test]
fn ac1_foreign_bot_recording_is_refused_and_its_reframed_stream_replays_equally() {
    on_sim_thread(|| {
        let path = bundle();
        let bytes = std::fs::read(fixture(
            "../pin_web/tests/fixtures/recordings/apex_circuit_bot60.khzrec",
        ))
        .unwrap();
        let foreign = GameRecording::from_bytes(&bytes).unwrap();
        let hash = support::load().table_hash();
        assert_ne!(hash, foreign.table_hash);
        assert_table_error(
            replay_game(&path, &foreign).unwrap_err(),
            foreign.table_hash,
            hash,
        );

        let payload = &bytes[44..bytes.len() - 8];
        assert_eq!(foreign.ticks, 60_000);
        let reframed = wire(Kind::Bot, foreign.seed, hash, foreign.ticks, None, payload);
        let v1 = GameRecording::from_bytes(&reframed).unwrap();
        let v2 = GameRecording::from_bytes(&v1.to_bytes()).unwrap();
        assert_eq!(bot_payload(&v1.ops), payload);
        assert_eq!(bot_payload(&v2.ops), payload);
        let result = outcome(replay_game(&path, &v1).unwrap());
        assert_eq!(result.1, foreign.ticks);
        assert_eq!(outcome(replay_game(&path, &v2).unwrap()), result);
    });
}

#[test]
fn d4_direct_replay_of_oversized_counts_refuses_before_any_tick() {
    on_sim_thread(|| {
        let path = bundle();
        let mut sim = Simulation::load(&path, with_session(custom())).unwrap();
        let before = position(&sim);
        let (mut r, mut g) = samples(custom(), sim.table_hash());
        let oversized = MAX_TICKS + 1;
        r.ticks = oversized;
        g.ticks = oversized;
        let expected = ReplayError::TooManyTicks(oversized);
        assert_eq!(replay(&path, &r).unwrap_err(), expected);
        assert_eq!(replay_game(&path, &g).unwrap_err(), expected);
        assert_eq!(Recorder::try_play(&mut sim, &r).unwrap_err(), expected);
        assert_eq!(position(&sim), before);
        assert_eq!(GameRecording::play(&mut sim, &g).unwrap_err(), expected);
        assert_eq!(position(&sim), before);
    });
}
