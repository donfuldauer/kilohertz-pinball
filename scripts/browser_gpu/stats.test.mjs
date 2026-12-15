// #463 REQ-VIS-005, REQ-WEB-013, REQ-WEB-015. Deterministic synthetic
// timing tests only. These data are never distributed as measurements.
import test from 'node:test';
import assert from 'node:assert/strict';
import {controls, qualities, snapshotTick, stats, timing, validate} from './stats.mjs';

const sample = (rafMs, drawn = true, hostMs = 2) =>
  ({rafMs, hostMs, drawn, tick: snapshotTick + rafMs, slow: false});

test('draw gaps include backpressure and exclude between-run idle time', () => {
  const first = [sample(5), sample(15, false, 1), sample(35, true, 8), sample(55)];
  first[1].slow = true;
  const totals = stats([first, [sample(8000), sample(8010)]]);
  assert.deepEqual(totals, {
    callbacks: 6, draws: 5, missed: 1, slowCallbacks: 1, intervals: 3, elapsedMs: 60,
    meanFps: 50, frameMs: {p50: 20, p95: 30, p99: 30}, hostMs: {p50: 2, p95: 8, p99: 8},
  });
});

test('nearest-rank tails use interval count, no interpolation or off-by-one', () => {
  const rows = [sample(0)];
  for (let dt = 100; dt > 0; dt--) rows.push(sample(rows.at(-1).rafMs + dt));
  assert.deepEqual(stats([rows]).frameMs, {p50: 50, p95: 95, p99: 99});
});

test('refuse missing endpoints, bad clocks, invalid ticks and malformed flag values', () => {
  for (const bad of [[], [sample(1)], [sample(0, false), sample(1)],
    [sample(0), sample(1, false)], [sample(0), sample(0)], [sample(2), sample(1)],
    [sample(0), sample(Infinity)], [sample(0), sample(2, 1)],
    [sample(0), sample(1, true, NaN)], [sample(5), {...sample(8), tick: 1}]]) {
    assert.throws(() => stats([bad]));
  }
  assert.throws(() => stats([]));
});

function fixture() {
  return {
    profile: 'smoke', backend: 'webgl', actual: 'webgl2', size: '640x360', dpr: 2,
    browser: 'test', selfTest: 'selftest PASS', revision: 'abcdef0', adapter: {},
    table: 'sky_deck', camera: 'Standard', snapshotTick, controls: controls(), timing,
    runs: qualities.flatMap(quality => [1, 2].map(repeat => ({
      quality, repeat, actual: 'webgl2', dpr: 2, size: '640x360', warmupMs: 300,
      hidden: false, resized: false, samples: [0, 100, 300, 600].map(t => sample(t)),
    }))),
  };
}

test('all six smoke windows required, smoke cannot be relabeled as a benchmark', () => {
  assert.equal(validate(fixture()).High.meanFps, 5);
  for (const change of [
    r => r.runs.pop(), r => r.profile = 'standard', r => r.profile = 'unknown',
    r => r.backend = 'webgpu', r => r.actual = 'webgpu', r => r.snapshotTick++,
    r => r.runs[0].quality = 'Medium', r => r.runs[1].repeat = 1,
    r => r.runs[0].hidden = true, r => r.runs[2].resized = true, r => r.runs[3].dpr = 1,
    r => r.runs[4].size = '1280x720', r => r.runs[5].warmupMs = 299,
    r => r.runs[4].samples[3].rafMs = 599, r => r.runs[2].samples[1].drawn = false,
    r => r.runs[3].samples.forEach(s => s.tick = snapshotTick), r => r.controls.pop(),
  ]) {
    const data = fixture();
    change(data);
    assert.throws(() => validate(data), String(change));
  }
});

test('warm start mirrors Sky Deck 305 ms button timing and fits the player queue', () => {
  const events = controls();
  const initial = events.filter(e => e[2] <= snapshotTick);
  assert.ok(initial.length < 1024 && initial.length > 500);
  assert.equal(snapshotTick, 16900);
  assert.deepEqual(events.filter(e => e[0] === 'left_flipper').slice(0, 4), [
    ['left_flipper', true, 39], ['left_flipper', false, 77],
    ['left_flipper', true, 344], ['left_flipper', false, 382],
  ]);
  assert.deepEqual(initial.slice(0, 4), [
    ['start', true, 10], ['left_flipper', true, 39], ['start', false, 40], ['left_flipper', false, 77],
  ]);
  assert.deepEqual(events.filter(e => e[0] === 'launch').slice(0, 3), [
    ['launch', true, 1600], ['launch', false, 1630], ['launch', true, 4100],
  ]);
  for (let i = 1; i < events.length; i++) assert.ok(events[i][2] >= events[i - 1][2]);
});
