import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

// The page serves ./audio/audio.js from the build output, so stand in for it.
const source=fs.readFileSync(new URL('../../www/sound.js',import.meta.url),'utf8')
  .replace(/^import .*audio\.js';/m,'const {createWebAudio,encodeTrigger}=globalThis.audioModule;');

test('a failed audio module download is retried by the next load',async t=>{
  let fetches=0,players=0;
  const reports=[];
  const stubs={
    audioModule:{createWebAudio:async()=>{
      players++;
      return {node:{connect(){}},tracks(){},close(){},mode:'worklet'};
    }},
    document:{hidden:false},
    window:globalThis,
    AudioContext:class {state='running';sampleRate=48000;destination={};},
    fetch:async()=>{
      if(++fetches===1)throw Error('offline');
      return {ok:true,arrayBuffer:async()=>new ArrayBuffer(8)};
    },
  };
  const before=Object.keys(stubs).map(name=>[name,Object.getOwnPropertyDescriptor(globalThis,name)]);
  Object.assign(globalThis,stubs);
  t.after(()=>{
    for(const [name,old] of before)
      if(old)Object.defineProperty(globalThis,name,old);else delete globalThis[name];
  });
  const {audio}=await import('data:text/javascript,'+encodeURIComponent(source));
  const game={decode:()=>0,tracks:()=>[],initial_cues:()=>[]};
  const sound=audio(e=>reports.push(String(e)));
  sound.unlock();
  await sound.load(game);
  assert.deepEqual({fetches,players,reports},{fetches:1,players:0,reports:['Error: offline']});
  await sound.load(game);
  await sound.load(game);
  assert.deepEqual({fetches,players,reports},{fetches:2,players:2,reports:['Error: offline']});
});
