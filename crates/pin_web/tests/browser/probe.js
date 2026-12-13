// Same external module and CSP on all four platforms. No driver script injection.
const name = new URLSearchParams(location.search).get('name');
const report = {name, ua:navigator.userAgent, isolated:window.crossOriginIsolated};
function check(ok, message) { if (!ok) throw Error(message); }
async function bytes(path) {
  const response = await fetch(path);
  check(response.ok, path);
  return new Uint8Array(await response.arrayBuffer());
}

async function mix(forceFallback) {
  const {createWebAudio} = await import('./audio/audio.js');
  const ctx = new OfflineAudioContext(2, 1024, 48000);
  const audio = await createWebAudio(ctx, {
    base:'./audio/', wasmBytes:await bytes('./audio/pin_web_audio.wasm'), forceFallback,
  });
  try {
    check(await audio.register(1, 2, 1, new Float32Array(768).fill(0.5)) === 0, 'register');
    audio.trigger(1, 0.8, 0);
    await audio.prerender(8);
    await audio.stats(); // message barrier before starting offline rendering
    audio.node.connect(ctx.destination);
    const buffer = await ctx.startRendering();
    const data = new Float32Array(2048);
    buffer.copyFromChannel(data.subarray(0,1024), 0);
    buffer.copyFromChannel(data.subarray(1024), 1);
    check(data.every(Number.isFinite) && data.some(x => x !== 0), 'invalid or silent output');
    const hash = new Uint8Array(await crypto.subtle.digest('SHA-256', data));
    return {mode:audio.mode, digest:Array.from(hash).map(x=>x.toString(16).padStart(2,'0')).join('')};
  } finally { audio.close(); }
}

async function test() {
  // REQ-WEB-014: record the actual engine version and both supported floors
  // on the hosted runner. Older WebGL-only releases cannot establish U3.
  const {floors} = await import('./floors.mjs');
  report.floors = floors(report.ua);
  const expected = name==='ios'?['ios','safari']:[name];
  check(expected.includes(report.floors.family), 'unexpected browser engine');
  check(report.floors.webgl && report.floors.webgpu, 'release below browser floor');
  const api = await import('./webgpu/pin_web.js');
  await api.default();
  const start = performance.now();
  report.sim = api.selftest_sim();
  const duration = performance.now() - start;
  const ticks = Number(report.sim.match(/ticks=(\d+)/)?.[1]);
  report.usPerTick = duration*1000/ticks;
  report.jit = api.selftest_speed(ticks,duration);
  report.cstack = api.selftest_cstack();
  check(ticks > 0 && report.sim.includes('ok=true') && api.selftest_ops().includes('ok=true'), 'self-test');
  check(report.cstack === 'ok', 'cstack_pcall_nest');
  for (const [table,bundle,rec,kind] of [
    ['apex_circuit','bundles/apex_circuit_lua.zip','recordings/apex_circuit_bot60.khzrec',0],
    ['adv','adv.zip','adv.khzrec',1],
  ]) {
    const got = api.replay_digests(await bytes('test/'+bundle),await bytes('test/'+rec),kind);
    const expected = await (await fetch('test/'+table+'.txt')).text();
    check(got.startsWith('0 ') && got===expected, table+' per-tick replay');
  }
  report.audio = await mix(false);
  if (name==='chromium') {
    const fallback = await mix(true);
    check(report.audio.mode==='worklet' && fallback.mode==='fallback' &&
          report.audio.digest===fallback.digest, 'audio worklet/fallback digest');
  }
  report.ok = true;
}

try { await test(); } catch (error) { report.error=String(error); }
document.querySelector('#report').textContent = JSON.stringify(report,null,2);
await fetch('/__results', {method:'POST',body:JSON.stringify(report)});
