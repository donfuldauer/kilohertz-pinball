//! V1 display extensions. Names are resolved to sound IDs by the host on load.
use super::scene::{MAX_TIME_MS, SceneError};
use serde::Deserialize;

/// Behaviour of authored layers and cues, independent of the output panel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaHardware {
    /// Incandescent bulbs and mechanical chimes.
    Em,
    /// 60 Hz scene refresh and sampled audio.
    Dmd,
    /// Full presentation cadence and stereo audio (legacy visual behaviour).
    #[default]
    Modern,
}

/// Operation on a scene audio track.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SceneAudioAction {
    /// Start a registered sound or an EM chime.
    #[default]
    Play,
    /// Release the track unconditionally.
    Stop,
}

/// One timed event in the scene file. Equal timestamps preserve file order.
#[derive(Clone, Debug, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct SceneAudioCue {
    /// Track operation, default play.
    pub action: SceneAudioAction,
    /// Sound ID as declared in table.toml.
    pub sound: Option<String>,
    /// Generated EM chime in Hz, instead of a sound.
    pub chime_hz: Option<u16>,
    /// Logical track, 0 through 7.
    pub track: u8,
    /// Linear amplitude in [0, 1].
    pub gain: f32,
    /// Milliseconds since activation.
    pub start_ms: u64,
    /// Repeat the selected sample.
    pub looped: bool,
    /// Continue playing across scene changes.
    pub persistent: bool,
    /// Higher priority protects a track against lower-priority plays.
    pub priority: u8,
    /// Permit replacement of a busy track.
    pub interrupt: bool,
    /// Attack/crossfade for play or release for stop, milliseconds.
    pub fade_ms: u32,
}

impl Default for SceneAudioCue {
    fn default() -> Self {
        Self {
            action: SceneAudioAction::Play,
            sound: None,
            chime_hz: None,
            track: 0,
            gain: 1.0,
            start_ms: 0,
            looped: false,
            persistent: false,
            priority: 0,
            interrupt: true,
            fade_ms: 0,
        }
    }
}

pub(super) fn validate_audio(
    cues: &[SceneAudioCue],
    hardware: MediaHardware,
    duration: u64,
) -> Result<(), SceneError> {
    if cues.len() > 16 {
        return Err(SceneError::Invalid("at most 16 audio cues".into()));
    }
    let mut previous = 0;
    for (i, c) in cues.iter().enumerate() {
        let invalid = |reason: &str| SceneError::Invalid(format!("audio[{i}]: {reason}"));
        if c.start_ms < previous
            || c.start_ms > MAX_TIME_MS
            || (duration != 0 && c.start_ms >= duration)
        {
            return Err(invalid("start_ms out of order or outside scene"));
        }
        previous = c.start_ms;
        if c.track >= 8 || !(0.0..=1.0).contains(&c.gain) || c.fade_ms > 10_000 {
            return Err(invalid("expected track 0..7, gain 0..1, fade_ms 0..10000"));
        }
        match (c.action, c.sound.as_deref(), c.chime_hz) {
            (SceneAudioAction::Stop, None, None) => {}
            (SceneAudioAction::Stop, _, _) => return Err(invalid("stop cannot select a sound")),
            (SceneAudioAction::Play, Some(id), None) if !id.trim().is_empty() => {}
            (SceneAudioAction::Play, None, Some(110..=1760))
                if hardware == MediaHardware::Em && !c.looped => {}
            _ => {
                return Err(invalid(
                    "play needs a sound or one non-looping EM chime (110..1760 Hz)",
                ));
            }
        }
    }
    Ok(())
}

impl super::Scene {
    // Return both the illuminated state and the content sample time. A bulb
    // fading after switch-off holds the content from its last powered tick.
    pub(super) fn presentation(
        &self,
        layer: &super::SceneLayer,
        elapsed: u64,
    ) -> Option<(super::LayerState, u64)> {
        let time = if self.hardware == MediaHardware::Dmd {
            let refresh = u128::from(elapsed) * 60 / 1000;
            (refresh * 1000).div_ceil(60) as u64
        } else {
            elapsed
        };
        let age = time.checked_sub(layer.start_ms)?;
        if self.hardware != MediaHardware::Em {
            return Some((layer.state_at(time, self.duration_ms)?, age));
        }
        if self.duration_ms != 0 && time >= self.duration_ms {
            return None;
        }
        let powered = if layer.end_ms == 0 {
            time
        } else {
            time.min(layer.end_ms.checked_sub(1)?)
        };
        let mut age = powered.checked_sub(layer.start_ms)?;
        let mut on_age = age;
        if layer.blink_ms > 0 {
            on_age = age % (2 * layer.blink_ms);
            if on_age >= layer.blink_ms {
                age -= on_age - layer.blink_ms + 1;
                on_age = layer.blink_ms - 1;
            }
        }
        let sample = layer.start_ms + age;
        let mut state = layer.state_at(sample, self.duration_ms)?;
        let release = time - sample;
        if release > 100 {
            return None;
        }
        state.opacity *=
            (on_age.min(60) as f32 / 60.0) * (1.0 - release.saturating_sub(1) as f32 / 100.0);
        (state.opacity > 0.0).then_some((state, age))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::displays::Scene;

    #[test]
    fn cue_defaults_bounds_and_order() {
        let parse = |src: &str| Scene::from_toml_str(&format!("schema_version=1\n{src}"));
        let scene = parse("[[audio]]\nsound='intro'\n[[audio]]\naction='stop'").unwrap();
        assert_eq!(scene.hardware, MediaHardware::Modern);
        assert_eq!(
            scene.audio[0],
            SceneAudioCue {
                sound: Some("intro".into()),
                ..Default::default()
            }
        );
        assert_eq!(scene.audio[1].action, SceneAudioAction::Stop);
        let scene = parse("hardware='em'\n[[audio]]\nchime_hz=110\ntrack=7\nfade_ms=10000\ninterrupt=false\npriority=255").unwrap();
        assert_eq!(scene.audio[0].chime_hz, Some(110));
        for bad in [
            "track=8",
            "gain=nan",
            "gain=-0.1",
            "fade_ms=10001",
            "action='stop'",
            "chime_hz=440",
            "start_ms=4\n[[audio]]\naction='stop'\nstart_ms=3",
            "start_ms=5",
        ] {
            assert!(parse(&format!("duration_ms=5\n[[audio]]\nsound='a'\n{bad}")).is_err());
        }
        for bad in [
            "[[audio]]",
            "[[audio]]\nchime_hz=440",
            "hardware='em'\n[[audio]]\nchime_hz=1761",
            "hardware='em'\n[[audio]]\nchime_hz=440\nlooped=true",
        ] {
            assert!(parse(bad).is_err());
        }
        assert!(parse(&"[[audio]]\nsound='a'\n".repeat(17)).is_err());
    }
}
