//! KP-062 (#148), REQ-LAT-005 (SPEC §7.5): `FlipperState::coil_energised`
//! (CR-016) is a plain published field. Black-box tests: it defaults to
//! `false`, survives `push_flipper`, copy and `PartialEq`, and survives a
//! `TripleBuffer` publish and read of a snapshot with several flippers whose
//! flags are mixed.

use pin_core::FlipperId;
use pin_core::snapshot::{FlipperState, FrameStateSnapshot, MAX_FLIPPERS};
use pin_core::triple_buffer::TripleBuffer;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;

fn assert_traits<T: Copy + Clone + std::fmt::Debug + Default + PartialEq>() {}

fn flipper(id: u16, angle: f32, coil: bool) -> FlipperState {
    FlipperState {
        id: FlipperId(id),
        angle_rad: angle,
        angular_velocity_rad_s: -2.5 * angle,
        zipper_offset_m: 0.0,
        coil_energised: coil,
    }
}

/// REQ-LAT-005: the struct keeps its derives and the flag defaults to false.
#[test]
fn req_lat_005_flag_defaults_to_false() {
    assert_traits::<FlipperState>();
    assert!(!FlipperState::default().coil_energised);
    let snap = FrameStateSnapshot::default();
    assert!(snap.flippers.iter().all(|f| !f.coil_energised));
}

/// REQ-LAT-005: copy, clone and equality carry the flag; two states that
/// differ only in the flag are not equal.
#[test]
fn req_lat_005_flag_survives_copy_and_partial_eq() {
    let on = flipper(3, 0.25, true);
    let copied = on;
    #[allow(clippy::clone_on_copy)]
    let cloned = on.clone();
    assert!(copied.coil_energised && cloned.coil_energised);
    assert_eq!(copied, on);
    assert_eq!(cloned, on);
    let off = FlipperState {
        coil_energised: false,
        ..on
    };
    assert_ne!(on, off, "states differing only in the flag must differ");
    assert_ne!(
        FlipperState::default(),
        FlipperState {
            coil_energised: true,
            ..FlipperState::default()
        }
    );
    assert!(format!("{on:?}").contains("coil_energised"));
}

/// REQ-LAT-005: `push_flipper` stores the flag as given, entry by entry.
#[test]
fn req_lat_005_flag_survives_push_flipper() {
    let mut snap = FrameStateSnapshot::default();
    let flags = [true, false, true, true, false];
    for (i, &c) in flags.iter().enumerate() {
        assert!(snap.push_flipper(flipper(i as u16, i as f32 * 0.1, c)));
    }
    assert_eq!(snap.flippers().len(), flags.len());
    for (f, &c) in snap.flippers().iter().zip(flags.iter()) {
        assert_eq!(f.coil_energised, c, "flipper {:?}", f.id);
    }
    // A snapshot differing only in one flipper's flag is a different snapshot.
    let mut other = snap;
    other.flippers[2].coil_energised = false;
    assert_ne!(snap, other);
}

/// REQ-LAT-005: a snapshot with several flippers and mixed flags survives a
/// triple-buffer publish and read unchanged, across successive publishes.
#[test]
fn req_lat_005_flag_survives_triple_buffer() {
    let (mut w, mut r) = TripleBuffer::new(FrameStateSnapshot::default());
    for tick in 1..=50u64 {
        let mut snap = FrameStateSnapshot {
            tick,
            ..FrameStateSnapshot::default()
        };
        for i in 0..MAX_FLIPPERS as u16 {
            let coil = (tick + u64::from(i)).is_multiple_of(3);
            assert!(snap.push_flipper(flipper(i, 0.01 * f32::from(i), coil)));
        }
        w.publish(snap);
        let got = *r.read();
        assert_eq!(got, snap, "tick {tick}");
        for (i, f) in got.flippers().iter().enumerate() {
            assert_eq!(
                f.coil_energised,
                (tick + i as u64).is_multiple_of(3),
                "tick {tick} flipper {i}"
            );
        }
    }
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 128,
        rng_seed: RngSeed::Fixed(0x062_0001),
        ..ProptestConfig::default()
    })]

    /// REQ-LAT-005: any mixed set of flags pushed into a snapshot reads back
    /// identically after push, copy and a triple-buffer round trip.
    #[test]
    fn req_lat_005_mixed_flags_round_trip(flags in proptest::collection::vec(any::<bool>(), 1..=MAX_FLIPPERS)) {
        let mut snap = FrameStateSnapshot::default();
        for (i, &c) in flags.iter().enumerate() {
            prop_assert!(snap.push_flipper(flipper(i as u16, 0.0, c)));
        }
        let (mut w, mut r) = TripleBuffer::new(FrameStateSnapshot::default());
        w.publish(snap);
        let got = *r.read();
        prop_assert_eq!(got.flippers().len(), flags.len());
        for (f, &c) in got.flippers().iter().zip(flags.iter()) {
            prop_assert_eq!(f.coil_energised, c);
        }
        prop_assert_eq!(got, snap);
    }
}
