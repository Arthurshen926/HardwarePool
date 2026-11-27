import {test} from 'node:test';
import assert from 'node:assert/strict';
import {audioCheckSummary,currentAudioCheck} from '../apps/desktop/src/lib/audio-self-check.ts';
import {readFileSync} from 'node:fs';
import {stripTypeScriptTypes} from 'node:module';
const completed={routeId:'r',requestId:'a',action:4,captureSeen:true,windowsReceived:true,consumerReceived:true,signalDetected:false,detail:''};
test('self-check distinguishes silence, delivery, signal and external application verification',()=>{
 assert.match(audioCheckSummary('microphone',completed),/未检测到明显声音/);
 assert.match(audioCheckSummary('microphone',{...completed,signalDetected:true}),/仍需选择该输入/);
 for(const field of ['captureSeen','windowsReceived','consumerReceived']) assert.match(audioCheckSummary('microphone',{...completed,[field]:false}),/尚未验证完整/);
 assert.match(audioCheckSummary('speaker',completed),/需要你确认/);
 assert.match(audioCheckSummary('microphone',{...completed,action:6}),/取消/);
 assert.equal(audioCheckSummary('microphone',{...completed,action:5,detail:'设备被独占'}),'设备被独占');
});
test('new Route and new request never adopt an old self-check result',()=>{
 assert.equal(currentAudioCheck('r','b',completed),undefined);
 assert.equal(currentAudioCheck('new','a',completed),undefined);
 assert.equal(currentAudioCheck(undefined,'',completed),undefined);
 assert.equal(currentAudioCheck('r','a',completed),completed);
 assert.equal(currentAudioCheck('r','',completed),completed);
});

function component(api) {
 const raw=readFileSync(new URL('../apps/desktop/src/components/AudioSelfCheck.vue',import.meta.url),'utf8');
 const script=stripTypeScriptTypes(raw.split('<script setup lang="ts">')[1].split('</script>')[0].replace(/^import .*;\r?\n/gm,''));
 const watches=[];const unmounts=[];let expires;
 const props={api,direction:'microphone',use:{routeId:'r',status:'active'}};
 const model=new Function('computed','ref','watch','onUnmounted','defineProps','currentAudioCheck','setTimeout','clearTimeout',script+'\nreturn {start,cancel,pending,error,requestId};')(
  fn=>({get value(){return fn();}}),value=>({value}),(_source,cb)=>watches.push(cb),cb=>unmounts.push(cb),()=>props,currentAudioCheck,cb=>{expires=cb;return 1;},()=>{});
 return {...model,props,expire:()=>expires(),changeRoute:()=>watches[0](),unmount:()=>unmounts.forEach(cb=>cb())};
}
test('check actions stay on the selected Route and cancel does not stop ordinary audio',async()=>{
 const calls=[];const page=component({audioSelfCheck:async(...args)=>calls.push(args)});
 await page.start();await page.start();assert.equal(calls.length,1);
 await page.cancel();assert.deepEqual(calls[1],['r',calls[0][1],true]);
 page.expire();assert.match(page.error.value,/不能据此认定音频已通过/);
});
test('route replacement and unmount discard late self-check errors',async()=>{
 let reject;const page=component({audioSelfCheck:()=>new Promise((_,r)=>{reject=r;})});
 const started=page.start();page.props.use.routeId='new';page.changeRoute();reject(Error('old'));await started;
 assert.equal(page.error.value,'');assert.equal(page.pending.value,false);
 let rejectAgain;const gone=component({audioSelfCheck:()=>new Promise((_,r)=>{rejectAgain=r;})});
 const pending=gone.start();gone.unmount();rejectAgain(Error('old'));await pending;assert.equal(gone.error.value,'');
});
