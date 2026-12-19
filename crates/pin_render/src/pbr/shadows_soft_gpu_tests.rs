//! Playfield shadow detail on a real adapter: analytic pixel assertions
//! for the contact-hardening focus map (a ball over a flat
//! receiver: shadow position, extent, and a penumbra that widens with the
//! ball's height), tinted partial shadows of transmissive casters (a known
//! sheet over a known receiver gives its predicted transmittance), and
//! the ball shadow of a lamp's diffuse pool. Images go to
//! `$KP016_IMAGE_DIR` (else the system temp directory). SKIP without an
//! adapter unless PIN_REQUIRE_GPU=1.

use super::math::{IDENTITY, Mat4, PbrCamera, scale_translation, transform_point};
use super::shadows::{POOL_SOURCE_RADIUS, sheet_transmittance, sphere_area_occlusion};
use super::{
    DrawItem, Environment, FrameDesc, HdrImage, KeyLight, MaterialKind, MaterialParams,
    MeshGeometry, PbrRenderer, PointLight, ShadowDetail, ShadowFilter, ShadowSettings,
    ShadowSphere, model_view_proj,
};
use crate::gpu::{GpuContext, shared_context_for_tests};

fn gpu(test: &str) -> Option<&'static GpuContext> {
    shared_context_for_tests(test)
}

fn lum(p: [f32; 4]) -> f32 {
    0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
}

fn draw(mesh: super::MeshId, model: Mat4, material: MaterialParams, transparent: bool) -> DrawItem {
    DrawItem {
        mesh,
        model,
        material,
        transparent,
        emission: 0.0,
        double_sided: true,
    }
}

fn frame<'a>(cam: &'a PbrCamera, lights: &'a [PointLight], draws: &'a [DrawItem]) -> FrameDesc<'a> {
    FrameDesc {
        camera: cam,
        lights,
        draws,
        environment: Environment::BLACK,
        gi: [0.0; 4],
        clear: [0.0, 0.0, 0.0, 1.0],
    }
}

fn project(cam: &PbrCamera, w: u32, h: u32, p: [f32; 3]) -> [f32; 2] {
    let m = model_view_proj(cam, &IDENTITY);
    let c = transform_point(&m, p);
    let cw = m[0][3] * p[0] + m[1][3] * p[1] + m[2][3] * p[2] + m[3][3];
    [
        (c[0] / cw + 1.0) * 0.5 * w as f32,
        (1.0 - c[1] / cw) * 0.5 * h as f32,
    ]
}

fn save(img: &HdrImage, name: &str) {
    let dir = std::env::var_os("KP016_IMAGE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("kp016_visual"));
    std::fs::create_dir_all(&dir).expect("visual dir");
    let path = dir.join(name);
    image::save_buffer(
        &path,
        &img.to_srgb8(),
        img.width,
        img.height,
        image::ExtendedColorType::Rgba8,
    )
    .expect("write png");
    println!("[soft] wrote {}", path.display());
}

fn settings(filter: ShadowFilter) -> ShadowSettings {
    ShadowSettings {
        enabled: true,
        map_size: 2048,
        filter,
        contact_shadows: false,
        ..ShadowSettings::OFF
    }
}

const BALL_R: f32 = 0.0135;
const W: u32 = 1024;
const H: u32 = 1024;
/// Key light size of the tests: tan of a 2.9° angular radius, small
/// enough that the ball's shadow keeps an umbra at every tested height (the
/// penumbra half width stays under the half chord measured).
const LIGHT_SIZE: f32 = 0.05;

/// Sub-pixel position where the rising profile first crosses `level`
/// (profile index `i` at pixel centre `y0 + i + 0.5`).
fn crossing(profile: &[f32], y0: f32, level: f32) -> f32 {
    for i in 1..profile.len() {
        let (a, b) = (profile[i - 1], profile[i]);
        if a < level && b >= level {
            return y0 + i as f32 - 0.5 + (level - a) / (b - a);
        }
    }
    panic!("no crossing of {level} in {profile:?}");
}

/// A ball over a white floor, key light at 45° travelling along +x, the
/// focus map with contact hardening (light size 0.05): for each height of
/// the ball's centre `hc`, the shadow on the floor is the ball's
/// projection along the light (an ellipse centred at x = hc, semi-axes
/// r√2 along x and r along y). Across the ellipse at x = hc + r/√2 the
/// 50 % points lie at y = ±(√3/2) r within 1.5 px plus a tenth of the
/// penumbra; the 10–90 % penumbra is no wider than the farthest possible
/// blocker allows, widens strictly with hc, and its growth matches the
/// contact-hardening width
/// `light_size · Δ` (Δ the depth difference along the light, √2 per
/// metre of height) times the tap grid's 10–90 % factor
/// ([`GRID_10_90`]), within 0.8–1.5 times.
#[test]
fn soft_ball_shadow_position_extent_and_penumbra() {
    let Some(ctx) = gpu("soft_ball_shadow_position_extent_and_penumbra") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, W, H).unwrap();
    let floor = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let ball = r
        .upload_mesh(&MeshGeometry::uv_sphere(BALL_R, 96, 48))
        .unwrap();
    r.set_key_light(Some(KeyLight {
        direction: [1.0, 0.0, -1.0],
        color: [1.0; 3],
        irradiance: 3.0,
        center: [0.05, 0.0, 0.0],
        radius: 0.3,
    }));
    r.set_shadow_settings(settings(ShadowFilter::Pcf5x5));
    r.set_shadow_detail(ShadowDetail {
        focus: true,
        soft: true,
        light_size: LIGHT_SIZE,
        transmissive: false,
    });
    // A playfield-sized focus box: about half-millimetre texels.
    r.set_shadow_focus(Some(([-0.25, -0.5, 0.0], [0.3, 0.5, 0.1])));
    let cam = PbrCamera::look_at(
        [0.07, 0.0, 0.3],
        [0.07, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        40f32.to_radians(),
        1.0,
        0.05,
        2.0,
    );
    let white = MaterialParams::lambert([1.0; 3]);
    let mut widths = Vec::new();
    for (k, lift) in [0.0f32, 0.01, 0.025, 0.045].into_iter().enumerate() {
        let hc = BALL_R + lift;
        let draws = [
            draw(floor, IDENTITY, white, false),
            draw(ball, scale_translation(1.0, [0.0, 0.0, hc]), white, false),
        ];
        let img = r.render_to_image(ctx, &frame(&cam, &[], &draws)).unwrap();
        save(&img, &format!("soft_ball_shadow_{k}.png"));
        let lit = lum(img.region_mean(980, 500, 1010, 524));
        assert!(lit > 0.5, "lit floor {lit}");
        // The cross-section at x = hc + r/√2, upper half (y >= 0 is up
        // the image: pixel rows decrease).
        let x = hc + BALL_R / 2f32.sqrt();
        let centre = project(&cam, W, H, [x, 0.0, 0.0]);
        let px = centre[0].round() as u32;
        let row0 = centre[1].round() as u32;
        // Walk from the shadow centre upwards (towards +y).
        let profile: Vec<f32> = (0..220u32)
            .map(|i| {
                let y = row0 - i;
                (lum(img.at(px, y)) + lum(img.at(px + 1, y))) / (2.0 * lit)
            })
            .collect();
        assert!(profile[0] < 0.05, "umbra at the centre: {}", profile[0]);
        // `crossing` gives profile index + 0.5; index j is pixel row
        // row0 - j, centred at row0 - j + 0.5. Distances from the axis.
        let dist = |s: f32| centre[1] - (row0 as f32 - (s - 0.5) + 0.5);
        let y10 = crossing(&profile, 0.0, 0.1);
        let y90 = crossing(&profile, 0.0, 0.9);
        let width = y90 - y10;
        let y50 = dist(crossing(&profile, 0.0, 0.5));
        let want50 = centre[1] - project(&cam, W, H, [x, 3f32.sqrt() / 2.0 * BALL_R, 0.0])[1];
        println!("hc {hc:.4}: 50% at {y50:.2} px (analytic {want50:.2}), 10-90 {width:.2} px");
        assert!(
            (y50 - want50).abs() <= 1.5 + 0.1 * width,
            "hc {hc}: 50 % at {y50} px, analytic {want50}"
        );
        // No blocker of the ball lies more than √2 hc + 2 r in front of
        // the floor along the light: the penumbra is at most the filter's
        // 10–90 % (GRID_10_90 half widths) of that, plus a texel.
        let most =
            GRID_10_90 * LIGHT_SIZE * (2f32.sqrt() * hc + 2.0 * BALL_R) * to_px_scale(&cam) + 3.0;
        assert!(width <= most, "hc {hc}: penumbra {width} px > {most} px");
        widths.push((hc, width));
    }
    for w in widths.windows(2) {
        assert!(
            w[1].1 > w[0].1 + 0.5,
            "penumbra must widen with height: {widths:?}"
        );
    }
    // Growth between the lowest and highest ball against the analytic half
    // width light_size · √2 · Δhc (in pixels along y, 1:1 in light space).
    let (h0, w0) = widths[0];
    let (h1, w1) = widths[3];
    let half = to_px_scale(&cam) * LIGHT_SIZE * 2f32.sqrt() * (h1 - h0);
    let grow = w1 - w0;
    println!("growth {grow:.2} px vs half width {half:.2} px");
    // The search grid (5 × 5 over ±7.5 mm) can miss the silhouette by one
    // spacing and pick a blocker nearer the light: up to 1.5 times.
    assert!(
        grow >= 0.8 * GRID_10_90 * half && grow <= 1.5 * GRID_10_90 * half,
        "growth {grow} px, half width {half} px"
    );
}

/// 10–90 % width, in half widths, of the turned 5 × 5 tap grid across a
/// straight edge: the taps' offsets along the edge normal are
/// `(0.3907 i + 0.9205 j) / 2` half widths (i, j in −2..=2), whose 10th
/// and 90th percentiles are ∓0.92.
const GRID_10_90: f32 = 1.84;

/// Pixels per metre on the floor of the camera above.
fn to_px_scale(cam: &PbrCamera) -> f32 {
    let a = project(cam, W, H, [0.07, 0.0, 0.0]);
    let b = project(cam, W, H, [0.07, 0.01, 0.0]);
    (a[1] - b[1]).abs() / 0.01
}

/// A known transmissive caster over a known receiver: a tinted clear
/// acrylic sheet 0.1 m above a white floor, key light at 45°. The floor
/// in the sheet's shadow keeps exactly `sheet_transmittance` of the key
/// light per channel (one face; a closed slab of two faces keeps its
/// square) within 1.5 %; with the transmissive detail off, or the mesh
/// opted out, the sheet casts nothing (as before the detail existed).
#[test]
fn transmissive_sheet_tints_shadow_by_its_transmittance() {
    let Some(ctx) = gpu("transmissive_sheet_tints_shadow_by_its_transmittance") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, 512, 512).unwrap();
    let floor = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let sheet = r.upload_mesh(&MeshGeometry::quad(0.06)).unwrap();
    let slab = r.upload_mesh(&cuboid([0.06, 0.06, 0.004])).unwrap();
    r.set_key_light(Some(KeyLight {
        direction: [1.0, 0.0, -1.0],
        color: [1.0; 3],
        irradiance: 3.0,
        center: [0.05, 0.0, 0.0],
        radius: 0.3,
    }));
    r.set_shadow_settings(settings(ShadowFilter::Pcf3x3));
    let detail = ShadowDetail {
        focus: true,
        soft: true,
        light_size: LIGHT_SIZE,
        transmissive: true,
    };
    r.set_shadow_detail(detail);
    r.set_shadow_focus(Some(([-0.1, -0.1, 0.0], [0.2, 0.1, 0.12])));
    // Looking down at the shadow (x 0.07..0.13); the sheet is out of view.
    let cam = PbrCamera::look_at(
        [0.1, 0.0, 0.4],
        [0.1, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        16f32.to_radians(),
        1.0,
        0.05,
        2.0,
    );
    let acrylic = MaterialParams {
        base_color: [0.9, 0.6, 0.3, 1.0],
        ..MaterialKind::ClearAcrylic.params()
    };
    let t = sheet_transmittance(&acrylic);
    let white = MaterialParams::lambert([1.0; 3]);
    let shadow = |img: &HdrImage| {
        let a = project(&cam, 512, 512, [0.085, -0.015, 0.0]);
        let b = project(&cam, 512, 512, [0.115, 0.015, 0.0]);
        img.region_mean(a[0] as u32, b[1] as u32, b[0] as u32, a[1] as u32)
    };
    let lit = |img: &HdrImage| {
        let a = project(&cam, 512, 512, [0.14, -0.015, 0.0]);
        let b = project(&cam, 512, 512, [0.15, 0.015, 0.0]);
        img.region_mean(a[0] as u32, b[1] as u32, b[0] as u32, a[1] as u32)
    };
    let render = |r: &mut PbrRenderer, mesh: super::MeshId, name: &str| {
        let draws = [
            draw(floor, IDENTITY, white, false),
            draw(mesh, scale_translation(1.0, [0.0, 0.0, 0.1]), acrylic, true),
        ];
        let img = r.render_to_image(ctx, &frame(&cam, &[], &draws)).unwrap();
        save(&img, name);
        let (s, l) = (shadow(&img), lit(&img));
        [s[0] / l[0], s[1] / l[1], s[2] / l[2]]
    };
    let one = render(&mut r, sheet, "transmit_sheet.png");
    println!("one face {one:?}, predicted {t:?}");
    for c in 0..3 {
        assert!(
            (one[c] - t[c]).abs() <= 0.015 * t[c] + 0.002,
            "{one:?} vs {t:?}"
        );
    }
    let two = render(&mut r, slab, "transmit_slab.png");
    println!("two faces {two:?}, predicted {:?}", t.map(|x| x * x));
    for c in 0..3 {
        let want = t[c] * t[c];
        assert!((two[c] - want).abs() <= 0.015 * want + 0.002, "{two:?}");
    }
    r.set_mesh_casts_shadow(sheet, false);
    let opted_out = render(&mut r, sheet, "transmit_opted_out.png");
    r.set_mesh_casts_shadow(sheet, true);
    r.set_shadow_detail(ShadowDetail {
        transmissive: false,
        ..detail
    });
    let off = render(&mut r, sheet, "transmit_off.png");
    for v in [opted_out, off] {
        for c in v {
            assert!((c - 1.0).abs() < 0.005, "{v:?}");
        }
    }
}

/// An axis-aligned box `size` centred on the origin (outward normals).
fn cuboid(size: [f32; 3]) -> MeshGeometry {
    let h = size.map(|s| 0.5 * s);
    let mut m = MeshGeometry::default();
    for axis in 0..3 {
        for sign in [-1.0f32, 1.0] {
            let (u, v) = ((axis + 1) % 3, (axis + 2) % 3);
            let base = m.positions.len() as u32;
            let mut n = [0.0; 3];
            n[axis] = sign;
            for (a, b) in [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)] {
                let mut p = [0.0; 3];
                p[axis] = sign * h[axis];
                p[u] = a * h[u];
                p[v] = b * h[v];
                m.positions.push(p);
                m.normals.push(n);
            }
            if sign > 0.0 {
                m.indices
                    .extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
            } else {
                m.indices
                    .extend_from_slice(&[base, base + 2, base + 1, base, base + 3, base + 2]);
            }
        }
    }
    m
}

/// A lamp's diffuse pool is shadowed by a ball between it and the
/// receiver: with cabinet lighting, an insert-like light 4 mm above the
/// floor and a ball 30 mm from it, the floor 70 mm from the light behind
/// the ball keeps at most `1 − occlusion` of its light (occlusion of the
/// 12 mm glow, the CPU reference) plus 3 %; outside the shadow's reach the
/// ball changes nothing.
#[test]
fn lamp_pool_is_shadowed_by_the_ball() {
    let Some(ctx) = gpu("lamp_pool_is_shadowed_by_the_ball") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, 512, 512).unwrap();
    r.set_cabinet_lighting(true);
    r.set_shadow_settings(ShadowSettings {
        enabled: true,
        ..ShadowSettings::OFF
    });
    let floor = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let ball_mesh = r
        .upload_mesh(&MeshGeometry::uv_sphere(BALL_R, 48, 24))
        .unwrap();
    let light_pos = [0.0, 0.0, 0.004];
    let lights = [PointLight::new(light_pos, [1.0; 3], 0.0034, 0.25)];
    let ball = ShadowSphere {
        center: [0.03, 0.0, BALL_R],
        radius: BALL_R,
    };
    let cam = PbrCamera::look_at(
        [0.07, 0.0, 0.25],
        [0.07, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        40f32.to_radians(),
        1.0,
        0.05,
        2.0,
    );
    let grey = MaterialParams::lambert([0.4; 3]);
    let mut render = |with_ball: bool| {
        let mut draws = vec![draw(floor, IDENTITY, grey, false)];
        if with_ball {
            draws.push(draw(
                ball_mesh,
                scale_translation(1.0, ball.center),
                grey,
                false,
            ));
            r.set_contact_spheres(&[ball]);
        } else {
            r.set_contact_spheres(&[]);
        }
        r.render_to_image(ctx, &frame(&cam, &lights, &draws))
            .unwrap()
    };
    let with = render(true);
    let without = render(false);
    save(&with, "pool_ball_shadow.png");
    let patch = |img: &HdrImage, p: [f32; 3]| {
        let c = project(&cam, 512, 512, p);
        lum(img.region_mean(
            c[0] as u32 - 2,
            c[1] as u32 - 2,
            c[0] as u32 + 3,
            c[1] as u32 + 3,
        ))
    };
    let p = [0.07, 0.0, 0.0];
    let occ = sphere_area_occlusion(p, [0.0, 0.0, 1.0], light_pos, &ball, POOL_SOURCE_RADIUS);
    let ratio = patch(&with, p) / patch(&without, p);
    println!("behind the ball: ratio {ratio:.4}, pool occlusion {occ:.4}");
    assert!(occ > 0.5, "{occ}");
    assert!(
        ratio <= 1.0 - occ + 0.03,
        "ratio {ratio} vs occlusion {occ}"
    );
    // Beside the light, off the shadow and beyond the ball's reach.
    let q = [0.0, 0.05, 0.0];
    let off = patch(&with, q) / patch(&without, q);
    assert!((off - 1.0).abs() < 0.01, "{off}");
}
