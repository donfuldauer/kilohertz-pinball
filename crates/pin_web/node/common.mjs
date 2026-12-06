// #177 KP-083: shared setup of the Node checks (parity_node.mjs,
// probes_node.mjs). Configuration by environment:
//   PIN_WEB_PKG       directory with pin_web.js and pin_web_bg.wasm
//                     (build_for_node.sh <dir>); required.
//   PIN_REQUIRE_NODE  1: a missing module is a failure (exit 1);
//                     otherwise the check prints SKIPPED and exits 0.
//   PIN_WEB_FIXTURES  directory written by `pin_web_fixtures <dir>` (bundles,
//                     recordings, cases.txt); default
//                     $CARGO_TARGET_DIR/pin_web_node_fixtures (written there
//                     when missing).
//   PIN_WEB_BIN       directory of the native release binaries
//                     (pin_web_headless, pin_web_probes, pin_web_fixtures);
//                     default $CARGO_TARGET_DIR/release (built when missing).
//   PIN_WEB_GOLDENS   golden mode of parity_node.mjs (#184 KP-090): directory
//                     of the committed compact goldens (CI:
//                     crates/pin_web/tests/fixtures/goldens); each case's
//                     module digest text is compared with <dir>/<case>.golden
//                     and the native pin_web_headless is not run. Unset: the
//                     native comparison (unchanged).
//   CARGO_TARGET_DIR  default <repo>/target.
import { existsSync, readFileSync } from 'node:fs';
import { spawnSync } from 'node:child_process';
import { fileURLToPath, pathToFileURL } from 'node:url';
import path from 'node:path';

export const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '../../..');
const TARGET = path.resolve(process.env.CARGO_TARGET_DIR || path.join(REPO, 'target'));
export const BIN = path.resolve(process.env.PIN_WEB_BIN || path.join(TARGET, 'release'));
export const FIXTURES = path.resolve(process.env.PIN_WEB_FIXTURES || path.join(TARGET, 'pin_web_node_fixtures'));

/// Exits: 1 with the message, or 0 with SKIPPED when the module is
/// optional.
export function skipOrFail(what, msg) {
  if (process.env.PIN_REQUIRE_NODE === '1') {
    console.log(`FAIL ${what}: ${msg}`);
    process.exit(1);
  }
  console.log(`SKIPPED ${what}: ${msg}`);
  process.exit(0);
}

/// The wasm-bindgen glue, initialised synchronously.
export async function loadModule(what) {
  const pkg = process.env.PIN_WEB_PKG;
  if (!pkg) skipOrFail(what, 'PIN_WEB_PKG is not set (crates/pin_web/node/build_for_node.sh <dir>)');
  const js = path.join(path.resolve(pkg), 'pin_web.js');
  const wasm = path.join(path.resolve(pkg), 'pin_web_bg.wasm');
  if (!existsSync(js) || !existsSync(wasm)) skipOrFail(what, `no pin_web.js / pin_web_bg.wasm in ${pkg}`);
  const glue = await import(pathToFileURL(js).href);
  glue.initSync({ module: readFileSync(wasm) });
  glue.install_panic_hook();
  return glue;
}

function run(cmd, args, opts = {}) {
  const r = spawnSync(cmd, args, { maxBuffer: 1 << 30, encoding: 'utf8', ...opts });
  if (r.error) throw r.error;
  return r;
}

/// The native release binaries (built when missing).
export function ensureNative() {
  const need = ['pin_web_headless', 'pin_web_probes', 'pin_web_fixtures'];
  if (need.every((b) => existsSync(path.join(BIN, b)))) return;
  const r = run('cargo', ['build', '--release', '-p', 'pin_web', '--bins'], { cwd: REPO, stdio: 'inherit' });
  if (r.status !== 0) {
    console.log('FAIL cargo build --release -p pin_web --bins');
    process.exit(1);
  }
}

/// Runs a native binary; returns stdout or exits on failure.
export function native(bin, args) {
  const r = run(path.join(BIN, bin), args);
  if (r.status !== 0) {
    console.log(`FAIL native ${bin} ${args.join(' ')}: ${r.stderr.trim()}`);
    process.exit(1);
  }
  return r.stdout;
}

/// The fixture writer only (golden mode, #184 KP-090): `pin_web_fixtures`
/// writes bundles and recordings and replays nothing, so a host build of it
/// does not bring native replay numerics into the comparison. Built when
/// missing (`cargo build --release -p pin_web --bin pin_web_fixtures`).
export function ensureFixtureWriter() {
  if (existsSync(path.join(FIXTURES, 'cases.txt')) || existsSync(path.join(BIN, 'pin_web_fixtures'))) return;
  const r = run('cargo', ['build', '--release', '-p', 'pin_web', '--bin', 'pin_web_fixtures'], { cwd: REPO, stdio: 'inherit' });
  if (r.status !== 0) {
    console.log('FAIL cargo build --release -p pin_web --bin pin_web_fixtures');
    process.exit(1);
  }
}

/// FNV-1a 64 of `bytes` as 16 lower-case hex digits (BigInt arithmetic;
/// the rule of `pin_sim::hash::fnv1a64`).
export function fnv1a64Hex(bytes) {
  const prime = 0x100000001b3n;
  const mask = 0xffffffffffffffffn;
  let h = 0xcbf29ce484222325n;
  for (let i = 0; i < bytes.length; i++) {
    h ^= BigInt(bytes[i]);
    h = (h * prime) & mask;
  }
  return h.toString(16).padStart(16, '0');
}

/// The compact golden of a digest text (`pin_web::fixtures::compact_golden`):
/// `ticks=<lines - 1>\nlast=<last line>\nfnv=<FNV-1a 64 of the UTF-8 bytes>\n`,
/// where the lines are those of Rust's `str::lines` (a final newline does
/// not start another line; a `\r` before `\n` is not part of the line).
export function compactGolden(text) {
  const lines = text.split('\n');
  if (lines.length > 0 && lines[lines.length - 1] === '') lines.pop();
  const n = lines.length;
  const last = n > 0 ? lines[n - 1].replace(/\r$/, '') : '';
  return `ticks=${Math.max(n - 1, 0)}\nlast=${last}\nfnv=${fnv1a64Hex(new TextEncoder().encode(text))}\n`;
}

/// Compares the module's digest text of case `name` with
/// `<dir>/<name>.golden`; on a difference prints
/// `FAIL <name>: golden mismatch` with got and want and exits 1. Returns
/// the tick count.
export function compareGolden(dir, name, moduleText) {
  const file = path.join(dir, `${name}.golden`);
  if (!existsSync(file)) {
    console.log(`FAIL ${name}: no golden ${file}`);
    process.exit(1);
  }
  const want = readFileSync(file, 'utf8');
  const got = compactGolden(moduleText);
  if (got !== want) {
    console.log(`FAIL ${name}: golden mismatch (${file})\n  got:  ${got.trimEnd().split('\n').join(' | ')}` +
      `\n  want: ${want.trimEnd().split('\n').join(' | ')}`);
    process.exit(1);
  }
  return Number(got.split('\n')[0].slice('ticks='.length));
}

/// The fixtures directory (written by pin_web_fixtures when missing).
export function ensureFixtures() {
  if (!existsSync(path.join(FIXTURES, 'cases.txt'))) native('pin_web_fixtures', [FIXTURES]);
  return FIXTURES;
}

/// Compares two texts line by line; on the first difference prints it
/// and exits 1.
export function compareLines(what, nativeText, moduleText) {
  const a = nativeText.split('\n');
  const b = moduleText.split('\n');
  const n = Math.max(a.length, b.length);
  for (let i = 0; i < n; i++) {
    if (a[i] !== b[i]) {
      console.log(`FAIL ${what}: first difference at line ${i + 1}` +
        ` (tick ${(a[i] || b[i] || '').split(' ')[0]})\n  native: ${a[i]}\n  module: ${b[i]}`);
      process.exit(1);
    }
  }
  return a.length - (a[a.length - 1] === '' ? 1 : 0);
}
