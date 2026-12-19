//! A stand-in for `KilohertzDofBridge` on Windows, compiled by the tests
//! (`fake_dof_bridge::build`). It is a real executable, so the launcher's
//! Windows process path (`CreateProcessW` with `CREATE_NO_WINDOW`, a stdin
//! pipe, `TerminateProcess` on kill) is exercised exactly as with the real
//! bridge.
//!
//! What it does is read from a plan file next to it (`<exe>` with the
//! extension `plan`), one command per line, run in order:
//!
//! - `write-args <path>`: every argument on its own line, written to `<path>`
//!   through a temporary file and a rename (it appears complete or not at all);
//! - `append-args-line <path>`: the arguments joined by spaces, one line
//!   appended to `<path>`;
//! - `copy-map <path>`: copies the file after `--map` to `<path>`;
//! - `touch <path>`: creates `<path>` (empty);
//! - `stderr <text>`: writes `<text>` and a newline to stderr;
//! - `wait-eof`: reads stdin until it is closed;
//! - `sleep <seconds>`: sleeps (ignores stdin: a bridge that never stops);
//! - `exit <code>`: exits with `<code>`;
//! - `if-mode <mode> <command>`: runs `<command>` only if the argument after
//!   `--spec-mode` is `<mode>` (default `eof`).
//!
//! In paths `{map}` is the argument after `--map`, `{spec-out}` the argument
//! after `--spec-out` and `{dir}` the directory of this executable. Without an
//! `exit` the program exits 0 after the last command.

use std::io::{Read, Write};
use std::path::PathBuf;

fn after(args: &[String], flag: &str) -> Option<String> {
    args.iter()
        .position(|a| a == flag)
        .and_then(|i| args.get(i + 1))
        .cloned()
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let exe = std::env::current_exe().expect("own path");
    let dir = exe.parent().expect("own dir").to_path_buf();
    let plan = std::fs::read_to_string(exe.with_extension("plan")).expect("plan file");
    let map = after(&args, "--map").unwrap_or_default();
    let spec_out = after(&args, "--spec-out").unwrap_or_default();
    let mode = after(&args, "--spec-mode").unwrap_or_else(|| "eof".to_owned());
    let subst = |s: &str| -> PathBuf {
        PathBuf::from(
            s.replace("{map}", &map)
                .replace("{spec-out}", &spec_out)
                .replace("{dir}", &dir.to_string_lossy()),
        )
    };
    for line in plan.lines() {
        let mut line = line.trim_end_matches('\r');
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("if-mode ") {
            let (want, command) = rest.split_once(' ').expect("if-mode <mode> <command>");
            if want != mode {
                continue;
            }
            line = command;
        }
        let (command, arg) = line.split_once(' ').unwrap_or((line, ""));
        match command {
            "write-args" => {
                let path = subst(arg);
                let mut tmp = path.clone().into_os_string();
                tmp.push(".tmp");
                let text: String = args.iter().map(|a| format!("{a}\n")).collect();
                std::fs::write(&tmp, text).expect("write args");
                std::fs::rename(&tmp, &path).expect("publish args");
            }
            "append-args-line" => {
                let mut f = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(subst(arg))
                    .expect("open args log");
                writeln!(f, "{}", args.join(" ")).expect("append args");
            }
            "copy-map" => {
                std::fs::copy(&map, subst(arg)).expect("copy map");
            }
            "touch" => {
                std::fs::write(subst(arg), b"").expect("touch");
            }
            "stderr" => {
                let mut e = std::io::stderr();
                e.write_all(format!("{arg}\n").as_bytes()).expect("stderr");
                e.flush().expect("flush stderr");
            }
            "wait-eof" => {
                let mut sink = [0u8; 4096];
                let mut stdin = std::io::stdin();
                while matches!(stdin.read(&mut sink), Ok(n) if n > 0) {}
            }
            "sleep" => {
                let secs: u64 = arg.parse().expect("sleep seconds");
                std::thread::sleep(std::time::Duration::from_secs(secs));
            }
            "exit" => std::process::exit(arg.parse().expect("exit code")),
            other => panic!("unknown plan command {other:?}"),
        }
    }
}
