import assert from 'node:assert/strict';
import test from 'node:test';
import { hasIntegratedRemoteDataBinding, remoteResourceUseHint } from '../apps/desktop/src/lib/remote-resource-support.ts';

const touchpad = {
  id: 'remote-touchpad', local: false, simulated: false, capabilityClass: 'touchpad',
  availability: 'available', displayName: '任意设备名称',
  ports: [{ direction: 'source', profile: 'capyio.input.touchpad-frames/1' }],
};

test('integrated use requires a real remote touchpad Source with the supported profile', () => {
  assert.equal(hasIntegratedRemoteDataBinding(touchpad), true);
  for (const variant of [
    { local: true }, { simulated: true }, { capabilityClass: 'camera' },
    { ports: [{ direction: 'sink', profile: 'capyio.input.touchpad-frames/1' }] },
    { ports: [{ direction: 'source', profile: 'capyio.input.touchpad-frames/2' }] },
    { ports: [{ direction: 'source', profile: 'capyio.input.touch-events/1' }] },
  ]) assert.equal(hasIntegratedRemoteDataBinding({ ...touchpad, ...variant }), false);
});

test('catalog hints distinguish integrated, offline, experimental and simulated resources', () => {
  assert.equal(remoteResourceUseHint(touchpad).label, '触控板可申请');
  assert.equal(remoteResourceUseHint({ ...touchpad, availability: 'offline' }).label, '触控板当前离线');
  assert.equal(remoteResourceUseHint({ ...touchpad, local: true }), null);
  assert.equal(remoteResourceUseHint({ ...touchpad, simulated: true }).label, '演示资源');
  for (const capabilityClass of ['microphone', 'speaker', 'camera', 'imu', 'gamepad', 'display', 'haptics', 'future-profile']) {
    const resource = { ...touchpad, capabilityClass };
    assert.match(remoteResourceUseHint(resource).label, /实验功能入口/);
    assert.match(remoteResourceUseHint(resource).detail, /尚未接入/);
  }
});
