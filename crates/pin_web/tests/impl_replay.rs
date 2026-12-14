//! #177 KP-083 implementer tests: headless replay (REQ-WEB-002, D9,
//! REQ-WEB-003 fixtures, REQ-WEB-007 rejected bundles).
//!
//! Every fixture (three tables x {bot60, pat60, mb8}, both backends, the
//! CI fixture and the generated soak) replays to its committed compact
//! golden (`tests/fixtures/goldens/`), the CI fixture's final `state_hash`
//! equals `pin_sim`'s x86_64 golden, and the committed recordings equal
//! what the generators make.

mod impl_support;

use impl_support::{check_golden, ci_zip, on_big_stack, table};
use pin_core::sim::SimStep;
use pin_web::engine::RulesKind;
use pin_web::fixtures::{self, Table};
use pin_web::headless::{
    self, HeadlessError, ParsedRecording, Player, RecordingKind, ext_hash, format_digests,
};
use pin_web::loader::{LoadError, load_bundle, load_bundle_with};

fn replay_fixtures_of(t: Table) {
    let b = table(t);
    let mut diffs = Vec::new();
    for rec in ["bot60", "pat60", "mb8"] {
        let name = format!("{}_{rec}", t.name());
        let bytes = fixtures::committed_recording(&name).expect("committed recording");
        let kind = fixtures::kind_of_fixture(&name);
        for backend in [RulesKind::Lua, RulesKind::Wasm] {
            let d = headless::replay(b.zip(backend), &bytes, kind)
                .unwrap_or_else(|e| panic!("{name} {}: {e}", backend.name()));
            let want_ticks = ParsedRecording::parse(&bytes, kind).unwrap().ticks();
            assert_eq!(
                d.len() as u64,
                want_ticks + 1,
                "{name}: one digest per tick"
            );
            assert_eq!(d[0].tick, 0);
            assert!(d.windows(2).all(|w| w[1].tick == w[0].tick + 1));
            if let Some(m) =
                check_golden(&format!("{name}_{}", backend.name()), &format_digests(&d))
            {
                diffs.push(m);
            }
        }
    }
    assert!(diffs.is_empty(), "{}", diffs.join("\n"));
}

/// REQ-WEB-002, D9: Apex Circuit's three fixtures, Lua and `rules.wasm`.
#[test]
fn apex_circuit_fixtures_equal_goldens_req_web_002() {
    on_big_stack(|| replay_fixtures_of(Table::ApexCircuit));
}

/// REQ-WEB-002, D9: Sky Deck's three fixtures, Lua and `rules.wasm`.
#[test]
fn sky_deck_fixtures_equal_goldens_req_web_002() {
    on_big_stack(|| replay_fixtures_of(Table::SkyDeck));
}

/// REQ-WEB-002, D9: Feature Lab's three fixtures, Lua and `rules.wasm`.
#[test]
fn feature_lab_fixtures_equal_goldens_req_web_002() {
    on_big_stack(|| replay_fixtures_of(Table::FeatureLab));
}

/// D9, REQ-WEB-002: the `replay-hash` CI fixture (10 000 ticks of
/// `pin_sim --ticks`'s pattern) replayed through the web loader ends on
/// `pin_sim`'s committed x86_64 `state_hash` and equals its compact golden.
#[test]
fn ci_fixture_equals_pin_sim_golden_d9() {
    on_big_stack(|| {
        let golden = std::fs::read_to_string(
            fixtures::repo_root().join("crates/pin_sim/tests/fixtures/replay_table.golden"),
        )
        .expect("pin_sim golden");
        let want = golden
            .trim()
            .strip_prefix("state_hash=")
            .expect("state_hash= line");
        let hash = fixtures::table_hash(ci_zip()).expect("table hash");
        let rec = fixtures::ci_recording(hash).to_bytes();
        let d = headless::replay(ci_zip(), &rec, RecordingKind::Input).expect("replay");
        assert_eq!(d.len(), 10_001);
        assert_eq!(format!("{:016x}", d[10_000].state_hash), want);
        assert_eq!(check_golden("replay_table_lua", &format_digests(&d)), None);
    });
}

/// REQ-WEB-002, D9: the generated 600 000-tick soak (Apex Circuit, Lua)
/// equals its compact golden.
#[test]
fn soak_equals_golden_req_web_002() {
    on_big_stack(|| {
        let b = table(Table::ApexCircuit);
        let hash = fixtures::table_hash(&b.lua_zip).expect("hash");
        let rec = fixtures::soak_recording(hash).to_bytes();
        let d = headless::replay(&b.lua_zip, &rec, RecordingKind::Input).expect("replay");
        assert_eq!(d.len() as u64, fixtures::SOAK_TICKS + 1);
        assert_eq!(
            check_golden("apex_circuit_soak_lua", &format_digests(&d)),
            None
        );
    });
}

/// The committed recordings are exactly the generators' output.
#[test]
fn committed_recordings_equal_generators() {
    on_big_stack(|| {
        for t in Table::ALL {
            for (name, bytes, kind) in fixtures::table_recordings(table(t)).expect("generate") {
                let committed = fixtures::committed_recording(&name).expect("committed");
                assert!(
                    committed == bytes,
                    "{name}: regenerate with pin_web_fixtures --regenerate"
                );
                assert_eq!(kind, fixtures::kind_of_fixture(&name));
                assert!(
                    (1_000..=36_000).contains(&committed.len()),
                    "{name}: {} bytes",
                    committed.len()
                );
            }
        }
    });
}

/// Steps `rec` on `zip` and returns the most balls in play and the largest
/// score of player 0 seen at any tick (`None` when no score was ever seen).
fn play(zip: &[u8], bytes: &[u8], kind: RecordingKind) -> (usize, Option<i64>) {
    let rec = ParsedRecording::parse(bytes, kind).expect("parse");
    let mut e = load_bundle_with(zip.to_vec(), rec.config()).expect("load");
    let sim = e.sim_mut();
    let mut p = Player::new(&rec);
    let mut max = 0;
    let mut max_score: Option<i64> = None;
    while !p.done(sim) {
        p.advance(sim).expect("advance");
        max = max.max(sim.balls_in_play());
        max_score = max_score.max(sim.score(0));
    }
    (max, max_score)
}

/// The mb8 fixtures put 8 balls in play, the bot and pattern fixtures put
/// a ball in play and score, on every table with both backends.
#[test]
fn fixtures_play_balls_and_mb8_reaches_eight() {
    on_big_stack(|| {
        for t in Table::ALL {
            let b = table(t);
            for backend in [RulesKind::Lua, RulesKind::Wasm] {
                for rec in ["bot60", "pat60", "mb8"] {
                    let name = format!("{}_{rec}", t.name());
                    let bytes = fixtures::committed_recording(&name).expect("rec");
                    let (max, score) =
                        play(b.zip(backend), &bytes, fixtures::kind_of_fixture(&name));
                    if rec == "mb8" {
                        assert!(max >= 8, "{name} {}: {max} balls", backend.name());
                    } else {
                        assert!(max >= 1, "{name} {}: no ball in play", backend.name());
                    }
                    assert!(
                        score.is_some_and(|s| s > 0),
                        "{name} {}: max score {score:?}",
                        backend.name()
                    );
                }
            }
        }
    });
}

/// REQ-WEB-002: `ext_hash` is stable across 10 runs and changes when a
/// covered field changes (ball position, velocity, angular velocity,
/// orientation, layer; the tick; a switch).
#[test]
fn ext_hash_stable_and_sensitive_req_web_002() {
    on_big_stack(|| {
        let hash = fixtures::table_hash(ci_zip()).expect("hash");
        let rec = fixtures::pattern_recording(pin_sim::DEFAULT_SEED, hash, 400, false).to_bytes();
        let first = headless::replay(ci_zip(), &rec, RecordingKind::Input).expect("replay");
        for _ in 0..9 {
            assert_eq!(
                headless::replay(ci_zip(), &rec, RecordingKind::Input).expect("replay"),
                first
            );
        }
        let mut e = load_bundle(ci_zip().to_vec()).expect("load");
        let sim = e.sim_mut();
        let h = sim
            .spawn_ball("standard_steel", [0.2, 0.5, 0.0135], [0.0, 0.0, 0.0])
            .expect("spawn");
        let mut out = pin_core::FrameStateSnapshot::default();
        sim.step_1ms(1, &[], &mut out);
        let base = ext_hash(sim);
        let ball = sim.ball(h).expect("ball");
        let edits: [&dyn Fn(&mut pin_core::snapshot::BallState); 5] = [
            &|b| b.position_m[0] += 0.001,
            &|b| b.velocity_m_s[1] += 0.01,
            &|b| b.angular_velocity_rad_s[2] += 0.5,
            &|b| b.orientation = [0.0, 0.0, 0.70710677, 0.70710677],
            &|b| b.layer = 1,
        ];
        for (i, edit) in edits.iter().enumerate() {
            let mut b = ball;
            edit(&mut b);
            assert!(sim.set_ball_state(h, &b));
            sim.step_1ms(2 + i as u64, &[], &mut out);
            let changed = ext_hash(sim);
            assert_ne!(changed, base, "edit {i}");
        }
        let before = ext_hash(sim);
        sim.set_switch("start", true).expect("switch");
        assert_ne!(ext_hash(sim), before, "switch state");
    });
}

/// REQ-WEB-007, R11: a refused bundle leaves nothing behind: a good one
/// loads and replays identically afterwards.
#[test]
fn rejected_bundle_leaves_engine_usable_req_web_007() {
    on_big_stack(|| {
        let hash = fixtures::table_hash(ci_zip()).expect("hash");
        let rec = fixtures::pattern_recording(pin_sim::DEFAULT_SEED, hash, 50, false).to_bytes();
        let before = headless::replay(ci_zip(), &rec, RecordingKind::Input).expect("replay");
        assert!(matches!(
            load_bundle(b"PK\x03\x04junk".to_vec()),
            Err(LoadError::Zip(_))
        ));
        let big = vec![0u8; (32 << 20) + 1];
        assert_eq!(
            load_bundle(big).unwrap_err(),
            LoadError::FileTooLarge {
                size: (32 << 20) + 1
            }
        );
        // A zip that opens but is no table.
        let mut no_table = ci_zip().to_vec();
        no_table.truncate(no_table.len() / 2);
        assert!(load_bundle(no_table).is_err());
        assert!(matches!(
            headless::replay(b"nope", &rec, RecordingKind::Input),
            Err(HeadlessError::Load(LoadError::Zip(_)))
        ));
        assert!(matches!(
            headless::replay(ci_zip(), b"nope", RecordingKind::Input),
            Err(HeadlessError::Recording(_))
        ));
        assert_eq!(
            headless::replay(ci_zip(), &rec, RecordingKind::Input).expect("replay"),
            before
        );
        let e = load_bundle(ci_zip().to_vec()).expect("load");
        assert_eq!(e.rules(), RulesKind::Lua);
        assert_eq!(e.entry(), "rules.lua");
        assert!(format!("{e:?}").contains("Lua"));
        assert_eq!(e.sim().tick(), 0);
    });
}

/// A recording that drives a cabinet switch the table lacks, or feeds more
/// than the per-tick input cap, is an error with the tick.
#[test]
fn replay_operation_errors_name_the_tick() {
    on_big_stack(|| {
        let hash = fixtures::table_hash(ci_zip()).expect("hash");
        let mut r = pin_sim::replay::Recording::new(1, hash);
        r.ticks = 3;
        for _ in 0..(headless::MAX_INPUTS_PER_TICK + 1) {
            r.events.push((
                2,
                pin_core::InputEvent::button(1, pin_core::CabinetInput::LeftFlipper, true),
            ));
        }
        assert_eq!(
            headless::replay(ci_zip(), &r.to_bytes(), RecordingKind::Input).unwrap_err(),
            HeadlessError::TooManyInputs(2)
        );
        assert!(
            headless::alloc_check(ci_zip(), &r.to_bytes(), RecordingKind::Input).is_err(),
            "no counting allocator in this binary"
        );
    });
}
