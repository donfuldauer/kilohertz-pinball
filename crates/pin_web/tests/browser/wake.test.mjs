import test from 'node:test';
import assert from 'node:assert/strict';
import fs from 'node:fs';

// main.js boots the whole page on import, so run only the functions under test.
const source=fs.readFileSync(new URL('../../www/main.js',import.meta.url),'utf8');
const lift=name=>source.match(new RegExp('^(async )?function '+name+'\\([^]*?\\n\\}','m'))[0];

function page() {
  const locks=[],pending=[];
  const navigator={wakeLock:{request:()=>new Promise(resolve=>pending.push(()=>{
    const lock={released:false,async release(){this.released=true;}};
    locks.push(lock);
    resolve(lock);
  }))}};
  const controls=new Function('navigator',`
    let wake,active=true,stopped=false,firstPaintPending,loading,recovering,game;
    const paused=()=>stopped,message=()=>{},update=()=>{};
    ${lift('keepAwake')}
    ${lift('fatal')}
    return {keepAwake,fatal,
      pause(){stopped=true;return keepAwake();},resume(){stopped=false;return keepAwake();}};
  `)(navigator);
  return {...controls,grant:()=>pending.splice(0).forEach(resolve=>resolve()),
    held:()=>locks.filter(lock=>!lock.released).length};
}

test('overlapping wake lock requests keep a single lock',async()=>{
  const p=page();
  const calls=[p.keepAwake(),p.keepAwake()];
  p.grant();
  await Promise.all(calls);
  assert.equal(p.held(),1);
  await p.pause();
  assert.equal(p.held(),0);
});

test('a wake lock granted after the pause is released',async()=>{
  const p=page();
  const call=p.keepAwake();
  await p.pause();
  p.grant();
  await call;
  assert.equal(p.held(),0);
});

test('resuming during a release keeps the new wake lock tracked',async()=>{
  const p=page();
  const first=p.keepAwake();
  p.grant();
  await first;
  const pausing=p.pause(),resuming=p.resume();
  p.grant();
  await Promise.all([pausing,resuming]);
  assert.equal(p.held(),1);
  await p.pause();
  assert.equal(p.held(),0);
});

test('a fatal engine error releases the wake lock',async()=>{
  const p=page();
  const call=p.keepAwake();
  p.grant();
  await call;
  p.fatal('stopped');
  await new Promise(setImmediate);
  assert.equal(p.held(),0);
});
