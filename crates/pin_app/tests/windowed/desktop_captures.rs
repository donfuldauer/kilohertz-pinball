//! The camera-preset and backbox-display capture runs on the Windows
//! desktop: the native counterparts of `scripts/windowed/kp033_presets.sh`
//! and `scripts/windowed/kp115_backbox.sh`, driven by
//! `scripts/windowed/kp033_presets.ps1` and `kp115_backbox.ps1` through the
//! Windows driver (`driver::win`: `SendInput` scan codes, foreground
//! handling, GDI captures of the app's client area on the real GPU).
//!
//! The image checks mirror the shell scripts' ImageMagick checks and are
//! plain functions, tested on every platform:
//! * a capture is blank when its grey spread (largest minus smallest
//!   Rec. 709 luma, as a fraction of full scale) is below 0.1 (the scripts
//!   reject a spread printed as `0` or `0.0…`);
//! * two captures differ in a region by the count of pixels whose RMS
//!   channel difference exceeds 2 % of full scale (`compare -metric AE
//!   -fuzz 2%`);
//! * the picture-in-picture rectangles of a window are 25 % of its width,
//!   4:3 (backglass, top right) and 4:1 (score, bottom right).

use image::RgbImage;

/// A capture whose grey spread is below this is one flat colour.
pub const BLANK_SPREAD: f64 = 0.1;
/// Per-pixel difference threshold, as a fraction of full scale.
pub const DIFF_FUZZ: f64 = 0.02;

/// A pixel rectangle: `(x, y, width, height)`.
pub type Region = (u32, u32, u32, u32);

/// Largest minus smallest Rec. 709 luma over the image, as a fraction of
/// full scale (0 for an empty image).
pub fn grey_spread(img: &RgbImage) -> f64 {
    let mut lo = f64::MAX;
    let mut hi = f64::MIN;
    for p in img.pixels() {
        let y = 0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]);
        lo = lo.min(y);
        hi = hi.max(y);
    }
    if hi < lo { 0.0 } else { (hi - lo) / 255.0 }
}

/// Pixels of `region` (clipped to both images) whose RMS channel
/// difference between `a` and `b` exceeds `fuzz` of full scale.
pub fn differing_pixels(a: &RgbImage, b: &RgbImage, region: Region, fuzz: f64) -> u64 {
    let (x0, y0, w, h) = region;
    let x1 = x0.saturating_add(w).min(a.width()).min(b.width());
    let y1 = y0.saturating_add(h).min(a.height()).min(b.height());
    let limit = (fuzz * 255.0).powi(2) * 3.0;
    let mut n = 0;
    for y in y0..y1 {
        for x in x0..x1 {
            let (p, q) = (a.get_pixel(x, y), b.get_pixel(x, y));
            let d: f64 = (0..3)
                .map(|c| (f64::from(p[c]) - f64::from(q[c])).powi(2))
                .sum();
            if d > limit {
                n += 1;
            }
        }
    }
    n
}

/// The whole image as a region.
pub fn whole(img: &RgbImage) -> Region {
    (0, 0, img.width(), img.height())
}

/// The bounding box `(x0, y0, x1, y1)` (exclusive ends) of the pixels that
/// differ by more than `fuzz`, `None` when none does.
pub fn diff_bbox(a: &RgbImage, b: &RgbImage, fuzz: f64) -> Option<(u32, u32, u32, u32)> {
    let limit = (fuzz * 255.0).powi(2) * 3.0;
    let (w, h) = (a.width().min(b.width()), a.height().min(b.height()));
    let mut bb: Option<(u32, u32, u32, u32)> = None;
    for y in 0..h {
        for x in 0..w {
            let (p, q) = (a.get_pixel(x, y), b.get_pixel(x, y));
            let d: f64 = (0..3)
                .map(|c| (f64::from(p[c]) - f64::from(q[c])).powi(2))
                .sum();
            if d > limit {
                bb = Some(match bb {
                    None => (x, y, x + 1, y + 1),
                    Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1)),
                });
            }
        }
    }
    bb
}

/// The backglass and score picture-in-picture rectangles of a `w` × `h`
/// window: 25 % of the width, 4:3 and 4:1, anchored to the top-right and
/// bottom-right corners, no margin.
pub fn pip_regions(w: u32, h: u32) -> (Region, Region) {
    let pw = w / 4;
    let bg_h = pw * 3 / 4;
    let score_h = pw / 4;
    (
        (w - pw, 0, pw, bg_h.min(h)),
        (w - pw, h.saturating_sub(score_h), pw, score_h.min(h)),
    )
}

/// The `display x0 y0 x1 y1` line of a regions file as a region.
pub fn display_region(text: &str) -> Option<Region> {
    let line = text.lines().find(|l| l.starts_with("display "))?;
    let v: Vec<u32> = line
        .split_whitespace()
        .skip(1)
        .take(4)
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let [x0, y0, x1, y1] = v[..] else {
        return None;
    };
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1 - x0, y1 - y0))
}

/// `w`x`h`+`x`+`y`, the geometry form the shell scripts print.
pub fn geometry(r: Region) -> String {
    format!("{}x{}+{}+{}", r.2, r.3, r.0, r.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgb;

    fn flat(w: u32, h: u32, c: [u8; 3]) -> RgbImage {
        RgbImage::from_pixel(w, h, Rgb(c))
    }

    #[test]
    fn a_flat_capture_is_blank_and_a_varied_one_is_not() {
        let mut img = flat(8, 8, [40, 40, 40]);
        assert_eq!(grey_spread(&img), 0.0);
        assert!(grey_spread(&img) < BLANK_SPREAD);
        img.put_pixel(3, 3, [255, 255, 255].into());
        assert!((grey_spread(&img) - 215.0 / 255.0).abs() < 1e-9);
        assert!(grey_spread(&img) >= BLANK_SPREAD);
        // A faint gradient under 10 % of full scale still counts as blank.
        img.put_pixel(3, 3, [60, 60, 60].into());
        assert!(grey_spread(&img) < BLANK_SPREAD);
        assert_eq!(grey_spread(&RgbImage::new(0, 0)), 0.0);
    }

    #[test]
    fn differences_count_inside_the_region_above_the_fuzz() {
        let a = flat(10, 10, [100, 100, 100]);
        let mut b = a.clone();
        b.put_pixel(1, 1, [200, 100, 100].into());
        b.put_pixel(8, 8, [200, 200, 200].into());
        // Below the fuzz: 2 % of 255 is 5.1 per channel (RMS).
        b.put_pixel(5, 5, [104, 104, 104].into());
        assert_eq!(differing_pixels(&a, &b, whole(&a), DIFF_FUZZ), 2);
        assert_eq!(differing_pixels(&a, &b, (0, 0, 5, 5), DIFF_FUZZ), 1);
        assert_eq!(differing_pixels(&a, &b, (6, 6, 100, 100), DIFF_FUZZ), 1);
        assert_eq!(differing_pixels(&a, &b, whole(&a), 0.0), 3);
        assert_eq!(diff_bbox(&a, &b, DIFF_FUZZ), Some((1, 1, 9, 9)));
        assert_eq!(diff_bbox(&a, &a, 0.0), None);
    }

    #[test]
    fn pip_regions_of_a_1280_by_720_window() {
        let (bg, score) = pip_regions(1280, 720);
        assert_eq!(geometry(bg), "320x240+960+0");
        assert_eq!(geometry(score), "320x80+960+640");
    }

    /// The Windows scripts' fallback build of the grey-box bundle (used
    /// only where Git for Windows' sh is missing) runs exactly the cargo
    /// commands of `tables/greybox/build.sh` and copies the same files.
    #[test]
    fn greybox_build_steps_match_build_sh() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let sh = std::fs::read_to_string(root.join("tables/greybox/build.sh")).expect("build.sh");
        let ps =
            std::fs::read_to_string(root.join("scripts/windowed/common.ps1")).expect("common.ps1");
        let ps_lines: Vec<&str> = ps.lines().map(str::trim).collect();
        let runs: Vec<String> = sh
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("cargo run"))
            .map(|l| {
                l.replace("\"$src/", "\"$src\\")
                    .replace("\"$out\"", "\"$bundle\"")
            })
            .collect();
        assert_eq!(runs.len(), 3, "{runs:?}");
        for r in &runs {
            assert!(
                ps_lines.contains(&r.as_str()),
                "common.ps1 lacks build.sh's step {r:?}"
            );
        }
        let copied: Vec<&str> = sh
            .lines()
            .map(str::trim)
            .find(|l| l.starts_with("cp \"$src/"))
            .expect("the cp line")
            .split_whitespace()
            .filter_map(|w| w.strip_prefix("\"$src/")?.strip_suffix('"'))
            .collect();
        let list = copied
            .iter()
            .map(|f| format!("\"{f}\""))
            .collect::<Vec<_>>()
            .join(", ");
        assert!(
            ps.contains(&format!("foreach ($f in @({list}))")),
            "common.ps1 copies other files than build.sh ({list})"
        );
        assert!(sh.contains("cp \"$src\"/display/*.toml \"$out/display/\""));
        assert!(ps.contains("Copy-Item -Force (Join-Path $src \"display\\*.toml\")"));
    }

    #[test]
    fn the_display_region_is_read_from_the_regions_file() {
        let text = "display 500 120 780 160\ntranslite 480 20 800 110\n";
        assert_eq!(display_region(text), Some((500, 120, 280, 40)));
        assert_eq!(display_region("translite 1 2 3 4\n"), None);
        assert_eq!(display_region("display 5 5 5 9\n"), None);
        assert_eq!(display_region("display 1 2 x 4\n"), None);
    }
}

/// The two capture runs on the Windows desktop.
#[cfg(windows)]
mod desktop {
    use super::*;
    use crate::driver::DriverConfig;
    use crate::driver::win::{
        WINDOW_TIMEOUT, capture_rgb, dpi_aware, focus, foreground_pid, send_scan, windows_of,
    };
    use std::fs::File;
    use std::path::{Path, PathBuf};
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};
    use windows_sys::Win32::Foundation::HWND;

    /// Scan codes (set 1) of the keys the scripts press.
    const SCAN_F: [u16; 12] = [
        0x3B, 0x3C, 0x3D, 0x3E, 0x3F, 0x40, 0x41, 0x42, 0x43, 0x44, 0x57, 0x58,
    ];
    const SCAN_1: u16 = 0x02;
    const SCAN_SPACE: u16 = 0x39;
    const SCAN_LSHIFT: u16 = 0x2A;
    /// How long the app gets to present its first frame.
    const FIRST_FRAME: Duration = Duration::from_secs(120);
    const MARKER: &str = "first frame presented";

    /// Seconds to wait after a preset switch or a key (`KP_CAPTURE_SETTLE_S`,
    /// default 4).
    fn settle() -> Duration {
        Duration::from_secs(
            std::env::var("KP_CAPTURE_SETTLE_S")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(4),
        )
    }

    struct App {
        child: Child,
        hwnd: HWND,
        pid: u32,
    }

    impl Drop for App {
        fn drop(&mut self) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }

    impl App {
        /// Starts the app with `config` (written to `config_<name>.toml`),
        /// waits for its first presented frame and its window, focuses it and
        /// lets it settle.
        fn start(cfg: &DriverConfig, out: &Path, name: &str, config: &str) -> Result<App, String> {
            let config_path = out.join(format!("config_{name}.toml"));
            std::fs::write(&config_path, config).map_err(|e| e.to_string())?;
            let log = out.join(format!("app_{name}.log"));
            let err = File::create(&log).map_err(|e| format!("{}: {e}", log.display()))?;
            let child = Command::new(&cfg.app)
                .arg("--table")
                .arg(&cfg.bundle)
                .arg("--config")
                .arg(&config_path)
                .arg("--latency-trace")
                .arg(out.join(format!("trace_{name}.csv")))
                .args(["--run-ms", "600000"])
                .env("WGPU_BACKEND", "dx12")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(err)
                .spawn()
                .map_err(|e| format!("starting {}: {e}", cfg.app.display()))?;
            let pid = child.id();
            let mut app = App {
                child,
                hwnd: std::ptr::null_mut(),
                pid,
            };
            let deadline = Instant::now() + FIRST_FRAME;
            loop {
                let text = std::fs::read_to_string(&log).unwrap_or_default();
                if text.contains(MARKER) {
                    break;
                }
                let exited = app.child.try_wait().map_err(|e| e.to_string())?.is_some();
                if exited || Instant::now() >= deadline {
                    return Err(format!(
                        "{name}: the app did not present a frame ({}):\n{}",
                        log.display(),
                        crate::driver::tail(&text, 20)
                    ));
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            let deadline = Instant::now() + WINDOW_TIMEOUT;
            app.hwnd = loop {
                if let Some(&h) = windows_of(pid).first() {
                    break h;
                }
                if Instant::now() >= deadline {
                    return Err(format!("{name}: no window of process {pid}"));
                }
                std::thread::sleep(Duration::from_millis(50));
            };
            focus(app.hwnd, pid)?;
            std::thread::sleep(settle());
            Ok(app)
        }

        fn refocus(&self) -> Result<(), String> {
            if foreground_pid() != self.pid {
                focus(self.hwnd, self.pid)?;
            }
            Ok(())
        }

        fn down(&self, scan: u16) -> Result<(), String> {
            self.refocus()?;
            send_scan(scan, false)
        }

        fn up(&self, scan: u16) -> Result<(), String> {
            send_scan(scan, true)
        }

        /// A 150 ms tap, as the scripts' XTest helper.
        fn tap(&self, scan: u16) -> Result<(), String> {
            self.down(scan)?;
            std::thread::sleep(Duration::from_millis(150));
            self.up(scan)
        }

        fn running(&mut self) -> bool {
            matches!(self.child.try_wait(), Ok(None))
        }

        /// Captures the client area to `path`; fails on a blank capture.
        fn capture(&self, path: &Path) -> Result<RgbImage, String> {
            let (w, h, rgb) = capture_rgb(self.hwnd)?;
            let img = RgbImage::from_raw(w, h, rgb).ok_or("capture: buffer size mismatch")?;
            img.save(path)
                .map_err(|e| format!("{}: {e}", path.display()))?;
            let spread = grey_spread(&img);
            if spread < BLANK_SPREAD {
                return Err(format!(
                    "blank capture {} (spread {spread:.4})",
                    path.display()
                ));
            }
            println!("captured {} (grey spread {spread:.4})", path.display());
            Ok(img)
        }
    }

    fn out_dir() -> Result<(DriverConfig, PathBuf), String> {
        let cfg = DriverConfig::from_env();
        let out = cfg.out_dir.clone();
        std::fs::create_dir_all(&out).map_err(|e| format!("{}: {e}", out.display()))?;
        for (what, p) in [("app", &cfg.app), ("bundle", &cfg.bundle)] {
            if !p.exists() {
                return Err(format!("the {what} {} does not exist", p.display()));
            }
        }
        dpi_aware();
        Ok((cfg, out))
    }

    fn camera_presets() -> Result<(), String> {
        let (cfg, out) = out_dir()?;
        let app = App::start(&cfg, &out, "desktop", "camera_preset = \"standard\"\n")?;
        let names = [
            "standard",
            "standard_low",
            "full_machine",
            "high_overhead",
            "top_down",
            "close_playfield",
            "flipper_zone",
            "follow_close",
            "follow_wide",
            "left_three_quarter",
            "right_three_quarter",
            "backbox_showcase",
        ];
        for (i, name) in names.iter().enumerate() {
            app.tap(SCAN_F[i])?;
            std::thread::sleep(settle());
            app.capture(&out.join(format!("preset_{:02}_{name}.png", i + 1)))?;
        }
        // Standard again, then the held controls.
        app.tap(SCAN_F[0])?;
        std::thread::sleep(settle());
        app.capture(&out.join("held_none.png"))?;
        app.down(SCAN_LSHIFT)?;
        std::thread::sleep(Duration::from_secs(1));
        app.capture(&out.join("held_left_flipper.png"))?;
        app.up(SCAN_LSHIFT)?;
        std::thread::sleep(Duration::from_secs(1));
        // Launch: Right Three-Quarter, Start (`1`), the idle reference, then
        // Space held and a burst of up to four captures 70 ms apart; the
        // first that differs from the reference is held_launch.png.
        app.tap(SCAN_F[10])?;
        std::thread::sleep(settle());
        app.tap(SCAN_1)?;
        std::thread::sleep(Duration::from_secs(2));
        let idle = app.capture(&out.join("launch_idle.png"))?;
        app.down(SCAN_SPACE)?;
        let mut launched = None;
        let mut burst = 0;
        for k in 1..=4 {
            std::thread::sleep(Duration::from_millis(70));
            let (w, h, rgb) = capture_rgb(app.hwnd)?;
            let img = RgbImage::from_raw(w, h, rgb).ok_or("capture: buffer size mismatch")?;
            burst = k;
            if differing_pixels(&idle, &img, whole(&idle), 0.0) > 0 {
                launched = Some(img);
                break;
            }
        }
        app.up(SCAN_SPACE)?;
        let held = launched.ok_or_else(|| {
            format!("launch: none of {burst} captures differs from launch_idle.png")
        })?;
        let path = out.join("held_launch.png");
        held.save(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        println!(
            "captured {} (capture {burst} of the burst; {} pixels differ from launch_idle.png, \
             within {:?})",
            path.display(),
            differing_pixels(&idle, &held, whole(&idle), 0.0),
            diff_bbox(&idle, &held, DIFF_FUZZ)
        );
        drop(app);
        for (nn, name) in [(13, "custom"), (14, "cabinet")] {
            let app = App::start(&cfg, &out, name, &format!("camera_preset = \"{name}\"\n"))?;
            app.capture(&out.join(format!("preset_{nn}_{name}.png")))?;
        }
        println!("camera presets: all captures in {}", out.display());
        Ok(())
    }

    /// Fails unless `region` differs between `a` and `b`.
    fn need_diff(what: &str, a: &RgbImage, b: &RgbImage, region: Region) -> Result<(), String> {
        let n = differing_pixels(a, b, region, DIFF_FUZZ);
        println!("{what}: {n} pixels differ in {}", geometry(region));
        if n == 0 {
            return Err(format!("{what}: no difference in {}", geometry(region)));
        }
        Ok(())
    }

    fn backbox_displays() -> Result<(), String> {
        let (cfg, out) = out_dir()?;
        let regions_path = std::env::var("KP_BACKBOX_REGIONS")
            .map(PathBuf::from)
            .unwrap_or_else(|_| out.join("regions.txt"));
        let regions = std::fs::read_to_string(&regions_path)
            .map_err(|e| format!("{}: {e}", regions_path.display()))?;
        let display = display_region(&regions)
            .ok_or_else(|| format!("no display line in {}", regions_path.display()))?;
        println!(
            "display quad box (Standard, 1280x720): {}",
            geometry(display)
        );
        // (a) Default config, Standard; (c) Full Machine; (d) attract, game.
        let app = App::start(&cfg, &out, "default", "camera_preset = \"standard\"\n")?;
        let a = app.capture(&out.join("a_default_standard.png"))?;
        app.tap(SCAN_F[2])?;
        std::thread::sleep(settle());
        app.capture(&out.join("c_full_machine.png"))?;
        app.tap(SCAN_F[0])?;
        std::thread::sleep(settle());
        let attract = app.capture(&out.join("d_attract.png"))?;
        app.tap(SCAN_1)?;
        std::thread::sleep(settle());
        let game = app.capture(&out.join("d_game.png"))?;
        drop(app);
        // (b) show_pip = true.
        let app = App::start(
            &cfg,
            &out,
            "show_pip",
            "camera_preset = \"standard\"\nshow_pip = true\n",
        )?;
        let b = app.capture(&out.join("b_show_pip.png"))?;
        drop(app);
        // (e) Multi-monitor mode with no monitor assigned: the PiP fallback.
        let mut app = App::start(
            &cfg,
            &out,
            "multi",
            "display_mode = \"multi\"\ncamera_preset = \"standard\"\n",
        )?;
        let e = app.capture(&out.join("e_multi.png"))?;
        if !app.running() {
            return Err("multi run ended".into());
        }
        std::thread::sleep(Duration::from_secs(2));
        if !app.running() {
            return Err("multi run crashed".into());
        }
        drop(app);
        if (a.width(), a.height()) != (1280, 720) {
            println!(
                "note: the window's client area is {}x{}, not the 1280x720 the regions assume",
                a.width(),
                a.height()
            );
        }
        let (bg_pip, score_pip) = pip_regions(a.width(), a.height());
        need_diff("backglass PiP, b vs a", &a, &b, bg_pip)?;
        need_diff("score PiP, b vs a", &a, &b, score_pip)?;
        need_diff("score PiP fallback, e vs a", &a, &e, score_pip)?;
        need_diff("backglass PiP fallback, e vs a", &a, &e, bg_pip)?;
        need_diff("display quad, game vs attract", &attract, &game, display)?;
        println!(
            "backbox displays: all checks passed; captures in {}",
            out.display()
        );
        Ok(())
    }

    /// Every camera preset (F1..F12, then `custom` and `cabinet` from the
    /// configuration), the held left flipper and the plunger launch,
    /// captured from the desktop (`scripts/windowed/kp033_presets.ps1`).
    #[test]
    #[ignore = "needs the Windows desktop and the foreground (scripts/windowed/kp033_presets.ps1)"]
    fn camera_presets_on_the_windows_desktop() {
        if let Err(e) = camera_presets() {
            panic!("camera presets: {e}");
        }
    }

    /// The backbox displays: default Standard, PiPs shown, Full Machine,
    /// attract versus game, and the multi-monitor PiP fallback, with the
    /// region checks of `kp115_backbox.sh`
    /// (`scripts/windowed/kp115_backbox.ps1`).
    #[test]
    #[ignore = "needs the Windows desktop and the foreground (scripts/windowed/kp115_backbox.ps1)"]
    fn backbox_displays_on_the_windows_desktop() {
        if let Err(e) = backbox_displays() {
            panic!("backbox displays: {e}");
        }
    }
}
