// #179 KP-085 startup self-test in Node (REQ-WEB-009, S10 §8): what the
// page runs once before it loads any bundle, run against the wasm32 engine
// module.
//   1. selftest_sim:    replays the embedded CI fixture (10 000 ticks) and
//                       compares the final state_hash/ext_hash; the call is
//                       timed with performance.now() for the JIT verdict.
//   2. selftest_ops:    the 15 glam operation digests.
//   3. selftest_cstack: Lua's deepest legal C recursion (cstack_pcall_nest)
//                       twice, each in a fresh Lua state; a trap or a
//                       mismatch means: refuse user bundles (included
//                       tables only).
//   4. selftest_speed:  the time per tick tells a WebAssembly engine
//                       without a JIT (unsupported).
// Then the page-visible half of the f64 tick-count rule (REQ-WEB-017):
// frame_tick_count(-1) and (10001) are refused, (10000) is accepted.
//
// Prints one `selftest PASS|FAIL ...` line (the format of
// pin_web::selftest::SelfTestReport::summary) and the frame_tick_count
// lines; exits 1 on any failure.
//
// usage: PIN_WEB_PKG=<dir> [PIN_REQUIRE_NODE=1] node crates/pin_web/node/selftest_node.mjs
// (configuration: common.mjs).
import { loadModule } from './common.mjs';

const glue = await loadModule('selftest_node');
const NO_JIT = 'this browser runs WebAssembly without a JIT';
let ok = true;

// 1. The fixture, timed.
let simField;
const t0 = performance.now();
let simText;
try {
  simText = glue.selftest_sim();
} catch (e) {
  simText = `ERR trap: ${e && e.message}`;
}
const elapsedMs = performance.now() - t0;
const g = (k) => (simText.match(new RegExp('\\b' + k + '=([0-9a-z]+)')) || [])[1];
if (simText.startsWith('ERR ')) {
  simField = `MISMATCH(${simText})`;
  ok = false;
} else if (g('ok') === 'true' && g('ticks') === '10000') {
  simField = 'ok';
} else {
  simField = `MISMATCH(state_hash=${g('state_hash')} ext_hash=${g('ext_hash')})`;
  ok = false;
}

// 2. The operation digests.
let opsField;
try {
  const lines = glue.selftest_ops().split('\n');
  if (lines.length === 16 && lines[15] === 'ok=true') {
    opsField = 'ok';
  } else {
    opsField = `MISMATCH(${lines.slice(0, 15).join(',')})`;
    ok = false;
  }
} catch (e) {
  opsField = `MISMATCH(trap: ${e && e.message})`;
  ok = false;
}

// 3. The Lua C stack (a trap kills only this call's stack; report it).
let stackField;
let bundlesAllowed = simField === 'ok' && opsField === 'ok';
try {
  const c = glue.selftest_cstack();
  if (c === 'ok') stackField = 'ok';
  else if (c.startsWith('skipped')) stackField = 'skipped';
  else {
    stackField = `INSUFFICIENT(${c.replace(/^fail /, '')})`;
    bundlesAllowed = false;
    ok = false;
  }
} catch (e) {
  stackField = `INSUFFICIENT(trap: ${e && e.message})`;
  bundlesAllowed = false;
  ok = false;
}

// 4. The JIT verdict.
const speed = glue.selftest_speed(10000, elapsedMs);
const jit = speed === 'jit';
if (!jit) ok = false;
const usPerTick = (elapsedMs * 1000) / 10000;
let line = `selftest ${ok ? 'PASS' : 'FAIL'} sim_fixture=${simField} glam_ops=${opsField}` +
  ` lua_cstack=${stackField} us_per_tick=${usPerTick.toFixed(2)} jit=${jit ? 'jit' : 'nojit'}`;
if (!bundlesAllowed) line += ' -> refuse user bundles (included tables only)';
if (!jit) line += ` -> ${speed.replace(/^nojit /, '')}`;
console.log(line);
if (!jit && !speed.includes(NO_JIT)) {
  console.log(`FAIL selftest_speed text: ${speed}`);
  ok = false;
}

// The f64 tick-count rule, as the page sees it.
for (const [n, want] of [[-1, 'ERR bad tick count'], [10001, 'ERR bad tick count'], [10000, 'ok 10000'],
  [-0.5, 'ERR bad tick count'], [NaN, 'ERR bad tick count'], [0, 'ok 0']]) {
  const got = glue.frame_tick_count(n);
  console.log(`frame_tick_count(${n})=${got}`);
  if (got !== want) {
    console.log(`FAIL frame_tick_count(${n}): got "${got}", want "${want}"`);
    ok = false;
  }
}
process.exit(ok ? 0 : 1);
