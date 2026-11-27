import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  applyWorkstationPreset, intentKey, operationStatus, restoreIntent, routeOptions, takeOver,
} from '../apps/desktop/src/lib/workstation.ts';

function capability(nodeId, id, capabilityClass, direction, profile, simulated = false) {
  return {nodeId, id, nodeName: nodeId, displayName: capabilityClass, capabilityClass, simulated,
    ports: [{id: `${id}-port`, direction, profile}]};
}

function options() {
  const audio = 'capyio.audio.frames/1';
  const video = 'capyio.video.frames/1';
  const display = 'capyio.display.frames/1';
  return routeOptions([
    capability('host', 'speaker-source', 'speaker', 'source', audio),
    capability('host', 'capture-sink', 'microphone', 'sink', audio),
    capability('host', 'camera-sink', 'camera', 'sink', video),
    capability('host', 'display-source', 'display', 'source', display),
    capability('tablet', 'speaker-sink', 'speaker', 'sink', audio),
    capability('tablet', 'mic-source', 'microphone', 'source', audio),
    capability('tablet', 'camera-source', 'camera', 'source', video),
    capability('tablet', 'display-sink', 'display', 'sink', display),
    capability('tablet', 'display-control', 'display', 'control', display),
    capability('tablet', 'demo-display', 'display', 'sink', display, true),
    capability('tablet', 'incompatible-display', 'display', 'sink', 'capyio.display.frames/2'),
  ], 'host');
}

test('preset candidates bind typed opposite ports at identical profile versions', () => {
  const list = options();
  assert.equal(list.length, 4);
  const mic = list.find(option => option.intent.source.capability_id === 'mic-source');
  assert.deepEqual(mic.intent, {
    source: {node_id: 'tablet', capability_id: 'mic-source', port_id: 'mic-source-port'},
    sink: {node_id: 'host', capability_id: 'capture-sink', port_id: 'capture-sink-port'},
    profile: {name: 'capyio.audio.frames', major: 1},
    restore: 'manual_only',
  });
  assert.equal(new Set(list.map(option => intentKey(option.intent))).size, list.length);
});

test('reconnect restore requires opt-in and excludes camera and microphone DTOs', () => {
  for (const option of options()) {
    assert.equal(restoreIntent(option, false).restore, 'manual_only');
    const id = option.intent.source.capability_id;
    const allow = ['display-source', 'speaker-source'].includes(id);
    assert.equal(option.canRestore, allow);
    assert.equal(restoreIntent(option, true).restore, allow ? 'on_trusted_reconnect' : 'manual_only');
    assert.equal(option.intent.restore, 'manual_only');
  }
});

test('preset switch sends the clicked revision as a manual operation and displays each outcome', async () => {
  const preset = {id: 'conference', revision: 7, routes: options().map(item => item.intent)};
  const outcomes = [
    {intent: preset.routes[0], status: 'reused', route: 'existing', owner_fence: null},
    {intent: preset.routes[1], status: 'Committed', route: 'new', owner_fence: 4},
    {intent: preset.routes[2], status: 'peer offline', route: null, owner_fence: null},
  ];
  const api = {applyPreset: async (...args) => {
    assert.deepEqual(args, ['conference', 7, 'op-55', 'manual']);
    return outcomes;
  }};
  assert.deepEqual(await applyWorkstationPreset(api, preset, 'op-55'), outcomes);
  assert.equal(operationStatus('reused').tone, 'success');
  assert.match(operationStatus('Committed').label, /等待流就绪/);
  assert.equal(operationStatus('removed').tone, 'success');
  assert.deepEqual(operationStatus('peer offline'), {label: 'peer offline', tone: 'warning'});
  await assert.rejects(
    applyWorkstationPreset({applyPreset: async () => { throw Error('preset revision conflict'); }}, preset, 'op-56'),
    /revision conflict/,
  );
});

test('takeover is manual, uses the provided fence or observes the current owner, and handles failed cleanup', async () => {
  const original = restoreIntent(options().find(option => option.canRestore), true);
  const sent = [];
  const api = {preempt: async (...request) => {
    sent.push(request);
    return {outcome: request[1] === null ? 'cleanup_pending' : 'conflict', owner_fence: 9};
  }};
  const first = await takeOver(api, original, null, 'observe');
  assert.equal(sent[0][0].restore, 'manual_only');
  assert.deepEqual(sent[0].slice(1), [null, 'observe']);
  assert.match(operationStatus(first.outcome).label, /释放资源/);
  const stale = await takeOver(api, original, 7, 'compare');
  assert.deepEqual(sent[1].slice(1), [7, 'compare']);
  assert.match(operationStatus(stale.outcome).label, /归属已变化/);
  assert.equal(operationStatus('denied').tone, 'warning');
  assert.equal(original.restore, 'on_trusted_reconnect');
});
