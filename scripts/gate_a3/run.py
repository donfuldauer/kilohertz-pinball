"""Gate A3. A fresh evidence tree and fail-closed JSON verdict for each run."""
import json
import os
from pathlib import Path
import re
import runpy
import shutil
import struct
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[2]
# Share the release manifest and builder paths, including tables/generations.
# The runner uses Python isolated mode, so load only this explicit repo path.
_release = runpy.run_path(str(ROOT / "scripts/package.py"))
TABLES = _release["TABLES"]
table_builder = _release["table_builder"]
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


# A2 always distinguishes an incomplete table set from a passing gate.
# Each matrix row must be incomplete solely because of the other tables the
# A2 verdict requires. Reassemble the original reports and run the unmodified
# A2 verdict over all of them. Neither a partial job nor its local verdict can
# mark A3 as passed. A2 qualifies the long-play tables independently of the
# F.4 roster; Deep Current is soaked and judged with them, beyond the three
# tables the A2 verdict requires.
SOAK_TABLES = ("apex_circuit", "deep_current", "feature_lab", "sky_deck")
A2_REQUIRED = runpy.run_path(str(ROOT / "scripts/gate_a2_verdict.py"))["REQUIRED_TABLES"]
FULL = dict(DRY="0", GAMES="1000", REPLAYS="20", READINESS="1", SEED="1", PATTERN_TICKS="60000")


def soak_parameters(tables):
    # gate_a2.sh records the capability detected in pin_sim after build.
    # A3 requires actual recorded games, including in the assembled run.
    settings = {key.lower(): value for key, value in FULL.items()}
    settings.update(tables=tables, threads="3", replay_threads="1", record_games="1")
    return settings


def verify_partial(path, table, revision):
    missing = ", ".join(t for t in A2_REQUIRED if t != table)
    verdict = (path / "gate_a2_verdict.txt").read_text().splitlines()
    require(verdict and verdict[-1] == "GATE A2 INCOMPLETE: tables not run: " + missing
            and not any(line.startswith("FAIL\t") for line in verdict), f"{table}: soak failed")
    verify_identity(path, table, revision)


def verify_identity(path, table, revision):
    require((path / "revision").read_text().strip() == revision, f"{table}: wrong revision")
    expected = soak_parameters(table)
    rows = (path / "gate_a2_run.txt").read_text().splitlines()
    actual = dict(row.split("=", 1) for row in rows)
    require(len(rows) == len(expected) and actual == expected, f"{table}: wrong soak parameters")


def show_soak_reports(path):
    """Surface raw evidence even if a failed readiness job prevents collection."""
    print("Raw soak reports only. The combined A2 verdict is still required.", flush=True)
    for skill in ("novice", "standard", "expert"):
        label = f"[{path.name} {skill}]"
        try:
            report = json.loads((path / f"soak_{skill}" / "soak_report.json").read_text())
            print(label, "summary", json.dumps(report["summary"])[:1500])
            print(label, "distributions", json.dumps(report["distributions"])[:1500])
            if "continuations" in report:
                print(label, "continuations", json.dumps(report["continuations"])[:1500])
            # A repeated event must not obscure a rarer failure kind.
            counts = {}
            for finding in report["findings"]:
                kind = finding["kind"]
                counts[kind] = counts.get(kind, 0) + 1
                if counts[kind] <= 5:
                    print(label, "finding", json.dumps(finding)[:1200])
            for kind, count in counts.items():
                if count > 5:
                    print(label, f"{count - 5} more {kind!r} findings in artifact")
        except (OSError, ValueError, KeyError, TypeError) as exc:
            # Evidence validation and the exit status still belong to A2.
            print(label, f"raw report unavailable: {exc}")
    sys.stdout.flush()


def shard(table):
    require(table in SOAK_TABLES, "unknown A2 table")
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    out = ROOT / "target" / "gate_a3_partial"
    out.mkdir(parents=True)
    env = dict(os.environ, **FULL, OUT=str(out), TABLES=table, THREADS="3")
    sky = table == "sky_deck"
    args = ["--a3-sky-soak"] if sky else []
    child = subprocess.run(["bash", "scripts/gate_a2.sh", *args], cwd=ROOT, env=env)
    if sky:
        show_soak_reports(out / table)
    require(child.returncode == (3 if sky else 1), "expected an incomplete A2 run")
    (out / "revision").write_text(revision + "\n")
    if sky:
        # The normal partial verdict runs after the readiness rows arrive.
        verify_identity(out, table, revision)
    else:
        verify_partial(out, table, revision)
    print(f"Collected {table}. The combined A2 verdict is still required.")


def check_readiness(path):
    rows = (path / "readiness.tsv").read_text().splitlines()
    keys = ("r6c", "c6a", "c6c_recorded", "c6c_sampled")
    actual = [row.split("\t", 2)[:2] for row in rows]
    failures = []
    # The readiness subprocess exits successfully once it has collected
    # evidence. Its stdout goes to a file, so surface failed test output
    # here, even when the full artifact is too large to download.
    for key in keys:
        entries = [entry for entry in actual if entry[0] == key]
        try:
            log = (path / "logs" / f"readiness_{key}.log").read_text(errors="replace")
            passed = "test result: ok. 1 passed; 0 failed" in log
        except OSError as exc:
            log, passed = str(exc), False
        if not entries:
            status = "missing"
        elif len(entries) > 1:
            status = "duplicate"
        elif entries[0] != [key, "PASS"]:
            status = entries[0][1][:80] if len(entries[0]) == 2 else "invalid"
        elif not passed:
            status = "missing test result"
        else:
            continue
        failures.append(f"{key}: {status}")
        for line in log[-8192:].splitlines()[-25:]:
            print(f"[readiness {key}] {line}", file=sys.stderr)
    require(not failures, "readiness check failed: " + "; ".join(failures))
    require(actual == [[k, "PASS"] for k in keys],
            f"unexpected readiness rows or order: expected {keys}, got {actual!r}"[:512])


def complete_sky(path, readiness, revision):
    verify_identity(path, "sky_deck", revision)
    check_readiness(readiness)
    shutil.copyfile(readiness / "readiness.tsv", path / "readiness.tsv")
    child = subprocess.run(["bash", "scripts/gate_a2.sh", "--verdict-only", str(path)], cwd=ROOT)
    require(child.returncode == 1, "expected incomplete Sky Deck verdict")
    verify_partial(path, "sky_deck", revision)


def collect(folder, out, revision):
    out.mkdir()
    for table in SOAK_TABLES:
        path = folder / ("gate-a3-soak-" + table)
        verify_partial(path, table, revision)
        shutil.copytree(path / table, out / table)
        if table == "sky_deck":
            shutil.copyfile(path / "readiness.tsv", out / "readiness.tsv")
    settings = soak_parameters(" ".join(SOAK_TABLES))
    (out / "gate_a2_run.txt").write_text("".join(f"{k}={v}\n" for k, v in settings.items()))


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

    def capture(self):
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
                self.run("build-"+table, ["bash", str(table_builder(table)), bundle])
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

    def readiness(self):
        ready = self.out / "readiness"
        self.run("readiness", ["bash", "scripts/gate_a2.sh", "--a3-readiness"],
                 OUT=str(ready), TABLES="sky_deck", THREADS="3", SDL_VIDEODRIVER="dummy", **FULL)
        check_readiness(ready)
        require(self.run("capture-revision", ["git", "rev-parse", "HEAD"]).strip() == self.status["commit"],
                "revision changed during capture")
        # This marker is only written after all child commands and checks.
        (self.out / "capture.json").write_text(json.dumps(self.status, indent=2) + "\n")

    def resume(self, revision):
        status = json.loads((self.out / "capture.json").read_text())
        require(status["gate"] == "A3" and status["commit"] == revision and "error" not in status,
                "wrong revision or failed capture")
        require(status["images"] == check_set(self.out / "screenshots"), "wrong capture count")
        check_latency(self.out / "windowed")
        check_readiness(self.out / "readiness")
        names = ["revision", "latency", "negative-latency"]
        for table in TABLES:
            if table != "greybox":
                names.append("build-" + table)
            names.append("validate-" + table)
        names.extend(["negative-collider", "feel_cradle_shot", "feel_regress", "framing",
                      "negative-camera", "capture", "readiness", "capture-revision"])
        require([step["name"] for step in status["steps"]] == names
                and all(step["exit"] == 0 for step in status["steps"]), "incomplete play evidence")
        self.status["steps"] = status["steps"]
        self.status.update(commit=revision, images=status["images"])
        self.save()

    def finish(self, from_matrix):
        soak = self.out / "a2"
        if from_matrix:
            folder = ROOT / "target/gate_a3_shards"
            complete_sky(folder / "gate-a3-soak-sky_deck", self.out / "readiness", self.status["commit"])
            collect(folder, soak, self.status["commit"])
            self.run("soak", ["bash", "scripts/gate_a2.sh", "--verdict-only", str(soak)])
        else:
            self.run("soak", ["bash", "scripts/gate_a2.sh"], OUT=str(soak),
                     TABLES=" ".join(SOAK_TABLES), **FULL)
        require((soak / "gate_a2_verdict.txt").read_text().splitlines()[-1] == "GATE A2: PASS",
                "no complete Gate A2 verdict")
        require(self.run("final-revision", ["git", "rev-parse", "HEAD"]).strip() == self.status["commit"],
                "revision changed during gate")
        self.status["verdict"] = "PASS"


def main():
    if len(sys.argv) == 3 and sys.argv[1] == "--soak-table":
        shard(sys.argv[2])
        return 0
    capture_only = sys.argv[1:] == ["--capture"]
    from_matrix = sys.argv[1:] == ["--from-matrix"]
    if sys.argv[1:] and not (capture_only or from_matrix):
        raise SystemExit("usage: scripts/gate_a3.sh [--from-matrix]")
    # The evidence path is fixed, never supplied by a caller. Keep old
    # outputs out of this run, even if a build fails before any capture.
    parent = ROOT / "target"
    parent.mkdir(exist_ok=True)
    out = parent / "gate_a3"
    if from_matrix:
        # Only operate on the independent, same-run presentation artifact.
        require(not out.is_symlink() and (out / "capture.json").is_file(), "no completed capture")
    elif out.exists() or out.is_symlink():
        if out.is_symlink() or not (out / "verdict.json").is_file():
            raise SystemExit(f"refusing to replace unrelated path {out}")
        with tempfile.TemporaryDirectory(dir=parent) as tmp:
            out.rename(Path(tmp) / "previous")
    out.mkdir(exist_ok=from_matrix)
    gate = Gate(out)
    try:
        if from_matrix:
            revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
            gate.resume(revision)
        else:
            gate.capture()
        if capture_only:
            gate.readiness()
            print("Play evidence collected. Combined A2 and A3 verdicts still required.")
            return 0
        gate.finish(from_matrix)
    except (OSError, ValueError, IndexError, KeyError, TypeError) as exc:
        gate.status["error"] = str(exc)
        print(f"Gate A3: {exc}", file=sys.stderr)
    finally:
        gate.save()
    print("GATE A3:", gate.status["verdict"])
    return int(gate.status["verdict"] != "PASS")


if __name__ == "__main__":
    sys.exit(main())
