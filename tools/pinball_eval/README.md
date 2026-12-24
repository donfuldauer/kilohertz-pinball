# Evaluation harness

Measures physics stability, contact behaviour, frame cost and images of Apex Circuit and
Sky Deck, and compares two such records. It shows whether a change helped, hurt or is within
noise. It is opt-in: no normal, ignored or CI test run executes it.

## Usage

Needs Python 3.10 or later (standard library only), the Rust toolchain and a GPU. Close other
GPU and CPU work first, because the frame times are wall-clock times.

```sh
python3 tools/pinball_eval/run.py run <run_id>          # about a minute after the build
python3 tools/pinball_eval/run.py compare <base> <new> [--base-repeat <run_id>]
python3 -I -m unittest discover -s tools/pinball_eval -p "*_test.py"
```

`--dry-run` prints what either command would do. `run --allow-software` accepts a software
adapter, and the record says so.

| Exit status | `run` | `compare` |
|---|---|---|
| 0 | A full record was written, **even if a hard gate failed** | Every hard gate passes |
| 1 | | A hard gate of the new run fails |
| 2 | Refused, or the build or harness failed | Refused: the runs are not comparable |

`artifacts/eval/<run_id>/` (git-ignored) holds `record.json`, `scorecard.md` and `images/`. An
existing directory is never written again: take a new run id. `compare` writes
`scorecard.json`, `scorecard.md`, and a before/after and a diff image for each picture to
`artifacts/eval/comparisons/<base>__<new>/`, which it may write again.

The driver runs the `pinball_eval` test target of `pin_app` with `PIN_EVAL_DIR` set. The target
does nothing without that variable or without `--ignored --exact pinball_eval`. On Windows the
driver removes `CC`, `CXX`, `CMAKE_C_COMPILER` and `CMAKE_CXX_COMPILER` from Cargo's environment,
since a MinGW compiler there breaks the MSVC link. The adapter and backend are the application's
defaults; the record names what was used.

## Scenarios

Each scenario is a list of trials with fixed inputs, spawns, seed and length, run on both tables.
Each trial loads the table afresh.

| Scenario | Trials |
|---|---|
| `drain_drop` | Balls dropped over lanes, mechanisms, ramps and decks, and 15 s of autoplunged play without flips |
| `flipper_catch_shot` | 20 strokes of every flipper; per flipper a cradle, shots 60 to 360 ms after its release, and live catches |
| `high_speed_orbit` | Orbits, loops, ramps and open field, and on Sky Deck the deck and its seams, each at 1 to 25 m/s |
| `ball_profile_swap` | One impulse on `standard_steel`, `ceramic_powerball` and `uv_globall`, and the restitution drops |
| `multiball_stress` | 12 s with five free balls, all flippers and scoring; its frames are the rendering clip |

## Physics metrics

The harness reads the simulation after every 1 ms tick.

- **Escapes.** `escapes_engine` counts balls the engine removed as out of bounds; the engine also
  removes a non-finite ball this way, in the same tick. `escapes_independent` counts ball-ticks
  with a centre outside the box from the playfield plane to the glass and between its edges. It
  uses only the layout, not the engine's own bounds.
- **Non-finite states.** Ball-ticks with a NaN or infinite position, velocity, spin or
  orientation.
- **Layer errors.** Ball-ticks in which a ball went through something on its layer. One of:
  the straight line between the centres before and after the tick crosses a static collider; it
  crosses a guide wall in plan, between its foot and its top; or the centre is below a deck while
  on that deck's layer and over it. A centre always stays a radius off a surface, so a legal bounce
  never triggers the first two. Ticks that change layer, ticks inside a VUK, and ticks that move
  27 mm or more are not tested by the line, and `crossing_untested_ball_ticks` counts them. Layer
  errors are reported prominently but are not a hard gate.
- **Sweep.** The lowest speed with an escape, layer error or non-finite state (`null` if none), and
  counts up to 8 m/s (normal play) and above. The hard gate covers every speed.
- **Penetration.** The deepest overlap of a ball with a static collider at the end of a tick. The
  static world holds no guides, wireforms or moving parts, so this metric says nothing about them.
- **Passive energy gain.** The largest rise per tick of gravitational, linear and rotational energy
  per unit of mass, J/kg. A ball-tick counts only if nothing powered can act on the ball. It is
  excluded, before or after the tick, when the ball is: in a VUK; within reach of a flipper that is
  energised or moving; within reach of any mechanism (bumper, sling, kicker, plunger, target,
  spinner) at any point of its travel, or struck by one; magnetised or in range of a powered
  magnet; or near enough to touch another ball. "Reach" adds the ball's travel in the tick.
  `excluded_ball_ticks` counts each reason. **Read the gain only with
  `qualifying_ball_ticks`**: with none, the gain is `null`. `uv_globall` has a Magnus force and is
  reported separately. A rise up to 1e-4 J/kg is rounding.
- **Flippers.** Strokes that start from rest with no ball in reach. `stroke_ms` runs from the start
  of the tick that energises the coil to full travel, `rest_to_eos_ms` to the end-of-stroke angle,
  both interpolated within the tick. `holds_the_ball` tells whether the raised bat really cradled
  the ball; where it is false the shot rows describe a free ball.
- **Restitution.** One ball strikes one surface head-on, half a tick after its spawn. Targets are
  found by sphere casts through the loaded table: for each kind of surface and material, the first
  spot where every profile and speed gives exactly one clean impact, with a floor under the ball on
  its layer. `measured` uses the impact speed that gravity gives at the moment of contact.
  `exit_over_solver_approach` divides by the solver's own approach speed. At low speed the solver
  adds a whole tick of gravity (about 0.01 m/s) before the contact, so floors and the glass deviate
  by up to 0.02 at 0.5 m/s in `measured` and not in the second value. `expected` is the material
  pair, or `no pair: profile fallback` with the values the solver then uses.
- **Solver limits.** Cap hits and dropped events. The solver has no impulse clamp to count.
- **Replay hash.** Folds the state hash of every 50th tick and the last tick of all trials. Two
  threads load the table and run every trial independently; the hashes must agree.

## Rendering metrics

The recorded 60 Hz snapshots of `multiball_stress` are drawn off screen at 1920x1080 with the High
preset and the standard camera, three times with shadows and three times without, alternating.
The first 120 frames of each pass are discarded and 600 are measured.

- **`frame_ms`** is encode, submit and wait until the GPU has finished. Nothing is presented and
  frames never overlap, so it is not windowed frame pacing. For that use
  [`scripts/windows_gpu`](../../scripts/windows_gpu/README.md).
- **`cpu_encode_submit_ms`** ends at the submit. **`gpu_ms`** comes from timestamp queries.
- Percentiles are nearest-rank. Each is given per pass, with the median and the spread
  (highest minus lowest) over the passes. `compare` calls a change "within noise" when it is no
  larger than the greater spread of the two runs.
- **Noise between runs is larger than between passes.** Two runs of one commit on an RTX 4070 PC
  differed by up to 0.2 ms in frame p95 and p99 while the passes agreed within 0.1 ms. Take a second
  run of the base commit and pass it as `--base-repeat`: its difference from the base then counts as
  noise too. That is still one sample, so repeat a run before relying on a small gain.
- **`scene_draws`** counts the renderer's scene draws. The calls of the shadow, probe and post
  passes, and pipeline stalls, are not counted anywhere and are `null` with that reason.
- **Shadow cost** is the median frame with shadows minus the median frame without.

## Images

Each table gives an overview, a flipper close-up, an upper-playfield close-up (bumpers and ramp;
Sky Deck has no bumpers, so its ramp, bridge and upper deck), a top-down view, and two contact
sheets: the four views, and the overview at four times. Every picture uses a fixed tick, a fixed
camera and a fresh renderer, so two runs of one commit can be compared by pixel. The harness checks
that the subject is in frame and that the picture is lit and varied before it saves it.

## Hard gates

1. No escape by either count, in every scenario and at every speed.
2. No non-finite state.
3. The replay hash of both runs of each scenario agrees, for every trial.
4. The frame p99 (median of the three passes, shadows on) is within the target of its table. The
   base record locks that target: the tightest of 1000/144, 1000/120 and 1000/60 ms that its own p99
   meets, or its p99 x 1.10 if it meets none.

A missing scenario, picture or value fails. `compare` applies the gates to the new run with the
base's targets. It reports hashes that changed from base to new, layer errors and different
adapters as notices. It refuses runs whose schema, seed, resolution, preset, build profile or
scenario definitions differ.
