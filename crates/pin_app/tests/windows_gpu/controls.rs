//! Same button edges as scripts/browser_gpu/stats.mjs.
use pin_core::{CabinetInput, InputEvent, TICK_NS};

const PERIOD: u64 = 328;

pub fn inputs(t: u64, out: &mut Vec<InputEvent>) {
    out.clear();
    let mut push = |button, down| out.push(InputEvent::button(t * TICK_NS, button, down));
    if t == 10 || t == 40 {
        push(CabinetInput::Start, t == 10);
    }
    if matches!(t % 2500, 1600 | 1630) {
        push(CabinetInput::Launch, t % 2500 == 1600);
    }
    for (i, button) in [
        CabinetInput::LeftFlipper,
        CabinetInput::RightFlipper,
        CabinetInput::LeftUpper,
        CabinetInput::RightUpper,
        CabinetInput::Action,
    ]
    .into_iter()
    .enumerate()
    {
        let on = (i as u64 + 1) * 39;
        if t % PERIOD == on || t % PERIOD == on + 38 {
            push(button, t % PERIOD == on);
        }
    }
}
