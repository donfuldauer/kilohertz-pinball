//! Regions come from geometry, not screenshot-specific rectangles.
use super::{CameraPreset, MachineFrame, RgbaImage, regions};
use pin_core::snapshot::BallState;
use pin_render::pbr::PbrCamera;

type Pixel = (u32, u32);

fn luma(image: &RgbaImage, (x, y): Pixel) -> f64 {
    let p = image.pixel(x, y);
    0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2])
}
fn linear(image: &RgbaImage, (x, y): Pixel) -> f64 {
    let p = image.pixel(x, y);
    regions::luma_lin(std::array::from_fn(|i| regions::srgb_to_linear(p[i])))
}
pub(super) fn deviation(image: &RgbaImage, points: impl Iterator<Item = Pixel>) -> f64 {
    let (mut sum, mut squares, mut n) = (0., 0., 0.);
    for p in points {
        let y = luma(image, p);
        sum += y;
        squares += y * y;
        n += 1.;
    }
    assert!(n >= 32., "too little visible geometry");
    pin_core::fmath::max_f64(squares / n - (sum / n).powi(2), 0.).sqrt()
}

fn keeps_backbox(p: CameraPreset) -> bool {
    matches!(
        p,
        CameraPreset::Standard | CameraPreset::FullMachine | CameraPreset::BackboxShowcase
    )
}

fn framed(frame: &MachineFrame, cam: &PbrCamera) -> bool {
    let (a, b) = frame.backbox_box;
    (0..8).all(|bits| {
        let corner =
            std::array::from_fn(|i| f64::from(if bits & (1 << i) == 0 { a[i] } else { b[i] }));
        regions::pixel(cam, corner, 100, 100)
            .is_some_and(|xy| xy.iter().all(|v| (0.999..=99.001).contains(v)))
    })
}

// A single matching pixel can occur naturally. A 5×5 block of unchanged
// clear colour inside a projected machine region indicates missing coverage.
fn covered(image: &RgbaImage, pixels: impl Iterator<Item = Pixel>, clear: [u8; 4]) {
    for (x, y) in pixels {
        if x < 2
            || y < 2
            || x + 2 >= image.width
            || y + 2 >= image.height
            || image.pixel(x, y) != clear
        {
            continue;
        }
        let hole = (y - 2..=y + 2).all(|j| (x - 2..=x + 2).all(|i| image.pixel(i, j) == clear));
        assert!(!hole, "clear-colour hole at {x},{y}");
    }
}

fn displays(
    image: &RgbaImage,
    texture: &RgbaImage,
    cabinet: &regions::RoomNodes,
    cam: &PbrCamera,
    preset: CameraPreset,
    clear: [u8; 4],
) {
    let raster = regions::rasterise(cabinet, cam, image.width, image.height, &|n| {
        n == regions::GLASS_NODE
    });
    let quad = raster.region_of(regions::DISPLAY_NODE).erode(1);
    let translite = raster.region_of(regions::TRANSLITE_NODE).erode(1);
    if keeps_backbox(preset) {
        assert!(
            quad.count() >= 32 && translite.count() >= 32,
            "missing backbox"
        );
    }
    if preset == CameraPreset::StandardLow {
        assert!(quad.count() >= 32, "missing score display");
    }
    if translite.count() >= 32 {
        let sd = deviation(image, translite.pixels());
        eprintln!(
            "translite {} pixels, SD {sd:.2} (minimum >3)",
            translite.count()
        );
        assert!(sd > 3.0, "flat translite {sd}");
    }
    if quad.count() >= 32
        && (keeps_backbox(preset)
            || preset == CameraPreset::StandardLow
            || framed_score(&quad, image))
    {
        let scene = regions::mean_linear(image, &quad);
        let reference = regions::mean_linear_all(texture);
        // The lens, emissive gain, bloom and tone curve can change intensity.
        // Compare chromaticity and separately require an illuminated display.
        let normalize = |rgb: [f64; 3]| {
            let total: f64 = rgb.iter().sum();
            assert!(total > 0.0001, "black display");
            rgb.map(|v| v / total)
        };
        let error = normalize(scene)
            .into_iter()
            .zip(normalize(reference))
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, pin_core::fmath::max_f64);
        eprintln!(
            "display {scene:?} texture {reference:?} chromaticity error {error:.3} (maximum 0.18)"
        );
        assert!(error <= 0.18, "display colour mismatch");
    }
    let body = raster.any().erode(1);
    covered(image, body.pixels(), clear);
    if body.count() >= 32 {
        assert!(deviation(image, body.pixels()) > 3., "no cabinet detail");
    }
}

fn framed_score(quad: &regions::Region, image: &RgbaImage) -> bool {
    quad.pixels()
        .all(|(x, y)| x > 1 && y > 1 && x + 2 < image.width && y + 2 < image.height)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn check(
    image: &RgbaImage,
    before: &RgbaImage,
    texture: &RgbaImage,
    frame: &MachineFrame,
    cabinet: &regions::RoomNodes,
    cam: &PbrCamera,
    preset: CameraPreset,
    ball: &BallState,
    clear: [u8; 4],
) {
    if keeps_backbox(preset) {
        assert!(framed(frame, cam), "camera loses the backbox");
    }
    let project = |p| {
        regions::pixel(
            cam,
            regions::apply_point(&frame.room_from_table, p),
            image.width,
            image.height,
        )
    };
    let clip = |[x, y]: [f64; 2]| {
        (x >= 0. && y >= 0. && x < f64::from(image.width) && y < f64::from(image.height))
            .then_some((x as u32, y as u32))
    };
    let (lo, hi) = (frame.plan.0.map(f64::from), frame.plan.1.map(f64::from));
    let mut field = Vec::new();
    let mut center_field = Vec::new();
    for row in 1..100 {
        for col in 1..50 {
            let p = [
                lo[0] + (hi[0] - lo[0]) * f64::from(col) / 50.,
                lo[1] + (hi[1] - lo[1]) * f64::from(row) / 100.,
                0.,
            ];
            if let Some(xy) = project(p).and_then(clip) {
                field.push(xy);
                if (13..=37).contains(&col) && (25..=75).contains(&row) {
                    center_field.push(xy);
                }
            }
        }
    }
    covered(image, field.iter().copied(), clear);
    // A wide clipped white reflection can coexist with high global contrast.
    // Measure only the middle half in both axes so lamps at the rails,
    // apron prints and the illuminated backbox do not hide a washed-out field.
    if matches!(
        preset,
        CameraPreset::Standard | CameraPreset::ClosePlayfield
    ) {
        assert!(center_field.len() >= 128, "centre outside view");
        let white = center_field
            .iter()
            .filter(|&&p| luma(image, p) >= 245.)
            .count();
        let center_sd = deviation(image, center_field.iter().copied());
        eprintln!(
            "middle half of each axis, {white}/{} samples with luma >=245 (limit <10%), SD {center_sd:.1} (minimum >5)",
            center_field.len()
        );
        assert!(
            white * 10 < center_field.len(),
            "central glare: {white}/{} samples near white",
            center_field.len()
        );
        assert!(center_sd > 5., "flat centre of playfield");
    }
    let sd = deviation(image, field.iter().copied());
    assert!(sd > 10., "flat playfield {sd}");

    let (patch, ratio) = contact_ratio(image, before, frame, cam, ball);
    let center = ball_center(image, frame, cam, ball);
    eprintln!(
        "field SD {sd:.2} (minimum >10), {patch} pixels in 1.65R patch near {center:?}, linear luma ratio {ratio:.3} (maximum 0.80)"
    );
    assert!(ratio <= 0.8, "contact shadow below 20% contrast");
    displays(image, texture, cabinet, cam, preset, clear);
}

fn ball_center(
    image: &RgbaImage,
    frame: &MachineFrame,
    cam: &PbrCamera,
    ball: &BallState,
) -> [f64; 2] {
    let p = ball.position_m.map(f64::from);
    regions::pixel(
        cam,
        regions::apply_point(&frame.room_from_table, p),
        image.width,
        image.height,
    )
    .expect("ball behind camera")
}

/// Measures the contact shadow of `ball`: the number of visible receiver
/// pixels in the contact patch (within 1.65 ball radii of the contact point,
/// excluding the ball's own silhouette expanded by one pixel) and the ratio
/// of their summed linear luma in `image` (with the ball) to `before`
/// (the same view without it). A ratio of 0.80 or less is at least 20%
/// darkening. Panics when the ball projects outside the image or the patch
/// has fewer than 6 pixels.
pub(super) fn contact_ratio(
    image: &RgbaImage,
    before: &RgbaImage,
    frame: &MachineFrame,
    cam: &PbrCamera,
    ball: &BallState,
) -> (usize, f64) {
    let project = |p| {
        regions::pixel(
            cam,
            regions::apply_point(&frame.room_from_table, p),
            image.width,
            image.height,
        )
    };
    let clip = |[x, y]: [f64; 2]| {
        (x >= 0. && y >= 0. && x < f64::from(image.width) && y < f64::from(image.height))
            .then_some((x as u32, y as u32))
    };
    // The contact patch is the visible part of the receiver within
    // 1.65 radii of the contact point. Compare the same texels with and
    // without the live ball, excluding the ball's projected silhouette.
    let [x, y, z] = ball.position_m.map(f64::from);
    let center = project([x, y, z]).expect("ball behind camera");
    assert!(clip(center).is_some(), "ball outside preset");
    let radius = f64::from(pin_app::orchestrator::default_ball_radius(ball.profile));
    // A partly covered MSAA edge pixel contains reflected light from
    // the ball. Expand the silhouette by a pixel on the receiver.
    let edge = project([x + radius, y, z]).unwrap();
    let pixels = (edge[0] - center[0]).hypot(edge[1] - center[1]);
    let exclude = radius * (1.0 + 1.0 / pixels);
    let mut ring = std::collections::BTreeSet::new();
    let eye = cam.eye.map(f64::from);
    let world = regions::apply_point(&frame.room_from_table, [x, y, z]);
    for i in 0..360 {
        let angle = f64::from(i).to_radians();
        for j in 1..=33 {
            let r = radius * f64::from(j) / 20.;
            let p = [x + angle.cos() * r, y + angle.sin() * r, 0.];
            let Some(q) = project(p).and_then(clip) else {
                continue;
            };
            let receiver = regions::apply_point(&frame.room_from_table, p);
            let ray: [f64; 3] = std::array::from_fn(|k| receiver[k] - eye[k]);
            let offset: [f64; 3] = std::array::from_fn(|k| world[k] - eye[k]);
            let dot = |a: [f64; 3], b: [f64; 3]| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
            let d2 = dot(offset, offset) - dot(offset, ray).powi(2) / dot(ray, ray);
            if d2 > exclude.powi(2) {
                ring.insert(q);
            }
        }
    }
    assert!(ring.len() >= 6, "contact patch too small");
    let sum = |im| ring.iter().map(|&p| linear(im, p)).sum::<f64>();
    let ratio = sum(image) / sum(before);
    (ring.len(), ratio)
}

#[test]
fn cropped_backbox_rejected() {
    let frame = MachineFrame::from_table(
        ([0., 0.], [0.514, 1.070]),
        6.5,
        &regions::kp033::default_geometry(),
    );
    let mut cam = super::CameraRig::static_camera(&frame, CameraPreset::Standard, 16. / 9.);
    assert!(framed(&frame, &cam));
    cam.proj[1][1] *= 4.;
    assert!(!framed(&frame, &cam));
}
