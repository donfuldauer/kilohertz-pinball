//! SDL event translation and forwarding into the SPSC rings.
//!
//! [`translate`] is pure (no SDL calls), so the mapping is unit-testable without
//! initialising SDL. [`EventForwarder`] owns the producer ends of the two rings
//! and pushes translated events; it never blocks: when a ring is full the event
//! is dropped and counted in [`ForwardStats`].
//!
//! Cabinet input: without an [`InputRouter`] the forwarder uses the fixed
//! 1.3 keymap ([`translate`]); with one ([`EventForwarder::set_router`], what
//! the app does) keys and gamepads go through their device profiles and
//! [`HeldInputs`](super::HeldInputs), and a cabinet edge reaches the input
//! ring only when `HeldInputs::set` reports one (issue #9b).
//!
//! Menu (issue #84): with a [`MenuController`]
//! ([`EventForwarder::set_menu`]), `Esc` and the controller menu button
//! toggle the menu before the router sees them, and every cabinet event goes
//! through [`MenuController::route`] (consumed while the menu is open)
//! instead of straight into the input ring. Without one nothing changes.
//! While the menu is open, the rescan key (`R`) and controller button
//! (D-pad down) become [`MenuInput::Rescan`] (a non-repeat press asks for one
//! scan; their releases and repeats are swallowed), so the Tables panel's
//! Rescan is reachable without a pointer (#246). While the menu is closed
//! they go to the router untouched.
//!
//! Camera (issue #101): the router consumes the
//! camera keys and buttons (`F1`–`F12`, `V`, `B`, D-pad right/left) before
//! any profile and records a [`CameraAction`]; after routing each event the
//! forwarder drains them ([`InputRouter::take_camera_action`]) and applies
//! each to the menu's settings ([`apply_camera_action`]), so the keys, the
//! menu and `config.toml` always agree: the target preset is computed from
//! the preset in effect for the current table, and it changes that table's
//! override when it has one, else the global preset (saved like a menu
//! edit). Camera actions work with the menu open or closed and never reach
//! the input ring; without a menu they are dropped.
//!
//! Releases are never lost to a full input ring (gate #163 round 11): a
//! button release or an axis return to 0.0 that the ring rejects is retained
//! in a fixed-capacity store (one entry per cabinet button and axis) with its
//! original timestamp and retried, in order, before any later input event and
//! on every [`EventForwarder::poll`]. While anything is retained no later
//! event overtakes it: later releases and resets join the store, other events
//! are dropped and counted as before.
//!
//! Receipt stamps (#147): with
//! [`EventForwarder::enable_receipt_stamps`] (the app does it only with
//! `--latency-trace`) every event that enters the input ring is preceded by
//! a stamp in a parallel side ring of `u64`
//! ([`RECEIPT_STAMP_RING_CAPACITY`]): the clock read at the moment of the
//! push (for a retained release, at the retry push that succeeded). The
//! producer checks the input ring has room, pushes the stamp, then the
//! event; the sim thread's trace writer pops the event, then its stamp, so
//! a popped event's stamp is always there. That receipt stamp (t0) is the
//! trace's `received_sdl_ns`, but only a lower bound on when the event
//! became visible to the sim: the main thread can be pre-empted between
//! the clock read and the event push (#374). So after the event push the
//! producer reads the clock again and pushes this publish stamp (t1) into
//! a second side ring ([`EventForwarder::take_publish_stamps`]): the order
//! is stamp t0, event, stamp t1, exactly one t1 per event sent, and t1 is
//! an upper bound on the event's publication. The sim thread's trace
//! writer computes the first eligible tick from t1; it may pop an event
//! before its t1 is pushed, and then owes that stamp (it discards it
//! later, see [`SimTraceWriter::set_publish_stamps`]). A full publish ring
//! (never expected, same capacity) drops t1 rather than block. A full
//! input ring takes neither the event nor either stamp (the existing
//! retain / drop rules apply). Without stamping nothing changes: no side
//! ring, no clock read.
//!
//! FPS counter (KP-238): the FPS counter host action (keyboard `F`,
//! [`keymap::FPS_COUNTER_SCANCODE`]) is consumed the same way and toggles
//! the session flag connected with [`EventForwarder::set_fps_counter`]
//! (shared with the render thread); it never touches the pause.
//!
//! Pause (KP-223): with a pause state ([`EventForwarder::set_pause`]) the
//! Pause host action (keyboard `P` / `Pause`, gamepad Back;
//! [`keymap::key_host_action`], [`keymap::button_host_action`]) toggles the
//! manual pause reason before the input router sees it (never a cabinet
//! input, never forwarded; without a pause state it is still consumed).
//! With the menu closed, the router receives D-pad down unchanged. Both
//! shipped gamepad profiles bind it to Tilt. The playfield window's focus and
//! minimise events drive the focus reason at every [`EventForwarder::poll`]
//! (after the whole event batch, so focus moving between the app's own
//! windows never pauses): it is set while `[game] pause_on_focus_loss` is on
//! and the playfield window is minimised, or no window of the app has focus
//! after one had it. While the game is held the forwarder sends no cabinet
//! event to the input ring (the bounded ring cannot overflow however long
//! the pause; the router's held state still tracks every button), and when
//! the hold ends it sends, stamped at that moment, only the differences
//! between what the simulation was last given and the current input state
//! ([`reconcile`]). When the menu closes, held analog axes are sent the same
//! way, whether or not the menu paused the game.
//!
//! [`SimTraceWriter::set_publish_stamps`]: crate::orchestrator::trace::SimTraceWriter::set_publish_stamps

use super::INPUT_RING_CAPACITY;
use super::input_router::{InputRouter, gamepad_button};
use super::keymap;
use super::keymap::CameraAction;
use crate::orchestrator::pause::{PauseReason, PauseState, SimInputs, reconcile};
use crate::ui::menu::{is_menu_rescan_button, is_menu_rescan_key};
use crate::ui::{
    CameraPreset, MenuController, MenuInput, SettingChange, is_menu_toggle_button,
    is_menu_toggle_key,
};
use arrayvec::ArrayVec;
use pin_core::spsc::{SpscConsumer, SpscProducer};
use pin_core::{CabinetAxis, CabinetInput, InputEvent, InputEventKind};
use pin_render::topology::{WindowEvent, WindowEventKind};
use sdl3::event::{Event, WindowEvent as SdlWindowEvent};
use sdl3::joystick::JoystickId;
use std::sync::Arc;

/// The meaning of one SDL event for the engine.
#[derive(Copy, Clone, Debug, PartialEq)]
pub enum Translated {
    /// A cabinet input event for the sim thread.
    Input(InputEvent),
    /// A window event for the render thread (keyed by SDL window id).
    Window {
        /// SDL event timestamp, nanoseconds.
        timestamp_ns: u64,
        /// SDL window id.
        window_id: u32,
        /// The event.
        kind: WindowEventKind,
    },
    /// The application should quit.
    Quit,
    /// Displays were added, removed or changed: re-query and re-plan.
    DisplaysChanged,
    /// A gamepad was connected; the platform opens it.
    GamepadAdded(JoystickId),
    /// A gamepad was disconnected; the platform closes it.
    GamepadRemoved(JoystickId),
    /// Not relevant to the engine.
    Ignored,
}

fn window_kind(e: SdlWindowEvent) -> Option<WindowEventKind> {
    let size = |w: i32, h: i32| (w.max(0) as u32, h.max(0) as u32);
    Some(match e {
        SdlWindowEvent::Resized(w, h) => {
            let (w, h) = size(w, h);
            WindowEventKind::Resized { w, h }
        }
        SdlWindowEvent::PixelSizeChanged(w, h) => {
            let (w, h) = size(w, h);
            WindowEventKind::PixelSizeChanged { w, h }
        }
        SdlWindowEvent::Moved(x, y) => WindowEventKind::Moved { x, y },
        SdlWindowEvent::DisplayChanged(d) => WindowEventKind::DisplayChanged {
            display_id: d as u32,
        },
        SdlWindowEvent::Shown => WindowEventKind::Shown,
        SdlWindowEvent::Hidden => WindowEventKind::Hidden,
        SdlWindowEvent::Exposed => WindowEventKind::Exposed,
        SdlWindowEvent::Minimized => WindowEventKind::Minimized,
        SdlWindowEvent::Maximized => WindowEventKind::Maximized,
        SdlWindowEvent::Restored => WindowEventKind::Restored,
        SdlWindowEvent::Occluded => WindowEventKind::Occluded,
        SdlWindowEvent::FocusGained => WindowEventKind::FocusGained,
        SdlWindowEvent::FocusLost => WindowEventKind::FocusLost,
        SdlWindowEvent::CloseRequested => WindowEventKind::CloseRequested,
        SdlWindowEvent::EnterFullscreen => WindowEventKind::EnterFullscreen,
        SdlWindowEvent::LeaveFullscreen => WindowEventKind::LeaveFullscreen,
        SdlWindowEvent::None
        | SdlWindowEvent::MouseEnter
        | SdlWindowEvent::MouseLeave
        | SdlWindowEvent::HitTest(..)
        | SdlWindowEvent::ICCProfChanged => return None,
    })
}

/// Translates one SDL event using the default keymap. The SDL nanosecond
/// timestamp is carried over unchanged. Key repeats are ignored.
pub fn translate(event: &Event) -> Translated {
    let ts = event.get_timestamp();
    match *event {
        Event::Quit { .. } | Event::AppTerminating { .. } => Translated::Quit,
        Event::KeyDown {
            scancode: Some(sc),
            repeat: false,
            ..
        } => keymap::key_input(sc).map_or(Translated::Ignored, |i| {
            Translated::Input(InputEvent::button(ts, i, true))
        }),
        Event::KeyUp {
            scancode: Some(sc),
            repeat: false,
            ..
        } => keymap::key_input(sc).map_or(Translated::Ignored, |i| {
            Translated::Input(InputEvent::button(ts, i, false))
        }),
        Event::GamepadButtonDown { button, .. } => keymap::gamepad_button_input(button)
            .map_or(Translated::Ignored, |i| {
                Translated::Input(InputEvent::button(ts, i, true))
            }),
        Event::GamepadButtonUp { button, .. } => keymap::gamepad_button_input(button)
            .map_or(Translated::Ignored, |i| {
                Translated::Input(InputEvent::button(ts, i, false))
            }),
        Event::GamepadAxisMotion { axis, value, .. } => keymap::gamepad_axis_input(axis, value)
            .map_or(Translated::Ignored, |(a, v)| {
                Translated::Input(InputEvent::axis(ts, a, v))
            }),
        Event::GamepadAdded { which, .. } => Translated::GamepadAdded(which),
        Event::GamepadRemoved { which, .. } => Translated::GamepadRemoved(which),
        Event::Window {
            window_id,
            win_event,
            ..
        } => window_kind(win_event).map_or(Translated::Ignored, |kind| Translated::Window {
            timestamp_ns: ts,
            window_id,
            kind,
        }),
        Event::Display { .. } => Translated::DisplaysChanged,
        _ => Translated::Ignored,
    }
}

/// Counters kept by [`EventForwarder`].
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct ForwardStats {
    /// Input events pushed into the input ring.
    pub input_forwarded: u64,
    /// Input events dropped because the input ring was full.
    pub input_dropped: u64,
    /// Window events pushed into the window ring.
    pub window_forwarded: u64,
    /// Window events dropped because the window ring was full.
    pub window_dropped: u64,
    /// Window events for windows that are not registered.
    pub window_unknown: u64,
}

/// Capacity of the retained-release store: one entry per cabinet button and
/// per cabinet axis (later releases of the same button or resets of the same
/// axis coalesce into the existing entry, so it cannot overflow).
pub const MAX_RETAINED_RELEASES: usize = CabinetInput::COUNT + CabinetAxis::ALL.len();

/// What a retained event releases (its coalescing key).
#[derive(Copy, Clone, PartialEq, Eq)]
enum ReleaseKey {
    Button(CabinetInput),
    Axis(CabinetAxis),
}

/// The key of `ev` when it is a release (button up) or an axis reset
/// (value 0.0); `None` for presses and non-zero axis motion.
fn release_key(ev: &InputEvent) -> Option<ReleaseKey> {
    match ev.kind {
        InputEventKind::Button {
            input,
            pressed: false,
        } => Some(ReleaseKey::Button(input)),
        InputEventKind::Axis { axis, value: 0.0 } => Some(ReleaseKey::Axis(axis)),
        _ => None,
    }
}

/// Capacity of the receipt-stamp side ring: the app's input ring
/// ([`INPUT_RING_CAPACITY`]) plus 4, so the stamp ring is never full while
/// the input ring has room (between the consumer's event pop and its stamp
/// pop the stamp ring holds at most one stamp more than the input ring).
pub const RECEIPT_STAMP_RING_CAPACITY: usize = INPUT_RING_CAPACITY + 4;

/// The producer ends of the receipt-stamp (t0) and publish-stamp (t1)
/// rings and the clock they read.
struct Stamper {
    ring: SpscProducer<u64>,
    /// Publish stamps: the clock read after each event push (#374).
    published: SpscProducer<u64>,
    clock: fn() -> u64,
}

/// The producer end of the input ring plus the releases it rejected (module
/// docs). Fixed capacity: pushing never allocates.
struct InputPath {
    ring: SpscProducer<InputEvent>,
    /// Releases and axis resets the ring rejected, oldest first, at most one
    /// per [`ReleaseKey`].
    retained: ArrayVec<InputEvent, MAX_RETAINED_RELEASES>,
    /// The receipt stamps (`None`: stamping disabled, the default).
    stamper: Option<Stamper>,
    // Exactly one marker per accepted event. Never guess digital origin
    // from an axis value (an analog device can report the same number).
    presses: Option<SpscProducer<Option<pin_input::NudgeDirection>>>,
    /// What the simulation was given: every event enqueued or retained for
    /// a retry (KP-223), except digital nudge presses: a pulse returns to
    /// 0 by itself on the sim clock, so it is never a state to restore.
    given: SimInputs,
    /// The input state as the events say: `given` plus what arrived while
    /// gated.
    current: SimInputs,
    /// The game is held: nothing is pushed, events only update `current`.
    gated: bool,
    /// Events held back while gated.
    suppressed: u64,
}

impl InputPath {
    fn new(ring: SpscProducer<InputEvent>) -> Self {
        Self {
            ring,
            retained: ArrayVec::new(),
            stamper: None,
            presses: None,
            given: SimInputs::NEUTRAL,
            current: SimInputs::NEUTRAL,
            gated: false,
            suppressed: 0,
        }
    }

    /// Pushes `ev` into the ring; with stamping, the receipt stamp (the
    /// clock read now) goes into the side ring first, and only when the
    /// input ring has room, and after the event push the publish stamp (the
    /// clock read again) goes into the publish ring (module docs). `false`
    /// when the ring took nothing.
    fn send(&mut self, ev: InputEvent, press: Option<pin_input::NudgeDirection>) -> bool {
        // `is_full` can only err towards "full" (the consumer may be
        // popping), never towards room: this producer is the ring's only
        // writer, so with room here the event push below cannot fail.
        if self.ring.is_full()
            || self.presses.as_ref().is_some_and(SpscProducer::is_full)
            || self
                .stamper
                .as_mut()
                .is_some_and(|st| st.ring.push((st.clock)()).is_err())
        {
            return false;
        }
        if let Some(tags) = &mut self.presses {
            let _ = tags.push(press);
        }
        let pushed = self.ring.push(ev).is_ok();
        debug_assert!(pushed, "input ring had room for the stamped event");
        if pushed && let Some(st) = &mut self.stamper {
            // The publish stamp (#374): read after the event is visible, so
            // it bounds the event's publication from above. Never block: a
            // full publish ring drops it (the trace writer treats a missing
            // stamp as owed).
            let _ = st.published.push((st.clock)());
        }
        pushed
    }

    /// Pushes retained events, oldest first, until the ring rejects one.
    /// `true` when none is left.
    fn retry(&mut self, stats: &mut ForwardStats) -> bool {
        let mut sent = 0;
        for i in 0..self.retained.len() {
            let ev = self.retained[i];
            if !self.send(ev, None) {
                break;
            }
            stats.input_forwarded += 1;
            sent += 1;
        }
        self.retained.drain(..sent);
        self.retained.is_empty()
    }

    /// Keeps the release `ev` (key `key`) for a later retry; a release of
    /// the same button or a reset of the same axis already retained keeps
    /// its place and timestamp.
    fn retain(&mut self, key: ReleaseKey, ev: InputEvent) {
        if self.retained.iter().any(|r| release_key(r) == Some(key)) {
            return;
        }
        // Cannot fail: one entry per key, `MAX_RETAINED_RELEASES` keys.
        let _ = self.retained.try_push(ev);
    }

    /// Pushes `ev` after every retained event; a release or reset that
    /// cannot go yet is retained, anything else that cannot go is dropped.
    /// `true` when this call enqueued `ev` into the ring (`false`: retained
    /// or dropped).
    ///
    /// While gated (the game is held, KP-223) nothing is pushed: `ev` only
    /// updates the current input state, and `false` is returned. A digital
    /// nudge (`press` set) is a short pulse, not a state: made while gated
    /// it is lost.
    fn push(
        &mut self,
        stats: &mut ForwardStats,
        ev: InputEvent,
        press: Option<pin_input::NudgeDirection>,
    ) -> bool {
        if self.gated {
            if press.is_none() {
                self.current.apply(&ev);
            }
            self.suppressed += 1;
            return false;
        }
        let clear = self.retry(stats);
        if clear && self.send(ev, press) {
            stats.input_forwarded += 1;
            if press.is_none() {
                self.given.apply(&ev);
                self.current.apply(&ev);
            }
            return true;
        }
        match release_key(&ev) {
            Some(key) => {
                self.retain(key, ev);
                self.given.apply(&ev);
                self.current.apply(&ev);
            }
            None => stats.input_dropped += 1,
        }
        false
    }
}

/// Pushes translated events into the input ring (→ sim) and the window ring
/// (→ render).
pub struct EventForwarder {
    input: InputPath,
    window: SpscProducer<WindowEvent>,
    /// SDL window id of each `TopologyPlan` window, by plan index.
    window_ids: ArrayVec<u32, 3>,
    stats: ForwardStats,
    /// Profile-based input path (`None`: the 1.3 keymap).
    router: Option<InputRouter>,
    /// The in-game menu (`None`: no menu, cabinet events go straight to
    /// the input ring).
    menu: Option<MenuController>,
    /// The receipt-stamp clock (`None`: stamping disabled).
    stamp_clock: Option<fn() -> u64>,
    /// The consumer end of the current stamp ring, until taken.
    stamp_rx: Option<SpscConsumer<u64>>,
    /// The consumer end of the current publish-stamp ring, until taken.
    publish_rx: Option<SpscConsumer<u64>>,
    /// The app's pause state (KP-223; `None`: never paused).
    pause: Option<Arc<PauseState>>,
    /// The session's FPS counter flag (KP-238; `None`: the key is still
    /// consumed, nothing toggles).
    fps_counter: Option<Arc<std::sync::atomic::AtomicBool>>,
    /// Focus and minimise state of the registered windows (KP-223).
    focus: FocusTracker,
    /// Whether focus loss may pause at all (`false` in bounded runs).
    focus_pause: bool,
    /// The input ring leads to a new simulation that was not yet sent what
    /// the player holds ([`EventForwarder::replace_channels`]).
    new_sim: bool,
    /// The menu was open since the simulation last got the held axes: it
    /// was given neutral axes at the opening and no move made meanwhile.
    axes_stale: bool,
}

/// Focus of the app's windows, from their window events (KP-223).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
struct FocusTracker {
    /// Registered windows (plan index bits) that have keyboard focus.
    focused: u8,
    /// A window of the app had focus at least once.
    seen: bool,
    /// The playfield window (plan index 0) is minimised.
    minimized: bool,
}

impl FocusTracker {
    fn on_event(&mut self, window: usize, kind: WindowEventKind) {
        let bit = 1u8 << window.min(7);
        match kind {
            WindowEventKind::FocusGained => {
                self.focused |= bit;
                self.seen = true;
            }
            WindowEventKind::FocusLost => self.focused &= !bit,
            WindowEventKind::Minimized if window == 0 => self.minimized = true,
            WindowEventKind::Restored if window == 0 => self.minimized = false,
            _ => {}
        }
    }

    /// The app lost focus: the playfield window is minimised, or no window
    /// of the app has focus after one had it.
    fn lost(&self) -> bool {
        self.minimized || (self.seen && self.focused == 0)
    }
}

impl EventForwarder {
    /// A forwarder writing into the given ring producers.
    pub fn new(input: SpscProducer<InputEvent>, window: SpscProducer<WindowEvent>) -> Self {
        Self {
            input: InputPath::new(input),
            window,
            window_ids: ArrayVec::new(),
            stats: ForwardStats::default(),
            router: None,
            menu: None,
            stamp_clock: None,
            stamp_rx: None,
            publish_rx: None,
            pause: None,
            fps_counter: None,
            focus: FocusTracker::default(),
            focus_pause: true,
            new_sim: false,
            axes_stale: false,
        }
    }

    /// Allows (`true`, the default) or forbids focus loss and minimising to
    /// pause the game, whatever `[game] pause_on_focus_loss` says. The app
    /// forbids it in bounded runs (`RunLimits::is_bounded`: `--run-frames`,
    /// `--run-ticks`, `--run-ms`), which must run to their end unattended;
    /// forbidding it clears a focus reason at the next [`poll`](Self::poll).
    /// The Pause input and the menu still pause.
    pub fn set_focus_pause(&mut self, allowed: bool) {
        self.focus_pause = allowed;
    }

    /// Whether focus loss may pause ([`set_focus_pause`](Self::set_focus_pause)).
    pub fn focus_pause(&self) -> bool {
        self.focus_pause
    }

    /// Connects the app's pause state (KP-223, module docs): the Pause host
    /// action toggles its manual reason, [`poll`](Self::poll) drives its
    /// focus reason and resume countdown, and while it holds the game no
    /// cabinet event reaches the input ring; at resume the input
    /// differences are sent ([`reconcile`]).
    pub fn set_pause(&mut self, pause: Arc<PauseState>) {
        self.pause = Some(pause);
    }

    /// The connected pause state ([`set_pause`](Self::set_pause)).
    pub fn pause(&self) -> Option<&Arc<PauseState>> {
        self.pause.as_ref()
    }

    /// Connects the session's FPS counter flag (KP-238), shared with the
    /// render thread: the FPS counter host action
    /// ([`keymap::HostAction::ToggleFpsCounter`]) toggles it on every
    /// non-repeat press. It is never written to `config.toml`.
    pub fn set_fps_counter(&mut self, flag: Arc<std::sync::atomic::AtomicBool>) {
        self.fps_counter = Some(flag);
    }

    /// The connected FPS counter flag ([`set_fps_counter`](Self::set_fps_counter)).
    pub fn fps_counter(&self) -> Option<&Arc<std::sync::atomic::AtomicBool>> {
        self.fps_counter.as_ref()
    }

    /// Cabinet events held back while the game was held (KP-223).
    pub fn paused_suppressed(&self) -> u64 {
        self.input.suppressed
    }

    /// What the simulation was last given (every event enqueued, or
    /// retained for a retry, since the last channel change), except
    /// digital nudge pulses, which end by themselves.
    pub fn sim_given(&self) -> SimInputs {
        self.input.given
    }

    /// Whether cabinet events are currently held back (the game is held).
    pub fn input_gated(&self) -> bool {
        self.input.gated
    }

    /// Follows the pause state at `now_ns` (KP-223): closes the input gate
    /// when the game became held; when the hold has ended, opens it and
    /// sends the differences between what the simulation was last given
    /// and the current input state, stamped `now_ns`: with the menu
    /// closed the target buttons are the router's held buttons (the
    /// current state without a router) less those whose press the menu
    /// consumed (they need a new press), and every event goes through the
    /// menu (which remembers what the sim holds); with it open nothing is
    /// held for the sim. Axes resume at their latest value.
    ///
    /// Opening the menu gave the simulation neutral axes and the open menu
    /// consumed every move, so once the menu is closed and the game not
    /// held the axes the router holds are sent, also when the menu did not
    /// hold the game. Buttons are then left alone: they need a new press.
    /// Without a router the axes stay neutral until they move.
    ///
    /// A new simulation ([`replace_channels`](Self::replace_channels)) gets
    /// the same differences, with the axes the router holds, as soon as the
    /// game is not held and the menu is closed.
    fn sync_pause(&mut self, now_ns: u64) {
        let menu_open = self.menu.as_ref().is_some_and(MenuController::is_open);
        self.axes_stale |= menu_open;
        if self.pause.as_ref().is_some_and(|p| p.is_held()) {
            self.input.gated = true;
            return;
        }
        let was_gated = std::mem::replace(&mut self.input.gated, false);
        let new_sim = self.new_sim && !menu_open;
        let axes_stale = self.axes_stale && !menu_open;
        if !was_gated && !new_sim && !axes_stale {
            return;
        }
        let mut target = self.input.current;
        if new_sim || axes_stale {
            self.new_sim = false;
            self.axes_stale = false;
            if let Some(r) = self.router.as_ref() {
                target.axes = r.held_axes();
                // Also where the simulation already has the value and no
                // event below records it.
                self.input.current.axes = target.axes;
            }
        }
        target.buttons = if menu_open {
            0
        } else if !was_gated && !new_sim {
            self.input.given.buttons
        } else {
            self.router
                .as_ref()
                .map_or(target.buttons, |r| r.held().pressed_mask())
        };
        let menu_buttons = self.menu.as_ref().map_or(0, |m| m.menu().menu_buttons());
        target.buttons &= !menu_buttons;
        let given = self.input.given;
        let (input, stats, menu) = (&mut self.input, &mut self.stats, &mut self.menu);
        reconcile(&given, &target, now_ns, &mut |ev| match menu.as_mut() {
            Some(m) if !m.is_open() => m.route(ev, &mut |e| {
                Self::push_input(input, stats, e);
            }),
            _ => {
                Self::push_input(input, stats, ev);
            }
        });
        if let Some(m) = menu.as_mut() {
            let state = m.menu_state_mut();
            state.set_menu_buttons(menu_buttons);
            if !state.is_open() {
                state.note_sim_holds(&input.given);
            }
        }
    }

    /// The host key or button of `event` and whether it is a non-repeat
    /// press (`None`: not a host key or button). Releases and repeats are
    /// host events too (swallowed), with `false`.
    fn host_event(event: &Event) -> Option<(keymap::HostAction, bool)> {
        match *event {
            Event::KeyDown {
                scancode: Some(sc),
                repeat,
                ..
            } => keymap::key_host_action(sc as u32).map(|a| (a, !repeat)),
            Event::KeyUp {
                scancode: Some(sc), ..
            } => keymap::key_host_action(sc as u32).map(|a| (a, false)),
            Event::GamepadButtonDown { button, .. } => gamepad_button(button)
                .and_then(keymap::button_host_action)
                .map(|a| (a, true)),
            Event::GamepadButtonUp { button, .. } => gamepad_button(button)
                .and_then(keymap::button_host_action)
                .map(|a| (a, false)),
            _ => None,
        }
    }

    /// The host actions (module docs), consumed before the input router:
    /// a non-repeat press of the Pause action toggles the manual pause
    /// reason (with a pause state), one of the FPS counter action
    /// (KP-238) toggles the session's FPS counter flag (with one
    /// connected, [`set_fps_counter`](Self::set_fps_counter)); releases and
    /// repeats are swallowed. Each action acts only on its own state.
    /// `true` when `event` was a host key or button.
    fn host_action(&mut self, event: &Event) -> bool {
        let Some((action, press)) = Self::host_event(event) else {
            return false;
        };
        if !press {
            return true;
        }
        match action {
            keymap::HostAction::Pause => {
                if let Some(p) = &self.pause {
                    #[cfg(any(target_os = "linux", target_os = "macos"))]
                    if !p.has_reason(PauseReason::Manual)
                        && let Some(menu) = &self.menu
                    {
                        menu.retire_feedback();
                    }
                    p.toggle(PauseReason::Manual);
                    self.sync_pause(event.get_timestamp());
                }
            }
            keymap::HostAction::ToggleFpsCounter => {
                if let Some(f) = &self.fps_counter {
                    f.fetch_xor(true, std::sync::atomic::Ordering::AcqRel);
                }
            }
        }
        true
    }

    /// Starts stamping (#147): creates a receipt-stamp ring of
    /// `RECEIPT_STAMP_RING_CAPACITY` and, from now on, reads `clock` (the
    /// app passes `SDL_GetTicksNS`) at each push into the input ring and
    /// pushes that stamp into the side ring first (module docs). Its
    /// consumer is handed out once by
    /// [`take_receipt_stamps`](Self::take_receipt_stamps), and must be
    /// drained one stamp per event the sim pops
    /// ([`SimTraceWriter::set_receipt_stamps`](crate::orchestrator::trace::SimTraceWriter::set_receipt_stamps)).
    /// It also creates the publish-stamp ring (same capacity, #374): the
    /// clock read again after each event push, handed out once by
    /// [`take_publish_stamps`](Self::take_publish_stamps).
    /// Calling it again replaces both rings. Allocates the rings now;
    /// pushing never allocates.
    pub fn enable_receipt_stamps(&mut self, clock: fn() -> u64) {
        self.stamp_clock = Some(clock);
        self.install_stamp_ring(clock);
    }

    /// Fresh receipt- and publish-stamp rings for the current input ring.
    fn install_stamp_ring(&mut self, clock: fn() -> u64) {
        let (tx, rx) = pin_core::spsc::channel(RECEIPT_STAMP_RING_CAPACITY);
        let (ptx, prx) = pin_core::spsc::channel(RECEIPT_STAMP_RING_CAPACITY);
        self.input.stamper = Some(Stamper {
            ring: tx,
            published: ptx,
            clock,
        });
        self.stamp_rx = Some(rx);
        self.publish_rx = Some(prx);
    }

    /// The consumer end of the receipt-stamp ring, once (`None` when
    /// stamping is disabled or the consumer was already taken). After a
    /// [`replace_channels`](Self::replace_channels) the new ring's consumer
    /// can be taken.
    pub fn take_receipt_stamps(&mut self) -> Option<SpscConsumer<u64>> {
        self.stamp_rx.take()
    }

    /// The consumer end of the publish-stamp ring (#374), once
    /// (`None` when stamping is disabled or the consumer was already
    /// taken). Each event pushed into the input ring is followed by one
    /// publish stamp: the clock read right after the event push, an upper
    /// bound on when the sim could first see the event (module docs). Hand
    /// it to
    /// [`SimTraceWriter::set_publish_stamps`](crate::orchestrator::trace::SimTraceWriter::set_publish_stamps).
    /// After a [`replace_channels`](Self::replace_channels) the new ring's
    /// consumer can be taken.
    pub fn take_publish_stamps(&mut self) -> Option<SpscConsumer<u64>> {
        self.publish_rx.take()
    }

    /// Re-points the forwarder at new rings (the table browser restarts the
    /// engine threads on a table swap, issue #85): events forwarded after
    /// this call go to `input` and `window` only. The menu, the router (and
    /// its held inputs and gamepads), the registered windows and the
    /// counters are kept; the old producers are dropped, and so are any
    /// releases retained for the old ring (the simulation that saw their
    /// presses is gone). The new simulation was given nothing, so the next
    /// [`poll`](Self::poll) or [`forward`](Self::forward) with the menu
    /// closed and the game not held sends it the buttons and axes the
    /// router holds. With receipt stamping enabled a fresh pair of
    /// stamp rings is created for the new input ring (the old ones, and
    /// untaken old consumers, are dropped); take their consumers with
    /// [`take_receipt_stamps`](Self::take_receipt_stamps) and
    /// [`take_publish_stamps`](Self::take_publish_stamps).
    pub fn replace_channels(
        &mut self,
        input: SpscProducer<InputEvent>,
        window: SpscProducer<WindowEvent>,
    ) {
        self.input = InputPath::new(input);
        // The new simulation was given nothing; a hold still in force keeps
        // the gate closed until the resume reconciles against that.
        self.input.gated = self.pause.as_ref().is_some_and(|p| p.is_held());
        self.new_sim = true;
        self.window = window;
        if let Some(clock) = self.stamp_clock {
            self.install_stamp_ring(clock);
        }
    }

    /// Pair a fresh input FIFO with the sim clock. Install the returned
    /// scheduler on its SimLoop before pumping events, also after a swap.
    /// A tag is published before its event and popped immediately after it,
    /// so one extra slot covers the consumer between those two pops.
    pub fn clock_nudges(&mut self) -> crate::orchestrator::TimedNudges {
        let (tx, rx) = pin_core::spsc::channel(self.input.ring.capacity() + 1);
        self.input.presses = Some(tx);
        crate::orchestrator::TimedNudges::new(rx)
    }

    /// Puts the in-game menu between the router and the input ring.
    /// `Esc` and the controller menu button toggle the menu. While it is
    /// open, cabinet events drive the menu and never reach the simulation.
    pub fn set_menu(&mut self, menu: MenuController) {
        self.menu = Some(menu);
    }

    /// The menu, if set.
    pub fn menu(&self) -> Option<&MenuController> {
        self.menu.as_ref()
    }

    /// The menu, if set (e.g. to take its config changes).
    pub fn menu_mut(&mut self) -> Option<&mut MenuController> {
        self.menu.as_mut()
    }

    /// Removes and returns the menu (the forwarder then behaves as without
    /// one).
    pub fn take_menu(&mut self) -> Option<MenuController> {
        self.menu.take()
    }

    /// An input event for the ring: through the menu when there is one.
    fn deliver(
        input: &mut InputPath,
        stats: &mut ForwardStats,
        menu: Option<&mut MenuController>,
        ev: InputEvent,
    ) {
        match menu {
            Some(m) => m.route(ev, &mut |e| {
                Self::push_input(input, stats, e);
            }),
            None => {
                Self::push_input(input, stats, ev);
            }
        }
    }

    /// With a menu: handles the toggle key / button (and swallows their
    /// releases and repeats). `true` when `event` was such an event.
    fn menu_toggle(&mut self, event: &Event) -> bool {
        let Some(menu) = self.menu.as_mut() else {
            return false;
        };
        let (down, repeat) = match *event {
            Event::KeyDown {
                scancode: Some(sc),
                repeat,
                ..
            } if is_menu_toggle_key(sc as u32) => (true, repeat),
            Event::KeyUp {
                scancode: Some(sc), ..
            } if is_menu_toggle_key(sc as u32) => (false, false),
            Event::GamepadButtonDown { button, .. }
                if gamepad_button(button).is_some_and(is_menu_toggle_button) =>
            {
                (true, false)
            }
            Event::GamepadButtonUp { button, .. }
                if gamepad_button(button).is_some_and(is_menu_toggle_button) =>
            {
                (false, false)
            }
            _ => return false,
        };
        if down && !repeat {
            let (input, stats) = (&mut self.input, &mut self.stats);
            menu.toggle(event.get_timestamp(), &mut |e| {
                Self::push_input(input, stats, e);
            });
        }
        true
    }

    /// With an open menu, I toggles the apron reader. For rescan a non-repeat
    /// press applies [`MenuInput::Rescan`]; releases and repeats are
    /// swallowed. `true` when `event` was such an event and the menu is
    /// open; with the menu closed (or no menu) nothing is consumed.
    fn menu_shortcut(&mut self, event: &Event) -> bool {
        let Some(menu) = self.menu.as_mut().filter(|m| m.is_open()) else {
            return false;
        };
        let mut action = MenuInput::Rescan;
        let press = match *event {
            Event::KeyDown {
                scancode: Some(sdl3::keyboard::Scancode::I),
                repeat,
                ..
            } => {
                action = MenuInput::Apron;
                !repeat
            }
            Event::KeyUp {
                scancode: Some(sdl3::keyboard::Scancode::I),
                ..
            } => false,
            Event::KeyDown {
                scancode: Some(sc),
                repeat,
                ..
            } if is_menu_rescan_key(sc as u32) => !repeat,
            Event::KeyUp {
                scancode: Some(sc), ..
            } if is_menu_rescan_key(sc as u32) => false,
            Event::GamepadButtonDown { button, .. }
                if gamepad_button(button).is_some_and(is_menu_rescan_button) =>
            {
                true
            }
            Event::GamepadButtonUp { button, .. }
                if gamepad_button(button).is_some_and(is_menu_rescan_button) =>
            {
                false
            }
            _ => return false,
        };
        if press {
            let (input, stats) = (&mut self.input, &mut self.stats);
            menu.apply(action, event.get_timestamp(), &mut |e| {
                Self::push_input(input, stats, e);
            });
        }
        true
    }

    /// Routes cabinet input through `router` (device profiles and
    /// [`HeldInputs`](super::HeldInputs)) instead of the 1.3 keymap.
    pub fn set_router(&mut self, router: InputRouter) {
        self.router = Some(router);
    }

    /// Replaces the input router (a live input-profile change, issue #84).
    /// Everything the old router holds is released first, at `ts_ns`, through
    /// the same path as [`poll`](Self::poll) (the menu, then the input ring),
    /// so the ring holds those releases before any event of `router` and no
    /// input stays held in the simulation, the menu's live readings or a
    /// router. Without an old router this is [`set_router`](Self::set_router).
    pub fn replace_router(&mut self, ts_ns: u64, router: InputRouter) {
        let Self {
            input,
            stats,
            router: old,
            menu,
            ..
        } = self;
        if let Some(r) = old.as_mut() {
            r.release_all(ts_ns, &mut |ev| {
                Self::deliver(input, stats, menu.as_mut(), ev);
            });
        }
        *old = Some(router);
    }

    /// The input router, if set.
    pub fn router(&self) -> Option<&InputRouter> {
        self.router.as_ref()
    }

    /// The input router, if set (e.g. to change a device profile).
    pub fn router_mut(&mut self) -> Option<&mut InputRouter> {
        self.router.as_mut()
    }

    /// Pushes `ev` into the input ring behind any retained releases (see
    /// the [module docs](self)). `true` when `ev` was enqueued.
    fn push_input(input: &mut InputPath, stats: &mut ForwardStats, ev: InputEvent) -> bool {
        input.push(stats, ev, None)
    }

    /// Releases and axis resets the input ring rejected that are still
    /// waiting to be pushed (oldest first).
    pub fn retained_releases(&self) -> &[InputEvent] {
        &self.input.retained
    }

    /// A gamepad was connected (the platform passes its SDL GUID): the
    /// router picks its profile. No effect without a router.
    pub fn gamepad_added(&mut self, which: u32, guid: Option<pin_input::SdlGuid>) {
        if let Some(r) = self.router.as_mut() {
            let _ = r.add_gamepad(which, guid);
        }
    }

    /// Time-driven input at `now_ns` (SDL ns clock): retries releases the
    /// input ring rejected (with their original timestamps), then handles
    /// pending inputs and standalone nudge previews. In the app the sim
    /// clock handles pulse expiry even between polls. Called by [`Platform::pump`](super::Platform::pump)
    /// every iteration.
    pub fn poll(&mut self, now_ns: u64) {
        let Self {
            input,
            stats,
            router,
            menu,
            ..
        } = self;
        input.retry(stats);
        if let Some(r) = router.as_mut() {
            // During play the sim owns digital expirations. Poll the
            // wall-clock preview only while the menu consumes it.
            if input.presses.is_some() && !menu.as_ref().is_some_and(|m| m.menu().is_open()) {
                r.flush_pending(now_ns, &mut |ev| {
                    Self::deliver(input, stats, menu.as_mut(), ev)
                });
            } else {
                r.poll(now_ns, &mut |ev| {
                    Self::deliver(input, stats, menu.as_mut(), ev)
                });
            }
        }
        if let Some(p) = self.pause.as_ref() {
            let on = self.focus_pause
                && self
                    .menu
                    .as_ref()
                    .is_none_or(|m| m.config().game.pause_on_focus_loss)
                && self.focus.lost();
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if on
                && !p.has_reason(PauseReason::Focus)
                && let Some(menu) = &self.menu
            {
                menu.retire_feedback();
            }
            p.set_reason(PauseReason::Focus, on);
            p.advance_countdown(now_ns);
        }
        self.sync_pause(now_ns);
        self.update_readings();
    }

    /// Shows the router's plunger and nudge in the menu's input panel.
    fn update_readings(&mut self) {
        if let (Some(m), Some(r)) = (self.menu.as_mut(), self.router.as_ref()) {
            m.set_live_readings(r);
        }
    }

    /// Sets the SDL window ids of the plan's windows, in plan order; window
    /// events carry the plan index. At most three ids are kept.
    pub fn register_windows(&mut self, sdl_window_ids: &[u32]) {
        self.window_ids.clear();
        for id in sdl_window_ids.iter().take(3) {
            self.window_ids.push(*id);
        }
    }

    /// Counters so far.
    pub fn stats(&self) -> ForwardStats {
        self.stats
    }

    /// Translates `event` and pushes it into the matching ring. Returns the
    /// translation so the caller can act on the remaining kinds (quit,
    /// gamepads, display changes).
    ///
    /// With a menu ([`set_menu`](Self::set_menu)), a non-repeat `Esc` key
    /// press or controller menu button press toggles it (any releases go
    /// into the input ring with that event's timestamp) and returns
    /// [`Translated::Ignored`], as do their releases and repeats; while it
    /// is open the rescan key / button applies [`MenuInput::Rescan`] the
    /// same way (returning [`Translated::Ignored`]); every
    /// cabinet event goes through [`MenuController::route`], and the
    /// returned [`Translated::Input`] is the last event that reached the
    /// ring ([`Translated::Ignored`] when the menu consumed them all, or the
    /// ring rejected them: dropped, or a release retained for a retry).
    pub fn forward(&mut self, event: &Event) -> Translated {
        let t = self.forward_inner(event);
        // A menu toggle may have set or cleared the menu's pause reason.
        self.sync_pause(event.get_timestamp());
        self.update_readings();
        t
    }

    fn forward_inner(&mut self, event: &Event) -> Translated {
        self.input.retry(&mut self.stats);
        if self.menu_toggle(event) || self.menu_shortcut(event) || self.host_action(event) {
            return Translated::Ignored;
        }
        let t = translate(event);
        if let Some(router) = self.router.as_mut() {
            let (input, stats, menu) = (&mut self.input, &mut self.stats, &mut self.menu);
            // The settings' plunger calibration, whichever router is in use
            // and whenever it was edited.
            if let Some(m) = menu.as_ref() {
                router.set_plunger_config(m.config().calibration.plunger.to_config());
            }
            let mut last = None;
            let clocked = input.presses.is_some();
            let mut route = |ev| match menu.as_mut() {
                Some(m) => m.route(ev, &mut |e| {
                    if Self::push_input(input, stats, e) {
                        last = Some(e);
                    }
                }),
                None => {
                    if Self::push_input(input, stats, ev) {
                        last = Some(ev);
                    }
                }
            };
            let handled = if clocked {
                let (handled, press) = router.route_clocked(event, &mut route);
                if let Some((ev, dir)) = press {
                    let mut push = |e| {
                        if input.push(stats, e, Some(dir)) {
                            last = Some(e);
                        }
                    };
                    if let Some(m) = menu.as_mut() {
                        m.route(ev, &mut push);
                    } else {
                        push(ev);
                    }
                }
                handled
            } else {
                router.route(event, &mut route)
            };
            // Camera keys and buttons the router consumed.
            while let Some(action) = router.take_camera_action() {
                if let Some(m) = menu.as_mut() {
                    apply_camera_action(m, action, event.get_timestamp(), &mut |e| {
                        if Self::push_input(input, stats, e) {
                            last = Some(e);
                        }
                    });
                }
            }
            if handled {
                return match t {
                    Translated::GamepadRemoved(_) => t,
                    _ => last.map_or(Translated::Ignored, Translated::Input),
                };
            }
        }
        match t {
            Translated::Input(ev) => {
                if let Some(m) = self.menu.as_mut() {
                    let (input, stats) = (&mut self.input, &mut self.stats);
                    let mut last = None;
                    m.route(ev, &mut |e| {
                        if Self::push_input(input, stats, e) {
                            last = Some(e);
                        }
                    });
                    return last.map_or(Translated::Ignored, Translated::Input);
                }
                if !Self::push_input(&mut self.input, &mut self.stats, ev) {
                    return Translated::Ignored;
                }
            }
            Translated::Window {
                timestamp_ns,
                window_id,
                kind,
            } => match self.window_ids.iter().position(|id| *id == window_id) {
                Some(window) => {
                    self.focus.on_event(window, kind);
                    let ev = WindowEvent {
                        timestamp_ns,
                        window,
                        kind,
                    };
                    if self.window.push(ev).is_ok() {
                        self.stats.window_forwarded += 1;
                    } else {
                        self.stats.window_dropped += 1;
                    }
                }
                None => self.stats.window_unknown += 1,
            },
            _ => {}
        }
        t
    }
}

/// The preset `action` selects, starting from `current` (the preset in
/// effect): [`CameraAction::Select`] `i` is desktop preset `i` (an index
/// past the twelve keeps `current`), [`CameraAction::Next`] /
/// [`CameraAction::Previous`] step through the desktop cycle
/// ([`CameraPreset::next_desktop`], [`CameraPreset::prev_desktop`]).
pub fn camera_target(current: CameraPreset, action: CameraAction) -> CameraPreset {
    match action {
        CameraAction::Select(i) => CameraPreset::from_desktop_index(i).unwrap_or(current),
        CameraAction::Next => current.next_desktop(),
        CameraAction::Previous => current.prev_desktop(),
    }
}

/// Applies one camera key or button `action` to `menu`'s settings: the target is [`camera_target`]
/// of the preset in
/// effect for the current table ([`MenuController::effective_camera`]); a
/// table with an override gets
/// [`SettingChange::TableCameraPreset`]`(Some(target))`, otherwise the
/// global [`SettingChange::CameraPreset`]`(target)` changes. Applied with
/// [`MenuController::apply`] (menu open or closed), so it is saved to
/// `config.toml` and reported by `take_config_change`. `out` receives what
/// the menu's commands release (nothing for a camera change).
pub fn apply_camera_action(
    menu: &mut MenuController,
    action: CameraAction,
    ts_ns: u64,
    out: &mut impl FnMut(InputEvent),
) {
    let target = camera_target(menu.effective_camera(), action);
    let has_override = menu
        .current_table()
        .is_some_and(|id| menu.config().camera_overrides.contains_key(id));
    let change = if has_override {
        SettingChange::TableCameraPreset(Some(target))
    } else {
        SettingChange::CameraPreset(target)
    };
    menu.apply(MenuInput::Set(change), ts_ns, out);
}

#[cfg(test)]
mod tests {
    use super::*;
    use pin_core::spsc::channel;
    use pin_core::{CabinetAxis, CabinetInput};
    use sdl3::gamepad::{Axis, Button};
    use sdl3::keyboard::{Mod, Scancode};

    fn key(down: bool, sc: Scancode, ts: u64, repeat: bool) -> Event {
        if down {
            Event::KeyDown {
                timestamp: ts,
                window_id: 1,
                keycode: None,
                scancode: Some(sc),
                keymod: Mod::NOMOD,
                repeat,
                which: 0,
                raw: 0,
            }
        } else {
            Event::KeyUp {
                timestamp: ts,
                window_id: 1,
                keycode: None,
                scancode: Some(sc),
                keymod: Mod::NOMOD,
                repeat,
                which: 0,
                raw: 0,
            }
        }
    }

    fn win(ts: u64, window_id: u32, e: SdlWindowEvent) -> Event {
        Event::Window {
            timestamp: ts,
            window_id,
            win_event: e,
        }
    }

    #[test]
    fn keys_translate_with_timestamps() {
        assert_eq!(
            translate(&key(true, Scancode::LShift, 123, false)),
            Translated::Input(InputEvent::button(123, CabinetInput::LeftFlipper, true))
        );
        assert_eq!(
            translate(&key(false, Scancode::RCtrl, 456, false)),
            Translated::Input(InputEvent::button(456, CabinetInput::RightUpper, false))
        );
        assert_eq!(
            translate(&key(true, Scancode::LShift, 1, true)),
            Translated::Ignored
        );
        assert_eq!(
            translate(&key(true, Scancode::Q, 1, false)),
            Translated::Ignored
        );
        assert_eq!(
            translate(&key(false, Scancode::Q, 1, false)),
            Translated::Ignored
        );
    }

    #[test]
    fn gamepad_translates() {
        let which = JoystickId::new(7);
        assert_eq!(
            translate(&Event::GamepadButtonDown {
                timestamp: 10,
                which,
                button: Button::RightShoulder
            }),
            Translated::Input(InputEvent::button(10, CabinetInput::RightFlipper, true))
        );
        assert_eq!(
            translate(&Event::GamepadButtonUp {
                timestamp: 11,
                which,
                button: Button::Start
            }),
            Translated::Input(InputEvent::button(11, CabinetInput::Start, false))
        );
        assert_eq!(
            translate(&Event::GamepadButtonUp {
                timestamp: 11,
                which,
                button: Button::North
            }),
            Translated::Ignored
        );
        assert_eq!(
            translate(&Event::GamepadButtonDown {
                timestamp: 11,
                which,
                button: Button::North
            }),
            Translated::Ignored
        );
        assert_eq!(
            translate(&Event::GamepadAxisMotion {
                timestamp: 12,
                which,
                axis: Axis::TriggerLeft,
                value: 32767
            }),
            Translated::Input(InputEvent::axis(12, CabinetAxis::LeftFlipper, 1.0))
        );
        assert_eq!(
            translate(&Event::GamepadAxisMotion {
                timestamp: 12,
                which,
                axis: Axis::LeftX,
                value: 3
            }),
            Translated::Ignored
        );
        assert_eq!(
            translate(&Event::GamepadAdded {
                timestamp: 1,
                which
            }),
            Translated::GamepadAdded(which)
        );
        assert_eq!(
            translate(&Event::GamepadRemoved {
                timestamp: 1,
                which
            }),
            Translated::GamepadRemoved(which)
        );
    }

    #[test]
    fn window_and_app_events() {
        assert_eq!(translate(&Event::Quit { timestamp: 0 }), Translated::Quit);
        assert_eq!(
            translate(&Event::AppTerminating { timestamp: 0 }),
            Translated::Quit
        );
        assert_eq!(
            translate(&Event::AppLowMemory { timestamp: 0 }),
            Translated::Ignored
        );
        let cases = [
            (
                SdlWindowEvent::Resized(800, -1),
                WindowEventKind::Resized { w: 800, h: 0 },
            ),
            (
                SdlWindowEvent::PixelSizeChanged(1600, 1200),
                WindowEventKind::PixelSizeChanged { w: 1600, h: 1200 },
            ),
            (
                SdlWindowEvent::Moved(-5, 7),
                WindowEventKind::Moved { x: -5, y: 7 },
            ),
            (
                SdlWindowEvent::DisplayChanged(3),
                WindowEventKind::DisplayChanged { display_id: 3 },
            ),
            (SdlWindowEvent::Shown, WindowEventKind::Shown),
            (SdlWindowEvent::Hidden, WindowEventKind::Hidden),
            (SdlWindowEvent::Exposed, WindowEventKind::Exposed),
            (SdlWindowEvent::Minimized, WindowEventKind::Minimized),
            (SdlWindowEvent::Maximized, WindowEventKind::Maximized),
            (SdlWindowEvent::Restored, WindowEventKind::Restored),
            (SdlWindowEvent::Occluded, WindowEventKind::Occluded),
            (SdlWindowEvent::FocusGained, WindowEventKind::FocusGained),
            (SdlWindowEvent::FocusLost, WindowEventKind::FocusLost),
            (
                SdlWindowEvent::CloseRequested,
                WindowEventKind::CloseRequested,
            ),
            (
                SdlWindowEvent::EnterFullscreen,
                WindowEventKind::EnterFullscreen,
            ),
            (
                SdlWindowEvent::LeaveFullscreen,
                WindowEventKind::LeaveFullscreen,
            ),
        ];
        for (sdl, kind) in cases {
            assert_eq!(
                translate(&win(99, 4, sdl)),
                Translated::Window {
                    timestamp_ns: 99,
                    window_id: 4,
                    kind
                }
            );
        }
        for sdl in [
            SdlWindowEvent::None,
            SdlWindowEvent::MouseEnter,
            SdlWindowEvent::MouseLeave,
            SdlWindowEvent::HitTest(1, 2),
            SdlWindowEvent::ICCProfChanged,
        ] {
            assert_eq!(translate(&win(1, 1, sdl)), Translated::Ignored);
        }
    }

    #[test]
    fn forwarder_routes_counts_and_drops() {
        let (itx, mut irx) = channel(2);
        let (wtx, mut wrx) = channel(1);
        let mut f = EventForwarder::new(itx, wtx);
        f.register_windows(&[40, 41, 42, 43]);

        for (i, sc) in [Scancode::LShift, Scancode::RShift, Scancode::Space]
            .into_iter()
            .enumerate()
        {
            f.forward(&key(true, sc, 100 + i as u64, false));
        }
        assert_eq!(
            irx.pop(),
            Some(InputEvent::button(100, CabinetInput::LeftFlipper, true))
        );
        assert_eq!(
            irx.pop(),
            Some(InputEvent::button(101, CabinetInput::RightFlipper, true))
        );
        assert_eq!(irx.pop(), None);

        f.forward(&win(5, 41, SdlWindowEvent::Exposed));
        f.forward(&win(6, 41, SdlWindowEvent::Exposed));
        f.forward(&win(7, 43, SdlWindowEvent::Exposed)); // fourth id not kept
        f.forward(&win(8, 99, SdlWindowEvent::Exposed));
        assert_eq!(
            wrx.pop(),
            Some(WindowEvent {
                timestamp_ns: 5,
                window: 1,
                kind: WindowEventKind::Exposed
            })
        );
        assert_eq!(wrx.pop(), None);
        assert_eq!(f.forward(&Event::Quit { timestamp: 1 }), Translated::Quit);
        assert_eq!(
            f.stats(),
            ForwardStats {
                input_forwarded: 2,
                input_dropped: 1,
                window_forwarded: 1,
                window_dropped: 1,
                window_unknown: 2,
            }
        );
    }

    #[test]
    fn menu_sits_between_router_and_ring() {
        let dir = std::env::temp_dir().join(format!("pin_app_events_menu_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (itx, mut irx) = channel(16);
        let (wtx, _wrx) = channel(4);
        let mut f = EventForwarder::new(itx, wtx);
        f.set_router(InputRouter::new());
        f.set_menu(MenuController::load(dir.join("config.toml")).0);
        assert_eq!(
            f.forward(&key(true, Scancode::LShift, 5, false)),
            Translated::Input(InputEvent::button(5, CabinetInput::LeftFlipper, true))
        );
        assert_eq!(
            f.forward(&key(true, Scancode::Escape, 6, false)),
            Translated::Ignored
        );
        assert!(f.menu().unwrap().is_open());
        // Consumed while open: nothing reaches the ring.
        assert_eq!(
            f.forward(&key(false, Scancode::LShift, 7, false)),
            Translated::Ignored
        );
        f.poll(8);
        assert_eq!(
            f.forward(&key(false, Scancode::Escape, 9, false)),
            Translated::Ignored
        );
        assert_eq!(
            irx.pop(),
            Some(InputEvent::button(5, CabinetInput::LeftFlipper, true))
        );
        assert_eq!(
            irx.pop(),
            Some(InputEvent::button(6, CabinetInput::LeftFlipper, false))
        );
        assert_eq!(irx.pop(), None);
        assert_eq!(f.stats().input_forwarded, 2);
        // Window events are unchanged by the menu.
        f.register_windows(&[1]);
        f.forward(&win(10, 1, SdlWindowEvent::Exposed));
        assert_eq!(f.stats().window_forwarded, 1);
        assert!(f.menu_mut().is_some());
        assert!(f.take_menu().is_some() && f.menu().is_none());
    }

    #[test]
    fn menu_without_router_routes_the_keymap_path() {
        let dir = std::env::temp_dir().join(format!("pin_app_events_menu2_{}", std::process::id()));
        let (itx, mut irx) = channel(16);
        let (wtx, _wrx) = channel(4);
        let mut f = EventForwarder::new(itx, wtx);
        f.set_menu(MenuController::load(dir.join("config.toml")).0);
        assert_eq!(
            f.forward(&key(true, Scancode::RShift, 1, false)),
            Translated::Input(InputEvent::button(1, CabinetInput::RightFlipper, true))
        );
        let which = JoystickId::new(2);
        f.forward(&Event::GamepadButtonDown {
            timestamp: 2,
            which,
            button: Button::Guide,
        });
        f.forward(&Event::GamepadButtonUp {
            timestamp: 3,
            which,
            button: Button::Guide,
        });
        assert!(f.menu().unwrap().is_open());
        assert_eq!(
            f.forward(&key(false, Scancode::RShift, 4, false)),
            Translated::Ignored
        );
        assert_eq!(
            irx.pop(),
            Some(InputEvent::button(1, CabinetInput::RightFlipper, true))
        );
        assert_eq!(
            irx.pop(),
            Some(InputEvent::button(2, CabinetInput::RightFlipper, false))
        );
        assert_eq!(irx.pop(), None);
        // A repeat Esc press is swallowed and toggles nothing.
        f.forward(&key(true, Scancode::Escape, 5, true));
        assert!(f.menu().unwrap().is_open());
    }
    /// PR #197 finding 1 (issue #84 live input-profile change): replacing
    /// the router releases what the old one holds at the swap timestamp,
    /// ahead of any event of the new router, and the later physical release
    /// adds nothing.
    #[test]
    fn router_swap_releases_old_holds() {
        let (itx, mut irx) = channel(16);
        let (wtx, _wrx) = channel(4);
        let mut f = EventForwarder::new(itx, wtx);
        f.set_router(InputRouter::new());
        f.forward(&key(true, Scancode::LShift, 5, false));
        f.replace_router(20, InputRouter::new());
        f.forward(&key(true, Scancode::RShift, 25, false));
        f.forward(&key(false, Scancode::LShift, 30, false));
        f.poll(40);
        assert_eq!(
            irx.pop(),
            Some(InputEvent::button(5, CabinetInput::LeftFlipper, true))
        );
        assert_eq!(
            irx.pop(),
            Some(InputEvent::button(20, CabinetInput::LeftFlipper, false))
        );
        assert_eq!(
            irx.pop(),
            Some(InputEvent::button(25, CabinetInput::RightFlipper, true))
        );
        assert_eq!(irx.pop(), None);
        let r = f.router().unwrap();
        assert!(!r.held().is_held(CabinetInput::LeftFlipper));
        assert_eq!(f.stats().input_forwarded, 3);
        // Without an old router it only installs the new one.
        let (itx, mut irx) = channel(4);
        let (wtx, _wrx) = channel(1);
        let mut g = EventForwarder::new(itx, wtx);
        g.replace_router(1, InputRouter::new());
        assert!(g.router().is_some());
        assert_eq!(irx.pop(), None);
    }

    /// Finding 1 with the menu open (where the app changes the profile):
    /// the old router's release updates the menu's live readings and is
    /// consumed by the open menu (opening already released the sim).
    #[test]
    fn router_swap_releases_old_holds_with_menu_open() {
        let dir = std::env::temp_dir().join(format!("pin_app_events_swap_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (itx, mut irx) = channel(16);
        let (wtx, _wrx) = channel(4);
        let mut f = EventForwarder::new(itx, wtx);
        f.set_router(InputRouter::new());
        f.set_menu(MenuController::load(dir.join("config.toml")).0);
        f.forward(&key(true, Scancode::Escape, 1, false));
        f.forward(&key(false, Scancode::Escape, 2, false));
        assert!(f.menu().unwrap().is_open());
        // Pressed while open: consumed, but shown as held in the monitor.
        f.forward(&key(true, Scancode::LShift, 5, false));
        let monitor = |f: &EventForwarder| {
            f.menu()
                .unwrap()
                .menu()
                .monitor()
                .is_pressed(CabinetInput::LeftFlipper)
        };
        assert!(monitor(&f));
        f.replace_router(20, InputRouter::new());
        assert!(!monitor(&f), "monitor reading released by the swap");
        assert!(
            !f.router()
                .unwrap()
                .held()
                .is_held(CabinetInput::LeftFlipper)
        );
        assert!(f.menu().unwrap().is_open());
        assert_eq!(irx.pop(), None, "the open menu consumes it");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Issue #85: after `replace_channels` events reach the new rings only;
    /// the registered windows and the counters are kept.
    #[test]
    fn replace_channels_redirects_to_the_new_rings() {
        let (itx, mut irx) = channel(8);
        let (wtx, mut wrx) = channel(8);
        let mut f = EventForwarder::new(itx, wtx);
        f.register_windows(&[42]);
        f.forward(&key(true, Scancode::LShift, 1, false));
        f.forward(&win(2, 42, SdlWindowEvent::Exposed));
        assert!(irx.pop().is_some() && wrx.pop().is_some());
        let (itx2, mut irx2) = channel(8);
        let (wtx2, mut wrx2) = channel(8);
        f.replace_channels(itx2, wtx2);
        f.forward(&key(false, Scancode::LShift, 3, false));
        f.forward(&win(4, 42, SdlWindowEvent::Exposed));
        assert!(irx.pop().is_none() && wrx.pop().is_none(), "old rings");
        assert_eq!(
            irx2.pop(),
            Some(InputEvent::button(3, CabinetInput::LeftFlipper, false))
        );
        assert!(wrx2.pop().is_some());
        assert_eq!(f.stats().input_forwarded, 2);
        assert_eq!(f.stats().window_forwarded, 2);
    }
    fn drain(rx: &mut pin_core::spsc::SpscConsumer<InputEvent>) -> Vec<InputEvent> {
        std::iter::from_fn(|| rx.pop()).collect()
    }

    fn trigger(ts: u64, value: i16) -> Event {
        Event::GamepadAxisMotion {
            timestamp: ts,
            which: JoystickId::new(3),
            axis: Axis::TriggerLeft,
            value,
        }
    }

    /// Gate #163 round 11, thread 4705691340 (timestamps kept):
    /// the sim has applied a flipper press, the ring is full, Escape opens
    /// the menu. The synthetic releases are retained, not dropped, the open
    /// menu consumes the physical key-up, and once the ring drains the
    /// releases arrive in order with the toggle's timestamp before any later
    /// gameplay event.
    #[test]
    fn menu_releases_survive_a_full_ring() {
        let dir = std::env::temp_dir().join(format!("pin_app_events_r11a_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (itx, mut irx) = channel(2);
        let (wtx, _wrx) = channel(1);
        let mut f = EventForwarder::new(itx, wtx);
        f.set_router(InputRouter::new());
        f.set_menu(MenuController::load(dir.join("config.toml")).0);
        f.forward(&key(true, Scancode::LShift, 5, false));
        assert_eq!(
            drain(&mut irx),
            [InputEvent::button(5, CabinetInput::LeftFlipper, true)],
            "the sim applied the press"
        );
        f.forward(&key(true, Scancode::RShift, 6, false));
        f.forward(&key(true, Scancode::Space, 7, false));
        // Ring full: Escape opens the menu and owes three releases.
        f.forward(&key(true, Scancode::Escape, 8, false));
        assert!(f.menu().unwrap().is_open());
        let owed = [
            InputEvent::button(8, CabinetInput::LeftFlipper, false),
            InputEvent::button(8, CabinetInput::RightFlipper, false),
            InputEvent::button(8, CabinetInput::Launch, false),
        ];
        assert_eq!(f.retained_releases(), owed);
        assert_eq!(f.stats().input_dropped, 0);
        // The physical key-up is consumed by the open menu.
        f.forward(&key(false, Scancode::LShift, 9, false));
        assert_eq!(
            drain(&mut irx),
            [
                InputEvent::button(6, CabinetInput::RightFlipper, true),
                InputEvent::button(7, CabinetInput::Launch, true),
            ]
        );
        // poll retries with the original timestamps, as far as space allows.
        f.poll(10);
        assert_eq!(drain(&mut irx), owed[..2]);
        assert_eq!(f.retained_releases(), &owed[2..]);
        // Closing the menu and playing again: the owed release goes first.
        f.forward(&key(true, Scancode::Escape, 11, false));
        f.forward(&key(false, Scancode::Escape, 12, false));
        assert!(!f.menu().unwrap().is_open());
        f.forward(&key(true, Scancode::LShift, 13, false));
        assert_eq!(
            drain(&mut irx),
            [
                owed[2],
                InputEvent::button(13, CabinetInput::LeftFlipper, true)
            ]
        );
        assert!(f.retained_releases().is_empty());
        assert_eq!(f.stats().input_dropped, 0);
        assert_eq!(f.stats().input_forwarded, 7);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Round 11: an axis reset the menu owes (analog flipper back to 0.0)
    /// is retained behind the owed button release and delivered with the
    /// toggle timestamp.
    #[test]
    fn menu_axis_reset_survives_a_full_ring() {
        let dir = std::env::temp_dir().join(format!("pin_app_events_r11b_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let (itx, mut irx) = channel(1);
        let (wtx, _wrx) = channel(1);
        let mut f = EventForwarder::new(itx, wtx);
        f.set_router(InputRouter::new());
        f.set_menu(MenuController::load(dir.join("config.toml")).0);
        f.forward(&trigger(1, 32767));
        assert_eq!(
            drain(&mut irx),
            [InputEvent::axis(1, CabinetAxis::LeftFlipper, 1.0)]
        );
        f.forward(&key(true, Scancode::RShift, 2, false));
        f.forward(&key(true, Scancode::Escape, 3, false));
        assert_eq!(
            f.retained_releases(),
            [
                InputEvent::button(3, CabinetInput::RightFlipper, false),
                InputEvent::axis(3, CabinetAxis::LeftFlipper, 0.0),
            ]
        );
        assert_eq!(
            drain(&mut irx),
            [InputEvent::button(2, CabinetInput::RightFlipper, true)]
        );
        f.poll(4);
        assert_eq!(
            drain(&mut irx),
            [InputEvent::button(3, CabinetInput::RightFlipper, false)]
        );
        f.poll(5);
        assert_eq!(
            drain(&mut irx),
            [InputEvent::axis(3, CabinetAxis::LeftFlipper, 0.0)]
        );
        assert!(f.retained_releases().is_empty());
        assert_eq!(f.stats().input_dropped, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Round 11: a later press of the same input never overtakes its
    /// retained release. With room for both, the release goes first; with
    /// room for only the release, the press is dropped (counted, as any
    /// gameplay event the ring rejects) and the release still goes.
    #[test]
    fn a_press_never_overtakes_its_retained_release() {
        for room in [2usize, 1] {
            let (itx, mut irx) = channel(2);
            let (wtx, _wrx) = channel(1);
            let mut f = EventForwarder::new(itx, wtx);
            f.forward(&key(true, Scancode::LShift, 1, false));
            assert_eq!(drain(&mut irx).len(), 1);
            f.forward(&key(true, Scancode::RShift, 2, false));
            f.forward(&key(true, Scancode::Space, 3, false));
            f.forward(&key(false, Scancode::LShift, 4, false));
            let release = InputEvent::button(4, CabinetInput::LeftFlipper, false);
            assert_eq!(f.retained_releases(), [release]);
            // A press of the same input while the ring is still full: dropped.
            f.forward(&key(true, Scancode::LShift, 5, false));
            assert_eq!(f.retained_releases(), [release]);
            assert_eq!(f.stats().input_dropped, 1);
            let mut got = Vec::new();
            for _ in 0..room {
                got.push(irx.pop().unwrap());
            }
            f.forward(&key(true, Scancode::LShift, 7, false));
            got.extend(drain(&mut irx));
            let press7 = InputEvent::button(7, CabinetInput::LeftFlipper, true);
            let want: Vec<InputEvent> = if room == 2 {
                vec![
                    InputEvent::button(2, CabinetInput::RightFlipper, true),
                    InputEvent::button(3, CabinetInput::Launch, true),
                    release,
                    press7,
                ]
            } else {
                vec![
                    InputEvent::button(2, CabinetInput::RightFlipper, true),
                    InputEvent::button(3, CabinetInput::Launch, true),
                    release,
                ]
            };
            assert_eq!(got, want, "room {room}");
            assert_eq!(f.stats().input_dropped, if room == 2 { 1 } else { 2 });
            let p = got.iter().position(|e| *e == release).unwrap();
            assert!(got[..p].iter().all(|e| e.timestamp_ns < 4));
        }
    }

    /// Round 11: `replace_router` with a full ring keeps the old router's
    /// releases (swap timestamp) and delivers them before the new router's
    /// events once the ring drains.
    #[test]
    fn router_swap_releases_survive_a_full_ring() {
        let (itx, mut irx) = channel(1);
        let (wtx, _wrx) = channel(1);
        let mut f = EventForwarder::new(itx, wtx);
        f.set_router(InputRouter::new());
        f.forward(&key(true, Scancode::LShift, 1, false));
        f.replace_router(20, InputRouter::new());
        let release = InputEvent::button(20, CabinetInput::LeftFlipper, false);
        assert_eq!(f.retained_releases(), [release]);
        assert_eq!(
            drain(&mut irx),
            [InputEvent::button(1, CabinetInput::LeftFlipper, true)]
        );
        f.forward(&key(true, Scancode::RShift, 25, false));
        assert_eq!(drain(&mut irx), [release]);
        assert_eq!(f.stats().input_dropped, 1, "the new press found no room");
        f.forward(&key(false, Scancode::RShift, 26, false));
        f.forward(&key(true, Scancode::RShift, 27, false));
        assert_eq!(
            drain(&mut irx),
            [InputEvent::button(26, CabinetInput::RightFlipper, false)]
        );
        f.poll(30);
        assert!(f.retained_releases().is_empty());
    }

    /// Round 11: coalescing keeps one entry per button and axis (the first,
    /// with its timestamp and place), so the store never overflows; presses
    /// and non-zero motion are dropped and counted; with room, nothing is
    /// retained.
    #[test]
    fn retained_store_coalesces_and_never_overflows() {
        let (itx, mut irx) = channel(1);
        let (wtx, _wrx) = channel(1);
        let mut f = EventForwarder::new(itx, wtx);
        let push = |f: &mut EventForwarder, ev| {
            EventForwarder::push_input(&mut f.input, &mut f.stats, ev);
        };
        push(&mut f, InputEvent::button(1, CabinetInput::Start, true));
        assert!(f.retained_releases().is_empty(), "room: nothing retained");
        let mut want = Vec::new();
        for round in 0..3u64 {
            for (k, i) in CabinetInput::ALL.into_iter().enumerate() {
                let ev = InputEvent::button(10 + round * 100 + k as u64, i, false);
                push(&mut f, ev);
                push(&mut f, InputEvent::button(ev.timestamp_ns, i, true));
                if round == 0 {
                    want.push(ev);
                }
            }
            for (k, a) in CabinetAxis::ALL.into_iter().enumerate() {
                let ev = InputEvent::axis(50 + round * 100 + k as u64, a, 0.0);
                push(&mut f, ev);
                push(&mut f, InputEvent::axis(ev.timestamp_ns, a, 0.5));
                if round == 0 {
                    want.push(ev);
                }
            }
        }
        assert_eq!(f.retained_releases().len(), MAX_RETAINED_RELEASES);
        assert_eq!(f.retained_releases(), want.as_slice());
        let presses = 3 * (CabinetInput::COUNT + CabinetAxis::ALL.len()) as u64;
        assert_eq!(f.stats().input_dropped, presses);
        let mut got = Vec::new();
        while let Some(e) = irx.pop() {
            got.push(e);
            f.poll(0);
        }
        assert_eq!(got[0], InputEvent::button(1, CabinetInput::Start, true));
        assert_eq!(&got[1..], want.as_slice());
        assert_eq!(f.stats().input_forwarded, 1 + want.len() as u64);
    }

    /// A forwarder whose capacity-1 input ring already holds one event.
    fn full_ring_forwarder(
        router: bool,
        menu: bool,
    ) -> (EventForwarder, pin_core::spsc::SpscConsumer<InputEvent>) {
        let (itx, irx) = channel(1);
        let (wtx, _wrx) = channel(1);
        let mut f = EventForwarder::new(itx, wtx);
        if router {
            f.set_router(InputRouter::new());
        }
        if menu {
            let dir = std::env::temp_dir().join(format!(
                "pin_app_events_full_{}_{router}",
                std::process::id()
            ));
            f.set_menu(MenuController::load(dir.join("config.toml")).0);
        }
        // The left flipper is held, and the ring is full.
        let held = InputEvent::button(1, CabinetInput::LeftFlipper, true);
        assert_eq!(
            f.forward(&key(true, Scancode::LShift, 1, false)),
            Translated::Input(held)
        );
        assert_eq!(f.stats().input_forwarded, 1);
        (f, irx)
    }

    /// Round 13 finding 8: a press the full ring dropped is
    /// reported as `Ignored`, on the router, router + menu, menu only and
    /// keymap paths; an accepted press is still `Input`.
    #[test]
    fn forward_reports_only_events_that_reached_the_ring() {
        for (router, menu) in [(true, false), (true, true), (false, true), (false, false)] {
            let (mut f, mut irx) = full_ring_forwarder(router, menu);
            assert_eq!(
                f.forward(&key(true, Scancode::RShift, 5, false)),
                Translated::Ignored,
                "router={router} menu={menu}"
            );
            let s = f.stats();
            assert_eq!((s.input_dropped, s.input_forwarded), (1, 1));
            assert!(f.retained_releases().is_empty());
            // Room again: an accepted press is reported.
            assert!(irx.pop().is_some());
            let ev = InputEvent::button(6, CabinetInput::LeftUpper, true);
            assert_eq!(
                f.forward(&key(true, Scancode::LCtrl, 6, false)),
                Translated::Input(ev),
                "router={router} menu={menu}"
            );
            assert_eq!(f.stats().input_forwarded, 2);
            assert_eq!(irx.pop(), Some(ev));
        }
    }

    /// Round 13 finding 8: a release the ring rejected is retained and
    /// reported as `Ignored`; the retry keeps its timestamp.
    #[test]
    fn forward_reports_a_retained_release_as_ignored() {
        for (router, menu) in [(true, false), (true, true), (false, true), (false, false)] {
            let (mut f, mut irx) = full_ring_forwarder(router, menu);
            assert_eq!(
                f.forward(&key(false, Scancode::LShift, 7, false)),
                Translated::Ignored,
                "router={router} menu={menu}"
            );
            assert_eq!(f.retained_releases().len(), 1);
            assert_eq!(f.stats().input_dropped, 0);
            assert!(irx.pop().is_some());
            f.poll(8);
            assert!(f.retained_releases().is_empty());
            assert_eq!(
                irx.pop(),
                Some(InputEvent::button(7, CabinetInput::LeftFlipper, false))
            );
        }
    }

    thread_local! { static STAMP_NOW: std::cell::Cell<u64> = const { std::cell::Cell::new(0) }; }

    /// The controlled stamp clock (per test thread).
    fn stamp_now() -> u64 {
        STAMP_NOW.with(std::cell::Cell::get)
    }

    fn set_stamp_now(t: u64) {
        STAMP_NOW.with(|c| c.set(t));
    }

    fn drain_stamps(rx: &mut SpscConsumer<u64>) -> Vec<u64> {
        std::iter::from_fn(|| rx.pop()).collect()
    }

    /// #147: with stamping enabled every event
    /// pushed into the input ring is preceded by one stamp, the clock read
    /// at the push, in the same order; the stamp ring has
    /// `RECEIPT_STAMP_RING_CAPACITY` (`INPUT_RING_CAPACITY + 4`) slots.
    #[test]
    fn stamps_are_pushed_in_lockstep_with_events() {
        let (itx, mut irx) = channel(8);
        let (wtx, _wrx) = channel(1);
        let mut f = EventForwarder::new(itx, wtx);
        f.enable_receipt_stamps(stamp_now);
        let mut srx = f.take_receipt_stamps().expect("a stamp consumer");
        assert!(f.take_receipt_stamps().is_none(), "handed out once");
        assert_eq!(srx.capacity(), RECEIPT_STAMP_RING_CAPACITY);
        assert_eq!(RECEIPT_STAMP_RING_CAPACITY, INPUT_RING_CAPACITY + 4);
        for (i, sc) in [Scancode::LShift, Scancode::RShift, Scancode::Space]
            .into_iter()
            .enumerate()
        {
            let i = i as u64;
            set_stamp_now(5_000 + i * 7);
            f.forward(&key(true, sc, 100 + i, false));
        }
        // An ignored key and a key repeat push nothing.
        set_stamp_now(9_999);
        f.forward(&key(true, Scancode::Q, 200, false));
        f.forward(&key(true, Scancode::LShift, 201, true));
        assert_eq!(
            drain(&mut irx)
                .iter()
                .map(|e| e.timestamp_ns)
                .collect::<Vec<_>>(),
            vec![100, 101, 102]
        );
        assert_eq!(drain_stamps(&mut srx), vec![5_000, 5_007, 5_014]);
    }

    /// #147: a full input ring takes neither the event nor a
    /// stamp; a release the ring rejected and the forwarder retained gets
    /// its stamp at the retry push that succeeded (the retry time, not the
    /// original SDL event's), still in lockstep.
    #[test]
    fn full_ring_pushes_no_stamp_and_retry_is_stamped_at_retry() {
        let (itx, mut irx) = channel(1);
        let (wtx, _wrx) = channel(1);
        let mut f = EventForwarder::new(itx, wtx);
        f.enable_receipt_stamps(stamp_now);
        let mut srx = f.take_receipt_stamps().unwrap();
        set_stamp_now(1_000);
        f.forward(&key(true, Scancode::LShift, 10, false));
        // Ring full: a press is dropped, a release retained; no stamp.
        set_stamp_now(2_000);
        f.forward(&key(true, Scancode::RShift, 20, false));
        f.forward(&key(false, Scancode::LShift, 30, false));
        assert_eq!(f.stats().input_dropped, 1);
        assert_eq!(f.retained_releases().len(), 1);
        assert_eq!(srx.len(), 1, "only the event in the ring is stamped");
        assert_eq!(srx.pop(), Some(1_000));
        assert_eq!(irx.pop().map(|e| e.timestamp_ns), Some(10));
        // The retry (from `poll`) pushes the retained release at 3_000.
        set_stamp_now(3_000);
        f.poll(3_000);
        assert!(f.retained_releases().is_empty());
        assert_eq!(
            irx.pop(),
            Some(InputEvent::button(30, CabinetInput::LeftFlipper, false))
        );
        assert_eq!(srx.pop(), Some(3_000), "stamped at the retry push");
        assert_eq!(srx.pop(), None);
        assert_eq!(irx.pop(), None);
    }

    /// #147: `replace_channels` with stamping enabled creates
    /// a fresh stamp ring for the new input ring (the new engine's trace
    /// writer takes its consumer); the old ring gets nothing more.
    #[test]
    fn replace_channels_creates_a_fresh_stamp_ring() {
        let (itx, mut irx) = channel(8);
        let (wtx, _wrx) = channel(1);
        let mut f = EventForwarder::new(itx, wtx);
        f.enable_receipt_stamps(stamp_now);
        let mut old = f.take_receipt_stamps().unwrap();
        set_stamp_now(11);
        f.forward(&key(true, Scancode::LShift, 1, false));
        let (itx2, mut irx2) = channel(8);
        let (wtx2, _wrx2) = channel(1);
        f.replace_channels(itx2, wtx2);
        let mut new = f.take_receipt_stamps().expect("a fresh stamp ring");
        set_stamp_now(22);
        f.forward(&key(false, Scancode::LShift, 2, false));
        assert_eq!(drain(&mut irx).len(), 1);
        assert_eq!(drain_stamps(&mut old), vec![11]);
        assert_eq!(drain(&mut irx2).len(), 1);
        assert_eq!(drain_stamps(&mut new), vec![22]);
        assert!(f.take_receipt_stamps().is_none());
    }

    /// #147: stamping is off by default: no stamp ring,
    /// events flow as before (also after `replace_channels`).
    #[test]
    fn stamping_disabled_has_no_stamp_ring() {
        let (itx, mut irx) = channel(8);
        let (wtx, _wrx) = channel(1);
        let mut f = EventForwarder::new(itx, wtx);
        assert!(f.take_receipt_stamps().is_none());
        f.forward(&key(true, Scancode::LShift, 1, false));
        assert_eq!(drain(&mut irx).len(), 1);
        let (itx2, mut irx2) = channel(8);
        let (wtx2, _wrx2) = channel(1);
        f.replace_channels(itx2, wtx2);
        assert!(f.take_receipt_stamps().is_none());
        f.forward(&key(true, Scancode::RShift, 2, false));
        assert_eq!(drain(&mut irx2).len(), 1);
        assert_eq!(f.stats().input_forwarded, 2);
    }

    /// #147: with stamping, the stamp ring never fills while
    /// the input ring has room: 1,024 pushes fill the input ring with 1,024
    /// stamps, a consumer that pops an event and then its stamp keeps them in
    /// lockstep, and pushing never fails for the stamp alone.
    #[test]
    fn stamp_ring_never_full_while_the_input_ring_has_room() {
        let (itx, mut irx) = channel(INPUT_RING_CAPACITY);
        let (wtx, _wrx) = channel(1);
        let mut f = EventForwarder::new(itx, wtx);
        f.enable_receipt_stamps(stamp_now);
        let mut srx = f.take_receipt_stamps().unwrap();
        let mut down = true;
        for i in 0..(INPUT_RING_CAPACITY as u64 + 10) {
            set_stamp_now(i);
            f.forward(&key(down, Scancode::LShift, i, false));
            down = !down;
            if i % 3 == 0 {
                // The sim thread: event first, then its stamp.
                if irx.pop().is_some() {
                    assert!(srx.pop().is_some(), "stamp before the event");
                }
            }
            assert_eq!(irx.len(), srx.len(), "lockstep after push {i}");
        }
    }

    thread_local! {
        /// The probe clock's read counter (per test thread).
        static PROBE_READS: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
        /// The input-ring consumer the probe clock looks at (per test thread).
        static PROBE_RING: std::cell::RefCell<Option<SpscConsumer<InputEvent>>> =
            const { std::cell::RefCell::new(None) };
    }

    /// A fake stamp clock for the publish-stamp tests: each read returns
    /// `reads * 1_000 + events in the probed input ring`, so a stamp is
    /// strictly later than every earlier one and tells whether the event
    /// was already in the ring when the clock was read.
    fn probe_now() -> u64 {
        let reads = PROBE_READS.with(|c| {
            c.set(c.get() + 1);
            c.get()
        });
        let queued = PROBE_RING.with(|r| r.borrow().as_ref().map_or(0, |rx| rx.len() as u64));
        reads * 1_000 + queued
    }

    /// Pops one event from the probed input ring.
    fn probe_pop() -> Option<InputEvent> {
        PROBE_RING.with(|r| r.borrow_mut().as_mut().and_then(SpscConsumer::pop))
    }

    /// #374: with stamping on, every event sent into the
    /// input ring gets exactly one publish stamp t1, read and pushed after
    /// the event (the clock already sees the event in the ring) and after
    /// its receipt stamp t0 (`t1 > t0`); nothing is in the publish ring
    /// before the send. The consumer is handed out once.
    #[test]
    fn publish_stamp_follows_each_event() {
        let (itx, irx) = channel(8);
        let (wtx, _wrx) = channel(1);
        PROBE_READS.with(|c| c.set(0));
        PROBE_RING.with(|r| *r.borrow_mut() = Some(irx));
        let mut f = EventForwarder::new(itx, wtx);
        f.enable_receipt_stamps(probe_now);
        let mut srx = f.take_receipt_stamps().unwrap();
        let mut prx = f.take_publish_stamps().expect("a publish consumer");
        assert!(f.take_publish_stamps().is_none(), "handed out once");
        assert_eq!(prx.capacity(), RECEIPT_STAMP_RING_CAPACITY);
        for (i, sc) in [Scancode::LShift, Scancode::RShift].into_iter().enumerate() {
            assert_eq!(prx.len(), 0, "no publish stamp before the send");
            f.forward(&key(true, sc, 10 + i as u64, false));
            let ev = probe_pop().expect("the event");
            assert_eq!(ev.timestamp_ns, 10 + i as u64);
            let t0 = srx.pop().expect("t0");
            let t1 = prx.pop().expect("t1");
            assert_eq!(prx.pop(), None, "exactly one t1 per event");
            assert!(t1 > t0, "t1 {t1} read after t0 {t0}");
            assert_eq!(t0 % 1_000, 0, "t0 read before the event push");
            assert_eq!(t1 % 1_000, 1, "t1 read after the event push");
        }
        // An ignored key sends nothing and stamps nothing.
        f.forward(&key(true, Scancode::Q, 20, false));
        assert_eq!((srx.len(), prx.len()), (0, 0));
        PROBE_RING.with(|r| *r.borrow_mut() = None);
    }

    /// #374: a full input ring takes neither the event nor
    /// either stamp; the retained release's retry goes through the same
    /// send and gets its own publish stamp, after the event.
    #[test]
    fn full_ring_and_retry_publish_stamps() {
        let (itx, irx) = channel(1);
        let (wtx, _wrx) = channel(1);
        PROBE_READS.with(|c| c.set(0));
        PROBE_RING.with(|r| *r.borrow_mut() = Some(irx));
        let mut f = EventForwarder::new(itx, wtx);
        f.enable_receipt_stamps(probe_now);
        let mut srx = f.take_receipt_stamps().unwrap();
        let mut prx = f.take_publish_stamps().unwrap();
        f.forward(&key(true, Scancode::LShift, 10, false));
        assert_eq!((srx.len(), prx.len()), (1, 1));
        // Ring full: a press is dropped, a release retained; no stamps.
        f.forward(&key(true, Scancode::RShift, 20, false));
        f.forward(&key(false, Scancode::LShift, 30, false));
        assert_eq!(f.stats().input_dropped, 1);
        assert_eq!(f.retained_releases().len(), 1);
        assert_eq!((srx.len(), prx.len()), (1, 1), "full ring: no stamps");
        assert_eq!(probe_pop().map(|e| e.timestamp_ns), Some(10));
        let (t0, t1) = (srx.pop().unwrap(), prx.pop().unwrap());
        assert!(t1 > t0);
        // The retry pushes the retained release with both stamps.
        f.poll(3_000);
        assert!(f.retained_releases().is_empty());
        let t0 = srx.pop().expect("retry t0");
        let t1 = prx.pop().expect("retry t1");
        assert_eq!((t0 % 1_000, t1 % 1_000), (0, 1), "t0, event, t1");
        assert!(t1 > t0);
        assert_eq!(
            probe_pop(),
            Some(InputEvent::button(30, CabinetInput::LeftFlipper, false))
        );
        assert_eq!((srx.pop(), prx.pop()), (None, None));
        PROBE_RING.with(|r| *r.borrow_mut() = None);
    }

    /// #374: `replace_channels` with stamping on makes a
    /// fresh publish ring whose consumer can be taken (once); the old one
    /// gets nothing more. Stamping off: never a publish consumer.
    #[test]
    fn replace_channels_creates_a_fresh_publish_ring() {
        let (itx, mut irx) = channel(8);
        let (wtx, _wrx) = channel(1);
        let mut f = EventForwarder::new(itx, wtx);
        assert!(f.take_publish_stamps().is_none(), "stamping off");
        f.enable_receipt_stamps(stamp_now);
        let mut old = f.take_publish_stamps().unwrap();
        set_stamp_now(11);
        f.forward(&key(true, Scancode::LShift, 1, false));
        let (itx2, mut irx2) = channel(8);
        let (wtx2, _wrx2) = channel(1);
        f.replace_channels(itx2, wtx2);
        let mut new = f.take_publish_stamps().expect("a fresh publish ring");
        assert!(f.take_publish_stamps().is_none());
        set_stamp_now(22);
        f.forward(&key(false, Scancode::LShift, 2, false));
        assert_eq!(drain(&mut irx).len(), 1);
        assert_eq!(drain_stamps(&mut old), vec![11]);
        assert_eq!(drain(&mut irx2).len(), 1);
        assert_eq!(drain_stamps(&mut new), vec![22]);

        let (itx, _irx) = channel(8);
        let (wtx, _wrx) = channel(1);
        let mut off = EventForwarder::new(itx, wtx);
        let (itx2, _irx2) = channel(8);
        let (wtx2, _wrx2) = channel(1);
        off.replace_channels(itx2, wtx2);
        assert!(off.take_publish_stamps().is_none());
    }

    fn pad(down: bool, button: Button, ts: u64) -> Event {
        let which = JoystickId::new(3);
        if down {
            Event::GamepadButtonDown {
                timestamp: ts,
                which,
                button,
            }
        } else {
            Event::GamepadButtonUp {
                timestamp: ts,
                which,
                button,
            }
        }
    }

    fn scratch(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "pin_app_events_{tag}_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn apron_reader_is_modal_and_esc_resumes_without_camera_change() {
        let dir = scratch("apron_reader");
        let (itx, mut irx) = channel(16);
        let (wtx, _wrx) = channel(4);
        let mut f = EventForwarder::new(itx, wtx);
        f.set_menu(MenuController::load(dir.join("config.toml")).0);
        let camera = f.menu().unwrap().effective_camera();
        for (ts, sc) in [(1, Scancode::Escape), (3, Scancode::I)] {
            f.forward(&key(true, sc, ts, false));
            f.forward(&key(true, sc, ts, true));
            f.forward(&key(false, sc, ts + 1, false));
        }
        assert!(f.menu().unwrap().menu().reading_apron);
        f.forward(&key(true, Scancode::Escape, 5, false));
        let menu = f.menu().unwrap();
        assert!(!menu.is_open());
        assert!(!menu.menu().reading_apron);
        assert_eq!(menu.effective_camera(), camera);
        assert!(irx.pop().is_none());
    }

    /// (table browser), #246 / PR #197 thread
    /// r4713880943: with a table running (a flipper held in the sim) and
    /// the menu opened over it, the rescan key `R` and the controller's
    /// D-pad down reach `MenuController` as `MenuInput::Rescan` (the
    /// browser's one-shot rescan request); repeats and releases are
    /// swallowed, nothing reaches the input ring, and presses before the
    /// request is taken coalesce into one scan.
    #[test]
    fn spec_4_4_rescan_key_and_button_reach_the_menu_while_a_table_runs() {
        use crate::ui::menu::{MENU_RESCAN_BUTTON, MENU_RESCAN_SCANCODE};
        assert_eq!(MENU_RESCAN_SCANCODE, Scancode::R as u32);
        assert_eq!(gamepad_button(Button::DPadDown), Some(MENU_RESCAN_BUTTON));
        let dir = scratch("rescan");
        let (itx, mut irx) = channel(16);
        let (wtx, _wrx) = channel(4);
        let mut f = EventForwarder::new(itx, wtx);
        f.set_router(InputRouter::new());
        let mut menu = MenuController::load(dir.join("config.toml")).0;
        menu.set_browser_enabled(true);
        f.set_menu(menu);
        // The table runs: a flipper press reaches the sim.
        assert_eq!(
            f.forward(&key(true, Scancode::LShift, 1, false)),
            Translated::Input(InputEvent::button(1, CabinetInput::LeftFlipper, true))
        );
        f.forward(&key(true, Scancode::Escape, 2, false));
        f.forward(&key(false, Scancode::Escape, 3, false));
        assert!(f.menu().unwrap().is_open());
        assert!(!f.menu_mut().unwrap().take_rescan_request());

        // Keyboard: press asks for a scan; repeat and release are swallowed.
        assert_eq!(
            f.forward(&key(true, Scancode::R, 4, false)),
            Translated::Ignored
        );
        assert_eq!(
            f.forward(&key(true, Scancode::R, 5, true)),
            Translated::Ignored
        );
        assert_eq!(
            f.forward(&key(false, Scancode::R, 6, false)),
            Translated::Ignored
        );
        assert!(f.menu_mut().unwrap().take_rescan_request());
        assert!(!f.menu_mut().unwrap().take_rescan_request(), "one shot");

        // Controller: D-pad down, pressed twice before the app takes the
        // request: one scan (coalesced).
        for ts in [7, 9] {
            assert_eq!(
                f.forward(&pad(true, Button::DPadDown, ts)),
                Translated::Ignored
            );
            assert_eq!(
                f.forward(&pad(false, Button::DPadDown, ts + 1)),
                Translated::Ignored
            );
        }
        assert!(f.menu_mut().unwrap().take_rescan_request());
        assert!(!f.menu_mut().unwrap().take_rescan_request(), "coalesced");

        // Only the flipper press and the release opening the menu sent.
        assert_eq!(
            irx.pop(),
            Some(InputEvent::button(1, CabinetInput::LeftFlipper, true))
        );
        assert_eq!(
            irx.pop(),
            Some(InputEvent::button(2, CabinetInput::LeftFlipper, false))
        );
        assert_eq!(irx.pop(), None);
        // The menu stays open on its panel; the focus did not move.
        let m = f.menu().unwrap();
        assert!(m.is_open());
        assert_eq!(m.menu().focus(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #246: with the menu closed the rescan key and button are
    /// not consumed: they go to the router as before and ask for no scan
    /// (every menu input except the toggle is ignored while closed). No
    /// shipped profile binds the key, so it reaches nothing; the button
    /// (D-pad down) is the gamepad tilt since KP-223.
    #[test]
    fn spec_4_4_rescan_key_and_button_pass_through_while_closed() {
        let dir = scratch("rescan_closed");
        let (itx, mut irx) = channel(16);
        let (wtx, _wrx) = channel(4);
        let mut f = EventForwarder::new(itx, wtx);
        f.set_router(InputRouter::new());
        let mut menu = MenuController::load(dir.join("config.toml")).0;
        menu.set_browser_enabled(true);
        f.set_menu(menu);
        assert!(!f.menu().unwrap().is_open());
        f.forward(&key(true, Scancode::R, 1, false));
        f.forward(&key(false, Scancode::R, 2, false));
        f.forward(&pad(true, Button::DPadDown, 3));
        f.forward(&pad(false, Button::DPadDown, 4));
        assert!(!f.menu_mut().unwrap().take_rescan_request());
        assert_eq!(
            irx.pop(),
            Some(InputEvent::button(3, CabinetInput::Tilt, true))
        );
        assert_eq!(
            irx.pop(),
            Some(InputEvent::button(4, CabinetInput::Tilt, false))
        );
        assert_eq!(irx.pop(), None);
        // Without a menu the key is just an unmapped key.
        let (itx, mut irx) = channel(4);
        let (wtx, _wrx) = channel(1);
        let mut g = EventForwarder::new(itx, wtx);
        assert_eq!(
            g.forward(&key(true, Scancode::R, 5, false)),
            Translated::Ignored
        );
        assert_eq!(irx.pop(), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// #246: in a `--table` run (browser disabled) the rescan
    /// key scans `tables_dir` and the open menu shows the new table list.
    #[test]
    fn spec_4_4_rescan_key_rescans_tables_dir_in_a_table_run() {
        let dir = scratch("rescan_table_run");
        let tables = dir.join("tables");
        std::fs::create_dir_all(&tables).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(
            &path,
            format!("tables_dir = {:?}\n", tables.to_str().unwrap()),
        )
        .unwrap();
        let (itx, _irx) = channel(16);
        let (wtx, _wrx) = channel(4);
        let mut f = EventForwarder::new(itx, wtx);
        f.set_router(InputRouter::new());
        f.set_menu(MenuController::load(&path).0);
        f.forward(&key(true, Scancode::Escape, 1, false));
        assert!(f.menu().unwrap().menu().tables().is_empty());
        std::fs::create_dir_all(tables.join("new_table")).unwrap();
        f.forward(&key(true, Scancode::R, 2, false));
        let m = f.menu().unwrap().menu();
        assert_eq!(m.tables().len(), 1, "{:?}", m.tables());
        assert_eq!(m.tables()[0].file_name, "new_table");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// KP-238 req 5: the FPS counter key toggles the session flag on each
    /// non-repeat press, never the pause, and never reaches the input
    /// ring; P still toggles only the pause.
    #[test]
    fn fps_key_toggles_the_flag_not_the_pause() {
        use crate::orchestrator::pause::{PauseReason, PauseState};
        use std::sync::atomic::{AtomicBool, Ordering};
        let (itx, mut irx) = channel(8);
        let (wtx, _wrx) = channel(8);
        let mut f = EventForwarder::new(itx, wtx);
        f.register_windows(&[1]);
        let pause = Arc::new(PauseState::new());
        f.set_pause(Arc::clone(&pause));
        let flag = Arc::new(AtomicBool::new(false));
        f.set_fps_counter(Arc::clone(&flag));
        assert!(f.fps_counter().is_some());
        assert_eq!(
            f.forward(&key(true, Scancode::F, 10, false)),
            Translated::Ignored
        );
        assert!(flag.load(Ordering::Acquire));
        assert!(!pause.has_reason(PauseReason::Manual));
        // A repeat and the release do not toggle again.
        f.forward(&key(true, Scancode::F, 11, true));
        f.forward(&key(false, Scancode::F, 12, false));
        assert!(flag.load(Ordering::Acquire));
        f.forward(&key(true, Scancode::F, 13, false));
        assert!(!flag.load(Ordering::Acquire));
        assert!(!pause.has_reason(PauseReason::Manual));
        assert_eq!(irx.pop(), None, "the FPS key never reaches the input ring");
        // P toggles only the pause.
        f.forward(&key(true, Scancode::P, 20, false));
        assert!(pause.has_reason(PauseReason::Manual));
        assert!(!flag.load(Ordering::Acquire));
        // Without a flag the key is still consumed.
        let (itx, mut irx) = channel(8);
        let (wtx, _wrx) = channel(8);
        let mut g = EventForwarder::new(itx, wtx);
        assert_eq!(
            g.forward(&key(true, Scancode::F, 30, false)),
            Translated::Ignored
        );
        assert_eq!(irx.pop(), None);
    }

    /// #542 C. Test the actual event forwarding boundary. The mock records
    /// the hold at OFF and handle close, before any later host sample.
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[test]
    fn feedback_retires_before_manual_menu_and_effective_focus_holds() {
        use crate::dof::{DofMapEntry, DofSourceKind, ResolvedDofMap};
        use crate::feedback::{CabinetFeedback, FeedbackStatus, RelayBank, Transport};
        use pin_core::schema::table::DofElementType;
        use std::os::unix::fs::DirBuilderExt;
        use std::sync::{Mutex, mpsc};
        use std::time::Duration;

        struct Observe(Arc<PauseState>, mpsc::Sender<(bool, bool)>);
        impl Transport for Observe {
            fn write(&mut self, report: &[u8; 9]) -> std::io::Result<()> {
                assert_eq!(*report, [0, 0xfd, 1, 0, 0, 0, 0, 0, 0]);
                self.1.send((false, self.0.is_held())).unwrap();
                Ok(())
            }
        }
        impl Drop for Observe {
            fn drop(&mut self) {
                let _ = self.1.send((true, self.0.is_held()));
            }
        }

        let dir = std::env::temp_dir().join(format!("pin_app_hold_{}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, "[telemetry]\nenabled=false\n[dof]\nenabled=false\n[cabinet]\nfeedback_enabled=true\nfeedback_bindings=['S1=1']\n").unwrap();
        let (mut menu, warnings) = MenuController::load(&path);
        assert!(warnings.is_empty());
        let settings = menu.config().cabinet.clone();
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
        let pause = Arc::new(PauseState::new());
        let held = Arc::clone(&pause);
        let (events, seen) = mpsc::channel();
        let owner = Arc::new(Mutex::new(CabinetFeedback::with_mock(
            || Duration::ZERO,
            move |bindings| {
                RelayBank::new(Observe(Arc::clone(&held), events.clone()), 1, bindings).map(Some)
            },
        )));
        let _tap = owner.lock().unwrap().tap().unwrap();
        menu.set_feedback_owner(&owner);
        menu.set_pause(Arc::clone(&pause));
        let (itx, mut input) = channel(8);
        let (wtx, _window) = channel(8);
        let mut f = EventForwarder::new(itx, wtx);
        f.register_windows(&[1]);
        f.set_pause(Arc::clone(&pause));
        f.set_menu(menu);
        let check = |closed| assert_eq!(seen.try_recv().unwrap(), (closed, false));
        let service = || owner.lock().unwrap().service(&settings, pause.is_held());
        let press = |f: &mut EventForwarder, scancode, ts| {
            f.forward(&key(true, scancode, ts, false));
            f.forward(&key(false, scancode, ts + 1, false));
        };
        assert_eq!(
            owner
                .lock()
                .unwrap()
                .attach(Some(map), true, &settings, false),
            FeedbackStatus::Armed
        );
        check(false);
        // Two presses within one drain. The final pause sample is unchanged.
        press(&mut f, Scancode::P, 1);
        assert!(pause.has_reason(PauseReason::Manual));
        press(&mut f, Scancode::P, 3);
        assert!(!pause.is_held());
        check(false);
        check(true);
        assert_eq!(service(), FeedbackStatus::Armed);
        check(false);

        press(&mut f, Scancode::Escape, 5);
        assert!(pause.has_reason(PauseReason::Menu));
        check(false);
        check(true);
        press(&mut f, Scancode::P, 7);
        press(&mut f, Scancode::Escape, 9);
        assert!(pause.has_reason(PauseReason::Manual));
        assert_eq!(service(), FeedbackStatus::Paused);
        press(&mut f, Scancode::P, 11);
        assert_eq!(service(), FeedbackStatus::Armed);
        check(false);

        f.set_focus_pause(false);
        f.forward(&win(13, 1, SdlWindowEvent::FocusGained));
        f.forward(&win(14, 1, SdlWindowEvent::FocusLost));
        f.poll(15);
        assert!(!pause.is_held());
        assert!(seen.try_recv().is_err());
        f.set_focus_pause(true);
        f.poll(16);
        check(false);
        check(true);
        assert!(pause.has_reason(PauseReason::Focus));
        pause.set_resume_countdown_s(1);
        f.forward(&win(17, 1, SdlWindowEvent::FocusGained));
        f.poll(18);
        f.poll(1_000_000_017);
        assert!(pause.in_countdown());
        assert_eq!(service(), FeedbackStatus::Paused);
        assert!(seen.try_recv().is_err());
        f.poll(1_000_000_018);
        assert_eq!(service(), FeedbackStatus::Armed);
        check(false);
        owner.lock().unwrap().stop().unwrap();
        check(false);
        check(true);
        assert!(seen.try_recv().is_err());
        assert!(input.pop().is_none());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
