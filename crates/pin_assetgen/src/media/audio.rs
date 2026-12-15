//! Original arrangements. Sequence one sixteenth at a time, with fixed
//! sample clocks and separate transient, bass, pad and melody envelopes.

use super::Show;
use pin_core::fmath::min_f32;
use std::io::Cursor;

const RATE: usize = 24_000;
const WAVE: usize = 4096;

struct Band {
    sine: [f32; WAVE],
    pitch: [f32; 96],
    noise: u32,
}

impl Band {
    fn new() -> Self {
        Self {
            sine: std::array::from_fn(|i| {
                libm::sinf(i as f32 * std::f32::consts::TAU / WAVE as f32)
            }),
            pitch: std::array::from_fn(|i| 440.0 * libm::exp2f((i as f32 - 69.0) / 12.0)),
            noise: 0x51c3_9917,
        }
    }

    fn tone(&self, phase: f32) -> f32 {
        self.sine[((phase * WAVE as f32) as i32 as usize) & (WAVE - 1)]
    }

    fn hiss(&mut self) -> f32 {
        self.noise = self
            .noise
            .wrapping_mul(1_664_525)
            .wrapping_add(1_013_904_223);
        (self.noise as i32 as f32) / 2_147_483_648.0
    }

    fn music(&mut self, show: Show, sample: usize, intro: bool) -> [f32; 2] {
        // Different tempi, progressions, pulse shapes and accent maps.
        let (stride, roots, riff, accent) = match show {
            Show::Dive => (
                3600,
                [29, 36, 34, 32, 29, 32, 36, 39],
                [19, 15, 7, 12, 22, 19, 14, 7],
                0b0100_0001_0001_0101,
            ),
            Show::Post => (
                3000,
                [31, 34, 36, 38, 31, 29, 34, 33],
                [0, 3, 7, 10, 12, 15, 7, 5],
                0b0011_0010_1010_1001,
            ),
            Show::Circuit => (
                2400,
                [33, 33, 29, 31, 33, 36, 38, 31],
                [0, 7, 12, 10, 0, 3, 7, 15],
                0b1011_0110_1011_0101,
            ),
            Show::Flight => (
                3000,
                [38, 34, 41, 36, 38, 34, 36, 33],
                [7, 12, 15, 19, 22, 19, 15, 12],
                0b0010_0101_0010_1001,
            ),
            _ => (
                2880,
                [36, 41, 39, 34, 36, 39, 41, 43],
                [0, 12, 7, 15, 6, 12, 10, 3],
                0b0101_0010_1100_1001,
            ),
        };
        let step = if intro { 3000 } else { stride };
        let n = sample / step;
        let bar = n / 16;
        let beat = n % 16;
        let root = roots[bar % roots.len()];
        let u = (sample % step) as f32 / step as f32;
        let b = sample % (step * 16);
        let t = b as f32 / RATE as f32;
        let local = |steps: usize| (sample % (step * steps)) as f32 / (step * steps) as f32;
        let attack = |x: f32| min_f32(x * 32., 1.);
        let env = |x: f32| attack(x) * (1. - x);
        let wave = |p| self.tone(p);
        let base = self.pitch[root];
        // Slow stereo voicing. Pick the third from the harmony of the bar.
        let third = match root % 12 {
            0 | 5 | 10 => 4,
            _ => 3,
        };
        let mut stereo = [0.; 2];
        for (i, shift) in [12, 12 + third, 19, 26].into_iter().enumerate() {
            let phase = t * self.pitch[root + shift];
            let level = 0.075 * env(local(16)) * min_f32(1. - local(16), 0.5) * 2.;
            stereo[i % 2] += level * (wave(phase) + 0.64 * wave(phase * 1.004));
        }
        let note = root + 12 + riff[(n / 2 + bar * 3) % 8];
        let p = local(2) * (2 * step) as f32 / RATE as f32 * self.pitch[note];
        let bell = wave(p + 0.22 * (1. - local(2)) * wave(p * 2.01));
        let lead = match show {
            Show::Circuit => 0.65 * wave(p) + 0.25 * wave(p * 3.) + 0.1 * wave(p * 5.),
            Show::Dive => 0.71 * wave(p) + 0.29 * wave(p * 2.003 + wave(p * 0.007)),
            Show::Flight => 0.7 * bell + 0.3 * wave(p * 2.),
            _ => bell,
        };
        let gate = if accent & (1 << (beat & !1)) != 0 || beat.is_multiple_of(4) {
            1.
        } else {
            0.33
        };
        let melodic = 0.21 * gate * lead * env(local(2));
        stereo[(n / 2) % 2] += melodic;
        stereo[(n / 2 + 1) % 2] += melodic * 0.52;
        // The bass pulses between the on-beat and off-beat accents.
        let bass_t = u * step as f32 / RATE as f32;
        let freq = if beat == 14 { base * 1.5 } else { base };
        let bass = (wave(freq * bass_t) + 0.36 * wave(freq * bass_t * 2.)) * env(u);
        let bass = bass
            * if accent & (1 << beat) != 0 {
                0.22
            } else {
                0.06
            };
        let k = local(4);
        let kick = wave(42. * k + 4. * k * (2. - k)) * env(k) * (1. - k) * (1. - k);
        let hiss = self.hiss();
        let hat = if beat.is_multiple_of(2) { 0.06 } else { 0.021 };
        let snare = if beat % 8 == 4 { 0.19 } else { 0. };
        let kit = 0.34 * kick + (snare + hat) * hiss * env(u) * (1. - u) * (1. - u);
        for v in &mut stereo {
            *v += if intro { 0.38 * bass } else { bass + kit };
        }
        stereo
    }

    fn cue(&mut self, show: Show, name: &str, pos: usize, len: usize) -> [f32; 2] {
        let x = pos as f32 / len as f32;
        let t = pos as f32 / RATE as f32;
        let hiss = self.hiss();
        let wave = |p| self.tone(p);
        let freq = match show {
            Show::Dive => 349.228,
            Show::Flight => 293.665,
            Show::Circuit => 220.,
            _ => 261.626,
        };
        match name {
            "sfx_pass" if show == Show::Dive => {
                let sonar = |t: f32| {
                    if t < 0. {
                        return 0.;
                    }
                    let d = libm::expf(-9. * t);
                    0.41 * d * wave(t * 1032. - 1.8 * d)
                };
                [
                    sonar(t) + 0.37 * sonar(t - 0.28),
                    0.64 * sonar(t) + 0.63 * sonar(t - 0.24),
                ]
            }
            "sfx_click" => {
                let d = (1. - x) * (1. - x);
                [(0.43 * hiss + 0.28 * wave(t * 270.) + 0.21 * wave(t * 818.)) * d * d * d; 2]
            }
            "sfx_beep" => {
                // Divided square-wave oscillators and a simple decay gate.
                let f = [523., 659., 784., 1046.][pos / 2400];
                let env = 1. - (pos % 2400) as f32 / 2400.;
                [wave(f * t).signum() * env * 0.34; 2]
            }
            "sfx_route" => {
                let f = [392., 523., 659., 784., 1046., 784.][pos / 2400];
                let env = 1. - (pos % 2400) as f32 / 2400.;
                [(wave(f * t) + 0.32 * wave(2. * f * t)) * env * 0.44; 2]
            }
            "sfx_reel" => {
                // One electromechanical step per scoring pulse. The pull,
                // pawl seating and spring return excite the same wooden box
                // at different strengths. Keep enough quiet tail for the
                // award chimes, even when several scores arrive in a row.
                let mut out = 0.;
                for (at, force, pitch) in [
                    (0.003, 0.94, 1.0),
                    (0.016, 0.61, 1.16),
                    (0.049, 0.73, 0.93),
                    (0.055, 0.28, 1.31),
                ] {
                    let age = t - at;
                    if age < 0. {
                        break;
                    }
                    let phase = pitch * age;
                    let pawl =
                        0.54 * hiss + 0.27 * wave(2216. * phase) + 0.19 * wave(3694. * phase);
                    let case = 0.31 * wave(294. * phase)
                        + 0.18 * wave(647. * phase)
                        + 0.14 * wave(1001. * phase);
                    out +=
                        force * (pawl * libm::expf(-550. * age) + case * libm::expf(-125. * age));
                }
                [out; 2]
            }
            "sfx_pass" => {
                let phase = match show {
                    Show::Flight => t * (720. - 460. * x),
                    Show::Circuit => t * (65. + 125. * x),
                    _ => t * (500. + 410. * wave(3. * x)),
                };
                let v = (wave(phase) * 0.32 + wave(phase * 2.) * 0.16 + 0.17 * hiss)
                    * 4.
                    * x
                    * (1. - x);
                [v * (1. - x), v * x]
            }
            _ => {
                let notes = match name {
                    "sfx_final" => [12, 7, 3, 0, 0, 0],
                    "sfx_award" => [0, 4, 7, 12, 16, 19],
                    _ => [0, 7, 12, 10, 15, 24],
                };
                let mut out = [0.; 2];
                for (i, n) in notes.into_iter().enumerate() {
                    let age = x - (i as f32) * 0.10;
                    if age < 0. {
                        break;
                    }
                    let e = min_f32(age * 120., 1.) * (1. - age) * (1. - x);
                    let f = freq * self.pitch[48 + n] / self.pitch[48];
                    let p = age * len as f32 / RATE as f32 * f;
                    let v = 0.26 * e * (wave(p) + 0.3 * wave(p * 2.01) + 0.14 * wave(p * 3.97));
                    out[i % 2] += v;
                    out[(i + 1) % 2] += v * 0.6;
                }
                out
            }
        }
    }
}

pub(super) fn render(show: Show, name: &str) -> Result<Vec<u8>, hound::Error> {
    let len = match name {
        "music_theme" => {
            128 * match show {
                Show::Circuit => 2400,
                Show::Dive => 3600,
                Show::Flight => 3000,
                _ => 2880,
            }
        }
        "music_intro" => 4 * RATE,
        "sfx_mode" => RATE,
        "sfx_pass" => RATE * 3 / 4,
        "sfx_reel" => 6840,
        "sfx_click" => 2800,
        "sfx_beep" => 9600,
        "sfx_route" => 14400,
        "music_post" => 128 * 3000,
        _ => RATE * 4 / 5,
    };
    let stereo = matches!(show, Show::Flight | Show::Dive);
    let spec = hound::WavSpec {
        channels: if stereo { 2 } else { 1 },
        sample_rate: RATE as u32,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut bytes = Vec::with_capacity(44 + len * 2 * usize::from(spec.channels));
    let mut band = Band::new();
    let mut stream = hound::WavWriter::new(Cursor::new(&mut bytes), spec)?;
    for i in 0..len {
        let [l, r] = if name.starts_with("music_") {
            band.music(show, i, name == "music_intro")
        } else {
            band.cue(show, name, i, len)
        };
        // Short sample-accurate edge ramps prevent clicks at the loop seam.
        let ramp = i.min(len - 1 - i).min(96) as f32 / 96.;
        let pcm = |x: f32| (ramp * 28_000. * x / (1. + 0.35 * x.abs())) as i16;
        if stereo {
            stream.write_sample(pcm(l))?;
            stream.write_sample(pcm(r))?;
        } else {
            stream.write_sample(pcm((l + r) * 0.5))?;
        }
    }
    stream.finalize()?;
    Ok(bytes)
}
