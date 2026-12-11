// #184 KP-090 (REQ-WEB-024, REQ-WEB-002; D43 parity promise): one unit of the web-engines check,
// run inside a JavaScriptCore or SpiderMonkey shell (and in Node as the V8 control) against the
// web artifact's own files (pin_web.js `--target web` glue and pin_web_bg.wasm, unchanged).
// Ported in spirit from spike S10's harness (run_s1.js, run_s8.js, run_micro.js; history only):
// the loader is new, the comparisons are those of crates/pin_web/node/{parity,probes,selftest}_node.mjs.
//
// usage (scripts/web/engines/job.sh builds these command lines):
//   jsc [flags] -m run_shell.mjs -- <cmd> <args...>
//   js  [flags] -m run_shell.mjs <empty.js> <cmd> <args...>      (SpiderMonkey: the first
//        positional argument is a script; job.sh passes an empty one so the rest are scriptArgs)
//   node run_shell.mjs <cmd> <args...>
// commands:
//   case <pkg> <fixtures> <name> <bundle> <recording> <game|input> <golden>
//        replay_digests of one parity case, compared with the compact golden (ticks, last line,
//        FNV-1a 64 of the whole text; pin_web::fixtures::compact_golden)
//   adv <pkg> <name> <bundle> <recording> <ref.txt> <tilt_tick>      (#365 KP-157; D45)
//        replay_digests of one per-tick budget case (scripts/web/engines/adv/, input recording):
//        every line equal to the native pin_web_headless text, and the scripts tilt at <tilt_tick>
//   probe <pkg> <export> <ref.txt> <lines>
//        lua_corpus | audit_probes | budget_edge | wasm_corpus: the module's text equals the native
//        pin_web_probes text line by line and has <lines> lines
//   zip <pkg> <corpus_dir> <list.txt> <ref.txt>
//        the hostile zip corpus: file_size_check, then zip_check, per file of list.txt, equal to
//        the native `pin_web_probes zip_check` text
//   selftest <pkg>
//        selftest_sim (fixture state_hash/ext_hash), selftest_ops (15 glam digests),
//        selftest_cstack (Lua C stack); the JIT verdict is printed as information
//   micro <micro_dir> <out.bin>
//        the 115-op float micro-test (micro.wasm over inputs.bin, 1 + 20 passes; the first pass
//        goes to <out.bin>.first.bin, the last to <out.bin>); the verdict is compare_micro.py's
//        comparison of both with the native reference (job.sh)
// Output: progress lines, then exactly one `RESULT PASS <detail>` or `RESULT FAIL <detail>` line;
// the process exits 0 either way unless the shell itself dies (job.sh treats a missing RESULT line
// as a failure).
import './shellenv.js';

const isNode = typeof process === 'object' && process !== null && !!(process.versions && process.versions.node);
let args;
let readBin;
let writeBin;
let say;
let now;
if (isNode) {
  const fs = await import('node:fs');
  args = process.argv.slice(2);
  readBin = (p) => new Uint8Array(fs.readFileSync(p));
  writeBin = (p, b) => fs.writeFileSync(p, b);
  say = (s) => console.log(s);
  now = () => performance.now();
} else {
  args = globalThis.__args;
  readBin = globalThis.readBinary;
  writeBin = globalThis.writeBytes;
  say = (s) => globalThis.print(s);
  now = globalThis.nowMs;
}
const enc = (s) => (typeof globalThis.__utf8Encode === 'function' && !isNode ? globalThis.__utf8Encode(s) : new TextEncoder().encode(s));
const dec = (b) => (typeof globalThis.__utf8Decode === 'function' && !isNode ? globalThis.__utf8Decode(b) : new TextDecoder().decode(b));
const readText = (p) => dec(readBin(p));
const join = (d, f) => (f.startsWith('/') ? f : `${d.replace(/\/+$/, '')}/${f}`);

let resultSaid = false;
function result(ok, detail) {
  if (resultSaid) return;
  resultSaid = true;
  say(`RESULT ${ok ? 'PASS' : 'FAIL'} ${detail}`);
}

/// FNV-1a 64 of `bytes` as 16 hex digits, in two 32-bit halves (every intermediate value is an
/// exact double below 2^53). h * 0x100000001b3 = h * 0x1b3 + (h << 40) (mod 2^64).
function fnv1a64Hex(bytes) {
  let lo = 0x84222325;
  let hi = 0xcbf29ce4;
  for (let i = 0; i < bytes.length; i++) {
    lo = (lo ^ bytes[i]) >>> 0;
    const tlo = lo * 0x1b3;
    const carry = Math.floor(tlo / 4294967296);
    hi = (hi * 0x1b3 + carry + ((lo << 8) >>> 0)) >>> 0;
    lo = tlo >>> 0;
  }
  return hi.toString(16).padStart(8, '0') + lo.toString(16).padStart(8, '0');
}

/// pin_web::fixtures::compact_golden: Rust `str::lines` semantics (a final newline does not start
/// another line; `\r` before `\n` is not part of the line).
function compactGolden(text) {
  const lines = text.split('\n');
  if (lines.length > 0 && lines[lines.length - 1] === '') lines.pop();
  const n = lines.length;
  const last = n > 0 ? lines[n - 1].replace(/\r$/, '') : '';
  return `ticks=${Math.max(n - 1, 0)}\nlast=${last}\nfnv=${fnv1a64Hex(enc(text))}\n`;
}

/// First differing line of two texts, or null.
function firstDiff(want, got) {
  const a = want.split('\n');
  const b = got.split('\n');
  const n = Math.max(a.length, b.length);
  for (let i = 0; i < n; i++) {
    if (a[i] !== b[i]) return `line ${i + 1}: native "${a[i]}" module "${b[i]}"`;
  }
  return null;
}
const lineCount = (t) => {
  const a = t.split('\n');
  return a.length - (a[a.length - 1] === '' ? 1 : 0);
};

/// The tilt tick of a replay_digests text (scripts/web/engines/adv/adv.py `tilt_tick`, the same
/// rule): the first tick >= 1 whose queue digest equals tick 0's (no script command), as text;
/// "none" when there is none, "malformed" when the text is not one digest line per tick or a
/// later tick queues commands again.
function tiltTick(text) {
  const rows = text.split('\n').filter((l) => l !== '').map((l) => l.split(' '));
  if (rows.length === 0 || rows.some((r, k) => r.length !== 4 || r[0] !== String(k))) return 'malformed';
  const empty = rows[0][3];
  let first = -1;
  for (let k = 1; k < rows.length; k++) {
    if (rows[k][3] === empty) {
      first = k;
      break;
    }
  }
  if (first < 0) return 'none';
  for (let k = first; k < rows.length; k++) if (rows[k][3] !== empty) return 'malformed';
  return String(first);
}

async function loadGlue(pkg) {
  const t0 = now();
  // Absolute paths only (job.sh passes them): a shell resolves a relative specifier against this
  // file's directory, not the working directory.
  const glue = await import(join(pkg, 'pin_web.js'));
  glue.initSync({ module: readBin(join(pkg, 'pin_web_bg.wasm')) });
  glue.install_panic_hook();
  say(`loaded ${pkg} in ${(now() - t0).toFixed(0)} ms`);
  return glue;
}

function guard(what, f) {
  try {
    return f();
  } catch (e) {
    result(false, `${what}: trap ${e && e.constructor ? e.constructor.name : typeof e}: ${e && e.message}`);
    return undefined;
  }
}

const [cmd, ...a] = args;
switch (cmd) {
  case 'case': {
    const [pkg, fixtures, name, bundle, rec, kind, golden] = a;
    const glue = await loadGlue(pkg);
    const t0 = now();
    const got = guard(name, () => glue.replay_digests(readBin(join(fixtures, bundle)), readBin(join(fixtures, rec)), kind === 'game' ? 0 : 1));
    if (got === undefined) break;
    const ms = (now() - t0).toFixed(0);
    if (got.startsWith('ERR ')) {
      result(false, `${name}: module ${got.split('\n')[0]}`);
      break;
    }
    const want = readText(golden);
    const g = compactGolden(got);
    if (g === want) {
      result(true, `${name} ${g.trimEnd().split('\n').join(' ')} ms=${ms}`);
    } else {
      result(false, `${name}: golden mismatch got [${g.trimEnd().split('\n').join(' | ')}] want [${want.trimEnd().split('\n').join(' | ')}]`);
    }
    break;
  }
  case 'adv': {
    const [pkg, name, bundle, rec, ref, tilt] = a;
    const glue = await loadGlue(pkg);
    const t0 = now();
    const got = guard(name, () => glue.replay_digests(readBin(bundle), readBin(rec), 1));
    if (got === undefined) break;
    const ms = (now() - t0).toFixed(0);
    if (got.startsWith('ERR ')) {
      result(false, `${name}: module ${got.split('\n')[0]}`);
      break;
    }
    const d = firstDiff(readText(ref), got);
    const tt = tiltTick(got);
    if (d) result(false, `${name}: first difference at ${d}`);
    else if (tt !== tilt) result(false, `${name}: tilt_tick=${tt}, expected ${tilt}`);
    else result(true, `${name} ticks=${lineCount(got) - 1} tilt_tick=${tt} ms=${ms}`);
    break;
  }
  case 'probe': {
    const [pkg, name, ref, lines] = a;
    const allowed = ['lua_corpus', 'audit_probes', 'budget_edge', 'wasm_corpus'];
    if (!allowed.includes(name)) {
      result(false, `probe ${name}: not one of ${allowed.join(' ')}`);
      break;
    }
    const glue = await loadGlue(pkg);
    const t0 = now();
    const got = guard(name, () => glue[name]());
    if (got === undefined) break;
    const want = readText(ref);
    const d = firstDiff(want, got);
    const n = lineCount(got);
    if (d) result(false, `${name}: first difference at ${d}`);
    else if (String(n) !== lines) result(false, `${name}: ${n} lines, expected ${lines}`);
    else result(true, `${name} lines=${n} ms=${(now() - t0).toFixed(0)}`);
    break;
  }
  case 'zip': {
    const [pkg, dir, list, ref] = a;
    const glue = await loadGlue(pkg);
    const files = readText(list).split('\n').filter((l) => l !== '');
    let got = '';
    const ok = guard('zip_check', () => {
      for (const f of files) {
        const bytes = readBin(join(dir, f));
        const refused = glue.file_size_check(bytes.length);
        const line = refused !== '' ? refused : glue.zip_check(bytes);
        got += `${f} ${line}\n`;
      }
      return true;
    });
    if (!ok) break;
    const d = firstDiff(readText(ref), got);
    if (d) result(false, `zip_check: first difference at ${d}`);
    else result(true, `zip_check files=${files.length}`);
    break;
  }
  case 'selftest': {
    const [pkg] = a;
    const glue = await loadGlue(pkg);
    const t0 = now();
    const sim = guard('selftest_sim', () => glue.selftest_sim());
    if (sim === undefined) break;
    const ms = now() - t0;
    const g = (k) => (sim.match(new RegExp('\\b' + k + '=([0-9a-z]+)')) || [])[1];
    const simOk = !sim.startsWith('ERR ') && g('ok') === 'true' && g('ticks') === '10000';
    const ops = guard('selftest_ops', () => glue.selftest_ops());
    if (ops === undefined) break;
    const opl = ops.split('\n');
    const opsOk = opl.length === 16 && opl[15] === 'ok=true';
    const cs = guard('selftest_cstack', () => glue.selftest_cstack());
    if (cs === undefined) break;
    const csOk = cs === 'ok' || cs.startsWith('skipped');
    const speed = glue.selftest_speed(10000, ms);
    const detail = `sim_fixture=${simOk ? 'ok' : `MISMATCH(${sim.split('\n')[0]})`} glam_ops=${opsOk ? 'ok' : `MISMATCH(${opl.slice(0, 15).join(',')})`}` +
      ` lua_cstack=${csOk ? cs : `INSUFFICIENT(${cs})`} us_per_tick=${((ms * 1000) / 10000).toFixed(2)} speed(info)=${speed.split(' ')[0]}`;
    result(simOk && opsOk && csOk, `selftest ${detail}`);
    break;
  }
  case 'micro': {
    const [dir, outPath] = a;
    const ops = readText(join(dir, 'ops.txt')).trim().split('\n').map((l) => l.split(' '));
    const inp = readBin(join(dir, 'inputs.bin'));
    const N = new DataView(inp.buffer, inp.byteOffset).getUint32(8, true);
    const inst = new WebAssembly.Instance(new WebAssembly.Module(readBin(join(dir, 'micro.wasm'))), {});
    const mem = new Uint8Array(inst.exports.memory.buffer);
    mem.set(inp.subarray(12), 0x10000);
    const out = new Uint8Array(ops.length * N * 16);
    const outFirst = new Uint8Array(ops.length * N * 16);
    const unstable = [];
    let k = 0;
    for (const [name] of ops) {
      const fn = inst.exports['op_' + name.replace(/\./g, '_')];
      // Each op over the full input set, then 20 more passes after the engine had a chance to
      // tier up; the first and the last pass must agree.
      mem.fill(0, 0x100000, 0x100000 + N * 16);
      fn(N);
      const first = mem.slice(0x100000, 0x100000 + N * 16);
      for (let r = 0; r < 20; r++) fn(N);
      const last = mem.subarray(0x100000, 0x100000 + N * 16);
      for (let j = 0; j < first.length; j++) {
        if (first[j] !== last[j]) {
          unstable.push(`${name}@${j >> 4}`);
          break;
        }
      }
      out.set(last, k * N * 16);
      outFirst.set(first, k * N * 16);
      k++;
    }
    // Both passes go to compare_micro.py: a pass that differs from the reference other than in
    // NaN bits the Wasm spec leaves open is a MISMATCH; NaN-bit differences between tiers are
    // information (as in S10).
    writeBin(outPath, out);
    writeBin(`${outPath}.first.bin`, outFirst);
    result(true, `micro: ${ops.length} ops x ${N} records, passes written` +
      (unstable.length ? ` (first and last pass differ in ${unstable.join(' ')}; compared below)` : ''));
    break;
  }
  default:
    result(false, `run_shell.mjs: unknown command ${cmd}`);
}
if (!resultSaid) result(false, `${cmd}: no result`);
