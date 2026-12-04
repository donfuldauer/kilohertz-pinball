//! #236 (KP-111), SPEC §4 Subphase 3.3 (mixer), D5, D25, D31: a table whose
//! manifest has a music-bus sound loads it as a streamed track (charged by
//! ring bytes, never by decoded length) and the audio engine and the real
//! audio thread play it through the offline sink exactly like the full
//! decode. Simulated scheduling only: no sleeps, no wall-clock assertions.

mod support;

use pin_app::orchestrator::{
    AUDIO_BLOCK_FRAMES, AudioConfig, AudioEngine, AudioSink, IdleSim, IoReply, IoRequest, IoWorker,
    LoadedApp, OfflineSink, ThreadsConfig, load_app_table, load_app_table_with_budget,
    spawn_threads, validate_table,
};
use pin_audio::mixer::{
    Bus, DecodeBudget, MixerConfig, STREAM_RING_FRAMES, SoundTrigger, decode, trigger_ring,
};
use pin_audio::ssf::{CH_FL, CH_FR, CHANNELS, SsfConfig};
use pin_core::SoundId;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use support::{greybox_bundle, on_big_stack, scratch};

const RATE: u32 = 48_000;
const MUSIC_FRAMES: usize = 480_000;
const MUSIC_BYTES: u64 = MUSIC_FRAMES as u64 * 4;
const MIB: u64 = 1 << 20;

fn wav(frames: usize) -> Vec<u8> {
    let data = (frames * 2) as u32;
    let mut b = Vec::new();
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&RATE.to_le_bytes());
    b.extend_from_slice(&(RATE * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data.to_le_bytes());
    for k in 0..frames {
        b.extend_from_slice(&(((k * 37) % 20_000) as i16 - 10_000).to_le_bytes());
    }
    b
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        let t = to.join(e.file_name());
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &t);
        } else {
            std::fs::copy(e.path(), &t).unwrap();
        }
    }
}

/// Grey-box copy plus one `music_main` sound on `bus`.
fn bundle(tag: &str, bus: &str) -> PathBuf {
    let dir = scratch(tag);
    copy_dir(greybox_bundle(), &dir);
    let mut toml = std::fs::read_to_string(dir.join("table.toml")).unwrap();
    toml.push_str(&format!(
        "\n[[sounds]]\nid = \"music_main\"\nfile = \"audio/music_main.wav\"\nbus = \"{bus}\"\n"
    ));
    std::fs::write(dir.join("table.toml"), toml).unwrap();
    std::fs::write(dir.join("audio/music_main.wav"), wav(MUSIC_FRAMES)).unwrap();
    dir
}

fn music_id(dir: &Path) -> SoundId {
    validate_table(dir)
        .unwrap()
        .table
        .ids
        .sound("music_main")
        .unwrap()
}

fn load(dir: &Path, budget: u64) -> LoadedApp {
    load_app_table_with_budget(dir, MixerConfig::default(), budget).unwrap()
}

fn sfx_bytes(app: &LoadedApp) -> u64 {
    app.samples.iter().map(|s| s.1.bytes()).sum()
}

/// SPEC §4 3.3, D25, #236: the music-bus sound is a stream, not a sample.
#[test]
fn music_sound_loads_as_a_stream_not_a_decode() {
    let dir = bundle("kp111_streamed", "music");
    on_big_stack(move || {
        let id = music_id(&dir);
        let app = load(&dir, DecodeBudget::DEFAULT_BYTES);
        assert_eq!(app.streams.len(), 1);
        assert_eq!(app.streams[0].0, id);
        assert_eq!(app.samples.len(), 2);
        assert!(app.samples.iter().all(|s| s.0 != id));
        // The default-budget entry point agrees.
        let app = load_app_table(&dir, MixerConfig::default()).unwrap();
        assert_eq!((app.streams.len(), app.samples.len()), (1, 2));
    });
}

/// SPEC §4 3.3, D25, #236: a 1 MiB budget is charged the ring, not the
/// 1.92 MB decoded length; the same file on the sfx bus does not fit.
#[test]
fn budget_is_charged_by_ring_bytes_not_decoded_length() {
    let dir = bundle("kp111_ringbytes", "music");
    let sfx_dir = bundle("kp111_ringbytes_sfx", "sfx");
    on_big_stack(move || {
        let app = load(&dir, MIB);
        assert_eq!(app.streams.len(), 1);
        assert_eq!(app.samples.len(), 2);
        let t = &app.streams[0].1;
        assert_eq!(t.ring_bytes(), t.ring_frames() as u64 * 4);
        assert!(t.ring_frames() <= STREAM_RING_FRAMES);
        assert!(t.ring_bytes() < MUSIC_BYTES);
        assert!(sfx_bytes(&app) + t.ring_bytes() <= MIB);

        let ctl = load(&sfx_dir, MIB);
        assert_eq!(ctl.samples.len(), 2, "sfx-bus copy does not fit 1 MiB");
        assert!(ctl.streams.is_empty());
    });
}

/// SPEC §4 3.3, D25, #236: budget 0 loads nothing but the load succeeds; the
/// boundary is exactly sfx bytes plus ring bytes.
#[test]
fn budget_exhaustion_and_exact_boundary() {
    let dir = bundle("kp111_boundary", "music");
    on_big_stack(move || {
        let zero = load(&dir, 0);
        assert!(zero.streams.is_empty());
        assert!(zero.samples.is_empty());

        let full = load(&dir, DecodeBudget::DEFAULT_BYTES);
        let exact = sfx_bytes(&full) + full.streams[0].1.ring_bytes();
        let at = load(&dir, exact);
        assert_eq!((at.streams.len(), at.samples.len()), (1, 2));
        let under = load(&dir, exact - 1);
        assert!(under.streams.is_empty(), "one byte short of the ring");
    });
}

fn render_all(
    mut engine: AudioEngine,
    handle: Option<pin_audio::mixer::StreamHandle>,
    blocks: usize,
) -> (Vec<f32>, usize, u64) {
    let (mut sink, rec) = OfflineSink::new(blocks * AUDIO_BLOCK_FRAMES);
    for _ in 0..blocks {
        if let Some(h) = &handle {
            h.wait_filled();
        }
        let b = engine.render_block();
        sink.write(b, CHANNELS);
    }
    (
        rec.samples(),
        engine.mixer().active_voices(Bus::Music),
        engine.mixer().stream_underruns(),
    )
}

/// SPEC §4 3.3, D31, #130: the streamed track renders bit-identically to the
/// resident full decode through the engine and the offline sink.
#[test]
fn engine_plays_the_stream_bit_identical_to_the_full_decode() {
    let dir = bundle("kp111_engine", "music");
    on_big_stack(move || {
        let id = music_id(&dir);
        let app = load(&dir, DecodeBudget::DEFAULT_BYTES);
        let bytes = std::fs::read(dir.join("audio/music_main.wav")).unwrap();
        let full = decode(&bytes, RATE).unwrap();
        assert_eq!(full.frames(), MUSIC_FRAMES);

        let (mut tx, rx) = trigger_ring(4);
        assert!(tx.send(SoundTrigger {
            sound: id,
            gain: 1.0
        }));
        let handle = app.streams[0].1.handle();
        let engine = AudioEngine::new(
            SsfConfig::default(),
            MixerConfig::default(),
            Some(rx),
            &app.samples,
        )
        .with_streams(app.streams);
        let (got, voices, underruns) = render_all(engine, Some(handle), 8);
        assert_eq!(voices, 1);
        assert_eq!(underruns, 0);

        let (mut tx, rx) = trigger_ring(4);
        assert!(tx.send(SoundTrigger {
            sound: id,
            gain: 1.0
        }));
        let reference = AudioEngine::new(
            SsfConfig::default(),
            MixerConfig::default(),
            Some(rx),
            &[(id, Arc::new(full), Bus::Music)],
        );
        let (want, rvoices, _) = render_all(reference, None, 8);
        assert_eq!(rvoices, 1);
        assert_eq!(got.len(), 8 * AUDIO_BLOCK_FRAMES * CHANNELS);
        assert_eq!(got.len(), want.len());
        assert!(
            got.iter()
                .zip(&want)
                .all(|(a, b)| a.to_bits() == b.to_bits()),
            "streamed output differs from full decode"
        );
        let front_peak = got
            .chunks_exact(CHANNELS)
            .fold(0.0f32, |m, f| m.max(f[CH_FL].abs()).max(f[CH_FR].abs()));
        assert!(front_peak > 0.0, "music is audible");
    });
}

/// SPEC §4 3.3, D5, #236: the real audio thread plays the streamed music
/// into the offline sink.
#[test]
fn audio_thread_plays_the_stream() {
    let dir = bundle("kp111_thread", "music");
    on_big_stack(move || {
        let id = music_id(&dir);
        let app = load(&dir, DecodeBudget::DEFAULT_BYTES);
        let handle = app.streams[0].1.handle();
        handle.wait_filled();
        let (mut stx, srx) = trigger_ring(4);
        let (sink, recording) = OfflineSink::new(64 * AUDIO_BLOCK_FRAMES);
        let (_in_tx, in_rx) = pin_core::spsc::channel(4);
        let mut cfg = ThreadsConfig::with_sim(Box::new(IdleSim), in_rx);
        cfg.audio = AudioConfig {
            sounds: Some(srx),
            samples: app.samples,
            streams: app.streams,
            sink: Some(Box::new(sink)),
            ..AudioConfig::default()
        };
        assert!(stx.send(SoundTrigger {
            sound: id,
            gain: 1.0
        }));
        let threads = spawn_threads(cfg).unwrap();
        while !(threads.audio_stats().mixer_peak_voices >= 1
            && threads.audio_stats().frames >= 2 * AUDIO_BLOCK_FRAMES as u64)
        {
            std::thread::yield_now();
        }
        threads.shutdown().unwrap();
        let peak = recording
            .samples()
            .chunks_exact(CHANNELS)
            .fold(0.0f32, |m, f| m.max(f[CH_FL].abs()).max(f[CH_FR].abs()));
        assert!(peak > 0.0, "front channels carry the music");
    });
}

/// SPEC §4 3.3, #236: the app's real load path (the I/O worker) yields the
/// stream too.
#[test]
fn io_worker_load_yields_the_stream() {
    let dir = bundle("kp111_io", "music");
    on_big_stack(move || {
        let w = IoWorker::spawn(MixerConfig::default());
        w.request(IoRequest::Load {
            id: 1,
            path: dir.clone(),
        });
        match w.recv() {
            Some(IoReply::Loaded { id, path, app }) => {
                assert_eq!((id, path.as_path()), (1, dir.as_path()));
                assert_eq!((app.streams.len(), app.samples.len()), (1, 2));
            }
            other => panic!("expected Loaded, got {other:?}"),
        }
    });
}

/// SPEC §4 3.3, #236: a table without music keeps its resident sounds and has
/// no streams.
#[test]
fn table_without_music_has_no_streams() {
    let dir = greybox_bundle().to_path_buf();
    on_big_stack(move || {
        let app = load(&dir, DecodeBudget::DEFAULT_BYTES);
        assert!(app.streams.is_empty());
        assert_eq!(app.samples.len(), 2);
    });
}
