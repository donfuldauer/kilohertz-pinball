//! #539 KP-242 Implementer GPU tests (`gpu-tests`, lavapipe in CI) of the
//! role-transform seam ([`TransformBlit`]): a backglass and a score display
//! are rendered at the role's layout size (width and height swapped for
//! 90° / 270°), then turned onto the window by the blit. Analytic
//! assertions first (every window pixel equals the layout pixel
//! `RoleTransform::source_pixel` names; an asymmetric marker lands in the
//! expected corner; the identity transform equals the untransformed
//! render), then PNG regression snapshots in
//! `tests/impl_cabinet_fixtures/` (`PIN_UPDATE_SNAPSHOTS=1` rewrites them).
//! Every image is also written to `$CARGO_TARGET_TMPDIR/kp242_seam/` for
//! the visual checklist.
#![cfg(feature = "gpu-tests")]

use pin_render::displays::*;
use pin_render::gpu::{GpuContext, context_for_tests};
use pin_render::topology::{RoleTransform, Rotation};
use std::sync::OnceLock;

fn ctx(name: &str) -> Option<&'static GpuContext> {
    static CTX: OnceLock<Option<GpuContext>> = OnceLock::new();
    CTX.get_or_init(|| context_for_tests(name)).as_ref()
}

fn out_dir() -> std::path::PathBuf {
    let d = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("kp242_seam");
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn save(name: &str, img: &RgbaImage) {
    image::save_buffer(
        out_dir().join(format!("{name}.png")),
        &img.pixels,
        img.width,
        img.height,
        image::ColorType::Rgba8,
    )
    .unwrap();
}

/// Regression snapshot (after the analytic checks): mean |Δ| ≤ 3/255 and at
/// most 2 % of channels off by more than 16/255.
fn snapshot(name: &str, img: &RgbaImage) {
    save(name, img);
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/impl_cabinet_fixtures")
        .join(format!("{name}.png"));
    if std::env::var("PIN_UPDATE_SNAPSHOTS").is_ok_and(|v| v.trim() == "1") || !path.exists() {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        image::save_buffer(
            &path,
            &img.pixels,
            img.width,
            img.height,
            image::ColorType::Rgba8,
        )
        .unwrap();
        return;
    }
    let want = image::open(&path).unwrap().to_rgba8();
    assert_eq!(
        (want.width(), want.height()),
        (img.width, img.height),
        "{name}"
    );
    let (mut sum, mut far) = (0u64, 0usize);
    for (a, b) in want.as_raw().iter().zip(&img.pixels) {
        let d = a.abs_diff(*b);
        sum += u64::from(d);
        far += usize::from(d > 16);
    }
    let n = img.pixels.len();
    assert!(sum as f64 / n as f64 <= 3.0, "{name}: mean diff");
    assert!(far as f64 / n as f64 <= 0.02, "{name}: far channels");
}

/// An asymmetric backglass: a dark field with a red marker block in the
/// layout's top-left corner and a green bar along its bottom edge.
fn backglass_art(w: u32, h: u32) -> RgbaImage {
    let mut img = RgbaImage::new(w, h);
    for y in 0..h {
        for x in 0..w {
            let o = ((y * w + x) * 4) as usize;
            let px = if x < w / 4 && y < h / 4 {
                [230, 20, 20, 255]
            } else if y >= h - h / 8 {
                [20, 200, 40, 255]
            } else {
                [30, 30, (x * 200 / w.max(1)) as u8 + 30, 255]
            };
            img.pixels[o..o + 4].copy_from_slice(&px);
        }
    }
    img
}

fn transforms() -> Vec<RoleTransform> {
    let mut v = Vec::new();
    for mirror in [false, true] {
        for rotation in Rotation::ALL {
            v.push(RoleTransform { rotation, mirror });
        }
    }
    v
}

fn name(t: RoleTransform) -> String {
    format!(
        "{}{}",
        t.rotation.degrees(),
        if t.mirror { "_mirror" } else { "" }
    )
}

/// Asserts every window pixel equals the layout pixel `source_pixel`
/// names (the blit moves pixels exactly).
fn assert_exact(layout: &RgbaImage, out: &RgbaImage, t: RoleTransform, what: &str) {
    let window = (out.width, out.height);
    assert_eq!(
        t.layout_size(window),
        (layout.width, layout.height),
        "{what}"
    );
    for y in 0..out.height {
        for x in 0..out.width {
            let (sx, sy) = t.source_pixel(window, x, y);
            assert_eq!(
                out.pixel(x, y),
                layout.pixel(sx, sy),
                "{what} {t:?}: window ({x}, {y}) <- layout ({sx}, {sy})"
            );
        }
    }
}

/// Mean colour of a window region.
fn mean(img: &RgbaImage, x0: u32, y0: u32, w: u32, h: u32) -> [f32; 3] {
    let mut s = [0f32; 3];
    for y in y0..y0 + h {
        for x in x0..x0 + w {
            let p = img.pixel(x, y);
            for k in 0..3 {
                s[k] += f32::from(p[k]);
            }
        }
    }
    s.map(|v| v / (w * h) as f32)
}

/// Requirement 6: the backglass on a dedicated 160 x 120 window with every
/// rotation and mirror: laid out at the swapped size for 90/270, every
/// pixel moved exactly, the red marker in the expected window corner; the
/// identity equals the untransformed render.
#[test]
fn impl_cabinet_backglass_rotations_and_mirror() {
    let Some(ctx) = ctx("impl_cabinet_backglass_rotations_and_mirror") else {
        return;
    };
    let window = (160u32, 120u32);
    for t in transforms() {
        let (lw, lh) = t.layout_size(window);
        let desc = BackglassDesc {
            layers: vec![BackglassLayer {
                image: backglass_art(lw, lh),
                lamp: None,
            }],
        };
        let layout = render_backglass_to_image(ctx, &desc, &[], lw, lh).unwrap();
        let out = render_transformed_to_image(ctx, &layout, window, t).unwrap();
        assert_eq!((out.width, out.height), window);
        assert_exact(&layout, &out, t, "backglass");
        // The marker (layout top-left) lands in the corner the transform
        // names: clockwise rotation, then the horizontal mirror.
        let corner = match (t.rotation, t.mirror) {
            (Rotation::Deg0, false) | (Rotation::Deg90, true) => (0, 0),
            (Rotation::Deg90, false) | (Rotation::Deg0, true) => (1, 0),
            (Rotation::Deg180, false) | (Rotation::Deg270, true) => (1, 1),
            (Rotation::Deg270, false) | (Rotation::Deg180, true) => (0, 1),
        };
        let (cw, ch) = (16, 12);
        let at = |c: (u32, u32)| mean(&out, c.0 * (window.0 - cw), c.1 * (window.1 - ch), cw, ch);
        let m = at(corner);
        assert!(m[0] > 200.0 && m[1] < 40.0, "{t:?}: marker {m:?}");
        for other in [(0, 0), (1, 0), (1, 1), (0, 1)] {
            if other != corner {
                let o = at(other);
                assert!(o[0] < 100.0, "{t:?}: no marker at {other:?}: {o:?}");
            }
        }
        if t.is_identity() {
            assert_eq!(out, layout, "identity equals the untransformed render");
        }
        snapshot(&format!("kp242_backglass_{}", name(t)), &out);
    }
}

/// Requirement 6: a DMD score display on a dedicated 128 x 512 portrait
/// window rotated 90°: laid out 512 x 128 (4:1, filling the layout), so
/// the turned display fills the window instead of a thin strip; every
/// pixel moved exactly; mirror flips it.
#[test]
fn impl_cabinet_score_rotation_swaps_the_layout_aspect() {
    let Some(ctx) = ctx("impl_cabinet_score_rotation_swaps_the_layout_aspect") else {
        return;
    };
    let window = (128u32, 512u32);
    let mut frame = DmdFrame::new(128, 32);
    // A lit block at the display's left end only (asymmetric).
    for y in 0..32 {
        for x in 0..16 {
            frame.set(x, y, [255, 255, 255]);
        }
    }
    for t in transforms() {
        let (lw, lh) = t.layout_size(window);
        let layout = render_dmd_to_image(ctx, DMD_128X32, &frame, lw, lh).unwrap();
        let out = render_transformed_to_image(ctx, &layout, window, t).unwrap();
        assert_exact(&layout, &out, t, "score");
        if t.rotation == Rotation::Deg90 && !t.mirror {
            assert_eq!((lw, lh), (512, 128), "90° lays the display out landscape");
            // The display's left end (lit) is at the window's top.
            let top = mean(&out, 0, 0, 128, 64);
            let bottom = mean(&out, 0, 448, 128, 64);
            assert!(top[0] > 3.0 * bottom[0].max(1.0), "{top:?} vs {bottom:?}");
        }
        if t.rotation == Rotation::Deg90 && t.mirror {
            // Mirrored after the rotation: still at the top (a horizontal
            // flip of a vertical layout), left and right swapped.
            let top = mean(&out, 0, 0, 128, 64);
            assert!(top[0] > 20.0, "{top:?}");
        }
        snapshot(&format!("kp242_score_{}", name(t)), &out);
    }
}

/// Requirement 6: the blit's WGSL validates with naga.
#[test]
fn impl_cabinet_blit_shader_validates() {
    let module = naga::front::wgsl::parse_str(transform_blit_shader_source()).unwrap();
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::all(),
    )
    .validate(&module)
    .unwrap();
}

#[test]
fn impl_cabinet_blit_has_source_after_binding_and_rebinding() {
    use pin_render::gpu::wgpu;

    let Some(ctx) = ctx("impl_cabinet_blit_has_source_after_binding_and_rebinding") else {
        return;
    };
    let device = ctx.device();
    let format = wgpu::TextureFormat::Rgba8Unorm;
    let mut blit = TransformBlit::new(device, format);
    assert!(!blit.has_source(), "a fresh blit has no source");

    for width in [1, 2] {
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some("cabinet blit source"),
            size: wgpu::Extent3d {
                width,
                height: 1,
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::TEXTURE_BINDING,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        blit.set_source(device, &view);
        assert!(blit.has_source(), "missing source after binding {width}x1");
    }
}
