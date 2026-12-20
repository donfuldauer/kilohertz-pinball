//! KP-223 (#520) pause, main-thread side: the Pause host action, the menu
//! and focus triggers, the input gate while held and the reconciliation at
//! resume, through the real `EventForwarder` and `MenuController`.
//!
//! GPU-free, no SDL init, no sleeping and no wall-clock assertions (R6):
//! SDL events are built as plain values. Config files live under
//! `CARGO_TARGET_TMPDIR`.
//!
//! Requirements checked: 4 (triggers), 5 (input reconciliation, no
//! forwarding while paused, bounded FIFO), 6 (countdown), 9 (settings apply
//! live).

use pin_app::orchestrator::pause::{PauseReason, PauseState, SimInputs};
use pin_app::platform::{EventForwarder, InputRouter};
use pin_app::ui::{MenuController, MenuInput, SettingChange};
use pin_core::spsc::{SpscConsumer, channel};
use pin_core::{CabinetInput, InputEvent, InputEventKind};
use sdl3::event::{Event, WindowEvent as SdlWindowEvent};
use sdl3::gamepad::Button;
use sdl3::joystick::JoystickId;
use sdl3::keyboard::{Mod, Scancode};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

const S: u64 = 1_000_000_000;

struct TestDir(PathBuf);

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fresh_dir(tag: &str) -> TestDir {
    static N: AtomicU32 = AtomicU32::new(0);
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "impl_pause_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    TestDir(d)
}

fn key(down: bool, sc: Scancode, ts: u64) -> Event {
    if down {
        Event::KeyDown {
            timestamp: ts,
            window_id: 1,
            keycode: None,
            scancode: Some(sc),
            keymod: Mod::NOMOD,
            repeat: false,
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
            repeat: false,
            which: 0,
            raw: 0,
        }
    }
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

fn win(ts: u64, window_id: u32, e: SdlWindowEvent) -> Event {
    Event::Window {
        timestamp: ts,
        window_id,
        win_event: e,
    }
}

fn drain(rx: &mut SpscConsumer<InputEvent>) -> Vec<InputEvent> {
    std::iter::from_fn(|| rx.pop()).collect()
}

struct Rig {
    f: EventForwarder,
    rx: SpscConsumer<InputEvent>,
    pause: Arc<PauseState>,
    _dir: TestDir,
}

/// A forwarder with the default router, a menu on a fresh `config.toml`
/// and a pause state wired as the app wires it (`ring` events of input
/// ring capacity).
fn rig(tag: &str, ring: usize) -> Rig {
    let dir = fresh_dir(tag);
    let (itx, irx) = channel(ring);
    let (wtx, _wrx) = channel(64);
    let mut f = EventForwarder::new(itx, wtx);
    f.set_router(InputRouter::new());
    let pause = Arc::new(PauseState::new());
    let (mut menu, warnings) = MenuController::load(dir.0.join("config.toml"));
    assert!(warnings.is_empty(), "{warnings:?}");
    menu.set_pause(Arc::clone(&pause));
    f.set_menu(menu);
    f.set_pause(Arc::clone(&pause));
    f.register_windows(&[10, 11]);
    Rig {
        f,
        rx: irx,
        pause,
        _dir: dir,
    }
}

fn button(ts: u64, input: CabinetInput, pressed: bool) -> InputEvent {
    InputEvent::button(ts, input, pressed)
}

/// Requirement 4 (a): `P`, `Pause` and the gamepad Back button toggle the
/// manual reason; none reaches the input ring; releases are swallowed.
#[test]
fn pause_keys_and_back_toggle_manual() {
    let mut r = rig("toggle", 64);
    for (down, up) in [
        (key(true, Scancode::P, 10), key(false, Scancode::P, 11)),
        (
            key(true, Scancode::Pause, 20),
            key(false, Scancode::Pause, 21),
        ),
        (pad(true, Button::Back, 30), pad(false, Button::Back, 31)),
    ] {
        assert!(!r.pause.is_paused());
        r.f.forward(&down);
        assert!(r.pause.has_reason(PauseReason::Manual));
        r.f.forward(&up);
        assert!(r.pause.has_reason(PauseReason::Manual));
        let t = down.get_timestamp();
        r.f.forward(&match down {
            Event::KeyDown { scancode, .. } => key(true, scancode.unwrap(), t + 5),
            _ => pad(true, Button::Back, t + 5),
        });
        assert!(!r.pause.is_paused());
    }
    assert!(
        drain(&mut r.rx).is_empty(),
        "no pause event reaches the sim"
    );
}

/// Requirement 4 (a): gamepad Back no longer tilts; D-pad down does (with
/// the menu closed), through the device profile.
#[test]
fn dpad_down_tilts_and_back_does_not() {
    let mut r = rig("tilt", 64);
    r.f.forward(&pad(true, Button::DPadDown, 5));
    r.f.forward(&pad(false, Button::DPadDown, 6));
    assert_eq!(
        drain(&mut r.rx),
        [
            button(5, CabinetInput::Tilt, true),
            button(6, CabinetInput::Tilt, false)
        ]
    );
    r.f.forward(&pad(true, Button::Back, 7));
    r.f.forward(&pad(true, Button::Back, 8));
    assert!(drain(&mut r.rx).is_empty());
    // Without a router, the default keymap maps D-pad down to tilt too.
    let (itx, mut irx) = channel(8);
    let (wtx, _w) = channel(8);
    let mut f = EventForwarder::new(itx, wtx);
    f.forward(&pad(true, Button::DPadDown, 9));
    f.forward(&pad(true, Button::Back, 10));
    assert_eq!(drain(&mut irx), [button(9, CabinetInput::Tilt, true)]);
}

/// Requirement 5: while paused nothing reaches the input ring (a million
/// events cannot overflow it); at resume a flipper held through the pause
/// gets no new event (it stays up), one released during the pause gets its
/// release and one pressed during it its press, stamped at the resume.
#[test]
fn reconcile_at_resume_and_no_overflow() {
    let mut r = rig("reconcile", 16);
    r.f.forward(&key(true, Scancode::LShift, 100));
    r.f.forward(&key(true, Scancode::RShift, 110));
    assert_eq!(drain(&mut r.rx).len(), 2);
    r.f.forward(&key(true, Scancode::P, 200));
    assert!(r.f.input_gated());
    // During the pause: right released, Launch pressed, then a million
    // presses and releases of the upper flipper.
    r.f.forward(&key(false, Scancode::RShift, 300));
    r.f.forward(&key(true, Scancode::Space, 310));
    for i in 0..500_000u64 {
        r.f.forward(&key(true, Scancode::LCtrl, 400 + 2 * i));
        r.f.forward(&key(false, Scancode::LCtrl, 401 + 2 * i));
    }
    assert!(drain(&mut r.rx).is_empty());
    let st = r.f.stats();
    assert_eq!(st.input_dropped, 0);
    assert!(r.f.retained_releases().is_empty());
    assert_eq!(r.f.paused_suppressed(), 1_000_002);
    let given = r.f.sim_given();
    assert!(given.is_pressed(CabinetInput::LeftFlipper));
    assert!(given.is_pressed(CabinetInput::RightFlipper));
    // Resume at t = 5 s.
    r.f.forward(&key(true, Scancode::P, 5 * S));
    assert!(!r.pause.is_held() && !r.f.input_gated());
    assert_eq!(
        drain(&mut r.rx),
        [
            button(5 * S, CabinetInput::RightFlipper, false),
            button(5 * S, CabinetInput::Launch, true),
        ]
    );
    let after = r.f.sim_given();
    assert!(after.is_pressed(CabinetInput::LeftFlipper));
    assert!(!after.is_pressed(CabinetInput::RightFlipper));
    // Afterwards input flows again.
    r.f.forward(&key(false, Scancode::LShift, 5 * S + 10));
    assert_eq!(
        drain(&mut r.rx),
        [button(5 * S + 10, CabinetInput::LeftFlipper, false)]
    );
}

/// Requirement 4 (b) with the default `pause_on_menu`: the menu pauses,
/// the opening still releases what the sim holds (`ReleaseToSim`), and at
/// the close a flipper held through the menu pause is pressed again at the
/// resume time (it stays up). With `pause_on_menu` off the menu pauses
/// nothing; turning it off while the menu is open resumes at once.
#[test]
fn menu_pauses_by_default_and_follows_the_setting() {
    let mut r = rig("menu", 64);
    r.f.forward(&key(true, Scancode::LShift, 100));
    drain(&mut r.rx);
    r.f.forward(&key(true, Scancode::Escape, 200));
    assert!(r.pause.has_reason(PauseReason::Menu));
    assert_eq!(
        drain(&mut r.rx),
        [button(200, CabinetInput::LeftFlipper, false)]
    );
    r.f.forward(&key(false, Scancode::Escape, 210));
    r.f.forward(&key(true, Scancode::Escape, 3 * S));
    assert!(!r.pause.is_held());
    assert_eq!(
        drain(&mut r.rx),
        [button(3 * S, CabinetInput::LeftFlipper, true)]
    );
    // pause_on_menu off: open the menu, go to the Game tab's first row and
    // toggle it; the menu reason clears while the menu stays open.
    r.f.forward(&key(false, Scancode::Escape, 3 * S + 1));
    r.f.forward(&key(true, Scancode::Escape, 4 * S));
    assert!(r.pause.is_paused());
    let m = r.f.menu_mut().unwrap();
    m.apply(
        MenuInput::Set(SettingChange::PauseOnMenu(false)),
        4 * S + 5,
        &mut |_| {},
    );
    assert!(m.is_open());
    assert!(!m.config().game.pause_on_menu);
    r.f.poll(4 * S + 6);
    assert!(!r.pause.is_held());
    // Closing and reopening now pauses nothing.
    r.f.forward(&key(true, Scancode::Escape, 5 * S));
    r.f.forward(&key(true, Scancode::Escape, 6 * S));
    assert!(r.f.menu().unwrap().is_open());
    assert!(!r.pause.is_held());
}

/// Requirement 4 (c): only a loss of focus by the whole app (or a
/// minimised playfield window) pauses; focus moving to the app's other
/// window does not; the setting applies live.
#[test]
fn focus_loss_and_minimise_pause() {
    let mut r = rig("focus", 64);
    r.f.forward(&win(1, 10, SdlWindowEvent::FocusGained));
    r.f.poll(2);
    assert!(!r.pause.is_paused());
    // Focus moves from the playfield to the backglass window in one batch.
    r.f.forward(&win(3, 10, SdlWindowEvent::FocusLost));
    r.f.forward(&win(3, 11, SdlWindowEvent::FocusGained));
    r.f.poll(4);
    assert!(!r.pause.is_paused());
    // The app loses focus.
    r.f.forward(&win(5, 11, SdlWindowEvent::FocusLost));
    r.f.poll(6);
    assert!(r.pause.has_reason(PauseReason::Focus));
    r.f.forward(&win(7, 10, SdlWindowEvent::FocusGained));
    r.f.poll(8);
    assert!(!r.pause.is_paused());
    // Minimised playfield window.
    r.f.forward(&win(9, 10, SdlWindowEvent::Minimized));
    r.f.poll(10);
    assert!(r.pause.has_reason(PauseReason::Focus));
    r.f.forward(&win(11, 10, SdlWindowEvent::Restored));
    r.f.poll(12);
    assert!(!r.pause.is_paused());
    // Minimising a secondary window does not pause.
    r.f.forward(&win(13, 11, SdlWindowEvent::Minimized));
    r.f.poll(14);
    assert!(!r.pause.is_paused());
    // The setting off: the focus reason clears live.
    r.f.forward(&win(15, 10, SdlWindowEvent::FocusLost));
    r.f.poll(16);
    assert!(r.pause.is_paused());
    r.f.menu_mut()
        .unwrap()
        .apply(MenuInput::Toggle, 17, &mut |_| {});
    r.f.menu_mut().unwrap().apply(
        MenuInput::Set(SettingChange::PauseOnFocusLoss(false)),
        18,
        &mut |_| {},
    );
    r.f.menu_mut()
        .unwrap()
        .apply(MenuInput::Toggle, 19, &mut |_| {});
    r.f.poll(20);
    assert!(!r.pause.is_held(), "{}", r.pause.reasons());
}

/// Fix for the shared-display hang (KP-223): with focus pause forbidden
/// (what the app does for `--run-frames` / `--run-ticks` / `--run-ms`
/// runs) focus loss and minimising never pause, and forbidding it clears a
/// focus reason already set; the Pause input still pauses.
#[test]
fn bounded_run_is_not_paused_by_focus_loss() {
    let mut r = rig("bounded", 64);
    assert!(r.f.focus_pause());
    r.f.forward(&win(1, 10, SdlWindowEvent::FocusGained));
    r.f.forward(&win(2, 10, SdlWindowEvent::FocusLost));
    r.f.poll(3);
    assert!(r.pause.has_reason(PauseReason::Focus));
    r.f.set_focus_pause(false);
    assert!(!r.f.focus_pause());
    r.f.poll(4);
    assert!(!r.pause.is_held());
    r.f.forward(&win(5, 10, SdlWindowEvent::Minimized));
    r.f.poll(6);
    assert!(!r.pause.is_held());
    r.f.forward(&key(true, Scancode::P, 7));
    assert!(r.pause.has_reason(PauseReason::Manual));
}

/// Requirement 6: with a resume countdown the game stays held after the
/// last reason clears until the countdown ends; the input is reconciled
/// only then; a re-pause during the countdown cancels it.
#[test]
fn countdown_holds_input_until_it_ends() {
    let mut r = rig("countdown", 64);
    r.f.menu_mut()
        .unwrap()
        .apply(MenuInput::Toggle, 1, &mut |_| {});
    r.f.menu_mut().unwrap().apply(
        MenuInput::Set(SettingChange::ResumeCountdown(2)),
        2,
        &mut |_| {},
    );
    // Closing the menu starts the countdown at the next look.
    r.f.forward(&key(true, Scancode::Escape, 10));
    assert!(r.pause.is_held() && r.pause.in_countdown());
    r.f.poll(S);
    assert_eq!(r.pause.countdown_remaining_s(), Some(2));
    r.f.forward(&key(true, Scancode::LShift, S + 10));
    r.f.poll(2 * S + 1);
    assert_eq!(r.pause.countdown_remaining_s(), Some(1));
    assert!(drain(&mut r.rx).is_empty());
    // A re-pause cancels; the next resume counts again from the start.
    r.f.forward(&key(true, Scancode::P, 2 * S + 5));
    assert!(!r.pause.in_countdown() && r.pause.is_paused());
    r.f.forward(&key(true, Scancode::P, 2 * S + 6));
    r.f.poll(2 * S + 7);
    r.f.poll(4 * S);
    assert!(r.pause.is_held());
    r.f.poll(4 * S + 7);
    assert!(!r.pause.is_held());
    assert_eq!(
        drain(&mut r.rx),
        [button(4 * S + 7, CabinetInput::LeftFlipper, true)]
    );
}

/// A table swap while paused keeps the gate closed; the resume reconciles
/// against what the new simulation was given (nothing).
#[test]
fn swap_while_paused_keeps_the_gate() {
    let mut r = rig("swap", 64);
    r.f.forward(&key(true, Scancode::LShift, 1));
    r.f.forward(&key(true, Scancode::P, 2));
    let (itx, mut irx) = channel(64);
    let (wtx, _w) = channel(8);
    r.f.replace_channels(itx, wtx);
    assert!(r.f.input_gated());
    assert_eq!(r.f.sim_given(), SimInputs::NEUTRAL);
    r.f.forward(&key(true, Scancode::P, 3));
    assert_eq!(
        drain(&mut irx),
        [button(3, CabinetInput::LeftFlipper, true)]
    );
    // Without a pause state nothing is ever gated.
    let (itx, mut irx) = channel(8);
    let (wtx, _w) = channel(8);
    let mut f = EventForwarder::new(itx, wtx);
    assert!(f.pause().is_none());
    f.forward(&key(true, Scancode::P, 1));
    f.forward(&key(true, Scancode::LShift, 2));
    assert!(!f.input_gated());
    assert!(matches!(
        drain(&mut irx)[..],
        [InputEvent {
            kind: InputEventKind::Button {
                input: CabinetInput::LeftFlipper,
                pressed: true
            },
            ..
        }]
    ));
    f.poll(3);
}
