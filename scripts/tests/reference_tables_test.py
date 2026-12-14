"""Check physical wiring and media in shipped source tables before packaging.

Run with Python 3.11+ via python3 -I scripts/tests/reference_tables_test.py.
Gameplay, contact and display timing are exercised by the simulation and player suites.
"""

import math
from pathlib import Path
import tomllib
import unittest


TABLES = Path(__file__).resolve().parents[2] / "tables"
ERAS = {
    "penny_fair": ("em", "tally"),
    "bell_garden": ("em", "reels"),
    "solar_relay": ("dmd", "seven_segment"),
    "night_post": ("dmd", "alphanumeric"),
}


def read(path):
    with path.open("rb") as stream:
        return tomllib.load(stream)


def by_id(items):
    return {item["id"]: item for item in items}


class Generations(unittest.TestCase):
    """REQ-TBL-004 and REQ-MEDIA-001. Check the actual scene and geometry references."""

    def test_display_and_cue_bindings(self):
        for game, (hardware, device) in ERAS.items():
            root = TABLES / "generations" / game
            manifest = read(root / "table.toml")
            sounds = by_id(manifest["sounds"])
            scenes = by_id(manifest["scenes"])
            for stage in ("attract", "score", "award", "game_over"):
                with self.subTest(game=game, stage=stage):
                    scene = read(root / scenes[f"scene_{stage}"]["file"])
                    self.assertEqual(scene["hardware"], hardware)
                    displays = [layer for layer in scene["layers"] if layer["kind"] == device]
                    self.assertTrue(displays)
                    if device == "alphanumeric" and stage != "attract":
                        self.assertTrue(any("{score}" in layer["text"] for layer in displays))
                    for cue in scene.get("audio", []):
                        if "sound" in cue:
                            self.assertIn(cue["sound"], sounds)
                    if stage == "award":
                        self.assertTrue(any("sound" in c for c in scene["audio"]))
                        if game == "bell_garden":
                            notes = {c["chime_hz"] for c in scene["audio"] if "chime_hz" in c}
                            self.assertGreater(len(notes), 1)

    def test_real_controls_and_distinct_shots(self):
        shots = set()
        lengths = {}
        for game in ERAS:
            with self.subTest(game=game):
                root = TABLES / "generations" / game
                geo = read(root / "geometry.toml")
                switches = by_id(geo["switches"])
                coils = by_id(geo["coils"])
                plungers = [m for m in geo["mechs"] if m["kind"] == "plunger"]
                self.assertEqual(len(plungers), 1)
                self.assertIn(plungers[0]["coil"], coils)
                self.assertIn(plungers[0]["switch"], switches)
                objectives = [s for name, s in switches.items() if name.startswith("score")]
                self.assertGreaterEqual(len(objectives), 3)
                # Rollover switches have a position. Ring and target closures
                # are instead attached to the physical mechanism.
                drivers = {m["switch"]: m for m in geo["mechs"] if "switch" in m}
                positions = frozenset(
                    tuple(drivers.get(s["id"], s)["position"]) for s in objectives
                )
                self.assertEqual(len(positions), len(objectives))
                self.assertNotIn(positions, shots)
                shots.add(positions)
                bats = geo.get("flippers", [])
                if game == "penny_fair":
                    self.assertFalse(bats)
                    self.assertGreater(len(read(root / "layout.toml")["posts"]), len(objectives))
                    continue
                inputs = {bat["staging"]["input"] for bat in bats}
                self.assertEqual(inputs, {"left_flipper", "right_flipper"})
                for bat in bats:
                    self.assertIn(bat["coil"], coils)
                    self.assertEqual(switches[bat["eos_switch"]]["kind"], "eos")
                lengths[game] = [bat["shape"]["length"] for bat in bats]
                if game in ("bell_garden", "solar_relay"):
                    kind = "bumper" if game == "bell_garden" else "drop_target"
                    bank = [m for m in geo["mechs"] if m["kind"] == kind]
                    self.assertEqual({m["switch"] for m in bank}, {s["id"] for s in objectives})
                    for mech in bank:
                        self.assertIn(mech["coil"], coils)
        self.assertLess(max(lengths["bell_garden"]), min(lengths["solar_relay"]))


class Powerball(unittest.TestCase):
    """REQ-TBL-005. Verify that both detector types see the same physical lane."""

    def test_apex_detector_and_lock(self):
        table = read(TABLES / "apex_circuit" / "table.toml")
        profiles = {"standard_steel", "ceramic_powerball"}
        self.assertTrue(profiles.issubset(table["balls"]["profiles"]))
        self.assertTrue(profiles.issubset(by_id(table["dispensers"])["feed"]["contents"]))
        switches = by_id(table["switches"])
        opto, eddy = switches["magnet_opto"], switches["magnet_eddy"]
        self.assertEqual((opto["kind"], eddy["kind"]), ("opto", "eddy"))
        self.assertNotEqual(opto["number"], eddy["number"])
        for key in ("position", "layer", "radius"):
            self.assertEqual(opto[key], eddy[key])
        scoop = by_id(table["mechs"])["lock_scoop"]
        lane = switches["lock_lane"]
        self.assertEqual(lane["layer"], scoop["layer"])
        self.assertLess(math.dist(lane["position"], scoop["position"]), lane["radius"])
        magnet = by_id(table["magnets"])["apex_magnet"]
        self.assertLess(math.dist(magnet["position"], scoop["position"]), magnet["range"])
        self.assertEqual(switches[scoop["switch"]]["kind"], "leaf")
        self.assertEqual(by_id(table["coils"])[scoop["coil"]]["kind"], "vuk")
        self.assertGreater(scoop["eject_speed_m_s"], 0)


if __name__ == "__main__":
    unittest.main()
