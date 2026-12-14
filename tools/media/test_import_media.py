"""REQ-MEDIA-001 SDK smoke tests. All source imagery and audio are synthetic fixtures."""

import io
from pathlib import Path
import shutil
import struct
import subprocess
import tempfile
import tomllib
import unittest
import wave

import import_media as sdk


class Export(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.directory = Path(tmp.name)
        self.out = self.directory / "my table"
        self.display = self.out / "bundle/display"
        self.args = ["--name", "bell", "--out", str(self.out)]

    def export(self, *args):
        sdk.main(self.args + list(args))
        return tomllib.loads((self.display / "bell.toml").read_text())

    def test_chime_and_switch_hooks(self):
        scene = self.export("--chime-hz", "440", "--hardware", "em", "--event", "switch:score01",
                            "--delay-ms", "20", "--fade-ms", "5", "--priority", "4", "--no-interrupt")
        self.assertEqual(scene["duration_ms"], 1520)
        self.assertEqual(scene["audio"], [dict(track=0, action="play", chime_hz=440, fade_ms=5,
                                              gain=0.7, priority=4, interrupt=False, start_ms=20)])
        text = (self.out / "triggers.txt").read_text()
        self.assertIn('closed and id == pinball.sw["score01"]', text)
        self.assertIn('pin::sw("score01") == Some(sw)', text)
        self.assertIn('pin::Kind::Scene, "scene_bell"', text)
        self.assertIn('pinball.show_scene(pinball.scene.scene_bell)', text)
        with self.assertRaisesRegex(ValueError, "exists"):
            self.export("--stop")

    def test_timer_stop(self):
        scene = self.export("--stop", "--track", "4", "--fade-ms", "100", "--event", "timer:400")
        self.assertEqual(scene["audio"], [dict(action="stop", track=4, start_ms=0, fade_ms=100)])
        text = (self.out / "triggers.txt").read_text()
        self.assertIn("pinball.tick() == 400", text)
        self.assertIn("pin::tick() == 400", text)

    def test_invalid_controls_leave_no_partial_bundle(self):
        for flag, value in [("--size", "1921x1"), ("--fps", "61"), ("--name", "../demo"),
                            ("--gain", "nan"), ("--priority", "256"), ("--track", "-1"),
                            ("--event", "switch:bad-name"), ("--fade-ms", "10001")]:
            with self.subTest(flag=flag), self.assertRaises(ValueError):
                self.export("--stop", flag, value)
        with self.assertRaisesRegex(ValueError, "hardware em"):
            self.export("--chime-hz", "440")
        self.assertFalse(self.out.exists())

    def test_truncated_and_oversized_frame(self):
        for frame in (b"\xff\xd8abc", b"\xff\xd8" + bytes(8 * sdk.MIB) + b"\xff\xd9"):
            with self.assertRaises(ValueError):
                list(sdk.jpeg_frames(io.BytesIO(frame)))

    def media(self, *options):
        if not all(shutil.which(program) for program in ("ffmpeg", "ffprobe")):
            self.skipTest("ffmpeg and ffprobe needed for video integration")
        path = self.directory / "clip & tone.mkv"
        subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-filter_threads", "1",
                        *options, "-threads", "1", "-c:v", "ffv1", "-c:a", "pcm_s16le", str(path)], check=True)
        return str(path)

    def test_movie_audio_clock_and_frames(self):
        path = self.media("-f", "lavfi", "-i", "testsrc2=size=320x180:rate=12:duration=1",
                          "-f", "lavfi", "-i", "sine=frequency=330:duration=0.75")
        scene = self.export(path, "--fps", "12", "--repeat", "--event", "attract", "--delay-ms", "12")
        self.assertTrue(scene["repeat"])
        self.assertEqual(scene["duration_ms"], 1012)
        self.assertEqual(scene["layers"][0]["start_ms"], scene["audio"][0]["start_ms"])
        self.assertEqual(scene["layers"][-1]["text"], "{score}")
        manifest = tomllib.loads((self.out / "table.inc.toml").read_text())
        self.assertEqual(manifest["sounds"][0]["id"], scene["audio"][0]["sound"])
        self.assertEqual(manifest["scenes"][0]["file"], "display/bell.toml")
        stream = io.BytesIO((self.display / "bell.kpv").read_bytes())
        self.assertEqual(struct.unpack("<4s5I", stream.read(24)), (b"KPV1", 320, 180, 12, 1, 12))
        frames = []
        for _ in range(12):
            length, = struct.unpack("<I", stream.read(4))
            frame = stream.read(length)
            self.assertTrue(frame.startswith(b"\xff\xd8") and frame.endswith(b"\xff\xd9"))
            frames.append(frame)
        self.assertNotEqual(frames[0], frames[-1])
        self.assertEqual(stream.read(), b"")
        with wave.open(str(self.out / "bundle/audio/bell.wav")) as wav:
            self.assertEqual(wav.getparams()[:4], (2, 2, 48000, 48000))
            self.assertTrue(any(wav.readframes(36000)))
            self.assertFalse(any(wav.readframes(12000)))

    def test_hd_silent_and_fractional_rate(self):
        path = self.media("-f", "lavfi", "-i", "testsrc2=size=160x90:duration=0.1")
        scene = self.export(path, "--size", "1280x720", "--fps", "30000/1001", "--no-score")
        self.assertNotIn("audio", scene)
        with (self.display / "bell.kpv").open("rb") as file:
            _, width, height, num, den, count = sdk.HEADER.unpack(file.read(24))
        self.assertEqual((width, height, num, den), (1280, 720, 30000, 1001))
        self.assertEqual(scene["duration_ms"], (count * 1001 + 29) // 30)

    def test_sound_only(self):
        path = self.media("-f", "lavfi", "-i", "sine=duration=0.5")
        scene = self.export(path, "--hardware", "dmd", "--bed")
        self.assertTrue(scene["audio"][0]["looped"] and scene["audio"][0]["persistent"])
        self.assertFalse((self.display / "bell.kpv").exists())
        with wave.open(str(self.out / "bundle/audio/bell.wav")) as wav:
            self.assertEqual(wav.getnchannels(), 1)

    def test_corrupt_input(self):
        if not shutil.which("ffprobe"):
            self.skipTest("ffprobe unavailable")
        path = self.directory / "broken.mp4"
        path.write_bytes(b"not a movie")
        with self.assertRaises(subprocess.CalledProcessError):
            self.export(str(path))
        self.assertFalse(self.out.exists())
