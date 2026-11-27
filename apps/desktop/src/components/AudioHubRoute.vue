<script setup lang="ts">
import {computed,ref,watch} from 'vue';
import type {CapyIOApi,UiCapability,UiRoute} from '../lib/types';
import {audioTargets,hubSource,type AudioHubMode} from '../lib/audio-mixer';
const props=defineProps<{api:CapyIOApi;peer:string;caps:UiCapability[];routes:UiRoute[]}>();
const mode=ref<AudioHubMode>('virtual');
const useDefault=ref(false);
const pid=ref(0);
const processes=ref<{pid:number;name:string}[]>([]);
const cap=ref('');
const error=ref('');
const busy=ref(false);
const targets=computed(()=>audioTargets(props.caps,mode.value));
const bound=computed(()=>props.routes.filter(r=>r.profile==='capyio.audio.frames/1' && [r.source.nodeId,r.sink.nodeId].includes(props.peer) && ['draft','prepared','starting','active'].includes(r.state)));
watch(targets,list=>{if(!list.some(c=>c.id===cap.value))cap.value=list[0]?.id??'';},{immediate:true});
async function refresh(){try{processes.value=await props.api.audioProcesses?.()??[];if(!processes.value.some(p=>p.pid===pid.value))pid.value=processes.value[0]?.pid??0;}catch(e){error.value=String(e);}}
watch(mode, m=>{if(m==='include'||m==='exclude')void refresh();});
async function submit(stop?:string){
  if(busy.value)return;
  busy.value=true;
  try{
    if(stop)await props.api.stopHubAudio?.(stop);
    else await props.api.startHubAudio?.(props.peer,cap.value,hubSource(mode.value,pid.value,useDefault.value));
    error.value='';
  }catch(e){error.value=String(e);}finally{busy.value=false;}
}
</script>
<template><form class="route-form" @submit.prevent="submit()">
  <label>音源 <select v-model="mode">
    <option value="virtual">CapyIO Speaker</option><option value="microphone">本机麦克风</option>
    <option value="include">指定应用及子进程</option><option value="exclude">排除应用及子进程</option><option value="listen">接收到本机扬声器</option>
  </select></label>
  <label v-if="mode==='virtual'"><input type="checkbox" v-model="useDefault"> 路由期间设为默认输出，停止后恢复启动前的设备</label>
  <template v-if="mode==='include'||mode==='exclude'"><label>活动音频进程 <select v-model="pid">
    <option v-for="p in processes" :key="p.pid" :value="p.pid">{{p.name}} · {{p.pid}}</option></select></label><button type="button" @click="refresh">刷新进程</button></template>
  <label>对端端口 <select v-model="cap"><option v-for="c in targets" :key="c.id" :value="c.id">{{c.displayName}}</option></select></label>
  <button class="primary-button" :disabled="busy||!cap||((mode==='include'||mode==='exclude')&&!pid)">开始音频</button>
  <button v-for="r in bound" type="button" :key="r.id" class="ghost-button" :disabled="busy" @click="submit(r.id)">停止 {{r.source.capabilityName}} → {{r.sink.capabilityName}}</button>
  <p v-if="error" role="alert">{{error}}</p>
</form></template>
<style scoped>.route-form{display:grid;gap:.5rem}.route-form select{max-width:100%}</style>
