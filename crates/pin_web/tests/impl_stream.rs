//! #177 KP-083 implementer tests: the Lua per-step stream check (S1 §4;
//! REQ-WEB-002, REQ-WEB-005): a second replay reproduces the recorded
//! script stream on all three tables, and a perturbed stream is detected.

mod impl_support;

use impl_support::{on_big_stack, table};
use pin_web::fixtures::{self, Table};
use pin_web::headless::stream::{RECORD_HEADER_BYTES, check_stream, record_stream};
use pin_web::headless::{RecordingKind, stream_check};

fn passes(t: Table) {
    let b = table(t);
    let name = format!("{}_pat60", t.name());
    let rec = fixtures::committed_recording(&name).expect("recording");
    let r = stream_check(&b.lua_zip, &rec, RecordingKind::Input).expect("stream check");
    assert!(r.passed(), "{name}: {r}");
    assert_eq!(r.steps, 60_001, "{name}: on_init plus one step per tick");
    assert_eq!(
        r.to_string(),
        "steps=60001 mismatches=0 first_mismatch=none exhausted=0"
    );
}

/// REQ-WEB-005: Apex Circuit's Lua stream reproduces.
#[test]
fn apex_circuit_stream_reproduces_req_web_005() {
    on_big_stack(|| passes(Table::ApexCircuit));
}

/// REQ-WEB-005: Sky Deck's Lua stream reproduces.
#[test]
fn sky_deck_stream_reproduces_req_web_005() {
    on_big_stack(|| passes(Table::SkyDeck));
}

/// REQ-WEB-005: Feature Lab's Lua stream reproduces.
#[test]
fn feature_lab_stream_reproduces_req_web_005() {
    on_big_stack(|| passes(Table::FeatureLab));
}

/// A perturbed stream is detected: a changed digest byte is a mismatch at
/// that step's tick, a truncated stream leaves steps exhausted, extra
/// records are a mismatch.
#[test]
fn perturbed_stream_is_detected() {
    on_big_stack(|| {
        let b = table(Table::ApexCircuit);
        let hash = fixtures::table_hash(&b.lua_zip).expect("hash");
        let rec = fixtures::pattern_recording(pin_sim::DEFAULT_SEED, hash, 3_000, true).to_bytes();
        let (stream, steps) =
            record_stream(&b.lua_zip, &rec, RecordingKind::Input).expect("record");
        assert_eq!(steps, 3_001);
        let ok = check_stream(&b.lua_zip, &rec, RecordingKind::Input, &stream).expect("check");
        assert!(ok.passed(), "{ok}");
        // Walk to the record of tick 2500 and flip a byte of its digest.
        let mut pos = 0usize;
        let mut at = None;
        while pos + RECORD_HEADER_BYTES <= stream.len() {
            let tick = u64::from_le_bytes(stream[pos..pos + 8].try_into().unwrap());
            let qlen = u32::from_le_bytes(stream[pos + 20..pos + 24].try_into().unwrap()) as usize;
            if tick == 2_500 {
                at = Some(pos);
                break;
            }
            pos += RECORD_HEADER_BYTES + qlen;
        }
        let at = at.expect("record of tick 2500");
        let mut bad = stream.clone();
        bad[at + 12] ^= 0x01;
        let r = check_stream(&b.lua_zip, &rec, RecordingKind::Input, &bad).expect("check");
        assert_eq!((r.mismatches, r.first_mismatch), (1, Some(2_500)), "{r}");
        assert!(!r.passed());
        let r = check_stream(&b.lua_zip, &rec, RecordingKind::Input, &stream[..at]).expect("check");
        assert!(r.exhausted > 0 && !r.passed(), "{r}");
        let mut longer = stream.clone();
        longer.extend_from_slice(&stream[..RECORD_HEADER_BYTES]);
        let r = check_stream(&b.lua_zip, &rec, RecordingKind::Input, &longer).expect("check");
        assert_eq!(r.mismatches, 1, "{r}");
        // The Wasm backend's stream is also deterministic.
        let w = stream_check(&b.wasm_zip, &rec, RecordingKind::Input).expect("wasm stream");
        assert!(w.passed(), "{w}");
    });
}
