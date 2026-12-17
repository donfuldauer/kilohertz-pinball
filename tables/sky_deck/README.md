# Sky Deck (Subphase 6.2, variant B)

Sky Deck has two playable levels in the `modern_standard` cabinet
with a 514 × 1070 mm main playfield.

* **Main deck** (layer 0, z 0): two 76 mm lower flippers, two slingshots,
  inlanes and guarded outlanes, a rubber centre post between the drain
  channels, a two-switch trough, a shooter lane with plunger and auto-plunger,
  a centre VUK in a flared pocket,
  the suspended Falcon, the captive Newton ball ("Reactor Core" guard) and an upper-left
  wrap-around loop.
* **Upper deck** (layer 1, z 65 mm, clear acrylic) at the upper right: a
  52 mm `upper_right` flipper, an elevated 3-bank of drop targets, deck
  rails, and the acrylic return funnel (the gap beside the flipper's tip
  and the transition over the deck's lower edge) that puts every deck ball
  back on the main deck.
* **Left ramp** (wireform, layer 1) up to a landing at the deck height with
  the **Sky Bridge Diverter**: open, its blade turns the ball onto the Sky
  Bridge and the upper deck; closed, the ball stops at the landing's top
  rail and normally rolls back down the ramp to the main deck. The drive
  slides through a slot in the left guide. The bridge remains open to
  lateral movement and ball-to-ball contacts even with the blade home.
  A second pair of rails above the sides keeps lofted returns on the wire.
  The entry opto trips at the start
  of the rising wire. A ball passing under the ramp or rolling back
  before reaching the wire scores no ramp points. Every switch of the
  ramp (`ramp_entry`, `ramp_made`) is before the fork. The ramp, landing,
  bridge and upper deck share a collision layer so balls approaching from
  opposite directions meet on the rail or bridge. Balls on the main deck
  can pass underneath independently. The left guide bends in by 2 mm
  just above the entry to steer descending shots towards the left bat.
  The chrome runner pair uses 2.5 mm diameter rods on 13 mm centres.
  The `wire_rails` drawing follows both physical rail curves of
  `ramp_wire`. Its 1.25 mm radius keeps a descending ball visibly seated
  without excessive overlap at the landing. The contact curves, gauge
  and ball dynamics are independent of this visual setting.

Both slings use 20 N coils on this wide lower playfield. The rubber
centre post sits at (258, 100) mm, 12 mm below the resting bat tips.
Glancing hits can rebound onto the tips. The narrower of the two
drain paths still has 28.8 mm of clearance across the full bat sweep.

A 35 mm guide beneath the upper deck carries shallow corner rebounds
to the right return. Its lower end stops 58 mm short of the shooter
divider, enough for two balls to pass side by side. A short deflector
can bank the inside ball into the Falcon. It opens from 30 to 43 mm
from the shooter divider. The next guide starts 116 mm farther down,
leaving room for a second drop to pass a rebound off the wing. The
entrance to that turn is 33 mm wide.

The return runs single file between the back of the sling and the
outlane divider. The channel widens from 30 to 32 mm as it feeds the bat,
so two balls cannot form an arch in a narrowing throat. Behind the left
sling, a steel tip on the wooden guide lets following balls file into the
inlane and deflects a ball arriving alongside back onto the playfield. At the left
orbit the inner and outer screens follow the backs of the rolling rails. Each
leaves only 22 mm under the glass, less than the 27 mm ball diameter,
to keep a high cross shot out of the cavities behind the rails.

Design and calibration notes are in [DECISIONS.md](../../docs/DECISIONS.md).

Only the sources live here; the generated `playfield.glb`, the merged
`table.toml` and the generated art and sounds are build output and are not
committed.

| File | What |
| --- | --- |
| `models.toml`, `falcon.obj` | Falcon geometry, finishes, suspension and impact switch binding |
| `falcon.svg`, `falcon.png` | Editable Falcon paint sheet and its 512 × 512 export |
| `layout.toml` | `pin_tablegen` layout: walls, loop lane, ramp, landing, upper deck |
| `glass.toml` | playfield glass underside, 122 mm, with 35 mm interior guides and 100 mm shooter and orbit screens |
| `cabinet.toml` | body, mount and playfield preset |
| `rules-wasm/`, `rules.wasm` | matching WebAssembly rules and rebuild script |
| `table.toml` | base manifest: switches, coils, lamps, flippers, mechs, ramp and rail splines, layer transitions, dispensers, shots, mode, sounds, scenes, persist keys |
| `action.toml` | front button cap and its unpositioned `action_ready` lamp |
| `rules.lua` | rules with integer scoring for attract → 3-ball game → game over, Sky Bridge, Night Overdrive |
| `backglass.toml` | illustrated jet translite and 1920 × 1080 LCD |
| `display/*.toml` | LCD scoring, mode, award and record scenes |
| `build.sh` | the one-command build |

## Build

From the repository root:

```sh
tables/sky_deck/build.sh target/sky_deck-bundle
```

It runs `pin_tablegen` (layout → `playfield.glb` + merged `table.toml`),
copies `rules.lua`, `rules.wasm`, `backglass.toml`, `layout.toml`,
`glass.toml`, `cabinet.toml`, `action.toml` and every
file of `display/` unchanged into the bundle, runs `pin_assetgen` (illustrated
playfield and cabinet, sounds, fonts, backglass art; title "Sky Deck", the
table's palette, seed 0) and finally `pin_tablegen validate` (ball
clearances for `standard_steel` and `uv_globall`). The tests build the same
bundle with `build_sky_deck_bundle(out_dir)` in
`crates/pin_app/tests/sky_deck_support/`.

## Run

```sh
cargo run -p pin_app -- --table target/sky_deck-bundle            # windows
cargo run -p pin_app -- --headless-ticks 10000 --table target/sky_deck-bundle
cargo run --release -p pin_sim --bin pin_sim -- soak target/sky_deck-bundle \
  --games 200 --seed 1 --skill standard --threads 2 --gate a1 --out target/sky_deck-soak
```

## Playing the table

Start a free three-ball game with **1**. Press **Space** or **Enter** to
launch and use **Left Shift** and **Right Shift** for the lower flippers.
**Right Shift** also fires the flipper on the elevated deck.
In the menu, press **I** or choose **Rules & pricing** to read the cards
under the front glass. The left card lists scoring values and the right
card explains the objectives. Press **Esc** to return to the menu. During
play, **T** triggers tilt.

Press **A** to open the bridge or start Night Overdrive when ready. On a new
record, press **A** to cycle your pilot number from 0 to 9.

## The Falcon

Aim at the gold wings above the Reactor Core, to the right of the centre
VUK. The tail sits across x = 338…398 mm at y = 660 mm. A central hit
pushes the aircraft upfield. Hit the left and right ends to see it turn
in opposite directions. A glance off a wing can push it sideways.

The right wall of the VUK folds back above its mouth. The bend guides
descending balls into single file beside the left wing. From below, the
two flared faces still funnel a shot towards the scoop at (257, 692) mm.

The [model source](falcon.obj) is a closed delta wing with a blue canopy,
white nose, gold wing panels and dark exhausts. The shape measures
60 × 64 × 32 mm. Its four finishes move together on one carriage.
The [suspension](models.toml) uses a 280 g moving mass and a pivot at
[368, 684, 15] mm on layer 0. The nose is at y = 724 mm at rest, well
below the upper deck entrance at y = 770 mm. Both shoulders slope back
1 mm from the tip so a slow return can roll off either side.

The [paint sheet](falcon.svg) uses one drawing unit per millimetre. The top,
tail and side projections have their own UVs. The nose and canopy share
smooth shading normals, with a hard edge at the skirt. The four finishes
share a single embedded image. To repaint the target, edit the SVG and run
`inkscape falcon.svg --export-filename=falcon.png` from this directory.
The table build uses the checked-in PNG directly.

| Axis | Travel each way | Stiffness | Damping |
| --- | --- | --- | --- |
| Upfield Y | 8 mm | 360 N/m | 10 N·s/m |
| Across X | 6 mm | 400 N/m | 12 N·s/m |
| Yaw about Z | 12° | 0.6 N·m/rad | 0.012 N·m·s/rad |

Yaw inertia is 0.0002 kg·m². To compare with a rigidly installed
aircraft, replace the `mount` line with `mount = { kind = "surface" }`
and rebuild in a separate output folder. Keep the ball contact material
and restitution unchanged. See [Customizing a table](../../docs/CUSTOM_PARTS.md).

## Rules

* START begins a 3-ball game; each ball is a steel ball served into the
  shooter lane and launched with the launch button (the auto-plunger).
* **Skill shot.** Reach the top of the loop within 1.6 seconds of the
  plunge for 5,000 extra points. A drain within the five-second save
  window earns a replacement ball once per game, unless tilted.
* **Falcon.** Each impact earns 500 points. The third hit of the game
  earns an immediate extra 10,000 and sounds the knocker. Hits carry
  across balls. A tilt suspends both counting and scoring until the
  next ball. Night Overdrive leaves this main-deck award unchanged.
* **Bonus.** Bank 1,000 points for every made ramp and 2,000 for each
  completed bank of drops. Collect the bonus when all live balls drain.
  A tilt forfeits it. Completing the bank in Night Overdrive earns an
  extra ball once per game.
* **Match.** A match on the hundreds digit of a nonzero final score
  increments the replay counter. The table saves the high score and
  pilot number and returns to attract after four seconds.
* **Action button.** A steady glow means the bridge can open. The light
  pulses every 200 ms when Night Overdrive is ready, even if the bridge
  is already open. It goes dark when the action is spent and during
  multiball. The pilot-number control after game over stays unlit.
* **Sky Bridge:** in normal play `action` opens the Sky Bridge Diverter for
  exactly 8.0 s (`bridge_open` = 1); a press while it is open is ignored.
  Open, a ball that makes the left ramp is carried over the bridge onto the
  upper deck.
* **Night Overdrive** ("Reactor Core" completion): strike the Newton ball
  and knock down all three drop targets on the upper deck in one ball to
  arm it (`overdrive_ready` = 1). It starts with the next `action` press or
  the next ball into the centre VUK: scene `scene_night_overdrive`, a UV GI
  tint and a UV Glo-Ball (`uv_globall`) that the VUK lifts onto the upper
  deck within about 2 s (the VUK normally holds a ball 4 s; until the
  Glo-Ball is up it holds only 0.5 s) while the steel ball plays below.
  Upper-deck scoring doubles. It ends at the first drain of the two balls
  or at the end of the ball (GI back to white); once per ball. The Glo-Ball is a bonus ball: it never
  changes the ball count.
* Points: sling 1000, loop entry 1000, loop top 1000 plus a 50000 loop shot
  bonus when it follows `loop_entry` within 3 s, ramp entry 1000 per crossing of the wire opto, ramp made
  25000 (once per pass), VUK 100, upper deck 100, Newton ball 100, drop
  target 100, drop bank complete 1000 (upper-deck points doubled in Night
  Overdrive). A tilt voids scoring for the rest of the ball. Shot windows
  and the ramp debounce do not carry across balls.

## Names (fixed; tests code against them)

| Kind | Names |
| --- | --- |
| table id | `sky_deck` |
| flippers | `lower_left`, `lower_right`, `upper_right` (layer 1) |
| mechs | `vuk`, `newton`, `drop_1`, `drop_2`, `drop_3`, `bridge_diverter`, `sling_left`, `sling_right`, `plunger` (and the blade `bridge_blade`) |
| switches | `trough_1`, `trough_2`, `vuk_sw`, `newton_sw`, `drop_1_sw`, `drop_2_sw`, `drop_3_sw`, `deck_opto` (layer 1), `loop_entry`, `loop_top`, `ramp_entry`, `ramp_made`, `shooter_lane`, `sling_left_sw`, `sling_right_sw`, `lower_left_eos`, `lower_right_eos`, `upper_right_eos`, `plunger_tip`, `falcon_hit` |
| dispensers | `feed` (steel), `glo_feed` (Glo-Balls) |
| scenes | `scene_attract`, `scene_score`, `scene_game_over`, `scene_night_overdrive`, `scene_bonus`, `scene_high`, `scene_save`, `scene_extra`, `scene_skill` |
| shots | `loop` (`loop_entry` → `loop_top`), `ramp` (`ramp_entry` → `ramp_made`), `deck` (`vuk_sw` → `deck_opto`) |
| mode | `night_overdrive` |
| persist keys | `games_played`, `high_score`, `ball`, `game_state`, `mode:night_overdrive`, `bridge_open`, `overdrive_ready`, `last_bonus`, `ball_saves`, `extra_balls`, `match_digit`, `replays`, `pilot`, `skill_shots` |
