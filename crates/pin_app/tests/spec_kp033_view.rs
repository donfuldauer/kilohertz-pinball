//! #114 KP-033 spec tests (Independent Tester): the app draws the whole
//! machine, seen through the camera presets (SPEC §7.1 REQ-VIEW-001,
//! REQ-VIEW-004; §7.3 REQ-CAB-001; §7.2 REQ-CAM-001), on a real adapter
//! (gpu-tests; never skips: PIN_REQUIRE_GPU=1, lavapipe in CI).
//!
//! Black-box: the grey box is rendered through the public
//! `TableRenderer` with `TableRenderOptions::default()` and the cameras of
//! `CameraRig` / `CameraRig::static_camera` on its `MachineFrame`; where a
//! cabinet part should appear is computed from the generated `cabinet.glb`
//! of the grey box's cabinet geometry (`classic_standard`, the grey box has
//! no `cabinet.toml`), placed in the room as `spec_kp033_support::placements`
//! documents, and rasterised on the CPU (nearest triangle per pixel, the
//! see-through glass left out). A part's region is its pixels under every
//! allowed placement, eroded by 2 px, so it holds only pixels the part
//! covers and nothing in front of it hides.
//!
//! D30 order: the analytic assertions of each test come first; the images go
//! to `$KP033_IMAGE_DIR` (default `<target dir>/images/kp033_spec/`) for the
//! verifier's visual checklist, and the low-resolution luma snapshots of
//! presets 1, 3 and 10 (`spec_kp033_support/snapshots/`) are compared last.
#![cfg(feature = "gpu-tests")]

mod spec_kp033_support;

use pin_app::orchestrator::{CameraPreset, CameraRig, MachineFrame};
use pin_render::displays::RgbaImage;
use pin_render::pbr::math::PbrCamera;
use spec_kp033_support::*;

/// Largest per-channel distance (0..255) of a region's mean from the clear
/// colour.
fn off_clear(s: &Stats, clear: [u8; 3]) -> f64 {
    (0..3)
        .map(|k| (s.mean[k] - f64::from(clear[k])).abs())
        .fold(0.0, f64::max)
}

/// Fewest pixels a region must have for its statistics to count.
const MIN_REGION_PX: usize = 12;

fn preset_file_name(i: usize, p: CameraPreset) -> String {
    format!(
        "{:02}_{}",
        i + 1,
        p.name().to_lowercase().replace([' ', '-'], "_")
    )
}

/// Every preset in the REQ-CAM-001 order, then Custom and Cabinet.
fn all_presets() -> Vec<CameraPreset> {
    CameraPreset::DESKTOP
        .iter()
        .copied()
        .chain([CameraPreset::Custom, CameraPreset::Cabinet])
        .collect()
}

/// A preset's camera at its defaults for `aspect`: the rig after one
/// second of updates with no ball in play (the following presets rest on
/// the flipper zone).
fn preset_camera(f: &MachineFrame, p: CameraPreset, aspect: f32) -> PbrCamera {
    let mut rig = CameraRig::new(*f, p, aspect);
    for t in 0..=60u64 {
        rig.update(t * 16, &[]);
    }
    rig.camera()
}

/// The machine frame of the grey box, checked against the renderer's own
/// table → room transform (so the cameras and the regions use the room the
/// renderer draws).
fn checked_frame() -> MachineFrame {
    let t = greybox();
    let f = frame_of(&t.visuals);
    let r = renderer(gpu(), &t.visuals, (64, 36));
    let m = r.room_from_table();
    for c in 0..4 {
        for k in 0..4 {
            assert!(
                (m[c][k] - f.room_from_table[c][k]).abs() < 1e-5,
                "MachineFrame::room_from_table {:?} != TableRenderer::room_from_table {m:?}",
                f.room_from_table
            );
        }
    }
    f
}

/// REQ-VIEW-001, REQ-CAB-001: from the player's position (Standard and
/// Standard Low, at 960×540 and 1280×720) the lockdown bar and both side
/// rails are drawn: over each part's region (its CPU-rasterised pixels under
/// every allowed cabinet placement, nearer cabinet parts in front removed,
/// shrunk by 2 px) the mean colour is at least 8/255 away from the room's
/// clear colour on some channel, and the region is not one flat colour.
/// Beyond the brief (behind a missing part the room is not the clear colour
/// either), the part's mean also differs by at least 8/255 on some channel
/// from the pixels within 8 px of it that no cabinet part can cover, where
/// there are at least `MIN_REGION_PX` of them (the rails; the bar is framed
/// by cabinet parts).
#[test]
fn req_view_001_req_cab_001_player_view_lockdown_bar_and_side_rails() {
    let ctx = gpu();
    let t = greybox();
    let f = checked_frame();
    let cab = Cabinet::default_cabinet();
    let moves = placements(&f, cab, &default_geometry());
    let clear = clear_colour(ctx, &t.visuals);
    println!("[kp033_spec] clear colour {clear:?}, placements {moves:?}");
    let parts = [
        "cabinet.lockdown_bar",
        "cabinet.rail.left",
        "cabinet.rail.right",
    ];
    let mut failures = Vec::new();
    for size in [(960u32, 540u32), (1280, 720)] {
        let mut r = renderer(ctx, &t.visuals, size);
        for preset in [CameraPreset::Standard, CameraPreset::StandardLow] {
            let cam = CameraRig::static_camera(&f, preset, size.0 as f32 / size.1 as f32);
            let img = render_settled(ctx, &mut r, cam, &t.snap);
            let cabinet_px = possible_region(cab, &moves, &cam, size.0, size.1, &|_| true);
            for part in parts {
                let region = stable_region(
                    cab,
                    &moves,
                    &cam,
                    size.0,
                    size.1,
                    2,
                    &|n| n == part,
                    &|_| true,
                );
                let s = stats(&img, &region);
                let d = off_clear(&s, clear);
                println!(
                    "[kp033_spec] {} {}x{} {part}: {} px, mean {:?}, {d:.1}/255 from clear, luma sd {:.4}, {} colours",
                    preset.name(),
                    size.0,
                    size.1,
                    s.n,
                    s.mean.map(|v| v.round()),
                    s.luma_sd,
                    s.distinct
                );
                if s.n < MIN_REGION_PX {
                    failures.push(format!(
                        "{} {}x{} {part}: only {} visible px (the camera does not show the part)",
                        preset.name(),
                        size.0,
                        size.1,
                        s.n
                    ));
                    continue;
                }
                if d < 8.0 {
                    failures.push(format!(
                        "{} {}x{} {part}: region mean {:?} is within {d:.1}/255 of the clear colour {clear:?}",
                        preset.name(),
                        size.0,
                        size.1,
                        s.mean
                    ));
                }
                if !(s.luma_sd > 0.0 || s.distinct >= 2) {
                    failures.push(format!(
                        "{} {}x{} {part}: region is one flat colour {:?}",
                        preset.name(),
                        size.0,
                        size.1,
                        s.mean
                    ));
                }
                // Beyond the brief (the room behind a missing part is not
                // the clear colour either): the part stands out from what
                // shows right beside it where no cabinet part can be, so a
                // frame without the part (room or playfield continuing
                // through its pixels) fails.
                let part_px = possible_region(cab, &moves, &cam, size.0, size.1, &|n| n == part);
                let band = part_px.dilate(8).minus(&cabinet_px.dilate(2));
                let b = stats(&img, &band);
                let contrast = (0..3)
                    .map(|k| (s.mean[k] - b.mean[k]).abs())
                    .fold(0.0, f64::max);
                println!(
                    "[kp033_spec]   beside {part}: {} px, mean {:?}, contrast {contrast:.1}/255",
                    b.n,
                    b.mean.map(|v| v.round())
                );
                if b.n >= MIN_REGION_PX && contrast < 8.0 {
                    failures.push(format!(
                        "{} {}x{} {part}: region mean {:?} is within {contrast:.1}/255 of the pixels beside it {:?} (the part does not stand out)",
                        preset.name(),
                        size.0,
                        size.1,
                        s.mean,
                        b.mean
                    ));
                }
            }
            save(
                &img,
                &format!(
                    "player_{}_{}x{}",
                    preset_file_name(
                        CameraPreset::DESKTOP
                            .iter()
                            .position(|p| *p == preset)
                            .unwrap_or(0),
                        preset
                    ),
                    size.0,
                    size.1
                ),
            );
        }
    }
    assert!(failures.is_empty(), "player view:\n{}", failures.join("\n"));
}

/// The floor pixels next to a leg: floor points (z = 0) within 0.25 m of
/// the leg's foot, projected, that no cabinet part covers under any
/// placement (3 px clear of every part).
fn floor_beside(
    cab: &Cabinet,
    moves: &[Placement],
    leg: &str,
    cam: &PbrCamera,
    w: u32,
    h: u32,
    cabinet_px: &Region,
) -> Region {
    let (lo, hi) = cab.node(leg).bounds();
    let c = [0.5 * (lo[0] + hi[0]), 0.5 * (lo[1] + hi[1])];
    let mut r = Region::empty(w, h);
    for m in moves.iter().map(|p| p.legs) {
        for i in -25..=25 {
            for j in -25..=25 {
                let p = [
                    c[0] + m[0] + f64::from(i) * 0.01,
                    c[1] + m[1] + f64::from(j) * 0.01,
                    0.0,
                ];
                if let Some(q) = pixel(cam, p, w, h) {
                    let (x, y) = (q[0].floor(), q[1].floor());
                    if x >= 0.0 && y >= 0.0 && x < f64::from(w) && y < f64::from(h) {
                        r.mask[(y as u32 * w + x as u32) as usize] = true;
                    }
                }
            }
        }
    }
    r.minus(&cabinet_px.dilate(3))
}

/// REQ-VIEW-001 (far view): in Full Machine (960×540) each of the four legs
/// (shaft, bracket and leveler) is lit, not black: its region's mean luma
/// (linear light) is above 0.03 (a black void reads about 0), above the
/// clear colour's and above the floor's right beside it, each by the margin
/// [`LEG_MARGIN`].
#[test]
fn req_view_001_far_view_legs_lit() {
    let ctx = gpu();
    let t = greybox();
    let f = checked_frame();
    let cab = Cabinet::default_cabinet();
    let moves = placements(&f, cab, &default_geometry());
    let clear = clear_colour(ctx, &t.visuals);
    let clear_luma = luma(&clear);
    let (w, h) = (960u32, 540u32);
    let mut r = renderer(ctx, &t.visuals, (w, h));
    let cam = CameraRig::static_camera(&f, CameraPreset::FullMachine, w as f32 / h as f32);
    let img = render_settled(ctx, &mut r, cam, &t.snap);
    let cabinet_px = possible_region(cab, &moves, &cam, w, h, &|_| true);
    let mut failures = Vec::new();
    for leg in ["front_left", "front_right", "rear_left", "rear_right"] {
        let prefix = format!("cabinet.leg.{leg}");
        let region = stable_region(
            cab,
            &moves,
            &cam,
            w,
            h,
            2,
            &|n| n.starts_with(&prefix),
            &|_| true,
        );
        let floor = floor_beside(cab, &moves, &prefix, &cam, w, h, &cabinet_px);
        let (s, fl) = (stats(&img, &region), stats(&img, &floor));
        println!(
            "[kp033_spec] leg {leg}: {} px luma {:.4} (sd {:.4}); floor beside: {} px luma {:.4}; clear luma {clear_luma:.4}",
            s.n, s.luma, s.luma_sd, fl.n, fl.luma
        );
        if s.n < MIN_REGION_PX || fl.n < MIN_REGION_PX {
            failures.push(format!(
                "leg {leg}: region {} px, floor {} px: too small to judge",
                s.n, fl.n
            ));
            continue;
        }
        if s.luma <= 0.03 {
            failures.push(format!("leg {leg}: luma {:.4} <= 0.03 (black)", s.luma));
        }
        if s.luma <= clear_luma + LEG_MARGIN {
            failures.push(format!(
                "leg {leg}: luma {:.4} not above the clear colour's {clear_luma:.4} + {LEG_MARGIN}",
                s.luma
            ));
        }
        if s.luma <= fl.luma + LEG_MARGIN {
            failures.push(format!(
                "leg {leg}: luma {:.4} not above the floor beside it ({:.4}) + {LEG_MARGIN}",
                s.luma, fl.luma
            ));
        }
    }
    save(&img, "far_view_full_machine_legs");
    assert!(failures.is_empty(), "far view:\n{}", failures.join("\n"));
}

/// The margin (linear luma) by which a lit leg must exceed the clear colour
/// and the floor beside it: 0.01, about three 8-bit sRGB steps at the
/// floor's mid-grey luma (one step there is about 0.0035 linear), so 8-bit
/// rounding and MSAA edge mixing cannot produce it, while a leg drawn black
/// or left out (floor or void showing through) cannot reach it.
const LEG_MARGIN: f64 = 0.01;

/// The pixels of an image equal to `c`.
fn count_colour(img: &RgbaImage, r: &Region, c: [u8; 3]) -> usize {
    r.pixels()
        .filter(|&(x, y)| img.pixel(x, y)[..3] == c)
        .count()
}

/// Whether the floor (z = 0, within 5 m of the machine) projects into the
/// frame of `cam`.
fn floor_in_frame(cam: &PbrCamera, w: u32, h: u32) -> bool {
    (-50..=50).any(|i| {
        (-40..=60).any(|j| {
            pixel(cam, [f64::from(i) * 0.1, f64::from(j) * 0.1, 0.0], w, h).is_some_and(|q| {
                q[0] >= 0.0 && q[1] >= 0.0 && q[0] < f64::from(w) && q[1] < f64::from(h)
            })
        })
    })
}

/// Analytic checks of one preset image (REQ-VIEW-004, REQ-CAM-001,
/// REQ-VIEW-001); returns the failures.
#[allow(clippy::too_many_arguments)]
fn check_preset(
    img: &RgbaImage,
    i: usize,
    p: CameraPreset,
    cam: &PbrCamera,
    clear: [u8; 3],
    cab: &Cabinet,
    moves: &[Placement],
) -> Vec<String> {
    let (w, h) = (img.width, img.height);
    let name = preset_file_name(i, p);
    let mut fails = Vec::new();
    // Every pixel opaque (an 8-bit readback cannot hold a NaN; a non-finite
    // HDR value would surface as pure black, counted below).
    let not_opaque = img.pixels.chunks(4).filter(|q| q[3] != 255).count();
    if not_opaque > 0 {
        fails.push(format!("{name}: {not_opaque} pixels with alpha != 255"));
    }
    // The four 8×8 corners and the image are not all clear colour.
    for (cx, cy) in [(0, 0), (w - 8, 0), (0, h - 8), (w - 8, h - 8)] {
        let corner = Region::rect(
            w,
            h,
            i64::from(cx),
            i64::from(cy),
            i64::from(cx) + 8,
            i64::from(cy) + 8,
        );
        if count_colour(img, &corner, clear) == corner.count() {
            fails.push(format!(
                "{name}: the 8x8 corner at ({cx}, {cy}) is all clear colour"
            ));
        }
    }
    let all = whole(w, h);
    let clear_px = count_colour(img, &all, clear);
    if clear_px == all.count() {
        fails.push(format!("{name}: the whole image is the clear colour"));
    }
    // The backbox where the preset keeps it in frame.
    let keeps_backbox = matches!(
        p,
        CameraPreset::Standard
            | CameraPreset::StandardLow
            | CameraPreset::FullMachine
            | CameraPreset::LeftThreeQuarter
            | CameraPreset::RightThreeQuarter
            | CameraPreset::BackboxShowcase
    );
    if keeps_backbox {
        let bb = stable_region(
            cab,
            moves,
            cam,
            w,
            h,
            2,
            &|n| n.starts_with("cabinet.backbox."),
            &|_| true,
        );
        let s = stats(img, &bb);
        let d = off_clear(&s, clear);
        println!(
            "[kp033_spec] {name}: backbox {} px, mean {:?}, {d:.1}/255 from clear",
            s.n,
            s.mean.map(|v| v.round())
        );
        if s.n < MIN_REGION_PX {
            fails.push(format!("{name}: the backbox covers only {} px", s.n));
        } else if d < 8.0 {
            fails.push(format!(
                "{name}: the backbox region {:?} is within {d:.1}/255 of the clear colour",
                s.mean
            ));
        }
    }
    // No black void where the floor is in frame.
    let black = count_colour(img, &all, [0, 0, 0]);
    let frac = black as f64 / all.count() as f64;
    let floor = floor_in_frame(cam, w, h);
    println!(
        "[kp033_spec] {name}: {:.2} % clear, {:.3} % pure black, floor in frame: {floor}",
        100.0 * clear_px as f64 / all.count() as f64,
        100.0 * frac
    );
    if floor && frac > 0.01 {
        fails.push(format!(
            "{name}: {:.2} % of the pixels are pure black (> 1 %)",
            100.0 * frac
        ));
    }
    fails
}

/// REQ-VIEW-004, REQ-CAM-001, REQ-VIEW-001: every preset (the twelve
/// desktop presets, Custom and Cabinet at their defaults) renders the grey
/// box at 16:9 (960×540) with every pixel opaque, no 8×8 corner and not the
/// image all clear colour, the backbox drawn in presets 1, 2, 3, 10, 11 and
/// 12, and at most 1 % pure black pixels wherever the floor is in frame.
/// Writes `<NN>_<preset>.png` for the visual checklist after the checks.
#[test]
fn req_view_004_req_cam_001_every_preset_draws_the_machine() {
    let ctx = gpu();
    let t = greybox();
    let f = checked_frame();
    let cab = Cabinet::default_cabinet();
    let moves = placements(&f, cab, &default_geometry());
    let clear = clear_colour(ctx, &t.visuals);
    let (w, h) = (960u32, 540u32);
    let mut r = renderer(ctx, &t.visuals, (w, h));
    let mut failures = Vec::new();
    let mut images = Vec::new();
    for (i, p) in all_presets().into_iter().enumerate() {
        let cam = preset_camera(&f, p, w as f32 / h as f32);
        let img = render_settled(ctx, &mut r, cam, &t.snap);
        failures.extend(check_preset(&img, i, p, &cam, clear, cab, &moves));
        images.push((preset_file_name(i, p), img));
    }
    // D30: the images only after the analytic checks ran (all are written,
    // so a failing preset can be inspected too).
    for (name, img) in &images {
        save(img, name);
    }
    assert!(failures.is_empty(), "presets:\n{}", failures.join("\n"));
}

// ---------------------------------------------------------------------------
// D30 (b): low-resolution luma snapshots of presets 1, 3 and 10
// ---------------------------------------------------------------------------

/// Snapshot size (luma, 8 bits).
const SNAP_W: u32 = 96;
const SNAP_H: u32 = 54;
/// Mean absolute difference allowed against the stored snapshot on
/// lavapipe (the backend they were stored on), 0..255.
const SNAP_TOL_LAVAPIPE: f64 = 3.0;
/// Mean absolute difference allowed on other backends (WARP, Metal on
/// `main`): rasterisers differ at silhouettes and in the last bits of the
/// shading; docs/DECISIONS.md "#114 KP-033 (tester) — Preset luma
/// snapshots".
const SNAP_TOL_OTHER: f64 = 8.0;

/// `img` (960×540) as a 96×54 luma image: Rec. 709 weights on the 8-bit
/// sRGB values, averaged over each 10×10 block, rounded.
fn luma_snapshot(img: &RgbaImage) -> Vec<u8> {
    let (bx, by) = (img.width / SNAP_W, img.height / SNAP_H);
    let mut out = Vec::with_capacity((SNAP_W * SNAP_H) as usize);
    for y in 0..SNAP_H {
        for x in 0..SNAP_W {
            let mut acc = 0.0f64;
            for yy in 0..by {
                for xx in 0..bx {
                    let p = img.pixel(x * bx + xx, y * by + yy);
                    acc += 0.2126 * f64::from(p[0])
                        + 0.7152 * f64::from(p[1])
                        + 0.0722 * f64::from(p[2]);
                }
            }
            out.push((acc / f64::from(bx * by)).round().clamp(0.0, 255.0) as u8);
        }
    }
    out
}

fn snapshot_path(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/spec_kp033_support/snapshots")
        .join(format!("{name}.pgm"))
}

/// Binary PGM (P5) of a luma snapshot.
fn to_pgm(px: &[u8]) -> Vec<u8> {
    let mut v = format!("P5\n{SNAP_W} {SNAP_H}\n255\n").into_bytes();
    v.extend_from_slice(px);
    v
}

fn from_pgm(bytes: &[u8]) -> Vec<u8> {
    let header = format!("P5\n{SNAP_W} {SNAP_H}\n255\n");
    assert!(
        bytes.starts_with(header.as_bytes()),
        "snapshot header is not {header:?}"
    );
    bytes[header.len()..].to_vec()
}

/// D30 (b) regression snapshots of presets 1 (Standard), 3 (Full Machine)
/// and 10 (Left Three-Quarter) on the grey box (REQ-VIEW-001,
/// REQ-CAM-001): the analytic preset checks run first on the same images;
/// then each 96×54 luma reduction is within a mean absolute difference of
/// 3/255 of the committed one (lavapipe; 8/255 on other backends).
/// Regenerate on lavapipe with `KP033_BLESS=1` (see
/// `spec_kp033_support/snapshots/README.md`).
#[test]
fn req_view_001_req_cam_001_preset_luma_snapshots() {
    let ctx = gpu();
    let t = greybox();
    let f = checked_frame();
    let cab = Cabinet::default_cabinet();
    let moves = placements(&f, cab, &default_geometry());
    let clear = clear_colour(ctx, &t.visuals);
    let (w, h) = (960u32, 540u32);
    let mut r = renderer(ctx, &t.visuals, (w, h));
    let presets = [
        (0usize, CameraPreset::Standard),
        (2, CameraPreset::FullMachine),
        (9, CameraPreset::LeftThreeQuarter),
    ];
    let mut shots = Vec::new();
    let mut failures = Vec::new();
    for (i, p) in presets {
        let cam = preset_camera(&f, p, w as f32 / h as f32);
        let img = render_settled(ctx, &mut r, cam, &t.snap);
        failures.extend(check_preset(&img, i, p, &cam, clear, cab, &moves));
        shots.push((preset_file_name(i, p), luma_snapshot(&img)));
    }
    // (a) before (b): no snapshot is compared or stored while an analytic
    // check fails.
    assert!(
        failures.is_empty(),
        "analytic checks before the snapshots:\n{}",
        failures.join("\n")
    );
    let bless = std::env::var_os("KP033_BLESS").is_some();
    let info = ctx.adapter_info();
    let lavapipe = info.name.to_lowercase().contains("llvmpipe");
    for (name, px) in shots {
        let path = snapshot_path(&name);
        if bless {
            assert!(
                lavapipe,
                "bless the snapshots on lavapipe (adapter is {})",
                info.name
            );
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, to_pgm(&px)).unwrap();
            println!("[kp033_spec] blessed {}", path.display());
            continue;
        }
        let want = from_pgm(&std::fs::read(&path).unwrap_or_else(|e| {
            panic!(
                "snapshot {} missing ({e}); run once on lavapipe with KP033_BLESS=1",
                path.display()
            )
        }));
        assert_eq!(want.len(), px.len(), "snapshot {name}: size changed");
        let mean = px
            .iter()
            .zip(&want)
            .map(|(a, b)| f64::from(a.abs_diff(*b)))
            .sum::<f64>()
            / px.len() as f64;
        let tol = if lavapipe {
            SNAP_TOL_LAVAPIPE
        } else {
            SNAP_TOL_OTHER
        };
        println!(
            "[kp033_spec] snapshot {name} on {}: mean |diff| {mean:.3}/255 (max {tol})",
            info.name
        );
        assert!(
            mean <= tol,
            "snapshot {name} on {}: mean abs diff {mean:.3}/255 > {tol}/255",
            info.name
        );
    }
}
