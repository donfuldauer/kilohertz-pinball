//! KP-007 (#87) independent spec tests, REQ-FEEL-001 (SPEC §7.4a): the
//! flipper coil rise and fall time constants are Appendix C tunables with
//! bounds (CR-014), additive (old files and `[physics]` sections without
//! them still parse and resolve to the documented defaults), overridable per
//! table, converted to `FlipperTuning` seconds and reaching the solver.
//! Plus the R11 bounded random-bytes run of the `physics_defaults.toml`
//! parser this unit touches.
//!
//! Black-box: written from the #87 brief and the public rustdoc only.

#[path = "spec_2_3_common.rs"]
mod common;
#[path = "spec_kp007_support/mod.rs"]
mod support;

use pin_core::PhysicsDefaults;
use pin_core::schema::physics::DEFAULT_PHYSICS_TOML;
use pin_core::schema::physics::{PhysicsOverrides, PhysicsParams};
use pin_core::schema::table::TableManifest;
use pin_physics::flipper::{FlipperError, FlipperSet, FlipperTuning};
use proptest::strategy::{Strategy, ValueTree};
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};
use support::{left_cfg, left_stroke_ms, shipped, unloaded_stroke, with_coil};

/// CR-014 documented values (brief, Appendix C addition).
const RISE_DEFAULT: f32 = 16.0;
const RISE_MIN: f32 = 4.0;
const RISE_MAX: f32 = 40.0;
const FALL_DEFAULT: f32 = 2.0;
const FALL_MIN: f32 = 0.5;
const FALL_MAX: f32 = 8.0;

/// The public table-manifest fixture (a copy of crates/pin_core/fixtures/
/// table.toml; its `[physics]` section has no active key).
const TABLE_FIXTURE: &str = include_str!("spec_kp007_support/table.toml");

fn runner(seed: u8, cases: u32) -> TestRunner {
    let rng = TestRng::from_seed(RngAlgorithm::ChaCha, &[seed; 32]);
    TestRunner::new_with_rng(
        Config {
            cases,
            failure_persistence: None,
            ..Config::default()
        },
        rng,
    )
}

/// `DEFAULT_PHYSICS_TOML` with every line that starts with one of `keys`
/// (after leading whitespace) removed; returns the text and the count.
fn without_lines(keys: &[&str]) -> (String, usize) {
    let mut removed = 0;
    let mut out = String::new();
    for line in DEFAULT_PHYSICS_TOML.lines() {
        let t = line.trim_start();
        if keys
            .iter()
            .any(|k| t.starts_with(k) && t[k.len()..].trim_start().starts_with('='))
        {
            removed += 1;
            continue;
        }
        out.push_str(line);
        out.push('\n');
    }
    (out, removed)
}

/// `DEFAULT_PHYSICS_TOML` with the key at the start of a line renamed.
fn renamed(key: &str, to: &str) -> String {
    let mut hits = 0;
    let mut out = String::new();
    for line in DEFAULT_PHYSICS_TOML.lines() {
        let t = line.trim_start();
        if t.starts_with(key) && t[key.len()..].trim_start().starts_with('=') {
            hits += 1;
            out.push_str(&line.replacen(key, to, 1));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    assert_eq!(hits, 1, "{key} appears once at a line start");
    out
}

fn assert_coil(p: &PhysicsParams, rise: f32, fall: f32, what: &str) {
    assert_eq!(p.flipper_coil_rise_ms, rise, "{what}: flipper_coil_rise_ms");
    assert_eq!(p.flipper_coil_fall_ms, fall, "{what}: flipper_coil_fall_ms");
}

// --- 1a: the tunables and their bounds ----------------------------------

/// REQ-FEEL-001 (CR-014): `builtin()` exposes `flipper_coil_rise_ms`
/// 16 ms (4–40) and `flipper_coil_fall_ms` 2 ms (0.5–8), min ≤ default ≤ max.
#[test]
fn req_feel_001_builtin_has_coil_tunables_with_bounds() {
    let t = PhysicsDefaults::builtin().tunables;
    let r = t.flipper_coil_rise_ms;
    let f = t.flipper_coil_fall_ms;
    assert_eq!(
        (r.default, r.min, r.max),
        (RISE_DEFAULT, RISE_MIN, RISE_MAX)
    );
    assert_eq!(
        (f.default, f.min, f.max),
        (FALL_DEFAULT, FALL_MIN, FALL_MAX)
    );
    for (name, x) in [("rise", r), ("fall", f)] {
        assert!(
            x.min <= x.default && x.default <= x.max,
            "{name}: {} <= {} <= {}",
            x.min,
            x.default,
            x.max
        );
    }
}

// --- 1b: parsing with and without the keys -------------------------------

/// REQ-FEEL-001 (R2 additive rule): the shipped text parses; the same text
/// without the two coil lines still parses and resolves to 16 / 2 ms.
#[test]
fn req_feel_001_old_file_without_coil_keys_parses_to_defaults() {
    let shipped_file = PhysicsDefaults::from_toml_str(DEFAULT_PHYSICS_TOML)
        .unwrap_or_else(|e| panic!("shipped physics_defaults.toml: {e:?}"));
    assert_eq!(shipped_file, PhysicsDefaults::builtin());
    let (old, removed) = without_lines(&["flipper_coil_rise_ms", "flipper_coil_fall_ms"]);
    assert_eq!(removed, 2, "removed exactly the two coil lines");
    assert!(!old.contains("\nflipper_coil_rise_ms"));
    let d = PhysicsDefaults::from_toml_str(&old)
        .unwrap_or_else(|e| panic!("file without coil keys: {e:?}"));
    assert_coil(&d.resolve(None), RISE_DEFAULT, FALL_DEFAULT, "old file");
    let t = d.tunables;
    assert_eq!(
        (
            t.flipper_coil_rise_ms.min,
            t.flipper_coil_rise_ms.max,
            t.flipper_coil_fall_ms.min,
            t.flipper_coil_fall_ms.max
        ),
        (RISE_MIN, RISE_MAX, FALL_MIN, FALL_MAX),
        "documented bounds of a file without the keys"
    );
    // Every other tunable is unaffected by dropping the coil lines.
    let mut a = d.resolve(None);
    let b = shipped();
    a.flipper_coil_rise_ms = b.flipper_coil_rise_ms;
    a.flipper_coil_fall_ms = b.flipper_coil_fall_ms;
    assert_eq!(a, b);
}

/// REQ-FEEL-001: a misspelled coil key or an unknown `[tunables]` key is an
/// error (`deny_unknown_fields`).
#[test]
fn req_feel_001_misspelled_or_unknown_tunable_is_an_error() {
    for (key, bad) in [
        ("flipper_coil_rise_ms", "flipper_coil_rize_ms"),
        ("flipper_coil_fall_ms", "flipper_coil_fal_ms"),
    ] {
        let text = renamed(key, bad);
        assert!(
            PhysicsDefaults::from_toml_str(&text).is_err(),
            "misspelled {bad} accepted"
        );
    }
    let hits = DEFAULT_PHYSICS_TOML
        .lines()
        .filter(|l| l.trim() == "[tunables]")
        .count();
    assert_eq!(hits, 1, "one [tunables] header");
    let text = DEFAULT_PHYSICS_TOML.replacen(
        "[tunables]",
        "[tunables]\nflipper_coil_hold_ms = { default = 1.0, min = 0.5, max = 2.0 }",
        1,
    );
    assert!(
        PhysicsDefaults::from_toml_str(&text).is_err(),
        "unknown [tunables] key accepted"
    );
}

// --- 1c: resolution and per-table overrides ------------------------------

/// REQ-FEEL-001: `resolve(None)` gives 16 / 2 ms; overriding one coil key
/// changes only that field.
#[test]
fn req_feel_001_resolve_overrides_change_only_the_coil_field() {
    let base = shipped();
    assert_coil(&base, RISE_DEFAULT, FALL_DEFAULT, "resolve(None)");

    let rise = with_coil(Some(8.0), None);
    let mut want = base;
    want.flipper_coil_rise_ms = 8.0;
    assert_eq!(rise, want, "rise override");

    let fall = with_coil(None, Some(4.0));
    let mut want = base;
    want.flipper_coil_fall_ms = 4.0;
    assert_eq!(fall, want, "fall override");

    let none = PhysicsDefaults::builtin().resolve(Some(&PhysicsOverrides::default()));
    assert_eq!(none, base, "empty overrides");
}

fn manifest_with_physics(lines: &str) -> TableManifest {
    let headers = TABLE_FIXTURE
        .lines()
        .filter(|l| l.trim_start().starts_with("[physics]"))
        .count();
    assert_eq!(headers, 1, "fixture has one [physics] header");
    let text = TABLE_FIXTURE.replacen("[physics]", &format!("[physics]\n{lines}\n#"), 1);
    TableManifest::from_toml_str(&text).unwrap_or_else(|e| panic!("table.toml: {e:?}"))
}

/// REQ-FEEL-001: a table `[physics]` section overriding the coil keys is
/// carried into `table.physics` and resolves to them; a section without
/// them (an old table) resolves to the defaults.
#[test]
fn req_feel_001_table_physics_section_carries_coil_overrides() {
    let m = manifest_with_physics("flipper_coil_rise_ms = 8.0\nflipper_coil_fall_ms = 4.0");
    let o = m.physics.expect("[physics] parsed");
    assert_eq!(o.flipper_coil_rise_ms, Some(8.0));
    assert_eq!(o.flipper_coil_fall_ms, Some(4.0));
    let mut want = shipped();
    want.flipper_coil_rise_ms = 8.0;
    want.flipper_coil_fall_ms = 4.0;
    assert_eq!(PhysicsDefaults::builtin().resolve(Some(&o)), want);

    // Old table: other keys only.
    let m = manifest_with_physics("flipper_rubber_damping = 0.35");
    let o = m.physics.expect("[physics] parsed");
    assert_eq!(o.flipper_coil_rise_ms, None);
    assert_eq!(o.flipper_coil_fall_ms, None);
    assert_coil(
        &PhysicsDefaults::builtin().resolve(Some(&o)),
        RISE_DEFAULT,
        FALL_DEFAULT,
        "old [physics]",
    );

    // The unchanged fixture parses too (empty section).
    let m = TableManifest::from_toml_str(TABLE_FIXTURE).expect("fixture parses");
    let p = PhysicsDefaults::builtin().resolve(m.physics.as_ref());
    assert_coil(&p, RISE_DEFAULT, FALL_DEFAULT, "fixture");

    // A misspelled coil key in [physics] is rejected like any unknown key.
    let text = TABLE_FIXTURE.replacen("[physics]", "[physics]\nflipper_coil_rize_ms = 8.0\n#", 1);
    assert!(
        TableManifest::from_toml_str(&text).is_err(),
        "misspelled [physics] key accepted"
    );
}

// --- 1d: conversion to FlipperTuning --------------------------------------

fn close(got: f32, want: f32) -> bool {
    let tol = 1.0e-9 * f64::from(want).abs();
    (f64::from(got) - f64::from(want)).abs() <= tol
}

/// The in-bound coil values of the conversion check (brief 1d): rise 4, 8,
/// 16, 40 ms; fall 0.5, 2, 8 ms.
const CONVERSIONS: [(f32, f32); 5] = [
    (4.0, 0.5),
    (8.0, 2.0),
    (16.0, 8.0),
    (40.0, 0.5),
    (16.0, 2.0),
];

/// REQ-FEEL-001 (CR-014): `from_params` converts milliseconds to seconds,
/// `coil_rise_s == rise_ms / 1000` and `coil_fall_s == fall_ms / 1000`
/// within 1e-9 relative (the reference is the f32 quotient `ms / 1000.0`;
/// DECISIONS "#87 KP-007 tester — ms → s conversion reference").
#[test]
fn req_feel_001_from_params_converts_ms_to_seconds() {
    let mut bad = Vec::new();
    for (rise, fall) in CONVERSIONS {
        let t = FlipperTuning::from_params(&with_coil(Some(rise), Some(fall)));
        for (what, got, want) in [
            ("rise", t.coil_rise_s, rise / 1000.0),
            ("fall", t.coil_fall_s, fall / 1000.0),
        ] {
            println!("{what}: {got:e} s (ms / 1000 = {want:e})");
            if !close(got, want) {
                bad.push(format!("{what}: got {got:e}, want {want:e}"));
            }
        }
    }
    assert!(bad.is_empty(), "from_params ms → s: {bad:?}");
}

/// REQ-FEEL-001: `from_params` keeps the other model constants of
/// `FlipperTuning::default()`; `default()` carries the shipped file's coil
/// constants (so `FlipperSet::new` rigs follow the file); and
/// `with_tuning(.., from_params(..)).tuning()` returns that tuning.
#[test]
fn req_feel_001_from_params_keeps_model_constants_and_round_trips() {
    let def = FlipperTuning::default();
    for (rise, fall) in CONVERSIONS {
        let t = FlipperTuning::from_params(&with_coil(Some(rise), Some(fall)));
        assert_eq!(t.rubber_loss_speed_m_s, def.rubber_loss_speed_m_s);
        assert_eq!(t.bat_height_m, def.bat_height_m);
        assert_eq!(t.ticks_per_ms, def.ticks_per_ms);
        let set = FlipperSet::with_tuning(&[left_cfg([0.0, 0.0, 0.0])], t)
            .unwrap_or_else(|e| panic!("with_tuning: {e:?}"));
        assert_eq!(*set.tuning(), t, "tuning() round-trips");
    }
    let from_file = FlipperTuning::from_params(&shipped());
    assert_eq!(def.coil_rise_s, from_file.coil_rise_s);
    assert_eq!(def.coil_fall_s, from_file.coil_fall_s);
    assert_eq!(def, from_file, "default() is from_params(builtin)");
    let set = FlipperSet::new(&[left_cfg([0.0, 0.0, 0.0])]).expect("new");
    assert_eq!(*set.tuning(), from_file, "FlipperSet::new follows the file");
}

// --- 1e: behaviour in the solver ------------------------------------------

/// REQ-FEEL-001: in the unloaded-stroke rig a slower coil rise never
/// shortens the stroke and a faster one never lengthens it (4 ms ≤ shipped
/// ≤ 40 ms, 40 ms strictly slower than 4 ms); every in-bound value gives a
/// finite, positive stroke.
#[test]
fn req_feel_001_coil_rise_orders_the_stroke_time() {
    let fast = left_stroke_ms(&with_coil(Some(RISE_MIN), None)).expect("4 ms stroke");
    let ship = left_stroke_ms(&shipped()).expect("shipped stroke");
    let slow = left_stroke_ms(&with_coil(Some(RISE_MAX), None)).expect("40 ms stroke");
    println!("stroke ms: rise 4 → {fast}, shipped → {ship}, rise 40 → {slow}");
    assert!(fast <= ship, "4 ms rise {fast} > shipped {ship}");
    assert!(ship <= slow, "shipped {ship} > 40 ms rise {slow}");
    assert!(slow > fast, "40 ms rise {slow} not slower than 4 ms {fast}");
    for rise in [4.0f32, 6.0, 10.0, 16.0, 24.0, 32.0, 40.0] {
        for fall in [0.5f32, 2.0, 8.0] {
            let s = left_stroke_ms(&with_coil(Some(rise), Some(fall)));
            assert!(
                matches!(s, Some(t) if t > 0),
                "rise {rise} fall {fall}: stroke {s:?}"
            );
        }
    }
}

/// Tunings with one coil constant set to `bad`.
fn bad_tunings(bad: f32) -> [(&'static str, FlipperTuning); 2] {
    let def = FlipperTuning::default();
    [
        (
            "rise",
            FlipperTuning {
                coil_rise_s: bad,
                ..def
            },
        ),
        (
            "fall",
            FlipperTuning {
                coil_fall_s: bad,
                ..def
            },
        ),
    ]
}

const BAD_VALUES: [f32; 3] = [-1.0e-3, -f32::MIN_POSITIVE, f32::NAN];

/// REQ-FEEL-001: `coil_rise_s = coil_fall_s = 0` ("0 = instant") builds and
/// strokes no slower than the shipped coil; negative or NaN coil constants
/// are rejected, naming the `tuning.*` field.
#[test]
fn req_feel_001_instant_coil_accepted_negative_or_nan_rejected() {
    let cfg = [left_cfg([0.0, 0.0, 0.0])];
    let instant = FlipperTuning {
        coil_rise_s: 0.0,
        coil_fall_s: 0.0,
        ..FlipperTuning::default()
    };
    let s = unloaded_stroke(&cfg, instant);
    let ship = left_stroke_ms(&shipped()).expect("shipped stroke");
    let t = s.ticks.expect("instant coil reaches EOS");
    assert!(t > 0 && t <= ship, "instant stroke {t} vs shipped {ship}");
    for bad in BAD_VALUES {
        for (which, tun) in bad_tunings(bad) {
            match FlipperSet::with_tuning(&cfg, tun) {
                Err(
                    FlipperError::OutOfRange { field, .. } | FlipperError::NonFinite { field, .. },
                ) => assert!(field.starts_with("tuning."), "{which} {bad}: field {field}"),
                other => panic!("{which} = {bad}: expected a rejection, got {other:?}"),
            }
        }
    }
}

/// REQ-FEEL-001: a bad coil constant is rejected by kind (brief B2
/// deliverable 1e, "negative or NaN values are rejected"; `FlipperError`
/// docs): NaN is `FlipperError::NonFinite`, a negative value is
/// `FlipperError::OutOfRange`, and the field names the offending constant
/// (`tuning.coil_rise_s` or `tuning.coil_fall_s`).
#[test]
fn req_feel_001_bad_coil_constant_is_rejected_by_kind() {
    let cfg = [left_cfg([0.0, 0.0, 0.0])];
    let mut wrong = Vec::new();
    for bad in BAD_VALUES {
        for (which, tun) in bad_tunings(bad) {
            let want = if which == "rise" {
                "tuning.coil_rise_s"
            } else {
                "tuning.coil_fall_s"
            };
            match FlipperSet::with_tuning(&cfg, tun) {
                Err(FlipperError::NonFinite { field, .. }) if bad.is_nan() && field == want => {}
                Err(FlipperError::OutOfRange { field, .. }) if !bad.is_nan() && field == want => {}
                other => wrong.push(format!("{which} = {bad}: {other:?}")),
            }
        }
    }
    assert!(wrong.is_empty(), "wrong error kind or field: {wrong:?}");
}

// --- 1f: property test ----------------------------------------------------

/// REQ-FEEL-001 (R3): for random in-bound coil constants, two unloaded
/// strokes are bit-identical and finite, and the stroke time is
/// non-decreasing in the coil rise (pairs at one fall, tolerance 0 ticks).
#[test]
fn req_feel_001_prop_stroke_deterministic_and_monotonic_in_rise() {
    let mut runner = runner(0x87, 64);
    let strat = (RISE_MIN..RISE_MAX, RISE_MIN..RISE_MAX, FALL_MIN..FALL_MAX);
    let cfg = [left_cfg([0.0, 0.0, 0.0])];
    let run = |rise: f32, fall: f32| {
        let t = FlipperTuning::from_params(&with_coil(Some(rise), Some(fall)));
        unloaded_stroke(&cfg, t)
    };
    for _ in 0..64 {
        let (a, b, fall) = strat.new_tree(&mut runner).expect("sample").current();
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let s1 = run(lo, fall);
        let s2 = run(lo, fall);
        assert_eq!(s1, s2, "rise {lo} fall {fall}: two runs differ");
        assert!(
            s1.trace
                .iter()
                .all(|&(x, w)| f32::from_bits(x).is_finite() && f32::from_bits(w).is_finite()),
            "non-finite state"
        );
        let s3 = run(hi, fall);
        let (t_lo, t_hi) = (s1.ticks.expect("lo stroke"), s3.ticks.expect("hi stroke"));
        assert!(
            t_lo <= t_hi,
            "rise {lo} → {t_lo} ms but rise {hi} → {t_hi} ms (fall {fall})"
        );
    }
}

// --- R11: the physics_defaults.toml parser survives random bytes ----------

/// REQ-FEEL-001 (R11): arbitrary bytes and single-byte mutations of the
/// shipped `physics_defaults.toml` never panic `from_toml_str` (Ok or Err).
#[test]
fn req_feel_001_physics_defaults_parser_survives_random_bytes() {
    use proptest::collection::vec;
    use proptest::prelude::any;
    let mut runner = runner(0x07, 128);
    let bytes = vec(any::<u8>(), 0..512);
    for _ in 0..128 {
        let b = bytes.new_tree(&mut runner).expect("sample").current();
        let text = String::from_utf8_lossy(&b);
        let _ = PhysicsDefaults::from_toml_str(&text);
    }
    let src = DEFAULT_PHYSICS_TOML.as_bytes();
    let muts = (0..src.len(), any::<u8>());
    let mut accepted = 0u32;
    for _ in 0..128 {
        let (at, byte) = muts.new_tree(&mut runner).expect("sample").current();
        let mut m = src.to_vec();
        m[at] = byte;
        let text = String::from_utf8_lossy(&m);
        if PhysicsDefaults::from_toml_str(&text).is_ok() {
            accepted += 1;
        }
    }
    println!("mutations accepted: {accepted} / 128");
}
