//! Presentation of the table frame from the render thread (Subphase 6.0
//! wiring).
//!
//! The 1.4 [`SurfaceSet`](pin_render::gpu::SurfaceSet) only draws debug
//! lines; its only hooks (w8g-d,
//! [`SurfaceFrameHooks`](pin_render::gpu::SurfaceFrameHooks) through
//! `SurfaceSet::render_with`) time its frames' submissions and paint an
//! overlay over the playfield, which is how the debug view gets the GPU
//! frame timer and the profiler HUD ([`DebugViewHooks`](super::DebugViewHooks)).
//! It cannot draw the table. So when a table is loaded, the render thread
//! draws its own frames here: each window's surface gets a
//! [`TableRenderer`] that draws the PBR playfield and the displays routed
//! to that window.
//!
//! The choice is made **per surface** ([`plan_surface`] and
//! [`slot_decision`], both pure and GPU-free):
//!
//! * [`SurfacePlan::Direct`]: drawn and presented by the render thread on
//!   every render-loop iteration. This is the playfield (always; its `Fifo`
//!   or, with VRR, `FifoRelaxed` acquire paces the loop by design) and
//!   a backglass / score window whose chosen mode is non-blocking
//!   (`Mailbox`, `Immediate`; see [`is_blocking_mode`]).
//! * [`SurfacePlan::Presenter`]: a backglass / score window whose chosen
//!   mode is blocking (it offers only `Fifo` / `FifoRelaxed`), or any
//!   backglass / score window with `SurfaceOptions::force_presenter_thread`.
//!   "a separate presenter if only FIFO is available". The render
//!   thread still draws the window's frame (playfield-free: a clear, then
//!   every display routed to it) into an offscreen texture and hands it to
//!   a presenter thread that owns the `wgpu::Surface` through a
//!   latest-frame mailbox (`handoff`, `presenter` modules): the render
//!   thread never acquires or presents that surface, so a vsync-bound
//!   secondary acquire can neither stall the playfield nor block the
//!   render-thread join.
//! * [`SurfacePlan::Unsupported`]: no 8-bit colour format. A secondary
//!   surface planned so is skipped (one stderr note); only an unsupported
//!   **playfield** rejects the set ([`table_set_accepted`]), and the render
//!   thread then falls back to the `SurfaceSet` debug view, which is profiled like the table (GPU
//!   frame
//!   time, `--profiler-hud`) through [`DebugViewHooks`](super::DebugViewHooks)
//!   (w8g-d).
//!
//! Display layers (score display, backglass) blend in display-encoded
//! space on every surface (issue #10). Each slot gets a
//! [`LayerTarget`] at configure time ([`slot_layers`]): a direct `*Srgb`
//! (fallback) surface lists its non-sRGB twin in `view_formats` or gets
//! `COPY_SRC | COPY_DST`, its display renderers are built for the twin and
//! drawn through a [`LayerCompositor`]; a presenter-thread surface is drawn
//! into an offscreen texture of the twin format ([`offscreen_format`]),
//! which the presenter copies (or blits, decoding first) into the `*Srgb`
//! image byte for byte. Non-sRGB surfaces are unchanged.
//!
//! A presenter-thread or skipped secondary surface never turns the cabinet
//! into the debug view, so the table renderer and the sim's display
//! commands (scenes, scores) stay on whenever the playfield can be drawn;
//! display commands reach the renderer of every retained surface, direct
//! or presenter-thread.
//!
//! The in-game menu (issue #84) is painted last into the
//! playfield slot's frame, over the table, the displays and the HUD, before
//! the frame is submitted and presented ([`AppSurfaces::set_menu_overlay`]);
//! while the menu is closed no pass is recorded and frames are unchanged.
//!
//! After a GPU device loss (#133) the render
//! thread dissolves its `AppSurfaces` with [`AppSurfaces::into_sources`]:
//! every direct (and skipped) surface comes back as a [`SurfaceSource`]
//! with its window guard, and the display state the sim sent
//! ([`CarriedState`]) is kept, so a new `AppSurfaces` on a new device shows
//! the same scene and scores ([`AppSurfaces::restore_state`]). A surface
//! owned by a presenter thread comes back too (#232): the thread is stopped
//! and joined and its body hands the surface back as it returns. Only a
//! thread that panicked (its surface dropped while unwinding) or did not
//! stop in time leaves its window in [`SurfaceRecovery::unrecovered`], with
//! the window's guard.

use super::gpu_timer::GpuFrameTimer;
use super::handoff::{
    HANDOFF_SLOTS, Handoff, HandoffStats, JoinClock, PresenterThread, RealClock, TakeFree,
};
use super::hud_fps::FpsOverlay;
use super::presenter::{
    CopyPath, HandBack, PresenterTarget, configure_surface, lock_gpu, offscreen_frame_texture,
    run_presenter,
};
use super::table::DisplayCommand;
use super::view::{
    CameraPreset, CameraRig, TableRenderOptions, TableRenderer, TableVisuals, filter_pip_routes,
    routes_for_window,
};
use crate::ui::{MenuOverlay, MenuState, VsyncMode};
use arrayvec::ArrayVec;
use pin_core::snapshot::FrameStateSnapshot;
use pin_core::triple_buffer::TripleReader;
use pin_render::displays::TransformBlit;
use pin_render::displays::{DisplayRoute, MAX_PERSIST_KEYS, MAX_PLAYERS};
use pin_render::gpu::{
    GpuContext, LayerCompositor, LayerTarget, PRESENTER_JOIN_TIMEOUT, SurfaceOptions,
    SurfaceSource, SurfaceStatus, WindowGuard, choose_present_mode, frame_latency_for,
    lean_quality_for, wgpu,
};
use pin_render::post::RenderQuality;
use pin_render::topology::{Rect, RoleTransform, SurfaceRole, WindowEvent, WindowEventKind};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Spawns a presenter thread (`PresenterThread::spawn`) whose body's
/// result (the surface [`run_presenter`] returns) is handed back through
/// the returned [`HandBack`] when the body returns (#232). A panicking body
/// hands nothing back; what it owns is dropped while unwinding, before the
/// thread drops `guard`. The result is dropped by whichever side holds the
/// last [`HandBack`] clone, so a detached thread that ends late drops it on
/// its own thread, still before `guard`.
fn spawn_handing_back<T: Send + 'static, S: Send + 'static>(
    name: &str,
    guard: WindowGuard,
    handoff: Arc<Handoff<T>>,
    body: impl FnOnce(&Handoff<T>) -> S + Send + 'static,
) -> std::io::Result<(PresenterThread<T>, HandBack<S>)> {
    let handback = HandBack::new();
    let thread_handback = handback.clone();
    let presenter =
        PresenterThread::spawn(name, guard, handoff, move |h| thread_handback.put(body(h)))?;
    Ok((presenter, handback))
}

/// Stops `presenter` (closes its hand-off, joins it within `clock`) and
/// takes what its body handed back (#232). `None` when the body panicked
/// or the thread did not stop in time (detached).
fn stop_and_take<T, S>(
    presenter: &mut PresenterThread<T>,
    handback: &HandBack<S>,
    clock: &mut impl JoinClock,
) -> Option<S> {
    presenter
        .stop_with(clock)
        .is_ok()
        .then(|| handback.take())
        .flatten()
}

/// The 8-bit colour format of a surface the table renderer can draw.
fn pick_format(formats: &[wgpu::TextureFormat]) -> Option<wgpu::TextureFormat> {
    use wgpu::TextureFormat as F;
    formats
        .iter()
        .copied()
        .find(|f| matches!(f, F::Bgra8Unorm | F::Rgba8Unorm))
        .or_else(|| {
            formats
                .iter()
                .copied()
                .find(|f| matches!(f, F::Bgra8UnormSrgb | F::Rgba8UnormSrgb))
        })
}

/// The format the render thread draws a presenter-thread surface's frames
/// in (the offscreen pool textures): the surface `format` without its sRGB
/// suffix, so the frame's display layers blend in display-encoded space
/// with no compositing step (issue #10). The presenter's copy into the
/// surface moves the bytes unchanged (`copy_texture_to_texture` allows
/// formats that differ only in sRGB-ness; the blit decodes first,
/// [`FrameCopy::with_source`](super::presenter::FrameCopy::with_source)).
/// A non-sRGB `format` is returned unchanged.
pub(crate) fn offscreen_format(format: wgpu::TextureFormat) -> wgpu::TextureFormat {
    format.remove_srgb_suffix()
}

/// How one slot's frames are drawn, from its surface `format`, whether it
/// is `threaded` (presenter thread), its presenter copy `path`, the
/// adapter's `downlevel` flags and the surface's allowed `usages` (pure).
///
/// Returns `(draw_format, layers, usage)`: the format of the texture the
/// render thread draws into (the surface for a direct slot,
/// [`offscreen_format`] for a threaded one), the [`LayerTarget`] of that
/// texture (`LayerTarget::for_target(draw_format, downlevel, usages)`;
/// always [`LayerTarget::Direct`] for a threaded slot, whose offscreen
/// format is never `*Srgb`), and the surface's configured usage
/// (`RENDER_ATTACHMENT`, or the copy path's usages, plus
/// [`LayerTarget::extra_usages`]). The surface's `view_formats` are
/// [`LayerTarget::view_formats`].
/// The surface configuration of one slot; the frame latency follows the
/// role ([`frame_latency_for`]), everything else is as given.
fn slot_surface_config(
    role: SurfaceRole,
    usage: wgpu::TextureUsages,
    format: wgpu::TextureFormat,
    (w, h): (u32, u32),
    present_mode: wgpu::PresentMode,
    alpha_mode: wgpu::CompositeAlphaMode,
    view_formats: Vec<wgpu::TextureFormat>,
) -> wgpu::SurfaceConfiguration {
    wgpu::SurfaceConfiguration {
        usage,
        format,
        color_space: Default::default(),
        width: w,
        height: h,
        present_mode,
        desired_maximum_frame_latency: frame_latency_for(role),
        alpha_mode,
        view_formats,
    }
}

pub(super) const CPU_QUALITY: RenderQuality = RenderQuality::Minimum;

fn software_warning(preference: Option<RenderQuality>, fallback: &str) -> String {
    match preference {
        Some(q) => format!(
            "software graphics adapter, using configured {} quality (Automatic selects {})",
            q.label(),
            CPU_QUALITY.label(),
        ),
        None => fallback.to_owned(),
    }
}

/// `render` as the app starts it on `info`: lean on a CPU adapter (one call
/// of `warn`), unchanged otherwise.
fn render_options_for_adapter(
    info: &wgpu::AdapterInfo,
    render: TableRenderOptions,
    warn: &mut dyn FnMut(&str),
) -> TableRenderOptions {
    match lean_quality_for(info, warn) {
        Some(q) => TableRenderOptions {
            quality: Some(CPU_QUALITY),
            post: q.apply_to_post(render.post),
            ..render
        },
        None => render,
    }
}

pub(crate) fn slot_layers(
    format: wgpu::TextureFormat,
    threaded: bool,
    path: CopyPath,
    downlevel: wgpu::DownlevelFlags,
    usages: wgpu::TextureUsages,
) -> (wgpu::TextureFormat, LayerTarget, wgpu::TextureUsages) {
    let draw_format = if threaded {
        offscreen_format(format)
    } else {
        format
    };
    let layers = LayerTarget::for_target(draw_format, downlevel, usages);
    let base = if threaded {
        path.target_usages()
    } else {
        wgpu::TextureUsages::RENDER_ATTACHMENT
    };
    (draw_format, layers, base | layers.extra_usages())
}

/// `true` for a present mode whose `get_current_texture` / `present` can
/// wait for vertical blank (`Fifo`, `FifoRelaxed`, `AutoVsync`); `false`
/// for the non-blocking modes (`Mailbox`, `Immediate`, `AutoNoVsync`).
pub fn is_blocking_mode(mode: wgpu::PresentMode) -> bool {
    use wgpu::PresentMode as M;
    match mode {
        M::Fifo | M::FifoRelaxed | M::AutoVsync => true,
        M::Mailbox | M::Immediate | M::AutoNoVsync => false,
    }
}

/// How one surface is presented (see the module docs).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SurfacePlan {
    /// Drawn and presented by the render thread every render-loop
    /// iteration with this mode (the playfield, or a backglass / score
    /// surface with a non-blocking mode).
    Direct(wgpu::PresentMode),
    /// A backglass / score surface drawn by the render thread into an
    /// offscreen frame and presented with this mode by its own presenter
    /// thread (a blocking chosen mode, or a forced presenter thread).
    Presenter(wgpu::PresentMode),
    /// No 8-bit colour format: the table renderer cannot draw it.
    Unsupported,
}

/// The plan of a `role` surface offering `formats` and `present_modes`
/// under `opts` (pure; see the module docs).
///
/// The playfield is always [`SurfacePlan::Direct`] when it has an 8-bit
/// format (it paces the loop; forcing never applies to it). A backglass /
/// score surface is [`SurfacePlan::Presenter`] when the §2.2 policy
/// ([`choose_present_mode`]) picks a blocking mode for it or when
/// `opts.force_presenter_thread` is set (then with the mode the policy
/// picked, e.g. `Mailbox`), and [`SurfacePlan::Direct`] otherwise.
pub fn plan_surface(
    role: SurfaceRole,
    formats: &[wgpu::TextureFormat],
    present_modes: &[wgpu::PresentMode],
    opts: SurfaceOptions,
) -> SurfacePlan {
    if pick_format(formats).is_none() {
        return SurfacePlan::Unsupported;
    }
    let mode = choose_present_mode(role, present_modes, opts.vrr).mode();
    if role != SurfaceRole::Playfield && (is_blocking_mode(mode) || opts.force_presenter_thread) {
        SurfacePlan::Presenter(mode)
    } else {
        SurfacePlan::Direct(mode)
    }
}

/// What [`AppSurfaces::new`] does with one surface source.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SlotDecision {
    /// Configure the surface with this mode and format and draw and present
    /// it from the render thread every render-loop iteration.
    Draw(wgpu::PresentMode, wgpu::TextureFormat),
    /// A backglass / score surface: configure it with this mode and format,
    /// hand it to its own presenter thread, and draw its frames offscreen
    /// on the render thread.
    Present(wgpu::PresentMode, wgpu::TextureFormat),
    /// A backglass / score surface without an 8-bit format: not drawn (one
    /// stderr note).
    Skip,
    /// A playfield surface that cannot be drawn: the whole table set is
    /// rejected.
    Reject,
}

/// The decision for a `role` surface planned `plan` whose 8-bit format is
/// `format` (pure). A playfield with a format is always
/// [`SlotDecision::Draw`] (never a presenter thread: it paces the loop). A
/// backglass / score surface is [`SlotDecision::Present`] when `plan` says
/// [`SurfacePlan::Presenter`] or its mode is blocking (even if `plan` says
/// [`SurfacePlan::Direct`]), so the render thread never acquires a
/// blocking secondary surface; otherwise [`SlotDecision::Draw`].
pub fn slot_decision(
    role: SurfaceRole,
    plan: SurfacePlan,
    format: Option<wgpu::TextureFormat>,
) -> SlotDecision {
    match (role, plan, format) {
        (SurfaceRole::Playfield, SurfacePlan::Direct(m) | SurfacePlan::Presenter(m), Some(f)) => {
            SlotDecision::Draw(m, f)
        }
        (SurfaceRole::Playfield, _, _) => SlotDecision::Reject,
        (_, SurfacePlan::Presenter(m), Some(f)) => SlotDecision::Present(m, f),
        (_, SurfacePlan::Direct(m), Some(f)) if is_blocking_mode(m) => SlotDecision::Present(m, f),
        (_, SurfacePlan::Direct(m), Some(f)) => SlotDecision::Draw(m, f),
        (_, _, _) => SlotDecision::Skip,
    }
}

/// Whether the table renderer can present a window set whose surfaces got
/// `plans`: at least one surface is drawn directly ([`SurfacePlan::Direct`])
/// and no playfield surface is [`SurfacePlan::Unsupported`] (unsupported
/// secondary surfaces are skipped and [`SurfacePlan::Presenter`] ones are
/// presented by their own threads; neither rejects the set, but neither
/// counts as the directly drawn surface either).
pub fn table_set_accepted(plans: &[(SurfaceRole, SurfacePlan)]) -> bool {
    plans
        .iter()
        .any(|(_, p)| matches!(p, SurfacePlan::Direct(_)))
        && !plans
            .iter()
            .any(|(r, p)| *r == SurfaceRole::Playfield && *p == SurfacePlan::Unsupported)
}

/// The index of `role` in a per-window array such as
/// [`StatsSnapshot::window_presented`](super::StatsSnapshot::window_presented)
/// (#313): Playfield 0, Backglass 1, Score 2.
pub(crate) const fn role_index(role: SurfaceRole) -> usize {
    match role {
        SurfaceRole::Playfield => 0,
        SurfaceRole::Backglass => 1,
        SurfaceRole::Score => 2,
    }
}

/// Presents per window role of one render-loop frame by the render thread
/// itself (#313, pure, no allocation): `direct` gives, per slot in the
/// order of `statuses`, `Some(role)` for a surface the render thread
/// presents and `None` for a presenter-thread surface (whose
/// [`SurfaceStatus::Presented`] is a hand-off, counted by its thread when
/// it presents). Indexed by [`role_index`].
pub(crate) fn count_direct_presents(
    direct: impl Iterator<Item = Option<SurfaceRole>>,
    statuses: &[SurfaceStatus],
) -> [u64; 3] {
    let mut out = [0u64; 3];
    for (role, st) in direct.zip(statuses) {
        if let (Some(role), SurfaceStatus::Presented) = (role, st) {
            out[role_index(role)] += 1;
        }
    }
    out
}

/// How a retained surface is presented ([`AppSurfaces::slots`]).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum SlotPath {
    /// Acquired and presented by the render thread.
    Direct,
    /// Drawn offscreen by the render thread, presented by its own presenter
    /// thread along this copy path.
    PresenterThread(CopyPath),
}

/// One retained surface as seen from outside ([`AppSurfaces::slots`]).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SlotInfo {
    /// Window index (as in [`WindowEvent`]).
    pub window: usize,
    /// The window's primary role.
    pub role: SurfaceRole,
    /// Direct or presenter thread.
    pub path: SlotPath,
    /// The configured present mode.
    pub mode: wgpu::PresentMode,
    /// The surface format (a presenter-thread surface's frames are drawn
    /// in its non-sRGB twin, see the module docs).
    pub format: wgpu::TextureFormat,
    /// Display commands its renderer applied so far.
    pub display_commands: u64,
    /// The hand-off counters of a presenter-thread surface.
    pub presenter: Option<HandoffStats>,
    /// A presenter-thread surface whose thread ended (closed hand-off):
    /// no longer drawn.
    pub dead: bool,
}

/// A surface the render thread acquires and presents itself.
struct Direct {
    needs_configure: bool,
    /// Its surface was configured with this target's view formats and
    /// usages (format and capabilities never change on resize, so it is
    /// kept for the slot's lifetime).
    layers: LayerCompositor,
    config: wgpu::SurfaceConfiguration,
    /// The present modes the surface offers (KP-238: the playfield's mode
    /// can be re-selected live from these).
    present_modes: Vec<wgpu::PresentMode>,
    surface: wgpu::Surface<'static>,
    /// Dropped after `surface` (field order).
    _keep_alive: Option<WindowGuard>,
}

/// A surface owned by a presenter thread; the render thread keeps the
/// frame pool's textures (inside the hand-off) and the thread handle.
struct Threaded {
    mode: wgpu::PresentMode,
    /// The surface format.
    format: wgpu::TextureFormat,
    /// The offscreen frame format ([`offscreen_format`]).
    draw_format: wgpu::TextureFormat,
    /// Layers of the offscreen frames (always direct).
    layers: LayerCompositor,
    path: CopyPath,
    /// The presenter thread ended: stop drawing (one stderr note).
    dead: bool,
    presenter: PresenterThread<wgpu::Texture>,
    /// The surface the thread hands back when its hand-off closes (#232).
    /// Dropped after `presenter` and before `keep_alive` (field order).
    handback: HandBack<wgpu::Surface<'static>>,
    /// A clone of the window guard the thread holds, so the window stays
    /// guarded after the thread is stopped ([`AppSurfaces::into_sources`]).
    /// Dropped after `presenter` and `handback` (field order).
    keep_alive: Option<WindowGuard>,
}

enum SlotKind {
    Direct(Direct),
    Threaded(Threaded),
}

struct Slot {
    window: usize,
    role: SurfaceRole,
    planned: Vec<(SurfaceRole, Rect)>,
    planned_size: (u32, u32),
    pixel_size: (u32, u32),
    minimized: bool,
    /// The drawn routes: [`routes_for_window`] of `planned` at
    /// `route_size`, then [`filter_pip_routes`] (#115 KP-034).
    routes: Vec<DisplayRoute>,
    /// The pixel size `routes` were computed for.
    route_size: (u32, u32),
    renderer: TableRenderer,
    kind: SlotKind,
    /// The role transform of a dedicated backglass / score window (#539
    /// KP-242; identity for the playfield, whose rotation is the Cabinet
    /// camera's): its renderer is laid out at
    /// [`RoleTransform::layout_size`] and its frames go through `layout`.
    transform: RoleTransform,
    /// The layout texture and blit of a transformed frame (a mirrored
    /// Cabinet playfield or a transformed secondary window); created on the
    /// first transformed frame and again only when its size changes.
    layout: Option<Box<LayoutTarget>>,
}

/// A frame drawn untransformed into `texture` and copied onto the window by
/// `blit` (#539 KP-242).
struct LayoutTarget {
    texture: wgpu::Texture,
    view: wgpu::TextureView,
    blit: TransformBlit,
}

impl LayoutTarget {
    /// A layout texture of `size` and `format` (with the frame's layer view
    /// formats and usages, sampled by the blit) and a blit into `format`.
    fn new(
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        layers: LayerTarget,
        size: (u32, u32),
    ) -> LayoutTarget {
        let view_formats = layers.view_formats();
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            texture_binding_view_dimension: None,
            label: Some("role layout frame"),
            size: wgpu::Extent3d {
                width: size.0.max(1),
                height: size.1.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT
                | wgpu::TextureUsages::TEXTURE_BINDING
                | layers.extra_usages(),
            view_formats: &view_formats,
        });
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        let mut blit = TransformBlit::new(device, format);
        blit.set_source(device, &view);
        LayoutTarget {
            texture,
            view,
            blit,
        }
    }

    /// `slot` (an existing target, kept when its size and format match) or
    /// a new one.
    fn ensure<'a>(
        slot: &'a mut Option<Box<LayoutTarget>>,
        device: &wgpu::Device,
        format: wgpu::TextureFormat,
        layers: LayerTarget,
        size: (u32, u32),
    ) -> &'a mut LayoutTarget {
        let want = wgpu::Extent3d {
            width: size.0.max(1),
            height: size.1.max(1),
            depth_or_array_layers: 1,
        };
        let stale = slot
            .as_ref()
            .is_none_or(|t| t.texture.size() != want || t.texture.format() != format);
        if stale {
            *slot = Some(Box::new(LayoutTarget::new(device, format, layers, size)));
        }
        slot.as_deref_mut().expect("layout target just set")
    }
}

/// The routes a slot draws (#115 KP-034): the routes of its
/// planned viewports at `pixel_size` ([`routes_for_window`]), without the
/// PiPs of displays its renderer shows on the 3D backbox unless `show_pip`
/// ([`filter_pip_routes`]). Dedicated routes (cabinet mode)
/// are always kept.
fn slot_routes(
    window: usize,
    planned: &[(SurfaceRole, Rect)],
    planned_size: (u32, u32),
    pixel_size: (u32, u32),
    show_pip: bool,
    renderer: &TableRenderer,
) -> Vec<DisplayRoute> {
    filter_pip_routes(
        routes_for_window(window, planned, planned_size, pixel_size),
        show_pip,
        renderer.backbox_shows_displays(),
    )
}

impl Slot {
    /// Whether display commands still reach this slot's renderer.
    fn live(&self) -> bool {
        !matches!(&self.kind, SlotKind::Threaded(t) if t.dead)
    }
}

/// The table's surfaces: the playfield and non-blocking secondary surfaces
/// presented directly from the render thread, blocking (or forced)
/// backglass / score surfaces through their own presenter threads (see the
/// module docs).
pub struct AppSurfaces {
    device: wgpu::Device,
    queue: wgpu::Queue,
    /// Serialises `queue.submit` and `Surface::configure` across the render
    /// thread and the presenter threads.
    gpu_lock: Arc<Mutex<()>>,
    slots: Vec<Slot>,
    frames: u64,
    skipped: usize,
    /// GPU frame timing (7.1 hook 3), when the device supports it.
    timer: Option<GpuFrameTimer>,
    adapter_quality: RenderQuality,
    quality: RenderQuality,
    /// The in-game menu, painted over the playfield (issue #84).
    menu: Option<Box<MenuOverlay>>,
    /// Sources [`slot_decision`] skipped (no 8-bit format): kept, never
    /// drawn, so [`into_sources`](Self::into_sources) can hand them back.
    parked: Vec<SurfaceSource>,
    /// The display state the sim sent, replayed after a rebuild (boxed:
    /// the presenter enum stays small).
    displays: Box<DisplayMemory>,
    /// The playfield camera rig (issue #101): `None`
    /// keeps the renderer's own camera (frames unchanged).
    camera: Option<Box<PlayfieldCamera>>,
    /// Draw the PiPs of displays shown on the 3D backbox too (`config.toml`
    /// `show_pip`, #115 KP-034; default off).
    show_pip: bool,
    /// A cabinet presentation was applied ([`set_cabinet`](Self::set_cabinet)).
    cabinet_applied: bool,
    /// The FPS counter (KP-238), painted over the playfield before the
    /// menu while `fps_visible`.
    fps: Option<Box<FpsOverlay>>,
    fps_visible: bool,
}

/// A camera rig driving the first playfield slot's renderer
/// ([`AppSurfaces::set_camera_rig`]).
struct PlayfieldCamera {
    rig: CameraRig,
    buttons: Option<super::threads::CabinetButtons>,
    /// Consumed only when the first frame of the new view actually draws.
    cut: bool,
    /// The renderer size the rig's aspect was last set for.
    size: (u32, u32),
}

impl PlayfieldCamera {
    /// Before the playfield of `snap` is encoded: keeps the rig's aspect
    /// equal to the renderer's (`set_aspect` only when the size changed),
    /// advances it to the snapshot's tick with its live balls (the same
    /// tick again for a repeated frame: `dt = 0`) and hands its camera to
    /// the renderer. Tick time only (R6); allocates nothing.
    fn drive(&mut self, renderer: &mut TableRenderer, snap: &FrameStateSnapshot) {
        let size = renderer.size();
        if size != self.size && size.0 > 0 && size.1 > 0 {
            self.rig.set_aspect(size.0 as f32 / size.1 as f32);
            self.size = size;
        }
        self.rig.update(snap.tick, renderer.camera_balls(snap));
        // A mirrored Cabinet view (#539 KP-242) is rendered unmirrored (a
        // mirrored projection would reverse the triangle winding and cull
        // the wrong faces) and flipped afterwards by the slot's
        // role-transform blit ([`PlayfieldCamera::frame_transform`]).
        let mut camera = self.rig.camera();
        if CameraRig::camera_is_mirrored(&camera) {
            CameraRig::mirror_camera_x(&mut camera);
        }
        if std::mem::take(&mut self.cut) {
            renderer.set_camera(camera);
        } else {
            renderer.advance_camera(camera);
        }
        if let Some(buttons) = &self.buttons {
            let (start, action) = buttons.read();
            renderer.set_cabinet_buttons(start, action);
        }
    }
}

impl PlayfieldCamera {
    /// The transform of the playfield frame (#539 KP-242): a horizontal
    /// mirror while the rig shows a mirrored Cabinet view, else none (the
    /// Cabinet camera's rotation is in its projection).
    fn frame_transform(&self) -> RoleTransform {
        RoleTransform {
            mirror: self.rig.mirrored(),
            ..RoleTransform::NONE
        }
    }
}

/// Why one source could not get a slot, and the source when it was not
/// consumed.
struct SlotError {
    message: String,
    source: Option<SurfaceSource>,
}

/// The display state the sim's [`DisplayCommand`]s built, in the least
/// commands that rebuild it: the last scene shown (with its start time)
/// and the latest player scores and rule values. Replaying it into a fresh renderer
/// reproduces the scene and score state of one that applied every command
/// (a renderer keeps the last scene, latest value per key and score per player,
/// for players below [`MAX_PLAYERS`]). Pure; carried across a device-loss
/// rebuild (#133).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DisplayMemory {
    scene: Option<(DisplayCommand, u64)>,
    scores: [Option<(i64, u64)>; MAX_PLAYERS],
    persist: [Option<(i64, u64)>; MAX_PERSIST_KEYS],
}

impl Default for DisplayMemory {
    fn default() -> Self {
        Self {
            scene: None,
            scores: [None; MAX_PLAYERS],
            persist: [None; MAX_PERSIST_KEYS],
        }
    }
}

impl DisplayMemory {
    /// Remembers `cmd`, applied at `now_ms`.
    pub fn record(&mut self, cmd: DisplayCommand, now_ms: u64) {
        match cmd {
            DisplayCommand::Scene(_) => self.scene = Some((cmd, now_ms)),
            DisplayCommand::SceneAt { tick, .. } => self.scene = Some((cmd, tick)),
            DisplayCommand::Persist { key, value } => {
                if let Some(slot) = self.persist.get_mut(usize::from(key.0)) {
                    *slot = Some((value, now_ms));
                }
            }
            DisplayCommand::Score { player, score } => {
                if let Some(slot) = self.scores.get_mut(usize::from(player)) {
                    *slot = Some((score, now_ms));
                }
            }
        }
    }

    /// `true` when nothing was recorded.
    pub fn is_empty(&self) -> bool {
        self.scene.is_none()
            && self.scores.iter().all(Option::is_none)
            && self.persist.iter().all(Option::is_none)
    }

    /// The commands that rebuild the state, in order: every recorded
    /// player's score, then rule values in key order, then the last scene.
    pub fn replay(&self) -> impl Iterator<Item = (DisplayCommand, u64)> + '_ {
        let scores = self.scores.iter().enumerate().filter_map(|(p, s)| {
            s.map(|(score, t)| {
                (
                    DisplayCommand::Score {
                        player: p as u8,
                        score,
                    },
                    t,
                )
            })
        });
        let persist = self.persist.iter().enumerate().filter_map(|(key, entry)| {
            entry.map(|(value, t)| {
                (
                    DisplayCommand::Persist {
                        key: pin_core::PersistKey(key as u16),
                        value,
                    },
                    t,
                )
            })
        });
        scores.chain(persist).chain(self.scene)
    }
}

/// What [`AppSurfaces`] carries across a rebuild besides its surfaces
/// ([`AppSurfaces::restore_state`]).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CarriedState {
    /// The display scenes and scores the sim sent.
    pub displays: DisplayMemory,
    /// Windows that were minimised or hidden.
    pub minimized: Vec<usize>,
}

/// A window whose surface could not be handed back: its presenter thread
/// panicked (dropping the surface) or did not stop in time (#232). The
/// thread was stopped or detached; the window's guard is kept here so the
/// window stays guarded.
pub struct UnrecoveredSurface {
    /// Window index.
    pub window: usize,
    /// The window's primary role.
    pub role: SurfaceRole,
    /// The window guard (a clone of the one the thread held).
    pub keep_alive: Option<WindowGuard>,
}

/// The surfaces of a dissolved [`AppSurfaces`]
/// ([`AppSurfaces::into_sources`]): ready for [`AppSurfaces::new`] on a new
/// device of the same instance.
pub struct SurfaceRecovery {
    /// Surfaces handed back, in slot order (then the skipped ones), with
    /// their window guards and current pixel sizes.
    pub sources: Vec<SurfaceSource>,
    /// Surfaces that could not be handed back.
    pub unrecovered: Vec<UnrecoveredSurface>,
    /// Display and window state to restore on the new surfaces.
    pub state: CarriedState,
    /// Frames the dissolved presenter threads presented over their life,
    /// per window role (Playfield 0, Backglass 1, Score 2; #313), read
    /// after each thread was stopped. A detached presenter's count
    /// is not final and is excluded. The render thread banks them into
    /// its per-window present counters, so the counters keep rising across
    /// a device-loss rebuild.
    pub presenter_presented: [u64; 3],
}

impl SurfaceRecovery {
    /// Keeps the recovered sources current while no `AppSurfaces` exists:
    /// pixel and logical resizes update the window's source, minimise / hide
    /// and restore / show update [`CarriedState::minimized`].
    pub fn handle_window_event(&mut self, ev: &WindowEvent) {
        match ev.kind {
            WindowEventKind::Resized { w, h } => {
                if let Some(src) = self.sources.iter_mut().find(|s| s.window == ev.window) {
                    src.resize_recovered_viewports((w, h));
                }
            }
            WindowEventKind::PixelSizeChanged { w, h } => {
                if let Some(src) = self.sources.iter_mut().find(|s| s.window == ev.window) {
                    src.pixel_size = (w, h);
                }
            }
            WindowEventKind::Minimized | WindowEventKind::Hidden => {
                if !self.state.minimized.contains(&ev.window) {
                    self.state.minimized.push(ev.window);
                }
            }
            WindowEventKind::Restored
            | WindowEventKind::Shown
            | WindowEventKind::Maximized
            | WindowEventKind::Exposed => self.state.minimized.retain(|&w| w != ev.window),
            _ => {}
        }
    }

    /// One line naming the windows whose surfaces could not be handed
    /// back, `None` when every surface was.
    pub fn unrecovered_note(&self) -> Option<String> {
        if self.unrecovered.is_empty() {
            return None;
        }
        let list: Vec<String> = self
            .unrecovered
            .iter()
            .map(|u| format!("window {} ({:?})", u.window, u.role))
            .collect();
        Some(format!(
            "the surface of {} was owned by a presenter thread and cannot be recovered",
            list.join(", ")
        ))
    }
}

/// [`AppSurfaces::try_new`] failed: the reason and every surface that
/// could be handed back.
pub struct AppSurfacesError {
    /// What failed (as [`AppSurfaces::new`] reports it).
    pub message: String,
    /// The sources (and unrecovered windows) for another attempt.
    pub recovery: SurfaceRecovery,
}

impl AppSurfaces {
    /// Exclude presenter submits while the render thread destroys its own
    /// device. The callback must not acquire the GPU lock or join a thread.
    pub(super) fn with_gpu_lock(&self, f: impl FnOnce()) {
        let _guard = lock_gpu(&self.gpu_lock);
        f();
    }

    /// The plan of every source, in source order ([`plan_surface`] on the
    /// surface's capabilities).
    pub fn plan(
        ctx: &GpuContext,
        sources: &[SurfaceSource],
        opts: SurfaceOptions,
    ) -> Vec<SurfacePlan> {
        sources
            .iter()
            .map(|s| {
                let caps = s.surface.get_capabilities(ctx.adapter());
                plan_surface(s.role(), &caps.formats, &caps.present_modes, opts)
            })
            .collect()
    }

    /// Configures every source [`slot_decision`] marks
    /// [`SlotDecision::Draw`] or [`SlotDecision::Present`] and builds its
    /// renderer; a [`SlotDecision::Present`] source's surface moves to a new
    /// presenter thread (with its window guard). A [`SlotDecision::Skip`]
    /// (no 8-bit format) source gets one note on stderr and no slot.
    ///
    /// # Errors
    /// An unsupported playfield surface (the caller falls back to the debug
    /// view, see [`table_set_accepted`]), a surface that cannot be
    /// configured, a renderer that cannot be built, or a presenter thread
    /// that cannot be spawned.
    pub fn new(
        ctx: &GpuContext,
        sources: Vec<SurfaceSource>,
        opts: SurfaceOptions,
        visuals: &TableVisuals,
        render: TableRenderOptions,
    ) -> Result<AppSurfaces, String> {
        Self::try_new(ctx, sources, opts, visuals, render).map_err(|e| e.message)
    }

    /// [`new`](Self::new) that hands the sources back on failure (for
    /// another attempt, #133): every source not yet consumed and every slot
    /// built so far ([`into_sources`](Self::into_sources)). A source whose
    /// presenter thread could not be spawned is lost (its surface moved
    /// into the thread body).
    ///
    /// # Errors
    /// As [`new`](Self::new), with the recovered sources.
    pub fn try_new(
        ctx: &GpuContext,
        sources: Vec<SurfaceSource>,
        opts: SurfaceOptions,
        visuals: &TableVisuals,
        render: TableRenderOptions,
    ) -> Result<AppSurfaces, Box<AppSurfacesError>> {
        // One warning per call; a software adapter starts lean.
        // Keep automatic selection independent of an explicit preference
        // so switching back to Automatic restores the adapter budget.
        let automatic = render_options_for_adapter(
            &ctx.adapter_info(),
            TableRenderOptions {
                quality: None,
                ..render
            },
            &mut |m| eprintln!("pin_app: warning: {}", software_warning(render.quality, m)),
        );
        let adapter_quality = automatic.quality.unwrap_or_default();
        let quality = render.quality.unwrap_or(adapter_quality);
        let render = TableRenderOptions {
            quality: Some(quality),
            ..render
        };
        let mut out = AppSurfaces {
            adapter_quality,
            quality,
            device: ctx.device().clone(),
            queue: ctx.queue().clone(),
            gpu_lock: Arc::new(Mutex::new(())),
            slots: Vec::with_capacity(sources.len()),
            frames: 0,
            skipped: 0,
            timer: None,
            menu: None,
            parked: Vec::new(),
            displays: Box::default(),
            camera: None,
            show_pip: false,
            cabinet_applied: false,
            fps: None,
            fps_visible: false,
        };
        let mut rest = sources.into_iter();
        while let Some(src) = rest.next() {
            match out.add_slot(ctx, src, opts, visuals, render) {
                Ok(()) => {}
                Err(e) => {
                    let SlotError { message, source } = *e;
                    let mut recovery = out.into_sources();
                    recovery.sources.extend(source);
                    recovery.sources.extend(rest);
                    return Err(Box::new(AppSurfacesError { message, recovery }));
                }
            }
        }
        debug_assert!(
            out.drawn_modes()
                .all(|(r, m)| r == SurfaceRole::Playfield || !is_blocking_mode(m)),
            "the render thread presents a backglass / score surface with a blocking mode"
        );
        Ok(out)
    }

    /// Configures `src` and adds its slot (or parks a skipped source).
    /// `Err` with the reason and, when it was not consumed, the source.
    fn add_slot(
        &mut self,
        ctx: &GpuContext,
        src: SurfaceSource,
        opts: SurfaceOptions,
        visuals: &TableVisuals,
        render: TableRenderOptions,
    ) -> Result<(), Box<SlotError>> {
        let fail = |message: String, source: Option<SurfaceSource>| {
            Box::new(SlotError { message, source })
        };
        let (device, queue, gpu_lock) = (&self.device, &self.queue, &self.gpu_lock);
        {
            let role = src.role();
            let caps = src.surface.get_capabilities(ctx.adapter());
            let plan = plan_surface(role, &caps.formats, &caps.present_modes, opts);
            let (mode, format, threaded) =
                match slot_decision(role, plan, pick_format(&caps.formats)) {
                    SlotDecision::Draw(m, f) => (m, f, false),
                    SlotDecision::Present(m, f) => (m, f, true),
                    SlotDecision::Reject => {
                        return Err(fail(
                            format!("window {} ({role:?}): no 8-bit surface format", src.window),
                            Some(src),
                        ));
                    }
                    SlotDecision::Skip => {
                        eprintln!(
                            "pin_app: window {} ({role:?}) offers no 8-bit surface format; \
                             not drawing it",
                            src.window
                        );
                        self.skipped += 1;
                        self.parked.push(src);
                        return Ok(());
                    }
                };
            let path = CopyPath::for_usages(caps.usages);
            let (draw_format, layers, usage) = slot_layers(
                format,
                threaded,
                path,
                ctx.adapter().get_downlevel_capabilities().flags,
                caps.usages,
            );
            let (w, h) = (src.pixel_size.0.max(1), src.pixel_size.1.max(1));
            let config = slot_surface_config(
                role,
                usage,
                format,
                (w, h),
                mode,
                caps.alpha_modes
                    .first()
                    .copied()
                    .unwrap_or(wgpu::CompositeAlphaMode::Auto),
                layers.view_formats(),
            );
            if !configure_surface(device, &src.surface, &config, gpu_lock) {
                return Err(fail(
                    format!("window {} ({role:?}): configure failed", src.window),
                    Some(src),
                ));
            }
            // Post and debug draw in the frame's format; the displays in
            // the layer format (the twin of an `*Srgb` surface).
            let renderer = match TableRenderer::with_layer_format(
                ctx,
                draw_format,
                layers.layer_format(),
                (w, h),
                visuals,
                render,
            ) {
                Ok(r) => r,
                Err(e) => {
                    return Err(fail(
                        format!("window {} ({role:?}): {e}", src.window),
                        Some(src),
                    ));
                }
            };
            let planned: Vec<(SurfaceRole, Rect)> = src.viewports.iter().copied().collect();
            let routes = slot_routes(
                src.window,
                &planned,
                src.logical_size,
                (w, h),
                self.show_pip,
                &renderer,
            );
            let (window, logical_size, pixel_size) = (src.window, src.logical_size, src.pixel_size);
            let kind = if threaded {
                let handoff = Arc::new(Handoff::new(HANDOFF_SLOTS, (w, h)));
                let target = PresenterTarget {
                    device: device.clone(),
                    queue: queue.clone(),
                    surface: src.surface,
                    config,
                    src_format: draw_format,
                    path,
                    gpu_lock: Arc::clone(gpu_lock),
                };
                // The thread hands its surface back when the hand-off
                // closes (#232) or drops it while unwinding, either way
                // before the guard; a thread without a guard gets a
                // placeholder (the caller keeps the window alive,
                // `SurfaceSource::keep_alive`). The slot keeps a clone, so
                // the window stays guarded after the thread is stopped and
                // while the handed-back surface waits (#133).
                let keep_alive = src.keep_alive.clone();
                let guard = src.keep_alive.unwrap_or_else(|| WindowGuard::new(()));
                let (presenter, handback) =
                    spawn_handing_back(&format!("presenter-{window}"), guard, handoff, move |h| {
                        run_presenter(h, target)
                    })
                    .map_err(|e| {
                        fail(
                            format!("window {window} ({role:?}): presenter thread: {e}"),
                            None,
                        )
                    })?;
                SlotKind::Threaded(Threaded {
                    mode,
                    format,
                    draw_format,
                    layers: LayerCompositor::new(layers),
                    path,
                    dead: false,
                    presenter,
                    handback,
                    keep_alive,
                })
            } else {
                SlotKind::Direct(Direct {
                    needs_configure: false,
                    layers: LayerCompositor::new(layers),
                    config,
                    present_modes: caps.present_modes.clone(),
                    surface: src.surface,
                    _keep_alive: src.keep_alive,
                })
            };
            self.slots.push(Slot {
                window,
                role,
                planned,
                planned_size: logical_size,
                pixel_size,
                minimized: false,
                routes,
                route_size: (w, h),
                renderer,
                kind,
                transform: RoleTransform::NONE,
                layout: None,
            });
        }
        Ok(())
    }

    /// Dissolves the surfaces for a rebuild on a new device (#133): every
    /// presenter hand-off is closed and each presenter thread stopped
    /// (joined, bounded by `PRESENTER_JOIN_TIMEOUT`); every renderer, the
    /// GPU frame timer and the menu overlay are dropped (nothing is drawn
    /// or submitted; take the timer first with
    /// [`take_gpu_timer`](Self::take_gpu_timer) to keep its profiler).
    /// Returns each surface, direct or handed back by its presenter thread
    /// (#232), in slot order and then the skipped ones, as a
    /// [`SurfaceSource`] with its window guard, its planned viewports and
    /// its current pixel size; the windows whose presenter thread panicked
    /// or did not stop in time (with their guards); and the display and
    /// window state to restore ([`restore_state`](Self::restore_state)).
    /// The surfaces stay configured on the old device until a new
    /// `AppSurfaces` configures them on the new one.
    pub fn into_sources(mut self) -> SurfaceRecovery {
        for s in &self.slots {
            if let SlotKind::Threaded(t) = &s.kind {
                t.presenter.handoff().close();
            }
        }
        self.timer = None;
        self.menu = None;
        self.camera = None;
        let mut out = SurfaceRecovery {
            sources: Vec::with_capacity(self.slots.len() + self.parked.len()),
            unrecovered: Vec::new(),
            state: CarriedState {
                displays: std::mem::take(&mut *self.displays),
                minimized: Vec::new(),
            },
            presenter_presented: [0; 3],
        };
        for slot in std::mem::take(&mut self.slots) {
            let Slot {
                window,
                role,
                planned,
                planned_size,
                pixel_size,
                minimized,
                renderer,
                kind,
                ..
            } = slot;
            drop(renderer);
            if minimized {
                out.state.minimized.push(window);
            }
            let (surface, keep_alive) = match kind {
                SlotKind::Direct(d) => {
                    let Direct {
                        surface,
                        _keep_alive: keep_alive,
                        ..
                    } = d;
                    (Some(surface), keep_alive)
                }
                SlotKind::Threaded(mut t) => {
                    // A joined thread handed its surface back (#232); one
                    // that panicked dropped it, and one that does not stop
                    // in time is detached and drops it itself, before its
                    // own guard clone. `t` (with an untaken hand-back) drops
                    // here while `keep_alive` is still held.
                    let surface = stop_and_take(
                        &mut t.presenter,
                        &t.handback,
                        &mut RealClock::new(PRESENTER_JOIN_TIMEOUT),
                    );
                    // Only a successful hand-back proves the presenter
                    // stopped. A detached thread may still present (#313).
                    if surface.is_some() {
                        out.presenter_presented[role_index(role)] +=
                            t.presenter.handoff().stats().presented;
                    }
                    let keep_alive = t.keep_alive.take();
                    drop(t);
                    (surface, keep_alive)
                }
            };
            match surface {
                Some(surface) => out.sources.push(SurfaceSource {
                    original_plan: None,
                    window,
                    viewports: planned.iter().copied().take(3).collect::<ArrayVec<_, 3>>(),
                    surface,
                    logical_size: planned_size,
                    pixel_size,
                    keep_alive,
                }),
                None => out.unrecovered.push(UnrecoveredSurface {
                    window,
                    role,
                    keep_alive,
                }),
            }
        }
        out.sources.append(&mut self.parked);
        out
    }

    /// Restores what [`into_sources`](Self::into_sources) carried: replays
    /// the display commands of `state.displays` into every live renderer
    /// (same scene, same scores) and marks `state.minimized` windows
    /// hidden again.
    pub fn restore_state(&mut self, state: &CarriedState) {
        for (cmd, t) in state.displays.replay() {
            self.apply_display_command(cmd, t);
        }
        for s in &mut self.slots {
            if state.minimized.contains(&s.window) {
                s.minimized = true;
            }
        }
    }

    /// The display state the sim's commands built so far.
    pub fn display_memory(&self) -> &DisplayMemory {
        &self.displays
    }

    /// `(direct, threaded, skipped)`: surfaces presented by the render
    /// thread, surfaces presented by their own presenter threads
    /// ([`SlotDecision::Present`]) and surfaces without an 8-bit format
    /// ([`SlotDecision::Skip`]).
    pub fn plan_counts(&self) -> (usize, usize, usize) {
        let threaded = self
            .slots
            .iter()
            .filter(|s| matches!(s.kind, SlotKind::Threaded(_)))
            .count();
        (self.slots.len() - threaded, threaded, self.skipped)
    }

    /// The role and configured present mode of every surface the render
    /// thread acquires and presents itself, in slot order.
    pub fn drawn_modes(&self) -> impl Iterator<Item = (SurfaceRole, wgpu::PresentMode)> + '_ {
        self.slots.iter().filter_map(|s| match &s.kind {
            SlotKind::Direct(d) => Some((s.role, d.config.present_mode)),
            SlotKind::Threaded(_) => None,
        })
    }

    /// Every retained surface, in slot order (the order of
    /// [`render`](Self::render)'s statuses).
    pub fn slots(&self) -> impl Iterator<Item = SlotInfo> + '_ {
        self.slots.iter().map(|s| {
            let (path, mode, format, presenter, dead) = match &s.kind {
                SlotKind::Direct(d) => (
                    SlotPath::Direct,
                    d.config.present_mode,
                    d.config.format,
                    None,
                    false,
                ),
                SlotKind::Threaded(t) => (
                    SlotPath::PresenterThread(t.path),
                    t.mode,
                    t.format,
                    Some(t.presenter.handoff().stats()),
                    t.dead,
                ),
            };
            SlotInfo {
                window: s.window,
                role: s.role,
                path,
                mode,
                format,
                display_commands: s.renderer.display_commands(),
                presenter,
                dead,
            }
        })
    }

    /// The hand-off counters of every presenter-thread surface: `(window,
    /// role, stats)` in slot order.
    pub fn presenter_stats(&self) -> Vec<(usize, SurfaceRole, HandoffStats)> {
        self.slots
            .iter()
            .filter_map(|s| match &s.kind {
                SlotKind::Threaded(t) => Some((s.window, s.role, t.presenter.handoff().stats())),
                SlotKind::Direct(_) => None,
            })
            .collect()
    }

    /// Frames presented so far by the presenter threads, per window role
    /// (indexed by [`role_index`]; #313): the sum of each hand-off's
    /// [`HandoffStats::presented`]. Atomic loads only, no allocation (the
    /// render loop reads it every iteration, unlike
    /// [`presenter_stats`](Self::presenter_stats)).
    pub(crate) fn presenter_presented(&self) -> [u64; 3] {
        let mut out = [0u64; 3];
        for s in &self.slots {
            if let SlotKind::Threaded(t) = &s.kind {
                out[role_index(s.role)] += t.presenter.handoff().stats().presented;
            }
        }
        out
    }

    /// Presents of one frame's `statuses` (as [`render_latched`]
    /// returned them) by the render thread itself, per window role
    /// ([`count_direct_presents`]; #313). No allocation.
    ///
    /// [`render_latched`]: Self::render_latched
    pub(crate) fn direct_presented(&self, statuses: &[SurfaceStatus]) -> [u64; 3] {
        count_direct_presents(
            self.slots.iter().map(|s| match s.kind {
                SlotKind::Direct(_) => Some(s.role),
                SlotKind::Threaded(_) => None,
            }),
            statuses,
        )
    }

    /// Number of retained surfaces (direct and presenter-thread).
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// `true` without retained surfaces.
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    /// Render-loop iterations in which some surface was presented or handed
    /// to its presenter thread.
    pub fn frames(&self) -> u64 {
        self.frames
    }

    /// Hands a display command to the renderer of every retained window
    /// (direct and presenter-thread; a presenter-thread window whose thread
    /// ended is no longer drawn and ignores it).
    pub fn apply_display_command(&mut self, cmd: DisplayCommand, now_ms: u64) {
        self.displays.record(cmd, now_ms);
        for s in &mut self.slots {
            if s.live() {
                s.renderer.apply_display_command(cmd, now_ms);
            }
        }
    }

    /// Applies a window event from the main thread (resize, minimise, ...).
    /// A presenter-thread surface is reconfigured by its thread on the next
    /// frame of the new size (the render thread does not hold it).
    pub fn handle_window_event(&mut self, ev: &WindowEvent) {
        let Some(s) = self.slots.iter_mut().find(|s| s.window == ev.window) else {
            return;
        };
        match ev.kind {
            WindowEventKind::PixelSizeChanged { w, h } => {
                s.pixel_size = (w, h);
                if w > 0 && h > 0 {
                    match &mut s.kind {
                        SlotKind::Direct(d) => {
                            d.config.width = w;
                            d.config.height = h;
                            d.needs_configure = !configure_surface(
                                &self.device,
                                &d.surface,
                                &d.config,
                                &self.gpu_lock,
                            );
                        }
                        SlotKind::Threaded(t) => {
                            // Frames of the old size are discarded, never
                            // presented; free slots get new textures when
                            // next taken.
                            t.presenter.handoff().set_size((w, h));
                        }
                    }
                    // A transformed secondary window is laid out at the
                    // rotated size (#539 KP-242).
                    let (lw, lh) = s.transform.layout_size((w, h));
                    if let Err(e) = s.renderer.resize(lw, lh) {
                        eprintln!("pin_app: resize window {}: {e}", s.window);
                    }
                    s.routes = slot_routes(
                        s.window,
                        &s.planned,
                        s.planned_size,
                        (lw, lh),
                        self.show_pip,
                        &s.renderer,
                    );
                    s.route_size = (lw, lh);
                }
            }
            WindowEventKind::Minimized | WindowEventKind::Hidden => s.minimized = true,
            WindowEventKind::Restored
            | WindowEventKind::Shown
            | WindowEventKind::Maximized
            | WindowEventKind::Exposed => s.minimized = false,
            _ => {}
        }
    }

    /// Times every frame's GPU work with `timer` from now on (7.1 hook 3,
    /// see [`GpuFrameTimer`]): [`render`](Self::render) brackets each
    /// frame's submits with its timestamps and collects finished samples
    /// without waiting.
    pub fn set_gpu_timer(&mut self, timer: GpuFrameTimer) {
        self.timer = Some(timer);
    }

    /// The GPU frame timer, if one was set.
    pub fn gpu_timer(&self) -> Option<&GpuFrameTimer> {
        self.timer.as_ref()
    }

    /// Removes the GPU frame timer (frames are no longer timed), so a
    /// device-loss rebuild can take its profiler back
    /// ([`GpuFrameTimer::into_profiler`]) and time the new device (#232).
    pub fn take_gpu_timer(&mut self) -> Option<GpuFrameTimer> {
        self.timer.take()
    }

    /// The format the menu overlay must be built for to paint over the
    /// playfield slot's frames (`menu_overlay_format`): `None` without a
    /// playfield slot.
    pub fn playfield_format(&self) -> Option<wgpu::TextureFormat> {
        self.slots
            .iter()
            .find(|s| s.role == SurfaceRole::Playfield)
            .map(|s| match &s.kind {
                SlotKind::Direct(d) => menu_overlay_format(d.layers.target()),
                SlotKind::Threaded(t) => t.draw_format,
            })
    }

    /// Paints `menu` over every playfield frame from now on while its state
    /// is an open menu (build it for [`playfield_format`](Self::playfield_format)).
    pub fn set_menu_overlay(&mut self, menu: MenuOverlay) {
        self.menu = Some(Box::new(menu));
    }

    /// The menu overlay, if one was set.
    pub fn menu_overlay(&self) -> Option<&MenuOverlay> {
        self.menu.as_deref()
    }

    /// Paints `fps` (KP-238) over every playfield frame from now on while
    /// [`set_fps_visible`](Self::set_fps_visible) is on, before the menu
    /// (build it for [`playfield_format`](Self::playfield_format)).
    pub fn set_fps_overlay(&mut self, fps: FpsOverlay) {
        self.fps = Some(Box::new(fps));
    }

    /// The render quality the renderers use now (the adapter's automatic
    /// choice, `Minimum` on a software adapter, unless the menu picked one).
    pub fn quality(&self) -> RenderQuality {
        self.quality
    }

    /// The FPS counter overlay, if one was set.
    pub fn fps_overlay(&self) -> Option<&FpsOverlay> {
        self.fps.as_deref()
    }

    /// Shows `text` in the FPS counter overlay (no effect without one).
    pub fn set_fps_text(&mut self, text: &str) {
        if let Some(f) = &mut self.fps {
            f.set_text(text);
        }
    }

    /// Shows or hides the FPS counter (KP-238). Hidden (the default), no
    /// pass is recorded and frames are unchanged.
    pub fn set_fps_visible(&mut self, visible: bool) {
        self.fps_visible = visible;
    }

    /// The present modes the first playfield surface offers (KP-238); empty
    /// without a directly presented playfield.
    pub fn playfield_present_modes(&self) -> Vec<wgpu::PresentMode> {
        self.playfield_direct()
            .map(|d| d.present_modes.clone())
            .unwrap_or_default()
    }

    /// The configured present mode and `desired_maximum_frame_latency` of
    /// the first playfield surface (KP-238); `None` without one.
    pub fn playfield_present(&self) -> Option<(wgpu::PresentMode, u32)> {
        self.playfield_direct().map(|d| {
            (
                d.config.present_mode,
                d.config.desired_maximum_frame_latency,
            )
        })
    }

    fn playfield_direct(&self) -> Option<&Direct> {
        self.slots
            .iter()
            .filter(|s| s.role == SurfaceRole::Playfield)
            .find_map(|s| match &s.kind {
                SlotKind::Direct(d) => Some(d),
                SlotKind::Threaded(_) => None,
            })
    }

    /// Re-configures every playfield surface with present `mode` (KP-238),
    /// keeping its size, format, view formats and frame latency (the
    /// playfield's, [`frame_latency_for`]: 1); the backglass and score
    /// surfaces are untouched. A mode the surface does not offer is refused
    /// (`Fifo` is always accepted). A failed configure keeps the new
    /// configuration and is retried before the next draw.
    ///
    /// # Errors
    /// No playfield surface, a mode not offered, or a failed configure (the
    /// reason).
    pub fn set_playfield_present_mode(&mut self, mode: wgpu::PresentMode) -> Result<(), String> {
        let mut found = false;
        let mut failed = None;
        for s in &mut self.slots {
            if s.role != SurfaceRole::Playfield {
                continue;
            }
            let SlotKind::Direct(d) = &mut s.kind else {
                continue;
            };
            found = true;
            if mode != wgpu::PresentMode::Fifo && !d.present_modes.contains(&mode) {
                return Err(format!(
                    "window {}: present mode {mode:?} is not offered",
                    s.window
                ));
            }
            if d.config.present_mode == mode && !d.needs_configure {
                continue;
            }
            d.config.present_mode = mode;
            d.config.desired_maximum_frame_latency = frame_latency_for(SurfaceRole::Playfield);
            d.needs_configure =
                !configure_surface(&self.device, &d.surface, &d.config, &self.gpu_lock);
            if d.needs_configure {
                failed = Some(format!(
                    "window {}: configure with {mode:?} failed; retrying",
                    s.window
                ));
            }
        }
        if !found {
            return Err("no playfield surface".to_owned());
        }
        failed.map_or(Ok(()), Err)
    }

    /// Shows `state` in the menu overlay (no effect on the overlay without
    /// one) and applies its `show_pip` setting
    /// ([`set_show_pip`](Self::set_show_pip), #115 KP-034) and its ball
    /// trail settings (`[graphics.trails]`, #534 KP-237:
    /// [`TableRenderer::set_trails`] on every slot) live: the render thread
    /// receives every menu change this way.
    pub fn set_menu_state(&mut self, state: MenuState) {
        self.set_show_pip(state.config().show_pip);
        let trails = state.config().graphics.trails.to_params();
        for s in &mut self.slots {
            s.renderer.set_trails(trails);
        }
        if let Some(m) = &mut self.menu {
            m.set_state(state);
        }
    }

    /// Rebuild only the renderers when a preset changes. Keep the windows,
    /// presenter threads, camera rig, display commands and simulation live.
    /// Stage all replacements before switching so a failed upload keeps
    /// the previous quality on every monitor.
    pub(super) fn apply_quality(
        &mut self,
        ctx: &GpuContext,
        visuals: &TableVisuals,
        options: TableRenderOptions,
        preference: Option<RenderQuality>,
    ) {
        let quality = preference.unwrap_or(self.adapter_quality);
        if quality == self.quality {
            return;
        }
        let _guard = lock_gpu(&self.gpu_lock);
        let mut replacements = Vec::with_capacity(self.slots.len());
        for s in &self.slots {
            let mut r = match TableRenderer::with_layer_format(
                ctx,
                s.renderer.format(),
                s.renderer.layer_format(),
                s.renderer.size(),
                visuals,
                TableRenderOptions {
                    quality: Some(quality),
                    ..options
                },
            ) {
                Ok(r) => r,
                Err(e) => {
                    eprintln!(
                        "pin_app: could not apply {} render quality: {e}",
                        quality.label()
                    );
                    return;
                }
            };
            for (cmd, t) in self.displays.replay() {
                r.apply_display_command(cmd, t);
            }
            replacements.push(r);
        }
        for (s, r) in self.slots.iter_mut().zip(replacements) {
            s.renderer = r;
        }
        self.quality = quality;
    }

    /// Draws the picture-in-picture rectangles of displays that are shown
    /// on the 3D backbox (`show_pip`, #115 KP-034) or not
    /// (the default): re-filters the routes of every window at once
    /// ([`filter_pip_routes`]). A display not on the backbox (no cabinet,
    /// multi-monitor mode, a quad that could not be bound) keeps its PiP
    /// either way, and a window's own display (cabinet mode) is never
    /// dropped. A change of nothing is a no-op.
    pub fn set_show_pip(&mut self, show: bool) {
        if show == self.show_pip {
            return;
        }
        self.show_pip = show;
        for s in &mut self.slots {
            s.routes = slot_routes(
                s.window,
                &s.planned,
                s.planned_size,
                s.route_size,
                show,
                &s.renderer,
            );
        }
    }

    /// Applies the cabinet presentation (#539 KP-242): the Cabinet camera's
    /// eye, rotation, playfield panel (the entered size, else
    /// `reported_playfield_mm`) and mirror go to the camera rig at once
    /// ([`CabinetConfig::apply_to_rig`](crate::ui::config::CabinetConfig::apply_to_rig)),
    /// and every dedicated backglass / score window takes its role's
    /// transform: its renderer and routes are laid out at
    /// [`RoleTransform::layout_size`] and its frames are rotated and
    /// mirrored onto the window. PiPs are never transformed. Allocates
    /// nothing per frame.
    pub fn set_cabinet(
        &mut self,
        cabinet: &crate::ui::config::CabinetConfig,
        reported_playfield_mm: Option<[f32; 2]>,
    ) {
        if let Some(c) = &mut self.camera {
            let before = (
                c.rig.cabinet(),
                c.rig.cabinet_panel(),
                c.rig.cabinet_mirror(),
            );
            cabinet.apply_to_rig(&mut c.rig, reported_playfield_mm);
            let after = (
                c.rig.cabinet(),
                c.rig.cabinet_panel(),
                c.rig.cabinet_mirror(),
            );
            c.cut |= c.rig.preset() == CameraPreset::Cabinet && before != after;
        }
        for s in &mut self.slots {
            if s.role == SurfaceRole::Playfield {
                continue;
            }
            let t = cabinet.transform(s.role);
            if t == s.transform {
                continue;
            }
            s.transform = t;
            let window = (s.pixel_size.0.max(1), s.pixel_size.1.max(1));
            let (lw, lh) = t.layout_size(window);
            if let Err(e) = s.renderer.resize(lw, lh) {
                eprintln!("pin_app: lay out window {}: {e}", s.window);
            }
            s.routes = slot_routes(
                s.window,
                &s.planned,
                s.planned_size,
                (lw, lh),
                self.show_pip,
                &s.renderer,
            );
            s.route_size = (lw, lh);
            if t.is_identity() {
                s.layout = None;
            }
        }
        self.cabinet_applied = true;
    }

    /// Whether a cabinet presentation was applied
    /// ([`set_cabinet`](Self::set_cabinet)).
    pub fn cabinet_applied(&self) -> bool {
        self.cabinet_applied
    }

    /// The role transform of each retained window, in slot order:
    /// `(window, role, transform)` (#539 KP-242; the playfield's is the
    /// Cabinet camera's mirror).
    pub fn slot_transforms(&self) -> Vec<(usize, SurfaceRole, RoleTransform)> {
        self.slots
            .iter()
            .map(|s| {
                let t = if s.role == SurfaceRole::Playfield {
                    self.camera
                        .as_deref()
                        .map_or(RoleTransform::NONE, PlayfieldCamera::frame_transform)
                } else {
                    s.transform
                };
                (s.window, s.role, t)
            })
            .collect()
    }

    /// Whether PiPs of displays on the backbox are drawn
    /// ([`set_show_pip`](Self::set_show_pip)).
    pub fn show_pip(&self) -> bool {
        self.show_pip
    }

    /// The display routes each retained window draws, in slot order:
    /// `(window, routes)` (#115 KP-034: the PiP filter's result).
    pub fn slot_routes(&self) -> Vec<(usize, Vec<DisplayRoute>)> {
        self.slots
            .iter()
            .map(|s| (s.window, s.routes.clone()))
            .collect()
    }

    /// The pixel size of the first playfield slot's renderer (`None`
    /// without a playfield slot): the aspect a camera rig is built for.
    pub fn playfield_size(&self) -> Option<(u32, u32)> {
        self.slots
            .iter()
            .find(|s| s.role == SurfaceRole::Playfield)
            .map(|s| s.renderer.size())
    }

    /// Access the live slot for analytic GPU readbacks after presentation.
    #[cfg(feature = "gpu-tests")]
    pub fn playfield_renderer(&mut self) -> Option<&mut TableRenderer> {
        self.slots
            .iter_mut()
            .find(|slot| slot.role == SurfaceRole::Playfield)
            .map(|slot| &mut slot.renderer)
    }

    /// Drives the first playfield slot's camera with `rig` from now on
    /// (issue #101): before each
    /// playfield frame is encoded the rig's aspect follows the playfield
    /// renderer's size, [`CameraRig::update`] gets the drawn snapshot's tick
    /// and live balls, and [`TableRenderer::set_camera`] its camera. The
    /// backglass and score slots are unaffected. Without a rig (the
    /// default) the renderer keeps its own camera.
    pub fn set_camera_rig(&mut self, mut rig: CameraRig) {
        let size = self.playfield_size().unwrap_or((0, 0));
        if size.0 > 0 && size.1 > 0 {
            rig.set_aspect(size.0 as f32 / size.1 as f32);
        }
        self.camera = Some(Box::new(PlayfieldCamera {
            rig,
            size,
            cut: true,
            buttons: None,
        }));
    }

    /// Connect the event thread's held-state mask to this rig.
    pub(super) fn attach_buttons(&mut self, buttons: super::threads::CabinetButtons) {
        if let Some(camera) = &mut self.camera {
            camera.buttons = Some(buttons);
        }
    }

    /// The playfield camera rig, if one was set.
    pub fn camera_rig(&self) -> Option<&CameraRig> {
        self.camera.as_deref().map(|c| &c.rig)
    }

    pub(super) fn set_custom_camera(&mut self, custom: super::view::CustomCameraParams) {
        if let Some(camera) = &mut self.camera {
            camera.cut |=
                camera.rig.preset() == CameraPreset::Custom && camera.rig.custom() != custom;
            camera.rig.set_custom(custom);
        }
    }

    /// Switches the camera rig to `preset` ([`CameraRig::set_preset`]: an
    /// eased blend; the same preset is a no-op). `false` without a rig.
    pub fn select_camera(&mut self, preset: CameraPreset) -> bool {
        match &mut self.camera {
            Some(c) => {
                c.cut |= c.rig.preset() != preset;
                c.rig.set_preset(preset);
                true
            }
            None => false,
        }
    }

    /// Hands the profiler HUD text to every playfield surface's renderer
    /// (drawn only by renderers built with
    /// [`TableRenderOptions::profiler_hud`]).
    pub fn set_hud_lines(&mut self, lines: &[String]) {
        for s in &mut self.slots {
            if s.role == SurfaceRole::Playfield {
                s.renderer.set_hud_lines(lines);
            }
        }
    }

    /// Draws one frame of `snap` for every retained surface: presents it
    /// (direct) or hands it to the presenter thread (never blocking on it).
    /// Returns each surface's status in slot order: for a presenter-thread
    /// surface [`SurfaceStatus::Presented`] means handed off and
    /// [`SurfaceStatus::Busy`] that no frame slot was free. With a
    /// [`GpuFrameTimer`], the frame's submits are bracketed by its
    /// timestamps and earlier frames' samples are collected (no wait).
    pub fn render(&mut self, snap: &FrameStateSnapshot) -> Vec<SurfaceStatus> {
        self.render_with_playfield_hook(snap, &mut |_| {})
    }

    /// [`render`](Self::render) with a hook for the latency trace: `on_playfield` is called
    /// exactly once per playfield
    /// slot with that slot's status, before any other slot's work. For a
    /// direct playfield surface that presents, it is called with
    /// [`SurfaceStatus::Presented`] immediately after `queue.present`
    /// returned and before the surface is reconfigured (a suboptimal
    /// surface is reconfigured after the present), so a clock read in the
    /// hook is the playfield's present time, not the end of a reconfigure
    /// or of the whole frame (backglass and score surfaces are drawn after
    /// it). For every other outcome (skipped, hidden, occluded, busy, or a
    /// presenter-thread playfield, which only hands the frame off and has
    /// no present of its own to stamp) it is called with the returned
    /// status after the slot's work. Returns exactly what
    /// [`render`](Self::render) returns.
    pub fn render_with_playfield_hook(
        &mut self,
        snap: &FrameStateSnapshot,
        on_playfield: &mut dyn FnMut(SurfaceStatus),
    ) -> Vec<SurfaceStatus> {
        let mut fixed = SnapshotLatch::new(snap);
        self.render_latched(&mut fixed, on_playfield)
    }

    /// [`render_with_playfield_hook`](Self::render_with_playfield_hook)
    /// with a late snapshot latch (#149): the first playfield
    /// slot calls `SnapshotLatch::latch` immediately before it encodes
    /// (for a direct surface after `get_current_texture` returned, which
    /// can block; for a presenter-thread surface after a free frame slot
    /// was taken), first waiting out the latch's minimum lag after the
    /// previous playfield present (`SnapshotLatch::late_wait`; that
    /// present is recorded here when the slot returns
    /// [`SurfaceStatus::Presented`]), and every other slot draws
    /// `SnapshotLatch::drawn`. A
    /// playfield that is skipped, hidden, occluded or busy does not latch.
    /// After the call, `latch.drawn()` is the snapshot the presented
    /// playfield frame drew (the one a latency trace row must name).
    pub fn render_latched(
        &mut self,
        latch: &mut SnapshotLatch<dyn SnapshotSource + '_>,
        on_playfield: &mut dyn FnMut(SurfaceStatus),
    ) -> Vec<SurfaceStatus> {
        self.render_latched_with_probes(None, latch, on_playfield)
    }

    /// The live engine lends the original context for captures. Wait until
    /// the playfield has a frame, camera and late latch before using it.
    pub(super) fn render_latched_with_probes(
        &mut self,
        ctx: Option<&GpuContext>,
        latch: &mut SnapshotLatch<dyn SnapshotSource + '_>,
        on_playfield: &mut dyn FnMut(SurfaceStatus),
    ) -> Vec<SurfaceStatus> {
        let (queue, gpu_lock) = (&self.queue, &self.gpu_lock);
        let mut submit = |cb: wgpu::CommandBuffer| {
            let _g = lock_gpu(gpu_lock);
            queue.submit([cb]);
        };
        if let Some(t) = &mut self.timer {
            t.collect();
            t.begin_frame();
            t.tag_quality(self.quality);
        }
        let mut out = Vec::with_capacity(self.slots.len());
        let mut playfield_latched = false;
        for s in &mut self.slots {
            let when = slot_latch(s.role, &mut playfield_latched);
            let status = if s.role == SurfaceRole::Playfield {
                let mut hook = PlayfieldHook::new(&mut *on_playfield);
                // The camera rig drives the first playfield slot only.
                let camera = if when == SlotLatch::Late {
                    self.camera.as_deref_mut()
                } else {
                    None
                };
                let status = Self::render_slot(
                    ctx,
                    &self.device,
                    &self.queue,
                    &self.gpu_lock,
                    self.timer.as_mut(),
                    s,
                    &mut *latch,
                    when,
                    self.menu.as_deref_mut(),
                    self.fps.as_deref_mut().filter(|_| self.fps_visible),
                    camera,
                    &mut || hook.presented(),
                );
                hook.finish(status);
                if when == SlotLatch::Late && status == SurfaceStatus::Presented {
                    latch.presented(Instant::now());
                }
                status
            } else {
                Self::render_slot(
                    None,
                    &self.device,
                    &self.queue,
                    &self.gpu_lock,
                    self.timer.as_mut(),
                    s,
                    &mut *latch,
                    when,
                    None,
                    None,
                    None,
                    &mut || {},
                )
            };
            out.push(status);
        }
        let drew = out.contains(&SurfaceStatus::Presented);
        if let Some(t) = &mut self.timer {
            t.end_frame(&mut submit);
        }
        if drew {
            self.frames += 1;
        }
        out
    }

    /// `true` when a playfield surface presented (its `Fifo` acquire paced
    /// the frame); a presenter-thread hand-off never paces.
    pub fn frame_paced(&self, statuses: &[SurfaceStatus]) -> bool {
        pin_render::gpu::paced_by(self.slots.iter().map(|s| s.role), statuses)
    }

    /// Draws one slot, with `menu` painted last into its frame (the
    /// playfield slot). `on_present` is called by a direct surface
    /// immediately after its `queue.present` returned (before any
    /// reconfigure); it is not called on any other path.
    #[allow(clippy::too_many_arguments)]
    fn render_slot(
        ctx: Option<&GpuContext>,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        gpu_lock: &Mutex<()>,
        timer: Option<&mut GpuFrameTimer>,
        s: &mut Slot,
        latch: &mut SnapshotLatch<dyn SnapshotSource + '_>,
        when: SlotLatch,
        menu: Option<&mut MenuOverlay>,
        fps: Option<&mut FpsOverlay>,
        camera: Option<&mut PlayfieldCamera>,
        on_present: &mut dyn FnMut(),
    ) -> SurfaceStatus {
        if !s.live() {
            return SurfaceStatus::Skipped;
        }
        if s.minimized || s.pixel_size.0 == 0 || s.pixel_size.1 == 0 {
            return SurfaceStatus::Hidden;
        }
        let target = FrameTarget {
            ctx,
            role: s.role,
            window: s.window,
            routes: &s.routes,
        };
        // #539 KP-242: a transformed frame is drawn into the slot's layout
        // texture and blitted onto the window.
        let transform = match &camera {
            Some(c) if s.role == SurfaceRole::Playfield => c.frame_transform(),
            _ if s.role == SurfaceRole::Playfield => RoleTransform::NONE,
            _ => s.transform,
        };
        let shape = FrameShape {
            transform,
            layout: &mut s.layout,
        };
        match &mut s.kind {
            SlotKind::Direct(d) => render_direct(
                device,
                queue,
                gpu_lock,
                timer,
                d,
                &mut s.renderer,
                target,
                latch,
                when,
                menu,
                fps,
                camera,
                on_present,
                shape,
            ),
            SlotKind::Threaded(t) => {
                let st = render_threaded(
                    device,
                    queue,
                    gpu_lock,
                    timer,
                    t,
                    &mut s.renderer,
                    target,
                    latch,
                    when,
                    menu,
                    camera,
                    shape,
                );
                if t.dead {
                    eprintln!(
                        "pin_app: the presenter thread of window {} ({:?}) ended; the window is \
                         no longer drawn",
                        s.window, s.role
                    );
                }
                st
            }
        }
    }
}

impl Drop for AppSurfaces {
    /// Closes every presenter hand-off first, so all presenter threads stop
    /// together, then joins every presenter thread (each bounded by
    /// `PRESENTER_JOIN_TIMEOUT`, detaching a stuck one, which keeps its
    /// window through its guard) before any slot drops
    /// (`retire_presenters`). So a direct surface's drop (wgpu-hal runs
    /// `vkDeviceWaitIdle` there) never overlaps a presenter thread's submit
    /// or present (#430), as in [`into_sources`](Self::into_sources).
    /// No lock is held while joining. After `into_sources` the slots are
    /// already empty and this does nothing.
    fn drop(&mut self) {
        retire_presenters(
            self.slots.iter_mut().filter_map(|s| match &mut s.kind {
                SlotKind::Threaded(t) => Some(&mut t.presenter),
                SlotKind::Direct(_) => None,
            }),
            || RealClock::new(PRESENTER_JOIN_TIMEOUT),
        );
    }
}

/// Closes the hand-off of every presenter in `presenters`, then stops
/// (joins) each one with a fresh clock from `clock`
/// ([`PresenterThread::stop_with`]: a thread that does not stop in time is
/// detached and keeps its window through its guard). When this returns,
/// every presenter thread has ended or been detached, so the caller can
/// drop surfaces without overlapping a presenter's queue use (#430).
/// Takes no lock.
fn retire_presenters<'a, T: 'a, C: JoinClock>(
    presenters: impl Iterator<Item = &'a mut PresenterThread<T>>,
    mut clock: impl FnMut() -> C,
) {
    let all: Vec<&'a mut PresenterThread<T>> =
        presenters.inspect(|p| p.handoff().close()).collect();
    for p in all {
        let _ = p.stop_with(&mut clock());
    }
}

/// What a frame is drawn for (disjoint from the slot's renderer and kind).
#[derive(Copy, Clone)]
struct FrameTarget<'a> {
    ctx: Option<&'a GpuContext>,
    role: SurfaceRole,
    window: usize,
    routes: &'a [DisplayRoute],
}

/// Records the table frame for `target` into `frame` (default view
/// `view`): for a backglass / score window a clear first, then the
/// renderer's frame, its displays through `layers`
/// ([`TableRenderer::encode_composited`]: `LayerCompositor::begin` after
/// the playfield, post and debug, `end` after the displays, both before the
/// caller's submit).
#[allow(clippy::too_many_arguments)]
fn encode_frame(
    mut timer: Option<&mut GpuFrameTimer>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    gpu_lock: &Mutex<()>,
    encoder: &mut wgpu::CommandEncoder,
    frame: &wgpu::Texture,
    view: &wgpu::TextureView,
    layers: &mut LayerCompositor,
    renderer: &mut TableRenderer,
    target: FrameTarget<'_>,
    snap: &FrameStateSnapshot,
) {
    let playfield = target.role == SurfaceRole::Playfield;
    if playfield {
        // Both paths (direct and threaded) converge here after latching.
        // Probe faces and backbox displays submit their own work. As with
        // the main submit, serialise them with presenter configures.
        let _g = lock_gpu(gpu_lock);
        if let Some(ctx) = target.ctx {
            renderer.prepare_frame_reflections(ctx, snap, &mut |cb| {
                if let Some(t) = timer.as_deref_mut() {
                    t.mark_probe_submit();
                }
                queue.submit(frame_command_buffers(timer.as_deref_mut(), cb));
            });
        }
        if renderer.backbox_shows_displays() != (false, false) {
            renderer.update_backbox_displays(snap);
        }
    }
    if !playfield {
        // Backglass / score window: clear, then its displays.
        let _pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("secondary clear"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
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
    }
    renderer.encode_composited(
        device,
        queue,
        encoder,
        frame,
        view,
        layers,
        playfield,
        target.window,
        target.routes,
        snap,
    );
}

/// How a slot's frame is shaped (#539 KP-242): its role transform and the
/// slot's layout target.
struct FrameShape<'a> {
    transform: RoleTransform,
    layout: &'a mut Option<Box<LayoutTarget>>,
}

/// [`encode_frame`] into `frame` (texture and view), through the slot's
/// layout texture when `shape` has a transform (#539 KP-242): the frame is
/// drawn untransformed at the renderer's size into the layout texture and
/// blitted onto `frame` rotated and mirrored. A transformed playfield
/// (the mirrored Cabinet view) draws its PiPs afterwards, straight onto
/// `frame`, so a PiP is never transformed. The identity transform draws
/// straight into `frame`, exactly as before.
#[allow(clippy::too_many_arguments)]
fn encode_shaped_frame(
    timer: Option<&mut GpuFrameTimer>,
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    gpu_lock: &Mutex<()>,
    encoder: &mut wgpu::CommandEncoder,
    (frame, view): (&wgpu::Texture, &wgpu::TextureView),
    layers: &mut LayerCompositor,
    renderer: &mut TableRenderer,
    target: FrameTarget<'_>,
    snap: &FrameStateSnapshot,
    shape: FrameShape<'_>,
) {
    if shape.transform.is_identity() {
        *shape.layout = None;
        encode_frame(
            timer, device, queue, gpu_lock, encoder, frame, view, layers, renderer, target, snap,
        );
        return;
    }
    let size = frame.size();
    let window = (size.width, size.height);
    let lt = LayoutTarget::ensure(
        shape.layout,
        device,
        frame.format(),
        layers.target(),
        renderer.size(),
    );
    let playfield = target.role == SurfaceRole::Playfield;
    let first = FrameTarget {
        routes: if playfield { &[] } else { target.routes },
        ..target
    };
    encode_frame(
        timer,
        device,
        queue,
        gpu_lock,
        encoder,
        &lt.texture,
        &lt.view,
        layers,
        renderer,
        first,
        snap,
    );
    lt.blit
        .encode(queue, encoder, view, window, shape.transform);
    if playfield && target.routes.iter().any(|r| r.window == target.window) {
        renderer.encode_composited(
            device,
            queue,
            encoder,
            frame,
            view,
            layers,
            false,
            target.window,
            target.routes,
            snap,
        );
    }
}

/// The format a menu overlay paints a direct frame of `layers` in: the
/// non-sRGB twin when the frame has a twin view ([`LayerTarget::TwinView`];
/// egui blends in display-encoded space, like the display layers), else
/// the frame's own format.
pub fn menu_overlay_format(layers: LayerTarget) -> wgpu::TextureFormat {
    match layers {
        LayerTarget::TwinView { twin, .. } => twin,
        other => other.target_format(),
    }
}

/// Paints `menu` (when open) last into `frame` (`view`: its default view;
/// a twin view is made for a [`LayerTarget::TwinView`] frame, see
/// [`menu_overlay_format`]). A closed menu records nothing.
fn paint_menu(
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    frame: &wgpu::Texture,
    view: &wgpu::TextureView,
    layers: LayerTarget,
    menu: Option<&mut MenuOverlay>,
) {
    let Some(m) = menu.filter(|m| m.is_open()) else {
        return;
    };
    let size = (frame.width(), frame.height());
    if m.format() == frame.format() {
        m.paint(queue, encoder, view, size);
    } else if let LayerTarget::TwinView { twin, .. } = layers
        && m.format() == twin
    {
        let twin_view = frame.create_view(&wgpu::TextureViewDescriptor {
            label: Some("menu overlay (twin view)"),
            format: Some(twin),
            ..Default::default()
        });
        m.paint(queue, encoder, &twin_view, size);
    }
}

/// Paints the FPS counter (KP-238) into `frame` like [`paint_menu`]
/// paints the menu (through the twin view of a [`LayerTarget::TwinView`]
/// frame when the overlay was built for the twin), before the menu.
/// Nothing without an overlay.
fn paint_fps(
    queue: &wgpu::Queue,
    encoder: &mut wgpu::CommandEncoder,
    frame: &wgpu::Texture,
    view: &wgpu::TextureView,
    layers: LayerTarget,
    fps: Option<&mut FpsOverlay>,
) {
    let Some(f) = fps else {
        return;
    };
    let size = (frame.width(), frame.height());
    if f.format() == frame.format() {
        f.paint(queue, encoder, view, size);
    } else if let LayerTarget::TwinView { twin, .. } = layers
        && f.format() == twin
    {
        let twin_view = frame.create_view(&wgpu::TextureViewDescriptor {
            label: Some("fps overlay (twin view)"),
            format: Some(twin),
            ..Default::default()
        });
        f.paint(queue, encoder, &twin_view, size);
    }
}

/// The command buffers of one frame: `frame` between the GPU frame timer's
/// timestamps when one is timing the frame ([`GpuFrameTimer::bracket`]).
fn frame_command_buffers(
    timer: Option<&mut GpuFrameTimer>,
    frame: wgpu::CommandBuffer,
) -> arrayvec::ArrayVec<wgpu::CommandBuffer, 3> {
    match timer {
        Some(t) => t.bracket(frame),
        None => {
            let mut one = arrayvec::ArrayVec::<wgpu::CommandBuffer, 3>::new();
            one.push(frame);
            one
        }
    }
}

/// Submits one frame command buffer, between the GPU frame timer's
/// timestamps when one is timing the frame ([`GpuFrameTimer::bracket`]).
fn submit_frame(
    queue: &wgpu::Queue,
    gpu_lock: &Mutex<()>,
    timer: Option<&mut GpuFrameTimer>,
    frame: wgpu::CommandBuffer,
) {
    let cbs = frame_command_buffers(timer, frame);
    let _g = lock_gpu(gpu_lock);
    queue.submit(cbs);
}

/// Runs `submit` and then `present` as one critical section under
/// `gpu_lock` (#430; #312): a
/// swap-chain present uses the queue, so it must not overlap a presenter
/// thread's submit or present, nor a `Surface::configure` or surface drop
/// elsewhere (wgpu-hal runs `vkDeviceWaitIdle` there, which needs every
/// queue of the device externally synchronised). The lock is released
/// when this returns; nothing else (the present-time hook, a reconfigure,
/// which takes the lock itself, or a swap-chain acquire) may run under it.
fn locked_submit_then_present(gpu_lock: &Mutex<()>, submit: impl FnOnce(), present: impl FnOnce()) {
    let _g = lock_gpu(gpu_lock);
    submit();
    present();
}

/// [`submit_frame`] followed by `present` (the direct surface's
/// `queue.present`), both under `gpu_lock` as one critical section
/// ([`locked_submit_then_present`]). The frame's timer bracket is built
/// before the lock is taken, as in [`submit_frame`].
fn submit_frame_then_present(
    queue: &wgpu::Queue,
    gpu_lock: &Mutex<()>,
    timer: Option<&mut GpuFrameTimer>,
    frame: wgpu::CommandBuffer,
    present: impl FnOnce(),
) {
    let cbs = frame_command_buffers(timer, frame);
    locked_submit_then_present(
        gpu_lock,
        || {
            queue.submit(cbs);
        },
        present,
    );
}

/// Once-only bookkeeping of the playfield hook for one playfield slot:
/// [`presented`](Self::presented) fires the hook with
/// [`SurfaceStatus::Presented`] at the direct surface's present;
/// [`finish`](Self::finish) fires it with the slot's returned status only
/// if it has not fired yet. So the hook runs exactly once per slot.
struct PlayfieldHook<'h> {
    hook: &'h mut dyn FnMut(SurfaceStatus),
    fired: bool,
}

impl<'h> PlayfieldHook<'h> {
    fn new(hook: &'h mut dyn FnMut(SurfaceStatus)) -> Self {
        Self { hook, fired: false }
    }

    /// The direct playfield surface's `queue.present` just returned.
    fn presented(&mut self) {
        if !self.fired {
            self.fired = true;
            (self.hook)(SurfaceStatus::Presented);
        }
    }

    /// The slot's work ended with `status`: fires the hook unless the
    /// present already did.
    fn finish(mut self, status: SurfaceStatus) {
        if !self.fired {
            self.fired = true;
            (self.hook)(status);
        }
    }
}

/// Where the render thread reads the latest simulation snapshot. The app's source is the sim's
/// triple-buffer reader
/// (wait-free, lock-free, allocation-free: the render thread never blocks
/// the sim thread, R4); a fixed snapshot is a source that never changes.
pub trait SnapshotSource {
    /// The latest published snapshot.
    fn latest(&mut self) -> &FrameStateSnapshot;
}

impl SnapshotSource for TripleReader<FrameStateSnapshot> {
    fn latest(&mut self) -> &FrameStateSnapshot {
        self.read()
    }
}

impl SnapshotSource for &FrameStateSnapshot {
    fn latest(&mut self) -> &FrameStateSnapshot {
        self
    }
}

/// The render thread's snapshot latch (#149).
///
/// The render loop latches once at the top of each iteration (for the
/// display commands, the menu and the debug view) and the table presenter
/// latches again for the first playfield slot immediately before it
/// encodes, after the playfield surface's acquire returned
/// ([`AppSurfaces::render_latched`]). So a frame shows the newest snapshot
/// published before its encode, not the one published when the previous
/// present returned: a press that lands just before a present returns is
/// shown by the next frame once the bat has moved, instead of the frame
/// after it. The latch only moves the read later inside the frame; the
/// playfield still queues at most one frame ahead
/// (`desired_maximum_frame_latency` 1).
///
/// [`drawn`](Self::drawn) is the snapshot of the last latch, which is the
/// snapshot a presented playfield frame drew; [`last_tick`](Self::last_tick)
/// is its tick. A latch whose tick is lower than the previous latch's is
/// counted as non-monotonic ([`take_non_monotonic`](Self::take_non_monotonic)).
/// Each latch copies the snapshot (a few kilobytes, on the stack of the
/// render thread; no heap allocation).
///
/// **Minimum lag.** When the playfield's acquire returns right after the
/// previous present (a software adapter, whose acquire does not wait for
/// the display), a latch at that moment still misses a press that landed
/// just before that present: its bat is raised only a few ticks later. So
/// the late latch is made no earlier than [`min_lag`](Self::with_min_lag)
/// after the previous playfield present returned
/// ([`late_wait`](Self::late_wait); the render thread sleeps the rest,
/// never the sim thread). The app uses [`LATE_LATCH_MIN_LAG`]; a latch made
/// with [`new`](Self::new) has no minimum lag.
pub struct SnapshotLatch<S: ?Sized> {
    drawn: FrameStateSnapshot,
    last_tick: u64,
    non_monotonic: u64,
    latches: u64,
    min_lag: Duration,
    last_present: Option<Instant>,
    source: S,
}

/// The app's minimum lag of the late latch after the previous playfield
/// present (#149): the longest time from a press to the first
/// snapshot that shows its bat raised 1 degree that the windowed harness's
/// check a accepts ('s one tick plus 2 ms of forwarding and
/// wake-up, then at most 8 ticks from the applying tick to the 1 degree
/// raise): 11 ms. A press that lands just before a present returns is then
/// drawn by the next frame. Only the time from the previous present to the
/// acquire's return is topped up, so an acquire that already waited (a
/// display-paced surface) adds nothing.
pub const LATE_LATCH_MIN_LAG: Duration = Duration::from_millis(11);

impl<S: SnapshotSource> SnapshotLatch<S> {
    /// A latch over `source` that has not latched yet: [`drawn`](Self::drawn)
    /// is the default snapshot (tick 0) and [`last_tick`](Self::last_tick) 0.
    pub fn new(source: S) -> Self {
        Self {
            drawn: FrameStateSnapshot::default(),
            last_tick: 0,
            non_monotonic: 0,
            latches: 0,
            min_lag: Duration::ZERO,
            last_present: None,
            source,
        }
    }

    /// This latch with a minimum lag of its late latch after the previous
    /// playfield present ([`late_wait`](Self::late_wait)).
    pub fn with_min_lag(mut self, min_lag: Duration) -> Self {
        self.min_lag = min_lag;
        self
    }
}

impl<S: SnapshotSource + ?Sized> SnapshotLatch<S> {
    /// Reads the latest snapshot now and makes it the drawn one: updates
    /// [`last_tick`](Self::last_tick) and counts a tick lower than the
    /// previous latch's as non-monotonic.
    pub fn latch(&mut self) -> &FrameStateSnapshot {
        self.drawn = *self.source.latest();
        if self.drawn.tick < self.last_tick {
            self.non_monotonic += 1;
        }
        self.last_tick = self.drawn.tick;
        self.latches += 1;
        &self.drawn
    }

    /// The snapshot of the last [`latch`](Self::latch) (the default
    /// snapshot before the first).
    pub fn drawn(&self) -> &FrameStateSnapshot {
        &self.drawn
    }

    /// The tick of the last latch (0 before the first).
    pub fn last_tick(&self) -> u64 {
        self.last_tick
    }

    /// The number of latches since the latch was made.
    pub fn latches(&self) -> u64 {
        self.latches
    }

    /// Non-monotonic latches counted since the last call (then reset).
    pub fn take_non_monotonic(&mut self) -> u64 {
        std::mem::take(&mut self.non_monotonic)
    }

    /// Records that the playfield presented at `at` (the start of the next
    /// late latch's minimum lag).
    pub fn presented(&mut self, at: Instant) {
        self.last_present = Some(at);
    }

    /// How long a late latch at `now` waits first: the rest of the minimum
    /// lag after the previous playfield present (zero without a minimum
    /// lag, before the first present, or once the lag has passed).
    pub fn late_wait(&self, now: Instant) -> Duration {
        match self.last_present {
            Some(p) => (p + self.min_lag).saturating_duration_since(now),
            None => Duration::ZERO,
        }
    }
}

/// Which snapshot a slot draws (#149): the first playfield slot of a frame
/// latches late (immediately before its encode, after its acquire); every
/// other slot draws the snapshot already latched.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum SlotLatch {
    /// Re-read the latest snapshot just before encoding.
    Late,
    /// Draw the snapshot already latched.
    Latched,
}

impl SlotLatch {
    /// The snapshot this slot draws from `latch`.
    fn snapshot<'l>(
        self,
        latch: &'l mut SnapshotLatch<dyn SnapshotSource + '_>,
    ) -> &'l FrameStateSnapshot {
        match self {
            Self::Late => {
                // The render thread waits (the sim thread keeps ticking and
                // publishing through the triple buffer).
                let wait = latch.late_wait(Instant::now());
                if !wait.is_zero() {
                    std::thread::sleep(wait);
                }
                latch.latch()
            }
            Self::Latched => latch.drawn(),
        }
    }
}

/// The latch kind of each slot of a frame, in slot order: only the first
/// playfield slot latches late (so a frame's playfield, its trace row and
/// the slots drawn after it share one snapshot).
fn slot_latch(role: SurfaceRole, playfield_latched: &mut bool) -> SlotLatch {
    if role == SurfaceRole::Playfield && !*playfield_latched {
        *playfield_latched = true;
        SlotLatch::Late
    } else {
        SlotLatch::Latched
    }
}

/// Presents, then calls `on_present`, then (on a suboptimal surface)
/// reconfigures: the present-time hook is never delayed by a
/// reconfigure, which can block.
fn present_then_reconfigure(
    present: impl FnOnce(),
    on_present: &mut dyn FnMut(),
    suboptimal: bool,
    reconfigure: impl FnOnce(),
) {
    present();
    on_present();
    if suboptimal {
        reconfigure();
    }
}

/// Acquires, draws and presents a direct surface; `on_present` is called
/// immediately after the present returned, before a suboptimal surface is
/// reconfigured ([`present_then_reconfigure`]). The frame's submit and the
/// present hold the gpu_lock together ([`submit_frame_then_present`], #430); the acquire, the hook
/// and a reconfigure run outside it.
#[allow(clippy::too_many_arguments)]
fn render_direct(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    gpu_lock: &Mutex<()>,
    mut timer: Option<&mut GpuFrameTimer>,
    d: &mut Direct,
    renderer: &mut TableRenderer,
    target: FrameTarget<'_>,
    latch: &mut SnapshotLatch<dyn SnapshotSource + '_>,
    when: SlotLatch,
    menu: Option<&mut MenuOverlay>,
    fps: Option<&mut FpsOverlay>,
    camera: Option<&mut PlayfieldCamera>,
    on_present: &mut dyn FnMut(),
    shape: FrameShape<'_>,
) -> SurfaceStatus {
    if d.needs_configure {
        if !configure_surface(device, &d.surface, &d.config, gpu_lock) {
            return SurfaceStatus::Skipped;
        }
        d.needs_configure = false;
    }
    let (frame, suboptimal) = match d.surface.get_current_texture() {
        wgpu::CurrentSurfaceTexture::Success(t) => (t, false),
        wgpu::CurrentSurfaceTexture::Suboptimal(t) => (t, true),
        wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
            d.needs_configure = !configure_surface(device, &d.surface, &d.config, gpu_lock);
            return SurfaceStatus::Skipped;
        }
        wgpu::CurrentSurfaceTexture::Occluded => return SurfaceStatus::Occluded,
        _ => return SurfaceStatus::Skipped,
    };
    // The late latch (#149): the acquire has returned, so the newest
    // snapshot is read just before the frame is encoded.
    let snap = when.snapshot(latch);
    if let Some(c) = camera {
        c.drive(renderer, snap);
    }
    let view = frame
        .texture
        .create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("table frame"),
    });
    encode_shaped_frame(
        timer.as_deref_mut(),
        device,
        queue,
        gpu_lock,
        &mut encoder,
        (&frame.texture, &view),
        &mut d.layers,
        renderer,
        target,
        snap,
        shape,
    );
    paint_fps(
        queue,
        &mut encoder,
        &frame.texture,
        &view,
        d.layers.target(),
        fps,
    );
    paint_menu(
        queue,
        &mut encoder,
        &frame.texture,
        &view,
        d.layers.target(),
        menu,
    );
    // The submit and the present run under the gpu_lock together (#430); the hook and a
    // reconfigure (which takes the lock itself) run
    // after it is released.
    let cb = encoder.finish();
    present_then_reconfigure(
        || submit_frame_then_present(queue, gpu_lock, timer, cb, || queue.present(frame)),
        on_present,
        suboptimal,
        || d.needs_configure = !configure_surface(device, &d.surface, &d.config, gpu_lock),
    );
    SurfaceStatus::Presented
}

/// Draws a presenter-thread surface's frame into a free pool texture,
/// submits it and posts it to the presenter thread. Never touches the
/// surface and never waits for the presenter: [`SurfaceStatus::Busy`] when
/// no slot is free; [`SurfaceStatus::Skipped`] (and `t.dead`) when the
/// presenter thread ended.
#[allow(clippy::too_many_arguments)]
fn render_threaded(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    gpu_lock: &Mutex<()>,
    mut timer: Option<&mut GpuFrameTimer>,
    t: &mut Threaded,
    renderer: &mut TableRenderer,
    target: FrameTarget<'_>,
    latch: &mut SnapshotLatch<dyn SnapshotSource + '_>,
    when: SlotLatch,
    menu: Option<&mut MenuOverlay>,
    camera: Option<&mut PlayfieldCamera>,
    shape: FrameShape<'_>,
) -> SurfaceStatus {
    let handoff = t.presenter.handoff();
    let mut frame = match handoff.try_take_free() {
        TakeFree::Frame(f) => f,
        TakeFree::Busy => return SurfaceStatus::Busy,
        TakeFree::Closed => {
            t.dead = true;
            return SurfaceStatus::Skipped;
        }
    };
    // The window's size: the renderer's, unrotated for a transformed
    // window (#539 KP-242; `layout_size` is its own inverse).
    let size = shape.transform.layout_size(renderer.size());
    if frame.size() != size || frame.payload().is_none() {
        // A stale-size (or new) slot: a texture of the current size.
        frame.set_payload(offscreen_frame_texture(device, t.draw_format, size), size);
    }
    let Some(tex) = frame.payload() else {
        handoff.give_back(frame);
        return SurfaceStatus::Skipped;
    };
    let snap = when.snapshot(latch);
    if let Some(c) = camera {
        c.drive(renderer, snap);
    }
    let view = tex.create_view(&wgpu::TextureViewDescriptor::default());
    let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
        label: Some("presenter-thread frame"),
    });
    encode_shaped_frame(
        timer.as_deref_mut(),
        device,
        queue,
        gpu_lock,
        &mut encoder,
        (tex, &view),
        &mut t.layers,
        renderer,
        target,
        snap,
        shape,
    );
    paint_menu(queue, &mut encoder, tex, &view, t.layers.target(), menu);
    // Submitted before the post: the presenter's copy, submitted later on
    // the same queue, sees the finished frame (no CPU wait).
    submit_frame(queue, gpu_lock, timer, encoder.finish());
    if handoff.post(frame) {
        SurfaceStatus::Presented
    } else {
        t.dead = true;
        SurfaceStatus::Skipped
    }
}

// ---------------------------------------------------------------------------
// Frame pacing of the playfield (KP-238).

/// The playfield present mode [`select_playfield_present_mode`] picked, and
/// why it differs from the request when it does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresentSelection {
    /// The mode to configure the playfield surface with: always one of the
    /// offered modes (or `Fifo` for an empty list).
    pub mode: wgpu::PresentMode,
    /// `Some(reason)` when the setting could not be honoured as asked (a
    /// mode not offered, or variable refresh rate ignored with VSync Off).
    /// The text is non-empty and names the requested mode.
    pub fallback: Option<String>,
}

/// The playfield present mode for the VSync setting `vsync` with variable
/// refresh rate `vrr` on a surface offering `offered` (pure, KP-238).
///
/// An empty `offered` is treated as `[Fifo]`; `AutoVsync` / `AutoNoVsync`
/// in it are ignored (wgpu aliases, not modes a surface reports).
///
/// * [`VsyncMode::On`]: `FifoRelaxed` when `vrr` and offered, else `Fifo`
///   (a fallback reason when `vrr` was asked for without `FifoRelaxed`).
///   With `vrr` off this is exactly the playfield policy of
///   [`choose_present_mode`], so the default reproduces today's mode.
/// * [`VsyncMode::Off`]: `Mailbox` when offered, else `Immediate`, else
///   `Fifo` with a reason. When requested, `vrr` is ignored and the same
///   note explains both the ignored request and any mode fallback.
/// * [`VsyncMode::Adaptive`]: `FifoRelaxed` when offered, else `Fifo` with
///   a reason.
///
/// The mode is always offered: on a list without `Fifo` (never seen on a
/// real surface) the nearest offered mode is used with a reason (On:
/// `FifoRelaxed`, `Mailbox`, `Immediate`; Off: `Fifo`, `FifoRelaxed`;
/// Adaptive: `Fifo`, `Mailbox`, `Immediate`).
pub fn select_playfield_present_mode(
    vsync: VsyncMode,
    vrr: bool,
    offered: &[wgpu::PresentMode],
) -> PresentSelection {
    use wgpu::PresentMode as M;
    let has = |m: M| {
        if offered
            .iter()
            .all(|o| matches!(o, M::AutoVsync | M::AutoNoVsync))
        {
            m == M::Fifo
        } else {
            offered.contains(&m)
        }
    };
    // The first offered mode of `prefs` (every list ends in all four
    // modes, so a non-empty real list always yields one; Fifo otherwise).
    let first = |prefs: &[M]| prefs.iter().copied().find(|m| has(*m)).unwrap_or(M::Fifo);
    let pick = |mode: M, fallback: Option<String>| PresentSelection { mode, fallback };
    match vsync {
        VsyncMode::On => {
            if vrr && has(M::FifoRelaxed) {
                pick(M::FifoRelaxed, None)
            } else if has(M::Fifo) && !vrr {
                pick(M::Fifo, None)
            } else {
                let mode = first(&[M::Fifo, M::FifoRelaxed, M::Mailbox, M::Immediate]);
                let why = if vrr {
                    "VSync On with variable refresh rate wants FifoRelaxed, which is not offered"
                } else {
                    "VSync On wants Fifo, which is not offered"
                };
                pick(mode, Some(format!("{why}; using {mode:?}")))
            }
        }
        VsyncMode::Off => {
            let (mode, mut fallback) = if has(M::Mailbox) {
                (M::Mailbox, None)
            } else if has(M::Immediate) {
                (M::Immediate, None)
            } else {
                let mode = first(&[M::Fifo, M::FifoRelaxed]);
                let why = if vrr {
                    "VSync Off ignores variable refresh rate; neither Mailbox nor Immediate \
                     is offered"
                } else {
                    "VSync Off wants Mailbox or Immediate, neither is offered"
                };
                (mode, Some(format!("{why}; using {mode:?}")))
            };
            if vrr && fallback.is_none() {
                fallback = Some(format!(
                    "VSync Off ignores variable refresh rate; using {mode:?}"
                ));
            }
            pick(mode, fallback)
        }
        VsyncMode::Adaptive => {
            if has(M::FifoRelaxed) {
                pick(M::FifoRelaxed, None)
            } else {
                let mode = first(&[M::Fifo, M::Mailbox, M::Immediate]);
                pick(
                    mode,
                    Some(format!(
                        "VSync Adaptive wants FifoRelaxed, which is not offered; using {mode:?}"
                    )),
                )
            }
        }
    }
}

/// Longest busy-wait of the [`FrameLimiter`] before a frame deadline,
/// nanoseconds (1 ms): the rest of the wait is an OS sleep.
pub const MAX_SPIN_NS: u64 = 1_000_000;

/// How long the render thread waits before its next frame
/// ([`FrameLimiter::next_wait`]): an OS sleep, then a spin of at most
/// [`MAX_SPIN_NS`]. `sleep_ns + spin_ns` is the time to the deadline.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct FrameWait {
    /// OS sleep, nanoseconds.
    pub sleep_ns: u64,
    /// Busy-wait after the sleep, nanoseconds (at most [`MAX_SPIN_NS`]).
    pub spin_ns: u64,
}

impl FrameWait {
    /// The whole wait, nanoseconds (saturating).
    #[must_use]
    pub const fn total_ns(self) -> u64 {
        self.sleep_ns.saturating_add(self.spin_ns)
    }
}

const NS_PER_S: u128 = 1_000_000_000;

/// The render thread's frame-rate limit (KP-238; pure, driven by an
/// injected monotonic clock).
///
/// Frame deadlines are `anchor + n · 1e9 / limit` nanoseconds (computed
/// exactly in integers, `u128`, so the rate never drifts); the anchor is
/// placed so the first deadline is one [`period_ns`](Self::period_ns)
/// (rounded to the nearest nanosecond) after the anchoring call.
/// The render thread calls [`next_wait`](Self::next_wait) once per frame
/// when the frame's work, the present included, has finished, and holds
/// the next frame's start for the returned wait (where the frame then
/// reads the freshest snapshot): no frame is queued by the limit.
#[derive(Clone, Debug)]
pub struct FrameLimiter {
    limit_hz: u32,
    /// The schedule's anchor (`None` until the first call after `new` or
    /// `set_limit_hz`).
    anchor_ns: Option<u64>,
    /// Index of the next deadline (`anchor + next · period`).
    next: u64,
    /// The `now_ns` of the last call that advanced the schedule.
    last_ns: u64,
}

impl FrameLimiter {
    /// A limiter at `limit_hz` frames per second: `0` is off, `1..=29`
    /// clamps to 30 and anything above 500 to 500.
    #[must_use]
    pub fn new(limit_hz: u32) -> FrameLimiter {
        FrameLimiter {
            limit_hz: crate::ui::clamp_frame_limit(limit_hz),
            anchor_ns: None,
            next: 0,
            last_ns: 0,
        }
    }

    /// The limit, frames per second (clamped; `0` when off).
    #[must_use]
    pub fn limit_hz(&self) -> u32 {
        self.limit_hz
    }

    /// Sets the limit (clamped as in [`new`](Self::new)) and re-anchors the
    /// schedule at the next [`next_wait`](Self::next_wait).
    pub fn set_limit_hz(&mut self, limit_hz: u32) {
        self.limit_hz = crate::ui::clamp_frame_limit(limit_hz);
        self.anchor_ns = None;
        self.next = 0;
    }

    /// One frame period, nanoseconds: `1e9 / limit` rounded to the nearest
    /// nanosecond; `0` when off.
    #[must_use]
    pub fn period_ns(&self) -> u64 {
        if self.limit_hz == 0 {
            return 0;
        }
        let hz = u64::from(self.limit_hz);
        (1_000_000_000 + hz / 2) / hz
    }

    /// `n · 1e9 / limit` in whole nanoseconds (exact integer division,
    /// saturating); `0` when off.
    fn offset_ns(&self, n: u64) -> u64 {
        if self.limit_hz == 0 {
            return 0;
        }
        let v = u128::from(n) * NS_PER_S / u128::from(self.limit_hz);
        u64::try_from(v).unwrap_or(u64::MAX)
    }

    /// Starts a schedule at `now_ns`: the next deadline (`n = 1`) is
    /// `now_ns` plus one period.
    fn anchor_at(&mut self, now_ns: u64) {
        // `period - floor(1e9 / limit)` is 0 or 1 ns.
        let shift = self.period_ns() - self.offset_ns(1);
        self.anchor_ns = Some(now_ns.saturating_add(shift));
        self.next = 1;
    }

    /// The wait before the next frame, for a frame whose work finished at
    /// `now_ns` (see the type docs). Zero when off and on the first call
    /// after [`new`](Self::new) / [`set_limit_hz`](Self::set_limit_hz)
    /// (which anchors the schedule: the next deadline is `now_ns` plus one
    /// period). Before the deadline the wait reaches it exactly (`spin_ns`
    /// is its last [`MAX_SPIN_NS`] at most). At or after the deadline the
    /// wait is zero; a frame late by a full period or more re-anchors the
    /// schedule at `now_ns` (no catch-up burst). A `now_ns` earlier than
    /// the previous call's is a zero wait that keeps the schedule. Never
    /// panics.
    pub fn next_wait(&mut self, now_ns: u64) -> FrameWait {
        if self.limit_hz == 0 {
            return FrameWait::default();
        }
        let Some(anchor) = self.anchor_ns else {
            self.anchor_at(now_ns);
            self.last_ns = now_ns;
            return FrameWait::default();
        };
        if now_ns < self.last_ns {
            return FrameWait::default();
        }
        self.last_ns = now_ns;
        let deadline = anchor.saturating_add(self.offset_ns(self.next));
        if now_ns < deadline {
            let total = deadline - now_ns;
            let spin_ns = total.min(MAX_SPIN_NS);
            self.next = self.next.saturating_add(1);
            return FrameWait {
                sleep_ns: total - spin_ns,
                spin_ns,
            };
        }
        if now_ns - deadline >= self.period_ns() {
            // Late by a period or more: start a new schedule here.
            self.anchor_at(now_ns);
        } else {
            self.next = self.next.saturating_add(1);
        }
        FrameWait::default()
    }
}

/// Holds the render thread for `wait` ([`FrameLimiter::next_wait`],
/// KP-238): an OS sleep of `sleep_ns`, then a spin until the deadline that
/// never lasts longer than [`MAX_SPIN_NS`]. `now` reads the monotonic
/// clock (nanoseconds) and `sleep` sleeps; both are injected so the hold
/// is testable on a simulated clock. Returns early when `stop` reads true
/// (shutdown or a table swap), checked before the sleep and on every spin
/// iteration.
pub fn hold_frame(
    wait: FrameWait,
    stop: &dyn Fn() -> bool,
    now: &mut dyn FnMut() -> u64,
    sleep: &mut dyn FnMut(std::time::Duration),
) {
    if wait == FrameWait::default() || stop() {
        return;
    }
    let start = now();
    let deadline = start.saturating_add(wait.total_ns());
    if wait.sleep_ns > 0 {
        sleep(Duration::from_nanos(wait.sleep_ns));
    }
    let spin_start = now();
    let spin_end = deadline.min(spin_start.saturating_add(MAX_SPIN_NS));
    while !stop() && now() < spin_end {
        std::hint::spin_loop();
    }
}

/// Warm-up excluded from the pacing line's frame rate (KP-238), ns.
pub const PACING_WARMUP_NS: u64 = 1_000_000_000;

/// Shortest run after the warm-up for which the pacing line reports a
/// frame rate (KP-238), ns.
pub const PACING_MIN_WINDOW_NS: u64 = 500_000_000;

/// Counts the playfield presents for the pacing line (KP-238; pure): the
/// first present at or after [`PACING_WARMUP_NS`] from the start of
/// rendering opens the window, every later present is counted and moves
/// its end.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct PacingMeter {
    start_ns: Option<u64>,
    window_start_ns: Option<u64>,
    last_ns: u64,
    presented: u64,
}

impl PacingMeter {
    /// A meter whose rendering started at `start_ns`.
    #[must_use]
    pub fn new(start_ns: u64) -> PacingMeter {
        PacingMeter {
            start_ns: Some(start_ns),
            ..PacingMeter::default()
        }
    }

    /// Records a playfield present at `now_ns`.
    pub fn presented(&mut self, now_ns: u64) {
        let start = *self.start_ns.get_or_insert(now_ns);
        match self.window_start_ns {
            None if now_ns >= start.saturating_add(PACING_WARMUP_NS) => {
                self.window_start_ns = Some(now_ns);
                self.last_ns = now_ns;
            }
            None => {}
            Some(_) if now_ns > self.last_ns => {
                self.presented += 1;
                self.last_ns = now_ns;
            }
            Some(_) => {}
        }
    }

    /// `(presented, window_ms)`: the presents after the window opened and
    /// the window's length in whole milliseconds (rounded to nearest);
    /// `(0, 0)` while the run since the start of rendering is shorter than
    /// the warm-up plus [`PACING_MIN_WINDOW_NS`].
    #[must_use]
    pub fn summary(&self) -> (u64, u64) {
        match (self.start_ns, self.window_start_ns) {
            (Some(start), Some(w))
                if self.last_ns.saturating_sub(start)
                    >= PACING_WARMUP_NS + PACING_MIN_WINDOW_NS =>
            {
                let ms = (self.last_ns - w + 500_000) / 1_000_000;
                if ms == 0 {
                    (0, 0)
                } else {
                    (self.presented, ms)
                }
            }
            _ => (0, 0),
        }
    }
}

/// The values of the pacing line ([`pacing_line`], KP-238).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PacingSummary {
    /// The playfield's present mode when the run ended.
    pub present_mode: wgpu::PresentMode,
    /// The playfield's `desired_maximum_frame_latency` when the run ended.
    pub frame_latency: u32,
    /// The frame-rate limit when the run ended (`0`: off).
    pub limit_hz: u32,
    /// Presents counted after the warm-up ([`PacingMeter::summary`]).
    pub presented: u64,
    /// The counting window, whole milliseconds.
    pub window_ms: u64,
}

/// The line the app prints after its shutdown line (KP-238): `pin_app:
/// pacing: present_mode=<mode> frame_latency=<n> limit_hz=<n|off>
/// presented=<n> window_ms=<n> fps=<presented·1000/window_ms, 2
/// decimals>`; `fps=0.00` when `window_ms` is 0.
#[must_use]
pub fn pacing_line(s: &PacingSummary) -> String {
    let limit = if s.limit_hz == 0 {
        "off".to_owned()
    } else {
        s.limit_hz.to_string()
    };
    let fps = if s.window_ms == 0 {
        0.0
    } else {
        s.presented as f64 * 1000.0 / s.window_ms as f64
    };
    format!(
        "pin_app: pacing: present_mode={:?} frame_latency={} limit_hz={limit} presented={} \
         window_ms={} fps={fps:.2}",
        s.present_mode, s.frame_latency, s.presented, s.window_ms
    )
}

/// The render thread's pacing results, shared with the main thread for
/// the pacing line (KP-238). Atomics only: the render thread updates it
/// on every presented frame without allocating or locking.
#[derive(Debug)]
pub struct PacingShare {
    mode: std::sync::atomic::AtomicU8,
    frame_latency: std::sync::atomic::AtomicU32,
    limit_hz: std::sync::atomic::AtomicU32,
    presented: std::sync::atomic::AtomicU64,
    window_ms: std::sync::atomic::AtomicU64,
}

impl Default for PacingShare {
    fn default() -> Self {
        PacingShare {
            mode: std::sync::atomic::AtomicU8::new(present_mode_code(wgpu::PresentMode::Fifo)),
            frame_latency: std::sync::atomic::AtomicU32::new(frame_latency_for(
                SurfaceRole::Playfield,
            )),
            limit_hz: std::sync::atomic::AtomicU32::new(0),
            presented: std::sync::atomic::AtomicU64::new(0),
            window_ms: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

const PRESENT_MODES: [wgpu::PresentMode; 6] = [
    wgpu::PresentMode::Fifo,
    wgpu::PresentMode::FifoRelaxed,
    wgpu::PresentMode::Mailbox,
    wgpu::PresentMode::Immediate,
    wgpu::PresentMode::AutoVsync,
    wgpu::PresentMode::AutoNoVsync,
];

fn present_mode_code(mode: wgpu::PresentMode) -> u8 {
    PRESENT_MODES.iter().position(|m| *m == mode).unwrap_or(0) as u8
}

impl PacingShare {
    /// A share reporting `Fifo`, latency 1, no limit and nothing presented.
    #[must_use]
    pub fn new() -> PacingShare {
        PacingShare::default()
    }

    /// Records the playfield's configured mode and frame latency.
    pub fn set_surface(&self, mode: wgpu::PresentMode, frame_latency: u32) {
        use std::sync::atomic::Ordering::Relaxed;
        self.mode.store(present_mode_code(mode), Relaxed);
        self.frame_latency.store(frame_latency, Relaxed);
    }

    /// Records the frame-rate limit (`0`: off).
    pub fn set_limit_hz(&self, limit_hz: u32) {
        self.limit_hz
            .store(limit_hz, std::sync::atomic::Ordering::Relaxed);
    }

    /// Records the meter's current [`PacingMeter::summary`].
    pub fn set_counts(&self, meter: &PacingMeter) {
        use std::sync::atomic::Ordering::Relaxed;
        let (presented, window_ms) = meter.summary();
        self.presented.store(presented, Relaxed);
        self.window_ms.store(window_ms, Relaxed);
    }

    /// The values recorded so far.
    #[must_use]
    pub fn summary(&self) -> PacingSummary {
        use std::sync::atomic::Ordering::Relaxed;
        PacingSummary {
            present_mode: PRESENT_MODES[usize::from(self.mode.load(Relaxed)) % PRESENT_MODES.len()],
            frame_latency: self.frame_latency.load(Relaxed),
            limit_hz: self.limit_hz.load(Relaxed),
            presented: self.presented.load(Relaxed),
            window_ms: self.window_ms.load(Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::PresentMode as M;
    use wgpu::TextureFormat as F;

    const ROLES: [SurfaceRole; 3] = [
        SurfaceRole::Playfield,
        SurfaceRole::Backglass,
        SurfaceRole::Score,
    ];
    const MODE_SETS: [&[M]; 9] = [
        &[M::Fifo],
        &[M::Fifo, M::Mailbox],
        &[M::Fifo, M::Immediate],
        &[M::Fifo, M::FifoRelaxed],
        &[M::FifoRelaxed],
        &[M::Mailbox],
        &[M::Immediate],
        &[M::Fifo, M::FifoRelaxed, M::Mailbox, M::Immediate],
        &[],
    ];
    const VRR_FORCE: [(bool, bool); 4] =
        [(false, false), (false, true), (true, false), (true, true)];
    const FORMAT_SETS: [&[F]; 4] = [
        &[F::Bgra8UnormSrgb],
        &[F::Rgba8Unorm, F::Rgba16Float],
        &[F::Rgba16Float, F::Rgb10a2Unorm],
        &[],
    ];

    fn opts(vrr: bool, force: bool) -> SurfaceOptions {
        SurfaceOptions {
            vrr,
            force_presenter_thread: force,
        }
    }

    fn eight_bit(formats: &[F]) -> bool {
        formats.iter().any(|f| {
            matches!(
                f,
                F::Bgra8Unorm | F::Rgba8Unorm | F::Bgra8UnormSrgb | F::Rgba8UnormSrgb
            )
        })
    }

    /// The present-time hook runs after the present and
    /// before a suboptimal surface's reconfigure.
    #[test]
    fn display_rebuild_preserves_author_tick_after_skipped_frames() {
        let mut memory = DisplayMemory::default();
        let cmd = DisplayCommand::SceneAt {
            id: pin_core::SceneId(7),
            tick: 23,
        };
        memory.record(cmd, 200);
        assert_eq!(memory.replay().collect::<Vec<_>>(), [(cmd, 23)]);
        let restart = DisplayCommand::SceneAt {
            id: pin_core::SceneId(7),
            tick: 234,
        };
        memory.record(restart, 285);
        assert_eq!(memory.replay().collect::<Vec<_>>(), [(restart, 234)]);
    }

    #[test]
    fn hook_runs_after_present_before_reconfigure() {
        for (suboptimal, want) in [
            (true, &["present", "hook", "reconfigure"][..]),
            (false, &["present", "hook"][..]),
        ] {
            let log = std::cell::RefCell::new(Vec::new());
            present_then_reconfigure(
                || log.borrow_mut().push("present"),
                &mut || log.borrow_mut().push("hook"),
                suboptimal,
                || log.borrow_mut().push("reconfigure"),
            );
            assert_eq!(log.into_inner(), want, "suboptimal = {suboptimal}");
        }
    }

    /// The playfield hook fires exactly once per slot: at the
    /// present for a presented direct slot (not again after the slot
    /// returned), otherwise once with the returned status.
    #[test]
    fn playfield_hook_fires_once_per_slot() {
        let mut calls = Vec::new();
        {
            let mut rec = |st: SurfaceStatus| calls.push(st);
            let mut h = PlayfieldHook::new(&mut rec);
            h.presented();
            h.presented();
            h.finish(SurfaceStatus::Presented);
        }
        assert_eq!(calls, [SurfaceStatus::Presented]);
        for st in [
            SurfaceStatus::Skipped,
            SurfaceStatus::Hidden,
            SurfaceStatus::Occluded,
            SurfaceStatus::Busy,
            SurfaceStatus::Presented,
        ] {
            let mut calls = Vec::new();
            {
                let mut rec = |s: SurfaceStatus| calls.push(s);
                PlayfieldHook::new(&mut rec).finish(st);
            }
            assert_eq!(calls, [st]);
        }
    }

    #[test]
    fn plans_follow_role_mode_format_and_forcing() {
        let no = opts(false, false);
        let pf = SurfaceRole::Playfield;
        let score = SurfaceRole::Score;
        let bg = SurfaceRole::Backglass;
        assert_eq!(
            plan_surface(pf, &[F::Bgra8UnormSrgb], &[M::Fifo, M::Mailbox], no),
            SurfacePlan::Direct(M::Fifo)
        );
        assert_eq!(
            plan_surface(score, &[F::Bgra8Unorm], &[M::Fifo], no),
            SurfacePlan::Presenter(M::Fifo)
        );
        assert_eq!(
            plan_surface(bg, &[F::Bgra8Unorm], &[M::Fifo, M::Mailbox], no),
            SurfacePlan::Direct(M::Mailbox)
        );
        assert_eq!(
            plan_surface(
                bg,
                &[F::Bgra8Unorm],
                &[M::Fifo, M::Mailbox],
                opts(false, true)
            ),
            // Forcing a presenter thread keeps the mode the policy picked.
            SurfacePlan::Presenter(M::Mailbox)
        );
        assert_eq!(
            plan_surface(
                pf,
                &[F::Bgra8Unorm],
                &[M::Fifo, M::Mailbox],
                opts(false, true)
            ),
            SurfacePlan::Direct(M::Fifo)
        );
        assert_eq!(
            plan_surface(score, &[F::Bgra8Unorm], &[M::Fifo], opts(false, true)),
            SurfacePlan::Presenter(M::Fifo)
        );
        assert_eq!(
            plan_surface(pf, &[F::Rgba16Float], &[M::Fifo], no),
            SurfacePlan::Unsupported
        );
        // The whole sweep: role × modes × formats × VRR × forcing.
        for role in ROLES {
            for modes in MODE_SETS {
                for formats in FORMAT_SETS {
                    for (vrr, force) in VRR_FORCE {
                        let p = plan_surface(role, formats, modes, opts(vrr, force));
                        let choice = choose_present_mode(role, modes, vrr);
                        let expect = if !eight_bit(formats) {
                            SurfacePlan::Unsupported
                        } else if role == SurfaceRole::Playfield {
                            // The playfield always paces directly (forcing
                            // never applies to it).
                            SurfacePlan::Direct(choice.mode())
                        } else if force || is_blocking_mode(choice.mode()) {
                            SurfacePlan::Presenter(choice.mode())
                        } else {
                            SurfacePlan::Direct(choice.mode())
                        };
                        assert_eq!(
                            p, expect,
                            "{role:?} {modes:?} {formats:?} vrr {vrr} force {force}"
                        );
                        if role != SurfaceRole::Playfield
                            && eight_bit(formats)
                            && !modes.contains(&M::Mailbox)
                            && !modes.contains(&M::Immediate)
                        {
                            assert_eq!(p, SurfacePlan::Presenter(M::Fifo));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn only_an_unsupported_playfield_rejects_the_set() {
        use SurfacePlan as P;
        let pf = |p| (SurfaceRole::Playfield, p);
        let score = |p| (SurfaceRole::Score, p);
        let bg = |p| (SurfaceRole::Backglass, p);
        // A Fifo-only score window does not reject the set.
        let fifo_only = plan_surface(
            SurfaceRole::Score,
            &[F::Bgra8Unorm],
            &[M::Fifo],
            opts(false, false),
        );
        assert!(table_set_accepted(&[
            pf(P::Direct(M::Fifo)),
            score(fifo_only)
        ]));
        assert!(table_set_accepted(&[
            pf(P::Direct(M::Fifo)),
            score(P::Presenter(M::Fifo)),
            bg(P::Presenter(M::FifoRelaxed)),
        ]));
        // Presenter-thread surfaces alone have no direct (pacing) surface.
        assert!(!table_set_accepted(&[score(P::Presenter(M::Fifo))]));
        assert!(!table_set_accepted(&[
            score(P::Presenter(M::Fifo)),
            bg(P::Presenter(M::Mailbox)),
        ]));
        assert!(table_set_accepted(&[
            pf(P::Direct(M::Fifo)),
            score(P::Unsupported)
        ]));
        let pf_unsupported = plan_surface(
            SurfaceRole::Playfield,
            &[F::Rgba16Float],
            &[M::Fifo],
            opts(false, false),
        );
        assert!(!table_set_accepted(&[
            pf(pf_unsupported),
            score(P::Direct(M::Mailbox)),
        ]));
        assert!(!table_set_accepted(&[score(P::Unsupported)]));
        assert!(!table_set_accepted(&[]));
    }

    #[test]
    fn blocking_modes_are_the_vsync_bound_ones() {
        for m in [M::Fifo, M::FifoRelaxed, M::AutoVsync] {
            assert!(is_blocking_mode(m), "{m:?}");
        }
        for m in [M::Mailbox, M::Immediate, M::AutoNoVsync] {
            assert!(!is_blocking_mode(m), "{m:?}");
        }
    }

    /// PR #21 rounds 3 and 4 (threads 4577325408, 4577423193): the render
    /// thread never presents a backglass / score surface with a blocking
    /// mode itself, and such a surface is retained on a presenter thread
    /// instead of being dropped.
    #[test]
    fn blocking_secondary_surfaces_get_a_presenter_thread() {
        for role in ROLES {
            for modes in MODE_SETS {
                for formats in FORMAT_SETS {
                    for (vrr, force) in VRR_FORCE {
                        let plan = plan_surface(role, formats, modes, opts(vrr, force));
                        let d = slot_decision(role, plan, pick_format(formats));
                        let ctx = format!("{role:?} {modes:?} {formats:?} vrr {vrr} force {force}");
                        if role == SurfaceRole::Playfield {
                            if eight_bit(formats) {
                                assert!(matches!(d, SlotDecision::Draw(..)), "{ctx}: {d:?}");
                            } else {
                                assert_eq!(d, SlotDecision::Reject, "{ctx}");
                            }
                            continue;
                        }
                        if !eight_bit(formats) {
                            assert_eq!(d, SlotDecision::Skip, "{ctx}");
                            continue;
                        }
                        match d {
                            SlotDecision::Draw(m, f) => {
                                assert!(!is_blocking_mode(m), "{ctx}: drawn with {m:?}");
                                assert!(!force, "{ctx}: forced but drawn directly");
                                assert_eq!(Some(f), pick_format(formats), "{ctx}");
                            }
                            SlotDecision::Present(m, f) => {
                                assert!(force || is_blocking_mode(m), "{ctx}: {m:?}");
                                assert_eq!(Some(f), pick_format(formats), "{ctx}");
                            }
                            other => panic!("{ctx}: {other:?}"),
                        }
                        let offers_non_blocking = modes.iter().any(|m| !is_blocking_mode(*m));
                        assert_eq!(
                            matches!(d, SlotDecision::Draw(..)),
                            offers_non_blocking && !force,
                            "{ctx}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn slot_decision_sends_blocking_secondary_to_a_presenter_whatever_the_plan_says() {
        let f = Some(F::Bgra8Unorm);
        for role in [SurfaceRole::Backglass, SurfaceRole::Score] {
            for m in [M::Fifo, M::FifoRelaxed, M::AutoVsync] {
                assert_eq!(
                    slot_decision(role, SurfacePlan::Direct(m), f),
                    SlotDecision::Present(m, F::Bgra8Unorm)
                );
                assert_eq!(
                    slot_decision(role, SurfacePlan::Presenter(m), f),
                    SlotDecision::Present(m, F::Bgra8Unorm)
                );
            }
            assert_eq!(
                slot_decision(role, SurfacePlan::Presenter(M::Mailbox), f),
                SlotDecision::Present(M::Mailbox, F::Bgra8Unorm)
            );
            assert_eq!(
                slot_decision(role, SurfacePlan::Direct(M::Mailbox), f),
                SlotDecision::Draw(M::Mailbox, F::Bgra8Unorm)
            );
            assert_eq!(
                slot_decision(role, SurfacePlan::Direct(M::Mailbox), None),
                SlotDecision::Skip
            );
            assert_eq!(
                slot_decision(role, SurfacePlan::Presenter(M::Fifo), None),
                SlotDecision::Skip
            );
            assert_eq!(
                slot_decision(role, SurfacePlan::Unsupported, f),
                SlotDecision::Skip
            );
        }
        let pf = SurfaceRole::Playfield;
        assert_eq!(
            slot_decision(pf, SurfacePlan::Direct(M::Fifo), f),
            SlotDecision::Draw(M::Fifo, F::Bgra8Unorm)
        );
        // The playfield is never handed to a presenter thread.
        assert_eq!(
            slot_decision(pf, SurfacePlan::Presenter(M::Fifo), f),
            SlotDecision::Draw(M::Fifo, F::Bgra8Unorm)
        );
        assert_eq!(
            slot_decision(pf, SurfacePlan::Unsupported, None),
            SlotDecision::Reject
        );
        assert_eq!(
            slot_decision(pf, SurfacePlan::Direct(M::Fifo), None),
            SlotDecision::Reject
        );
    }
    /// Issue #10: the layer target, usage and view formats of every slot
    /// kind, over formats × downlevel flags × surface usages × copy paths.
    #[test]
    fn slot_layers_route_srgb_display_layers_through_the_twin() {
        use wgpu::DownlevelFlags as D;
        use wgpu::TextureUsages as U;
        const COPY: U = U::COPY_SRC.union(U::COPY_DST);
        let flag_sets = [
            D::empty(),
            D::VIEW_FORMATS,
            D::SURFACE_VIEW_FORMATS,
            D::all(),
        ];
        let usage_sets = [
            U::RENDER_ATTACHMENT,
            U::RENDER_ATTACHMENT | U::COPY_DST,
            U::RENDER_ATTACHMENT | COPY,
        ];
        for f in [
            F::Bgra8Unorm,
            F::Rgba8Unorm,
            F::Bgra8UnormSrgb,
            F::Rgba8UnormSrgb,
        ] {
            let twin = f.remove_srgb_suffix();
            for d in flag_sets {
                for u in usage_sets {
                    let path = CopyPath::for_usages(u);
                    let ctx = format!("{f:?} {d:?} {u:?}");
                    // Direct slot: the surface itself is the target.
                    let (draw, lt, usage) = slot_layers(f, false, path, d, u);
                    assert_eq!(draw, f, "{ctx}");
                    assert_eq!(lt, LayerTarget::for_target(f, d, u), "{ctx}");
                    assert_eq!(lt.target_format(), f, "{ctx}");
                    assert_eq!(usage, U::RENDER_ATTACHMENT | lt.extra_usages(), "{ctx}");
                    if f.has_srgb_suffix() {
                        let want = if d.contains(D::SURFACE_VIEW_FORMATS) {
                            LayerTarget::TwinView { target: f, twin }
                        } else if u.contains(COPY) {
                            LayerTarget::Intermediate { target: f, twin }
                        } else {
                            // Degraded last resort (pin_render part 1).
                            LayerTarget::Direct(f)
                        };
                        if want != LayerTarget::Direct(f) {
                            assert_eq!(lt.layer_format(), twin, "{ctx}");
                            assert!(!lt.layer_format().has_srgb_suffix(), "{ctx}");
                        }
                        assert_eq!(lt, want, "{ctx}");
                        match want {
                            LayerTarget::TwinView { .. } => {
                                assert_eq!(lt.view_formats(), vec![twin], "{ctx}");
                                assert_eq!(usage, U::RENDER_ATTACHMENT, "{ctx}");
                            }
                            LayerTarget::Intermediate { .. } => {
                                assert!(lt.view_formats().is_empty(), "{ctx}");
                                assert_eq!(usage, U::RENDER_ATTACHMENT | COPY, "{ctx}");
                            }
                            LayerTarget::Direct(_) => {}
                        }
                    } else {
                        // Non-sRGB surfaces are configured exactly as before.
                        assert_eq!(lt, LayerTarget::Direct(f), "{ctx}");
                        assert!(lt.view_formats().is_empty(), "{ctx}");
                        assert!(lt.extra_usages().is_empty(), "{ctx}");
                        assert_eq!(usage, U::RENDER_ATTACHMENT, "{ctx}");
                    }
                    // Presenter-thread slot: drawn offscreen in the twin,
                    // surface configured with the copy path's usages only.
                    let (draw, lt, usage) = slot_layers(f, true, path, d, u);
                    assert_eq!(draw, twin, "{ctx}");
                    assert_eq!(draw, offscreen_format(f), "{ctx}");
                    assert_eq!(lt, LayerTarget::Direct(twin), "{ctx}");
                    assert!(lt.view_formats().is_empty(), "{ctx}");
                    assert_eq!(usage, path.target_usages(), "{ctx}");
                }
            }
        }
    }

    #[test]
    fn offscreen_frames_are_never_srgb_and_keep_plain_formats() {
        for f in [F::Bgra8Unorm, F::Rgba8Unorm] {
            assert_eq!(offscreen_format(f), f);
        }
        assert_eq!(offscreen_format(F::Bgra8UnormSrgb), F::Bgra8Unorm);
        assert_eq!(offscreen_format(F::Rgba8UnormSrgb), F::Rgba8Unorm);
        // Every format `pick_format` can return gets a non-sRGB offscreen
        // twin that `copy_texture_to_texture` accepts against the surface.
        for formats in FORMAT_SETS {
            if let Some(f) = pick_format(formats) {
                let o = offscreen_format(f);
                assert!(!o.has_srgb_suffix(), "{f:?}");
                assert_eq!(o.remove_srgb_suffix(), f.remove_srgb_suffix());
            }
        }
    }

    fn test_info(device_type: wgpu::DeviceType) -> wgpu::AdapterInfo {
        wgpu::AdapterInfo {
            name: "test-adapter".to_string(),
            vendor: 0,
            device: 0,
            device_type,
            device_pci_bus_id: String::new(),
            driver: String::new(),
            driver_info: String::new(),
            backend: wgpu::Backend::Vulkan,
            subgroup_min_size: 0,
            subgroup_max_size: 0,
            transient_saves_memory: None,
            limit_bucket: None,
        }
    }

    /// The playfield slot config has frame latency 1, the
    /// secondary slots 2, and nothing else depends on the role.
    #[test]
    fn slot_surface_config_frame_latency() {
        let mk = |role| {
            slot_surface_config(
                role,
                wgpu::TextureUsages::RENDER_ATTACHMENT,
                F::Bgra8Unorm,
                (16, 9),
                M::Fifo,
                wgpu::CompositeAlphaMode::Opaque,
                vec![F::Bgra8UnormSrgb],
            )
        };
        let p = mk(SurfaceRole::Playfield);
        assert_eq!(p.desired_maximum_frame_latency, 1);
        assert_eq!((p.width, p.height, p.present_mode), (16, 9, M::Fifo));
        assert_eq!(p.view_formats, vec![F::Bgra8UnormSrgb]);
        for role in [SurfaceRole::Backglass, SurfaceRole::Score] {
            let c = mk(role);
            assert_eq!(c.desired_maximum_frame_latency, 2);
            let mut q = p.clone();
            q.desired_maximum_frame_latency = 2;
            assert_eq!(c, q);
        }
    }

    /// A CPU adapter yields lean options and one warning.
    #[test]
    fn cpu_adapter_starts_lean_with_one_warning() {
        let mut input = TableRenderOptions {
            debug_overlay: true,
            profiler_hud: true,
            ..TableRenderOptions::default()
        };
        input.post.bloom.enabled = true;
        input.post.motion_blur.enabled = true;
        let mut n = 0;
        let out =
            render_options_for_adapter(&test_info(wgpu::DeviceType::Cpu), input, &mut |_| n += 1);
        assert_eq!(n, 1);
        assert_eq!(out.quality, Some(RenderQuality::Minimum));
        assert_eq!(out.post.aa, pin_render::post::AaMode::Off);
        assert!(!out.post.bloom.enabled && !out.post.motion_blur.enabled);
        assert!(out.debug_overlay && out.profiler_hud);
        assert_eq!(out.post.exposure, input.post.exposure);
    }

    #[test]
    fn software_warning_distinguishes_preference_from_automatic() {
        assert_eq!(software_warning(None, "lean"), "lean");
        for q in [
            RenderQuality::Low,
            RenderQuality::Custom(RenderQuality::High.settings()),
        ] {
            assert_eq!(
                software_warning(Some(q), "lean"),
                format!(
                    "software graphics adapter, using configured {} quality (Automatic selects Minimum)",
                    q.label()
                )
            );
        }
    }

    /// A non-CPU adapter leaves the options as they were.
    #[test]
    fn other_adapters_keep_options() {
        let mut input = TableRenderOptions::default();
        input.post.bloom.enabled = true;
        for t in [
            wgpu::DeviceType::Other,
            wgpu::DeviceType::IntegratedGpu,
            wgpu::DeviceType::DiscreteGpu,
            wgpu::DeviceType::VirtualGpu,
        ] {
            let mut n = 0;
            let out = render_options_for_adapter(&test_info(t), input, &mut |_| n += 1);
            assert_eq!(n, 0);
            assert_eq!(out.post, input.post);
            assert_eq!(
                (out.debug_overlay, out.profiler_hud),
                (input.debug_overlay, input.profiler_hud)
            );
        }
    }

    #[test]
    fn menu_overlay_paints_through_the_twin_of_a_twin_view_frame() {
        assert_eq!(
            menu_overlay_format(LayerTarget::TwinView {
                target: F::Bgra8UnormSrgb,
                twin: F::Bgra8Unorm
            }),
            F::Bgra8Unorm
        );
        assert_eq!(
            menu_overlay_format(LayerTarget::Intermediate {
                target: F::Rgba8UnormSrgb,
                twin: F::Rgba8Unorm
            }),
            F::Rgba8UnormSrgb
        );
        assert_eq!(
            menu_overlay_format(LayerTarget::Direct(F::Rgba8Unorm)),
            F::Rgba8Unorm
        );
    }

    // -----------------------------------------------------------------
    // #133 (KP-052): state carried across a device-loss rebuild
    // -----------------------------------------------------------------

    use pin_core::SceneId;

    #[test]
    fn kp179_display_memory_restores_latest_values_before_scene() {
        let write = |key, value| DisplayCommand::Persist {
            key: pin_core::PersistKey(key),
            value,
        };
        let scene = DisplayCommand::Scene(pin_core::SceneId(4));
        let mut memory = DisplayMemory::default();
        memory.record(write(64, -1), 0);
        assert!(memory.is_empty());
        memory.record(write(63, 33), 1);
        assert!(!memory.is_empty());
        memory.record(scene, 2);
        memory.record(write(0, 4500), 3);
        memory.record(write(63, -32), 4);
        assert_eq!(
            memory.replay().collect::<Vec<_>>(),
            [(write(0, 4500), 3), (write(63, -32), 4), (scene, 2)]
        );
    }

    /// #133: replaying the memory reproduces the
    /// last scene (with its start time) and each player's latest score;
    /// players beyond `MAX_PLAYERS` are ignored, as a renderer ignores
    /// them.
    #[test]
    fn display_memory_keeps_the_last_scene_and_latest_scores() {
        let mut m = DisplayMemory::default();
        assert!(m.is_empty());
        assert_eq!(m.replay().count(), 0);
        m.record(DisplayCommand::Scene(SceneId(1)), 10);
        m.record(
            DisplayCommand::Score {
                player: 2,
                score: 7,
            },
            11,
        );
        m.record(
            DisplayCommand::Score {
                player: 0,
                score: 5,
            },
            12,
        );
        m.record(
            DisplayCommand::Score {
                player: 2,
                score: 9,
            },
            13,
        );
        m.record(DisplayCommand::Scene(SceneId(3)), 14);
        m.record(
            DisplayCommand::Score {
                player: MAX_PLAYERS as u8,
                score: 1,
            },
            15,
        );
        assert!(!m.is_empty());
        let got: Vec<_> = m.replay().collect();
        assert_eq!(
            got,
            [
                (
                    DisplayCommand::Score {
                        player: 0,
                        score: 5
                    },
                    12
                ),
                (
                    DisplayCommand::Score {
                        player: 2,
                        score: 9
                    },
                    13
                ),
                (DisplayCommand::Scene(SceneId(3)), 14),
            ]
        );
        // Replaying into a fresh memory gives the same memory.
        let mut again = DisplayMemory::default();
        for (c, t) in m.replay() {
            again.record(c, t);
        }
        assert_eq!(again, m);
    }

    /// While no `AppSurfaces` exists, minimise / restore events update the
    /// carried window state, and windows whose surface a presenter thread
    /// consumed are named (with their guards kept).
    #[test]
    fn surface_recovery_tracks_window_state_and_names_lost_surfaces() {
        let ev = |window, kind| WindowEvent {
            timestamp_ns: 0,
            window,
            kind,
        };
        let guard = WindowGuard::new(());
        let mut r = SurfaceRecovery {
            sources: Vec::new(),
            unrecovered: Vec::new(),
            state: CarriedState::default(),
            presenter_presented: [0; 3],
        };
        assert_eq!(r.unrecovered_note(), None);
        r.handle_window_event(&ev(1, WindowEventKind::Minimized));
        r.handle_window_event(&ev(1, WindowEventKind::Hidden));
        r.handle_window_event(&ev(2, WindowEventKind::Hidden));
        assert_eq!(r.state.minimized, [1, 2]);
        r.handle_window_event(&ev(1, WindowEventKind::Restored));
        r.handle_window_event(&ev(0, WindowEventKind::PixelSizeChanged { w: 8, h: 8 }));
        assert_eq!(r.state.minimized, [2]);
        r.unrecovered.push(UnrecoveredSurface {
            window: 2,
            role: SurfaceRole::Score,
            keep_alive: Some(guard.clone()),
        });
        assert_eq!(guard.strong_count(), 2, "the window stays guarded");
        assert_eq!(
            r.unrecovered_note().as_deref(),
            Some(
                "the surface of window 2 (Score) was owned by a presenter thread and cannot be \
                 recovered"
            )
        );
        drop(r);
        assert_eq!(guard.strong_count(), 1);
    }

    /// A fake snapshot source whose tick advances between reads: read `i`
    /// returns `ticks[i]` (the last one once exhausted), counting reads.
    struct AdvancingSource {
        ticks: Vec<u64>,
        reads: usize,
        snap: FrameStateSnapshot,
    }

    impl AdvancingSource {
        fn new(ticks: &[u64]) -> Self {
            Self {
                ticks: ticks.to_vec(),
                reads: 0,
                snap: FrameStateSnapshot::default(),
            }
        }
    }

    impl SnapshotSource for AdvancingSource {
        fn latest(&mut self) -> &FrameStateSnapshot {
            let i = self.reads.min(self.ticks.len() - 1);
            self.reads += 1;
            self.snap.tick = self.ticks[i];
            &self.snap
        }
    }

    /// #149: the sim publishes tick 16 between the early
    /// latch (tick 10, top of the iteration) and the playfield's late latch
    /// (after its acquire): the frame draws tick 16, and `drawn` and
    /// `last_tick` name it (the snapshot the trace row records).
    #[test]
    fn late_latch_draws_the_later_snapshot() {
        let mut latch = SnapshotLatch::new(AdvancingSource::new(&[10, 16]));
        assert_eq!(latch.last_tick(), 0);
        assert_eq!(latch.drawn().tick, 0);
        assert_eq!(latch.latch().tick, 10);
        let dynl: &mut SnapshotLatch<dyn SnapshotSource> = &mut latch;
        assert_eq!(SlotLatch::Late.snapshot(dynl).tick, 16);
        assert_eq!(dynl.drawn().tick, 16);
        assert_eq!(dynl.last_tick(), 16);
        assert_eq!(dynl.latches(), 2);
        assert_eq!(dynl.take_non_monotonic(), 0);
    }

    /// A slot that draws the latched snapshot does not read
    /// the source again, so the slots after the playfield draw the
    /// playfield's snapshot.
    #[test]
    fn latched_slot_does_not_reread() {
        let mut latch = SnapshotLatch::new(AdvancingSource::new(&[3, 7, 11]));
        latch.latch();
        let dynl: &mut SnapshotLatch<dyn SnapshotSource> = &mut latch;
        assert_eq!(SlotLatch::Late.snapshot(dynl).tick, 7);
        assert_eq!(SlotLatch::Latched.snapshot(dynl).tick, 7);
        assert_eq!(SlotLatch::Latched.snapshot(dynl).tick, 7);
        assert_eq!(latch.source.reads, 2);
    }

    /// A late latch whose tick is below the previous latch's
    /// is still counted as non-monotonic (once; the count resets when
    /// taken), and `last_tick` follows the snapshot actually drawn.
    #[test]
    fn late_latch_counts_a_non_monotonic_read() {
        let mut latch = SnapshotLatch::new(AdvancingSource::new(&[20, 18, 25]));
        latch.latch();
        let dynl: &mut SnapshotLatch<dyn SnapshotSource> = &mut latch;
        assert_eq!(SlotLatch::Late.snapshot(dynl).tick, 18);
        assert_eq!(dynl.last_tick(), 18);
        assert_eq!(dynl.take_non_monotonic(), 1);
        assert_eq!(dynl.take_non_monotonic(), 0);
        assert_eq!(dynl.latch().tick, 25);
        assert_eq!(dynl.take_non_monotonic(), 0);
    }

    /// Only the first playfield slot of a frame latches late;
    /// a backglass drawn before it and every slot after it draw the
    /// latched snapshot.
    #[test]
    fn only_the_first_playfield_slot_latches_late() {
        let mut latched = false;
        let kinds: Vec<SlotLatch> = [
            SurfaceRole::Backglass,
            SurfaceRole::Playfield,
            SurfaceRole::Score,
            SurfaceRole::Playfield,
        ]
        .into_iter()
        .map(|r| slot_latch(r, &mut latched))
        .collect();
        assert_eq!(
            kinds,
            [
                SlotLatch::Latched,
                SlotLatch::Late,
                SlotLatch::Latched,
                SlotLatch::Latched
            ]
        );
        let mut none = false;
        assert_eq!(
            slot_latch(SurfaceRole::Score, &mut none),
            SlotLatch::Latched
        );
        assert!(!none);
    }

    /// The app's source is the sim's triple
    /// buffer (wait-free; the render thread never blocks the sim): a value
    /// published after the early latch is what the late latch draws, with
    /// no frame of queueing added (the latch only moves the read inside
    /// the frame; the playfield keeps `desired_maximum_frame_latency` 1).
    #[test]
    fn late_latch_reads_the_triple_buffer_without_a_queued_frame() {
        let (mut writer, reader) = pin_core::TripleBuffer::new(FrameStateSnapshot::default());
        let mut latch = SnapshotLatch::new(reader);
        let mut s = FrameStateSnapshot {
            tick: 5,
            ..Default::default()
        };
        writer.publish(s);
        assert_eq!(latch.latch().tick, 5);
        s.tick = 9;
        writer.publish(s);
        let dynl: &mut SnapshotLatch<dyn SnapshotSource> = &mut latch;
        assert_eq!(SlotLatch::Late.snapshot(dynl).tick, 9);
        assert_eq!(dynl.drawn().tick, 9);
        assert_eq!(frame_latency_for(SurfaceRole::Playfield), 1);
    }

    /// A fixed snapshot is a source (the
    /// [`AppSurfaces::render_with_playfield_hook`] path): latching it
    /// draws that snapshot.
    #[test]
    fn fixed_snapshot_source() {
        let s = FrameStateSnapshot {
            tick: 42,
            ..Default::default()
        };
        let mut latch = SnapshotLatch::new(&s);
        let dynl: &mut SnapshotLatch<dyn SnapshotSource + '_> = &mut latch;
        assert_eq!(SlotLatch::Late.snapshot(dynl), &s);
        assert_eq!(dynl.last_tick(), 42);
    }

    /// #149: the late latch waits out the minimum lag after
    /// the previous playfield present and no more: the full lag right
    /// after the present, the rest part-way, nothing once it has passed,
    /// before the first present, or without a minimum lag (constructed
    /// instants; nothing sleeps).
    #[test]
    fn late_wait_tops_up_the_minimum_lag() {
        let ms = Duration::from_millis;
        let t0 = Instant::now();
        let mut latch = SnapshotLatch::new(AdvancingSource::new(&[1])).with_min_lag(ms(11));
        assert_eq!(latch.late_wait(t0), Duration::ZERO);
        latch.presented(t0);
        assert_eq!(latch.late_wait(t0), ms(11));
        assert_eq!(latch.late_wait(t0 + ms(4)), ms(7));
        assert_eq!(latch.late_wait(t0 + ms(11)), Duration::ZERO);
        assert_eq!(latch.late_wait(t0 + ms(30)), Duration::ZERO);
        let mut none = SnapshotLatch::new(AdvancingSource::new(&[1]));
        none.presented(t0);
        assert_eq!(none.late_wait(t0), Duration::ZERO);
    }

    /// The app's minimum lag covers check a's longest
    /// press-to-raise time (one tick + 2 ms forwarding, then 8 ticks to
    /// the 1 degree raise) and stays well inside two 60 Hz refresh
    /// intervals.
    #[test]
    fn app_minimum_lag_covers_the_press_to_raise_bound() {
        assert_eq!(
            LATE_LATCH_MIN_LAG,
            Duration::from_millis(1 + 2) + Duration::from_millis(8)
        );
        assert!(LATE_LATCH_MIN_LAG < Duration::from_micros(33_333));
    }

    /// Hand-back of presenter-thread surfaces (#232), GPU-free: the same
    /// spawn / stop helpers `AppSurfaces` uses, with a probe standing in
    /// for the `wgpu::Surface` (R5).
    mod handback {
        use super::super::{spawn_handing_back, stop_and_take};
        use crate::orchestrator::handoff::{HANDOFF_SLOTS, Handoff, JoinClock, Outcome, TakeFree};
        use crate::orchestrator::presenter::HandBack;
        use pin_render::gpu::WindowGuard;
        use std::sync::Arc;
        use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
        use std::sync::mpsc::channel;

        /// The window: its `Drop` (the last guard going) "destroys" it.
        struct Window(Arc<AtomicBool>);

        impl Drop for Window {
            fn drop(&mut self) {
                self.0.store(true, Ordering::SeqCst);
            }
        }

        /// The surface stand-in: counts its drops, and drops with the
        /// window already destroyed.
        struct Probe {
            destroyed: Arc<AtomicBool>,
            drops: Arc<AtomicU32>,
            late: Arc<AtomicU32>,
        }

        impl Drop for Probe {
            fn drop(&mut self) {
                self.drops.fetch_add(1, Ordering::SeqCst);
                if self.destroyed.load(Ordering::SeqCst) {
                    self.late.fetch_add(1, Ordering::SeqCst);
                }
            }
        }

        struct Rig {
            destroyed: Arc<AtomicBool>,
            drops: Arc<AtomicU32>,
            late: Arc<AtomicU32>,
            guard: WindowGuard,
        }

        impl Rig {
            fn new() -> Rig {
                let destroyed = Arc::new(AtomicBool::new(false));
                Rig {
                    guard: WindowGuard::new(Window(Arc::clone(&destroyed))),
                    destroyed,
                    drops: Arc::new(AtomicU32::new(0)),
                    late: Arc::new(AtomicU32::new(0)),
                }
            }

            fn probe(&self) -> Probe {
                Probe {
                    destroyed: Arc::clone(&self.destroyed),
                    drops: Arc::clone(&self.drops),
                    late: Arc::clone(&self.late),
                }
            }

            fn handoff() -> Arc<Handoff<u32>> {
                Arc::new(Handoff::new(HANDOFF_SLOTS, (8, 8)))
            }
        }

        /// Posts one frame for the presenter to take.
        fn post_one(h: &Handoff<u32>) {
            match h.try_take_free() {
                TakeFree::Frame(mut f) => {
                    f.set_payload(1, (8, 8));
                    assert!(h.post(f));
                }
                _ => panic!("a free slot"),
            }
        }

        /// A clock that never expires, yielding between polls: for stops
        /// whose body is certain to end (a normal stop, a panic), so the
        /// join cannot time out and detach the thread however loaded the
        /// machine is (R6: no wall clock; the body ending is the bound).
        struct Patient;

        impl JoinClock for Patient {
            fn expired(&mut self) -> bool {
                false
            }

            fn wait(&mut self) {
                std::thread::yield_now();
            }
        }

        /// A clock that expires after `0` waits, yielding between polls.
        struct Ticks(u32);

        impl JoinClock for Ticks {
            fn expired(&mut self) -> bool {
                self.0 == 0
            }

            fn wait(&mut self) {
                self.0 -= 1;
                std::thread::yield_now();
            }
        }

        /// D.1 / (#232 deliverable 1): a presenter
        /// thread stopped normally (hand-off closed) hands its surface
        /// back; it is dropped exactly once, before the window guard
        /// (paired with the slot's guard clone, as in a `SurfaceSource`),
        /// and the guard count returns to 1.
        #[test]
        fn a_stopped_presenter_hands_its_surface_back_before_the_guard() {
            let rig = Rig::new();
            let probe = rig.probe();
            let keep_alive = rig.guard.clone();
            let (mut presenter, handback) = spawn_handing_back(
                "test-handback",
                rig.guard.clone(),
                Rig::handoff(),
                move |h| {
                    while let Some(f) = h.wait_take() {
                        h.release(f, Outcome::Presented);
                    }
                    probe
                },
            )
            .expect("spawn");
            post_one(presenter.handoff());
            let back = stop_and_take(&mut presenter, &handback, &mut Patient)
                .expect("a joined presenter hands its surface back");
            assert_eq!(rig.drops.load(Ordering::SeqCst), 0, "not dropped yet");
            assert!(handback.take().is_none(), "taken once");
            drop(presenter);
            drop(handback);
            // The thread's guard clone is gone; the slot's and the rig's
            // remain.
            assert_eq!(rig.guard.strong_count(), 2);
            // A recovered source: the surface first, then its guard.
            drop((back, keep_alive));
            assert_eq!(rig.drops.load(Ordering::SeqCst), 1);
            assert_eq!(rig.guard.strong_count(), 1);
            let Rig {
                guard,
                destroyed,
                late,
                ..
            } = rig;
            drop(guard);
            assert!(destroyed.load(Ordering::SeqCst));
            assert_eq!(
                late.load(Ordering::SeqCst),
                0,
                "surface outlived the window"
            );
        }

        /// #232 deliverable 1: a presenter thread that panics hands nothing
        /// back (the window is reported unrecovered); its surface is
        /// dropped while unwinding, with the window still guarded, and
        /// only the slot's guard clone is left.
        #[test]
        fn a_panicking_presenter_hands_nothing_back_and_drops_its_surface_first() {
            let rig = Rig::new();
            let probe = rig.probe();
            // Only the thread holds a guard besides the rig: the window is
            // "destroyed" as soon as the thread drops it.
            let (mut presenter, handback) = spawn_handing_back(
                "test-handback-panic",
                rig.guard.clone(),
                Rig::handoff(),
                move |h| {
                    let _surface = probe;
                    let _f = h.wait_take();
                    panic!("presenter body panicked (expected by the test)");
                },
            )
            .expect("spawn");
            post_one(presenter.handoff());
            let Rig {
                guard,
                destroyed,
                drops,
                late,
            } = rig;
            // Drop the rig's guard: the thread's clone is the last one.
            drop(guard);
            let back = stop_and_take(&mut presenter, &handback, &mut Patient);
            assert!(back.is_none(), "a panicked presenter hands nothing back");
            assert!(presenter.handoff().is_closed());
            assert_eq!(drops.load(Ordering::SeqCst), 1, "dropped while unwinding");
            assert_eq!(late.load(Ordering::SeqCst), 0, "dropped before the guard");
            assert!(
                destroyed.load(Ordering::SeqCst),
                "the thread's guard went last"
            );
        }

        /// #232 deliverable 1: a presenter that does not stop in time is
        /// detached and hands nothing back; when it ends later, after the
        /// render side dropped its slot and guard clone, it drops its
        /// surface on its own thread before its guard.
        #[test]
        fn a_detached_presenter_drops_its_late_surface_before_its_guard() {
            let rig = Rig::new();
            let probe = rig.probe();
            let (release_tx, release_rx) = channel::<()>();
            let (blocked_tx, blocked_rx) = channel::<()>();
            let (mut presenter, handback) = spawn_handing_back(
                "test-handback-stuck",
                rig.guard.clone(),
                Rig::handoff(),
                move |_| {
                    // Stands in for a Fifo acquire that never returns.
                    blocked_tx.send(()).unwrap();
                    let _ = release_rx.recv();
                    probe
                },
            )
            .expect("spawn");
            blocked_rx.recv().unwrap();
            assert!(stop_and_take(&mut presenter, &handback, &mut Ticks(5)).is_none());
            drop(presenter);
            drop(handback);
            let Rig {
                guard,
                destroyed,
                drops,
                late,
            } = rig;
            assert_eq!(
                guard.strong_count(),
                2,
                "the detached thread keeps its guard"
            );
            drop(guard);
            assert!(!destroyed.load(Ordering::SeqCst));
            release_tx.send(()).unwrap();
            for _ in 0..1_000_000 {
                if destroyed.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::yield_now();
            }
            assert!(destroyed.load(Ordering::SeqCst), "the thread ended");
            assert_eq!(drops.load(Ordering::SeqCst), 1);
            assert_eq!(late.load(Ordering::SeqCst), 0, "dropped before the guard");
        }

        /// The hand-back slot: empty until put, taken once; a value never
        /// taken is dropped with the last clone.
        #[test]
        fn handback_slot_takes_once_and_drops_untaken_values() {
            let rig = Rig::new();
            let a = HandBack::new();
            let b = a.clone();
            assert!(a.take().is_none());
            b.put(rig.probe());
            assert!(a.take().is_some());
            assert!(a.take().is_none());
            assert_eq!(rig.drops.load(Ordering::SeqCst), 1);
            b.put(rig.probe());
            drop(b);
            assert_eq!(
                rig.drops.load(Ordering::SeqCst),
                1,
                "a clone still holds it"
            );
            drop(a);
            assert_eq!(rig.drops.load(Ordering::SeqCst), 2);
        }

        /// #430: the
        /// `AppSurfaces` drop retires every presenter before any surface
        /// drops. `retire_presenters` closes every hand-off before it joins
        /// the first thread (presenter A only ends once B's hand-off is
        /// closed, so joining A first with B still open would time out and
        /// detach A), and when it returns every thread has ended and handed
        /// its surface back, with the window guards back to the rig's own.
        #[test]
        fn retire_presenters_closes_all_then_joins_all_before_surfaces_drop() {
            use super::super::retire_presenters;
            let rig = Rig::new();
            let handoff_b = Rig::handoff();
            let b_seen = Arc::clone(&handoff_b);
            let probe_a = rig.probe();
            let (mut a, back_a) = spawn_handing_back(
                "test-retire-a",
                rig.guard.clone(),
                Rig::handoff(),
                move |h| {
                    while let Some(f) = h.wait_take() {
                        h.release(f, Outcome::Presented);
                    }
                    // Ends only after B's hand-off was closed too.
                    while !b_seen.is_closed() {
                        std::thread::yield_now();
                    }
                    probe_a
                },
            )
            .expect("spawn a");
            let probe_b = rig.probe();
            let (mut b, back_b) =
                spawn_handing_back("test-retire-b", rig.guard.clone(), handoff_b, move |h| {
                    while let Some(f) = h.wait_take() {
                        h.release(f, Outcome::Presented);
                    }
                    probe_b
                })
                .expect("spawn b");
            post_one(a.handoff());
            post_one(b.handoff());
            // A generous tick budget per join (yields, no wall clock, R6):
            // A's body ends as soon as B's hand-off is closed.
            retire_presenters([&mut a, &mut b].into_iter(), || Ticks(10_000_000));
            let (sa, sb) = (back_a.take(), back_b.take());
            assert!(sa.is_some(), "A joined (not detached) and handed back");
            assert!(sb.is_some(), "B joined and handed back");
            assert_eq!(
                rig.drops.load(Ordering::SeqCst),
                0,
                "no surface dropped yet"
            );
            // Both threads are gone: only the rig's guard is left.
            assert_eq!(rig.guard.strong_count(), 1);
            // The slots drop afterwards (stopping again is a no-op).
            drop((a, b, back_a, back_b));
            drop((sa, sb));
            assert_eq!(rig.drops.load(Ordering::SeqCst), 2);
            assert_eq!(rig.late.load(Ordering::SeqCst), 0);
        }

        /// #430: the join stays
        /// bounded: a presenter stuck in a swap-chain acquire is detached
        /// when its clock expires, keeps its window guard and drops its
        /// surface itself, before that guard, once it ends; the other
        /// presenter is still joined.
        #[test]
        fn retire_presenters_detaches_a_stuck_thread_and_joins_the_rest() {
            use super::super::retire_presenters;
            let rig = Rig::new();
            let (release_tx, release_rx) = channel::<()>();
            let (blocked_tx, blocked_rx) = channel::<()>();
            let probe = rig.probe();
            let (mut stuck, back_stuck) = spawn_handing_back(
                "test-retire-stuck",
                rig.guard.clone(),
                Rig::handoff(),
                move |_| {
                    blocked_tx.send(()).unwrap();
                    let _ = release_rx.recv();
                    probe
                },
            )
            .expect("spawn stuck");
            let probe = rig.probe();
            let (mut fine, back_fine) = spawn_handing_back(
                "test-retire-fine",
                rig.guard.clone(),
                Rig::handoff(),
                move |h| {
                    while let Some(f) = h.wait_take() {
                        h.release(f, Outcome::Presented);
                    }
                    probe
                },
            )
            .expect("spawn fine");
            blocked_rx.recv().unwrap();
            let mut budgets = [5u32, 10_000_000].into_iter();
            retire_presenters([&mut stuck, &mut fine].into_iter(), || {
                Ticks(budgets.next().expect("one clock per presenter"))
            });
            assert!(budgets.next().is_none(), "one clock per presenter");
            assert!(stuck.handoff().is_closed() && fine.handoff().is_closed());
            assert!(back_stuck.take().is_none(), "detached: nothing handed back");
            let fine_surface = back_fine.take().expect("joined and handed back");
            drop(fine_surface);
            drop((stuck, fine, back_stuck, back_fine));
            let Rig {
                guard,
                destroyed,
                drops,
                late,
            } = rig;
            assert_eq!(
                guard.strong_count(),
                2,
                "the detached thread keeps its guard"
            );
            drop(guard);
            assert!(!destroyed.load(Ordering::SeqCst));
            release_tx.send(()).unwrap();
            for _ in 0..1_000_000 {
                if destroyed.load(Ordering::SeqCst) {
                    break;
                }
                std::thread::yield_now();
            }
            assert!(destroyed.load(Ordering::SeqCst), "the thread ended");
            assert_eq!(drops.load(Ordering::SeqCst), 2);
            assert_eq!(late.load(Ordering::SeqCst), 0, "dropped before the guard");
        }
    }

    /// Subphase 6.0 deliverable 1
    /// (#313): the per-window present arrays index Playfield 0, Backglass
    /// 1, Score 2, and only a direct surface's `Presented` counts for the
    /// render thread; a presenter-thread hand-off (`None`) and every other
    /// status count nothing; extra statuses or slots are ignored.
    #[test]
    fn direct_presents_count_per_role_and_skip_handoffs() {
        use SurfaceStatus as S;
        assert_eq!(role_index(SurfaceRole::Playfield), 0);
        assert_eq!(role_index(SurfaceRole::Backglass), 1);
        assert_eq!(role_index(SurfaceRole::Score), 2);
        let slots = [
            Some(SurfaceRole::Playfield),
            None,
            Some(SurfaceRole::Score),
            Some(SurfaceRole::Score),
        ];
        assert_eq!(
            count_direct_presents(
                slots.iter().copied(),
                &[S::Presented, S::Presented, S::Presented, S::Presented]
            ),
            [1, 0, 2]
        );
        assert_eq!(
            count_direct_presents(
                slots.iter().copied(),
                &[S::Occluded, S::Presented, S::Hidden, S::Busy]
            ),
            [0, 0, 0]
        );
        // Fewer statuses than slots (and the reverse) never panic.
        assert_eq!(
            count_direct_presents(slots.iter().copied(), &[S::Presented]),
            [1, 0, 0]
        );
        assert_eq!(
            count_direct_presents(
                [Some(SurfaceRole::Backglass)].into_iter(),
                &[S::Presented, S::Presented]
            ),
            [0, 1, 0]
        );
    }

    /// #430: the direct
    /// surface's submit and present run as one critical section under the
    /// gpu_lock, submit first; the lock is free afterwards. Composed with
    /// `present_then_reconfigure` as `render_direct` does, the present-time
    /// hook and the reconfigure (which takes the lock itself) run with the
    /// lock released, so neither waits on nor deadlocks with it.
    #[test]
    fn direct_submit_and_present_hold_the_gpu_lock_together() {
        use std::cell::RefCell;
        let gpu_lock = Mutex::new(());
        let order = RefCell::new(Vec::new());
        let held = |m: &Mutex<()>| matches!(m.try_lock(), Err(std::sync::TryLockError::WouldBlock));
        locked_submit_then_present(
            &gpu_lock,
            || {
                assert!(held(&gpu_lock), "submit under the lock");
                order.borrow_mut().push("submit");
            },
            || {
                assert!(held(&gpu_lock), "present under the lock");
                order.borrow_mut().push("present");
            },
        );
        assert_eq!(*order.borrow(), ["submit", "present"]);
        assert!(gpu_lock.try_lock().is_ok(), "released afterwards");

        order.borrow_mut().clear();
        let mut on_present = || {
            assert!(!held(&gpu_lock), "the hook runs unlocked");
            order.borrow_mut().push("hook");
        };
        present_then_reconfigure(
            || {
                locked_submit_then_present(
                    &gpu_lock,
                    || order.borrow_mut().push("submit"),
                    || order.borrow_mut().push("present"),
                )
            },
            &mut on_present,
            true,
            || {
                // As `configure_surface`: takes the lock itself.
                let _g = lock_gpu(&gpu_lock);
                order.borrow_mut().push("reconfigure");
            },
        );
        assert_eq!(
            *order.borrow(),
            ["submit", "present", "hook", "reconfigure"]
        );
        assert!(gpu_lock.try_lock().is_ok());
    }
}
