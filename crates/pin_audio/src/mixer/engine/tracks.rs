//! Independent playheads for authored tracks. Only loader-owned resident
//! samples are read here. The audio callback never decodes or drops a sample.

use super::{Bus, Mixer, Registered, Source};
use crate::scene::{Hardware, TRACKS, TrackCommand};
use pin_core::SoundId;

pub(super) fn frames(ms: u64, rate: u32) -> u64 {
    let hz = u64::from(rate);
    (ms / 1000)
        .saturating_mul(hz)
        .saturating_add((ms % 1000) * hz / 1000)
}

#[derive(Clone, Copy)]
struct Voice {
    cmd: TrackCommand,
    bus: Bus,
    order: u64,
    position: u64,
    length: u64,
    age: u64,
    attack: u64,
    release: u64,
    remaining: u64,
}

impl Voice {
    fn left(self) -> u64 {
        let n = if self.cmd.looped {
            u64::MAX
        } else {
            self.length.saturating_sub(self.position)
        };
        if self.release > 0 {
            n.min(self.remaining)
        } else {
            n
        }
    }

    fn next(&mut self, sounds: &[Option<Registered>], rate: u32) -> (f32, f32) {
        let mut gain = self.cmd.gain;
        if self.age < self.attack {
            gain *= self.age as f32 / self.attack as f32;
        }
        if self.release != 0 {
            gain *= self.remaining as f32 / self.release as f32;
            self.remaining -= 1;
        }
        let p = self.position;
        self.age = self.age.saturating_add(1);
        self.position += 1;
        if self.position == self.length && self.cmd.looped {
            self.position = 0;
        }
        if let Some(hz) = self.cmd.chime_hz {
            // A struck metal bar: a short hammer transient and three
            // inharmonic bending modes with different decay constants.
            let t = p as f32 / rate as f32;
            let phase = std::f32::consts::TAU * f32::from(hz) * t;
            let amplitude = (1.0 - libm::expf(-1400.0 * t)) * gain;
            let x = amplitude
                * (0.64 * libm::sinf(phase) * libm::expf(-5.5 * t)
                    + 0.24 * libm::sinf(2.756 * phase) * libm::expf(-9.0 * t)
                    + 0.12 * libm::sinf(5.404 * phase) * libm::expf(-32.0 * t));
            return (x, x);
        }
        let Some(id) = self.cmd.sound else {
            return (0., 0.);
        };
        let Some(Registered {
            source: Source::Resident(s),
            ..
        }) = &sounds[id.index()]
        else {
            return (0., 0.);
        };
        let frame = if self.cmd.hardware == Hardware::Dmd {
            // Zero-order hold. Use absolute source position so splitting
            // a block or seeking a loop never changes the quantizer phase.
            let hz = u64::from(rate);
            (p * 12_000 / hz * hz).div_ceil(12_000)
        } else {
            p
        };
        let (l, r) = s.frame(frame as usize);
        if self.cmd.hardware == Hardware::Modern {
            return (l * gain, r * gain);
        }
        let mono = (l + r) * 0.5;
        let x = if self.cmd.hardware == Hardware::Dmd {
            libm::roundf(mono.clamp(-1., 1.) * 127.) / 127.
        } else {
            mono
        } * gain;
        (x, x)
    }
}

#[derive(Default)]
pub(super) struct Tracks {
    voices: [Option<Voice>; TRACKS],
    tails: [Option<Voice>; TRACKS],
    order: u64,
}

impl Tracks {
    pub(super) fn skip(&mut self, frames: u64) {
        for slot in self.voices.iter_mut().chain(&mut self.tails) {
            let Some(v) = slot else { continue };
            if frames >= v.left() {
                *slot = None;
                continue;
            }
            v.position = v.position.saturating_add(frames) % v.length;
            v.age = v.age.saturating_add(frames);
            v.remaining = v.remaining.saturating_sub(frames);
        }
    }

    pub(super) fn remove(&mut self, sound: SoundId) {
        for slot in self.voices.iter_mut().chain(&mut self.tails) {
            if slot.is_some_and(|v| v.cmd.sound == Some(sound)) {
                *slot = None
            }
        }
    }

    pub(super) fn active(&self, bus: Bus) -> usize {
        self.voices
            .iter()
            .flatten()
            .filter(|v| v.bus == bus)
            .count()
    }

    pub(super) fn callout_frames(&self) -> usize {
        self.voices
            .iter()
            .chain(&self.tails)
            .flatten()
            .filter(|v| v.bus == Bus::Callout)
            .map(|v| usize::try_from(v.left()).unwrap_or(usize::MAX))
            .max()
            .unwrap_or(0)
    }

    fn release(&mut self, i: usize, frames: u64) {
        // An emptied lane has nothing to release: its older fade-out finishes.
        let Some(mut v) = self.voices[i].take() else {
            return;
        };
        v.release = frames;
        v.remaining = frames;
        self.tails[i] = (frames != 0).then_some(v);
    }

    pub(super) fn render(
        &mut self,
        out: &mut [f32],
        sounds: &[Option<Registered>],
        rate: u32,
        duck: &[f32],
    ) {
        for slot in self.voices.iter_mut().chain(&mut self.tails) {
            let Some(v) = slot.as_mut() else { continue };
            for (o, &d) in out.chunks_exact_mut(2).zip(duck) {
                let (l, r) = v.next(sounds, rate);
                let g = if v.bus == Bus::Callout { 1.0 } else { d };
                o[0] += l * g;
                o[1] += r * g;
                if v.left() == 0 {
                    *slot = None;
                    break;
                }
            }
        }
    }
}

impl Mixer {
    /// Apply a resolved scene command at the next output frame. An explicit
    /// stop bypasses priorities. Unknown, expired or refused plays leave the
    /// current voice alone and return false. Music on this path must have
    /// been registered as a seekable resident sample, not a streamed track.
    pub fn track(&mut self, cmd: TrackCommand) -> bool {
        let i = usize::from(cmd.track);
        let rate = self.cfg.sample_rate;
        if i >= TRACKS || rate == 0 || cmd.fade_ms > 10_000 {
            return false;
        }
        let fade = frames(u64::from(cmd.fade_ms), rate);
        let current = self.tracks.voices[i];
        if cmd.is_stop() {
            if cmd.conditional && current.is_none_or(|v| v.cmd.owner != cmd.owner) {
                return false;
            }
            self.tracks.release(i, fade);
            if fade == 0 {
                // A stop without a fade also silences a fade-out in progress.
                self.tracks.tails[i] = None;
            }
            return true;
        }
        let replaceable = |v: Voice| cmd.interrupt && cmd.priority >= v.cmd.priority;
        if current.is_some_and(|v| !replaceable(v)) || !(0.0..=1.0).contains(&cmd.gain) {
            return false;
        }
        let (bus, length) = match (cmd.sound, cmd.chime_hz) {
            (Some(id), None) => {
                let Some(Some(Registered {
                    source: Source::Resident(s),
                    bus,
                })) = self.sounds.get(id.index())
                else {
                    self.unknown += 1;
                    return false;
                };
                (*bus, s.frames() as u64)
            }
            (None, Some(110..=1760)) if cmd.hardware == Hardware::Em && !cmd.looped => {
                (Bus::Sfx, frames(1500, rate))
            }
            _ => return false,
        };
        let age = frames(cmd.offset_ms, rate);
        if length == 0 || (!cmd.looped && age >= length) || self.cfg.max_voices[bus.index()] == 0 {
            return false;
        }
        // On a limited board, steal the oldest voice at the lowest
        // replaceable priority. Addressing another lane cannot bypass
        // that board's polyphony or interrupt protection.
        let limit = cmd.hardware.limit();
        let peers = self.tracks.voices.iter().enumerate().filter_map(|(k, v)| {
            let v = (*v)?;
            (k != i && cmd.hardware.competes(cmd, v.cmd)).then_some((k, v))
        });
        if peers.clone().count() >= limit {
            let Some((k, _)) = peers
                .filter(|(_, v)| replaceable(*v))
                .min_by_key(|(_, v)| (v.cmd.priority, v.order))
            else {
                return false;
            };
            self.tracks.release(k, fade);
            self.stolen += 1;
        }
        self.tracks.release(i, fade);
        self.tracks.voices[i] = Some(Voice {
            cmd,
            bus,
            length,
            age,
            order: self.tracks.order,
            position: age % length,
            attack: fade,
            release: 0,
            remaining: 0,
        });
        self.tracks.order = self.tracks.order.wrapping_add(1);
        true
    }
}
