# Deep Current

A three-ball, single-player dive through a glass-bottomed playfield. Build
from the repository root with `sh tables/generations/deep_current/build.sh target/deep_current`.
The bundle includes a modern colour display, nine original media assets,
a price card and instructions. Play is free.

## How to play

1. Start and launch. The left-hand disc spins clockwise. Hit the sonar tower
   for 1,000 to 4,000 points. Its four faces index one quarter-turn per hit.
2. A tower hit or the Action button opens the diving bell. Shoot through
   the lit centre gate between the lower flippers. The surface lights dim
   when the steel ball drops into the chamber.
3. Gravity now pulls the ball away from you. Use the same left and right
   buttons to bat it back towards the three coral bells. Each hit pays
   2,500. Hit all three on one ball for another 25,000. The set resets and
   can be collected again.
4. A missed return feeds the far cup. Its switch starts a 400 ms hold,
   then a coil launches the same ball back above the glass. Only the main
   trough costs a ball.

## Layout and checks

The window spans 328 × 560 mm. Its floor descends from −44 mm to −139.2 mm
in the table frame. The 17% grade reverses the main 6.5° pitch. The
entrance skirt dissipates a direct high-speed shot. Overlapping guide
panels extend the chamber walls to within 0.5 mm of the window underside.

The clearance tool warns that the diving bell has no matching exit zone.
The chamber is enclosed. Its only exit is a switch-operated vertical
up-kicker (VUK). A second transition zone would bypass the lift.

Run `cargo test -p pin_sim --test deep_current` for a real-input replay,
closed-gate check, lamp handoff, controlled shot from below, lift, drain
and Lua/Wasm state-hash comparison. At seed 1 the replay presses Start,
Launch, Action, Right and Left on ticks 1, 500, 650, 2650 and 4115. Each
button is held for 65 ms. The lower shot raises the score from 7,500 to
10,000 by tick 4200. The ball surfaces at tick 10267 and drains before
tick 13200. Rebuild the browser guest with `rules-wasm/rebuild.sh` in
this directory after editing its Rust source.
