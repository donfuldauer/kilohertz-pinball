//! `pin_web_fixtures <out_dir>`: writes the Node parity check's inputs
//! (`pin_web::fixtures::write_node_fixtures`): the table bundle zips, the
//! recordings (the committed fixtures, the CI fixture's and the generated
//! soak) and `cases.txt`.
//!
//! `pin_web_fixtures --regenerate <dir>`: writes the nine fixture
//! recordings (`<table>_<bot60|pat60|mb8>.khzrec`) as the generators make
//! them, for `tests/fixtures/recordings/` (the tests check that the
//! committed files equal this output).
#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
fn run(args: &[String]) -> Result<String, String> {
    use pin_web::fixtures;
    match args {
        // REQ-TBL-004 / REQ-WEB-002. Record the release archive itself, using
        // cabinet input only (Start at 20 ms, Launch at 2 s, then flippers).
        [flag, bundle, output] if matches!(flag.as_str(),"--record-release" | "--record-dive") => {
            let bytes = std::fs::read(bundle).map_err(|e| format!("{bundle}: {e}"))?;
            let rec=if flag=="--record-dive" {dive(bytes)?}else{
                let hash = fixtures::table_hash(&bytes)?;
                fixtures::pattern_recording(fixtures::BOT_SEED, hash, 5000, true)
            };
            std::fs::write(output, rec.to_bytes()).map_err(|e| format!("{output}: {e}"))?;
            Ok(format!("Recorded {bundle} in {output}"))
        }
        [flag, dir] if flag == "--regenerate" => {
            let dir = std::path::Path::new(dir);
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
            let mut n = 0;
            for t in fixtures::Table::ALL {
                let b = fixtures::build_table(t)?;
                for (name, bytes, _) in fixtures::table_recordings(&b)? {
                    let p = dir.join(format!("{name}.khzrec"));
                    std::fs::write(&p, bytes).map_err(|e| format!("{}: {e}", p.display()))?;
                    n += 1;
                }
                let _ = std::fs::remove_dir_all(&b.dir);
            }
            Ok(format!("{n} recordings in {}", dir.display()))
        }
        [dir] => {
            let cases = fixtures::write_node_fixtures(std::path::Path::new(dir))?;
            Ok(format!("{} cases in {dir}", cases.len()))
        }
        _ => Err("usage: pin_web_fixtures <out_dir> | --regenerate <dir> | --record-release/--record-dive <bundle> <file>".into()),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || run(&args))
        .map_err(|e| e.to_string())
        .and_then(|h| {
            h.join()
                .map_err(|_| "the fixture thread panicked".to_owned())
        })
        .and_then(|r| r);
    match r {
        Ok(m) => println!("{m}"),
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

/// The binary is native only; on wasm32 it does nothing.
#[cfg(target_arch = "wasm32")]
fn main() {}

// REQ-TBL-005. Confirm that real switch input sends the only ball below
// the main field, scores, closes the lift switch and returns to the top.
// Run on the packaged bytes, so the browser digest also covers the motors.
#[cfg(not(target_arch = "wasm32"))]
fn dive(bytes: Vec<u8>) -> Result<pin_sim::replay::Recording, String> {
    use pin_core::input::{CabinetInput, InputEvent};
    use pin_core::sim::{SimStep, TICK_NS};
    let mut engine = pin_web::loader::load_bundle_with(
        bytes,
        pin_sim::SimConfig {
            seed: 1,
            ..Default::default()
        },
    )
    .map_err(|e| e.to_string())?;
    let sim = engine.sim_mut();
    let mut rec = pin_sim::replay::Recording::new(1, sim.table_hash());
    rec.ticks = 10000;
    let lower_shot = 3940;
    let buttons = [
        (1, CabinetInput::Start),
        (500, CabinetInput::Launch),
        (650, CabinetInput::Action),
        (2508, CabinetInput::RightFlipper),
        (lower_shot, CabinetInput::RightFlipper),
    ];
    let mut frame = pin_core::FrameStateSnapshot::default();
    let mut entry = None;
    let mut lower_hit = None;
    let mut cup = None;
    let mut exit = None;
    for t in 1..=rec.ticks {
        let input = buttons.iter().find_map(|&(start, key)| {
            (t == start || t == start + 65)
                .then(|| InputEvent::button((t - 1) * TICK_NS, key, t == start))
        });
        if let Some(event) = input {
            rec.events.push((t, event));
        }
        sim.step_1ms(t, input.as_slice(), &mut frame);
        if let [ball] = frame.balls() {
            if ball.layer != 0 && ball.position_m[2] < 0.0 {
                entry.get_or_insert(t);
                // The second right press returns the ball towards the lower
                // objectives. Confirm contact before crediting the replay.
                if (lower_shot + 1..lower_shot + 100).contains(&t) && ball.velocity_m_s[1] < -2.0 {
                    lower_hit.get_or_insert(t);
                }
                if sim.switch_closed("cup") == Some(true) {
                    cup.get_or_insert(t);
                }
            }
            if cup.is_some()
                && ball.layer == 0
                && ball.position_m[2] > 0.013
                && ball.velocity_m_s[2] > 0.
            {
                exit.get_or_insert(t);
            }
        }
    }
    let score = sim.score(0).unwrap_or(0);
    let summary = format!(
        "entry {entry:?} lower shot {lower_hit:?} cup {cup:?} return {exit:?} score {score}"
    );
    if !matches!((entry, lower_hit, cup, exit),
            (Some(start), Some(hit), Some(capture), Some(end))
            if start < hit && hit < capture && end >= capture + 399)
        || score < 5000
        || sim.script_fault_count() != 0
    {
        return Err(format!(
            "Missing a clean powered lower-deck return: {summary}"
        ));
    }
    println!("{summary}");
    Ok(rec)
}
