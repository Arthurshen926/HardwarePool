<script setup lang="ts">
import { computed, ref, watch } from 'vue';
import TouchpadPreferences from './TouchpadPreferences.vue';
import DisplayReceiverPanel from './DisplayReceiverPanel.vue';
import PeerAudioControls from './PeerAudioControls.vue';
import GamepadInspector from './GamepadInspector.vue';
import CameraControls from './CameraControls.vue';
import EdgeControls from './EdgeControls.vue';
import type { CapyIOApi } from '../lib/types';
import ResourceIcon from './ResourceIcon.vue';
import { transportLabel } from '../lib/spatial-desk';
import type { MeshDevice } from '../lib/spatial-desk';
import type { UiCapability, UiRoute } from '../lib/types';
import { operationStatus, takeOver } from '../lib/workstation';
import type { RouteOption, WorkstationApi } from '../lib/workstation';

const props = defineProps<{ device: MeshDevice; local: boolean; options: RouteOption[]; api: WorkstationApi; displayApi?:CapyIOApi; meshBusy: boolean; routes:UiRoute[]; placement?: 'left'|'right'|'top'|'bottom' }>();
const emit = defineEmits<{
  trust: [nodeId: string, trusted: boolean];
  connection: [nodeId: string, online: boolean];
  inspect: [capability: UiCapability];
  place: [side: 'left'|'right'|'top'|'bottom'];
  display: [];
  refresh: [];
}>();
const cards = [
  {kind:'edge', title:'穿屏键鼠与剪贴板',icon:'touchpad', classes:['keyboard','pointer']},
  {kind:'display',title:'扩展屏幕',icon:'display',classes:['display']},
  {kind:'speaker',title:'扬声器共享',icon:'speaker',classes:['speaker']},
  {kind:'microphone',title:'麦克风共享',icon:'microphone',classes:['microphone']},
  {kind:'camera',title:'摄像头共享',icon:'camera',classes:['camera']},
  {kind:'touchpad',title:'精确触控板',icon:'touchpad',classes:['touchpad']},
  {kind:'gamepad',title:'手柄与体感',icon:'gamepad',classes:['gamepad']},
] as const;
function capability(kind:string){return props.device.capabilities.find(c=>c.capabilityClass.toLowerCase()===kind && !c.simulated && c.availability!=='offline');}
function routesFor(classes:readonly string[]){
  return (props.routes ?? []).filter(r=>[r.source,r.sink].some(p=>p.nodeId===props.device.id && classes.includes(p.capabilityClass.toLowerCase())));
}
function running(classes:readonly string[]){
  return routesFor(classes).find(r=>['draft','prepared','starting','active','stopping'].includes(r.state) && !['denied','revoked'].includes(r.authorization));
}
function routeError(classes:readonly string[]){
  const latest=running(classes) ?? routesFor(classes).at(-1);
  return latest?.error || (latest?.authorization==='denied'?'对端已拒绝本次请求':'');
}
const cameraRoute=computed(()=>running(['camera']));
const cameraError=ref(''),touchpadError=ref(''),previewError=ref('');
const cameraPreview=ref<import('../lib/types').CameraPreview|null>(null);
watch(()=>props.device.online && cameraRoute.value?.active && cameraRoute.value.authorization==='authorized' && cameraRoute.value.id, (route,_,cleanup)=>{
  cameraPreview.value=null;previewError.value='';
  if(!route || !props.displayApi?.getCameraPreview)return;
  let live=true, timer:ReturnType<typeof setTimeout>;
  cleanup(()=>{live=false;clearTimeout(timer);});
  async function poll(){
    if(!document.hidden){
      try{const frame=await props.displayApi!.getCameraPreview!(route as string);if(live){cameraPreview.value=frame;previewError.value='';}}
      catch(e){if(live)previewError.value=String(e);}
    }
    if(live)timer=setTimeout(poll,200);
  }
  void poll();
},{immediate:true});
const switching=ref<string[]>([]);
async function toggle(kind:'touchpad'|'camera'){
  const target=props.device.id;
  const error=kind==='camera'?cameraError:touchpadError;
  if(switching.value.includes(kind))return;
  error.value='';switching.value.push(kind);
  try {
    const route=running([kind]);
    const cap = route ? (route.source.nodeId === target ? route.sourceCapabilityId : route.sinkCapabilityId) : capability(kind)?.id;
    if(!cap || !props.displayApi)throw Error('此设备尚未发布该资源');
    await props.displayApi.setRemoteCapabilityUse(props.device.id,cap,!route);
    emit('refresh');
  } catch(e){if(target===props.device.id)error.value=String(e);}
  finally{switching.value=switching.value.filter(k=>k!==kind);}
}
function badge(classes:readonly string[]){
  const route=running(classes);
  if(route)return ({active:'使用中',stopping:'正在停止',draft:'等待授权',prepared:'已准备',starting:'正在启动'} as Record<string,string>)[route.state];
  return props.device.online ? classes.some(c=>capability(c))?'就绪':'未发布' : '离线';
}
const pending = ref('');
const status = ref('');
watch(() => props.device.id, () => { status.value = ''; cameraError.value=''; touchpadError.value=''; });
function toggleTrust(event: Event) {
  const input = event.target as HTMLInputElement;
  const next = input.checked;
  input.checked = !!props.device.trusted;
  emit('trust', props.device.id, next);
}
function candidates(cap: UiCapability) {
  return props.options.filter(o => [o.intent.source, o.intent.sink].some(p => p.node_id === cap.nodeId && p.capability_id === cap.id));
}
async function preempt(option: RouteOption) {
  if (pending.value) return;
  const id = props.device.id;
  pending.value = option.label;
  status.value = '';
  try {
    const result = await takeOver(props.api, option.intent, null, crypto.randomUUID());
    if (id === props.device.id) status.value = operationStatus(result.outcome).label;
  } catch (error) {
    if (id === props.device.id) status.value = String(error);
  } finally { pending.value = ''; }
}
</script>

<template>
  <aside class="inspector" aria-label="设备控制">
    <header>
      <span class="inspector-icon"><ResourceIcon :kind="device.platform?.toLowerCase() === 'android' ? 'device' : 'display'" /></span>
      <div><h2>{{ device.name }}</h2>
        <p>{{ local ? '本机' : device.online ? transportLabel(device.transport) : '已配对 · 离线' }}<span v-if="device.platform"> · {{ device.platform }}</span></p>
      </div>
    </header>
    <div v-if="!local" class="inspector-actions">
      <label v-if="device.trusted !== undefined" class="checkbox-row">
        <input type="checkbox" :checked="device.trusted" :disabled="meshBusy" @change="toggleTrust"> 个人设备
      </label>
      <button type="button" class="ghost-button" :disabled="meshBusy" @click="emit('connection', device.id, device.online)">{{ device.online ? '断开' : '连接' }}</button>
    </div>
    <section v-for="card in (local ? [] : cards)" :key="device.id + card.kind" class="capability-card" :data-capability="card.kind">
      <header><h3><ResourceIcon :kind="card.icon"/> {{card.title}}</h3><small class="badge">{{badge(card.classes)}}</small></header>
      <template v-if="card.kind==='edge'">
        <small>平板位置 · {{({right:'右侧',left:'左侧',top:'上方',bottom:'下方'})[placement ?? 'right']}}</small>
        <EdgeControls :api="api" :device="device" :placement="placement ?? 'right'" :layout-busy="meshBusy" @place="emit('place', $event)"/>
      </template>
      <DisplayReceiverPanel v-else-if="card.kind==='display' && displayApi" :api="displayApi" :peer-id="device.id" :online="device.online" compact/>
      <PeerAudioControls v-else-if="(card.kind==='speaker' || card.kind==='microphone') && displayApi" :api="displayApi"
        :peer="device.id" :kind="card.kind" :cap="capability(card.kind)" :route="running(card.classes)" :online="device.online"
        :rtt="device.transport?.rttMicros" @refresh="emit('refresh')"/>
      <template v-else-if="card.kind==='camera'">
        <button type="button" class="primary-button" :disabled="switching.includes('camera') || !device.online || (!cameraRoute && !capability('camera'))" @click="toggle('camera')">{{cameraRoute?'断开摄像头':'使用平板摄像头'}}</button>
        <img v-if="cameraPreview?.active && cameraPreview.dataUrl" :src="cameraPreview.dataUrl" :width="cameraPreview.width" :height="cameraPreview.height" alt="平板摄像头实时预览">
        <CameraControls v-if="cameraRoute?.active && displayApi?.controlCamera" :api="displayApi" :route="cameraRoute.id"/>
        <p v-if="cameraError || previewError" role="alert">{{cameraError || previewError}}</p>
      </template>
      <template v-else-if="card.kind==='touchpad'">
        <button type="button" class="primary-button" :disabled="switching.includes('touchpad') || !device.online || !capability('touchpad') && !running(['touchpad'])" @click="toggle('touchpad')">{{running(['touchpad'])?'断开触控板':'开启触控板'}}</button>
        <TouchpadPreferences v-if="device.online && displayApi" :api="displayApi" :peer="device.id"/>
        <p v-if="touchpadError" role="alert">{{touchpadError}}</p>
      </template>
      <GamepadInspector v-else-if="card.kind==='gamepad' && device.online && displayApi" :api="displayApi" :peer="device.id"/>
      <p v-if="routeError(card.classes)" role="alert">{{routeError(card.classes)}}</p>
    </section>
    <details v-if="device.capabilities.length"><summary>资源详情</summary>
      <div v-for="cap in device.capabilities" :key="cap.id" class="inspector-resource">
        <button type="button" @click="emit('inspect',cap)">{{cap.displayName}}</button>
        <template v-if="cap.availability==='busy' && device.trusted && device.online">
          <button v-for="choice in candidates(cap)" :key="choice.label" :disabled="!!pending" @click="preempt(choice)">接管</button>
        </template>
      </div>
    </details>
    <p v-if="status" role="status">{{ status }}</p>
  </aside>
</template>

<style scoped>
.inspector { padding: 17px; background: #fcfdfb; border: 1px solid var(--line); border-radius: 21px; min-width: 0; }
.inspector header, .inspector-actions, .inspector-resource, .inspector-group h3 { display: flex; gap: 7px; align-items: center; }
.inspector header { align-items: flex-start; gap: 10px; overflow-wrap: anywhere; }
.inspector-icon { display: grid; place-items: center; min-width: 42px; height: 42px; border-radius: 10px; color: #1b664a; background: #ddf0e5; }
.inspector h2 { margin: 0; font-size: 17px; }
.inspector h3 { font-size: 14px; margin: 0 0 4px; }
.inspector h3 svg { width: 16px; height: 16px; color: #2b7659; }
.inspector p, .inspector small { color: var(--muted); margin: 3px 0; font-size: 13px; overflow-wrap: anywhere; }
.inspector-actions { justify-content: space-between; flex-wrap: wrap; margin-top: 10px; }
.inspector-group { border-top: 1px solid var(--line); margin-top: 10px; padding-top: 10px; }
.inspector-resource { flex-wrap: wrap; }
.inspector button { max-width: 100%; min-height: 36px; overflow-wrap: anywhere; font-size: 13px; padding: 5px 8px; }
@media (max-width: 560px) { .inspector button { min-height: 44px; } }
.capability-card { margin-block:12px; padding:14px; border:1px solid var(--line); border-radius:12px; background:white; display:flex; flex-wrap:wrap; gap:9px; align-items:center; }
.capability-card > header { width:100%; align-items:center; justify-content:space-between; }
.capability-card h3 {display:flex;align-items:center;gap:6px;margin:0;}
.capability-card h3 svg {width:18px;height:18px;color:#286a50;}
.capability-card .badge {background:#edf4ef;padding:3px 8px;border-radius:12px;}
.capability-card :deep([role=alert]) {color:#953721;overflow-wrap:anywhere;flex-basis:100%;}
.capability-card :deep(.info-panel) {margin:0; padding:0; border:0; background:transparent;display:flex;flex-wrap:wrap;align-items:center;gap:8px;}
.capability-card img {max-width:100%;height:auto;border-radius:6px;}
.capability-card :deep(label) {display:inline-flex;align-items:center;gap:5px;}
.capability-card :deep(meter) {width:6em;}
</style>
