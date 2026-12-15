import test from 'node:test';
import assert from 'node:assert/strict';
import {EventEmitter} from 'node:events';
import {launchIOS} from './ios.cjs';

const message='An error was encountered processing the command (domain=NSPOSIXErrorDomain, code=60):';
const failure=(stderr=message,extra={})=>Object.assign(Error('openurl failed'),{stderr,code:60,...extra});

function fixture() {
  const server=new EventEmitter();
  const state={opens:0,delays:[],waits:0,report:null};
  const options={
    server,id:'phone',url:'http://127.0.0.1:1234/',
    reportFor(name) {
      assert.equal(name,'ios');
      return state.report;
    },
    async exec(file,args,opts) {
      state.opens++;
      assert.equal(file,'xcrun');
      assert.deepEqual(args,['simctl','openurl','phone','http://127.0.0.1:1234/probe.html?name=ios']);
      assert.equal(opts.timeout,240000);
      await state.open();
    },
    async sleep(ms) {
      state.delays.push(ms);
      state.duringDelay?.();
    },
    async waitForReport(name) {
      state.waits++;
      assert.equal(name,'ios');
      if(!state.report) throw Error('Timed out waiting for ios');
      if(state.report.ok!==true) throw Error('negative verdict');
    },
  };
  state.run=()=>launchIOS(options).finally(()=>assert.equal(server.listenerCount('request'),0));
  state.get=url=>server.emit('request',{method:'GET',url});
  return state;
}

test('cold iOS startup retries only until simctl accepts the URL',async()=>{
  const s=fixture();
  s.open=()=>{
    if(s.opens===1) {
      s.get('/probe.html?name=safari');
      throw failure('domain = NSPOSIXErrorDomain, code = 60');
    }
    s.report={ok:true};
  };
  await s.run();
  assert.equal(s.opens,2);
  assert.deepEqual(s.delays,[15000]);
  assert.equal(s.waits,1);
});

test('persistent startup errors fail after exactly three attempts',async()=>{
  const s=fixture();
  const error=failure();
  s.open=()=>{throw error;};
  await assert.rejects(s.run(),e=>e===error);
  assert.equal(s.opens,3);
  assert.deepEqual(s.delays,[15000,30000]);
  assert.equal(s.waits,0);
});

test('exit 60, unrelated diagnostics and local process timeouts are fatal',async()=>{
  for(const error of [
    failure(''),failure('Invalid URL'),failure('domain=NSCocoaErrorDomain, code=60'),
    failure('domain=NSPOSIXErrorDomain, code=600'),failure(message,{code:'ETIMEDOUT'}),
    failure(message,{killed:true}),failure(message,{signal:'SIGTERM'}),
  ]) {
    const s=fixture();
    s.open=()=>{throw error;};
    await assert.rejects(s.run(),e=>e===error);
    assert.equal(s.opens,1);
    assert.deepEqual(s.delays,[]);
    assert.equal(s.waits,0);
  }
});

test('an iOS GET during openurl or backoff stops retries but still needs a verdict',async()=>{
  for(const duringOpen of [true,false]) {
    const s=fixture();
    const get=()=>s.get('/probe.html?name=ios');
    s.open=()=>{if(duringOpen) get();throw failure();};
    s.duringDelay=get;
    await assert.rejects(s.run(),/Timed out waiting for ios/);
    assert.equal(s.opens,1);
    assert.deepEqual(s.delays,duringOpen?[]:[15000]);
    assert.equal(s.waits,1);
  }
});

test('an iOS failure posted during backoff cannot be masked by a second launch',async()=>{
  const s=fixture();
  s.open=()=>{throw failure();};
  s.duringDelay=()=>{s.report={ok:false};};
  await assert.rejects(s.run(),/negative verdict/);
  assert.equal(s.opens,1);
  assert.equal(s.waits,1);
});

test('an accepted openurl without a report fails without a retry',async()=>{
  const s=fixture();
  s.open=()=>{};
  await assert.rejects(s.run(),/Timed out waiting for ios/);
  assert.equal(s.opens,1);
  assert.equal(s.waits,1);
});
