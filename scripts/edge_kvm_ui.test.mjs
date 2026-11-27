import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import { decodeTouchpad, encodeTouchpad, edgeRouteState } from '../apps/desktop/src/lib/edge-kvm.ts';

test('Android and Desktop Inspector encode every supported gesture combination identically', () => {
  for (const sensitivity of [25, 100, 300]) {
    for (let flags = 0; flags < 16; flags++) {
      const word = (flags << 9) | sensitivity;
      assert.equal(encodeTouchpad(decodeTouchpad(word)), word);
    }
  }
  assert.deepEqual(decodeTouchpad(7268), { sensitivity: 100, acceleration: false, naturalScrolling: true, tap: true, rightClick: true });
});
test('Android Hub reads system accessibility status on return and opens the native settings action', () => {
  const read = path => readFileSync(new URL(path, import.meta.url), 'utf8');
  const hub = read('../apps/desktop/src/components/AndroidMeshHub.vue');
  const api = read('../apps/desktop/src/lib/api.ts');
  const bridge = read('../platform/android/app/src/main/java/dev/capyio/android/MainActivity.java');
  assert.match(hub, /visibilitychange', refreshKvm/);
  assert.match(hub, /addEventListener\('capyio-kvm-state', refreshKvm\)/);
  assert.match(hub, /removeEventListener\('capyio-kvm-state', refreshKvm\)/);
  assert.match(bridge, /registerContentObserver/);
  assert.match(bridge, /unregisterContentObserver/);
  assert.match(bridge, /CapyAccessibilityKvmService.ACTION_STATE_CHANGED/);
  assert.match(bridge, /public String accessibilityKvmState\(\)/);
  assert.match(api, /CapyIOAndroid\?\.accessibilityKvmState/);
  assert.match(hub, /api.accessibilityKvmState/);
  assert.match(bridge, /new Event\('capyio-kvm-state'\)/);
  assert.match(hub, /@click="openKvmSettings"/);
  assert.match(hub, /无障碍穿屏键鼠/);
  for (const method of ['accessibilityKvmEnabled', 'openAccessibilitySettings']) {
    assert.ok(hub.includes('.' + method));
    assert.ok(api.includes('CapyIOAndroid?.' + method));
    assert.ok(bridge.includes('public boolean ' + method + '()'));
  }
  assert.ok(bridge.includes('Settings.ACTION_ACCESSIBILITY_SETTINGS'));
});

test('unknown preference bits and invalid gain never become an applied UI state', () => {
  for (const value of [0, -1, 24, 301, 8292, 99.5, NaN]) assert.equal(decodeTouchpad(value), null);
  assert.throws(() => encodeTouchpad({ sensitivity: 301 }), RangeError);
});

test('the inspector enables paste only on a complete local-to-peer KVM input pair', () => {
  const prefix='84f4d85e-0c83-44b9-aba2-e5fe84f100';
  const route=(lane,state='active')=>({source:{nodeId:'pc'},sink:{nodeId:'peer'},sourceCapabilityId:prefix+lane+'5',sinkCapabilityId:prefix+lane+'1',state});
  const key=route('2'), pointer=route('1');
  assert.deepEqual(edgeRouteState([key,pointer],'pc','peer'), {started:true,active:true,pointerStarted:true,pointerActive:true,keyboardStarted:true,keyboardActive:true});
  assert.deepEqual(edgeRouteState([key,route('1','starting')],'pc','peer'), {started:true,active:false,pointerStarted:true,pointerActive:false,keyboardStarted:true,keyboardActive:true});
  for(const lanes of [[route('3')],[route('1','stopped')],[{...pointer,source:{nodeId:'third'}}]]){
    assert.deepEqual(edgeRouteState(lanes,'pc','peer'),{started:false,active:false,pointerStarted:false,pointerActive:false,keyboardStarted:false,keyboardActive:false});
  }
});
