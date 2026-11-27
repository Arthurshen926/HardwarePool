<script setup lang="ts">
import AudioMixer from "./AudioMixer.vue";
import { computed, onMounted, onUnmounted, ref, watch } from 'vue';
import type {AccessibilityKvmState, CapyIOApi, ScreenOrientationLock} from '../lib/types';
import ResourceIcon from './ResourceIcon.vue';
import { transportLabel } from '../lib/spatial-desk';
import type { MeshDevice } from '../lib/spatial-desk';
import type { AndroidDeskSurface } from '../lib/android-desk-surface';

const props=defineProps<{peers: MeshDevice[]; busy: boolean; error: string; api?:CapyIOApi}>();
const clipboard=ref<Record<string,boolean>>({});
const failure=ref('');
const kvmState = ref<AccessibilityKvmState>();
const orientationLock = ref<ScreenOrientationLock>('auto');
async function refreshOrientationLock() {
  if (!props.api?.getScreenOrientationLock) return;
  try { orientationLock.value = await props.api.getScreenOrientationLock(); }
  catch (error) { failure.value = String(error); }
}
async function changeOrientationLock(event: Event) {
  const select = event.target as HTMLSelectElement;
  const next = select.value as ScreenOrientationLock;
  const previous = orientationLock.value;
  try {
    await props.api?.setScreenOrientationLock?.(next);
    orientationLock.value = next;
    failure.value = '';
  } catch (error) {
    select.value = previous;
    failure.value = String(error);
  }
}
async function refreshKvm() {
  const api = props.api;
  if (document.hidden || !api) return;
  try {
    if (api.accessibilityKvmState) kvmState.value = await api.accessibilityKvmState();
    else if (api.accessibilityKvmEnabled) kvmState.value = await api.accessibilityKvmEnabled() ? 'ready' : 'disabled';
  } catch (error) { failure.value = String(error); }
}
async function openKvmSettings() {
  try { await props.api?.openAccessibilitySettings?.(); }
  catch (error) { failure.value = String(error); }
}
onMounted(() => {
  void refreshKvm();
  void refreshOrientationLock();
  window.addEventListener('focus', refreshKvm);
  window.addEventListener('capyio-kvm-state', refreshKvm);
  document.addEventListener('visibilitychange', refreshKvm);
});
onUnmounted(() => {
  window.removeEventListener('focus', refreshKvm);
  window.removeEventListener('capyio-kvm-state', refreshKvm);
  document.removeEventListener('visibilitychange', refreshKvm);
});
watch(()=>props.peers.map(p=>p.id).join(','),async()=>{
  const api=props.api;
  try { if(api?.getPeerClipboardEnabled)for(const p of props.peers)clipboard.value[p.id]=await api.getPeerClipboardEnabled(p.id); }
  catch(error){ failure.value=String(error); }
},{immediate:true});
async function sendClipboard(peer:string){
  try{await props.api?.sendPeerClipboard?.(peer);failure.value='';}
  catch(error){failure.value=String(error);}
}
async function setClipboard(event:Event,peer:string){
  const el=event.target as HTMLInputElement, next=el.checked;
  el.checked=!!clipboard.value[peer];
  try{await props.api?.setPeerClipboardEnabled?.(peer,next);clipboard.value[peer]=next;failure.value='';}
  catch(e){failure.value=String(e);}
}
const emit = defineEmits<{
  pair: [];
  trust: [nodeId: string, trusted: boolean];
  connection: [nodeId: string, online: boolean];
  launch: [mode: AndroidDeskSurface, peer?: MeshDevice];
}>();
const surfaces = [
  {key: 'touchpad', title: '触控板', icon: 'touchpad'},
  {key: 'gamepad', title: '手柄与体感', icon: 'gamepad'},
  {key: 'display', title: '扩展副屏', icon: 'display'},
] as const;
const pcs = computed(() => props.peers.filter(p => p.platform?.toLowerCase() === 'windows' && p.online && p.trusted));
const selected = ref('');
try { selected.value = window.localStorage?.getItem('capyio.hub.pc') ?? ''; }
catch { /* The Hub can select an online PC without WebView storage. */ }
watch(pcs, list => {
  if (!list.some(p => p.id === selected.value)) selected.value = list[0]?.id || '';
}, {immediate:true});
const submitting = ref(false);
async function launch(mode: AndroidDeskSurface | 'speaker' | 'microphone', id = selected.value) {
  if (submitting.value) return;
  const peer = pcs.value.find(p => p.id === id);
  if (!peer || !props.api) { failure.value = '请连接一台已设为个人设备的 Windows 电脑。'; return; }
  submitting.value = true;
  failure.value = '';
  try {
    selected.value = id;
    try { window.localStorage?.setItem('capyio.hub.pc', id); }
    catch { /* Keep the selection for the current Hub session. */ }
    if (mode === 'touchpad') {
      if (!props.api.startTouchpadUse) throw Error('触控板接口不可用');
      await props.api.startTouchpadUse(id);
    } else if (mode === 'gamepad') {
      const use = await props.api.getControllerUse();
      if (use && !['idle','failed'].includes(use.status)) {
        if (use.peerNodeId !== id) throw Error('手柄正在另一台电脑上使用');
      } else await props.api.startControllerUse(id, 'ds4');
    } else if (mode === 'display') {
      await props.api.startDisplayUse(id, {automatic:true,mirror:false,width:0,height:0,refreshMillihertz:0,bitrateKbps:48000});
    } else if (mode === 'microphone' || mode === 'speaker') {
      const use = (await props.api.getAudioUses()).find(u => u.peerNodeId === id && u.direction === mode && !['idle','failed'].includes(u.status));
      if (use) await props.api.stopAudioUse(mode,use.routeId);
      else await props.api.startAudioUse(id,mode);
      await refreshAudio();
      return;
    }
    emit('launch',mode,peer);
  } catch(error) { failure.value = String(error); }
  finally { submitting.value = false; }
}
const audioUses = ref<Awaited<ReturnType<CapyIOApi['getAudioUses']>>>([]);
async function refreshAudio() {
  if (props.api?.getAudioUses) audioUses.value = await props.api.getAudioUses();
}
function audioActive(peer: string, direction:string) {
  return audioUses.value.some(u => u.peerNodeId === peer && u.direction === direction && !['failed','idle'].includes(u.status));
}
watch(pcs, () => { void refreshAudio().catch(e => {failure.value=String(e);}); }, {immediate:true});
function toggleTrust(event: Event, peer: MeshDevice) {
  const input = event.target as HTMLInputElement;
  const next = input.checked;
  input.checked = !!peer.trusted;
  emit('trust', peer.id, next);
}
</script>

<template>
  <section class="android-hub" aria-label="设备中枢">
    <label v-if="pcs.length > 1">目标电脑 <select v-model="selected" :disabled="submitting">
      <option v-for="pc in pcs" :key="pc.id" :value="pc.id">{{ pc.name }}</option>
    </select></label>
    <div class="hub-tools" aria-label="全屏功能">
      <button v-for="surface in surfaces" :key="surface.key" type="button" :disabled="busy || submitting" @click="launch(surface.key)">
        <ResourceIcon :kind="surface.icon" />
        <strong>{{ surface.title }}</strong>
      </button>
    </div>
    <span v-if="kvmState === 'ready'" class="hub-path" data-online="true">无障碍穿屏键鼠 · 已就绪</span>
    <button v-else-if="kvmState === 'unbound'" class="hub-path hub-kvm-warning" type="button" @click="openKvmSettings">
      无障碍穿屏键鼠已启用，但系统尚未挂载（更新 APK 后常见） · 点此进入设置关闭后重新启用
    </button>
    <button v-else-if="api?.openAccessibilitySettings" class="ghost-button" type="button" @click="openKvmSettings">
      无障碍穿屏键鼠：{{ kvmState === undefined ? '读取中' : '未启用' }} · 打开设置
    </button>
    <label v-if="api?.setScreenOrientationLock" class="hub-orientation">屏幕旋转控制
      <select :value="orientationLock" aria-label="平板屏幕方向锁定" :disabled="busy" @change="changeOrientationLock">
        <option value="auto">跟随系统自动旋转</option>
        <option value="locked">锁定当前方向</option>
        <option value="landscape">锁定横屏</option>
        <option value="reverse_landscape">锁定反向横屏</option>
        <option value="sensor_landscape">仅横屏双面旋转</option>
      </select>
    </label>
    <details v-if="api?.getMixer"><summary>扬声器混音台</summary><AudioMixer :api="api"/></details>
    <header class="hub-header">
      <h2>已配对设备 <span>{{ peers.filter(p => p.online).length }} 台在线</span></h2>
      <button class="ghost-button" type="button" @click="emit('pair')">＋ 配对</button>
    </header>
    <p v-if="failure" role="alert">{{failure}}</p>
    <p v-if="error" role="alert">{{ error }}</p>
    <p v-else-if="!peers.length">打开另一台设备上的 CapyIO，使用 PIN 配对。</p>
    <div class="hub-list">
      <article v-for="peer in peers" :key="peer.id" class="hub-device">
        <header>
          <span class="hub-icon"><ResourceIcon :kind="peer.platform?.toLowerCase() === 'android' ? 'device' : 'display'" /></span>
          <div><h3>{{ peer.name }}</h3><p>{{ peer.platform ?? '已配对' }}</p></div>
          <span class="hub-path" :data-online="peer.online">{{ peer.online ? transportLabel(peer.transport) : '离线' }}</span>
        </header>
        <div class="hub-device-actions">
          <label v-if="peer.trusted && api?.setPeerClipboardEnabled"><input type="checkbox" :checked="clipboard[peer.id]" @change="setClipboard($event,peer.id)"> 剪贴板同步</label>
          <button v-if="peer.trusted && peer.online && clipboard[peer.id] && api?.sendPeerClipboard" type="button" @click="sendClipboard(peer.id)">发送剪贴板</button>
          <label v-if="peer.trusted !== undefined"><input type="checkbox" :checked="peer.trusted" :disabled="busy"
            @change="toggleTrust($event, peer)"> 个人设备</label>
          <button class="ghost-button" type="button" :disabled="busy" @click="emit('connection', peer.id, peer.online)">{{ peer.online ? '断开' : '连接' }}</button>
          <template v-if="pcs.some(p => p.id === peer.id)">
            <button type="button" :disabled="submitting" @click="launch('camera', peer.id)">用作电脑摄像头</button>
            <button type="button" :disabled="submitting" @click="launch('display', peer.id)">扩展副屏</button>
            <button type="button" :disabled="submitting" @click="launch('microphone', peer.id)">{{audioActive(peer.id,'microphone')?'断开麦克风':'用作电脑麦克风'}}</button>
            <button type="button" :disabled="submitting" @click="launch('speaker', peer.id)">{{audioActive(peer.id,'speaker')?'断开扬声器':'电脑声音从平板播放'}}</button>
          </template>
        </div>
      </article>
    </div>
  </section>
</template>

<style scoped>
.android-hub { display: grid; gap: 14px; min-width: 0; margin-bottom: 18px; }
.hub-tools { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: 8px; }
.hub-tools button { display: grid; place-items: center; gap: 8px; background: #19382d; color: #e7f7ed; min-height: 86px;
  border: 1px solid #376c57; padding: 10px 4px; border-radius: 14px; font-size: 14px; }
.hub-tools svg { color: #a8eaca; }
.hub-header, .hub-device header, .hub-device-actions { display: flex; flex-wrap: wrap; align-items: center; gap: 8px; }
.hub-header { justify-content: space-between; }
.hub-header h2 { font-size: 17px; margin: 0; }
.hub-header h2 span { margin-left: 5px; font-size: 13px; font-weight: 400; color: var(--muted); }
.hub-list { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 320px), 1fr)); gap: 10px; }
.hub-device { min-width: 0; background: #fff; border: 1px solid #cfddd3; padding: 13px; border-radius: 16px; }
.hub-device h3, .hub-device p, .android-hub > p { margin: 0; overflow-wrap: anywhere; }
.hub-device h3 { font-size: 16px; }
.hub-device header div { flex: 1 1 100px; min-width: 0; }
.hub-device p { color: var(--muted); font-size: 13px; }
.hub-icon { display: grid; width: 44px; height: 44px; place-items: center; color: #155940; background: #e8f4ed; border-radius: 10px; }
.hub-path { padding: 5px 7px; border-radius: 6px; color: #4d5b55; background: #e9efeb; font-size: 12px; }
.hub-kvm-warning { color: #754400; background: #fff0d4; }
.hub-path[data-online="true"] { color: #155940; background: #d6f2e1; }
.hub-device-actions { margin-top: 10px; }
.hub-device-actions label { min-height: 44px; display: inline-flex; align-items: center; gap: 4px; margin-right: auto; }
.hub-orientation { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 8px; font-size: 13px; color: #243b30; }
.hub-orientation select { min-height: 40px; padding: 4px 10px; border-radius: 10px; border: 1px solid #b5cbc0; background: #fff; }
.hub-device-actions button, .hub-header button { min-height: 44px; }
@media (max-width: 450px) { .hub-list { grid-template-columns: minmax(0, 1fr); } }
</style>
