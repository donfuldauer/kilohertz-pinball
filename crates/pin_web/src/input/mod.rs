//! Browser cabinet actions (REQ-WEB-019, REQ-WEB-021). The page maps physical
//! sources to these names, then the fixed-step queue places the timestamp.

use pin_core::{CabinetAxis, CabinetInput, InputEventKind};

/// Decode a cabinet switch or the arcade stick's digital nudge directions.
#[must_use]
pub fn action(name: &str, pressed: bool) -> Option<InputEventKind> {
    if let Some(input) = CabinetInput::from_name(name) {
        return Some(InputEventKind::Button { input, pressed });
    }
    let (axis, sign) = match name {
        "nudge_left" => (CabinetAxis::NudgeX, -1.0),
        "nudge_right" => (CabinetAxis::NudgeX, 1.0),
        "nudge_up" => (CabinetAxis::NudgeY, 1.0),
        _ => return None,
    };
    Some(InputEventKind::Axis {
        axis,
        value: if pressed { sign } else { 0.0 },
    })
}

// Only the live page routes digital controls. Recorded axes retain their
// original magnitudes and timestamps, including analog cabinet motion.
#[cfg(any(
    test,
    all(target_arch = "wasm32", any(feature = "webgpu", feature = "webgl"))
))]
pub(crate) mod pulse {
    use super::*;
    use arrayvec::ArrayVec;
    use pin_core::{InputEvent, sim::TICK_NS};
    use pin_input::{DIGITAL_NUDGE_MS, DIGITAL_NUDGE_STRENGTH, DigitalNudge, NudgeDirection};

    pub(crate) struct Nudges {
        pulse: DigitalNudge,
        last: [f32; 2],
        // A full frame queue can coincide with both axes expiring.
        events: ArrayVec<InputEvent, { crate::frame::MAX_INPUTS_PER_TICK }>,
    }

    impl Nudges {
        pub(crate) fn new() -> Self {
            Self {
                pulse: DigitalNudge::new(DIGITAL_NUDGE_STRENGTH, DIGITAL_NUDGE_MS),
                last: [0.; 2],
                events: ArrayVec::new(),
            }
        }

        pub(crate) fn cancel(&mut self) {
            // Keep last until the next tick sends the neutral axes.
            self.pulse = DigitalNudge::new(DIGITAL_NUDGE_STRENGTH, DIGITAL_NUDGE_MS);
        }

        pub(crate) fn route(&mut self, tick: u64, buttons: &[InputEvent]) -> &[InputEvent] {
            self.events.clear();
            for &event in buttons {
                let direction = match event.kind {
                    InputEventKind::Axis {
                        axis: CabinetAxis::NudgeX,
                        value: -1.0,
                    } => NudgeDirection::Left,
                    InputEventKind::Axis {
                        axis: CabinetAxis::NudgeX,
                        value: 1.0,
                    } => NudgeDirection::Right,
                    InputEventKind::Axis {
                        axis: CabinetAxis::NudgeY,
                        value: 1.0,
                    } => NudgeDirection::Forward,
                    InputEventKind::Axis {
                        axis: CabinetAxis::NudgeX | CabinetAxis::NudgeY,
                        value: 0.0,
                    } => continue,
                    _ => {
                        self.events.push(event);
                        continue;
                    }
                };
                // As on desktop, key-up neither shortens nor extends a pulse.
                self.pulse.press(direction, tick);
            }
            let sample = self.pulse.sample(tick);
            for (k, axis) in [CabinetAxis::NudgeX, CabinetAxis::NudgeY]
                .into_iter()
                .enumerate()
            {
                if sample[k] != self.last[k] {
                    self.events.push(InputEvent::axis(
                        tick.saturating_mul(TICK_NS),
                        axis,
                        sample[k],
                    ));
                }
            }
            self.last = sample;
            &self.events
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cabinet_actions_match_the_sim_contract() {
        for input in CabinetInput::ALL {
            for pressed in [false, true] {
                assert_eq!(
                    action(input.name(), pressed),
                    Some(InputEventKind::Button { input, pressed })
                );
            }
        }
        for name in ["nudge_left", "nudge_right", "nudge_up"] {
            assert!(matches!(
                action(name, false),
                Some(InputEventKind::Axis { value: 0.0, .. })
            ));
        }
        assert!(action("next", true).is_none());
    }

    use crate::frame::{FrameLoop, MAX_INPUTS_PER_TICK};
    use pin_core::{FrameStateSnapshot, InputEvent, SimStep};
    use pin_input::{IngestConfig, InputIngest};
    struct Cabinet {
        nudges: pulse::Nudges,
        ingest: InputIngest,
        motion: Vec<[f32; 2]>,
        keys: usize,
    }
    impl Cabinet {
        fn new() -> Self {
            Self {
                nudges: pulse::Nudges::new(),
                ingest: InputIngest::new(IngestConfig::default()),
                motion: Vec::new(),
                keys: 0,
            }
        }
    }
    impl SimStep for Cabinet {
        fn step_1ms(&mut self, tick: u64, events: &[InputEvent], _: &mut FrameStateSnapshot) {
            for &e in self.nudges.route(tick, events) {
                self.ingest.push(e).unwrap();
                if matches!(e.kind, InputEventKind::Button { .. }) {
                    self.keys += 1;
                }
            }
            let f = self.ingest.advance(tick);
            self.motion
                .push([f.axis(CabinetAxis::NudgeX), f.axis(CabinetAxis::NudgeY)]);
        }
    }
    #[test]
    fn digital_nudges_match_native_at_tick_boundaries_and_overlap() {
        let mut timing = FrameLoop::live_cabinet(100.).unwrap();
        let mut cabinet = Cabinet::new();
        // A quick tap, a held opposite side and a simultaneous forward push.
        for (time, name, down) in [
            (101., "nudge_left", true),
            (101., "nudge_left", false),
            (101.0001, "nudge_right", true),
            (101.0001, "nudge_up", true),
            (190., "nudge_right", false),
        ] {
            timing
                .push_input(time, action(name, down).unwrap())
                .unwrap();
        }
        timing.run_ticks(&mut cabinet, 100.).unwrap();
        assert_eq!(cabinet.motion[0], [-0.04, 0.]);
        assert!(cabinet.motion[1..60].iter().all(|&v| v == [0., 0.04]));
        assert_eq!(cabinet.motion[60], [0.04, 0.04]);
        assert!(cabinet.motion[61..].iter().all(|&v| v == [0.; 2]));
    }

    #[test]
    fn saturated_queue_cannot_strand_a_nudge_after_timeout_or_focus_loss() {
        for cancel in [false, true] {
            let mut timing = FrameLoop::live_cabinet(0.).unwrap();
            let mut cabinet = Cabinet::new();
            for button in ["nudge_up", "nudge_right"] {
                timing
                    .push_input(1., action(button, true).unwrap())
                    .unwrap();
            }
            timing
                .run_ticks(&mut cabinet, if cancel { 1. } else { 60. })
                .unwrap();
            assert_eq!(cabinet.motion.last(), Some(&[0.04; 2]));
            if cancel {
                cabinet.nudges.cancel();
            }
            for _ in 0..MAX_INPUTS_PER_TICK {
                timing
                    .push_input(1., action("start", true).unwrap())
                    .unwrap();
            }
            timing.run_ticks(&mut cabinet, 1.).unwrap();
            assert_eq!(cabinet.motion.last(), Some(&[0.; 2]));
            assert_eq!(timing.queued_inputs(), 2);
            timing.run_ticks(&mut cabinet, 1.).unwrap();
            assert_eq!(cabinet.keys, MAX_INPUTS_PER_TICK);
            assert_eq!(cabinet.motion.last(), Some(&[0.; 2]));
        }
    }
}
