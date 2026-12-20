//! KP-234 unit tests: the anti-aliasing modes, capabilities and fallback
//! (GPU-free), and the post-process pass on the shared lib-test context
//! (`gpu-tests`).

use super::*;
use proptest::prelude::*;

/// Every supported-count set the tests sweep: all subsets of {2, 4, 8}
/// (1 is always supported).
fn all_sets() -> Vec<Vec<u32>> {
    (0u32..8)
        .map(|bits| {
            [2, 4, 8]
                .into_iter()
                .enumerate()
                .filter(|(i, _)| bits & (1 << i) != 0)
                .map(|(_, c)| c)
                .collect()
        })
        .collect()
}

/// Requirement 1: five modes in menu order, their sample counts, Msaa4 the
/// default, `from_samples` the inverse of `samples` on the MSAA counts.
#[test]
fn aa_mode_samples_all_and_default() {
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
    assert_eq!(AaMode::ALL.map(AaMode::samples), [1, 1, 2, 4, 8]);
    assert_eq!(AaMode::default(), AaMode::Msaa4);
    assert_eq!(super::super::PostConfig::default().aa, AaMode::Msaa4);
    assert_eq!(super::super::PostConfig::neutral().aa, AaMode::Off);
    for n in [1, 2, 4, 8] {
        assert_eq!(AaMode::from_samples(n).map(AaMode::samples), Some(n));
    }
    for n in [0, 3, 5, 6, 7, 16, u32::MAX] {
        assert_eq!(AaMode::from_samples(n), None, "{n}");
    }
    let labels = AaMode::ALL.map(AaMode::label);
    assert_eq!(
        labels,
        ["Off", "post-process AA", "MSAA 2x", "MSAA 4x", "MSAA 8x"]
    );
}

/// Requirement 3: `from_sample_counts` always includes 1, ignores counts no
/// mode uses, and lists the supported counts ascending.
#[test]
fn from_sample_counts_lists_supported_counts() {
    let c = AaCapabilities::from_sample_counts(&[]);
    assert_eq!(c.supported_sample_counts(), vec![1]);
    let c = AaCapabilities::from_sample_counts(&[4]);
    assert_eq!(c.supported_sample_counts(), vec![1, 4]);
    let c = AaCapabilities::from_sample_counts(&[16, 8, 3, 2, 4, 1, 0]);
    assert_eq!(c.supported_sample_counts(), vec![1, 2, 4, 8]);
    assert!(c.supports_samples(8) && !c.supports_samples(16) && !c.supports_samples(0));
    assert_eq!(
        AaCapabilities::from_sample_counts(&[1, 4]),
        AaCapabilities::from_sample_counts(&[4, 4])
    );
}

/// Requirement 3: `check` passes exactly the supported modes; the reason
/// names the mode, the adapter and the supported counts.
#[test]
fn check_against_supported_sets() {
    let only1 = AaCapabilities::from_sample_counts(&[1]);
    let four = AaCapabilities::from_sample_counts(&[1, 4]);
    let all = AaCapabilities::from_sample_counts(&[1, 2, 4, 8]);
    for caps in [&only1, &four, &all] {
        assert_eq!(caps.check(AaMode::Off), Ok(()));
        assert_eq!(caps.check(AaMode::PostAa), Ok(()));
    }
    for mode in [AaMode::Msaa2, AaMode::Msaa4, AaMode::Msaa8] {
        assert_eq!(all.check(mode), Ok(()));
    }
    assert_eq!(four.check(AaMode::Msaa4), Ok(()));
    assert_eq!(
        four.check(AaMode::Msaa8),
        Err("MSAA 8x is not supported by this adapter: supported counts are 1, 4".into())
    );
    assert_eq!(
        only1.check(AaMode::Msaa2),
        Err("MSAA 2x is not supported by this adapter: supported counts are 1".into())
    );
    let named = AaCapabilities {
        adapter: "Test GPU".into(),
        ..AaCapabilities::from_sample_counts(&[2, 4])
    };
    assert_eq!(
        named.check(AaMode::Msaa8),
        Err("MSAA 8x is not supported by Test GPU: supported counts are 1, 2, 4".into())
    );
}

/// Requirement 3: the fallback table. Unsupported MSAA → next lower
/// supported MSAA count, else Off; Off and PostAa always themselves; a
/// fallback's reason names the requested and the effective mode.
#[test]
fn resolve_fallback_order_and_reason() {
    use AaMode::*;
    let cases: [(&[u32], [AaMode; 5]); 5] = [
        (&[1], [Off, PostAa, Off, Off, Off]),
        (&[1, 4], [Off, PostAa, Off, Msaa4, Msaa4]),
        (&[1, 2], [Off, PostAa, Msaa2, Msaa2, Msaa2]),
        (&[1, 2, 8], [Off, PostAa, Msaa2, Msaa2, Msaa8]),
        (&[1, 2, 4, 8], [Off, PostAa, Msaa2, Msaa4, Msaa8]),
    ];
    for (counts, want) in cases {
        let caps = AaCapabilities::from_sample_counts(counts);
        for (requested, want) in AaMode::ALL.into_iter().zip(want) {
            let r = caps.resolve(requested);
            assert_eq!(r.requested, requested);
            assert_eq!(r.mode, want, "{counts:?} {requested:?}");
            assert_eq!(r.is_exact(), want == requested);
            match &r.reason {
                None => assert_eq!(want, requested),
                Some(reason) => {
                    assert_ne!(want, requested);
                    assert!(
                        reason.contains(requested.label()) && reason.contains(want.label()),
                        "{reason}"
                    );
                    assert!(reason.contains("not supported"), "{reason}");
                }
            }
        }
    }
    assert_eq!(
        AaCapabilities::from_sample_counts(&[1, 4])
            .resolve(Msaa8)
            .reason
            .as_deref(),
        Some(
            "MSAA 8x is unavailable (MSAA 8x is not supported by this adapter: supported \
             counts are 1, 4); using MSAA 4x instead"
        )
    );
    assert_eq!(
        AaResolution::exact(Msaa2),
        AaResolution {
            requested: Msaa2,
            mode: Msaa2,
            reason: None,
        }
    );
}

/// Requirement 7: a build without the pass reports PostAa unsupported with
/// the size-budget reason and resolves it to Off.
#[test]
fn post_aa_missing_from_the_build_falls_back_to_off() {
    let caps = AaCapabilities {
        post_aa: false,
        ..AaCapabilities::from_sample_counts(&[1, 2, 4, 8])
    };
    assert_eq!(caps.check(AaMode::PostAa), Err(POST_AA_MISSING.to_string()));
    let r = caps.resolve(AaMode::PostAa);
    assert_eq!(r.mode, AaMode::Off);
    let reason = r.reason.unwrap();
    assert!(
        reason.contains("size budget") && reason.contains("Off"),
        "{reason}"
    );
    // Desktop builds keep the pass.
    assert_eq!(POST_AA_IN_BUILD, cfg!(not(feature = "webgl")));
    assert_eq!(
        AaCapabilities::from_sample_counts(&[]).check(AaMode::PostAa),
        if POST_AA_IN_BUILD {
            Ok(())
        } else {
            Err(POST_AA_MISSING.into())
        }
    );
}

/// Requirement 3: the fallback rule holds over every supported set.
#[test]
fn resolve_over_every_supported_set() {
    for set in all_sets() {
        let caps = AaCapabilities::from_sample_counts(&set);
        for mode in AaMode::ALL {
            let r = caps.resolve(mode);
            assert_eq!(caps.check(r.mode), Ok(()), "{set:?} {mode:?}");
            assert!(r.mode.samples() <= mode.samples());
        }
    }
}

proptest! {
    /// Requirement 3 (property): for arbitrary supported subsets, `resolve`
    /// never returns an unsupported mode, never a higher sample count than
    /// requested, keeps Off and PostAa, falls back to the largest supported
    /// lower MSAA count, and is idempotent.
    #[test]
    fn resolve_properties(counts in proptest::collection::vec(0u32..20, 0..6), idx in 0usize..5) {
        let caps = AaCapabilities::from_sample_counts(&counts);
        let requested = AaMode::ALL[idx];
        let r = caps.resolve(requested);
        prop_assert_eq!(r.requested, requested);
        prop_assert!(caps.check(r.mode).is_ok());
        prop_assert!(r.mode.samples() <= requested.samples());
        prop_assert_eq!(r.reason.is_none(), r.mode == requested);
        if requested == AaMode::Off || (requested == AaMode::PostAa && POST_AA_IN_BUILD) {
            prop_assert_eq!(r.mode, requested);
        }
        if r.mode != requested {
            // No supported MSAA count lies between the effective and the
            // requested one.
            for c in [2u32, 4, 8] {
                if c > r.mode.samples() && c < requested.samples() {
                    prop_assert!(!caps.supports_samples(c));
                }
            }
        }
        let again = caps.resolve(r.mode);
        prop_assert_eq!(again, AaResolution::exact(r.mode));
        let listed = caps.supported_sample_counts();
        prop_assert_eq!(listed[0], 1);
        prop_assert!(listed.windows(2).all(|w| w[0] < w[1]));
        for c in [1u32, 2, 4, 8] {
            prop_assert_eq!(listed.contains(&c), c == 1 || counts.contains(&c));
        }
    }
}

#[cfg(feature = "gpu-tests")]
mod gpu;
