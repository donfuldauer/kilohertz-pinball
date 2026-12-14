import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import os from 'node:os';
import tools from './serve.cjs';

test('stage a partial release into a dedicated folder and reject missing assets', t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), 'khz-stage-'));
  t.after(() => fs.rmSync(root, {recursive: true, force: true}));
  const dist = path.join(root, 'dist');
  for (const name of ['webgl/pin_web.js', 'webgl/pin_web_bg.wasm', 'tables/sky_deck.pinbundle', 'other.txt']) {
    fs.mkdirSync(path.dirname(path.join(dist, name)), {recursive: true});
    fs.writeFileSync(path.join(dist, name), 'abc');
  }
  const out = path.join(root, 'served');
  assert.throws(() => tools.stage(dist, 'main', out), /revision/);
  tools.stage(dist, '123abcd', out);
  const info = JSON.parse(fs.readFileSync(path.join(out, 'build.json'), 'utf8'));
  assert.deepEqual(info.backends, ['webgl']);
  assert.equal(info.hashes['webgl/pin_web_bg.wasm'], 'ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad');
  assert.ok(!fs.existsSync(path.join(out, 'other.txt')));
  assert.ok(!fs.existsSync(path.join(dist, 'index.html')));
  assert.throws(() => tools.stage(dist, '123abcd', out), /EEXIST/);
  fs.unlinkSync(path.join(dist, 'webgl/pin_web_bg.wasm'));
  assert.throws(() => tools.stage(dist, '123abcd', path.join(root, 'bad')), /pin_web_bg.wasm/);
});
