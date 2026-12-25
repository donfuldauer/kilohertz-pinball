//! Opt-in evaluation harness (#648, KP-268). Run it with
//! `tools/pinball_eval/run.py`, whose README defines every metric. It never
//! runs in a normal or broad ignored test run.

#[path = "../apex_support/mod.rs"]
mod apex_support;
mod contact;
mod json;
mod render;
mod scenarios;
mod session;
#[path = "../sky_deck_support/mod.rs"]
mod sky_deck_support;
mod stats;
mod tables;
#[allow(dead_code)]
#[path = "../windows_gpu/timing.rs"]
mod timing;

use json::{Json, obj};
use scenarios::{NAMES, run_one};
use std::{env, fs, path::PathBuf, thread, time::Instant};
use tables::Table;

pub const SEED: u64 = pin_sim::DEFAULT_SEED;
/// Changes with any change of the written record or of a metric's meaning.
const SCHEMA: u32 = 1;
const NAME: &str = "pinball_eval";

// The gate of `windows_gpu`: only `--ignored --exact pinball_eval` selects
// it. A runner that passes exactly that to every ignored test still does
// nothing without the driver's PIN_EVAL_DIR.
fn main() {
    let mut opts = pin_testmain::parse_args(env::args().skip(1));
    let selected = opts.ignored && opts.exact && opts.filters == [NAME];
    opts.ignored = false;
    if opts.list {
        print!("{}", pin_testmain::render_list(&opts, NAME));
        return;
    }
    if opts.help || pin_testmain::plan(&opts, NAME) != pin_testmain::Plan::Run || !selected {
        return;
    }
    let Some(dir) = env::var_os("PIN_EVAL_DIR") else {
        eprintln!("{NAME}: nothing done, use tools/pinball_eval/run.py");
        return;
    };
    sky_deck_support::on_big_stack(move || evaluate(&PathBuf::from(dir)));
}

fn evaluate(dir: &std::path::Path) {
    json::self_check();
    stats::self_check();
    tables::self_check();
    render::self_check();
    let write = |name: &str, j: Json| fs::write(dir.join(name), j.text()).unwrap();
    let gpu = render::Gpu::open();
    write(
        "device.json",
        obj! { "schema" => SCHEMA, "seed" => SEED, "device" => gpu.json() },
    );
    let clock = Instant::now();
    let tables = Table::all();
    eprintln!("tables ready after {:.1?}", clock.elapsed());

    // Two independent loads and runs of each scenario, each on its own
    // thread. The simulation is single-threaded and reads no clock.
    let results = thread::scope(|scope| {
        let mut jobs = Vec::new();
        for table in &tables {
            for name in NAMES {
                let job = |full| {
                    thread::Builder::new()
                        .stack_size(8 << 20)
                        .spawn_scoped(scope, move || run_one(table, name, full))
                        .unwrap()
                };
                jobs.push((job(true), job(false)));
            }
        }
        let join = |j: thread::ScopedJoinHandle<'_, _>| {
            j.join().unwrap_or_else(|e| std::panic::resume_unwind(e))
        };
        jobs.into_iter()
            .map(|(a, b)| (join(a), join(b)))
            .collect::<Vec<_>>()
    });
    let mut physics = Vec::new();
    let mut clips = Vec::new();
    for ((mut scenario, first), (repeat, second)) in results {
        assert_eq!(first.len(), second.len());
        let differ: Vec<_> = first
            .iter()
            .zip(&second)
            .filter(|(a, b)| a != b)
            .map(|(a, _)| a.0.clone())
            .collect();
        let Json::Obj(fields) = &mut scenario.json else {
            unreachable!()
        };
        let Json::Obj(other) = repeat.json else {
            unreachable!()
        };
        let hash = other.into_iter().find(|(k, _)| k == "replay_hash");
        fields.push(("replay_hash_second_run".into(), hash.unwrap().1));
        fields.push(("trials_with_different_hashes".into(), differ.into()));
        if scenario.name == "multiball_stress" {
            clips.push(scenario.frames);
        }
        physics.push(scenario.json);
    }
    write("physics.json", Json::Arr(physics));
    eprintln!("physics done after {:.1?}", clock.elapsed());

    let mut views = Vec::new();
    for (table, clip) in tables.iter().zip(&clips) {
        views.push(render::images(&gpu, table, clip, &dir.join("images")));
    }
    write("images.json", Json::Arr(views));
    eprintln!("images done after {:.1?}", clock.elapsed());
    let mut timed = Vec::new();
    for (table, clip) in tables.iter().zip(&clips) {
        timed.push(render::timings(&gpu, table, clip));
    }
    write("render.json", Json::Arr(timed));
    eprintln!("all done after {:.1?}", clock.elapsed());
}
