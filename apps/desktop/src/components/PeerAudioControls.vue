<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import type { AudioCodingMode, CapyIOApi, UiCapability, UiRoute, VirtualAudioChange, VirtualAudioStatus } from '../lib/types';
const props=defineProps<{api:CapyIOApi; peer:string; kind:'speaker'|'microphone'; cap?:UiCapability; route?:UiRoute; online:boolean; rtt?:number|null}>();
const emit=defineEmits<{refresh:[]}>();
const speaker=computed(()=>props.kind==='speaker');
const useDefault=ref(false), busy=ref(false), error=ref(''), readError=ref('');
const status=ref<VirtualAudioStatus|null>(null);
let readRevision = 0;
watch(()=>props.online && props.route?.id, (id,previous,cleanup)=>{
  if (previous) useDefault.value=false;
  ++readRevision;
  status.value=null; readError.value='';
  if (!id || !props.api.virtualAudioStatus) return;
  let live=true, timer:ReturnType<typeof setTimeout>;
  cleanup(()=>{live=false;clearTimeout(timer);});
  async function poll() {
    const revision = readRevision;
    if (!busy.value) {
      try {
        const next = await props.api.virtualAudioStatus!(id as string);
        if (live && revision === readRevision) { status.value=next; readError.value=''; }
      } catch(e) { if(live && revision === readRevision) readError.value=String(e); }
    }
    if(live)timer=setTimeout(poll,300);
  }
  void poll();
},{immediate:true});
async function run(work:()=>Promise<unknown>) {
  if(busy.value)return;
  busy.value=true;error.value='';
  try{await work();emit('refresh');}catch(e){error.value=String(e);}finally{busy.value=false;}
}
function toggle(){
  void run(async()=>{
    if(props.route) {
      if(!props.api.stopHubAudio)throw Error('音频停止接口不可用');
      await props.api.stopHubAudio(props.route.id);
    } else if(speaker.value){
      if(!props.api.startHubAudio || !props.cap) throw Error('平板扬声器尚未发布');
      await props.api.startHubAudio(props.peer,props.cap.id,{mode:'virtual',default_output:useDefault.value});
    } else if (useDefault.value) {
      if (!props.api.startHubAudio || !props.cap) throw Error('平板麦克风尚未发布');
      await props.api.startHubAudio(props.peer, props.cap.id, {mode:'virtual_input', default_input:true});
    } else await props.api.startAudioUse(props.peer,'microphone');
  });
}
function setToggle(event: Event, setting: 'listen' | 'defaultInput' | 'defaultOutput') {
  const input = event.target as HTMLInputElement;
  const requested = input.checked;
  input.checked = status.value?.[setting] ?? (setting !== 'listen' && useDefault.value);
  change({[setting]: requested});
}
function change(value:VirtualAudioChange){
  const requestedDefault = value.defaultOutput ?? value.defaultInput;
  if (!props.route && requestedDefault !== undefined) {
    useDefault.value = requestedDefault;
    return;
  }
  void run(async()=>{
    if(!props.route || !props.api.changeVirtualAudio) throw Error('音频路由尚未就绪');
    const id = props.route.id;
    ++readRevision;
    await props.api.changeVirtualAudio(id,value);
    if (props.api.virtualAudioStatus) {
      const next = await props.api.virtualAudioStatus(id);
      if (props.route?.id === id) status.value = next;
    }
  });
}
</script>
<template>
  <button type="button" class="primary-button" :disabled="busy || !online || (!route && !cap)" @click="toggle">
    {{speaker?(route?'断开扬声器':'使用平板扬声器'):(route?'断开麦克风':'使用平板麦克风')}}
  </button>
  <label v-if="speaker"><input type="checkbox" :checked="status?.defaultOutput ?? useDefault" :disabled="busy || !online || (!!route && !status)"
    @change="setToggle($event, 'defaultOutput')"> Windows 默认输出</label>
  <template v-else>
    <label><input type="checkbox" :checked="status?.defaultInput ?? useDefault" :disabled="busy || !online || (!!route && !status)"
      @change="setToggle($event, 'defaultInput')"> Windows 默认输入</label>
    <label><input type="checkbox" :checked="status?.listen ?? false" :disabled="busy || !status"
      @change="setToggle($event, 'listen')"> 监听麦克风</label>
  </template>
  <small v-if="route">{{status?.quality ?? '等待音频数据'}}<template v-if="rtt != null"> · RTT {{(rtt/1000).toFixed(1)}} ms</template></small>
  <template v-if="speaker">
    <label>编码模式
      <select :value="status?.codingMode ?? 'auto'" :disabled="busy || !status"
        @change="change({codingMode: ($event.target as HTMLSelectElement).value as AudioCodingMode})">
        <option value="auto">自动稳流 (Tailscale 用 Opus · 局域网 PCM)</option>
        <option value="opus">Hi-Fi Opus 256k + FEC (抗卡顿)</option>
        <option value="pcm">强制无损 PCM (1,536 kbps)</option>
      </select>
    </label>
    <label>音量 <input aria-label="扬声器音量" type="range" min="0" max="200" :disabled="busy || !status"
      :value="Math.round((status?.gain ?? 1)*100)" @change="change({gain:Number(($event.target as HTMLInputElement).value)/100})"></label>
    <button type="button" :aria-pressed="status?.muted ?? false" :disabled="busy || !status" @click="change({muted:!status?.muted})">静音</button>
  </template>
  <template v-else>
    <label>RMS <meter min="0" max="1" :value="status?.rms ?? 0"/></label>
    <label>峰值 <meter min="0" max="1" :value="status?.peak ?? 0"/></label>
  </template>
  <p v-if="error || readError || status?.error" role="alert">{{error || readError || status?.error}}</p>
</template>
