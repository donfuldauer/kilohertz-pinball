//! #535 KP-238 (Frame pacing): Independent Tester windowed acceptance tests
//! (brief requirements 7 and 8, INTERFACE 5 and 6), written from the brief
//! alone. Each test starts the release `pin_app` under its own Xvfb on
//! lavapipe (`WGPU_BACKEND=vulkan PIN_FORCE_FALLBACK_ADAPTER=1
//! SDL_VIDEODRIVER=x11`) with a scratch `--config`, never the user's.
//!
//! `#[ignore]`d by the repository's pattern for windowed tests (they need
//! Xvfb, xdotool, xwd, ImageMagick, a release build and wall time); run with
//!
//! ```text
//! PIN_APP_BIN=$CARGO_TARGET_DIR/release/pin_app KP_GREYBOX_BUNDLE=target/greybox \
//!   cargo test --release -p pin_app --test spec_pacing_windowed -- --ignored --test-threads=1 --nocapture
//! ```
//!
//! Lines starting `spec_pacing:` on stdout are the measured numbers; lines
//! starting `UNTESTABLE:` name a case this environment cannot measure (the
//! brief's lavapipe frame-cost decision), never a weakened bound.

mod spec_pacing_support;

use pin_app::ui::AppConfig;
use spec_pacing_support::{
    Capture, FIRST_FRAME_MARKER, KEY_LEFT, KEY_RIGHT, Pacing, RUN_START_MARKER, RunOutput, RunSpec,
    Shutdown, backdrop_mean, bright_pixels, out_dir, parse_pacing, parse_shutdown, parse_trace,
    quantile, run_app, screenshot, text_bbox, top_right_region, xdotool,
};
use std::time::Duration;

/// The FPS runs' length (brief: `--run-ms` 12000).
const FPS_RUN_MS: u64 = 12_000;
/// The real-time ratio runs' length (brief: `--run-ms` 15000).
const RATIO_RUN_MS: u64 = 15_000;
/// The small screen of the cheapest scene (brief decision 7).
const SMALL: (u32, u32) = (480, 360);
/// The FPS bound: within 2 % of the limit.
const FPS_TOLERANCE: f64 = 0.02;

/// A `config.toml`: pause on focus loss off (window focus under Xvfb must
/// not pause the run), the cheapest quality, and the pacing settings.
fn config(vsync: &str, limit: u32, show_fps: bool) -> String {
    let text = format!(
        "render_quality = \"low\"\n\n[game]\npause_on_focus_loss = false\npause_on_menu = false\n\n\
         [display_pacing]\nvsync = \"{vsync}\"\nframe_limit_hz = {limit}\nshow_fps = {show_fps}\n"
    );
    let l = AppConfig::from_toml_str(&text);
    assert!(
        l.warnings.is_empty(),
        "the test config must load cleanly: {:?}\n{text}",
        l.warnings
    );
    assert_eq!(l.config.display_pacing.frame_limit_hz, limit);
    assert_eq!(l.config.display_pacing.show_fps, show_fps);
    text
}

fn run(spec: &RunSpec) -> RunOutput {
    let out = run_app(spec, &mut |_| Ok(())).unwrap_or_else(|e| panic!("{e}"));
    assert!(
        out.success,
        "{}: pin_app failed\n{}",
        spec.name,
        spec_pacing_support::tail(&out.stderr, 40)
    );
    out
}

fn pacing(name: &str, out: &RunOutput) -> Pacing {
    parse_pacing(&out.stderr).unwrap_or_else(|e| {
        panic!(
            "{name}: {e}\n{}",
            spec_pacing_support::tail(&out.stderr, 40)
        )
    })
}

fn shutdown(name: &str, out: &RunOutput) -> Shutdown {
    parse_shutdown(&out.stderr).unwrap_or_else(|e| {
        panic!(
            "{name}: {e}\n{}",
            spec_pacing_support::tail(&out.stderr, 40)
        )
    })
}

/// INTERFACE 5: the pacing line's own consistency (fps = presented * 1000
/// / window_ms, two decimals) and the one-frame queue (requirement 7).
fn check_line(name: &str, p: &Pacing, limit: u32, run_ms: u64) {
    assert_eq!(
        p.frame_latency, 1,
        "{name}: frame_latency (one frame queued): {p:?}"
    );
    let want_limit = (limit != 0).then_some(limit);
    assert_eq!(p.limit_hz, want_limit, "{name}: limit_hz: {p:?}");
    assert!(
        p.window_ms > 0 && p.presented > 0,
        "{name}: empty window: {p:?}"
    );
    let fps = p.presented as f64 * 1000.0 / p.window_ms as f64;
    assert!(
        (fps - p.fps).abs() <= 0.006,
        "{name}: fps {} is not presented * 1000 / window_ms = {fps}",
        p.fps
    );
    // The window starts at the first frame at or after 1 s of warm-up and
    // ends at the last presented frame, so it is shorter than the run.
    assert!(
        p.window_ms < run_ms,
        "{name}: window {p:?} of a {run_ms} ms run"
    );
}

fn fps_spec(name: &str, vsync: &str, limit: u32) -> RunSpec {
    let mut s = RunSpec::new(name, &config(vsync, limit, false));
    s.run_ms = FPS_RUN_MS;
    s.screen = SMALL;
    s
}

/// Requirement 8: FPS accuracy under the 30, 60 and 120 limits with `vsync`
/// in the cheapest scene (debug view, small window), after measuring the
/// unlimited rate. Returns the present mode of the unlimited run.
fn fps_accuracy(vsync: &str) -> String {
    let name = format!("fps_{vsync}_unlimited");
    let out = run(&fps_spec(&name, vsync, 0));
    let unlimited = pacing(&name, &out);
    check_line(&name, &unlimited, 0, FPS_RUN_MS);
    println!(
        "spec_pacing: vsync={vsync} unlimited: {:.2} fps ({} presented in {} ms, mode {})",
        unlimited.fps, unlimited.presented, unlimited.window_ms, unlimited.present_mode
    );
    if vsync == "off" && unlimited.present_mode == "Fifo" {
        println!(
            "UNTESTABLE: vsync=off FPS accuracy: adapter offers no non-blocking mode \
             (present_mode=Fifo)"
        );
        return unlimited.present_mode;
    }
    let mut failures = Vec::new();
    for limit in [30u32, 60, 120] {
        let need = 1.25 * f64::from(limit);
        if unlimited.fps < need {
            if limit == 120 {
                println!(
                    "UNTESTABLE: vsync={vsync} 120 Hz FPS accuracy: measured unlimited rate \
                     {:.2} fps (needs {need:.0})",
                    unlimited.fps
                );
                continue;
            }
            failures.push(format!(
                "vsync={vsync} {limit} Hz: precondition failed: unlimited rate {:.2} fps < {need}",
                unlimited.fps
            ));
            continue;
        }
        let name = format!("fps_{vsync}_{limit}");
        let out = run(&fps_spec(&name, vsync, limit));
        let p = pacing(&name, &out);
        check_line(&name, &p, limit, FPS_RUN_MS);
        let err = (p.fps - f64::from(limit)).abs() / f64::from(limit);
        println!(
            "spec_pacing: vsync={vsync} limit {limit}: {:.2} fps ({:+.2} %), mode {}, {} \
             presented in {} ms",
            p.fps,
            100.0 * (p.fps - f64::from(limit)) / f64::from(limit),
            p.present_mode,
            p.presented,
            p.window_ms
        );
        assert_eq!(
            p.present_mode, unlimited.present_mode,
            "{name}: the limit changes no present mode"
        );
        if err > FPS_TOLERANCE {
            failures.push(format!(
                "vsync={vsync} {limit} Hz: {:.2} fps, {:.2} % off (bound 2 %)",
                p.fps,
                err * 100.0
            ));
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    unlimited.present_mode
}

/// Requirement 8 (acceptance 1): with VSync On, a 30 / 60 / 120 limit holds
/// the presented FPS within 2 % (120 only where the scene reaches 150 fps).
#[test]
#[ignore = "windowed: Xvfb + lavapipe + release build; see the module docs"]
fn fps_within_two_percent_of_the_limit_vsync_on() {
    let mode = fps_accuracy("on");
    assert!(
        mode == "Fifo" || mode == "FifoRelaxed",
        "VSync On presents with {mode}"
    );
}

/// Requirement 8: the same with VSync Off (Mailbox or Immediate where the
/// adapter offers one).
#[test]
#[ignore = "windowed: Xvfb + lavapipe + release build; see the module docs"]
fn fps_within_two_percent_of_the_limit_vsync_off() {
    let mode = fps_accuracy("off");
    assert!(
        ["Mailbox", "Immediate", "Fifo"].contains(&mode.as_str()),
        "VSync Off presents with {mode}"
    );
}

/// Requirement 8 (acceptance 1) and requirement 2: on the grey-box table the
/// simulation real-time ratio `ticks / (ticks + dropped)` is at least 0.999
/// under no limit and the 30, 60 and 120 limits; the limiter does not change
/// the sim rate (ticks at 30 within 0.2 % of ticks with no limit); the CPU
/// adapter warning appears exactly once per run (requirement 7).
#[test]
#[ignore = "windowed: Xvfb + lavapipe + release build; see the module docs"]
fn sim_real_time_ratio_under_each_limit() {
    let mut ticks = Vec::new();
    let mut failures = Vec::new();
    for limit in [0u32, 30, 60, 120] {
        let name = format!("ratio_{limit}");
        let mut s = RunSpec::new(&name, &config("on", limit, false));
        s.table = true;
        s.run_ms = RATIO_RUN_MS;
        let out = run(&s);
        let sd = shutdown(&name, &out);
        let p = pacing(&name, &out);
        assert_eq!(p.frame_latency, 1, "{name}: {p:?}");
        assert_eq!(p.limit_hz, (limit != 0).then_some(limit), "{name}: {p:?}");
        let warn = out
            .stderr
            .lines()
            .filter(|l| l.contains("warning: software graphics adapter"))
            .count();
        assert_eq!(warn, 1, "{name}: software adapter warnings");
        println!(
            "spec_pacing: greybox limit {limit}: {} ticks ({} dropped), ratio {:.5}, {} frames, \
             {:.2} fps (window), mode {}",
            sd.ticks,
            sd.dropped,
            sd.ratio(),
            sd.frames,
            p.fps,
            p.present_mode
        );
        if sd.ratio() < 0.999 {
            failures.push(format!(
                "limit {limit}: ratio {:.5} < 0.999 ({sd:?})",
                sd.ratio()
            ));
        }
        ticks.push((limit, sd.ticks));
    }
    let t0 = ticks[0].1 as f64;
    let t30 = ticks[1].1 as f64;
    let rel = (t30 - t0).abs() / t0;
    println!(
        "spec_pacing: ticks at limit 30 vs off: {t30} vs {t0} ({:.3} %)",
        rel * 100.0
    );
    if rel > 0.002 {
        failures.push(format!(
            "ticks at 30 ({t30}) vs off ({t0}): {:.3} % > 0.2 %",
            rel * 100.0
        ));
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Requirement 7 (acceptance 2): `frame_latency=1` in the pacing line under
/// every setting tried (vsync on / off / adaptive x limit 0 / 30 / 120, VRR
/// on and off), with the present mode the selection policy allows.
#[test]
#[ignore = "windowed: Xvfb + lavapipe + release build; see the module docs"]
fn one_frame_queued_under_every_setting() {
    let mut seen = Vec::new();
    for vsync in ["on", "off", "adaptive"] {
        for limit in [0u32, 30, 120] {
            for vrr in [false, true] {
                if vrr && limit == 30 {
                    continue;
                }
                let name = format!("latency_{vsync}_{limit}_vrr{}", u8::from(vrr));
                let mut cfg = config(vsync, limit, false);
                if vrr {
                    cfg.push_str("vrr = true\n");
                }
                let mut s = RunSpec::new(&name, &cfg);
                s.run_ms = 4_000;
                s.screen = SMALL;
                let out = run(&s);
                let p = pacing(&name, &out);
                check_line(&name, &p, limit, s.run_ms);
                let allowed: &[&str] = match vsync {
                    "on" => &["Fifo", "FifoRelaxed"],
                    "off" => &["Mailbox", "Immediate", "Fifo"],
                    _ => &["FifoRelaxed", "Fifo"],
                };
                assert!(
                    allowed.contains(&p.present_mode.as_str()),
                    "{name}: mode {}",
                    p.present_mode
                );
                seen.push(format!(
                    "{name}: {} latency {}",
                    p.present_mode, p.frame_latency
                ));
            }
        }
    }
    for s in &seen {
        println!("spec_pacing: {s}");
    }
}

/// One planned flipper press: key, down at, up at (ms from the plan start).
fn press_plan(span_ms: u64) -> Vec<(&'static str, u64, u64)> {
    let mut s: u64 = 0x0535_F11F;
    let mut next = move |lo: u64, hi: u64| {
        s ^= s << 13;
        s ^= s >> 7;
        s ^= s << 17;
        lo + s % (hi - lo)
    };
    let mut plan = Vec::new();
    let mut t = 200;
    let mut left = true;
    loop {
        let hold = next(450, 650);
        if t + hold > span_ms {
            break;
        }
        plan.push((if left { KEY_LEFT } else { KEY_RIGHT }, t, t + hold));
        t += hold + next(150, 300);
        left = !left;
    }
    plan
}

/// Requirement 8 (acceptance 1): flipper response with VSync On on the
/// grey-box table: every eligible press (a flipper press stamped at least
/// 500 ms before the run's end) is shown within 2 presented frames (the CI
/// bound), over at least 20 presses; the 99th-percentile press-to-present
/// time is reported, and held to 33 ms only on a real 60 Hz display.
#[test]
#[ignore = "windowed: Xvfb + lavapipe + release build; see the module docs"]
fn flipper_response_with_vsync_on() {
    let name = "flipper_vsync_on";
    let mut s = RunSpec::new(name, &config("on", 0, false));
    s.table = true;
    s.trace = true;
    s.run_ms = 24_000;
    let mut injected = 0usize;
    let out = run_app(&s, &mut |live| {
        live.wait_for(RUN_START_MARKER, Duration::from_secs(120))?;
        let run_start = live.started.elapsed();
        live.wait_for(FIRST_FRAME_MARKER, Duration::from_secs(120))?;
        let w = live.window()?;
        live.focus(&w)?;
        // Presses for 20 s, ending at least 1.5 s before the run's end.
        let end = run_start + Duration::from_millis(s.run_ms - 1500);
        let span = end
            .saturating_sub(live.started.elapsed())
            .as_millis()
            .min(20_000) as u64;
        let plan = press_plan(span);
        let t0 = std::time::Instant::now();
        for (key, down, up) in plan {
            let wait = |at: u64| {
                let target = Duration::from_millis(at);
                if let Some(d) = target.checked_sub(t0.elapsed()) {
                    std::thread::sleep(d);
                }
            };
            wait(down);
            xdotool(live.display, &["keydown", key])?;
            wait(up);
            xdotool(live.display, &["keyup", key])?;
            injected += 1;
        }
        Ok(())
    })
    .unwrap_or_else(|e| panic!("{e}"));
    assert!(
        out.success,
        "{}",
        spec_pacing_support::tail(&out.stderr, 40)
    );
    let p = pacing(name, &out);
    assert_eq!(p.frame_latency, 1, "{p:?}");
    assert!(
        p.present_mode == "Fifo" || p.present_mode == "FifoRelaxed",
        "{p:?}"
    );
    let trace = parse_trace(out.trace.as_deref().unwrap()).unwrap_or_else(|e| panic!("{e}"));
    let run_end = trace.run_end_ns.expect("run_end_ns trailer");
    let flippers = ["left_flipper", "right_flipper", "left_upper", "right_upper"];
    let eligible: Vec<_> = trace
        .events
        .iter()
        .filter(|e| e.down && flippers.contains(&e.input.as_str()))
        .filter(|e| e.sdl_ts_ns + 500_000_000 <= run_end)
        .collect();
    let mut dist = [0usize; 5];
    let mut ms = Vec::new();
    let mut failures = Vec::new();
    for e in &eligible {
        match e.frames_to_photon {
            Some(f) => {
                dist[(f as usize).min(4)] += 1;
                if f > 2 {
                    failures.push(format!("press at {} ns: {f} frames", e.sdl_ts_ns));
                }
            }
            None => failures.push(format!("press at {} ns: never shown", e.sdl_ts_ns)),
        }
        if let Some(pn) = e.present_ns {
            ms.push(pn.saturating_sub(e.sdl_ts_ns) as f64 / 1e6);
        }
    }
    let mut intervals: Vec<f64> = trace
        .frames
        .windows(2)
        .map(|w| (w[1].present_ns - w[0].present_ns) as f64 / 1e6)
        .collect();
    let median = if intervals.is_empty() {
        f64::NAN
    } else {
        quantile(&mut intervals, 0.5)
    };
    let p99 = if ms.is_empty() {
        f64::NAN
    } else {
        quantile(&mut ms, 0.99)
    };
    println!(
        "spec_pacing: flipper VSync On: {} injected, {} eligible presses, frames_to_photon \
         distribution 0:{} 1:{} 2:{} 3:{} 4+:{}, p99 press-to-present {p99:.1} ms, median frame \
         interval {median:.1} ms, mode {}",
        injected,
        eligible.len(),
        dist[0],
        dist[1],
        dist[2],
        dist[3],
        dist[4],
        p.present_mode
    );
    assert!(
        eligible.len() >= 20,
        "only {} eligible presses",
        eligible.len()
    );
    if (median - 16.7).abs() <= 0.2 * 16.7 {
        assert!(
            p99 <= 33.0,
            "p99 press-to-present {p99:.1} ms > 33 ms at 60 Hz"
        );
    } else {
        println!(
            "UNTESTABLE: the 33 ms bound needs a 60 Hz display (median frame interval \
             {median:.1} ms); p99 {p99:.1} ms reported"
        );
    }
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Requirement 3 / R12 (visual): with `show_fps = true` the counter is drawn
/// at the top right of the playfield window: at least 100 text pixels of
/// luma >= 0.9 over a backdrop darker (by >= 0.03 mean luma) than the same
/// pixels with the counter off; the FPS key (`f`, the default
/// `FPS_COUNTER_SCANCODE`) toggles it away, and does not pause the game.
#[test]
#[ignore = "windowed: Xvfb + lavapipe + release build; see the module docs"]
fn fps_counter_is_drawn_and_toggled() {
    let dir = out_dir();
    let run_ms = 30_000;
    let mut result = Vec::new();
    for show in [false, true] {
        let name = format!("counter_{}", if show { "on" } else { "off" });
        let mut s = RunSpec::new(&name, &config("on", 0, show));
        s.table = true;
        s.trace = true;
        s.run_ms = run_ms;
        let shot = dir.join(format!("{name}.png"));
        let toggled = dir.join(format!("{name}_after_key_f.png"));
        let mut geom = None;
        let mut toggle_at = Duration::ZERO;
        let mut run_start = Duration::ZERO;
        let out = run_app(&s, &mut |live| {
            live.wait_for(RUN_START_MARKER, Duration::from_secs(120))?;
            run_start = live.started.elapsed();
            live.wait_for(FIRST_FRAME_MARKER, Duration::from_secs(120))?;
            let w = live.window()?;
            live.focus(&w)?;
            // Let the counter fill its window and the scene settle.
            std::thread::sleep(Duration::from_secs(4));
            geom = Some(live.geometry(&w)?);
            screenshot(live.display, &shot)?;
            if show {
                toggle_at = live.started.elapsed() - run_start;
                xdotool(live.display, &["key", "f"])?;
                std::thread::sleep(Duration::from_secs(2));
                screenshot(live.display, &toggled)?;
            }
            Ok(())
        })
        .unwrap_or_else(|e| panic!("{e}"));
        assert!(
            out.success,
            "{}",
            spec_pacing_support::tail(&out.stderr, 40)
        );
        let sd = shutdown(&name, &out);
        result.push((show, shot, toggled, geom.expect("geometry"), sd, toggle_at));
    }
    let (_, off_path, _, geom, _, _) = &result[0];
    let (_, on_path, after_path, geom_on, sd_on, toggle_at) = &result[1];
    assert_eq!(geom, geom_on, "same window both runs");
    let off = Capture::open(off_path).unwrap();
    let on = Capture::open(on_path).unwrap();
    let after = Capture::open(after_path).unwrap();
    let region = top_right_region(*geom);
    let bright_on = bright_pixels(&on, region, 0.9);
    let bright_off = bright_pixels(&off, region, 0.9);
    let bright_after = bright_pixels(&after, region, 0.9);
    let bbox = text_bbox(&on, &off, region, 6);
    println!(
        "spec_pacing: counter: window {geom:?}, region {region:?}, bright px on {bright_on} / \
         off {bright_off} / after key f {bright_after}, text box {bbox:?}; captures {} {} {}",
        on_path.display(),
        off_path.display(),
        after_path.display()
    );
    assert!(
        bright_on >= 100 && bright_on >= bright_off + 100,
        "counter on: {bright_on} bright pixels in {region:?} (off: {bright_off})"
    );
    let bbox = bbox.expect("counter text pixels");
    let mean_on = backdrop_mean(&on, &on, bbox);
    let mean_off = backdrop_mean(&off, &on, bbox);
    println!("spec_pacing: counter backdrop mean luma on {mean_on:.4}, off {mean_off:.4}");
    assert!(
        mean_off - mean_on >= 0.03,
        "the counter's backdrop is not darker: {mean_on:.4} vs {mean_off:.4} in {bbox:?}"
    );
    // The key toggles it away.
    assert!(
        bright_after + 100 <= bright_on,
        "key f did not remove the counter: {bright_after} vs {bright_on} bright pixels \
         (FPS_COUNTER_SCANCODE may not be F)"
    );
    // Not paused: the sim kept running after the toggle (ticks after it
    // exceed ticks before it).
    let before = toggle_at.as_millis() as u64;
    let after_ticks = sd_on.ticks.saturating_sub(before);
    println!(
        "spec_pacing: counter run: {} ticks, toggle at {before} ms of {run_ms} ms",
        sd_on.ticks
    );
    assert!(
        before < run_ms / 2,
        "the toggle came too late ({before} ms)"
    );
    assert!(
        after_ticks > before,
        "ticks after the toggle {after_ticks} <= before {before}: paused?"
    );
    assert!(sd_on.ticks as f64 >= 0.95 * run_ms as f64, "{sd_on:?}");
}
