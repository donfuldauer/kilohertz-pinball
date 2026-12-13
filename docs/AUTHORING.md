# Table authoring rules

## `layout.toml` (input to `pin_tablegen`, PLAN.md Appendix A.3)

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
- Keep the through-point spacing below the smallest radius of curvature
  and roughly even (ratio ≤ 3), or the loader warns.
- Guides whose ends are within 1 µm are snapped closed; a closed guide needs
  4 points (3 distinct). Sloped guides need a plan view with no bend under
  ~22 mm (~30 mm for a plain arc) and no stretch within ~44 mm of another;
  helical ramps must be wireforms.

## Rules scripts (Lua)

Rules run under the sandbox and budgets below. Each rule names the
`docs/DECISIONS.md` section it comes from.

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
  (DECISIONS.md "4.2 — fix round 3 (review B10–B14, N9, N10)")
- **Strings over 64 KiB.** Creating a string longer than 64 KiB raises a Lua
  error (a `Runtime` fault, not a memory abort). The cap bounds the cost of
  `..`, `==`, `string.rep`, `upper`, `find` and every other per-byte operation.
  (DECISIONS.md "4.2 — fix round 1 (review B1–B6, N1–N4)")
- **Memory guidance.** Under the engine config a script that keeps more than
  about 1.2 MB live while allocating about 1.6 MB of garbage per tick faults
  (a full collection costs heap/64), and 60 strings of 65 KB in one callback
  exceed the instruction budget. This figure comes from the 4.2 review note in
  `docs/HUMAN_QUEUE.md` (moved to issue #127); `docs/DECISIONS.md` holds no
  section with the 1.2 MB and 1.6 MB figures, so the measurements that are in
  it follow.
  (HUMAN_QUEUE.md "[4.2 review, non-blocking] Table authors", no DECISIONS.md section)
- **Measured heap behaviour.** In real allocator bytes, a script that fills
  tables per tick had a live heap of 1 419 345 B after 14 000 tables and
  1 579 451 B after 16 000, which is 517 701 B below the 2 MiB cap, and jumped
  to about 2.0 MB once its array part doubled past 16 384 slots. A string loop
  that makes every collection an emergency one faulted with `BudgetExceeded`
  from a live heap of about 1.1 MB up, and ran clean at about 0.65 MB and
  below and on an empty heap.
  (DECISIONS.md "KP-068 — emergency_gc_is_charged sizing after KHZ 34")
- **What the cap counts.** The cap counts logical LP64 sizes (`Table` 56 bytes,
  `CallInfo` 64, `TString` header 24, and so on), the same on every target,
  not the real allocator bytes of the measurement above; the host's own
  bookkeeping words are not charged.
  (DECISIONS.md "#168 KP-074 — Logical size table and where each allocation is accounted")
- **Allocation inside the Lua VM.** The Lua VM allocates inside its capped
  arena during a tick; this is an accepted exemption to the "no allocation on
  the sim thread" rule for Lua only. Wasm rules are not exempt.
  (DECISIONS.md "2.5 — allocation guard and the Lua arena")

## Rules modules (Wasm)

Both WAT text (`.wat`) and binary rules (`.wasm`) run on the web under
wasmi and on desktop under wasmtime. For browser play, package the table
as a single zip of at most 32 MiB. Include the manifest at its root.
The web loader allows 64 MiB total uncompressed, 32 MiB per entry, a
maximum compression ratio of 100 and up to 10 000 entries.

A `.wasm` or `.wat` module named by `meta.script_entry` is checked before it
is compiled; a module over any limit is a load error naming the limit.

- **Build guests in release.** Rules must be built in release. The headroom
  figures below were measured on a release and an `opt-level=s` build of a
  realistic guest.
  (DECISIONS.md "4.5 — fix round 3 (review B1 systematic operator costs, N9)")
- **Accepted proposals.** Wasm 1.0 plus mutable globals, sign extension,
  saturating float-to-int, multi-value, bulk memory and reference types.
  SIMD (`+simd128`), relaxed SIMD, tail calls and extended-const are rejected,
  as is everything else that is off. A guest built for `wasm32` with rustc
  uses bulk memory (`memory.fill` for `memset`) and reference types
  (`call_indirect` table-index encoding) by default, so both stay enabled.
  (DECISIONS.md "4.5 — fix round 3 (review B1 systematic operator costs, N9)")
- **Compile-cost limits.** Each operator is charged by cost class (weight 1
  for plain operators, 8 for calls, 64 for `call_indirect`, table access, bulk
  and library operators). Limits: `MAX_OPERATOR_COST` 131 072 (sum of
  weights), `MAX_OPERATORS` 131 072, `MAX_LOOP_WORK` 2^29 (per function, the
  sum of the squares of the weights inside loops), `MAX_NESTING` 512 nested
  blocks, loops nested at most 32 deep.
  (DECISIONS.md "4.5 — fix round 3 (review B1 systematic operator costs, N9)")
- **Other size limits.** Binary at most 1 MiB; WAT text at most 4 MiB; at most
  2 048 functions; function body at most 256 KiB; locals 1 024 per function and
  65 536 in all; operators 65 536 per function; 4 096 blocks, loops and ifs in
  all; `br_table` targets 1 024 per instruction and per function; 256 types
  with at most 32 params and 8 results each; 64 imports and 256 exports; 1 000
  globals; 1 000 data segments and 1 000 element segments; 100 000 table
  elements in all; 1 024 element items in all; merge work 65 536, branch work
  2 097 152 and pressure work 8 388 608. Round 3 replaced the operator and
  nesting rows of this table (above); the other rows stand.
  (DECISIONS.md "4.5 — fix round 2 (review B1 compile cost, N7)")
- **Stack.** Recursion deeper than 256 KiB of Wasm stack (`MAX_WASM_STACK_BYTES`)
  traps and is a normal fault; the host thread that calls a Wasm backend needs
  at least 2 MiB of stack (`MIN_HOST_STACK_BYTES`).
  (DECISIONS.md "4.5 — fix round 1 (review B1, N1–N5)")
- **Memory, tables and state.** `memory.grow` past the memory cap returns -1 to
  the guest (no trap); a declared initial memory above the cap is a load
  error; at most 4 tables of at most 65 536 elements each; a save-state blob
  over 64 KiB means "no state".
  (DECISIONS.md "4.5 — Wasm backend: sandbox, state protocol and load-time rules")
- **Headroom of a realistic guest** (release / `opt-level=s`): merge work
  7.0 % / 4.0 % of its limit (the closest), branch work 3.4 % / 1.5 %,
  operator cost 2.9 % / 2.3 %, nesting 33 / 37 of 512, imports 17 of 64,
  everything else below 10 %.
  (DECISIONS.md "4.5 — fix round 3 (review B1 systematic operator costs, N9)")
- **Not the same feature set as the browser build.** The audit module of the
  browser build of the Lua VM is validated against a different list that
  allows `+simd128` and Wasm exception handling. That list does not apply to
  rules modules, which may not use SIMD.
  (DECISIONS.md "KP-072 — Independent Tester: the pinned Wasm feature list of the module audit")

## Bundles

- **One zip, nothing around it.** A bundle zip must end with its end-of-central-
  directory record: trailing bytes after it are refused, and an archive with
  prepended data (a self-extractor) is not a bundle and is refused. The check
  looks at exactly one end record, so a comment that contains the signature
  does not confuse it. To repair a file that has data in front of the
  archive, run `zip -A <file>` (this repair advice comes from
  `docs/HUMAN_QUEUE.md`, moved to issue #127).
  (DECISIONS.md "4.1 — fix task H, review round 1 (B1–B4 and follow-ups)")
- **A collider's physics material comes from its glTF material name.** Every
  collider node (extras `collider: true`) gets the physics material named by
  its glTF PBR material: one of `steel`, `ceramic`, `plastic`, `resin`,
  `rubber`, `wood`, `acrylic`. When the node has no material, or the name is
  not one of those seven (`Paint`, `Rubber`, `Material.001`), the collider is
  silently wood. The playfield mesh and the backbox colliders use the same
  rule.
  (DECISIONS.md "w7pre-backbox-colliders — backbox colliders in the runtime world (2026-11-17)")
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

  (DECISIONS.md "#127 — Authoring rules and the `material` glTF extra")
- **Generated tables already agree.** `pin_tablegen` writes each collider's
  extras `material` equal to its glTF material name (`Material::name()`), so
  the extra and the name rule give the same material and generated tables load
  as before.
  (DECISIONS.md "4.3 — Procedural table generator (`pin_tablegen::layout`)")

## Geometry

- **Rolling surfaces are single colliders or triangle meshes.** Never build a
  rolling floor from abutting cuboids: a ball hops at the seam of two flush
  cuboids. Generated tables use triangle meshes, where the welded-edge rule
  applies.
  (DECISIONS.md "Orchestrator — 2.2 review round 1 rulings")
- **Flippers on inverted playfield planes use exactly -Z.** A flipper's angle 0
  is world +X carried along by the shortest rotation taking world +Z to the
  mounting normal, and +angles are counter-clockwise seen from the tip of the
  normal; the one normal with no shortest rotation, -Z, uses the half turn about
  +X. So mount an inverted flipper with the normal exactly (0, 0, -1).
  (DECISIONS.md "2.3 — Flipper solver (standard, upper, zipper, Thing Flip)")
- **Normals near -Z.** Normals with z below -0.999999 (up to about 0.08 degrees
  off -Z) use a fixed frame instead of the shortest-rotation one. Use exactly -Z
  rather than a nearly -Z normal.
  (DECISIONS.md "Orchestrator — 2.6 review B1 is a 2.3 defect; fixed under 2.6")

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
pixels. Standard tables show 150 × 60 mm cards between 41 and 101 mm from
the front edge, at a height of 44 mm, inclined with the playfield. Leave
the area behind the lower flippers clear. Small floors shrink the mounts
proportionally. The assembly has no physics or switch geometry.
