import { test } from 'node:test';
import assert from 'node:assert/strict';
import { connectAutomaticPeer, controlConnectionError, requiresConnectionAttention } from '../apps/desktop/src/lib/peer-connection.ts';

const nodeId = '00000000-0000-4000-8000-000000000001';
const candidate = { nodeId, host: '192.0.2.1', controlPort: 43193 };
const cached = { nodeId, host: '192.0.2.2', port: 43193 };
function api(discoveryError, fallbackError) {
  const calls = [];
  return { calls,
    async connectDiscoveredPeer(...args) { calls.push(['discovered', ...args]); if (discoveryError) throw discoveryError; },
    async connectPairedPeerAt(...args) { calls.push(['cached', ...args]); if (fallbackError) throw fallbackError; },
  };
}

test('discovery success and stale address fallback return only authenticated endpoints', async () => {
  const direct = api();
  assert.deepEqual(await connectAutomaticPeer(direct, { nodeId, candidate, cached }), { nodeId, host: candidate.host, port: candidate.controlPort });
  assert.deepEqual(direct.calls, [['discovered', nodeId]]);
  const fallback = api(new Error('connection timed out'));
  assert.deepEqual(await connectAutomaticPeer(fallback, { nodeId, candidate, cached }), cached);
  assert.deepEqual(fallback.calls, [['discovered', nodeId], ['cached', nodeId, cached.host, cached.port]]);
  const cachedOnly = api();
  assert.deepEqual(await connectAutomaticPeer(cachedOnly, { nodeId, cached }), cached);
  assert.deepEqual(cachedOnly.calls, [['cached', nodeId, cached.host, cached.port]]);
});

test('trust and credential failures stop before the cached-address fallback', async () => {
  for (const detail of ['invalid peer certificate: BadSignature', 'peer revoked', 'unpaired Node',
    'DPAPI unprotection failed', 'paired control credential unavailable: missing key', 'pairing directory refresh failed']) {
    const error = new Error(detail);
    const backend = api(error);
    await assert.rejects(connectAutomaticPeer(backend, { nodeId, candidate, cached }), e => e === error);
    assert.deepEqual(backend.calls, [['discovered', nodeId]]);
    assert.equal(requiresConnectionAttention(error), true);
  }
  assert.match(controlConnectionError('paired control credential unavailable: missing key'), /配对凭据/);
});

test('fallback failure retains its reason and duplicate endpoints are not retried', async () => {
  const failure = new Error('paired control credential unavailable');
  const backend = api(new Error('connection refused'), failure);
  await assert.rejects(connectAutomaticPeer(backend, { nodeId, candidate, cached }), e => e === failure);
  const original = new Error('connection refused');
  const same = api(original);
  await assert.rejects(connectAutomaticPeer(same, { nodeId, candidate,
    cached: { nodeId, host: candidate.host, port: candidate.controlPort } }), e => e === original);
  assert.equal(same.calls.length, 1);
  const wrongPeer = api();
  await assert.rejects(connectAutomaticPeer(wrongPeer, { nodeId, candidate, cached: { ...cached, nodeId: 'another-node' } }), /identity mismatch/);
  assert.deepEqual(wrongPeer.calls, []);
});
