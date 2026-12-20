//! Implementer tests of the render scale and the upscaler (KP-233).
use super::*;
use proptest::prelude::*;

// ---- render scale (requirement: 50-200 % in 5 % steps) --------------------

/// Requirement "render scale 50-200 % in 5 % steps": reference points,
/// clamps, ties and non-finite input.
#[test]
fn render_scale_snaps_to_five_percent_steps() {
    assert_eq!(MIN_RENDER_SCALE, 0.5);
    assert_eq!(MAX_RENDER_SCALE, 2.0);
    assert_eq!(RENDER_SCALE_STEP_PERCENT, 5);
    for (scale, percent) in [
        (1.0, 100),
        (0.5, 50),
        (2.0, 200),
        (0.0, 50),
        (-3.0, 50),
        (9.0, 200),
        (0.67, 65),
        (0.674, 65),
        (0.675, 70),
        (0.676, 70),
        (1.025, 105),
        (1.5, 150),
        (0.525, 55),
        (0.524, 50),
        (1.97, 195),
        (1.975, 200),
    ] {
        assert_eq!(render_scale_percent(scale), percent, "{scale}");
        assert_eq!(snap_render_scale(scale), percent as f32 / 100.0, "{scale}");
    }
    for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
        assert_eq!(render_scale_percent(bad), 100);
        assert_eq!(snap_render_scale(bad), 1.0);
    }
}

/// Requirement "render-scale plumbing": 100 % keeps the output, 50 % is
/// today's `div_ceil(2)`, supersampling doubles, sides stay in 1..=u32::MAX.
#[test]
fn scene_size_reference_points() {
    assert_eq!(scene_size((1920, 1080), 1.0), (1920, 1080));
    assert_eq!(scene_size((1921, 1081), 0.5), (961, 541));
    assert_eq!(scene_size((1920, 1080), 2.0), (3840, 2160));
    assert_eq!(scene_size((96, 96), 0.67), (63, 63));
    assert_eq!(scene_size((100, 10), 0.75), (75, 8));
    assert_eq!(scene_size((0, 0), 1.0), (1, 1));
    assert_eq!(scene_size((1, 1), 0.5), (1, 1));
    assert_eq!(scene_size((u32::MAX, 7), 2.0), (u32::MAX, 14));
    assert_eq!(scene_size((640, 480), f32::NAN), (640, 480));
}

/// Device-limit clamp of the scene size (requirement 3, supersampling within
/// `max_texture_dimension_2d`).
#[test]
fn scene_size_within_lowers_the_scale_to_fit() {
    assert_eq!(scene_size_within((1920, 1080), 2.0, 8192), (3840, 2160));
    // 200 % of 3000 needs 6000 > 4096: 135 % gives 4050.
    assert_eq!(scene_size_within((3000, 100), 2.0, 4096), (4050, 135));
    // Even 50 % does not fit: clamped per side.
    assert_eq!(scene_size_within((10000, 10), 1.0, 4096), (4096, 5));
    assert_eq!(scene_size_within((10, 10), 1.0, 0), (1, 1));
    assert_eq!(scene_size_within((64, 64), 0.5, 4096), (32, 32));
}

proptest! {
    /// Requirement "5 % steps in 50..=200": every scale maps to a multiple of
    /// 5 in range, snapping is idempotent and exact, and monotone.
    #[test]
    fn render_scale_percent_is_a_step_in_range(a in -10.0f32..10.0, b in -10.0f32..10.0) {
        let p = render_scale_percent(a);
        prop_assert!((50..=200).contains(&p) && p.is_multiple_of(5), "{a} -> {p}");
        let s = snap_render_scale(a);
        prop_assert_eq!(s, p as f32 / 100.0);
        prop_assert_eq!(snap_render_scale(s), s);
        prop_assert_eq!(render_scale_percent(s), p);
        if a <= b {
            prop_assert!(render_scale_percent(a) <= render_scale_percent(b));
        }
        // Nearest step: at most half a step away inside the range.
        let c = a.clamp(0.5, 2.0);
        prop_assert!((c * 100.0 - p as f32).abs() <= 2.5 + 1e-3, "{a} -> {p}");
    }

    /// Requirement "render-scale plumbing" (`scene_size`): integer ceil,
    /// at least 1, 100 % is the output, 50 % is div_ceil(2), monotone in the
    /// scale, NaN / inf -> 100 %.
    #[test]
    fn scene_size_properties(
        w in 0u32..=u32::MAX, h in 0u32..=u32::MAX,
        a in 0.0f32..3.0, b in 0.0f32..3.0,
    ) {
        let (sw, sh) = scene_size((w, h), a);
        let p = u64::from(render_scale_percent(a));
        prop_assert_eq!(u64::from(sw), (u64::from(w) * p).div_ceil(100).clamp(1, u64::from(u32::MAX)));
        prop_assert_eq!(u64::from(sh), (u64::from(h) * p).div_ceil(100).clamp(1, u64::from(u32::MAX)));
        prop_assert!(sw >= 1 && sh >= 1);
        prop_assert_eq!(scene_size((w, h), 1.0), (w.max(1), h.max(1)));
        prop_assert_eq!(scene_size((w, h), 0.5), (w.div_ceil(2).max(1), h.div_ceil(2).max(1)));
        prop_assert_eq!(scene_size((w, h), f32::NAN), (w.max(1), h.max(1)));
        prop_assert_eq!(scene_size((w, h), f32::INFINITY), (w.max(1), h.max(1)));
        prop_assert_eq!(scene_size((w, h), snap_render_scale(a)), (sw, sh));
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        let (lw, lh) = scene_size((w, h), lo);
        let (hw, hh) = scene_size((w, h), hi);
        prop_assert!(lw <= hw && lh <= hh);
    }

    /// The device-limit variant never exceeds the limit and equals
    /// `scene_size` whenever that fits.
    #[test]
    fn scene_size_within_respects_the_limit(
        w in 1u32..20_000, h in 1u32..20_000, a in 0.0f32..3.0, max in 1u32..16_384,
    ) {
        let (sw, sh) = scene_size_within((w, h), a, max);
        prop_assert!(sw >= 1 && sh >= 1 && sw <= max && sh <= max);
        let plain = scene_size((w, h), a);
        if plain.0 <= max && plain.1 <= max {
            prop_assert_eq!((sw, sh), plain);
        } else {
            prop_assert!(sw <= plain.0 && sh <= plain.1);
        }
    }

    /// `UpscaleConfig::clamped` keeps the upscaler and puts the sharpness in
    /// 0..=1 for any input.
    #[test]
    fn upscale_config_clamped_is_in_range(s in proptest::num::f32::ANY, bilinear: bool) {
        let upscaler = if bilinear { Upscaler::Bilinear } else { Upscaler::EdgeAdaptive };
        let c = UpscaleConfig { upscaler, sharpness: s }.clamped();
        prop_assert_eq!(c.upscaler, upscaler);
        prop_assert!((0.0..=1.0).contains(&c.sharpness), "{s} -> {}", c.sharpness);
        prop_assert_eq!(c.clamped(), c);
        if (0.0..=1.0).contains(&s) {
            prop_assert_eq!(c.sharpness, s);
        }
    }
}

/// Decision 2 (defaults) and `UpscaleConfig::clamped` edge cases.
#[test]
fn upscale_defaults_and_clamps() {
    assert_eq!(Upscaler::default(), Upscaler::EdgeAdaptive);
    assert_eq!(Upscaler::ALL, [Upscaler::Bilinear, Upscaler::EdgeAdaptive]);
    let d = UpscaleConfig::default();
    assert_eq!(d.upscaler, Upscaler::EdgeAdaptive);
    assert_eq!(d.sharpness, 0.25);
    let c = |s| {
        UpscaleConfig {
            upscaler: Upscaler::Bilinear,
            sharpness: s,
        }
        .clamped()
        .sharpness
    };
    assert_eq!(c(f32::NAN), 0.0);
    assert_eq!(c(-0.5), 0.0);
    assert_eq!(c(f32::NEG_INFINITY), 0.0);
    assert_eq!(c(1.5), 1.0);
    assert_eq!(c(f32::INFINITY), 1.0);
    assert_eq!(c(0.6), 0.6);
}

// ---- naga (requirement 5) ---------------------------------------------------

/// Requirement 5: `post_upscale` is registered, validates, and translates to
/// SPIR-V, MSL, HLSL and GLSL ES 3.00 (WebGL) for every entry point; it has
/// no storage bindings, no textureGather, no derivatives and fragment /
/// vertex stages only.
#[test]
fn upscale_shader_validates_for_every_backend() {
    use naga::back::{glsl, hlsl, msl, spv};
    use naga::valid::{Capabilities, ValidationFlags, Validator};
    let src = super::super::shader_sources()
        .iter()
        .find(|(n, _)| *n == "post_upscale")
        .expect("post_upscale registered")
        .1;
    assert_eq!(src, UPSCALE_SOURCE);
    let module =
        naga::front::wgsl::parse_str(src).unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
    let info = Validator::new(ValidationFlags::all(), Capabilities::empty())
        .validate(&module)
        .unwrap_or_else(|e| panic!("{}", e.emit_to_string(src)));
    let words = spv::write_vec(&module, &info, &spv::Options::default(), None).unwrap();
    assert_eq!(words[0], 0x0723_0203);
    msl::write_string(
        &module,
        &info,
        &msl::Options::default(),
        &msl::PipelineOptions::default(),
    )
    .unwrap();
    let mut hl = String::new();
    hlsl::Writer::new(
        &mut hl,
        &hlsl::Options::default(),
        &hlsl::PipelineOptions::default(),
    )
    .write(&module, &info, None)
    .unwrap();
    for (_, v) in module.global_variables.iter() {
        assert!(!matches!(v.space, naga::AddressSpace::Storage { .. }));
        assert!(!matches!(
            module.types[v.ty].inner,
            naga::TypeInner::Image {
                class: naga::ImageClass::Storage { .. },
                ..
            }
        ));
    }
    let names: Vec<_> = module
        .entry_points
        .iter()
        .map(|e| e.name.as_str())
        .collect();
    assert_eq!(
        names,
        [
            "vs_fullscreen",
            "fs_resample_mid",
            "fs_resample_out",
            "fs_sharpen"
        ]
    );
    let gles = glsl::Options {
        version: glsl::Version::Embedded {
            version: 300,
            is_webgl: true,
        },
        ..Default::default()
    };
    let functions = module
        .functions
        .iter()
        .map(|(_, f)| f)
        .chain(module.entry_points.iter().map(|e| &e.function));
    for f in functions {
        for (_, e) in f.expressions.iter() {
            assert!(
                !matches!(
                    e,
                    naga::Expression::ImageSample {
                        gather: Some(_),
                        ..
                    }
                ),
                "textureGather"
            );
            assert!(
                !matches!(e, naga::Expression::Derivative { .. }),
                "derivative"
            );
        }
    }
    for ep in &module.entry_points {
        assert!(matches!(
            ep.stage,
            naga::ShaderStage::Vertex | naga::ShaderStage::Fragment
        ));
        let mut code = String::new();
        glsl::Writer::new(
            &mut code,
            &module,
            &info,
            &gles,
            &glsl::PipelineOptions {
                shader_stage: ep.stage,
                entry_point: ep.name.clone(),
                multiview: None,
            },
            Default::default(),
        )
        .and_then(|mut w| w.write())
        .unwrap_or_else(|e| panic!("{}: {e}", ep.name));
        assert!(code.starts_with("#version 300 es"));
    }
    // The browser inventory carries it on both paths.
    for webgl in [false, true] {
        assert!(
            crate::gpu::app_shaders(webgl)
                .iter()
                .any(|(n, s)| *n == "post_upscale" && s.as_ref() == UPSCALE_SOURCE)
        );
    }
}

/// Plan rules (requirement 2): pass-through at equal sizes, Bilinear never
/// adds passes, the HDR readback never resamples, sharpness 0 skips the
/// sharpen pass.
#[test]
fn plan_counts_passes() {
    let plan = |cfg: UpscaleConfig, scene, out, hdr| plan(&cfg, scene, out, hdr);
    let edge = UpscaleConfig::default();
    let flat = UpscaleConfig {
        sharpness: 0.0,
        ..edge
    };
    let bilinear = UpscaleConfig {
        upscaler: Upscaler::Bilinear,
        ..edge
    };
    assert_eq!(plan(edge, (32, 32), Some((32, 32)), false), None);
    assert_eq!(plan(edge, (32, 32), None, false), None);
    assert_eq!(plan(edge, (32, 32), Some((64, 64)), true), None);
    assert_eq!(plan(bilinear, (32, 32), Some((64, 64)), false), None);
    assert_eq!(
        plan(edge, (32, 32), Some((64, 64)), false).map(|p| p.passes()),
        Some(2)
    );
    assert_eq!(
        plan(flat, (32, 32), Some((64, 64)), false).map(|p| p.passes()),
        Some(1)
    );
}

#[cfg(all(feature = "gpu-tests", not(target_arch = "wasm32")))]
mod gpu;
