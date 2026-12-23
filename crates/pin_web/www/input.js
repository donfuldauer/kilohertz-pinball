// Physical USB usages, shared with SDL scancodes in the shipped profiles.
export const HID = Object.freeze({
  ShiftLeft:225, ShiftRight:229, ControlLeft:224, ControlRight:228, Space:44,
  Enter:40, NumpadEnter:88, Digit1:30, KeyA:4, KeyT:23, KeyC:6, Digit5:34,
  AltLeft:226, KeyS:22, ArrowLeft:80, ArrowRight:79, ArrowUp:82,
  Numpad4:92, Numpad6:94, Numpad8:96,
});
const shared = {225:'left_flipper',229:'right_flipper',224:'left_upper',44:'launch',40:'launch',30:'start'};
export const profiles = [
  {...shared,228:'right_upper',88:'launch',4:'action',23:'tilt'},
  {...shared,6:'left_flipper',34:'right_flipper',4:'right_upper',226:'action',22:'tilt',
    80:'nudge_left',92:'nudge_left',79:'nudge_right',94:'nudge_right',82:'nudge_up',96:'nudge_up'},
];
export const standardPad = Object.freeze({
  left_flipper:4, right_flipper:5, left_upper:6, right_upper:7, launch:0, action:1, start:9, tilt:8,
  previous:14, next:15, menu:3,
});

// The standard buttons still in force beside a saved mapping. A button the
// player assigned stops doing its default job, so one press never fires both.
export function padDefaults(saved) {
  const taken=Object.values(saved);
  return Object.fromEntries(Object.entries(standardPad).filter(([,button])=>!taken.includes(button)));
}

export function zone(x, y, width, height) {
  if (Math.min(x,y,width-x,height-y) < 12) return null;
  if (y > height * .72 && Math.abs(x / width - .5) < .13) return 'launch';
  return x < width / 2 ? 'left_flipper' : 'right_flipper';
}

// A pin-board has no bats. Use the same side controls for cabinet nudges,
// including keyboard, gamepad, both visible buttons and bare canvas zones.
export function cabinetControl(name,hasBats) {
  if(!hasBats&&name==='left_flipper')return 'nudge_left';
  if(!hasBats&&name==='right_flipper')return 'nudge_right';
  return name;
}

// Only shipped tables have a trusted id. Custom bundles may use any staging.
export function sideGuide(id,hasBats,profile) {
  const sides=profile?'C / 5':'Left / Right Shift';
  if(!hasBats)return sides+' nudge · Tap either side of the pin-board to steer';
  const flip=sides+' flip';
  switch(id) {
    case 'apex_circuit': return flip+' · The left button moves both left flippers';
    case 'sky_deck': return flip+' · The right button moves both right flippers';
    case 'feature_lab': return flip+' · Left Ctrl flips the backbox bat';
    case 'greybox': return flip+' · Left Ctrl flips the upper bat';
    case 'deep_current': return flip+' on both levels';
    case 'bell_garden':
    case 'solar_relay':
    case 'night_post': return flip;
    default: return flip+' · '+(profile?'Left Ctrl / A':'Left / Right Ctrl')+' for separately wired upper flippers';
  }
}

// Release a switch only when the last physical source lets go. A press that
// deliver refuses (returns false) keeps its source down without holding a switch.
export function switches(deliver) {
  const held = new Map();
  const active = name => [...held.values()].includes(name);
  function edge(id, name, down, time) {
    if (down) {
      if (!name || held.has(id)) return;
      const previous = active(name);
      held.set(id,name);
      if (!previous && deliver(name,true,time)===false) held.set(id,null);
    } else if (held.has(id)) {
      const old = held.get(id);
      held.delete(id);
      if (old && !active(old)) deliver(old,false,time);
    }
  }
  const clear = (time,prefix='') => {
    for (const id of held.keys()) if(id.startsWith(prefix)) edge(id,null,false,time);
  };
  return {edge,clear};
}

export function inputs(options) {
  const {config, menu, camera, ui, playing, send, start} = options;
  const {edge,clear} = switches((name,down,time)=>{
    if (name === 'menu') return down && menu();
    if (name === 'next' || name === 'previous') return down && camera(name==='next' ? 1 : -1);
    if (name === 'start' && down) start();
    if (!playing() && down) return false;
    const button = document.querySelector('[data-pad="'+name+'"]');
    button?.classList.toggle('down',down);
    send(name,down,time);
  });
  const ctrls=new Set();
  // A Ctrl held as a flipper is a game switch, not a shortcut modifier.
  const ctrlPlays=()=>playing()&&[...ctrls].some(code=>profiles[config.profile][HID[code]]);
  function key(e) {
    const down=e.type==='keydown';
    if (e.code.startsWith('Control')) ctrls[down?'add':'delete'](e.code);
    if (!down) {
      edge('key'+e.code,null,false,e.timeStamp);
      edge('pad:'+e.code,null,false,e.timeStamp);
    }
    if (e.isComposing || document.querySelector('dialog[open]')) return;
    if (ui('key',e,down)) return;
    if (e.metaKey || (e.ctrlKey && !e.code.startsWith('Control') && !ctrlPlays())) return;
    // Cabinet pads are momentary switches. Ordinary UI buttons still
    // receive their native keyboard click, including on the numeric keypad.
    if (e.target instanceof HTMLButtonElement && ['Enter','NumpadEnter','Space'].includes(e.code)) {
      const pad=e.target.dataset.pad;
      if (!pad || !playing()) return;
      e.preventDefault();
      if (down && !e.repeat) edge('pad:'+e.code,pad,true,e.timeStamp);
      return;
    }
    const name = ({KeyV:'next',KeyB:'previous',KeyM:'menu'})[e.code] || profiles[config.profile][HID[e.code]];
    if (!name) return;
    e.preventDefault();
    if (down && !e.repeat) edge('key'+e.code,name,true,e.timeStamp);
  }
  window.addEventListener('keydown',key);
  window.addEventListener('keyup',key);
  window.addEventListener('blur',e=>{ ctrls.clear(); clear(e.timeStamp); ui('focus',e,false); });
  window.addEventListener('focus',e=>ui('focus',e,true));
  const stage=document.getElementById('stage');
  stage.addEventListener('focusout',e=>{
    if (e.target.dataset.pad) clear(e.timeStamp,'pad:');
  });
  stage.addEventListener('pointerdown',e=>{
    if (ui('pointer',e,true)) return;
    const pad=e.target.closest('[data-pad]');
    if (!pad && e.target.id!=='view') return;
    const name = pad?.dataset.pad || zone(e.clientX,e.clientY,stage.clientWidth,stage.clientHeight);
    if (!name || !playing()) return;
    e.preventDefault();
    stage.setPointerCapture(e.pointerId);
    edge('pointer'+e.pointerId,name,true,e.timeStamp);
  });
  stage.addEventListener('pointermove',e=>ui('move',e));
  stage.addEventListener('wheel',e=>ui('wheel',e),{passive:true});
  for (const type of ['pointerup','pointercancel','lostpointercapture']) {
    stage.addEventListener(type,e=>{
      if(type!=='lostpointercapture') ui('pointer',e,false);
      edge('pointer'+e.pointerId,null,false,e.timeStamp);
    });
  }
  let connected=new Set();
  // Buttons physically down at the last poll. clear() releases their controls
  // but leaves this alone, so a button still held is not read as a new press.
  const pressed=new Set();
  function poll(now) {
    const seen=new Set();
    const pads=navigator.getGamepads?.() || [];
    for (const pad of pads) {
      if (!pad?.connected) continue;
      const prefix='gamepad'+pad.index+':';
      seen.add(prefix);
      const map=pad.mapping==='standard'?{...padDefaults(config.pad),...config.pad}:config.pad;
      for (const [name,index] of Object.entries(map)) {
        const id=prefix+name,down=!!pad.buttons[index]?.pressed;
        if (down===pressed.has(id)) continue;
        pressed[down?'add':'delete'](id);
        edge(id,name,down,now);
      }
    }
    for (const prefix of connected) if (!seen.has(prefix)) {
      clear(now,prefix);
      for (const id of pressed) if (id.startsWith(prefix)) pressed.delete(id);
    }
    connected=seen;
  }
  return {poll,clear};
}
