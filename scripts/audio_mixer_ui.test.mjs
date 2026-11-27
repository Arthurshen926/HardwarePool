import assert from 'node:assert/strict';
import {test} from 'node:test';
import {readFileSync} from 'node:fs';
import {stripTypeScriptTypes} from 'node:module';
import {audioTargets, hubSource, mixGain} from '../apps/desktop/src/lib/audio-mixer.ts';

test('per-route gain keeps unity and rejects non-finite or out-of-range input',()=>{
  assert.deepEqual([0,50,100,200].map(mixGain),[0,0.5,1,2]);
  for(const n of [-1,201,NaN,Infinity])assert.throws(()=>mixGain(n));
});
test('manual capture uses the selected process tree and scopes default output to virtual playback',()=>{
  assert.deepEqual(hubSource('exclude',4,true),{mode:'exclude',pid:4});
  assert.deepEqual(hubSource('microphone',12,true),{mode:'microphone'});
  assert.deepEqual(hubSource('virtual',0,false),{mode:'virtual',default_output:false});
  for(const pid of [-1,0,1.1,2**32,NaN])assert.throws(()=>hubSource('include',pid,false));
});
test('speaker fan-in offers every compatible authenticated peer source',()=>{
  const port=direction=>({direction,profile:'capyio.audio.frames/1',formats:['pcm-s16le-48000-stereo']});
  const cap=(id,direction)=>({id,inventorySource:'authenticated_peer_catalog',ports:[port(direction)]});
  const a=cap('a','source'),b=cap('b','source'),c=cap('c','sink');
  const processTree={...a,ports:[{...port('source'),id:'d41251b3-63ed-4e83-807e-4c4ab9b20d35'}]};
  const all=[a,b,c,processTree,{...a,simulated:true},{...a,availability:'offline'}];
  assert.deepEqual(audioTargets(all,'listen'),[a,b]);
  assert.deepEqual(audioTargets(all,'microphone'),[c]);
});

test('inspector controls target the exact route and a late meter poll cannot undo mute', async () => {
  const component = readFileSync(new URL('../apps/desktop/src/components/AudioMixer.vue', import.meta.url), 'utf8');
  const script = stripTypeScriptTypes(component.slice(component.indexOf('const rows ='), component.indexOf('onMounted(()')));
  const row = (routeId, peerNodeId) => ({ routeId, peerNodeId, gain: 1, muted: false, peak: 0.5, rms: 0.3 });
  let state = [row('system', 'laptop'), row('mic', 'laptop'), row('third', 'tablet')];
  let pending;
  const calls = [];
  const api = {
    getMixer: async () => state,
    setMix: async (id, gain, muted) => {
      calls.push([id, gain, muted]);
      state = state.map(r => r.routeId === id ? { ...r, gain, muted, peak: 0, rms: 0 } : r);
    },
  };
  const panel = new Function('props', 'ref', 'computed', 'document',
    script + '\nreturn {refresh, change, visible};')(
    { api, peer: 'laptop' }, value => ({ value }), getter => ({ get value() { return getter(); } }), { hidden: false });
  await panel.refresh();
  assert.deepEqual(panel.visible.value.map(r => r.routeId), ['system', 'mic']);
  const stale = state;
  api.getMixer = () => new Promise(resolve => { pending = resolve; });
  const delayed = panel.refresh();
  api.getMixer = async () => state;
  await panel.change(panel.visible.value[1], 0.4, true);
  pending(stale);
  await delayed;
  assert.deepEqual(calls, [['mic', 0.4, true]]);
  assert.deepEqual(panel.visible.value[0], stale[0]);
  assert.deepEqual(panel.visible.value[1], { ...stale[1], gain: 0.4, muted: true, peak: 0, rms: 0 });
});
