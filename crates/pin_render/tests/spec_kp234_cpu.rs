//! #531 KP-234 independent spec tests, GPU-free: the anti-aliasing modes,
//! the MSAA capability check and fallback rule, and the anisotropy levels.
//!
//! Written from the unit's brief alone (black box). Every test names the
//! requirement it checks: `req1_*` is brief item 1 (GPU-free API), `req3_*`
//! item 3 (shader validation), `ac_a_*` the acceptance criterion "unsupported
//! counts fall back with a reported reason".

use naga::valid::{Capabilities, ValidationFlags, Validator};
use pin_render::pbr::{ANISOTROPY_LEVELS, snap_anisotropy};
use pin_render::post::{AaCapabilities, AaMode, AaResolution, PostConfig, shader_sources};
use proptest::prelude::*;

/// The MSAA modes, highest count first (the fallback chain).
const MSAA_DESC: [AaMode; 3] = [AaMode::Msaa8, AaMode::Msaa4, AaMode::Msaa2];

/// The supported-count sets of the brief's table, as given (some unsorted
/// or with duplicates on purpose), with the set they mean (1 always added).
fn table_sets() -> Vec<(Vec<u32>, Vec<u32>)> {
    vec![
        (vec![], vec![1]),
        (vec![1], vec![1]),
        (vec![1, 4], vec![1, 4]),
        (vec![1, 2, 4], vec![1, 2, 4]),
        (vec![1, 2, 4, 8], vec![1, 2, 4, 8]),
        (vec![1, 8], vec![1, 8]),
        (vec![8, 2, 8, 1, 2], vec![1, 2, 8]),
        (vec![4, 4, 4], vec![1, 4]),
        (vec![8, 4, 2], vec![1, 2, 4, 8]),
        (vec![2], vec![1, 2]),
    ]
}

/// The mode the brief's fallback rule expects: supported → itself; an
/// unsupported MSAA mode → the next lower supported MSAA mode, else `Off`.
fn expected_mode(set: &[u32], requested: AaMode) -> AaMode {
    match requested {
        AaMode::Off | AaMode::PostAa => requested,
        _ => MSAA_DESC
            .iter()
            .copied()
            .filter(|m| m.samples() <= requested.samples())
            .find(|m| set.contains(&m.samples()))
            .unwrap_or(AaMode::Off),
    }
}

/// True when `text` names `mode` (its sample count for MSAA, "off" for Off,
/// a post-process / FXAA-like token for PostAa), case-insensitively.
fn names_mode(text: &str, mode: AaMode) -> bool {
    let t = text.to_ascii_lowercase();
    match mode {
        AaMode::Off => t.contains("off") || t.contains("no anti") || t.contains("none"),
        AaMode::PostAa => t.contains("post"),
        m => t.contains(&m.samples().to_string()),
    }
}

/// Checks one resolution against the rule for `set`.
fn assert_resolution(set: &[u32], requested: AaMode, r: &AaResolution) {
    let want = expected_mode(set, requested);
    assert_eq!(
        r.requested, requested,
        "set {set:?}: requested not preserved"
    );
    assert_eq!(r.mode, want, "set {set:?}: {requested:?} resolved wrongly");
    if r.mode == requested {
        assert!(
            r.reason.is_none(),
            "set {set:?}: {requested:?} supported but reason {:?}",
            r.reason
        );
    } else {
        let reason = r
            .reason
            .as_deref()
            .unwrap_or_else(|| panic!("set {set:?}: silent fallback {requested:?} -> {want:?}"));
        assert!(!reason.trim().is_empty(), "empty fallback reason");
        assert!(
            names_mode(reason, requested),
            "reason {reason:?} does not name the requested {requested:?}"
        );
        assert!(
            names_mode(reason, r.mode),
            "reason {reason:?} does not name the effective {:?}",
            r.mode
        );
    }
}

/// Req 1: `samples()` is 1, 1, 2, 4, 8 for Off, PostAa, Msaa2, Msaa4, Msaa8.
#[test]
fn req1_aa_mode_samples() {
    assert_eq!(AaMode::Off.samples(), 1);
    assert_eq!(AaMode::PostAa.samples(), 1);
    assert_eq!(AaMode::Msaa2.samples(), 2);
    assert_eq!(AaMode::Msaa4.samples(), 4);
    assert_eq!(AaMode::Msaa8.samples(), 8);
}

/// Req 1: `ALL` lists the five modes once each, in menu order.
#[test]
fn req1_aa_mode_all_order_and_uniqueness() {
    assert_eq!(
        AaMode::ALL,
        [
            AaMode::Off,
            AaMode::PostAa,
            AaMode::Msaa2,
            AaMode::Msaa4,
            AaMode::Msaa8
        ]
    );
    for (i, a) in AaMode::ALL.iter().enumerate() {
        for b in &AaMode::ALL[i + 1..] {
            assert_ne!(a, b, "duplicate mode in ALL");
        }
    }
    let counts: Vec<u32> = AaMode::ALL.iter().map(|m| m.samples()).collect();
    assert_eq!(counts, [1, 1, 2, 4, 8]);
}

/// Req 1 / binding decision "defaults are Msaa4": the default mode and the
/// default post config are MSAA 4x; the neutral config has AA off.
#[test]
fn req1_defaults_msaa4_and_neutral_off() {
    assert_eq!(AaMode::default(), AaMode::Msaa4);
    assert_eq!(PostConfig::default().aa, AaMode::Msaa4);
    assert_eq!(PostConfig::neutral().aa, AaMode::Off);
}

/// Req 1: `from_sample_counts` adds 1 and `supported_sample_counts` is
/// ascending, deduplicated and contains 1, for every table set.
#[test]
fn req1_supported_sample_counts_ascending_with_one() {
    for (given, want) in table_sets() {
        let caps = AaCapabilities::from_sample_counts(&given);
        let got = caps.supported_sample_counts();
        assert_eq!(got, want, "from {given:?}");
        assert!(got.contains(&1));
        assert!(got.windows(2).all(|w| w[0] < w[1]), "{got:?} not ascending");
    }
}

/// Req 1: `check` is Ok for Off and PostAa on every set; Ok for an MSAA mode
/// iff its count is in the set; an Err carries a non-empty reason naming the
/// mode's count.
#[test]
fn req1_check_per_mode_and_set() {
    for (given, set) in table_sets() {
        let caps = AaCapabilities::from_sample_counts(&given);
        for mode in AaMode::ALL {
            let r = caps.check(mode);
            match mode {
                AaMode::Off | AaMode::PostAa => {
                    assert_eq!(r, Ok(()), "{mode:?} must always be supported ({given:?})")
                }
                m => {
                    let supported = set.contains(&m.samples());
                    match r {
                        Ok(()) => assert!(supported, "{m:?} Ok on {given:?}"),
                        Err(reason) => {
                            assert!(!supported, "{m:?} refused on {given:?}: {reason}");
                            assert!(!reason.trim().is_empty(), "empty reason for {m:?}");
                            assert!(
                                reason.contains(&m.samples().to_string()),
                                "reason {reason:?} does not name the count of {m:?}"
                            );
                        }
                    }
                }
            }
        }
    }
}

/// Req 1 / AC (a) "unsupported counts fall back with a reported reason":
/// the rule 8 → 4 → 2 → Off over every table set and every mode; `requested`
/// is kept, `reason` is Some exactly when the mode changed and names both.
#[test]
fn req1_resolve_falls_back_to_next_lower_count() {
    for (given, set) in table_sets() {
        let caps = AaCapabilities::from_sample_counts(&given);
        for mode in AaMode::ALL {
            assert_resolution(&set, mode, &caps.resolve(mode));
        }
    }
}

/// AC (a), worked examples of the fallback chain.
#[test]
fn ac_a_fallback_examples() {
    let only4 = AaCapabilities::from_sample_counts(&[1, 4]);
    assert_eq!(only4.resolve(AaMode::Msaa8).mode, AaMode::Msaa4);
    assert_eq!(only4.resolve(AaMode::Msaa2).mode, AaMode::Off);
    assert_eq!(only4.resolve(AaMode::Msaa4).mode, AaMode::Msaa4);
    let only8 = AaCapabilities::from_sample_counts(&[1, 8]);
    assert_eq!(only8.resolve(AaMode::Msaa4).mode, AaMode::Off);
    assert_eq!(only8.resolve(AaMode::Msaa8).mode, AaMode::Msaa8);
    let two = AaCapabilities::from_sample_counts(&[1, 2]);
    assert_eq!(two.resolve(AaMode::Msaa8).mode, AaMode::Msaa2);
    assert_eq!(two.resolve(AaMode::Msaa4).mode, AaMode::Msaa2);
    let none = AaCapabilities::from_sample_counts(&[]);
    for m in AaMode::ALL {
        let r = none.resolve(m);
        let want = if m == AaMode::PostAa {
            AaMode::PostAa
        } else {
            AaMode::Off
        };
        assert_eq!(r.mode, want);
        assert_eq!(r.reason.is_some(), m.samples() > 1);
    }
}

/// The subsets of {2, 4, 8} as a 3-bit mask.
fn set_of(mask: u8) -> Vec<u32> {
    let mut v = vec![1];
    for (bit, c) in [(1u8, 2u32), (2, 4), (4, 8)] {
        if mask & bit != 0 {
            v.push(c);
        }
    }
    v
}

proptest! {
    /// Req 1 proptest: over arbitrary subsets of {2, 4, 8} (in any order and
    /// with duplicates), `resolve` never returns an unsupported mode or a
    /// higher count than requested, is idempotent (the second call keeps the
    /// mode and has no reason), deterministic, and follows the rule.
    #[test]
    fn req1_prop_resolve_is_safe_idempotent_and_deterministic(
        mask in 0u8..8,
        extra in proptest::collection::vec(prop::sample::select(vec![1u32, 2, 4, 8]), 0..6),
        mode_index in 0usize..5,
    ) {
        let set = set_of(mask);
        let mut given: Vec<u32> = set.iter().rev().copied().collect();
        given.extend(extra.iter().copied().filter(|c| set.contains(c)));
        let caps = AaCapabilities::from_sample_counts(&given);
        let requested = AaMode::ALL[mode_index];
        let r = caps.resolve(requested);
        prop_assert!(caps.check(r.mode).is_ok(), "{:?} resolved to unsupported {:?}", requested, r.mode);
        prop_assert!(r.mode.samples() <= requested.samples());
        prop_assert_eq!(r.requested, requested);
        let again = caps.resolve(r.mode);
        prop_assert_eq!(again.mode, r.mode);
        prop_assert_eq!(again.requested, r.mode);
        prop_assert!(again.reason.is_none());
        let twin = AaCapabilities::from_sample_counts(&given).resolve(requested);
        let third = caps.resolve(requested);
        for other in [&twin, &third] {
            prop_assert_eq!(other.requested, r.requested);
            prop_assert_eq!(other.mode, r.mode);
            prop_assert_eq!(&other.reason, &r.reason);
        }
        assert_resolution(&set, requested, &r);
        prop_assert_eq!(caps.supported_sample_counts(), set);
    }

    /// Req 1 proptest: `snap_anisotropy` gives an allowed level, never above
    /// the input (input >= 1), is monotone non-decreasing and idempotent.
    #[test]
    fn req1_prop_snap_anisotropy(a in any::<u32>(), b in any::<u32>()) {
        let s = snap_anisotropy(a);
        prop_assert!(ANISOTROPY_LEVELS.contains(&s));
        if a >= 1 {
            prop_assert!(u32::from(s) <= a);
        }
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        prop_assert!(snap_anisotropy(lo) <= snap_anisotropy(hi));
        prop_assert_eq!(snap_anisotropy(u32::from(s)), s);
        // Largest allowed level <= input.
        let want = ANISOTROPY_LEVELS
            .iter()
            .copied()
            .filter(|&l| u32::from(l) <= a.max(1))
            .max()
            .unwrap();
        prop_assert_eq!(s, want);
    }

    /// Req 1 proptest over small inputs (dense near the level boundaries).
    #[test]
    fn req1_prop_snap_anisotropy_small(a in 0u32..40) {
        let s = snap_anisotropy(a);
        prop_assert!(ANISOTROPY_LEVELS.contains(&s));
        prop_assert!(snap_anisotropy(a) <= snap_anisotropy(a + 1));
        if a >= 1 {
            prop_assert!(u32::from(s) <= a);
            prop_assert!(u32::from(s) * 2 > a || s == 16);
        }
    }
}

/// Req 1: the anisotropy level table.
#[test]
fn req1_anisotropy_levels_table() {
    assert_eq!(ANISOTROPY_LEVELS, [1u16, 2, 4, 8, 16]);
}

/// Req 1: `snap_anisotropy` table cases from the brief.
#[test]
fn req1_snap_anisotropy_table() {
    for (input, want) in [
        (0u32, 1u16),
        (1, 1),
        (2, 2),
        (3, 2),
        (4, 4),
        (5, 4),
        (7, 4),
        (8, 8),
        (15, 8),
        (16, 16),
        (17, 16),
        (1000, 16),
        (u32::MAX, 16),
    ] {
        assert_eq!(snap_anisotropy(input), want, "snap_anisotropy({input})");
    }
}

/// Req 3: the post-AA WGSL is registered as `post_aa` (not required in a
/// `webgl` build, which may omit it for the web size budget), and every
/// post module still parses and validates with naga. The GLSL ES 3.00
/// translation of the list is covered by the existing `glsl_es300.rs`.
#[test]
fn req3_post_aa_registered_and_all_modules_validate() {
    let sources = shader_sources();
    if !cfg!(feature = "webgl") {
        assert!(
            sources.iter().any(|(n, _)| *n == "post_aa"),
            "post_aa missing from shader_sources(): {:?}",
            sources.iter().map(|(n, _)| *n).collect::<Vec<_>>()
        );
    }
    let mut names: Vec<&str> = sources.iter().map(|(n, _)| *n).collect();
    names.sort_unstable();
    let before = names.len();
    names.dedup();
    assert_eq!(before, names.len(), "duplicate module names");
    for (name, src) in sources {
        assert!(!src.trim().is_empty(), "{name} empty");
        let module = naga::front::wgsl::parse_str(src)
            .unwrap_or_else(|e| panic!("{name}: WGSL parse error:\n{}", e.emit_to_string(src)));
        Validator::new(ValidationFlags::all(), Capabilities::empty())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{name}: validation error:\n{}", e.emit_to_string(src)));
        if *name == "post_aa" {
            assert!(
                module
                    .entry_points
                    .iter()
                    .any(|e| e.stage == naga::ShaderStage::Fragment),
                "post_aa has no fragment entry point"
            );
        }
    }
}
