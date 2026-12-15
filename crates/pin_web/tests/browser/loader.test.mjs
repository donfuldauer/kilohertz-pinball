import test from 'node:test';
import assert from 'node:assert/strict';
import {LIMIT,backend,playerBytes,preferences,viewIndex,showDisplays} from '../../www/loader.js';

test('REQ-WEB-013 adapter and float-target support select the artifact',async()=>{
  const fail=()=>{throw Error('blocked');};
  assert.equal(await backend('auto',async()=>({}),fail),'webgpu');
  assert.equal(await backend('auto',async()=>null,()=>true),'webgl');
  assert.equal(await backend('auto',fail,()=>true),'webgl');
  assert.equal(await backend('webgl2',fail,()=>true),'webgl');
  await assert.rejects(backend('auto',async()=>null,()=>false),/Browser not supported/);
});
test('REQ-WEB-007 oversized, untrusted and non-zip bundles refuse before bulk read',async()=>{
  const file={size:LIMIT+1,slice:()=>{throw Error('unexpected read');}};
  await assert.rejects(playerBytes(file,true),/web limit is 33554432/);
  await assert.rejects(playerBytes(file,false),/Self-test failed/);
  await assert.rejects(playerBytes(new File(['not a zip'],'sample.zip'),true),/ZIP table/);
  const zip=Uint8Array.of(80,75,3,4);
  assert.deepEqual(await playerBytes(new File([zip],'sample'),true),zip);
});
test('REQ-WEB-008 player paths and unrecognised storage values are ignored',()=>{
  const storage=()=>({getItem:()=>JSON.stringify({table:'evil.zip',pad:{action:42,other:9},camera:65,quality:2,title:'x'})});
  const saved=preferences(storage,{action:0},false);
  assert.equal(saved.table,'apex_circuit');
  assert.deepEqual(saved.pad,{action:42});
  assert.equal(saved.camera,0);
  assert.equal(saved.quality,2);
  assert.equal(saved.title,undefined);
  assert.equal(preferences(()=>{throw Error('private browsing');},{},true).quality,0);
});

test('A diagnostic session never becomes the default game',()=>{
  const load=table=>preferences(()=>({getItem:()=>JSON.stringify({table})}),{},false);
  assert.equal(load('greybox').table,'apex_circuit');
  assert.equal(load('sky_deck').table,'sky_deck');
});

test('Automatic zooms during landscape play and honours every saved preset',()=>{
  const load=object=>preferences(()=>({getItem:()=>JSON.stringify(object)}),{},false);
  const first=load(null);
  assert.equal(viewIndex(first,false,1280,720),0);
  assert.equal(viewIndex(first,true,1280,720),5);
  assert.equal(viewIndex(first,true,390,844),0);
  assert.equal(viewIndex(load(first),true,844,390),5);
  for(let camera=0;camera<12;camera++){
    assert.equal(viewIndex(load({camera}),true,844,390),camera);
    assert.equal(viewIndex(load({camera,autoCamera:false}),true,390,844),camera);
  }
});

test('REQ-VIEW-001 Automatic keeps both live displays in landscape without overriding a saved preference',()=>{
  const load=object=>preferences(()=>({getItem:()=>JSON.stringify(object)}),{},false);
  const first=load(null);
  assert.equal(showDisplays(first,false,960,540),false);
  assert.equal(showDisplays(first,true,960,540),true);
  assert.equal(showDisplays(first,true,390,844),false);
  assert.equal(showDisplays(load(first),true,640,390),true);
  for(const pip of [true,false]){
    assert.equal(showDisplays(load({pip}),true,960,540),pip);
    assert.equal(showDisplays(load({camera:0,pip}),true,390,844),pip);
  }
});
