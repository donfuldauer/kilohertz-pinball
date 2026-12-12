//! #114 KP-033 Implementer GPU tests: the app draws the whole machine
//! (SPEC §7.1 REQ-VIEW-001, REQ-VIEW-004, REQ-VIEW-005; §7.3 REQ-CAB-001,
//! REQ-CAB-002; §7.4 REQ-VIS-003; R12 / D30).
//!
//! D30 order: every test asserts analytic pixel properties first (region
//! means against the measured clear colour, luma margins, region
//! differences, texel albedo ratios); only then are the images written as
//! PNGs under `<target dir>/images/kp033/` (never committed) for the
//! visual checklist.
//!
//! Metric (REQ-VIEW-001 regions): a region is the set of pixels onto which
//! the centroids of a node's camera-facing triangles project (room frame,
//! through the camera's `view_proj`). "Not the clear colour" means the
//! largest per-channel distance between the region's mean RGB and the
//! clear colour as the target stores it (measured from a frame that shows
//! nothing but the background) is at least 8 (of 255), and the region is
//! not uniform (its luma spread is at least 2).
//!
//! A required GPU target: without an adapter every test FAILS (never
//! skips); `PIN_REQUIRE_GPU=1` makes `context_for_tests` itself fail.
#![cfg(feature = "gpu-tests")]

mod support;

use pin_app::orchestrator::{
    CameraPreset, CameraRig, MachineFrame, TableRenderOptions, TableRenderer, TableVisuals,
    VisualMesh, load_checked, validate_table,
};
use pin_assets::ImageData;
use pin_core::FlipperId;
use pin_core::input::CabinetInput;
use pin_core::snapshot::FrameStateSnapshot;
use pin_render::displays::RgbaImage;
use pin_render::gpu::{GpuContext, context_for_tests, wgpu};
use pin_render::pbr::MaterialParams;
use pin_render::pbr::math::{IDENTITY, PbrCamera, mul, transform_point};
use pin_sim::SimConfig;
use std::path::PathBuf;
use std::sync::OnceLock;

type Mat4 = [[f32; 4]; 4];

const W: u32 = 480;
const H: u32 = 270;

fn gpu() -> &'static GpuContext {
    static GPU: OnceLock<Option<GpuContext>> = OnceLock::new();
    GPU.get_or_init(|| context_for_tests("kp033_whole_machine_gpu"))
        .as_ref()
        .expect(
            "kp033_whole_machine_gpu needs a GPU adapter (PIN_REQUIRE_GPU=1 and a working \
             Vulkan/Metal/DX12 adapter, e.g. lavapipe); it never skips",
        )
}

/// The grey box's visuals and its load-time snapshot without balls.
fn greybox() -> &'static (TableVisuals, FrameStateSnapshot) {
    static V: OnceLock<(TableVisuals, FrameStateSnapshot)> = OnceLock::new();
    V.get_or_init(|| {
        let dir = support::greybox_bundle().to_path_buf();
        support::on_big_stack(move || {
            let checked = validate_table(&dir).unwrap_or_else(|e| panic!("validate_table: {e}"));
            let sim = load_checked(&checked, SimConfig::default())
                .unwrap_or_else(|e| panic!("load_checked: {e}"));
            let mut snap = *sim.snapshot();
            snap.ball_count = 0;
            (TableVisuals::of(&checked), snap)
        })
    })
}

fn renderer(v: &TableVisuals, size: (u32, u32)) -> TableRenderer {
    TableRenderer::new(
        gpu(),
        wgpu::TextureFormat::Rgba8Unorm,
        size,
        v,
        TableRenderOptions::default(),
    )
    .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"))
}

fn render(r: &mut TableRenderer, s: &FrameStateSnapshot) -> RgbaImage {
    r.render_to_image(gpu(), &[], s).expect("render")
}

fn frame_of(v: &TableVisuals) -> MachineFrame {
    MachineFrame::from_table(
        v.plan_bounds(),
        v.pitch_deg,
        v.cabinet_geometry.as_ref().expect("cabinet geometry"),
    )
}

fn out_dir() -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .parent()
        .expect("target dir")
        .join("images/kp033");
    std::fs::create_dir_all(&d).expect("image dir");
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
    .unwrap_or_else(|e| panic!("save {}: {e}", p.display()));
}

/// Pixel (x right, y down) of room point `p`, or `None` behind the eye.
fn project(cam: &PbrCamera, p: [f32; 3], w: u32, h: u32) -> Option<(f32, f32)> {
    let m = cam.view_proj();
    let c: [f32; 4] =
        core::array::from_fn(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r]);
    (c[3] > 1e-6).then(|| {
        (
            (c[0] / c[3] * 0.5 + 0.5) * w as f32,
            (0.5 - c[1] / c[3] * 0.5) * h as f32,
        )
    })
}

fn node<'a>(v: &'a TableVisuals, name: &str) -> &'a VisualMesh {
    v.cabinet_meshes
        .iter()
        .find(|m| m.name == name)
        .unwrap_or_else(|| panic!("no cabinet node {name}"))
}

/// The pixels of the camera-facing triangle centroids of `m` (placed by
/// `model`), inside the image, deduplicated.
fn facing_pixels(m: &VisualMesh, model: &Mat4, cam: &PbrCamera, w: u32, h: u32) -> Vec<(u32, u32)> {
    let mut out = Vec::new();
    for t in m.indices.chunks_exact(3) {
        let [a, b, c] = [t[0], t[1], t[2]].map(|i| transform_point(model, m.positions[i as usize]));
        let n = cross(sub(b, a), sub(c, a));
        let centre = [
            (a[0] + b[0] + c[0]) / 3.0,
            (a[1] + b[1] + c[1]) / 3.0,
            (a[2] + b[2] + c[2]) / 3.0,
        ];
        if dot(n, sub(cam.eye, centre)) <= 0.0 {
            continue;
        }
        if let Some((x, y)) = project(cam, centre, w, h)
            && x >= 0.0
            && y >= 0.0
            && (x as u32) < w
            && (y as u32) < h
        {
            let p = (x as u32, y as u32);
            if !out.contains(&p) {
                out.push(p);
            }
        }
    }
    out
}

/// The pixel bounding box `(x0, y0, x1, y1)` (inclusive, clamped) of the
/// projected vertices of `m` placed by each of `models`.
fn pixel_box(
    m: &VisualMesh,
    models: &[Mat4],
    cam: &PbrCamera,
    w: u32,
    h: u32,
) -> (u32, u32, u32, u32) {
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for model in models {
        for &p in &m.positions {
            if let Some((x, y)) = project(cam, transform_point(model, p), w, h) {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
            }
        }
    }
    let c = |v: f32, hi: u32| (v.max(0.0) as u32).min(hi - 1);
    (c(x0, w), c(y0, h), c(x1, w), c(y1, h))
}

fn sub(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
fn cross(a: [f32; 3], b: [f32; 3]) -> [f32; 3] {
    [
        a[1] * b[2] - a[2] * b[1],
        a[2] * b[0] - a[0] * b[2],
        a[0] * b[1] - a[1] * b[0],
    ]
}

fn luma(p: [u8; 4]) -> f64 {
    0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2])
}

fn mean_rgb(img: &RgbaImage, px: &[(u32, u32)]) -> [f64; 3] {
    let mut s = [0.0; 3];
    for &(x, y) in px {
        let p = img.pixel(x, y);
        for k in 0..3 {
            s[k] += f64::from(p[k]);
        }
    }
    s.map(|v| v / px.len().max(1) as f64)
}

fn luma_spread(img: &RgbaImage, px: &[(u32, u32)]) -> f64 {
    let l: Vec<f64> = px.iter().map(|&(x, y)| luma(img.pixel(x, y))).collect();
    l.iter().cloned().fold(f64::MIN, f64::max) - l.iter().cloned().fold(f64::MAX, f64::min)
}

/// The clear colour as the target stores it: a frame looking straight up
/// from below the top of the back wall (nothing but the background).
fn clear_rgb(v: &TableVisuals) -> [f64; 3] {
    let mut r = renderer(v, (64, 36));
    r.set_camera(PbrCamera::look_at(
        [0.0, -3.0, 3.0],
        [0.0, -3.0, 50.0],
        [0.0, 1.0, 0.0],
        20f32.to_radians(),
        64.0 / 36.0,
        0.05,
        30.0,
    ));
    let img = render(&mut r, &greybox().1);
    let all: Vec<(u32, u32)> = (0..36).flat_map(|y| (0..64).map(move |x| (x, y))).collect();
    assert!(
        luma_spread(&img, &all) <= 1.0,
        "the background frame is uniform"
    );
    mean_rgb(&img, &all)
}

fn not_clear(img: &RgbaImage, px: &[(u32, u32)], clear: [f64; 3], what: &str) {
    assert!(px.len() >= 4, "{what}: region of {} pixels", px.len());
    let m = mean_rgb(img, px);
    let d = (0..3).map(|k| (m[k] - clear[k]).abs()).fold(0.0, f64::max);
    assert!(
        d >= 8.0,
        "{what}: region mean {m:?} is the clear colour {clear:?} (distance {d})"
    );
    let s = luma_spread(img, px);
    assert!(s >= 2.0, "{what}: region is uniform (luma spread {s})");
}

/// REQ-VIEW-001, REQ-CAB-001: in the Standard (player's) view the lockdown
/// bar's rows and both side rails' columns are drawn: their regions are
/// not the clear colour and not uniform.
#[test]
fn req_view_001_req_cab_001_standard_view_shows_bar_and_rails() {
    let (v, snap) = greybox();
    let m = v.room_from_cabinet().expect("cabinet");
    let cam = CameraRig::static_camera(&frame_of(v), CameraPreset::Standard, W as f32 / H as f32);
    let mut r = renderer(v, (W, H));
    assert!(
        r.cabinet_node_count() >= 36,
        "{} nodes",
        r.cabinet_node_count()
    );
    r.set_camera(cam);
    let img = render(&mut r, snap);
    let clear = clear_rgb(v);
    for name in [
        "cabinet.lockdown_bar",
        "cabinet.rail.left",
        "cabinet.rail.right",
    ] {
        let n = node(v, name);
        let px = facing_pixels(n, &mul(&m, &n.model), &cam, W, H);
        not_clear(&img, &px, clear, name);
    }
    save(&img, "standard_bar_and_rails");
}

/// REQ-VIEW-001, REQ-VIEW-004: in Full Machine the four legs are lit: each
/// leg region's mean luma is above the clear colour's and above the
/// adjacent floor's (the floor just outside the leg, at the same image
/// row).
///
/// Margin: under a cabinet the floor is a matte albedo of 0.10, lit by the
/// upper ambient hemisphere (radiance ≈ 0.10 × 0.51 ≈ 0.05) and the key
/// lights; a chrome leg (`#d8d8d8`, F0 ≈ 0.69 linear) mirrors the ambient
/// below the horizon (0.15) and the bright horizon band (0.9): at least
/// 0.69 × 0.15 ≈ 0.10, twice the floor's ambient radiance. After the tone
/// map the leg's mean luma must exceed the floor's by at least 4 (of 255)
/// and the clear colour's by at least 8.
#[test]
fn req_view_004_full_machine_legs_are_lit() {
    let (v, snap) = greybox();
    let m = v.room_from_cabinet().expect("cabinet");
    let cam =
        CameraRig::static_camera(&frame_of(v), CameraPreset::FullMachine, W as f32 / H as f32);
    let mut r = renderer(v, (W, H));
    r.set_camera(cam);
    let img = render(&mut r, snap);
    save(&img, "full_machine_legs");
    let clear = clear_rgb(v);
    let clear_luma = 0.2126 * clear[0] + 0.7152 * clear[1] + 0.0722 * clear[2];
    let mut report = Vec::new();
    for leg in ["front_left", "front_right", "rear_left", "rear_right"] {
        let n = node(v, &format!("cabinet.leg.{leg}"));
        let model = mul(&m, &n.model);
        let px = facing_pixels(n, &model, &cam, W, H);
        assert!(px.len() >= 3, "{leg}: {} pixels", px.len());
        let leg_luma =
            px.iter().map(|&(x, y)| luma(img.pixel(x, y))).sum::<f64>() / px.len() as f64;
        // The floor beside the leg's foot, 18 to 26 cm outward across (clear
        // of the front legs in this frontal view).
        let foot = transform_point(&model, n.positions[0]);
        let side = if foot[0] < 0.0 { -0.18 } else { 0.18 };
        let mut floor = Vec::new();
        for dy in [-0.04f32, 0.0, 0.04] {
            for dx in [0.0f32, 0.04, 0.08] {
                if let Some((x, y)) = project(
                    &cam,
                    [foot[0] + side + dx.copysign(side), foot[1] + dy, 0.0],
                    W,
                    H,
                ) && x >= 0.0
                    && y >= 0.0
                    && (x as u32) < W
                    && (y as u32) < H
                {
                    floor.push((x as u32, y as u32));
                }
            }
        }
        assert!(!floor.is_empty(), "{leg}: floor off screen");
        let floor_luma = floor
            .iter()
            .map(|&(x, y)| luma(img.pixel(x, y)))
            .sum::<f64>()
            / floor.len() as f64;
        report.push(format!(
            "{leg}: leg {leg_luma:.1} floor {floor_luma:.1} clear {clear_luma:.1}"
        ));
        assert!(leg_luma >= clear_luma + 8.0, "{report:?}");
        assert!(leg_luma >= floor_luma + 4.0, "{report:?}");
    }
    eprintln!("{report:?}");
}

/// A camera from the player's left framing the left flipper button and the
/// left bat.
fn button_camera(v: &TableVisuals) -> PbrCamera {
    let m = v.room_from_cabinet().expect("cabinet");
    let b = node(v, "cabinet.button.left_flipper");
    let button = transform_point(&mul(&m, &b.model), [0.0; 3]);
    let t = v.flippers[0].base_m;
    let bat = transform_point(&frame_of(v).room_from_table, t);
    let target = [
        0.5 * (button[0] + bat[0]),
        0.5 * (button[1] + bat[1]),
        0.5 * (button[2] + bat[2]),
    ];
    PbrCamera::look_at(
        [target[0] - 0.6, target[1] - 0.35, target[2] + 0.85],
        target,
        [0.0, 0.0, 1.0],
        45f32.to_radians(),
        W as f32 / H as f32,
        0.05,
        20.0,
    )
}

fn region_differs(a: &RgbaImage, b: &RgbaImage, r: (u32, u32, u32, u32)) -> u32 {
    let mut n = 0;
    for y in r.1..=r.3 {
        for x in r.0..=r.2 {
            if a.pixel(x, y) != b.pixel(x, y) {
                n += 1;
            }
        }
    }
    n
}

/// REQ-VIEW-005 (acceptance "a flipper press moves its button node in the
/// same frame the bat moves"): one `render_to_image` of a snapshot whose
/// left flipper is energised with its bat moved differs from the rest
/// frame in both the left bat's and the left button's pixel regions; the
/// right bat and right button regions are unchanged; the drawn button node
/// moved 4 mm along +x.
#[test]
fn req_view_005_left_button_and_bat_move_in_the_same_frame() {
    let (v, snap) = greybox();
    assert_eq!(
        v.flipper_buttons.first(),
        Some(&Some(CabinetInput::LeftFlipper))
    );
    let left = (0..v.flippers.len())
        .find(|&i| v.flipper_buttons[i] == Some(CabinetInput::LeftFlipper))
        .unwrap();
    let right = (0..v.flippers.len())
        .find(|&i| v.flipper_buttons[i] == Some(CabinetInput::RightFlipper))
        .unwrap();
    let cam = button_camera(v);
    let mut pressed = *snap;
    let st = pressed
        .flippers
        .iter_mut()
        .take(usize::from(pressed.flipper_count))
        .find(|f| f.id == FlipperId(left as u16))
        .expect("left flipper state");
    st.coil_energised = true;
    st.angle_rad = 0.9;
    let mut r = renderer(v, (W, H));
    r.set_camera(cam);
    let rest_img = render(&mut r, snap);
    save(&rest_img, "buttons_rest");
    let rest_button = r.cabinet_node_model("cabinet.button.left_flipper").unwrap();
    let rest_right = r
        .cabinet_node_model("cabinet.button.right_flipper")
        .unwrap();
    let rest_draws = r.frame_draws().to_vec();
    let img = render(&mut r, &pressed);
    save(&img, "buttons_left_pressed");
    let button = r.cabinet_node_model("cabinet.button.left_flipper").unwrap();
    assert!(
        (button[3][0] - rest_button[3][0] - 0.004).abs() < 1e-6,
        "{button:?}"
    );
    assert_eq!(&button[..3], &rest_button[..3]);
    assert_eq!(
        r.cabinet_node_model("cabinet.button.right_flipper")
            .unwrap(),
        rest_right
    );
    // The bats: the last draws, one per flipper; only the left one moved.
    let n = r.frame_draws().len();
    let k = v.flippers.len();
    let bats = &r.frame_draws()[n - k..];
    let rest_bats = &rest_draws[rest_draws.len() - k..];
    assert_ne!(bats[left].model, rest_bats[left].model);
    assert_eq!(bats[right].model, rest_bats[right].model);
    // Pixels.
    let m = v.room_from_cabinet().unwrap();
    let b = node(v, "cabinet.button.left_flipper");
    let rb = pixel_box(b, &[mul(&m, &b.model), button], &cam, W, H);
    assert!(
        region_differs(&rest_img, &img, rb) > 0,
        "left button region unchanged {rb:?}"
    );
    let ft = &v.flippers[left];
    let rt = frame_of(v).room_from_table;
    let tip = |a: f32| {
        let a = ft.rest_rad + a;
        transform_point(
            &rt,
            [
                ft.base_m[0] + ft.length_m * a.cos(),
                ft.base_m[1] + ft.length_m * a.sin(),
                ft.base_m[2],
            ],
        )
    };
    let mut bat_px = Vec::new();
    for p in [tip(0.0), tip(0.9), transform_point(&rt, ft.base_m)] {
        if let Some(q) = project(&cam, p, W, H) {
            bat_px.push(q);
        }
    }
    let bb = (
        bat_px.iter().map(|p| p.0).fold(f32::MAX, f32::min).max(0.0) as u32,
        bat_px.iter().map(|p| p.1).fold(f32::MAX, f32::min).max(0.0) as u32,
        (bat_px.iter().map(|p| p.0).fold(f32::MIN, f32::max) as u32).min(W - 1),
        (bat_px.iter().map(|p| p.1).fold(f32::MIN, f32::max) as u32).min(H - 1),
    );
    assert!(
        region_differs(&rest_img, &img, bb) > 0,
        "left bat region unchanged {bb:?}"
    );
    let rbn = node(v, "cabinet.button.right_flipper");
    if let Some((x, y)) = project(&cam, transform_point(&rest_right, [0.0; 3]), W, H)
        && x >= 0.0
        && y >= 0.0
        && (x as u32) < W
        && (y as u32) < H
    {
        let rr = pixel_box(rbn, &[rest_right], &cam, W, H);
        assert_eq!(
            region_differs(&rest_img, &img, rr),
            0,
            "right button region changed"
        );
    }
}

/// REQ-VIEW-005: the plunger rod pulls back with the plunger slot: the
/// drawn rod moved 50 mm along cabinet −y and its image region changed; the
/// rod's knob moved on screen by the projected displacement (the best
/// match of the rest region in the pulled image lies within 2 px of it).
#[test]
fn req_view_005_plunger_rod_pulls_back() {
    let (v, snap) = greybox();
    let (slot, dir) = v.plunger_slot.expect("grey box plunger");
    let m = v.room_from_cabinet().unwrap();
    let rod = node(v, "cabinet.plunger.rod");
    let rest_model = mul(&m, &rod.model);
    let knob = transform_point(&rest_model, [0.0; 3]);
    let cam = PbrCamera::look_at(
        [knob[0] + 0.35, knob[1] - 0.45, knob[2] + 0.3],
        [knob[0], knob[1] - 0.04, knob[2]],
        [0.0, 0.0, 1.0],
        30f32.to_radians(),
        W as f32 / H as f32,
        0.05,
        20.0,
    );
    let mut pulled = *snap;
    assert!(usize::from(pulled.dynamic_mesh_count) > slot);
    pulled.dynamic_meshes[slot].position_m = [-0.05 * dir[0], -0.05 * dir[1], 0.0];
    let mut r = renderer(v, (W, H));
    r.set_camera(cam);
    let rest_img = render(&mut r, snap);
    let img = render(&mut r, &pulled);
    let moved = r.cabinet_node_model("cabinet.plunger.rod").unwrap();
    assert!(
        (moved[3][1] - rest_model[3][1] + 0.05).abs() < 1e-5,
        "{moved:?}"
    );
    let region = pixel_box(rod, &[rest_model, moved], &cam, W, H);
    assert!(
        region_differs(&rest_img, &img, region) > 20,
        "rod region unchanged {region:?}"
    );
    // Expected screen shift of the rod's front end.
    let front = rod
        .positions
        .iter()
        .copied()
        .fold(
            [0.0f32, f32::MAX, 0.0],
            |a, p| if p[1] < a[1] { p } else { a },
        );
    let p0 = project(&cam, transform_point(&rest_model, front), W, H).unwrap();
    let p1 = project(&cam, transform_point(&moved, front), W, H).unwrap();
    let want = (p1.0 - p0.0, p1.1 - p0.1);
    // Best integer shift of a patch around the rest knob end.
    let (cx, cy) = (p0.0 as i64, p0.1 as i64);
    let ssd = |sx: i64, sy: i64| {
        let mut s = 0.0;
        for y in cy - 4..=cy + 4 {
            for x in cx - 4..=cx + 4 {
                let a = rest_img.pixel(x as u32, y as u32);
                let b = img.pixel((x + sx) as u32, (y + sy) as u32);
                s += (0..3)
                    .map(|k| (f64::from(a[k]) - f64::from(b[k])).powi(2))
                    .sum::<f64>();
            }
        }
        s
    };
    let mut best = (0, 0, f64::MAX);
    let reach = (want.0.abs().max(want.1.abs()) as i64) + 6;
    for sy in -reach..=reach {
        for sx in -reach..=reach {
            let s = ssd(sx, sy);
            if s < best.2 {
                best = (sx, sy, s);
            }
        }
    }
    let err = ((best.0 as f32 - want.0).powi(2) + (best.1 as f32 - want.1).powi(2)).sqrt();
    assert!(
        err <= 2.0,
        "knob moved by {:?}, expected {want:?}",
        (best.0, best.1)
    );
    save(&rest_img, "plunger_rest");
    save(&img, "plunger_pulled");
}

fn srgb_to_linear(c: f64) -> f64 {
    let c = c / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// A 1 m square facing −y at y = 0.3 (room frame; the table frame is the
/// room's for a zero pitch and this plan) with UVs `(0,0)` top-left, a
/// Lambert material of base colour `base`.
fn panel(base: [f32; 3], image: Option<usize>) -> VisualMesh {
    VisualMesh {
        name: "panel".into(),
        positions: vec![
            [-0.5, 0.3, 0.0],
            [0.5, 0.3, 0.0],
            [0.5, 0.3, 1.0],
            [-0.5, 0.3, 1.0],
        ],
        normals: vec![[0.0, -1.0, 0.0]; 4],
        indices: vec![0, 1, 2, 0, 2, 3],
        model: IDENTITY,
        material: MaterialParams::lambert(base),
        transparent: false,
        lamp: None,
        double_sided: false,
        uvs: vec![[0.0, 1.0], [1.0, 1.0], [1.0, 0.0], [0.0, 0.0]],
        base_color_image: image,
        emissive_image: None,
    }
}

fn panel_table(mesh: VisualMesh, images: Vec<ImageData>) -> TableVisuals {
    TableVisuals {
        meshes: vec![mesh],
        flippers: Vec::new(),
        bounds: ([-0.5, 0.0, 0.0], [0.5, 1.0, 0.0]),
        displays: None,
        debug_lines: Vec::new(),
        warnings: Vec::new(),
        pitch_deg: 0.0,
        lamp_sources: Vec::new(),
        cabinet_geometry: None,
        cabinet_meshes: Vec::new(),
        images,
        flipper_buttons: Vec::new(),
        plunger_slot: None,
        parts: Default::default(),
    }
}

/// REQ-VIS-003, REQ-CAB-002: a material that carries a 2×2 sRGB base-colour
/// image is drawn with it: the centre of each quadrant renders like the
/// untextured material whose base colour is that texel's decoded (linear)
/// albedo, within 3 % (linear radiance); the same material without the
/// image renders exactly as a mesh without UVs (the pre-texture path).
#[test]
fn req_vis_003_req_cab_002_material_image_is_drawn() {
    let texels: [[u8; 4]; 4] = [
        [230, 40, 40, 255],
        [40, 200, 60, 255],
        [50, 60, 220, 255],
        [200, 200, 60, 255],
    ];
    let img = ImageData {
        width: 2,
        height: 2,
        rgba8: texels.concat(),
    };
    let cam = PbrCamera::look_at(
        [0.0, -1.2, 0.8 + 0.5],
        [0.0, 0.3, 0.8 + 0.5],
        [0.0, 0.0, 1.0],
        50f32.to_radians(),
        1.0,
        0.05,
        20.0,
    );
    let size = (256, 256);
    let shot = |v: &TableVisuals| {
        let mut r = renderer(v, size);
        r.set_camera(cam);
        let img = render(&mut r, &FrameStateSnapshot::default());
        (img, r.frame_textured_draws())
    };
    let (tex, n) = shot(&panel_table(panel([1.0; 3], Some(0)), vec![img.clone()]));
    assert_eq!(n, 1, "one textured draw");
    // Quadrant centres: uv (0.25|0.75, 0.25|0.75) → room (x, 0.3, z).
    let uv_room = |u: f32, vv: f32| [u - 0.5, 0.3, 0.8 + (1.0 - vv)];
    for (k, (u, vv)) in [(0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)]
        .into_iter()
        .enumerate()
    {
        let albedo = texels[k].map(|c| srgb_to_linear(f64::from(c)) as f32);
        let (reference, _) = shot(&panel_table(
            panel([albedo[0], albedo[1], albedo[2]], None),
            Vec::new(),
        ));
        let (x, y) = project(&cam, uv_room(u, vv), size.0, size.1).unwrap();
        let px: Vec<(u32, u32)> = (-1i32..=1)
            .flat_map(|dy| {
                (-1i32..=1).map(move |dx| ((x as i32 + dx) as u32, (y as i32 + dy) as u32))
            })
            .collect();
        let a = mean_rgb(&tex, &px).map(srgb_to_linear);
        let b = mean_rgb(&reference, &px).map(srgb_to_linear);
        // Within 3 % of the colour: each channel within 3 % of the
        // reference's brightest channel.
        let scale = b.iter().cloned().fold(0.0, f64::max);
        for c in 0..3 {
            assert!(
                (a[c] - b[c]).abs() <= 0.03 * scale,
                "texel {k} channel {c}: {a:?} vs {b:?}"
            );
        }
    }
    // Without the image: identical to a mesh without UVs.
    let (plain_uv, n) = shot(&panel_table(panel([0.7; 3], None), Vec::new()));
    assert_eq!(n, 0);
    let mut no_uv = panel([0.7; 3], None);
    no_uv.uvs.clear();
    let (plain, _) = shot(&panel_table(no_uv, Vec::new()));
    assert!(
        plain_uv.pixels == plain.pixels,
        "an image-less material changed the frame"
    );
    save(&tex, "textured_panel");
}

/// REQ-CAB-002: the grey box's cabinet carries its kit art (the side art
/// surfaces are textured and not flat in Left Three-Quarter).
#[test]
fn req_cab_002_greybox_side_art_is_textured() {
    let (v, snap) = greybox();
    assert!(
        v.warnings.iter().all(|w| !w.contains("cabinet")),
        "{:?}",
        v.warnings
    );
    for name in [
        "cabinet.body.side_left",
        "cabinet.body.side_right",
        "cabinet.body.front",
    ] {
        assert!(node(v, name).is_textured(), "{name}");
    }
    let cam = CameraRig::static_camera(
        &frame_of(v),
        CameraPreset::LeftThreeQuarter,
        W as f32 / H as f32,
    );
    let mut r = renderer(v, (W, H));
    r.set_camera(cam);
    let img = render(&mut r, snap);
    assert!(
        r.frame_textured_draws() >= 7,
        "{}",
        r.frame_textured_draws()
    );
    let n = node(v, "cabinet.body.side_left");
    let px = facing_pixels(
        n,
        &mul(&v.room_from_cabinet().unwrap(), &n.model),
        &cam,
        W,
        H,
    );
    assert!(luma_spread(&img, &px) >= 20.0, "side art is flat");
}

/// The fourteen presets of REQ-CAM-001 on the grey box: every frame is
/// drawn (not one flat colour), and where the backbox's front face centre
/// is in the image its region is not the clear colour. Images:
/// `<target>/images/kp033/<NN>_<preset>.png`.
#[test]
fn req_view_001_every_preset_renders_the_machine() {
    let (v, snap) = greybox();
    let frame = frame_of(v);
    let clear = clear_rgb(v);
    let mut r = renderer(v, (W, H));
    let presets = [
        CameraPreset::Standard,
        CameraPreset::StandardLow,
        CameraPreset::FullMachine,
        CameraPreset::HighOverhead,
        CameraPreset::TopDown,
        CameraPreset::ClosePlayfield,
        CameraPreset::FlipperZone,
        CameraPreset::FollowClose,
        CameraPreset::FollowWide,
        CameraPreset::LeftThreeQuarter,
        CameraPreset::RightThreeQuarter,
        CameraPreset::BackboxShowcase,
        CameraPreset::Custom,
        CameraPreset::Cabinet,
    ];
    let mut seen_backbox = 0;
    for (i, p) in presets.into_iter().enumerate() {
        let cam = CameraRig::static_camera(&frame, p, W as f32 / H as f32);
        assert!(
            cam.view_proj().iter().flatten().all(|c| c.is_finite()),
            "{p:?}"
        );
        r.set_camera(cam);
        let img = render(&mut r, snap);
        let all: Vec<(u32, u32)> = (0..H)
            .step_by(3)
            .flat_map(|y| (0..W).step_by(3).map(move |x| (x, y)))
            .collect();
        assert!(luma_spread(&img, &all) > 10.0, "{p:?}: flat frame");
        let (lo, hi) = frame.backbox_box;
        let centre = [0.5 * (lo[0] + hi[0]), lo[1], 0.5 * (lo[2] + hi[2])];
        let in_frame = project(&cam, centre, W, H)
            .is_some_and(|(x, y)| x > 0.0 && y > 0.0 && x < W as f32 && y < H as f32);
        if in_frame && !matches!(p, CameraPreset::Cabinet | CameraPreset::TopDown) {
            // A 6 × 6 grid on the backbox front face (10 % inset).
            let mut px = Vec::new();
            for i in 0..6 {
                for j in 0..6 {
                    let fx = 0.1 + 0.8 * i as f32 / 5.0;
                    let fz = 0.1 + 0.8 * j as f32 / 5.0;
                    let q = [
                        lo[0] + fx * (hi[0] - lo[0]),
                        lo[1] - 0.002,
                        lo[2] + fz * (hi[2] - lo[2]),
                    ];
                    if let Some((x, y)) = project(&cam, q, W, H)
                        && x >= 0.0
                        && y >= 0.0
                        && (x as u32) < W
                        && (y as u32) < H
                    {
                        px.push((x as u32, y as u32));
                    }
                }
            }
            not_clear(&img, &px, clear, &format!("{p:?} backbox"));
            seen_backbox += 1;
        }
        save(
            &img,
            &format!("{:02}_{}", i + 1, format!("{p:?}").to_lowercase()),
        );
    }
    assert!(
        seen_backbox >= 3,
        "the backbox is in frame in {seen_backbox} presets"
    );
}
