//! GPU-free tests of the shadow maths (#96 KP-016, REQ-VIS-004).

use super::*;
use proptest::prelude::*;

fn finite_dir() -> impl Strategy<Value = [f32; 3]> {
    prop_oneof![
        // Arbitrary directions (rejecting near-zero ones below).
        prop::array::uniform3(-1.0f32..1.0),
        // Exactly vertical, both ways, and almost vertical.
        Just([0.0, 0.0, -1.0]),
        Just([0.0, 0.0, 1.0]),
        Just([1e-4, 0.0, -1.0]),
        Just([0.0, -0.1, -0.995]),
    ]
}

/// REQ-VIS-004: OFF is the documented default and `Default`.
#[test]
fn req_vis_004_off_values() {
    let off = ShadowSettings::OFF;
    assert!(!off.enabled);
    assert_eq!(off.map_size, 2048);
    assert_eq!(off.filter, ShadowFilter::Pcf3x3);
    assert_eq!(off.depth_bias, 0.0005);
    assert_eq!(off.normal_bias, 0.001);
    assert!(off.contact_shadows);
    assert_eq!(off.contact_strength, 1.0);
    assert_eq!(ShadowSettings::default(), off);
    assert_eq!(off.clamped(), off);
    assert!(!off.contact_active());
    let on = ShadowSettings {
        enabled: true,
        ..off
    };
    assert!(on.contact_active());
    assert!(
        !ShadowSettings {
            contact_shadows: false,
            ..on
        }
        .contact_active()
    );
}

/// REQ-VIS-004: NaN fields take their OFF values; ranges are applied.
#[test]
fn req_vis_004_clamped_nan_and_ranges() {
    let s = ShadowSettings {
        enabled: true,
        map_size: 3000,
        filter: ShadowFilter::Pcf5x5,
        depth_bias: f32::NAN,
        normal_bias: -1.0,
        contact_shadows: false,
        contact_strength: f32::NAN,
    }
    .clamped();
    assert_eq!(s.map_size, 2048);
    assert_eq!(s.depth_bias, ShadowSettings::OFF.depth_bias);
    assert_eq!(s.normal_bias, 0.0);
    assert_eq!(s.contact_strength, 1.0);
    assert!(s.enabled);
    assert!(!s.contact_shadows);
    assert_eq!(s.filter, ShadowFilter::Pcf5x5);
    let s = ShadowSettings {
        normal_bias: f32::NAN,
        depth_bias: f32::INFINITY,
        contact_strength: 7.0,
        map_size: 0,
        ..ShadowSettings::OFF
    }
    .clamped();
    assert_eq!(s.normal_bias, ShadowSettings::OFF.normal_bias);
    assert_eq!(s.depth_bias, f32::MAX);
    assert_eq!(s.contact_strength, 1.0);
    assert_eq!(s.map_size, 256);
    let s = ShadowSettings {
        map_size: u32::MAX,
        contact_strength: -2.0,
        ..ShadowSettings::OFF
    }
    .clamped();
    assert_eq!(s.map_size, 8192);
    assert_eq!(s.contact_strength, 0.0);
}

/// REQ-VIS-004: filter taps and PCF box weights.
#[test]
fn req_vis_004_pcf_weights_sum_to_one() {
    for (f, taps, radius) in [
        (ShadowFilter::Hard, 1, 0),
        (ShadowFilter::Pcf3x3, 9, 1),
        (ShadowFilter::Pcf5x5, 25, 2),
    ] {
        assert_eq!(f.taps(), taps);
        assert_eq!(f.kernel_radius(), radius);
        let w: Vec<f32> = pcf_weights(f).collect();
        assert_eq!(w.len(), taps as usize);
        assert!(w.iter().all(|&x| x == w[0]), "box weights");
        let sum: f32 = w.iter().sum();
        assert!((sum - 1.0).abs() < 1e-6, "{f:?}: {sum}");
    }
}

/// REQ-VIS-004: the KeyLight direction / radiance helpers.
#[test]
fn req_vis_004_key_light_helpers() {
    let mut k = KeyLight {
        direction: [0.0, 0.0, -2.0],
        color: [1.0, 0.5, -1.0],
        irradiance: 2.0,
        center: [0.0; 3],
        radius: 0.5,
    };
    assert_eq!(k.to_light(), Some([0.0, 0.0, 1.0]));
    assert_eq!(k.radiance(), [2.0, 1.0, 0.0]);
    k.irradiance = f32::NAN;
    assert_eq!(k.radiance(), [0.0; 3]);
    k.irradiance = f32::MAX;
    k.color = [f32::MAX, 1.0, 0.0];
    assert_eq!(k.radiance()[0], 0.0);
    for bad in [[0.0; 3], [f32::NAN, 0.0, -1.0], [f32::INFINITY, 0.0, 0.0]] {
        k.direction = bad;
        assert_eq!(k.to_light(), None);
        assert!(fit_light_frame(&k, None, 2048).is_none());
    }
    k.direction = [0.0, 0.0, -1.0];
    for bad_radius in [0.0, -1.0, f32::NAN, f32::INFINITY] {
        k.radius = bad_radius;
        assert!(fit_light_frame(&k, None, 2048).is_none());
    }
    k.radius = 0.5;
    k.center = [f32::NAN, 0.0, 0.0];
    assert!(fit_light_frame(&k, None, 2048).is_none());
    k.center = [0.0; 3];
    assert!(fit_light_frame(&k, Some(([0.0; 3], [f32::NAN, 0.0, 0.0])), 2048).is_none());
    let f = fit_light_frame(&k, None, 1000).unwrap();
    assert_eq!(f.texel_world, 1.0 / 512.0);
    let s = ShadowSphere {
        center: [0.0; 3],
        radius: 0.0,
    };
    assert!(!s.is_valid());
    assert!(
        ShadowSphere {
            center: [0.0; 3],
            radius: 0.01
        }
        .is_valid()
    );
}

/// REQ-VIS-004: the analytic sphere occlusion (CPU reference).
#[test]
fn req_vis_004_sphere_occlusion_reference() {
    let r = 0.0135;
    let ball = ShadowSphere {
        center: [0.0, 0.0, r],
        radius: r,
    };
    let up = [0.0, 0.0, 1.0];
    // Straight under the ball: full key occlusion, strong ambient term.
    assert_eq!(sphere_key_occlusion([0.0; 3], up, up, &ball), 1.0);
    assert!(sphere_ambient_occlusion([0.0; 3], up, &ball) > 0.9);
    // Above the centre: nothing (toward the light, and facing away).
    let above = [0.0, 0.0, 2.0 * r];
    assert_eq!(sphere_key_occlusion(above, up, up, &ball), 0.0);
    assert_eq!(sphere_ambient_occlusion(above, up, &ball), 0.0);
    assert_eq!(
        sphere_ambient_occlusion([r * 1.5, 0.0, r * 1.2], up, &ball),
        0.0
    );
    // On the sphere itself: no self shadow.
    let on = [r, 0.0, r];
    let out = [1.0, 0.0, 0.0];
    assert_eq!(sphere_key_occlusion(on, out, out, &ball), 0.0);
    assert_eq!(sphere_key_occlusion(on, out, [-1.0, 0.0, 0.0], &ball), 0.0);
    // A wall facing away from the ball is not shadowed by it.
    assert_eq!(
        sphere_key_occlusion([-2.0 * r, 0.0, r], [-1.0, 0.0, 0.0], [1.0, 0.0, 0.0], &ball),
        0.0
    );
    assert_eq!(sphere_ambient_occlusion(on, [1.0, 0.0, 0.0], &ball), 0.0);
    // Beyond the cutoff: exactly nothing.
    let far = [CONTACT_CUTOFF * r + 1e-4, 0.0, 0.0];
    assert_eq!(sphere_ambient_occlusion(far, up, &ball), 0.0);
    let (key, amb) = contact_visibility(far, up, Some(up), &[ball], 1.0);
    assert_eq!((key, amb), (1.0, 1.0));
    // A ball hovering 5 radii above the receiver: no darkening.
    let high = ShadowSphere {
        center: [0.0, 0.0, 5.0 * r],
        radius: r,
    };
    assert_eq!(
        contact_visibility([0.0; 3], up, Some(up), &[high], 1.0),
        (1.0, 1.0)
    );
    // Strength scales; no key light leaves only the ambient term.
    let (k1, a1) = contact_visibility([0.0; 3], up, Some(up), &[ball], 0.5);
    assert_eq!(k1, 0.5);
    assert!((0.5..0.6).contains(&a1));
    let (k0, _) = contact_visibility([0.0; 3], up, None, &[ball], 1.0);
    assert_eq!(k0, 1.0);
    let (k2, a2) = contact_visibility([0.0; 3], up, Some(up), &[ball], f32::NAN);
    assert_eq!((k2, a2 < 0.1), (0.0, true));
    // Invalid spheres and spheres past MAX_SHADOW_SPHERES are ignored.
    let bad = ShadowSphere {
        center: [0.0, 0.0, r],
        radius: f32::NAN,
    };
    assert_eq!(
        contact_visibility([0.0; 3], up, Some(up), &[bad], 1.0),
        (1.0, 1.0)
    );
    let mut many = vec![high; MAX_SHADOW_SPHERES];
    many.push(ball);
    assert_eq!(
        contact_visibility([0.0; 3], up, Some(up), &many, 1.0),
        (1.0, 1.0)
    );
    assert_eq!(smoothstep(0.0, 1.0, 0.5), 0.5);
    assert_eq!(contact_window(0.0, r), 1.0);
}

/// REQ-VIS-004: the WGSL contact and PCF code uses the constants of the
/// CPU reference (the shader mirrors it term for term).
#[test]
fn req_vis_004_shader_mirrors_cpu_reference() {
    let src = include_str!("../pbr/shaders/forward.wgsl");
    for needle in [
        format!("CONTACT_FADE_START: f32 = {:.1}", CONTACT_FADE_START),
        format!("CONTACT_CUTOFF: f32 = {:.1}", CONTACT_CUTOFF),
        format!(
            "CONTACT_PENUMBRA_SLOPE: f32 = {:.1}",
            CONTACT_PENUMBRA_SLOPE
        ),
        format!("CONTACT_MIN_PENUMBRA: f32 = {:.1}", CONTACT_MIN_PENUMBRA),
        format!("MAX_RECEIVER_SLOPE: f32 = {:.1}", MAX_RECEIVER_SLOPE),
        format!("MAX_SHADOW_SPHERES: u32 = {MAX_SHADOW_SPHERES}u"),
        format!("array<vec4<f32>, {MAX_SHADOW_SPHERES}>"),
        "(1.0 - smoothstep(r, r + w, s)) * contact_window(t, r)".to_string(),
        "(r * r / d2) * cosine * contact_window(d, r)".to_string(),
        "min(map_vis, key_vis)".to_string(),
    ] {
        assert!(src.contains(&needle), "forward.wgsl lacks `{needle}`");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// REQ-VIS-004: `clamped` never yields NaN or out-of-range values and
    /// is idempotent; `effective_map_size` is a power of two in
    /// 256..=8192 and at most the request (once above 256).
    #[test]
    fn req_vis_004_clamped_ranges(
        map_size in any::<u32>(),
        depth_bias in any::<f32>(),
        normal_bias in any::<f32>(),
        strength in any::<f32>(),
        enabled in any::<bool>(),
        contact in any::<bool>(),
    ) {
        let s = ShadowSettings {
            enabled,
            map_size,
            filter: ShadowFilter::Hard,
            depth_bias,
            normal_bias,
            contact_shadows: contact,
            contact_strength: strength,
        };
        let m = s.effective_map_size();
        prop_assert!(m.is_power_of_two());
        prop_assert!((256..=8192).contains(&m));
        if map_size >= 256 {
            prop_assert!(m <= map_size);
            prop_assert!(m * 2 > map_size.min(8192));
        }
        let c = s.clamped();
        prop_assert_eq!(c.map_size, m);
        prop_assert!(c.depth_bias >= 0.0 && c.depth_bias.is_finite());
        prop_assert!(c.normal_bias >= 0.0 && c.normal_bias.is_finite());
        prop_assert!((0.0..=1.0).contains(&c.contact_strength));
        if depth_bias.is_nan() {
            prop_assert_eq!(c.depth_bias, ShadowSettings::OFF.depth_bias);
        } else if depth_bias.is_finite() && depth_bias >= 0.0 {
            prop_assert_eq!(c.depth_bias, depth_bias);
        }
        if strength.is_nan() {
            prop_assert_eq!(c.contact_strength, 1.0);
        }
        prop_assert_eq!(c.clamped(), c);
        prop_assert_eq!(c.enabled, enabled);
        prop_assert_eq!(c.contact_shadows, contact);
    }

    /// REQ-VIS-004: points of the footprint inside the fitted bounds map to
    /// clip x, y in -1..1 and depth in 0..1, the frame is orthonormal and
    /// the texel size is the footprint over the map size.
    #[test]
    fn req_vis_004_light_frame_covers_footprint(
        dir in finite_dir(),
        center in prop::array::uniform3(-2.0f32..2.0),
        radius in 0.05f32..2.0,
        lo in prop::array::uniform3(-3.0f32..0.0),
        ext in prop::array::uniform3(0.0f32..3.0),
        a in -1.0f32..1.0,
        b in -1.0f32..1.0,
        c in 0.0f32..1.0,
        size in 256u32..9000,
    ) {
        let len2 = dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2];
        prop_assume!(len2 > 1e-4);
        let light = KeyLight {
            direction: dir,
            color: [1.0; 3],
            irradiance: 1.0,
            center,
            radius,
        };
        let hi = [lo[0] + ext[0], lo[1] + ext[1], lo[2] + ext[2]];
        let f = fit_light_frame(&light, Some((lo, hi)), size).unwrap();
        for (u, v) in [(f.right, f.up), (f.up, f.forward), (f.right, f.forward)] {
            prop_assert!(dot(u, v).abs() < 1e-5);
        }
        for axis in [f.right, f.up, f.forward] {
            prop_assert!((dot(axis, axis) - 1.0).abs() < 1e-5);
        }
        let to_light = light.to_light().unwrap();
        prop_assert!((dot(f.forward, to_light) + 1.0).abs() < 1e-5);
        // A point at footprint offset (a, b) and at the depth of a point
        // inside the box (c along the box diagonal).
        let q = [lo[0] + c * ext[0], lo[1] + c * ext[1], lo[2] + c * ext[2]];
        let t = dot(sub(q, center), f.forward);
        let p = [
            center[0] + a * radius * f.right[0] + b * radius * f.up[0] + t * f.forward[0],
            center[1] + a * radius * f.right[1] + b * radius * f.up[1] + t * f.forward[1],
            center[2] + a * radius * f.right[2] + b * radius * f.up[2] + t * f.forward[2],
        ];
        let clip = f.project(p);
        let eps = 1e-3;
        prop_assert!(clip[0].abs() <= 1.0 + eps && clip[1].abs() <= 1.0 + eps, "{clip:?}");
        prop_assert!((clip[0] - a).abs() < 1e-2 && (clip[1] - b).abs() < 1e-2, "{clip:?}");
        prop_assert!(clip[2] > 0.0 && clip[2] < 1.0, "{clip:?}");
        // The footprint's centre slab is inside the range too.
        let mid = f.project(center);
        prop_assert!(mid[2] > 0.0 && mid[2] < 1.0);
        let m = ShadowSettings { map_size: size, ..ShadowSettings::OFF }.effective_map_size();
        prop_assert!((f.texel_world - 2.0 * radius / m as f32).abs() <= 1e-6 * radius);
        prop_assert!(f.depth_range() > 0.0);
    }

    /// REQ-VIS-004: the biased receiver depth is never behind the receiver
    /// (bias moves toward the light), the receiver-plane gradient is
    /// clamped and a flat receiver's taps predict its own depth.
    #[test]
    fn req_vis_004_bias_maths(
        dir in finite_dir(),
        n in prop::array::uniform3(-1.0f32..1.0),
        depth_bias in 0.0f32..0.01,
        normal_bias in 0.0f32..0.01,
        dx in -0.01f32..0.01,
        dy in -0.01f32..0.01,
    ) {
        let len2 = dir[0] * dir[0] + dir[1] * dir[1] + dir[2] * dir[2];
        prop_assume!(len2 > 1e-4);
        let nl = dot(n, n);
        prop_assume!(nl > 1e-3);
        let n = normalize(n);
        let light = KeyLight {
            direction: dir,
            color: [1.0; 3],
            irradiance: 1.0,
            center: [0.0; 3],
            radius: 0.5,
        };
        let f = fit_light_frame(&light, None, 2048).unwrap();
        let g = receiver_plane_gradient(n, &f);
        prop_assert!(g[0].abs() <= MAX_RECEIVER_SLOPE && g[1].abs() <= MAX_RECEIVER_SLOPE);
        let p = [0.1, -0.05, 0.02];
        let raw = f.project(p)[2];
        let biased = biased_receiver_depth(p, n, &f, depth_bias, normal_bias);
        // Facing the light: the bias only ever moves toward the light.
        if dot(n, f.forward) <= 0.0 {
            prop_assert!(biased <= raw + 1e-6, "{biased} > {raw}");
        }
        // Unclamped gradient: the plane through p predicts the depth of a
        // point on the plane at light offset (dx, dy).
        if dot(n, f.forward).abs() > 0.3 {
            let along = [
                dx * f.right[0] + dy * f.up[0],
                dx * f.right[1] + dy * f.up[1],
                dx * f.right[2] + dy * f.up[2],
            ];
            // Move along the forward axis back onto the plane.
            let s = -dot(n, along) / dot(n, f.forward);
            let q = [
                p[0] + along[0] + s * f.forward[0],
                p[1] + along[1] + s * f.forward[1],
                p[2] + along[2] + s * f.forward[2],
            ];
            prop_assert!(dot(sub(q, p), n).abs() < 1e-5);
            let predicted = g[0] * dx + g[1] * dy;
            let actual = dot(sub(q, p), f.forward);
            prop_assert!((predicted - actual).abs() < 1e-5, "{predicted} vs {actual}");
        }
    }

    /// REQ-VIS-004: both sphere terms are in 0..1 and decrease
    /// monotonically with the receiver's distance from the contact point
    /// on a flat floor under a resting ball lit from above.
    #[test]
    fn req_vis_004_sphere_occlusion_monotone(
        r in 0.005f32..0.05,
        x0 in 0.0f32..6.0,
        step in 0.001f32..1.0,
        elev in 0.5f32..1.0,
    ) {
        let ball = ShadowSphere { center: [0.0, 0.0, r], radius: r };
        let up = [0.0, 0.0, 1.0];
        let x1 = x0 + step;
        let p0 = [x0 * r, 0.0, 0.0];
        let p1 = [x1 * r, 0.0, 0.0];
        let a0 = sphere_ambient_occlusion(p0, up, &ball);
        let a1 = sphere_ambient_occlusion(p1, up, &ball);
        prop_assert!((0.0..=1.0).contains(&a0));
        prop_assert!(a1 <= a0 + 1e-6, "{a0} -> {a1}");
        let k0 = sphere_key_occlusion(p0, up, up, &ball);
        let k1 = sphere_key_occlusion(p1, up, up, &ball);
        prop_assert!((0.0..=1.0).contains(&k0));
        prop_assert!(k1 <= k0 + 1e-6, "{k0} -> {k1}");
        // An oblique light: the key term decreases away from the shadow
        // centre along the light's ground direction.
        let l = normalize([(1.0 - elev * elev).sqrt(), 0.0, elev]);
        let ground = r / l[2];
        let c0 = [-ground * l[0] + x0 * r, 0.0, 0.0];
        let c1 = [-ground * l[0] + x1 * r, 0.0, 0.0];
        prop_assert!(sphere_key_occlusion(c1, up, l, &ball) <= sphere_key_occlusion(c0, up, l, &ball) + 1e-6);
    }
}

#[test]
fn review497_small_key_and_invalid_sphere_prefix() {
    let light = KeyLight {
        direction: [0., 0., -1e-13],
        color: [1.; 3],
        irradiance: 1.,
        center: [0.; 3],
        radius: 1.,
    };
    let l = light.to_light();
    assert_eq!(l, Some([0., 0., 1.]));
    assert!(fit_light_frame(&light, None, 1024).is_some());
    let mut spheres = vec![
        ShadowSphere {
            center: [0.; 3],
            radius: 0.
        };
        MAX_SHADOW_SPHERES
    ];
    spheres.push(ShadowSphere {
        center: [0., 0., 1.],
        radius: 1.,
    });
    assert_eq!(
        contact_visibility([0.; 3], [0., 0., 1.], l, &spheres, 0.5),
        (0.5, 0.5)
    );
}

/// Point-light ball shadow, analytic cases: a receiver straight behind
/// the ball from a small bulb is in the umbra (fully occluded); off to the
/// side beyond the sum of the angular radii it is lit (exactly 0); in
/// between the occlusion falls through the penumbra. A bulb that looks
/// larger than the ball is only partly covered (s² / b²). No shadow from a
/// ball beyond the light, behind the receiver's plane or out of reach.
#[test]
fn point_light_ball_shadow_umbra_penumbra_and_lit() {
    let r = 0.0135;
    let ball = ShadowSphere {
        center: [0.0, 0.0, r],
        radius: r,
    };
    let up = [0.0, 0.0, 1.0];
    let light = [0.06, 0.0, 0.03];
    // The ray from the light through the ball centre meets the floor here.
    let s = light[2] / (light[2] - r);
    let hit = [light[0] - s * light[0], 0.0, 0.0];
    assert_eq!(sphere_point_occlusion(hit, up, light, &ball), 1.0);
    // Walk sideways (along y) from the umbra into the light.
    let mut last = 1.0f32;
    let mut saw_penumbra = false;
    for k in 0..=200 {
        let p = [hit[0], 0.0004 * k as f32, 0.0];
        let o = sphere_point_occlusion(p, up, light, &ball);
        assert!((0.0..=1.0).contains(&o));
        assert!(o <= last + 1e-6, "not monotone at {p:?}: {last} -> {o}");
        saw_penumbra |= o > 0.05 && o < 0.95;
        last = o;
    }
    assert!(saw_penumbra);
    assert_eq!(last, 0.0);
    // Lit: the bulb's and the ball's angular discs do not overlap.
    let p = [hit[0], 0.06, 0.0];
    let pc = [
        ball.center[0] - p[0],
        ball.center[1] - p[1],
        ball.center[2] - p[2],
    ];
    let pl = [light[0] - p[0], light[1] - p[1], light[2] - p[2]];
    let ang = |a: [f32; 3], b: [f32; 3]| (dot(a, b) / (dot(a, a) * dot(b, b)).sqrt()).acos();
    let sum =
        (r / dot(pc, pc).sqrt()).asin() + (POINT_SHADOW_BULB_RADIUS / dot(pl, pl).sqrt()).atan();
    assert!(ang(pc, pl) > sum);
    assert_eq!(sphere_point_occlusion(p, up, light, &ball), 0.0);
    // A large, distant bulb behind a small far ball: partial cover s²/b².
    let tiny = ShadowSphere {
        center: [0.0, 0.0, 0.08],
        radius: 0.0015,
    };
    let above = [0.0, 0.0, 0.16];
    let o = sphere_point_occlusion([0.0; 3], up, above, &tiny);
    let ball_ang = (0.0015f32 / 0.08).asin();
    let bulb_ang = (POINT_SHADOW_BULB_RADIUS / 0.16).atan();
    assert!((o - (ball_ang * ball_ang) / (bulb_ang * bulb_ang)).abs() < 1e-5);
    assert!(o > 0.1 && o < 0.5);
    // Ball beyond the light, light below the receiver plane, receiver
    // inside the ball, ball out of reach: nothing.
    assert_eq!(
        sphere_point_occlusion(hit, up, [0.0, 0.0, 0.005], &ball),
        0.0
    );
    assert_eq!(
        sphere_point_occlusion([0.0, 0.0, 2.0 * r], up, light, &ball),
        0.0
    );
    assert_eq!(sphere_point_occlusion([0.0, 0.0, r], up, light, &ball), 0.0);
    let far = [-POINT_SHADOW_REACH - 0.01, 0.0, 0.0];
    assert_eq!(
        sphere_point_occlusion(far, up, [0.5, 0.0, 0.03], &ball),
        0.0
    );
    assert_eq!(point_shadow_reach(far, up, &ball), 0.0);
    // Visibility: the darker of the explicit shadow and the isotropic
    // factor (never their product); strength scales it linearly.
    assert_eq!(
        point_light_visibility(hit, up, light, &[ball], 1.0, 1.0),
        0.0
    );
    assert_eq!(
        point_light_visibility(hit, up, light, &[ball], 0.5, 0.0),
        0.5
    );
    assert_eq!(
        point_light_visibility(hit, up, light, &[ball], 0.0, 0.0),
        1.0
    );
    let p = [hit[0], 0.06, 0.0];
    assert_eq!(point_light_visibility(p, up, light, &[ball], 1.0, 0.7), 0.7);
}

/// Only the first POINT_SHADOW_SPHERES valid balls within reach are
/// tested, in order, as in the shader.
#[test]
fn point_light_shadow_sphere_selection_is_bounded_and_ordered() {
    let up = [0.0, 0.0, 1.0];
    let at = |x: f32| ShadowSphere {
        center: [x, 0.0, 0.0135],
        radius: 0.0135,
    };
    let bad = ShadowSphere {
        center: [0.0, 0.0, 0.0135],
        radius: f32::NAN,
    };
    let spheres = [
        bad,
        at(0.5),
        at(0.01),
        at(0.02),
        at(0.03),
        at(0.04),
        at(0.05),
    ];
    let (near, count) = point_shadow_spheres([0.0; 3], up, &spheres);
    assert_eq!(count, POINT_SHADOW_SPHERES);
    assert_eq!(near.map(|s| s.center[0]), [0.01, 0.02, 0.03, 0.04]);
    let (_, none) = point_shadow_spheres([0.0; 3], [0.0, 0.0, -1.0], &spheres);
    assert_eq!(none, 0);
}

/// The WGSL point-shadow code uses the CPU reference's constants and
/// terms.
#[test]
fn point_light_shadow_shader_mirrors_cpu_reference() {
    let src = include_str!("../pbr/shaders/forward.wgsl");
    for needle in [
        format!("POINT_SHADOW_BULB_RADIUS: f32 = {POINT_SHADOW_BULB_RADIUS}"),
        format!("POINT_SHADOW_SPHERES: u32 = {POINT_SHADOW_SPHERES}u"),
        format!("POINT_SHADOW_FADE_START: f32 = {POINT_SHADOW_FADE_START}"),
        format!("POINT_SHADOW_REACH: f32 = {POINT_SHADOW_REACH}"),
        "var near: array<vec4<f32>, 4>;".to_string(),
        "let apart = atan2(sqrt(max(dc2 - t * t, 0.0)), t);".to_string(),
        "let ball = asin(min(r / dc, 1.0));".to_string(),
        "let bulb = atan(POINT_SHADOW_BULB_RADIUS / dl);".to_string(),
        "let cover = min(1.0, (ball * ball) / (bulb * bulb));".to_string(),
        "let overlap = 1.0 - smoothstep(abs(ball - bulb), ball + bulb, apart);".to_string(),
        "return cover * overlap * point_shadow_reach(p, n, sph);".to_string(),
        "1.0 - smoothstep(POINT_SHADOW_FADE_START, POINT_SHADOW_REACH, length(pc))".to_string(),
        "let vis = min(iso_direct, 1.0 - strength * occ);".to_string(),
    ] {
        assert!(src.contains(&needle), "forward.wgsl lacks `{needle}`");
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Point-light occlusion is in 0..1, never darkens a receiver whose
    /// light is not behind the ball, and the visibility never falls below
    /// 1 − strength.
    #[test]
    fn point_light_shadow_bounds(
        p in prop::array::uniform3(-0.2f32..0.2),
        light in prop::array::uniform3(-0.3f32..0.3),
        c in prop::array::uniform3(-0.1f32..0.1),
        r in 0.001f32..0.03,
        strength in 0.0f32..1.0,
        iso in 0.0f32..1.0,
    ) {
        let up = [0.0, 0.0, 1.0];
        let ball = ShadowSphere { center: c, radius: r };
        let o = sphere_point_occlusion(p, up, light, &ball);
        prop_assert!((0.0..=1.0).contains(&o), "{o}");
        let pl = sub(light, p);
        let pc = sub(c, p);
        if dot(pc, pl) <= 0.0 || dot(up, pc) <= 0.0 {
            prop_assert_eq!(o, 0.0);
        }
        let v = point_light_visibility(p, up, light, &[ball], strength, iso);
        prop_assert!(v >= 1.0 - strength - 1e-6 && v <= 1.0, "{v}");
    }
}
