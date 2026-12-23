//! #535 KP-238 (Frame pacing): Independent Tester spec tests for the FPS
//! counter's default key (brief requirement 5, INTERFACE 3), written from
//! the brief alone: the toggle is a named default in the app's default key
//! table (`FPS_COUNTER_SCANCODE`, `HostAction::ToggleFpsCounter`, through
//! `key_host_action`), a host action that never reaches the simulation (no
//! cabinet input), is no camera key, and never pauses.
//!
//! GPU-free (R5).

use pin_app::platform::keymap::{
    CAMERA_F1_SCANCODE, CAMERA_NEXT_SCANCODE, CAMERA_PREVIOUS_SCANCODE, FPS_COUNTER_SCANCODE,
    HostAction, PAUSE_KEY_SCANCODE, PAUSE_SCANCODE, camera_key_action, key_host_action, key_input,
};
use pin_app::ui::{MENU_RESCAN_SCANCODE, MENU_TOGGLE_SCANCODE};
use sdl3::keyboard::Scancode;

/// Every scancode that maps to a cabinet input.
fn cabinet_scancodes() -> Vec<u32> {
    (0u32..512)
        .filter(|&c| Scancode::from_i32(c as i32).is_some_and(|sc| key_input(sc).is_some()))
        .collect()
}

/// Requirement 5 / INTERFACE 3: the FPS key is a named default host action;
/// the pause keys are still the pause.
#[test]
fn fps_key_is_a_named_host_action() {
    assert_eq!(
        key_host_action(FPS_COUNTER_SCANCODE),
        Some(HostAction::ToggleFpsCounter)
    );
    assert_ne!(
        key_host_action(FPS_COUNTER_SCANCODE),
        Some(HostAction::Pause),
        "the FPS key never pauses"
    );
    assert_eq!(key_host_action(PAUSE_SCANCODE), Some(HostAction::Pause));
    assert_eq!(key_host_action(PAUSE_KEY_SCANCODE), Some(HostAction::Pause));
    assert_eq!(PAUSE_SCANCODE, 19);
    assert_eq!(PAUSE_KEY_SCANCODE, 72);
    assert_ne!(HostAction::ToggleFpsCounter, HostAction::Pause);
    // SDL F (9) by default; Grave (53) only if F was taken.
    let sc = std::hint::black_box(FPS_COUNTER_SCANCODE);
    assert!(sc == 9 || sc == 53, "{sc}");
}

/// Requirement 5: the FPS key never reaches the simulation (no cabinet
/// input) and is no camera key.
#[test]
fn fps_key_is_no_cabinet_or_camera_key() {
    let sc = Scancode::from_i32(FPS_COUNTER_SCANCODE as i32).expect("a real SDL scancode");
    assert_eq!(key_input(sc), None);
    assert_eq!(camera_key_action(FPS_COUNTER_SCANCODE), None);
}

/// Requirement 5: the FPS key is distinct from every other host, camera,
/// menu and cabinet key (P, Pause, F1..F12, V, B, the menu toggle and
/// rescan keys, and every cabinet key).
#[test]
fn fps_key_is_distinct() {
    let mut others = vec![
        PAUSE_SCANCODE,
        PAUSE_KEY_SCANCODE,
        CAMERA_NEXT_SCANCODE,
        CAMERA_PREVIOUS_SCANCODE,
        MENU_TOGGLE_SCANCODE,
        MENU_RESCAN_SCANCODE,
        19,
        72,
        25,
        5,
    ];
    others.extend(CAMERA_F1_SCANCODE..CAMERA_F1_SCANCODE + 12);
    others.extend(58..=69);
    others.extend(cabinet_scancodes());
    assert!(
        !others.contains(&FPS_COUNTER_SCANCODE),
        "FPS key {FPS_COUNTER_SCANCODE} collides with {others:?}"
    );
}

/// Requirement 5: over the whole 0..512 sweep, only P, Pause and the FPS key
/// are host keys, each with its action.
#[test]
fn only_three_host_keys() {
    let host: Vec<(u32, HostAction)> = (0u32..512)
        .filter_map(|c| key_host_action(c).map(|a| (c, a)))
        .collect();
    let mut want = vec![
        (PAUSE_SCANCODE, HostAction::Pause),
        (PAUSE_KEY_SCANCODE, HostAction::Pause),
        (FPS_COUNTER_SCANCODE, HostAction::ToggleFpsCounter),
    ];
    want.sort_by_key(|(c, _)| *c);
    assert_eq!(host, want);
    // Out-of-range scancodes are no host keys either.
    for c in [512, 1000, u32::MAX] {
        assert_eq!(key_host_action(c), None, "{c}");
    }
}

/// Requirement 5: no host key is a cabinet input or a camera key.
#[test]
fn host_keys_never_reach_the_simulation() {
    for c in [PAUSE_SCANCODE, PAUSE_KEY_SCANCODE, FPS_COUNTER_SCANCODE] {
        let sc = Scancode::from_i32(c as i32).expect("scancode");
        assert_eq!(key_input(sc), None, "{c}");
        assert_eq!(camera_key_action(c), None, "{c}");
    }
}
