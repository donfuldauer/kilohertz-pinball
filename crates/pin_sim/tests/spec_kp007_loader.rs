//! KP-007 (#87) independent spec tests, REQ-FEEL-001 (SPEC §7.4a, CR-014):
//! the loader passes a table's resolved coil constants to the flipper set.
//!
//! The grey-box bundle (`tables/greybox/build.sh`, or `GREYBOX_BUNDLE` when
//! set) is loaded through the public `Simulation` API, unchanged and in
//! copies whose `table.toml` gains a `[physics]` section overriding
//! `flipper_coil_rise_ms` / `flipper_coil_fall_ms`.
//!
//! Stroke time: the left flipper button (`[cabinet_switches] left_flipper`)
//! is forced closed before tick 1 with the flipper at rest; the stroke is
//! the 1-based index of the first tick at whose end the `lower_left_eos`
//! switch reads open (`Simulation::switch_closed`, the published switch
//! state).
//!
//! Black-box: written from the #87 brief and the public rustdoc only.
//! Simulated time only (R6); no wall clock.

use pin_core::PhysicsDefaults;
use pin_sim::{SimConfig, Simulation};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

const BUTTON: &str = "left_flipper";
const EOS: &str = "lower_left_eos";
const FLIPPER: &str = "lower_left";
const STROKE_LIMIT: u64 = 300;

/// Runs `f` on a thread with a big stack (scripts and the solver).
fn on_big_stack<R: Send + 'static>(f: impl FnOnce() -> R + Send + 'static) -> R {
    std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(f)
        .expect("spawn")
        .join()
        .unwrap_or_else(|e| std::panic::resume_unwind(e))
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).expect("create dir");
    for entry in std::fs::read_dir(from).expect("read dir") {
        let entry = entry.expect("dir entry");
        let target = to.join(entry.file_name());
        if entry.file_type().expect("file type").is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), &target).expect("copy file");
        }
    }
}

/// Runs `tables/greybox/build.sh <out>` with the cargo running this test
/// first on `PATH`.
fn build_greybox(out: &Path) {
    let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/greybox/build.sh");
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| env!("CARGO").into());
    let mut path = Vec::new();
    if let Some(dir) = Path::new(&cargo).parent() {
        path.push(dir.to_path_buf());
    }
    if let Some(p) = std::env::var_os("PATH") {
        path.extend(std::env::split_paths(&p));
    }
    let status = std::process::Command::new("sh")
        .arg(&script)
        .arg(out)
        .env("PATH", std::env::join_paths(path).expect("PATH"))
        .status()
        .expect("run tables/greybox/build.sh");
    assert!(status.success(), "tables/greybox/build.sh failed: {status}");
}

/// Scratch root of this test binary (under `CARGO_TARGET_TMPDIR`).
fn scratch() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
            .join(format!("spec_kp007_loader_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).expect("scratch dir");
        d
    })
}

/// The unchanged grey-box bundle.
fn greybox() -> &'static PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| {
        if let Some(p) = std::env::var_os("GREYBOX_BUNDLE") {
            return PathBuf::from(p);
        }
        let out = scratch().join("greybox");
        build_greybox(&out);
        out
    })
}

/// A copy of the grey box whose `table.toml` `[physics]` section holds
/// `lines` (added to an existing section, or appended as a new one).
fn variant(tag: &str, lines: &str) -> PathBuf {
    let dir = scratch().join(tag);
    let _ = std::fs::remove_dir_all(&dir);
    copy_dir(greybox(), &dir);
    let toml = dir.join("table.toml");
    let text = std::fs::read_to_string(&toml).expect("table.toml");
    let headers = text
        .lines()
        .filter(|l| l.trim_start().starts_with("[physics]"))
        .count();
    let new = match headers {
        0 => format!("{text}\n[physics]\n{lines}\n"),
        1 => text.replacen("[physics]", &format!("[physics]\n{lines}\n#"), 1),
        n => panic!("{n} [physics] headers"),
    };
    std::fs::write(&toml, new).expect("write table.toml");
    dir
}

fn load(bundle: &Path) -> Simulation {
    Simulation::load(bundle, SimConfig::default())
        .unwrap_or_else(|e| panic!("load {}: {e:?}", bundle.display()))
}

/// What one loaded bundle shows.
#[derive(Clone, Debug, PartialEq)]
struct Measure {
    /// Stroke time, ms (ticks).
    stroke: Option<u64>,
    /// `coil_rise_s`, `coil_fall_s` of the loaded flipper set, as bits.
    tuning_bits: (u32, u32),
    /// Per tick of the stroke: the exact bits of the published left
    /// flipper's (relative angle, ω).
    trace: Vec<(u32, u32)>,
    /// `state_hash` after 2,000 ticks of the scripted session.
    session_hash: u64,
}

/// (stroke ms, tuning bits, per-tick (angle, ω) bits).
type StrokeRun = (Option<u64>, (u32, u32), Vec<(u32, u32)>);

/// Stroke of the left flipper from rest (button closed before tick 1).
fn stroke(bundle: &Path) -> StrokeRun {
    let mut s = load(bundle);
    let t = *s.flipper_set().tuning();
    let bits = (t.coil_rise_s.to_bits(), t.coil_fall_s.to_bits());
    assert_eq!(s.switch_closed(EOS), Some(true), "EOS closed at rest");
    let (a0, w0) = s.flipper(FLIPPER).expect("lower_left flipper");
    assert!(
        a0 == 0.0 && w0 == 0.0,
        "flipper at rest: {a0} rad, {w0} rad/s"
    );
    s.set_switch(BUTTON, true).expect("left_flipper switch");
    let mut found = None;
    let mut trace = Vec::new();
    for k in 1..=STROKE_LIMIT {
        s.advance(1);
        let (a, w) = s.flipper(FLIPPER).expect("flipper");
        trace.push((a.to_bits(), w.to_bits()));
        if found.is_none() && s.switch_closed(EOS) == Some(false) {
            found = Some(k);
        }
    }
    (found, bits, trace)
}

/// The scripted 2,000-tick session: start pressed ticks 1–5, left flipper
/// ticks 100–399, right flipper 500–699, left again 1,000–1,099, both
/// 1,500–1,599. Returns `state_hash` after tick 2,000.
fn session(bundle: &Path) -> u64 {
    let mut s = load(bundle);
    let schedule: [(u64, &str, bool); 10] = [
        (0, "start", true),
        (5, "start", false),
        (99, "left_flipper", true),
        (399, "left_flipper", false),
        (499, "right_flipper", true),
        (699, "right_flipper", false),
        (999, "left_flipper", true),
        (1099, "left_flipper", false),
        (1499, "left_flipper", true),
        (1499, "right_flipper", true),
    ];
    let mut next = 0;
    for tick in 0..2000u64 {
        while next < schedule.len() && schedule[next].0 == tick {
            let (_, name, closed) = schedule[next];
            if closed {
                s.set_switch(name, true).expect("switch");
            } else {
                s.release_switch(name).expect("switch");
            }
            next += 1;
        }
        if tick == 1599 {
            s.release_switch("left_flipper").expect("switch");
            s.release_switch("right_flipper").expect("switch");
        }
        s.advance(1);
    }
    assert_eq!(s.tick(), 2000);
    s.state_hash()
}

fn measure(bundle: PathBuf) -> Measure {
    on_big_stack(move || {
        let (stroke, tuning_bits, trace) = stroke(&bundle);
        let session_hash = session(&bundle);
        Measure {
            stroke,
            tuning_bits,
            trace,
            session_hash,
        }
    })
}

/// The measurements of every bundle, taken twice (determinism).
struct All {
    base: [Measure; 2],
    rise40: [Measure; 2],
    rise4: [Measure; 2],
    explicit: [Measure; 2],
}

fn all() -> &'static All {
    static ALL: OnceLock<All> = OnceLock::new();
    ALL.get_or_init(|| {
        let base = greybox().clone();
        let rise40 = variant("rise40", "flipper_coil_rise_ms = 40.0");
        let rise4 = variant("rise4", "flipper_coil_rise_ms = 4.0");
        let explicit = variant(
            "explicit",
            "flipper_coil_rise_ms = 10.2\nflipper_coil_fall_ms = 2.0",
        );
        let two = |p: &PathBuf| [measure(p.clone()), measure(p.clone())];
        All {
            base: two(&base),
            rise40: two(&rise40),
            rise4: two(&rise4),
            explicit: two(&explicit),
        }
    })
}

/// REQ-FEEL-001 (a): the unchanged grey box strokes its left flipper from
/// rest to EOS within the Appendix C window (20–35 ms).
#[test]
fn req_feel_001_greybox_stroke_inside_window() {
    let w = PhysicsDefaults::builtin()
        .feel_windows
        .flipper_stroke_time_ms;
    assert_eq!((w.min, w.max), (20.0, 35.0), "Appendix C stroke window");
    let m = &all().base[0];
    let t = m.stroke.expect("EOS opens");
    println!("REQ-FEEL-001 grey-box stroke: {t} ms (EOS switch)");
    assert!((20..=35).contains(&t), "stroke {t} ms outside 20–35 ms");
    let shipped = PhysicsDefaults::builtin().resolve(None);
    assert_eq!(
        m.tuning_bits,
        (
            (shipped.flipper_coil_rise_ms / 1000.0).to_bits(),
            (shipped.flipper_coil_fall_ms / 1000.0).to_bits()
        ),
        "loaded tuning is the shipped coil (ms / 1000)"
    );
}

/// REQ-FEEL-001 (b): a `[physics]` `flipper_coil_rise_ms = 40` copy strokes
/// strictly slower than the unchanged bundle, a `= 4` copy no slower than
/// it and strictly faster than the 40 ms copy: the loader passes the
/// table's resolved tunables into the flipper set.
#[test]
fn req_feel_001_greybox_coil_override_reaches_flipper() {
    let a = &all();
    let base = a.base[0].stroke.expect("base stroke");
    let slow = a.rise40[0].stroke.expect("40 ms stroke");
    let fast = a.rise4[0].stroke.expect("4 ms stroke");
    println!(
        "REQ-FEEL-001 grey-box stroke: rise 4 → {fast} ms, base → {base} ms, rise 40 → {slow} ms"
    );
    assert!(slow > base, "rise 40: {slow} ms not longer than {base} ms");
    assert!(fast <= base, "rise 4: {fast} ms longer than {base} ms");
    assert!(
        fast < slow,
        "rise 4: {fast} ms not shorter than rise 40 {slow} ms"
    );
    assert_ne!(a.rise40[0].tuning_bits, a.base[0].tuning_bits);
    assert_ne!(a.rise4[0].tuning_bits, a.base[0].tuning_bits);
    assert_eq!(
        a.rise40[0].tuning_bits.1, a.base[0].tuning_bits.1,
        "fall unchanged"
    );
}

/// REQ-FEEL-001 (c): writing the shipped coil values explicitly
/// (`flipper_coil_rise_ms = 10.2`, `flipper_coil_fall_ms = 2`) behaves
/// bit-identically to the unchanged bundle: same stroke, same stroke
/// trace, same `state_hash` after the scripted 2,000 ticks.
#[test]
fn req_feel_001_greybox_explicit_shipped_coil_is_identical() {
    let a = &all();
    let (b, e) = (&a.base[0], &a.explicit[0]);
    println!(
        "REQ-FEEL-001 grey-box explicit 10.2/2: stroke {:?} vs {:?}, hash {:#018x} vs {:#018x}",
        e.stroke, b.stroke, e.session_hash, b.session_hash
    );
    assert_eq!(e.stroke, b.stroke, "stroke");
    assert_eq!(e.tuning_bits, b.tuning_bits, "tuning");
    assert_eq!(e.trace, b.trace, "stroke trace");
    assert_eq!(
        e.session_hash, b.session_hash,
        "state_hash after 2,000 ticks"
    );
}

/// REQ-FEEL-001 (d, R3): every measurement of (a)–(c) repeats
/// bit-identically on a second load and run.
#[test]
fn req_feel_001_greybox_measurements_are_deterministic() {
    let a = &all();
    for (name, m) in [
        ("base", &a.base),
        ("rise40", &a.rise40),
        ("rise4", &a.rise4),
        ("explicit", &a.explicit),
    ] {
        assert_eq!(m[0], m[1], "{name}: second run differs");
    }
}
