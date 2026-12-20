//! Resolve display timeline cues against the same interned IDs used by the
//! rules. Shared by native table loading and the browser before tick zero.

use pin_assets::{IdKind, LoadedTable};
use pin_audio::scene::{Cue, Hardware, Scheduler, Timeline, TrackCommand};
use pin_core::{SceneId, SoundId};
use pin_render::displays::{MediaHardware, SceneAudioAction, SceneLibrary};

/// Compile a validated scene library in manifest order.
///
/// # Errors
/// Reports the scene, cue and sound name for an unbound sample.
pub fn compile(table: &LoadedTable, library: &SceneLibrary) -> Result<Scheduler, String> {
    let mut timelines = Vec::with_capacity(table.manifest.scenes.len());
    for (i, def) in table.manifest.scenes.iter().enumerate() {
        let Some(scene) = library.get(SceneId(i as u16)) else {
            timelines.push(Timeline::default());
            continue;
        };
        let hardware = match scene.hardware {
            MediaHardware::Em => Hardware::Em,
            MediaHardware::Dmd => Hardware::Dmd,
            MediaHardware::Modern => Hardware::Modern,
        };
        let mut cues = Vec::with_capacity(scene.audio.len());
        for (index, cue) in scene.audio.iter().enumerate() {
            let sound = match (&cue.action, &cue.sound) {
                (SceneAudioAction::Play, Some(name)) => Some(SoundId(
                    table.ids.get(IdKind::Sound, name).ok_or_else(|| {
                        format!(
                            "scene {} ({}): audio[{index}] unknown sound {name:?}",
                            def.id, def.file
                        )
                    })?,
                )),
                _ => None,
            };
            cues.push(Cue {
                start_ms: cue.start_ms,
                persistent: cue.persistent,
                command: TrackCommand {
                    track: cue.track,
                    hardware,
                    sound,
                    chime_hz: cue.chime_hz,
                    gain: cue.gain,
                    looped: cue.looped,
                    priority: cue.priority,
                    interrupt: cue.interrupt,
                    fade_ms: cue.fade_ms,
                    ..TrackCommand::default()
                },
            });
        }
        timelines.push(Timeline {
            duration_ms: scene.duration_ms,
            repeat: scene.repeat,
            cues,
        });
    }
    Ok(Scheduler::new(timelines))
}
