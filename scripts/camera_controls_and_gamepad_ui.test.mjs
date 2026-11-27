import assert from 'node:assert/strict';
import { test } from 'node:test';
import { stripTypeScriptTypes } from 'node:module';
import { readFileSync } from 'node:fs';

const read = file => readFileSync(new URL('../apps/desktop/src/' + file, import.meta.url), 'utf8');
const camera = read('components/CameraControls.vue');
function mount(api) {
  const script = camera.split('<script setup lang="ts">')[1].split('</script>')[0]
    .replace(/^import .*;$/gm, '').replace(/const props = defineProps<.*?; route: string }>\(\);/, '');
  const props = { api, route: 'route-a' };
  let change;
  const watch = (_, cb) => { change = cb; cb(); };
  const setup = new Function('props', 'ref', 'watch', 'onUnmounted', stripTypeScriptTypes(script) + '\nreturn {send, setZoom, maxZoom, zoom, busy, message}');
  return { ...setup(props, value => ({ value }), watch, () => {}), setRoute(route) { props.route = route; change(); } };
}
test('a camera applies acknowledged zoom limits and keeps the active Route for transforms and lens changes', async () => {
  const calls = [];
  const view = mount({ controlCamera: async (...args) => { calls.push(args); return 6400; } });
  await Promise.resolve();
  for (const [kind,value] of [[1,4],[2,270],[3,1],[4,2350],[5,1],[6,1],[7,1]]) await view.send(kind,value);
  assert.equal(view.maxZoom.value,6400);
  assert.equal(view.zoom.value,2350);
  assert.deepEqual(calls.map(x => x[1]),[8,1,2,3,4,5,6,7]);
  assert.ok(calls.every(x => x[0] === 'route-a'));
});
test('late acknowledgements cannot change the limits or status of a replacement Route',async () => {
  const pending = [];
  const view = mount({ controlCamera: () => new Promise(resolve => pending.push(resolve)) });
  view.setRoute('route-b');
  pending[1](3000); await Promise.resolve();
  pending[0](9000); await Promise.resolve();
  assert.equal(view.maxZoom.value,3000);
  assert.equal(view.busy.value,false);
});
test('rapid zoom input sends only the latest pending position after acknowledgement', async () => {
  const pending = [], sent = [];
  const view = mount({ controlCamera: (_route, kind, value) => {
    sent.push([kind, value]);
    return new Promise(resolve => pending.push(resolve));
  } });
  pending.shift()(6000); await Promise.resolve();
  for (const zoom of [1400, 1800, 2250]) view.setZoom(zoom);
  assert.deepEqual(sent, [[8,0],[4,1400]]);
  pending.shift()(6000); await Promise.resolve();
  assert.deepEqual(sent.at(-1), [4,2250]);
  pending.shift()(6000); await Promise.resolve();
  assert.equal(view.zoom.value, 2250);
});
test('fullscreen gamepad preferences reach the Android bridge and Windows inspector uses live samples', () => {
  const prefs = read('components/GamepadPreferences.vue');
  const panel = read('components/ControllerUsePanel.vue');
  for (const mode of ['xbox360','ds4','dsu']) assert.ok(panel.includes(mode));
  for (const key of ['deadzone','gyroPercent','rumble']) assert.ok(prefs.includes(key));
  const app = read('App.vue');
  assert.match(app,/api\.setGamepadTuning\(settings.deadzone, settings.gyroPercent\)/);
  assert.match(app,/api\.setHapticsStrength\(/);
  const inspector = read('components/GamepadInspector.vue');
  for (const field of ['ageMs','buttons','triggers','gyro','accel','motors']) assert.ok(inspector.includes('state.telemetry.' + field));
});
