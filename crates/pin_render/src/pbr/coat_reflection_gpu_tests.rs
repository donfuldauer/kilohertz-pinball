//! Balls mirrored in a glossy coat on a real adapter: analytic pixel
//! assertions. A ball hangs over a lacquered floor under a white room;
//! with coat reflections on, the floor changes exactly where its mirror ray
//! meets the ball (the ball's mirror image below the floor) and nowhere
//! else, and with them off, or without a contact sphere, the image is the
//! unchanged one bit for bit. Images go to `$KP016_IMAGE_DIR` (else the
//! system temp directory). SKIP without an adapter unless
//! PIN_REQUIRE_GPU=1.

use super::math::{IDENTITY, Mat4, PbrCamera, scale_translation, transform_point};
use super::{
    DrawItem, Environment, FrameDesc, HdrImage, MaterialParams, MeshGeometry, PbrRenderer,
    ShadowSettings, ShadowSphere, model_view_proj,
};
use crate::gpu::shared_context_for_tests;

const W: u32 = 512;
const H: u32 = 512;
const BALL_R: f32 = 0.0135;
/// Ball centre height: high enough that its mirror image is clear of it.
const BALL_Z: f32 = 0.05;
const FOV_DEG: f32 = 30.0;
const EYE: [f32; 3] = [0.0, -0.22, 0.22];

fn draw(mesh: super::MeshId, model: Mat4, material: MaterialParams) -> DrawItem {
    DrawItem {
        mesh,
        model,
        material,
        transparent: false,
        emission: 0.0,
        double_sided: true,
    }
}

fn project(cam: &PbrCamera, p: [f32; 3]) -> [f32; 2] {
    let m = model_view_proj(cam, &IDENTITY);
    let c = transform_point(&m, p);
    let cw = m[0][3] * p[0] + m[1][3] * p[1] + m[2][3] * p[2] + m[3][3];
    [
        (c[0] / cw + 1.0) * 0.5 * W as f32,
        (1.0 - c[1] / cw) * 0.5 * H as f32,
    ]
}

fn save(img: &HdrImage, name: &str) {
    let dir = std::env::var_os("KP016_IMAGE_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| std::env::temp_dir().join("kp016_visual"));
    std::fs::create_dir_all(&dir).expect("visual dir");
    let path = dir.join(name);
    image::save_buffer(
        &path,
        &img.to_srgb8(),
        img.width,
        img.height,
        image::ExtendedColorType::Rgba8,
    )
    .expect("write png");
    println!("[coat] wrote {}", path.display());
}

fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// For floor point `p`: the signed distance (m) from the ball's surface to
/// the eye ray's mirror ray, and the width (m) the shader spreads the rim
/// over there (the pixel's angle times the folded path, plus the lobe);
/// `None` when the ball is behind the mirror ray.
fn mirror_edge(p: [f32; 3], centre: [f32; 3], pixel: f32, spread: f32) -> Option<(f32, f32)> {
    let to_eye = [EYE[0] - p[0], EYE[1] - p[1], EYE[2] - p[2]];
    let eye = dot(to_eye, to_eye).sqrt();
    // The mirror of the eye ray about the floor (normal +z).
    let ray = [-to_eye[0] / eye, -to_eye[1] / eye, to_eye[2] / eye];
    let oc = [centre[0] - p[0], centre[1] - p[1], centre[2] - p[2]];
    let t = dot(oc, ray);
    if t <= 0.0 {
        return None;
    }
    let d = (dot(oc, oc) - t * t).max(0.0).sqrt();
    Some((d - BALL_R, pixel * (eye + t) + spread * t))
}

/// Coat reflections: the change is inside the ball's mirror image (every
/// floor pixel whose mirror ray passes more than three rim widths inside
/// the ball changes, every one more than three rim widths outside is
/// bit-identical), the image's centre is where the mirrored ball centre
/// projects (within 1.5 px), and with the reflections off, or on without
/// contact spheres, the frame is the reflection-free one bit for bit.
#[test]
fn coat_mirrors_the_ball_where_its_mirror_image_lies() {
    let Some(ctx) = shared_context_for_tests("coat_mirrors_the_ball_where_its_mirror_image_lies")
    else {
        return;
    };
    let mut r = PbrRenderer::new(ctx, W, H).unwrap();
    let floor = r.upload_mesh(&MeshGeometry::quad(1.0)).unwrap();
    let ball = r
        .upload_mesh(&MeshGeometry::uv_sphere(BALL_R, 96, 48))
        .unwrap();
    r.set_shadow_settings(ShadowSettings {
        enabled: true,
        map_size: 512,
        contact_shadows: true,
        ..ShadowSettings::OFF
    });
    let centre = [0.0, 0.0, BALL_Z];
    let lacquer = MaterialParams {
        clearcoat: 1.0,
        clearcoat_roughness: 0.0,
        ..MaterialParams::lambert([0.2; 3])
    };
    let draws = [
        draw(floor, IDENTITY, lacquer),
        draw(
            ball,
            scale_translation(1.0, centre),
            MaterialParams::lambert([0.1; 3]),
        ),
    ];
    let cam = PbrCamera::look_at(
        EYE,
        [0.0, 0.0, 0.0],
        [0.0, 0.0, 1.0],
        FOV_DEG.to_radians(),
        1.0,
        0.02,
        3.0,
    );
    let white = Environment {
        sky: [1.0; 3],
        horizon: [1.0; 3],
        ground: [1.0; 3],
    };
    let frame = FrameDesc {
        camera: &cam,
        lights: &[],
        draws: &draws,
        environment: white,
        gi: [0.0; 4],
        clear: [0.0, 0.0, 0.0, 1.0],
    };
    let sphere = ShadowSphere {
        center: centre,
        radius: BALL_R,
    };
    let mut render = |reflect: bool, spheres: &[ShadowSphere]| {
        r.set_coat_reflections(reflect);
        r.set_contact_spheres(spheres);
        r.render_to_image(ctx, &frame).unwrap()
    };
    let off = render(false, &[sphere]);
    let on = render(true, &[sphere]);
    let bare_off = render(false, &[]);
    let bare_on = render(true, &[]);
    save(&off, "coat_reflection_off.png");
    save(&on, "coat_reflection_on.png");
    assert_eq!(bare_on.pixels, bare_off.pixels, "no sphere: unchanged");
    let changed = |x: u32, y: u32| {
        let (a, b) = (on.at(x, y), off.at(x, y));
        (0..3).any(|k| a[k] != b[k])
    };
    // Classify floor pixels by sampling the floor finely around the
    // mirror image.
    let pixel = 2.0 * (0.5 * FOV_DEG.to_radians()).tan() / H as f32;
    let mut inside = vec![0u8; (W * H) as usize];
    let mut outside = vec![0u8; (W * H) as usize];
    let ball_px = project(&cam, centre);
    let n = 400;
    for i in 0..n {
        for j in 0..n {
            let p = [
                -0.04 + 0.08 * i as f32 / n as f32,
                -0.08 + 0.12 * j as f32 / n as f32,
                0.0,
            ];
            let q = project(&cam, p);
            let (x, y) = (q[0].floor(), q[1].floor());
            if x < 0.0 || y < 0.0 || x >= W as f32 || y >= H as f32 {
                continue;
            }
            // Skip floor the real ball hides (and its rim).
            let dx = [q[0] - ball_px[0], q[1] - ball_px[1]];
            if (dx[0] * dx[0] + dx[1] * dx[1]).sqrt() < 40.0 {
                continue;
            }
            let k = (y as u32 * W + x as u32) as usize;
            // The coat's lobe at the shader's least roughness (0.03).
            match mirror_edge(p, centre, pixel, 2.0 * 0.03 * 0.03) {
                Some((e, w)) if e < -3.0 * w => inside[k] = 1,
                Some((e, w)) if e <= 3.0 * w => {
                    inside[k] = 2;
                    outside[k] = 2;
                }
                _ => outside[k] = outside[k].max(1),
            }
        }
    }
    let (mut hits, mut sx, mut sy) = (0u32, 0.0f64, 0.0f64);
    for y in 0..H {
        for x in 0..W {
            let k = (y * W + x) as usize;
            if inside[k] == 1 && outside[k] == 0 {
                assert!(
                    changed(x, y),
                    "inside the mirror image, unchanged at ({x}, {y})"
                );
                hits += 1;
                sx += f64::from(x) + 0.5;
                sy += f64::from(y) + 0.5;
            }
            if outside[k] == 1 && inside[k] == 0 {
                assert!(
                    !changed(x, y),
                    "outside the mirror image, changed at ({x}, {y})"
                );
            }
        }
    }
    assert!(hits > 200, "mirror image of {hits} px");
    // The image of a sphere is centred near its centre's projection (the
    // perspective offset of a 14 mm ball this far away is far below a
    // pixel).
    let mirror = project(&cam, [centre[0], centre[1], -centre[2]]);
    let (cx, cy) = (sx / f64::from(hits), sy / f64::from(hits));
    println!("mirror image {hits} px, centroid ({cx:.2}, {cy:.2}), analytic {mirror:?}");
    assert!(
        (cx - f64::from(mirror[0])).abs() < 1.5 && (cy - f64::from(mirror[1])).abs() < 1.5,
        "centroid ({cx}, {cy}) vs {mirror:?}"
    );
    // And the change is a darkening: the dim steel stands in for the
    // white room.
    let at = (mirror[0] as u32, mirror[1] as u32);
    let (a, b) = (on.at(at.0, at.1), off.at(at.0, at.1));
    assert!(a[1] < b[1], "mirror centre {a:?} vs room {b:?}");
}
