//! Libtest-compatible argument handling for `harness = false` test targets
//! (dev-only; w8h-h).
//!
//! `cargo test` passes everything after `--` (filters, `--list`, `--exact`,
//! `--skip`, `--nocapture`, ...) to every test executable, including the
//! `harness = false` ones whose plain `main` would otherwise ignore them and
//! open SDL windows on an unrelated filtered run. Each such target names its
//! single test after its `[[test]] name`, renames its body to `run` (which
//! returns an [`Outcome`]) and calls [`libtest_main`] from `main`:
//!
//! ```no_run
//! use pin_testmain::Outcome;
//!
//! fn run() -> Outcome {
//!     // SDL / GPU work, on the process main thread. A target that cannot
//!     // run here (no video driver, no GPU) returns `Outcome::Skipped(reason)`.
//!     Outcome::Passed
//! }
//!
//! fn main() {
//!     pin_testmain::libtest_main("gpu_window", run)
//! }
//! ```
//!
//! [`parse_args`] and [`plan`] are pure; [`libtest_main`] only formats libtest's
//! output and dispatches on the [`Plan`]; listing honours `--format terse` (and
//! `-q` / `--quiet`) exactly as libtest does: a selected test prints only
//! `<name>: test` (no blank line, no summary) and anything else prints nothing,
//! so `cargo nextest list` reads these targets directly; a skipped body is reported in
//! libtest's `ignored` form (0 passed, 1 ignored). The helper spawns no thread and
//! touches no SDL or GPU state, and it calls `body` on the calling thread.

use std::io::Write as _;
use std::time::Instant;

/// The libtest options that matter to a target with a single test, parsed
/// by [`parse_args`]. Every other libtest option is accepted and ignored.
#[derive(Debug, Default, PartialEq, Clone)]
pub struct Options {
    /// `--list`: list the selected tests instead of running them.
    pub list: bool,
    /// `--exact`: filters and skips match the whole test name, not a substring.
    pub exact: bool,
    /// `--ignored`: run only `#[ignore]`d tests (this target has none).
    pub ignored: bool,
    /// `--include-ignored`: also run `#[ignore]`d tests (no effect here).
    pub include_ignored: bool,
    /// `--help` / `-h`: print a usage line instead of running.
    pub help: bool,
    /// Positional filters; the test is selected if any of them matches
    /// (all tests are selected when this is empty).
    pub filters: Vec<String>,
    /// `--skip` values; the test is deselected if any of them matches.
    pub skips: Vec<String>,
    /// The last `--format <value>` / `--format=<value>`, if any (`None` when absent
    /// or when `--format` was the final argument with no value).
    pub format: Option<String>,
    /// `-q` / `--quiet`: libtest lists tersely under this flag, as with `--format terse`.
    pub quiet: bool,
}

impl Options {
    /// Whether listing uses libtest's terse format (`--format terse` as the last
    /// `--format`, or `-q` / `--quiet`).
    pub fn is_terse(&self) -> bool {
        self.quiet || self.format.as_deref() == Some("terse")
    }
}

/// What [`libtest_main`] does for its single test, as decided by [`plan`].
#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum Plan {
    /// The test is selected and not listing: run the body.
    Run,
    /// `--list`: print the test (if selected) and exit without running it.
    List,
    /// The test is filtered out: report `running 0 tests` and exit.
    SkipAll,
}

/// What the body of a `harness = false` target reports to [`libtest_main`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// Every check ran and passed: reported as `test <name> ... ok`, 1 passed.
    Passed,
    /// The checks could not run here (for example no native SDL video driver
    /// or no GPU adapter): reported in libtest's ignored form,
    /// `test <name> ... ignored, <reason>`, 0 passed and 1 ignored, exit 0.
    Skipped(String),
}

/// libtest options whose value is consumed and ignored (`--opt value` or `--opt=value`).
/// No-value flags such as `--report-time` are not listed here.
const VALUE_OPTIONS: [&str; 5] = [
    "--test-threads",
    "--format",
    "--color",
    "--logfile",
    "--shuffle-seed",
];

/// Parses libtest arguments. `args` excludes `argv[0]`.
///
/// Pure: no I/O, never panics, never exits. Unknown `-x` / `--x` flags are
/// accepted and ignored; any argument that does not start with `-` (and is
/// not consumed as an option's value) is a positional filter.
pub fn parse_args<I: IntoIterator<Item = S>, S: AsRef<str>>(args: I) -> Options {
    let mut opts = Options::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        let arg = arg.as_ref();
        if !arg.starts_with('-') {
            opts.filters.push(arg.to_owned());
            continue;
        }
        let (name, inline_value) = match arg.split_once('=') {
            Some((n, v)) if n.starts_with("--") => (n, Some(v)),
            _ => (arg, None),
        };
        match name {
            "--" => {}
            "--list" => opts.list = true,
            "--exact" => opts.exact = true,
            "--ignored" => opts.ignored = true,
            "--include-ignored" => opts.include_ignored = true,
            "--help" | "-h" => opts.help = true,
            "--quiet" | "-q" if inline_value.is_none() => opts.quiet = true,
            "--format" => {
                let value = match inline_value {
                    Some(v) => Some(v.to_owned()),
                    None => iter.next().map(|v| v.as_ref().to_owned()),
                };
                if value.is_some() {
                    opts.format = value;
                }
            }
            "--skip" => {
                let value = match inline_value {
                    Some(v) => Some(v.to_owned()),
                    None => iter.next().map(|v| v.as_ref().to_owned()),
                };
                if let Some(v) = value {
                    opts.skips.push(v);
                }
            }
            "-Z" => {
                // `-Z <flag>`: consume the flag. (`-Zflag` falls to the catch-all.)
                let _ = iter.next();
            }
            // `--opt value`: consume the value (`--opt=value` falls to the catch-all).
            n if VALUE_OPTIONS.contains(&n) && inline_value.is_none() => {
                let _ = iter.next();
            }
            // --opt=value of a value option, --nocapture, --no-capture, --show-output, --quiet, -q, --test,
            // --bench, --force-run-in-process, --report-time, --ensure-time, --fail-fast,
            // --exclude-should-panic, --shuffle (no-value flags), -Zflag
            // and any unknown flag: accepted and ignored.
            _ => {}
        }
    }
    opts
}

/// Whether a filter or skip pattern matches `test_name` under `exact`.
fn pattern_matches(exact: bool, pattern: &str, test_name: &str) -> bool {
    if exact {
        test_name == pattern
    } else {
        test_name.contains(pattern)
    }
}

/// Whether libtest's filter/skip logic selects the (never ignored) test `test_name`.
fn selected(opts: &Options, test_name: &str) -> bool {
    if opts.ignored {
        // Only `#[ignore]`d tests would run, and this test is not ignored.
        return false;
    }
    let filtered_in = opts.filters.is_empty()
        || opts
            .filters
            .iter()
            .any(|f| pattern_matches(opts.exact, f, test_name));
    let skipped = opts
        .skips
        .iter()
        .any(|s| pattern_matches(opts.exact, s, test_name));
    filtered_in && !skipped
}

/// Decides what to do with the single test `test_name` under `opts`. Pure.
///
/// [`Plan::List`] whenever `opts.list` is set (whether or not the test is
/// selected), [`Plan::Run`] when the test is selected, otherwise
/// [`Plan::SkipAll`].
pub fn plan(opts: &Options, test_name: &str) -> Plan {
    if opts.list {
        Plan::List
    } else if selected(opts, test_name) {
        Plan::Run
    } else {
        Plan::SkipAll
    }
}

/// Flushes stdout and exits the process with status 0.
fn exit_ok() -> ! {
    let _ = std::io::stdout().flush();
    std::process::exit(0)
}

/// The libtest result lines for a run of `test_name` that ended with
/// `outcome` after `elapsed` seconds (the text after `running 1 test`).
/// Newlines in a skip reason become spaces so the test line stays one line.
fn render_outcome(test_name: &str, outcome: &Outcome, elapsed: f64) -> String {
    match outcome {
        Outcome::Passed => format!(
            "test {test_name} ... ok\n\ntest result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in {elapsed:.2}s\n"
        ),
        Outcome::Skipped(reason) => {
            let reason = reason.replace("\r\n", " ").replace(['\n', '\r'], " ");
            format!(
                "test {test_name} ... ignored, {reason}\n\ntest result: ok. 0 passed; 0 failed; 1 ignored; 0 measured; 0 filtered out; finished in {elapsed:.2}s\n"
            )
        }
    }
}

/// The text `--list` prints for the single test `test_name` under `opts`. Pure.
///
/// Terse (`--format terse`, `-q`): exactly `"<name>: test\n"` when the test is
/// selected and the empty string otherwise (no blank line, no summary), as
/// libtest prints it. Any other format: the pretty list, `"<name>: test\n"`
/// (if selected) then `"\n1 test, 0 benchmarks\n"` (or `"\n0 tests, 0 benchmarks\n"`).
pub fn render_list(opts: &Options, test_name: &str) -> String {
    let is_selected = selected(opts, test_name);
    if opts.is_terse() {
        if is_selected {
            format!("{test_name}: test\n")
        } else {
            String::new()
        }
    } else if is_selected {
        format!("{test_name}: test\n\n1 test, 0 benchmarks\n")
    } else {
        "\n0 tests, 0 benchmarks\n".to_owned()
    }
}

/// The `main` of a `harness = false` target with one test named `test_name`.
///
/// Reads `std::env::args().skip(1)`, prints libtest-style output to stdout
/// and either runs `body` once on the calling thread (then returns) or exits
/// the process with status 0 without running it (`--help`, `--list`, or the
/// test filtered out). `body` returns an [`Outcome`]: [`Outcome::Passed`] is
/// reported as `ok` (1 passed), [`Outcome::Skipped`] in libtest's ignored form
/// (`... ignored, <reason>`, 0 passed, 1 ignored); both return normally, so
/// the process exits 0. `--list` prints [`render_list`]: with `--format terse`
/// exactly libtest's terse list (`<name>: test`, or nothing). A panic in `body` propagates unchanged. Call it before
/// any SDL or GPU initialisation; it spawns no thread.
pub fn libtest_main(test_name: &str, body: impl FnOnce() -> Outcome) {
    let opts = parse_args(std::env::args().skip(1));
    if opts.help {
        println!(
            "{test_name}: libtest-compatible harness=false test; accepts --list, --exact, --skip and filters"
        );
        exit_ok();
    }
    match plan(&opts, test_name) {
        Plan::List => {
            print!("{}", render_list(&opts, test_name));
            exit_ok();
        }
        Plan::SkipAll => {
            print!(
                "\nrunning 0 tests\n\ntest result: ok. 0 passed; 0 failed; 0 ignored; 0 measured; 1 filtered out; finished in 0.00s\n"
            );
            exit_ok();
        }
        Plan::Run => {
            print!("\nrunning 1 test\n");
            let _ = std::io::stdout().flush();
            let start = Instant::now();
            let outcome = body();
            let elapsed = start.elapsed().as_secs_f64();
            print!("{}", render_outcome(test_name, &outcome, elapsed));
            let _ = std::io::stdout().flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NAME: &str = "orchestrator_window";

    fn p(args: &[&str]) -> Options {
        parse_args(args.iter().copied())
    }

    #[test]
    fn empty_args_run() {
        let o = p(&[]);
        assert_eq!(o, Options::default());
        assert!(selected(&o, NAME));
        assert_eq!(plan(&o, NAME), Plan::Run);
    }

    #[test]
    fn list_lists() {
        let o = p(&["--list"]);
        assert!(o.list);
        assert!(selected(&o, NAME));
        assert_eq!(plan(&o, NAME), Plan::List);
    }

    #[test]
    fn list_format_terse() {
        let o = p(&["--list", "--format", "terse"]);
        assert!(o.list);
        assert!(o.filters.is_empty(), "terse must not become a filter");
        assert!(selected(&o, NAME));
        assert_eq!(plan(&o, NAME), Plan::List);
    }

    #[test]
    fn list_ignored_lists_nothing() {
        let o = p(&["--list", "--ignored"]);
        assert!(o.list && o.ignored);
        assert_eq!(plan(&o, NAME), Plan::List);
        assert!(!selected(&o, NAME));
    }

    #[test]
    fn list_with_non_matching_filter_lists_nothing() {
        let o = p(&["--list", "some_unrelated_name"]);
        assert_eq!(plan(&o, NAME), Plan::List);
        assert!(!selected(&o, NAME));
    }

    #[test]
    fn substring_filter() {
        let o = p(&["orchestrator"]);
        assert_eq!(o.filters, vec!["orchestrator".to_owned()]);
        assert_eq!(plan(&o, NAME), Plan::Run);
        let o = p(&["window"]);
        assert_eq!(plan(&o, NAME), Plan::Run);
        let o = p(&["some_unrelated_name"]);
        assert_eq!(plan(&o, NAME), Plan::SkipAll);
    }

    #[test]
    fn exact_filter() {
        let o = p(&["--exact", "orchestrator_window"]);
        assert!(o.exact);
        assert_eq!(plan(&o, NAME), Plan::Run);
        let o = p(&["--exact", "orchestrator"]);
        assert_eq!(plan(&o, NAME), Plan::SkipAll);
        // Flag order does not matter.
        let o = p(&["orchestrator", "--exact"]);
        assert_eq!(plan(&o, NAME), Plan::SkipAll);
    }

    #[test]
    fn skip_forms() {
        let o = p(&["--skip", "orchestrator"]);
        assert_eq!(o.skips, vec!["orchestrator".to_owned()]);
        assert!(o.filters.is_empty());
        assert_eq!(plan(&o, NAME), Plan::SkipAll);
        let o = p(&["--skip=orchestrator"]);
        assert_eq!(o.skips, vec!["orchestrator".to_owned()]);
        assert_eq!(plan(&o, NAME), Plan::SkipAll);
        let o = p(&["--skip", "unrelated"]);
        assert_eq!(plan(&o, NAME), Plan::Run);
    }

    #[test]
    fn exact_skip() {
        let o = p(&["--exact", "--skip", "orchestrator"]);
        assert_eq!(plan(&o, NAME), Plan::Run);
        let o = p(&["--exact", "--skip", NAME]);
        assert_eq!(plan(&o, NAME), Plan::SkipAll);
    }

    #[test]
    fn skip_beats_filter() {
        let o = p(&["orchestrator", "--skip", "window"]);
        assert_eq!(plan(&o, NAME), Plan::SkipAll);
    }

    #[test]
    fn value_options_consume_their_values() {
        for args in [
            &["--test-threads", "1"][..],
            &["--test-threads=1"],
            &["--color", "always"],
            &["--logfile", "out.txt"],
            &["--shuffle-seed", "42"],
            &["--shuffle-seed=42"],
            &["-Z", "unstable-options"],
            &["-Zunstable-options"],
        ] {
            let o = p(args);
            assert_eq!(o, Options::default(), "{args:?}");
            assert_eq!(plan(&o, NAME), Plan::Run, "{args:?}");
        }
        // `--format` values are consumed, recorded, and never filters.
        for (args, fmt) in [
            (&["--format=terse"][..], "terse"),
            (&["--format", "json"], "json"),
        ] {
            let o = p(args);
            assert_eq!(
                o,
                Options {
                    format: Some(fmt.to_owned()),
                    ..Options::default()
                },
                "{args:?}"
            );
            assert!(o.filters.is_empty(), "{args:?}");
            assert_eq!(plan(&o, NAME), Plan::Run, "{args:?}");
        }
        // The value is consumed even when it looks like a filter for this test.
        let o = p(&["--color", NAME, "unrelated"]);
        assert_eq!(o.filters, vec!["unrelated".to_owned()]);
        assert_eq!(plan(&o, NAME), Plan::SkipAll);
    }

    #[test]
    fn report_time_is_a_flag_without_value() {
        // CodeRabbit thread 4638279328: `--report-time` must not consume `--list`.
        let o = p(&["-Z", "unstable-options", "--report-time", "--list"]);
        assert!(o.list);
        assert!(o.filters.is_empty());
        assert_eq!(plan(&o, NAME), Plan::List);
        // ... nor a filter that deselects this test.
        let o = p(&["--report-time", "unrelated"]);
        assert_eq!(o.filters, vec!["unrelated".to_owned()]);
        assert_eq!(plan(&o, NAME), Plan::SkipAll);
        // ... nor a filter that selects it.
        let o = p(&["--report-time", "orchestrator"]);
        assert_eq!(o.filters, vec!["orchestrator".to_owned()]);
        assert_eq!(plan(&o, NAME), Plan::Run);
        // An unfiltered `--report-time` still runs.
        let o = p(&["--report-time"]);
        assert_eq!(o, Options::default());
        assert_eq!(plan(&o, NAME), Plan::Run);
        assert!(!VALUE_OPTIONS.contains(&"--report-time"));
    }

    #[test]
    fn render_passed() {
        let s = render_outcome(NAME, &Outcome::Passed, 1.234);
        assert!(s.contains("test orchestrator_window ... ok\n"), "{s}");
        assert!(s.contains("1 passed"), "{s}");
        assert!(s.contains("0 ignored"), "{s}");
        assert!(s.starts_with("test ") && s.ends_with("s\n"), "{s}");
    }

    #[test]
    fn render_skipped() {
        let s = render_outcome(
            NAME,
            &Outcome::Skipped("[orchestrator_window] SDL video: no driver".to_owned()),
            0.0,
        );
        assert!(
            s.contains(
                "test orchestrator_window ... ignored, [orchestrator_window] SDL video: no driver\n"
            ),
            "{s}"
        );
        assert!(
            s.contains("test result: ok. 0 passed; 0 failed; 1 ignored;"),
            "{s}"
        );
        assert!(!s.contains("... ok"), "{s}");
        assert!(!s.contains("1 passed"), "{s}");
    }

    #[test]
    fn render_skipped_multiline_reason_is_one_line() {
        let s = render_outcome(
            NAME,
            &Outcome::Skipped("first\nsecond\r\nthird\rfourth".to_owned()),
            0.0,
        );
        let first = s.lines().next().expect("a test line");
        assert_eq!(
            first,
            "test orchestrator_window ... ignored, first second third fourth"
        );
        assert!(s.contains("1 ignored") && s.contains("0 passed"), "{s}");
    }

    #[test]
    fn ignored_flags_are_accepted() {
        for flag in [
            "--nocapture",
            "--no-capture",
            "--show-output",
            "--test",
            "--bench",
            "--force-run-in-process",
            "--ensure-time",
            "--report-time",
            "--fail-fast",
            "--exclude-should-panic",
            "--shuffle",
            "--frobnicate",
            "--frobnicate=3",
            "-y",
            "-",
        ] {
            let o = p(&[flag]);
            assert_eq!(o, Options::default(), "{flag}");
            assert_eq!(plan(&o, NAME), Plan::Run, "{flag}");
        }
        // `-q` / `--quiet` are accepted; they only select the terse list.
        for flag in ["-q", "--quiet"] {
            let o = p(&[flag]);
            assert_eq!(
                o,
                Options {
                    quiet: true,
                    ..Options::default()
                },
                "{flag}"
            );
            assert_eq!(plan(&o, NAME), Plan::Run, "{flag}");
        }
        // An unknown flag does not swallow the next argument.
        let o = p(&["--frobnicate", "unrelated"]);
        assert_eq!(plan(&o, NAME), Plan::SkipAll);
    }

    #[test]
    fn lone_double_dash_is_ignored() {
        let o = p(&["--"]);
        assert_eq!(o, Options::default());
        assert_eq!(plan(&o, NAME), Plan::Run);
        let o = p(&["--", "unrelated"]);
        assert_eq!(o.filters, vec!["unrelated".to_owned()]);
    }

    #[test]
    fn empty_filter_matches_everything() {
        let o = p(&[""]);
        assert_eq!(o.filters, vec![String::new()]);
        assert_eq!(plan(&o, NAME), Plan::Run);
        assert_eq!(plan(&o, ""), Plan::Run);
    }

    #[test]
    fn ignored_skips_all() {
        let o = p(&["--ignored"]);
        assert!(o.ignored);
        assert_eq!(plan(&o, NAME), Plan::SkipAll);
    }

    #[test]
    fn include_ignored_runs() {
        let o = p(&["--include-ignored"]);
        assert!(o.include_ignored);
        assert_eq!(plan(&o, NAME), Plan::Run);
    }

    #[test]
    fn help_flags() {
        assert!(p(&["--help"]).help);
        assert!(p(&["-h"]).help);
        assert!(!p(&[]).help);
    }

    #[test]
    fn multiple_filters_are_ored() {
        let o = p(&["unrelated", "orchestrator", "other"]);
        assert_eq!(o.filters.len(), 3);
        assert_eq!(plan(&o, NAME), Plan::Run);
        let o = p(&["unrelated", "other"]);
        assert_eq!(plan(&o, NAME), Plan::SkipAll);
    }

    #[test]
    fn missing_values_at_end_do_not_panic() {
        for flag in ["--skip", "--test-threads", "--format", "-Z"] {
            let o = p(&[flag]);
            assert!(o.filters.is_empty() && o.skips.is_empty(), "{flag}");
            assert_eq!(o.format, None, "{flag}");
            assert_eq!(plan(&o, NAME), Plan::Run, "{flag}");
        }
    }

    const PRETTY_ONE: &str = "orchestrator_window: test\n\n1 test, 0 benchmarks\n";
    const PRETTY_ZERO: &str = "\n0 tests, 0 benchmarks\n";

    #[test]
    fn format_terse_parses_in_both_forms() {
        for args in [&["--format", "terse"][..], &["--format=terse"]] {
            let o = p(args);
            assert_eq!(o.format.as_deref(), Some("terse"), "{args:?}");
            assert!(o.is_terse() && o.filters.is_empty(), "{args:?}");
        }
    }

    #[test]
    fn format_json_and_trailing_format_are_not_terse() {
        assert!(!p(&["--format", "json"]).is_terse());
        let o = p(&["--list", "--format"]);
        assert_eq!(o.format, None);
        assert!(!o.is_terse() && o.filters.is_empty());
        // A trailing bare `--format` leaves an earlier value in place.
        assert!(p(&["--format", "terse", "--format"]).is_terse());
    }

    #[test]
    fn last_format_wins() {
        assert!(p(&["--format", "pretty", "--format=terse"]).is_terse());
        assert!(!p(&["--format=terse", "--format", "pretty"]).is_terse());
    }

    #[test]
    fn terse_list_selected_is_exactly_one_line() {
        for args in [
            &["--list", "--format", "terse"][..],
            &["--list", "--format=terse"],
            &["--list", "-q"],
            &["--list", "--quiet"],
            &["--format", "terse", "--list", "orchestrator"],
        ] {
            assert_eq!(
                render_list(&p(args), NAME),
                "orchestrator_window: test\n",
                "{args:?}"
            );
        }
    }

    #[test]
    fn terse_list_not_selected_is_empty() {
        for args in [
            &["--list", "--format", "terse", "unrelated"][..],
            &["--list", "--format", "terse", "--skip", "orchestrator"],
            &["--list", "--format", "terse", "--exact", "orchestrator"],
            &["--list", "--ignored", "--format", "terse"],
            &["--list", "--ignored", "--format=terse"],
        ] {
            assert_eq!(render_list(&p(args), NAME), "", "{args:?}");
        }
    }

    #[test]
    fn non_terse_list_is_the_pretty_list() {
        for args in [
            &["--list"][..],
            &["--list", "--format", "pretty"],
            &["--list", "--format", "json"],
            &["--list", "--format"],
        ] {
            assert_eq!(render_list(&p(args), NAME), PRETTY_ONE, "{args:?}");
        }
        for args in [
            &["--list", "unrelated"][..],
            &["--list", "--format", "pretty", "unrelated"],
            &["--list", "--ignored"],
        ] {
            assert_eq!(render_list(&p(args), NAME), PRETTY_ZERO, "{args:?}");
        }
    }

    /// Deterministic xorshift64 (fixed seed) for the robustness table.
    struct XorShift(u64);

    impl XorShift {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
    }

    #[test]
    fn random_arguments_never_panic_and_plan_is_total() {
        const ALPHABET: [&str; 14] = [
            "-",
            "=",
            " ",
            "",
            "a",
            "Z",
            "skip",
            "list",
            "exact",
            "o",
            "\u{e9}",
            "test-threads",
            "_",
            "1",
        ];
        let mut rng = XorShift(0x9E37_79B9_7F4A_7C15);
        let mut table: Vec<String> = Vec::new();
        for _ in 0..256 {
            let len = (rng.next() % 8) as usize;
            let mut s = String::new();
            for _ in 0..len {
                s.push_str(ALPHABET[(rng.next() % ALPHABET.len() as u64) as usize]);
            }
            table.push(s);
        }
        assert!(table.len() >= 200);
        assert!(table.iter().any(String::is_empty));
        for start in 0..table.len() {
            let n = (rng.next() % 6) as usize;
            let end = (start + n).min(table.len());
            let args = &table[start..end];
            let o = parse_args(args);
            for name in [NAME, "", "a", "-"] {
                let pl = plan(&o, name);
                assert!(matches!(pl, Plan::Run | Plan::List | Plan::SkipAll));
                assert_eq!(pl == Plan::List, o.list);
            }
        }
    }
}
