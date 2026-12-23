//! The engine threads: sim (1 kHz, real time), render (with a table: the
//! 5.1 PBR playfield and the 5.3 displays, [`TableRenderer`](super::TableRenderer);
//! without one: the 1.4 debug view), audio (sim sound triggers → 3.3 mixer,
//! haptics → SSF exciter mix, the 7.1 mix into an
//! [`AudioSink`]: a device, an offline recording or the null sink) and I/O
//! (a placeholder that parks until shutdown). The main thread stays the SDL
//! pump and only talks to these threads through rings, the triple
//! buffer and the atomics in [`OrchestratorStats`].
//!
//! After a GPU device loss the render thread rebuilds its table presenter
//! (#133): it counts the loss
//! ([`StatsSnapshot::device_losses`]), dissolves the dead presenter into
//! its surfaces ([`AppSurfaces::into_sources`]), drops the dead context and
//! builds a new one on the same `wgpu::Instance` with the same options and
//! wanted features, then a new [`AppSurfaces`] on the same surfaces (on
//! DX12 and Vulkan recreated once per loss from the same windows, #239),
//! with the display state restored. Presenter-thread windows come back with
//! the rest: their threads hand their surfaces back when stopped (#232).
//! The debug-view presenter is rebuilt the same way from the surfaces its
//! `SurfaceSet` hands back (`SurfaceSet::into_sources`, #232). GPU frame
//! timing resumes on the new device: the profiler writer is taken back from
//! the dead device's timer ([`GpuFrameTimer::into_profiler`]) and given to a
//! new one. One attempt per render-loop iteration, at most
//! [`MAX_DEVICE_REBUILD_ATTEMPTS`] per loss, each logged; after the last
//! failure the thread stops presenting and sets
//! [`StatsSnapshot::gpu_error`].
//!
//! Camera (issue #101): with
//! [`RenderConfig::camera_select`] and a table, the render thread drives
//! the PBR playfield through a [`CameraRig`] (built from the table's plan
//! bounds and pitch and, until a table supplies its own cabinet, the default
//! cabinet preset). The main thread's latest selection
//! ([`CameraShare::select`]) is taken once per loop iteration and becomes
//! the rig's preset (an eased blend of `CameraRig::TRANSITION_MS` of tick
//! time); the rig follows the snapshot each playfield frame draws. The
//! selection outlives a device-loss rebuild: the rebuilt presenter gets a
//! new rig on the last selected preset.

use super::audio::{AUDIO_BLOCK_FRAMES, AudioEngine, AudioSink, NullSink, RegisteredSound};
use super::gpu_timer::GpuFrameTimer;
use super::hud::{DebugViewHooks, HudFeed, HudOverlay, hud_format_supported};
use super::pause::{GateStep, PAUSE_POLL_NS, PauseGate, PauseState};
use super::present::{
    AppSurfaces, CarriedState, SurfacePlan, SurfaceRecovery, UnrecoveredSurface,
    count_direct_presents, role_index, table_set_accepted,
};
use super::table::{DisplayCommand, FlipperOutline};
use super::trace::{FrameTraceWriter, SimTraceWriter};
use super::view::{
    CameraPreset, CameraRig, CustomCameraParams, MachineFrame, TableRenderOptions, TableVisuals,
};
use super::{HybridTimer, SimClock, SimLoop};
use crate::profiler::{
    CommandQueueOverflows, FrameRateMeter, HudRates, LoopProfiler, PresentProfiler, ProfiledSim,
    Profiler, ProfilerReader, hud_rate_lines,
};
use pin_audio::mixer::{MixerConfig, SoundReceiver};
use pin_audio::ssf::{CHANNELS, SsfConfig};
use pin_audio::telemetry::TelemetryHold;
use pin_core::haptics::HapticEvent;
use pin_core::input::HapticsTelemetryEvent;
use pin_core::spsc::SpscConsumer;
use pin_core::{FrameStateSnapshot, InputEvent, SimStep, TripleBuffer, TripleReader};
use pin_input::haptics::HapticsConsumer;
use pin_render::debug::{Camera, DebugLine, DebugLines, snapshot_lines};
use pin_render::gpu::{
    DissolvedSet, GpuContext, GpuOptions, LostSurface, PresenterFrames, SurfaceOptions, SurfaceSet,
    SurfaceSource, recreate_surface, wait_for_device, wgpu,
};
use pin_render::topology::{SurfaceRole, WindowEvent, WindowEventKind};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Monotonic nanoseconds since the first call in this process (std
/// `Instant`). The default sim clock when SDL's clock is not wanted.
pub fn monotonic_now_ns() -> u64 {
    static BASE: OnceLock<Instant> = OnceLock::new();
    let base = *BASE.get_or_init(Instant::now);
    u64::try_from(base.elapsed().as_nanos()).unwrap_or(u64::MAX)
}

pub use super::view::{FLIPPER_LINE_COLOR, default_ball_radius};

/// What a window's `CloseRequested` does.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub enum ClosePolicy {
    /// Closing the playfield window (plan index 0) quits; closing a
    /// backglass/score window is ignored (cabinet default: a stray click on a
    /// secondary screen must not end the game).
    #[default]
    PlayfieldOnly,
    /// Closing any window quits (desktop use).
    AnyWindow,
    /// Window close requests never quit (kiosk cabinets; quit via SDL quit).
    Ignore,
}

impl ClosePolicy {
    /// Whether a `CloseRequested` on window `window` (plan index) quits.
    pub const fn quits(self, window: usize) -> bool {
        match self {
            ClosePolicy::PlayfieldOnly => window == 0,
            ClosePolicy::AnyWindow => true,
            ClosePolicy::Ignore => false,
        }
    }
}

/// GPU part of the render thread's configuration.
pub struct RenderGpu {
    /// The instance the surfaces were created from (main thread).
    pub instance: wgpu::Instance,
    /// Adapter options.
    pub options: GpuOptions,
    /// Surfaces created on the main thread (0–3).
    pub surfaces: Vec<SurfaceSource>,
    /// Present options (VRR, ...).
    pub surface_options: SurfaceOptions,
}

/// Consecutive rebuild attempts the render thread makes after one GPU
/// device loss (one per render-loop iteration) before it stops presenting
/// and sets [`StatsSnapshot::gpu_error`] (#133). A later loss gets a fresh
/// budget.
pub const MAX_DEVICE_REBUILD_ATTEMPTS: u32 = 3;

/// Render thread configuration.
pub struct RenderConfig {
    /// GPU and surfaces; `None` runs the render thread without a GPU (it
    /// still consumes snapshots and window events).
    pub gpu: Option<RenderGpu>,
    /// Window events from the main thread.
    pub window_events: Option<SpscConsumer<WindowEvent>>,
    /// Playfield debug camera.
    pub camera: Camera,
    /// What `CloseRequested` does.
    pub close_policy: ClosePolicy,
    /// Sleep between iterations when no playfield surface paces the loop.
    pub idle_period: Duration,
    /// Static table lines drawn every frame under the balls (the loaded
    /// table's collider outlines, [`table_lines`](super::table_lines)).
    pub table_lines: Vec<DebugLine>,
    /// Flipper outlines, drawn at each snapshot's flipper angles.
    pub flippers: Vec<FlipperOutline>,
    /// The loaded table ([`TableVisuals::of`](super::TableVisuals::of)).
    /// `Some`: the surfaces show the PBR table and the displays
    /// ([`TableRenderer`](super::TableRenderer)); `None`: the debug view
    /// (`table_lines`, `flippers`, balls).
    pub table: Option<std::sync::Arc<TableVisuals>>,
    /// PBR / post settings and the debug overlay switch (default: post
    /// defaults, overlay off).
    pub table_render: TableRenderOptions,
    /// Display commands (scenes, scores) from the sim thread
    /// ([`TableSim::with_displays`](super::TableSim::with_displays)).
    pub displays: Option<HapticsConsumer<DisplayCommand>>,
    /// The profiler's GPU frame-time writer (7.1 hook 3). On a device with
    /// `TIMESTAMP_QUERY`, every presented frame's GPU time is measured with
    /// timestamp queries ([`GpuFrameTimer`]) and recorded here, with the
    /// table presenter and with the debug view alike (w8g-d,
    /// [`DebugViewHooks`]); otherwise nothing is recorded (never host
    /// time). `None` (default): no GPU timing.
    pub present_profiler: Option<PresentProfiler>,
    /// The profiler HUD (`pin_app --profiler-hud`): `Some` draws
    /// [`hud_lines`](crate::profiler::hud_lines) of this reader's snapshot
    /// over the playfield (table or debug view), refreshed every
    /// [`HUD_REFRESH_NS`]. `None` (default): no HUD, frames unchanged.
    pub hud: Option<ProfilerReader>,
    /// The latency trace's frame writer (`--latency-trace`):
    /// every presented frame's snapshot tick and present time are recorded
    /// ([`FrameTraceWriter::presented`]). `None` (default): nothing.
    pub latency_trace: Option<FrameTraceWriter>,
    /// The in-game menu (issue #84): the render thread takes
    /// the latest state the main thread published and, while the menu is
    /// open, paints it over the playfield (table or debug view) with a
    /// [`MenuOverlay`](crate::ui::MenuOverlay). `None` (default), or a
    /// closed menu: frames unchanged.
    pub menu: Option<crate::ui::MenuShare>,
    /// The playfield camera selection (issue #101):
    /// `Some` makes the render thread draw a loaded table through a
    /// [`CameraRig`] and switch it to each preset the main thread
    /// [`select`](CameraShare::select)s (put the initial preset in before
    /// the thread starts). `None` (default): the renderer keeps its own
    /// camera and frames are unchanged. The debug view ignores it.
    pub camera_select: Option<CameraShare>,
    /// Test hook (default `None`, #133): while it is `Some` and the flag
    /// reads true at the top of a render-loop iteration with a GPU
    /// presenter, the render thread clears it, destroys its current device
    /// (`wgpu::Device::destroy`) and handles the loss exactly like a real
    /// one (counted, logged, rebuilt). Read only on the render thread.
    pub force_device_loss: Option<Arc<AtomicBool>>,
    /// Test-only: destroy without polling, and defer the first callback
    /// observation by one iteration. Counts iterations held at the gate.
    #[cfg(feature = "gpu-tests")]
    pub force_loss_unpolled: Option<Arc<AtomicU8>>,
    /// Test hook (default `None`, #242): a fault-injection cell for a
    /// panic inside the render thread's unwind-guarded frame. Just before
    /// the playfield present path runs, the render thread swaps the cell
    /// to [`RenderConfig::INJECT_PANIC_NONE`] (one panic per store):
    /// [`RenderConfig::INJECT_PANIC_DEVICE_REMOVED`] panics with the shape
    /// of wgpu-core's device-removal panic (contained and handled as a
    /// device loss), [`RenderConfig::INJECT_PANIC_OTHER`] panics with an
    /// unrelated message (still kills the render thread). Read only on the
    /// render thread; `None` costs nothing and changes no frame.
    pub inject_present_panic: Option<Arc<AtomicU8>>,
    /// Frame pacing of the playfield (KP-238): the present mode chosen from
    /// the VSync / VRR settings, the frame-rate limit, the FPS counter and
    /// the pacing line's counts. `None` (default): the playfield keeps the
    /// present mode `SurfaceOptions` gave it, no limit, no counter.
    pub pacing: Option<RenderPacing>,
}

impl RenderConfig {
    /// [`MAX_DEVICE_REBUILD_ATTEMPTS`], as an associated constant.
    pub const MAX_DEVICE_REBUILD_ATTEMPTS: u32 = MAX_DEVICE_REBUILD_ATTEMPTS;
    /// [`RenderConfig::inject_present_panic`] value: no panic (the value the
    /// render thread leaves in the cell after consuming a request).
    pub const INJECT_PANIC_NONE: u8 = 0;
    /// [`RenderConfig::inject_present_panic`] value: panic once with
    /// ``called `Result::unwrap()` on an `Err` value: Lost``, the shape of
    /// wgpu-core 30.0.1's panic on a removed device at present or submit.
    pub const INJECT_PANIC_DEVICE_REMOVED: u8 = 1;
    /// [`RenderConfig::inject_present_panic`] value: panic once with
    /// `kilohertz test: unrelated panic` (not a device removal: fatal).
    pub const INJECT_PANIC_OTHER: u8 = 2;
}

/// How often the render thread refreshes the profiler HUD text (250 ms:
/// four layouts per second; the snapshot is cheap, the text layout is not).
pub const HUD_REFRESH_NS: u64 = 250_000_000;

/// Audio thread configuration.
pub struct AudioConfig {
    /// Haptic impulses from the sim thread ([`TableSim`](super::TableSim)).
    pub haptics: Option<HapticsConsumer<HapticsTelemetryEvent>>,
    /// SSF exciter mixer settings.
    pub ssf: SsfConfig,
    /// Sleep between blocks (unpaced sinks render one block per period).
    pub period: Duration,
    /// Sound triggers from the sim thread
    /// ([`TableSim::with_sounds`](super::TableSim::with_sounds)), drained
    /// by the 3.3 mixer.
    pub sounds: Option<SoundReceiver>,
    /// 3.3 mixer settings.
    pub mixer: MixerConfig,
    /// The table's resident (fully decoded) callout and sfx sounds
    /// ([`table_audio`](super::table_audio)).
    pub samples: Vec<RegisteredSound>,
    /// The table's streamed music tracks ([`table_audio`](super::table_audio)),
    /// registered with the mixer once, before the first block.
    pub streams: Vec<(pin_core::SoundId, pin_audio::mixer::StreamedTrack)>,
    /// Where the 7.1 blocks go; `None` = [`NullSink`].
    pub sink: Option<Box<dyn AudioSink>>,
    /// Playfield position `[x, y]` (mm, the SSF playfield frame,
    /// [`SsfConfig::playfield_mm`]) of each haptic source id, registered
    /// with the SSF mixer before the first block
    /// ([`AudioEngine::with_source_positions`];
    /// [`table_source_positions`](super::table_source_positions) for a
    /// loaded table). Sources without one play at the playfield centre.
    pub source_positions: Vec<(u16, [f32; 2])>,
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            haptics: None,
            ssf: SsfConfig::default(),
            period: Duration::from_millis(5),
            sounds: None,
            mixer: MixerConfig::default(),
            samples: Vec::new(),
            streams: Vec::new(),
            sink: None,
            source_positions: Vec::new(),
        }
    }
}

/// What the audio thread did (read with [`Threads::audio_stats`]).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct AudioStats {
    /// Haptic impulses received from the sim.
    pub haptic_events: u64,
    /// 7.1 frames (3.3 mixer + SSF) rendered into the sink.
    pub frames: u64,
    /// Frames the 3.3 mixer rendered.
    pub mixer_frames: u64,
    /// Mixer voices still playing at the end of the last block.
    pub mixer_voices: u64,
    /// Most mixer voices playing at the end of a block so far.
    pub mixer_peak_voices: u64,
}

impl Default for RenderConfig {
    fn default() -> Self {
        Self {
            gpu: None,
            window_events: None,
            // A standard-body playfield, 0.52 m × 1.07 m, origin bottom-left,
            // with a 1 cm margin so geometry on the table bounds stays visible.
            camera: Camera::ortho_top_down_with_margin([0.0, 0.0], [0.52, 1.07], 0.01),
            close_policy: ClosePolicy::default(),
            idle_period: Duration::from_millis(4),
            table_lines: Vec::new(),
            flippers: Vec::new(),
            table: None,
            table_render: TableRenderOptions::default(),
            displays: None,
            present_profiler: None,
            hud: None,
            latency_trace: None,
            menu: None,
            camera_select: None,
            force_device_loss: None,
            #[cfg(feature = "gpu-tests")]
            force_loss_unpolled: None,
            inject_present_panic: None,
            pacing: None,
        }
    }
}

/// A latest-wins mailbox carrying the selected playfield camera preset from
/// the main thread to the render thread (issue #101). Selections are absolute, so only the newest
/// matters: a
/// [`select`](Self::select) replaces an untaken one. Cheap to clone; every
/// clone is the same slot. The mutex is held only to swap an `Option` and
/// is locked by the main and render threads only, never by the sim thread
/// (R4); a poisoned mutex is used as is (never a panic).
#[derive(Clone, Debug, Default)]
pub struct CameraShare {
    slot: Arc<Mutex<Option<(CameraPreset, CustomCameraParams)>>>,
    buttons: CabinetButtons,
    /// The latest cabinet presentation (#539 KP-242): `[cabinet]` and the
    /// reported playfield panel size (mm).
    cabinet: Arc<Mutex<Option<CabinetSelection>>>,
}

/// The cabinet presentation the main thread hands to the render thread
/// (#539 KP-242): the `[cabinet]` settings (without preserved unknown keys)
/// and the platform's reported physical size of the playfield panel.
pub(crate) type CabinetSelection = (crate::ui::config::CabinetConfig, Option<[f32; 2]>);

/// Held input state sampled at the last possible moment by the playfield
/// presenter. Both buttons come from one event-pump pass, independent of
/// camera preset changes, sim ticks and input-ring capacity.
#[derive(Clone, Debug, Default)]
pub(super) struct CabinetButtons(Arc<AtomicU8>);

impl CabinetButtons {
    pub(super) fn read(&self) -> (bool, bool) {
        use pin_core::input::CabinetInput;
        let mask = self.0.load(Ordering::Acquire);
        let down = |button: CabinetInput| mask & (1 << button.index()) != 0;
        (down(CabinetInput::Start), down(CabinetInput::Action))
    }
}

impl CameraShare {
    /// An empty slot.
    #[must_use]
    pub fn new() -> CameraShare {
        CameraShare::default()
    }

    /// Publishes the router's aggregate held state after an event pump.
    /// A missing router releases both buttons.
    pub fn publish_buttons(&self, held: Option<&crate::platform::HeldInputs>) {
        let mask = held.map_or(0, crate::platform::HeldInputs::pressed_mask);
        self.buttons.0.store(mask, Ordering::Release);
    }

    /// Puts `preset` in the slot, replacing an untaken selection.
    pub fn select(&self, preset: CameraPreset) {
        self.select_with_custom(preset, CustomCameraParams::default());
    }

    /// Send one coherent selection, including edits to the active Custom view.
    pub fn select_with_custom(&self, preset: CameraPreset, custom: CustomCameraParams) {
        *self.slot.lock().unwrap_or_else(|p| p.into_inner()) = Some((preset, custom.clamped()));
    }

    /// The selection made since the last `take` (emptying the slot), if any.
    pub fn take(&self) -> Option<CameraPreset> {
        self.take_with_custom().map(|(preset, _)| preset)
    }

    /// Take the preset and its camera settings in the same poll.
    pub fn take_with_custom(&self) -> Option<(CameraPreset, CustomCameraParams)> {
        self.slot.lock().unwrap_or_else(|p| p.into_inner()).take()
    }

    /// Puts the cabinet presentation in its slot (#539 KP-242), replacing
    /// an untaken one: `cabinet` (its unknown keys are not carried) and the
    /// reported physical size (mm) of the playfield panel. The render
    /// thread applies it to the camera rig (Cabinet eye, rotation, panel,
    /// mirror) and to the backglass / score windows' transforms.
    pub fn set_cabinet(
        &self,
        cabinet: &crate::ui::config::CabinetConfig,
        reported_playfield_mm: Option<[f32; 2]>,
    ) {
        let c = crate::ui::config::CabinetConfig {
            extra: toml::Table::new(),
            ..cabinet.clone()
        };
        *self.cabinet.lock().unwrap_or_else(|p| p.into_inner()) = Some((c, reported_playfield_mm));
    }

    /// The cabinet presentation set since the last take, if any.
    pub fn take_cabinet(&self) -> Option<(crate::ui::config::CabinetConfig, Option<[f32; 2]>)> {
        self.cabinet
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()
    }
}

/// The render thread's side of the camera selection: the share, the last
/// selected preset (kept across presenter rebuilds) and the table's
/// machine frame (built once). GPU-free.
struct CameraSelection {
    share: CameraShare,
    preset: CameraPreset,
    custom: CustomCameraParams,
    /// The last cabinet presentation (#539 KP-242), kept across presenter
    /// rebuilds.
    cabinet: Option<CabinetSelection>,
    /// `None` until the first rig is wanted; `Some(None)` when the frame
    /// could not be built (no rig, logged once).
    frame: Option<Option<MachineFrame>>,
}

impl CameraSelection {
    fn new(share: CameraShare) -> CameraSelection {
        CameraSelection {
            share,
            preset: CameraPreset::Standard,
            custom: CustomCameraParams::default(),
            cabinet: None,
            frame: None,
        }
    }

    /// Takes the latest cabinet presentation: `true` when one was set since
    /// the last poll (then also remembered).
    fn poll_cabinet(&mut self) -> bool {
        match self.share.take_cabinet() {
            Some(c) => {
                self.cabinet = Some(c);
                true
            }
            None => false,
        }
    }

    /// Takes the latest selection: `Some(preset)` when one was made since
    /// the last poll (then also the remembered preset).
    fn poll(&mut self) -> Option<CameraPreset> {
        let (p, custom) = self.share.take_with_custom()?;
        self.custom = custom;
        self.preset = p;
        Some(p)
    }

    /// A rig on the remembered preset at `size` (pixels; a zero size gives
    /// a 16:9 aspect until the first frame sets the real one) for the table
    /// whose plan bounds are `plan` and pitch `pitch_deg`. The machine frame
    /// is built on the first call (later calls reuse it) with the default
    /// cabinet preset only if the loaded table has no cabinet. Reloading
    /// a table starts a new render thread and hence a new selection cache.
    fn rig(
        &mut self,
        plan: ([f32; 2], [f32; 2]),
        pitch_deg: f32,
        cabinet: Option<&pin_core::schema::cabinet::CabinetGeometry>,
        size: (u32, u32),
    ) -> Option<CameraRig> {
        let frame = *self.frame.get_or_insert_with(|| {
            if let Some(geometry) = cabinet {
                return Some(MachineFrame::from_table(plan, pitch_deg, geometry));
            }
            match pin_core::schema::cabinet::CabinetGeometry::default_preset() {
                Ok(cabinet) => Some(MachineFrame::from_table(plan, pitch_deg, &cabinet)),
                Err(e) => {
                    eprintln!("pin_app: camera presets unavailable (default cabinet: {e})");
                    None
                }
            }
        });
        let aspect = if size.0 > 0 && size.1 > 0 {
            size.0 as f32 / size.1 as f32
        } else {
            16.0 / 9.0
        };
        frame.map(|f| {
            let mut rig = CameraRig::new(f, self.preset, aspect);
            rig.set_custom(self.custom);
            if let Some((cabinet, reported)) = &self.cabinet {
                cabinet.apply_to_rig(&mut rig, *reported);
            }
            rig
        })
    }
}

/// Once per render-loop iteration: applies the latest camera selection to
/// a table presenter and gives a table presenter without a rig one (at
/// start-up and after a device-loss rebuild).
fn apply_camera_selection(
    sel: &mut CameraSelection,
    table: Option<&TableVisuals>,
    surfaces: Option<&mut AppSurfaces>,
) {
    let selected = sel.poll();
    let cabinet_changed = sel.poll_cabinet();
    let (Some(table), Some(s)) = (table, surfaces) else {
        return;
    };
    // The cabinet presentation (#539 KP-242): to new surfaces once, and
    // on every change.
    if let Some((cabinet, reported)) = &sel.cabinet
        && (cabinet_changed || !s.cabinet_applied())
    {
        s.set_cabinet(cabinet, *reported);
    }
    if s.camera_rig().is_none() {
        let size = s.playfield_size().unwrap_or((0, 0));
        if let Some(rig) = sel.rig(
            table.plan_bounds(),
            table.pitch_deg,
            table.cabinet_geometry.as_ref(),
            size,
        ) {
            s.set_camera_rig(rig);
            s.attach_buttons(sel.share.buttons.clone());
        }
    } else if let Some(p) = selected {
        s.set_custom_camera(sel.custom);
        s.select_camera(p);
    }
}

/// Everything [`spawn_threads`] needs.
pub struct ThreadsConfig {
    /// The simulation (a stub until 6.0).
    pub sim: Box<dyn SimStep>,
    /// Input events from the main thread.
    pub input: SpscConsumer<InputEvent>,
    /// Optional sim-clock digital presses paired with the input FIFO.
    pub timed_nudges: Option<super::TimedNudges>,
    /// Clock of the input timestamps (SDL's ns clock in the app).
    pub now_ns: fn() -> u64,
    /// Sim thread wait strategy.
    pub timer: HybridTimer,
    /// Render thread configuration.
    pub render: RenderConfig,
    /// Audio thread configuration.
    pub audio: AudioConfig,
    /// The profiler's sim-loop writer (7.1 hook 2): the sim thread runs its
    /// ticks with [`SimLoop::run_ticks_profiled`] on
    /// [`now_ns`](Self::now_ns), recording each coil-driving input's latency
    /// from its raw SDL stamp to the start of the tick that applies it, and after every batch of
    /// ticks publishes
    /// [`SimLoop::input_overflow_ticks`] into it (one relaxed atomic
    /// store). Pair it with a step that does not record input latency
    /// itself ([`ProfiledSim::tick_time_only`], as
    /// [`with_profiled_sim`](Self::with_profiled_sim) does). `None`
    /// (default): not profiled.
    pub loop_profiler: Option<LoopProfiler>,
    /// The latency trace's sim writer (`--latency-trace`),
    /// installed on the sim loop ([`SimLoop::set_latency_trace`]).
    /// `None` (default): nothing is recorded.
    pub latency_trace: Option<SimTraceWriter>,
    /// The pause state shared with the main thread (KP-223): while
    /// [`PauseState::is_held`] the sim thread runs no tick (waking at least
    /// every [`PAUSE_POLL_NS`](super::pause::PAUSE_POLL_NS)) and on resume
    /// rebases its clock and the loop's epoch to the present, and the
    /// audio thread renders exact silence without advancing any voice.
    /// The render thread's menu overlay reads it through
    /// [`MenuShare::pause`](crate::ui::MenuShare::pause). `None` (default):
    /// never paused.
    pub pause: Option<Arc<PauseState>>,
    /// The hold of the simulation's telemetry
    /// ([`TelemetryFeed::hold`](super::TelemetryFeed::hold)): the sim thread
    /// sets it while it is held by [`pause`](Self::pause), so the sender
    /// thread turns the cabinet's coils and magnets off for the pause.
    /// `None` (default): no telemetry.
    pub telemetry_hold: Option<TelemetryHold>,
}

impl ThreadsConfig {
    /// [`IdleSim`](super::IdleSim), the std monotonic clock, no GPU, no
    /// haptics.
    pub fn idle(input: SpscConsumer<InputEvent>) -> Self {
        Self::with_sim(Box::new(super::IdleSim), input)
    }

    /// `sim` (e.g. a [`TableSim`](super::TableSim)), the std monotonic
    /// clock, no GPU, no haptics.
    pub fn with_sim(sim: Box<dyn SimStep>, input: SpscConsumer<InputEvent>) -> Self {
        Self {
            sim,
            input,
            timed_nudges: None,
            now_ns: monotonic_now_ns,
            timer: HybridTimer::default(),
            render: RenderConfig::default(),
            audio: AudioConfig::default(),
            loop_profiler: None,
            latency_trace: None,
            pause: None,
            telemetry_hold: None,
        }
    }

    /// `sim` profiled by `profiler` (the 7.1 hooks): the step is wrapped
    /// in a tick-time-only [`ProfiledSim`] ([`ProfiledSim::tick_time_only`])
    /// timed by `now_ns`, which also becomes the sim loop's clock
    /// ([`now_ns`](Self::now_ns)), so tick times and input latencies are
    /// read on the clock the input timestamps are on (the app passes SDL's
    /// `SDL_GetTicksNS`). The loop writer goes to the sim thread
    /// ([`loop_profiler`](Self::loop_profiler)), which records each input's
    /// latency from its raw SDL stamp, also for a stamp before the loop's
    /// epoch ([`SimLoop::run_ticks_profiled`]), and the GPU
    /// frame-time writer goes to the render thread
    /// ([`RenderConfig::present_profiler`]). Returns the config and the
    /// profiler's reader (clone it for the HUD, [`RenderConfig::hud`]).
    pub fn with_profiled_sim<S>(
        sim: S,
        input: SpscConsumer<InputEvent>,
        now_ns: fn() -> u64,
        profiler: Profiler,
    ) -> (Self, ProfilerReader)
    where
        S: SimStep + CommandQueueOverflows + 'static,
    {
        let Profiler {
            sim: sim_profiler,
            sim_loop,
            present,
            reader,
        } = profiler;
        let profiled = ProfiledSim::new(sim, sim_profiler, now_ns).tick_time_only();
        let mut cfg = Self::with_sim(Box::new(profiled), input);
        cfg.now_ns = now_ns;
        cfg.loop_profiler = Some(sim_loop);
        cfg.render.present_profiler = Some(present);
        (cfg, reader)
    }
}

/// Sentinel of the "ms since spawn" counters: the event never happened.
const NEVER: u64 = u64::MAX;

/// Counters shared by the threads (all relaxed atomics; read with
/// [`OrchestratorStats::snapshot`]).
#[derive(Debug)]
pub struct OrchestratorStats {
    sim_ticks: AtomicU64,
    sim_dropped_ticks: AtomicU64,
    sim_ticks_due: AtomicU64,
    render_iterations: AtomicU64,
    render_frames: AtomicU64,
    render_last_tick: AtomicU64,
    render_non_monotonic: AtomicU64,
    render_presented: AtomicU64,
    render_occluded: AtomicU64,
    render_skipped: AtomicU64,
    render_hidden: AtomicU64,
    /// ms from spawn to GPU ready, [`NEVER`] until then.
    gpu_ready_ms: AtomicU64,
    /// ms from spawn to the first presented frame, [`NEVER`] until then.
    first_frame_ms: AtomicU64,
    close_requested: AtomicBool,
    gpu_ready: AtomicBool,
    gpu_error: AtomicBool,
    device_losses: AtomicU64,
    device_rebuilds: AtomicU64,
    /// Frames presented per window role (Playfield 0, Backglass 1, Score
    /// 2; #313): direct presents plus presenter-thread presents, banked
    /// across device-loss rebuilds.
    window_presented: [AtomicU64; 3],
    /// Render thread only: per role, the presenter-thread `presented`
    /// total of the current presenter already added to
    /// `window_presented` (reset to 0 when the presenter is dissolved and
    /// its final counts are banked).
    presenter_seen: [AtomicU64; 3],
    audio_haptic_events: AtomicU64,
    audio_frames: AtomicU64,
    audio_mixer_frames: AtomicU64,
    audio_mixer_voices: AtomicU64,
    audio_mixer_peak: AtomicU64,
}

/// A copy of [`OrchestratorStats`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct StatsSnapshot {
    /// Ticks computed by the sim thread.
    pub sim_ticks: u64,
    /// Ticks dropped by the catch-up cap.
    pub sim_dropped_ticks: u64,
    /// Render loop iterations.
    pub render_iterations: u64,
    /// Frames with at least one surface presented.
    pub render_frames: u64,
    /// Last snapshot tick the render thread read.
    pub render_last_tick: u64,
    /// Times the render thread read a snapshot older than the previous one.
    pub render_non_monotonic: u64,
    /// Surface presents (one per surface and frame;
    /// [`SurfaceStatus::Presented`](pin_render::gpu::SurfaceStatus::Presented)).
    pub render_presented: u64,
    /// Surface acquires that reported the window as covered
    /// ([`SurfaceStatus::Occluded`](pin_render::gpu::SurfaceStatus::Occluded)).
    pub render_occluded: u64,
    /// Surface acquires that failed (timeout, outdated, lost;
    /// [`SurfaceStatus::Skipped`](pin_render::gpu::SurfaceStatus::Skipped)).
    pub render_skipped: u64,
    /// Surface draws skipped because the window was minimised or zero-sized
    /// ([`SurfaceStatus::Hidden`](pin_render::gpu::SurfaceStatus::Hidden)).
    pub render_hidden: u64,
    /// ms from [`spawn_threads`] until the render thread's GPU context and
    /// surfaces were ready (`None`: not (yet) ready).
    pub gpu_ready_ms: Option<u64>,
    /// ms from [`spawn_threads`] until the first presented frame (`None`:
    /// none yet).
    pub first_frame_ms: Option<u64>,
    /// A window close request matched the close policy.
    pub close_requested: bool,
    /// The render thread created its GPU context and surfaces.
    pub gpu_ready: bool,
    /// GPU setup failed, or the GPU device was lost and could not be
    /// rebuilt (the render thread continued without a GPU).
    pub gpu_error: bool,
    /// GPU device losses the render thread detected (one per loss, #133).
    pub device_losses: u64,
    /// Successful rebuilds of the render thread's GPU context and table
    /// presenter after a device loss (#133).
    pub device_rebuilds: u64,
    /// Frames actually presented per window role, indexed Playfield 0,
    /// Backglass 1, Score 2 (#313; read one with
    /// [`presented_for`](Self::presented_for)). A window the render thread
    /// presents itself counts each of its
    /// [`SurfaceStatus::Presented`](pin_render::gpu::SurfaceStatus::Presented);
    /// a presenter-thread window counts the frames its thread presented
    /// (not the hand-offs). The count never resets or falls: a device-loss
    /// rebuild banks what the old presenter threads presented and the new
    /// ones count on from there. Several windows of one role add up.
    pub window_presented: [u64; 3],
}

impl Default for OrchestratorStats {
    fn default() -> Self {
        Self {
            sim_ticks: AtomicU64::new(0),
            sim_dropped_ticks: AtomicU64::new(0),
            sim_ticks_due: AtomicU64::new(0),
            render_iterations: AtomicU64::new(0),
            render_frames: AtomicU64::new(0),
            render_last_tick: AtomicU64::new(0),
            render_non_monotonic: AtomicU64::new(0),
            render_presented: AtomicU64::new(0),
            render_occluded: AtomicU64::new(0),
            render_skipped: AtomicU64::new(0),
            render_hidden: AtomicU64::new(0),
            gpu_ready_ms: AtomicU64::new(NEVER),
            first_frame_ms: AtomicU64::new(NEVER),
            close_requested: AtomicBool::new(false),
            gpu_ready: AtomicBool::new(false),
            gpu_error: AtomicBool::new(false),
            device_losses: AtomicU64::new(0),
            device_rebuilds: AtomicU64::new(0),
            window_presented: Default::default(),
            presenter_seen: Default::default(),
            audio_haptic_events: AtomicU64::new(0),
            audio_frames: AtomicU64::new(0),
            audio_mixer_frames: AtomicU64::new(0),
            audio_mixer_voices: AtomicU64::new(0),
            audio_mixer_peak: AtomicU64::new(0),
        }
    }
}

fn ms_or_none(v: u64) -> Option<u64> {
    (v != NEVER).then_some(v)
}

fn ms_since(t: Instant) -> u64 {
    u64::try_from(t.elapsed().as_millis()).unwrap_or(NEVER - 1)
}

impl OrchestratorStats {
    /// Counts one render-loop iteration's surface statuses: presents,
    /// occluded / skipped / hidden surfaces, and (on the first frame with a
    /// present) the frame counter and the time to the first frame.
    fn record_statuses(&self, statuses: &[pin_render::gpu::SurfaceStatus], spawned: Instant) {
        use pin_render::gpu::SurfaceStatus as S;
        let mut presented = false;
        for st in statuses {
            let counter = match st {
                S::Presented => {
                    presented = true;
                    &self.render_presented
                }
                S::Occluded => &self.render_occluded,
                S::Skipped => &self.render_skipped,
                S::Hidden => &self.render_hidden,
                S::Unchanged | S::Busy => continue,
            };
            counter.fetch_add(1, Ordering::Relaxed);
        }
        if presented && self.render_frames.fetch_add(1, Ordering::Relaxed) == 0 {
            self.first_frame_ms
                .store(ms_since(spawned), Ordering::Relaxed);
        }
    }

    /// Adds one frame's direct presents per window role
    /// ([`count_direct_presents`], #313).
    fn record_direct_presents(&self, direct: [u64; 3]) {
        for (counter, n) in self.window_presented.iter().zip(direct) {
            if n > 0 {
                counter.fetch_add(n, Ordering::Relaxed);
            }
        }
    }

    /// Takes in the current presenter threads' `presented` totals per role
    /// (#313, render thread, every iteration): only the rise since the last
    /// call is added, so a frame is counted once. A total that fell (a
    /// presenter thread gone without a rebuild) adds nothing and becomes
    /// the new base.
    fn record_presenter_threads(&self, live: [u64; 3]) {
        for ((counter, seen), now) in self
            .window_presented
            .iter()
            .zip(&self.presenter_seen)
            .zip(live)
        {
            let before = seen.swap(now, Ordering::Relaxed);
            let rise = now.saturating_sub(before);
            if rise > 0 {
                counter.fetch_add(rise, Ordering::Relaxed);
            }
        }
    }

    /// Banks the final `presented` totals of a dissolved presenter's
    /// threads per role (#313; [`SurfaceRecovery::presenter_presented`],
    /// read after the threads stopped): adds what was not taken in yet and
    /// resets the base, so the rebuilt presenter's fresh counters count on
    /// from the bank. Never lowers a count.
    fn bank_presenter_threads(&self, last: [u64; 3]) {
        self.record_presenter_threads(last);
        for seen in &self.presenter_seen {
            seen.store(0, Ordering::Relaxed);
        }
    }

    /// Current values.
    pub fn snapshot(&self) -> StatsSnapshot {
        StatsSnapshot {
            sim_ticks: self.sim_ticks.load(Ordering::Relaxed),
            sim_dropped_ticks: self.sim_dropped_ticks.load(Ordering::Relaxed),
            render_iterations: self.render_iterations.load(Ordering::Relaxed),
            render_frames: self.render_frames.load(Ordering::Relaxed),
            render_last_tick: self.render_last_tick.load(Ordering::Relaxed),
            render_non_monotonic: self.render_non_monotonic.load(Ordering::Relaxed),
            render_presented: self.render_presented.load(Ordering::Relaxed),
            render_occluded: self.render_occluded.load(Ordering::Relaxed),
            render_skipped: self.render_skipped.load(Ordering::Relaxed),
            render_hidden: self.render_hidden.load(Ordering::Relaxed),
            gpu_ready_ms: ms_or_none(self.gpu_ready_ms.load(Ordering::Relaxed)),
            first_frame_ms: ms_or_none(self.first_frame_ms.load(Ordering::Relaxed)),
            close_requested: self.close_requested.load(Ordering::Relaxed),
            gpu_ready: self.gpu_ready.load(Ordering::Relaxed),
            gpu_error: self.gpu_error.load(Ordering::Relaxed),
            device_losses: self.device_losses.load(Ordering::Relaxed),
            device_rebuilds: self.device_rebuilds.load(Ordering::Relaxed),
            window_presented: std::array::from_fn(|i| {
                self.window_presented[i].load(Ordering::Relaxed)
            }),
        }
    }

    /// The audio thread's counters.
    pub fn audio(&self) -> AudioStats {
        AudioStats {
            haptic_events: self.audio_haptic_events.load(Ordering::Relaxed),
            frames: self.audio_frames.load(Ordering::Relaxed),
            mixer_frames: self.audio_mixer_frames.load(Ordering::Relaxed),
            mixer_voices: self.audio_mixer_voices.load(Ordering::Relaxed),
            mixer_peak_voices: self.audio_mixer_peak.load(Ordering::Relaxed),
        }
    }
}

impl StatsSnapshot {
    /// Frames presented for the window(s) of `role`
    /// ([`window_presented`](Self::window_presented), #313).
    #[must_use]
    pub const fn presented_for(&self, role: SurfaceRole) -> u64 {
        self.window_presented[role_index(role)]
    }

    /// The render diagnostics line `pin_app` prints after its shutdown
    /// line: `pin_app: render: gpu ready after X ms, first frame after Y
    /// ms, N iterations, P presented / O occluded / S skipped / H hidden`
    /// (`-` for an event that never happened).
    pub fn render_diagnostics(&self) -> String {
        let ms = |v: Option<u64>| v.map_or_else(|| "-".to_owned(), |v| v.to_string());
        format!(
            "pin_app: render: gpu ready after {} ms, first frame after {} ms, {} iterations, \
             {} presented / {} occluded / {} skipped / {} hidden",
            ms(self.gpu_ready_ms),
            ms(self.first_frame_ms),
            self.render_iterations,
            self.render_presented,
            self.render_occluded,
            self.render_skipped,
            self.render_hidden
        )
    }
}

/// When `pin_app`'s main loop stops by itself: after `--run-frames N`
/// presented frames **and** `--run-ticks M` sim ticks (every condition
/// given must hold), with `--run-ms` as a wall-clock safety cap. With no
/// condition, `--run-ms` alone ends the run as before (a plain duration).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RunLimits {
    /// `--run-frames`: frames presented ([`StatsSnapshot::render_frames`]).
    pub frames: Option<u64>,
    /// `--run-ticks`: sim ticks computed ([`StatsSnapshot::sim_ticks`]).
    pub ticks: Option<u64>,
    /// `--run-ms`: the cap (or, without conditions, the run time).
    pub cap: Option<Duration>,
}

/// Why [`RunLimits::check`] ends the run.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum RunExit {
    /// Every given condition holds (`pin_app: run condition met`).
    ConditionMet,
    /// The cap elapsed while a condition did not hold yet (a failure;
    /// `pin_app: run cap reached`).
    CapReached,
    /// The cap elapsed and no condition was given (`--run-ms` alone: the
    /// plain run time, silent as before).
    Elapsed,
}

fn flag_u64(args: &[String], flag: &str) -> Result<Option<u64>, String> {
    let Some(i) = args.iter().position(|a| a == flag) else {
        return Ok(None);
    };
    let v = args
        .get(i + 1)
        .ok_or_else(|| format!("{flag} needs a number"))?;
    v.parse::<u64>()
        .map(Some)
        .map_err(|e| format!("{flag} {v:?}: {e}"))
}

impl RunLimits {
    /// Reads `--run-frames N`, `--run-ticks M` and `--run-ms T` (unsigned
    /// integers).
    ///
    /// # Errors
    /// A flag without a value or with a value that is not a `u64`.
    pub fn from_args(args: &[String]) -> Result<RunLimits, String> {
        Ok(RunLimits {
            frames: flag_u64(args, "--run-frames")?,
            ticks: flag_u64(args, "--run-ticks")?,
            cap: flag_u64(args, "--run-ms")?.map(Duration::from_millis),
        })
    }

    /// `true` when `--run-frames` or `--run-ticks` was given.
    pub fn has_conditions(&self) -> bool {
        self.frames.is_some() || self.ticks.is_some()
    }

    /// `true` when the run ends by itself: `--run-frames`, `--run-ticks`
    /// or `--run-ms` was given (a scripted or harness run). Such a run never
    /// pauses on focus loss (KP-223: several app windows can share one
    /// display server without a window manager, and a stalled sim would
    /// never meet the run's conditions); the Pause input and the menu still
    /// pause it.
    pub fn is_bounded(&self) -> bool {
        self.has_conditions() || self.cap.is_some()
    }

    /// `true` when there is at least one condition and every given one
    /// holds in `stats`.
    pub fn conditions_met(&self, stats: &StatsSnapshot) -> bool {
        self.has_conditions()
            && self.frames.is_none_or(|n| stats.render_frames >= n)
            && self.ticks.is_none_or(|n| stats.sim_ticks >= n)
    }

    /// Whether the run ends now, `elapsed` after it started.
    pub fn check(&self, stats: &StatsSnapshot, elapsed: Duration) -> Option<RunExit> {
        if self.conditions_met(stats) {
            return Some(RunExit::ConditionMet);
        }
        match self.cap {
            Some(cap) if elapsed >= cap => Some(if self.has_conditions() {
                RunExit::CapReached
            } else {
                RunExit::Elapsed
            }),
            _ => None,
        }
    }
}

/// Reports growth of a monotonically increasing drop counter (e.g.
/// `ForwardStats::input_dropped`) so the main thread can log it once per
/// change instead of every pump.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct DropMonitor {
    last: u64,
}

impl DropMonitor {
    /// Returns `Some(new_drops)` when `total` grew since the last call.
    pub fn check(&mut self, total: u64) -> Option<u64> {
        if total > self.last {
            let d = total - self.last;
            self.last = total;
            Some(d)
        } else {
            None
        }
    }

    /// The last total seen.
    pub fn total(&self) -> u64 {
        self.last
    }
}

/// Handles of the running threads.
pub struct Threads {
    shutdown: Arc<AtomicBool>,
    stats: Arc<OrchestratorStats>,
    handles: Vec<(&'static str, JoinHandle<()>)>,
}

/// Spawns the sim, render, audio and I/O threads. With a latency trace
/// installed it then prints [`RUN_START_MARKER`] to stderr.
pub fn spawn_threads(cfg: ThreadsConfig) -> Result<Threads, String> {
    spawn_with(cfg, || {}, |_, builder, run| builder.spawn(run))
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
impl Threads {
    /// Like [`spawn_threads`]. On a spawn failure call `stop_feedback`
    /// exactly once on the spawning thread before requesting shutdown and
    /// joining any started threads. Keep the UDP sender alive until return.
    /// No callback is stored or run on a successful start.
    pub fn spawn_with_feedback(
        cfg: ThreadsConfig,
        stop_feedback: impl FnOnce(),
    ) -> Result<Self, String> {
        spawn_with(cfg, stop_feedback, |_, builder, run| builder.spawn(run))
    }
}

fn spawn_with(
    cfg: ThreadsConfig,
    before_shutdown: impl FnOnce(),
    mut start: impl FnMut(
        &'static str,
        std::thread::Builder,
        Box<dyn FnOnce() + Send>,
    ) -> std::io::Result<JoinHandle<()>>,
) -> Result<Threads, String> {
    let spawned = Instant::now();
    let shutdown = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(OrchestratorStats::default());
    let (writer, reader) = TripleBuffer::new(FrameStateSnapshot::default());
    let mut threads = Threads {
        shutdown: Arc::clone(&shutdown),
        stats: Arc::clone(&stats),
        handles: Vec::with_capacity(4),
    };

    let ThreadsConfig {
        sim,
        input,
        now_ns,
        timer,
        render,
        audio,
        loop_profiler,
        latency_trace,
        timed_nudges,
        pause,
        telemetry_hold,
    } = cfg;

    let mut spawn = |threads: &mut Threads, name: &'static str, f: Box<dyn FnOnce() + Send>| {
        let mut b = std::thread::Builder::new().name(name.to_owned());
        if name == "sim" {
            // A Wasm rules script needs MIN_HOST_STACK_BYTES on the thread
            // that steps the simulation (see `Simulation`).
            b = b.stack_size(super::table::SIM_STACK_BYTES);
        }
        match start(name, b, f) {
            Ok(h) => {
                threads.handles.push((name, h));
                Ok(())
            }
            Err(e) => Err(format!("spawning the {name} thread: {e}")),
        }
    };

    let mut sim_loop = SimLoop::new(sim, input, writer);
    if let Some(n) = timed_nudges {
        sim_loop.set_timed_nudges(n);
    }
    let traced = latency_trace.is_some();
    if let Some(t) = latency_trace {
        sim_loop.set_latency_trace(t);
    }
    let (sd, st) = (Arc::clone(&shutdown), Arc::clone(&stats));
    let sim_pause = pause.clone();
    let r = spawn(
        &mut threads,
        "sim",
        Box::new(move || {
            let pause = sim_pause.as_deref();
            let hold = telemetry_hold.as_ref();
            let _off = OutputsOffOnPanic(hold);
            sim_thread(
                sim_loop,
                now_ns,
                timer,
                loop_profiler,
                pause,
                hold,
                &sd,
                &st,
            );
        }),
    );
    let (sd, st) = (Arc::clone(&shutdown), Arc::clone(&stats));
    let r = r.and_then(|()| {
        spawn(
            &mut threads,
            "render",
            Box::new(move || render_thread(render, reader, &sd, &st, spawned)),
        )
    });
    let (sd, st) = (Arc::clone(&shutdown), Arc::clone(&stats));
    let r = r.and_then(|()| {
        spawn(
            &mut threads,
            "audio",
            Box::new(move || audio_thread(audio, pause.as_deref(), &sd, &st)),
        )
    });
    let sd = Arc::clone(&shutdown);
    let r = r.and_then(|()| spawn(&mut threads, "io", Box::new(move || park_until(&sd))));
    match r {
        Ok(()) => {
            if traced {
                // The run-start marker the windowed latency harness anchors
                // its press cutoff and exit grace on (gate review round 14):
                // printed on the calling (main) thread just before the
                // caller starts its run clock, never on the sim thread.
                eprintln!("{RUN_START_MARKER}");
            }
            Ok(threads)
        }
        Err(e) => {
            before_shutdown();
            let _ = threads.shutdown();
            Err(e)
        }
    }
}

/// Dropped by a panic of the sim thread, sets the telemetry hold: no further
/// tick releases the coils and magnets the last one drove, so the telemetry
/// sender turns them off. One atomic store: no allocation, lock or I/O.
struct OutputsOffOnPanic<'a>(Option<&'a TelemetryHold>);

impl Drop for OutputsOffOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking()
            && let Some(hold) = self.0
        {
            hold.set(true);
        }
    }
}

/// The stderr line [`spawn_threads`] prints once all threads run when a
/// latency trace is installed (`--latency-trace`): the app's run starts
/// (its `--run-ms` clock) right after it. The windowed latency harness
/// measures its press cutoff and exit grace from this line.
pub const RUN_START_MARKER: &str = "pin_app: latency trace: run started";

impl Threads {
    /// Live counters.
    pub fn stats(&self) -> StatsSnapshot {
        self.stats.snapshot()
    }

    /// `true` once a window close request matched the close policy; the main
    /// thread should then quit.
    pub fn close_requested(&self) -> bool {
        self.stats.close_requested.load(Ordering::Relaxed)
    }

    /// The audio thread's counters.
    pub fn audio_stats(&self) -> AudioStats {
        self.stats.audio()
    }

    /// Names of the running threads (sim, render, audio, io).
    pub fn names(&self) -> Vec<&'static str> {
        self.handles.iter().map(|(n, _)| *n).collect()
    }

    /// Names of threads that have already exited (e.g. after a panic).
    pub fn finished(&self) -> Vec<&'static str> {
        self.handles
            .iter()
            .filter(|(_, h)| h.is_finished())
            .map(|(n, _)| *n)
            .collect()
    }

    /// Whether a thread has already exited. Every thread runs until the
    /// shutdown, so one that exited before it panicked, and the main thread
    /// should then quit ([`shutdown`](Self::shutdown) names it).
    pub fn thread_exited(&self) -> bool {
        self.handles.iter().any(|(_, h)| h.is_finished())
    }

    /// Requests shutdown, wakes every thread and joins them all. Returns the
    /// final counters, or the names of threads that panicked.
    pub fn shutdown(self) -> Result<StatsSnapshot, String> {
        self.shutdown_with_audio().map(|(s, _)| s)
    }

    /// [`shutdown`](Self::shutdown), also returning the audio thread's
    /// final counters, read after every thread was joined (so they are
    /// mutually consistent: e.g. `frames == mixer_frames`).
    pub fn shutdown_with_audio(mut self) -> Result<(StatsSnapshot, AudioStats), String> {
        self.shutdown.store(true, Ordering::Release);
        for (_, h) in &self.handles {
            h.thread().unpark();
        }
        let mut panicked = Vec::new();
        for (name, h) in self.handles.drain(..) {
            if h.join().is_err() {
                panicked.push(name);
            }
        }
        if panicked.is_empty() {
            Ok((self.stats.snapshot(), self.stats.audio()))
        } else {
            Err(format!("thread(s) panicked: {}", panicked.join(", ")))
        }
    }
}

impl Drop for Threads {
    fn drop(&mut self) {
        // Dropped without `shutdown`: still stop and join (surfaces must be
        // released before the windows they were created from).
        self.shutdown.store(true, Ordering::Release);
        for (_, h) in &self.handles {
            h.thread().unpark();
        }
        for (_, h) in self.handles.drain(..) {
            let _ = h.join();
        }
    }
}

/// The audio thread: drains haptic impulses into the SSF exciter mixer (it
/// encodes no telemetry: the sim thread's feed and the sender thread are the
/// one telemetry path, #216); the 3.3 mixer drains the sim's sound triggers;
/// each block (the mixer's stereo on FL/FR plus the SSF channels) goes to
/// the sink. Unpaced sinks get one block per `period`; a device sink is
/// kept a few blocks ahead. Allocates its buffers once, before the loop.
/// With a `pause` state (KP-223) each block follows
/// [`PauseState::is_held`]: held, the engine renders exact silence and
/// advances no voice, stream or scene track ([`AudioEngine::set_paused`]);
/// the sink keeps receiving (silent) blocks, so the device stream runs on
/// and resumes without a gap; every block written while held records its
/// peak ([`PauseState::record_audio_peak`]).
fn audio_thread(
    cfg: AudioConfig,
    pause: Option<&PauseState>,
    shutdown: &AtomicBool,
    stats: &OrchestratorStats,
) {
    let AudioConfig {
        mut haptics,
        ssf,
        period,
        sounds,
        mixer,
        samples,
        streams,
        sink,
        source_positions,
    } = cfg;
    let mut engine = AudioEngine::new(ssf, mixer, sounds, &samples)
        .with_streams(streams)
        .with_source_positions(&source_positions);
    drop(samples);
    drop(source_positions);
    let mut sink: Box<dyn AudioSink> = sink.unwrap_or_else(|| Box::new(NullSink::default()));
    /// Most blocks a paced sink gets per wake-up (catch-up bound).
    const MAX_BLOCKS_PER_WAKE: usize = 8;
    while !shutdown.load(Ordering::Acquire) {
        if let Some(rx) = haptics.as_mut() {
            let mut received = 0u64;
            while let Some(e) = rx.pop() {
                engine.feed_haptic(HapticEvent::from(e));
                received += 1;
            }
            if received > 0 {
                stats
                    .audio_haptic_events
                    .fetch_add(received, Ordering::Relaxed);
            }
        }
        let blocks = if sink.paced() { MAX_BLOCKS_PER_WAKE } else { 1 };
        for _ in 0..blocks {
            if sink.paced() && !sink.wants_block() {
                break;
            }
            let held = pause.is_some_and(PauseState::is_held);
            engine.set_paused(held);
            let block = engine.render_block();
            if held && let Some(p) = pause {
                p.record_audio_peak(super::pause::block_peak(block));
            }
            sink.write(block, CHANNELS);
            stats
                .audio_frames
                .fetch_add(AUDIO_BLOCK_FRAMES as u64, Ordering::Relaxed);
            stats
                .audio_mixer_frames
                .store(engine.mixer().frames_rendered(), Ordering::Relaxed);
            stats
                .audio_mixer_voices
                .store(engine.active_voices() as u64, Ordering::Relaxed);
            stats
                .audio_mixer_peak
                .store(engine.peak_voices() as u64, Ordering::Relaxed);
        }
        std::thread::park_timeout(period);
    }
}

/// I/O placeholder: parks until shutdown.
fn park_until(shutdown: &AtomicBool) {
    while !shutdown.load(Ordering::Acquire) {
        std::thread::park_timeout(Duration::from_millis(100));
    }
}

/// Publishes the loop's input-overflow tick total into `profiler` (7.1
/// hook 2): one relaxed atomic store, no allocation, lock or I/O.
pub(super) fn publish_input_overflow<S: SimStep>(
    sim_loop: &SimLoop<S>,
    profiler: Option<&mut LoopProfiler>,
) {
    if let Some(p) = profiler {
        p.set_input_overflow_ticks(sim_loop.input_overflow_ticks());
    }
}

/// The real-time sim loop: accumulator timing with the catch-up cap, dropped
/// ticks shift simulated time, hybrid sleep + spin until the next tick. No
/// allocation, lock or I/O per tick. With a `loop_profiler`, the ticks
/// run with [`SimLoop::run_ticks_profiled`] on `now_ns` (input latency from
/// the raw SDL stamps) and the input-overflow tick total is
/// published after every batch of ticks ([`publish_input_overflow`]). Each
/// wake runs its due ticks in one `run_ticks` call: that call is the
/// scheduler batch the latency trace's stall window is bounded by
/// ([`SimTraceWriter::begin_tick`]).
///
/// Pause (KP-223): each wake first reads `pause` ([`PauseGate`]). While held
/// no tick runs, the clock is not advanced and the thread waits at most
/// [`PAUSE_POLL_NS`] before looking again (it acknowledges the hold with
/// [`PauseState::set_sim_held`], and on `telemetry_hold`, where the
/// telemetry sender sees it). On resume it rebases the clock
/// ([`SimClock::rebase`]) and the loop's epoch ([`SimLoop::rebase_epoch_to`])
/// to the present: no catch-up burst, no dropped ticks, the tick numbers
/// continue, and the stats count no tick for the paused interval.
#[allow(clippy::too_many_arguments)]
fn sim_thread<S: SimStep>(
    mut sim_loop: SimLoop<S>,
    now_ns: fn() -> u64,
    timer: HybridTimer,
    mut loop_profiler: Option<LoopProfiler>,
    pause: Option<&PauseState>,
    telemetry_hold: Option<&TelemetryHold>,
    shutdown: &AtomicBool,
    stats: &OrchestratorStats,
) {
    let start = now_ns();
    let mut clock = SimClock::new(start);
    sim_loop.set_epoch_ns(start);
    let stop = || shutdown.load(Ordering::Acquire);
    let mut gate = PauseGate::new();
    if let Some(p) = pause {
        // A new engine (a table swap) has not acknowledged anything yet.
        p.set_sim_held(false, sim_loop.tick());
    }
    while !stop() {
        if let Some(p) = pause {
            match gate.observe(p.is_held()) {
                GateStep::Hold => {
                    if !p.sim_held() {
                        if let Some(h) = telemetry_hold {
                            h.set(true);
                        }
                        p.set_sim_held(true, sim_loop.tick());
                    }
                    p.count_hold_wake();
                    std::thread::park_timeout(Duration::from_nanos(PAUSE_POLL_NS));
                    continue;
                }
                GateStep::Resume => {
                    let now = now_ns();
                    clock.rebase(now);
                    sim_loop.rebase_epoch_to(now);
                    if let Some(h) = telemetry_hold {
                        h.set(false);
                    }
                    p.set_sim_held(false, sim_loop.tick());
                }
                GateStep::Run => {}
            }
        }
        let dropped_before = clock.dropped_ticks();
        let due = clock.advance(now_ns());
        let newly_dropped = clock.dropped_ticks() - dropped_before;
        if newly_dropped > 0 {
            sim_loop.skip_ticks(newly_dropped);
            stats
                .sim_dropped_ticks
                .store(clock.dropped_ticks(), Ordering::Relaxed);
        }
        if due > 0 {
            match loop_profiler.as_mut() {
                Some(p) => sim_loop.run_ticks_profiled(due, p, now_ns),
                None => sim_loop.run_ticks(due),
            }
            publish_input_overflow(&sim_loop, loop_profiler.as_mut());
            stats.sim_ticks.store(sim_loop.tick(), Ordering::Relaxed);
            stats
                .sim_ticks_due
                .store(clock.ticks_due_total(), Ordering::Relaxed);
        }
        // A pause ends the wait at once (the hold is seen without waiting
        // for the next tick to become due).
        timer.wait_until(clock.next_due_ns(), now_ns, || {
            stop() || pause.is_some_and(PauseState::is_held)
        });
    }
}

/// `overlay` with the pause state the menu share carries attached (KP-223:
/// the PAUSED banner and the resume countdown).
fn with_pause(
    overlay: Option<crate::ui::MenuOverlay>,
    menu: Option<&crate::ui::MenuShare>,
) -> Option<crate::ui::MenuOverlay> {
    overlay.map(|mut o| {
        o.set_pause(menu.and_then(|m| m.pause().cloned()));
        o
    })
}

/// What the render thread presents with.
enum Presenter {
    /// The 1.4 surfaces with the debug view (no table, or a table whose
    /// playfield surface cannot be drawn directly).
    Debug(GpuContext, SurfaceSet),
    /// The table renderer, drawn on the render thread and presented from it
    /// or from per-surface presenter threads ([`AppSurfaces`]: per-surface
    /// plans).
    Table(GpuContext, Box<AppSurfaces>),
}

impl Presenter {
    /// The context the presenter draws with.
    fn ctx(&self) -> &GpuContext {
        match self {
            Presenter::Debug(c, _) | Presenter::Table(c, _) => c,
        }
    }

    fn report_quality_adapter(&self, menu: Option<&crate::ui::MenuShare>) {
        if let Some(menu) = menu {
            let ctx = self.ctx();
            let automatic = if pin_render::gpu::is_cpu_adapter(&ctx.adapter_info()) {
                super::present::CPU_QUALITY
            } else {
                pin_render::post::RenderQuality::default()
            };
            menu.publish_quality_adapter(automatic, pin_render::post::AaCapabilities::query(ctx));
        }
    }

    /// Frames its presenter threads presented so far, per window role
    /// (#313); atomic loads only, no allocation.
    fn presenter_presented(&self) -> [u64; 3] {
        match self {
            Presenter::Table(_, s) => s.presenter_presented(),
            Presenter::Debug(_, set) => {
                let mut out = [0u64; 3];
                for (role, n) in set.presenter_thread_frames_by_role() {
                    out[role_index(role)] += n;
                }
                out
            }
        }
    }
}

/// Where the render thread is in recovering from a GPU device loss.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
enum RebuildState {
    /// No loss pending (presenting, or never had a GPU).
    #[default]
    Idle,
    /// A loss was counted; `failed` attempts have failed so far.
    Pending {
        /// Failed attempts for this loss.
        failed: u32,
    },
    /// [`MAX_DEVICE_REBUILD_ATTEMPTS`] attempts failed: presenting stopped.
    Exhausted,
}

/// What the render thread does after a rebuild attempt.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum AttemptOutcome {
    /// The presenter is back: count the rebuild.
    Rebuilt,
    /// Try again on the next render-loop iteration.
    Retry,
    /// The budget is used up: stop presenting, set `gpu_error`.
    GiveUp,
}

/// The device-loss rebuild policy (pure, #133): one loss counted per loss,
/// one attempt per render-loop iteration, at most
/// [`MAX_DEVICE_REBUILD_ATTEMPTS`] consecutive attempts per loss, a fresh
/// budget after a successful rebuild.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
struct RebuildPolicy {
    state: RebuildState,
}

impl RebuildPolicy {
    /// A loss was detected: `true` when it is a new loss to count (only
    /// while [`RebuildState::Idle`]).
    fn lost(&mut self) -> bool {
        if self.state == RebuildState::Idle {
            self.state = RebuildState::Pending { failed: 0 };
            true
        } else {
            false
        }
    }

    /// The number (1-based) of the attempt to make now, `None` when no
    /// rebuild is pending.
    fn next_attempt(&self) -> Option<u32> {
        match self.state {
            RebuildState::Pending { failed } if failed < MAX_DEVICE_REBUILD_ATTEMPTS => {
                Some(failed + 1)
            }
            _ => None,
        }
    }

    /// Stops recovery for good (the frame-panic repeat guard gave up,
    /// #242): no further attempt, and no later loss is counted.
    fn give_up(&mut self) {
        self.state = RebuildState::Exhausted;
    }

    /// Records the result of the attempt [`next_attempt`](Self::next_attempt)
    /// returned.
    fn record(&mut self, ok: bool) -> AttemptOutcome {
        let RebuildState::Pending { failed } = self.state else {
            return if ok {
                AttemptOutcome::Rebuilt
            } else {
                AttemptOutcome::GiveUp
            };
        };
        if ok {
            self.state = RebuildState::Idle;
            AttemptOutcome::Rebuilt
        } else if failed + 1 >= MAX_DEVICE_REBUILD_ATTEMPTS {
            self.state = RebuildState::Exhausted;
            AttemptOutcome::GiveUp
        } else {
            self.state = RebuildState::Pending { failed: failed + 1 };
            AttemptOutcome::Retry
        }
    }
}

/// The stderr line of a detected loss.
fn device_lost_line(reason: &str) -> String {
    format!("pin_app: GPU device lost ({reason}); rebuilding")
}

/// The stderr line of rebuild attempt `n`.
fn rebuild_attempt_line(n: u32, result: &Result<(), String>) -> String {
    match result {
        Ok(()) => format!("pin_app: GPU rebuild attempt {n} of {MAX_DEVICE_REBUILD_ATTEMPTS}: ok"),
        Err(e) => format!(
            "pin_app: GPU rebuild attempt {n} of {MAX_DEVICE_REBUILD_ATTEMPTS}: failed: {e}"
        ),
    }
}

/// How the render thread's GPU context is (re)built: kept for a rebuild
/// after a device loss, so the new context gets the same options and
/// features (ray queries stay off in the app: `wanted` is empty).
#[derive(Copy, Clone, Debug)]
struct GpuInputs {
    options: GpuOptions,
    surface_options: SurfaceOptions,
    wanted: wgpu::Features,
}

/// A pending rebuild: the dead presenter's surfaces and the instance they
/// belong to.
struct PendingRebuild {
    instance: wgpu::Instance,
    recovery: SurfaceRecovery,
    /// Whether the surfaces are still to be recreated for this loss (#239).
    recreation: SurfaceRecreation,
    /// The presenter the lost one was, and the one to rebuild (#232).
    kind: PresenterKind,
}

/// The windows a dissolved debug-view [`SurfaceSet`] could not hand back
/// ([`LostSurface`], [`SurfaceSet::into_sources`]) as
/// [`UnrecoveredSurface`]s (#232).
fn unrecovered_from_set(lost: Vec<LostSurface>) -> Vec<UnrecoveredSurface> {
    lost.into_iter()
        .map(|l| UnrecoveredSurface {
            window: l.window,
            role: l.role,
            keep_alive: l.keep_alive,
        })
        .collect()
}

/// Dissolves a debug-view presenter for a rebuild (#232): its surfaces
/// ([`SurfaceSet::dissolve`]), the windows it could not hand back, the
/// windows it had minimised and what its presenter threads presented
/// (#313). It has no display state.
fn debug_set_recovery(set: SurfaceSet) -> SurfaceRecovery {
    let minimized = set.minimized_windows().collect();
    let DissolvedSet {
        sources,
        lost,
        presenter_frames,
    } = set.dissolve();
    let mut presenter_presented = [0u64; 3];
    for (role, sample) in presenter_frames {
        // Timed-out presenters are unrecovered below. Their counts may
        // still change, so never bank a partial snapshot as a final total.
        if let PresenterFrames::Complete(n) = sample {
            presenter_presented[role_index(role)] += n;
        }
    }
    SurfaceRecovery {
        sources,
        unrecovered: unrecovered_from_set(lost),
        state: CarriedState {
            displays: Default::default(),
            minimized,
        },
        presenter_presented,
    }
}

/// Whether a rebuild after one device loss must recreate the surfaces
/// first (#239, KP-112): on DX12 and Vulkan a reused surface keeps a
/// swap chain bound to the dead device, so the surfaces are recreated, once
/// per loss (a later attempt reuses the recreated ones). Metal and other
/// backends reuse the surfaces.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct SurfaceRecreation {
    /// The dead context's backend.
    backend: wgpu::Backend,
    /// The surfaces were recreated (or their recreation failed) for this
    /// loss.
    done: bool,
}

impl SurfaceRecreation {
    /// No recreation yet for a loss on `backend`.
    fn new(backend: wgpu::Backend) -> SurfaceRecreation {
        SurfaceRecreation {
            backend,
            done: false,
        }
    }

    /// `true` exactly once per loss on DX12 or Vulkan: the surfaces must be
    /// recreated now.
    fn due(&mut self) -> bool {
        let due = !self.done && matches!(self.backend, wgpu::Backend::Dx12 | wgpu::Backend::Vulkan);
        self.done = true;
        due
    }
}

/// Replaces every item through `recreate`, keeping the order; an item whose
/// replacement fails becomes its failure value (the window that lost its
/// surface). Returns the replaced items, the failures and one line naming
/// every failure (`None` when nothing failed).
fn recreate_each<T, U>(
    items: Vec<T>,
    mut recreate: impl FnMut(T) -> Result<T, (U, String)>,
) -> (Vec<T>, Vec<U>, Option<String>) {
    let mut kept = Vec::with_capacity(items.len());
    let mut failed = Vec::new();
    let mut notes = Vec::new();
    for item in items {
        match recreate(item) {
            Ok(t) => kept.push(t),
            Err((u, note)) => {
                failed.push(u);
                notes.push(note);
            }
        }
    }
    let note = (!notes.is_empty()).then(|| notes.join("; "));
    (kept, failed, note)
}

/// Recreates the surface of every source in `recovery` on `instance`
/// (#239). A source whose surface cannot be recreated has lost it (the old
/// one is dropped), so it moves to [`SurfaceRecovery::unrecovered`] with its
/// window guard, and the error names its window.
fn recreate_sources(
    instance: &wgpu::Instance,
    recovery: &mut SurfaceRecovery,
) -> Result<(), String> {
    let sources = std::mem::take(&mut recovery.sources);
    let (sources, lost, note) = recreate_each(sources, |src| {
        let role = src.role();
        let SurfaceSource {
            original_plan,
            window,
            viewports,
            surface,
            logical_size,
            pixel_size,
            keep_alive,
        } = src;
        // SAFETY: `keep_alive`, the guard paired with `surface`, is held
        // across the call and paired with the new surface below, so the
        // window outlives both (`recreate_surface`'s `# Safety`). Only on
        // DX12 / Vulkan (`SurfaceRecreation::due`).
        match unsafe { recreate_surface(instance, surface) } {
            Ok(surface) => Ok(SurfaceSource {
                original_plan,
                window,
                viewports,
                surface,
                logical_size,
                pixel_size,
                keep_alive,
            }),
            Err(e) => Err((
                UnrecoveredSurface {
                    window,
                    role,
                    keep_alive,
                },
                format!("window {window} ({role:?}): {e}"),
            )),
        }
    });
    recovery.sources = sources;
    recovery.unrecovered.extend(lost);
    match note {
        Some(n) => Err(format!("surface recreation failed: {n}")),
        None => Ok(()),
    }
}

/// Longest blocking wait, per wait, after a forced `Device::destroy` for the
/// queue to drain. wgpu queues the device-lost callback from device
/// maintenance only once the destroyed device's queue is empty, so the
/// in-flight submissions must finish first. A wait (`submission_index: None`)
/// only covers the submissions registered when it started, so a presenter
/// thread's submit that raced the destroy can outlive it: the wait is
/// repeated, at most [`FORCED_LOSS_WAITS`] times.
const FORCED_LOSS_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Most [`FORCED_LOSS_WAIT`] waits after a forced `Device::destroy` while
/// the device-lost callback is still missing. Once the first wait returned,
/// every submit that passed wgpu's validity check before the destroy has
/// registered (a submit holds the device's submission-index lock until it
/// is tracked) and no new one can pass it, so the second wait's target
/// covers any straggler; the third is a margin.
const FORCED_LOSS_WAITS: u32 = 3;

/// Fallback non-blocking polls after the [`FORCED_LOSS_WAIT`] waits, should
/// the callback still be outstanding.
const FORCED_LOSS_POLLS: u32 = 64;

/// Destroys `ctx`'s device (the [`RenderConfig::force_device_loss`] hook,
/// and the #242 containment of a caught device-removal panic), then lets
/// wgpu deliver the device-lost callback: it waits for the submitted work,
/// at most [`FORCED_LOSS_WAIT`] per wait, repeating the wait while the
/// callback is still missing, at most [`FORCED_LOSS_WAITS`] times, then
/// polls without blocking at most [`FORCED_LOSS_POLLS`] times. Runs on the
/// render thread only. The loss itself is never flagged by hand: a forced
/// loss and a real one take the same callback path. Should the callback
/// still be missing, the render loop keeps polling and skips the frame
/// ([`frame_blocked`]).
fn force_device_loss(p: &Presenter, unpolled: bool) {
    let destroy = || {
        if unpolled {
            p.ctx().device().destroy();
        } else {
            force_device_loss_with(p.ctx(), wait_for_device);
        }
    };
    // Never race destruction against a secondary window's submission.
    // The caller holds no GPU lock, including after unwinding a frame.
    match p {
        Presenter::Table(_, surfaces) => surfaces.with_gpu_lock(destroy),
        Presenter::Debug(..) => destroy(),
    }
}

/// [`force_device_loss`] with the blocking wait as a parameter (the test
/// seam: production passes [`wait_for_device`]).
fn force_device_loss_with(
    ctx: &GpuContext,
    mut wait: impl FnMut(&wgpu::Device, std::time::Duration) -> Result<(), wgpu::PollError>,
) {
    ctx.device().destroy();
    // A timeout is not fatal: the next wait, the fallback polls below and
    // the render loop's per-iteration poll still deliver a late callback.
    for _ in 0..FORCED_LOSS_WAITS {
        if ctx.device_lost() {
            break;
        }
        let _ = wait(ctx.device(), FORCED_LOSS_WAIT);
    }
    for _ in 0..FORCED_LOSS_POLLS {
        if ctx.device_lost() {
            break;
        }
        let _ = ctx.device().poll(wgpu::PollType::Poll);
    }
}

/// Whether the render loop skips this iteration's frame (pure): a forced
/// loss is pending (the device was destroyed by [`force_device_loss`]) and
/// its device-lost callback has not been delivered (`device_lost` false).
/// The destroyed device must not encode work or create resources; the
/// loop's per-iteration poll delivers the late callback, and then the
/// detection step takes the presenter. Without a pending forced loss the
/// frame always runs.
fn frame_blocked(forced_loss_pending: bool, device_lost: bool) -> bool {
    forced_loss_pending && !device_lost
}

/// The panic text wgpu-core 30.0.1 produces when a removed device is used
/// at present or submit (`PendingWrites::activate` unwraps an `Err(Lost)`,
/// `src/device/queue.rs:495-505`), and the payload of
/// [`RenderConfig::INJECT_PANIC_DEVICE_REMOVED`] (#242).
const DEVICE_REMOVED_PANIC: &str = "called `Result::unwrap()` on an `Err` value: Lost";

/// The payload of [`RenderConfig::INJECT_PANIC_OTHER`] (#242).
const UNRELATED_PANIC: &str = "kilohertz test: unrelated panic";

/// The text of a panic payload: `panic!` with a literal gives a
/// `&'static str`, a formatted `panic!` or `unwrap` a `String`; any other
/// payload has no text.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> Option<&str> {
    payload
        .downcast_ref::<&'static str>()
        .copied()
        .or_else(|| payload.downcast_ref::<String>().map(String::as_str))
}

/// Whether a panic caught in the render thread's frame is a GPU device
/// removal (#242, pure): its text contains `Lost` (wgpu-core's
/// `Result::unwrap()` on `Err(Lost)`, [`DEVICE_REMOVED_PANIC`]), or the
/// presenter's device reported lost (`device_lost`, read after the unwind).
/// A device we destroyed ourselves can also panic before its callback
/// with an invalid buffer diagnostic. Unrelated panics still propagate
/// on a live device.
fn is_device_removal_panic(
    payload: &(dyn std::any::Any + Send),
    device_lost: bool,
    destroyed_by_us: bool,
) -> bool {
    destroyed_by_us || device_lost || panic_text(payload).is_some_and(|t| t.contains("Lost"))
}

/// Runs one render-loop frame (the work that can reach `Queue::submit` and
/// `Surface::present`) under `catch_unwind` (#242). The caller classifies a
/// caught panic with [`is_device_removal_panic`] and re-raises anything
/// else with `std::panic::resume_unwind`.
///
/// `AssertUnwindSafe` is sound here because, after a device-removal
/// unwind, nothing the frame touched is drawn on again: the presenter is
/// broken up by the device-loss step ([`break_presenter`]) and rebuilt;
/// the gpu lock (`lock_gpu`) ignores poisoning; an acquired but unpresented
/// `wgpu::SurfaceTexture` only releases its swap-chain reference while
/// unwinding (wgpu 30 `SurfaceTexture::drop`), and one that reached
/// `Queue::present` is already marked presented; the GPU timer's ring is
/// dropped with the dead presenter. The snapshot latch and the counters
/// are plain data, valid at any point.
fn guarded_frame<R>(frame: impl FnOnce() -> R) -> std::thread::Result<R> {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(frame))
}

/// The fault-injection seam ([`RenderConfig::inject_present_panic`], #242):
/// consumes the cell and panics as requested. A normal panic, so it takes
/// the same classification and containment as a real wgpu panic.
fn inject_frame_panic(cell: Option<&AtomicU8>) {
    let Some(cell) = cell else {
        return;
    };
    match cell.swap(RenderConfig::INJECT_PANIC_NONE, Ordering::AcqRel) {
        RenderConfig::INJECT_PANIC_DEVICE_REMOVED => panic!("{}", DEVICE_REMOVED_PANIC),
        RenderConfig::INJECT_PANIC_OTHER => panic!("{}", UNRELATED_PANIC),
        _ => {}
    }
}

/// What the render thread does with a contained device-removal panic.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum PanicOutcome {
    /// Handle it as a device loss (destroy, callback, rebuild).
    Contain,
    /// Too many in a row without a presented frame: stop presenting and set
    /// `gpu_error`.
    GiveUp,
}

/// The repeat guard for contained frame panics (#242, pure). The rebuild
/// budget ([`RebuildPolicy`]) resets after every successful rebuild, so a
/// rebuilt presenter that panics again on its first frame would loop
/// forever; this counts contained panics since the last frame that
/// presented and gives up after [`MAX_DEVICE_REBUILD_ATTEMPTS`] of them.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
struct FramePanicGuard {
    /// Contained panics since the last presented frame.
    since_present: u32,
}

impl FramePanicGuard {
    /// A device-removal panic was caught.
    fn caught(&mut self) -> PanicOutcome {
        self.since_present = self.since_present.saturating_add(1);
        if self.since_present > MAX_DEVICE_REBUILD_ATTEMPTS {
            PanicOutcome::GiveUp
        } else {
            PanicOutcome::Contain
        }
    }

    /// A frame presented at least one surface.
    fn presented(&mut self) {
        self.since_present = 0;
    }
}

/// The stderr line of a contained device-removal panic.
fn caught_panic_line(text: &str, outcome: PanicOutcome) -> String {
    match outcome {
        PanicOutcome::Contain => format!(
            "pin_app: GPU device removal panic caught in the render frame ({text}); \
             handled as a device loss"
        ),
        PanicOutcome::GiveUp => format!(
            "pin_app: GPU device removal panic caught in the render frame ({text}) \
             {} times without a presented frame, rendering disabled",
            MAX_DEVICE_REBUILD_ATTEMPTS + 1
        ),
    }
}

/// Breaks a presenter whose device is lost (or given up) into a
/// [`PendingRebuild`] (#133): the dead presenter first (renderers, timer,
/// presenter threads, which hand their surfaces back), then the dead
/// context; the instance and the surfaces it made stay. The profiler
/// writer comes back from the dead device's timer (#232). What the
/// presenter threads presented, read after they stopped, is banked into
/// `stats`' per-window counters (#313), so they never fall or reset.
fn break_presenter(
    p: Presenter,
    debug_hooks: &mut Option<DebugViewHooks>,
    present_profiler: &mut Option<PresentProfiler>,
    stats: &OrchestratorStats,
) -> PendingRebuild {
    if let Some(t) = debug_hooks.take().and_then(|mut h| h.take_gpu_timer()) {
        *present_profiler = Some(t.into_profiler());
    }
    let (ctx, recovery, kind) = match p {
        Presenter::Table(ctx, mut s) => {
            if let Some(t) = s.take_gpu_timer() {
                *present_profiler = Some(t.into_profiler());
            }
            (ctx, s.into_sources(), PresenterKind::Table)
        }
        Presenter::Debug(ctx, set) => (ctx, debug_set_recovery(set), PresenterKind::Debug),
    };
    stats.bank_presenter_threads(recovery.presenter_presented);
    let instance = ctx.instance().clone();
    let recreation = SurfaceRecreation::new(ctx.adapter_info().backend);
    drop(ctx);
    PendingRebuild {
        instance,
        recovery,
        recreation,
        kind,
    }
}

/// One rebuild attempt: a new context on `pending.instance` (same options
/// and features as the first build) and a new presenter of the lost one's
/// kind on the recovered surfaces: the table presenter with the carried
/// display and window state restored, or the debug view (#232) with its
/// minimised windows hidden again. After a loss on DX12 or Vulkan the first
/// attempt recreates every surface first ([`recreate_sources`], #239); a
/// window whose surface cannot be recreated, or whose presenter thread lost
/// it (a panic), fails this and every later attempt. On failure the
/// surfaces stay in `pending` for the next attempt.
fn rebuild_presenter(
    pending: &mut PendingRebuild,
    inputs: &GpuInputs,
    table: Option<&TableVisuals>,
    table_render: TableRenderOptions,
) -> Result<Presenter, String> {
    if let Some(note) = pending.recovery.unrecovered_note() {
        return Err(note);
    }
    if pending.recreation.due() {
        recreate_sources(&pending.instance, &mut pending.recovery)?;
        eprintln!(
            "pin_app: surface recreated for the rebuild ({:?})",
            pending.recreation.backend
        );
    }
    let Some(first) = pending.recovery.sources.first() else {
        return Err("no surface left to present to".to_owned());
    };
    let ctx = GpuContext::with_instance_features(
        pending.instance.clone(),
        &inputs.options,
        Some(&first.surface),
        inputs.wanted,
    )
    .map_err(|e| e.to_string())?;
    let visuals = match (pending.kind, table) {
        (PresenterKind::Debug, _) => return rebuild_debug_view(pending, inputs, ctx),
        (PresenterKind::Table, Some(v)) => v,
        (PresenterKind::Table, None) => return Err("no table to draw".to_owned()),
    };
    let sources = &pending.recovery.sources;
    let plans: Vec<(SurfaceRole, SurfacePlan)> = sources
        .iter()
        .zip(AppSurfaces::plan(&ctx, sources, inputs.surface_options))
        .map(|(s, p)| (s.role(), p))
        .collect();
    if choose_presenter(true, &plans) != PresenterKind::Table {
        return Err("the playfield surface offers no 8-bit format on the new device".to_owned());
    }
    let sources = std::mem::take(&mut pending.recovery.sources);
    match AppSurfaces::try_new(&ctx, sources, inputs.surface_options, visuals, table_render) {
        Ok(mut s) => {
            s.restore_state(&pending.recovery.state);
            Ok(Presenter::Table(ctx, Box::new(s)))
        }
        Err(e) => {
            let SurfaceRecovery {
                sources,
                unrecovered,
                ..
            } = e.recovery;
            pending.recovery.sources = sources;
            pending.recovery.unrecovered.extend(unrecovered);
            Err(e.message)
        }
    }
}

/// The debug-view half of [`rebuild_presenter`] (#232): a new
/// [`SurfaceSet`] on `ctx` from the recovered surfaces (handed back to
/// `pending` if it fails), with the carried minimised windows hidden.
fn rebuild_debug_view(
    pending: &mut PendingRebuild,
    inputs: &GpuInputs,
    ctx: GpuContext,
) -> Result<Presenter, String> {
    let sources = std::mem::take(&mut pending.recovery.sources);
    match SurfaceSet::try_new(&ctx, sources, inputs.surface_options) {
        Ok(mut set) => {
            for &window in &pending.recovery.state.minimized {
                set.handle_window_event(&WindowEvent {
                    timestamp_ns: 0,
                    window,
                    kind: WindowEventKind::Minimized,
                });
            }
            Ok(Presenter::Debug(ctx, set))
        }
        Err(e) => {
            let (err, sources, lost) = *e;
            pending.recovery.sources = sources;
            pending
                .recovery
                .unrecovered
                .extend(unrecovered_from_set(lost));
            Err(err.to_string())
        }
    }
}

/// Which presenter the render thread builds.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum PresenterKind {
    /// [`Presenter::Debug`].
    Debug,
    /// [`Presenter::Table`].
    Table,
}

/// The presenter for a table (`has_table`) whose surfaces got `plans`:
/// the table renderer whenever the playfield can be drawn directly
/// ([`table_set_accepted`]; a backglass / score surface that offers only
/// blocking present modes is presented by its own presenter thread, and one
/// without an 8-bit format is skipped; neither turns the cabinet into the
/// debug view), else the debug view.
fn choose_presenter(has_table: bool, plans: &[(SurfaceRole, SurfacePlan)]) -> PresenterKind {
    if has_table && table_set_accepted(plans) {
        PresenterKind::Table
    } else {
        PresenterKind::Debug
    }
}

/// Something that takes the sim's display commands (the table presenter).
trait DisplayCommandSink {
    fn apply_display_command(&mut self, cmd: DisplayCommand, now_ms: u64);
}

impl DisplayCommandSink for AppSurfaces {
    fn apply_display_command(&mut self, cmd: DisplayCommand, now_ms: u64) {
        AppSurfaces::apply_display_command(self, cmd, now_ms);
    }
}

impl DisplayCommandSink for super::present::DisplayMemory {
    fn apply_display_command(&mut self, cmd: DisplayCommand, now_ms: u64) {
        self.record(cmd, now_ms);
    }
}

/// Drains every pending display command into `sink` (the table presenter
/// whenever the table path was chosen); without one they are discarded
/// (the debug view has no displays). Returns the commands drained.
fn drain_display_commands<T: DisplayCommandSink>(
    rx: &mut HapticsConsumer<DisplayCommand>,
    mut sink: Option<&mut T>,
    now_ms: u64,
) -> usize {
    let mut n = 0;
    while let Some(cmd) = rx.pop() {
        if let Some(s) = sink.as_deref_mut() {
            s.apply_display_command(cmd, now_ms);
        }
        n += 1;
    }
    n
}

/// Builds the render thread's presenter on `ctx` (see [`choose_presenter`]).
fn build_presenter(
    ctx: GpuContext,
    surfaces: Vec<SurfaceSource>,
    surface_options: SurfaceOptions,
    table: Option<&TableVisuals>,
    table_render: TableRenderOptions,
) -> Result<Presenter, String> {
    let plans: Vec<(SurfaceRole, SurfacePlan)> = surfaces
        .iter()
        .zip(AppSurfaces::plan(&ctx, &surfaces, surface_options))
        .map(|(s, p)| (s.role(), p))
        .collect();
    match (table, choose_presenter(table.is_some(), &plans)) {
        (Some(visuals), PresenterKind::Table) => {
            AppSurfaces::new(&ctx, surfaces, surface_options, visuals, table_render)
                .map(|s| Presenter::Table(ctx, Box::new(s)))
        }
        (other, _) => {
            if other.is_some() {
                eprintln!(
                    "pin_app: the playfield surface offers no 8-bit format; drawing the debug \
                     view instead of the PBR table"
                );
            }
            SurfaceSet::new(&ctx, surfaces, surface_options)
                .map(|s| Presenter::Debug(ctx, s))
                .map_err(|e| e.to_string())
        }
    }
}

/// The GPU frame timer for the render thread's presenter on `ctx`, writing
/// to `profiler`, with one stderr line saying whether frames are timed.
/// Without timestamp queries on the device `profiler` comes back, kept for
/// a later device (a device-loss rebuild, #232).
fn start_gpu_timer(
    ctx: &GpuContext,
    profiler: PresentProfiler,
) -> Result<GpuFrameTimer, PresentProfiler> {
    let timer = GpuFrameTimer::try_new(ctx, profiler);
    match &timer {
        Ok(t) => eprintln!(
            "pin_app: gpu frame timing: timestamp queries (period {} ns)",
            t.period_ns()
        ),
        Err(_) => eprintln!(
            "pin_app: gpu frame timing: unavailable (no TIMESTAMP_QUERY on this device); the \
             profiler records no GPU frame time"
        ),
    }
    timer
}

/// The profiler hooks of a debug-view presenter (`set` on `ctx`, w8g-d):
/// a [`GpuFrameTimer`] writing to `profiler` (when given; with the same
/// `pin_app: gpu frame timing: ...` stderr line as the table presenter)
/// and, with `hud`, a [`HudOverlay`] for the playfield surface's draw
/// format. A playfield format the HUD cannot draw onto
/// ([`hud_format_supported`]), or no playfield surface, gets one stderr
/// note and no HUD; timing is unaffected. `None` when the hooks would do
/// nothing (no profiler, no usable HUD): the render thread then draws with
/// plain [`SurfaceSet::render`], so default frames are unchanged.
pub fn debug_view_hooks(
    ctx: &GpuContext,
    set: &SurfaceSet,
    profiler: Option<PresentProfiler>,
    hud: bool,
) -> Option<DebugViewHooks> {
    let (timer, overlay, _) = debug_view_parts(ctx, set, profiler, hud);
    let hooks = DebugViewHooks::new(timer, overlay);
    (!hooks.is_empty()).then_some(hooks)
}

/// The draw format of the debug view's playfield surface, if it has one.
fn debug_playfield_format(set: &SurfaceSet) -> Option<wgpu::TextureFormat> {
    set.choices()
        .position(|(_, role, _)| role == SurfaceRole::Playfield)
        .and_then(|i| set.formats().nth(i))
}

/// The parts [`debug_view_hooks`] builds: the timer (when `profiler` is
/// given and the device has timestamps), the HUD overlay (with `hud`, on a
/// supported playfield format) and the profiler when no timer took it.
fn debug_view_parts(
    ctx: &GpuContext,
    set: &SurfaceSet,
    profiler: Option<PresentProfiler>,
    hud: bool,
) -> (
    Option<GpuFrameTimer>,
    Option<HudOverlay>,
    Option<PresentProfiler>,
) {
    let (timer, spare) = match profiler.map(|p| start_gpu_timer(ctx, p)) {
        Some(Ok(t)) => (Some(t), None),
        Some(Err(p)) => (None, Some(p)),
        None => (None, None),
    };
    let overlay = if hud {
        match debug_playfield_format(set) {
            Some(f) if hud_format_supported(f, ctx.adapter().get_texture_format_features(f)) => {
                Some(HudOverlay::new(ctx.device(), f))
            }
            Some(f) => {
                eprintln!(
                    "pin_app: profiler HUD: the debug view's playfield format {f:?} cannot take \
                     the overlay; no HUD (GPU frame timing is unaffected)"
                );
                None
            }
            None => {
                eprintln!("pin_app: profiler HUD: the debug view has no playfield surface; no HUD");
                None
            }
        }
    } else {
        None
    };
    (timer, overlay, spare)
}

/// The render thread's debug-view hooks (#232, #313): [`debug_view_hooks`]
/// for the debug view `set` on `ctx`, a timer taking `profiler` (left in
/// place when the device has no timestamps) and, with `hud`, the HUD
/// overlay, in one [`DebugViewHooks`]; a device loss takes the timer back
/// with [`DebugViewHooks::take_gpu_timer`] ([`break_presenter`]). `None`
/// when they would do nothing.
fn render_debug_hooks(
    ctx: &GpuContext,
    set: &SurfaceSet,
    profiler: &mut Option<PresentProfiler>,
    hud: bool,
) -> Option<DebugViewHooks> {
    let (timer, overlay, spare) = debug_view_parts(ctx, set, profiler.take(), hud);
    *profiler = spare;
    let hooks = DebugViewHooks::new(timer, overlay);
    (!hooks.is_empty()).then_some(hooks)
}

/// Times the table presenter `s` on `ctx` with a timer taking `profiler`
/// (at start-up and after a device-loss rebuild, #232); without timestamp
/// queries on the device the profiler stays in `profiler`.
fn resume_table_timing(
    ctx: &GpuContext,
    s: &mut AppSurfaces,
    profiler: &mut Option<PresentProfiler>,
) {
    if let Some(pp) = profiler.take() {
        match start_gpu_timer(ctx, pp) {
            Ok(timer) => s.set_gpu_timer(timer),
            Err(pp) => *profiler = Some(pp),
        }
    }
}

/// The HUD's rate lines from the orchestrator's counters:
/// cumulative dropped ticks and the presented frames per second measured by
/// `fps` since its previous reading at `now_ns`.
fn hud_rates(fps: &mut FrameRateMeter, stats: &OrchestratorStats, now_ns: u64) -> HudRates {
    HudRates {
        dropped_ticks: stats.sim_dropped_ticks.load(Ordering::Relaxed),
        presented_fps_milli: fps.sample(now_ns, stats.render_frames.load(Ordering::Relaxed)),
    }
}

/// The render thread's HUD refresh: when `feed` refreshes (at most once per
/// [`HUD_REFRESH_NS`]), its profiler lines followed by the rate lines
/// ([`hud_rate_lines`]: presented fps, dropped ticks). `None`
/// without a feed or between refreshes (keep showing the previous lines).
fn refresh_hud(
    feed: Option<&mut HudFeed>,
    fps: &mut FrameRateMeter,
    stats: &OrchestratorStats,
) -> Option<Vec<String>> {
    let now = monotonic_now_ns();
    let mut lines = feed?.refresh(now)?;
    lines.extend(hud_rate_lines(&hud_rates(fps, stats, now)));
    Some(lines)
}

/// Frame pacing of the playfield on the render thread (KP-238,
/// [`RenderConfig::pacing`]).
#[derive(Clone, Debug)]
pub struct RenderPacing {
    /// The `[display_pacing]` settings at start; later changes arrive with
    /// the menu state ([`RenderConfig::menu`]).
    pub settings: crate::ui::DisplayPacingConfig,
    /// `--vrr` was given (ORed with the `vrr` setting).
    pub cli_vrr: bool,
    /// The session's FPS counter flag, shared with the main thread's FPS
    /// counter key (seeded from `show_fps`; a menu change of `show_fps`
    /// sets it).
    pub show_fps: Arc<AtomicBool>,
    /// The results the pacing line reports ([`pacing_line`](super::pacing_line)).
    pub share: Arc<super::present::PacingShare>,
}

impl RenderPacing {
    /// Pacing with `settings`, `--vrr` as `cli_vrr`, a new FPS counter
    /// flag seeded from `settings.show_fps` and a new share.
    #[must_use]
    pub fn new(settings: crate::ui::DisplayPacingConfig, cli_vrr: bool) -> RenderPacing {
        let show = settings.show_fps;
        RenderPacing {
            settings,
            cli_vrr,
            show_fps: Arc::new(AtomicBool::new(show)),
            share: Arc::new(super::present::PacingShare::new()),
        }
    }
}

/// The render thread's pacing state (KP-238): the applied present-mode
/// request, the limiter, the FPS counter and the pacing meter.
struct PacingState {
    cli_vrr: bool,
    /// The request whose present mode was last selected.
    requested: Option<(crate::ui::VsyncMode, bool)>,
    /// The settings applied last.
    settings: crate::ui::DisplayPacingConfig,
    note: Option<String>,
    limiter: super::present::FrameLimiter,
    show_fps: Arc<AtomicBool>,
    share: Arc<super::present::PacingShare>,
    fps: super::hud_fps::FpsHud,
    meter: super::present::PacingMeter,
    /// The debug view's FPS overlay (the table presenter holds its own).
    debug_fps: Option<super::hud_fps::FpsOverlay>,
}

impl PacingState {
    fn new(p: RenderPacing, start_ns: u64) -> PacingState {
        let limiter = super::present::FrameLimiter::new(p.settings.frame_limit_hz);
        p.share.set_limit_hz(limiter.limit_hz());
        PacingState {
            cli_vrr: p.cli_vrr,
            requested: None,
            settings: p.settings,
            note: None,
            limiter,
            show_fps: p.show_fps,
            share: p.share,
            fps: super::hud_fps::FpsHud::new(
                super::hud_fps::FPS_WINDOW_NS,
                super::hud_fps::FPS_REFRESH_NS,
            ),
            meter: super::present::PacingMeter::new(start_ns),
            debug_fps: None,
        }
    }

    /// Applies new settings (from the menu state): the limit, the FPS
    /// counter flag when `show_fps` changed, and the present mode.
    fn on_settings(
        &mut self,
        settings: &crate::ui::DisplayPacingConfig,
        presenter: Option<&mut Presenter>,
    ) {
        if self.settings == *settings {
            return;
        }
        if self.settings.frame_limit_hz != settings.frame_limit_hz {
            self.limiter.set_limit_hz(settings.frame_limit_hz);
            self.share.set_limit_hz(self.limiter.limit_hz());
        }
        if self.settings.show_fps != settings.show_fps {
            self.show_fps.store(settings.show_fps, Ordering::Release);
        }
        self.settings = settings.clone();
        if let Some(p) = presenter {
            self.apply_present_mode(p, false);
        }
    }

    /// Selects the playfield present mode for the current settings and
    /// re-configures the playfield when it differs; `force` re-applies to a
    /// new presenter. A fallback reason is printed once per change.
    fn apply_present_mode(&mut self, presenter: &mut Presenter, force: bool) {
        let request = (self.settings.vsync, self.settings.vrr || self.cli_vrr);
        let changed = self.requested != Some(request);
        if !changed && !force {
            return;
        }
        let offered = match presenter {
            Presenter::Table(_, s) => s.playfield_present_modes(),
            Presenter::Debug(_, set) => set.playfield_present_modes(),
        };
        let sel = super::present::select_playfield_present_mode(request.0, request.1, &offered);
        let result = match presenter {
            Presenter::Table(_, s) => s.set_playfield_present_mode(sel.mode),
            Presenter::Debug(_, set) => set
                .set_playfield_present_mode(sel.mode)
                .map_err(|e| e.to_string()),
        };
        if let Err(e) = result {
            eprintln!(
                "pin_app: pacing: playfield present mode {:?}: {e}",
                sel.mode
            );
        }
        if changed && let Some(reason) = &sel.fallback {
            eprintln!("pin_app: pacing: {reason}");
        }
        self.requested = Some(request);
        self.note = sel.fallback;
        self.publish_surface(presenter);
    }

    /// Records the playfield's configured mode and latency in the share.
    fn publish_surface(&self, presenter: &Presenter) {
        let now = match presenter {
            Presenter::Table(_, s) => s.playfield_present(),
            Presenter::Debug(_, set) => set
                .present_configs()
                .find(|(_, role, _, _)| *role == SurfaceRole::Playfield)
                .map(|(_, _, mode, latency)| (mode, latency)),
        };
        if let Some((mode, latency)) = now {
            self.share.set_surface(mode, latency);
        }
    }

    /// Builds the FPS overlay of a new presenter (table: inside its
    /// surfaces; debug view: kept here) for its playfield format.
    fn attach_overlay(&mut self, presenter: &mut Presenter) {
        let supported = |ctx: &GpuContext, f: wgpu::TextureFormat| {
            hud_format_supported(f, ctx.adapter().get_texture_format_features(f))
        };
        match presenter {
            Presenter::Table(ctx, s) => {
                if let Some(f) = s.playfield_format().filter(|f| supported(ctx, *f)) {
                    s.set_fps_overlay(super::hud_fps::FpsOverlay::new(ctx.device(), f));
                }
                self.debug_fps = None;
            }
            Presenter::Debug(ctx, set) => {
                self.debug_fps = debug_playfield_format(set)
                    .filter(|f| supported(ctx, *f))
                    .map(|f| super::hud_fps::FpsOverlay::new(ctx.device(), f));
            }
        }
    }

    /// A new presenter (start or rebuild): its overlay and present mode.
    fn on_presenter(&mut self, presenter: &mut Presenter) {
        self.attach_overlay(presenter);
        self.apply_present_mode(presenter, true);
    }

    /// Whether the counter is shown now.
    fn visible(&self) -> bool {
        self.show_fps.load(Ordering::Acquire)
    }

    /// Before a frame: the counter's visibility and (at most four times a
    /// second) its text.
    fn before_frame(&mut self, presenter: Option<&mut Presenter>, now_ns: u64) {
        let visible = self.visible();
        let text = if visible {
            self.fps.refresh(now_ns)
        } else {
            None
        };
        match presenter {
            Some(Presenter::Table(_, s)) => {
                s.set_fps_visible(visible);
                if let Some(t) = &text {
                    s.set_fps_text(t);
                }
            }
            Some(Presenter::Debug(..)) => {
                if let (Some(o), Some(t)) = (self.debug_fps.as_mut(), &text) {
                    o.set_text(t);
                }
            }
            None => {}
        }
    }

    /// The debug view's overlay to paint this frame (visible only).
    fn debug_overlay(&mut self) -> Option<&mut super::hud_fps::FpsOverlay> {
        if self.visible() {
            self.debug_fps.as_mut()
        } else {
            None
        }
    }

    /// After a frame whose playfield presented at `now_ns`: counts it and
    /// returns the limiter's wait before the next frame.
    fn presented(&mut self, now_ns: u64) -> super::present::FrameWait {
        self.fps.record_frame(now_ns);
        self.meter.presented(now_ns);
        self.share.set_counts(&self.meter);
        self.limiter.next_wait(now_ns)
    }
}

/// Holds the render thread for the limiter's `wait` (KP-238): an OS sleep,
/// then at most [`MAX_SPIN_NS`](super::MAX_SPIN_NS) of spin; returns early
/// on shutdown.
fn hold_render_frame(wait: super::present::FrameWait, shutdown: &AtomicBool) {
    super::present::hold_frame(
        wait,
        &|| shutdown.load(Ordering::Acquire),
        &mut monotonic_now_ns,
        &mut std::thread::sleep,
    );
}

fn render_thread(
    cfg: RenderConfig,
    reader: TripleReader<FrameStateSnapshot>,
    shutdown: &AtomicBool,
    stats: &OrchestratorStats,
    spawned: Instant,
) {
    let RenderConfig {
        gpu,
        mut window_events,
        camera,
        close_policy,
        idle_period,
        table_lines,
        flippers,
        table,
        table_render,
        mut displays,
        mut present_profiler,
        hud,
        mut latency_trace,
        menu,
        camera_select,
        force_device_loss: force_loss,
        #[cfg(feature = "gpu-tests")]
        force_loss_unpolled,
        inject_present_panic,
        pacing,
    } = cfg;
    let mut camera_select = camera_select.map(CameraSelection::new);
    // The HUD is drawn by the playfield's table renderer (or, in the debug
    // view, by `DebugViewHooks`), only when a reader is configured
    // (`--profiler-hud`): default frames are unchanged.
    let table_render = TableRenderOptions {
        profiler_hud: table_render.profiler_hud || hud.is_some(),
        ..table_render
    };
    let mut hud = hud.map(|r| HudFeed::new(r, HUD_REFRESH_NS));
    // Presented fps between HUD refreshes.
    let mut fps = FrameRateMeter::new();
    // The debug view's profiler hooks (`None`: plain `SurfaceSet::render`).
    let mut debug_hooks: Option<DebugViewHooks> = None;
    // GPU setup on this thread (the device lives here). Without surfaces
    // there is nothing to present, so no adapter is requested.
    // The rebuild after a device loss reuses these (#133).
    let mut inputs = None;
    let mut presenter = match gpu {
        Some(g) if !g.surfaces.is_empty() => {
            let gi = GpuInputs {
                options: g.options,
                surface_options: g.surface_options,
                // Ray-query reflections stay off in the app.
                wanted: wgpu::Features::empty(),
            };
            inputs = Some(gi);
            let ctx = GpuContext::with_instance_features(
                g.instance,
                &gi.options,
                Some(&g.surfaces[0].surface),
                gi.wanted,
            );
            let made = ctx.map_err(|e| e.to_string()).and_then(|ctx| {
                build_presenter(
                    ctx,
                    g.surfaces,
                    g.surface_options,
                    table.as_deref(),
                    table_render,
                )
            });
            match made {
                Ok(mut p) => {
                    // GPU frame timing and the HUD for either presenter: the
                    // table presenter times itself and draws the HUD in its
                    // renderers; the debug view gets both through hooks.
                    match &mut p {
                        Presenter::Table(ctx, s) => {
                            resume_table_timing(ctx, s, &mut present_profiler);
                        }
                        Presenter::Debug(ctx, set) => {
                            debug_hooks =
                                render_debug_hooks(ctx, set, &mut present_profiler, hud.is_some());
                        }
                    }
                    p.report_quality_adapter(menu.as_ref());
                    let info = p.ctx().adapter_info();
                    match &p {
                        Presenter::Debug(_, set) => eprintln!(
                            "pin_app: render on {} ({:?}); debug view; present modes {:?}",
                            info.name,
                            info.backend,
                            set.choices().collect::<Vec<_>>()
                        ),
                        Presenter::Table(_, s) => {
                            let (drawn, threaded, skipped) = s.plan_counts();
                            eprintln!(
                                "pin_app: render on {} ({:?}); PBR table on {} surface(s): \
                                 {drawn} direct / {threaded} presenter-thread / {skipped} skipped",
                                info.name,
                                info.backend,
                                s.len()
                            );
                        }
                    }
                    stats
                        .gpu_ready_ms
                        .store(ms_since(spawned), Ordering::Relaxed);
                    stats.gpu_ready.store(true, Ordering::Relaxed);
                    Some(p)
                }
                Err(e) => {
                    eprintln!("pin_app: GPU setup failed, rendering disabled: {e}");
                    stats.gpu_error.store(true, Ordering::Relaxed);
                    None
                }
            }
        }
        _ => None,
    };
    // The menu overlay: the table presenter paints it in its playfield
    // slot; the debug view through `MenuDebugHooks`.
    let mut debug_menu = None;
    if menu.is_some() {
        match presenter.as_mut() {
            Some(Presenter::Table(ctx, s)) => {
                if let Some(mut o) = with_pause(
                    crate::ui::menu_overlay_for(ctx, s.playfield_format()),
                    menu.as_ref(),
                ) {
                    o.attach_table(table.clone());
                    s.set_menu_overlay(o);
                }
            }
            Some(Presenter::Debug(ctx, set)) => {
                debug_menu = with_pause(
                    crate::ui::menu_overlay_for(ctx, debug_playfield_format(set)),
                    menu.as_ref(),
                );
            }
            None => {}
        }
    }
    // Frame pacing (KP-238): the playfield's present mode, the FPS counter
    // overlay, the limiter and the pacing meter, from the start of rendering.
    let mut pacing = pacing.map(|p| PacingState::new(p, monotonic_now_ns()));
    if let (Some(pc), Some(p)) = (pacing.as_mut(), presenter.as_mut()) {
        pc.on_presenter(p);
    }
    let mut lines = DebugLines::new(4096 + table_lines.len() + flippers.len());
    // The snapshot latch (#149): read early at the top of each
    // iteration, then late by the table presenter just before it encodes
    // the playfield (after its acquire returned, and no earlier than
    // `LATE_LATCH_MIN_LAG` after the previous playfield present; the render
    // thread sleeps the rest). Only the triple-buffer reader is touched:
    // the sim thread is never blocked (R4).
    let mut latch =
        super::present::SnapshotLatch::new(reader).with_min_lag(super::present::LATE_LATCH_MIN_LAG);
    // Device-loss recovery (#133).
    let mut rebuild = RebuildPolicy::default();
    let mut pending: Option<PendingRebuild> = None;
    // The menu state last shown, for a rebuilt menu overlay.
    let mut last_menu: Option<crate::ui::MenuState> = None;
    // A forced loss whose device-lost callback is not yet delivered (#239).
    let mut forced_loss_pending = false;
    // Contained device-removal panics (#242): the repeat guard, and the
    // panic text for the next detected loss's line.
    let mut panic_guard = FramePanicGuard::default();
    let mut panic_loss: Option<String> = None;
    let inject = inject_present_panic.as_deref();
    while !shutdown.load(Ordering::Acquire) {
        // Destroy without polling only in the deterministic callback-delay
        // test. Some backends report loss synchronously during destroy.
        let defer_callback = if let (Some(flag), Some(p)) =
            (force_loss.as_ref(), presenter.as_ref())
            && flag.swap(false, Ordering::AcqRel)
        {
            #[cfg(feature = "gpu-tests")]
            let defer = force_loss_unpolled.is_some();
            #[cfg(not(feature = "gpu-tests"))]
            let defer = false;
            force_device_loss(p, defer);
            forced_loss_pending = true;
            defer
        } else {
            false
        };
        if forced_loss_pending
            && !defer_callback
            && let Some(p) = presenter.as_ref()
            && !p.ctx().device_lost()
        {
            let _ = p.ctx().device().poll(wgpu::PollType::Poll);
        }
        // One observation controls both the gate and detection. Re-reading
        // after detection could unblock the old device if the callback
        // arrived between those two reads (#405). Gate *before* window
        // events and menu changes, which can also create GPU resources.
        let lost = !defer_callback && presenter.as_ref().is_some_and(|p| p.ctx().device_lost());
        if frame_blocked(forced_loss_pending, lost) {
            #[cfg(feature = "gpu-tests")]
            if defer_callback && let Some(held) = &force_loss_unpolled {
                held.fetch_add(1, Ordering::Release);
            }
            stats.render_iterations.fetch_add(1, Ordering::Relaxed);
            std::thread::park_timeout(idle_period);
            continue;
        }
        if lost && let Some(p) = presenter.take() {
            forced_loss_pending = false;
            let reason = p.ctx().device_lost_reason().unwrap_or_default();
            if rebuild.lost() {
                stats.device_losses.fetch_add(1, Ordering::Relaxed);
            }
            match panic_loss.take() {
                // A loss reached through a contained frame panic (#242).
                Some(text) => eprintln!(
                    "{}",
                    device_lost_line(&format!(
                        "{reason}; from a caught render-frame panic: {text}"
                    ))
                ),
                None => eprintln!("{}", device_lost_line(&reason)),
            }
            debug_menu = None;
            pending = Some(break_presenter(
                p,
                &mut debug_hooks,
                &mut present_profiler,
                stats,
            ));
        }
        // One rebuild attempt per iteration.
        if let (Some(n), Some(p), Some(gi)) =
            (rebuild.next_attempt(), pending.as_mut(), inputs.as_ref())
        {
            let made = rebuild_presenter(p, gi, table.as_deref(), table_render);
            let result = made.as_ref().map(|_| ()).map_err(Clone::clone);
            eprintln!("{}", rebuild_attempt_line(n, &result));
            match (rebuild.record(made.is_ok()), made) {
                (AttemptOutcome::Rebuilt, Ok(mut np)) => {
                    np.report_quality_adapter(menu.as_ref());
                    pending = None;
                    match &mut np {
                        Presenter::Table(ctx, s) => {
                            if menu.is_some()
                                && let Some(mut o) = with_pause(
                                    crate::ui::menu_overlay_for(ctx, s.playfield_format()),
                                    menu.as_ref(),
                                )
                            {
                                o.attach_table(table.clone());
                                s.set_menu_overlay(o);
                            }
                            if let Some(state) = last_menu.clone() {
                                if let Some(v) = table.as_deref() {
                                    s.apply_quality(
                                        ctx,
                                        v,
                                        table_render,
                                        state.config().render_quality,
                                    );
                                }
                                s.set_menu_state(state);
                            }
                            resume_table_timing(ctx, s, &mut present_profiler);
                        }
                        Presenter::Debug(ctx, set) => {
                            debug_hooks =
                                render_debug_hooks(ctx, set, &mut present_profiler, hud.is_some());
                            if menu.is_some() {
                                debug_menu = with_pause(
                                    crate::ui::menu_overlay_for(ctx, debug_playfield_format(set)),
                                    menu.as_ref(),
                                );
                                if let (Some(m), Some(state)) =
                                    (debug_menu.as_mut(), last_menu.clone())
                                {
                                    m.set_state(state);
                                }
                            }
                        }
                    }
                    if let Some(pc) = pacing.as_mut() {
                        pc.on_presenter(&mut np);
                    }
                    stats.device_rebuilds.fetch_add(1, Ordering::Relaxed);
                    presenter = Some(np);
                }
                (AttemptOutcome::GiveUp, _) => {
                    eprintln!(
                        "pin_app: GPU rebuild failed {MAX_DEVICE_REBUILD_ATTEMPTS} times, \
                         rendering disabled"
                    );
                    stats.gpu_error.store(true, Ordering::Relaxed);
                    // The surfaces and window guards stay in `pending`
                    // until the thread ends (dropped after the presenter,
                    // as at a normal shutdown).
                }
                _ => {}
            }
        }
        if let Some(rx) = window_events.as_mut() {
            while let Some(ev) = rx.pop() {
                record_close(&ev, close_policy, stats);
                match presenter.as_mut() {
                    Some(Presenter::Debug(_, set)) => set.handle_window_event(&ev),
                    Some(Presenter::Table(_, s)) => s.handle_window_event(&ev),
                    None => {
                        if let Some(p) = pending.as_mut() {
                            p.recovery.handle_window_event(&ev);
                        }
                    }
                }
            }
        }
        // The early latch. Display commands are drained up to its tick,
        // which is never later than the snapshot the frame draws (the late
        // latch reads the same or a newer snapshot), so a command never
        // reaches a frame before the state it accompanies.
        let last_tick = latch.latch().tick;
        record_latch(stats, &mut latch);
        if let Some(rx) = displays.as_mut() {
            match (presenter.as_mut(), pending.as_mut()) {
                (Some(Presenter::Table(_, s)), _) => {
                    drain_display_commands(rx, Some(s.as_mut()), last_tick);
                }
                // While a rebuild is pending, the commands are remembered
                // for the rebuilt presenter.
                (None, Some(p)) => {
                    drain_display_commands(rx, Some(&mut p.recovery.state.displays), last_tick);
                }
                _ => {
                    drain_display_commands::<AppSurfaces>(rx, None, last_tick);
                }
            }
        }
        if let Some(mut state) = menu.as_ref().and_then(crate::ui::MenuShare::take) {
            if let Some(pc) = pacing.as_mut() {
                pc.on_settings(&state.config().display_pacing, presenter.as_mut());
                state.set_pacing_note(pc.note.clone());
            }
            if inputs.is_some() {
                // Kept for a menu overlay rebuilt after a device loss.
                last_menu = Some(state.clone());
            }
            match presenter.as_mut() {
                Some(Presenter::Table(ctx, s)) => {
                    if let Some(v) = table.as_deref() {
                        s.apply_quality(ctx, v, table_render, state.config().render_quality);
                    }
                    s.set_menu_state(state);
                }
                _ => {
                    if let Some(m) = debug_menu.as_mut() {
                        m.set_state(state);
                    }
                }
            }
        }
        // The camera selection (#101): the playfield of the table presenter
        // only; the debug view keeps its camera.
        if let Some(sel) = camera_select.as_mut() {
            let surfaces = match presenter.as_mut() {
                Some(Presenter::Table(_, s)) => Some(s.as_mut()),
                _ => None,
            };
            apply_camera_selection(sel, table.as_deref(), surfaces);
        }
        if let Some(pc) = pacing.as_mut() {
            pc.before_frame(presenter.as_mut(), monotonic_now_ns());
        }
        let fps_overlay = pacing.as_mut().and_then(PacingState::debug_overlay);
        // The frame, under the unwind guard (#242): wgpu-core 30.0.1 panics
        // (`Result::unwrap()` on `Err(Lost)`) when a removed device is used
        // at `Surface::present` or `Queue::submit`. Such a panic is handled
        // as a device loss; any other panic is re-raised and still ends the
        // render thread.
        let frame = guarded_frame(|| {
            let mut paced = false;
            let mut presented = false;
            match presenter.as_mut() {
                Some(Presenter::Debug(_, set)) => {
                    lines.clear();
                    for l in &table_lines {
                        lines.push(*l);
                    }
                    let snap = latch.drawn();
                    for st in snap.flippers() {
                        if let Some(f) = flippers.get(usize::from(st.id.0)) {
                            lines.push(f.line(st.angle_rad, FLIPPER_LINE_COLOR));
                        }
                    }
                    snapshot_lines(snap, &default_ball_radius, &mut lines);
                    let open_menu = debug_menu.as_mut().filter(|m| m.is_open());
                    // With a trace, the clock is read inside the playfield
                    // present hook of `SurfaceSet::render_with_present_hook`:
                    // immediately after the playfield `queue.present` returned
                    // (for a presenter-thread playfield, right after the
                    // hand-off), before a suboptimal surface is reconfigured and
                    // before the other surfaces are drawn (present
                    // time), as on the table path. Without a trace the hook
                    // reads no clock.
                    let mut stamp = None;
                    let trace = latency_trace.as_ref();
                    let mut on_present = || {
                        if let Some(t) = trace {
                            t.stamp_playfield(
                                &mut stamp,
                                pin_render::gpu::SurfaceStatus::Presented,
                            );
                        }
                    };
                    // Fault injection (#242): just before the playfield present
                    // path, inside the unwind guard.
                    inject_frame_panic(inject);
                    if let Some(h) = debug_hooks.as_mut()
                        && let Some(text) = refresh_hud(hud.as_mut(), &mut fps, stats)
                    {
                        h.set_hud_lines(&text);
                    }
                    let base = debug_hooks
                        .as_mut()
                        .map(|h| h as &mut dyn pin_render::gpu::SurfaceFrameHooks);
                    // The FPS counter (KP-238) paints after the profiler
                    // hooks and before the menu.
                    let mut fps_hooks;
                    let inner = match fps_overlay {
                        Some(o) => {
                            fps_hooks = super::hud_fps::FpsDebugHooks::new(base, o);
                            Some(&mut fps_hooks as &mut dyn pin_render::gpu::SurfaceFrameHooks)
                        }
                        None => base,
                    };
                    let st = match (inner, open_menu) {
                        (inner, Some(m)) => set.render_with_present_hook(
                            &lines,
                            &camera,
                            &mut crate::ui::MenuDebugHooks::new(inner, m),
                            &mut on_present,
                        ),
                        (Some(h), None) => {
                            set.render_with_present_hook(&lines, &camera, h, &mut on_present)
                        }
                        // No profiler, no HUD, no FPS counter, no open
                        // menu: the default frames (`SurfaceSet::render`'s),
                        // unchanged.
                        (None, None) => set.render_with_present_hook(
                            &lines,
                            &camera,
                            &mut pin_render::gpu::NoFrameHooks,
                            &mut on_present,
                        ),
                    };
                    paced = set.frame_paced(&st);
                    if let Some(t) = latency_trace.as_mut() {
                        // A trace frame only when the playfield presented (then
                        // the hook stamped it; the fallback read is unused). The
                        // debug presenter is used when no table is loaded or the
                        // table presenter cannot use the playfield;
                        // --debug-overlay does not select it.
                        let present_ns = stamp.unwrap_or_else(|| t.now_ns());
                        t.presented_at(paced, latch.drawn(), present_ns);
                    }
                    stats.record_statuses(&st, spawned);
                    stats.record_direct_presents(count_direct_presents(
                        set.choices()
                            .map(|(_, role, c)| (!c.needs_presenter_thread()).then_some(role)),
                        &st,
                    ));
                    presented = st.contains(&pin_render::gpu::SurfaceStatus::Presented);
                }
                Some(Presenter::Table(ctx, s)) => {
                    if let Some(lines) = refresh_hud(hud.as_mut(), &mut fps, stats) {
                        s.set_hud_lines(&lines);
                    }
                    // With a trace, the clock is read immediately after the
                    // playfield slot's queue.present returned, before a
                    // suboptimal surface is reconfigured and before the
                    // backglass and score slots are drawn (present
                    // time).
                    let mut stamp = None;
                    // The late latch: the playfield re-reads the snapshot just
                    // before it encodes (#149); `latch.drawn()` is then the
                    // snapshot the presented playfield drew.
                    // Fault injection (#242): just before the playfield present
                    // path, inside the unwind guard.
                    inject_frame_panic(inject);
                    let st = match latency_trace.as_ref() {
                        Some(t) => {
                            s.render_latched_with_probes(Some(ctx), &mut latch, &mut |status| {
                                t.stamp_playfield(&mut stamp, status);
                            })
                        }
                        None => s.render_latched_with_probes(Some(ctx), &mut latch, &mut |_| {}),
                    };
                    record_latch(stats, &mut latch);
                    paced = s.frame_paced(&st);
                    if let Some(t) = latency_trace.as_mut() {
                        // A trace frame only when the playfield presented (then
                        // the hook stamped it; the fallback read is unused).
                        let present_ns = stamp.unwrap_or_else(|| t.now_ns());
                        t.presented_at(paced, latch.drawn(), present_ns);
                    }
                    stats.record_statuses(&st, spawned);
                    stats.record_direct_presents(s.direct_presented(&st));
                    presented = st.contains(&pin_render::gpu::SurfaceStatus::Presented);
                }
                None => {}
            }
            (paced, presented)
        });
        let paced = match frame {
            Ok((paced, presented)) => {
                if presented {
                    panic_guard.presented();
                }
                paced
            }
            Err(payload) => {
                let lost = presenter.as_ref().is_some_and(|p| p.ctx().device_lost());
                if !is_device_removal_panic(&*payload, lost, forced_loss_pending) {
                    std::panic::resume_unwind(payload);
                }
                let text = panic_text(&*payload).unwrap_or("non-string panic payload");
                let outcome = panic_guard.caught();
                eprintln!("{}", caught_panic_line(text, outcome));
                match outcome {
                    PanicOutcome::Contain => {
                        // The loss reaches the detection step above only
                        // through the device-lost callback (#133, #239):
                        // destroy, bounded wait, then per-iteration polls.
                        if let Some(p) = presenter.as_ref() {
                            if !p.ctx().device_lost() {
                                force_device_loss(p, false);
                            }
                            forced_loss_pending = true;
                            panic_loss = Some(text.to_owned());
                        }
                    }
                    PanicOutcome::GiveUp => {
                        stats.gpu_error.store(true, Ordering::Relaxed);
                        rebuild.give_up();
                        if let Some(p) = presenter.take() {
                            debug_menu = None;
                            // Surfaces and window guards stay until the
                            // thread ends, as after a failed rebuild.
                            pending = Some(break_presenter(
                                p,
                                &mut debug_hooks,
                                &mut present_profiler,
                                stats,
                            ));
                        }
                        forced_loss_pending = false;
                    }
                }
                false
            }
        };
        // The presenter threads' presents (#313): every iteration, also
        // while the render thread draws nothing, without allocating.
        if let Some(p) = presenter.as_ref() {
            stats.record_presenter_threads(p.presenter_presented());
        }
        stats.render_iterations.fetch_add(1, Ordering::Relaxed);
        // The frame-rate limit (KP-238): after a presented playfield frame,
        // hold the next frame's start (where it latches the freshest
        // snapshot) until its deadline. Off: no wait, as before.
        if paced && let Some(pc) = pacing.as_mut() {
            let wait = pc.presented(monotonic_now_ns());
            hold_render_frame(wait, shutdown);
        }
        if !paced {
            std::thread::park_timeout(idle_period);
        }
    }
    // The loop stopped (a table swap or shutdown): a close request still
    // queued in the window ring is recorded too, so once the main thread has
    // joined this thread, `close_requested` reflects every close it pushed
    // before stopping it, whatever this loop had popped (gate 163 round 9,
    // review thread 4703749444). The other events are moot: the surfaces go
    // now.
    if let Some(rx) = window_events.as_mut() {
        while let Some(ev) = rx.pop() {
            record_close(&ev, close_policy, stats);
        }
    }
    // Surfaces drop here, on the render thread, before the main thread
    // destroys the windows (it joins this thread first).
    if let Some(p) = presenter {
        retire_presenter(p);
    }
    drop(pending);
}

/// Drops a presenter at shutdown (#312). A table presenter is first
/// dissolved with [`AppSurfaces::into_sources`], which stops and joins
/// every presenter thread (bounded, `PRESENTER_JOIN_TIMEOUT`) while its
/// surfaces are moved out, not dropped; the surfaces then drop after the
/// context, each before its window guard (`SurfaceSource` field order).
/// Dropping a configured surface waits for the whole device to go idle
/// (`vkDeviceWaitIdle` on Vulkan), which must not overlap a presenter
/// thread's submit or present on the same queue; a plain drop would drop
/// the playfield's surface (slot 0) before the later slots' threads were
/// joined. The context drops before the surfaces, as with a plain drop.
fn retire_presenter(p: Presenter) {
    match p {
        Presenter::Table(ctx, s) => {
            let recovery = s.into_sources();
            drop(ctx);
            drop(recovery);
        }
        p @ Presenter::Debug(..) => drop(p),
    }
}

/// Records a window `CloseRequested` that `policy` accepts
/// ([`ClosePolicy::quits`]) in `stats` (the one place the close policy is
/// applied).
fn record_close(ev: &WindowEvent, policy: ClosePolicy, stats: &OrchestratorStats) {
    if ev.kind == WindowEventKind::CloseRequested && policy.quits(ev.window) {
        stats.close_requested.store(true, Ordering::Relaxed);
    }
}

/// Publishes the render latch's accounting (#149): the drawn snapshot's
/// tick as `render_last_tick` and the non-monotonic latches counted since
/// the last call into `render_non_monotonic`.
fn record_latch<S: super::present::SnapshotSource + ?Sized>(
    stats: &OrchestratorStats,
    latch: &mut super::present::SnapshotLatch<S>,
) {
    let n = latch.take_non_monotonic();
    if n > 0 {
        stats.render_non_monotonic.fetch_add(n, Ordering::Relaxed);
    }
    stats
        .render_last_tick
        .store(latch.last_tick(), Ordering::Relaxed);
}

#[cfg(test)]
mod tests {
    use super::*;
    use pin_render::gpu::SurfaceStatus as S;
    use pin_render::gpu::wgpu::PresentMode;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn run_limits_parse_the_flags() {
        assert_eq!(RunLimits::from_args(&[]).unwrap(), RunLimits::default());
        let l = RunLimits::from_args(&args(&[
            "--table",
            "t",
            "--run-frames",
            "3",
            "--run-ticks",
            "100",
            "--run-ms",
            "120000",
        ]))
        .unwrap();
        assert_eq!(
            l,
            RunLimits {
                frames: Some(3),
                ticks: Some(100),
                cap: Some(Duration::from_millis(120_000)),
            }
        );
        assert!(l.has_conditions());
        let l = RunLimits::from_args(&args(&["--run-ms", "5"])).unwrap();
        assert!(!l.has_conditions());
        for bad in [
            &["--run-frames", "x"][..],
            &["--run-ticks", "x"],
            &["--run-ms", "x"],
            &["--run-frames"],
            &["--run-ticks", "-1"],
        ] {
            let e = RunLimits::from_args(&args(bad)).unwrap_err();
            assert!(e.starts_with(bad[0]), "{bad:?}: {e}");
        }
    }

    /// KP-223 fix: every run with `--run-frames`, `--run-ticks` or
    /// `--run-ms` is bounded (focus loss never pauses it); a plain run is
    /// not.
    #[test]
    fn bounded_runs_are_the_scripted_ones() {
        assert!(!RunLimits::default().is_bounded());
        for flags in [
            &["--run-frames", "3"][..],
            &["--run-ticks", "200"],
            &["--run-ms", "600000"],
        ] {
            assert!(
                RunLimits::from_args(&args(flags)).unwrap().is_bounded(),
                "{flags:?}"
            );
        }
    }

    fn stats(frames: u64, ticks: u64) -> StatsSnapshot {
        StatsSnapshot {
            render_frames: frames,
            sim_ticks: ticks,
            ..StatsSnapshot::default()
        }
    }

    #[test]
    fn run_condition_needs_every_given_condition() {
        let both = RunLimits {
            frames: Some(3),
            ticks: Some(100),
            cap: Some(Duration::from_secs(120)),
        };
        assert!(!both.conditions_met(&stats(2, 1000)));
        assert!(!both.conditions_met(&stats(30, 99)));
        assert!(both.conditions_met(&stats(3, 100)));
        let frames = RunLimits {
            frames: Some(1),
            ..RunLimits::default()
        };
        assert!(!frames.conditions_met(&stats(0, 10_000)));
        assert!(frames.conditions_met(&stats(1, 0)));
        let ticks = RunLimits {
            ticks: Some(600),
            ..RunLimits::default()
        };
        assert!(ticks.conditions_met(&stats(0, 600)));
        assert!(!ticks.conditions_met(&stats(9, 599)));
        // No condition: never "met" (only the cap or a quit ends the run).
        assert!(!RunLimits::default().conditions_met(&stats(u64::MAX, u64::MAX)));
    }

    #[test]
    fn run_check_distinguishes_met_cap_and_plain_duration() {
        let s = Duration::from_millis;
        let l = RunLimits {
            frames: Some(3),
            ticks: Some(100),
            cap: Some(s(1000)),
        };
        assert_eq!(l.check(&stats(0, 0), s(999)), None);
        assert_eq!(l.check(&stats(3, 100), s(0)), Some(RunExit::ConditionMet));
        // Met conditions win over an elapsed cap.
        assert_eq!(
            l.check(&stats(3, 100), s(5000)),
            Some(RunExit::ConditionMet)
        );
        assert_eq!(l.check(&stats(2, 100), s(1000)), Some(RunExit::CapReached));
        let plain = RunLimits {
            cap: Some(s(50)),
            ..RunLimits::default()
        };
        assert_eq!(plain.check(&stats(0, 0), s(49)), None);
        assert_eq!(plain.check(&stats(0, 0), s(50)), Some(RunExit::Elapsed));
        // Conditions without a cap: run until they hold.
        let uncapped = RunLimits {
            ticks: Some(10),
            ..RunLimits::default()
        };
        assert_eq!(uncapped.check(&stats(0, 9), s(u64::MAX)), None);
        assert_eq!(
            uncapped.check(&stats(0, 10), s(0)),
            Some(RunExit::ConditionMet)
        );
    }

    #[test]
    fn render_diagnostics_line() {
        let s = StatsSnapshot::default();
        assert_eq!(
            s.render_diagnostics(),
            "pin_app: render: gpu ready after - ms, first frame after - ms, 0 iterations, \
             0 presented / 0 occluded / 0 skipped / 0 hidden"
        );
        let s = StatsSnapshot {
            gpu_ready_ms: Some(812),
            first_frame_ms: Some(0),
            render_iterations: 42,
            render_presented: 7,
            render_occluded: 3,
            render_skipped: 2,
            render_hidden: 1,
            ..StatsSnapshot::default()
        };
        assert_eq!(
            s.render_diagnostics(),
            "pin_app: render: gpu ready after 812 ms, first frame after 0 ms, 42 iterations, \
             7 presented / 3 occluded / 2 skipped / 1 hidden"
        );
    }

    #[test]
    fn statuses_are_counted_per_surface_and_frames_once_per_iteration() {
        let st = OrchestratorStats::default();
        let spawned = Instant::now();
        assert_eq!(st.snapshot().first_frame_ms, None);
        assert_eq!(st.snapshot().gpu_ready_ms, None);
        st.record_statuses(&[S::Occluded, S::Hidden], spawned);
        st.record_statuses(&[S::Skipped, S::Unchanged, S::Busy], spawned);
        assert_eq!(st.snapshot().render_frames, 0);
        assert_eq!(st.snapshot().first_frame_ms, None);
        st.record_statuses(&[S::Presented, S::Presented, S::Occluded], spawned);
        st.record_statuses(&[S::Presented], spawned);
        let s = st.snapshot();
        assert_eq!(s.render_frames, 2);
        assert_eq!(s.render_presented, 3);
        assert_eq!(s.render_occluded, 2);
        assert_eq!(s.render_skipped, 1);
        assert_eq!(s.render_hidden, 1);
        assert!(s.first_frame_ms.is_some());
    }

    #[derive(Default)]
    struct Recorder(Vec<(DisplayCommand, u64)>);

    impl DisplayCommandSink for Recorder {
        fn apply_display_command(&mut self, cmd: DisplayCommand, now_ms: u64) {
            self.0.push((cmd, now_ms));
        }
    }

    /// PR #21 review (threads.rs:621): a Fifo-only score window keeps the
    /// table presenter, and the display commands reach it.
    #[test]
    fn a_fifo_only_score_surface_keeps_the_table_and_its_display_commands() {
        let opts = SurfaceOptions::default();
        let formats = [wgpu::TextureFormat::Bgra8UnormSrgb];
        let plans = [
            (
                SurfaceRole::Playfield,
                super::super::present::plan_surface(
                    SurfaceRole::Playfield,
                    &formats,
                    &[PresentMode::Fifo, PresentMode::Mailbox],
                    opts,
                ),
            ),
            (
                SurfaceRole::Score,
                super::super::present::plan_surface(
                    SurfaceRole::Score,
                    &formats,
                    &[PresentMode::Fifo],
                    opts,
                ),
            ),
        ];
        assert_eq!(plans[1].1, SurfacePlan::Presenter(PresentMode::Fifo));
        assert_eq!(choose_presenter(true, &plans), PresenterKind::Table);
        // PR #21 round 4: the Fifo-only score window is retained on its own
        // presenter thread (not dropped); the playfield is drawn directly,
        // and both renderers receive every display command.
        let f = Some(wgpu::TextureFormat::Bgra8UnormSrgb);
        assert_eq!(
            super::super::present::slot_decision(plans[1].0, plans[1].1, f),
            super::super::present::SlotDecision::Present(
                PresentMode::Fifo,
                wgpu::TextureFormat::Bgra8UnormSrgb
            )
        );
        assert!(matches!(
            super::super::present::slot_decision(plans[0].0, plans[0].1, f),
            super::super::present::SlotDecision::Draw(PresentMode::Fifo, _)
        ));
        assert_eq!(choose_presenter(false, &plans), PresenterKind::Debug);
        // Playfield without an 8-bit format: the debug view.
        let bad = [(SurfaceRole::Playfield, SurfacePlan::Unsupported), plans[1]];
        assert_eq!(choose_presenter(true, &bad), PresenterKind::Debug);

        let (mut tx, mut rx) = pin_input::haptics::haptics_ring(8);
        let cmds = [
            DisplayCommand::Scene(pin_core::SceneId(2)),
            DisplayCommand::Score {
                player: 0,
                score: 1230,
            },
        ];
        for c in cmds {
            assert!(tx.push(c));
        }
        let mut table = Recorder::default();
        assert_eq!(drain_display_commands(&mut rx, Some(&mut table), 77), 2);
        assert_eq!(table.0, vec![(cmds[0], 77), (cmds[1], 77)]);
        // Without a table presenter they are drained and dropped.
        assert!(tx.push(cmds[0]));
        assert_eq!(drain_display_commands::<Recorder>(&mut rx, None, 78), 1);
        assert_eq!(drain_display_commands(&mut rx, Some(&mut table), 79), 0);
        assert_eq!(table.0.len(), 2);
    }

    /// Runs `render_thread` with shutdown already requested (its loop never
    /// pops the window ring: the state a table swap leaves when it stops a
    /// render thread that had not drained the ring yet) and returns whether
    /// the stats then hold a close request.
    fn close_after_stop(policy: ClosePolicy, events: &[WindowEvent]) -> bool {
        let (mut tx, rx) = pin_core::spsc::channel(16);
        for ev in events {
            tx.push(*ev).unwrap();
        }
        let (_writer, reader) = TripleBuffer::new(FrameStateSnapshot::default());
        let cfg = RenderConfig {
            window_events: Some(rx),
            close_policy: policy,
            ..RenderConfig::default()
        };
        let stats = OrchestratorStats::default();
        let shutdown = AtomicBool::new(true);
        render_thread(cfg, reader, &shutdown, &stats, Instant::now());
        stats.snapshot().close_requested
    }

    fn window_event(window: usize, kind: WindowEventKind) -> WindowEvent {
        WindowEvent {
            timestamp_ns: 1,
            window,
            kind,
        }
    }

    /// Gate 163 round 9 #1 (review thread 4703749444): a
    /// close queued before the render thread was stopped is recorded once
    /// the thread is joined, although its loop never popped it; the close
    /// policy still decides (deterministic: the loop never runs).
    #[test]
    fn close_queued_before_stop_is_recorded() {
        let close = |w| window_event(w, WindowEventKind::CloseRequested);
        assert!(close_after_stop(ClosePolicy::PlayfieldOnly, &[close(0)]));
        assert!(close_after_stop(
            ClosePolicy::PlayfieldOnly,
            &[
                window_event(0, WindowEventKind::Resized { w: 8, h: 8 }),
                close(0)
            ]
        ));
        assert!(!close_after_stop(ClosePolicy::PlayfieldOnly, &[close(1)]));
        assert!(close_after_stop(ClosePolicy::AnyWindow, &[close(2)]));
        assert!(!close_after_stop(ClosePolicy::Ignore, &[close(0)]));
        assert!(!close_after_stop(ClosePolicy::PlayfieldOnly, &[]));
    }

    // -----------------------------------------------------------------
    // #133 (KP-052): device-loss rebuild policy
    // -----------------------------------------------------------------

    /// #133: a loss is counted once, then at most
    /// `MAX_DEVICE_REBUILD_ATTEMPTS` attempts, then the policy gives up
    /// for good (no further attempt, no further count).
    #[test]
    fn rebuild_policy_gives_up_after_three_failed_attempts() {
        let mut p = RebuildPolicy::default();
        assert_eq!(p.next_attempt(), None, "nothing pending before a loss");
        assert!(p.lost(), "a new loss is counted");
        assert!(!p.lost(), "the same loss is not counted twice");
        let mut outcomes = Vec::new();
        while let Some(n) = p.next_attempt() {
            assert_eq!(n, outcomes.len() as u32 + 1);
            outcomes.push(p.record(false));
        }
        assert_eq!(
            outcomes,
            [
                AttemptOutcome::Retry,
                AttemptOutcome::Retry,
                AttemptOutcome::GiveUp
            ]
        );
        assert_eq!(outcomes.len() as u32, MAX_DEVICE_REBUILD_ATTEMPTS);
        assert_eq!(p.state, RebuildState::Exhausted);
        assert_eq!(p.next_attempt(), None);
        assert!(!p.lost(), "an exhausted policy counts no further loss");
    }

    /// A successful attempt ends the loss; a later loss gets a fresh
    /// budget of three attempts.
    #[test]
    fn rebuild_policy_resets_after_a_success() {
        let mut p = RebuildPolicy::default();
        assert!(p.lost());
        assert_eq!(p.next_attempt(), Some(1));
        assert_eq!(p.record(false), AttemptOutcome::Retry);
        assert_eq!(p.next_attempt(), Some(2));
        assert_eq!(p.record(true), AttemptOutcome::Rebuilt);
        assert_eq!(p.state, RebuildState::Idle);
        assert_eq!(p.next_attempt(), None);
        // The next loss: counted again, three attempts again.
        assert!(p.lost());
        for n in 1..MAX_DEVICE_REBUILD_ATTEMPTS {
            assert_eq!(p.next_attempt(), Some(n));
            assert_eq!(p.record(false), AttemptOutcome::Retry);
        }
        assert_eq!(p.next_attempt(), Some(MAX_DEVICE_REBUILD_ATTEMPTS));
        assert_eq!(p.record(true), AttemptOutcome::Rebuilt);
    }

    /// #239 (KP-112): surfaces are recreated once per loss on DX12 and
    /// Vulkan (a later attempt of the same loss reuses the recreated ones),
    /// never on Metal or GL; a new loss starts a new recreation.
    #[test]
    fn surface_recreation_is_due_once_per_loss_on_dx12_and_vulkan() {
        for backend in [wgpu::Backend::Dx12, wgpu::Backend::Vulkan] {
            let mut r = SurfaceRecreation::new(backend);
            assert!(r.due(), "{backend:?}: the first attempt recreates");
            assert!(!r.due(), "{backend:?}: later attempts do not");
            assert!(!r.due());
            assert!(
                SurfaceRecreation::new(backend).due(),
                "a new loss recreates again"
            );
        }
        for backend in [wgpu::Backend::Metal, wgpu::Backend::Gl, wgpu::Backend::Noop] {
            let mut r = SurfaceRecreation::new(backend);
            assert!(!r.due(), "{backend:?} reuses its surfaces");
            assert!(!r.due());
        }
    }

    /// #239 (KP-112): a source whose surface cannot be recreated moves to
    /// the unrecovered windows with its guard (so every later attempt fails
    /// cleanly on `unrecovered_note`); the others keep their order and the
    /// error names each failed window.
    #[test]
    fn failed_surface_recreation_moves_the_window_to_unrecovered() {
        let guard = pin_render::gpu::WindowGuard::new(());
        let (kept, lost, note) = recreate_each(vec![0usize, 1, 2], |w| {
            if w == 1 {
                Err((
                    UnrecoveredSurface {
                        window: w,
                        role: SurfaceRole::Backglass,
                        keep_alive: Some(guard.clone()),
                    },
                    format!("window {w} (Backglass): refused"),
                ))
            } else {
                Ok(w + 10)
            }
        });
        assert_eq!(kept, [10, 12]);
        assert_eq!(note.as_deref(), Some("window 1 (Backglass): refused"));
        assert_eq!(guard.strong_count(), 2, "the failed window stays guarded");
        let mut recovery = SurfaceRecovery {
            sources: Vec::new(),
            unrecovered: Vec::new(),
            state: Default::default(),
            presenter_presented: [0; 3],
        };
        recovery.unrecovered.extend(lost);
        let n = recovery.unrecovered_note().expect("a window was lost");
        assert!(n.contains("window 1 (Backglass)"), "{n}");
        drop(recovery);
        assert_eq!(guard.strong_count(), 1);
        let (kept, lost, note) = recreate_each(vec![1u8, 2], Ok::<_, ((), String)>);
        assert_eq!((kept, lost.len(), note), (vec![1, 2], 0, None));
    }

    /// D.1 (#232): the windows a dissolved debug view
    /// could not hand back become unrecovered windows with their guards, in
    /// order, so the rebuild of the debug presenter fails naming them; an
    /// empty list leaves nothing unrecovered.
    #[test]
    fn debug_view_lost_windows_become_unrecovered_with_their_guards() {
        let guard = pin_render::gpu::WindowGuard::new(());
        let lost = unrecovered_from_set(vec![
            LostSurface {
                window: 1,
                role: SurfaceRole::Backglass,
                keep_alive: Some(guard.clone()),
            },
            LostSurface {
                window: 2,
                role: SurfaceRole::Score,
                keep_alive: None,
            },
        ]);
        assert_eq!(
            lost.iter().map(|u| (u.window, u.role)).collect::<Vec<_>>(),
            [(1, SurfaceRole::Backglass), (2, SurfaceRole::Score)]
        );
        assert_eq!(guard.strong_count(), 2, "the lost window stays guarded");
        let recovery = SurfaceRecovery {
            sources: Vec::new(),
            unrecovered: lost,
            state: Default::default(),
            presenter_presented: [0; 3],
        };
        let n = recovery.unrecovered_note().expect("windows were lost");
        assert!(
            n.contains("window 1 (Backglass)") && n.contains("window 2 (Score)"),
            "{n}"
        );
        drop(recovery);
        assert_eq!(guard.strong_count(), 1);
        assert!(unrecovered_from_set(Vec::new()).is_empty());
    }

    proptest::proptest! {
        /// Any sequence of attempt results: attempts per loss never exceed
        /// the budget, every success returns to idle, and the counters the
        /// render thread keeps (losses, rebuilds) match the sequence.
        #[test]
        fn rebuild_policy_bounds_attempts_per_loss(results in proptest::collection::vec(proptest::bool::ANY, 0..40)) {
            let mut p = RebuildPolicy::default();
            let (mut losses, mut rebuilds, mut attempts_this_loss) = (0u32, 0u32, 0u32);
            for ok in results {
                if p.state == RebuildState::Exhausted {
                    break;
                }
                if p.lost() {
                    losses += 1;
                    attempts_this_loss = 0;
                }
                let n = p.next_attempt().expect("pending after a loss");
                attempts_this_loss += 1;
                proptest::prop_assert_eq!(n, attempts_this_loss);
                proptest::prop_assert!(n <= MAX_DEVICE_REBUILD_ATTEMPTS);
                match p.record(ok) {
                    AttemptOutcome::Rebuilt => {
                        proptest::prop_assert!(ok);
                        rebuilds += 1;
                        proptest::prop_assert_eq!(p.state, RebuildState::Idle);
                    }
                    AttemptOutcome::Retry => proptest::prop_assert!(!ok && n < MAX_DEVICE_REBUILD_ATTEMPTS),
                    AttemptOutcome::GiveUp => proptest::prop_assert!(!ok && n == MAX_DEVICE_REBUILD_ATTEMPTS),
                }
            }
            proptest::prop_assert!(rebuilds <= losses);
            proptest::prop_assert!(losses <= rebuilds + 1);
        }
    }

    /// Subphase 6.0 deliverable 1
    /// (#313): the per-window present counters start at zero, index
    /// Playfield 0, Backglass 1, Score 2, and `presented_for` reads the
    /// entry of its role.
    #[test]
    fn window_presented_defaults_to_zero_and_indexes_by_role() {
        let d = StatsSnapshot::default();
        assert_eq!(d.window_presented, [0; 3]);
        for role in [
            SurfaceRole::Playfield,
            SurfaceRole::Backglass,
            SurfaceRole::Score,
        ] {
            assert_eq!(d.presented_for(role), 0);
        }
        let s = StatsSnapshot {
            window_presented: [7, 11, 13],
            ..StatsSnapshot::default()
        };
        assert_eq!(s.presented_for(SurfaceRole::Playfield), 7);
        assert_eq!(s.presented_for(SurfaceRole::Backglass), 11);
        assert_eq!(s.presented_for(SurfaceRole::Score), 13);
        assert_eq!(OrchestratorStats::default().snapshot(), d);
    }

    /// Subphase 6.0 deliverable 1
    /// (#313): direct presents add to their role and the snapshot mirrors
    /// them; a presenter-thread hand-off (a `Presented` status of a
    /// presenter-thread slot) adds nothing until the thread presents; the
    /// aggregate counters keep their meaning (a hand-off is one
    /// `render_presented`).
    #[test]
    fn window_presents_are_fed_per_role_and_reach_the_snapshot() {
        let st = OrchestratorStats::default();
        let spawned = Instant::now();
        // Playfield direct, backglass presenter thread, score direct.
        let slots = [Some(SurfaceRole::Playfield), None, Some(SurfaceRole::Score)];
        let frame = [S::Presented, S::Presented, S::Occluded];
        st.record_statuses(&frame, spawned);
        st.record_direct_presents(count_direct_presents(slots.iter().copied(), &frame));
        let s = st.snapshot();
        assert_eq!(s.window_presented, [1, 0, 0]);
        assert_eq!(s.render_presented, 2, "the hand-off still counts once");
        // The backglass thread presented two frames, the score one direct.
        st.record_presenter_threads([0, 2, 0]);
        st.record_direct_presents([0, 0, 1]);
        let s = st.snapshot();
        assert_eq!(s.window_presented, [1, 2, 1]);
        assert_eq!(s.presented_for(SurfaceRole::Backglass), 2);
        // Reading the same thread totals again adds nothing.
        st.record_presenter_threads([0, 2, 0]);
        assert_eq!(st.snapshot().window_presented, [1, 2, 1]);
        st.record_presenter_threads([0, 5, 3]);
        assert_eq!(st.snapshot().window_presented, [1, 5, 4]);
    }

    /// Subphase 6.0 deliverable 1
    /// (#313): a rebuild banks the dissolved presenter threads' final
    /// totals (including frames presented after the last per-frame read),
    /// and the rebuilt presenter's fresh counters count on from the bank:
    /// the count never falls, resets, or counts a frame twice.
    #[test]
    fn window_presents_are_banked_across_a_rebuild() {
        let st = OrchestratorStats::default();
        st.record_direct_presents([4, 0, 0]);
        st.record_presenter_threads([0, 3, 2]);
        assert_eq!(st.snapshot().window_presented, [4, 3, 2]);
        // The loss: the threads presented one more backglass frame after
        // the last read, then stopped; their final totals are banked.
        st.bank_presenter_threads([0, 4, 2]);
        assert_eq!(st.snapshot().window_presented, [4, 4, 2]);
        // The rebuilt presenter's threads start from zero again.
        st.record_presenter_threads([0, 0, 0]);
        assert_eq!(st.snapshot().window_presented, [4, 4, 2]);
        st.record_presenter_threads([0, 1, 1]);
        st.record_direct_presents([1, 0, 0]);
        assert_eq!(st.snapshot().window_presented, [5, 5, 3]);
        // A second loss with nothing new presented banks nothing new.
        st.bank_presenter_threads([0, 1, 1]);
        assert_eq!(st.snapshot().window_presented, [5, 5, 3]);
        // A loss whose dissolved presenter had no threads (a playfield-only
        // or all-direct set) banks nothing.
        st.bank_presenter_threads([0; 3]);
        st.record_presenter_threads([0, 2, 0]);
        assert_eq!(st.snapshot().window_presented, [5, 7, 3]);
    }

    proptest::proptest! {
        /// #313: over any sequence of
        /// presenter lives (each thread total rising, read at arbitrary
        /// points, banked once with its final total), the per-window count
        /// never falls and ends equal to the sum of every presenter's final
        /// totals plus the direct presents: nothing lost, nothing twice.
        #[test]
        fn window_presents_are_monotonic_and_exact_across_rebuilds(
            lives in proptest::collection::vec(
                (
                    proptest::collection::vec(
                        (0u64..4, 0u64..4, 0u64..4, 0u64..3, proptest::bool::ANY),
                        0..12,
                    ),
                    (0u64..3, 0u64..3, 0u64..3),
                ),
                1..6,
            ),
        ) {
            let st = OrchestratorStats::default();
            let mut expected = [0u64; 3];
            let mut last = [0u64; 3];
            for (steps, tail) in lives {
                let mut live = [0u64; 3];
                for (a, b, c, direct, read) in steps {
                    live[0] += a;
                    live[1] += b;
                    live[2] += c;
                    st.record_direct_presents([direct, 0, direct]);
                    expected[0] += direct;
                    expected[2] += direct;
                    if read {
                        st.record_presenter_threads(live);
                    }
                    let now = st.snapshot().window_presented;
                    for i in 0..3 {
                        proptest::prop_assert!(now[i] >= last[i], "fell: {last:?} -> {now:?}");
                    }
                    last = now;
                }
                // Frames presented between the last read and the stop.
                live[0] += tail.0;
                live[1] += tail.1;
                live[2] += tail.2;
                st.bank_presenter_threads(live);
                for i in 0..3 {
                    expected[i] += live[i];
                }
                let now = st.snapshot().window_presented;
                proptest::prop_assert_eq!(now, expected);
                last = now;
            }
        }
    }

    /// The stderr lines the brief names, verbatim.
    #[test]
    fn device_loss_log_lines() {
        assert_eq!(
            device_lost_line("Destroyed"),
            "pin_app: GPU device lost (Destroyed); rebuilding"
        );
        assert_eq!(
            rebuild_attempt_line(1, &Ok(())),
            "pin_app: GPU rebuild attempt 1 of 3: ok"
        );
        assert_eq!(
            rebuild_attempt_line(3, &Err("no GPU adapter: none".into())),
            "pin_app: GPU rebuild attempt 3 of 3: failed: no GPU adapter: none"
        );
    }

    /// The hook is off by default, the counters start at zero and reach
    /// the snapshot.
    #[test]
    fn device_loss_hook_and_counters_default_off() {
        assert!(RenderConfig::default().force_device_loss.is_none());
        assert_eq!(MAX_DEVICE_REBUILD_ATTEMPTS, 3);
        assert_eq!(RenderConfig::MAX_DEVICE_REBUILD_ATTEMPTS, 3);
        let d = StatsSnapshot::default();
        assert_eq!((d.device_losses, d.device_rebuilds), (0, 0));
        let st = OrchestratorStats::default();
        assert_eq!(st.snapshot(), StatsSnapshot::default());
        st.device_losses.fetch_add(2, Ordering::Relaxed);
        st.device_rebuilds.fetch_add(1, Ordering::Relaxed);
        let s = st.snapshot();
        assert_eq!((s.device_losses, s.device_rebuilds), (2, 1));
    }

    /// While a rebuild is pending the sim's display commands are kept in
    /// the carried display state (none is dropped).
    #[test]
    fn display_commands_are_remembered_while_no_presenter_exists() {
        let (mut tx, mut rx) = pin_input::haptics::haptics_ring(8);
        assert!(tx.push(DisplayCommand::Score {
            player: 1,
            score: 500
        }));
        assert!(tx.push(DisplayCommand::Scene(pin_core::SceneId(4))));
        let mut mem = super::super::present::DisplayMemory::default();
        assert_eq!(drain_display_commands(&mut rx, Some(&mut mem), 90), 2);
        let replay: Vec<_> = mem.replay().collect();
        assert_eq!(
            replay,
            [
                (
                    DisplayCommand::Score {
                        player: 1,
                        score: 500
                    },
                    90
                ),
                (DisplayCommand::Scene(pin_core::SceneId(4)), 90)
            ]
        );
    }

    /// #242: wgpu-core's device-removal
    /// panic text, as `&str` and as `String`, is a device removal; an
    /// unrelated text or a non-string payload is not, unless the device
    /// reports lost after the unwind.
    #[test]
    fn device_removal_panic_classifier() {
        let quad = "Buffer with 'display quad globals' label is invalid";
        assert!(!is_device_removal_panic(&quad, false, false));
        assert!(is_device_removal_panic(&quad, false, true));
        let s: Box<dyn std::any::Any + Send> = Box::new(DEVICE_REMOVED_PANIC);
        assert!(is_device_removal_panic(&*s, false, false));
        assert_eq!(panic_text(&*s), Some(DEVICE_REMOVED_PANIC));
        let owned: Box<dyn std::any::Any + Send> = Box::new(String::from(
            "called `Result::unwrap()` on an `Err` value: Lost",
        ));
        assert!(is_device_removal_panic(&*owned, false, false));
        let other: Box<dyn std::any::Any + Send> = Box::new(UNRELATED_PANIC);
        assert!(!is_device_removal_panic(&*other, false, false));
        let other_owned: Box<dyn std::any::Any + Send> =
            Box::new(String::from("index out of bounds"));
        assert!(!is_device_removal_panic(&*other_owned, false, false));
        let non_string: Box<dyn std::any::Any + Send> = Box::new(42_u32);
        assert_eq!(panic_text(&*non_string), None);
        assert!(!is_device_removal_panic(&*non_string, false, false));
        // A lost device makes any payload a device removal.
        assert!(is_device_removal_panic(&*other, true, false));
        assert!(is_device_removal_panic(&*non_string, true, false));
    }

    /// #242: the guarded frame returns the frame's value, and turns a
    /// panic (injected through the seam) into an `Err` whose payload the
    /// classifier sees: the removal one is contained, the unrelated one is
    /// not. Each store makes one panic (the cell is consumed).
    #[test]
    fn guarded_frame_catches_injected_panics() {
        assert_eq!(guarded_frame(|| 7).ok(), Some(7));
        inject_frame_panic(None);
        let cell = AtomicU8::new(RenderConfig::INJECT_PANIC_DEVICE_REMOVED);
        let err = guarded_frame(|| inject_frame_panic(Some(&cell))).unwrap_err();
        assert_eq!(panic_text(&*err), Some(DEVICE_REMOVED_PANIC));
        assert!(is_device_removal_panic(&*err, false, false));
        assert_eq!(
            cell.load(Ordering::Acquire),
            RenderConfig::INJECT_PANIC_NONE
        );
        // Consumed: the next frame runs normally.
        assert!(guarded_frame(|| inject_frame_panic(Some(&cell))).is_ok());
        cell.store(RenderConfig::INJECT_PANIC_OTHER, Ordering::Release);
        let err = guarded_frame(|| inject_frame_panic(Some(&cell))).unwrap_err();
        assert_eq!(panic_text(&*err), Some(UNRELATED_PANIC));
        assert!(!is_device_removal_panic(&*err, false, false));
        assert_eq!(
            cell.load(Ordering::Acquire),
            RenderConfig::INJECT_PANIC_NONE
        );
        // An unknown value is consumed without a panic.
        cell.store(9, Ordering::Release);
        assert!(guarded_frame(|| inject_frame_panic(Some(&cell))).is_ok());
        assert_eq!(
            cell.load(Ordering::Acquire),
            RenderConfig::INJECT_PANIC_NONE
        );
    }

    /// #242: a re-raised unrelated panic keeps its payload
    /// (`resume_unwind`), so the thread's join reports it.
    #[test]
    fn unrelated_panic_is_reraised() {
        let joined = std::thread::spawn(|| {
            let cell = AtomicU8::new(RenderConfig::INJECT_PANIC_OTHER);
            if let Err(p) = guarded_frame(|| inject_frame_panic(Some(&cell)))
                && !is_device_removal_panic(&*p, false, false)
            {
                std::panic::resume_unwind(p);
            }
        })
        .join()
        .unwrap_err();
        assert_eq!(panic_text(&*joined), Some(UNRELATED_PANIC));
    }

    /// The render thread samples a level, not an edge.
    /// A second device can hold Start through a keyboard release.
    #[test]
    fn button_mask_tracks_holds_and_releases() {
        use pin_core::input::CabinetInput::{Action, Start};
        let main = CameraShare::new();
        let renderer = main.buttons.clone();
        let mut held = crate::platform::HeldInputs::new();
        assert_eq!(renderer.read(), (false, false));
        for (source, button, pressed, expected) in [
            (1, Start, true, (true, false)),
            (2, Start, true, (true, false)),
            (1, Action, true, (true, true)),
            (1, Start, false, (true, true)),
            (2, Start, false, (false, true)),
            (1, Action, false, (false, false)),
            (1, Start, true, (true, false)),
        ] {
            held.set(source, button, pressed);
            main.publish_buttons(Some(&held));
            assert_eq!(renderer.read(), expected);
            assert_eq!(renderer.read(), expected);
        }
        main.publish_buttons(None);
        assert_eq!(renderer.read(), (false, false));
    }

    /// #242 seam: distinct constants, `None` by default.
    /// #101: `CameraShare` is a latest-wins slot
    /// shared by its clones; `take` empties it; a poisoned mutex still
    /// works.
    #[test]
    fn camera_share_latest_wins() {
        let s = CameraShare::new();
        assert_eq!(s.take(), None);
        s.select(CameraPreset::TopDown);
        s.clone().select(CameraPreset::FollowWide);
        assert_eq!(s.take(), Some(CameraPreset::FollowWide));
        assert_eq!(s.clone().take(), None);
        assert!(RenderConfig::default().camera_select.is_none());
        let poisoned = s.clone();
        let _ = std::thread::spawn(move || {
            let _g = poisoned.slot.lock().unwrap();
            panic!("poison the camera slot");
        })
        .join();
        assert!(s.slot.is_poisoned());
        s.select(CameraPreset::Cabinet);
        assert_eq!(s.take(), Some(CameraPreset::Cabinet));
        assert_eq!(s.take(), None);
    }

    #[test]
    fn custom_camera_and_cabinet_geometry_survive_presenter_rebuild() {
        let share = CameraShare::new();
        let mut selected = CameraSelection::new(share.clone());
        let plan = ([0.0, 0.0], [0.52, 1.07]);
        let mut cabinet = pin_core::schema::cabinet::CabinetGeometry::default_preset().unwrap();
        let default = MachineFrame::from_table(plan, 6.5, &cabinet);
        cabinet.body.lockdown_bar.depth += 9.0;
        let expected = MachineFrame::from_table(plan, 6.5, &cabinet);
        assert_ne!(expected.front_rim, default.front_rim);
        let custom = CustomCameraParams {
            height_m: 2.1,
            pitch_deg: 34.0,
            ..Default::default()
        };
        share.select_with_custom(CameraPreset::Custom, custom);
        assert_eq!(selected.poll(), Some(CameraPreset::Custom));
        let rig = selected
            .rig(plan, 6.5, Some(&cabinet), (1600, 900))
            .unwrap();
        assert_eq!(rig.custom(), custom);
        assert_eq!(*rig.frame(), expected);
        share.select(CameraPreset::FullMachine);
        selected.poll();
        for size in [(1600, 900), (900, 1600)] {
            let rig = selected.rig(plan, 6.5, Some(&cabinet), size).unwrap();
            assert_eq!(*rig.frame(), expected);
            let m = rig.camera().view_proj();
            for (lo, hi) in [expected.cabinet_box, expected.backbox_box] {
                for x in [lo[0], hi[0]] {
                    for y in [lo[1], hi[1]] {
                        for z in [lo[2], hi[2]] {
                            let clip = |i: usize| m[0][i] * x + m[1][i] * y + m[2][i] * z + m[3][i];
                            // The rig defines its margin in NDC units.
                            let limit = (1.0 - CameraRig::MARGIN) + 1e-5;
                            assert!(
                                clip(3) > 0.0
                                    && clip(0).abs().max(clip(1).abs()) <= limit * clip(3)
                            );
                        }
                    }
                }
            }
        }
        let mut next_table = CameraSelection::new(share);
        assert_eq!(
            *next_table
                .rig(plan, 6.5, None, (900, 1600))
                .unwrap()
                .frame(),
            default
        );
    }

    /// #101: the render thread's selection
    /// remembers the last preset (for a rebuilt presenter), reports each
    /// new selection once, and builds rigs on it from tick time only.
    #[test]
    fn camera_selection_remembers_the_preset() {
        let share = CameraShare::new();
        let mut sel = CameraSelection::new(share.clone());
        assert_eq!(sel.poll(), None);
        let plan = ([0.0, 0.0], [0.52, 1.07]);
        let rig = sel.rig(plan, 6.5, None, (0, 0)).expect("default cabinet");
        assert_eq!(rig.preset(), CameraPreset::Standard);
        assert!((rig.aspect() - 16.0 / 9.0).abs() < 1e-6);
        share.select(CameraPreset::HighOverhead);
        share.select(CameraPreset::FlipperZone);
        assert_eq!(sel.poll(), Some(CameraPreset::FlipperZone));
        assert_eq!(sel.poll(), None);
        // A rebuilt presenter gets the remembered preset, at its size.
        let rig = sel.rig(plan, 6.5, None, (300, 600)).expect("frame reused");
        assert_eq!(rig.preset(), CameraPreset::FlipperZone);
        assert!((rig.aspect() - 0.5).abs() < 1e-6);
        // Same frame both times (built once).
        let again = sel
            .rig(([0.0, 0.0], [9.0, 9.0]), 0.0, None, (1, 1))
            .unwrap();
        assert_eq!(again.frame(), rig.frame());
        // Deterministic: the same tick sequence gives the same camera.
        let mut a = sel.rig(plan, 6.5, None, (640, 360)).unwrap();
        let mut b = sel.rig(plan, 6.5, None, (640, 360)).unwrap();
        a.set_preset(CameraPreset::TopDown);
        b.set_preset(CameraPreset::TopDown);
        for t in [10u64, 10, 50, 400] {
            a.update(t, &[]);
            b.update(t, &[]);
        }
        assert_eq!(a.camera(), b.camera());
    }

    #[test]
    fn inject_present_panic_seam_defaults() {
        let v = [
            RenderConfig::INJECT_PANIC_NONE,
            RenderConfig::INJECT_PANIC_DEVICE_REMOVED,
            RenderConfig::INJECT_PANIC_OTHER,
        ];
        assert_eq!(v, [0, 1, 2]);
        assert!(v[0] != v[1] && v[1] != v[2] && v[0] != v[2]);
        assert!(RenderConfig::default().inject_present_panic.is_none());
    }

    /// #242: the repeat guard contains `MAX_DEVICE_REBUILD_ATTEMPTS`
    /// panics in a row and gives up on the next; a presented frame resets
    /// it. The give-up and the device-lost lines name what happened.
    #[test]
    fn frame_panic_guard_budget() {
        let mut g = FramePanicGuard::default();
        for _ in 0..MAX_DEVICE_REBUILD_ATTEMPTS {
            assert_eq!(g.caught(), PanicOutcome::Contain);
        }
        assert_eq!(g.caught(), PanicOutcome::GiveUp);
        g.presented();
        assert_eq!(g.caught(), PanicOutcome::Contain);
        assert!(caught_panic_line("x: Lost", PanicOutcome::Contain).contains("device loss"));
        assert!(caught_panic_line("x: Lost", PanicOutcome::GiveUp).contains("rendering disabled"));
        let mut p = RebuildPolicy::default();
        assert!(p.lost());
        p.give_up();
        assert_eq!(p.next_attempt(), None);
        assert!(!p.lost());
    }

    proptest::proptest! {
        /// #242 requirement 3: over any sequence of frame outcomes (`true`:
        /// a contained panic, `false`: a presented frame), the render
        /// thread never contains more than `MAX_DEVICE_REBUILD_ATTEMPTS`
        /// consecutive panics without a presented frame: the next one gives
        /// up, after which presenting stops (no further outcome).
        #[test]
        fn frame_panic_guard_bounds_repeats(outcomes in proptest::collection::vec(proptest::bool::ANY, 0..60)) {
            let mut g = FramePanicGuard::default();
            let mut run = 0u32;
            for panicked in outcomes {
                if panicked {
                    run += 1;
                    match g.caught() {
                        PanicOutcome::Contain => proptest::prop_assert!(run <= MAX_DEVICE_REBUILD_ATTEMPTS),
                        PanicOutcome::GiveUp => {
                            proptest::prop_assert_eq!(run, MAX_DEVICE_REBUILD_ATTEMPTS + 1);
                            break;
                        }
                    }
                } else {
                    run = 0;
                    g.presented();
                }
            }
        }
    }

    /// devloss-flake (#239, #242): the render loop
    /// skips the frame exactly while a forced loss is pending and its
    /// device-lost callback has not been delivered; with no forced loss
    /// pending, or once the callback set the flag, the frame runs as before
    /// (the detection step then takes a lost presenter first).
    #[test]
    fn frame_blocked_only_while_forced_loss_unresolved() {
        assert!(frame_blocked(true, false), "pending, callback missing");
        assert!(!frame_blocked(true, true), "pending, callback delivered");
        assert!(!frame_blocked(false, false), "no forced loss");
        assert!(!frame_blocked(false, true), "real loss, no forced loss");
    }

    /// Forced device-loss GPU tests (gpu-tests, devloss-flake). The test
    /// destroys its device, so it builds its own headless context instead
    /// of sharing one.
    #[cfg(feature = "gpu-tests")]
    mod gpu {
        use super::*;

        /// Invocations per dispatch of [`submit_long_compute`].
        const INVOCATIONS: u32 = 64 * 256;

        /// Submits one long-running compute workload (an integer hash loop
        /// per invocation, [`LOOP_ITERS`] iterations, [`DISPATCHES`]
        /// dispatches) on `ctx`'s queue, so the queue is still busy when the
        /// device is destroyed right after.
        fn submit_long_compute(ctx: &GpuContext) {
            let device = ctx.device();
            let src = format!(
                "@group(0) @binding(0) var<storage, read_write> out: array<u32>;\n\
                 @compute @workgroup_size(64)\n\
                 fn main(@builtin(global_invocation_id) id: vec3<u32>) {{\n\
                 var x = id.x;\n\
                 for (var i = 0u; i < {LOOP_ITERS}u; i++) {{\n\
                 x = (x ^ (x >> 15u)) * 2246822519u + i;\n\
                 }}\n\
                 out[id.x] = x;\n\
                 }}\n"
            );
            let module = device.create_shader_module(wgpu::ShaderModuleDescriptor {
                label: Some("devloss long compute"),
                source: wgpu::ShaderSource::Wgsl(src.into()),
            });
            let pipeline = device.create_compute_pipeline(&wgpu::ComputePipelineDescriptor {
                label: Some("devloss long compute"),
                layout: None,
                module: &module,
                entry_point: Some("main"),
                compilation_options: Default::default(),
                cache: None,
            });
            let buffer = device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("devloss long compute out"),
                size: u64::from(INVOCATIONS) * 4,
                usage: wgpu::BufferUsages::STORAGE,
                mapped_at_creation: false,
            });
            let bind = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: None,
                layout: &pipeline.get_bind_group_layout(0),
                entries: &[wgpu::BindGroupEntry {
                    binding: 0,
                    resource: buffer.as_entire_binding(),
                }],
            });
            let mut enc = device.create_command_encoder(&wgpu::CommandEncoderDescriptor {
                label: Some("devloss long compute"),
            });
            {
                let mut pass = enc.begin_compute_pass(&wgpu::ComputePassDescriptor::default());
                pass.set_pipeline(&pipeline);
                pass.set_bind_group(0, &bind, &[]);
                for _ in 0..DISPATCHES {
                    pass.dispatch_workgroups(INVOCATIONS / 64, 1, 1);
                }
            }
            ctx.queue().submit([enc.finish()]);
        }

        /// Hash-loop iterations per invocation of [`submit_long_compute`].
        const LOOP_ITERS: u32 = 4_000;
        /// Dispatches in [`submit_long_compute`]'s pass.
        const DISPATCHES: u32 = 16;

        /// devloss-flake requirement 1 (#239, #242):
        /// the forced-loss routine delivers the device-lost callback even
        /// when its first wait does not cover the queued work (as when a
        /// presenter thread's submit registers after the wait read its
        /// target). The injected first wait only polls; the work then still
        /// runs, so the old single wait plus the non-blocking polls returned
        /// with no callback. The repeated wait covers it.
        #[test]
        fn forced_loss_delivers_callback_after_short_wait() {
            let Some(ctx) = pin_render::gpu::context_for_tests("forced_loss") else {
                return;
            };
            submit_long_compute(&ctx);
            let mut waits = 0u32;
            force_device_loss_with(&ctx, |device, timeout| {
                waits += 1;
                if waits == 1 {
                    // A wait whose target excluded the queued work.
                    device.poll(wgpu::PollType::Poll).map(|_| ())
                } else {
                    wait_for_device(device, timeout)
                }
            });
            assert!(
                ctx.device_lost(),
                "the device-lost callback was not delivered after {waits} waits"
            );
            let reason = ctx.device_lost_reason().unwrap_or_default();
            assert!(reason.starts_with("Destroyed"), "loss reason {reason:?}");
        }
    }
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod partial_spawn_tests {
    use super::*;
    use crate::dof::{DofMapEntry, DofSourceKind, ResolvedDofMap};
    use crate::feedback::{CabinetFeedback, FeedbackStatus, RelayBank, Transport};
    use crate::orchestrator::{TelemetryLink, TelemetryReport};
    use crate::ui::config::CabinetConfig;
    use pin_audio::telemetry::{DatagramBatch, TelemetryEncoder, TelemetryState};
    use pin_core::schema::table::DofElementType;
    use pin_core::telemetry::{TelemetryKind, decode_datagram, decode_datagram_v2};
    use std::io;
    use std::net::UdpSocket;
    use std::sync::mpsc;
    use std::thread;

    const GUARD: Duration = Duration::from_secs(10);
    const OFF: [u8; 9] = [0, 0xfd, 3, 0, 0, 0, 0, 0, 0];
    const ON: [u8; 9] = [0, 0xff, 3, 0, 0, 0, 0, 0, 0];

    struct Mock {
        events: mpsc::Sender<Option<[u8; 9]>>,
        energized: bool,
    }

    impl Transport for Mock {
        fn write(&mut self, report: &[u8; 9]) -> io::Result<()> {
            self.events.send(Some(*report)).unwrap();
            if self.energized && *report == OFF {
                return Err(io::Error::other("mock shutdown failure"));
            }
            self.energized |= *report == ON;
            Ok(())
        }
    }
    impl Drop for Mock {
        fn drop(&mut self) {
            self.events.send(None).unwrap();
        }
    }

    /// #542 C. A successful start never retires local output.
    #[test]
    fn partial_spawn_notification_is_error_only() {
        let (_, input) = pin_core::spsc::channel(8);
        let threads = Threads::spawn_with_feedback(ThreadsConfig::idle(input), || {
            panic!("unexpected retirement")
        })
        .unwrap();
        assert_eq!(threads.names(), ["sim", "render", "audio", "io"]);
        threads.shutdown().unwrap();
    }

    /// #542 C/D. Inject rejection at the production spawner. A started sim
    /// can only finish after cancellation, OFF and close. Its last batch
    /// still reaches UDP. A local fault cannot replace the launch error.
    #[test]
    fn partial_spawn_retires_on_host_before_engine_join() {
        for (fail, session) in [("sim", None), ("render", None), ("render", Some(17))] {
            let started = fail == "render";
            let host = thread::current().id();
            let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
            socket.set_read_timeout(Some(GUARD)).unwrap();
            let (events, seen) = mpsc::channel();
            let mut owner = CabinetFeedback::with_mock(
                || Duration::ZERO,
                move |bindings| {
                    let device = Mock {
                        events: events.clone(),
                        energized: false,
                    };
                    RelayBank::new(device, 4, bindings).map(Some)
                },
            );
            let map = ResolvedDofMap {
                rom_name: String::new(),
                table_name: String::new(),
                entries: vec![DofMapEntry {
                    source: DofSourceKind::Coil,
                    id: 1,
                    name: String::new(),
                    element_type: DofElementType::S,
                    number: 1,
                }],
            };
            let settings = CabinetConfig {
                feedback_enabled: true,
                feedback_bindings: vec!["S1=3".to_owned()],
                ..CabinetConfig::default()
            };
            let (tx, link) = TelemetryLink::open_with_tap(
                &socket.local_addr().unwrap().to_string(),
                owner.tap().unwrap(),
            )
            .unwrap();
            assert_eq!(
                owner.attach(Some(map), true, &settings, false),
                FeedbackStatus::Armed
            );
            assert_eq!(seen.recv_timeout(GUARD).unwrap(), Some(OFF));

            let mut encoder =
                session.map_or_else(TelemetryEncoder::new, TelemetryEncoder::with_session_id);
            let mut state = TelemetryState::new();
            state.coils[1] = true;
            let mut first = DatagramBatch::new();
            encoder.encode_tick(7, &state, &[], &mut first);
            let mut last = DatagramBatch::new();
            encoder.force_full_state();
            encoder.encode_tick(8, &state, &[], &mut last);

            let stopped = Arc::new(AtomicBool::new(false));
            let (joined, observed) = mpsc::channel();
            let mut tx = Some(tx);
            let mut called = 0;
            let (_, input) = pin_core::spsc::channel(8);
            let result = spawn_with(
                ThreadsConfig::idle(input),
                || {
                    called += 1;
                    assert_eq!(thread::current().id(), host);
                    assert_eq!(owner.stop().is_err(), started);
                    // The host callback must already have joined the worker.
                    assert_eq!(seen.try_recv().unwrap(), Some(OFF));
                    assert_eq!(seen.try_recv().unwrap(), None);
                    stopped.store(true, Ordering::Release);
                },
                |name, builder, run| {
                    if name == fail {
                        if started {
                            assert_eq!(seen.recv_timeout(GUARD).unwrap(), Some(ON));
                        }
                        return Err(io::Error::other("injected spawn failure"));
                    }
                    assert_eq!(name, "sim");
                    let mut tx = tx.take().unwrap();
                    let first = first.datagrams().to_vec();
                    let last = last.datagrams().to_vec();
                    let stopped = Arc::clone(&stopped);
                    let joined = joined.clone();
                    builder.spawn(move || {
                        for d in first {
                            assert!(tx.push(&d));
                        }
                        run();
                        // This is part of the thread being joined. A hook
                        // called on return from shutdown would be too late.
                        joined.send(stopped.load(Ordering::Acquire)).unwrap();
                        for d in last {
                            assert!(tx.push(&d));
                        }
                    })
                },
            );
            assert_eq!(
                result.err().unwrap(),
                format!("spawning the {fail} thread: injected spawn failure")
            );
            assert_eq!(called, 1);
            assert_eq!(owner.stop().is_err(), started);
            if started {
                assert!(observed.recv_timeout(GUARD).unwrap());
                assert_eq!(owner.service(&settings, false), FeedbackStatus::Fault);
            }
            assert_eq!(
                link.stop(),
                TelemetryReport {
                    sent: if started { 12 } else { 0 },
                    send_errors: 0,
                    ring_dropped: 0,
                }
            );
            assert_eq!(seen.try_recv(), Err(mpsc::TryRecvError::Empty));
            if !started {
                continue;
            }
            let mut buf = [0; 2048];
            for packet in first.datagrams().iter().chain(last.datagrams()) {
                let n = socket.recv(&mut buf).unwrap();
                assert_eq!(&buf[..n], packet.as_bytes());
            }
            for (start, count) in [(0, 180), (180, 108)] {
                let n = socket.recv(&mut buf).unwrap();
                let (header, entries) = match session {
                    Some(id) => {
                        let (s, entries) = decode_datagram_v2(&buf[..n]).unwrap();
                        assert_eq!(s.session_id, id);
                        (s.header, entries)
                    }
                    None => decode_datagram(&buf[..n]).unwrap(),
                };
                assert_eq!((header.tick, header.flags, entries.len()), (8, 0, count));
                for (idx, entry) in entries.iter().enumerate() {
                    let pos = (start + idx) as u16;
                    let expected = if pos < 256 {
                        (TelemetryKind::Coil, pos)
                    } else {
                        (TelemetryKind::Magnet, pos - 256)
                    };
                    assert_eq!((entry.kind, entry.id), expected);
                    assert_eq!(entry.value.to_bits(), 0);
                }
            }
        }
    }
}
