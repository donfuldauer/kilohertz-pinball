//! KP-021 (#101) independent spec tests, input side: REQ-CAM-002 (SPEC §7.2).
//!
//! Camera keys (F1-F12, V, B) and D-pad left/right never produce a cabinet
//! input, no shipped profile binds them, the router records them as camera
//! actions, and the event forwarder applies them to the menu config.
//! GPU-free, no SDL init, no sleeping (R5, R6).

use pin_app::platform::keymap::{CameraAction, camera_button_action, camera_key_action, key_input};
use pin_app::platform::{EventForwarder, InputRouter, Translated};
use pin_app::ui::{AppConfig, CameraPreset, MenuController, MenuInput, SettingChange};
use pin_core::spsc::{SpscConsumer, channel};
use pin_core::{CabinetInput, InputEvent};
use pin_input::{GamepadButton, RawInput, builtin_profiles};
use sdl3::event::Event;
use sdl3::gamepad::Button;
use sdl3::joystick::JoystickId;
use sdl3::keyboard::{Mod, Scancode};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

const CAMERA_KEYS: [u32; 14] = [58, 59, 60, 61, 62, 63, 64, 65, 66, 67, 68, 69, 25, 5];
const F_SCANCODES: [Scancode; 12] = [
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
];

fn expected_key_action(sc: u32) -> Option<CameraAction> {
    match sc {
        58..=69 => Some(CameraAction::Select((sc - 58) as usize)),
        25 => Some(CameraAction::Next),
        5 => Some(CameraAction::Previous),
        _ => None,
    }
}

fn expected_button_action(b: GamepadButton) -> Option<CameraAction> {
    match b {
        GamepadButton::DpadRight => Some(CameraAction::Next),
        GamepadButton::DpadLeft => Some(CameraAction::Previous),
        _ => None,
    }
}

/// REQ-CAM-002: exactly 14 scancodes and 2 buttons map to camera actions.
#[test]
fn req_cam_002_keymap_is_exhaustive() {
    let mut mapped = Vec::new();
    for sc in 0u32..1024 {
        let got = camera_key_action(sc);
        assert_eq!(got, expected_key_action(sc), "scancode {sc}");
        if got.is_some() {
            mapped.push(sc);
        }
    }
    let mut want = CAMERA_KEYS.to_vec();
    want.sort_unstable();
    assert_eq!(mapped, want);
    assert_eq!(camera_key_action(u32::MAX), None);
    let mut buttons = Vec::new();
    for b in GamepadButton::ALL {
        assert_eq!(camera_button_action(b), expected_button_action(b), "{b:?}");
        if camera_button_action(b).is_some() {
            buttons.push(b);
        }
    }
    assert_eq!(buttons.len(), 2);
}

/// REQ-CAM-002: the SDL scancode enum agrees with the numbers and
/// `key_input` gives no cabinet input for any camera key.
#[test]
fn req_cam_002_camera_keys_are_never_cabinet_inputs() {
    for (i, sc) in F_SCANCODES.iter().enumerate() {
        assert_eq!(*sc as u32, 58 + i as u32);
        assert_eq!(camera_key_action(*sc as u32), Some(CameraAction::Select(i)));
        assert_eq!(key_input(*sc), None, "{sc:?}");
    }
    assert_eq!(Scancode::V as u32, 25);
    assert_eq!(Scancode::B as u32, 5);
    assert_eq!(key_input(Scancode::V), None);
    assert_eq!(key_input(Scancode::B), None);
    for n in 0i32..1024 {
        if let Some(sc) = Scancode::from_i32(n)
            && camera_key_action(n as u32).is_some()
        {
            assert_eq!(key_input(sc), None, "{sc:?}");
        }
    }
}

/// REQ-CAM-002: no shipped input profile binds a camera key or D-pad
/// left/right, as a cabinet button or a nudge button.
#[test]
fn req_cam_002_no_shipped_profile_binds_camera_inputs() {
    assert!(!builtin_profiles().is_empty());
    let is_camera = |r: &RawInput| match r {
        RawInput::Key(k) => camera_key_action(*k).is_some(),
        RawInput::Button(b) => camera_button_action(*b).is_some(),
        RawInput::Axis(_) => false,
    };
    for p in builtin_profiles() {
        for (r, c) in &p.buttons {
            assert!(!is_camera(r), "{}: {r:?} bound to {c:?}", p.id);
            assert!(!matches!(r, RawInput::Key(58..=69 | 25 | 5)));
            assert!(!matches!(
                r,
                RawInput::Button(GamepadButton::DpadLeft | GamepadButton::DpadRight)
            ));
        }
        for (r, d) in &p.nudge_buttons {
            assert!(!is_camera(r), "{}: {r:?} nudge {d:?}", p.id);
        }
    }
}

fn sink_vec() -> Vec<InputEvent> {
    Vec::new()
}

fn drain_actions(r: &mut InputRouter) -> Vec<CameraAction> {
    std::iter::from_fn(|| r.take_camera_action()).collect()
}

fn assert_nothing_held(r: &InputRouter) {
    for i in CabinetInput::ALL {
        assert!(!r.held().is_held(i), "{i:?} held");
    }
}

/// REQ-CAM-002: with every shipped profile, on a keyboard router and a
/// gamepad router, camera keys and D-pad buttons are consumed by the router.
#[test]
fn req_cam_002_router_consumes_camera_inputs_under_every_profile() {
    for p in builtin_profiles() {
        let mut kb = InputRouter::with_keyboard_profile(p);
        let mut pad = InputRouter::new();
        let _ = pad.add_gamepad_with_profile(7, p);
        let mut ts = 1_000u64;
        for routers in [&mut kb, &mut pad] {
            let r = &mut *routers;
            let mut out = sink_vec();
            let mut expect = Vec::new();
            for sc in CAMERA_KEYS {
                ts += 1;
                r.key(ts, sc, true, &mut |e| out.push(e));
                ts += 1;
                r.key(ts, sc, false, &mut |e| out.push(e));
                expect.push(expected_key_action(sc).unwrap());
            }
            for b in [GamepadButton::DpadRight, GamepadButton::DpadLeft] {
                ts += 1;
                r.button(ts, 7, b, true, &mut |e| out.push(e));
                ts += 1;
                r.button(ts, 7, b, false, &mut |e| out.push(e));
                expect.push(expected_button_action(b).unwrap());
            }
            // Capacity is 8: the FIFO holds the first 8 only; drain per press.
            assert!(out.is_empty(), "{}: events {out:?}", p.id);
            assert_nothing_held(r);
            let got = drain_actions(r);
            assert_eq!(
                got,
                expect[..8].to_vec(),
                "{} (capacity 8, newest dropped)",
                p.id
            );
            // Per-press draining sees every action in order.
            for sc in CAMERA_KEYS {
                ts += 1;
                r.key(ts, sc, true, &mut |e| out.push(e));
                assert_eq!(r.take_camera_action(), expected_key_action(sc), "{}", p.id);
                assert_eq!(r.take_camera_action(), None);
                ts += 1;
                r.key(ts, sc, false, &mut |e| out.push(e));
                assert_eq!(r.take_camera_action(), None, "release records nothing");
            }
            for b in [GamepadButton::DpadRight, GamepadButton::DpadLeft] {
                ts += 1;
                r.button(ts, 7, b, true, &mut |e| out.push(e));
                assert_eq!(
                    r.take_camera_action(),
                    expected_button_action(b),
                    "{}",
                    p.id
                );
                ts += 1;
                r.button(ts, 7, b, false, &mut |e| out.push(e));
                assert_eq!(r.take_camera_action(), None);
            }
            assert!(out.is_empty(), "{}: events {out:?}", p.id);
            assert_nothing_held(r);
        }
    }
}

fn key_ev(down: bool, sc: Scancode, ts: u64, repeat: bool) -> Event {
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

fn pad_ev(down: bool, which: u32, button: Button, ts: u64) -> Event {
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

/// REQ-CAM-002: through `route(&Event)`, presses record, repeats and
/// releases do not, and nothing is emitted, under every profile.
#[test]
fn req_cam_002_router_route_events() {
    for p in builtin_profiles() {
        let mut r = InputRouter::with_keyboard_profile(p);
        let _ = r.add_gamepad_with_profile(7, p);
        let mut out = sink_vec();
        let mut ts = 100u64;
        for sc in F_SCANCODES
            .iter()
            .copied()
            .chain([Scancode::V, Scancode::B])
        {
            ts += 10;
            r.route(&key_ev(true, sc, ts, false), &mut |e| out.push(e));
            assert_eq!(
                r.take_camera_action(),
                expected_key_action(sc as u32),
                "{}",
                p.id
            );
            r.route(&key_ev(true, sc, ts + 1, true), &mut |e| out.push(e));
            assert_eq!(r.take_camera_action(), None, "repeat records nothing");
            r.route(&key_ev(false, sc, ts + 2, false), &mut |e| out.push(e));
            assert_eq!(r.take_camera_action(), None, "release records nothing");
        }
        for (b, want) in [
            (Button::DPadRight, CameraAction::Next),
            (Button::DPadLeft, CameraAction::Previous),
        ] {
            ts += 10;
            r.route(&pad_ev(true, 7, b, ts), &mut |e| out.push(e));
            assert_eq!(r.take_camera_action(), Some(want), "{}", p.id);
            r.route(&pad_ev(false, 7, b, ts + 1), &mut |e| out.push(e));
            assert_eq!(r.take_camera_action(), None);
        }
        assert!(out.is_empty(), "{}: {out:?}", p.id);
        assert_nothing_held(&r);
    }
}

/// REQ-CAM-002: a held flipper survives a camera key, which adds no events;
/// other keys still behave as before.
#[test]
fn req_cam_002_flipper_held_across_camera_key() {
    let mut r = InputRouter::new();
    let mut out = sink_vec();
    r.route(&key_ev(true, Scancode::LShift, 10, false), &mut |e| {
        out.push(e)
    });
    assert_eq!(out.len(), 1);
    assert!(r.held().is_held(CabinetInput::LeftFlipper));
    for sc in [Scancode::F5, Scancode::V, Scancode::B] {
        r.route(&key_ev(true, sc, 20, false), &mut |e| out.push(e));
        r.route(&key_ev(false, sc, 21, false), &mut |e| out.push(e));
    }
    assert_eq!(out.len(), 1, "camera keys add no events: {out:?}");
    assert!(r.held().is_held(CabinetInput::LeftFlipper));
    assert_eq!(drain_actions(&mut r).len(), 3);
    r.route(&key_ev(false, Scancode::LShift, 30, false), &mut |e| {
        out.push(e)
    });
    assert_eq!(out.len(), 2);
    assert!(!r.held().is_held(CabinetInput::LeftFlipper));
    // Other keys still work, and record no camera action.
    r.route(&key_ev(true, Scancode::RShift, 40, false), &mut |e| {
        out.push(e)
    });
    assert!(r.held().is_held(CabinetInput::RightFlipper));
    assert_eq!(r.take_camera_action(), None);
}

/// REQ-CAM-002: nine rapid presses keep the first eight (newest dropped).
#[test]
fn req_cam_002_router_queue_capacity_is_eight() {
    let mut r = InputRouter::new();
    let mut out = sink_vec();
    for i in 0..9u32 {
        r.key(10 + u64::from(i), 58 + i, true, &mut |e| out.push(e));
    }
    let got = drain_actions(&mut r);
    let want: Vec<_> = (0..8).map(CameraAction::Select).collect();
    assert_eq!(got, want);
    assert!(out.is_empty());
    assert_eq!(r.take_camera_action(), None);
}

// ---- EventForwarder ----------------------------------------------------

struct Dir(PathBuf);
impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn fresh_dir(tag: &str) -> Dir {
    static N: AtomicU32 = AtomicU32::new(0);
    let d = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "kp021_in_{tag}_{}_{}",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    Dir(d)
}

fn forwarder(dir: &Path, menu: bool) -> (EventForwarder, SpscConsumer<InputEvent>) {
    let (itx, irx) = channel(256);
    let (wtx, _wrx) = channel(16);
    let mut f = EventForwarder::new(itx, wtx);
    f.set_router(InputRouter::new());
    if menu {
        let (m, w) = MenuController::load(dir.join("config.toml"));
        assert!(w.is_empty(), "{w:?}");
        f.set_menu(m);
    }
    (f, irx)
}

fn drain(rx: &mut SpscConsumer<InputEvent>) -> Vec<InputEvent> {
    std::iter::from_fn(|| rx.pop()).collect()
}

fn tap(f: &mut EventForwarder, sc: Scancode, ts: &mut u64) {
    *ts += 10;
    f.forward(&key_ev(true, sc, *ts, false));
    f.forward(&key_ev(false, sc, *ts + 1, false));
}

fn tap_pad(f: &mut EventForwarder, b: Button, ts: &mut u64) {
    *ts += 10;
    f.forward(&pad_ev(true, 3, b, *ts));
    f.forward(&pad_ev(false, 3, b, *ts + 1));
}

fn effective(f: &EventForwarder, table: Option<&str>) -> CameraPreset {
    let c = f.menu().unwrap().config();
    match table {
        Some(t) => c.camera_for(t),
        None => c.camera_preset,
    }
}

/// REQ-CAM-002: F1-F12 select presets 1-12, globally when no override.
#[test]
fn req_cam_002_forwarder_function_keys_select_presets() {
    let d = fresh_dir("fkeys");
    let (mut f, mut rx) = forwarder(&d.0, true);
    let mut ts = 0;
    // Visit in reverse so every press changes the preset (a press of the current preset is a no-op).
    for (i, sc) in F_SCANCODES.iter().enumerate().rev() {
        tap(&mut f, *sc, &mut ts);
        assert_eq!(effective(&f, None), CameraPreset::DESKTOP[i], "F{}", i + 1);
        let ch = f.menu_mut().unwrap().take_config_change();
        assert_eq!(ch.expect("change").camera_preset, CameraPreset::DESKTOP[i]);
        let on_disk = AppConfig::load(&d.0.join("config.toml"));
        assert_eq!(
            on_disk.config.camera_preset,
            CameraPreset::DESKTOP[i],
            "saved"
        );
    }
    assert!(drain(&mut rx).is_empty(), "nothing reaches the input ring");
}

/// REQ-CAM-002: V / B and D-pad right / left cycle from the effective preset.
#[test]
fn req_cam_002_forwarder_cycle_keys_and_dpad() {
    let d = fresh_dir("cycle");
    let (mut f, mut rx) = forwarder(&d.0, true);
    let mut ts = 0;
    let start = effective(&f, None);
    assert_eq!(start, CameraPreset::Standard);
    tap(&mut f, Scancode::V, &mut ts);
    assert_eq!(effective(&f, None), CameraPreset::StandardLow);
    tap_pad(&mut f, Button::DPadRight, &mut ts);
    assert_eq!(effective(&f, None), CameraPreset::FullMachine);
    tap(&mut f, Scancode::B, &mut ts);
    assert_eq!(effective(&f, None), CameraPreset::StandardLow);
    tap_pad(&mut f, Button::DPadLeft, &mut ts);
    assert_eq!(effective(&f, None), CameraPreset::Standard);
    tap(&mut f, Scancode::B, &mut ts);
    assert_eq!(
        effective(&f, None),
        CameraPreset::BackboxShowcase,
        "wraps back"
    );
    tap(&mut f, Scancode::V, &mut ts);
    assert_eq!(effective(&f, None), CameraPreset::Standard, "wraps forward");
    assert!(drain(&mut rx).is_empty());
    // A repeat does not cycle again.
    f.forward(&key_ev(true, Scancode::V, 900, false));
    f.forward(&key_ev(true, Scancode::V, 901, true));
    assert_eq!(effective(&f, None), CameraPreset::StandardLow);
}

/// REQ-CAM-002: with a per-table override the override changes, the global
/// value stays.
#[test]
fn req_cam_002_forwarder_changes_the_override_when_present() {
    let d = fresh_dir("override");
    let (mut f, mut rx) = forwarder(&d.0, true);
    {
        let m = f.menu_mut().unwrap();
        m.set_current_table(Some("tbl".to_string()));
        m.apply(
            MenuInput::Set(SettingChange::TableCameraPreset(Some(
                CameraPreset::TopDown,
            ))),
            1,
            &mut |_| {},
        );
        m.take_config_change();
    }
    let mut ts = 0;
    tap(&mut f, Scancode::V, &mut ts); // TopDown -> ClosePlayfield
    assert_eq!(effective(&f, Some("tbl")), CameraPreset::ClosePlayfield);
    assert_eq!(
        effective(&f, None),
        CameraPreset::Standard,
        "global untouched"
    );
    tap(&mut f, Scancode::F2, &mut ts);
    assert_eq!(effective(&f, Some("tbl")), CameraPreset::StandardLow);
    assert_eq!(effective(&f, None), CameraPreset::Standard);
    tap_pad(&mut f, Button::DPadLeft, &mut ts);
    assert_eq!(effective(&f, Some("tbl")), CameraPreset::Standard);
    let saved = AppConfig::load(&d.0.join("config.toml")).config;
    assert_eq!(
        saved.camera_overrides.get("tbl"),
        Some(&CameraPreset::Standard)
    );
    assert_eq!(saved.camera_preset, CameraPreset::Standard);
    assert!(drain(&mut rx).is_empty());
}

/// REQ-CAM-002: from Cabinet (not in the desktop cycle) next is Standard.
#[test]
fn req_cam_002_forwarder_cycles_from_cabinet_and_custom() {
    let d = fresh_dir("cabinet");
    std::fs::write(d.0.join("config.toml"), "camera_preset = \"cabinet\"\n").unwrap();
    let (mut f, _rx) = forwarder(&d.0, true);
    assert_eq!(effective(&f, None), CameraPreset::Cabinet);
    let mut ts = 0;
    tap(&mut f, Scancode::V, &mut ts);
    assert_eq!(effective(&f, None), CameraPreset::Standard);
    let d2 = fresh_dir("custom");
    std::fs::write(d2.0.join("config.toml"), "camera_preset = \"custom\"\n").unwrap();
    let (mut f2, _rx2) = forwarder(&d2.0, true);
    tap(&mut f2, Scancode::B, &mut ts);
    assert_eq!(effective(&f2, None), CameraPreset::BackboxShowcase);
}

/// REQ-CAM-002: a flipper held when a camera key is pressed stays held and
/// no extra input reaches the ring.
#[test]
fn req_cam_002_forwarder_keeps_flippers_held() {
    let d = fresh_dir("held");
    let (mut f, mut rx) = forwarder(&d.0, true);
    f.forward(&key_ev(true, Scancode::LShift, 10, false));
    assert_eq!(drain(&mut rx).len(), 1);
    let mut ts = 100;
    tap(&mut f, Scancode::F7, &mut ts);
    tap(&mut f, Scancode::V, &mut ts);
    tap_pad(&mut f, Button::DPadRight, &mut ts);
    assert!(drain(&mut rx).is_empty());
    assert!(
        f.router()
            .unwrap()
            .held()
            .is_held(CabinetInput::LeftFlipper)
    );
    // F7 -> DESKTOP[6]; V -> [7]; D-pad right -> [8].
    assert_eq!(effective(&f, None), CameraPreset::DESKTOP[8]);
}

/// REQ-CAM-002: without a menu the camera action is dropped and nothing
/// reaches the ring; Esc still toggles the menu and rescan is unaffected.
#[test]
fn req_cam_002_forwarder_without_menu_and_esc_unaffected() {
    let d = fresh_dir("nomenu");
    let (mut f, mut rx) = forwarder(&d.0, false);
    let mut ts = 0;
    tap(&mut f, Scancode::F3, &mut ts);
    tap(&mut f, Scancode::V, &mut ts);
    tap_pad(&mut f, Button::DPadRight, &mut ts);
    assert!(drain(&mut rx).is_empty());
    assert!(f.menu().is_none());
    assert!(
        f.router_mut().unwrap().take_camera_action().is_none(),
        "consumed"
    );

    let d = fresh_dir("esc");
    let (mut f, mut rx) = forwarder(&d.0, true);
    assert_eq!(
        f.forward(&key_ev(true, Scancode::Escape, 10, false)),
        Translated::Ignored
    );
    assert!(f.menu().unwrap().is_open());
    f.forward(&key_ev(true, Scancode::Escape, 20, false));
    assert!(!f.menu().unwrap().is_open());
    assert!(drain(&mut rx).is_empty());
}
