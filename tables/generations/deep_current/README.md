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
   when the steel ball drops into the chamber. From the second ball until
   your first dive, each ball starts with the bell open for 10 s. Every
   dive turns the tower to its next face.
3. Gravity now pulls the ball away from you. Use the same left and right
   buttons to bat it back towards the three coral bells. Each hit pays
   2,500. Hit all three on one ball for another 25,000. The set resets and
   can be collected again.
4. A missed return feeds the far cup. Its switch starts a 400 ms hold,
   then a coil launches the same ball back above the glass. The chamber
   cannot lose the ball; on the surface, the gap between the flippers and
   the two outlanes drain to the trough and cost a ball.

The two rubber guide posts above the window turn shallow shots back
toward the flippers. Aim outside the left post to send the ball around
the head of the table. If it reaches the shooter lane, launch it again
without losing a ball.

## Layout and checks

The window spans 328 × 560 mm. Its floor descends from −44 mm to −139.2 mm
in the table frame. The 17% grade reverses the main 6.5° pitch. The
entrance skirt dissipates a direct high-speed shot. Overlapping guide
panels extend the chamber walls to within 0.5 mm of the window underside.

An outlane runs outside each inlane guide. Rubber posts cap the outlane
dividers. A rubber bump on each side wall knocks a ball rolling down the
wall away from it, so only some of those balls reach an outlane. The right
divider rises past the point where the plunge crosses the table, so the
plunge always feeds the right inlane.

The chamber bats are 65 mm long. The gap between their tips is wide
enough that the far cup takes the ball back within a few returns, even
for a careful player.

The back of the diving bell slopes at 18.4°, so a ball that falls onto
it from above rolls off. If no playfield switch closes for 6 s during a
game, the rules search for the ball: they index the tower every 2 s
until a playfield switch closes. The cabinet buttons do not count.

The clearance tool verifies the switch-operated vertical up-kicker (VUK)
as the chamber's exit. A second transition zone would bypass the lift.

Run `cargo test -p pin_sim --test deep_current` for a real-input replay,
closed-gate check, lamp handoff, controlled shot from below, lift, drain
and Lua/Wasm state-hash comparison. With seed 1, press Start at tick 1,
Launch at 500 and Action at 650. Flip right at 2508 and again at 3949.
Hold each button for 65 ms. The lower shot raises the score from 2,500 to
5,000 by tick 4049. Without the second press, the score stays at 2,500
through that tick. The cup closes at tick 6707 and the ball rolls to
its seat by tick 6915. At tick 7108 the coil fires and the landing lights
come on. The ball travels 136.5 mm up the clear tube, reaches the lip at
tick 7193 with 45,000 points and rebounds off the playfield at tick 7437.
The game advances to ball two at tick 10825.

Rebuild the browser guest with
`rules-wasm/rebuild.sh` in this directory after editing its Rust source.
