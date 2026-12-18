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

/// A nearly specular sphere maps a solid angle dΩ around the light to
/// R² dΩ / 4 of projected area. With fixed irradiance its raw HDR sum
/// should scale with the square of its pixel radius, even at showcase
/// size. Sample eighth-pixel motion and reverse the source direction.
/// An unresolved point light instead disappears between pixel centres.
#[test]
fn req_vis_004_steel_reflection_tracks_light_and_survives_subpixel_motion() {
    let Some(ctx) = gpu("steel_reflection") else {
        return;
    };
    const SIDE: u32 = 96;
    let mut r = PbrRenderer::new(ctx, SIDE, SIDE).unwrap();
    r.set_cabinet_lighting(true);
    let ball = r
        .upload_ball_sphere(&MeshGeometry::uv_sphere(1.0, 48, 24))
        .unwrap();
    let cam = PbrCamera::look_at(
        [0., 0., 2.],
        [0.; 3],
        [0., 1., 0.],
        16f32.to_radians(),
        1.,
        0.1,
        10.,
    );
    let unit = project(&cam, SIDE, SIDE, [1., 0., 0.])[0] - SIDE as f32 * 0.5;
    for sign in [-1., 1.] {
        let key = KeyLight {
            direction: [-0.6 * sign, 0.25, -1.],
            color: [1.; 3],
            irradiance: 2.,
            center: [0.; 3],
            radius: 1.,
        };
        for radius in [5., 13., 26.] {
            let mut lo = f32::INFINITY;
            let mut hi = 0.0f32;
            for step in 0..8 {
                let shift = step as f32 * 0.125;
                let mut draw = opaque(
                    ball,
                    scale_translation(radius / unit, [shift / unit, 0., 0.]),
                );
                draw.material = MaterialKind::ChromeSteel.params();
                let draws = [draw];
                let scene = black_frame(&cam, &draws);
                // Isolate the key panel from the room reflected in the steel.
                r.set_key_light(None);
                let off = r.render_to_image(ctx, &scene).unwrap();
                r.set_key_light(Some(key));
                let im = r.render_to_image(ctx, &scene).unwrap();
                let mut flux = 0.;
                let mut moment = 0.;
                for (i, p) in im.pixels.iter().enumerate() {
                    let x = (i % SIDE as usize) as f32 + 0.5 - SIDE as f32 * 0.5 - shift;
                    let reflected = lum(*p) - lum(off.pixels[i]);
                    flux += reflected;
                    moment += reflected * x;
                }
                let relative = flux / (0.94 * 2.0 * radius * radius * 0.25);
                let centre = moment * sign / (flux * radius);
                assert!((0.82..1.20).contains(&relative), "flux {relative}");
                assert!((0.19..0.33).contains(&centre), "centroid {centre}");
                lo = lo.min(relative);
                hi = hi.max(relative);
            }
            assert!(hi - lo < 0.08, "subpixel flicker {lo}..{hi}");
        }
    }
}

/// A thin luminous strip two texels across in the cube capture, much
/// less than one pixel across in the reflection. Move the camera by a
/// pixel while sampling the same probe. The reflected energy should
/// follow the solid angle of the strip and stay visible between pixels.
#[test]
fn req_vis_004_subpixel_strip_in_captured_steel_reflection() {
    use crate::reflections::{OctahedralProbes, ProbeConfig, ReflectionSource, ReflectiveBall};

    let Some(ctx) = gpu("captured_strip") else {
        return;
    };
    const SIDE: u32 = 64;
    let mut r = PbrRenderer::new(ctx, SIDE, SIDE).unwrap();
    r.set_cabinet_lighting(true);
    r.set_key_light(None);
    let ball = r
        .upload_ball_sphere(&MeshGeometry::uv_sphere(1.0, 48, 24))
        .unwrap();
    // Half extents at unit distance. Ω = 4 atan(ab / sqrt(1 + a² + b²)).
    let (a, b) = (0.03125, 0.625);
    let strip = r.upload_mesh(&cuboid([2. * a, 2. * b, 0.01])).unwrap();
    let quarter_omega = (a * b / (1. + a * a + b * b).sqrt()).atan();
    let cam = PbrCamera::look_at(
        [0., 0., 4.],
        [0.; 3],
        [0., 1., 0.],
        6f32.to_radians(),
        1.,
        0.1,
        10.,
    );
    let unit = project(&cam, SIDE, SIDE, [1., 0., 0.])[0] - SIDE as f32 * 0.5;
    // The strip behind the ball maps to the very rim. Samples outside
    // the silhouette must not repeat this strip all around the ball.
    for (radius, side) in [(4., 1.), (6., 1.), (13., 1.), (6., -1.), (13., -1.)] {
        let mut light = opaque(strip, scale_translation(1., [0., 0., side * 1.005]));
        light.material.emissive = [1.; 3];
        light.emission = 1.;
        let mut draw = opaque(ball, scale_translation(radius / unit, [0.; 3]));
        draw.material = MaterialKind::ChromeSteel.params();
        let target = ReflectiveBall {
            position: [0.; 3],
            radius: radius / unit,
            draw: 0,
        };
        let mut probes = OctahedralProbes::new(ctx, &r, ProbeConfig::default()).unwrap();
        probes
            .prepare(ctx, &mut r, &black_frame(&cam, &[draw, light]), &[target])
            .unwrap();
        let expected = quarter_omega * radius * radius * 0.94 * (1. - draw.material.roughness);
        let mut lo = f32::INFINITY;
        let mut hi = 0.0f32;
        for step in 0..8 {
            let mut shifted = cam;
            shifted.proj[2][0] -= 2. * step as f32 * 0.125 / SIDE as f32;
            let image = r
                .render_reflected_to_image(
                    ctx,
                    &black_frame(&shifted, &[draw]),
                    Some(&probes.binding()),
                )
                .unwrap();
            let relative = image.pixels.iter().copied().map(lum).sum::<f32>() / expected;
            assert!(relative.is_finite());
            lo = lo.min(relative);
            hi = hi.max(relative);
        }
        let detail = format!("{lo}..{hi} at {radius} px, side {side}");
        assert!(lo > 0.65 && hi < 1.35, "flux {detail}");
        // At grazing angles part of the footprint lies outside the
        // tessellated silhouette. Allow for the missing coverage there.
        let limit = if side > 0. { 0.20 } else { 0.35 };
        assert!(hi - lo < limit, "flicker {detail}");
    }
}

/// A regular mesh, a ball and another regular mesh in a single pass.
/// Give them identical geometry, surface properties, winding and culling.
/// Only the middle mesh should show a dark pole against white emission.
#[test]
fn req_vis_002_ball_finish_switches_between_otherwise_identical_draws() {
    let Some(ctx) = gpu("ball_finish_switch") else {
        return;
    };
    const SIDE: u32 = 41;
    const W: u32 = 3 * SIDE;
    let mut r = PbrRenderer::new(ctx, W, SIDE).unwrap();
    let sphere = MeshGeometry::uv_sphere(1.0, 48, 24);
    let regular = r.upload_mesh(&sphere).unwrap();
    let marked = r.upload_marked_ball_sphere(&sphere).unwrap();
    let cam = PbrCamera::look_at(
        [0., 0., 2.],
        [0.; 3],
        [0., 1., 0.],
        1.5f32.to_radians(),
        3.,
        0.1,
        10.,
    );
    let unit = project(&cam, W, SIDE, [1., 0., 0.])[0] - W as f32 * 0.5;
    let scale = 14. / unit;
    for samples in [1, 4] {
        r.set_msaa_samples(samples).unwrap();
        for winding in [1., -1.] {
            for double_sided in [false, true] {
                let draws = [-1., 0., 1.].map(|i| {
                    let x = i * SIDE as f32 / unit;
                    let mut model = scale_translation(scale, [x, 0., 0.]);
                    model[0][0] *= winding;
                    model[1] = [0., 0., scale, 0.];
                    model[2] = [0., -scale, 0., 0.];
                    let mut draw = opaque(if i == 0. { marked } else { regular }, model);
                    draw.material.emissive = [1.; 3];
                    draw.double_sided = double_sided;
                    draw
                });
                let image = r.render_to_image(ctx, &black_frame(&cam, &draws)).unwrap();
                let y = SIDE / 2;
                let [left, mid, right] =
                    [0, 1, 2].map(|i| lum(image.pixels[(y * W + i * SIDE + SIDE / 2) as usize]));
                assert!(
                    left > 0.99 && (0.05..0.25).contains(&mid) && right > 0.99,
                    "{samples}x, winding {winding}, double sided {double_sided}: {left} {mid} {right}"
                );
            }
        }
    }
}

/// Face either spin mark towards a narrow-angle camera, illuminate the
/// surface uniformly, and move it across a pixel. For an orthographic
/// sphere, integrating exp(-(1 - cos θ) / v) over the projected disc gives
/// 2πR²(v - v²) to exponential precision. Check this independently of the
/// actual cabinet reflections, including when the mark is subpixel.
#[test]
fn req_vis_002_spin_marks_follow_both_poles_and_keep_their_area() {
    let Some(ctx) = gpu("spin_marks") else {
        return;
    };
    const SIDE: u32 = 65;
    let mut r = PbrRenderer::new(ctx, SIDE, SIDE).unwrap();
    let sphere = MeshGeometry::uv_sphere(1.0, 48, 24);
    let plain = r.upload_ball_sphere(&sphere).unwrap();
    let marked = r.upload_marked_ball_sphere(&sphere).unwrap();
    let cam = PbrCamera::look_at(
        [0., 0., 2.],
        [0.; 3],
        [0., 1., 0.],
        1.5f32.to_radians(),
        1.,
        0.1,
        10.,
    );
    let unit = project(&cam, SIDE, SIDE, [1., 0., 0.])[0] - SIDE as f32 * 0.5;
    let center = (SIDE * SIDE / 2) as usize;
    let mut render = |id, model| {
        let mut draw = opaque(id, model);
        draw.material.emissive = [1.; 3];
        r.render_to_image(ctx, &black_frame(&cam, &[draw])).unwrap()
    };
    let side = render(marked, scale_translation(25. / unit, [0.; 3]));
    assert!(lum(side.pixels[center]) > 0.99);
    for sign in [-1., 1.] {
        for radius in [4., 8., 25.] {
            let scale = radius / unit;
            for phase in 0..4 {
                let shift = phase as f32 * 0.25 / unit;
                let mut model = scale_translation(scale, [shift, shift, 0.]);
                model[1] = [0., 0., sign * scale, 0.];
                model[2] = [0., -sign * scale, 0., 0.];
                let off = render(plain, model);
                let on = render(marked, model);
                if radius == 25. && phase == 0 {
                    // At the pole, one angular radius out and well beyond.
                    assert!((0.08..0.13).contains(&lum(on.pixels[center])));
                    assert!((0.61..0.72).contains(&lum(on.pixels[center + 5])));
                    assert!(lum(on.pixels[center + 14]) > 0.99);
                }
                let area: f32 = off
                    .pixels
                    .iter()
                    .zip(on.pixels)
                    .map(|(&a, b)| lum(a) - lum(b))
                    .sum();
                let expected = 0.91 * std::f32::consts::TAU * radius * radius * 0.02 * 0.98;
                eprintln!("mark {sign} R{radius} phase{phase} {area} vs {expected}");
                assert!(
                    (area / expected - 1.0).abs() < 0.08,
                    "{sign} R{radius} phase {phase}: {area} vs {expected}"
                );
            }
        }
    }
}

/// A ball shadows a low point light with a soft analytic shadow, and the
/// forward shader's visibility equals the CPU reference
/// (`shadows::point_light_visibility`) at floor points spanning the umbra,
/// the penumbra and the lit floor: the ratio of the contact-strength-1
/// render to the strength-0 render of a white Lambert floor lit by that
/// light alone is the light's visibility.
#[test]
fn point_light_ball_shadow_matches_cpu_reference() {
    use super::shadows::{contact_visibility, point_light_visibility};
    let Some(ctx) = gpu("point_light_ball_shadow") else {
        return;
    };
    const W: u32 = 480;
    const H: u32 = 360;
    let mut r = PbrRenderer::new(ctx, W, H).unwrap();
    let floor = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let cam = PbrCamera::look_at(
        [-0.04, -0.10, 0.26],
        [-0.04, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        40f32.to_radians(),
        W as f32 / H as f32,
        0.01,
        2.0,
    );
    let ball = ShadowSphere {
        center: [0.0, 0.0, R],
        radius: R,
    };
    r.set_contact_spheres(&[ball]);
    let light_pos = [0.06, 0.0, 0.03];
    let lights = [super::PointLight::new(light_pos, [1.0; 3], 0.05, 1.0)];
    let draws = [opaque(floor, IDENTITY)];
    let mut f = black_frame(&cam, &draws);
    f.lights = &lights;
    let [off, on] = [0.0, 1.0].map(|contact_strength| {
        r.set_shadow_settings(ShadowSettings {
            contact_strength,
            ..enabled(ShadowFilter::Hard, 512)
        });
        r.render_to_image(ctx, &f).unwrap()
    });
    save(&on, "kp016_point_light_ball_shadow.png");
    let up = [0.0, 0.0, 1.0];
    let cpu = |p: [f32; 3]| {
        let (_, visible) = contact_visibility(p, up, None, &[ball], 1.0);
        point_light_visibility(p, up, light_pos, &[ball], 1.0, visible)
    };
    let (mut umbra, mut penumbra, mut lit) = (0, 0, 0);
    for i in 0..=60 {
        for j in -14..=14 {
            let q = [-0.13 + 0.0022 * i as f32, 0.004 * j as f32, 0.0];
            let [fx, fy] = project(&cam, W, H, q);
            let (x, y) = (fx as u32, fy as u32);
            let base = lum(off.at(x, y));
            assert!(base > 1e-3, "floor not lit at {q:?}");
            let gpu_vis = lum(on.at(x, y)) / base;
            let want = cpu(q);
            // The pixel centre is within a pixel (< 1.5 mm here) of q.
            let spread = [[1.5e-3, 0.0], [-1.5e-3, 0.0], [0.0, 1.5e-3], [0.0, -1.5e-3]]
                .iter()
                .map(|d| (cpu([q[0] + d[0], q[1] + d[1], 0.0]) - want).abs())
                .fold(0.0f32, f32::max);
            assert!(
                (gpu_vis - want).abs() <= spread + 0.02,
                "{q:?}: shader {gpu_vis:.4} vs reference {want:.4} (spread {spread:.4})"
            );
            if want < 0.05 {
                umbra += 1;
            } else if want < 0.95 {
                penumbra += 1;
            } else if want == 1.0 {
                lit += 1;
            }
        }
    }
    eprintln!("point-light shadow samples: umbra {umbra}, penumbra {penumbra}, lit {lit}");
    assert!(
        umbra >= 10 && penumbra >= 20 && lit >= 50,
        "{umbra} {penumbra} {lit}"
    );
}
