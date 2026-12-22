#!/usr/bin/env node
// Stage only the existing modules and one table. Never publish the checkout.
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const {createHash} = require('node:crypto');
const {parseArgs} = require('node:util');
const {start} = require('../web/serve.cjs');

function stage(dist, revision, dest) {
  if (!/^[0-9a-f]{7,40}$/i.test(revision ?? '')) throw Error('Pass --revision with the commit used to build the distribution');
  const hashes = {};
  function asset(name) {
    const data = fs.readFileSync(path.join(dist, name));
    if (!data.length) throw Error('Empty asset: ' + name);
    hashes[name] = createHash('sha256').update(data).digest('hex');
    fs.mkdirSync(path.dirname(path.join(dest, name)), {recursive: true});
    fs.writeFileSync(path.join(dest, name), data, {flag: 'wx'});
  }
  asset('tables/sky_deck.pinbundle');
  const backends = ['webgpu', 'webgl'].filter(mode => fs.existsSync(path.join(dist, mode)));
  if (!backends.length) throw Error('No webgpu or webgl build in ' + dist);
  for (const mode of backends) {
    asset(mode + '/pin_web.js');
    asset(mode + '/pin_web_bg.wasm');
  }
  fs.copyFileSync(path.resolve(__dirname, '../../crates/pin_web/www/ball.svg'), path.join(dest, 'ball.svg'), fs.constants.COPYFILE_EXCL);
  for (const file of ['index.html', 'style.css', 'bench.mjs', 'stats.mjs']) {
    fs.copyFileSync(path.join(__dirname, file), path.join(dest, file), fs.constants.COPYFILE_EXCL);
  }
  fs.writeFileSync(path.join(dest, 'build.json'), JSON.stringify({revision, hashes, backends}), {flag: 'wx'});
}

async function main() {
  const {values} = parseArgs({options: {
    dist: {type: 'string', default: 'target/web/dist'},
    revision: {type: 'string'}, port: {type: 'string', default: '8791'},
    export: {type: 'string'},
  }});
  const port = Number(values.port);
  if (!Number.isInteger(port) || port < 0 || port > 65535) throw Error('Invalid port');
  const root = values.export ? path.resolve(values.export) : fs.mkdtempSync(path.join(os.tmpdir(), 'khz-bench-'));
  if (values.export) fs.mkdirSync(root); // Require a new directory.
  else process.on('exit', () => fs.rmSync(root, {recursive: true, force: true}));
  stage(path.resolve(values.dist), values.revision, root);
  if (values.export) return console.log('Static benchmark written to ' + root);
  const {server, url} = await start({root, port, host: '127.0.0.1'});
  for (const signal of ['SIGINT', 'SIGTERM']) process.once(signal, () => server.close());
  console.log('Open ' + url + ' in the target browser. Ctrl+C stops serving.');
}

module.exports = {stage};
if (require.main === module) main().catch(error => { console.error(error.message); process.exitCode = 1; });
