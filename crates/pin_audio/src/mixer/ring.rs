//! Lock-free trigger ring from the sim thread to the audio thread, built on
//! [`pin_core::spsc`].

use crate::scene::TrackCommand;
use pin_core::SoundId;
use pin_core::script::HostCommandQueue;
use pin_core::spsc::{SpscConsumer, SpscProducer, channel};
use std::sync::{
    Arc,
    atomic::{AtomicBool, AtomicU64, Ordering},
};

/// One "play this sound" request.
#[derive(Copy, Clone, Debug, PartialEq)]
pub struct SoundTrigger {
    /// Sound to start.
    pub sound: SoundId,
    /// Voice gain (clamped to `≥ 0` by the mixer; NaN plays silently).
    pub gain: f32,
}

/// Creates the trigger ring. `capacity` is exact (a value of 0 is treated as
/// 1). The companion track ring is independent so a busy burst of
/// direct effects cannot consume a scheduled stop's capacity.
pub fn trigger_ring(capacity: usize) -> (SoundSender, SoundReceiver) {
    let (tx, rx) = channel(capacity.max(1));
    let (mechanical, motion) = channel(capacity.clamp(1, 256));
    let (tracks, commands) = channel(capacity.max(1));
    let clock = Arc::new(SceneClock {
        latest: AtomicU64::new(u64::MAX),
        overflow: AtomicBool::new(false),
    });
    (
        SoundSender {
            tx,
            mechanical,
            tracks,
            clock: Arc::clone(&clock),
            dropped: 0,
        },
        SoundReceiver {
            rx,
            motion,
            commands,
            clock,
        },
    )
}

struct SceneClock {
    latest: AtomicU64,
    overflow: AtomicBool,
}

/// Sim-thread end of the ring. `send` never blocks, locks or allocates.
pub struct SoundSender {
    tx: SpscProducer<SoundTrigger>,
    mechanical: SpscProducer<crate::mechanics::Cue>,
    tracks: SpscProducer<TrackCommand>,
    clock: Arc<SceneClock>,
    dropped: u64,
}

impl SoundSender {
    /// Independent best-effort queue so movement cannot evict a scripted sound
    /// or stop. The roll voice releases on its own if updates are lost.
    pub fn send_mechanical(&mut self, cue: crate::mechanics::Cue) -> bool {
        cue.is_valid() && self.mechanical.push(cue).is_ok()
    }

    /// Dispatch a scene command in authored order. If the consumer fell
    /// behind, fail silent on its next block rather than strand a loop.
    pub fn send_track(&mut self, cmd: TrackCommand) -> bool {
        if self.tracks.push(cmd).is_ok() {
            return true;
        }
        self.dropped += 1;
        self.clock.overflow.store(true, Ordering::Release);
        false
    }

    /// Publish time after dispatching all events for a simulation tick.
    pub fn finish_tick(&self, tick: u64) {
        self.clock.latest.store(tick, Ordering::Release);
    }

    /// Queues `t`; returns `false` (and counts it in [`dropped`](Self::dropped))
    /// when the ring is full.
    pub fn send(&mut self, t: SoundTrigger) -> bool {
        if self.tx.push(t).is_ok() {
            true
        } else {
            self.dropped += 1;
            false
        }
    }

    /// Sends every `sounds` entry of `q` in order; returns how many were sent
    /// (entries that did not fit are counted as dropped).
    pub fn send_queue(&mut self, q: &HostCommandQueue) -> usize {
        let mut sent = 0;
        for &(sound, gain) in &q.sounds {
            if self.send(SoundTrigger { sound, gain }) {
                sent += 1;
            }
        }
        sent
    }

    /// Triggers rejected because the ring was full.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Ring capacity.
    pub fn capacity(&self) -> usize {
        self.tx.capacity()
    }
}

/// Audio-thread end of the ring, owned by the [`Mixer`](super::Mixer).
pub struct SoundReceiver {
    rx: SpscConsumer<SoundTrigger>,
    motion: SpscConsumer<crate::mechanics::Cue>,
    commands: SpscConsumer<TrackCommand>,
    clock: Arc<SceneClock>,
}

impl SoundReceiver {
    pub(super) fn motion(&mut self) -> Option<crate::mechanics::Cue> {
        self.motion.pop()
    }

    /// Oldest authored command, independently of direct effects.
    pub fn pop_track(&mut self) -> Option<TrackCommand> {
        self.commands.pop()
    }

    pub(super) fn latest_tick(&self) -> Option<u64> {
        let tick = self.clock.latest.load(Ordering::Acquire);
        (tick != u64::MAX).then_some(tick)
    }

    pub(super) fn overflowed(&self) -> bool {
        self.clock.overflow.swap(false, Ordering::AcqRel)
    }

    /// Takes the oldest pending trigger.
    pub fn pop(&mut self) -> Option<SoundTrigger> {
        self.rx.pop()
    }

    /// Ring capacity.
    pub fn capacity(&self) -> usize {
        self.rx.capacity()
    }

    /// Pending triggers.
    pub fn len(&self) -> usize {
        self.rx.len()
    }

    /// No pending triggers.
    pub fn is_empty(&self) -> bool {
        self.rx.is_empty()
    }

    /// Pending commands the next render consumes at once: direct triggers
    /// plus mechanical cues (scheduled scene commands wait for their tick
    /// and are not counted). For timing reports only.
    pub fn pending_immediate(&self) -> usize {
        self.rx.len() + self.motion.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_ring_counts_drops() {
        let (mut tx, mut rx) = trigger_ring(2);
        let t = |i| SoundTrigger {
            sound: SoundId(i),
            gain: 1.0,
        };
        assert!(tx.send(t(1)));
        assert!(tx.send(t(2)));
        assert!(!tx.send(t(3)));
        assert_eq!(tx.dropped(), 1);
        assert_eq!(rx.len(), 2);
        assert_eq!(rx.pop(), Some(t(1)));
        assert_eq!(rx.pop(), Some(t(2)));
        assert!(rx.is_empty());
        assert_eq!(tx.capacity(), 2);
        assert_eq!(rx.capacity(), 2);
        assert_eq!(trigger_ring(0).0.capacity(), 1);
    }

    /// Audio timing reports: direct triggers and mechanical cues are the
    /// commands the next render consumes at once; scene track commands are
    /// not counted.
    #[test]
    fn pending_immediate_counts_triggers_and_cues() {
        let (mut tx, mut rx) = trigger_ring(4);
        assert_eq!(rx.pending_immediate(), 0);
        assert!(tx.send(SoundTrigger {
            sound: SoundId(1),
            gain: 1.0,
        }));
        assert!(tx.send_mechanical(crate::mechanics::Cue::roll(1, 2)));
        assert!(tx.send_mechanical(crate::mechanics::Cue::roll(3, 4)));
        assert_eq!(rx.pending_immediate(), 3);
        rx.pop();
        rx.motion();
        assert_eq!(rx.pending_immediate(), 1);
    }

    #[test]
    fn send_queue_in_order() {
        let (mut tx, mut rx) = trigger_ring(3);
        let mut q = HostCommandQueue::default();
        for i in 0..5 {
            q.play_sound(SoundId(i), i as f32).unwrap();
        }
        assert_eq!(tx.send_queue(&q), 3);
        assert_eq!(tx.dropped(), 2);
        for i in 0..3 {
            assert_eq!(rx.pop().unwrap().sound, SoundId(i));
        }
    }
}
