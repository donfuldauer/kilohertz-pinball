//! KP-263 (#571) spec tests (`gpu-tests`, lavapipe in CI): the device the
//! app creates enables `TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES` when the
//! adapter offers it, and `AaCapabilities::query` then reports exactly the
//! adapter's own MSAA support for `Rgba16Float` ∩ `Depth32Float` over
//! {1, 2, 4, 8}. The expected set is computed independently from
//! `adapter.get_texture_format_features`, never hand-picked.
#![cfg(feature = "gpu-tests")]

use pin_render::gpu::wgpu::{self, Features, TextureFormat};
use pin_render::gpu::{GpuContext, GpuError, GpuOptions, create_instance, require_gpu};
use pin_render::post::{AaCapabilities, AaMode};
use std::sync::Mutex;

/// Contexts take a process-wide lifecycle lock: serialise every test.
static LOCK: Mutex<()> = Mutex::new(());

type Maker<'a> = Box<dyn Fn() -> Result<GpuContext, GpuError> + 'a>;

const COUNTS: [u32; 4] = [1, 2, 4, 8];

/// Unwraps a creation result; `None` means skip (no adapter, GPU not required).
fn got(test: &str, r: Result<GpuContext, GpuError>) -> Option<GpuContext> {
    match r {
        Ok(c) => Some(c),
        Err(e @ GpuError::NoAdapter(_)) => {
            if require_gpu() {
                panic!("{test}: PIN_REQUIRE_GPU=1 but no adapter: {e}");
            }
            println!("SKIP {test}: no adapter: {e}");
            None
        }
        Err(e) => panic!("{test}: context creation failed: {e}"),
    }
}

fn app_path(features: Features) -> Result<GpuContext, GpuError> {
    let opts = GpuOptions::from_env();
    GpuContext::with_instance_features(create_instance(opts.backends), &opts, None, features)
}

/// Independent expectation from the adapter's own format features.
fn expected(ctx: &GpuContext) -> Vec<u32> {
    let c = ctx
        .adapter()
        .get_texture_format_features(TextureFormat::Rgba16Float);
    let d = ctx
        .adapter()
        .get_texture_format_features(TextureFormat::Depth32Float);
    COUNTS
        .iter()
        .copied()
        .filter(|&n| {
            n == 1 || (c.flags.sample_count_supported(n) && d.flags.sample_count_supported(n))
        })
        .collect()
}

fn describe(ctx: &GpuContext, set: &[u32]) {
    let i = ctx.adapter_info();
    println!(
        "adapter={:?} backend={:?} supported={:?}",
        i.name, i.backend, set
    );
}

fn check_feature(name: &str, ctx: &GpuContext) {
    let offered = ctx
        .adapter()
        .features()
        .contains(Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES);
    let enabled = ctx
        .device()
        .features()
        .contains(Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES);
    assert_eq!(
        enabled, offered,
        "{name}: device must enable TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES iff the adapter offers it"
    );
}

/// Requirement 1: the app-path device requests the feature when offered;
/// creation still succeeds (and the feature is absent) when it is not.
#[test]
fn app_device_enables_adapter_specific_format_features_when_offered() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let t = "app_device_enables_adapter_specific_format_features_when_offered";
    let opts = GpuOptions::from_env();
    if let Some(c) = got(t, app_path(Features::empty())) {
        check_feature("with_instance_features(empty)", &c);
    }
    if let Some(c) = got(t, app_path(Features::EXPERIMENTAL_RAY_QUERY)) {
        check_feature("with_instance_features(ray_query)", &c);
    }
    if let Some(c) = got(
        t,
        GpuContext::with_instance(create_instance(opts.backends), &opts, None),
    ) {
        check_feature("with_instance", &c);
    }
    if let Some(c) = got(t, GpuContext::new_headless(&opts)) {
        check_feature("new_headless", &c);
    }
}

/// Acceptance criterion 1 / requirement 2: the query on the app device
/// equals the adapter's real supported set.
#[test]
fn query_equals_the_adapters_real_supported_set() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let t = "query_equals_the_adapters_real_supported_set";
    let Some(ctx) = got(t, app_path(Features::empty())) else {
        return;
    };
    let exp = expected(&ctx);
    let caps = AaCapabilities::query(&ctx);
    let got_set = caps.supported_sample_counts();
    describe(&ctx, &got_set);
    if ctx
        .adapter()
        .features()
        .contains(Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
    {
        assert_eq!(got_set, exp, "query must equal the adapter's real set");
    }
    for n in COUNTS {
        if ctx
            .adapter()
            .features()
            .contains(Features::TEXTURE_ADAPTER_SPECIFIC_FORMAT_FEATURES)
        {
            assert_eq!(
                caps.supports_samples(n),
                exp.contains(&n),
                "supports_samples({n})"
            );
        }
    }
}

/// Requirement 2: each MSAA mode resolves exactly iff its count is
/// supported, otherwise falls back with a reason to a supported count.
#[test]
fn every_msaa_mode_resolves_consistently_with_the_set() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let t = "every_msaa_mode_resolves_consistently_with_the_set";
    let Some(ctx) = got(t, app_path(Features::empty())) else {
        return;
    };
    let exp = expected(&ctx);
    let caps = AaCapabilities::query(&ctx);
    describe(&ctx, &caps.supported_sample_counts());
    for mode in AaMode::ALL.iter().copied().filter(|m| m.samples() > 1) {
        let r = caps.resolve(mode);
        let supported = exp.contains(&mode.samples());
        assert_eq!(
            r.is_exact(),
            supported,
            "{}: exactness vs set {exp:?}",
            mode.label()
        );
        if supported {
            assert!(
                r.reason.is_none(),
                "{}: exact needs no reason",
                mode.label()
            );
            assert!(
                caps.check(mode).is_ok(),
                "{}: check must be Ok",
                mode.label()
            );
        } else {
            let reason = r.reason.as_deref().unwrap_or("");
            assert!(
                !reason.is_empty(),
                "{}: fallback needs a reason",
                mode.label()
            );
            assert!(
                exp.contains(&r.mode.samples()),
                "{}: fallback {} not in {exp:?}",
                mode.label(),
                r.mode.samples()
            );
            let e = caps
                .check(mode)
                .expect_err("unsupported mode must fail check");
            assert!(!e.is_empty(), "{}: check reason empty", mode.label());
        }
    }
    let four = exp.contains(&4);
    assert_eq!(
        caps.check(AaMode::default()).is_ok(),
        four,
        "default (MSAA 4x) check vs set"
    );
    if matches!(
        ctx.adapter_info().backend,
        wgpu::Backend::Vulkan | wgpu::Backend::Metal | wgpu::Backend::Dx12
    ) {
        assert!(
            four,
            "4 samples must be supported on Vulkan/Metal/DX12: {exp:?}"
        );
    }
}

/// The supported set is identical across every constructor (same adapter).
#[test]
fn query_is_stable_across_constructors() {
    let _g = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let t = "query_is_stable_across_constructors";
    let opts = GpuOptions::from_env();
    let mut sets: Vec<(&str, Vec<u32>)> = Vec::new();
    let makers: [(&str, Maker); 4] = [
        (
            "with_instance_features",
            Box::new(|| app_path(Features::empty())),
        ),
        (
            "with_instance",
            Box::new(|| GpuContext::with_instance(create_instance(opts.backends), &opts, None)),
        ),
        ("new_headless", Box::new(|| GpuContext::new_headless(&opts))),
        (
            "new_headless_with_features",
            Box::new(|| GpuContext::new_headless_with_features(&opts, Features::empty())),
        ),
    ];
    for (name, mk) in makers {
        let Some(ctx) = got(t, mk()) else { return };
        let s = AaCapabilities::query(&ctx).supported_sample_counts();
        describe(&ctx, &s);
        sets.push((name, s));
    }
    for w in sets.windows(2) {
        assert_eq!(w[0].1, w[1].1, "{} vs {}", w[0].0, w[1].0);
    }
}
