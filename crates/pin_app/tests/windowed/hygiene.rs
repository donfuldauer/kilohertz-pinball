//! Input hygiene of a windowed run: whether every key event in the trace is
//! one the driver sent.
//!
//! The run shares its desktop (Xvfb display or the Windows session) with
//! whatever else runs there, and a key event from anything else reaches the
//! app's trace like the driver's own. Such an event is not a measurement of
//! the plan: a re-press of a bat that is still falling, for one, takes
//! longer to move than a press from rest, which the latency checks assume.
//! A run whose trace holds events the plan could not have produced is
//! therefore INVALID: it is neither a pass nor a failure of the app, the
//! test retries it (at most [`CONTAMINATED_RUN_ATTEMPTS`] runs) and fails
//! as "contaminated input" when every attempt was contaminated.
//!
//! What the plan can produce comes from the plan itself ([`plan_limits`]):
//! the driver keeps every step at least its planned distance from the step
//! before it (`driver::schedule_step` only ever delays), so a press is held
//! at least the plan's shortest hold and a key is re-pressed at least the
//! plan's shortest release-to-press gap after its release. The trace stamps
//! the events on the app's input clock, which may lag the driver's sends by
//! up to [`STAMP_TOLERANCE_NS`].

use crate::driver::{Action, Key, Step};
use crate::verdict::Row;

/// How far an event's stamp may move relative to its neighbour's: the
/// coarsest input clock the app may stamp on (Windows without Raw Input
/// stamps with the 15.6 ms message tick: plan gaps of 100 ms were stamped
/// as short as 87.1 ms) plus a margin for the X tools' process start. The
/// events this rule is for were held 26 to 346 ms against a 375 ms
/// minimum, and re-pressed 1 to 64 ms after release against 100 ms.
pub const STAMP_TOLERANCE_NS: u64 = 16_000_000;

/// Runs the windowed test makes before it gives up on a desktop whose
/// input keeps reaching the app (each run is a full 60 s run).
pub const CONTAMINATED_RUN_ATTEMPTS: usize = 3;

/// The shortest hold and release-to-press gap of one plan, ns.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct PlanLimits {
    /// The shortest planned hold (key-down to the same key's key-up).
    pub min_hold_ns: u64,
    /// The shortest planned gap between a key's release and its next
    /// press (`u64::MAX` when no key is pressed twice).
    pub min_gap_ns: u64,
}

impl Default for PlanLimits {
    /// No plan: no press can be legitimate.
    fn default() -> Self {
        Self {
            min_hold_ns: u64::MAX,
            min_gap_ns: u64::MAX,
        }
    }
}

/// The input name the app traces for `key`.
pub fn key_input(key: Key) -> &'static str {
    match key {
        Key::Left => "left_flipper",
        Key::Right => "right_flipper",
    }
}

/// The index of `key` in per-key arrays.
pub fn key_index(key: Key) -> usize {
    usize::from(key == Key::Right)
}

/// The shortest hold and gap of `plan` (each Down paired with the next Up
/// of its key, each Up with the next Down of its key).
pub fn plan_limits(plan: &[Action]) -> PlanLimits {
    let mut limits = PlanLimits::default();
    for (i, a) in plan.iter().enumerate() {
        let next = match a.step {
            Step::Down(k) => Step::Up(k),
            Step::Up(k) => Step::Down(k),
            Step::Shot(_) => continue,
        };
        let Some(b) = plan[i + 1..].iter().find(|b| b.step == next) else {
            continue;
        };
        let ns = b.at_us.saturating_sub(a.at_us).saturating_mul(1000);
        let slot = if matches!(a.step, Step::Down(_)) {
            &mut limits.min_hold_ns
        } else {
            &mut limits.min_gap_ns
        };
        *slot = (*slot).min(ns);
    }
    limits
}

/// The input hygiene of one trace.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct InputHygiene {
    /// One line per event (or per-key count) the plan could not produce.
    pub offending: Vec<String>,
}

impl InputHygiene {
    /// No foreign event.
    pub fn clean(&self) -> bool {
        self.offending.is_empty()
    }

    /// The INVALID report (empty when clean).
    pub fn report(&self) -> String {
        if self.clean() {
            return String::new();
        }
        let mut s = format!(
            "verdict: INVALID (contaminated input: {} event(s) the driver's plan could not \
             produce)\n",
            self.offending.len()
        );
        for line in &self.offending {
            s.push_str("  ");
            s.push_str(line);
            s.push('\n');
        }
        s
    }
}

fn ms(ns: u64) -> f64 {
    ns as f64 / 1e6
}

/// Checks the key events of `rows` against the plan: per key, the traced
/// presses must equal `injected` (the key-downs the driver sent, indexed by
/// [`key_index`]), presses and releases must alternate starting with a
/// press, each hold must be at least `limits.min_hold_ns` and each
/// release-to-press gap at least `limits.min_gap_ns` (both less
/// [`STAMP_TOLERANCE_NS`]), and no other input may appear.
pub fn check_input(rows: &[Row], limits: PlanLimits, injected: [usize; 2]) -> InputHygiene {
    let mut sorted: Vec<&Row> = rows.iter().collect();
    sorted.sort_by_key(|r| r.seq);
    let mut out = InputHygiene::default();
    let hold_floor = limits.min_hold_ns.saturating_sub(STAMP_TOLERANCE_NS);
    let gap_floor = limits.min_gap_ns.saturating_sub(STAMP_TOLERANCE_NS);
    // Per key: held, last press stamp, last release stamp, presses.
    let mut held = [false; 2];
    let mut down_at = [0u64; 2];
    let mut up_at: [Option<u64>; 2] = [None, None];
    let mut presses = [0usize; 2];
    for r in sorted {
        let key = [Key::Left, Key::Right]
            .into_iter()
            .find(|&k| key_input(k) == r.input);
        let Some(key) = key else {
            out.offending.push(format!(
                "event {}: {} {} at {} ns: an input the driver never sends",
                r.seq,
                r.input,
                if r.down { "press" } else { "release" },
                r.sdl_ts_ns
            ));
            continue;
        };
        let k = key_index(key);
        let name = key_input(key);
        if r.down {
            presses[k] += 1;
            if held[k] {
                out.offending.push(format!(
                    "event {}: {name} pressed at {} ns while already held",
                    r.seq, r.sdl_ts_ns
                ));
            } else if let Some(up) = up_at[k] {
                let gap = r.sdl_ts_ns.saturating_sub(up);
                if gap < gap_floor {
                    out.offending.push(format!(
                        "event {}: {name} re-pressed {:.2} ms after its release (the plan's \
                         shortest gap is {:.2} ms)",
                        r.seq,
                        ms(gap),
                        ms(limits.min_gap_ns)
                    ));
                }
            }
            held[k] = true;
            down_at[k] = r.sdl_ts_ns;
        } else {
            if !held[k] {
                out.offending.push(format!(
                    "event {}: {name} released at {} ns while not held",
                    r.seq, r.sdl_ts_ns
                ));
            } else {
                let hold = r.sdl_ts_ns.saturating_sub(down_at[k]);
                if hold < hold_floor {
                    out.offending.push(format!(
                        "event {}: {name} held {:.2} ms (the plan's shortest hold is {:.2} ms)",
                        r.seq,
                        ms(hold),
                        ms(limits.min_hold_ns)
                    ));
                }
            }
            held[k] = false;
            up_at[k] = Some(r.sdl_ts_ns);
        }
    }
    for key in [Key::Left, Key::Right] {
        let k = key_index(key);
        if presses[k] != injected[k] {
            out.offending.push(format!(
                "{}: {} presses traced, {} sent by the driver",
                key_input(key),
                presses[k],
                injected[k]
            ));
        }
    }
    out
}

/// The outcome of one windowed run.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RunOutcome {
    /// Clean input and every check passed.
    Pass,
    /// Clean input and a check (or the app's exit) failed.
    Fail,
    /// Foreign input: no verdict; the run is retried.
    Invalid,
}

/// The outcome of a run: INVALID whenever the input is contaminated,
/// whatever the checks said (a contaminated run never passes); otherwise
/// the checks' verdict.
pub fn outcome(hygiene: &InputHygiene, checks_passed: bool) -> RunOutcome {
    if !hygiene.clean() {
        RunOutcome::Invalid
    } else if checks_passed {
        RunOutcome::Pass
    } else {
        RunOutcome::Fail
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::driver::{DEFAULT_SEED, press_plan};

    const MS: u64 = 1_000_000;

    fn row(seq: u64, input: &str, down: bool, at_ms: u64) -> Row {
        Row {
            seq,
            input: input.to_string(),
            down,
            sdl_ts_ns: 10_000 * MS + at_ms * MS,
            ..Row::default()
        }
    }

    /// Two presses per key, as a plan with 375 ms holds and 100 ms gaps
    /// sends them, stamped a few ms off.
    fn clean_rows() -> Vec<Row> {
        vec![
            row(0, "left_flipper", true, 0),
            row(1, "right_flipper", true, 200),
            row(2, "left_flipper", false, 377),
            row(3, "left_flipper", true, 480),
            row(4, "right_flipper", false, 573),
            row(5, "right_flipper", true, 690),
            row(6, "left_flipper", false, 900),
            row(7, "right_flipper", false, 1100),
        ]
    }

    fn limits() -> PlanLimits {
        PlanLimits {
            min_hold_ns: 375 * MS,
            min_gap_ns: 100 * MS,
        }
    }

    #[test]
    fn the_limits_come_from_the_plan() {
        use Key::{Left, Right};
        let a = |at_us, step| Action { at_us, step };
        let plan = [
            a(0, Step::Shot("frame_0_rest.png")),
            a(500_000, Step::Down(Left)),
            a(700_000, Step::Down(Right)),
            a(900_000, Step::Up(Left)),
            a(1_000_000, Step::Down(Left)),
            a(1_200_000, Step::Up(Right)),
            a(1_600_000, Step::Up(Left)),
        ];
        assert_eq!(
            plan_limits(&plan),
            PlanLimits {
                min_hold_ns: 400 * MS,
                min_gap_ns: 100 * MS,
            }
        );
        // The real plan: holds of the base (three 125 ms frames) plus
        // jitter, gaps of 100 to 250 ms.
        let real = plan_limits(&press_plan(DEFAULT_SEED, 55_000_000, 125));
        assert!((375 * MS..545 * MS).contains(&real.min_hold_ns), "{real:?}");
        assert!((100 * MS..250 * MS).contains(&real.min_gap_ns), "{real:?}");
        assert_eq!(plan_limits(&[]), PlanLimits::default());
    }

    #[test]
    fn a_clean_trace_is_valid() {
        let h = check_input(&clean_rows(), limits(), [2, 2]);
        assert!(h.clean(), "{h:?}");
        assert_eq!(h.report(), "");
        // Order is by event sequence, not by row position.
        let mut shuffled = clean_rows();
        shuffled.reverse();
        assert!(check_input(&shuffled, limits(), [2, 2]).clean());
    }

    #[test]
    fn one_extra_press_is_invalid() {
        let mut rows = clean_rows();
        // A foreign tap of the right key, 300 ms after its last release.
        rows.push(row(8, "right_flipper", true, 1400));
        rows.push(row(9, "right_flipper", false, 1800));
        let h = check_input(&rows, limits(), [2, 2]);
        assert_eq!(
            h.offending,
            vec!["right_flipper: 3 presses traced, 2 sent by the driver".to_string()]
        );
        assert!(
            h.report()
                .starts_with("verdict: INVALID (contaminated input")
        );
        // Pressed while held (a second key-down from elsewhere).
        let mut rows = clean_rows();
        rows.insert(1, row(10, "left_flipper", true, 100));
        rows.sort_by_key(|r| r.sdl_ts_ns);
        for (i, r) in rows.iter_mut().enumerate() {
            r.seq = i as u64;
        }
        let h = check_input(&rows, limits(), [2, 2]);
        assert!(
            h.offending.iter().any(|l| l.contains("while already held")),
            "{h:?}"
        );
        // Another input entirely.
        let mut rows = clean_rows();
        rows.push(row(8, "start", true, 1200));
        let h = check_input(&rows, limits(), [2, 2]);
        assert!(
            h.offending[0].contains("an input the driver never sends"),
            "{h:?}"
        );
    }

    #[test]
    fn one_short_hold_is_invalid() {
        let mut rows = clean_rows();
        // Left's first release 300 ms after its press (plan minimum 375).
        rows[2].sdl_ts_ns = rows[0].sdl_ts_ns + 300 * MS;
        let h = check_input(&rows, limits(), [2, 2]);
        assert_eq!(h.offending.len(), 1, "{h:?}");
        assert!(
            h.offending[0].contains("left_flipper held 300.00 ms")
                && h.offending[0].contains("375.00 ms"),
            "{h:?}"
        );
        // Within the stamp tolerance: still valid.
        rows[2].sdl_ts_ns = rows[0].sdl_ts_ns + 375 * MS - STAMP_TOLERANCE_NS;
        assert!(check_input(&rows, limits(), [2, 2]).clean());
    }

    #[test]
    fn one_short_gap_is_invalid() {
        let mut rows = clean_rows();
        // Right re-pressed 30 ms after its release (plan minimum 100).
        rows[5].sdl_ts_ns = rows[4].sdl_ts_ns + 30 * MS;
        let h = check_input(&rows, limits(), [2, 2]);
        assert_eq!(h.offending.len(), 1, "{h:?}");
        assert!(
            h.offending[0].contains("right_flipper re-pressed 30.00 ms after its release"),
            "{h:?}"
        );
        rows[5].sdl_ts_ns = rows[4].sdl_ts_ns + 100 * MS - STAMP_TOLERANCE_NS;
        assert!(check_input(&rows, limits(), [2, 2]).clean());
    }

    #[test]
    fn fewer_traced_presses_than_sent_are_invalid_too() {
        let h = check_input(&clean_rows(), limits(), [3, 2]);
        assert_eq!(
            h.offending,
            vec!["left_flipper: 2 presses traced, 3 sent by the driver".to_string()]
        );
    }

    #[test]
    fn a_contaminated_trace_never_yields_pass() {
        let mut rows = clean_rows();
        rows[2].sdl_ts_ns = rows[0].sdl_ts_ns + 30 * MS;
        let dirty = check_input(&rows, limits(), [2, 2]);
        assert_eq!(outcome(&dirty, true), RunOutcome::Invalid);
        assert_eq!(outcome(&dirty, false), RunOutcome::Invalid);
        let clean = check_input(&clean_rows(), limits(), [2, 2]);
        assert_eq!(outcome(&clean, true), RunOutcome::Pass);
        assert_eq!(outcome(&clean, false), RunOutcome::Fail);
    }

    proptest::proptest! {
        /// Any trace that follows a plan exactly (stamps within the
        /// tolerance) is clean, and moving one release earlier than the
        /// plan's shortest hold by more than the tolerance makes it
        /// invalid.
        #[test]
        fn traces_of_the_plan_are_clean_and_a_shortened_hold_is_not(
            seed in proptest::prelude::any::<u64>(),
            jitter in proptest::collection::vec(0u64..STAMP_TOLERANCE_NS / 2, 400),
            pick in 0usize..1000,
        ) {
            let plan = press_plan(seed, 20_000_000, 125);
            let limits = plan_limits(&plan);
            let mut rows = Vec::new();
            let mut injected = [0usize; 2];
            for a in &plan {
                let (key, down) = match a.step {
                    Step::Down(k) => (k, true),
                    Step::Up(k) => (k, false),
                    Step::Shot(_) => continue,
                };
                if down {
                    injected[key_index(key)] += 1;
                }
                let j = jitter[rows.len() % jitter.len()];
                rows.push(Row {
                    seq: rows.len() as u64,
                    input: key_input(key).to_string(),
                    down,
                    sdl_ts_ns: 1_000 * MS + a.at_us * 1000 + j,
                    ..Row::default()
                });
            }
            proptest::prop_assert!(check_input(&rows, limits, injected).clean());
            let ups: Vec<usize> = (0..rows.len()).filter(|&i| !rows[i].down).collect();
            let u = ups[pick % ups.len()];
            let d = (0..u)
                .rev()
                .find(|&i| rows[i].down && rows[i].input == rows[u].input)
                .unwrap();
            rows[u].sdl_ts_ns = rows[d].sdl_ts_ns + limits.min_hold_ns / 2;
            let h = check_input(&rows, limits, injected);
            proptest::prop_assert!(!h.clean());
            proptest::prop_assert_eq!(outcome(&h, true), RunOutcome::Invalid);
        }
    }
}
