//! #179 KP-085 implementer tests of the startup self-test (S10 §8): the embedded CI fixture cannot
//! drift from what
//! `pin_web::fixtures` generates, it replays to the committed golden
//! hashes (stable over 10 runs), and `run` with a fake clock (R6) gives a
//! deterministic report.

use pin_web::fixtures;
use pin_web::selftest::{
    self, Check, EXPECTED_EXT_HASH, EXPECTED_STATE_HASH, FIXTURE_BUNDLE, FIXTURE_RECORDING,
    FIXTURE_TICKS, JitVerdict,
};
use std::path::PathBuf;

/// Runs `f` on a thread with a 64 MiB stack (Lua rules natively).
fn on_big_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
}

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/selftest/fixture")
}

/// The embedded bundle and recording in its original v1 envelope are byte for byte what
/// `pin_web::fixtures` builds (`replay_table_zip`, `ci_recording`).
/// `PIN_WEB_BLESS=1` rewrites them.
#[test]
fn embedded_fixture_matches_generator() {
    let zip = fixtures::replay_table_zip().expect("replay_table zip");
    let hash = fixtures::table_hash(&zip).expect("table hash");
    let generated = fixtures::ci_recording(hash).to_bytes();
    assert_eq!(&generated[..8], b"KHZREPL\0");
    assert_eq!(generated[8..12], 2u32.to_le_bytes());
    // KP-214: keep the embedded v1 recording frozen across the header upgrade.
    let mut rec = generated[..44].to_vec();
    rec[8..12].copy_from_slice(&1u32.to_le_bytes());
    rec.extend_from_slice(&generated[84..generated.len() - 8]);
    rec.extend_from_slice(&pin_sim::hash::fnv1a64(&rec).to_le_bytes());
    assert_eq!(fixtures::CI_TICKS, FIXTURE_TICKS);
    if std::env::var("PIN_WEB_BLESS").is_ok_and(|v| v == "1") {
        std::fs::write(fixture_dir().join("replay_table.zip"), &zip).unwrap();
        std::fs::write(fixture_dir().join("replay_table_ci.khzrec"), &rec).unwrap();
        return;
    }
    assert!(FIXTURE_BUNDLE == zip.as_slice(), "embedded bundle drifted");
    let old = pin_sim::replay::Recording::from_bytes(FIXTURE_RECORDING).unwrap();
    assert_eq!(old.session, pin_core::SessionSettings::default());
    assert!(
        old.to_bytes() == generated,
        "upgraded embedded recording drifted"
    );
    assert!(
        FIXTURE_RECORDING == rec.as_slice(),
        "embedded recording drifted"
    );
}

/// The embedded fixture replays to the committed golden
/// (`replay_table_lua.golden`, `last=10000`), ten times in a row.
#[test]
fn fixture_replays_to_golden_ten_times() {
    on_big_stack(|| {
        let golden = std::fs::read_to_string(
            fixtures::fixtures_dir().join("goldens/replay_table_lua.golden"),
        )
        .expect("golden");
        let want = format!("last=10000 {EXPECTED_STATE_HASH:016x} {EXPECTED_EXT_HASH:016x} ");
        assert!(
            golden.lines().any(|l| l.starts_with(&want)),
            "the constants are the golden's last line"
        );
        for run in 0..10 {
            assert_eq!(
                selftest::run_sim_fixture(),
                Ok((EXPECTED_STATE_HASH, EXPECTED_EXT_HASH)),
                "run {run}"
            );
        }
        assert!(selftest::sim_text().ends_with("ok=true"));
        assert!(selftest::ops_text().ends_with("ok=true"));
    });
}

/// R6: `run` with a fake clock (40 ms across the fixture)
/// passes with a deterministic `us_per_tick`; a slow fake clock is NoJit
/// and unsupported, with the other checks still run.
#[test]
fn run_with_fake_clock() {
    on_big_stack(|| {
        let mut t = 1000.0;
        let mut fast = move || {
            let now = t;
            t += 40.0;
            now
        };
        let r = selftest::run(&mut fast);
        assert_eq!(r.sim, Check::Pass);
        assert_eq!(r.glam_ops, Check::Pass);
        #[cfg(feature = "lua")]
        assert_eq!(r.lua_cstack, Check::Pass);
        assert_eq!(r.elapsed_ms, 40.0);
        assert_eq!(r.us_per_tick, 4.0);
        assert_eq!(r.jit, JitVerdict::Jit);
        assert!(r.passed() && r.supported() && r.player_bundles_allowed());
        assert!(
            r.summary()
                .starts_with("selftest PASS sim_fixture=ok glam_ops=ok ")
        );
        let mut t = 0.0;
        let mut slow = move || {
            let now = t;
            t += 3000.0;
            now
        };
        let r = selftest::run(&mut slow);
        assert_eq!((r.us_per_tick, r.jit), (300.0, JitVerdict::NoJit));
        assert_eq!(r.sim, Check::Pass, "the other checks still run");
        assert!(!r.supported() && !r.passed());
        assert!(r.summary().contains(selftest::NO_JIT_MESSAGE));
    });
}
