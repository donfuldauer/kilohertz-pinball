//! Shadows on a real adapter (#96 KP-016, REQ-VIS-004), D30 order:
//! analytic pixel assertions first (key-light radiometry, the ball contact
//! shadow, the box shadow edge against its analytic projection for every
//! filter, PCF softening, the map-size knob, the off switch, no acne, no
//! darkening far from a ball), then the visual-checklist images (PNG files
//! in `$KP016_IMAGE_DIR`, else the system temp directory; never the
//! repository). SKIP without an adapter unless PIN_REQUIRE_GPU=1.

use super::math::{IDENTITY, Mat4, PbrCamera, scale_translation, transform_point};
use super::{
    DrawItem, Environment, FrameDesc, HdrImage, KeyLight, MaterialKind, MaterialParams,
    MeshGeometry, MeshId, PbrRenderer, ShadowFilter, ShadowSettings, ShadowSphere, model_view_proj,
};
use crate::gpu::{GpuContext, shared_context_for_tests};

fn gpu(test: &str) -> Option<&'static GpuContext> {
    shared_context_for_tests(test)
}

fn lum(p: [f32; 4]) -> f32 {
    0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
}

fn white() -> MaterialParams {
    MaterialParams::lambert([1.0; 3])
}

fn opaque(mesh: MeshId, model: Mat4) -> DrawItem {
    DrawItem {
        mesh,
        model,
        material: white(),
        transparent: false,
        emission: 0.0,
        double_sided: false,
    }
}

fn black_frame<'a>(cam: &'a PbrCamera, draws: &'a [DrawItem]) -> FrameDesc<'a> {
    FrameDesc {
        camera: cam,
        lights: &[],
        draws,
        environment: Environment::BLACK,
        gi: [0.0; 4],
        clear: [0.0, 0.0, 0.0, 1.0],
    }
}

/// An axis-aligned box `size` centred on the origin (outward normals).
fn cuboid(size: [f32; 3]) -> MeshGeometry {
    let h = size.map(|s| 0.5 * s);
    let mut m = MeshGeometry::default();
    // (normal axis, sign)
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
            // (u, v, axis) is right-handed: CCW seen from +axis.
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

/// Pixel coordinates (x right, y down; pixel `i` spans `i..i + 1`) of
/// world point `p`.
fn project(cam: &PbrCamera, w: u32, h: u32, p: [f32; 3]) -> [f32; 2] {
    let m = model_view_proj(cam, &IDENTITY);
    let c = transform_point(&m, p);
    let cw = m[0][3] * p[0] + m[1][3] * p[1] + m[2][3] * p[2] + m[3][3];
    let (x, y) = (c[0] / cw, c[1] / cw);
    [(x + 1.0) * 0.5 * w as f32, (1.0 - y) * 0.5 * h as f32]
}

/// Directory of the visual-checklist images.
fn image_dir() -> std::path::PathBuf {
    let dir = std::env::var_os("KP016_IMAGE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("kp016_visual"));
    std::fs::create_dir_all(&dir).expect("visual dir");
    dir
}

fn save(img: &HdrImage, name: &str) {
    let path = image_dir().join(name);
    image::save_buffer(
        &path,
        &img.to_srgb8(),
        img.width,
        img.height,
        image::ExtendedColorType::Rgba8,
    )
    .expect("write png");
    println!("[kp016] wrote {}", path.display());
}

fn enabled(filter: ShadowFilter, map_size: u32) -> ShadowSettings {
    ShadowSettings {
        enabled: true,
        map_size,
        filter,
        ..ShadowSettings::OFF
    }
}

/// REQ-VIS-004 requirement 1: the key light alone (shadows off) is an
/// unshadowed directional light through the shared BRDF: a white Lambert
/// floor facing it reflects `E / π`, at 60° incidence `E cos 60° / π`;
/// `None` removes it again.
#[test]
fn req_vis_004_key_light_radiometry() {
    let Some(ctx) = gpu("req_vis_004_key_light_radiometry") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, 64, 64).unwrap();
    let floor = r.upload_mesh(&MeshGeometry::quad(4.0)).unwrap();
    let cam = PbrCamera::look_at(
        [0.0, 0.0, 1.0],
        [0.0; 3],
        [0.0, 1.0, 0.0],
        40f32.to_radians(),
        1.0,
        0.1,
        10.0,
    );
    let draws = [opaque(floor, IDENTITY)];
    let e = 2.0;
    for (dir, cos) in [
        ([0.0, 0.0, -5.0], 1.0),
        ([3f32.sqrt() / 2.0, 0.0, -0.5], 0.5),
    ] {
        r.set_key_light(Some(KeyLight {
            direction: dir,
            color: [1.0, 0.5, 0.25],
            irradiance: e,
            center: [0.0; 3],
            radius: 1.0,
        }));
        let img = r.render_to_image(ctx, &black_frame(&cam, &draws)).unwrap();
        let m = img.region_mean(16, 16, 48, 48);
        let expect = e * cos / core::f32::consts::PI;
        for (c, k) in [(m[0], 1.0), (m[1], 0.5), (m[2], 0.25)] {
            assert!(
                (c - expect * k).abs() <= 0.01 * expect,
                "{m:?} vs {expect} (cos {cos})"
            );
        }
    }
    r.set_key_light(None);
    let img = r.render_to_image(ctx, &black_frame(&cam, &draws)).unwrap();
    assert_eq!(img.region_mean(0, 0, 64, 64)[0], 0.0);
}

/// The box-shadow scene of the edge tests at 1920×1080: a white Lambert
/// floor, a 0.1 × 0.1 × 0.05 m box on it, the key light travelling along
/// +x at 45° below the horizontal, a top-down camera 0.6 m above the
/// shadow edge (the box's top right edge projected along the light).
struct EdgeScene {
    r: PbrRenderer,
    cam: PbrCamera,
    draws: [DrawItem; 2],
}

const EDGE_W: u32 = 1920;
const EDGE_H: u32 = 1080;
const BOX_H: f32 = 0.05;
const BOX_HALF: f32 = 0.05;

impl EdgeScene {
    fn new(ctx: &GpuContext) -> EdgeScene {
        let mut r = PbrRenderer::new(ctx, EDGE_W, EDGE_H).unwrap();
        let floor = r.upload_mesh(&MeshGeometry::quad(2.0)).unwrap();
        let boxed = r
            .upload_mesh(&cuboid([2.0 * BOX_HALF, 2.0 * BOX_HALF, BOX_H]))
            .unwrap();
        let edge_x = BOX_HALF + BOX_H;
        let cam = PbrCamera::look_at(
            [edge_x, 0.0, 0.6],
            [edge_x, 0.0, 0.0],
            [0.0, 1.0, 0.0],
            30f32.to_radians(),
            EDGE_W as f32 / EDGE_H as f32,
            0.05,
            5.0,
        );
        r.set_key_light(Some(KeyLight {
            direction: [1.0, 0.0, -1.0],
            color: [1.0; 3],
            irradiance: 3.0,
            center: [edge_x, 0.0, 0.0],
            radius: 0.2,
        }));
        let draws = [
            opaque(floor, IDENTITY),
            opaque(boxed, scale_translation(1.0, [0.0, 0.0, 0.5 * BOX_H])),
        ];
        EdgeScene { r, cam, draws }
    }

    fn render(&mut self, ctx: &GpuContext, s: ShadowSettings) -> HdrImage {
        self.r.set_shadow_settings(s);
        let frame = black_frame(&self.cam, &self.draws);
        self.r.render_to_image(ctx, &frame).unwrap()
    }

    /// The analytic pixel column of the shadow edge (x = 0.05 + 0.05 on
    /// the floor).
    fn edge_px(&self) -> f32 {
        project(&self.cam, EDGE_W, EDGE_H, [BOX_HALF + BOX_H, 0.0, 0.0])[0]
    }
}

/// Luminance profile of rows `y0..y1` (mean per column) over columns
/// `x0..x1`.
fn profile(img: &HdrImage, x0: u32, x1: u32, y0: u32, y1: u32) -> Vec<f32> {
    (x0..x1)
        .map(|x| (y0..y1).map(|y| lum(img.at(x, y))).sum::<f32>() / (y1 - y0) as f32)
        .collect()
}

/// Sub-pixel position (pixel-centre coordinates, column `x0 + i` at
/// `x0 + i + 0.5`) where the rising `profile` first crosses `level`.
fn crossing(profile: &[f32], x0: u32, level: f32) -> f32 {
    for i in 1..profile.len() {
        let (a, b) = (profile[i - 1], profile[i]);
        if a < level && b >= level {
            let t = (level - a) / (b - a);
            return x0 as f32 + i as f32 - 0.5 + t;
        }
    }
    panic!("no crossing of {level}");
}

/// REQ-VIS-004 requirements 2–4 and 6 (issue acceptance: "a box between
/// the key light and the floor casts a shadow whose edge lies within 2 px
/// of the analytic projection at 1080p"): for Hard, Pcf3x3 and Pcf5x5 the
/// 50 % crossing is within 2 px of the projected box edge; the 10–90 %
/// width grows Hard < Pcf3x3 < Pcf5x5; the 50 % point moves at most
/// 0.25 px between filters; the lit floor at 45° shows no acne (uniform
/// within 0.5 %); the shadow is dark; the 256-texel map gives a wider edge
/// than the 2048 one; with shadows off the floor is uniformly lit.
#[test]
fn req_vis_004_box_shadow_edge_matches_projection() {
    let Some(ctx) = gpu("req_vis_004_box_shadow_edge_matches_projection") else {
        return;
    };
    let mut scene = EdgeScene::new(ctx);
    let edge = scene.edge_px();
    let (y0, y1) = (EDGE_H / 2 - 20, EDGE_H / 2 + 20);
    let x0 = (edge - 120.0) as u32;
    let x1 = (edge + 120.0) as u32;
    let lit_expect = 3.0 * core::f32::consts::FRAC_1_SQRT_2 / core::f32::consts::PI;
    let mut mids = Vec::new();
    let mut widths = Vec::new();
    let mut images = Vec::new();
    for filter in [
        ShadowFilter::Hard,
        ShadowFilter::Pcf3x3,
        ShadowFilter::Pcf5x5,
    ] {
        let img = scene.render(ctx, enabled(filter, 2048));
        let p = profile(&img, x0, x1, y0, y1);
        // Lit floor right of the edge: E cos 45° / π, uniform (no acne).
        let lit = &p[p.len() - 60..];
        let (lo, hi) = lit
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(v), b.max(v)));
        assert!(
            (lo - lit_expect).abs() < 0.01 * lit_expect && hi - lo < 0.005 * lit_expect,
            "{filter:?}: lit floor {lo}..{hi}, expected {lit_expect}"
        );
        // Wide lit region far right, full-image rows: no acne anywhere.
        let wide = profile(&img, x1, EDGE_W - 10, 100, EDGE_H - 100);
        let (wlo, whi) = wide
            .iter()
            .fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(v), b.max(v)));
        assert!(
            whi - wlo < 0.005 * lit_expect,
            "{filter:?}: acne {wlo}..{whi}"
        );
        // Shadowed floor left of the edge: dark.
        let shadow = p[..40].iter().sum::<f32>() / 40.0;
        assert!(shadow < 0.02 * lit_expect, "{filter:?}: shadow {shadow}");
        let full = lit.iter().sum::<f32>() / lit.len() as f32;
        let c10 = crossing(&p, x0, 0.1 * full);
        let c50 = crossing(&p, x0, 0.5 * full);
        let c90 = crossing(&p, x0, 0.9 * full);
        println!(
            "[kp016 edge] {filter:?}: 50% at {c50:.3} px (analytic {edge:.3}), 10-90% width {:.3} px",
            c90 - c10
        );
        assert!(
            (c50 - edge).abs() <= 2.0,
            "{filter:?}: edge {c50} vs {edge}"
        );
        mids.push(c50);
        widths.push(c90 - c10);
        images.push(img);
    }
    assert!(
        widths[0] < widths[1] && widths[1] < widths[2],
        "widths {widths:?}"
    );
    for m in &mids[1..] {
        assert!((m - mids[0]).abs() <= 0.25, "50% points {mids:?}");
    }
    // Map size knob: 256 texels give a much wider edge.
    let coarse = scene.render(ctx, enabled(ShadowFilter::Hard, 256));
    assert_eq!(scene.r.shadow_map_size(), Some(256));
    let p = profile(&coarse, x0, x1, y0, y1);
    let full = p[p.len() - 20..].iter().sum::<f32>() / 20.0;
    let w256 = crossing(&p, x0, 0.9 * full) - crossing(&p, x0, 0.1 * full);
    println!("[kp016 edge] Hard 256: width {w256:.3} px");
    assert!(w256 > 2.0 * widths[0], "{w256} vs {}", widths[0]);
    // Off switch with the key light still set: no shadow, uniform floor.
    let off = scene.render(ctx, ShadowSettings::OFF);
    assert_eq!(scene.r.shadow_map_size(), None);
    let p = profile(&off, x0, x1, y0, y1);
    let (lo, hi) = p
        .iter()
        .fold((f32::MAX, f32::MIN), |(a, b), &v| (a.min(v), b.max(v)));
    assert!(
        (lo - lit_expect).abs() < 0.01 * lit_expect && hi - lo < 0.005 * lit_expect,
        "off: {lo}..{hi}"
    );
    // Visual checklist (iii): Hard / Pcf3x3 / Pcf5x5 side by side (crops
    // around the edge).
    let crop = |img: &HdrImage| {
        let (cx, cy) = (edge as u32, EDGE_H / 2);
        let (w, h) = (480u32, 540u32);
        let mut pixels = Vec::with_capacity((w * h) as usize);
        for y in cy - h / 2..cy + h / 2 {
            for x in cx - w / 2..cx + w / 2 {
                pixels.push(img.at(x, y));
            }
        }
        HdrImage {
            width: w,
            height: h,
            pixels,
        }
    };
    let crops: Vec<HdrImage> = images.iter().map(crop).collect();
    let mut pixels = Vec::new();
    for y in 0..crops[0].height {
        for c in &crops {
            for x in 0..c.width {
                pixels.push(c.at(x, y));
            }
        }
    }
    save(
        &HdrImage {
            width: crops[0].width * 3,
            height: crops[0].height,
            pixels,
        },
        "kp016_box_hard_pcf3_pcf5.png",
    );
    save(&images[1], "kp016_box_pcf3x3_full.png");
}

/// The ball scene: a white Lambert floor, a white ball of radius `R`
/// centred `1.5 R` above it, the key light straight down, a camera at 35°
/// elevation in front (−y).
const R: f32 = 0.0135;
const BALL_W: u32 = 480;
const BALL_H: u32 = 320;

fn ball_camera() -> PbrCamera {
    let d = 12.0 * R;
    let el = 35f32.to_radians();
    PbrCamera::look_at(
        [0.0, -d * el.cos(), d * el.sin()],
        [2.0 * R, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        40f32.to_radians(),
        BALL_W as f32 / BALL_H as f32,
        0.01,
        2.0,
    )
}

/// REQ-VIS-004 requirement 5 (issue acceptance: "the region under a ball
/// lit from straight above is ≥ 30 % darker than a reference region with a
/// smooth falloff"): the floor under the ball is ≥ 30 % darker than the
/// floor 5 radii away; along +x from under the ball the luminance rises
/// monotonically (1 % noise) with no step above 15 % of the reference
/// between adjacent pixels (the ball is drawn, so it is in the map too:
/// the map and the analytic term combine with `min`). A ball 6 radii above
/// the floor adds no contact darkening (brief test 8).
#[test]
fn req_vis_004_ball_contact_shadow() {
    let Some(ctx) = gpu("req_vis_004_ball_contact_shadow") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, BALL_W, BALL_H).unwrap();
    let floor = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let ball = r
        .upload_mesh(&MeshGeometry::uv_sphere(1.0, 48, 24))
        .unwrap();
    let cam = ball_camera();
    let centre = [0.0, 0.0, 1.5 * R];
    let draws = [
        opaque(floor, IDENTITY),
        opaque(ball, scale_translation(R, centre)),
    ];
    r.set_key_light(Some(KeyLight {
        direction: [0.0, 0.0, -1.0],
        color: [1.0; 3],
        irradiance: 3.0,
        center: [0.0; 3],
        radius: 0.1,
    }));
    r.set_contact_spheres(&[ShadowSphere {
        center: centre,
        radius: R,
    }]);
    let mut env_frame = black_frame(&cam, &draws);
    env_frame.environment = Environment {
        sky: [0.05; 3],
        horizon: [0.05; 3],
        ground: [0.05; 3],
    };
    for (settings, label) in [
        (enabled(ShadowFilter::Pcf3x3, 2048), "map + contact"),
        (
            ShadowSettings {
                filter: ShadowFilter::Pcf5x5,
                ..enabled(ShadowFilter::Pcf3x3, 1024)
            },
            "map 1024 pcf5 + contact",
        ),
    ] {
        r.set_shadow_settings(settings);
        let img = r.render_to_image(ctx, &env_frame).unwrap();
        let under = project(&cam, BALL_W, BALL_H, [0.0, 0.0, 0.0]);
        let refp = project(&cam, BALL_W, BALL_H, [5.0 * R, 0.0, 0.0]);
        let reg = |p: [f32; 2]| {
            let (x, y) = (p[0] as u32, p[1] as u32);
            lum(img.region_mean(x - 2, y - 2, x + 3, y + 3))
        };
        let (l_under, l_ref) = (reg(under), reg(refp));
        println!("[kp016 ball] {label}: under {l_under}, reference {l_ref}");
        assert!(l_under <= 0.7 * l_ref, "{label}: {l_under} vs {l_ref}");
        // Radial profile along +x (screen-horizontal through `under`).
        let y = under[1] as u32;
        let xa = under[0] as u32;
        let xb = refp[0] as u32;
        let p: Vec<f32> = (xa..=xb).map(|x| lum(img.at(x, y))).collect();
        for w in p.windows(2) {
            assert!(w[1] >= w[0] - 0.01 * l_ref, "{label}: not monotone {p:?}");
            assert!(w[1] - w[0] <= 0.15 * l_ref, "{label}: step {p:?}");
        }
        if label == "map + contact" {
            save(&img, "kp016_ball_contact_closeup.png");
        }
    }
    // A ball 6 radii above the floor: the contact term does not darken it
    // (the map still casts its shadow, so compare against no spheres with
    // the map off: contact on vs contact off).
    let high = [0.0, 0.0, 6.0 * R];
    let draws_high = [
        opaque(floor, IDENTITY),
        opaque(ball, scale_translation(R, high)),
    ];
    let mut frame = black_frame(&cam, &draws_high);
    frame.environment = env_frame.environment;
    r.set_shadow_settings(enabled(ShadowFilter::Pcf3x3, 2048));
    r.set_contact_spheres(&[]);
    let without = r.render_to_image(ctx, &frame).unwrap();
    r.set_contact_spheres(&[ShadowSphere {
        center: high,
        radius: R,
    }]);
    let with = r.render_to_image(ctx, &frame).unwrap();
    let under = project(&cam, BALL_W, BALL_H, [0.0, 0.0, 0.0]);
    let (x, y) = (under[0] as u32, under[1] as u32);
    let a = with.region_mean(x - 20, y - 5, x + 20, y + 5);
    let b = without.region_mean(x - 20, y - 5, x + 20, y + 5);
    assert_eq!(a, b, "a ball 6 radii away darkens the floor");
}

/// REQ-VIS-004: the contact term without a key light (ambient only) and
/// without a map (key light set, map caster absent because the ball is
/// not drawn): the floor near the sphere is darker than far away, and the
/// unshadowed-key + contact path combines with `min` (the region under the
/// sphere is never darker than with the map alone plus contact).
#[test]
fn req_vis_004_contact_terms_without_map_caster() {
    let Some(ctx) = gpu("req_vis_004_contact_terms_without_map_caster") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, BALL_W, BALL_H).unwrap();
    let floor = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let cam = ball_camera();
    let draws = [opaque(floor, IDENTITY)];
    let centre = [0.0, 0.0, 1.5 * R];
    let mut frame = black_frame(&cam, &draws);
    frame.environment = Environment {
        sky: [0.5; 3],
        horizon: [0.5; 3],
        ground: [0.5; 3],
    };
    r.set_shadow_settings(enabled(ShadowFilter::Hard, 512));
    r.set_contact_spheres(&[ShadowSphere {
        center: centre,
        radius: R,
    }]);
    let under = project(&cam, BALL_W, BALL_H, [0.0, 0.0, 0.0]);
    let far = project(&cam, BALL_W, BALL_H, [5.0 * R, 0.0, 0.0]);
    let reg = |img: &HdrImage, p: [f32; 2]| {
        let (x, y) = (p[0] as u32, p[1] as u32);
        lum(img.region_mean(x - 2, y - 2, x + 3, y + 3))
    };
    // Ambient only.
    let amb = r.render_to_image(ctx, &frame).unwrap();
    let (u, f) = (reg(&amb, under), reg(&amb, far));
    println!("[kp016 contact] ambient only: under {u}, far {f}");
    assert!(u < 0.8 * f && f > 0.0);
    // Strength 0: no darkening.
    r.set_shadow_settings(ShadowSettings {
        contact_strength: 0.0,
        ..enabled(ShadowFilter::Hard, 512)
    });
    let none = r.render_to_image(ctx, &frame).unwrap();
    assert!((reg(&none, under) - reg(&none, far)).abs() < 0.01 * f);
    // Key light + contact, the ball not drawn (nothing in the map): the
    // analytic term alone shadows the key light.
    r.set_shadow_settings(enabled(ShadowFilter::Hard, 512));
    r.set_key_light(Some(KeyLight {
        direction: [0.0, 0.0, -1.0],
        color: [1.0; 3],
        irradiance: 3.0,
        center: [0.0; 3],
        radius: 0.1,
    }));
    frame.environment = Environment::BLACK;
    let key = r.render_to_image(ctx, &frame).unwrap();
    let (u, f) = (reg(&key, under), reg(&key, far));
    println!("[kp016 contact] key only: under {u}, far {f}");
    assert!(u < 0.05 * f, "{u} vs {f}");
    assert!((f - 3.0 / core::f32::consts::PI).abs() < 0.01 * f);
    // contact_shadows off: no analytic shadow (and nothing in the map).
    r.set_shadow_settings(ShadowSettings {
        contact_shadows: false,
        ..enabled(ShadowFilter::Hard, 512)
    });
    let off = r.render_to_image(ctx, &frame).unwrap();
    assert!((reg(&off, under) - reg(&off, far)).abs() < 0.01 * f);
}

/// REQ-VIS-004: probe faces (`encode_to_target`) render the key light
/// unshadowed even with shadows enabled, and the main pass still renders
/// the shadow afterwards; transparent draws cast no map shadow.
#[test]
fn req_vis_004_probe_faces_and_transparent_draws_cast_no_map_shadow() {
    let Some(ctx) = gpu("req_vis_004_probe_faces_and_transparent_draws") else {
        return;
    };
    let (w, h) = (96u32, 96u32);
    let mut r = PbrRenderer::new(ctx, w, h).unwrap();
    let floor = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let plate = r.upload_mesh(&MeshGeometry::quad(0.2)).unwrap();
    let cam = PbrCamera::look_at(
        [0.0, 0.0, 1.0],
        [0.0; 3],
        [0.0, 1.0, 0.0],
        30f32.to_radians(),
        1.0,
        0.1,
        5.0,
    );
    // A plate 0.1 m above the floor, left of the view centre; the light
    // travels along +x at 45°, so its shadow falls 0.1 m to the right.
    let light = KeyLight {
        direction: [1.0, 0.0, -1.0],
        color: [1.0; 3],
        irradiance: 2.0,
        center: [0.0; 3],
        radius: 0.4,
    };
    r.set_key_light(Some(light));
    r.set_shadow_settings(enabled(ShadowFilter::Pcf3x3, 1024));
    let plate_model = scale_translation(1.0, [-0.15, 0.0, 0.1]);
    let mut draws = [opaque(floor, IDENTITY), opaque(plate, plate_model)];
    // Floor point in the plate's shadow: (-0.15 + 0.1, 0, 0) = (-0.05, 0, 0).
    let sp = project(&cam, w, h, [-0.05, 0.0, 0.0]);
    let lp = project(&cam, w, h, [0.2, 0.0, 0.0]);
    let reg = |img: &HdrImage, p: [f32; 2]| {
        let (x, y) = (p[0] as u32, p[1] as u32);
        lum(img.region_mean(x - 1, y - 1, x + 2, y + 2))
    };
    let img = r.render_to_image(ctx, &black_frame(&cam, &draws)).unwrap();
    let (s, l) = (reg(&img, sp), reg(&img, lp));
    assert!(s < 0.05 * l, "opaque plate shadow {s} vs {l}");
    // Probe face: an external target, the same frame.
    let size = wgpu::Extent3d {
        width: w,
        height: h,
        depth_or_array_layers: 1,
    };
    let device = ctx.device();
    let color = device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some("kp016 probe colour"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: super::HDR_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let depth = device.create_texture(&wgpu::TextureDescriptor {
        texture_binding_view_dimension: None,
        label: Some("kp016 probe depth"),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: super::DEPTH_FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
        view_formats: &[],
    });
    let cv = color.create_view(&Default::default());
    let dv = depth.create_view(&Default::default());
    let mut enc = device.create_command_encoder(&Default::default());
    r.encode_to_target(
        &mut enc,
        &black_frame(&cam, &draws),
        &super::ExternalTarget {
            color: &cv,
            depth: &dv,
            width: w,
            height: h,
        },
    );
    let probe = read_texture(ctx, enc, &color, w, h);
    let (s, l) = (reg(&probe, sp), reg(&probe, lp));
    assert!((s - l).abs() < 0.01 * l && l > 0.1, "probe face {s} vs {l}");
    // The main pass afterwards is shadowed again.
    let img = r.render_to_image(ctx, &black_frame(&cam, &draws)).unwrap();
    assert!(reg(&img, sp) < 0.05 * reg(&img, lp));
    // A transparent plate casts no map shadow.
    draws[1].transparent = true;
    let img = r.render_to_image(ctx, &black_frame(&cam, &draws)).unwrap();
    let (s, l) = (reg(&img, sp), reg(&img, lp));
    assert!((s - l).abs() < 0.01 * l, "transparent plate {s} vs {l}");
}

/// Submits `enc` after copying `tex` (Rgba16Float) and decodes it.
fn read_texture(
    ctx: &GpuContext,
    mut enc: wgpu::CommandEncoder,
    tex: &wgpu::Texture,
    w: u32,
    h: u32,
) -> HdrImage {
    let device = ctx.device();
    let row = w as usize * 8;
    let padded = row.div_ceil(256) * 256;
    let buf = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("kp016 readback"),
        size: (padded * h as usize) as u64,
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    enc.copy_texture_to_buffer(
        wgpu::TexelCopyTextureInfo {
            texture: tex,
            mip_level: 0,
            origin: wgpu::Origin3d::ZERO,
            aspect: wgpu::TextureAspect::All,
        },
        wgpu::TexelCopyBufferInfo {
            buffer: &buf,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(padded as u32),
                rows_per_image: Some(h),
            },
        },
        tex.size(),
    );
    ctx.queue().submit([enc.finish()]);
    let (tx, rx) = std::sync::mpsc::channel();
    buf.map_async(wgpu::MapMode::Read, .., move |r| {
        let _ = tx.send(r);
    });
    crate::gpu::finish_map(device, &buf, &rx, crate::gpu::READBACK_WAIT_TIMEOUT).unwrap();
    let mapped = buf.get_mapped_range(..).unwrap();
    let mut pixels = Vec::new();
    for y in 0..h as usize {
        for px in mapped[y * padded..y * padded + row].chunks_exact(8) {
            let c = |k: usize| {
                super::renderer::f16_to_f32(u16::from_le_bytes([px[2 * k], px[2 * k + 1]]))
            };
            pixels.push([c(0), c(1), c(2), c(3)]);
        }
    }
    drop(mapped);
    buf.unmap();
    HdrImage {
        width: w,
        height: h,
        pixels,
    }
}

/// Visual checklist (i) and (ii): a ball on a playfield-sized floor, the
/// key light at 60° elevation, contact shadows on and shadows off, at
/// 1920×1080 (STUDIO environment, so the ambient contact term shows).
/// Analytic guard: the shadowed floor beside the ball is darker with
/// shadows on than off, and the far floor is the same.
#[test]
fn req_vis_004_visual_checklist_ball_on_playfield() {
    let Some(ctx) = gpu("req_vis_004_visual_checklist_ball_on_playfield") else {
        return;
    };
    let (w, h) = (1920u32, 1080u32);
    let mut r = PbrRenderer::new(ctx, w, h).unwrap();
    let floor = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let ball = r
        .upload_mesh(&MeshGeometry::uv_sphere(1.0, 48, 24))
        .unwrap();
    let post = r.upload_mesh(&cuboid([0.02, 0.02, 0.06])).unwrap();
    let cam = PbrCamera::look_at(
        [0.0, -0.32, 0.22],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        45f32.to_radians(),
        w as f32 / h as f32,
        0.02,
        5.0,
    );
    let centre = [0.0, 0.0, R];
    let floor_model: Mat4 = [
        [0.52, 0.0, 0.0, 0.0],
        [0.0, 1.07, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.3, 0.0, 1.0],
    ];
    let mut floor_draw = DrawItem::new(floor, floor_model, MaterialKind::PlayfieldWood);
    floor_draw.material.base_color = [0.8, 0.8, 0.78, 1.0];
    let draws = [
        floor_draw,
        DrawItem::new(
            ball,
            scale_translation(R, centre),
            MaterialKind::ChromeSteel,
        ),
        opaque(post, scale_translation(1.0, [0.08, 0.05, 0.03])),
    ];
    let el = 60f32.to_radians();
    r.set_key_light(Some(KeyLight {
        direction: [0.866 * el.cos(), -0.5 * el.cos(), -el.sin()],
        color: [1.0, 0.97, 0.92],
        irradiance: 2.5,
        center: [0.0, 0.3, 0.0],
        radius: 0.6,
    }));
    r.set_contact_spheres(&[ShadowSphere {
        center: centre,
        radius: R,
    }]);
    let mut frame = FrameDesc::new(&cam, &[], &draws);
    frame.environment = Environment {
        sky: [0.1, 0.1, 0.11],
        horizon: [0.25, 0.25, 0.25],
        ground: [0.02, 0.02, 0.02],
    };
    r.set_shadow_settings(enabled(ShadowFilter::Pcf3x3, 2048));
    let on = r.render_to_image(ctx, &frame).unwrap();
    r.set_shadow_settings(ShadowSettings::OFF);
    let off = r.render_to_image(ctx, &frame).unwrap();
    save(&on, "kp016_ball_playfield_shadows_on.png");
    save(&off, "kp016_ball_playfield_shadows_off.png");
    // A floor point in the ball's shadow, beside the ball as seen from
    // the camera: the shadow ellipse's centre (the ball centre projected
    // along the light) plus 0.8 of its semi-major axis (R / sin el) along
    // the light's ground direction.
    let d = [0.866 * el.cos(), -0.5 * el.cos(), -el.sin()];
    let k = R / el.sin();
    let g = [0.866, -0.5];
    let shadow_pt = [d[0] * k + 0.8 * k * g[0], d[1] * k + 0.8 * k * g[1], 0.0];
    let sp = project(&cam, w, h, shadow_pt);
    let far = project(&cam, w, h, [-0.15, 0.2, 0.0]);
    let reg = |img: &HdrImage, p: [f32; 2]| {
        let (x, y) = (p[0] as u32, p[1] as u32);
        lum(img.region_mean(x - 2, y - 2, x + 3, y + 3))
    };
    let (s_on, s_off) = (reg(&on, sp), reg(&off, sp));
    let (f_on, f_off) = (reg(&on, far), reg(&off, far));
    println!("[kp016 visual] shadow {s_on} (off {s_off}), far {f_on} (off {f_off})");
    assert!(s_on < 0.6 * s_off, "{s_on} vs {s_off}");
    assert!((f_on - f_off).abs() <= 0.01 * f_off, "{f_on} vs {f_off}");
}

#[test]
fn review497_half_strength_is_midway_for_cabinet_lighting() {
    let Some(ctx) = gpu("review497_half_strength") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, BALL_W, BALL_H).unwrap();
    r.set_cabinet_lighting(true);
    let floor = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let cam = ball_camera();
    let draws = [opaque(floor, IDENTITY)];
    let s = ShadowSphere {
        center: [0., 0., R],
        radius: R,
    };
    let mut spheres = vec![ShadowSphere { radius: 0., ..s }; super::MAX_SHADOW_SPHERES];
    spheres.push(s);
    r.set_contact_spheres(&spheres);
    assert_eq!(r.contact_spheres(), &[s]);
    let lights = [super::PointLight::new([0., 0., 0.25], [1.; 3], 0.5, 0.6)];
    let [x, y] = project(&cam, BALL_W, BALL_H, [0.; 3]).map(|v| v as u32);
    for direct in [false, true] {
        let mut f = black_frame(&cam, &draws);
        if direct {
            f.lights = &lights;
        } else {
            f.environment = Environment::STUDIO;
        }
        let [off, half, full] = [0.0, 0.5, 1.0].map(|contact_strength| {
            r.set_shadow_settings(ShadowSettings {
                contact_strength,
                ..enabled(ShadowFilter::Hard, 512)
            });
            lum(r.render_to_image(ctx, &f).unwrap().at(x, y))
        });
        assert!(off > 0.01 && full < off * 0.1);
        assert!(
            (half - 0.5 * (off + full)).abs() < 0.005 * off,
            "{off} {half} {full}"
        );
    }
}
