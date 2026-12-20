//! #535 KP-238: helpers of the frame-pacing windowed spec tests
//! (`spec_pacing_windowed.rs`, `spec_pacing_surfaces_gpu.rs`): an own Xvfb per
//! run, a bounded `pin_app` run with a scratch `config.toml`, XTest key
//! injection with xdotool, root-window captures (xwd | convert), and parsers
//! of the shutdown line, the pacing line and the latency trace. The
//! technique follows the existing harness in `tests/windowed/` (copied, not
//! shared: that harness is not edited).
#![allow(dead_code)]

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The stderr line the app prints when its run starts with a latency trace.
pub const RUN_START_MARKER: &str = "pin_app: latency trace: run started";
/// The stderr line the app prints once a playfield frame was presented
/// (with a latency trace).
pub const FIRST_FRAME_MARKER: &str = "pin_app: latency trace: first frame presented";
/// X keycode of Shift_L (left flipper) in Xvfb's default keymap.
pub const KEY_LEFT: &str = "50";
/// X keycode of Shift_R (right flipper).
pub const KEY_RIGHT: &str = "62";
/// Deadline of one helper process.
pub const HELPER_TIMEOUT: Duration = Duration::from_secs(10);
/// Grace after `--run-ms` before a still-running app is killed (startup on
/// lavapipe included).
pub const EXIT_GRACE: Duration = Duration::from_secs(120);

/// `<target dir>` (the parent of `CARGO_TARGET_TMPDIR`).
pub fn target_dir() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR"))
        .parent()
        .map_or_else(|| PathBuf::from("target"), Path::to_path_buf)
}

fn env_path(key: &str) -> Option<PathBuf> {
    std::env::var_os(key)
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

/// The app binary: `PIN_APP_BIN`, else `<target>/release/pin_app`.
pub fn app_bin() -> PathBuf {
    let p = env_path("PIN_APP_BIN").unwrap_or_else(|| target_dir().join("release/pin_app"));
    std::path::absolute(&p).unwrap_or(p)
}

/// The grey-box bundle: `KP_GREYBOX_BUNDLE`, else `<target>/greybox`.
pub fn greybox() -> PathBuf {
    let p = env_path("KP_GREYBOX_BUNDLE").unwrap_or_else(|| target_dir().join("greybox"));
    std::path::absolute(&p).unwrap_or(p)
}

/// Where captures, logs and traces go: `KP_PACING_OUT`, else
/// `<target>/spec_pacing` (outside the repository).
pub fn out_dir() -> PathBuf {
    let d = env_path("KP_PACING_OUT").unwrap_or_else(|| target_dir().join("spec_pacing"));
    std::fs::create_dir_all(&d).unwrap_or_else(|e| panic!("{}: {e}", d.display()));
    d
}

/// Whether `tool` is on `PATH`.
pub fn have(tool: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|paths| std::env::split_paths(&paths).any(|d| d.join(tool).is_file()))
}

/// Kills and reaps a child on drop.
pub struct Reaper(pub Option<Child>);

impl Drop for Reaper {
    fn drop(&mut self) {
        if let Some(mut c) = self.0.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

/// Reads everything from `r` into `log`, line by line, on its own thread.
fn capture(r: impl Read + Send + 'static, log: Arc<Mutex<String>>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(r);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => return,
                Ok(_) => {
                    let line = String::from_utf8_lossy(&buf);
                    log.lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .push_str(&line);
                }
            }
        }
    })
}

/// An X server of our own (killed on drop).
pub struct Xvfb {
    pub display: String,
    _proc: Reaper,
}

impl Xvfb {
    /// Starts `Xvfb -displayfd 1 -screen 0 <w>x<h>x24` and waits for its
    /// display number.
    pub fn start(w: u32, h: u32) -> Self {
        assert!(have("Xvfb"), "Xvfb not found (apt-get install xvfb)");
        let screen = format!("{w}x{h}x24");
        let mut child = Command::new("Xvfb")
            .args([
                "-displayfd",
                "1",
                "-screen",
                "0",
                &screen,
                "-nolisten",
                "tcp",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("start Xvfb");
        let out = child.stdout.take().expect("Xvfb stdout");
        let reaper = Reaper(Some(child));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut line = String::new();
            let _ = BufReader::new(out).read_line(&mut line);
            let _ = tx.send(line);
        });
        let n = rx
            .recv_timeout(Duration::from_secs(15))
            .expect("Xvfb reported no display");
        let n = n.trim().to_owned();
        assert!(
            !n.is_empty() && n.chars().all(|c| c.is_ascii_digit()),
            "Xvfb display {n:?}"
        );
        Self {
            display: format!(":{n}"),
            _proc: reaper,
        }
    }
}

/// One app run.
#[derive(Clone, Debug)]
pub struct RunSpec {
    /// The `config.toml` text.
    pub config: String,
    /// `--table <greybox>` when set.
    pub table: bool,
    pub run_ms: u64,
    /// Record a latency trace (also gives the run-start / first-frame
    /// markers).
    pub trace: bool,
    /// A name for the run's files under [`out_dir`].
    pub name: String,
    /// The Xvfb screen size.
    pub screen: (u32, u32),
    /// The binary (default [`app_bin`]).
    pub app: Option<PathBuf>,
}

impl RunSpec {
    pub fn new(name: &str, config: &str) -> Self {
        Self {
            config: config.to_owned(),
            table: false,
            run_ms: 5_000,
            trace: false,
            name: name.to_owned(),
            screen: (1280, 720),
            app: None,
        }
    }
}

/// What a run gives the in-run callback.
pub struct Live<'a> {
    pub display: &'a str,
    pub pid: u32,
    pub started: Instant,
    stderr: &'a Arc<Mutex<String>>,
}

impl Live<'_> {
    /// The app's stderr so far.
    pub fn stderr(&self) -> String {
        self.stderr
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    }

    /// Waits (bounded) until the stderr contains `marker`.
    pub fn wait_for(&self, marker: &str, limit: Duration) -> Result<Duration, String> {
        let t0 = Instant::now();
        loop {
            if self.stderr().contains(marker) {
                return Ok(self.started.elapsed());
            }
            if t0.elapsed() > limit {
                return Err(format!("no {marker:?} within {limit:?}"));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The app's first X window (bounded search).
    pub fn window(&self) -> Result<String, String> {
        let pid = self.pid.to_string();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            if let Ok(out) = xdotool(self.display, &["search", "--pid", &pid])
                && let Some(w) = out.lines().map(str::trim).find(|l| !l.is_empty())
            {
                return Ok(w.to_owned());
            }
            if Instant::now() > deadline {
                return Err("no X window for pin_app".into());
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    /// Pointer over, raise and focus `window`.
    pub fn focus(&self, window: &str) -> Result<(), String> {
        for args in [
            &["mousemove", "--window", window, "100", "100"][..],
            &["windowraise", window],
            &["windowfocus", window],
        ] {
            xdotool(self.display, args)?;
        }
        Ok(())
    }

    /// The geometry `(x, y, w, h)` of `window`.
    pub fn geometry(&self, window: &str) -> Result<(u32, u32, u32, u32), String> {
        let out = xdotool(self.display, &["getwindowgeometry", "--shell", window])?;
        let get = |k: &str| -> Result<u32, String> {
            out.lines()
                .find_map(|l| l.strip_prefix(&format!("{k}=")))
                .and_then(|v| v.trim().parse::<i64>().ok())
                .map(|v| v.max(0) as u32)
                .ok_or_else(|| format!("geometry: no {k} in {out:?}"))
        };
        Ok((get("X")?, get("Y")?, get("WIDTH")?, get("HEIGHT")?))
    }
}

/// What a run produced.
#[derive(Debug)]
pub struct RunOutput {
    pub stderr: String,
    pub trace: Option<String>,
    pub success: bool,
}

/// Runs the app once under its own Xvfb with the run's config, calls
/// `during` while it runs (after its spawn), then waits (bounded) for its
/// exit. The stderr is saved as `<out>/<name>.stderr.log`.
pub fn run_app(
    spec: &RunSpec,
    during: &mut dyn FnMut(&Live<'_>) -> Result<(), String>,
) -> Result<RunOutput, String> {
    let app = spec.app.clone().unwrap_or_else(app_bin);
    if !app.is_file() {
        return Err(format!(
            "{} missing: build it with `cargo build --release -p pin_app` or set PIN_APP_BIN",
            app.display()
        ));
    }
    let out = out_dir();
    let dir = out.join(&spec.name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let cfg_path = dir.join("config.toml");
    std::fs::write(&cfg_path, &spec.config).map_err(|e| e.to_string())?;
    let tables = dir.join("tables");
    std::fs::create_dir_all(&tables).map_err(|e| e.to_string())?;
    let trace_path = dir.join("latency_trace.csv");
    let x = Xvfb::start(spec.screen.0, spec.screen.1);
    let mut cmd = Command::new(&app);
    cmd.arg("--config")
        .arg(&cfg_path)
        .args(["--run-ms", &spec.run_ms.to_string()]);
    if spec.table {
        let b = greybox();
        if !b.is_dir() {
            return Err(format!(
                "{} missing: run `tables/greybox/build.sh {}` or set KP_GREYBOX_BUNDLE",
                b.display(),
                b.display()
            ));
        }
        cmd.arg("--table").arg(b);
    }
    if spec.trace {
        cmd.arg("--latency-trace").arg(&trace_path);
    }
    cmd.env("DISPLAY", &x.display)
        .env(
            "LP_NUM_THREADS",
            std::env::var("LP_NUM_THREADS").unwrap_or_else(|_| "2".into()),
        )
        .env("WGPU_BACKEND", "vulkan")
        .env("PIN_FORCE_FALLBACK_ADAPTER", "1")
        .env("SDL_VIDEODRIVER", "x11")
        .env_remove("WAYLAND_DISPLAY")
        .current_dir(&dir)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
    let started = Instant::now();
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("starting {}: {e}", app.display()))?;
    let pid = child.id();
    let err = child.stderr.take().ok_or("no stderr pipe")?;
    let log = Arc::new(Mutex::new(String::new()));
    let reader = capture(err, Arc::clone(&log));
    let mut reaper = Reaper(Some(child));
    let live = Live {
        display: &x.display,
        pid,
        started,
        stderr: &log,
    };
    let during_result = during(&live);
    let deadline = Duration::from_millis(spec.run_ms) + EXIT_GRACE;
    let mut status = None;
    while status.is_none() {
        if let Some(c) = reaper.0.as_mut()
            && let Ok(Some(st)) = c.try_wait()
        {
            status = Some(st);
            reaper.0 = None;
            break;
        }
        if started.elapsed() > deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    drop(reaper);
    let t0 = Instant::now();
    while !reader.is_finished() && t0.elapsed() < HELPER_TIMEOUT {
        std::thread::sleep(Duration::from_millis(20));
    }
    let stderr = log
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let _ = std::fs::write(dir.join("stderr.log"), &stderr);
    let Some(status) = status else {
        return Err(format!(
            "{}: pin_app still running {deadline:?} after its spawn (killed)\n{}",
            spec.name,
            tail(&stderr, 30)
        ));
    };
    during_result.map_err(|e| format!("{}: {e}\n{}", spec.name, tail(&stderr, 30)))?;
    let trace = if spec.trace {
        Some(std::fs::read_to_string(&trace_path).map_err(|e| format!("trace: {e}"))?)
    } else {
        None
    };
    Ok(RunOutput {
        stderr,
        trace,
        success: status.success(),
    })
}

/// The last `n` lines of `text`.
pub fn tail(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// Runs a helper bounded by [`HELPER_TIMEOUT`]; its stdout on success.
pub fn bounded(cmd: &mut Command) -> Result<String, String> {
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let out = child.stdout.take().ok_or("no stdout")?;
    let err = child.stderr.take().ok_or("no stderr")?;
    let (o, e) = (
        Arc::new(Mutex::new(String::new())),
        Arc::new(Mutex::new(String::new())),
    );
    let (ro, re) = (capture(out, Arc::clone(&o)), capture(err, Arc::clone(&e)));
    let mut r = Reaper(Some(child));
    let t0 = Instant::now();
    let status = loop {
        if let Some(c) = r.0.as_mut()
            && let Ok(Some(st)) = c.try_wait()
        {
            r.0 = None;
            break st;
        }
        if t0.elapsed() > HELPER_TIMEOUT {
            return Err(format!("timed out after {HELPER_TIMEOUT:?}"));
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    let _ = (ro.join(), re.join());
    let (o, e) = (o.lock().unwrap().clone(), e.lock().unwrap().clone());
    if status.success() {
        Ok(o)
    } else {
        Err(format!("{status}: {e}"))
    }
}

/// `xdotool <args>` on `display`, bounded.
pub fn xdotool(display: &str, args: &[&str]) -> Result<String, String> {
    bounded(Command::new("xdotool").args(args).env("DISPLAY", display))
        .map_err(|e| format!("xdotool {args:?}: {e}"))
}

/// Captures the root window of `display` into the PNG `path`
/// (`xwd -root -silent | convert xwd:- png:<path>`, shell-free).
pub fn screenshot(display: &str, path: &Path) -> Result<(), String> {
    let mut xwd = Command::new("xwd")
        .args(["-root", "-silent", "-display", display])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("xwd: {e}"))?;
    let pipe = xwd.stdout.take().ok_or("no xwd pipe")?;
    let mut xwd = Reaper(Some(xwd));
    let mut png = std::ffi::OsString::from("png:");
    png.push(path.as_os_str());
    let mut conv = Reaper(Some(
        Command::new("convert")
            .arg("xwd:-")
            .arg(png)
            .env("MAGICK_THREAD_LIMIT", "1")
            .stdin(pipe)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("convert: {e}"))?,
    ));
    let t0 = Instant::now();
    let mut ok = [None, None];
    while ok.iter().any(Option::is_none) {
        for (i, r) in [&mut xwd, &mut conv].into_iter().enumerate() {
            if ok[i].is_none()
                && let Some(c) = r.0.as_mut()
                && let Ok(Some(st)) = c.try_wait()
            {
                ok[i] = Some(st.success());
                r.0 = None;
            }
        }
        if t0.elapsed() > HELPER_TIMEOUT {
            return Err("screenshot timed out".into());
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    if ok == [Some(true), Some(true)] && path.is_file() {
        Ok(())
    } else {
        Err(format!("screenshot {} failed: {ok:?}", path.display()))
    }
}

// ---------------------------------------------------------------------------
// Parsers.

/// The shutdown counters.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Shutdown {
    pub ticks: u64,
    pub dropped: u64,
    pub frames: u64,
}

impl Shutdown {
    /// `ticks / (ticks + dropped)`.
    pub fn ratio(&self) -> f64 {
        self.ticks as f64 / (self.ticks + self.dropped).max(1) as f64
    }
}

/// `pin_app: N sim ticks (D dropped), F frames, ...`.
pub fn parse_shutdown(stderr: &str) -> Result<Shutdown, String> {
    for line in stderr.lines() {
        let Some(rest) = line.strip_prefix("pin_app: ") else {
            continue;
        };
        let Some((n, rest)) = rest.split_once(" sim ticks (") else {
            continue;
        };
        let bad = || format!("malformed shutdown line {line:?}");
        let (d, rest) = rest.split_once(" dropped), ").ok_or_else(bad)?;
        let (f, _) = rest.split_once(" frames").ok_or_else(bad)?;
        return Ok(Shutdown {
            ticks: n.trim().parse().map_err(|_| bad())?,
            dropped: d.trim().parse().map_err(|_| bad())?,
            frames: f.trim().parse().map_err(|_| bad())?,
        });
    }
    Err("no shutdown line".into())
}

/// The pacing line (brief INTERFACE 5).
#[derive(Clone, Debug, PartialEq)]
pub struct Pacing {
    pub present_mode: String,
    pub frame_latency: u32,
    /// `None` for `off`.
    pub limit_hz: Option<u32>,
    pub presented: u64,
    pub window_ms: u64,
    pub fps: f64,
}

/// `pin_app: pacing: present_mode=<m> frame_latency=<n> limit_hz=<n|off>
/// presented=<n> window_ms=<n> fps=<f>`; it must appear exactly once and
/// after the shutdown line.
pub fn parse_pacing(stderr: &str) -> Result<Pacing, String> {
    // Other `pin_app: pacing: ` notes (a fallback reason) may come too; the
    // contract line is the one with the fields.
    const PREFIX: &str = "pin_app: pacing: present_mode=";
    let lines: Vec<(usize, &str)> = stderr
        .lines()
        .enumerate()
        .filter(|(_, l)| l.starts_with(PREFIX))
        .collect();
    if lines.len() != 1 {
        return Err(format!(
            "{} pacing lines (want exactly 1): {lines:?}",
            lines.len()
        ));
    }
    let (at, line) = lines[0];
    let shutdown_at = stderr
        .lines()
        .position(|l| l.starts_with("pin_app: ") && l.contains(" sim ticks ("));
    if let Some(s) = shutdown_at
        && s > at
    {
        return Err(format!(
            "the pacing line comes before the shutdown line: {line:?}"
        ));
    }
    let rest = &line["pin_app: pacing: ".len()..];
    let field = |k: &str| -> Result<&str, String> {
        rest.split_whitespace()
            .find_map(|kv| kv.strip_prefix(&format!("{k}=")))
            .ok_or_else(|| format!("pacing line without {k}: {line:?}"))
    };
    let num = |k: &str| -> Result<u64, String> {
        field(k)?
            .parse()
            .map_err(|_| format!("pacing {k} not a number: {line:?}"))
    };
    let fps_s = field("fps")?;
    let decimals = fps_s.split_once('.').map(|(_, d)| d.len());
    if decimals != Some(2) {
        return Err(format!(
            "fps {fps_s:?} does not have two decimals: {line:?}"
        ));
    }
    Ok(Pacing {
        present_mode: field("present_mode")?.to_owned(),
        frame_latency: num("frame_latency")? as u32,
        limit_hz: match field("limit_hz")? {
            "off" => None,
            v => Some(v.parse().map_err(|_| format!("limit_hz {v:?}: {line:?}"))?),
        },
        presented: num("presented")?,
        window_ms: num("window_ms")?,
        fps: fps_s
            .parse()
            .map_err(|_| format!("fps {fps_s:?}: {line:?}"))?,
    })
}

/// One presented frame of the trace's frame table.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub frame: u64,
    pub snap_tick: u64,
    pub present_ns: u64,
}

/// One event row (the fields these tests use).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    pub input: String,
    pub down: bool,
    pub sdl_ts_ns: u64,
    pub frame: Option<u64>,
    pub present_ns: Option<u64>,
    pub frames_to_photon: Option<u64>,
}

/// A parsed latency trace.
#[derive(Clone, Debug, Default)]
pub struct Trace {
    pub events: Vec<Event>,
    pub frames: Vec<Frame>,
    pub run_end_ns: Option<u64>,
}

/// Parses the trace CSV: the event table (columns by header name), a blank
/// line, the frame table `frame,snap_tick,present_ns`, then `#` trailer
/// lines (`# run_end_ns=<n>`).
pub fn parse_trace(text: &str) -> Result<Trace, String> {
    let mut lines = text.lines();
    let header = lines.next().ok_or("empty trace")?;
    let cols: Vec<&str> = header.split(',').collect();
    let col = |name: &str| {
        cols.iter()
            .position(|c| *c == name)
            .ok_or_else(|| format!("trace header without {name}"))
    };
    let (ci, cd, cts, cf, cp, cftp) = (
        col("input")?,
        col("down")?,
        col("sdl_ts_ns")?,
        col("frame")?,
        col("present_ns")?,
        col("frames_to_photon")?,
    );
    let opt = |s: &str| -> Result<Option<u64>, String> {
        if s.is_empty() {
            Ok(None)
        } else {
            s.parse().map(Some).map_err(|_| format!("bad number {s:?}"))
        }
    };
    let mut t = Trace::default();
    let mut in_frames = false;
    for (i, line) in lines.enumerate() {
        let n = i + 2;
        if let Some(v) = line.strip_prefix("# run_end_ns=") {
            t.run_end_ns = Some(v.trim().parse().map_err(|_| format!("line {n}: run_end"))?);
            continue;
        }
        if line.starts_with('#') {
            continue;
        }
        if line.trim().is_empty() {
            continue;
        }
        if line == "frame,snap_tick,present_ns" {
            in_frames = true;
            continue;
        }
        let f: Vec<&str> = line.split(',').collect();
        if in_frames {
            if f.len() != 3 {
                return Err(format!("line {n}: frame row {line:?}"));
            }
            let p = |s: &str| s.parse::<u64>().map_err(|_| format!("line {n}: {line:?}"));
            t.frames.push(Frame {
                frame: p(f[0])?,
                snap_tick: p(f[1])?,
                present_ns: p(f[2])?,
            });
        } else {
            if f.len() != cols.len() {
                return Err(format!("line {n}: {} fields, want {}", f.len(), cols.len()));
            }
            t.events.push(Event {
                input: f[ci].to_owned(),
                down: f[cd] == "1",
                sdl_ts_ns: f[cts].parse().map_err(|_| format!("line {n}: sdl_ts_ns"))?,
                frame: opt(f[cf]).map_err(|e| format!("line {n}: {e}"))?,
                present_ns: opt(f[cp]).map_err(|e| format!("line {n}: {e}"))?,
                frames_to_photon: opt(f[cftp]).map_err(|e| format!("line {n}: {e}"))?,
            });
        }
    }
    if !in_frames {
        return Err("trace without a frame table".into());
    }
    Ok(t)
}

/// The `q`-quantile (nearest rank) of `v` (sorted in place).
pub fn quantile(v: &mut [f64], q: f64) -> f64 {
    assert!(!v.is_empty());
    v.sort_by(f64::total_cmp);
    let rank = ((q * v.len() as f64).ceil() as usize).clamp(1, v.len());
    v[rank - 1]
}

// ---------------------------------------------------------------------------
// Images.

/// An RGB capture.
pub struct Capture {
    pub img: image::RgbImage,
}

impl Capture {
    pub fn open(path: &Path) -> Result<Self, String> {
        let img = image::open(path)
            .map_err(|e| format!("{}: {e}", path.display()))?
            .to_rgb8();
        Ok(Self { img })
    }

    /// Rec. 709 luma of pixel `(x, y)` in `0..=1`.
    pub fn luma(&self, x: u32, y: u32) -> f64 {
        let p = self.img.get_pixel(x, y).0;
        (0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2])) / 255.0
    }
}

/// A rectangle `(x, y, w, h)` in capture pixels.
pub type Rect = (u32, u32, u32, u32);

/// The top-right counter region of a window at `geom`: the right 45 % of
/// its width (at least 160 px) and the top 12 % of its height (at least
/// 48 px), clipped to the window.
pub fn top_right_region(geom: Rect) -> Rect {
    let (x, y, w, h) = geom;
    let rw = (w * 45 / 100).max(160).min(w);
    let rh = (h * 12 / 100).max(48).min(h);
    (x + w - rw, y, rw, rh)
}

/// Pixels of `region` with luma at least `min`.
pub fn bright_pixels(c: &Capture, region: Rect, min: f64) -> u64 {
    let (x0, y0, w, h) = region;
    let mut n = 0;
    for y in y0..(y0 + h).min(c.img.height()) {
        for x in x0..(x0 + w).min(c.img.width()) {
            if c.luma(x, y) >= min {
                n += 1;
            }
        }
    }
    n
}

/// Mean luma of the pixels of `region` that are not text in `text_mask`
/// (luma below `0.5` there).
pub fn backdrop_mean(c: &Capture, text_mask: &Capture, region: Rect) -> f64 {
    let (x0, y0, w, h) = region;
    let (mut sum, mut n) = (0.0, 0u64);
    for y in y0..(y0 + h).min(c.img.height()) {
        for x in x0..(x0 + w).min(c.img.width()) {
            if text_mask.luma(x, y) < 0.5 {
                sum += c.luma(x, y);
                n += 1;
            }
        }
    }
    if n == 0 { 0.0 } else { sum / n as f64 }
}

/// The bounding box (grown by `pad` px, clipped to `region`) of the pixels
/// of `region` that are bright (luma >= 0.9) in `on` and not in `off`: the
/// counter's text. `None` when there is none.
pub fn text_bbox(on: &Capture, off: &Capture, region: Rect, pad: u32) -> Option<Rect> {
    let (x0, y0, w, h) = region;
    let (mut minx, mut miny, mut maxx, mut maxy) = (u32::MAX, u32::MAX, 0, 0);
    for y in y0..(y0 + h).min(on.img.height()) {
        for x in x0..(x0 + w).min(on.img.width()) {
            if on.luma(x, y) >= 0.9 && off.luma(x, y) < 0.9 {
                minx = minx.min(x);
                miny = miny.min(y);
                maxx = maxx.max(x);
                maxy = maxy.max(y);
            }
        }
    }
    if minx == u32::MAX {
        return None;
    }
    let bx = minx.saturating_sub(pad).max(x0);
    let by = miny.saturating_sub(pad).max(y0);
    let ex = (maxx + pad + 1).min(x0 + w);
    let ey = (maxy + pad + 1).min(y0 + h);
    Some((bx, by, ex - bx, ey - by))
}
