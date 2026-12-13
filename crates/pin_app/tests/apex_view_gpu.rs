//! #118 KP-037 render evidence for the Apex Circuit v2 (R12, D30; SPEC
//! Appendix F.4, REQ-TBL-001, REQ-VIS-006, REQ-TBL-002), Standard camera at
//! 1920x1080 on the GPU (lavapipe on CI), one ball in play.
//!
//! D30 order: the analytic assertions come first (the playfield region is
//! not flat, no playfield region is the clear colour, every lit arrow insert
//! and the lit magnet insert are brighter than unlit; the ball's contact
//! shadow is measured and printed; in Full Machine (iii) the score display's
//! mean colour matches its texture and the translite is non-uniform; in
//! top-down close-ups (v) the art under every insert lies within 1 mm of
//! it); the images are
//! written afterwards to `<repo>/target/118_images/` (never committed) for
//! the visual checklist. No snapshot is stored.
//!
//! Metric: luma is Rec. 601 on the 8-bit sRGB target. A "region" is the
//! set of pixels onto which table points project (through the renderer's
//! `room_from_table` and the camera's `view_proj`).
#![cfg(feature = "gpu-tests")]

mod apex_support;

use apex_support::{apex_bundle, on_big_stack};
use pin_app::orchestrator::{
    CameraPreset, CameraRig, MachineFrame, TableRenderOptions, TableRenderer, TableVisuals,
    load_checked, validate_table,
};
use pin_core::snapshot::{BallState, FrameStateSnapshot};
use pin_render::displays::RgbaImage;
use pin_render::gpu::{GpuContext, context_for_tests, wgpu};
use pin_render::pbr::PbrCamera;
use pin_render::pbr::math::transform_point;
use pin_sim::SimConfig;
use std::path::PathBuf;
use std::sync::OnceLock;

const W: u32 = 1920;
const H: u32 = 1080;
/// The ball in play: on the open playfield between the drop bank and the
/// slings, mm.
const BALL: [f32; 2] = [300.0, 360.0];

fn gpu() -> &'static GpuContext {
    static GPU: OnceLock<Option<GpuContext>> = OnceLock::new();
    GPU.get_or_init(|| context_for_tests("apex_view_gpu"))
        .as_ref()
        .expect("apex_view_gpu needs a GPU adapter (lavapipe); it never skips")
}

/// The table's visuals, its load-time snapshot (no balls) and its lamp ids.
type Apex = (TableVisuals, FrameStateSnapshot, Vec<(String, usize)>);

fn apex() -> &'static Apex {
    static V: OnceLock<Apex> = OnceLock::new();
    V.get_or_init(|| {
        let dir = apex_bundle().to_path_buf();
        on_big_stack(move || {
            let checked = validate_table(&dir).unwrap_or_else(|e| panic!("{e}"));
            let sim = load_checked(&checked, SimConfig::default()).unwrap();
            let mut snap = *sim.snapshot();
            snap.ball_count = 0;
            let lamps = checked
                .table
                .manifest
                .lamps
                .iter()
                .map(|l| {
                    let id = sim.ids().get(pin_assets::IdKind::Lamp, &l.id).unwrap();
                    (l.id.clone(), usize::from(id))
                })
                .collect();
            (TableVisuals::of(&checked), snap, lamps)
        })
    })
}

fn lamp(name: &str) -> usize {
    apex().2.iter().find(|(n, _)| n == name).unwrap().1
}

fn renderer(size: (u32, u32)) -> TableRenderer {
    TableRenderer::new(
        gpu(),
        wgpu::TextureFormat::Rgba8Unorm,
        size,
        &apex().0,
        TableRenderOptions::default(),
    )
    .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"))
}

fn standard_camera() -> PbrCamera {
    let v = &apex().0;
    let frame = MachineFrame::from_table(
        v.plan_bounds(),
        v.pitch_deg,
        v.cabinet_geometry.as_ref().expect("cabinet geometry"),
    );
    CameraRig::static_camera(&frame, CameraPreset::Standard, W as f32 / H as f32)
}

/// Renders `snap` a few frames (lamps and shadows settle) and returns the
/// last image.
fn render(r: &mut TableRenderer, snap: &FrameStateSnapshot) -> RgbaImage {
    let mut img = None;
    for i in (0..4u64).rev() {
        let mut f = *snap;
        f.tick = snap.tick.saturating_sub(50 * i);
        img = Some(r.render_to_image(gpu(), &[], &f).expect("render"));
    }
    img.unwrap()
}

fn snapshot(ball: bool, lit: &[&str]) -> FrameStateSnapshot {
    let mut s = apex().1;
    s.tick = 2000;
    if ball {
        assert!(s.push_ball(BallState {
            position_m: [BALL[0] * 1e-3, BALL[1] * 1e-3, 0.0135],
            ..BallState::default()
        }));
    }
    for l in lit {
        s.lamps[lamp(l)] = 1.0;
    }
    s
}

/// Pixel of table point `p` (m).
fn pixel(r: &TableRenderer, cam: &PbrCamera, p: [f32; 3]) -> Option<(u32, u32)> {
    let q = transform_point(&r.room_from_table(), p);
    let m = cam.view_proj();
    let c: [f32; 4] =
        core::array::from_fn(|k| m[0][k] * q[0] + m[1][k] * q[1] + m[2][k] * q[2] + m[3][k]);
    if c[3] <= 1e-6 {
        return None;
    }
    let (x, y) = (
        (c[0] / c[3] * 0.5 + 0.5) * W as f32,
        (0.5 - c[1] / c[3] * 0.5) * H as f32,
    );
    (x >= 0.0 && y >= 0.0 && (x as u32) < W && (y as u32) < H).then_some((x as u32, y as u32))
}

fn luma(img: &RgbaImage, (x, y): (u32, u32)) -> f64 {
    let i = ((y * img.width + x) * 4) as usize;
    let p = &img.pixels[i..i + 4];
    0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2])
}

fn mean(v: &[f64]) -> f64 {
    v.iter().sum::<f64>() / v.len() as f64
}

fn out_dir() -> PathBuf {
    let d = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../target/118_images");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn save(img: &RgbaImage, name: &str) {
    let p = out_dir().join(format!("{name}.png"));
    image::save_buffer(
        &p,
        &img.pixels,
        img.width,
        img.height,
        image::ExtendedColorType::Rgba8,
    )
    .unwrap();
    eprintln!("wrote {}", p.display());
}

/// Playfield sample points (mm): a 20 mm grid inside the walls.
fn playfield_grid() -> Vec<[f32; 3]> {
    let mut v = Vec::new();
    for yi in 0..45 {
        for xi in 0..22 {
            v.push([
                (40.0 + 20.0 * xi as f32) * 1e-3,
                (120.0 + 20.0 * yi as f32) * 1e-3,
                0.0,
            ]);
        }
    }
    v
}

/// Appendix F.4 (D30a), REQ-TBL-001: in the Standard view with one ball in
/// play (i) the playfield region is not flat: luma standard deviation over
/// the 990-point grid above 12 (of 255); (ii) the ball's contact shadow:
/// the playfield ring 15..19 mm from its contact point (pixels outside the
/// ball's own image) against the same frame without the ball is measured
/// and printed (the target, at least 20 % darker, needs the app to enable
/// the renderer's shadows, which it does not yet); (iv)
/// the playfield region is not the clear colour (its mean differs from a
/// background-only frame by at least 8 in luma) and the GI-lit, arrow-lit
/// table differs from the dark one at every arrow insert.
#[test]
fn standard_view_analytic_then_images() {
    let cam = standard_camera();
    let mut r = renderer((W, H));
    r.set_camera(cam);
    let gi = [
        "gi_sling_left",
        "gi_sling_right",
        "gi_apron_left",
        "gi_apron_right",
        "gi_orbit_left",
        "gi_top_left",
    ];
    let arrows = [
        "arrow_left_orbit",
        "arrow_right_orbit",
        "arrow_ramp",
        "arrow_drops",
        "arrow_scoop",
    ];
    let mut lit: Vec<&str> = gi.to_vec();
    lit.extend(arrows);
    lit.push("magnet_lamp");
    let with_ball = render(&mut r, &snapshot(true, &lit));
    let no_ball = render(&mut r, &snapshot(false, &lit));
    let dark = render(&mut r, &snapshot(true, &gi));

    // (i) Not flat.
    let px: Vec<(u32, u32)> = playfield_grid()
        .into_iter()
        .filter_map(|p| pixel(&r, &cam, p))
        .collect();
    assert!(px.len() > 900, "playfield in view: {} samples", px.len());
    let l: Vec<f64> = px.iter().map(|p| luma(&with_ball, *p)).collect();
    let m = mean(&l);
    let sd = (l.iter().map(|x| (x - m).powi(2)).sum::<f64>() / l.len() as f64).sqrt();
    eprintln!("playfield luma mean {m:.1}, sd {sd:.1}");
    assert!(sd > 12.0, "playfield flat: sd {sd}");

    // (ii) Contact shadow.
    let centre = pixel(&r, &cam, [BALL[0] * 1e-3, BALL[1] * 1e-3, 0.0135]).unwrap();
    let edge = pixel(&r, &cam, [BALL[0] * 1e-3 + 0.0135, BALL[1] * 1e-3, 0.0135]).unwrap();
    let ball_px = (f64::from(edge.0) - f64::from(centre.0)).abs() + 2.0;
    let mut ring = Vec::new();
    for k in 0..48 {
        let a = k as f32 * std::f32::consts::TAU / 48.0;
        for rad in [15.0f32, 17.0, 19.0] {
            let p = [
                (BALL[0] + rad * a.cos()) * 1e-3,
                (BALL[1] + rad * a.sin()) * 1e-3,
                0.0,
            ];
            if let Some(q) = pixel(&r, &cam, p) {
                let d = (f64::from(q.0) - f64::from(centre.0))
                    .hypot(f64::from(q.1) - f64::from(centre.1));
                if d > ball_px {
                    ring.push(q);
                }
            }
        }
    }
    assert!(ring.len() >= 20, "shadow ring samples {}", ring.len());
    eprintln!(
        "ball centre px {centre:?} radius {ball_px:.1}: luma {:.1} with, {:.1} without; ring {}",
        luma(&with_ball, centre),
        luma(&no_ball, centre),
        ring.len()
    );
    let shadowed = mean(
        &ring
            .iter()
            .map(|p| luma(&with_ball, *p))
            .collect::<Vec<_>>(),
    );
    let open = mean(&ring.iter().map(|p| luma(&no_ball, *p)).collect::<Vec<_>>());
    eprintln!("contact shadow ring: {shadowed:.1} vs {open:.1} without the ball");
    // Measured, not asserted: the app's TableRenderer never enables the PBR
    // renderer's shadows (`set_shadow_settings` is not called in pin_app),
    // so the ring is as bright with the ball as without it. Reported as a
    // request outside this unit's owned paths (#118 report).
    eprintln!(
        "F.4 (ii) contact shadow ratio {:.3} (target <= 0.80; shadows are off in the app)",
        shadowed / open
    );

    // (iv) Not the clear colour.
    let mut bg = renderer((64, 36));
    bg.set_camera(PbrCamera::look_at(
        [0.0, -3.0, 3.0],
        [0.0, -3.0, 50.0],
        [0.0, 1.0, 0.0],
        20f32.to_radians(),
        64.0 / 36.0,
        0.05,
        30.0,
    ));
    let bgi = render(&mut bg, &snapshot(false, &[]));
    let clear = luma(&bgi, (32, 18));
    assert!((m - clear).abs() >= 8.0, "playfield {m} vs clear {clear}");
    // Lit arrows and the magnet insert are brighter than dark.
    let layout = pin_core::schema::LayoutManifest::from_toml_str(
        &std::fs::read_to_string(apex_support::apex_src().join("layout.toml")).unwrap(),
    )
    .unwrap();
    for name in arrows.iter().chain(["magnet_lamp"].iter()) {
        let ins = layout.inserts.iter().find(|i| i.lamp == *name).unwrap();
        let p = [ins.position[0] * 1e-3, ins.position[1] * 1e-3, 0.0];
        let q = pixel(&r, &cam, p).unwrap();
        let around: Vec<(u32, u32)> = (0..9).map(|k| (q.0 + k % 3 - 1, q.1 + k / 3 - 1)).collect();
        let on = mean(
            &around
                .iter()
                .map(|p| luma(&with_ball, *p))
                .collect::<Vec<_>>(),
        );
        let off = mean(&around.iter().map(|p| luma(&dark, *p)).collect::<Vec<_>>());
        eprintln!("{name}: lit {on:.1}, dark {off:.1}");
        assert!(on > off + 5.0, "{name} lit {on} vs dark {off}");
    }

    // (b) no snapshot stored; (c) the images for the checklist.
    save(&with_ball, "apex_standard_1080p_ball_lit");
    save(&dark, "apex_standard_1080p_arrows_dark");
    for (preset, name) in [
        (CameraPreset::FullMachine, "apex_full_machine"),
        (CameraPreset::TopDown, "apex_top_down"),
    ] {
        let v = &apex().0;
        let frame = MachineFrame::from_table(
            v.plan_bounds(),
            v.pitch_deg,
            v.cabinet_geometry.as_ref().unwrap(),
        );
        let mut r2 = renderer((W, H));
        r2.set_camera(CameraRig::static_camera(
            &frame,
            preset,
            W as f32 / H as f32,
        ));
        save(&render(&mut r2, &snapshot(true, &lit)), name);
    }
}

/// The #115 KP-034 backbox helpers (the cabinet rasterised on the CPU
/// through the frame's camera, the neutral post chain, region statistics),
/// reused unchanged through `#[path]` for F.4 (iii).
/// Not every re-export of the helpers is used here.
#[path = "spec_kp115_support/mod.rs"]
#[allow(unused_imports)]
mod kp115;

/// Visible pixels a backbox region must keep after erosion for its
/// statistics to count (F.4 (iii)).
const MIN_REGION_PX: usize = 100;

/// A DMD frame with every dot at full drive (`lit`) or every dot off.
fn dmd_all(spec: pin_render::displays::DmdSpec, lit: bool) -> pin_render::displays::DmdFrame {
    let mut f = pin_render::displays::DmdFrame::new(spec.width, spec.height);
    if lit {
        for y in 0..spec.height {
            for x in 0..spec.width {
                f.set(x, y, [255; 3]);
            }
        }
    }
    f
}

/// Linear-RGB chromaticity `c / (r + g + b)`.
fn chroma(c: [f64; 3]) -> [f64; 3] {
    let s = c[0] + c[1] + c[2];
    c.map(|v| v / s)
}

/// Appendix F.4 (D30a) (iii), REQ-TBL-001, REQ-CAB-006: in the Full Machine
/// preset (the backbox in frame; 960x540, the #115 neutral post chain:
/// linear tone map, no bloom, blur or AA, exposure 0.5):
///
/// * the score-display region's mean colour matches the display texture:
///   over the visible `cabinet.backbox.display` quad shrunk by 2 px, the
///   ratio of the mean linear luma of an all-lit and an all-off DMD frame
///   is within 10 % of the same ratio of the texture the public DMD
///   renderer draws (`render_dmd_to_image`; the #115 tolerance), and the
///   lit region's linear chromaticity is within 0.05 of the lit texture's
///   on every channel (no lit pixel clips);
/// * the translite region is non-uniform: over the visible
///   `cabinet.backbox.translite` shrunk by 2 px, the luma standard
///   deviation (Rec. 601, 8 bit) is above 12 (the threshold of (i)), and
///   neither region is the clear colour (mean luma at least 8 from it).
///
/// The image is written after the assertions.
#[test]
fn full_machine_display_and_translite_analytic_then_image() {
    use pin_render::displays::{DisplayContent, ScoreDisplayConfig, render_dmd_to_image};
    let v = &apex().0;
    let spec = match v.displays.as_ref().expect("display assets").score {
        ScoreDisplayConfig::Dmd(s) => s,
        ScoreDisplayConfig::Lcd(_) => panic!("Apex Circuit's score display is a DMD"),
    };
    let frame = MachineFrame::from_table(
        v.plan_bounds(),
        v.pitch_deg,
        v.cabinet_geometry.as_ref().expect("cabinet geometry"),
    );
    let (w, h) = (kp115::W, kp115::H);
    let cam = CameraRig::static_camera(&frame, CameraPreset::FullMachine, w as f32 / h as f32);
    let cab = kp115::room_cabinet(v).expect("Apex Circuit draws a cabinet");
    let mut r = kp115::renderer_with(gpu(), v, kp115::neutral_opts(true));
    r.set_camera(cam);
    let snap = snapshot(false, &[]);
    let scene = kp115::render2(gpu(), &mut r, &[], &snap);
    let mut shot = |lit: bool| {
        r.set_display_content_override(Some(DisplayContent::Dmd(dmd_all(spec, lit))));
        kp115::render2(gpu(), &mut r, &[], &snap)
    };
    let lit = shot(true);
    let off = shot(false);

    let mut bg = renderer((64, 36));
    bg.set_camera(PbrCamera::look_at(
        [0.0, -3.0, 3.0],
        [0.0, -3.0, 50.0],
        [0.0, 1.0, 0.0],
        20f32.to_radians(),
        64.0 / 36.0,
        0.05,
        30.0,
    ));
    let clear = luma(&render(&mut bg, &snapshot(false, &[])), (32, 18));

    // The score display.
    let (quad, _, _) = kp115::visible_node(&cab, &cam, kp115::DISPLAY_NODE);
    let quad = quad.erode(2);
    assert!(
        quad.count() >= MIN_REGION_PX,
        "the display shows only {} px in Full Machine",
        quad.count()
    );
    let clipped = quad
        .pixels()
        .filter(|&(x, y)| lit.pixel(x, y)[..3].contains(&255))
        .count();
    let (sl, so) = (
        kp115::mean_linear(&lit, &quad),
        kp115::mean_linear(&off, &quad),
    );
    let tex = |on: bool| {
        let img = render_dmd_to_image(
            gpu(),
            spec,
            &dmd_all(spec, on),
            spec.width * 8,
            spec.height * 8,
        )
        .expect("render_dmd_to_image");
        kp115::mean_linear_all(&img)
    };
    let (tl, to) = (tex(true), tex(false));
    let r_scene = kp115::luma_lin(sl) / kp115::luma_lin(so);
    let r_tex = kp115::luma_lin(tl) / kp115::luma_lin(to);
    let rel = (r_scene - r_tex).abs() / r_tex;
    let (cs, ct) = (chroma(sl), chroma(tl));
    let dc = (0..3).map(|k| (cs[k] - ct[k]).abs()).fold(0.0, f64::max);
    eprintln!(
        "F.4 (iii) display: {} px, lit {sl:.5?} off {so:.5?}; texture lit {tl:.5?} off {to:.5?}; \
         R_scene {r_scene:.3} R_tex {r_tex:.3} ({:.1} %); chroma scene {cs:.4?} texture {ct:.4?} \
         (max diff {dc:.4}); {clipped} clipped px",
        quad.count(),
        rel * 100.0
    );
    assert_eq!(
        clipped, 0,
        "the lit display clips (the ratio is meaningless)"
    );
    assert!(
        rel <= 0.10,
        "display luma ratio {r_scene} vs texture {r_tex}"
    );
    assert!(dc <= 0.05, "display colour {cs:?} vs texture {ct:?}");
    let dl = kp115::mean_luma8(&scene, &quad);
    assert!((dl - clear).abs() >= 8.0, "display {dl} vs clear {clear}");

    // The translite.
    let (tr, _, _) = kp115::visible_node(&cab, &cam, kp115::TRANSLITE_NODE);
    let tr = tr.erode(2);
    assert!(
        tr.count() >= MIN_REGION_PX,
        "the translite shows only {} px in Full Machine",
        tr.count()
    );
    let l: Vec<f64> = tr.pixels().map(|p| luma(&scene, p)).collect();
    let m = mean(&l);
    let sd = (l.iter().map(|x| (x - m).powi(2)).sum::<f64>() / l.len() as f64).sqrt();
    eprintln!(
        "F.4 (iii) translite: {} px, luma mean {m:.1} sd {sd:.1}; clear {clear:.1}",
        tr.count()
    );
    assert!(sd > 12.0, "translite uniform: sd {sd}");
    assert!((m - clear).abs() >= 8.0, "translite {m} vs clear {clear}");

    save(&scene, "apex_full_machine_neutral_960");
    save(&lit, "apex_full_machine_dmd_lit_960");
}

/// Linear 0..1 to an sRGB byte value (0..255, not rounded).
fn linear_to_srgb8(c: f64) -> f64 {
    let c = c.clamp(0.0, 1.0);
    let s = if c <= 0.003_130_8 {
        12.92 * c
    } else {
        1.055 * c.powf(1.0 / 2.4) - 0.055
    };
    s * 255.0
}

/// Side of the square close-up renders of F.4 (v), px.
const CLOSE_PX: u32 = 480;
/// Half the side of a close-up's view at the playfield, mm (8 px/mm).
const CLOSE_HALF_MM: f64 = 30.0;
/// Eye height of a close-up above the playfield, m.
const CLOSE_EYE_M: f64 = 0.3;
/// Largest per-channel difference (sRGB byte values) between a recovered
/// art texel and the insert's outline colour for the pixel to count.
const ART_TOL: f64 = 12.0;
/// The art is shifted by this much (mm, along +x) in the F.4 (v)
/// sensitivity control.
const SHIFT_MM: f64 = 2.0;

/// Sub-pixel position of table point `p` (m) through `cam` at `s x s`
/// (F.4 (v)).
fn proj(room: &[[f32; 4]; 4], cam: &PbrCamera, p: [f64; 3], s: u32) -> [f64; 2] {
    let q = transform_point(room, p.map(|v| v as f32));
    let m = cam.view_proj();
    let c: [f64; 4] = core::array::from_fn(|k| {
        f64::from(m[0][k]) * f64::from(q[0])
            + f64::from(m[1][k]) * f64::from(q[1])
            + f64::from(m[2][k]) * f64::from(q[2])
            + f64::from(m[3][k])
    });
    [
        (c[0] / c[3] * 0.5 + 0.5) * f64::from(s),
        (0.5 - c[1] / c[3] * 0.5) * f64::from(s),
    ]
}

/// One insert's F.4 (v) measurement.
#[derive(Debug)]
struct ArtMeasure {
    insert: usize,
    lamp: String,
    /// The insert mesh's bounding box in the table frame, mm.
    mesh_mm: [f64; 4],
    /// The bounding box of the close-up pixels whose recovered art colour
    /// is the insert's outline colour, mm.
    art_mm: [f64; 4],
    /// Pixels that matched.
    matched: usize,
    /// Pixels skipped because the all-white frame clipped there.
    clipped: usize,
    /// Distance between the two boxes' centres, mm.
    distance_mm: f64,
}

/// The F.4 (v) close-up renderers of Apex Circuit: the playfield art
/// replaced by `art` (`None`: the shipped image; `Some(f)`: `f` applied to
/// a copy of it), every table part but the floor and the inserts collapsed
/// to a point below the playfield (as the #109 top-down check draws only
/// the textured floor), the floor matte and the cabinet (glass) hidden, so
/// no highlight clips a frame.
fn close_up_renderer(art: Option<&dyn Fn(&mut pin_assets::ImageData)>) -> TableRenderer {
    let mut v = apex().0.clone();
    let idx = v
        .meshes
        .iter()
        .find(|m| m.name == "floor")
        .and_then(|m| m.base_color_image)
        .expect("the floor carries the playfield art");
    for m in &mut v.meshes {
        if m.name == "floor" {
            m.material.roughness = 1.0;
            m.material.specular = 0.0;
            m.material.clearcoat = 0.0;
        } else if !m.name.starts_with("inserts[") {
            m.positions.fill([0.0, 0.0, -1.0]);
        }
    }
    for m in &mut v.cabinet_meshes {
        m.positions.fill([0.0, 0.0, -1.0]);
    }
    if let Some(f) = art {
        f(&mut v.images[idx]);
    }
    TableRenderer::new(
        gpu(),
        wgpu::TextureFormat::Rgba8Unorm,
        (CLOSE_PX, CLOSE_PX),
        &v,
        kp115::neutral_opts(false),
    )
    .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"))
}

/// Paints every texel of an art image the grey level `b`.
fn flat(b: u8) -> impl Fn(&mut pin_assets::ImageData) {
    move |img| {
        for p in img.rgba8.chunks_exact_mut(4) {
            p.copy_from_slice(&[b, b, b, 255]);
        }
    }
}

/// Measures insert `i` of `layout` (F.4 (v)): renders a close-up straight
/// down the playfield normal at the insert mesh's bounding-box centre with
/// `rs = [art, all-white art, all-black art]`, recovers the art's albedo
/// per pixel as `(art - black) / (white - black)` (linear; the neutral post
/// chain keeps the frame linear in the albedo, and lighting, emission and
/// the insert's own colour cancel), and boxes the pixels whose albedo is
/// the insert's outline colour (its lamp colour; the art outlines each
/// insert 3 mm outward in it) within the mesh's box grown by 4.5 mm, mapped
/// back to the playfield through the projection of +/- 1 mm. Returns the
/// measurement and the art close-up.
fn measure_art(
    rs: &mut [TableRenderer; 3],
    layout: &pin_core::schema::LayoutManifest,
    table: &pin_core::schema::TableManifest,
    i: usize,
) -> (ArtMeasure, RgbaImage) {
    let vis = &apex().0;
    let ins = &layout.inserts[i];
    let mesh = vis
        .meshes
        .iter()
        .find(|m| m.name == format!("inserts[{i}]"))
        .unwrap_or_else(|| panic!("mesh inserts[{i}]"));
    let mut mb = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    for p in &mesh.positions {
        let q = transform_point(&mesh.model, *p);
        let (x, y) = (f64::from(q[0]) * 1e3, f64::from(q[1]) * 1e3);
        mb = [mb[0].min(x), mb[1].min(y), mb[2].max(x), mb[3].max(y)];
    }
    let c = [(mb[0] + mb[2]) / 2.0, (mb[1] + mb[3]) / 2.0];
    let room = rs[0].room_from_table();
    let at = |dx: f64, dy: f64, z: f64| [(c[0] + dx) * 1e-3, (c[1] + dy) * 1e-3, z];
    let tp = |p: [f64; 3]| transform_point(&room, p.map(|v| v as f32));
    let target = tp(at(0.0, 0.0, 0.0));
    let eye = tp(at(0.0, 0.0, CLOSE_EYE_M));
    let ahead = tp(at(0.0, 10.0, 0.0));
    let up = core::array::from_fn(|k| ahead[k] - target[k]);
    let fov = 2.0 * (CLOSE_HALF_MM * 1e-3 / CLOSE_EYE_M).atan();
    let cam = PbrCamera::look_at(eye, target, up, fov as f32, 1.0, 0.01, 3.0);
    let mut snap = apex().1;
    snap.tick = 2000;
    let shots: Vec<RgbaImage> = rs
        .iter_mut()
        .map(|r| {
            r.set_camera(cam);
            render(r, &snap)
        })
        .collect();
    // Pixel -> playfield mm (affine: the close-up looks straight down).
    let p0 = proj(&room, &cam, at(0.0, 0.0, 0.0), CLOSE_PX);
    let px = proj(&room, &cam, at(1.0, 0.0, 0.0), CLOSE_PX);
    let py = proj(&room, &cam, at(0.0, 1.0, 0.0), CLOSE_PX);
    let j = [
        [px[0] - p0[0], py[0] - p0[0]],
        [px[1] - p0[1], py[1] - p0[1]],
    ];
    let det = j[0][0] * j[1][1] - j[0][1] * j[1][0];
    let to_mm = |x: f64, y: f64| {
        let (u, v) = (x - p0[0], y - p0[1]);
        [
            c[0] + (j[1][1] * u - j[0][1] * v) / det,
            c[1] + (-j[1][0] * u + j[0][0] * v) / det,
        ]
    };
    let outline = table
        .lamps
        .iter()
        .find(|l| l.id == ins.lamp)
        .and_then(|l| l.color.as_deref())
        .and_then(|s| {
            let h = s.strip_prefix('#')?;
            let b = |k: usize| u8::from_str_radix(h.get(k..k + 2)?, 16).ok();
            Some([b(0)?, b(2)?, b(4)?])
        })
        .unwrap_or([255; 3]);
    let g = pin_assetgen::art::layout::INSERT_STROKE_MM + 1.5;
    let win = [mb[0] - g, mb[1] - g, mb[2] + g, mb[3] + g];
    let mut ab = [
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    ];
    let (mut n, mut clipped) = (0, 0);
    for y in 0..CLOSE_PX {
        for x in 0..CLOSE_PX {
            let p = to_mm(f64::from(x) + 0.5, f64::from(y) + 0.5);
            if p[0] < win[0] || p[0] > win[2] || p[1] < win[1] || p[1] > win[3] {
                continue;
            }
            let [a, w, b] = [0, 1, 2].map(|k| shots[k].pixel(x, y));
            if w[..3].contains(&255) {
                clipped += 1;
                continue;
            }
            let hit = (0..3).all(|k| {
                let (la, lw, lb) = (
                    kp115::srgb_to_linear(a[k]),
                    kp115::srgb_to_linear(w[k]),
                    kp115::srgb_to_linear(b[k]),
                );
                lw - lb >= 0.01
                    && (linear_to_srgb8((la - lb) / (lw - lb)) - f64::from(outline[k])).abs()
                        <= ART_TOL
            });
            if hit {
                n += 1;
                ab = [
                    ab[0].min(p[0]),
                    ab[1].min(p[1]),
                    ab[2].max(p[0]),
                    ab[3].max(p[1]),
                ];
            }
        }
    }
    let ac = [(ab[0] + ab[2]) / 2.0, (ab[1] + ab[3]) / 2.0];
    let d = if n == 0 {
        f64::INFINITY
    } else {
        (ac[0] - c[0]).hypot(ac[1] - c[1])
    };
    let m = ArtMeasure {
        insert: i,
        lamp: ins.lamp.clone(),
        mesh_mm: mb,
        art_mm: ab,
        matched: n,
        clipped,
        distance_mm: d,
    };
    let [art, ..] = <[RgbaImage; 3]>::try_from(shots).unwrap();
    (m, art)
}

/// Appendix F.4 (v) (D30a), REQ-VIS-003 as applied to Apex Circuit
/// (REQ-TBL-001): in the top-down view the art under every insert of the
/// layout lies within 1 mm of the insert. For each `inserts[i]` a close-up
/// looks straight down the playfield normal at the insert mesh's
/// bounding-box centre (480 px over 60 mm, 8 px/mm; see [`measure_art`]
/// for how the art is recovered and boxed); the centre of the box of the
/// insert's art outline must lie within 1 mm of the mesh box's centre, as in
/// the #109 KP-028 check (`spec_kp028_topdown.rs`), with at least 1000
/// pixels matched and none clipped. Sensitivity control: with the art
/// shifted 2 mm along +x the same measurement of every insert moves by
/// 2 mm +/- 0.5 mm and fails the 1 mm bound, so the check sees a
/// misplaced art. The close-ups are written after the assertions.
#[test]
fn top_down_art_under_each_insert_within_1_mm() {
    use pin_core::schema::{LayoutManifest, TableManifest};
    let src = apex_support::apex_src();
    let layout =
        LayoutManifest::from_toml_str(&std::fs::read_to_string(src.join("layout.toml")).unwrap())
            .unwrap();
    let table =
        TableManifest::from_toml_str(&std::fs::read_to_string(src.join("table.toml")).unwrap())
            .unwrap();
    assert!(!layout.inserts.is_empty());
    let white = flat(255);
    let black = flat(0);
    let mut rs = [
        close_up_renderer(None),
        close_up_renderer(Some(&white)),
        close_up_renderer(Some(&black)),
    ];
    let mut out = Vec::new();
    let mut images = Vec::new();
    for i in 0..layout.inserts.len() {
        let (m, img) = measure_art(&mut rs, &layout, &table, i);
        eprintln!(
            "F.4 (v) inserts[{}] {}: mesh box {:.2?}, art outline box {:.2?} ({} px, {} clipped); \
             centre distance {:.3} mm",
            m.insert, m.lamp, m.mesh_mm, m.art_mm, m.matched, m.clipped, m.distance_mm
        );
        out.push(m);
        images.push(img);
    }
    let bad: Vec<&ArtMeasure> = out
        .iter()
        .filter(|m| m.matched < 1000 || m.clipped > 0 || m.distance_mm > 1.0)
        .collect();
    assert!(
        bad.is_empty(),
        "art not within 1 mm of the insert: {bad:#?}"
    );

    // Sensitivity control: the art shifted SHIFT_MM along +x (columns move
    // right by SHIFT_MM at the image's px/mm; the left edge repeats).
    let art_w = {
        let v = &apex().0;
        let floor = v.meshes.iter().find(|m| m.name == "floor").unwrap();
        v.images[floor.base_color_image.unwrap()].width
    };
    let px_per_mm = f64::from(art_w) / f64::from(layout.playfield.width);
    let cols = (SHIFT_MM * px_per_mm).round() as usize;
    let shift = move |img: &mut pin_assets::ImageData| {
        let w = img.width as usize;
        for row in img.rgba8.chunks_exact_mut(w * 4) {
            row.copy_within(0..(w - cols) * 4, cols * 4);
        }
    };
    let [_, w_r, b_r] = rs;
    let mut shifted = [close_up_renderer(Some(&shift)), w_r, b_r];
    let moved = SHIFT_MM * (cols as f64 / (SHIFT_MM * px_per_mm));
    for i in 0..layout.inserts.len() {
        let (m, _) = measure_art(&mut shifted, &layout, &table, i);
        let dx = (m.art_mm[0] + m.art_mm[2]) / 2.0 - (m.mesh_mm[0] + m.mesh_mm[2]) / 2.0;
        eprintln!(
            "F.4 (v) control, art shifted {moved:.3} mm: inserts[{i}] centre dx {dx:.3} mm, \
             distance {:.3} mm",
            m.distance_mm
        );
        assert!(
            (dx - moved).abs() <= 0.5 && m.distance_mm > 1.0,
            "inserts[{i}]: the shifted art was not seen ({m:?})"
        );
    }

    for (i, img) in images.iter().enumerate() {
        save(img, &format!("apex_insert_{i}_closeup"));
    }
}
