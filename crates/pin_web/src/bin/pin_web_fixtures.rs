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
        _ => Err("usage: pin_web_fixtures <out_dir> | --regenerate <dir>".into()),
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
