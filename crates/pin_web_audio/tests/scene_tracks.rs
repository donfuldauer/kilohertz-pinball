//! REQ-MEDIA-001, REQ-WEB-022. End-to-end worklet record parity with
//! native PCM, including interruption, replacement and exact resumed seeks.
use pin_audio::scene::{Hardware, TrackCommand};
use pin_audio::web_track::{TRACK_BYTES, decode, encode};
use pin_audio::{Bus, Mixer, MixerConfig, Sample, trigger_ring};
use pin_core::SoundId;
use pin_web_audio::{WebMixer, pwa_tracks};
use proptest::prelude::*;
use std::sync::Arc;

#[test]
fn authored_track_packets_match_native_pcm() {
    let mut web = WebMixer::new(48000, 128, 64, 1).unwrap();
    let (_tx, rx) = trigger_ring(64);
    let mut native = Mixer::new(
        MixerConfig {
            sample_rate: 48000,
            buffer_frames: 128,
            ..Default::default()
        },
        rx,
    );
    let stereo: Vec<_> = (0..514).map(|i| ((i % 17) as f32 - 8.0) * 0.02).collect();
    web.stage(514).unwrap().copy_from_slice(&stereo);
    web.register(9, 0, 2, 257).unwrap();
    native.register(
        SoundId(9),
        Arc::new(Sample::from_interleaved(stereo)),
        Bus::Music,
    );
    let bed = TrackCommand {
        track: 0,
        sound: Some(SoundId(9)),
        gain: 0.7,
        looped: true,
        offset_ms: 1_000_017,
        owner: u64::MAX - 1,
        priority: 10,
        ..Default::default()
    };
    let stop = TrackCommand::default();
    for (cmd, accepted) in [
        (bed, true),
        (TrackCommand { priority: 9, ..bed }, false),
        (
            TrackCommand {
                interrupt: false,
                ..bed
            },
            false,
        ),
        (
            TrackCommand {
                owner: 2,
                conditional: true,
                ..stop
            },
            false,
        ),
        (
            TrackCommand {
                hardware: Hardware::Dmd,
                fade_ms: 1,
                ..bed
            },
            true,
        ),
        (
            TrackCommand {
                owner: bed.owner,
                conditional: true,
                fade_ms: 1,
                ..stop
            },
            true,
        ),
        (
            TrackCommand {
                hardware: Hardware::Em,
                chime_hz: Some(660),
                ..stop
            },
            true,
        ),
        (stop, true),
    ] {
        let bytes = encode(cmd);
        assert_eq!(decode(&bytes), Some(cmd));
        web.cmd_buffer()[..TRACK_BYTES].copy_from_slice(&bytes);
        assert_eq!(native.track(cmd), accepted);
        assert_eq!(web.submit_tracks(TRACK_BYTES as u32), u32::from(accepted));
        for i in 0..4 {
            let mut expected = [0.0; 256];
            native.render(&mut expected);
            assert_eq!(web.render(128).unwrap(), expected);
            if i == 3 {
                assert_eq!(
                    expected.iter().any(|x| *x != 0.0),
                    !cmd.is_stop() || !accepted
                );
            }
        }
    }
}

#[test]
fn worklet_refuses_invalid_lengths_and_reserved_fields() {
    // SAFETY: the public ABI explicitly accepts a null handle.
    assert_eq!(unsafe { pwa_tracks(std::ptr::null_mut(), 40) }, 0);
    let mut w = WebMixer::new(48000, 128, 8, 1).unwrap();
    for n in [1, 39, 41, 4097, u32::MAX] {
        assert_eq!(w.submit_tracks(n), 0);
    }
    for (index, v) in [
        (0, 8),
        (2, 3),
        (3, 8),
        (7, 255),
        (9, 255),
        (11, 255),
        (15, 127),
    ] {
        let mut b = encode(TrackCommand::default());
        b[index] = v;
        assert_eq!(decode(&b), None);
    }
}

proptest! {
    #[test]
    fn wire_accepts_only_canonical_records(bytes in proptest::collection::vec(any::<u8>(),0..=80)) {
        if let Some(command)=decode(&bytes) {
            prop_assert_eq!(bytes,encode(command).to_vec());
        }
    }

    #[test]
    fn track_owners_and_offsets_never_round(owner:u64,tick:u64,offset_ms:u64,id:u16,priority:u8,flags:u8) {
        let c=TrackCommand{owner,tick,offset_ms,sound:Some(SoundId(id)),priority,
            interrupt:flags&1!=0,conditional:flags&2!=0,looped:flags&4!=0,..Default::default()};
        prop_assert_eq!(decode(&encode(c)),Some(c));
    }
}
