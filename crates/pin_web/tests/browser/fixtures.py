"""Produce same-run Linux references. Run at the repo root after parity_node."""
import runpy
import subprocess
import sys
from pathlib import Path
from zipfile import ZipFile

bin_dir = Path("target/release")
out = Path("target/pin_web_node_fixtures")
apex = out / "bundles/apex_circuit_lua.zip"
adv = Path("scripts/web/engines/adv")
helpers = runpy.run_path(str(adv / "adv.py"))
rewrite = helpers["rewrite_bundle"]


def reference(name, bundle, recording, kind):
    text = subprocess.check_output(
        [bin_dir / "pin_web_headless", bundle, recording, kind], text=True
    )
    if not text.startswith("0 "):
        raise ValueError(text[:100])
    (out / (name + ".txt")).write_text(text)
    return text


for table in ["apex_circuit", "sky_deck", "feature_lab"]:
    reference(table, out / f"bundles/{table}_lua.zip",
              out / f"recordings/{table}_bot60.khzrec", "game")

# D45: paired switch edges on one tick share their budget.
(out / "adv.khzrec").write_bytes(helpers["recording"]())
rewrite(out / "bundles/replay_table_lua.zip", out / "adv.zip", "rules.lua",
        (adv / "_frame.lua").read_bytes() + b"\n" + (adv / "loop.lua").read_bytes())
text = reference("adv", out / "adv.zip", out / "adv.khzrec", "input")
if helpers["tilt_tick"](text) != helpers["TILT_TICK"]:
    raise ValueError("adversarial budget probe did not tilt as expected")

for name, action in [("error", 'error("test failure")'), ("budget", "while true do end")]:
    rewrite(apex, out / (name + ".zip"), "rules.lua", f"""
function on_init() end
function on_switch(i, value) end
function on_tick() if pinball.tick() >= 100 then {action} end end
""".encode())
rewrite(apex, out / "fuel.zip", "rules.wasm", b"""
(module
  (import "pinball" "tick" (func $tick (result i64)))
  (memory (export "memory") 1)
  (func (export "on_init"))
  (func (export "on_tick")
    (if (i64.ge_u (call $tick) (i64.const 100)) (then (loop (br 0)))))
  (func (export "on_switch_edge") (param i32 i32)))
""")

corpus = out / "corpus"
subprocess.run([sys.executable, "-I", "crates/pin_web/tests/fixtures/zipcorpus/make_zip_corpus.py",
                corpus, apex], check=True)
zips = sorted(corpus.glob("*.zip"))
if len(zips) != 33:
    raise ValueError(f"unexpected zip corpus size {len(zips)}")
with (out / "corpus.txt").open("wb") as f:
    subprocess.run([bin_dir / "pin_web_probes", "zip_check", *zips], stdout=f, check=True)

runpy.run_path("crates/pin_web/tests/browser/media.py")["make"](apex, out)

# REQ-TBL-004 / REQ-WEB-002. Use the shipping bundles. Generate new input
# recordings for these specific table identities. Switch only the script
# entry for a second pass through the alternate rules VM.

shipping = Path("target/web/dist/tables")
for name in (*runpy.run_path("scripts/package.py")["GENERATIONS"], "greybox"):
    release = shipping / f"{name}.pinbundle"
    command = "--record-dive" if name == "deep_current" else "--record-release"
    ticks = 10000 if name == "deep_current" else 5000
    lua_digests = None
    for vm in (["lua"] if name == "greybox" else ["lua", "wasm"]):
        stem = f"{name}_{vm}"
        bundle = release
        if vm == "wasm":
            bundle = out / f"{stem}.zip"
            with ZipFile(release) as z:
                rewrite(release, bundle, "rules.wasm", z.read("rules.wasm"))
        recording = out / f"{stem}.khzrec"
        subprocess.run([bin_dir / "pin_web_fixtures", command, bundle, recording],
                       check=True)
        text = reference(stem, bundle, recording, "input")
        if len(text.splitlines()) != ticks + 1 or not text.splitlines()[-1].startswith(f"{ticks} "):
            raise ValueError(f"{stem}: incomplete native launch replay")
        if vm == "lua":
            lua_digests = text
        elif text != lua_digests:
            raise ValueError(f"{name}: shipping Lua and Wasm disagree on the launch replay")
