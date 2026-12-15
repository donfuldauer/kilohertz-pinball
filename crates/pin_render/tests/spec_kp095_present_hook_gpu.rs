//! REQ-LAT-003 / KP-095: the playfield-present callback of
//! `SurfaceSet::render_with_present_hook` on real windows (gpu-tests; SDL
//! windows under Xvfb and lavapipe, pattern of `gpu_surface_hooks_window.rs`).
//!
//! The latency trace stamps a frame's present time at the playfield present
//! (SPEC §7.5 REQ-LAT-003). The callback must therefore fire exactly once in a
//! frame in which the playfield presents, strictly after the playfield's
//! `overlay` and `wrap_submit`, strictly before the `wrap_submit` of any
//! secondary surface drawn in that frame and before `end_frame`, and never in
//! a frame in which the playfield does not present.
//!
//! `harness = false`: SDL runs on the process main thread. Without a native
//! video driver the target is skipped, or fails when `PIN_REQUIRE_GPU=1`.
#![cfg(feature = "gpu-tests")]

use std::cell::RefCell;
use std::rc::Rc;

use arrayvec::ArrayVec;
use pin_render::debug::{Camera, DebugLines, box_lines};
use pin_render::gpu::{
    GpuContext, GpuOptions, NoFrameHooks, SurfaceFrameHooks, SurfaceOptions, SurfaceSet,
    SurfaceSource, SurfaceStatus, create_instance, create_surface, require_gpu, wgpu,
};
use pin_render::topology::{Rect, SurfaceRole, WindowEvent, WindowEventKind};

/// Paced playfield frames allowed per wait (counts, not durations, R6).
const MAX_PACED_FRAMES: u32 = 600;
/// Unpaced attempts allowed on top of the paced frames per wait.
const MAX_UNPACED_ATTEMPTS: u32 = 200_000;

const NATIVE: [&str; 4] = ["windows", "cocoa", "x11", "wayland"];

fn skip(msg: &str) -> pin_testmain::Outcome {
    if require_gpu() {
        panic!("[spec_kp095_present_hook_gpu] PIN_REQUIRE_GPU=1 but {msg}");
    }
    pin_testmain::Outcome::Skipped(format!("[spec_kp095_present_hook_gpu] {msg}"))
}

/// One event, in call order, shared by the hook and the present closure.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Ev {
    Begin,
    Overlay(SurfaceRole),
    Wrap,
    End,
    Present,
}

type Log = Rc<RefCell<Vec<Ev>>>;

struct Recorder {
    log: Log,
    device: wgpu::Device,
}

impl SurfaceFrameHooks for Recorder {
    fn begin_frame(&mut self) {
        self.log.borrow_mut().push(Ev::Begin);
    }

    fn wrap_submit(&mut self, frame: wgpu::CommandBuffer) -> ArrayVec<wgpu::CommandBuffer, 3> {
        self.log.borrow_mut().push(Ev::Wrap);
        let mut v = ArrayVec::new();
        v.push(frame);
        v
    }

    fn overlay(
        &mut self,
        role: SurfaceRole,
        _queue: &wgpu::Queue,
        _encoder: &mut wgpu::CommandEncoder,
        _view: &wgpu::TextureView,
        _size_px: (u32, u32),
    ) {
        self.log.borrow_mut().push(Ev::Overlay(role));
    }

    fn end_frame(&mut self, submit: &mut dyn FnMut(wgpu::CommandBuffer)) {
        self.log.borrow_mut().push(Ev::End);
        submit(
            self.device
                .create_command_encoder(&wgpu::CommandEncoderDescriptor { label: None })
                .finish(),
        );
    }
}

fn source(
    instance: &wgpu::Instance,
    w: &sdl3::video::Window,
    index: usize,
    role: SurfaceRole,
) -> SurfaceSource {
    let (lw, lh) = w.size();
    let (pw, ph) = w.size_in_pixels();
    let mut viewports = ArrayVec::new();
    viewports.push((role, Rect::new(0, 0, lw, lh)));
    if role == SurfaceRole::Playfield {
        viewports.push((SurfaceRole::Backglass, Rect::new(0, 0, lw / 2, lw * 3 / 8)));
    }
    SurfaceSource {
        original_plan: None,
        window: index,
        viewports,
        // SAFETY: the windows outlive every SurfaceSet built from them.
        surface: unsafe { create_surface(instance, w) }.expect("create_surface"),
        logical_size: (lw, lh),
        pixel_size: (pw, ph),
        keep_alive: None,
    }
}

/// Everything one frame needs.
struct Rig {
    set: SurfaceSet,
    pump: sdl3::EventPump,
    rec: Recorder,
    lines: DebugLines,
    camera: Camera,
    /// Total closure invocations over the whole run (assertion 2e).
    calls: usize,
    /// Total `Present` log events over the whole run (assertion 2e).
    logged: usize,
}

struct Frame {
    ev: Vec<Ev>,
    st: ArrayVec<SurfaceStatus, 3>,
}

impl Rig {
    /// One `render_with_present_hook` call with its event log and statuses.
    fn frame(&mut self) -> Frame {
        while self.pump.poll_event().is_some() {}
        self.rec.log.borrow_mut().clear();
        let log = Rc::clone(&self.rec.log);
        let mut calls_now = 0usize;
        let mut on_present = || {
            calls_now += 1;
            log.borrow_mut().push(Ev::Present);
        };
        let st = self.set.render_with_present_hook(
            &self.lines,
            &self.camera,
            &mut self.rec,
            &mut on_present,
        );
        let ev = self.rec.log.borrow().clone();
        // 2e: the closure counter equals the logged Present events.
        let logged = ev.iter().filter(|e| **e == Ev::Present).count();
        assert_eq!(calls_now, logged, "closure re-entered: {ev:?} {st:?}");
        self.calls += calls_now;
        self.logged += logged;
        if !self.set.frame_paced(&st) {
            std::thread::yield_now();
        }
        Frame { ev, st }
    }
}

/// Assertions 2a and 2b (and the 2c rule) on one frame. Returns whether the
/// playfield presented and whether a secondary `Wrap` followed the `Present`.
fn check(f: &Frame) -> (bool, bool) {
    let (ev, st) = (&f.ev, &f.st);
    let presents: Vec<usize> = ev
        .iter()
        .enumerate()
        .filter(|(_, e)| **e == Ev::Present)
        .map(|(i, _)| i)
        .collect();
    assert_eq!(ev.first(), Some(&Ev::Begin), "{ev:?} {st:?}");
    assert_eq!(ev.last(), Some(&Ev::End), "{ev:?} {st:?}");
    let pf = st[0] == SurfaceStatus::Presented;
    if !pf {
        // 2a / 2c: no playfield present, no callback (a secondary may still
        // have been drawn in this frame).
        assert!(
            presents.is_empty(),
            "Present without playfield: {ev:?} {st:?}"
        );
        return (false, false);
    }
    assert_eq!(
        presents.len(),
        1,
        "expected exactly one Present: {ev:?} {st:?}"
    );
    let p = presents[0];
    let o = ev
        .iter()
        .position(|e| *e == Ev::Overlay(SurfaceRole::Playfield))
        .unwrap_or_else(|| panic!("no playfield overlay: {ev:?} {st:?}"));
    // The first Wrap after the playfield overlay is the playfield's.
    let w = o
        + 1
        + ev[o + 1..]
            .iter()
            .position(|e| *e == Ev::Wrap)
            .unwrap_or_else(|| panic!("no playfield wrap: {ev:?} {st:?}"));
    assert!(o < w && w < p, "Present not after overlay+wrap: {ev:?}");
    let end = ev.len() - 1;
    assert!(p < end, "Present not before End: {ev:?}");
    let later_wraps: Vec<usize> = ev
        .iter()
        .enumerate()
        .filter(|(i, e)| **e == Ev::Wrap && *i != w)
        .map(|(i, _)| i)
        .collect();
    for lw in &later_wraps {
        assert!(p < *lw, "Present not before secondary Wrap: {ev:?}");
    }
    // Only the playfield has an overlay.
    assert!(
        ev.iter()
            .all(|e| !matches!(e, Ev::Overlay(r) if *r != SurfaceRole::Playfield)),
        "{ev:?}"
    );
    (true, !later_wraps.is_empty())
}

fn main() {
    pin_testmain::libtest_main("spec_kp095_present_hook_gpu", run)
}

fn run() -> pin_testmain::Outcome {
    let sdl = match sdl3::init() {
        Ok(s) => s,
        Err(e) => return skip(&format!("SDL_Init: {e}")),
    };
    let video = match sdl.video() {
        Ok(v) => v,
        Err(e) => return skip(&format!("SDL video: {e}")),
    };
    let driver = video.current_video_driver();
    if !NATIVE.contains(&driver) {
        return skip(&format!(
            "SDL video driver {driver:?} has no native windows"
        ));
    }
    let mk = |title: &str, x: i32, w: u32, h: u32| {
        let mut win = video
            .window(title, w, h)
            .position(x, 64)
            .build()
            .expect("window");
        win.raise();
        win
    };
    let playfield = mk("kp095 present hook playfield", 64, 160, 240);
    let backglass = mk("kp095 present hook backglass", 288, 128, 96);
    let pump = sdl.event_pump().expect("pump");
    let opts = GpuOptions::from_env();
    let mut lines = DebugLines::new(64);
    box_lines(
        [0.1, 0.1, 0.0],
        [0.9, 0.9, 0.0],
        [0.0, 1.0, 0.0, 1.0],
        &mut lines,
    );
    let camera = Camera::ortho_top_down([0.0, 0.0], [1.0, 1.0]);
    let mut pump = Some(pump);

    for force_presenter_thread in [false, true] {
        let instance = create_instance(opts.backends);
        let sources = vec![
            source(&instance, &playfield, 0, SurfaceRole::Playfield),
            source(&instance, &backglass, 1, SurfaceRole::Backglass),
        ];
        let ctx = match GpuContext::with_instance(instance, &opts, Some(&sources[0].surface)) {
            Ok(c) => c,
            Err(e) => return skip(&e.to_string()),
        };
        let set = SurfaceSet::new(
            &ctx,
            sources,
            SurfaceOptions {
                vrr: false,
                force_presenter_thread,
            },
        )
        .expect("SurfaceSet");
        println!(
            "[spec_kp095_present_hook_gpu] {:?} on {driver}; force_presenter_thread \
             {force_presenter_thread}; choices {:?}",
            ctx.adapter_info().name,
            set.choices().collect::<Vec<_>>()
        );
        let mut rig = Rig {
            set,
            pump: pump.take().expect("pump"),
            rec: Recorder {
                log: Rc::new(RefCell::new(Vec::new())),
                device: ctx.device().clone(),
            },
            lines: std::mem::replace(&mut lines, DebugLines::new(0)),
            camera,
            calls: 0,
            logged: 0,
        };

        // REQ-LAT-003 (KP-095) 2a/2b: drive frames until at least 5 playfield
        // presents were checked, including one that also drew the secondary
        // (the first frames draw it; later ones on a redraw request).
        let (mut paced, mut unpaced) = (0u32, 0u32);
        let (mut pf_frames, mut with_secondary) = (0u32, 0u32);
        while (pf_frames < 8 || with_secondary < 1)
            && paced < MAX_PACED_FRAMES
            && unpaced < MAX_UNPACED_ATTEMPTS
        {
            if pf_frames % 3 == 2 {
                rig.set.request_redraw(SurfaceRole::Backglass);
            }
            let f = rig.frame();
            let (pf, sec) = check(&f);
            pf_frames += u32::from(pf);
            with_secondary += u32::from(sec);
            if rig.set.frame_paced(&f.st) {
                paced += 1;
            } else {
                unpaced += 1;
            }
        }
        println!(
            "[spec_kp095_present_hook_gpu] playfield frames {pf_frames}, with secondary \
             {with_secondary} ({paced} paced, {unpaced} unpaced)"
        );
        assert!(
            pf_frames >= 5,
            "playfield presented only {pf_frames} frames"
        );
        assert!(
            with_secondary >= 1,
            "no frame drew the secondary after the playfield present"
        );

        // 2c: frames where the playfield does not present (hidden). `check`
        // asserts no Present for them. A frame in which a secondary is drawn
        // while the playfield is not presenting cannot be arranged
        // deterministically on every backend (a hidden playfield also stops
        // the secondary in the existing hook test), so the secondary-only
        // case is checked only when it happens to occur.
        rig.set.handle_window_event(&WindowEvent {
            timestamp_ns: 0,
            window: 0,
            kind: WindowEventKind::Minimized,
        });
        let mut no_pf_frames = 0;
        for _ in 0..5 {
            rig.set.request_redraw(SurfaceRole::Backglass);
            let f = rig.frame();
            assert_ne!(f.st[0], SurfaceStatus::Presented, "{:?}", f.st);
            let (pf, _) = check(&f);
            assert!(!pf);
            assert!(!f.ev.contains(&Ev::Present), "{:?}", f.ev);
            no_pf_frames += 1;
        }
        assert_eq!(no_pf_frames, 5);
        rig.set.handle_window_event(&WindowEvent {
            timestamp_ns: 0,
            window: 0,
            kind: WindowEventKind::Restored,
        });

        // 2d: equivalence of render_with(NoFrameHooks) and
        // render_with_present_hook with a no-op closure in a steady state.
        let mut same = 0;
        let mut steady_seen = 0;
        for _ in 0..20 {
            while rig.pump.poll_event().is_some() {}
            let a = rig
                .set
                .render_with(&rig.lines, &rig.camera, &mut NoFrameHooks);
            if !rig.set.frame_paced(&a) {
                std::thread::yield_now();
            }
            let b = rig.set.render_with_present_hook(
                &rig.lines,
                &rig.camera,
                &mut NoFrameHooks,
                &mut || {},
            );
            if !rig.set.frame_paced(&b) {
                std::thread::yield_now();
            }
            assert_eq!(a.len(), b.len(), "{a:?} vs {b:?}");
            let steady = [SurfaceStatus::Presented, SurfaceStatus::Unchanged];
            if a.as_slice() == steady && b.as_slice() == steady {
                steady_seen += 1;
            }
            same += usize::from(a.as_slice() == b.as_slice());
        }
        println!("[spec_kp095_present_hook_gpu] steady frames {steady_seen}/20, equal {same}/20");
        assert!(steady_seen >= 8, "steady state not reached: {steady_seen}");
        assert!(same >= 8, "statuses differ too often: {same}/20");

        // 2e: closure invocations equal the logged Present events overall.
        assert_eq!(rig.calls, rig.logged);
        assert!(rig.calls >= 5);

        pump = Some(rig.pump);
        drop(rig.set);
        lines = rig.lines;
    }
    drop(backglass);
    drop(playfield);
    println!("[spec_kp095_present_hook_gpu] REQ-LAT-003 KP-095 ok");
    pin_testmain::Outcome::Passed
}
