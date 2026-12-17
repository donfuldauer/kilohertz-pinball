//! #108 KP-027 Implementer GPU tests: the app draws every part where the
//! simulation has it (SPEC §7.4 REQ-VIS-001, REQ-VIS-002, REQ-VIS-007;
//! Subphase 5.5; R12 / D30).
//!
//! D30 order: every test asserts analytic pixel properties first (region
//! means and their differences, luma variance); only then are the images
//! written as PNGs under `<target dir>/images/kp027/` (never committed) for
//! the visual checklist. Bloom and motion blur are off, so region values
//! are predictable.
//!
//! A required GPU target: without an adapter every test FAILS (never
//! skips); `PIN_REQUIRE_GPU=1` makes `context_for_tests` itself fail.
#![cfg(feature = "gpu-tests")]

mod feature_lab_support;
mod sky_deck_support;
mod support;

use pin_app::orchestrator::{
    TableRenderOptions, TableRenderer, TableVisuals, load_checked, validate_table,
};
use pin_core::FlipperId;
use pin_core::snapshot::{BallState, FlipperState, FrameStateSnapshot};
use pin_render::displays::{DisplayRoute, RgbaImage};
use pin_render::gpu::{GpuContext, context_for_tests, wgpu};
use pin_render::pbr::math::{PbrCamera, mul, transform_point};
use pin_render::post::PostConfig;
use pin_render::topology::{Rect, SurfaceRole};
use pin_sim::SimConfig;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

type Mat4 = [[f32; 4]; 4];

const W: u32 = 320;
const H: u32 = 240;

fn gpu() -> &'static GpuContext {
    static GPU: OnceLock<Option<GpuContext>> = OnceLock::new();
    GPU.get_or_init(|| context_for_tests("kp027_impl_render_gpu"))
        .as_ref()
        .expect(
            "kp027_impl_render_gpu needs a GPU adapter (PIN_REQUIRE_GPU=1 and a working \
             Vulkan/Metal/DX12 adapter, e.g. lavapipe); it never skips",
        )
}

/// A table's visuals, its manifest mechs and its load-time snapshot
/// without balls.
struct Table {
    v: TableVisuals,
    mechs: Vec<pin_core::schema::table::MechDef>,
    sweep_rad: Vec<f32>,
    snap: FrameStateSnapshot,
}

fn load(dir: &Path) -> Table {
    let dir = dir.to_path_buf();
    support::on_big_stack(move || {
        let c = validate_table(&dir).unwrap_or_else(|e| panic!("validate_table: {e}"));
        let sim = load_checked(&c, SimConfig::default()).expect("load");
        let mut snap = *sim.snapshot();
        snap.ball_count = 0;
        Table {
            v: TableVisuals::of(&c),
            mechs: c.table.manifest.mechs.clone(),
            sweep_rad: c
                .table
                .flippers
                .iter()
                .map(|f| f.sweep_angle_deg.to_radians())
                .collect(),
            snap,
        }
    })
}

fn greybox() -> &'static Table {
    static T: OnceLock<Table> = OnceLock::new();
    T.get_or_init(|| load(support::greybox_bundle()))
}

fn opts() -> TableRenderOptions {
    let mut post = PostConfig::default();
    post.bloom.enabled = false;
    post.motion_blur.enabled = false;
    TableRenderOptions {
        post,
        ..TableRenderOptions::default()
    }
}

fn renderer(v: &TableVisuals) -> TableRenderer {
    TableRenderer::new(gpu(), wgpu::TextureFormat::Rgba8Unorm, (W, H), v, opts())
        .unwrap_or_else(|e| panic!("TableRenderer::new: {e:?}"))
}

fn render(r: &mut TableRenderer, s: &FrameStateSnapshot, routes: &[DisplayRoute]) -> RgbaImage {
    r.render_to_image(gpu(), routes, s).expect("render")
}

fn out_dir() -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .parent()
        .expect("target dir")
        .join("images/kp027");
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

fn apply(m: &Mat4, p: [f32; 3]) -> [f32; 3] {
    transform_point(m, p)
}

/// A camera `h` m above table point `p` (along the playfield normal),
/// looking at it, table `+y` up in the image.
fn cam_above(r: &TableRenderer, p: [f32; 3], h: f32) -> PbrCamera {
    let m = r.room_from_table();
    let target = apply(&m, p);
    let eye = apply(&m, [p[0], p[1], p[2] + h]);
    let up0 = apply(&m, [0.0; 3]);
    let up1 = apply(&m, [0.0, 1.0, 0.0]);
    PbrCamera::look_at(
        eye,
        target,
        [up1[0] - up0[0], up1[1] - up0[1], up1[2] - up0[2]],
        40f32.to_radians(),
        W as f32 / H as f32,
        0.01,
        20.0,
    )
}

/// Pixel of table point `p` through the renderer's (table-frame) camera.
fn px(r: &TableRenderer, p: [f32; 3]) -> (u32, u32) {
    let m = r.camera().view_proj();
    let c: [f32; 4] =
        core::array::from_fn(|k| m[0][k] * p[0] + m[1][k] * p[1] + m[2][k] * p[2] + m[3][k]);
    assert!(c[3] > 1e-6, "behind the camera");
    let x = (c[0] / c[3] * 0.5 + 0.5) * W as f32;
    let y = (0.5 - c[1] / c[3] * 0.5) * H as f32;
    assert!(x >= 2.0 && y >= 2.0 && x < (W - 3) as f32 && y < (H - 3) as f32);
    (x as u32, y as u32)
}

/// Mean RGB of the 5×5 pixels around `c`.
fn mean(img: &RgbaImage, c: (u32, u32)) -> [f32; 3] {
    let mut s = [0.0f32; 3];
    for y in c.1 - 2..=c.1 + 2 {
        for x in c.0 - 2..=c.0 + 2 {
            let p = img.pixel(x, y);
            for k in 0..3 {
                s[k] += f32::from(p[k]) / 25.0;
            }
        }
    }
    s
}

fn dist(a: [f32; 3], b: [f32; 3]) -> f32 {
    (0..3).map(|k| (a[k] - b[k]).abs()).fold(0.0, f32::max)
}

fn flipper_state(id: usize, angle: f32) -> FlipperState {
    FlipperState {
        id: FlipperId(id as u16),
        angle_rad: angle,
        angular_velocity_rad_s: 0.0,
        zipper_offset_m: 0.0,
        coil_energised: angle != 0.0,
    }
}

fn with_flipper(s: &FrameStateSnapshot, id: usize, angle: f32) -> FrameStateSnapshot {
    let mut s = *s;
    let n = usize::from(s.flipper_count);
    let st = s.flippers[..n]
        .iter_mut()
        .find(|f| usize::from(f.id.0) == id)
        .expect("flipper state");
    *st = flipper_state(id, angle);
    s
}

/// REQ-VIS-002 (checklist 1): a flipper at rest and at full angle: the
/// bat's pixels move. The rest footprint shows the bat at rest and no
/// longer at full angle; the full-angle footprint shows the bat colour the
/// rest footprint had.
#[test]
fn req_vis_002_bat_moves_to_its_full_angle() {
    let t = greybox();
    let (f, fo) = (0usize, t.v.flippers[0]);
    let mut r = renderer(&t.v);
    // Every bound, drawn node (mech parts and bats) is posed per frame.
    let moving = (0..t.v.meshes.len())
        .filter(|&i| t.v.parts.binding(i).is_some_and(|b| !b.is_hidden()))
        .count()
        + t.v.parts.generated.len();
    assert_eq!(r.moving_part_count(), moving);
    r.set_camera(cam_above(&r, fo.base_m, 0.3));
    let full = t.sweep_rad[f];
    let at = |a: f32| {
        let d = fo.direction(a);
        [0, 1, 2].map(|k| fo.base_m[k] + 0.6 * fo.length_m * d[k] + if k == 2 { 0.03 } else { 0.0 })
    };
    let rest = render(&mut r, &with_flipper(&t.snap, f, 0.0), &[]);
    let up = render(&mut r, &with_flipper(&t.snap, f, full), &[]);
    let (p_rest, p_full) = (px(&r, at(0.0)), px(&r, at(full)));
    let bat = mean(&rest, p_rest);
    let gone = mean(&up, p_rest);
    let moved = mean(&up, p_full);
    let before = mean(&rest, p_full);
    // The deck reference for the rest footprint: the same table, camera
    // and floor with the bat swung half a turn about its pivot, so neither
    // its rest nor its full-angle pose covers the footprint. The playfield
    // carries its art texture (REQ-VIS-003), so the deck is not one colour:
    // the uncovered footprint is compared with the same pixels of this
    // reference, never with deck pixels sampled elsewhere (#427 KP-181).
    let away = render(
        &mut r,
        &with_flipper(&t.snap, f, core::f32::consts::PI),
        &[],
    );
    let deck = mean(&away, p_rest);
    eprintln!(
        "bat {bat:?} gone {gone:?} moved {moved:?} before {before:?} deck at rest footprint {deck:?}"
    );
    assert!(dist(bat, gone) > 20.0, "rest footprint unchanged");
    assert!(dist(moved, before) > 20.0, "full-angle footprint unchanged");
    assert!(dist(bat, moved) < 25.0, "bat colour {bat:?} vs {moved:?}");
    assert!(
        dist(bat, deck) > 20.0,
        "the reference still covers the rest footprint"
    );
    // The deck shows where the bat was.
    assert!(dist(gone, deck) < 8.0, "{gone:?} vs deck {deck:?}");
    save(&rest, "bat_rest");
    save(&up, "bat_full");
    save(&away, "bat_away");
}

/// REQ-VIS-002 (checklist 2): a drop target dropped by its depth: seen
/// from in front and above, the point half way up its raised face shows
/// the face when raised and the deck behind it when dropped (the dropped
/// face is flush with the playfield); a mid-travel target is drawn exactly
/// at its slot's offset (`room · slot · node`).
#[test]
fn req_vis_002_drop_target_follows_its_slot() {
    let t = greybox();
    let slot = t
        .mechs
        .iter()
        .position(|m| m.kind == pin_core::schema::table::MechKind::DropTarget)
        .expect("drop target");
    let face = (0..t.v.meshes.len())
        .find(|&i| t.v.parts.binding(i).and_then(|b| b.slot()) == Some(slot))
        .expect("face node");
    let m = &t.v.meshes[face];
    let world: Vec<[f32; 3]> = m.positions.iter().map(|p| apply(&m.model, *p)).collect();
    let lo = |k: usize| world.iter().map(|p| p[k]).fold(f32::MAX, f32::min);
    let hi = |k: usize| world.iter().map(|p| p[k]).fold(f32::MIN, f32::max);
    let c = [0.5 * (lo(0) + hi(0)), 0.5 * (lo(1) + hi(1))];
    let top = hi(2);
    let mut r = renderer(&t.v);
    // In front of (−y) and above the target, looking at its middle.
    let rt = r.room_from_table();
    let target = apply(&rt, [c[0], c[1], 0.5 * top]);
    let eye = apply(&rt, [c[0], c[1] - 0.18, 0.12]);
    r.set_camera(PbrCamera::look_at(
        eye,
        target,
        [0.0, 0.0, 1.0],
        30f32.to_radians(),
        W as f32 / H as f32,
        0.01,
        20.0,
    ));
    let raised = render(&mut r, &t.snap, &[]);
    let mut dropped = t.snap;
    dropped.dynamic_meshes[slot].position_m = [0.0, 0.0, -top];
    let low = render(&mut r, &dropped, &[]);
    // Half way up the face, on its front (the camera side).
    let p = px(&r, [c[0], lo(1), 0.5 * top]);
    let (a, b) = (mean(&raised, p), mean(&low, p));
    // A deck reference: the same height above the deck far behind.
    let deck = mean(&low, px(&r, [c[0], c[1] + 0.06, 0.0]));
    eprintln!("raised {a:?} dropped {b:?} deck {deck:?}");
    assert!(dist(a, b) > 20.0, "dropped target looks raised");
    assert!(
        dist(b, deck) < dist(a, deck),
        "the dropped region is not deck-like"
    );
    // Mid-travel: the posed model is in the frame's draws.
    let mut mid = t.snap;
    mid.dynamic_meshes[slot].position_m = [0.0, 0.0, -0.5 * top];
    let _ = render(&mut r, &mid, &[]);
    let pose = t.v.parts.pose(face, &mid, &t.v.flippers).unwrap();
    assert!((pose[3][2] + 0.5 * top).abs() < 1e-7);
    let want = mul(&rt, &mul(&pose, &m.model));
    assert!(
        r.frame_draws().iter().any(|d| d.model == want),
        "no draw at the mid-travel pose"
    );
    save(&raised, "drop_raised");
    save(&low, "drop_dropped");
}

fn ball_at(p: [f32; 3], q: [f32; 4]) -> BallState {
    BallState {
        position_m: p,
        orientation: q,
        ..BallState::default()
    }
}

/// REQ-VIS-002 (checklist 3): two balls identical except orientation
/// differ: turning a ball 90° about `x` brings a mark to its top.
#[test]
fn req_vis_002_ball_orientation_is_visible() {
    let t = greybox();
    let p = [0.12, 0.3, 0.0135];
    let mut r = renderer(&t.v);
    r.set_camera(cam_above(&r, p, 0.12));
    let mut a = t.snap;
    a.push_ball(ball_at(p, [0.0, 0.0, 0.0, 1.0]));
    let h = std::f32::consts::FRAC_PI_4;
    let mut b = t.snap;
    b.push_ball(ball_at(p, [h.sin(), 0.0, 0.0, h.cos()]));
    let ia = render(&mut r, &a, &[]);
    let ib = render(&mut r, &b, &[]);
    let c = px(&r, [p[0], p[1], p[2] + 0.0135]);
    let (ma, mb) = (mean(&ia, c), mean(&ib, c));
    eprintln!("identity {ma:?} turned {mb:?}");
    assert!(dist(ma, mb) > 15.0, "orientation not visible");
    save(&ia, "ball_identity");
    save(&ib, "ball_turned");
}

/// REQ-VIS-007 (checklist 4): a ball held at rest in the VUK sinks and is
/// hidden (its footprint equals the frame without the ball), then is drawn
/// at the exit at once on eject.
#[test]
fn req_vis_007_held_ball_hidden_then_drawn_on_eject() {
    let t = greybox();
    let h = t.v.parts.holes[0];
    let hold = [h.floor_m[0], h.floor_m[1], h.floor_m[2] + 0.0135];
    let exit = [h.floor_m[0] - 0.05, h.floor_m[1] - 0.05, 0.0135];
    let mut r = renderer(&t.v);
    r.set_camera(cam_above(&r, hold, 0.2));
    let mut none = t.snap;
    none.tick = 500;
    let empty = render(&mut r, &none, &[]);
    let mut s = t.snap;
    s.push_ball(ball_at(hold, [0.0, 0.0, 0.0, 1.0]));
    s.tick = 1000;
    let first = render(&mut r, &s, &[]);
    s.tick = 1300;
    let hidden = render(&mut r, &s, &[]);
    let mut e = t.snap;
    e.push_ball(ball_at(exit, [0.0, 0.0, 0.0, 1.0]));
    e.tick = 1301;
    let ejected = render(&mut r, &e, &[]);
    let (ph, pe) = (px(&r, hold), px(&r, exit));
    let (m_empty, m_first, m_hidden) = (mean(&empty, ph), mean(&first, ph), mean(&hidden, ph));
    eprintln!("empty {m_empty:?} first {m_first:?} hidden {m_hidden:?}");
    assert!(
        dist(m_first, m_empty) > 10.0,
        "the captured ball is not drawn sinking"
    );
    assert!(dist(m_hidden, m_empty) < 3.0, "the held ball is not hidden");
    assert!(
        dist(mean(&ejected, pe), mean(&empty, pe)) > 10.0,
        "the ejected ball is not drawn at the exit"
    );
    assert!(dist(mean(&ejected, ph), m_empty) < 3.0);
    save(&first, "held_first");
    save(&hidden, "held_hidden");
    save(&ejected, "held_ejected");
}

/// REQ-VIS-007. Follow a centred capture from the first held frame. At
/// 0.6 mm/ms the equator crosses the lip at 22.5 ms and the top at 45 ms.
/// Compare to the real empty cup including any light reflected by the glass.
#[test]
fn req_vis_007_the_lining_replaces_the_ball_without_a_flash() {
    let table = load(sky_deck_support::sky_deck_bundle());
    let [x, y, z] = table.v.parts.holes[0].floor_m;
    let p = [x, y, z + 0.0135];
    let mut r = renderer(&table.v);
    r.set_camera(cam_above(&r, p, 0.2));
    let empty = render(&mut r, &table.snap, &[]);
    let mut held = table.snap;
    held.push_ball(ball_at(p, [0., 0., 0., 1.]));
    // The projected radius at the entrance is about 22 px.
    let change = |a: &RgbaImage, b: &RgbaImage| {
        let mut sum = 0u32;
        for y in H / 2 - 22..H / 2 + 22 {
            for x in W / 2 - 22..W / 2 + 22 {
                let i = (4 * (y * W + x)) as usize;
                for k in i..i + 3 {
                    sum += u32::from(a.pixels[k].abs_diff(b.pixels[k]));
                }
            }
        }
        sum as f32 / (44. * 44. * 3.)
    };
    let [first, before, after, deep, last, gone] = [0, 22, 23, 36, 46, 47].map(|ms| {
        held.tick = 1000 + ms;
        render(&mut r, &held, &[])
    });
    let initial = change(&first, &empty);
    let middle = change(&after, &empty);
    let late = change(&deep, &empty);
    let equator_step = change(&before, &after);
    let hide_step = change(&last, &gone);
    eprintln!("held {initial} → {middle} → {late}, steps {equator_step}, {hide_step}");
    assert!(initial > 16. && middle > 5. && middle < initial);
    assert!(late < middle && equator_step < 8.);
    assert!(hide_step < 2. && change(&last, &empty) < 2.);
}

/// Subphase 5.5 (checklist 5): the Feature Lab backglass shows the backbox
/// scene composited over the translite: many pixels differ from the
/// translite-only frame, the scene region is not uniform, and the backbox
/// bat moves with its flipper's published angle (the bat's pixels change).
#[test]
fn subphase_5_5_backbox_drawn_in_the_backglass() {
    let t = load(feature_lab_support::bundle());
    let assets = t.v.parts.backbox.clone().expect("backbox");
    let mut without = t.v.clone();
    without.parts.backbox = None;
    let viewport = Rect {
        x: 0,
        y: 0,
        w: W,
        h: H,
    };
    let routes = [DisplayRoute {
        role: SurfaceRole::Backglass,
        window: 0,
        viewport,
        dedicated: true,
    }];
    let mut a = renderer(&t.v);
    assert!(a.has_backbox());
    let mut b = renderer(&without);
    assert!(!b.has_backbox());
    let with_img = render(&mut a, &t.snap, &routes);
    let plain = render(&mut b, &t.snap, &routes);
    let luma =
        |p: [u8; 4]| 0.2126 * f32::from(p[0]) + 0.7152 * f32::from(p[1]) + 0.0722 * f32::from(p[2]);
    let differ = with_img
        .pixels
        .chunks_exact(4)
        .zip(plain.pixels.chunks_exact(4))
        .filter(|(p, q)| p != q)
        .count();
    // The art rectangle and the scene's pixels in it.
    let (aw, ah) =
        t.v.displays
            .as_ref()
            .and_then(|d| d.backglass.as_ref())
            .expect("backglass")
            .aspect();
    let art = pin_render::displays::fit_aspect(viewport, aw, ah);
    let mut l = Vec::new();
    for y in art.y as u32..art.y as u32 + art.h {
        for x in art.x as u32..art.x as u32 + art.w {
            if with_img.pixel(x, y) != plain.pixel(x, y) {
                l.push(luma(with_img.pixel(x, y)));
            }
        }
    }
    let m = l.iter().sum::<f32>() / l.len().max(1) as f32;
    let sd = (l.iter().map(|v| (v - m).powi(2)).sum::<f32>() / l.len().max(1) as f32).sqrt();
    eprintln!("backbox: {differ} pixels differ; scene luma mean {m}, sd {sd}");
    assert!(differ > (W * H / 10) as usize, "backbox not drawn");
    assert!(sd > 5.0, "the backbox scene is uniform");
    // The bat: a point 70 % along it, just in front of the back panel.
    let bat = assets.bats[0];
    let o = bat.outline;
    let at = |angle: f32| {
        let d = o.direction(angle);
        let p = [0, 1, 2].map(|k| o.base_m[k] + 0.7 * o.length_m * d[k]);
        let q = assets
            .view
            .project(art.w, art.h, [p[0], p[1] - 0.005, p[2]])
            .unwrap();
        ((art.x as f32 + q[0]) as u32, (art.y as f32 + q[1]) as u32)
    };
    let sweep = t.sweep_rad[bat.flipper];
    let mut up = t.snap;
    let n = usize::from(up.flipper_count);
    let st = up.flippers[..n]
        .iter_mut()
        .find(|f| usize::from(f.id.0) == bat.flipper)
        .expect("backbox flipper state");
    *st = flipper_state(bat.flipper, sweep);
    let raised = render(&mut a, &up, &routes);
    let (p0, p1) = (at(0.0), at(sweep));
    let (r0, r1) = (mean(&with_img, p0), mean(&raised, p0));
    let (s0, s1) = (mean(&with_img, p1), mean(&raised, p1));
    eprintln!("backbox bat rest {r0:?} -> {r1:?}; full {s0:?} -> {s1:?}");
    assert!(
        dist(r0, r1) > 20.0,
        "the backbox bat did not leave its rest pose"
    );
    assert!(
        dist(s0, s1) > 20.0,
        "the backbox bat did not reach its full angle"
    );
    save(&with_img, "backglass_backbox");
    save(&raised, "backglass_backbox_bat_up");
    save(&plain, "backglass_translite_only");
}

/// REQ-VIS-001, REQ-VIS-002. Check each finish at its own projected
/// landmark both before and after a combined slide and turn of the model.
#[test]
fn imported_sky_deck_falcon_follows_its_mount() {
    let table = load(sky_deck_support::sky_deck_bundle());
    let mut r = renderer(&table.v);
    r.set_camera(cam_above(&r, [0.368, 0.695, 0.015], 0.158));
    let groups: Vec<_> = table
        .v
        .meshes
        .iter()
        .enumerate()
        .filter(|(_, m)| m.name.starts_with("model:falcon#"))
        .map(|(i, _)| table.v.parts.binding(i).unwrap().slot().unwrap())
        .collect();
    assert!(groups.len() >= 3, "missing Falcon material groups");
    let slot = groups[0];
    assert!(groups.iter().all(|&s| s == slot));
    assert!(slot < table.snap.dynamic_meshes().len());
    let rest = render(&mut r, &table.snap, &[]);
    // The published translation already contains the pivot correction.
    // Compute expected positions independently around the actual joint.
    let pivot = [0.368, 0.684];
    let shifted = [0.373, 0.691];
    let (s, c) = 0.2_f32.sin_cos();
    let (q, w) = 0.1_f32.sin_cos();
    let mut moved = table.snap;
    moved.tick += 1;
    moved.dynamic_meshes[slot].position_m = [
        shifted[0] - c * pivot[0] + s * pivot[1],
        shifted[1] - s * pivot[0] - c * pivot[1],
        0.,
    ];
    moved.dynamic_meshes[slot].orientation = [0., 0., q, w];
    let tilted = render(&mut r, &moved, &[]);
    let posed = |[x, y, z]: [f32; 3]| {
        let dx = x - pivot[0];
        let dy = y - pivot[1];
        [
            shifted[0] + c * dx - s * dy,
            shifted[1] + s * dx + c * dy,
            z,
        ]
    };
    let left = [0.348, 0.669, 0.0245];
    let right = [0.388, 0.669, 0.0245];
    let glass = [0.368, 0.688, 0.032];
    let nose = [0.368, 0.711, 0.028];
    for (frame, displaced) in [(&rest, false), (&tilted, true)] {
        let sample = |p| mean(frame, px(&r, if displaced { posed(p) } else { p }));
        let [port, starboard, canopy, hull] = [left, right, glass, nose].map(sample);
        eprintln!(
            "displaced={displaced} wings={port:?} {starboard:?} canopy={canopy:?} hull={hull:?}"
        );
        for wing in [port, starboard] {
            assert!(wing[0] > wing[2] + 10.);
        }
        assert!(canopy[2] > canopy[0] + 10.);
        assert!(dist(hull, canopy) > 20. && dist(hull, starboard) > 20.);
    }
    // On the starboard side, positive yaw adds to the forward travel.
    // The old wing patch must be vacated, then filled again on release.
    let at = px(&r, right);
    let colour = mean(&rest, at);
    assert!(dist(colour, mean(&tilted, at)) > 20.);
    let mut released = table.snap;
    released.tick = moved.tick + 1;
    let restored = render(&mut r, &released, &[]);
    assert!(dist(colour, mean(&restored, at)) < 2.);
    save(&rest, "sky_deck_falcon");
    save(&tilted, "sky_deck_falcon_displaced");
}
