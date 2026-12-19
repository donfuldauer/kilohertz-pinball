//! The windowed driver (KP-002): starts the release `pin_app` with the
//! grey-box table under Xvfb on lavapipe (`PIN_FORCE_FALLBACK_ADAPTER=1`:
//! the software adapter or nothing), waits for the first presented frame,
//! injects flipper presses through XTest (`xdotool keydown/keyup` with the X
//! keycodes of Shift_L and Shift_R) on a seeded plan ([`press_plan`]), takes
//! screenshots of the root window, and returns the app's stderr and its
//! latency trace. Every helper process runs bounded ([`run_bounded`]: killed
//! and reaped at its deadline) and shell-free; a hung app is killed and
//! reported. A run starts by creating the artifact directory and removing
//! the previous run's artifacts ([`ARTIFACTS`]) before any check
//! ([`preflight`]): an artifact that is already absent is fine, one that
//! cannot be removed stops the run with its path named, so old evidence
//! never sits next to a new run's. The bounded-runner self-check
//! ([`self_check_bounded_runner`]) runs after that cleanup ([`prepare`]).
//! Every exit path after the app started writes a fresh
//! `pin_app_stderr.log` (the stderr drain is bounded by
//! [`STDERR_DRAIN_TIMEOUT`]), and every failure, the preflight's and the
//! self-check's included, a `summary.txt` ([`failure_summary`],
//! [`write_failure_summary`]); when that summary cannot be written, the
//! returned error says so after the failure itself (path and I/O error).
//!
//! Environment (all optional):
//! * `KP_PIN_APP`: the app binary (default: this build's `pin_app`;
//!   `cargo test --release` makes it the release binary); a relative value
//!   is resolved against the current directory once ([`resolve_app`]), and
//!   the preflight check and the launch use that same absolute path;
//! * `KP_GREYBOX_BUNDLE`: the grey-box bundle (default
//!   `<target>/greybox`, built by `tables/greybox/build.sh`);
//! * `KP_WINDOWED_OUT`: the artifact directory (default
//!   `<target>/windowed`);
//! * `KP_WINDOWED_RUN_MS`: the run length (default 60 000 ms);
//! * `KP_WINDOWED_SEED`: the press schedule's seed;
//! * `KP_WINDOWED_FRAME_MS`: the frame interval the press holds are sized
//!   for (default [`DEFAULT_FRAME_INTERVAL_MS`]; the hold is three
//!   intervals capped at 1 s, [`base_hold_us`], saturating for any value);
//! * `LP_NUM_THREADS`: lavapipe's worker threads (default
//!   [`DEFAULT_LP_NUM_THREADS`]);
//! * `DISPLAY`: an X server to use; without it (unset or empty) the driver
//!   starts its own Xvfb (1280x720x24, `-displayfd`: Xvfb picks the display
//!   and reports it when it accepts connections). The choice is made once
//!   ([`DisplayChoice::from_env`]) and used for both the preflight (Xvfb is
//!   a required tool only when the driver will start it) and the launch.
//!
//! Timing: the first presented frame must arrive within
//! [`FIRST_FRAME_TIMEOUT`] of the app's spawn; the press cutoff and the exit
//! grace are measured from the app's own run start, the
//! [`RUN_START_MARKER`] line it prints when its `--run-ms` clock starts
//! ([`RunDeadlines`]), so a slow setup consumes neither.

use std::ffi::OsString;
use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

/// The native Windows driver (real desktop, Direct3D 12, `SendInput`, GDI
/// capture), which reuses this module's plan, runner and artifact handling.
#[cfg(windows)]
pub mod win;

/// lavapipe worker threads when `LP_NUM_THREADS` is not set (DECISIONS
/// "#82 — LP_NUM_THREADS cap").
pub const DEFAULT_LP_NUM_THREADS: &str = "2";
/// Default press schedule seed.
pub const DEFAULT_SEED: u64 = 0x4b50_3030_3220_4c41;
/// X keycode of Shift_L (left flipper) in Xvfb's default keymap. The
/// keysym `Shift_R` makes xdotool also press Shift_L, so keycodes are used.
#[cfg(not(windows))]
pub const KEY_LEFT: &str = "50";
/// X keycode of Shift_R (right flipper).
#[cfg(not(windows))]
pub const KEY_RIGHT: &str = "62";
/// Stop pressing this long before the run's end.
pub const PRESS_END_MARGIN: Duration = Duration::from_millis(1500);
/// Longest wait for the first presented frame, from the app's spawn.
pub const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(90);
/// The stderr line the app prints when its run (and its `--run-ms` clock)
/// starts with a latency trace installed (`orchestrator::spawn_threads`).
pub const RUN_START_MARKER: &str = "pin_app: latency trace: run started";
/// The stderr line the app prints once a playfield frame was presented.
pub const FIRST_FRAME_MARKER: &str = "pin_app: latency trace: first frame presented";
/// Grace after the run time (from the app's run start) before a
/// still-running app is killed.
pub const EXIT_MARGIN: Duration = Duration::from_secs(60);
/// Deadline of one helper process (xdotool, xwd, convert).
pub const HELPER_TIMEOUT: Duration = Duration::from_secs(5);
/// Longest wait for Xvfb to report its display.
#[cfg(not(windows))]
pub const XVFB_TIMEOUT: Duration = Duration::from_secs(10);
/// The frame interval press holds are sized for when
/// `KP_WINDOWED_FRAME_MS` is not set: a conservative 8 frames per second
/// (lavapipe draws the grey-box table at about 8.8 with `LP_NUM_THREADS=2`).
pub const DEFAULT_FRAME_INTERVAL_MS: u64 = 125;
/// The environment variable that restricts wgpu to the fallback (software)
/// adapter (`pin_render::gpu::FORCE_FALLBACK_ENV`).
pub const FORCE_FALLBACK_ENV: &str = "PIN_FORCE_FALLBACK_ADAPTER";
/// Files of a previous run removed from the artifact directory first
/// (plus every `frame_*.png`).
pub const ARTIFACTS: [&str; 3] = ["latency_trace.csv", "pin_app_stderr.log", "summary.txt"];
/// How long a screenshot hold keeps its key down before the capture.
pub const SHOT_HOLD: Duration = Duration::from_millis(800);

/// What to run.
#[derive(Clone, Debug)]
pub struct DriverConfig {
    pub app: PathBuf,
    pub bundle: PathBuf,
    pub out_dir: PathBuf,
    pub run_ms: u64,
    pub lp_num_threads: String,
    pub seed: u64,
    pub frame_interval_ms: u64,
}

fn target_dir() -> PathBuf {
    // CARGO_TARGET_TMPDIR is <target>/tmp.
    Path::new(env!("CARGO_TARGET_TMPDIR"))
        .parent()
        .map_or_else(|| PathBuf::from("target"), Path::to_path_buf)
}

/// The app path as launched: `app` made absolute against the current
/// directory (`std::path::absolute`, no symlink resolution), so the
/// preflight's file check and `Command::new` name the same file (a bare name
/// would otherwise be searched on `PATH` by `Command::new`). An absolute
/// path is returned as is; if the current directory cannot be read, `app`
/// is returned unchanged.
pub fn resolve_app(app: &Path) -> PathBuf {
    std::path::absolute(app).unwrap_or_else(|_| app.to_path_buf())
}

impl DriverConfig {
    /// The configuration from the environment (see the module docs).
    pub fn from_env() -> Self {
        Self::from_lookup(&|k: &str| std::env::var(k).ok())
    }

    /// The configuration from `lookup` (an environment-variable reader; an
    /// empty value counts as unset). `app` is resolved with
    /// [`resolve_app`].
    pub fn from_lookup(lookup: &dyn Fn(&str) -> Option<String>) -> Self {
        let var = |k: &str| lookup(k).filter(|v| !v.is_empty());
        Self {
            app: resolve_app(&var("KP_PIN_APP").map_or_else(
                || PathBuf::from(env!("CARGO_BIN_EXE_pin_app")),
                PathBuf::from,
            )),
            bundle: var("KP_GREYBOX_BUNDLE")
                .map_or_else(|| target_dir().join("greybox"), PathBuf::from),
            out_dir: var("KP_WINDOWED_OUT")
                .map_or_else(|| target_dir().join("windowed"), PathBuf::from),
            run_ms: var("KP_WINDOWED_RUN_MS")
                .and_then(|v| v.parse().ok())
                .unwrap_or(60_000),
            lp_num_threads: var("LP_NUM_THREADS")
                .unwrap_or_else(|| DEFAULT_LP_NUM_THREADS.to_owned()),
            seed: var("KP_WINDOWED_SEED")
                .and_then(|v| v.parse().ok())
                .unwrap_or(DEFAULT_SEED),
            frame_interval_ms: var("KP_WINDOWED_FRAME_MS")
                .and_then(|v| v.parse().ok())
                .filter(|v| *v > 0)
                .unwrap_or(DEFAULT_FRAME_INTERVAL_MS),
        }
    }

    /// The trace file.
    pub fn trace_path(&self) -> PathBuf {
        self.out_dir.join("latency_trace.csv")
    }
}

/// What a run produced.
#[derive(Debug)]
pub struct RunOutput {
    pub stderr: String,
    pub trace: String,
    pub injected_presses: usize,
    /// Key-downs sent per key (`[left, right]`).
    pub injected_keys: [usize; 2],
    /// The shortest hold and gap of the plan the run followed.
    pub limits: crate::hygiene::PlanLimits,
    pub exit: ExitStatus,
    pub screenshots: Vec<PathBuf>,
}

/// A small deterministic generator for the press schedule (xorshift64*).
#[derive(Clone, Debug)]
pub struct Schedule(u64);

impl Schedule {
    pub fn new(seed: u64) -> Self {
        Self(seed | 1)
    }

    /// The next raw value.
    pub fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// A duration in `[lo_ms, hi_ms)` with microsecond resolution (never
    /// a whole number of ticks by construction).
    pub fn duration(&mut self, lo_ms: u64, hi_ms: u64) -> Duration {
        let span_us = (hi_ms - lo_ms) * 1000;
        Duration::from_micros(lo_ms * 1000 + self.next_u64() % span_us)
    }
}

/// A flipper key.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Key {
    Left,
    Right,
}

impl Key {
    /// The X keycode xdotool sends.
    #[cfg(not(windows))]
    pub fn keycode(self) -> &'static str {
        match self {
            Key::Left => KEY_LEFT,
            Key::Right => KEY_RIGHT,
        }
    }
}

/// One step of the press plan.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Step {
    Down(Key),
    Up(Key),
    /// A screenshot into the named file.
    Shot(&'static str),
}

/// A step at `at_us` microseconds after the plan's start.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub at_us: u64,
    pub step: Step,
}

/// The base hold of every press: three frame intervals, capped at 1 s, so a
/// presented frame reads its snapshot while the bat is still raised
/// (check b counts only frames that showed the bat raised while held).
/// Saturating: any `frame_interval_ms` (`KP_WINDOWED_FRAME_MS` accepts every
/// `u64` above 0) gives at most the 1 s cap, never an overflow.
pub fn base_hold_us(frame_interval_ms: u64) -> u64 {
    frame_interval_ms
        .saturating_mul(3)
        .min(1000)
        .saturating_mul(1000)
}

/// The press plan over `span_us` microseconds (DECISIONS "#82 — Windowed
/// press schedule"): the left and right keys each press on their own
/// timeline (hold [`base_hold_us`] plus 0 to 170 ms of jitter, gap 100 to
/// 250 ms, both in microseconds so never aligned to ticks), the right one
/// phase-shifted, so the keys alternate and overlap. A rest screenshot
/// comes first; after 10 presses the plan waits for both keys to be up and
/// holds the left key alone for [`SHOT_HOLD`] with a screenshot, after 20
/// the right key, after 30 a rest screenshot after [`SHOT_HOLD`] of quiet.
/// Seeded and deterministic; every down has its up before the plan ends.
pub fn press_plan(seed: u64, span_us: u64, frame_interval_ms: u64) -> Vec<Action> {
    let mut rng = Schedule::new(seed);
    let base = base_hold_us(frame_interval_ms);
    let shot_us = SHOT_HOLD.as_micros() as u64;
    let mut out = vec![Action {
        at_us: 0,
        step: Step::Shot("frame_0_rest.png"),
    }];
    let mut presses = 0usize;
    // (presses before it, the key held alone with its screenshot, or a
    // rest screenshot).
    let barriers = [
        (10usize, Some((Key::Left, "frame_1_left_held.png"))),
        (20, Some((Key::Right, "frame_2_right_held.png"))),
        (30, None),
    ];
    let mut barrier = 0;
    let phase = base / 2 + 60_000;
    // Next down time of each key.
    let mut next = [500_137u64, 500_137 + phase];
    let keys = [Key::Left, Key::Right];
    loop {
        if let Some(&(at, solo)) = barriers.get(barrier)
            && presses >= at
        {
            barrier += 1;
            // Both keys are up once every planned step has happened.
            let quiet = out.iter().map(|a| a.at_us).max().unwrap_or(0) + 150_000;
            if quiet + shot_us + 1_000_000 > span_us {
                break;
            }
            match solo {
                Some((key, name)) => {
                    out.push(Action {
                        at_us: quiet,
                        step: Step::Down(key),
                    });
                    out.push(Action {
                        at_us: quiet + shot_us,
                        step: Step::Shot(name),
                    });
                    // After the capture (a slow capture delays it).
                    out.push(Action {
                        at_us: quiet + shot_us + 1,
                        step: Step::Up(key),
                    });
                    presses += 1;
                }
                None => out.push(Action {
                    at_us: quiet + shot_us,
                    step: Step::Shot("frame_3_rest.png"),
                }),
            }
            let resume = quiet + shot_us + 200_137;
            next = [resume, resume + phase];
            continue;
        }
        // The key whose next press comes first.
        let k = usize::from(next[1] < next[0]);
        let down = next[k];
        let hold = base + rng.duration(0, 170).as_micros() as u64;
        let gap = rng.duration(100, 250).as_micros() as u64;
        if down + hold + 100_000 > span_us {
            break;
        }
        out.push(Action {
            at_us: down,
            step: Step::Down(keys[k]),
        });
        out.push(Action {
            at_us: down + hold,
            step: Step::Up(keys[k]),
        });
        presses += 1;
        next[k] = down + hold + gap;
    }
    out.sort_by_key(|a| a.at_us);
    out
}

/// Presses (downs) in a plan.
pub fn planned_presses(plan: &[Action]) -> usize {
    plan.iter()
        .filter(|a| matches!(a.step, Step::Down(_)))
        .count()
}

/// Kills and reaps a child on drop.
pub struct Reaper(pub Option<Child>);

impl Drop for Reaper {
    fn drop(&mut self) {
        if let Some(c) = self.0.as_mut() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[cfg(not(windows))]
fn have(tool: &str) -> bool {
    std::env::var_os("PATH")
        .is_some_and(|p| std::env::split_paths(&p).any(|d| d.join(tool).is_file()))
}

/// Reads `r` to its end on a thread; the bytes arrive on the receiver.
fn read_all_async(mut r: impl Read + Send + 'static) -> mpsc::Receiver<Vec<u8>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut buf = Vec::new();
        let _ = r.read_to_end(&mut buf);
        let _ = tx.send(buf);
    });
    rx
}

/// What [`wait_with`] needs from a child process: a seam so the
/// kill-at-deadline decision runs under a controlled clock in the headless
/// tests (PROCESS.md R6).
pub trait Waitable {
    /// Non-blocking poll for the exit status.
    ///
    /// # Errors
    /// The poll failed.
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>>;
    /// Kills the process (errors ignored).
    fn kill(&mut self);
    /// Reaps the process (errors ignored).
    fn reap(&mut self);
}

impl Waitable for Child {
    fn try_wait(&mut self) -> std::io::Result<Option<ExitStatus>> {
        Child::try_wait(self)
    }
    fn kill(&mut self) {
        let _ = Child::kill(self);
    }
    fn reap(&mut self) {
        let _ = Child::wait(self);
    }
}

/// Polls `w` until it exits or `now()` (a monotonic time since a fixed
/// start) reaches `deadline`; between polls calls `pause`. At the deadline,
/// or when a poll fails, kills and reaps `w` once and returns an error
/// naming `what`.
///
/// # Errors
/// The poll failed, or the deadline passed (the error contains "killed").
pub fn wait_with<W: Waitable>(
    w: &mut W,
    deadline: Duration,
    now: &mut dyn FnMut() -> Duration,
    pause: &mut dyn FnMut(),
    what: &str,
) -> Result<ExitStatus, String> {
    loop {
        match w.try_wait() {
            Ok(Some(st)) => return Ok(st),
            Ok(None) => {}
            Err(e) => {
                w.kill();
                w.reap();
                return Err(format!("{what}: {e}; killed"));
            }
        }
        if now() >= deadline {
            w.kill();
            w.reap();
            return Err(format!("{what}: no exit within its deadline; killed"));
        }
        pause();
    }
}

/// Polls `child` until it exits or `deadline`; at the deadline kills and
/// reaps it and returns an error naming `what` (the real clock over
/// [`wait_with`]).
fn wait_bounded(child: &mut Child, deadline: Instant, what: &str) -> Result<ExitStatus, String> {
    let start = Instant::now();
    let limit = deadline.saturating_duration_since(start);
    wait_with(
        child,
        limit,
        &mut || start.elapsed(),
        &mut || std::thread::sleep(Duration::from_millis(5)),
        what,
    )
}

/// Real-process evidence for the bounded runner (windowed run only: it
/// runs real helper processes): a helper that never exits is killed and
/// reaped at its deadline (the error says "killed"), and a short one
/// returns its output. No elapsed-time assertion: wall time is not a SPEC
/// 7.5 measurement (PROCESS.md R6).
///
/// # Errors
/// Any of those checks failed.
#[cfg(not(windows))]
pub fn self_check_bounded_runner() -> Result<(), String> {
    let e = run_bounded(Command::new("sleep").arg("30"), Duration::from_millis(300))
        .err()
        .ok_or("bounded runner: `sleep 30` was not killed")?;
    if !e.contains("killed") {
        return Err(format!("bounded runner: error without \"killed\": {e}"));
    }
    let out = run_bounded(Command::new("echo").arg("hi"), Duration::from_secs(5))?;
    if !out.status.success() || out.stdout != "hi\n" {
        return Err(format!("bounded runner: `echo hi` gave {out:?}"));
    }
    Ok(())
}

/// What a bounded helper printed.
#[derive(Debug)]
pub struct HelperOutput {
    pub status: ExitStatus,
    pub stdout: String,
    pub stderr: String,
}

/// Runs `cmd` (stdin null, stdout and stderr captured) with a deadline of
/// `timeout`: polled with `try_wait`; at the deadline the child is killed
/// and reaped and an error returned. Never blocks on an unbounded child.
///
/// # Errors
/// The spawn failed, or the deadline passed.
pub fn run_bounded(cmd: &mut Command, timeout: Duration) -> Result<HelperOutput, String> {
    let what = format!("{:?}", cmd.get_program());
    let deadline = Instant::now() + timeout;
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("{what}: {e}"))?;
    let out = child.stdout.take().map(read_all_async);
    let err = child.stderr.take().map(read_all_async);
    let status = wait_bounded(&mut child, deadline, &what)?;
    // The pipes close with the child; a grandchild holding them open is
    // not waited for beyond the deadline.
    let left = deadline
        .saturating_duration_since(Instant::now())
        .max(Duration::from_millis(100));
    let text = |rx: Option<mpsc::Receiver<Vec<u8>>>| {
        rx.and_then(|rx| rx.recv_timeout(left).ok())
            .map(|b| String::from_utf8_lossy(&b).into_owned())
            .unwrap_or_default()
    };
    Ok(HelperOutput {
        status,
        stdout: text(out),
        stderr: text(err),
    })
}

/// Our own Xvfb (niced; `nice` execs Xvfb, so the pid is Xvfb's): Xvfb
/// chooses a free display and writes its number to its stdout
/// (`-displayfd 1`) once it accepts connections; the number is read with a
/// bounded wait. Returns the display name (`:N`) and the reaper.
#[cfg(not(windows))]
fn start_xvfb() -> Result<(String, Reaper), String> {
    let child = Command::new("nice")
        .args(xvfb_args())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("starting Xvfb: {e}"))?;
    let mut reaper = Reaper(Some(child));
    let stdout = reaper
        .0
        .as_mut()
        .and_then(|c| c.stdout.take())
        .ok_or("Xvfb: no stdout pipe")?;
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = BufReader::new(stdout).read_line(&mut line);
        let _ = tx.send(line);
    });
    let line = rx
        .recv_timeout(XVFB_TIMEOUT)
        .map_err(|_| format!("Xvfb reported no display within {XVFB_TIMEOUT:?}"))?;
    let n: u32 = line
        .trim()
        .parse()
        .map_err(|_| format!("Xvfb -displayfd wrote {line:?}, not a display number"))?;
    if let Some(c) = reaper.0.as_mut()
        && let Ok(Some(st)) = c.try_wait()
    {
        return Err(format!("Xvfb exited ({st}) after reporting display {n}"));
    }
    Ok((format!(":{n}"), reaper))
}

/// `nice`'s arguments that start Xvfb with `-displayfd 1`.
pub fn xvfb_args() -> Vec<&'static str> {
    vec![
        "-n",
        "10",
        "Xvfb",
        "-displayfd",
        "1",
        "-screen",
        "0",
        "1280x720x24",
        "-nolisten",
        "tcp",
    ]
}

#[cfg(not(windows))]
fn xdotool(display: &str, args: &[&str]) -> Result<String, String> {
    xdotool_within(display, args, HELPER_TIMEOUT)
}

/// [`xdotool`] bounded by `timeout` instead of [`HELPER_TIMEOUT`].
#[cfg(not(windows))]
fn xdotool_within(display: &str, args: &[&str], timeout: Duration) -> Result<String, String> {
    let out = run_bounded(
        Command::new("xdotool").args(args).env("DISPLAY", display),
        timeout,
    )
    .map_err(|e| format!("xdotool {args:?}: {e}"))?;
    if out.status.success() {
        Ok(out.stdout)
    } else {
        Err(format!("xdotool {args:?}: {} {}", out.status, out.stderr))
    }
}

/// The screenshot's two processes, shell-free: `nice -n 10 xwd -root
/// -silent -display <display>` piped into `nice -n 10 convert xwd:-
/// png:<path>` (the display and the path are arguments, never shell
/// source). Returns both argument vectors (program `nice`).
pub fn screenshot_argv(display: &str, path: &Path) -> [Vec<OsString>; 2] {
    let mut png = OsString::from("png:");
    png.push(path.as_os_str());
    [
        ["-n", "10", "xwd", "-root", "-silent", "-display", display]
            .map(OsString::from)
            .to_vec(),
        vec![
            "-n".into(),
            "10".into(),
            "convert".into(),
            "xwd:-".into(),
            png,
        ],
    ]
}

#[cfg(not(windows))]
fn screenshot(display: &str, path: &Path) -> Result<(), String> {
    let [xwd_args, convert_args] = screenshot_argv(display, path);
    let deadline = Instant::now() + HELPER_TIMEOUT;
    // Niced and single-threaded, so a capture does not take the sim's core.
    let mut xwd = Command::new("nice")
        .args(&xwd_args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("screenshot: xwd: {e}"))?;
    let pipe = xwd.stdout.take().ok_or("screenshot: no xwd pipe")?;
    let mut xwd = Reaper(Some(xwd));
    let mut convert = Reaper(Some(
        Command::new("nice")
            .args(&convert_args)
            .env("MAGICK_THREAD_LIMIT", "1")
            .stdin(Stdio::from(pipe))
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("screenshot: convert: {e}"))?,
    ));
    let a = xwd
        .0
        .as_mut()
        .map(|c| wait_bounded(c, deadline, "xwd"))
        .ok_or("xwd")??;
    xwd.0 = None;
    let b = convert
        .0
        .as_mut()
        .map(|c| wait_bounded(c, deadline, "convert"))
        .ok_or("convert")??;
    convert.0 = None;
    if a.success() && b.success() && path.is_file() {
        Ok(())
    } else {
        Err(format!(
            "screenshot {} failed (xwd {a}, convert {b})",
            path.display()
        ))
    }
}

/// The last `n` lines of `text`.
pub fn tail(text: &str, n: usize) -> String {
    let lines: Vec<&str> = text.lines().collect();
    lines[lines.len().saturating_sub(n)..].join("\n")
}

/// The `summary.txt` of a failed run: what failed and the app's stderr
/// tail.
pub fn failure_summary(what: &str, stderr: &str) -> String {
    format!(
        "verdict: FAIL (windowed driver: {what})\n--- pin_app stderr (tail) ---\n{}\n",
        tail(stderr, 40)
    )
}

/// Why the screenshots are not enough (at least 3, one with a flipper
/// held), or `None`.
pub fn missing_captures(shots: &[PathBuf]) -> Option<String> {
    let names: Vec<String> = shots
        .iter()
        .filter_map(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .collect();
    let held = names.iter().any(|n| n.contains("_held"));
    if names.len() >= 3 && held {
        return None;
    }
    let all = [
        "frame_0_rest.png",
        "frame_1_left_held.png",
        "frame_2_right_held.png",
        "frame_3_rest.png",
    ];
    let missing: Vec<&str> = all
        .iter()
        .copied()
        .filter(|a| !names.iter().any(|n| n == a))
        .collect();
    Some(format!(
        "{} screenshots captured (at least 3 needed, one with a flipper held{}); missing: {}",
        names.len(),
        if held { "" } else { ": none" },
        missing.join(", ")
    ))
}

/// Removes `path` unless it is already absent; any other failure is
/// recorded in `errors` as `removing <path>: <io error>`.
fn remove_old(path: &Path, errors: &mut Vec<String>) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        errors.push(format!("removing {}: {e}", path.display()));
    }
}

/// Removes a previous run's artifacts from `dir` ([`ARTIFACTS`] and every
/// `frame_*.png`). An artifact that is already absent (or a `dir` that does
/// not exist) is fine; every other removal or listing error is collected,
/// so an old file never stays silently next to the new run's evidence.
///
/// # Errors
/// One line per artifact that could not be removed
/// (`removing <path>: <io error>`) or listing failure
/// (`listing <dir>: <io error>`).
fn clean_artifacts(dir: &Path) -> Result<(), String> {
    let mut errors = Vec::new();
    for f in ARTIFACTS {
        remove_old(&dir.join(f), &mut errors);
    }
    match std::fs::read_dir(dir) {
        Ok(rd) => {
            for e in rd {
                match e {
                    Ok(e) => {
                        let n = e.file_name().to_string_lossy().into_owned();
                        if n.starts_with("frame_") && n.ends_with(".png") {
                            remove_old(&e.path(), &mut errors);
                        }
                    }
                    Err(e) => errors.push(format!("listing {}: {e}", dir.display())),
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => errors.push(format!("listing {}: {e}", dir.display())),
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

/// What [`drive`] did before the app exited.
#[cfg(not(windows))]
struct Driven {
    injected: usize,
    injected_keys: [usize; 2],
    limits: crate::hygiene::PlanLimits,
    shots: Vec<PathBuf>,
    exit: ExitStatus,
}

/// Marks `k` held BEFORE `send` runs its key-down, so a key-down that
/// fails after reaching the X server is still released.
///
/// # Errors
/// What `send` returned.
pub fn key_down(
    held: &mut [bool; 2],
    k: Key,
    mut send: impl FnMut(Key) -> Result<(), String>,
) -> Result<(), String> {
    held[usize::from(k == Key::Right)] = true;
    send(k)
}

/// Sends `k`'s key-up; `k` counts as released once it succeeds (a failed
/// key-up stays held, for [`release_held`] to retry).
///
/// # Errors
/// What `send` returned.
pub fn key_up(
    held: &mut [bool; 2],
    k: Key,
    mut send: impl FnMut(Key) -> Result<(), String>,
) -> Result<(), String> {
    send(k)?;
    held[usize::from(k == Key::Right)] = false;
    Ok(())
}

/// Total time [`release_held`] may spend on the key-ups at the end of a
/// run: one shared deadline for every attempt and retry.
pub const KEY_RELEASE_BUDGET: Duration = Duration::from_millis(400);
/// The shortest bound a key's first key-up attempt gets, even when the
/// shared budget is spent (so the second key's first attempt still runs).
/// A retry of a key that already had an attempt gets no such floor: it is
/// bounded by the budget left ([`key_up_retry_timeout`]) and skipped once
/// the budget is spent.
pub const KEY_RELEASE_MIN_TIMEOUT: Duration = Duration::from_millis(50);
/// Pause between two rounds of [`release_held`] retries.
pub const KEY_RELEASE_PAUSE: Duration = Duration::from_millis(50);
/// Most rounds of key-ups [`release_held`] sends, whatever the clock says.
pub const KEY_RELEASE_MAX_ROUNDS: u32 = 16;

/// The bound of one key-up attempt at `now` within the shared `budget`:
/// what is left of it, never above [`HELPER_TIMEOUT`] and never below
/// [`KEY_RELEASE_MIN_TIMEOUT`]. Only a key's first attempt uses it
/// (retries use [`key_up_retry_timeout`]).
pub fn key_up_timeout(budget: Duration, now: Duration) -> Duration {
    budget
        .saturating_sub(now)
        .clamp(KEY_RELEASE_MIN_TIMEOUT, HELPER_TIMEOUT)
}

/// The bound of a key-up retry (a key that already had an attempt) at `now`
/// within the shared `budget`: what is left of it, never above
/// [`HELPER_TIMEOUT`], with no minimum, so a retry never runs past the
/// shared deadline.
pub fn key_up_retry_timeout(budget: Duration, now: Duration) -> Duration {
    budget.saturating_sub(now).min(HELPER_TIMEOUT)
}

/// Attempts a key-up for every key in `held` (never stopping at the first
/// failure; [`key_up`]: a key is cleared only when its key-up succeeded).
/// One shared deadline: `now()` (a monotonic time since the release
/// started) against `budget`. A key's first `send(key, timeout)` is bounded
/// by [`key_up_timeout`] (the budget left, floored at
/// [`KEY_RELEASE_MIN_TIMEOUT`]), so every held key gets a first attempt.
/// While a key is still held and budget remains, retries it after `pause`,
/// at most [`KEY_RELEASE_MAX_ROUNDS`] rounds, each retry bounded by
/// [`key_up_retry_timeout`] (the budget left, no floor); a key that already
/// had an attempt is not sent again once `now() >= budget` (it stays in the
/// failed list with its last error). The whole release therefore never
/// exceeds the budget by more than the first attempts' floor. Returns the releases that still
/// failed after the last round (their keys stay marked held).
pub fn release_held(
    held: &mut [bool; 2],
    mut send: impl FnMut(Key, Duration) -> Result<(), String>,
    budget: Duration,
    now: &mut dyn FnMut() -> Duration,
    pause: &mut dyn FnMut(),
) -> Vec<(Key, String)> {
    let mut round = 0;
    let mut last_err: [Option<String>; 2] = [None, None];
    loop {
        round += 1;
        let mut failed = Vec::new();
        for k in [Key::Left, Key::Right] {
            let i = usize::from(k == Key::Right);
            if !held[i] {
                continue;
            }
            let t = now();
            let t = match &last_err[i] {
                Some(prev) if t >= budget => {
                    failed.push((k, prev.clone()));
                    continue;
                }
                Some(_) => key_up_retry_timeout(budget, t),
                None => key_up_timeout(budget, t),
            };
            if let Err(e) = key_up(held, k, |k| send(k, t)) {
                last_err[i] = Some(e.clone());
                failed.push((k, e));
            }
        }
        if failed.is_empty() || round >= KEY_RELEASE_MAX_ROUNDS || now() >= budget {
            return failed;
        }
        pause();
        if now() >= budget {
            return failed;
        }
    }
}

/// Combines the injection result with the failed releases: the original
/// error is returned unchanged (release failures are logged); a release
/// failure after a successful injection becomes `key release: ...`.
///
/// # Errors
/// The injection error, or the release failures.
pub fn finish_injection(
    injection: Result<(), String>,
    failed: &[(Key, String)],
) -> Result<(), String> {
    for (k, e) in failed {
        eprintln!("windowed: key release failed for {k:?}: {e}");
    }
    injection?;
    if failed.is_empty() {
        Ok(())
    } else {
        let list: Vec<String> = failed.iter().map(|(k, e)| format!("{k:?}: {e}")).collect();
        Err(format!("key release: {}", list.join("; ")))
    }
}

/// What [`run_plan`] did (REQ-LAT-001 / KP-094).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct PlanReport {
    /// Key-downs sent.
    pub injected: usize,
    /// Key-downs in the plan (`planned_presses(plan)`).
    pub planned: usize,
    /// Key-downs not sent; always `injected + skipped == planned`.
    pub skipped: usize,
    /// Key-downs sent per key (`[left, right]`; they sum to `injected`).
    pub injected_keys: [usize; 2],
}

/// The driver's log line for a finished plan, `windowed: ` prefix included.
pub fn press_summary(report: &PlanReport) -> String {
    format!(
        "windowed: injected {} of {} planned presses ({} skipped)",
        report.injected, report.planned, report.skipped
    )
}

/// Runs the press plan against an injected clock (REQ-LAT-001 / KP-094).
///
/// A key-down is injected only when its whole planned hold (down to its
/// matching key-up) ends by `press_end`, measured from the moment the
/// step is due and has been waited for. A skipped press skips its key-up and
/// every screenshot between them without waiting. A press that was started
/// always gets its planned key-up: the loop never ends early. `now` is the
/// time since the plan start (the origin of `press_end`); `exec` performs one
/// step for real. Screenshot results are ignored.
///
/// # Errors
/// `key injection: ...` when a key-down or key-up fails; the key stays
/// marked held for [`release_held`].
pub fn run_plan(
    plan: &[Action],
    press_end: Duration,
    held: &mut [bool; 2],
    now: &mut dyn FnMut() -> Duration,
    sleep: &mut dyn FnMut(Duration),
    exec: &mut dyn FnMut(Step) -> Result<(), String>,
) -> Result<PlanReport, String> {
    let mut report = PlanReport {
        planned: planned_presses(plan),
        ..PlanReport::default()
    };
    let mut slip = Duration::ZERO;
    // Per key: the plan index of the key-up of a skipped press.
    let mut skip_until: [Option<usize>; 2] = [None, None];
    for (i, a) in plan.iter().enumerate() {
        let at = Duration::from_micros(a.at_us);
        match a.step {
            Step::Down(k) => {
                schedule_step(at, &mut slip, now, sleep);
                let up = plan[i + 1..]
                    .iter()
                    .position(|x| x.step == Step::Up(k))
                    .map(|p| i + 1 + p);
                let fits = up.is_some_and(|u| {
                    let hold = Duration::from_micros(plan[u].at_us.saturating_sub(a.at_us));
                    now() + hold <= press_end
                });
                if fits {
                    key_down(held, k, |k| exec(Step::Down(k)))
                        .map_err(|e| format!("key injection: {e}"))?;
                    report.injected += 1;
                    report.injected_keys[usize::from(k == Key::Right)] += 1;
                } else {
                    skip_until[usize::from(k == Key::Right)] = Some(up.unwrap_or(i));
                }
            }
            Step::Up(k) => {
                let ki = usize::from(k == Key::Right);
                if skip_until[ki] == Some(i) {
                    skip_until[ki] = None;
                    continue;
                }
                schedule_step(at, &mut slip, now, sleep);
                key_up(held, k, |k| exec(Step::Up(k)))
                    .map_err(|e| format!("key injection: {e}"))?;
            }
            Step::Shot(name) => {
                if skip_until.iter().any(|s| s.is_some_and(|u| i < u)) {
                    continue;
                }
                schedule_step(at, &mut slip, now, sleep);
                let _ = exec(Step::Shot(name));
            }
        }
    }
    report.skipped = report.planned - report.injected;
    Ok(report)
}

/// Steps 1 to 4 of a run, after the app started: first frame, window,
/// presses, exit. Errors leave the app to the caller (killed there).
#[cfg(not(windows))]
fn drive(
    cfg: &DriverConfig,
    display: &str,
    pid: u32,
    started: Instant,
    app: &mut Reaper,
    stderr_now: &dyn Fn() -> String,
) -> Result<Driven, String> {
    // 1. The first presented frame (polled from stderr, bounded from the
    // spawn). The app's run start is the first poll that sees its marker.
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

    // 2. The window: pointer over it, keyboard focus on it.
    let pid_s = pid.to_string();
    let mut window = None;
    let search_deadline = Instant::now() + Duration::from_secs(10);
    while window.is_none() && Instant::now() < search_deadline {
        if let Ok(out) = xdotool(display, &["search", "--pid", &pid_s]) {
            window = out
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .map(str::to_owned);
        }
        if window.is_none() {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    let window = window.ok_or("no X window found for pin_app (window focus)")?;
    for args in [
        &["mousemove", "--window", &window, "200", "200"][..],
        &["windowraise", &window],
        &["windowfocus", &window],
    ] {
        xdotool(display, args).map_err(|e| format!("window focus: {e}"))?;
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
    let send = |verb: &str, k: Key| xdotool(display, &[verb, k.keycode()]).map(drop);
    // Whatever happens in the plan (done, an error), every key that may be
    // down is released before `drive` returns (the fallback for failed
    // key-ups; `run_plan` never cuts a hold itself, REQ-LAT-001 / KP-094).
    let press_end_rel = Duration::from_micros(span.as_micros() as u64);
    let report = run_plan(
        &plan,
        press_end_rel,
        &mut held,
        &mut || plan_start.elapsed(),
        &mut std::thread::sleep,
        &mut |step| match step {
            Step::Down(k) => send("keydown", k),
            Step::Up(k) => send("keyup", k),
            Step::Shot(name) => {
                let p = cfg.out_dir.join(name);
                match screenshot(display, &p) {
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
        |k, t| xdotool_within(display, &["keyup", k.keycode()], t).map(drop),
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

/// Longest wait for the app's stderr to reach its end after the app was
/// reaped (a process the app started may still hold the pipe).
pub const STDERR_DRAIN_TIMEOUT: Duration = HELPER_TIMEOUT;

/// Waits until `finished()` or `now()` (a monotonic time since a fixed
/// start) reaches `limit`, calling `pause` between polls. Returns whether it
/// finished (a seam so the bounded stderr drain runs under a controlled
/// clock in the headless tests, PROCESS.md R6).
pub fn wait_until(
    finished: &mut dyn FnMut() -> bool,
    limit: Duration,
    now: &mut dyn FnMut() -> Duration,
    pause: &mut dyn FnMut(),
) -> bool {
    loop {
        if finished() {
            return true;
        }
        if now() >= limit {
            return false;
        }
        pause();
    }
}

/// Reads `r` line by line into `log` on a thread (each line ends `\n`);
/// lines starting `pin_app: render on` are also echoed to stderr. Lines are
/// read as bytes and decoded lossily (a non-UTF-8 line from a launcher or a
/// native dependency never stops the capture); a trailing `\n` and a
/// preceding `\r` are stripped. EOF ends the capture silently; a read error
/// appends one `windowed: stderr read failed: <error>` line and ends it.
pub fn capture_lines(
    r: impl Read + Send + 'static,
    log: Arc<Mutex<String>>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut reader = BufReader::new(r);
        let mut buf = Vec::new();
        loop {
            buf.clear();
            let res = reader.read_until(b'\n', &mut buf);
            let eof = matches!(res, Ok(0));
            if !eof && !buf.is_empty() {
                if buf.last() == Some(&b'\n') {
                    buf.pop();
                    if buf.last() == Some(&b'\r') {
                        buf.pop();
                    }
                }
                let line = String::from_utf8_lossy(&buf);
                if line.starts_with("pin_app: render on") {
                    eprintln!("windowed: {line}");
                }
                let mut l = log
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                l.push_str(&line);
                l.push('\n');
            }
            match res {
                Ok(0) => return,
                Ok(_) => {}
                Err(e) => {
                    let mut l = log
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    l.push_str(&format!("windowed: stderr read failed: {e}\n"));
                    return;
                }
            }
        }
    })
}

/// Waits for one plan step planned `at` after the plan start, shifted by
/// `slip` (the delay accumulated so far). `now` is the time since the plan
/// start and `sleep` waits for a duration. A step that is already late grows
/// `slip` by its lateness; a step that waits grows `slip` by how late the
/// wait returned (an oversleep). Exactly one of the two per step, so every
/// later step, a key release included, keeps its planned distance from the
/// step before it.
pub fn schedule_step(
    at: Duration,
    slip: &mut Duration,
    now: &mut dyn FnMut() -> Duration,
    sleep: &mut dyn FnMut(Duration),
) {
    let due = at + *slip;
    let t = now();
    if t < due {
        sleep(due - t);
        *slip += now().saturating_sub(due);
    } else {
        *slip += t - due;
    }
}

/// The note added to the captured stderr when the drain timed out.
pub fn drain_timeout_note(limit: Duration) -> String {
    format!(
        "windowed: stderr drain timed out after {} s (a process still holds the app's stderr; \
         the log ends here)\n",
        limit.as_secs()
    )
}

/// Waits at most `limit` for the capture thread `reader` to reach the end
/// of the stream. On time it is joined and the complete log is returned
/// with `true`. Otherwise the reader is left detached and the result is
/// `false` with a snapshot of `log` taken under its lock (every line
/// captured so far) with [`drain_timeout_note`] appended to the copy, so
/// a line the detached reader appends later is not in it.
pub fn finish_capture(
    reader: std::thread::JoinHandle<()>,
    log: &Mutex<String>,
    limit: Duration,
    now: &mut dyn FnMut() -> Duration,
    pause: &mut dyn FnMut(),
) -> (bool, String) {
    let snapshot = || {
        log.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    };
    if wait_until(&mut || reader.is_finished(), limit, now, pause) {
        let _ = reader.join();
        return (true, snapshot());
    }
    let mut text = snapshot();
    text.push_str(&drain_timeout_note(limit));
    (false, text)
}

/// Which X display the run uses, resolved once from `DISPLAY` and used for
/// both the preflight's tool check and the launch.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DisplayChoice {
    /// `DISPLAY` names a server: used as is (Xvfb is not needed).
    Existing(String),
    /// `DISPLAY` is unset or empty: the driver starts its own Xvfb.
    StartXvfb,
}

impl DisplayChoice {
    /// The choice for the value of `DISPLAY` (`None` when unset).
    pub fn from_env(display: Option<&str>) -> Self {
        match display {
            Some(d) if !d.is_empty() => Self::Existing(d.to_owned()),
            _ => Self::StartXvfb,
        }
    }

    /// The external tools the run needs with this choice: xdotool, xwd,
    /// convert and nice always; Xvfb only when the driver starts it.
    pub fn required_tools(&self) -> &'static [&'static str] {
        match self {
            Self::Existing(_) => &["xdotool", "xwd", "convert", "nice"],
            Self::StartXvfb => &["Xvfb", "xdotool", "xwd", "convert", "nice"],
        }
    }
}

/// The first of `display`'s [required tools](DisplayChoice::required_tools)
/// that `have` does not find, or `None` when all are there.
pub fn missing_tool(display: &DisplayChoice, have: &dyn Fn(&str) -> bool) -> Option<&'static str> {
    display.required_tools().iter().copied().find(|t| !have(t))
}

/// The run-relative deadlines of one run, as offsets from the app's spawn:
/// the app's run (its `--run-ms` clock) starts `run_start` after the spawn
/// ([`RUN_START_MARKER`]); presses stop [`PRESS_END_MARGIN`] before the
/// run's end and a still-running app is killed [`EXIT_MARGIN`] after it.
/// The readiness timeout ([`FIRST_FRAME_TIMEOUT`]) stays spawn-relative.
/// Pure arithmetic on injected times (PROCESS.md R6).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct RunDeadlines {
    /// No press starts after this (from the spawn).
    pub press_end: Duration,
    /// The app is killed as hung after this (from the spawn).
    pub exit_deadline: Duration,
}

impl RunDeadlines {
    /// The deadlines of a run of `run_ms` that started `run_start` after
    /// the spawn (saturating: a run shorter than the margin has no press
    /// time).
    pub fn new(run_start: Duration, run_ms: u64) -> Self {
        let run_end = run_start.saturating_add(Duration::from_millis(run_ms));
        Self {
            press_end: run_end.saturating_sub(PRESS_END_MARGIN),
            exit_deadline: run_end.saturating_add(EXIT_MARGIN),
        }
    }

    /// The time left for presses at `now` (from the spawn); zero once the
    /// press cutoff has passed.
    pub fn press_span(&self, now: Duration) -> Duration {
        self.press_end.saturating_sub(now)
    }

    /// Whether an app still running at `now` (from the spawn) is past its
    /// exit grace.
    pub fn exit_overdue(&self, now: Duration) -> bool {
        now > self.exit_deadline
    }
}

/// The run's preflight: creates `cfg.out_dir`, removes the previous run's
/// artifacts ([`ARTIFACTS`], `frame_*.png`), then checks the tools (`have`;
/// Xvfb only when `display` says the driver will start it,
/// [`missing_tool`]), the app binary and the grey-box bundle. An artifact that cannot be
/// removed (an absent one is fine) stops the preflight before the checks,
/// naming its path. A failed cleanup or check writes a fresh `summary.txt`
/// ([`write_failure_summary`]), so a stale summary of an earlier run never
/// survives a run that could not start; a failure to write it is appended
/// to the error.
///
/// # Errors
/// The artifact directory cannot be created, an old artifact cannot be
/// removed, or a check failed.
pub fn preflight(
    cfg: &DriverConfig,
    display: &DisplayChoice,
    have: &dyn Fn(&str) -> bool,
) -> Result<(), String> {
    std::fs::create_dir_all(&cfg.out_dir).map_err(|e| format!("{}: {e}", cfg.out_dir.display()))?;
    clean_artifacts(&cfg.out_dir).map_err(|what| write_failure_summary(cfg, &what, ""))?;
    let check = || -> Result<(), String> {
        if let Some(tool) = missing_tool(display, have) {
            return Err(format!(
                "{tool} not found (apt-get install xvfb xdotool x11-apps imagemagick)"
            ));
        }
        let app = resolve_app(&cfg.app);
        if !app.is_file() {
            return Err(format!("no app binary at {}", app.display()));
        }
        if !cfg.bundle.join("table.toml").is_file() {
            return Err(format!(
                "no grey-box bundle at {} (run tables/greybox/build.sh {})",
                cfg.bundle.display(),
                cfg.bundle.display()
            ));
        }
        Ok(())
    };
    check().map_err(|what| write_failure_summary(cfg, &what, ""))
}

/// Writes the failure `summary.txt` ([`failure_summary`] of `what` and
/// `stderr`) into `cfg.out_dir` and returns the error text to report: `what`
/// unchanged when the summary was written; otherwise `what` (first) followed
/// by a line `writing <summary path>: <io error>`, so the operator learns
/// why the summary is missing. Used by every failure path of the driver.
pub fn write_failure_summary(cfg: &DriverConfig, what: &str, stderr: &str) -> String {
    let path = cfg.out_dir.join("summary.txt");
    match std::fs::write(&path, failure_summary(what, stderr)) {
        Ok(()) => what.to_owned(),
        Err(e) => format!("{what}\nwriting {}: {e}", path.display()),
    }
}

/// Records a failure after the preflight but before the app ran (Xvfb or the
/// app did not start, or the bounded-runner self-check failed): writes the
/// failure `summary.txt` (`verdict: FAIL (windowed driver: <what>)`) through
/// [`write_failure_summary`] and returns its text (`what`, plus the write
/// error if the summary could not be written). No app stderr log is
/// written, as the app never started.
pub fn startup_failed(cfg: &DriverConfig, what: &str) -> String {
    write_failure_summary(cfg, what, "")
}

/// The run's start: [`preflight`] (the previous run's artifacts are removed
/// first), then `self_check` (the real run passes
/// [`self_check_bounded_runner`]); a failed self-check is recorded with
/// [`startup_failed`], so a stale `verdict: PASS` never survives it.
///
/// # Errors
/// The preflight failed, or `self_check` did
/// (`bounded-runner self-check: <error>`).
pub fn prepare(
    cfg: &DriverConfig,
    display: &DisplayChoice,
    have: &dyn Fn(&str) -> bool,
    self_check: &dyn Fn() -> Result<(), String>,
) -> Result<(), String> {
    preflight(cfg, display, have)?;
    self_check().map_err(|e| startup_failed(cfg, &format!("bounded-runner self-check: {e}")))
}

/// Starts the app under `display`, writing its trace to `trace_path`, with
/// stderr piped. The executable is [`resolve_app`] of `cfg.app`, the path
/// [`preflight`] checked.
///
/// # Errors
/// `starting <app>: <io error>` (the resolved path) when the process cannot
/// be spawned.
pub fn spawn_app(
    cfg: &DriverConfig,
    display: &str,
    trace_path: &Path,
) -> Result<std::process::Child, String> {
    let app = resolve_app(&cfg.app);
    Command::new(&app)
        .arg("--table")
        .arg(&cfg.bundle)
        .arg("--latency-trace")
        .arg(trace_path)
        .args(["--run-ms", &cfg.run_ms.to_string()])
        .env("DISPLAY", display)
        .env("LP_NUM_THREADS", &cfg.lp_num_threads)
        .env("WGPU_BACKEND", "vulkan")
        .env(FORCE_FALLBACK_ENV, "1")
        .env("SDL_VIDEODRIVER", "x11")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("starting {}: {e}", app.display()))
}

/// Combines the drive result with the result of writing the stderr log to
/// `log_path`. A write failure is never dropped: with a successful drive it
/// is the failure (`writing <path>: <error>`); with a failed drive the drive
/// failure stays first (primary) and the write failure follows on its own
/// line.
///
/// # Errors
/// The drive failed, or the log could not be written.
pub fn with_log_write<T>(
    driven: Result<T, String>,
    log_write: std::io::Result<()>,
    log_path: &Path,
) -> Result<T, String> {
    let log_err = log_write
        .err()
        .map(|e| format!("writing {}: {e}", log_path.display()));
    match (driven, log_err) {
        (Ok(d), None) => Ok(d),
        (Ok(_), Some(l)) => Err(l),
        (Err(d), None) => Err(d),
        (Err(d), Some(l)) => Err(format!("{d}\n{l}")),
    }
}

/// Runs the app once (see the module docs).
///
/// # Errors
/// A missing tool, bundle or binary, no first frame, no window, a failed
/// key injection, an app that did not exit in time (killed), or too few
/// screenshots. The run starts with [`prepare`] (the preflight, then the
/// bounded-runner self-check). Every error has written a failure
/// `summary.txt` (the preflight's after removing the previous run's
/// artifacts, or [`startup_failed`] when the self-check failed or Xvfb or
/// the app did not start), or carries a `writing <summary path>: <io
/// error>` line after the failure when it could not; every error after
/// the app started has also written `pin_app_stderr.log` and carries the
/// stderr tail. A failure to write `pin_app_stderr.log` is itself an error
/// naming the path ([`with_log_write`]; after a failed drive it follows the
/// drive failure).
#[cfg(not(windows))]
pub fn run(cfg: &DriverConfig) -> Result<RunOutput, String> {
    // One display choice for the preflight and the launch.
    let choice = DisplayChoice::from_env(std::env::var("DISPLAY").ok().as_deref());
    prepare(cfg, &choice, &have, &self_check_bounded_runner)?;
    let (display, _xvfb) = match choice {
        DisplayChoice::Existing(d) => (d, Reaper(None)),
        DisplayChoice::StartXvfb => start_xvfb().map_err(|e| startup_failed(cfg, &e))?,
    };
    eprintln!(
        "windowed: display {display}, LP_NUM_THREADS={}, app {}, run {} ms",
        cfg.lp_num_threads,
        resolve_app(&cfg.app).display(),
        cfg.run_ms
    );
    let trace_path = cfg.trace_path();
    let started = Instant::now();
    let mut child = spawn_app(cfg, &display, &trace_path).map_err(|e| startup_failed(cfg, &e))?;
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
    let driven = drive(cfg, &display, pid, started, &mut app, &stderr_now);
    // Every path: the app is gone (killed if still running), the stderr
    // capture is complete or bounded (a process the app started may hold
    // the pipe open: after STDERR_DRAIN_TIMEOUT the reader is left
    // detached and the log keeps what it captured, with a note), and the
    // log is written fresh.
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
        // The drive failure first, then a failure to write the summary.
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

#[cfg(test)]
mod run_plan_tests {
    //! REQ-LAT-001 / KP-094: `run_plan` never cuts a hold.
    use super::*;
    use std::cell::{Cell, RefCell};

    type Log = Vec<(Step, Duration)>;

    /// Runs `run_plan` on a fake clock; `slip_at` adds `.1` of extra time
    /// after the exec count reaches `.0`.
    fn run(
        plan: &[Action],
        end: Duration,
        slip_at: Option<(usize, Duration)>,
        fail_up: bool,
    ) -> (Result<PlanReport, String>, Log, [bool; 2]) {
        let clock = Cell::new(Duration::ZERO);
        let log = RefCell::new(Log::new());
        let mut held = [false; 2];
        let mut slipped = false;
        let r = run_plan(
            plan,
            end,
            &mut held,
            &mut || clock.get(),
            &mut |d| clock.set(clock.get() + d),
            &mut |s| {
                // Stamp first, then the step runs slow (a slow xdotool call).
                let stamp = clock.get();
                log.borrow_mut().push((s, stamp));
                if let Some((n, d)) = slip_at
                    && !slipped
                    && log.borrow().len() >= n
                {
                    slipped = true;
                    clock.set(clock.get() + d);
                }
                if fail_up && matches!(s, Step::Up(_)) {
                    return Err("boom".into());
                }
                Ok(())
            },
        );
        (r, log.into_inner(), held)
    }

    fn holds(log: &Log) -> Vec<Duration> {
        let mut out = Vec::new();
        for (i, (s, t)) in log.iter().enumerate() {
            if let Step::Down(k) = s {
                let up = log[i + 1..]
                    .iter()
                    .find(|(x, _)| *x == Step::Up(*k))
                    .expect("every injected down has its up");
                out.push(up.1 - *t);
            }
        }
        out
    }

    #[test]
    fn kp094_impl_regression_slip_never_cuts_a_hold() {
        // REQ-LAT-001 / KP-094: run 45547490365.
        let span = 55_669_000u64;
        let plan = press_plan(DEFAULT_SEED, span, 125);
        let min = Duration::from_micros(base_hold_us(125));
        for before in [
            plan.len() - 12,
            plan.len() - 8,
            plan.len() - 5,
            plan.len() - 3,
        ] {
            let (r, log, held) = run(
                &plan,
                Duration::from_micros(span),
                Some((before, Duration::from_millis(600))),
                false,
            );
            let r = r.unwrap();
            assert_eq!(r.injected + r.skipped, r.planned);
            assert_eq!(held, [false, false]);
            assert!(holds(&log).iter().all(|h| *h >= min), "{:?}", holds(&log));
        }
    }

    #[test]
    fn kp094_impl_no_slip_skips_only_what_cannot_fit() {
        // REQ-LAT-001 / KP-094.
        let span = 55_669_000u64;
        let plan = press_plan(DEFAULT_SEED, span, 125);
        let (r, log, held) = run(&plan, Duration::from_micros(span), None, false);
        let r = r.unwrap();
        assert_eq!(r.planned, planned_presses(&plan));
        assert_eq!(r.skipped, 0, "every planned hold ends inside the span");
        assert_eq!(held, [false, false]);
        assert_eq!(holds(&log).len(), r.injected);
        // A shorter press end skips the tail but still balances.
        let (r, _, held) = run(&plan, Duration::from_micros(span / 2), None, false);
        let r = r.unwrap();
        assert!(r.skipped > 0);
        assert_eq!(r.injected + r.skipped, r.planned);
        assert_eq!(held, [false, false]);
    }

    #[test]
    fn kp094_impl_unfit_down_skips_its_up_and_inner_shot() {
        // REQ-LAT-001 / KP-094.
        let a = |at_us, step| Action { at_us, step };
        let plan = [
            a(0, Step::Down(Key::Left)),
            a(100_000, Step::Up(Key::Left)),
            a(200_000, Step::Down(Key::Right)),
            a(500_000, Step::Shot("solo.png")),
            a(500_001, Step::Up(Key::Right)),
            a(600_000, Step::Shot("rest.png")),
        ];
        let (r, log, held) = run(&plan, Duration::from_micros(300_000), None, false);
        let r = r.unwrap();
        assert_eq!((r.injected, r.planned, r.skipped), (1, 2, 1));
        let steps: Vec<Step> = log.iter().map(|(s, _)| *s).collect();
        assert_eq!(
            steps,
            [
                Step::Down(Key::Left),
                Step::Up(Key::Left),
                Step::Shot("rest.png")
            ]
        );
        assert_eq!(held, [false, false]);
    }

    #[test]
    fn kp094_impl_up_error_is_reported_and_key_stays_held() {
        // REQ-LAT-001 / KP-094.
        let plan = press_plan(DEFAULT_SEED, 55_669_000, 125);
        let (r, _, held) = run(&plan, Duration::from_secs(60), None, true);
        let e = r.unwrap_err();
        assert!(e.starts_with("key injection: "), "{e}");
        assert!(held[0] || held[1]);
    }

    #[test]
    fn kp094_impl_press_summary_text() {
        // REQ-LAT-001 / KP-094.
        let r = PlanReport {
            injected: 163,
            planned: 164,
            skipped: 1,
            injected_keys: [82, 81],
        };
        assert_eq!(
            press_summary(&r),
            "windowed: injected 163 of 164 planned presses (1 skipped)"
        );
    }
}
