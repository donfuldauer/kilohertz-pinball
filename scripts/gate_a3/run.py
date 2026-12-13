"""Gate A3. A fresh evidence tree and fail-closed JSON verdict for each run."""
import json
import os
from pathlib import Path
import re
import struct
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
TABLES = ("greybox", "apex_circuit", "sky_deck", "feature_lab")
PNG = b"\x89PNG\r\n\x1a\n"


def require(condition, why):
    if not condition:
        raise ValueError(why)


def check_set(folder):
    expected = set()
    for name in TABLES:
        for i in range(1, 14):
            width, height = (1080, 1920) if i == 13 else (1920, 1080)
            path = folder / name / f"{1 if i == 13 else i:02}-{width}x{height}.png"
            with path.open("rb") as f:
                header = f.read(24)
                f.seek(-12, 2)
                trailer = f.read()
            require(header == PNG + struct.pack(">I4sII", 13, b"IHDR", width, height)
                    and trailer[4:8] == b"IEND", f"wrong dimensions or incomplete PNG: {path}")
            expected.add(path)
    require(set(folder.rglob("*.png")) == expected, "unexpected screenshot set")
    return len(expected)


def check_latency(folder):
    text = (folder / "summary.txt").read_text()
    require(text.rstrip().endswith("verdict: PASS"), "latency harness did not pass")
    for artifact in ("latency_trace.csv", "pin_app_stderr.log"):
        require((folder / artifact).stat().st_size > 0, f"empty {artifact}")
    match = re.search(r"\| sim ticks / dropped \| (\d+) / (\d+) \|", text)
    require(match, "missing real-time measurement")
    ticks, dropped = map(int, match.groups())
    require(ticks > 0 and dropped * 1000 <= ticks + dropped, "CI dropped more than 0.1% of ticks")


class Gate:
    def __init__(self, out):
        self.out = out
        self.status = {"gate": "A3", "verdict": "FAIL", "steps": []}
        self.save()
        self.env = dict(os.environ, PIN_A3=str(out), LP_NUM_THREADS="1",
                        PIN_FORCE_FALLBACK_ADAPTER="1", PIN_REQUIRE_GPU="1",
                        SDL_VIDEODRIVER="x11", WGPU_BACKEND="vulkan", SDL_AUDIO_DRIVER="dummy",
                        KP_WINDOWED_RUN_MS="60000", KP_WINDOWED_SEED="1", RUST_MIN_STACK="67108864",
                        XDG_DATA_HOME=str(out / "data"), KP_GREYBOX_BUNDLE=str(out / "bundles/greybox"))
        self.env.pop("KP_WINDOWED_FRAME_MS", None)
        self.env.pop("PIN_WEB_BLESS", None)

    def save(self):
        tmp = self.out / "verdict.tmp"
        tmp.write_text(json.dumps(self.status, indent=2) + "\n")
        tmp.replace(self.out / "verdict.json")

    def run(self, label, command, **env):
        log = self.out / f"{label}.log"
        print(f"== {label}", *command, flush=True)
        step = {"name": label, "log": log.name}
        self.status["steps"].append(step)
        self.save()
        start = time.monotonic()
        with log.open("wb") as output:
            result = subprocess.run(command, cwd=ROOT, stdout=output, stderr=subprocess.STDOUT,
                                    env={**self.env, **env})
        step.update(exit=result.returncode, seconds=round(time.monotonic()-start, 2))
        self.save()
        text = log.read_text(errors="replace")
        if result.returncode:
            print(text[-5000:], file=sys.stderr)
            raise ValueError(f"{label} failed, exit {result.returncode}")
        return text

    def test(self, label, package, target, *args, gpu=False, xvfb=False):
        cmd = ["cargo", "test", "--locked", "--release", "-p", package, "--test", target]
        if gpu:
            cmd.extend(["--features", "gpu-tests"])
        if xvfb:
            cmd = ["xvfb-run", "-a", "-s", "-screen 0 1920x1920x24 -noreset", *cmd]
        text = self.run(label, [*cmd, "--", "--nocapture", *args])
        require(re.search(r"test result: ok\. [1-9]\d* passed; 0 failed", text), f"{label}: no passing tests")

    def execute(self):
        self.status["commit"] = self.run("revision", ["git", "rev-parse", "HEAD"]).strip()
        config = self.out / "data/kilohertz/pinball/config.toml"
        config.parent.mkdir(parents=True)
        config.write_text('render_quality = "low"\n')
        self.run("latency", ["sh", "scripts/windowed/run.sh", str(self.out / "windowed")])
        check_latency(self.out / "windowed")
        self.test("negative-latency", "pin_app", "windowed",
                  "req_lat_001_check_b_raw_count_three_fails_even_with_in_flight_frame_in_window")

        for table in TABLES:
            bundle = str(self.out / "bundles" / table)
            if table != "greybox":
                self.run("build-"+table, ["bash", f"tables/{table}/build.sh", bundle])
            # The validator runs the visual/collider comparison and the pass-through rule.
            self.run("validate-"+table, ["cargo", "run", "--locked", "-p", "pin_tablegen", "--", "validate", bundle])
        self.test("negative-collider", "pin_tablegen", "parts_kit_validator",
                  "req_vis_001_undrawn_collider_is_rejected_naming_the_part")
        for target in ("feel_cradle_shot", "feel_regress"):
            self.test(target, "pin_physics", target)
        self.test("framing", "pin_app", "camera_spec_framing")
        self.test("negative-camera", "pin_app", "screenshots", "cropped_backbox_rejected", gpu=True)
        self.test("capture", "pin_app", "screenshots", "--ignored", "--exact", "appendix_f4", gpu=True, xvfb=True)
        self.status["images"] = check_set(self.out / "screenshots")

        soak = self.out / "a2"
        self.run("soak", ["bash", "scripts/gate_a2.sh"], OUT=str(soak), TABLES=" ".join(TABLES[1:]),
                 DRY="0", GAMES="1000", REPLAYS="20", READINESS="1", SEED="1", PATTERN_TICKS="60000")
        require((soak / "gate_a2_verdict.txt").read_text().splitlines()[-1] == "GATE A2: PASS",
                "no complete Gate A2 verdict")
        require(self.run("final-revision", ["git", "rev-parse", "HEAD"]).strip() == self.status["commit"],
                "revision changed during gate")
        self.status["verdict"] = "PASS"


def main():
    # The evidence path is fixed, never supplied by a caller. Keep old
    # outputs out of this run, even if a build fails before any capture.
    parent = ROOT / "target"
    parent.mkdir(exist_ok=True)
    out = parent / "gate_a3"
    if out.exists() or out.is_symlink():
        if out.is_symlink() or not (out / "verdict.json").is_file():
            raise SystemExit(f"refusing to replace unrelated path {out}")
        with tempfile.TemporaryDirectory(dir=parent) as tmp:
            out.rename(Path(tmp) / "previous")
    out.mkdir()
    gate = Gate(out)
    try:
        gate.execute()
    except (OSError, ValueError, IndexError) as exc:
        gate.status["error"] = str(exc)
        print(f"Gate A3: {exc}", file=sys.stderr)
    finally:
        gate.save()
    print("GATE A3:", gate.status["verdict"])
    return int(gate.status["verdict"] != "PASS")


if __name__ == "__main__":
    sys.exit(main())
