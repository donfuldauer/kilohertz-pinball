//! KP-234 implementer GPU tests: the anti-aliasing fallback on a default
//! device. The default device enables the adapter-specific format features
//! when the adapter offers them (KP-263), so the supported MSAA counts are
//! the adapter's real ones; otherwise only the WebGPU-guaranteed counts 1
//! and 4 (unless the adapter is below WebGPU format support). gpu-tests; skips without an adapter unless
//! `PIN_REQUIRE_GPU=1`.
#![cfg(feature = "gpu-tests")]

use std::sync::OnceLock;

use pin_render::gpu::{GpuContext, context_for_tests};
use pin_render::post::{AaCapabilities, AaMode, AaResolution, FrameRenderer, PostConfig};

fn ctx() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("kp234_aa_fallback_gpu"))
        .as_ref()
}

fn config(aa: AaMode) -> PostConfig {
    PostConfig {
        aa,
        ..PostConfig::neutral()
    }
}

/// Acceptance criterion (a), requirement 3: an unsupported count falls back
/// with a reported reason, never a crash or a silent change. The
/// constructor resolves (fallback, reason in `aa_resolution`), the strict
/// `set_config` refuses with the reason and changes nothing,
/// `set_config_resolved` applies the fallback and returns it. MSAA 4× (the
/// default) is supported, so default renderers never fall back.
#[test]
fn unsupported_counts_fall_back_with_a_reason() {
    let Some(ctx) = ctx() else { return };
    let caps = AaCapabilities::query(ctx);
    println!("supported MSAA counts {:?}", caps.supported_sample_counts());
    assert!(caps.supports_samples(4), "MSAA 4x must be supported");
    assert_eq!(caps.check(AaMode::default()), Ok(()));
    let mut fallbacks = 0;
    let mut fr = FrameRenderer::new(ctx, 32, 32, PostConfig::default()).unwrap();
    assert_eq!(fr.aa_resolution(), &AaResolution::exact(AaMode::Msaa4));
    assert_eq!(fr.pbr().aa_capabilities(), &caps);
    for mode in AaMode::ALL {
        let want = caps.resolve(mode);
        let built = FrameRenderer::new(ctx, 32, 32, config(mode)).unwrap();
        assert_eq!(built.aa_resolution(), &want);
        assert_eq!(built.pbr().msaa_samples(), want.mode.samples());
        assert_eq!(built.post().config().aa, want.mode);
        // Strict: refused with the reason, nothing changes.
        let before = fr.pbr().msaa_samples();
        match fr.set_config(config(mode)) {
            Ok(()) => {
                assert!(want.is_exact(), "{mode:?}");
                assert_eq!(fr.aa_resolution(), &AaResolution::exact(mode));
            }
            Err(e) => {
                assert!(!want.is_exact(), "{mode:?}: {e}");
                let why = caps.check(mode).unwrap_err();
                assert!(e.to_string().contains(&why), "{e}");
                assert_eq!(fr.pbr().msaa_samples(), before);
            }
        }
        let got = fr.set_config_resolved(config(mode)).unwrap();
        assert_eq!(got, want);
        assert_eq!(fr.aa_resolution(), &want);
        assert_eq!(fr.pbr().msaa_samples(), want.mode.samples());
        assert_eq!(fr.post().config().aa, want.mode);
        if let Some(reason) = &want.reason {
            fallbacks += 1;
            println!("{mode:?} -> {:?}: {reason}", want.mode);
            assert!(reason.contains(mode.label()) && reason.contains(want.mode.label()));
        }
    }
    println!("{fallbacks} fallbacks");
}
