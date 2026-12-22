//! KP-223 (#520) pause through the real sim and audio threads
//! (`spawn_threads`, no GPU) on a simulated input clock: the test moves the
//! clock by hand and only waits for conditions (R6: no wall-clock
//! assertion; every wait is bounded and fails the test when it times out).
//!
//! Requirements checked: 2 (no tick while held, the hold is re-checked at
//! least every 0.5 ms, no catch-up burst and no drop on resume), 7 (the
//! audio thread's output is exact silence while held and the mixer does not
//! advance), 12 (a pause adds no dropped tick).

use pin_app::orchestrator::pause::{PauseReason, PauseState};
use pin_app::orchestrator::{
    AUDIO_BLOCK_FRAMES, AudioConfig, AudioEngine, IdleSim, OfflineSink, Threads, ThreadsConfig,
    spawn_threads,
};
use pin_audio::mixer::{Bus, MixerConfig, Sample, SoundTrigger, trigger_ring};
use pin_audio::ssf::SsfConfig;
use pin_core::{InputEvent, SoundId, TICK_NS};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static FAKE_NOW: AtomicU64 = AtomicU64::new(1_000_000_000);

fn fake_now() -> u64 {
    FAKE_NOW.load(Ordering::SeqCst)
}

fn advance(ns: u64) {
    FAKE_NOW.fetch_add(ns, Ordering::SeqCst);
}

/// Waits (sleeping 1 ms between looks) until `cond` holds; panics after
/// 20 s so a broken build fails instead of hanging.
fn wait(what: &str, mut cond: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !cond() {
        assert!(t0.elapsed() < Duration::from_secs(20), "timed out: {what}");
        std::thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn threads_hold_while_paused_and_resume_without_a_burst() {
    let (mut stx, srx) = trigger_ring(8);
    let (sink, recording) = OfflineSink::new(4_000 * AUDIO_BLOCK_FRAMES);
    let (_in_tx, in_rx) = pin_core::spsc::channel::<InputEvent>(4);
    let mut cfg = ThreadsConfig::with_sim(Box::new(IdleSim), in_rx);
    cfg.now_ns = fake_now;
    let pause = Arc::new(PauseState::new());
    cfg.pause = Some(Arc::clone(&pause));
    cfg.audio = AudioConfig {
        sounds: Some(srx),
        samples: vec![(
            SoundId(0),
            Arc::new(Sample::constant(480_000, 0.25, 0.25)),
            Bus::Music,
        )],
        sink: Some(Box::new(sink)),
        period: Duration::from_millis(1),
        ..AudioConfig::default()
    };
    assert!(stx.send(SoundTrigger {
        sound: SoundId(0),
        gain: 1.0
    }));
    let threads: Threads = spawn_threads(cfg).unwrap();
    wait("first audio", || threads.audio_stats().mixer_frames > 0);
    assert!(recording.peak() >= 0.25);
    // At most the catch-up cap (8 ticks) per step: nothing is dropped.
    advance(5 * TICK_NS);
    wait("5 ticks", || threads.stats().sim_ticks == 5);
    advance(5 * TICK_NS);
    wait("10 ticks", || threads.stats().sim_ticks == 10);
    assert_eq!(threads.stats().sim_dropped_ticks, 0);

    // Pause: the sim acknowledges at tick 10.
    pause.set_reason(PauseReason::Manual, true);
    wait("sim holds", || pause.sim_held());
    assert_eq!(pause.sim_tick(), 10);
    let _ = pause.take_audio_peak();
    let mixer_frames = threads.audio_stats().mixer_frames;
    let frames = threads.audio_stats().frames;
    // Ten seconds of input clock pass while held.
    advance(10_000 * TICK_NS);
    let w0 = pause.hold_wakes();
    wait("50 hold wakes", || pause.hold_wakes() >= w0 + 50);
    wait("audio blocks while held", || {
        threads.audio_stats().frames >= frames + 8 * AUDIO_BLOCK_FRAMES as u64
    });
    let s = threads.stats();
    assert_eq!(s.sim_ticks, 10, "no tick while held");
    assert_eq!(s.sim_dropped_ticks, 0);
    // The engine renders silence and does not advance while held (a block
    // in flight at the pause may still count once).
    let held_mixer = threads.audio_stats().mixer_frames;
    assert!(held_mixer <= mixer_frames + AUDIO_BLOCK_FRAMES as u64);
    assert_eq!(pause.take_audio_peak(), 0.0, "exact silence while held");

    // Resume: rebased to the present, no catch-up burst, no drop.
    pause.set_reason(PauseReason::Manual, false);
    wait("sim resumes", || !pause.sim_held());
    assert_eq!(pause.sim_tick(), 10);
    advance(5 * TICK_NS);
    wait("5 more ticks", || threads.stats().sim_ticks >= 15);
    wait("audio after resume", || {
        threads.audio_stats().mixer_frames > held_mixer + AUDIO_BLOCK_FRAMES as u64
    });
    let s = threads.stats();
    assert_eq!(
        s.sim_ticks, 15,
        "exactly the ticks of the 5 ms after the resume"
    );
    assert_eq!(s.sim_dropped_ticks, 0, "the pause adds no dropped tick");
    let fin = threads.shutdown().unwrap();
    assert_eq!(fin.sim_ticks, 15);
    assert_eq!(fin.sim_dropped_ticks, 0);
}

/// Requirement 7: `AudioEngine::set_paused` makes `render_block` return an
/// all-zero 7.1 block without advancing the mixer; resuming continues.
#[test]
fn audio_engine_pause_is_exact_silence() {
    let (mut tx, rx) = trigger_ring(4);
    let samples = vec![(
        SoundId(0),
        Arc::new(Sample::constant(48_000, 0.5, -0.5)),
        Bus::Sfx,
    )];
    let mut e = AudioEngine::new(
        SsfConfig::default(),
        MixerConfig::default(),
        Some(rx),
        &samples,
    );
    assert!(tx.send(SoundTrigger {
        sound: SoundId(0),
        gain: 1.0
    }));
    assert!(e.render_block().iter().any(|v| *v != 0.0));
    let frames = e.mixer().frames_rendered();
    e.set_paused(true);
    assert!(e.is_paused() && e.mixer().is_paused());
    for _ in 0..4 {
        assert!(e.render_block().iter().all(|v| v.to_bits() == 0));
        assert_eq!(
            e.block().len(),
            AUDIO_BLOCK_FRAMES * pin_audio::ssf::CHANNELS
        );
    }
    assert_eq!(e.mixer().frames_rendered(), frames);
    assert_eq!(e.active_voices(), 1);
    e.set_paused(false);
    assert!(e.render_block().iter().any(|v| *v != 0.0));
    assert_eq!(
        e.mixer().frames_rendered(),
        frames + AUDIO_BLOCK_FRAMES as u64
    );
}
