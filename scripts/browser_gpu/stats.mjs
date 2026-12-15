// Durations are milliseconds. Count only completed draw-to-draw intervals.
// A run begins and ends at a successful submission; never bridge two runs.
export const qualities = ['Low', 'Medium', 'High'];
export const profiles = {
  standard: {repeats: 3, warmupMs: 2000, measureMs: 20000, minIntervals: 30},
  smoke: {repeats: 2, warmupMs: 300, measureMs: 600, minIntervals: 3},
};
export const sizes = ['1920x1080', '3840x2160', '1280x720', '720x1280', '1080x1920'];
export const snapshotTick = 16900;
export const timing = 'requestAnimationFrame timestamps between successful draw submissions; performance.now host time around step + draw (ms)';
// Same button edges and times as crates/pin_app/tests/windows_gpu.
// Integer timestamps land on the terminal edge of that simulation tick.
export function controls() {
  const events = [];
  function press(name, t, duration) {
    events.push([name, true, t], [name, false, t + duration]);
  }
  press('start', 10, 30);
  for (let t = 1600; t < 55000; t += 2500) press('launch', t, 30);
  const keys = ['left_flipper', 'right_flipper', 'left_upper', 'right_upper', 'action'];
  for (let t = 0; t < 55000; t += 305) {
    keys.forEach((key, index) => press(key, t + 39 * (index + 1), 38));
  }
  return events.sort((a, b) => a[2] - b[2]);
}

const finite = x => Number.isFinite(x) && x >= 0;
const check = (ok, why) => { if (!ok) throw Error(why); };

function distribution(ms) {
  const sorted = [...ms].sort((a, b) => a - b);
  const rank = p => sorted[Math.ceil(p * sorted.length) - 1];
  return {p50: rank(.50), p95: rank(.95), p99: rank(.99)};
}

export function stats(windows) {
  const gaps = [], host = [];
  let draws = 0, elapsedMs = 0, slowCallbacks = 0;
  check(Array.isArray(windows) && windows.length, 'Empty run set');
  for (const samples of windows) {
    check(samples.length >= 2 && samples[0].drawn && samples.at(-1).drawn, 'Incomplete submission window');
    let lastDraw, previous;
    for (const s of samples) {
      check(finite(s.rafMs) && finite(s.hostMs) && Number.isSafeInteger(s.tick) && s.tick >= 0 &&
        typeof s.drawn === 'boolean' && typeof s.slow === 'boolean', 'Invalid sample');
      check(!previous || (s.rafMs > previous.rafMs && s.tick >= previous.tick), 'Non-monotonic sample');
      previous = s;
      host.push(s.hostMs);
      if (s.slow) slowCallbacks++;
      if (s.drawn) {
        if (lastDraw !== undefined) gaps.push(s.rafMs - lastDraw);
        lastDraw = s.rafMs;
        draws++;
      }
    }
    elapsedMs += lastDraw - samples[0].rafMs;
  }
  return {callbacks: host.length, draws, missed: host.length - draws, slowCallbacks,
    intervals: gaps.length, elapsedMs, meanFps: 1000 * gaps.length / elapsedMs,
    frameMs: distribution(gaps), hostMs: distribution(host)};
}

export function validate(report) {
  const cfg = Object.hasOwn(profiles, report.profile) && profiles[report.profile];
  check(cfg && report.runs.length === qualities.length * cfg.repeats, 'Incomplete profile');
  check(report.snapshotTick === snapshotTick && report.browser &&
    /^[a-f0-9]{7,40}$/i.test(report.revision ?? '') && report.adapter &&
    report.selfTest?.startsWith('selftest PASS') &&
    JSON.stringify(report.controls) === JSON.stringify(controls()), 'Invalid build or script metadata');
  check((report.backend === 'webgpu' && report.actual === 'webgpu') ||
    (report.backend === 'webgl' && report.actual === 'webgl2'), 'Backend mismatch');
  check(report.profile === 'smoke' ? report.size === '640x360' : sizes.includes(report.size), 'Invalid size');
  check(report.dpr > 0 && finite(report.dpr) && report.camera === 'Standard' &&
    report.table === 'sky_deck' && report.timing === timing, 'Invalid scene');
  const summary = {};
  for (const quality of qualities) {
    const runs = report.runs.filter(r => r.quality === quality);
    check(runs.length === cfg.repeats, 'Incomplete quality');
    runs.forEach((r, i) => {
      const totals = stats([r.samples]);
      check(r.repeat === i + 1 && r.size === report.size && r.actual === report.actual &&
        r.dpr === report.dpr && r.hidden === false && r.resized === false, 'Run conditions changed');
      check(finite(r.warmupMs) && r.warmupMs >= cfg.warmupMs &&
        totals.elapsedMs >= cfg.measureMs && totals.intervals >= cfg.minIntervals &&
        r.samples[0].tick >= snapshotTick && r.samples.at(-1).tick > r.samples[0].tick,
        'Incomplete timing window');
    });
    summary[quality] = stats(runs.map(r => r.samples));
  }
  return summary;
}
