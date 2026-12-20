# Measuring one flipper shot against film

Use a fixed high-speed camera and an independently recorded engine trace to check
where a shot departs from an actual machine. The script compares the ball centre
in the playfield plane and one independent event time. It does no video decoding.
Use Python 3.9+ with the standard library. Keep the footage and measurements local.

## 1. Generate an engine trace

From the repository root, choose a new output path (the exporter replaces it).

```sh
BAT_TRACE="$PWD/shot.tsv" cargo test --release -p pin_app --test real_flipper single_stroke -- --exact --nocapture
```

Check that one test ran and passed. This Sky Deck fixture places a rolling steel
ball at (195, 240, 13.5) mm moving toward the player at 1.2 m/s. It uses the
production lower-left bat, press on tick 36 and release on 105. Read the hit and
upper stop ticks printed by the test. Tick zero is the controlled setup, so this
is a repeatable stroke rather than a claim about how often it occurs in a game.

The fixture uses seed `0x4B485A` and records ticks 0 through 160.
The tab-separated file must start with these nine fields, in order, followed by
one finite numeric row per millisecond for the same ball.

```text
tick	x_mm	y_mm	z_mm	vx_m_s	vy_m_s	vz_m_s	left_bat_angle_rad	left_bat_angular_velocity_rad_s
```

Only the tick and XY positions drive the comparison. Check the reported Z range
for possible parallax. For other machines supply a trace with matching geometry,
arrival velocity, spin, ball, slope, bat and coil timing. Record those settings,
the revision and the seed alongside the results. Using unrelated hardware can
measure a difference but cannot attribute it to the physics engine.

## 2. Track a comparable shot

* Keep a constant capture rate. Use the recording rate, even if playback is
  slowed. Use an overhead view or rectify lens and perspective distortion first.
  Verify the scale against known separations in both axes near the ball-centre
  plane. Avoid reflections, rolling shutter, large height changes and occlusions.
* Mark a fixed reference such as the lower-left pivot (151, 150 mm in Sky Deck)
  and a point directly to its right along table +X. Pixels increase right and
  down. Table +Y points upfield, away from the player. Unmirror footage first.
* Record a visible trigger, such as a synchronized indicator of button closure,
  and a second observable event, such as the first arrival at the upper stop.
  Match event definitions in the trace. If button timing is unavailable, an
  independently visible first contact can be the trigger. Never shift the
  trigger to minimize the fitted error.
* Save `track.csv` with the exact header `frame,x_px,y_px` and one ball centre
  per row. Use increasing original integer frame numbers. Preserve gaps. Include
  at least two frames strictly before the trigger uncertainty window, one from
  trigger through check, and two after the check uncertainty window. Use every
  visible frame near impact. Trim to where the trace covers the timing bounds.

In `calibration.json`, replace **all** illustrative values below using the actual
camera, markers and events. These numbers are a synthetic format example.
Identify the source clip and take. Frame indices must use the CSV numbering.

```json
{
  "source": "synthetic example only",
  "fps": 250, "fps_error": 0.03, "event_error_frames": 0.5,
  "origin_px": [200, 700], "right_px": [400, 700], "origin_mm": [151, 150],
  "mm_per_px": 0.5, "scale_error_pct": 0.1, "axis_error_deg": 0.05,
  "position_error_mm": 0.5,
  "trigger": {"name": "press", "frame": 9, "tick": 36},
  "check": {"name": "upper stop", "frame": 15, "tick": 60}
}
```

Use absolute error bounds estimated **before** comparison. Include clock
uncertainty in frames/s, event picking in frames (at least half a frame),
scale uncertainty in percent, marker direction in degrees, and a positive
radial allowance in mm for ball and origin localization, blur and residual
parallax. If these cannot be bounded, repeat the recording.

## 3. Inspect differences

```sh
python3 scripts/real_shots/compare.py calibration.json track.csv shot.tsv > comparison.json
python3 -I -m unittest discover -s scripts/tests -p real_shots_test.py
```

Exit 2 means unusable input. Exit 1 means a disagreement. Exit 0 means every
sample and the held-out event are individually consistent within the declared
bounds. This cannot establish physical realism or replace human play review.

* Times are relative to the trigger. Positive drift means the second event came
  later on film. Its uncertainty includes both event picks, one simulation tick
  per event and worst-case frame-rate error. Choose events farther apart than
  this combined uncertainty. No time stretch is fitted.
* RMS, maximum and signed XY differences (film minus engine) use nominal times.
  For each frame, the nearest distance examines every linear trace segment in
  its timing window, including fractional ticks. The spatial bound adds picking
  error to radial distance times fractional scale error plus the rotation chord.
  Different frames may have different best offsets. Inspect persistent signed
  errors even if no frame is flagged. Sub-tick impacts remain unresolved.
* Before/after speeds are straight-line displacement divided by elapsed time
  between the first and last picks in each phase. Bounds use the sum of endpoint
  errors and the clock limits. The XY components retain direction. These are
  interval averages, so use short windows on either side of the contact and
  avoid including other collisions. Repeat multiple arrivals and misses.
