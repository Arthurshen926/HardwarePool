import {test} from 'node:test';
import assert from 'node:assert/strict';
import {readFileSync} from 'node:fs';
import {stripTypeScriptTypes} from 'node:module';
import {AudioTargetPreferences,chooseAudioTarget,microphoneLevelPercent} from '../apps/desktop/src/lib/audio-experience.ts';
import {hasIntegratedRemoteDataBinding} from '../apps/desktop/src/lib/remote-resource-support.ts';
import { windowsAudioPeers,windowsAudioUses } from '../apps/desktop/src/lib/windows-audio-experience.ts';
const pc='00000000-0000-4000-8000-000000000001',tablet='00000000-0000-4000-8000-000000000002';
test('remember each direction across instances without starting hardware; storage failure is explicit',async()=>{
 const values=new Map(); globalThis.window={localStorage:{getItem:k=>values.get(k)||null,setItem:(k,v)=>values.set(k,v)}};
 const a=new AudioTargetPreferences(); await a.rememberAudioTarget('microphone',pc);await a.rememberAudioTarget('speaker',tablet);
 const b=new AudioTargetPreferences();assert.equal(await b.getAudioTarget('microphone'),pc);assert.equal(await b.getAudioTarget('speaker'),tablet);
 window.localStorage.setItem=()=>{throw Error('unavailable');};await assert.rejects(()=>b.rememberAudioTarget('microphone',tablet),/无法保存/);
 await assert.rejects(()=>b.rememberAudioTarget('microphone','invalid'),/无效/);
});
test('unavailable remembered or explicitly requested targets never fall through to another device',()=>{
 assert.equal(chooseAudioTarget([tablet],'',undefined,pc),'');
 assert.equal(chooseAudioTarget([tablet],'',pc,tablet),'');
 assert.equal(chooseAudioTarget([tablet],'',undefined,null),tablet);
 assert.equal(chooseAudioTarget([pc,tablet],tablet,undefined,pc),tablet);
 assert.equal(chooseAudioTarget([pc,tablet],'',undefined,pc),pc);
});
test('fresh silence differs from absent, expired, invalid and stopped capture readings',()=>{
 const u={status:'active',microphoneLevel:{peakPermille:0,sampledAtMs:100,source:'android_capture'}};
 assert.equal(microphoneLevelPercent(u,100),0);u.microphoneLevel.peakPermille=1;assert.equal(microphoneLevelPercent(u,100),0.1);u.microphoneLevel.peakPermille=1000;assert.equal(microphoneLevelPercent(u,200),100);
 assert.equal(microphoneLevelPercent(u,2101),null);assert.equal(microphoneLevelPercent(u,99),null);
 u.status='failed';assert.equal(microphoneLevelPercent(u,200),null);u.status='active';u.microphoneLevel.peakPermille=1001;assert.equal(microphoneLevelPercent(u,200),null);
 assert.equal(microphoneLevelPercent(undefined,200),null);
});
function snapshot(){return {nodes:[{id:tablet,displayName:'Tablet',local:false,online:true}],capabilities:['microphone','speaker'].map((d,i)=>({id:d,nodeId:tablet,capabilityClass:d,local:false,simulated:false,availability:'available',inventorySource:'authenticated_peer_catalog',ports:[{direction:i?'sink':'source',profile:'capyio.audio.frames/1'}]})),routes:[],audioLevels:[]};}
test('terminal failure survives cleanup and a newer stopped retry clears stale failure',()=>{
 const s=snapshot();
 const route={id:'failed',source:{nodeId:tablet},sink:{nodeId:pc},sourceCapabilityId:'microphone',profile:'capyio.audio.frames/1',state:'stopped',authorization:'authorized',metrics:{simulated:false},error:'请检查系统麦克风权限后重试'};
 s.routes=[route];
 assert.equal(windowsAudioUses(s)[0].status,'failed');
 assert.equal(windowsAudioUses(s)[0].error,route.error);
 s.routes.push({...route,id:'retry',error:null});
 assert.equal(windowsAudioUses(s).length,0);
 s.routes[1].state='starting';
 assert.equal(windowsAudioUses(s)[0].status,'starting');
 assert.equal(windowsAudioUses(s)[0].error,null);
});
test('Windows uses authenticated real resource directions and ignores simulated/offline peers',()=>{
 const s=snapshot();assert.deepEqual(windowsAudioPeers(s)[0].directions,['microphone','speaker']);s.capabilities[0].simulated=true;assert.deepEqual(windowsAudioPeers(s)[0].directions,['speaker']);s.nodes[0].online=false;assert.deepEqual(windowsAudioPeers(s),[]);
});

test('legacy non-simulated metric cannot let a demo speaker hide a real paired Route',()=>{
 const s=snapshot();s.capabilities.unshift({id:'legacy',nodeId:'demo',capabilityClass:'speaker',local:false,simulated:true,inventorySource:'runtime_catalog'});
 s.routes=[{id:'legacy-route',sink:{nodeId:'demo'},source:{nodeId:pc},sinkCapabilityId:'legacy',profile:'capyio.audio.frames/1',state:'draft',authorization:'pending',metrics:{simulated:false}},
 {id:'real-route',sink:{nodeId:tablet},source:{nodeId:pc},sinkCapabilityId:'speaker',profile:'capyio.audio.frames/1',state:'active',authorization:'authorized',metrics:{simulated:false}}];
 const use=windowsAudioUses(s).find(u=>u.direction==='speaker');assert.equal(use.routeId,'real-route');assert.equal(use.status,'active');
});
test('Windows duplex maps meter only to the matching microphone Route; pending and failed remain distinct',()=>{
 const s=snapshot();s.routes=['microphone','speaker'].map((d,i)=>({id:d,source:{nodeId:i?pc:tablet},sink:{nodeId:i?tablet:pc},sourceCapabilityId:i?null:d,sinkCapabilityId:i?d:null,profile:'capyio.audio.frames/1',state:'starting',authorization:'authorized',metrics:{simulated:false}}));
 s.audioLevels=[{routeId:'microphone',peakPermille:250,sampledAtMs:100}];const uses=windowsAudioUses(s);assert.equal(uses.length,2);assert.equal(uses[0].status,'starting');assert.equal(uses[0].microphoneLevel.peakPermille,250);assert.equal(uses[1].microphoneLevel,undefined);
 s.routes[0].state='draft';s.routes[0].authorization='pending';assert.equal(windowsAudioUses(s)[0].status,'awaiting_consent');
 s.routes[0].state='offline';assert.equal(windowsAudioUses(s)[0].status,'failed');assert.equal(windowsAudioUses(s)[0].microphoneLevel,undefined);
 s.routes[0].state='stopped';assert.equal(windowsAudioUses(s).some(u=>u.direction==='microphone'),false);
});

test('two peers publishing the same capability retain distinct Route owners', () => {
  const s = snapshot();
  s.capabilities.unshift({...s.capabilities[0],nodeId:'other'});
  s.routes.push({id:'r',source:{nodeId:tablet},sink:{nodeId:pc},sourceCapabilityId:'microphone',
    profile:'capyio.audio.frames/1',state:'active',authorization:'authorized',metrics:{simulated:false}});
  assert.equal(windowsAudioUses(s)[0].peerNodeId, tablet);
});
