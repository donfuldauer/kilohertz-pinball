//! The audio thread's engine and output (Subphase 6.0 wiring).
//!
//! * [`AudioEngine`]: one block at a time, the 3.3 [`Mixer`] (sound
//!   triggers from the sim's `HostCommandQueue::sounds`, through the
//!   wait-free [`SoundSender`](pin_audio::mixer::SoundSender) ring that
//!   [`TableSim`](super::TableSim) feeds) renders stereo, the 3.4
//!   [`SsfMixer`] renders the exciter channels from the haptic impulses, and
//!   [`SsfMixer::render_with_stereo`] combines both into one interleaved 7.1
//!   block (stereo on FL/FR, exciters on SL/SR/BL/BR).
//! * [`AudioSink`]: where the blocks go. [`NullSink`] discards them,
//!   [`OfflineSink`] records them into memory (tests, D31: audio renders
//!   offline), [`DeviceSink`] pushes them to an SDL3 playback stream
//!   opened on the main thread ([`DeviceStream::open`]; SDL converts 7.1 to
//!   the device's channel layout). No device, or `--headless`, falls back
//!   to [`NullSink`].
//! * [`table_samples`]: decodes the table's `[[sounds]]` from the validated
//!   bundle snapshot for [`Mixer::register`]; [`table_audio`] does the same
//!   but opens music-bus sounds as streamed tracks
//!   ([`Mixer::register_stream`], [`AudioEngine::with_streams`]), so a
//!   music track costs one ring of the decoded-audio budget instead of its
//!   decoded length.
//! * UDP telemetry (SPEC §4 3.4, `docs/TELEMETRY_PROTOCOL.md`, KP-006):
//!   [`TelemetryFeed`] runs on the sim thread inside
//!   [`TableSim`](super::TableSim): each tick it fills a [`TelemetryState`]
//!   from the snapshot and the sim's state ([`TelemetrySources`]) through a
//!   [`TelemetryMap`] (table `number`s on the wire, interned ids inside),
//!   encodes it and pushes the datagrams through the wait-free ring that
//!   [`open_telemetry`] created; the sender thread behind the returned
//!   [`TelemetryLink`] owns the socket.

use super::table::ValidatedTable;
use pin_assets::IdKind;
use pin_audio::mixer::{
    Bus, DecodeBudget, DecodeError, Mixer, MixerConfig, STREAM_RING_FRAMES, Sample, SoundReceiver,
    StreamedTrack, decode_with_budget, open_stream, trigger_ring,
};
use pin_audio::pacing::{OutputClock, Pacing, PullLog, decide_warming, warming};
use pin_audio::report::{MixTiming, OutputReport};
use pin_audio::ssf::{CHANNELS, SsfConfig, SsfMixer};
use pin_audio::telemetry::{
    DEFAULT_TELEMETRY_RING_CAPACITY, DatagramBatch, GI_COUNT, HapticsTelemetryEvent, MAGNET_COUNT,
    TelemetryEncoder, TelemetrySenderHandle, TelemetryState, TelemetryTx, telemetry_channel,
};
use pin_core::FrameStateSnapshot;
use pin_core::SoundId;
use pin_core::haptics::HapticEvent;
use pin_core::schema::table::{LampKind, TableManifest};
use std::net::{SocketAddr, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

/// Frames the audio thread renders per block (5 ms at 48 kHz). A whole
/// number of 1 ms ticks, and a common 10 ms device period is two blocks, so
/// a top-up before a pull ([`DeviceSink`]) leaves nothing over: a block
/// written just before a pull starts at the pull's first frame.
pub const AUDIO_BLOCK_FRAMES: usize = 240;

/// A sound registered with the mixer: id, decoded sample, bus.
pub type RegisteredSound = (SoundId, Arc<Sample>, Bus);

/// Decodes every `[[sounds]]` entry of `checked` from its bundle snapshot
/// at `sample_rate`, in manifest order, against one
/// [`DecodeBudget::new`]`(decoded_budget_bytes)` for the whole table (the
/// player's `audio.decoded_budget_mib` setting, SPEC §4 4.4; D25).
///
/// Returns the sounds in id order and exactly one message per sound that
/// could not be read or decoded; that sound stays silent and the load goes
/// on. Sounds that fit keep their charge, so once the budget is spent every
/// later sound that does not fit fails with
/// `sound <id> (<file>): decoded-audio budget of <N> MiB exhausted; raise
/// audio.decoded_budget_mib` (`N = decoded_budget_bytes >> 20`); a failed
/// decode leaves nothing charged.
pub fn table_samples(
    checked: &ValidatedTable,
    sample_rate: u32,
    decoded_budget_bytes: u64,
) -> (Vec<RegisteredSound>, Vec<String>) {
    let budget = DecodeBudget::new(decoded_budget_bytes);
    let mut out = Vec::new();
    let mut errors = Vec::new();
    for def in &checked.table.manifest.sounds {
        let Some(id) = checked
            .table
            .ids
            .entries(IdKind::Sound)
            .iter()
            .find(|(n, _)| *n == def.id)
            .map(|&(_, i)| SoundId(i))
        else {
            errors.push(format!("sound {}: no id", def.id));
            continue;
        };
        let sample = checked
            .snapshot
            .read(&def.file)
            .map_err(|e| e.to_string())
            .and_then(|b| {
                decode_with_budget(&b, sample_rate, &budget).map_err(|e| match e {
                    DecodeError::BudgetExhausted => format!(
                        "decoded-audio budget of {} MiB exhausted; raise audio.decoded_budget_mib",
                        decoded_budget_bytes >> 20
                    ),
                    other => format!("{other:?}"),
                })
            });
        match sample {
            Ok(s) => out.push((id, Arc::new(s), Bus::from(def.bus))),
            Err(e) => errors.push(format!("sound {} ({}): {e}", def.id, def.file)),
        }
    }
    out.sort_by_key(|(id, _, _)| id.0);
    (out, errors)
}

/// The table's sounds as [`table_audio`] loads them: resident samples,
/// streamed music tracks and one message per sound that failed.
pub struct TableAudio {
    /// Decoded callouts, effects and seekable timeline samples, in id order.
    pub samples: Vec<RegisteredSound>,
    /// Music-bus sounds, streamed from their compressed bytes
    /// ([`open_stream`]), in manifest order.
    pub streams: Vec<(SoundId, StreamedTrack)>,
    /// One message per sound that could not be read, opened or decoded, in
    /// manifest order (same wording as [`table_samples`]).
    pub errors: Vec<String>,
}

/// [`table_samples`], except that sounds on the music bus are opened as
/// streamed tracks (`open_stream(bytes, sample_rate, STREAM_RING_FRAMES,
/// budget)`) instead of being decoded whole. The exception is music used in
/// a scene timeline: it needs independent seekable playheads for offset,
/// looping and crossfades. Decode these once under the same budget as
/// effects. Oversized or invalid assets report a warning and stay silent.
/// Non-timeline music retains its stream, rewind and underrun behavior.
/// One shared
/// [`DecodeBudget::new`]`(decoded_budget_bytes)` covers the table: each
/// streamed track is charged its ring
/// ([`StreamedTrack::ring_bytes`]), each resident sound its
/// [`Sample::bytes`]. Sounds are processed in manifest order; errors use
/// the same strings as [`table_samples`] (`sound <id> (<file>): ...`, the
/// budget message naming `audio.decoded_budget_mib`).
pub fn table_audio(
    checked: &ValidatedTable,
    sample_rate: u32,
    decoded_budget_bytes: u64,
) -> TableAudio {
    let timeline = pin_render::displays::SceneLibrary::load(&checked.table.manifest.scenes, |p| {
        checked.snapshot.read(p).map_err(|e| e.to_string())
    })
    .ok()
    .and_then(|library| crate::scene_audio::compile(&checked.table, &library).ok())
    .unwrap_or_default();
    audio_for_timeline(checked, sample_rate, decoded_budget_bytes, &timeline)
}

pub(super) fn audio_for_timeline(
    checked: &ValidatedTable,
    sample_rate: u32,
    decoded_budget_bytes: u64,
    timeline: &pin_audio::scene::Scheduler,
) -> TableAudio {
    let budget = Arc::new(DecodeBudget::new(decoded_budget_bytes));
    let message = |e: DecodeError| match e {
        DecodeError::BudgetExhausted => format!(
            "decoded-audio budget of {} MiB exhausted; raise audio.decoded_budget_mib",
            decoded_budget_bytes >> 20
        ),
        other => format!("{other:?}"),
    };
    let mut audio = TableAudio {
        samples: Vec::new(),
        streams: Vec::new(),
        errors: Vec::new(),
    };
    for def in &checked.table.manifest.sounds {
        let Some(id) = checked
            .table
            .ids
            .entries(IdKind::Sound)
            .iter()
            .find(|(n, _)| *n == def.id)
            .map(|&(_, i)| SoundId(i))
        else {
            audio.errors.push(format!("sound {}: no id", def.id));
            continue;
        };
        let bus = Bus::from(def.bus);
        let loaded = checked
            .snapshot
            .read(&def.file)
            .map_err(|e| e.to_string())
            .and_then(|b| {
                if bus == Bus::Music && !timeline.uses_sound(id) {
                    open_stream(b, sample_rate, STREAM_RING_FRAMES, &budget)
                        .map(|t| audio.streams.push((id, t)))
                        .map_err(message)
                } else {
                    decode_with_budget(&b, sample_rate, &budget)
                        .map(|s| audio.samples.push((id, Arc::new(s), bus)))
                        .map_err(message)
                }
            });
        if let Err(e) = loaded {
            audio
                .errors
                .push(format!("sound {} ({}): {e}", def.id, def.file));
        }
    }
    audio.samples.sort_by_key(|(id, _, _)| id.0);
    audio
}

/// The audio thread's mixing state: the 3.3 mixer and the SSF exciter
/// mixer combined into interleaved 7.1 blocks of [`AUDIO_BLOCK_FRAMES`].
/// All buffers are allocated in [`new`](Self::new);
/// [`render_block`](Self::render_block) never allocates.
pub struct AudioEngine {
    ssf: SsfMixer,
    mixer: Mixer,
    stereo: Vec<f32>,
    block: Vec<f32>,
    peak_voices: usize,
}

impl AudioEngine {
    /// An engine whose mixer takes its triggers from `sounds` (`None`: no
    /// trigger source, the mixer stays silent) and plays `samples`.
    pub fn new(
        ssf: SsfConfig,
        mixer: MixerConfig,
        sounds: Option<SoundReceiver>,
        samples: &[RegisteredSound],
    ) -> AudioEngine {
        let rx = sounds.unwrap_or_else(|| trigger_ring(1).1);
        let mut mixer = Mixer::new(mixer, rx);
        for (id, s, bus) in samples {
            mixer.register(*id, Arc::clone(s), *bus);
        }
        AudioEngine {
            ssf: SsfMixer::new(ssf),
            mixer,
            stereo: vec![0.0; AUDIO_BLOCK_FRAMES * 2],
            block: vec![0.0; AUDIO_BLOCK_FRAMES * CHANNELS],
            peak_voices: 0,
        }
    }

    /// Registers each streamed track (`table_audio`) on [`Bus::Music`]
    /// (load time only: allocates). Call before the first
    /// [`render_block`](Self::render_block).
    #[must_use]
    pub fn with_streams(mut self, streams: Vec<(SoundId, StreamedTrack)>) -> AudioEngine {
        for (id, track) in streams {
            // Music is the one bus `register_stream` accepts.
            let _ = self.mixer.register_stream(id, track, Bus::Music);
        }
        self
    }

    /// Registers the playfield position `[x, y]` (mm, the
    /// [`SsfConfig::playfield_mm`] frame) of each haptic source id with the
    /// SSF exciter mixer, so its impulses are panned there instead of at
    /// the playfield centre (load time only: allocates). Call before the
    /// first [`render_block`](Self::render_block).
    #[must_use]
    pub fn with_source_positions(mut self, positions: &[(u16, [f32; 2])]) -> AudioEngine {
        for &(source, [x, y]) in positions {
            self.ssf.set_source_position(source, x, y);
        }
        self
    }

    /// Feeds one haptic impulse to the SSF exciter mixer.
    pub fn feed_haptic(&mut self, e: HapticEvent) {
        self.ssf.feed(e);
    }

    /// Renders the next block: the mixer (draining every pending sound
    /// trigger first) into stereo, then the SSF channels with the stereo on
    /// FL/FR. Returns the interleaved 7.1 block ([`CHANNELS`] per frame).
    pub fn render_block(&mut self) -> &[f32] {
        self.mixer.render(&mut self.stereo);
        self.peak_voices = self.peak_voices.max(self.active_voices());
        self.ssf.render_with_stereo(&self.stereo, &mut self.block);
        &self.block
    }

    /// The last rendered block.
    pub fn block(&self) -> &[f32] {
        &self.block
    }

    /// Voices playing on all mixer buses now.
    pub fn active_voices(&self) -> usize {
        Bus::ALL.iter().map(|&b| self.mixer.active_voices(b)).sum()
    }

    /// Most mixer voices seen still playing at the end of a block (a voice
    /// that starts and ends within one block is not counted).
    pub fn peak_voices(&self) -> usize {
        self.peak_voices
    }

    /// The 3.3 mixer.
    pub fn mixer(&self) -> &Mixer {
        &self.mixer
    }

    /// The SSF exciter mixer.
    pub fn ssf(&self) -> &SsfMixer {
        &self.ssf
    }
}

/// The SSF playfield rectangle `[x_min, x_max, y_min, y_max]` (mm) of a
/// table whose plan bounds are `(min, max)` in metres
/// ([`TableVisuals::bounds`](super::TableVisuals::bounds)), so source
/// positions in the table frame pan across the exciters. A degenerate or
/// non-finite rectangle keeps the [`SsfConfig`] default.
pub fn ssf_playfield_mm(bounds: ([f32; 3], [f32; 3])) -> [f32; 4] {
    let (a, b) = bounds;
    let r = [a[0], b[0], a[1], b[1]].map(|v| v * 1000.0);
    if r.iter().all(|v| v.is_finite()) && r[1] > r[0] && r[3] > r[2] {
        r
    } else {
        SsfConfig::default().playfield_mm
    }
}

/// Where the audio thread sends its 7.1 blocks.
pub trait AudioSink: Send {
    /// Short name for logs (`null`, `offline`, `device`).
    fn name(&self) -> &'static str;

    /// `true` for a sink that paces the audio thread (a device): the thread
    /// then renders while [`wants_block`](Self::wants_block) says so.
    /// Unpaced sinks get one block per audio-thread period.
    fn paced(&self) -> bool {
        false
    }

    /// For a paced sink: whether it has room for another block now.
    fn wants_block(&mut self) -> bool {
        true
    }

    /// Takes one interleaved block of `channels` channels.
    fn write(&mut self, block: &[f32], channels: usize);

    /// Reporting only: the block just written consumed `commands` pending
    /// sound commands ([`Mixer::pending_immediate`] before the render). A
    /// device sink records its command-to-mix timing
    /// ([`pin_audio::report::MixTiming`]); the default does nothing.
    fn mixed(&mut self, _commands: usize) {}

    /// Reporting only: the audio thread woke and `pending` sound commands
    /// were waiting ([`Mixer::pending_immediate`]). A device sink stamps
    /// the last wake with none pending (the bound of the next commands);
    /// the default does nothing.
    fn woke(&mut self, _pending: usize) {}

    /// For a paced sink: how long the audio thread may sleep before it
    /// checks [`wants_block`](Self::wants_block) again (precise sleep, at
    /// most the thread's period). `None` (the default): park for the
    /// period.
    fn wait_hint(&mut self) -> Option<Duration> {
        None
    }
}

/// Discards every block (headless, or no output device), counting frames.
#[derive(Debug, Default)]
pub struct NullSink {
    frames: u64,
}

impl NullSink {
    /// Frames written so far.
    pub fn frames(&self) -> u64 {
        self.frames
    }
}

impl AudioSink for NullSink {
    fn name(&self) -> &'static str {
        "null"
    }

    fn write(&mut self, block: &[f32], channels: usize) {
        self.frames += (block.len() / channels.max(1)) as u64;
    }
}

/// The shared buffer of an [`OfflineSink`]: read it after the audio thread
/// was joined (or at any time; a mutex guards it — on the audio thread,
/// never on the sim thread).
#[derive(Clone, Debug, Default)]
pub struct OfflineRecording {
    data: Arc<Mutex<Vec<f32>>>,
}

impl OfflineRecording {
    /// A copy of the recorded interleaved samples.
    pub fn samples(&self) -> Vec<f32> {
        self.data
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Largest absolute sample recorded so far.
    pub fn peak(&self) -> f32 {
        self.data
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .fold(0.0f32, |m, &x| m.max(x.abs()))
    }
}

/// Records blocks into memory, up to a fixed number of frames (the rest is
/// dropped). Unpaced.
#[derive(Debug)]
pub struct OfflineSink {
    data: Arc<Mutex<Vec<f32>>>,
    max_samples: usize,
    channels: usize,
}

impl OfflineSink {
    /// A sink keeping at most `max_frames` frames of [`CHANNELS`] channels,
    /// and the handle to read them.
    pub fn new(max_frames: usize) -> (OfflineSink, OfflineRecording) {
        let max_samples = max_frames.saturating_mul(CHANNELS);
        let data = Arc::new(Mutex::new(Vec::with_capacity(max_samples)));
        (
            OfflineSink {
                data: Arc::clone(&data),
                max_samples,
                channels: CHANNELS,
            },
            OfflineRecording { data },
        )
    }
}

impl AudioSink for OfflineSink {
    fn name(&self) -> &'static str {
        "offline"
    }

    fn write(&mut self, block: &[f32], channels: usize) {
        if channels != self.channels {
            return;
        }
        let mut d = self.data.lock().unwrap_or_else(PoisonError::into_inner);
        let room = self.max_samples.saturating_sub(d.len());
        d.extend_from_slice(&block[..block.len().min(room)]);
    }
}

/// Raw SDL stream pointer shared by [`DeviceStream`] (main thread) and
/// [`DeviceSink`] (audio thread).
struct RawStream(*mut sdl3::sys::audio::SDL_AudioStream);

// SAFETY: SDL3 audio streams are thread-safe (every SDL_AudioStream call
// takes the stream's own lock); the pointer is only used while the
// `DeviceStream` that owns it is alive (see `DeviceStream`'s `Drop`).
unsafe impl Send for RawStream {}
unsafe impl Sync for RawStream {}

/// The owner of an SDL3 playback stream (main thread: SDL objects are
/// created and destroyed there). Keep it alive until the audio thread was
/// joined; if its [`DeviceSink`] still exists when it drops, the stream is
/// deliberately leaked instead of destroyed under the sink.
pub struct DeviceStream {
    owner: Option<sdl3::audio::AudioStreamOwner>,
    shared: Arc<RawStream>,
    report: OutputReport,
    timing: Arc<MixTiming>,
    pulls: Arc<PullLog>,
}

/// Queued audio a [`DeviceSink`] keeps in the device stream, in blocks,
/// while it has not seen the device pull yet (20 ms at 48 kHz).
pub const DEVICE_QUEUE_BLOCKS: usize = 4;

/// How long before the device's predicted pull a [`DeviceSink`] tops the
/// stream up: the margin for a late audio-thread wake. A command issued
/// inside this window waits for the following pull, so each millisecond
/// here adds about one to the median command-to-output latency.
pub const DEVICE_LEAD: Duration = Duration::from_micros(4_000);

/// Frames a [`DeviceSink`] keeps beyond one device pull when it tops up
/// (none: a margin here would delay every block by its length, while the
/// lead only delays commands issued inside it).
pub const DEVICE_CUSHION_FRAMES: usize = 0;

/// Longest sleep of the audio thread between two checks of a device sink.
pub const DEVICE_POLL: Duration = Duration::from_millis(1);

/// The device's pull callback (SDL's device thread, stream lock held):
/// logs the pull's time and size. Atomics only.
unsafe extern "C" fn log_pull(
    userdata: *mut core::ffi::c_void,
    _stream: *mut sdl3::sys::audio::SDL_AudioStream,
    additional_amount: core::ffi::c_int,
    total_amount: core::ffi::c_int,
) {
    // SAFETY: `userdata` is the `PullLog` of the `DeviceStream` that set
    // this callback; it clears the callback before the log can go.
    let log = unsafe { &*userdata.cast::<PullLog>() };
    // SAFETY: SDL_GetTicksNS has no preconditions and is thread-safe.
    let now = unsafe { sdl3::sys::timer::SDL_GetTicksNS() };
    log.pull(
        now,
        u64::try_from(additional_amount).unwrap_or(0),
        u64::try_from(total_amount).unwrap_or(0),
    );
}

impl DeviceStream {
    /// Opens the default playback device as `f32`, `sample_rate`, 7.1
    /// ([`CHANNELS`]) and starts it. Returns the owner (keep it on this
    /// thread) and the sink for the audio thread.
    ///
    /// # Errors
    /// SDL's message when no device can be opened.
    pub fn open(
        audio: &sdl3::AudioSubsystem,
        sample_rate: u32,
    ) -> Result<(DeviceStream, DeviceSink), String> {
        let spec = sdl3::audio::AudioSpec {
            freq: Some(i32::try_from(sample_rate).map_err(|e| e.to_string())?),
            channels: Some(CHANNELS as i32),
            format: Some(sdl3::audio::AudioFormat::f32_sys()),
        };
        let owner = audio
            .default_playback_device()
            .open_device_stream(Some(&spec))
            .map_err(|e| e.to_string())?;
        owner.resume().map_err(|e| e.to_string())?;
        let shared = Arc::new(RawStream(owner.raw()));
        let report = output_report(shared.0, sample_rate);
        let timing = Arc::new(MixTiming::new());
        let pulls = Arc::new(PullLog::new());
        // SAFETY: the stream is live; the log outlives the callback (the
        // `DeviceStream` keeps it and clears the callback in its `Drop`).
        unsafe {
            sdl3::sys::audio::SDL_SetAudioStreamGetCallback(
                shared.0,
                Some(log_pull),
                Arc::as_ptr(&pulls).cast_mut().cast(),
            );
        }
        let bytes_per_second = u64::from(sample_rate) * (CHANNELS * 4) as u64;
        let frame_bytes = (CHANNELS * 4) as u64;
        let sink = DeviceSink {
            stream: Arc::clone(&shared),
            pacing: Pacing {
                lead_ns: DEVICE_LEAD.as_nanos() as u64,
                cushion_bytes: DEVICE_CUSHION_FRAMES as u64 * frame_bytes,
                fallback_bytes: (DEVICE_QUEUE_BLOCKS * AUDIO_BLOCK_FRAMES) as u64 * frame_bytes,
                poll_ns: DEVICE_POLL.as_nanos() as u64,
                bytes_per_second,
            },
            bytes_per_second,
            queued_before: 0,
            wait: None,
            quiet_ns: None,
            last_put: 0,
            armed_at: None,
            clock: OutputClock::new(),
            timing: Arc::clone(&timing),
            pulls: Arc::clone(&pulls),
        };
        Ok((
            DeviceStream {
                owner: Some(owner),
                shared,
                report,
                timing,
                pulls,
            },
            sink,
        ))
    }

    /// The output as opened: device, backend buffer, engine block and queue
    /// ([`OutputReport::line`] is the startup log line).
    pub fn report(&self) -> &OutputReport {
        &self.report
    }

    /// The command-to-mix and mix-to-output figures the audio thread
    /// recorded so far, as the shutdown log line (read after the audio
    /// thread was joined for the whole run).
    pub fn timing_line(&self) -> String {
        let (_, request) = self.pulls.last().unwrap_or((0, 0));
        let span = self.pulls.underrun_span().map_or(String::new(), |(a, b)| {
            format!(
                ", first at {:.3} s, last at {:.3} s on the SDL clock",
                a as f64 / 1e9,
                b as f64 / 1e9
            )
        });
        format!(
            "{}; device pulls {} of {} frames (gaps {:.2} to {:.2} ms), underruns {} ({} frames \
             short{span})",
            self.timing.summary().line(self.report.device_latency_us()),
            self.pulls.pulls(),
            request / (CHANNELS * 4) as u64,
            self.pulls.min_interval_ns() as f64 / 1e6,
            self.pulls.max_interval_ns() as f64 / 1e6,
            self.pulls.underruns(),
            self.pulls.underrun_bytes() / (CHANNELS * 4) as u64,
        )
    }

    /// Device pulls that found the stream short while the engine was
    /// writing.
    pub fn underruns(&self) -> u64 {
        self.pulls.underruns()
    }
}

/// A C string from SDL, or `"?"`.
fn sdl_str(p: *const core::ffi::c_char) -> String {
    if p.is_null() {
        return "?".to_owned();
    }
    // SAFETY: SDL returns a NUL-terminated string valid until the next call
    // on this thread; it is copied at once.
    unsafe { core::ffi::CStr::from_ptr(p) }
        .to_string_lossy()
        .into_owned()
}

/// What SDL reports about the device `stream` plays on (main thread, at
/// open; reporting only).
fn output_report(stream: *mut sdl3::sys::audio::SDL_AudioStream, sample_rate: u32) -> OutputReport {
    use sdl3::sys::audio as a;
    // SAFETY: `stream` is the live stream just opened; these calls only read
    // SDL's device state and are thread-safe.
    let (device, driver, spec, frames) = unsafe {
        let dev = a::SDL_GetAudioStreamDevice(stream);
        let mut spec = a::SDL_AudioSpec {
            format: a::SDL_AudioFormat::default(),
            channels: 0,
            freq: 0,
        };
        let mut frames: core::ffi::c_int = 0;
        if !a::SDL_GetAudioDeviceFormat(dev, &mut spec, &mut frames) {
            frames = 0;
        }
        (
            sdl_str(a::SDL_GetAudioDeviceName(dev)),
            sdl_str(a::SDL_GetCurrentAudioDriver()),
            spec,
            frames,
        )
    };
    OutputReport {
        device,
        driver,
        stream_rate: sample_rate,
        stream_channels: CHANNELS as u32,
        device_rate: u32::try_from(spec.freq).unwrap_or(0),
        device_channels: u32::try_from(spec.channels).unwrap_or(0),
        device_buffer_frames: u32::try_from(frames).unwrap_or(0),
        block_frames: AUDIO_BLOCK_FRAMES as u32,
        queue_target_frames: (DEVICE_QUEUE_BLOCKS * AUDIO_BLOCK_FRAMES) as u32,
    }
}

impl Drop for DeviceStream {
    fn drop(&mut self) {
        // SAFETY: the stream is live here (destroyed below, or leaked);
        // clearing the callback takes the stream lock, so no pull is inside
        // it once this returns and the log may go.
        unsafe {
            sdl3::sys::audio::SDL_SetAudioStreamGetCallback(
                self.shared.0,
                None,
                core::ptr::null_mut(),
            );
        }
        if Arc::strong_count(&self.shared) > 1 {
            // The audio thread may still write: never destroy the stream
            // under it (the OS reclaims it at exit).
            std::mem::forget(self.owner.take());
        }
    }
}

/// The audio-thread end of a [`DeviceStream`]: pushes blocks into the SDL
/// stream, paced to the device's pulls ([`pin_audio::pacing::decide`]):
/// the stream is topped up to one pull plus [`DEVICE_CUSHION_FRAMES`]
/// [`DEVICE_LEAD`] before each predicted pull (about
/// [`DEVICE_QUEUE_BLOCKS`] blocks until the first pull was seen and for
/// [`pin_audio::pacing::WARMUP_PULLS`] pulls after the first write).
pub struct DeviceSink {
    stream: Arc<RawStream>,
    pacing: Pacing,
    /// Bytes of one second of the stream (timing reports).
    bytes_per_second: u64,
    /// Bytes queued in the stream at the last [`AudioSink::wants_block`]
    /// (timing reports: the audio ahead of the next block).
    queued_before: i32,
    /// The wait the last pacing decision asked for.
    wait: Option<Duration>,
    /// The last wake with no sound command pending (SDL ns clock).
    quiet_ns: Option<u64>,
    /// Bytes the last `write` put into the stream (0: none).
    last_put: u64,
    /// The pull count at the first write (`None` before it).
    armed_at: Option<u64>,
    clock: OutputClock,
    timing: Arc<MixTiming>,
    pulls: Arc<PullLog>,
}

impl DeviceSink {
    /// The pacing as one log line (after the `pin_app: ` prefix).
    pub fn pacing_line(&self) -> String {
        let frame = (CHANNELS * 4) as u64;
        format!(
            "audio pacing: top up to one device pull + {} frames, {:.2} ms before each predicted \
             pull, checks at least every {:.2} ms ({} frames queued until the first pull and \
             for {} pulls after the first write)",
            self.pacing.cushion_bytes / frame,
            self.pacing.lead_ns as f64 / 1e6,
            self.pacing.poll_ns as f64 / 1e6,
            self.pacing.fallback_bytes / frame,
            pin_audio::pacing::WARMUP_PULLS,
        )
    }
}

impl Drop for DeviceSink {
    fn drop(&mut self) {
        // No more writes: the pulls from here on are not underruns.
        self.pulls.disarm();
    }
}

/// SDL's nanosecond clock (the clock the pulls are stamped on).
fn sdl_now_ns() -> u64 {
    // SAFETY: SDL_GetTicksNS has no preconditions and is thread-safe.
    unsafe { sdl3::sys::timer::SDL_GetTicksNS() }
}

impl AudioSink for DeviceSink {
    fn name(&self) -> &'static str {
        "device"
    }

    fn paced(&self) -> bool {
        true
    }

    fn wants_block(&mut self) -> bool {
        // SAFETY: the stream is alive while this sink exists (DeviceStream
        // leaks it otherwise); SDL_GetAudioStreamQueued is thread-safe.
        let queued = unsafe { sdl3::sys::audio::SDL_GetAudioStreamQueued(self.stream.0) };
        self.queued_before = queued;
        let Ok(queued) = u64::try_from(queued) else {
            self.wait = Some(DEVICE_POLL);
            return false;
        };
        let now = sdl_now_ns();
        let timing = &self.timing;
        self.clock.resolve(&self.pulls, self.bytes_per_second, |r| {
            timing.record_output(r.commands, r.to_device_ns / 1000);
        });
        let warming = warming(self.armed_at, self.pulls.pulls());
        let d = decide_warming(&self.pacing, self.pulls.last(), now, queued, warming);
        self.wait = Some(Duration::from_nanos(d.wait_ns));
        d.render
    }

    fn mixed(&mut self, commands: usize) {
        let ahead_us = u64::try_from(self.queued_before)
            .ok()
            .map(|b| b.saturating_mul(1_000_000) / self.bytes_per_second.max(1));
        let now = sdl_now_ns();
        self.timing.record(now, commands, ahead_us, self.quiet_ns);
        // The block was written just before this call (`write`).
        let put = std::mem::take(&mut self.last_put);
        let commands = if put > 0 { commands as u64 } else { 0 };
        self.clock
            .wrote(put, commands, self.quiet_ns.unwrap_or(now));
    }

    fn woke(&mut self, pending: usize) {
        if pending == 0 {
            self.quiet_ns = Some(sdl_now_ns());
        }
    }

    fn wait_hint(&mut self) -> Option<Duration> {
        self.wait
    }

    fn write(&mut self, block: &[f32], channels: usize) {
        if channels != CHANNELS {
            return;
        }
        let Ok(len) = i32::try_from(std::mem::size_of_val(block)) else {
            return;
        };
        // SAFETY: as in `wants_block`; `block` is valid for `len` bytes and
        // SDL copies it before returning. A failed put only drops this block.
        let put = unsafe {
            sdl3::sys::audio::SDL_PutAudioStreamData(
                self.stream.0,
                block.as_ptr().cast::<core::ffi::c_void>(),
                len,
            )
        };
        if put {
            self.last_put = u64::try_from(len).unwrap_or(0);
            // Streaming: a short pull from here on is an underrun.
            self.pulls.arm();
            if self.armed_at.is_none() {
                self.armed_at = Some(self.pulls.pulls());
            }
        }
    }
}

/// Which telemetry element each simulation element is (SPEC §4 3.4,
/// `docs/TELEMETRY_PROTOCOL.md` §2.3): `(telemetry id, sim id)` pairs. The
/// telemetry id is the element's `number` in `table.toml` (what the DOF map
/// and every listener use); the sim id indexes the per-tick sources
/// ([`TelemetrySources`], `FrameStateSnapshot::lamps`). Elements not listed
/// stay off (0) on the wire.
#[derive(Clone, Debug, Default)]
pub struct TelemetryMap {
    /// `(switch number 0..=255, SwitchId)`.
    pub switches: Vec<(u8, u16)>,
    /// `(coil number 0..=255, CoilId)`.
    pub coils: Vec<(u8, u16)>,
    /// `(lamp number 0..=255, LampId)`: lamps whose kind is not `gi`.
    pub lamps: Vec<(u8, u16)>,
    /// `(GI string 0..=31, LampId)`: lamps with `kind = "gi"` (the GI id is
    /// the lamp's number); they are not sent as lamps.
    pub gi: Vec<(u8, u16)>,
    /// `(magnet number 0..=31, MagnetId)`.
    pub magnets: Vec<(u8, u16)>,
}

/// `(telemetry id, sim id)` when `number` fits `max` and the name resolves.
fn map_entry(number: u16, max: usize, id: Option<u16>) -> Option<(u8, u16)> {
    let n = u8::try_from(number)
        .ok()
        .filter(|&n| usize::from(n) <= max)?;
    Some((n, id?))
}

/// Sorts by telemetry id and keeps the first sim id of each.
fn sorted(mut v: Vec<(u8, u16)>) -> Vec<(u8, u16)> {
    v.sort_by_key(|&(n, _)| n);
    v.dedup_by_key(|&mut (n, _)| n);
    v
}

impl TelemetryMap {
    /// The map of `manifest` (load time; allocates): every declared switch
    /// (and every `[cabinet_switches]` input), coil, lamp, GI lamp and
    /// magnet whose `number` fits its telemetry range (switches, coils and
    /// lamps 0..=255; GI strings and magnets 0..=31) and whose name
    /// `id_of(kind, name)` resolves to its interned id. Out-of-range or
    /// unresolved elements are left out. Entries are sorted by telemetry
    /// id (the first element of a number wins).
    pub fn from_manifest(
        manifest: &TableManifest,
        id_of: impl Fn(IdKind, &str) -> Option<u16>,
    ) -> TelemetryMap {
        const MAX_ID: usize = 255;
        let mut switches: Vec<(u8, u16)> = manifest
            .switches
            .iter()
            .filter_map(|s| map_entry(s.number, MAX_ID, id_of(IdKind::Switch, &s.id)))
            .collect();
        for input in pin_core::input::CabinetInput::ALL {
            let n = manifest.cabinet_switches.number(input);
            switches.extend(map_entry(n, MAX_ID, id_of(IdKind::Switch, input.name())));
        }
        let coils = manifest
            .coils
            .iter()
            .filter_map(|c| map_entry(c.number, MAX_ID, id_of(IdKind::Coil, &c.id)))
            .collect();
        let lamp = |gi: bool, max: usize| {
            manifest
                .lamps
                .iter()
                .filter(|l| (l.kind == LampKind::Gi) == gi)
                .filter_map(|l| map_entry(l.number, max, id_of(IdKind::Lamp, &l.id)))
                .collect::<Vec<_>>()
        };
        let magnets = manifest
            .magnets
            .iter()
            .filter_map(|m| map_entry(m.number, MAGNET_COUNT - 1, id_of(IdKind::Magnet, &m.id)))
            .collect();
        TelemetryMap {
            switches: sorted(switches),
            coils: sorted(coils),
            lamps: sorted(lamp(false, MAX_ID)),
            gi: sorted(lamp(true, GI_COUNT - 1)),
            magnets: sorted(magnets),
        }
    }
}

/// The per-tick telemetry inputs that are not in the snapshot, indexed by
/// sim id (the second element of each [`TelemetryMap`] pair).
#[derive(Clone, Debug)]
pub struct TelemetrySources {
    /// Switch states: bit `i` (word `i / 64`, bit `i % 64`) = `SwitchId(i)`
    /// closed.
    pub switch_bits: [u64; 4],
    /// Coil states, indexed by `CoilId`: `true` = energised.
    pub coils: [bool; 256],
    /// Magnet power `0..=1`, indexed by `MagnetId`.
    pub magnets: [f32; 32],
}

impl Default for TelemetrySources {
    fn default() -> Self {
        TelemetrySources {
            switch_bits: [0; 4],
            coils: [false; 256],
            magnets: [0.0; 32],
        }
    }
}

/// A level as the protocol sends it (`TELEMETRY_PROTOCOL.md` §2.4): clamped
/// to `0..=1`, NaN and −0.0 as +0.0.
pub fn telemetry_level(v: f32) -> f32 {
    if v > 0.0 {
        // In (0, +inf]: `min` keeps it a non-NaN value in (0, 1].
        pin_core::fmath::min_f32(v, 1.0)
    } else {
        // NaN, negatives, -0.0 and +0.0.
        0.0
    }
}

/// Counters a [`TelemetryFeed`] shares with other threads (read them after
/// the feed moved to the sim thread).
#[derive(Clone, Debug, Default)]
pub struct TelemetryFeedStats {
    forced: Arc<AtomicU64>,
    ticks: Arc<AtomicU64>,
}

impl TelemetryFeedStats {
    /// Times a failed push forced a full state ([`TelemetryFeed::forced_full_states`]).
    pub fn forced_full_states(&self) -> u64 {
        self.forced.load(Ordering::Relaxed)
    }

    /// Ticks encoded so far.
    pub fn ticks(&self) -> u64 {
        self.ticks.load(Ordering::Relaxed)
    }
}

/// The feed's large buffers, boxed so a [`TelemetryFeed`] is small to move.
struct FeedBuffers {
    encoder: TelemetryEncoder,
    batch: DatagramBatch,
    state: TelemetryState,
}

/// The sim thread's telemetry encoder (SPEC §4 3.4, protocol §4): fills a
/// [`TelemetryState`] each tick through its [`TelemetryMap`], encodes it
/// (full state on the first tick, every 1000 ticks, after a tick going
/// backwards and after back-pressure; deltas otherwise) and pushes the
/// datagrams into the ring. Every buffer is allocated in
/// [`new`](Self::new); [`tick`](Self::tick) never allocates, locks or does
/// I/O (R4).
pub struct TelemetryFeed {
    buf: Box<FeedBuffers>,
    tx: TelemetryTx,
    map: TelemetryMap,
    stats: TelemetryFeedStats,
}

impl TelemetryFeed {
    /// A feed pushing into `tx` with `map` (load time; allocates). Its
    /// first tick sends the full state (protocol §4 rule 4, "on table
    /// load").
    pub fn new(tx: TelemetryTx, map: TelemetryMap) -> TelemetryFeed {
        Self::with_encoder(tx, map, TelemetryEncoder::new())
    }

    /// Select the encoder once before the simulation starts.
    pub fn with_encoder(tx: TelemetryTx, map: TelemetryMap, encoder: TelemetryEncoder) -> Self {
        TelemetryFeed {
            buf: Box::new(FeedBuffers {
                encoder,
                batch: DatagramBatch::new(),
                state: TelemetryState::new(),
            }),
            tx,
            map,
            stats: TelemetryFeedStats::default(),
        }
    }

    /// The map.
    pub fn map(&self) -> &TelemetryMap {
        &self.map
    }

    /// One tick: fills the state (lamps and GI from `snapshot.lamps`,
    /// switches, coils and magnets from `sources`, each through the map;
    /// levels per [`telemetry_level`]), encodes it with this tick's
    /// `impulses` (kind 5, at most 64) and pushes the batch; a push that
    /// does not fit forces a full state on the next tick (protocol §4 rule
    /// 6). Never allocates, locks or does I/O.
    pub fn tick(
        &mut self,
        tick: u64,
        snapshot: &FrameStateSnapshot,
        sources: &TelemetrySources,
        impulses: &[HapticsTelemetryEvent],
    ) {
        let FeedBuffers {
            encoder,
            batch,
            state,
        } = &mut *self.buf;
        let m = &self.map;
        for &(n, id) in &m.switches {
            let i = usize::from(id);
            state.switches[usize::from(n)] = sources
                .switch_bits
                .get(i / 64)
                .is_some_and(|w| (w >> (i % 64)) & 1 == 1);
        }
        for &(n, id) in &m.coils {
            state.coils[usize::from(n)] = sources.coils.get(usize::from(id)) == Some(&true);
        }
        let level = |v: Option<&f32>| telemetry_level(v.copied().unwrap_or(0.0));
        for &(n, id) in &m.lamps {
            state.lamps[usize::from(n)] = level(snapshot.lamps.get(usize::from(id)));
        }
        for &(n, id) in &m.gi {
            if let Some(g) = state.gi.get_mut(usize::from(n)) {
                *g = level(snapshot.lamps.get(usize::from(id)));
            }
        }
        for &(n, id) in &m.magnets {
            if let Some(g) = state.magnets.get_mut(usize::from(n)) {
                *g = level(sources.magnets.get(usize::from(id)));
            }
        }
        encoder.encode_tick(tick, state, impulses, batch);
        if !self.tx.push_batch(batch) {
            encoder.force_full_state();
            self.stats.forced.fetch_add(1, Ordering::Relaxed);
        }
        self.stats.ticks.fetch_add(1, Ordering::Relaxed);
    }

    /// Times a failed push forced a full state.
    pub fn forced_full_states(&self) -> u64 {
        self.stats.forced_full_states()
    }

    /// Datagrams dropped on a full ring ([`TelemetryTx::dropped`]).
    pub fn ring_dropped(&self) -> u64 {
        self.tx.dropped()
    }

    /// Impulses beyond 64 in one tick that were not sent.
    pub fn dropped_impulses(&self) -> u64 {
        self.buf.encoder.dropped_impulses()
    }

    /// A handle on the feed's counters that stays readable after the feed
    /// moved to the sim thread.
    pub fn stats(&self) -> TelemetryFeedStats {
        self.stats.clone()
    }
}

/// What a [`TelemetryLink`] did, read when it stopped.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TelemetryReport {
    /// Datagrams sent.
    pub sent: u64,
    /// Sends that failed (e.g. nothing listening on loopback).
    pub send_errors: u64,
    /// Datagrams the sim thread dropped on a full ring.
    pub ring_dropped: u64,
}

impl TelemetryReport {
    /// Adds `other`'s counts to these (one report over several engines).
    pub fn add(&mut self, other: TelemetryReport) {
        self.sent += other.sent;
        self.send_errors += other.send_errors;
        self.ring_dropped += other.ring_dropped;
    }
}

/// The running telemetry sender thread ([`open_telemetry`]).
pub struct TelemetryLink {
    handle: TelemetrySenderHandle,
    dest: SocketAddr,
}

impl TelemetryLink {
    /// Where the datagrams go.
    pub fn destination(&self) -> SocketAddr {
        self.dest
    }

    /// Stops the sender thread after a final pump (so stop it after the sim
    /// thread was joined: every queued datagram is sent) and joins it.
    pub fn stop(self) -> TelemetryReport {
        self.handle
            .stop()
            .map(|s| TelemetryReport {
                sent: s.sent(),
                send_errors: s.send_errors(),
                ring_dropped: s.dropped(),
            })
            .unwrap_or_default()
    }
}

/// Resolves a telemetry endpoint `"host:port"` (IPv4, `[IPv6]:port` or a
/// host name) to its first socket address.
///
/// # Errors
/// A message naming the endpoint and the reason.
pub fn parse_telemetry_endpoint(endpoint: &str) -> Result<SocketAddr, String> {
    endpoint
        .to_socket_addrs()
        .map_err(|e| format!("telemetry endpoint {endpoint:?}: {e}"))?
        .next()
        .ok_or_else(|| format!("telemetry endpoint {endpoint:?}: no address"))
}

/// How long the telemetry thread parks when the ring is empty: one tick, so
/// a datagram leaves at most about 1 ms after it was encoded (protocol §4
/// rule 7).
pub const TELEMETRY_POLL: Duration = Duration::from_millis(1);

/// Opens the telemetry path to `endpoint` (`"host:port"`): the datagram
/// ring ([`DEFAULT_TELEMETRY_RING_CAPACITY`]) and the sender thread
/// (`pin-telemetry`, [`TELEMETRY_POLL`]). Returns the sim thread's end of
/// the ring (give it to a [`TelemetryFeed`]) and the link.
///
/// # Errors
/// A bad endpoint, or a socket or thread that could not be created.
pub fn open_telemetry(endpoint: &str) -> Result<(TelemetryTx, TelemetryLink), String> {
    let dest = parse_telemetry_endpoint(endpoint)?;
    let (tx, rx) = telemetry_channel(DEFAULT_TELEMETRY_RING_CAPACITY);
    let sender = pin_audio::telemetry::TelemetrySender::new(rx, dest)
        .map_err(|e| format!("telemetry endpoint {endpoint:?}: socket: {e}"))?;
    let handle = sender
        .spawn(TELEMETRY_POLL)
        .map_err(|e| format!("telemetry: spawning the sender thread: {e}"))?;
    Ok((tx, TelemetryLink { handle, dest }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use pin_audio::mixer::SoundTrigger;

    /// Builds the grey-box bundle (as `tests/support` and
    /// `tables/greybox/build.sh` do) into a fresh temporary directory.
    fn greybox_bundle(tag: &str) -> std::path::PathBuf {
        greybox_bundle_with(tag, "")
    }

    /// [`greybox_bundle`] with `extra` appended to its `table.toml`.
    fn greybox_bundle_with(tag: &str, extra: &str) -> std::path::PathBuf {
        use pin_assetgen::{TableMeta, generate_kit};
        use pin_tablegen::layout::parse_layout;
        use pin_tablegen::{generate, write_bundle};
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tables/greybox");
        let out =
            std::env::temp_dir().join(format!("pin_app_audio_unit_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&out);
        std::fs::create_dir_all(&out).unwrap();
        let layout_text = std::fs::read_to_string(src.join("layout.toml")).unwrap();
        let table_text = std::fs::read_to_string(src.join("table.toml")).unwrap() + extra;
        let layout = parse_layout(&layout_text).unwrap();
        let base = TableManifest::from_toml_str(&table_text).unwrap();
        write_bundle(&generate(&layout, &base).unwrap(), &out).unwrap();
        for f in [
            "rules.lua",
            "backglass.toml",
            "layout.toml",
            "glass.toml",
            "display/scene_attract.toml",
            "display/scene_score.toml",
            "display/scene_game_over.toml",
            "display/scene_powerball_mania.toml",
        ] {
            let to = out.join(f);
            std::fs::create_dir_all(to.parent().unwrap()).unwrap();
            std::fs::copy(src.join(f), &to).unwrap();
        }
        let hex = |c: &str| {
            let h = c.trim_start_matches('#');
            let b = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).unwrap();
            [b(0), b(2), b(4)]
        };
        let meta = TableMeta {
            title: base.meta.name.clone(),
            palette: base.meta.palette.iter().map(|c| hex(c)).collect(),
            seed: 0,
        };
        generate_kit(&meta, &out).unwrap();
        out
    }

    /// SPEC §4 4.4, D25: the I/O worker's loads use the budget last set
    /// with `IoWorker::set_decoded_budget_bytes` (default
    /// `DecodeBudget::DEFAULT_BYTES`), read when each load starts; and
    /// `load_app_table_with_budget` applies its budget directly.
    #[test]
    fn io_worker_loads_use_the_set_budget() {
        use super::super::table::{
            IoReply, IoRequest, IoWorker, load_app_table, load_app_table_with_budget,
        };
        let dir = greybox_bundle("worker");
        let mixer = MixerConfig::default();
        let w = IoWorker::spawn(mixer);
        assert_eq!(w.decoded_budget_bytes(), DecodeBudget::DEFAULT_BYTES);
        let sounds = |w: &IoWorker, id: u64| match w.recv() {
            Some(IoReply::Loaded { id: got, app, .. }) => {
                assert_eq!(got, id);
                app.samples.len()
            }
            other => panic!("{other:?}"),
        };
        w.request(IoRequest::Load {
            id: 1,
            path: dir.clone(),
        });
        let all = sounds(&w, 1);
        assert!(all >= 2);
        w.set_decoded_budget_bytes(0);
        assert_eq!(w.decoded_budget_bytes(), 0);
        w.request(IoRequest::Load {
            id: 2,
            path: dir.clone(),
        });
        assert_eq!(sounds(&w, 2), 0, "a zero budget leaves every sound silent");
        w.set_decoded_budget_bytes(DecodeBudget::DEFAULT_BYTES);
        w.request(IoRequest::Load {
            id: 3,
            path: dir.clone(),
        });
        assert_eq!(sounds(&w, 3), all);
        drop(w);
        assert_eq!(
            load_app_table_with_budget(&dir, mixer, 0)
                .unwrap()
                .samples
                .len(),
            0
        );
        assert_eq!(load_app_table(&dir, mixer).unwrap().samples.len(), all);
    }

    /// SPEC §4 3.3 / 4.4, D25: `table_samples` with the default budget
    /// (`DecodeBudget::DEFAULT_BYTES`, 512 MiB) loads every grey-box sound
    /// with no errors; with a budget below the bundle's decoded size, every
    /// sound that no longer fits fails with exactly one budget message
    /// naming the budget in MiB and the setting, stays silent, and the load
    /// goes on (earlier sounds keep their charge).
    #[test]
    fn table_samples_uses_the_given_budget() {
        let dir = greybox_bundle("budget");
        std::thread::Builder::new()
            .stack_size(8 << 20)
            .spawn(move || {
                let checked = super::super::table::validate_table(&dir).unwrap();
                let rate = MixerConfig::default().sample_rate;
                let manifest_len = checked.table.manifest.sounds.len();
                let (all, errors) = table_samples(&checked, rate, DecodeBudget::DEFAULT_BYTES);
                assert!(errors.is_empty(), "{errors:?}");
                assert_eq!(all.len(), manifest_len);
                assert!(manifest_len >= 2);
                // A zero budget: every sound fails with the budget message.
                let (none, errors) = table_samples(&checked, rate, 0);
                assert!(none.is_empty());
                assert_eq!(errors.len(), manifest_len);
                for (e, def) in errors.iter().zip(&checked.table.manifest.sounds) {
                    assert_eq!(
                        e,
                        &format!(
                            "sound {} ({}): decoded-audio budget of 0 MiB exhausted; \
                             raise audio.decoded_budget_mib",
                            def.id, def.file
                        )
                    );
                }
                // Room for exactly the first manifest sound: it loads, the
                // rest fail with "1 MiB" when the budget prints as 1 MiB.
                let first = checked.table.ids.sound(&checked.table.manifest.sounds[0].id);
                let first_bytes = all
                    .iter()
                    .find(|(id, _, _)| Some(*id) == first)
                    .map(|(_, s, _)| s.bytes())
                    .unwrap();
                let budget = (1 << 20).max(first_bytes);
                let (some, errors) = table_samples(&checked, rate, budget);
                let fit: u64 = some
                    .iter()
                    .map(|(_, s, _)| s.bytes())
                    .sum();
                assert!(fit <= budget);
                assert_eq!(some.len() + errors.len(), manifest_len);
                for e in &errors {
                    assert!(
                        e.ends_with(&format!(
                            "decoded-audio budget of {} MiB exhausted; raise audio.decoded_budget_mib",
                            budget >> 20
                        )),
                        "{e}"
                    );
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }

    /// The grey box plus its generated music loop on the music bus.
    const MUSIC_SOUND: &str =
        "\n[[sounds]]\nid = \"music_main\"\nfile = \"audio/music_main.wav\"\nbus = \"music\"\n";

    /// Runs `f` on a thread with room for table validation.
    fn on_big_stack(f: impl FnOnce() + Send + 'static) {
        std::thread::Builder::new()
            .stack_size(8 << 20)
            .spawn(f)
            .unwrap()
            .join()
            .unwrap();
    }

    /// SPEC §4 3.3 / 4.4, D25 (#130): `table_audio` streams the music-bus
    /// sound and decodes the others resident (bit-identical to
    /// `table_samples`); the shared budget holds exactly the music ring
    /// plus the resident bytes (the load fits a budget of exactly that sum
    /// and not one byte less); errors keep `table_samples`' wording.
    #[test]
    fn table_audio_streams_music_and_charges_its_ring() {
        let dir = greybox_bundle_with("stream", MUSIC_SOUND);
        on_big_stack(move || {
            let checked = super::super::table::validate_table(&dir).unwrap();
            let rate = MixerConfig::default().sample_rate;
            let music = checked.table.ids.sound("music_main").unwrap();
            let manifest = &checked.table.manifest.sounds;
            let a = table_audio(&checked, rate, DecodeBudget::DEFAULT_BYTES);
            assert!(a.errors.is_empty(), "{:?}", a.errors);
            assert_eq!(a.streams.len(), 1);
            assert_eq!(a.streams[0].0, music);
            assert_eq!(a.samples.len(), manifest.len() - 1);
            assert!(
                a.samples
                    .iter()
                    .all(|(id, _, bus)| *id != music && *bus != Bus::Music)
            );
            assert!(a.samples.windows(2).all(|w| w[0].0.0 < w[1].0.0));
            let (resident, _) = table_samples(&checked, rate, DecodeBudget::DEFAULT_BYTES);
            for (id, s, bus) in &a.samples {
                let r = resident.iter().find(|(i, _, _)| i == id).unwrap();
                assert_eq!((&**s, *bus), (&*r.1, r.2));
            }
            let music_full = resident.iter().find(|(i, _, _)| *i == music).unwrap();
            let ring = a.streams[0].1.ring_bytes();
            assert!(ring < music_full.1.bytes(), "the ring, not the decode");
            let total = ring + a.samples.iter().map(|(_, s, _)| s.bytes()).sum::<u64>();
            drop(a);
            let exact = table_audio(&checked, rate, total);
            assert!(exact.errors.is_empty(), "{:?}", exact.errors);
            assert_eq!(exact.streams.len(), 1);
            drop(exact);
            let short = table_audio(&checked, rate, total - 1);
            assert_eq!(short.errors.len(), 1, "{:?}", short.errors);
            let last = manifest.last().unwrap();
            assert_eq!(last.id, "music_main");
            assert_eq!(
                short.errors[0],
                format!(
                    "sound {} ({}): decoded-audio budget of {} MiB exhausted; \
                     raise audio.decoded_budget_mib",
                    last.id,
                    last.file,
                    (total - 1) >> 20
                )
            );
            // A zero budget: every sound fails with the same message as
            // `table_samples`.
            let none = table_audio(&checked, rate, 0);
            let (_, want) = table_samples(&checked, rate, 0);
            assert!(none.samples.is_empty() && none.streams.is_empty());
            assert_eq!(none.errors, want);
            assert_eq!(none.errors.len(), manifest.len());
        });
    }

    /// SPEC §4 3.3, D25 (#236): the app loader (`load_app_table_with_budget`)
    /// opens the music-bus sound as a stream; `samples` holds only the
    /// other sounds.
    #[test]
    fn app_loader_streams_music_and_keeps_other_sounds_resident() {
        let dir = greybox_bundle_with("loader_stream", MUSIC_SOUND);
        let app = super::super::table::load_app_table_with_budget(
            &dir,
            MixerConfig::default(),
            DecodeBudget::DEFAULT_BYTES,
        )
        .unwrap();
        assert_eq!(app.streams.len(), 1);
        let n = app.manifest.sounds.len();
        assert_eq!(app.samples.len(), n - 1);
        assert!(app.samples.iter().all(|(_, _, bus)| *bus != Bus::Music));
        let id = app.streams[0].0;
        assert!(app.samples.iter().all(|(i, _, _)| *i != id));
    }

    #[test]
    fn scene_audio_on_init_is_seekable_budgeted_and_plays_once() {
        use super::super::table::load_app_table_with_budget;
        let dir = greybox_bundle_with("scene_bed", MUSIC_SOUND);
        let path = dir.join("display/scene_attract.toml");
        let original = std::fs::read_to_string(&path).unwrap();
        let edit = |sound: &str| {
            std::fs::write(
                &path,
                format!("{original}\n[[audio]]\nsound = \"{sound}\"\nlooped = true\ntrack = 4\n"),
            )
            .unwrap()
        };
        let load = |budget| load_app_table_with_budget(&dir, MixerConfig::default(), budget);
        let mut legacy = load(DecodeBudget::DEFAULT_BYTES).unwrap();
        assert!(legacy.sounds.pop_track().is_none());
        assert_eq!(legacy.streams.len(), 1);
        drop(legacy);
        edit("music_main");
        let app = load(DecodeBudget::DEFAULT_BYTES).unwrap();
        assert!(app.streams.is_empty());
        let (id, music, _) = app
            .samples
            .iter()
            .find(|(_, _, b)| *b == Bus::Music)
            .unwrap();
        let mut m = Mixer::new(MixerConfig::default(), app.sounds);
        m.register(*id, Arc::clone(music), Bus::Music);
        let mut out = [0.; 960];
        m.render(&mut out);
        assert_eq!(m.active_voices(Bus::Music), 1);
        assert!(out.iter().any(|x| *x != 0.));
        for (i, frame) in out.chunks_exact(2).enumerate() {
            let (l, r) = music.frame(i);
            assert_eq!(frame, [l, r]);
        }
        let mut reloaded = load(DecodeBudget::DEFAULT_BYTES).unwrap();
        let cmd = reloaded.sounds.pop_track().unwrap();
        assert_eq!((cmd.tick, cmd.track, cmd.sound), (0, 4, Some(*id)));
        assert!(reloaded.sounds.pop_track().is_none());
        let empty = load(0).unwrap();
        assert!(empty.samples.is_empty() && empty.streams.is_empty());
        edit("undeclared");
        assert!(
            load(DecodeBudget::DEFAULT_BYTES)
                .err()
                .unwrap()
                .contains("unknown sound")
        );
    }

    /// SPEC §4 3.3, D25 (#236): a budget below the whole-decode cost of the
    /// music track but covering its ring plus the resident sounds still
    /// loads the music as a stream (charged by ring bytes).
    #[test]
    fn app_loader_charges_music_by_ring_bytes() {
        let dir = greybox_bundle_with("loader_ring", MUSIC_SOUND);
        let rate = MixerConfig::default().sample_rate;
        let d2 = dir.clone();
        let (budget, whole) = {
            let (tx, rx) = std::sync::mpsc::channel();
            on_big_stack(move || {
                let checked = super::super::table::validate_table(&d2).unwrap();
                let a = table_audio(&checked, rate, DecodeBudget::DEFAULT_BYTES);
                let resident: u64 = a.samples.iter().map(|(_, s, _)| s.bytes()).sum();
                let ring = a.streams[0].1.ring_bytes();
                let (all, _) = table_samples(&checked, rate, DecodeBudget::DEFAULT_BYTES);
                let whole: u64 = all.iter().map(|(_, s, _)| s.bytes()).sum();
                tx.send((resident + ring, whole)).unwrap();
            });
            rx.recv().unwrap()
        };
        assert!(
            budget < whole,
            "budget {budget} must be below decode {whole}"
        );
        let app = super::super::table::load_app_table_with_budget(
            &dir,
            MixerConfig {
                sample_rate: rate,
                ..MixerConfig::default()
            },
            budget,
        )
        .unwrap();
        assert_eq!(app.streams.len(), 1);
        assert_eq!(app.samples.len(), app.manifest.sounds.len() - 1);
    }

    /// SPEC §4 3.3 (#236): a table without music sounds loads with no
    /// streams and every sound resident, as before.
    #[test]
    fn app_loader_without_music_has_no_streams() {
        let dir = greybox_bundle("loader_nomusic");
        let app = super::super::table::load_app_table_with_budget(
            &dir,
            MixerConfig::default(),
            DecodeBudget::DEFAULT_BYTES,
        )
        .unwrap();
        assert!(app.streams.is_empty());
        assert_eq!(app.samples.len(), app.manifest.sounds.len());
    }

    /// SPEC §4 3.3, D31 (#130): `AudioEngine::with_streams` plays a
    /// triggered streamed music sound through the offline sink, frame for
    /// frame the full decode on the front channels.
    #[test]
    fn engine_plays_a_streamed_music_sound() {
        let dir = greybox_bundle_with("engine", MUSIC_SOUND);
        on_big_stack(move || {
            use pin_audio::ssf::{CH_FL, CH_FR};
            let checked = super::super::table::validate_table(&dir).unwrap();
            let rate = MixerConfig::default().sample_rate;
            let music = checked.table.ids.sound("music_main").unwrap();
            let full = pin_audio::mixer::decode(
                &checked.snapshot.read("audio/music_main.wav").unwrap(),
                rate,
            )
            .unwrap();
            let audio = table_audio(&checked, rate, DecodeBudget::DEFAULT_BYTES);
            let handle = audio.streams[0].1.handle();
            let (mut tx, rx) = trigger_ring(4);
            let mut e = AudioEngine::new(
                SsfConfig::default(),
                MixerConfig::default(),
                Some(rx),
                &audio.samples,
            )
            .with_streams(audio.streams);
            let blocks = 8;
            let (mut sink, rec) = OfflineSink::new(blocks * AUDIO_BLOCK_FRAMES);
            assert!(tx.send(SoundTrigger {
                sound: music,
                gain: 1.0
            }));
            for _ in 0..blocks {
                handle.wait_filled();
                sink.write(e.render_block(), CHANNELS);
            }
            assert_eq!(e.mixer().active_voices(Bus::Music), 1);
            assert_eq!(e.mixer().stream_underruns(), 0);
            let got = rec.samples();
            assert_eq!(got.len(), blocks * AUDIO_BLOCK_FRAMES * CHANNELS);
            let mut loud = false;
            for (k, frame) in got.chunks(CHANNELS).enumerate() {
                let (l, r) = full.frame(k);
                assert_eq!(
                    (frame[CH_FL], frame[CH_FR]),
                    (l.clamp(-1.0, 1.0), r.clamp(-1.0, 1.0)),
                    "frame {k}"
                );
                loud |= l != 0.0;
            }
            assert!(loud, "the music is not silent");
        });
    }

    #[test]
    fn null_and_offline_sinks() {
        let mut n = NullSink::default();
        n.write(&[0.0; 16], 8);
        assert_eq!(n.frames(), 2);
        assert!(!n.paced() && n.wants_block());
        let (mut s, rec) = OfflineSink::new(3);
        s.write(&[0.5; 16], CHANNELS);
        s.write(&[0.25; 16], CHANNELS);
        s.write(&[1.0; 6], 2); // other layouts are ignored
        let got = rec.samples();
        assert_eq!(got.len(), 24);
        assert_eq!(got[23], 0.25);
        assert_eq!(rec.peak(), 0.5);
    }

    #[test]
    fn engine_plays_a_triggered_sound_on_the_front_channels() {
        let (mut tx, rx) = trigger_ring(4);
        let s = Arc::new(Sample::constant(1000, 0.5, -0.5));
        let mut e = AudioEngine::new(
            SsfConfig::default(),
            MixerConfig::default(),
            Some(rx),
            &[(SoundId(3), s, Bus::Sfx)],
        );
        assert!(e.render_block().iter().all(|&x| x == 0.0), "silent at rest");
        assert!(tx.send(SoundTrigger {
            sound: SoundId(3),
            gain: 1.0
        }));
        let b = e.render_block().to_vec();
        assert_eq!(e.peak_voices(), 1);
        assert_eq!(b[pin_audio::ssf::CH_FL], 0.5);
        assert_eq!(b[pin_audio::ssf::CH_FR], -0.5);
        assert_eq!(e.mixer().frames_rendered(), 2 * AUDIO_BLOCK_FRAMES as u64);
    }

    /// Energy on the left (SL + BL) and right (SR + BR) exciters of a few
    /// blocks after one impulse from `source`.
    fn exciter_energy(positions: &[(u16, [f32; 2])], source: u16) -> (f64, f64) {
        use pin_audio::ssf::{CH_BL, CH_BR, CH_SL, CH_SR};
        let mut e = AudioEngine::new(SsfConfig::default(), MixerConfig::default(), None, &[])
            .with_source_positions(positions);
        e.feed_haptic(HapticEvent::from(pin_core::input::HapticsTelemetryEvent {
            tick: 1,
            source,
            strength: 1.0,
        }));
        let (mut l, mut r) = (0.0f64, 0.0f64);
        for _ in 0..8 {
            for f in e.render_block().chunks_exact(CHANNELS) {
                let sq = |c: usize| f64::from(f[c]) * f64::from(f[c]);
                l += sq(CH_SL) + sq(CH_BL);
                r += sq(CH_SR) + sq(CH_BR);
            }
        }
        (l, r)
    }

    /// PR #21 review (audio.rs:101): registered source positions pan the
    /// impulses; a left source is louder on the left exciters than a right
    /// one, and mirrored.
    #[test]
    fn source_positions_pan_impulses_left_and_right() {
        let positions = [(4u16, [-200.0f32, 150.0]), (5, [200.0, 150.0])];
        let (l4, r4) = exciter_energy(&positions, 4);
        let (l5, r5) = exciter_energy(&positions, 5);
        assert!(l4 > 0.0 && r5 > 0.0, "silent: {l4} {r5}");
        assert!(
            l4 > l5 * 4.0,
            "left source not louder on the left: {l4} vs {l5}"
        );
        assert!(
            r5 > r4 * 4.0,
            "right source not louder on the right: {r5} vs {r4}"
        );
        assert!(l4 > r4 && r5 > l5);
        // Mirrored positions give mirrored energy.
        assert!((l4 - r5).abs() <= 1e-6 * l4, "{l4} vs {r5}");
        assert!((r4 - l5).abs() <= 1e-6 * l4.max(1e-12), "{r4} vs {l5}");
        // Without positions both sources play at the centre: identical.
        let (lc4, rc4) = exciter_energy(&[], 4);
        let (lc5, rc5) = exciter_energy(&[], 5);
        assert_eq!((lc4, rc4), (lc5, rc5));
        assert!((lc4 - rc4).abs() <= 1e-6 * lc4);
    }

    #[test]
    fn playfield_rect_follows_the_table_bounds() {
        assert_eq!(
            ssf_playfield_mm(([0.0, 0.0, 0.0], [0.514, 1.07, 0.1])),
            [0.0, 514.0, 0.0, 1070.0]
        );
        let default = SsfConfig::default().playfield_mm;
        assert_eq!(ssf_playfield_mm(([0.0; 3], [0.0; 3])), default);
        assert_eq!(
            ssf_playfield_mm(([f32::NAN, 0.0, 0.0], [1.0, 1.0, 0.0])),
            default
        );
    }

    mod telemetry {
        use super::super::*;
        use pin_audio::telemetry::{TelemetryKind, decode_datagram, telemetry_channel};
        use pin_core::schema::table::MagnetDef;
        use proptest::prelude::*;

        const TABLE_TOML: &str =
            include_str!("../../../../tools/dof_bridge/tests/fixtures/table.toml");

        /// The fixture table with a magnet and a GI lamp above 31.
        fn manifest() -> TableManifest {
            let mut m = TableManifest::from_toml_str(TABLE_TOML).unwrap();
            m.magnets.push(MagnetDef {
                id: "mag".into(),
                number: 3,
                position: [0.0; 3],
                k_coil: 1.0,
                d_min: 1.0,
                range: 10.0,
                tau_ms: None,
            });
            m.magnets.push(MagnetDef {
                id: "mag_high".into(),
                number: 40,
                ..m.magnets[0].clone()
            });
            let mut gi = m.lamps.iter().find(|l| l.id == "gi_upper").unwrap().clone();
            gi.id = "gi_high".into();
            gi.number = 32;
            m.lamps.push(gi);
            m
        }

        /// Interned ids deliberately different from the numbers: id =
        /// number + 100 (except unresolved names), so a mix-up shows.
        fn shifted(m: &TableManifest) -> TelemetryMap {
            TelemetryMap::from_manifest(m, |kind, name| {
                let n = match kind {
                    IdKind::Switch => m
                        .switches
                        .iter()
                        .find(|s| s.id == name)
                        .map(|s| s.number)
                        .or_else(|| {
                            pin_core::input::CabinetInput::ALL
                                .into_iter()
                                .find(|i| i.name() == name)
                                .map(|i| m.cabinet_switches.number(i))
                        }),
                    IdKind::Coil => m.coils.iter().find(|c| c.id == name).map(|c| c.number),
                    IdKind::Lamp => m.lamps.iter().find(|l| l.id == name).map(|l| l.number),
                    IdKind::Magnet => m.magnets.iter().find(|l| l.id == name).map(|l| l.number),
                    _ => None,
                };
                n.filter(|_| name != "trough_eject").map(|n| n + 100)
            })
        }

        /// KP-006 (SPEC §4 3.4): the map pairs table numbers (telemetry ids)
        /// with interned ids; GI lamps are GI strings, never lamps; numbers
        /// out of a kind's range and unresolved names are left out.
        #[test]
        fn kp006_map_uses_numbers_on_the_wire_and_ids_inside() {
            let map = shifted(&manifest());
            assert_eq!(
                map.switches,
                [1, 2, 3, 4, 5, 6, 7, 8, 21, 30, 50].map(|n| (n, u16::from(n) + 100))
            );
            assert_eq!(map.coils, [1, 2, 9, 12].map(|n| (n, u16::from(n) + 100)));
            assert_eq!(
                map.lamps,
                [40, 41, 60, 100].map(|n| (n, u16::from(n) + 100))
            );
            assert_eq!(map.gi, [(0, 100), (2, 102)], "gi_high (32) left out");
            assert_eq!(map.magnets, [(3, 103)], "magnet 40 left out");
        }

        /// KP-006: the feed reads each element through the map; unmapped
        /// and out-of-range sim ids stay off.
        #[test]
        fn kp006_feed_fills_the_state_through_the_map() {
            let (tx, mut rx) = telemetry_channel(64);
            let map = TelemetryMap {
                switches: vec![(10, 3), (11, 300)],
                coils: vec![(20, 7), (21, 999)],
                lamps: vec![(30, 5), (31, 900)],
                gi: vec![(1, 6), (40, 6)],
                magnets: vec![(2, 1), (50, 1), (3, 77)],
            };
            let mut feed = TelemetryFeed::new(tx, map);
            assert_eq!(feed.map().lamps.len(), 2);
            let mut snap = FrameStateSnapshot::default();
            snap.lamps[5] = 0.25;
            snap.lamps[6] = 2.0;
            let mut src = TelemetrySources::default();
            src.switch_bits[0] = 1 << 3;
            src.coils[7] = true;
            src.magnets[1] = -0.0;
            let imp = [HapticsTelemetryEvent {
                tick: 0,
                source: 0x1003,
                strength: 0.5,
            }];
            feed.tick(0, &snap, &src, &imp);
            let mut entries = Vec::new();
            while let Some(d) = rx.pop() {
                let (h, e) = decode_datagram(d.as_bytes()).unwrap();
                assert!(h.is_full_state());
                entries.extend(e);
            }
            assert_eq!(entries.len(), 832 + 1);
            let value = |k: TelemetryKind, id: u16| {
                entries
                    .iter()
                    .find(|e| e.kind == k && e.id == id)
                    .map(|e| e.value)
                    .unwrap()
            };
            assert_eq!(value(TelemetryKind::Switch, 10), 1.0);
            assert_eq!(value(TelemetryKind::Switch, 11), 0.0);
            assert_eq!(value(TelemetryKind::Coil, 20), 1.0);
            assert_eq!(value(TelemetryKind::Coil, 21), 0.0);
            assert_eq!(value(TelemetryKind::Lamp, 30), 0.25);
            assert_eq!(value(TelemetryKind::Lamp, 31), 0.0);
            assert_eq!(value(TelemetryKind::Gi, 1), 1.0);
            assert_eq!(value(TelemetryKind::Magnet, 2).to_bits(), 0);
            assert_eq!(value(TelemetryKind::Magnet, 3), 0.0);
            assert_eq!(entries.last().unwrap().kind, TelemetryKind::HapticImpulse);
            // Next tick, nothing changed: no datagram.
            feed.tick(1, &snap, &src, &[]);
            assert!(rx.pop().is_none());
            snap.lamps[5] = 0.5;
            feed.tick(2, &snap, &src, &[]);
            let (h, e) = decode_datagram(rx.pop().unwrap().as_bytes()).unwrap();
            assert!(!h.is_full_state());
            assert_eq!((e.len(), e[0].id, e[0].value), (1, 30, 0.5));
            assert_eq!((feed.forced_full_states(), feed.ring_dropped()), (0, 0));
            assert_eq!(feed.dropped_impulses(), 0);
            assert_eq!(feed.stats().ticks(), 3);
        }

        /// KP-006 (protocol §4 rule 6): a push that does not fit forces a
        /// full state on the next tick.
        #[test]
        fn kp006_back_pressure_forces_a_full_state() {
            let (tx, mut rx) = telemetry_channel(5);
            let mut feed = TelemetryFeed::new(
                tx,
                TelemetryMap {
                    lamps: vec![(0, 0)],
                    ..TelemetryMap::default()
                },
            );
            let stats = feed.stats();
            let mut snap = FrameStateSnapshot::default();
            let src = TelemetrySources::default();
            feed.tick(0, &snap, &src, &[]); // full state: 5 datagrams, ring full
            snap.lamps[0] = 1.0;
            feed.tick(1, &snap, &src, &[]); // does not fit
            assert_eq!((feed.forced_full_states(), feed.ring_dropped()), (1, 1));
            assert_eq!(stats.forced_full_states(), 1);
            while rx.pop().is_some() {}
            feed.tick(2, &snap, &src, &[]);
            let (h, _) = decode_datagram(rx.pop().unwrap().as_bytes()).unwrap();
            assert!(h.is_full_state() && h.tick == 2);
        }

        /// KP-006: a bad endpoint is an error naming it; a good one opens
        /// the sender thread, which stops cleanly.
        #[test]
        fn kp006_open_telemetry_endpoints() {
            for bad in ["", "no-port", "127.0.0.1", "127.0.0.1:notaport", "[::1"] {
                let e = open_telemetry(bad).err().expect(bad);
                assert!(e.starts_with("telemetry endpoint "), "{e}");
                assert!(parse_telemetry_endpoint(bad).is_err());
            }
            assert_eq!(
                parse_telemetry_endpoint("[::1]:9").unwrap(),
                "[::1]:9".parse::<SocketAddr>().unwrap()
            );
            let (_tx, link) = open_telemetry("127.0.0.1:9").unwrap();
            assert_eq!(link.destination(), "127.0.0.1:9".parse().unwrap());
            assert_eq!(link.stop(), TelemetryReport::default());
            let mut r = TelemetryReport {
                sent: 1,
                send_errors: 2,
                ring_dropped: 3,
            };
            r.add(r);
            assert_eq!((r.sent, r.send_errors, r.ring_dropped), (2, 4, 6));
        }

        #[test]
        fn kp006_level_edge_cases() {
            assert_eq!(telemetry_level(f32::NAN).to_bits(), 0);
            assert_eq!(telemetry_level(-0.0).to_bits(), 0);
            assert_eq!(telemetry_level(f32::INFINITY), 1.0);
            assert_eq!(telemetry_level(f32::NEG_INFINITY), 0.0);
            assert_eq!(telemetry_level(0.5), 0.5);
        }

        proptest! {
            /// KP-006 (protocol §2.4): every level is in [0, 1], never NaN
            /// or -0.0, and values inside [0, 1] pass unchanged.
            #[test]
            fn kp006_level_is_clamped_and_canonical(bits in any::<u32>()) {
                let v = f32::from_bits(bits);
                let l = telemetry_level(v);
                prop_assert!((0.0..=1.0).contains(&l));
                prop_assert!(l.to_bits() != (-0.0f32).to_bits());
                if v > 0.0 && v <= 1.0 {
                    prop_assert_eq!(l.to_bits(), v.to_bits());
                }
            }
        }
    }
}
