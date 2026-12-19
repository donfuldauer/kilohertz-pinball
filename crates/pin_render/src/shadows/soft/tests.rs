//! GPU-free tests of the playfield shadow detail (contact hardening, the
//! focus map fit, transmissive casters, lamp-pool ball shadows).

use super::super::{KeyLight, fit_light_frame, sphere_point_occlusion};
use super::*;
use crate::pbr::MaterialKind;
use proptest::prelude::*;

fn key(direction: [f32; 3]) -> KeyLight {
    KeyLight {
        direction,
        color: [1.0; 3],
        irradiance: 2.0,
        center: [0.25, 0.5, 0.0],
        radius: 1.5,
    }
}

fn bounds() -> Option<([f32; 3], [f32; 3])> {
    Some(([-0.5, -0.8, -0.9], [1.0, 1.8, 1.4]))
}

/// The detail is off by default; NaN and out-of-range light sizes are
/// repaired; soft filtering and tinted shadows need the focus map.
#[test]
fn detail_off_and_clamped() {
    let off = ShadowDetail::OFF;
    assert_eq!(ShadowDetail::default(), off);
    assert!(!off.focus && !off.soft && !off.transmissive);
    assert_eq!(off.light_size, KEY_LIGHT_SIZE);
    assert_eq!(off.clamped(), off);
    let c = ShadowDetail {
        focus: false,
        soft: true,
        light_size: f32::NAN,
        transmissive: true,
    }
    .clamped();
    assert!(!c.soft && !c.transmissive);
    assert_eq!(c.light_size, KEY_LIGHT_SIZE);
    let c = ShadowDetail {
        focus: true,
        soft: true,
        light_size: 9.0,
        transmissive: true,
    }
    .clamped();
    assert!(c.focus && c.soft && c.transmissive);
    assert_eq!(c.light_size, MAX_LIGHT_SIZE);
    let c = ShadowDetail {
        light_size: -1.0,
        ..off
    }
    .clamped();
    assert_eq!(c.light_size, 0.0);
}

/// The focus map covers the focus box, compares the same depths as the
/// room map, and its texels are as much smaller as its footprint is.
#[test]
fn focus_frame_covers_box_and_shares_depth() {
    let k = key([-0.60, 0.25, -1.0]);
    let wide = fit_light_frame(&k, bounds(), 2048).unwrap();
    let focus = ([0.0, 0.0, -0.01], [0.51, 1.07, 0.12]);
    let f = fit_focus_frame(&wide, focus, 2048).unwrap();
    assert!(
        f.radius < 0.5 * wide.radius,
        "{} vs {}",
        f.radius,
        wide.radius
    );
    assert!((f.texel_world / wide.texel_world - f.radius / wide.radius).abs() < 1e-5);
    for k in 0..8 {
        let p = [
            if k & 1 == 0 { focus.0[0] } else { focus.1[0] },
            if k & 2 == 0 { focus.0[1] } else { focus.1[1] },
            if k & 4 == 0 { focus.0[2] } else { focus.1[2] },
        ];
        let c = f.project(p);
        assert!(c[0].abs() <= 1.0 && c[1].abs() <= 1.0, "{p:?} -> {c:?}");
        assert!((c[2] - wide.project(p)[2]).abs() < 1e-6);
    }
    // At least one corner touches the square's edge (a tight fit).
    let edge = (0..8)
        .map(|k| {
            let p = [
                if k & 1 == 0 { focus.0[0] } else { focus.1[0] },
                if k & 2 == 0 { focus.0[1] } else { focus.1[1] },
                if k & 4 == 0 { focus.0[2] } else { focus.1[2] },
            ];
            let c = f.project(p);
            c[0].abs().max(c[1].abs())
        })
        .fold(0.0f32, f32::max);
    assert!(edge > 0.98, "{edge}");
}

#[test]
fn focus_frame_rejects_bad_boxes() {
    let wide = fit_light_frame(&key([0.0, 0.0, -1.0]), bounds(), 1024).unwrap();
    assert!(fit_focus_frame(&wide, ([0.0; 3], [f32::NAN, 1.0, 1.0]), 1024).is_none());
    assert!(fit_focus_frame(&wide, ([1.0, 0.0, 0.0], [0.0, 1.0, 1.0]), 1024).is_none());
    assert!(fit_focus_frame(&wide, ([f32::INFINITY; 3], [f32::INFINITY; 3]), 1024).is_none());
    // A point box still gives a valid (1 mm) frame.
    let f = fit_focus_frame(&wide, ([0.2; 3], [0.2; 3]), 1024).unwrap();
    assert!(f.radius >= 1e-3 && f.view_proj.iter().flatten().all(|c| c.is_finite()));
}

/// Contact hardening: the half width grows linearly with the distance
/// behind the blocker, is zero at contact and in front of it.
#[test]
fn penumbra_grows_with_caster_distance() {
    assert_eq!(penumbra_half_width(0.1, 1.0, 1.0), 0.0);
    assert_eq!(penumbra_half_width(0.1, 1.0, 1.2), 0.0);
    assert!((penumbra_half_width(0.1, 1.05, 1.0) - 0.005).abs() < 1e-6);
    assert!((penumbra_half_width(0.1, 1.10, 1.0) - 0.010).abs() < 1e-6);
    assert_eq!(penumbra_half_width(-0.1, 1.1, 1.0), 0.0);
    assert_eq!(penumbra_texels(0.0, 0.001), 1.0);
    assert!((penumbra_texels(0.005, 0.001) - 5.0).abs() < 1e-4);
    assert_eq!(penumbra_texels(1.0, 0.001), MAX_PENUMBRA_TEXELS);
    assert_eq!(penumbra_texels(f32::NAN, 0.001), 1.0);
    assert_eq!(penumbra_texels(0.01, 0.0), 1.0);
}

/// One face of clear acrylic passes transmission · (1 − 0.04) · base;
/// untrusted values never make a face pass more than all of the light.
#[test]
fn sheet_transmittance_of_materials() {
    let acrylic = MaterialKind::ClearAcrylic.params();
    let t = sheet_transmittance(&acrylic);
    for c in 0..3 {
        let want = 0.98 * 0.96 * acrylic.base_color[c];
        assert!((t[c] - want).abs() < 1e-6, "{t:?}");
    }
    let lens = MaterialKind::Lens.params();
    assert!((sheet_transmittance(&lens)[0] - 0.7 * 0.96).abs() < 1e-6);
    assert_eq!(
        sheet_transmittance(&MaterialKind::PlayfieldWood.params()),
        [0.0; 3]
    );
    let bad = MaterialParams {
        transmission: f32::NAN,
        ..acrylic
    };
    assert_eq!(sheet_transmittance(&bad), [0.0; 3]);
}

/// At the point-light bulb radius the area occlusion is the point-light
/// occlusion; a larger glow gives a softer shadow (smaller umbra, longer
/// penumbra); a bad radius casts none.
#[test]
fn area_occlusion_extends_point_occlusion() {
    let n = [0.0, 0.0, 1.0];
    let ball = ShadowSphere {
        center: [0.03, 0.0, 0.0135],
        radius: 0.0135,
    };
    let light = [0.0, 0.0, 0.004];
    let at = |x: f32, r: f32| sphere_area_occlusion([x, 0.0, 0.0], n, light, &ball, r);
    for x in [0.05, 0.06, 0.08, 0.1] {
        let p = [x, 0.0, 0.0];
        assert_eq!(
            at(x, super::super::POINT_SHADOW_BULB_RADIUS),
            sphere_point_occlusion(p, n, light, &ball)
        );
    }
    // Behind the ball most of the 12 mm glow is hidden.
    assert!(at(0.06, POOL_SOURCE_RADIUS) > 0.5);
    // Across the shadow (along y) the larger source reaches further out:
    // a wider, softer penumbra.
    let extent = |r: f32| {
        (0..400)
            .map(|i| i as f32 * 1e-4)
            .filter(|&y| sphere_area_occlusion([0.07, y, 0.0], n, light, &ball, r) > 0.01)
            .fold(0.0f32, f32::max)
    };
    assert!(
        extent(POOL_SOURCE_RADIUS) > extent(0.002) + 0.002,
        "{} vs {}",
        extent(POOL_SOURCE_RADIUS),
        extent(0.002)
    );
    assert_eq!(at(0.06, 0.0), 0.0);
    assert_eq!(at(0.06, f32::NAN), 0.0);
    assert_eq!(at(0.06, f32::INFINITY), 0.0);
}

proptest! {
    /// Any focus box inside the room map: depths agree with the room map
    /// for any world point, and the frame is finite.
    #[test]
    fn focus_frame_depth_matches_room_map(
        dir in prop::array::uniform3(-1.0f32..1.0),
        lo in prop::array::uniform3(-0.4f32..0.4),
        ext in prop::array::uniform3(0.0f32..0.6),
        p in prop::array::uniform3(-1.0f32..1.0),
    ) {
        prop_assume!(dir[2] < -0.2);
        let wide = fit_light_frame(&key(dir), bounds(), 2048).unwrap();
        let hi = [lo[0] + ext[0], lo[1] + ext[1], lo[2] + ext[2]];
        let f = fit_focus_frame(&wide, (lo, hi), 2048).unwrap();
        prop_assert!(f.view_proj.iter().flatten().all(|c| c.is_finite()));
        prop_assert!((f.project(p)[2] - wide.project(p)[2]).abs() < 1e-5);
        prop_assert!(f.radius <= 1.01 * 0.5 * 3f32.sqrt() * 0.6 + 1e-3);
    }

    /// Transmittance stays in 0..=1 for any material values.
    #[test]
    fn transmittance_bounded(
        t in prop::num::f32::ANY,
        s in prop::num::f32::ANY,
        b in prop::array::uniform3(prop::num::f32::ANY),
    ) {
        let m = MaterialParams {
            transmission: t,
            specular: s,
            base_color: [b[0], b[1], b[2], 1.0],
            ..MaterialParams::DEFAULT
        };
        for c in sheet_transmittance(&m) {
            prop_assert!((0.0..=1.0).contains(&c));
        }
    }

    /// Area occlusion is a fraction for any source radius and geometry.
    #[test]
    fn area_occlusion_bounded(
        p in prop::array::uniform3(-0.2f32..0.2),
        l in prop::array::uniform3(-0.2f32..0.2),
        c in prop::array::uniform3(-0.2f32..0.2),
        r in 0.0f32..0.05,
        src in prop::num::f32::ANY,
    ) {
        let s = ShadowSphere { center: c, radius: r };
        let o = sphere_area_occlusion(p, [0.0, 0.0, 1.0], l, &s, src);
        prop_assert!((0.0..=1.0).contains(&o), "{o}");
    }
}

/// The forward shader mirrors the CPU constants and the area-occlusion
/// term of the lamp pools.
#[test]
fn shader_mirrors_soft_constants() {
    let src = include_str!("../../pbr/shaders/forward.wgsl");
    for needle in [
        format!("MAX_PENUMBRA_TEXELS: f32 = {MAX_PENUMBRA_TEXELS:.1}"),
        format!("TRANSMIT_BIAS: f32 = {TRANSMIT_BIAS}"),
        format!("POOL_SOURCE_RADIUS: f32 = {POOL_SOURCE_RADIUS}"),
        "let bulb = atan(source / dl);".to_string(),
        "let pool_vis = min(iso, 1.0 - strength * pool);".to_string(),
    ] {
        assert!(src.contains(&needle), "forward.wgsl lacks `{needle}`");
    }
    let search = include_str!("../../pbr/shaders/shadow.wgsl");
    assert!(search.contains("let f0 = unit(0.04 * shadow_draw.surface.y);"));
}
