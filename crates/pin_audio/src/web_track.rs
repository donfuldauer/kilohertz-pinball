//! REQ-MEDIA-001. Fixed wire records shared by the two isolated browser
//! modules. JavaScript transports bytes, never lossy numeric ids or ticks.

use crate::scene::{Hardware, TrackCommand};
use pin_core::SoundId;

/// Little endian. A batch of 100 records fits the Worklet's 4 KiB staging area.
pub const TRACK_BYTES: usize = 40;

/// Encode a resolved cue. The reserved sound id 65536 means no sample.
#[must_use]
pub fn encode(cmd: TrackCommand) -> [u8; TRACK_BYTES] {
    let mut b = [0; TRACK_BYTES];
    b[0] = cmd.track;
    b[1] = cmd.priority;
    b[2] = cmd.hardware as u8;
    b[3] = u8::from(cmd.looped) | (u8::from(cmd.interrupt) << 1) | (u8::from(cmd.conditional) << 2);
    b[4..8].copy_from_slice(
        &cmd.sound
            .map_or(65536, |id| u32::from(id.get()))
            .to_le_bytes(),
    );
    b[8..10].copy_from_slice(&cmd.chime_hz.unwrap_or(0).to_le_bytes());
    b[10..12].copy_from_slice(&u16::try_from(cmd.fade_ms).unwrap_or(u16::MAX).to_le_bytes());
    b[12..16].copy_from_slice(&cmd.gain.to_le_bytes());
    b[16..24].copy_from_slice(&cmd.offset_ms.to_le_bytes());
    b[24..32].copy_from_slice(&cmd.tick.to_le_bytes());
    b[32..40].copy_from_slice(&cmd.owner.to_le_bytes());
    b
}

/// Reject malformed or truncated records at the worklet boundary.
#[must_use]
pub fn decode(bytes: &[u8]) -> Option<TrackCommand> {
    let b: &[u8; TRACK_BYTES] = bytes.try_into().ok()?;
    let hardware = match b[2] {
        0 => Hardware::Em,
        1 => Hardware::Dmd,
        2 => Hardware::Modern,
        _ => return None,
    };
    let sound = match u32::from_le_bytes(b[4..8].try_into().ok()?) {
        65536 => None,
        id => Some(SoundId(u16::try_from(id).ok()?)),
    };
    let looped = b[3] & 1 != 0;
    let chime_hz = match u16::from_le_bytes([b[8], b[9]]) {
        0 => None,
        hz @ 110..=1760 if hardware == Hardware::Em && !looped && sound.is_none() => Some(hz),
        _ => return None,
    };
    let fade_ms = u32::from(u16::from_le_bytes([b[10], b[11]]));
    let gain = f32::from_le_bytes(b[12..16].try_into().ok()?);
    if b[0] >= 8 || b[3] > 7 || fade_ms > 10000 || !(0.0..=1.0).contains(&gain) {
        return None;
    }
    Some(TrackCommand {
        track: b[0],
        priority: b[1],
        hardware,
        looped,
        interrupt: b[3] & 2 != 0,
        conditional: b[3] & 4 != 0,
        sound,
        chime_hz,
        fade_ms,
        gain,
        offset_ms: u64::from_le_bytes(b[16..24].try_into().ok()?),
        tick: u64::from_le_bytes(b[24..32].try_into().ok()?),
        owner: u64::from_le_bytes(b[32..40].try_into().ok()?),
    })
}
