//! #95 KP-015 independent spec tests (GPU): furnace and analytic image
//! checks of the seven material kinds added for a real machine
//! (REQ-VIS-004, docs/SPEC.md §7: "distinct materials for chrome and brushed
//! steel, white and black rubber, clear and coloured plastic with printed
//! art, wireform, wood, glass and translite"). Issue acceptance: "Furnace
//! and analytic checks per new kind; glass passes >= 90 % of a red card
//! behind it; rubber has no clear-coat specular peak."
//!
//! Image policy D30 step (a) only: analytic assertions on pixels (region
//! means, peak luminance ratios, energy bounds); no stored snapshots.
//!
//! Scenes: a camera on +z looking at the origin (+x right, +y up, 40 degree
//! field of view, 128 x 128). The plane is `MeshGeometry::quad` (normal +z)
//! at z = 0, scaled to fill the view; the sphere is a UV sphere of radius
//! 0.5 at the origin. Pixel rays are cast from the public `PbrCamera`
//! fields to find which pixels see the sphere.
//!
//! Without an adapter every test prints a SKIP note and passes, unless
//! `PIN_REQUIRE_GPU=1`.
#![allow(clippy::needless_range_loop)]
#![cfg(feature = "gpu-tests")]

use std::sync::OnceLock;

use pin_render::gpu::{GpuContext, context_for_tests};
use pin_render::pbr::math::{IDENTITY, Mat4, scale_translation};
use pin_render::pbr::{
    DrawItem, Environment, FrameDesc, HdrImage, MaterialKind, MaterialParams, MeshGeometry, MeshId,
    PbrCamera, PbrRenderer, PointLight,
};

const N: u32 = 128;
const FOV_DEG: f32 = 40.0;
/// Camera distance from the origin (on +z).
const CAM_D: f32 = 2.6;
/// Sphere radius.
const R: f32 = 0.5;

/// The seven new kinds (contract order).
const NEW_KINDS: [MaterialKind; 7] = [
    MaterialKind::PaintedWood,
    MaterialKind::PowderCoatMetal,
    MaterialKind::BrushedSteel,
    MaterialKind::Glass,
    MaterialKind::Rubber,
    MaterialKind::Plastic,
    MaterialKind::Lens,
];

fn gpu() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("spec_kp015_material_kinds_gpu"))
        .as_ref()
}

macro_rules! need_gpu {
    () => {
        match gpu() {
            Some(c) => c,
            None => return,
        }
    };
}

// ---------------------------------------------------------------------------
// Geometry helpers
// ---------------------------------------------------------------------------

type V3 = [f32; 3];

fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn norm(a: V3) -> V3 {
    let l = dot(a, a).sqrt();
    [a[0] / l, a[1] / l, a[2] / l]
}

fn lum(p: [f32; 4]) -> f32 {
    0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
}

fn camera() -> PbrCamera {
    PbrCamera::look_at(
        [0.0, 0.0, CAM_D],
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        FOV_DEG.to_radians(),
        1.0,
        0.05,
        50.0,
    )
}

/// World direction through the centre of pixel (x, y).
fn pixel_ray(cam: &PbrCamera, x: u32, y: u32) -> V3 {
    let t = (0.5 * cam.fov_y).tan();
    let nx = (2.0 * (x as f32 + 0.5) / N as f32 - 1.0) * t * cam.aspect;
    let ny = (1.0 - 2.0 * (y as f32 + 0.5) / N as f32) * t;
    let v = &cam.view;
    let s = [v[0][0], v[1][0], v[2][0]];
    let u = [v[0][1], v[1][1], v[2][1]];
    let f = [-v[0][2], -v[1][2], -v[2][2]];
    norm([
        s[0] * nx + u[0] * ny + f[0],
        s[1] * nx + u[1] * ny + f[1],
        s[2] * nx + u[2] * ny + f[2],
    ])
}

/// World point on the z = 0 plane seen through the centre of pixel (x, y).
fn plane_point(cam: &PbrCamera, x: u32, y: u32) -> V3 {
    let d = pixel_ray(cam, x, y);
    let t = -cam.eye[2] / d[2];
    [cam.eye[0] + t * d[0], cam.eye[1] + t * d[1], 0.0]
}

/// Pixels whose ray hits the sphere with `n . v >= min_nv` (away from the
/// silhouette, where triangle facets and coverage alias).
fn sphere_pixels(cam: &PbrCamera, min_nv: f32) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for y in 0..N {
        for x in 0..N {
            let d = pixel_ray(cam, x, y);
            let o = cam.eye;
            let b = dot(o, d);
            let c = dot(o, o) - R * R;
            let disc = b * b - c;
            if disc <= 0.0 {
                continue;
            }
            let s = -b - disc.sqrt();
            let p = [o[0] + s * d[0], o[1] + s * d[1], o[2] + s * d[2]];
            let n = norm(p);
            let nv = -dot(n, d);
            if nv >= min_nv {
                out.push((x, y));
            }
        }
    }
    assert!(out.len() > 500, "sphere covers only {} px", out.len());
    out
}

/// Plane pixels away from the image border.
fn plane_pixels() -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for y in 8..N - 8 {
        for x in 8..N - 8 {
            out.push((x, y));
        }
    }
    out
}

fn mean_rgb(img: &HdrImage, px: &[(u32, u32)]) -> [f64; 3] {
    let mut s = [0.0f64; 3];
    for &(x, y) in px {
        let p = img.at(x, y);
        for c in 0..3 {
            s[c] += f64::from(p[c]);
        }
    }
    let n = px.len() as f64;
    [s[0] / n, s[1] / n, s[2] / n]
}

fn mean_lum(img: &HdrImage, px: &[(u32, u32)]) -> f64 {
    let m = mean_rgb(img, px);
    0.2126 * m[0] + 0.7152 * m[1] + 0.0722 * m[2]
}

/// The brightest pixel (by luminance) among `px`.
fn peak(img: &HdrImage, px: &[(u32, u32)]) -> (u32, u32, f32) {
    let mut best = (0, 0, f32::NEG_INFINITY);
    for &(x, y) in px {
        let l = lum(img.at(x, y));
        if l > best.2 {
            best = (x, y, l);
        }
    }
    best
}

/// Requirement 3 f: no NaN or infinite pixel anywhere in the image.
fn assert_finite(img: &HdrImage, what: &str) {
    for (i, p) in img.pixels.iter().enumerate() {
        assert!(
            p.iter().all(|v| v.is_finite()),
            "{what}: pixel {i} = {p:?} is not finite"
        );
    }
}

fn uniform_env(l: f32) -> Environment {
    Environment {
        sky: [l; 3],
        horizon: [l; 3],
        ground: [l; 3],
    }
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

struct Scene {
    ctx: &'static GpuContext,
    r: PbrRenderer,
    quad: MeshId,
    sphere: MeshId,
    cam: PbrCamera,
}

impl Scene {
    fn new(ctx: &'static GpuContext) -> Scene {
        let mut r = PbrRenderer::new(ctx, N, N).expect("renderer");
        let quad = r.upload_mesh(&MeshGeometry::quad(1.0)).expect("quad");
        let sphere = r
            .upload_mesh(&MeshGeometry::uv_sphere(R, 96, 48))
            .expect("sphere");
        Scene {
            ctx,
            r,
            quad,
            sphere,
            cam: camera(),
        }
    }

    fn render(
        &mut self,
        draws: &[DrawItem],
        lights: &[PointLight],
        env: Environment,
        gi: [f32; 4],
    ) -> HdrImage {
        let mut f = FrameDesc::new(&self.cam, lights, draws);
        f.environment = env;
        f.gi = gi;
        f.clear = [0.0, 0.0, 0.0, 1.0];
        let img = self.r.render_to_image(self.ctx, &f).expect("render");
        assert_eq!((img.width, img.height), (N, N));
        img
    }
}

/// A draw of `mesh` at `model` with `material`, drawn opaque or blended as
/// `transparent` says.
fn draw(mesh: MeshId, model: Mat4, material: MaterialParams, transparent: bool) -> DrawItem {
    let mut d = DrawItem::new(mesh, model, MaterialKind::PlayfieldWood);
    d.material = material;
    d.transparent = transparent;
    d.emission = 0.0;
    d
}

/// The plane, scaled to fill the view.
fn big_plane(s: &Scene, material: MaterialParams) -> DrawItem {
    draw(s.quad, scale_translation(4.0, [0.0; 3]), material, false)
}

fn sphere(s: &Scene, material: MaterialParams) -> DrawItem {
    draw(s.sphere, IDENTITY, material, false)
}

fn white(kind: MaterialKind) -> MaterialParams {
    MaterialParams {
        base_color: [1.0, 1.0, 1.0, 1.0],
        ..kind.params()
    }
}

// ---------------------------------------------------------------------------
// 3 a: furnace
// ---------------------------------------------------------------------------

/// Furnace radiance.
const FURNACE_L: f32 = 0.5;

/// REQ-VIS-004, requirement 3 a: under a uniform environment of radiance L
/// with no direct light, a white surface of every opaque new kind never
/// creates energy (region mean <= 1.02 L on a sphere, which spans every
/// view angle, and on a face-on plane); the dielectrics are not black
/// (>= 0.5 L) and brushed steel reflects something (> 0).
#[test]
fn req_vis_004_furnace_opaque_new_kinds_conserve_energy() {
    let ctx = need_gpu!();
    let mut s = Scene::new(ctx);
    let env = uniform_env(FURNACE_L);
    let sphere_px = sphere_pixels(&s.cam, 0.15);
    let plane_px = plane_pixels();
    let l = f64::from(FURNACE_L);

    // Sanity of the set-up: a white Lambert surface shows exactly L.
    let lam = MaterialParams::lambert([1.0; 3]);
    let img = s.render(&[sphere(&s, lam)], &[], env, [0.0; 4]);
    assert_finite(&img, "lambert sphere furnace");
    let lam_mean = mean_lum(&img, &sphere_px);
    println!("lambert sphere furnace {lam_mean:.4} (L = {l})");
    assert!(
        (lam_mean - l).abs() <= 0.03 * l,
        "white Lambert furnace {lam_mean} != L {l}: set-up broken"
    );

    let opaque = [
        MaterialKind::PaintedWood,
        MaterialKind::PowderCoatMetal,
        MaterialKind::BrushedSteel,
        MaterialKind::Rubber,
        MaterialKind::Plastic,
    ];
    for k in opaque {
        assert!(!k.is_transparent(), "{k:?}");
        let m = white(k);
        for (what, item, px) in [
            ("sphere", sphere(&s, m), &sphere_px),
            ("plane", big_plane(&s, m), &plane_px),
        ] {
            let img = s.render(&[item], &[], env, [0.0; 4]);
            assert_finite(&img, &format!("{k:?} {what} furnace"));
            let mean = mean_rgb(&img, px);
            println!("{k:?} {what} furnace mean {mean:.4?} (L = {l})");
            for c in 0..3 {
                assert!(
                    mean[c] <= 1.02 * l,
                    "{k:?} {what}: furnace channel {c} = {} > 1.02 L: energy created",
                    mean[c]
                );
                if k == MaterialKind::BrushedSteel {
                    assert!(mean[c] > 0.0, "{k:?} {what}: black in the furnace");
                } else {
                    assert!(
                        mean[c] >= 0.5 * l,
                        "{k:?} {what}: furnace channel {c} = {} < 0.5 L (too dark)",
                        mean[c]
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 3 b, 3 d: highlight peaks at the mirror angle
// ---------------------------------------------------------------------------

/// Pixel whose plane point is the mirror point of the highlight light.
const MIRROR_PX: (u32, u32) = (70, 58);

/// One point light placed so that the view direction of `MIRROR_PX`
/// reflects onto it (camera and light at the same height over the plane).
fn mirror_light(cam: &PbrCamera) -> PointLight {
    let p = plane_point(cam, MIRROR_PX.0, MIRROR_PX.1);
    let pos = [2.0 * p[0] - cam.eye[0], 2.0 * p[1] - cam.eye[1], cam.eye[2]];
    PointLight::new(pos, [1.0; 3], 6.0, 100.0)
}

/// The plane under the mirror light, no environment, no GI; returns the
/// image and its peak luminance.
fn mirror_peak(s: &mut Scene, material: MaterialParams, what: &str) -> f32 {
    let light = mirror_light(&s.cam);
    let item = big_plane(s, material);
    let img = s.render(&[item], &[light], Environment::BLACK, [0.0; 4]);
    assert_finite(&img, what);
    let (x, y, l) = peak(&img, &plane_pixels());
    println!("{what}: peak luminance {l:.5} at ({x}, {y})");
    assert!(l.is_finite() && l > 0.0, "{what}: black under the light");
    l
}

/// REQ-VIS-004, requirement 3 b (issue acceptance "rubber has no clear-coat
/// specular peak"): with one light at the mirror angle, the peak luminance
/// of rubber is at most 1.5 x that of a pure Lambert surface of the same
/// albedo and strictly below the clear-coated playfield wood's peak.
/// Checked for the kind's own colour and for white, red and black rubber
/// colours (rubber parameters otherwise).
#[test]
fn req_vis_004_rubber_has_no_clear_coat_peak() {
    let ctx = need_gpu!();
    let mut s = Scene::new(ctx);
    let rubber = MaterialKind::Rubber.params();
    assert_eq!(rubber.clearcoat, 0.0, "rubber must have no clear coat");
    let wood_peak = mirror_peak(&mut s, MaterialKind::PlayfieldWood.params(), "wood");
    let own = [
        rubber.base_color[0],
        rubber.base_color[1],
        rubber.base_color[2],
    ];
    let albedos = [
        ("own", own),
        ("white", [0.85, 0.85, 0.82]),
        ("red", [0.52, 0.01, 0.01]),
        ("black", [0.05, 0.05, 0.05]),
    ];
    for (name, a) in albedos {
        let m = MaterialParams {
            base_color: [a[0], a[1], a[2], 1.0],
            ..rubber
        };
        let r = mirror_peak(&mut s, m, &format!("rubber {name}"));
        let lam = mirror_peak(
            &mut s,
            MaterialParams::lambert(a),
            &format!("lambert {name}"),
        );
        let ratio = r / lam;
        println!("rubber {name}: peak / lambert peak = {ratio:.3}; wood peak {wood_peak:.4}");
        assert!(
            ratio <= 1.5,
            "rubber {name}: peak {r} is {ratio:.3} x the Lambert peak {lam} (> 1.5): a specular peak"
        );
        assert!(
            r < wood_peak,
            "rubber {name}: peak {r} not below the clear-coated wood peak {wood_peak}"
        );
    }
}

/// REQ-VIS-004 (distinct chrome and brushed steel), requirement 3 d: under
/// the same light and view, brushed steel's specular peak is lower than
/// chrome's (white and own base colours).
#[test]
fn req_vis_004_brushed_steel_peak_is_below_chrome() {
    let ctx = need_gpu!();
    let mut s = Scene::new(ctx);
    for (name, chrome, brushed) in [
        (
            "own",
            MaterialKind::ChromeSteel.params(),
            MaterialKind::BrushedSteel.params(),
        ),
        (
            "white",
            white(MaterialKind::ChromeSteel),
            white(MaterialKind::BrushedSteel),
        ),
    ] {
        let c = mirror_peak(&mut s, chrome, &format!("chrome {name}"));
        let b = mirror_peak(&mut s, brushed, &format!("brushed steel {name}"));
        assert!(
            b < c,
            "{name}: brushed steel peak {b} not below chrome peak {c}"
        );
    }
}

// ---------------------------------------------------------------------------
// 3 c: glass over a red card
// ---------------------------------------------------------------------------

/// REQ-VIS-004 (glass), requirement 3 c and the issue acceptance "glass
/// passes >= 90 % of a red card behind it": a self-lit red card (base and
/// emission red) with a Glass pane in front of it. Through the glass the red
/// channel keeps >= 0.90 of its no-glass value, and green and blue grow by at
/// most 0.05 (the pane's reflection only). Swept over the environment
/// strength (no reflection, a dim and a brighter uniform room).
#[test]
fn req_vis_004_glass_passes_ninety_percent_of_a_red_card() {
    let ctx = need_gpu!();
    let mut s = Scene::new(ctx);
    let glass = MaterialKind::Glass;
    assert!(glass.is_transparent());
    let card = MaterialParams {
        base_color: [1.0, 0.0, 0.0, 1.0],
        emissive: [1.0, 0.0, 0.0],
        specular: 0.0,
        roughness: 1.0,
        ..MaterialParams::DEFAULT
    };
    let card_item = big_plane(&s, card);
    // A 1 m pane 0.3 m in front of the card, face-on.
    let pane = DrawItem::new(s.quad, scale_translation(1.0, [0.0, 0.0, 0.3]), glass);
    assert!(pane.transparent, "DrawItem::new(Glass) is not blended");
    // Pixels that see the central half of the pane (|x|, |y| <= 0.25 at
    // z = 0.3): the projected half-width is 0.25 / (CAM_D - 0.3) / tan(20).
    let half = 0.25 / (CAM_D - 0.3) / (FOV_DEG.to_radians() * 0.5).tan() * N as f32 / 2.0;
    let (lo, hi) = (
        (N as f32 / 2.0 - half).ceil() as u32,
        (N as f32 / 2.0 + half).floor() as u32,
    );
    let mut px = Vec::new();
    for y in lo..hi {
        for x in lo..hi {
            px.push((x, y));
        }
    }
    assert!(px.len() > 100, "pane region {} px", px.len());

    for env_l in [0.0f32, 0.1, 0.3] {
        let env = uniform_env(env_l);
        let bare = s.render(&[card_item], &[], env, [0.0; 4]);
        let through = s.render(&[card_item, pane], &[], env, [0.0; 4]);
        assert_finite(&bare, "red card");
        assert_finite(&through, "red card behind glass");
        let b = mean_rgb(&bare, &px);
        let t = mean_rgb(&through, &px);
        println!("env {env_l}: card {b:.4?}, through glass {t:.4?}");
        assert!(b[0] > 0.5, "env {env_l}: the card is not red: {b:?}");
        let ratio = t[0] / b[0];
        assert!(
            ratio >= 0.90,
            "env {env_l}: glass passes {:.1} % of the red card (< 90 %)",
            ratio * 100.0
        );
        for c in 1..3 {
            assert!(
                t[c] - b[c] <= 0.05,
                "env {env_l}: channel {c} grows by {} through the glass (> 0.05)",
                t[c] - b[c]
            );
        }
        // Per pixel as well: no pixel of the region loses more than 10 %.
        for &(x, y) in &px {
            let (pb, pt) = (bare.at(x, y), through.at(x, y));
            assert!(
                f64::from(pt[0]) >= 0.90 * f64::from(pb[0]),
                "env {env_l}: pixel ({x}, {y}) red {} through glass vs {} bare",
                pt[0],
                pb[0]
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 3 e: distinctness of rubber and lacquered wood
// ---------------------------------------------------------------------------

fn room_light() -> PointLight {
    // Up, right and in front of the sphere: irradiance ~pi at the centre.
    let p = [0.9f32, 0.7, 1.6];
    PointLight::new(p, [1.0; 3], std::f32::consts::PI * dot(p, p), 20.0)
}

fn relative_difference(a: f64, b: f64) -> f64 {
    (a - b).abs() / a.max(b).max(1e-12)
}

/// REQ-VIS-004 (rubber no longer renders as lacquered wood), requirement 3
/// e: under the same light the region means of rubber and playfield wood
/// differ by more than 2 %, with each kind's own colour and with both given
/// the same base colour (so the difference is the shading, not only the
/// albedo).
#[test]
fn req_vis_004_rubber_and_playfield_wood_render_differently() {
    let ctx = need_gpu!();
    let mut s = Scene::new(ctx);
    let px = sphere_pixels(&s.cam, 0.15);
    let light = room_light();
    let rubber = MaterialKind::Rubber.params();
    let wood = MaterialKind::PlayfieldWood.params();
    let mut cases = vec![("own colours", rubber, wood)];
    for (name, a) in [
        ("rubber colour", rubber.base_color),
        ("grey", [0.5, 0.5, 0.5, 1.0]),
        ("white", [0.85, 0.85, 0.82, 1.0]),
    ] {
        cases.push((
            name,
            MaterialParams {
                base_color: a,
                ..rubber
            },
            MaterialParams {
                base_color: a,
                ..wood
            },
        ));
    }
    for (name, r, w) in cases {
        let ri = s.render(&[sphere(&s, r)], &[light], Environment::STUDIO, [0.0; 4]);
        let wi = s.render(&[sphere(&s, w)], &[light], Environment::STUDIO, [0.0; 4]);
        assert_finite(&ri, "rubber");
        assert_finite(&wi, "wood");
        let (rm, wm) = (mean_lum(&ri, &px), mean_lum(&wi, &px));
        let d = relative_difference(rm, wm);
        println!(
            "{name}: rubber {rm:.4}, wood {wm:.4}, difference {:.1} %",
            d * 100.0
        );
        assert!(
            d > 0.02,
            "{name}: rubber {rm} and wood {wm} differ by only {:.2} %",
            d * 100.0
        );
    }
}

// ---------------------------------------------------------------------------
// 3 f: every kind under room-style lighting
// ---------------------------------------------------------------------------

/// REQ-VIS-004, requirement 3 f: under the room-style lighting of the
/// existing tests (studio environment, a key light, full white GI) every
/// one of the 13 kinds renders finite pixels and is not black, on a sphere
/// and on a plane.
#[test]
fn req_vis_004_every_kind_is_finite_and_not_black_under_room_light() {
    let ctx = need_gpu!();
    let mut s = Scene::new(ctx);
    let px = sphere_pixels(&s.cam, 0.15);
    let ppx = plane_pixels();
    let light = room_light();
    let gi = [1.0, 1.0, 1.0, 1.0];
    let mut stats = Vec::new();
    for k in MaterialKind::ALL {
        let item = DrawItem::new(s.sphere, IDENTITY, k);
        let img = s.render(&[item], &[light], Environment::STUDIO, gi);
        assert_finite(&img, &format!("{k:?} sphere"));
        let m = mean_lum(&img, &px);
        let (_, _, pk) = peak(&img, &px);
        println!("{k:?}: sphere mean luminance {m:.5}, peak {pk:.5}");
        assert!(m > 1e-3, "{k:?}: the sphere renders black ({m})");

        let plane = DrawItem::new(s.quad, scale_translation(4.0, [0.0; 3]), k);
        let pimg = s.render(&[plane], &[light], Environment::STUDIO, gi);
        assert_finite(&pimg, &format!("{k:?} plane"));
        let pm = mean_lum(&pimg, &ppx);
        assert!(pm > 1e-3, "{k:?}: the plane renders black ({pm})");
        stats.push(k);
    }
    assert_eq!(stats.len(), 13);
}

/// Requirement 3 (determinism on one adapter): rendering every new kind
/// twice gives bit-identical images.
#[test]
fn req_vis_004_new_kinds_render_deterministically() {
    let ctx = need_gpu!();
    let mut s = Scene::new(ctx);
    let light = room_light();
    for k in NEW_KINDS {
        let item = DrawItem::new(s.sphere, IDENTITY, k);
        let a = s.render(&[item], &[light], Environment::STUDIO, [1.0; 4]);
        let b = s.render(&[item], &[light], Environment::STUDIO, [1.0; 4]);
        assert!(a.pixels == b.pixels, "{k:?}: two renders differ");
    }
}
