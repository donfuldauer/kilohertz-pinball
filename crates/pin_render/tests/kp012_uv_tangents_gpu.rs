//! #92 KP-012 implementer GPU tests: the UV0 + tangent vertex path
//! (`PbrRenderer::upload_mesh_data_uv`, REQ-VIS-003, REQ-VIS-004, docs/SPEC.md
//! §7.4) on a real adapter, under image policy D30: analytic pixel
//! assertions first (background exact, coverage against the projected
//! silhouette), then exact byte equality with the same mesh uploaded through
//! the position + normal path (UV and tangent are not shaded yet, so the two
//! must render bit for bit the same).
//!
//! Without an adapter every test prints a SKIP note and passes, unless
//! `PIN_REQUIRE_GPU=1`.
#![cfg(feature = "gpu-tests")]

use std::sync::OnceLock;

use pin_render::gpu::{GpuContext, context_for_tests};
use pin_render::pbr::math::{IDENTITY, Mat4, PbrCamera, translation};
use pin_render::pbr::{
    DrawItem, Environment, ExternalTarget, FrameDesc, HDR_FORMAT, HdrImage, MaterialKind,
    MeshGeometry, MeshId, PbrRenderer, PointLight, generate_tangents,
};

const SIZE: u32 = 128;
const CLEAR: [f32; 4] = [0.1, 0.2, 0.3, 1.0];
const SPHERE_R: f32 = 0.5;
const CAM_DIST: f32 = 3.0;
const FOV_DEG: f32 = 35.0;

fn gpu() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("kp012_uv_tangents_gpu"))
        .as_ref()
}

/// Camera on −y looking at the origin, z up.
fn camera() -> PbrCamera {
    PbrCamera::look_at(
        [0.0, -CAM_DIST, 0.0],
        [0.0; 3],
        [0.0, 0.0, 1.0],
        FOV_DEG.to_radians(),
        1.0,
        0.1,
        20.0,
    )
}

fn lights() -> [PointLight; 2] {
    [
        PointLight::new([-1.5, -2.5, 2.0], [1.0; 3], 12.0, 50.0),
        PointLight::new([1.0, -1.5, 1.0], [0.4, 0.6, 1.0], 6.0, 30.0),
    ]
}

/// u = s / segments, v = r / rings (the vertex order of `uv_sphere`).
fn sphere_uvs(segments: u32, rings: u32) -> Vec<[f32; 2]> {
    let mut uvs = Vec::new();
    for r in 0..=rings {
        for s in 0..=segments {
            uvs.push([s as f32 / segments as f32, r as f32 / rings as f32]);
        }
    }
    uvs
}

fn quad_uvs(q: &MeshGeometry, size: f32) -> Vec<[f32; 2]> {
    q.positions
        .iter()
        .map(|p| [p[0] / size + 0.5, p[1] / size + 0.5])
        .collect()
}

/// Uploads the test sphere and quad, either through the old position +
/// normal path or through `upload_mesh_data_uv`.
fn upload(r: &mut PbrRenderer, uv: bool) -> (MeshId, MeshId) {
    let (segs, rings) = (32, 16);
    let sphere = MeshGeometry::uv_sphere(SPHERE_R, segs, rings);
    let quad = MeshGeometry::quad(1.0);
    if uv {
        let s = r
            .upload_mesh_data_uv(
                &sphere.positions,
                &sphere.normals,
                &sphere_uvs(segs, rings),
                &sphere.indices,
            )
            .expect("uv sphere");
        let q = r
            .upload_mesh_data_uv(
                &quad.positions,
                &quad.normals,
                &quad_uvs(&quad, 1.0),
                &quad.indices,
            )
            .expect("uv quad");
        (s, q)
    } else {
        (
            r.upload_mesh(&sphere).expect("sphere"),
            r.upload_mesh(&quad).expect("quad"),
        )
    }
}

/// The quad rotated to face +y (away from the camera on −y): only its back
/// face is visible.
const FACE_AWAY: Mat4 = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, -1.0, 0.0, 0.0],
    [-0.6, 0.3, 0.0, 1.0],
];
/// A mirrored transform (negative determinant) facing the camera.
const MIRRORED: Mat4 = [
    [-1.0, 0.0, 0.0, 0.0],
    [0.0, 0.0, -1.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.6, 0.3, 0.0, 1.0],
];

/// Two-sided, mirrored and transparent draws of both meshes.
fn mixed_draws(sphere: MeshId, quad: MeshId) -> Vec<DrawItem> {
    vec![
        DrawItem::new(quad, FACE_AWAY, MaterialKind::PlayfieldWood).with_double_sided(true),
        DrawItem::new(quad, MIRRORED, MaterialKind::PlayfieldWood),
        DrawItem::new(quad, MIRRORED, MaterialKind::ChromeSteel).with_double_sided(true),
        DrawItem::new(
            sphere,
            translation([0.0, -0.8, 0.0]),
            MaterialKind::ClearAcrylic,
        ),
        DrawItem::new(
            sphere,
            translation([0.25, -0.6, 0.15]),
            MaterialKind::ClearAcrylic,
        )
        .with_double_sided(true),
    ]
}

fn frame<'a>(cam: &'a PbrCamera, lights: &'a [PointLight], draws: &'a [DrawItem]) -> FrameDesc<'a> {
    let mut f = FrameDesc::new(cam, lights, draws);
    f.clear = CLEAR;
    f
}

/// Exact bit pattern of every channel of every pixel.
fn bits(img: &HdrImage) -> Vec<u32> {
    img.pixels
        .iter()
        .flat_map(|p| p.iter().map(|c| c.to_bits()))
        .collect()
}

/// The clear colour as stored in the Rgba16Float target.
fn is_clear(p: [f32; 4]) -> bool {
    p.iter()
        .zip(CLEAR)
        .all(|(&a, b)| (a - b).abs() <= 1e-3 * b.max(1e-3))
}

/// Renders the lit sphere and the mixed scene with `samples` MSAA samples,
/// with the meshes uploaded through the old or the UV path.
fn render_scenes(ctx: &GpuContext, uv: bool, samples: u32) -> (HdrImage, HdrImage) {
    let mut r = PbrRenderer::new(ctx, SIZE, SIZE).expect("renderer");
    r.set_msaa_samples(samples).expect("msaa");
    let (sphere, quad) = upload(&mut r, uv);
    let cam = camera();
    let lights = lights();
    let lit = [DrawItem::new(sphere, IDENTITY, MaterialKind::CeramicPearl)];
    let a = r
        .render_to_image(ctx, &frame(&cam, &lights, &lit))
        .expect("sphere render");
    let mixed = mixed_draws(sphere, quad);
    let b = r
        .render_to_image(ctx, &frame(&cam, &lights, &mixed))
        .expect("mixed render");
    assert_eq!(r.stats().draws_skipped, 0, "no draw may be skipped");
    (a, b)
}

/// D30 (a): the lit sphere covers the analytic projected disc, everything
/// outside it is the exact clear colour, and every pixel is finite.
fn assert_sphere_analytic(img: &HdrImage, what: &str) {
    assert!(
        img.pixels.iter().flatten().all(|c| c.is_finite()),
        "{what}: non-finite pixel"
    );
    // Angular radius of the sphere seen from CAM_DIST, in pixels.
    let half = (0.5 * FOV_DEG.to_radians()).tan();
    let ang = (SPHERE_R / CAM_DIST).asin().tan();
    let r_px = ang / half * SIZE as f32 * 0.5;
    let c = SIZE as f32 * 0.5;
    let mut covered = 0u32;
    for y in 0..SIZE {
        for x in 0..SIZE {
            let d = ((x as f32 + 0.5 - c).powi(2) + (y as f32 + 0.5 - c).powi(2)).sqrt();
            let p = img.at(x, y);
            if d > r_px + 1.5 {
                assert!(is_clear(p), "{what}: ({x},{y}) outside the disc is {p:?}");
            }
            if d < r_px - 1.5 {
                assert!(!is_clear(p), "{what}: ({x},{y}) inside the disc is clear");
            }
            if !is_clear(p) {
                covered += 1;
            }
        }
    }
    let area = core::f32::consts::PI * r_px * r_px;
    assert!(
        (covered as f32 - area).abs() < 0.05 * area,
        "{what}: {covered} covered pixels vs analytic disc {area}"
    );
    // The lit (light from the upper left) side is brighter than the far side.
    let lum = |p: [f32; 4]| 0.2126 * p[0] + 0.7152 * p[1] + 0.0722 * p[2];
    let lit = lum(img.at((c - 0.5 * r_px) as u32, (c - 0.5 * r_px) as u32));
    let dim = lum(img.at((c + 0.5 * r_px) as u32, (c + 0.5 * r_px) as u32));
    assert!(lit > dim, "{what}: lit side {lit} not brighter than {dim}");
}

/// D30 (a) for the mixed scene: finite, the corners are the clear colour,
/// and the drawn objects cover pixels.
fn assert_mixed_analytic(img: &HdrImage, what: &str) {
    assert!(
        img.pixels.iter().flatten().all(|c| c.is_finite()),
        "{what}: non-finite pixel"
    );
    for (x, y) in [(0, 0), (SIZE - 1, 0), (0, SIZE - 1), (SIZE - 1, SIZE - 1)] {
        assert!(
            is_clear(img.at(x, y)),
            "{what}: corner ({x},{y}) {:?}",
            img.at(x, y)
        );
    }
    let drawn = img.pixels.iter().filter(|p| !is_clear(**p)).count();
    assert!(drawn > 1000, "{what}: only {drawn} pixels drawn");
}

/// REQ-VIS-003 / REQ-VIS-004 (#92 deliverable 3): a mesh uploaded with
/// `upload_mesh_data_uv` renders to exactly the same HDR bytes as the same
/// mesh uploaded with `upload_mesh` (lit sphere; two-sided, mirrored and
/// transparent quads and spheres), without and with 4× MSAA.
#[test]
fn req_vis_003_004_uv_path_renders_byte_identical_to_old_path() {
    let Some(ctx) = gpu() else { return };
    for samples in [1, 4] {
        let (old_sphere, old_mixed) = render_scenes(ctx, false, samples);
        let (uv_sphere, uv_mixed) = render_scenes(ctx, true, samples);
        assert_sphere_analytic(&old_sphere, "old sphere");
        assert_sphere_analytic(&uv_sphere, "uv sphere");
        assert_mixed_analytic(&old_mixed, "old mixed");
        assert_mixed_analytic(&uv_mixed, "uv mixed");
        assert!(
            bits(&old_sphere) == bits(&uv_sphere),
            "MSAA {samples}: lit sphere differs between the layouts"
        );
        assert!(
            bits(&old_mixed) == bits(&uv_mixed),
            "MSAA {samples}: mixed scene differs between the layouts"
        );
    }
}

/// REQ-VIS-003 / REQ-VIS-004: a renderer holding both layouts draws them
/// interleaved in one frame (pipeline switches between the families), and
/// the result equals the all-old-layout frame bit for bit.
#[test]
fn req_vis_003_004_mixed_layouts_in_one_frame() {
    let Some(ctx) = gpu() else { return };
    let cam = camera();
    let lights = lights();
    let render = |interleave: bool| {
        let mut r = PbrRenderer::new(ctx, SIZE, SIZE).expect("renderer");
        let (old_s, old_q) = upload(&mut r, false);
        let (uv_s, uv_q) = upload(&mut r, true);
        let (s1, q1, s2, q2) = if interleave {
            (old_s, uv_q, uv_s, old_q)
        } else {
            (old_s, old_q, old_s, old_q)
        };
        let mut draws = mixed_draws(s1, q1);
        draws.extend(mixed_draws(s2, q2).into_iter().map(|mut d| {
            d.model[3][2] -= 0.4;
            d
        }));
        let img = r
            .render_to_image(ctx, &frame(&cam, &lights, &draws))
            .expect("render");
        assert_eq!(r.stats().draws_skipped, 0);
        img
    };
    let mixed = render(true);
    let old = render(false);
    assert_mixed_analytic(&mixed, "interleaved layouts");
    assert!(bits(&mixed) == bits(&old), "interleaved layouts differ");
}

/// REQ-VIS-003 / REQ-VIS-004 (#92 deliverable 4): UV meshes draw with the
/// double-sided, transparent and mirrored combinations, with MSAA, and into
/// an external target (the probe-capture path), without a wgpu validation
/// error; MSAA enabled before and after the first UV upload both work.
#[test]
fn req_vis_003_004_uv_mesh_flags_raise_no_validation_error() {
    let Some(ctx) = gpu() else { return };
    let device = ctx.device();
    let scope = device.push_error_scope(wgpu::ErrorFilter::Validation);
    let cam = camera();
    let lights = lights();

    // MSAA enabled before the first UV upload.
    let mut early = PbrRenderer::new(ctx, SIZE, SIZE).expect("renderer");
    early.set_msaa_samples(4).expect("msaa");
    let (s, q) = upload(&mut early, true);
    let draws = mixed_draws(s, q);
    let img = early
        .render_to_image(ctx, &frame(&cam, &lights, &draws))
        .expect("render");
    assert_mixed_analytic(&img, "msaa-first");

    // MSAA enabled after the first UV upload, then switched off again.
    let mut late = PbrRenderer::new(ctx, SIZE, SIZE).expect("renderer");
    let (s, q) = upload(&mut late, true);
    let draws = mixed_draws(s, q);
    late.set_msaa_samples(4).expect("msaa");
    let img4 = late
        .render_to_image(ctx, &frame(&cam, &lights, &draws))
        .expect("render");
    assert_mixed_analytic(&img4, "msaa-late");
    assert!(
        bits(&img4) == bits(&img),
        "MSAA renders differ by upload order"
    );
    late.set_msaa_samples(1).expect("msaa off");
    let img1 = late
        .render_to_image(ctx, &frame(&cam, &lights, &draws))
        .expect("render");
    assert_mixed_analytic(&img1, "msaa-off");

    // External target (probe faces use this path).
    let make = |format, label| {
        device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: Some(label),
            size: wgpu::Extent3d {
                width: 64,
                height: 64,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT,
            view_formats: &[],
        })
    };
    let color = make(HDR_FORMAT, "kp012 external colour");
    let depth = make(pin_render::pbr::DEPTH_FORMAT, "kp012 external depth");
    let color_view = color.create_view(&Default::default());
    let depth_view = depth.create_view(&Default::default());
    let target = ExternalTarget {
        color: &color_view,
        depth: &depth_view,
        width: 64,
        height: 64,
    };
    let mut encoder = device.create_command_encoder(&Default::default());
    late.encode_to_target(&mut encoder, &frame(&cam, &lights, &draws), &target);
    ctx.queue().submit([encoder.finish()]);

    assert_eq!(late.stats().draws_skipped, 0);
    let error = pollster::block_on(scope.pop());
    assert!(error.is_none(), "wgpu validation error: {error:?}");
}

/// REQ-VIS-003 / REQ-VIS-004: `upload_mesh_data_uv` refuses malformed
/// meshes with `InvalidArgument` (like `generate_tangents`) and an unknown
/// mesh id is still skipped and counted.
#[test]
fn req_vis_003_004_upload_uv_rejects_bad_meshes() {
    let Some(ctx) = gpu() else { return };
    let mut r = PbrRenderer::new(ctx, 16, 16).expect("renderer");
    let q = MeshGeometry::quad(1.0);
    let uvs = quad_uvs(&q, 1.0);
    let bad = |e| matches!(e, Err(pin_render::gpu::GpuError::InvalidArgument(_)));
    assert!(bad(r.upload_mesh_data_uv(
        &q.positions,
        &q.normals,
        &uvs[..3],
        &q.indices
    )));
    assert!(bad(r.upload_mesh_data_uv(
        &q.positions,
        &q.normals,
        &uvs,
        &[0, 1, 9]
    )));
    assert!(bad(r.upload_mesh_data_uv(
        &q.positions,
        &q.normals,
        &uvs,
        &[0, 1]
    )));
    assert!(bad(r.upload_mesh_data_uv(&[], &[], &[], &[0, 0, 0])));
    // The tangents the upload uses are the CPU ones.
    let t = generate_tangents(&q.positions, &q.normals, &uvs, &q.indices).expect("tangents");
    assert!(t.iter().all(|v| *v == [1.0, 0.0, 0.0, 1.0]));
    let id = r
        .upload_mesh_data_uv(&q.positions, &q.normals, &uvs, &q.indices)
        .expect("upload");
    let cam = camera();
    let ghost = {
        // An id past every upload: the next one a fresh renderer would hand out.
        let mut other = PbrRenderer::new(ctx, 16, 16).expect("renderer");
        for _ in 0..3 {
            other.upload_mesh(&q).expect("upload");
        }
        other.upload_mesh(&q).expect("upload")
    };
    let draws = [
        DrawItem::new(id, IDENTITY, MaterialKind::PlayfieldWood),
        DrawItem::new(ghost, IDENTITY, MaterialKind::PlayfieldWood),
        DrawItem::new(ghost, IDENTITY, MaterialKind::ClearAcrylic),
    ];
    let mut f = FrameDesc::new(&cam, &[], &draws);
    f.environment = Environment::BLACK;
    r.render_to_image(ctx, &f).expect("render");
    assert_eq!(r.stats().draws_skipped, 2);
}
