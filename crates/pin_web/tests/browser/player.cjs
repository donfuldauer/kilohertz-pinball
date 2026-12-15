// Real presented frames under the shipping CSP. The tests count successful submissions,
// not animation callbacks, and retain screenshots for the windowed evidence.
const {chromium,devices}=require('playwright');
const assert=require('node:assert/strict');
const fs=require('node:fs');
const path=require('node:path');
const {setTimeout:delay}=require('node:timers/promises');
const root=path.resolve('target/web/dist/test');
const args=['--enable-unsafe-webgpu','--enable-features=Vulkan','--use-angle=vulkan','--ignore-gpu-blocklist'];
function swiftshader() {
  if(process.env.PIN_CHROMIUM) return path.join(path.dirname(fs.realpathSync(process.env.PIN_CHROMIUM)),'vk_swiftshader_icd.json');
  const dir=path.join(require('node:os').homedir(),'.cache','ms-playwright');
  const file=fs.readdirSync(dir,{recursive:true}).find(p=>p.includes('headless_shell')&&p.endsWith('vk_swiftshader_icd.json'));
  assert.ok(file,'Missing Chromium headless shell SwiftShader driver');
  return path.join(dir,file);
}

async function poll(page,predicate,label) {
  const deadline=Date.now()+90000;
  let state;
  do {
    state=await page.evaluate(()=>{
      if(!window.pinball) return null;
      const s=pinball.state();
      return {...s,angles:Array.from(s.angles||[]),title:document.querySelector('#title').textContent};
    });
    if(state&&predicate(state))return state;
    await delay(25);
  } while(Date.now()<deadline);
  throw Error(label+' timed out '+JSON.stringify(state));
}

async function enter(page,url,mode) {
  await page.goto(url+'?test=1');
  const ready=await poll(page,s=>s.frame>0||(!s.loading&&s.lastError),'first present');
  assert.equal(ready.mode,mode);
  assert.ok(ready.frame>0,ready.lastError);
  console.log(mode,'first present',ready.loadMs,'ms',ready.memory,'bytes');
  const {width,height}=page.viewportSize();
  if(width>=height){
    const play=await page.locator('#play').boundingBox();
    assert.ok(play.x+play.width<=width*.35,'Start game clears the playfield');
  }
}

async function replay(page,mode) {
  for(const name of ['apex_circuit','sky_deck','feature_lab']) {
    const verdict=await page.evaluate(async name=>{
      const bytes=async path=>new Uint8Array(await (await fetch('test/'+path)).arrayBuffer());
      const want=await (await fetch('test/'+name+'.txt')).text();
      const got=await pinball.replay(await bytes('bundles/'+name+'_lua.zip'),await bytes('recordings/'+name+'_bot60.khzrec'),0);
      if(got===want && got.startsWith('0 '))return 'ok';
      const lines=want.split('\n');
      return got.split('\n').find((l,i)=>lines[i]!==l)||'truncated';
    },name);
    assert.equal(verdict,'ok',mode+' '+name+' rendered replay');
    console.log(mode,name,'per-tick parity');
  }
}

// REQ-WEB-020: sample both keys and both touch pads against presented frames.
async function press(page,side,touch) {
  const index=side==='left'?0:1;
  const event=touch?'pointerdown':'keydown';
  const key=index?'ShiftRight':'ShiftLeft';
  const pad=await page.locator('[data-pad="'+side+'_flipper"]').boundingBox();
  const session=touch?await page.context().newCDPSession(page):null;
  await page.evaluate(({event,index})=>{
    window.latency=null;
    window.addEventListener(event,()=>{
      const base=pinball.state();
      function check() {
        const s=pinball.state();
        if(Math.abs(s.angles[index]-base.angles[index])>=Math.PI/180||s.frame-base.frame>2) {
          window.latency={frames:s.frame-base.frame,delta:Math.abs(s.angles[index]-base.angles[index])};
        } else requestAnimationFrame(check);
      }
      requestAnimationFrame(check);
    },{once:true,capture:true});
  },{event,index});
  if(touch) await session.send('Input.dispatchTouchEvent',{type:'touchStart',touchPoints:[{x:pad.x+pad.width/2,y:pad.y+pad.height/2}]});
  else await page.keyboard.down(key);
  const held=await poll(page,s=>Math.abs(s.angles[index])>0.4,side+' raised');
  const latency=await page.evaluate(()=>window.latency);
  assert.ok(latency&&latency.frames>=1&&latency.frames<=2&&latency.delta>=Math.PI/180,JSON.stringify(latency));
  assert.ok(Math.abs(held.angles[1-index])<0.03,'other flipper moved');
  if(touch) {
    await session.send('Input.dispatchTouchEvent',{type:'touchCancel',touchPoints:[]});
    await session.detach();
  } else await page.keyboard.up(key);
  await poll(page,s=>Math.abs(s.angles[index])<0.03,side+' released');
  console.log(side,event,latency.frames,'frames');
}

// REQ-WEB-023. In Close Playfield the centre-bottom lane contains the
// flippers. Keep the plunger clear of that lane and the 22% backglass.
async function landscapeControls(page) {
  const {width,height}=page.viewportSize();
  const launch=await page.locator('[data-pad="launch"]').boundingBox();
  const right=await page.locator('[data-pad="right_flipper"]').boundingBox();
  const insetBottom=height/2+Math.min(width*.22*.75,height*.34)/2;
  assert.ok(launch.x>width*.625&&launch.y>=insetBottom,'plunger clears flippers and PiP');
  assert.ok(launch.y+launch.height<=right.y||launch.x+launch.width<=right.x,'separate pads');
  assert.ok(launch.width>=44&&launch.height>=44,'touch target');
  const action=await page.locator('[data-pad="action"]').boundingBox();
  assert.ok(action.width>=44&&action.height>=44&&action.x+action.width<width*.375,
    'Action stays outside the flipper lane');
}

// REQ-WEB-015/016. A successful submission can still display only the PiP.
// Sample the actual cabinet and playfield, clear of the HUD and pads.
async function checkPresentedTable(page,mode,png,region) {
  const deviation=await page.evaluate(async ({encoded,region})=>{
    const bytes=Uint8Array.from(atob(encoded),c=>c.charCodeAt(0));
    const frame=await createImageBitmap(new Blob([bytes],{type:'image/png'}));
    const canvas=document.createElement('canvas');
    canvas.width=96;
    // On the Standard camera sample the interior of the
    // backglass art so the surrounding cabinet cannot mask a blank panel.
    const backglass=region==='backglass';
    canvas.height=backglass?36:180;
    const ctx=canvas.getContext('2d');
    ctx.drawImage(frame,frame.width*.44,frame.height*(backglass ? .22 : .25),
      frame.width*.12,frame.height*(backglass ? .08 : .5),
      0,0,canvas.width,canvas.height);
    frame.close();
    const pixels=ctx.getImageData(0,0,canvas.width,canvas.height).data;
    let sum=0,squares=0;
    for(let i=0;i<pixels.length;i+=4) {
      const y=.299*pixels[i]+.587*pixels[i+1]+.114*pixels[i+2];
      sum+=y;
      squares+=y*y;
    }
    const n=pixels.length/4;
    return Math.sqrt(Math.max(0,squares/n-(sum/n)**2));
  },{encoded:png.toString('base64'),region});
  assert.ok(deviation>10,mode+' missing presented '+region+' detail, luma SD '+deviation);
}

async function desktop(page,mode) {
  if(await page.locator('#dismiss').isVisible()) await page.click('#dismiss');
  const intro=await page.screenshot({path:'target/'+mode+'-intro.png'});
  await checkPresentedTable(page,mode,intro,'backglass');
  await page.click('#play');
  const switching=await poll(page,s=>s.camera===5&&s.pip,'automatic landscape view');
  await landscapeControls(page);
  await press(page,'left',false);
  await press(page,'right',false);
  await require('./focused.cjs')(page);
  await poll(page,s=>s.audio==='worklet','audio unlock');
  // CameraRig::TRANSITION_MS = 250. Wait from the actual preset change,
  // even if the simulation clock had been running before Start.
  const settled=await poll(page,s=>s.tick>=switching.tick+300,'close camera blend');
  await poll(page,s=>s.frame>settled.frame,'settled close playfield');
  await checkPresentedTable(page,mode,await page.screenshot({path:'target/'+mode+'.png'}),'playfield');
  await page.click('#menu');
  await page.click('#cards');
  const cards=await page.locator('#prints canvas').evaluateAll(nodes=>nodes.map(canvas=>{
    const {width,height}=canvas;
    const data=canvas.getContext('2d').getImageData(0,0,width,height).data;
    let darkest=255,lightest=0;
    for(let i=0;i<data.length;i+=4) {
      darkest=Math.min(darkest,data[i]);
      lightest=Math.max(lightest,data[i]);
    }
    return width>1&&height>1&&lightest-darkest>32;
  }));
  assert.deepEqual(cards,[true,true],'both physical apron prints are readable in the menu');
  assert.equal(await page.evaluate(()=>pinball.state().playing),false);
  await page.screenshot({path:'target/'+mode+'-cards.png'});
  await page.keyboard.press('Escape');
  await poll(page,s=>s.playing,'return from cards');
  await page.keyboard.press('i');
  await page.click('#leave-reader');
  await page.click('#menu');
  await page.selectOption('#quality',{index:0});
  const paused=await poll(page,s=>!s.playing&&s.quality===0,'quality change');
  await page.locator('#preset').evaluate(select=>select.addEventListener('change',()=>{
    window.previousPreview=pinball.state().frame;
  },{once:true}));
  await page.selectOption('#preset',{index:2});
  const before=await page.evaluate(()=>window.previousPreview);
  const preview=await poll(page,s=>s.camera===2&&s.frame>before,'settings preview');
  assert.equal(preview.tick,paused.tick);
  // The scene is frozen behind the settings dialog. Confirm that one
  // preview arrives and no more work is submitted for an unchanged image.
  const still=await page.evaluate(async()=>{
    for(let i=0;i<8;i++)await new Promise(requestAnimationFrame);
    return pinball.state().frame;
  });
  assert.equal(still,preview.frame);
  const viewport=page.viewportSize();
  await page.setViewportSize({width:480,height:320});
  const resized=await poll(page,s=>s.frame>still,'resize behind settings');
  assert.equal(resized.tick,paused.tick);
  await page.setViewportSize(viewport);
  await page.check('#pip');
  await page.click('#resume');
  await page.reload();
  await poll(page,s=>s.pip&&s.camera===2&&s.quality===0&&s.frame>0,'persisted settings');
}

// REQ-TBL-004, REQ-WEB-001..003. Open the release catalog, serve and
// launch on the actual controls, replay through both rules VMs and check
// every tick against the native build. Grey Box ships only Lua.
async function catalog(page,mode) {
  const entries=[
    ['penny_fair','Penny Fair'],['bell_garden','Bell Garden'],
    ['solar_relay','Solar Relay'],['night_post','Night Post'],
    ['greybox','Grey Box'],['deep_current','Deep Current'],
  ];
  assert.equal(await page.locator('#tables [data-table]').count(),8);
  assert.equal(await page.locator('#tables [data-table="greybox"]').count(),0);
  for(const [name,title] of entries) {
    await page.click('#menu');
    const button=page.locator('[data-table="'+name+'"]');
    if(name==='greybox') {
      assert.equal(await button.isVisible(),false);
      await page.click('#diagnostics summary');
    }
    assert.ok((await button.textContent()).startsWith(title),name);
    // The first rendered scene must precede any playing time. Observe
    // every animation turn, including while Playwright waits for click().
    await page.evaluate(()=>{
      const previous=pinball.state().sequence;
      window.firstTableTick=null;
      requestAnimationFrame(function observe(){
        const s=pinball.state();
        if(s.sequence>previous&&!s.loading)window.firstTableTick=s.tick;
        else requestAnimationFrame(observe);
      });
    });
    await button.click();
    await poll(page,s=>!s.loading&&s.title===title&&!s.active&&s.tick>0,name+' load');
    assert.equal(await page.evaluate(()=>window.firstTableTick),0,name+' initial scene');
    assert.equal(await button.getAttribute('aria-pressed'),'true');
    await page.click('#play');
    const started=await poll(page,s=>s.active&&s.playing,name+' start');
    const label=await page.locator('[data-pad="left_flipper"]').getAttribute('aria-label');
    assert.equal(label,name==='penny_fair'?'Nudge left':'Left flipper');
    const guide=await page.locator('#view').getAttribute('aria-label');
    assert.ok(guide.startsWith(title)&&guide.includes(name==='penny_fair'?'nudge':'flip'));
    if(name==='apex_circuit'||name==='sky_deck'){
      const side=name==='apex_circuit'?'left':'right';
      assert.ok(guide.includes('both '+side+' flippers'));
      assert.doesNotMatch(guide,/Ctrl/);
    }
    await page.keyboard.down('Space');
    if(name==='deep_current')await page.click('[data-pad="action"]');
    await poll(page,s=>s.tick>=started.tick+300,name+' charge');
    await page.keyboard.up('Space');
    const launched=await poll(page,s=>s.tick>started.tick+600,name+' launch');
    assert.equal(launched.title,title);
    assert.equal(launched.lastError,'');
    await page.screenshot({path:'target/'+mode+'-'+name+'.png'});
    for(const vm of name==='greybox'?['lua']:['lua','wasm']) {
      const result=await page.evaluate(async ({name,vm})=>{
        const read=async path=>new Uint8Array(await (await fetch(path)).arrayBuffer());
        const base='test/'+name+'_'+vm;
        const bytes=await read(vm==='lua'?'tables/'+name+'.pinbundle':base+'.zip');
        const want=await (await fetch(base+'.txt')).text();
        const got=await pinball.replay(bytes,await read(base+'.khzrec'),1);
        return got===want&&got.startsWith('0 ')&&got.trimEnd().split('\n').length===(name==='deep_current'?10001:5001);
      },{name,vm});
      assert.ok(result,mode+' '+name+' '+vm+' per-tick replay');
    }
    console.log(mode,title,'catalog + launch + replay verified');
  }
  await page.reload();
  await poll(page,s=>s.frame>0&&s.title==='Deep Current','persisted lower-deck table');
}

async function files(page) {
  const picker=page.locator('#file');
  assert.equal(await picker.getAttribute('accept'),null);
  await picker.setInputFiles(path.join(root,'bundles/sky_deck_lua.zip'));
  await poll(page,s=>!s.loading&&/sky deck/i.test(s.title),'picker');
  const before=await page.evaluate(()=>pinball.state().memory);
  await page.evaluate(()=>{
    const dt=new DataTransfer();
    dt.items.add(new File([new Uint8Array(33*1024*1024)],'too-big.zip'));
    window.dispatchEvent(new DragEvent('drop',{dataTransfer:dt}));
  });
  const refused=await poll(page,s=>s.lastError.includes('too large'),'oversize drop');
  assert.equal(refused.memory,before);
  const lines=fs.readFileSync(path.join(root,'corpus.txt'),'utf8').trimEnd().split('\n');
  assert.equal(lines.length,33);
  // Exercise the actual UI routes as well as the corpus API. The error
  // text must be identical to the platform-independent native loader.
  for (const [route,prefix] of [['picker','31_duplicate_names'],['drop','30_too_many_entries']]) {
    const row=lines.find(line=>line.startsWith(prefix));
    assert.ok(row?.includes(' ERR '),prefix);
    const [file,expected]=row.split(' ERR ');
    if(route==='picker') await picker.setInputFiles(path.join(root,'corpus',file));
    else await page.evaluate(async file=>{
      const dt=new DataTransfer();
      dt.items.add(new File([await (await fetch('test/corpus/'+file)).blob()],file));
      window.dispatchEvent(new DragEvent('drop',{dataTransfer:dt}));
    },file);
    const error=await poll(page,s=>!s.loading&&s.lastError,route+' invalid file');
    assert.equal(error.lastError,expected,route+' native error');
    assert.match(error.title,/sky deck/i);
  }
  for(const row of lines) {
    const file=row.split(' ')[0];
    const got=await page.evaluate(async file=>{
      const bytes=new Uint8Array(await (await fetch('test/corpus/'+file)).arrayBuffer());
      return pinball.sizeCheck(bytes.length)||pinball.zipCheck(bytes);
    },file);
    assert.equal(file+' '+got,row);
  }
  await page.evaluate(async()=>{
    const dt=new DataTransfer();
    dt.items.add(new File([await (await fetch('test/bundles/apex_circuit_wasm.zip')).blob()],'player.zip'));
    window.dispatchEvent(new DragEvent('drop',{dataTransfer:dt}));
  });
  await poll(page,s=>!s.loading&&/apex/i.test(s.title),'drop after invalid bundles');
  assert.ok(!await page.evaluate(()=>localStorage.getItem('kilohertz').includes('player.zip')));
  for(const name of ['error','budget','fuel']) {
    const seq=await page.evaluate(()=>pinball.state().sequence);
    await picker.setInputFiles(path.join(root,name+'.zip'));
    const s=await poll(page,s=>s.sequence>seq&&!s.loading&&s.lastError,'script fault '+name);
    assert.match(s.lastError,/Tilt/);
    assert.match(s.lastError,name==='error'?/test failure/:/budget|fuel/i);
  }
  await picker.setInputFiles(path.join(root,'bundles/apex_circuit_lua.zip'));
  await poll(page,s=>s.playing&&s.tick>10,'load after tilt');
  // REQ-WEB-004: a panic-abort terminates the instance with a Wasm trap.
  // Use an unreachable instruction, then require a fresh glue generation
  // that can step and respond to input with the same bundle.
  const beforeTrap=await page.evaluate(()=>document.querySelector('#title').textContent);
  await page.evaluate(async()=>{
    const {instance}=await WebAssembly.instantiate(Uint8Array.of(0,97,115,109,1,0,0,0,1,4,1,96,0,0,3,2,1,0,7,5,1,1,116,0,0,10,5,1,3,0,0,11));
    setTimeout(()=>instance.exports.t(),0);
  });
  const restored=await poll(page,s=>s.generation===2&&s.playing&&s.tick>10&&s.lastError.includes('restarted'),'fresh instance');
  assert.equal(restored.title,beforeTrap);
}

// REQ-WEB-023: no scrolling or score/controls overlap in either orientation.
async function mobile(browser,url,device,landscape) {
  const config=devices[device];
  const {width,height}=config.viewport;
  const page=await browser.newPage({...config,viewport:landscape?{width:height,height:width}:config.viewport});
  try {
    await enter(page,url,'webgpu');
    await page.tap('#play');
    await poll(page,s=>s.camera===(landscape?5:0),'automatic mobile view');
    await page.tap('#menu');
    await page.check('#pip');
    await page.tap('#resume');
    await poll(page,s=>s.frame>1&&s.pip&&s.playing,'mobile PiP');
    const layout=await page.evaluate(()=>{
      const el=document.documentElement;
      return el.scrollWidth<=innerWidth && el.scrollHeight<=innerHeight &&
        getComputedStyle(document.querySelector('canvas')).touchAction==='none' &&
        document.querySelector('#readout').getBoundingClientRect().bottom<document.querySelector('#pads').getBoundingClientRect().top;
    });
    assert.ok(layout,device+' layout');
    if(landscape)await landscapeControls(page);
    await press(page,'left',true);
    await press(page,'right',true);
    await page.tap('[data-pad="launch"]');
    await page.screenshot({path:'target/'+device.replaceAll(' ','-')+(landscape?'-wide':'')+'.png'});
  } finally {await page.close();}
}

async function guard(page) {
  await page.click("#dismiss");
  // Use the actual FrameLoop, with a controlled monotonic clock. Every tick costs 9 ms.
  await page.evaluate(()=>{
    const real=performance.now.bind(performance);
    let clock=real();
    performance.now=()=>clock+=9;
  });
  const s=await poll(page,s=>s.lastError.includes('rules too slow'),'frame guard');
  assert.ok(await page.locator('#banner').isVisible());
  assert.equal(await page.locator('#banner span').textContent(),s.lastError);
  await page.evaluate(()=>{delete performance.now;});
  const resumed=await poll(page,a=>a.tick>s.tick,'frame guard release');
  assert.equal(resumed.lastError,s.lastError,'a single healthy frame cannot clear the warning');
  const recovered=await poll(page,a=>!a.lastError&&a.frame>s.frame,'sustained recovery');
  assert.ok(recovered.tick>=s.tick+2000,'at least 2s of healthy simulated time');
  assert.ok(await page.locator('#banner').isHidden());
}

async function negativeCsp(browser,url) {
  const page=await browser.newPage();
  await page.route(url+'?test=1',async route=>{
    const response=await route.fetch();
    const headers=response.headers();
    headers['content-security-policy']=headers['content-security-policy'].replace("'wasm-unsafe-eval'",'');
    await route.fulfill({response,headers});
  });
  await page.goto(url+'?test=1');
  const s=await poll(page,s=>!s.loading&&s.lastError,'CSP rejection');
  assert.match(s.lastError,/wasm|content security|compile/i);
  assert.equal(s.frame,0);
  await page.close();
}

module.exports=async (url,waitForReport)=>{
  const driver=swiftshader();
  assert.ok(fs.existsSync(driver),driver);
  const browser=await chromium.launch({args,executablePath:process.env.PIN_CHROMIUM,
    env:{...process.env,VK_DRIVER_FILES:driver,VK_ICD_FILENAMES:driver}});
  try {
    const probe=await browser.newPage();
    await probe.goto(url+'probe.html?name=chromium');
    await waitForReport('chromium');
    await probe.close();
    for(const mode of ['webgpu','webgl']) {
      await require('./media.cjs')(browser,url,mode);
      if(process.env.PIN_WEB_CAMERA_HISTORY==='1') await require('./history.cjs')(browser,url,mode);
      const page=await browser.newPage({viewport:{width:800,height:540}});
      const errors=[];
      page.on('pageerror',e=>errors.push(String(e)));
      page.on('console',m=>{
        if(m.type()==='error'||/validation error|shader compilation failed/i.test(m.text()))errors.push(m.text());
      });
      if(mode==='webgl') await page.addInitScript(()=>Object.defineProperty(navigator,'gpu',{value:undefined}));
      try {
        await enter(page,url,mode);
        await require('./reference.cjs')(page,mode);
        await replay(page,mode);
        await desktop(page,mode);
        await catalog(page,mode);
        if(mode==='webgpu') {
          await files(page);
          await guard(page);
        }
        assert.deepEqual(errors,[]);
      } catch(error) {
        console.error(mode,errors);
        throw error;
      } finally {await page.close();}
    }
    for(const device of ['Pixel 7','iPhone 14']) {
      for(const wide of [false,true]) await mobile(browser,url,device,wide);
    }
    await negativeCsp(browser,url);
  } finally {await browser.close();}
};
