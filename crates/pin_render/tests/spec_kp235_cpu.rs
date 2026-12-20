//! #532 KP-235 independent spec tests, item 1: the quality presets
//! (GPU-free). Written from the unit's brief alone (black box).
//!
//! Requirements covered (each test's doc comment names its own):
//! "Preset monotonicity", the named presets Minimum..Ultra plus Custom,
//! their stated values ("Medium and High keep today's values"), Minimum's
//! "Measured: >=67 %" shading scale with the edge-adaptive upscaler,
//! `QualitySettings::sanitized`, `RenderQuality::matching` ("changing any
//! one switches to Custom") and "MSAA fallback with reason"
//! (`resolved`).

use pin_render::pbr::{ShadowFilter, ShadowSettings};
use pin_render::post::{
    AaCapabilities, AaMode, QualitySettings, RenderQuality, ResolvedQuality, ToneMap,
    UpscaleConfig, Upscaler, render_scale_percent, scene_size,
};
use proptest::prelude::*;

const NAMED: [RenderQuality; 5] = [
    RenderQuality::Minimum,
    RenderQuality::Low,
    RenderQuality::Medium,
    RenderQuality::High,
    RenderQuality::Ultra,
];

fn aa_rank(m: AaMode) -> usize {
    AaMode::ALL.iter().position(|x| *x == m).unwrap()
}

fn filter_rank(f: ShadowFilter) -> u8 {
    match f {
        ShadowFilter::Hard => 0,
        ShadowFilter::Pcf3x3 => 1,
        ShadowFilter::Pcf5x5 => 2,
    }
}

/// Every monotonic field of the brief (item 1 b), as an ordered number,
/// with its name.
fn monotonic_fields(s: &QualitySettings) -> Vec<(&'static str, f64)> {
    let b = |v: bool| f64::from(u8::from(v));
    vec![
        ("render_scale", f64::from(s.render_scale)),
        ("aa rank", aa_rank(s.post.aa) as f64),
        ("shadows.enabled", b(s.shadows.enabled)),
        ("shadows.filter", f64::from(filter_rank(s.shadows.filter))),
        ("shadows.map_size", f64::from(s.shadows.map_size)),
        ("shadows.contact_shadows", b(s.shadows.contact_shadows)),
        ("bloom.enabled", b(s.post.bloom.enabled)),
        ("bloom.max_levels", f64::from(s.post.bloom.max_levels)),
        ("motion_blur.enabled", b(s.post.motion_blur.enabled)),
        ("motion_blur.samples", f64::from(s.post.motion_blur.samples)),
        ("probe_captures", b(s.probe_captures)),
        ("ray_query", b(s.ray_query)),
        ("texture_cap", f64::from(s.texture_cap)),
        ("display_cap", f64::from(s.display_cap)),
        ("anisotropy", f64::from(s.anisotropy)),
        ("trail_max_length_ms", f64::from(s.trail_max_length_ms)),
    ]
}

fn assert_not_lower(lo: RenderQuality, hi: RenderQuality) {
    let (a, b) = (lo.settings(), hi.settings());
    for ((name, x), (_, y)) in monotonic_fields(&a).into_iter().zip(monotonic_fields(&b)) {
        assert!(
            y >= x,
            "{hi:?} lowers {name} below {lo:?}: {y} < {x}\n{lo:?}: {a:#?}\n{hi:?}: {b:#?}"
        );
    }
}

/// Quality presets: at least five named presets plus Custom; `ALL` is
/// exactly Minimum, Low, Medium, High, Ultra in increasing order; slots
/// 0..4 and 5 for Custom; `SLOTS == 6`; labels and config names; Default
/// is Medium; serde and `Copy` are derived.
#[test]
fn kp235_presets_names_slots_and_default() {
    assert_eq!(RenderQuality::ALL, NAMED);
    assert_eq!(RenderQuality::SLOTS, 6);
    for (i, q) in RenderQuality::ALL.into_iter().enumerate() {
        assert_eq!(q.slot(), i, "{q:?}");
    }
    let custom = RenderQuality::Custom(RenderQuality::Medium.settings());
    assert_eq!(custom.slot(), 5);
    let labels: Vec<_> = RenderQuality::ALL.iter().map(|q| q.label()).collect();
    assert_eq!(labels, ["Minimum", "Low", "Medium", "High", "Ultra"]);
    assert_eq!(custom.label(), "Custom");
    let names: Vec<_> = RenderQuality::ALL.iter().map(|q| q.config_name()).collect();
    assert_eq!(names, ["minimum", "low", "medium", "high", "ultra"]);
    assert_eq!(custom.config_name(), "custom");
    assert_eq!(RenderQuality::default(), RenderQuality::Medium);
    fn traits<T: Copy + Clone + std::fmt::Debug + PartialEq>() {}
    fn serde_traits<T: serde::Serialize + for<'de> serde::Deserialize<'de>>() {}
    traits::<RenderQuality>();
    traits::<QualitySettings>();
    serde_traits::<RenderQuality>();
}

/// Preset monotonicity (acceptance criterion "Preset monotonicity unit
/// test"): each higher preset never lowers any individual setting, adjacent
/// presets differ in at least one field, and every preset uses the default
/// upscaler settings.
#[test]
fn kp235_preset_monotonicity() {
    for pair in RenderQuality::ALL.windows(2) {
        assert_not_lower(pair[0], pair[1]);
        assert_ne!(
            pair[0].settings(),
            pair[1].settings(),
            "{:?} and {:?} are identical",
            pair[0],
            pair[1]
        );
    }
    // Transitively over every pair as well.
    for (i, lo) in RenderQuality::ALL.into_iter().enumerate() {
        for hi in RenderQuality::ALL.into_iter().skip(i + 1) {
            assert_not_lower(lo, hi);
        }
    }
    for q in RenderQuality::ALL {
        assert_eq!(q.settings().upscale, UpscaleConfig::default(), "{q:?}");
    }
}

/// Medium and High keep today's values (item 1 c, exact values).
#[test]
fn kp235_medium_and_high_exact_values() {
    let m = RenderQuality::Medium.settings();
    assert_eq!(m.render_scale, 1.0);
    assert_eq!(m.post.aa, AaMode::Off);
    assert!(m.post.bloom.enabled);
    assert_eq!(m.post.bloom.max_levels, 4);
    assert!(m.post.motion_blur.enabled);
    assert_eq!(m.post.motion_blur.samples, 8);
    assert_eq!(m.post.motion_blur.shutter_s, 1.0 / 500.0);
    assert!(m.shadows.enabled);
    assert_eq!(m.shadows.map_size, 1024);
    assert_eq!(m.shadows.filter, ShadowFilter::Pcf3x3);
    assert!(m.shadows.contact_shadows);
    assert!(m.probe_captures);
    assert_eq!(m.texture_cap, 2048);
    assert_eq!(m.display_cap, 512);
    assert_eq!(m.anisotropy, 1);
    assert!(!m.ray_query);

    let h = RenderQuality::High.settings();
    assert_eq!(h.render_scale, 1.0);
    assert_eq!(h.post.aa, AaMode::Msaa4);
    assert!(h.post.bloom.enabled);
    assert_eq!(h.post.bloom.max_levels, 6);
    assert!(h.post.motion_blur.enabled);
    assert_eq!(h.post.motion_blur.samples, 16);
    assert_eq!(h.post.motion_blur.shutter_s, 1.0 / 500.0);
    assert!(h.shadows.enabled);
    assert_eq!(h.shadows.map_size, 2048);
    assert_eq!(h.shadows.filter, ShadowFilter::Pcf5x5);
    assert!(h.shadows.contact_shadows);
    assert_eq!(h.texture_cap, 4096);
    assert_eq!(h.display_cap, 1024);
    assert!(h.probe_captures);
    assert_eq!(h.anisotropy, 1);
    assert!(!h.ray_query);
}

/// Ultra's stated values (item 1 c), and ray_query is false in every named
/// preset (final decision: ray query is data only).
#[test]
fn kp235_ultra_exact_values() {
    let u = RenderQuality::Ultra.settings();
    assert_eq!(u.render_scale, 1.25);
    assert_eq!(u.post.aa, AaMode::Msaa8);
    assert!(u.shadows.enabled);
    assert_eq!(u.shadows.map_size, 4096);
    assert_eq!(u.shadows.filter, ShadowFilter::Pcf5x5);
    assert_eq!(u.texture_cap, 8192);
    assert_eq!(u.display_cap, 2048);
    assert_eq!(u.anisotropy, 16);
    assert_eq!(u.post.bloom.max_levels, 6);
    assert_eq!(u.post.motion_blur.samples, 16);
    assert!(u.probe_captures);
    for q in RenderQuality::ALL {
        assert!(!q.settings().ray_query, "{q:?}");
    }
}

/// Minimum target / Measured: Minimum shades at 67..=75 % (decided 70 %)
/// with the edge-adaptive upscaler, so at 1920x1080 each scene side is at
/// least 67 % of the output side.
#[test]
fn kp235_minimum_shading_scale() {
    let m = RenderQuality::Minimum.settings();
    let pct = render_scale_percent(m.render_scale);
    println!("[kp235] Minimum render scale {pct} %");
    assert!((67..=75).contains(&pct), "Minimum scale {pct} %");
    assert_eq!(m.upscale.upscaler, Upscaler::EdgeAdaptive);
    let (w, h) = scene_size((1920, 1080), m.render_scale);
    assert!(
        f64::from(w) >= 0.67 * 1920.0 && f64::from(h) >= 0.67 * 1080.0,
        "Minimum shades {w}x{h} for 1920x1080"
    );
    assert!(w < 1920 && h < 1080, "Minimum must actually scale: {w}x{h}");
    // Every preset's settings are already sanitized.
    for q in RenderQuality::ALL {
        assert_eq!(q.settings(), q.settings().sanitized(), "{q:?}");
    }
}

/// Preset monotonicity: Low sits between Minimum and Medium on every
/// monotonic field.
#[test]
fn kp235_low_between_minimum_and_medium() {
    let lo = monotonic_fields(&RenderQuality::Minimum.settings());
    let mid = monotonic_fields(&RenderQuality::Low.settings());
    let hi = monotonic_fields(&RenderQuality::Medium.settings());
    for ((name, a), ((_, b), (_, c))) in lo.into_iter().zip(mid.into_iter().zip(hi)) {
        assert!(a <= b && b <= c, "{name}: Minimum {a}, Low {b}, Medium {c}");
    }
}

// ------------------------------------------------------------ sanitized

fn any_f32() -> impl Strategy<Value = f32> {
    prop_oneof![
        3 => any::<f32>(),
        1 => Just(f32::NAN),
        1 => Just(f32::INFINITY),
        1 => Just(f32::NEG_INFINITY),
        1 => Just(0.0f32),
        1 => Just(-0.0f32),
        1 => Just(1e30f32),
        1 => Just(-1e30f32),
        2 => -4.0f32..4.0,
    ]
}

fn any_u32() -> impl Strategy<Value = u32> {
    prop_oneof![
        2 => any::<u32>(),
        1 => Just(0u32),
        1 => Just(u32::MAX),
        3 => 0u32..20_000,
    ]
}

fn any_aa() -> impl Strategy<Value = AaMode> {
    proptest::sample::select(AaMode::ALL.to_vec())
}

fn any_filter() -> impl Strategy<Value = ShadowFilter> {
    proptest::sample::select(vec![
        ShadowFilter::Hard,
        ShadowFilter::Pcf3x3,
        ShadowFilter::Pcf5x5,
    ])
}

/// Arbitrary settings, built by overwriting every public field of the
/// Medium preset (so the test does not depend on field order).
fn any_settings() -> impl Strategy<Value = QualitySettings> {
    let post = (
        any_f32(),
        (
            any::<bool>(),
            any_f32(),
            any_f32(),
            any_f32(),
            any_f32(),
            any_f32(),
            any_u32(),
        ),
        any::<bool>(),
        (any::<bool>(), any_f32(), any_u32(), any_f32()),
        any_aa(),
    );
    let shadows = (
        any::<bool>(),
        any_u32(),
        any_filter(),
        any_f32(),
        any_f32(),
        any::<bool>(),
        any_f32(),
    );
    let rest = (
        any::<bool>(),
        any_u32(),
        any_u32(),
        any_f32(),
        any::<bool>(),
        any_f32(),
        any_u32(),
        any::<bool>(),
        any_u32(),
    );
    (post, shadows, rest).prop_map(|(p, sh, r)| {
        let mut s = RenderQuality::Medium.settings();
        s.post.exposure = p.0;
        s.post.bloom.enabled = p.1.0;
        s.post.bloom.threshold = p.1.1;
        s.post.bloom.knee = p.1.2;
        s.post.bloom.intensity = p.1.3;
        s.post.bloom.radius = p.1.4;
        s.post.bloom.firefly_clamp = p.1.5;
        s.post.bloom.max_levels = p.1.6;
        s.post.tone_map = if p.2 {
            ToneMap::AcesFilm
        } else {
            ToneMap::Linear
        };
        s.post.motion_blur.enabled = p.3.0;
        s.post.motion_blur.shutter_s = p.3.1;
        s.post.motion_blur.samples = p.3.2;
        s.post.motion_blur.max_length_px = p.3.3;
        s.post.aa = p.4;
        s.shadows = ShadowSettings {
            enabled: sh.0,
            map_size: sh.1,
            filter: sh.2,
            depth_bias: sh.3,
            normal_bias: sh.4,
            contact_shadows: sh.5,
            contact_strength: sh.6,
        };
        s.probe_captures = r.0;
        s.texture_cap = r.1;
        s.display_cap = r.2;
        s.render_scale = r.3;
        s.upscale = UpscaleConfig {
            upscaler: if r.4 {
                Upscaler::EdgeAdaptive
            } else {
                Upscaler::Bilinear
            },
            sharpness: r.5,
        };
        s.anisotropy = r.6;
        s.ray_query = r.7;
        s.trail_max_length_ms = r.8;
        s
    })
}

/// Every float of the settings, with its name.
fn floats(s: &QualitySettings) -> Vec<(&'static str, f32)> {
    vec![
        ("exposure", s.post.exposure),
        ("bloom.threshold", s.post.bloom.threshold),
        ("bloom.knee", s.post.bloom.knee),
        ("bloom.intensity", s.post.bloom.intensity),
        ("bloom.radius", s.post.bloom.radius),
        ("bloom.firefly_clamp", s.post.bloom.firefly_clamp),
        ("motion_blur.shutter_s", s.post.motion_blur.shutter_s),
        (
            "motion_blur.max_length_px",
            s.post.motion_blur.max_length_px,
        ),
        ("shadows.depth_bias", s.shadows.depth_bias),
        ("shadows.normal_bias", s.shadows.normal_bias),
        ("shadows.contact_strength", s.shadows.contact_strength),
        ("render_scale", s.render_scale),
        ("upscale.sharpness", s.upscale.sharpness),
    ]
}

/// The post-chain floats, for which only the "non-finite → Medium's value"
/// rule applies (no competing clamp rule in the brief).
fn post_floats(s: &QualitySettings) -> [f32; 8] {
    [
        s.post.exposure,
        s.post.bloom.threshold,
        s.post.bloom.knee,
        s.post.bloom.intensity,
        s.post.bloom.radius,
        s.post.bloom.firefly_clamp,
        s.post.motion_blur.shutter_s,
        s.post.motion_blur.max_length_px,
    ]
}

fn snap_aniso(a: u32) -> u32 {
    [16u32, 8, 4, 2, 1]
        .into_iter()
        .find(|l| *l <= a)
        .unwrap_or(1)
}

/// The brief's `sanitized` contract for one input.
fn check_sanitized(orig: &QualitySettings) -> Result<(), TestCaseError> {
    let s = orig.sanitized();
    let medium = RenderQuality::Medium.settings();
    // Idempotent.
    prop_assert_eq!(s.sanitized(), s);
    // Every float finite.
    for (name, v) in floats(&s) {
        prop_assert!(v.is_finite(), "{} = {} not finite", name, v);
    }
    // Render scale: render_scale_percent / 100 (NaN → 1.0).
    let pct = render_scale_percent(orig.render_scale);
    prop_assert_eq!(s.render_scale, pct as f32 / 100.0);
    if orig.render_scale.is_nan() {
        prop_assert_eq!(s.render_scale, 1.0);
    }
    // Anisotropy snapped down to 1, 2, 4, 8, 16.
    prop_assert_eq!(s.anisotropy, snap_aniso(orig.anisotropy));
    // Shadows clamped: map 256..=8192, a power of two.
    prop_assert!((256..=8192).contains(&s.shadows.map_size));
    prop_assert!(s.shadows.map_size.is_power_of_two());
    prop_assert_eq!(s.shadows.map_size, orig.shadows.effective_map_size());
    prop_assert!(s.shadows.depth_bias >= 0.0 && s.shadows.normal_bias >= 0.0);
    prop_assert!((0.0..=1.0).contains(&s.shadows.contact_strength));
    // Finite shadow floats: exactly the shadow module's clamp.
    let finite_shadows = [
        orig.shadows.depth_bias,
        orig.shadows.normal_bias,
        orig.shadows.contact_strength,
    ]
    .iter()
    .all(|v| v.is_finite());
    if finite_shadows {
        prop_assert_eq!(s.shadows, orig.shadows.clamped());
    }
    prop_assert_eq!(s.shadows.enabled, orig.shadows.enabled);
    prop_assert_eq!(s.shadows.filter, orig.shadows.filter);
    prop_assert_eq!(s.shadows.contact_shadows, orig.shadows.contact_shadows);
    // Integer clamps.
    prop_assert_eq!(
        s.post.motion_blur.samples,
        orig.post.motion_blur.samples.clamp(1, 64)
    );
    prop_assert_eq!(
        s.post.bloom.max_levels,
        orig.post.bloom.max_levels.clamp(1, 8)
    );
    prop_assert_eq!(s.texture_cap, orig.texture_cap.clamp(64, 16384));
    prop_assert_eq!(s.display_cap, orig.display_cap.clamp(64, 16384));
    prop_assert_eq!(
        s.trail_max_length_ms,
        orig.trail_max_length_ms.clamp(50, 1000)
    );
    // Sharpness clamped to 0..=1.
    prop_assert!((0.0..=1.0).contains(&s.upscale.sharpness));
    if orig.upscale.sharpness.is_finite() {
        prop_assert_eq!(s.upscale.sharpness, orig.upscale.sharpness.clamp(0.0, 1.0));
    }
    prop_assert_eq!(s.upscale.upscaler, orig.upscale.upscaler);
    // Non-finite post floats take the Medium preset's value.
    for ((o, v), m) in post_floats(orig)
        .into_iter()
        .zip(post_floats(&s))
        .zip(post_floats(&medium))
    {
        if !o.is_finite() {
            prop_assert_eq!(v, m);
        }
    }
    // Bools and enums the brief does not mention are kept.
    prop_assert_eq!(s.post.bloom.enabled, orig.post.bloom.enabled);
    prop_assert_eq!(s.post.motion_blur.enabled, orig.post.motion_blur.enabled);
    prop_assert_eq!(s.post.tone_map, orig.post.tone_map);
    prop_assert_eq!(s.post.aa, orig.post.aa);
    prop_assert_eq!(s.probe_captures, orig.probe_captures);
    // ray_query only with probe captures.
    prop_assert_eq!(s.ray_query, orig.ray_query && orig.probe_captures);
    // Custom(s).settings() is s.sanitized().
    prop_assert_eq!(RenderQuality::Custom(*orig).settings(), s);
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Custom quality settings / `sanitized`: idempotent and range-correct
    /// over arbitrary settings (NaN, infinities, zero, huge values), and
    /// `Custom(s).settings() == s.sanitized()`.
    #[test]
    fn kp235_sanitized_property(s in any_settings()) {
        check_sanitized(&s)?;
    }
}

/// `sanitized` on hand-picked extremes (zero, huge, NaN everywhere).
#[test]
fn kp235_sanitized_extremes() {
    let mut z = RenderQuality::Medium.settings();
    z.render_scale = f32::NAN;
    z.anisotropy = 0;
    z.texture_cap = 0;
    z.display_cap = u32::MAX;
    z.trail_max_length_ms = 0;
    z.post.motion_blur.samples = 0;
    z.post.bloom.max_levels = u32::MAX;
    z.shadows.map_size = 0;
    z.upscale.sharpness = f32::NAN;
    z.post.exposure = f32::INFINITY;
    z.probe_captures = false;
    z.ray_query = true;
    check_sanitized(&z).unwrap();
    let s = z.sanitized();
    assert_eq!(s.render_scale, 1.0);
    assert_eq!(s.anisotropy, 1);
    assert_eq!(s.texture_cap, 64);
    assert_eq!(s.display_cap, 16384);
    assert_eq!(s.trail_max_length_ms, 50);
    assert_eq!(s.post.motion_blur.samples, 1);
    assert_eq!(s.post.bloom.max_levels, 8);
    assert_eq!(s.shadows.map_size, 256);
    assert_eq!(
        s.post.exposure,
        RenderQuality::Medium.settings().post.exposure
    );
    assert!(!s.ray_query);
    let mut big = RenderQuality::High.settings();
    big.render_scale = 1e30;
    big.anisotropy = 1000;
    big.shadows.map_size = 100_000;
    check_sanitized(&big).unwrap();
    let b = big.sanitized();
    assert_eq!(b.render_scale, 2.0);
    assert_eq!(b.anisotropy, 16);
    assert_eq!(b.shadows.map_size, 8192);
}

// ------------------------------------------------------------- matching

/// Candidate single-field changes: (field name, mutation).
type Change = (&'static str, fn(&mut QualitySettings));

fn single_field_changes() -> Vec<Change> {
    vec![
        ("post.exposure", |s| s.post.exposure += 0.125),
        ("post.bloom.enabled", |s| {
            s.post.bloom.enabled = !s.post.bloom.enabled
        }),
        ("post.bloom.threshold", |s| s.post.bloom.threshold += 0.25),
        ("post.bloom.knee", |s| s.post.bloom.knee += 0.125),
        ("post.bloom.intensity", |s| s.post.bloom.intensity *= 0.5),
        ("post.bloom.radius", |s| s.post.bloom.radius *= 0.5),
        ("post.bloom.firefly_clamp", |s| {
            s.post.bloom.firefly_clamp += 1.0
        }),
        ("post.bloom.max_levels", |s| {
            s.post.bloom.max_levels = if s.post.bloom.max_levels == 7 { 5 } else { 7 }
        }),
        ("post.tone_map", |s| {
            s.post.tone_map = match s.post.tone_map {
                ToneMap::AcesFilm => ToneMap::Linear,
                ToneMap::Linear => ToneMap::AcesFilm,
            }
        }),
        ("post.motion_blur.enabled", |s| {
            s.post.motion_blur.enabled = !s.post.motion_blur.enabled
        }),
        ("post.motion_blur.shutter_s", |s| {
            s.post.motion_blur.shutter_s *= 2.0
        }),
        ("post.motion_blur.samples", |s| {
            s.post.motion_blur.samples = if s.post.motion_blur.samples == 33 {
                31
            } else {
                33
            }
        }),
        ("post.motion_blur.max_length_px", |s| {
            s.post.motion_blur.max_length_px += 3.0
        }),
        ("post.aa", |s| {
            s.post.aa = if s.post.aa == AaMode::Msaa2 {
                AaMode::PostAa
            } else {
                AaMode::Msaa2
            }
        }),
        ("shadows.enabled", |s| {
            s.shadows.enabled = !s.shadows.enabled
        }),
        ("shadows.map_size", |s| {
            s.shadows.map_size = if s.shadows.map_size == 512 { 256 } else { 512 }
        }),
        ("shadows.filter", |s| {
            s.shadows.filter = if s.shadows.filter == ShadowFilter::Hard {
                ShadowFilter::Pcf5x5
            } else {
                ShadowFilter::Hard
            }
        }),
        ("shadows.depth_bias", |s| s.shadows.depth_bias += 0.001),
        ("shadows.normal_bias", |s| s.shadows.normal_bias += 0.001),
        ("shadows.contact_shadows", |s| {
            s.shadows.contact_shadows = !s.shadows.contact_shadows
        }),
        ("shadows.contact_strength", |s| {
            s.shadows.contact_strength *= 0.5
        }),
        ("probe_captures", |s| {
            s.probe_captures = !s.probe_captures;
            // ray_query is false in every preset, so this stays valid.
        }),
        ("texture_cap", |s| s.texture_cap = 3000),
        ("display_cap", |s| s.display_cap = 700),
        ("render_scale", |s| {
            s.render_scale = if s.render_scale == 0.85 { 0.9 } else { 0.85 }
        }),
        ("upscale.upscaler", |s| {
            s.upscale.upscaler = match s.upscale.upscaler {
                Upscaler::Bilinear => Upscaler::EdgeAdaptive,
                Upscaler::EdgeAdaptive => Upscaler::Bilinear,
            }
        }),
        ("upscale.sharpness", |s| {
            s.upscale.sharpness = if s.upscale.sharpness == 0.5 {
                0.75
            } else {
                0.5
            }
        }),
        ("anisotropy", |s| {
            s.anisotropy = if s.anisotropy == 2 { 4 } else { 2 }
        }),
        ("ray_query", |s| s.ray_query = !s.ray_query),
        ("trail_max_length_ms", |s| s.trail_max_length_ms = 777),
    ]
}

/// Custom quality settings: `matching(p.settings()) == p` for every named
/// preset, and changing any single field of a preset's settings switches to
/// `Custom(changed)` whose `settings()` is the changed value ("changing any
/// one switches to Custom").
#[test]
fn kp235_matching_and_single_field_changes() {
    for p in RenderQuality::ALL {
        assert_eq!(RenderQuality::matching(p.settings()), p, "{p:?}");
    }
    let presets: Vec<QualitySettings> = RenderQuality::ALL.iter().map(|q| q.settings()).collect();
    for p in RenderQuality::ALL {
        for (name, change) in single_field_changes() {
            if name == "ray_query" && !p.settings().probe_captures {
                // Ray query needs probe captures: not a single-field change
                // for a preset without them.
                continue;
            }
            let mut c = p.settings();
            change(&mut c);
            assert_ne!(c, p.settings(), "{p:?} {name}: change is a no-op");
            assert_eq!(
                c,
                c.sanitized(),
                "{p:?} {name}: change is not a valid setting"
            );
            assert!(
                !presets.contains(&c),
                "{p:?} {name}: the changed value is another named preset"
            );
            let m = RenderQuality::matching(c);
            assert_eq!(m, RenderQuality::Custom(c), "{p:?} {name}");
            assert_eq!(m.settings(), c, "{p:?} {name}");
            assert_eq!(m.slot(), 5);
            assert_eq!(m.label(), "Custom");
        }
    }
}

// ------------------------------------------------------------- resolved

/// Everything of `r` except the AA mode equals `want` (and `settings.post.aa
/// == aa.mode`).
fn assert_resolved_rest(r: &ResolvedQuality, want: QualitySettings, what: &str) {
    assert_eq!(r.settings.post.aa, r.aa.mode, "{what}: settings.post.aa");
    let mut expect = want;
    expect.post.aa = r.aa.mode;
    assert_eq!(r.settings, expect, "{what}: every other field");
}

/// MSAA fallback with reason: Ultra on an adapter with MSAA {1, 4} resolves
/// to MSAA 4x with a reason naming both modes; on {1, 2, 4, 8} exactly;
/// High on {1} falls back to Off with a reason; Minimum, Low and Medium
/// never carry a reason on {1, 4}.
#[test]
fn kp235_resolved_msaa_fallback_with_reason() {
    let c14 = AaCapabilities::from_sample_counts(&[1, 4]);
    let r = RenderQuality::Ultra.resolved(&c14);
    assert_eq!(r.aa.requested, AaMode::Msaa8);
    assert_eq!(r.aa.mode, AaMode::Msaa4);
    let reason = r.aa.reason.clone().expect("Ultra on {1,4} needs a reason");
    assert!(
        reason.contains("MSAA 8x") && reason.contains("MSAA 4x"),
        "reason: {reason}"
    );
    assert_resolved_rest(&r, RenderQuality::Ultra.settings(), "Ultra {1,4}");
    // The settings form gives the same answer.
    assert_eq!(RenderQuality::Ultra.settings().resolved(&c14), r);

    let all = AaCapabilities::from_sample_counts(&[1, 2, 4, 8]);
    let r = RenderQuality::Ultra.resolved(&all);
    assert_eq!(r.aa.mode, AaMode::Msaa8);
    assert_eq!(r.aa.reason, None);
    assert_eq!(r.settings, RenderQuality::Ultra.settings());

    let one = AaCapabilities::from_sample_counts(&[1]);
    let r = RenderQuality::High.resolved(&one);
    assert_eq!(r.aa.mode, AaMode::Off);
    assert!(r.aa.reason.is_some(), "High on {{1}} needs a reason");
    assert_resolved_rest(&r, RenderQuality::High.settings(), "High {1}");

    for q in [
        RenderQuality::Minimum,
        RenderQuality::Low,
        RenderQuality::Medium,
    ] {
        let r = q.resolved(&c14);
        assert_eq!(r.aa.reason, None, "{q:?}");
        assert_eq!(r.settings, q.settings(), "{q:?}");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// MSAA fallback with reason, property: for any settings and any
    /// adapter MSAA set, `resolved` applies a supported count, carries a
    /// reason exactly when the requested mode changed, and keeps every
    /// other field of `sanitized()`.
    #[test]
    fn kp235_resolved_property(
        s in any_settings(),
        counts in proptest::sample::subsequence(vec![2u32, 4, 8], 0..=3),
    ) {
        let mut all = vec![1u32];
        all.extend(counts);
        let caps = AaCapabilities::from_sample_counts(&all);
        let r = s.resolved(&caps);
        prop_assert!(caps.supports_samples(r.aa.mode.samples()));
        prop_assert_eq!(r.aa.reason.is_some(), r.aa.mode != r.aa.requested);
        prop_assert_eq!(r.settings.post.aa, r.aa.mode);
        let mut expect = s.sanitized();
        expect.post.aa = r.aa.mode;
        prop_assert_eq!(r.settings, expect);
        prop_assert_eq!(RenderQuality::Custom(s).resolved(&caps), r);
    }
}
