import { createWebAudio, encodeTrigger } from './audio/audio.js';

// The context belongs to the page. Worklets and their PCM belong to a single table.
export function audio(report) {
  let context, mixer, request=0, wasm, muted=false;
  function unlock() {
    if (muted || document.hidden || !window.AudioContext) return;
    try {
      context ??= new AudioContext({latencyHint:'interactive'});
      if(context.state==='suspended') context.resume().catch(report);
    } catch(e) { report(e); }
  }
  async function load(game) {
    const ticket=++request;
    mixer?.close();
    mixer=null;
    if(!context || !game || muted) return;
    try {
      wasm ??= fetch('./audio/pin_web_audio.wasm').then(r=>{
        if(!r.ok) throw Error('Audio module unavailable');
        return r.arrayBuffer();
      });
      const bytes=await wasm;
      if(ticket!==request) return;
      const player=await createWebAudio(context,{wasmBytes:bytes,base:'./audio/',budgetMiB:64});
      try {
        if(ticket!==request) return;
        player.node.connect(context.destination);
        const count=game.decode(context.sampleRate);
        for(let i=0;i<count;i++){
          if(ticket!==request) return;
          const sample=game.sound(i);
          if(await player.register(sample[0],sample[1],sample[2],sample.subarray(3))!==0)
            throw Error('Cannot register table sound');
        }
        if(ticket===request) mixer=player;
      } finally { if(player!==mixer) player.close(); }
    } catch(e) { if(ticket===request) report(e); }
  }
  function play(game) {
    if(!mixer || muted) return;
    const cues=game.cues();
    if(!cues.length) return;
    if(mixer.mode==='fallback') {
      for(let i=0;i<cues.length;i+=2) mixer.trigger(cues[i],cues[i+1]);
    } else {
      const batch=new Uint8Array(cues.length*8);
      for(let i=0;i<cues.length;i+=2) batch.set(new Uint8Array(encodeTrigger(cues[i],cues[i+1])),i*8);
      const buffer=batch.buffer;
      mixer.node.port.postMessage({type:'cmds',buffer},[buffer]);
    }
  }
  function visibility() {
    if(document.hidden || muted) context?.suspend().catch(report);
    else if(context) unlock();
  }
  function setMuted(value,game){
    muted=value;
    if(!muted) unlock();
    visibility();
    load(game);
  }
  return {play,load,unlock,visibility,setMuted,get mode(){return mixer?.mode;}};
}
