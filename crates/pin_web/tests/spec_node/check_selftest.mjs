// #179 KP-085 Independent Tester: the startup self-test of the wasm32
// engine module in Node (REQ-WEB-009), plus the validated tick-count API
// (D44, REQ-WEB-017).
//
// usage: PIN_WEB_PKG=<pkg> node check_selftest.mjs
// env:   PIN_WEB_PKG  directory with pin_web.js and pin_web_bg.wasm
//                     (wasm-bindgen --target web), loaded with initSync
//
// Prints one line per check and `check_selftest: PASS` on success; exits
// non-zero at the first failure.
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

const pkg = process.env.PIN_WEB_PKG;
if (!pkg) {
  console.error("usage: PIN_WEB_PKG=<pkg> node check_selftest.mjs");
  process.exit(2);
}
const m = await import(pathToFileURL(path.join(pkg, "pin_web.js")).href);
m.initSync({ module: fs.readFileSync(path.join(pkg, "pin_web_bg.wasm")) });
if (typeof m.install_panic_hook === "function") m.install_panic_hook();

const NO_JIT = "this browser runs WebAssembly without a JIT";
const GLAM_OPS = [
  "quat_mul",
  "quat_normalize",
  "quat_mul_vec3",
  "quat_conj_mul_vec3",
  "quat_from_rotation_arc",
  "integrate_orientation",
  "vec4_dot",
  "vec4_length",
  "vec4_normalize",
  "vec4_min_max",
  "mat4_mul_mat4",
  "mat4_transform_point3",
  "mat4_inverse",
  "vec3_ops",
  "libm_trig",
];

function fail(msg) {
  console.error(`FAIL ${msg}`);
  process.exit(1);
}

// Calls an export; a throw or a non-string result is a failure.
function call(name, ...args) {
  if (typeof m[name] !== "function") fail(`export ${name} is missing`);
  let out;
  try {
    out = m[name](...args);
  } catch (e) {
    fail(`${name}(${args.join(", ")}) threw: ${e}`);
  }
  if (typeof out !== "string") fail(`${name}(${args.join(", ")}) returned ${typeof out}, not text`);
  return out;
}

// selftest_sim: the CI fixture's golden tick-10 000 hashes.
{
  const t0 = Date.now();
  const out = call("selftest_sim").trim();
  const want = "ticks=10000 state_hash=25097c21c2c3adc1 ext_hash=282eb5e2d66104e8 ok=true";
  if (!out.includes(want)) fail(`selftest_sim: ${out}\n  want: ${want}`);
  console.log(`selftest_sim ok (${Date.now() - t0} ms): ${out}`);
}

// selftest_ops: 15 `<name>=<hex16>` lines in order, then ok=true.
{
  const out = call("selftest_ops");
  const lines = out.split("\n").filter((l) => l.length > 0);
  if (lines.length !== 16) fail(`selftest_ops: ${lines.length} lines, want 16:\n${out}`);
  GLAM_OPS.forEach((name, i) => {
    if (!new RegExp(`^${name}=[0-9a-f]{16}$`).test(lines[i])) {
      fail(`selftest_ops line ${i + 1}: ${lines[i]} (want ${name}=<hex16>)`);
    }
  });
  if (lines[15] !== "ok=true") fail(`selftest_ops: last line ${lines[15]}, want ok=true`);
  console.log(`selftest_ops ok: ${lines.slice(0, 15).join(" ")}`);
}

// selftest_cstack: Lua's deepest legal C recursion.
{
  const out = call("selftest_cstack").trim();
  if (out !== "ok") fail(`selftest_cstack: ${out}`);
  console.log("selftest_cstack ok");
}

// selftest_speed: the no-JIT detection.
{
  const fast = call("selftest_speed", 10000, 50).trim();
  if (fast !== "jit") fail(`selftest_speed(10000, 50): ${fast}, want jit`);
  const slow = call("selftest_speed", 10000, 5000);
  if (!slow.startsWith("nojit") || !slow.includes(NO_JIT)) {
    fail(`selftest_speed(10000, 5000): ${slow}, want nojit + "${NO_JIT}"`);
  }
  console.log(`selftest_speed ok: ${fast} / ${slow}`);
}

// frame_tick_count: f64 validated, at most 10 000 per call.
{
  for (const n of [-1, -0.5, NaN, 10001, 4294967295, Infinity, -Infinity, 0.5, 1e300]) {
    const out = call("frame_tick_count", n);
    if (!out.startsWith("ERR")) fail(`frame_tick_count(${n}): ${out}, want ERR ...`);
  }
  for (const [n, want] of [
    [0, "ok 0"],
    [-0, "ok 0"],
    [1, "ok 1"],
    [10000, "ok 10000"],
  ]) {
    const out = call("frame_tick_count", n).trim();
    if (out !== want) fail(`frame_tick_count(${n}): ${out}, want ${want}`);
  }
  console.log("frame_tick_count ok");
}

console.log("check_selftest: PASS");
