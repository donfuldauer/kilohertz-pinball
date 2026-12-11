//! #114 KP-033 spec tests (Independent Tester): cabinet art and glTF
//! base-colour textures are drawn (SPEC §7.3 REQ-CAB-002, REQ-CAB-001; §7.1
//! REQ-VIS-003), on a real adapter (gpu-tests; never skips:
//! PIN_REQUIRE_GPU=1, lavapipe in CI).
//!
//! * The left side art: in Left Three-Quarter, the outer (−x) face of
//!   `cabinet.body.side_left` is not one flat colour. Lighting alone makes a
//!   smooth gradient over a flat-coloured panel, so the statistic is the
//!   luma left after removing the best-fit quadratic surface in pixel
//!   coordinates (the art's detail), compared with a threshold derived from
//!   the placeholder kit image's own non-uniformity.
//! * Base-colour textures: the grey box's generated `playfield.glb` is
//!   patched so its floor uses the `playfield_art` material (white factor,
//!   planar UVs) with a 2×2 checker image; under the table's lighting, with
//!   the post chain neutral (linear, no bloom, no blur, no AA), each
//!   quadrant's radiance relative to the same scene with the image removed
//!   is the quadrant's decoded albedo (sRGB → linear, relative to the white
//!   factor) within 3 %.
#![cfg(feature = "gpu-tests")]

mod spec_kp033_support;

use pin_app::orchestrator::{CameraPreset, CameraRig, TableRenderOptions};
use pin_render::displays::RgbaImage;
use pin_render::post::PostConfig;
use spec_kp033_support::glb::{Glb, Json};
use spec_kp033_support::*;
use std::path::Path;

/// Least-squares fit of `z = a·x² + b·y² + c·xy + d·x + e·y + f` over the
/// region's pixels (luma in linear light); returns the residual standard
/// deviation.
fn detrended_sd(img: &RgbaImage, r: &Region) -> f64 {
    let pts: Vec<(f64, f64, f64)> = r
        .pixels()
        .map(|(x, y)| (f64::from(x), f64::from(y), luma(&img.pixel(x, y))))
        .collect();
    residual_sd(&pts)
}

/// Residual standard deviation of the quadratic-surface fit of `pts`
/// (`x`, `y`, value), coordinates normalised to their extent.
fn residual_sd(pts: &[(f64, f64, f64)]) -> f64 {
    let n = pts.len();
    assert!(n >= 6, "too few points ({n}) for a surface fit");
    let (mut x0, mut x1, mut y0, mut y1) = (
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
    );
    for p in pts {
        x0 = x0.min(p.0);
        x1 = x1.max(p.0);
        y0 = y0.min(p.1);
        y1 = y1.max(p.1);
    }
    let sx = (x1 - x0).max(1.0);
    let sy = (y1 - y0).max(1.0);
    let basis = |x: f64, y: f64| {
        let (u, v) = ((x - x0) / sx, (y - y0) / sy);
        [u * u, v * v, u * v, u, v, 1.0]
    };
    // Normal equations (6×6), solved by Gaussian elimination with pivoting.
    let mut a = [[0.0f64; 7]; 6];
    for &(x, y, z) in pts {
        let b = basis(x, y);
        for i in 0..6 {
            for j in 0..6 {
                a[i][j] += b[i] * b[j];
            }
            a[i][6] += b[i] * z;
        }
    }
    for c in 0..6 {
        let p = (c..6)
            .max_by(|&i, &j| a[i][c].abs().total_cmp(&a[j][c].abs()))
            .unwrap();
        a.swap(c, p);
        if a[c][c].abs() < 1e-12 {
            continue;
        }
        for r in 0..6 {
            if r != c {
                let k = a[r][c] / a[c][c];
                let pivot = a[c];
                for (x, p) in a[r].iter_mut().zip(pivot).skip(c) {
                    *x -= k * p;
                }
            }
        }
    }
    let coef: Vec<f64> = (0..6)
        .map(|i| {
            if a[i][i].abs() < 1e-12 {
                0.0
            } else {
                a[i][6] / a[i][i]
            }
        })
        .collect();
    let var = pts
        .iter()
        .map(|&(x, y, z)| {
            let b = basis(x, y);
            let f: f64 = (0..6).map(|i| coef[i] * b[i]).sum();
            (z - f) * (z - f)
        })
        .sum::<f64>()
        / n as f64;
    var.sqrt()
}

/// The kit image's own detail: the residual standard deviation of its luma
/// (linear light) after the same quadratic-surface fit.
fn kit_detail(path: &Path) -> (f64, u32, u32) {
    let img = image::open(path)
        .unwrap_or_else(|e| panic!("open {}: {e}", path.display()))
        .to_rgba8();
    let (w, h) = img.dimensions();
    let pts: Vec<(f64, f64, f64)> = img
        .enumerate_pixels()
        .map(|(x, y, p)| (f64::from(x), f64::from(y), luma(&p.0)))
        .collect();
    (residual_sd(&pts), w, h)
}

/// Floor of the art threshold (linear luma): four times the residual a flat
/// 8-bit sRGB gradient leaves after the fit (rounding, at most about
/// 0.001 at the panel's luma).
const ART_SD_FLOOR: f64 = 0.004;
/// Fraction of the kit image's detail that must survive on screen: the
/// panel is seen at a slant and lit by a soft key light, the ACES curve
/// compresses contrast at most about threefold over the mid-tones, and the
/// minification averages away detail finer than a pixel; a tenth stays
/// well clear of all three while a flat panel (detail ≈ 0) cannot reach it.
const ART_SD_FRACTION: f64 = 0.1;

/// REQ-CAB-002, REQ-CAB-001 (cabinet art): in Left Three-Quarter (960×540)
/// the outer face of the left side panel shows the side art, not one flat
/// colour: the residual luma standard deviation of its region (CPU-rasterised
/// −x-facing triangles of `cabinet.body.side_left` under every allowed
/// placement, shrunk by 2 px) after the quadratic lighting fit is at least
/// `max(ART_SD_FLOOR, ART_SD_FRACTION × the kit image's)`.
#[test]
fn req_cab_002_left_side_art_is_not_flat() {
    let ctx = gpu();
    let t = greybox();
    let f = frame_of(&t.visuals);
    let cab = Cabinet::default_cabinet();
    let moves = placements(&f, cab, &default_geometry());
    let (w, h) = (960u32, 540u32);
    let mut r = renderer(ctx, &t.visuals, (w, h));
    let cam = CameraRig::static_camera(&f, CameraPreset::LeftThreeQuarter, w as f32 / h as f32);
    let img = render_settled(ctx, &mut r, cam, &t.snap);
    save(&img, "art_left_three_quarter");
    let face = stable_region(
        cab,
        &moves,
        &cam,
        w,
        h,
        2,
        &|n| n == "cabinet.body.side_left",
        &|nrm| nrm[0] < -0.9,
    );
    let (kit, kw, kh) = kit_detail(&greybox_bundle().join("art/cabinet/side_left.png"));
    let threshold = ART_SD_FLOOR.max(ART_SD_FRACTION * kit);
    let s = stats(&img, &face);
    assert!(
        s.n >= 200,
        "the left side panel's outer face covers only {} px in Left Three-Quarter",
        s.n
    );
    let sd = detrended_sd(&img, &face);
    println!(
        "[kp033_spec] side_left face: {} px, mean {:?}, luma sd {:.4}, residual sd {sd:.4}; kit {kw}x{kh} residual sd {kit:.4}; threshold {threshold:.4}",
        s.n,
        s.mean.map(|v| v.round()),
        s.luma_sd
    );
    assert!(
        sd >= threshold,
        "the left side panel looks flat: residual luma sd {sd:.4} < {threshold:.4} (kit image detail {kit:.4})"
    );
}

// ---------------------------------------------------------------------------
// Base-colour textures
// ---------------------------------------------------------------------------

/// The checker's four quadrant colours (sRGB): top-left, top-right,
/// bottom-left, bottom-right of the image (glTF UV, v down).
const CHECKER: [[u8; 3]; 4] = [
    [255, 255, 255],
    [188, 188, 188],
    [255, 128, 64],
    [128, 200, 255],
];
/// Checker edge length (texels); each quadrant is one flat 32×32 block, so
/// bilinear filtering is exact inside it.
const CHECKER_PX: u32 = 64;

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let p = e.path();
        let q = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&p, &q);
        } else {
            std::fs::copy(&p, &q).unwrap();
        }
    }
}

/// Which variant of the patched floor material.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Floor {
    /// `playfield_art` with the checker image, white factor.
    Checker,
    /// `playfield_art` with its image removed, white factor.
    White,
    /// `playfield_art` with its image removed, black factor: everything
    /// that does not scale with the floor's albedo (specular, clear coat,
    /// the glass over it).
    Black,
}

/// A copy of the grey-box bundle whose floor uses `playfield_art` in
/// variant `v`.
fn patched_bundle(v: Floor) -> std::path::PathBuf {
    let dir = scratch(&format!("texture_{v:?}"));
    copy_dir(greybox_bundle(), &dir);
    let mut g = Glb::parse(&std::fs::read(dir.join("playfield.glb")).unwrap());
    let art = g
        .material_index("playfield_art")
        .expect("playfield.glb has playfield_art");
    let floor = g
        .node_mesh("floor")
        .expect("playfield.glb has a floor node");
    let uri = g
        .base_color_uri(art)
        .expect("playfield_art has a base colour image");
    g.set_mesh_material(floor, art);
    let pbr = g.pbr_mut(art);
    let factor = if v == Floor::Black { 0.0 } else { 1.0 };
    pbr.set(
        "baseColorFactor",
        Json::Arr(vec![
            Json::num(factor),
            Json::num(factor),
            Json::num(factor),
            Json::num(1.0),
        ]),
    );
    if v != Floor::Checker {
        pbr.remove("baseColorTexture");
    }
    std::fs::write(dir.join("playfield.glb"), g.to_bytes()).unwrap();
    let mut img = image::RgbaImage::new(CHECKER_PX, CHECKER_PX);
    for (x, y, p) in img.enumerate_pixels_mut() {
        let q = usize::from(x >= CHECKER_PX / 2) + 2 * usize::from(y >= CHECKER_PX / 2);
        let c = CHECKER[q];
        *p = image::Rgba([c[0], c[1], c[2], 255]);
    }
    img.save(dir.join(&uri)).unwrap();
    dir
}

/// Affine fit `uv = A · (x, y, 1)` of the floor mesh's UVs over its table
/// positions; returns the inverse map `uv → (x, y)` and the largest fit
/// residual (UV units).
fn floor_uv_map(t: &Table) -> (impl Fn(f64, f64) -> [f64; 2], f64) {
    let floor = t
        .checked
        .scene
        .meshes
        .iter()
        .find(|m| m.name == "floor")
        .expect("floor mesh");
    assert_eq!(
        floor.uvs.len(),
        floor.positions.len(),
        "the floor has TEXCOORD_0"
    );
    let pts: Vec<([f64; 3], [f64; 2])> = floor
        .positions
        .iter()
        .zip(&floor.uvs)
        .map(|(p, uv)| {
            (
                apply_point(&floor.transform, p.map(f64::from)),
                uv.map(f64::from),
            )
        })
        .collect();
    // Normal equations for each of u and v against (x, y, 1).
    let solve = |k: usize| {
        let mut a = [[0.0f64; 4]; 3];
        for (p, uv) in &pts {
            let b = [p[0], p[1], 1.0];
            for i in 0..3 {
                for j in 0..3 {
                    a[i][j] += b[i] * b[j];
                }
                a[i][3] += b[i] * uv[k];
            }
        }
        for c in 0..3 {
            let p = (c..3)
                .max_by(|&i, &j| a[i][c].abs().total_cmp(&a[j][c].abs()))
                .unwrap();
            a.swap(c, p);
            for r in 0..3 {
                if r != c {
                    let f = a[r][c] / a[c][c];
                    let pivot = a[c];
                    for (x, p) in a[r].iter_mut().zip(pivot).skip(c) {
                        *x -= f * p;
                    }
                }
            }
        }
        [a[0][3] / a[0][0], a[1][3] / a[1][1], a[2][3] / a[2][2]]
    };
    let (cu, cv) = (solve(0), solve(1));
    let resid = pts
        .iter()
        .map(|(p, uv)| {
            let u = cu[0] * p[0] + cu[1] * p[1] + cu[2];
            let v = cv[0] * p[0] + cv[1] * p[1] + cv[2];
            (u - uv[0]).abs().max((v - uv[1]).abs())
        })
        .fold(0.0, f64::max);
    let det = cu[0] * cv[1] - cu[1] * cv[0];
    assert!(det.abs() > 1e-9, "degenerate floor UVs");
    let inv = move |u: f64, v: f64| {
        let (du, dv) = (u - cu[2], v - cv[2]);
        [
            (cv[1] * du - cu[1] * dv) / det,
            (-cv[0] * du + cu[0] * dv) / det,
        ]
    };
    (inv, resid)
}

/// REQ-VIS-003 (glTF base-colour textures): the floor of the grey box with
/// a 2×2 checker `base_color_image` (white factor, planar UVs) under the
/// table's lighting (post chain neutral, exposure 0.5, so the 8-bit output
/// is linear radiance in sRGB encoding): over each quadrant's region (floor
/// pixels within ±0.1 UV of the quadrant centre that the floor's albedo
/// lights), the textured radiance relative to the image-removed render is
/// the quadrant's decoded albedo within 3 % per channel. Both radiances are
/// taken less the part that does not scale with the albedo (specular,
/// clear coat, the glass's reflection: the render with a black factor),
/// `Σ(T − K) / Σ(U − K)`; the plain ratio `ΣT / ΣU` of the brief cannot
/// equal the albedo while that part is present (docs/DECISIONS.md "#114
/// KP-033 (tester) — Texture ratio less the albedo-independent radiance"),
/// and is printed for reference.
#[test]
fn req_vis_003_gltf_base_colour_texture_on_floor() {
    let ctx = gpu();
    let tables: Vec<(Floor, Table)> = [Floor::Checker, Floor::White, Floor::Black]
        .into_iter()
        .map(|v| (v, load_table(&patched_bundle(v))))
        .collect();
    for (v, t) in &tables {
        assert!(
            t.visuals
                .warnings
                .iter()
                .all(|w| !w.contains("playfield.png")),
            "{v:?}: warnings {:?}",
            t.visuals.warnings
        );
    }
    let (w, h) = (960u32, 540u32);
    let mut post = PostConfig::neutral();
    post.exposure = 0.5;
    let opts = TableRenderOptions {
        post,
        ..TableRenderOptions::default()
    };
    let mut imgs = Vec::new();
    let mut cam = None;
    for (v, t) in &tables {
        let mut snap = t.snap;
        snap.ball_count = 0;
        let mut r = renderer_with(ctx, &t.visuals, (w, h), opts);
        let _ = r.render_to_image(ctx, &[], &snap).unwrap();
        let img = r.render_to_image(ctx, &[], &snap).unwrap();
        cam.get_or_insert(*r.camera());
        save(&img, &format!("texture_floor_{v:?}"));
        imgs.push(img);
    }
    let cam = cam.unwrap();
    let (tex, white, black) = (&imgs[0], &imgs[1], &imgs[2]);
    let (uv_to_xy, resid) = floor_uv_map(&tables[0].1);
    println!("[kp033_spec] floor UV affine fit residual {resid:.2e}");
    assert!(
        resid < 1e-3,
        "the floor's UVs are not planar (residual {resid})"
    );
    let lin = |p: [u8; 4]| {
        [
            srgb_to_linear(p[0]),
            srgb_to_linear(p[1]),
            srgb_to_linear(p[2]),
        ]
    };
    let mut fails = Vec::new();
    for (q, colour) in CHECKER.iter().enumerate() {
        let (uc, vc) = (0.25 + 0.5 * (q % 2) as f64, 0.25 + 0.5 * (q / 2) as f64);
        let mut region = Region::empty(w, h);
        for i in -20..=20 {
            for j in -20..=20 {
                let xy = uv_to_xy(uc + f64::from(i) * 0.005, vc + f64::from(j) * 0.005);
                if let Some(px) = pixel(&cam, [xy[0], xy[1], 0.0], w, h) {
                    let (x, y) = (px[0].floor(), px[1].floor());
                    if x >= 0.0 && y >= 0.0 && x < f64::from(w) && y < f64::from(h) {
                        region.mask[(y as u32 * w + x as u32) as usize] = true;
                    }
                }
            }
        }
        // Keep floor pixels the albedo lights (the white render at least
        // 0.03 above the black one per channel) that the white render does
        // not clip.
        let mut keep = Region::empty(w, h);
        for (x, y) in region.pixels() {
            let (u, k) = (lin(white.pixel(x, y)), lin(black.pixel(x, y)));
            if (0..3).all(|c| u[c] - k[c] >= 0.03 && u[c] <= 0.95) {
                keep.mask[(y * w + x) as usize] = true;
            }
        }
        let n = keep.count();
        let (mut st, mut su, mut sk) = ([0.0f64; 3], [0.0f64; 3], [0.0f64; 3]);
        for (x, y) in keep.pixels() {
            let (a, b, k) = (
                lin(tex.pixel(x, y)),
                lin(white.pixel(x, y)),
                lin(black.pixel(x, y)),
            );
            for c in 0..3 {
                st[c] += a[c];
                su[c] += b[c];
                sk[c] += k[c];
            }
        }
        let want = colour.map(srgb_to_linear);
        let ratio: [f64; 3] = std::array::from_fn(|c| (st[c] - sk[c]) / (su[c] - sk[c]).max(1e-12));
        let plain: [f64; 3] = std::array::from_fn(|c| st[c] / su[c].max(1e-12));
        let nn = n.max(1) as f64;
        let r4 = |v: [f64; 3]| v.map(|x| (x * 1e4).round() / 1e4);
        println!(
            "[kp033_spec] quadrant {q} {colour:?}: {n} of {} px; mean T {:?} U {:?} K {:?}; (T-K)/(U-K) {:?}, T/U {:?}, albedo {:?}",
            region.count(),
            r4(st.map(|v| v / nn)),
            r4(su.map(|v| v / nn)),
            r4(sk.map(|v| v / nn)),
            r4(ratio),
            r4(plain),
            r4(want)
        );
        if n < 50 {
            fails.push(format!(
                "quadrant {q}: only {n} usable floor px (of {})",
                region.count()
            ));
            continue;
        }
        for c in 0..3 {
            let rel = (ratio[c] - want[c]).abs() / want[c];
            if rel > 0.03 {
                fails.push(format!(
                    "quadrant {q} {colour:?} channel {c}: textured / untextured (less the albedo-independent part) {:.4} vs decoded albedo {:.4} ({:.1} % off)",
                    ratio[c],
                    want[c],
                    rel * 100.0
                ));
            }
        }
    }
    assert!(fails.is_empty(), "floor texture:\n{}", fails.join("\n"));
}
