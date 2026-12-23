//! Shared envelope for input and bot-game recordings.

use super::{EVENT_BYTES, HEADER_BYTES, ReplayError, TRAILER_BYTES, VERSION, u32_at, u64_at};
use crate::hash::fnv1a64;
use pin_core::session::{
    ArcadeParams, Difficulty, DistanceParams, FlipsParams, GameMode, PhysicsPreset, PhysicsTuning,
    PracticeParams, SessionOptions, SessionSettings, TimeParams, TournamentParams,
};

const V1_HEADER_BYTES: usize = 44;

/// Compare two validated sessions in recording order, including inactive options.
/// Drivers that step a simulation themselves can use this before applying inputs.
///
/// # Errors
/// [`ReplayError::SettingsMismatch`] names the first differing field.
pub fn check_settings(
    recorded: SessionSettings,
    expected: SessionSettings,
) -> Result<(), ReplayError> {
    if let Some(field) = first_difference(recorded.options(), expected.options()) {
        return Err(ReplayError::SettingsMismatch { field });
    }
    Ok(())
}

// Keep the same field names and order for a mismatch and a clamp on decode.
fn first_difference(a: SessionOptions, b: SessionOptions) -> Option<&'static str> {
    macro_rules! compare {
        ($($group:ident $(.$field:ident)?),+ $(,)?) => {
            $(if a.$group $(.$field)? != b.$group $(.$field)? {
                return Some(concat!(stringify!($group) $(, ".", stringify!($field))?));
            })+
        };
    }
    compare!(
        mode,
        players,
        player_limit,
        difficulty,
        preset,
        practice.minutes,
        time.minutes,
        arcade.ball_save_s,
        flips.flips,
        distance.metres,
        arcade.score_step,
        arcade.switch_hits,
        arcade.slow_scale_permille,
        arcade.slow_duration_s,
        tournament.pitch_raise_mdeg,
        tuning.flipper_strength,
        tuning.flipper_rubber_liveliness,
        tuning.bumper_sling_strength,
        tuning.rolling_friction,
        tuning.rubber_restitution,
        tuning.pitch_offset_mdeg,
        tuning.nudge_strength,
        tuning.tilt_sensitivity,
    );
    None
}

pub(super) struct Header {
    pub seed: u64,
    pub table_hash: u64,
    pub ticks: u64,
    pub session: SessionSettings,
}

impl Header {
    /// Start a v2 file and reserve room for the payload and trailer.
    pub fn encode(self, magic: &[u8; 8], count: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_BYTES + EVENT_BYTES * count + TRAILER_BYTES);
        out.extend_from_slice(magic);
        out.extend_from_slice(&VERSION.to_le_bytes());
        out.extend_from_slice(&self.seed.to_le_bytes());
        out.extend_from_slice(&self.table_hash.to_le_bytes());
        out.extend_from_slice(&self.ticks.to_le_bytes());
        out.extend_from_slice(&(count as u64).to_le_bytes());
        let o = self.session.options();
        out.extend_from_slice(&[
            o.mode.index(),
            o.players,
            o.player_limit,
            o.difficulty.index(),
            o.preset.index(),
            o.practice.minutes.unwrap_or(0),
            o.time.minutes,
            o.arcade.ball_save_s,
        ]);
        out.extend_from_slice(&o.flips.flips.to_le_bytes());
        out.extend_from_slice(&o.distance.metres.to_le_bytes());
        out.extend_from_slice(&o.arcade.score_step.to_le_bytes());
        out.extend_from_slice(&o.arcade.switch_hits.to_le_bytes());
        out.extend_from_slice(&o.arcade.slow_scale_permille.to_le_bytes());
        out.extend_from_slice(&[o.arcade.slow_duration_s, 0]);
        out.extend_from_slice(&o.tournament.pitch_raise_mdeg.to_le_bytes());
        let t = o.tuning;
        out.extend_from_slice(&t.flipper_strength.to_le_bytes());
        out.extend_from_slice(&t.flipper_rubber_liveliness.to_le_bytes());
        out.extend_from_slice(&t.bumper_sling_strength.to_le_bytes());
        out.extend_from_slice(&t.rolling_friction.to_le_bytes());
        out.extend_from_slice(&t.rubber_restitution.to_le_bytes());
        out.extend_from_slice(&t.pitch_offset_mdeg.to_le_bytes());
        out.extend_from_slice(&t.nudge_strength.to_le_bytes());
        out.extend_from_slice(&t.tilt_sensitivity.to_le_bytes());
        debug_assert_eq!(out.len(), HEADER_BYTES);
        out
    }

    /// Validate the envelope before touching the extension or allocating for the payload.
    pub fn parse<'a>(bytes: &'a [u8], magic: &[u8; 8]) -> Result<(Self, &'a [u8]), ReplayError> {
        if !bytes.starts_with(magic) {
            return Err(ReplayError::BadMagic);
        }
        let actual = bytes.len() as u64;
        let bad_length = |expected| ReplayError::BadLength { expected, actual };
        if bytes.len() < 12 {
            return Err(bad_length(12));
        }
        let header = match u32_at(bytes, 8) {
            1 => V1_HEADER_BYTES,
            VERSION => HEADER_BYTES,
            v => return Err(ReplayError::UnsupportedVersion(v)),
        };
        let minimum = (header + TRAILER_BYTES) as u64;
        if bytes.len() < V1_HEADER_BYTES {
            return Err(bad_length(minimum));
        }
        let count = u64_at(bytes, 36);
        let expected = count
            .saturating_mul(EVENT_BYTES as u64)
            .saturating_add(minimum);
        if expected != actual {
            return Err(bad_length(expected));
        }
        let body = bytes.len() - TRAILER_BYTES;
        if fnv1a64(&bytes[..body]) != u64_at(bytes, body) {
            return Err(ReplayError::Checksum);
        }
        let ticks = u64_at(bytes, 28);
        super::check_ticks(ticks)?;
        let session = if header == V1_HEADER_BYTES {
            SessionSettings::default()
        } else {
            decode_session(bytes)?
        };
        Ok((
            Self {
                seed: u64_at(bytes, 12),
                table_hash: u64_at(bytes, 20),
                ticks,
                session,
            },
            &bytes[header..body],
        ))
    }
}

// Called only after checking the full v2 length and checksum.
fn decode_session(bytes: &[u8]) -> Result<SessionSettings, ReplayError> {
    let bad = |field| ReplayError::BadSettings { field };
    let word = |i: usize| u16::from_le_bytes([bytes[i], bytes[i + 1]]);
    if bytes[65] != 0 {
        return Err(bad("reserved"));
    }
    let raw = SessionOptions {
        mode: GameMode::from_index(bytes[44]).ok_or_else(|| bad("mode"))?,
        players: bytes[45],
        player_limit: bytes[46],
        difficulty: Difficulty::from_index(bytes[47]).ok_or_else(|| bad("difficulty"))?,
        preset: PhysicsPreset::from_index(bytes[48]).ok_or_else(|| bad("preset"))?,
        practice: PracticeParams {
            minutes: (bytes[49] != 0).then_some(bytes[49]),
        },
        time: TimeParams { minutes: bytes[50] },
        flips: FlipsParams { flips: word(52) },
        distance: DistanceParams { metres: word(54) },
        arcade: ArcadeParams {
            ball_save_s: bytes[51],
            score_step: u32_at(bytes, 56),
            switch_hits: word(60),
            slow_scale_permille: word(62),
            slow_duration_s: bytes[64],
        },
        tournament: TournamentParams {
            pitch_raise_mdeg: word(66),
        },
        tuning: PhysicsTuning {
            flipper_strength: word(68),
            flipper_rubber_liveliness: word(70),
            bumper_sling_strength: word(72),
            rolling_friction: word(74),
            rubber_restitution: word(76),
            pitch_offset_mdeg: i16::from_le_bytes([bytes[78], bytes[79]]),
            nudge_strength: word(80),
            tilt_sensitivity: word(82),
        },
    };
    let (session, _) = SessionSettings::new(raw);
    if let Some(field) = first_difference(raw, session.options()) {
        return Err(bad(field));
    }
    Ok(session)
}
