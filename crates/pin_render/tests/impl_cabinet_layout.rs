//! #539 KP-242 Implementer tests (GPU-free): layout presets as data, the
//! layout suggestion, role transforms, the EDID size reader, the
//! `PIN_MOCK_DISPLAYS` parser and `plan_assignments`.

use pin_render::topology::*;
use proptest::prelude::*;

fn info(index: usize, x: i32, y: i32, w: u32, h: u32) -> DisplayInfo {
    DisplayInfo {
        index,
        bounds: Rect::new(x, y, w, h),
        refresh_hz: 60.0,
        content_scale: 1.0,
    }
}

fn report(index: usize, w: u32, h: u32, mm: Option<[f32; 2]>) -> DisplayReport {
    DisplayReport {
        info: info(index, 0, 0, w, h),
        physical_mm: mm,
    }
}

fn roles(s: &LayoutSuggestion) -> Vec<(SurfaceRole, usize, RoleTransform)> {
    s.assignments
        .iter()
        .map(|a| (a.role, a.display, a.transform))
        .collect()
}

const PF: SurfaceRole = SurfaceRole::Playfield;
const BG: SurfaceRole = SurfaceRole::Backglass;
const SC: SurfaceRole = SurfaceRole::Score;

fn rot(r: Rotation) -> RoleTransform {
    RoleTransform {
        rotation: r,
        mirror: false,
    }
}

// ---- Requirement 1: presets as data ----------------------------------------

/// Requirement 1: exactly five presets in the fixed order with their
/// rotations, dedicated roles and display counts; lookup by id.
#[test]
fn impl_cabinet_presets_are_the_fixed_table() {
    let ids: Vec<_> = LAYOUT_PRESETS.iter().map(|p| p.id).collect();
    assert_eq!(
        ids,
        [
            "single",
            "cabinet2_landscape",
            "cabinet2_portrait",
            "cabinet3_landscape",
            "cabinet3_portrait"
        ]
    );
    let counts: Vec<_> = LAYOUT_PRESETS.iter().map(|p| p.display_count()).collect();
    assert_eq!(counts, [1, 2, 2, 3, 3]);
    let rots: Vec<_> = LAYOUT_PRESETS
        .iter()
        .map(|p| p.playfield_rotation)
        .collect();
    assert_eq!(
        rots,
        [
            Rotation::Deg0,
            Rotation::Deg90,
            Rotation::Deg0,
            Rotation::Deg90,
            Rotation::Deg0
        ]
    );
    for p in &LAYOUT_PRESETS {
        assert_eq!(preset_by_id(p.id), Some(p));
        assert!(!p.name.is_empty());
        assert_eq!(p.default_transform(PF), rot(p.playfield_rotation));
        assert_eq!(p.default_transform(BG), RoleTransform::default());
        assert_eq!(p.default_transform(SC), RoleTransform::default());
        assert_eq!(p.backglass, p.display_count() >= 2);
        assert_eq!(p.score, p.display_count() == 3);
    }
    assert_eq!(preset_by_id("custom"), None);
    assert_eq!(preset_by_id(""), None);
}

/// Requirement 1: rotation degrees round-trip; nothing else converts.
#[test]
fn impl_cabinet_rotation_degrees() {
    for r in Rotation::ALL {
        assert_eq!(Rotation::from_degrees(r.degrees()), Some(r));
    }
    assert_eq!(Rotation::default(), Rotation::Deg0);
    assert_eq!(Rotation::ALL.map(Rotation::degrees), [0, 90, 180, 270]);
    for d in [1u16, 45, 89, 91, 360, 450, u16::MAX] {
        assert_eq!(Rotation::from_degrees(d), None, "{d}");
    }
    assert!(RoleTransform::default().is_identity());
    assert_eq!(RoleTransform::default(), RoleTransform::NONE);
}

// ---- Requirement 2: suggestions --------------------------------------------

/// Requirement 2 / acceptance 1: synthetic topologies pick the expected
/// preset, role order, display indices and default transforms.
#[test]
fn impl_cabinet_suggestions_for_synthetic_topologies() {
    // Single 1080p.
    let s = suggest_layout(&[report(0, 1920, 1080, None)]).unwrap();
    assert_eq!(s.preset.id, "single");
    assert_eq!(roles(&s), [(PF, 0, RoleTransform::NONE)]);
    assert!(matches!(
        s.topology_mode(),
        TopologyMode::SingleMonitor { display: 0, .. }
    ));

    // 4K portrait playfield + 1080p backglass (backglass listed first).
    let s = suggest_layout(&[report(3, 1920, 1080, None), report(5, 2160, 3840, None)]).unwrap();
    assert_eq!(s.preset.id, "cabinet2_portrait");
    assert_eq!(
        roles(&s),
        [(PF, 5, RoleTransform::NONE), (BG, 3, RoleTransform::NONE)]
    );
    assert_eq!(
        s.topology_mode(),
        TopologyMode::Cabinet {
            playfield: 5,
            backglass: Some(3),
            score: None
        }
    );

    // 4K landscape + 1080p + 1920x480 strip.
    let s = suggest_layout(&[
        report(0, 1920, 480, None),
        report(1, 3840, 2160, None),
        report(2, 1920, 1080, None),
    ])
    .unwrap();
    assert_eq!(s.preset.id, "cabinet3_landscape");
    assert_eq!(
        roles(&s),
        [
            (PF, 1, rot(Rotation::Deg90)),
            (BG, 2, RoleTransform::NONE),
            (SC, 0, RoleTransform::NONE)
        ]
    );
    assert_eq!(
        s.topology_mode(),
        TopologyMode::Cabinet {
            playfield: 1,
            backglass: Some(2),
            score: Some(0)
        }
    );
}

/// KP-242: same two display IDs and pixel areas, different playfield
/// orientations. The first report for an ID wins even if a later duplicate
/// is much larger. Each role is placed at the reported desktop position.
#[test]
fn impl_cabinet_orientation_and_positions_with_sparse_ids() {
    for (w, h, id, rotation) in [
        (3840, 2160, "cabinet2_landscape", Rotation::Deg90),
        (2160, 3840, "cabinet2_portrait", Rotation::Deg0),
    ] {
        let displays = [
            info(7, -1600, -400, 1600, 900),
            info(4, 0, 0, w, h),
            info(7, 5000, 5000, 8192, 8192),
        ];
        let reports = displays.map(|info| DisplayReport {
            info,
            physical_mm: None,
        });
        let s = suggest_layout(&reports).unwrap();
        assert_eq!(s.preset.id, id);
        assert_eq!(
            roles(&s),
            [(PF, 4, rot(rotation)), (BG, 7, RoleTransform::NONE)]
        );
        let plan = plan_assignments(&displays, &s.assignments).unwrap();
        assert_eq!(plan.windows.len(), 2);
        let pf = &plan.windows[0];
        assert_eq!(pf.bounds, Rect::new(0, 0, w, h));
        assert_eq!(pf.transform, rot(rotation));
        assert_eq!(pf.transform.layout_size((w, h)), (2160, 3840));
        let bg = &plan.windows[1];
        assert_eq!(bg.primary_role(), Some(BG));
        assert_eq!(bg.bounds, Rect::new(-1600, -400, 1600, 900));
        assert_eq!(bg.transform, RoleTransform::NONE);
        assert_eq!(
            pf.viewport(SC),
            Some(Rect::new(
                (w * 3 / 4) as i32,
                (h - w / 16) as i32,
                w / 4,
                w / 16
            ))
        );
    }
}

/// Requirement 2 rule 2: physical area ranks only when every display
/// reports a size; otherwise pixel area.
#[test]
fn impl_cabinet_suggestion_mixed_reported_sizes() {
    // All reported: the physically larger 1080p panel wins over the 4K one.
    let all = [
        report(0, 3840, 2160, Some([600.0, 340.0])),
        report(1, 1920, 1080, Some([1000.0, 560.0])),
    ];
    let s = suggest_layout(&all).unwrap();
    assert_eq!(s.display_of(PF), Some(1));
    assert_eq!(s.preset.id, "cabinet2_landscape");
    // One unreported: pixel area decides.
    let mixed = [
        report(0, 3840, 2160, Some([600.0, 340.0])),
        report(1, 1920, 1080, None),
    ];
    let s = suggest_layout(&mixed).unwrap();
    assert_eq!(s.display_of(PF), Some(0));
}

/// Requirement 2 rules 3 and 4: ties go to the earlier display; beyond
/// three displays the rest are unassigned (5 displays → cabinet3).
#[test]
fn impl_cabinet_suggestion_ties_and_five_displays() {
    let tie = [report(7, 1920, 1080, None), report(2, 1920, 1080, None)];
    let s = suggest_layout(&tie).unwrap();
    assert_eq!(roles(&s)[0].1, 7);
    assert_eq!(roles(&s)[1].1, 2);
    let five = [
        report(0, 800, 600, None),
        report(1, 1080, 1920, None),
        report(2, 1280, 1024, None),
        report(3, 1920, 480, None),
        report(4, 640, 480, None),
    ];
    let s = suggest_layout(&five).unwrap();
    assert_eq!(s.preset.id, "cabinet3_portrait");
    let ids: Vec<_> = roles(&s).iter().map(|r| r.1).collect();
    assert_eq!(ids, [1, 2, 3]);
    assert_eq!(suggest_layout(&[]), None);
}

/// Requirement 2 rule 6: zero and huge sizes never panic; NaN sizes are
/// handled deterministically.
#[test]
fn impl_cabinet_suggestion_degenerate_sizes() {
    let s = suggest_layout(&[
        report(0, 0, 0, Some([0.0, 0.0])),
        report(1, u32::MAX, u32::MAX, Some([f32::MAX, f32::MAX])),
        report(2, 1, 1, Some([f32::NAN, 1.0])),
    ])
    .unwrap();
    assert_eq!(s.assignments.len(), 3);
    assert_eq!(
        s,
        suggest_layout(&[
            report(0, 0, 0, Some([0.0, 0.0])),
            report(1, u32::MAX, u32::MAX, Some([f32::MAX, f32::MAX])),
            report(2, 1, 1, Some([f32::NAN, 1.0])),
        ])
        .unwrap()
    );
    // Duplicate indices count once.
    let s = suggest_layout(&[report(0, 100, 100, None), report(0, 200, 200, None)]).unwrap();
    assert_eq!(s.preset.id, "single");
}

fn any_report() -> impl Strategy<Value = DisplayReport> {
    (
        0usize..12,
        any::<i32>(),
        any::<i32>(),
        any::<u32>(),
        any::<u32>(),
        proptest::option::of((any::<f32>(), any::<f32>())),
    )
        .prop_map(|(index, x, y, w, h, mm)| DisplayReport {
            info: info(index, x, y, w, h),
            physical_mm: mm.map(|(a, b)| [a, b]),
        })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    /// Requirement 2 rule 6: never panics, deterministic, assignments
    /// reference distinct existing displays in role order, the preset
    /// count matches.
    #[test]
    fn impl_cabinet_suggestion_props(list in proptest::collection::vec(any_report(), 0..9)) {
        let a = suggest_layout(&list);
        let b = suggest_layout(&list);
        prop_assert_eq!(&a, &b);
        let Some(s) = a else {
            prop_assert!(list.is_empty());
            return Ok(());
        };
        let unique: std::collections::BTreeSet<_> = list.iter().map(|r| r.info.index).collect();
        prop_assert_eq!(s.assignments.len(), unique.len().min(3));
        prop_assert_eq!(s.assignments.len(), s.preset.display_count());
        let mut seen = std::collections::BTreeSet::new();
        for (k, a) in s.assignments.iter().enumerate() {
            prop_assert_eq!(a.role, [PF, BG, SC][k]);
            prop_assert!(unique.contains(&a.display));
            prop_assert!(seen.insert(a.display));
            prop_assert_eq!(a.transform, s.preset.default_transform(a.role));
        }
    }

    /// Requirement 6 (pure part): `source_pixel` is a bijection from the
    /// window onto the layout, and `layout_size` swaps for 90/270.
    #[test]
    fn impl_cabinet_source_pixel_is_a_bijection(
        w in 1u32..9, h in 1u32..9, r in 0usize..4, mirror in any::<bool>()
    ) {
        let t = RoleTransform { rotation: Rotation::ALL[r], mirror };
        let (lw, lh) = t.layout_size((w, h));
        prop_assert_eq!(lw * lh, w * h);
        prop_assert_eq!((lw, lh), if t.rotation.swaps_axes() { (h, w) } else { (w, h) });
        let mut hit = vec![false; (lw * lh) as usize];
        for y in 0..h {
            for x in 0..w {
                let (sx, sy) = t.source_pixel((w, h), x, y);
                prop_assert!(sx < lw && sy < lh);
                let i = (sy * lw + sx) as usize;
                prop_assert!(!hit[i]);
                hit[i] = true;
            }
        }
        prop_assert!(hit.iter().all(|h| *h));
        // Out-of-range coordinates clamp, never panic.
        let _ = t.source_pixel((w, h), u32::MAX, u32::MAX);
        prop_assert_eq!(t.source_pixel((0, 5), 3, 3), (0, 0));
    }
}

/// Requirement 6 (pure part): the source pixel shown in each window corner
/// for every rotation and mirror (clockwise rotation; mirror after it).
#[test]
fn impl_cabinet_source_pixel_corners() {
    // Window 4 x 2 (layout 2 x 4 for 90/270). The layout's top-left pixel
    // must appear at: Deg0 top-left, Deg90 top-right, Deg180 bottom-right,
    // Deg270 bottom-left; mirrored: the horizontal opposite.
    let cases = [
        (Rotation::Deg0, false, (0, 0)),
        (Rotation::Deg90, false, (3, 0)),
        (Rotation::Deg180, false, (3, 1)),
        (Rotation::Deg270, false, (0, 1)),
        (Rotation::Deg0, true, (3, 0)),
        (Rotation::Deg90, true, (0, 0)),
        (Rotation::Deg180, true, (0, 1)),
        (Rotation::Deg270, true, (3, 1)),
    ];
    for (rotation, mirror, (x, y)) in cases {
        let t = RoleTransform { rotation, mirror };
        assert_eq!(t.source_pixel((4, 2), x, y), (0, 0), "{t:?}");
    }
}

// ---- EDID -------------------------------------------------------------------

fn edid_block(w_cm: u8, h_cm: u8) -> Vec<u8> {
    let mut b = vec![0u8; 128];
    b[..8].copy_from_slice(&[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]);
    b[21] = w_cm;
    b[22] = h_cm;
    let sum = b[..127].iter().fold(0u8, |s, x| s.wrapping_add(*x));
    b[127] = 0u8.wrapping_sub(sum);
    b
}

/// Requirement 2: a valid block gives bytes 0x15 / 0x16 in mm; a bad
/// header, a bad checksum, a zero size and short input give `None`.
#[test]
fn impl_cabinet_edid_physical_size() {
    let b = edid_block(95, 54);
    assert_eq!(edid_physical_size_mm(&b), Some([950.0, 540.0]));
    // Extension blocks after the base block are ignored.
    let mut ext = b.clone();
    ext.extend_from_slice(&[7u8; 128]);
    assert_eq!(edid_physical_size_mm(&ext), Some([950.0, 540.0]));
    let mut bad_header = b.clone();
    bad_header[0] = 1;
    bad_header[127] = bad_header[127].wrapping_sub(1);
    assert_eq!(edid_physical_size_mm(&bad_header), None);
    let mut bad_sum = b.clone();
    bad_sum[127] = bad_sum[127].wrapping_add(1);
    assert_eq!(edid_physical_size_mm(&bad_sum), None);
    assert_eq!(edid_physical_size_mm(&edid_block(0, 54)), None);
    assert_eq!(edid_physical_size_mm(&edid_block(95, 0)), None);
    assert_eq!(edid_physical_size_mm(&b[..127]), None);
    assert_eq!(edid_physical_size_mm(&[]), None);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    /// R11: the EDID reader survives bounded random bytes (with and without
    /// a valid header) and agrees with its definition.
    #[test]
    fn impl_cabinet_edid_random_bytes(mut bytes in proptest::collection::vec(any::<u8>(), 0..300), header in any::<bool>()) {
        if header && bytes.len() >= 8 {
            bytes[..8].copy_from_slice(&[0, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0]);
        }
        let got = edid_physical_size_mm(&bytes);
        if let Some([w, h]) = got {
            prop_assert!(bytes.len() >= 128);
            prop_assert_eq!(w, f32::from(bytes[21]) * 10.0);
            prop_assert_eq!(h, f32::from(bytes[22]) * 10.0);
            prop_assert!(w > 0.0 && h > 0.0);
        }
    }
}

// ---- PIN_MOCK_DISPLAYS -------------------------------------------------------

/// Requirement 3: valid strings give the listed displays (index =
/// position, default 60 Hz, optional size).
#[test]
fn impl_cabinet_mock_displays_valid() {
    let d = parse_mock_displays("1080x1920+0+0/530x940,1280x1024+1080+0@60").unwrap();
    assert_eq!(d.len(), 2);
    assert_eq!(d[0].info.index, 0);
    assert_eq!(d[0].info.bounds, Rect::new(0, 0, 1080, 1920));
    assert_eq!(d[0].physical_mm, Some([530.0, 940.0]));
    assert_eq!(d[0].info.refresh_hz, 60.0);
    assert_eq!(d[1].info.index, 1);
    assert_eq!(d[1].info.bounds, Rect::new(1080, 0, 1280, 1024));
    assert_eq!(d[1].physical_mm, None);
    let d = parse_mock_displays(" 640x480-1080-200@144.5/300.5x200 ").unwrap();
    assert_eq!(d[0].info.bounds, Rect::new(-1080, -200, 640, 480));
    assert_eq!(d[0].info.refresh_hz, 144.5);
    assert_eq!(d[0].physical_mm, Some([300.5, 200.0]));
    let d = parse_mock_displays("10x10+-5+7").unwrap();
    assert_eq!(d[0].info.bounds, Rect::new(-5, 7, 10, 10));
    let eight = ["10x10+0+0"; MAX_MOCK_DISPLAYS].join(",");
    assert_eq!(parse_mock_displays(&eight).unwrap().len(), 8);
}

/// Requirement 3: malformed values and limits are errors (the whole value
/// is ignored by the platform).
#[test]
fn impl_cabinet_mock_displays_malformed() {
    let nine = ["10x10+0+0"; MAX_MOCK_DISPLAYS + 1].join(",");
    for bad in [
        "",
        "   ",
        "1920x1080",
        "1920x1080+0",
        "1920+0+0",
        "x1080+0+0",
        "0x1080+0+0",
        "40000x10+0+0",
        "10x10+0+0@0",
        "10x10+0+0@nan",
        "10x10+0+0@2000",
        "10x10+0+0/0x5",
        "10x10+0+0/5",
        "10x10+0+0/20000x5",
        "10x10+0+0,",
        "10x10+3000000000+0",
        "-10x10+0+0",
        "10x10+0+0@60@60",
        nine.as_str(),
    ] {
        assert!(parse_mock_displays(bad).is_err(), "{bad:?}");
    }
    let long = "1".repeat(MAX_MOCK_DISPLAYS_LEN + 1);
    assert!(parse_mock_displays(&long).is_err());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2048))]

    /// R11: the mock parser survives bounded random input (random bytes as
    /// lossy UTF-8, and strings over its own alphabet).
    #[test]
    fn impl_cabinet_mock_displays_random(bytes in proptest::collection::vec(any::<u8>(), 0..200), text in "[0-9x+@/,.\\- ]{0,80}") {
        let s = String::from_utf8_lossy(&bytes);
        for v in [s.as_ref(), text.as_str()] {
            if let Ok(d) = parse_mock_displays(v) {
                prop_assert!(!d.is_empty() && d.len() <= MAX_MOCK_DISPLAYS);
                for (i, r) in d.iter().enumerate() {
                    prop_assert_eq!(r.info.index, i);
                    prop_assert!(r.info.bounds.w >= 1 && r.info.bounds.h >= 1);
                }
            }
        }
    }
}

// ---- Requirement 4: plan_assignments ------------------------------------------

fn cabinet3() -> Vec<DisplayInfo> {
    vec![
        info(0, 0, 0, 2160, 3840),
        info(1, 2160, 0, 1280, 1024),
        info(2, 3440, 0, 1280, 320),
    ]
}

fn assign(role: SurfaceRole, display: usize, t: RoleTransform) -> RoleAssignment {
    RoleAssignment {
        role,
        display,
        transform: t,
    }
}

/// Requirement 4: windows and viewports equal `plan_topology`'s cabinet
/// plan; each window stores its primary role's transform.
#[test]
fn impl_cabinet_plan_assignments_stores_transforms() {
    let d = cabinet3();
    let pf = rot(Rotation::Deg90);
    let bg = RoleTransform {
        rotation: Rotation::Deg180,
        mirror: false,
    };
    let sc = RoleTransform {
        rotation: Rotation::Deg0,
        mirror: true,
    };
    let plan = plan_assignments(
        &d,
        &[assign(PF, 0, pf), assign(BG, 1, bg), assign(SC, 2, sc)],
    )
    .unwrap();
    let reference = plan_topology(
        &d,
        &TopologyMode::Cabinet {
            playfield: 0,
            backglass: Some(1),
            score: Some(2),
        },
    )
    .unwrap();
    assert_eq!(plan.windows.len(), 3);
    for (a, b) in plan.windows.iter().zip(&reference.windows) {
        assert_eq!(
            (a.display, a.bounds, &a.viewports),
            (b.display, b.bounds, &b.viewports)
        );
        assert_eq!(
            b.transform,
            RoleTransform::NONE,
            "plan_topology: no transform"
        );
    }
    let t: Vec<_> = plan.windows.iter().map(|w| w.transform).collect();
    assert_eq!(t, [pf, bg, sc]);
}

/// Requirement 4: an absent role becomes a PiP on the playfield window
/// (untransformed); the playfield defaults to the first display.
#[test]
fn impl_cabinet_plan_assignments_pips() {
    let d = cabinet3();
    let plan = plan_assignments(&d, &[assign(PF, 1, rot(Rotation::Deg270))]).unwrap();
    assert_eq!(plan.windows.len(), 1);
    let w = &plan.windows[0];
    assert_eq!(w.display, 1);
    assert_eq!(w.transform, rot(Rotation::Deg270));
    assert_eq!(
        w.viewports.iter().map(|v| v.0).collect::<Vec<_>>(),
        [PF, BG, SC]
    );
    assert_eq!(w.viewport(BG), Some(Rect::new(960, 0, 320, 240)));
    assert_eq!(w.viewport(SC), Some(Rect::new(960, 944, 320, 80)));
    let plan = plan_assignments(&d, &[assign(BG, 2, RoleTransform::NONE)]).unwrap();
    assert_eq!(plan.windows[0].display, 0);
    assert_eq!(plan.windows[1].display, 2);
}

/// Requirement 4: the same errors as `plan_topology`.
#[test]
fn impl_cabinet_plan_assignments_errors() {
    let d = cabinet3();
    let n = RoleTransform::NONE;
    assert_eq!(
        plan_assignments(&[], &[assign(PF, 0, n)]),
        Err(TopologyError::NoDisplays)
    );
    assert_eq!(
        plan_assignments(&d, &[assign(PF, 9, n)]),
        Err(TopologyError::DisplayOutOfRange(9))
    );
    assert_eq!(
        plan_assignments(&d, &[assign(PF, 0, n), assign(BG, 0, n)]),
        Err(TopologyError::DuplicateDisplay(0))
    );
    assert_eq!(
        plan_assignments(&d, &[assign(PF, 0, n), assign(BG, 1, n), assign(SC, 1, n)]),
        Err(TopologyError::DuplicateDisplay(1))
    );
    let tiny = [info(0, 0, 0, 2, 2)];
    assert_eq!(
        plan_assignments(&tiny, &[assign(PF, 0, n)]),
        plan_topology(
            &tiny,
            &TopologyMode::Cabinet {
                playfield: 0,
                backglass: None,
                score: None
            }
        )
    );
}

/// Requirement 4: `plan_topology` output is unchanged for existing callers
/// (every window's transform is the default).
#[test]
fn impl_cabinet_plan_topology_has_no_transforms() {
    let plan = plan_topology(
        &[info(0, 0, 0, 1920, 1080)],
        &TopologyMode::SingleMonitor {
            display: 0,
            backglass: DEFAULT_BACKGLASS_PIP,
            score: DEFAULT_SCORE_PIP,
        },
    )
    .unwrap();
    assert!(plan.windows.iter().all(|w| w.transform.is_identity()));
}
