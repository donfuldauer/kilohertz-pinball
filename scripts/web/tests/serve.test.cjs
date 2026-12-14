// #178 KP-084 AC7 (REQ-WEB-010, D43): black-box tests of scripts/web/serve.cjs over real sockets
// (port 0, 127.0.0.1): the exact CSP on 200/404/403/400/405/304 and HEAD responses, MIME types
// (.wasm -> application/wasm), ETag and 304, no COOP/COEP by default (only with --coop), the
// default bind address 127.0.0.1 (--host overrides), path traversal refused (encoded,
// double-encoded, backslash, `..`, absolute, NUL, symlink variants and a bounded seeded random
// run; a sentinel file outside the root is never served), the --results test mode with its body
// bound, and --tls with a throwaway self-signed certificate (openssl).
// Also the path.sep containment rules under path.win32 and path.posix (Windows, Linux, macOS).
// Run: node --test scripts/web/tests/   (run_all.sh runs it too). No third-party packages.
// KHZ_WEB_REQUIRE_NETWORK=1 turns a missing prerequisite (openssl) into a failure.
'use strict';

const test = require('node:test');
const assert = require('node:assert');
const { spawn, spawnSync } = require('node:child_process');
const fs = require('node:fs');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');

const SERVE = path.resolve(__dirname, '..', 'serve.cjs');
const serve = require(SERVE);
const CSP =
  "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; object-src 'none'; " +
  "base-uri 'none'; form-action 'none'; frame-ancestors 'none'";
const SENTINEL = 'SENTINEL-OUTSIDE-ROOT-7f3a';

// Fixture tree: <base>/secret.txt (outside the root), <base>/root/... (served).
const base = fs.mkdtempSync(path.join(os.tmpdir(), 'khz-serve-test-'));
const root = path.join(base, 'root');
fs.mkdirSync(path.join(root, 'sub', 'dir with space'), { recursive: true });
fs.writeFileSync(path.join(base, 'secret.txt'), SENTINEL);
fs.writeFileSync(path.join(root, 'index.html'), '<!doctype html><title>t</title>');
fs.writeFileSync(path.join(root, 'pin_web_bg.wasm'), Buffer.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0]));
fs.writeFileSync(path.join(root, 'pin_web.js'), 'export {};');
fs.writeFileSync(path.join(root, 'm.mjs'), 'export {};');
fs.writeFileSync(path.join(root, 'style.css'), 'body{}');
fs.writeFileSync(path.join(root, 'data.json'), '{}');
fs.writeFileSync(path.join(root, 'greybox.pinbundle'), 'PK');
fs.writeFileSync(path.join(root, 'blob.bin'), 'x');
fs.writeFileSync(path.join(root, 'sub', 'dir with space', 'a b.txt'), 'spaced');
let haveSymlink = true;
try {
  fs.symlinkSync(path.join(base, 'secret.txt'), path.join(root, 'link.txt'));
  fs.symlinkSync(base, path.join(root, 'linkdir'));
} catch {
  haveSymlink = false; // Windows without the symlink privilege
}
process.on('exit', () => fs.rmSync(base, { recursive: true, force: true }));

/** Starts serve.cjs as a child process; resolves { port, line, stop }. */
function startServer(args = [], rootDir = root) {
  return new Promise((resolve, reject) => {
    const p = spawn(process.execPath, [SERVE, rootDir, '0', ...args], { stdio: ['ignore', 'pipe', 'pipe'] });
    let out = '';
    let err = '';
    const timer = setTimeout(() => reject(new Error(`serve.cjs did not start: ${err}`)), 20000);
    p.stderr.on('data', (d) => (err += d));
    p.stdout.on('data', (d) => {
      out += d;
      const m = /^serve\.cjs listening (https?):\/\/([^\s]+):(\d+)\/ root (.+)$/m.exec(out);
      if (m) {
        clearTimeout(timer);
        resolve({
          scheme: m[1], host: m[2], port: Number(m[3]), line: m[0], proc: p,
          stop: () => new Promise((r) => { p.once('exit', r); p.kill(); }),
        });
      }
    });
    p.on('exit', (code) => reject(new Error(`serve.cjs exited ${code}: ${err}`)));
  });
}

/** Raw HTTP/1.1 request (the target is sent byte for byte); resolves { status, headers, body }. */
function raw(port, method, target, extraHeaders = '', body = null, host = '127.0.0.1') {
  return new Promise((resolve, reject) => {
    const s = net.connect(port, host);
    const chunks = [];
    s.on('data', (d) => chunks.push(d));
    s.on('error', reject);
    s.on('close', () => {
      const buf = Buffer.concat(chunks);
      const sep = buf.indexOf('\r\n\r\n');
      if (sep < 0) return resolve({ status: 0, headers: {}, body: buf.toString('latin1') });
      const head = buf.slice(0, sep).toString('latin1').split('\r\n');
      const status = Number(head[0].split(' ')[1]);
      const headers = {};
      for (const l of head.slice(1)) {
        const i = l.indexOf(':');
        const k = l.slice(0, i).trim().toLowerCase();
        headers[k] = headers[k] === undefined ? l.slice(i + 1).trim() : headers[k] + ', ' + l.slice(i + 1).trim();
      }
      resolve({ status, headers, body: buf.slice(sep + 4).toString('latin1'), rawHead: head });
    });
    const b = body === null ? '' : body;
    const len = body === null ? '' : `Content-Length: ${Buffer.byteLength(b)}\r\n`;
    s.write(`${method} ${target} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n${len}${extraHeaders}\r\n`, 'latin1');
    if (body !== null) s.write(b);
  });
}

function assertCsp(r, what) {
  assert.strictEqual(r.headers['content-security-policy'], CSP, `CSP on ${what} (status ${r.status})`);
}
function assertNoIsolation(r, what) {
  assert.strictEqual(r.headers['cross-origin-opener-policy'], undefined, `no COOP on ${what}`);
  assert.strictEqual(r.headers['cross-origin-embedder-policy'], undefined, `no COEP on ${what}`);
}

test('REQ-WEB-010: exact CSP and no COOP/COEP on 200, 404, 403, 400, 405, 304 and HEAD', async () => {
  const s = await startServer();
  try {
    const cases = [
      ['GET', '/', 200],
      ['GET', '/index.html', 200],
      ['HEAD', '/pin_web_bg.wasm', 200],
      ['HEAD', '/missing', 404],
      ['GET', '/missing.wasm', 404],
      ['GET', '/..%2fsecret.txt', 403],
      ['GET', '/%zz', 400],
      ['DELETE', '/index.html', 405],
      ['POST', '/__results', 405],
    ];
    for (const [m, t, want] of cases) {
      const r = await raw(s.port, m, t, '', m === 'POST' ? '{}' : null);
      assert.strictEqual(r.status, want, `${m} ${t}`);
      assertCsp(r, `${m} ${t}`);
      assertNoIsolation(r, `${m} ${t}`);
      assert.strictEqual(r.headers['x-content-type-options'], 'nosniff');
      if (m === 'HEAD') assert.strictEqual(r.body, '', 'HEAD has no body');
    }
    const first = await raw(s.port, 'GET', '/index.html');
    const r304 = await raw(s.port, 'GET', '/index.html', `If-None-Match: ${first.headers.etag}\r\n`);
    assert.strictEqual(r304.status, 304);
    assertCsp(r304, '304');
    assertNoIsolation(r304, '304');
    // A request the HTTP parser rejects still gets the CSP.
    const bad = await raw(s.port, 'GET', '/a\u0001b');
    assert.strictEqual(bad.status, 400);
    assertCsp(bad, 'parser 400');
  } finally {
    await s.stop();
  }
});

test('REQ-WEB-010: MIME types (.wasm is application/wasm) and the ETag / If-None-Match 304', async () => {
  const s = await startServer();
  try {
    const want = {
      '/pin_web_bg.wasm': 'application/wasm',
      '/pin_web.js': 'text/javascript; charset=utf-8',
      '/m.mjs': 'text/javascript; charset=utf-8',
      '/index.html': 'text/html; charset=utf-8',
      '/style.css': 'text/css; charset=utf-8',
      '/data.json': 'application/json',
      '/greybox.pinbundle': 'application/octet-stream',
      '/blob.bin': 'application/octet-stream',
      '/sub/dir%20with%20space/a%20b.txt': 'text/plain; charset=utf-8',
    };
    for (const [t, type] of Object.entries(want)) {
      const r = await raw(s.port, 'GET', t);
      assert.strictEqual(r.status, 200, t);
      assert.strictEqual(r.headers['content-type'], type, t);
      assert.match(r.headers.etag, /^"[0-9a-f]+-[0-9a-f]+"$/, `ETag of ${t}`);
    }
    const w = await raw(s.port, 'GET', '/pin_web_bg.wasm');
    assert.strictEqual(w.body, Buffer.from([0, 0x61, 0x73, 0x6d, 1, 0, 0, 0]).toString('latin1'));
    assert.strictEqual(Number(w.headers['content-length']), 8);
    const n = await raw(s.port, 'GET', '/pin_web_bg.wasm', `If-None-Match: ${w.headers.etag}\r\n`);
    assert.strictEqual(n.status, 304);
    assert.strictEqual(n.body, '');
    assert.strictEqual(n.headers.etag, w.headers.etag);
    const other = await raw(s.port, 'GET', '/pin_web_bg.wasm', 'If-None-Match: "0-0"\r\n');
    assert.strictEqual(other.status, 200);
  } finally {
    await s.stop();
  }
});

test('REQ-WEB-010: binds 127.0.0.1 by default; --host overrides; --coop adds COOP/COEP', async () => {
  const s = await startServer();
  try {
    assert.strictEqual(s.host, '127.0.0.1', s.line);
    assert.strictEqual(s.scheme, 'http');
  } finally {
    await s.stop();
  }
  const h = await startServer(['--host', '0.0.0.0']);
  try {
    assert.strictEqual(h.host, '0.0.0.0', h.line);
    const r = await raw(h.port, 'GET', '/index.html');
    assert.strictEqual(r.status, 200);
  } finally {
    await h.stop();
  }
  const c = await startServer(['--coop']);
  try {
    for (const t of ['/index.html', '/missing']) {
      const r = await raw(c.port, 'GET', t);
      assert.strictEqual(r.headers['cross-origin-opener-policy'], 'same-origin');
      assert.strictEqual(r.headers['cross-origin-embedder-policy'], 'require-corp');
      assertCsp(r, `--coop ${t}`);
    }
  } finally {
    await c.stop();
  }
});

test('REQ-WEB-010: path traversal is refused and nothing outside the root is served', async () => {
  const s = await startServer();
  try {
    const abs = encodeURI(path.join(base, 'secret.txt').split(path.sep).join('/'));
    const variants = [
      '/../secret.txt', '/../../secret.txt', '/sub/../../secret.txt', '//../secret.txt',
      '/%2e%2e/secret.txt', '/%2E%2E/secret.txt', '/.%2e/secret.txt', '/%2e./secret.txt',
      '/..%2fsecret.txt', '/..%2Fsecret.txt', '/sub%2f..%2f..%2fsecret.txt',
      '/%252e%252e/secret.txt', '/%252e%252e%252fsecret.txt',
      '/..%5csecret.txt', '/..\\secret.txt', '/sub\\..\\..\\secret.txt', '/%5c..%5csecret.txt',
      '/%00', '/index.html%00', '/index.html%00.txt', '/%2e%2e%00/secret.txt',
      `/${abs}`, `/${abs.replace(/^\//, '')}`, `//${abs}`, '/C:/secret.txt', '/c:%5csecret.txt',
      '/index.html::$DATA', '/.', '/./index.html', '/sub/.', '/%2e',
      'http://127.0.0.1/../secret.txt', '*', '../secret.txt', '%2e%2e/secret.txt',
    ];
    if (haveSymlink) variants.push('/link.txt', '/linkdir/secret.txt');
    for (const v of variants) {
      const r = await raw(s.port, 'GET', v);
      assert.ok([400, 403, 404].includes(r.status), `${JSON.stringify(v)} -> ${r.status}`);
      assert.ok(!r.body.includes(SENTINEL), `${JSON.stringify(v)} served the file outside the root`);
      assertCsp(r, v);
    }
    // A raw NUL byte in the request line (the HTTP parser rejects it).
    const nul = await raw(s.port, 'GET', '/index.html\u0000/../../secret.txt');
    assert.strictEqual(nul.status, 400);
    assert.ok(!nul.body.includes(SENTINEL));
    // The server is still up and serves inside the root.
    assert.strictEqual((await raw(s.port, 'GET', '/index.html')).status, 200);
  } finally {
    await s.stop();
  }
});

test('REQ-WEB-010: bounded seeded random request paths never escape the root (R11)', async () => {
  const s = await startServer();
  try {
    let x = 0x9e3779b9;
    const rnd = (n) => {
      x ^= x << 13; x >>>= 0; x ^= x >>> 17; x ^= x << 5; x >>>= 0;
      return x % n;
    };
    const parts = ['/', '.', '..', '%2e', '%2E', '%2f', '%2F', '%5c', '%5C', '\\', '%00', '%25', '%',
      'secret.txt', 'sub', 'index.html', ':', 'C:', '%3a', '~', 'a', '%252e', '//', ';', '?', '#', '%zz'];
    for (let i = 0; i < 400; i++) {
      let t = '/';
      const n = 1 + rnd(10);
      for (let k = 0; k < n; k++) t += parts[rnd(parts.length)];
      const r = await raw(s.port, 'GET', t);
      assert.ok([200, 400, 403, 404].includes(r.status), `${JSON.stringify(t)} -> ${r.status}`);
      assert.ok(!r.body.includes(SENTINEL), `${JSON.stringify(t)} served the file outside the root`);
      assertCsp(r, t);
    }
    // Random bytes as the request target (printable, bounded): the server answers and survives.
    for (let i = 0; i < 100; i++) {
      let t = '/';
      const n = 1 + rnd(40);
      for (let k = 0; k < n; k++) t += String.fromCharCode(33 + rnd(94));
      const r = await raw(s.port, 'GET', t);
      assert.ok(!r.body.includes(SENTINEL), `${JSON.stringify(t)} served the file outside the root`);
    }
    assert.strictEqual((await raw(s.port, 'GET', '/index.html')).status, 200);
  } finally {
    await s.stop();
  }
});

test('REQ-WEB-010: path.sep containment holds under Windows and POSIX path rules', () => {
  const cases = [
    [path.win32, 'C:\\srv\\dist'],
    [path.posix, '/srv/dist'],
  ];
  for (const [p, r] of cases) {
    const ok = serve.resolveRequestPath(r, '/webgpu/pin_web_bg.wasm', p);
    assert.strictEqual(ok.path, p.join(r, 'webgpu', 'pin_web_bg.wasm'));
    assert.strictEqual(serve.resolveRequestPath(r, '/', p).path, r);
    for (const t of ['/../x', '/%2e%2e/x', '/..%5cx', '/a\\..\\..\\x', '/C:/x', '/c:%5cx', '/%00', '/a/%2e/b', 'x', '/%zz']) {
      const res = serve.resolveRequestPath(r, t, p);
      assert.ok(res.status === 400 || res.status === 403, `${p === path.win32 ? 'win32' : 'posix'} ${t}`);
    }
    // A sibling directory that shares the root's prefix is outside.
    assert.strictEqual(serve.inside(r, r + '-evil' + p.sep + 'x', p), false);
    assert.strictEqual(serve.inside(r, r + p.sep + 'x', p), true);
  }
});

test('REQ-WEB-010: --results accepts a POST, writes it and bounds the body size', async () => {
  const file = path.join(base, 'results.jsonl');
  const s = await startServer(['--results', file, '--max-body', '1024']);
  try {
    const r = await raw(s.port, 'POST', '/__results', 'Content-Type: application/json\r\n', '{"page":"t","pass":true}');
    assert.strictEqual(r.status, 204);
    assertCsp(r, 'results 204');
    assert.strictEqual(fs.readFileSync(file, 'utf8'), '{"page":"t","pass":true}\n');
    const big = await raw(s.port, 'POST', '/__results', '', 'x'.repeat(4096));
    assert.strictEqual(big.status, 413);
    assertCsp(big, 'results 413');
    assert.strictEqual(fs.readFileSync(file, 'utf8'), '{"page":"t","pass":true}\n', 'oversized body not written');
    // Chunked upload above the bound (no Content-Length) is refused too.
    const chunked = await raw(s.port, 'POST', '/__results', `Transfer-Encoding: chunked\r\n\r\n${(2048).toString(16)}\r\n${'y'.repeat(2048)}\r\n0\r\n`);
    assert.ok([413, 0].includes(chunked.status), `chunked -> ${chunked.status}`);
    assert.strictEqual(fs.readFileSync(file, 'utf8'), '{"page":"t","pass":true}\n');
    // Only POST /__results is accepted.
    assert.strictEqual((await raw(s.port, 'POST', '/index.html', '', '{}')).status, 405);
  } finally {
    await s.stop();
  }
});

test('REQ-WEB-010: --tls serves HTTPS with the same headers (self-signed certificate)', async (t) => {
  const have = spawnSync('openssl', ['version'], { encoding: 'utf8' });
  if (have.error || have.status !== 0) {
    if (process.env.KHZ_WEB_REQUIRE_NETWORK === '1') assert.fail('openssl not available (KHZ_WEB_REQUIRE_NETWORK=1)');
    console.log('SKIPPED serve --tls: openssl not available');
    t.skip('openssl not available');
    return;
  }
  const cert = path.join(base, 'cert.pem');
  const key = path.join(base, 'key.pem');
  const g = spawnSync('openssl', ['req', '-x509', '-newkey', 'rsa:2048', '-nodes', '-keyout', key, '-out', cert,
    '-days', '1', '-subj', '/CN=127.0.0.1'], { encoding: 'utf8' });
  assert.strictEqual(g.status, 0, g.stderr);
  const s = await startServer(['--tls', cert, key]);
  try {
    assert.strictEqual(s.scheme, 'https');
    const https = require('node:https');
    const r = await new Promise((resolve, reject) => {
      const req = https.request({ host: '127.0.0.1', port: s.port, path: '/pin_web_bg.wasm', ca: fs.readFileSync(cert),
        checkServerIdentity: () => undefined }, (res) => {
        res.resume();
        res.on('end', () => resolve(res));
      });
      req.on('error', reject);
      req.end();
    });
    assert.strictEqual(r.statusCode, 200);
    assert.strictEqual(r.headers['content-type'], 'application/wasm');
    assert.strictEqual(r.headers['content-security-policy'], CSP);
    assert.strictEqual(r.headers['cross-origin-opener-policy'], undefined);
    assert.strictEqual(r.headers['cross-origin-embedder-policy'], undefined);
  } finally {
    await s.stop();
  }
});

test('serve.cjs: bad command lines exit 2 (bounded malformed input)', () => {
  for (const args of [['--host'], ['--tls', 'a'], [root, 'notaport'], [root, '70000'], [root, '1', 'extra'], ['--bogus'],
    ['--max-body', '-1']]) {
    const r = spawnSync(process.execPath, [SERVE, ...args], { encoding: 'utf8', timeout: 10000 });
    assert.strictEqual(r.status, 2, `${args.join(' ')}: ${r.stderr}`);
  }
  const missing = spawnSync(process.execPath, [SERVE, path.join(base, 'no-such-dir'), '0'], { encoding: 'utf8', timeout: 10000 });
  assert.strictEqual(missing.status, 1);
});
