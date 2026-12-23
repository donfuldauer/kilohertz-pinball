//! The telemetry stream over a pause, through the real sim and sender
//! threads on a hand-moved input clock: no coil stays driven while the
//! simulation is held, and the outputs match the simulation again after the
//! resume. Every wait is for a condition or a datagram and is bounded.
mod support;

use pin_app::orchestrator::pause::{PauseReason, PauseState};
use pin_app::orchestrator::{
    TelemetryFeed, Threads, ThreadsConfig, load_app_table, open_telemetry, spawn_threads,
};
use pin_audio::mixer::MixerConfig;
use pin_audio::telemetry::{TelemetryKind, decode_datagram};
use pin_core::input::{CabinetInput, InputEvent};
use pin_core::sim::TICK_NS;
use std::collections::BTreeSet;
use std::net::UdpSocket;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static NOW: AtomicU64 = AtomicU64::new(1_000_000_000);

fn now() -> u64 {
    NOW.load(Ordering::SeqCst)
}

/// Waits until `cond` holds; panics after 30 s so a broken build fails
/// instead of hanging.
fn wait(what: &str, mut cond: impl FnMut() -> bool) {
    let t0 = Instant::now();
    while !cond() {
        assert!(t0.elapsed() < Duration::from_secs(30), "timed out: {what}");
        std::thread::sleep(Duration::from_micros(100));
    }
}

/// Runs `n` ticks one at a time.
fn run(threads: &Threads, n: u64) {
    for _ in 0..n {
        let want = threads.stats().sim_ticks + 1;
        NOW.fetch_add(TICK_NS, Ordering::SeqCst);
        wait("tick", || threads.stats().sim_ticks >= want);
    }
}

/// A listener keeping the coil mirror of protocol §6 (loopback keeps the
/// datagrams in order; an older tick than the newest one fails the test).
struct Listener {
    sock: UdpSocket,
    on: BTreeSet<u16>,
    tick: u64,
    full_tick: Option<u64>,
}

impl Listener {
    fn bind() -> Listener {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        Listener {
            sock,
            on: BTreeSet::new(),
            tick: 0,
            full_tick: None,
        }
    }

    /// Applies datagrams until `done`; panics when none arrives for 5 s.
    fn until(&mut self, what: &str, done: impl Fn(&Listener) -> bool) {
        let mut buf = [0u8; 2048];
        while !done(self) {
            let len = self
                .sock
                .recv(&mut buf)
                .unwrap_or_else(|e| panic!("{what}: {e}; coils on: {:?}", self.on));
            let (h, entries) = decode_datagram(&buf[..len]).unwrap();
            assert!(h.tick >= self.tick, "tick went backwards");
            self.tick = h.tick;
            if h.is_full_state() {
                self.full_tick = Some(h.tick);
            }
            for e in entries.iter().filter(|e| e.kind == TelemetryKind::Coil) {
                if e.value >= 0.5 {
                    self.on.insert(e.id);
                } else {
                    self.on.remove(&e.id);
                }
            }
        }
    }
}

#[test]
fn pausing_turns_held_coils_off_and_resuming_restores_them() {
    let dir = support::greybox_bundle().to_path_buf();
    support::on_big_stack(move || {
        let mut app = load_app_table(&dir, MixerConfig::default()).unwrap();
        let coil = {
            let m = &app.manifest;
            let f = m.flippers.iter().find(|f| f.id.contains("left")).unwrap();
            m.coils.iter().find(|c| c.id == f.coil).unwrap().number
        };
        let mut listener = Listener::bind();
        let addr = listener.sock.local_addr().unwrap().to_string();
        let (tx, link) = open_telemetry(&addr).unwrap();
        let feed = TelemetryFeed::new(tx, app.telemetry_map.clone());
        let hold = feed.hold();
        app.sim.set_telemetry(feed);
        let (mut input, input_rx) = pin_core::spsc::channel::<InputEvent>(16);
        let mut cfg = ThreadsConfig::with_sim(Box::new(app.sim), input_rx);
        cfg.now_ns = now;
        let pause = Arc::new(PauseState::new());
        cfg.pause = Some(Arc::clone(&pause));
        cfg.telemetry_hold = Some(hold);
        // Held and released once first: the sim thread has then read the
        // hand-moved clock, so it misses no advance below.
        pause.set_reason(PauseReason::Manual, true);
        let threads = spawn_threads(cfg).unwrap();
        wait("held at start", || pause.sim_held());
        pause.set_reason(PauseReason::Manual, false);
        wait("released at start", || !pause.sim_held());

        run(&threads, 20);
        input
            .push(InputEvent::button(now(), CabinetInput::LeftFlipper, true))
            .unwrap();
        run(&threads, 20);
        listener.until("flipper coil on", |l| l.on.contains(&coil));

        // Pause again without a tick in between, too: the button stays held
        // through both.
        for ticks_between in [1, 0, 1] {
            pause.set_reason(PauseReason::Manual, true);
            wait("sim held", || pause.sim_held());
            let held_at = pause.sim_tick();
            listener.until("coils off while paused", |l| l.on.is_empty());
            assert!(listener.tick <= held_at, "the off state is not ahead");
            pause.set_reason(PauseReason::Manual, false);
            wait("sim resumed", || !pause.sim_held());
            if ticks_between > 0 {
                run(&threads, ticks_between);
                listener.until("coil on after the resume", |l| l.on.contains(&coil));
                assert_eq!(listener.full_tick, Some(held_at + 1), "full state");
            }
        }
        threads.shutdown().unwrap();
        link.stop();
    });
}
