import {controls, profiles, qualities, sizes, snapshotTick, stats, timing, validate} from './stats.mjs';

const byId = id => document.getElementById(id);
const query = new URLSearchParams(location.search);
const profile = query.get('smoke') === '1' ? 'smoke' : 'standard';
const plan = profiles[profile];
const urls = [];
const api = byId('backend'), size = byId('size');
function status(state, message) {
  byId('status').dataset.state = state;
  byId('status').textContent = message;
}
function fail(message) { throw Error(message); }
async function fetchOK(path) {
  const response = await fetch(path, {cache: 'no-store'});
  if (!response.ok) fail(path + ' returned HTTP ' + response.status);
  return response;
}

function watch(canvas, signal) {
  const original = [innerWidth, innerHeight, devicePixelRatio].join('/');
  let problem = null;
  const reject = why => { problem ??= why; };
  const listen = (target, event, why) =>
    target.addEventListener(event, () => reject(why), {signal});
  listen(window, 'resize', 'Window resized');
  listen(document, 'visibilitychange', 'Visibility changed');
  listen(window, 'pagehide', 'Page hidden');
  listen(canvas, 'webglcontextlost', 'WebGL2 context lost');
  listen(window, 'error', 'Unhandled page error');
  listen(window, 'unhandledrejection', 'Unhandled promise rejection');
  byId('stop').addEventListener('click', () => reject('Canceled'), {signal});
  return () => {
    if (problem) fail(problem);
    if (document.hidden) fail('Tab hidden');
    if (original !== [innerWidth, innerHeight, devicePixelRatio].join('/')) fail('Size or DPR changed');
  };
}

// Read only the context belonging to the player's canvas. A second adapter
// request could select a different GPU on a hybrid laptop.
function inspect(canvas, backend) {
  const actual = backend === 'webgpu' ? 'webgpu' : 'webgl2';
  const context = canvas.getContext(actual);
  if (!context) fail('Expected ' + actual + ' on the player canvas. Fallback refused.');
  let adapter;
  if (actual === 'webgl2') {
    const ext = context.getExtension('WEBGL_debug_renderer_info');
    adapter = {
      vendor: context.getParameter(ext?.UNMASKED_VENDOR_WEBGL ?? context.VENDOR),
      renderer: context.getParameter(ext?.UNMASKED_RENDERER_WEBGL ?? context.RENDERER),
      version: context.getParameter(context.VERSION),
    };
  } else {
    const info = context.getConfiguration?.()?.device?.adapterInfo;
    adapter = info ? {vendor: info.vendor, architecture: info.architecture,
      device: info.device, description: info.description, fallback: info.isFallbackAdapter}
      : {description: 'Device adapter info unavailable'};
  }
  const software = /swiftshader|llvmpipe|lavapipe|software|basic render driver|warp\b/i.test(JSON.stringify(adapter));
  const classification = software ? 'software renderer' :
    adapter.fallback ? 'fallback adapter' : 'hardware unverified';
  return {actual, adapter, classification, check(width, height) {
    if (canvas.width !== width || canvas.height !== height ||
        (actual === 'webgl2' && (context.isContextLost() ||
          context.drawingBufferWidth !== width || context.drawingBufferHeight !== height))) {
      fail('Drawable lost, resized or clamped');
    }
  }};
}

function frame(check) {
  return new Promise((resolve, reject) => {
    const timeout = setTimeout(() => {
      cancelAnimationFrame(request);
      reject(Error('No animation callback for 15 seconds'));
    }, 15000);
    const request = requestAnimationFrame(t => {
      clearTimeout(timeout);
      try { check(); resolve(t); } catch (error) { reject(error); }
    });
  });
}

async function capture(canvas) {
  // Copy within the submitting callback before the presentation buffer
  // expires. PNG encoding and readback are outside the timed interval.
  const copy = document.createElement('canvas');
  copy.width = canvas.width;
  copy.height = canvas.height;
  const ctx = copy.getContext('2d');
  ctx.drawImage(canvas, 0, 0);
  const pixels = ctx.getImageData(0, 0, copy.width, copy.height).data;
  let min = 255, max = 0;
  for (let i = 0; i < pixels.length; i += 128) {
    min = Math.min(min, pixels[i]);
    max = Math.max(max, pixels[i]);
  }
  if (max - min < 12) fail('Blank scene capture');
  const png = await new Promise(resolve => copy.toBlob(resolve, 'image/png'));
  if (!png) fail('PNG encoding failed');
  return png;
}

async function measure({game, bytes, width, height, report, canvas, check, png}, quality, repeat) {
  status('running', report.actual + ' · ' + quality + ' · Run ' + repeat + ' of ' + plan.repeats + ' · Preparing scene');
  const title = game.load(bytes, false);
  if (title !== 'Sky Deck') fail('Unexpected table: ' + title);
  game.visible(false, 0);
  game.visible(true, 0);
  // Keep a bounded lookahead below the 1,024-event page queue.
  let next = 0;
  function feed(until) {
    while (next < report.controls.length && report.controls[next][2] <= until) {
      game.input(...report.controls[next++]);
    }
  }
  feed(snapshotTick);
  const draw = () => game.draw(width, height, 0, qualities.indexOf(quality), true);
  const start = performance.now();
  // Feed the simulation in small 1 ms-clock chunks so even slow machines
  // reach the same screenshot tick without triggering the 50-tick clamp.
  let yieldAt = start;
  while (game.tick() < snapshotTick) {
    if (performance.now() - yieldAt > 100) {
      await frame(check);
      yieldAt = performance.now();
    }
    if (performance.now() - start > 30000) fail('Scene setup stalled');
    game.step(Math.min(snapshotTick, game.tick() + 5));
  }
  let origin;
  do {
    origin = await frame(check);
    if (performance.now() - start > 60000) fail('No first draw');
  } while (!draw());
  if (game.tick() !== snapshotTick) fail('Snapshot tick mismatch');
  if (repeat === 1) png.set(quality, await capture(canvas));
  check();
  origin = await frame(check);
  const samples = [];
  let warmupMs = 0, successes = 0;
  status('running', report.actual + ' · ' + quality + ' · Run ' + repeat + ' of ' + plan.repeats + ' · Warming up');
  for (;;) {
    const rafMs = await frame(check);
    const elapsed = rafMs - origin;
    if (elapsed > plan.warmupMs + plan.measureMs + (profile === 'smoke' ? 60000 : 15000)) fail('Incomplete measurement');
    feed(snapshotTick + elapsed + 2000);
    const before = performance.now();
    const slow = game.step(snapshotTick + elapsed);
    const drawn = draw();
    const hostMs = performance.now() - before;
    check();
    if (!samples.length) {
      if (elapsed < plan.warmupMs || !drawn) continue;
      warmupMs = elapsed;
      status('running', report.actual + ' · ' + quality + ' · Run ' + repeat + ' of ' + plan.repeats + ' · Measuring');
    }
    samples.push({rafMs, hostMs, drawn, tick: game.tick(), slow});
    if (drawn && ++successes > plan.minIntervals && elapsed - warmupMs >= plan.measureMs) break;
  }
  return {quality, repeat, warmupMs, samples, size: report.size, actual: report.actual,
    dpr: devicePixelRatio, hidden: document.hidden, resized: false, score: game.score(),
    summary: stats([samples])};
}

function download(name, blob, label) {
  const a = document.createElement('a');
  a.href = URL.createObjectURL(blob);
  urls.push(a.href);
  a.download = name;
  a.textContent = label;
  byId('downloads').append(a);
}

function results(report, png) {
  const stem = ['sky-deck', report.revision.slice(0, 10), report.actual, report.size, report.profile].join('-');
  byId('rows').replaceChildren();
  download(stem + '.json', new Blob([JSON.stringify(report)], {type: 'application/json'}), 'Trace + summary');
  for (const quality of qualities) {
    const {meanFps, frameMs, missed} = report.summary[quality];
    const tr = document.createElement('tr');
    for (const value of [quality, ...[meanFps, frameMs.p50, frameMs.p95, frameMs.p99].map(x => x.toFixed(2)), missed]) {
      const td = document.createElement('td');
      td.textContent = value;
      tr.append(td);
    }
    byId('rows').append(tr);
    download(stem + '-' + quality + '.png', png.get(quality), quality + ' PNG');
  }
  byId('results').hidden = false;
}

async function run(build) {
  byId('results').hidden = true;
  byId('downloads').replaceChildren();
  urls.splice(0).forEach(url => URL.revokeObjectURL(url));
  api.disabled = size.disabled = byId('run').disabled = true;
  byId('stop').disabled = false;
  byId('adapter').textContent = '';
  const canvas = byId('view').cloneNode(false);
  byId('view').replaceWith(canvas);
  const lifetime = new AbortController();
  const active = watch(canvas, lifetime.signal);
  let game;
  try {
    active();
    const backend = api.value;
    if (!build.backends.includes(backend)) fail('Requested build is absent: ' + backend);
    if (backend === 'webgpu' && !navigator.gpu) fail('WebGPU unavailable in this browser');
    const [width, height] = size.value.split('x').map(Number);
    canvas.width = width;
    canvas.height = height;
    status('running', 'Initializing ' + backend + '…');
    const glue = await import('./' + backend + '/pin_web.js');
    await glue.default();
    glue.install_panic_hook();
    game = await glue.create_game(canvas);
    const context = inspect(canvas, backend);
    const {actual, adapter, classification} = context;
    const check = () => { active(); context.check(width, height); };
    check();
    byId('adapter').textContent = [actual, classification, ...Object.values(adapter).filter(Boolean)].join(' · ');
    const selfTest = game.self_test();
    if (!selfTest.startsWith('selftest PASS')) fail(selfTest);
    const bytes = new Uint8Array(await (await fetchOK('tables/sky_deck.pinbundle')).arrayBuffer());
    const report = {
      schema: 1, started: new Date().toISOString(), revision: build.revision, hashes: build.hashes,
      profile, plan, backend, actual, adapter, classification, selfTest, timing,
      browser: navigator.userAgent, brands: navigator.userAgentData?.brands, platform: navigator.platform,
      dpr: devicePixelRatio, viewport: [innerWidth, innerHeight], size: size.value,
      camera: 'Standard', pip: true, table: 'sky_deck', snapshotTick, controls: controls(), runs: [],
    };
    const png = new Map();
    for (const quality of qualities) {
      for (let i = 1; i <= plan.repeats; i++) {
        check();
        report.runs.push(await measure({game, bytes, width, height, report, canvas, check, png}, quality, i));
      }
    }
    check();
    report.summary = validate(report);
    results(report, png);
    status('done', profile + ' complete · ' + actual + ' · ' + classification + ' · Save the results below.');
  } catch (error) {
    status('error', api.value + ' run rejected · ' + String(error));
  } finally {
    lifetime.abort();
    api.disabled = byId('run').disabled = false;
    size.disabled = profile === 'smoke';
    byId('stop').disabled = true;
    game?.free();
  }
}

async function setup() {
  if (!isSecureContext) fail('Use loopback or trusted HTTPS.');
  const build = await (await fetchOK('build.json')).json();
  byId('revision').textContent = build.revision.slice(0, 10);
  if (query.has('backend')) {
    api.value = query.get('backend');
    if (!api.value) fail('Expected backend=webgpu or backend=webgl');
  }
  for (const value of profile === 'smoke' ? ['640x360'] : sizes) {
    size.add(new Option(value.replace('x', ' × '), value));
  }
  size.disabled = profile === 'smoke';
  status('ready', profile === 'smoke' ? 'Smoke test only · 2 short runs per quality' :
    '3 runs per quality · 2 s warm-up + 20 s measured · Allow at least four minutes.');
  byId('run').disabled = false;
  byId('run').onclick = () => run(build);
}
setup().catch(error => status('error', String(error)));
