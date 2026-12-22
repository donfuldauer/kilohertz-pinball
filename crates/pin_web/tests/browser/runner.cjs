// Run from repo root: node crates/pin_web/tests/browser/runner.cjs chromium|macos
// Inputs: the Linux dist under target/web/, fixtures.py's output copied under dist/test/.
const {start}=require('../../../../scripts/web/serve.cjs');
const {launchIOS}=require('./ios.cjs');
const fs=require('node:fs');
const path=require('node:path');
const os=require('node:os');
const {execFileSync,spawn}=require('node:child_process');
const {setTimeout:delay}=require('node:timers/promises');
const root=path.resolve('target/web/dist');
const results=path.join(fs.mkdtempSync(path.join(os.tmpdir(),'pinball-')),'report.jsonl');

function reportFor(name) {
  if(!fs.existsSync(results)) return;
  for(const line of fs.readFileSync(results,'utf8').trim().split('\n').filter(Boolean)) {
    const report=JSON.parse(line);
    if(report.name===name) return report;
  }
}

async function waitForReport(name) {
  for(let n=0;n<300;n++) {
    const report=reportFor(name);
    if(report) {
      console.log(report);
      if(report.ok!==true) throw Error(name+': '+report.error);
      return;
    }
    await delay(1000);
  }
  throw Error('Timed out waiting for '+name);
}

async function drive(name,url,port) {
  const binary=name==='safari'?'safaridriver':'geckodriver';
  const driver=spawn(binary,['--port',String(port)],{stdio:'inherit'});
  let session;
  const endpoint='http://127.0.0.1:'+port;
  async function command(route,body) {
    const response=await fetch(endpoint+route,{
      method:body?'POST':'DELETE',
      headers:{'Content-Type':'application/json'},
      body:body?JSON.stringify(body):undefined,
    });
    const {value}=await response.json();
    if(!response.ok) throw Error(JSON.stringify(value));
    return value;
  }
  try {
    for(let n=0;n<100;n++){
      if(driver.exitCode!==null) throw Error(binary+' exited');
      if(await fetch(endpoint+'/status').then(r=>r.ok,()=>false)) break;
      await delay(200);
    }
    const alwaysMatch={browserName:name};
    if(name==='firefox') alwaysMatch['moz:firefoxOptions']={args:['-headless']};
    session=(await command('/session',{capabilities:{alwaysMatch}})).sessionId;
    await command('/session/'+session+'/url',{url:url+'probe.html?name='+name});
    await waitForReport(name);
  } finally {
    try {if(session) await command('/session/'+session);} finally {driver.kill();}
  }
}

async function ios(url,server) {
  const sim=(...args)=>execFileSync('xcrun',['simctl',...args],{encoding:'utf8',timeout:240000});
  const {devices}=JSON.parse(sim('list','devices','available','--json'));
  const phone=Object.keys(devices).filter(k=>k.includes('.iOS-')).sort((a,b)=>b.localeCompare(a,'en',{numeric:true}))
    .flatMap(k=>devices[k]).find(d=>d.name.startsWith('iPhone'));
  if(!phone) throw Error('No iPhone simulator');
  const id=phone.udid;
  console.log('iOS Simulator',phone.name);
  try {
    sim('bootstatus',id,'-b');
    await launchIOS({id,url,server,reportFor,waitForReport});
  } catch(error) {
    sim('io',id,'screenshot','target/ios.png');
    throw error;
  } finally {sim('shutdown',id);}
}

async function run() {
  for(const file of ['probe.html','probe.js','floors.mjs']) fs.copyFileSync(path.join(__dirname,file),path.join(root,file));
  const {server,url}=await start({root,port:0,host:'127.0.0.1',results,maxBody:16384});
  try {
    if(process.argv[2]==='macos') {
      const failures=[];
      for(const check of [()=>drive('safari',url,4444),()=>ios(url,server),()=>drive('firefox',url,4445)]) {
        try {await check();} catch(error) {failures.push(error);}
      }
      if(failures.length) throw new AggregateError(failures);
    } else if(process.argv[2]==='chromium') {
      await require('./player.cjs')(url,waitForReport);
    } else throw Error('Expected chromium or macos');
  } finally {
    server.close();
    if(fs.existsSync(results)) fs.copyFileSync(results,'target/browser.jsonl');
  }
}
run().catch(error=>{console.error(error);process.exitCode=1;});
