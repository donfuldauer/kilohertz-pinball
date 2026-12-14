// #177 KP-083 Node probes check (REQ-WEB-005, REQ-WEB-006, REQ-WEB-007): in
// the combined wasm32 engine module, the S2 79-case Lua sandbox corpus, the
// S8 audit probes (heap trace included), the budget edge, the 82-line Wasm
// corpus and the 33-file hostile zip corpus give the native lines byte for
// byte. Native lines come from `pin_web_probes`; the zip corpus is
// generated with python3 -I (tests/fixtures/zipcorpus/make_zip_corpus.py)
// into a temporary directory from the Apex Circuit bundle. For a file over
// 32 MiB the module is asked only file_size_check(size), as the page does
// before copying any byte. Exits 1 on the first difference.
//
// usage: PIN_WEB_PKG=<dir> [PIN_REQUIRE_NODE=1] node crates/pin_web/node/probes_node.mjs
// (configuration: common.mjs).
import { mkdtempSync, readdirSync, readFileSync, rmSync, statSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import os from 'node:os';
import path from 'node:path';
import { REPO, compareLines, ensureFixtures, ensureNative, loadModule, native } from './common.mjs';

const glue = await loadModule('probes_node');
ensureNative();
const dir = ensureFixtures();
const expectLines = { lua_corpus: 79, audit_probes: 14, budget_edge: 1, wasm_corpus: 82 };
for (const name of ['lua_corpus', 'audit_probes', 'budget_edge', 'wasm_corpus']) {
  const t0 = performance.now();
  const want = native('pin_web_probes', [name]);
  const got = glue[name]();
  const n = compareLines(name, want, got);
  if (n !== expectLines[name]) {
    console.log(`FAIL ${name}: ${n} lines, expected ${expectLines[name]}`);
    process.exit(1);
  }
  console.log(`PASS ${name} lines=${n} ms=${(performance.now() - t0).toFixed(0)}`);
}

const tmp = mkdtempSync(path.join(os.tmpdir(), 'pin_web_zipcorpus_'));
try {
  const gen = path.join(REPO, 'crates/pin_web/tests/fixtures/zipcorpus/make_zip_corpus.py');
  const r = spawnSync('python3', ['-I', gen, tmp, path.join(dir, 'bundles/apex_circuit_lua.zip')], { encoding: 'utf8' });
  if (r.status !== 0) {
    console.log(`FAIL zip corpus generator: ${r.stderr || r.error}`);
    process.exit(1);
  }
  const files = readdirSync(tmp).filter((f) => f.endsWith('.zip')).sort();
  if (files.length !== 33) {
    console.log(`FAIL zip corpus: ${files.length} files, expected 33`);
    process.exit(1);
  }
  const want = native('pin_web_probes', ['zip_check', ...files.map((f) => path.join(tmp, f))]);
  let got = '';
  for (const f of files) {
    const p = path.join(tmp, f);
    const size = statSync(p).size;
    const refused = glue.file_size_check(size);
    const line = refused !== '' ? refused : glue.zip_check(new Uint8Array(readFileSync(p)));
    got += `${f} ${line}\n`;
  }
  const n = compareLines('zip_check', want, got);
  console.log(`PASS zip_check files=${n}`);
} finally {
  rmSync(tmp, { recursive: true, force: true });
}
console.log('== probes_node: all equal (79 + 14 + 1 + 82 lines, 33 zip files)');
