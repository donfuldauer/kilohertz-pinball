//! #115 KP-034 Implementer GPU tests: the backglass and the score display
//! drawn on the 3D backbox (R12).
//!
//! Order: every test asserts analytic pixel properties first (pixels
//! outside a projected quad unchanged within 1/255, region mean radiance
//! ratios against the texture's own ratio, quadrant orderings); only then
//! are the images written as PNGs under `<target dir>/images/kp115/`
//! (never committed) for the visual checklist.
//!
//! Regions: a backbox node's region is the pixel bounding box of its
//! vertices projected through the camera (`TableVisuals::room_from_cabinet`
//! × the node's `model`, then the camera's `view_proj`). The cameras look
//! straight at the backbox front, so a node's front face projects to an
//! axis-aligned rectangle. "Outside" is every pixel more than
//! [`OUTSIDE_MARGIN`] pixels outside that box (filtering and rasterisation
//! touch the edge pixels); "inside" is the box shrunk by
//! [`INSIDE_MARGIN`].
//!
//! The post chain is [`PostConfig::neutral`] (no bloom, no blur, no AA,
//! linear tone map) with exposure 0.5, so the stored bytes are the
//! sRGB-encoded radiance × 0.5 and the brightest backbox texel (1.5 at the
//! emissive scale) stays below the clamp.
//!
//! A required GPU target: without an adapter every test FAILS (never
//! skips); `PIN_REQUIRE_GPU=1` makes `context_for_tests` itself fail.
#![cfg(feature = "gpu-tests")]

mod support;

use pin_app::orchestrator::{
    AppSurfaces, BACKBOX_DISPLAY_EMISSIVE_SCALE, BACKBOX_DISPLAY_NODE, BACKBOX_TEXTURE_LONG_SIDE,
    BACKBOX_TRANSLITE_NODE, CameraPreset, CameraRig, MachineFrame, TableRenderOptions,
    TableRenderer, TableVisuals, VisualMesh, load_checked, validate_table,
};
use pin_app::ui::{AppConfig, MenuState};
use pin_core::LampId;
use pin_core::snapshot::FrameStateSnapshot;
use pin_render::displays::{
    BackglassDesc, BackglassLayer, DisplayContent, DmdFrame, LayerBlend, LayerLamp, RgbaImage,
    ScoreDisplayConfig, render_dmd_to_image,
};
use pin_render::gpu::{GpuContext, SurfaceOptions, context_for_tests, wgpu};
use pin_render::pbr::math::{PbrCamera, mul, transform_point};
use pin_render::post::PostConfig;
use pin_sim::SimConfig;
use std::path::PathBuf;
use std::sync::OnceLock;

type Mat4 = [[f32; 4]; 4];

/// Frame size: the display quad fills about 85 % of its width, so it is
/// drawn at least at its texture's resolution (magnified, mip level 0).
const W: u32 = 1280;
const H: u32 = 720;
const FOV_DEG: f32 = 30.0;
const EXPOSURE: f32 = 0.5;
const OUTSIDE_MARGIN: u32 = 2;
const INSIDE_MARGIN: u32 = 4;
/// A lamp index no grey-box lamp, insert or light uses.
const SPARE_LAMP: usize = 200;

fn gpu() -> &'static GpuContext {
    static GPU: OnceLock<Option<GpuContext>> = OnceLock::new();
    GPU.get_or_init(|| context_for_tests("kp115_impl_backbox_gpu"))
        .as_ref()
        .expect(
            "kp115_impl_backbox_gpu needs a GPU adapter (PIN_REQUIRE_GPU=1 and a working \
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

fn analytic_options() -> TableRenderOptions {
    TableRenderOptions {
        post: PostConfig {
            exposure: EXPOSURE,
            ..PostConfig::neutral()
        },
        ..TableRenderOptions::default()
    }
}

fn renderer(v: &TableVisuals, size: (u32, u32), opts: TableRenderOptions) -> TableRenderer {
    TableRenderer::new(gpu(), wgpu::TextureFormat::Rgba8Unorm, size, v, opts)
        .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"))
}

fn render(r: &mut TableRenderer, s: &FrameStateSnapshot) -> RgbaImage {
    r.render_to_image(gpu(), &[], s).expect("render")
}

/// Failure evidence for image identity: the number of differing pixels and
/// their bounding box (`x0,y0..x1,y1`, inclusive).
fn diff_report(a: &RgbaImage, b: &RgbaImage) -> String {
    if (a.width, a.height) != (b.width, b.height) {
        return format!("size {}x{} vs {}x{}", a.width, a.height, b.width, b.height);
    }
    let (mut n, mut x0, mut y0, mut x1, mut y1) = (0usize, u32::MAX, u32::MAX, 0u32, 0u32);
    for (i, (pa, pb)) in a
        .pixels
        .chunks_exact(4)
        .zip(b.pixels.chunks_exact(4))
        .enumerate()
    {
        if pa != pb {
            let (x, y) = (i as u32 % a.width, i as u32 / a.width);
            n += 1;
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
    }
    if n == 0 {
        "0 differing pixels".to_string()
    } else {
        format!("{n} differing pixels, bounding box {x0},{y0}..{x1},{y1}")
    }
}

fn out_dir() -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .parent()
        .expect("target dir")
        .join("images/kp115");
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

fn node<'a>(v: &'a TableVisuals, name: &str) -> &'a VisualMesh {
    v.cabinet_meshes
        .iter()
        .find(|m| m.name == name)
        .unwrap_or_else(|| panic!("no cabinet node {name}"))
}

fn node_model(v: &TableVisuals, name: &str) -> Mat4 {
    mul(
        &v.room_from_cabinet().expect("cabinet"),
        &node(v, name).model,
    )
}

fn dir(m: &Mat4, d: [f32; 3]) -> [f32; 3] {
    core::array::from_fn(|r| m[0][r] * d[0] + m[1][r] * d[1] + m[2][r] * d[2])
}

fn normalize(v: [f32; 3]) -> [f32; 3] {
    let l = (v[0] * v[0] + v[1] * v[1] + v[2] * v[2]).sqrt();
    v.map(|c| c / l)
}

/// Pixel (x right, y down) of room point `p`, or `None` behind the eye.
fn project(cam: &PbrCamera, p: [f32; 3]) -> Option<(f32, f32)> {
    let m = cam.view_proj();
    let c: [f32; 4] =
        core::array::from_fn(|r| m[0][r] * p[0] + m[1][r] * p[1] + m[2][r] * p[2] + m[3][r]);
    (c[3] > 1e-6).then(|| {
        (
            (c[0] / c[3] * 0.5 + 0.5) * W as f32,
            (0.5 - c[1] / c[3] * 0.5) * H as f32,
        )
    })
}

/// A pixel box `[x0, x1) × [y0, y1)` (f32, unclamped).
#[derive(Copy, Clone, Debug)]
struct PxBox {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
}

impl PxBox {
    fn grow(self, m: f32) -> PxBox {
        PxBox {
            x0: self.x0 - m,
            y0: self.y0 - m,
            x1: self.x1 + m,
            y1: self.y1 + m,
        }
    }

    fn contains(&self, x: u32, y: u32) -> bool {
        let (x, y) = (x as f32 + 0.5, y as f32 + 0.5);
        x >= self.x0 && x < self.x1 && y >= self.y0 && y < self.y1
    }

    /// The sub-box of fractions `(u0, v0)..(u1, v1)` (u right, v down).
    fn part(&self, u0: f32, v0: f32, u1: f32, v1: f32) -> PxBox {
        let (w, h) = (self.x1 - self.x0, self.y1 - self.y0);
        PxBox {
            x0: self.x0 + u0 * w,
            y0: self.y0 + v0 * h,
            x1: self.x0 + u1 * w,
            y1: self.y0 + v1 * h,
        }
    }

    fn pixels(&self) -> Vec<(u32, u32)> {
        let mut out = Vec::new();
        for y in 0..H {
            for x in 0..W {
                if self.contains(x, y) {
                    out.push((x, y));
                }
            }
        }
        out
    }
}

/// The projected pixel box of node `name`'s vertices.
fn node_box(v: &TableVisuals, name: &str, cam: &PbrCamera) -> PxBox {
    let model = node_model(v, name);
    let mut b = PxBox {
        x0: f32::MAX,
        y0: f32::MAX,
        x1: f32::MIN,
        y1: f32::MIN,
    };
    for &p in &node(v, name).positions {
        let (x, y) = project(cam, transform_point(&model, p)).expect("in front of the eye");
        b.x0 = b.x0.min(x);
        b.y0 = b.y0.min(y);
        b.x1 = b.x1.max(x);
        b.y1 = b.y1.max(y);
    }
    b
}

/// The eye and target of a camera straight in front of node `name` (along
/// the backbox front's outward normal, the display quad's), framing it to
/// about 85 % of a `W × H` frame.
fn front_pose(v: &TableVisuals, name: &str) -> ([f32; 3], [f32; 3]) {
    let d = node(v, BACKBOX_DISPLAY_NODE);
    let mut n = normalize(dir(&node_model(v, BACKBOX_DISPLAY_NODE), d.normals[0]));
    if n[1] > 0.0 {
        n = n.map(|c| -c);
    }
    let model = node_model(v, name);
    let pts: Vec<[f32; 3]> = node(v, name)
        .positions
        .iter()
        .map(|&p| transform_point(&model, p))
        .collect();
    let lo: [f32; 3] = core::array::from_fn(|k| pts.iter().map(|p| p[k]).fold(f32::MAX, f32::min));
    let hi: [f32; 3] = core::array::from_fn(|k| pts.iter().map(|p| p[k]).fold(f32::MIN, f32::max));
    let centre: [f32; 3] = core::array::from_fn(|k| 0.5 * (lo[k] + hi[k]));
    let aspect = W as f32 / H as f32;
    let t = (FOV_DEG.to_radians() * 0.5).tan();
    let dist =
        ((hi[0] - lo[0]) * 0.5 / (0.85 * t * aspect)).max((hi[2] - lo[2]) * 0.5 / (0.85 * t));
    (core::array::from_fn(|k| centre[k] + n[k] * dist), centre)
}

/// The camera of [`front_pose`].
fn front_camera(v: &TableVisuals, name: &str) -> PbrCamera {
    let (eye, centre) = front_pose(v, name);
    PbrCamera::look_at(
        eye,
        centre,
        [0.0, 0.0, 1.0],
        FOV_DEG.to_radians(),
        W as f32 / H as f32,
        0.02,
        50.0,
    )
}

fn srgb_to_linear(b: u8) -> f64 {
    let c = f64::from(b) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// Mean linear radiance (R + G + B) over `px`.
fn mean_linear(img: &RgbaImage, px: &[(u32, u32)]) -> f64 {
    let s: f64 = px
        .iter()
        .map(|&(x, y)| {
            let p = img.pixel(x, y);
            (0..3).map(|k| srgb_to_linear(p[k])).sum::<f64>()
        })
        .sum();
    s / px.len().max(1) as f64
}

fn luma(p: [u8; 4]) -> f64 {
    0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2])
}

fn mean_luma(img: &RgbaImage, b: PxBox) -> f64 {
    let px = b.pixels();
    assert!(px.len() >= 16, "region {b:?} has {} pixels", px.len());
    px.iter().map(|&(x, y)| luma(img.pixel(x, y))).sum::<f64>() / px.len() as f64
}

/// Largest per-channel difference over pixels **not** in `keep`, and how
/// many such pixels were compared.
fn max_diff_outside(a: &RgbaImage, b: &RgbaImage, keep: PxBox) -> (u8, usize) {
    let mut worst = 0u8;
    let mut n = 0;
    for y in 0..H {
        for x in 0..W {
            if keep.contains(x, y) {
                continue;
            }
            n += 1;
            let (p, q) = (a.pixel(x, y), b.pixel(x, y));
            for k in 0..4 {
                worst = worst.max(p[k].abs_diff(q[k]));
            }
        }
    }
    (worst, n)
}

fn dmd_spec(v: &TableVisuals) -> pin_render::displays::DmdSpec {
    match v.displays.as_ref().expect("displays").score {
        ScoreDisplayConfig::Dmd(s) => s,
        ScoreDisplayConfig::Lcd(_) => panic!("the grey box has a DMD"),
    }
}

fn dmd_frame(v: &TableVisuals, lit: bool) -> DmdFrame {
    let spec = dmd_spec(v);
    let mut f = DmdFrame::new(spec.width, spec.height);
    if lit {
        for y in 0..spec.height {
            for x in 0..spec.width {
                f.set(x, y, [255; 3]);
            }
        }
    }
    f
}

/// The score texture's size as the renderer makes it (long side
/// `BACKBOX_TEXTURE_LONG_SIDE`, the quad's aspect).
fn score_texture_size(v: &TableVisuals) -> (u32, u32) {
    let sd = &v
        .cabinet_geometry
        .as_ref()
        .expect("geometry")
        .backbox
        .score_display;
    let long = BACKBOX_TEXTURE_LONG_SIDE;
    if sd.width >= sd.height {
        let h = (f64::from(long) * f64::from(sd.height) / f64::from(sd.width)).round() as u32;
        (long, h.max(1))
    } else {
        let w = (f64::from(long) * f64::from(sd.width) / f64::from(sd.height)).round() as u32;
        (w.max(1), long)
    }
}

/// Mean linear radiance (R + G + B) of a whole display image.
fn image_mean_linear(img: &RgbaImage) -> f64 {
    let px: Vec<(u32, u32)> = (0..img.height)
        .flat_map(|y| (0..img.width).map(move |x| (x, y)))
        .collect();
    let s: f64 = px
        .iter()
        .map(|&(x, y)| {
            let p = img.pixel(x, y);
            (0..3).map(|k| srgb_to_linear(p[k])).sum::<f64>()
        })
        .sum();
    s / px.len() as f64
}

/// The grey box shows both displays on its backbox by
/// default; nothing is on the backbox with `backbox_displays = false`, for
/// a table without a cabinet, or with a `cabinet.glb` that lacks the two
/// nodes (those quads then keep their glTF material and the PiPs stay).
#[test]
fn kp115_impl_req_view_002_backbox_shows_displays() {
    let (v, _) = greybox();
    assert!(TableRenderOptions::default().backbox_displays);
    assert_eq!(BACKBOX_TRANSLITE_NODE, "cabinet.backbox.translite");
    assert_eq!(BACKBOX_DISPLAY_NODE, "cabinet.backbox.display");
    let r = renderer(v, (64, 36), TableRenderOptions::default());
    assert_eq!(r.backbox_shows_displays(), (true, true));
    let off = TableRenderOptions {
        backbox_displays: false,
        ..TableRenderOptions::default()
    };
    assert_eq!(
        renderer(v, (64, 36), off).backbox_shows_displays(),
        (false, false)
    );
    let mut no_cabinet = v.clone();
    no_cabinet.cabinet_meshes.clear();
    no_cabinet.cabinet_geometry = None;
    let r = renderer(&no_cabinet, (64, 36), TableRenderOptions::default());
    assert_eq!(r.backbox_shows_displays(), (false, false));
    assert_eq!(r.cabinet_node_count(), 0);
    let mut no_nodes = v.clone();
    no_nodes
        .cabinet_meshes
        .retain(|m| m.name != BACKBOX_TRANSLITE_NODE && m.name != BACKBOX_DISPLAY_NODE);
    assert!(no_nodes.cabinet_meshes.len() + 2 == v.cabinet_meshes.len());
    let r = renderer(&no_nodes, (64, 36), TableRenderOptions::default());
    assert_eq!(r.backbox_shows_displays(), (false, false));
    let mut no_translite = v.clone();
    no_translite.displays.as_mut().expect("displays").backglass = None;
    let r = renderer(&no_translite, (64, 36), TableRenderOptions::default());
    assert_eq!(r.backbox_shows_displays(), (false, true));
    let mut no_displays = v.clone();
    no_displays.displays = None;
    let r = renderer(&no_displays, (64, 36), TableRenderOptions::default());
    assert_eq!(r.backbox_shows_displays(), (false, false));
}

/// The issue's first acceptance criterion: with the DMD
/// all lit versus all off (content override), only pixels inside the
/// projected `cabinet.backbox.display` quad change (outside: every channel
/// within 1/255), and inside the mean linear radiance ratio lit / off
/// matches the ratio of the same two frames rendered by the DMD renderer
/// at the texture's size (`render_dmd_to_image`, decoded sRGB → linear)
/// within 10 %.
#[test]
fn kp115_impl_req_view_002_dmd_lit_vs_off_changes_only_the_display_quad() {
    let (v, snap) = greybox();
    let cam = front_camera(v, BACKBOX_DISPLAY_NODE);
    let mut r = renderer(v, (W, H), analytic_options());
    r.set_camera(cam);
    r.set_display_content_override(Some(DisplayContent::Dmd(dmd_frame(v, true))));
    let lit = render(&mut r, snap);
    r.set_display_content_override(Some(DisplayContent::Dmd(dmd_frame(v, false))));
    let off = render(&mut r, snap);
    let quad = node_box(v, BACKBOX_DISPLAY_NODE, &cam);
    let (worst, n) = max_diff_outside(&lit, &off, quad.grow(OUTSIDE_MARGIN as f32));
    assert!(n > (W * H / 2) as usize, "{n} pixels outside {quad:?}");
    assert!(
        worst <= 1,
        "a pixel outside the display quad {quad:?} changed by {worst}/255"
    );
    let inside = quad.grow(-(INSIDE_MARGIN as f32)).pixels();
    assert!(inside.len() > 10_000, "{} inside pixels", inside.len());
    let (l, o) = (mean_linear(&lit, &inside), mean_linear(&off, &inside));
    assert!(o > 0.0 && l > o, "lit {l} off {o}");
    let (tw, th) = score_texture_size(v);
    let spec = dmd_spec(v);
    let tex_lit = render_dmd_to_image(gpu(), spec, &dmd_frame(v, true), tw, th).unwrap();
    let tex_off = render_dmd_to_image(gpu(), spec, &dmd_frame(v, false), tw, th).unwrap();
    let (tl, to) = (image_mean_linear(&tex_lit), image_mean_linear(&tex_off));
    let (frame_ratio, tex_ratio) = (l / o, tl / to);
    println!(
        "[kp115] display quad {quad:?}: outside max diff {worst}/255 over {n} px; inside mean \
         linear lit {l:.5} off {o:.5} ratio {frame_ratio:.4}; texture {tw}x{th} lit {tl:.5} \
         off {to:.5} ratio {tex_ratio:.4}; lit HDR mean / texture mean {:.4} (expected \
         scale x exposure {})",
        l / EXPOSURE as f64 / tl,
        BACKBOX_DISPLAY_EMISSIVE_SCALE
    );
    assert!(
        (frame_ratio / tex_ratio - 1.0).abs() <= 0.10,
        "frame ratio {frame_ratio} vs texture ratio {tex_ratio}"
    );
    // The radiance itself is the texture's times the emissive scale (the
    // quad is drawn at about its texture's resolution; 15 % for the parts
    // the speaker panel's window frame covers at the inside margin).
    let hdr = l / f64::from(EXPOSURE);
    let want = tl * f64::from(BACKBOX_DISPLAY_EMISSIVE_SCALE);
    assert!(
        (hdr / want - 1.0).abs() <= 0.15,
        "lit HDR mean {hdr} vs texture mean x scale {want}"
    );
    save(&lit, "dmd_all_lit");
    save(&off, "dmd_all_off");
}

/// A translite with one base layer (`base`, 64 × 48) and, when `lamp`, a
/// white layer lit by [`SPARE_LAMP`] through a mask covering the middle
/// half of the sheet (fractions 0.25..0.75 on both axes).
fn translite_desc(base: RgbaImage, lamp: bool) -> BackglassDesc {
    let mut layers = vec![BackglassLayer {
        image: base,
        lamp: None,
    }];
    if lamp {
        let (w, h) = (64u32, 48u32);
        let mut mask = RgbaImage::new(w, h);
        for y in h / 4..3 * h / 4 {
            for x in w / 4..3 * w / 4 {
                let i = ((y * w + x) * 4) as usize;
                mask.pixels[i..i + 4].copy_from_slice(&[255; 4]);
            }
        }
        let mut white = RgbaImage::new(w, h);
        white.pixels.fill(255);
        layers.push(BackglassLayer {
            image: white,
            lamp: Some(LayerLamp {
                lamp: LampId(SPARE_LAMP as u16),
                mask,
                blend: LayerBlend::Over,
            }),
        });
    }
    BackglassDesc { layers }
}

fn solid(w: u32, h: u32, px: [u8; 4]) -> RgbaImage {
    let mut i = RgbaImage::new(w, h);
    for c in i.pixels.chunks_exact_mut(4) {
        c.copy_from_slice(&px);
    }
    i
}

/// A translite lamp toggle changes only pixels inside the
/// projected translite (outside within 1/255), and inside the translite
/// only the projected mask area (fractions 0.25..0.75 of the sheet) and a
/// filter margin around it; the masked area brightens.
#[test]
fn kp115_impl_req_view_002_translite_lamp_changes_only_its_mask() {
    let (v, snap) = greybox();
    let mut v = v.clone();
    v.displays.as_mut().expect("displays").backglass =
        Some(translite_desc(solid(64, 48, [40, 40, 40, 255]), true));
    let cam = front_camera(&v, BACKBOX_TRANSLITE_NODE);
    let mut r = renderer(&v, (W, H), analytic_options());
    r.set_camera(cam);
    let mut on = *snap;
    on.lamps[SPARE_LAMP] = 1.0;
    let mut off = *snap;
    off.lamps[SPARE_LAMP] = 0.0;
    let lit = render(&mut r, &on);
    let dark = render(&mut r, &off);
    let sheet = node_box(&v, BACKBOX_TRANSLITE_NODE, &cam);
    let (worst, n) = max_diff_outside(&lit, &dark, sheet.grow(OUTSIDE_MARGIN as f32));
    assert!(n > (W * H / 4) as usize, "{n} pixels outside {sheet:?}");
    assert!(worst <= 1, "outside the translite {sheet:?}: {worst}/255");
    let mask = sheet.part(0.25, 0.25, 0.75, 0.75);
    // The 64 × 48 mask is stretched bilinearly over the sheet, so its edge
    // ramps over one mask texel; then a filter margin.
    let texel = ((sheet.x1 - sheet.x0) / 64.0).max((sheet.y1 - sheet.y0) / 48.0);
    let (worst_mask, _) = max_diff_outside(&lit, &dark, mask.grow(texel + 3.0));
    assert!(
        worst_mask <= 1,
        "outside the mask {mask:?}: {worst_mask}/255"
    );
    let inner = mask.grow(-(INSIDE_MARGIN as f32));
    let (l, d) = (mean_luma(&lit, inner), mean_luma(&dark, inner));
    println!(
        "[kp115] translite {sheet:?}: outside max diff {worst}/255, outside mask {worst_mask}/255; \
         mask luma lit {l:.1} dark {d:.1}"
    );
    assert!(l >= d + 40.0, "mask area lit {l} vs dark {d}");
    save(&lit, "translite_lamp_on");
    save(&dark, "translite_lamp_off");
}

/// The translite is upright and not mirrored: art bright in
/// its upper-left quadrant appears in the upper-left of the projected
/// translite seen from the front (sample boxes at 35 % / 65 % of the sheet,
/// inside the translite opening).
#[test]
fn kp115_impl_req_view_002_translite_orientation() {
    let (v, snap) = greybox();
    let mut v = v.clone();
    let mut art = solid(64, 48, [20, 20, 20, 255]);
    for y in 0..24 {
        for x in 0..32 {
            let i = ((y * 64 + x) * 4) as usize;
            art.pixels[i..i + 4].copy_from_slice(&[255, 255, 255, 255]);
        }
    }
    v.displays.as_mut().expect("displays").backglass = Some(translite_desc(art, false));
    let cam = front_camera(&v, BACKBOX_TRANSLITE_NODE);
    let mut r = renderer(&v, (W, H), analytic_options());
    r.set_camera(cam);
    let img = render(&mut r, snap);
    let sheet = node_box(&v, BACKBOX_TRANSLITE_NODE, &cam);
    let q = |u: f32, w: f32| mean_luma(&img, sheet.part(u - 0.04, w - 0.04, u + 0.04, w + 0.04));
    let (ul, ur, ll, lr) = (q(0.35, 0.35), q(0.65, 0.35), q(0.35, 0.65), q(0.65, 0.65));
    println!("[kp115] translite quadrants UL {ul:.1} UR {ur:.1} LL {ll:.1} LR {lr:.1}");
    for (what, other) in [("upper right", ur), ("lower left", ll), ("lower right", lr)] {
        assert!(
            ul >= other + 60.0,
            "upper left {ul} vs {what} {other}: mirrored or flipped"
        );
    }
    save(&img, "translite_orientation");
}

/// Probe faces sample the backbox before the main pass.
/// Verify ordering even on GPUs where the ball's small reflection
/// rounds to the same byte with a stale display.
#[test]
fn probes_see_the_current_backbox_before_the_main_pass() {
    let (v, snap) = greybox();
    let mut snap = *snap;
    snap.ball_count = 1;
    snap.balls[0].position_m = [0.25, 0.48, 0.0135];
    let mut r = renderer(v, (96, 54), TableRenderOptions::default());
    assert_eq!(r.reflection_source(), "octahedral-probes");
    for (lit, count) in [(false, 1), (true, 2)] {
        r.set_display_content_override(Some(DisplayContent::Dmd(dmd_frame(v, lit))));
        r.prepare_reflections(gpu(), &snap).unwrap();
        assert_eq!(r.backbox_redraw_counts(), (1, count));
        assert_eq!(r.update_backbox_displays(&snap), (false, false));
    }
}

/// The textures redraw only when their content changes:
/// rendering the same snapshot again redraws neither; a lamp change of the
/// translite's lamp redraws the translite only; a new score content
/// redraws the score display only.
#[test]
fn kp115_impl_req_view_002_textures_redraw_only_on_change() {
    let (v, snap) = greybox();
    let mut v = v.clone();
    v.displays.as_mut().expect("displays").backglass =
        Some(translite_desc(solid(64, 48, [40, 40, 40, 255]), true));
    let mut r = renderer(&v, (96, 54), TableRenderOptions::default());
    assert_eq!(r.backbox_redraw_counts(), (0, 0));
    let _ = render(&mut r, snap);
    assert_eq!(r.backbox_redraw_counts(), (1, 1), "first frame draws both");
    let _ = render(&mut r, snap);
    assert_eq!(
        r.backbox_redraw_counts(),
        (1, 1),
        "same snapshot: no redraw"
    );
    assert_eq!(r.update_backbox_displays(snap), (false, false));
    let mut lamp = *snap;
    lamp.lamps[SPARE_LAMP] = 1.0;
    assert_eq!(r.update_backbox_displays(&lamp), (true, false));
    let _ = render(&mut r, &lamp);
    assert_eq!(r.backbox_redraw_counts(), (2, 1));
    r.set_display_content_override(Some(DisplayContent::Dmd(dmd_frame(&v, true))));
    let _ = render(&mut r, &lamp);
    assert_eq!(r.backbox_redraw_counts(), (2, 2));
    let _ = render(&mut r, &lamp);
    assert_eq!(r.backbox_redraw_counts(), (2, 2));
    r.set_display_content_override(None);
    assert_eq!(
        r.update_backbox_displays(&lamp),
        (false, true),
        "back to composed"
    );
}

fn frame_of(v: &TableVisuals) -> MachineFrame {
    MachineFrame::from_table(
        v.plan_bounds(),
        v.pitch_deg,
        v.cabinet_geometry.as_ref().expect("cabinet geometry"),
    )
}

/// And the byte-identity rule: with `backbox_displays = false`
/// (the app's multi-monitor cabinet mode) the playfield frame is
/// byte-identical to the frame of the same table without any displays
/// (nothing of the displays reaches the 3D scene); a table without a
/// cabinet renders byte-identically with the option on or off.
#[test]
fn kp115_impl_req_view_003_multi_mode_frame_is_unchanged() {
    let (v, snap) = greybox();
    let aspect = 480.0 / 270.0;
    let cam = CameraRig::static_camera(&frame_of(v), CameraPreset::FullMachine, aspect);
    let multi = TableRenderOptions {
        backbox_displays: false,
        ..TableRenderOptions::default()
    };
    let mut a = renderer(v, (480, 270), multi);
    a.set_camera(cam);
    let mut no_displays = v.clone();
    no_displays.displays = None;
    let mut b = renderer(&no_displays, (480, 270), TableRenderOptions::default());
    b.set_camera(cam);
    // On Metal the first renders on a fresh context are not stable for
    // identical input (frames two and three differ, then stabilise): use a
    // fixed warm-up, then require a repeat of `a` to match `fa` exactly.
    let metal = cfg!(target_os = "macos") && gpu().adapter_info().backend == wgpu::Backend::Metal;
    if metal {
        let mut warm = renderer(v, (480, 270), multi);
        warm.set_camera(cam);
        for _ in 0..4 {
            let _ = render(&mut warm, snap);
        }
    }
    let (fa, fb) = (render(&mut a, snap), render(&mut b, snap));
    if metal {
        let mut repeat = renderer(v, (480, 270), multi);
        repeat.set_camera(cam);
        let fr = render(&mut repeat, snap);
        assert!(
            fa.pixels == fr.pixels,
            "Metal multi-mode frame changed with identical input after warm-up: {}",
            diff_report(&fa, &fr)
        );
    }
    assert!(
        fa.pixels == fb.pixels,
        "multi-mode frame differs: {}",
        diff_report(&fa, &fb)
    );
    let mut c = renderer(v, (480, 270), TableRenderOptions::default());
    c.set_camera(cam);
    let fc = render(&mut c, snap);
    assert!(
        fc.pixels != fa.pixels,
        "the backbox displays show in the single-window frame"
    );
    let mut bare = v.clone();
    bare.cabinet_meshes.clear();
    bare.cabinet_geometry = None;
    let mut on = renderer(&bare, (160, 90), TableRenderOptions::default());
    let mut offr = renderer(&bare, (160, 90), multi);
    let (bon, boff) = (render(&mut on, snap), render(&mut offr, snap));
    assert!(
        bon.pixels == boff.pixels,
        "bare table differs with the option on/off: {}",
        diff_report(&bon, &boff)
    );
    save(&fa, "multi_mode_full_machine");
    save(&fc, "single_full_machine");
}

/// Visual checklist images (after the analytic tests above): the Standard,
/// Full Machine and Right Three-Quarter views of the grey box with the
/// default post chain (bloom on), at 960 × 540, and the backbox front
/// close-up with the attract content. Analytic floor: the two backbox
/// quads are not black in the close-up.
#[test]
fn kp115_impl_visual_checklist_images() {
    let (v, snap) = greybox();
    let (w, h) = (960u32, 540u32);
    for (preset, name) in [
        (CameraPreset::Standard, "standard"),
        (CameraPreset::FullMachine, "full_machine"),
        (CameraPreset::RightThreeQuarter, "right_three_quarter"),
    ] {
        let mut r = renderer(v, (w, h), TableRenderOptions::default());
        r.set_camera(CameraRig::static_camera(
            &frame_of(v),
            preset,
            w as f32 / h as f32,
        ));
        let img = render(&mut r, snap);
        save(&img, &format!("checklist_{name}"));
    }
    // The backbox from 50 degrees to its right (no see-through, no
    // z-fighting with the frame or the speaker panel).
    let (front_eye, target) = front_pose(v, BACKBOX_TRANSLITE_NODE);
    let off: [f32; 3] = core::array::from_fn(|k| front_eye[k] - target[k]);
    let (s, c) = 50f32.to_radians().sin_cos();
    let eye = [
        target[0] + c * off[0] - s * off[1],
        target[1] + s * off[0] + c * off[1],
        target[2] + off[2] + 0.3,
    ];
    let mut r = renderer(v, (w, h), TableRenderOptions::default());
    r.set_camera(PbrCamera::look_at(
        eye,
        target,
        [0.0, 0.0, 1.0],
        45f32.to_radians(),
        w as f32 / h as f32,
        0.02,
        50.0,
    ));
    save(&render(&mut r, snap), "checklist_backbox_oblique");
    let cam = front_camera(v, BACKBOX_TRANSLITE_NODE);
    let mut r = renderer(v, (W, H), analytic_options());
    r.set_camera(cam);
    let img = render(&mut r, snap);
    let t = mean_luma(
        &img,
        node_box(v, BACKBOX_TRANSLITE_NODE, &cam).part(0.3, 0.3, 0.7, 0.7),
    );
    println!("[kp115] attract close-up translite luma {t:.1}");
    assert!(t > 20.0, "the translite is lit: {t}");
    save(&img, "checklist_backbox_front");
}

/// The app's surfaces take `show_pip` from the menu state
/// the render thread receives (live), default off.
#[test]
fn kp115_impl_req_view_002_surfaces_take_show_pip_from_the_menu_state() {
    let (v, _) = greybox();
    let mut s = AppSurfaces::new(
        gpu(),
        Vec::new(),
        SurfaceOptions {
            vrr: false,
            force_presenter_thread: false,
        },
        v,
        TableRenderOptions::default(),
    )
    .expect("no surfaces");
    assert!(!s.show_pip());
    s.set_menu_state(MenuState::new(AppConfig {
        show_pip: true,
        ..AppConfig::default()
    }));
    assert!(s.show_pip());
    assert!(s.slot_routes().is_empty());
    s.set_show_pip(false);
    assert!(!s.show_pip());
}

/// In the player's Standard view of a
/// 1280 × 720 window (the windowed script's Xvfb screen) the score display
/// quad and the translite project inside the frame, the display's centre
/// below the translite's. With `KP115_REGIONS=<file>` the projected boxes are written
/// there (`display x0 y0 x1 y1`, `translite x0 y0 x1 y1`, pixels) for
/// `scripts/windowed/kp115_backbox.sh`, which compares the app's captures
/// inside them.
#[test]
fn kp115_impl_windowed_regions() {
    let (v, _) = greybox();
    let cam = CameraRig::static_camera(&frame_of(v), CameraPreset::Standard, W as f32 / H as f32);
    let d = node_box(v, BACKBOX_DISPLAY_NODE, &cam);
    let t = node_box(v, BACKBOX_TRANSLITE_NODE, &cam);
    for (name, b) in [("display", d), ("translite", t)] {
        assert!(
            b.x0 >= 0.0 && b.y0 >= 0.0 && b.x1 <= W as f32 && b.y1 <= H as f32,
            "{name} {b:?} leaves the frame"
        );
        assert!(
            b.x1 - b.x0 >= 20.0 && b.y1 - b.y0 >= 4.0,
            "{name} {b:?} too small"
        );
    }
    assert!(
        d.y0 + d.y1 > t.y0 + t.y1,
        "display {d:?} below the translite {t:?}"
    );
    if let Ok(path) = std::env::var("KP115_REGIONS") {
        let line = |n: &str, b: PxBox| {
            format!(
                "{n} {} {} {} {}\n",
                b.x0.floor() as u32,
                b.y0.floor() as u32,
                b.x1.ceil() as u32,
                b.y1.ceil() as u32
            )
        };
        std::fs::write(&path, line("display", d) + &line("translite", t))
            .unwrap_or_else(|e| panic!("write {path}: {e}"));
    }
}

/// Pixel (x right, y down) of room point `p` in a `w × h` frame, or `None`
/// behind the eye.
fn project_sized(cam: &PbrCamera, p: [f32; 3], w: u32, h: u32) -> Option<(f32, f32)> {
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

/// Linear luma (Rec. 709 weights) of the mean linear RGB over `px`.
fn mean_luma_linear(img: &RgbaImage, px: &[(u32, u32)]) -> f64 {
    let mut s = [0.0f64; 3];
    for &(x, y) in px {
        let p = img.pixel(x, y);
        for (k, sk) in s.iter_mut().enumerate() {
            *sk += srgb_to_linear(p[k]);
        }
    }
    let n = px.len().max(1) as f64;
    (0.2126 * s[0] + 0.7152 * s[1] + 0.0722 * s[2]) / n
}

/// A DMD frame of the grey box's spec with every dot where `on(x, y)` lit
/// white.
fn dmd_pattern(v: &TableVisuals, on: impl Fn(u32, u32) -> bool) -> DmdFrame {
    let spec = dmd_spec(v);
    let mut f = DmdFrame::new(spec.width, spec.height);
    for y in 0..spec.height {
        for x in 0..spec.width {
            if on(x, y) {
                f.set(x, y, [255; 3]);
            }
        }
    }
    f
}

/// #115 KP-034 fix 1: the backbox display
/// textures are built with linear-light mips, so a heavily minified DMD
/// (Standard preset at 960 × 540: the quad is about 86 × 14 px for a
/// 1024 × 256 texture, so the sampler reads high mip levels) keeps its
/// linear brightness. With the DMD all lit, all off and a one-dot
/// checkerboard, `Q = (half - off) / (lit - off)` of the mean linear luma
/// over the middle of the projected display quad is within 10 % of 0.5
/// (the linear fraction of lit dots). Encoded-space mips gave about 0.29
/// here. This is the Implementer's own measurement (the Independent
/// Tester's `req_view_002_dmd_hdr_ratio_matches_texture_ratio` is the
/// acceptance); the region is the central 60 % × 40 % of the quad's
/// projected bounding box, away from its edges and frame.
#[test]
fn kp115_impl_req_view_002_minified_dmd_checkerboard_is_half_bright_in_linear_light() {
    let (v, snap) = greybox();
    let (w, h) = (960u32, 540u32);
    let mut snap = *snap;
    snap.ball_count = 0;
    let cam = CameraRig::static_camera(&frame_of(v), CameraPreset::Standard, w as f32 / h as f32);
    let mut r = renderer(v, (w, h), analytic_options());
    r.set_camera(cam);
    let mut shot = |f: DmdFrame| {
        r.set_display_content_override(Some(DisplayContent::Dmd(f)));
        let _ = render(&mut r, &snap);
        render(&mut r, &snap)
    };
    let lit = shot(dmd_pattern(v, |_, _| true));
    let off = shot(dmd_pattern(v, |_, _| false));
    let half = shot(dmd_pattern(v, |x, y| (x + y) % 2 == 0));
    // The quad's projected bounding box at w × h.
    let model = node_model(v, BACKBOX_DISPLAY_NODE);
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for &p in &node(v, BACKBOX_DISPLAY_NODE).positions {
        let (x, y) = project_sized(&cam, transform_point(&model, p), w, h).expect("in front");
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    let (bw, bh) = (x1 - x0, y1 - y0);
    let (rx0, rx1, ry0, ry1) = (x0 + 0.2 * bw, x0 + 0.8 * bw, y0 + 0.3 * bh, y0 + 0.7 * bh);
    let px: Vec<(u32, u32)> = (0..h)
        .flat_map(|y| (0..w).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let (fx, fy) = (x as f32 + 0.5, y as f32 + 0.5);
            fx >= rx0 && fx < rx1 && fy >= ry0 && fy < ry1
        })
        .collect();
    assert!(
        px.len() >= 100,
        "the middle of the display quad ({x0:.1},{y0:.1})..({x1:.1},{y1:.1}) has only {} px",
        px.len()
    );
    // Every measured pixel is on the display (lit brighter than off) and
    // none clips (the ratio would be meaningless).
    for &(x, y) in &px {
        let (l, o) = (lit.pixel(x, y), off.pixel(x, y));
        assert!(luma(l) > luma(o), "({x},{y}) is not on the display");
        assert!(!l[..3].contains(&255), "({x},{y}) clips: {l:?}");
    }
    let (hl, ho, hh) = (
        mean_luma_linear(&lit, &px),
        mean_luma_linear(&off, &px),
        mean_luma_linear(&half, &px),
    );
    let q = (hh - ho) / (hl - ho);
    println!(
        "[kp115 fix1] Standard 960x540: quad bbox ({x0:.1},{y0:.1})..({x1:.1},{y1:.1}), {} px \
         measured; linear luma lit {hl:.6} off {ho:.6} half {hh:.6}; R {:.3}, Q {q:.4}",
        px.len(),
        hl / ho
    );
    assert!(
        (q / 0.5 - 1.0).abs() <= 0.10,
        "Q {q:.4} is not within 10 % of 0.5 (linear-light mips)"
    );
}
