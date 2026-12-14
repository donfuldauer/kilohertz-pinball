import test from 'node:test';
import assert from 'node:assert/strict';
import {HID,profiles,zone,switches,cabinetControl} from '../../www/input.js';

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
