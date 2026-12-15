//! Run a second of simulated time against a folder or .pinbundle.
use pin_engine::{FrameStateSnapshot, SimConfig, SimStep, load_checked, validate_table};
use std::path::Path;

fn main() -> Result<(), String> {
    let bundle = std::env::args_os().nth(1).ok_or("expected a bundle path")?;
    let checked = validate_table(Path::new(&bundle))?;
    for warning in &checked.warnings {
        eprintln!("{warning}");
    }
    std::thread::Builder::new()
        .stack_size(pin_engine::SIM_THREAD_STACK_BYTES)
        .spawn(move || {
            let mut game = load_checked(&checked, SimConfig::default())?;
            let mut frame = FrameStateSnapshot::default();
            for tick in 1..=1000 {
                // Supply the input events due this tick in arrival order.
                game.step_1ms(tick, &[], &mut frame);
                // Consume sound, display and haptic events here.
            }
            Ok((frame.tick, frame.ball_count))
        })
        .map_err(|e| e.to_string())?
        .join()
        .map_err(|_| "simulation thread panicked")?
        .map(|(tick, balls)| println!("tick={tick} balls={balls}"))
}
