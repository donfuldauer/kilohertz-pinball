//! The canvas presents the same validated scene, display routes and cameras
//! as the desktop app. Browser code owns scheduling, never a presenter thread.
use pin_app::orchestrator::table::DisplayCommand;
use pin_app::orchestrator::view::{
    CameraPreset, CameraRig, MachineFrame, TableRenderOptions, TableRenderer, TableVisuals,
    filter_pip_routes, routes_for_window,
};
use pin_core::{FrameStateSnapshot, SceneId};
use pin_engine::{BundleSnapshot, validate_snapshot};
use pin_render::gpu::{CanvasSurface, take_deferred_scope_errors, wgpu};
use pin_render::post::RenderQuality;
use pin_render::topology::{Rect, SurfaceRole};
use pin_render::ui::{OverlayFrame, OverlayPainter};
use std::sync::{
    Arc,
    atomic::{AtomicBool, Ordering},
};

pub(crate) struct Table {
    visuals: TableVisuals,
    camera: CameraRig,
    /// Last submitted view. A new surface, table or renderer starts a cut.
    presented_tick: Option<u64>,
    renderer: TableRenderer,
    quality: RenderQuality,
    persist: [Option<(i64, u64)>; pin_render::displays::MAX_PERSIST_KEYS],
    scores: crate::ui::scores::Scores,
    scene: Option<(SceneId, u64)>,
}

pub(crate) struct BrowserRenderer {
    table: Option<Table>,
    overlay: Option<OverlayFrame>,
    painter: OverlayPainter,
    busy: Arc<AtomicBool>,
    target: CanvasSurface,
}

fn render_options(q: RenderQuality) -> TableRenderOptions {
    TableRenderOptions {
        quality: Some(q),
        shadows: q.settings().shadows,
        ..Default::default()
    }
}

impl BrowserRenderer {
    pub(crate) async fn new(canvas: web_sys::HtmlCanvasElement) -> Result<Self, String> {
        let target = CanvasSurface::new(canvas)
            .await
            .map_err(|e| e.to_string())?;
        let painter = OverlayPainter::new(target.gpu.device(), target.format.remove_srgb_suffix());
        Ok(Self {
            table: None,
            overlay: None,
            painter,
            busy: Arc::default(),
            target,
        })
    }

    // Keep the live display texture, score and original scene start tick
    // intact while a replay uses a different table.
    pub(crate) fn swap_table(&mut self, table: Option<Table>) -> Option<Table> {
        let previous = std::mem::replace(&mut self.table, table);
        if let Some(t) = &mut self.table {
            t.presented_tick = None;
        }
        previous
    }

    pub(crate) fn load(
        &mut self,
        vfs: &pin_assets::Vfs,
    ) -> Result<pin_audio::scene::Scheduler, String> {
        let snapshot = BundleSnapshot::from_vfs_with_limits(vfs, &crate::loader::WEB_ZIP_LIMITS)
            .map_err(|e| e.to_string())?;
        let checked = validate_snapshot("web", snapshot)?;
        let visuals = TableVisuals::of(&checked);
        let timeline = if let Some(displays) = &visuals.displays {
            pin_app::scene_audio::compile(&checked.table, &displays.scenes)?
        } else {
            pin_audio::scene::Scheduler::default()
        };
        let geometry = visuals
            .cabinet_geometry
            .as_ref()
            .ok_or("missing cabinet geometry")?;
        let frame = MachineFrame::from_table(visuals.plan_bounds(), visuals.pitch_deg, geometry);
        let camera = CameraRig::new(frame, CameraPreset::Standard, 1.);
        let quality = self
            .table
            .as_ref()
            .map_or(RenderQuality::Low, |t| t.quality);
        let renderer = TableRenderer::new(
            &self.target.gpu,
            self.target.format,
            (16, 16),
            &visuals,
            render_options(quality),
        )
        .map_err(|e| e.to_string())?;
        self.table = Some(Table {
            visuals,
            camera,
            presented_tick: None,
            renderer,
            quality,
            persist: [None; pin_render::displays::MAX_PERSIST_KEYS],
            scores: Default::default(),
            scene: None,
        });
        Ok(timeline)
    }

    /// The active table's validated assets for close-up menu views.
    pub(crate) fn visuals(&self) -> Option<&TableVisuals> {
        self.table.as_ref().map(|table| &table.visuals)
    }

    pub(crate) fn score(&mut self, player: u8, score: i64, tick: u64) {
        if let Some(t) = self.table.as_mut() {
            t.scores.record(player, score, tick);
            t.renderer
                .apply_display_command(DisplayCommand::Score { player, score }, tick);
        }
    }

    pub(crate) fn persist(&mut self, key: pin_core::PersistKey, value: i64, tick: u64) {
        if let Some(t) = &mut self.table
            && let Some(slot) = t.persist.get_mut(usize::from(key.0))
        {
            *slot = Some((value, tick));
            t.renderer
                .apply_display_command(DisplayCommand::Persist { key, value }, tick);
        }
    }

    pub(crate) fn scene(&mut self, id: SceneId, tick: u64) {
        if let Some(t) = self.table.as_mut() {
            t.scene = Some((id, tick));
            t.renderer
                .apply_display_command(DisplayCommand::Scene(id), tick);
        }
    }

    pub(crate) fn set_overlay(&mut self, ctx: &egui::Context, output: egui::FullOutput) {
        if let Some(old) = self.overlay.replace(OverlayFrame::new(ctx, output)) {
            self.painter.defer(old);
        }
    }

    pub(crate) fn draw(
        &mut self,
        snap: &FrameStateSnapshot,
        width: u32,
        height: u32,
        camera: u32,
        quality: u32,
        pip: bool,
    ) -> Result<bool, String> {
        use wgpu::CurrentSurfaceTexture as Acquire;
        let Some(t) = self.table.as_mut() else {
            return Ok(false);
        };
        let errors = take_deferred_scope_errors();
        if !errors.is_empty() {
            return Err(errors.join("\n"));
        }
        if let Some(reason) = self.target.gpu.device_lost_reason() {
            return Err(format!("device lost: {reason}"));
        }
        self.target
            .gpu
            .device()
            .poll(wgpu::PollType::Poll)
            .map_err(|e| e.to_string())?;
        if self.busy.load(Ordering::Acquire) || width == 0 || height == 0 {
            return Ok(false);
        }
        self.target
            .resize(width, height)
            .map_err(|e| e.to_string())?;
        let gpu = &self.target.gpu;
        let size = (width, height);
        // JS quality index: 0 low, 1 medium, 2 high (the browser presets).
        let quality = *[
            RenderQuality::Low,
            RenderQuality::Medium,
            RenderQuality::High,
        ]
        .get(quality as usize)
        .ok_or("unknown quality")?;
        if t.quality != quality {
            let mut renderer = TableRenderer::new(
                gpu,
                self.target.format,
                size,
                &t.visuals,
                render_options(quality),
            )
            .map_err(|e| e.to_string())?;
            for (player, score, tick) in t.scores.reports() {
                renderer.apply_display_command(DisplayCommand::Score { player, score }, tick)
            }
            for (i, item) in t.persist.iter().enumerate() {
                if let Some((value, tick)) = *item {
                    renderer.apply_display_command(
                        DisplayCommand::Persist {
                            key: pin_core::PersistKey(i as u16),
                            value,
                        },
                        tick,
                    );
                }
            }
            if let Some((scene, tick)) = t.scene {
                renderer.apply_display_command(DisplayCommand::Scene(scene), tick)
            }
            t.renderer = renderer;
            t.quality = quality;
            t.presented_tick = None;
        } else if t.renderer.size() != size {
            t.renderer
                .resize(width, height)
                .map_err(|e| e.to_string())?;
            t.presented_tick = None;
        }
        let preset = *CameraPreset::DESKTOP
            .get(camera as usize)
            .ok_or("unknown camera")?;
        if t.camera.preset() != preset {
            t.camera.set_preset(preset)
        }
        let aspect = width as f32 / height as f32;
        if t.camera.aspect() != aspect {
            t.camera.set_aspect(aspect)
        }
        t.camera.update(snap.tick, t.renderer.camera_balls(snap));
        let frame = match self.target.surface.get_current_texture() {
            Acquire::Success(frame) | Acquire::Suboptimal(frame) => frame,
            Acquire::Timeout | Acquire::Occluded => return Ok(false),
            e => return Err(format!("canvas acquisition: {e:?}")),
        };
        // A skipped acquisition never advances shutter history. Preset
        // changes are eased by the rig and use the same path as tracking.
        if t.presented_tick.is_some_and(|tick| tick <= snap.tick) {
            t.renderer.advance_camera(t.camera.camera());
        } else {
            t.renderer.set_camera(t.camera.camera());
        }
        let score_aspect = t
            .visuals
            .displays
            .as_ref()
            .map_or((4, 1), |assets| assets.score.aspect());
        let mut viewports = vec![(SurfaceRole::Playfield, Rect::new(0, 0, width, height))];
        for (role, inset) in [SurfaceRole::Backglass, SurfaceRole::Score]
            .into_iter()
            .zip(crate::ui::insets::displays(width, height, score_aspect))
        {
            if let Some(r) = inset {
                viewports.push((role, Rect::new(r.x as i32, r.y as i32, r.w, r.h)));
            }
        }
        let routes = filter_pip_routes(
            routes_for_window(0, &viewports, size, size),
            pip,
            t.renderer.backbox_shows_displays(),
        );
        let device = gpu.device();
        let queue = gpu.queue();
        let mut encoder = device.create_command_encoder(&Default::default());
        let view = frame.texture.create_view(&wgpu::TextureViewDescriptor {
            format: Some(self.target.format),
            ..Default::default()
        });
        t.renderer.update_backbox_displays(snap);
        t.renderer
            .prepare_reflections(gpu, snap)
            .map_err(|e| e.to_string())?;
        t.renderer
            .encode(queue, &mut encoder, &view, true, 0, &routes, snap);
        let extra = if let Some(overlay) = self.overlay.take() {
            let target = frame.texture.create_view(&wgpu::TextureViewDescriptor {
                format: Some(self.painter.format()),
                ..Default::default()
            });
            self.painter.paint(
                device,
                queue,
                &mut encoder,
                &target,
                [width, height],
                overlay,
            )
        } else {
            Vec::new()
        };
        queue.submit(extra.into_iter().chain([encoder.finish()]));
        self.busy.store(true, Ordering::Release);
        let busy = Arc::clone(&self.busy);
        queue.on_submitted_work_done(move || busy.store(false, Ordering::Release));
        self.target.present(frame);
        t.presented_tick = Some(snap.tick);
        Ok(true)
    }
}

/// Capture on a separate canvas, so an active game and its display state
/// remain untouched. The bundle still goes through the web and clearance limits.
#[allow(unsafe_code)] // wasm-bindgen export only
#[wasm_bindgen::prelude::wasm_bindgen]
pub async fn render_reference(
    canvas: web_sys::HtmlCanvasElement,
    bytes: Vec<u8>,
) -> Result<Vec<u8>, wasm_bindgen::JsValue> {
    fn error(e: impl std::fmt::Display) -> wasm_bindgen::JsValue {
        wasm_bindgen::JsValue::from_str(&e.to_string())
    }
    let vfs = crate::loader::open_zip(bytes).map_err(error)?;
    let snapshot = BundleSnapshot::from_vfs_with_limits(&vfs, &crate::loader::WEB_ZIP_LIMITS)
        .map_err(error)?;
    let checked = validate_snapshot("web", snapshot).map_err(error)?;
    let target = CanvasSurface::new(canvas).await.map_err(error)?;
    if target.gpu.adapter_info().backend == wgpu::Backend::BrowserWebGpu {
        pin_render::gpu::check_shaders(target.gpu.device())
            .await
            .map_err(error)?;
    }
    let (mut renderer, snapshot) =
        TableRenderer::comparison_frame(&target.gpu, &checked).map_err(error)?;
    let frame = renderer
        .render_to_image_async(&target.gpu, &[], &snapshot)
        .await
        .map_err(error)?;
    let errors = take_deferred_scope_errors();
    if !errors.is_empty() {
        return Err(error(errors.join("\n")));
    }
    Ok(frame.pixels)
}
