//! #535 KP-238 (Frame pacing): Independent Tester spec tests for the
//! playfield present-mode selection (brief requirement 1, INTERFACE 2),
//! written from the brief alone:
//! `select_playfield_present_mode(vsync, vrr, offered) -> PresentSelection`.
//!
//! Policy under test (brief INTERFACE 2): an empty `offered` is treated as
//! `[Fifo]`; `AutoVsync` and `AutoNoVsync` are ignored. On: FifoRelaxed if
//! `vrr` and offered, else Fifo (fallback only when `vrr` was asked for and
//! FifoRelaxed is not offered). Off: Mailbox, else Immediate, else Fifo with
//! a fallback; `vrr` under Off is ignored with a fallback naming it. Adaptive:
//! FifoRelaxed, else Fifo with a fallback. `mode` is always a member of
//! `offered` (or Fifo for an empty list), and a requested mode that is not
//! offered always gives a fallback with a reason (requirement 1).
//!
//! GPU-free, pure, no wall clock (R5, R6).

use pin_app::orchestrator::{PresentSelection, select_playfield_present_mode};
use pin_app::ui::config::VsyncMode;
use pin_render::gpu::wgpu;
use proptest::prelude::*;
use proptest::test_runner::RngSeed;
use wgpu::PresentMode as M;

/// Every wgpu present mode (the four concrete ones and the two `Auto*`).
const ALL_MODES: [M; 6] = [
    M::Fifo,
    M::FifoRelaxed,
    M::Mailbox,
    M::Immediate,
    M::AutoVsync,
    M::AutoNoVsync,
];

/// The offered sets of the brief's exhaustive table.
fn offered_sets() -> Vec<Vec<M>> {
    vec![
        vec![],
        vec![M::Fifo],
        vec![M::Fifo, M::Mailbox],
        vec![M::Fifo, M::Immediate],
        vec![M::Fifo, M::FifoRelaxed],
        vec![M::Fifo, M::Mailbox, M::Immediate, M::FifoRelaxed],
        vec![M::AutoVsync, M::AutoNoVsync],
        vec![M::Mailbox],
    ]
}

/// The concrete modes of `offered` (the `Auto*` ones ignored), or `[Fifo]`
/// when none is left.
fn effective(offered: &[M]) -> Vec<M> {
    let e: Vec<M> = offered
        .iter()
        .copied()
        .filter(|m| !matches!(m, M::AutoVsync | M::AutoNoVsync))
        .collect();
    if e.is_empty() { vec![M::Fifo] } else { e }
}

/// The oracle: the mode the policy asks for and whether that request alone
/// already needs a fallback (before checking the mode is offered at all).
fn wanted(vsync: VsyncMode, vrr: bool, eff: &[M]) -> (M, bool) {
    let has = |m: M| eff.contains(&m);
    match vsync {
        VsyncMode::On => {
            if vrr && has(M::FifoRelaxed) {
                (M::FifoRelaxed, false)
            } else {
                (M::Fifo, vrr)
            }
        }
        VsyncMode::Off => {
            let (m, fb) = if has(M::Mailbox) {
                (M::Mailbox, false)
            } else if has(M::Immediate) {
                (M::Immediate, false)
            } else {
                (M::Fifo, true)
            };
            // VRR under Off is ignored with a fallback naming it.
            (m, fb || vrr)
        }
        VsyncMode::Adaptive => {
            if has(M::FifoRelaxed) {
                (M::FifoRelaxed, false)
            } else {
                (M::Fifo, true)
            }
        }
    }
}

/// The fallback text names the VSync mode or a wgpu mode (or VRR).
fn names_a_mode(text: &str) -> bool {
    let lower = text.to_lowercase();
    let mut names: Vec<String> = VsyncMode::ALL
        .iter()
        .map(|v| v.label().to_lowercase())
        .collect();
    names.extend(
        [
            "fifo",
            "fiforelaxed",
            "mailbox",
            "immediate",
            "adaptive",
            "vsync",
            "vrr",
            "variable refresh",
        ]
        .map(str::to_owned),
    );
    names.iter().any(|n| lower.contains(n.as_str()))
}

/// Requirement 1: checks one selection against the policy; the problems
/// found (empty when it holds).
fn problems(vsync: VsyncMode, vrr: bool, offered: &[M], got: &PresentSelection) -> Vec<String> {
    let ctx = format!("vsync {vsync:?} vrr {vrr} offered {offered:?}: {got:?}");
    let mut p = Vec::new();
    let eff = effective(offered);
    let (want, fb) = wanted(vsync, vrr, &eff);
    if eff.contains(&want) {
        if got.mode != want {
            p.push(format!("{ctx}: mode, want {want:?}"));
        }
        if got.fallback.is_some() != fb {
            p.push(format!(
                "{ctx}: fallback Some = {}, want {fb}",
                got.fallback.is_some()
            ));
        }
    } else {
        // The policy's mode (Fifo) is not offered at all: the mode is still
        // one that is offered, and the request was not met, so a fallback.
        if !eff.contains(&got.mode) {
            p.push(format!("{ctx}: mode not offered"));
        }
        if got.fallback.is_none() {
            p.push(format!("{ctx}: no fallback"));
        }
    }
    if let Some(text) = &got.fallback {
        if text.trim().is_empty() {
            p.push(format!("{ctx}: empty fallback reason"));
        } else if !names_a_mode(text) {
            p.push(format!("{ctx}: the reason names no mode"));
        }
    }
    p
}

/// Requirement 1: [`problems`] as an assertion.
fn check(vsync: VsyncMode, vrr: bool, offered: &[M], got: &PresentSelection) {
    let p = problems(vsync, vrr, offered, got);
    assert!(p.is_empty(), "{p:#?}");
}

/// Requirement 1: the brief's exhaustive table, `VsyncMode::ALL` x vrr x the
/// eight offered sets, mode and fallback exactly as INTERFACE 2 states.
#[test]
fn exhaustive_policy_table() {
    let mut all = Vec::new();
    for vsync in VsyncMode::ALL {
        for vrr in [false, true] {
            for offered in offered_sets() {
                let got = select_playfield_present_mode(vsync, vrr, &offered);
                all.extend(problems(vsync, vrr, &offered, &got));
            }
        }
    }
    assert!(all.is_empty(), "{} problems: {all:#?}", all.len());
}

/// Requirement 1: hand-written rows of the table (the oracle above is
/// checked against the brief's words here, not only against itself).
#[test]
fn spelled_out_rows() {
    let s = |v, vrr, o: &[M]| select_playfield_present_mode(v, vrr, o);
    let full = [M::Fifo, M::Mailbox, M::Immediate, M::FifoRelaxed];
    // Default (On, no VRR): today's Fifo, no fallback, on every list.
    for o in offered_sets() {
        if o != [M::Mailbox] {
            let r = s(VsyncMode::On, false, &o);
            assert_eq!(r.mode, M::Fifo, "{o:?}");
            assert_eq!(r.fallback, None, "{o:?}");
        }
    }
    assert_eq!(s(VsyncMode::On, true, &full).mode, M::FifoRelaxed);
    assert_eq!(s(VsyncMode::On, true, &full).fallback, None);
    let r = s(VsyncMode::On, true, &[M::Fifo]);
    assert_eq!(r.mode, M::Fifo);
    assert!(r.fallback.is_some());
    assert_eq!(s(VsyncMode::Off, false, &full).mode, M::Mailbox);
    assert_eq!(
        s(VsyncMode::Off, false, &[M::Fifo, M::Immediate]).mode,
        M::Immediate
    );
    assert_eq!(
        s(VsyncMode::Off, false, &[M::Fifo, M::Immediate]).fallback,
        None
    );
    let r = s(VsyncMode::Off, false, &[M::Fifo]);
    assert_eq!(r.mode, M::Fifo);
    assert!(r.fallback.is_some());
    let r = s(VsyncMode::Off, true, &full);
    assert_eq!(r.mode, M::Mailbox, "vrr under Off leaves the mode alone");
    assert!(r.fallback.is_some(), "vrr under Off is reported as ignored");
    assert_eq!(s(VsyncMode::Adaptive, false, &full).mode, M::FifoRelaxed);
    assert_eq!(s(VsyncMode::Adaptive, false, &full).fallback, None);
    let r = s(VsyncMode::Adaptive, false, &[M::Fifo, M::Mailbox]);
    assert_eq!(r.mode, M::Fifo);
    assert!(r.fallback.is_some());
    // Auto modes are ignored: the list counts as empty, so Fifo.
    for v in VsyncMode::ALL {
        let r = s(v, false, &[M::AutoVsync, M::AutoNoVsync]);
        assert_eq!(r.mode, M::Fifo, "{v:?}");
        assert_eq!(r.fallback.is_some(), v != VsyncMode::On, "{v:?}");
        let r = s(v, false, &[]);
        assert_eq!(r.mode, M::Fifo, "{v:?}");
    }
    // Mailbox only: always a member of the list.
    for v in VsyncMode::ALL {
        assert_eq!(s(v, false, &[M::Mailbox]).mode, M::Mailbox, "{v:?}");
    }
    assert_eq!(s(VsyncMode::Off, false, &[M::Mailbox]).fallback, None);
}

/// Requirement 1 / INTERFACE 1: `VsyncMode` defaults to On and lists its
/// three members in order.
#[test]
fn vsync_mode_members_and_default() {
    assert_eq!(VsyncMode::default(), VsyncMode::On);
    assert_eq!(
        VsyncMode::ALL,
        [VsyncMode::On, VsyncMode::Off, VsyncMode::Adaptive]
    );
    for v in VsyncMode::ALL {
        assert!(!v.label().is_empty(), "{v:?}");
    }
}

/// Requirement 1: a pure function (same inputs, same output, twice).
#[test]
fn selection_is_pure() {
    for vsync in VsyncMode::ALL {
        for vrr in [false, true] {
            for offered in offered_sets() {
                let a = select_playfield_present_mode(vsync, vrr, &offered);
                let b = select_playfield_present_mode(vsync, vrr, &offered);
                assert_eq!(a, b);
                assert_eq!(a.clone(), b);
            }
        }
    }
}

fn subset() -> impl Strategy<Value = Vec<M>> {
    proptest::collection::vec(any::<bool>(), 6).prop_flat_map(|mask| {
        let set: Vec<M> = ALL_MODES
            .iter()
            .zip(&mask)
            .filter(|(_, on)| **on)
            .map(|(m, _)| *m)
            .collect();
        Just(set).prop_shuffle()
    })
}

fn vsync() -> impl Strategy<Value = VsyncMode> {
    prop_oneof![
        Just(VsyncMode::On),
        Just(VsyncMode::Off),
        Just(VsyncMode::Adaptive)
    ]
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 2048,
        rng_seed: RngSeed::Fixed(0x0535_5E1E_C7ED),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    /// Requirement 1: for any subset (any order) of the wgpu present modes
    /// and any vsync / vrr, `mode` is a concrete member of the subset, or
    /// Fifo when it has none; the full policy holds too.
    #[test]
    fn mode_is_always_offered(offered in subset(), v in vsync(), vrr in any::<bool>()) {
        let got = select_playfield_present_mode(v, vrr, &offered);
        let concrete: Vec<M> = offered
            .iter()
            .copied()
            .filter(|m| !matches!(m, M::AutoVsync | M::AutoNoVsync))
            .collect();
        if concrete.is_empty() {
            prop_assert_eq!(got.mode, M::Fifo);
        } else {
            prop_assert!(concrete.contains(&got.mode), "{:?} not in {:?}", got.mode, offered);
        }
        check(v, vrr, &offered, &got);
        prop_assert_eq!(select_playfield_present_mode(v, vrr, &offered), got);
    }
}

/// Requirement 6: secondary displays keep their present behaviour: a
/// backglass / score surface offering a non-blocking mode is drawn directly
/// with it, otherwise it gets its own presenter thread; the playfield is
/// always drawn directly (the plan the pacing settings never touch).
#[test]
fn secondary_surfaces_keep_their_plan() {
    use pin_app::orchestrator::{SurfacePlan, is_blocking_mode, plan_surface};
    use pin_render::gpu::SurfaceOptions;
    use pin_render::topology::SurfaceRole;
    let formats = [wgpu::TextureFormat::Bgra8Unorm];
    let opts = SurfaceOptions {
        vrr: false,
        force_presenter_thread: false,
    };
    for role in [SurfaceRole::Backglass, SurfaceRole::Score] {
        for offered in offered_sets() {
            let plan = plan_surface(role, &formats, &offered, opts);
            let non_blocking = offered.contains(&M::Mailbox) || offered.contains(&M::Immediate);
            match plan {
                SurfacePlan::Direct(m) => {
                    assert!(
                        non_blocking && !is_blocking_mode(m),
                        "{role:?} {offered:?}: {plan:?}"
                    );
                }
                SurfacePlan::Presenter(m) => {
                    assert!(is_blocking_mode(m), "{role:?} {offered:?}: {plan:?}");
                }
                SurfacePlan::Unsupported => panic!("{role:?} {offered:?}: unsupported"),
            }
        }
    }
    for offered in offered_sets() {
        assert!(
            matches!(
                plan_surface(SurfaceRole::Playfield, &formats, &offered, opts),
                SurfacePlan::Direct(_)
            ),
            "{offered:?}"
        );
    }
}
