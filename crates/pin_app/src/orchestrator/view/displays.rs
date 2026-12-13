//! The display side of the table view: the backglass and score display
//! assets of a table, the scene images, the bundle's DMD fonts and persist
//! key names (#132), the display routes of a window and the format rules of
//! the display layers (unchanged by KP-019).

use super::mechs::BackboxDraw;
use pin_core::schema::cabinet::CabinetGeometry;
use pin_core::snapshot::FrameStateSnapshot;
use pin_render::displays::{
    BackglassDesc, BackglassTexture, DisplayContent, DisplayFonts, DisplayRoute, RgbaImage,
    SceneLibrary, ScoreDisplayConfig, ScoreTexture,
};
use pin_render::gpu::{GpuContext, LayerTarget, wgpu};
use pin_render::pbr::{MaterialParams, MaterialTexturesId, PbrRenderer};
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

/// The bundle's DMD fonts (D32: real assets replace the placeholders by
/// id). `read` returns a bundle file's bytes (the bundle VFS; nothing is
/// opened here). The sheets of the asset ids `font_dmd_5x7` and
/// `font_dmd_8x16` are found through `assets.toml` (`pin_assetgen`'s
/// `KitManifest`); when it is missing, unreadable, unparsable or lacks an
/// id, the kit's conventional path (`fonts/dmd_5x7.png`,
/// `fonts/dmd_8x16.png`) is used. Each sheet is parsed with
/// `BitmapFont::from_sheet_png`; a sheet that is missing, unreadable,
/// malformed, of the wrong size or blank pushes one warning
/// (`"display font <id>: <path>: <reason>"`) and that font falls back to
/// the built-in one (the other font is unaffected). Never panics.
/// (The work is [`DisplayFonts::from_bundle`]: `pin_assetgen` is a
/// `pin_render` dependency.)
// Unused until the #132 seam is wired (DECISIONS "#132 KP-051 — App
// wiring deferred").
#[allow(dead_code)]
pub fn load_display_fonts(
    read: impl FnMut(&str) -> Result<Vec<u8>, String>,
    warnings: &mut Vec<String>,
) -> DisplayFonts {
    DisplayFonts::from_bundle(read, warnings)
}

/// The table's persist key names, `table.toml` `[persist] keys` in
/// manifest order (index = position, as `PersistKey`s are interned); empty
/// without a `[persist]` section. For
/// `ScoreDisplayModel::set_persist_names` (the `{persist:<key>}` scene text
/// placeholder).
// Unused until the #132 seam is wired (DECISIONS "#132 KP-051 — App
// wiring deferred").
#[allow(dead_code)]
pub fn persist_key_names(manifest: &pin_core::schema::table::TableManifest) -> Vec<String> {
    manifest
        .persist
        .as_ref()
        .map(|p| p.keys.clone())
        .unwrap_or_default()
}

/// The `cabinet.glb` node that shows the translite on the 3D backbox
/// (#115 KP-034, REQ-VIEW-002): the backglass sheet behind the translite
/// opening, its front face UV-mapped `(0, 0)` = upper-left seen from the
/// front.
pub const BACKBOX_TRANSLITE_NODE: &str = "cabinet.backbox.translite";

/// The `cabinet.glb` node that shows the score display (DMD or LCD) on the
/// 3D backbox (#115 KP-034, REQ-VIEW-002): one quad in the speaker panel's
/// window, UV-mapped like the translite.
pub const BACKBOX_DISPLAY_NODE: &str = "cabinet.backbox.display";

/// Long side (pixels) of the backbox display textures (#115 KP-034): each
/// texture has its quad's aspect (the cabinet geometry's
/// `backbox.backglass` / `backbox.score_display` width × height) with this
/// long side, clamped to the device's `max_texture_dimension_2d`.
pub const BACKBOX_TEXTURE_LONG_SIDE: u32 = 1024;

/// Emissive scale of the backbox display quads (#115 KP-034,
/// REQ-VIEW-002): the quad's emitted radiance is the display texture's
/// linear RGB times this. At 1.5 a fully lit translite or LCD white emits
/// a linear radiance of 1.5 (it reaches the default bloom threshold of 1,
/// as a backlit sheet does) and a lit DMD dot (orange, linear red 1) about
/// 1.5 in red, several times the cabinet room's floor and walls (about
/// 0.15 to 0.3 under its ambient and key light), so a lit dot reads clearly
/// brighter than the room while an unlit dot stays black.
pub const BACKBOX_DISPLAY_EMISSIVE_SCALE: f32 = 1.5;

/// The texture size of a backbox quad of `width_mm × height_mm`
/// ([`BACKBOX_TEXTURE_LONG_SIDE`] on the long side, the quad's aspect,
/// rounded, at least 1), its long side clamped to `max_side`; `None` for a
/// side that is not finite and positive or a `max_side` of 0.
pub(crate) fn backbox_texture_size(
    width_mm: f32,
    height_mm: f32,
    max_side: u32,
) -> Option<(u32, u32)> {
    if !(width_mm.is_finite() && height_mm.is_finite() && width_mm > 0.0 && height_mm > 0.0)
        || max_side == 0
    {
        return None;
    }
    let long = BACKBOX_TEXTURE_LONG_SIDE.min(max_side);
    let short = |a: f32, b: f32| -> u32 {
        let v = (f64::from(long) * f64::from(a) / f64::from(b)).round();
        // `a <= b`, so `v <= long`; tiny ratios round to at least 1.
        (v as u32).clamp(1, long)
    };
    Some(if width_mm >= height_mm {
        (long, short(height_mm, width_mm))
    } else {
        (short(width_mm, height_mm), long)
    })
}

/// The material of a backbox display quad (#115 KP-034, REQ-VIEW-002):
/// black, non-metallic, fully rough, no specular lobe, no clear coat,
/// transmission, subsurface, GI or lamp emission; its only light is the
/// display texture bound as emission (it lights no other geometry).
pub(crate) fn backbox_display_material() -> MaterialParams {
    MaterialParams {
        base_color: [0.0, 0.0, 0.0, 1.0],
        emissive: [0.0; 3],
        metallic: 0.0,
        roughness: 1.0,
        specular: 0.0,
        clearcoat: 0.0,
        clearcoat_roughness: 0.0,
        transmission: 0.0,
        subsurface: 0.0,
        gi_emissive: 0.0,
        lamp_emissive: 0.0,
    }
}

/// One display texture shown on a backbox quad.
pub(crate) struct BackboxQuad<T> {
    /// The display rendered into a sampleable texture.
    pub(crate) texture: T,
    /// Index of the quad's draw among the renderer's cabinet draws.
    pub(crate) draw: usize,
    /// The material binding the texture's sRGB view as emission.
    pub(crate) material: MaterialTexturesId,
}

/// The backglass and score display drawn on the 3D backbox (#115 KP-034,
/// REQ-VIEW-002): the 5.3 renderers' output as textures (redrawn only when
/// their content changes) bound as emission on the backbox quads.
#[derive(Default)]
pub(crate) struct BackboxDisplays {
    /// The cabinet samples a fixed-format texture. Dedicated displays may
    /// use another format, so their pipeline cannot be reused here.
    scene: Option<BackboxDraw>,
    last_balls: Vec<[f32; 3]>,
    last_angles: Vec<Option<f32>>,
    /// The translite on [`BACKBOX_TRANSLITE_NODE`].
    pub(crate) translite: Option<BackboxQuad<BackglassTexture>>,
    /// The score display on [`BACKBOX_DISPLAY_NODE`].
    pub(crate) score: Option<BackboxQuad<ScoreTexture>>,
}

impl BackboxDisplays {
    pub(super) fn bind_scene(&mut self, scene: Option<BackboxDraw>) {
        if let Some(scene) = scene {
            self.last_balls = Vec::with_capacity(pin_core::snapshot::MAX_BALLS);
            self.last_angles = vec![None; scene.bats.len()];
            self.scene = Some(scene);
        }
    }

    /// Builds the textures of `assets` for the backbox quads of `geometry`.
    /// `node(name)` finds a cabinet node's draw: its index among the
    /// cabinet draws and whether its mesh has the UV vertex layout (a quad
    /// without UVs cannot show a texture). A missing node (a bundle's own
    /// `cabinet.glb` without it) binds nothing, silently; a texture,
    /// image or binding that cannot be created is one stderr line and that
    /// quad keeps its glTF material (never a panic, never an error: an
    /// untrusted bundle degrades to "that quad is not shown", D25).
    pub(crate) fn new(
        ctx: &GpuContext,
        pbr: &mut PbrRenderer,
        assets: &DisplayAssets,
        geometry: &CabinetGeometry,
        display_cap: u32,
        node: impl Fn(&str) -> Option<(usize, bool)>,
    ) -> BackboxDisplays {
        let max = ctx
            .device()
            .limits()
            .max_texture_dimension_2d
            .min(display_cap);
        let bb = &geometry.backbox;
        let mut out = BackboxDisplays::default();
        let quad = |name: &str| -> Option<(usize, (u32, u32))> {
            let (draw, uv) = node(name)?;
            let (w, h) = if name == BACKBOX_TRANSLITE_NODE {
                (bb.backglass.width, bb.backglass.height)
            } else {
                (bb.score_display.width, bb.score_display.height)
            };
            let size = backbox_texture_size(w, h, max);
            match (uv, size) {
                (true, Some(size)) => Some((draw, size)),
                (false, _) => {
                    eprintln!("pin_app: {name} has no UVs; the backbox does not show its display");
                    None
                }
                (true, None) => {
                    eprintln!(
                        "pin_app: {name}: size {w}x{h} mm; the backbox does not show its display"
                    );
                    None
                }
            }
        };
        let bind = |pbr: &mut PbrRenderer,
                    name: &str,
                    view: &wgpu::TextureView,
                    srgb: bool|
         -> Option<MaterialTexturesId> {
            if !srgb {
                eprintln!(
                    "pin_app: {name}: the device has no sRGB texture views; the backbox does \
                     not show its display"
                );
                return None;
            }
            pbr.create_material_textures_external_emissive(view, BACKBOX_DISPLAY_EMISSIVE_SCALE)
                .map_err(|e| eprintln!("pin_app: {name}: {e}; the backbox does not show it"))
                .ok()
        };
        if let Some(desc) = &assets.backglass
            && let Some((draw, (w, h))) = quad(BACKBOX_TRANSLITE_NODE)
        {
            match BackglassTexture::new_linear_mips(ctx, desc, w, h) {
                Ok(texture) => {
                    if let Some(material) = bind(
                        pbr,
                        BACKBOX_TRANSLITE_NODE,
                        texture.sampled_view(),
                        texture.sampled_view_is_srgb(),
                    ) {
                        out.translite = Some(BackboxQuad {
                            texture,
                            draw,
                            material,
                        });
                    }
                }
                Err(e) => eprintln!(
                    "pin_app: {BACKBOX_TRANSLITE_NODE}: {e}; the backbox does not show the translite"
                ),
            }
        }
        if let Some((draw, (w, h))) = quad(BACKBOX_DISPLAY_NODE) {
            match ScoreTexture::new_linear_mips(ctx, assets.score, w, h) {
                Ok(mut texture) => {
                    if matches!(assets.score, ScoreDisplayConfig::Lcd(_)) {
                        for (file, img) in &assets.scene_images {
                            if let Err(e) = texture.set_image(ctx, file, img) {
                                eprintln!("pin_app: backbox LCD scene image {file}: {e}");
                            }
                        }
                    }
                    if let Some(material) = bind(
                        pbr,
                        BACKBOX_DISPLAY_NODE,
                        texture.sampled_view(),
                        texture.sampled_view_is_srgb(),
                    ) {
                        out.score = Some(BackboxQuad {
                            texture,
                            draw,
                            material,
                        });
                    }
                }
                Err(e) => eprintln!(
                    "pin_app: {BACKBOX_DISPLAY_NODE}: {e}; the backbox does not show the score \
                     display"
                ),
            }
        }
        out
    }

    /// `(translite bound, score display bound)`.
    pub(crate) fn shown(&self) -> (bool, bool) {
        (self.translite.is_some(), self.score.is_some())
    }

    /// Brings the textures up to date: the score display with `content`
    /// (when given) and the translite with `lamps`; each redraws (one
    /// submit on its creating queue) only when its content changed.
    /// Returns which redrew.
    pub(crate) fn update(
        &mut self,
        content: Option<&DisplayContent>,
        snap: &FrameStateSnapshot,
    ) -> (bool, bool) {
        let t = match (&mut self.translite, &mut self.scene) {
            (Some(q), Some(scene)) => {
                scene.update(snap);
                // A change of tick alone must not redraw a static backbox.
                // Retain only the mini-playfield's inputs, excluding main
                // playfield motion and unrelated switches.
                let mut moved = self.last_balls != scene.balls;
                if moved {
                    self.last_balls.clone_from(&scene.balls);
                }
                for (bat, previous) in scene.bats.iter().zip(&mut self.last_angles) {
                    let angle = snap
                        .flippers()
                        .iter()
                        .find(|f| usize::from(f.id.0) == bat.flipper)
                        .map(|f| f.angle_rad);
                    moved |= *previous != angle;
                    *previous = angle;
                }
                q.texture
                    .update_with_backbox(&snap.lamps, &mut scene.renderer, scene.behind, moved)
            }
            (Some(q), None) => q.texture.update_on_owner(&snap.lamps),
            _ => false,
        };
        let s = match (self.score.as_mut(), content) {
            (Some(q), Some(c)) => q.texture.update_on_owner(c),
            _ => false,
        };
        (t, s)
    }

    /// Redraws so far `(translite, score display)` (0 for an unbound quad).
    pub(crate) fn redraw_counts(&self) -> (u64, u64) {
        (
            self.translite
                .as_ref()
                .map_or(0, |q| q.texture.redraw_count()),
            self.score.as_ref().map_or(0, |q| q.texture.redraw_count()),
        )
    }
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

/// The routes of a window that are drawn (#115 KP-034, REQ-VIEW-002): a
/// dedicated route (the window's own role) is always kept; a
/// picture-in-picture route (`dedicated == false`) is kept when `show_pip`
/// is on, or when its display is not on the 3D backbox, so no display is
/// ever invisible. `backbox` is `(translite on the backbox, score display
/// on the backbox)` ([`TableRenderer::backbox_shows_displays`](super::TableRenderer::backbox_shows_displays)):
/// `backbox.0` decides a [`SurfaceRole::Backglass`] PiP, `backbox.1` a
/// [`SurfaceRole::Score`] PiP; a [`SurfaceRole::Playfield`] route is kept.
/// The order of the kept routes is preserved.
pub fn filter_pip_routes(
    routes: Vec<DisplayRoute>,
    show_pip: bool,
    backbox: (bool, bool),
) -> Vec<DisplayRoute> {
    let mut routes = routes;
    routes.retain(|r| {
        let on_backbox = match r.role {
            SurfaceRole::Backglass => backbox.0,
            SurfaceRole::Score => backbox.1,
            SurfaceRole::Playfield => false,
        };
        r.dedicated || show_pip || !on_backbox
    });
    routes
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
        || (target.has_srgb_suffix()
            && !layer.has_srgb_suffix()
            && layer == target.remove_srgb_suffix())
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
mod kp115_impl_pip_filter_tests {
    use super::*;
    use proptest::prelude::*;

    fn route(role: SurfaceRole, dedicated: bool, i: i32) -> DisplayRoute {
        DisplayRoute {
            role,
            window: 0,
            viewport: Rect::new(i, 0, 10, 10),
            dedicated,
        }
    }

    fn role_of(k: u8) -> SurfaceRole {
        match k % 3 {
            0 => SurfaceRole::Playfield,
            1 => SurfaceRole::Backglass,
            _ => SurfaceRole::Score,
        }
    }

    /// REQ-VIEW-002: the single-window default (PiP off) with both displays
    /// on the backbox draws no PiP; `show_pip` brings both back; a display
    /// that is not on the backbox keeps its PiP.
    #[test]
    fn kp115_impl_req_view_002_pip_routes_follow_show_pip_and_backbox() {
        let routes = vec![
            route(SurfaceRole::Backglass, false, 1),
            route(SurfaceRole::Score, false, 2),
        ];
        assert!(filter_pip_routes(routes.clone(), false, (true, true)).is_empty());
        assert_eq!(
            filter_pip_routes(routes.clone(), true, (true, true)),
            routes
        );
        assert_eq!(
            filter_pip_routes(routes.clone(), false, (true, false)),
            vec![routes[1]]
        );
        assert_eq!(
            filter_pip_routes(routes.clone(), false, (false, true)),
            vec![routes[0]]
        );
        assert_eq!(
            filter_pip_routes(routes.clone(), false, (false, false)),
            routes
        );
    }

    /// REQ-VIEW-003: a cabinet-mode window's own (dedicated) route is never
    /// dropped, whatever `show_pip` and the backbox say.
    #[test]
    fn kp115_impl_req_view_003_dedicated_routes_survive() {
        for role in [SurfaceRole::Backglass, SurfaceRole::Score] {
            for show in [false, true] {
                for bb in [(false, false), (true, false), (false, true), (true, true)] {
                    let r = vec![route(role, true, 0)];
                    assert_eq!(filter_pip_routes(r.clone(), show, bb), r);
                }
            }
        }
    }

    /// REQ-VIEW-002: the backbox quads' material emits only through its
    /// texture: black, no specular, no GI or lamp emission, opaque.
    #[test]
    fn kp115_impl_backbox_material_is_a_pure_emitter() {
        let m = backbox_display_material();
        assert_eq!(m.base_color, [0.0, 0.0, 0.0, 1.0]);
        assert_eq!(m.emissive, [0.0; 3]);
        assert_eq!((m.metallic, m.roughness, m.specular), (0.0, 1.0, 0.0));
        assert_eq!((m.clearcoat, m.transmission, m.subsurface), (0.0, 0.0, 0.0));
        assert_eq!((m.gi_emissive, m.lamp_emissive), (0.0, 0.0));
        let s = BACKBOX_DISPLAY_EMISSIVE_SCALE;
        assert!(s.is_finite() && s > 1.0, "a lit dot outshines the room");
    }

    /// REQ-VIEW-002: texture sizes of typical quads, and refusals.
    #[test]
    fn kp115_impl_backbox_texture_sizes() {
        assert_eq!(backbox_texture_size(700.0, 500.0, 8192), Some((1024, 731)));
        assert_eq!(backbox_texture_size(500.0, 700.0, 8192), Some((731, 1024)));
        assert_eq!(backbox_texture_size(384.0, 96.0, 8192), Some((1024, 256)));
        assert_eq!(backbox_texture_size(384.0, 96.0, 512), Some((512, 128)));
        assert_eq!(backbox_texture_size(1.0, 1.0e-6, 8192), Some((1024, 1)));
        for (w, h) in [
            (0.0, 1.0),
            (1.0, -1.0),
            (f32::NAN, 1.0),
            (1.0, f32::INFINITY),
        ] {
            assert_eq!(backbox_texture_size(w, h, 8192), None);
        }
        assert_eq!(backbox_texture_size(1.0, 1.0, 0), None);
    }

    proptest! {
        /// REQ-VIEW-002: for any positive quad and device limit, the size
        /// fits the limit and 1024, has a long side of `min(1024, max)` on
        /// the quad's long axis, and keeps the aspect within a pixel.
        #[test]
        fn kp115_impl_backbox_texture_size_props(
            w in 0.01f32..5000.0,
            h in 0.01f32..5000.0,
            max in 1u32..20000,
        ) {
            let (tw, th) = backbox_texture_size(w, h, max).expect("valid");
            let long = BACKBOX_TEXTURE_LONG_SIDE.min(max);
            prop_assert!(tw >= 1 && th >= 1 && tw <= long && th <= long);
            prop_assert_eq!(tw.max(th), long);
            prop_assert_eq!(tw >= th, w >= h || tw == th);
            let (lw, lh) = if w >= h { (tw, th) } else { (th, tw) };
            let ideal = f64::from(lw) * f64::from(w.min(h)) / f64::from(w.max(h));
            prop_assert!((f64::from(lh) - ideal).abs() <= 0.5 + 1e-6 || lh == 1);
        }
    }

    proptest! {
        /// REQ-VIEW-002 / REQ-VIEW-003: over show_pip × backbox pair × role ×
        /// dedicated, dedicated and Playfield routes are always kept, a PiP
        /// is kept iff `show_pip || !on_backbox`, and the kept routes keep
        /// their order.
        #[test]
        fn kp115_impl_filter_pip_routes_invariants(
            spec in proptest::collection::vec((0u8..3, any::<bool>()), 0..12),
            show in any::<bool>(),
            bb in (any::<bool>(), any::<bool>()),
        ) {
            let routes: Vec<DisplayRoute> = spec
                .iter()
                .enumerate()
                .map(|(i, &(k, d))| route(role_of(k), d, i as i32))
                .collect();
            let kept = filter_pip_routes(routes.clone(), show, bb);
            let expected: Vec<DisplayRoute> = routes
                .iter()
                .copied()
                .filter(|r| {
                    let on = match r.role {
                        SurfaceRole::Backglass => bb.0,
                        SurfaceRole::Score => bb.1,
                        SurfaceRole::Playfield => false,
                    };
                    r.dedicated || r.role == SurfaceRole::Playfield || show || !on
                })
                .collect();
            prop_assert_eq!(&kept, &expected);
            for r in &routes {
                if r.dedicated || r.role == SurfaceRole::Playfield {
                    prop_assert!(kept.contains(r));
                }
            }
            // Order: the kept routes' viewport x (the original index) rises.
            prop_assert!(kept.windows(2).all(|w| w[0].viewport.x < w[1].viewport.x));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use pin_assetgen::art::font_sheet;
    use pin_assetgen::fonts::{BitmapFont, FIRST_CHAR, FONT_5X7, FONT_8X16};
    use proptest::prelude::*;
    use std::collections::BTreeMap;

    type Bundle = BTreeMap<String, Vec<u8>>;

    fn reader(b: &Bundle) -> impl FnMut(&str) -> Result<Vec<u8>, String> + '_ {
        |f| {
            b.get(f)
                .cloned()
                .ok_or_else(|| format!("{f}: not in bundle"))
        }
    }

    /// The kit's sheet of `font` as PNG, with glyph `c` a solid block when
    /// given.
    fn sheet_png(font: &BitmapFont, block: Option<char>) -> Vec<u8> {
        let mut img = font_sheet(font);
        if let Some(c) = block {
            let i = c as u32 - FIRST_CHAR;
            let (cw, ch) = (font.width() + 1, font.height() + 1);
            let (x0, y0) = (1 + (i % 16) * cw, 1 + (i / 16) * ch);
            for y in 0..font.height() {
                for x in 0..font.width() {
                    img.data[((y0 + y) * img.width + x0 + x) as usize] = 255;
                }
            }
        }
        img.to_png().unwrap()
    }

    /// An `assets.toml` mapping the font ids to non-default paths.
    fn assets_toml() -> String {
        use pin_assetgen::{AssetKind, KitEntry, KitManifest, TableMeta};
        let entry = |id: &str, path: &str| KitEntry {
            id: id.into(),
            path: path.into(),
            kind: AssetKind::Font,
            sha256_or_hash: String::new(),
        };
        KitManifest {
            entries: vec![
                entry("font_dmd_5x7", "art/small.png"),
                entry("font_dmd_8x16", "art/big.png"),
            ],
        }
        .to_toml(&TableMeta {
            title: "t".into(),
            palette: Vec::new(),
            seed: 0,
        })
    }

    /// D32 (i): assets.toml maps the ids to non-default paths; a modified
    /// 5x7 sheet there changes the 5x7 font, the 8x16 one equals the kit.
    #[test]
    fn d32_fonts_load_by_asset_id() {
        let mut b = Bundle::new();
        b.insert("assets.toml".into(), assets_toml().into_bytes());
        b.insert("art/small.png".into(), sheet_png(FONT_5X7, Some('A')));
        b.insert("art/big.png".into(), sheet_png(FONT_8X16, None));
        // Decoys at the conventional paths must not be used.
        b.insert("fonts/dmd_5x7.png".into(), b"junk".to_vec());
        b.insert("fonts/dmd_8x16.png".into(), b"junk".to_vec());
        let mut warnings = Vec::new();
        let fonts = load_display_fonts(reader(&b), &mut warnings);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_ne!(fonts.font_5x7(), FONT_5X7);
        assert!(fonts.font_5x7().glyph('A').unwrap().pixel(0, 0));
        assert_eq!(fonts.font_5x7().glyph('B'), FONT_5X7.glyph('B'));
        assert_eq!(fonts.font_8x16(), FONT_8X16);
    }

    /// D32 (ii): without assets.toml (or with an unparsable one, or one
    /// lacking the ids) the conventional kit paths are read.
    #[test]
    fn d32_fonts_fall_back_to_conventional_paths() {
        for manifest in [
            None,
            Some(b"not toml [[[".to_vec()),
            Some(assets_toml().replace("font_dmd_", "other_").into_bytes()),
            Some(vec![0xff, 0xfe]),
        ] {
            let mut b = Bundle::new();
            if let Some(m) = manifest {
                b.insert("assets.toml".into(), m);
            }
            b.insert("fonts/dmd_5x7.png".into(), sheet_png(FONT_5X7, None));
            b.insert("fonts/dmd_8x16.png".into(), sheet_png(FONT_8X16, Some('Z')));
            let mut warnings = Vec::new();
            let fonts = load_display_fonts(reader(&b), &mut warnings);
            assert!(warnings.is_empty(), "{warnings:?}");
            assert_eq!(fonts.font_5x7(), FONT_5X7);
            assert_ne!(fonts.font_8x16(), FONT_8X16);
            assert!(fonts.font_8x16().glyph('Z').unwrap().pixel(0, 0));
        }
    }

    /// D32 / R11 (iii): a missing, malformed, wrong-size or random sheet
    /// gives the built-in font for that sheet and exactly one warning; the
    /// other sheet is unaffected.
    #[test]
    fn d32_r11_bad_sheets_fall_back_with_one_warning() {
        let cases: [(&str, Option<Vec<u8>>); 4] = [
            ("missing", None),
            (
                "malformed",
                Some(b"\x89PNG\r\n\x1a\n garbage bytes, not a PNG".to_vec()),
            ),
            ("wrong size", Some(sheet_png(FONT_8X16, None))),
            (
                "blank",
                Some(
                    pin_assetgen::art::Image::new(97, 49, pin_assetgen::art::ColorType::Gray)
                        .to_png()
                        .unwrap(),
                ),
            ),
        ];
        for (name, bytes) in cases {
            let mut b = Bundle::new();
            if let Some(bytes) = bytes {
                b.insert("fonts/dmd_5x7.png".into(), bytes);
            }
            b.insert("fonts/dmd_8x16.png".into(), sheet_png(FONT_8X16, Some('Q')));
            let mut warnings = Vec::new();
            let fonts = load_display_fonts(reader(&b), &mut warnings);
            assert_eq!(warnings.len(), 1, "{name}: {warnings:?}");
            assert!(
                warnings[0].starts_with("display font font_dmd_5x7: "),
                "{name}: {warnings:?}"
            );
            assert_eq!(fonts.font_5x7(), FONT_5X7, "{name}");
            assert!(fonts.font_8x16().glyph('Q').unwrap().pixel(0, 0), "{name}");
        }
        // Both missing: two warnings, both built-in.
        let mut warnings = Vec::new();
        let fonts = load_display_fonts(|_| Err("no".into()), &mut warnings);
        assert_eq!(warnings.len(), 2);
        assert!(warnings[1].starts_with("display font font_dmd_8x16: "));
        assert_eq!(fonts, pin_render::displays::DisplayFonts::builtin());
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(300))]

        /// R11: random sheet and assets.toml bytes never panic; each sheet
        /// is either parsed or the built-in font with one warning.
        #[test]
        fn r11_random_bundle_bytes_never_panic(
            small in proptest::collection::vec(any::<u8>(), 0..512),
            big in proptest::collection::vec(any::<u8>(), 0..512),
            assets in proptest::collection::vec(any::<u8>(), 0..256),
        ) {
            let mut b = Bundle::new();
            b.insert("assets.toml".into(), assets);
            b.insert("fonts/dmd_5x7.png".into(), small);
            b.insert("fonts/dmd_8x16.png".into(), big);
            let mut warnings = Vec::new();
            let fonts = load_display_fonts(reader(&b), &mut warnings);
            prop_assert_eq!(warnings.len(), 2);
            prop_assert_eq!(fonts, pin_render::displays::DisplayFonts::builtin());
        }
    }

    /// SPEC §4 5.3: the persist key names in manifest order, empty without
    /// a `[persist]` section.
    #[test]
    fn persist_key_names_follow_the_manifest() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tables/apex_circuit/table.toml"
        );
        let text = std::fs::read_to_string(path).unwrap();
        let mut manifest: pin_core::schema::table::TableManifest = toml::from_str(&text).unwrap();
        let names = persist_key_names(&manifest);
        assert_eq!(names.first().map(String::as_str), Some("ball"));
        assert_eq!(names.last().map(String::as_str), Some("last_jackpot"));
        let bonus = names.iter().position(|n| n == "last_bonus").unwrap();
        assert_eq!(
            bonus + 1,
            names.len() - 1,
            "last_jackpot appended after last_bonus"
        );
        manifest.persist = None;
        assert!(persist_key_names(&manifest).is_empty());
    }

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
