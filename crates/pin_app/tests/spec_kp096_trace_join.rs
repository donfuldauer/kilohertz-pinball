//! KP-096 (#199), REQ-LAT-003 (SPEC §7.5): the latency-trace join's output is
//! unchanged by the indexed lookup. Black-box tests compare
//! `pin_app::orchestrator::trace::join_trace` row for row with `reference_join`,
//! an independent port of the original O(presses x (moves + frames)) algorithm
//! written against the public API only, on large synthetic traces, seeded
//! random traces and hand-built edge cases. All time is simulated (R6).

use pin_app::orchestrator::trace::{
    FlipperBindings, FrameRecord, InputRecord, MoveRecord, RAISE_THRESHOLD_RAD, TraceRow,
    frames_to_photon, join_trace, last_frame_at_or_before, release_ticks,
};
use pin_core::CabinetInput;
use pin_core::snapshot::MAX_FLIPPERS;

// ---------------------------------------------------------------- oracle

#[derive(Clone, Copy)]
struct ReleaseBound {
    tick: u64,
    re_pressed: bool,
}

fn release_bounds(inputs: &[InputRecord]) -> Vec<Option<ReleaseBound>> {
    let mut next_release: [Option<ReleaseBound>; 8] = [None; 8];
    let mut next_press: [Option<u64>; 8] = [None; 8];
    let mut out = vec![None; inputs.len()];
    for (i, r) in inputs.iter().enumerate().rev() {
        let k = r.input.index();
        out[i] = next_release[k];
        if r.down {
            next_press[k] = Some(r.apply_tick);
        } else {
            next_release[k] = Some(ReleaseBound {
                tick: r.apply_tick,
                re_pressed: next_press[k] == Some(r.apply_tick),
            });
        }
    }
    out
}

fn admits(bound: Option<ReleaseBound>, snap_tick: u64) -> bool {
    match bound {
        None => true,
        Some(ReleaseBound {
            tick,
            re_pressed: false,
        }) => snap_tick <= tick,
        Some(ReleaseBound {
            tick,
            re_pressed: true,
        }) => snap_tick < tick,
    }
}

fn raised(
    angles: &[f32; MAX_FLIPPERS],
    mask: u16,
    bindings: &FlipperBindings,
    base: &[f32; MAX_FLIPPERS],
) -> bool {
    (0..MAX_FLIPPERS).any(|i| {
        let id = i as u16;
        mask & (1 << id) != 0
            && (angles[i] - base[i]) * bindings.raise_sign(id) >= RAISE_THRESHOLD_RAD
    })
}

fn reference_join(
    inputs: &[InputRecord],
    moves: &[MoveRecord],
    frames: &[FrameRecord],
    bindings: &FlipperBindings,
) -> Vec<TraceRow> {
    let releases = release_bounds(inputs);
    inputs
        .iter()
        .zip(releases)
        .map(|(r, release)| {
            let mv = moves.iter().find(|m| m.seq == r.seq);
            let move_tick = mv.map(|m| m.move_tick);
            let drawn = mv.and_then(|m| {
                frames.iter().find(|f| {
                    f.snap_tick >= m.move_tick
                        && admits(release, f.snap_tick)
                        && raised(&f.angles, m.mask, bindings, &m.base)
                })
            });
            TraceRow {
                input: *r,
                move_tick,
                frame: drawn.map(|f| f.frame),
                frame_snap_tick: drawn.map(|f| f.snap_tick),
                present_ns: drawn.map(|f| f.present_ns),
                frames_to_photon: drawn.map(|f| frames_to_photon(frames, r.sdl_ts_ns, f.frame)),
                // `join_trace` leaves `coil_tick` to `fill_coil_ticks` (#148).
                coil_tick: None,
            }
        })
        .collect()
}

/// Joins with the implementation under test and asserts row-for-row equality
/// with the oracle (REQ-LAT-003); returns the rows.
fn check(
    inputs: &[InputRecord],
    moves: &[MoveRecord],
    frames: &[FrameRecord],
    bindings: &FlipperBindings,
) -> Vec<TraceRow> {
    let got = join_trace(inputs, moves, frames, bindings);
    let want = reference_join(inputs, moves, frames, bindings);
    assert_eq!(got.len(), inputs.len(), "one row per input");
    assert_eq!(want.len(), inputs.len());
    if let Some(i) = (0..got.len()).find(|&i| got[i] != want[i]) {
        panic!(
            "first differing row {i}:\n  join_trace:     {:?}\n  reference_join: {:?}",
            got[i], want[i]
        );
    }
    assert!(got == want);
    got
}

// ---------------------------------------------------------------- builders

const MS: u64 = 1_000_000;

fn inp(seq: u64, input: CabinetInput, down: bool, tick: u64) -> InputRecord {
    InputRecord {
        seq,
        input,
        down,
        sdl_ts_ns: tick * MS,
        apply_tick: tick,
        apply_tick_end_sdl_ns: (tick + 1) * MS,
        prev_tick_end_sdl_ns: tick * MS,
        drain_sdl_ns: tick * MS + 10,
        prev_drain_sdl_ns: tick * MS.saturating_sub(MS) + 5,
        dropped_ticks_at_apply: 0,
        stall: false,
        received_sdl_ns: tick * MS + 1,
        first_eligible_tick: tick,
        buffer_deferred: false,
    }
}

fn mv(seq: u64, move_tick: u64, mask: u16) -> MoveRecord {
    MoveRecord {
        seq,
        move_tick,
        mask,
        base: [0.0; MAX_FLIPPERS],
    }
}

/// A frame whose flipper 0 sits at `a0`; present time is `frame * 1000 + 500`.
fn fr(frame: u64, snap_tick: u64, a0: f32) -> FrameRecord {
    let mut angles = [0.0; MAX_FLIPPERS];
    angles[0] = a0;
    FrameRecord {
        frame,
        snap_tick,
        present_ns: frame * 1000 + 500,
        angles,
    }
}

const UP: f32 = 0.05;
const DOWN: f32 = 0.0;

fn left_bindings() -> FlipperBindings {
    let mut b = FlipperBindings::new();
    b.bind(CabinetInput::LeftFlipper, 0);
    b
}

// ---------------------------------------------------------------- generator

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    fn next(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.0 = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    fn below(&mut self, n: u64) -> u64 {
        (self.next() >> 11) % n.max(1)
    }
    fn chance(&mut self, num: u64, den: u64) -> bool {
        self.below(den) < num
    }
}

struct Trace {
    inputs: Vec<InputRecord>,
    moves: Vec<MoveRecord>,
    frames: Vec<FrameRecord>,
    bindings: FlipperBindings,
    duplicates: usize,
}

fn gen_bindings() -> FlipperBindings {
    let mut b = FlipperBindings::new();
    b.bind(CabinetInput::LeftFlipper, 0);
    b.bind(CabinetInput::RightFlipper, 1);
    b.set_negative_sweep(1, true);
    b.bind(CabinetInput::LeftUpper, 2);
    b.bind(CabinetInput::LeftUpper, 3);
    b.bind(CabinetInput::RightUpper, 1);
    b.bind(CabinetInput::RightUpper, 4);
    b.set_negative_sweep(4, true);
    b.bind(CabinetInput::Action, 5);
    b
}

const POOL: [CabinetInput; 6] = [
    CabinetInput::LeftFlipper,
    CabinetInput::RightFlipper,
    CabinetInput::LeftUpper,
    CabinetInput::RightUpper,
    CabinetInput::Action,
    CabinetInput::Start, // unbound: empty mask, never raised
];

fn gen_trace(seed: u64, n_inputs: usize, n_frames: usize, max_step: u64, monotone: bool) -> Trace {
    let mut rng = Rng::new(seed);
    let bindings = gen_bindings();

    // Inputs in delivery order, non-decreasing apply_tick.
    let mut inputs = Vec::with_capacity(n_inputs);
    let mut held = [false; 8];
    let mut tick = 0u64;
    while inputs.len() < n_inputs {
        tick += rng.below(max_step + 1);
        let input = POOL[rng.below(POOL.len() as u64) as usize];
        let k = input.index();
        let push = |inputs: &mut Vec<InputRecord>, down: bool| {
            let seq = inputs.len() as u64;
            let mut r = inp(seq, input, down, tick);
            r.sdl_ts_ns = tick * MS + (rng_jitter(seq));
            inputs.push(r);
        };
        if input == CabinetInput::Action {
            push(&mut inputs, true); // never released: unbounded presses
        } else if held[k] {
            push(&mut inputs, false);
            held[k] = false;
            // Same-tick release then re-press of the same input.
            if inputs.len() < n_inputs && rng.chance(1, 3) {
                push(&mut inputs, true);
                held[k] = true;
            }
        } else if rng.chance(1, 20) {
            push(&mut inputs, false); // stray release
        } else {
            push(&mut inputs, true);
            held[k] = true;
        }
    }
    let max_tick = inputs.last().map_or(0, |r| r.apply_tick);

    // Moves: most inputs have one; some none; a few duplicate seqs (first wins).
    let mut moves = Vec::new();
    let mut dups = Vec::new();
    for r in &inputs {
        if !rng.chance(85, 100) {
            continue;
        }
        let mask = if rng.chance(1, 6) {
            rng.below(32) as u16
        } else {
            bindings.mask(r.input)
        };
        let mut base = [0.0f32; MAX_FLIPPERS];
        for b in base.iter_mut() {
            if !rng.chance(1, 3) {
                *b = (rng.below(2001) as f32 - 1000.0) / 10_000.0;
            }
        }
        moves.push(MoveRecord {
            seq: r.seq,
            move_tick: r.apply_tick + rng.below(3),
            mask,
            base,
        });
        if rng.chance(1, 50) {
            dups.push(MoveRecord {
                seq: r.seq,
                move_tick: r.apply_tick + rng.below(40),
                mask: rng.below(32) as u16,
                base: [0.0; MAX_FLIPPERS],
            });
        }
    }
    let duplicates = dups.len();
    moves.extend(dups);

    // Frames: sorted random ticks (runs of equal snap_tick), monotone present.
    let mut ticks: Vec<u64> = (0..n_frames).map(|_| rng.below(max_tick + 4)).collect();
    ticks.sort_unstable();
    if !monotone && n_frames > 1 {
        for _ in 0..(n_frames / 6 + 1) {
            let (i, j) = (
                rng.below(n_frames as u64) as usize,
                rng.below(n_frames as u64) as usize,
            );
            ticks.swap(i, j);
        }
    }
    let step = (((max_tick + 4) * MS) / (n_frames as u64).max(1)).max(2);
    let mut present = 0u64;
    let mut wave = Vec::new();
    for _ in 0..MAX_FLIPPERS {
        let period = 20 + rng.below(180);
        let phase = rng.below(period);
        let offset = (rng.below(1001) as f32 - 500.0) / 10_000.0;
        wave.push((period, phase, offset));
    }
    let mut frames = Vec::with_capacity(n_frames);
    for (i, &snap_tick) in ticks.iter().enumerate() {
        present += 1 + rng.below(2 * step);
        let mut angles = [0.0f32; MAX_FLIPPERS];
        for (f, a) in angles.iter_mut().enumerate() {
            let (period, phase, offset) = wave[f];
            let x = ((i as u64 + phase) % period) as f32 / period as f32;
            let tri = if x < 0.5 {
                4.0 * x - 1.0
            } else {
                3.0 - 4.0 * x
            };
            *a = offset + 0.1 * tri;
        }
        frames.push(FrameRecord {
            frame: i as u64,
            snap_tick,
            present_ns: present,
            angles,
        });
    }
    // Present times were generated independently of ticks; align input
    // timestamps to the present timeline so frames_to_photon varies.
    let span = present.max(1);
    let denom = (max_tick + 4) * MS;
    for r in inputs.iter_mut() {
        r.sdl_ts_ns = (r.sdl_ts_ns as u128 * span as u128 / denom as u128) as u64;
    }

    Trace {
        inputs,
        moves,
        frames,
        bindings,
        duplicates,
    }
}

fn rng_jitter(seq: u64) -> u64 {
    seq.wrapping_mul(2_654_435_761) % MS
}

// ---------------------------------------------------------------- large / seeded

/// REQ-LAT-003 (deliverables 2, 3): large trace, ~4 000 inputs x ~40 000 frames.
#[test]
fn large_trace_matches_reference_req_lat_003() {
    let t = gen_trace(0xC0FFEE, 4000, 40_000, 3, true);
    let rows = check(&t.inputs, &t.moves, &t.frames, &t.bindings);
    assert_eq!(rows.len(), 4000);

    let some = rows.iter().filter(|r| r.frame.is_some()).count();
    let none = rows.iter().filter(|r| r.frame.is_none()).count();
    assert!(some * 5 >= rows.len(), "only {some} rows matched");
    assert!(none * 20 >= rows.len(), "only {none} rows unmatched");

    let bounds = release_bounds(&t.inputs);
    let ticks = release_ticks(&t.inputs);
    assert_eq!(ticks.len(), t.inputs.len());
    let re_pressed = bounds.iter().flatten().filter(|b| b.re_pressed).count();
    let unreleased = t
        .inputs
        .iter()
        .zip(&bounds)
        .filter(|(r, b)| r.down && b.is_none())
        .count();
    let at_release = rows
        .iter()
        .zip(&bounds)
        .filter(|(r, b)| match (r.frame_snap_tick, b) {
            (Some(s), Some(b)) => !b.re_pressed && s == b.tick,
            _ => false,
        })
        .count();
    let no_move = rows.iter().filter(|r| r.move_tick.is_none()).count();
    let tie_runs = t
        .frames
        .windows(2)
        .filter(|w| w[0].snap_tick == w[1].snap_tick)
        .count();
    assert!(re_pressed >= 5, "re-pressed releases: {re_pressed}");
    assert!(unreleased >= 3, "presses with no release: {unreleased}");
    assert!(
        at_release >= 3,
        "matched exactly at release tick: {at_release}"
    );
    assert!(no_move >= 100, "inputs without a move: {no_move}");
    assert!(t.duplicates >= 5, "duplicate move seqs: {}", t.duplicates);
    assert!(tie_runs >= 1000, "equal snap_tick neighbours: {tie_runs}");
}

/// REQ-LAT-003 (deliverable 3): several seeds and sizes, including 0, 1 and 2 inputs.
#[test]
fn seeded_sizes_match_reference_req_lat_003() {
    for &(n_inputs, n_frames) in &[(0, 0), (0, 50), (1, 0), (1, 30), (2, 2), (2, 60)] {
        for seed in 1..=8u64 {
            let t = gen_trace(seed, n_inputs, n_frames, 2, true);
            let rows = check(&t.inputs, &t.moves, &t.frames, &t.bindings);
            assert_eq!(rows.len(), n_inputs);
        }
    }
    for seed in 1..=8u64 {
        let t = gen_trace(seed, 600, 4000, 2, true);
        let rows = check(&t.inputs, &t.moves, &t.frames, &t.bindings);
        assert!(rows.iter().any(|r| r.frame.is_some()), "seed {seed}");
        assert!(rows.iter().any(|r| r.frame.is_none()), "seed {seed}");
    }
}

/// REQ-LAT-003 (deliverable 3): a large case whose frames are not in
/// snap-tick order still equals the oracle.
#[test]
fn large_unsorted_frames_match_reference_req_lat_003() {
    let t = gen_trace(0xBADC0DE, 1500, 12_000, 3, false);
    assert!(t.frames.windows(2).any(|w| w[0].snap_tick > w[1].snap_tick));
    check(&t.inputs, &t.moves, &t.frames, &t.bindings);
}

// ---------------------------------------------------------------- property loop

/// REQ-LAT-003 (deliverable 5): 300 small seeded traces with small tick
/// ranges, a third with non-monotone `snap_tick`.
#[test]
fn property_small_random_traces_match_reference_req_lat_003() {
    let mut matched = 0usize;
    let mut unmatched = 0usize;
    for seed in 0..300u64 {
        let mut r = Rng::new(seed + 7777);
        let n_inputs = r.below(41) as usize;
        let n_frames = r.below(81) as usize;
        let max_step = 1 + r.below(3);
        let monotone = seed % 3 != 0;
        let t = gen_trace(seed + 1, n_inputs, n_frames, max_step, monotone);
        let rows = check(&t.inputs, &t.moves, &t.frames, &t.bindings);
        matched += rows.iter().filter(|r| r.frame.is_some()).count();
        unmatched += rows.iter().filter(|r| r.frame.is_none()).count();
    }
    assert!(matched > 100, "matched {matched}");
    assert!(unmatched > 100, "unmatched {unmatched}");
}

// ---------------------------------------------------------------- edge cases

/// REQ-LAT-003 (deliverable 4): empty inputs give no rows.
#[test]
fn edge_empty_inputs() {
    let rows = check(&[], &[mv(0, 1, 1)], &[fr(0, 1, UP)], &left_bindings());
    assert!(rows.is_empty());
    assert!(check(&[], &[], &[], &left_bindings()).is_empty());
}

/// REQ-LAT-003 (deliverable 4): no moves means no move tick and no frame.
#[test]
fn edge_empty_moves() {
    let inputs = [inp(0, CabinetInput::LeftFlipper, true, 5)];
    let rows = check(
        &inputs,
        &[],
        &[fr(0, 5, UP), fr(1, 6, UP)],
        &left_bindings(),
    );
    assert_eq!(
        rows[0],
        TraceRow {
            input: inputs[0],
            move_tick: None,
            frame: None,
            frame_snap_tick: None,
            present_ns: None,
            frames_to_photon: None,
            coil_tick: None,
        }
    );
}

/// REQ-LAT-003 (deliverable 4): no frames keeps `move_tick` but matches nothing.
#[test]
fn edge_empty_frames() {
    let inputs = [inp(0, CabinetInput::LeftFlipper, true, 5)];
    let rows = check(&inputs, &[mv(0, 6, 1)], &[], &left_bindings());
    assert_eq!(rows[0].move_tick, Some(6));
    assert_eq!(rows[0].frame, None);
    assert_eq!(rows[0].frame_snap_tick, None);
    assert_eq!(rows[0].present_ns, None);
    assert_eq!(rows[0].frames_to_photon, None);
}

/// REQ-LAT-003 (deliverable 4): a raised frame exactly at the release tick
/// counts when no same-tick re-press follows.
#[test]
fn edge_frame_at_release_tick_counts() {
    let inputs = [
        inp(0, CabinetInput::LeftFlipper, true, 10),
        inp(1, CabinetInput::LeftFlipper, false, 12),
    ];
    let frames = [fr(0, 11, DOWN), fr(1, 12, UP), fr(2, 13, UP)];
    let rows = check(&inputs, &[mv(0, 10, 1)], &frames, &left_bindings());
    assert_eq!(rows[0].frame, Some(1));
    assert_eq!(rows[0].frame_snap_tick, Some(12));
    assert_eq!(rows[0].present_ns, Some(1500));
}

/// REQ-LAT-003 (deliverable 4): the same frame does not count when the
/// release is followed by a press of the same input in the same tick.
#[test]
fn edge_frame_at_release_tick_not_counted_when_repressed() {
    let inputs = [
        inp(0, CabinetInput::LeftFlipper, true, 10),
        inp(1, CabinetInput::LeftFlipper, false, 12),
        inp(2, CabinetInput::LeftFlipper, true, 12),
    ];
    let frames = [fr(0, 11, DOWN), fr(1, 12, UP), fr(2, 13, UP)];
    let moves = [mv(0, 10, 1), mv(2, 12, 1)];
    let rows = check(&inputs, &moves, &frames, &left_bindings());
    assert_eq!(rows[0].frame, None, "snap_tick == release tick, re-pressed");
    assert_eq!(rows[0].move_tick, Some(10));
    // The re-press itself is matched at the first raised frame at/after tick 12.
    assert_eq!(rows[2].frame, Some(1));
}

/// REQ-LAT-003 (deliverable 4): a frame before the re-press release tick
/// still counts when a re-press follows.
#[test]
fn edge_frame_before_release_tick_counts_when_repressed() {
    let inputs = [
        inp(0, CabinetInput::LeftFlipper, true, 10),
        inp(1, CabinetInput::LeftFlipper, false, 12),
        inp(2, CabinetInput::LeftFlipper, true, 12),
    ];
    let frames = [fr(0, 11, UP), fr(1, 12, UP)];
    let rows = check(&inputs, &[mv(0, 10, 1)], &frames, &left_bindings());
    assert_eq!(rows[0].frame, Some(0));
}

/// REQ-LAT-003 (deliverable 4): a raised frame after the release is outside
/// the hold and never counts.
#[test]
fn edge_frame_after_release_not_counted() {
    let inputs = [
        inp(0, CabinetInput::LeftFlipper, true, 10),
        inp(1, CabinetInput::LeftFlipper, false, 12),
    ];
    let rows = check(&inputs, &[mv(0, 10, 1)], &[fr(0, 13, UP)], &left_bindings());
    assert_eq!(rows[0].frame, None);
}

/// REQ-LAT-003 (deliverable 4): the bat crossing 1 degree and falling back
/// before a later frame shows it raised again; the later frame is matched.
#[test]
fn edge_crosses_falls_back_then_raised_again() {
    let inputs = [inp(0, CabinetInput::LeftFlipper, true, 8)];
    let frames = [
        fr(0, 5, UP),   // raised, but before the move tick: skipped
        fr(1, 6, DOWN), // fell back
        fr(2, 8, DOWN),
        fr(3, 9, UP), // raised again: matched
        fr(4, 10, UP),
    ];
    let rows = check(&inputs, &[mv(0, 8, 1)], &frames, &left_bindings());
    assert_eq!(rows[0].frame, Some(3));
    assert_eq!(rows[0].frame_snap_tick, Some(9));
    assert_eq!(rows[0].present_ns, Some(3500));
}

/// REQ-LAT-003 (deliverable 4): the threshold is inclusive and measured from
/// the move's base angle.
#[test]
fn edge_threshold_and_base() {
    let inputs = [inp(0, CabinetInput::LeftFlipper, true, 1)];
    let mut m = mv(0, 1, 1);
    m.base[0] = 0.2;
    let frames = [
        fr(0, 1, 0.2 + RAISE_THRESHOLD_RAD * 0.5),
        fr(1, 2, 0.2 + 0.05),
    ];
    let rows = check(&inputs, &[m], &frames, &left_bindings());
    assert_eq!(rows[0].frame, Some(1));
    // Absolute angle above 1 degree but not relative to the base: not raised.
    let rows = check(&inputs, &[m], &[fr(0, 1, 0.2)], &left_bindings());
    assert_eq!(rows[0].frame, None);
}

/// REQ-LAT-003 (deliverable 4): motion in the non-energised direction never
/// counts; the negative-sweep flipper counts only downward motion.
#[test]
fn edge_wrong_direction_never_counts() {
    let mut b = left_bindings();
    b.set_negative_sweep(0, true);
    let inputs = [inp(0, CabinetInput::LeftFlipper, true, 1)];
    let frames = [fr(0, 1, UP), fr(1, 2, UP * 2.0), fr(2, 3, -UP)];
    let rows = check(&inputs, &[mv(0, 1, 1)], &frames, &b);
    assert_eq!(rows[0].frame, Some(2));
    let rows = check(&inputs, &[mv(0, 1, 1)], &frames[..2], &b);
    assert_eq!(rows[0].frame, None);
    // Positive sweep: downward motion never counts.
    let rows = check(&inputs, &[mv(0, 1, 1)], &[fr(0, 1, -UP)], &left_bindings());
    assert_eq!(rows[0].frame, None);
}

/// REQ-LAT-003 (deliverable 4): bits outside the move's mask are ignored; a
/// multi-bit mask counts any raised bat.
#[test]
fn edge_mask_selects_flippers() {
    let mut b = FlipperBindings::new();
    b.bind(CabinetInput::LeftFlipper, 0);
    b.bind(CabinetInput::LeftFlipper, 3);
    let inputs = [inp(0, CabinetInput::LeftFlipper, true, 1)];
    let mut f_other = fr(0, 1, 0.0);
    f_other.angles[1] = UP; // unmasked flipper
    let mut f_hit = fr(1, 2, 0.0);
    f_hit.angles[3] = UP;
    let rows = check(&inputs, &[mv(0, 1, 0b1001)], &[f_other, f_hit], &b);
    assert_eq!(rows[0].frame, Some(1));
}

/// REQ-LAT-003 (deliverable 4): frames with `snap_tick < move_tick` are skipped.
#[test]
fn edge_frames_before_move_tick_skipped() {
    let inputs = [inp(0, CabinetInput::LeftFlipper, true, 5)];
    let frames = [fr(0, 3, UP), fr(1, 4, UP), fr(2, 7, UP)];
    let rows = check(&inputs, &[mv(0, 7, 1)], &frames, &left_bindings());
    assert_eq!(rows[0].frame, Some(2));
    assert_eq!(rows[0].move_tick, Some(7));
}

/// REQ-LAT-003 (deliverable 4): `frames_to_photon` is `frame - F0`, `F0`
/// being the last frame presented at or before the press timestamp.
#[test]
fn edge_frames_to_photon_counts_from_last_presented() {
    let mut inputs = [inp(0, CabinetInput::LeftFlipper, true, 5)];
    // present_ns: frame 0 -> 500, 1 -> 1500, 2 -> 2500, 3 -> 3500.
    let frames = [fr(0, 1, DOWN), fr(1, 2, DOWN), fr(2, 4, DOWN), fr(3, 5, UP)];
    inputs[0].sdl_ts_ns = 1600; // F0 = frame 1
    let rows = check(&inputs, &[mv(0, 5, 1)], &frames, &left_bindings());
    assert_eq!(last_frame_at_or_before(&frames, 1600), Some(1));
    assert_eq!(rows[0].frame, Some(3));
    assert_eq!(rows[0].frames_to_photon, Some(3 - 1));
}

/// REQ-LAT-003 (deliverable 4): with no frame presented at or before the
/// press, `frames_to_photon` is `frame + 1`.
#[test]
fn edge_frames_to_photon_none_presented_yet() {
    let mut inputs = [inp(0, CabinetInput::LeftFlipper, true, 5)];
    let frames = [fr(0, 1, DOWN), fr(1, 5, UP), fr(2, 6, UP)];
    inputs[0].sdl_ts_ns = 100; // before frame 0 (present 500)
    let rows = check(&inputs, &[mv(0, 5, 1)], &frames, &left_bindings());
    assert_eq!(last_frame_at_or_before(&frames, 100), None);
    assert_eq!(rows[0].frame, Some(1));
    assert_eq!(rows[0].frames_to_photon, Some(2));
}

/// REQ-LAT-003 (deliverable 4): the first of duplicate move seqs wins.
#[test]
fn edge_duplicate_move_seq_first_wins() {
    let inputs = [inp(0, CabinetInput::LeftFlipper, true, 5)];
    let moves = [mv(0, 6, 1), mv(0, 9, 1), mv(0, 2, 0)];
    let frames = [fr(0, 7, UP), fr(1, 9, UP)];
    let rows = check(&inputs, &moves, &frames, &left_bindings());
    assert_eq!(rows[0].move_tick, Some(6));
    assert_eq!(rows[0].frame, Some(0));
}

/// REQ-LAT-003 (deliverable 4): frames whose `snap_tick` is not sorted are
/// searched in index (present) order, not by tick.
#[test]
fn edge_unsorted_snap_ticks() {
    let inputs = [
        inp(0, CabinetInput::LeftFlipper, true, 8),
        inp(1, CabinetInput::LeftFlipper, false, 10),
    ];
    let b = left_bindings();
    // Index 0 (tick 12) is past the release; index 1 (tick 9) is the first
    // admitted raised frame in present order; index 3 (tick 3) is too early.
    let frames = [fr(0, 12, UP), fr(1, 9, UP), fr(2, 11, UP), fr(3, 3, UP)];
    let rows = check(&inputs, &[mv(0, 8, 1)], &frames, &b);
    assert_eq!(rows[0].frame, Some(1));
    // Without a release the first raised frame by index wins even with a
    // later tick than a following frame.
    let one = [inp(0, CabinetInput::LeftFlipper, true, 8)];
    let frames = [fr(0, 12, UP), fr(1, 9, UP), fr(2, 3, UP)];
    let rows = check(&one, &[mv(0, 8, 1)], &frames, &b);
    assert_eq!(rows[0].frame, Some(0));
    assert_eq!(rows[0].frame_snap_tick, Some(12));
    // A smaller tick placed earlier, then a larger one.
    let frames = [fr(0, 2, UP), fr(1, 20, DOWN), fr(2, 9, UP), fr(3, 1, UP)];
    let rows = check(&one, &[mv(0, 8, 1)], &frames, &b);
    assert_eq!(rows[0].frame, Some(2));
}

/// REQ-LAT-003 (deliverable 4): a press with no release is bounded only by
/// the end of the frames; releases of other inputs do not bound it.
#[test]
fn edge_no_release_and_other_input_release() {
    let inputs = [
        inp(0, CabinetInput::LeftFlipper, true, 2),
        inp(1, CabinetInput::RightFlipper, true, 2),
        inp(2, CabinetInput::RightFlipper, false, 3),
    ];
    let mut b = left_bindings();
    b.bind(CabinetInput::RightFlipper, 1);
    let frames = [fr(0, 50, UP)];
    let moves = [mv(0, 2, 1), mv(1, 2, 2)];
    let rows = check(&inputs, &moves, &frames, &b);
    assert_eq!(rows[0].frame, Some(0));
    assert_eq!(rows[1].frame, None);
}
