# Choosing and tuning pinball parts

A good first check is to use two copies of a device on the same table. Change one value on the left device, feed both sides at matched speeds and compare the motion, switch edges and scores. Repeat with small changes in the arrival angle and with the coil disabled. Check the ball on the next shot, too. An accurate kicker that feeds an outlane can still make the game feel wrong.

The references below are hardware examples. The page numbers refer to the linked PDFs. Part numbers identify examples of real assemblies. A winding number alone cannot tell you how fast a ball leaves the assembly. The examples use SI units for physical coefficients, millimetres for table geometry and degrees for table angles unless the field specifies another unit.

## Which input changes what?

- Use `table.toml` for simulation, switches, actuators, part styles and instances. The rules program controls driver timing and awards. See [the authoring guide](AUTHORING.md) for complete button, pop, sling, flipper, lift and motor examples.
- Use `layout.toml` when generating the playfield, or supply equivalent collider geometry in the mesh. After changing a source kit, regenerate the bundle. Check collision geometry independently of visible trim.
- A `[[part_styles]]` entry supplies shared dimensions and finishes. Choose a style in `[[parts]]`, bind it to an element, or place it using `position` and `rotation_deg`. Use `overrides` for one instance. Bound layout dimensions take precedence. See [the style catalog](../crates/pin_core/data/part_styles.toml) for the built-in styles; the fields each kind accepts are listed below.
- `[[materials]]` controls finish, including roughness, emission and the physical material assignment. `[[material_pairs]]` controls impact and sliding for that pair on the table. A painted surface can share its contact properties with an unpainted one.

### Part kinds and style fields

Lengths are in mm and angles in degrees.

- Part kinds (`kind`) and the style fields each accepts. Ball-touchable kinds (their material needs a `physical`): `post` (`shape`, `diameter`, `height`, `material`, `trim_material`, `color`), `star_post` (`diameter`, `height`, `star_points`, `material`, `color`), `rubber_ring` (`ring_size`, `inner_diameter`, `section`, `material`), `pop_bumper` (`diameter`, `height`, `material`, `trim_material`, `color`), `slingshot` (`length`, `height`, `thickness`, `material`, `trim_material`, `color`), `flipper_bat` (`height`, `material`, `color`; the bat outline is the flipper's `shape`), `flipper_rubber` (`section`, `material`, `color`), `drop_target`, `spinner`, `gate`, `plastic_ramp` (each `width`, `height`, `thickness`, `material`, `color`), `standup_target` (`shape`, `width`, `height`, `thickness`, `material`, `color`), `lane_guide` (`width`, `height`, `thickness`, `material`, `color`), `wall` (`height`, `thickness`, `material`, `color`), `wireform` (`tube_radius`, `tube_sides`, `material`, `color`), `deck` (`thickness`, `material`, `color`). Visual-only kinds: `plastic` (`shape`, `outline`, `width`, `length`, `thickness`, `material`, `color`), `gi_bulb` and `flasher_dome` (`diameter`, `height`, `material`, `color`), `insert` (`shape`, `size`, `lift`, `material`, `color`), `decoration` (`shape`, `outline`, `star_points`, `size`, `diameter`, `width`, `length`, `height`, `thickness`, `material`, `trim_material`, `color`). A field a kind does not accept is an error naming the part (or style) and the field.
- Style fields. `shape`: `round`, `rectangle`, `polygon` (needs `outline`, at least 3 points), `capsule`, `star` (needs `star_points`, for every kind: of the kinds that accept `shape` only `decoration` also accepts `star_points`, so `star` is an error on the others; a `star_post` is a star by kind), `dome`, `arrow`, `triangle`. Dimensions `size`, `diameter`, `width`, `length`, `height` (above the part's base; unset on a `post`, `wall` or `lane_guide`, stand-alone, bound or a `layout.toml` element, means the playfield's `wall_height` when the parts are resolved with the layout), `thickness`, `inner_diameter`, `section` (rubber cross-section), `tube_radius`: 0.1 to 1000 mm. `lift` (above the surface): 0 to 1000 mm. `star_points`: 3 to 24. `tube_sides`: 3 to 64. `outline`: part-local `[x, y]` points, at most 1024, each coordinate within ±5000 mm. `ring_size`: a named ring size; it supplies `inner_diameter` and `section` unless they are given. `material` (the one the ball touches) and `trim_material` (caps, covers, skirts): library ids. `color`: tint or decal colour.

## Cabinet and ball contacts

Append these sections to an existing table, merging the keys into an existing `[physics]` section if present. These example values are deliberately different from the defaults.

```toml
[physics]
tilt_bob_length_mm = 150.0
tilt_bob_gap_mm = 9.0
tilt_bob_damping_per_s = 0.8
tilt_bob_restitution = 0.25

[[material_pairs]]
materials = ["rubber", "steel"]
friction = 0.41
restitution = 0.55
```

With the same nudge, a smaller free gap makes contact more likely. A longer bob swings more slowly. Damping removes motion between nudges. Restitution determines the bounce off the ring. The defaults are 120 mm, 12 mm, 0.5/s and 0.3. Gap and length must be positive, with gap smaller than length. Tune the warning count and switch debounce separately in game rules.

Order within a contact pair is irrelevant. Specify each pair once and include at least one ball material (`steel`, `ceramic`, `plastic` or `resin`). The other surface can also be `wood`, `rubber` or `acrylic`. All values must be finite. Friction and damping are nonnegative. Restitution ranges from 0 to 1. Omitted pairs inherit the [engine settings](../physics_defaults.toml) or the solver's fallback for an unlisted surface. A steel–rubber override also supplies the default bat restitution. An explicit flipper setting takes precedence. Use `rolling_resistance` for coast-down.

## Hardware cross-reference

| Part | Real assembly or operating detail | Author controls and calibration check |
|---|---|---|
| Cabinet, legs, playfield, glass, backbox | [Godzilla Pro][G] pp. 4–5, 39–40 specifies a 6.5° starting pitch, adjustable rear levelers and separate glass panels. | Start with a `cabinet.toml` preset. Adjust legs, mount, body, glass panel, backbox, controls and trim. Check roll and measured ball descent before tuning rubber. Use `glass.toml` and `backglass.toml` for the glass and display configuration. |
| Tilt, slam and cabinet switches | [Godzilla Pro][G] pp. 6, 14–15 separates plumb bob, slam input and flipper leaf switches. | Set bob geometry above. Bind cabinet inputs separately. Test no idle closures and a repeatable threshold in both axes. |
| Lockdown button, illumination and cards | [Godzilla Pro][G] pp. 15, 18, 45 shows an independent button switch, RGB channels and bottom arch. | Use `action.toml` for cap color and optional LED lamp, intensity and tint. Test a press with the lamp both on and off. Supply separate instructions and pricing art on the apron. |
| Ball profiles, trough, dispenser | [Godzilla Pro][G] pp. 8, 42 lists a 1-1/16 inch ball (26.99 mm) and a 27-1500 trough coil. [Twilight Zone][Z] pp. 28, 118–119 documents the dispenser cam and proximity sensors. | Select `balls.profiles` and restrictions. Set `dispensers` contents, exit position and velocity. Check clearance for the largest ball and conductivity for the ceramic one. |
| Flipper bat, rubber, coil, EOS | [Godzilla Pro][G] pp. 12, 14, 43 lists different left and right windings, 22-1080 and 22-900. [Iron Maiden Pro][I] pp. 34, 41 lists small and standard rubbers. | Per bat choose shape, pivot, sweep, inertia, power, hold and return torque, stop restitution, rubber restitution and damping, EOS fraction and staging. Set rise and fall times under `[physics]`. Check both stroke time and rebound off a held bat. |
| Pop bumper, slingshot | [Taxi][T] p. 32, [Deadpool Pro][D] p. 12 and [Godzilla Pro][G] p. 12 show several combinations of coils. | Adjust effective ring speed and reach or slider force, mass, stroke and return spring. See [the measured comparison](AUTHORING.md#tuning-slingshots-and-bumpers-independently). Verify one activation per stroke. |
| Kickback | [The Getaway][K] p. 2 lists a high-power AE-23-800. Its game adjustment on p. 48 controls availability. | Use a `kickback` with its own `force_n`, `stroke`, `mass_g`, `spring_k_n_m`, size and angle. Check an active save and an unlit drain. |
| Shooter and autoplunger | [Godzilla Pro][G] p. 41 separates the spring shooter and auto launch. | A `plunger` uses mass, spring rate, stroke, dimensions and `auto_pull`. Check a partial skill plunge and full launch. A sling force setting has no effect here. |
| Drop and standup targets | [Iron Maiden Pro][I] p. 45 shows a three-drop bank and opto board. [Godzilla Pro][G] p. 15 lists leaf target switches. | Set length, thickness, height and angle. On drops set `threshold_speed_m_s` and reset `kick_speed_m_s`. A standup stays in place and reports contact. A bare target switch has no face. |
| Spinner | [Godzilla Pro][G] pp. 14–15, 51 identifies wide and narrow spinner assemblies and microswitches. | Set flap radius, width via `length`, pivot height, thickness, inertia, viscous damping and bearing friction. Check half-turn pulses and coast to rest in both directions. |
| Gate, diverter | [Deadpool Pro][D] p. 46 shows powered and one-way gates. [Iron Maiden Pro][I] p. 23 lists motorized routing. | Bind the appropriate colliders to the device and drive state from rules. Check both paths with an approaching ball. The gate and diverter use switched collision geometry. They do not simulate gearbox backlash. |
| Scoop and vertical up-kicker | [Godzilla Pro][G] p. 45 uses a 26-1200 coil. [The Munsters][M] p. 53 shows a miniature lift and ramp. | Set capture radius, eject and kick speeds, exit layer, offset and `scatter_scale`. Check the entire path and lip clearance, including the extremes of scatter. |
| Captive ball and magnet | [Godzilla Pro][G] pp. 12, 46 documents the Newton magnet assembly and 22-650 winding. | A `newton_ball` has a standard steel captive ball with authored position, path length (greater than 0, at most 5000 mm) and angle. Set magnet position, `k_coil`, `d_min`, range and `tau_ms` independently. Compare capture and release with different profiles. |
| Disc and indexed target | [TMNT Pro][N] pp. 47–48 lists a 24 V, 400 rpm gearhead motor. [Batman][B] pp. 16, 45, 49 shows optical positions and a Geneva drive. | In `motors.toml` set signed plate rpm, radius and spin-up time. For the four-face target set angle, width, height, step time and switches. Motor nameplate rpm and plate rpm can differ. Check coast-down and switch ordering. |
| Leaf, rollover, opto, eddy and trough sensors | [Godzilla Pro][G] pp. 14–15 and [Twilight Zone][Z] pp. 146–147 illustrate mechanical and proximity sensing. | Select a switch kind, layer and position/radius or mesh zone. Check both edges. An eddy switch responds only to conducting profiles. Reserve EOS, ring and spinner events for their mechanisms. |
| Posts, star posts, rubber rings | [Godzilla Pro][G] pp. 36, 47–48 lists grooved jewel posts, clear mini posts and several 50-durometer ring sizes. | Set post position, radius and rubber flag in the layout. Use `post`, `star_post` or `rubber_ring` styles for the hardware. Match ring size and section to actual clearance. Durometer alone does not determine bounce. |
| Walls, lane guides and returns | [Godzilla Pro][G] pp. 51–53 shows eight ball guide assemblies, including a lighted inlane. | Draw wall points and choose surface material. Use `guide` splines for curved returns. Set lane points and width. Check the exit from the slowest orbit and the fastest legal plunge. |
| Wireforms and plastic ramps | [Iron Maiden Pro][I] p. 35 lists wireforms 515-1890-00 and 515-1891-00. [The Munsters][M] p. 53 shows a separate molded miniature ramp. | Tune spline points, gauge, roll, layer and ramp entry width. Use `wireform` tube radius and sides for rendering. Check ball support along both rails, transitions and underside clearance. |
| Decks, windows, crossovers | [Black Knight][S] pp. 52–55 shows an upper bat and mini playfield. [The Munsters][M] pp. 37, 53, 56 shows lower switches, lift and ramp. | Specify the deck layer, height, slope, outline, material and window. Keep flippers and sensors on the same layer. Set layer transition zones and check both directions. |
| Plastics, ornaments and toys | [Godzilla Pro][G] pp. 46–50 lists protective plastics and building assemblies separately. | Use `plastic` for covers and `decoration` for ornaments. Set style, shape, placement, tint and trim. Author a collider for a solid obstacle. Check moving parts through their full sweep. |
| GI bulbs, insert lenses, flasher domes | [Godzilla Pro][G] pp. 18–21, 55 separates white and RGB features, general illumination and 5 V multi-LED flashers. | Bind lamp colors, LED or incandescent response and placement. Choose `gi_bulb`, `insert` or `flasher_dome` dimensions. Set insert size, shape and position in the layout. Check legibility lit and dark. |
| Knocker, shaker, score display, speaker and effects | [Godzilla Pro][G] pp. 6, 12, 39 lists knocker volume, a separately driven shaker and backbox equipment. | Control the timing in rules. Use sound and scene definitions for playback, `backglass.toml` for presentation and DOF mappings for external output. Verify event timing on a replay. |

## Reading the evidence

The linked manuals describe real devices and service settings. The engine models their effect on the game. The settings above cannot be used as a parts ordering guide or an electrical simulation. For instance, the disc speed is the speed of the plate in play. The indexed target takes a time per step. Neither needs the gear ratio of an example motor. The same distinction applies to winding numbers and coil torque.

For a reproducible comparison, save the table source, launcher input, simulation seed, switch tick and velocity before and after contact. Keep the ball profile, approach and observation interval fixed while varying a coefficient. Recheck the full game after changing the part. Use [the bumper data](bumper-observations.tsv) and [the sling data](sling-observations.tsv) as examples of how to record perspective and timing uncertainty.

[G]: https://wp.sternpinball.com/wp-content/uploads/2022/05/Godzilla_Pro_web.pdf
[I]: https://wp.sternpinball.com/wp-content/uploads/2019/03/IronMaiden_Pro_web.pdf
[D]: https://wp.sternpinball.com/wp-content/uploads/2018/09/Deadpool_Pro_web.pdf
[S]: https://wp.sternpinball.com/wp-content/uploads/2019/07/BlackKnight_LE_Pre_web.pdf
[M]: https://wp.sternpinball.com/wp-content/uploads/2020/02/Munsters_LE_Pre_web.pdf
[N]: https://wp.sternpinball.com/wp-content/uploads/2020/07/TMNT_Pro_web.pdf
[B]: https://wp.sternpinball.com/wp-content/uploads/2023/01/Batman_LE_Pre_web.pdf
[T]: https://www.ipdb.org/files/2505/Williams_1988_Taxi_Manual.pdf
[K]: https://www.ipdb.org/files/1000/Williams_1992_The_Getaway_High_Speed_II_English_Manual_with_OCR.pdf
[Z]: https://www.ipdb.org/files/2684/Bally_1993_Twilight_Zone_Operations_Manual_OCR_searchable.pdf
