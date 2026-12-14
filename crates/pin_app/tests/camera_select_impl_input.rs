//! #101 KP-021 Implementer tests: camera keys and buttons (SPEC §7.2
//! REQ-CAM-002). Camera keys (`F1`–`F12`, `V`, `B`) and gamepad camera
//! buttons (D-pad right/left) map to camera actions, are consumed by the
//! input router before any device profile on every built-in profile, never
//! produce a cabinet input, never disturb held flippers, are bound by no
//! shipped profile, and through the event forwarder change the menu's
//! settings (saved to `config.toml`) without touching the input ring.

use pin_app::platform::keymap::{
    CAMERA_ACTION_CAPACITY, CameraAction, camera_button_action, camera_key_action, key_input,
};
use pin_app::platform::{EventForwarder, InputRouter, Translated};
use pin_app::ui::{
    AppConfig, CameraPreset, MenuController, MenuInput, SettingChange, is_menu_rescan_button,
    is_menu_rescan_key, is_menu_toggle_button, is_menu_toggle_key,
};
use pin_core::spsc::{SpscConsumer, channel};
use pin_core::{CabinetInput, InputEvent};
use pin_input::{GamepadButton, RawInput, builtin_profiles};
use sdl3::event::Event;
use sdl3::gamepad::Button;
use sdl3::joystick::JoystickId;
use sdl3::keyboard::{Mod, Scancode};
use std::path::{Path, PathBuf};

/// F1..F12 = 58..=69, V = 25, B = 5 (SDL scancodes).
const CAMERA_KEYS: [u32; 14] = [58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 25, 5];

fn expected_key(sc: u32) -> CameraAction {
    match sc {
        25 => CameraAction::Next,
        5 => CameraAction::Previous,
        f => CameraAction::Select((f - 58) as usize),
    }
}

const CAMERA_BUTTONS: [(GamepadButton, CameraAction); 2] = [
    (GamepadButton::DpadRight, CameraAction::Next),
    (GamepadButton::DpadLeft, CameraAction::Previous),
];

/// REQ-CAM-002: every camera key and button maps to its action; key 0..1024
/// other than the fourteen and every other button map to none; the cabinet
/// keymap ignores all camera keys.
#[test]
fn req_cam_002_keymap_actions() {
    for sc in CAMERA_KEYS {
        assert_eq!(camera_key_action(sc), Some(expected_key(sc)), "{sc}");
    }
    for sc in 0u32..1024 {
        if !CAMERA_KEYS.contains(&sc) {
            assert_eq!(camera_key_action(sc), None, "{sc}");
        }
    }
    for b in GamepadButton::ALL {
        let want = CAMERA_BUTTONS
            .iter()
            .find(|(c, _)| *c == b)
            .map(|(_, a)| *a);
        assert_eq!(camera_button_action(b), want, "{b:?}");
    }
    for sc in [
        Scancode::F1,
        Scancode::F2,
        Scancode::F3,
        Scancode::F4,
        Scancode::F5,
        Scancode::F6,
        Scancode::F7,
        Scancode::F8,
        Scancode::F9,
        Scancode::F10,
        Scancode::F11,
        Scancode::F12,
        Scancode::V,
        Scancode::B,
    ] {
        assert!(CAMERA_KEYS.contains(&(sc as u32)), "{sc:?}");
        assert_eq!(key_input(sc), None, "{sc:?} is not a cabinet key");
    }
    // Not the menu toggle or the rescan input either.
    for sc in CAMERA_KEYS {
        assert!(!is_menu_toggle_key(sc) && !is_menu_rescan_key(sc));
    }
    for (b, _) in CAMERA_BUTTONS {
        assert!(!is_menu_toggle_button(b) && !is_menu_rescan_button(b));
    }
}

/// REQ-CAM-002: no built-in profile binds a camera key or D-pad
/// left/right, as a cabinet button or as a nudge.
#[test]
fn req_cam_002_no_shipped_profile_binds_a_camera_input() {
    for p in builtin_profiles() {
        let raws = p
            .buttons
            .iter()
            .map(|(r, _)| *r)
            .chain(p.nudge_buttons.iter().map(|(r, _)| *r));
        for raw in raws {
            for sc in CAMERA_KEYS {
                assert_ne!(raw, RawInput::Key(sc), "{} binds camera key {sc}", p.id);
            }
            for (b, _) in CAMERA_BUTTONS {
                assert_ne!(raw, RawInput::Button(b), "{} binds {b:?}", p.id);
            }
        }
    }
}

/// REQ-CAM-002: for every built-in profile, on a keyboard router and on a
/// gamepad router, a camera key or button press records exactly its
/// action, emits nothing, holds nothing; its release and a repeat record
/// nothing.
#[test]
fn req_cam_002_router_consumes_camera_inputs_on_every_profile() {
    for p in builtin_profiles() {
        // Keyboard.
        let mut r = InputRouter::with_keyboard_profile(p);
        let mut events = Vec::new();
        for sc in CAMERA_KEYS {
            r.key(1_000, sc, true, &mut |e| events.push(e));
            assert_eq!(r.take_camera_action(), Some(expected_key(sc)), "{}", p.id);
            assert_eq!(r.take_camera_action(), None);
            r.key(2_000, sc, false, &mut |e| events.push(e));
            assert_eq!(r.take_camera_action(), None, "{} release", p.id);
            assert!(CabinetInput::ALL.iter().all(|i| !r.held().is_held(*i)));
        }
        r.poll(500_000_000, &mut |e| events.push(e));
        assert!(events.is_empty(), "{}: {events:?}", p.id);
        // Gamepad.
        let mut r = InputRouter::new();
        assert_eq!(r.add_gamepad_with_profile(7, p), Some(1));
        let mut events = Vec::new();
        for (b, a) in CAMERA_BUTTONS {
            r.button(1_000, 7, b, true, &mut |e| events.push(e));
            assert_eq!(r.take_camera_action(), Some(a), "{} {b:?}", p.id);
            r.button(2_000, 7, b, false, &mut |e| events.push(e));
            assert_eq!(r.take_camera_action(), None);
        }
        r.poll(500_000_000, &mut |e| events.push(e));
        assert!(events.is_empty(), "{}: {events:?}", p.id);
        assert!(CabinetInput::ALL.iter().all(|i| !r.held().is_held(*i)));
        assert_eq!(r.stats().edges, 0);
    }
}

fn key_event(down: bool, sc: Scancode, ts: u64, repeat: bool) -> Event {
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

fn pad_event(down: bool, which: u32, button: Button, ts: u64) -> Event {
    let which = JoystickId::new(which);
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

/// REQ-CAM-002: key repeats of camera keys record nothing (through
/// `route`); the FIFO keeps the oldest `CAMERA_ACTION_CAPACITY` actions and
/// drops newer ones.
#[test]
fn req_cam_002_router_repeats_and_capacity() {
    let mut r = InputRouter::new();
    let mut events = Vec::new();
    assert!(r.route(&key_event(true, Scancode::V, 5, true), &mut |e| {
        events.push(e)
    }));
    assert_eq!(r.take_camera_action(), None);
    for i in 0..(CAMERA_ACTION_CAPACITY + 3) {
        let sc = [Scancode::F1, Scancode::F2, Scancode::F3][i % 3];
        r.route(&key_event(true, sc, 10 + i as u64, false), &mut |e| {
            events.push(e)
        });
        r.route(&key_event(false, sc, 11 + i as u64, false), &mut |e| {
            events.push(e)
        });
    }
    let got: Vec<CameraAction> = std::iter::from_fn(|| r.take_camera_action()).collect();
    let want: Vec<CameraAction> = (0..CAMERA_ACTION_CAPACITY)
        .map(|i| CameraAction::Select(i % 3))
        .collect();
    assert_eq!(got, want);
    // Gamepad through route.
    r.route(&pad_event(true, 3, Button::DPadLeft, 50), &mut |e| {
        events.push(e)
    });
    r.route(&pad_event(false, 3, Button::DPadLeft, 51), &mut |e| {
        events.push(e)
    });
    assert_eq!(r.take_camera_action(), Some(CameraAction::Previous));
    assert_eq!(r.take_camera_action(), None);
    assert!(events.is_empty(), "{events:?}");
}

/// REQ-CAM-002: flippers held on the keyboard and on a gamepad while camera
/// keys and buttons are pressed stay held, with no extra events; their
/// later release still reaches the sim.
#[test]
fn req_cam_002_camera_inputs_never_disturb_held_flippers() {
    for p in builtin_profiles() {
        let kb = p.buttons.iter().find_map(|(r, i)| match (r, i) {
            (RawInput::Key(k), CabinetInput::LeftFlipper) => Some(*k),
            _ => None,
        });
        let pad = p.buttons.iter().find_map(|(r, i)| match (r, i) {
            (RawInput::Button(b), CabinetInput::RightFlipper) => Some(*b),
            _ => None,
        });
        let mut r = InputRouter::with_keyboard_profile(p);
        r.add_gamepad_with_profile(2, p);
        let mut events = Vec::new();
        if let Some(k) = kb {
            r.key(1, k, true, &mut |e| events.push(e));
        }
        if let Some(b) = pad {
            r.button(1, 2, b, true, &mut |e| events.push(e));
        }
        let before = events.len();
        let held: Vec<bool> = CabinetInput::ALL
            .iter()
            .map(|i| r.held().is_held(*i))
            .collect();
        for sc in CAMERA_KEYS {
            r.key(2, sc, true, &mut |e| events.push(e));
            r.key(3, sc, false, &mut |e| events.push(e));
        }
        for (b, _) in CAMERA_BUTTONS {
            r.button(2, 2, b, true, &mut |e| events.push(e));
            r.button(3, 2, b, false, &mut |e| events.push(e));
        }
        assert_eq!(events.len(), before, "{}: {events:?}", p.id);
        let after: Vec<bool> = CabinetInput::ALL
            .iter()
            .map(|i| r.held().is_held(*i))
            .collect();
        assert_eq!(held, after, "{}", p.id);
        if let Some(k) = kb {
            assert!(r.held().is_held(CabinetInput::LeftFlipper));
            r.key(4, k, false, &mut |e| events.push(e));
            assert!(events.contains(&InputEvent::button(4, CabinetInput::LeftFlipper, false)));
        }
    }
}

fn temp_config(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "pin_app_camera_select_impl_{tag}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d.join("config.toml")
}

fn forwarder_with_menu(path: &Path) -> (EventForwarder, SpscConsumer<InputEvent>) {
    let (itx, irx) = channel(64);
    let (wtx, _wrx) = channel(4);
    let mut f = EventForwarder::new(itx, wtx);
    f.set_router(InputRouter::new());
    f.set_menu(MenuController::load(path).0);
    (f, irx)
}

fn drain(rx: &mut SpscConsumer<InputEvent>) -> Vec<InputEvent> {
    std::iter::from_fn(|| rx.pop()).collect()
}

/// REQ-CAM-002: a camera key through `EventForwarder::forward` changes the
/// menu's global preset (menu closed, then open), saves `config.toml`,
/// shows in `take_config_change` and puts nothing in the input ring.
#[test]
fn req_cam_002_forwarder_camera_keys_change_and_save_the_config() {
    let path = temp_config("fwd");
    let (mut f, mut irx) = forwarder_with_menu(&path);
    assert_eq!(
        f.forward(&key_event(true, Scancode::F3, 10, false)),
        Translated::Ignored
    );
    f.forward(&key_event(false, Scancode::F3, 11, false));
    let m = f.menu_mut().unwrap();
    assert!(!m.is_open());
    assert_eq!(m.config().camera_preset, CameraPreset::FullMachine);
    assert_eq!(m.saves(), 1);
    assert_eq!(
        m.take_config_change().map(|c| c.camera_preset),
        Some(CameraPreset::FullMachine)
    );
    let on_disk = AppConfig::load(&path).config;
    assert_eq!(on_disk.camera_preset, CameraPreset::FullMachine);
    // V / B cycle; D-pad right / left too.
    f.forward(&key_event(true, Scancode::V, 20, false));
    assert_eq!(
        f.menu().unwrap().config().camera_preset,
        CameraPreset::HighOverhead
    );
    f.forward(&key_event(true, Scancode::B, 21, false));
    f.forward(&key_event(true, Scancode::B, 22, false));
    assert_eq!(
        f.menu().unwrap().config().camera_preset,
        CameraPreset::StandardLow
    );
    f.forward(&pad_event(true, 4, Button::DPadRight, 23));
    f.forward(&pad_event(false, 4, Button::DPadRight, 24));
    assert_eq!(
        f.menu().unwrap().config().camera_preset,
        CameraPreset::FullMachine
    );
    f.forward(&pad_event(true, 4, Button::DPadLeft, 25));
    assert_eq!(
        f.menu().unwrap().config().camera_preset,
        CameraPreset::StandardLow
    );
    // Menu open: still works.
    f.forward(&key_event(true, Scancode::Escape, 30, false));
    assert!(f.menu().unwrap().is_open());
    f.forward(&key_event(true, Scancode::F12, 31, false));
    assert_eq!(
        f.menu().unwrap().config().camera_preset,
        CameraPreset::BackboxShowcase
    );
    assert_eq!(
        AppConfig::load(&path).config.camera_preset,
        CameraPreset::BackboxShowcase
    );
    assert!(drain(&mut irx).is_empty());
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// REQ-CAM-002: with an override for the current table, keys change the
/// override (not the global preset); a flipper held through camera keys
/// gets no extra event in the ring.
#[test]
fn req_cam_002_forwarder_changes_the_table_override() {
    let path = temp_config("override");
    std::fs::write(
        &path,
        "camera_preset = \"top_down\"\n[camera_overrides]\ngreybox = \"follow_wide\"\n",
    )
    .unwrap();
    let (mut f, mut irx) = forwarder_with_menu(&path);
    f.menu_mut()
        .unwrap()
        .set_current_table(Some("greybox".into()));
    f.forward(&key_event(true, Scancode::LShift, 1, false));
    assert_eq!(
        drain(&mut irx),
        [InputEvent::button(1, CabinetInput::LeftFlipper, true)]
    );
    f.forward(&key_event(true, Scancode::V, 2, false));
    let c = f.menu().unwrap().config().clone();
    assert_eq!(c.camera_preset, CameraPreset::TopDown);
    assert_eq!(
        c.camera_overrides.get("greybox"),
        Some(&CameraPreset::LeftThreeQuarter)
    );
    assert_eq!(c.camera_for("greybox"), CameraPreset::LeftThreeQuarter);
    // F1 from an override selects Standard into the override.
    f.forward(&key_event(true, Scancode::F1, 3, false));
    let on_disk = AppConfig::load(&path).config;
    assert_eq!(on_disk.camera_for("greybox"), CameraPreset::Standard);
    assert_eq!(on_disk.camera_preset, CameraPreset::TopDown);
    assert!(drain(&mut irx).is_empty(), "no extra event while held");
    f.forward(&key_event(false, Scancode::LShift, 4, false));
    assert_eq!(
        drain(&mut irx),
        [InputEvent::button(4, CabinetInput::LeftFlipper, false)]
    );
    // Another table without an override changes the global preset.
    f.menu_mut()
        .unwrap()
        .set_current_table(Some("other".into()));
    f.forward(&key_event(true, Scancode::B, 5, false));
    let c = f.menu().unwrap().config();
    assert_eq!(c.camera_preset, CameraPreset::HighOverhead);
    assert_eq!(c.camera_for("greybox"), CameraPreset::Standard);
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}

/// REQ-CAM-002: without a menu a camera key is dropped (nothing in the
/// ring, nothing recorded for later).
#[test]
fn req_cam_002_forwarder_without_a_menu_drops_camera_actions() {
    let (itx, mut irx) = channel(64);
    let (wtx, _wrx) = channel(4);
    let mut f = EventForwarder::new(itx, wtx);
    f.set_router(InputRouter::new());
    assert_eq!(
        f.forward(&key_event(true, Scancode::F5, 1, false)),
        Translated::Ignored
    );
    assert_eq!(f.router_mut().unwrap().take_camera_action(), None);
    assert!(drain(&mut irx).is_empty());
}

/// REQ-CAM-002 through `MenuController::apply` with the menu closed: the
/// camera changes apply and save, any other `Set` stays ignored.
#[test]
fn req_cam_002_closed_menu_accepts_only_camera_changes() {
    let path = temp_config("closed");
    let (mut m, _) = MenuController::load(path.clone());
    let before = m.config().clone();
    m.apply(
        MenuInput::Set(SettingChange::Wireframe(!before.wireframe)),
        1,
        &mut |_| {},
    );
    assert_eq!(m.config().wireframe, before.wireframe);
    m.apply(
        MenuInput::Set(SettingChange::CameraPreset(CameraPreset::Cabinet)),
        2,
        &mut |_| {},
    );
    assert_eq!(m.config().camera_preset, CameraPreset::Cabinet);
    // No table: the per-table change is a no-op.
    m.apply(
        MenuInput::Set(SettingChange::TableCameraPreset(Some(CameraPreset::Custom))),
        3,
        &mut |_| {},
    );
    assert!(m.config().camera_overrides.is_empty());
    m.set_current_table(Some("t1".into()));
    m.apply(
        MenuInput::Set(SettingChange::TableCameraPreset(Some(CameraPreset::Custom))),
        4,
        &mut |_| {},
    );
    assert_eq!(m.effective_camera(), CameraPreset::Custom);
    assert_eq!(m.saves(), 2);
    assert_eq!(
        AppConfig::load(&path).config.camera_for("t1"),
        CameraPreset::Custom
    );
    let _ = std::fs::remove_dir_all(path.parent().unwrap());
}
