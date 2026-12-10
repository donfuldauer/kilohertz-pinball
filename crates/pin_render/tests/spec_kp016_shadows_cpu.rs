//! #96 KP-016 independent spec tests (CPU, no GPU): the pure helpers and the
//! public shape of the shadow API (REQ-VIS-004, docs/SPEC.md §7.4: "shadows
//! from the room key light and the GI onto the playfield (the ball casts a
//! visible contact shadow)").
//!
//! Written from the brief alone (black box). Contract under test:
//! - `ShadowSettings::OFF` / `Default`: enabled false, map_size 2048,
//!   `Pcf3x3`, depth_bias 0.0005, normal_bias 0.001, contact_shadows true,
//!   contact_strength 1.0.
//! - `clamped`: map_size into 256..=8192 rounded down to a power of two;
//!   depth_bias and normal_bias >= 0 (finite); contact_strength in 0..=1;
//!   a NaN field becomes the OFF value of that field.
//! - `effective_map_size()` equals the clamped map size.
//! - `MAX_SHADOW_SPHERES == 16`.

use pin_render::pbr::{KeyLight, MAX_SHADOW_SPHERES, ShadowFilter, ShadowSettings, ShadowSphere};
use proptest::prelude::*;

/// The map size `clamped` must produce for `v` (brief: clamp to
/// 256..=8192, then round down to a power of two).
fn expected_map_size(v: u32) -> u32 {
    let c = v.clamp(256, 8192);
    1u32 << (31 - c.leading_zeros())
}

/// REQ-VIS-004 (brief requirement 1): `ShadowSettings::default()` equals
/// `ShadowSettings::OFF`, and OFF has exactly the documented field values
/// with shadows disabled.
#[test]
fn req_vis_004_default_is_off_with_documented_values() {
    let off = ShadowSettings::OFF;
    assert_eq!(ShadowSettings::default(), off);
    assert!(!off.enabled, "OFF must be disabled");
    assert_eq!(off.map_size, 2048);
    assert_eq!(off.filter, ShadowFilter::Pcf3x3);
    assert_eq!(off.depth_bias, 0.0005);
    assert_eq!(off.normal_bias, 0.001);
    assert!(off.contact_shadows);
    assert_eq!(off.contact_strength, 1.0);
    // OFF is already in range: clamping it changes nothing.
    assert_eq!(off.clamped(), off);
    assert_eq!(off.effective_map_size(), 2048);
}

/// REQ-VIS-004 (brief requirement 2): exact map-size examples
/// (100 -> 256, 3000 -> 2048, 4096 -> 4096, 9000 -> 8192, 2047 -> 1024),
/// through both `clamped` and `effective_map_size`.
#[test]
fn req_vis_004_clamped_map_size_examples() {
    for (input, want) in [
        (100u32, 256u32),
        (3000, 2048),
        (4096, 4096),
        (9000, 8192),
        (2047, 1024),
        (0, 256),
        (256, 256),
        (8192, 8192),
        (u32::MAX, 8192),
    ] {
        let s = ShadowSettings {
            map_size: input,
            ..ShadowSettings::OFF
        };
        assert_eq!(s.clamped().map_size, want, "clamped map_size {input}");
        assert_eq!(s.effective_map_size(), want, "effective_map_size {input}");
    }
}

/// REQ-VIS-004 (brief requirement 2): every NaN field becomes the OFF value
/// of that field; infinities and negatives are clamped into range.
#[test]
fn req_vis_004_clamped_nan_and_infinite_fields() {
    let s = ShadowSettings {
        enabled: true,
        depth_bias: f32::NAN,
        normal_bias: f32::NAN,
        contact_strength: f32::NAN,
        ..ShadowSettings::OFF
    }
    .clamped();
    assert_eq!(s.depth_bias, ShadowSettings::OFF.depth_bias);
    assert_eq!(s.normal_bias, ShadowSettings::OFF.normal_bias);
    assert_eq!(s.contact_strength, ShadowSettings::OFF.contact_strength);
    assert!(s.enabled, "clamping must not touch `enabled`");

    let neg = ShadowSettings {
        depth_bias: -1.0,
        normal_bias: f32::NEG_INFINITY,
        contact_strength: -0.5,
        ..ShadowSettings::OFF
    }
    .clamped();
    assert_eq!(neg.depth_bias, 0.0);
    assert_eq!(neg.normal_bias, 0.0);
    assert_eq!(neg.contact_strength, 0.0);

    let big = ShadowSettings {
        depth_bias: f32::INFINITY,
        normal_bias: f32::INFINITY,
        contact_strength: f32::INFINITY,
        ..ShadowSettings::OFF
    }
    .clamped();
    assert!(big.depth_bias.is_finite() && big.depth_bias >= 0.0);
    assert!(big.normal_bias.is_finite() && big.normal_bias >= 0.0);
    assert_eq!(big.contact_strength, 1.0);
    assert_eq!(
        ShadowSettings {
            contact_strength: 7.0,
            ..ShadowSettings::OFF
        }
        .clamped()
        .contact_strength,
        1.0
    );
}

fn any_filter() -> impl Strategy<Value = ShadowFilter> {
    prop_oneof![
        Just(ShadowFilter::Hard),
        Just(ShadowFilter::Pcf3x3),
        Just(ShadowFilter::Pcf5x5),
    ]
}

/// A float strategy that hits NaN, the infinities, negatives, zero, tiny
/// and huge values often (plus fully arbitrary bit patterns).
fn any_f32() -> impl Strategy<Value = f32> {
    prop_oneof![
        proptest::num::f32::ANY,
        any::<u32>().prop_map(f32::from_bits),
        Just(f32::NAN),
        Just(f32::INFINITY),
        Just(f32::NEG_INFINITY),
        Just(0.0f32),
        Just(-0.0f32),
        -2.0f32..2.0,
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    /// REQ-VIS-004 (brief requirement 2): for arbitrary inputs, `clamped`
    /// yields map_size in 256..=8192 and a power of two (exactly the clamp
    /// then round-down value), finite non-negative biases, contact_strength
    /// in 0..=1, NaN -> OFF value, in-range finite values unchanged, other
    /// fields untouched; `clamped` is idempotent and `effective_map_size`
    /// equals the clamped map size.
    #[test]
    fn req_vis_004_clamped_ranges_hold_for_arbitrary_input(
        enabled in any::<bool>(),
        map_size in any::<u32>(),
        filter in any_filter(),
        depth_bias in any_f32(),
        normal_bias in any_f32(),
        contact_shadows in any::<bool>(),
        contact_strength in any_f32(),
    ) {
        let s = ShadowSettings {
            enabled,
            map_size,
            filter,
            depth_bias,
            normal_bias,
            contact_shadows,
            contact_strength,
        };
        let c = s.clamped();
        let off = ShadowSettings::OFF;

        prop_assert!((256..=8192).contains(&c.map_size), "map_size {}", c.map_size);
        prop_assert!(c.map_size.is_power_of_two(), "map_size {}", c.map_size);
        prop_assert_eq!(c.map_size, expected_map_size(map_size));
        prop_assert_eq!(s.effective_map_size(), c.map_size);
        prop_assert_eq!(c.effective_map_size(), c.map_size);

        for (name, input, out, off_v) in [
            ("depth_bias", depth_bias, c.depth_bias, off.depth_bias),
            ("normal_bias", normal_bias, c.normal_bias, off.normal_bias),
        ] {
            prop_assert!(out.is_finite() && out >= 0.0, "{} {} -> {}", name, input, out);
            if input.is_nan() {
                prop_assert_eq!(out, off_v, "{} NaN -> OFF value", name);
            } else if input.is_finite() && input >= 0.0 {
                prop_assert_eq!(out, input, "{} in range must be unchanged", name);
            } else if input < 0.0 {
                prop_assert_eq!(out, 0.0, "{} negative clamps to 0", name);
            }
        }

        prop_assert!(
            (0.0..=1.0).contains(&c.contact_strength),
            "contact_strength {} -> {}", contact_strength, c.contact_strength
        );
        if contact_strength.is_nan() {
            prop_assert_eq!(c.contact_strength, off.contact_strength);
        } else {
            prop_assert_eq!(c.contact_strength, contact_strength.clamp(0.0, 1.0));
        }

        prop_assert_eq!(c.enabled, enabled);
        prop_assert_eq!(c.filter, filter);
        prop_assert_eq!(c.contact_shadows, contact_shadows);

        // Idempotent.
        prop_assert_eq!(c.clamped(), c);
    }
}

/// REQ-VIS-004 (brief requirement 3): `MAX_SHADOW_SPHERES == 16` and the
/// public structs are constructible field by field (compile-time API check)
/// with the documented derives (Debug, Clone, Copy, PartialEq; Eq on the
/// filter).
#[test]
fn req_vis_004_public_api_shape() {
    assert_eq!(MAX_SHADOW_SPHERES, 16);

    let key = KeyLight {
        direction: [0.5, 0.0, -1.0],
        color: [1.0, 0.9, 0.8],
        irradiance: 3.0,
        center: [0.0, 0.0, 0.05],
        radius: 0.5,
    };
    let key2 = key; // Copy
    assert_eq!(key, key2);
    assert!(!format!("{key:?}").is_empty());

    let ball = ShadowSphere {
        center: [0.1, 0.2, 0.0135],
        radius: 0.0135,
    };
    let balls = [ball; MAX_SHADOW_SPHERES];
    assert_eq!(balls[15], ball);
    assert!(!format!("{ball:?}").is_empty());

    let s = ShadowSettings {
        enabled: true,
        map_size: 4096,
        filter: ShadowFilter::Pcf5x5,
        depth_bias: 0.001,
        normal_bias: 0.002,
        contact_shadows: false,
        contact_strength: 0.5,
    };
    let s2 = s;
    assert_eq!(s, s2);
    assert_eq!(s.clamped(), s, "in-range settings survive clamping");
    assert!(!format!("{s:?}").is_empty());

    fn assert_eq_trait<T: Eq + Copy + std::fmt::Debug>(_: T) {}
    assert_eq_trait(ShadowFilter::Hard);
    assert_ne!(ShadowFilter::Hard, ShadowFilter::Pcf3x3);
    assert_ne!(ShadowFilter::Pcf3x3, ShadowFilter::Pcf5x5);
}
