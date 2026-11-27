<script setup lang="ts">
import { onUnmounted, ref, watch } from 'vue';
import type { CapyIOApi } from '../lib/types';
import { decodeTouchpad, encodeTouchpad, type TouchpadPreferences } from '../lib/edge-kvm';
const props=defineProps<{api:CapyIOApi;peer?:string}>();
const draft=ref<TouchpadPreferences|null>(null);
const revision=ref(0);
const busy=ref(false);
const message=ref('');
let version=0;
onUnmounted(()=>{version++;});
async function read() {
  const gen=++version;
  const peer=props.peer;
  try {
    const state=await props.api.getTouchpadPreferences?.(peer);
    if(gen!==version)return;
    draft.value=state ? decodeTouchpad(state.options) : null;
    revision.value=state?.revision ?? 0;
    message.value=state?.error ?? '';
  } catch(e){if(gen===version)message.value=String(e);}
}
watch(()=>props.peer,()=>{busy.value=false;draft.value=null;message.value='';void read();},{immediate:true});
async function save(){
  if(!draft.value || !props.api.setTouchpadPreferences)return;
  const peer=props.peer, gen=version;
  busy.value=true;
  try{
    await props.api.setTouchpadPreferences(peer,revision.value,encodeTouchpad(draft.value));
    if (!peer) { await read(); return; }
    message.value='等待设备应用设置';
    for(let attempt=0;attempt<65 && gen===version;attempt++) {
      const state=await props.api.getTouchpadPreferences?.(peer);
      if(gen!==version)return;
      if(!state)throw new Error('设备已断开');
      if(!state.pending){
        revision.value=state.revision;
        draft.value=decodeTouchpad(state.options);
        message.value=state.error || '设备已应用设置';
        return;
      }
      await new Promise(resolve=>setTimeout(resolve,250));
    }
    if(gen===version)message.value='等待设备确认超时';
  } catch(e){if(gen===version)message.value=String(e);}
  finally{busy.value=false;}
}
</script>
<template>
  <details :open="!!peer" @toggle="($event.currentTarget as HTMLDetailsElement).open && read()">
    <summary>触控板手势设置</summary>
    <fieldset v-if="draft" :disabled="busy">
      <label>指针灵敏度 {{ draft.sensitivity }}% <input v-model.number="draft.sensitivity" type="range" min="25" max="300" step="5"></label>
      <label><input v-model="draft.acceleration" type="checkbox"> 加速曲线</label>
      <label><input v-model="draft.naturalScrolling" type="checkbox"> 自然滚动</label>
      <label><input v-model="draft.tap" type="checkbox"> 单指轻点</label>
      <label><input v-model="draft.rightClick" type="checkbox"> 双指轻点右键</label>
      <button type="button" @click="save">应用设置</button>
    </fieldset>
    <small v-else>等待设备报告触控板设置</small>
    <small v-if="message" role="status">{{ message }}</small>
  </details>
</template>
<style scoped>
fieldset{border:0;margin:6px 0;padding:0;display:grid;gap:7px}label{display:flex;align-items:center;gap:6px;flex-wrap:wrap}summary{cursor:pointer}
</style>
