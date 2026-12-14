//! The material kinds of #95 KP-015 on a real adapter (REQ-VIS-004), D30
//! order: analytic pixel assertions first (furnace energy conservation,
//! the rubber highlight, glass over a red card, brushed against chrome),
//! then the sample images of the visual checklist (PNG files in
//! `$KP015_IMAGE_DIR`, else the system temp directory; never the
//! repository). SKIP without an adapter unless PIN_REQUIRE_GPU=1.

use super::math::{IDENTITY, Mat4, PbrCamera, scale_translation};
use super::{
    DrawItem, Environment, FrameDesc, HdrImage, MaterialKind, MaterialParams, MeshGeometry, MeshId,
    PbrRenderer, PointLight,
};
use crate::gpu::{GpuContext, shared_context_for_tests};

/// The seven kinds of #95 KP-015.
const NEW_KINDS: [MaterialKind; 7] = [
    MaterialKind::PaintedWood,
    MaterialKind::PowderCoatMetal,
    MaterialKind::BrushedSteel,
    MaterialKind::Glass,
    MaterialKind::Rubber,
    MaterialKind::Plastic,
    MaterialKind::Lens,
];

fn gpu(test: &str) -> Option<&'static GpuContext> {
    shared_context_for_tests(test)
}

fn lum(p: [f32; 4]) -> f32 {
    0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2]
}

fn draw(mesh: MeshId, model: Mat4, material: MaterialParams, transparent: bool) -> DrawItem {
    DrawItem {
        mesh,
        model,
        material,
        transparent,
        emission: 0.0,
        double_sided: false,
    }
}

fn frame<'a>(
    cam: &'a PbrCamera,
    lights: &'a [PointLight],
    draws: &'a [DrawItem],
    environment: Environment,
) -> FrameDesc<'a> {
    FrameDesc {
        camera: cam,
        lights,
        draws,
        environment,
        gi: [0.0; 4],
        clear: [0.0, 0.0, 0.0, 1.0],
    }
}

/// Directory of the visual-checklist images.
fn image_dir() -> std::path::PathBuf {
    let dir = std::env::var_os("KP015_IMAGE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("kp015_visual"));
    std::fs::create_dir_all(&dir).expect("visual dir");
    dir
}

/// Writes `img` as an sRGB PNG for the visual checklist; returns the path.
fn save(img: &HdrImage, name: &str) -> std::path::PathBuf {
    let path = image_dir().join(name);
    image::save_buffer(
        &path,
        &img.to_srgb8(),
        img.width,
        img.height,
        image::ExtendedColorType::Rgba8,
    )
    .expect("write png");
    println!("[kp015] wrote {}", path.display());
    path
}

/// Places images side by side (same height).
fn side_by_side(images: &[&HdrImage]) -> HdrImage {
    let height = images[0].height;
    let width = images.iter().map(|i| i.width).sum();
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        for img in images {
            assert_eq!(img.height, height);
            for x in 0..img.width {
                pixels.push(img.at(x, y));
            }
        }
    }
    HdrImage {
        width,
        height,
        pixels,
    }
}

// ---------------------------------------------------------------------------
// Furnace.
// ---------------------------------------------------------------------------

const FURNACE_SIZE: u32 = 96;
const FURNACE_L: f32 = 0.5;

/// A sphere of `material` (radius 0.5 m, 3 m from the camera) inside a
/// uniform environment of radiance [`FURNACE_L`], no direct light; returns
/// the pixels well inside the sphere's disc.
fn furnace_pixels(
    ctx: &GpuContext,
    r: &mut PbrRenderer,
    sphere: MeshId,
    material: MaterialParams,
    transparent: bool,
) -> Vec<[f32; 4]> {
    let cam = PbrCamera::look_at(
        [0.0, -3.0, 0.0],
        [0.0; 3],
        [0.0, 0.0, 1.0],
        30f32.to_radians(),
        1.0,
        0.1,
        20.0,
    );
    let l = [FURNACE_L; 3];
    let env = Environment {
        sky: l,
        horizon: l,
        ground: l,
    };
    let draws = [draw(sphere, IDENTITY, material, transparent)];
    let img = r
        .render_to_image(ctx, &frame(&cam, &[], &draws, env))
        .unwrap();
    // Disc radius in pixels: tan(asin(0.5 / 3)) / tan(15°) of the half size.
    let disc = (0.5f32 / 3.0).asin().tan() / 15f32.to_radians().tan() * FURNACE_SIZE as f32 / 2.0;
    let c = FURNACE_SIZE as f32 / 2.0;
    let mut out = Vec::new();
    for y in 0..FURNACE_SIZE {
        for x in 0..FURNACE_SIZE {
            let (dx, dy) = (x as f32 + 0.5 - c, y as f32 + 0.5 - c);
            if (dx * dx + dy * dy).sqrt() < 0.9 * disc {
                out.push(img.at(x, y));
            }
        }
    }
    out
}

/// REQ-VIS-004 (#95 KP-015), furnace: in a uniform environment of radiance
/// L with a white base colour and no direct light, every new kind reflects
/// at most L (2 % tolerance: energy is never created) on every pixel of a
/// sphere, and rubber, painted wood and plastic reflect at least 0.5 L on
/// average (not black).
#[test]
fn req_vis_004_kp015_furnace_energy_conservation() {
    let Some(ctx) = gpu("req_vis_004_kp015_furnace_energy_conservation") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, FURNACE_SIZE, FURNACE_SIZE).unwrap();
    let sphere = r
        .upload_mesh(&MeshGeometry::uv_sphere(0.5, 48, 32))
        .unwrap();
    // Sanity: the white Lambert sphere shows L.
    let lambert = furnace_pixels(
        ctx,
        &mut r,
        sphere,
        MaterialParams::lambert([1.0; 3]),
        false,
    );
    let mean = lambert.iter().map(|p| lum(*p)).sum::<f32>() / lambert.len() as f32;
    assert!(
        (mean - FURNACE_L).abs() < 0.02 * FURNACE_L,
        "Lambert furnace {mean}"
    );
    for kind in NEW_KINDS {
        let mut m = kind.params();
        m.base_color = [1.0; 4];
        let px = furnace_pixels(ctx, &mut r, sphere, m, kind.is_transparent());
        assert!(px.len() > 1000, "{kind:?}: {} px", px.len());
        let mut max = 0.0f32;
        for p in &px {
            for c in &p[..3] {
                assert!(c.is_finite(), "{kind:?}: non-finite pixel");
                max = max.max(*c);
            }
        }
        let mean = px.iter().map(|p| lum(*p)).sum::<f32>() / px.len() as f32;
        println!("[kp015] furnace {kind:?}: mean {mean:.4} max {max:.4} (L {FURNACE_L})");
        assert!(
            max <= 1.02 * FURNACE_L,
            "{kind:?}: {max} > L {FURNACE_L}: energy created"
        );
        if matches!(
            kind,
            MaterialKind::Rubber | MaterialKind::PaintedWood | MaterialKind::Plastic
        ) {
            assert!(mean >= 0.5 * FURNACE_L, "{kind:?}: furnace mean {mean}");
        }
    }
}

// ---------------------------------------------------------------------------
// Highlights: one light at the mirror angle.
// ---------------------------------------------------------------------------

const HL_SIZE: u32 = 96;

/// A 4 m plane of `material` facing +z, viewed at 45° from −x with one
/// distant light at the mirror angle (45° from +x), no environment.
fn highlight_image(
    ctx: &GpuContext,
    r: &mut PbrRenderer,
    plane: MeshId,
    material: MaterialParams,
    environment: Environment,
) -> HdrImage {
    let t = 45f32.to_radians();
    let cam = PbrCamera::look_at(
        [-2.0 * t.sin(), 0.0, 2.0 * t.cos()],
        [0.0; 3],
        [0.0, 0.0, 1.0],
        30f32.to_radians(),
        1.0,
        0.05,
        50.0,
    );
    let d = 100.0;
    let lights = [PointLight::new(
        [d * t.sin(), 0.0, d * t.cos()],
        [1.0; 3],
        2.0 * d * d,
        1000.0 * d,
    )];
    let draws = [draw(
        plane,
        scale_translation(4.0, [0.0; 3]),
        material,
        false,
    )];
    r.render_to_image(ctx, &frame(&cam, &lights, &draws, environment))
        .unwrap()
}

fn peak(img: &HdrImage) -> f32 {
    img.pixels.iter().map(|p| lum(*p)).fold(0.0, f32::max)
}

/// Pixels at or above half the image's own peak luminance.
fn half_peak_area(img: &HdrImage) -> usize {
    let half = 0.5 * peak(img);
    img.pixels.iter().filter(|p| lum(**p) >= half).count()
}

/// REQ-VIS-004 (#95 KP-015), "rubber has no clear-coat specular peak":
/// under one light at the mirror angle, the peak luminance of a rubber
/// surface is at most 1.5 × that of a pure Lambert surface of the same
/// albedo, and strictly below lacquered playfield wood's peak.
#[test]
fn req_vis_004_kp015_rubber_has_no_clear_coat_peak() {
    let Some(ctx) = gpu("req_vis_004_kp015_rubber_has_no_clear_coat_peak") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, HL_SIZE, HL_SIZE).unwrap();
    let plane = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let rubber = MaterialKind::Rubber.params();
    let albedo = [
        rubber.base_color[0],
        rubber.base_color[1],
        rubber.base_color[2],
    ];
    // Also a dark rubber (albedo 0.03: the specular share grows as the
    // albedo falls).
    let mut black = rubber;
    black.base_color = [0.03, 0.03, 0.03, 1.0];
    for (name, m, lambert) in [
        ("rubber", rubber, MaterialParams::lambert(albedo)),
        ("dark rubber", black, MaterialParams::lambert([0.03; 3])),
    ] {
        let rub = peak(&highlight_image(ctx, &mut r, plane, m, Environment::BLACK));
        let lam = peak(&highlight_image(
            ctx,
            &mut r,
            plane,
            lambert,
            Environment::BLACK,
        ));
        println!("[kp015] {name}: peak {rub:.4}, Lambert {lam:.4}");
        assert!(lam > 0.0, "{name}: black Lambert");
        assert!(
            rub <= 1.5 * lam,
            "{name}: peak {rub} > 1.5 × Lambert {lam}: a specular peak"
        );
    }
    let rub = peak(&highlight_image(
        ctx,
        &mut r,
        plane,
        rubber,
        Environment::BLACK,
    ));
    let wood = peak(&highlight_image(
        ctx,
        &mut r,
        plane,
        MaterialKind::PlayfieldWood.params(),
        Environment::BLACK,
    ));
    println!("[kp015] rubber peak {rub:.4}, playfield wood peak {wood:.4}");
    assert!(rub < wood, "rubber {rub} >= lacquered wood {wood}");
    // The same dark albedo under a lacquer coat: the coat's peak dwarfs
    // the rubber's sheen.
    let mut lacquered = MaterialKind::PlayfieldWood.params();
    lacquered.base_color = black.base_color;
    let dark_rub = peak(&highlight_image(
        ctx,
        &mut r,
        plane,
        black,
        Environment::BLACK,
    ));
    let dark_lac = peak(&highlight_image(
        ctx,
        &mut r,
        plane,
        lacquered,
        Environment::BLACK,
    ));
    println!("[kp015] dark rubber peak {dark_rub:.4}, dark lacquered peak {dark_lac:.4}");
    assert!(
        10.0 * dark_rub < dark_lac,
        "dark rubber {dark_rub} vs lacquer {dark_lac}"
    );
}

/// REQ-VIS-004 (#95 KP-015): brushed steel's highlight is lower and broader
/// than chrome's under the same light and view.
#[test]
fn req_vis_004_kp015_brushed_steel_broader_lower_than_chrome() {
    let Some(ctx) = gpu("req_vis_004_kp015_brushed_steel_broader_lower_than_chrome") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, HL_SIZE, HL_SIZE).unwrap();
    let plane = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let chrome = highlight_image(
        ctx,
        &mut r,
        plane,
        MaterialKind::ChromeSteel.params(),
        Environment::BLACK,
    );
    let brushed = highlight_image(
        ctx,
        &mut r,
        plane,
        MaterialKind::BrushedSteel.params(),
        Environment::BLACK,
    );
    let (pc, pb) = (peak(&chrome), peak(&brushed));
    let (ac, ab) = (half_peak_area(&chrome), half_peak_area(&brushed));
    println!("[kp015] chrome peak {pc:.3} area {ac}; brushed peak {pb:.3} area {ab}");
    assert!(pb < pc, "brushed peak {pb} >= chrome {pc}");
    assert!(
        ab > ac,
        "brushed highlight {ab} px not broader than chrome {ac} px"
    );
    // Powder-coated metal is a satin dielectric, not a mirror: far below
    // either metal.
    let powder = peak(&highlight_image(
        ctx,
        &mut r,
        plane,
        MaterialKind::PowderCoatMetal.params(),
        Environment::BLACK,
    ));
    println!("[kp015] powder coat peak {powder:.3}");
    assert!(powder < pb, "powder coat {powder} >= brushed {pb}");
}

// ---------------------------------------------------------------------------
// Glass over a red card.
// ---------------------------------------------------------------------------

const GLASS_SIZE: u32 = 64;

/// The red card: base (1, 0, 0), no specular, emitting (1, 0, 0) (its own
/// colour is the reference, whatever the lighting).
fn red_card() -> MaterialParams {
    MaterialParams {
        emissive: [1.0, 0.0, 0.0],
        ..MaterialParams::lambert([1.0, 0.0, 0.0])
    }
}

/// Camera on +z looking down at a 1 m card at z = −0.3 behind (optionally)
/// a glass pane at z = 0; mean of the central region.
fn glass_scene(
    ctx: &GpuContext,
    r: &mut PbrRenderer,
    quad: MeshId,
    card: bool,
    glass: bool,
    environment: Environment,
) -> HdrImage {
    let cam = PbrCamera::look_at(
        [0.0, 0.0, 2.0],
        [0.0; 3],
        [0.0, 1.0, 0.0],
        30f32.to_radians(),
        1.0,
        0.05,
        50.0,
    );
    let mut draws = Vec::new();
    if card {
        draws.push(draw(
            quad,
            scale_translation(1.5, [0.0, 0.0, -0.3]),
            red_card(),
            false,
        ));
    }
    if glass {
        draws.push(draw(
            quad,
            IDENTITY,
            MaterialKind::Glass.params(),
            MaterialKind::Glass.is_transparent(),
        ));
    }
    let lights = [PointLight::new([0.3, 0.4, 1.5], [1.0; 3], 3.0, 20.0)];
    let lights: &[PointLight] = if environment == Environment::BLACK {
        &[]
    } else {
        &lights
    };
    r.render_to_image(ctx, &frame(&cam, lights, &draws, environment))
        .unwrap()
}

fn centre(img: &HdrImage) -> [f32; 4] {
    let (a, b) = (img.width / 2 - 8, img.width / 2 + 8);
    img.region_mean(a, a, b, b)
}

/// REQ-VIS-004 (#95 KP-015) acceptance, "glass passes >= 90 % of a red
/// card behind it": with no light and no environment the glass shows at
/// least 90 % of the card's red and adds no green or blue; under the
/// studio environment and a light, the red it passes (glass over card
/// minus glass alone) is still >= 90 % of the card, and its green and blue
/// are the glass's own reflection only.
#[test]
fn req_vis_004_kp015_glass_passes_red_card() {
    let Some(ctx) = gpu("req_vis_004_kp015_glass_passes_red_card") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, GLASS_SIZE, GLASS_SIZE).unwrap();
    let quad = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let card = centre(&glass_scene(
        ctx,
        &mut r,
        quad,
        true,
        false,
        Environment::BLACK,
    ));
    let with = centre(&glass_scene(
        ctx,
        &mut r,
        quad,
        true,
        true,
        Environment::BLACK,
    ));
    let ratio = with[0] / card[0];
    println!("[kp015] black env: card {card:?}, through glass {with:?}, ratio {ratio:.4}");
    assert!((card[0] - 1.0).abs() < 0.01, "card {card:?}");
    assert!(ratio >= 0.90, "glass passes {ratio:.3} < 0.90 of the card");
    assert!(ratio <= 1.0 + 1e-3, "glass amplifies the card: {ratio}");
    assert!(
        with[1] <= 1e-3 && with[2] <= 1e-3,
        "glass adds colour: {with:?}"
    );

    let env = Environment::STUDIO;
    let card_lit = centre(&glass_scene(ctx, &mut r, quad, true, false, env));
    let glass_only = centre(&glass_scene(ctx, &mut r, quad, false, true, env));
    let with_lit = centre(&glass_scene(ctx, &mut r, quad, true, true, env));
    let passed = (with_lit[0] - glass_only[0]) / card_lit[0];
    println!(
        "[kp015] studio: card {card_lit:?}, glass alone {glass_only:?}, both {with_lit:?}, passed {passed:.4}"
    );
    assert!(
        passed >= 0.90,
        "glass passes {passed:.3} < 0.90 under light"
    );
    for c in 1..3 {
        assert!(
            (with_lit[c] - glass_only[c]).abs() <= 2e-3 + 1e-3 * glass_only[c],
            "channel {c}: {} vs glass alone {}",
            with_lit[c],
            glass_only[c]
        );
    }
}

// ---------------------------------------------------------------------------
// Visual checklist images (after the analytic tests above).
// ---------------------------------------------------------------------------

/// The room key light of the sample images (warm white, above and in front).
fn key_light() -> PointLight {
    PointLight::new([0.4, -1.6, 2.2], [1.0, 0.93, 0.82], 6.0, 20.0)
}

/// Visual checklist (REQ-VIS-004, #95 KP-015): (1) a row of the 13 kinds,
/// each a sphere on a neutral plane under a key light; (2) glass over a
/// red card and the card alone; (3) rubber, painted wood and playfield wood
/// highlights side by side. Each image is also checked: no NaN, nothing
/// black where a sphere is.
#[test]
fn req_vis_004_kp015_visual_checklist_images() {
    let Some(ctx) = gpu("req_vis_004_kp015_visual_checklist_images") else {
        return;
    };
    // (1) The 13 kinds.
    let (w, h) = (1040u32, 160u32);
    let mut r = PbrRenderer::new(ctx, w, h).unwrap();
    let sphere = r
        .upload_mesh(&MeshGeometry::uv_sphere(0.1, 48, 32))
        .unwrap();
    let plane = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let n = MaterialKind::ALL.len();
    let spacing = 0.25f32;
    let x0 = -0.5 * spacing * (n - 1) as f32;
    let mut draws = vec![draw(
        plane,
        scale_translation(6.0, [0.0, 0.0, -0.1]),
        MaterialParams {
            base_color: [0.3, 0.3, 0.3, 1.0],
            roughness: 0.9,
            ..MaterialParams::DEFAULT
        },
        false,
    )];
    for (i, k) in MaterialKind::ALL.into_iter().enumerate() {
        let mut d = DrawItem::new(
            sphere,
            scale_translation(1.0, [x0 + spacing * i as f32, 0.0, 0.0]),
            k,
        );
        // The white-based kinds take a part colour (as the glTF factor of
        // a library entry would give them), so their finish is visible.
        let tint = match k {
            MaterialKind::PaintedWood => Some([0.024, 0.026, 0.054, 1.0]),
            MaterialKind::PowderCoatMetal => Some([0.06, 0.06, 0.07, 1.0]),
            MaterialKind::Rubber => Some([0.02, 0.02, 0.02, 1.0]),
            MaterialKind::Plastic => Some([0.6, 0.05, 0.04, 1.0]),
            MaterialKind::Lens => Some([1.0, 0.45, 0.1, 1.0]),
            _ => None,
        };
        if let Some(t) = tint {
            d.material = MaterialParams::from_gltf_factors(k, t, None, None, [0.0; 3]);
        }
        // Lamps on: inserts and lenses glow with their lamp.
        d.emission = 1.0;
        draws.push(d);
    }
    // Frame the row exactly: half width n · spacing / 2 at the camera's
    // distance, so sphere i is centred on column (i + 1/2) · w / n.
    let tan_y = 0.11f32;
    let fov = 2.0 * tan_y.atan();
    let dist = 0.5 * spacing * n as f32 / (tan_y * w as f32 / h as f32);
    let elev = 14f32.to_radians();
    let cam = PbrCamera::look_at(
        [0.0, -dist * elev.cos(), dist * elev.sin()],
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        fov,
        w as f32 / h as f32,
        0.05,
        50.0,
    );
    let lights = [key_light()];
    let mut f = frame(&cam, &lights, &draws, Environment::STUDIO);
    f.gi = [0.7, 0.4, 1.0, 1.0];
    let row = r.render_to_image(ctx, &f).unwrap();
    assert!(
        row.pixels
            .iter()
            .all(|p| p.iter().all(|c| c.is_finite() && *c >= 0.0)),
        "NaN or negative pixel"
    );
    // Every opaque kind's sphere centre is lit (not black).
    for (i, k) in MaterialKind::ALL.into_iter().enumerate() {
        let x = (w as f32 * (i as f32 + 0.5) / n as f32) as u32;
        let p = row.region_mean(x.saturating_sub(3), h / 2 - 3, x + 3, h / 2 + 3);
        println!("[kp015] kind {k:?}: centre {p:?}");
        assert!(lum(p) > 0.002, "{k:?} is black: {p:?}");
    }
    save(&row, "kp015_kinds_row.png");

    // (2) Glass over the red card, and the card alone.
    let mut g = PbrRenderer::new(ctx, GLASS_SIZE * 2, GLASS_SIZE * 2).unwrap();
    let quad = g.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let with = glass_scene(ctx, &mut g, quad, true, true, Environment::STUDIO);
    let without = glass_scene(ctx, &mut g, quad, true, false, Environment::STUDIO);
    save(
        &side_by_side(&[&with, &without]),
        "kp015_glass_red_card.png",
    );

    // (3) Highlights: rubber, painted wood, playfield wood.
    let mut hl = PbrRenderer::new(ctx, HL_SIZE * 2, HL_SIZE * 2).unwrap();
    let hq = hl.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let tint = |k: MaterialKind| {
        let mut m = k.params();
        if k != MaterialKind::PlayfieldWood {
            m.base_color = [0.42, 0.25, 0.12, 1.0];
        }
        m
    };
    let imgs: Vec<HdrImage> = [
        MaterialKind::Rubber,
        MaterialKind::PaintedWood,
        MaterialKind::PlayfieldWood,
    ]
    .into_iter()
    .map(|k| highlight_image(ctx, &mut hl, hq, tint(k), Environment::STUDIO))
    .collect();
    save(
        &side_by_side(&[&imgs[0], &imgs[1], &imgs[2]]),
        "kp015_highlights_rubber_painted_playfield.png",
    );
}
