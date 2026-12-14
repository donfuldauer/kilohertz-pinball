"""#365 KP-157 (D45, REQ-WEB-003, REQ-WEB-024): the per-tick budget units ("adv") of
scripts/web/run_engines.sh, re-created from spike S10's advtick / s8adv mixes (history only) for
the production module: adversarial table rules (six Lua mixes, two Wasm mixes) in a copy of the
CI replay fixture's bundle, driven through the production replay path (`replay_digests`) by one
input recording, compared tick by tick with the native `pin_web_headless` lines of the same
commit.

usage: python3 -I adv.py make <out_dir> <base_bundle.zip> <wasm_dir>
         writes <out_dir>/adv.khzrec, adv_<mix>_lua.zip (the Lua mixes: _frame.lua + <mix>.lua as
         rules.lua), adv_<mix>_wasm.zip (<wasm_dir>/<mix>.wasm as rules.wasm, script_entry
         rewritten) and cases.txt ("<name> <bundle> <recording> <tilt_tick>" per case)
       python3 -I adv.py tilt <digests.txt>
         prints the tilt tick a digest text shows ("none" when the scripts never fault)
       python3 -I adv.py check <digests.txt> <tilt_tick>
         exit 0 when the digest text shows exactly that tilt tick, else 1 with the reason

The recording (input events only, no ball is served: the mixes replace the table rules) presses
and releases cabinet buttons without a flipper so that every tick has at most the edges listed
in EDGES: single edges at ticks 100..500 (on_switch + on_tick = 2 callbacks, below the 200 000
allowance) and two edges at tick 600 (3 callbacks: the allowance runs out in on_tick, the scripts
fault, D45). The tilt tick of a digest text is the first tick >= 1 whose queue digest equals
tick 0's (no callback queued anything: on_tick queues a score on every tick until the scripts
fault); every later tick must also be empty (the tilt state is permanent). Tick 0's queue is
empty because no mix has an on_init. The expected tilt tick is 601: the fault happens in tick
600's on_tick, after both on_switch calls of that tick queued their scores.
"""
import os
import struct
import sys
import zipfile

HERE = os.path.dirname(os.path.abspath(__file__))
LUA_MIXES = ["loop", "alloc", "strings", "ccalls", "errors", "pattern"]
WASM_MIXES = ["nop", "host_tick"]
TICKS = 700
# CabinetInput indices (pin_core::input::CabinetInput::ALL order): 2 left_upper, 3 right_upper,
# 4 action, 5 start. None of them stages a flipper on the replay fixture's table.
EDGES = [
    (100, 4, 1),
    (200, 4, 0),
    (300, 5, 1),
    (400, 5, 0),
    (500, 4, 1),
    (600, 2, 1),
    (600, 3, 1),
    (650, 4, 0),
]
TILT_TICK = 601
TICK_NS = 1_000_000


def fnv1a64(data):
    h = 0xCBF29CE484222325
    for b in data:
        h ^= b
        h = (h * 0x100000001B3) & 0xFFFFFFFFFFFFFFFF
    return h


def recording():
    """pin_sim::replay::Recording::to_bytes of EDGES (seed 1, table hash 0: the web replay does
    not compare table hashes)."""
    out = bytearray(b"KHZREPL\0")
    out += struct.pack("<IQQQQ", 1, 1, 0, TICKS, len(EDGES))
    for tick, code, pressed in EDGES:
        ts = (tick - 1) * TICK_NS + TICK_NS // 2
        out += struct.pack("<QQBBBBI", tick, ts, 0, code, 0, 0, pressed)
    out += struct.pack("<Q", fnv1a64(out))
    return bytes(out)


def rewrite_bundle(base, dest, entry, data):
    """Copies the base bundle with `entry` replaced by (or added as) `data` and table.toml's
    script_entry set to `entry`; the other entries keep their order, bytes and compression."""
    with zipfile.ZipFile(base) as zin, zipfile.ZipFile(dest, "w") as zout:
        names = [i.filename for i in zin.infolist()]
        for info in zin.infolist():
            if info.filename in ("rules.lua", "rules.wasm"):
                continue
            body = zin.read(info.filename)
            if info.filename == "table.toml":
                lines = body.decode("utf-8").split("\n")
                hits = [k for k, l in enumerate(lines) if l.startswith("script_entry = ")]
                if len(hits) != 1:
                    raise SystemExit(f"{base}: table.toml has {len(hits)} script_entry lines")
                lines[hits[0]] = f'script_entry = "{entry}"'
                body = "\n".join(lines).encode("utf-8")
            zout.writestr(info, body, compress_type=info.compress_type)
        if "table.toml" not in names:
            raise SystemExit(f"{base}: no table.toml")
        zi = zipfile.ZipInfo(entry, date_time=(2026, 1, 1, 0, 0, 0))
        zout.writestr(zi, data, compress_type=zipfile.ZIP_STORED)


def make(out, base, wasm_dir):
    os.makedirs(out, exist_ok=True)
    rec = os.path.join(out, "adv.khzrec")
    with open(rec, "wb") as f:
        f.write(recording())
    with open(os.path.join(HERE, "_frame.lua"), "rb") as f:
        frame = f.read()
    cases = []
    for mix in LUA_MIXES:
        with open(os.path.join(HERE, f"{mix}.lua"), "rb") as f:
            src = frame + b"\n" + f.read()
        dest = os.path.join(out, f"adv_{mix}_lua.zip")
        rewrite_bundle(base, dest, "rules.lua", src)
        cases.append((f"adv_{mix}_lua", dest))
    for mix in WASM_MIXES:
        with open(os.path.join(wasm_dir, f"{mix}.wasm"), "rb") as f:
            wasm = f.read()
        dest = os.path.join(out, f"adv_{mix}_wasm.zip")
        rewrite_bundle(base, dest, "rules.wasm", wasm)
        cases.append((f"adv_{mix}_wasm", dest))
    with open(os.path.join(out, "cases.txt"), "w") as f:
        for name, dest in cases:
            f.write(f"{name} {dest} {rec} {TILT_TICK}\n")
    print(f"{len(cases)} adv cases, recording {rec} ({TICKS} ticks, {len(EDGES)} edges)")


def tilt_tick(text):
    """The tilt tick of a format_digests text (see the module docstring), or None; raises
    ValueError on a malformed text or a queue that is not empty after the tilt tick."""
    rows = [l.split(" ") for l in text.split("\n") if l != ""]
    if not rows or any(len(r) != 4 for r in rows):
        raise ValueError("not a format_digests text")
    for k, r in enumerate(rows):
        if r[0] != str(k):
            raise ValueError(f"line {k + 1}: tick {r[0]}, expected {k}")
    empty = rows[0][3]
    first = next((k for k in range(1, len(rows)) if rows[k][3] == empty), None)
    if first is None:
        return None
    late = [k for k in range(first, len(rows)) if rows[k][3] != empty]
    if late:
        raise ValueError(f"commands at tick {late[0]} after the tilt at tick {first}")
    return first


def main(argv):
    if len(argv) == 4 and argv[0] == "make":
        make(argv[1], argv[2], argv[3])
        return 0
    if len(argv) in (2, 3) and argv[0] in ("tilt", "check"):
        with open(argv[1], encoding="utf-8") as f:
            text = f.read()
        try:
            got = tilt_tick(text)
        except ValueError as e:
            print(f"{argv[1]}: {e}")
            return 1
        shown = "none" if got is None else str(got)
        if argv[0] == "tilt":
            print(shown)
            return 0
        if len(argv) == 3 and shown == argv[2]:
            print(f"{argv[1]}: tilt_tick={shown}")
            return 0
        print(f"{argv[1]}: tilt_tick={shown}, expected {argv[2] if len(argv) == 3 else '?'}")
        return 1
    print(__doc__.split("\n\n")[1], file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
