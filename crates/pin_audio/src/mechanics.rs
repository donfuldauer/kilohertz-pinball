//! Audible table movement. These voices deliberately omit the deep solenoid
//! thump routed to the cabinet exciters. They add the airborne noise of the
//! linkage, rubber and bearings to stereo. No sample bank or tick allocation.

/// Compact native and worklet message. Kind, left-to-right pan, strength
/// (0–255), variation seed. Roll updates use strength zero to release.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Cue(pub [u8; 4]);

impl Cue {
    /// Update the dominant supported ball.
    pub fn roll(pan: u8, power: u8) -> Self {
        Self([0, pan, power, 0])
    }

    /// All bytes except the voice selector cover their full unsigned range.
    pub fn is_valid(self) -> bool {
        self.0[0] <= 6
    }
}

// Steel armature, spring return, wood, rubber, steel, pop mechanism.
// Body mode Hz, overtone Hz, decay time in ms, attack texture, amplitude.
const IMPACT: [[f32; 5]; 6] = [
    [166., 721., 5.2, 1.17, 0.39],
    [197., 987., 4.1, 1.08, 0.26],
    [228., 659., 6.2, 0.61, 0.35],
    [281., 827., 4.8, 0.46, 0.33],
    [584., 2851., 7.6, 0.96, 0.29],
    [153., 693., 6.4, 1.08, 0.41],
];

/// A damped mode excited once. The two-sample recurrence avoids filtering
/// or evaluating trigonometric functions per sample.
#[derive(Default, Clone, Copy)]
struct Mode {
    a: f32,
    b: f32,
    x: f32,
    y: f32,
}

impl Mode {
    fn strike(freq: f32, decay: f32, rate: f32) -> Self {
        let w = std::f32::consts::TAU * (freq / rate).min(0.45);
        let r = libm::expf(-1000. / (rate * decay));
        Self {
            a: 2. * r * libm::cosf(w),
            b: r * r,
            x: libm::sinf(w),
            y: 0.,
        }
    }

    fn sample(&mut self) -> f32 {
        let value = self.a * self.x - self.b * self.y;
        self.y = self.x;
        self.x = value;
        value
    }
}

fn grain(seed: &mut u32) -> f32 {
    *seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
    (*seed as i32 as f32) * (1. / 2147483648.)
}

#[derive(Default, Clone, Copy)]
struct Tap {
    modes: [Mode; 2],
    pan: f32,
    gain: f32,
    grit: f32,
    fade: f32,
    noise: u32,
    prev: f32,
    box_low: f32,
    cut: f32,
    delay: u32,
    remaining: u32,
}

impl Tap {
    fn strike(Cue([kind, pan, power, seed]): Cue, rate: f32) -> Self {
        let [a, b, ms, grit, gain] = IMPACT[usize::from(kind) - 1];
        let force = f32::from(power) / 255.;
        // Shift coupling with the mounting side and contact speed. Only
        // the broadband texture varies with the tick, never the pitch.
        let side = f32::from(pan) / 255.;
        let pitch = 0.87 + 0.16 * side + 0.09 * force;
        Self {
            modes: [
                Mode::strike(a * pitch, ms, rate),
                Mode::strike(b * pitch, ms * 0.5, rate),
            ],
            pan: side,
            gain: gain * force,
            noise: u32::from(seed) + 1,
            prev: 0.,
            box_low: 0.,
            cut: ((9000. + b * 2.) / rate).min(0.8),
            grit,
            fade: libm::expf(-270. / rate),
            // Secondary linkage clack after the armature pulls in.
            delay: if matches!(kind, 1 | 2 | 6) {
                ((0.012 - force * 0.005 + side * 0.002) * rate) as u32
            } else {
                0
            },
            remaining: (ms * 0.006 * rate) as u32,
        }
    }
    fn sample(&mut self) -> f32 {
        self.remaining -= 1;
        if self.delay > 0 {
            self.delay -= 1;
            if self.delay == 0 {
                self.grit += 0.71;
            }
        }
        let r = grain(&mut self.noise);
        let edge = r - self.prev;
        self.prev += self.cut * edge;
        self.box_low += self.cut * 0.24 * (self.prev - self.box_low);
        let value = 0.59 * self.modes[0].sample()
            + 0.22 * self.modes[1].sample()
            + self.grit * (0.99 * self.prev + 0.68 * self.box_low + 0.14 * edge);
        self.grit *= self.fade;
        self.gain * value
    }
}

// One moving contact patch. The ball traverses surface grain faster at
// higher speed, widening its noise band. Filter both speed and position.
#[derive(Default)]
struct Roll {
    pan: f32,
    target_pan: f32,
    level: f32,
    target: f32,
    hold: u32,
    seed: u32,
    low: f32,
    body: f32,
    texture: f32,
}
impl Roll {
    fn sample(&mut self, k: f32) -> f32 {
        if self.hold == 0 {
            self.target = 0.;
        } else {
            self.hold -= 1;
        }
        self.level += (self.target - self.level) * k * 3.;
        self.pan += (self.target_pan - self.pan) * k;
        let x = grain(&mut self.seed);
        self.texture += (x - self.texture) * (k * (18. + 65. * self.level)).min(0.85);
        self.body += (self.texture - self.body) * (k * 14.).min(0.8);
        self.low += (self.body - self.low) * k * 3.;
        self.level * (0.29 * (self.body - self.low) + 0.052 * (self.texture - self.body))
    }
}

pub(crate) struct Mechanics {
    rate: f32,
    taps: [Tap; 8],
    roll: Roll,
}

impl Mechanics {
    pub(crate) fn new(rate: u32) -> Self {
        Self {
            rate: rate.clamp(8000, 192000) as f32,
            taps: Default::default(),
            roll: Default::default(),
        }
    }
    pub(crate) fn cue(&mut self, cue: Cue) {
        let [kind, pan, power, _] = cue.0;
        if kind == 0 {
            self.roll.target = f32::from(power) / 255.;
            self.roll.target_pan = f32::from(pan) / 255.;
            if self.roll.level < 1e-5 {
                self.roll.pan = self.roll.target_pan;
            }
            self.roll.hold = (0.05 * self.rate) as u32;
        } else if cue.is_valid() && power != 0 {
            let slot = self.taps.iter_mut().min_by_key(|s| s.remaining).unwrap();
            *slot = Tap::strike(cue, self.rate);
        }
    }
    pub(crate) fn render(&mut self, out: &mut [f32], duck: &[f32]) {
        if self.taps.iter().all(|s| s.remaining == 0)
            && self.roll.hold == 0
            && self.roll.level < 1e-5
        {
            return;
        }
        for (frame, &d) in out.chunks_exact_mut(2).zip(duck) {
            let mut pair = [0.; 2];
            let mut add = |v: f32, pan: f32| {
                pair[0] += v * (0.95 - 0.7 * pan);
                pair[1] += v * (0.25 + 0.7 * pan);
            };
            if self.roll.hold > 0 || self.roll.level >= 1e-5 {
                add(self.roll.sample(120. / self.rate), self.roll.pan);
            }
            for tap in &mut self.taps {
                if tap.remaining != 0 {
                    add(tap.sample(), tap.pan);
                }
            }
            // Preserve authored peaks and leave their bus ducking intact.
            for (dst, v) in frame.iter_mut().zip(pair) {
                *dst += v.clamp(-0.78, 0.78) * d * (1. - dst.abs()).max(0.);
            }
        }
    }
}
