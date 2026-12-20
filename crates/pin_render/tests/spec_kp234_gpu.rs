//! #531 KP-234 independent spec tests on a real adapter: the anti-aliasing
//! modes (Off, post-process AA, MSAA 2x/4x/8x), the MSAA fallback with a
//! reason, and anisotropic filtering of material textures.
//!
//! Written from the unit's brief alone (black box). Every test names the
//! requirement it checks (`req2a_*` .. `req2f_*` are brief items 2 (a)..(f);
//! `ac_a_*` the acceptance criterion "goldens per mode with edge-coverage
//! assertions; unsupported counts fall back with a reported reason").
//!
//! Image policy (R12): analytic pixel assertions only, no stored snapshot.
//! PNGs for the visual checklist go to `$KP234_IMAGE_DIR` when set, else to
//! `<CARGO_TARGET_TMPDIR>/kp234_images`.
//!
//! Edge scene. Camera on +z looking at the origin, up = +y, vertical field
//! of view chosen so the z = 0 plane spans exactly world `[-1, 1]` on both
//! axes: world `(x, y)` is pixel `((x + 1) / 2 · n, (1 − y) / 2 · n)` for an
//! `n`×`n` image, an affine map, so every edge stays a straight line (or a
//! circle) in pixels with a known signed distance. Each scene is one
//! emissive grey (0.8 linear) shape on black, unlit: a half plane bounded by
//! a straight edge at 85° (5° off vertical), 40° or 2° (near horizontal)
//! from the x axis, or a disc of radius 0.55 (35 px at 128).
//!
//! Without an adapter every test prints a SKIP note and passes, unless
//! `PIN_REQUIRE_GPU=1`.
#![cfg(feature = "gpu-tests")]
#![allow(clippy::needless_range_loop)]

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::OnceLock;

use pin_render::gpu::{GpuContext, context_for_tests, wait_for_device};
use pin_render::pbr::math::IDENTITY;
use pin_render::pbr::{
    DrawItem, Environment, FrameDesc, HdrImage, MaterialKind, MaterialParams, MaterialTextureSet,
    MaterialTexturesId, MeshGeometry, MeshId, PbrCamera, PbrRenderer, PointLight, TextureImage,
    TextureWrap, generate_mips,
};
use pin_render::post::{
    AaCapabilities, AaMode, FrameRenderer, HdrInput, LdrImage, PostChain, PostConfig, PostFrame,
    UpscaleConfig, Upscaler,
};

/// Output side of every edge render.
const N: u32 = 128;
/// Supersampling factor of the reference render (box-downsampled).
const REF_SCALE: u32 = 8;
/// Linear emissive value of the bright side.
const BRIGHT: f32 = 0.8;
/// Relative slack of the MSAA error ordering (hardware sample patterns of
/// different counts are not nested, so a coarser count can win by a hair on
/// one slope).
const ORDER_SLACK: f64 = 0.02;
/// Absolute slack of the MSAA error ordering (normalised linear units,
/// about a quarter LSB near the bright plateau).
const ORDER_ABS: f64 = 0.001;
/// Pixels at least this far from the edge are "flat".
const FLAT_PX: f64 = 3.0;
/// Pixels at most this far from the edge are the "edge band".
const BAND_PX: f64 = 1.5;

fn gpu() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("spec_kp234_gpu"))
        .as_ref()
}

macro_rules! need_gpu {
    () => {
        match gpu() {
            Some(c) => c,
            None => return,
        }
    };
}

fn image_dir() -> PathBuf {
    let d = std::env::var_os("KP234_IMAGE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("kp234_images"));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn save_ldr(name: &str, img: &LdrImage) {
    let path = image_dir().join(format!("{name}.png"));
    image::save_buffer(
        &path,
        &img.to_rgba8(),
        img.width,
        img.height,
        image::ColorType::Rgba8,
    )
    .unwrap();
    println!("[{name}] image: {}", path.display());
}

fn save_hdr(name: &str, img: &HdrImage) {
    let bytes: Vec<u8> = img
        .pixels
        .iter()
        .flat_map(|p| [srgb8(p[0]), srgb8(p[1]), srgb8(p[2]), 255])
        .collect();
    let path = image_dir().join(format!("{name}.png"));
    image::save_buffer(
        &path,
        &bytes,
        img.width,
        img.height,
        image::ColorType::Rgba8,
    )
    .unwrap();
    println!("[{name}] image: {}", path.display());
}

/// sRGB encoding of a linear value to a byte.
fn srgb8(x: f32) -> u8 {
    let x = x.clamp(0.0, 1.0);
    let s = if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    (s * 255.0).round() as u8
}

/// Unrounded sRGB display code (0..255) of a linear value.
fn srgb_code(x: f64) -> f64 {
    let x = x.clamp(0.0, 1.0);
    let s = if x <= 0.003_130_8 {
        12.92 * x
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    };
    s * 255.0
}

/// sRGB decoding of a byte to a linear value.
fn eotf(b: u8) -> f64 {
    let c = f64::from(b) / 255.0;
    if c <= 0.04045 {
        c / 12.92
    } else {
        ((c + 0.055) / 1.055).powf(2.4)
    }
}

/// The post config of a mode: neutral (identity up to 8-bit encoding) with
/// that AA mode, so every value in the edge scene is analytic.
fn cfg(aa: AaMode) -> PostConfig {
    PostConfig {
        aa,
        ..PostConfig::neutral()
    }
}

// ---------------------------------------------------------------- geometry

/// One edge scene.
#[derive(Copy, Clone, Debug)]
enum Edge {
    /// Half plane, bright on the left of the edge direction `deg` (degrees
    /// from the +x axis) through `LINE_C`.
    Line(f64),
    /// Disc of radius `DISC_R` around `DISC_C`, bright inside.
    Disc,
}

const LINE_C: [f64; 2] = [0.031, 0.017];
const DISC_C: [f64; 2] = [0.013, -0.021];
const DISC_R: f64 = 0.55;
/// The edge sweep: about 5° and 40° from the pixel grid, a near-horizontal
/// edge, and a disc (every slope at once).
const EDGES: [Edge; 4] = [
    Edge::Line(85.0),
    Edge::Line(40.0),
    Edge::Line(2.0),
    Edge::Disc,
];

impl Edge {
    fn name(self) -> String {
        match self {
            Edge::Line(d) => format!("line{}", d as u32),
            Edge::Disc => "disc".into(),
        }
    }

    /// Signed distance (world units) of `(x, y)`, positive on the bright side.
    fn sd_world(self, x: f64, y: f64) -> f64 {
        match self {
            Edge::Line(deg) => {
                let (s, c) = deg.to_radians().sin_cos();
                // normal = (-sin, cos)
                -s * (x - LINE_C[0]) + c * (y - LINE_C[1])
            }
            Edge::Disc => DISC_R - ((x - DISC_C[0]).powi(2) + (y - DISC_C[1]).powi(2)).sqrt(),
        }
    }

    /// Signed distance in pixels of the centre of pixel `(i, j)` of an
    /// `n`×`n` image.
    fn sd_px(self, n: u32, i: u32, j: u32) -> f64 {
        let (x, y) = pixel_world(n, f64::from(i) + 0.5, f64::from(j) + 0.5);
        self.sd_world(x, y) * f64::from(n) / 2.0
    }

    /// Exact-enough coverage of pixel `(i, j)` (16×16 point samples).
    fn coverage(self, n: u32, i: u32, j: u32) -> f64 {
        let mut c = 0u32;
        for sy in 0..16 {
            for sx in 0..16 {
                let (x, y) = pixel_world(
                    n,
                    f64::from(i) + (f64::from(sx) + 0.5) / 16.0,
                    f64::from(j) + (f64::from(sy) + 0.5) / 16.0,
                );
                if self.sd_world(x, y) > 0.0 {
                    c += 1;
                }
            }
        }
        f64::from(c) / 256.0
    }

    /// World triangles covering the bright side (beyond the view).
    fn mesh(self) -> (Vec<[f32; 3]>, Vec<u32>) {
        match self {
            Edge::Line(deg) => {
                let (s, c) = deg.to_radians().sin_cos();
                let t = [c, s];
                let nrm = [-s, c];
                let l = 6.0;
                let p = |a: f64, b: f64| {
                    [
                        (LINE_C[0] + a * t[0] + b * nrm[0]) as f32,
                        (LINE_C[1] + a * t[1] + b * nrm[1]) as f32,
                        0.0,
                    ]
                };
                (
                    vec![p(-l, 0.0), p(l, 0.0), p(l, l), p(-l, l)],
                    vec![0, 1, 2, 0, 2, 3],
                )
            }
            Edge::Disc => {
                let segs = 1024u32;
                let mut pos = vec![[DISC_C[0] as f32, DISC_C[1] as f32, 0.0]];
                let mut idx = Vec::new();
                for k in 0..segs {
                    let a = std::f64::consts::TAU * f64::from(k) / f64::from(segs);
                    // Inscribed 1024-gon: its edge is at most
                    // r·(1 − cos(π/1024)) ≈ 3e-6 world (2e-4 px) inside.
                    pos.push([
                        (DISC_C[0] + DISC_R * a.cos()) as f32,
                        (DISC_C[1] + DISC_R * a.sin()) as f32,
                        0.0,
                    ]);
                    idx.extend_from_slice(&[0, 1 + k, 1 + (k + 1) % segs]);
                }
                (pos, idx)
            }
        }
    }
}

/// World `(x, y)` of continuous pixel coordinates in an `n`×`n` image.
fn pixel_world(n: u32, px: f64, py: f64) -> (f64, f64) {
    let n = f64::from(n);
    (px / n * 2.0 - 1.0, 1.0 - py / n * 2.0)
}

/// Camera whose z = 0 plane spans world `[-1, 1]` on both axes.
fn camera() -> PbrCamera {
    let fov = 40f64.to_radians();
    let d = 1.0 / (fov / 2.0).tan();
    PbrCamera::look_at(
        [0.0, 0.0, d as f32],
        [0.0; 3],
        [0.0, 1.0, 0.0],
        fov as f32,
        1.0,
        0.1,
        50.0,
    )
}

fn emissive_grey() -> MaterialParams {
    let mut m = MaterialParams::lambert([0.0; 3]);
    m.emissive = [BRIGHT; 3];
    m
}

/// Uploads every edge scene's mesh into `pbr` (order of [`EDGES`]).
fn upload_edges(pbr: &mut PbrRenderer) -> Vec<MeshId> {
    EDGES
        .iter()
        .map(|e| {
            let (pos, idx) = e.mesh();
            let normals = vec![[0.0f32, 0.0, 1.0]; pos.len()];
            pbr.upload_mesh_data(&pos, &normals, &idx).expect("mesh")
        })
        .collect()
}

fn edge_draw(mesh: MeshId) -> DrawItem {
    DrawItem {
        mesh,
        model: IDENTITY,
        material: emissive_grey(),
        transparent: false,
        emission: 0.0,
        double_sided: true,
    }
}

/// Renders the scene with `mesh` through `fr` and returns the display image.
fn render_edge(ctx: &GpuContext, fr: &mut FrameRenderer, mesh: MeshId) -> LdrImage {
    let cam = camera();
    let draws = [edge_draw(mesh)];
    let mut frame = FrameDesc::new(&cam, &[], &draws);
    frame.environment = Environment::BLACK;
    frame.gi = [0.0; 4];
    frame.clear = [0.0, 0.0, 0.0, 1.0];
    let out = fr.render(ctx, &frame, &[]).expect("render");
    assert!(
        out.hdr
            .pixels
            .iter()
            .all(|p| p.iter().all(|v| v.is_finite())),
        "non-finite HDR value"
    );
    out.ldr
}

/// A fresh renderer in `mode` with the edge meshes uploaded.
fn fresh(ctx: &GpuContext, n: u32, mode: AaMode) -> (FrameRenderer, Vec<MeshId>) {
    let mut fr = FrameRenderer::new(ctx, n, n, cfg(mode)).expect("frame renderer");
    let meshes = upload_edges(fr.pbr_mut());
    (fr, meshes)
}

/// The supported AA modes of this adapter, and the resolution of the rest.
fn caps(ctx: &GpuContext) -> AaCapabilities {
    let c = AaCapabilities::query(ctx);
    println!(
        "[spec_kp234_gpu] supported MSAA counts: {:?}",
        c.supported_sample_counts()
    );
    c
}

// ----------------------------------------------------------------- metrics

/// Plateau bytes (channel 0) of an image of `edge`: (dark, bright), checked
/// constant over every flat pixel.
fn plateaus(img: &LdrImage, edge: Edge) -> (u8, u8) {
    let n = img.width;
    let (mut dark, mut bright) = (None, None);
    for j in 0..n {
        for i in 0..n {
            let s = edge.sd_px(n, i, j);
            let v = img.at(i, j)[0];
            let slot = if s >= FLAT_PX {
                &mut bright
            } else if s <= -FLAT_PX {
                &mut dark
            } else {
                continue;
            };
            match slot {
                None => *slot = Some(v),
                Some(p) => assert!(
                    p.abs_diff(v) <= 1,
                    "{}: plateau not flat at ({i},{j}): {v} vs {p}",
                    edge.name()
                ),
            }
        }
    }
    (dark.expect("dark plateau"), bright.expect("bright plateau"))
}

/// Edge-quality numbers of one image of `edge` (channel 0).
#[derive(Debug, Clone, Copy)]
struct EdgeStats {
    /// Edge-band pixels strictly between the plateaus (1 LSB margin).
    inter: usize,
    /// Distinct such values.
    distinct: usize,
    /// 10–90 % transition width (px) of the binned edge profile.
    spread: f64,
    /// Mean absolute error of the edge band against `reference`, in
    /// display space (the reference coverage is box-filtered in linear
    /// light, then display-encoded; both normalised by the plateau step).
    mae: f64,
    /// The same error in linear light (normalised 0..1).
    mae_lin: f64,
}

/// Computes [`EdgeStats`]. `reference` is normalised linear coverage per
/// pixel (row-major); the plateaus are the Off render's.
fn edge_stats(img: &LdrImage, edge: Edge, plateau: (u8, u8), reference: &[f64]) -> EdgeStats {
    let n = img.width;
    let (dark, bright) = (eotf(plateau.0), eotf(plateau.1));
    const BIN: f64 = 0.125;
    let nbins = (2.0 * FLAT_PX / BIN) as usize;
    let mut sum = vec![0.0f64; nbins];
    let mut cnt = vec![0u32; nbins];
    let (mut inter, mut values) = (0usize, BTreeSet::new());
    let (mut err, mut err_lin, mut band) = (0.0f64, 0.0f64, 0u32);
    for j in 0..n {
        for i in 0..n {
            let s = edge.sd_px(n, i, j);
            if s.abs() >= FLAT_PX {
                continue;
            }
            let b = img.at(i, j)[0];
            let u = (eotf(b) - dark) / (bright - dark);
            let k = ((s + FLAT_PX) / BIN) as usize;
            sum[k.min(nbins - 1)] += u;
            cnt[k.min(nbins - 1)] += 1;
            if s.abs() <= BAND_PX {
                if b > plateau.0 + 1 && b + 1 < plateau.1 {
                    inter += 1;
                    values.insert(b);
                }
                let r = reference[(j * n + i) as usize];
                err_lin += (u - r).abs();
                let r_code = srgb_code(dark + r * (bright - dark));
                let p0 = f64::from(plateau.0);
                let p1 = f64::from(plateau.1);
                err += ((f64::from(b) - p0) / (p1 - p0) - (r_code - p0) / (p1 - p0)).abs();
                band += 1;
            }
        }
    }
    let transition = (0..nbins)
        .filter(|&k| cnt[k] > 0)
        .filter(|&k| {
            let m = sum[k] / f64::from(cnt[k]);
            m > 0.1 && m < 0.9
        })
        .count();
    EdgeStats {
        inter,
        distinct: values.len(),
        spread: transition as f64 * BIN,
        mae: err / f64::from(band.max(1)),
        mae_lin: err_lin / f64::from(band.max(1)),
    }
}

/// Normalised linear reference coverage of `edge` at `N`: the Off render at
/// `REF_SCALE`×, box-downsampled in linear light.
fn reference(ctx: &GpuContext, edge_index: usize) -> Vec<f64> {
    let big = N * REF_SCALE;
    let (mut fr, meshes) = fresh(ctx, big, AaMode::Off);
    let hi = render_edge(ctx, &mut fr, meshes[edge_index]);
    let edge = EDGES[edge_index];
    let (dark, bright) = plateaus(&hi, edge);
    let (dl, bl) = (eotf(dark), eotf(bright));
    let mut out = vec![0.0; (N * N) as usize];
    for j in 0..N {
        for i in 0..N {
            let mut s = 0.0;
            for dy in 0..REF_SCALE {
                for dx in 0..REF_SCALE {
                    s += eotf(hi.at(i * REF_SCALE + dx, j * REF_SCALE + dy)[0]);
                }
            }
            let v = s / f64::from(REF_SCALE * REF_SCALE);
            out[(j * N + i) as usize] = (v - dl) / (bl - dl);
        }
    }
    // The reference agrees with the analytic coverage (sanity of the scene
    // geometry and of the pixel mapping above).
    let mut worst = 0.0f64;
    for j in 0..N {
        for i in 0..N {
            if edge.sd_px(N, i, j).abs() <= BAND_PX {
                worst = worst.max((out[(j * N + i) as usize] - edge.coverage(N, i, j)).abs());
            }
        }
    }
    assert!(
        worst < 0.08,
        "{}: reference vs analytic coverage differs by {worst}",
        edge.name()
    );
    out
}

/// Every pixel opaque and the image the expected size (all bytes defined).
fn assert_defined(img: &LdrImage, n: u32, what: &str) {
    assert_eq!((img.width, img.height), (n, n), "{what}: size");
    assert_eq!(img.pixels.len(), (n * n) as usize, "{what}: pixel count");
    assert!(img.pixels.iter().all(|p| p[3] == 255), "{what}: alpha");
    assert!(
        img.pixels.iter().all(|p| p[0] == p[1] && p[1] == p[2]),
        "{what}: grey scene has a coloured pixel (fringe)"
    );
}

/// Flat pixels (|s| >= `flat_px`, output pixels) equal `off` within 1 LSB on every channel;
/// border pixels (flat) equal Off's plateau values.
fn assert_flat_untouched(
    img: &LdrImage,
    off: &LdrImage,
    edge: Edge,
    plateau: (u8, u8),
    flat_px: f64,
    what: &str,
) {
    let n = img.width;
    let mut flat = 0;
    for j in 0..n {
        for i in 0..n {
            let s = edge.sd_px(n, i, j);
            if s.abs() < flat_px {
                continue;
            }
            flat += 1;
            let (a, b) = (img.at(i, j), off.at(i, j));
            for k in 0..4 {
                assert!(
                    a[k].abs_diff(b[k]) <= 1,
                    "{what}: flat pixel ({i},{j}) = {a:?}, Off {b:?}"
                );
            }
            if i == 0 || j == 0 || i == n - 1 || j == n - 1 {
                let want = if s > 0.0 { plateau.1 } else { plateau.0 };
                assert!(
                    a[0].abs_diff(want) <= 1,
                    "{what}: border pixel ({i},{j}) = {a:?}, plateau {want}"
                );
            }
        }
    }
    assert!(flat > (n * n / 2) as usize, "{what}: too few flat pixels");
}

// ------------------------------------------------------------ 2 (a) per mode

/// Req 2 (a) / AC (a) "goldens per mode with edge-coverage assertions":
/// for every edge of the sweep and every AA mode the adapter supports,
/// against the Off render and an 8× supersampled reference: flat regions
/// untouched (1 LSB), border pixels equal the plateaus, Off is stair-stepped
/// (almost no intermediate values), every AA mode has more intermediate
/// values, a wider 10–90 % edge profile (but at most 2 px wider than Off:
/// no blur) and a lower edge-band error than Off (in display space and in linear light); the MSAA errors order
/// 8x <= 4x <= 2x <= Off within `ORDER_SLACK` + `ORDER_ABS`. Unsupported
/// modes assert the fallback with its reason instead.
#[test]
fn ac_a_edge_coverage_per_mode() {
    let ctx = need_gpu!();
    let caps = caps(ctx);
    let mut renderers: Vec<(AaMode, FrameRenderer, Vec<MeshId>)> = Vec::new();
    for mode in AaMode::ALL {
        match caps.check(mode) {
            Ok(()) => {
                let (fr, meshes) = fresh(ctx, N, mode);
                assert_eq!(fr.pbr().msaa_samples(), mode.samples(), "{mode:?}");
                let r = fr.aa_resolution();
                assert_eq!((r.requested, r.mode), (mode, mode));
                assert!(r.reason.is_none(), "{mode:?}: reason {:?}", r.reason);
                renderers.push((mode, fr, meshes));
            }
            Err(reason) => {
                println!("{mode:?} unsupported here: {reason}");
                assert!(!reason.is_empty());
                let r = caps.resolve(mode);
                assert_ne!(r.mode, mode);
                assert!(caps.check(r.mode).is_ok());
                assert!(r.reason.as_deref().is_some_and(|s| !s.is_empty()));
                let (mut fr, _) = fresh(ctx, N, AaMode::Off);
                let got = fr.set_config_resolved(cfg(mode)).expect("resolved");
                assert_eq!((got.requested, got.mode), (mode, r.mode));
                assert!(got.reason.is_some(), "silent fallback for {mode:?}");
                assert_eq!(fr.pbr().msaa_samples(), r.mode.samples());
            }
        }
    }
    assert_eq!(renderers[0].0, AaMode::Off);
    for (ei, &edge) in EDGES.iter().enumerate() {
        let reference = reference(ctx, ei);
        let mut images: Vec<(AaMode, LdrImage)> = Vec::new();
        for (mode, fr, meshes) in renderers.iter_mut() {
            let img = render_edge(ctx, fr, meshes[ei]);
            let passes = fr.post().stats().aa_passes;
            assert_eq!(
                passes,
                u32::from(*mode == AaMode::PostAa),
                "{mode:?}: aa_passes"
            );
            assert_defined(&img, N, &format!("{mode:?} {}", edge.name()));
            save_ldr(&format!("edge_{}_{mode:?}", edge.name()), &img);
            images.push((*mode, img));
        }
        let off = &images[0].1;
        let plateau = plateaus(off, edge);
        assert_eq!(plateau.0, 0, "{}: dark plateau", edge.name());
        assert!(
            plateau.1.abs_diff(srgb8(BRIGHT)) <= 1,
            "{}: bright plateau {} (want {})",
            edge.name(),
            plateau.1,
            srgb8(BRIGHT)
        );
        let off_stats = edge_stats(off, edge, plateau, &reference);
        println!("{} Off: {off_stats:?}", edge.name());
        assert!(
            off_stats.inter * 50 <= band_size(edge),
            "{}: Off is not stair-stepped: {off_stats:?}",
            edge.name()
        );
        let mut msaa_err: Vec<(AaMode, f64)> = vec![(AaMode::Off, off_stats.mae)];
        let mut msaa_err_lin: Vec<(AaMode, f64)> = vec![(AaMode::Off, off_stats.mae_lin)];
        for (mode, img) in &images[1..] {
            let what = format!("{mode:?} {}", edge.name());
            assert_flat_untouched(img, off, edge, plateau, FLAT_PX, &what);
            let st = edge_stats(img, edge, plateau, &reference);
            println!("{what}: {st:?}");
            assert!(
                st.inter >= 4 * off_stats.inter + 8,
                "{what}: too few intermediate edge values: {st:?} vs Off {off_stats:?}"
            );
            assert!(
                st.distinct > off_stats.distinct,
                "{what}: no more distinct intermediate values: {st:?} vs Off {off_stats:?}"
            );
            assert!(
                st.spread > off_stats.spread,
                "{what}: edge profile not wider than Off: {st:?} vs {off_stats:?}"
            );
            assert!(
                st.spread <= off_stats.spread + 2.0,
                "{what}: edge blurred: {st:?} vs Off {off_stats:?}"
            );
            assert!(
                st.mae < off_stats.mae && st.mae_lin < off_stats.mae_lin,
                "{what}: edge error not below Off: {st:?} vs Off {off_stats:?}"
            );
            if mode.samples() > 1 {
                msaa_err.push((*mode, st.mae));
                msaa_err_lin.push((*mode, st.mae_lin));
            }
        }
        // Off, then MSAA ascending (AaMode::ALL order): each error is at
        // most the previous one, within the stated slack.
        for w in msaa_err.windows(2).chain(msaa_err_lin.windows(2)) {
            assert!(
                w[1].1 <= w[0].1 * (1.0 + ORDER_SLACK) + ORDER_ABS,
                "{}: {:?} error {} above {:?} error {}",
                edge.name(),
                w[1].0,
                w[1].1,
                w[0].0,
                w[0].1
            );
        }
    }
}

/// Pixels in the edge band of `edge` at `N`.
fn band_size(edge: Edge) -> usize {
    let mut c = 0;
    for j in 0..N {
        for i in 0..N {
            if edge.sd_px(N, i, j).abs() <= BAND_PX {
                c += 1;
            }
        }
    }
    c
}

// --------------------------------------------- 2 (b) post AA through the chain

/// An aliased (point-sampled at pixel centres) HDR image of `edge` at `n`.
fn aliased(edge: Edge, n: u32) -> HdrImage {
    let mut pixels = Vec::with_capacity((n * n) as usize);
    for j in 0..n {
        for i in 0..n {
            let v = if edge.sd_px(n, i, j) > 0.0 {
                BRIGHT
            } else {
                0.0
            };
            pixels.push([v, v, v, 1.0]);
        }
    }
    HdrImage {
        width: n,
        height: n,
        pixels,
    }
}

fn image(n: u32, f: impl Fn(u32, u32) -> [f32; 3]) -> HdrImage {
    let mut pixels = Vec::with_capacity((n * n) as usize);
    for j in 0..n {
        for i in 0..n {
            let c = f(i, j);
            pixels.push([c[0], c[1], c[2], 1.0]);
        }
    }
    HdrImage {
        width: n,
        height: n,
        pixels,
    }
}

fn chain(ctx: &GpuContext, n: u32, mode: AaMode, format: wgpu::TextureFormat) -> PostChain {
    let mut c = PostChain::new(ctx, n, n, format).expect("chain");
    c.set_config(cfg(mode));
    c
}

fn run_chain(ctx: &GpuContext, c: &mut PostChain, input: &HdrInput) -> LdrImage {
    let cam = camera();
    c.render_to_ldr(
        ctx,
        &input.view,
        &PostFrame {
            camera: &cam,
            balls: &[],
        },
    )
    .expect("post")
}

/// Req 2 (b) analytic: on an aliased CPU-made edge (no PBR involved), the
/// post-AA pass runs once (`aa_passes == 1`; 0 for Off and every MSAA mode
/// on the chain), leaves flat pixels within 1 LSB, adds intermediate edge
/// values, and lowers the edge error against the exact coverage, on every
/// slope of the sweep.
#[test]
fn req2b_post_aa_reduces_aliasing_of_a_cpu_edge() {
    let ctx = need_gpu!();
    for edge in EDGES {
        let input = HdrInput::from_image(ctx, &aliased(edge, N)).unwrap();
        let mut off = chain(ctx, N, AaMode::Off, wgpu::TextureFormat::Rgba8Unorm);
        let off_img = run_chain(ctx, &mut off, &input);
        assert_eq!(off.stats().aa_passes, 0);
        for m in [AaMode::Msaa2, AaMode::Msaa4, AaMode::Msaa8] {
            let mut c = chain(ctx, N, m, wgpu::TextureFormat::Rgba8Unorm);
            let img = run_chain(ctx, &mut c, &input);
            assert_eq!(c.stats().aa_passes, 0, "{m:?} on the chain");
            assert_eq!(img, off_img, "{m:?}: the chain alone must not filter");
        }
        let mut aa = chain(ctx, N, AaMode::PostAa, wgpu::TextureFormat::Rgba8Unorm);
        let img = run_chain(ctx, &mut aa, &input);
        assert_eq!(aa.stats().aa_passes, 1);
        assert_defined(&img, N, "post-AA chain");
        save_ldr(&format!("chain_{}_PostAa", edge.name()), &img);
        let plateau = plateaus(&off_img, edge);
        assert_eq!(plateau, (0, srgb8(BRIGHT)));
        let what = format!("chain PostAa {}", edge.name());
        assert_flat_untouched(&img, &off_img, edge, plateau, FLAT_PX, &what);
        let exact: Vec<f64> = (0..N * N).map(|k| edge.coverage(N, k % N, k / N)).collect();
        let so = edge_stats(&off_img, edge, plateau, &exact);
        let sa = edge_stats(&img, edge, plateau, &exact);
        println!("{what}: {sa:?} (Off {so:?})");
        assert_eq!(so.inter, 0, "aliased input has intermediate values");
        assert!(sa.inter >= 8 && sa.distinct > so.distinct, "{what}: {sa:?}");
        assert!(
            sa.spread > so.spread && sa.spread <= so.spread + 2.0,
            "{what}: {sa:?}"
        );
        assert!(
            sa.mae < so.mae && sa.mae_lin < so.mae_lin,
            "{what}: {sa:?} vs Off {so:?}"
        );
    }
}

/// Req 2 (b): an image without edges (uniform levels; smooth gradients of
/// 2 display codes per pixel horizontally, vertically and diagonally) is
/// unchanged by the post-AA pass (within 1 LSB of Off).
#[test]
fn req2b_post_aa_leaves_edge_free_images_alone() {
    let ctx = need_gpu!();
    // Linear value whose display code is `code` (smooth in what the pass sees).
    let lin = |code: f64| eotf(code.round().clamp(0.0, 255.0) as u8) as f32;
    let images: Vec<(&str, HdrImage)> = vec![
        ("uniform_dark", image(N, |_, _| [0.02; 3])),
        ("uniform_mid", image(N, |_, _| [0.4; 3])),
        ("uniform_bright", image(N, |_, _| [0.9; 3])),
        ("ramp_x", image(N, |i, _| [lin(2.0 * f64::from(i)); 3])),
        ("ramp_y", image(N, |_, j| [lin(2.0 * f64::from(j)); 3])),
        ("ramp_xy", image(N, |i, j| [lin(f64::from(i + j)); 3])),
        (
            "ramp_colour",
            image(N, |i, j| {
                [
                    lin(2.0 * f64::from(i)),
                    lin(2.0 * f64::from(j)),
                    lin(f64::from(i + j)),
                ]
            }),
        ),
    ];
    for (name, img) in images {
        let input = HdrInput::from_image(ctx, &img).unwrap();
        let mut off = chain(ctx, N, AaMode::Off, wgpu::TextureFormat::Rgba8Unorm);
        let a = run_chain(ctx, &mut off, &input);
        let mut aa = chain(ctx, N, AaMode::PostAa, wgpu::TextureFormat::Rgba8Unorm);
        let b = run_chain(ctx, &mut aa, &input);
        assert_eq!(aa.stats().aa_passes, 1);
        for (k, (p, q)) in a.pixels.iter().zip(&b.pixels).enumerate() {
            for c in 0..4 {
                assert!(
                    p[c].abs_diff(q[c]) <= 1,
                    "{name}: pixel {} differs: Off {p:?} PostAa {q:?}",
                    k
                );
            }
        }
    }
}

/// Req 2 (b) / #530 contract: all four 8-bit output formats agree within
/// 1 LSB with post AA on (BGRA swizzled back by the readback).
#[test]
fn req2b_post_aa_formats_agree() {
    let ctx = need_gpu!();
    for edge in [Edge::Line(40.0), Edge::Disc] {
        let input = HdrInput::from_image(ctx, &aliased(edge, N)).unwrap();
        let mut base = chain(ctx, N, AaMode::PostAa, wgpu::TextureFormat::Rgba8Unorm);
        let want = run_chain(ctx, &mut base, &input);
        for format in [
            wgpu::TextureFormat::Rgba8UnormSrgb,
            wgpu::TextureFormat::Bgra8Unorm,
            wgpu::TextureFormat::Bgra8UnormSrgb,
        ] {
            let mut c = chain(ctx, N, AaMode::PostAa, format);
            let got = run_chain(ctx, &mut c, &input);
            assert_eq!(c.stats().aa_passes, 1);
            for (p, q) in got.pixels.iter().zip(&want.pixels) {
                for k in 0..4 {
                    assert!(p[k].abs_diff(q[k]) <= 1, "{format:?}: {p:?} vs {q:?}");
                }
            }
        }
    }
}

/// Req 2 (b): post AA composes with render scale. A 64×64 scene upscaled
/// to a 128×128 output with each upscaler: exactly one AA pass beside the
/// upscale passes, a full output frame whose flat regions match the Off
/// upscale (1 LSB) and changed edges; and the output equals the upscale
/// (AA off) of the scene-size post-AA image within 2 LSB, so the pass ran
/// at scene size before the upscale.
#[test]
fn req2b_post_aa_composes_with_render_scale() {
    let ctx = need_gpu!();
    let scene = N / 2;
    let mut failures = Vec::new();
    for edge in EDGES {
        let input = HdrInput::from_image(ctx, &aliased(edge, scene)).unwrap();
        for upscaler in Upscaler::ALL {
            let mut outs = Vec::new();
            for mode in [AaMode::Off, AaMode::PostAa] {
                let mut c = chain(ctx, scene, mode, wgpu::TextureFormat::Rgba8Unorm);
                c.set_upscale(UpscaleConfig {
                    upscaler,
                    ..UpscaleConfig::default()
                });
                let small = run_chain(ctx, &mut c, &input);
                let cam = camera();
                let big = c
                    .render_upscaled_to_ldr(
                        ctx,
                        &input.view,
                        &PostFrame {
                            camera: &cam,
                            balls: &[],
                        },
                        (N, N),
                    )
                    .expect("upscaled");
                let st = c.stats();
                assert_eq!(st.aa_passes, u32::from(mode == AaMode::PostAa), "{mode:?}");
                if upscaler == Upscaler::EdgeAdaptive {
                    assert!(st.upscale_passes >= 1, "{mode:?} {upscaler:?}: {st:?}");
                }
                assert_defined(&big, N, &format!("{mode:?} {upscaler:?} upscaled"));
                save_ldr(
                    &format!("scaled_{}_{mode:?}_{upscaler:?}", edge.name()),
                    &big,
                );
                outs.push((small, big));
            }
            let what = format!("{} {upscaler:?}", edge.name());
            let (off_small, off_big) = &outs[0];
            let (aa_small, aa_big) = &outs[1];
            let plateau = plateaus(off_big, edge);
            // Post AA runs at scene size, so "flat" is FLAT_PX scene pixels
            // from the edge, plus the upscaler's footprint (1 scene pixel
            // around the sample point), in output pixels.
            let scale = f64::from(N / scene);
            let flat_out = scale * (FLAT_PX + 1.0);
            assert_flat_untouched(
                aa_big,
                off_big,
                edge,
                plateau,
                flat_out,
                &format!("scaled {what}"),
            );
            let changed = aa_big
                .pixels
                .iter()
                .zip(&off_big.pixels)
                .filter(|(p, q)| p[0].abs_diff(q[0]) > 1)
                .count();
            assert!(
                changed >= 8,
                "scaled {what}: post AA changed only {changed} px"
            );
            // Order: upscaling the scene-size post-AA image with AA off must
            // give the same output (8-bit round trip: 2 LSB). Control: the
            // same model reproduces the Off output from the Off scene image.
            let replay_upscale = |small: &LdrImage| {
                let replay = HdrInput::from_image(
                    ctx,
                    &image(scene, |i, j| [eotf(small.at(i, j)[0]) as f32; 3]),
                )
                .unwrap();
                let mut c = chain(ctx, scene, AaMode::Off, wgpu::TextureFormat::Rgba8Unorm);
                c.set_upscale(UpscaleConfig {
                    upscaler,
                    ..UpscaleConfig::default()
                });
                let cam = camera();
                c.render_upscaled_to_ldr(
                    ctx,
                    &replay.view,
                    &PostFrame {
                        camera: &cam,
                        balls: &[],
                    },
                    (N, N),
                )
                .unwrap()
            };
            let max_diff = |a: &LdrImage, b: &LdrImage| {
                a.pixels
                    .iter()
                    .zip(&b.pixels)
                    .map(|(p, q)| p[0].abs_diff(q[0]))
                    .max()
                    .unwrap()
            };
            let control = max_diff(&replay_upscale(off_small), off_big);
            assert!(
                control <= 2,
                "scaled {what}: model control failed ({control} codes); the replay model is invalid"
            );
            let worst = max_diff(&replay_upscale(aa_small), aa_big);
            println!(
                "scaled {what}: {changed} px changed by post AA; upscale(AA(scene)) vs output: \
                 {worst} codes (control, Off: {control})"
            );
            if worst > 2 {
                failures.push(format!(
                    "scaled {what}: output is not the upscale of the scene-size post-AA image \
                     ({worst} codes): the pass must run at scene size before the upscale"
                ));
            }
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

// ------------------------------------------------------- 2 (c) live switching

/// Req 2 (c): one renderer switched live Msaa4 → Msaa8 → Msaa2 → Off →
/// PostAa → Msaa4 with `set_config_resolved` renders each frame like a
/// fresh renderer of the effective mode (1 LSB), with `msaa_samples()` and
/// `aa_resolution()` following the effective mode (no state leaks).
#[test]
fn req2c_live_mode_switching_matches_fresh_renderers() {
    let ctx = need_gpu!();
    let caps = caps(ctx);
    let (mut live, meshes) = fresh(ctx, N, AaMode::Msaa4);
    for mode in [
        AaMode::Msaa4,
        AaMode::Msaa8,
        AaMode::Msaa2,
        AaMode::Off,
        AaMode::PostAa,
        AaMode::Msaa4,
    ] {
        let want = caps.resolve(mode);
        let got = live.set_config_resolved(cfg(mode)).expect("switch");
        assert_eq!((got.requested, got.mode), (mode, want.mode), "{mode:?}");
        assert_eq!(got.reason.is_some(), want.mode != mode);
        let stored = live.aa_resolution();
        assert_eq!((stored.requested, stored.mode), (mode, want.mode));
        assert_eq!(live.pbr().msaa_samples(), want.mode.samples(), "{mode:?}");
        let (mut reference, ref_meshes) = fresh(ctx, N, want.mode);
        for (ei, edge) in EDGES.iter().enumerate() {
            let a = render_edge(ctx, &mut live, meshes[ei]);
            assert_eq!(
                live.post().stats().aa_passes,
                u32::from(want.mode == AaMode::PostAa)
            );
            let b = render_edge(ctx, &mut reference, ref_meshes[ei]);
            for (k, (p, q)) in a.pixels.iter().zip(&b.pixels).enumerate() {
                for c in 0..4 {
                    assert!(
                        p[c].abs_diff(q[c]) <= 1,
                        "{mode:?} {}: pixel {k}: live {p:?} fresh {q:?}",
                        edge.name()
                    );
                }
            }
        }
    }
}

// ----------------------------------------------------------- 2 (d) defaults

/// Req 2 (d) / binding decision "defaults reproduce today's behaviour": a
/// default `PostConfig` is MSAA 4x, renders byte-identically to a fresh
/// renderer built with `AaMode::Msaa4` and to itself on a second frame; the
/// PBR renderer still starts single-sampled with anisotropy 1.
#[test]
fn req2d_defaults_unchanged_and_deterministic() {
    let ctx = need_gpu!();
    let lights = [PointLight::new([-1.5, -2.5, 2.0], [1.0; 3], 12.0, 50.0)];
    let cam = PbrCamera::look_at(
        [0.0, -3.0, 0.0],
        [0.0; 3],
        [0.0, 0.0, 1.0],
        30f32.to_radians(),
        1.0,
        0.1,
        20.0,
    );
    let mut renders = Vec::new();
    for config in [
        PostConfig::default(),
        PostConfig {
            aa: AaMode::Msaa4,
            ..PostConfig::default()
        },
    ] {
        let mut fr = FrameRenderer::new(ctx, N, N, config).unwrap();
        assert_eq!(fr.post().config().aa, AaMode::Msaa4);
        assert_eq!(fr.pbr().msaa_samples(), 4);
        let r = fr.aa_resolution();
        assert_eq!((r.requested, r.mode), (AaMode::Msaa4, AaMode::Msaa4));
        assert!(r.reason.is_none());
        let sphere = fr
            .pbr_mut()
            .upload_mesh(&MeshGeometry::uv_sphere(0.5, 64, 32))
            .unwrap();
        let mut d = DrawItem::new(sphere, IDENTITY, MaterialKind::CeramicPearl);
        d.double_sided = false;
        let draws = [d];
        let mut frame = FrameDesc::new(&cam, &lights, &draws);
        frame.clear = [0.18, 0.18, 0.18, 1.0];
        let first = fr.render(ctx, &frame, &[]).unwrap().ldr;
        let second = fr.render(ctx, &frame, &[]).unwrap().ldr;
        assert_eq!(first, second, "default render not deterministic");
        assert_eq!(fr.post().stats().aa_passes, 0);
        renders.push(first);
    }
    assert_eq!(renders[0], renders[1]);
    save_ldr("default_msaa4_sphere", &renders[0]);
    let pbr = PbrRenderer::new(ctx, 16, 16).unwrap();
    assert_eq!(pbr.msaa_samples(), 1);
    assert_eq!(pbr.anisotropy(), 1);
}

/// Req 2 (d): `PostConfig::neutral()` (AA off) is still the identity up to
/// 8-bit encoding.
#[test]
fn req2d_neutral_is_identity() {
    let ctx = need_gpu!();
    let img = image(64, |x, y| {
        [
            x as f32 / 64.0,
            y as f32 / 64.0,
            0.25 + 0.5 * ((x + y) % 2) as f32,
        ]
    });
    let input = HdrInput::from_image(ctx, &img).unwrap();
    let mut c = PostChain::new(ctx, 64, 64, wgpu::TextureFormat::Rgba8Unorm).unwrap();
    c.set_config(PostConfig::neutral());
    let out = run_chain(ctx, &mut c, &input);
    assert_eq!(c.stats().aa_passes, 0);
    for (got, p) in out.pixels.iter().zip(&img.pixels) {
        for k in 0..3 {
            assert!(got[k].abs_diff(srgb8(p[k])) <= 1, "{got:?} vs {p:?}");
        }
        assert_eq!(got[3], 255);
    }
}

// ----------------------------------------------------------- 2 (e) fallback

/// Req 2 (e) / AC (a) "unsupported counts fall back with a reported
/// reason": on the real adapter, `set_config_resolved` gives each mode's
/// resolution (supported → itself, no reason; otherwise the next lower
/// supported count with a reason); `set_msaa_samples` accepts exactly the
/// supported counts and refuses 3, 16 and unsupported counts without
/// changing state; `set_config` stays strict.
#[test]
fn req2e_fallback_with_reason_and_strict_set_config() {
    let ctx = need_gpu!();
    let caps = caps(ctx);
    let counts = caps.supported_sample_counts();
    assert!(counts.contains(&1), "{counts:?}");
    assert!(
        counts.contains(&4),
        "4x is required for the default: {counts:?}"
    );
    let mut fr = FrameRenderer::new(ctx, 64, 64, PostConfig::default()).unwrap();
    for mode in AaMode::ALL {
        let r = fr.set_config_resolved(cfg(mode)).unwrap();
        assert_eq!(r.requested, mode);
        if caps.check(mode).is_ok() {
            assert_eq!(r.mode, mode);
            assert!(r.reason.is_none(), "{mode:?}: {:?}", r.reason);
        } else {
            assert_eq!(r.mode, caps.resolve(mode).mode);
            assert!(r.reason.as_deref().is_some_and(|s| !s.is_empty()));
        }
        assert_eq!(fr.pbr().msaa_samples(), r.mode.samples());
    }
    if caps.check(AaMode::Msaa8).is_ok() {
        let r = fr.set_config_resolved(cfg(AaMode::Msaa8)).unwrap();
        assert_eq!((r.mode, r.reason.as_deref()), (AaMode::Msaa8, None));
    }
    // PbrRenderer: exactly the supported counts.
    let pbr = fr.pbr_mut();
    pbr.set_msaa_samples(4).unwrap();
    for bad in [0u32, 3, 5, 16, 32] {
        assert!(pbr.set_msaa_samples(bad).is_err(), "count {bad} accepted");
        assert_eq!(pbr.msaa_samples(), 4, "refused {bad} changed state");
    }
    for c in [1u32, 2, 4, 8] {
        let r = pbr.set_msaa_samples(c);
        if counts.contains(&c) {
            assert!(r.is_ok(), "supported {c}: {r:?}");
            assert_eq!(pbr.msaa_samples(), c);
        } else {
            assert!(r.is_err(), "unsupported {c} accepted");
            assert_ne!(pbr.msaa_samples(), c);
        }
    }
    // set_config is strict.
    let unsupported: Vec<AaMode> = AaMode::ALL
        .into_iter()
        .filter(|m| caps.check(*m).is_err())
        .collect();
    if unsupported.is_empty() {
        println!("every MSAA count is supported; strict check through count 16");
        assert!(fr.pbr_mut().set_msaa_samples(16).is_err());
    }
    for mode in unsupported {
        assert!(
            fr.set_config(cfg(mode)).is_err(),
            "set_config accepted unsupported {mode:?}"
        );
    }
    // Supported modes through the strict path.
    for mode in AaMode::ALL.into_iter().filter(|m| caps.check(*m).is_ok()) {
        fr.set_config(cfg(mode)).unwrap();
        assert_eq!(fr.pbr().msaa_samples(), mode.samples());
    }
}

// --------------------------------------------------------- 2 (f) anisotropy

/// Vertical stripes, 4 texels on / 4 off along u, constant along v (256²).
fn stripes() -> Vec<u8> {
    let mut v = Vec::with_capacity(256 * 256 * 4);
    for _y in 0..256u32 {
        for x in 0..256u32 {
            let c = if (x / 4) % 2 == 0 { 230 } else { 20 };
            v.extend_from_slice(&[c, c, c, 255]);
        }
    }
    v
}

/// A large plane at z = 0 (x in ±40, y in -2..80), one texture repeat per
/// 2 world units.
fn plane_mesh(r: &mut PbrRenderer) -> MeshId {
    let pos = [
        [-40.0f32, -2.0, 0.0],
        [40.0, -2.0, 0.0],
        [40.0, 80.0, 0.0],
        [-40.0, 80.0, 0.0],
    ];
    let uvs: Vec<[f32; 2]> = pos.iter().map(|p| [p[0] / 2.0, -p[1] / 2.0]).collect();
    let normals = [[0.0f32, 0.0, 1.0]; 4];
    r.upload_mesh_data_uv(&pos, &normals, &uvs, &[0, 1, 2, 0, 2, 3])
        .expect("plane")
}

fn stripe_material(r: &mut PbrRenderer, bytes: &[u8]) -> MaterialTexturesId {
    r.create_material_textures_pbr(&MaterialTextureSet {
        emissive: Some(TextureImage {
            width: 256,
            height: 256,
            rgba8: bytes,
            wrap: TextureWrap::Repeat,
        }),
        emissive_scale: 1.0,
        ..MaterialTextureSet::default()
    })
    .expect("material")
}

/// Camera 10° above the plane (axis 80° from the plane normal).
fn grazing_camera() -> PbrCamera {
    PbrCamera::look_at(
        [0.0, 0.0, 0.6],
        [0.0, 3.4, 0.0],
        [0.0, 0.0, 1.0],
        40f32.to_radians(),
        1.0,
        0.05,
        200.0,
    )
}

/// Camera straight above the plane (view along the normal), narrow field
/// so the footprint is isotropic everywhere; about 2.4 texels per pixel,
/// so the stripes (period 8 texels) stay resolved (no grazing).
fn frontal_camera() -> PbrCamera {
    PbrCamera::look_at(
        [0.3, 7.0, 14.0],
        [0.3, 7.0, 0.0],
        [0.0, 1.0, 0.0],
        10f32.to_radians(),
        1.0,
        0.1,
        50.0,
    )
}

fn render_plane(
    ctx: &GpuContext,
    r: &mut PbrRenderer,
    cam: &PbrCamera,
    mesh: MeshId,
    mat: MaterialTexturesId,
) -> HdrImage {
    let mut d = DrawItem::new(mesh, IDENTITY, MaterialKind::PlayfieldWood);
    d.material = MaterialParams::lambert([1.0; 3]);
    d.double_sided = true;
    let draws = [d];
    let mut f = FrameDesc::new(cam, &[], &draws);
    f.environment = Environment::BLACK;
    f.gi = [0.0; 4];
    f.clear = [0.0, 0.0, 0.0, 1.0];
    r.render_textured_to_image(ctx, &f, &[Some(mat)])
        .expect("render")
}

/// Rows of the far region of the grazing view (the horizon is at row ~33).
const FAR_ROWS: (u32, u32) = (38, 64);

/// Gradient energy (sum of squared neighbour differences of display codes)
/// over the far region.
fn far_energy(img: &HdrImage) -> f64 {
    let mut e = 0.0;
    for j in FAR_ROWS.0..FAR_ROWS.1 {
        for i in 4..img.width - 5 {
            let a = f64::from(srgb8(img.at(i, j)[0]));
            let b = f64::from(srgb8(img.at(i + 1, j)[0]));
            let c = f64::from(srgb8(img.at(i, j + 1)[0]));
            e += (a - b).powi(2) + (a - c).powi(2);
        }
    }
    e
}

/// Max difference (display codes, all channels) between two HDR images.
fn max_code_diff(a: &HdrImage, b: &HdrImage) -> u8 {
    assert_eq!((a.width, a.height), (b.width, b.height));
    a.pixels
        .iter()
        .zip(&b.pixels)
        .flat_map(|(p, q)| (0..3).map(move |k| srgb8(p[k]).abs_diff(srgb8(q[k]))))
        .max()
        .unwrap_or(0)
}

/// Req 2 (f): at a grazing angle the far texture is sharper with more
/// anisotropy (16x at least 10 % more gradient energy than 1x, energy
/// non-decreasing over 1, 2, 4, 8, 16 within 2 %), 1x is the default
/// render byte for byte, levels snap (5 → 4 behaves as 4, 0 → 1), and the
/// setting is live: the existing material changes without re-upload and
/// matches a renderer set to 16x before the upload; a material created
/// after `set_anisotropy(16)` also uses 16x.
#[test]
fn req2f_anisotropy_16x_sharper_than_1x_at_grazing_and_live() {
    let ctx = need_gpu!();
    let bytes = stripes();
    let cam = grazing_camera();
    let mut r = PbrRenderer::new(ctx, N, N).unwrap();
    assert_eq!(r.anisotropy(), 1);
    let mesh = plane_mesh(&mut r);
    let mat = stripe_material(&mut r, &bytes);
    let default = render_plane(ctx, &mut r, &cam, mesh, mat);
    save_hdr("aniso_grazing_default", &default);
    let mut by_level = Vec::new();
    for level in [1u32, 2, 4, 8, 16] {
        assert_eq!(u32::from(r.set_anisotropy(level)), level);
        assert_eq!(u32::from(r.anisotropy()), level);
        let img = render_plane(ctx, &mut r, &cam, mesh, mat);
        save_hdr(&format!("aniso_grazing_{level}x"), &img);
        let e = far_energy(&img);
        println!("anisotropy {level}x: far gradient energy {e:.0}");
        by_level.push((level, e, img));
    }
    assert_eq!(by_level[0].2, default, "1x differs from the default render");
    let e: Vec<f64> = by_level.iter().map(|b| b.1).collect();
    assert!(
        e[4] >= 1.10 * e[0],
        "16x ({}) not at least 10 % sharper than 1x ({})",
        e[4],
        e[0]
    );
    for w in e.windows(2) {
        assert!(w[1] >= w[0] * 0.98, "energy not monotone in level: {e:?}");
    }
    assert!(
        e[2] >= e[0] * 0.98 && e[2] <= e[4] * 1.02,
        "4x outside 1x..16x: {e:?}"
    );
    assert_ne!(by_level[4].2, by_level[0].2, "16x equals 1x");
    // Snapping.
    assert_eq!(r.set_anisotropy(5), 4);
    assert_eq!(r.anisotropy(), 4);
    let five = render_plane(ctx, &mut r, &cam, mesh, mat);
    assert!(
        max_code_diff(&five, &by_level[2].2) <= 1,
        "5 does not behave as 4"
    );
    assert_eq!(r.set_anisotropy(0), 1);
    assert_eq!(r.anisotropy(), 1);
    let zero = render_plane(ctx, &mut r, &cam, mesh, mat);
    assert!(
        max_code_diff(&zero, &default) <= 1,
        "0 does not behave as 1"
    );
    assert_eq!(r.set_anisotropy(1000), 16);
    // Live: the existing material at 16x equals a renderer set to 16x
    // before its upload; a material made after the change uses 16x.
    let mut fresh16 = PbrRenderer::new(ctx, N, N).unwrap();
    assert_eq!(fresh16.set_anisotropy(16), 16);
    let fmesh = plane_mesh(&mut fresh16);
    let fmat = stripe_material(&mut fresh16, &bytes);
    let want = render_plane(ctx, &mut fresh16, &cam, fmesh, fmat);
    let live = render_plane(ctx, &mut r, &cam, mesh, mat);
    assert!(
        max_code_diff(&live, &want) <= 1,
        "live 16x differs from fresh 16x"
    );
    assert!(
        max_code_diff(&live, &default) > 1,
        "live change had no effect"
    );
    let late = stripe_material(&mut r, &bytes);
    let late_img = render_plane(ctx, &mut r, &cam, mesh, late);
    assert!(
        max_code_diff(&late_img, &want) <= 1,
        "texture created after set_anisotropy(16) is not 16x"
    );
}

/// Req 2 (f): a near-frontal view (isotropic footprint) is unchanged by
/// the anisotropy level (1 LSB), and a scene without textured materials
/// renders byte-identically at 1x and 16x (no effect on other samplers).
#[test]
fn req2f_anisotropy_no_effect_frontal_or_untextured() {
    let ctx = need_gpu!();
    let bytes = stripes();
    let mut r = PbrRenderer::new(ctx, N, N).unwrap();
    let mesh = plane_mesh(&mut r);
    let mat = stripe_material(&mut r, &bytes);
    let cam = frontal_camera();
    let mut imgs = Vec::new();
    for level in [1u32, 4, 16] {
        r.set_anisotropy(level);
        let img = render_plane(ctx, &mut r, &cam, mesh, mat);
        save_hdr(&format!("aniso_frontal_{level}x"), &img);
        imgs.push(img);
    }
    // The stripes are visible (the view does minify but not to grey).
    let row: Vec<u8> = (0..N).map(|i| srgb8(imgs[0].at(i, N / 2)[0])).collect();
    let (lo, hi) = (row.iter().min().unwrap(), row.iter().max().unwrap());
    assert!(hi - lo > 40, "frontal stripes not resolved: {lo}..{hi}");
    // Driver control: the same stripes through a bare wgpu sampler at
    // anisotropy 1 and 16 with an isotropic 2.4-texels-per-pixel footprint.
    // On a driver whose anisotropic path is a different filter even for an
    // isotropic footprint, no renderer can keep a frontal view unchanged;
    // then the renderer may differ by no more than the driver itself (+1).
    let driver = driver_frontal_aniso_diff(ctx, &bytes);
    let allowed = if driver <= 1 { 1 } else { driver + 1 };
    println!("driver control: isotropic footprint, anisotropy 1 vs 16 differ by {driver} codes");
    for img in &imgs[1..] {
        let d = max_code_diff(img, &imgs[0]);
        assert!(
            d <= allowed,
            "frontal view changed by anisotropy: {d} codes (driver control {driver})"
        );
    }
    // No textured material: environment, lights and shadows only.
    let lights = [PointLight::new([-1.5, -2.5, 2.0], [1.0; 3], 12.0, 50.0)];
    let scam = PbrCamera::look_at(
        [0.0, -3.0, 0.5],
        [0.0; 3],
        [0.0, 0.0, 1.0],
        30f32.to_radians(),
        1.0,
        0.1,
        20.0,
    );
    let sphere = r
        .upload_mesh(&MeshGeometry::uv_sphere(0.5, 64, 32))
        .unwrap();
    let floor = plane_mesh(&mut r);
    let mut out = Vec::new();
    for level in [1u32, 16] {
        r.set_anisotropy(level);
        let mut floor_draw = DrawItem::new(floor, IDENTITY, MaterialKind::PlayfieldWood);
        floor_draw.double_sided = true;
        let mut model = IDENTITY;
        model[3][2] = 0.5;
        let draws = [
            DrawItem::new(sphere, model, MaterialKind::ChromeSteel),
            floor_draw,
        ];
        let mut f = FrameDesc::new(&scam, &lights, &draws);
        f.clear = [0.1, 0.1, 0.1, 1.0];
        out.push(r.render_to_image(ctx, &f).unwrap());
    }
    save_hdr("aniso_untextured", &out[0]);
    assert!(
        out[0] == out[1],
        "untextured scene changed with the anisotropy level"
    );
}

/// Driver control for the frontal check: renders the stripes with a bare
/// wgpu pipeline (no pin_render code in the sampling path) at an isotropic
/// 2.4 texels per pixel, once with a trilinear sampler at anisotropy 1 and
/// once at 16, and returns the largest display-code difference.
fn driver_frontal_aniso_diff(ctx: &GpuContext, bytes: &[u8]) -> u8 {
    let device = ctx.device();
    let queue = ctx.queue();
    let levels = generate_mips(bytes, 256, 256, true).expect("mips");
    let tex = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("kp234 control texture"),
        size: wgpu::Extent3d {
            width: 256,
            height: 256,
            depth_or_array_layers: 1,
        },
        mip_level_count: levels.len() as u32,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8UnormSrgb,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    });
    for (k, level) in levels.iter().enumerate() {
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &tex,
                mip_level: k as u32,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &level.rgba8,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(level.width * 4),
                rows_per_image: Some(level.height),
            },
            wgpu::Extent3d {
                width: level.width,
                height: level.height,
                depth_or_array_layers: 1,
            },
        );
    }
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
        label: Some("kp234 control"),
        source: wgpu::ShaderSource::Wgsl(
            "@group(0) @binding(0) var t: texture_2d<f32>;
             @group(0) @binding(1) var s: sampler;
             @vertex fn vs(@builtin(vertex_index) i: u32) -> @builtin(position) vec4<f32> {
                 let x = f32((i << 1u) & 2u);
                 let y = f32(i & 2u);
                 return vec4<f32>(x * 2.0 - 1.0, 1.0 - y * 2.0, 0.0, 1.0);
             }
             @fragment fn fs(@builtin(position) p: vec4<f32>) -> @location(0) vec4<f32> {
                 return textureSample(t, s, p.xy * (2.4 / 256.0) + vec2<f32>(0.013, 0.37));
             }"
            .into(),
        ),
    });
    let format = wgpu::TextureFormat::Rgba8UnormSrgb;
    let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
        label: Some("kp234 control"),
        layout: None,
        vertex: wgpu::VertexState {
            module: &module,
            entry_point: Some("vs"),
            compilation_options: Default::default(),
            buffers: &[],
        },
        primitive: wgpu::PrimitiveState::default(),
        depth_stencil: None,
        multisample: wgpu::MultisampleState::default(),
        fragment: Some(wgpu::FragmentState {
            module: &module,
            entry_point: Some("fs"),
            compilation_options: Default::default(),
            targets: &[Some(wgpu::ColorTargetState {
                format,
                blend: None,
                write_mask: wgpu::ColorWrites::ALL,
            })],
        }),
        multiview_mask: None,
        cache: None,
    });
    let mut out = Vec::new();
    for aniso in [1u16, 16] {
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("kp234 control"),
            address_mode_u: wgpu::AddressMode::Repeat,
            address_mode_v: wgpu::AddressMode::Repeat,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            mipmap_filter: wgpu::MipmapFilterMode::Linear,
            anisotropy_clamp: aniso,
            ..Default::default()
        });
        let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
            label: Some("kp234 control"),
            layout: &pipeline.get_bind_group_layout(0),
            entries: &[
                wgpu::BindGroupEntry {
                    binding: 0,
                    resource: wgpu::BindingResource::TextureView(&view),
                },
                wgpu::BindGroupEntry {
                    binding: 1,
                    resource: wgpu::BindingResource::Sampler(&sampler),
                },
            ],
        });
        let target = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("kp234 control target"),
            size: wgpu::Extent3d {
                width: N,
                height: N,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let tview = target.create_view(&wgpu::TextureViewDescriptor::default());
        let buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("kp234 control readback"),
            size: u64::from(N * N * 4),
            usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
            mapped_at_creation: false,
        });
        let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("kp234 control"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: &tview,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Clear(wgpu::Color::BLACK),
                        store: wgpu::StoreOp::Store,
                    },
                })],
                depth_stencil_attachment: None,
                timestamp_writes: None,
                occlusion_query_set: None,
                multiview_mask: None,
            });
            pass.set_pipeline(&pipeline);
            pass.set_bind_group(0, &bind, &[]);
            pass.draw(0..3, 0..1);
        }
        // N * 4 = 512 bytes per row: already a multiple of 256.
        enc.copy_texture_to_buffer(
            wgpu::TexelCopyTextureInfo {
                texture: &target,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            wgpu::TexelCopyBufferInfo {
                buffer: &buf,
                layout: wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(N * 4),
                    rows_per_image: Some(N),
                },
            },
            wgpu::Extent3d {
                width: N,
                height: N,
                depth_or_array_layers: 1,
            },
        );
        queue.submit([enc.finish()]);
        let (tx, rx) = std::sync::mpsc::channel();
        buf.map_async(wgpu::MapMode::Read, .., move |r| {
            let _ = tx.send(r);
        });
        wait_for_device(device, std::time::Duration::from_secs(60)).expect("device poll");
        rx.recv_timeout(std::time::Duration::from_secs(5))
            .expect("map callback")
            .expect("map ok");
        let bytes: Vec<u8> = buf.get_mapped_range(..).expect("mapped").to_vec();
        buf.unmap();
        out.push(bytes);
    }
    out[0]
        .iter()
        .zip(&out[1])
        .enumerate()
        .filter(|(k, _)| k % 4 != 3)
        .map(|(_, (a, b))| a.abs_diff(*b))
        .max()
        .unwrap_or(0)
}
