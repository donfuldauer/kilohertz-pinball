# Checking a playfield in CAD

Build a table from [authoring sources](CUSTOM_PARTS.md), then export the **built bundle** to a new directory. Keep that directory outside the bundle so exports do not affect replay identity.

```sh
tables/sky_deck/build.sh target/sky_deck
cargo run -p pin_tablegen -- cad target/sky_deck --out target/sky_deck_cad
```

The drawing origin is the front left of the playfield. One drawing unit is **1 mm**. X runs right, Y runs upfield, Z measures height above the deck. The drawings use the local playfield frame, so changing leg extension does not change mounting dimensions.

| File | How to use it |
| --- | --- |
| `playfield.dxf` | Import the triangulated 3D faces into a CAD assembly as reference geometry. |
| `plan.dxf` | Inspect the X/Y layout from above. |
| `front.dxf` | Check X/Z heights across the table. |
| `side.dxf` | Check Y/Z heights along the table, front at left. |
| `suspensions.csv` | Check the installation pivot and individual movement limits by owner. |
| `parts.csv` | Locate each mesh by owner, node, DXF layer, finish and impact switch. Minima, maxima and sizes are axis-aligned after placement. |

For example, filter the inventory for `model:falcon`. Select the matching layers in the 3D drawing, then compare the size and position of the hull to the intended mounting location. For a rotated part, measure along its own edges to recover its local dimensions. Adjust the original model or its placement in `models.toml`, rebuild and export again. Import the generated `playfield.glb` to inspect appearance.

Layer `C0_P0001` identifies a collider on playfield layer 0 for owner 1. `V0_P0001` holds visual details for the same owner. A collider may itself be visible. Owner numbers follow scene order and can change on rebuild. Each CSV row describes one material primitive. Keep rows with the same owner together when computing the complete envelope.

For a guided spring the inventory includes one axis and the two end stops. For a suspension, use the owner to join the rows to `suspensions.csv`. Each linear or angular degree of freedom has its own row with axis, pivot, mass or inertia, spring rate, damping and travel. The assembly mass is repeated for reference. Do not sum it across rows.

For two angular axes, `transverse_inertia_kg_m2` on both angular rows gives the effective moment about the locked perpendicular axis. Check it against the mass properties of the assembled part about the installed pivot. If omitted from the source, it is the sum of the two specified moments (thin plate). Other configurations leave this column blank. See [suspensions and contact](CUSTOM_PARTS.md#rotational-and-multi-axis-suspensions) for axis conventions and limits.

The Falcon has two linear guides and a torsion spring. At rest the tail extends 30 mm either side of the centreline. As the target turns, the corners sweep past the original tail line. Compare the `swept_min` and `swept_max` columns with nearby equipment. The bounds enclose intermediate rotations as well as both limits. They can overestimate the clearance needed, especially with several rotation axes. Inspect close calls in the assembly. The inventory labels other mechanisms separately. Use their mechanism settings to check powered travel.

These views show the playfield GLB at rest. They include triangle edges, hidden lines and overlapping surfaces. Runtime-only shapes, moving poses, the cabinet and separate backbox scene are outside this export. Use the simulation to verify ball travel and moving clearances. The DXF meshes are reference geometry and need engineering checks before fabrication. The exporter limits a scene to 500,000 triangles and refuses an existing output directory. A failed export removes the directory it created, so the same command can be run again.
