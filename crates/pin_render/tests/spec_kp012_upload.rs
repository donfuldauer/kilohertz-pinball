//! KP-012 / #92 Independent Tester GPU spec tests: `upload_mesh_data_uv` renders exactly like
//! `upload_mesh_data` (nothing samples UV or tangent yet). REQ-VIS-003, REQ-VIS-004
//! (docs/SPEC.md section 7.4). Analytic pixel checks first (D30 / R12), then bit equality.
#![cfg(feature = "gpu-tests")]

use std::f32::consts::PI;
use std::sync::OnceLock;

use pin_render::gpu::{GpuContext, context_for_tests};
use pin_render::pbr::math::{IDENTITY, Mat4, PbrCamera};
use pin_render::pbr::{
    DrawItem, Environment, FrameDesc, HdrImage, MaterialKind, MaterialParams, MeshGeometry, MeshId,
    PbrRenderer, PointLight,
};

const SIZE: u32 = 64;
const CLEAR: [f32; 4] = [0.1, 0.2, 0.3, 1.0];
const ALBEDO: [f32; 3] = [0.8, 0.6, 0.4];

fn gpu() -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests("spec_kp012_upload"))
        .as_ref()
}

fn camera() -> PbrCamera {
    PbrCamera::look_at(
        [0.0, 0.0, 3.0],
        [0.0, 0.0, 0.0],
        [0.0, 1.0, 0.0],
        45.0f32.to_radians(),
        1.0,
        0.1,
        10.0,
    )
}

fn light() -> PointLight {
    PointLight::new([0.0, 0.0, 3.0], [1.0, 1.0, 1.0], 10.0, 10.0)
}

fn render(ctx: &GpuContext, r: &mut PbrRenderer, draws: &[DrawItem]) -> HdrImage {
    let cam = camera();
    let lights = [light()];
    let mut frame = FrameDesc::new(&cam, &lights, draws);
    frame.environment = Environment::BLACK;
    frame.gi = [0.0; 4];
    frame.clear = CLEAR;
    let img = r.render_to_image(ctx, &frame).expect("render_to_image");
    assert!(img.pixels.iter().all(|p| p.iter().all(|c| c.is_finite())));
    img
}

fn assert_bit_identical(a: &HdrImage, b: &HdrImage, what: &str) {
    assert_eq!(a.pixels.len(), b.pixels.len());
    for (i, (x, y)) in a.pixels.iter().zip(&b.pixels).enumerate() {
        for c in 0..4 {
            assert_eq!(
                x[c].to_bits(),
                y[c].to_bits(),
                "{what}: pixel {i} channel {c}"
            );
        }
    }
}

fn spherical_uvs(g: &MeshGeometry) -> Vec<[f32; 2]> {
    g.positions
        .iter()
        .map(|p| {
            let l = (p[0] * p[0] + p[1] * p[1] + p[2] * p[2]).sqrt().max(1e-6);
            [
                p[1].atan2(p[0]) / (2.0 * PI) + 0.5,
                (p[2] / l).clamp(-1.0, 1.0).acos() / PI,
            ]
        })
        .collect()
}

fn planar_uvs(g: &MeshGeometry) -> Vec<[f32; 2]> {
    g.positions
        .iter()
        .map(|p| [p[0] + 0.5, p[1] + 0.5])
        .collect()
}

fn upload_pair(r: &mut PbrRenderer, g: &MeshGeometry, uvs: &[[f32; 2]]) -> (MeshId, MeshId) {
    let old = r
        .upload_mesh_data(&g.positions, &g.normals, &g.indices)
        .expect("old upload");
    let new = r
        .upload_mesh_data_uv(&g.positions, &g.normals, uvs, &g.indices)
        .expect("uv upload");
    (old, new)
}

fn variants(mesh: MeshId, material: MaterialKind) -> Vec<(&'static str, DrawItem)> {
    let mut base = DrawItem::new(mesh, IDENTITY, material);
    base.material = MaterialParams::lambert(ALBEDO);
    let mut mirrored: Mat4 = IDENTITY;
    mirrored[0][0] = -1.0;
    let trans = DrawItem::new(mesh, IDENTITY, MaterialKind::ClearAcrylic);
    vec![
        ("single", base),
        ("double_sided", base.with_double_sided(true)),
        (
            "mirrored",
            DrawItem {
                model: mirrored,
                ..base
            },
        ),
        (
            "mirrored_double_sided",
            DrawItem {
                model: mirrored,
                ..base
            }
            .with_double_sided(true),
        ),
        ("transparent", trans),
        ("transparent_double_sided", trans.with_double_sided(true)),
    ]
}

/// REQ-VIS-003 / REQ-VIS-004 (D30 analytic first): the old-path sphere is not blank; its
/// centre pixel matches Lambert radiance at the +z pole, then UV upload is bit-identical
/// for every draw variant (single, two-sided, mirrored, transparent).
#[test]
fn req_vis_003_uv_upload_renders_bit_identical_sphere() {
    let Some(ctx) = gpu() else { return };
    let mut r = PbrRenderer::new(ctx, SIZE, SIZE).expect("renderer");
    let g = MeshGeometry::uv_sphere(1.0, 48, 24);
    let (old, new) = upload_pair(&mut r, &g, &spherical_uvs(&g));

    let base_old = variants(old, MaterialKind::CeramicPearl);
    let img = render(ctx, &mut r, &[base_old[0].1]);
    let c = img.at(SIZE / 2, SIZE / 2);
    // Hit point (0,0,1), normal +z, light at (0,0,3): d = 2.
    let d = 2.0f32;
    let q = (d / 10.0f32).powi(4);
    let w = (1.0 - q).clamp(0.0, 1.0).powi(2);
    let irr = 10.0 * w / (PI * d * d);
    for ch in 0..3 {
        let want = ALBEDO[ch] * irr;
        assert!(
            (c[ch] - want).abs() <= 0.1 * want + 2e-3,
            "centre channel {ch}: got {} want {want}",
            c[ch]
        );
    }
    assert!(
        c[0] > CLEAR[0] + 0.1,
        "lit sphere must exceed clear colour: {c:?}"
    );
    let corner = img.at(0, 0);
    for ch in 0..3 {
        assert!(
            (corner[ch] - CLEAR[ch]).abs() < 2e-3,
            "corner is clear: {corner:?}"
        );
    }

    for ((name, a), (_, b)) in base_old
        .iter()
        .zip(variants(new, MaterialKind::CeramicPearl))
    {
        let ia = render(ctx, &mut r, &[*a]);
        let ib = render(ctx, &mut r, &[b]);
        assert_bit_identical(&ia, &ib, &format!("sphere {name}"));
    }
}

/// REQ-VIS-003: the same on a quad, viewed from the front and from behind (back-face paths).
#[test]
fn req_vis_003_uv_upload_renders_bit_identical_quad() {
    let Some(ctx) = gpu() else { return };
    let mut r = PbrRenderer::new(ctx, SIZE, SIZE).expect("renderer");
    let g = MeshGeometry::quad(1.5);
    let uvs: Vec<[f32; 2]> = g
        .positions
        .iter()
        .map(|p| [p[0] / 1.5 + 0.5, p[1] / 1.5 + 0.5])
        .collect();
    let _ = planar_uvs(&g);
    let (old, new) = upload_pair(&mut r, &g, &uvs);

    let vo = variants(old, MaterialKind::CeramicPearl);
    let img = render(ctx, &mut r, &[vo[0].1]);
    let c = img.at(SIZE / 2, SIZE / 2);
    assert!(
        c[0] > CLEAR[0] + 0.05,
        "lit quad must exceed clear colour: {c:?}"
    );

    for ((name, a), (_, b)) in vo.iter().zip(variants(new, MaterialKind::CeramicPearl)) {
        let ia = render(ctx, &mut r, &[*a]);
        let ib = render(ctx, &mut r, &[b]);
        assert_bit_identical(&ia, &ib, &format!("quad {name}"));
    }
}

/// REQ-VIS-003: invalid `upload_mesh_data_uv` arguments return Err and leave the renderer usable.
#[test]
fn req_vis_003_uv_upload_errors_leave_renderer_usable() {
    let Some(ctx) = gpu() else { return };
    let mut r = PbrRenderer::new(ctx, SIZE, SIZE).expect("renderer");
    let p = [[0.0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]];
    let n = [[0.0f32, 0.0, 1.0]; 3];
    let uv = [[0.0f32, 0.0], [1.0, 0.0], [0.0, 1.0]];
    let i = [0u32, 1, 2];
    assert!(
        r.upload_mesh_data_uv(&p, &n[..2], &uv, &i).is_err(),
        "normals short"
    );
    assert!(
        r.upload_mesh_data_uv(&p, &n, &uv[..2], &i).is_err(),
        "uvs short"
    );
    assert!(
        r.upload_mesh_data_uv(&p, &n, &uv, &[0, 1, 3]).is_err(),
        "index range"
    );
    assert!(
        r.upload_mesh_data_uv(&p, &n, &uv, &[0, 1]).is_err(),
        "index count"
    );
    assert!(
        r.upload_mesh_data_uv(&p, &n, &uv, &[]).is_err(),
        "no indices"
    );
    assert!(r.upload_mesh_data_uv(&[], &[], &[], &i).is_err(), "empty");

    let g = MeshGeometry::uv_sphere(1.0, 16, 8);
    let uvs = spherical_uvs(&g);
    let m = r
        .upload_mesh_data_uv(&g.positions, &g.normals, &uvs, &g.indices)
        .expect("valid upload after errors");
    let mut item = DrawItem::new(m, IDENTITY, MaterialKind::CeramicPearl);
    item.material = MaterialParams::lambert(ALBEDO);
    let img = render(ctx, &mut r, &[item]);
    assert!(img.at(SIZE / 2, SIZE / 2)[0] > CLEAR[0] + 0.1);
}

/// REQ-VIS-003: the old `upload_mesh_data` still rejects bad input.
#[test]
fn req_vis_003_old_upload_error_cases_unchanged() {
    let Some(ctx) = gpu() else { return };
    let mut r = PbrRenderer::new(ctx, SIZE, SIZE).expect("renderer");
    assert!(r.upload_mesh_data(&[[0.0; 3]], &[], &[0, 0, 0]).is_err());
    assert!(
        r.upload_mesh_data(&[[0.0; 3]], &[[0.0; 3]], &[0, 0, 1])
            .is_err()
    );
}
