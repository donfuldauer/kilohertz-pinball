import {backend, supportsGL, playerBytes, preferences, viewIndex, showDisplays, tables, cameras, qualities} from './loader.js';
import {inputs, standardPad, padDefaults, cabinetControl, sideGuide} from './input.js';
import {audio} from './sound.js';

const $=id=>document.getElementById(id);
const params=new URLSearchParams(location.search);
const mobile=matchMedia('(pointer:coarse)').matches;
const config=preferences(()=>localStorage,standardPad,mobile);
const dialog=$('settings'),reader=$('reader');
let canvas=$('view'), game, memory, bundle, glue, frame=0, sequence=0, active=false;
const diagnostics=params.get('test')==='1';
let presentedAngles=[],dialogPainted=false,firstPaintPending=false;
let hasBats=true,releaseStartAt=null;
const slowNotice="rules too slow: this table's rules cannot keep up on this device";
let healthySince=null,warned=false, generation=0, recovering=false, overlay=false, playback=false, wake, fault=false;
let width=1,height=1, scale=1, unlocked=false, loading=true, mode, loadMs=0, lastError='';
const started=performance.now();
const sound=audio(e=>message('Audio unavailable. '+String(e)));
const controls=inputs({config, menu:toggleOverlay, camera,ui,playing:()=>active&&!paused(),
  start:()=>{if(game&&!paused()){active=true;update();keepAwake();}},
  send:(name,down,time)=>{if(game&&!playback) safe(()=>game.input(cabinetControl(name,hasBats),down,time));}});

function message(text){
  lastError=text;
  $('banner').querySelector('span').textContent=text;
  $('banner').hidden=!text;
}
function paused(){return firstPaintPending||loading||recovering||playback||document.hidden||dialog.open||reader.open||overlay||fault;}
function selectedPip(){return showDisplays(config,active,width,height);}
function selectedCamera(){return viewIndex(config,active,width,height);}
function update(){
  $('loading').hidden=!(firstPaintPending||loading||recovering);
  $('start').hidden=firstPaintPending||loading||active||overlay||!game||fault;
  $('pads').hidden=!active||paused()||!config.touch;
  $('sound').setAttribute('aria-pressed',String(!config.muted));
  $('camera-label').textContent=cameras[selectedCamera()];
  $('preset').selectedIndex=config.autoCamera?cameras.length:config.camera;
  $('profile').selectedIndex=config.profile;
  $('quality').selectedIndex=config.quality;
  $('pip').checked=selectedPip();
  $('touch').checked=config.touch;
  const action=document.querySelector('[data-pad="action"]');
  const actionKey=config.profile?'Left Alt':'A';
  action.querySelector('kbd').textContent=actionKey;
  action.title='Table action ('+actionKey+') · See the apron for rules';
  $('keys').textContent=sideGuide(bundle?.id,hasBats,config.profile)+
    ' · '+actionKey+' acts · '+(config.profile?'S':'T')+' tilts'+
    ' · Space launches · 1 starts · V / B change the camera · M opens the quick menu';
  canvas.setAttribute('aria-label',$('title').textContent+'. '+$('keys').textContent);
  for(const b of document.querySelectorAll('[data-table]')) b.setAttribute('aria-pressed',String(bundle?.id===b.dataset.table));
}
function save(){
  // The config holds built-in ids only. Never persist a player filename, title or archive.
  try { localStorage.setItem('kilohertz',JSON.stringify(config)); } catch { /* Optional. */ }
  update();
  resize();
}
function camera(step){
  config.camera=(selectedCamera()+step+cameras.length)%cameras.length;
  config.autoCamera=false;
  save();
}
function resize(){
  dialogPainted=false;
  const w=canvas.clientWidth||1,h=canvas.clientHeight||1;
  scale=Math.min(window.devicePixelRatio||1,[1,1.5,2][config.quality],4096/Math.max(w,h));
  width=Math.max(1,Math.round(w*scale));
  height=Math.max(1,Math.round(h*scale));
  $('camera-label').textContent=cameras[selectedCamera()];
  $('pip').checked=selectedPip();
  if(canvas.width!==width) canvas.width=width;
  if(canvas.height!==height) canvas.height=height;
}
const observer=new ResizeObserver(resize);
observer.observe($('stage'));

async function keepAwake(){
  if(!navigator.wakeLock) return;
  if(!active||paused()){
    const held=wake;
    wake=null;
    await held?.release().catch(()=>{});
    return;
  }
  if(!wake || wake.released){
    try {
      const lock=await navigator.wakeLock.request('screen');
      // Play may have stopped, or another call may have stored its lock.
      if(!active||paused()||(wake&&!wake.released)) await lock.release();
      else wake=lock;
    } catch { /* Optional on low battery. */ }
  }
}
function sync(){
  dialogPainted=false;
  if(paused()) controls.clear(performance.now());
  if(game&&!playback) safe(()=>game.visible(!paused(),performance.now()));
  sound.visibility(paused());
  update();
  keepAwake();
}
// The browser can refuse to start sound: a touch grants activation when it
// ends, not when it begins. Every later gesture tries again.
function unlock(){
  if(unlocked){
    if(!paused())sound.resume();
    return;
  }
  unlocked=true;
  sound.setMuted(config.muted,game);
}
function play(){
  if(!game||paused()) return;
  unlock();
  active=true;
  $('play').blur();
  controls.clear(performance.now());
  update();
  keepAwake();
  // A wall-time timer can deliver both edges on a single tick after a
  // slow frame. Hold the synthetic Start switch for 90 simulation ticks.
  releaseStartAt=game.tick()+90;
  safe(()=>game.input('start',true,performance.now()));
}
function safe(action){
  try{return action();}
  catch(error){failure(error);}
}
// The engine reports contained faults, such as a trap in a table's own rules,
// as plain strings. Their text is the table's, so never match on it.
function trap(error){
  return error instanceof WebAssembly.RuntimeError ||
    error instanceof Error&&/Module terminated|recursive use of an object/.test(error.message);
}
function failure(error){
  if(trap(error)) {recover(error);return;}
  firstPaintPending=false;
  if(!fault){fault=true;message(String(error));sync();}
}
function toggleOverlay(){
  if(!game||playback||dialog.open||reader.open) return;
  overlay=!overlay;
  if(overlay) game.event('focus','',true,0,0,0,false);
  sync();
}
function ui(kind,e,down){
  if(!overlay||!game||playback) return false;
  if(kind==='key'&&['Escape','KeyM'].includes(e.code)){
    if(down&&!e.repeat)toggleOverlay();
    return true;
  }
  const wheel=kind==='wheel';
  safe(()=>game.event(e.type==='pointercancel'?'cancel':kind,e.key||'',!!down,
    (wheel?e.deltaX:e.clientX)||0,(wheel?e.deltaY:e.clientY)||0,e.pointerId||0,e.pointerType==='touch'));
  return true;
}
function menuCommand(command){
  if(!command) return;
  if(command==='next'||command==='previous')return camera(command==='next'?1:-1);
  if(command==='pip'){config.pip=!selectedPip();config.autoPip=false;save();return;}
  if(qualities.includes(command)){config.quality=qualities.indexOf(command);save();return;}
  toggleOverlay();
  if(command==='settings')openMenu();
  if(command==='open')$('file').click();
  if(tables.includes(command)) choose(command);
}

function animate(time){
  requestAnimationFrame(animate);
  if(!game||loading||playback||recovering||document.hidden) return;
  safe(()=>{
    controls.poll(time);
    if (!paused()) {
      const slow=game.step(time);
      if(releaseStartAt!==null&&game.tick()>=releaseStartAt){
        releaseStartAt=null;
        game.input('start',false,time);
      }
      if(slow&&!warned&&!lastError)message(slowNotice);
      // Count actual simulation progress rather than wall time: neither a
      // pause nor a long dropped frame can dismiss this notice.
      if(slow||lastError!==slowNotice)healthySince=null;
      else {
        healthySince??=game.tick();
        if(game.tick()-healthySince>=2000)message('');
      }
      warned=slow;
      sound.play(game);
    }
    if(overlay)menuCommand(game.menu(width,height,scale,selectedCamera(),config.quality,selectedPip()));
    // DOM dialogs freeze the table. Keep polling controls, but let the
    // compositor hold the last image until a setting or viewport changes.
    // The in-canvas menu still needs a paint for each interaction.
    const modal=dialog.open||reader.open;
    if(modal&&dialogPainted)return;
    if(!loading && game.draw(width,height,selectedCamera(),config.quality,selectedPip())){
      dialogPainted=modal;
      // Shader compilation and table setup aren't time spent playing. Start
      // the table clock at its first submitted image, from the tick-0 scene.
      if(firstPaintPending){
        firstPaintPending=false;
        sync();
      }
      // Under GPU backpressure simulation can advance without a new image.
      // Pair diagnostic angles with the exact snapshot drawn for this frame.
      if(diagnostics)presentedAngles=game.angles();
      frame++;
      const score=game.score().padStart(8,'0');
      if($('score').textContent!==score)$('score').textContent=score;
      if(frame===1) {
        loadMs=performance.now()-started;
        performance.mark('pinball-presented');
        console.info('Kilohertz first frame',mode,Math.round(loadMs),'ms');
      }
    }
  });
}
function load(data){
  const title=game.load(data.bytes,!data.id);
  firstPaintPending=true;
  controls.clear(performance.now());
  releaseStartAt=null;
  hasBats=game.angles().length>0;
  for(const side of ['left','right']){
    const pad=document.querySelector('[data-pad="'+side+'_flipper"]');
    const label=hasBats?(side==='left'?'Left flipper':'Right flipper'):'Nudge '+side;
    pad.setAttribute('aria-label',label);
    pad.querySelector('span').textContent=label;
    pad.title=hasBats?label:'Tap to move the cabinet '+side+' without flippers';
  }
  bundle=data;
  if(data.id && data.id!=='greybox')config.table=data.id;
  active=false;
  fault=false;
  warned=false;
  healthySince=null;
  $('cards').hidden=!game.card_sizes().some(Boolean);
  $('title').textContent=title;
  document.title=title+' · Kilohertz Pinball';
  save();
  if(unlocked)sound.load(game);
  const warning=game.media_warning();
  if(warning)message(warning);
}
async function included(id){
  if(!tables.includes(id))throw Error('Unknown table');
  const response=await fetch('./tables/'+id+'.pinbundle');
  if(!response.ok)throw Error('Could not load the table ('+response.status+').');
  return {id,bytes:new Uint8Array(await response.arrayBuffer())};
}
async function choose(id,file){
  if(!game||playback||recovering)return;
  if(dialog.open)dialog.close();
  if(reader.open)reader.close();
  const ticket=++sequence;
  loading=true;
  overlay=false;
  message('');
  sync();
  try{
    const data=file?{bytes:await playerBytes(file,game.allowed())}:await included(id);
    if(ticket===sequence)load(data);
  } catch(e){
    if(ticket===sequence) {
      if(trap(e))return recover(e);
      message(String(e));
    }
  } finally {
    if(ticket===sequence){
      loading=false;
      sync();
    }
  }
}
async function boot(){
  generation++;
  resize();
  mode=await backend(params.get('backend'),()=>navigator.gpu?.requestAdapter(),supportsGL);
  const path='./'+mode+'/pin_web';
  glue=await import(path+'.js?instance='+generation);
  const raw=await glue.default({module_or_path:new URL(path+'_bg.wasm',import.meta.url)});
  memory=raw.memory;
  glue.install_panic_hook();
  game=await glue.create_game(canvas);
  const verdict=game.self_test();
  console.info(verdict);
  $('open').disabled=!game.allowed();
  if(!game.allowed()||verdict.includes('jit=nojit'))message(verdict);
  const initial=params.get('table');
  load(bundle || await included(tables.includes(initial)?initial:config.table));
  loading=false;
  recovering=false;
  sync();
}
function fatal(e){
  firstPaintPending=false;
  loading=false;
  recovering=false;
  game=null;
  active=false;
  message(String(e));
  update();
  keepAwake();
}
let recoveredAt=-Infinity;
async function recover(e){
  if(recovering)return;
  if(performance.now()-recoveredAt<5000) return fatal('The engine stopped again. Reload this page to retry.');
  recoveredAt=performance.now();
  recovering=true;
  sequence++;
  game=null;
  active=false;
  overlay=false;
  sound.load(null);
  controls.clear(performance.now());
  keepAwake();
  message('The engine stopped. Restoring the table…');
  $('loading').hidden=false;
  const replacement=canvas.cloneNode(false);
  canvas.replaceWith(replacement);
  canvas=replacement;
  try {
    await boot();
    message('The engine restarted. Start a new game when ready.');
  } catch(error){fatal(error);}
}
for(const type of ['error','unhandledrejection'])window.addEventListener(type,e=>{
  const error=e.reason||e.error||e.message;
  if(generation>1&&String(error).includes('Module terminated')) e.preventDefault();
  else if(game&&trap(error)){e.preventDefault();recover(error);}
});
function openMenu(){
  if(overlay)toggleOverlay();
  if(!dialog.open)dialog.showModal();
  sync();
}
for(const name of cameras)$('preset').add(new Option(name));
const padInputs=new Map();
// An empty field shows the button that works the action now, if any.
function showPadDefaults(){
  const defaults=padDefaults(config.pad);
  for(const [name,input] of padInputs)input.placeholder=String(defaults[name]??'None');
}
for(const name of Object.keys(standardPad)){
  const label=document.createElement('label');
  label.textContent=name.replaceAll('_',' ');
  const input=document.createElement('input');
  input.type='number';input.min='0';input.max='63';
  input.value=config.pad[name]??'';
  input.onchange=()=>{
    if(!input.checkValidity())return;
    if(input.value==='')delete config.pad[name];else config.pad[name]=input.valueAsNumber;
    showPadDefaults();
    save();
  };
  padInputs.set(name,input);
  label.append(input);
  $('mappings').append(label);
}
showPadDefaults();
$('open').onclick=()=>{dialog.close();$('file').click();};
$('file').onchange=e=>{const f=e.target.files[0];e.target.value='';if(f)choose(null,f);};
function readCards() {
  if(!game||playback||loading||recovering||overlay||reader.open||$('cards').hidden)return;
  const sizes=game.card_sizes();
  const prints=$('prints');
  prints.replaceChildren();
  for(const [i,label] of ['Scoring and credits','Instructions'].entries()){
    const w=sizes[2*i],h=sizes[2*i+1];
    if(!w||!h)continue;
    const figure=document.createElement('figure');
    const caption=document.createElement('figcaption');
    caption.textContent=label;
    const print=document.createElement('canvas');
    print.width=w;print.height=h;
    print.setAttribute('role','img');
    print.setAttribute('aria-label',label+' card from '+$('title').textContent);
    const pixels=new Uint8ClampedArray(game.card_rgba(i).buffer);
    print.getContext('2d').putImageData(new ImageData(pixels,w,h),0,0);
    figure.append(caption,print);
    prints.append(figure);
  }
  if(dialog.open)dialog.close();
  reader.showModal();
  sync();
}
$('cards').onclick=readCards;
$('leave-reader').onclick=()=>reader.close();
reader.onclose=()=>{$('prints').replaceChildren();sync();};
window.addEventListener('keydown',e=>{
  if(e.code==='KeyI'&&!e.repeat&&!e.ctrlKey&&!e.altKey&&!e.metaKey&&!e.isComposing&&
      !e.target.closest('input,textarea,select,[contenteditable]'))readCards();
});
$('play').onclick=play;
$('menu').onclick=$('table').onclick=openMenu;
$('close').onclick=$('resume').onclick=()=>{
  dialog.close();
  // The close event runs in a later task. Restore the touch controls as soon
  // as gameplay resumes so a first press cannot fall through to the canvas.
  update();
};
dialog.onclose=()=>{document.activeElement?.blur();sync();};
$('dismiss').onclick=()=>message('');
$('newgame').onclick=()=>{dialog.close();if(bundle){load(bundle);sync();}};
$('camera').onclick=e=>{e.currentTarget.blur();camera(1);};
$('sound').onclick=e=>{
  e.currentTarget.blur();
  config.muted=!config.muted;
  sound.setMuted(config.muted,game);
  save();
};
for(const b of document.querySelectorAll('[data-table]'))b.onclick=()=>choose(b.dataset.table);
$('preset').add(new Option('Automatic'));
$('preset').onchange=e=>{
  const index=e.target.selectedIndex;
  config.autoCamera=index===cameras.length;
  if(!config.autoCamera)config.camera=index;
  save();
};
for(const [id,key] of [['quality','quality'],['profile','profile']])
  $(id).onchange=e=>{config[key]=e.target.selectedIndex;save();};
$('touch').onchange=e=>{config.touch=e.target.checked;save();};
$('pip').onchange=e=>{config.pip=e.target.checked;config.autoPip=false;save();};
document.addEventListener('visibilitychange',sync);
for(const event of ['pointerdown','keydown','pointerup','touchend'])document.addEventListener(event,unlock,true);
window.addEventListener('resize',resize);
window.addEventListener('dragover',e=>{e.preventDefault();$('drop').hidden=false;});
window.addEventListener('dragleave',e=>{if(!e.relatedTarget)$('drop').hidden=true;});
window.addEventListener('drop',e=>{
  e.preventDefault();
  $('drop').hidden=true;
  if(e.dataTransfer.files[0])choose(null,e.dataTransfer.files[0]);
});
$('install').hidden=!/iPhone/.test(navigator.userAgent)||!!navigator.standalone;
update();
if(diagnostics){
  window.pinball={
    state:()=>({mode,generation,frame,sequence,loadMs,active,loading:loading||firstPaintPending,lastError,quality:config.quality,camera:selectedCamera(),
      memory:memory?.buffer.byteLength,tick:playback?null:game?.tick(),angles:playback?[]:presentedAngles,
      audio:sound.mode,playing:!paused(),pip:selectedPip()}),
    async replay(bytes,rec,kind){
      // Pause before the async replay takes the exclusive Wasm borrow.
      // sync() cannot call visible() again until the replay returns.
      game.visible(false,performance.now());
      playback=true;
      sync();
      try {
        return await game.replay_frames(bytes,rec,kind,()=>new Promise(requestAnimationFrame));
      } finally {playback=false;sync();}
    },
    zipCheck:bytes=>glue.zip_check(bytes),
    sizeCheck:size=>glue.file_size_check(size),
  };
}
requestAnimationFrame(animate);
boot().catch(fatal);
