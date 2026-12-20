//! Swept (sample-masked) draws on a real adapter at 4× MSAA: analytic
//! pixel assertions. Four copies of a draw at one pose, one per sample,
//! resolve to exactly the image of the single draw (so a part at rest is
//! never smeared), and four copies at instants spread over a turn of Δ
//! about a pivot blur its edges over the predicted arc. SKIP without an
//! adapter unless PIN_REQUIRE_GPU=1.

use super::math::{Mat4, PbrCamera, mul};
use super::{
    DrawItem, Environment, FrameDesc, HdrImage, MaterialParams, MeshGeometry, PbrRenderer,
};
use crate::gpu::shared_context_for_tests;

const W: u32 = 512;
const H: u32 = 512;
/// Camera height over the pivot (m) and vertical field of view.
const EYE_Z: f32 = 0.5;
const FOV_DEG: f32 = 50.0;

fn emissive_white() -> MaterialParams {
    MaterialParams {
        base_color: [0.0, 0.0, 0.0, 1.0],
        emissive: [1.0; 3],
        ..MaterialParams::lambert([0.0; 3])
    }
}

/// A paddle: the unit quad scaled to `len` × `width`, from the pivot along
/// +x, turned by `angle` about +z through the origin.
fn paddle(angle: f32, len: f32, width: f32) -> Mat4 {
    let (s, c) = angle.sin_cos();
    let turn: Mat4 = [
        [c, s, 0.0, 0.0],
        [-s, c, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.0, 0.0, 0.0, 1.0],
    ];
    let place: Mat4 = [
        [len, 0.0, 0.0, 0.0],
        [0.0, width, 0.0, 0.0],
        [0.0, 0.0, 1.0, 0.0],
        [0.5 * len, 0.0, 0.0, 1.0],
    ];
    mul(&turn, &place)
}

fn item(mesh: super::MeshId, model: Mat4) -> DrawItem {
    DrawItem {
        mesh,
        model,
        material: emissive_white(),
        transparent: false,
        emission: 0.0,
        double_sided: true,
    }
}

/// Pixels per metre on the z = 0 plane straight under the camera.
fn px_per_m() -> f32 {
    0.5 * H as f32 / (EYE_Z * (0.5 * FOV_DEG.to_radians()).tan())
}

fn render(r: &mut PbrRenderer, draws: &[DrawItem], masks: &[(usize, u32)]) -> HdrImage {
    let ctx = shared_context_for_tests("swept_gpu_tests").unwrap();
    let cam = PbrCamera::look_at(
        [0.0, 0.0, EYE_Z],
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        FOV_DEG.to_radians(),
        1.0,
        0.05,
        2.0,
    );
    r.set_sample_masks(masks);
    r.render_to_image(
        ctx,
        &FrameDesc {
            camera: &cam,
            lights: &[],
            draws,
            environment: Environment::BLACK,
            gi: [0.0; 4],
            clear: [0.0, 0.0, 0.0, 1.0],
        },
    )
    .unwrap()
}

/// Bilinear red channel at image position (x, y) (pixel centres at +0.5).
fn sample(img: &HdrImage, x: f32, y: f32) -> f32 {
    let (fx, fy) = (x - 0.5, y - 0.5);
    let (x0, y0) = (fx.floor() as u32, fy.floor() as u32);
    let (tx, ty) = (fx - fx.floor(), fy - fy.floor());
    let p = |i: u32, j: u32| img.at(i, j)[0];
    let top = p(x0, y0) * (1.0 - tx) + p(x0 + 1, y0) * tx;
    let bottom = p(x0, y0 + 1) * (1.0 - tx) + p(x0 + 1, y0 + 1) * tx;
    top * (1.0 - ty) + bottom * ty
}

/// At rest (zero sweep) the four copies, one per sample, give exactly the
/// single draw's image; with no masks set, or the masks cleared again, the
/// renderer draws as before; and the copy for sample 0 alone stands for
/// the swept part at one sample per pixel.
#[test]
fn swept_copies_at_one_pose_equal_the_single_draw() {
    let Some(ctx) = shared_context_for_tests("swept_gpu_tests") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, W, H).unwrap();
    r.set_msaa_samples(4).unwrap();
    assert!(r.sample_masks_supported());
    let quad = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let model = paddle(0.37, 0.3, 0.05);
    let single = render(&mut r, &[item(quad, model)], &[]);
    let copies = [item(quad, model); 4];
    let masks = [(0, 1), (1, 2), (2, 4), (3, 8)];
    let swept = render(&mut r, &copies, &masks);
    assert_eq!(swept.pixels, single.pixels, "copies at one pose");
    let again = render(&mut r, &[item(quad, model)], &[]);
    assert_eq!(again.pixels, single.pixels, "masks cleared");
    // One sample per pixel: only the sample-0 copy is drawn.
    let mut one = PbrRenderer::new(ctx, W, H).unwrap();
    assert!(!one.sample_masks_supported());
    let plain = render(&mut one, &[item(quad, model)], &[]);
    let swept_one = render(&mut one, &copies, &masks);
    assert_eq!(swept_one.pixels, plain.pixels, "one sample");
}

/// A paddle turned by Δ = 0.12 rad over the exposure (copies at
/// Δ·(k + ½)/4, k = 0..3): along a circle of radius ρ about the pivot,
/// each edge is a ramp in four steps of a quarter from 0 to full, and the
/// distance between its 12.5 % and 87.5 % points is the arc of the copies'
/// spread, ¾·Δ·ρ, within 1.5 px; the middle is fully covered.
#[test]
fn swept_copies_blur_the_edges_over_the_predicted_arc() {
    let Some(ctx) = shared_context_for_tests("swept_gpu_tests") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, W, H).unwrap();
    r.set_msaa_samples(4).unwrap();
    let quad = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let sweep = 0.12f32;
    let (len, width) = (0.3, 0.08);
    let copies: Vec<DrawItem> = (0..4)
        .map(|k| item(quad, paddle(sweep * (k as f32 + 0.5) / 4.0, len, width)))
        .collect();
    let masks: Vec<(usize, u32)> = (0..4).map(|k| (k, 1u32 << k)).collect();
    let img = render(&mut r, &copies, &masks);
    let scale = px_per_m();
    let centre = [0.5 * W as f32, 0.5 * H as f32];
    for rho in [0.12f32, 0.2] {
        // Image y grows downwards; world +y is up the image.
        let at = |a: f32| {
            sample(
                &img,
                centre[0] + rho * a.cos() * scale,
                centre[1] - rho * a.sin() * scale,
            )
        };
        let steps = 4000;
        let lo = -0.6f32;
        let hi = 0.8f32;
        let profile: Vec<(f32, f32)> = (0..=steps)
            .map(|i| {
                let a = lo + (hi - lo) * i as f32 / steps as f32;
                (a, at(a))
            })
            .collect();
        let peak = profile.iter().map(|p| p.1).fold(0.0f32, f32::max);
        assert!(
            (peak - 1.0).abs() < 1e-3,
            "full cover in the middle: {peak}"
        );
        let rising = |level: f32| profile.iter().find(|p| p.1 >= level).unwrap().0;
        let falling = |level: f32| profile.iter().rev().find(|p| p.1 >= level).unwrap().0;
        let arc = |a: f32, b: f32| (b - a).abs() * rho * scale;
        let want = 0.75 * sweep * rho * scale;
        let lead = arc(falling(0.875), falling(0.125));
        let trail = arc(rising(0.125), rising(0.875));
        println!("rho {rho}: ramps {trail:.2} / {lead:.2} px, predicted {want:.2} px");
        assert!(
            (trail - want).abs() <= 1.5,
            "trailing ramp {trail} px vs {want}"
        );
        assert!(
            (lead - want).abs() <= 1.5,
            "leading ramp {lead} px vs {want}"
        );
        // Four steps: the quarter levels each hold over about a quarter
        // of the ramp.
        let mid = rising(0.375);
        let mid_want = rising(0.125) + 0.25 * sweep;
        assert!(
            arc(mid, mid_want) <= 1.5,
            "second step at {mid}, predicted {mid_want}"
        );
    }
}

/// Every pipeline a 4× MSAA renderer can need exists once it is set up
/// (sample count, meshes of both layouts, a material, a ball): drawing the
/// first swept frame afterwards builds no pipeline, so a part that starts
/// to move during play never stalls presentation on a shader compile.
/// Before, the masked pipelines were compiled on the first swept frame.
#[test]
fn the_first_swept_frame_builds_no_pipeline() {
    let Some(ctx) = shared_context_for_tests("swept_gpu_tests") else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, W, H).unwrap();
    r.set_msaa_samples(4).unwrap();
    let quad = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let q = MeshGeometry::quad(1.0);
    let uvs: Vec<[f32; 2]> = q.positions.iter().map(|p| [p[0], p[1]]).collect();
    let uv = r
        .upload_mesh_data_uv(&q.positions, &q.normals, &uvs, &q.indices)
        .unwrap();
    let white = [255u8; 16];
    let tex = super::TextureImage {
        rgba8: &white,
        width: 2,
        height: 2,
        wrap: super::TextureWrap::Clamp,
    };
    r.create_material_textures(Some(tex), None, 0.0).unwrap();
    r.upload_ball_sphere(&MeshGeometry::uv_sphere(0.01, 8, 4))
        .unwrap();
    assert!(r.sample_masks_supported());
    let model = paddle(0.37, 0.3, 0.05);
    let _ = render(&mut r, &[item(quad, model), item(uv, model)], &[]);
    let built = r.pipeline_count();
    let copies: Vec<DrawItem> = (0..4)
        .flat_map(|k| {
            let m = paddle(0.37 + 0.03 * k as f32, 0.3, 0.05);
            [item(quad, m), item(uv, m)]
        })
        .collect();
    let masks: Vec<(usize, u32)> = (0..8).map(|i| (i, 1u32 << (i / 2))).collect();
    let _ = render(&mut r, &copies, &masks);
    assert_eq!(r.pipeline_count(), built, "pipelines built during play");
}

/// A device that rejects the masked pipelines (here: a forward module
/// without their entry points) degrades: no error escapes to wgpu's
/// panicking handler, masked draws are reported unsupported, and a swept
/// frame draws only the sample-0 copy, exactly like one sample per pixel.
#[test]
fn rejected_masked_pipelines_degrade_to_the_sample_zero_copy() {
    let Some(ctx) = shared_context_for_tests("swept_gpu_tests") else {
        return;
    };
    let source = super::forward_source_for(
        ctx.adapter_info().backend,
        ctx.device().limits().max_storage_buffers_per_shader_stage >= 2,
    )
    .replace("fn fs_opaque_masked(", "fn fs_opaque_masked_gone(")
    .replace("fn fs_opaque_tex_masked(", "fn fs_opaque_tex_masked_gone(");
    let mut r = PbrRenderer::with_forward_source(ctx, W, H, &source).unwrap();
    r.set_msaa_samples(4).unwrap();
    let quad = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let model = paddle(0.37, 0.3, 0.05);
    let single = render(&mut r, &[item(quad, model)], &[]);
    let mut copies = [item(quad, model); 4];
    for (k, c) in copies.iter_mut().enumerate().skip(1) {
        c.model = paddle(0.37 + 0.2 * k as f32, 0.3, 0.05);
    }
    let masks = [(0, 1), (1, 2), (2, 4), (3, 8)];
    let swept = render(&mut r, &copies, &masks);
    assert!(!r.sample_masks_supported());
    assert_eq!(swept.pixels, single.pixels, "only the sample-0 copy");
}
