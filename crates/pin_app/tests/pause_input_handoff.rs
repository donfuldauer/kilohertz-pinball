//! What the simulation holds after a pause, a menu or a table swap must
//! match what the player holds, through the real `EventForwarder`,
//! `InputRouter` and `MenuController`.
//!
//! GPU-free, no SDL init, no sleeping and no wall-clock assertions: SDL
//! events are built as plain values. Config files live under
//! `CARGO_TARGET_TMPDIR`.

use pin_app::orchestrator::SimLoop;
use pin_app::orchestrator::pause::PauseState;
use pin_app::platform::{EventForwarder, InputRouter};
use pin_app::ui::{MenuController, MenuInput, SettingChange};
use pin_core::spsc::{SpscConsumer, channel};
use pin_core::{
    CabinetAxis, CabinetInput, FrameStateSnapshot, InputEvent, InputEventKind, SimStep,
    TripleBuffer,
};
use sdl3::event::Event;
use sdl3::gamepad::Axis;
use sdl3::joystick::JoystickId;
use sdl3::keyboard::{Mod, Scancode};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

const MS: u64 = 1_000_000;
const MENU_KEEPS_RUNNING: &str = "[game]\npause_on_menu = false\n";

struct TestDir(PathBuf);

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn fresh_dir() -> TestDir {
    static N: AtomicU32 = AtomicU32::new(0);
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "pause_input_handoff_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    TestDir(d)
}

struct Rig {
    f: EventForwarder,
    rx: SpscConsumer<InputEvent>,
    pause: Arc<PauseState>,
    _dir: TestDir,
}

/// A forwarder with `router`, a menu on `config` and a pause state, wired
/// as the app wires them.
fn rig_with(config: &str, router: InputRouter) -> Rig {
    let dir = fresh_dir();
    let path = dir.0.join("config.toml");
    std::fs::write(&path, config).unwrap();
    let (itx, rx) = channel(64);
    let mut f = EventForwarder::new(itx, channel(8).0);
    f.set_router(router);
    let pause = Arc::new(PauseState::new());
    let (mut menu, warnings) = MenuController::load(path);
    assert!(warnings.is_empty(), "{warnings:?}");
    menu.set_pause(Arc::clone(&pause));
    f.set_menu(menu);
    f.set_pause(Arc::clone(&pause));
    Rig {
        f,
        rx,
        pause,
        _dir: dir,
    }
}

fn key(down: bool, sc: Scancode, timestamp: u64) -> Event {
    if down {
        Event::KeyDown {
            timestamp,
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
            timestamp,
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

fn stick(axis: Axis, value: i16, timestamp: u64) -> Event {
    Event::GamepadAxisMotion {
        timestamp,
        which: JoystickId::new(3),
        axis,
        value,
    }
}

fn drain(rx: &mut SpscConsumer<InputEvent>) -> Vec<InputEvent> {
    std::iter::from_fn(|| rx.pop()).collect()
}

/// Records every `NudgeX` value the simulation is given.
#[derive(Default)]
struct NudgeLog(Vec<f32>);

impl SimStep for NudgeLog {
    fn step_1ms(&mut self, _: u64, inputs: &[InputEvent], _: &mut FrameStateSnapshot) {
        for e in inputs {
            if let InputEventKind::Axis {
                axis: CabinetAxis::NudgeX,
                value,
            } = e.kind
            {
                self.0.push(value);
            }
        }
    }
}

/// The `NudgeX` values the simulation sees when `events` arrive during a
/// manual pause that ends at 200 ms, with the shipped nudge-key profile.
fn nudges_after_pause(events: &[Event]) -> Vec<f32> {
    let router = InputRouter::with_keyboard_profile(
        pin_input::profiles::builtin_profile("xarcade_keyboard").unwrap(),
    );
    let Rig {
        mut f,
        rx,
        pause,
        _dir,
    } = rig_with("", router);
    let (writer, _reader) = TripleBuffer::new(FrameStateSnapshot::default());
    let mut lp = SimLoop::new(NudgeLog::default(), rx, writer);
    lp.set_timed_nudges(f.clock_nudges());
    f.forward(&key(true, Scancode::P, MS));
    assert!(pause.is_held());
    for e in events {
        f.forward(e);
    }
    f.poll(100 * MS);
    f.forward(&key(true, Scancode::P, 200 * MS));
    assert!(!pause.is_held());
    for ms in 201..600 {
        f.poll(ms * MS);
        lp.run_ticks(1);
    }
    std::mem::take(&mut lp.sim_mut().0)
}

/// A digital nudge is a short pulse: tapped while the game is held it is
/// over at the resume, not a constant shove.
#[test]
fn nudge_key_tapped_while_paused_is_gone_at_resume() {
    let tap = [
        key(true, Scancode::Right, 2 * MS),
        key(false, Scancode::Right, 3 * MS),
    ];
    let got = nudges_after_pause(&tap);
    assert!(got.is_empty(), "{got:?}");
}

/// An analog nudge axis is a position: it resumes at its latest value, also
/// when a nudge key was tapped after it moved.
#[test]
fn analog_nudge_moved_while_paused_resumes_at_its_latest_value() {
    let got = nudges_after_pause(&[
        stick(Axis::RightX, 8192, 2 * MS),
        stick(Axis::RightX, 16384, 3 * MS),
        key(true, Scancode::Right, 4 * MS),
        key(false, Scancode::Right, 5 * MS),
    ]);
    assert_eq!(got.len(), 1, "{got:?}");
    assert!((got[0] - 0.5).abs() < 0.01, "{got:?}");
}

fn rig(config: &str) -> Rig {
    rig_with(config, InputRouter::new())
}

fn press(ts: u64, input: CabinetInput) -> InputEvent {
    InputEvent::button(ts, input, true)
}

fn release(ts: u64, input: CabinetInput) -> InputEvent {
    InputEvent::button(ts, input, false)
}

/// The press that closes the menu belongs to the menu: the simulation gets
/// that button only when it is released and pressed again.
#[test]
fn press_that_closes_the_menu_is_withheld_until_pressed_again() {
    let mut r = rig("");
    r.f.forward(&key(true, Scancode::Escape, 1));
    r.f.forward(&key(false, Scancode::Escape, 2));
    assert!(r.f.menu().unwrap().is_open() && r.pause.is_held());
    // Action is Back, which closes the menu from the tab bar.
    r.f.forward(&key(true, Scancode::A, 3));
    assert!(!r.f.menu().unwrap().is_open() && !r.pause.is_held());
    assert_eq!(drain(&mut r.rx), []);
    // A later pause does not bring the withheld press back.
    r.f.forward(&key(true, Scancode::P, 4));
    r.f.forward(&key(true, Scancode::P, 5));
    assert_eq!(drain(&mut r.rx), []);
    r.f.forward(&key(false, Scancode::A, 6));
    r.f.forward(&key(true, Scancode::A, 7));
    assert_eq!(
        drain(&mut r.rx).last(),
        Some(&press(7, CabinetInput::Action))
    );
}

/// A button the simulation held before the pause, pressed again under the
/// menu, is released at the resume and stays withheld through later pauses.
#[test]
fn button_pressed_again_under_the_menu_is_released_and_withheld() {
    let mut r = rig("");
    r.f.forward(&key(true, Scancode::LShift, 1));
    r.f.forward(&key(true, Scancode::P, 2));
    r.f.forward(&key(true, Scancode::Escape, 3));
    r.f.forward(&key(false, Scancode::LShift, 4));
    r.f.forward(&key(true, Scancode::LShift, 5));
    r.f.forward(&key(true, Scancode::Escape, 6));
    drain(&mut r.rx);
    r.f.forward(&key(true, Scancode::P, 7));
    assert_eq!(drain(&mut r.rx), [release(7, CabinetInput::LeftFlipper)]);
    r.f.forward(&key(true, Scancode::P, 8));
    r.f.forward(&key(true, Scancode::P, 9));
    assert_eq!(drain(&mut r.rx), []);
}

/// A menu opened and closed during a manual pause must not make the menu
/// forget that the simulation still holds a flipper: the next opening
/// releases it.
#[test]
fn menu_opened_after_a_pause_releases_a_flipper_still_held() {
    let mut r = rig(MENU_KEEPS_RUNNING);
    r.f.forward(&key(true, Scancode::LShift, 1));
    r.f.forward(&key(true, Scancode::P, 2));
    r.f.forward(&key(true, Scancode::Escape, 3));
    r.f.forward(&key(true, Scancode::Escape, 4));
    r.f.forward(&key(true, Scancode::P, 5));
    assert!(!r.f.input_gated() && !r.f.menu().unwrap().is_open());
    assert_eq!(drain(&mut r.rx), [press(1, CabinetInput::LeftFlipper)]);
    r.f.forward(&key(true, Scancode::Escape, 6));
    assert_eq!(drain(&mut r.rx), [release(6, CabinetInput::LeftFlipper)]);
    r.f.forward(&key(false, Scancode::LShift, 7));
    r.f.forward(&key(true, Scancode::Escape, 8));
    assert_eq!(drain(&mut r.rx), []);
    assert_eq!(r.f.sim_given().buttons, 0);
}

/// Holds the left flipper and a full plunger pull, swaps the table with
/// `swap_key` toggling a pause or the menu around the swap (`None`: neither)
/// and returns what the new simulation is given.
fn swap_with_held_inputs(config: &str, swap_key: Option<Scancode>) -> Vec<InputEvent> {
    let mut r = rig(config);
    r.f.forward(&key(true, Scancode::LShift, 1));
    r.f.forward(&stick(Axis::LeftY, 32767, 2));
    assert_eq!(drain(&mut r.rx).len(), 2);
    if let Some(sc) = swap_key {
        r.f.forward(&key(true, sc, 3));
    }
    let (itx, mut irx) = channel(64);
    r.f.replace_channels(itx, channel(8).0);
    r.f.poll(4);
    if let Some(sc) = swap_key {
        assert_eq!(drain(&mut irx), [], "held back until {sc:?} ends it");
        r.f.forward(&key(true, sc, 5));
    }
    r.f.poll(6);
    r.f.poll(7);
    drain(&mut irx)
}

/// A new simulation starts with nothing pressed: whatever the player holds
/// at the swap is sent to it once, as soon as neither a pause nor the menu
/// holds input back.
#[test]
fn held_inputs_reach_the_simulation_after_a_table_swap() {
    for (config, swap_key, at) in [
        (MENU_KEEPS_RUNNING, None, 4),
        (MENU_KEEPS_RUNNING, Some(Scancode::Escape), 5),
        ("", Some(Scancode::Escape), 5),
        ("", Some(Scancode::P), 5),
    ] {
        let got = swap_with_held_inputs(config, swap_key);
        assert_eq!(got.len(), 2, "{config:?} {swap_key:?}: {got:?}");
        assert_eq!(got[0], press(at, CabinetInput::LeftFlipper));
        assert_eq!(got[1].timestamp_ns, at);
        assert!(
            matches!(
                got[1].kind,
                InputEventKind::Axis { axis: CabinetAxis::Plunger, value } if value > 0.9
            ),
            "{got:?}"
        );
    }
}

/// The plunger position the simulation is given for a pull to `raw`.
fn plunger_at(r: &mut Rig, raw: f32, ts: u64) -> f32 {
    r.f.forward(&stick(Axis::LeftY, (raw * 32767.0) as i16, ts));
    drain(&mut r.rx)
        .iter()
        .rev()
        .find_map(|e| match e.kind {
            InputEventKind::Axis {
                axis: CabinetAxis::Plunger,
                value,
            } => Some(value),
            _ => None,
        })
        .expect("a plunger event")
}

/// The saved plunger calibration applies from the first reading, a menu
/// edit applies at once, and a replaced router keeps it.
#[test]
fn plunger_calibration_from_the_settings_is_applied() {
    assert!(plunger_at(&mut rig(""), 0.2, MS) > 0.1, "default deadzone");

    let mut r = rig("[calibration.plunger]\ndeadzone = 0.4\n");
    assert_eq!(plunger_at(&mut r, 0.2, MS), 0.0);
    r.f.replace_router(2 * MS, InputRouter::new());
    assert_eq!(plunger_at(&mut r, 0.2, 3 * MS), 0.0);

    r.f.forward(&key(true, Scancode::Escape, 4 * MS));
    r.f.menu_mut().unwrap().apply(
        MenuInput::Set(SettingChange::PlungerDeadzone(0.05)),
        5 * MS,
        &mut |_| {},
    );
    r.f.forward(&key(true, Scancode::Escape, 6 * MS));
    assert!(plunger_at(&mut r, 0.2, 7 * MS) > 0.1);
}

/// The axis events in `events`, as (timestamp, axis, value).
fn axis_events(events: &[InputEvent]) -> Vec<(u64, CabinetAxis, f32)> {
    events
        .iter()
        .filter_map(|e| match e.kind {
            InputEventKind::Axis { axis, value } => Some((e.timestamp_ns, axis, value)),
            _ => None,
        })
        .collect()
}

/// Opening the menu gives the simulation a neutral axis; closing it gives
/// back what the player still holds, at the latest value moved to under the
/// menu, whether or not the menu paused the game.
#[test]
fn held_axis_resumes_at_its_latest_value_when_the_menu_closes() {
    for config in ["", MENU_KEEPS_RUNNING] {
        for (sdl, axis) in [
            (Axis::TriggerLeft, CabinetAxis::LeftFlipper),
            (Axis::LeftY, CabinetAxis::Plunger),
            (Axis::RightX, CabinetAxis::NudgeX),
        ] {
            for (moved, want) in [(None, 1.0), (Some(16384), 0.5), (Some(0), 0.0)] {
                let what = format!("{config:?} {axis:?} {moved:?}");
                let mut r = rig(config);
                r.f.forward(&stick(sdl, 32767, MS));
                drain(&mut r.rx);
                r.f.forward(&key(true, Scancode::Escape, 2 * MS));
                assert_eq!(drain(&mut r.rx), [InputEvent::axis(2 * MS, axis, 0.0)]);
                if let Some(v) = moved {
                    r.f.forward(&stick(sdl, v, 3 * MS));
                }
                r.f.poll(4 * MS);
                assert_eq!(drain(&mut r.rx), [], "{what}: the menu is open");
                r.f.forward(&key(true, Scancode::Escape, 5 * MS));
                r.f.poll(6 * MS);
                let got = axis_events(&drain(&mut r.rx));
                if want == 0.0 {
                    assert_eq!(got, [], "{what}");
                    continue;
                }
                assert_eq!(got.len(), 1, "{what}: {got:?}");
                assert_eq!((got[0].0, got[0].1), (5 * MS, axis), "{what}");
                assert!((got[0].2 - want).abs() < 0.02, "{what}: {got:?}");
                // The menu knows the simulation holds it again.
                r.f.forward(&key(true, Scancode::Escape, 7 * MS));
                assert_eq!(drain(&mut r.rx), [InputEvent::axis(7 * MS, axis, 0.0)]);
            }
        }
    }
}

/// A menu visit inside a manual pause changes nothing for the simulation:
/// an axis held throughout stays held through this resume and a later one,
/// and one moved under the menu resumes at its latest value.
#[test]
fn held_axis_survives_a_menu_visit_during_a_manual_pause() {
    for config in ["", MENU_KEEPS_RUNNING] {
        for moved in [None, Some(16384)] {
            let mut r = rig(config);
            r.f.forward(&stick(Axis::TriggerLeft, 32767, 1));
            r.f.forward(&key(true, Scancode::P, 2));
            r.f.forward(&key(true, Scancode::Escape, 3));
            if let Some(v) = moved {
                r.f.forward(&stick(Axis::TriggerLeft, v, 4));
            }
            r.f.forward(&key(true, Scancode::Escape, 5));
            drain(&mut r.rx);
            r.f.forward(&key(true, Scancode::P, 6));
            let got = axis_events(&drain(&mut r.rx));
            assert_eq!(got.len(), usize::from(moved.is_some()), "{got:?}");
            let slot = CabinetAxis::ALL
                .iter()
                .position(|a| *a == CabinetAxis::LeftFlipper)
                .unwrap();
            let want = if moved.is_some() { 0.5 } else { 1.0 };
            assert!((r.f.sim_given().axes[slot] - want).abs() < 0.01);
            r.f.forward(&key(true, Scancode::P, 7));
            r.f.forward(&key(true, Scancode::P, 8));
            assert_eq!(drain(&mut r.rx), [], "a later pause changes nothing");
        }
    }
}

/// Under a menu that keeps the game running, a nudge key tapped is a pulse
/// that is not sent at the close, and a flipper key still held is not
/// pressed again; the held analog axis alone comes back.
#[test]
fn closing_the_menu_restores_neither_nudge_pulses_nor_buttons() {
    let router = InputRouter::with_keyboard_profile(
        pin_input::profiles::builtin_profile("xarcade_keyboard").unwrap(),
    );
    let mut r = rig_with(MENU_KEEPS_RUNNING, router);
    r.f.forward(&key(true, Scancode::LShift, MS));
    r.f.forward(&stick(Axis::TriggerLeft, 32767, 2 * MS));
    r.f.forward(&key(true, Scancode::Escape, 3 * MS));
    r.f.forward(&key(true, Scancode::Right, 4 * MS));
    drain(&mut r.rx);
    r.f.forward(&key(true, Scancode::Escape, 5 * MS));
    let got = drain(&mut r.rx);
    assert_eq!(
        got,
        [InputEvent::axis(5 * MS, CabinetAxis::LeftFlipper, 1.0)]
    );
}

/// With two gamepads on one axis the simulation gets back the value it had
/// before the menu: the latest one, whichever gamepad sent it.
#[test]
fn closing_the_menu_restores_the_latest_of_two_gamepads() {
    let mut r = rig(MENU_KEEPS_RUNNING);
    let trigger = |which, value, timestamp| Event::GamepadAxisMotion {
        timestamp,
        which: JoystickId::new(which),
        axis: Axis::TriggerLeft,
        value,
    };
    r.f.forward(&trigger(3, 8192, 1));
    r.f.forward(&trigger(4, 32767, 2));
    r.f.forward(&key(true, Scancode::Escape, 3));
    drain(&mut r.rx);
    r.f.forward(&key(true, Scancode::Escape, 4));
    assert_eq!(
        drain(&mut r.rx),
        [InputEvent::axis(4, CabinetAxis::LeftFlipper, 1.0)]
    );
}
