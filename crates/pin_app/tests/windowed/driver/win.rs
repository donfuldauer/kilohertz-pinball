//! The native Windows windowed driver: the same run as the Xvfb driver
//! (parent module) on the real Windows desktop, with no X server, xdotool,
//! xwd, ImageMagick or lavapipe.
//!
//! * The app is the release `pin_app` with the grey-box table on the real
//!   GPU (`WGPU_BACKEND=dx12`, the fallback adapter not forced), with a
//!   generated `--config` that selects the render quality
//!   ([`QUALITY_ENV`], default [`DEFAULT_QUALITY`]).
//! * The window is found with `EnumWindows` by the app's process id and
//!   brought to the foreground (`AttachThreadInput` to the current
//!   foreground thread plus an Alt tap, so `SetForegroundWindow` is allowed
//!   from a background process); every key-down first checks that the app
//!   still owns the foreground.
//! * Flipper presses are `SendInput` key events with scan codes
//!   (`KEYEVENTF_SCANCODE`: Left Shift 0x2A, Right Shift 0x36), the keys
//!   the Xvfb driver presses through XTest.
//! * Screenshots copy the window's client area from the desktop with GDI
//!   (`BitBlt` of the screen DC: what the compositor shows, so the player's
//!   view) and save it as PNG.
//!
//! The press plan, its runner, the key-release budget, the stderr capture,
//! the deadlines, the preflight and every failure summary are the parent
//! module's, unchanged. The bounded-runner self-check uses Windows
//! commands ([`self_check_bounded_runner_windows`]).
//!
//! Environment: the parent's (`KP_PIN_APP`, `KP_GREYBOX_BUNDLE`,
//! `KP_WINDOWED_OUT`, `KP_WINDOWED_RUN_MS`, `KP_WINDOWED_SEED`,
//! `KP_WINDOWED_FRAME_MS`; `DISPLAY` and `LP_NUM_THREADS` play no part)
//! plus [`QUALITY_ENV`].

use super::{
    DisplayChoice, DriverConfig, EXIT_MARGIN, FIRST_FRAME_MARKER, FIRST_FRAME_TIMEOUT,
    KEY_RELEASE_BUDGET, KEY_RELEASE_PAUSE, Key, RUN_START_MARKER, Reaper, RunDeadlines, RunOutput,
    STDERR_DRAIN_TIMEOUT, Step, base_hold_us, capture_lines, finish_capture, finish_injection,
    missing_captures, planned_presses, prepare, press_plan, press_summary, release_held,
    resolve_app, run_bounded, run_plan, startup_failed, tail, with_log_write,
    write_failure_summary,
};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BitBlt, CAPTUREBLT, ClientToScreen,
    CreateCompatibleBitmap, CreateCompatibleDC, DIB_RGB_COLORS, DeleteDC, DeleteObject, GetDC,
    GetDIBits, ReleaseDC, SRCCOPY, SelectObject,
};
use windows_sys::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows_sys::Win32::UI::HiDpi::{
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, SendInput,
    VK_MENU,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetClientRect, GetForegroundWindow, GetWindowThreadProcessId,
    IsIconic, IsWindowVisible, SW_RESTORE, SW_SHOW, SetForegroundWindow, ShowWindow,
};

/// The environment variable that selects the render quality of the run
/// (`low`, `medium` or `high`).
pub const QUALITY_ENV: &str = "KP_WINDOWED_QUALITY";
/// The render quality when [`QUALITY_ENV`] is not set.
pub const DEFAULT_QUALITY: &str = "high";
/// The configuration file the driver writes into the artifact directory and
/// passes to the app with `--config`.
pub const CONFIG_FILE: &str = "pin_app_config.toml";
/// Scan code of Left Shift (left flipper).
pub const SCAN_LEFT: u16 = 0x2A;
/// Scan code of Right Shift (right flipper).
pub const SCAN_RIGHT: u16 = 0x36;
/// Longest wait for the app's window to appear after the first frame.
pub const WINDOW_TIMEOUT: Duration = Duration::from_secs(10);
/// Longest time the driver tries to give the app the foreground.
pub const FOCUS_TIMEOUT: Duration = Duration::from_secs(5);

/// The scan code `k` is sent as.
pub fn scan_code(k: Key) -> u16 {
    match k {
        Key::Left => SCAN_LEFT,
        Key::Right => SCAN_RIGHT,
    }
}

/// The render quality named by `value` (`None`: unset or empty), lowercased;
/// one of `low`, `medium`, `high`.
///
/// # Errors
/// Any other value, named in the message.
pub fn quality(value: Option<&str>) -> Result<&'static str, String> {
    match value.map(str::trim).filter(|v| !v.is_empty()) {
        None => Ok(DEFAULT_QUALITY),
        Some(v) => match v.to_ascii_lowercase().as_str() {
            "low" => Ok("low"),
            "medium" => Ok("medium"),
            "high" => Ok("high"),
            _ => Err(format!("{QUALITY_ENV}={v:?}: expected low, medium or high")),
        },
    }
}

/// The app configuration of a run at `quality`: the render quality and the
/// standard camera; UDP telemetry off (nothing listens during the run).
pub fn config_text(quality: &str) -> String {
    format!(
        "render_quality = \"{quality}\"\ncamera_preset = \"standard\"\n\n[telemetry]\nenabled = \
         false\n"
    )
}

/// The first line of the run's `summary.txt` on Windows.
pub fn summary_header(quality: &str) -> String {
    format!("windows desktop driver: WGPU_BACKEND=dx12 render_quality={quality}\n")
}

/// The render quality of this run, from the environment.
///
/// # Errors
/// See [`quality`].
pub fn quality_from_env() -> Result<&'static str, String> {
    quality(std::env::var(QUALITY_ENV).ok().as_deref())
}

/// Real-process evidence for the bounded runner with Windows commands
/// (windowed run only): `ping -n 30 127.0.0.1` (a direct child, so the kill
/// reaches it) is killed and reaped at its 300 ms deadline, and
/// `cmd /C echo hi` returns its output. No elapsed-time assertion.
///
/// # Errors
/// Any of those checks failed.
pub fn self_check_bounded_runner_windows() -> Result<(), String> {
    let e = run_bounded(
        Command::new("ping").args(["-n", "30", "127.0.0.1"]),
        Duration::from_millis(300),
    )
    .err()
    .ok_or("bounded runner: `ping -n 30` was not killed")?;
    if !e.contains("killed") {
        return Err(format!("bounded runner: error without \"killed\": {e}"));
    }
    let out = run_bounded(
        Command::new("cmd").args(["/C", "echo hi"]),
        Duration::from_secs(5),
    )?;
    if !out.status.success() || out.stdout.trim_end() != "hi" {
        return Err(format!(
            "bounded runner: `cmd /C echo hi` gave {}, stdout {:?}, stderr {:?}",
            out.status, out.stdout, out.stderr
        ));
    }
    Ok(())
}

/// Starts the app on the desktop with `config` and the trace at
/// `trace_path`, stderr piped, on the real GPU through Direct3D 12.
///
/// # Errors
/// `starting <app>: <io error>` when the process cannot be spawned.
pub fn spawn_app_windows(
    cfg: &DriverConfig,
    config: &Path,
    trace_path: &Path,
) -> Result<std::process::Child, String> {
    let app = resolve_app(&cfg.app);
    Command::new(&app)
        .arg("--table")
        .arg(&cfg.bundle)
        .arg("--config")
        .arg(config)
        .arg("--latency-trace")
        .arg(trace_path)
        .args(["--run-ms", &cfg.run_ms.to_string()])
        .env("WGPU_BACKEND", "dx12")
        .env_remove(super::FORCE_FALLBACK_ENV)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("starting {}: {e}", app.display()))
}

/// The process id owning `hwnd`.
fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: `pid` is a valid out pointer; a stale `hwnd` yields 0.
    unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
    pid
}

/// The process id owning the foreground window (0 when there is none).
pub fn foreground_pid() -> u32 {
    // SAFETY: no preconditions.
    let fg = unsafe { GetForegroundWindow() };
    if fg.is_null() { 0 } else { window_pid(fg) }
}

/// The client rectangle of `hwnd` on the desktop: `(x, y, width, height)`
/// in physical pixels (the process is per-monitor DPI aware).
pub fn client_rect(hwnd: HWND) -> Option<(i32, i32, i32, i32)> {
    let mut r = RECT {
        left: 0,
        top: 0,
        right: 0,
        bottom: 0,
    };
    let mut p = POINT { x: 0, y: 0 };
    // SAFETY: valid out pointers; failures are reported by the return value.
    let ok = unsafe { GetClientRect(hwnd, &mut r) != 0 && ClientToScreen(hwnd, &mut p) != 0 };
    let (w, h) = (r.right - r.left, r.bottom - r.top);
    (ok && w > 0 && h > 0).then_some((p.x, p.y, w, h))
}

struct Search {
    pid: u32,
    found: Vec<HWND>,
}

unsafe extern "system" fn collect(hwnd: HWND, lparam: LPARAM) -> windows_sys::core::BOOL {
    // SAFETY: `lparam` is the `Search` `windows_of` passed, alive for the
    // whole `EnumWindows` call.
    let s = unsafe { &mut *(lparam as *mut Search) };
    // SAFETY: `hwnd` comes from EnumWindows.
    if window_pid(hwnd) == s.pid && unsafe { IsWindowVisible(hwnd) } != 0 {
        s.found.push(hwnd);
    }
    1
}

/// The visible top-level windows of process `pid` with a client area,
/// largest first.
pub fn windows_of(pid: u32) -> Vec<HWND> {
    let mut s = Search {
        pid,
        found: Vec::new(),
    };
    // SAFETY: `collect` only dereferences `lparam` as the `Search` above,
    // which outlives the call.
    unsafe { EnumWindows(Some(collect), &mut s as *mut Search as LPARAM) };
    let mut sized: Vec<(i64, HWND)> = s
        .found
        .into_iter()
        .filter_map(|h| client_rect(h).map(|(_, _, w, ht)| (i64::from(w) * i64::from(ht), h)))
        .collect();
    sized.sort_by_key(|&(area, _)| std::cmp::Reverse(area));
    sized.into_iter().map(|(_, h)| h).collect()
}

/// One keyboard `INPUT`: a scan code, or a virtual key when `scan` is 0.
fn key_input(vk: u16, scan: u16, up: bool) -> INPUT {
    let mut flags = if up { KEYEVENTF_KEYUP } else { 0 };
    if scan != 0 {
        flags |= KEYEVENTF_SCANCODE;
    }
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: scan,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Sends `inputs` through `SendInput`.
fn send_inputs(inputs: &[INPUT]) -> Result<(), String> {
    let n = u32::try_from(inputs.len()).map_err(|e| e.to_string())?;
    // SAFETY: `inputs` is a valid array of `n` INPUT structures.
    let sent = unsafe { SendInput(n, inputs.as_ptr(), size_of::<INPUT>() as i32) };
    if sent == n {
        Ok(())
    } else {
        Err(format!(
            "SendInput sent {sent} of {n} events: {}",
            std::io::Error::last_os_error()
        ))
    }
}

/// Sends a scan-code key-down (`up = false`) or key-up of `k`.
///
/// # Errors
/// `SendInput` rejected the event (e.g. blocked by a higher-integrity
/// foreground window).
pub fn send_key(k: Key, up: bool) -> Result<(), String> {
    send_inputs(&[key_input(0, scan_code(k), up)])
}

/// Sends a key-down (`up = false`) or key-up of the scan code `scan`.
///
/// # Errors
/// As [`send_key`].
pub fn send_scan(scan: u16, up: bool) -> Result<(), String> {
    send_inputs(&[key_input(0, scan, up)])
}

/// Brings `hwnd` (of process `pid`) to the foreground: while another
/// process owns it, attaches to the foreground thread's input, taps Alt (a
/// recent input event lets this process change the foreground), restores
/// and raises the window and calls `SetForegroundWindow`, retrying until
/// [`FOCUS_TIMEOUT`].
///
/// # Errors
/// The app's window is still not the foreground window.
pub fn focus(hwnd: HWND, pid: u32) -> Result<(), String> {
    let deadline = Instant::now() + FOCUS_TIMEOUT;
    loop {
        if foreground_pid() == pid {
            return Ok(());
        }
        if Instant::now() >= deadline {
            return Err(format!(
                "the app's window never became the foreground window (foreground pid {})",
                foreground_pid()
            ));
        }
        // SAFETY: plain Win32 calls on a window handle and thread ids; a
        // stale handle makes them fail, which the loop retries or reports.
        unsafe {
            let fg = GetForegroundWindow();
            let fg_tid = if fg.is_null() {
                0
            } else {
                GetWindowThreadProcessId(fg, std::ptr::null_mut())
            };
            let me = GetCurrentThreadId();
            let attached = fg_tid != 0 && fg_tid != me && AttachThreadInput(me, fg_tid, 1) != 0;
            let _ = send_inputs(&[key_input(VK_MENU, 0, false), key_input(VK_MENU, 0, true)]);
            ShowWindow(
                hwnd,
                if IsIconic(hwnd) != 0 {
                    SW_RESTORE
                } else {
                    SW_SHOW
                },
            );
            BringWindowToTop(hwnd);
            SetForegroundWindow(hwnd);
            if attached {
                AttachThreadInput(me, fg_tid, 0);
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Copies the client area of `hwnd` from the desktop (the composed image
/// the player sees) as tightly packed RGB rows: `(width, height, rgb)`.
///
/// # Errors
/// The window has no client area or a GDI call failed.
pub fn capture_rgb(hwnd: HWND) -> Result<(u32, u32, Vec<u8>), String> {
    let (x, y, w, h) = client_rect(hwnd).ok_or("capture: the window has no client area")?;
    let mut bgra = vec![0u8; (w as usize) * (h as usize) * 4];
    // SAFETY: every handle is checked before use and released on every
    // path; `bgra` holds `w * h` 32-bit pixels, the DIB GetDIBits writes.
    let lines = unsafe {
        let screen = GetDC(std::ptr::null_mut());
        if screen.is_null() {
            return Err("capture: GetDC(desktop) failed".into());
        }
        let mem = CreateCompatibleDC(screen);
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let lines = if mem.is_null() || bmp.is_null() {
            0
        } else {
            let old = SelectObject(mem, bmp);
            let ok = BitBlt(mem, 0, 0, w, h, screen, x, y, SRCCOPY | CAPTUREBLT) != 0;
            SelectObject(mem, old);
            let mut info: BITMAPINFO = std::mem::zeroed();
            info.bmiHeader = BITMAPINFOHEADER {
                biSize: size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                // Negative: top-down rows.
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..std::mem::zeroed()
            };
            if ok {
                GetDIBits(
                    mem,
                    bmp,
                    0,
                    h as u32,
                    bgra.as_mut_ptr().cast(),
                    &mut info,
                    DIB_RGB_COLORS,
                )
            } else {
                0
            }
        };
        if !bmp.is_null() {
            DeleteObject(bmp);
        }
        if !mem.is_null() {
            DeleteDC(mem);
        }
        ReleaseDC(std::ptr::null_mut(), screen);
        lines
    };
    if lines != h {
        return Err(format!(
            "capture: GDI copied {lines} of {h} lines ({})",
            std::io::Error::last_os_error()
        ));
    }
    let rgb = bgra
        .chunks_exact(4)
        .flat_map(|p| [p[2], p[1], p[0]])
        .collect();
    Ok((w as u32, h as u32, rgb))
}

/// Captures the client area of `hwnd` into the PNG `path`.
///
/// # Errors
/// The capture or the PNG write failed.
pub fn screenshot(hwnd: HWND, path: &Path) -> Result<(), String> {
    let (w, h, rgb) = capture_rgb(hwnd)?;
    let img = image::RgbImage::from_raw(w, h, rgb).ok_or("capture: buffer size mismatch")?;
    img.save(path)
        .map_err(|e| format!("screenshot {}: {e}", path.display()))
}

/// Makes this process per-monitor DPI aware, so window rectangles and the
/// capture are in physical pixels. Idempotent (a second call fails
/// harmlessly).
pub fn dpi_aware() {
    // SAFETY: no preconditions.
    unsafe { SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
}

/// What [`drive`] did before the app exited.
struct Driven {
    injected: usize,
    injected_keys: [usize; 2],
    limits: crate::hygiene::PlanLimits,
    shots: Vec<PathBuf>,
    exit: ExitStatus,
}

/// Steps 1 to 4 of a run, after the app started: first frame, window,
/// presses, exit (the parent's `drive` with Win32 window handling, input
/// and capture). Errors leave the app to the caller (killed there).
fn drive(
    cfg: &DriverConfig,
    pid: u32,
    started: Instant,
    app: &mut Reaper,
    stderr_now: &dyn Fn() -> String,
) -> Result<Driven, String> {
    // 1. The first presented frame.
    let t0 = Instant::now();
    let mut run_start = None;
    loop {
        let text = stderr_now();
        if run_start.is_none() && text.contains(RUN_START_MARKER) {
            run_start = Some(started.elapsed());
        }
        if text.contains(FIRST_FRAME_MARKER) {
            break;
        }
        if let Some(st) = app.0.as_mut().and_then(|c| c.try_wait().ok().flatten()) {
            return Err(format!("pin_app exited before its first frame ({st})"));
        }
        if t0.elapsed() > FIRST_FRAME_TIMEOUT {
            return Err(format!("no frame presented within {FIRST_FRAME_TIMEOUT:?}"));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    eprintln!(
        "windowed: first frame after {} ms",
        started.elapsed().as_millis()
    );
    let run_start = run_start.unwrap_or_else(|| {
        eprintln!(
            "windowed: no {RUN_START_MARKER:?} line before the first frame; deadlines from the \
             spawn"
        );
        Duration::ZERO
    });
    let deadlines = RunDeadlines::new(run_start, cfg.run_ms);
    eprintln!(
        "windowed: run started {} ms after the spawn",
        run_start.as_millis()
    );

    // 2. The window, in the foreground.
    let search_deadline = Instant::now() + WINDOW_TIMEOUT;
    let hwnd = loop {
        if let Some(&h) = windows_of(pid).first() {
            break h;
        }
        if Instant::now() >= search_deadline {
            return Err("no window found for pin_app (window focus)".into());
        }
        std::thread::sleep(Duration::from_millis(100));
    };
    focus(hwnd, pid).map_err(|e| format!("window focus: {e}"))?;
    if let Some((x, y, w, h)) = client_rect(hwnd) {
        eprintln!("windowed: window client area {w}x{h} at ({x}, {y}), in the foreground");
    }

    // 3. The press plan until shortly before the run ends.
    let span = deadlines.press_span(started.elapsed());
    let plan = press_plan(cfg.seed, span.as_micros() as u64, cfg.frame_interval_ms);
    eprintln!(
        "windowed: plan of {} presses over {} ms (holds from {} ms)",
        planned_presses(&plan),
        span.as_millis(),
        base_hold_us(cfg.frame_interval_ms) / 1000
    );
    let mut shots = Vec::new();
    let mut held = [false; 2];
    let plan_start = Instant::now();
    let press_end_rel = Duration::from_micros(span.as_micros() as u64);
    let report = run_plan(
        &plan,
        press_end_rel,
        &mut held,
        &mut || plan_start.elapsed(),
        &mut std::thread::sleep,
        &mut |step| match step {
            Step::Down(k) => {
                // A key-down sent to another window would never reach the
                // trace: refocus, or fail the run naming the cause.
                if foreground_pid() != pid {
                    focus(hwnd, pid).map_err(|e| format!("the app lost the foreground: {e}"))?;
                }
                send_key(k, false)
            }
            Step::Up(k) => send_key(k, true),
            Step::Shot(name) => {
                let p = cfg.out_dir.join(name);
                match screenshot(hwnd, &p) {
                    Ok(()) => shots.push(p),
                    Err(e) => eprintln!("windowed: {e}"),
                }
                Ok(())
            }
        },
    );
    let injected = report.as_ref().map_or(0, |r| r.injected);
    let injected_keys = report.as_ref().map_or([0; 2], |r| r.injected_keys);
    let limits = crate::hygiene::plan_limits(&plan);
    let injection = report.as_ref().map(drop).map_err(Clone::clone);
    let release_start = Instant::now();
    let failed = release_held(
        &mut held,
        |k, _| send_key(k, true),
        KEY_RELEASE_BUDGET,
        &mut || release_start.elapsed(),
        &mut || std::thread::sleep(KEY_RELEASE_PAUSE),
    );
    if failed.is_empty() {
        eprintln!("windowed: key release: every key up");
    }
    finish_injection(injection, &failed)?;
    if let Ok(r) = &report {
        eprintln!("{}", press_summary(r));
    }

    // 4. The app ends by itself (`--run-ms`); bounded.
    loop {
        if let Some(st) = app.0.as_mut().and_then(|c| c.try_wait().ok().flatten()) {
            app.0 = None;
            return Ok(Driven {
                injected,
                injected_keys,
                limits,
                shots,
                exit: st,
            });
        }
        if deadlines.exit_overdue(started.elapsed()) {
            return Err(format!(
                "pin_app still running {EXIT_MARGIN:?} after its run time (hang); killed"
            ));
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Runs the app once on the Windows desktop: the parent's `run` with the
/// Windows launch, window, input and capture. The same artifacts
/// (`latency_trace.csv`, `pin_app_stderr.log`, `summary.txt` on failure,
/// `frame_*.png`) plus [`CONFIG_FILE`].
///
/// # Errors
/// As the parent's `run`: a missing bundle or binary, a bad
/// [`QUALITY_ENV`], no first frame, no window or foreground, a failed key
/// injection, an app that did not exit in time (killed), or too few
/// screenshots; every error has written a failure `summary.txt`.
pub fn run(cfg: &DriverConfig) -> Result<RunOutput, String> {
    dpi_aware();
    // The preflight's tool check is the X tools' only: none is used here.
    let desktop = DisplayChoice::Existing("windows-desktop".into());
    prepare(cfg, &desktop, &|_| true, &self_check_bounded_runner_windows)?;
    let quality = quality_from_env().map_err(|e| startup_failed(cfg, &e))?;
    let config = cfg.out_dir.join(CONFIG_FILE);
    std::fs::write(&config, config_text(quality))
        .map_err(|e| startup_failed(cfg, &format!("writing {}: {e}", config.display())))?;
    eprintln!(
        "windowed: windows desktop, WGPU_BACKEND=dx12, render_quality={quality}, app {}, run {} \
         ms",
        resolve_app(&cfg.app).display(),
        cfg.run_ms
    );
    let trace_path = cfg.trace_path();
    let started = Instant::now();
    let mut child =
        spawn_app_windows(cfg, &config, &trace_path).map_err(|e| startup_failed(cfg, &e))?;
    let pid = child.id();
    let stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| startup_failed(cfg, "no stderr pipe"))?;
    let mut app = Reaper(Some(child));
    let log = Arc::new(Mutex::new(String::new()));
    let reader = capture_lines(stderr_pipe, Arc::clone(&log));
    let stderr_now = || {
        log.lock()
            .map(|l| l.clone())
            .unwrap_or_else(|p| p.into_inner().clone())
    };
    let driven = drive(cfg, pid, started, &mut app, &stderr_now);
    if let Some(c) = app.0.as_mut() {
        let _ = c.kill();
        let _ = c.wait();
    }
    app.0 = None;
    let drain_start = Instant::now();
    let (_, stderr) = finish_capture(
        reader,
        &log,
        STDERR_DRAIN_TIMEOUT,
        &mut || drain_start.elapsed(),
        &mut || std::thread::sleep(Duration::from_millis(5)),
    );
    let log_path = cfg.out_dir.join("pin_app_stderr.log");
    let driven = with_log_write(driven, std::fs::write(&log_path, &stderr), &log_path);
    let failed = |what: String| -> String {
        let what = write_failure_summary(cfg, &what, &stderr);
        format!(
            "{what}\n--- pin_app stderr (tail) ---\n{}",
            tail(&stderr, 40)
        )
    };
    let d = driven.map_err(&failed)?;
    let trace = std::fs::read_to_string(&trace_path)
        .map_err(|e| failed(format!("reading {}: {e}", trace_path.display())))?;
    if let Some(why) = missing_captures(&d.shots) {
        return Err(failed(why));
    }
    Ok(RunOutput {
        stderr,
        trace,
        injected_presses: d.injected,
        injected_keys: d.injected_keys,
        limits: d.limits,
        exit: d.exit,
        screenshots: d.shots,
    })
}
