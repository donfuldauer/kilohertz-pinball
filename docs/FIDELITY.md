# Evaluating contact, motion and the player view

Local comparison against `166b04d39dff`. The reference views use original table
art. The sources linked here are inspection references only. Distances below are
in playfield coordinates, with +Y upfield, unless marked as image coordinates.

## Status

Work is in progress. The checks below were completed at `cf02d5de7d9f`
and are summarised in [the final checks](#final-checks). A second batch
of physics and rendering changes followed. Its results and the four
scripted scenes re-derived after it are in
[the second batch](#the-second-batch).

## Evaluation procedure

1. **Freeze the comparison.** Keep a clean build, its generated bundles, settings,
   input stream, snapshots and unscaled images. Match seed, actual simulation tick,
   view, quality, backend and drawable size within each pair. Check the underlying
   ball position, lights and score. A changed shot calls for a controlled setup
   or a separate trajectory comparison.
2. **Isolate a physical discrepancy.** Predict the result from mechanics, measure
   contact time, impulses, rotation, energy and separation, then vary position,
   phase within the millisecond, material, mass, direction and spin. Include
   misses, unpowered controls and both hands. For a sustained contact compare
   against successively finer integration. Recheck the original failure after
   each change and keep an executable regression for the underlying effect.
3. **Play through the consequence.** Go from single shots to consecutive strokes,
   multiball, a whole game and long deterministic soaks. Trace the same ball
   through changes in height and layer. Replay any stall from before the first
   contact. Sweep adjacent approaches and count both stalled and misdirected
   exits. Check scoring, input timing, replay, solver bounds and allocation.
4. **Check the pixels, then inspect the machine.** Run geometry, projection,
   luminance, display, contact shadow and coverage checks first. Inspect every
   shipped table and camera including portrait. For Sky Deck inspect matched
   High F1 and F6 frames at native 1080p and 4K, including 1:1 crops. Compare
   the same region in photos from player, side and close views. Trace a path
   without relying on its printed arrows. Check supports, clearance, contact,
   metal edges, reflections, print and silhouette. Move the eye or ball by
   fractions of a pixel to expose shimmer hidden in a still.
5. **Check the running game.** Start with fresh settings. Check framing, overlays,
   card text, input and recovery at play speed. Inspect adjacent frames and a
   millisecond trace at moving joints and layer transitions. Exercise the
   display and audio together, then repeat with interruptions and on each
   available backend. Record each unavailable check explicitly.
6. **Decide when to stop.** Reject an apparent gain if it hides a return, costs a
   control, introduces a new balance point, aliases in motion or breaks an
   existing budget. Try at least one finer or stronger alternative. Stop when
   further differences approach measurement or integration error, disappear
   at play size, trade clarity for stability without a clear gain, or require
   new calibrated physical evidence. Repeat the broad checks on the retained
   version. Keep gate thresholds independent of the results.

## Isolated contact comparisons

These are numerical checks on a rigid-body model. The physical observations
below serve a different purpose. Run the short reproductions with

```sh
cargo test --locked -p pin_physics --test contact_recoil --test contact_support \
    --test pair_recontact --test rail_landings
cargo test --locked -p pin_app --test real_flipper --test real_motion
```

### Flipper

At the rubber measure relative normal speed **at the moving contact point**,
including the change in bat angular speed. For incoming speed `u` the target
separation is `u * restitution / (1 + damping * u / 4)` in the full-speed
regime. A 45° rounded-tip strike at 3.5 m/s with zero slip gave 0.111 m/s
against 1.742 expected. Solving normal and friction impulses together with
the bat's finite inertia recovers 1.742 m/s.

* The wider check used both hands, 16.5, 80 and 145 g, time of impact at 0,
  380 and 860 µs, two face positions and five tip normals, 0.35, 1.25, 3.5
  and 8 m/s and five slip/spin combinations. Originally three of 2,520 trials
  gave extra contacts. The other 2,517 had mean absolute separation error
  0.569 m/s, worst 3.059. Now all 2,520 have one impact, mean error
  0.00000136 m/s and worst 0.0000225. No kinetic energy gain across the
  impulse. Maximum angular momentum discrepancy was 1.31e-8 kg m²/s.
* For a ball already rolling on the face, use a 6.5° slope, 0.16 m/s down
  the bat, start fractions 0.610 through 0.778 in steps of 0.0035 and
  interpolate X at Y = 250 mm. Compare against 64 steps per millisecond
  without further subdivision. Mean absolute X error fell from 15.64 to
  0.19 mm, worst from 24.44 to 0.44 mm. Mean angular error fell from
  4.08° to 0.053°. Three reversals in the aim sweep disappeared. Even
  32 versus 64 steps differ by 0.067 mm on average. The production rate
  stays at 1 kHz. Refinement is local to active contact.

### Wire ramps and multiball

Drop a 27 mm ball at 1 m/s along the centre of a level 13 mm gauge track
with restitution 0.6. The old ball passed 0.25 mm below the landing height,
then rebounded one tick late with 0.545 m/s sideways and 0.302 m/s up. The
paired swept contact returns 0.600 m/s up without that sideways kick.

* Test at 8, 13, 18, 20, 23 and 26 mm gauge, restitution 0.6 and 1,
  0.5–12 m/s down, 0–9 m/s along the track, both travel orientations,
  tilted and level rails, three spins and five phases through 989 µs.
  Retain approaches closing on both rails. All 40,320 trials produced a
  single landing. Maximum error in the transverse rebound vector was
  0.000512 m/s, projected height error 0.00264 mm and relative energy
  increase 0.00000501. The regression also checks a banked bend, one rail,
  the last micrometre of approach and the wrong collision layer.
* In Sky Deck expert game 9, a Glo-Ball returned to steel after a 0.492 mm
  gap. Treating the pair as continuously touching cost the second rebound.
  Relative separation rose from 0.082 to 0.726 m/s against about 0.73
  expected. A sweep of 504 contacts recovered 376 lost strikes. Check
  continuous contact separately so a resting pair cannot bounce again
  merely because the tick changed.

## Comparison with filmed play

The [bumper](bumper-observations.tsv) and [sling](sling-observations.tsv)
records give frame indices, scaling assumptions and sensitivity to picking
the ball centre. For the three powered sling observations TR874, TL878 and
TL1421, the flat-fixture medians over six phases were 1.836, 1.880 and
1.720 m/s. All fit the respective 1.31–2.45, 1.17–2.14 and 1.13–2.13 m/s
ranges. A 60 N control exceeded all three. In 100 Grey Box games, 3,281
bumper and 1,176 sling closures gave 10 ms median exit speeds of 1.685 and
1.935 m/s. Those short windows and longer oblique film intervals measure
different parts of the motion. They cannot identify a coil force.

For a [close view of a powered stroke](https://archive.org/details/youtube-Tmg5WOvPKpU)
inspect playback 620.96–622.64 s. Register the fixed background, track the
ball silhouette and fit the straight strip along the bat. Check pairs of
near-duplicate frames at 50 Hz playback. In a 1536 × 864 working view the
ball radius was 126–131 pixels. The apparent bat angle changed from −12.8°
to −8.1° in two distinct steps, then only −6.2° to −5.8° over the next two.
The ball changed direction, a gap opened, then the rising rubber caught up.
The ball moved up the image by about 6.4 and later 9.7 pixels per distinct
step. The rubber visibly flexes.

For a comparable oblique encounter on Sky Deck, roll steel from (219, 177,
13.5) mm at (−0.60, −0.65, 0) m/s, press at tick 1 and vary release.
The bat recoiled from 70.18 to −14.55 rad/s at tick 17. There was 3.04 mm
of daylight by tick 19. With power held the bat caught the ball at tick 23,
separated again and made a third contact at 26. At tick 34 the upfield speed
was 3.70 m/s. Releasing on 18 left just the first contact and 1.56 m/s.
The passive control reached the bat only on tick 41.

Compare the order and recovery only. The video has editing, repeated frames
and perspective, unknown incoming spin, pitch and drive, different apparent
bat angles and no independent contact clock. The rigid model cannot reproduce
the deformation or establish an exact physical contact count from that clip.
The [player view](https://archive.org/details/youtube-Nm6iRgxrOU4) around
frames 1010–1055 at 29.97 Hz also shows a hold, release and reflip, too
coarsely sampled to set a millisecond timing window. A calibrated two-axis
recording and independent trigger remain necessary for the position and drift
comparison in [the physical shot protocol](../scripts/real_shots/README.md).

### Passive rubber

The flipper rubber loses rebound as the approach gets faster. Posts and
resting bands use the fixed 0.65 from the material table. Test that
difference against film before changing either. Use the same oblique
clip, plane and scale as the free rolling comparison below. Track every
frame. Subtract a temporal median of 16 frames spread over ±45, cap the
summed RGB difference at 120, correlate with a 10 px disc and a negative
surround out to 16 px, and refine the peak with a quadratic on each axis.
Convert centres to millimetres on the ball-centre plane.

For frame i take the incoming velocity from i−3 to i−1 and the outgoing
velocity from i+1 to i+3. Keep a candidate when both pairs of single-frame
velocities agree within 0.25 m/s, the velocity changes by at least
0.5 m/s and the approach exceeds 0.25 m/s. Use the direction of the
velocity change as the contact normal. Open each of the 34 candidates and
keep those where the ball meets a white ring or band away from a bumper
skirt, kicking rubber, bat, gate or metal. [Thirteen remain](rubber-observations.tsv).
The last two columns give the 10th and 90th percentile of the ratio when
every centre moves independently by 1 px (standard deviation, 2,000 draws).

Normal approach speeds ran from 0.35 to 1.21 m/s. The outgoing to incoming
ratio had median 0.60, mean 0.56 and standard deviation 0.19, from 0.29 to
0.88. The fixed 0.65 lies inside the 10–90% range of five individual
contacts and inside the spread of the set. The five contacts above
0.6 m/s gave 0.31, 0.60, 0.62, 0.73 and 0.77, and the eight slower ones
0.29 to 0.88, so there is no visible trend over this range. A stretched
band gives more at midspan than beside its post, which a single
coefficient cannot reproduce. The clip has no approach above 1.3 m/s, and
at 30 Hz a faster ball leaves too few frames between contacts. Keep the
table value. A speed-dependent law for static rubber needs a calibrated
high-speed recording of a fast ball against a post.

### Free rolling in the open field

[These 92 observations](rolling-observations.tsv) use the [oblique view](https://archive.org/details/youtube-4j1qi_RG2VU)
at 854 × 480, 30 Hz, frame zero at 0 s. Use the long, unobstructed arcs
across the bonus inserts. Exclude the tracks along the slings and the
sequence that returns to the left rubber at 4,018. Trim one sample at
each end. Locate the ball against a temporal median background. Correlate
the capped RGB difference with a disc and negative surround, averaging
five copies spaced over half a frame of local travel. Refine the centre
with a quadratic through the peak and its neighbours. Register on fixed
features outside the disc. The decimals preserve the calculation.
Individual picks have larger uncertainties.

* Fit the plane from the inner edges of twelve round inserts, ten of
  equal size. Two independent directions from the large inserts and the
  two banks of five agree to 0.21°. Measure the ball near the top of its
  arc at frames 3,965–3,975. Circle fits to colour edges against the red
  area give a radius near 9.5 px at (372.5, 189). Assume 26.99 mm steel.
* To reconstruct the metric columns set r = (x − 426.5, y − 239.5, 672.888)
  and n = normalize(0.05813, 1.21793, 1). Intersect **ball centre** rays
  with the parallel plane at p = 549.508 r / (r · n) mm. Project on
  e = normalize((0, 1, 0) × n) and n × e. In this basis upfield is
  (0.73039, −0.68303), right is (0.68303, 0.73039). Subtract the first
  point of each track.
* Fit a quadratic to each upfield coordinate against frame / 30. The
  five downward accelerations were 0.490, 0.508, 0.577, 0.483 and
  0.537 m/s² in time order. The median ranged from 0.426 to 0.609 m/s²
  with 8.5–10.5 px scale radii, four plane fits, four centre estimators
  and zero to two frames trimmed per end. This is a sensitivity check.
  The clip gives neither leveler settings nor incoming spin.

Run the production ball solver on a flat collider with gravity rotated
by the test pitch. Start in pure roll with the built-in steel profile.
Interpolate position at each frame between 1 ms ticks. For each pitch,
fit only starting position and velocity to the first 60% of each track
(nearest whole frame count). Repeatedly add the intercept and slope of
observed minus simulated position against elapsed seconds. Six passes
sufficed. At 4.25° the starting values in mm and mm/s were

| Frames inclusive | Fit count | X | Y | VX | VY |
|---|---:|---:|---:|---:|---:|
| 1187–1207 | 13 | 0.580 | −1.484 | −179.064 | 252.345 |
| 1799–1816 | 11 | 2.324 | −0.070 | 363.439 | 55.919 |
| 2231–2251 | 13 | 2.599 | 0.561 | 431.212 | 138.973 |
| 3894–3910 | 10 | 1.233 | 0.100 | −351.469 | 92.357 |
| 4108–4122 | 9 | 1.691 | 0.420 | 291.469 | −97.919 |

Across the remaining 36 samples, downhill RMS error was 27.06 mm at
0°, 8.34 at 3°, 2.66 at 4°, 1.93 at 4.25°, 2.31 at 4.5°, 4.82 at 5°
and 13.94 at 6.5°. Cross-field RMS remained about 4.35 mm, with the
largest error on the first arc. Pitch was varied on these same clips.
This demonstrates curvature and sensitivity, without establishing a
measured pitch. Fitting all points at 4.25° gave 0.85, 0.87 and 0.99 mm
downhill RMS at rolling resistance 0, 0.002 and 0.010 respectively.
This footage cannot resolve the small drag correction.

Check integration separately against the no-slip equation for a solid
sphere. In the plane the acceleration is 5g/7 times the sum of the
downhill unit vector times sin(pitch) and the opposite velocity unit
vector times c cos(pitch). Compare a double-precision eighth-order
solution with the engine sampled at 30 Hz for 1 s. Sweep 0, 3, 4.25, 6.5
and 8.75°, the three resistances 0, 0.002 and 0.006, and 13 initial
velocities including the filmed turns, near reversals and a 1.71 m/s
crossing. Omit two low-speed flat starts that could reach rest. Across
189 runs the largest position error was 0.543 mm and speed-vector error
was 0.046 mm/s. Keep the authored pitches and default resistance.

## Repeated shots and returns

Use `real_flipper` for the dead bounce with manual and automatic launch,
single stroke, trap, roll, reflip, tap pass, aim and catch controls. Start
all trials in a group with the same state. In the left trap test, compare
every re-press from 729 to 781 ms after release with the free roll up to
that edge. The drop catch needs continued support as well as low speed.
Releases at 20–32 ms qualified. At 19 ms the ball ran too fast. At 33 and
34 ms it bounced clear. These are windows for these fixtures only.

### Return geometry

Work from a trace to a repeatable pair of launches, preserving both spins.
Classify exits by position, including drains, and then check full games.
The following counts describe local sweeps used to choose the guides.
They are not probabilities of a jam in normal play. The durable reduced
cases are in `apex_flow`, `sky_deck_layers`, `real_motion` (pin_app) and
`sky_deck_suspension` (pin_sim).

* **Apex Circuit, left return.** At Y = 406 mm vary X from 22 to 60 mm
  by 2, five speeds from 0.45 to 2.25 m/s and lateral speed ratios
  of −0.55, −0.35, −0.15, 0 and +0.15. Open the guide at its steel end
  and keep the outlane live. Out of 500 feeds the counts for drain / inlane / back up /
  unresolved at 3 s changed from 159 / 278 / 61 / 2 to
  120 / 323 / 55 / 2. With another ball 35 mm behind they changed from
  140 / 341 / 14 / 5 to 113 / 371 / 11 / 5.
* **Sky Deck, right return.** Reproduce two drops beside the wing and
  two balls approaching the inlane from opposite sides. Shortening the
  obstructing guide alone moved the problem downstream. Split the bank
  and taper the separate deflector. Around Standard game 451 at 21,760 ms,
  vary the trailing ball by ±3 mm on each axis and ±0.06 m/s in steps of
  0.03. Both material orders cleared in all 2,450 trials, at most 2.975 s.
  Two earlier traces (Novice 901, Standard 224) cleared in 900/900
  narrower trials. Across the larger perturbations of those two traces
  **7/4,900** still balanced. In a separate replay of 2,224 entries at
  Y = 746 mm, all cleared the area within 3.185 s, 1,496 via the right
  inlane.
* **Sky Deck, left sling.** Following balls could wedge against the wood.
  A short steel end at (67.5, 345.5) mm cleared all 1,020 paired and 170
  solo feeds in the local sweep (±4 mm by 0.5 and ±0.006 m/s by 0.003).
  In 4,126 recorded arrivals all cleared the area by 1.65 s. The drain
  stayed open. In a wider stress check around six arrivals from games
  416, 861 and 508, shift X and Y by ±4 mm in steps of 2 (X by ±1 mm
  in steps of 0.5 for the closest side-by-side approach). Vary speed
  and spin together from 0.8 to 1.2 by 0.1 with four profile orders.
  Move both balls in the following pair, only the incoming ball in
  the other five cases. **14/3,000** stayed in the area at 11 s, down
  from 48 with the 68 mm wooden tip. Two additional approaches with
  the ±4 mm range held 8/1,000. All 22 held for another 4 s unassisted.
* **Sky Deck, scoop and wing.** Novice 177 stopped with centres near
  (332, 684) and (308, 670) mm. Moving the wing transferred the pinch
  point and an extra post still trapped some arrivals. Fold the existing
  wall back at (290, 674) mm. Replay at 72,190 ms with ±2 mm and
  ±0.025 m/s in both axes. Originally 45/162 did not exit by 4.5 s.
  The revised wall cleared 324/324 including like pairs by 915 ms.
  From 72,100 ms with ±4 mm by 2 and ±0.05 m/s by 0.025, all 2,500
  cleared by 1.115 s. From below, X = 217–297 mm by 4 at Y = 612 mm,
  five speeds and five angles, captures changed from 417 to 428 out of
  525 with no new stalls.

On the final Sky Deck layout, the Expert return check with seed 1 saw
372 and 676 exits on the two sides in games 0–99. The separate 100–199
set saw 362 and 750. No tracked returns were missing. The check accounts
for ball-ball redirects and impulses within a millisecond. The wider
perturbation failures above are a reason to retain the reproductions
even after the full game soaks pass.

#### Distinguishing a physical arch from a solver stall

For the 22 stressed left returns above, solve a separate static force
and moment balance at 6.5° with the final centres, a 13.5 mm radius
and 80 g steel or 24 g plastic. Use the floor, the line through
(36, 292.7) and (30, 406) mm and the tip at (67.5, 345.5) mm.
The largest discrepancy between the contact distances and the sum
of the radii was 0.04 μm. Require nonnegative normal forces, a
32-sided polygon **inside** each Coulomb cone, and bound the sum
of absolute rolling moment components by 0.002 × radius × normal
force at each surface. Allow no rolling couple between balls.
Minimize the sum of the normal loads subject to all six equilibrium
equations per ball. Every point admitted a solution at the configured
friction coefficients. The 21 pairs also balanced without any rolling
resistance. The single ball remaining at (67.759, 358.998) mm needed it.

Replay each approach before each control. Apply the keyboard waveform
(axis 0.04 for 60 ticks then zero, cabinet Δv 0.072 m/s). Count both
balls leaving the area by 4 s. Left cleared 19/22, right 4/22 and
forward 0/22. No single tap touched the tilt ring. Three left taps
starting 250 ms apart cleared the three remaining cases in at most
1.530 s with no tilt switch closure. At 120, 600 and 750 ms spacing
the pendulum hit the ring. The regression in `sky_deck_layers` starts
from the measured static centres, verifies support for a second,
then repeats the successful release through the input path.
No automatic release or extra impulse was added.

Repeat with the seven persistent Apex entries from the 1,000 feeds
and the seven Sky Deck right returns from the 4,900 trials. Check again
after 15 s. At Apex a single left or right tap freed all seven in at most
1.080 or 0.998 s respectively. On the Sky Deck right return the same taps
freed two or six. Three right taps 250 ms apart freed all seven within
1.809 s with no tilt. Alternating left/right/left or right/left/right
at this spacing tripped the tilt switch. A forward tap alone cleared
none of the fourteen. These are sensitivity checks on selected extremes.

### A slow return against the suspended target

Reproduce Sky Deck Novice 488 at 34,829 ms. The ball coming back from
under the upper deck balanced against a 2 mm flat across the Falcon's
nose. Keep the tip at (368, 724) mm and set the two shoulders 1 mm back.
Change only those four vertices between the two builds. Test both
directions in `sky_deck_suspension::slow_deck_returns_roll_off_both_sides_of_the_nose`.

For the wider comparison start at Y = 737.58364, Z = 13.5 mm. Offset X
from 368 mm by −0.71317 mm and by −2.5 to +2.5 in steps of 0.05.
Use rolling spin plus 0.4402853 rad/s around Z, X speeds of zero and
±0.3235853 mm/s and the four downhill speeds below. Sample every
10 ms for 2.6 s. Count balls that never went below Y = 673 or outside
X = 299–437 mm. The recorded approach cleared in 750 ms.

| Downhill speed (m/s) | Held at the flat | Held at the tip | Trials |
| --- | ---: | ---: | ---: |
| 0.075 | 168 | 46 | 306 |
| 0.35526156 | 116 | 9 | 306 |
| 0.55 | 87 | 3 | 306 |
| 1.05 | 39 | 0 | 306 |
| **Total** | **410** | **58** | **1,224** |

Start a fresh simulation for each remaining case. All 58 held for a
further 4 s. At the end the largest error in tip-to-centre distance was
0.11 μm, using the actual pose of the carriage. Check static support
independently. Use the 400 and 360 N/m guide deflections for the
horizontal reaction on the ball. Subtract it from the force required
to balance gravity to get the horizontal force on the floor contact.
Choose the vertical rubber force equal to that floor force projected
onto the tip normal. This cancels the moment about the horizontal
tangent. Solve for the floor normal from vertical equilibrium.

The highest friction ratios were 0.417 at the rubber and 0.075 at the
floor, inside the 0.80 and 0.20 limits. Torque about the guide pivot
matched the torsion spring within 1.5 μN m. For the other two moments
divide each contact's absolute horizontal tangential force by the sum
of the two normal loads. Splitting each opposing moment in proportion
to normal load requires at most 0.00196 in rolling and pivoting
resistance, each with its own 0.002 limit. Repeating with one 60 ms
left or right tap at 2.6 s cleared all 116 trials within 668 ms of
the tap, with no tilt.

Finally compare the bare and painted versions **after** the shape change.
All 182 triangles have identical positions and indices. The nose and
canopy use smooth normals, with a minimum dot product of 0.890 with
the face normals. Four finishes share one embedded 512 × 512 paint
sheet. The switch and the three suspension axes remain common to all
four surfaces.

### Ramp and changes of level

The keeper over the ramp needs to contain a lofted ball without masking a
normal one. Test off-axis approaches, mirrored rolls and spin. With the
2.5 mm strip there is at most 24.06 mm clear. With the same top
height and 2–4 mm stock, each 2,450-case sweep gave 2,337 mouth returns
and 113 crossings toward the bridge. Lowering the whole strip by 1.5 mm
let three escape over it. In the projected area of seven simulated
passes at 4K the 2.5 mm stock exposed about 76% of the ball in F11 on
average versus 72% for 4 mm. Both gave at least 98% on average in F6.
Use the thinner keeper. The ramp itself still needs a shot from below,
and an undershoot should roll back. Check both optos and score.

For the fork, take 294 measured arrivals from an earlier Standard
run (seed 1, games 0–419). Within 35 ms of the make opto, record
the first rising ball at X < 205, Y = 883–900 mm with uphill speed
above 0.2 m/s. Reapply position, velocity, all three spins and profile
(279 steel and 15 fluorescent) to each layout with the same solver.
Use a fresh game, 104 ms of blade travel time when selected and a
3 s limit. Test for X > 250 mm on the bridge or negative Y velocity
below 880 mm. Classify a ball turning back before 930 mm separately.

With the blade home, carrying the left guide through to the backstop
reduced sideways crossings from 33 to 14. Twenty now returned down the
wire, one fluorescent ball crossed instead and 13 crossed in both
layouts. With the blade extended the outcomes matched individually.
277 crossed, eight came back and nine turned short. The same nine
turned short with the blade home. Before exit no ball crossed the
other limits (X < 135, Z < 52, Y > 1,020 mm) or remained at the fork
at timeout. The bridge itself stays open. A ball can still
cross after a sideways rebound. The 12 mm blade travels through a
14 mm slot with 1 mm clear on each side.

Play `real_motion::spinning_ramp_shot_takes_the_selected_route` from
Start, seed 2243109707722953116. Record the handle, layer, centre, spin,
switch counts and rendered instance every millisecond. The steel seats
in the lower scoop at 3,413 ms. It stays there through 7,413, emerges
above the deck at 7,414 and heads back down at 9,033. The next left
stroke at 12,074 sends it up the wire. It enters at 12,190 and trips
the optos at 12,207 and 12,279. Keep the inputs fixed except for the
Action pulse at 11,879–11,944 ms.

| Landmark | Diverter selected | Retracted |
| --- | --- | --- |
| First turn | Blade at 12,302 | Crown at 12,314 |
| Glass contact, tick and centre height | 12,346 / 108.486 mm | 12,339 / 108.449 mm |
| Through the bridge | X passes 250 mm at 12,355 | Stays on wire |
| Return | Upper deck at 12,416, upper bat at 14,262, funnel at 14,425 | Entry opto again at 12,492, main deck at 12,554 |
| With no further input | Drain at 22,100 | Drain at 16,505 |

Neither return replaces the ball. Both runs served a new handle one
tick after the drain, with one drain and zero escapes at 24 s. For
an obstructed drop also check `spinning_drop_grazes_the_top_edge_of_the_pocket`.
Resolve along the **edge-to-centre** normal at the first root of the
swept circle equation. At about 17,917.007 ms the speed went from
−0.638 to +0.223 m/s, restitution 0.350, while Z was still decreasing.
A vertical-speed check would misidentify the bounce.

## Visible gate clearances

Compare the hinge, bearings and contact strip with [a close
view](https://www.ipdb.org/glossary/gate.jpg) and [an installed
gate](https://www.ipdb.org/images/1133/image-32.jpg). Use the authored
contact plane and actual aperture dimensions for the fit. The three
powered gates turn through 60°. Pivoting at the bottom put the metal
through the ball. Even a 50 mm pivot left a 1.98 mm overlap at the
raked orbit gate. The 64 mm pin, slotted sheet and straps retain the
closed contact line. The lower edge of the diving bell's inner skirt
stays fixed below the pane. The upper part folds back with the gate.

Check the mount separately. Raising the pivot originally lifted the
two feet from 0.2 to 64.2 mm. Their eight vertices now stay 0.2 mm
above the bottom of the bound wall. Check the same offset on a 60 mm
deck with a 124 mm pivot and an unreferenced vertex on the main deck.
For the shooter and orbit gates build a second copy with the original
generator using the new orientation and span, but putting the pivot
at deck level. The GLBs match exactly. With the pivot at 64 mm the
manifest matches the original generator at that height. The contact
triangles and the moving slot at rest are checked independently.

For each recorded tick transform the ball centre into the moving mesh's
rest coordinates using the inverse published rotation about its pivot.
Compute the minimum distance to all triangle interiors, edges and corners
and subtract 13.5 mm. Test fixed parts in table space. Count penetrations
over 0.025 mm and retain the worst signed distance. Negative means overlap.

| Shot and interval in ms | Old flap, ticks / worst mm | Final flap, ticks / worst mm |
| --- | ---: | ---: |
| Feature Lab shooter, 1,040–1,160 | 17 / −13.486 | 0 / +4.721 |
| Apex Circuit right orbit, 1,500–1,780 | 39 / −13.316 | 0 / +8.071 |
| Deep Current dive, 2,680–3,200 | 12 / −13.404 | 0 / +0.763 |

For the first two, seed 3, pulse Start at 1 and Launch at 500 for 65 ms.
For the orbit add a steel at (405, 760, 13.5) mm heading upfield at
1.6 m/s before tick 1,516. For Deep Current use seed 1, the same pulses,
Action at 650 and right at 2,676 and 4,206. Stamp these edges at the
start of the step. Check the change of layer at 2,732 and gate closure at
2,734. The old skirt, acrylic and trim also clipped the ball for 7, 61
and 76 ticks. A rounded 60 mm port fits between the 56 mm skirt and the
66 mm shell. All three cleared in the repeat. Check the reverse trip at
6,040–7,060 including the lift at 6,667 and return to the main layer at
6,752. The simulated traces stayed identical through 2,900, 1,980 and
7,140 ms respectively.

To distinguish geometric clearance from player visibility, render each
tick with and without the ball in a 192 × 160 crop of the 4K projection.
Centre on the ball to the nearest pixel. Check the state hashes, camera
offsets and that the whole measurement circle stays inside the crop.
Within 0.91 projected radii count pixels with an absolute difference
above 8 in any 8-bit RGB channel. For the solid control fill just the
two openings with four triangles. Leave the 64 mm hinge, feet, straps
and the inner skirt unchanged.

| Passage in ms | Views × ticks | F1 mean visible | F6 mean visible | F10 mean visible |
| --- | ---: | ---: | ---: | ---: |
| Shooter 1,067–1,138 | 3 × 72 | 52.5 → 74.1% | 52.1 → 73.0% | 45.1 → 70.4% |
| Orbit 1,632–1,716 | 3 × 85 | 91.5 → 91.7% | 90.2 → 90.3% | 86.2 → 86.7% |
| Dive 2,712–2,750 | 3 × 39 | 96.7 → 96.7% | 96.7 → 96.7% | 89.7 → 89.7% |

Shooter frames below 20% went from 15, 15 and 25 to 0, 0 and 6 in
camera order. The fixed wall still occludes the ball briefly in F10.
The orbit and dive already have clear sight lines past the gate.
Neither fell below 20% in either version.

### Entry and exit of the concealed lift

Use the same Sky Deck shot as for the spinning wire return. Compare
3,410–3,500 ms at the [scoop](https://www.ipdb.org/images/1133/image-32.jpg)
and 7,412–7,540 at the
[vertical up-kicker](https://www.ipdb.org/glossary.php#Vertical_Up-Kicker).
The visible approach should roll over the lip, clear the rim at the
equator and disappear below the playfield. Check that the cup stays
empty on screen through the concealed transfer. On exit the simulator
places the ball on the upper deck in one tick. Mark the outlet in the
clear deck and keep the release at the published position.

Use the 192 games below to check the space available. Within 30 mm of
the outlet, upper-deck balls reached 121.86 mm including the radius
(glass at 122 mm). The main-deck plunge passes underneath in every
game. Avoid a hood above or a solid cup below. The 24-sided ferrule
has an inscribed radius of 16.56 mm, clearing both a 13.5 mm sphere
and the 3 mm scatter. Its highest point is 0.2 mm below the playing
surface. Check the actual facets in `dressing::clearance`.

Repeat the visibility measurement in F1, F5, F6, F10 and F11 at
1,900–1,936 ms every 3 ms at 1080p, keeping each full disc inside its
crop (64 samples). In F5 at 1,915 ms the solid cup reduced coverage
from 85.7% to 3.5%. The open bevel retained 82.0%. Across views the
mean loss per view was 0.1–1.0 percentage points against bare acrylic,
versus 7.5–32.0 for the cup. At 4K check 7,414, 7,470 and 7,540 for
the release itself. Mean coverage stayed within 0.2 percentage points
of the bare deck. Also inspect a ball passing over the outlet from the
bridge, both with the ball and in a matching empty frame.

## What holds the playfield together

Use the player view to follow a ball path and the two obliques to
check what holds each part up. In this [lower field close-up][rubber],
the rubber stands proud of the bat, the posts have visible heads and
the transparent pieces end on supports. In the [view along the lane][lane]
a narrow highlight runs parallel to dark metal. The [return from the
other side][return] shows a weaker highlight, clamps across the wires
and the thickness of the clear plastic. In this [older field][period]
the caps, fasteners and simpler returns separate from the printed
circles underneath them. The photographs are inspection references.
The machines in the game use original geometry and artwork.

[rubber]: https://www.ipdb.org/images/4032/image-7.jpg
[lane]: https://www.ipdb.org/images/4032/image-10.jpg
[return]: https://www.ipdb.org/images/4032/image-9.jpg
[period]: https://www.ipdb.org/images/2502/image-18.jpg

Compare Sky Deck at tick 16 on High. At 4K inspect the lower diagonal
guides, the two sling covers, both bat pivots, the runner pair and
the upper deck fascia. The earlier blue edge blended into the printed
lane. Now the folded metal picks up the light independently of the
painted face. The black rubber stays visible around the moving bat.
At the upper deck, count six retainers and trace both wires into their
slots. The acrylic edge has a visible seat. Follow the movable blade on
both routes. In the older layouts check the scale of the pegs against
their printed rings and look for a separate cap, barrel and fastener.
Check both motion and rest so that a lip left behind by a moving part
cannot pass this inspection.

### Contrast at the fold

Keep only identical sections in the two layouts. Three sections of
an initial seven changed at the right return or scoop. For each build,
project these four lines in millimetres at Z = 35 through that build's
camera into 1920 × 1080. Use the two inlanes from (36, 292.7) to
(146, 161.6) and (434, 277.6) to (368, 157.4), the return from
(409, 465) to (409, 535), and the left bank of the scoop from
(202, 640) to (257, 725). Use 1 + floor(0.76 × projected length)
equally spaced samples from 12% through 88%. At each, read the pixel
containing the point and four more at ±1 and ±2 px on the normal.
Convert from sRGB and take the range of linear Rec. 709 luminance.
Report the median of all these ranges. F6 has a different framing after
the raised-ball check below.

| High view | Sections sampled in pixels, before → after | Median range, before → after |
| --- | ---: | ---: |
| Standard F1 | 192 → 192 | 0.043 → 0.424 |
| Close Playfield F6 | 378 → 355 | 0.047 → 0.348 |
| Left F10 | 284 → 284 | 0.068 → 0.489 |
| Right F11 | 287 → 287 | 0.056 → 0.454 |

For context repeat on the original 350 px wide photographs. In [the
lane][lane] use X = (232, 252, 283, 299) at Y = 180 to (151, 174, 208,
229) at Y = 420. In [the return][return] take (90, 79, 58) at Y = 20
to (70, 51, 22) at Y = 520. Medians were 0.854 and 0.186. The wires
and folded plates differ in profile, exposure, scale and lighting.
These figures illustrate the angle dependence. Maximizing contrast
alone can make a guide look like a lamp.

To choose the finish, vary the section and roughness with the camera
and lighting fixed. Measure the absolute change of the brightest sample
between neighbouring strips along each guide. In the development sweep,
the rounder shoulder with roughness 0.54 reduced mean change from
0.160 to 0.097 in High F1, from 0.096 to 0.081 in F6 and from 0.098
to 0.072 in F10. On Low at 1600 × 900 the corresponding pairs were
0.081 → 0.069, 0.064 → 0.045 and 0.064 → 0.055. The rougher trial
reduced variation by another 5% in F6 while costing 12% of the local
contrast. This checks continuity along a stationary part. Motion needs
its own test.

### Glass and displays

In [this player photograph][reflection], locate the two red circles
flanking the blue one below the artwork, then find their dimmer images
in the glass either side of the central bumper. The reflected figures
overlap the hardware. In F1, F3 and F10 look for a faint, inverted image
which slides across the printed art as the eye moves. Change the score
and check the reflection with the display still visible. Keep the
contact points, card text and lit inserts readable.

[reflection]: https://www.ipdb.org/images/2502/image-1.jpg

The generated cover uses the actual lit panels. Check the geometry
independently with `glass_reflects_live_displays_at_the_specular_angle`.
With the eye at (X, −2, 2) and the mirror horizontal through the origin,
the reflected centre ray cuts the plane Y = 1 at (−X/2, 1, 1).
Moving the eye selects first one display, then the other, then the dark
room. Only the reflected share reaches the camera. This approximation
covers the flat display panels. It omits dirt, scratches, secondary
images within the glass and scattering from the surrounding room.

### Action and apron

Use Sky Deck, seed 79, with the same projection as a 3840 × 2160
High capture. Take 256 × 190 crops at the projected button centre
in F1–4, F6–7 and both three-quarter views. The centre is below the
frame in F5. Repeat with the LED section removed from `action.toml`.
Start on ticks 801–805, press Action on 2311–2340, hold the Newton
switch for three ticks from 2361, then each drop from 2371, 2381 and
2391. Press Action again on 2761–2790. These are switch inputs for
checking the lamp and mechanical response. Check actual shots separately.

Across 128 crops there was one cap with a fixed bezel. The cap
translated 4.000 mm down within 0.001 mm, with unchanged lateral
position and bar transform. Inspect F4, F6, F10 and F11 for the change
in exposed sidewall, clearance to the cards and a second cap on the
front. Measure mean linear Rec. 709 luminance over a disc centred on
the moving cap, with radius 35% of the projected 15 mm radius along X.

| F6 state | Tick | Lamp | Cap | Opaque control |
|---|---:|---:|---:|---:|
| Attract | 800 | 0 | .129 | .129 |
| Bridge available | 2310 | .60 | .735 | .129 |
| Held, then released | 2340, 2360 | 0 | .129 | .129 |
| Overdrive armed | 2450 | 1 | .831 | .129 |
| 200 ms later | 2650 | .25 | .520 | .129 |
| Spent, then released | 2790, 3090 | 0 | .129 | .129 |

Open the instructions with Escape, I in a fresh 1920 × 1080 native
game. Read “FREE PLAY”, “3 BALLS”, the 1.6 s loop and the 8 s bridge,
then close with I, Escape. Launch and use the left flipper. Change to
F1, repeat and leave with Escape. The two 856 × 328 images beginning
at (532, 224) and (532, 560) were identical between views. Compared
with each card resampled bilinearly, correlations were 0.9990 and
0.9988. The reader returned to the original camera both times. The
trace recorded the launch at tick 13,238 and bat motion at 14,176.
F1 was saved as Standard. Replace only `img_apron_score` in the
custom cabinet with an original green “Flight Club” print. Check the
new card in play, then in the reader. Correlation was 0.9994 and
the second card was unchanged. These functional checks used software
Vulkan at Low and include dropped ticks under load.

## Reflections on the rolling ball

### Absolute scale and angle

Use an independent estimate of normal reflectance before adjusting
the lights. Take the [1974 Johnson and Christy measurements](https://doi.org/10.1103/PhysRevB.9.5056)
for [Fe](https://refractiveindex.info/database/data/main/Fe/nk/Johnson.yml)
and [Cr](https://refractiveindex.info/database/data/main/Cr/nk/Johnson.yml).
Polished iron is a proxy for bearing steel. There is no measured alloy,
surface finish or spectral calibration of the filmed machines.

* Interpolate the complex index N = n + ik at each integer wavelength
  from 360 through 780 nm. For cosine c, set q = √(N² − 1 + c²).
  Average |(c − q)/(c + q)|² and |(q − cN²)/(q + cN²)|².
* Multiply this unpolarized reflectance by D65 and the CIE 1931 2°
  colour matching functions (Colour 0.4.7 data, linear interpolation
  for D65). Integrate, normalize by Y for a perfect reflector and
  convert XYZ to linear sRGB. The white check gave (1.000, 1.000, 1.000).
  At c = 1 the results were (0.530, 0.513, 0.494) for Fe and
  (0.550, 0.556, 0.554) for Cr. The previous ball used (0.95, 0.94, 0.92).
* The reflectance of iron dips before grazing. At 70° measured-data
  Y was 0.496 and Schlick with the correct normal value gave 0.575.
  Sample 5,001 equally spaced cosines including both ends. Fit a
  per-channel subtraction A c(1 − c)⁶ to the Schlick error by least
  squares, weighted by projected disc area (2c). With A ≈ (3.054,
  2.974, 2.511) weighted RMS error fell from 0.04755 to 0.00446
  and maximum absolute error from 0.178 to 0.020. Powers 5 and 7
  gave 0.00712 and 0.00791 RMS. These are curve errors before shading.

### Comparison with cameras

Use the endpoints in the two linked observation files, the recorded
ball width or the 16 and 20 px diameter estimates for the two clips.
Inspect the crops for missed centres, occlusion and clipping. For each
frame decode RGB as sRGB, use Rec. 709 luminance weights and compute
statistics inside 0.92 radii. The rim spans 0.70–0.92 radii. The spot
fraction counts pixels above 0.76 linear Y. Field samples span 1.25–2.15
radii. Average each statistic over poses. The fields, exposures and
lighting differ. Compare the distribution, the bright patches, and how
the rim picks up the table. Avoid fitting a light to the mean of one film.

| Source | Poses | Median | Mean | SD | Spot | Rim | Field |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| First play clip | 16 | .166 | .257 | .221 | 7.1% | .214 | .258 |
| Second play clip | 24 | .201 | .277 | .223 | 7.4% | .244 | .325 |
| High-speed stroke, darker exposure | 32 | .040 | .111 | .205 | 4.3% | .025 | .122 |
| High F6 1080p before the metal adjustment | 51 | .337 | .391 | .219 | 9.4% | .348 | .170 |
| High F6 1080p retained | 51 | .202 | .270 | .202 | 5.0% | .230 | .170 |
| High F6 2160p retained | 51 | .189 | .260 | .204 | 5.0% | .224 | .167 |
| High F1 1080p retained | 52 | .222 | .287 | .201 | 5.1% | .238 | .172 |
| High F10 1080p retained | 38 | .200 | .271 | .210 | 5.4% | .234 | .167 |
| Medium F1 and F6 1080p retained | 101 | .214 | .280 | .201 | 5.1% | .237 | .170 |

For the slow-motion comparison sample 32 frames at two-frame intervals
around contact and box-filter a 4.4-radius square to 56 px. In
the game sample 56 instants from button sequences on Sky Deck, Feature
Lab, Apex Circuit, Deep Current and Night Post. Lock the selection to
the pre-adjustment frames. Retain a pose when at least 70% of that
inner region changes by more than 16 in any RGB channel compared with
an empty frame. This retained 396/448 view and quality pairs including
Low. In High F6 1080p the mean changed area fell from 95.1% to 93.2%.
Recheck the darkest examples including the lower deck, the edge of the
bridge and the shooter lane. Keep fluorescent and printed balls separate.

### Low quality and motion

Low uses analytic lights in place of a live reflection probe. Fill
downward rays with diffuse bounce from the playfield and keep the
light strips narrow. Compare each 8-bit luma image after subtracting
its own ball-free background, inside 0.92 radii. Select poses by High
coverage using the same 70% rule. The mean per-pose RMS difference
from High was smallest with full diffuse bounce.

| View | Poses | Room only | 64% fill | Full fill |
| --- | ---: | ---: | ---: | ---: |
| F1 720p | 50 | 40.31 | 38.24 | 37.88 |
| F6 720p | 50 | 37.27 | 33.82 | 33.20 |
| F1 1080p | 50 | 38.39 | 35.53 | 35.00 |
| F6 1080p | 49 | 36.96 | 32.72 | 32.05 |
| F6 2160p | 49 | 38.14 | 33.32 | 32.57 |

Test the stability of the bright reflections independently of motion blur.
At (334, 721.784, 13.5) mm project the actual centre and radius for each
view at 1080p. Shift the projection through one pixel in eighth-pixel
increments along each axis. Measure the RMS second difference of luma
within 0.82 radii, averaging the two sweeps. For F1, F6 and F10 it was
4.51, 3.31 and 3.64 on High and 3.40, 1.03 and 1.36 on Low. No isolated
upward spike exceeded 25.5 levels. Hold the centre fixed and rotate
the ball in steps of 7.5° for 24 poses, this time measuring inside
0.85 radii. The corresponding numbers were 4.48, 4.63, 5.77 on High
and 1.34, 2.31, 2.91 on Low. The earlier unfiltered highlights gave
16–24 on High. Inspect the full sequence at speed as well as enlarged
views of the silhouette.

## Framing the ball

Freeze the post-guide-change trajectories for Apex Circuit, Sky Deck,
Deep Current and Feature Lab. For each game g from 0 to 191 use
`game_seed(1937, g)`, its `bot_seed`, the default table-aware soak bot
and Standard, Expert, Novice in rotation. Record centre, profile radius
and layer from every snapshot up to 120 s or 2,401 consecutive empty
ticks. Split after game 95. Keep the second half for confirmation.

For F4, F5 and F6 at 3840 × 2160 and 1080 × 1920, take the signed distance
to each side of the viewing frustum. A sphere clips when the minimum
falls below its radius. Solve for the two tangents to the sphere to find
the actual pixel margin. Check solid occlusion separately. Route layer 4
in Feature Lab to the backbox test below.

Fitting the flat print cut into the top of the ball in Sky Deck F6 at 4K
in 93 of the first 96 games (65,198 ball ticks, longest run 481 ms).
In the other half it clipped in 95 games (71,353 ball ticks, worst cut
36.36 px). Keep both rear corners at the height of the raised return
and guard as well as the original four corners. Limit this allowance to
the smaller of 100 mm and 9% of the playfield length. Across all
97,236,609 playfield ball positions, all six combinations cleared. The
smallest measured margin was 30.2 px. See `camera_impl_presets` and
`camera_impl_render_gpu` for raised approaches and image checks.
A portrait crop that loses the upper edge can still show a plausible
ball centre. Inspect the complete rim.

## Mini-playfield in the backglass

In the same sample, 161 Feature Lab games reached the backbox for
474,991 ball ticks. Check the actual profile and current GI at transfer,
especially the fluorescent ball. Its finish, as well as radius and
centre, must invalidate the cached scene. Use `backbox_gpu` to test
sphere size, colour and motion through fractional pixels. Check the
composite with art both behind and in front of the playfield.

Compare resolutions in the same miniature scene with the same lighting.
For Expert use seeds 8681126320232590512 and 17617901163354627130.
Take every eighth tick from 19,583 through 20,443 on the first and
every sixteenth from 13,917 through 14,861 on the second. For the
larger two viewports take every sixth of these frames. Keep frames
with the whole projected ball inside the fitted rectangle. Subtract
each matched frame with that ball removed. Use Rec. 709 luma weights
on 8-bit display values and compare the difference images inside the
projected radius plus 0.62 px. Weight each frame equally in the RMS.

The control uses one sample and a 24 × 16 sphere. The comparison uses
the same 4:3 fit and a 96 × 64 sphere with eight samples per axis
(six for the larger two sizes). Resolve each sample grid inside the
composite pass. For the revised version use a 48 × 32 sphere and
the per-axis counts below. A 90 × 67 viewport contains an 89 × 67
picture, so changing the viewport to approximate the sample grid
would also change the projection.

| Viewport | Frames, steel / fluorescent | Samples per axis | Steel RMS | Fluorescent RMS |
|---|---:|---:|---:|---:|
| 90 × 67 | 107 / 46 | 4 | 24.92 → 3.33 | 32.68 → 3.26 |
| 281 × 210 | 107 / 46 | 3 | 16.31 → 2.89 | 20.81 → 3.92 |
| 422 × 316 | 18 / 8 | 2 | 12.33 → 3.86 | 16.72 → 6.01 |
| 512 × 384 | 18 / 8 | 2 | 11.58 → 3.67 | 16.23 → 5.40 |

For the smallest view, track the centroid weighted by absolute
luma change within the same mask. Mean distance from the reference
fell from 0.159 to 0.024 px and 0.182 to 0.027 px respectively.
Five samples instead of four gave another 0.007 px for steel.
At 281 × 210 going from three to four cut RMS by another 0.89
and 1.11 levels, at 78% more samples. Check geometry independently
of the light. Move a uniformly lit ball in sixteenths of a pixel.
For a 2880 × 2160 backglass use quarter pixels. Compare against
the perspective silhouette of the sphere integrated over each
pixel. At that size the maximum area error fell from 0.69% to 0.22%.
Increasing the mesh again to 72 × 48 cut mean absolute coverage
error divided by circumference by only 0.004 px.

Cap the supersampled side at 1024. On one software raster thread,
time 108 moving poses in three orders, submitting only the backglass
and waiting for each completion without readback. At 844 × 633 the
median rose from 20.48 to 31.51 ms with two samples per axis. Against
a four-per-axis reference the extra pass density reduced the mean
centroid error from 0.041 to 0.017 px and 0.060 to 0.032 px. Larger
views retain some edge shimmer at native resolution. These measurements
compare rendering choices on this machine. Hardware frame rates
remain unmeasured.

The same resolve runs on score drums. Check the four drums in
`spec_5_5_gpu::reels_change_only_their_own_region` at 320 × 240.
In this deliberately small fixture the green overlay hides the left
pair. First verify isolation of the units and tens and repeat the
original score. Relative to the old fixture, 89 pixels changed, all
within X = 162…186 and Y = 114…125 inclusive. A single sample either
filled a pixel with black ink or missed a stroke completely.

For a separate reference, draw the original scene at 3840 × 2880.
Group 12 × 12 samples of the right two drums per pixel. Separate the
opaque cream and ink from the blue backing by the nonzero red channel.
Take the RMS of the covered samples per colour channel, weight by
coverage, then add the uncovered share of blue. Over the 268 pixels
touching the drums, RGB RMS error in 8-bit levels fell from 50.07 to
9.47, including 88.40 to 15.57 over the 63 pixels touching ink. With
a direct arithmetic mean the overall error was 46.70 → 13.26. Retain
the new snapshot after both checks, with the same tolerances. The
central face here is less than four pixels high. Use a larger image
for reading the numerals.

## Sampling in motion

### Light crossing a polished sphere

Isolate the filter from the later change to steel. Use the chrome
reference in `shadows_gpu_tests` with normal reflectance near 0.94,
a black environment and an emissive strip with half dimensions
a = 0.03125 and b = 0.625 at unit distance. For a mirror sphere the
projected area per unit solid angle is R²/4. The strip subtends
Ω = 4 atan(ab / √(1 + a² + b²)). Normalize summed linear luminance by
R²Ω/4 and the test material's specular factor. Sweep eight 1/8-pixel
phases at radii 4, 6, 9, 13 and 19 px. Turn the light from facing the
eye through 0, 37, 63, 91, 112, 150 and 180°.

Across the 35 combinations the mean absolute departure of normalized
flux from 1 fell from 0.156 to 0.097 and mean coefficient of variation
from 0.114 to 0.041. The lowest phase rose from zero to 0.484. Integrate
only samples inside the projected disc. Raising the sample limit per
axis from 8 to 10 and 12 reduced mean error to 0.089 and 0.091. Keep
8 and decrease the rate as the ball grows on screen. The edges of
the captured environment are adjacent in direction space and can be far
apart in texture space. Include grazing angles and both poles.

### Exposure during a shot

Use the diverter shot and Deep Current transfer above. Isolate translation
by holding the camera, spin orientation and moving parts fixed. For each
snapshot, place the same sphere at 24 equally spaced midpoints over a
2 ms shutter using its instantaneous velocity. Disable its analytic blur
for these samples. Use 0.12 exposure, the linear tone map and the
preset's bloom settings. Decode the stored sRGB, undo the exposure and
average before applying the film curve and sRGB encoding. Compare with a single
draw using the same exposure and the normal motion settings. This tests
the translation approximation even near a contact. It does not predict
the acceleration or rotation during a real shutter interval.

Average per-image RGB RMS error in 8-bit levels. Use the swept disc
expanded by 1 px and the band within 1.25 px of the original rim.
Also measure the fastest subset by the projected distance over 2 ms.

| Set | Swept disc | Rim | Fast rim |
|---|---:|---:|---:|
| 42 High 4K views | 9.77 → 8.00 | 17.24 → 12.20 | 23.18 → 14.39 (15 at ≥10 px) |
| 90 additional 1080p views | 9.10 → 8.24 | 12.38 → 10.68 | 19.05 → 14.98 (20 at ≥4 px) |

For the first set take the selected route in F6 and F10. Capture at
7450, 7908, 8220,
9018, 12066, 12100, 12127, 12140, 12172, 12207, 12244, 12279, 12301,
12314, 12359, 12421, 12804, 14265, 14305, 14425, 14540 ms. For the
second set take the retracted route in F1, F6 and F11 on Medium and
High at 7540, 7906, 8420, 12073, 12092, 12137, 12190, 12273, 12330,
12451, 12506, 12584 ms. Add Deep Current F6 and F10 High at 2729,
3002, 3022, 4224, 4283, 6237, 6722, 6785, 6860 ms.

Inspect partial coverage against the static background and the moving
reference. A hard ring can remain at the ball's centre pose. Reconstruct
a mixed destination only between the same visible ball and a farther
surface. Test near occluders, intervening glass, stale tags and motion
tangent to the edge separately (`post::tests::coverage`).

### Small windows

Hold Low at its half-size render target. Render 432 × 540 centre crops
of 800 × 540 views at 1× and 6×, keeping the full camera projection.
Use Apex Circuit, Deep Current and Penny Fair F3 and F6, Sky Deck
F1, F3, F6, F7 and F10, Bell Garden F3 and Feature Lab F6. For the
reference, average 6 × 6 linear RGB blocks then encode for display.
Measure luma RMS on edges where the reference differs by over 10
levels from a Gaussian of σ = 0.82 px. Repeat the 1× captures shifted
by 0 to 2 output pixels in quarter-pixel steps on each axis.

Compare 31 alternative reconstructions offline, including sharper and
softer bilinear, bicubic, Lanczos, two-triangle and direction-dependent
filters. Recover the source by solving the separable linear interpolation
equations in the square-root display signal. Resynthesizing the current
filter differed from the renderer by under 0.03 levels on average in the
Apex Circuit F3 and Sky Deck F6 controls. The best edge RMS moved from
39.58 to 39.45 but RMS second differences rose from 20.28 to 21.07.
Bicubic gave 39.72 and 26.75. Retain the single bilinear sample after
tone mapping, preserving the soft limit on the influence of bright
reflections. Small labels and subpixel geometry remain resolution-limited.

## Final checks

These results are for a clean Linux build with software Vulkan and no
display, sound device or browser toolchain. Evidence is in
`target/gate_a3/`.

| Check | Result |
| --- | --- |
| Gate A3 at `cf02d5de7d9f` | Pass. 117 views, readiness, bundle and negative checks. |
| Gate A2 inside A3 | Pass. Nine 1,000-game runs across three tables and three skills, no findings. 20 of 20 sampled replays identical per table. |
| Input to picture | 161 presses, none stalled, at most 2 frames to photon, 60,000 ticks with none dropped. |
| Tick cost in play | 99th percentile 18 to 23 µs. |
| Physics tests | 133 test programs, no failures. |
| Tests that need no GPU | 4,860 passed, 25 ignored, none failed. |
| GPU, audio and app tests | 3,842 passed, 17 ignored. Four failed at the checkpoint, all stale tests or references (below). |
| Format and lint | Clean, including the GPU feature set. |
| High frames | Two 4K and seven 1080p Sky Deck frames and their 1:1 crops inspected. No defect found. |
| Shot in motion | 18 frames from flipper stroke to the upper deck at 1 ms steps. Coherent. |

Three defects in the checkpoint surfaced in these runs. All three were
in tests or fixtures and none changed what the ball does.

- Six replay recordings for Apex Circuit and Feature Lab carried the
  table hash from before the last edits to those tables. They were
  regenerated. The inputs are byte-identical and only the hash and the
  checksum changed.
- The material test expected the plain orbit gate flap. It now accepts
  the slotted sheet that hangs from the pin, and checks that the
  original outline survives.
- Sky Deck's scenery was 8,057 triangles against a limit of 8,000. The
  caps on the underside of the sling window surrounds and screw bosses
  rest on a plate and cannot be seen. Removing them leaves 7,977.
  The limit is unchanged.

### Unverified

- **Display and sound timing on real hardware.** This machine has no
  monitor or sound device. The key-to-photon figures here (median
  233 ms through a software rasterizer) say nothing about a real GPU.
- **Browser parity.** No WebAssembly toolchain is installed. The browser
  code is unchanged since the checkpoint, where parity passed.
- **Ray-traced clearcoat.** The software Vulkan driver has no ray query.
- **Coverage.** The coverage tool is not installed. The three fixes
  touch two tests, six fixtures and one scenery builder.
- **Fast rebounds from static rubber.** The filmed contacts stop at
  1.21 m/s, so nothing here measures a post above that speed. The
  fixed 0.65 stays: it sits inside the measured spread, and a loss law
  with no measurement behind it would change every recorded shot.

## The second batch

A survey of the physics and rendering code after the checkpoint picked
changes that are confined in effect and need no new geometry.

### Ball contact

- **Ball on ball.** Two balls shared the 0.60 rebound of a steel ball on
  a wire guide. Hardened steel balls rebound near 0.9. Ball-on-ball
  contact has its own table, 0.90 for steel on steel. Measured ratio
  0.90000 head-on and oblique from 0.2 to 3 m/s. Momentum is conserved
  and energy never rises.
- **Captive ball.** A struck captive ball rolled at the full struck
  speed, about 40% more energy than it received. It now slides under
  floor friction and settles to 5/7 of the struck speed (measured
  0.7143). Up a slope it reaches 71 to 84% of the height its energy
  allows. The old model reached 140%.
- **Other ball materials.** Ceramic, plastic and resin balls fell back
  to their free rebound (0.78 to 0.84) on steel, plastic, acrylic and
  some rubber. Nine pairs were added beside their neighbours, 0.45 to
  0.72. These are engineering values, like the rest of the table.
- **Stacked balls on a moving floor.** At the higher rebound a
  five-ball column sank 50 um into a rising floor when one disturbance
  used up the event budget of a sub-step. A frozen ball beside a body
  that moves this tick now gets an extra sub-step boundary. The sink is
  under 0.1 um.

A lone steel ball that touches neither another ball nor the captive
ball follows the same path bit for bit. The steel replay reference is
unchanged.

### Picture

- **Medium.** The default preset on hardware had no anti-aliasing. It
  now filters edges after tone mapping and skips ridges and one-pixel
  lines. Stair-step error falls to 0.13 to 0.57 of its value on slopes
  from 1/8 to 0.6. A thin-stroke pattern keeps 91% of its variance.
  Low and High are unchanged.
- **Lamp shadows.** Each lamp within 0.15 m casts a soft shadow of the
  ball from a 5 mm bulb. The uniform darkening around the ball is
  reduced so one lamp is not shadowed twice. The contact ratios at F1,
  F6 and F10 are 0.29, 0.29 and 0.77 against a limit of 0.80.
- **Inserts.** A lit insert is brightest at its centre and falls to
  0.35 at the rim with the same mean. Flush inserts carry the
  playfield's lacquer.
- **Texture filtering.** Material textures use 16x anisotropic
  filtering on hardware. It stays off on software adapters, where it
  put an 11% error at magnified texel centres. It has not been seen on
  a real GPU.

### Results at `87e712aa7ea5`

Linux, software Vulkan. Lint is clean. 4,868 tests that need no GPU
pass. Of the GPU, audio and app tests 3,853 pass and five fail. The
gate and its soaks have not been run on this batch.

One failure was an expectation that predates the lacquer on inserts and
is corrected. The other four were scripted scenes whose history passes
through a contact that was changed on purpose. Turning off each new
mechanism in turn showed that none is moved by the extra sub-step
boundary and none involves a lone steel ball.

| Test | Why it moved | Re-derived route |
| --- | --- | --- |
| `real_flipper` `launch_dead_bounce` | The launch-button plunge strikes the captive ball, which now returns the ball at 0.90. The ball goes left and never reaches the right bat. | Two manual pulls. No launch-button route exists: 1,409 press times, 16 press lengths and 800 later-ball relaunches all follow the path into the captive ball. Pull 0.621 gives dead contacts at ticks 5,239 and 5,512; pull 0.6395 still gives 4,313 and 4,718. Fourteen of 1,500 pull strengths give a route that passes every check. |
| `real_motion` `spinning_drop_grazes_the_top_edge_of_the_pocket` | A steel and a plastic ball. The plastic ball now lands about 25 mm to the right of the pocket edge and comes no closer than 17.5 mm for any deck delay, rhythm period from 180 to 260 or stroke step. | Seed 66 with a 50 ms deck delay. The graze is at tick 17,898: closing 0.797 m/s, rebound 0.279 m/s, ratio 0.35000. Four grazes in 150 seeds, all at 0.35000. |
| `real_motion` `upper_deck_roll_off_is_a_ballistic_drop` | The plastic ball reaches the drop with different spin. At delay 64 the return deflects +0.0053 m/s where a negative value is required, and at delay 56 the other return no longer flies. | Delays 67 and 55. Deflections -0.00506 and +0.00164 m/s against the 0.0005 m/s threshold. Both windows are one delay wide. |
| `spec_7_1_soak` `sky_deck_multiball_replay_is_deterministic` | The 75 s scripted game diverges after the second captive hit and no longer starts multiball. | Rhythm period 319. The second ball arrives at tick 11,998. Of the periods from 310 to 400, 35 reach two balls. The bounded soak and the profiler test that share the period pass. |

Every assertion and threshold in the four tests is unchanged. Before
each new route was accepted, the search that found it reproduced the
old one with the changed contacts turned off: dead contacts at ticks
2,719 and 3,027, the graze at step 17,918 with ratio 0.34999, a
negative deflection at delay 64, and two balls at tick 29,805.

The routes are narrow. A later change to ball-on-ball, captive or
plastic-ball contact will move them again.

### Feature Lab's bot replay

Feature Lab has no captive ball, yet its 60 s bot recording changed with
this batch. Its Glo-Ball mode puts a plastic ball into play beside the
steel one. The two first collide at tick 15,975, and that contact now
uses the ball-on-ball table: steel on plastic at 0.80 where it fell back
to 0.50 on the guide pair. The bot reacts to the new paths, so its
recorded inputs differ. With the ball-on-ball table turned off the old
recording returns byte for byte; turning off any of the other three
changes makes no difference. The state is identical through tick
15,974, which includes all the single-ball play, and the fixed-pattern
recording with one steel ball is unchanged.

### Full pass on a Windows machine

A Ryzen 5800X with an RTX 4070, Windows 11. The gate ran in WSL (Ubuntu,
Xvfb, software Vulkan) at `428e237f`, the environment the reference
images come from. Lint and tests also ran natively, with the GPU tests
on the RTX 4070.

| Check | Result |
| --- | --- |
| Gate A3 with soaks, WSL | Pass. Views, readiness, bundles and negative checks. |
| Gate A2 inside A3 | Pass. Nine 1,000-game runs. No stuck, endless or escaped ball. 20 of 20 sampled replays identical per table. |
| Long balls | Two in 9,000 games, both Sky Deck at expert skill: one ball stayed in play past five minutes while hitting a normal spread of switches. The checkpoint run had none. |
| Tick cost in play | 99th percentile 18.7 to 28.2 µs across the nine soaks, in WSL with two threads. The checkpoint measured 18 to 23 µs on a different machine. |
| Input to picture, WSL | 163 presses, none stalled, at most 2 frames to photon, no tick dropped. |
| Format and lint | Clean. Clippy also clean natively, including the GPU feature set. |
| Tests that need no GPU, native | 4,853 passed, 25 ignored, none failed. |
| GPU, audio and app tests, RTX 4070 | 3,804 passed and one failed of 3,805. No image comparison failed. |

The one failure was the check that each table's committed rules file
matches a rebuild. It had two causes, and the second was older than
this work.

- On a Windows host the two `generations` rebuilds differed by two
  bytes each, a backslash in an embedded source path.
- On any host the same two rebuilds depended on the checkout directory.
  The guest SDK lies outside each rules crate's workspace, so the build
  tool hashed its absolute path into symbol names, and the hash moved
  the code layout. Of ten Linux directories tried with the old scripts,
  `generations` matched in nine and its `deep_current` table in six.

The scripts now build from a staged copy in which the SDK sits under
the crate's own workspace, so the hash depends only on a relative path,
and they remap the whole source path. All five tables rebuild to the
committed bytes on Windows and in three differently named Linux
directories. The committed files are unchanged.

That check returns early when the WebAssembly target is not installed,
which is how a Linux run first appeared to pass in 0.07 s without
comparing anything. Runs here set `PIN_REQUIRE_WASM32=1` so a missing
target fails.

A first gate run dropped 83 of 60,001 ticks (0.138% against a limit of
0.1%) while a native test run was using eight cores. Repeated on an
idle machine it dropped none. The limit is unchanged.

The workspace format check cannot run natively: the command line
exceeds the Windows length limit. It ran in WSL.

### Seen on hardware

At `7022f7aa`. DX12 on the RTX 4070, presenting to a 1280 by 720
virtual display at 60 Hz. No monitor is attached, so nothing here measures light leaving a
panel. Captures and scripts are in `target/fidelity-step3/`.

- **Anisotropic filtering.** 16x is in effect and makes no visible
  difference. Gradient RMS in the far third of the print is 28.84
  against 28.38 at 1x, and the shimmer index is 0.394 against 0.395.
  The lit print is sampled at an explicit mip level through its own
  four-tap filter, which hardware anisotropy cannot act on.
- **Medium in the live window.** In five regions the presented frame
  is closer to the offscreen Medium frame (mean difference 2.95 to
  6.19) than to the same frame without anti-aliasing (3.95 to 7.24).
  Thin wires and the title survive. Apron card text is illegible at
  720p on every preset.
- **Lamp shadows.** Correct and invisible at play size. A shadow
  darkens the playfield by 3 to 4% at the median, and 4 to 9 pixels fall
  below 0.9 at the 1080p player view. No pixel is shadowed twice. A
  12 mm source in place of 5 mm changes nothing measurable: the lamps
  are dim, the shadow term is not weak.
- **Insert hotspot.** Centre to rim is 1.53 in close-up against 1.06
  when uniform, with the mean kept. At the 1080p player view an insert
  is 4 to 7 pixels in radius.
- **Frame pacing.** 60.00 frames per second on every preset. GPU time
  per frame is 0.22, 1.04 and 1.53 ms on Low, Medium and High.
- **Input timing.** Key to present is 20 to 24 ms at the median and 36
  to 38 ms at the 99th percentile, with no tick dropped. A press reaches
  the simulation within 0.16 ms of being sent.
- **Key timestamps on Windows.** The windowing library stamps keyboard
  messages from the 15.6 ms system tick, so each stamp is up to 15.6 ms
  early. The app's forwarding figure read 6.4 ms at the median and
  15.15 ms at most against a 10 ms limit, and some presses were counted
  as three frames. With raw keyboard input the figure is 0.14 and
  0.18 ms and no press takes three frames. The flip itself was never
  late. To be fixed in the next batch. Both traces, 65 presses each on
  Medium, are in `target/fidelity-step3/key-timestamps/`.
- **Sound.** A device opened. The app does not report its name, block
  size or latency, so sound timing was not measured.

The earlier before-and-after frames labelled as lit had every lamp
dark. They show the room, floor and ball reflection and nothing about
lamps.

Still open: an independent verification, and a native Windows driver
for the windowed latency test, which depends on Xvfb and X tools.
