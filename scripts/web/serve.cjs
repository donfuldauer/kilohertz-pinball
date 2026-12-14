#!/usr/bin/env node
// Local static server for the browser version (#178 KP-084; D43, REQ-WEB-010, design W20).
//
// usage: node scripts/web/serve.cjs [ROOT] [PORT] [--host ADDR] [--tls CERT KEY] [--coop]
//                                   [--results FILE] [--max-body BYTES]
//   ROOT            directory to serve (default target/web/dist)
//   PORT            TCP port (default 8790; 0 = any free port)
//   --host ADDR     bind address (default 127.0.0.1). On macOS, binding 0.0.0.0 may make the
//                   application firewall ask whether `node` may accept incoming connections.
//   --tls CERT KEY  serve HTTPS with this PEM certificate and key
//   --coop          profiling only: add Cross-Origin-Opener-Policy: same-origin and
//                   Cross-Origin-Embedder-Policy: require-corp (cross-origin isolation, precise
//                   timers). Never needed to play; absent by default.
//   --results FILE  test mode: accept `POST /__results` (CI pages report their results) and
//                   append each body as one line to FILE
//   --max-body N    largest accepted result body in bytes (default 1048576); larger -> 413
//
// Once listening it prints exactly one line on stdout:
//   serve.cjs listening <scheme>://<address>:<port>/ root <ROOT>
// (tests parse the port from it). Every response, errors and HEAD included, carries
//   Content-Security-Policy: default-src 'self'; script-src 'self' 'wasm-unsafe-eval';
//     worker-src 'self'; object-src 'none'; base-uri 'none'; form-action 'none';
//     frame-ancestors 'none'
// and X-Content-Type-Options: nosniff; `.wasm` is served as application/wasm; GET/HEAD get an
// ETag and answer If-None-Match with 304. Request paths are kept inside ROOT: `..` segments
// (also percent-encoded), backslashes, NUL bytes, drive letters / colons and malformed escapes
// are refused (400/403), and a path that resolves (symlinks included) outside ROOT is refused
// (403); the check uses path.sep and path.resolve, so it holds on Linux, macOS and Windows.
// No directory listings. Node 22, built-in modules only (http, fs, path; https only for --tls).
'use strict';

const http = require('http');
const fs = require('fs');
const path = require('path');

const CSP =
  "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'; worker-src 'self'; " +
  "object-src 'none'; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

const MIME = {
  '.wasm': 'application/wasm',
  '.js': 'text/javascript; charset=utf-8',
  '.mjs': 'text/javascript; charset=utf-8',
  '.cjs': 'text/javascript; charset=utf-8',
  '.html': 'text/html; charset=utf-8',
  '.htm': 'text/html; charset=utf-8',
  '.css': 'text/css; charset=utf-8',
  '.json': 'application/json',
  '.map': 'application/json',
  '.txt': 'text/plain; charset=utf-8',
  '.svg': 'image/svg+xml',
  '.png': 'image/png',
  '.ico': 'image/x-icon',
  '.ts': 'text/plain; charset=utf-8',
  '.pinbundle': 'application/octet-stream',
  '.zip': 'application/octet-stream',
  '.bin': 'application/octet-stream',
};

const RESULTS_PATH = '/__results';

function usage(msg) {
  if (msg) process.stderr.write(`serve.cjs: ${msg}\n`);
  process.stderr.write(
    'usage: node scripts/web/serve.cjs [ROOT] [PORT] [--host ADDR] [--tls CERT KEY] [--coop] ' +
      '[--results FILE] [--max-body BYTES]\n',
  );
  process.exit(2);
}

/** Parses the command line (exported for the tests). */
function parseArgs(argv) {
  const o = { root: null, port: null, host: '127.0.0.1', tls: null, coop: false, results: null, maxBody: 1 << 20 };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const need = (n) => {
      if (i + n >= argv.length) usage(`${a} needs ${n} argument(s)`);
    };
    if (a === '--host') { need(1); o.host = argv[++i]; }
    else if (a === '--tls') { need(2); o.tls = { cert: argv[++i], key: argv[++i] }; }
    else if (a === '--coop') o.coop = true;
    else if (a === '--results') { need(1); o.results = argv[++i]; }
    else if (a === '--max-body') {
      need(1);
      o.maxBody = Number(argv[++i]);
      if (!Number.isInteger(o.maxBody) || o.maxBody < 0) usage('--max-body needs a byte count');
    } else if (a === '-h' || a === '--help') usage();
    else if (a.startsWith('--')) usage(`unknown option ${a}`);
    else if (o.root === null) o.root = a;
    else if (o.port === null) {
      if (!/^[0-9]{1,5}$/.test(a) || Number(a) > 65535) usage(`bad port ${a}`);
      o.port = Number(a);
    } else usage(`unexpected argument ${a}`);
  }
  if (o.root === null) o.root = path.join(__dirname, '..', '..', 'target', 'web', 'dist');
  if (o.port === null) o.port = 8790;
  return o;
}

/**
 * True when `p` is `root` or inside it (root is an absolute, resolved path). `pathImpl` is
 * `path` (the host's rules); the tests pass `path.win32` / `path.posix` to check the other OSes.
 */
function inside(root, p, pathImpl = path) {
  if (p === root) return true;
  const base = root.endsWith(pathImpl.sep) ? root : root + pathImpl.sep;
  return p.startsWith(base);
}

/**
 * Maps a request target to a file system path inside `root`, or returns an HTTP status for a
 * refused path. Never decodes twice; every check runs on the decoded segments.
 */
function resolveRequestPath(root, target, pathImpl = path) {
  if (typeof target !== 'string' || !target.startsWith('/')) return { status: 400 };
  let pathname = target;
  const q = pathname.search(/[?#]/);
  if (q >= 0) pathname = pathname.slice(0, q);
  if (pathname.includes('\0')) return { status: 400 };
  let decoded;
  try {
    decoded = decodeURIComponent(pathname);
  } catch {
    return { status: 400 };
  }
  if (decoded.includes('\0')) return { status: 400 };
  // A backslash is a separator on Windows; a colon names a drive or an NTFS stream there.
  if (decoded.includes('\\') || decoded.includes(':')) return { status: 403 };
  const segments = decoded.split('/');
  if (segments.some((s) => s === '..' || s === '.')) return { status: 403 };
  const rel = segments.filter((s) => s !== '').join(pathImpl.sep);
  const full = pathImpl.resolve(root, '.' + pathImpl.sep + rel);
  if (!inside(root, full, pathImpl)) return { status: 403 };
  return { path: full };
}

function baseHeaders(opts) {
  const h = {
    'Content-Security-Policy': CSP,
    'X-Content-Type-Options': 'nosniff',
    'Cache-Control': 'no-cache',
  };
  if (opts.coop) {
    h['Cross-Origin-Opener-Policy'] = 'same-origin';
    h['Cross-Origin-Embedder-Policy'] = 'require-corp';
  }
  return h;
}

function send(req, res, opts, status, extra, body) {
  const h = { ...baseHeaders(opts), ...extra };
  if (body === undefined) body = status === 304 ? '' : `${status} ${http.STATUS_CODES[status] || ''}\n`;
  if (!('Content-Type' in h) && status !== 304) h['Content-Type'] = 'text/plain; charset=utf-8';
  if (status !== 304) h['Content-Length'] = Buffer.byteLength(body);
  res.writeHead(status, h);
  res.end(req.method === 'HEAD' || status === 304 ? undefined : body);
}

function handleResults(req, res, opts) {
  let size = 0;
  const chunks = [];
  let refused = false;
  const declared = Number(req.headers['content-length']);
  if (Number.isFinite(declared) && declared > opts.maxBody) {
    send(req, res, opts, 413, { Connection: 'close' });
    req.destroy();
    return;
  }
  req.on('data', (c) => {
    if (refused) return;
    size += c.length;
    if (size > opts.maxBody) {
      refused = true;
      send(req, res, opts, 413, { Connection: 'close' });
      req.destroy();
      return;
    }
    chunks.push(c);
  });
  req.on('end', () => {
    if (refused) return;
    const body = Buffer.concat(chunks).toString('utf8').replace(/[\r\n]+/g, ' ');
    fs.appendFile(opts.results, body + '\n', (err) => {
      if (err) send(req, res, opts, 500);
      else send(req, res, opts, 204, {}, '');
    });
  });
  req.on('error', () => {});
}

function handle(req, res, opts, root) {
  const method = req.method;
  if (method === 'POST' && opts.results && (req.url === RESULTS_PATH || req.url.startsWith(RESULTS_PATH + '?'))) {
    handleResults(req, res, opts);
    return;
  }
  if (method !== 'GET' && method !== 'HEAD') {
    send(req, res, opts, 405, { Allow: 'GET, HEAD' });
    req.resume();
    return;
  }
  const r = resolveRequestPath(root, req.url);
  if (r.status) {
    send(req, res, opts, r.status);
    return;
  }
  let file = r.path;
  fs.stat(file, (err, st) => {
    if (!err && st.isDirectory()) {
      file = path.join(file, 'index.html');
      fs.stat(file, (err2, st2) => serveFile(err2, st2));
    } else serveFile(err, st);
  });
  function serveFile(err, st) {
    if (err || !st.isFile()) {
      send(req, res, opts, 404);
      return;
    }
    // Symlinks: the real path must stay inside the root too.
    fs.realpath(file, (rerr, real) => {
      if (rerr) {
        send(req, res, opts, 404);
        return;
      }
      if (!inside(root, real)) {
        send(req, res, opts, 403);
        return;
      }
      const etag = `"${st.size.toString(16)}-${Math.floor(st.mtimeMs).toString(16)}"`;
      const type = MIME[path.extname(file).toLowerCase()] || 'application/octet-stream';
      const h = { ...baseHeaders(opts), 'Content-Type': type, ETag: etag };
      const inm = req.headers['if-none-match'];
      if (inm && inm.split(',').map((s) => s.trim()).some((t) => t === etag || t === '*' || t === `W/${etag}`)) {
        res.writeHead(304, h);
        res.end();
        return;
      }
      h['Content-Length'] = st.size;
      if (method === 'HEAD') {
        res.writeHead(200, h);
        res.end();
        return;
      }
      const s = fs.createReadStream(real);
      s.on('error', () => {
        if (!res.headersSent) send(req, res, opts, 500);
        else res.destroy();
      });
      s.on('open', () => res.writeHead(200, h));
      s.pipe(res);
    });
  }
}

/** Starts the server; resolves with { server, url } once listening (exported for tests). */
function start(opts) {
  let root;
  try {
    root = fs.realpathSync(path.resolve(opts.root));
    if (!fs.statSync(root).isDirectory()) throw new Error('not a directory');
  } catch (e) {
    process.stderr.write(`serve.cjs: root ${opts.root}: ${e.message}\n`);
    process.exit(1);
  }
  const listener = (req, res) => {
    try {
      handle(req, res, opts, root);
    } catch {
      if (!res.headersSent) send(req, res, opts, 500);
      else res.destroy();
    }
  };
  let server;
  let scheme = 'http';
  if (opts.tls) {
    const https = require('https');
    server = https.createServer({ cert: fs.readFileSync(opts.tls.cert), key: fs.readFileSync(opts.tls.key) }, listener);
    scheme = 'https';
  } else {
    server = http.createServer(listener);
  }
  // Malformed requests still get the CSP on their 400.
  server.on('clientError', (err, socket) => {
    if (!socket.writable) return;
    const body = '400 Bad Request\n';
    socket.end(
      `HTTP/1.1 400 Bad Request\r\nContent-Security-Policy: ${CSP}\r\nX-Content-Type-Options: nosniff\r\n` +
        `Content-Type: text/plain; charset=utf-8\r\nContent-Length: ${body.length}\r\nConnection: close\r\n\r\n${body}`,
    );
  });
  return new Promise((resolve, reject) => {
    server.once('error', reject);
    server.listen(opts.port, opts.host, () => {
      const a = server.address();
      const host = a.family === 'IPv6' ? `[${a.address}]` : a.address;
      resolve({ server, root, url: `${scheme}://${host}:${a.port}/` });
    });
  });
}

module.exports = { CSP, MIME, parseArgs, resolveRequestPath, inside, start };

if (require.main === module) {
  const opts = parseArgs(process.argv.slice(2));
  start(opts).then(
    ({ root, url }) => {
      process.stdout.write(`serve.cjs listening ${url} root ${root}\n`);
      if (opts.coop) process.stderr.write('serve.cjs: --coop: COOP/COEP headers on (profiling only)\n');
      if (opts.results) process.stderr.write(`serve.cjs: test mode: POST ${RESULTS_PATH} -> ${opts.results}\n`);
    },
    (e) => {
      process.stderr.write(`serve.cjs: ${e.message}\n`);
      process.exit(1);
    },
  );
}
