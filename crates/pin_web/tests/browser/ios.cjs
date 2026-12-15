// simctl can time out on a cold boot even after Safari starts navigating.
// Keep the probe server responsive during openurl and never navigate twice
// once the first request or verdict has arrived.
const {execFile}=require('node:child_process');
const {promisify}=require('node:util');
const {setTimeout:delay}=require('node:timers/promises');
const coldBoot=/\bdomain\s*=\s*NSPOSIXErrorDomain\s*,\s*code\s*=\s*60\b/i;
const backoff=[15000,30000];

async function launchIOS({id,url,server,reportFor,waitForReport,exec=promisify(execFile),sleep=delay}) {
  const probe='probe.html?name=ios';
  let requested=false;
  function observe(req) {
    if(req.method==='GET'&&req.url==='/'+probe) requested=true;
  }
  server.on('request',observe);
  try {
    for(let attempt=0;attempt<=backoff.length;attempt++) {
      if(requested||reportFor('ios')) break;
      try {
        await exec('xcrun',['simctl','openurl',id,url+probe],{encoding:'utf8',timeout:240000});
        break;
      } catch(error) {
        if(error.killed||error.signal||error.code==='ETIMEDOUT'||!coldBoot.test(error.stderr)) throw error;
        if(requested||reportFor('ios')) break;
        if(attempt===backoff.length) throw error;
        console.warn('iOS simctl openurl startup timeout, retrying in',backoff[attempt]/1000,'s');
        await sleep(backoff[attempt]);
      }
    }
  } finally {
    server.off('request',observe);
  }
  // Command acceptance, a GET and even a posted result are not a PASS.
  await waitForReport('ios');
}

module.exports={launchIOS};
