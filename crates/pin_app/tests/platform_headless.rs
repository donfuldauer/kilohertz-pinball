//! SDL headless test (dummy video/audio drivers): pushed keyboard events and a
//! virtual gamepad come out of the input ring as `InputEvent`s carrying SDL's
//! nanosecond timestamps; window events come out of the window ring; the
//! display topology manager creates the planned windows; a display event
//! refreshes the monitor count the menu offers.
//!
//! SDL may only be initialised once per process and must run on the main
//! thread (macOS), so this is a `harness = false` binary. No sleeps: every
//! check uses SDL's own clock for ordering only.
//! The target accepts libtest filters and `--list` through `pin_testmain`.

use core::time::Duration;
use pin_app::platform::{
    DisplayTopologyManager, EventForwarder, INPUT_RING_CAPACITY, Platform, PlatformConfig,
    PlatformError, WINDOW_RING_CAPACITY, window_title,
};
use pin_app::ui::MenuController;
use pin_core::spsc::{SpscConsumer, channel};
use pin_core::{CabinetAxis, CabinetInput, InputEvent, InputEventKind};
use pin_render::topology::{
    DEFAULT_BACKGLASS_PIP, DEFAULT_SCORE_PIP, SurfaceRole, TopologyError, TopologyMode, WindowEvent,
};
use sdl3::event::{DisplayEvent, Event, WindowEvent as SdlWindowEvent};
use sdl3::gamepad::{Axis, Button};
use sdl3::joystick::{JoystickType, VirtualJoystickDescription};
use sdl3::keyboard::{Keycode, Mod, Scancode};

const DRAIN: Duration = Duration::ZERO;

fn ticks_ns() -> u64 {
    // SAFETY: plain FFI query, valid after SDL_Init.
    unsafe { sdl3::sys::timer::SDL_GetTicksNS() }
}

fn drain<T: Copy + Send>(rx: &mut SpscConsumer<T>) -> Vec<T> {
    std::iter::from_fn(|| rx.pop()).collect()
}

fn key(down: bool, sc: Scancode) -> Event {
    let (timestamp, window_id, keycode, scancode, keymod, repeat, which, raw) = (
        0,
        0,
        Keycode::from_scancode(sc, sdl3::sys::keycode::SDL_Keymod(0), true),
        Some(sc),
        Mod::NOMOD,
        false,
        0,
        0,
    );
    if down {
        Event::KeyDown {
            timestamp,
            window_id,
            keycode,
            scancode,
            keymod,
            repeat,
            which,
            raw,
        }
    } else {
        Event::KeyUp {
            timestamp,
            window_id,
            keycode,
            scancode,
            keymod,
            repeat,
            which,
            raw,
        }
    }
}

/// Joystick button index of `b` on a virtual gamepad built with `buttons`:
/// SDL numbers the buttons of a virtual gamepad in ascending button order.
fn virtual_button_index(buttons: &[Button], b: Button) -> u32 {
    buttons.iter().filter(|x| (**x as u32) < (b as u32)).count() as u32
}

fn check(name: &str, ok: bool) {
    assert!(ok, "check failed: {name}");
    println!("[platform_headless] ok: {name}");
}

fn main() {
    pin_testmain::libtest_main("platform_headless", run)
}

fn run() -> pin_testmain::Outcome {
    let mut platform = Platform::init(PlatformConfig { headless: true }).expect("SDL init");
    println!(
        "[platform_headless] video driver: {}",
        platform.video().current_video_driver()
    );
    check(
        "dummy video driver",
        platform.video().current_video_driver() == "dummy",
    );

    let (itx, mut irx) = channel::<InputEvent>(INPUT_RING_CAPACITY);
    let (wtx, mut wrx) = channel::<WindowEvent>(WINDOW_RING_CAPACITY);
    let mut fwd = EventForwarder::new(itx, wtx);
    platform.pump(&mut fwd, DRAIN);
    drain(&mut irx);
    drain(&mut wrx);

    // --- Display topology -------------------------------------------------
    let mut manager = DisplayTopologyManager::query(platform.video()).expect("displays");
    println!("[platform_headless] displays: {:?}", manager.displays());
    check("at least one display", !manager.displays().is_empty());
    manager.refresh(platform.video()).expect("refresh");
    let d0 = manager.displays()[0];
    check("display 0 has a size", d0.bounds.w > 0 && d0.bounds.h > 0);

    let single = TopologyMode::SingleMonitor {
        display: 0,
        backglass: DEFAULT_BACKGLASS_PIP,
        score: DEFAULT_SCORE_PIP,
    };
    let plan = manager.plan(&single).expect("single-monitor plan");
    check(
        "unknown display rejected",
        manager.plan(&TopologyMode::Cabinet {
            playfield: 99,
            backglass: None,
            score: None,
        }) == Err(TopologyError::DisplayOutOfRange(99)),
    );
    let windows =
        DisplayTopologyManager::create_windows(platform.video(), &plan).expect("create windows");
    check("one window created", windows.len() == 1);
    let w = &windows[0];
    check("window plan index", w.plan_index == 0);
    check(
        "window plan has three viewports",
        w.plan.viewports.len() == 3 && w.plan.primary_role() == Some(SurfaceRole::Playfield),
    );
    check(
        "window title",
        w.window.title() == window_title(Some(SurfaceRole::Playfield)),
    );
    let (ww, wh) = w.window.size();
    println!(
        "[platform_headless] window size {ww}x{wh}, plan {:?}",
        w.plan.bounds
    );
    check("window has a size", ww > 0 && wh > 0);
    let ids: Vec<u32> = windows.iter().map(|w| w.id()).collect();
    fwd.register_windows(&ids);

    // Window creation events (shown/moved/fullscreen...) reach the window ring
    // tagged with the plan index.
    platform.pump(&mut fwd, DRAIN);
    let wevents = drain(&mut wrx);
    println!("[platform_headless] window events after create: {wevents:?}");
    check(
        "window events forwarded with plan index",
        !wevents.is_empty() && wevents.iter().all(|e| e.window == 0),
    );

    // A pushed window event keeps its SDL timestamp.
    let t0 = ticks_ns();
    platform
        .events()
        .push_event(Event::Window {
            timestamp: 0,
            window_id: ids[0],
            win_event: SdlWindowEvent::Exposed,
        })
        .expect("push window event");
    let t1 = ticks_ns();
    platform.pump(&mut fwd, DRAIN);
    let wevents = drain(&mut wrx);
    check(
        "pushed window event forwarded with SDL timestamp",
        wevents.len() == 1 && (t0..=t1).contains(&wevents[0].timestamp_ns),
    );

    // Cabinet mode on a mock second display: two borderless fullscreen
    // windows, backglass on its own window, score as a PiP on the playfield.
    let mut d1 = d0;
    d1.index = 1;
    d1.bounds.x = d0.bounds.x + d0.bounds.w as i32;
    let mock = DisplayTopologyManager::from_displays(vec![d0, d1]);
    let cab_plan = mock
        .plan(&TopologyMode::Cabinet {
            playfield: 0,
            backglass: Some(1),
            score: None,
        })
        .expect("cabinet plan");
    let cab = DisplayTopologyManager::create_windows(platform.video(), &cab_plan)
        .expect("cabinet windows");
    check(
        "cabinet: two windows with role titles",
        cab.len() == 2
            && cab[0].window.title() == window_title(Some(SurfaceRole::Playfield))
            && cab[1].window.title() == window_title(Some(SurfaceRole::Backglass))
            && cab[1].plan_index == 1
            && cab[0].plan.viewport(SurfaceRole::Score).is_some(),
    );
    drop(cab);
    // Events of windows not registered with the forwarder are counted, not
    // forwarded.
    platform.pump(&mut fwd, DRAIN);
    drain(&mut wrx);
    check(
        "unregistered window events counted",
        fwd.stats().window_unknown > 0,
    );

    // --- Keyboard: order and timestamps -----------------------------------
    let keys = [
        (true, Scancode::LShift, CabinetInput::LeftFlipper),
        (true, Scancode::RShift, CabinetInput::RightFlipper),
        (false, Scancode::LShift, CabinetInput::LeftFlipper),
        (true, Scancode::LCtrl, CabinetInput::LeftUpper),
        (true, Scancode::RCtrl, CabinetInput::RightUpper),
        (true, Scancode::Space, CabinetInput::Launch),
        (true, Scancode::Return, CabinetInput::Launch),
        (true, Scancode::_1, CabinetInput::Start),
        (true, Scancode::A, CabinetInput::Action),
        (false, Scancode::T, CabinetInput::Tilt),
        (true, Scancode::Q, CabinetInput::Tilt), // unmapped: dropped
    ];
    let t0 = ticks_ns();
    for (down, sc, _) in keys {
        platform
            .events()
            .push_event(key(down, sc))
            .expect("push key");
    }
    let t1 = ticks_ns();
    let out = platform.pump(&mut fwd, DRAIN);
    check(
        "pump counted the key events",
        out.events >= keys.len() as u32,
    );
    let got = drain(&mut irx);
    println!("[platform_headless] keyboard input events: {got:?}");
    let expected: Vec<_> = keys[..keys.len() - 1]
        .iter()
        .map(|(down, _, input)| InputEventKind::Button {
            input: *input,
            pressed: *down,
        })
        .collect();
    check(
        "keyboard events in order",
        got.iter().map(|e| e.kind).collect::<Vec<_>>() == expected,
    );
    check(
        "keyboard timestamps on SDL ns clock and non-decreasing",
        got.iter().all(|e| (t0..=t1).contains(&e.timestamp_ns))
            && got
                .windows(2)
                .all(|p| p[0].timestamp_ns <= p[1].timestamp_ns),
    );

    // --- Virtual gamepad --------------------------------------------------
    let buttons = [
        Button::South,
        Button::East,
        Button::Back,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Button::Guide,
        Button::Start,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Button::LeftStick,
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        Button::RightStick,
        Button::LeftShoulder,
        Button::RightShoulder,
        Button::DPadDown,
    ];
    let desc = VirtualJoystickDescription::new()
        .name("kHz virtual cabinet")
        .joystick_type(JoystickType::Gamepad)
        .with_buttons(buttons)
        .with_axis(Axis::LeftX)
        .with_axis(Axis::LeftY)
        .with_axis(Axis::TriggerLeft);
    let conn = platform
        .joystick()
        .attach_virtual_joystick(desc)
        .expect("virtual joystick");
    let id = conn.id();
    check(
        "virtual device is a gamepad",
        platform.gamepad().is_gamepad(id),
    );
    platform.pump(&mut fwd, DRAIN);
    check(
        "gamepad opened on GamepadAdded",
        platform.open_gamepads().contains(&id),
    );
    // Opening also emits initial-state events; discard them.
    drain(&mut irx);
    let js = platform.joystick().open(id).expect("open joystick");

    // KP-262. Use fresh rings so pause reconciliation sees only the routed pad.
    {
        use pin_app::orchestrator::pause::{PauseReason, PauseState};
        use pin_app::platform::InputRouter;
        use std::sync::Arc;

        let (tx, mut rx) = channel(INPUT_RING_CAPACITY);
        let (windows, _window_rx) = channel(WINDOW_RING_CAPACITY);
        let mut routed = EventForwarder::new(tx, windows);
        let pause = Arc::new(PauseState::new());
        routed.set_pause(Arc::clone(&pause));
        routed.set_router(InputRouter::new());
        routed.gamepad_added(id.raw(), None);
        let (_, profile) = routed.router().unwrap().gamepad(id.raw()).unwrap();
        assert_eq!(profile, "generic_gamepad");

        // SDL 3.4 defers Guide up and suppresses a second press until
        // delivery. Observe the actual virtual event, never a fixed delay.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let (_guide_watch, releases) = {
            let (released, releases) = std::sync::mpsc::channel();
            let watch = platform.events().add_event_watch(move |event| {
                if let Event::GamepadButtonUp {
                    which,
                    button: Button::Guide,
                    ..
                } = event
                    && which == id
                {
                    let _ = released.send(());
                }
            });
            (watch, releases)
        };
        let mut edge = |fwd: &mut EventForwarder, button, pressed| {
            js.set_virtual_button(virtual_button_index(&buttons, button), pressed)
                .expect("virtual gamepad edge");
            platform.joystick().update();
            assert!(platform.pump(fwd, DRAIN).events > 0);
            #[cfg(any(target_os = "linux", target_os = "macos"))]
            if button == Button::Guide && !pressed {
                let guard = std::time::Instant::now() + Duration::from_secs(5);
                while releases.try_recv().is_err() {
                    assert!(
                        std::time::Instant::now() < guard,
                        "missing virtual Guide up"
                    );
                    platform.joystick().update();
                    platform.pump(fwd, DRAIN);
                    std::thread::yield_now();
                }
            }
        };
        for pressed in [true, false] {
            edge(&mut routed, Button::DPadDown, pressed);
            assert_eq!(
                rx.pop().map(|e| e.kind),
                Some(InputEventKind::Button {
                    input: CabinetInput::Tilt,
                    pressed,
                })
            );
            assert_eq!(rx.pop(), None);
            assert_eq!(
                routed.router().unwrap().held().is_held(CabinetInput::Tilt),
                pressed
            );
            assert!(!pause.is_held());
        }
        check(
            "D-pad down reaches the profile as Tilt on both edges",
            routed.router().unwrap().stats().edges == 2,
        );

        // #542 D2, D31. Use both edges of the virtual controller through
        // the real router. There is no output owner, sender or bridge here.
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        {
            use pin_app::dof::{DofMapEntry, DofSourceKind, ResolvedDofMap};
            use pin_app::feedback::FeedbackStatus;
            use pin_app::ui::{AppConfig, Panel, SettingRow};
            use pin_core::schema::table::DofElementType;
            use std::os::unix::fs::DirBuilderExt;

            let dir = std::env::temp_dir().join(format!("kp245_virtual_{}", std::process::id()));
            std::fs::DirBuilder::new().mode(0o700).create(&dir).unwrap();
            let path = dir.join("config.toml");
            let mut config = AppConfig::default();
            config.telemetry.enabled = false;
            config.dof.enabled = false;
            config.save(&path).unwrap();
            let (mut menu, warnings) = MenuController::load(&path);
            assert!(warnings.is_empty());
            menu.set_pause(Arc::clone(&pause));
            let map = ResolvedDofMap {
                rom_name: String::new(),
                table_name: String::new(),
                entries: vec![DofMapEntry {
                    source: DofSourceKind::Coil,
                    id: 0,
                    name: "mock".into(),
                    element_type: DofElementType::S,
                    number: 1,
                }],
            };
            menu.set_feedback_context(Some(&map), FeedbackStatus::NoTelemetry);
            routed.set_menu(menu);
            let mut tap = |fwd: &mut EventForwarder, button| {
                for pressed in [true, false] {
                    edge(fwd, button, pressed);
                    assert_eq!(rx.pop(), None, "leaked {button:?}, pressed={pressed}");
                }
                assert_eq!(fwd.router().unwrap().held().active_sources(), 0);
            };
            tap(&mut routed, Button::Guide);
            assert!(routed.menu().unwrap().is_open());
            assert!(pause.has_reason(PauseReason::Menu));
            for _ in 0..6 {
                tap(&mut routed, Button::RightStick);
            }
            assert_eq!(routed.menu().unwrap().menu().panel(), Panel::Cabinet);
            for _ in 0..19 {
                tap(&mut routed, Button::RightShoulder);
            }
            assert_eq!(
                routed.menu().unwrap().menu().focused_setting(),
                Some(SettingRow::FeedbackOutput(1))
            );
            tap(&mut routed, Button::South);
            let saved = || {
                let load = AppConfig::load(&path);
                assert!(load.warnings.is_empty());
                assert!(!load.config.telemetry.enabled && !load.config.dof.enabled);
                assert_eq!(load.config.cabinet.feedback_bindings, ["S1=1"]);
                load.config.cabinet.feedback_enabled
            };
            assert!(!saved());
            tap(&mut routed, Button::LeftShoulder);
            assert_eq!(
                routed.menu().unwrap().menu().focused_setting(),
                Some(SettingRow::FeedbackEnabled)
            );
            tap(&mut routed, Button::Start);
            assert!(saved());
            tap(&mut routed, Button::LeftStick);
            assert!(!saved());
            assert_eq!(routed.menu().unwrap().saves(), 3);
            tap(&mut routed, Button::East);
            assert_eq!(routed.menu().unwrap().menu().focus(), 0);
            tap(&mut routed, Button::Guide);
            assert!(!routed.menu().unwrap().is_open());
            assert!(!pause.is_held());
            routed.take_menu().unwrap();
            check(
                "Guide, Cabinet edits, releases and Action with no simulation leakage",
                routed.stats().input_dropped == 0,
            );
            std::fs::remove_file(path).unwrap();
            std::fs::remove_dir(dir).unwrap();
        }

        // A legacy binding makes a leaked Back press or release observable
        // in the router even while the pause holds back cabinet events.
        let legacy = pin_input::parse_profile(
            "id = 'old_pad'\nname = 'Old pad'\n[buttons]\ntilt = 'button:back'",
        )
        .expect("legacy Back binding");
        let router = routed.router_mut().unwrap();
        router.add_gamepad_with_profile(id.raw(), &legacy).unwrap();
        let before = router.stats();
        for (pressed, paused) in [(true, true), (false, true), (true, false), (false, false)] {
            edge(&mut routed, Button::Back, pressed);
            assert_eq!(pause.has_reason(PauseReason::Manual), paused);
            assert_eq!(pause.is_held(), paused);
            assert_eq!(routed.router().unwrap().stats(), before);
            assert_eq!(routed.router().unwrap().held().active_sources(), 0);
            assert_eq!(rx.pop(), None);
        }
        check(
            "Back pauses and resumes without a cabinet input",
            routed.stats().input_dropped == 0,
        );
    }

    let rs = virtual_button_index(&buttons, Button::RightShoulder);
    js.set_virtual_button(rs, true).expect("press");
    let t0 = ticks_ns();
    platform.joystick().update();
    let t1 = ticks_ns();
    platform.pump(&mut fwd, DRAIN);
    let got = drain(&mut irx);
    println!("[platform_headless] gamepad press: {got:?} (t0={t0} t1={t1})");
    check(
        "gamepad right shoulder -> right flipper press with SDL timestamp",
        got.len() == 1
            && got[0].kind
                == InputEventKind::Button {
                    input: CabinetInput::RightFlipper,
                    pressed: true,
                }
            && (t0..=t1).contains(&got[0].timestamp_ns),
    );

    let start = virtual_button_index(&buttons, Button::Start);
    js.set_virtual_button(rs, false).expect("release");
    js.set_virtual_button(start, true).expect("start");
    platform.joystick().update();
    platform.pump(&mut fwd, DRAIN);
    let kinds: Vec<_> = drain(&mut irx).into_iter().map(|e| e.kind).collect();
    println!("[platform_headless] gamepad release/start: {kinds:?}");
    check(
        "gamepad release and start",
        kinds.contains(&InputEventKind::Button {
            input: CabinetInput::RightFlipper,
            pressed: false,
        }) && kinds.contains(&InputEventKind::Button {
            input: CabinetInput::Start,
            pressed: true,
        }),
    );

    // Trigger axis -> analog left flipper travel. The trigger is the third
    // axis of the device (LeftX, LeftY, TriggerLeft).
    js.set_virtual_axis(2, 32767).expect("axis");
    platform.joystick().update();
    platform.pump(&mut fwd, DRAIN);
    let axes: Vec<_> = drain(&mut irx)
        .into_iter()
        .filter_map(|e| match e.kind {
            InputEventKind::Axis { axis, value } => Some((axis, value)),
            InputEventKind::Button { .. } => None,
        })
        .collect();
    println!("[platform_headless] gamepad axes: {axes:?}");
    check(
        "trigger -> left flipper axis at full travel",
        axes.last() == Some(&(CabinetAxis::LeftFlipper, 1.0)),
    );

    drop(js);
    drop(conn);
    platform.pump(&mut fwd, DRAIN);
    check(
        "gamepad closed on GamepadRemoved",
        !platform.open_gamepads().contains(&id),
    );

    // --- Displays changed while running -------------------------------------
    // The menu holds a stale monitor count; only a display event refreshes it.
    let count = platform.video().displays().expect("displays").len() as u32;
    let config =
        std::env::temp_dir().join(format!("platform_headless_{}.toml", std::process::id()));
    let (mut menu, _) = MenuController::load(config);
    menu.set_display_count(count + 1);
    fwd.set_menu(menu);
    let offered = |fwd: &EventForwarder| fwd.menu().map(|m| m.menu().display_count());
    let out = platform.pump(&mut fwd, DRAIN);
    check(
        "monitor count kept without a display event",
        !out.displays_changed && offered(&fwd) == Some(count + 1),
    );
    let display = platform.video().displays().expect("displays")[0];
    platform
        .events()
        .push_event(Event::Display {
            timestamp: 0,
            display,
            display_event: DisplayEvent::Added,
        })
        .expect("push display event");
    let out = platform.pump(&mut fwd, DRAIN);
    check("display change reported", out.displays_changed);
    check(
        "menu offers the monitors present after a display change",
        offered(&fwd) == Some(count),
    );

    // --- Quit and the blocking wait -----------------------------------------
    platform
        .events()
        .push_event(Event::Quit { timestamp: 0 })
        .expect("push quit");
    // The 1 ms wait returns immediately because an event is queued.
    let out = platform.pump(&mut fwd, pin_app::platform::PUMP_TIMEOUT);
    check("quit reported", out.quit);
    let out = platform.pump(&mut fwd, DRAIN);
    check("queue drained completely", out.events == 0 && !out.quit);

    let stats = fwd.stats();
    println!("[platform_headless] stats: {stats:?}");
    check(
        "nothing dropped",
        stats.input_dropped == 0 && stats.window_dropped == 0,
    );
    check(
        "error type displays",
        !PlatformError::from(TopologyError::NoDisplays)
            .to_string()
            .is_empty()
            && !PlatformError::Sdl("x".into()).to_string().is_empty()
            && !PlatformError::Window("x".into()).to_string().is_empty(),
    );

    drop(windows);
    println!("[platform_headless] RESULT: all checks passed");
    pin_testmain::Outcome::Passed
}
