//! Subphase 2.5 gate step 5: the replay file parser never panics on
//! arbitrary bytes, bounds its allocation by the input length, and rejects
//! every malformed field.

use pin_core::input::{CabinetAxis, CabinetInput, InputEvent};
use pin_core::session::{
    ArcadeParams, Difficulty, DistanceParams, FlipsParams, GameMode, PhysicsPreset, PhysicsTuning,
    PracticeParams, SessionOptions, SessionSettings, TimeParams, TournamentParams,
};
use pin_sim::hash::fnv1a64;
use pin_sim::replay::game::{
    GAME_HEADER_BYTES, GAME_MAGIC, GAME_OP_BYTES, GAME_TRAILER_BYTES, GAME_VERSION,
};
use pin_sim::replay::{
    EVENT_BYTES, HEADER_BYTES, MAGIC, MAX_TICKS, Recording, ReplayError, TRAILER_BYTES, VERSION,
};
use pin_sim::replay::{GameOp, GameRecording, check_settings};
use proptest::prelude::*;

fn sample() -> Recording {
    Recording {
        seed: 0x4B485A,
        session: SessionSettings::default(),
        table_hash: 0x0123_4567_89ab_cdef,
        ticks: 50,
        events: vec![
            (1, InputEvent::button(1, CabinetInput::Start, true)),
            (1, InputEvent::axis(2, CabinetAxis::Plunger, 0.75)),
            (7, InputEvent::button(6_500_000, CabinetInput::Tilt, false)),
            (50, InputEvent::axis(49_000_000, CabinetAxis::NudgeY, -1.0)),
        ],
    }
}

/// Recomputes the trailer after editing the body.
fn reseal(bytes: &mut [u8]) {
    let body = bytes.len() - TRAILER_BYTES;
    let sum = fnv1a64(&bytes[..body]);
    bytes[body..].copy_from_slice(&sum.to_le_bytes());
}

#[test]
fn round_trip_and_layout() {
    let r = sample();
    let b = r.to_bytes();
    assert_eq!(b.len(), HEADER_BYTES + 4 * EVENT_BYTES + TRAILER_BYTES);
    assert_eq!(&b[..8], &MAGIC);
    assert_eq!(u32::from_le_bytes(b[8..12].try_into().unwrap()), VERSION);
    assert_eq!(Recording::from_bytes(&b).unwrap(), r);
    let empty = Recording::new(1, 2);
    assert_eq!(Recording::from_bytes(&empty.to_bytes()).unwrap(), empty);
    assert_eq!(r.events_on(1).len(), 2);
    assert_eq!(r.events_on(7).len(), 1);
    assert!(r.events_on(8).is_empty());
}

#[test]
fn tick_count_is_capped() {
    // Valid 52-byte v1 and 92-byte v2 envelopes cannot bypass the tick cap.
    let mut r = Recording::new(1, 2);
    r.ticks = u64::MAX;
    let v1 = legacy(&MAGIC, 1, 2, u64::MAX, &[]);
    let v2 = r.to_bytes();
    assert_eq!(v1.len(), 52);
    assert_eq!(v2.len(), 92);
    for b in [v1, v2] {
        assert_eq!(
            Recording::from_bytes(&b),
            Err(ReplayError::TooManyTicks(u64::MAX))
        );
    }
    r.ticks = MAX_TICKS + 1;
    let e = Recording::from_bytes(&r.to_bytes()).unwrap_err();
    assert_eq!(e, ReplayError::TooManyTicks(MAX_TICKS + 1));
    assert!(e.to_string().contains("ticks"));
    r.ticks = MAX_TICKS;
    assert_eq!(Recording::from_bytes(&r.to_bytes()).unwrap(), r);
    // replay() refuses a hand-built recording before touching the bundle.
    r.ticks = MAX_TICKS + 1;
    let missing = std::env::temp_dir().join("pin_sim_2_5_no_bundle_for_ticks");
    assert_eq!(
        pin_sim::replay::replay(&missing, &r),
        Err(ReplayError::TooManyTicks(MAX_TICKS + 1))
    );
}

#[test]
fn save_and_load_files() {
    let dir = std::env::temp_dir().join(format!("pin_sim_2_5_fmt_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("r.khzrec");
    sample().save(&path).unwrap();
    assert_eq!(Recording::load(&path).unwrap(), sample());
    assert!(matches!(
        Recording::load(&dir.join("missing")),
        Err(ReplayError::Io(_))
    ));
    assert!(matches!(
        sample().save(&dir.join("no/such/dir/x")),
        Err(ReplayError::Io(_))
    ));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn malformed_files_are_rejected() {
    let good = sample().to_bytes();
    assert_eq!(Recording::from_bytes(b""), Err(ReplayError::BadMagic));
    assert_eq!(
        Recording::from_bytes(b"KHZREPL"),
        Err(ReplayError::BadMagic)
    );
    let mut b = good.clone();
    b[0] = b'X';
    assert_eq!(Recording::from_bytes(&b), Err(ReplayError::BadMagic));
    assert!(matches!(
        Recording::from_bytes(&good[..20]),
        Err(ReplayError::BadLength { .. })
    ));
    let mut b = good.clone();
    b[8] = 3;
    assert_eq!(
        Recording::from_bytes(&b),
        Err(ReplayError::UnsupportedVersion(3))
    );
    assert!(matches!(
        Recording::from_bytes(&good[..good.len() - 1]),
        Err(ReplayError::BadLength { .. })
    ));
    let mut long = good.clone();
    long.push(0);
    assert!(matches!(
        Recording::from_bytes(&long),
        Err(ReplayError::BadLength { .. })
    ));
    // A huge declared count is a length error, not an allocation.
    let mut b = good.clone();
    b[36..44].copy_from_slice(&u64::MAX.to_le_bytes());
    assert!(matches!(
        Recording::from_bytes(&b),
        Err(ReplayError::BadLength { .. })
    ));
    let mut b = good.clone();
    let last = b.len() - 1;
    b[last] ^= 1;
    assert_eq!(Recording::from_bytes(&b), Err(ReplayError::Checksum));

    let event = |i: usize| HEADER_BYTES + i * EVENT_BYTES;
    let cases: [(usize, usize, &[u8]); 9] = [
        (0, 0, &0u64.to_le_bytes()),                // tick 0
        (3, 0, &51u64.to_le_bytes()),               // tick > ticks
        (3, 0, &[6]),                               // tick 50 → 6: decreasing
        (0, 16, &[2]),                              // unknown kind
        (0, 17, &[8]),                              // unknown cabinet input
        (1, 17, &[5]),                              // unknown axis
        (0, 20, &2u32.to_le_bytes()),               // button value not 0/1
        (1, 20, &f32::NAN.to_bits().to_le_bytes()), // non-finite axis
        (0, 18, &[1]),                              // reserved byte
    ];
    for (i, (ev, off, patch)) in cases.iter().enumerate() {
        let mut b = good.clone();
        let at = event(*ev) + off;
        b[at..at + patch.len()].copy_from_slice(patch);
        reseal(&mut b);
        assert!(
            matches!(Recording::from_bytes(&b), Err(ReplayError::BadEvent { .. })),
            "case {i}: {:?}",
            Recording::from_bytes(&b)
        );
    }
    for e in [
        ReplayError::BadMagic,
        ReplayError::UnsupportedVersion(9),
        ReplayError::BadLength {
            expected: 1,
            actual: 2,
        },
        ReplayError::Checksum,
        ReplayError::BadSettings { field: "preset" },
        ReplayError::SettingsMismatch {
            field: "practice.minutes",
        },
        ReplayError::BadEvent { index: 3 },
        ReplayError::TableMismatch {
            recorded: 1,
            bundle: 2,
        },
        ReplayError::Io("x".into()),
    ] {
        assert!(!e.to_string().is_empty());
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    #[test]
    fn arbitrary_bytes_never_panic(bytes in proptest::collection::vec(any::<u8>(), 0..512)) {
        let _ = Recording::from_bytes(&bytes);
    }

    #[test]
    fn arbitrary_bytes_behind_a_valid_header_never_panic(
        tail in proptest::collection::vec(any::<u8>(), 0..400),
        count in any::<u64>(),
        seal in any::<bool>(),
    ) {
        let mut b = Vec::new();
        b.extend_from_slice(&MAGIC);
        b.extend_from_slice(&VERSION.to_le_bytes());
        b.extend_from_slice(&[0u8; 24]);
        b.extend_from_slice(&count.to_le_bytes());
        b.extend_from_slice(&Recording::new(0, 0).to_bytes()[44..HEADER_BYTES]);
        b.extend_from_slice(&tail);
        if seal && b.len() >= HEADER_BYTES + TRAILER_BYTES {
            reseal(&mut b);
        }
        if let Ok(r) = Recording::from_bytes(&b) {
            prop_assert!(r.events.len() * EVENT_BYTES <= b.len());
            prop_assert_eq!(Recording::from_bytes(&r.to_bytes()).unwrap(), r);
        }
    }

    /// Events inside a valid envelope (positive tick limit, event count
    /// matching the body, checksum recomputed after editing the events):
    /// the length and checksum checks pass, so every case reaches the event
    /// parser. Unedited recordings parse back exactly; an edited one either
    /// parses and round-trips or is a `BadEvent` at a real index.
    #[test]
    fn edited_events_in_a_valid_envelope_reach_the_event_parser(
        seed in any::<u64>(),
        table in any::<u64>(),
        ticks in 1u64..200,
        raw in proptest::collection::vec((any::<u64>(), any::<u64>(), 0usize..8, any::<bool>(), -1.0f32..1.0, any::<bool>()), 0..24),
        edits in proptest::collection::vec((any::<usize>(), any::<u8>()), 0..4),
    ) {
        let mut events: Vec<(u64, InputEvent)> = raw
            .iter()
            .map(|&(t, ts, code, pressed, v, axis)| {
                let e = if axis {
                    InputEvent::axis(ts, CabinetAxis::ALL[code % 5], v)
                } else {
                    InputEvent::button(ts, CabinetInput::ALL[code], pressed)
                };
                (t % ticks + 1, e)
            })
            .collect();
        events.sort_by_key(|(t, _)| *t);
        let n = events.len();
        let r = Recording { seed, table_hash: table, session: SessionSettings::default(), ticks, events };
        let mut b = r.to_bytes();
        prop_assert_eq!(
            u64::from_le_bytes(b[36..44].try_into().unwrap()),
            n as u64
        );
        let edited = n > 0 && !edits.is_empty();
        if edited {
            for &(pos, byte) in &edits {
                b[HEADER_BYTES + pos % (n * EVENT_BYTES)] = byte;
            }
            reseal(&mut b);
        }
        match Recording::from_bytes(&b) {
            Ok(back) => {
                prop_assert_eq!(back.events.len(), n);
                prop_assert_eq!((back.seed, back.table_hash, back.ticks), (seed, table, ticks));
                if !edited {
                    prop_assert_eq!(&back, &r);
                }
                prop_assert_eq!(Recording::from_bytes(&back.to_bytes()).unwrap(), back);
            }
            Err(ReplayError::BadEvent { index }) => {
                prop_assert!(edited, "an unedited recording was refused");
                prop_assert!(index < n as u64);
            }
            Err(e) => prop_assert!(false, "envelope check failed: {e}"),
        }
    }

    #[test]
    fn flipped_bits_never_panic(pos in 0usize..1000, bit in 0u8..8, reseal_it in any::<bool>()) {
        let mut b = sample().to_bytes();
        let at = pos % b.len();
        b[at] ^= 1 << bit;
        if reseal_it {
            reseal(&mut b);
        }
        let _ = Recording::from_bytes(&b);
    }

    #[test]
    fn valid_recordings_round_trip(
        seed in any::<u64>(),
        table in any::<u64>(),
        raw in proptest::collection::vec((1u64..100, any::<u64>(), 0usize..8, any::<bool>(), -1.0f32..1.0, any::<bool>()), 0..40),
    ) {
        let mut events: Vec<(u64, InputEvent)> = raw
            .iter()
            .map(|&(t, ts, code, pressed, v, axis)| {
                let e = if axis {
                    InputEvent::axis(ts, CabinetAxis::ALL[code % 5], v)
                } else {
                    InputEvent::button(ts, CabinetInput::ALL[code], pressed)
                };
                (t, e)
            })
            .collect();
        events.sort_by_key(|(t, _)| *t);
        let r = Recording { seed, table_hash: table, session: SessionSettings::default(), ticks: 100, events };
        prop_assert_eq!(Recording::from_bytes(&r.to_bytes()).unwrap(), r);
    }
}

/// Original 44-byte header, written without using the current codec.
fn legacy(magic: &[u8; 8], seed: u64, table: u64, ticks: u64, payload: &[u8]) -> Vec<u8> {
    assert_eq!(payload.len() % 24, 0);
    let mut bytes = magic.to_vec();
    bytes.extend_from_slice(&1u32.to_le_bytes());
    for value in [seed, table, ticks, payload.len() as u64 / 24] {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes.extend_from_slice(payload);
    bytes.extend_from_slice(&fnv1a64(&bytes).to_le_bytes());
    bytes
}

fn parse(bytes: &[u8]) -> Result<(SessionSettings, Vec<u8>), ReplayError> {
    if bytes.starts_with(&GAME_MAGIC) {
        let r = GameRecording::from_bytes(bytes)?;
        Ok((r.session, r.to_bytes()))
    } else {
        let r = Recording::from_bytes(bytes)?;
        Ok((r.session, r.to_bytes()))
    }
}

#[test]
fn v1_upgrades_preserve_every_payload_bit_and_each_version_enforces_its_length() {
    assert_eq!(
        (VERSION, HEADER_BYTES, EVENT_BYTES, TRAILER_BYTES),
        (2, 84, 24, 8)
    );
    assert_eq!(
        (
            GAME_VERSION,
            GAME_HEADER_BYTES,
            GAME_OP_BYTES,
            GAME_TRAILER_BYTES
        ),
        (2, 84, 24, 8)
    );
    let mut input = Recording::new(9, 7);
    let mut game = GameRecording::new(9, 7);
    for ticks in [0, MAX_TICKS] {
        input.ticks = ticks;
        game.ticks = ticks;
        if ticks > 0 {
            input
                .events
                .push((ticks, InputEvent::axis(0, CabinetAxis::Plunger, -0.0)));
            game.ops.push((
                ticks,
                GameOp::Nudge {
                    dv: [1.0, -2.0, -0.0],
                },
            ));
        }
        for (magic, v2) in [(&MAGIC, input.to_bytes()), (&GAME_MAGIC, game.to_bytes())] {
            let payload = &v2[84..v2.len() - 8];
            assert_eq!(payload.len(), if ticks == 0 { 0 } else { 24 });
            if ticks > 0 {
                assert_eq!(payload[20..24], (-0.0f32).to_le_bytes());
            }
            let v1 = legacy(magic, 9, 7, ticks, payload);
            assert_eq!(v1.len(), 52 + payload.len());
            assert_eq!(v2.len(), 92 + payload.len());
            for (file, start) in [(&v1, 44), (&v2, 84)] {
                let (session, upgraded) = parse(file).unwrap();
                assert_eq!(session, SessionSettings::default());
                assert_eq!(upgraded, v2);
                for end in 8..file.len() {
                    assert!(parse(&file[..end]).is_err());
                }
                let mut bad = file.clone();
                bad[36..44].copy_from_slice(&u64::MAX.to_le_bytes());
                assert_eq!(
                    parse(&bad),
                    Err(ReplayError::BadLength {
                        expected: u64::MAX,
                        actual: file.len() as u64
                    })
                );
                if ticks > 0 {
                    let mut bad = file.clone();
                    bad[start..start + 8].fill(0);
                    reseal(&mut bad);
                    assert_eq!(parse(&bad), Err(ReplayError::BadEvent { index: 0 }));
                }
            }
        }
    }
}

#[test]
fn both_writers_store_even_inactive_settings_at_the_same_offsets() {
    let raw = SessionOptions {
        mode: GameMode::Flips,
        players: 2,
        player_limit: 3,
        difficulty: Difficulty::Easy,
        preset: PhysicsPreset::Custom,
        practice: PracticeParams { minutes: None },
        time: TimeParams { minutes: 22 },
        flips: FlipsParams { flips: 258 },
        distance: DistanceParams { metres: 1027 },
        arcade: ArcadeParams {
            ball_save_s: 19,
            score_step: 0x08070605,
            switch_hits: 0x0a09,
            slow_scale_permille: 267,
            slow_duration_s: 6,
        },
        tournament: TournamentParams {
            pitch_raise_mdeg: 524,
        },
        tuning: PhysicsTuning {
            flipper_strength: 269,
            flipper_rubber_liveliness: 270,
            bumper_sling_strength: 271,
            rolling_friction: 272,
            rubber_restitution: 273,
            pitch_offset_mdeg: -257,
            nudge_strength: 274,
            tilt_sensitivity: 275,
        },
    };
    let (session, changed) = SessionSettings::new(raw);
    assert!(!changed);
    let mut input = sample();
    input.session = session;
    let mut game = GameRecording::new(9, 7);
    game.session = session;
    game.ticks = 2;
    game.ops.push((
        1,
        GameOp::Nudge {
            dv: [0.0, -0.0, 1.0],
        },
    ));
    for bytes in [input.to_bytes(), game.to_bytes()] {
        assert_eq!(
            bytes[44..84],
            [
                5, 2, 3, 0, 2, 0, 22, 19, 2, 1, 3, 4, 5, 6, 7, 8, 9, 10, 11, 1, 6, 0, 12, 2, 13, 1,
                14, 1, 15, 1, 16, 1, 17, 1, 255, 254, 18, 1, 19, 1,
            ]
        );
        let (decoded, canonical) = parse(&bytes).unwrap();
        assert_eq!(decoded.options(), raw);
        assert_eq!(canonical, bytes);
    }
}

#[test]
fn checksum_precedes_rejection_of_every_noncanonical_session_field() {
    let patches: &[(usize, &[u8], &str)] = &[
        (44, &[8], "mode"),
        (45, &[5], "players"),
        (46, &[0], "player_limit"),
        (47, &[3], "difficulty"),
        (48, &[3], "preset"),
        (49, &[7], "practice.minutes"),
        (50, &[0], "time.minutes"),
        (51, &[31], "arcade.ball_save_s"),
        (52, &[24], "flips.flips"),
        (54, &[0, 0], "distance.metres"),
        (56, &[0; 4], "arcade.score_step"),
        (60, &[0; 2], "arcade.switch_hits"),
        (62, &[99], "arcade.slow_scale_permille"),
        (64, &[7], "arcade.slow_duration_s"),
        (65, &[1], "reserved"),
        (66, &[255; 2], "tournament.pitch_raise_mdeg"),
        (68, &[0; 2], "tuning.flipper_strength"),
        (70, &[0; 2], "tuning.flipper_rubber_liveliness"),
        (72, &[0; 2], "tuning.bumper_sling_strength"),
        (74, &[0; 2], "tuning.rolling_friction"),
        (76, &[0; 2], "tuning.rubber_restitution"),
        (78, &[0, 128], "tuning.pitch_offset_mdeg"),
        (80, &[0; 2], "tuning.nudge_strength"),
        (82, &[0; 2], "tuning.tilt_sensitivity"),
        (44, &[7], "difficulty"),
        (44, &[7, 1, 4, 2, 2], "preset"),
    ];
    for good in [
        Recording::new(0, 0).to_bytes(),
        GameRecording::new(0, 0).to_bytes(),
    ] {
        for &(at, patch, field) in patches {
            let mut bad = good.clone();
            bad[at..at + patch.len()].copy_from_slice(patch);
            assert_eq!(parse(&bad), Err(ReplayError::Checksum));
            reseal(&mut bad);
            let err = parse(&bad).unwrap_err();
            assert_eq!(err, ReplayError::BadSettings { field });
            assert!(err.to_string().contains(field));
        }
        let mut bad = good;
        bad[44] = GameMode::Tournament.index();
        bad[47] = Difficulty::Hard.index();
        bad[82] ^= 1;
        reseal(&mut bad);
        assert_eq!(
            parse(&bad),
            Err(ReplayError::BadSettings {
                field: "tuning.tilt_sensitivity"
            })
        );
    }
    let default = SessionSettings::default();
    let mut edit = default.options();
    edit.arcade.slow_duration_s = 6;
    edit.tuning.pitch_offset_mdeg = 1;
    let changed = SessionSettings::new(edit).0;
    assert_eq!(check_settings(changed, changed), Ok(()));
    let err = check_settings(default, changed).unwrap_err();
    assert_eq!(
        err,
        ReplayError::SettingsMismatch {
            field: "arcade.slow_duration_s"
        }
    );
    assert!(err.to_string().contains("settings mismatch"));
    assert!(err.to_string().contains("arcade.slow_duration_s"));
}

proptest! {
    /// The length and checksum always match. Random extension edits must
    /// either fail validation or survive decoding and re-encoding exactly.
    #[test]
    fn checksummed_session_edits_are_canonical(edits in prop::collection::vec((44usize..84, any::<u8>()), 1..41)) {
        for mut bytes in [sample().to_bytes(), GameRecording::new(1,2).to_bytes()] {
            for &(at, byte) in &edits {
                bytes[at] = byte;
            }
            reseal(&mut bytes);
            match parse(&bytes) {
                Ok((_, encoded)) => prop_assert_eq!(encoded, bytes),
                Err(ReplayError::BadSettings { .. }) => (),
                Err(e) => prop_assert!(false, "unexpected error: {e}"),
            }
        }
    }
}
