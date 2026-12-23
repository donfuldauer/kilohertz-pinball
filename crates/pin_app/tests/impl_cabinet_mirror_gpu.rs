//! #539 KP-242 Implementer GPU test (`gpu-tests`, lavapipe): the mirrored
//! Cabinet camera on a real adapter, through the PBR renderer and the
//! role-transform blit the app's present path uses.
//!
//! Scene: the playfield plane (lit grey, single-sided, facing the eye) with
//! an off-centre red marker near its left back corner, in the room frame
//! of a machine frame. Analytic assertions:
//!
//! * the app path (render the unmirrored Cabinet camera, then blit with a
//!   horizontal mirror) equals the unmirrored image flipped left-right,
//!   pixel for pixel; the marker lands where the mirrored camera
//!   (`CameraRig::camera` with the mirror on) projects it; the playfield's
//!   lit top surface is visible (not inside-out);
//! * rendering the mirrored projection directly culls the playfield (the
//!   reversed winding): the reason the app flips the finished image
//!   instead.
//!
//! Images go to `$CARGO_TARGET_TMPDIR/kp242_mirror/` for the visual
//! checklist.
#![cfg(feature = "gpu-tests")]

#[cfg(target_os = "linux")]
mod support;

use pin_app::orchestrator::{
    CabinetCameraParams, CameraPreset, CameraRig, MachineFrame, ScreenRotation,
};
use pin_core::schema::cabinet::CabinetGeometry;
use pin_render::displays::{RgbaImage, render_transformed_to_image};
use pin_render::gpu::context_for_tests;
use pin_render::pbr::{
    DrawItem, FrameDesc, MaterialKind, MeshGeometry, PbrCamera, PbrRenderer, PointLight,
};
use pin_render::topology::{RoleTransform, Rotation};

const W: u32 = 180;
const H: u32 = 320;
const CLEAR: [f32; 4] = [0.0, 0.0, 0.3, 1.0];
const PLAN: ([f32; 2], [f32; 2]) = ([0.0, 0.0], [0.52, 1.07]);
/// The marker rectangle (table frame, m): left back corner area.
const MARKER: ([f32; 2], [f32; 2]) = ([0.05, 0.8], [0.17, 0.95]);

fn rect_mesh(lo: [f32; 2], hi: [f32; 2], z: f32) -> MeshGeometry {
    MeshGeometry {
        positions: vec![
            [lo[0], lo[1], z],
            [hi[0], lo[1], z],
            [hi[0], hi[1], z],
            [lo[0], hi[1], z],
        ],
        normals: vec![[0.0, 0.0, 1.0]; 4],
        indices: vec![0, 1, 2, 0, 2, 3],
    }
}

fn srgb(x: f32) -> u8 {
    let x = if x.is_nan() { 0.0 } else { x.clamp(0.0, 1.0) };
    let s = if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

fn render(
    renderer: &mut PbrRenderer,
    ctx: &pin_render::gpu::GpuContext,
    cam: &PbrCamera,
    draws: &[DrawItem],
    light: &[PointLight],
) -> RgbaImage {
    let mut frame = FrameDesc::new(cam, light, draws);
    frame.clear = CLEAR;
    let hdr = renderer.render_to_image(ctx, &frame).expect("render");
    let mut img = RgbaImage::new(hdr.width, hdr.height);
    for (i, p) in hdr.pixels.iter().enumerate() {
        img.pixels[i * 4..i * 4 + 4].copy_from_slice(&[srgb(p[0]), srgb(p[1]), srgb(p[2]), 255]);
    }
    img
}

fn save(name: &str, img: &RgbaImage) {
    let d = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("kp242_mirror");
    std::fs::create_dir_all(&d).unwrap();
    image::save_buffer(
        d.join(format!("{name}.png")),
        &img.pixels,
        img.width,
        img.height,
        image::ColorType::Rgba8,
    )
    .unwrap();
}

/// Centroid (x, y) of the red marker pixels, and their count.
fn red_centroid(img: &RgbaImage) -> (f32, f32, u32) {
    let (mut sx, mut sy, mut n) = (0f32, 0f32, 0u32);
    for y in 0..img.height {
        for x in 0..img.width {
            let p = img.pixel(x, y);
            if p[0] > 150 && p[1] < 80 && p[2] < 80 {
                sx += x as f32;
                sy += y as f32;
                n += 1;
            }
        }
    }
    (sx / n.max(1) as f32, sy / n.max(1) as f32, n)
}

/// Pixel of a room point through `cam`.
fn project(cam: &PbrCamera, p: [f32; 3]) -> (f32, f32) {
    let m = cam.view_proj();
    let c: [f32; 4] =
        core::array::from_fn(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r]);
    (
        (c[0] / c[3] * 0.5 + 0.5) * W as f32,
        (0.5 - c[1] / c[3] * 0.5) * H as f32,
    )
}

fn room(frame: &MachineFrame, p: [f32; 3]) -> [f32; 3] {
    let m = frame.room_from_table;
    core::array::from_fn(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r])
}

/// Requirement 5 (GPU): the mirrored Cabinet view through the app's path
/// flips the picture left-right with the faces still correct.
#[test]
fn impl_cabinet_mirror_keeps_faces_and_flips_the_picture() {
    let Some(ctx) = context_for_tests("impl_cabinet_mirror_gpu") else {
        return;
    };
    let frame = MachineFrame::from_table(PLAN, 6.5, &CabinetGeometry::default_preset().unwrap());
    let mut rig = CameraRig::new(frame, CameraPreset::Cabinet, W as f32 / H as f32);
    rig.set_cabinet(CabinetCameraParams {
        eye_table_m: [0.26, -0.25, 0.65],
        rotation: ScreenRotation::Deg0,
    });
    let mut renderer = PbrRenderer::new(&ctx, W, H).expect("renderer");
    let base = renderer
        .upload_mesh(&rect_mesh(PLAN.0, PLAN.1, 0.0))
        .unwrap();
    let marker = renderer
        .upload_mesh(&rect_mesh(MARKER.0, MARKER.1, 0.002))
        .unwrap();
    let mut grey = DrawItem::new(base, frame.room_from_table, MaterialKind::PaintedWood);
    grey.material.base_color = [0.5, 0.5, 0.5, 1.0];
    let mut red = DrawItem::new(marker, frame.room_from_table, MaterialKind::PaintedWood);
    red.material.base_color = [0.0, 0.0, 0.0, 1.0];
    red.material.emissive = [1.0, 0.02, 0.02];
    let draws = [grey, red];
    let light = [PointLight::new(
        room(&frame, [0.26, 0.5, 0.8]),
        [1.0, 1.0, 1.0],
        6.0,
        5.0,
    )];

    let plain_cam = rig.camera();
    assert!(!CameraRig::camera_is_mirrored(&plain_cam));
    let plain = render(&mut renderer, &ctx, &plain_cam, &draws, &light);
    save("plain", &plain);

    rig.set_cabinet_mirror(true);
    let mirrored_cam = rig.camera();
    assert!(CameraRig::camera_is_mirrored(&mirrored_cam));
    // What the present path renders: the unmirrored camera...
    let mut drawn_cam = mirrored_cam;
    CameraRig::mirror_camera_x(&mut drawn_cam);
    assert_eq!(drawn_cam, plain_cam);
    let drawn = render(&mut renderer, &ctx, &drawn_cam, &draws, &light);
    // ...then the role-transform blit with a horizontal mirror.
    let t = RoleTransform {
        rotation: Rotation::Deg0,
        mirror: true,
    };
    let shown = render_transformed_to_image(&ctx, &drawn, (W, H), t).unwrap();
    save("mirrored_app_path", &shown);

    // (a) Exactly the unmirrored picture flipped left-right.
    for y in 0..H {
        for x in 0..W {
            assert_eq!(shown.pixel(x, y), plain.pixel(W - 1 - x, y), "({x}, {y})");
        }
    }
    // (b) The marker sits where the mirrored camera projects it (right of
    // centre, it was left of centre).
    let (px, py, n) = red_centroid(&plain);
    let (mx, my, m) = red_centroid(&shown);
    assert!(n > 50 && m == n, "marker pixels {n} / {m}");
    let c = [
        0.5 * (MARKER.0[0] + MARKER.1[0]),
        0.5 * (MARKER.0[1] + MARKER.1[1]),
        0.002,
    ];
    let (ex, ey) = project(&mirrored_cam, room(&frame, c));
    let (ux, _) = project(&plain_cam, room(&frame, c));
    assert!(px < W as f32 / 2.0 && mx > W as f32 / 2.0, "{px} -> {mx}");
    assert!(
        (mx - ex).abs() < 2.5 && (my - ey).abs() < 2.5,
        "{mx},{my} vs {ex},{ey}"
    );
    assert!((px - ux).abs() < 2.5 && (py - my).abs() < 0.01);
    // (c) Faces are correct: the lit top surface of the playfield covers
    // the image centre (grey, not the blue background).
    let mid = shown.pixel(W / 2, H / 2);
    assert!(
        mid[0] > 40 && mid[0].abs_diff(mid[2]) < 30,
        "centre {mid:?}"
    );

    // The reason for the image flip: the mirrored projection itself
    // reverses the winding, and the single-sided playfield is culled.
    let direct = render(&mut renderer, &ctx, &mirrored_cam, &draws, &light);
    save("mirrored_projection_culled", &direct);
    let d = direct.pixel(W / 2, H / 2);
    assert!(d[2] > d[0] + 40, "culled: background shows through {d:?}");
    assert_eq!(red_centroid(&direct).2, 0, "the marker is culled too");
}

/// Linux lets the thread initializing SDL video own the windows for the whole test.
#[cfg(target_os = "linux")]
#[test]
fn impl_cabinet_retained_slots_apply_and_reset_by_source_window() {
    use pin_app::orchestrator::{AppSurfaces, TableRenderOptions, TableVisuals, validate_table};
    use pin_app::platform::WindowKeeper;
    use pin_app::ui::config::CabinetConfig;
    use pin_render::gpu::{
        GpuContext, GpuOptions, SurfaceOptions, SurfaceSource, create_instance, create_surface,
    };
    use pin_render::topology::{
        Rect,
        SurfaceRole::{Backglass, Playfield, Score},
    };

    let visuals = support::on_big_stack(|| {
        let table = validate_table(support::greybox_bundle()).expect("validate greybox");
        TableVisuals::of(&table)
    });
    let sdl = sdl3::init().expect("SDL");
    let video = sdl.video().expect("native video");
    let mut keeper = WindowKeeper::new();
    let opts = GpuOptions::from_env();
    let instance = create_instance(opts.backends);
    let guards = [(Backglass, 0), (Score, 200), (Playfield, 400)].map(|(role, x)| {
        let native = video
            .window("Cabinet", W, H)
            .position(x, 0)
            .vulkan()
            .build()
            .expect("native window");
        (role, keeper.adopt(native))
    });
    let mut sources = Vec::new();
    for (window, (native, (role, guard))) in keeper.windows().zip(guards).enumerate() {
        let (w, h) = native.size();
        let pixel_size = native.size_in_pixels();
        // SAFETY: The keeper and SDL video outlive all surfaces on this thread.
        // Each source carries its window guard through any presenter teardown.
        let surface = unsafe { create_surface(&instance, native) }.expect("native surface");
        sources.push(SurfaceSource {
            window,
            viewports: [(role, Rect { x: 0, y: 0, w, h })].into_iter().collect(),
            surface,
            original_plan: None,
            logical_size: (w, h),
            pixel_size,
            keep_alive: Some(guard),
        });
    }
    let ctx = GpuContext::with_instance(instance, &opts, Some(&sources[2].surface))
        .expect("playfield adapter");
    // Retain Score, Playfield, Backglass. No slot ordinal equals its window index.
    sources.rotate_left(1);
    let mut surfaces = AppSurfaces::new(
        &ctx,
        sources,
        SurfaceOptions {
            vrr: false,
            force_presenter_thread: false,
        },
        &visuals,
        TableRenderOptions::default(),
    )
    .expect("retain all three surfaces");
    let neutral = [
        (1, Score, RoleTransform::NONE),
        (2, Playfield, RoleTransform::NONE),
        (0, Backglass, RoleTransform::NONE),
    ];
    assert!(!surfaces.cabinet_applied());
    let fresh = surfaces.slot_transforms();
    assert_eq!(fresh.len(), 3);
    assert_eq!(fresh, neutral);

    let frame = MachineFrame::from_table(PLAN, 6.5, &CabinetGeometry::default_preset().unwrap());
    surfaces.set_camera_rig(CameraRig::new(
        frame,
        CameraPreset::Cabinet,
        W as f32 / H as f32,
    ));
    let config = CabinetConfig {
        playfield_rotation: 90,
        playfield_mirror: true,
        backglass_rotation: 270,
        backglass_mirror: false,
        score_rotation: 180,
        score_mirror: true,
        ..CabinetConfig::default()
    };
    surfaces.set_cabinet(&config, None);
    assert!(surfaces.cabinet_applied());
    // The camera turns table-right downwards. Only the mirror belongs in the blit.
    let camera = surfaces.camera_rig().expect("Cabinet rig").camera();
    assert!(CameraRig::camera_is_mirrored(&camera));
    let left = project(&camera, room(&frame, [0.1, 0.5, 0.0]));
    let right = project(&camera, room(&frame, [0.4, 0.5, 0.0]));
    assert!(
        right.1 - left.1 > (right.0 - left.0).abs(),
        "{left:?} -> {right:?}"
    );
    let transform = |rotation, mirror| RoleTransform { rotation, mirror };
    assert_eq!(
        surfaces.slot_transforms(),
        [
            (1, Score, transform(Rotation::Deg180, true)),
            (2, Playfield, transform(Rotation::Deg0, true)),
            (0, Backglass, transform(Rotation::Deg270, false)),
        ]
    );

    surfaces.set_cabinet(&CabinetConfig::default(), None);
    assert!(surfaces.cabinet_applied());
    assert_eq!(surfaces.slot_transforms(), neutral);
}
