//! Native digital impulses use executed simulation ticks, independent of
//! SDL pump stalls. Only the effective axis edges reach SimStep and replays.
use super::INPUT_BUFFER_CAPACITY;
use arrayvec::ArrayVec;
use pin_core::spsc::SpscConsumer;
use pin_core::{CabinetAxis, InputEvent, InputEventKind, TICK_NS};
use pin_input::{DIGITAL_NUDGE_MS, DIGITAL_NUDGE_STRENGTH, DigitalNudge, NudgeDirection};

const AXES: [CabinetAxis; 2] = [CabinetAxis::NudgeX, CabinetAxis::NudgeY];

/// The consumer of the event forwarder's origin tags. Each axis can
/// independently be taken over by an analog source or a menu reset.
pub struct TimedNudges {
    tags: SpscConsumer<Option<NudgeDirection>>,
    pulses: [DigitalNudge; 2],
    previous: [f32; 2],
    pending: ArrayVec<(usize, usize, Option<NudgeDirection>), INPUT_BUFFER_CAPACITY>,
}
impl TimedNudges {
    pub(crate) fn new(tags: SpscConsumer<Option<NudgeDirection>>) -> Self {
        Self {
            tags,
            pulses: std::array::from_fn(|_| {
                DigitalNudge::new(DIGITAL_NUDGE_STRENGTH, DIGITAL_NUDGE_MS)
            }),
            previous: [0.; 2],
            pending: ArrayVec::new(),
        }
    }
    pub(super) fn queue(&mut self, index: usize, ev: InputEvent) {
        let press = self.tags.pop().flatten();
        if let InputEventKind::Axis { axis, .. } = ev.kind
            && let Some(i) = AXES.iter().position(|&a| a == axis)
        {
            // At most one entry per event in the bounded tick buffer.
            self.pending.push((index, i, press));
        }
    }

    pub(super) fn apply(&mut self, tick: u64, inputs: &mut [InputEvent]) {
        // Mirror InputIngest's stable timestamp order for mixed SDL
        // devices, without moving the original events or their stamps.
        self.pending
            .sort_unstable_by_key(|&(index, _, _)| (inputs[index].timestamp_ns, index));
        for (index, i, press) in self.pending.drain(..) {
            let InputEventKind::Axis { value, .. } = &mut inputs[index].kind else {
                continue;
            };
            if let Some(dir) = press {
                self.pulses[i].press(dir, tick);
                *value = self.pulses[i].sample(tick)[i];
                self.previous[i] = *value;
            } else if !value.is_nan() {
                self.pulses[i].clear();
                self.previous[i] = 0.;
            }
        }
    }
    // At most two edges at the start of an empty batch. Leave the rest of
    // a saturated FIFO for the next tick just as for any other full batch.
    pub(super) fn expire(
        &mut self,
        tick: u64,
        out: &mut ArrayVec<InputEvent, INPUT_BUFFER_CAPACITY>,
    ) {
        for (i, axis) in AXES.into_iter().enumerate() {
            let value = self.pulses[i].sample(tick)[i];
            if value != self.previous[i] {
                self.previous[i] = value;
                out.push(InputEvent::axis(
                    (tick - 1).saturating_mul(TICK_NS),
                    axis,
                    value,
                ));
            }
        }
    }
}
