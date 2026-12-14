//! `pin_tablegen validate <bundle>`: loads a bundle and runs the clearance
//! validator and the parts kit's visual rules (`crate::parts`). Every visual
//! rule fails the bundle, the REQ-VIS-006 pass-through rule included (a
//! ramp, wireform or deck that does not clear a drawn layer-0 wall it passes
//! over by one ball diameter; DECISIONS.md "#279 — `pin_tablegen validate`
//! enforces REQ-VIS-006").

use super::{ClearanceReport, validate_bundle};
use crate::layout::CliError;
use crate::parts::VisualReport;
use pin_assets::{AssetError, Vfs};
use std::path::Path;

/// Usage text of the `validate` subcommand.
pub const VALIDATE_USAGE: &str = "usage: pin_tablegen validate <bundle_dir_or_.pinbundle>";

/// Runs `pin_tablegen validate` with `args` (the arguments after
/// `validate`). On success (the bundle loads, every declared ball fits and
/// every covered collider is drawn where it is, `crate::parts`) returns a
/// summary line followed by one `warning: ...` line per clearance warning.
/// Every visual rule of `crate::parts` is enforced: an undrawn collider, a
/// collider/visual mismatch or a drawn pass-through (REQ-VIS-006: a ramp,
/// wireform or deck below wall top + one ball diameter over a layer-0 wall)
/// fails the bundle.
///
/// # Errors
/// [`CliError::Usage`] (exit code 2) for bad arguments;
/// [`CliError::Failed`] (exit code 1) listing every load error, clearance
/// error or visual error (merged, sorted by file and path), one
/// `file: path: message` per line; a pass-through error names the ramp,
/// wireform or deck and the wall.
pub fn run_validate_cli(args: &[String]) -> Result<String, CliError> {
    let (mut out, warnings) = validate_cli_output(args)?;
    for w in warnings {
        out.push_str("\nwarning: ");
        out.push_str(&w);
    }
    Ok(out)
}

/// As [`run_validate_cli`], with the summary line and the warnings
/// (`file: path: message`, without a prefix) apart: the binary prints the
/// summary on stdout and each warning, prefixed `warning: `, on stderr.
///
/// # Errors
/// As [`run_validate_cli`].
pub fn validate_cli_output(args: &[String]) -> Result<(String, Vec<String>), CliError> {
    let mut bundle = None;
    for a in args {
        match a.as_str() {
            "-h" | "--help" => return Err(usage("help requested")),
            s if s.starts_with('-') && s.len() > 1 => {
                return Err(usage(&format!("unknown option {s:?}")));
            }
            _ => {
                if bundle.replace(a).is_some() {
                    return Err(usage(&format!("unexpected argument {a:?}")));
                }
            }
        }
    }
    let bundle = bundle.ok_or_else(|| usage("missing <bundle>"))?;
    let path = Path::new(bundle);
    let fail = |e: AssetError| match e {
        AssetError::Invalid(list) => CliError::Failed(
            list.iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        ),
        other => CliError::Failed(format!("{}: {other}", path.display())),
    };
    let vfs = Vfs::open(path).map_err(fail)?;
    let report = validate_bundle(&vfs).map_err(fail)?;
    let visuals = crate::parts::validate_bundle(&vfs).map_err(fail)?;
    summarize(path, report, visuals)
}

fn usage(m: &str) -> CliError {
    CliError::Usage(format!("{m}\n{VALIDATE_USAGE}"))
}

fn summarize(
    path: &Path,
    report: ClearanceReport,
    visuals: VisualReport,
) -> Result<(String, Vec<String>), CliError> {
    if !report.is_ok() || !visuals.is_ok() {
        // Clearance errors first, then visual errors; a stable sort by
        // (file, path) keeps each validator's own order within one path.
        let mut errors: Vec<_> = report
            .errors
            .iter()
            .map(|e| e.to_validation_error())
            .chain(visuals.errors.iter().map(|e| e.to_validation_error()))
            .collect();
        errors.sort_by(|a, b| (&a.file, &a.path).cmp(&(&b.file, &b.path)));
        return Err(CliError::Failed(
            errors
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("\n"),
        ));
    }
    let out = format!(
        "{}: clearance ok ({} warning{})",
        path.display(),
        report.warnings.len(),
        if report.warnings.len() == 1 { "" } else { "s" }
    );
    Ok((
        out,
        report.warnings.iter().map(ToString::to_string).collect(),
    ))
}
