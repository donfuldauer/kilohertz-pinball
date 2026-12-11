//! #114 KP-033 spec tests (Independent Tester): moving cabinet parts follow
//! the inputs (SPEC §7.1 REQ-VIEW-005; §7.3 REQ-CAB-001), on a real adapter
//! (gpu-tests; never skips: PIN_REQUIRE_GPU=1, lavapipe in CI).
//!
//! Black-box: the grey box's load-time snapshot is edited (a flipper's
//! `coil_energised` and `angle_rad`, the plunger mech's slot) and rendered
//! through the public `TableRenderer` with `TableRenderOptions::default()`,
//! and once more with bloom off: bloom blurs the whole frame, so a moved
//! bright part shifts distant pixels by up to 1/255, and "identical"
//! (exact equality of the unpressed side and a control region) is asserted
//! on the bloom-off frames, with at most 1/255 per channel on the default
//! ones (docs/DECISIONS.md "#114 KP-033 (tester) — Identity checks with
//! bloom off").
//! The regions come from outside the implementation: a bat's region is the
//! projected box around its capsule (`TableVisuals::flippers`, table frame,
//! at rest and at the edited angle); a button's or the plunger rod's region
//! is where the generated `cabinet.glb` node can appear (CPU-rasterised
//! under every allowed cabinet placement, at rest and over its documented
//! travel: 4 mm along +x / −x for the left / right flipper button, 80 mm
//! along −y for the rod; `spec_kp033_support`). The renderer's noise floor
//! is measured by rendering the same snapshot twice.
#![cfg(feature = "gpu-tests")]

mod spec_kp033_support;

use pin_app::orchestrator::{CameraPreset, CameraRig, TableRenderOptions};
use pin_core::schema::table::{MechKind, TableManifest};
use pin_core::snapshot::FrameStateSnapshot;
use pin_render::displays::RgbaImage;
use pin_render::pbr::math::PbrCamera;
use spec_kp033_support::*;

const W: u32 = 960;
const H: u32 = 540;

/// The bundle's merged `table.toml`.
fn manifest() -> TableManifest {
    let text = std::fs::read_to_string(greybox_bundle().join("table.toml")).expect("table.toml");
    TableManifest::from_toml_str(&text).expect("table.toml parses")
}

/// The flipper buttons' and lower bats' camera: the player's view
/// (`CameraPreset::Standard`), which holds both bats behind the lockdown
/// bar and both flipper buttons on the outside of the side walls.
fn buttons_camera() -> PbrCamera {
    let f = frame_of(&greybox().visuals);
    CameraRig::static_camera(&f, CameraPreset::Standard, W as f32 / H as f32)
}

/// The table point `p` (m) in the room.
fn room(p: V3) -> V3 {
    apply_point(&frame_of(&greybox().visuals).room_from_table, p)
}

/// The pixel rectangle around flipper `i`'s bat at rest and at `angle`
/// rad from rest (its capsule, base radius on both ends, 40 mm tall),
/// grown by `grow` px.
fn bat_region(i: usize, angle: f32, cam: &PbrCamera, grow: i64) -> Region {
    let o = &greybox().visuals.flippers[i];
    let r = 0.012;
    let mut pts = Vec::new();
    for a in [o.rest_rad, o.rest_rad + angle] {
        let (s, c) = (f64::from(a).sin(), f64::from(a).cos());
        let base = o.base_m.map(f64::from);
        let tip = [
            base[0] + c * f64::from(o.length_m),
            base[1] + s * f64::from(o.length_m),
            base[2],
        ];
        for e in [base, tip] {
            for dx in [-r, r] {
                for dy in [-r, r] {
                    for z in [0.0, 0.04] {
                        pts.push(room([e[0] + dx, e[1] + dy, e[2] + z]));
                    }
                }
            }
        }
    }
    let q: Vec<[f64; 2]> = pts
        .iter()
        .map(|p| pixel(cam, *p, W, H).expect("bat in front of the eye"))
        .collect();
    let x0 = q.iter().map(|p| p[0]).fold(f64::INFINITY, f64::min).floor() as i64 - grow;
    let x1 = q
        .iter()
        .map(|p| p[0])
        .fold(f64::NEG_INFINITY, f64::max)
        .ceil() as i64
        + grow;
    let y0 = q.iter().map(|p| p[1]).fold(f64::INFINITY, f64::min).floor() as i64 - grow;
    let y1 = q
        .iter()
        .map(|p| p[1])
        .fold(f64::NEG_INFINITY, f64::max)
        .ceil() as i64
        + grow;
    Region::rect(W, H, x0, y0, x1, y1)
}

/// Where cabinet node `name` can appear: at rest and moved along `axis` by
/// every millimetre of `travel_m` (union over the allowed placements),
/// grown by `grow` px.
fn moving_node_region(name: &str, axis: V3, travel_m: f64, cam: &PbrCamera, grow: i64) -> Region {
    let t = greybox();
    let f = frame_of(&t.visuals);
    let cab = Cabinet::default_cabinet();
    let moves = placements(&f, cab, &default_geometry());
    let node = cab.node(name);
    let steps = (travel_m * 1000.0).round() as i64;
    let mut out = Region::empty(W, H);
    for k in 0..=steps {
        let d = k as f64 * 1e-3;
        let moved = node.moved([axis[0] * d, axis[1] * d, axis[2] * d]);
        let only = Cabinet { nodes: vec![moved] };
        out = out.or(&possible_region(&only, &moves, cam, W, H, &|_| true));
    }
    out.dilate(grow)
}

/// The load-time snapshot with every ball removed (a ball's motion blur or
/// reflection probe must not touch the compared regions).
fn rest() -> FrameStateSnapshot {
    let mut s = greybox().snap;
    s.ball_count = 0;
    s
}

/// `rest()` with flipper `i` pressed: coil energised and the bat raised by
/// `angle` rad from rest (in its sweep direction), at rest velocity.
fn pressed(i: usize, angle: f32) -> FrameStateSnapshot {
    let mut s = rest();
    assert!(
        i < usize::from(s.flipper_count),
        "flipper {i} of {}",
        s.flipper_count
    );
    s.flippers[i].coil_energised = true;
    s.flippers[i].angle_rad = angle;
    s
}

/// The raised angle of flipper `i`: 0.6 rad in its sweep direction.
fn raised(i: usize) -> f32 {
    let sweep = manifest().flippers[i].sweep_angle_deg;
    0.6 * sweep.signum()
}

/// `TableRenderOptions::default()`, or the same with bloom off.
fn options(bloom: bool) -> TableRenderOptions {
    let mut o = TableRenderOptions::default();
    o.post.bloom.enabled = o.post.bloom.enabled && bloom;
    o
}

/// Renders `a` twice and then `b` (each settled) with one renderer.
fn render_pair(
    cam: PbrCamera,
    a: &FrameStateSnapshot,
    b: &FrameStateSnapshot,
    opts: TableRenderOptions,
) -> (RgbaImage, RgbaImage, RgbaImage) {
    let ctx = gpu();
    let mut r = renderer_with(ctx, &greybox().visuals, (W, H), opts);
    let img_a = render_settled(ctx, &mut r, cam, a);
    let img_a2 = render_settled(ctx, &mut r, cam, a);
    let img_b = render_settled(ctx, &mut r, cam, b);
    (img_a, img_a2, img_b)
}

/// A fresh renderer's very first frame of `s`.
fn first_frame(cam: PbrCamera, s: &FrameStateSnapshot, opts: TableRenderOptions) -> RgbaImage {
    let ctx = gpu();
    let mut r = renderer_with(ctx, &greybox().visuals, (W, H), opts);
    r.set_camera(cam);
    r.render_to_image(ctx, &[], s).expect("render")
}

/// Largest per-channel difference of two images over `r`.
fn max_diff(a: &RgbaImage, b: &RgbaImage, r: &Region) -> u8 {
    r.pixels()
        .flat_map(|(x, y)| {
            let (p, q) = (a.pixel(x, y), b.pixel(x, y));
            (0..3).map(move |k| p[k].abs_diff(q[k]))
        })
        .max()
        .unwrap_or(0)
}

/// The regions of one press.
struct PressRegions {
    bat_me: Region,
    btn_me: Region,
    others: Vec<(String, Region)>,
}

fn press_regions(me: usize, cam: &PbrCamera) -> PressRegions {
    let other = 1 - me;
    let names = ["left", "right"];
    let buttons = [
        "cabinet.button.left_flipper",
        "cabinet.button.right_flipper",
    ];
    let axes: [V3; 2] = [[1.0, 0.0, 0.0], [-1.0, 0.0, 0.0]];
    let bat_me = bat_region(me, raised(me), cam, 1);
    let btn_me = moving_node_region(buttons[me], axes[me], 0.004, cam, 1);
    let bat_other = bat_region(other, 0.0, cam, 3);
    let btn_other = moving_node_region(buttons[other], axes[other], 0.004, cam, 3);
    // Control: the top band of the frame (the backbox and the room), away
    // from both bats and both buttons.
    let control = Region::rect(W, H, 0, 0, i64::from(W), 60)
        .minus(&bat_me)
        .minus(&btn_me)
        .minus(&btn_other.dilate(4));
    PressRegions {
        bat_me,
        btn_me,
        others: vec![
            (format!("{} bat", names[other]), bat_other),
            (format!("{} button", names[other]), btn_other),
            ("control band".to_string(), control),
        ],
    }
}

/// The pressed side's region changed from `x` to `y` by more than the noise
/// floor (`n0` vs `n1`, the same snapshot rendered twice).
fn moved(
    tag: &str,
    what: &str,
    r: &Region,
    x: &RgbaImage,
    y: &RgbaImage,
    n0: &RgbaImage,
    n1: &RgbaImage,
) -> Option<String> {
    let noise = mean_abs_diff(n0, n1, r);
    let d = mean_abs_diff(x, y, r);
    let n = changed_pixels(x, y, r);
    println!(
        "[kp033_spec] {tag}, {what}: {} px, mean |B-A| {d:.3}/255 ({n} px changed), noise {noise:.3}",
        r.count()
    );
    if r.count() == 0 {
        Some(format!("{tag}: {what} region is empty (not in frame)"))
    } else if !(d > noise && n >= 3) {
        Some(format!(
            "{tag}: {what} did not change (mean |B-A| {d:.3}/255, {n} px; noise floor {noise:.3})"
        ))
    } else {
        None
    }
}

/// The unpressed side's region: identical (`max_level` 0) or within
/// `max_level`/255 per channel.
fn unchanged(
    tag: &str,
    what: &str,
    r: &Region,
    x: &RgbaImage,
    y: &RgbaImage,
    max_level: u8,
) -> Option<String> {
    let n = changed_pixels(x, y, r);
    let m = max_diff(x, y, r);
    println!(
        "[kp033_spec] {tag}, {what}: {} px, {n} changed (max {m}/255, allowed {max_level})",
        r.count()
    );
    if r.count() == 0 {
        Some(format!("{tag}: {what} region is empty (not in frame)"))
    } else if m > max_level {
        Some(format!(
            "{tag}: {what} changed in {n} px by up to {m}/255 (allowed {max_level}/255): only the pressed side may move"
        ))
    } else {
        None
    }
}

/// One flipper press: `side` 0 (left: flipper 0, button `+x`) or 1 (right:
/// flipper 1, button `-x`). Returns the failures.
fn check_press(side: usize) -> Vec<String> {
    let names = ["left", "right"];
    let cam = buttons_camera();
    let a = rest();
    let b = pressed(side, raised(side));
    let rg = press_regions(side, &cam);
    let mut fails = Vec::new();
    for bloom in [true, false] {
        let tag = format!(
            "{} press ({})",
            names[side],
            if bloom { "default" } else { "bloom off" }
        );
        let opts = options(bloom);
        let (img_a, img_a2, img_b) = render_pair(cam, &a, &b, opts);
        // In the one image B: the bat and the button moved...
        fails.extend(moved(
            &tag, "bat", &rg.bat_me, &img_a, &img_b, &img_a, &img_a2,
        ));
        fails.extend(moved(
            &tag, "button", &rg.btn_me, &img_a, &img_b, &img_a, &img_a2,
        ));
        // ...and nothing else did.
        let level = if bloom { 1 } else { 0 };
        for (what, r) in &rg.others {
            fails.extend(unchanged(&tag, what, r, &img_a, &img_b, level));
        }
        // No ramp: a fresh renderer's very first frame of B already shows
        // the press (against a fresh renderer's first frame of A, so the
        // first-frame conditions cancel).
        let (fa, fb) = (first_frame(cam, &a, opts), first_frame(cam, &b, opts));
        let ftag = format!("{tag}, first frame");
        fails.extend(moved(
            &ftag, "button", &rg.btn_me, &fa, &fb, &img_a, &img_a2,
        ));
        fails.extend(moved(&ftag, "bat", &rg.bat_me, &fa, &fb, &img_a, &img_a2));
        for (what, r) in &rg.others {
            fails.extend(unchanged(&ftag, what, r, &fa, &fb, level));
        }
        if bloom {
            save(&img_a, &format!("buttons_{}_A_rest", names[side]));
            save(&img_b, &format!("buttons_{}_B_pressed", names[side]));
            save(&fb, &format!("buttons_{}_B_first_frame", names[side]));
        }
    }
    fails
}

/// REQ-VIEW-005, REQ-CAB-001: a left flipper press (flipper 0 coil
/// energised, bat raised) moves, in the one image B, the left bat and the
/// left flipper button (its region over 4 mm of travel along +x differs from
/// the rest image A by more than the noise floor), while the right bat, the
/// right button and a control band are identical to A (bloom off; within
/// 1/255 with the default bloom); a fresh renderer's first frame of B
/// already shows it (no ramp).
#[test]
fn req_view_005_left_flipper_press_moves_button_in_same_frame() {
    let fails = check_press(0);
    assert!(fails.is_empty(), "left press:\n{}", fails.join("\n"));
}

/// REQ-VIEW-005, REQ-CAB-001: the right flipper press (flipper 1, button
/// travel along −x), as the left one.
#[test]
fn req_view_005_right_flipper_press_moves_button_in_same_frame() {
    let fails = check_press(1);
    assert!(fails.is_empty(), "right press:\n{}", fails.join("\n"));
}

/// The plunger's camera: in front of and to the right of the machine,
/// looking at the plunger rod below the lockdown bar.
fn plunger_camera() -> PbrCamera {
    PbrCamera::look_at(
        [0.55, -0.75, 1.05],
        [0.20, -0.06, 0.78],
        [0.0, 0.0, 1.0],
        40f32.to_radians(),
        W as f32 / H as f32,
        0.05,
        30.0,
    )
}

/// REQ-VIEW-005, REQ-CAB-001: the plunger rod pulls back: with the grey
/// box's `kind = "plunger"` mech slot set 0.05 m back along its launch axis
/// (`dynamic_meshes[i]`, `i` = its `[[mechs]]` index), the region where
/// `cabinet.plunger.rod` can appear (rest to 80 mm along −y) differs from
/// the rest image by more than the noise floor, and an unrelated region
/// (the left half of the frame) is identical (bloom off; within 1/255 with
/// the default bloom).
#[test]
fn req_view_005_plunger_rod_pulls_back() {
    let m = manifest();
    let (i, mech) = m
        .mechs
        .iter()
        .enumerate()
        .find(|(_, d)| d.kind == MechKind::Plunger)
        .expect("the grey box has a kind = \"plunger\" mech");
    let a = rest();
    assert!(
        i < usize::from(a.dynamic_mesh_count),
        "plunger slot {i} not published ({} slots)",
        a.dynamic_mesh_count
    );
    let ang = f64::from(mech.angle_deg.unwrap_or(90.0)).to_radians();
    let dir = [ang.cos(), ang.sin(), 0.0];
    let mut b = a;
    b.dynamic_meshes[i].position_m = dir.map(|v| (v * -0.05) as f32);
    println!(
        "[kp033_spec] plunger mech {} is slot {i}; pulled to {:?}",
        mech.id, b.dynamic_meshes[i].position_m
    );
    let cam = plunger_camera();
    let rod = moving_node_region("cabinet.plunger.rod", [0.0, -1.0, 0.0], 0.080, &cam, 1);
    let unrelated = Region::rect(W, H, 0, 0, i64::from(W / 2), i64::from(H)).minus(&rod.dilate(8));
    assert!(rod.count() > 0, "the plunger rod is not in frame");
    let mut fails = Vec::new();
    for bloom in [true, false] {
        let tag = format!(
            "plunger pull ({})",
            if bloom { "default" } else { "bloom off" }
        );
        let (img_a, img_a2, img_b) = render_pair(cam, &a, &b, options(bloom));
        fails.extend(moved(&tag, "rod", &rod, &img_a, &img_b, &img_a, &img_a2));
        fails.extend(unchanged(
            &tag,
            "left half of the frame",
            &unrelated,
            &img_a,
            &img_b,
            u8::from(bloom),
        ));
        if bloom {
            save(&img_a, "plunger_A_rest");
            save(&img_b, "plunger_B_pulled");
        }
    }
    assert!(fails.is_empty(), "plunger:\n{}", fails.join("\n"));
}
