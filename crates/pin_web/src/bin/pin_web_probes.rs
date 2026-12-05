//! `pin_web_probes <lua_corpus|audit_probes|budget_edge|wasm_corpus>`
//! prints the corpus lines of `pin_web::headless` natively, and
//! `pin_web_probes zip_check <file>...` prints `<file name> <line>` per
//! file (`pin_web::loader::zip_check` on the file's bytes; a file over the
//! 32 MiB web limit is refused from its size, before it is read): the
//! native side of the Node probes check (REQ-WEB-005, REQ-WEB-006,
//! REQ-WEB-007). Exit 1 with the error on stderr on failure.
#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
fn run(args: &[String]) -> Result<String, String> {
    use pin_web::headless;
    match args {
        [c] if c == "lua_corpus" => Ok(headless::corpus::lua_corpus()),
        [c] if c == "audit_probes" => Ok(headless::corpus::audit_probes()),
        [c] if c == "budget_edge" => Ok(headless::corpus::budget_edge()),
        [c] if c == "wasm_corpus" => Ok(headless::wasm_corpus::wasm_corpus()),
        [c, files @ ..] if c == "zip_check" => {
            let mut out = String::new();
            for f in files {
                let p = std::path::Path::new(f);
                let name = p.file_name().map_or(f.clone(), |n| n.to_string_lossy().into_owned());
                let size = std::fs::metadata(p).map_err(|e| format!("{f}: {e}"))?.len();
                let line = match pin_web::check_file_size(size) {
                    Err(e) => format!("ERR {e}"),
                    Ok(()) => {
                        let bytes = std::fs::read(p).map_err(|e| format!("{f}: {e}"))?;
                        pin_web::loader::zip_check(&bytes)
                    }
                };
                out.push_str(&format!("{name} {line}\n"));
            }
            Ok(out)
        }
        _ => Err("usage: pin_web_probes <lua_corpus|audit_probes|budget_edge|wasm_corpus> | zip_check <file>...".into()),
    }
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    use std::io::Write as _;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let r = std::thread::Builder::new()
        .stack_size(64 << 20)
        .spawn(move || run(&args))
        .map_err(|e| e.to_string())
        .and_then(|h| h.join().map_err(|_| "the probe thread panicked".to_owned()))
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
