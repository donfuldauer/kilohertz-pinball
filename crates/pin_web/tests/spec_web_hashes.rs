//! #177 KP-083 Independent Tester: REQ-WEB-002 (SPEC §4 Phase 9), D9, D43,
//! R3. `pin_web::headless::replay` yields, for every tick of a recording,
//! exactly the `state_hash`, `ext_hash` and command-queue hash that this
//! file's own oracle computes from the desktop `pin_sim` (built-in Lua and
//! wasmtime backends), for each included table with its `rules.lua` and its
//! `rules.wasm`, on bot games, input recordings, a multiball recording and
//! 60 000-tick runs; the CI replay fixture's 10 000-tick `state_hash` equals
//! its committed golden; replays are identical ten times over.
//!
//! The oracle (`spec_fixtures/support.rs`) follows the brief's definitions
//! of `ext_hash` and `queue_hash` (GI tint: the four values of
//! `HostCommandQueue::gi_tint`, DECISIONS "#177 KP-083 tests — queue_hash GI
//! tint").

#[path = "spec_fixtures/support.rs"]
mod support;

use pin_web::headless::{RecordingKind, TickDigest, replay};
use support::*;

/// REQ-WEB-002. A generator edit can change the bundle hash without
/// touching the table. Equal-length edits must invalidate the cached kit.
#[test]
fn req_web_002_bundle_stamp_tracks_generator_inputs() {
    let root = scratch("stamp");
    let write = |path: &str, data: &str| {
        let file = root.join(path);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(file, data).unwrap();
    };
    for dependency in GENERATOR_CRATES {
        write(&format!("crates/{dependency}/Cargo.toml"), "a");
        write(&format!("crates/{dependency}/src/lib.rs"), "a");
    }
    let inputs = [
        "Cargo.toml",
        "Cargo.lock",
        "physics_defaults.toml",
        "tables/demo/build.sh",
        "tables/demo/table.toml",
        "crates/pin_assetgen/src/art/cabinet/cards.rs",
        "crates/pin_tablegen/src/layout/mod.rs",
        "crates/pin_core/data/materials.toml",
        "crates/pin_physics/src/lib.rs",
        "crates/pin_assets/Cargo.toml",
    ];
    for path in inputs {
        write(path, "a");
    }
    let stamp = || bundle_stamp(&root, "demo");
    let original = stamp();
    for path in inputs {
        write(path, "b");
        assert_ne!(stamp(), original, "stale cache after editing {path}");
        write(path, "a");
        assert_eq!(stamp(), original);
    }
    write("tables/another/table.toml", "b");
    write("crates/pin_assetgen/tests/kit.rs", "b");
    assert_eq!(stamp(), original);
    std::fs::remove_dir_all(root).unwrap();
}

/// REQ-WEB-002. A partial restore must not block publication or displace
/// other kits already in use by readers.
#[test]
fn req_web_002_bundle_recovers_incomplete_stamp() {
    let base = scratch("partial_bundle");
    let out = base.join("demo-new");
    let other = base.join("demo-old");
    std::fs::create_dir(&out).unwrap();
    std::fs::write(out.join("stale"), "partial").unwrap();
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("table.toml"), "old").unwrap();

    assert_eq!(
        cached_bundle(&base, "demo", "new", |tmp| {
            assert!(out.join("stale").exists());
            std::fs::create_dir(tmp).unwrap();
            std::fs::write(tmp.join("table.toml"), "new").unwrap();
        }),
        out
    );
    assert!(!out.join("stale").try_exists().unwrap());
    assert_eq!(
        cached_bundle(&base, "demo", "new", |_| panic!("rebuilt a valid kit")),
        out
    );
    assert_eq!(
        std::fs::read_to_string(out.join("table.toml")).unwrap(),
        "new"
    );
    assert_eq!(
        std::fs::read_to_string(other.join("table.toml")).unwrap(),
        "old"
    );
    std::fs::remove_dir_all(base).unwrap();
}

/// REQ-WEB-002. Equal replay hashes alone cannot detect missing textures,
/// cabinet metadata or artwork generated without the playfield layout.
/// Compare the browser fixtures with the shipping build.sh output.
#[test]
fn req_web_002_browser_bundles_match_release_files() {
    big_stack(|| {
        for table in pin_web::fixtures::Table::ALL {
            let dir = scratch("fixture_art");
            pin_web::fixtures::build_table_dir(table, &dir).expect("fixture build");
            let shipped = bundle(table.name(), Rules::Lua);
            let expected = files_under(&shipped.dir);
            let actual = files_under(&dir);
            assert_eq!(expected.len(), actual.len(), "file count for {table:?}");
            for ((name, release), (path, fixture)) in expected.iter().zip(&actual) {
                assert_eq!(name, path, "file name for {table:?}");
                assert!(
                    std::fs::read(release).unwrap() == std::fs::read(fixture).unwrap(),
                    "different bytes for {table:?}/{name}"
                );
            }
            std::fs::remove_dir_all(dir).unwrap();
        }
    });
}

/// Replays `rec` with `pin_web` and with the oracle and asserts equality
/// entry by entry (length = last tick + 1, tick 0 after the load).
fn assert_matches_oracle(what: &str, zip: &[u8], rec: &[u8], kind: Kind) -> Vec<Digest> {
    let web = replay(zip, rec, kind.web()).unwrap_or_else(|e| panic!("{what}: replay: {e:?}"));
    let web = from_web(&web);
    let want = oracle_digests(zip, rec, kind);
    let ticks = ticks_of(rec);
    assert_eq!(want.len() as u64, ticks + 1, "{what}: oracle length");
    if let Some(d) = first_diff(&want, &web) {
        panic!("{what}: REQ-WEB-002 per-tick digest differs from the oracle: {d}");
    }
    for (i, d) in web.iter().enumerate() {
        assert_eq!(d.tick, i as u64, "{what}: entry {i} names tick {}", d.tick);
    }
    want
}

/// The digests must not be vacuous: the game produced commands and the
/// state moved.
fn assert_not_vacuous(what: &str, d: &[Digest]) {
    let empty = pin_web::headless::EMPTY_QUEUE_HASH;
    assert!(
        d.iter().any(|x| x.queue != empty),
        "{what}: no tick applied a command (vacuous run)"
    );
    assert!(
        d.iter().any(|x| x.queue == empty),
        "{what}: every tick applied a command (suspicious)"
    );
    let distinct: std::collections::BTreeSet<u64> = d.iter().map(|x| x.state).collect();
    assert!(
        distinct.len() > d.len() / 2,
        "{what}: state_hash barely changes"
    );
}

/// REQ-WEB-002, D9: bot games (4 000 ticks) and input recordings (5 000
/// ticks) on every included table, with `rules.lua` and with `rules.wasm`,
/// give the oracle's digests tick for tick.
#[test]
fn req_web_002_bot_and_input_recordings_equal_oracle_every_table_both_backends() {
    big_stack(|| {
        for table in TABLES {
            let bot = bot_recording(table, 4_000, SEED);
            let inp = input_recording(table, 5_000, SEED + 1);
            for rules in Rules::BOTH {
                let zip = &bundle(table, rules).zip;
                let what = format!("{table}/{}/bot4000", rules.name());
                let d = assert_matches_oracle(&what, zip, &bot, Kind::Game);
                assert_not_vacuous(&what, &d);
                let what = format!("{table}/{}/input5000", rules.name());
                let d = assert_matches_oracle(&what, zip, &inp, Kind::Input);
                assert_not_vacuous(&what, &d);
            }
        }
    });
}

/// REQ-WEB-002, D9: one 60 000-tick bot game per included table, with
/// `rules.lua` and with `rules.wasm`, equals the oracle tick for tick.
#[test]
fn req_web_002_sixty_thousand_tick_bot_game_per_table_equals_oracle() {
    big_stack(|| {
        for table in TABLES {
            let bot = bot_recording(table, 60_000, SEED + 2);
            for rules in Rules::BOTH {
                let what = format!("{table}/{}/bot60000", rules.name());
                let d = assert_matches_oracle(&what, &bundle(table, rules).zip, &bot, Kind::Game);
                assert_not_vacuous(&what, &d);
            }
        }
    });
}

/// REQ-WEB-002: the multiball recording (a bot game with a spawn prelude of
/// eight balls) equals the oracle with both backends, and really has
/// several balls in play.
#[test]
fn req_web_002_multiball_prelude_recording_equals_oracle() {
    big_stack(|| {
        for table in TABLES {
            let rec = mb8(table, 6_000, SEED + 3);
            for rules in Rules::BOTH {
                let what = format!("{table}/{}/mb8", rules.name());
                assert_matches_oracle(&what, &bundle(table, rules).zip, &rec, Kind::Game);
            }
            // Several balls at once in the oracle run (the prelude matters).
            let (spawns, body) = split_prelude(&rec);
            assert_eq!(spawns.len(), 8);
            let g = pin_sim::replay::GameRecording::from_bytes(body).expect("game");
            let mut sim = native_sim(&bundle(table, Rules::Lua).zip, g.seed);
            let (mut next, mut ns, mut most) = (0, 0, 0);
            for t in 1..=g.ticks {
                while ns < spawns.len() && spawns[ns].tick <= t {
                    let s = spawns[ns];
                    let name = pin_core::profiles::BUILTIN_PROFILE_NAMES[usize::from(s.profile)];
                    sim.spawn_ball_on_layer(name, s.layer, s.pos, s.vel)
                        .expect("spawn");
                    ns += 1;
                }
                while let Some(&(ot, op)) = g.ops.get(next) {
                    if ot > t {
                        break;
                    }
                    pin_sim::replay::apply_game_op(&mut sim, op).expect("op");
                    next += 1;
                }
                sim.advance(1);
                most = most.max(sim.balls_in_play());
            }
            assert!(most >= 3, "{table}: multiball reached only {most} balls");
        }
    });
}

/// REQ-WEB-002, D9, R3: the CI replay fixture (the in-repo `replay_table`
/// bundle, `pin_sim`'s built-in input pattern, default seed, 10 000 ticks)
/// replays through `pin_web` to the committed golden `state_hash` on its
/// last line, and equals the oracle on every tick.
#[test]
fn req_web_002_ci_replay_fixture_last_state_hash_equals_golden() {
    big_stack(|| {
        let (zip, _dir, golden) = ci_fixture();
        let sim = native_sim(&zip, pin_sim::DEFAULT_SEED);
        let (sim, rec) = pin_sim::cli::record_pattern(sim, 10_000, false);
        assert_eq!(
            sim.state_hash(),
            golden,
            "native pin_sim 10 000-tick state_hash vs replay_table.golden"
        );
        let bytes = rec.to_bytes();
        let web = replay(&zip, &bytes, RecordingKind::Input).expect("replay");
        assert_eq!(web.len(), 10_001);
        let last = web.last().expect("digests");
        assert_eq!(last.tick, 10_000);
        assert_eq!(
            last.state_hash, golden,
            "pin_web headless last line state_hash vs the committed golden"
        );
        assert_matches_oracle("replay_table/lua/ci10000", &zip, &bytes, Kind::Input);
    });
}

/// REQ-WEB-002, R3 (replay hash ×10): ten replays of the same bot game and
/// input recording give identical digest lists.
#[test]
fn req_web_002_r3_replay_identical_ten_times() {
    big_stack(|| {
        let table = "apex_circuit";
        let bot = bot_recording(table, 3_000, SEED + 4);
        let inp = input_recording(table, 3_000, SEED + 5);
        for rules in Rules::BOTH {
            let zip = &bundle(table, rules).zip;
            for (rec, kind) in [(&bot, RecordingKind::Game), (&inp, RecordingKind::Input)] {
                let first: Vec<TickDigest> = replay(zip, rec, kind).expect("replay");
                for i in 1..10 {
                    let again = replay(zip, rec, kind).expect("replay");
                    assert!(
                        again == first,
                        "{table}/{}/{kind:?}: replay {i} differs from replay 0",
                        rules.name()
                    );
                }
            }
        }
    });
}

/// Self-check of the comparison (brief "TESTS REQUIRED"): a single flipped
/// bit in the oracle's expected `ext_hash` input, or in one expected
/// digest, is reported at the right tick; the comparison is not vacuous.
#[test]
fn req_web_002_oracle_self_check_detects_one_flipped_byte() {
    big_stack(|| {
        let table = "sky_deck";
        let zip = &bundle(table, Rules::Lua).zip;
        let rec = input_recording(table, 600, SEED + 6);
        let web = from_web(&replay(zip, &rec, RecordingKind::Input).expect("replay"));
        let want = oracle_digests(zip, &rec, Kind::Input);
        assert_eq!(first_diff(&want, &web), None);
        for (k, field) in [(17usize, 0u8), (300, 1), (600, 2)] {
            let mut bad = want.clone();
            match field {
                0 => bad[k].state ^= 1 << 7,
                1 => bad[k].ext ^= 1 << 13,
                _ => bad[k].queue ^= 1,
            }
            let d = first_diff(&bad, &web).expect("a flipped bit must be reported");
            assert!(d.starts_with(&format!("tick {k}:")), "{d}");
        }
        // One flipped byte of the ext_hash input changes the hash: feed the
        // state hash with one bit flipped and the result differs.
        let sim = native_sim(zip, SEED);
        let good = oracle_ext_hash(&sim);
        let mut h = pin_sim::hash::Fnv64::new();
        h.write_u64(sim.state_hash() ^ 0x100);
        assert_ne!(h.finish(), good);
        // A truncated list is reported as a length difference.
        let d = first_diff(&want, &web[..web.len() - 1]).expect("length");
        assert!(d.starts_with("length"), "{d}");
    });
}

/// REQ-WEB-002 (opaque extra inputs): the committed recordings under
/// `tests/fixtures/recordings/` replay on this file's own bundles, with
/// both backends, exactly as the oracle does.
#[test]
fn req_web_002_committed_recordings_equal_oracle() {
    big_stack(|| {
        let dir = repo_root().join("crates/pin_web/tests/fixtures/recordings");
        let Ok(rd) = std::fs::read_dir(&dir) else {
            eprintln!("no committed recordings at {}", dir.display());
            return;
        };
        let mut files: Vec<_> = rd.map(|e| e.expect("entry").path()).collect();
        files.sort();
        let mut n = 0;
        for f in files {
            let name = f.file_name().expect("name").to_string_lossy().into_owned();
            let Some(table) = TABLES.iter().find(|t| name.starts_with(&format!("{t}_"))) else {
                continue;
            };
            let rec = std::fs::read(&f).expect("read recording");
            let kind = kind_of(&rec);
            for rules in Rules::BOTH {
                let what = format!("{name}/{}", rules.name());
                assert_matches_oracle(&what, &bundle(table, rules).zip, &rec, kind);
                n += 1;
            }
        }
        eprintln!("committed recordings: {n} replays equal the oracle");
    });
}

// ---------------------------------------------------------------- format

/// REQ-WEB-002: `format_digests` is exactly one
/// `"{tick} {state:016x} {ext:016x} {queue:016x}\n"` line per entry; an
/// empty list is the empty string.
#[test]
fn req_web_002_format_digests_exact_text() {
    use pin_web::headless::format_digests;
    assert_eq!(format_digests(&[]), "");
    let d = [
        TickDigest {
            tick: 0,
            state_hash: 0,
            ext_hash: u64::MAX,
            queue_hash: 0xcbf2_9ce4_8422_2325,
        },
        TickDigest {
            tick: 12_345_678_901,
            state_hash: 0x1,
            ext_hash: 0xABCD_EF01_2345_6789,
            queue_hash: 0x00F0_0000_0000_000F,
        },
    ];
    assert_eq!(
        format_digests(&d),
        "0 0000000000000000 ffffffffffffffff cbf29ce484222325\n\
         12345678901 0000000000000001 abcdef0123456789 00f000000000000f\n"
    );
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(64))]

    /// REQ-WEB-002: `format_digests` of any list is the concatenation of
    /// the brief's lines.
    #[test]
    fn req_web_002_format_digests_any_list(v in proptest::collection::vec(
        (proptest::prelude::any::<u64>(), proptest::prelude::any::<u64>(),
         proptest::prelude::any::<u64>(), proptest::prelude::any::<u64>()), 0..40)) {
        let d: Vec<TickDigest> = v.iter().map(|&(tick, state_hash, ext_hash, queue_hash)| {
            TickDigest { tick, state_hash, ext_hash, queue_hash }
        }).collect();
        let want: String = from_web(&d).iter().map(line).collect();
        proptest::prop_assert_eq!(pin_web::headless::format_digests(&d), want);
    }
}

// ---------------------------------------------------------------- CLI

/// Writes `bytes` to `dir/name`.
fn put(dir: &std::path::Path, name: &str, bytes: &[u8]) -> std::path::PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, bytes).expect("write");
    p
}

fn headless(args: &[&std::ffi::OsStr]) -> std::process::Output {
    std::process::Command::new(env!("CARGO_BIN_EXE_pin_web_headless"))
        .args(args)
        .output()
        .expect("run pin_web_headless")
}

/// REQ-WEB-002: `pin_web_headless <bundle.zip> <recording> <game|input>`
/// prints `format_digests(replay(...))` byte for byte (Lua and Wasm,
/// game and input); an unknown kind, a missing file and a corrupt recording
/// exit 1 with a message on stderr and nothing on stdout.
#[test]
fn req_web_002_headless_cli_stdout_and_errors() {
    big_stack(|| {
        let dir = scratch("cli");
        let table = "feature_lab";
        let bot = put(&dir, "bot.khzrec", &bot_recording(table, 1_500, SEED + 7));
        let inp = put(&dir, "inp.khzrec", &input_recording(table, 1_500, SEED + 8));
        for rules in Rules::BOTH {
            let zip = &bundle(table, rules).zip;
            let zp = put(&dir, &format!("{}.zip", rules.name()), zip);
            for (rec, kind) in [(&bot, Kind::Game), (&inp, Kind::Input)] {
                let o = headless(&[zp.as_os_str(), rec.as_os_str(), kind.word().as_ref()]);
                assert!(
                    o.status.success(),
                    "{:?}: {}",
                    o.status,
                    String::from_utf8_lossy(&o.stderr)
                );
                let bytes = std::fs::read(rec).expect("read");
                let want = pin_web::headless::format_digests(
                    &replay(zip, &bytes, kind.web()).expect("replay"),
                );
                assert!(
                    o.stdout == want.as_bytes(),
                    "{}/{}: CLI stdout differs from format_digests(replay)",
                    rules.name(),
                    kind.word()
                );
                // And equals the oracle's text.
                let oracle: String = oracle_digests(zip, &bytes, kind).iter().map(line).collect();
                assert!(o.stdout == oracle.as_bytes(), "CLI stdout vs oracle text");
            }
        }
        let zp = dir.join("lua.zip");
        let mut corrupt = std::fs::read(&bot).expect("read");
        let mid = corrupt.len() / 2;
        corrupt[mid] ^= 0x40;
        let corrupt = put(&dir, "corrupt.khzrec", &corrupt);
        let missing = dir.join("does_not_exist.khzrec");
        let cases: [(&str, Vec<&std::ffi::OsStr>); 5] = [
            (
                "unknown kind",
                vec![zp.as_os_str(), bot.as_os_str(), "replay".as_ref()],
            ),
            (
                "missing recording",
                vec![zp.as_os_str(), missing.as_os_str(), "game".as_ref()],
            ),
            (
                "missing bundle",
                vec![missing.as_os_str(), bot.as_os_str(), "game".as_ref()],
            ),
            (
                "corrupt recording",
                vec![zp.as_os_str(), corrupt.as_os_str(), "game".as_ref()],
            ),
            (
                "wrong kind",
                vec![zp.as_os_str(), bot.as_os_str(), "input".as_ref()],
            ),
        ];
        for (what, args) in cases {
            let o = headless(&args);
            assert_eq!(o.status.code(), Some(1), "{what}: exit code");
            assert!(!o.stderr.is_empty(), "{what}: empty stderr");
            assert!(o.stdout.is_empty(), "{what}: stdout not empty");
        }
        let _ = std::fs::remove_dir_all(&dir);
    });
}

// ---------------------------------------------------------------- properties

fn arb_queue() -> impl proptest::strategy::Strategy<Value = pin_core::HostCommandQueue> {
    use pin_core::*;
    use proptest::prelude::*;
    // Every float class but NaN (NaN: `req_web_002_d9_queue_hash_nan_is_canonical`).
    use proptest::num::f32 as pf;
    let f = pf::POSITIVE | pf::NEGATIVE | pf::NORMAL | pf::SUBNORMAL | pf::ZERO | pf::INFINITE;
    (
        (
            proptest::collection::vec((any::<u16>(), any::<u16>()), 0..4),
            proptest::collection::vec((any::<u16>(), any::<bool>()), 0..4),
            proptest::collection::vec((any::<u16>(), f), 0..4),
            proptest::collection::vec((any::<u16>(), any::<bool>()), 0..4),
            proptest::collection::vec((any::<u16>(), any::<bool>()), 0..4),
            proptest::collection::vec((any::<u16>(), any::<u16>()), 0..4),
        ),
        (
            proptest::collection::vec((any::<u16>(), f), 0..6),
            proptest::option::of(proptest::array::uniform4(f)),
            proptest::collection::vec((any::<u8>(), any::<i64>()), 0..4),
            proptest::collection::vec(any::<u16>(), 0..4),
            proptest::collection::vec((any::<u16>(), f), 0..4),
            proptest::collection::vec((any::<u16>(), any::<i64>()), 0..4),
        ),
    )
        .prop_map(|((cp, ch, mg, zp, dv, bs), (lm, gi, sc, ds, so, pw))| {
            let mut q = HostCommandQueue::default();
            q.coil_pulses
                .extend(cp.into_iter().map(|(a, b)| (CoilId(a), b)));
            q.coil_holds
                .extend(ch.into_iter().map(|(a, b)| (CoilId(a), b)));
            q.magnets
                .extend(mg.into_iter().map(|(a, b)| (MagnetId(a), b)));
            q.zippers
                .extend(zp.into_iter().map(|(a, b)| (FlipperId(a), b)));
            q.diverters
                .extend(dv.into_iter().map(|(a, b)| (DiverterId(a), b)));
            q.ball_spawns
                .extend(bs.into_iter().map(|(a, b)| (DispenserId(a), ProfileId(b))));
            q.lamps.extend(lm.into_iter().map(|(a, b)| (LampId(a), b)));
            q.gi_tint = gi;
            q.scores.extend(sc);
            q.display_scenes.extend(ds.into_iter().map(SceneId));
            q.sounds
                .extend(so.into_iter().map(|(a, b)| (SoundId(a), b)));
            q.persist_writes
                .extend(pw.into_iter().map(|(a, b)| (PersistKey(a), b)));
            q
        })
}

/// REQ-WEB-002: the queue hash of an empty queue is the FNV-1a 64 offset
/// basis (zero bytes hashed).
#[test]
fn req_web_002_empty_queue_hash_is_offset_basis() {
    let q = pin_core::HostCommandQueue::default();
    assert_eq!(pin_web::headless::EMPTY_QUEUE_HASH, 0xcbf2_9ce4_8422_2325);
    assert_eq!(pin_web::headless::queue_hash(&q), 0xcbf2_9ce4_8422_2325);
    let mut v = Vec::new();
    oracle_encode_queue(&q, &mut v);
    assert!(
        v.is_empty(),
        "the oracle hashes zero bytes for an empty queue"
    );
}

/// REQ-WEB-002, D9 ("NaNs hash canonically"; the brief: floats as exact
/// bits through `write_f32`, which canonicalises NaN): queues that differ
/// only in the payload or sign of a NaN (magnet power, lamp intensity, GI
/// tint, sound gain) have the same queue hash, the oracle's.
#[test]
fn req_web_002_d9_queue_hash_nan_is_canonical() {
    use pin_core::*;
    let nans = [
        f32::from_bits(0x7fc0_0000),
        f32::from_bits(0x7fa0_0001),
        f32::from_bits(0xffc0_0000),
        f32::from_bits(0xff80_0001),
    ];
    let make = |n: f32| {
        let mut q = HostCommandQueue::default();
        q.magnets.push((MagnetId(4), n));
        q.lamps.push((LampId(2), n));
        q.gi_tint = Some([n, 0.5, n, 1.0]);
        q.sounds.push((SoundId(12), n));
        q
    };
    let want = oracle_queue_hash(&make(nans[0]));
    let got: Vec<u64> = nans
        .iter()
        .map(|&n| pin_web::headless::queue_hash(&make(n)))
        .collect();
    assert!(
        got.iter().all(|&h| h == want),
        "NaN payloads must hash as one canonical pattern: oracle {want:016x}, \
         pin_web {got:016x?}"
    );
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(256))]

    /// REQ-WEB-002: for any command queue, `pin_web`'s queue hash equals the
    /// oracle's (the brief's `encode_queue` byte order, little-endian), and
    /// a queue with a single command never hashes like the empty queue.
    #[test]
    fn req_web_002_queue_hash_equals_oracle_for_any_queue(q in arb_queue()) {
        proptest::prop_assert_eq!(pin_web::headless::queue_hash(&q), oracle_queue_hash(&q));
        let mut a = Vec::new();
        oracle_encode_queue(&q, &mut a);
        proptest::prop_assert_eq!(a.is_empty(), q.is_empty());
        let mut q1 = pin_core::HostCommandQueue::default();
        q1.scores.push((0, 0));
        proptest::prop_assert_ne!(pin_web::headless::queue_hash(&q1), 0xcbf2_9ce4_8422_2325);
    }
}

/// Short base recordings for the mutation properties: a bot game, an input
/// recording and a multiball recording (apex_circuit).
fn base_recordings() -> &'static [(Vec<u8>, Kind)] {
    static B: std::sync::OnceLock<Vec<(Vec<u8>, Kind)>> = std::sync::OnceLock::new();
    B.get_or_init(|| {
        big_stack(|| {
            vec![
                (bot_recording("apex_circuit", 400, SEED + 9), Kind::Game),
                (input_recording("apex_circuit", 400, SEED + 10), Kind::Input),
                (mb8("apex_circuit", 4_200, SEED + 11), Kind::Game),
            ]
        })
    })
}

proptest::proptest! {
    #![proptest_config(proptest::prelude::ProptestConfig::with_cases(48))]

    /// REQ-WEB-002, R11: truncating a recording or flipping bytes of it
    /// never panics `replay`; it returns `Err`, or digests whose count is
    /// the (still well-formed) recording's last tick + 1.
    #[test]
    fn req_web_002_r11_mutated_recordings_never_panic(
        which in 0usize..3,
        cut in proptest::prelude::any::<proptest::sample::Index>(),
        flips in proptest::collection::vec(
            (proptest::prelude::any::<proptest::sample::Index>(), 1u8..=255), 0..4),
        truncate in proptest::prelude::any::<bool>(),
        as_other_kind in proptest::prelude::any::<bool>(),
    ) {
        let (base, kind) = &base_recordings()[which];
        let mut bytes = base.clone();
        if truncate {
            bytes.truncate(cut.index(bytes.len() + 1));
        }
        for (i, x) in &flips {
            if !bytes.is_empty() {
                let k = i.index(bytes.len());
                bytes[k] ^= x;
            }
        }
        let kind = if as_other_kind {
            if *kind == Kind::Game { Kind::Input } else { Kind::Game }
        } else {
            *kind
        };
        let expect = try_ticks(&bytes, kind);
        let zip = bundle("apex_circuit", Rules::Lua).zip.clone();
        let b2 = bytes.clone();
        let r = big_stack(move || {
            std::panic::catch_unwind(|| replay(&zip, &b2, kind.web()).map(|d| d.len()))
        });
        let r = r.map_err(|_| proptest::test_runner::TestCaseError::fail("replay panicked"))?;
        if let Ok(n) = r {
            let t = expect.ok_or_else(|| proptest::test_runner::TestCaseError::fail(
                "replay accepted bytes that are not a well-formed recording"))?;
            proptest::prop_assert_eq!(n as u64, t + 1);
        }
    }

    /// REQ-WEB-002, R3: replaying the same input twice gives identical
    /// digests (any length, both kinds, both backends).
    #[test]
    fn req_web_002_r3_same_input_same_digests(
        ticks in 1u64..300,
        seed in proptest::prelude::any::<u64>(),
        game in proptest::prelude::any::<bool>(),
        wasm in proptest::prelude::any::<bool>(),
    ) {
        let rules = if wasm { Rules::Wasm } else { Rules::Lua };
        let (ok, n) = big_stack(move || {
            let zip = &bundle("sky_deck", rules).zip;
            let (rec, kind) = if game {
                (bot_recording("sky_deck", ticks, seed), Kind::Game)
            } else {
                (input_recording("sky_deck", ticks, seed), Kind::Input)
            };
            let a = replay(zip, &rec, kind.web()).expect("replay");
            let b = replay(zip, &rec, kind.web()).expect("replay");
            (a == b, a.len())
        });
        proptest::prop_assert!(ok);
        proptest::prop_assert_eq!(n as u64, ticks + 1);
    }
}
