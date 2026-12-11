//! #102 KP-022 Implementer GPU tests: the table's lamps light the scene and
//! the balls reflect it through `TableRenderer::render_to_image` (SPEC §7.4
//! REQ-VIS-004).
//!
//! Image checks are analytic first (D30): projected sphere and floor points,
//! region means in linear light, ratios against `I / (π d²)`, frame
//! differences. Every asserted image is saved as a PNG under
//! `<target dir>/images/impl/` for the verifier's visual checklist.
//!
//! A required GPU target: without an adapter every test FAILS (never skips).
#![cfg(feature = "gpu-tests")]
#![allow(clippy::needless_range_loop)]

mod apex_support;
mod support;

use pin_app::orchestrator::{
    FLASHER_LIGHT_INTENSITY, LampSource, ROOM_ALBEDO, TableRenderOptions, TableRenderer,
    TableVisuals, VisualMesh, load_checked, validate_table,
};
use pin_core::schema::table::LampKind;
use pin_core::snapshot::{BallState, FrameStateSnapshot};
use pin_render::displays::RgbaImage;
use pin_render::gpu::{GpuContext, context_for_tests, wgpu};
use pin_render::pbr::math::{IDENTITY, PbrCamera, transform_point};
use pin_render::pbr::{MaterialKind, MaterialParams};
use pin_render::post::PostConfig;
use pin_sim::SimConfig;
use std::path::PathBuf;
use std::sync::OnceLock;

type Mat4 = [[f32; 4]; 4];

const BALL_R: f32 = 0.0135;

fn gpu() -> &'static GpuContext {
    static GPU: OnceLock<Option<GpuContext>> = OnceLock::new();
    GPU.get_or_init(|| context_for_tests("kp022_impl_render_gpu"))
        .as_ref()
        .expect(
            "kp022_impl_render_gpu needs a GPU adapter (PIN_REQUIRE_GPU=1 and a working \
             Vulkan/Metal/DX12 adapter, e.g. lavapipe); it never skips",
        )
}

fn renderer(v: &TableVisuals, size: (u32, u32)) -> TableRenderer {
    TableRenderer::new(
        gpu(),
        wgpu::TextureFormat::Rgba8Unorm,
        size,
        v,
        TableRenderOptions {
            post: PostConfig::neutral(),
            ..TableRenderOptions::default()
        },
    )
    .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"))
}

/// A flat quad `w`×`l` at `origin` (table frame, normal +z).
fn quad(
    name: &str,
    origin: [f32; 3],
    w: f32,
    l: f32,
    material: MaterialParams,
    lamp: Option<usize>,
) -> VisualMesh {
    let [x, y, z] = origin;
    VisualMesh {
        name: name.into(),
        positions: vec![[x, y, z], [x + w, y, z], [x + w, y + l, z], [x, y + l, z]],
        normals: vec![[0.0, 0.0, 1.0]; 4],
        indices: vec![0, 1, 2, 0, 2, 3],
        model: IDENTITY,
        material,
        transparent: false,
        lamp,
        double_sided: false,
        uvs: Vec::new(),
        base_color_image: None,
        emissive_image: None,
    }
}

/// A 0.52 m × 1.07 m playfield with `extra` meshes and `lamps`.
fn table(extra: Vec<VisualMesh>, lamps: Vec<LampSource>) -> TableVisuals {
    let mut meshes = vec![quad(
        "playfield",
        [0.0; 3],
        0.52,
        1.07,
        MaterialKind::PlayfieldWood.params(),
        None,
    )];
    meshes.extend(extra);
    TableVisuals {
        meshes,
        flippers: Vec::new(),
        bounds: ([0.0; 3], [0.52, 1.07, 0.0]),
        displays: None,
        debug_lines: Vec::new(),
        warnings: Vec::new(),
        pitch_deg: 6.5,
        lamp_sources: lamps,
        cabinet_geometry: None,
        cabinet_meshes: Vec::new(),
        images: Vec::new(),
        flipper_buttons: Vec::new(),
        plunger_slot: None,
        parts: Default::default(),
    }
}

/// An insert plastic of colour `rgb` at 15 % (dark when unlit; the lamp
/// term `base · 4 · level` then lifts it to 0.6 without clipping).
fn insert_material(rgb: [f32; 3]) -> MaterialParams {
    let mut m = MaterialKind::LightInsert.params();
    m.base_color = [0.15 * rgb[0], 0.15 * rgb[1], 0.15 * rgb[2], 1.0];
    m
}

fn lamp(lamp: usize, kind: LampKind, position: [f32; 3], color: [f32; 3]) -> LampSource {
    LampSource {
        lamp,
        kind,
        position,
        color,
        radius_m: None,
        incandescent: false,
    }
}

fn snap(tick: u64, lit: &[(usize, f32)], balls: &[[f32; 3]]) -> FrameStateSnapshot {
    let mut s = FrameStateSnapshot {
        tick,
        ..FrameStateSnapshot::default()
    };
    for &(l, v) in lit {
        s.lamps[l] = v;
    }
    for &p in balls {
        assert!(s.push_ball(BallState {
            position_m: p,
            ..BallState::default()
        }));
    }
    s
}

fn render(r: &mut TableRenderer, s: &FrameStateSnapshot) -> RgbaImage {
    r.render_to_image(gpu(), &[], s).expect("render")
}

/// Renders `frames` frames 50 ticks apart ending at `s.tick` (the first
/// lamp-bank update only records its tick; probes refresh on a budget) and
/// returns the last.
fn settle(r: &mut TableRenderer, s: &FrameStateSnapshot, frames: u64) -> RgbaImage {
    let mut img = None;
    for i in (0..frames).rev() {
        let mut f = *s;
        f.tick = s.tick - 50 * i;
        img = Some(render(r, &f));
    }
    img.unwrap()
}

// ------------------------------------------------------------------ images

fn srgb_to_linear(c: u8) -> f64 {
    let x = f64::from(c) / 255.0;
    if x <= 0.04045 {
        x / 12.92
    } else {
        ((x + 0.055) / 1.055).powf(2.4)
    }
}

/// Mean linear RGB of the `(2k+1)²` pixels around `(x, y)`.
fn mean_lin(img: &RgbaImage, (x, y): (i64, i64), k: i64) -> [f64; 3] {
    let mut acc = [0.0; 3];
    let mut n = 0.0;
    for yy in y - k..=y + k {
        for xx in x - k..=x + k {
            assert!(
                xx >= 0 && yy >= 0 && xx < i64::from(img.width) && yy < i64::from(img.height),
                "region ({x}, {y}) off screen"
            );
            let p = img.pixel(xx as u32, yy as u32);
            for c in 0..3 {
                acc[c] += srgb_to_linear(p[c]);
            }
            n += 1.0;
        }
    }
    acc.map(|a| a / n)
}

fn mean_rgb8(img: &RgbaImage, (x, y): (i64, i64), k: i64) -> [f64; 3] {
    let mut acc = [0.0; 3];
    let mut n = 0.0;
    for yy in y - k..=y + k {
        for xx in x - k..=x + k {
            let p = img.pixel(xx as u32, yy as u32);
            for c in 0..3 {
                acc[c] += f64::from(p[c]);
            }
            n += 1.0;
        }
    }
    acc.map(|a| a / n)
}

fn luma(c: [f64; 3]) -> f64 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// Pixel of room-frame point `p` under room camera `cam`.
fn project(cam: &PbrCamera, p: [f32; 3], w: u32, h: u32) -> (i64, i64) {
    let vp = cam.view_proj();
    let c: [f32; 4] =
        core::array::from_fn(|r| vp[0][r] * p[0] + vp[1][r] * p[1] + vp[2][r] * p[2] + vp[3][r]);
    assert!(c[3] > 0.0, "behind the camera");
    let (nx, ny) = (c[0] / c[3], c[1] / c[3]);
    (
        ((nx * 0.5 + 0.5) * w as f32).floor() as i64,
        ((0.5 - ny * 0.5) * h as f32).floor() as i64,
    )
}

/// The table point of room point `p` (inverse of the rigid
/// `room_from_table`).
fn table_point(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
    let d = [p[0] - m[3][0], p[1] - m[3][1], p[2] - m[3][2]];
    core::array::from_fn(|c| m[c][0] * d[0] + m[c][1] * d[1] + m[c][2] * d[2])
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn norm(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    [v[0] / l, v[1] / l, v[2] / l]
}

fn same(a: &RgbaImage, b: &RgbaImage) -> bool {
    a.pixels == b.pixels
}

/// Saves `img` under `<target dir>/images/impl/kp022_<name>.png`.
fn save(img: &RgbaImage, name: &str) {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("../images/impl");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("kp022_{name}.png"));
    image::RgbaImage::from_raw(img.width, img.height, img.pixels.clone())
        .expect("RGBA8 buffer")
        .save(&path)
        .unwrap_or_else(|e| panic!("save {}: {e}", path.display()));
}

fn no_nan_magenta(img: &RgbaImage) {
    for p in img.pixels.chunks_exact(4) {
        assert!(
            !(p[0] > 240 && p[2] > 240 && p[1] < 16),
            "magenta pixel {p:?}"
        );
    }
}

// ------------------------------------------------------------------- scenes

/// Insert centre (table frame) and the ball beside it, 35 mm to +x.
const INSERT_C: [f32; 3] = [0.24, 0.50, 0.0005];
const RED: [f32; 3] = [1.0, 0.0, 0.0];

/// The close-up scene: a 30 mm red insert (lamp 0) and its red light.
fn red_insert_table() -> TableVisuals {
    let half = 0.015;
    table(
        vec![quad(
            "insert",
            [INSERT_C[0] - half, INSERT_C[1] - half, INSERT_C[2]],
            2.0 * half,
            2.0 * half,
            insert_material(RED),
            Some(0),
        )],
        vec![lamp(
            0,
            LampKind::Insert,
            [INSERT_C[0], INSERT_C[1], 0.004],
            RED,
        )],
    )
}

fn ball_beside_insert() -> [f32; 3] {
    [INSERT_C[0] + 0.035, INSERT_C[1], BALL_R]
}

/// A close-up camera over the insert side of the ball, looking at it.
fn close_up(r: &TableRenderer, ball: [f32; 3], aspect: f32) -> (PbrCamera, [f32; 3]) {
    let m = r.room_from_table();
    let b = transform_point(&m, ball);
    let eye_t = [ball[0] - 0.09, ball[1] - 0.07, ball[2] + 0.10];
    let eye = transform_point(&m, eye_t);
    let up = pin_render::pbr::math::transform_point(&m, [0.0, 0.0, 1.0]);
    let up = sub(up, transform_point(&m, [0.0; 3]));
    (
        PbrCamera::look_at(eye, b, up, 30f32.to_radians(), aspect, 0.01, 10.0),
        b,
    )
}

/// The pixel of the ball's analytic reflection region toward table point
/// `target`: the sphere point whose normal bisects the directions to the
/// camera and to `target`.
fn reflection_pixel(
    r: &TableRenderer,
    cam: &PbrCamera,
    ball: [f32; 3],
    target: [f32; 3],
    w: u32,
    h: u32,
) -> (i64, i64) {
    let m = r.room_from_table();
    let b = transform_point(&m, ball);
    let to_cam = norm(sub(cam.eye, b));
    let to_t = norm(sub(transform_point(&m, target), b));
    let n = norm([
        to_cam[0] + to_t[0],
        to_cam[1] + to_t[1],
        to_cam[2] + to_t[2],
    ]);
    let p = [
        b[0] + BALL_R * n[0],
        b[1] + BALL_R * n[1],
        b[2] + BALL_R * n[2],
    ];
    project(cam, p, w, h)
}

/// REQ-VIS-004 acceptance 1: a chrome ball beside a lit red insert shows
/// red in its analytic reflection region (red ≥ 1.5 × green and blue) and
/// is redder there than with the insert unlit (lamps[0] = 0).
#[test]
fn req_vis_004_chrome_ball_reflects_a_lit_red_insert() {
    let (w, h) = (1280, 720);
    let v = red_insert_table();
    let ball = ball_beside_insert();
    let mut lit_r = renderer(&v, (w, h));
    let (cam, _) = close_up(&lit_r, ball, w as f32 / h as f32);
    lit_r.set_camera(cam);
    let mut off_r = renderer(&v, (w, h));
    off_r.set_camera(cam);
    let lit = settle(&mut lit_r, &snap(1200, &[(0, 1.0)], &[ball]), 4);
    let off = settle(&mut off_r, &snap(1200, &[(0, 0.0)], &[ball]), 4);
    save(&lit, "closeup_red_insert_lit");
    save(&off, "closeup_red_insert_off");
    no_nan_magenta(&lit);
    assert_eq!(lit_r.probe_slot(0), Some(0));
    assert!(lit_r.reflection_stats().total_updates >= 4);
    assert!(lit_r.lamp_level(0) > 0.99);
    let px = reflection_pixel(&lit_r, &cam, ball, INSERT_C, w, h);
    let (a, b) = (mean_lin(&lit, px, 3), mean_lin(&off, px, 3));
    eprintln!("reflection region {px:?}: lit {a:?}, off {b:?}");
    assert!(
        a[0] >= 1.5 * a[1] && a[0] >= 1.5 * a[2],
        "lit reflection is not red: {a:?}"
    );
    assert!(
        a[0] > b[0] + 0.05,
        "not redder than the unlit insert: {a:?} vs {b:?}"
    );
    let red_share = |c: [f64; 3]| c[0] / (c[0] + c[1] + c[2]).max(1e-6);
    assert!(red_share(a) > red_share(b), "{a:?} vs {b:?}");
    // The ball is not black anywhere near its centre.
    let centre = project(&cam, transform_point(&lit_r.room_from_table(), ball), w, h);
    assert!(luma(mean_rgb8(&lit, centre, 2)) > 20.0);
}

/// REQ-VIS-004 acceptance 2: the room floor straight under a lamp light at
/// heights h1 and h2 brightens (lit minus unlit) by `(h2/h1)²` within
/// 10 %, and by `albedo · I / (π d²)` within the documented tolerance.
#[test]
fn req_vis_004_floor_brightens_by_inverse_square() {
    let (w, h) = (320, 240);
    let floor = [0.0f32, -1.0, 0.0];
    let probe = |height: f32| {
        let base = table(Vec::new(), Vec::new());
        let m = renderer(&base, (w, h)).room_from_table();
        let mut src = lamp(
            0,
            LampKind::Flasher,
            table_point(&m, [floor[0], floor[1], height]),
            [1.0; 3],
        );
        src.radius_m = Some(2.0);
        let v = table(Vec::new(), vec![src]);
        let mut r = renderer(&v, (w, h));
        let cam = PbrCamera::look_at(
            [0.0, -1.7, 0.9],
            floor,
            [0.0, 0.0, 1.0],
            40f32.to_radians(),
            w as f32 / h as f32,
            0.05,
            20.0,
        );
        r.set_camera(cam);
        let lit = settle(&mut r, &snap(500, &[(0, 1.0)], &[]), 3);
        let mut r = renderer(&v, (w, h));
        r.set_camera(cam);
        let off = settle(&mut r, &snap(500, &[], &[]), 3);
        let px = project(&cam, floor, w, h);
        let (a, b) = (mean_lin(&lit, px, 1), mean_lin(&off, px, 1));
        (lit, off, [a[0] - b[0], a[1] - b[1], a[2] - b[2]], a)
    };
    let (h1, h2) = (0.10f32, 0.20f32);
    let (lit1, off1, d1, a1) = probe(h1);
    let (lit2, _, d2, _) = probe(h2);
    save(&lit1, "floor_lamp_h10cm");
    save(&lit2, "floor_lamp_h20cm");
    save(&off1, "floor_lamp_off");
    assert!(a1.iter().all(|c| *c < 0.98), "clipped: {a1:?}");
    let want = f64::from((h2 / h1) * (h2 / h1));
    for c in 0..3 {
        let ratio = d1[c] / d2[c];
        eprintln!(
            "channel {c}: delta h1 {:.4} h2 {:.4} ratio {ratio:.3} (want {want})",
            d1[c], d2[c]
        );
        assert!(
            (ratio / want - 1.0).abs() < 0.10,
            "channel {c}: ratio {ratio}"
        );
        // Absolute: diffuse albedo · I / (π d²). Tolerance 20 %: the matte
        // floor's specular lobe (F0 0.04, roughness 0.9) adds a few
        // percent at this view and (1 − F) removes a few, and the 8-bit
        // sRGB round trip costs ~1 % at these levels.
        for (d, height) in [(d1[c], h1), (d2[c], h2)] {
            let analytic = f64::from(ROOM_ALBEDO[c]) * f64::from(FLASHER_LIGHT_INTENSITY)
                / (std::f64::consts::PI * f64::from(height * height));
            assert!(
                (d / analytic - 1.0).abs() < 0.20,
                "channel {c} at {height} m: delta {d:.4} vs analytic {analytic:.4}"
            );
        }
    }
}

/// REQ-VIS-004: a GI lamp adds nothing at `gi = 0`, and with a tint it
/// brightens the playfield by the tint-weighted amount (`rgb · a`); a
/// flasher with a small radius does not reach beyond it.
#[test]
fn req_vis_004_gi_tint_and_flasher_reach() {
    let (w, h) = (320, 480);
    let gi_pos = [0.26, 0.50, 0.05];
    let with_gi = table(Vec::new(), vec![lamp(0, LampKind::Gi, gi_pos, [1.0; 3])]);
    let without = table(Vec::new(), Vec::new());
    let frame = |v: &TableVisuals, gi: [f32; 4]| {
        let mut r = renderer(v, (w, h));
        let mut s = snap(400, &[(0, 1.0)], &[]);
        s.gi = gi;
        let img = settle(&mut r, &s, 3);
        let cam = *r.camera();
        (img, cam)
    };
    let (g0, cam) = frame(&with_gi, [0.0; 4]);
    let (n0, _) = frame(&without, [0.0; 4]);
    assert!(same(&g0, &n0), "a GI lamp at gi = 0 changed the frame");
    // 5 cm to the side of the point under the lamp: lit at 45 degrees,
    // away from the clear coat's mirror highlight of the light (straight
    // under it for the top-down camera), so nothing clips.
    let px = project(&cam, [gi_pos[0] + 0.05, gi_pos[1], 0.0], w, h);
    let delta = |gi: [f32; 4]| {
        let (a, _) = frame(&with_gi, gi);
        let (b, _) = frame(&without, gi);
        let (la, lb) = (mean_lin(&a, px, 3), mean_lin(&b, px, 3));
        assert!(la.iter().all(|c| *c < 0.98), "clipped: {la:?}");
        (a, [la[0] - lb[0], la[1] - lb[1], la[2] - lb[2]])
    };
    let (white_img, white) = delta([1.0, 1.0, 1.0, 1.0]);
    let (_, tinted) = delta([1.0, 0.5, 0.25, 1.0]);
    let (_, half) = delta([1.0, 1.0, 1.0, 0.5]);
    save(&white_img, "gi_white");
    save(&g0, "gi_zero");
    eprintln!("GI delta white {white:?} tinted {tinted:?} half {half:?}");
    for (c, t) in [1.0, 0.5, 0.25].into_iter().enumerate() {
        assert!(
            white[c] > 0.02,
            "GI did not brighten channel {c}: {white:?}"
        );
        assert!(
            (tinted[c] / white[c] / t - 1.0).abs() < 0.12,
            "channel {c}: {tinted:?} vs {white:?}"
        );
        assert!(
            (half[c] / white[c] / 0.5 - 1.0).abs() < 0.12,
            "channel {c}: {half:?} vs {white:?}"
        );
    }

    // A flasher of 50 mm reach 20 mm above the playfield.
    let mut f = lamp(1, LampKind::Flasher, [0.26, 0.5, 0.02], [1.0; 3]);
    f.radius_m = Some(0.05);
    let v = table(Vec::new(), vec![f]);
    let mut r = renderer(&v, (w, h));
    let on = settle(&mut r, &snap(400, &[(1, 1.0)], &[]), 3);
    let mut r = renderer(&v, (w, h));
    let dark = settle(&mut r, &snap(400, &[], &[]), 3);
    save(&on, "flasher_small_radius");
    let cam = *r.camera();
    let inside = project(&cam, [0.26, 0.5, 0.0], w, h);
    assert!(luma(mean_lin(&on, inside, 1)) > luma(mean_lin(&dark, inside, 1)) + 0.05);
    for p in [[0.26, 0.62, 0.0], [0.38, 0.5, 0.0], [0.26, 0.38, 0.0]] {
        let q = project(&cam, p, w, h);
        assert_eq!(
            mean_rgb8(&on, q, 2),
            mean_rgb8(&dark, q, 2),
            "flasher reached {p:?} beyond its radius"
        );
    }
}

/// REQ-VIS-004 warm-up in the image: an incandescent insert is darker one
/// tick after switching on than 100 ticks later and brightens
/// monotonically; an LED insert is at full brightness by tick 5.
#[test]
fn req_vis_004_insert_warm_up_in_the_image() {
    let (w, h) = (256, 384);
    let mut v = red_insert_table();
    v.lamp_sources[0].incandescent = true;
    // A dim light colour: the insert's own light 4 mm above it would
    // otherwise clip the insert at any level above ~0.8, and the warm-up
    // must stay visible up to full level (emission and light share it).
    v.lamp_sources[0].color = [0.05, 0.0, 0.0];
    let mut r = renderer(&v, (w, h));
    let cam = *r.camera();
    let px = project(&cam, INSERT_C, w, h);
    render(&mut r, &snap(1000, &[], &[]));
    let mut last = -1.0;
    let mut first = None;
    for t in [1u64, 2, 4, 8, 16, 100] {
        let img = render(&mut r, &snap(1000 + t, &[(0, 1.0)], &[]));
        let l = luma(mean_lin(&img, px, 2));
        eprintln!("incandescent tick +{t}: {l:.4}");
        assert!(l > last, "not monotonic at +{t}: {l} after {last}");
        last = l;
        if t == 1 {
            first = Some(l);
            save(&img, "warmup_incandescent_t1");
        }
        if t == 100 {
            save(&img, "warmup_incandescent_t100");
        }
    }
    assert!(first.unwrap() < 0.8 * last, "{first:?} vs {last}");

    let mut v = red_insert_table();
    v.lamp_sources[0].color = [0.05, 0.0, 0.0];
    let mut r = renderer(&v, (w, h));
    render(&mut r, &snap(1000, &[], &[]));
    let five = render(&mut r, &snap(1005, &[(0, 1.0)], &[]));
    let full = render(&mut r, &snap(1100, &[(0, 1.0)], &[]));
    let (a, b) = (mean_rgb8(&five, px, 2), mean_rgb8(&full, px, 2));
    assert!(
        (0..3).all(|c| (a[c] - b[c]).abs() <= 1.0),
        "LED at +5 {a:?} vs {b:?}"
    );
}

/// REQ-VIS-004 probes: two balls get two probe slots and different
/// reflections (one beside the red insert, one beside a green one); on the
/// very first frame with three balls (budget 2) every ball renders (none
/// black); a static scene does not flicker.
#[test]
fn req_vis_004_probe_wiring() {
    let (w, h) = (640, 480);
    let green = [0.0, 1.0, 0.0];
    let g_c = [0.24, 0.70, 0.0005];
    let mut v = red_insert_table();
    v.meshes.push(quad(
        "insert green",
        [g_c[0] - 0.015, g_c[1] - 0.015, g_c[2]],
        0.03,
        0.03,
        insert_material(green),
        Some(1),
    ));
    v.lamp_sources
        .push(lamp(1, LampKind::Insert, [g_c[0], g_c[1], 0.004], green));
    let a = ball_beside_insert();
    let b = [g_c[0] + 0.035, g_c[1], BALL_R];
    let c = [0.40, 0.30, BALL_R];
    let mut r = renderer(&v, (w, h));
    // A camera over the playfield's lower half seeing all three balls.
    let m = r.room_from_table();
    let look = transform_point(&m, [0.30, 0.50, 0.0]);
    let eye = transform_point(&m, [0.05, 0.20, 0.35]);
    let cam = PbrCamera::look_at(
        eye,
        look,
        [0.0, 0.0, 1.0],
        50f32.to_radians(),
        w as f32 / h as f32,
        0.01,
        10.0,
    );
    r.set_camera(cam);
    let first = render(&mut r, &snap(100, &[(0, 1.0), (1, 1.0)], &[a, b, c]));
    save(&first, "three_balls_first_frame");
    for p in [a, b, c] {
        let q = project(&cam, transform_point(&m, p), w, h);
        assert!(
            luma(mean_rgb8(&first, q, 1)) > 20.0,
            "black ball at {p:?} on the first frame"
        );
    }
    let lit = [(0, 1.0), (1, 1.0)];
    let img = settle(&mut r, &snap(600, &lit, &[a, b]), 4);
    save(&img, "two_balls_red_green");
    let (sa, sb) = (r.probe_slot(0), r.probe_slot(1));
    assert!(sa.is_some() && sb.is_some() && sa != sb, "{sa:?} {sb:?}");
    let ra = mean_lin(&img, reflection_pixel(&r, &cam, a, INSERT_C, w, h), 1);
    let rb = mean_lin(&img, reflection_pixel(&r, &cam, b, g_c, w, h), 1);
    eprintln!("ball A {ra:?} ball B {rb:?}");
    assert!(ra[0] > ra[1], "ball A does not reflect red: {ra:?}");
    assert!(rb[1] > rb[0], "ball B does not reflect green: {rb:?}");
    // Static scene: the next frame of the same state is identical.
    let mut s = snap(600, &lit, &[a, b]);
    s.tick = 650;
    let next = render(&mut r, &s);
    s.tick = 700;
    let again = render(&mut r, &s);
    assert!(same(&next, &again), "a static scene flickers");
}

/// The visual checklist images of Apex Circuit and the grey box (#102):
/// all lamps off, all lamps on and warm (tick 200), and the grey box with
/// `gi` 0 and 1; each also checked analytically (no black void, no
/// magenta, lit brighter than unlit, no white-out).
#[test]
fn req_vis_004_checklist_images() {
    let load = |dir: PathBuf| {
        support::on_big_stack(move || {
            let checked = validate_table(&dir).unwrap();
            let sim = load_checked(&checked, SimConfig::default()).unwrap();
            (TableVisuals::of(&checked), *sim.snapshot())
        })
    };
    let (apex, s0) = load(apex_support::apex_bundle().to_path_buf());
    assert!(!apex.lamp_sources.is_empty());
    for (size, tag) in [((1280, 720), "1280x720"), ((1080, 1920), "1080x1920")] {
        let mut r = renderer(&apex, size);
        let mut off = s0;
        off.lamps = [0.0; pin_core::snapshot::MAX_LAMPS];
        off.tick = 200;
        off.gi = [1.0, 0.9, 0.75, 1.0];
        let dark = settle(&mut r, &off, 3);
        let mut on = off;
        on.lamps = [1.0; pin_core::snapshot::MAX_LAMPS];
        let mut r = renderer(&apex, size);
        let lit = settle(&mut r, &on, 3);
        save(&dark, &format!("apex_lamps_off_{tag}"));
        save(&lit, &format!("apex_lamps_on_{tag}"));
        no_nan_magenta(&lit);
        let total = |img: &RgbaImage| {
            img.pixels
                .chunks_exact(4)
                .map(|p| u64::from(p[0]) + u64::from(p[1]) + u64::from(p[2]))
                .sum::<u64>()
        };
        assert!(total(&lit) > total(&dark), "lamps on is not brighter");
        let white = lit
            .pixels
            .chunks_exact(4)
            .filter(|p| p[0] == 255 && p[1] == 255 && p[2] == 255)
            .count();
        assert!(
            white * 50 < lit.pixels.len() / 4,
            "white-out: {white} pixels"
        );
        assert!(
            lit.pixels.chunks_exact(4).all(|p| p[..3] != [0, 0, 0]),
            "black void"
        );
        // Each lit insert source is brighter in its own colour than unlit.
        let cam = *r.camera();
        for s in &apex.lamp_sources {
            let q = project(&cam, s.position, size.0, size.1);
            let (a, b) = (mean_lin(&lit, q, 1), mean_lin(&dark, q, 1));
            assert!(
                luma(a) > luma(b),
                "lamp {} not brighter: {a:?} vs {b:?}",
                s.lamp
            );
        }
    }
    // The grey box has no GI lamps: add a string along each side edge
    // (lamps 200..206, 30 mm above the playfield), warm white.
    let (mut grey, g) = load(support::greybox_inserts_bundle().to_path_buf());
    let (lo, hi) = grey.bounds;
    for (i, (x, y)) in [0.02, hi[0] - 0.02]
        .into_iter()
        .flat_map(|x| [0.25, 0.5, 0.75].map(|f| (x, lo[1] + f * (hi[1] - lo[1]))))
        .enumerate()
    {
        grey.lamp_sources
            .push(lamp(200 + i, LampKind::Gi, [x, y, 0.03], [1.0, 0.85, 0.6]));
    }
    let mut imgs = Vec::new();
    for (gi, tag) in [([0.0; 4], "gi0"), ([1.0; 4], "gi1")] {
        let mut s = g;
        s.tick = 200;
        s.gi = gi;
        s.lamps = [1.0; pin_core::snapshot::MAX_LAMPS];
        let mut r = renderer(&grey, (1280, 720));
        let img = settle(&mut r, &s, 3);
        save(&img, &format!("greybox_{tag}"));
        no_nan_magenta(&img);
        let cam = *r.camera();
        let edge = project(
            &cam,
            [0.05, lo[1] + 0.5 * (hi[1] - lo[1]), lo[2].max(0.0)],
            1280,
            720,
        );
        imgs.push(mean_lin(&img, edge, 2));
    }
    // REQ-VIS-004: the GI lamps brighten the playfield edge. The GI light
    // is reflected in proportion to the floor albedo, so the criterion is a
    // relative increase, not an absolute luma step (#427 KP-181: the art
    // floor is darker than the old flat wood; measured on lavapipe the
    // ratio is 1.18 on the art floor and 1.44 on wood, while GI off gives
    // exactly 1.0).
    let gain = luma(imgs[1]) / luma(imgs[0]);
    assert!(
        gain > 1.10,
        "GI did not brighten the edge: gain {gain:.3}, {imgs:?}"
    );
    assert!(
        imgs[1][0] - imgs[0][0] > imgs[1][2] - imgs[0][2],
        "GI is not warm: {imgs:?}"
    );
}
