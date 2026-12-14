//! REQ-WEB-022. Production worklet packets and direct mechanical voices
//! must render identical stereo PCM without a table's registered samples.
use pin_audio::{Mixer, MixerConfig, mechanics::Cue, trigger_ring};
use pin_web_audio::{WebMixer, pwa_mechanics};

#[test]
fn mechanical_packet_matches_native_left_right_and_roll_stop() {
    let mut web = WebMixer::new(48000, 128, 64, 1).unwrap();
    let (mut tx, rx) = trigger_ring(64);
    let mut native = Mixer::new(
        MixerConfig {
            sample_rate: 48000,
            buffer_frames: 128,
            ..Default::default()
        },
        rx,
    );
    let mut rendered = [0.0; 256];
    for bytes in [
        [1, 255, 210, 0],
        [2, 255, 115, 0],
        [0, 32, 135, 0],
        [3, 40, 172, 0],
        [4, 12, 160, 0],
        [5, 120, 220, 0],
        [6, 196, 224, 0],
        [0, 32, 0, 0],
    ] {
        web.cmd_buffer()[..4].copy_from_slice(&bytes);
        assert_eq!(web.submit_mechanics(4), 1);
        assert!(tx.send_mechanical(Cue(bytes)));
        for _ in 0..4 {
            native.render(&mut rendered);
            assert_eq!(web.render(128).unwrap(), rendered);
        }
        assert!(rendered.iter().any(|s| s.abs() > 0.0001));
    }
}

#[test]
fn mechanical_batch_boundaries_and_invalid_types() {
    // SAFETY: the null engine is explicitly accepted by the ABI.
    assert_eq!(unsafe { pwa_mechanics(std::ptr::null_mut(), 4) }, 0);
    let mut web = WebMixer::new(48000, 128, 64, 1).unwrap();
    web.cmd_buffer()[..8].copy_from_slice(&[255, 0, 255, 0, 1, 40, 192, 0]);
    for n in [3, 7, 1028, u32::MAX] {
        assert_eq!(web.submit_mechanics(n), 0);
    }
    assert_eq!(web.rejected(), 4);
    assert!(web.render(128).unwrap().iter().all(|s| *s == 0.0));
    assert_eq!(web.submit_mechanics(8), 1);
    assert_eq!(web.rejected(), 5);
    assert!(web.render(128).unwrap().iter().any(|s| s.abs() > 0.0001));
}
