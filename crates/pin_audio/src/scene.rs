//! Scene audio on the 1 ms timeline. Resolve names once at load time.
//! Ticking does not borrow the presentation, decode audio or allocate.

use pin_core::{SceneId, SoundId};

/// Independent lanes for authored audio, separate from direct sound effects.
pub const TRACKS: usize = 8;

/// Authored voice hardware. These values are also used by the web worklet.
#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hardware {
    /// One resonant chime and one mono mechanical sample.
    Em = 0,
    /// Up to four 12 kHz, 8 bit, mono voices.
    Dmd = 1,
    /// Full-rate stereo.
    #[default]
    Modern = 2,
}

/// A resolved play (sample or chime) or stop (neither source).
/// An owner identifies one scene activation. Persistent beds use owner 0.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TrackCommand {
    pub track: u8,
    pub sound: Option<SoundId>,
    pub chime_hz: Option<u16>,
    pub hardware: Hardware,
    pub gain: f32,
    pub looped: bool,
    pub tick: u64,
    pub offset_ms: u64,
    pub fade_ms: u32,
    pub priority: u8,
    pub interrupt: bool,
    pub owner: u64,
    /// Scene cleanup stops apply only if this owner still occupies the lane.
    pub conditional: bool,
}

impl Default for TrackCommand {
    fn default() -> Self {
        Self {
            track: 0,
            sound: None,
            chime_hz: None,
            hardware: Hardware::Modern,
            gain: 1.0,
            looped: false,
            tick: 0,
            offset_ms: 0,
            fade_ms: 0,
            priority: 0,
            interrupt: true,
            owner: 0,
            conditional: false,
        }
    }
}

impl TrackCommand {
    pub fn is_stop(self) -> bool {
        self.sound.is_none() && self.chime_hz.is_none()
    }
}

/// One cue in source order.
#[derive(Clone, Copy, Debug)]
pub struct Cue {
    pub start_ms: u64,
    pub persistent: bool,
    pub command: TrackCommand,
}

/// Compiled at load. The scene parser bounds cues to sixteen.
#[derive(Default)]
pub struct Timeline {
    pub duration_ms: u64,
    pub repeat: bool,
    pub cues: Vec<Cue>,
}

#[derive(Clone, Copy, Default)]
struct Cursor {
    id: SceneId,
    start: u64,
    next: usize,
    owned: u8,
    repeating: bool,
}

/// Single authoritative scheduler shared by the native loop and browser.
#[derive(Default)]
pub struct Scheduler {
    timelines: Vec<Timeline>,
    current: Option<Cursor>,
    owner: u64,
    active: [Option<TrackCommand>; TRACKS],
    order: [u64; TRACKS],
    sequence: u64,
    lengths: Vec<u64>,
}

impl Scheduler {
    /// Timelines in manifest scene-ID order. Discard an entirely silent library.
    pub fn new(timelines: Vec<Timeline>) -> Self {
        if timelines.iter().all(|t| t.cues.is_empty()) {
            return Self::default();
        }
        Self {
            timelines,
            ..Self::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        self.timelines.is_empty()
    }

    /// Bind the resident sample duration at load time, rounding up to
    /// whole milliseconds. Zero marks an unavailable sound. Until bound, a
    /// sample has unknown lifetime and is retained conservatively on resume.
    pub fn set_duration(&mut self, sound: SoundId, duration_ms: u64) {
        if self.lengths.len() <= sound.index() {
            self.lengths.resize(sound.index() + 1, u64::MAX);
        }
        self.lengths[sound.index()] = duration_ms;
    }

    /// Music referenced on the timeline needs independent seekable playheads.
    pub fn uses_sound(&self, sound: SoundId) -> bool {
        self.timelines
            .iter()
            .flat_map(|t| &t.cues)
            .any(|c| c.command.sound == Some(sound))
    }

    /// Run once at startup and once per simulation tick. Dispatch cue zero
    /// immediately, even for multiple replacements in the same tick.
    pub fn tick(&mut self, tick: u64, scenes: &[SceneId], mut emit: impl FnMut(TrackCommand)) {
        if self.is_empty() {
            return;
        }
        if scenes.is_empty() {
            self.advance(tick, &mut emit);
        }
        for &id in scenes {
            self.close(tick, &mut emit);
            self.current = Some(Cursor {
                id,
                start: tick,
                ..Cursor::default()
            });
            self.advance(tick, &mut emit);
        }
    }

    fn close(&mut self, tick: u64, emit: &mut impl FnMut(TrackCommand)) {
        if let Some(cursor) = self.current.take() {
            for (index, slot) in self.active.iter_mut().enumerate() {
                if cursor.owned & (1 << index) != 0 {
                    emit(TrackCommand {
                        track: index as u8,
                        tick,
                        owner: self.owner,
                        conditional: true,
                        ..TrackCommand::default()
                    });
                    if slot.is_some_and(|s| s.owner == self.owner) {
                        *slot = None;
                    }
                }
            }
        }
        self.owner = self.owner.wrapping_add(1).max(1);
    }

    fn advance(&mut self, tick: u64, emit: &mut impl FnMut(TrackCommand)) {
        let Some(mut cursor) = self.current else {
            return;
        };
        let index = usize::from(cursor.id.0);
        let Some(t) = self.timelines.get(index) else {
            return;
        };
        let duration = t.duration_ms;
        let mut elapsed = tick.saturating_sub(cursor.start);
        if duration > 0 && elapsed >= duration {
            let repeat = t.repeat;
            self.close(tick, emit);
            if !repeat {
                return;
            }
            // Seek straight to the current period after a long suspension.
            elapsed %= duration;
            cursor = Cursor {
                id: cursor.id,
                start: tick - elapsed,
                repeating: true,
                ..Cursor::default()
            };
        }
        let t = &self.timelines[index];
        while let Some(cue) = t.cues.get(cursor.next).filter(|c| c.start_ms <= elapsed) {
            cursor.next += 1;
            let mut cmd = cue.command;
            let i = usize::from(cmd.track);
            if i >= TRACKS {
                continue;
            }
            let at = cursor.start.saturating_add(cue.start_ms);
            for slot in &mut self.active {
                if slot.is_some_and(|s| !alive(s, at, &self.lengths)) {
                    *slot = None;
                }
            }
            let slot = &mut self.active[i];
            cmd.tick = tick;
            cmd.offset_ms = elapsed - cue.start_ms;
            if cmd.is_stop() {
                *slot = None;
            } else {
                if cue.persistent
                    && cmd.looped
                    && cursor.repeating
                    && slot.is_some_and(|s| s.owner == 0 && s.looped && s.sound == cmd.sound)
                {
                    continue;
                }
                if !cue.persistent {
                    cmd.owner = self.owner;
                    cursor.owned |= 1 << cmd.track;
                }
                // A suspended device cannot report refusal or completion.
                // Mirror the mixer's arbitration for recovery, while still
                // sending every authored command to the live device.
                if !slot.is_some_and(|s| !cmd.interrupt || s.priority > cmd.priority)
                    && alive(cmd, at, &self.lengths)
                {
                    let peers = self.active.iter().enumerate().filter_map(|(k, slot)| {
                        let old = (*slot)?;
                        (k != i && cmd.hardware.competes(cmd, old)).then_some((k, old))
                    });
                    if peers.clone().count() >= cmd.hardware.limit() {
                        let Some((k, _)) = peers
                            .filter(|(_, old)| cmd.interrupt && old.priority <= cmd.priority)
                            .min_by_key(|(k, old)| (old.priority, self.order[*k]))
                        else {
                            emit(cmd);
                            continue;
                        };
                        self.active[k] = None;
                    }
                    self.active[i] = Some(cmd);
                    self.sequence = self.sequence.wrapping_add(1);
                    self.order[i] = self.sequence;
                }
            }
            emit(cmd);
        }
        self.current = Some(cursor);
    }

    /// Restore a newly constructed audio device without starting a new scene.
    /// The mixer filters naturally expired shots against the actual sample length.
    pub fn resume(&self, tick: u64, mut emit: impl FnMut(TrackCommand)) {
        let mut slots = self.active;
        slots.sort_unstable_by_key(|c| c.map(|s| self.order[usize::from(s.track)]));
        for mut cmd in slots.into_iter().flatten() {
            if !alive(cmd, tick, &self.lengths) {
                continue;
            }
            cmd.offset_ms = cmd.offset_ms.saturating_add(tick.saturating_sub(cmd.tick));
            cmd.tick = tick;
            emit(cmd);
        }
    }
}

fn alive(cmd: TrackCommand, tick: u64, lengths: &[u64]) -> bool {
    let duration = match cmd.sound {
        Some(sound) => lengths.get(sound.index()).copied().unwrap_or(u64::MAX),
        None => 1500,
    };
    let start = cmd.tick.saturating_sub(cmd.offset_ms);
    duration != 0 && (cmd.looped || tick.saturating_sub(start) < duration)
}

impl Hardware {
    pub(crate) fn limit(self) -> usize {
        match self {
            Self::Em => 1,
            Self::Dmd => 4,
            Self::Modern => TRACKS,
        }
    }
    pub(crate) fn competes(self, cmd: TrackCommand, other: TrackCommand) -> bool {
        other.hardware == self
            && (self != Self::Em || other.chime_hz.is_some() == cmd.chime_hz.is_some())
    }
}
