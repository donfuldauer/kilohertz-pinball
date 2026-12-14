"""P5 line totals from llvm-cov export. Count production source only."""

import json
from pathlib import Path
import sys

CRATES = ("pin_render", "pin_audio", "pin_app", "pin_web", "pin_web_audio")
FLOOR = 60


def measure(files):
    totals = {name: [0, 0] for name in CRATES}
    modules = {}
    for source in files:
        path = Path(source["filename"])
        parts = path.parts
        if "crates" not in parts:
            continue
        start = parts.index("crates")
        relative = parts[start + 1:]
        if len(relative) < 3 or relative[0] not in totals or relative[1] != "src":
            continue
        crate = relative[0]
        module = f"{crate}/{relative[2]}"
        lines = source["summary"]["lines"]
        for target in (totals[crate], modules.setdefault(module, [0, 0])):
            target[0] += lines["covered"]
            target[1] += lines["count"]
    return totals, modules


def report(files):
    totals, modules = measure(files)
    failed = []
    print("## Presentation line coverage on Linux")
    print("\nHost tests with Vulkan and Xvfb. Browser-only Wasm and JavaScript are outside this measurement.")
    print("\n| Crate or module | Covered | Lines | Percent |")
    print("|---|---:|---:|---:|")
    for name, (covered, total) in [*totals.items(), *sorted(modules.items())]:
        rate = f"{covered * 100 / total:.2f}" if total else "missing"
        print(f"| `{name}` | {covered} | {total} | {rate} |")
        if name in totals and (not total or covered * 100 < FLOOR * total):
            failed.append(name)
    if failed:
        print(f"\nBelow {FLOOR}% or missing evidence for {', '.join(failed)}.")
    return int(bool(failed))


if __name__ == "__main__":
    (data,) = json.loads(Path(sys.argv[1]).read_text(encoding="utf-8"))["data"]
    sys.exit(report(data["files"]))
