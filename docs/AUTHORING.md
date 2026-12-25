# Table authoring rules

See [Choosing and tuning pinball parts](PARTS.md) for the hardware cross-reference, contact coefficients, tilt settings and per-device controls.

See [Customizing a table](CUSTOM_PARTS.md) for import, materials, hit switches,
levelers and tilt settings. Use [CAD export](CAD.md) to inspect the built geometry.

## `layout.toml` (input to `pin_tablegen`)

Run `pin_tablegen <layout.toml> --table <table.toml> --out <bundle_dir>`. The
base `table.toml` holds switches, coils, lamps, rules and hand-made splines;
the tool writes `<bundle_dir>/playfield.glb` and the merged
`<bundle_dir>/table.toml`. Same inputs give byte-identical outputs. If the
layout cannot be generated validly the tool exits with code 1 and a message
naming the element (`walls[2]: ...`) and writes nothing; bad arguments exit
with code 2.

Keep the hand-written base `table.toml` outside the bundle folder: the tool
writes `<bundle_dir>/table.toml` and refuses to run when `--table` is that
file and it was not written by the tool (`--force` overrides; re-running on
the tool's own output in place is allowed). The tool checks only what it generates and the base splines that
ramps reference; validate the result with `load_table` (the game's bundle
loader) before shipping.

### Units and ranges
- Layout lengths are mm in the playfield plane (`x` across, `y` up the table).
- Every coordinate lies within ±5000 mm. Playfield width/length are 0.1–5000 mm.
- Sizes (wall height, deck `z`, post radius, lane width, insert size, ramp
  `entry_width`) are 0.1–1000 mm.
- At most 1024 points per wall, lane or deck outline; no point may repeat
  the previous one.

### Elements
- **Walls**: polylines extruded from the floor to `wall_height` (zero
  thickness, both sides collide). `closed = true` adds the closing segment
  (repeating the first point last is allowed); a closed wall must be a
  simple polygon (no crossing or touching edges).
- **Posts**: cylinders to `wall_height`; `rubber = true` gives rubber, else steel.
- **Lanes**: two guide rails `width` apart around a smooth (natural cubic)
  curve through the centre points. A lane whose last point repeats the first
  (within 0.001 mm, at least 4 points) is closed; ends closer than 1 mm
  otherwise are refused. The centre line may not bend tighter than about
  0.63 × the width (1.25 × the half-width) and may not turn back or touch
  itself (each rail must load without any loader error or warning: at most
  65 m and 4096 points, no crossing or near-touching stretches, no hairline
  gap). Points should be roughly evenly spaced (the curve is uniformly
  parametrised).
- **Ramps**: name a `[[splines]]` entry of the base table. A ramp on a layer
  other than 0 gets a layer transition (0 → its layer) `entry_width` wide
  around its first through-point.
- **Decks**: `layer` 1–7, `z` above the floor, a simple outline (either
  orientation).
- **Inserts**: `lamp` must be a `[[lamps]]` id of the base table. Circle:
  diameter `size`; triangle: side `size`, pointing up the table; rect:
  `size` × `size/2`; arrow: `size` long, `0.6·size` wide, pointing up the table.

### Generated output
- `playfield.glb`: metres, `z` up (table frame), one node per element:
  `floor`, `decks[i]`, `walls[i]`, `posts[i]` (colliders: extras
  `collider: true`, `collision_layer`, `material`; the `material` extra is
  the same physics material name as the node's glTF material, so it and the
  name rule agree, see "Bundles"), `tablegen:lanes[i].left`
  / `.right` (visual; extras `guide` = the spline id), `ramps[i]` (visual;
  extras `spline`; wireform rails are drawn as 1.5 mm-radius tubes centred
  on the zero-thickness physics rails), `inserts[i]` (extras `lamp`, 0.1 mm above the floor).
  Materials are flat-colour PBR named after the physics material
  (`wood`, `rubber`, `steel`, `plastic`, `acrylic`, ...) or `insert #rrggbb`.
- The output must fit the loader's glTF budgets (16 384 meshes, 8 M
  vertices, 24 M indices, 256 MiB of geometry, 16 MiB of JSON) and its 4 MiB
  manifest limit; a layout over them is refused, naming the element.
- `table.toml`: generated ids start with `tablegen:` and are replaced on
  every run (running on the generated `table.toml` again gives the same
  output); `meta.playfield_mesh` is set to `playfield.glb`.

## `table.toml` `[[splines]]` (loader rules)
- At most **4096 through-points per spline**; split longer rails.
- Every through-point within **10 m** of the origin, and a spline at most
  **65 m** long (errors).
- All splines of a table together: at most **200 m** and **16 384
  through-points** (one error at `splines`).
- Keep the through-point spacing below the smallest radius of curvature
  and roughly even (ratio ≤ 3), or the loader warns.
- Guides whose ends are within 1 µm are snapped closed; a closed guide needs
  4 points (3 distinct). Sloped guides need a plan view with no bend under
  ~22 mm (~30 mm for a plain arc) and no stretch within ~44 mm of another;
  helical ramps must be wireforms.

## `table.toml` `[game]` and part adjustments

Contract CR-029. Full examples: `crates/pin_core/fixtures/table_game.toml` and its layout
`crates/pin_core/fixtures/layout_adjust.toml`.

### `[game]`: engine game flow

A table opts into engine game flow with a `[game]` section. The engine then owns game
start, players, the ball in play and the ball count, end of ball, extra balls, ball save,
tilt end of ball and game over. The table's rules keep scoring, features and modes. A
table without `[game]` keeps its script-driven game flow unchanged. The game modes that
need engine flow are then unavailable, and mode selection shows why.

| Key | Range | Default | Meaning |
|---|---|---|---|
| `balls_per_game` | 1–10 | 3 | Balls per game. |
| `trough_switches` | 1–8 ids | required | Trough switches (`[[switches]]` ids). |
| `shooter_switch` | id | required | Shooter-lane switch. |
| `outlane_switches` | 0–8 ids | `[]` | Outlane switches. |
| `drain_switch` | id | required | The drain zone between the flippers. |
| `serve_coil` | id | required | `[[coils]]` coil that serves a ball from the trough to the shooter lane. |
| `launch` | id | none | `[[coils]]` coil the engine auto-launches with. Without it the player launches (launch button or plunger). |
| `max_players` | 1–4 | 4 | Players per game. |
| `ball_save_default_ms` | 0–60000 | 0 | Default ball save, ms (0 = none). |
| `extra_ball_value` | 0–1000000000 | 100000 | Points when an extra ball is converted (Tournament converts extra balls to points). |
| `modes` | no repeats | all | Game modes the table supports: `standard`, `practice`, `arcade`, `one_ball`, `time`, `flips`, `distance`, `tournament`. |

```toml
[game]
balls_per_game = 3
trough_switches = ["trough_1", "trough_2", "trough_3"]
shooter_switch = "shooter_lane"
outlane_switches = ["left_outlane", "right_outlane"]
drain_switch = "drain"
serve_coil = "trough_eject"
launch = "auto_launch"
max_players = 4
ball_save_default_ms = 8000
extra_ball_value = 250000
modes = ["standard", "practice", "arcade", "one_ball", "tournament"]
```

- Every switch named here is the `id` of a `[[switches]]` entry and every coil the
  `id` of a `[[coils]]` entry. A switch has one role: a name may not repeat within a
  list or across the four switch keys.
- `max_players` is the number of players the engine runs, and each player's score is
  shown. Older reel and tally tables get the same four-player score display as any
  other table. `meta.players_max` is not used for engine flow.
- Two balls that drain on the same or on consecutive ticks close a trough or drain
  switch only once. Count balls with `pinball.balls_in_play()`, never by counting
  the closings of these switches.
- Slow motion: once armed, the Arcade Super Slow-Motion power-up also triggers when a
  live ball closes an outlane switch or enters the drain zone (`drain_switch`) moving
  down-table. Name the outlane and drain switches for it to work.
- Unknown keys and every out-of-range value are errors that name the key
  (`game.balls_per_game`, `game.trough_switches[1]`, `game.modes[2]`).

### `[[part_adjust]]`: Easy, Normal and Hard placements

Operators adjust real machines by moving outlane posts and changing rubbers. A table
declares the same alternatives: Easy and Hard placements of any part. Normal is the base
placement in `[[parts]]` or `layout.toml` and has no key. Standard, Practice, Arcade and
the challenges use the player's chosen difficulty (default Normal). Tournament uses
Hard. Every table in the game list declares at least a harder outlane post or rubber
position.

```toml
[[part_adjust]]
part = "posts[0]"                 # a layout.toml post
[part_adjust.easy]
position = [56.0, 352.0, 0.0]
[part_adjust.hard]
position = [64.0, 346.0, 0.0]
[part_adjust.hard.overrides]
diameter = 12.0

[[part_adjust]]
part = "upper_ring"               # a [[parts]] id
[part_adjust.easy.overrides]
ring_size = "ring_32"
[part_adjust.hard]
position = [257.0, 610.0, 0.0]
rotation_deg = [0.0, 0.0, 15.0]
```

- `part` is a `[[parts]]` id or a `layout.toml` post `posts[N]`. A part bound to a
  layout element is adjusted through that element (`posts[N]`). At most one entry per
  part and 256 entries per table.
- Each entry gives `easy`, `hard` or both. Each variant sets at least one of
  `position` (mm), `rotation_deg` (degrees) and `overrides`. Every field it gives
  replaces the base value.
- `overrides` may set only `ring_size`, `inner_diameter`, `section` and `diameter`, each
  only where it applies to the part's kind, with the same ranges as the base field. A
  variant `ring_size` also supplies its own ring numbers. A part that takes its position
  from a bound element (a mech, lamp or switch with a position) can change size and
  rotation but not position.
- A `posts[N]` target accepts only `position` (its x and y; a post sits on the
  playfield, so z is not used) and `overrides.diameter` (the post radius becomes
  diameter / 2).
- The override is a placement, not a second part: the visual and the collider come from
  the same placement, so they move together.

What is checked where:

- **At parse** (`pin_core`): the rules above, with errors that name the key path
  (`part_adjust[0].hard.overrides.height`) and the part, and every variant resolved like
  its base part (style, ring size, ranges).
- **Per difficulty** (`TableManifest::check_adjustments`, `pin_core`): Easy, Normal and
  Hard each pass the same checks. Posts, walls and guides are as tall as their style or
  `playfield.wall_height` says. Every part lies inside the playfield. A variant moves no
  post or rubber ring into a layout wall or another post or ring (a contact the Normal
  placement already has, such as a post on a wall's end, is the design). No part rises above the glass, and
  the cabinet contains the playfield, glass and tallest part. Errors name the difficulty
  (`easy`, `normal`, `hard`) and the part.
- **By the loader and validators** (KP-226): `TableManifest::at_difficulty` gives the
  table and layout as authored at one difficulty. The table generator's visual/collider
  agreement (0.5 mm) and clearance checks (one ball diameter around walls, ramps clear
  the walls they pass over by one ball diameter) run on it once per difficulty.

## Rules scripts (Lua)

Rules run under the sandbox and budgets below.

- **Use an explicit order.** Never depend on `pairs` order, even for string or
  integer keys. Iterate a dense array in index order or sort keys first.
  For example, applying awards in a different order changes the command
  queue and may change a replay.
- **Keep rules portable.** The sandbox omits `collectgarbage`. Allocate
  persistent state at setup, reuse tables and let the engine schedule
  collection. Stay within 100 nested C calls, including calls introduced
  by protected calls and metamethods. Transcendental math goes through
  `libm` to keep results consistent across native and browser builds.
- **Share the tick budget.** Lua and Wasm each have a 200 000-unit limit
  per simulation tick across all switch-edge callbacks and `on_tick`.
  The per-callback caps also apply. Test simultaneous edges during
  multiball. If one edge consumes most of a callback budget, defer
  expensive display and scoring work across ticks.
- **Engine budgets.** A rules script runs under `LuaConfig::engine()`: 100 000
  instructions per callback and a 2 MiB memory cap. `LuaConfig::default()`
  stays at 1 M instructions and 16 MiB.
- **A coil release beats a pulse in the same tick.** `hold_coil(coil, false)`
  also ends the coil's pulse. Each tick applies all `pulse_coil` calls first
  and all `hold_coil` calls after them, whatever order the script made them
  in. A release therefore cancels a pulse of the same coil queued in the same
  tick, even one queued after it. To pulse a coil you have just released, wait
  for the next tick. Lua and Wasm rules behave the same.
- **Strings over 64 KiB.** Creating a string longer than 64 KiB raises a Lua
  error (a `Runtime` fault, not a memory abort). The cap bounds the cost of
  `..`, `==`, `string.rep`, `upper`, `find` and every other per-byte operation.
- **Memory guidance.** Under the engine config a script that keeps more than
  about 1.2 MB live while allocating about 1.6 MB of garbage per tick faults
  (a full collection costs heap/64), and 60 strings of 65 KB in one callback
  exceed the instruction budget. This figure comes from the 4.2 review note (moved to
  issue #127), which holds no section with the 1.2 MB and 1.6 MB
  figures, so the measurements that are in it follow.
- **Measured heap behaviour.** In real allocator bytes, a script that fills
  tables per tick had a live heap of 1 419 345 B after 14 000 tables and
  1 579 451 B after 16 000, which is 517 701 B below the 2 MiB cap, and jumped
  to about 2.0 MB once its array part doubled past 16 384 slots. A string loop
  that makes every collection an emergency one faulted with `BudgetExceeded`
  from a live heap of about 1.1 MB up, and ran clean at about 0.65 MB and
  below and on an empty heap.
- **What the cap counts.** The cap counts logical LP64 sizes (`Table` 56 bytes,
  `CallInfo` 64, `TString` header 24, and so on), the same on every target,
  not the real allocator bytes of the measurement above; the host's own
  bookkeeping words are not charged.
- **Allocation inside the Lua VM.** The Lua VM allocates inside its capped
  arena during a tick; this is an accepted exemption to the "no allocation on
  the sim thread" rule for Lua only. Wasm rules are not exempt.

## Rules modules (Wasm)

In a table bundle, `meta.script_entry` must end in `.lua` or `.wasm`
(case-insensitive). Compile WAT source (`.wat`) to a `.wasm` binary before
packaging. Wasm rules run under wasmi on the web and wasmtime on desktop.
For browser play, package the table as a single zip of at most 32 MiB.
Include the manifest at its root.
The web loader allows 64 MiB total uncompressed, 32 MiB per entry, a
maximum compression ratio of 100 and up to 10 000 entries.

The native Wasm backend and the portable loader can also read WAT text.
Bundle validation still requires a `.wasm` filename for Wasm rules.
The loader checks the module before compilation. If the module exceeds a
limit, the load error names that limit.

- **Build guests in release.** Rules must be built in release. The headroom
  figures below were measured on a release and an `opt-level=s` build of a
  realistic guest.
- **Accepted proposals.** Wasm 1.0 plus mutable globals, sign extension,
  saturating float-to-int, multi-value, bulk memory and reference types.
  SIMD (`+simd128`), relaxed SIMD, tail calls and extended-const are rejected,
  as is everything else that is off. A guest built for `wasm32` with rustc
  uses bulk memory (`memory.fill` for `memset`) and reference types
  (`call_indirect` table-index encoding) by default, so both stay enabled.
- **Compile-cost limits.** Each operator is charged by cost class (weight 1
  for plain operators, 8 for calls, 64 for `call_indirect`, table access, bulk
  and library operators). The limits are `MAX_OPERATOR_COST` 131 072 (sum of
  weights), `MAX_OPERATORS` 131 072, `MAX_LOOP_WORK` 2^29, `MAX_NESTING` 512
  nested blocks and loops nested at most 32 deep. To compute loop work,
  sum the weights of all operators inside loops in each function, square
  each function's total and add the squares across the module.
- **Other size limits.** Binary at most 1 MiB; WAT text at most 4 MiB; at most
  2 048 functions; function body at most 256 KiB; locals 1 024 per function and
  65 536 in all; operators 65 536 per function; 4 096 blocks, loops and ifs in
  all; `br_table` targets 1 024 per instruction and per function; 256 types
  with at most 32 params and 8 results each; 64 imports and 256 exports; 1 000
  globals; 1 000 data segments and 1 000 element segments; 100 000 table
  elements in all; 1 024 element items in all; merge work 65 536, branch work
  2 097 152 and pressure work 8 388 608. Round 3 replaced the operator and
  nesting rows of this table (above); the other rows stand.
- **Stack.** Recursion deeper than 256 KiB of Wasm stack (`MAX_WASM_STACK_BYTES`)
  traps and is a normal fault; the host thread that calls a Wasm backend needs
  at least 2 MiB of stack (`MIN_HOST_STACK_BYTES`).
- **Memory, tables and state.** `memory.grow` past the memory cap returns -1 to
  the guest (no trap); a declared initial memory above the cap is a load
  error; at most 4 tables of at most 65 536 elements each; a save-state blob
  over 64 KiB means "no state".
- **Headroom of a realistic guest** (release / `opt-level=s`): merge work
  7.0 % / 4.0 % of its limit (the closest), branch work 3.4 % / 1.5 %,
  operator cost 2.9 % / 2.3 %, nesting 33 / 37 of 512, imports 17 of 64,
  everything else below 10 %.
- **Not the same feature set as the browser build.** The audit module of the
  browser build of the Lua VM is validated against a different list that
  allows `+simd128` and Wasm exception handling. That list does not apply to
  rules modules, which may not use SIMD.

## Bundles

Build the table before packing it. Put `table.toml`, the rules and the generated
assets at the archive root with their relative paths intact. Desktop can open
the resulting directory or archive with `pin_app --table <path>`. On the web,
choose **Load bundle** or drop a single ZIP archive (`.pinbundle` or `.zip`)
of at most 32 MiB. Unpack a distribution archive first and select the table
inside. The player does not need the build scripts.

- **One zip, nothing around it.** A bundle zip must end with its end-of-central-
  directory record: trailing bytes after it are refused, and an archive with
  prepended data (a self-extractor) is not a bundle and is refused. The check
  looks at exactly one end record, so a comment that contains the signature
  does not confuse it. To repair a file that has data in front of the
  archive, run `zip -A <file>` (this repair advice comes from
  a review note, moved to issue #127).
- **A collider's physics material comes from its glTF material name.** Every
  collider node (extras `collider: true`) gets the physics material named by
  its glTF PBR material: one of `steel`, `ceramic`, `plastic`, `resin`,
  `rubber`, `wood`, `acrylic`. When the node has no material, or the name is
  not one of those seven (`Paint`, `Rubber`, `Material.001`), the collider is
  silently wood. The playfield mesh and the backbox colliders use the same
  rule.
- **The `material` node extra overrides the name rule.** A node (or its mesh)
  may carry extras `material`: a string equal to one of the seven names above,
  in lower case. It sets the collider's physics material whatever the glTF
  material is called, so an artist's glTF with materials named `Paint` or
  `Rubber_Red` needs no renaming. Node extras win over mesh extras. Without the
  extra the name rule applies unchanged. A value that is not a string, or a
  string that is not one of the seven names (`"Rubber"`, `"granite"`), is a
  load error that names the node, the key `extras.material` and the value,
  for example `node "Rail": extras.material must be one of steel, ceramic,
  plastic, resin, rubber, wood, acrylic, got "Rubber"`. The key is read on
  every node, so do not use `material` as a Blender custom property for
  anything else. Example extras of a rubber rail on layer 2:

  ```json
  { "collider": true, "collision_layer": 2, "material": "rubber" }
  ```

- **Meshes are triangle lists, strips or fans.** Strips and fans are expanded
  to triangle lists on load, and the 24 M index budget counts the expanded
  list. Point and line primitives are neither drawn nor solid.
- **One UV set per material.** All textures of a glTF material must use the
  same `texCoord`, and a primitive with UVs must have that set. Otherwise
  the load error names the material. A primitive without any UV set loads
  without texture coordinates.
- **Generated tables already agree.** `pin_tablegen` writes each collider's
  extras `material` equal to its glTF material name (`Material::name()`), so
  the extra and the name rule give the same material and generated tables load
  as before.

## Tuning pop bumpers

A bumper fires once when its coil energizes. Hold time keeps the ring down.
An unpowered simulation step lets it rearm. A longer pulse cannot deliver
additional blows to a ball that returns during that pulse.

Set `kick_speed_m_s` on the bumper's `[[mechs]]` entry to choose the
effective radial speed of its moving ring. The default is 1.10 m/s. Bell
Garden uses 0.85 m/s for a softer kick. A ball approaching squarely at
0.70 m/s with restitution 0.60 leaves at about 1.51 m/s on the default
ring and 1.11 m/s on Bell Garden. A glancing shot retains its sideways
velocity, so it can leave faster. Adjust the coil setting against several
recorded shots, including slow entries and returns from adjacent bumpers.

## Spinner drag and vertical up-kicker accuracy

Set these optional fields on the individual `[[mechs]]` entry.

- For `kind = "spinner"`, try `friction_rad_s2 = 25.0` to model freer
  bearings. The default is 60 rad/s². A finite nonnegative value sets
  the constant deceleration opposing either direction of rotation.
  The separate `damping_per_s` term removes speed in proportion to
  angular velocity. To isolate bearing drag, set damping to zero and
  measure the speed loss as the blade passes its hanging position.
- For `kind = "vuk"`, try `scatter_scale = 0.5` to halve the variation
  in lateral exit position, horizontal aim and launch speed. Use a finite
  value from 0 (repeatable exit) to 1 (default). At full scale the limits
  are 3 mm sideways, 4° either way and ±4% speed. Lateral variation is
  also limited to a quarter of the cup radius before scaling. Each release
  consumes the same three seeded draws even at zero. Check several
  releases for clearance and unintended loops, especially at zero.

Existing TOML files need no edits. Rust callers constructing `MechDef`
or `MechParams` with full literals can use `None` for both fields to
retain the stock settings.

## Tuning slingshots and bumpers independently

Edit the existing `[[mechs]]` blocks in the table source. Keep each
device's own position, coil and switch names. These example values give
one soft ring and one standard slingshot. The files use millimetres for
dimensions, grams for moving mass and degrees from +X for the face normal.

```toml
[[mechs]]
id = "north_pop"
kind = "bumper"
position = [190.0, 720.0, 0.0]
coil = "north_pop_coil"
switch = "north_skirt"
radius = 30.0
height = 32.0
kick_speed_m_s = 0.85
kick_reach = 8.0

[[mechs]]
id = "left_sling"
kind = "sling"
position = [100.0, 290.0, 0.0]
angle_deg = 35.0
coil = "left_sling_coil"
switch = "left_rubber"
length = 100.0
height = 25.0
thickness = 10.0
mass_g = 60.0
force_n = 24.0
stroke = 12.0
spring_k_n_m = 200.0
```

For a new device, declare matching coil and switch IDs and fire its coil
from your switch rule. Omit individual settings to inherit defaults.
The ring's reach is the extra distance beyond contact where a stroke can
still catch the ball. A sling senses pressure on the front rubber while
at rest. Its return spring resets the arm for the next shot. Aim the face
toward play. A mirrored right sling in this example would use 145 degrees.

Start by varying only `force_n` on one sling. Try 16 N for a softer
response or 40 N for a stronger one. Increasing moving mass slows the
start of travel. Longer travel gives the arm more distance to accelerate.
A stronger spring opposes extension and speeds the return. Check short
and glancing hits as well as full-face hits. Set pulse timing separately
in the rules. Holding a coil past the end of travel cannot add another
stroke. Rebuild and reload the bundle after changing the table.

### Comparing a design with real hardware

The [Williams Taxi manual](https://www.ipdb.org/files/2505/Williams_1988_Taxi_Manual.pdf#page=32)
lists AE-23-800 for all three jet bumpers and AE-26-1500 for the two
slings (printed page 29, solenoids 17–21). Stern's
[Godzilla Pro manual](https://wp.sternpinball.com/wp-content/uploads/2022/05/Godzilla_Pro_web.pdf#page=12)
lists 48 V 26-1200 coils for both slings and the pop. Its
[Deadpool Pro manual](https://wp.sternpinball.com/wp-content/uploads/2018/09/Deadpool_Pro_web.pdf#page=12)
lists 26-1200 for the two slings and side pops, and 24-940 for the bottom
pop. The driver tables identify hardware. They give no ball exit speed.
Linkage geometry, current, stroke, rubber and the incoming ball all matter.

Mission Pinball Framework's [pop](https://missionpinball.org/latest/mechs/pop_bumpers/)
and [sling](https://missionpinball.org/latest/mechs/slingshots/) examples
use 23 ms and 15 ms respectively and recommend tuning power and duration
per machine. These examples are starting points. Our effective ring speed
and slider force are gameplay parameters. Compare ball travel over the
same time interval using the calibration notes in
[bumper observations](bumper-observations.tsv) and
[sling observations](sling-observations.tsv).

## Balls at rest (ball search)

The engine frees a ball that rests where no player control reaches it; a table needs no
rules for this. After 12 s it pulses each coil that drives only bumpers, slings or
kickbacks once, in `[[mechs]]` order. After 15 s it moves the ball to the exit of a
dispenser, at once if the ball rests again within a minute of a pulse. It
prefers a dispenser that feeds the shooter lane and whose `contents` hold a ball at least as
large. It never acts on a ball on a raised flipper, in the shooter lane, in a VUK, in range
of a powered magnet or in a closed trough. The rules get no event for a return: the ball
does not drain and `balls_in_play` stays the same. A rules script that lets a
ball wait anywhere else for 12 s must hold it with a VUK or a magnet. The search is a
safety net, not a fix: the soak still reports each such ball as `StuckBall`, and a
`FreedBall` finding says how it was freed.

## Flipper count

A table may have at most **16 flippers**. More `[[flippers]]` entries are a
load error at `flippers`.

## Linking an upper flipper

To fire two bats with one side button, keep the lower bat's normal
`DedicatedButton` binding and give the upper bat its own coil and end-of-stroke
switch. In the upper bat's `[[flippers]]` entry, use the same cabinet input.

```toml
staging = { type = "ParallelLinked", input = "left_flipper", upper = true }
```

Apex Circuit uses this arrangement on the left. Sky Deck uses
`right_flipper` on the right. Both bats respond on press and release.
The `upper` flag identifies the upper stage for calibration and table
metadata even when both bats are on the same surface. Collision layers
still describe physical surfaces. Existing linked entries can omit the
flag. An upper input or a nonzero layer still implies an upper stage.
For independent buttons, keep `DedicatedButton` with `left_upper` or
`right_upper`, as on the Grey Box diagnostic.

## Geometry

- **Rolling surfaces are single colliders or triangle meshes.** Never build a
  rolling floor from abutting cuboids: a ball hops at the seam of two flush
  cuboids. Generated tables use triangle meshes, where the welded-edge rule
  applies.
- **Flippers on inverted playfield planes use exactly -Z.** A flipper's angle 0
  is world +X carried along by the shortest rotation taking world +Z to the
  mounting normal, and +angles are counter-clockwise seen from the tip of the
  normal; the one normal with no shortest rotation, -Z, uses the half turn about
  +X. So mount an inverted flipper with the normal exactly (0, 0, -1).
- **Normals near -Z.** Normals with z below -0.999999 (up to about 0.08 degrees
  off -Z) use a fixed frame instead of the shortest-rotation one. Use exactly -Z
  rather than a nearly -Z normal.

## Higher-resolution playfield prints

The illustrated reference tables build `art/playfield.png` at up to 2 pixels/mm,
with a 2048-pixel maximum side. The standard 514 × 1070 mm print is 984 × 2048
pixels and Feature Lab's 584 × 1070 mm print is 1118 × 2048. Rebuild the kit to
update its matching `assets.toml` digest. The image ID, mesh UVs, physical
dimensions and switch positions stay the same.

To use this in a new table, choose a `[theme]` motif of `circuit`, `dots`,
`atomic`, `penny_fair`, `bell_garden`, `solar_relay`, `night_post` or
`deep_current`. Add `--print-density high` to your usual `pin_assetgen`
command with `--layout` and `--table`, or to `pin_tablegen build` for the
combined backbox builder. For example, run the following from a table's
source directory, directing generated assets to a separate output directory.

```sh
pin_assetgen --title "My Table" --layout layout.toml --table table.toml \
  --print-density high --out ../generated-kit
```

Rust callers can use `pin_assetgen::generate_kit_for_layout_hd` and
`pin_tablegen::backbox::build_from_hd`. Omit the option or use
`--print-density standard` for the default 1 pixel/mm grid, capped at
2048 pixels. Generic motifs retain this grid. Keep hand-painted assets in
your source directory when regenerating a kit.

## Action button

The switch and the light are independent. Keep the ordinary action switch
for input. To keep the original press lighting, omit `action.toml`. For an
opaque red cap that never lights, put just these two lines in `action.toml`
next to `table.toml` and copy the file into the root of the finished bundle.

```toml
schema_version = 1
color = "#c21b26"
```

To add a built-in amber LED, append this section to the same file.

```toml
[led]
lamp = "action_ready"
color = "#ffd250"
intensity = 2.0
```

Both colors are sRGB. The cap retains its base color with the lamp off.
The renderer multiplies the lamp level (0 to 1) by the intensity for the
emitted light. Use 0.0 to disable emission. Pressing the cap still moves it.

Use an existing table lamp ID or declare a separate output in `table.toml`.
Sky Deck uses the following unpositioned insert to avoid adding a light
on the playfield. Choose an unused number on your table.

```toml
[[lamps]]
id = "action_ready"
number = 55
kind = "insert"
response = "led"
color = "#ffd250"
```

Call a helper like this from your rules on each tick, including attract and
game over. Pass the current simulation tick and your own state flags.
The equivalent Wasm rules write the same levels to the same lamp.

```lua
local function show_action(tick, playing, bridge_available, overdrive_ready)
  local level = 0
  if playing and overdrive_ready then
    level = (tick // 200) % 2 == 0 and 1.0 or 0.25
  elseif playing and bridge_available then
    level = 0.6
  end
  pinball.set_lamp(pinball.lamp.action_ready, level)
end
```

In Sky Deck the pulsing cue takes priority over the steady bridge cue.
Clear both flags when neither action is available. Returning to zero
prevents a stale invitation after the player spends the opportunity.

Native and browser table validation require UTF-8, at most 4096 bytes,
version 1 and exactly six hexadecimal digits after each `#`. All fields
in each supplied section are required. Unknown fields fail validation.
Use a nonblank lamp ID of at most 128 UTF-8 bytes matching a declared lamp
with a snapshot slot. Use a finite intensity from 0.0 through 8.0.
For an `action.toml` lamp error, check the ID in the packaged table,
including case. Rebuild recordings after changing the bundle.

This finish applies to the generated cap, including custom positions.
A custom `cabinet.glb` keeps its own materials. A period model that omits
the control stays unchanged. In either case a supplied finish has no
effect and the app warns about it.

## Front apron cards

The left window holds pricing and scores. The right window holds instructions.
A table can use either window or both. Include the corresponding PNG in your
bundle and the table reader will also show it at close range.

| Window | Cabinet art ID | Default image |
| --- | --- | --- |
| Left | `img_apron_score` | `art/apron/score.png` |
| Right | `img_apron_instructions` | `art/apron/instructions.png` |

To replace one card, copy your image into the bundle and set its path in
`cabinet.toml`. For example, a board with a custom price sheet and the kit's
standard instruction card can use this file.

```toml
schema_version = 1
preset = "classic_standard"

[art]
img_apron_score = "art/local-price.png"
```

The path is relative to the bundle root. Omit a slot's entry and its default
file to leave that slot empty. An invalid override produces a cabinet art
warning and leaves the slot empty. The card is printed information only.
Changes to its price or scoring text have no effect on game rules.

Draw upright from the player's perspective, top row toward the backbox.
Use a 5:2 landscape image, for example 1000 × 400 pixels, with contrasting
ink and a small margin on all sides. The classic kit generates 261 × 100
pixels by default. For the nine stock title and motif pairs,
`--print-density high` renders both cards at four times the native
dimensions (1044 × 400 in the classic kit). This applies to stock layouts
257–512 pixels wide and 100 pixels tall at native size. Custom titles
retain the generic card layout. The stock cards use Ubuntu Light from
`epaint_default_fonts`, © Canonical Ltd., under the
[Ubuntu Font Licence 1.0](../crates/pin_web/www/Ubuntu-Font-Licence.txt).
Only the printed pixels are part of a table kit.

Standard tables show 150 × 60 mm cards between 41 and 101 mm from
the front edge, at a height of 44 mm, inclined with the playfield. Leave
the area behind the lower flippers clear. Small floors shrink the mounts
proportionally. The assembly has no physics or switch geometry.

### Clearance at the flipper pivots

For a custom table, leave room for the bat, rubber and guide trim throughout
the full stroke. Check the resting and raised bat from the side as well as
from the player’s position. Keep the guide face aligned with its collider
where the ball can touch it.

Several stock layouts extend a drain divider to the centre of the flipper
shaft. When loading those layouts, the renderer ends each visible divider
17 or 20.4 mm short of the pivot and caps its height at 32 mm. On Sky Deck
it trims 3.5 mm from the lower end of the right inlane guide. These cuts
leave the bat free to rotate. The collider continues into the heel where
a rolling 27 mm ball cannot reach the guide face. The renderer retains the
original contact line and fits the steel edge to the shorter face.

This fitting applies to the generated plain wall meshes at the stock
pivots on Grey Box, Apex Circuit, Feature Lab, Sky Deck, Bell Garden,
Solar Relay, Night Post and Deep Current. Use your own table ID when
adapting a stock layout. The engine does not automatically calculate
new clearances for custom bat profiles or guides.

## Sound and video scenes

Use a short movie, an audio recording or a generated chime you have the rights to use.
The engine plays packaged frames and samples. FFmpeg is an offline authoring dependency only.

### Add a movie to a switch

Install Python 3.11 or later and put FFmpeg and ffprobe on your PATH. From the repository root run

```sh
python3 tools/media/import_media.py prize.mov --name prize --out target/prize \
    --event switch:ramp_made --hardware modern --bus callout --track 2 --priority 5
```

1. Copy **the contents** of `target/prize/bundle/` into the table bundle in your build step.
   It contains `display/prize.toml`, `display/prize.kpv` and, if the movie has audio,
   `audio/prize.wav`. A silent movie is valid. Use `--mute` to omit the soundtrack.
2. Merge `target/prize/table.inc.toml` into the source `table.toml` by ID. Update existing
   entries instead of duplicating them. Keep names stable when replacing media.
3. Read `target/prize/triggers.txt` and place the calls inside the existing rule callbacks.
   For this switch, use the Lua condition below in `on_switch(id, closed)`. Use the Rust
   equivalent in `on_switch_edge(sw, closed)` in the Wasm guest. Rebuild the guest and the
   bundle. Confirm both rulesets issue the same commands in the same order.
4. Start the game, make the shot and check the first frame, the soundtrack, the score and
   the return to normal play. Use a new output directory for each import. The tool never
   edits the table, guesses which switch should fire or overwrites an existing export.

```lua
if closed and id == pinball.sw["ramp_made"] then
  pinball.show_scene(pinball.scene.scene_prize)
end
```

```rust
use pin_guest_sdk as pin;
if closed && pin::sw("ramp_made") == Some(sw) {
    if let Some(scene) = pin::id_of(pin::Kind::Scene, "scene_prize") {
        pin::show_scene(scene);
    }
}
```

For frequent calls, cache the resolved IDs on initialization, as the reference tables do.
A separate effect can play at any time with `pinball.play_sound(pinball.sound.sound_prize, 0.7)`
or `pin::play_sound(sound_id, 0.7)`, without switching the display. Avoid double-triggering
a recording already on the scene timeline.

### Choose when to play

| `--event` | Placement in rules |
| --- | --- |
| `attract` | On initialization and each return to attract. Add `--repeat` for an ongoing show. |
| `play` | Once on game or ball start. Keep the live score strip during play. |
| `mode` | When the rules enter the mode. Use the registered scene ID in the mode declaration. |
| `switch:ramp_made` | On the closing edge of the named switch. |
| `timer:2500` | At simulation tick 2500 in `on_tick`. For relative time, store the entry tick and compare against it. |
| `game_over` | Once at the transition into game over. |
| `custom` | Any rule action, for example crossing a score threshold or finishing a combo. |

Showing a scene again starts it at zero. Trigger on an edge, never on every tick while a
condition stays true. Layers draw in file order, with coordinates expressed as fractions
of the selected score display. The generated dark strip and live `{score}` text follow the
movie. Use `--no-score` for full-bleed video or edit the scene to add an inset clip with
`x`, `y`, `w`, `h`, `alpha`, `start_ms` and `end_ms`. Video holds its final frame.
A positive `duration_ms` returns to the score view at expiry or wraps if `repeat = true`.
Zero duration keeps the scene until replaced. Changing a scene does not change the physical
panel chosen in `backglass.toml`.

### Check the timing in play

For a worked example, open [Sky Deck’s Night Overdrive scene](../tables/sky_deck/display/scene_night_overdrive.toml).
Its clock starts when the rules show the scene. The mode clip and `sfx_mode`
start together. At 360 ms the score appears and `sfx_pass` starts on a second
track. At 1460 ms `sfx_award` uses the first track. Check these offsets only
while this scene remains active. Compare the requested cues with the first
presented frame and the audio output. Note the frame and audio buffer intervals.

For your own scene, try an early interruption and a retrigger. Confirm that
the expected tracks stop or persist, the new scene starts at zero and the
live score stays current. Pause midway and resume. On the web, also hide and
restore the tab. Finally switch tables and listen for any leftover audio.

### Hardware behavior

| `--hardware` | Timed audio | Scene presentation | Default import |
| --- | --- | --- | --- |
| `em` | One decaying chime and one mono mechanical sample | Incandescent attack and decay, 60 and 100 ms | 320×180 at 12 fps |
| `dmd` | Four mono voices, 12 kHz hold and 8-bit style quantization | 60 Hz animation cadence with live score | 128×32 at 24 fps |
| `modern` | Eight tracks at mixer rate in stereo | Full presentation cadence | 320×180 at 24 fps |

These choices affect authored layers and tracks. They do not emulate a CPU or require
proprietary firmware. Match the output to a real panel with `--size 192x64`, or try
`--desktop --size 1280x720 --fps 30000/1001` for an LCD. The converter fits the picture
without stretching. Trim the source or reduce size and rate if a device skips frames.

```sh
python3 tools/media/import_media.py --hardware em --name bell --chime-hz 660 \
    --out target/bell --event switch:score01
python3 tools/media/import_media.py theme.ogg --name theme --bed --track 0 \
    --gain 0.45 --fade-ms 250 --out target/theme --event play
python3 tools/media/import_media.py --name curtain --stop --track 0 \
    --fade-ms 300 --out target/curtain --event game_over
```

An audio-only import still selects a scene. To add music to a movie already in use,
merge the generated `[[audio]]` cues into that scene and show it once. For example, a
second callout 750 ms into the scene can play over the music. Register the sound on
the callout bus in `table.toml` to take advantage of ducking.

```toml
[[audio]]
action = "play"
sound = "sound_prize"
track = 2
start_ms = 750
gain = 0.8
priority = 5
interrupt = true
fade_ms = 20
```

Order up to 16 cues by nondecreasing `start_ms`, within the scene. Ties follow file order.
Tracks are numbered 0–7. Defaults are track 0, time 0, gain 1 (range 0–1), priority 0
(range 0–255), interruption enabled, no fade (maximum 10,000 ms), no loop and no persistence.
A new play can displace a busy track at equal or higher priority. Use `--no-interrupt` to
leave a busy track playing. `action = "stop"` takes no source. For EM, use `chime_hz` from
110 through 1760 in place of a sound for a 1.5 second chime. Chimes cannot loop.
`--bed` sets `looped = true` and `persistent = true` to keep music across short scenes.
Stop or replace the track at game over. `--delay-ms` shifts both picture and soundtrack.

### File and playback limits

KPV1 contains the four ASCII bytes `KPV1` and five little-endian unsigned 32-bit integers
for width, height, rate numerator, rate denominator and frame count. Each frame is a
little-endian unsigned 32-bit byte length followed by one complete JPEG or PNG of the
declared size. There is no trailing data. The importer emits independent JPEG frames and
a separate 48 kHz 16-bit PCM WAV. It pads or trims the audio at the integer scene boundary.
At elapsed layer time `t` in milliseconds, frame selection is the integer floor of
`t × numerator / (1000 × denominator)`, clamped to the last frame.

- Each clip supports 1–3600 frames, 1–60 fps, up to 1920×1080 and 8 MiB per encoded frame.
  Limit a scene to two video layers. Use relative bundle paths.
- Budget the whole table for 64 video files and 64 MiB of compressed clips natively,
  24 MiB on the web. The 32 MiB decoded preload is shared. Larger clips use bounded
  streaming or on-demand decoding. Check frame cadence on the intended device.
- Timeline tracks are resident so the mixer can seek or loop them. At 48 kHz a stereo
  track consumes 384,000 decoded bytes per second. Allow for other effects within the
  web 64 MiB audio budget. The web archive limits in “Rules modules” still apply.
  A browser may wait for the first user gesture before starting sound.

## Score devices

A display scene (`display/*.toml`, listed under `[[scenes]]` in `table.toml`)
is a list of layers drawn back to front. Positions and sizes are fractions of
the score display, so one scene fits any display size. The score view of an
LCD score display is the scene named `scene_score`. Its period score devices
are the layer kinds `tally`, `reels`, `seven_segment`, `alphanumeric` and
`score_lamps`. Every field in this section is optional unless marked
*required*. An unknown field, a field on a kind it does not belong to
(`<field> is not valid for kind <kind>`) and an out-of-range or malformed value
all fail the table load with a message naming the layer. Without any of the
customisation fields every device looks exactly as it did before they
existed.

Dot-matrix and LCD/video displays are not customised here: their look is the
table's own design (images, video, text and colour layers) and display logic.

### Scene fields

| Field | Range | Default |
| --- | --- | --- |
| `schema_version` | *required*, `1` | — |
| `hardware` | `em`, `dmd`, `modern` (see “Hardware behavior”) | `modern` |
| `duration_ms` | 0–3,600,000; 0 = until another scene replaces it | 0 |
| `repeat` | `true` loops the timeline; needs `duration_ms > 0` | `false` |
| `background` | `#rrggbb` | `#000000` |
| `[[audio]]` | up to 16 cues (see “Sound and video scenes”) | none |
| `[[layers]]` | up to 64 layers | none |

The file is at most 64 KiB.

### Fields of every layer

| Field | Range | Default |
| --- | --- | --- |
| `kind` | *required*: `text`, `rect`, `image`, `video`, `score`, `tally`, `reels`, `seven_segment`, `alphanumeric`, `score_lamps` | — |
| `x`, `y` | anchor, finite, −4 to 4 (display fractions) | 0.5 for `text`, else 0 |
| `w`, `h` | box size, 0 to 4 | 1 (`image`: `h = 0` keeps the image aspect) |
| `align` | `left`, `center`, `right` | `center` for `text`, else `left` |
| `valign` | `top`, `middle`, `bottom` | `middle` for `text`, else `top` |
| `color` | `#rrggbb` | white; per device below |
| `alpha` | 0 to 1 | 1 |
| `start_ms`, `end_ms` | 0–3,600,000; `end_ms = 0` = end of the scene | 0 |
| `blink_ms` | on/off half period, 0–3,600,000; 0 = steady | 0 |
| `fade_in_ms`, `fade_out_ms` | 0–3,600,000 | 0 |
| `from` | `[x, y]` start of a linear move, each −4 to 4 | none |
| `move_ms` | duration of the move, 0–3,600,000 | 0 |

### Layer kinds

| Kind | Draws | Own fields |
| --- | --- | --- |
| `text` | one line of text | `text` (*required*, up to 256 characters; placeholders `{score}`, `{score1}`–`{score4}`, `{player}`, `{ball}`, `{credits}`, `{persist:<key>}`), `size` (glyph height, above 0 up to 4, default 0.5), `font` (dot-matrix only: `auto`, `5x7`, `8x16`, default `auto`) |
| `rect` | a filled rectangle | none |
| `image` | a bundle image | `file` (*required*, 1–256 bytes) |
| `video` | a KPV1 clip (at most two per scene) | `file` (*required*, a safe relative bundle path) |
| `score` | the built-in score view in the layer box | none |
| `tally` | brass pointers over printed decade dials | see below |
| `reels` | number wheels behind windows | see below |
| `seven_segment` | a seven-segment numeric display | see below |
| `alphanumeric` | a fourteen-segment display | see below |
| `score_lamps` | lamps behind printed values on the backglass | see below |

The four cell devices split the layer box into `digits` equal cells.
`digits` is 1–24 (default 6). Their `text` is optional: absent or `"{score}"`
shows the current player's score, `"{persist:<key>}"` a named persistent value.
An `alphanumeric` layer also accepts any message text (up to 256 characters).
`score_lamps` accepts only the two score forms and has no `digits`.

### Pointer tally (`tally`)

| Field | Range | Default |
| --- | --- | --- |
| `color` | scale face colour | `#ffefc8` |
| `face_color` | scale face colour; wins over `color` | `color` |
| `print_color` | printed scale and numeral ink | the stock dark brown ink (about `#140e0b`) |
| `pointer_color` | pointer colour | the stock red pointer (about `#d11308`) |
| `values_per_division` | 1, 2 or 5: the dial has 10, 5 or 2 tick marks | 1 |

The pointer position for each digit is unchanged by `values_per_division`.

```toml kp259-example:tally
schema_version = 1
hardware = "em"
background = "#2a1a0c"

[[layers]]
kind = "tally"
x = 0.05
y = 0.2
w = 0.9
h = 0.6
digits = 4
face_color = "#f4e6c4"
print_color = "#1c140c"
pointer_color = "#1a3fb0"
values_per_division = 2
```

### Score reels (`reels`)

| Field | Range | Default |
| --- | --- | --- |
| `color` | reel face colour | `#ffefc8` |
| `face_color` | reel face colour; wins over `color` | `color` |
| `number_color` | numeral colour | the stock dark brown ink (about `#140e0b`) |
| `bezel_color` | window bezel colour | the stock dark rim (about `#281b10`) |
| `number_font` | `"5x7"` (vector numerals) or `"8x16"` (the bundle's `font_dmd_8x16` sheet, else the kit font) | `"5x7"` |
| `advance_ms` | 40–1000: how long one decade takes to roll | 145 |

On a carry the rightmost decade rolls first and each decade to its left
starts 22 ms later.

```toml kp259-example:reels
schema_version = 1
hardware = "em"
background = "#0b3025"

[[layers]]
kind = "reels"
x = 0.1
y = 0.25
w = 0.8
h = 0.5
digits = 5
face_color = "#fdf3dc"
number_color = "#8a1010"
bezel_color = "#3a2a14"
number_font = "8x16"
advance_ms = 220
```

### Segment displays (`seven_segment`, `alphanumeric`)

| Field | Range | Default |
| --- | --- | --- |
| `technology` | `led_red`, `plasma_orange`, `vfd_blue_green`, `vfd_green` | `led_red` for `seven_segment`, `plasma_orange` for `alphanumeric` |
| `color` | custom lit colour; replaces only the preset's lit colour | the preset's lit colour |
| `ghosting` | 0 to 0.5: brightness of an unlit segment relative to a lit one | the preset's |
| `glow` | 0 to 1: halo around lit segments | the preset's |
| `comma_every` | 0 (off) or 2–6: a comma after every n digits | 0 |
| `period_after` | 0 (off) to `digits − 1`: a period after the n-th digit from the right | 0 |

| Preset | Lit colour | Ghosting | Glow |
| --- | --- | --- | --- |
| `led_red` (red LED) | `#ff270e` | 0.065 | 0.35 |
| `plasma_orange` (orange gas plasma) | `#ff9a27` | 0.065 | 0.35 |
| `vfd_blue_green` (blue-green vacuum fluorescent) | `#5fffd7` | 0.12 | 0.55 |
| `vfd_green` (green vacuum fluorescent) | `#7dff5a` | 0.12 | 0.55 |

Commas and periods sit at the bottom right of their digit and glow at the
ghosting level when off. A comma is shown only beside a digit, never on a
blank leading cell. With `period_after = n` the n digits to the right of the
period, and the digit before it, are always shown (zero padded). Both apply to
numeric readouts only; a free-text `alphanumeric` message ignores them.

```toml kp259-example:seven_segment
schema_version = 1
hardware = "dmd"

[[layers]]
kind = "seven_segment"
x = 0.05
y = 0.3
w = 0.9
h = 0.4
digits = 7
technology = "vfd_green"
comma_every = 3
```

```toml kp259-example:alphanumeric
schema_version = 1
hardware = "dmd"

[[layers]]
kind = "alphanumeric"
x = 0.05
y = 0.15
w = 0.9
h = 0.3
digits = 12
text = "{score}"
technology = "vfd_blue_green"
ghosting = 0.08
glow = 0.45

[[layers]]
kind = "alphanumeric"
x = 0.05
y = 0.55
w = 0.9
h = 0.3
digits = 12
text = "SHOOT AGAIN"
```

### Score lamps (`score_lamps`)

Before score reels, a score was shown by lighting lamps behind printed values
on the backglass: one row per decade (1–9 × 10, 1–9 × 100, …) and optional
lamps such as “100,000”. Declare each lamp's position and value; the engine
lights the lamp whose value matches each digit of the score.

| Field | Range | Default |
| --- | --- | --- |
| `color` | lit lamp colour | `#ffd678` |
| `unlit_color` | unlit lamp colour | `#3a2c18` |
| `print_color` | colour of the printed value on each lamp | `#101010` |
| `glow` | 0 to 1: halo of lit lamps; 0 = no light outside the lamp | 0.5 |
| `text` | `"{score}"` or `"{persist:<key>}"` | the current player's score |
| `lamps` | *required*, 1–128 lamp tables | — |

Each `[[layers.lamps]]` table (or inline table in `lamps = [...]`) has:

| Field | Range | Default |
| --- | --- | --- |
| `x`, `y` | *required*, 0 to 1: lamp centre as a fraction of the layer box | — |
| `value` | *required*, m × 10^k with m 1–9 and k 0–12 (1–9, 10–90, … up to 9,000,000,000,000) | — |
| `radius` | 0.005 to 0.25, a fraction of the layer box **height** | 0.04 |
| `label` | 1–12 printable ASCII characters printed on the lamp | the value with comma grouping, such as `100,000` |

A lamp is lit when the score's digit at its decade equals its multiplier: the
score 4,050 lights the 4,000 and 50 lamps. Digits above the highest decade
with a lamp are ignored, so the panel rolls over. Negative scores light
nothing. Lamps switch instantly. Lamps at the same place draw in file order,
and the same value may appear more than once. Like the other devices, the
layer reads the current player's score, so a per-player bank of score lamps
follows the player up.

```toml kp259-example:score_lamps
schema_version = 1
hardware = "em"
background = "#120c06"

[[layers]]
kind = "score_lamps"
x = 0.05
y = 0.1
w = 0.9
h = 0.8
color = "#ffd678"
unlit_color = "#3a2c18"
print_color = "#101010"
glow = 0.6
lamps = [
  { x = 0.1, y = 0.75, value = 1000 },
  { x = 0.3, y = 0.75, value = 2000 },
  { x = 0.5, y = 0.75, value = 3000 },
  { x = 0.1, y = 0.25, value = 100 },
  { x = 0.3, y = 0.25, value = 200 },
  { x = 0.5, y = 0.25, value = 300 },
  { x = 0.85, y = 0.5, value = 10000, radius = 0.12, label = "10,000" },
]
```

## Choosing a generation

Start from the machine whose controls and score presentation fit your game. The
original examples in `tables/generations/` use ordinary bundle data. The renderer
composes the historical readouts on an LCD surface behind the glass. These are
behavioral models of display, sound and lamp response. They do not run board ROMs.

| Example | What to try | Display layer and audio profile |
| --- | --- | --- |
| Penny Fair | Plunge through the pin field. Vary the plunge or nudge to reach the 10, 25 and 50 point channels. There are no bats. | Printed `tally`, `em` and a mechanical click |
| Bell Garden | Light all three pop bumpers for a 500 point bonus. | `reels`, `em` and a struck chime |
| Solar Relay | Complete the drop bank to reset it and raise the multiplier to a maximum of 5×. | Red `seven_segment`, `dmd` and beeps |
| Night Post | Follow the three stops in order for a 25,000 point delivery. A broken route starts again at the depot. | Amber `alphanumeric`, `dmd` and short samples |

For a period cabinet, keep the stock generated standard cabinet and its
320 × 80 mm score opening, leave cabinet art overrides empty, and set the
backglass score display to LCD. The first instrument layer in `scene_score`
selects the trim. The renderer fits a 320 × 180 mm meter, warms the indirect
lighting and omits the Action button. Tally and reel games have wooden rails
and painted side panels. Tally also omits the metal legs and flipper buttons.
A custom `cabinet.glb` retains its authored appearance. Design your own meter
surround when you change the stock dimensions or supply cabinet art overrides.

For later generations, open `tables/apex_circuit` or `tables/feature_lab` for a
dot-matrix score display, or `tables/sky_deck` for a full-color LCD. Grey Box is
the separate calibration fixture.

In the player, choose the title from the table list. Press **1** to start and
**Space** to launch. Use the two Shift keys for flippers where fitted. On the web
the same actions are available through **Start game**, **Launch** and the two
flipper pads. In the desktop player, a gamepad's left stick pulls the plunger and
its right stick nudges. The web player reads gamepad buttons only, not the sticks:
the lower-face button launches, the shoulder buttons work the flippers (or nudge a
table without bats) and the triggers the upper flippers. The right-face button is
the table action, Start starts, Back tilts, the upper-face button opens the quick
menu and left or right on the D-pad changes the camera. Change the buttons under
**Map gamepad buttons** in the menu; a button you assign there no longer does its
standard job. The apron cards give the local rules and price.

Build and play a source example from the repository root with dependencies
fetched. The builder copies the committed guest into each game. After editing
the shared Rust rules, install the `wasm32-unknown-unknown` Rust target, run
`tables/generations/rules-wasm/rebuild.sh` and commit `tables/generations/rules.wasm`.
Pass a destination filename to rebuild into a scratch location for comparison.

```sh
tables/generations/bell_garden/build.sh target/eras/bell_garden
cargo run --release -p pin_app -- --table target/eras/bell_garden
```

To make a variant, copy the whole source directory to a sibling under
`tables/generations/`. Give it its own table ID, title and palette in
`table.toml` and `build.sh`. Edit the physical layout in `layout.toml`, wire
the mechanisms in `geometry.toml`, and edit the attract, score, award and
game-over scenes under `display/`. A local `cabinet.toml`, `glass.toml` or
`backglass.toml` replaces the corresponding kit default. Keep each game's
`game.lua` bindings in sync with the shared rules. For independent rules the
builder accepts a local pair of `rules.lua` and `rules.wasm`. Rebuild into a
fresh directory and distribute that directory's contents as the bundle root.

Check that a launch can reach the named shots, lamps follow the score, each ball
reaches the trough and restart clears progress. Compare the native and web
readouts at normal player distance. To exercise all four stock builders and run
the release test for both rule backends, use the following commands.

```sh
for id in penny_fair bell_garden solar_relay night_post
do
    "tables/generations/$id/build.sh" "target/eras/$id" || exit 1
done
GENERATION_BUNDLES="$PWD/target/eras" cargo test -p pin_sim --test generations -- --ignored
```

## Powered discs and rotating targets

Copy [Deep Current's motor manifest](../tables/generations/deep_current/motors.toml)
to the bundle root. Remove any unwanted assembly. The file may contain up to eight
motors and must fit in 64 KiB. The limits and orientation conventions:

- `schema_version = 1`. Both arrays, `[[discs]]` and `[[indexed_targets]]`, are
  optional; a missing file adds no bodies, switches or slots.
- Each body has a unique `id`, a declared `coil`, a `position` in mm (absolute
  coordinate limit 5000 mm) and an optional collision `layer` (0–7, default 0).
  Drive it with the existing coil pulse and hold commands.
- A disc's centre lies on the playing surface. `radius` is 10–125 mm, the `rpm`
  magnitude 1–360 about +Z, and `spin_up_ms` (spin-up and run-down) 10–10,000 ms.
- An indexed target pivots around its base centre. Its square is 12–150 mm wide
  (`width`) and 10–200 mm tall (`height`). The live face points at `angle_deg`
  in −360..360, measured counter-clockwise from +X. A rising coil edge at rest
  starts a 90° positive rotation lasting `step_ms`, 80–5000 ms. Only the
  presented face scores at a detent. The four `switches` are distinct, listed in
  activation order. A player cannot skip a detent by holding the coil on.
- Both mechanisms need clearance for their entire swept volumes.
- Dynamic snapshot slots after the ordinary mechs hold the discs, then the
  targets, in declaration order; a manifest whose slots exceed the snapshot
  capacity is rejected. Each published position is the absolute pivot in metres,
  and its quaternion rotates local +X around +Z. The target's first face is local
  +X, the next local −Y. The initial angle is included in the published target
  orientation.

1. Set each pivot in millimetres at its deck surface and match the collision
   layer. Leave room for the disc radius or the square bank's half diagonal
   throughout rotation, plus a ball radius wherever a shot should pass. The
   driven plate adds a 0.3 mm rubber skin. Keep the ordinary floor underneath.
2. Give each drive a numbered coil in `table.toml`. Deep Current uses
   `kind = "diverter"` drivers named `disk_on` and `advance`. Declare four
   numbered `kind = "target"` switches named `face1` through `face4` on the
   bank's layer. Omit positions and radii. The moving collider supplies these
   contacts. Do not bind them to another mech or static mesh.
3. Drive from existing rule callbacks. For instance, call
   `pinball.hold_coil(pinball.coil.disk_on, true)` on start and release with
   `false` on game over. Negative rpm reverses the spin. Both spin-up and
   coast-down take `spin_up_ms` from rest to full speed or back.
4. On the closing edge of any face, award its value and call
   `pinball.pulse_coil(pinball.coil.advance, 20)`. The tower takes
   `step_ms` to complete a quarter-turn. A held coil advances once. Further
   edges during rotation do not queue. The other sides still deflect balls,
   but only the front panel at rest closes its switch.

Test from both sides. Check the plate changes a rolling shot and leaves an
airborne shot alone. Verify the tower advances through all four panels and
returns to the first. A second ball must be able to hit the moving body without
collecting an award mid-turn. Keep the entrance to any lower deck clear.

## Building a playfield below the main deck

Use a separate collision layer for the lower game. In `layout.toml`, place an
axis-aligned rectangular outline strictly inside the playfield. This example
matches the diving chamber of Deep Current.

```toml
[[decks]]
layer = 1
window = true
z = -44.0
slope_y = -0.17
outline = [[82.0, 270.0], [410.0, 270.0], [410.0, 830.0], [82.0, 830.0]]
material = "wood"
```

The clear main surface still carries balls on layer 0. The lower surface starts
at `z` at the smallest Y coordinate and changes height by `slope_y` millimetres
per millimetre of Y. Choose a front height from −200 to −30 mm. Keep the rear
height at or above −200 mm and allow at least 20 mm for backing below the floor
inside the cabinet. For the ball to roll toward the rear, use a slope more
negative than `-tan(pitch)`. At 6.5° this requires a value below about −0.114.
The pitch is the one the cabinet's legs and mount give, for the generator as
for the simulation. Without a `cabinet.toml` it is the default cabinet's 6.5°;
`meta.pitch_deg` is not used. When the source folder has a `cabinet.toml`, the
depth its mount gives replaces the −200 mm limit at the rear.

Place lower hardware using `z + slope_y * (y - min_y)`. At Y = 700 mm, the
example gives −117.1 mm. For a bat there, set `collision_layer = 1`, put its
base at that height, and use the normalized vector `[0, -slope_y, 1]` for
`surface_normal`, here `[0.0, 0.167595, 0.985855]`. Aim its stroke toward
the front of the machine. Assign the switches, guides, targets and return cup
to layer 1, allowing clearance over the entire bat sweep and ball path.

Use a gated passage into a `[[layer_transitions]]` zone. Place the zone inside
the gate so a ball rolling across the window cannot change floors. Hand off GI
and objective lamps at the descent switch.

For a visible powered return, use a vertical up-kicker (`vuk`) on a nonzero
layer. Place the cup more than its capture radius below the main surface.
Set `exit_layer = 0`, both horizontal components of `exit_offset` to zero
and `eject_speed_m_s` to a positive value. The cup height plus the vertical
offset must be above zero. For example, [Deep Current’s lift](../tables/generations/deep_current/table.toml)
starts at −132.4 mm and uses `exit_offset = [0.0, 0.0, 150.0]`, placing the
exit at +17.6 mm. Keep the vertical path clear and restore the upper lights
on return.

Use [Deep Current’s input sequence](../tables/generations/deep_current/README.md)
as a starting point. Watch the gate, descent, lower flippers, cup and powered
rise from the player and side views. Track the same ball handle through each
transfer. Repeat with the gate closed and verify that the ball stays on top.
Simultaneous shots on opposite sides of the sealed window must remain isolated.
