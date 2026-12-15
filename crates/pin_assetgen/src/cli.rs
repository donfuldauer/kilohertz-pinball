//! The `pin_assetgen` command line:
//!
//! ```text
//! pin_assetgen --title <t> [--palette <hex,...>] [--seed <n>] --out <dir>
//!              [--layout <layout.toml> --table <table.toml> [--print-density high]]
//! ```
//!
//! `--palette` takes comma-separated `#rrggbb` (or `rrggbb`) colours; it
//! defaults to empty (the kit's default palette). `--seed` is a decimal or
//! `0x` hexadecimal `u64`, default 0. Every option also accepts `--opt=value`.
//!
//! `--layout` and `--table` go together: the playfield art is then drawn
//! from that layout and table ([`crate::generate_kit_for_layout`]); each file
//! is read up to [`MAX_INPUT_BYTES`]. The title, palette and seed still come
//! from the flags above.

use std::path::{Path, PathBuf};

use crate::{KitManifest, TableMeta, generate_kit, generate_kit_for_layout};
use pin_core::schema::LayoutManifest;
use pin_core::schema::table::TableManifest;

/// Usage text.
pub const USAGE: &str = "usage: pin_assetgen --title <t> [--palette <hex,...>] [--seed <n>] \
     --out <dir> [--layout <layout.toml> --table <table.toml> [--print-density high]]";

/// Largest `--layout` / `--table` file read, bytes (4 MiB).
pub const MAX_INPUT_BYTES: u64 = 4 << 20;

/// Parsed command line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Args {
    /// Table metadata.
    pub meta: TableMeta,
    /// Bundle directory to write into.
    pub out: PathBuf,
    /// `--layout` and `--table`: the table the playfield art is drawn from.
    pub layout: Option<(PathBuf, PathBuf)>,
    /// Supersample the illustrated playfield only.
    pub high: bool,
}

/// Parses `#rrggbb` / `rrggbb`.
pub fn parse_color(s: &str) -> Result<[u8; 3], String> {
    let hex = s.trim();
    let hex = hex.strip_prefix('#').unwrap_or(hex);
    if hex.len() != 6 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("invalid colour {s:?} (expected #rrggbb)"));
    }
    let byte = |i: usize| u8::from_str_radix(&hex[i..i + 2], 16).map_err(|e| e.to_string());
    Ok([byte(0)?, byte(2)?, byte(4)?])
}

/// Parses a comma-separated palette; an empty string is an empty palette.
pub fn parse_palette(s: &str) -> Result<Vec<[u8; 3]>, String> {
    if s.trim().is_empty() {
        return Ok(Vec::new());
    }
    s.split(',').map(parse_color).collect()
}

/// Parses a decimal or `0x` hexadecimal `u64`.
pub fn parse_seed(s: &str) -> Result<u64, String> {
    let t = s.trim();
    let r = match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(h) => u64::from_str_radix(h, 16),
        None => t.parse::<u64>(),
    };
    r.map_err(|e| format!("invalid seed {s:?}: {e}"))
}

/// Parses the arguments (without the program name). `Err` carries a message
/// for the user; `--help` returns `Err(USAGE)`.
pub fn parse_args<I: IntoIterator<Item = String>>(args: I) -> Result<Args, String> {
    let mut title = None;
    let mut palette = Vec::new();
    let mut seed = 0;
    let mut out = None;
    let mut layout = None;
    let mut table = None;
    let mut high = false;
    let mut it = args.into_iter();
    while let Some(arg) = it.next() {
        if arg == "--help" || arg == "-h" {
            return Err(USAGE.into());
        }
        let (key, inline) = match arg.split_once('=') {
            Some((k, v)) if k.starts_with("--") => (k.to_owned(), Some(v.to_owned())),
            _ => (arg.clone(), None),
        };
        let mut value = || {
            inline
                .clone()
                .or_else(|| it.next())
                .ok_or_else(|| format!("{key} needs a value\n{USAGE}"))
        };
        match key.as_str() {
            "--title" => title = Some(value()?),
            "--palette" => palette = parse_palette(&value()?)?,
            "--seed" => seed = parse_seed(&value()?)?,
            "--out" => out = Some(PathBuf::from(value()?)),
            "--layout" => layout = Some(PathBuf::from(value()?)),
            "--table" => table = Some(PathBuf::from(value()?)),
            "--print-density" => {
                high = match value()?.as_str() {
                    "high" => true,
                    "standard" => false,
                    _ => return Err("expected --print-density high or standard".into()),
                }
            }
            _ => return Err(format!("unknown argument {arg:?}\n{USAGE}")),
        }
    }
    let title = title.ok_or_else(|| format!("--title is required\n{USAGE}"))?;
    let out = out.ok_or_else(|| format!("--out is required\n{USAGE}"))?;
    let layout = match (layout, table) {
        (Some(l), Some(t)) => Some((l, t)),
        (None, None) => None,
        _ => {
            return Err(format!(
                "--layout and --table must be given together\n{USAGE}"
            ));
        }
    };
    if high && layout.is_none() {
        return Err("--print-density high requires --layout and --table".into());
    }
    Ok(Args {
        high,
        meta: TableMeta {
            title,
            palette,
            seed,
        },
        out,
        layout,
    })
}

/// Reads `path` as UTF-8 text of at most [`MAX_INPUT_BYTES`]; errors name
/// the file.
fn read_text(path: &Path) -> Result<String, String> {
    use std::io::Read as _;
    let f = std::fs::File::open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut bytes = Vec::new();
    f.take(MAX_INPUT_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| format!("{}: {e}", path.display()))?;
    if bytes.len() as u64 > MAX_INPUT_BYTES {
        return Err(format!(
            "{}: larger than the {MAX_INPUT_BYTES} bytes read",
            path.display()
        ));
    }
    String::from_utf8(bytes).map_err(|e| format!("{}: not valid UTF-8 text: {e}", path.display()))
}

/// Reads and parses `--layout` and `--table`.
fn read_layout(layout: &Path, table: &Path) -> Result<(LayoutManifest, TableManifest), String> {
    let l = LayoutManifest::from_toml_str(&read_text(layout)?)
        .map_err(|e| format!("{}: {e}", layout.display()))?;
    let t = TableManifest::from_toml_str(&read_text(table)?)
        .map_err(|e| format!("{}: {e}", table.display()))?;
    Ok((l, t))
}

/// Parses the arguments and generates the kit (with `--layout` / `--table`,
/// through [`generate_kit_for_layout`]).
pub fn run<I: IntoIterator<Item = String>>(args: I) -> Result<KitManifest, String> {
    run_status(args).map_err(|(_, m)| m)
}

/// [`run`] with the process exit code of a failure: 2 for bad arguments
/// (and `--help`, whose message is [`USAGE`]), 1 when an input cannot be
/// read or parsed or the kit cannot be written.
pub fn run_status<I: IntoIterator<Item = String>>(args: I) -> Result<KitManifest, (i32, String)> {
    let a = parse_args(args).map_err(|m| (2, m))?;
    let written = match &a.layout {
        None => generate_kit(&a.meta, &a.out),
        Some((l, t)) => {
            let (layout, table) = read_layout(l, t).map_err(|m| (1, m))?;
            let write = if a.high {
                crate::generate_kit_for_layout_hd
            } else {
                generate_kit_for_layout
            };
            write(&a.meta, &layout, &table, &a.out)
        }
    };
    written.map_err(|e| (1, format!("{}: {e}", a.out.display())))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn print_density_is_optional_and_requires_the_layout_pair() {
        let args = v(&["--title", "T", "--out", "out"]);
        assert!(!parse_args(args.clone()).unwrap().high);
        let mut hd = args;
        hd.push("--print-density=high".into());
        assert!(parse_args(hd.clone()).is_err());
        hd.extend(v(&["--layout", "l", "--table", "t"]));
        assert!(parse_args(hd.clone()).unwrap().high);
        hd[4] = "--print-density=ultra".into();
        assert!(parse_args(hd).is_err());
    }

    #[test]
    fn parses_full_command_line() {
        let a = parse_args(v(&[
            "--title",
            "Apex Circuit",
            "--palette",
            "#0b1d3a,f2a900, #E63946",
            "--seed=0x10",
            "--out",
            "/tmp/x",
        ]))
        .unwrap();
        assert_eq!(a.meta.title, "Apex Circuit");
        assert_eq!(
            a.meta.palette,
            vec![[0x0b, 0x1d, 0x3a], [0xf2, 0xa9, 0], [0xe6, 0x39, 0x46]]
        );
        assert_eq!(a.meta.seed, 16);
        assert_eq!(a.out, PathBuf::from("/tmp/x"));
    }

    #[test]
    fn errors() {
        assert!(
            parse_args(v(&["--out", "x"]))
                .unwrap_err()
                .contains("--title")
        );
        assert!(
            parse_args(v(&["--title", "t"]))
                .unwrap_err()
                .contains("--out")
        );
        assert!(
            parse_args(v(&["--title"]))
                .unwrap_err()
                .contains("needs a value")
        );
        assert!(parse_args(v(&["--bogus"])).unwrap_err().contains("unknown"));
        assert_eq!(parse_args(v(&["--help"])).unwrap_err(), USAGE);
        assert!(parse_args(v(&["--title", "t", "--seed", "-1", "--out", "x"])).is_err());
        assert!(parse_palette("#12345").is_err());
        assert!(parse_palette("#12345g").is_err());
        assert!(parse_palette("#1234567").is_err());
        assert!(parse_palette("é12345").is_err());
        assert!(parse_palette(" ").unwrap().is_empty());
        assert_eq!(parse_seed("18446744073709551615").unwrap(), u64::MAX);
        assert!(parse_seed("18446744073709551616").is_err());
        assert!(run(v(&["--title"])).is_err());
    }

    fn scratch(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("pin_assetgen_cli_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn apex(f: &str) -> String {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../tables/apex_circuit")
            .join(f)
            .to_string_lossy()
            .into_owned()
    }

    /// #109 KP-028: `--layout` with `--table` is `generate_kit_for_layout`;
    /// either one alone is a usage error (exit 2); unreadable, oversized or
    /// unparsable inputs fail with exit 1.
    #[test]
    fn layout_flags() {
        let (l, t) = (apex("layout.toml"), apex("table.toml"));
        let out = scratch("out");
        let o = out.to_string_lossy().into_owned();
        let args = |extra: &[&str]| {
            let mut a = v(&[
                "--title",
                "Apex Circuit",
                "--palette",
                "#0b132b,#1c2541",
                "--out",
                &o,
            ]);
            a.extend(v(extra));
            a
        };
        let a = parse_args(args(&["--layout", &l, "--table", &t])).unwrap();
        assert_eq!(a.layout, Some((PathBuf::from(&l), PathBuf::from(&t))));
        assert_eq!(parse_args(args(&[])).unwrap().layout, None);
        let m = run(args(&["--layout", &l, "--table", &t])).unwrap();
        let direct_dir = scratch("direct");
        let (layout, table) = read_layout(Path::new(&l), Path::new(&t)).unwrap();
        let direct = generate_kit_for_layout(&a.meta, &layout, &table, &direct_dir).unwrap();
        assert_eq!(m, direct);
        assert_eq!(
            std::fs::read(out.join("art/playfield.png")).unwrap(),
            std::fs::read(direct_dir.join("art/playfield.png")).unwrap()
        );
        for one in [&["--layout", l.as_str()][..], &["--table", t.as_str()]] {
            let e = run_status(args(one)).unwrap_err();
            assert_eq!(e.0, 2, "{one:?}");
            assert!(e.1.contains("together"), "{}", e.1);
        }
        let bad = out.join("bad.toml");
        std::fs::write(&bad, "schema_version = 1\n[playfield]\nwidth = \"x\"\n").unwrap();
        let b = bad.to_string_lossy().into_owned();
        let e = run_status(args(&["--layout", &b, "--table", &t])).unwrap_err();
        assert_eq!(e.0, 1);
        assert!(e.1.contains("bad.toml"), "{}", e.1);
        let e = run_status(args(&["--layout", &l, "--table", &b])).unwrap_err();
        assert_eq!(e.0, 1);
        let e = run_status(args(&["--layout", "/nonexistent/l.toml", "--table", &t])).unwrap_err();
        assert_eq!(e.0, 1);
        let big = out.join("big.toml");
        std::fs::write(&big, vec![b'#'; MAX_INPUT_BYTES as usize + 1]).unwrap();
        let g = big.to_string_lossy().into_owned();
        let e = run_status(args(&["--layout", &g, "--table", &t])).unwrap_err();
        assert!(e.1.contains("larger than"), "{}", e.1);
        let nonutf = out.join("nonutf.toml");
        std::fs::write(&nonutf, [0xff, 0xfe]).unwrap();
        let n = nonutf.to_string_lossy().into_owned();
        let e = run_status(args(&["--layout", &n, "--table", &t])).unwrap_err();
        assert!(e.1.contains("UTF-8"), "{}", e.1);
        // An unwritable output is exit 1 too: a path below a regular file cannot be
        // created on any OS.
        let unwritable = bad.join("sub").to_string_lossy().into_owned();
        let e = run_status(v(&["--title", "t", "--out", &unwritable])).unwrap_err();
        assert_eq!(e.0, 1);
        std::fs::remove_dir_all(out).unwrap();
        std::fs::remove_dir_all(direct_dir).unwrap();
    }
}
