"""Evaluation harness for Apex Circuit and Sky Deck (#648). README.md defines every metric."""

import argparse
import datetime
import hashlib
import json
import operator
import os
from pathlib import Path
import platform
import re
import struct
import subprocess
import sys
import time
import zlib

ROOT = Path(__file__).resolve().parents[2]
RECORDS = ROOT / "artifacts" / "eval"
COMPARISONS = "comparisons"
SCHEMA = 1
BUILD = ["cargo", "test", "--locked", "--release", "-p", "pin_app", "--features", "gpu-tests",
         "--test", "pinball_eval"]
RUN = BUILD + ["--", "--ignored", "--exact", "pinball_eval", "--nocapture"]
TABLES = ("apex_circuit", "sky_deck")
SCENARIOS = ("drain_drop", "flipper_catch_shot", "high_speed_orbit", "ball_profile_swap",
             "multiball_stress")
IMAGES = ("overview", "flipper_zone", "bumper_ramp", "top_down", "sheet_views", "sheet_timeline")
# Compilers that this repository's MSVC build must not pick up.
COMPILERS = ("CC", "CXX", "CMAKE_C_COMPILER", "CMAKE_CXX_COMPILER")
DIFF_GAIN = 8


class Refused(Exception):
    """The request is not valid. Nothing was measured or compared."""


def require(ok, message):
    if not ok:
        raise Refused(message)


# --- Run directories -------------------------------------------------------------------

def run_dir(run_id, records=None):
    """The directory of `run_id`, always a direct child of artifacts/eval."""
    records = Path(records or RECORDS)
    require(re.fullmatch(r"[A-Za-z0-9](?:[A-Za-z0-9._-]{0,62}[A-Za-z0-9_-])?", run_id),
            f"invalid run id {run_id!r}: use letters, digits, '.', '_' and '-'")
    require(run_id.lower() != COMPARISONS, f"{run_id!r} is reserved")
    path = records / run_id
    require(path.resolve().parent == records.resolve(), f"{run_id!r} leaves {records}")
    return path


def new_run_dir(run_id, records=None):
    path = run_dir(run_id, records)
    require(not path.exists(), f"{path} exists: a record is never overwritten, use a new run id")
    return path


def cargo_env(out=None, windows=os.name == "nt", allow_software=False):
    env = dict(os.environ)
    if windows:
        for name in list(env):
            if name.upper() in COMPILERS:
                del env[name]
    for name in ("WGPU_BACKEND", "PIN_EVAL_DIR", "PIN_EVAL_ALLOW_SOFTWARE"):
        env.pop(name, None)
    if out:
        env["PIN_EVAL_DIR"] = str(out)
    if allow_software:
        env["PIN_EVAL_ALLOW_SOFTWARE"] = "1"
    return env


# --- Metadata --------------------------------------------------------------------------

def git_state():
    def git(*args):
        return subprocess.run(["git", *args], cwd=ROOT, check=True, capture_output=True,
                              text=True, encoding="utf-8").stdout.strip()
    changes = git("status", "--porcelain")
    return {"sha": git("rev-parse", "HEAD"), "dirty": bool(changes),
            "changes": changes.splitlines()}


def display_drivers():
    if os.name != "nt":
        return {"value": None, "reason": "queried on Windows only; see device.driver_info"}
    query = ("Get-CimInstance Win32_VideoController | Select-Object Name,DriverVersion,"
             "@{n='DriverDate';e={$_.DriverDate.ToString('yyyy-MM-dd')}} | ConvertTo-Json -Compress")
    try:
        done = subprocess.run(["powershell", "-NoProfile", "-NonInteractive", "-Command", query],
                              check=True, capture_output=True, text=True, timeout=60)
        found = json.loads(done.stdout)
        return found if isinstance(found, list) else [found]
    except (OSError, subprocess.SubprocessError, ValueError) as error:
        return {"value": None, "reason": f"the driver query failed: {type(error).__name__}"}


# --- Reading a record ------------------------------------------------------------------

def number(value):
    """`(number, None)`, or `(None, reason)` for a metric that could not be measured."""
    if isinstance(value, dict) and "value" in value:
        return (None, value.get("reason") or "no reason given") if value["value"] is None \
            else number(value["value"])
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        return None, "not recorded" if value is None else str(value)
    return value, None


def dig(value, *path):
    """Follows `path`, stopping early at an unavailable metric so its reason survives."""
    for key in path:
        if isinstance(value, dict) and "reason" in value and value.get("value", 0) is None:
            return value
        value = value.get(key) if isinstance(value, dict) else None
    return value


def by_table(items):
    return {item["table"]: item for item in items}


def scenarios(record):
    return {(s["table"], s["scenario"]): s for s in record["physics"]}


def frame_p99(record, table):
    return number(dig(by_table(record["render"]).get(table), "shadows_on", "frame_ms", "p99",
                      "median"))


# --- Gates -----------------------------------------------------------------------------

def lock_target(p99):
    """The tightest of the 144, 120 and 60 Hz budgets that `p99` meets, else 10 % above it."""
    for hz in (144, 120, 60):
        if p99 <= 1000 / hz:
            return {"target_ms": 1000 / hz, "basis": f"{hz} Hz"}
    return {"target_ms": p99 * 1.1, "basis": "base p99 x 1.10 (meets no refresh budget)"}


def lock_targets(record):
    targets = {}
    for table in TABLES:
        p99, reason = frame_p99(record, table)
        targets[table] = lock_target(p99) if reason is None else {"target_ms": None,
                                                                  "reason": reason}
    return targets


def evaluate_gates(record, targets):
    """Every hard gate of requirement 7. A value that is missing fails its gate."""
    gates = []

    def gate(name, table, scenario, ok, detail):
        gates.append({"gate": name, "table": table, "scenario": scenario, "ok": bool(ok),
                      "detail": detail})

    found = scenarios(record)
    for table in TABLES:
        for name in SCENARIOS:
            s = found.get((table, name))
            if s is None:
                gate("complete", table, name, False, "the scenario is missing")
                continue
            t = s["telemetry"]
            engine, box = t.get("escapes_engine"), t.get("escapes_independent")
            gate("escapes", table, name, engine == 0 and box == 0,
                 f"{engine} balls by the engine counter, {box} ball-ticks outside the box")
            bad = t.get("non_finite_states")
            gate("non-finite", table, name, bad == 0, f"{bad} states")
            first, second = s.get("replay_hash"), s.get("replay_hash_second_run")
            differ = s.get("trials_with_different_hashes")
            gate("replay hash", table, name, first and first == second and differ == [],
                 f"{first} and {second}" + (f", different: {differ}" if differ else ""))
        p99, reason = frame_p99(record, table)
        target = (targets.get(table) or {}).get("target_ms")
        ok = p99 is not None and target is not None and p99 <= target
        shown = f"{p99:.3f} ms" if p99 is not None else f"unavailable: {reason}"
        gate("frame p99", table, "multiball_stress", ok,
             f"{shown}, target {'none' if target is None else f'{target:.3f} ms'}")
        have = {i["file"] for i in record["images"] if i.get("table") == table}
        lost = [n for n in IMAGES if f"{table}_{n}.png" not in have]
        if lost:
            gate("complete", table, "images", False, f"missing: {', '.join(lost)}")
    return gates


# --- PNG (8-bit RGB, which the harness writes) -----------------------------------------

def read_png(path):
    """`(width, height, rgb)` of an unfiltered, non-interlaced 8-bit RGB file."""
    data = Path(path).read_bytes()
    require(data[:8] == b"\x89PNG\r\n\x1a\n", f"{path}: not a PNG file")
    at, header, packed, kind = 8, None, [], None
    while kind != b"IEND" and at + 12 <= len(data):
        size, kind = struct.unpack(">I4s", data[at:at + 8])
        body = data[at + 8:at + 8 + size]
        require(at + 12 + size <= len(data) and
                zlib.crc32(kind + body) == struct.unpack(">I", data[at + 8 + size:at + 12 + size])[0],
                f"{path}: damaged {kind!r} chunk")
        if kind == b"IHDR" and size == 13:
            header = struct.unpack(">IIBBBBB", body)
        elif kind == b"IDAT":
            packed.append(body)
        at += 12 + size
    require(kind == b"IEND", f"{path}: the file is cut short")
    require(header is not None and header[2:] == (8, 2, 0, 0, 0), f"{path}: not 8-bit RGB")
    width, height = header[:2]
    require(0 < width <= 16384 and 0 < height <= 16384, f"{path}: unexpected size")
    stride = 3 * width + 1
    try:
        raw = zlib.decompressobj().decompress(b"".join(packed), stride * height + 1)
    except zlib.error as error:
        raise Refused(f"{path}: {error}") from error
    require(len(raw) == stride * height and not any(raw[::stride]),
            f"{path}: wrong length or filtered scanlines")
    return width, height, b"".join(raw[y * stride + 1:(y + 1) * stride] for y in range(height))


def write_png(path, width, height, rgb):
    def chunk(kind, body):
        return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    row = 3 * width
    raw = b"".join(b"\0" + rgb[y * row:(y + 1) * row] for y in range(height))
    Path(path).write_bytes(
        b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw, 1)) + chunk(b"IEND", b""))


def compare_images(base, new, out, name):
    """Writes `<name>_before_after.png` (base left, new right) and `<name>_diff.png`."""
    (w, h, a), (w2, h2, b) = read_png(base), read_png(new)
    require((w, h) == (w2, h2), f"{name}: the images differ in size")
    if a == b:
        delta, changed = bytes(len(a)), 0
    else:
        delta = bytes(map(abs, map(operator.sub, a, b)))
        changed = sum(map(any, zip(delta[::3], delta[1::3], delta[2::3])))
    row = 3 * w
    pair = b"".join(a[y * row:(y + 1) * row] + b[y * row:(y + 1) * row] for y in range(h))
    write_png(out / f"{name}_before_after.png", 2 * w, h, pair)
    gain = bytes(min(255, v * DIFF_GAIN) for v in range(256))
    write_png(out / f"{name}_diff.png", w, h, delta.translate(gain))
    return {"image": name, "pixels": w * h, "changed_pixels": changed,
            "max_channel_difference": max(delta)}


# --- Comparing two records -------------------------------------------------------------

def check_comparable(base, new):
    """Requirement 6: only runs of one definition can be compared."""
    for record in (base, new):
        require(record.get("schema") == SCHEMA,
                f"{record.get('run_id')}: schema {record.get('schema')}, this tool reads {SCHEMA}")
    require(base["seed"] == new["seed"], "the runs used different seeds")
    for key in ("resolution", "quality_preset", "profile"):
        a, b = base["device"].get(key), new["device"].get(key)
        require(a == b, f"the runs differ in {key}: {a} and {b}")
    a, b = scenarios(base), scenarios(new)
    require(a.keys() == b.keys(), "the runs hold different scenarios")
    for key in a:
        require(a[key]["definition"] == b[key]["definition"],
                f"the definition of {'/'.join(key)} changed")
        require(a[key]["trials"] == b[key]["trials"],
                f"the number of trials of {'/'.join(key)} changed")
    a, b = by_table(base["render"]), by_table(new["render"])
    require(a.keys() == b.keys(), "the runs timed different tables")
    for table in a:
        for key in ("warmup_frames", "frames_per_repeat", "repeats"):
            require(a[table].get(key) == b[table].get(key), f"{table}: {key} changed")


def delta_row(table, metric, base, new, noise=None):
    """One scorecard line. `noise`: the largest difference seen without any change."""
    (a, why_a), (b, why_b) = number(base), number(new)
    row = {"table": table, "metric": metric, "base": a, "new": b, "delta": None, "noise": noise}
    if a is None or b is None:
        row["note"] = f"unavailable: {why_a or why_b}"
        return row
    row["delta"] = b - a
    if noise is not None:
        row["note"] = "within noise" if abs(b - a) <= noise else "beyond the measured noise"
    else:
        row["note"] = "same" if a == b else "changed"
    return row


def render_rows(base, new):
    rows = []
    bases, news = by_table(base["render"]), by_table(new["render"])
    for table in bases:
        a, b = bases[table], news[table]
        for side in ("shadows_on", "shadows_off"):
            for metric in ("frame_ms", "cpu_encode_submit_ms", "gpu_ms"):
                for p in ("p50", "p95", "p99"):
                    x, y = dig(a, side, metric, p), dig(b, side, metric, p)
                    spreads = [number(dig(v, "spread"))[0] for v in (x, y)]
                    rows.append(delta_row(table, f"{side} {metric} {p}", dig(x, "median"),
                                          dig(y, "median"),
                                          None if None in spreads else max(spreads)))
            for metric in ("scene_draws", "textured_scene_draws"):
                rows.append(delta_row(table, f"{side} {metric} mean", dig(a, side, metric, "mean"),
                                      dig(b, side, metric, "mean")))
            over = [sum(r["over_3x_median"] for r in dig(v, side, "frame_ms", "repeats"))
                    for v in (a, b)]
            rows.append(delta_row(table, f"{side} frames above 3x median", *over))
        for kind in ("frame", "gpu"):
            x, y = dig(a, "shadow_cost_p50_ms", kind), dig(b, "shadow_cost_p50_ms", kind)
            per = [dig(v, "per_repeat") for v in (x, y)]
            noise = max(max(v) - min(v) for v in per) if all(isinstance(v, list) for v in per) \
                else None
            rows.append(delta_row(table, f"shadow cost {kind} p50 ms", dig(x, "median"),
                                  dig(y, "median"), noise))
        for metric in ("gpu_draw_calls", "pipeline_stalls"):
            rows.append(delta_row(table, metric, a.get(metric), b.get(metric)))
    return rows


def widen_noise(rows, repeat_rows):
    """Raises each row's noise to the difference between two runs of the base commit."""
    for row, repeat in zip(rows, repeat_rows):
        if None not in (row["noise"], row["delta"], repeat["delta"]):
            row["noise"] = max(row["noise"], abs(repeat["delta"]))
            row["note"] = "within noise" if abs(row["delta"]) <= row["noise"] \
                else "beyond the measured noise"
    return rows


def physics_rows(base, new):
    metrics = [(m,) for m in ("escapes_engine", "escapes_independent", "non_finite_states",
                              "layer_errors", "unaccounted_removals", "max_speed_m_s",
                              "max_penetration_mm")]
    metrics += [(e, m) for e in ("passive_energy", "passive_energy_uv_globall")
                for m in ("qualifying_ball_ticks", "largest_gain_j_per_kg", "ticks_above_noise")]
    metrics += [("solver_limits", m) for m in ("body_solves_max", "body_solve_cap_ticks",
                                               "assembly_saturated_ticks", "impulse_clamps")]
    rows = []
    a, b = scenarios(base), scenarios(new)
    for key in a:
        x, y = a[key]["telemetry"], b[key]["telemetry"]
        rows += [delta_row("/".join(key), " ".join(m), dig(x, *m), dig(y, *m)) for m in metrics]
        for f, g in zip(a[key].get("flippers", []), b[key].get("flippers", [])):
            name = f"{key[0]}/{f['flipper']}"
            for m in ("stroke_ms", "rest_to_eos_ms", "peak_rad_s"):
                for s in ("mean", "spread"):
                    rows.append(delta_row(name, f"unloaded {m} {s}",
                                          dig(f, "unloaded_strokes", m, s),
                                          dig(g, "unloaded_strokes", m, s)))
            for i, j in zip(f["shots"], g["shots"]):
                rows.append(delta_row(name, f"shot {i['release_to_press_ms']} ms exit m/s",
                                      i["exit_speed_m_s"], j["exit_speed_m_s"]))
            for i, j in zip(f["live_catch"], g["live_catch"]):
                rows.append(delta_row(name, f"catch {i['press_offset_ms']} ms rebound m/s",
                                      i["highest_rebound_up_table_m_s"],
                                      j["highest_rebound_up_table_m_s"]))
    return rows


def restitution_rows(record):
    return {(s["table"], r["surface"], r["material"], r["profile"], r["impact_speed_m_s"]): r
            for s in record["physics"] for r in dig(s, "restitution", "rows") or []}


def restitution_changes(base, new):
    a, b = restitution_rows(base), restitution_rows(new)
    changes = []
    for key in sorted(a.keys() | b.keys()):
        x, y = a.get(key), b.get(key)
        fields = ("measured", "expected", "fallback", "point_mm")
        if x is None or y is None or any(x.get(f) != y.get(f) for f in fields):
            pick = lambda r: None if r is None else {f: r.get(f) for f in fields}
            changes.append({"table": key[0], "surface": f"{key[1]} {key[2]}", "profile": key[3],
                            "impact_speed_m_s": key[4], "base": pick(x), "new": pick(y)})
    return changes


def notices(base, new):
    """What a reader must know but which is not a gate."""
    out = []
    a, b = scenarios(base), scenarios(new)
    for key in a:
        if a[key]["replay_hash"] != b[key]["replay_hash"]:
            out.append(f"{'/'.join(key)}: the replay hash changed from {a[key]['replay_hash']} to "
                       f"{b[key]['replay_hash']} (expected only after a physics or table change)")
        x, y = (s[key]["telemetry"]["layer_errors"] for s in (a, b))
        if x or y:
            out.append(f"{'/'.join(key)}: LAYER ERRORS, {x} ball-ticks in the base, {y} in the new run")
    for field in ("adapter", "backend", "driver_info", "software"):
        x, y = base["device"].get(field), new["device"].get(field)
        if x != y:
            out.append(f"{field} differs ({x} and {y}): the timings are not comparable")
    for record in (base, new):
        if record["git"]["dirty"]:
            out.append(f"{record['run_id']} was taken on a dirty tree")
    return out


# --- Scorecards ------------------------------------------------------------------------

def show(value):
    if value is None:
        return "n/a"
    if isinstance(value, float):
        return f"{value:.4g}"
    return str(value)


def table_md(header, rows):
    def cells(row):
        return "| " + " | ".join(str(c).replace("|", "\\|") for c in row) + " |"
    return "\n".join([cells(header), "|" + " --- |" * len(header), *map(cells, rows)]) + "\n"


def gates_md(gates):
    return table_md(("Gate", "Table", "Scenario", "Result", "Detail"),
                    [(g["gate"], g["table"], g["scenario"], "pass" if g["ok"] else "**FAIL**",
                      g["detail"]) for g in gates])


def verdict(gates):
    failed = sum(not g["ok"] for g in gates)
    return "all hard gates pass" if not failed else f"FAIL: {failed} hard gate(s) failed"


def run_md(record):
    d, git = record["device"], record["git"]
    parts = [f"# Evaluation run {record['run_id']}\n", f"**{verdict(record['gates'])}**\n",
             f"- Commit {git['sha']}{' (dirty tree)' if git['dirty'] else ''}\n"
             f"- {d['adapter']}, {d['backend']}, {d['driver']} {d['driver_info']}"
             f"{' (SOFTWARE ADAPTER)' if d['software'] else ''}\n"
             f"- {d['resolution'][0]}x{d['resolution'][1]}, {d['quality_preset']} preset, "
             f"{d['profile']} build, seed {record['seed']}\n"
             f"- Run time {record['run_seconds']:.0f} s after the build\n",
             "## Hard gates\n", gates_md(record["gates"]), "## Physics\n"]
    rows = []
    for (table, name), s in scenarios(record).items():
        t = s["telemetry"]
        e = t["passive_energy"]
        rows.append((table, name, s["trials"], t["fixed_steps"], t["balls_max"],
                     f"{t['escapes_engine']} / {t['escapes_independent']}", t["non_finite_states"],
                     t["layer_errors"], show(t["max_penetration_mm"]),
                     f"{show(number(e['largest_gain_j_per_kg'])[0])} ({e['qualifying_ball_ticks']})",
                     s["replay_hash"]))
    parts.append(table_md(("Table", "Scenario", "Trials", "Ticks", "Balls", "Escapes (engine / box)",
                           "Non-finite", "Layer errors", "Max penetration mm",
                           "Largest passive gain J/kg (ticks)", "Replay hash"), rows))
    parts.append("## High-speed sweep\n")
    rows = []
    for (table, _), s in scenarios(record).items():
        w = s.get("sweep")
        if w:
            for band in ("up_to_8_m_s", "above_8_m_s"):
                b = w[band]
                rows.append((table, band.replace("m_s", "m/s").replace("_", " "), b["trials"], b["trials_with_escape"],
                             b["trials_with_layer_error"], b["trials_with_non_finite"]))
            for kind in ("first_escape", "first_layer_error", "first_non_finite"):
                rows.append((table, kind.replace("_", " "), json.dumps(w[kind]), "", "", ""))
    parts.append(table_md(("Table", "Band", "Trials", "Escape", "Layer error", "Non-finite"), rows))
    parts.append("## Flippers\n")
    rows = []
    for (table, _), s in scenarios(record).items():
        for f in s.get("flippers", []):
            u = f["unloaded_strokes"]
            span = lambda v: f"{show(v.get('min'))} to {show(v.get('max'))}"
            shots = [number(x["exit_speed_m_s"])[0] for x in f["shots"]]
            shots = [x for x in shots if x is not None]
            rows.append((table, f["flipper"], u["stroke_ms"]["count"], span(u["stroke_ms"]),
                         span(u["peak_rad_s"]), dig(f, "cradle", "holds_the_ball"),
                         f"{show(min(shots))} to {show(max(shots))}" if shots else "n/a"))
    parts.append(table_md(("Table", "Flipper", "Unloaded strokes", "Stroke ms", "Peak rad/s",
                           "Cradle holds", "Shot exit m/s"), rows))
    parts.append("## Restitution\n")
    rows = []
    for (table, surface, material, profile, speed), r in restitution_rows(record).items():
        e = r["expected"]
        expected = f"{e['restitution']:.3g}" if isinstance(e, dict) else \
            f"{e} {r['fallback']['restitution']:.3g}"
        rows.append((table, f"{surface} {material}", profile, speed, show(r["measured"]),
                     show(r["exit_over_solver_approach"]), expected, show(r["deviation"])))
    parts.append(table_md(("Table", "Surface", "Profile", "Impact m/s", "Measured",
                           "Exit / solver approach", "Expected", "Deviation"), rows))
    for s in record["physics"]:
        for r in dig(s, "restitution", "not_measured") or []:
            parts.append(f"- Not measured, {s['table']} {r['surface']} ({r['material']}): {r['reason']}\n")
    parts.append("## Rendering (multiball clip)\n")
    rows = []
    for table, r in by_table(record["render"]).items():
        for side in ("shadows_on", "shadows_off"):
            for metric in ("frame_ms", "cpu_encode_submit_ms", "gpu_ms"):
                cells = []
                for p in ("p50", "p95", "p99"):
                    v, why = number(dig(r, side, metric, p, "median"))
                    s, _ = number(dig(r, side, metric, p, "spread"))
                    cells.append(f"{v:.3f} (spread {s:.3f})" if v is not None else f"n/a: {why}")
                rows.append((table, side.replace("_", " "), metric, *cells))
    parts.append(table_md(("Table", "Clip", "Metric", "p50", "p95", "p99"), rows))
    rows = []
    for table, r in by_table(record["render"]).items():
        over = sum(x["over_3x_median"] for x in r["shadows_on"]["frame_ms"]["repeats"])
        cost = [number(dig(r, "shadow_cost_p50_ms", k, "median"))[0] for k in ("frame", "gpu")]
        rows.append((table, show(r["balls_drawn"]["min"]), show(r["shadows_on"]["scene_draws"]["mean"]),
                     over, show(cost[0]), show(cost[1]),
                     f"{record['targets'][table].get('target_ms') or float('nan'):.3f} ms "
                     f"({record['targets'][table].get('basis', 'no target')})"))
    parts.append(table_md(("Table", "Fewest balls drawn", "Mean scene draws", "Frames above 3x median",
                           "Shadow cost ms", "Shadow cost GPU ms", "Locked p99 target"), rows))
    parts.append("Images: `images/`. The full record is `record.json`.\n")
    return "\n".join(parts)


def compare_md(card):
    parts = [f"# {card['base']} against {card['new']}\n", f"**{verdict(card['gates'])}**\n",
             "## Hard gates of the new run\n", gates_md(card["gates"]), "## Notices\n"]
    parts.append("".join(f"- {n}\n" for n in card["notices"]) or "None.\n")
    header = ("Table", "Metric", "Base", "New", "Delta", "Noise", "Note")

    def lines(rows):
        return [(r["table"], r["metric"], show(r["base"]), show(r["new"]), show(r["delta"]),
                 show(r["noise"]), r["note"]) for r in rows]
    noise = f"the difference between {card['base']} and {card['noise_from']}, if larger" \
        if card["noise_from"] else \
        "nothing else. Two runs of one commit differ by more than that: pass --base-repeat"
    parts += ["## Rendering\n", f"Noise is the spread between the passes of a run, and {noise}.\n",
              table_md(header, lines(card["rendering"])), "## Physics\n"]
    moved = [r for r in card["physics"] if r["note"] != "same"]
    same = len(card["physics"]) - len(moved)
    if moved:
        parts.append(table_md(header, lines(moved)))
    parts.append(f"{same} more metric(s) are identical in both runs.\n")
    parts.append("## Restitution changes\n")
    if card["restitution_changes"]:
        parts.append(table_md(
            ("Table", "Surface", "Profile", "Impact m/s", "Base", "New"),
            [(c["table"], c["surface"], c["profile"], c["impact_speed_m_s"], json.dumps(c["base"]),
              json.dumps(c["new"])) for c in card["restitution_changes"]]))
    else:
        parts.append("None.\n")
    parts += ["## Images\n",
              f"`*_before_after.png` shows the base left and the new run right; `*_diff.png` shows "
              f"the absolute difference times {DIFF_GAIN}.\n",
              table_md(("Image", "Changed pixels", "Of", "Max channel difference"),
                       [(i["image"], i["changed_pixels"], i["pixels"], i["max_channel_difference"])
                        for i in card["images"]])]
    return "\n".join(parts)


# --- Commands --------------------------------------------------------------------------

def write_json(path, value):
    path.write_text(json.dumps(value, indent=1) + "\n", encoding="utf-8", newline="\n")


def assemble(run_id, out, meta):
    """The full record from the files the harness wrote."""
    def load(name):
        return json.loads((out / name).read_text(encoding="utf-8"))
    head = load("device.json")
    require(head["schema"] == SCHEMA, f"the harness wrote schema {head['schema']}, not {SCHEMA}")
    images = [{"table": t["table"], **i} for t in load("images.json") for i in t["images"]]
    for i in images:
        i["sha256"] = hashlib.sha256((out / "images" / i["file"]).read_bytes()).hexdigest()
    record = {"schema": SCHEMA, "run_id": run_id, **meta, "seed": head["seed"],
              "device": head["device"], "physics": load("physics.json"),
              "render": load("render.json"), "images": images}
    record["targets"] = lock_targets(record)
    record["gates"] = evaluate_gates(record, record["targets"])
    return record


def command_run(args):
    out = new_run_dir(args.run_id)
    if args.dry_run:
        print("would build:", " ".join(BUILD + ["--no-run"]))
        print("would run:  ", " ".join(RUN))
        print("would write:", out)
        return 0
    git = git_state()
    subprocess.run(BUILD + ["--no-run"], cwd=ROOT, env=cargo_env(), check=True)
    out.mkdir(parents=True)
    meta = {"started": datetime.datetime.now(datetime.timezone.utc).isoformat(timespec="seconds"),
            "git": git, "command": RUN,
            "host": {"system": platform.platform(), "cpu": platform.processor(),
                     "logical_cpus": os.cpu_count(), "display_drivers": display_drivers()}}
    clock = time.monotonic()
    done = subprocess.run(RUN, cwd=ROOT, env=cargo_env(out, allow_software=args.allow_software))
    if done.returncode or not (out / "render.json").is_file():
        print(f"the harness failed (exit {done.returncode}). {out} holds no record; "
              "use a new run id.", file=sys.stderr)
        return 2
    meta["run_seconds"] = round(time.monotonic() - clock, 1)
    require(git_state() == git, "the working tree changed during the run: the record would be wrong")
    record = assemble(args.run_id, out, meta)
    write_json(out / "record.json", record)
    (out / "scorecard.md").write_text(run_md(record), encoding="utf-8", newline="\n")
    for g in record["gates"]:
        if not g["ok"]:
            print(f"FAIL {g['gate']}: {g['table']}/{g['scenario']}: {g['detail']}")
    print(f"{verdict(record['gates'])}\n{out / 'scorecard.md'}")
    return 0  # A failed gate is a result of the record, not a failure to take it.


def load_record(run_id, records=None):
    path = run_dir(run_id, records) / "record.json"
    require(path.is_file(), f"{path} does not exist")
    try:
        return json.loads(path.read_text(encoding="utf-8"))
    except ValueError as error:
        raise Refused(f"{path}: {error}") from error


def compare(base_id, new_id, repeat_id=None, records=None):
    """Writes the scorecard and images of a comparison and returns the scorecard."""
    records = Path(records or RECORDS)
    base, new = load_record(base_id, records), load_record(new_id, records)
    check_comparable(base, new)
    rendering = render_rows(base, new)
    if repeat_id:
        repeat = load_record(repeat_id, records)
        check_comparable(base, repeat)
        require(repeat["git"] == base["git"] and repeat_id != base_id,
                f"{repeat_id} is not a second run of the commit of {base_id}")
        rendering = widen_noise(rendering, render_rows(base, repeat))
    files = [i["file"] for i in base["images"]]
    require(files == [i["file"] for i in new["images"]], "the runs hold different images")
    for record, run_id in ((base, base_id), (new, new_id)):
        for i in record["images"]:
            require(re.fullmatch(r"[a-z_]+\.png", i["file"]), f"unexpected image name {i['file']!r}")
            data = (run_dir(run_id, records) / "images" / i["file"]).read_bytes()
            require(hashlib.sha256(data).hexdigest() == i["sha256"],
                    f"{run_id}/{i['file']} is not the recorded image")
    out = records / COMPARISONS / f"{base_id}__{new_id}"
    out.mkdir(parents=True, exist_ok=True)
    pictures = [compare_images(run_dir(base_id, records) / "images" / f,
                               run_dir(new_id, records) / "images" / f, out, f[:-4]) for f in files]
    card = {"schema": SCHEMA, "base": base_id, "new": new_id, "targets": base["targets"],
            "base_git": base["git"], "new_git": new["git"],
            "gates": evaluate_gates(new, base["targets"]), "notices": notices(base, new),
            "noise_from": repeat_id, "rendering": rendering, "physics": physics_rows(base, new),
            "restitution_changes": restitution_changes(base, new), "images": pictures}
    write_json(out / "scorecard.json", card)
    (out / "scorecard.md").write_text(compare_md(card), encoding="utf-8", newline="\n")
    return card, out


def command_compare(args):
    if args.dry_run:
        for run_id in (args.base, args.new):
            print("would read: ", run_dir(run_id) / "record.json")
        print("would write:", RECORDS / COMPARISONS / f"{args.base}__{args.new}")
        return 0
    card, out = compare(args.base, args.new, args.base_repeat)
    for g in card["gates"]:
        if not g["ok"]:
            print(f"FAIL {g['gate']}: {g['table']}/{g['scenario']}: {g['detail']}")
    for n in card["notices"]:
        print("notice:", n)
    changed = sum(i["changed_pixels"] > 0 for i in card["images"])
    print(f"{changed} of {len(card['images'])} images differ")
    print(f"{verdict(card['gates'])}\n{out / 'scorecard.md'}")
    return 0 if all(g["ok"] for g in card["gates"]) else 1


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(dest="command", required=True)
    run = commands.add_parser("run", help="measure this checkout into artifacts/eval/<run_id>")
    run.add_argument("run_id")
    run.add_argument("--allow-software", action="store_true",
                     help="accept a software adapter; the record says so")
    run.set_defaults(act=command_run)
    pair = commands.add_parser("compare", help="compare two records; exits 1 on a failed hard gate")
    pair.add_argument("base")
    pair.add_argument("new")
    pair.add_argument("--base-repeat", metavar="RUN_ID",
                      help="a second run of the base commit, to measure the noise between runs")
    pair.set_defaults(act=command_compare)
    for p in (run, pair):
        p.add_argument("--dry-run", action="store_true", help="print what would happen")
    args = parser.parse_args(argv)
    try:
        return args.act(args)
    except Refused as error:
        print(f"refused: {error}", file=sys.stderr)
    except subprocess.CalledProcessError as error:
        print(f"failed: {error}", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main())
