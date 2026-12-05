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
