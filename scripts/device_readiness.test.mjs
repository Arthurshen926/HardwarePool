import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { stripTypeScriptTypes } from 'node:module';
import { parseNativeReadiness, readDeviceReadiness, readinessChecks, readinessMedia } from '../apps/desktop/src/lib/device-readiness.ts';
import { initialResourceView, createResourceNavigation, moveResourceNavigation, backResourceNavigation } from '../apps/desktop/src/lib/resource-navigation.ts';

const identity = { applicationId: 'org.capyio.client', version: '0.5.24', revision: 'r7', builtAt: '2026-11-06', processId: 10 };
const check = { id: 'mic', label: '系统麦克风权限', state: 'blocked', detail: '未获得系统录音权限', action: 'permissions' };
const native = () => ({ schemaVersion: 1, identity: { ...identity }, checks: [{ ...check }] });
const snapshot = () => ({ backendMode: 'node_runtime', nodes: [], capabilities: [], routes: [], controlPlane: { simulated: false, pairingState: 'ready', pairedPeerCount: 1, transportState: 'not_connected', catalogExchangeState: 'not_connected', authenticatedConnectionCount: 0 } });
const diagnostics = () => ({ backend: 'test', version: '0.1', revision: 'r7', builtAt: 'test', checks: [], readiness: native() });
const data = () => ({ snapshot: snapshot(), diagnostics: diagnostics(), audioUses: null, cameraUse: null, problems: [], sampledAt: 1 });

test('old hosts remain explicitly unknown; malformed or secret-bearing native DTOs are rejected', () => {
  assert.equal(parseNativeReadiness(undefined), undefined);
  assert.deepEqual(parseNativeReadiness(native()), native());
  for (const v of [null, {}, { ...native(), schemaVersion: 2 }, { ...native(), checks: Array(33).fill(check) },
    { ...native(), checks: [check, check] }, { ...native(), checks: [{ ...check, state: 'assumed_ready' }] },
    { ...native(), checks: [{ ...check, action: 'run_shell' }] }, { ...native(), checks: [{ ...check, detail: 'x'.repeat(1025) }] },
    { ...native(), identity: { ...identity, privateKey: 'not-for-ui' } }, { ...native(), identity: { ...identity, processId: -1 } }]) {
    assert.throws(() => parseNativeReadiness(v));
  }
  const old = data(); delete old.diagnostics.readiness;
  assert.equal(readinessChecks(old).find(c => c.id === 'native-observer').state, 'unknown');
});

test('independent failures and synchronous bridge errors preserve successful device information', async () => {
  const s = snapshot();
  const result = await readDeviceReadiness({ getSnapshot: async () => s, getDiagnostics() { throw Error('service unavailable'); }, getAudioUses: async () => { throw Error('audio unavailable'); }, getCameraUse: async () => null });
  assert.equal(result.snapshot, s);
  assert.equal(result.diagnostics, null);
  assert.deepEqual(result.problems.map(p => p.label), ['版本与组件检查', '音频使用状态']);
  const inverse = await readDeviceReadiness({ getSnapshot: async () => { throw Error('catalog unavailable'); }, getDiagnostics: async () => diagnostics() });
  assert.equal(inverse.snapshot, null);
  assert.ok(inverse.diagnostics.readiness.identity);
  assert.equal(readinessChecks(inverse).find(c => c.id === 'connection').state, 'unknown');
});

test('paired, connected, authorized and active media remain distinct; simulated data never passes', () => {
  const d = data();
  assert.equal(readinessChecks(d).find(c => c.id === 'pairing').state, 'ready');
  assert.equal(readinessChecks(d).find(c => c.id === 'connection').state, 'blocked');
  d.snapshot.controlPlane.transportState = 'connected'; d.snapshot.controlPlane.catalogExchangeState = 'active';
  assert.equal(readinessChecks(d).find(c => c.id === 'connection').state, 'ready');
  d.snapshot.routes = [{ id: 'one', title: 'Microphone', profile: 'capyio.audio.frames/1', state: 'starting', authorization: 'authorized', metrics: { simulated: false } },
    { id: 'mock', profile: 'capyio.audio.frames/1', state: 'active', metrics: { simulated: true } },
    { id: 'stopped', profile: 'capyio.audio.frames/1', state: 'stopped', metrics: { simulated: false } }];
  assert.equal(readinessMedia(d).length, 1);
  assert.match(readinessMedia(d)[0].detail, /等待应用/);
  d.snapshot.backendMode = 'browser_mock'; d.snapshot.controlPlane.simulated = true;
  assert.deepEqual(readinessMedia(d), []);
  assert.equal(readinessChecks(d).find(c => c.id === 'connection').state, 'unknown');
});

test('a mismatched or unrecorded UI/Host identity is not silently treated as the same build', () => {
  const d = data(); d.diagnostics.readiness.uiIdentity = { ...identity, processId: 20 };
  assert.equal(readinessChecks(d).some(c => c.id === 'build-match'), false);
  d.diagnostics.readiness.uiIdentity.revision = 'older';
  assert.match(readinessChecks(d).find(c => c.id === 'build-match').detail, /退出旧节点/);
  d.diagnostics.readiness.uiIdentity.revision = 'unrecorded';
  assert.equal(readinessChecks(d).find(c => c.id === 'build-match').state, 'unknown');
});

test('Windows failed, offline and denied media retain a resource recovery entry', () => {
  const d = data();
  d.snapshot.capabilities = [{ id: 'remote-mic', nodeId:'peer', local: false }];
  d.snapshot.routes = ['failed', 'offline', 'starting'].map((state, i) => ({ id: String(i), title: 'Microphone', profile: 'capyio.audio.frames/1', state, authorization: i === 2 ? 'denied' : 'authorized', source:{nodeId:'peer'}, sink:{nodeId:'local'}, sourceCapabilityId: 'remote-mic', metrics: { simulated: false } }));
  const media = readinessMedia(d);
  assert.equal(media.length, 3);
  assert.ok(media.every(m => m.capability.nodeId === 'peer' && m.capability.id === 'remote-mic'));
  assert.match(media[0].detail, /失败/);
  assert.match(media[1].detail, /离线/);
  assert.match(media[2].detail, /被拒绝/);
});

test('readiness is a read-only observation: no hardware, pairing or connection mutation is called', async () => {
  const calls = [];
  const api = new Proxy({}, { get(_, method) {
    if (!['getSnapshot', 'getDiagnostics', 'getAudioUses', 'getCameraUse'].includes(method)) throw Error(`unexpected mutation ${method}`);
    return async () => { calls.push(method); return ({ getSnapshot: snapshot(), getDiagnostics: diagnostics(), getAudioUses: [], getCameraUse: null })[method]; };
  } });
  await readDeviceReadiness(api);
  assert.deepEqual(calls.sort(), ['getAudioUses', 'getCameraUse', 'getDiagnostics', 'getSnapshot']);
});

test('Android reports adapter status and permission failures without asserting human-audible playback', () => {
  const d = data(); d.snapshot.backendMode = 'android_node';
  d.audioUses = [{ peerNodeId: 'pc', direction: 'microphone', status: 'failed', error: '未获得 Android 系统麦克风权限，尚未开始录音' }, { peerNodeId: 'pc', direction: 'speaker', status: 'active' }];
  const media = readinessMedia(d);
  assert.match(media[0].detail, /尚未开始录音/);
  assert.equal(media[1].detail, '适配器已报告媒体活动');
});

function component(read) {
  const file = readFileSync(new URL('../apps/desktop/src/components/DeviceReadiness.vue', import.meta.url), 'utf8');
  const script = file.split('<script setup lang="ts">')[1].split('</script>')[0].replace(/^import .*;\r?\n/gm, '');
  const code = stripTypeScriptTypes(script);
  const unmounts = []; const emitted = [];
  const model = new Function('ref', 'computed', 'defineProps', 'defineEmits', 'onMounted', 'onUnmounted', 'readDeviceReadiness', 'readinessChecks', 'readinessMedia', 'document', 'window', code + '\nreturn {refresh,data,busy};')(
    value => ({ value }), getter => ({ get value() { return getter(); } }), () => ({ api: {} }), () => (...args) => emitted.push(args), () => {}, cb => unmounts.push(cb), read, readinessChecks, readinessMedia,
    { removeEventListener() {} }, { removeEventListener() {} });
  return { ...model, emitted, unmount: () => unmounts.forEach(f => f()) };
}
test('real page refresh ignores late old responses, and leaving the page prevents state writes or emissions', async () => {
  let finish; let calls = 0;
  const old = new Promise(resolve => { finish = resolve; });
  const latest = data(); latest.sampledAt = 2;
  const page = component(() => ++calls === 1 ? old : Promise.resolve(latest));
  const pending = page.refresh(); await page.refresh(); finish(data()); await pending;
  assert.equal(page.data.value.sampledAt, 2);
  assert.equal(page.emitted.length, 1);
  let complete; const disposed = component(() => new Promise(resolve => { complete = resolve; }));
  const read = disposed.refresh(); disposed.unmount(); complete(data()); await read;
  assert.equal(disposed.data.value, null); assert.deepEqual(disposed.emitted, []);
});

test('readiness direct entry and back navigation preserve the existing resource home', () => {
  assert.equal(initialResourceView('readiness', 'local'), 'readiness');
  const nav = moveResourceNavigation(createResourceNavigation('local'), 'readiness');
  assert.equal(backResourceNavigation(nav).current.view, 'local');
});
