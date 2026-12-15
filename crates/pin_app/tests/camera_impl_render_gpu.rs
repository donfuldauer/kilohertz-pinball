//! KP-020 / #100 Implementer GPU test: the camera presets rendered through
//! the real `TableRenderer::set_camera` (SPEC §7.2 REQ-CAM-001,
//! REQ-CAM-003, REQ-CAM-004, REQ-CAM-007; §7.1 REQ-VIEW-004; R12 / D30).
//!
//! The twelve desktop presets plus Custom and Cabinet (16:9 and a rotated
//! 9:16) on the grey box, and the first preset (Standard) on every shipped
//! table. Analytic pixel assertions come first (D30): the projected
//! playfield centre and every keep-set corner lie inside the image, the
//! playfield centre's pixels differ from the same pixels of a room-only
//! render (no table meshes) from the same camera (docs/DECISIONS.md "#100
//! KP-020 — GPU check: playfield vs room by colour, not luminance"), and the
//! ball's pixels differ from a render without the ball. Only then is each image saved as a PNG
//! under `<target dir>/camera_images/` (never committed) for the
//! verifier's visual checklist.
//!
//! A required GPU target: without an adapter every test FAILS (never
//! skips); `PIN_REQUIRE_GPU=1` makes `context_for_tests` itself fail.
#![cfg(feature = "gpu-tests")]

#[path = "profiler_support/mod.rs"]
mod profiler_support;
mod support;

use pin_app::orchestrator::{
    CabinetCameraParams, CameraPreset, CameraRig, MachineFrame, ScreenRotation, TableRenderOptions,
    TableRenderer, TableVisuals, load_checked, validate_table,
};
use pin_core::schema::cabinet::CabinetGeometry;
use pin_core::snapshot::{BallState, FrameStateSnapshot};
use pin_render::displays::RgbaImage;
use pin_render::gpu::{GpuContext, context_for_tests, wgpu};
use pin_render::pbr::math::PbrCamera;
use pin_sim::SimConfig;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

type Mat4 = [[f32; 4]; 4];

const W: u32 = 384;
const H: u32 = 216;

fn gpu() -> &'static GpuContext {
    static GPU: OnceLock<Option<GpuContext>> = OnceLock::new();
    GPU.get_or_init(|| context_for_tests("camera_impl_render_gpu"))
        .as_ref()
        .expect(
            "camera_impl_render_gpu needs a GPU adapter (PIN_REQUIRE_GPU=1 and a working \
             Vulkan/Metal/DX12 adapter, e.g. lavapipe); it never skips",
        )
}

/// A table's visuals and load-time snapshot with every ball removed.
fn load(dir: &Path) -> (TableVisuals, FrameStateSnapshot) {
    let dir = dir.to_path_buf();
    support::on_big_stack(move || {
        let checked = validate_table(&dir).unwrap_or_else(|e| panic!("validate_table: {e}"));
        let sim = load_checked(&checked, SimConfig::default())
            .unwrap_or_else(|e| panic!("load_checked: {e}"));
        let mut snap = *sim.snapshot();
        snap.ball_count = 0;
        (TableVisuals::of(&checked), snap)
    })
}

fn renderer(ctx: &GpuContext, v: &TableVisuals, size: (u32, u32)) -> TableRenderer {
    TableRenderer::new(
        ctx,
        wgpu::TextureFormat::Rgba8Unorm,
        size,
        v,
        TableRenderOptions::default(),
    )
    .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"))
}

/// The visuals with no table geometry: the room alone.
fn room_only(v: &TableVisuals) -> TableVisuals {
    let mut b = v.clone();
    b.meshes.clear();
    b.flippers.clear();
    b.debug_lines.clear();
    b.displays = None;
    b
}

fn apply(m: &Mat4, p: [f64; 3]) -> [f64; 4] {
    let mut o = [0.0f64; 4];
    for (r, v) in o.iter_mut().enumerate() {
        *v = f64::from(m[0][r]) * p[0]
            + f64::from(m[1][r]) * p[1]
            + f64::from(m[2][r]) * p[2]
            + f64::from(m[3][r]);
    }
    o
}

/// Pixel (x right, y down) of a room point through a room camera, or
/// `None` behind the eye.
fn pixel(cam: &PbrCamera, p: [f64; 3], w: u32, h: u32) -> Option<[f64; 2]> {
    let c = apply(&cam.view_proj(), p);
    (c[3] > 0.0).then(|| {
        [
            (c[0] / c[3] * 0.5 + 0.5) * f64::from(w),
            (0.5 - c[1] / c[3] * 0.5) * f64::from(h),
        ]
    })
}

fn room(f: &MachineFrame, p: [f64; 3]) -> [f64; 3] {
    let o = apply(&f.room_from_table, p);
    [o[0], o[1], o[2]]
}

/// Mean absolute RGB difference of the `(2r+1)²` block around `c`.
fn block_diff(a: &RgbaImage, b: &RgbaImage, c: [f64; 2], r: i64) -> f64 {
    let (mut acc, mut n) = (0.0, 0.0);
    for dy in -r..=r {
        for dx in -r..=r {
            let x = (c[0] as i64 + dx).clamp(0, i64::from(a.width) - 1) as u32;
            let y = (c[1] as i64 + dy).clamp(0, i64::from(a.height) - 1) as u32;
            let (p, q) = (a.pixel(x, y), b.pixel(x, y));
            for k in 0..3 {
                acc += f64::from(p[k].abs_diff(q[k]));
            }
            n += 3.0;
        }
    }
    acc / n
}

/// Largest mean-RGB difference of one pixel of the `(2r+1)²` block around
/// `c`.
fn max_pixel_diff(a: &RgbaImage, b: &RgbaImage, c: [f64; 2], r: i64) -> f64 {
    let mut worst = 0.0f64;
    for dy in -r..=r {
        for dx in -r..=r {
            let x = (c[0] as i64 + dx).clamp(0, i64::from(a.width) - 1) as u32;
            let y = (c[1] as i64 + dy).clamp(0, i64::from(a.height) - 1) as u32;
            let (p, q) = (a.pixel(x, y), b.pixel(x, y));
            let d: f64 = (0..3).map(|k| f64::from(p[k].abs_diff(q[k]))).sum();
            worst = worst.max(d / 3.0);
        }
    }
    worst
}

/// Saves `img` as `<target dir>/camera_images/<name>.png` (after the
/// analytic checks passed).
fn save(img: &RgbaImage, name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("../camera_images");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(format!("{name}.png"));
    image::RgbaImage::from_raw(img.width, img.height, img.pixels.clone())
        .expect("RGBA8 buffer")
        .save(&path)
        .unwrap_or_else(|e| panic!("save {}: {e}", path.display()));
    path
}

/// The analytic keep-set corners checked in the image: the plan corners
/// (whole-playfield presets), the backbox corners (presets that keep it)
/// or the top-third corners.
fn keep_corners(f: &MachineFrame, p: CameraPreset) -> Vec<[f64; 3]> {
    let (lo, hi) = (f.plan.0.map(f64::from), f.plan.1.map(f64::from));
    let plan = |y0: f64| {
        vec![
            room(f, [lo[0], y0, 0.0]),
            room(f, [hi[0], y0, 0.0]),
            room(f, [hi[0], hi[1], 0.0]),
            room(f, [lo[0], hi[1], 0.0]),
        ]
    };
    let bb = || {
        let (a, b) = (f.backbox_box.0, f.backbox_box.1);
        (0..8)
            .map(|i| {
                [
                    f64::from(if i & 1 == 0 { a[0] } else { b[0] }),
                    f64::from(if i & 2 == 0 { a[1] } else { b[1] }),
                    f64::from(if i & 4 == 0 { a[2] } else { b[2] }),
                ]
            })
            .collect::<Vec<_>>()
    };
    match p {
        CameraPreset::Standard | CameraPreset::FullMachine => {
            let mut v = plan(lo[1]);
            v.extend(bb());
            v
        }
        CameraPreset::BackboxShowcase => {
            let mut v = plan(lo[1] + 2.0 * (hi[1] - lo[1]) / 3.0);
            v.extend(bb());
            v
        }
        CameraPreset::FlipperZone | CameraPreset::FollowClose | CameraPreset::FollowWide => {
            Vec::new()
        }
        _ => plan(lo[1]),
    }
}

/// One rendered preset: analytic checks, then the PNG.
#[allow(clippy::too_many_arguments)]
fn check_view(
    ctx: &GpuContext,
    r: &mut TableRenderer,
    room_r: &mut TableRenderer,
    f: &MachineFrame,
    snap: &FrameStateSnapshot,
    cam: PbrCamera,
    preset: CameraPreset,
    ball: [f64; 3],
    name: &str,
) -> PathBuf {
    let (w, h) = r.size();
    r.set_camera(cam);
    room_r.set_camera(cam);
    let mut with_ball = *snap;
    let mut empty = *snap;
    if snap.ball_count == 0 {
        with_ball.push_ball(BallState {
            position_m: ball.map(|v| v as f32),
            ..BallState::default()
        });
    } else {
        // Live snapshots contain the tracked ball first, followed by any
        // captive Newton balls. Remove only the tracked ball for comparison.
        assert_eq!(snap.balls[0].position_m.map(f64::from), ball);
        empty.balls.copy_within(1..snap.ball_count as usize, 0);
        empty.ball_count -= 1;
    }
    let snap = &empty;
    // Render the no-ball frame first: the post chain keeps the previous camera
    // for motion blur and `set_camera` does not reset it, so the first frame
    // after a camera change is blurred by the jump. `plain` absorbs that, and
    // the ball frame is rendered unblurred (follow-up #416 KP-178 removes the
    // dependence on this order).
    let plain = r.render_to_image(ctx, &[], snap).unwrap();
    let img = r.render_to_image(ctx, &[], &with_ball).unwrap();
    let bare = room_r.render_to_image(ctx, &[], snap).unwrap();
    let (lo, hi) = (f.plan.0.map(f64::from), f.plan.1.map(f64::from));
    let inside =
        |q: [f64; 2]| q[0] >= 0.0 && q[0] < f64::from(w) && q[1] >= 0.0 && q[1] < f64::from(h);
    // (a) the playfield centre pixel (the follow presets: a point of the
    // playfield near the ball) is in the image and shows the playfield, not
    // the room: its 5 × 5 block differs from the room-only render.
    let probe = if preset == CameraPreset::FollowClose {
        // Up the table from the ball: with the cabinet drawn, a point just
        // below a ball near the flippers is under the lockdown bar (#114
        // fix 1, docs/DECISIONS.md "#114 KP-033 — Presets see the
        // playfield over the lockdown bar").
        [ball[0] + 0.06, ball[1] + 0.06, 0.0]
    } else if preset.is_following() {
        [ball[0] + 0.06, ball[1] - 0.06, 0.0]
    } else if preset == CameraPreset::BackboxShowcase {
        // Only the top third of the playfield is kept: its centre.
        [
            0.5 * (lo[0] + hi[0]),
            lo[1] + 5.0 / 6.0 * (hi[1] - lo[1]),
            0.0,
        ]
    } else {
        [0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1]), 0.0]
    };
    let pc = pixel(&cam, room(f, probe), w, h).expect("playfield in front");
    assert!(inside(pc), "{name}: playfield probe at {pc:?}");
    let d_room = block_diff(&img, &bare, pc, 2);
    assert!(
        d_room > 10.0,
        "{name}: playfield pixels differ from the room-only render by only {d_room:.1}"
    );
    // (a) every keep-set corner projects inside the image.
    for k in keep_corners(f, preset) {
        let q = pixel(&cam, k, w, h).unwrap_or_else(|| panic!("{name}: {k:?} behind"));
        assert!(inside(q), "{name}: keep corner {k:?} at pixel {q:?}");
    }
    // (a) the ball is visible: its pixels differ from the render without it.
    let bp = pixel(&cam, room(f, ball), w, h).expect("ball in front");
    assert!(inside(bp), "{name}: ball at {bp:?}");
    // The ball may be only a few pixels wide in the far views: the most
    // changed pixel of the 3 × 3 block at its centre.
    let d = max_pixel_diff(&img, &plain, bp, 1);
    assert!(d > 12.0, "{name}: ball pixels differ by only {d:.1}");
    // (b) only now the snapshot for the verifier.
    save(&img, name)
}

fn frame_of(v: &TableVisuals) -> MachineFrame {
    MachineFrame::from_table(
        v.plan_bounds(),
        v.pitch_deg,
        &CabinetGeometry::default_preset().unwrap(),
    )
}

/// R12 / REQ-CAM-001 / REQ-CAM-007: the twelve desktop presets, Custom and
/// Cabinet (16:9 and rotated 9:16) rendered on the grey box.
#[test]
fn req_cam_001_presets_render_on_greybox() {
    let ctx = gpu();
    let (v, snap) = load(support::greybox_bundle());
    let f = frame_of(&v);
    let (lo, hi) = (f.plan.0.map(f64::from), f.plan.1.map(f64::from));
    let ball = [
        lo[0] + 0.62 * (hi[0] - lo[0]),
        lo[1] + 0.28 * (hi[1] - lo[1]),
        0.0135,
    ];
    let mut paths = Vec::new();
    let mut r = renderer(ctx, &v, (W, H));
    let mut room_r = renderer(ctx, &room_only(&v), (W, H));
    let presets: Vec<CameraPreset> = CameraPreset::DESKTOP
        .iter()
        .copied()
        .chain([CameraPreset::Custom, CameraPreset::Cabinet])
        .collect();
    for (i, p) in presets.iter().enumerate() {
        // Backbox Showcase keeps only the top third: the ball goes there.
        // Full Machine (excluded from the lockdown-bar rule of #114 fix 1)
        // looks over the bar from low down, so its ball goes there too.
        let ball = if matches!(
            *p,
            CameraPreset::BackboxShowcase | CameraPreset::FullMachine
        ) {
            [ball[0], lo[1] + 0.85 * (hi[1] - lo[1]), ball[2]]
        } else {
            ball
        };
        let mut rig = CameraRig::new(f, *p, W as f32 / H as f32);
        let b = [BallState {
            position_m: ball.map(|x| x as f32),
            ..BallState::default()
        }];
        for t in 0..=120u64 {
            rig.update(t * 16, &b);
        }
        let name = format!(
            "greybox_{:02}_{}",
            i + 1,
            p.name().to_lowercase().replace([' ', '-'], "_")
        );
        paths.push(check_view(
            ctx,
            &mut r,
            &mut room_r,
            &f,
            &snap,
            rig.camera(),
            *p,
            ball,
            &name,
        ));
    }
    // Cabinet on a portrait-mounted monitor: a 9:16 framebuffer with the
    // picture upright (Deg0), and a landscape 16:9 framebuffer on a
    // physically portrait monitor with the picture turned 90° (Deg90).
    for (size, rot, name) in [
        ((H, W), ScreenRotation::Deg0, "greybox_15_cabinet_9x16_deg0"),
        (
            (W, H),
            ScreenRotation::Deg90,
            "greybox_16_cabinet_16x9_deg90",
        ),
    ] {
        let mut r = renderer(ctx, &v, size);
        let mut room_r = renderer(ctx, &room_only(&v), size);
        let mut rig = CameraRig::new(f, CameraPreset::Cabinet, size.0 as f32 / size.1 as f32);
        rig.set_cabinet(CabinetCameraParams {
            rotation: rot,
            ..CabinetCameraParams::default()
        });
        paths.push(check_view(
            ctx,
            &mut r,
            &mut room_r,
            &f,
            &snap,
            rig.camera(),
            CameraPreset::Cabinet,
            ball,
            name,
        ));
    }
    for p in paths {
        println!("CAMERA_IMAGE {}", p.display());
    }
}

/// R12 / REQ-CAM-001 #8 / REQ-CAM-005 (#100 fix 1): Follow Close on the
/// grey box at 16:9 and 9:16 with the ball settled near the flippers and
/// near the top of the table. Analytic checks first (the playfield near
/// the ball and the ball itself are drawn; the ball projects inside the
/// central 50 %; the backbox front-face centre projects outside the image
/// and every backbox corner at most 5 % of the image height below its top
/// edge), then the PNGs for the verifier.
#[test]
fn req_cam_001_follow_close_renders_top_and_flippers() {
    let ctx = gpu();
    let (v, snap) = load(support::greybox_bundle());
    let f = frame_of(&v);
    let (lo, hi) = (f.plan.0.map(f64::from), f.plan.1.map(f64::from));
    let mut paths = Vec::new();
    for (size, an) in [((W, H), "16x9"), ((H, W), "9x16")] {
        let mut r = renderer(ctx, &v, size);
        let mut room_r = renderer(ctx, &room_only(&v), size);
        // The GLB bounds include the apron down to -41 mm. At 10% of that span
        // y is 70.1 mm, under the 75 mm trough cover. Use physical floor coordinates
        // (514 × 1070 mm) for both sides of the gap between the resting tips.
        // Keep the original top probe relative to the full model bounds.
        let top = [
            lo[0] + 0.45 * (hi[0] - lo[0]),
            lo[1] + 0.95 * (hi[1] - lo[1]),
            0.0135,
        ];
        for (ball, at) in [
            ([0.24672, 0.107, 0.0135], "flippers"),
            ([0.26728, 0.107, 0.0135], "flippers_right"),
            (top, "top"),
        ] {
            let mut rig =
                CameraRig::new(f, CameraPreset::FollowClose, size.0 as f32 / size.1 as f32);
            let b = [BallState {
                position_m: ball.map(|x| x as f32),
                ..BallState::default()
            }];
            for t in 0..=3000u64 {
                rig.update(t, &b);
            }
            let cam = rig.camera();
            let name = format!("greybox_follow_close_{an}_{at}");
            follow_framing(&f, &cam, size, ball, &name);
            paths.push(check_view(
                ctx,
                &mut r,
                &mut room_r,
                &f,
                &snap,
                cam,
                CameraPreset::FollowClose,
                ball,
                &name,
            ));
        }
    }
    for p in paths {
        println!("CAMERA_IMAGE {}", p.display());
    }
}

/// R12 / REQ-VIEW-004 / REQ-CAM-007: the default preset (Standard) on each
/// of the four shipped tables.
#[test]
fn req_cam_007_standard_renders_on_every_table() {
    let ctx = gpu();
    let tables: [(&str, PathBuf); 4] = [
        ("greybox", support::greybox_bundle().to_path_buf()),
        (
            "apex_circuit",
            profiler_support::Table::Apex.bundle().to_path_buf(),
        ),
        (
            "sky_deck",
            profiler_support::Table::SkyDeck.bundle().to_path_buf(),
        ),
        (
            "feature_lab",
            profiler_support::Table::FeatureLab.bundle().to_path_buf(),
        ),
    ];
    for (name, dir) in tables {
        let (v, snap) = load(&dir);
        let f = frame_of(&v);
        let (lo, hi) = (f.plan.0.map(f64::from), f.plan.1.map(f64::from));
        let ball = [
            lo[0] + 0.62 * (hi[0] - lo[0]),
            lo[1] + 0.28 * (hi[1] - lo[1]),
            0.0135,
        ];
        let mut r = renderer(ctx, &v, (W, H));
        let mut room_r = renderer(ctx, &room_only(&v), (W, H));
        let cam = CameraRig::static_camera(&f, CameraPreset::Standard, W as f32 / H as f32);
        let p = check_view(
            ctx,
            &mut r,
            &mut room_r,
            &f,
            &snap,
            cam,
            CameraPreset::Standard,
            ball,
            &format!("{name}_standard"),
        );
        println!("CAMERA_IMAGE {}", p.display());
    }
}

fn follow_framing(f: &MachineFrame, cam: &PbrCamera, size: (u32, u32), ball: [f64; 3], name: &str) {
    let (w, h) = (f64::from(size.0), f64::from(size.1));
    let bp = pixel(cam, room(f, ball), size.0, size.1).expect("ball in front");
    assert!(
        (bp[0] - 0.5 * w).abs() <= 0.25 * w && (bp[1] - 0.5 * h).abs() <= 0.25 * h,
        "{name}: ball at pixel {bp:?}, outside the central 50 %"
    );
    let (bl, bh) = (f.backbox_box.0, f.backbox_box.1);
    let centre = [
        0.5 * f64::from(bl[0] + bh[0]),
        f64::from(bl[1]),
        0.5 * f64::from(bl[2] + bh[2]),
    ];
    let c = pixel(cam, centre, size.0, size.1);
    assert!(
        c.is_none_or(|q| q[0] < 0.0 || q[0] >= w || q[1] < 0.0 || q[1] >= h),
        "{name}: backbox front-face centre at pixel {c:?}"
    );
    for i in 0..8 {
        let q = [
            f64::from(if i & 1 == 0 { bl[0] } else { bh[0] }),
            f64::from(if i & 2 == 0 { bl[1] } else { bh[1] }),
            f64::from(if i & 4 == 0 { bl[2] } else { bh[2] }),
        ];
        if let Some(px) = pixel(cam, q, size.0, size.1) {
            assert!(
                px[1] <= 0.05 * h + 1e-6,
                "{name}: backbox corner at pixel {px:?}"
            );
        }
    }
}

/// Run the 319 ms button sequence after 3.5 s of attract, as in the Sky
/// Deck video. Only physical start, launch and flipper/action inputs.
fn live_view(table: profiler_support::Table) -> (TableVisuals, FrameStateSnapshot) {
    use pin_core::{CabinetInput as Key, InputEvent, SimStep, TICK_NS};
    support::on_big_stack(move || {
        let checked = validate_table(table.bundle()).unwrap();
        let mut sim = load_checked(&checked, SimConfig::default()).unwrap();
        let visuals = TableVisuals::of(&checked);
        let mut snap = *sim.snapshot();
        let mut edges = Vec::new();
        for tick in 1..=18_306u64 {
            edges.clear();
            if tick > 3500 {
                let t = tick - 3500;
                let mut edge =
                    |button, down| edges.push(InputEvent::button(tick * TICK_NS, button, down));
                if matches!(t, 10 | 40) {
                    edge(Key::Start, t == 10);
                }
                if matches!(t % 2500, 1600 | 1630) {
                    edge(Key::Launch, t % 2500 == 1600);
                }
                for (i, k) in [
                    Key::LeftFlipper,
                    Key::RightFlipper,
                    Key::LeftUpper,
                    Key::RightUpper,
                    Key::Action,
                ]
                .into_iter()
                .enumerate()
                {
                    let on = (i as u64 + 1) * (319 / 8);
                    if t % 319 == on || t % 319 == on + 38 {
                        edge(k, t % 319 == on);
                    }
                }
            }
            sim.step_1ms(tick, &edges, &mut snap);
            let [b] = visuals.parts.camera_feed.live(&snap) else {
                continue;
            };
            let [x, y, z] = b.position_m;
            let reached = match table {
                // On the actual raised acrylic at 65 mm, not on the ramp.
                profiler_support::Table::SkyDeck => {
                    tick == 18_132
                        && b.layer == 1
                        && (0.265..0.45).contains(&x)
                        && (0.785..0.905).contains(&y)
                        && (z - 0.0785).abs() < 0.0001
                }
                _ => {
                    b.layer == 0
                        && (0.15..0.36).contains(&x)
                        && (0.25..0.54).contains(&y)
                        && (z - 0.0135).abs() < 0.0001
                }
            };
            if reached {
                println!("{} t={tick} ball={:?}", table.name(), b.position_m);
                return (visuals, snap);
            }
        }
        panic!("{} never reached the physical follow probe", table.name())
    })
}

#[test]
fn req_cam_005_follow_close_live_balls_on_populated_tables() {
    let ctx = gpu();
    for table in profiler_support::Table::ALL {
        let (v, snap) = live_view(table);
        let f = frame_of(&v);
        let live = v.parts.camera_feed.live(&snap);
        let ball = live[0].position_m.map(f64::from);
        for (size, an) in [((W, H), "16x9"), ((H, W), "9x16")] {
            let mut r = renderer(ctx, &v, size);
            let mut room_r = renderer(ctx, &room_only(&v), size);
            let mut rig =
                CameraRig::new(f, CameraPreset::FollowClose, size.0 as f32 / size.1 as f32);
            // The framing limits apply after settling, as on the grey box.
            for t in 0..=3000 {
                rig.update(t, live);
            }
            let cam = rig.camera();
            let name = format!("{}_follow_close_{an}_live", table.name());
            follow_framing(&f, &cam, size, ball, &name);
            let p = check_view(
                ctx,
                &mut r,
                &mut room_r,
                &f,
                &snap,
                cam,
                CameraPreset::FollowClose,
                ball,
                &name,
            );
            println!("CAMERA_IMAGE {}", p.display());
        }
    }
}
