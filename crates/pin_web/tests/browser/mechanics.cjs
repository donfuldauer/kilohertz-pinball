// REQ-WEB-022. Collect live cabinet edges through the real browser engine.
// Render just those contacts, without any table PCM or scene registration.
const assert=require('node:assert/strict');

module.exports=async function mechanics(page,mode) {
  const report=await page.evaluate(async ()=>{
    const {game}=window.timeline;
    const kit=await (await fetch('../tables/apex_circuit.pinbundle')).arrayBuffer();
    game.load(new Uint8Array(kit),false);
    game.visible(false,0);
    game.visible(true,0);
    const hits=[];
    function advance(end) {
      for(let i=0;i<300&&game.tick()<end;i++) {
        game.step(Math.min(end,game.tick()+10));
        const packet=game.mechanics();
        if(packet.length>1024||packet.length%4||game.mechanics().length)
          throw Error('invalid or duplicated mechanical packet');
        let rolls=0;
        for(let j=0;j<packet.length;j+=4) {
          if(packet[j]===0) rolls++;
          else hits.push(Array.from(packet.subarray(j,j+4)));
        }
        if(rolls>1) throw Error('stale rolling controls');
      }
      if(game.tick()!==end) throw Error('stalled mechanical test');
    }
    game.input('start',true,1);
    advance(60);
    game.input('start',false,61);
    advance(200);
    hits.length=0;
    game.input('right_flipper',true,201);
    advance(280);
    game.input('right_flipper',false,281);
    advance(400);
    const flip=hits.find(c=>c[0]===1&&c[2]>0);
    const release=hits.find(c=>c[0]===2&&c[2]>0);
    if(!flip||!release)throw Error('missing powered bat or return '+JSON.stringify(hits));

    const wasmBytes=await (await fetch('../audio/pin_web_audio.wasm')).arrayBuffer();
    const {createWebAudio}=await import('../audio/audio.js');
    async function mix(forceFallback) {
      const ctx=new OfflineAudioContext(2,2048,48000);
      const audio=await createWebAudio(ctx,{wasmBytes,base:'../audio/',forceFallback});
      try {
        for(const bad of [new Uint8Array(3),new Uint8Array(1028)]) {
          let refused=false;
          try {audio.mechanics(bad);}catch(e){refused=e instanceof RangeError;}
          if(!refused)throw Error('malformed cue packet accepted');
        }
        audio.mechanics(Uint8Array.from(flip));
        await audio.prerender(16);
        await audio.stats();
        audio.node.connect(ctx.destination);
        const rendered=await ctx.startRendering();
        const pcm=new Float32Array(4096);
        rendered.copyFromChannel(pcm.subarray(0,2048),0);
        rendered.copyFromChannel(pcm.subarray(2048),1);
        if(!pcm.every(Number.isFinite)||!pcm.some(x=>Math.abs(x)>0.001))
          throw Error('mechanical voice invalid or silent');
        const digest=await crypto.subtle.digest('SHA-256',pcm);
        return {mode:audio.mode,digest:Array.from(new Uint8Array(digest))};
      } finally {audio.close();}
    }
    return {flip,release,worklet:await mix(false),fallback:await mix(true)};
  });
  assert.equal(report.worklet.mode,'worklet');
  assert.equal(report.fallback.mode,'fallback');
  assert.deepEqual(report.worklet.digest,report.fallback.digest);
  console.log(mode,'mechanical audio',report.flip,report.release,report.worklet.digest);
};
