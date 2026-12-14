//! REQ-MEDIA-001. Only the authoritative simulation advances this timeline.
//! Rendering a second viewport or retrying a busy GPU cannot trigger a cue.

use pin_audio::scene::{Scheduler, TrackCommand};
use pin_audio::web_track::{TRACK_BYTES, encode};
use pin_core::SceneId;

// A host command queue can select eight scenes in one tick. Each selection
// can close eight owned tracks and dispatch sixteen authored actions.
const MAX_COMMANDS: usize = crate::frame::MAX_TICKS_PER_FRAME as usize * 8 * (8 + 16);

pub(super) struct Tracks {
    pub(super) timeline: Scheduler,
    pending: Vec<TrackCommand>,
}

impl Tracks {
    pub(super) fn new(timeline: Scheduler) -> Self {
        let capacity = if timeline.is_empty() { 0 } else { MAX_COMMANDS };
        Self {
            timeline,
            pending: Vec::with_capacity(capacity),
        }
    }

    pub(super) fn begin_frame(&mut self) {
        self.pending.clear();
    }

    pub(super) fn tick(&mut self, tick: u64, scenes: &[SceneId]) {
        self.timeline
            .tick(tick, scenes, |cmd| self.pending.push(cmd));
    }

    /// JS calls this once per frame, after all catch-up ticks. Seek each
    /// sample to the presentation tick, accounting for skipped draws.
    pub(super) fn packet(&self, now: u64, resume: bool) -> Vec<u8> {
        let mut bytes =
            Vec::with_capacity(TRACK_BYTES * if resume { 8 } else { self.pending.len() });
        if resume {
            self.timeline
                .resume(now, |cmd| bytes.extend_from_slice(&encode(cmd)));
        } else {
            for mut cmd in self.pending.iter().copied() {
                cmd.offset_ms = cmd.offset_ms.saturating_add(now.saturating_sub(cmd.tick));
                bytes.extend_from_slice(&encode(cmd));
            }
        }
        bytes
    }
}
