//! Offline PCM and deterministic scene timing (REQ-MEDIA-001).
use pin_audio::mixer::{Bus, Mixer, MixerConfig, Sample, SoundTrigger, trigger_ring};
use pin_audio::scene::{Cue, Hardware, Scheduler, Timeline, TrackCommand as Cmd};
use pin_core::{SceneId, SoundId};
use std::sync::Arc;

fn play(track: u8, id: u16) -> Cmd {
    Cmd {
        track,
        sound: Some(SoundId(id)),
        ..Cmd::default()
    }
}
fn resident(m: &mut Mixer, id: u16, left: f32, right: f32, frames: usize, bus: Bus) {
    m.register(
        SoundId(id),
        Arc::new(Sample::constant(frames, left, right)),
        bus,
    );
}
fn mixer() -> Mixer {
    let mut m = Mixer::new(MixerConfig::default(), trigger_ring(4).1);
    resident(&mut m, 0, 0.25, -0.5, 96, Bus::Music);
    resident(&mut m, 1, 0.5, 0.0, 48, Bus::Sfx);
    m
}
fn cue(start_ms: u64, command: Cmd) -> Cue {
    Cue {
        start_ms,
        command,
        persistent: false,
    }
}

#[test]
fn native_commands_preserve_sample_boundaries_inside_a_single_block() {
    let (mut tx, rx) = trigger_ring(8);
    let mut m = Mixer::new(MixerConfig::default(), rx);
    resident(&mut m, 0, 0.25, -0.5, 16, Bus::Music);
    let mut scheduler = Scheduler::new(vec![Timeline {
        duration_ms: 2,
        repeat: false,
        cues: vec![cue(
            1,
            Cmd {
                looped: true,
                ..play(0, 0)
            },
        )],
    }]);
    for t in 0..=2 {
        scheduler.tick(t, if t == 0 { &[SceneId(0)] } else { &[] }, |cmd| {
            assert!(tx.send_track(cmd))
        });
        tx.finish_tick(t);
    }
    let mut out = [0.0; 288];
    m.render(&mut out);
    for (k, frame) in out.chunks_exact(2).enumerate() {
        assert_eq!(
            frame,
            if (48..96).contains(&k) {
                [0.25, -0.5]
            } else {
                [0.; 2]
            }
        );
    }
    assert_eq!(m.active_voices(Bus::Music), 0);
}

#[test]
fn retrigger_repeats_persistence_and_same_tick_order() {
    let bed = Cmd {
        looped: true,
        priority: 7,
        ..play(0, 0)
    };
    let mut scheduler = Scheduler::new(vec![
        Timeline {
            duration_ms: 4,
            repeat: true,
            cues: vec![
                Cue {
                    persistent: true,
                    ..cue(0, bed)
                },
                cue(1, play(1, 1)),
                cue(
                    1,
                    Cmd {
                        track: 1,
                        ..Cmd::default()
                    },
                ),
            ],
        },
        Timeline {
            duration_ms: 2,
            cues: vec![cue(0, play(0, 1))],
            ..Timeline::default()
        },
    ]);
    let mut v = Vec::new();
    scheduler.tick(0, &[SceneId(0)], |cmd| v.push(cmd));
    assert_eq!(v, [bed]);
    scheduler.tick(1, &[], |cmd| v.push(cmd));
    assert_eq!(v.len(), 3);
    assert!(!v[1].is_stop() && v[2].is_stop());
    scheduler.tick(4, &[], |cmd| v.push(cmd));
    assert_eq!(v.iter().filter(|c| c.looped).count(), 1);
    scheduler.tick(5, &[SceneId(0), SceneId(1)], |cmd| v.push(cmd));
    assert_eq!(v.iter().filter(|c| c.looped).count(), 2);
    scheduler.tick(7, &[], |cmd| v.push(cmd));
    assert!(v.last().unwrap().conditional);
    v.clear();
    scheduler.resume(9, |cmd| v.push(cmd));
    assert_eq!(
        v,
        [Cmd {
            tick: 9,
            offset_ms: 4,
            ..bed
        }]
    );
}

#[test]
fn natural_completion_releases_priority_and_resume_keeps_accepted_voice() {
    let mut s = Scheduler::new(vec![Timeline {
        cues: vec![
            cue(
                0,
                Cmd {
                    priority: 7,
                    ..play(0, 0)
                },
            ),
            cue(
                1,
                Cmd {
                    priority: 2,
                    ..play(0, 1)
                },
            ),
            cue(
                2,
                Cmd {
                    interrupt: false,
                    ..play(0, 1)
                },
            ),
        ],
        ..Timeline::default()
    }]);
    s.set_duration(SoundId(0), 2);
    s.set_duration(SoundId(1), 1);
    let mut m = mixer();
    let mut pcm = [0.0; 96];
    for t in 0..3 {
        s.tick(t, if t == 0 { &[SceneId(0)] } else { &[] }, |c| {
            assert_eq!(m.track(c), t != 1)
        });
        let mut restored = Vec::new();
        s.resume(t, |c| restored.push(c));
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].sound, Some(SoundId(u16::from(t == 2))));
        m.render(&mut pcm);
        assert_eq!(pcm[0], if t == 2 { 0.5 } else { 0.25 });
    }
    s.resume(3, |_| panic!("a completed shot cannot be restored"));
    assert_eq!(m.active_voices(Bus::Sfx), 0);
}

#[test]
fn crossfade_stop_ducking_and_direct_effects_are_independent() {
    let (mut tx, rx) = trigger_ring(4);
    let mut m = Mixer::new(
        MixerConfig {
            duck_gain: 0.5,
            duck_attack_ms: 0.,
            duck_release_ms: 0.,
            ..MixerConfig::default()
        },
        rx,
    );
    resident(&mut m, 0, 0.5, 0., 96, Bus::Music);
    resident(&mut m, 1, 0., 0.25, 96, Bus::Sfx);
    resident(&mut m, 2, 0., 0., 96, Bus::Callout);
    assert!(m.track(play(0, 0)));
    assert!(m.track(Cmd {
        fade_ms: 1,
        ..play(0, 1)
    }));
    let mut out = [0.; 96];
    m.render(&mut out);
    assert_eq!(&out[..2], &[0.5, 0.]);
    assert_eq!(&out[48..50], &[0.25, 0.125]);
    assert!(m.track(Cmd {
        fade_ms: 1,
        ..Cmd::default()
    }));
    m.render(&mut out);
    assert_eq!(out[1], 0.25);
    assert_eq!(out[49], 0.125);
    assert_eq!(m.active_voices(Bus::Sfx), 0);
    assert!(m.track(play(3, 2)));
    assert!(tx.send(SoundTrigger {
        sound: SoundId(0),
        gain: 1.
    }));
    m.render(&mut out);
    assert_eq!(out[0], 0.5);
    assert_eq!(out[2], 0.25);
    assert!(m.track(Cmd {
        track: 3,
        ..Cmd::default()
    }));
    m.render(&mut out);
    assert_eq!(out[2], 0.5);
}

#[test]
fn em_resonates_and_dmd_holds_four_samples_per_step() {
    let mut m = mixer();
    let bell = Cmd {
        hardware: Hardware::Em,
        chime_hz: Some(440),
        ..Cmd::default()
    };
    assert!(m.track(bell));
    assert!(m.track(Cmd { track: 1, ..bell }));
    assert_eq!(m.active_voices(Bus::Sfx), 1);
    let mut out = vec![0.; 2 * 72_000];
    m.render(&mut out);
    assert!(out.chunks_exact(2).all(|p| p[0] == p[1]));
    let power = |s: &[f32]| s.iter().map(|x| x * x).sum::<f32>();
    assert!(power(&out[..4000]) > 10.);
    assert!(power(&out[140_000..]) < 0.001);
    assert_eq!(m.active_voices(Bus::Sfx), 0);

    m.register(
        SoundId(4),
        Arc::new(Sample::from_mono(
            &(0..32).map(|n| n as f32 / 127.).collect::<Vec<_>>(),
        )),
        Bus::Sfx,
    );
    for t in 0..5 {
        assert!(m.track(Cmd {
            hardware: Hardware::Dmd,
            ..play(t, 4)
        }));
    }
    assert_eq!(m.active_voices(Bus::Sfx), 4);
    m.render(&mut out[..64]);
    for (i, block) in out[..64].chunks_exact(8).enumerate() {
        assert!(block.iter().all(|x| *x == 16. * i as f32 / 127.));
    }
}

#[test]
fn overflow_silences_stranded_beds_and_stale_commands_seek() {
    let (mut tx, rx) = trigger_ring(1);
    let mut m = Mixer::new(MixerConfig::default(), rx);
    m.register(
        SoundId(0),
        Arc::new(Sample::from_mono(&[0., 0.25, 0.5, 0.75, 1.])),
        Bus::Music,
    );
    assert!(tx.send_track(Cmd {
        looped: true,
        ..play(0, 0)
    }));
    tx.finish_tick(1001);
    let mut out = [0.; 4];
    m.render(&mut out);
    assert_eq!(out, [0.75, 0.75, 1., 1.]);
    assert!(tx.send_track(play(1, 0)));
    assert!(!tx.send_track(Cmd::default()));
    m.render(&mut out);
    assert_eq!(out, [0.; 4]);
    assert_eq!(tx.dropped(), 1);
}
