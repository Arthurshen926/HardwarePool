import { test } from 'node:test';
import assert from 'node:assert/strict';
import { parsePairedPeers, controlConnectionError } from '../apps/desktop/src/lib/peer-connection.ts';

const peer = { nodeId: '00000000-0000-4000-8000-000000000001', displayName: 'Tablet', revoked: false };

test('paired metadata remains usable without multicast and exposes no credential fields', () => {
  assert.deepEqual(parsePairedPeers([]), []);
  assert.deepEqual(parsePairedPeers([peer]), [peer]);
  assert.deepEqual(parsePairedPeers([{ ...peer, revoked: true }]), [{ ...peer, revoked: true }]);
  assert.throws(() => parsePairedPeers([{ ...peer, credentialHandle: 'secret' }]));
});

test('invalid bounded paired inventory fails closed', () => {
  for (const value of [null, {}, [null], [peer, peer], Array(65).fill(peer)]) assert.throws(() => parsePairedPeers(value));
  for (const patch of [{ nodeId: '' }, { nodeId: '00000000-0000-0000-0000-000000000000' },
    { displayName: '' }, { displayName: 'x'.repeat(129) }, { displayName: '\nTablet' }, { revoked: 'false' }]) {
    assert.throws(() => parsePairedPeers([{ ...peer, ...patch }]));
  }
});

test('connection errors distinguish credentials, trust, endpoint and transport without hiding evidence', () => {
  for (const [reason, expected] of [
    ['Windows DPAPI unprotection failed', '同一用户'],
    ['manual endpoint belongs to an unpaired Node', '尚未完成配对'],
    ['manual endpoint belongs to a revoked Node', '吊销'],
    ['manual control endpoint is invalid', '无线调试端口'],
    ['authenticated control connection failed: refused', '不是 ADB 端口'],
    ['authenticated control connection failed: invalid peer certificate: BadSignature', '不是 Android 无线调试/ADB 端口'],
    ['pairing directory refresh failed: malformed JSON', '未使用旧凭据'],
    ['peer already has an authenticated control connection', '已经连接'],
    ['unexpected error', '下方原因'],
  ]) {
    const message = controlConnectionError(new Error(reason));
    assert.ok(message.includes(expected), message);
    assert.ok(message.includes(reason), message);
  }
});
