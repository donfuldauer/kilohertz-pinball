//! The display side of the table view: the backglass and score display
//! assets of a table, the scene images, the display routes of a window and
//! the format rules of the display layers (unchanged by KP-019).

use pin_render::displays::{
    BackglassDesc, DisplayRoute, RgbaImage, SceneLibrary, ScoreDisplayConfig,
};
use pin_render::gpu::{LayerTarget, wgpu};
use pin_render::topology::{Rect, SurfaceRole};

/// The backglass and score display content of a table.
#[derive(Clone, Debug)]
pub struct DisplayAssets {
    /// DMD or LCD, from `backglass.toml` `[score_display]`.
    pub score: ScoreDisplayConfig,
    /// The `[[scenes]]` (missing files fall back to placeholders).
    pub scenes: SceneLibrary,
    /// The decoded images of the scenes' `kind = "image"` layers, by
    /// bundle path (each file once, path order). A file that cannot be
    /// read or decoded is missing here (a warning says why) and its layers
    /// are not drawn.
    pub scene_images: Vec<(String, RgbaImage)>,
    /// The translite layers; `None` when they could not be loaded (the
    /// reason is in [`TableVisuals::warnings`](super::TableVisuals::warnings)).
    pub backglass: Option<BackglassDesc>,
}

pub(super) fn decode_image(bytes: &[u8]) -> Result<RgbaImage, String> {
    let img = image::load_from_memory(bytes)
        .map_err(|e| e.to_string())?
        .to_rgba8();
    let (w, h) = img.dimensions();
    RgbaImage::from_rgba(w, h, img.into_raw()).ok_or_else(|| "bad image size".to_owned())
}

/// Decodes every image the first `count` scenes of `scenes` reference
/// (`kind = "image"` layers; `SceneId(i)` for `i < count`, as
/// [`SceneLibrary::load`] numbers them), each file once, in path order.
/// `read` returns a bundle file's bytes; a file that cannot be read or
/// decoded adds a warning and is left out.
pub fn load_scene_images(
    scenes: &SceneLibrary,
    count: usize,
    mut read: impl FnMut(&str) -> Result<Vec<u8>, String>,
    warnings: &mut Vec<String>,
) -> Vec<(String, RgbaImage)> {
    let mut files: Vec<&str> = (0..count.min(usize::from(u16::MAX) + 1))
        .filter_map(|i| scenes.get(pin_core::SceneId(i as u16)))
        .flat_map(|s| s.image_files())
        .collect();
    files.sort_unstable();
    files.dedup();
    let mut out = Vec::with_capacity(files.len());
    for f in files {
        match read(f).and_then(|b| decode_image(&b)) {
            Ok(img) => out.push((f.to_owned(), img)),
            Err(e) => warnings.push(format!("scene image {f}: {e}")),
        }
    }
    out
}

/// The layer target of an offscreen texture of `format` (created without
/// view formats) for display renderers built for `layer_format`:
/// [`LayerTarget::Direct`] when they are equal, else
/// [`LayerTarget::Intermediate`] (copies work on every backend, unlike
/// texture view formats).
pub fn offscreen_layer_target(
    format: wgpu::TextureFormat,
    layer_format: wgpu::TextureFormat,
) -> LayerTarget {
    if format == layer_format {
        LayerTarget::Direct(format)
    } else {
        LayerTarget::Intermediate {
            target: format,
            twin: layer_format,
        }
    }
}

/// The display routes of one window from its viewports (logical
/// coordinates, the window's own role first, PiPs after), scaled to
/// `pixel_size`: a backglass / score viewport becomes a route on `window`
/// (dedicated when it is the window's own role).
pub fn routes_for_window(
    window: usize,
    viewports: &[(SurfaceRole, Rect)],
    logical_size: (u32, u32),
    pixel_size: (u32, u32),
) -> Vec<DisplayRoute> {
    let sx = if logical_size.0 > 0 {
        pixel_size.0 as f32 / logical_size.0 as f32
    } else {
        1.0
    };
    let sy = if logical_size.1 > 0 {
        pixel_size.1 as f32 / logical_size.1 as f32
    } else {
        1.0
    };
    viewports
        .iter()
        .enumerate()
        .filter(|(_, (role, _))| *role != SurfaceRole::Playfield)
        .map(|(i, &(role, r))| DisplayRoute {
            role,
            window,
            viewport: if i == 0 {
                Rect::new(0, 0, pixel_size.0, pixel_size.1)
            } else {
                Rect::new(
                    (r.x as f32 * sx).round() as i32,
                    (r.y as f32 * sy).round() as i32,
                    (r.w as f32 * sx).round() as u32,
                    (r.h as f32 * sy).round() as u32,
                )
            },
            dedicated: i == 0,
        })
        .collect()
}

/// Whether display layers of `layer` format may be drawn for a `target`
/// format texture: equal formats, or an `*Srgb` target with its non-sRGB
/// twin. An `*Srgb` layer on a non-sRGB target is refused (the layers would
/// blend in linear space in a scratch texture, then be copied back
/// unchanged).
pub(crate) fn layer_format_allowed(
    target: wgpu::TextureFormat,
    layer: wgpu::TextureFormat,
) -> bool {
    layer == target
        || (target.is_srgb() && !layer.is_srgb() && layer == target.remove_srgb_suffix())
}

/// Whether a compositor for `compositor` suits a renderer built for
/// `target` / `layer`: its layer and target formats must equal the
/// renderer's (else the display pipelines and the view they draw into
/// would disagree, which wgpu rejects).
pub(crate) fn compositor_matches(
    target: wgpu::TextureFormat,
    layer: wgpu::TextureFormat,
    compositor: LayerTarget,
) -> bool {
    compositor.target_format() == target && compositor.layer_format() == layer
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layer_format_pairs() {
        use wgpu::TextureFormat as F;
        assert!(layer_format_allowed(F::Rgba8Unorm, F::Rgba8Unorm));
        assert!(layer_format_allowed(F::Rgba8UnormSrgb, F::Rgba8UnormSrgb));
        assert!(layer_format_allowed(F::Rgba8UnormSrgb, F::Rgba8Unorm));
        assert!(layer_format_allowed(F::Bgra8UnormSrgb, F::Bgra8Unorm));
        assert!(layer_format_allowed(F::Bgra8Unorm, F::Bgra8Unorm));
        assert!(!layer_format_allowed(F::Rgba8Unorm, F::Rgba8UnormSrgb));
        assert!(!layer_format_allowed(F::Bgra8Unorm, F::Bgra8UnormSrgb));
        assert!(!layer_format_allowed(F::Rgba8Unorm, F::Bgra8Unorm));
        assert!(!layer_format_allowed(F::Rgba8UnormSrgb, F::Bgra8Unorm));
        assert!(!layer_format_allowed(F::Rgba16Float, F::Rgba8Unorm));
    }

    #[test]
    fn compositor_must_match_renderer_formats() {
        use wgpu::TextureFormat as F;
        let twin = LayerTarget::TwinView {
            target: F::Rgba8UnormSrgb,
            twin: F::Rgba8Unorm,
        };
        assert!(compositor_matches(F::Rgba8UnormSrgb, F::Rgba8Unorm, twin));
        // Renderer built with an sRGB layer format: compositor wants the twin.
        assert!(!compositor_matches(
            F::Rgba8UnormSrgb,
            F::Rgba8UnormSrgb,
            twin
        ));
        assert!(!compositor_matches(F::Bgra8UnormSrgb, F::Rgba8Unorm, twin));
        let direct = LayerTarget::Direct(F::Rgba8UnormSrgb);
        assert!(compositor_matches(
            F::Rgba8UnormSrgb,
            F::Rgba8UnormSrgb,
            direct
        ));
        // Non-sRGB layer pipelines with a Direct sRGB compositor: rejected.
        assert!(!compositor_matches(
            F::Rgba8UnormSrgb,
            F::Rgba8Unorm,
            direct
        ));
    }

    #[test]
    fn routes_scale_pips_and_mark_dedicated_windows() {
        let vps = [
            (SurfaceRole::Playfield, Rect::new(0, 0, 100, 200)),
            (SurfaceRole::Backglass, Rect::new(10, 20, 30, 40)),
            (SurfaceRole::Score, Rect::new(0, 100, 50, 10)),
        ];
        let r = routes_for_window(2, &vps, (100, 200), (200, 400));
        assert_eq!(r.len(), 2);
        assert_eq!(r[0].role, SurfaceRole::Backglass);
        assert_eq!(r[0].viewport, Rect::new(20, 40, 60, 80));
        assert!(!r[0].dedicated && r[0].window == 2);
        let r = routes_for_window(
            1,
            &[(SurfaceRole::Score, Rect::new(0, 0, 9, 9))],
            (9, 9),
            (18, 18),
        );
        assert_eq!(r[0].viewport, Rect::new(0, 0, 18, 18));
        assert!(r[0].dedicated);
    }

    #[test]
    fn offscreen_layers_are_direct_unless_the_layer_format_is_a_twin() {
        use wgpu::TextureFormat as F;
        for f in [
            F::Rgba8Unorm,
            F::Bgra8Unorm,
            F::Rgba8UnormSrgb,
            F::Bgra8UnormSrgb,
        ] {
            let t = offscreen_layer_target(f, f);
            assert_eq!(t, LayerTarget::Direct(f));
            assert!(t.extra_usages().is_empty() && t.view_formats().is_empty());
        }
        for (srgb, twin) in [
            (F::Rgba8UnormSrgb, F::Rgba8Unorm),
            (F::Bgra8UnormSrgb, F::Bgra8Unorm),
        ] {
            let t = offscreen_layer_target(srgb, twin);
            assert_eq!(t, LayerTarget::Intermediate { target: srgb, twin });
            assert_eq!(t.layer_format(), twin);
            assert!(
                t.view_formats().is_empty(),
                "no texture view formats needed"
            );
            assert_eq!(
                t.extra_usages(),
                wgpu::TextureUsages::COPY_SRC | wgpu::TextureUsages::COPY_DST
            );
        }
    }
}
