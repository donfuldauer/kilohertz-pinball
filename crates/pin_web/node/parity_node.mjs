// #177 KP-083 Node parity check (REQ-WEB-002, REQ-WEB-003; D9): the
// combined wasm32 engine module (Lua with KHZ 1-38 and wasmi, one module)
// equals the native headless run on every tick.
//
// For each case of $PIN_WEB_FIXTURES/cases.txt (three tables x {bot60,
// pat60, mb8} x {Lua, rules.wasm}, the CI replay fixture and the 600 000-tick
// soak: 20), the module's replay_digests text is compared line by line
// with `pin_web_headless <bundle> <recording> <kind>`; the first difference
// prints its tick and exits 1. Then, in the module: alloc_check is
// `ticks=60000 allocs=0` for the three tables' bot60 with both backends
// (REQ-WEB-003), and the Lua stream check passes on each table's pat60.
//
// Golden mode (#184 KP-090, REQ-WEB-002; D9): with PIN_WEB_GOLDENS=<dir>
// (CI: crates/pin_web/tests/fixtures/goldens, produced by the Linux native
// headless run) each case's module text is compared with the compact golden
// <dir>/<case>.golden (ticks, last line, FNV-1a 64 of the whole text) and
// the native pin_web_headless is not run; only the fixture writer
// pin_web_fixtures is built natively when the fixtures are missing. The
// alloc_check and stream_check parts are the same in both modes.
//
// usage: PIN_WEB_PKG=<dir> [PIN_REQUIRE_NODE=1] [PIN_WEB_GOLDENS=<dir>] node crates/pin_web/node/parity_node.mjs
// (configuration: common.mjs).
import { readFileSync } from 'node:fs';
import path from 'node:path';
import {
  compareGolden, compareLines, ensureFixtureWriter, ensureFixtures, ensureNative, loadModule, native,
} from './common.mjs';

const glue = await loadModule('parity_node');
const goldens = process.env.PIN_WEB_GOLDENS ? path.resolve(process.env.PIN_WEB_GOLDENS) : null;
if (goldens) {
  ensureFixtureWriter();
  console.log(`golden mode: ${goldens} (no native replay)`);
} else {
  ensureNative();
}
const dir = ensureFixtures();
const cases = readFileSync(path.join(dir, 'cases.txt'), 'utf8').trim().split('\n').map((l) => l.split(' '));
const rd = (p) => new Uint8Array(readFileSync(path.join(dir, p)));
let equal = 0;
for (const [name, bundle, rec, kind] of cases) {
  const t0 = performance.now();
  const want = goldens ? null : native('pin_web_headless', [path.join(dir, bundle), path.join(dir, rec), kind]);
  const got = glue.replay_digests(rd(bundle), rd(rec), kind === 'game' ? 0 : 1);
  if (got.startsWith('ERR ')) {
    console.log(`FAIL ${name}: module ${got}`);
    process.exit(1);
  }
  const ticks = goldens ? compareGolden(goldens, name, got) : compareLines(name, want, got) - 1;
  equal += 1;
  console.log(`PASS ${name} ticks=${ticks} last="${got.trimEnd().split('\n').pop()}" ms=${(performance.now() - t0).toFixed(0)}${goldens ? ' golden' : ''}`);
}
console.log(`== parity: ${equal}/${cases.length} equal`);

const tables = ['apex_circuit', 'sky_deck', 'feature_lab'];
for (const t of tables) {
  for (const b of ['lua', 'wasm']) {
    const r = glue.alloc_check(rd(`bundles/${t}_${b}.zip`), rd(`recordings/${t}_bot60.khzrec`), 0);
    if (r !== 'ticks=60000 allocs=0') {
      console.log(`FAIL alloc_check ${t} ${b}: ${r}`);
      process.exit(1);
    }
    console.log(`PASS alloc_check ${t} ${b}: ${r}`);
  }
  const s = glue.stream_check(rd(`bundles/${t}_lua.zip`), rd(`recordings/${t}_pat60.khzrec`), 1);
  if (s !== 'steps=60001 mismatches=0 first_mismatch=none exhausted=0') {
    console.log(`FAIL stream_check ${t}: ${s}`);
    process.exit(1);
  }
  console.log(`PASS stream_check ${t}: ${s}`);
}
console.log(`== parity_node: ${equal}/${cases.length} equal, alloc_check 6/6 allocs=0, stream_check 3/3`);
process.exit(equal === cases.length && cases.length === 20 ? 0 : 1);
