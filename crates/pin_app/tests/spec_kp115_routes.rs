//! #115 KP-034 spec tests (Independent Tester), GPU-free: the
//! picture-in-picture option of the backbox displays (SPEC §7.1
//! REQ-VIEW-002: "The picture-in-picture layout of Subphase 1.3 stays
//! available as an option and is off by default") and multi-monitor
//! cabinet mode (REQ-VIEW-003: "keeps dedicated windows for the backglass
//! and the score display").
//!
//! Black-box against the pinned `pin_app::orchestrator::filter_pip_routes`
//! (`dedicated` routes always kept; a PiP kept iff `show_pip` or its role's
//! display is not on the backbox; Playfield-role routes kept; order
//! preserved), `routes_for_window`, `TableRenderOptions::backbox_displays`
//! and `AppConfig::topology_mode`. Property tests run on a fixed seed.

#![allow(clippy::field_reassign_with_default)]

use pin_app::orchestrator::{TableRenderOptions, filter_pip_routes, routes_for_window};
use pin_app::ui::{AppConfig, DisplayMode};
use pin_render::displays::DisplayRoute;
use pin_render::topology::{DisplayInfo, Rect, SurfaceRole, TopologyMode, plan_topology};
use proptest::prelude::*;
use proptest::test_runner::{Config, RngAlgorithm, TestRng, TestRunner};

/// The pinned rule, written from the brief: whether `filter_pip_routes`
/// keeps `r`.
fn kept_by_rule(r: &DisplayRoute, show_pip: bool, backbox: (bool, bool)) -> bool {
    if r.dedicated {
        return true;
    }
    match r.role {
        SurfaceRole::Playfield => true,
        SurfaceRole::Backglass => show_pip || !backbox.0,
        SurfaceRole::Score => show_pip || !backbox.1,
    }
}

fn role() -> impl Strategy<Value = SurfaceRole> {
    prop_oneof![
        Just(SurfaceRole::Playfield),
        Just(SurfaceRole::Backglass),
        Just(SurfaceRole::Score),
    ]
}

fn route() -> impl Strategy<Value = DisplayRoute> {
    (
        role(),
        0usize..4,
        (-4000i32..4000, -4000i32..4000, 0u32..8000, 0u32..8000),
        any::<bool>(),
    )
        .prop_map(|(role, window, (x, y, w, h), dedicated)| DisplayRoute {
            role,
            window,
            viewport: Rect::new(x, y, w, h),
            dedicated,
        })
}

fn runner(seed: u8, cases: u32) -> TestRunner {
    TestRunner::new_with_rng(
        Config {
            cases,
            failure_persistence: None,
            ..Config::default()
        },
        TestRng::from_seed(RngAlgorithm::ChaCha, &[seed; 32]),
    )
}

/// REQ-VIEW-002 (deliverable 7, property): for every `show_pip`, backbox
/// pair, and route list of length 0..8 (any role, dedicated flag, window
/// and viewport), `filter_pip_routes` returns exactly the input routes the
/// pinned rule keeps, in their input order, with every field unchanged:
/// dedicated routes and Playfield-role routes always; a Backglass PiP iff
/// `show_pip || !backbox.0`; a Score PiP iff `show_pip || !backbox.1`. The
/// function is deterministic (two calls agree).
#[test]
fn req_view_002_filter_pip_routes_property() {
    let strat = (
        proptest::collection::vec(route(), 0..8),
        any::<bool>(),
        any::<(bool, bool)>(),
    );
    runner(0x73, 2048)
        .run(&strat, |(routes, show_pip, backbox)| {
            let want: Vec<DisplayRoute> = routes
                .iter()
                .copied()
                .filter(|r| kept_by_rule(r, show_pip, backbox))
                .collect();
            let got = filter_pip_routes(routes.clone(), show_pip, backbox);
            prop_assert_eq!(&got, &want, "show_pip {} backbox {:?}", show_pip, backbox);
            let again = filter_pip_routes(routes.clone(), show_pip, backbox);
            prop_assert_eq!(&again, &got, "not deterministic");
            // Every dedicated route survives, in order.
            let ded_in: Vec<_> = routes.iter().filter(|r| r.dedicated).collect();
            let ded_out: Vec<_> = got.iter().filter(|r| r.dedicated).collect();
            prop_assert_eq!(ded_in, ded_out);
            // With show_pip every route survives unchanged.
            if show_pip {
                prop_assert_eq!(&got, &routes);
            }
            Ok(())
        })
        .unwrap();
}

/// REQ-VIEW-002 (deliverable 7): an empty list stays empty for every
/// `show_pip` and backbox pair.
#[test]
fn req_view_002_filter_pip_routes_empty_input() {
    for show_pip in [false, true] {
        for bb in [(false, false), (false, true), (true, false), (true, true)] {
            assert!(filter_pip_routes(Vec::new(), show_pip, bb).is_empty());
        }
    }
}

/// REQ-VIEW-002 (deliverable 7, example; PiP off by default): for a window
/// whose own role is the score display with a backglass PiP and a score
/// PiP, `routes_for_window` gives one dedicated route then two PiP routes;
/// the default (`show_pip = false`, both displays on the backbox) removes
/// exactly the two PiPs and keeps the dedicated one; `show_pip = true`
/// keeps all three; each display not on the backbox keeps its own PiP. The
/// single-window playfield window (playfield first, two PiPs) keeps no
/// route by default and both with `show_pip`.
#[test]
fn req_view_002_filter_pip_routes_default_removes_the_two_pips() {
    let size = (1920u32, 1080u32);
    let viewports = [
        (SurfaceRole::Score, Rect::new(0, 0, 1920, 1080)),
        (SurfaceRole::Backglass, Rect::new(1440, 0, 480, 360)),
        (SurfaceRole::Score, Rect::new(1440, 960, 480, 120)),
    ];
    let routes = routes_for_window(1, &viewports, size, size);
    assert_eq!(routes.len(), 3, "{routes:?}");
    assert!(routes[0].dedicated && !routes[1].dedicated && !routes[2].dedicated);
    let default_cfg = AppConfig::default();
    assert!(!default_cfg.show_pip, "PiP is off by default");
    let kept = filter_pip_routes(routes.clone(), default_cfg.show_pip, (true, true));
    assert_eq!(kept, vec![routes[0]]);
    assert_eq!(
        filter_pip_routes(routes.clone(), true, (true, true)),
        routes
    );
    assert_eq!(
        filter_pip_routes(routes.clone(), false, (false, true)),
        vec![routes[0], routes[1]]
    );
    assert_eq!(
        filter_pip_routes(routes.clone(), false, (true, false)),
        vec![routes[0], routes[2]]
    );
    assert_eq!(
        filter_pip_routes(routes.clone(), false, (false, false)),
        routes
    );

    let single = [
        (SurfaceRole::Playfield, Rect::new(0, 0, 1920, 1080)),
        (SurfaceRole::Backglass, Rect::new(1440, 0, 480, 360)),
        (SurfaceRole::Score, Rect::new(1440, 960, 480, 120)),
    ];
    let pf = routes_for_window(0, &single, size, size);
    assert_eq!(pf.len(), 2, "{pf:?}");
    assert!(pf.iter().all(|r| !r.dedicated));
    assert!(filter_pip_routes(pf.clone(), false, (true, true)).is_empty());
    assert_eq!(filter_pip_routes(pf.clone(), true, (true, true)), pf);
}

fn display(index: usize, x: i32) -> DisplayInfo {
    DisplayInfo {
        index,
        bounds: Rect::new(x, 0, 1920, 1080),
        refresh_hz: 60.0,
        content_scale: 1.0,
    }
}

/// The routes of every window of a cabinet-mode plan, as the app builds
/// them (`routes_for_window` on each window's viewports, the window's own
/// role first).
fn cabinet_routes(backglass: Option<usize>, score: Option<usize>) -> Vec<DisplayRoute> {
    let displays = [display(0, 0), display(1, 1920), display(2, 3840)];
    let plan = plan_topology(
        &displays,
        &TopologyMode::Cabinet {
            playfield: 0,
            backglass,
            score,
        },
    )
    .unwrap_or_else(|e| panic!("plan_topology: {e:?}"));
    let mut out = Vec::new();
    for (i, w) in plan.windows.iter().enumerate() {
        let size = (w.bounds.w, w.bounds.h);
        out.extend(routes_for_window(i, &w.viewports, size, size));
    }
    out
}

/// REQ-VIEW-003 (deliverable 8): multi-monitor cabinet mode keeps dedicated
/// windows for the backglass and the score display: for every cabinet plan
/// (backglass and score on their own displays or not), the dedicated
/// routes built by `routes_for_window` (the window's own role first) all
/// survive `filter_pip_routes` for every `show_pip` and every backbox pair,
/// and a plan giving both displays their own windows has one dedicated
/// route per display.
#[test]
fn req_view_003_cabinet_mode_keeps_dedicated_routes() {
    for (bg, sc) in [
        (Some(1), Some(2)),
        (Some(1), None),
        (None, Some(1)),
        (None, None),
    ] {
        let routes = cabinet_routes(bg, sc);
        let dedicated: Vec<DisplayRoute> = routes.iter().copied().filter(|r| r.dedicated).collect();
        if bg.is_some() && sc.is_some() {
            let roles: Vec<SurfaceRole> = dedicated.iter().map(|r| r.role).collect();
            assert!(
                roles.contains(&SurfaceRole::Backglass) && roles.contains(&SurfaceRole::Score),
                "both displays get their own windows: {routes:?}"
            );
        }
        assert_eq!(
            dedicated.len(),
            usize::from(bg.is_some()) + usize::from(sc.is_some()),
            "{bg:?} {sc:?}: {routes:?}"
        );
        for show_pip in [false, true] {
            for bb in [(false, false), (false, true), (true, false), (true, true)] {
                let got = filter_pip_routes(routes.clone(), show_pip, bb);
                let got_ded: Vec<DisplayRoute> =
                    got.iter().copied().filter(|r| r.dedicated).collect();
                assert_eq!(
                    got_ded, dedicated,
                    "{bg:?} {sc:?} show_pip {show_pip} backbox {bb:?}"
                );
            }
        }
    }
}

/// REQ-VIEW-003 (deliverable 8): the multi-mode topology of `AppConfig`
/// (`display_mode = Multi`, monitors set or not) and the single-window one
/// do not depend on `show_pip`: `topology_mode()` is equal for `show_pip`
/// true and false.
#[test]
fn req_view_003_topology_mode_ignores_show_pip() {
    for mode in [DisplayMode::Single, DisplayMode::Multi] {
        for (bg, sc) in [
            (None, None),
            (Some(1), Some(2)),
            (Some(2), None),
            (None, Some(1)),
        ] {
            let mut a = AppConfig::default();
            a.display_mode = mode;
            a.backglass_display = bg;
            a.score_display_monitor = sc;
            let mut b = a.clone();
            a.show_pip = false;
            b.show_pip = true;
            assert_eq!(
                a.topology_mode(),
                b.topology_mode(),
                "{mode:?} {bg:?} {sc:?}"
            );
        }
    }
}

/// REQ-VIEW-002 (pinned item a): `TableRenderOptions::default()` draws the
/// displays on the backbox.
#[test]
fn req_view_002_render_options_default_draws_backbox_displays() {
    assert!(TableRenderOptions::default().backbox_displays);
}
