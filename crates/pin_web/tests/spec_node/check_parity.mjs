// #177 KP-083 Independent Tester: the Node parity check of the wasm32 engine
// module (REQ-WEB-002, REQ-WEB-003, REQ-WEB-005, REQ-WEB-006, REQ-WEB-007).
//
// usage: node check_parity.mjs <manifest.json>
// env:   PIN_WEB_PKG       directory with pin_web.js and pin_web_bg.wasm
//                          (wasm-bindgen --target web), loaded with initSync
//        PIN_WEB_HEADLESS  the native pin_web_headless binary
//
// The manifest (written by spec_web_node.rs) lists:
//   parity  required cases {name, bundle, recording, kind, ticks}: the native
//           headless output and the module's replay_digests must be equal
//           line for line (prints "equal N/N"; exits non-zero at the first
//           difference with the tick and both lines)
//   extra   further cases (committed recordings), same check
//   alloc   {name, bundle, recording, kind, ticks}: alloc_check must say
//           "ticks=<ticks> allocs=0"
//   stream  {name, bundle, recording, kind, expected}: stream_check text
//   corpora {lua_corpus, audit_probes, budget_edge, wasm_corpus}: files with
//           the native lines
//   zips    {name, file, expected}: zip_check text
//   corrupt {bundle, recording, kind}: replay_digests must return "ERR ...",
//           and the module must stay usable (parity[after] is re-run)
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { pathToFileURL } from "node:url";

const pkg = process.env.PIN_WEB_PKG;
const headless = process.env.PIN_WEB_HEADLESS;
if (!pkg || !headless || process.argv.length < 3) {
  console.error("usage: PIN_WEB_PKG=<pkg> PIN_WEB_HEADLESS=<bin> node check_parity.mjs <manifest>");
  process.exit(2);
}
const m = await import(pathToFileURL(path.join(pkg, "pin_web.js")).href);
m.initSync({ module: fs.readFileSync(path.join(pkg, "pin_web_bg.wasm")) });
m.install_panic_hook();
const man = JSON.parse(fs.readFileSync(process.argv[2], "utf8"));

function fail(msg) {
  console.error(`FAIL ${msg}`);
  process.exit(1);
}

const kindNum = (k) => (k === "game" ? 0 : k === "input" ? 1 : fail(`kind ${k}`));

function native(c) {
  const r = spawnSync(headless, [c.bundle, c.recording, c.kind], {
    encoding: "utf8",
    maxBuffer: 1 << 30,
  });
  if (r.status !== 0) fail(`${c.name}: native pin_web_headless exit ${r.status}: ${r.stderr}`);
  return r.stdout;
}

function module(c) {
  const out = m.replay_digests(
    fs.readFileSync(c.bundle),
    fs.readFileSync(c.recording),
    kindNum(c.kind),
  );
  if (out.startsWith("ERR ")) fail(`${c.name}: module refused the case: ${out}`);
  return out;
}

// Line-for-line comparison of two texts; fails at the first difference.
function compareLines(what, nat, web) {
  const a = nat.split("\n");
  const b = web.split("\n");
  const n = Math.max(a.length, b.length);
  for (let i = 0; i < n; i++) {
    if (a[i] !== b[i]) {
      fail(`${what}: first difference at line ${i + 1}\n  native: ${a[i]}\n  module: ${b[i]}`);
    }
  }
  return a.length - (a[a.length - 1] === "" ? 1 : 0);
}

function parity(c) {
  const t0 = Date.now();
  const nat = native(c);
  const web = module(c);
  const a = nat.split("\n");
  const b = web.split("\n");
  if (a.length !== b.length || a[a.length - 1] !== "") {
    // Report the first differing tick even when the lengths differ.
    const n = Math.min(a.length, b.length);
    for (let i = 0; i < n; i++) {
      if (a[i] !== b[i]) fail(`${c.name}: tick ${i}\n  native: ${a[i]}\n  module: ${b[i]}`);
    }
    fail(`${c.name}: ${a.length - 1} native lines vs ${b.length - 1} module lines`);
  }
  for (let i = 0; i < a.length; i++) {
    if (a[i] !== b[i]) {
      fail(`${c.name}: first difference at tick ${i}\n  native: ${a[i]}\n  module: ${b[i]}`);
    }
  }
  const lines = a.length - 1;
  if (lines !== c.ticks + 1) fail(`${c.name}: ${lines} lines, want ${c.ticks + 1}`);
  console.log(`ok ${c.name} ticks=${c.ticks} last="${a[lines - 1]}" ms=${Date.now() - t0}`);
}

// 1. Per-tick parity (REQ-WEB-002).
for (const c of man.parity) parity(c);
console.log(`equal ${man.parity.length}/${man.parity.length}`);
for (const c of man.extra) parity(c);
console.log(`extra equal ${man.extra.length}/${man.extra.length}`);

// 2. A corrupt recording is an ERR string; the module stays usable.
{
  const c = man.corrupt;
  const r = m.replay_digests(fs.readFileSync(c.bundle), fs.readFileSync(c.recording), kindNum(c.kind));
  if (!r.startsWith("ERR ")) fail(`corrupt recording: want an ERR string, got ${r.slice(0, 120)}`);
  console.log(`ok corrupt recording -> ${r.split("\n")[0]}`);
  const z = m.zip_check(new Uint8Array([1, 2, 3]));
  if (!z.startsWith("ERR ")) fail(`zip_check of 3 bytes: ${z}`);
  parity(man.parity[man.after]);
  console.log("ok module usable after refusals");
}

// 3. Allocation guard in the module (REQ-WEB-003).
for (const c of man.alloc) {
  const r = m.alloc_check(fs.readFileSync(c.bundle), fs.readFileSync(c.recording), kindNum(c.kind));
  if (r !== `ticks=${c.ticks} allocs=0`) fail(`alloc_check ${c.name}: ${r}`);
  console.log(`ok alloc_check ${c.name}: ${r}`);
}
console.log(`alloc_check ${man.alloc.length}/${man.alloc.length} allocs=0`);

// 4. Lua per-step stream check (REQ-WEB-002, REQ-WEB-005).
for (const c of man.stream) {
  const r = m.stream_check(fs.readFileSync(c.bundle), fs.readFileSync(c.recording), kindNum(c.kind));
  if (r !== c.expected) fail(`stream_check ${c.name}: module "${r}" native "${c.expected}"`);
  console.log(`ok stream_check ${c.name}: ${r}`);
}

// 5. Corpora (REQ-WEB-005, REQ-WEB-006).
for (const name of ["lua_corpus", "audit_probes", "budget_edge", "wasm_corpus"]) {
  const want = fs.readFileSync(man.corpora[name], "utf8");
  const got = m[name]();
  const n = compareLines(name, want, got);
  console.log(`${name} equal ${n}/${n} lines`);
}

// 6. Hostile zips (REQ-WEB-007).
for (const z of man.zips) {
  const r = m.zip_check(fs.readFileSync(z.file));
  if (r !== z.expected) fail(`zip_check ${z.name}:\n  native: ${z.expected}\n  module: ${r}`);
}
console.log(`zip_check equal ${man.zips.length}/${man.zips.length}`);
console.log("PASS");
