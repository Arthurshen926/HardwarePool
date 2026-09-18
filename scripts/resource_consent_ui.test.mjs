import { test } from 'node:test';
import assert from 'node:assert/strict';
import { parseResourceRequests } from '../apps/desktop/src/lib/resource-consent.ts';
const request = { routeId: '00000000-0000-4000-8000-000000000001', peerNodeId: '00000000-0000-4000-8000-000000000002', peerName: 'PC', capabilityName: 'Touchpad', expiresAtMs: 60000 };
test('consent is a bounded typed request, not arbitrary command authority', () => {
  assert.deepEqual(parseResourceRequests([request]), [request]);
  assert.deepEqual(parseResourceRequests([]), []);
  for (const value of [null, [request, request], Array(17).fill(request), [{ ...request, allow: true }],
    [{ ...request, routeId: 'invalid' }], [{ ...request, peerNodeId: '00000000-0000-0000-0000-000000000000' }],
    [{ ...request, peerName: 'x'.repeat(257) }], [{ ...request, expiresAtMs: -1 }], [{ ...request, expiresAtMs: Infinity }]]) {
    assert.throws(() => parseResourceRequests(value));
  }
});
