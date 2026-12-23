import test from 'node:test';
import assert from 'node:assert/strict';
import {HID,profiles,zone,switches,cabinetControl,sideGuide,padDefaults,standardPad,inputs} from '../../www/input.js';

test('pre-flipper cabinet nudges and action',()=>{
  for(const side of ['left','right']){
    const pad=side+'_flipper';
    assert.equal(cabinetControl(pad,false),'nudge_'+side);
    assert.equal(cabinetControl(pad,true),pad);
  }
  for(const pad of ['action','launch','start'])assert.equal(cabinetControl(pad,false),pad);
});

test('physical keys for both profiles',()=>{
  assert.deepEqual(Object.values(HID),[225,229,224,228,44,40,88,30,4,23,6,34,226,22,80,79,82,92,94,96]);
  assert.equal(profiles[0][HID.KeyA],'action');
  assert.equal(profiles[1][HID.KeyA],'right_upper');
  for(const p of profiles) {
    assert.equal(p[HID.ShiftLeft],'left_flipper');
    assert.equal(p[HID.ShiftRight],'right_flipper');
    assert.equal(p[HID.Enter],'launch');
  }
});
test('timestamps survive multi-source holds and cancellation',()=>{
  const out=[];
  const {edge,clear}=switches((...args)=>out.push(args));
  edge('key','left_flipper',true,11.125);
  edge('pointer1','left_flipper',true,11.5);
  edge('pointer2','right_flipper',true,12.001);
  edge('pointer1',null,false,12.5);
  clear(13,'pointer');
  clear(13.75);
  assert.deepEqual(out,[['left_flipper',true,11.125],['right_flipper',true,12.001],
    ['right_flipper',false,13],['left_flipper',false,13.75]]);
});
test('portrait and landscape touch zones',()=>{
  for(const [w,h] of [[412,915],[390,844],[915,412],[844,390]]) {
    assert.equal(zone(8,h/2,w,h),null);
    assert.equal(zone(.22*w,.63*h,w,h),'left_flipper');
    assert.equal(zone(.78*w,.63*h,w,h),'right_flipper');
    assert.equal(zone(.5*w,.85*h,w,h),'launch');
  }
});

test('focused pad release is independent of pointer and profile bindings',t=>{
  class Button {
    constructor(pad){this.dataset={pad};}
    closest(){return this;}
  }
  const listeners={};
  const stage={
    addEventListener(type,fn){listeners[type]=fn;},
    setPointerCapture(id){assert.equal(id,7);},
  };
  globalThis.window=stage;
  globalThis.document={getElementById:()=>stage,querySelector:()=>null};
  globalThis.HTMLButtonElement=Button;
  t.after(()=>{
    delete globalThis.window;
    delete globalThis.document;
    delete globalThis.HTMLButtonElement;
  });
  const edges=[];
  const pad=new Button('action'), menu=new Button();
  const controls=inputs({config:{profile:1},playing:()=>true,ui:()=>false,
    send:(...args)=>edges.push(args)});
  function fire(type,timeStamp,target=pad,code='Space',repeat=false) {
    let prevented=false;
    listeners[type]({type,timeStamp,target,code,repeat,pointerId:7,
      preventDefault:()=>{prevented=true;}});
    return prevented;
  }
  assert.equal(fire('keydown',1,menu,'Enter'),false);
  assert.equal(fire('keydown',2),true);
  assert.equal(fire('keydown',3,pad,'Space',true),true);
  fire('pointerdown',4);
  fire('focusout',5);
  fire('keyup',6,menu);
  fire('pointercancel',7);
  fire('lostpointercapture',8);
  fire('keydown',9,pad,'Enter');
  fire('blur',10);
  fire('keyup',11,pad,'Enter');
  fire('keydown',12,pad,'NumpadEnter');
  controls.clear(13);
  fire('keyup',14,pad,'NumpadEnter');
  fire('keydown',15,pad,'KeyA');
  fire('focusout',16);
  fire('keyup',17,menu,'KeyA');
  assert.deepEqual(edges,[
    ['action',true,2],['action',false,7],['action',true,9],['action',false,10],
    ['action',true,12],['action',false,13],['right_upper',true,15],['right_upper',false,17],
  ]);
});

test('flipper guidance follows the cabinet and keyboard profile',()=>{
  for(const profile of [0,1]){
    const guide=id=>sideGuide(id,true,profile);
    assert.match(guide('apex_circuit'),/left button moves both left flippers/);
    assert.match(guide('sky_deck'),/right button moves both right flippers/);
    for(const id of ['apex_circuit','sky_deck','deep_current','bell_garden','solar_relay','night_post']){
      assert.ok(guide(id).startsWith(profile?'C / 5 flip':'Left / Right Shift flip'));
      assert.doesNotMatch(guide(id),/Ctrl/);
    }
    assert.match(guide('feature_lab'),/Left Ctrl flips the backbox bat/);
    assert.match(guide('greybox'),/Left Ctrl flips the upper bat/);
    assert.match(guide(null),profile?/Left Ctrl \/ A for separately wired/:/Left \/ Right Ctrl for separately wired/);
    assert.match(sideGuide('penny_fair',false,profile),/nudge/);
  }
});

// Runs inputs() on stub DOM globals and records what reaches the engine.
function keyboard(t,{profile=0,playing=()=>true,start=()=>{}}={}) {
  const listeners={},sent=[];
  globalThis.window={addEventListener:(type,fn)=>{listeners[type]=fn;}};
  globalThis.document={getElementById:()=>({addEventListener(){}}),querySelector:()=>null};
  globalThis.HTMLButtonElement=class {};
  t.after(()=>{
    delete globalThis.window;
    delete globalThis.document;
    delete globalThis.HTMLButtonElement;
  });
  inputs({config:{profile},playing,start,ui:()=>false,menu(){},camera(){},
    send:(name,down)=>sent.push([name,down])});
  // Returns whether the page claimed the key from the browser.
  function key(type,code,ctrlKey=false) {
    let prevented=false;
    listeners[type]({type,code,ctrlKey,timeStamp:1,target:{},preventDefault:()=>{prevented=true;}});
    return prevented;
  }
  return {sent,key,blur:()=>listeners.blur({type:'blur',timeStamp:1})};
}

test('game keys work while a mapped Ctrl holds the upper flipper',t=>{
  const {sent,key}=keyboard(t);
  assert.equal(key('keydown','ControlLeft',true),true);
  for(const code of ['ShiftRight','Space','Digit1'])assert.equal(key('keydown',code,true),true);
  assert.equal(key('keydown','KeyR',true),false);
  assert.deepEqual(sent,[['left_upper',true],['right_flipper',true],['launch',true],['start',true]]);
});

test('Ctrl shortcuts stay with the browser when Ctrl is not a held game key',t=>{
  // The second profile leaves Right Ctrl unmapped.
  const unmapped=keyboard(t,{profile:1});
  assert.equal(unmapped.key('keydown','ControlRight',true),false);
  assert.equal(unmapped.key('keydown','KeyC',true),false);
  assert.deepEqual(unmapped.sent,[]);

  const stopped=keyboard(t,{playing:()=>false});
  stopped.key('keydown','ControlLeft',true);
  assert.equal(stopped.key('keydown','KeyA',true),false);

  const refocused=keyboard(t);
  refocused.key('keydown','ControlLeft',true);
  refocused.blur();
  assert.equal(refocused.key('keydown','KeyA',true),false);
});

test('a press dropped before play does not hold its control',t=>{
  let active=false;
  const {sent,key}=keyboard(t,{playing:()=>active,start:()=>{active=true;}});
  key('keydown','Space');
  key('keydown','Digit1');
  key('keydown','Enter');
  key('keyup','Space');
  key('keyup','Enter');
  key('keydown','Space');
  assert.deepEqual(sent,[['start',true],['launch',true],['launch',false],['launch',true]]);
});

test('the release of a press dropped before play is not sent',t=>{
  let active=false;
  const {sent,key}=keyboard(t,{playing:()=>active});
  key('keydown','Space');
  active=true;
  key('keyup','Space');
  assert.deepEqual(sent,[]);
});

test('a refused source stays down until it is released',()=>{
  const out=[];
  let accept=false;
  const {edge}=switches((name,down)=>{out.push([name,down]);return accept;});
  edge('gamepad0:launch','launch',true,1);
  accept=true;
  edge('gamepad0:launch','launch',true,2);
  assert.deepEqual(out,[['launch',true]]);
  edge('gamepad0:launch','launch',false,3);
  edge('gamepad0:launch','launch',true,4);
  assert.deepEqual(out,[['launch',true],['launch',true]]);
});

// Polls inputs() against one stub gamepad.
function gamepad(t,{mapping='standard',saved={}}={}) {
  const pad={connected:true,index:0,mapping,buttons:Array.from({length:17},()=>({pressed:false}))};
  const sent=[],pads=[pad];
  let open=false,toggles=0;
  const old=Object.getOwnPropertyDescriptor(globalThis,'navigator');
  Object.defineProperty(globalThis,'navigator',{value:{getGamepads:()=>pads},configurable:true});
  globalThis.window={addEventListener(){}};
  globalThis.document={getElementById:()=>({addEventListener(){}}),querySelector:()=>null};
  t.after(()=>{
    if(old)Object.defineProperty(globalThis,'navigator',old);else delete globalThis.navigator;
    delete globalThis.window;
    delete globalThis.document;
  });
  const controls=inputs({config:{profile:0,pad:saved},playing:()=>!open,start(){},ui:()=>false,camera(){},
    // Like the page, opening the quick menu releases every control.
    menu(){toggles++;open=!open;if(open)controls.clear(0);},
    send:(name,down)=>sent.push([name,down])});
  return {sent,pads,pad,clear:()=>controls.clear(0),toggles:()=>toggles,
    set(index,pressed){pad.buttons[index].pressed=pressed;},
    poll(count=1){for(let i=0;i<count;i++)controls.poll(i);}};
}

test('one press of the pad menu button toggles the quick menu once',t=>{
  const {set,poll,toggles}=gamepad(t);
  for(const presses of [1,2]) {
    set(3,true);
    poll(5);
    assert.equal(toggles(),presses);
    set(3,false);
    poll();
  }
});

test('a pad button held while the controls are cleared waits for its release',t=>{
  const {sent,set,poll,clear}=gamepad(t);
  set(4,true);
  poll(2);
  clear();
  poll(3);
  assert.deepEqual(sent,[['left_flipper',true],['left_flipper',false]]);
  set(4,false);
  poll();
  set(4,true);
  poll();
  assert.deepEqual(sent.slice(2),[['left_flipper',true]]);
});

test('unplugging a pad releases its buttons and a new connection starts fresh',t=>{
  const {sent,set,poll,pads,pad}=gamepad(t);
  set(4,true);
  poll();
  pads.pop();
  poll();
  pads.push(pad);
  poll();
  assert.deepEqual(sent,[['left_flipper',true],['left_flipper',false],['left_flipper',true]]);
});

for(const mapping of ['standard',''])
  test('a saved pad button replaces the default, mapping '+JSON.stringify(mapping),t=>{
    const {sent,set,poll}=gamepad(t,{mapping,saved:{launch:2}});
    set(0,true);
    poll();
    assert.deepEqual(sent,[]);
    set(2,true);
    poll();
    assert.deepEqual(sent,[['launch',true]]);
  });

test('actions without a saved button keep the standard default',t=>{
  const {sent,set,poll}=gamepad(t,{saved:{launch:2}});
  set(4,true);
  poll();
  assert.deepEqual(sent,[['left_flipper',true]]);
});

test('a saved button displaces the default of another action',t=>{
  const {sent,set,poll}=gamepad(t,{saved:{launch:4}});
  set(4,true);
  poll();
  set(4,false);
  poll();
  set(5,true);
  poll();
  assert.deepEqual(sent,[['launch',true],['launch',false],['right_flipper',true]]);
});

test('actions saved on the same button all fire',t=>{
  const {sent,set,poll}=gamepad(t,{saved:{left_flipper:4,left_upper:4}});
  set(4,true);
  poll();
  assert.deepEqual(sent.sort(),[['left_flipper',true],['left_upper',true]]);
});

test('the defaults offered on the settings page leave out displaced ones',()=>{
  assert.deepEqual(padDefaults({}),standardPad);
  const {left_flipper,...rest}=standardPad;
  assert.equal(left_flipper,4);
  assert.deepEqual(padDefaults({launch:4}),rest);
});
