//! #94 KP-014 independent spec tests (CPU, GPU-free): the public shape of
//! `pin_render::pbr::MaterialTextureSet` (normal, metallic-roughness and
//! occlusion texture slots of the textured PBR material binding, REQ-VIS-004,
//! docs/SPEC.md §7) and a reference model of the tangent-space normal decode
//! the brief specifies, property-tested here and used as the oracle of the GPU
//! file `spec_kp014_material_textures_gpu.rs` (an identical copy lives there).
//!
//! Black-box: written from the brief alone, nothing here is taken from the
//! implementation.

use pin_render::pbr::{MaterialTextureSet, TextureImage, TextureWrap};
use proptest::prelude::*;

/// Reference decode of a normal-map texel (brief, SEMANTICS): x and y are
/// `clamp((b - 128) / 127, -1, 1) * scale`, z is `clamp((b - 128) / 127, 0, 1)`,
/// then normalised (length below 1e-6 gives (0, 0, 1)).
fn decode_normal(t: [u8; 4], scale: f64) -> [f64; 3] {
    let c = |b: u8| (f64::from(b) - 128.0) / 127.0;
    let x = c(t[0]).clamp(-1.0, 1.0) * scale;
    let y = c(t[1]).clamp(-1.0, 1.0) * scale;
    let z = c(t[2]).clamp(0.0, 1.0);
    let l = (x * x + y * y + z * z).sqrt();
    if l < 1e-6 {
        [0.0, 0.0, 1.0]
    } else {
        [x / l, y / l, z / l]
    }
}

/// The 8-bit texel of a normal tilted by `deg` toward +x (brief item 1).
fn tilt_texel(deg: f64) -> [u8; 4] {
    let s = deg.to_radians().sin();
    let c = deg.to_radians().cos();
    [
        (128.0 + 127.0 * s).round() as u8,
        128,
        (128.0 + 127.0 * c).round() as u8,
        255,
    ]
}

/// REQ-VIS-004 (API shape): `MaterialTextureSet::default()` has every image
/// `None`, `emissive_scale` 1, `normal_scale` 1 and `occlusion_strength` 1.
#[test]
fn req_vis_004_material_texture_set_default_values() {
    let d = MaterialTextureSet::default();
    assert!(d.base_color.is_none(), "base_color");
    assert!(d.emissive.is_none(), "emissive");
    assert!(d.normal.is_none(), "normal");
    assert!(d.metallic_roughness.is_none(), "metallic_roughness");
    assert!(d.occlusion.is_none(), "occlusion");
    assert_eq!(d.emissive_scale.to_bits(), 1.0f32.to_bits());
    assert_eq!(d.normal_scale.to_bits(), 1.0f32.to_bits());
    assert_eq!(d.occlusion_strength.to_bits(), 1.0f32.to_bits());
}

/// REQ-VIS-004 (API shape): every field is public and holds a `TextureImage`
/// or an `f32`; the set is `Copy + Clone + Debug`, and struct-update syntax
/// over `Default` keeps the defaults of the unnamed fields.
#[test]
fn req_vis_004_material_texture_set_shape() {
    let px = [128u8, 128, 255, 255];
    let img = TextureImage {
        width: 1,
        height: 1,
        rgba8: &px,
        wrap: TextureWrap::Repeat,
    };
    let full = MaterialTextureSet {
        base_color: Some(img),
        emissive: Some(img),
        emissive_scale: 2.0,
        normal: Some(img),
        normal_scale: 0.5,
        metallic_roughness: Some(img),
        occlusion: Some(img),
        occlusion_strength: 0.25,
    };
    let a = full; // Copy
    #[allow(clippy::clone_on_copy)]
    let b = full.clone();
    assert!(a.normal.is_some() && b.occlusion.is_some() && full.base_color.is_some());
    assert_eq!(a.normal.unwrap().rgba8, &px);
    assert_eq!(a.emissive_scale, 2.0);
    assert_eq!(a.normal_scale, 0.5);
    assert_eq!(a.occlusion_strength, 0.25);
    let dbg = format!("{full:?}");
    assert!(dbg.contains("MaterialTextureSet"), "{dbg}");

    let partial = MaterialTextureSet {
        normal: Some(img),
        ..MaterialTextureSet::default()
    };
    assert!(partial.normal.is_some());
    assert!(partial.base_color.is_none() && partial.metallic_roughness.is_none());
    assert_eq!(partial.normal_scale, 1.0);
    assert_eq!(partial.occlusion_strength, 1.0);
    assert_eq!(partial.emissive_scale, 1.0);
}

/// REQ-VIS-004 (normal decode model, fixed points): byte 128 is exactly 0,
/// 255 exactly 1, the identity texel (128, 128, 255) is +z, a zero-length
/// vector falls back to +z, and the 8-bit 30-degree texel of brief item 1
/// decodes within 1 degree of 30 degrees.
#[test]
fn req_vis_004_normal_decode_model_fixed_points() {
    assert_eq!(decode_normal([128, 128, 255, 255], 1.0), [0.0, 0.0, 1.0]);
    assert_eq!(decode_normal([128, 128, 128, 255], 1.0), [0.0, 0.0, 1.0]);
    assert_eq!(decode_normal([128, 128, 0, 255], 1.0), [0.0, 0.0, 1.0]);
    assert_eq!(decode_normal([255, 128, 128, 255], 1.0), [1.0, 0.0, 0.0]);
    assert_eq!(decode_normal([128, 255, 128, 255], 1.0), [0.0, 1.0, 0.0]);
    // Byte 0 decodes to -128/127, clamped to -1.
    assert_eq!(decode_normal([0, 128, 128, 255], 1.0), [-1.0, 0.0, 0.0]);
    // Scale 0 removes the tilt.
    assert_eq!(decode_normal([200, 17, 230, 255], 0.0), [0.0, 0.0, 1.0]);

    let t = tilt_texel(30.0);
    assert_eq!(t, [192, 128, 238, 255]);
    let n = decode_normal(t, 1.0);
    let deg = n[0].atan2(n[2]).to_degrees();
    assert!((deg - 30.0).abs() < 1.0, "decoded tilt {deg}");
    let m = tilt_texel(-30.0);
    assert_eq!(m, [65, 128, 238, 255]);
    let n = decode_normal(m, 1.0);
    let deg = n[0].atan2(n[2]).to_degrees();
    assert!((deg + 30.0).abs() < 1.0, "decoded tilt {deg}");
}

proptest! {
    /// REQ-VIS-004 (normal decode model): every texel and scale decodes to a
    /// finite unit vector with z >= 0.
    #[test]
    fn req_vis_004_normal_decode_is_unit(
        bx in any::<u8>(), by in any::<u8>(), bz in any::<u8>(), a in any::<u8>(),
        scale in 0.0f64..8.0,
    ) {
        let n = decode_normal([bx, by, bz, a], scale);
        let l = (n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt();
        prop_assert!(n.iter().all(|v| v.is_finite()));
        prop_assert!((l - 1.0).abs() < 1e-12, "{:?} len {}", n, l);
        prop_assert!(n[2] >= 0.0);
    }

    /// REQ-VIS-004 (normal decode model): byte 128 in x or y gives exactly 0
    /// in that component, for any other bytes and scale.
    #[test]
    fn req_vis_004_normal_decode_128_is_zero(
        b in any::<u8>(), bz in any::<u8>(), scale in 0.0f64..8.0,
    ) {
        prop_assert_eq!(decode_normal([128, b, bz, 255], scale)[0], 0.0);
        prop_assert_eq!(decode_normal([b, 128, bz, 255], scale)[1], 0.0);
    }

    /// REQ-VIS-004 (normal decode model): the decoded x (y) component is
    /// monotone non-decreasing in the x (y) byte, and mirrored bytes give
    /// mirrored components (128 +- k, for k <= 127).
    #[test]
    fn req_vis_004_normal_decode_monotone(
        b0 in any::<u8>(), b1 in any::<u8>(), other in any::<u8>(), bz in any::<u8>(),
        scale in 0.01f64..8.0,
    ) {
        let (lo, hi) = (b0.min(b1), b0.max(b1));
        prop_assert!(
            decode_normal([lo, other, bz, 255], scale)[0]
                <= decode_normal([hi, other, bz, 255], scale)[0]
        );
        prop_assert!(
            decode_normal([other, lo, bz, 255], scale)[1]
                <= decode_normal([other, hi, bz, 255], scale)[1]
        );
        let k = lo.min(127);
        let p = decode_normal([128 + k, other, bz, 255], scale);
        let m = decode_normal([128 - k, other, bz, 255], scale);
        prop_assert!((p[0] + m[0]).abs() < 1e-12 && (p[2] - m[2]).abs() < 1e-12);
    }

    /// REQ-VIS-004 (normal decode model): `normal_scale` multiplies the
    /// pre-normalisation x and y, so x/z and y/z scale exactly with it.
    #[test]
    fn req_vis_004_normal_decode_scale_is_linear_in_xy_over_z(
        bx in any::<u8>(), by in any::<u8>(), bz in 129u8..=255, scale in 0.0f64..8.0,
    ) {
        let one = decode_normal([bx, by, bz, 255], 1.0);
        let s = decode_normal([bx, by, bz, 255], scale);
        prop_assert!((s[0] / s[2] - scale * one[0] / one[2]).abs() < 1e-9);
        prop_assert!((s[1] / s[2] - scale * one[1] / one[2]).abs() < 1e-9);
    }
}
