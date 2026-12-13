#!/usr/bin/env python3
"""Compare a manually tracked, rectified shot with a 1 kHz engine trace."""

import argparse
import csv
import json
import math
import sys
from pathlib import Path

TRACE = ("tick x_mm y_mm z_mm vx_m_s vy_m_s vz_m_s left_bat_angle_rad "
         "left_bat_angular_velocity_rad_s").split()
TRACK = ["frame", "x_px", "y_px"]


def require(condition, message):
    if not condition:
        raise ValueError(message)


def number(value):
    require(type(value) in (float, int) and math.isfinite(value), f"invalid number {value!r}")
    return value


def point(pair):
    require(isinstance(pair, list) and len(pair) == 2, "expected an [x, y] pair")
    return complex(*map(number, pair))


def rows(path, header, delimiter):
    with path.open(encoding="utf-8-sig", newline="") as stream:
        reader = csv.reader(stream, delimiter=delimiter, strict=True)
        require(next(reader, None) == header, f"{path}: expected {delimiter.join(header)}")
        last = -1
        for line, fields in enumerate(reader, 2):
            require(len(fields) == len(header) and fields[0].isdecimal(),
                    f"{path}:{line}: invalid row")
            index = int(fields[0])
            require(index > last, f"{path}:{line}: {header[0]} must strictly increase")
            last = index
            yield index, [number(float(f)) for f in fields[1:]]


def read_sim(path):
    trace = {}
    heights = []
    for tick, (x, y, z, *_) in rows(path, TRACE, "\t"):
        if trace:
            require(tick == previous + 1, "missing 1 ms engine tick")
        heights.append(z)
        previous = tick
        trace[tick] = complex(x, y)
    require(len(trace) >= 2, "empty or short engine trace")
    return trace, [min(heights), max(heights)]


def event(spec):
    require(isinstance(spec, dict) and set(spec) == {"name", "frame", "tick"},
            "each event needs name, frame and tick")
    require(isinstance(spec["name"], str) and spec["name"].strip(), "missing event name")
    frame, tick = spec["frame"], spec["tick"]
    require(all(type(i) is int and i >= 0 for i in (frame, tick)), "invalid event index")
    return frame, tick


def interpolate(trace, t):
    left = math.floor(t)
    return trace[left] + (t - left) * (trace[math.ceil(t)] - trace[left])


def closest(trace, measured, start, end):
    """Distance to the piecewise-linear trajectory over the timing interval."""
    a = interpolate(trace, start)
    best = abs(measured - a)
    for tick in range(math.floor(start) + 1, math.ceil(end) + 1):
        b = interpolate(trace, min(tick, end))
        step = b - a
        if step:
            # Real part of the quotient is projection onto this segment.
            fraction = min(1, max(0, ((measured - a) / step).real))
            best = min(best, abs(measured - a - fraction * step))
        a = b
    return best


def compare(cfg, film, trace):
    required = set("source fps fps_error event_error_frames origin_px right_px origin_mm "
                   "mm_per_px scale_error_pct axis_error_deg position_error_mm trigger check".split())
    require(isinstance(cfg, dict) and set(cfg) == required,
            f"expected calibration keys {sorted(required)}")
    require(isinstance(cfg["source"], str) and cfg["source"].strip(), "missing source")
    fps, df = number(cfg["fps"]), number(cfg["fps_error"])
    jitter = number(cfg["event_error_frames"])
    require(0 <= df < fps and jitter >= 0.5, "invalid capture rate or event uncertainty")
    frame0, tick0 = event(cfg["trigger"])
    frame1, tick1 = event(cfg["check"])
    require(frame1 - frame0 > 2 * jitter and tick1 > tick0
            and cfg["trigger"]["name"] != cfg["check"]["name"],
            "use distinct, ordered, time-resolved events")
    require(tick0 in trace and tick1 in trace, "event outside engine trace")
    origin = point(cfg["origin_px"])
    axis = point(cfg["right_px"]) - origin
    base = point(cfg["origin_mm"])
    scale = number(cfg["mm_per_px"])
    error = number(cfg["position_error_mm"])
    fraction = number(cfg["scale_error_pct"]) / 100
    angle = number(cfg["axis_error_deg"])
    require(abs(axis) > 0 and scale > 0 and error > 0 and 0 <= fraction < 1 and 0 <= angle < 90,
            "invalid scale, orientation or position uncertainty")
    # Triangle bound for radial scale error plus rotation of the calibrated ray.
    relative = fraction + 2 * math.sin(math.radians(angle) / 2)

    def timing(frames, events):
        elapsed = 1000 * frames / fps
        # Slowest clock maximizes the absolute timing error. Include one tick
        # for each event identified on a discrete simulation boundary.
        bound = events + (1000 * events * jitter + abs(elapsed) * df) / (fps - df)
        return elapsed, bound

    elapsed, tolerance = timing(frame1 - frame0, 2)
    require(elapsed > tolerance, "event interval unresolved at supplied uncertainty")
    drift = elapsed - (tick1 - tick0)
    min_tick, max_tick = min(trace), max(trace)
    samples = []
    distances = []
    motion = []
    for index, (x, y) in film:
        # The image Y axis points down. Table +Y is away from the player.
        ray = ((complex(x, y) - origin) / (axis / abs(axis))).conjugate() * scale
        measured = base + ray
        radius = error + abs(ray) * relative
        ms, window = timing(index - frame0, 1)
        t = tick0 + ms
        require(t - window >= min_tick and t + window <= max_tick,
                f"frame {index}: engine trace must cover the entire timing interval")
        predicted = interpolate(trace, t)
        delta = measured - predicted
        nearest = closest(trace, measured, t - window, t + window)
        distances.append(abs(delta))
        samples.append(dict(frame=index, time_ms=ms, time_error_ms=window,
                            measured_mm=[measured.real, measured.imag],
                            simulated_mm=[predicted.real, predicted.imag],
                            dx_mm=delta.real, dy_mm=delta.imag, position_error_mm=radius,
                            nearest_mm=nearest, outside=nearest > radius))
        motion.append((index, measured, predicted, radius))

    before = [row for row in motion if row[0] < frame0 - jitter]
    after = [row for row in motion if row[0] > frame1 + jitter]
    require(len(before) >= 2 and len(after) >= 2 and any(frame0 <= row[0] <= frame1 for row in motion),
            "track needs two observations before and after the events and one between")
    first = motion[0]
    require(any(abs(p - first[1]) > first[3] + r for _, p, _, r in motion),
            "motion unresolved at supplied uncertainty")

    # Same frame interval in both tracks. A millimetre per ms is one m/s.
    def chord(rows):
        a, b = rows[0], rows[-1]
        delta = b[1] - a[1]
        sim = b[2] - a[2]
        uncertainty = a[3] + b[3]
        period = 1000 * (b[0] - a[0])
        return dict(frames=[a[0], b[0]], measured_m_s=abs(delta) * fps / period,
                    measured_bounds_m_s=[max(0, abs(delta) - uncertainty) * (fps - df) / period,
                                         (abs(delta) + uncertainty) * (fps + df) / period],
                    simulated_m_s=abs(sim) * fps / period,
                    measured_xy_m_s=[delta.real * fps / period, delta.imag * fps / period],
                    simulated_xy_m_s=[sim.real * fps / period, sim.imag * fps / period])

    bad = [row["frame"] for row in samples if row["outside"]]
    return dict(calibration=cfg,
                scope="Planar track consistency only. No physical-machine signoff.",
                drift_ms=drift, drift_error_ms=tolerance,
                before=chord(before), after=chord(after),
                rms_mm=math.hypot(*distances) / math.sqrt(len(distances)),
                max_mm=max(distances), outside_frames=bad,
                consistent=not bad and abs(drift) <= tolerance, samples=samples)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("calibration", type=Path)
    parser.add_argument("track", type=Path)
    parser.add_argument("simulation", type=Path)
    args = parser.parse_args()
    try:
        cfg = json.loads(args.calibration.read_text(encoding="utf-8"))
        trace, heights = read_sim(args.simulation)
        result = compare(cfg, rows(args.track, TRACK, ","), trace)
        result["trace_height_range_mm"] = heights
        print(json.dumps(result, allow_nan=False, indent=2))
        return 0 if result["consistent"] else 1
    except (ValueError, OSError, ArithmeticError, csv.Error) as exc:
        print(f"invalid comparison: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
