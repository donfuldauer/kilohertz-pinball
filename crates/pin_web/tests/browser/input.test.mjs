import test from 'node:test';
import assert from 'node:assert/strict';
import {HID,profiles,zone,switches,cabinetControl,sideGuide,inputs} from '../../www/input.js';

test('REQ-TBL-004 pre-flipper cabinet nudges and action',()=>{
  for(const side of ['left','right']){
    const pad=side+'_flipper';
    assert.equal(cabinetControl(pad,false),'nudge_'+side);
    assert.equal(cabinetControl(pad,true),pad);
  }
  for(const pad of ['action','launch','start'])assert.equal(cabinetControl(pad,false),pad);
});

test('REQ-WEB-021 physical keys for both profiles',()=>{
  assert.deepEqual(Object.values(HID),[225,229,224,228,44,40,88,30,4,23,6,34,226,22,80,79,82,92,94,96]);
  assert.equal(profiles[0][HID.KeyA],'action');
  assert.equal(profiles[1][HID.KeyA],'right_upper');
  for(const p of profiles) {
    assert.equal(p[HID.ShiftLeft],'left_flipper');
    assert.equal(p[HID.ShiftRight],'right_flipper');
    assert.equal(p[HID.Enter],'launch');
  }
});
test('REQ-WEB-019 timestamps survive multi-source holds and cancellation',()=>{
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
test('REQ-WEB-023 portrait and landscape touch zones',()=>{
  for(const [w,h] of [[412,915],[390,844],[915,412],[844,390]]) {
    assert.equal(zone(8,h/2,w,h),null);
    assert.equal(zone(.22*w,.63*h,w,h),'left_flipper');
    assert.equal(zone(.78*w,.63*h,w,h),'right_flipper');
    assert.equal(zone(.5*w,.85*h,w,h),'launch');
  }
});

test('REQ-WEB-021 focused pad release is independent of pointer and profile bindings',t=>{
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

test('REQ-WEB-021 flipper guidance follows the cabinet and keyboard profile',()=>{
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
