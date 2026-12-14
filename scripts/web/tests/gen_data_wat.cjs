// #178 KP-084 AC6(d) (REQ-WEB-012): writes the WAT text of a module whose size is dominated by
// one data segment of BYTES pseudo-random (incompressible) bytes, for check_module.sh's brotli
// budget tests. Deterministic: xorshift32 seeded with SEED. The module imports only from the
// wasm-bindgen glue, so the size check is the only one that can fail.
// usage: node gen_data_wat.cjs BYTES SEED > out.wat   (then: wasm-tools parse out.wat -o out.wasm)
'use strict';
const n = Number(process.argv[2]);
let x = Number(process.argv[3] || 1) >>> 0 || 1;
if (!Number.isInteger(n) || n < 0 || n > 64 * 1048576) {
  process.stderr.write('usage: node gen_data_wat.cjs BYTES SEED\n');
  process.exit(2);
}
const hex = '0123456789abcdef';
const out = [];
out.push('(module\n  (import "./pin_web_bg.js" "__wbg_log_0123456789abcdef" (func (param i32)))\n');
out.push(`  (memory (export "memory") ${Math.ceil((n + 1) / 65536) || 1})\n  (data (i32.const 0) "`);
const CHUNK = 1 << 16;
for (let i = 0; i < n; i += CHUNK) {
  const m = Math.min(CHUNK, n - i);
  const s = new Array(m);
  for (let k = 0; k < m; k++) {
    x ^= x << 13; x >>>= 0; x ^= x >>> 17; x ^= x << 5; x >>>= 0;
    const b = x & 0xff;
    s[k] = '\\' + hex[b >> 4] + hex[b & 15];
  }
  out.push(s.join(''));
}
out.push('"))\n');
process.stdout.write(out.join(''));
