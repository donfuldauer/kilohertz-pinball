// REQ-WEB-022. Drive the realtime timer and the shipping fallback queue
// independently. A missed interval is silence, not a debt to the mixer.
import test from 'node:test';
import assert from 'node:assert/strict';
import {createWebAudio} from '../../../pin_web_audio/www/audio.js';

test('fallback refill is bounded after repeated audio clock jumps',async t=>{
  let pump, processor, Processor, renders=0;
  t.mock.method(globalThis,'setInterval',fn=>{pump=fn;return 100;});
  t.mock.method(globalThis,'clearInterval',id=>assert.equal(id,100));
  t.mock.method(WebAssembly,'instantiate',async()=>({instance:{exports:{
    memory:{buffer:new ArrayBuffer(128*2*4)},pwa_new:()=>1,pwa_free(){},
    pwa_render(){renders++;return 0;},
  }}}));
  globalThis.AudioWorkletProcessor=class {port={};};
  globalThis.registerProcessor=(_,ctor)=>{Processor=ctor;};
  globalThis.AudioWorkletNode=class {
    constructor(ctx,name,options) {
      processor=new Processor(options);
      this.port={postMessage:data=>processor.port.onmessage({data}),close(){}};
    }
    disconnect(){}
  };
  t.after(()=>{
    delete globalThis.registerProcessor;
    delete globalThis.AudioWorkletProcessor;
    delete globalThis.AudioWorkletNode;
  });
  await import('../../../pin_web_audio/www/fallback-worklet.js');
  for(const maxBlocks of [64,3]) {
    const ctx={currentTime:0,sampleRate:48000,audioWorklet:{async addModule(){}}};
    const audio=await createWebAudio(ctx,{wasmBytes:new ArrayBuffer(0),forceFallback:true,maxBlocks});
    const target=Math.min(8,maxBlocks);
    const output=[[new Float32Array(128),new Float32Array(128)]];
    let clock=0;
    function advance(quanta){
      for(let q=0;q<quanta;q++) processor.process([],output);
      clock+=quanta;
      ctx.currentTime=clock*128/ctx.sampleRate;
      const before=renders;
      pump();
      assert.equal(renders-before,Math.min(quanta,target),'refill only the depleted slots');
      assert.equal(processor.queued,target);
      assert.equal(processor.dropped,0);
    }
    pump();
    assert.equal(processor.queued,target);
    for(const quanta of [0,2,375,0,1,750,0,2]) advance(quanta);
    assert.equal(processor.underruns,1125-2*target);
    clock=0; // a clock reset cannot stall the next ordinary refill
    advance(0);
    advance(1);
    audio.close();
    const before=renders;
    ctx.currentTime+=1;
    pump();
    assert.equal(renders,before,'a queued callback after close cannot render');
  }
});
