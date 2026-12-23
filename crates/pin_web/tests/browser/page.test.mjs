import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';
import {padDefaults} from '../../www/input.js';

// main.js boots the whole page on import, so run only the functions under test.
const source=fs.readFileSync(new URL('../../www/main.js',import.meta.url),'utf8');
const lift=name=>source.match(new RegExp('^(async )?function '+name+'\\([^]*?\\n\\}','m'))[0];

function engine() {
  return new Function(`
    let game={},playback=false,recovering=false,loading=false,overlay=false,sequence=0,fault=false,
      firstPaintPending=false,shown='',restarts=0,problem;
    const dialog={},reader={},sync=()=>{},message=text=>{shown=text;},recover=()=>{restarts++;};
    const included=async()=>({}),load=()=>{throw problem;};
    ${['safe','trap','failure','choose'].map(lift).join('\n')}
    return {
      step(error){safe(()=>{throw error;});return {shown,fault,restarts};},
      async load(error){problem=error;await choose('greybox');return {shown,restarts};},
    };
  `)();
}

// The engine reports a contained table fault as a plain string.
for(const reason of ['wasm `unreachable` instruction executed','Module terminated','recursive use of an object'])
  test('a table fault mentioning "'+reason+'" does not restart the engine',async()=>{
    const text='Tilt — script runtime error: '+reason;
    assert.deepEqual(engine().step(text),{shown:text,fault:true,restarts:0});
    assert.deepEqual(await engine().load(text),{shown:text,restarts:0});
  });

test('an engine trap restarts the engine',async()=>{
  for(const error of [new WebAssembly.RuntimeError('unreachable'),Error('Module terminated'),
    Error('recursive use of an object detected which would lead to unsafe aliasing in rust')]) {
    assert.deepEqual(engine().step(error),{shown:'',fault:false,restarts:1});
    assert.deepEqual(await engine().load(error),{shown:'',restarts:1});
  }
});

// Runs the page's unlock() over the real sound.js with a context that, like a
// browser, starts only while the page has user activation.
async function speaker(t,{muted=false}={}) {
  const contexts=[],reports=[],env={activated:false,paused:false,loads:0};
  const stubs={
    audioModule:{createWebAudio:async()=>{
      env.loads++;
      return {node:{connect(){}},tracks(){},close(){},mode:'worklet'};
    }},
    document:{hidden:false},
    window:globalThis,
    AudioContext:class {
      state='suspended';sampleRate=48000;destination={};
      constructor(){contexts.push(this);}
      async resume(){
        if(this.state==='interrupted'&&!env.activated)throw Error('interrupted');
        if(env.activated)this.state='running';
      }
      async suspend(){this.state='suspended';}
    },
    fetch:async()=>({ok:true,arrayBuffer:async()=>new ArrayBuffer(8)}),
  };
  const before=Object.keys(stubs).map(name=>[name,Object.getOwnPropertyDescriptor(globalThis,name)]);
  Object.assign(globalThis,stubs);
  t.after(()=>{
    for(const [name,old] of before)
      if(old)Object.defineProperty(globalThis,name,old);else delete globalThis[name];
  });
  // The page serves ./audio/audio.js from the build output, so stand in for it.
  const code=fs.readFileSync(new URL('../../www/sound.js',import.meta.url),'utf8')
    .replace(/^import .*audio\.js';/m,'const {createWebAudio,encodeTrigger}=globalThis.audioModule;');
  const {audio}=await import('data:text/javascript,'+encodeURIComponent(code));
  const game={decode:()=>0,tracks:()=>[],initial_cues:()=>[]};
  const unlock=new Function('sound','game','config','paused',`
    let unlocked=false;
    ${lift('unlock')}
    return unlock;
  `)(audio(e=>reports.push(String(e))),game,{muted},()=>env.paused);
  return {env,contexts,reports,states:()=>contexts.map(c=>c.state),
    async gesture(activated){env.activated=activated;unlock();await new Promise(setImmediate);}};
}

test('sound starts on the first gesture the browser accepts',async t=>{
  const {env,gesture,states,reports}=await speaker(t);
  await gesture(false); // A touch grants activation only when it ends.
  assert.deepEqual(states(),['suspended']);
  await gesture(true);
  assert.deepEqual(states(),['running']);
  await gesture(true);
  assert.deepEqual({states:states(),loads:env.loads,reports},{states:['running'],loads:1,reports:[]});
});

test('a gesture resumes interrupted sound',async t=>{
  const {gesture,contexts,states,reports}=await speaker(t);
  await gesture(true);
  contexts[0].state='interrupted';
  await gesture(false); // The interruption has not ended yet.
  assert.deepEqual(states(),['interrupted']);
  await gesture(true);
  assert.deepEqual({states:states(),reports},{states:['running'],reports:[]});
});

test('a gesture leaves paused or muted sound off',async t=>{
  const {env,gesture,contexts,states}=await speaker(t);
  await gesture(true);
  contexts[0].state='suspended';
  env.paused=true;
  await gesture(true);
  assert.deepEqual(states(),['suspended']);
  const muted=await speaker(t,{muted:true});
  await muted.gesture(true);
  await muted.gesture(true);
  assert.deepEqual(muted.states(),[]);
});

test('the gamepad settings show which defaults a saved button displaces',()=>{
  const inputs={launch:{},left_flipper:{},right_flipper:{}},config={pad:{}};
  const show=new Function('padInputs','config','padDefaults',lift('showPadDefaults')+'return showPadDefaults;')(
    new Map(Object.entries(inputs)),config,padDefaults);
  const shown=()=>Object.values(inputs).map(input=>input.placeholder);
  show();
  assert.deepEqual(shown(),['0','4','5']);
  config.pad.launch=4;
  show();
  assert.deepEqual(shown().slice(1),['None','5']);
  delete config.pad.launch;
  show();
  assert.deepEqual(shown(),['0','4','5']);
});
