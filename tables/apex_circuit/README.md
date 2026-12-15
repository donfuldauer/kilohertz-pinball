# Apex Circuit (v2, #118 KP-037)

A single-player table on the `classic_standard` cabinet (514 × 1070 mm
playfield, 6.5° pitch), redesigned in v2 to the table design rules of SPEC
Appendix F (layout and flow, art) from the Subphase 6.1 table built on the
grey box's Gate A1 geometry (`tables/greybox`). It has:

* two 76 mm lower flippers, `left_flipper` and `right_flipper`, with Zipper
  mode ("Firewall Save");
* a 55 mm upper-left flipper, `left_upper`, at 10 o'clock, fed by the left
  orbit's lower end;
* two slingshots, one directly above each flipper, and an inlane and an
  outlane on each side, separated by a rubber post (the shorter left lip
  leaves space for a side drain, so nudge early to protect the ball);
* a 3-bumper cluster;
* a left orbit with a spinner (`left_spinner`) and `orbit_top`;
* a right orbit corridor (`right_orbit_entry`) up beside the ramp to the top,
  through a one-way gate (mech `walls[24]`, coil `orbit_gate_coil`), where it
  meets the plunge path through the Powerball detector (`magnet_eddy` +
  `magnet_opto`) and both turn into the left orbit;
* a closed top: a roof over the top lanes, the closed gate and the
  enclosure's top form one floor sloping down to the shooter lane, so a ball
  that stalls on the top strip (a weak right orbit, a slow left-orbit loop)
  rolls into the shooter lane and is relaunched round the left orbit;
* an upper-right cross-shot jackpot ramp (wireform, layer 0 → 2 → upper deck
  on layer 1, `ramp_entry` / `ramp_made`) inside a walled enclosure: the ball
  stops on the deck and rolls back down the wire, out of the ramp's mouth
  into the right inlane;
* the Apex Magnet `apex_magnet` in front of the lock scoop, under its visible
  cap beside its insert `magnet_lamp`, off the plunge path;
* a 3-bank of drop targets (`drop_1..3`, one reset coil);
* a centre lock scoop (VUK `lock_scoop`, approach opto `lock_lane`) that
  ejects back into play;
* three skill-shot top lanes (`lane_1..3`, under the roof, entered from
  below) and two inlane rollovers;
* lit arrow inserts in front of every shot, GI bulbs and flasher domes,
  plastics and the theme's part styles (`[theme]`, `[[part_styles]]`,
  `[[parts]]` in `table.toml`);
* a dispenser `feed` (four steel balls, then the ceramic Powerball), the
  plunger, a two-switch trough and the tilt switch.

See `docs/DECISIONS.md` for the design choices behind #118.

Walls, posts and guides are 35 mm tall (REQ-VIS-006); only the cabinet's
outer wall rises to the 90 mm glass. No ramp, wireform or deck passes over a
wall, and no playfield ball can get under the wire or the deck (they are
inside the ramp enclosure), so no ball is ever drawn through them.

Only the sources live here. The generated `playfield.glb`, the merged
`table.toml` and the generated art and sounds are build output and are not
committed.

| File | What |
| --- | --- |
| `layout.toml` | `pin_tablegen` layout: walls, posts, orbit lane, right-orbit corridor, top lanes, ramp enclosure, upper deck, inserts |
| `glass.toml` | playfield glass underside, 90 mm (over the 35 mm walls; the tallest parts are the ramp covers and deck rails) |
| `cabinet.toml` | the `classic_standard` cabinet preset, nothing overridden |
| `table.toml` | base manifest: switches, coils, lamps, flippers, mechs, magnet, ramp spline, layer transitions, dispenser, shots, modes, sounds, scenes, persist keys, theme, part styles and parts |
| `rules.lua` | rules (integer only) |
| `rules-wasm/`, `rules.wasm` | the Wasm port of the rules (Subphase 6.3; `rules-wasm/rebuild.sh`) |
| `backglass.toml` | illustrated racing translite and 128 × 32 orange DMD |
| `display/*.toml` | dot-matrix scoring, mode, bonus and record scenes |
| `build.sh` | the one-command build |

## Build

From the repository root:

```sh
tables/apex_circuit/build.sh target/apex-bundle
```

This works like `tables/greybox/build.sh`. It runs `pin_tablegen`
(layout → `playfield.glb` + merged `table.toml`) and copies the rules,
backglass, layout, glass, cabinet and scenes. Then it runs `pin_assetgen`
for the audio, fonts, playfield and cabinet art (the `[theme]`:
title "Apex Circuit", its palette and the `circuit` motif, seed 0). Last,
`pin_tablegen validate` checks the ball clearances and that every collider is
drawn. The tests build
the same bundle with `build_apex_bundle(out_dir)` in
`crates/pin_app/tests/apex_support/`.

## Run

```sh
cargo run -p pin_app -- --table target/apex-bundle
cargo run -p pin_app -- --headless-ticks 10000 --table target/apex-bundle
```

Soak (Gate A2 style):

```sh
cargo run --release -p pin_sim --bin pin_sim -- soak target/apex-bundle \
  --games 60 --seed 1 --skill standard --threads 1 --gate a1 --out target/apex-soak
```

## Rules

All points are integers. "Multiplied" means times the playfield
multiplier: the combo level (1..5), times 2 during Powerball Mania, capped
at 10.

* **Game.** START begins a 3-ball game from attract (or game over). Each ball
  is served from `feed` into the shooter lane and launched with LAUNCH: once
  the ball rests on the plunger tip the auto-plunger coil is pulsed for 60 ms,
  so the rod strikes it once at full speed (the old 300 ms pulse struck it
  twice). The plunge rides the corner wall along the top, over the roof of the
  top lanes and into the left orbit, out to the upper-left flipper. A ball in
  the shooter lane (a stalled orbit that rolled down the closed top) is
  launched the same way. Ball 2 is the
  ceramic Powerball; balls 1 and 3 are
  steel. A ball ends when it drains into `trough_1` / `trough_2`. After the
  bonus (2 s) the next ball is served. During attract, the shot arrows race across the
  playfield, ending in a double flash.
* **Ball save.** On ball 1, drain within five seconds of passing the
  shooter lane after reaching the detector with at most one bonus hit
  and the machine serves ball 1 again. This happens once per game.
* **Extra ball.** Knock down the three-target bank and shoot the lit
  centre scoop on the same ball to earn one more turn after ball 3.
  This award is available once per game. The extra turn uses steel.
* **Match.** At game over the machine draws a digit from 0 to 9. If it
  matches the tens digit of the score, the knocker sounds and the
  lifetime replay counter increases. The table is free play.
* **High score.** If the final score beats `high_score`, it is stored and
  the `scene_high_score` entry scene shows for 3 s. There is no initials
  input. Then `scene_game_over` shows, and attract returns 4 s later.
* **Skill shot.** A plunge (the ball runs up the shooter lane past the
  `shooter_lane` opto) opens a 6 s window. Lit lane = `lane_((ball − 1) mod 3) + 1`, so it rotates per
  ball. The first top-lane rollover in the window scores 10,000 × ball
  number on the lit lane (`skill_shot_count` + 1, `scene_skill_shot`), or
  1,000 on another lane. These awards are fixed. Outside the window a lane
  scores 1,000, multiplied.
* **Combo (`combo_chain` mode).** A left-orbit pass (a spinner pulse) feeds
  the upper-left flipper. A shot switch within 4 s of the feed or of the
  previous combo hit steps the combo level 1 → 2 → 3 → 4 → 5, so the
  multiplier goes 2x..5x. The shot switches are `orbit_top`,
  `right_orbit_entry`, `ramp_made`, `lock_scoop_sw` and the drop targets.
  After 12 s without a combo hit the level drops one step; a drain resets
  it. The first time a ball reaches 2x, `combo_chain` starts:
  `mode:combo_chain` + 1 and `scene_combo_chain`.
* **Powerball Mania (`powerball_mania` mode).** The magnet opto closes with
  no eddy-sensor edge within 30 ms: the ball is the non-conductive
  Powerball. Then `mode:powerball_mania` + 1, `scene_powerball_mania` shows
  and scoring doubles until that ball drains. A steel ball closes both
  sensors and never starts it. The detector is at the top right where the
  plunge and the right orbit turn along the top, so every plunge of ball 2
  passes it.
* **Right-orbit gate.** `right_orbit_entry` holds `orbit_gate_coil` (the gate
  at the corridor's top opens); 30 ms after `magnet_opto` closes (the ball is
  above the gate), or 1.5 s after the entry at the latest, it is released and
  the gate closes. These timers work in every state.
* **Apex Magnet.** Armed only while Overdrive Ready is lit, and then shown by
  its insert `magnet_lamp` (with the lock-scoop arrow): a ball closing the
  lock-lane opto gets a 40 ms pulse that pulls it into the lock scoop. It is
  never energised on the plunge path.
* **Shot arrows.** `arrow_left_orbit` while a ball is in play;
  `arrow_right_orbit` (and `flash_orbit`) while a combo runs; `arrow_ramp`
  until Overdrive is lit; `arrow_drops` until the bank is down;
  `arrow_scoop` (and `flash_ramp`) with the armed magnet. The GI is on from
  start-up. A bank completion also lights the scoop arrow until collected.
  Scoring switches trigger sounds and a short flasher pulse. Mode starts
  have a tone and their own display scene.
* **Overdrive and the action button.** 3 ramps (`ramp_made`) or 5 combo
  steps on a ball light Overdrive Ready (`overdrive_lamp`,
  `overdrive_ready` = 1, `scene_overdrive`). Overdrive is lost at the drain.
  Without Overdrive Ready, ACTION does nothing. With it, ACTION uses it up
  and does one of two things. **Selection rule:**
  * **Firewall Save** when `balls_in_play() == 1` and an inlane rollover
    (`left_inlane` / `right_inlane`) closed within the last 3 s (the ball is
    heading for the flippers). Both lower flippers zip closed (`set_zipper`)
    for exactly 5,000 ticks (5.0 s), then reopen. `firewall_save_count`
    + 1, `scene_firewall_save`.
  * **Apex Jackpot** otherwise. It scores 50,000 − 1,000 × (whole 100 ms
    since Overdrive was lit), at least 5,000. This award is fixed.
    `apex_jackpot_count` + 1, the award published in `last_jackpot`, then
    `scene_apex_jackpot`, which shows the award (`+{persist:last_jackpot}`).
* **Bonus.** At the drain the ball's counters are summed: ramps made, left
  orbits (`orbit_top`), right orbits, drop targets, scoops and top lanes.
  The bonus is that sum × 1,000 × the combo level. The amount is published
  in `last_bonus`, then announced with `scene_bonus`, which shows it
  (`+{persist:last_bonus}`).
* **Points (multiplied).** Bumper 100, sling 10, spinner pulse 50, orbit top
  2,000, right-orbit entry 1,000, magnet opto 2,500, ramp entry 500, ramp
  made 10,000, drop target 750, completed bank 10,000 (the bank resets 1 s
  later and at every new ball), lock lane 100, lock scoop 5,000 (held 1 s,
  then ejected), inlane 100. An inlane also awards a fixed 5,000
  points for returning the ball to the flippers.
* **Persist keys.** `ball`, `game_state` (0 attract, 1 game, 2 game over),
  `high_score`, `games_played`, `firewall_save_count`, `apex_jackpot_count`,
  `skill_shot_count`, `mode:powerball_mania`, `mode:combo_chain`,
  `combo_level`, `overdrive_ready`, `match_digit`, `replays`, `last_bonus` and `last_jackpot` (the
  last Apex Jackpot award).

## Playing the table

Start a free three-ball game with **1**. Press **Space** or **Enter** to
launch and use **Left Shift** and **Right Shift** for the lower flippers.
**Left Shift** also fires the upper-left flipper.
In the menu, press **I** or choose **Rules & pricing** to read the cards
under the front glass. The left card lists scoring values and the right
card explains the objectives. Press **Esc** to return to the menu. During
play, **T** triggers tilt.

When Overdrive Ready lights,
press **A** to activate Firewall Save after an inlane rollover or collect
the jackpot outside the save window.
