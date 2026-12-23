//! Offline PCM and deterministic scene timing.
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

#[test]
fn mechanics_follow_master_sfx_mute_pan_and_energy() {
    use pin_audio::mechanics::Cue as Motion;
    let render = |kind, pan, power, gain, limit| {
        let (mut tx, rx) = trigger_ring(8);
        let mut m = Mixer::new(
            MixerConfig {
                master_gain: gain,
                max_voices: [2, 4, limit],
                ..Default::default()
            },
            rx,
        );
        let mut out = [0.; 1024];
        m.render(&mut out);
        assert!(out.iter().all(|v| *v == 0.));
        assert!(!tx.send_mechanical(Motion([7, pan, power, 0])));
        assert!(tx.send_mechanical(Motion([kind, pan, power, 63])));
        m.render(&mut out);
        out
    };
    let energy = |pcm: &[f32], channel: usize| {
        pcm.iter()
            .skip(channel)
            .step_by(2)
            .map(|s| s * s)
            .sum::<f32>()
    };
    for kind in 0..=6 {
        let l = render(kind, 0, 250, 1., 24);
        let r = render(kind, 255, 250, 1., 24);
        let soft = render(kind, 0, 70, 1., 24);
        let half = render(kind, 0, 250, 0.5, 24);
        assert!(energy(&l, 0) > 0.001);
        assert!(energy(&l, 0) > energy(&l, 1) * 2.);
        assert!(energy(&r, 1) > energy(&r, 0) * 2.);
        assert!(energy(&l, 0) > energy(&soft, 0) * 4.);
        assert_eq!(l.map(|s| s * 0.5), half);
        assert_eq!(render(kind, 0, 250, 0., 24), [0.; 1024]);
        assert_eq!(render(kind, 0, 250, 1., 0), [0.; 1024]);
    }
    for kind in 1..6 {
        assert_ne!(
            render(kind, 0, 250, 1., 24),
            render(kind + 1, 0, 250, 1., 24)
        );
    }
}

#[test]
fn rolling_sustains_releases_and_expires_without_updates() {
    use pin_audio::mechanics::Cue as Motion;
    for rate in [8000, 44100, 48000, 96000] {
        for send_stop in [false, true] {
            let (mut tx, rx) = trigger_ring(8);
            let mut m = Mixer::new(
                MixerConfig {
                    sample_rate: rate,
                    ..Default::default()
                },
                rx,
            );
            let mut out = vec![0.; rate as usize / 50];
            for _ in 0..24 {
                assert!(tx.send_mechanical(Motion::roll(127, 205)));
                m.render(&mut out);
                assert!(out.iter().any(|s| s.abs() > 0.001));
            }
            if send_stop {
                assert!(tx.send_mechanical(Motion::roll(127, 0)));
            }
            for _ in 0..5 {
                m.render(&mut out);
            }
            assert_eq!(out.iter().any(|s| s.abs() > 0.001), !send_stop);
            for _ in 0..6 {
                m.render(&mut out);
            }
            assert!(out.iter().all(|v| *v == 0.));
        }
    }
}

#[test]
fn bat_linkage_impulse_leaves_room_for_the_next_hit() {
    use pin_audio::mechanics::Cue as Motion;
    // Keep the stereo linkage transient short enough that pairs of
    // adjacent cabinet clicks cannot become sustained pitched notes.
    for kind in [1, 2] {
        for pan in [0, 80, 155, 255] {
            for power in [60, 200, 255] {
                let (mut tx, rx) = trigger_ring(8);
                let mut mixer = Mixer::new(
                    MixerConfig {
                        sample_rate: 48_000,
                        ..Default::default()
                    },
                    rx,
                );
                assert!(tx.send_mechanical(Motion([kind, pan, power, 211])));
                let mut pcm = [0.; 40 * 96];
                mixer.render(&mut pcm);
                let energy = |s: &[f32]| s.iter().map(|v| v * v).sum::<f32>();
                let attack = energy(&pcm[..10 * 96]);
                let ring = energy(&pcm[24 * 96..34 * 96]);
                assert!(
                    attack > 0.001 && ring < attack * 0.01,
                    "{kind} {pan} {power}: {attack}, {ring}"
                );
            }
        }
    }
}

#[test]
fn stereo_bumper_preserves_the_separate_cabinet_thump() {
    use pin_audio::{
        mechanics::Cue as Motion,
        ssf::{CH_FL, CH_FR, SsfMixer},
    };
    use pin_core::haptics::{HapticEvent, HapticKind};
    let (mut tx, rx) = trigger_ring(8);
    let mut mixer = Mixer::new(Default::default(), rx);
    assert!(tx.send_mechanical(Motion([6, 88, 235, 32])));
    let mut front = [0.; 2 * 480];
    mixer.render(&mut front);
    let mut plain = [0.; 8 * 480];
    let mut audible = [0.; 8 * 480];
    let impulse = HapticEvent::new(0, HapticKind::Bumper { mech: 0 }, 1.);
    let mut reference = SsfMixer::new(Default::default());
    reference.feed(impulse);
    reference.render(&mut plain);
    let mut cabinet = SsfMixer::new(Default::default());
    cabinet.feed(impulse);
    cabinet.render_with_stereo(&front, &mut audible);
    assert!(plain.iter().any(|x| x.abs() > 0.01));
    assert!(front.iter().any(|x| x.abs() > 0.01));
    for (sample, frame) in front.chunks_exact(2).zip(plain.chunks_exact_mut(8)) {
        assert_eq!([frame[CH_FL], frame[CH_FR]], [0., 0.]);
        frame[CH_FL] = sample[0];
        frame[CH_FR] = sample[1];
    }
    assert_eq!(plain.as_slice(), audible.as_slice());
}

/// One lane 10 ms into a 500 ms fade-out of a left-only sample, and the last
/// left sample rendered. Sound 1 is right-only.
fn fading_lane() -> (Mixer, f32) {
    let mut m = Mixer::new(MixerConfig::default(), trigger_ring(4).1);
    resident(&mut m, 0, 0.5, 0.0, 48_000, Bus::Sfx);
    resident(&mut m, 1, 0.0, 0.5, 48_000, Bus::Sfx);
    assert!(m.track(play(0, 0)));
    assert!(m.track(Cmd {
        fade_ms: 500,
        ..Cmd::default()
    }));
    let mut out = [0.0; 960];
    m.render(&mut out);
    assert!(out[958] > 0.45, "fading: {}", out[958]);
    (m, out[958])
}

#[test]
fn commands_on_an_emptied_lane_let_its_fade_out_finish() {
    for (name, cmd) in [
        ("hard play", play(0, 1)),
        (
            "faded play",
            Cmd {
                fade_ms: 500,
                ..play(0, 1)
            },
        ),
        (
            "faded stop",
            Cmd {
                fade_ms: 20,
                ..Cmd::default()
            },
        ),
    ] {
        let (mut m, mut last) = fading_lane();
        assert!(m.track(cmd));
        // The remaining 490 ms descend without a step, then stay silent.
        let mut out = vec![0.0; 2 * 48 * 490];
        m.render(&mut out);
        for (k, frame) in out.chunks_exact(2).enumerate() {
            assert!(
                (last - frame[0]).abs() < 1e-4,
                "{name}: {last} -> {} at frame {k}",
                frame[0]
            );
            last = frame[0];
        }
        assert!(last < 1e-4, "{name}: ends at {last}");
        let mut out = [1.0; 96];
        m.render(&mut out);
        assert!(out.iter().step_by(2).all(|&l| l == 0.0), "{name}");
    }
}

#[test]
fn a_stop_without_a_fade_silences_a_lane_that_is_fading_out() {
    let (mut m, _) = fading_lane();
    assert!(m.track(Cmd::default()));
    let mut out = [1.0; 96];
    m.render(&mut out);
    assert_eq!(out, [0.0; 96]);
}
