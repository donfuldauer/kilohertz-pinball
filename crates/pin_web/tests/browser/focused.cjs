// REQ-WEB-021/023. Exercise native focus transitions and the actual
// gameplay controls on both browser renderers.
const assert=require('node:assert/strict');

module.exports=async function focusedPads(page) {
  for(const [name,key] of [['left_flipper','Space'],['right_flipper','Enter'],
    ['action','Space'],['launch','Enter']]) {
    const pad=page.locator('[data-pad="'+name+'"]');
    await pad.focus();
    await page.keyboard.down(key);
    await page.keyboard.down(key); // OS repeat
    assert.deepEqual(await page.locator('[data-pad].down').evaluateAll(
      pads=>pads.map(p=>p.dataset.pad)),[name]);
    if(name.endsWith('_flipper')){
      const index=name==='left_flipper'?0:1;
      await page.waitForFunction(i=>Math.abs(pinball.state().angles[i])>0.4,index);
      // Tab changes the keyup target. The old pad must release immediately.
      await page.keyboard.press('Tab');
      await page.waitForFunction(i=>Math.abs(pinball.state().angles[i])<0.03,index);
    }
    await page.keyboard.up(key);
    assert.equal(await page.locator('[data-pad].down').count(),0);
  }
  await page.locator('[data-pad="launch"]').blur();
};
