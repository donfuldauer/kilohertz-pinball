# Customizing a table

The loader starts with the contact and tilt settings in `table.toml`.
Where both files specify the same value, `tuning.toml` takes precedence.
See [Choosing and tuning pinball parts](PARTS.md) for manifest fields.


Start with [Sky Deck](../tables/sky_deck). Build from source after changing
a part, then load the **output** folder. Use a fresh output folder when
removing optional files.

```sh
tables/sky_deck/build.sh target/sky_deck
cargo run --release -p pin_app -- --table target/sky_deck
cargo test -p pin_sim --test sky_deck_suspension
```

The build script generates the playfield GLB and merged manifest, copies
rules, cabinet and tuning files, generates art and checks clearances.
The suspension test compares identical shots with four different mounts. With no other points scored the totals should be 0,
500, 1,000, 11,500 and 12,000.

## Standard parts

Work in millimetres and degrees. The origin is at the front left, +x goes
right, +y goes upfield and +z points away from the playfield. Keep the
dimensions in the physical description whenever a change affects contact.

| Part | Geometry and response | Rules |
| --- | --- | --- |
| Wall, post, deck, lane | Edit points, post radius, deck outline, height or lane width in `layout.toml`. Use a named physical material. | Bind a collider switch as below or place a rollover zone in a lane. |
| Flipper | Edit `[[flippers]]` in `table.toml` for pivot, angles, bat shape, heel and tip radii, staging and EOS. | Read the button or EOS switch. |
| Bumper, sling, kickback | Set `[[mechs]]` radius or length, height, kick speed for a bumper or spring, mass, stroke and force for a kicker. | Wire a ring or leaf switch and pulse its coil. |
| Targets, spinner | Set face width with `length`, then thickness and height. For drops set impact threshold and reset speed. For spinners set flap radius, inertia and damping. | Count switch closures, reset drops by coil. |
| Plunger, scoop, gate, diverter | Set plunger spring, stroke and mass, scoop capture radius and ejection velocity, gate or diverter wall geometry and coil binding. | Drive the coil in response to inputs or switches. |
| Ramp, wireform, guide | Use `[[splines]]` for the path, gauge and layer. Match layer transitions to the entrance and exit. | Time a sequence of entry and exit optos. |
| Bulbs, inserts, plastics | Style the lens, dome or plate. Keep non-colliding decorations clear of reachable ball paths. | Drive lamps from a switch, score or mode. |

For a solid wall or deck, set `thickness` in millimetres in its style or
instance overrides. A wall extends equally to both sides of its path. The
generator rejects corners where the sides cross or the mitre extends more
than five half-widths. A deck extends down from its rolling surface. Check
clearance below it after rebuilding. Leave thickness unset to keep the
original sheet geometry.

Browse [the styles](../crates/pin_core/data/part_styles.toml) and
[material library](../crates/pin_core/data/materials.toml). For example,
these entries in `table.toml` give a bumper a chrome trim, an orange
finish and a 60 mm diameter. Explicit mechanism dimensions take precedence
over style dimensions. Use an instance's `overrides` to vary a shared style.

```toml
[[part_styles]]
id = "beacon"
kind = "pop_bumper"
material = "plastic_white"
trim_material = "chrome"
color = "#ff6542"
diameter = 60.0

[[parts]]
id = "port"
kind = "pop_bumper"
style = "beacon"
bind = "mechs:bumper_1"
```

Prefer a direct `mechs:<id>` binding. A `switches:<id>` binding can also
style the single compatible mechanism using that switch. For a VUK,
plunger, kickback, diverter or Newton ball, bind `kind = "decoration"`.
The main and trim materials apply respectively to cup and rim, tip and
rod, rubber and arm, blade and hinge, or cradle and rail.

You can also place a solid `post`, `star_post` or `rubber_ring` in
`[[parts]]` without a binding. Set `position` at the bottom centre and
optionally use `rotation_deg` for X, Y and Z rotations. The layer 0
node `part:<id>` supplies both the visible mesh and contact geometry.
It accepts node overrides as described below.

To tune contact independently of appearance, put this in the bundle's
optional `tuning.toml`. Use one entry per bumper, sling, kickback, plunger,
drop target, stand-up target or spinner being adjusted. Supply a material,
restitution or both. A coefficient of 0 removes normal rebound and 1 is
elastic. Start with the material defaults. An active coil can add energy
even with low restitution.

```toml
schema_version = 1

[[surfaces]]
mech = "bumper_1"
material = "rubber"
restitution = 0.68
```

To tune every collision between two materials, add a pair to the same
file. The order of the names does not matter. At least one must be a ball
material. Friction ranges from 0 to 2 and restitution from 0 to 1.
A part's individual restitution takes precedence.

```toml
[[material_pairs]]
materials = ["steel", "rubber"]
friction = 0.6
restitution = 0.7
```

## Importing a model

Export a triangulated Wavefront OBJ or binary STL with Z up. Apply object
transforms before export. Use consistent outward winding, with faces
counterclockwise from outside. Place the file alongside `layout.toml`
and `models.toml`. Use simple sibling filenames, with no symlinks or
subdirectories. Keep the combined imports under 32 MiB. The layout command
reads the source files during generation and bakes the transformed triangles
into `playfield.glb`. Inspect the nodes named `model:<id>#<index>`, one
per finish in name order. Keep the source files for editing. Follow
[Checking a playfield in CAD](CAD.md) to export DXF views and verify
placement. On Sky Deck, look for `model:falcon`. The [source model](../tables/sky_deck/falcon.obj)
uses millimetres. Its nose points upfield. The [model entry](../tables/sky_deck/models.toml)
places the origin at the centre of the tail. To compare a rigid mounting,
replace its `mount` line with `mount = { kind = "surface" }` and rebuild.
Keep the finish definitions so each OBJ material resolves.

Set `scale_mm` to millimetres per source unit, for example 1000 for metres.
For a CAD export in inches use 25.4. A positive three-element scale
can size axes independently. Use `rotation_deg = [90.0, 0.0, 0.0]` in
place of yaw for a Y-up part. The build applies scale, X, Y and Z
rotations in order, then translation. Check the real-world size in the
CAD tool before triangulating and give moving mechanisms room for their
full stroke.

Use `look` for the visual finish and `material` for the physical surface.
For OBJ, use `usemtl` to select a library material or a named
`[[finishes]]` entry with linear RGBA, metallic and roughness factors in
0–1. OBJ vertex normals are supported. External MTL files are ignored. To texture a model or replacement,
add `base_color_texture = "skin.png"` to the finish. Export OBJ `vt`
coordinates on every face corner. The importer flips V to a top-left
origin and embeds the sibling PNG in the GLB. Limit each image to
4096 × 4096, all decoded images to 128 MiB, and include compressed PNGs
in the 32 MiB source budget. Binary STL uses one untextured finish. Imports default to a fixed mount. Replace the
visual node of an existing mechanism to retain its motion. See [the Falcon’s four finishes](../tables/sky_deck/models.toml)
and [mesh](../tables/sky_deck/falcon.obj). To link a model or node override
to a lamp, set `lamp` to a declared lamp ID and drive it in Lua with
`pinball.set_lamp`. For a decorative mesh set
`collider = false` and omit material, restitution and hit switch.

For an existing wall or post, a `models.toml` override can adjust the
collider. Name the generated node exactly. The separate visual node
accepts a finish and optionally a single-finish replacement file with
`position_mm`, `scale_mm` and `yaw_deg`. Keep the replacement aligned
with the collider. Change the layout to reshape a wall.

```toml
[[overrides]]
node = "walls[1]"
material = "wood"
restitution = 0.45

[[overrides]]
node = "visual:walls[1]"
look = "chrome"
```

## Surface, spring and suspension mounts

Omit `mount` or set `mount = { kind = "surface" }` to fasten a part in
place. To let an impact push the part along a single guide, put a spring
mount on its `[[models]]` entry or a compatible `[[overrides]]` entry in
`models.toml`. This post moves up to 10 mm in either direction along Y.

```toml
[[overrides]]
node = "posts[0]"
mount = { kind = "spring", axis = [0.0, 1.0, 0.0], mass_kg = 0.28, stiffness_n_m = 360.0, damping_ns_m = 10.0, travel_mm = 10.0 }
```

Use the installed equilibrium position for the mesh, with the part's
weight and spring preload already balanced. Give the axis in playfield
coordinates after positioning the part. The loader normalizes the
direction. Increasing stiffness reduces deflection for a given load.
Increasing damping dissipates motion more quickly. The two end stops
are inelastic. Allow clearance throughout the full stroke, including
the cap or other trim. Inspect the swept bounds as well as the installed position.

One mount moves the whole owner. A post's ring and cap follow its
collider, and all material groups on a model share its moving mass.
Specify the total mass once.

| Part or owner | Surface | Spring or suspension |
| --- | --- | --- |
| Imported OBJ or binary STL in `[[models]]` | Default | Yes, with a collider |
| Wall, post or deck in `[[overrides]]` | Default | Yes, use `walls[i]`, `posts[i]` or `decks[i]` |
| Free-standing post, star post or rubber ring | Default | Yes, use `part:<id>` |
| Visual detail such as `visual:posts[0]#ring` | Follows owner | Follows owner, including when the detail specifies the mount |
| Decoration without a collider | Fixed | Requires a solid owner |
| Gate or diverter wall, flipper or other driven mechanism | Uses the mechanism's own settings | Cannot combine drives |
| Floor, spline, sensor, lamp or backbox geometry | Uses its existing mounting | No playfield spring |

| Setting | Accepted values |
| --- | --- |
| `axis` | Three finite components, at least one nonzero |
| `mass_kg` | 0.005 to 20 kg |
| `stiffness_n_m` | 0.1 to 100,000 N/m, with stiffness divided by mass ≤ 250,000 s⁻² |
| `damping_ns_m` | 0 to 500 N·s/m, with damping divided by mass ≤ 500 s⁻¹ |
| `travel_mm` | 0.1 to 250 mm on each side of equilibrium |

Across all springs the limits are 32 owners, 128 collider primitives
and 32,768 collision triangles. Each owner also needs a free dynamic
mesh slot. In the generated GLB each piece carries the same
`extras.mount_owner` and `extras.mount`. Matching owner names, layers
and definitions keep collision and rendering together.

## Rotational and multi-axis suspensions

Use `kind = "suspension"` on the same owners that accept a guided spring.
Inside a model entry, replace the entire inline mount with the following
tables for a yaw-only target. Place them after the other model properties
and before the next model or finish.

```toml
[models.mount]
kind = "suspension"
pivot_mm = [368.0, 684.0, 15.0]
mass_kg = 0.28

[[models.mount.angular]]
axis = [0.0, 0.0, 1.0]
inertia_kg_m2 = 0.0002
stiffness_nm_rad = 0.6
damping_nms_rad = 0.012
travel_deg = 12.0
```

Each angular coordinate acts like a torsion spring. Measure the pivot in
playfield coordinates, including the part's placement. Use the moving
assembly's moment of inertia about that axis. An impulse through the
pivot produces no torque. Hitting opposite ends of the tail produces
opposite turns. At 10° displacement, this spring exerts approximately
0.105 N·m of restoring torque. The moving surface changes the rebound.

Append these entries to let the same carriage slide as well. The
[installed Falcon](../tables/sky_deck/models.toml) uses the equivalent
inline form.

```toml
[[models.mount.linear]]
axis = [0.0, 1.0, 0.0]
stiffness_n_m = 360.0
damping_ns_m = 10.0
travel_mm = 8.0

[[models.mount.linear]]
axis = [1.0, 0.0, 0.0]
stiffness_n_m = 400.0
damping_ns_m = 12.0
travel_mm = 6.0
```

Define up to three linear and three angular coordinates. At least one
must be present. Directions may be oblique. Axes within each group must
be mutually perpendicular, and a translation and rotation can share an
axis. Rotations apply in list order around the installed pivot, followed
by translation in the playfield frame. Each coordinate has symmetric
stops. Check clearance throughout the stroke except at intended contacts.

Use 0.1–180° of travel per side, inertia 10⁻⁷–10 kg·m², torsional stiffness
10⁻⁵–10,000 N·m/rad and damping 0–1,000 N·m·s/rad. The stiffness/inertia
and damping/inertia limits are the same as the corresponding linear
ratios. Zero damping permits sustained oscillation. The springs have separate
rates, but the rigid part couples their angular motion. An oblique strike
can change the spin on several axes. Even without further hits, an
asymmetric part can precess as it carries angular momentum.

Use the principal axes of the complete assembly through the installed
pivot at rest. Include trim and fasteners in the moments of inertia.
To add roll to the yaw example, append a second angular entry.

```toml
[[models.mount.angular]]
axis = [1.0, 0.0, 0.0]
inertia_kg_m2 = 0.00012
stiffness_nm_rad = 0.4
damping_nms_rad = 0.007
travel_deg = 15.0
```

The remaining axis is locked, but its inertia still affects simultaneous
yaw and roll. For a measured moment of 0.00018 kg·m² about Y, add
`transverse_inertia_kg_m2 = 0.00018` directly under `[models.mount]`,
before the first angular entry. Omitting it assumes a thin plate in the
plane of the two axes, giving 0.00032 kg·m² here. With three axes,
specify the third moment in its own angular entry and omit the override.
No moment may exceed the sum of the other two. For three rotations,
keep the middle coordinate away from ±90° where two axes align and
the solver constrains a redundant coordinate.

Keep each pivot coordinate within ±10,000 mm. After normalization, the
absolute dot product between any two axes in the same group must be at
most 0.00001. Positive rotation follows the right-hand rule.

### Contacts between mounts

Give each moving part its own guided spring or suspension. Use overlapping
collision layer masks and physical meshes on both. Finish groups attached
to the same owner move together and cannot strike one another. Separate
owners can transfer motion even when the ball has already left. The solver
uses the velocities of both surfaces at the contact point, including spin.
It applies the material pair's restitution and friction. A surface
restitution override takes precedence, with the lower value winning if
both sides specify one. Closing speeds of at least 0.05 m/s can trigger
the attached impact switches.

Start clear of other parts. A stationary intersection will not assemble
itself into a valid resting configuration. Check stops and high-speed
shots using the actual meshes. This contact path covers spring-mounted
owners together in the table's suspension set. Native mechanisms such as
flippers still use their dedicated ball contact models. It does not solve
permanent stacks, spring buckling or flexible-body deformation.

Prefer simple collision meshes for moving parts. Dense intersections
and nearly tangential rotation can exhaust the sweep search and miss
a contact. Monitor `BallSolver::assembly_events_last_step()` in stress
tests. If the second value is true, the tick reached 128 assembly
impacts and additional contacts can be missed. The counter covers
resolved impacts only. It cannot detect a missed sweep.

The generator checks the motion of the entire owner, including trim.
It bounds intermediate angles between the stops and warns when a part
may cross the playfield boundary, intersect another mesh at rest or
overlap another suspension's motion. These boxes are conservative,
especially with multiple rotations. Inspect each warning in the CAD
view. The check does not certify ball clearances during motion or sweep
other driven mechanisms throughout their strokes.

## Scoring an impact

Declare a unique switch in `table.toml` on the same layer as the model.
Omit position and radius so collision supplies the event. The same
`hit_switch` field works in an override for a static collider. Reserve
a separate switch for each independently scored target. For a wireform
or guide, add `[[splines]]` to `tuning.toml` with its `id` and any of
`material`, `restitution` and `hit_switch`. For bat contact independent
of the end-of-stroke switch, add `[[flippers]]` in `tuning.toml` with
the flipper's `id` and the target's `hit_switch`.

An impact must approach the surface at 0.05 m/s or faster along the
normal. A one-tick pulse lets the rules count fresh impacts without
scoring sustained contact every millisecond. Simultaneous or consecutive
pulses on one switch give a single closing edge.

```toml
[[switches]]
id = "falcon_hit"
number = 29
kind = "target"
layer = 0
```

In [rules.lua](../tables/sky_deck/rules.lua), the switch handler ignores
opening edges and inactive games. A closure adds one to `falcon_hits` and
awards 500 plus 10,000 only when `falcon_hits == 3`. A mode can start in that
same branch by setting a flag and a timeout in simulation ticks. Reset
the counter on the chosen boundary, such as a new game. Save and restore
it with the other rule state for hot reload.

## Leveling and tilt

Use the [cabinet preset](../crates/pin_core/data/cabinet_presets.toml)
that fits the playfield. To raise the rear of a modern standard cabinet
6 mm evenly, add these entries to `cabinet.toml`.

```toml
[legs.rear_left.leveler]
extension = 6.0

[legs.rear_right.leveler]
extension = 6.0
```

Each leveler adds its extension to leg length. One full turn changes the
extension by the thread pitch in mm. Raising both rear feet increases
the downhill pull toward the flippers. Raising both right feet adds
leftward pull. Omit `meta.pitch_deg` in `table.toml` or match the resulting
pitch. To target 7° pitch and 0.1° roll using 1.25 mm per turn, generate
a new cabinet file and inspect the turn adjustments before replacing
the original.

```sh
cargo run -p pin_tablegen --example levelers -- tables/sky_deck/cabinet.toml 7.0 0.1 1.25 > target/leveled.toml
```

Add this section to `tuning.toml` to adjust the tilt bob. Each setting
is optional. Values shown are the shipped defaults in SI units.

```toml
[tilt_bob]
length = 0.12
gap = 0.012
damping = 0.5
restitution = 0.3
```

A smaller radial gap makes the tilt switch easier to close. A longer
pendulum swings more slowly. Higher damping settles it sooner between
nudges. Restitution sets the bounce off the ring. Length must be
0.03–0.5 m, gap 0.0001–0.05 m and less than length, damping 0–20 per
second and restitution 0–1. Test with an idle cabinet, one nudge and
repeated nudges. The switch reports contact. The game's rules decide
whether to warn, end a ball or apply another penalty.

## Checking a design

Run the geometry validator on the generated folder. Then load it in the
simulator to check the tuning schema, switch ownership, collision layers
and rule initialization. The headless run uses the same physics loader
as the windowed application.

```sh
cargo run -p pin_tablegen -- validate target/sky_deck
cargo run -p pin_app -- --headless-ticks 1000 --table target/sky_deck
cargo test -p pin_physics --test assembly_contacts --test assembly_timeline --test gyroscopic_motion
cargo test -p pin_sim --test assembly_contacts --test contact_surfaces --test tilt_tuning --test sky_deck_suspension
```

Use a fresh output directory if removing `tuning.toml`. Its size limit
is 64 KiB. The build stages the file together with the generated geometry
and rejects a stale settings file in the destination. `pin_tablegen build`
also rejects a `cabinet.toml` or `display/*.toml` scene in the destination
that the source folder no longer has. A rejected or failed build leaves the
previous bundle unchanged.

For a new target, repeat a straight shot with a miss and an off-centre
shot on each side. Disable powered kicks while measuring passive rebound.
At normal incidence, compare outgoing and incoming speeds along the
surface normal. At speeds above the solver's low-speed contact regime
their ratio should match the selected restitution on a fixed face. On
an oblique shot, check spin as well as speed. Friction can transfer energy
between translation and rotation. A moving or powered surface can do work
on the ball.

Use the [Sky Deck test](../crates/pin_sim/tests/sky_deck_suspension.rs) as a
template for repeatable shots. Set each ball's initial centre and velocity
in metres and metres per second, advance a known number of 1 ms ticks, and
check its velocity, switch count and score. Also check ball paths under
ramps, at seams between material groups and near the tips of moving parts.
Analytic checks and repeatability establish solver behavior. For a physical
build, compare the chosen coefficients with measured rebound, roll and
tilt thresholds on that hardware.
