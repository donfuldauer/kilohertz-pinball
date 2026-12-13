import test from 'node:test';
import assert from 'node:assert/strict';
import {floors} from './floors.mjs';

test('REQ-WEB-014 WebGPU floor and preceding WebGL-only release on each platform',()=>{
  for (const [ua,major] of [
    ['Windows NT 10.0 Chrome/',113], ['Windows NT 10.0 Chrome/140 Edg/',113],
    ['Windows NT 10.0 Firefox/',141], ['Macintosh Firefox/',145],
    ['iPhone Version/',26], ['Macintosh Version/',26], ['Android 12 Chrome/',121],
  ]) {
    const release = n => floors(ua+n+'.0 Safari/605');
    assert.equal(release(major).webgpu,true,ua);
    assert.equal(release(major-1).webgpu,false,ua);
    assert.equal(release(major-1).webgl,true,ua);
  }
  assert.equal(floors('Android 11 Chrome/123').webgpu,false);
  assert.equal(floors('Android 10 Chrome/121','12.0.0').webgpu,true);
  assert.equal(floors('Linux Firefox/149').webgpu,false);
});
test('REQ-WEB-014 WebGL2 floors compare numeric major and minor components',()=>{
  for (const [low,high] of [
    ['Version/16.3 Safari/605','Version/16.4 Safari/605'],
    ['Chrome/95','Chrome/96'],['Firefox/99','Firefox/100'],
  ]) {
    assert.equal(floors(low).webgl,false);
    assert.equal(floors(high).webgl,true);
  }
  assert.equal(floors('Version/16.10 Safari/605').webgl,true);
  assert.equal(floors('unknown').webgl,false);
});
