// D30, REQ-WEB-015/016. Run WebGPU first and WebGL2 second in one Node
// process. The two artifacts may use separate pages or browser contexts.
const assert = require('node:assert/strict');
const webgpu = new Map();
const width = 640;
const height = 360;

function checkScene(label, pixels) {
  assert.equal(pixels.length, width * height * 4, label + ' RGBA8 size');
  // Standard camera: sample the center strip containing the cabinet, playfield,
  // lamps and moving parts. A blank canvas or a solid clear color fails even
  // if the reference suffered the same problem.
  let sum = 0, squares = 0, count = 0;
  for (let y = 60; y < 340; ++y) {
    for (let x = 280; x < 360; ++x) {
      const i = 4 * (y * width + x);
      const luma = 0.299 * pixels[i] + 0.587 * pixels[i + 1] + 0.114 * pixels[i + 2];
      sum += luma;
      squares += luma * luma;
      ++count;
    }
  }
  const deviation = Math.sqrt(squares / count - (sum / count) ** 2);
  assert.ok(deviation > 10, label + ' missing playfield detail, luma SD ' + deviation);
}

function compare(a, b) {
  let sum = 0, peak = 0, changed = 0, aboveTwo = 0, aboveEight = 0;
  for (let i = 0; i < a.length; i += 4) {
    let max = 0;
    for (let c = 0; c < 3; ++c) {
      const delta = Math.abs(a[i + c] - b[i + c]);
      sum += delta;
      max = Math.max(max, delta);
    }
    peak = Math.max(peak, max);
    changed += Number(max > 0);
    // S3 §5.2 reports px_gt_2. Keep every changed pixel visible too.
    aboveTwo += Number(max > 2);
    aboveEight += Number(max > 8);
  }
  return {mean: sum / (width * height * 3), aboveTwo, aboveEight, peak, changed};
}

function matchesS3(pair) {
  return pair.aboveTwo <= 4 && pair.peak <= 26;
}

module.exports = async function reference(page, mode) {
  assert.ok(mode === 'webgpu' || mode === 'webgl');
  for (const name of ['apex_circuit', 'sky_deck', 'feature_lab']) {
    const capture = await page.evaluate(async ({mode, name}) => {
      const module = await import('./' + mode + '/pin_web.js?instance=1');
      async function bytes(suffix) {
        const response = await fetch('/test/bundles/' + name + suffix);
        if (!response.ok) throw Error('missing ' + name + suffix + ': ' + response.status);
        return new Uint8Array(await response.arrayBuffer());
      }
      function base64(data) {
        let result = '';
        for (let i = 0; i < data.length; i += 16384) {
          result += String.fromCharCode(...data.subarray(i, i + 16384));
        }
        return btoa(result);
      }
      const canvas = document.createElement('canvas');
      canvas.width = 640;
      canvas.height = 360;
      const pixels = await module.render_reference(canvas, await bytes('_lua.zip'));
      return {frame: base64(pixels), native: base64(await bytes('.rgba'))};
    }, {mode, name});
    const frame = Buffer.from(capture.frame, 'base64');
    const native = Buffer.from(capture.native, 'base64');
    checkScene(mode + ' ' + name, frame);
    checkScene('native ' + name, native);
    const result = compare(frame, native);
    console.log({name, mode, vsNative: result});
    assert.ok(result.mean <= 0.5 && result.aboveEight <= width * height / 100,
      mode + ' ' + name + ' diverged from lavapipe');
    if (mode === 'webgpu') {
      webgpu.set(name, frame);
    } else {
      assert.ok(webgpu.has(name), 'WebGPU reference required before WebGL2');
      const pair = compare(frame, webgpu.get(name));
      console.log({name, mode, vsWebGPU: pair});
      assert.ok(matchesS3(pair), name + ' WebGL2 diverged from WebGPU');
    }
  }
};

module.exports.compare = compare;
module.exports.matchesS3 = matchesS3;
