//! The production rules modules (#172 KP-078; SPEC §3.4, REQ-WEB-006):
//! they instrument, validate under the engine feature set, stay within a
//! size bound, rewrite deterministically, and mutations of them never panic
//! the rewriter (R11). Engine-free.

use super::super::{Config, instrument};
use proptest::prelude::*;
use wasmparser::{Parser, Payload, Validator};

const TABLES: [&str; 3] = ["apex_circuit", "sky_deck", "feature_lab"];

fn production(table: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../tables/{table}/rules.wasm",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn defined_functions(bin: &[u8]) -> usize {
    Parser::new(0)
        .parse_all(bin)
        .filter_map(|p| match p.expect("parse") {
            Payload::FunctionSection(r) => Some(r.count() as usize),
            _ => None,
        })
        .sum()
}

/// Issue deliverable (growth): the three production modules instrument and
/// validate within a size bound. Measured (DECISIONS "#172 KP-078 —
/// Instrumented size of the production modules"): original / #171 fuel only
/// / this unit: apex_circuit 20 603 / 26 602 / 27 131, sky_deck 11 811 /
/// 16 133 / 16 694, feature_lab 15 529 / 21 067 / 21 628 bytes. #132 KP-051
/// rebuilt apex_circuit (persist key `last_jackpot`): 20 844 / 26 894 /
/// 27 423 bytes, fuel only re-measured with the #171 rewriter. #118 KP-037
/// rebuilt it again (Apex Circuit v2, still 16 defined functions): 23 619 /
/// 30 514 / 31 043 bytes; fuel only derived as 26 894 + the instrumented
/// growth (+3 620; the depth additions depend on the function count only,
/// and #132's measurement found the two growths equal, +292 each), the #171
/// rewriter not being in the tree (docs/DECISIONS.md "#118 KP-037 — Apex
/// expectations re-baselined in pin_script and pin_web"). #118 fix round 2
/// rebuilt it again (the right-orbit gate; still 16 defined functions):
/// 24 009 / 31 002 / 31 531 bytes, fuel only derived the same way (31 531
/// less the unchanged 529-byte depth addition of 16 functions). #119 KP-038
/// brings Apex to 17 functions, 27 764 / 36 444 / 37 005 bytes (fuel only
/// measured with the #171 rewriter at 5877cef8). #121 and #123 bring Sky
/// Deck and Feature Lab to 25 091 and 29 340 fuel-only bytes, respectively,
/// remeasured with that same rewriter. #472 adds the action lamp:
/// the same 5877cef8 fuel-only pass measures 25 091 bytes before and
/// 25 614 after rebuilding the Sky Deck guest. With the Falcon target
/// and action lamp together it measures 26 087 bytes. The bound
/// is the fuel-only size plus 40 bytes per function and 128; one weight per
/// defined function; the same input gives the same bytes (R3).
#[test]
fn production_modules_instrument_req_web_006() {
    for table in TABLES {
        let bin = production(table);
        let out = instrument(&bin, &Config::engine(100_000)).expect(table);
        Validator::new_with_features(super::super::FEATURES)
            .validate_all(&out.bytes)
            .unwrap_or_else(|e| panic!("{table}: {e}"));
        println!(
            "instrumented size {table}: {} -> {} bytes",
            bin.len(),
            out.bytes.len()
        );
        let fuel_only = match table {
            "apex_circuit" => 36_444,
            "sky_deck" => 26_087,
            _ => 29_340,
        };
        // The additions: a depth prologue and epilogue per function (about
        // 30 bytes), the depth global, the new exports and the re-encoded
        // memory and table sections.
        let bound = fuel_only + 40 * out.frame_weights.len() + 128;
        assert!(out.bytes.len() <= bound, "{table}: {}", out.bytes.len());
        assert_eq!(out.frame_weights.len(), defined_functions(&bin), "{table}");
        assert!(out.frame_weights.iter().all(|w| *w >= 64 && w % 16 == 0));
        assert_eq!(out.names.start, None, "{table}: no start section");
        let again = instrument(&bin, &Config::engine(100_000)).expect(table);
        assert_eq!(out.bytes, again.bytes, "{table}: deterministic");
        assert_eq!(out.frame_weights, again.frame_weights);
    }
}

proptest! {
    #![proptest_config(ProptestConfig { cases: 96, failure_persistence: None, ..ProptestConfig::default() })]

    /// R11: mutated and truncated production modules return Ok or Err and
    /// never panic; accepted ones rewrite to a valid module of bounded
    /// size (the work bound: output at most 8 x input + 64 KiB).
    #[test]
    fn mutated_production_modules_never_panic(
        which in 0usize..3,
        edits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..6),
        cut in any::<prop::sample::Index>(),
        truncate in any::<bool>(),
    ) {
        let mut bin = production(TABLES[which]);
        for (at, b) in edits {
            let i = at.index(bin.len());
            bin[i] = b;
        }
        if truncate {
            bin.truncate(cut.index(bin.len() + 1));
        }
        if let Ok(out) = instrument(&bin, &Config::engine(100_000)) {
            Validator::new_with_features(super::super::FEATURES)
                .validate_all(&out.bytes)
                .expect("output validates");
            prop_assert!(out.bytes.len() <= bin.len() * 8 + 65_536);
        }
    }
}
