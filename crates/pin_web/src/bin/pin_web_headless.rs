//! `pin_web_headless <bundle.zip> <recording> <game|input>`: the native
//! side of the web parity check (REQ-WEB-002). Prints
//! `pin_web::format_digests` of `pin_web::replay` to stdout; on failure
//! prints the error text to stderr and exits 1. The simulation runs on a
//! thread with a 64 MiB stack (Lua and wasmi rules).
#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
fn run(args: &[String]) -> Result<String, String> {
    use pin_web::RecordingKind;
    let [bundle, recording, kind] = args else {
        return Err("usage: pin_web_headless <bundle.zip> <recording> <game|input>".into());
    };
    let kind = match kind.as_str() {
        "game" => RecordingKind::Game,
        "input" => RecordingKind::Input,
        other => return Err(format!("unknown recording kind {other:?} (game or input)")),
    };
    // The web limit applies before reading the whole file (REQ-WEB-007).
    let size = std::fs::metadata(bundle)
        .map_err(|e| format!("{bundle}: {e}"))?
        .len();
    pin_web::check_file_size(size).map_err(|e| e.to_string())?;
    let bundle = std::fs::read(bundle).map_err(|e| format!("{bundle}: {e}"))?;
    let recording = std::fs::read(recording).map_err(|e| format!("{recording}: {e}"))?;
    let d = pin_web::replay(&bundle, &recording, kind).map_err(|e| e.to_string())?;
    Ok(pin_web::format_digests(&d))
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use std::io::Write as _;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || run(&args))
        .map_err(|e| e.to_string())
        .and_then(|h| {
            h.join()
                .map_err(|_| "the replay thread panicked".to_owned())
        })
        .and_then(|r| r);
    match r {
        Ok(text) => {
            let mut out = std::io::stdout().lock();
            if out
                .write_all(text.as_bytes())
                .and_then(|()| out.flush())
                .is_err()
            {
                std::process::exit(1);
            }
        }
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(1);
        }
    }
}

/// The binary is native only; on wasm32 it does nothing.
#[cfg(target_arch = "wasm32")]
fn main() {}
