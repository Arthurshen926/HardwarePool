<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue';
import type { AudioUseDirection, CapyIOApi, UiAudioUse } from '../lib/types';
import { audioCheckSummary, currentAudioCheck } from '../lib/audio-self-check';
const props=defineProps<{api:CapyIOApi;direction:AudioUseDirection;use?:UiAudioUse}>();
const requestId=ref('');const pending=ref(false);const error=ref('');const confirmation=ref('');
let timeout:ReturnType<typeof setTimeout>|undefined;let generation=0;let disposed=false;
const eligible=computed(()=>!!props.use?.routeId && ['starting','active'].includes(props.use.status));
const result=computed(()=>eligible.value?currentAudioCheck(props.use?.routeId,requestId.value,props.use?.selfCheck):undefined);
const checking=computed(()=>eligible.value && (pending.value || !!result.value && result.value.action<=3));
watch(()=>props.use?.routeId,()=>{generation++;requestId.value='';pending.value=false;error.value='';confirmation.value='';if(timeout)clearTimeout(timeout);});
watch(eligible,ready=>{if(!ready){generation++;requestId.value='';pending.value=false;error.value='';confirmation.value='';if(timeout)clearTimeout(timeout);}});
watch(()=>result.value?.action,action=>{if(action && action>=4){pending.value=false;if(timeout)clearTimeout(timeout);}});
async function start(){
  if(!eligible.value||checking.value)return;
  const current=++generation;const route=props.use!.routeId!;
  requestId.value=crypto.randomUUID();pending.value=true;error.value='';confirmation.value='';
  timeout=setTimeout(()=>{if(current===generation&&!disposed){pending.value=false;error.value='未收到本次自检的最终结果，请检查两端版本和连接。不能据此认定音频已通过。';}},12000);
  try{await props.api.audioSelfCheck(route,requestId.value,false);}
  catch(e){if(current===generation&&!disposed){error.value=String(e);pending.value=false;if(timeout)clearTimeout(timeout);}}
}
async function cancel(){
  const id=result.value?.requestId||requestId.value;const route=props.use?.routeId;
  if(!id||!route)return;
  try{await props.api.audioSelfCheck(route,id,true);}
  catch(e){if(!disposed)error.value=String(e);}
}
onUnmounted(()=>{disposed=true;generation++;if(timeout)clearTimeout(timeout);});
</script>
<template>
  <section class="audio-self-check" :aria-label="direction==='speaker'?'扬声器短音自检':'麦克风到 Windows 自检'">
    <h4>{{ direction==='speaker'?'扬声器短音自检':'麦克风到 Windows 分阶段检查' }}</h4>
    <p>{{ direction==='speaker'?'向当前 Android 扬声器播放三次低幅度短音，约 3 秒自动结束。请先调低设备音量；测试音本身不是底噪。':'通过 Windows 内置检查消费者读取约 5 秒虚拟输入，只统计样本与声音信号，不保存录音。请对 Android 麦克风说话。' }}</p>
    <p v-if="!eligible">请先在上方开始并授权此路音频。自检不会自动启动音频或切换设备。</p>
    <div class="self-check-actions"><button type="button" class="ghost-button" :disabled="!eligible||checking" @click="start">{{ direction==='speaker'?'播放短测试音':'检查麦克风到 Windows' }}</button><button v-if="checking" type="button" class="ghost-button" @click="cancel">立即停止自检</button></div>
    <p role="status">{{ error || (pending&&!result?'正在申请 Windows 自检…':audioCheckSummary(direction,result)) }}</p>
    <ol v-if="direction==='microphone' && result && result.action>=4 && eligible">
      <li>Android 采集：{{ result.captureSeen?'已收到本通路的新鲜采集摘要（静音也可能有摘要）':'本次未观察到新鲜摘要，请检查权限、共享和连接' }}</li>
      <li>Windows 媒体接收：{{ result.windowsReceived?'捕获环样本计数已增长':'未观察到计数增长，请检查媒体连接及服务' }}</li>
      <li>Windows 虚拟输入：{{ result.consumerReceived?'检查消费者已读到样本':'未确认样本交付，请检查组件或设备独占' }}</li>
      <li>声音信号：{{ result.signalDetected?'检测到非静音信号':'未检测到明显声音，不能判定录音内容正常' }}</li>
      <li>实际录音／会议应用：尚未验证。选择 CapyIO 输入后，检查该应用自己的电平或录音结果。</li>
    </ol>
    <div v-if="direction==='speaker'&&result?.action===4&&eligible" class="self-check-actions"><button type="button" class="ghost-button" @click="confirmation='你已确认听到测试音；这不代表其他应用已选对播放设备。'">听到了</button><button type="button" class="ghost-button" @click="confirmation='尚未确认出声。请检查 Android 音量／静音及当前媒体状态；发送完成不等于扬声器已播放。'">没听到</button></div>
    <p v-if="confirmation" role="status">{{ confirmation }}</p>
    <small>只检查当前这一路；结束自检不会停止原音频通路。停止音频、断开连接或授权结束会取消自检。需要两端均支持新版自检。</small>
  </section>
</template>
<style scoped>
.audio-self-check{border-top:1px solid var(--border-color,#d5dce3);margin-top:1rem;padding-top:.5rem;overflow-wrap:anywhere}.self-check-actions{display:flex;gap:.5rem;flex-wrap:wrap}.audio-self-check button{white-space:normal;max-width:100%}.audio-self-check li{margin-block:.35rem}
</style>
