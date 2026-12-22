//! #520 KP-223 (Pause): Independent Tester spec tests for the mixer pause
//! (brief item 5), written from the brief's API contract alone.
//!
//! While paused, `render` writes exact silence and advances nothing (voices,
//! stream positions, duck envelope, `frames_rendered`); after resume the audio
//! continues from the same sample positions, so a mixer paused for any number
//! of renders and an unpaused twin agree on what is played afterwards, outside
//! an allowed fade of at most 10 ms (480 frames at 48 kHz).
//!
//! Frame counts only; nothing sleeps and no wall clock is read (R6). The
//! stream tests synchronise with `StreamHandle::wait_filled`.

#[path = "spec_fixtures/util.rs"]
mod util;

use std::sync::Arc;

use pin_audio::mixer::{
    Bus, DecodeBudget, Mixer, MixerConfig, SoundTrigger, decode, open_stream, trigger_ring,
};
use pin_core::SoundId;
use proptest::prelude::*;
use util::*;

/// 10 ms at the 48 kHz mixer rate.
const FADE_FRAMES: usize = 480;
const EPS: f32 = 1e-6;

/// A long stereo sample whose frames are all distinct and non-zero.
fn long_ramp(frames: usize) -> Arc<pin_audio::mixer::Sample> {
    let mut v = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let l = (((i * 7919) % 2000) as f32 + 1.0) / 4000.0;
        v.push(l);
        v.push(-l / 2.0);
    }
    sample_from(&v, RATE)
}

fn twin_rigs(bus: Bus, frames: usize) -> (Rig, Rig) {
    let s = long_ramp(frames);
    let mut a = Rig::new(MixerConfig::default());
    let mut b = Rig::new(MixerConfig::default());
    for r in [&mut a, &mut b] {
        r.reg(
            1,
            &s,
            match bus {
                Bus::Music => Bus::Music,
                Bus::Callout => Bus::Callout,
                Bus::Sfx => Bus::Sfx,
            },
        );
        r.play(1, 1.0);
    }
    (a, b)
}

/// Brief item 5: paused renders of every length up to 4096 frames are exactly
/// silent (the poisoned buffer is fully overwritten), `is_paused` follows the
/// calls, and nothing advances.
#[test]
fn paused_render_is_exact_silence_and_advances_nothing() {
    let (mut p, _twin) = twin_rigs(Bus::Sfx, 48_000 * 4);
    assert!(!p.mixer.is_paused());
    p.render(512);
    let frames = p.mixer.frames_rendered();
    let voices = p.mixer.active_voices(Bus::Sfx);
    assert_eq!(voices, 1);
    p.mixer.set_paused(true);
    assert!(p.mixer.is_paused());
    for n in [1usize, 2, 37, 256, 1000, 4096, 4095, 0] {
        let out = p.render(n);
        assert_eq!(out.len(), n * 2);
        assert!(
            out.iter().all(|x| x.to_bits() == 0.0f32.to_bits()),
            "n = {n}"
        );
    }
    assert_eq!(p.mixer.frames_rendered(), frames, "frames_rendered frozen");
    assert_eq!(p.mixer.active_voices(Bus::Sfx), voices, "voices frozen");
    p.mixer.set_paused(false);
    assert!(!p.mixer.is_paused());
    assert!(p.render(256).iter().any(|&x| x != 0.0), "audio is back");
    assert_eq!(p.mixer.frames_rendered(), frames + 256);
}

/// Brief item 5: pausing twice or resuming when not paused is harmless.
#[test]
fn pause_and_resume_are_idempotent() {
    let (mut p, mut twin) = twin_rigs(Bus::Sfx, 48_000 * 2);
    p.mixer.set_paused(false); // not paused: harmless
    assert!(!p.mixer.is_paused());
    let a = p.render(1000);
    let b = twin.render(1000);
    assert_eq!(a, b, "a stray resume changes nothing");
    p.mixer.set_paused(true);
    p.mixer.set_paused(true);
    assert!(p.mixer.is_paused());
    assert!(p.render(256).iter().all(|&x| x == 0.0));
    p.mixer.set_paused(false);
    p.mixer.set_paused(false);
    assert!(!p.mixer.is_paused());
    let a = p.render(2000);
    let b = twin.render(2000);
    assert_eq!(a.len(), b.len());
    for (i, (x, y)) in a.iter().zip(&b).enumerate().skip(2 * FADE_FRAMES) {
        assert_close(*x, *y, EPS, &format!("sample {i}"));
    }
}

/// Brief item 5: the audio after a resume is what an unpaused twin plays at
/// the same sample position, on every bus.
#[test]
fn resume_continues_from_the_same_sample_positions() {
    for bus_i in 0..3 {
        let bus = || match bus_i {
            0 => Bus::Music,
            1 => Bus::Callout,
            _ => Bus::Sfx,
        };
        let (mut p, mut twin) = twin_rigs(bus(), 48_000 * 6);
        let pre_p = p.render_chunked(3000, 256);
        let pre_t = twin.render_chunked(3000, 256);
        assert_eq!(pre_p, pre_t, "bus {bus_i}: identical before the pause");
        p.mixer.set_paused(true);
        for _ in 0..200 {
            assert!(p.render(256).iter().all(|&x| x == 0.0), "bus {bus_i}");
        }
        p.mixer.set_paused(false);
        let a = p.render_chunked(8000, 256);
        let b = twin.render_chunked(8000, 256);
        for (i, (x, y)) in a.iter().zip(&b).enumerate().skip(2 * FADE_FRAMES) {
            assert_close(*x, *y, EPS, &format!("bus {bus_i} sample {i}"));
        }
        assert!(a.iter().any(|&x| x != 0.0));
        assert_eq!(
            p.mixer.active_voices(bus()),
            twin.mixer.active_voices(bus())
        );
    }
}

/// Brief item 5: a paused mixer does not finish its voices: a sound shorter
/// than the pause is still there on resume.
#[test]
fn a_pause_longer_than_the_sound_does_not_end_it() {
    let (mut p, _t) = twin_rigs(Bus::Sfx, 4800); // 100 ms
    p.render(256);
    p.mixer.set_paused(true);
    for _ in 0..100 {
        p.render(256); // 25600 frames > the sound
    }
    assert_eq!(p.mixer.active_voices(Bus::Sfx), 1);
    p.mixer.set_paused(false);
    assert!(p.render(256).iter().any(|&x| x != 0.0));
}

/// Brief item 5: the duck envelope does not move while paused.
#[test]
fn duck_envelope_is_frozen_while_paused() {
    let mut r = Rig::new(MixerConfig::default());
    let initial = r.mixer.duck_level();
    r.reg(2, &dc(0.25, 0.25, 48_000 * 2, RATE), Bus::Callout);
    r.reg(3, &dc(0.25, 0.25, 48_000 * 2, RATE), Bus::Music);
    r.play(3, 1.0);
    r.play(2, 1.0);
    r.render(512);
    let level = r.mixer.duck_level();
    assert_ne!(level, initial, "the callout started ducking");
    r.mixer.set_paused(true);
    for _ in 0..50 {
        r.render(1024);
        assert_eq!(r.mixer.duck_level(), level);
    }
    assert_eq!(r.mixer.active_voices(Bus::Callout), 1);
}

/// Brief item 5 ("a streamed or music-bus voice behaves the same"): a streamed
/// music track paused for many renders resumes where it stopped.
#[test]
fn streamed_music_resumes_where_it_stopped() {
    let budget = Arc::new(DecodeBudget::new(64 << 20));
    let total = decoded(decode(OGG_MONO_48K, RATE)).frames();
    assert!(total > 2 * FADE_FRAMES + 512);
    let mk = || {
        let (tx, rx) = trigger_ring(8);
        let mut m = Mixer::new(MixerConfig::default(), rx);
        let t = match open_stream(OGG_MONO_48K.to_vec(), RATE, 4096, &budget) {
            Ok(t) => t,
            Err(e) => panic!("open_stream failed: {e:?}"),
        };
        let h = t.handle();
        assert!(m.register_stream(SoundId(9), t, Bus::Music).is_ok());
        let mut tx = tx;
        assert!(tx.send(SoundTrigger {
            sound: SoundId(9),
            gain: 1.0
        }));
        (m, h)
    };
    let (mut p, hp) = mk();
    let (mut t, ht) = mk();
    let mut buf = vec![0.0f32; 2 * 128];
    let step = |m: &mut Mixer, h: &pin_audio::mixer::StreamHandle, out: &mut Vec<f32>| {
        h.wait_filled();
        out.iter_mut().for_each(|x| *x = 0.777);
        m.render(out);
        out.clone()
    };
    let mut done = 0usize;
    for _ in 0..2 {
        assert_eq!(step(&mut p, &hp, &mut buf), step(&mut t, &ht, &mut buf));
        done += 128;
    }
    p.set_paused(true);
    let frames = p.frames_rendered();
    for _ in 0..40 {
        buf.iter_mut().for_each(|x| *x = 0.777);
        p.render(&mut buf);
        assert!(buf.iter().all(|&x| x == 0.0));
    }
    assert_eq!(p.frames_rendered(), frames);
    assert_eq!(
        p.active_voices(Bus::Music),
        1,
        "the stream is still playing"
    );
    p.set_paused(false);
    let mut compared = 0usize;
    let mut idx = 0usize;
    while done + 128 <= total {
        let a = step(&mut p, &hp, &mut buf);
        let b = step(&mut t, &ht, &mut buf);
        for (i, (x, y)) in a.iter().zip(&b).enumerate() {
            if idx * 128 + i / 2 >= FADE_FRAMES {
                assert_close(*x, *y, EPS, &format!("stream block {idx} sample {i}"));
                compared += 1;
            }
        }
        idx += 1;
        done += 128;
    }
    assert!(
        compared > 0,
        "the sound is long enough to compare after the fade"
    );
}

#[derive(Clone, Debug)]
struct Step {
    frames: usize,
    paused: bool,
}

fn step_strategy() -> impl Strategy<Value = Step> {
    (
        prop_oneof![1usize..64, 64usize..1024, 1024usize..=4096],
        any::<bool>(),
    )
        .prop_map(|(frames, paused)| Step { frames, paused })
}

proptest! {
    /// Brief item 5 (property): over random buffer sizes and pause patterns,
    /// paused renders are exact zeros and the concatenation of the non-paused
    /// output of the paused mixer equals the twin's output (outside a 10 ms
    /// fade after each resume).
    #[test]
    fn paused_mixer_matches_its_unpaused_twin(steps in proptest::collection::vec(step_strategy(), 1..14)) {
        let (mut p, mut twin) = twin_rigs(Bus::Sfx, 48_000 * 5);
        let (mut got, mut want) = (Vec::<f32>::new(), Vec::<f32>::new());
        let mut skip_mask = Vec::<bool>::new(); // per frame: inside a post-resume fade
        let mut fade_left = 0usize;
        let mut was_paused = false;
        for s in &steps {
            p.mixer.set_paused(s.paused);
            let out = p.render(s.frames);
            if s.paused {
                prop_assert!(out.iter().all(|&x| x == 0.0));
                was_paused = true;
                continue;
            }
            if was_paused {
                fade_left = FADE_FRAMES;
                was_paused = false;
            }
            for _ in 0..s.frames {
                let m = fade_left > 0;
                fade_left = fade_left.saturating_sub(1);
                skip_mask.push(m);
            }
            got.extend_from_slice(&out);
            want.extend_from_slice(&twin.render(s.frames));
        }
        prop_assert_eq!(got.len(), want.len());
        for (i, (x, y)) in got.iter().zip(&want).enumerate() {
            if !skip_mask[i / 2] {
                prop_assert!((x - y).abs() <= EPS, "sample {i}: {x} vs {y}");
            }
        }
    }
}
