//! The real-time mixer: buses, voices, voice stealing, ducking and the master
//! stage. Pure Rust; [`Mixer::render`] fills any interleaved stereo buffer, so
//! tests render offline and [`SdlOutput`](super::SdlOutput) only forwards.

mod tracks;

use std::sync::Arc;

use pin_core::SoundId;
use pin_core::schema::table::SoundBus;

use super::decode::Sample;
use super::ring::{SoundReceiver, SoundTrigger};
use super::stream::StreamedTrack;

/// Frames mixed per internal block (sizes the duck-curve scratch buffer).
const BLOCK_FRAMES: usize = 256;

/// A mixer bus. Indexes [`MixerConfig::max_voices`] as `bus as usize`.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]
pub enum Bus {
    /// Background music; ducked under callouts.
    Music = 0,
    /// Voice callouts; never ducked, and they duck the other two buses.
    Callout = 1,
    /// Sound effects; ducked under callouts.
    Sfx = 2,
}

impl Bus {
    /// All buses in index order.
    pub const ALL: [Bus; 3] = [Bus::Music, Bus::Callout, Bus::Sfx];

    /// Parses the `table.toml` `[[sounds]] bus` name (`"music"`, `"callout"`,
    /// `"sfx"`; case-sensitive).
    pub fn from_name(name: &str) -> Option<Bus> {
        match name {
            "music" => Some(Bus::Music),
            "callout" => Some(Bus::Callout),
            "sfx" => Some(Bus::Sfx),
            _ => None,
        }
    }

    /// The `table.toml` name.
    pub fn name(self) -> &'static str {
        match self {
            Bus::Music => "music",
            Bus::Callout => "callout",
            Bus::Sfx => "sfx",
        }
    }

    /// Index into per-bus arrays.
    pub fn index(self) -> usize {
        self as usize
    }
}

impl From<SoundBus> for Bus {
    fn from(b: SoundBus) -> Self {
        match b {
            SoundBus::Music => Bus::Music,
            SoundBus::Callout => Bus::Callout,
            SoundBus::Sfx => Bus::Sfx,
        }
    }
}

/// Mixer settings (see [`Default`] for the planned values).
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct MixerConfig {
    /// Output rate in Hz (48 000).
    pub sample_rate: u32,
    /// Frames per audio buffer (256).
    pub buffer_frames: usize,
    /// Voice limit per bus `[music, callout, sfx]` (`[2, 4, 24]`).
    pub max_voices: [usize; 3],
    /// Music and sfx multiplier while a callout plays (0.35).
    pub duck_gain: f32,
    /// Ramp length from 1.0 down to `duck_gain`, in ms (30).
    pub duck_attack_ms: f32,
    /// Ramp length from `duck_gain` back to 1.0, in ms (250).
    pub duck_release_ms: f32,
    /// Gain applied to the sum before clipping (1.0).
    pub master_gain: f32,
}

impl Default for MixerConfig {
    fn default() -> Self {
        Self {
            sample_rate: 48_000,
            buffer_frames: 256,
            max_voices: [2, 4, 24],
            duck_gain: 0.35,
            duck_attack_ms: 30.0,
            duck_release_ms: 250.0,
            master_gain: 1.0,
        }
    }
}

/// Where a registered sound's frames come from.
enum Source {
    /// Fully decoded, shared with the loader.
    Resident(Arc<Sample>),
    /// Streamed from its compressed bytes through a bounded ring (music
    /// bus only; module docs, "Streaming").
    Streamed(Box<StreamedTrack>),
}

struct Registered {
    source: Source,
    bus: Bus,
}

impl Registered {
    /// Stored channels (1 or 2).
    fn channels(&self) -> usize {
        match &self.source {
            Source::Resident(s) => s.channels(),
            Source::Streamed(t) => t.channels(),
        }
    }
}

#[derive(Copy, Clone, Debug, Default)]
struct Voice {
    active: bool,
    /// Index into `Mixer::sounds`.
    sound: u16,
    /// Next frame of the sample to play.
    pos: usize,
    gain: f32,
    /// Arrival number of the trigger that started the voice (its age).
    seq: u64,
}

/// The audio-thread mixer (see the module docs for the exact semantics).
pub struct Mixer {
    cfg: MixerConfig,
    triggers: SoundReceiver,
    mechanics: crate::mechanics::Mechanics,
    tracks: tracks::Tracks,
    pending: Option<crate::scene::TrackCommand>,
    track_frame: u64,
    sounds: Vec<Option<Registered>>,
    /// One fixed-size slot array per bus (`cfg.max_voices`).
    voices: [Vec<Voice>; 3],
    duck: f64,
    duck_target: f64,
    attack_step: f64,
    release_step: f64,
    duck_curve: Vec<f32>,
    /// Scratch for one block of a streamed voice (`2 × BLOCK_FRAMES`).
    stream_buf: Vec<f32>,
    clock: u64,
    /// Triggers started so far; numbers voices in arrival order.
    next_seq: u64,
    stolen: u64,
    unknown: u64,
    /// Paused (KP-223): `render` writes exact silence and advances nothing.
    paused: bool,
}

fn ramp_step(span: f64, ms: f32, rate: u32) -> f64 {
    let frames = f64::from(ms) * f64::from(rate) / 1000.0;
    if frames > 0.0 && frames.is_finite() {
        span / frames
    } else {
        f64::INFINITY
    }
}

impl Mixer {
    /// Builds a mixer; all voice storage and scratch buffers are allocated
    /// here, so [`render`](Self::render) never allocates.
    pub fn new(cfg: MixerConfig, triggers: SoundReceiver) -> Self {
        let duck_target = if cfg.duck_gain.is_finite() {
            f64::from(cfg.duck_gain.max(0.0))
        } else {
            1.0
        };
        let span = (1.0 - duck_target).abs();
        Self {
            triggers,
            mechanics: crate::mechanics::Mechanics::new(cfg.sample_rate),
            tracks: tracks::Tracks::default(),
            pending: None,
            track_frame: 0,
            sounds: Vec::new(),
            voices: cfg.max_voices.map(|n| vec![Voice::default(); n]),
            duck: 1.0,
            duck_target,
            attack_step: ramp_step(span, cfg.duck_attack_ms, cfg.sample_rate),
            release_step: ramp_step(span, cfg.duck_release_ms, cfg.sample_rate),
            duck_curve: vec![1.0; BLOCK_FRAMES],
            stream_buf: vec![0.0; 2 * BLOCK_FRAMES],
            clock: 0,
            next_seq: 0,
            stolen: 0,
            unknown: 0,
            paused: false,
            cfg,
        }
    }

    /// The configuration the mixer was built with.
    pub fn config(&self) -> &MixerConfig {
        &self.cfg
    }

    /// Registers (or replaces) sound `id` on `bus`. Load time only: may
    /// allocate. Replacing a sound stops the voices playing its old sample.
    pub fn register(&mut self, id: SoundId, sample: Arc<Sample>, bus: Bus) {
        self.insert(
            id,
            Registered {
                source: Source::Resident(sample),
                bus,
            },
        );
    }

    /// Registers (or replaces) sound `id` as a streamed track (module docs,
    /// "Streaming"). Load time only: may allocate. Only [`Bus::Music`] is
    /// accepted; any other bus hands the track back unchanged and registers
    /// nothing. Replacing a sound (resident or streamed) stops the voices
    /// playing it, and a replaced streamed track is dropped (its loader
    /// stopped and its ring returned to its budget).
    pub fn register_stream(
        &mut self,
        id: SoundId,
        track: StreamedTrack,
        bus: Bus,
    ) -> Result<(), StreamedTrack> {
        if bus != Bus::Music {
            return Err(track);
        }
        self.insert(
            id,
            Registered {
                source: Source::Streamed(Box::new(track)),
                bus,
            },
        );
        Ok(())
    }

    /// Frames of streamed tracks the loader had not supplied in time
    /// (rendered as silence), summed over every registered streamed track.
    pub fn stream_underruns(&self) -> u64 {
        self.sounds
            .iter()
            .flatten()
            .map(|r| match &r.source {
                Source::Streamed(t) => t.underruns(),
                Source::Resident(_) => 0,
            })
            .sum()
    }

    fn insert(&mut self, id: SoundId, reg: Registered) {
        self.tracks.remove(id);
        let i = usize::from(id.0);
        if self.sounds.len() <= i {
            self.sounds.resize_with(i + 1, || None);
        } else if self.sounds[i].is_some() {
            for v in self.voices.iter_mut().flatten() {
                if v.active && v.sound == id.0 {
                    v.active = false;
                }
            }
        }
        // The old registration (and a streamed track's loader) drops here.
        self.sounds[i] = Some(reg);
    }

    /// Whether `id` has been registered.
    pub fn is_registered(&self, id: SoundId) -> bool {
        matches!(self.sounds.get(usize::from(id.0)), Some(Some(_)))
    }

    /// Pauses (`true`) or resumes (`false`) the whole mix (KP-223): music,
    /// effects, mechanical sounds and scene tracks. While paused,
    /// [`render`](Self::render) fills its output with exact 0.0 and
    /// advances nothing: no voice or stream position, no duck envelope, no
    /// scene track, no trigger is drained (they wait in their ring) and
    /// [`frames_rendered`](Self::frames_rendered) does not move. Resuming
    /// continues every voice from the sample it had reached. Takes effect
    /// from the next `render` call (within one audio buffer).
    pub fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
    }

    /// Whether the mix is paused ([`set_paused`](Self::set_paused)).
    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Mixes into `out` (interleaved stereo; an odd trailing value is set to
    /// 0). Drains every pending trigger first, so a trigger's first frame is
    /// frame 0 of this call. Never allocates, locks or blocks. While paused
    /// ([`set_paused`](Self::set_paused)) it only writes 0.0 to all of `out`.
    pub fn render(&mut self, out: &mut [f32]) {
        if self.paused {
            out.fill(0.0);
            return;
        }
        self.drain();
        let frames = out.len() / 2;
        if out.len() % 2 == 1 {
            out[out.len() - 1] = 0.0;
        }
        let mut done = 0;
        let mut budget = self.triggers.capacity();
        if self.triggers.overflowed() {
            self.tracks = tracks::Tracks::default();
            self.pending = None;
            for _ in 0..budget {
                if self.triggers.pop_track().is_none() {
                    break;
                }
            }
        }
        let now = self
            .triggers
            .latest_tick()
            .map(|t| tracks::frames(t, self.cfg.sample_rate));
        // Seek to simulation time after a suspended or starved callback.
        // Preserve small batches so a one-millisecond cue is not dropped.
        if let Some(frame) = now
            && frame.saturating_sub(self.track_frame) > 2 * BLOCK_FRAMES as u64
        {
            self.tracks.skip(frame - self.track_frame);
            self.track_frame = frame;
        }
        while done < frames {
            let mut n = (frames - done).min(BLOCK_FRAMES);
            while budget > 0 {
                let Some(mut cmd) = self.pending.take().or_else(|| self.triggers.pop_track())
                else {
                    budget = 0;
                    break;
                };
                let due = tracks::frames(cmd.tick, self.cfg.sample_rate);
                if due > self.track_frame {
                    self.pending = Some(cmd);
                    n = n.min(usize::try_from(due - self.track_frame).unwrap_or(usize::MAX));
                    break;
                }
                let late = self.track_frame - due;
                let rate = u64::from(self.cfg.sample_rate.max(1));
                cmd.offset_ms = cmd
                    .offset_ms
                    .saturating_add(late.saturating_mul(1000) / rate);
                self.track(cmd);
                budget -= 1;
            }
            // A paused native table cannot run scene voices indefinitely.
            // Web Audio owns its own suspension, and never sets this clock.
            let active =
                now.is_none_or(|t| self.track_frame < t.saturating_add(2 * BLOCK_FRAMES as u64));
            self.render_block(&mut out[2 * done..2 * (done + n)], active);
            if active {
                self.track_frame = self.track_frame.saturating_add(n as u64)
            }
            done += n;
        }
        self.clock += frames as u64;
    }

    /// Voices currently playing on `bus`.
    pub fn active_voices(&self, bus: Bus) -> usize {
        self.voices[bus.index()].iter().filter(|v| v.active).count() + self.tracks.active(bus)
    }

    /// Voices cut off by a newer trigger on a full bus.
    pub fn stolen_voices(&self) -> u64 {
        self.stolen
    }

    /// Triggers for sound ids that were never registered.
    pub fn unknown_sounds(&self) -> u64 {
        self.unknown
    }

    /// Current music/sfx duck multiplier (1.0 = no duck).
    pub fn duck_level(&self) -> f32 {
        self.duck as f32
    }

    /// Frames rendered since construction.
    pub fn frames_rendered(&self) -> u64 {
        self.clock
    }

    fn drain(&mut self) {
        for _ in 0..self.triggers.capacity().min(256) {
            let Some(cue) = self.triggers.motion() else {
                break;
            };
            if self.cfg.max_voices[Bus::Sfx.index()] != 0 {
                self.mechanics.cue(cue);
            }
        }

        // Bounded so a producer pushing concurrently cannot keep us here.
        for _ in 0..self.triggers.capacity() {
            match self.triggers.pop() {
                Some(t) => self.start(t),
                None => break,
            }
        }
    }

    fn start(&mut self, t: SoundTrigger) {
        let Some(Some(reg)) = self.sounds.get(usize::from(t.sound.0)) else {
            self.unknown += 1;
            return;
        };
        let voices = &mut self.voices[reg.bus.index()];
        match &reg.source {
            Source::Resident(s) if s.frames() == 0 => return,
            Source::Resident(_) => {}
            Source::Streamed(track) => {
                // One voice per streamed track: ignored while it plays.
                if track.is_empty_source()
                    || voices.iter().any(|v| v.active && v.sound == t.sound.0)
                {
                    return;
                }
            }
        }
        let mut stolen_sound = None;
        let slot = match voices.iter().position(|v| !v.active) {
            Some(free) => free,
            None => {
                // Oldest = earliest trigger (sequence numbers are unique, so
                // the slot tie-break below never decides in practice).
                let Some((oldest, _)) = voices.iter().enumerate().min_by_key(|(i, v)| (v.seq, *i))
                else {
                    return; // max_voices == 0: the bus is muted.
                };
                self.stolen += 1;
                stolen_sound = Some(voices[oldest].sound);
                oldest
            }
        };
        voices[slot] = Voice {
            active: true,
            sound: t.sound.0,
            pos: 0,
            gain: if t.gain > 0.0 { t.gain } else { 0.0 },
            seq: self.next_seq,
        };
        self.next_seq += 1;
        // A stolen streamed voice rewinds its track for the next trigger.
        if let Some(old) = stolen_sound
            && let Some(Some(Registered {
                source: Source::Streamed(track),
                ..
            })) = self.sounds.get_mut(usize::from(old))
        {
            track.rewind();
        }
    }

    fn render_block(&mut self, out: &mut [f32], scene_active: bool) {
        let n = out.len() / 2;
        out.fill(0.0);

        // Callouts only end during a block (none start), so "a callout is
        // active at frame k" is "k < the longest remaining callout".
        let callout_left = self.voices[Bus::Callout.index()]
            .iter()
            .filter(|v| v.active)
            .filter_map(|v| {
                self.sounds[usize::from(v.sound)]
                    .as_ref()
                    .map(|r| match &r.source {
                        Source::Resident(s) => s.frames() - v.pos,
                        // Streams are music-only; never on the callout bus.
                        Source::Streamed(_) => 0,
                    })
            })
            .max()
            .unwrap_or(0)
            .max(if scene_active {
                self.tracks.callout_frames()
            } else {
                0
            });
        // Frame k is mixed with the multiplier as it stands, then the
        // multiplier takes one ramp step (attack if a callout played frame k).
        for (k, d) in self.duck_curve[..n].iter_mut().enumerate() {
            *d = self.duck as f32;
            self.duck = if k < callout_left {
                if self.duck > self.duck_target {
                    (self.duck - self.attack_step).max(self.duck_target)
                } else {
                    (self.duck + self.attack_step).min(self.duck_target)
                }
            } else if self.duck < 1.0 {
                (self.duck + self.release_step).min(1.0)
            } else {
                (self.duck - self.release_step).max(1.0)
            };
        }

        for bus in Bus::ALL {
            let ducked = bus != Bus::Callout;
            for v in self.voices[bus.index()].iter_mut().filter(|v| v.active) {
                let Some(reg) = self.sounds[usize::from(v.sound)].as_mut() else {
                    v.active = false;
                    continue;
                };
                let ch = reg.channels();
                let duck = if ducked {
                    Some(&self.duck_curve[..n])
                } else {
                    None
                };
                match &mut reg.source {
                    Source::Resident(sample) => {
                        let avail = (sample.frames() - v.pos).min(n);
                        let src = &sample.data()[ch * v.pos..ch * (v.pos + avail)];
                        mix_voice(out, src, ch, v.gain, duck);
                        v.pos += avail;
                        if v.pos >= sample.frames() {
                            v.active = false;
                        }
                    }
                    Source::Streamed(track) => {
                        let (len, ended) = track.read(&mut self.stream_buf, n);
                        mix_voice(out, &self.stream_buf[..ch * len], ch, v.gain, duck);
                        v.pos += len;
                        if ended {
                            v.active = false;
                            track.rewind();
                        }
                    }
                }
            }
        }

        if scene_active {
            self.tracks.render(
                out,
                &self.sounds,
                self.cfg.sample_rate,
                &self.duck_curve[..n],
            );
        }
        self.mechanics.render(out, &self.duck_curve[..n]);
        // Master gain, then a hard clip to [-1, 1] (NaN → 0).
        let m = self.cfg.master_gain;
        for o in out.iter_mut() {
            let v = *o * m;
            *o = if v.is_nan() { 0.0 } else { v.clamp(-1.0, 1.0) };
        }
    }
}

/// Adds one voice's frames `src` (`ch` = 1 or 2 values per frame) times
/// `g` (and the duck curve `duck` when the bus is ducked) to the
/// interleaved stereo `out`. The layout is chosen once per voice per block.
/// Mono is panned to both sides here: `s * g * d` evaluated once and added
/// to each side is bit-identical to mixing a duplicated stereo copy (same
/// operands, same left-to-right order).
fn mix_voice(out: &mut [f32], src: &[f32], ch: usize, g: f32, duck: Option<&[f32]>) {
    match (ch == 1, duck) {
        (true, Some(duck)) => {
            for ((o, &s), d) in out.chunks_exact_mut(2).zip(src).zip(duck) {
                let v = s * g * d;
                o[0] += v;
                o[1] += v;
            }
        }
        (true, None) => {
            for (o, &s) in out.chunks_exact_mut(2).zip(src) {
                let v = s * g;
                o[0] += v;
                o[1] += v;
            }
        }
        (false, Some(duck)) => {
            for ((o, s), d) in out.chunks_exact_mut(2).zip(src.chunks_exact(2)).zip(duck) {
                o[0] += s[0] * g * d;
                o[1] += s[1] * g * d;
            }
        }
        (false, None) => {
            for (o, s) in out.chunks_exact_mut(2).zip(src.chunks_exact(2)) {
                o[0] += s[0] * g;
                o[1] += s[1] * g;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::ring::trigger_ring;
    use super::*;

    fn dup(x: &[f32]) -> Vec<f32> {
        x.iter().flat_map(|&v| [v, v]).collect()
    }

    /// Deterministic pseudo-random values in roughly [-1.5, 1.5] (some above
    /// full scale, so the clip is exercised).
    fn signal(n: usize, seed: u32) -> Vec<f32> {
        let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x as f32 / u32::MAX as f32) * 3.0 - 1.5
            })
            .collect()
    }

    /// Renders `blocks` blocks of 256 frames with the given sounds and
    /// triggers `(block, id, gain)`; `mono` chooses mono storage or the
    /// duplicated-stereo copy of the same frames.
    fn render(
        cfg: MixerConfig,
        sounds: &[(Vec<f32>, Bus)],
        triggers: &[(usize, u16, f32)],
        blocks: usize,
        mono: bool,
    ) -> Vec<u32> {
        let (mut tx, rx) = trigger_ring(64);
        let mut m = Mixer::new(cfg, rx);
        for (i, (x, bus)) in sounds.iter().enumerate() {
            let s = if mono {
                Sample::from_mono(x)
            } else {
                Sample::from_interleaved(dup(x))
            };
            assert_eq!(s.channels(), if mono { 1 } else { 2 });
            m.register(SoundId(i as u16), Arc::new(s), *bus);
        }
        let mut out = vec![0.0f32; 2 * 256];
        let mut all = Vec::new();
        for b in 0..blocks {
            for &(at, id, gain) in triggers {
                if at == b {
                    assert!(tx.send(SoundTrigger {
                        sound: SoundId(id),
                        gain,
                    }));
                }
            }
            m.render(&mut out);
            all.extend(out.iter().map(|v| v.to_bits()));
        }
        all
    }

    /// KP-223 requirement 7: while paused `render` writes exact zeros over
    /// the whole buffer (also an odd tail), advances no voice and no frame
    /// count, drains no trigger, and leaves the duck level; resuming
    /// continues every voice from the sample it had reached, so the paused
    /// render equals the unpaused one with the paused blocks cut out.
    #[test]
    fn paused_render_is_silent_and_resume_continues_at_the_same_sample() {
        let cfg = MixerConfig {
            duck_gain: 0.4,
            duck_attack_ms: 5.0,
            duck_release_ms: 5.0,
            ..MixerConfig::default()
        };
        let music = signal(4_000, 7);
        let callout = signal(600, 8);
        let build = || {
            let (mut tx, rx) = trigger_ring(16);
            let mut m = Mixer::new(cfg, rx);
            m.register(SoundId(0), Arc::new(Sample::from_mono(&music)), Bus::Music);
            m.register(
                SoundId(1),
                Arc::new(Sample::from_mono(&callout)),
                Bus::Callout,
            );
            for id in [0u16, 1] {
                assert!(tx.send(SoundTrigger {
                    sound: SoundId(id),
                    gain: 0.5,
                }));
            }
            (tx, m)
        };
        let (_tx_a, mut plain) = build();
        let (mut tx_b, mut paused) = build();
        let mut a = vec![0.0f32; 2 * 256];
        let mut b = vec![0.0f32; 2 * 256];
        plain.render(&mut a);
        paused.render(&mut b);
        assert_eq!(a, b);
        assert!(!paused.is_paused());
        paused.set_paused(true);
        assert!(paused.is_paused());
        let (frames, duck, voices) = (
            paused.frames_rendered(),
            paused.duck_level(),
            paused.active_voices(Bus::Music) + paused.active_voices(Bus::Callout),
        );
        assert!(voices == 2 && duck < 1.0, "{voices} {duck}");
        // A trigger sent while paused waits in the ring (an unregistered id
        // is counted only when drained).
        assert!(tx_b.send(SoundTrigger {
            sound: SoundId(9),
            gain: 1.0,
        }));
        let mut odd = vec![0.5f32; 2 * 300 + 1];
        for _ in 0..5 {
            paused.render(&mut odd);
            assert!(odd.iter().all(|v| v.to_bits() == 0), "exact +0.0");
            assert_eq!(paused.frames_rendered(), frames);
            assert_eq!(paused.duck_level(), duck);
            assert_eq!(
                paused.active_voices(Bus::Music) + paused.active_voices(Bus::Callout),
                voices
            );
            assert_eq!(paused.unknown_sounds(), 0);
        }
        paused.set_paused(false);
        let mut a2 = vec![0.0f32; 2 * 256];
        let mut b2 = vec![0.0f32; 2 * 256];
        plain.render(&mut a2);
        paused.render(&mut b2);
        // The same samples as if the pause never happened; the trigger
        // that waited is drained now.
        assert_eq!(a2, b2);
        assert_eq!(paused.unknown_sounds(), 1);
        assert_eq!(paused.frames_rendered(), plain.frames_rendered());
    }

    /// #227: mono voices on every bus, with gains,
    /// a callout duck, master gain and clipping, mix bit-identically to the
    /// same frames stored as duplicated stereo.
    #[test]
    fn mono_mix_is_bit_identical() {
        for (master, duck_gain) in [(1.0f32, 0.35f32), (0.7, 0.0), (1.9, 0.5)] {
            let cfg = MixerConfig {
                master_gain: master,
                duck_gain,
                duck_attack_ms: 2.0,
                duck_release_ms: 3.0,
                ..MixerConfig::default()
            };
            let sounds = vec![
                (signal(1_500, 1), Bus::Music),
                (signal(300, 2), Bus::Callout),
                (signal(700, 3), Bus::Sfx),
                (signal(90, 4), Bus::Sfx),
                (signal(0, 5), Bus::Sfx),
            ];
            let triggers = [
                (0usize, 0u16, 0.8f32),
                (0, 2, 1.3),
                (1, 1, 0.9),
                (1, 3, 0.5),
                (2, 3, 2.0),
                (2, 4, 1.0),
                (3, 1, 1.1),
                (3, 2, f32::NAN),
                (4, 0, 0.25),
            ];
            let a = render(cfg, &sounds, &triggers, 9, true);
            let b = render(cfg, &sounds, &triggers, 9, false);
            assert_eq!(a.len(), 9 * 512);
            assert_eq!(a, b, "master {master}, duck {duck_gain}");
            // Not trivially silent, and the clip was reached.
            assert!(a.iter().any(|&v| f32::from_bits(v) != 0.0));
            assert!(a.iter().any(|&v| f32::from_bits(v).abs() == 1.0));
        }
    }

    /// A voice that ends mid-block and a mixer mixing mono and stereo voices
    /// together: identical to all-stereo storage.
    #[test]
    fn mixed_layouts_match_stereo() {
        let (mut tx, rx) = trigger_ring(8);
        let (mut tx2, rx2) = trigger_ring(8);
        let mut a = Mixer::new(MixerConfig::default(), rx);
        let mut b = Mixer::new(MixerConfig::default(), rx2);
        let x = signal(300, 9);
        a.register(SoundId(0), Arc::new(Sample::from_mono(&x)), Bus::Sfx);
        b.register(
            SoundId(0),
            Arc::new(Sample::from_interleaved(dup(&x))),
            Bus::Sfx,
        );
        let st = Sample::from_interleaved(signal(400, 10));
        a.register(SoundId(1), Arc::new(st.clone()), Bus::Callout);
        b.register(SoundId(1), Arc::new(st), Bus::Callout);
        for t in [&mut tx, &mut tx2] {
            for id in [0u16, 1] {
                assert!(t.send(SoundTrigger {
                    sound: SoundId(id),
                    gain: 0.6,
                }));
            }
        }
        let (mut oa, mut ob) = (vec![0.0f32; 1_000], vec![0.0f32; 1_000]);
        a.render(&mut oa);
        b.render(&mut ob);
        assert!(oa.iter().zip(&ob).all(|(p, q)| p.to_bits() == q.to_bits()));
        assert_eq!(a.active_voices(Bus::Sfx), 0);
        assert_eq!(a.active_voices(Bus::Callout), 0);
    }

    /// #227: the SSF roll loop built from a mono
    /// sample renders bit-identically to one built from its duplicated
    /// stereo copy.
    #[test]
    fn roll_loop_mono_matches_stereo() {
        use crate::ssf::{CHANNELS, SsfConfig, SsfMixer};
        use pin_core::haptics::{HapticEvent, HapticKind};
        let x = signal(480, 21);
        let run = |s: Sample| {
            let mut m = SsfMixer::new(SsfConfig::default());
            m.set_roll_loop(&s);
            m.feed(HapticEvent::new(
                0,
                HapticKind::BallRoll {
                    ball: 1,
                    position_mm: [10.0, 400.0, 0.0],
                    mass_kg: 0.0806,
                    speed_m_s: 2.5,
                },
                1.0,
            ));
            let mut out = vec![0.0f32; CHANNELS * 2_000];
            m.render(&mut out);
            out.iter().map(|v| v.to_bits()).collect::<Vec<u32>>()
        };
        let a = run(Sample::from_mono(&x));
        let b = run(Sample::from_interleaved(dup(&x)));
        assert_eq!(a, b);
        assert!(a.iter().any(|&v| f32::from_bits(v) != 0.0));
    }
}
