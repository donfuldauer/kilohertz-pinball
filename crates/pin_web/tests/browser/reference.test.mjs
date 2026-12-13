import assert from 'node:assert/strict';
import test from 'node:test';
import reference from './reference.cjs';

test('REQ-WEB-015 counts pixels by maximum absolute RGB difference as in S3', () => {
  const a = Buffer.alloc(640 * 360 * 4);
  const b = Buffer.from(a);
  a[0] = 1;
  b[5] = 2;
  b[7] = 255; // alpha is outside the S3 metric
  b[10] = 3;
  b[12] = b[13] = 8; // two channels, one pixel
  a[17] = 9;
  b[20] = 26;
  const pair = reference.compare(a, b);
  assert.equal(pair.changed, 6);
  assert.equal(pair.aboveTwo, 4);
  assert.equal(pair.aboveEight, 2);
  assert.equal(pair.peak, 26);
  assert.ok(reference.matchesS3(pair));
  a[24] = 3;
  assert.ok(!reference.matchesS3(reference.compare(a, b)));
  a[24] = 0;
  b[20] = 27;
  assert.ok(!reference.matchesS3(reference.compare(a, b)));
});
