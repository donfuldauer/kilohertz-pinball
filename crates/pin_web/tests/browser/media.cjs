// REQ-MEDIA-001. The real browser API, app CSP, user bundle and both GPU
// paths. Feed exact frame timestamps so a slow GPU cannot hide a bad seek.
const assert=require('node:assert/strict');

module.exports=async function media(browser,url,mode) {
  const page=await browser.newPage({viewport:{width:840,height:580}});
  try {
    await page.goto(url+'test/media.html');
    const ready=await page.evaluate(async mode=>{
      const api=await import('../'+mode+'/pin_web.js');
      await api.default();
      const game=await api.create_game(document.querySelector('canvas'));
      const status=game.self_test();
      if(!game.allowed()) throw Error(status);
      const bytes=async name=>new Uint8Array(await (await fetch(name)).arrayBuffer());
      const data=await bytes('media.zip');
      const damaged=await bytes('bad-media.zip');
      const load=()=>{
        game.load(data,true);
        game.visible(false,0);
        game.visible(true,0);
        return game.media_warning();
      };
      window.timeline={game,load,damaged};
      return load();
    },mode);
    assert.equal(ready,'');
    async function sample(tick) {
      const snapshot=await page.evaluate(async target=>{
        const {game}=window.timeline;
        let starts=0,stops=0;
        for(let n=0;n<500&&game.tick()<target;n++) {
          const due=Math.min(target,game.tick()+10);
          game.step(due);
          const actions=game.tracks(false);
          for(let i=0;i<actions.length;i+=40) {
            const view=new DataView(actions.buffer,actions.byteOffset+i,40);
            if(view.getUint16(8,true)===660)starts++;
            else stops++;
          }
        }
        while(!game.draw(800,540,0,0,true)) await new Promise(requestAnimationFrame);
        return {tick:game.tick(),score:game.score(),starts,stops};
      },tick);
      assert.equal(snapshot.tick,tick);
      const png=await page.locator('canvas').screenshot({path:'target/'+mode+'-media-'+tick+'.png'});
      const brightness=await page.evaluate(async encoded=>{
        const image=await createImageBitmap(new Blob([Uint8Array.from(atob(encoded),c=>c.charCodeAt(0))]));
        const canvas=document.createElement('canvas');
        canvas.width=140;
        canvas.height=30;
        const ctx=canvas.getContext('2d');
        // Inside the actual 4:1 DMD inset, away from the border.
        ctx.drawImage(image,42,255,140,30,0,0,140,30);
        image.close();
        const rgba=ctx.getImageData(0,0,140,30).data;
        let sum=0;
        for(let i=0;i<rgba.length;i+=4)sum+=rgba[i]+rgba[i+1]+rgba[i+2];
        return sum/(140*30);
      },png.toString('base64'));
      console.log(mode,'timeline',snapshot,'DMD RGB sum',brightness);
      return {...snapshot,brightness};
    }
    const dark=await sample(40);
    assert.equal(dark.starts,1);
    const light=await sample(195);
    assert.equal(light.stops,1);
    assert.ok(light.brightness>dark.brightness+15,'KPV1 frame changed the DMD');
    await page.evaluate(()=>{
      const {game}=window.timeline;
      game.visible(false,195);
      game.step(10195);
      game.visible(true,10195);
      game.step(10195);
      game.visible(false,10195);
      game.visible(true,195);
      if(game.tick()!==195||game.tracks(false).length)throw Error('hidden tab backlog');
    });
    const restarted=await sample(245);
    assert.equal(restarted.starts,1);
    assert.equal(restarted.score,'123');
    assert.ok(restarted.brightness<light.brightness-15,'new scene starts at frame zero');
    const restored=await page.evaluate(()=>{
      const {game,load,damaged}=window.timeline;
      game.load(damaged,true);
      const warning=game.media_warning();
      return {warning,after:load(),tick:game.tick(),tracks:game.tracks(true).length};
    });
    assert.match(restored.warning,/display video .*probe\.kpv/);
    assert.deepEqual([restored.after,restored.tick,restored.tracks],['',0,0]);
    await require("./mechanics.cjs")(page,mode);
  } finally {await page.close();}
};
