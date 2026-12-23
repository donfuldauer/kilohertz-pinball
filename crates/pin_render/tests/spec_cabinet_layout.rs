//! #539 KP-242 Independent Tester spec tests: cabinet layout presets, the
//! layout suggestion from connected displays, the EDID physical-size parser
//! and topology plans with per-role transforms (`pin_render::topology`).
//!
//! Written from the brief's fixed API and rules alone (black box):
//! - Requirement 1: `LAYOUT_PRESETS` (five presets as data, in a fixed order).
//! - Requirement 2: `suggest_layout` heuristics (size key, ranking, ties,
//!   preset choice, transforms) and `LayoutSuggestion::topology_mode`.
//! - Requirement 3: `edid_physical_size_mm` (header, checksum, cm -> mm) and
//!   its bounded random-bytes run (R11).
//! - Requirement 4: `plan_assignments` (one window per assigned role, the
//!   role's transform on its window, missing roles as PiPs, the same errors
//!   as `plan_topology`).
//!
//! GPU-free, no sleeping, no wall-clock assertions (R5, R6).

use pin_render::topology::{
    DEFAULT_BACKGLASS_PIP, DEFAULT_SCORE_PIP, DisplayInfo, DisplayReport, LAYOUT_PRESETS,
    LayoutSuggestion, Rect, RoleAssignment, RoleTransform, Rotation, SurfaceRole, TopologyError,
    TopologyMode, TopologyPlan, edid_physical_size_mm, parse_mock_displays, plan_assignments,
    plan_topology, preset_by_id, suggest_layout,
};
use proptest::prelude::*;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

const ROLES: [SurfaceRole; 3] = [
    SurfaceRole::Playfield,
    SurfaceRole::Backglass,
    SurfaceRole::Score,
];

const ROTATIONS: [Rotation; 4] = [
    Rotation::Deg0,
    Rotation::Deg90,
    Rotation::Deg180,
    Rotation::Deg270,
];

const IDS: [&str; 5] = [
    "single",
    "cabinet2_landscape",
    "cabinet2_portrait",
    "cabinet3_landscape",
    "cabinet3_portrait",
];

fn rect(x: i32, y: i32, w: u32, h: u32) -> Rect {
    Rect { x, y, w, h }
}

fn info(index: usize, bounds: Rect) -> DisplayInfo {
    DisplayInfo {
        index,
        bounds,
        refresh_hz: 60.0,
        content_scale: 1.0,
    }
}

/// A display report at `index` with pixel size `w x h` placed at `x`.
fn rep(index: usize, x: i32, w: u32, h: u32, physical_mm: Option<[f32; 2]>) -> DisplayReport {
    DisplayReport {
        info: info(index, rect(x, 0, w, h)),
        physical_mm,
    }
}

fn tf(rotation: Rotation, mirror: bool) -> RoleTransform {
    RoleTransform { rotation, mirror }
}

fn none() -> RoleTransform {
    tf(Rotation::Deg0, false)
}

fn ra(role: SurfaceRole, display: usize, transform: RoleTransform) -> RoleAssignment {
    RoleAssignment {
        role,
        display,
        transform,
    }
}

/// The expected suggestion: preset id and `(role, display index, rotation)`
/// in playfield, backglass, score order (no mirror in any preset default).
fn expect(
    displays: &[DisplayReport],
    id: &str,
    want: &[(SurfaceRole, usize, Rotation)],
    ctx: &str,
) -> LayoutSuggestion {
    let s = suggest_layout(displays).unwrap_or_else(|| panic!("{ctx}: no suggestion"));
    assert_eq!(s.preset.id, id, "{ctx}: preset");
    let want: Vec<RoleAssignment> = want
        .iter()
        .map(|&(role, d, r)| ra(role, d, tf(r, false)))
        .collect();
    assert_eq!(&s.assignments[..], &want[..], "{ctx}: assignments");
    // Transforms are the preset's defaults per role (heuristic rule 5).
    for a in s.assignments.iter() {
        assert_eq!(a.transform, s.preset.default_transform(a.role), "{ctx}");
    }
    s
}

const P: SurfaceRole = SurfaceRole::Playfield;
const B: SurfaceRole = SurfaceRole::Backglass;
const S: SurfaceRole = SurfaceRole::Score;

// ---------------------------------------------------------------------------
// Requirement 1: presets as data
// ---------------------------------------------------------------------------

/// Requirement 1: exactly five presets, ids in the fixed order, display
/// counts 1, 2, 2, 3, 3 consistent with the backglass and score flags.
#[test]
fn req1_presets_ids_order_and_display_counts() {
    assert_eq!(LAYOUT_PRESETS.len(), 5);
    let ids: Vec<&str> = LAYOUT_PRESETS.iter().map(|p| p.id).collect();
    assert_eq!(ids, IDS);
    let counts: Vec<usize> = LAYOUT_PRESETS.iter().map(|p| p.display_count()).collect();
    assert_eq!(counts, [1, 2, 2, 3, 3]);
    let flags: Vec<(bool, bool)> = LAYOUT_PRESETS
        .iter()
        .map(|p| (p.backglass, p.score))
        .collect();
    assert_eq!(
        flags,
        [
            (false, false),
            (true, false),
            (true, false),
            (true, true),
            (true, true)
        ]
    );
    for p in LAYOUT_PRESETS.iter() {
        assert!(!p.name.is_empty(), "{}: empty name", p.id);
        assert_eq!(
            p.display_count(),
            1 + usize::from(p.backglass) + usize::from(p.score),
            "{}",
            p.id
        );
    }
    let mut names: Vec<&str> = LAYOUT_PRESETS.iter().map(|p| p.name).collect();
    names.sort_unstable();
    names.dedup();
    assert_eq!(names.len(), 5, "preset names are distinct");
}

/// Requirement 1: the playfield default is a quarter turn for the two
/// landscape presets and none for the others; no mirror anywhere; the other
/// roles default to no transform; `playfield_rotation` agrees.
#[test]
fn req1_default_transforms() {
    for p in LAYOUT_PRESETS.iter() {
        let want = if p.id.ends_with("_landscape") {
            Rotation::Deg90
        } else {
            Rotation::Deg0
        };
        assert_eq!(p.default_transform(P), tf(want, false), "{}", p.id);
        assert_eq!(p.playfield_rotation, want, "{}", p.id);
        assert_eq!(p.default_transform(B), none(), "{}", p.id);
        assert_eq!(p.default_transform(S), none(), "{}", p.id);
        for r in ROLES {
            assert!(!p.default_transform(r).mirror, "{} {r:?}", p.id);
        }
    }
    assert_eq!(RoleTransform::default(), none());
    assert_eq!(Rotation::default(), Rotation::Deg0);
}

/// Requirement 1: `preset_by_id` finds each id (the same static entry) and
/// nothing else, including near misses.
#[test]
fn req1_preset_by_id() {
    for (i, id) in IDS.iter().enumerate() {
        let p = preset_by_id(id).unwrap_or_else(|| panic!("{id}"));
        assert_eq!(p, &LAYOUT_PRESETS[i]);
    }
    for bad in [
        "",
        "custom",
        "Single",
        "single ",
        "cabinet2",
        "cabinet4_landscape",
        "cabinet3_portrait\0",
        "bogus",
    ] {
        assert!(preset_by_id(bad).is_none(), "{bad:?}");
    }
}

/// Requirement 1 (contract): `Rotation::degrees` and `from_degrees` are
/// inverse on 0/90/180/270 and `from_degrees` rejects everything else.
#[test]
fn req1_rotation_degrees() {
    let want = [0u16, 90, 180, 270];
    for (r, d) in ROTATIONS.iter().zip(want) {
        assert_eq!(r.degrees(), d);
        assert_eq!(Rotation::from_degrees(d), Some(*r));
    }
    for d in [1u16, 45, 89, 91, 360, 450, 65535] {
        assert_eq!(Rotation::from_degrees(d), None, "{d}");
    }
}

proptest! {
    /// Requirement 1 (contract): `from_degrees` accepts exactly the four
    /// right angles below a full turn.
    #[test]
    fn req1_from_degrees_any(d in any::<u16>()) {
        let r = Rotation::from_degrees(d);
        prop_assert_eq!(r.is_some(), d % 90 == 0 && d < 360);
        if let Some(r) = r {
            prop_assert_eq!(r.degrees(), d);
        }
    }
}

// ---------------------------------------------------------------------------
// Requirement 2: suggestion heuristics (table-driven)
// ---------------------------------------------------------------------------

/// Requirement 2: one 1080p display -> "single", playfield on it, no turn.
#[test]
fn req2_one_landscape_display() {
    let d = [rep(0, 0, 1920, 1080, None)];
    expect(&d, "single", &[(P, 0, Rotation::Deg0)], "one 1080p");
}

/// Requirement 2: one portrait display -> "single", no turn.
#[test]
fn req2_one_portrait_display() {
    let d = [rep(4, 0, 1080, 1920, None)];
    expect(&d, "single", &[(P, 4, Rotation::Deg0)], "one portrait");
}

/// Requirement 2: 4K portrait + 1080p landscape -> "cabinet2_portrait", the
/// 4K panel is the playfield (largest), the 1080p the backglass.
#[test]
fn req2_4k_portrait_and_1080p() {
    let d = [rep(0, 0, 2160, 3840, None), rep(1, 2160, 1920, 1080, None)];
    expect(
        &d,
        "cabinet2_portrait",
        &[(P, 0, Rotation::Deg0), (B, 1, Rotation::Deg0)],
        "4K portrait + 1080p",
    );
    // The same with the slice order swapped: the size ranking decides.
    let d = [rep(0, 0, 1920, 1080, None), rep(1, 1920, 2160, 3840, None)];
    expect(
        &d,
        "cabinet2_portrait",
        &[(P, 1, Rotation::Deg0), (B, 0, Rotation::Deg0)],
        "1080p + 4K portrait",
    );
}

/// Requirement 2: 4K landscape + 1080p -> "cabinet2_landscape" with the
/// playfield turned a quarter turn.
#[test]
fn req2_4k_landscape_and_1080p() {
    let d = [rep(0, 0, 3840, 2160, None), rep(1, 3840, 1920, 1080, None)];
    expect(
        &d,
        "cabinet2_landscape",
        &[(P, 0, Rotation::Deg90), (B, 1, Rotation::Deg0)],
        "4K landscape + 1080p",
    );
}

/// Requirement 2: 4K portrait + 1080p + 1920x480 strip -> three displays,
/// the strip is the score display.
#[test]
fn req2_three_displays_strip_is_score() {
    let d = [
        rep(0, 0, 2160, 3840, None),
        rep(1, 2160, 1920, 1080, None),
        rep(2, 2160, 1920, 480, None),
    ];
    expect(
        &d,
        "cabinet3_portrait",
        &[
            (P, 0, Rotation::Deg0),
            (B, 1, Rotation::Deg0),
            (S, 2, Rotation::Deg0),
        ],
        "4K portrait + 1080p + strip",
    );
}

/// Requirement 2: displays out of order in the slice with non-contiguous
/// `DisplayInfo::index`: the assignment uses `index`, not slice position.
#[test]
fn req2_out_of_order_non_contiguous_indices() {
    let d = [
        rep(7, 3840, 1920, 1080, None),
        rep(3, 5760, 1920, 480, None),
        rep(12, 0, 3840, 2160, None),
    ];
    expect(
        &d,
        "cabinet3_landscape",
        &[
            (P, 12, Rotation::Deg90),
            (B, 7, Rotation::Deg0),
            (S, 3, Rotation::Deg0),
        ],
        "out of order",
    );
}

/// Requirement 2 (negative control for the size key): every display reports
/// a physical size and the physical ranking differs from the pixel ranking:
/// the physical area wins.
#[test]
fn req2_physical_area_wins_when_all_report() {
    // A: 4K but physically small (a 27" panel); B: 1080p but a 49" panel.
    let d = [
        rep(0, 0, 3840, 2160, Some([597.0, 336.0])),
        rep(1, 3840, 1920, 1080, Some([1085.0, 610.0])),
    ];
    expect(
        &d,
        "cabinet2_landscape",
        &[(P, 1, Rotation::Deg90), (B, 0, Rotation::Deg0)],
        "physical ranking",
    );
    // Three displays, physical order B > C > A against pixel order A > B > C;
    // B is portrait, so the preset is portrait.
    let d = [
        rep(0, 0, 3840, 2160, Some([300.0, 170.0])),
        rep(1, 3840, 1080, 1920, Some([680.0, 1210.0])),
        rep(2, 4920, 1280, 720, Some([700.0, 400.0])),
    ];
    expect(
        &d,
        "cabinet3_portrait",
        &[
            (P, 1, Rotation::Deg0),
            (B, 2, Rotation::Deg0),
            (S, 0, Rotation::Deg0),
        ],
        "physical ranking, three",
    );
}

/// Requirement 2: one display without a physical size -> the pixel area is
/// the size key for all displays.
#[test]
fn req2_pixel_area_wins_when_one_is_missing() {
    let d = [
        rep(0, 0, 3840, 2160, None),
        rep(1, 3840, 1920, 1080, Some([1085.0, 610.0])),
    ];
    expect(
        &d,
        "cabinet2_landscape",
        &[(P, 0, Rotation::Deg90), (B, 1, Rotation::Deg0)],
        "pixel ranking (A missing)",
    );
    let d = [
        rep(0, 0, 3840, 2160, Some([597.0, 336.0])),
        rep(1, 3840, 1920, 1080, Some([1085.0, 610.0])),
        rep(2, 5760, 1920, 480, None),
    ];
    expect(
        &d,
        "cabinet3_landscape",
        &[
            (P, 0, Rotation::Deg90),
            (B, 1, Rotation::Deg0),
            (S, 2, Rotation::Deg0),
        ],
        "pixel ranking (strip missing)",
    );
}

/// Requirement 2: ties go to the lower slice position (not the lower index).
#[test]
fn req2_ties_lower_slice_position_wins() {
    let d = [rep(5, 0, 1920, 1080, None), rep(2, 1920, 1920, 1080, None)];
    expect(
        &d,
        "cabinet2_landscape",
        &[(P, 5, Rotation::Deg90), (B, 2, Rotation::Deg0)],
        "pixel tie",
    );
    // Same pixel area, different shape: still a tie; the first is playfield
    // and decides the suffix (portrait here).
    let d = [
        rep(9, 0, 1080, 1920, None),
        rep(1, 1080, 1920, 1080, None),
        rep(0, 3000, 1920, 1080, None),
    ];
    expect(
        &d,
        "cabinet3_portrait",
        &[
            (P, 9, Rotation::Deg0),
            (B, 1, Rotation::Deg0),
            (S, 0, Rotation::Deg0),
        ],
        "three-way pixel tie",
    );
    // A physical tie.
    let d = [
        rep(3, 0, 1920, 1080, Some([500.0, 300.0])),
        rep(1, 1920, 3840, 2160, Some([300.0, 500.0])),
    ];
    expect(
        &d,
        "cabinet2_landscape",
        &[(P, 3, Rotation::Deg90), (B, 1, Rotation::Deg0)],
        "physical tie",
    );
}

/// Requirement 2: five displays -> only the three largest are assigned.
#[test]
fn req2_five_displays_three_assigned() {
    let d = [
        rep(0, 0, 1280, 720, None),
        rep(1, 1280, 2560, 1440, None),
        rep(2, 3840, 800, 600, None),
        rep(3, 4640, 1440, 2560, None),
        rep(4, 6080, 1920, 1200, None),
    ];
    // Pixel areas: 1 and 3 tie (3 686 400) -> 1 first; then 4 (2 304 000).
    expect(
        &d,
        "cabinet3_landscape",
        &[
            (P, 1, Rotation::Deg90),
            (B, 3, Rotation::Deg0),
            (S, 4, Rotation::Deg0),
        ],
        "five displays",
    );
}

/// The second report for display 7 would win on area and switch the
/// orientation if duplicate indices were resolved after ranking.
#[test]
fn req2_first_report_for_each_index_counts() {
    let d = [
        rep(7, -1280, 1280, 720, None),
        rep(3, 0, 1920, 1080, None),
        rep(7, 1920, 2160, 3840, None),
    ];
    let suggestion = expect(
        &d,
        "cabinet2_landscape",
        &[(P, 3, Rotation::Deg90), (B, 7, Rotation::Deg0)],
        "later duplicate is larger",
    );
    assert_eq!(suggestion.display_of(P), Some(3));
    assert_eq!(suggestion.display_of(B), Some(7));
    assert_eq!(suggestion.display_of(S), None);
}

/// Requirement 2: no displays -> no suggestion.
#[test]
fn req2_empty_is_none() {
    assert!(suggest_layout(&[]).is_none());
}

/// Requirement 2 (R11): zero-sized and huge values never panic, and what is
/// suggested still assigns distinct displays from the input.
#[test]
fn req2_zero_and_huge_values_never_panic() {
    let weird = [
        Some([0.0f32, 0.0]),
        Some([f32::NAN, 10.0]),
        Some([f32::INFINITY, f32::INFINITY]),
        Some([-500.0, 300.0]),
        Some([f32::MAX, f32::MAX]),
        Some([f32::MIN_POSITIVE, 1e-30]),
        None,
    ];
    let sizes = [
        (0u32, 0u32),
        (0, 1080),
        (u32::MAX, u32::MAX),
        (u32::MAX, 1),
        (1, 1),
    ];
    for (i, &(w, h)) in sizes.iter().enumerate() {
        for (j, ph) in weird.iter().enumerate() {
            let d = [
                rep(usize::MAX - i, i32::MAX, w, h, *ph),
                rep(j, i32::MIN, 1920, 1080, weird[(j + i) % weird.len()]),
                rep(usize::MAX, 0, h, w, *ph),
            ];
            for n in 1..=3 {
                let s = suggest_layout(&d[..n]).expect("non-empty input");
                check_valid(&d[..n], &s);
                assert_eq!(suggest_layout(&d[..n]).as_ref().map(desc), Some(desc(&s)));
            }
        }
    }
}

/// Requirement 2: `topology_mode()` of "single" is a single-monitor mode
/// with the default PiPs; of the others a cabinet mode with the assigned
/// display indices.
#[test]
fn req2_topology_mode() {
    let s = suggest_layout(&[rep(6, 0, 1920, 1080, None)]).unwrap();
    match s.topology_mode() {
        TopologyMode::SingleMonitor {
            display,
            backglass,
            score,
        } => {
            assert_eq!(display, 6);
            assert_eq!(
                format!("{backglass:?}"),
                format!("{DEFAULT_BACKGLASS_PIP:?}")
            );
            assert_eq!(format!("{score:?}"), format!("{DEFAULT_SCORE_PIP:?}"));
        }
        other => panic!("single gave {other:?}"),
    }
    let s = suggest_layout(&[rep(7, 0, 3840, 2160, None), rep(2, 3840, 1920, 1080, None)]).unwrap();
    match s.topology_mode() {
        TopologyMode::Cabinet {
            playfield,
            backglass,
            score,
        } => assert_eq!((playfield, backglass, score), (7, Some(2), None)),
        other => panic!("cabinet2 gave {other:?}"),
    }
    let s = suggest_layout(&[
        rep(1, 0, 1920, 480, None),
        rep(8, 1920, 3840, 2160, None),
        rep(3, 5760, 1920, 1080, None),
    ])
    .unwrap();
    match s.topology_mode() {
        TopologyMode::Cabinet {
            playfield,
            backglass,
            score,
        } => assert_eq!((playfield, backglass, score), (8, Some(3), Some(1))),
        other => panic!("cabinet3 gave {other:?}"),
    }
}

/// Requirement 2: a cabinet suggestion's topology mode plans (with
/// `plan_topology`) one window per assigned role, on the assigned displays.
#[test]
fn req2_topology_mode_plans() {
    let d = [
        rep(0, 0, 2160, 3840, None),
        rep(1, 2160, 1920, 1080, None),
        rep(2, 2160, 1920, 480, None),
    ];
    let s = suggest_layout(&d).unwrap();
    let infos: Vec<DisplayInfo> = d.iter().map(|r| r.info).collect();
    let plan = plan_topology(&infos, &s.topology_mode()).expect("plan");
    assert_eq!(plan.windows.len(), 3);
}

/// A comparable description of a suggestion.
fn desc(s: &LayoutSuggestion) -> (String, Vec<RoleAssignment>) {
    (s.preset.id.to_owned(), s.assignments.to_vec())
}

/// Structural invariants of any suggestion for `d` (requirement 2): roles
/// in playfield, backglass, score order; distinct assigned displays, each
/// present in the input; the preset's display count; default transforms.
/// With distinct input indices exactly `min(len, 3)` roles are assigned; a
/// hostile input repeating an index may assign fewer (never a display twice).
fn check_valid(d: &[DisplayReport], s: &LayoutSuggestion) {
    let mut distinct: Vec<usize> = d.iter().map(|r| r.info.index).collect();
    distinct.sort_unstable();
    distinct.dedup();
    let n = s.assignments.len();
    if distinct.len() == d.len() {
        assert_eq!(n, d.len().min(3), "{s:?}");
    } else {
        assert!((1..=distinct.len().min(3)).contains(&n), "{s:?}");
    }
    assert_eq!(s.preset.display_count(), n, "{s:?}");
    assert!(LAYOUT_PRESETS.iter().any(|p| p == s.preset));
    for (k, a) in s.assignments.iter().enumerate() {
        assert_eq!(a.role, ROLES[k], "role order");
        assert!(
            distinct.contains(&a.display),
            "display {} not in the input",
            a.display
        );
        assert_eq!(a.transform, s.preset.default_transform(a.role));
        assert!(
            s.assignments[..k].iter().all(|b| b.display != a.display),
            "display {} assigned twice: {s:?}",
            a.display
        );
    }
}

/// Reference model of the fixed heuristics (rules 2 to 4), for the property
/// test: the slice positions of playfield, backglass, score.
fn model(d: &[DisplayReport]) -> Vec<usize> {
    let all_phys = d.iter().all(|r| r.physical_mm.is_some());
    let key = |r: &DisplayReport| -> f64 {
        if all_phys {
            let p = r.physical_mm.unwrap();
            f64::from(p[0]) * f64::from(p[1])
        } else {
            f64::from(r.info.bounds.w) * f64::from(r.info.bounds.h)
        }
    };
    let mut pos: Vec<usize> = (0..d.len()).collect();
    pos.sort_by(|&a, &b| {
        key(&d[b])
            .partial_cmp(&key(&d[a]))
            .expect("finite keys in the model")
            .then(a.cmp(&b))
    });
    pos.truncate(3);
    pos
}

fn arb_display(phys: bool) -> impl Strategy<Value = (u32, u32, Option<[f32; 2]>)> {
    let p = if phys {
        prop::option::of((1.0f32..3000.0, 1.0f32..3000.0).prop_map(|(a, b)| [a, b])).boxed()
    } else {
        Just(None).boxed()
    };
    (1u32..8000, 1u32..8000, p)
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Requirement 2 (property): deterministic, never panics, assigned
    /// displays distinct and present in the input, and the result matches
    /// the reference model of the fixed heuristics (sizes with finite,
    /// positive values; indices distinct but shuffled).
    #[test]
    fn req2_property_matches_model(
        ds in prop::collection::vec(arb_display(true), 1..7),
        perm_seed in any::<u64>(),
    ) {
        let mut idx: Vec<usize> = (0..ds.len()).map(|i| i * 3 + 1).collect();
        let mut s = perm_seed;
        for i in (1..idx.len()).rev() {
            s = s.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            idx.swap(i, (s >> 33) as usize % (i + 1));
        }
        let d: Vec<DisplayReport> = ds
            .iter()
            .enumerate()
            .map(|(i, &(w, h, p))| rep(idx[i], i as i32 * 8000, w, h, p))
            .collect();
        let a = suggest_layout(&d).expect("non-empty");
        let b = suggest_layout(&d).expect("non-empty");
        prop_assert_eq!(desc(&a), desc(&b));
        check_valid(&d, &a);
        let want = model(&d);
        let got: Vec<usize> = a.assignments.iter().map(|x| x.display).collect();
        let want_idx: Vec<usize> = want.iter().map(|&p| d[p].info.index).collect();
        prop_assert_eq!(got, want_idx);
        let pf = d[want[0]].info.bounds;
        let id = match (d.len(), pf.h > pf.w) {
            (1, _) => "single",
            (2, false) => "cabinet2_landscape",
            (2, true) => "cabinet2_portrait",
            (_, false) => "cabinet3_landscape",
            (_, true) => "cabinet3_portrait",
        };
        prop_assert_eq!(a.preset.id, id);
    }

    /// Requirement 2 (R11 property): arbitrary sizes, physical values
    /// (including NaN, infinities, negatives) and indices never panic, and
    /// the result is deterministic and structurally valid.
    #[test]
    fn req2_property_never_panics(
        ds in prop::collection::vec(
            (any::<usize>(), any::<i32>(), any::<u32>(), any::<u32>(),
             prop::option::of((any::<f32>(), any::<f32>()))),
            0..10,
        ),
    ) {
        let d: Vec<DisplayReport> = ds
            .iter()
            .map(|&(i, x, w, h, p)| rep(i, x, w, h, p.map(|(a, b)| [a, b])))
            .collect();
        let a = suggest_layout(&d);
        prop_assert_eq!(a.is_none(), d.is_empty());
        if let Some(a) = a {
            check_valid(&d, &a);
            prop_assert_eq!(Some(desc(&a)), suggest_layout(&d).as_ref().map(desc));
        }
    }
}

// ---------------------------------------------------------------------------
// Requirement 3: EDID physical size
// ---------------------------------------------------------------------------

/// Mock reports exercise the same physical-unit and offset contract as a
/// real desktop. Reject an entire list if even one display is out of bounds.
#[test]
fn req3_mock_display_units_and_limits() {
    let reports = parse_mock_displays("3840x2160+0+0@120/951.9x535.4,1920x480+320+2160").unwrap();
    assert_eq!(reports.len(), 2);
    assert_eq!(reports[0].info.index, 0);
    assert_eq!(reports[0].info.bounds, rect(0, 0, 3840, 2160));
    assert_eq!(reports[0].info.content_scale, 1.0);
    assert_eq!(reports[0].info.refresh_hz, 120.0);
    assert_eq!(reports[0].physical_mm, Some([951.9, 535.4]));
    assert_eq!(reports[1].info.index, 1);
    assert_eq!(reports[1].info.bounds, rect(320, 2160, 1920, 480));
    assert_eq!(reports[1].info.refresh_hz, 60.0);
    assert_eq!(reports[1].physical_mm, None);
    let valid = "32768x1+0+0@1000/10000x1";
    assert_eq!(parse_mock_displays(&[valid; 8].join(",")).unwrap().len(), 8);
    assert!(parse_mock_displays(&[valid; 9].join(",")).is_err());
    assert!(parse_mock_displays(&format!("1x1+0+{}", "0".repeat(1024))).is_err());
    for bad in [
        "0x1080+0+0",
        "1x32769+0+0",
        "1920x1080+2147483648+0",
        "2x2+0+0@0",
        "2x2+0+0@1001",
        "2x2+0+0@NaN",
        "2x2+0+0/0x1",
        "2x2+0+0/10001x1",
        "2x2+0+0/100xinf",
    ] {
        assert!(
            parse_mock_displays(&format!("{valid},{bad}")).is_err(),
            "{bad}"
        );
    }
}

proptest! {
    /// The parser takes UTF-8. Exercise arbitrary bytes converted lossily as
    /// a full list and as trailing data after a valid first report.
    #[test]
    fn req3_mock_display_bytes_never_panic(bytes in prop::collection::vec(any::<u8>(), 0..1200)) {
        let text = String::from_utf8_lossy(&bytes);
        let _ = parse_mock_displays(&text);
        let _ = parse_mock_displays(&format!("1920x1080+0+0@60/500x300,{text}"));
    }
}

/// A valid 128-byte EDID base block with the given size in cm.
fn edid(w_cm: u8, h_cm: u8) -> [u8; 128] {
    let mut b = [0u8; 128];
    b[..8].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);
    b[8] = 0x10; // manufacturer id (arbitrary)
    b[9] = 0xAC;
    b[18] = 1; // EDID 1.4
    b[19] = 4;
    b[21] = w_cm;
    b[22] = h_cm;
    for (i, v) in b.iter_mut().enumerate().take(127).skip(23) {
        *v = (i as u8).wrapping_mul(37);
    }
    fix_checksum(&mut b);
    b
}

fn fix_checksum(b: &mut [u8]) {
    let sum = b[..127].iter().fold(0u8, |s, &v| s.wrapping_add(v));
    b[127] = 0u8.wrapping_sub(sum);
}

/// Requirement 3: a valid block gives the size in mm (cm x 10).
#[test]
fn req3_edid_valid_block() {
    assert_eq!(edid_physical_size_mm(&edid(95, 54)), Some([950.0, 540.0]));
    assert_eq!(edid_physical_size_mm(&edid(1, 1)), Some([10.0, 10.0]));
    assert_eq!(
        edid_physical_size_mm(&edid(255, 255)),
        Some([2550.0, 2550.0])
    );
    assert_eq!(edid_physical_size_mm(&edid(34, 60)), Some([340.0, 600.0]));
    // A base block followed by an extension block still holds the base size.
    let mut long = edid(60, 34).to_vec();
    long.extend(core::iter::repeat_n(0x5Au8, 128));
    assert_eq!(edid_physical_size_mm(&long), Some([600.0, 340.0]));
}

/// Requirement 3: wrong header, wrong checksum, zero size and short input
/// give `None`.
#[test]
fn req3_edid_invalid_blocks() {
    let good = edid(95, 54);
    for i in 0..8 {
        let mut b = good;
        b[i] ^= 0x01;
        fix_checksum(&mut b);
        assert_eq!(edid_physical_size_mm(&b), None, "header byte {i}");
    }
    for delta in [1u8, 0x80, 0xFF] {
        let mut b = good;
        b[127] = b[127].wrapping_add(delta);
        assert_eq!(edid_physical_size_mm(&b), None, "checksum +{delta}");
        let mut b = good;
        b[40] = b[40].wrapping_add(delta);
        assert_eq!(edid_physical_size_mm(&b), None, "payload changed");
    }
    for (w, h) in [(0u8, 0u8), (0, 54), (95, 0)] {
        assert_eq!(edid_physical_size_mm(&edid(w, h)), None, "{w}x{h} cm");
    }
    for n in [0usize, 1, 8, 23, 127] {
        assert_eq!(edid_physical_size_mm(&good[..n]), None, "{n} bytes");
    }
}

/// A small seeded generator (SplitMix64).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

/// Requirement 3 (R11): 20 000 bounded random inputs of 0..300 bytes never
/// panic (half start with the EDID header so the parser gets past it), and
/// any `Some` holds a positive multiple of 10 mm no larger than 2550 mm.
#[test]
fn req3_edid_random_bytes_never_panic() {
    let mut rng = Rng(0x5EED_0539);
    let mut somes = 0;
    for i in 0..20_000 {
        let len = (rng.next() % 300) as usize;
        let mut b: Vec<u8> = (0..len).map(|_| rng.next() as u8).collect();
        if i % 2 == 0 && len >= 8 {
            b[..8].copy_from_slice(&[0x00, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x00]);
            if i % 4 == 0 && len >= 128 {
                fix_checksum(&mut b);
            }
        }
        if let Some([w, h]) = edid_physical_size_mm(&b) {
            somes += 1;
            for v in [w, h] {
                assert!(v.is_finite() && v > 0.0 && v <= 2550.0, "{v}");
                assert_eq!(v % 10.0, 0.0, "{v}");
            }
        }
    }
    assert!(somes > 0, "valid random blocks were all rejected");
}

proptest! {
    /// Requirement 3 (property): every non-zero size round-trips through a
    /// valid block.
    #[test]
    fn req3_edid_any_size(w in 1u8..=255, h in 1u8..=255) {
        prop_assert_eq!(
            edid_physical_size_mm(&edid(w, h)),
            Some([f32::from(w) * 10.0, f32::from(h) * 10.0])
        );
    }
}

// ---------------------------------------------------------------------------
// Requirement 4: plans with transforms
// ---------------------------------------------------------------------------

fn three_displays() -> Vec<DisplayInfo> {
    vec![
        info(0, rect(0, 0, 1080, 1920)),
        info(1, rect(1080, 0, 1920, 1080)),
        info(2, rect(1080, 1080, 1920, 480)),
    ]
}

/// The window of a plan that shows `role` full-window.
fn window_of(plan: &TopologyPlan, role: SurfaceRole) -> usize {
    let hits: Vec<usize> = plan
        .windows
        .iter()
        .enumerate()
        .filter(|(_, w)| {
            w.viewports.iter().any(|(r, v)| {
                *r == role && v.x == 0 && v.y == 0 && v.w == w.bounds.w && v.h == w.bounds.h
            })
        })
        .map(|(i, _)| i)
        .collect();
    assert_eq!(hits.len(), 1, "{role:?}: {plan:?}");
    hits[0]
}

/// `plan_topology`'s cabinet plan with each window's transform set to the
/// transform of the role it shows full-window: what `plan_assignments` must
/// produce.
fn expected_plan(
    displays: &[DisplayInfo],
    assignments: &[RoleAssignment],
) -> Result<TopologyPlan, TopologyError> {
    let find = |role: SurfaceRole| assignments.iter().find(|a| a.role == role);
    let mode = TopologyMode::Cabinet {
        playfield: find(P).map(|a| a.display).unwrap_or(usize::MAX),
        backglass: find(B).map(|a| a.display),
        score: find(S).map(|a| a.display),
    };
    let mut plan = plan_topology(displays, &mode)?;
    for a in assignments {
        let i = window_of(&plan, a.role);
        plan.windows[i].transform = a.transform;
    }
    Ok(plan)
}

/// Requirement 4: three roles on three displays: one borderless-fullscreen
/// window per role covering its display, a full-window viewport for the
/// role, and the role's transform on its window.
#[test]
fn req4_three_display_cabinet_with_transforms() {
    let d = three_displays();
    let asg = [
        ra(P, 0, tf(Rotation::Deg90, false)),
        ra(B, 1, tf(Rotation::Deg180, false)),
        ra(S, 2, tf(Rotation::Deg0, true)),
    ];
    let plan = plan_assignments(&d, &asg).expect("plan");
    assert_eq!(plan.windows.len(), 3);
    for a in asg {
        let w = &plan.windows[window_of(&plan, a.role)];
        assert_eq!(w.display, a.display);
        assert_eq!(w.bounds, d[a.display].bounds);
        assert!(w.borderless_fullscreen);
        assert_eq!(w.viewports.len(), 1, "{:?}", a.role);
        assert_eq!(w.transform, a.transform, "{:?}", a.role);
    }
    assert_eq!(plan, expected_plan(&d, &asg).unwrap());
}

/// Requirement 4: a role missing from the assignments becomes a PiP on the
/// playfield window (the `plan_topology` defaults), and the playfield
/// window carries the playfield transform.
#[test]
fn req4_missing_roles_become_pips() {
    let d = three_displays();
    let asg = [
        ra(P, 1, tf(Rotation::Deg270, true)),
        ra(B, 0, tf(Rotation::Deg90, false)),
    ];
    let plan = plan_assignments(&d, &asg).expect("plan");
    assert_eq!(plan.windows.len(), 2);
    let pf = &plan.windows[window_of(&plan, P)];
    assert_eq!(pf.transform, tf(Rotation::Deg270, true));
    assert!(pf.viewports.iter().any(|(r, _)| *r == S), "score PiP");
    assert_eq!(plan, expected_plan(&d, &asg).unwrap());
    // Playfield only: both others are PiPs on the one window.
    let asg = [ra(P, 2, tf(Rotation::Deg180, false))];
    let plan = plan_assignments(&d, &asg).expect("plan");
    assert_eq!(plan.windows.len(), 1);
    assert_eq!(plan.windows[0].viewports.len(), 3);
    assert_eq!(plan.windows[0].transform, tf(Rotation::Deg180, false));
    assert_eq!(plan, expected_plan(&d, &asg).unwrap());
}

/// Requirement 4: the errors equal `plan_topology`'s.
#[test]
fn req4_errors_equal_plan_topology() {
    let d = three_displays();
    assert_eq!(
        plan_assignments(&[], &[ra(P, 0, none())]),
        Err(TopologyError::NoDisplays)
    );
    assert_eq!(
        plan_assignments(&d, &[ra(P, 99, none())]),
        Err(TopologyError::DisplayOutOfRange(99))
    );
    assert_eq!(
        plan_assignments(&d, &[ra(P, 0, none()), ra(B, 7, none())]),
        Err(TopologyError::DisplayOutOfRange(7))
    );
    let dup = [ra(P, 1, none()), ra(B, 1, tf(Rotation::Deg90, false))];
    assert!(matches!(
        plan_assignments(&d, &dup),
        Err(TopologyError::DuplicateDisplay(_))
    ));
    assert_eq!(plan_assignments(&d, &dup), expected_plan(&d, &dup));
    let dup = [ra(P, 0, none()), ra(B, 1, none()), ra(S, 0, none())];
    assert_eq!(plan_assignments(&d, &dup), expected_plan(&d, &dup));
    let dup = [ra(P, 2, none()), ra(B, 1, none()), ra(S, 1, none())];
    assert_eq!(plan_assignments(&d, &dup), expected_plan(&d, &dup));
}

/// Requirement 4: `plan_topology` leaves every window's transform at the
/// default (single-monitor and cabinet).
#[test]
fn req4_plan_topology_transform_is_default() {
    let d = three_displays();
    let single = TopologyMode::SingleMonitor {
        display: 1,
        backglass: DEFAULT_BACKGLASS_PIP,
        score: DEFAULT_SCORE_PIP,
    };
    let cab = TopologyMode::Cabinet {
        playfield: 0,
        backglass: Some(1),
        score: Some(2),
    };
    for mode in [single, cab] {
        let plan = plan_topology(&d, &mode).expect("plan");
        for w in &plan.windows {
            assert_eq!(w.transform, RoleTransform::default());
        }
    }
}

/// Missing roles use the first display and the default local PiP rectangles.
/// These dimensions give whole pixels at width 25% and aspects 4:3 and 4:1.
#[test]
fn req4_first_display_and_exact_pip_bounds() {
    let d = [
        info(7, rect(-1920, -1080, 1920, 1080)),
        info(3, rect(0, 0, 1280, 720)),
    ];
    let plan = plan_assignments(&d, &[]).unwrap();
    assert_eq!(plan.windows.len(), 1);
    let pf = &plan.windows[0];
    assert_eq!(pf.display, 7);
    assert_eq!(pf.bounds, rect(-1920, -1080, 1920, 1080));
    assert_eq!(pf.primary_role(), Some(P));
    assert_eq!(pf.transform, none());
    assert_eq!(pf.viewports.len(), 3);
    for expected in [
        (P, rect(0, 0, 1920, 1080)),
        (B, rect(1440, 0, 480, 360)),
        (S, rect(1440, 960, 480, 120)),
    ] {
        assert!(
            pf.viewports.contains(&expected),
            "{pf:?} lacks {expected:?}"
        );
    }

    // The first assignment for each role wins, including its transform.
    let assignments = [
        ra(P, 7, tf(Rotation::Deg270, true)),
        ra(P, 3, none()),
        ra(B, 3, tf(Rotation::Deg180, false)),
        ra(B, 7, none()),
    ];
    let plan = plan_assignments(&d, &assignments).unwrap();
    assert_eq!(plan.windows.len(), 2);
    let pf = &plan.windows[window_of(&plan, P)];
    assert_eq!(pf.display, 7);
    assert_eq!(pf.transform, tf(Rotation::Deg270, true));
    assert!(pf.viewports.contains(&(S, rect(1440, 960, 480, 120))));
    let bg = &plan.windows[window_of(&plan, B)];
    assert_eq!(bg.display, 3);
    assert_eq!(bg.transform, tf(Rotation::Deg180, false));
}

fn arb_transform() -> impl Strategy<Value = RoleTransform> {
    (0usize..4, any::<bool>()).prop_map(|(r, m)| tf(ROTATIONS[r], m))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    /// Map a source pixel forward, turning clockwise and then reflecting in
    /// the panel, to test inverse lookup on rectangular and one-pixel axes.
    #[test]
    fn req4_source_pixel_inverts_turn_then_horizontal_mirror(
        w in 1u32..=8192, h in 1u32..=8192, x in any::<u32>(), y in any::<u32>(),
    ) {
        let (x, y) = (x % w, y % h);
        for (rotation, window, (u, v)) in [
            (Rotation::Deg0, (w, h), (x, y)),
            (Rotation::Deg90, (h, w), (h - 1 - y, x)),
            (Rotation::Deg180, (w, h), (w - 1 - x, h - 1 - y)),
            (Rotation::Deg270, (h, w), (y, w - 1 - x)),
        ] {
            for mirror in [false, true] {
                let transform = tf(rotation, mirror);
                let panel_x = if mirror { window.0 - 1 - u } else { u };
                prop_assert_eq!(transform.layout_size(window), (w, h));
                prop_assert_eq!(transform.source_pixel(window, panel_x, v), (x, y));
            }
        }
    }

    /// Requirement 4 (property): for any 1..5 displays and any playfield /
    /// optional backglass / optional score displays (in range or not,
    /// distinct or not) with any transforms, `plan_assignments` equals
    /// `plan_topology` of the same cabinet mode with the role transforms on
    /// their windows (errors included).
    #[test]
    fn req4_property_matches_plan_topology(
        n in 1usize..5,
        pf in 0usize..6,
        bg in prop::option::of(0usize..6),
        sc in prop::option::of(0usize..6),
        t in prop::collection::vec(arb_transform(), 3),
    ) {
        let d: Vec<DisplayInfo> = (0..n)
            .map(|i| info(i, rect(i as i32 * 1920, 0, 1920 - i as u32 * 100, 1080)))
            .collect();
        let mut asg = vec![ra(P, pf, t[0])];
        if let Some(b) = bg { asg.push(ra(B, b, t[1])); }
        if let Some(s) = sc { asg.push(ra(S, s, t[2])); }
        prop_assert_eq!(plan_assignments(&d, &asg), expected_plan(&d, &asg));
    }
}
