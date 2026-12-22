export const LIMIT = 32 * 1024 * 1024;

// Use a disposable canvas for capability detection. A context type cannot
// be changed once bound, including after the previous device is lost.
export async function backend(requested, adapter, probe) {
  if (requested !== 'webgl' && requested !== 'webgl2') {
    try { if (await adapter()) return 'webgpu'; } catch { /* No available adapter. */ }
    if (requested === 'webgpu') throw Error('No WebGPU adapter is available.');
  }
  if (probe()) return 'webgl';
  throw Error('Browser not supported. Enable WebGPU or WebGL2 with floating-point color buffers.');
}

export function supportsGL() {
  const gl = document.createElement('canvas').getContext('webgl2');
  if (!gl) return false;
  const supported = !!gl.getExtension('EXT_color_buffer_float');
  gl.getExtension('WEBGL_lose_context')?.loseContext();
  return supported;
}

export async function playerBytes(file, allowed) {
  if (!allowed) throw Error('Self-test failed. Only included tables can be played.');
  // No File read, wasm-bindgen call, or linear memory growth for oversize inputs.
  if (!Number.isSafeInteger(file.size) || file.size < 0 || file.size > LIMIT)
    throw Error('bundle file is too large ('+file.size+' bytes; the web limit is '+LIMIT+' bytes)');
  const head=new Uint8Array(await file.slice(0,4).arrayBuffer());
  if (head.length!==4 || head[0]!==80 || head[1]!==75 ||
      !((head[2]===3 && head[3]===4) || (head[2]===5 && head[3]===6)))
    throw Error('Choose a ZIP table bundle.');
  const bytes = new Uint8Array(await file.arrayBuffer());
  if (bytes.length !== file.size) throw Error('The table file changed while being read.');
  return bytes;
}

export const tables = ['apex_circuit', 'sky_deck', 'feature_lab', 'deep_current', 'penny_fair', 'bell_garden', 'solar_relay', 'night_post', 'greybox'];
export const cameras = ['Standard','Standard Low','Full Machine','High Overhead','Top-Down',
  'Close Playfield','Flipper Zone','Follow Close','Follow Wide','Left Three-Quarter',
  'Right Three-Quarter','Backbox Showcase'];
export const qualities = ['Low','Medium','High'];
export function preferences(storage, buttons, mobile) {
  let s;
  try { s=JSON.parse(storage().getItem('kilohertz')); } catch { /* Private browsing or disabled storage. */ }
  const index=(i,n,fallback=0)=>Number.isInteger(i)&&i>=0&&i<n ? i : fallback;
  const pad={};
  for(const key of Object.keys(buttons)) {
    const button=index(s?.pad?.[key],64,-1);
    if(button>=0) pad[key]=button;
  }
  // Earlier versions saved only camera. Preserve that explicit choice,
  // including Standard (zero), when the adaptive option is first installed.
  const camera=index(s?.camera,cameras.length,-1);
  return {camera:Math.max(0,camera),autoCamera:camera<0||s?.autoCamera===true,quality:index(s?.quality,3,mobile?0:1),
    profile:index(s?.profile,2), touch:typeof s?.touch==='boolean'?s.touch:true,
    muted:s?.muted===true,pip:s?.pip===true,autoPip:typeof s?.pip!=='boolean'||s?.autoPip===true,
    table:tables.includes(s?.table)&&s.table!=='greybox'?s.table:tables[0],pad};
}

// The attract view introduces the whole machine. Start brings a landscape
// player's eyes closer to the field, keeping the persistent score at left.
export function viewIndex(config,active,width,height) {
  if(!config.autoCamera)return config.camera;
  return active&&width>height?cameras.indexOf('Close Playfield'):0;
}

// The Close Playfield camera hides the physical backbox. In automatic
// landscape mode, show both live displays unless the player opted out.
export function showDisplays(config,active,width,height) {
  return config.autoPip ? config.autoCamera&&active&&width>height : config.pip;
}
