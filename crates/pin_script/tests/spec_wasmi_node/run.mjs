// #174 KP-080 (Independent Tester), REQ-WEB-006, spike S4 §6.4: runs the
// wasm32 build of examples/spec_wasmi_node.rs in Node's V8.
//
// Usage: node run.mjs <path to spec_wasmi_node.wasm> [prod ticks]
//
// Instantiates the module with an empty import object, calls
// khz_run_loop(100000) (a 100 000-fuel back-edge loop in WasmiBackend) and,
// when a tick count is given, khz_run_prod(ticks). Prints one JSON line:
//   {"result": <code>, "rangeError": <bool>, "prod": "<digest>" | null}
// and exits non-zero on a thrown RangeError (wasmi recursed on the V8
// stack: a lost `auto-dispatch`) or any other exception.
import { readFile } from "node:fs/promises";

const [, , wasmPath, prodTicks] = process.argv;
if (!wasmPath) {
  console.error("usage: node run.mjs <wasm> [prod ticks]");
  process.exit(2);
}

let result = null;
let rangeError = false;
let prod = null;
let code = 0;
try {
  const bytes = await readFile(wasmPath);
  const { instance } = await WebAssembly.instantiate(bytes, {});
  result = instance.exports.khz_run_loop(100000);
  if (prodTicks !== undefined) {
    prod = String(instance.exports.khz_run_prod(Number(prodTicks)));
  }
} catch (e) {
  rangeError = e instanceof RangeError;
  console.error(`${e?.name ?? "Error"}: ${e?.message ?? e}`);
  code = rangeError ? 3 : 4;
}
console.log(JSON.stringify({ result, rangeError, prod }));
process.exit(code);
