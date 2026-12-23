import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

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
