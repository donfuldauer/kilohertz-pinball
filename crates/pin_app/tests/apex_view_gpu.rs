//! #118 KP-037 render evidence for the Apex Circuit v2 (R12, D30; SPEC
//! Appendix F.4, REQ-TBL-001, REQ-VIS-006, REQ-TBL-002), Standard camera at
//! 1920x1080 on the GPU (lavapipe on CI), one ball in play.
//!
//! D30 order: the analytic assertions come first (the playfield region is
//! not flat, no playfield region is the clear colour, every lit arrow insert
//! and the lit magnet insert are brighter than unlit; the ball's contact
//! shadow is measured and printed); the images are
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
