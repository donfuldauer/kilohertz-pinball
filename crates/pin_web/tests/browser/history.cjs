// REQ-WEB-015, REQ-CAM-005. Opt in with PIN_WEB_CAMERA_HISTORY=1 in the
// Chromium player suite. Draw each fixed tick twice: only the first image
// can include motion from the previous camera. No wall-time input.
const assert = require('node:assert/strict');

module.exports = async function history(browser, url, mode) {
  const page = await browser.newPage();
  try {
    await page.goto(url + 'test/media.html');
    const records = await page.evaluate(async mode => {
      const canvas = document.querySelector('canvas');
      const api = await import('../' + mode + '/pin_web.js');
      await api.default();
      const game = await api.create_game(canvas);
      const status = game.self_test();
      if (!game.allowed()) throw Error(status);
      const response = await fetch('../tables/apex_circuit.pinbundle');
      if (!response.ok) throw Error('Apex Circuit unavailable');
      game.load(new Uint8Array(await response.arrayBuffer()), false);
      game.visible(false, 0);
      game.visible(true, 0);
      const target = document.createElement('canvas');
      const copy = target.getContext('2d', {willReadFrequently: true});
      function advance(tick) {
        for (let i = 0; i < 100 && game.tick() < tick; ++i) {
          game.step(Math.min(tick, game.tick() + 10));
        }
        if (game.tick() !== tick) throw Error('simulation stalled at ' + game.tick());
      }
      async function read(width, preset, quality) {
        const height = 300;
        for (let frame = 0; frame < 600; ++frame) {
          if (game.draw(width, height, preset, quality, false)) {
            // Copy the presented canvas in this task (WebGL need not retain it).
            target.width = width;
            target.height = height;
            copy.drawImage(canvas, 0, 0);
            return copy.getImageData(0, 0, width, height).data;
          }
          await new Promise(requestAnimationFrame);
        }
        throw Error('camera frame never submitted');
      }
      const records = {};
      // A covered playfield must retain the moving ball’s tag beneath
      // its glass. Checking final pixels catches lost coverage even when
      // post uniforms still contain the correct camera displacement.
      async function pair(label, tick, preset, quality, width = 450) {
        advance(tick);
        const a = await read(width, preset, quality);
        const b = await read(width, preset, quality);
        let changed = 0, visible = 0;
        for (let i = 0; i < a.length; i += 4) {
          if (a[i] > 40 && b[i] > 40) visible++;
          const delta = Math.max(Math.abs(a[i] - b[i]), Math.abs(a[i+1] - b[i+1]),
            Math.abs(a[i+2] - b[i+2]));
          if (delta > 5) changed++;
        }
        if (visible < width * 10) throw Error(label + ' blank playfield');
        records[label] = changed;
      }
      game.input('start', true, 1);
      advance(100);
      game.input('start', false, 100);
      game.input('launch', true, 500);
      advance(550);
      game.input('launch', false, 550);
      // Standard to Follow Close as the ball leaves the shooter, track
      // it across the playfield, resize, change quality, ease back out.
      await pair('first', 1100, 0, 1);
      await pair('mediumBlend', 1200, 7, 1);
      await pair('settle', 1560, 7, 1);
      await pair('mediumTrack', 1650, 7, 1);
      await pair('resize', 1740, 7, 1, 525);
      await pair('rebuild', 1800, 7, 2, 525);
      await pair('highTrack', 1890, 7, 2, 525);
      await pair('highBlend', 1980, 0, 2, 525);
      return records;
    }, mode);
    console.log(mode, 'camera-history changed pixels', records);
    for (const label of ['first', 'resize', 'rebuild']) {
      assert.equal(records[label], 0, mode + ' cut ' + label);
    }
    for (const label of ['mediumBlend', 'mediumTrack', 'highTrack', 'highBlend']) {
      assert.ok(records[label] > 0, mode + ' lost camera motion during ' + label);
    }
  } finally {
    await page.close();
  }
};
