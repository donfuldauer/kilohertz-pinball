import { createWebAudio, encodeTrigger } from './audio/audio.js';

// The context belongs to the page. Worklets and their PCM belong to a single table.
export function audio(report) {
  let context, mixer, request=0, wasm, muted=false, paused=false;
  function unlock() {
    if (muted || document.hidden || !window.AudioContext) return;
    try {
      context ??= new AudioContext({latencyHint:'interactive'});
      if(context.state==='suspended') context.resume().catch(report);
      // A call or alarm holds the output. Refusal is normal until it ends.
      else if(context.state==='interrupted') context.resume().catch(()=>{});
    } catch(e) { report(e); }
  }
  // Starts the existing context again. Only setMuted() creates one, because it
  // also loads the table's sounds.
  function resume() {
    if(context) unlock();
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
      }).catch(e=>{
        // Let the next load try the download again.
        wasm=undefined;
        throw e;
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
        if(ticket===request) {
          // Registration may span several frames. Rebuild from the current
          // simulation position, never replay a backlog from before unlock.
          player.tracks(game.tracks(true));
          trigger(player,game.initial_cues());
          mixer=player;
        }
      } finally { if(player!==mixer) player.close(); }
    } catch(e) { if(ticket===request) report(e); }
  }
  function play(game) {
    if(!mixer || muted) return;
    const tracks=game.tracks(false);
    if(tracks.length) mixer.tracks(tracks);
    // Taking the mechanical cues empties the game's queue, so do it every time.
    const cues=game.cues(),mechanics=game.mechanics();
    // A stopped context would keep one-shot cues and sound them all on resume.
    if(context.state!=='running') return;
    trigger(mixer,cues);
    if(mechanics.length) mixer.mechanics(mechanics);
  }
  function trigger(player,cues) {
    if(!cues.length) return;
    if(player.mode==='fallback') {
      for(let i=0;i<cues.length;i+=2) player.trigger(cues[i],cues[i+1]);
    } else {
      const batch=new Uint8Array(cues.length*8);
      for(let i=0;i<cues.length;i+=2) batch.set(new Uint8Array(encodeTrigger(cues[i],cues[i+1])),i*8);
      const buffer=batch.buffer;
      player.node.port.postMessage({type:'cmds',buffer},[buffer]);
    }
  }
  function visibility(frozen=paused) {
    paused=frozen;
    if(paused || document.hidden || muted) context?.suspend().catch(report);
    else resume();
  }
  function setMuted(value,game){
    muted=value;
    if(!muted) unlock();
    visibility();
    load(game);
  }
  return {play,load,unlock,resume,visibility,setMuted,get mode(){return mixer?.mode;}};
}
